mod broke;
mod carry;
mod check;
mod damage;
mod diagnose;
mod google_clients;
mod draft_sync;
mod server_search;
mod facts;
mod follow;
mod google;
mod handoff;
mod mail;
mod attach;
mod arrival;
mod image_prefetch;
mod network;
mod relay;
mod repair;
mod request;
mod roles;
mod drafts;
mod live;
mod pacing;
mod reconnect;
mod scheduling;
mod submission;
pub use submission::same_server;
mod outfiles;
mod outgoing;
mod labels;
mod batch;
mod scrub;
mod later;
mod unreadable;
mod microsoft;
mod invites;
pub(crate) mod opencode;
mod sending;
mod signin;
mod sure;
mod followup;
mod quiet;
mod know;
mod write;
mod chips;
mod autopilot;
mod unsub_agent;
mod screener;
mod ai_triage;
mod addresses;
mod ai_chat;
use broke::{broke, caught, caught_or};
use super::*;
use inbox_source::{self as s, Source};
use inbox_store::{ImapAccount, Store};
use source_gmail::{Lane, Priority};
use source_imap::{Config, Imap, secrets};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, mpsc::Sender},
    time::{Duration, Instant},
};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::{AbortHandle, JoinSet},
};
type Result<T> = std::result::Result<T, Fault>;
type Wake = Arc<dyn Fn() + Send + Sync>;
pub(super) type ReadPipe = (
    std::sync::mpsc::SyncSender<read::Request>,
    std::sync::mpsc::Receiver<read::Request>,
);
#[derive(Default)]
struct PartBytes(Vec<u8>);
impl s::PartSink for PartBytes {
    fn write<'a>(&'a mut self, b: &'a [u8]) -> s::Call<'a, ()> {
        Box::pin(async move {
            if self.0.len() + b.len() > 8 * 1024 * 1024 {
                return Err(s::SourceError::Limit);
            }
            self.0.extend_from_slice(b);
            Ok(())
        })
    }
}
pub(super) enum Push {
    ImageStored(String),
    /// A read met damage: repair now (the loop does, once a session).
    Damaged,
    /// A batch's move witnesses, to keep before it moves anything.
    Witnesses {
        pairs: Vec<(i64, String)>,
        ack: oneshot::Sender<Result<()>>,
    },
    /// Which folders may be written to, asked at the end of a round.
    Rights {
        a: String,
        epoch: u64,
        writable: Vec<s::WritableFolder>,
        asked: BTreeSet<String>,
        ack: oneshot::Sender<Result<()>>,
    },
    CheckStep {
        command: Command,
        reply: oneshot::Sender<Result<Answer>>,
    },
    Claim {
        job: MailReceipt,
        epoch: u64,
        fields: Vec<(String, bool, bool)>,
        witness: Option<String>,
        ack: oneshot::Sender<Result<bool>>,
    },
    Authorization(Authorization),
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    Network(NetworkPath),
    /// The system is about to sleep (true), or has woken.
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    Power(bool),
    Catalog {
        aliases: Option<Vec<s::SendAs>>,
        writable: Option<Vec<s::WritableFolder>>,
        a: String,
        epoch: u64,
        d: s::Discovery,
        caps: String,
        ack: oneshot::Sender<Result<()>>,
    },
    Page {
        a: String,
        epoch: u64,
        stream: String,
        page: s::ChangePage,
        ends_page: bool,
        ack: oneshot::Sender<Result<()>>,
    },
    /// Gmail's own counts of labels, read beside the pages of a pass.
    Counts {
        a: String,
        epoch: u64,
        counts: Vec<s::Change>,
        ack: oneshot::Sender<Result<()>>,
    },
    /// Off-actor async LLM triage batch completed: settle tokens + CAS-fenced records on actor.
    TriageSettle {
        epoch: u64,
        provider: AiProviderId,
        lane: &'static str,
        reserved_tokens: u64,
        pairs: Vec<(String, String)>,
        result: crate::ai::triage_prompt::TriageBatchResult,
    },
    /// Off-actor async LLM triage batch panicked, timed out, or was cancelled before settling.
    TriageAborted {
        epoch: u64,
        provider: AiProviderId,
        lane: &'static str,
        reserved_tokens: u64,
        pairs: Vec<(String, String)>,
        reason: &'static str,
    },
    /// Off-actor streaming AI chat turn completed: settle tokens + persist message on actor.
    ChatSettle {
        reserved_tokens: u64,
        settlement: crate::ai::chat_engine::ChatRunSettlement,
    },
}
struct Watch {
    cooldown: Arc<std::sync::Mutex<pacing::Cooldown>>,
    /// What it may still read from Gmail at full speed (pacing.rs).
    head_start: Arc<std::sync::atomic::AtomicUsize>,
    writing: bool,
    run: u64,
    limit: Option<usize>,
    next_head: Instant,
    deep: bool,
    epoch: u64,
    due: Instant,
    attempt: u8,
    /// Its failed tries, by whether anybody answered: how long to wait for the next.
    tries: reconnect::Tries,
    /// When the current run of failures began (UTC ms).
    fail_since: Option<i64>,
    /// Sign-in needed because the person's own Google client refused ("clientInvalid"…), or what
    /// an IMAP server said is wrong ("appPasswordRequired"…).
    sign_in_reason: Option<&'static str>,
    /// The kept password's refusals in a row (signin.rs).
    refusals: u8,
    refused_at: Option<Instant>,
    /// The outgoing server turned the password down, and mail comes in.
    sending_refused: bool,
    /// The person has just asked for a refused password to be tried (signin.rs).
    asked: bool,
    /// What waits was left out of a round that only found out whether the password is taken.
    held_back: bool,
    /// The folders its server won't open, as last told.
    refused: BTreeSet<String>,
    /// Try again / Check now arrived while a round was already under way and may have passed a
    /// deferred folder: run one follow-up round when it ends if any deferred folder is still ready.
    retry_folders: bool,
    /// A send that failed, and changes that did: each goes again in its own time, and mail comes
    /// in meanwhile (outgoing.rs).
    sends: outgoing::Held,
    changes: outgoing::Held,
    /// The most changes a batch takes: fewer after one fails, until what fails is alone.
    batch_max: usize,
    state: SyncState,
    job: Option<AbortHandle>,
    request: Option<u64>,
    delta: Delta,
    /// Mail may have come that nothing here looked at (a start, an offline spell, a sleep): while
    /// a first pass is under way its front is walked before the pass goes on.
    front_due: bool,
    /// When the last look for new mail ended (UTC ms, 0: none yet). Wall time: a sleep counts.
    head_ms: i64,
    /// When a round or a look for new mail last ended well (UTC ms, 0: none yet): the window
    /// coming forward within live::FRESH_FOR of it looks no further.
    fresh_ms: i64,
    /// The same by the clock that only goes forward, or when a look between two changes began: how
    /// old the last one is, for the next such look (`look_between`).
    checked: Option<Instant>,
    /// A change has just finished, and no look or round has begun since.
    after_change: bool,
    /// The server said there is new mail while a change was being made.
    news: bool,
    /// Where the inbox stood when listening last found something newer than the last round had seen
    /// (`Imap::idle_inbox`): the same again is no news.
    stood: Option<source_imap::Stand>,
    /// The look between two changes under way, by its `run`. It has the account's one job and
    /// counts as a change being made (`writing`), so that nothing else begins meanwhile.
    between: Option<u64>,
    /// When IMAP writable-folder rights were last refreshed (avoid SELECTing every folder on every poll).
    rights_checked: Option<Instant>,
    /// The folders whose rights were asked for then, with those that may not be written to.
    rights_asked: BTreeSet<String>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum DialMode {
    Test,
    Add,
    Prepare,
}
struct Prepared {
    /// Asked for by another device.
    public: bool,
    input: ImapInput,
    discovery: s::Discovery,
    caps: String,
    /// Its outgoing server, tested with it (sending.rs: kept as the account is).
    smtp: Option<Tested>,
    heads: Option<addresses::Heads>,
    expires: Instant,
}
/// An outgoing server tested as an account is added: its settings and its SIZE.
type Tested = (inbox_store::submission::SmtpSettings, Option<u64>);
/// One thread call's messages: each entry and its parts, or why it couldn't be made.
type ThreadParts = Vec<(String, std::result::Result<Vec<s::FetchedPart>, s::SourceError>)>;
enum Done {
    /// Another server's answer (worker/roles.rs).
    Mesh(roles::Came),
    /// Round 13: ProviderFacts's lines.
    ProviderFacts {
        id: u64,
        lines: Vec<(String, String)>,
    },
    /// Round 13: a search the providers ran (SearchServer), per account.
    ServerSearch {
        id: u64,
        results: server_search::Results,
        not_searched: Vec<(String, String)>,
    },
    /// Round 13: the provider's own counts read for a check of the account against them.
    StepCounts {
        request: Option<u64>,
        a: String,
        epoch: u64,
        result: Result<Vec<(String, u64, u64, bool)>>,
    },
    /// A message's invitations read (round 12), to show or to answer.
    Invitations {
        id: u64,
        key: Key,
        message: String,
        answer: Option<invites::Asked>,
        result: Result<invites::Read>,
    },
    /// A Microsoft sign-in ended (round 12).
    Microsoft {
        id: u64,
        input: MicrosoftInput,
        key: String,
        result: Result<microsoft::MsSignedIn>,
    },
    /// LookUpMessages: what Gmail has of them (round 12).
    LookedUp {
        id: u64,
        a: String,
        result: Result<Vec<inbox_source::Change>>,
    },
    /// RefreshIdentities: Gmail's send-as list (round 12).
    IdentitiesRead {
        id: u64,
        a: String,
        epoch: u64,
        result: Result<Vec<inbox_source::SendAs>>,
    },
    /// Unreadable messages read again (round 12).
    Reread {
        a: String,
        entries: Vec<String>,
        result: Result<unreadable::Reread>,
    },
    FinishedCheck {
        request: u64,
        result: Result<Answer>,
    },
    /// An IMAP account's outgoing server, set up by itself: what it is and its SIZE.
    SmtpSetUp {
        a: String,
        epoch: u64,
        result: Result<(inbox_store::submission::SmtpSettings, Option<u64>)>,
    },
    /// An IMAP batch done (each message's outcome) or failed.
    ImapBatch {
        a: String,
        epoch: u64,
        result: Result<Vec<(inbox_store::outbox::Job, &'static str, Option<String>)>>,
    },
    /// AdoptClientNow's sign-in read, prompts allowed (round 11).
    AdoptPrompted {
        id: u64,
        a: String,
        result: std::result::Result<zeroize::Zeroizing<String>, &'static str>,
    },
    /// The previous client's sign-in revoked at Google (round 10).
    OldGrantRevoked {
        id: u64,
        a: String,
        result: Result<()>,
    },
    /// A configuration file's client, adopted: its proving refresh (round 10).
    AdoptionProved {
        a: String,
        file: String,
        client: String,
        result: Result<()>,
    },
    /// A conversation's bodies by one threads.get (round 9).
    ThreadBodies {
        key: Key,
        epoch: u64,
        result: Result<ThreadParts>,
    },
    /// A Google client checked with Google's token endpoint (added if asked and nothing wrong).
    ClientChecked {
        id: u64,
        add: Option<(String, Option<String>)>,
        candidate: google_clients::Candidate,
        host: String,
        result: Result<Option<source_gmail::oauth::ClientProblem>>,
    },
    /// The next portion of an account's conversations to sort again, its addresses changed.
    Resort(addresses::Resort),
    /// The address lines LookForAddresses waited for.
    Heads {
        id: u64,
        a: String,
        heads: Vec<s::AddressHead>,
    },
    /// Sent copies looked for once more.
    Sure {
        a: String,
        after: sure::After,
        result: Result<Vec<(i64, Result<sure::Seen>)>>,
    },
    /// A draft's save to the account, done or failed.
    DraftSaved {
        id: String,
        a: String,
        rev: i64,
        result: Result<draft_sync::Saved>,
    },
    /// Headers read again for messages with schema.org facts (their authenticated domain).
    AuthFill {
        a: String,
        result: Result<Vec<(String, Option<s::MailHeaders>)>>,
    },
    /// The daily whole-file check finished; damage was marked even if we were quitting.
    LaunchChecked,
    /// A table checked by the idle scrub.
    Scrubbed {
        ok: bool,
    },
    /// A batch of label changes sent to Gmail (or failed).
    Batch {
        a: String,
        epoch: u64,
        result: Result<batch::Sorted>,
    },
    /// A question's answer as the model wrote it (know.rs): its reply, None when it gave none.
    Asked {
        id: u64,
        asked: inbox_api::know::Asked,
        reply: Option<String>,
    },
    /// Search's words as the model read them, checked, and what that took (know.rs).
    Interpreted {
        id: u64,
        answer: inbox_api::know::KnowAnswer,
        reserved: u64,
        model: String,
        usage: crate::ai::provider::TokenUsage,
    },
    /// Settings › OpenCode: a connection attempt's answer (the model list, or why not).
    OpenCodeConnected {
        id: u64,
        generation: u64,
        /// The address and password were typed (another server), not this Mac's own.
        typed: bool,
        /// This computer's own OpenCode, looked at after the attempt.
        here: Option<inbox_api::OpenCodeHere>,
        result: std::result::Result<(opencode::Client, opencode::Offered), opencode::Failed>,
    },
    /// Short replies OpenCode wrote, or didn't, and what they took of the day's tokens.
    RepliesSuggested {
        id: u64,
        reserved: u64,
        model: String,
        usage: crate::ai::provider::TokenUsage,
        answer: Answer,
    },
    /// New mail OpenCode read, or didn't.
    OpenCodeRead {
        generation: u64,
        asked: usize,
        results: Vec<opencode::Read>,
    },
    /// Settings › OpenCode: whether this computer's own server answers.
    OpenCodeLooked {
        id: u64,
        here: inbox_api::OpenCodeHere,
    },
    /// Whether Ollama answers at this port, for a phone that asked for the AI settings.
    OllamaLooked {
        id: u64,
        port: u16,
        here: bool,
    },
    ImapSnoozeFolder {
        a: String,
        epoch: u64,
        result: Result<(Option<s::Discovery>, Vec<s::WritableFolder>)>,
    },
    /// A Gmail label change done (or failed) at the provider.
    Label {
        id: u64,
        a: String,
        job: labels::LabelJob,
        result: Result<labels::LabelDone>,
    },
    /// Gmail's has:attachment answer for an account (every page).
    AttachScan {
        a: String,
        result: Result<Vec<String>>,
    },
    /// A file copied into the profile for AttachFile / AttachBytes.
    Attached {
        id: u64,
        draft: String,
        result: Result<inbox_mail::DraftAttachment>,
    },
    /// A forwarded part fetched and copied (the copy, its type), or failed.
    PartAttached {
        draft: String,
        att: String,
        result: Result<(inbox_store::blobs::Taken, String)>,
    },
    /// A server draft's text arrived (or failed) for a ContinueDraft that had to fetch it.
    Continued {
        id: u64,
        account: String,
        entry: String,
        result: Result<Answer>,
    },
    CheckIdentities {
        id: u64,
        from: String,
        to: String,
        reply: bool,
        account: String,
        epoch: u64,
        result: Result<Vec<s::SendAs>>,
    },
    CheckMail {
        id: u64,
        op: i64,
        a: String,
        b: String,
        epochs: (u64, u64),
        /// Both copies, and the Message-ID they were found by (the provider's own if it gave one).
        result: Result<(Option<s::FoundMail>, Option<s::FoundMail>, String)>,
    },
    SmtpTest {
        id: u64,
        a: String,
        epoch: u64,
        /// For remote changes, the settings before the test; a concurrent change wins.
        expected: Option<Option<inbox_store::submission::SmtpSettings>>,
        settings: inbox_store::submission::SmtpSettings,
        password: Option<zeroize::Zeroizing<String>>,
        result: Result<Option<u64>>,
    },
    Delivery {
        a: String,
        epoch: u64,
        op: i64,
        single: bool,
        retry: bool,
        result: Result<submission::Delivery>,
    },

    Origin {
        from: Option<String>,
        id: u64,
        a: String,
        epoch: u64,
        entry: String,
        mode: ComposeMode,
        result: Result<s::MailHeaders>,
    },
    Policy {
        id: u64,
        a: String,
        epoch: u64,
        archive: Option<String>,
        trash: Option<String>,
        result: Result<Vec<s::WritableFolder>>,
    },
    Write {
        job: MailReceipt,
        epoch: u64,
        result: Result<mail::Settlement>,
    },
    Snippet {
        a: String,
        serial: u64,
        result: Result<Vec<(Key, String, Result<String>)>>,
    },
    Head {
        a: String,
        epoch: u64,
        result: Result<s::ChangePage>,
    },
    Sync {
        a: String,
        epoch: u64,
        result: Result<bool>,
        /// An IMAP server took the sign-in (Gmail's own interface: Api::answered).
        let_in: bool,
    },
    Google {
        id: u64,
        input: GoogleInput,
        add: bool,
        modify: bool,
        /// The grant's change permission last: false when the person unticked it.
        result: Result<(s::Discovery, Vec<s::SendAs>, zeroize::Zeroizing<String>, bool)>,
    },
    Probe {
        id: u64,
        a: String,
        epoch: u64,
        result: Result<Answer>,
    },
    Dial {
        id: u64,
        mode: DialMode,
        public: bool,
        input: ImapInput,
        result: Result<(s::Discovery, String, Option<Tested>, Option<addresses::Heads>)>,
    },
    Password {
        id: u64,
        a: String,
        epoch: u64,
        password: zeroize::Zeroizing<String>,
        /// The outgoing server whose own password this is, not the account's.
        own: Option<inbox_store::submission::SmtpSettings>,
        /// The outgoing server to let go: it turned the new password down, and is found again by itself. Or
        /// whether one that had refused before still does.
        result: Result<(Option<inbox_store::submission::SmtpSettings>, bool)>,
    },
    Body {
        id: u64,
        key: Key,
        msg: String,
        epoch: u64,
        result: Result<Bodies>,
    },
    Repair {
        a: String,
        serial: u64,
        result: Result<repair::Repaired>,
    },
    DraftCleanup {
        a: String,
        id: Option<u64>,
        result: Result<Vec<String>>,
    },
    Idle {
        a: String,
        result: Result<Option<source_imap::Stand>>,
    },
    Unsubscribed {
        a: String,
        message: String,
        id: u64,
        result: Result<u16>,
    },
    Attachment {
        id: u64,
        job: attach::Job,
        result: Result<attach::Fetched>,
    },
    RuleRead {
        id: u64,
        generation: u64,
        local: rules::Reading,
        merged: Option<rules::Reading>,
    },
    /// An unsubscribe OpenCode's agent finished (worker/unsub_agent.rs).
    UnsubscribedAgent {
        id: u64,
        a: String,
        message: String,
        run: unsub_agent::Run,
        /// The connection it was handed over.
        generation: u64,
        result: Result<unsub_agent::Outcome>,
    },
    /// Aplos provider connectivity test completed off-actor.
    AiTested {
        id: u64,
        result: AiProviderTestResult,
    },
    /// macOS said whether Apple Intelligence can be asked, for a phone's `AiConfigGet`.
    AppleState { id: u64, state: inbox_api::AppleAiState },
    /// Aplos provider model catalog fetch completed off-actor.
    AiModelsFetched {
        id: u64,
        provider: AiProviderId,
        list: AiModelsList,
    },
    /// Aplos smart reply draft completed off-actor.
    AiDrafted {
        id: u64,
        provider: Option<AiProviderId>,
        reserved_tokens: u64,
        usage: crate::ai::provider::TokenUsage,
        draft: AiDraft,
    },
}
/// The largest part read whole; a longer text shows its beginning (`Store::mark_cut`).
const TEXT_WHOLE: usize = 8 * 1024 * 1024;
enum Bodies {
    PrefetchLimit,
    /// Metadata, parts, and the parts only begun (over the reader's limit).
    Parts(Option<Vec<s::Part>>, Vec<inbox_store::body::CachedPart>, Vec<String>),
    Manifest(Vec<s::FetchedPart>),
}
struct BodyWatch {
    arrival: Option<i64>,
    cap: usize,
    serial: u64,
    wait: Vec<u64>,
    lane: Lane,
    spec: bool,
    hint: String,
    abort: AbortHandle,
}
struct HeadWatch {
    /// Only the newest inbox mail is looked at: the history's place is left as it is.
    behind: bool,
    wait: Vec<u64>,
    lane: Lane,
    abort: AbortHandle,
}
/// Coalesce back-to-back Notice::Changed events within a single command burst without stranding
/// notices on a wall-clock timer once the worker's command queue drains.
const CHANGE_COALESCE_MAX_BATCH: usize = 32;

struct PendingChange {
    revision: u64,
    accounts: BTreeSet<String>,
    threads: BTreeSet<Key>,
    directory: bool,
    list: bool,
    reader: bool,
    whole_account: bool,
}

struct Worker {
    delivery_diagnostic: bool,
    /// Outgoing changes for the app, cloned into a large send for its progress.
    out_tx: broadcast::Sender<OutgoingChange>,
    /// Sends being handed over: progress and cancel.
    sending: Arc<std::sync::Mutex<BTreeMap<i64, outfiles::Sending>>>,
    /// Sends under way, with their account: whether any of the message may have left.
    link: Arc<pacing::Link>,
    server_searches: usize,
    sendoffs: BTreeMap<i64, (String, submission::Sendoff)>,
    /// Outgoing transport setup.
    send_setup: sending::Setup,
    /// Gmail accounts whose has:attachment scan is running.
    /// The has:attachment scans under way, by account (cancelled when the account is fetched elsewhere).
    scanning: BTreeMap<String, tokio::task::AbortHandle>,
    /// The once-per-launch compaction at idle has been considered.
    compacted: bool,
    /// When the person last asked for something (idle is a minute without).
    last_command: Instant,
    transfers: broadcast::Sender<TransferProgress>,
    /// Attachment fetches by request: the job and its half-written file.
    fetching: BTreeMap<u64, (AbortHandle, PathBuf)>,
    checks: broadcast::Sender<CheckProgress>,
    sign_in: broadcast::Sender<SignInProgress>,
    /// The loopback sign-in address's holder, and the sign-in generation (see google_auth).
    google_port: Arc<tokio::sync::Mutex<()>>,
    google_generation: tokio::sync::watch::Sender<u64>,
    check_steps: std::sync::Mutex<BTreeMap<u64, oneshot::Sender<Result<Answer>>>>,
    step_id: u64,
    prepared: BTreeMap<TestedImap, Prepared>,
    /// The accounts being signed in to for the first time, by request: name, server, user name.
    adding: BTreeMap<u64, (String, String, String)>,
    diagnostics: bool,
    /// Seed the demo into a profile with no accounts (Options::demo).
    demo: bool,
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    monitor: Option<network::Monitor>,
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    native_network: bool,
    snippets: BTreeMap<String, (u64, AbortHandle)>,
    repairs: BTreeMap<String, (u64, AbortHandle)>,
    /// Accounts deleting provider copies of drafts sent or discarded here.
    cleaning: BTreeSet<String>,
    /// Those whose last removal failed: when the next is tried.
    clean_held: BTreeMap<String, outgoing::Held>,
    /// A snooze that was due and couldn't come back.
    snooze_held: outgoing::Held,
    /// IMAP accounts waiting in IDLE on their inbox.
    idlers: BTreeMap<String, AbortHandle>,
    /// A window of the app is active: check new mail every FOREGROUND_POLL.
    foreground: bool,
    /// The path as this engine acts on it: a metered or low-data one counts as unmetered while
    /// the person chose Download anyway (`anyway`, this session only). `real_path` is as told.
    path: NetworkPath,
    real_path: NetworkPath,
    anyway: bool,
    open_request: Option<u64>,
    opened: Option<Key>,
    scopes: BTreeMap<String, String>,
    /// Each account's conversations on screen and the next screenful (RowsInView).
    in_view: BTreeMap<String, Vec<String>>,
    skips: BTreeMap<String, BTreeSet<String>>,
    down: BTreeSet<String>,
    heads: BTreeMap<String, HeadWatch>,
    flows: BTreeMap<u64, google::Pending>,
    google_clients: BTreeMap<String, google::Cached>,
    meta: Arc<read::Meta>,
    /// The store was repaired in this session (at most once: damage met again waits for the
    /// next start, which checks it).
    repaired_in_session: bool,
    /// Drafts saved to the account: what waits, what runs (worker/draft_sync.rs).
    drafts: draft_sync::DraftSync,
    /// Sends nobody knows the end of, looked for in Sent again.
    sure: sure::Sure,
    draft_tx: broadcast::Sender<DraftChange>,
    /// Repairs of the store as they go (Engine::subscribe_repair).
    repair_tx: crate::RepairSignal,
    store: Store,
    dir: PathBuf,
    fixture: bool,
    clock: LocalClock,
    poll: Duration,
    auto: bool,
    /// Options::prefetch: whether this engine fetches ahead at all.
    prefetch: bool,
    revision: u64,
    epoch: u64,
    accounts: BTreeMap<String, Watch>,
    hydrating: BTreeMap<(Key, String), BodyWatch>,
    /// A conversation's bodies coming in one threads.get: the requests waiting on it.
    thread_bodies: BTreeMap<Key, Vec<(u64, String)>>,
    /// Conversations whose thread call left a message out (or failed): one by one from then on.
    thread_skip: BTreeSet<Key>,
    /// AdoptClientNow requests waiting for their account's adoption to end (round 11).
    adopt_waiting: BTreeMap<String, u64>,
    /// Snoozes waiting for the app's snooze label to be made (round 11).
    snooze_waiting: BTreeMap<String, Vec<(u64, Key, i64, Vec<Shown>)>>,
    /// Accounts whose unreadable messages are being read again, the requests waiting for it,
    /// and how many were read meanwhile (round 12).
    /// Calendar files the app reads by itself (worker/invites.rs).
    invitations: invites::Reading,
    rereading: BTreeSet<String>,
    reread_waiting: Vec<u64>,
    reread_fixed: usize,

    jobs: JoinSet<Done>,
    push: mpsc::Sender<Push>,
    events: Sender<Event>,
    notes: broadcast::Sender<Notice>,
    wake: Wake,
    /// The person's other servers, and what is heard of them and said to them.
    peers: Option<Arc<dyn crate::mesh::Peers>>,
    /// Settings › OpenCode: the server new mail is read by, when the person connected one.
    open: opencode::Open,
    told: Arc<crate::mesh::Told>,
    mesh: roles::Mesh,
    /// Commands asked with a key.
    requests: request::Requests,
    /// Arrival-time background remote-image prefetcher.
    image_prefetch: image_prefetch::ImagePrefetch,
    /// Auto-archive expired sign-in codes and magic login links (default on).
    auto_archive_signin: bool,
    /// Cached `(revision, soonest_signin_ends_ms)` for `next_later()` so idle loop iterations
    /// avoid re-querying SQLite when store state has not changed.
    next_signin_cache: std::cell::Cell<Option<(u64, Option<i64>)>>,
    arrivals: arrival::Arrivals,
    /// Pending coalesced Notice::Changed merged across back-to-back queued commands.
    pending_change: Option<PendingChange>,
    coalescing: bool,
    /// Address lines read from a server for an account just added (worker/addresses.rs).
    heads_read: BTreeMap<String, addresses::Heads>,
    /// Accounts whose mail is sorted again, their addresses changed (worker/addresses.rs).
    resorts: addresses::Resorts,
    /// Aplos off-actor async triage state (worker/ai_triage.rs).
    triage: ai_triage::TriageRunner,
    /// Active streaming AI chat runs keyed by `run_id` -> `(session_id, cancel_token)` (worker/ai_chat.rs).
    chat_runs: BTreeMap<String, (String, crate::ai::provider::CancelToken)>,
    /// Whom each of those asks: the provider and its address.
    chat_asks: BTreeMap<String, (inbox_api::AiProviderId, String)>,
}
/// The engine's own runtime: one thread for the work itself, and up to eight for jobs that
/// block. Passwords, server names, attachments, the daily check and picture lookups all share
/// those, so a slow few must not hold them all.
fn io_runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(8)
        .thread_keep_alive(Duration::from_secs(2))
        .thread_name("inbox-io")
        .enable_all()
        .build()
        .map_err(|_| Fault::Closed)
}
#[allow(clippy::too_many_arguments, reason = "the worker's start: one call, each channel the engine hands it")]
pub(super) fn run(
    o: Options,
    mut commands: mpsc::Receiver<(u64, Command, Asker, Option<RequestKey>)>,
    mut stop: watch::Receiver<bool>,
    events: Sender<Event>,
    notes: broadcast::Sender<Notice>,
    wake: Wake,
    read_pipe: (ReadPipe, ReadPipe),
    outgoing: broadcast::Sender<OutgoingChange>,
    checks: broadcast::Sender<CheckProgress>,
    transfers: broadcast::Sender<TransferProgress>,
    sign_in: broadcast::Sender<SignInProgress>,
    drafts: broadcast::Sender<DraftChange>,
    repairs: crate::RepairSignal,
    mut asks: mpsc::Receiver<crate::mesh::Ask>,
    told: Arc<crate::mesh::Told>,
    read_flags: Arc<read::ReadFlags>,
) -> Result<()> {
    let runtime = io_runtime()?;
    // Dropped before the runtime, which waits for every job that still runs.
    let _said = crate::SaysItsEnd { ev: events.clone(), wake: wake.clone() };
    runtime.block_on(async move{
    let clock=LocalClock::now();
    inbox_api::state::on_damage(crate::api::write_check_marker);
    *crate::api::PROFILE_DIR.lock().unwrap_or_else(|p|p.into_inner())=Some(o.profile.clone());
    // Opened and set up, with what the start reads read once: damage met here (accounts,
    // credentials, the list rows) is repaired now and the start goes on, rather than failing it
    // and repairing one launch later. The check marker note_damage wrote makes the second open
    // repair.
    // A build without the test mode (the release: no `lab` feature) never opens or makes a test
    // profile: what a test profile relaxes (loopback servers, file credentials, a named CA) can't
    // be switched on in it (Mac round 16).
    if !crate::LAB&&o.fixture{return Err(Fault::Invalid);}
    let opened=||->Result<Store>{
        let store=if o.profile.join("inbox.sqlite").exists(){Store::open(&o.profile,true)?}else{Store::create(&o.profile,None,o.fixture)?};
        if !crate::LAB&&store.fixture()?{return Err(Fault::Invalid);}
        store.init_credentials()?;store.init_google()?;store.init_outbox()?;store.init_submissions()?;store.init_attachments()?;store.init_search()?;
        store.imap_accounts()?;store.google_accounts()?;store.pending_credentials()?;store.init_local_journal()?;
        store.ensure_demo(inbox_core::data::SEED,clock.now_ms,clock.offset_s)?;
        Ok(store)
    };
    // The whole start up to Ready, once more if it met damage: the check marker note_damage
    // wrote makes the second open repair, so the person never sees a start fail on damage
    // the store can mend (round 8, 6B1).
    let mut tries=0;
    // Round 12: a repair already due (the check marker a damaged run left) is said before the
    // open that does it, not after (the app showed nothing for its seconds).
    let announced=o.profile.join(inbox_store::salvage::CHECK_MARKER).exists();
    if announced{let _said=repairs.send(RepairProgress::Repairing);
      // Debug builds only: a slow open, for a test of what a subscriber hears meanwhile.
      #[cfg(debug_assertions)]
      if let Some(ms)=inbox_source::lab_var!("INBOX_TEST_REPAIR_PAUSE_MS").ok().and_then(|v|v.parse::<u64>().ok()){tokio::time::sleep(Duration::from_millis(ms)).await;}}
    let (mut w,mut incoming)=loop{
    let started=async{
    let store=opened()?;
    // A copy of a profile (round 11): recorded as last started from another folder, not a test
    // profile, and not claimed with --this-is-the-profile. Read-only work goes on; the credential
    // store and every server are left alone (remote refuses with "profileCopy").
    let copy=if o.this_is_the_profile{None}else{inbox_store::plan::copy_of(&o.profile)};
    if copy.is_some(){secrets::lower_policy(secrets::Policy::None);}
    *crate::api::PROFILE_COPY.lock().unwrap_or_else(|p|p.into_inner())=copy.clone();
    // Which build opened it, for `inboxctl first-launch-plan` (round 10); a copy keeps the
    // profile's record.
    if copy.is_none(){let exe=std::env::current_exe().unwrap_or_default();let bundled=exe.to_string_lossy().contains(".app/Contents/");
     let by=format!("version={} build={} bundled={bundled} exe={}",env!("CARGO_PKG_VERSION"),if cfg!(debug_assertions){"debug"}else{"release"},exe.file_name().map(|n|n.to_string_lossy().into_owned()).unwrap_or_default());
     crate::log::ok_or_note("last-opened not written",inbox_store::plan::note_opened(&o.profile,&by));}
    let fixture=store.fixture()?;if o.fixture&&!fixture{return Err(Fault::Invalid);}
    // A table added without a schema version, or left out of TABLES, stops a debug build here.
    #[cfg(debug_assertions)]
    if let Err(e)=store.check_shape(){panic!("profile shape: {e}");}
attach::clean_partial(&o.profile);
    // Round 12: every keychain item written from now on names this profile.
    if let Ok(Some(id))=store.profile_id(){secrets::set_profile_tag(&id);}
    // Sign-ins that never finished leave an item each: removed here, by the app (automatic sync
    // on) or a test profile, never by inboxctl on a real one (round 10: no keychain there).
    // Best effort and without prompts: an item that won't go is kept for the next start, and
    // the start goes on (it used to fail the start).
    if (o.automatic_sync||fixture)&&secrets::policy()!=secrets::Policy::None{
    for (key,host,file) in store.pending_credentials_unreferenced()?{
       match secrets::without_prompts(||secrets::open(&o.profile,&key,&host,fixture,file).and_then(|v|v.remove())){
          Ok(())=>store.forget_reservation(&key)?,
          Err(e)=>crate::log::note("unfinished sign-in's item kept",secrets::reason(&*e)),
       }}
    // Round 12: the items this profile's tables name, written before items named their
    // profile, are tagged now (the app only, a real profile, prompts off).
    if o.automatic_sync&&!fixture&&let Ok((named,_))=inbox_store::plan::credential_handles(&o.profile){for h in named{secrets::tag(&h,true);}}
    }
    store.init_local_journal()?;
    let(push,incoming)=mpsc::channel(32);let mut w=Worker{link:Default::default(),server_searches:0,delivery_diagnostic:o.delivery_diagnostic,out_tx:outgoing.clone(),sending:Default::default(),sendoffs:Default::default(),send_setup:Default::default(),scanning:Default::default(),compacted:false,last_command:Instant::now(),transfers:transfers.clone(),fetching:Default::default(),checks:checks.clone(),sign_in:sign_in.clone(),google_port:Default::default(),google_generation:tokio::sync::watch::channel(0).0,check_steps:Default::default(),step_id:1<<63,snippets:Default::default(),repairs:Default::default(),cleaning:Default::default(),clean_held:Default::default(),snooze_held:Default::default(),idlers:Default::default(),foreground:false,prepared:Default::default(),adding:Default::default(),diagnostics:o.http_diagnostics,demo:o.demo,#[cfg(any(target_os="macos",target_os="windows",target_os="linux"))]monitor:None,#[cfg(any(target_os="macos",target_os="windows",target_os="linux"))]native_network:o.automatic_sync&&o.network_path==NetworkPath::Unknown&&(!fixture||inbox_source::lab_var_os!("INBOX_TEST_NATIVE_PATH").is_some_and(|v|v=="1")),path:o.network_path,real_path:o.network_path,anyway:false,open_request:None,opened:None,scopes:Default::default(),in_view:Default::default(),skips:Default::default(),down:Default::default(),heads:Default::default(),flows:Default::default(),google_clients:Default::default(),meta:Arc::new(read::Meta{read_flags:read_flags.clone(),..Default::default()}),open:opencode::Open::load(&store),store,dir:o.profile.clone(),fixture,clock,poll:o.poll_interval.clamp(Duration::from_millis(100),Duration::from_secs(3600)),
      auto:o.automatic_sync,prefetch:o.prefetch,revision:1,epoch:0,accounts:Default::default(),hydrating:Default::default(),thread_bodies:Default::default(),thread_skip:Default::default(),adopt_waiting:Default::default(),snooze_waiting:Default::default(),rereading:Default::default(),invitations:Default::default(),reread_waiting:vec![],reread_fixed:0,
      jobs:JoinSet::new(),push,events:events.clone(),notes:notes.clone(),wake:wake.clone(),repaired_in_session:false,drafts:Default::default(),sure:Default::default(),draft_tx:drafts.clone(),repair_tx:repairs.clone(),peers:o.peers.clone().filter(|_|copy.is_none()),told:told.clone(),mesh:Default::default(),requests:Default::default(),arrivals:Default::default(),image_prefetch:image_prefetch::ImagePrefetch::new(&o.profile,fixture),auto_archive_signin:std::fs::read_to_string(o.profile.join("auto-archive-signin")).map_or(true,|v|v.trim()!="0"),next_signin_cache:std::cell::Cell::new(None),pending_change:None,coalescing:false,heads_read:Default::default(),resorts:Default::default(),triage:Default::default(),chat_runs:Default::default(),chat_asks:Default::default()};
    #[cfg(test)]
    {
        TEST_META
            .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(o.profile.clone(), w.meta.clone());
    }
    w.meta.told_path.store(read::path_code(o.network_path),std::sync::atomic::Ordering::Relaxed);
    // Copies of attached files nothing names any more (sent, discarded, removed).
    crate::log::ok_or_note("store: collect_blobs failed", w.store.collect_blobs(&w.dir));
    // A full disk is known from the start (DirectoryPage.disk_full), not only after a write fails.
    crate::log::ok_or_note("space_ok failed", w.space_ok());
    for c in w.store.imap_accounts()?{w.track(c.name.clone());if w.store.imap_signin_needed(&c.name)?{
        // Not tried at the start either (signin.rs): what the server said is wrong is kept.
        let why=w.store.sign_in_reason(&c.name)?;let s=w.accounts.get_mut(&c.name).ok_or(Fault::Invalid)?;s.state=SyncState::SignInNeeded;s.sign_in_reason=why;
        w.gate(&c.name);w.publish_account(&c.name);
    }else if w.store.sign_in_unsure(&c.name)?&&let Some(s)=w.accounts.get_mut(&c.name){
        // Stopped while a refusal was waited out: once more, and then the person is asked.
        s.refusals=signin::WAITED_OUT;w.gate(&c.name);
    }}
    // Accounts on a configuration file get a named client made from it (round 9), by the app
    // only (round 10: inboxctl runs it with `account adopt`).
    if w.auto{w.adopt_file_clients();}
    // Clients added before round 9 get their whole ID from the credential store: the app's
    // start only (round 11: inboxctl's read-only commands make no credential-store call).
    if w.auto{w.fill_client_ids();}
    for c in w.store.google_accounts()?{
       w.track(c.id.clone());let delay=c.not_before.saturating_sub(google::now_s());
       if let Some(s)=w.accounts.get_mut(&c.id){
          if c.needs_auth{s.state=SyncState::SignInNeeded;s.sign_in_reason=c.sign_in_reason;}
          else if delay>0{let wait=Duration::from_secs(delay);s.due=Instant::now()+wait;s.state=SyncState::Retry{cause:Fault::RateLimited(delay),delay:wait};}
       }
       // Its state and any trouble (sign in again, and why) from the first directory on.
       w.publish_account(&c.id);
    }
    if w.peers.is_some(){w.track_copied()?;}
    if w.accounts.is_empty()&&w.demo{w.seed().await?;}
    w.resume_fetches();
    w.arrivals.cursor=w.store.newest_arrival()?;
    w.prefetch_images(true);
    w.store.enable_projection(clock.offset_s)?;
    if !crate::ai::secrets::demo_unsorted()
        && (w.demo || w.store.demo_complete().unwrap_or(false))
        && w.store.triage_counts().ok().is_some_and(|(_, done)| done == 0)
    {
        let _ = w.store.seed_demo_triage(clock.now_ms);
    }
    if w.demo {
        w.demo_by_rules();
        if inbox_source::lab_var_os!("INBOX_DEMO_LOUD").is_some() {
            crate::log::ok_or_note("seed what the demo opened", w.store.seed_demo_reading(clock.now_ms));
        }
    }
    crate::log::ok_or_note("settle stale chat messages", w.store.settle_stale_chat_messages());
    w.open_keeps_to_no_ai();
    crate::log::ok_or_note("release stale AI tokens", w.store.release_stale_ai_tokens());
    w.aplos_sort_with_new_rules();
    w.ask_apple_after_start();
    w.aplos_auto_catchup();
    if w.store.triage_counts().ok().is_some_and(|(q, _)| q > 0) {
        w.triage_kick();
    }
    w.meta.read_flags.has_followups.store(w.store.has_followups()?, std::sync::atomic::Ordering::Release);
    w.revision=w.store.version()?;w.restore_warm()?;
    *w.meta.store.lock().unwrap_or_else(|p|p.into_inner())=Some(Store::open(&w.dir,false)?);
    *w.meta.store_ui.lock().unwrap_or_else(|p|p.into_inner())=Some(Store::open(&w.dir,false)?);
    Ok::<_,Fault>((w,incoming))
    }.await;
    match started{Ok(v)=>{if tries>0||announced{crate::api::clear_damage();let _said=repairs.send(RepairProgress::Repaired(v.0.store.last_repair().ok().flatten().unwrap_or_default()));(v.0.wake)();}break v}
        Err(f) if tries==0&&crate::api::DAMAGED.load(std::sync::atomic::Ordering::Relaxed)=>{tries+=1;let _said=repairs.send(RepairProgress::Repairing);
          // Debug builds only: a slow repair, for a test of a late subscriber (round 11).
          #[cfg(debug_assertions)]
          if let Some(ms)=inbox_source::lab_var!("INBOX_TEST_REPAIR_PAUSE_MS").ok().and_then(|v|v.parse::<u64>().ok()){tokio::time::sleep(Duration::from_millis(ms)).await;}
          if std::env::var_os("INBOX_DEBUG_STORE_ERRORS").is_some(){eprintln!("start: damage met ({f:?}): repairing and starting again");}}
        Err(f)=>{if tries>0{let _said=repairs.send(RepairProgress::Refused{kind:inbox_store::salvage::failed(&o.profile).unwrap_or_else(||"check".into())});}return Err(f)}}
    };
    let ev_ui=w.events.clone();let cb_ui=w.wake.clone();let push_ui=w.push.clone();let meta_ui=w.meta.clone();
    let ev_bg=w.events.clone();let cb_bg=w.wake.clone();let push_bg=w.push.clone();let meta_bg=w.meta.clone();
    *w.meta.failed_sign_in.lock().unwrap_or_else(|p|p.into_inner())=crate::api::read_failed_sign_in(&w.dir);
    let ((read_ui_stop,reads_ui),(read_bg_stop,reads_bg))=read_pipe;
    let reader_ui=std::thread::Builder::new().name("inbox-queries-ui".into()).spawn(move||{let _said=crate::SaysItsEnd{ev:ev_ui.clone(),wake:cb_ui.clone()};read::run(reads_ui,push_ui,ev_ui,cb_ui,meta_ui,clock,true)}).map_err(|_|Fault::Closed)?;
    let reader_bg=std::thread::Builder::new().name("inbox-queries-bg".into()).spawn(move||{let _said=crate::SaysItsEnd{ev:ev_bg.clone(),wake:cb_bg.clone()};read::run(reads_bg,push_bg,ev_bg,cb_bg,meta_bg,clock,false)}).map_err(|_|Fault::Closed)?;
    #[cfg(any(target_os="macos",target_os="windows",target_os="linux"))]if !w.accounts.is_empty(){w.start_network_monitor();}
    w.event(Event::Ready);
    crate::ends_for_a_test();
    // A copy of a profile has no other servers: who asks for them is told so.
    if w.peers.is_some(){w.roles_tick();}else{asks.close();}
    w.launch_check();
    w.resume_drafts();
    w.compare_folders_once();
    w.finish_resorts();
    w.sure_open();
    crate::log::ok_or_note("check messages", w.tidy_checks());
    // Set up any outstanding outgoing transport.
    w.send_setup_soon();
    if w.auto && !w.mesh_starting() {
        crate::log::ok_or_note("startup expired signin sweep", w.sweep_expired_signin().map(|_| ()));
    }

    let mut autopilot_due=Instant::now();
    let mut inbox_checked=clock.now_ms;
    loop {if *stop.borrow(){break;}
      if w.peers.is_some(){w.mesh_look();}
      // A body slot can also become free when a reader or an account is cancelled.
      w.start_arrival_bodies();
      // The day tally follows the zone: after travel or a daylight-saving change, its days are
      // re-cut at the new offset and lists asked again (list bucketing corrects the hour
      // either side of a change until then).
      let now_clock=LocalClock::now();
      if now_clock.offset_s!=w.clock.offset_s{w.clock=now_clock;w.store.enable_projection(now_clock.offset_s)?;w.changed(vec![],vec![],false,true,false,true)?;}
      let due=if w.auto && w.path!=NetworkPath::Offline{w.next_round().map(|(_,due)|due)}else{None};
      let busy = w.server_searches > 0 || !w.sendoffs.is_empty() || !w.heads.is_empty()
          || !w.thread_bodies.is_empty() || !w.fetching.is_empty() || w.hydrating.values().any(|j| !j.spec)
          || w.accounts.values().any(|a| a.writing);
      w.link.busy.send_if_modified(|old| { let changed = *old != busy; *old = busy; changed });
      let hd=if w.auto&&w.path!=NetworkPath::Offline{w.accounts.iter().filter(|(a,s)|s.job.is_some()&&s.deep&&!w.heads.contains_key(*a)).map(|(_,s)|s.next_head).min()}else{None};
      let mut send_due=None;
      if w.auto && w.path!=NetworkPath::Offline{
          // (A look between two changes counts as writing, and gives way to a mail: schedule_mail.)
          for(a,s) in &w.accounts{if (!s.writing || s.between.is_some()) && s.state!=SyncState::SignInNeeded
              && let Some(t)=w.store.next_hold(a)?{
                  let at=Instant::now()+Duration::from_millis((t-submission::now()).clamp(0,10_000) as u64);
                  let at=if matches!(s.state,SyncState::Retry{..}) {at.max(s.due)}else{at};
                  let at=s.sends.until().map_or(at,|t|at.max(t));
                  if send_due.as_ref().is_none_or(|(prev,_):&(Instant,String)|at<*prev){send_due=Some((at,a.clone()));}
              }}
          // A change that failed waits its own time and wakes the account when its next try may come,
          // without cutting off a round under way, waking before the server's cooldown or Retry backoff,
          // or crowding other accounts when all sync slots are full.
          if w.accounts.values().filter(|s| s.job.is_some()).count() < reconnect::PLACES {
              for (a, s) in &w.accounts {
                  if !s.writing
                      && (s.job.is_none() || s.deep)
                      && s.state != SyncState::SignInNeeded
                      && !w.proving(a)
                      && s.refusals == 0
                      && (w.peers.is_none() || w.fetches(a))
                      && let Some(until) = s.changes.until()
                      && w.store.next_write(a, 0)?.is_some()
                  {
                      let cool = s.cooldown.lock().unwrap_or_else(|p| p.into_inner()).remaining();
                      let at = if matches!(s.state, SyncState::Retry { .. }) { until.max(s.due) } else { until };
                      let at = if cool.is_zero() { at } else { at.max(Instant::now() + cool) };
                      if send_due.as_ref().is_none_or(|(prev, _): &(Instant, String)| at < *prev) {
                          send_due = Some((at, a.clone()));
                      }
                  }
              }
          }
      }
      // A discarded continued draft's server copy goes when its undo window ends.
      let mut clean_due=None;
      if w.auto && w.path!=NetworkPath::Offline{
          for a in w.accounts.keys(){if !w.cleaning.contains(a)&&(w.peers.is_none()||w.fetches(a))&& let Ok(Some(t))=w.store.draft_cleanup_next(a){
              let at=Instant::now()+Duration::from_millis((t-submission::now()).clamp(0,10_000) as u64);
              let at=w.clean_held.get(a).and_then(outgoing::Held::until).map_or(at,|t|at.max(t));
              if clean_due.as_ref().is_none_or(|(prev,_):&(Instant,String)|at<*prev){clean_due=Some((at,a.clone()));}
          }}
      }
      let expiry=w.prepared.values().map(|p|p.expires).min();
      // A draft's quiet ended (or FlushDraft): saved to the account.
      let draft_due=w.next_draft_due();
      let sure_due=w.sure_due();
      // A snooze's return or a scheduled send (round 11): the app only (automatic sync).
      // An unreadable message's next read (round 12): the app only (automatic sync), online.
      let problem_due=if w.auto&&w.path!=NetworkPath::Offline{w.next_problem_due().map(|t|Instant::now()+Duration::from_millis((t-submission::now()).clamp(0,3_600_000) as u64))}else{None};
      let later_due=if w.auto&&!w.mesh_starting(){w.next_later().map(|t|Instant::now()+Duration::from_millis((t-submission::now()).clamp(0,3_600_000) as u64))}else{None};
      // New mail for OpenCode to read (Settings › OpenCode), when the person connected one.
      let open_due=w.open_due();
      let arrival_due=w.arrival_deadline();
      let triage_due=w.triage_due();
      let triage_hold_due=w.triage_hold_due();
      // Index existing mail for search in small transactions while nothing else is waiting.
      let indexing=w.store.search_backlog().unwrap_or(0)>0;
      tokio::select!{
        _=w.meta.fresh_notify.notified()=>{crate::log::ok_or_note("fresh reset failed",w.flush_pending_fresh());},
        _=tokio::time::sleep_until(triage_due.unwrap_or_else(Instant::now).into()),if triage_due.is_some()=>w.triage_tick(),
        _=tokio::time::sleep_until(triage_hold_due.unwrap_or_else(Instant::now).into()),if triage_hold_due.is_some()=>{crate::log::ok_or_note("release triage holds",w.aplos_release_holds());},
        _=tokio::time::sleep_until(arrival_due.unwrap_or_else(Instant::now).into()),if arrival_due.is_some()=>w.release_arrivals(),
        _=tokio::time::sleep_until(expiry.unwrap_or_else(Instant::now).into()),if expiry.is_some()=>w.prepared.retain(|_,p|p.expires>Instant::now()),
        _=tokio::time::sleep(Duration::from_millis(5)),if indexing=>{crate::log::ok_or_note("search index step failed", w.store.index_some());},
        _=tokio::time::sleep_until(hd.unwrap_or_else(Instant::now).into()),if hd.is_some()=>{let ready=w.accounts.iter().filter(|(a,s)|s.job.is_some()&&s.deep&&!w.heads.contains_key(*a)&&s.next_head<=Instant::now()).map(|(a,_)|a.clone()).collect::<Vec<_>>();let every=w.pass_head_interval();for a in ready{if let Some(s)=w.accounts.get_mut(&a){s.next_head=Instant::now()+every;}crate::log::ok_or_note("check_head failed",w.check_head(&a,None));}}
        _=tokio::time::sleep_until(send_due.as_ref().map(|v|v.0).unwrap_or_else(Instant::now).into()),if send_due.is_some()=>{if let Some((_,a))=send_due{w.schedule_mail(&a)?;}}
        _=tokio::time::sleep_until(clean_due.as_ref().map(|v|v.0).unwrap_or_else(Instant::now).into()),if clean_due.is_some()=>{if let Some((_,a))=clean_due&& !w.clean_drafts_for(&a,None).unwrap_or(false){crate::log::ok_or_note("store: draft_cleanup_defer failed",w.store.draft_cleanup_defer(&a));}}
        _=tokio::time::sleep_until(draft_due.unwrap_or_else(Instant::now).into()),if draft_due.is_some()=>w.drafts_tick(),
        _=tokio::time::sleep_until(sure_due.unwrap_or_else(Instant::now).into()),if sure_due.is_some()=>w.sure_tick(),
        _=tokio::time::sleep_until(problem_due.unwrap_or_else(Instant::now).into()),if problem_due.is_some()=>{crate::log::ok_or_note("unreadable tick failed",w.problems_tick().map(|_|()));},
        _=tokio::time::sleep_until(later_due.unwrap_or_else(Instant::now).into()),if later_due.is_some()=>{crate::log::ok_or_note("later tick failed",w.later_tick());},
        _=tokio::time::sleep_until(open_due.unwrap_or_else(Instant::now).into()),if open_due.is_some()=>w.open_turn(None,false).await,
        ask=roles::turn(&mut asks,w.roles_due()),if w.peers.is_some()=>w.mesh_turn(ask),
        _=stop.changed()=>break,
        _=tokio::time::sleep_until(autopilot_due.into())=>{
            let now=LocalClock::now().now_ms;
            if w.store.advance_inbox_window(inbox_checked,now)? { w.changed(vec![],vec![],true,true,false,false)?; }
            inbox_checked=now;
            w.autopilot_turn();autopilot_due=Instant::now()+Duration::from_secs(60);
        },
        req=commands.recv()=>if let Some((id,c,asker,key))=req{
          w.last_command=Instant::now();
          crate::log::ok_or_note("fresh reset failed",w.flush_pending_fresh());
          w.coalescing=true;
          let mut first=Some((id,c,asker,key));
          let mut handled=0usize;
          while let Some((id,c,asker,key))=first.take().or_else(||if handled<CHANGE_COALESCE_MAX_BATCH{commands.try_recv().ok()}else{None}){
            handled+=1;
            if key.is_some_and(|k|w.request_seen(id,k)){}else if let Err(f)=w.command(id,c,asker).await{w.reply(id,Err(f));}
          }
          w.coalescing=false;
          w.flush_change();
        }else{break;},
        p=incoming.recv()=>if let Some(p)=p{match p{Push::CheckStep{command,reply}=>{
          let id=w.step_id;w.step_id+=1;w.check_steps.lock().unwrap_or_else(|p|p.into_inner()).insert(id,reply);
          if let Err(f)=w.command(id,command,Asker::ThisComputer).await{w.reply(id,Err(f))}
        },other=>w.push_page(other).await}},
        // (A job that a fault ended after its work, in what it says: nothing waits for it any more.)
        done=w.jobs.join_next(), if !w.jobs.is_empty()=>match done{Some(Ok(d))=>w.finish(d).await,Some(Err(e)) if !e.is_cancelled()=>crate::log::note("a job broke as it ended",""),_=>()},
        _=tokio::time::sleep_until(due.unwrap_or_else(Instant::now).into()), if due.is_some()=>{
          // Each at most once here: one that can't start is due again later.
          for _ in 0..w.accounts.len(){
            let Some((a,_))=w.next_round().filter(|(_,due)|*due<=Instant::now())else{break};
            if let Err(f)=w.start_sync(&a,None,None){w.sync_end(&a,Err(f));}
          }}
      }
      w.send_setup_tick();
      for change in w.store.take_outgoing_changes()?{if outgoing.send(change).is_ok(){(w.wake)()}}
      if !w.compacted && w.last_command.elapsed()>=Duration::from_secs(60){w.idle_compact();}
      // Damage met in this session (by a read or the worker): repaired now, once a session.
      if crate::api::DAMAGED.load(std::sync::atomic::Ordering::Relaxed)&&!w.repaired_in_session{w.repair_now()?;}
      // A slow scrub when quiet (test hook: INBOX_TEST_SCRUB_NOW for a marked fixture).
      if w.last_command.elapsed()>=Duration::from_secs(60) || (w.fixture && inbox_source::lab_var_os!("INBOX_TEST_SCRUB_NOW").is_some()){if w.peers.is_some(){w.idle_scrub_here();}else{w.idle_scrub();}}
    }
    w.flush_change();
    w.cancel_triage();
    w.cancel_all_chats();
    if w.peers.is_some(){w.leave_now();}
    w.flush_drafts_at_quit().await;
    w.withdraw_sends(None);
    drop(incoming);w.jobs.shutdown().await;let _stopped_ui=read_ui_stop.send(None);let _stopped_bg=read_bg_stop.send(None);let readers=[reader_ui.join(),reader_bg.join()];w.release_google_budgets().await?;
    // Fold the write-ahead log back into the database so a quit leaves no large -wal file.
    #[cfg(any(target_os="macos",target_os="windows",target_os="linux"))]{w.monitor=None;}
    w.store.checkpoint()?;
    // (A reading thread that a fault ended keeps nothing above from being finished.)
    if readers.iter().any(|ended|ended.is_err()){return Err(Fault::Closed);}Ok(())
 })
}
/// Whether it was said of each of `keys` what the person saw. Then a change is taken at any revision: what could
/// have come to them since is looked at itself, and mail the engine reads meanwhile holds nothing up.
fn all_seen(seen: &[Shown], keys: &[Key]) -> bool {
    !keys.is_empty() && keys.iter().all(|k| seen.iter().any(|s| s.key == *k))
}
/// Not done: mail came to the conversation that the person hadn't seen (`Shown`).
pub(super) fn came_meanwhile() -> Fault {
    Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "cameMeanwhile"))
}
impl Worker {
    /// When a draft row is missing, check whether another device has it held/scheduled
    /// (`draftSending`) or already committed/gone out (`sentElsewhere`, past the 128-row
    /// `ListOutgoing` limit) instead of reporting a generic storage fault.
    pub(super) fn missing_draft_fault(&self, id: &str, err: inbox_store::Error) -> Fault {
        if err.is_not_found() {
            if self.store.draft_sending(id).unwrap_or(false) {
                return Fault::Provider(s::ProviderFailure::local(
                    s::FailureKind::NotFound,
                    "draftSending",
                ));
            }
            if self.store.draft_gone_out(id).unwrap_or(false) {
                return Fault::Provider(s::ProviderFailure::local(
                    s::FailureKind::NotFound,
                    "sentElsewhere",
                ));
            }
        }
        err.into()
    }
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    fn start_network_monitor(&mut self) {
        if self.native_network && self.monitor.is_none() {
            self.monitor = network::Monitor::start(self.push.clone());
            // A new helper is asked again to tell the system's sleep.
            self.mesh_monitor_started();
            if self.auto {
                self.watch_power();
            }
        }
    }
    fn event(&self, e: Event) {
        if self.events.send(e).is_ok() {
            (self.wake)();
        }
    }
    fn notice(&self, n: Notice) {
        if self.notes.send(n).is_ok() {
            (self.wake)();
        }
    }
    /// A sign-in to add an account ended (round 8): an account saved clears the profile's
    /// failed sign-in record; a failure while the profile has no account writes it, so an app
    /// opening the profile says so instead of showing the demo. A cancel (Stale) or a different
    /// address not kept saves nothing by the person's choice and isn't recorded.
    fn note_sign_in(&mut self, kind: &str, r: &Result<Answer>) {
        let rec = match r {
            Ok(Answer::Connected | Answer::ConnectedReadOnly) => None,
            Ok(_) | Err(Fault::Stale | Fault::Closed) => return,
            Err(_) if !self.accounts.is_empty() => return,
            Err(f) => Some(FailedSignIn { at_ms: submission::now(), kind: kind.into(), fault: f.code(), words: f.to_string().replace(['\r', '\n'], " ") }),
        };
        let path = self.dir.join(crate::api::SIGN_IN_FAILED);
        let had = self.meta.failed_sign_in.lock().unwrap_or_else(|p| p.into_inner()).is_some();
        if rec.is_none() && !had {
            return;
        }
        match &rec {
            Some(f) => {
                let _written = std::fs::write(&path, format!("{}\n{}\n{}\n{}\n", f.at_ms, f.kind, f.fault, f.words));
            }
            None => {
                let _removed = std::fs::remove_file(&path);
            }
        }
        *self.meta.failed_sign_in.lock().unwrap_or_else(|p| p.into_inner()) = rec;
        crate::log::ok_or_note("change not announced", self.changed(vec![], vec![], true, false, false, false));
    }
    fn reply(&self, id: u64, r: Result<Answer>) {
        // Every draft answered says where it is saved; one already gone out keeps SentElsewhere.
        let r = r.map(|a| match a {
            Answer::Draft(mut d) => {
                if d.server != DraftServer::SentElsewhere {
                    d.server = self.draft_server(&d);
                }
                d.other_version = self.draft_other(&d.id);
                Answer::Draft(d)
            }
            Answer::Attached { attachment, mut draft } => {
                if draft.server != DraftServer::SentElsewhere {
                    draft.server = self.draft_server(&draft);
                }
                draft.other_version = self.draft_other(&draft.id);
                Answer::Attached { attachment, draft }
            }
            a => a,
        }).map_err(reconnect::plainly);
        if id >= 1 << 63 {
            if let Some(tx) = self
                .check_steps
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id)
            {
                let _sent = tx.send(r);
            }
            return;
        }
        self.request_answered(id, &r);
        self.event(Event::Reply { id, result: r });
    }
    fn track(&mut self, a: String) {
        if self.peers.is_some() {
            self.note_mailbox(&a);
        }
        self.epoch += 1;
        signin::open(&self.dir, &a);
        self.accounts.insert(
            a,
            Watch {
                cooldown: Default::default(),
                head_start: Arc::new(s::download::GMAIL_IMAP_HEAD_START.into()),
                writing: false,
                epoch: self.epoch,
                run: self.epoch,
                limit: None,
                next_head: Instant::now() + self.poll,
                deep: false,
                due: Instant::now(),
                attempt: 0,
                tries: Default::default(),
                fail_since: None,
                state: SyncState::Idle,
                job: None,
                request: None,
                delta: Delta::default(),
                sign_in_reason: None,
                refusals: 0,
                sends: outgoing::Held::default(),
                changes: outgoing::Held::default(),
                batch_max: batch::MOST,
                refused_at: None,
                sending_refused: false,
                asked: false,
                held_back: false,
                refused: BTreeSet::new(),
                retry_folders: false,
                front_due: true,
                head_ms: 0,
                fresh_ms: 0,
                checked: None,
                after_change: false,
                news: false,
                stood: None,
                between: None,
                rights_checked: None,
                rights_asked: BTreeSet::new(),
            },
        );
    }
    async fn seed(&mut self) -> Result<()> {
        if self.store.demo_complete()? {
            if !crate::ai::secrets::demo_unsorted() {
                let _ = self
                    .store
                    .seed_demo_triage(jiff::Timestamp::now().as_millisecond());
            }
            return Ok(());
        }
        let cfg = self.store.demo()?;
        let sources = source_synthetic::accounts(cfg.seed, cfg.epoch_ms, cfg.offset_s, cfg.scale);
        for source in sources {
            let d = source.discover().await?;
            self.store.register(&d)?;
            loop {
                let p = source
                    .pull(s::PullRequest {
                        stream: d.stream.clone(),
                        progress: self.store.progress(&d.account, &d.stream)?,
                        page_size: 64,
                                    new_only: false,
                    })
                    .await?;
                if self.store.ingest(&d.account, &d.stream, p)? {
                    break;
                }
            }
            while let Some((id, op)) = self.store.next_op(&d.account)? {
                self.store.settle(&d.account, id, source.apply(op).await?)?;
            }
            self.store
                .record_sync_time(&d.account, jiff::Timestamp::now().as_millisecond())?;
        }
        if !crate::ai::secrets::demo_unsorted() {
            let _ = self
                .store
                .seed_demo_triage(jiff::Timestamp::now().as_millisecond());
        }
        Ok(())
    }
    fn flush_pending_fresh(&mut self) -> Result<()> {
        loop {
            let req = self.meta.fresh_requested.load(std::sync::atomic::Ordering::Acquire);
            if self.meta.fresh_applied.load(std::sync::atomic::Ordering::Acquire) >= req {
                return Ok(());
            }
            let scope = self.meta.fresh_target.lock().unwrap_or_else(|p| p.into_inner()).clone();
            self.store.reset_fresh(scope.as_deref())?;
            self.meta.fresh_applied.store(req, std::sync::atomic::Ordering::Release);
        }
    }
    fn flush_change(&mut self) {
        let Some(p) = self.pending_change.take() else { return };
        self.notice(Notice::Changed {
            revision: p.revision,
            accounts: p.accounts.into_iter().collect(),
            threads: if p.whole_account { vec![] } else { p.threads.into_iter().collect() },
            directory: p.directory,
            list: p.list,
            reader: p.reader,
            whole_account: p.whole_account,
        });
    }
    fn changed(
        &mut self,
        accounts: Vec<String>,
        mut keys: Vec<Key>,
        directory: bool,
        list: bool,
        reader: bool,
        mut whole: bool,
    ) -> Result<()> {
        if keys.len() > 512 {
            keys.clear();
            whole = true;
        }
        if directory {
            // An account, its sign-in or its server changed: sending may be checked now.
            self.send_setup_soon();
        }
        self.revision = self.store.version()?;
        self.next_signin_cache.set(None);
        if !self.coalescing {
            self.notice(Notice::Changed {
                revision: self.revision,
                accounts,
                threads: keys,
                directory,
                list,
                reader,
                whole_account: whole,
            });
            return Ok(());
        }
        let p = self.pending_change.get_or_insert_with(|| PendingChange {
            revision: self.revision,
            accounts: BTreeSet::new(),
            threads: BTreeSet::new(),
            directory: false,
            list: false,
            reader: false,
            whole_account: false,
        });
        p.revision = p.revision.max(self.revision);
        p.accounts.extend(accounts);
        p.directory |= directory;
        p.list |= list;
        p.reader |= reader;
        p.whole_account |= whole;
        if p.whole_account {
            p.threads.clear();
        } else {
            p.threads.extend(keys);
            if p.threads.len() > 512 {
                p.threads.clear();
                p.whole_account = true;
            }
        }
        Ok(())
    }
    /// Say why a message has not gone yet, and when it is tried again.
    fn explained(&self, mut o: inbox_store::submission::Outgoing) -> inbox_store::submission::Outgoing {
        use inbox_store::submission::Waiting;
        let trouble = self.meta.trouble.read().unwrap_or_else(|p| p.into_inner()).get(&o.account).copied();
        let kind = |t: Trouble| match t.kind {
            TroubleKind::Offline => "offline",
            TroubleKind::SignIn => "signIn",
            TroubleKind::ServerRefusing => "serverRefusing",
            TroubleKind::Certificate => "certificate",
            TroubleKind::RateLimited => "rateLimited",
            TroubleKind::Unavailable => "unavailable",
            TroubleKind::Storage => "storage",
            TroubleKind::Other => "other",
        };
        let now = submission::now();
        if o.state == "submitting" {
            o.progress = self.sending.lock().unwrap_or_else(|p| p.into_inner()).get(&o.id).filter(|s| s.total > 0).map(|s| (s.sent, s.total));
        }
        o.waiting = match (o.state.as_str(), trouble) {
            ("scheduled", _) => Some(Waiting { reason: "scheduled", next_try_ms: Some(o.due_ms) }),
            ("held", _) if o.due_ms > now => Some(Waiting { reason: "held", next_try_ms: Some(o.due_ms) }),
            ("held" | "uncertain" | "unconfirmed", _) if self.path == NetworkPath::Offline => Some(Waiting { reason: "offline", next_try_ms: None }),
            ("held" | "uncertain" | "unconfirmed", Some(t)) => Some(Waiting { reason: kind(t), next_try_ms: t.next_attempt_ms }),
            // The account is fine and this send isn't: why, and when it goes again.
            ("held" | "uncertain", None) if let Some((why, at)) = self.accounts.get(&o.account).and_then(|w| w.sends.told()) => {
                Some(Waiting { reason: kind(Trouble { kind: why.trouble_kind(), since_ms: now, attempts: 0, next_attempt_ms: None, reason: None }), next_try_ms: Some(now + at.as_millis() as i64) })
            }
            ("uncertain" | "unconfirmed", None) => Some(Waiting { reason: "checking", next_try_ms: None }),
            // Due and the account is fine: it goes on the next turn of the worker, where automatic
            // sync runs (the app); elsewhere only DriveOutgoing sends it.
            ("held", None) if self.auto => Some(Waiting { reason: "held", next_try_ms: Some(now) }),
            ("held", None) => Some(Waiting { reason: "manual", next_try_ms: None }),
            _ => None,
        };
        o
    }
    fn notify_account(&self, a: &str) {
        self.publish_account(a);
        if let Some(s) = self.accounts.get(a) {
            self.notice(Notice::Account {
                account: a.into(),
                state: s.state.clone(),
                delta: s.delta.clone(),
            });
        }
    }
    /// Labels' counts read beside a pass. Once it has ended the local ones are true, and nothing
    /// would forget these.
    fn keep_counts(&mut self, a: &str, epoch: u64, counts: Vec<s::Change>) -> Result<()> {
        let p = self.store.progress(a, source_gmail::STREAM)?;
        if !self.accounts.get(a).is_some_and(|w| w.run == epoch) || p.checkpoint.is_some() && p.continuation.is_none() {
            return Err(Fault::Stale);
        }
        self.store.ingest_counts(a, counts)?;
        self.changed(vec![a.to_owned()], vec![], true, false, false, false)
    }
    /// Round 12: a place whose pass has ended: the provider's count it was shown with is
    /// compared once with the local one (a difference logged with both: sync lost or kept
    /// something, or mail came or went meanwhile) and forgotten; the local count takes over.
    fn settle_provider_counts(&mut self, a: &str) -> Result<()> {
        let rows = self.store.provider_counts(a)?;
        if rows.is_empty() {
            return Ok(());
        }
        let google = self.google_config(a)?.is_some();
        let mut compared = vec![];
        for (b, total, unread, conversations) in rows {
            let p = self.store.progress(a, if google { source_gmail::STREAM } else { &b })?;
            if p.checkpoint.is_none() || p.continuation.is_some() {
                continue;
            }
            let (lt, lu) = self.store.local_count(a, &b, conversations)?;
            if (lt, lu) != (total, unread) {
                crate::log::note("provider count differs at the end of a pass", format!("{b}: the provider said total={total} unread={unread}, here total={lt} unread={lu} ({})", if conversations { "conversations" } else { "messages" }));
            }
            compared.push((b.clone(), total, unread, lt, lu, conversations));
            self.store.forget_provider_count(a, &b)?;
        }
        // Round 13: the comparison kept as the account's step check (counts read during the
        // pass: mail that came or went meanwhile can show as a difference).
        if !compared.is_empty() {
            self.record_step(a, compared)?;
        }
        self.publish_account(a);
        Ok(())
    }
    /// Round 13: a check of the account against the provider's own counts when due: caught up
    /// (no pass running), nothing waiting to reach the provider, the last check six hours ago or
    /// none.
    fn check_step_due(&mut self, a: &str) -> Result<()> {
        let last = self.store.step_check(a)?.map(|v| v.0);
        if last.is_some_and(|t| submission::now() - t < 6 * 3_600_000) || self.store.pending_changes(a)? > 0 {
            return Ok(());
        }
        self.check_step(a, None)
    }
    /// Round 13: the provider's own counts for the account's Inbox, read now; compared in
    /// finish_step. request: CheckStep's, answered with the result.
    fn check_step(&mut self, a: &str, request: Option<u64>) -> Result<()> {
        if self.store.pending_changes(a)? > 0 {
            return Err(Fault::Stale);
        }
        // Gmail's own count is its Inbox's; any other server is asked for each folder read here.
        let gmail = self.google_config(a)?.is_some() || self.config(a).is_ok_and(|c| c.caps.split_whitespace().any(|v| v.eq_ignore_ascii_case("X-GM-EXT-1")));
        let places = if gmail { vec![self.store.collection_role(a, "inbox")?] } else { self.store.read_folders(a)? };
        let remote = self.remote(a)?;
        let dir = self.dir.clone();
        let epoch = self.accounts.get(a).ok_or(Fault::Invalid)?.epoch;
        let a1 = a.to_owned();
        self.jobs.spawn(async move {
            let result = caught("counts", async {
                let (src, _, _) = remote.open_source(&dir, false).await?;
                let counts = src.place_counts(&places).await?;
                let _closed = src.close().await;
                Ok::<_, Fault>(counts)
            })
            .await;
            Done::StepCounts { request, a: a1, epoch, result }
        });
        Ok(())
    }
    /// Round 13: the counts read compared with the local ones; one line in the log and the
    /// account's fact.
    fn finish_step(&mut self, a: &str, epoch: u64, counts: Vec<(String, u64, u64, bool)>) -> Result<StepCheck> {
        if !self.accounts.get(a).is_some_and(|w| w.epoch == epoch) {
            return Err(Fault::Stale);
        }
        let mut rows = vec![];
        for (b, total, unread, conversations) in counts {
            let (lt, lu) = self.store.local_count(a, &b, conversations)?;
            rows.push((b, total as usize, unread as usize, lt, lu, conversations));
        }
        // IMAP: where the counts differ a mark here is wrong, or mail is, and on a server that only
        // tells what has changed no round would find it. So the next one reads that folder's marks
        // whole: once for each check, as any round does it, so that a change made here and still
        // on its way wins. (Two wrong marks that cancel out leave the counts equal, and stay.)
        if !self.google_clients.contains_key(a) && self.store.pending_changes(a)? == 0 {
            let mut again = 0;
            for r in rows.iter().filter(|r| (r.1, r.2) != (r.3, r.4)) {
                again += usize::from(self.store.read_marks_again(a, &r.0)?);
            }
            if again > 0 {
                crate::log::note("step check", format!("{a}: the marks of {again} folder(s) are read again"));
                if let Some(w) = self.accounts.get_mut(a).filter(|w| w.job.is_none() && w.tried()) {
                    w.due = Instant::now();
                }
            }
        }
        self.record_step(a, rows)
    }
    /// Keep a check's result (rows: place, provider total and unread, local total and unread,
    /// conversations?) and say it in one line.
    fn record_step(&mut self, a: &str, rows: Vec<(String, usize, usize, usize, usize, bool)>) -> Result<StepCheck> {
        let now = submission::now();
        let differ: Vec<_> = rows.iter().filter(|r| (r.1, r.2) != (r.3, r.4)).cloned().collect();
        let ok = differ.is_empty();
        self.store.set_step_check(a, now, ok, &differ)?;
        let names: std::collections::HashMap<String, String> = self.store.catalog()?.boxes.into_iter().filter(|b| b.account == a).map(|b| (b.id, b.name)).collect();
        let check = crate::api::step_from(now, ok, differ, &names);
        if ok {
            crate::log::note("step check", format!("{a}: in step with the provider ({} place{})", rows.len(), if rows.len() == 1 { "" } else { "s" }));
        } else {
            crate::log::note("step check", format!("{a}: differs from the provider: {}", check.differences.iter().map(|d| format!("{} provider {}/{} here {}/{} {}", d.place, d.provider.total, d.provider.unread, d.here.total, d.here.unread, d.unit)).collect::<Vec<_>>().join("; ")));
        }
        self.publish_account(a);
        Ok(check)
    }
    /// An account's state and trouble, for the directory (no notice).
    fn publish_account(&self, a: &str) {
        if let Some(s) = self.accounts.get(a) {
            self.meta
                .states
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .insert(a.to_owned(), s.state.clone());
            // The truth about a failing account: its kind, since when, and the next try.
            let now = submission::now();
            let at = |i: Instant| now + i.saturating_duration_since(Instant::now()).as_millis() as i64;
            let trouble = match &s.state {
                SyncState::SignInNeeded => Some(Trouble { kind: TroubleKind::SignIn, since_ms: s.fail_since.unwrap_or(now), attempts: u32::from(s.attempt), next_attempt_ms: None, reason: s.sign_in_reason }),
                SyncState::Retry { cause, .. } => {
                    let offline = self.path == NetworkPath::Offline;
                    // The network path is the truth for "offline": with a path, a server that
                    // refuses or doesn't answer is this account's trouble, not the Mac's.
                    // A path not known (no monitor) isn't evidence of none either: unreachable.
                    let unreachable = !offline && matches!(cause, Fault::Offline);
                    let full = matches!(cause, Fault::Storage) && crate::api::DISK_FULL.load(std::sync::atomic::Ordering::Relaxed);
                    Some(Trouble {
                        // A refusal by permission says which ("apiNotEnabled": the Gmail API is off in
                        // the person's own client's project; "adminPolicy"…).
                        reason: if offline { Some("networkGone") } else if unreachable { Some("serverUnreachable") } else if full { Some("diskFull") } else if cause.code() == signin::UNSURE { Some(signin::UNSURE) } else if let Fault::Provider(p) = cause && p.kind == s::FailureKind::Permission { Some(p.reason) } else if let Fault::Provider(p) = cause && p.at().is_some() { Some(p.reason_at()) } else { None },
                        kind: if offline { TroubleKind::Offline } else if unreachable { TroubleKind::Unavailable } else { cause.trouble_kind() },
                        since_ms: s.fail_since.unwrap_or(now),
                        attempts: u32::from(s.attempt),
                        // When the backoff tries next (on a return of the path, at once).
                        next_attempt_ms: (!offline).then(|| at(s.due)),
                    })
                }
                _ if s.sending_refused => {
                    let own = self.store.smtp(a).ok().flatten().is_some_and(|s| s.credential.is_some());
                    Some(Trouble { kind: TroubleKind::SignIn, since_ms: now, attempts: 0, next_attempt_ms: None, reason: Some(if own { "outgoingRefused" } else { "sendingRefused" }) })
                }
                _ => None,
            };
            let mut t = self.meta.trouble.write().unwrap_or_else(|p| p.into_inner());
            match trouble {
                Some(v) => t.insert(a.to_owned(), v),
                None => t.remove(a),
            };
        }
    }
    fn edit(
        &mut self,
        target: Target,
        q: ViewQuery,
        revision: u64,
        edit: Edit,
        left: &[Key],
        seen: &[Shown],
    ) -> Result<Option<i64>> {
        let told = match &target {
            Target::Thread(k) => all_seen(seen, std::slice::from_ref(k)),
            Target::Threads(keys) => all_seen(seen, keys),
            Target::Stack(_) => false,
        };
        if !told && self.store.version()? != revision {
            return Err(Fault::Stale);
        }
        let mut keys = list::targets(&self.store, &target, &q, LocalClock::now())?;
        keys.retain(|k| !left.contains(k));
        if keys.iter().any(|k| self.accounts.contains_key(&k.account)) {
            return Err(Fault::ReadOnly);
        }
        let scope = list::scope(&q);
        let act = match edit {
            Edit::Read(v) => MailAction::Read(v),
            Edit::Star(v) => MailAction::Star(v),
            Edit::Archive => MailAction::Archive,
            Edit::Trash => MailAction::Trash,
        };
        let mut entries = vec![];
        for k in &keys {
            let Some(ids) = self.store.targets_seen(scope, &act, &k.account, &k.id, seen)? else { continue };
            if ids.is_empty() {
                // A receipt filed already is done: nothing to change, and still in Receipts.
                if matches!(edit, Edit::Archive) && !self.store.scoped_targets(scope, &k.account, &k.id)?.is_empty() {
                    continue;
                }
                return Err(Fault::Stale);
            }
            entries.extend(ids.into_iter().map(|i| (k.account.clone(), i)));
        }
        if entries.is_empty() {
            return if keys.is_empty() { Err(Fault::Invalid) } else { Ok(None) };
        }
        let Some(id) = self.store.local_edit(&entries, scope, edit)? else {
            return Ok(None);
        };

        self.changed(
            keys.iter()
                .map(|k| k.account.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            keys,
            true,
            true,
            true,
            false,
        )?;
        Ok(Some(id))
    }
    async fn command(&mut self, id: u64, c: Command, asker: Asker) -> Result<()> {
        if asker == Asker::AnotherDevice && c.local_only() {
            return Err(Fault::Invalid);
        }
        // A test profile's servers are this computer's own (loopback).
        let public = asker == Asker::AnotherDevice && !self.fixture;
        let answer = match c {
            Command::TestSmtp {
                account,
                host,
                port,
                tls,
                user,
                password,
                sent,
                append,
            } => {
                self.test_smtp(id, &account, host, port, tls, user, password, sent, append, asker)?;
                return Ok(());
            }
            Command::RunSendCheck { from, to, reply } => {
                let from = self.account_id(&from)?;
                let to = self.account_id(&to)?;
                if from == to && reply {
                    return Err(Fault::Invalid);
                }
                let (push, progress, wake) =
                    (self.push.clone(), self.checks.clone(), self.wake.clone());
                self.jobs.spawn(async move {
                    Done::FinishedCheck {
                        request: id,
                        result: caught("check", check::run(id, from, to, reply, push, progress, wake)).await,
                    }
                });
                return Ok(());
            }
            Command::RenameAccount { account, name } => {
                let a = self.account_id(&account)?;
                if self
                    .flows
                    .values()
                    .any(|f| f.name == name || f.name == account)
                {
                    return Err(Fault::Full);
                }
                self.store.rename_account(&a, &name)?;
                self.changed(vec![a], vec![], true, false, false, false)?;
                Answer::Configured
            }
            Command::BeginSendCheck { from, to, reply } => {
                let a = self.account_id(&from)?;
                let b = self.account_id(&to)?;
                if a == b && reply {
                    return Err(Fault::Invalid);
                }
                let sender = if reply { &b } else { &a };
                if self.google_config(sender)?.is_some() {
                    self.require_mail_writes(sender)?;
                    if self.store.aliases_due(sender, submission::now())? {
                        let account = sender.clone();
                        let epoch = self.accounts[&account].epoch;
                        let remote = self.remote(&account)?;
                        let dir = self.dir.clone();
                        self.jobs.spawn(async move {
                            let result = caught("check", async {
                                let (src, _, _) = remote.open_source(&dir, false).await?;
                                Ok(src.send_as().await?)
                            })
                            .await;
                            Done::CheckIdentities {
                                id,
                                from: a,
                                to: b,
                                reply,
                                account,
                                epoch,
                                result,
                            }
                        });
                        return Ok(());
                    }
                }
                Answer::Submission(self.begin_send_check(&a, &b, reply)?)
            }
            Command::ConfirmSendCheck(op) => {
                self.confirm_send_check(id, op)?;
                return Ok(());
            }
            Command::DriveOutgoing(op) | Command::RetrySend(op) => {
                let retry = matches!(c, Command::RetrySend(_));
                let s = self.store.outgoing(op)?;
                // "Check again" looks as "Send again" does.
                if !retry && self.sure_can(&s) {
                    return self.sure_look(&s.account, vec![op], sure::After::Say(id, op));
                }
                // No answer where nobody can look: it would read as "looked, and it isn't in Sent", and be written again.
                if !retry && s.check_to.is_none() && sure::in_doubt(&s) {
                    return Err(self.sure_why_not(&s.account));
                }
                if !retry && (s.state == "submitting" || s.filing == "filing") {
                    return Err(Fault::Full);
                }
                if retry && s.state != "unconfirmed" {
                    return Err(Fault::Invalid);
                }
                if !retry
                    && (s.state == "held" && s.due_ms > submission::now()
                        || !matches!(s.state.as_str(), "held" | "uncertain")
                            && !(s.state == "unconfirmed" && s.check_to.as_deref() == Some(&s.account))
                            && !matches!(s.filing.as_str(), "deciding" | "pending" | "uncertain"))
                {
                    Answer::Submission(s)
                } else {
                    if self
                        .accounts
                        .get(&s.account)
                        .is_none_or(|w| w.job.is_some())
                    {
                        return Err(Fault::Full);
                    }
                    self.start_delivery(op, Some(id), None, true, retry)?;
                    return Ok(());
                }
            }
            Command::BeginDraft {
                from,
                account,
                mode,
                parent,
                id: Some(draft),
                went,
            } => {
                let a = self.account_id(&account)?;
                let parent = self.answerable(&a, parent)?;
                self.begin_draft_as(id, &draft, &a, mode, parent.as_deref(), from.as_deref(), went)?;
                return Ok(());
            }
            Command::BeginDraft {
                from,
                account,
                mode,
                parent,
                id: None,
                went: _,
            } => {
                let a = self.account_id(&account)?;
                let parent = self.answerable(&a, parent)?;
                if let Some(m) = &parent
                    && !self.store.has_compose_headers(&a, m)?
                {
                    let remote = self.remote(&a)?;
                    let dir = self.dir.clone();
                    let entry = m.clone();
                    let epoch = self.accounts[&a].epoch;
                    self.jobs.spawn(async move {
                        let result = caught("draft", async {
                            let (src, _, _) = remote.open_source(&dir, false).await?;
                            Ok(src.compose_headers(&entry).await?)
                        })
                        .await;
                        Done::Origin {
                            from,
                            id,
                            a,
                            epoch,
                            entry,
                            mode,
                            result,
                        }
                    });
                    return Ok(());
                }
                Answer::Draft(self.begin_draft(&a, mode, parent.as_deref(), from.as_deref())?)
            }
            Command::AttachFile { draft, path, name, mime } => {
                self.attach_copy(id, draft, name, mime, Ok(path))?;
                return Ok(());
            }
            Command::PutDraft { id: draft, account, mode, parent, from, revision, fields, quote, went } => {
                let a = self.account_id(&account)?;
                let parent = self.answerable(&a, parent)?;
                Answer::Draft(self.put_draft(&draft, &a, mode, parent.as_deref(), from.as_deref(), revision, fields, quote, went)?)
            }
            // The service's to answer: an engine alone has no servers to name.
            Command::Mesh => return Err(Fault::Invalid),
            Command::ConnectOpenCode { address, password } => {
                self.open_connect(id, address, password);
                return Ok(());
            }
            Command::DisconnectOpenCode => {
                return self.open_disconnect().map(|a| self.reply(id, Ok(a)));
            }
            Command::StartOpenCode => {
                self.open_start(id);
                return Ok(());
            }
            Command::OpenCodeStatus => {
                self.open_look(id);
                return Ok(());
            }
            Command::SetOpenCodeModel { provider, id: model } => return self.open_model(&provider, &model).map(|a| self.reply(id, Ok(a))),
            Command::Know(k) => return self.know(id, k),
            Command::WriteDraft { account, conversation, message, to, draft, instruction, signature } => {
                return self.write_draft(id, write::Ask { account, conversation, message, to, draft, instruction, signature });
            }
            Command::SuggestReplies { account, conversation } => return self.suggest_replies(id, account, conversation),
            // ----- Aplos (worker/ai_triage.rs, worker/ai_chat.rs) -----
            // The service keeps who asked for Aplos pushes; an engine's own client hears them all.
            Command::AiSubscribe => Answer::Configured,
            Command::AiConfigGet if asker == Asker::AnotherDevice => return self.aplos_phone_asks(id),
            Command::AiConfigGet => Answer::AiConfig(self.aplos_config_view()?),
            Command::AiConfigSet(patch) => {
                if asker == Asker::AnotherDevice {
                    self.aplos_phone_may(&patch)?;
                    self.aplos_config_set(patch)?;
                    Answer::AiConfig(self.aplos_config_for_a_phone()?)
                } else {
                    self.aplos_config_set(patch)?
                }
            }
            // The service's own, which answers them itself (inbox-server's agents/shared.rs).
            Command::SharedChoices | Command::ChangeSharedChoices { .. } => return Err(Fault::Invalid),
            Command::AiKeySet { provider, key } => self.aplos_key_set(provider, key)?,
            Command::AiKeyClear { provider } => self.aplos_key_clear(provider)?,
            Command::AiTestProvider { provider } => {
                self.aplos_test_provider(id, provider)?;
                return Ok(());
            }
            Command::AiFetchModels { provider, force_refresh } => {
                self.aplos_fetch_models(id, provider, force_refresh)?;
                return Ok(());
            }
            Command::TriageStatus | Command::TriageTotals => {
                let mut status = self.aplos_status(matches!(c, Command::TriageStatus))?;
                // What it costs is this computer's own (as `AiConfigView::for_another_device`).
                if asker == Asker::AnotherDevice && let Answer::TriageStatus(s) = &mut status {
                    (s.daily_tokens_used, s.daily_token_cap) = (0, 0);
                }
                status
            }
            Command::TriageRunInbox { mode, scope } => self.aplos_run_inbox(mode, scope)?,
            Command::TriageListRules => self.aplos_list_rules()?,
            Command::TriageDeleteRule { account, sender, shape } => {
                self.aplos_delete_rule(&account, &sender, &shape)?
            }
            Command::TriageRetriage { thread_keys, force } => self.aplos_retriage(thread_keys, force)?,
            Command::TriageFeedback(fb) => self.aplos_feedback(fb)?,
            Command::TriageFile(file) => self.aplos_file(file)?,
            Command::TriageTakeBack(back) => self.aplos_take_back(back)?,
            Command::TriageRecordSignal { thread_key, signal } => self.aplos_signal(thread_key, signal)?,
            Command::TriageDismissAction { thread_key, action_id } => self.aplos_action(thread_key, action_id, false)?,
            Command::TriageMarkActionExecuted { thread_key, action_id } => self.aplos_action(thread_key, action_id, true)?,
            Command::AiChatSend(req) => return self.aplos_chat_send(id, req),
            Command::AiChatCancel { run_id } => self.aplos_chat_cancel(run_id)?,
            Command::AiChatSessions => self.aplos_chat_sessions()?,
            Command::AiChatLoad { session_id } => self.aplos_chat_load(&session_id)?,
            Command::AiChatDelete { session_id } => self.aplos_chat_delete(&session_id)?,
            Command::AiDraftReply { thread_key, instruction, tone } => {
                self.aplos_draft_reply(id, thread_key, instruction, tone)?;
                return Ok(());
            }
            Command::AiComposeFromNotes {
                thread_key,
                account,
                notes,
                tone,
                subject,
                recipient,
            } => {
                self.aplos_compose_from_notes(id, thread_key, account, notes, tone, subject, recipient)?;
                return Ok(());
            }
            Command::AiRecentSearches => self.aplos_recent_searches()?,
            Command::AiRecordRecentSearch(item) => self.aplos_record_recent_search(item)?,
            Command::AttachBytes { draft, name, mime, bytes, id: Some(file) } => {
                self.attach_bytes_as(id, &file, &draft, name, mime, bytes)?;
                return Ok(());
            }
            Command::AttachBytes { draft, name, mime, bytes, id: None } => {
                self.attach_copy(id, draft, name, Some(mime), Err(bytes))?;
                return Ok(());
            }
            Command::AttachPart { draft, key, message, part } => {
                let (attachment, draft) = self.attach_part(&draft, key, message, part)?;
                self.changed(vec![draft.account.clone()], vec![], true, false, false, false)?;
                Answer::Attached { attachment, draft }
            }
            Command::AttachCopy { draft, file } => {
                let (attachment, draft) = self.attach_held(&draft, &file)?;
                self.changed(vec![draft.account.clone()], vec![], true, false, false, false)?;
                Answer::Attached { attachment, draft }
            }
            Command::RemoveAttachment { draft, id: att } => {
                let d = self.store.remove_attachment(&draft, &att)?;
                self.changed(vec![d.account.clone()], vec![], true, false, false, false)?;
                crate::log::ok_or_note("store: collect_blobs failed", self.store.collect_blobs(&self.dir));
                Answer::Draft(d)
            }
            Command::ReorderAttachments { draft, ids } => {
                let d = self.store.reorder_attachments(&draft, &ids)?;
                self.changed(vec![d.account.clone()], vec![], true, false, false, false)?;
                Answer::Draft(d)
            }
            Command::DismissRepair => {
                self.store.repair_seen()?;
                self.changed(vec![], vec![], true, false, false, false)?;
                Answer::Configured
            }
            Command::CreateLabel { account, name } => {
                let a = self.account_id(&account)?;
                let name = name.trim().to_owned();
                if name.is_empty() || name.len() > 225 || name.chars().any(char::is_control) || name.starts_with('/') || name.ends_with('/') {
                    return Err(Fault::Invalid);
                }
                self.label_command(id, a, labels::LabelJob::Create { name })?;
                return Ok(());
            }
            Command::RenameLabel { account, label, name } => {
                let a = self.account_id(&account)?;
                let before = self.store.label_name(&a, &label)?.ok_or(Fault::Stale)?;
                let name = name.trim().to_owned();
                if name.is_empty() || name.len() > 225 || name.chars().any(char::is_control) {
                    return Err(Fault::Invalid);
                }
                // Nested labels move with their parent ("A/x" becomes "B/x").
                let nested = self.store.nested_labels(&a, &before)?.into_iter().map(|(k, n)| { let to = format!("{name}{}", &n[before.len()..]); (k, n, to) }).collect();
                self.label_command(id, a, labels::LabelJob::Rename { label, before, after: name, nested })?;
                return Ok(());
            }
            Command::DeleteLabel { account, label } => {
                let a = self.account_id(&account)?;
                let name = self.store.label_name(&a, &label)?.ok_or(Fault::Stale)?;
                self.label_command(id, a, labels::LabelJob::Delete { label, name })?;
                return Ok(());
            }
            Command::LabelImpact { account, label } => {
                let a = self.account_id(&account)?;
                self.store.label_name(&a, &label)?.ok_or(Fault::Stale)?;
                let (conversations, messages, only_here) = self.store.label_impact(&a, &label)?;
                Answer::LabelImpact { conversations, messages, only_here }
            }
            Command::UndoLabel(group) => {
                let changes = self.store.label_group(group)?;
                let a = changes[0].account.clone();
                self.label_command(id, a, labels::LabelJob::Undo { group, changes })?;
                return Ok(());
            }
            Command::DiscoverAccount { address } => {
                let mut fits = self.client_fits(&address);
                if public && crate::google_built_in() {
                    let client = GoogleClient { id: crate::api::GOOGLE_BUILT_IN.to_owned(), name: "Aplos Mail".into(),
                        client_hint: String::new(), project: String::new(), client_id: None, internal: false,
                        domain: None, added_ms: 0, accounts: vec![] };
                    fits.insert(0, ClientFit { client, internal: false });
                }
                if self.path == NetworkPath::Offline {
                    let mut d = futures_now(&address);
                    d.complete = false;
                    d.reason = Some("offline");
                    let google = d.provider == source_gmail::discover::ProviderKind::Google;
                    Answer::DiscoveredAccount { discovery: d, google_clients: if google { fits } else { vec![] } }
                } else {
                    self.jobs.spawn(async move {
                        let Ok(d) = caught("discover", async { Ok(source_gmail::discover::discover(&address, public).await) }).await else { return Done::FinishedCheck { request: id, result: Err(broke()) } };
                        let google = d.provider == source_gmail::discover::ProviderKind::Google;
                        if google {
                            *google::GOOGLE_HINT.lock().unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), d.address.clone()));
                        }
                        Done::FinishedCheck { request: id, result: Ok(Answer::DiscoveredAccount { discovery: d, google_clients: if google { fits } else { vec![] } }) }
                    });
                    return Ok(());
                }
            }
            Command::Discover { address } => {
                if self.path == NetworkPath::Offline {
                    // The computer says offline: no lookups, "couldn't tell" at once.
                    let mut d = futures_now(&address);
                    d.complete = false;
                    d.reason = Some("offline");
                    Answer::Discovered(d)
                } else {
                    self.jobs.spawn(async move {
                        let Ok(d) = caught("discover", async { Ok(source_gmail::discover::discover(&address, public).await) }).await else { return Done::FinishedCheck { request: id, result: Err(broke()) } };
                        if d.provider == source_gmail::discover::ProviderKind::Google {
                            *google::GOOGLE_HINT.lock().unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), d.address.clone()));
                        }
                        Done::FinishedCheck { request: id, result: Ok(Answer::Discovered(d)) }
                    });
                    return Ok(());
                }
            }
            Command::ExportMessages { key, message, dir } => {
                self.export_messages(id, key, message, dir)?;
                return Ok(());
            }
            Command::QuotaProbe { account, max_units_per_s } => {
                let a = self.account_id(&account)?;
                let google::Remote::Google(_, api) = self.remote(&a)? else {
                    return Err(Fault::Invalid);
                };
                let steps: Vec<(u32, Duration)> = [(100, 30), (150, 30), (250, 30), (400, 20)]
                    .into_iter()
                    .filter(|(r, _)| *r <= max_units_per_s)
                    .map(|(r, s)| (r, Duration::from_secs(s)))
                    .collect();
                self.jobs.spawn(async move {
                    let result = caught("check", async { api.probe_newest(&steps).await.map_err(Fault::from) }).await;
                    Done::FinishedCheck { request: id, result: result.map(Answer::QuotaProbed) }
                });
                return Ok(());
            }
            Command::CancelSend(op) => {
                self.cancel_send(op)?;
                Answer::Action(0)
            }
            Command::ImageSenders => Answer::ImageSenders(self.store.image_senders()?),
            Command::AllowImages { sender, account, added_ms } => {
                self.store.allow_images(&sender, account.as_deref(), added_ms.unwrap_or_else(submission::now))?;
                self.changed(vec![], vec![], false, false, true, false)?;
                Answer::ImageSenders(self.store.image_senders()?)
            }
            Command::ForbidImages(sender) => {
                self.store.forbid_images(&sender)?;
                self.changed(vec![], vec![], false, false, true, false)?;
                Answer::ImageSenders(self.store.image_senders()?)
            }
            Command::SetAutoImages(on) => {
                self.set_auto_images(on);
                Answer::Configured
            }
            Command::SetAutoArchiveSignin(on) => {
                self.set_auto_archive_signin(on);
                if on {
                    let _swept = self.sweep_expired_signin();
                }
                Answer::Configured
            }
            Command::SweepExpiredSignin => Answer::Count(self.sweep_expired_signin()?),
            Command::Pin { keys, on } => {
                let pairs: Vec<(String, String)> = keys
                    .iter()
                    .map(|k| (k.account.clone(), k.id.clone()))
                    .collect();
                match self.store.pin_set(&pairs, on, submission::now())? {
                    Some(op) => {
                        let accounts: Vec<String> = keys
                            .iter()
                            .map(|k| k.account.clone())
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .collect();
                        self.changed(accounts, keys, true, true, true, false)?;
                        Answer::Action(op)
                    }
                    None => Answer::NoChange,
                }
            }
            Command::UndoPin(op) => {
                let keys: Vec<Key> = self
                    .store
                    .pin_undo(op)?
                    .into_iter()
                    .map(|(a, id)| Key::new(a, id))
                    .collect();
                let accounts: Vec<String> = keys
                    .iter()
                    .map(|k| k.account.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                self.changed(accounts, keys, true, true, true, false)?;
                Answer::Configured
            }
            Command::Pinned => Answer::Pinned(
                self.store
                    .pinned_keys()?
                    .into_iter()
                    .map(|(a, id)| Key::new(a, id))
                    .collect(),
            ),
            Command::WatchThread { key, on } => {
                if self.store.watch_set(&key.account, &key.id, on, submission::now())? {
                    self.changed(vec![key.account.clone()], vec![key], true, true, true, false)?;
                }
                Answer::Configured
            }
            Command::WatchedThreads => Answer::Watched(
                self.store
                    .watched_keys()?
                    .into_iter()
                    .map(|(a, id)| Key::new(a, id))
                    .collect(),
            ),
            Command::Unsubscribe { key, message, how } => {
                let a = key.account.clone();
                if self.store.conversation_for(&a, &message)?.as_deref() != Some(key.id.as_str()) {
                    return Err(Fault::Invalid);
                }
                if how == UnsubscribeHow::Mail && !self.store.transport_ready(&a)? {
                    return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "smtpTestRequired")));
                }
                let u = self.store.unsubscribe(&a, &message)?.ok_or(Fault::Invalid)?;
                match how {
                    UnsubscribeHow::Agent => {
                        self.unsub_agent(id, a, message, &u)?;
                        return Ok(());
                    }
                    UnsubscribeHow::OneClick => {
                        if !u.one_click {
                            return Err(Fault::Invalid);
                        }
                        if self.path == NetworkPath::Offline {
                            return Err(Fault::Offline);
                        }
                        // RFC 8058 (round 10, IMAP in round 11): only a message whose
                        // List-Unsubscribe and List-Unsubscribe-Post a DKIM signature covers, as
                        // verified by the account's own receiving server (Source::one_click_check:
                        // Gmail's mx.google.com; an IMAP server's results under its own domain).
                        let remote = self.remote(&a)?;
                        let dir = self.dir.clone();
                        let url = u.https[0].clone();
                        let (ua, um) = (a.clone(), message.clone());
                        let test = self.fixture;
                        self.jobs.spawn(async move {
                            let result = caught("unsubscribe", async {
                                let (src, _, _) = remote.open_source(&dir, false).await?;
                                if src.one_click_check(&um).await.map_err(Fault::from)?.is_none() {
                                    return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "oneClickUnsigned")));
                                }
                                source_gmail::one_click_post(&url, test).await.map_err(Fault::from)
                            })
                            .await;
                            Done::Unsubscribed { id, result, a: ua, message: um }
                        });
                        return Ok(());
                    }
                    UnsubscribeHow::Mail => {
                        let m = u.mailto.first().ok_or(Fault::Invalid)?;
                        let owners = self.store.own_addresses(&a)?;
                        let mut d = inbox_mail::make_draft(&a, &owners, ComposeMode::New, None).ok_or(Fault::Invalid)?;
                        d.fields.to = vec![m.to.clone()];
                        d.fields.subject = if m.subject.is_empty() { "unsubscribe".into() } else { m.subject.clone() };
                        d.fields.body = m.body.clone();
                        d.from = Some(self.store.select_from(&a, None, &[])?.address);
                        self.store.save_new_draft(&d)?;
                        let o = self.freeze_submission(&d, None)?;
                        self.store.unsubscribed(&a, &message, "mail", submission::now())?;
                        Answer::Submission(self.explained(o))
                    }
                }
            }
            // Cleanup's keep and the screener's yes and no (inbox_store::senders): kept here, and
            // the lists read again.
            // Answered by the read pool (read.rs); here only if asked of the worker itself.
            Command::SenderGroups => Answer::SenderGroups(crate::ahead::sender_groups(&self.store, 200, &LocalClock::now())?),
            Command::NewsletterReading => Answer::NewsletterReading(self.store.newsletter_reading(submission::now(), 400)?),
            Command::Recommendations { account, limit } => Answer::Recommendations(
                self.store.recommendations(account.as_deref(), limit.clamp(1, 100), submission::now())?,
            ),
            Command::SenderInsights { account, sender, limit } => Answer::SenderInsights(
                self.store.sender_insights(account.as_deref(), sender.as_deref(), limit.clamp(1, 200), submission::now())?,
            ),
            Command::ApplyRecommendation { id, action } => {
                let Some((_kind, account, sender)) = inbox_api::parse_recommendation_id(&id) else {
                    return Err(Fault::Invalid);
                };
                let account = account.to_owned();
                if !self.store.catalog()?.accounts.iter().any(|a| a.id == account) {
                    return Err(Fault::Invalid);
                }
                let sender = sender.trim().to_ascii_lowercase();
                let now = submission::now();
                let choice = match action {
                    inbox_api::RecommendationAction::MoveToFeed => inbox_api::SenderChoiceKind::Feed,
                    inbox_api::RecommendationAction::MoveToOther => inbox_api::SenderChoiceKind::Other,
                    inbox_api::RecommendationAction::MoveToImportant => inbox_api::SenderChoiceKind::Important,
                    inbox_api::RecommendationAction::Keep => {
                        self.store.dismiss_recommendation(&id, now)?;
                        inbox_api::SenderChoiceKind::Important
                    }
                    inbox_api::RecommendationAction::Unsubscribe => {
                        if self.store.sender_unsubscribe(&account, &sender)?.is_none() {
                            return Err(Fault::Provider(s::ProviderFailure::local(
                                s::FailureKind::InvalidRequest,
                                "unsubscribeUnavailable",
                            )));
                        }
                        self.store.dismiss_recommendation(&id, now)?;
                        inbox_api::SenderChoiceKind::Other
                    }
                };
                self.store.set_sender_choice(&account, &sender, Some(choice), now)?;
                crate::log::ok_or_note(
                    "adaptive: record split move",
                    self.store.record_sender_split_move(&account, &sender, choice, now),
                );
                let convs = self.store.refile_sender(&account, &sender)?;
                let keys = convs.into_iter().map(|c| Key::new(&account, c)).collect();
                self.changed(vec![account], keys, true, true, true, false)?;
                Answer::Configured
            }
            Command::DismissRecommendation { id } => {
                let Some((_, account, _)) = inbox_api::parse_recommendation_id(&id) else {
                    return Err(Fault::Invalid);
                };
                if !self.store.catalog()?.accounts.iter().any(|a| a.id == account) {
                    return Err(Fault::Invalid);
                }
                self.store.dismiss_recommendation(&id, submission::now())?;
                self.changed(vec![], vec![], false, true, false, false)?;
                Answer::Configured
            }
            Command::ScreenedSenders => self.screener_senders()?,
            Command::NewMail { after, limit, for_notification } => {
                let page = crate::read::new_mail(&self.store, after, limit)?;
                if for_notification && self.notification_feed(id, after, limit, &page) {
                    return Ok(());
                }
                Answer::Arrivals(page)
            }
            Command::Screener { on } => self.screener_set(on)?,
            Command::SenderChoice { account, sender, choice } => {
                let sender_norm = sender.trim().to_ascii_lowercase();
                let now = submission::now();
                let prev = self.store.sender_choice(&account, &sender_norm)?;
                self.store.set_sender_choice(&account, &sender_norm, choice, now)?;
                self.screener_decided(&account, &sender_norm, choice)?;
                let split_choice = |c: Option<inbox_api::SenderChoiceKind>| {
                    matches!(
                        c,
                        Some(
                            inbox_api::SenderChoiceKind::Important
                                | inbox_api::SenderChoiceKind::Feed
                                | inbox_api::SenderChoiceKind::Other
                        )
                    )
                };
                if let Some(c) = choice.filter(|c| split_choice(Some(*c))) {
                    crate::log::ok_or_note(
                        "adaptive: record split move",
                        self.store.record_sender_split_move(&account, &sender_norm, c, now),
                    );
                }
                if split_choice(choice) || split_choice(prev) {
                    let convs = self.store.refile_sender(&account, &sender_norm)?;
                    let keys = convs.into_iter().map(|c| Key::new(&account, c)).collect();
                    self.changed(vec![account], keys, true, true, true, false)?;
                } else {
                    self.changed(vec![account], vec![], false, true, false, false)?;
                }
                Answer::Configured
            }
            Command::SetMailboxRole { account, role, mailbox } => {
                let a = self.account_id(&account)?;
                self.store.set_mailbox_role(&a, &role, mailbox.as_deref())?;
                self.changed(vec![a], vec![], true, true, true, false)?;
                Answer::Configured
            }
            Command::CleanDrafts(account) => {
                let a = self.account_id(&account)?;
                if self.clean_drafts_for(&a, Some(id))? {
                    return Ok(());
                }
                Answer::Action(0)
            }
            Command::ContinueDraft { account, entry } => {
                let a = self.account_id(&account)?;
                match self.continue_draft(&a, &entry) {
                    // The draft's text isn't here yet (a server draft never opened): fetch it as an
                    // open would, then answer with the whole draft.
                    Err(Fault::Provider(p)) if p.reason == "hydrateOriginal" => {
                        let conversation = self.store.conversation_for(&a, &entry)?.ok_or(Fault::Invalid)?;
                        let (tx, rx) = oneshot::channel();
                        let step = self.step_id;
                        self.step_id += 1;
                        self.check_steps.lock().unwrap_or_else(|p| p.into_inner()).insert(step, tx);
                        self.hydrate(step, Key::new(&a, conversation), entry.clone())?;
                        self.jobs.spawn(async move {
                            let result = rx.await.unwrap_or(Err(Fault::Closed));
                            Done::Continued { id, account: a, entry, result }
                        });
                        return Ok(());
                    }
                    r => Answer::Draft(r?),
                }
            }
            Command::SaveDraftParts {
                id,
                revision,
                fields,
                quote,
                from,
            } => Answer::Draft(
                self.store
                    .save_draft_parts(&id, revision, fields, from.as_deref(), Some(quote))
                    .map_err(|e| self.missing_draft_fault(&id, e))?,
            ),
            Command::UndoDiscardDraft { id, revision } => {
                Answer::Draft(self.store.undo_discard(&id, revision, submission::now())?)
            }
            Command::SaveDraft {
                from,
                id,
                revision,
                fields,
            } => Answer::Draft(
                self.store
                    .save_draft(&id, revision, fields, from.as_deref())
                    .map_err(|e| self.missing_draft_fault(&id, e))?,
            ),
            Command::GetDraft(id) => Answer::Draft(
                self.store
                    .draft(&id)
                    .map_err(|e| self.missing_draft_fault(&id, e))?,
            ),
            Command::ListDrafts(a) => Answer::DraftIds(self.store.drafts(&self.account_id(&a)?)?),
            Command::Attachment { key, message, part } => {
                if self.peers.is_some() && self.file_through_lead(id, &key, &message, &part, None)? {
                    return Ok(());
                }
                return self.attachment(id, key, message, part, None);
            }
            Command::SaveAttachment { key, message, part, to, overwrite } => {
                if self.peers.is_some() && self.file_through_lead(id, &key, &message, &part, Some((to.clone(), overwrite)))? {
                    return Ok(());
                }
                return self.attachment(id, key, message, part, Some((to, overwrite)));
            }
            Command::CancelAttachment { request } => {
                if let Some((job, partial)) = self.fetching.remove(&request) {
                    job.abort();
                    // Nothing half-written is left behind (the aborted job may still hold it open
                    // for a moment; unlinking is safe on Unix).
                    // Best effort: a file left behind is harmless and swept later.
                    let _gone = std::fs::remove_file(&partial);
                    self.reply(request, Err(Fault::Stale));
                    Answer::Configured
                } else {
                    Answer::NoChange
                }
            }
            Command::DiscardDraft { id, revision } => {
                self.store
                    .discard_draft_at(&id, revision, submission::now())?;
                Answer::Removed
            }
            Command::SendDraft { id, revision } => {
                let mut d = self
                    .store
                    .draft(&id)
                    .map_err(|e| self.missing_draft_fault(&id, e))?;
                if self.delivery_diagnostic {
                    d.action = Some(inbox_mail::DraftAction::DeliveryDiagnostic);
                }
                if d.revision != revision {
                    return Err(Fault::Stale);
                }
                let o = self.freeze_submission(&d, None)?;
                Answer::Submission(self.explained(o))
            }
            Command::DiscardHeldSend(id) => {
                let a = self.store.outgoing(id)?.account;
                let invitation = self.store.answers_message(id)?;
                if !self.store.discard_held_send(id)? {
                    return Err(Fault::Stale);
                }
                self.changed(vec![a], vec![], true, false, false, false)?;
                if let Some((a, message)) = invitation {
                    self.aplos_invite_answered(&a, &message);
                }
                Answer::Undone
            }
            Command::UndoSend(id) => {
                self.cut_send(id)?;
                let d = self.store.undo_send(id, submission::now())?;
                self.changed(vec![d.account.clone()], vec![], true, false, false, false)?;
                Answer::Draft(d)
            }
            Command::Outgoing(id) => Answer::Submission(self.explained(self.store.outgoing(id)?)),
            Command::ListOutgoing(a) => {
                Answer::OutgoingList(self.store.outgoing_list(&self.account_id(&a)?)?.into_iter().map(|o| self.explained(o)).collect())
            }
            Command::People { .. }
            | Command::SuggestedAddresses { .. }
            | Command::Directory
            | Command::View(_)
            | Command::StackPreview { .. }
            | Command::Reader { .. }
            | Command::Body { .. }
            | Command::RichBody { .. }
            | Command::ReaderWithBodies { .. }
            | Command::ReaderTail { .. }
            | Command::FindInConversation { .. }
            | Command::ReaderEarlier { .. }
            | Command::ListChanges { .. }
            | Command::Summaries { .. }
            | Command::TriageHeroFacts { .. }
            | Command::FoundAmong { .. }
            | Command::ConversationTriage { .. }
            | Command::MonthCounts { .. }
            | Command::Search(_)
            | Command::InboxSplits { .. }
            | Command::SearchMessages { .. }
            | Command::WatchEvents { .. }
            | Command::SearchMail { .. }
            | Command::Locate(_)
            | Command::DraftRows { .. }
            | Command::Files { .. }
            | Command::AiUnifiedSearch { .. } => {
                return Err(Fault::Invalid);
            }
            Command::Open {
                key,
                view,
                revision,
            } => {
                crate::log::ok_or_note(
                    "adaptive: record open",
                    self.store.record_conversation_opened(&key.account, &key.id, submission::now()),
                );
                let undo = if self.accounts.contains_key(&key.account) {
                    None
                } else {
                    self.edit(
                        Target::Thread(key.clone()),
                        view,
                        revision,
                        Edit::Read(true),
                        &[],
                        &[],
                    )?
                };
                let focus = if self.google_config(&key.account)?.is_some() {
                    self.open_google(key.clone())?;
                    self.store.google_focus(&key.account, &key.id)?
                } else {
                    self.close_eager()?;
                    None
                };
                let mut reader = read::reader(
                    &self.store,
                    self.store.version()?,
                    &self.meta,
                    key,
                    focus.as_ref().and_then(|v| v.1.as_deref()),
                )?;
                self.open_request = Some(id);
                reader.focus = focus.map(|v| v.0);
                Answer::Opened { reader, undo }
            }
            Command::Act {
                target,
                view,
                revision,
                edit,
                seen,
            } => {
                self.space_ok()?;
                let left = self.store.came_since(&seen)?;
                let many = match &target {
                    Target::Threads(keys) => keys.len(),
                    _ => 1,
                };
                if !left.is_empty() && left.len() >= many {
                    return Err(came_meanwhile());
                }
                let thread_key = match &target {
                    Target::Thread(k) => Some(k.clone()),
                    _ => None,
                };
                let unopened = if matches!(edit, Edit::Archive | Edit::Trash)
                    && let Some(ref k) = thread_key
                {
                    self.store.unopened_unread_target(&k.account, &k.id).ok().flatten()
                } else {
                    None
                };
                match self.edit(target, view, revision, edit, &left, &seen)? {
                    Some(op) => {
                        let now = submission::now();
                        match edit {
                            Edit::Archive => {
                                if let Some(t) = unopened {
                                    crate::log::ok_or_note(
                                        "adaptive: record archived unopened",
                                        self.store.record_unopened_dismissal(&t, false, now),
                                    );
                                }
                            }
                            Edit::Trash => {
                                if let Some(t) = unopened {
                                    crate::log::ok_or_note(
                                        "adaptive: record deleted unopened",
                                        self.store.record_unopened_dismissal(&t, true, now),
                                    );
                                }
                            }
                            Edit::Star(true) => {
                                if let Some(ref k) = thread_key {
                                    crate::log::ok_or_note(
                                        "adaptive: record star",
                                        self.store.record_conversation_starred(&k.account, &k.id, now),
                                    );
                                }
                            }
                            _ => {}
                        }
                        if left.is_empty() { Answer::Action(op) } else { Answer::Bulk { op, conversations: many - left.len(), left } }
                    }
                    None if !left.is_empty() => return Err(came_meanwhile()),
                    None => Answer::NoChange,
                }
            }
            Command::Undo(op) => {
                let keys = self
                    .store
                    .local_undo(op)?
                    .into_iter()
                    .map(|(a, id)| Key::new(a, id))
                    .collect::<Vec<_>>();

                self.changed(
                    keys.iter()
                        .map(|k| k.account.clone())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                    keys,
                    true,
                    true,
                    true,
                    false,
                )?;
                Answer::Undone
            }
            Command::CompareGoogleStar { account, message } => {
                self.compare_google_star(id, &account, &message)?;
                return Ok(());
            }
            Command::StarGoogleMessage { account, message } => {
                self.star_google_message(&account, &message)?
            }
            Command::DownloadAnyway { on } => {
                // For this session: older mail, fetch-ahead and repair go on a metered or
                // Low Data Mode path as on an unmetered one, until turned off or Inbox quits.
                self.anyway = on;
                self.meta.anyway.store(on, std::sync::atomic::Ordering::Relaxed);
                self.set_network(self.real_path)?;
                let all: Vec<String> = self.accounts.keys().cloned().collect();
                self.changed(all, vec![], true, false, false, false)?;
                Answer::Configured
            }
            Command::DisableGoogleWrites { account } => {
                self.disable_google_writes(&account)?;
                Answer::Configured
            }
            Command::AuthorizeGoogleModify { account, paste } => {
                let c = self.google_config(&account)?.ok_or(Fault::Invalid)?;
                self.google_auth(
                    id,
                    GoogleInput {
                        name: c.id,
                        api_base: c.base,
                        oauth_config: c.config.into(),
                        paste,
                    },
                    true,
                    true,
                )?;
                return Ok(());
            }
            Command::Add(AccountInput::Microsoft(i)) => {
                self.ms_sign_in(id, i)?;
                return Ok(());
            }
            Command::Test(AccountInput::Microsoft(_)) => return Err(Fault::Invalid),
            Command::Add(AccountInput::Google(i)) => {
                // One consent, to read and change mail (gmail.modify, the only scope asked): a mail
                // app that can't archive isn't one. Test asks for the same scope and stays
                // read-only.
                self.google_auth(id, i, true, true)?;
                return Ok(());
            }
            Command::Test(AccountInput::Google(i)) => {
                self.google_auth(id, i, false, false)?;
                return Ok(());
            }
            // With one of the person's own clients (round 8).
            Command::Add(AccountInput::GoogleClient(i)) => {
                self.google_client_auth(id, i, true)?;
                return Ok(());
            }
            Command::Test(AccountInput::GoogleClient(i)) => {
                self.google_client_auth(id, i, false)?;
                return Ok(());
            }
            Command::MoveGoogleAccount { account, client, paste } => {
                let c = self.google_config(&account)?.ok_or(Fault::Invalid)?;
                // To the client this build carries, or to one of the person's own.
                let to = if client == crate::api::GOOGLE_BUILT_IN {
                    client
                } else {
                    format!("{}{}", inbox_store::google_clients::CLIENT_PREFIX, self.store.google_client(&client)?.ok_or(Fault::Stale)?.id)
                };
                self.google_auth(id, GoogleInput { name: c.id, api_base: c.base, oauth_config: to.into(), paste }, true, true)?;
                return Ok(());
            }
            Command::AddGoogleClient { name, source, domain, api_base } => match self.begin_client(id, Some((name, domain)), ClientToCheck::New(source), api_base)? {
                Some(a) => a,
                None => return Ok(()),
            },
            Command::CheckGoogleClient { client, api_base } => match self.begin_client(id, None, client, api_base)? {
                Some(a) => a,
                None => return Ok(()),
            },
            Command::ListGoogleClients => self.google_clients_list()?,
            Command::SignInClients => self.sign_in_clients()?,
            Command::NoteIdentityCheck { account, address, passed, why } => {
                let a = self.account_id(&account)?;
                let why: Option<String> = why.map(|w| w.chars().take(512).collect());
                self.store.note_identity_check(&a, &address, passed, why.as_deref(), submission::now())?;
                self.changed(vec![a], vec![], true, false, false, false)?;
                Answer::Configured
            }
            Command::RefreshIdentities(account) => {
                let a = self.account_id(&account)?;
                if self.google_config(&a)?.is_none() {
                    Answer::Count(self.store.identities(&a)?.len())
                } else {
                    let epoch = self.accounts.get(&a).map(|w| w.epoch).ok_or(Fault::Stale)?;
                    let remote = self.remote(&a)?;
                    let dir = self.dir.clone();
                    self.jobs.spawn(async move {
                        let result = caught("identities", async {
                            let (src, _, _) = remote.open_source(&dir, false).await?;
                            Ok(src.send_as().await?)
                        })
                        .await;
                        Done::IdentitiesRead { id, a, epoch, result }
                    });
                    return Ok(());
                }
            }
            Command::LookUpMessages { account, mid, entries } => {
                let a = self.account_id(&account)?;
                let google::Remote::Google(c, api) = self.remote(&a)? else {
                    return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "lookUpGmailOnly")));
                };
                self.jobs.spawn(async move {
                    let g = source_gmail::Gmail::new(api, c.id.clone(), Some(c.email.clone()), vec![]);
                    let result = caught("look", async { Lane::new(Priority::Interactive).run(g.look_up(mid.as_deref(), &entries)).await.map_err(Fault::from) }).await;
                    Done::LookedUp { id, a, result }
                });
                return Ok(());
            }
            Command::TrashMessages { account, entries } => {
                let a = self.account_id(&account)?;
                self.require_mail_writes(&a)?;
                let now = submission::now();
                let mut n = 0;
                for e in &entries {
                    if let Some(conv) = self.store.entry_conversation(&a, e)? {
                        match self.store.queue_mail(&a, &conv, std::slice::from_ref(e), &MailAction::Trash, now) {
                            Err(err) if !err.already_in_trash() => return Err(err.into()),
                            _ => n += 1,
                        }
                    }
                }
                if n > 0 {
                    self.schedule_mail(&a)?;
                    self.changed(vec![a.clone()], vec![], true, true, true, false)?;
                }
                Answer::Count(n)
            }
            Command::Invitation { key, message } => {
                self.invitation(id, key, message, None)?;
                return Ok(());
            }
            Command::RespondInvitation { key, message, uid, instance, answer } => {
                self.invitation(id, key, message, Some((uid, instance, answer)))?;
                return Ok(());
            }
            Command::SearchServer { text, scope, limit } => {
                self.search_server(id, &text, &scope, limit)?;
                return Ok(());
            }
            Command::LookForAddresses { account, within_ms } => {
                self.look_for_addresses(id, &account, Duration::from_millis(within_ms.into()))?;
                return Ok(());
            }
            Command::CheckStep { account } => {
                let a = self.account_id(&account)?;
                self.check_step(&a, Some(id))?;
                return Ok(());
            }
            Command::ProviderFacts { account } => {
                self.provider_facts(id, &account)?;
                return Ok(());
            }
            Command::SetDefaultFrom { account, address } => {
                let a = self.account_id(&account)?;
                self.store.set_default_from(&a, address.as_deref())?;
                self.changed(vec![a], vec![], true, false, false, false)?;
                Answer::Configured
            }
            Command::ChangeAddresses { account, confirm, drop } => {
                let a = self.account_id(&account)?;
                self.change_addresses(a, confirm, drop)?;
                Answer::Configured
            }
            Command::SendAnyway(op) => {
                // It may have come to Sent since the question was asked.
                let o = self.store.outgoing(op)?;
                if o.state == "rejected" && self.sure_can(&o) && self.sure_look(&o.account, vec![op], sure::After::Send(id, op)).is_ok() {
                    return Ok(());
                }
                self.sure_send(op)?
            }
            Command::Unreadable(account) => {
                let a = account.map(|n| self.account_id(&n)).transpose()?;
                Answer::Unreadable(self.store.problems(a.as_deref())?)
            }
            Command::RetryUnreadable(account) => {
                self.retry_unreadable(id, account)?;
                return Ok(());
            }
            Command::Snooze { key, until_ms, seen } => {
                self.snooze(id, key, until_ms, seen)?;
                return Ok(());
            }
            Command::Unsnooze(key) => self.unsnooze(&key)?,
            Command::Snoozes(account) => Answer::Snoozes(self.store.snoozes(account.as_deref())?),
            Command::SendLater { id: draft, revision, at_ms } => self.send_later(&draft, revision, at_ms)?,
            Command::Reschedule { op, at_ms } => self.reschedule(op, at_ms)?,
            Command::LaterNow => Answer::Count(self.later_tick()?),
            Command::FollowUp { target, until_ms } => self.follow_up(target, until_ms)?,
            Command::Unfollow(target) => self.unfollow(target)?,
            Command::FollowUps(account) => self.follow_ups(account)?,
            Command::Mute { key, on } => self.mute(key, on)?,
            Command::Block { address, name, on, from } => self.block(address, name, on, from)?,
            Command::Quiet => self.quiet_list()?,
            Command::AdoptClientNow { account } => {
                self.adopt_now(id, &account)?;
                return Ok(());
            }
            Command::AdoptClients => {
                self.adopt_file_clients();
                self.changed(vec![], vec![], true, false, false, false)?;
                Answer::Configured
            }
            Command::KeepOldGrant { account } => self.keep_old_grant(&account)?,
            Command::RevokeOldGrant { account } => {
                self.revoke_old_grant(id, &account)?;
                return Ok(());
            }
            Command::RenameGoogleClient { client, name } => self.rename_client(&client, &name)?,
            Command::RemoveGoogleClient { client } => self.remove_client(&client)?,
            Command::FlushDraft { id } => {
                self.flush_draft(&id)?;
                Answer::Configured
            }
            Command::ResolveDraft { id, keep: DraftKeep::Local } => {
                if !self.store.draft_keep_local(&id)? {
                    return Err(Fault::Stale);
                }
                self.flush_draft(&id)?;
                Answer::Configured
            }
            Command::KeepSignIn { request } => {
                let h = google::take_held(request).ok_or(Fault::Stale)?;
                let read_only = h.read_only;
                self.save_google(h.input, h.d, &h.aliases, &h.token, h.modify)?;
                self.note_sign_in("google", &Ok(Answer::Connected));
                if read_only { Answer::ConnectedReadOnly } else { Answer::Connected }
            }
            Command::CancelGoogle { request } if google::take_held(request).is_some() => Answer::Configured,
            Command::CancelGoogle { request } => {
                let mut flow = self.flows.remove(&request).ok_or(Fault::Stale)?;
                // The flow ends itself: at once while exchanging, or after keeping its loopback
                // page a while for a browser still to come back ("stopped in Inbox").
                if flow.cancel.take().is_none_or(|c| c.send(()).is_err()) {
                    flow.job.abort();
                }
                drop(flow);
                self.reply(request, Err(Fault::Stale));
                Answer::Configured
            }
            Command::GoogleRedirect { request, url } => {
                self.flows
                    .get_mut(&request)
                    .and_then(|f| f.tx.take())
                    .ok_or(Fault::Invalid)?
                    .send(url)
                    .map_err(|_| Fault::Invalid)?;
                Answer::RedirectReceived
            }
            Command::Probe(key) => {
                self.direct_probe(id, key)?;
                return Ok(());
            }
            Command::SyncPages { account, max_pages } => {
                if max_pages == 0 {
                    return Err(Fault::Invalid);
                }
                let key = self.account_id(&account)?;
                if self.accounts.get(&key).is_some_and(|w| w.job.is_some())
                    && !self.accounts[&key].writing
                {
                    self.check_head(&key, Some(id))?;
                } else {
                    self.start_sync(&key, Some(id), Some(max_pages))?;
                }
                return Ok(());
            }
            Command::PrepareImap {
                connection,
                identity,
            } => {
                self.dial(id, connection, DialMode::Prepare, identity, asker)?;
                return Ok(());
            }
            Command::AddPrepared(ticket) => {
                let p = self
                    .prepared
                    .remove(&ticket)
                    .filter(|p| p.expires > Instant::now())
                    .ok_or(Fault::Stale)?;
                let a = p.discovery.account.clone();
                self.save(p.input, p.discovery, p.caps, p.public)?;
                self.smtp_with_add(&a, p.public, p.smtp)?;
                self.keep_heads(&a, p.heads);
                self.note_sign_in("imap", &Ok(Answer::Connected));
                Answer::Connected
            }
            Command::DiscardPrepared(ticket) => {
                self.prepared.remove(&ticket).ok_or(Fault::Stale)?;
                Answer::Configured
            }
            Command::SetImapPassword { account, password, outgoing } => {
                self.imap_password(id, &account, password, outgoing)?;
                return Ok(());
            }
            Command::SetImapIdentity { account, identity } => {
                Self::identity(&identity)?;
                let a = self.config(&account)?.name;
                self.store
                    .set_imap_identity(&a, &identity.name, &identity.address)?;
                self.changed(vec![a], vec![], true, true, true, true)?;
                Answer::Configured
            }
            Command::Test(AccountInput::ImapWithIdentity {
                connection,
                identity,
            }) => {
                self.dial(id, connection, DialMode::Test, Some(identity), asker)?;
                return Ok(());
            }
            Command::Add(AccountInput::ImapWithIdentity {
                connection,
                identity,
            }) => {
                self.dial(id, connection, DialMode::Add, Some(identity), asker)?;
                return Ok(());
            }
            Command::Test(AccountInput::Imap(i)) => {
                self.dial(id, i, DialMode::Test, None, asker)?;
                return Ok(());
            }
            Command::Add(AccountInput::Imap(i)) => {
                self.dial(id, i, DialMode::Add, None, asker)?;
                return Ok(());
            }
            // It takes with it what is only on this computer (drafts, what waits to be sent): for whoever
            // sits at it, not for a phone somebody picked up.
            Command::Remove(_) if asker == Asker::AnotherDevice => return Err(submission::only_here()),
            Command::Remove(a) => {
                let key = self.account_id(&a)?;
                self.cancel_account_reads(&key);
                if let Some(j) = self.idlers.remove(&key) {
                    j.abort();
                }
                // An email of it that is on its way out and hasn't begun doesn't begin any more, and nothing
                // else waits for it. (The app takes back what it can before it asks for this.)
                self.withdraw_sends(Some(&key));
                // remove_imap queues a separate SMTP password for recovery across a crash.
                // Also erase it on this request, before acknowledging the removal.
                let smtp = self.store.smtp(&key)?;
                let a = if let Some(c) = self.google_config(&a)? {
                    self.retire_google(&c.id);
                    let host = google::credential_host(c.base.as_deref(), self.fixture)?;
                    secrets::open(&self.dir, &c.credential, &host, self.fixture, self.fixture)
                        .and_then(|v| v.remove())
                        .map_err(|_| Fault::Credentials)?;
                    self.store.remove_google(&c.id)?;
                    c.id
                } else {
                    let config = self.config(&a)?;
                    let a = config.name.clone();
                    secrets::open(
                        &self.dir,
                        &config.credential,
                        &config.host,
                        self.fixture,
                        config.file,
                    )
                    .and_then(|v| v.remove())
                    .map_err(|_| Fault::Credentials)?;
                    self.store.remove_imap(&a)?;
                    source_imap::let_go_of(&config.host, config.port, &config.user);
                    a
                };
                self.heads_read.remove(&a);
                self.send_setup.forget(&a);
                microsoft::forget_access(&a);
                self.meta.trouble.write().unwrap_or_else(|p| p.into_inner()).remove(&a);
                self.meta.refused.write().unwrap_or_else(|p| p.into_inner()).remove(&a);
                if let Some(w) = self.accounts.remove(&a) {
                    if let Some(h) = w.job {
                        h.abort();
                    }
                    if let Some(r) = w.request {
                        self.reply(r, Err(Fault::Stale));
                    }
                }
                self.told.mailboxes.lock().unwrap_or_else(|p| p.into_inner()).remove(&a);
                self.meta
                    .states
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&a);
                self.meta
                    .body
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .retain(|(k, _), _| k.account != a);
                self.notice(Notice::Account {
                    account: a.clone(),
                    state: SyncState::Removed,
                    delta: Delta::default(),
                });
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                if self.accounts.is_empty() {
                    self.monitor = None;
                }
                if self.accounts.is_empty() && self.demo {
                    self.seed().await?;
                }

                self.changed(vec![], vec![], true, true, true, true)?;
                if let Some(smtp) = smtp
                    && let Some(handle) = smtp.credential
                {
                    // The account is already gone and the separate outgoing credential is queued
                    // for cleanup on next start; note a removal failure instead of contradicting
                    // the completed account removal.
                    match secrets::open(&self.dir, &handle, &smtp.host, self.fixture, self.fixture)
                        .and_then(|v| v.remove())
                    {
                        Ok(()) => {
                            let _ = crate::log::ok_or_note(
                                "store: forget_reservation failed",
                                self.store.forget_reservation(&handle),
                            );
                        }
                        Err(e) => crate::log::note(
                            "removed account's outgoing password kept for next start",
                            secrets::reason(&*e),
                        ),
                    }
                }
                Answer::Removed
            }
            Command::ConfigureImapWrites {
                account,
                archive,
                trash,
            } => {
                let mut c = self.config(&account)?;
                let a = c.name.clone();
                // Round 12: any IMAP or Microsoft account, by the person's choice (was: a test
                // profile's loopback server only). A test profile still writes only to loopback.
                if self.fixture && (!c.file || !source_imap::loopback(&c.host)) {
                    return Err(Fault::ReadOnly);
                }
                if crate::api::PROFILE_COPY.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
                    return Err(Fault::ReadOnly);
                }
                // Asked with writes on, to learn which folders take them.
                c.writes = true;
                let epoch = self.accounts[&a].epoch;
                let dir = self.dir.clone();
                let fixture = self.fixture;
                self.jobs.spawn(async move {
                    let result = caught("folders", async {
                        Ok(connect(c, dir, fixture, vec![], false)
                            .await?
                            .writable_folders()
                            .await?)
                    })
                    .await;
                    Done::Policy {
                        id,
                        a,
                        epoch,
                        archive,
                        trash,
                        result,
                    }
                });
                return Ok(());
            }
            Command::SubmitMail {
                key,
                scope,
                revision,
                action,
                seen,
            } => {
                self.space_ok()?;
                self.require_mail_writes(&key.account)?;
                if !self.store.came_since(&seen)?.is_empty() {
                    return Err(came_meanwhile());
                }
                if !all_seen(&seen, std::slice::from_ref(&key)) && revision != self.store.version()? {
                    return Err(Fault::Stale);
                }
                let Some(ids) = self.store.targets_seen(&scope, &action, &key.account, &key.id, &seen)? else {
                    self.reply(id, Ok(Answer::NoChange));
                    return Ok(());
                };
                let unopened = if matches!(action, MailAction::Archive | MailAction::Trash) {
                    self.store.unopened_unread_target(&key.account, &key.id).ok().flatten()
                } else {
                    None
                };
                let now = jiff::Timestamp::now().as_millisecond();
                let op = self.store.queue_mail(
                    &key.account,
                    &key.id,
                    &ids,
                    &action,
                    now,
                )?;
                let (op, _) = self.end_waits(op, &[(key.account.clone(), key.id.clone())], &action, now)?;
                if let Some(op) = op {
                    match action {
                        MailAction::Archive => {
                            if let Some(t) = unopened {
                                crate::log::ok_or_note(
                                    "adaptive: record archived unopened",
                                    self.store.record_unopened_dismissal(&t, false, now),
                                );
                            }
                        }
                        MailAction::Trash => {
                            if let Some(t) = unopened {
                                crate::log::ok_or_note(
                                    "adaptive: record deleted unopened",
                                    self.store.record_unopened_dismissal(&t, true, now),
                                );
                            }
                        }
                        MailAction::Star(true) => {
                            crate::log::ok_or_note(
                                "adaptive: record star",
                                self.store.record_conversation_starred(&key.account, &key.id, now),
                            );
                        }
                        _ => {}
                    }
                    self.schedule_mail(&key.account)?;
                    self.changed(
                        vec![key.account.clone()],
                        vec![key],
                        true,
                        true,
                        true,
                        false,
                    )?;
                    Answer::Action(op)
                } else {
                    Answer::NoChange
                }
            }
            Command::SubmitMailBatch {
                preview,
                scope,
                conversations,
                action,
                seen,
            } => {
                if conversations.is_empty() || conversations.len() > 500 {
                    return Err(Fault::Invalid);
                }
                let owners = self.store.thread_owners(&conversations)?;
                if preview {
                    let mut uniq = BTreeSet::new();
                    let hits = conversations.iter().filter(|id| uniq.insert(*id)).filter_map(|id| {
                        owners.get(id).map(|a| inbox_store::search::Hit { account: a.clone(), conversation: id.clone() })
                    }).take(10).collect::<Vec<_>>();
                    let rows = crate::list::hit_rows(&self.store, &hits)?;
                    self.reply(id, Ok(Answer::MailBatchPreview {count:owners.len(), rows}));
                    return Ok(());
                }
                self.space_ok()?;
                let arrived: BTreeSet<Key> = self.store.came_since(&seen)?.into_iter().collect();
                let mut outcomes: Vec<Option<MailBatchOutcome>> = vec![None; conversations.len()];
                let mut valid_indices: Vec<usize> = Vec::with_capacity(conversations.len());
                let mut valid_items: Vec<(String, String, MailAction)> = Vec::with_capacity(conversations.len());
                let mut rights_ok: BTreeMap<String, std::result::Result<(), Fault>> = BTreeMap::new();
                let mut inboxes: BTreeMap<String, Option<String>> = BTreeMap::new();
                for (idx, id) in conversations.iter().enumerate() {
                    let Some(account) = owners.get(id).cloned() else {
                        outcomes[idx] = Some(MailBatchOutcome::NotFound);
                        continue;
                    };
                    if arrived.contains(&Key::new(account.clone(), id.clone())) {
                        outcomes[idx] = Some(MailBatchOutcome::Failed(came_meanwhile()));
                        continue;
                    }
                    if !rights_ok.contains_key(&account) {
                        rights_ok.insert(account.clone(), self.require_mail_writes(&account));
                    }
                    if let Err(f) = rights_ok[&account] {
                        outcomes[idx] = Some(MailBatchOutcome::Failed(f));
                        continue;
                    }
                    let act = match &action {
                        Some(a) => a.clone(),
                        None => {
                            let inbox = match inboxes.get(&account) {
                                Some(v) => v.clone(),
                                None => {
                                    let v = self.store.account_inbox(&account)?;
                                    inboxes.insert(account.clone(), v.clone());
                                    v
                                }
                            };
                            let Some(collection) = inbox else {
                                outcomes[idx] = Some(MailBatchOutcome::NoInbox);
                                continue;
                            };
                            MailAction::Move { collection }
                        }
                    };
                    valid_indices.push(idx);
                    valid_items.push((account, id.clone(), act));
                }
                if !valid_items.is_empty() {
                    let now = jiff::Timestamp::now().as_millisecond();
                    let results = self.store.queue_mail_batch(&scope, &valid_items, &seen, now)?;
                    let mut touched_accounts = BTreeSet::new();
                    let mut touched_keys = Vec::new();
                    // Those that wait in Later, too, under the same Undo.
                    let lead = results.iter().find_map(|r| r.as_ref().ok().copied().flatten());
                    let (lead, ended) = match &action {
                        Some(act) => {
                            let of: Vec<(String, String)> = valid_items.iter().zip(&results).filter(|(_, r)| r.is_ok()).map(|((a, c, _), _)| (a.clone(), c.clone())).collect();
                            self.end_waits(lead, &of, act, now)?
                        }
                        None => (lead, vec![]),
                    };
                    for ((idx, (account, id, _)), res) in valid_indices.into_iter().zip(valid_items).zip(results) {
                        let res = match res.map_err(Fault::from) {
                            Ok(None) if ended.iter().any(|(a, c)| *a == account && *c == id) => Ok(lead),
                            other => other,
                        };
                        outcomes[idx] = Some(match res {
                            Ok(Some(op)) => {
                                touched_accounts.insert(account.clone());
                                touched_keys.push(Key::new(account, id));
                                MailBatchOutcome::Done(op)
                            }
                            Ok(None) => MailBatchOutcome::Unchanged,
                            Err(f) => MailBatchOutcome::Failed(f),
                        });
                    }
                    for a in &touched_accounts {
                        self.schedule_mail(a)?;
                    }
                    if !touched_keys.is_empty() {
                        self.changed(
                            touched_accounts.into_iter().collect(),
                            touched_keys,
                            true,
                            true,
                            true,
                            false,
                        )?;
                    }
                }
                Answer::MailBatch(
                    outcomes
                        .into_iter()
                        .map(|o| o.unwrap_or(MailBatchOutcome::Unchanged))
                        .collect(),
                )
            }
            Command::MailReceipt(op) => Answer::MailReceipt(self.store.receipt(op)?),
            Command::BulkParts(op) => Answer::BulkParts(
                self.store
                    .bulk_parts(op)?
                    .into_iter()
                    .map(|(account, op, conversations)| {
                        let (done, changed_elsewhere, refused, gone, pending) = self.store.op_summary(op)?;
                        let c = self.store.conversation_summary(&[op])?;
                        Ok(BulkPart { account, op, conversations, summary: ActionSummary { done, changed_elsewhere, refused, gone, pending, conversations: ConversationCounts { done: c.0, changed_elsewhere: c.1, refused: c.2, gone: c.3, pending: c.4 } } })
                    })
                    .collect::<Result<_>>()?,
            ),
            Command::SentCounts { account } => {
                let a = self.account_id(&account)?;
                Answer::SentCounts(self.store.sent_counts(&a)?)
            }
            Command::MailSummary(op) => {
                let (done, changed_elsewhere, refused, gone, pending) = self.store.action_summary(op)?;
                let ops = self.store.bundled_or_self(op)?;
                let c = self.store.conversation_summary(&ops)?;
                Answer::ActionSummary(ActionSummary { done, changed_elsewhere, refused, gone, pending, conversations: ConversationCounts { done: c.0, changed_elsewhere: c.1, refused: c.2, gone: c.3, pending: c.4 } })
            }
            bulk @ (Command::SubmitMailAll { .. } | Command::SubmitMailKeys { .. }) => {
                let (scope, revision, action, except, mut chosen, seen) = match bulk {
                    Command::SubmitMailAll { scope, revision, action, except } => (scope, revision, action, except, None, vec![]),
                    Command::SubmitMailKeys { scope, revision, action, keys, seen } => (scope, revision, action, vec![], Some(keys), seen),
                    _ => return Err(Fault::Invalid),
                };
                self.space_ok()?;
                if !chosen.as_ref().is_some_and(|keys| all_seen(&seen, keys)) && revision != self.store.version()? {
                    return Err(Fault::Stale);
                }
                let left = self.store.came_since(&seen)?;
                if let Some(keys) = chosen.as_mut().filter(|_| !left.is_empty()) {
                    keys.retain(|k| !left.contains(k));
                    if keys.is_empty() {
                        return Err(came_meanwhile());
                    }
                }
                let t_bulk = Instant::now();
                let now = jiff::Timestamp::now().as_millisecond();
                let mut ops = vec![];
                let mut conversations = 0;
                let mut keys = vec![];
                let accounts: Vec<String> = match &chosen {
                    None => self.store.scope_accounts(&scope)?,
                    Some(ks) => ks.iter().map(|k| k.account.clone()).collect::<BTreeSet<_>>().into_iter().collect(),
                };
                let mut behind = vec![];
                for a in &accounts {
                    self.require_mail_writes(a)?;
                    // All of a mailbox as a copy has it that is behind: not what the person means.
                    if chosen.is_none() && self.peers.is_some() && self.behind_ms(a) > 60_000 {
                        behind.push(a.as_str());
                    }
                }
                if !behind.is_empty() {
                    // Said with the accounts, as many whole as a kept text holds (128 bytes).
                    let mut why = String::from("notInStep:");
                    for a in behind {
                        if why.len() + a.len() + 1 > 128 {
                            break;
                        }
                        if !why.ends_with(':') {
                            why.push(',');
                        }
                        why.push_str(a);
                    }
                    return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Unavailable, inbox_domain::statics::keep(&why))));
                }
                let mut failed = None;
                for a in accounts {
                    let got = match &chosen {
                        None => self.store.action_targets_all(&scope, &action, &a),
                        Some(ks) => ks.iter().filter(|k| k.account == a).map(|k| self.store.targets_seen(&scope, &action, &a, &k.id, &seen).map(|ids| (k.id.clone(), ids.unwrap_or_default()))).filter(|r| r.as_ref().map_or(true, |(_, ids)| !ids.is_empty())).collect::<inbox_store::Result<Vec<_>>>(),
                    };
                    let timing = self.fixture && inbox_source::lab_var_os!("INBOX_TEST_TIMING").is_some();
                    if timing {
                        eprintln!("timing targets_ms={}", t_bulk.elapsed().as_millis());
                    }
                    let targets: Vec<(String, Vec<String>)> = match got {
                        Ok(v) => v.into_iter().filter(|(c, _)| !except.iter().any(|k| k.account == a && &k.id == c)).collect(),
                        Err(e) => {
                            failed = Some(Fault::from(e));
                            break;
                        }
                    };
                    let t_queue = Instant::now();
                    let queued = self.store.queue_mail_set(&a, &targets, &action, chosen.is_none().then_some(scope.as_str()), now);
                    if timing {
                        eprintln!("timing queue_ms={} conversations={}", t_queue.elapsed().as_millis(), targets.len());
                    }
                    match queued {
                        Ok(Some((op, left_out))) => {
                            ops.push(op);
                            conversations += targets.len() - left_out;
                            keys.extend(targets.iter().map(|(c, _)| Key::new(&a, c)));
                        }
                        Ok(None) => {}
                        Err(e) => {
                            failed = Some(Fault::from(e));
                            break;
                        }
                    }
                }
                // All or nothing: an account that can't take it takes back what the others got.
                if let Some(f) = failed {
                    for o in &ops {
                        crate::log::ok_or_note("store: cancel_queued_group failed", self.store.cancel_queued_group(*o));
                    }
                    let accounts: Vec<String> = keys.iter().map(|k| k.account.clone()).collect::<BTreeSet<_>>().into_iter().collect();
                    self.changed(accounts, keys, true, true, true, false)?;
                    return Err(f);
                }
                // Those that wait in Later, too: the picked ones, or what of the whole place was taken.
                let of: Vec<(String, String)> = chosen.as_ref().unwrap_or(&keys).iter().map(|k| (k.account.clone(), k.id.clone())).collect();
                let lead = ops.first().copied();
                if !ops.is_empty() {
                    self.store.bundle(&ops)?;
                }
                let (lead, ended) = self.end_waits(lead, &of, &action, now)?;
                for (a, c) in ended {
                    let k = Key::new(&a, &c);
                    if !keys.contains(&k) {
                        conversations += 1;
                        keys.push(k);
                    }
                }
                for a in keys.iter().map(|k| k.account.clone()).collect::<BTreeSet<_>>() {
                    self.schedule_mail(&a)?;
                }
                let Some(lead) = lead else {
                    // (The others were so already: what there is to say is that these stay. Not of the first half of
                    // a move on labels: the second one takes the others out, and says it.)
                    if !left.is_empty() && !matches!(action, MailAction::Label { apply: true, .. }) {
                        return Err(came_meanwhile());
                    }
                    self.reply(id, Ok(Answer::NoChange));
                    return Ok(());
                };
                {
                    let accounts: Vec<String> = keys.iter().map(|k| k.account.clone()).collect::<BTreeSet<_>>().into_iter().collect();
                    self.changed(accounts, keys, true, true, true, false)?;
                    Answer::Bulk { op: lead, conversations, left }
                }
            }
            Command::UndoMail(op) if op >= inbox_store::pins::PIN_OP_BASE => {
                let keys: Vec<Key> = self
                    .store
                    .pin_undo(op)?
                    .into_iter()
                    .map(|(a, id)| Key::new(a, id))
                    .collect();
                let accounts: Vec<String> = keys
                    .iter()
                    .map(|k| k.account.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                self.changed(accounts, keys, true, true, true, false)?;
                Answer::Configured
            }
            Command::UndoMail(op) if self.store.bundled(op)?.len() > 1 => {
                // A bundled action (several accounts): one undo. Every account's part is undone
                // that can be; one that can't write now is kept as refused (its reason), one
                // whose writes were still queued as undone; all bundled, so MailSummary and
                // BulkParts of the answered op tell the whole undo, account by account (round 13).
                let now = jiff::Timestamp::now().as_millisecond();
                let mut inverses = vec![];
                let mut accounts = BTreeSet::new();
                let mut first_err = None;
                for o in self.store.bundled(op)? {
                    let jobs = self.store.receipt(o)?;
                    let a = jobs[0].a.clone();
                    let r = match self.require_mail_writes(&a) {
                        Err(e) => Err((e, "the account can't change mail now")),
                        // The lead part expired or already undone: the whole bundle is.
                        Ok(()) if accounts.is_empty() => Ok(self.store.undo_mail(o, now)?),
                        Ok(()) => self.store.undo_mail(o, now).map_err(|e| (Fault::from(e), "the undo was turned down")),
                    };
                    // As one account's undo (below): what was made with it goes with it.
                    if r.is_ok() {
                        self.quiet_undone(o);
                        self.snooze_undone(o);
                    }
                    let inv = match r {
                        Ok(Some(inv)) => {
                            self.schedule_mail(&a)?;
                            Some(inv)
                        }
                        Ok(None) => self.store.undo_recorded(o, now, None)?,
                        Err((e, reason)) => {
                            first_err.get_or_insert(e);
                            self.store.undo_recorded(o, now, Some(reason))?
                        }
                    };
                    inverses.extend(inv);
                    accounts.insert(a);
                }
                if inverses.is_empty()
                    && let Some(e) = first_err
                {
                    return Err(e);
                }
                self.store.bundle(&inverses)?;
                self.changed(accounts.into_iter().collect(), vec![], true, true, true, false)?;
                inverses.first().copied().map_or(Answer::Undone, Answer::Action)
            }
            Command::UndoMail(op) => {
                // A mute or a block made with it goes with it (worker/quiet.rs).
                self.quiet_undone(op);
                let jobs = self.store.receipt(op)?;
                self.require_mail_writes(&jobs[0].a)?;
                let inv = self
                    .store
                    .undo_mail(op, jiff::Timestamp::now().as_millisecond())?;
                self.snooze_undone(op);
                self.changed(
                    vec![jobs[0].a.clone()],
                    jobs.iter().map(|j| Key::new(&j.a, &j.thread)).collect::<BTreeSet<_>>().into_iter().collect(),
                    true,
                    true,
                    true,
                    false,
                )?;
                if inv.is_some() {
                    self.schedule_mail(&jobs[0].a)?;
                }
                inv.map_or(Answer::Undone, Answer::Action)
            }
            Command::CloseReader => Answer::NoChange,
            Command::CloseReaderFor { open } if self.open_request != Some(open) => Answer::NoChange,
            Command::CloseReaderFor { .. } => {
                self.open_request = None;
                let a = self.opened.as_ref().map(|k| k.account.clone());
                self.close_eager()?;
                if let Some(a) = a {
                    self.warm(&a)?;
                }
                Answer::Configured
            }
            Command::NetworkChanged(path) => {
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                {
                    self.native_network = false;
                    self.monitor = None;
                }
                self.set_network(path)?;
                if path == NetworkPath::Offline {
                    for (_, j) in std::mem::take(&mut self.idlers) {
                        j.abort();
                    }
                } else {
                    self.fetch_failed(None);
                }
                Answer::Configured
            }
            Command::VisibleScope { account, scope } => {
                if scope.is_empty() || scope.len() > 512 {
                    return Err(Fault::Invalid);
                }
                let a = self.account_id(&account)?;
                self.scopes.insert(a.clone(), scope);
                self.skips.remove(&a);
                // Settings › OpenCode: a verdict held while its row was on screen is filed once
                // the list showing it has gone.
                crate::log::ok_or_note("OpenCode's held verdict not filed", self.open_apply());
                crate::log::ok_or_note("release triage holds", self.aplos_release_holds());
                self.warm(&a)?;
                Answer::Configured
            }
            Command::RowsInView { account, mut conversations } => {
                if conversations.len() > 200 || conversations.iter().any(|c| c.is_empty() || c.len() > 512) {
                    return Err(Fault::Invalid);
                }
                // Each once, in the order given.
                let mut seen = BTreeSet::new();
                conversations.retain(|c| seen.insert(c.clone()));
                let a = self.account_id(&account)?;
                if self.in_view.get(&a) != Some(&conversations) {
                    self.aplos_note_in_view(&a, &conversations);
                    crate::log::ok_or_note("release unseen triage holds", self.aplos_release_unseen(&a, &conversations));
                    self.in_view.insert(a.clone(), conversations);
                    self.warm(&a)?;
                }
                Answer::Configured
            }
            Command::CheckNow(account) => {
                self.check_now(account.as_deref())?;
                Answer::Configured
            }
            Command::SetForeground(on) => {
                self.set_foreground(on);
                Answer::Configured
            }
            Command::CheckNew(a) => {
                let a = self.account_id(&a)?;
                self.check_head(&a, Some(id))?;
                return Ok(());
            }
            Command::Sync(a) => {
                let key = self.account_id(&a)?;
                let had_waits = self.meta.clear_folder_waits(&key);
                if had_waits
                    && let Some(w) = self.accounts.get_mut(&key)
                    && w.job.is_some()
                {
                    w.retry_folders = true;
                }
                if self.accounts.get(&key).is_some_and(|w| w.job.is_some())
                    && self.google_config(&key)?.is_some()
                {
                    self.check_head(&key, Some(id))?;
                } else {
                    self.start_sync(&key, Some(id), None)?;
                }
                return Ok(());
            }
            Command::Hydrate { key, message } => {
                self.hydrate(id, key, message)?;
                return Ok(());
            }
            c @ (Command::Rules | Command::PutRule(_) | Command::DeleteRule(_) | Command::DryRunRule(_) | Command::RunRule(_) | Command::UndoRuleRun(_) | Command::ReadRule(_)) => {
                return self.autopilot_command(id, c);
            }
        };
        // A draft changed: saved to the account after its quiet.
        match &answer {
            Answer::Draft(d) | Answer::Attached { draft: d, .. } => {
                let d = d.clone();
                self.draft_touched(&d);
            }
            _ => {}
        }
        self.reply(id, Ok(answer));
        Ok(())
    }
    /// By its id, or by its name where no other account has that: two may have one name (a linked
    /// computer's copy keeps its own), and one's name can be another's id.
    fn config(&self, a: &str) -> Result<ImapAccount> {
        let id = self.store.find_account(a)?.ok_or(Fault::Invalid)?;
        self.store.imap_accounts()?.into_iter().find(|c| c.name == id).ok_or(Fault::Invalid)
    }
    fn display_name(name: &str) -> Result<()> {
        if name.trim().is_empty() || name.len() > 4096 || name.contains('\0') {
            return Err(Fault::Invalid);
        }
        Ok(())
    }
    /// Whether an account signed in here goes by this name, or has it for its id: a new one can't.
    fn name_taken(&self, name: &str) -> Result<bool> {
        Ok(self.store.imap_accounts()?.iter().any(|c| c.display == name || c.name == name) || self.store.google_accounts()?.iter().any(|c| c.name == name || c.id == name))
    }
    fn account_key(&self, kind: &str, name: &str) -> Result<String> {
        Self::display_name(name)?;
        if name.len() <= 48
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            // A sign-in for an account copied from another server is that account's.
        if self.peers.is_some()
            && let Some(a) = self.store.peer_account_id(name)?
            && !self.has_sign_in(&a)
        {
            return Ok(a);
        }
        if self.store.synthetic_key(name)? {
                Ok(format!("{kind}:{name}"))
            } else {
                Ok(name.into())
            }
        } else {
            Ok(format!("{kind}:{}", uuid::Uuid::new_v4()))
        }
    }
    /// Whether this very mailbox is here already, under whatever name. By its server and user name,
    /// not by its address: an account's other addresses can be mailboxes of their own.
    fn mailbox_here(&self, i: &ImapInput) -> Result<bool> {
        Ok(self.store.imap_accounts()?.iter().any(|c| same_mailbox((&c.host, &c.user), (&i.host, &i.user)))
            || inbox_api::rewrites_from(&i.host) && self.store.google_accounts()?.iter().any(|c| inbox_store::same_google_address(&c.email, &i.user)))
    }
    fn already_here() -> Fault {
        Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "accountAlreadyHere"))
    }
    /// Whether an account goes by this name that is here only as a copy from another of the person's
    /// computers, and isn't this mailbox. (Of this one, it is the sign-in it lacks: `account_key`.)
    fn others_copy(&self, name: &str, address: &str) -> Result<bool> {
        let Some(a) = self.store.peer_account_id(name)?.filter(|a| !self.has_sign_in(a)) else { return Ok(false) };
        Ok(self.store.identity(&a).is_ok_and(|(_, mine)| !inbox_store::same_google_address(&mine, address)))
    }
    /// The name a new account goes by: the one asked for, or, where another account has it (the
    /// same person at two providers) or is about to, its whole address.
    fn free_name(&self, input: &ImapInput, identity: Option<&MailIdentity>) -> Result<String> {
        let here = self.store.imap_accounts()?;
        let address = identity.map(|i| i.address.as_str()).unwrap_or(&input.user);
        let numbered = (2..100).map(|n| format!("{} {n}", input.name));
        // (The same mailbox tried again, its first try still open, keeps its name.)
        let other = |host: &str, user: &str| !same_mailbox((host, user), (&input.host, &input.user));
        for name in [input.name.clone(), address.to_owned()].into_iter().chain(numbered) {
            let taken = here.iter().any(|c| c.display.eq_ignore_ascii_case(&name) || c.name.eq_ignore_ascii_case(&name))
                || self.store.google_accounts()?.iter().any(|c| c.name.eq_ignore_ascii_case(&name) || c.id.eq_ignore_ascii_case(&name))
                || self.others_copy(&name, address)?
                || self.flows.values().any(|g| g.name == name)
                || self.prepared.values().any(|p| p.expires > Instant::now() && p.input.name.eq_ignore_ascii_case(&name) && other(&p.input.host, &p.input.user))
                || self.adding.values().any(|(of, host, user)| of.eq_ignore_ascii_case(&name) && other(host, user));
            if !taken {
                return Ok(name);
            }
        }
        Err(Fault::Invalid)
    }
    fn identity(i: &MailIdentity) -> Result<()> {
        if i.name.is_empty()
            || i.name.len() > 4096
            || i.name.contains('\0')
            || !Self::mailbox_address(&i.address)
        {
            Err(Fault::Invalid)
        } else {
            Ok(())
        }
    }
    fn mailbox_address(s: &str) -> bool {
        s.len() <= 1024
            && !s.chars().any(|c| c.is_whitespace() || c.is_control())
            && s.split_once('@')
                .is_some_and(|(l, r)| !l.is_empty() && !r.is_empty() && !r.contains('@'))
    }
    fn dial(
        &mut self,
        id: u64,
        mut input: ImapInput,
        mode: DialMode,
        identity: Option<MailIdentity>,
        asker: Asker,
    ) -> Result<()> {
        let add = mode != DialMode::Test;
        let remote = asker == Asker::AnotherDevice;
        // (As in `command`.)
        let public = remote && !self.fixture;
        // Another device names no outgoing server of its own choice but the mailbox's own: the password
        // would go there, and so would the mail of an account that is here already as a copy.
        if remote && let Some(h) = input.smtp.as_mut().filter(|h| h.chosen) {
            if !submission::same_server(&h.host, &input.host) {
                return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "smtpOnlyOnTheMac")));
            }
            h.chosen = false;
        }
        if mode == DialMode::Prepare {
            self.prepared.retain(|_, p| p.expires > Instant::now());
            if self.prepared.len() >= 4 {
                return Err(Fault::Full);
            }
        }
        Self::display_name(&input.name)?;
        if let Some(i) = &identity {
            Self::identity(i)?;
        }
        if input.port == 0
            || input.host.is_empty()
            || input.user.is_empty()
            || input.password.is_empty()
            || input.password.len() > 4096
            || input.password.contains(['\r', '\n'])
        {
            return Err(Fault::Invalid);
        }
        if (self.fixture || input.test_ca.is_some() || input.fixture_secret_file)
            && (!self.fixture || !source_imap::loopback(&input.host))
        {
            return Err(Fault::Invalid);
        }
        // A local tool cannot supply a CA path. In a loopback fixture it uses the same
        // test root as the desktop form; the TLS hostname check still runs.
        if self.fixture && !public && input.test_ca.is_none() {
            input.test_ca = inbox_source::lab_var_os!("INBOX_FIXTURE_CA").map(PathBuf::from);
        }
        if add {
            if self.mailbox_here(&input)? {
                return Err(Self::already_here());
            }
        }
        // Here as a copy from another of the person's computers: this is the sign-in it lacks, under
        // whatever name it was typed (the iPhone gives the whole address), not a second account.
        let mut copy = None;
        if add && self.peers.is_some() {
            copy = self.store.copied_mailbox(&input.host, input.port, &input.user)?;
            // The same address by another way in (another port, through Google there): said, before the
            // password goes anywhere, not made a second account.
            if copy.is_none() && self.store.copied_address(identity.as_ref().map_or(&input.user, |i| &i.address))? {
                return Err(Self::already_here());
            }
        }
        let key = if let Some((a, name, user)) = copy {
            input.name = name;
            input.user = user;
            a
        } else {
            if add {
                input.name = self.free_name(&input, identity.as_ref())?;
            }
            self.account_key("imap", &input.name)?
        };
        let fixture = self.fixture;
        // Its outgoing server: the person's own choice, or the one its discovery named on the
        // account's own server. Tested with the same sign-in as the account is added, so that it
        // can send once it is here. Remote adds resolve and pin both endpoints before dialing.
        if input.smtp.as_ref().is_some_and(|h| h.chosen && !Self::outgoing_host(&h.host, h.port, fixture)) {
            return Err(Fault::Invalid);
        }
        if add {
            self.adding.insert(id, (input.name.clone(), input.host.clone(), input.user.clone()));
        }
        let smtp = input.smtp.clone().filter(|h| add && (h.chosen || submission::same_server(&h.host, &input.host) && (!fixture || source_imap::loopback(&h.host))));
        self.jobs.spawn(async move {
            let mut config = Config {
                name: key,
                user: input.user.clone(),
                host: input.host.clone(),
                port: input.port,
                tls: input.tls,
                test_ca: input.test_ca.clone(),
                fixture,
                xoauth2: false,
                writes: false,
                at: vec![],
            };
            let result = caught("signIn", async {
                if public {
                    config.at = network::public_addresses(&config.host, config.port).await?;
                }
                let source = match Imap::connect(&config, &input.password, vec![]).await {
                    Ok(source) => source,
                    // A name another device gave is never looked into from here.
                    Err(e) if public => return Err(e.into()),
                    Err(e) => return Err(diagnose::explained(e.into(), &config.host, config.port).await),
                };
                let mut d = source.discover().await?;
                if let Some(i) = identity {
                    d.identity = s::Actor {
                        name: i.name,
                        endpoint: Some(i.address),
                    };
                } else if Self::mailbox_address(&input.user) {
                    d.identity.endpoint = Some(input.user.clone());
                }
                let sent = d.collections.iter().find(|c| c.role == s::Role::Sent).map(|c| c.key.clone());
                let caps = source.capabilities().join(" ");
                // This connection has done its part: while the sending server is tried, it reads which
                // addresses the mailbox is written from and to.
                let gmail = inbox_api::rewrites_from(&config.host) || caps.split_whitespace().any(|c| c.eq_ignore_ascii_case("X-GM-EXT-1"));
                let heads = (add && !gmail).then(|| addresses::Heads::begin(async move { Ok(source) }));
                let tested = match smtp {
                    Some(h) => {
                        let starttls = matches!(h.tls, Tls::Starttls);
                        let tried = async {
                            let at = match public && !fixture {
                                true => network::public_addresses(&h.host, h.port).await?.first().map(|v| v.ip()),
                                false => None,
                            };
                            let client = source_imap::smtp::Smtp::new(&h.host, h.port, starttls, &input.user, &input.password, input.test_ca.as_deref(), fixture, false, at)?;
                            client.test_sign_in().await?;
                            Ok::<_, Fault>(client.size_limit().await.ok().flatten())
                        }
                        .await;
                        let size = tried.map_err(submission::outgoing_fault)?;
                        Some((inbox_store::submission::SmtpSettings {
                            host: h.host, port: h.port, starttls, user: input.user.clone(),
                            credential: None, sent: sent.unwrap_or_default(),
                            filing: inbox_store::submission::SentFiling::Observe,
                        }, size))
                    }
                    None => None,
                };
                Ok((d, caps, tested, heads))
            })
            .await;
            Done::Dial {
                id,
                input,
                mode,
                public,
                result,
            }
        });
        Ok(())
    }
    fn imap_password(
        &mut self,
        id: u64,
        a: &str,
        password: zeroize::Zeroizing<String>,
        outgoing: Option<bool>,
    ) -> Result<()> {
        if password.is_empty() || password.len() > 4096 || password.contains(['\r', '\n']) {
            return Err(Fault::Invalid);
        }
        let c = self.config(a)?;
        if (self.fixture || c.ca.is_some()) && (!self.fixture || !source_imap::loopback(&c.host)) {
            return Err(Fault::Invalid);
        }
        let a = c.name.clone();
        let epoch = self.accounts.get(&a).ok_or(Fault::Invalid)?.epoch;
        let fixture = self.fixture;
        let sending = self.store.smtp(&a)?.filter(|s| s.credential.is_none());
        // Its outgoing server has a password of its own and turned that one down: that is asked for.
        let refused = self.accounts.get(&a).is_some_and(|w| w.sending_refused && w.state != SyncState::SignInNeeded);
        // (Who asked says which it was: the state may be another by now.)
        let its = outgoing.unwrap_or_else(|| refused && self.accounts.get(&a).is_some_and(|w| matches!(w.state, SyncState::Idle | SyncState::Syncing { .. })));
        let own = self.store.smtp(&a)?.filter(|s| its && s.credential.is_some());
        if outgoing == Some(true) && own.is_none() {
            return Err(Fault::Stale);
        }
        let its_own = own.clone();
        let address = self.store.own_address(&a)?;
        let dir = self.dir.clone();
        self.jobs.spawn(async move {
            let result = caught("signIn", async {
                if let Some(s) = &its_own {
                    let at = network::sending_server(&c, &s.host, s.port).await?;
                    submission::smtp(&c, s, &dir, fixture, Some(password.as_str()), at)?.test_sign_in().await?;
                    return Ok((None, false));
                }
                let cfg = Config {
                    at: network::mail_server(&c).await?,
                    name: c.name.clone(),
                    user: c.user.clone(),
                    host: c.host.clone(),
                    port: c.port,
                    tls: if c.tls == "implicit" {
                        Tls::Implicit
                    } else {
                        Tls::Starttls
                    },
                    fixture,
                    test_ca: c.ca.clone().map(PathBuf::from),
                    xoauth2: false,
                    writes: false,
                };
                match Imap::connect(&cfg, &password, vec![]).await {
                    Ok(_) => {}
                    Err(e) if !cfg.at.is_empty() => return Err(e.into()),
                    Err(e) => return Err(diagnose::explained(e.into(), &cfg.host, cfg.port).await),
                }
                Ok(match sending {
                    // It refused already: another way to send isn't looked for, the person is told.
                    Some(server) if refused => (None, sending::refuses(&c, &server, &dir, fixture, &password).await),
                    Some(server) if sending::lets_go(&c, &server, address.as_deref(), &dir, fixture, &password).await => (Some(server), false),
                    _ => (None, false),
                })
            })
            .await;
            Done::Password {
                id,
                a,
                epoch,
                password,
                own,
                result,
            }
        });
        Ok(())
    }
    fn save(&mut self, mut i: ImapInput, d: s::Discovery, caps: String, public: bool) -> Result<()> {
        // Its outgoing server: set up as soon as it is kept (sending.rs). The person at this
        // computer alone names one on another domain.
        if let Some(mut h) = i.smtp.take() {
            h.chosen &= !public;
            self.send_setup.hint(d.account.clone(), h);
        }
        // (Asked for twice at once, or under two names.)
        if self.mailbox_here(&i)? {
            return Err(Self::already_here());
        }
        // (A copy that gets its sign-in keeps its name, also beside another account's.)
        let joins = self.peers.is_some() && self.store.copied_mailbox(&i.host, i.port, &i.user)?.is_some_and(|(a, ..)| a == d.account);
        if !joins
            && (self.name_taken(&i.name)?
                || self.flows.values().any(|g| g.name == i.name))
        {
            return Err(Fault::Invalid);
        }
        let a = d.account.clone();
        let c = ImapAccount {
            writes: false,
            name: a.clone(),
            display: i.name,
            host: i.host,
            user: i.user,
            port: i.port,
            tls: match i.tls {
                Tls::Implicit => "implicit",
                Tls::Starttls => "starttls",
            }
            .into(),
            ca: i.test_ca.map(|p| p.to_string_lossy().into_owned()),
            credential: uuid::Uuid::new_v4().to_string(),
            file: self.fixture,
            caps,
            oauth: None,
            imap_public: public,
            smtp_public: false,
        };
        let vault = secrets::open(&self.dir, &c.credential, &c.host, self.fixture, c.file)
            .map_err(secrets::account_fault)?;
        self.store.reserve_credential(&c)?;
        if vault.put(&i.password).is_err() {
            vault.remove().map_err(|_| Fault::Credentials)?;
            self.store.forget_reservation(&c.credential)?;
            return Err(Fault::Credentials);
        }
        if let Err(e) = self.store.add_imap(&c, &d) {
            vault.remove().map_err(|_| Fault::Credentials)?;
            self.store.forget_reservation(&c.credential)?;
            return Err(e.into());
        }
        if i.receive_only {
            self.store.set_receive_only(&a)?;
        }
        self.track(a.clone());
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        self.start_network_monitor();
        self.changed(vec![], vec![], true, true, true, true)?;
        self.notify_account(&a);
        Ok(())
    }
    fn start_sync(&mut self, a: &str, id: Option<u64>, page_limit: Option<usize>) -> Result<()> {
        self.accounts.get(a).ok_or(Fault::Invalid)?;
        if let Some(s) = self.accounts.get_mut(a)
            && s.job.is_some()
        {
            if page_limit.is_none() && id.is_some() && s.request.is_none() {
                s.request = id;
                return Ok(());
            }
            return Err(Fault::Full);
        }
        if self.accounts.values().filter(|w| w.job.is_some()).count() >= reconnect::PLACES {
            return Err(Fault::Full);
        }
        // A refused password is tried by a look at the mail alone, which hears what the server says is
        // wrong; what waits goes once it is taken. And only as the person asks, or at its time while a
        // refusal is waited out: a change made meanwhile, theirs or the app's own (an old sign-in code
        // put away), waits here and asks the server nothing.
        let proving = self.proving(a);
        let asked = self.accounts.get_mut(a).is_some_and(|w| std::mem::take(&mut w.asked));
        let unsure = self.accounts.get(a).is_some_and(|w| w.refusals > 0);
        if id.is_none() && !asked && (proving || unsure && self.accounts.get(a).is_some_and(|w| w.due > Instant::now())) {
            return Ok(());
        }
        let look_only = proving || unsure;
        if let Some(w) = self.accounts.get_mut(a) {
            w.held_back |= look_only;
            w.tries.begins(Instant::now());
        }
        let (sends, changes) = self.accounts.get(a).map_or((true, true), |w| (w.sends.ready(), w.changes.ready()));
        if !look_only && sends && let Some(op) = self.store.next_submission(a, submission::now())? {
            return self.start_delivery(op, id, page_limit, false, false);
        }
        // What was frozen here is sent from here; the rest is the lead's.
        if self.peers.is_some() && !self.fetches(a) {
            return if look_only { self.look_itself(a, id) } else { self.follow(a, id) };
        }
        if self.peers.is_some() {
            self.return_stale_now();
        }
        if !look_only && changes && id.is_none() && page_limit.is_none() && self.look_between(a)? {
            return Ok(());
        }
        if !look_only && changes && self.start_batch(a, id, page_limit)? {
            return Ok(());
        }
        if !look_only && changes && let Some(j) = self.store.next_write(a, 0)? {
            return self.start_write(j, id, page_limit);
        }
        self.store
            .mark_check(a, jiff::Timestamp::now().as_millisecond())?;
        let remote = self.reach(a, look_only)?;
        if id.is_some() {
            self.cancel_snippet(a);
        }
        self.epoch += 1;
        let epoch = self.epoch;
        let gmail = matches!(&remote, google::Remote::Google(..));
        let dir = self.dir.clone();
        let send = self.push.clone();
        let a1 = a.to_owned();
        let refresh_aliases = gmail && self.store.aliases_due(a, submission::now())?;
        let policy_on = !gmail && self.store.policy_enabled(a)?;
        let rights_known: BTreeSet<String> = if policy_on {
            self.store
                .write_rights(a)?
                .flag_folders
                .into_iter()
                .map(|f| f.id)
                .collect()
        } else {
            BTreeSet::new()
        };
        let rights_force = policy_on
            && (id.is_some()
                || self
                    .accounts
                    .get(a)
                    .is_none_or(|w| w.rights_checked.is_none_or(|t| t.elapsed() >= Duration::from_secs(6 * 3600))));
        let rights_asked = self.accounts[a].rights_asked.clone();
        let cooldown = self.accounts[a].cooldown.clone();
        let gmail_imap = matches!(&remote, google::Remote::Imap(c, _) if c.caps.split_whitespace().any(|v| v.eq_ignore_ascii_case("X-GM-EXT-1")) || matches!(c.host.as_str(), "imap.gmail.com" | "imap.googlemail.com"));
        let pace = Arc::new(pacing::Backfill::new(self.link.clone(), gmail_imap).head_start(self.accounts[a].head_start.clone()));
        let progress = pace.progress.clone();
        let self_visible = self.auto || self.path == NetworkPath::Unmetered;
        let front_due = self.accounts.get(a).is_some_and(|w| w.front_due);
        let fronting = gmail && self.fronting(a)?;
        let poll = self.poll;
        let meta = self.meta.clone();
        meta.path.store(read::path_code(self.path), std::sync::atomic::Ordering::Relaxed);
        let share = self.peers.as_ref().map(|_| self.mesh.share.clone());
        self.meta.history.write().unwrap_or_else(|p| p.into_inner()).insert(a.to_owned(), Arc::downgrade(&progress));
        let handle = self.jobs.spawn(async move {
            let mut pages = 0;
            let result = caught("round", async {
                loop {
              use s::download::Download;
              let (wait, recovering) = {
                  let c = cooldown.lock().unwrap_or_else(|p| p.into_inner());
                  (c.remaining(), c.recovering())
              };
              if wait > Duration::from_secs(30) { break Err(Fault::RateLimited(wait.as_secs_f64().ceil() as u64)) }
              if !wait.is_zero() {
                  progress.slowdown(Instant::now() + wait);
                  tokio::time::sleep(wait).await;
              }
              if recovering { pace.throttled(); }
              progress.stage("connect", None);
              // Gmail's counts of the labels, beside the pages (they end with the round).
              let mut counting = JoinSet::<()>::new();
              let round = async {
                let foreground = Lane::new(if id.is_some() {
                    Priority::Interactive
                } else {
                    Priority::Fresh
                });
                let deep = Lane::new(Priority::Backfill);
                let fresh = Lane::new(Priority::Fresh);
                let (mut src, folders, d, caps, mut loader_fault) = foreground.run(remote.clone().open(&dir, true)).await?;
                if !gmail {
                    meta.folders_listed(&a1, &folders);
                }
                let (tx, rx) = oneshot::channel();
                let mut folder_problem = None;
                // Another folder's trouble is that folder's: the round is the inbox's.
                let inbox = d.collections.iter().find(|c| c.role == s::Role::Inbox).map(|c| c.key.clone());
                let listed: BTreeSet<String> = d.collections.iter().filter(|c| c.role != s::Role::All).map(|c| c.key.clone()).collect();
                // One question for each folder: with none of the answers there yet they come first,
                // or else after the mail, which waited for all of them at every start.
                let rights_due = policy_on && (rights_force || listed.iter().any(|k| !rights_known.contains(k) && !rights_asked.contains(k)));
                let writable = if rights_due && rights_known.is_empty() {
                    match src.write_folders().await {
                        Ok(folders) => Some(folders),
                        // A malformed SELECT during the rights refresh must not prevent
                        // EXAMINE and inventory of the other folders on a clean connection.
                        Err(e) if s::unreadable(&e).is_some() => {
                            let Fault::Provider(mut p) = Fault::from(e) else { return Err(Fault::Invalid) };
                            p.domain = "client at IMAP SELECT rights: unexpected response";
                            folder_problem = Some(p);
                            let (fresh_src, _, _, fresh_fault) = foreground.run(remote.clone().open_source_tracked(&dir, true)).await?;
                            src = fresh_src;
                            loader_fault = fresh_fault;
                            None
                        }
                        Err(e) => return Err(e.into()),
                    }
                } else {
                    None
                };
                let rights_later = rights_due && !rights_known.is_empty();
                let aliases = if refresh_aliases {
                    Some(src.send_as().await?)
                } else {
                    None
                };
                progress.stage("catalog", None);
                send.send(Push::Catalog {
                    aliases,
                    writable,
                    a: a1.clone(),
                    epoch,
                    d,
                    caps,
                    ack: tx,
                })
                .await
                .map_err(|_| Fault::Closed)?;
                rx.await.map_err(|_| Fault::Closed)??;
                let db = Store::open(&dir, false)?;
                // A first pass goes on from where it was: what came since it began is in no page
                // of it. That comes first: the newest mail, walked back to what the pass had
                // (after a start, an offline spell or a sleep), then the history since.
                if gmail && page_limit.is_none() {
                    progress.stage("Gmail new mail", None);
                    use source_gmail::{FRONT_STREAM, LIVE_STREAM, STREAM};
                    let main = db.progress(&a1, STREAM)?;
                    let live = db.progress(&a1, LIVE_STREAM)?;
                    let front = db.progress(&a1, FRONT_STREAM)?;
                    let walk = front_due || !source_gmail::front_settled(&main, &front, &live);
                    if let Some(mut progress) = source_gmail::front_start(&main, &front).filter(|_| walk) {
                        loop {
                            let pulled = fresh.run(src.pull(s::PullRequest { new_only: false, stream: FRONT_STREAM.into(), progress: progress.clone(), page_size: 256 })).await;
                            if pulled.is_err() && let Some(f) = loader_fault.take() {
                                return Err(f);
                            }
                            let page = match pulled {
                                // An answer that can't be read isn't a reason to hold the pass up.
                                Err(e @ (s::SourceError::Protocol | s::SourceError::Limit | s::SourceError::InvalidCheckpoint)) => {
                                    crate::log::note("the newest mail's walk stopped", format!("{a1}: {e:?}"));
                                    break;
                                }
                                other => other?,
                            };
                            let more = match &page.end {
                                s::PageEnd::More(next) | s::PageEnd::Window(next) => Some(next.clone()),
                                s::PageEnd::Deferred(p) => return Err(Fault::Provider(*p)),
                                s::PageEnd::Complete(_) => None,
                            };
                            send_page(&send, &a1, epoch, FRONT_STREAM, page).await?;
                            let Some(next) = more else { break };
                            progress.continuation = Some(next);
                        }
                    }
                    // (None: no pass under way.)
                    if source_gmail::front_start(&main, &front).is_some()
                        && let Some(mut progress) = source_gmail::front_history(&main, &live)
                    {
                        loop {
                            let pulled = fresh.run(src.pull(s::PullRequest { new_only: false, stream: LIVE_STREAM.into(), progress: progress.clone(), page_size: 256 })).await;
                            if pulled.is_err() && let Some(f) = loader_fault.take() {
                                return Err(f);
                            }
                            let page = match pulled {
                                // Older than the provider keeps: followed from the walk on. (The
                                // pass's own end lists the mailbox again for what came before.)
                                Err(e @ (s::SourceError::Protocol | s::SourceError::Limit)) => {
                                    crate::log::note("the history wasn't followed", format!("{a1}: {e:?}"));
                                    break;
                                }
                                Err(s::SourceError::InvalidCheckpoint) => {
                                    let Some(h) = source_gmail::front_base(&main, &db.progress(&a1, FRONT_STREAM)?) else { break };
                                    s::ChangePage { changes: vec![], end: s::PageEnd::Complete(h) }
                                }
                                other => other?,
                            };
                            let more = match &page.end {
                                s::PageEnd::More(next) | s::PageEnd::Window(next) => Some(next.clone()),
                                s::PageEnd::Deferred(p) => return Err(Fault::Provider(*p)),
                                s::PageEnd::Complete(_) => None,
                            };
                            send_page(&send, &a1, epoch, LIVE_STREAM, page).await?;
                            let Some(next) = more else { break };
                            progress.continuation = Some(next);
                        }
                    }
                }
                let mut paused = false;
                let mut deferred_folder = false;
                for stream in folders {
                    if !gmail && inbox.as_ref() != Some(&stream) && meta.folder_waiting(&a1, &stream, Instant::now()) {
                        deferred_folder = true;
                        continue;
                    }
                    let mut progress = db.progress(&a1, &stream)?;
                    let mut first =
                        progress.continuation.is_none() && progress.checkpoint.is_none();
                    let mut recent = first;
                    let mut round_first = true;
                    loop {
                        // From the first page kept on, so that no mail waits for a count.
                        if let google::Remote::Google(_, api) = &remote
                            && source_gmail::counts_due(api, &progress)
                        {
                            while counting.try_join_next().is_some() {}
                            if counting.is_empty() {
                                counting.spawn(count_labels(api.clone(), send.clone(), a1.clone(), epoch));
                            }
                        }
                        if page_limit.is_some_and(|n| pages >= n) {
                            return folder_problem.map_or(Ok(false), |p| Err(Fault::Provider(p)));
                        }
                        // Too short an inbox to fill a screen; or the history after changes made
                        // here (what it says of them and of changes made elsewhere meanwhile
                        // isn't left waiting behind fetched-ahead bodies).
                        let visible = gmail
                            && !first
                            && (self_visible && db.visible_inbox_count(&a1)? < 20
                                || !source_gmail::inventory_pending(&progress) && db.any_label_due(&a1)?);
                        let metered = read::backfill_pause(meta.path.load(std::sync::atomic::Ordering::Relaxed)).is_some();
                        let lane = if first || recent && !metered || metered && round_first && !gmail
                            || progress.continuation.is_none() && progress.checkpoint.is_some()
                        {
                            &foreground
                        } else if visible {
                            &fresh
                        } else {
                            // Older mail on a metered or low-data path waits (new mail, opens and
                            // sends don't): the round ends here and says so (Inventory.paused).
                            // Not paused: an inbox still too short to fill a screen (Gmail), and
                            // a round's first page of each IMAP folder (planned newest first, so
                            // new mail comes in it; Gmail's new mail comes by history instead).
                            if read::backfill_pause(meta.path.load(std::sync::atomic::Ordering::Relaxed)).is_some()
                                && !(gmail && db.visible_inbox_count(&a1)? < 20)
                                && (gmail || !round_first)
                            {
                                meta.paused.write().unwrap_or_else(|p| p.into_inner()).insert(a1.clone());
                                read::forget_pace(&meta, &a1);
                                paused = true;
                                break;
                            }
                            if !metered { meta.paused.write().unwrap_or_else(|p| p.into_inner()).remove(&a1); }
                            // Alone among the person's servers for a while: what is new only.
                            if share.as_ref().is_some_and(|s| s.load(std::sync::atomic::Ordering::Relaxed) == roles::SHARE_NEW_ONLY) && (gmail || !round_first) {
                                return Ok(false);
                            }
                            &deep
                        };
                        first = false;
                        let small = round_first;
                        round_first = false;
                        let round_first = small;
                        // IMAP on a metered or low-data path: the round's first page per folder
                        // takes new mail only.
                        let background = std::ptr::eq(lane, &deep);
                        let asked = Instant::now();
                        let new_only = !gmail && read::backfill_pause(meta.path.load(std::sync::atomic::Ordering::Relaxed)).is_some();
                        let pull = lane.run(src.pull(s::PullRequest {
                                new_only,
                                stream: stream.clone(),
                                progress: progress.clone(),
                                page_size: if background { pace.window() } else if page_limit.is_some() {
                                    64
                                } else if gmail && round_first && progress.checkpoint.is_some() {
                                    // New mail since the last round: a small first page so the
                                    // newest arrives within seconds (each read is 20 units).
                                    16
                                } else if gmail {
                                    256
                                } else {
                                    32
                                },
                            }));
                        if gmail { pace.progress.stage("Gmail inventory", None); }
                        let pulled = if background {
                            {
                                let _wait = pace.progress.waiting(s::download::Wait::Budget);
                                tokio::time::sleep(s::download::WINDOW_PAUSE).await;
                            }
                            let meter: Arc<dyn s::download::Download> = pace.clone();
                            source_imap::INVENTORY_READ.scope(Some(meter.clone()), source_gmail::INVENTORY_READ.scope(meter, pull)).await
                        } else if gmail_imap {
                            // Even the first (and recent) Gmail IMAP pages transfer inventory;
                            // a large Inbox must not spend its daily cap on the foreground lane.
                            let meter: Arc<dyn s::download::Download> = pace.clone();
                            source_imap::INVENTORY_READ.scope(Some(meter), pull).await
                        } else { pull.await };
                        let page = match pulled {
                            Ok(page) => page,
                            Err(e) => return Err(loader_fault.take().unwrap_or_else(|| Fault::from(e))),
                        };
                        if let Some(oldest) = page.changes.iter().filter_map(|c| match c {
                            s::Change::Entry(e) => Some(e.date_ms), _ => None,
                        }).min() {
                            recent = oldest >= submission::now() - s::download::RECENT_MS;
                        }
                        if !gmail && matches!(&page.end, s::PageEnd::Window(cursor) if cursor.ends_with(":0")) { recent = false; }
                        // Half of the quota left to who may be using it: as long again before the next.
                        if background && gmail && share.as_ref().is_some_and(|s| s.load(std::sync::atomic::Ordering::Relaxed) == roles::SHARE_HALF) {
                            let _wait = pace.progress.waiting(s::download::Wait::Budget);
                            tokio::time::sleep(asked.elapsed().min(Duration::from_secs(5))).await;
                        }
                        let ends_page = !gmail || !source_gmail::inside_listing(&page.end);
                        if ends_page {
                            pages += 1;
                        }
                        let non_inbox = !gmail && inbox.as_ref() != Some(&stream);
                        let done = match &page.end {
                            s::PageEnd::Deferred(p) => {
                                if non_inbox {
                                    meta.folder_asked(&a1, &stream, true, poll);
                                    deferred_folder = true;
                                    crate::log::note("a folder couldn't be read", format!("{a1}: {}", p.reason_at()));
                                } else {
                                    folder_problem.get_or_insert(*p);
                                }
                                true
                            }
                            s::PageEnd::More(next) | s::PageEnd::Window(next) => {
                                if non_inbox {
                                    meta.folder_asked(&a1, &stream, false, poll);
                                }
                                progress.continuation = Some(next.clone());
                                false
                            }
                            s::PageEnd::Complete(_) => {
                                if non_inbox {
                                    meta.folder_asked(&a1, &stream, false, poll);
                                }
                                true
                            }
                        };
                        let (tx, rx) = oneshot::channel();
                        pace.progress.stage("commit", None);
                        send.send(Push::Page {
                            a: a1.clone(),
                            epoch,
                            stream: stream.clone(),
                            page,
                            ends_page,
                            ack: tx,
                        })
                        .await
                        .map_err(|_| Fault::Closed)?;
                        rx.await.map_err(|_| Fault::Closed)??;
                        if new_only && !done {
                            meta.paused.write().unwrap_or_else(|p| p.into_inner()).insert(a1.clone());
                            paused = true;
                            break;
                        }
                        if done {
                            // The pass has ended: the counts here are true now.
                            counting.abort_all();
                            if let google::Remote::Google(_, api) = &remote
                                && stream == source_gmail::STREAM
                            {
                                while counting.join_next().await.is_some() {}
                                source_gmail::counts_over(api).await;
                            }
                            break;
                        }
                    }
                }
                if rights_later {
                    match src.write_folders().await {
                        Ok(writable) => {
                            let (tx, rx) = oneshot::channel();
                            send.send(Push::Rights { a: a1.clone(), epoch, writable, asked: listed, ack: tx }).await.map_err(|_| Fault::Closed)?;
                            rx.await.map_err(|_| Fault::Closed)??;
                        }
                        Err(e) if s::unreadable(&e).is_some() => {
                            let Fault::Provider(mut p) = Fault::from(e) else { return Err(Fault::Invalid) };
                            p.domain = "client at IMAP SELECT rights: unexpected response";
                            folder_problem.get_or_insert(p);
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                let _closed = src.close().await;
                match folder_problem {
                    Some(p) => Err(Fault::Provider(p)),
                    None => Ok(!paused && !deferred_folder),
                }
              };
              let result = source_imap::HISTORY.scope(progress.clone(), source_gmail::HISTORY.scope(progress.clone(), source_imap::INVENTORY_READ.scope(None, round))).await;
              // A round that ends before its pass (a page limit, a paused download) gives them a moment:
              // cut off at once each time, they would never be there on a metered path. The next goes on.
              if result.is_ok() {
                  let _in_time = tokio::time::timeout(Duration::from_secs(10), async { while counting.join_next().await.is_some() {} }).await;
              }
              let Err(f) = result else {
                  *cooldown.lock().unwrap_or_else(|p| p.into_inner()) = pacing::Cooldown::default();
                  break result;
              };
              if f.trouble_kind() != TroubleKind::RateLimited { break result }
              cooldown.lock().unwrap_or_else(|p| p.into_inner()).slow(f.retry_after());
              // Reopen from the last committed page (also required after BYE). The old session
              // has gone out of scope, so a retry never keeps two inventory connections open.
            }
            })
            .await;
            Done::Sync {
                a: a1,
                epoch,
                result,
                let_in: progress.snapshot().let_in,
            }
        });
        let imap_backfilling = !gmail
            && self
                .meta
                .folders(&self.store, a)
                .map(|(n, started, done)| started == 0 || done < n)
                .unwrap_or(true);
        let gmail_backfilling = gmail
            && self
                .store
                .progress(a, source_gmail::STREAM)
                .map(|p| p.checkpoint.is_none() || p.continuation.is_some())
                .unwrap_or(false);
        let w = self.accounts.get_mut(a).ok_or(Fault::Invalid)?;
        w.job = Some(handle);
        w.deep = imap_backfilling || gmail_backfilling;
        w.run = epoch;
        w.after_change = false;
        w.limit = page_limit;
        // Round 12: the first look for new mail soon after a pass starts, then every few seconds.
        // (While its front is walked the newest are on their way: a little later, not twice.)
        w.next_head = Instant::now() + Duration::from_secs(if fronting { 8 } else { 2 });
        w.request = id;
        w.delta = Delta::default();
        // "Needs to be signed in again" stands until the server takes the password.
        if !proving {
            w.state = SyncState::Syncing { pages: 0 };
        }
        self.notify_account(a);
        Ok(())
    }
    async fn push_page(&mut self, p: Push) {
        match p {
            Push::CheckStep { .. } => unreachable!("handled by owner loop"),
            // The loop repairs (it checks DAMAGED after every turn); this only wakes it.
            Push::Damaged => {}
            Push::ImageStored(url) => self.image_stored(&url),
            Push::Witnesses { pairs, ack } => {
                // Nothing to do if the other side has gone: no one waits for this.
                let _unheard = ack.send(self.store.set_witnesses(&pairs).map_err(Into::into));
            }
            Push::Rights { a, epoch, writable, asked, ack } => {
                let result = (|| {
                    let w = self.accounts.get_mut(&a).filter(|w| w.run == epoch).ok_or(Fault::Stale)?;
                    w.rights_checked = Some(Instant::now());
                    w.rights_asked = asked;
                    if self.store.refresh_write_folders(&a, &writable)? {
                        self.changed(vec![a.clone()], vec![], true, true, false, true)?;
                    }
                    Ok(())
                })();
                let _sent = ack.send(result);
            }
            Push::Claim {
                job,
                epoch,
                fields,
                witness,
                ack,
            } => {
                let res = if self.accounts.get(&job.a).is_some_and(|w| w.run == epoch) {
                    self.store
                        .claim(&job, &fields, witness.as_deref())
                        .map_err(Into::into)
                } else {
                    Err(Fault::Stale)
                };
                let _sent = ack.send(res);
            }
            Push::Authorization(challenge) => {
                if self.flows.contains_key(&challenge.request) {
                    self.event(Event::Authorization(challenge));
                }
            }
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            Push::Power(sleeping) => self.power_notice(sleeping),
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            Push::Network(path) => {
                if self.native_network {
                    crate::log::ok_or_note("set_network failed", self.set_network(path));
                }
                self.send_setup_soon();
            }
            Push::Catalog {
                aliases,
                writable,
                a,
                epoch,
                d,
                caps,
                ack,
            } => {
                let result = (|| {
                    if !self.accounts.get(&a).is_some_and(|w| w.run == epoch) {
                        return Err(Fault::Stale);
                    }
                    // (Gmail's can be from memory: it is heard by Google's own answers, next_round.)
                    if !self.google_clients.contains_key(&a) {
                        self.heard(&a);
                    }
                    let before = self
                        .store
                        .catalog()?
                        .boxes
                        .into_iter()
                        .filter(|b| b.account == a)
                        .map(|b| (b.id, b.name, b.role))
                        .collect::<Vec<_>>();
                    // Folders found without being listed (Role::System, source-imap): kept as they
                    // are known, since nothing was said of them.
                    let mut d = d;
                    let keep: Vec<String> = d.collections.iter().map(|c| c.key.clone()).collect();
                    if d.source_kind == "imap" {
                        d.collections.retain(|c| c.role != s::Role::System);
                    }
                    self.store.register(&d)?;
                    // Folders the server no longer lists (deleted, or renamed: the new name is
                    // listed and fetched as its own) go with their messages.
                    if d.source_kind == "imap" {
                        self.store.forget_folders(&a, &keep)?;
                    }
                    self.password_taken(&a)?;
                    let caps_changed = self.store.update_caps(&a, &caps)?;
                    let after = self
                        .store
                        .catalog()?
                        .boxes
                        .into_iter()
                        .filter(|b| b.account == a)
                        .map(|b| (b.id, b.name, b.role))
                        .collect::<Vec<_>>();
                    let rights_changed = if let Some(b) = writable {
                        if let Some(w) = self.accounts.get_mut(&a) {
                            w.rights_checked = Some(Instant::now());
                        }
                        self.store.refresh_write_folders(&a, &b)?
                    } else {
                        false
                    };
                    let aliases_changed = aliases.is_some();
                    if let Some(v) = aliases {
                        self.store.save_aliases(&a, &v, submission::now())?;
                    }
                    if aliases_changed || caps_changed || rights_changed || before != after {
                        self.changed(vec![a.clone()], vec![], true, true, false, true)?;
                    }
                    Ok(())
                })();
                let _sent = ack.send(result);
            }
            Push::Page {
                a,
                epoch,
                stream,
                page,
                ends_page,
                ack,
            } => {
                let result = async {
                    if !self.accounts.get(&a).is_some_and(|w| w.run == epoch) {
                        return Err(Fault::Stale);
                    }
                    let mut d = Delta::default();
                    let mut keys = BTreeSet::new();
                    let mut ids = vec![];
                    // Mail new enough to be read by OpenCode, when the person connected it: its
                    // first list waits for an answer, and the read-ahead of its text (the only
                    // fetch) goes first, so the classifier reads what the app is reading.
                    let hold_after = self.open.since().unwrap_or(i64::MAX);
                    let mut fresh = false;
                    // (`added` counts what is read once more too.)
                    let new = ai_triage::not_here_yet(&self.store, &a, &page.changes)?;
                    for change in &page.changes {
                        match change {
                            s::Change::Placements { entry, .. } => {
                                d.labels += 1;
                                if let Some(c) = self.store.conversation_for(&a, entry)? {
                                    keys.insert(Key::new(&a, c));
                                }
                            }
                            s::Change::Entry(e) => {
                                d.added += 1;
                                fresh |= e.date_ms >= hold_after;
                                if stream == source_gmail::STREAM {
                                    keys.insert(Key::new(&a, &e.conversation));
                                } else {
                                    ids.push(e.key.clone());
                                }
                            }
                            s::Change::RemoveEntry(id) | s::Change::Flags { entry: id, .. } => {
                                if let Some(c) = self.store.conversation_for(&a, id)? {
                                    keys.insert(Key::new(&a, c));
                                }
                                if matches!(change, s::Change::RemoveEntry(_)) {
                                    d.removed += 1;
                                } else {
                                    d.flags += 1;
                                }
                            }
                            _ => (),
                        }
                    }
                    let commit = Instant::now();
                    let ended = matches!(page.end, s::PageEnd::Complete(_));
                    // Label history that says what is already so here (this account's own writes
                    // coming back) is no change.
                    let (_, moved) = self.store.ingest_page(&a, &stream, page)?;
                    for entry in moved {
                        d.labels += 1;
                        if let Some(c) = self.store.conversation_for(&a, &entry)? {
                            keys.insert(Key::new(&a, c));
                        }
                    }
                    // Round 12: a pass that ended: the provider's counts compared and forgotten.
                    if ended {
                        crate::log::ok_or_note("provider counts", self.settle_provider_counts(&a));
                    }

                    for id in ids {
                        if let Some(c) = self.store.conversation_for(&a, &id)? {
                            keys.insert(Key::new(&a, c));
                        }
                    }
                    let newly_open = self
                        .opened
                        .as_ref()
                        .filter(|k| d.added > 0 && keys.contains(*k))
                        .cloned();
                    // New mail, with OpenCode: its text is read ahead first (the app reads the
                    // newest conversations anyway), then the list waits at most 400 ms for the
                    // answer. One that comes later is kept and never moves a row on screen.
                    // Only where this Mac fetches the account (P4's roles): a follower reads none
                    // of its new mail, and its lead's verdicts arrive with the feed.
                    // New mail meets the person's rules first, OpenCode or not.
                    if d.added > 0 {
                        self.autopilot_turn();
                        crate::log::ok_or_note("sync expired signin sweep", self.sweep_expired_signin().map(|_| ()));
                        crate::log::ok_or_note("prepare arrivals", self.prepare_arrivals());
                        self.prefetch_images(false);
                    }
                    if fresh && self.fetches(&a) {
                        self.down.remove(&a);
                        self.warm(&a)?;
                        // The wait is for text on its way (the read-ahead just asked for it).
                        self.open_turn(self.reading_ahead(&a).then_some(opencode::ON_ARRIVAL), true).await;
                    }
                    // The screener holds a first-time sender's mail once it's filed (where this
                    // Mac fetches the account, as above).
                    if d.added > 0 && self.fetches(&a) {
                        self.screen_turn();
                        let mut arrived = BTreeSet::new();
                        for id in &new {
                            arrived.extend(self.store.conversation_for(&a, id)?.map(|c| Key::new(&a, c)));
                        }
                        self.aplos_enqueue_arrivals(&a, &arrived);
                    }
                    if d.added + d.removed + d.flags + d.labels > 0 {
                        // The conversations are named (the launch sync's too), so a reader's
                        // read-ahead keeps everything else; the whole account only when they
                        // can't be.
                        let whole = d.added > 0 && keys.is_empty();
                        self.changed(
                            vec![a.clone()],
                            keys.into_iter().collect(),
                            true,
                            true,
                            true,
                            whole,
                        )?;
                    }
                    let w = self.accounts.get_mut(&a).ok_or(Fault::Stale)?;
                    // The history followed to its end, after the walk.
                    if ended && stream == source_gmail::LIVE_STREAM {
                        w.front_due = false;
                        w.head_ms = submission::now();
                    }
                    let duration = commit.elapsed();
                    w.delta.last_commit = Some((commit, duration));
                    w.delta.max_commit_us = w.delta.max_commit_us.max(duration.as_micros() as u64);
                    w.delta.pages += usize::from(ends_page);
                    if !new.is_empty() {
                        w.tries.saved();
                    }
                    w.delta.added += d.added;
                    w.delta.removed += d.removed;
                    w.delta.flags += d.flags;
                    w.delta.labels += d.labels;
                    w.state = SyncState::Syncing {
                        pages: w.delta.pages,
                    };
                    self.notify_account(&a);
                    if let Some(k) = newly_open {
                        self.advance_open(&k)?;
                    }
                    if !fresh
                        && d.added + d.removed + d.flags + d.labels > 0
                        && (stream == source_gmail::STREAM || !self.google_clients.contains_key(&a))
                    {
                        self.down.remove(&a);
                        self.warm(&a)?;
                    }
                    Ok(())
                }
                .await;
                let _sent = ack.send(result);
            }
            Push::Counts { a, epoch, counts, ack } => {
                let _sent = ack.send(self.keep_counts(&a, epoch, counts));
            }
            Push::TriageSettle {
                epoch,
                provider,
                lane,
                reserved_tokens,
                pairs,
                result,
            } => self.aplos_triage_settle(epoch, provider, lane, reserved_tokens, pairs, result),
            Push::TriageAborted {
                epoch,
                provider,
                lane,
                reserved_tokens,
                pairs,
                reason,
            } => self.aplos_triage_aborted(epoch, provider, lane, reserved_tokens, pairs, reason),
            Push::ChatSettle {
                reserved_tokens,
                settlement,
            } => self.aplos_chat_settle(reserved_tokens, settlement),
        }
    }
    /// Once per Gmail account, after a round that caught up: which messages have files, by
    /// Gmail's own has:attachment (5 units for each 500), for mail synced before the headers
    /// that show it were read. Backfill priority; nothing is downloaded.
    fn scan_attachments(&mut self, a: &str) {
        // Only where the account is fetched: a copy has the lead's scan by the feed.
        if !self.fetches(a) || self.scanning.contains_key(a) || !self.store.attachment_scan_due(a).unwrap_or(false) {
            return;
        }
        let Ok(google::Remote::Google(c, api)) = self.remote(a) else { return };
        let account = a.to_owned();
        let job = self.jobs.spawn(async move {
            let result = caught("files", Lane::new(Priority::Backfill)
                .run(async {
                    let g = source_gmail::Gmail::new(api, c.id, Some(c.email), vec![]);
                    let (mut keys, mut page) = (vec![], None);
                    for _ in 0..400 {
                        let (k, next) = g.search_keys("has:attachment", page).await?;
                        keys.extend(k);
                        match next {
                            Some(n) => page = Some(n),
                            None => return Ok(keys),
                        }
                    }
                    Ok(keys)
                }))
            .await;
            Done::AttachScan { a: account, result }
        });
        self.scanning.insert(a.to_owned(), job);
    }
    /// Whether every healthy folder of `a` is caught up (ignoring non-Inbox folders that failed
    /// to sync), so linked Macs, Sent confirmation, auto-triage, arrivals and count checks keep
    /// running while `delta.complete` stays false.
    fn caught_up_except_failed_folders(&self, a: &str, complete: bool) -> bool {
        complete
            || (!self.google_clients.contains_key(a)
                && !self.mesh_rests()
                && !self.meta.paused.read().unwrap_or_else(|p| p.into_inner()).contains(a)
                && self.accounts.get(a).is_none_or(|w| w.limit.is_none())
                && self.meta.folders(&self.store, a).is_ok_and(|(n, _, done)| done >= n))
    }
    fn sync_end(&mut self, a: &str, r: Result<bool>) {
        self.snoozes_settle();
        // Asked before the difference goes: from here on both are a server that can't be reached.
        let nobody = r.as_ref().is_err_and(|f| self.nobody_answered(a, f));
        let let_in = self.was_let_in(a);
        let r = r.map_err(reconnect::plainly);
        if r.is_ok() && self.peers.is_some() {
            self.provider_answered(a);
        }
        let caught_up = r.as_ref().is_ok_and(|complete| self.caught_up_except_failed_folders(a, *complete));
        if caught_up {
            self.scan_attachments(a);
            if self.fetches(a) {
                self.read_earlier_invitations(a);
            }
            self.sure_round(a);
            if self.peers.is_some() {
                self.read_to_its_end(a);
            }
            self.aplos_auto_catchup();
        }
        if r.as_ref()
            .is_err_and(|f| f.unavailable() || *f == Fault::AuthRequired || matches!(f, Fault::Provider(p) if p.needs_person()))
        {
            self.pause_warm(a);
        }
        let r = if r.is_ok() && self.google_clients.contains_key(a) {
            self.google_config(a).and_then(|c| {
                if c.is_some_and(|c| c.needs_auth) {
                    Err(Fault::AuthRequired)
                } else {
                    r
                }
            })
        } else {
            r
        };
        let (r, named) = self.weigh_refusal(a, r);
        let proving = self.proving(a);
        let doubt = self.doubt(a);
        let r = r.and_then(|complete| {
            self.store
                .record_sync_time(a, jiff::Timestamp::now().as_millisecond())?;
            Ok(complete)
        });
        // (Pressed without a network: why the password was refused stays known.)
        let still_refused = proving && matches!(&r, Err(f) if f.unavailable());
        if !still_refused { crate::log::ok_or_note("record sync outcome", self.store.note_sync_outcome(a, r.as_ref().err().map(|f| match named {
            Some(reason) => format!("{f} (reason={reason})"),
            None => f.to_string(),
        }).as_deref())); }
        let watched = self.watched(a);
        let Some(w) = self.accounts.get_mut(a) else {
            return;
        };
        w.job = None;
        match r {
            Ok(complete) => {
                if caught_up {
                    crate::log::ok_or_note("store: arrivals_from failed", self.store.arrivals_from(a, submission::now()));
                }
                w.delta.complete = complete;
                w.fresh_ms = submission::now();
                w.checked = Some(Instant::now());
                w.news = false;
                w.attempt = 0;
                w.tries.heard();
                w.fail_since = None;
                w.sign_in_reason = None;
                w.refusals = 0;
                w.refused_at = None;
                signin::open(&self.dir, a);
                w.due = Instant::now() + live::interval(self.poll, self.foreground || watched, self.idlers.contains_key(a), self.google_clients.contains_key(a));
                // The password was taken again: what waited for that goes now.
                if std::mem::take(&mut w.held_back) {
                    w.due = Instant::now();
                }
                w.state = SyncState::Idle;
            }
            // The person's own client refused (its secret changed, it was deleted or disabled):
            // sign-in needed, saying why (Trouble.reason), the client named on the account.
            Err(f) if matches!(f, Fault::AuthRequired) || google_clients::client_trouble(&f).is_some() => {
                // A refusal now, else the one kept from before (at launch: AuthRequired alone).
                // Round 12: else why Google refused the refresh ("grantEnded": expired or
                // revoked), which used to read only as "needs to be signed in again".
                let refused = self.google_clients.get(a).and_then(|c| c.api.refusal());
                w.sign_in_reason = google_clients::client_trouble(&f).or(named).or(refused).or_else(|| self.store.google_accounts().ok().and_then(|v| v.into_iter().find(|c| c.id == *a)).and_then(|c| c.sign_in_reason));
                w.fail_since.get_or_insert(submission::now());
                w.state = SyncState::SignInNeeded;
                let saved = if self.google_clients.contains_key(a) {
                    self.store.require_google_signin(a, w.sign_in_reason)
                } else {
                    self.store.set_imap_signin_needed(a, true)
                };
                if saved.is_err() {
                    w.state = SyncState::Retry {
                        cause: Fault::Storage,
                        delay: self.poll,
                    };
                    w.due = Instant::now() + self.poll;
                }
            }
            Err(f) => {
                w.front_due = true;
                // Time spent unable to download isn't its pace.
                read::forget_pace(&self.meta, a);
                // A connection lost after this round saved new mail (a long first download over
                // a link that drops): the next try comes within 5 s and the backoff starts over.
                let progressed = w.tries.has_saved();
                if progressed {
                    w.attempt = 0;
                }
                let failed = reconnect::Failed {
                    first: w.attempt == 0,
                    nobody,
                    let_in,
                    saved: progressed,
                    pressed: w.request.is_some().then_some(w.due),
                    front: self.foreground || watched,
                    poll: self.poll,
                    chance: reconnect::chance(a),
                };
                let delay = w.tries.failed(&failed, Instant::now());
                if !failed.in_vain() {
                    w.attempt = w.attempt.saturating_add(1);
                }
                w.fail_since.get_or_insert(submission::now());
                // A send waiting: at most 30 s between tries for as long as it waits (a long outage
                // too: it goes within 30 s of the server's return, not on the sync backoff).
                // (Not a refused password: a server may lock an account that is tried too often.)
                let sending = self.store.next_hold(a).ok().flatten().is_some() && f.code() != signin::UNSURE;
                let delay = if sending { delay.min(Duration::from_secs(30)) } else { delay };
                let delay = if f.code() == signin::UNSURE { doubt } else { delay };
                let delay = if let Some(secs) = f.retry_after() {
                    let inventory_wait = w.cooldown.lock().unwrap_or_else(|p| p.into_inner()).recovering();
                    let seconds = if inventory_wait { secs } else { secs.saturating_add(1) };
                    if self.google_clients.contains_key(a) {
                        let saved = self
                            .store
                            .google_cooldown(a, google::now_s().saturating_add(seconds));
                        if saved.is_err() {
                            w.state = SyncState::Retry {
                                cause: Fault::Storage,
                                delay: self.poll,
                            };
                            w.due = Instant::now() + self.poll;
                            let request = w.request.take();
                            self.notify_account(a);
                            if let Some(id) = request {
                                self.reply(id, Err(Fault::Storage));
                            }
                            return;
                        }
                    }
                    if inventory_wait { Duration::from_secs(seconds) } else { delay.max(Duration::from_secs(seconds)) }
                } else {
                    delay
                };
                w.due = Instant::now() + delay;
                // Offline while a refused password is tried again: it is still the password.
                if !proving {
                    w.state = SyncState::Retry { cause: f, delay };
                }
            }
        }
        let retry_folders = std::mem::take(&mut w.retry_folders);
        let req = w.request.take();
        let delta = w.delta.clone();
        let rerun = r.as_ref().is_ok_and(|complete| !*complete)
            && retry_folders
            && self.meta.has_ready_folder_waits(a, Instant::now());
        if rerun {
            if let Err(f) = self.start_sync(a, req, None) {
                if let Some(w) = self.accounts.get_mut(a) {
                    w.due = Instant::now();
                }
                self.notify_account(a);
                if let Some(id) = req {
                    self.reply(id, Err(f));
                }
            }
            return;
        }
        self.notify_account(a);
        // An IMAP account's previews come on any path but none (warm); its bodies on an unmetered one.
        if r.is_ok() && !self.google_clients.contains_key(a) && self.path != NetworkPath::Offline
        {
            crate::log::ok_or_note("warm failed", self.warm(a));
        }
        if r.is_ok() {
            let restored = self.down.remove(a);
            let needs = scheduling::unmetered(self.path)
                && self
                    .meta
                    .warm
                    .read()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(a)
                    .is_some_and(|s| !s.active && !s.capped && s.ready < s.targets);
            if restored || needs {
                crate::log::ok_or_note("warm failed", self.warm(a));
            }
            crate::api::DISK_FULL.store(false, std::sync::atomic::Ordering::Relaxed);
            crate::log::ok_or_note("start_idle failed", self.start_idle(a));
            if self.peers.is_none() || self.fetches(a) && !self.mesh_rests() {
                crate::log::ok_or_note("repair failed", self.repair(a));
            }
            if self.peers.is_none() || self.fetches(a) {
                crate::log::ok_or_note("clean_drafts failed", self.clean_drafts(a));
            }
        }
        if let Some(id) = req {
            self.reply(id, r.map(|_| Answer::Synced(delta)));
        }
    }
    fn hydrate(&mut self, id: u64, key: Key, msg: String) -> Result<()> {
        self.queue_body(id, key, msg, false, 16 * 1024 * 1024)
    }
    fn queue_body(&mut self, id: u64, key: Key, msg: String, spec: bool, cap: usize) -> Result<()> {
        if self.peers.is_some() && !self.fetches(&key.account) && self.read_through_lead(id, &key, &msg, spec)? {
            return Ok(());
        }
        // What the person reads, in a Gmail conversation with many bodies still to come: one
        // call for them all (round 9).
        if !spec && self.thread_body(id, &key, &msg)? {
            return Ok(());
        }
        self.queue_single_body(id, key, msg, spec, cap, None)
    }
    fn queue_single_body(&mut self, id: u64, key: Key, msg: String, spec: bool, cap: usize, arrival: Option<i64>) -> Result<()> {
        let k = (key.clone(), msg.clone());
        if !spec {
            self.cancel_snippet(&key.account);
        }
        if let Some(job) = self.hydrating.get_mut(&k) {
            if !spec {
                if id != 0 {
                    job.wait.push(id);
                }
                job.spec = false;
                job.arrival = job.arrival.or(arrival);
                if let Some(c) = self.google_clients.get(&key.account) {
                    c.api.promote(&job.lane);
                }
            }
            return Ok(());
        }
        let mut parts = self.store.missing_parts(&key.account, &key.id, &msg)?;
        let legacy = !spec
            && self.accounts.contains_key(&key.account)
            && self.store.legacy_html(&key.account, &msg)?;
        if parts.is_empty() && !legacy {
            self.reply(id, Ok(Answer::Hydrated));
            return Ok(());
        }
        if parts.is_empty() {
            parts.push("gmail-complex".into());
        }
        let candidates = if self
            .store
            .imap_accounts()?
            .iter()
            .any(|c| c.name == key.account)
        {
            self.store.inline_candidates(&key.account, &msg)?
        } else {
            vec![]
        };
        let epoch = self.accounts.get(&key.account).map_or(0, |w| w.epoch);
        let remote = if epoch > 0 {
            Some(self.remote(&key.account)?)
        } else {
            if !self.accounts.is_empty() {
                return Err(Fault::Stale);
            }
            None
        };
        let demo = self.store.demo()?;
        let dir = self.dir.clone();
        if self.path == NetworkPath::Offline && epoch != 0 {
            return Err(Fault::Offline);
        }
        let lane = Lane::new(if spec {
            Priority::Prefetch
        } else {
            Priority::Interactive
        });
        let ticket = lane.clone();
        let estimate = if !spec {
            self.store.message_size(&key.account, &msg)?
        } else {
            None
        };
        let hint = parts[0].clone();
        self.epoch += 1;
        let serial = self.epoch;
        self.meta
            .body
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(k.clone(), ContentState::Loading);
        self.changed(
            vec![key.account.clone()],
            vec![key.clone()],
            false,
            false,
            true,
            false,
        )?;
        let handle = self.jobs.spawn(async move {
            let result = caught("mail", lane
                .run(async {
                    let mut candidates = candidates;
                    let mut metadata = None;
                    let source: Box<dyn Source> = if let Some(remote) = remote {
                        if let google::Remote::Google(c, api) = remote {
                            let res = source_gmail::Gmail::new(api, c.id, Some(c.email), vec![])
                                .materialize_sized(&msg, &parts[0], cap, estimate, !spec)
                                .await;
                            return match res {
                                Err(s::SourceError::Limit) if spec => Ok(Bodies::PrefetchLimit),
                                other => Ok(Bodies::Manifest(other?)),
                            };
                        }
                        if legacy && let google::Remote::Imap(c, fixture) = remote {
                            let imap = connect(c, dir.clone(), fixture, vec![], false).await?;
                            let inventory = imap.part_inventory(&msg).await?;
                            parts = inventory
                                .iter()
                                .filter(|p| p.downloadable && p.filename.is_none())
                                .map(|p| p.key.clone())
                                .collect();
                            candidates = inventory
                                .iter()
                                .filter_map(|p| Some((p.key.clone(), p.cid.clone()?, p.bytes)))
                                .collect();
                            metadata = Some(inventory);
                            Box::new(imap)
                        } else {
                            remote.open_source(&dir, false).await?.0
                        }
                    } else {
                        Box::new(source_synthetic::account(demo.seed, demo.epoch_ms, demo.offset_s, demo.scale, &key.account).ok_or(Fault::Invalid)?)
                    };
                    let mut out = vec![];
                    let mut cut = vec![];
                    let mut budget = cap.min(16 * 1024 * 1024);
                    let mut refs = BTreeSet::new();
                    for p in parts {
                        let mut sink = PartBytes::default();
                        let receipt = source
                            .hydrate(
                                s::PartRequest {
                                    entry: msg.clone(),
                                    part: p.clone(),
                                    max_bytes: budget.min(TEXT_WHOLE),
                                },
                                &mut sink,
                            )
                            .await?;
                        if receipt.truncated {
                            // Cut by a download ahead's small budget, not by the limit: left for
                            // when it's opened, which reads it whole. Kept, its start would stand
                            // for all of it from then on.
                            if cap < TEXT_WHOLE {
                                return Ok(Bodies::PrefetchLimit);
                            }
                            cut.push(p.clone());
                        }
                        let text = receipt.readable_text.unwrap_or_default();
                        let size = sink.0.len() + text.len();
                        if size > budget || receipt.bytes != sink.0.len() {
                            return Err(Fault::Invalid);
                        }
                        budget -= size;
                        if p.split(':').nth(1) == Some("text/html") {
                            refs.extend(inbox_mail::html_body::references(
                                &inbox_mail::html_body::decode(&sink.0, p.split(':').nth(3)),
                            ));
                        }
                        out.push((p, sink.0, Some(text)));
                    }
                    let mut counts = BTreeMap::new();
                    for (_, cid, _) in &candidates {
                        *counts.entry(cid.clone()).or_insert(0) += 1;
                    }
                    for (p, cid, size) in candidates
                        .into_iter()
                        .filter(|(_, c, _)| refs.contains(c) && counts.get(c) == Some(&1))
                        .take(32)
                    {
                        let max = budget.min(8 * 1024 * 1024);
                        if size > max as u64 {
                            continue;
                        }
                        let mut sink = PartBytes::default();
                        let rec = match source
                            .hydrate(
                                s::PartRequest {
                                    entry: msg.clone(),
                                    part: p.clone(),
                                    max_bytes: max,
                                },
                                &mut sink,
                            )
                            .await
                        {
                            Err(s::SourceError::Limit) => continue,
                            other => other?,
                        };
                        if rec.bytes != sink.0.len()
                            || rec.bytes > max
                            || rec.readable_text.is_some()
                        {
                            return Err(Fault::Invalid);
                        }
                        budget -= rec.bytes;
                        out.push((p, sink.0, None));
                        let _ = cid;
                    }
                    Ok(Bodies::Parts(metadata, out, cut))
                }))
            .await;
            Done::Body {
                id: serial,
                key,
                msg,
                epoch,
                result,
            }
        });
        self.hydrating.insert(
            k,
            BodyWatch {
                arrival,
                cap,
                serial,
                wait: if id == 0 { vec![] } else { vec![id] },
                lane: ticket,
                spec,
                hint,
                abort: handle,
            },
        );
        Ok(())
    }
    /// THREAD_MIN or more of a Gmail conversation's messages without their text: one
    /// threads.get for them all, on the interactive lane; Hydrates for that conversation wait
    /// on it. False: not this way (IMAP, the demo, few missing, offline).
    fn thread_body(&mut self, id: u64, key: &Key, msg: &str) -> Result<bool> {
        const THREAD_MIN: usize = 3;
        if let Some(w) = self.thread_bodies.get_mut(key) {
            if id != 0 {
                w.push((id, msg.to_owned()));
            }
            return Ok(true);
        }
        if self.path == NetworkPath::Offline || self.thread_skip.contains(key) || self.google_config(&key.account)?.is_none() || self.hydrating.contains_key(&(key.clone(), msg.to_owned())) {
            return Ok(false);
        }
        if self.store.missing_in_conversation(&key.account, &key.id)? < THREAD_MIN {
            return Ok(false);
        }
        let google::Remote::Google(c, api) = self.remote(&key.account)? else { return Ok(false) };
        let epoch = self.accounts.get(&key.account).map_or(0, |w| w.epoch);
        let k2 = key.clone();
        self.jobs.spawn(async move {
            let result = caught("mail", async {
                Lane::new(Priority::Interactive)
                .run(source_gmail::Gmail::new(api, c.id, Some(c.email), vec![]).materialize_thread(&k2.id, 16 * 1024 * 1024))
                .await
                .map_err(Fault::from)
            })
            .await;
            Done::ThreadBodies { key: k2, epoch, result }
        });
        self.thread_bodies.insert(key.clone(), if id == 0 { vec![] } else { vec![(id, msg.to_owned())] });
        self.meta.body.write().unwrap_or_else(|p| p.into_inner()).insert((key.clone(), msg.to_owned()), ContentState::Loading);
        crate::log::ok_or_note("change not announced", self.changed(vec![key.account.clone()], vec![key.clone()], false, false, true, false));
        Ok(true)
    }
    fn finish_thread_body(&mut self, key: Key, epoch: u64, result: Result<ThreadParts>) {
        let waiting = self.thread_bodies.remove(&key).unwrap_or_default();
        let valid = self.accounts.get(&key.account).is_some_and(|w| w.epoch == epoch);
        let mut here = BTreeSet::new();
        let mut evicted = Vec::new();
        if valid && let Ok(list) = result {
            let keep = self
                .opened
                .as_ref()
                .or(Some(&key))
                .map(|k| (k.account.as_str(), k.id.as_str()));
            for (entry, r) in list {
                if let Ok(parts) = r
                    && let Some(gone) = crate::log::ok_or_note(
                        "store: google_manifest failed",
                        self.store.google_manifest(&key.account, &entry, parts, None, keep),
                    )
                {
                    evicted.extend(gone);
                    here.insert(entry);
                }
            }
        } else if let Err(f) = result {
            crate::log::note("thread bodies: one by one instead", f);
        }
        {
            let mut states = self.meta.body.write().unwrap_or_else(|p| p.into_inner());
            for (_, m) in &waiting {
                states.remove(&(key.clone(), m.clone()));
            }
        }
        for m in &here {
            self.aplos_body_stored(&key, m);
        }
        crate::log::ok_or_note("change not announced", self.changed(vec![key.account.clone()], vec![key.clone()], false, true, true, false));
        if !evicted.is_empty() {
            let ev_accounts: Vec<String> = evicted.iter().map(|(a, _)| a.clone()).collect::<BTreeSet<_>>().into_iter().collect();
            let ev_keys: Vec<Key> = evicted.into_iter().collect::<BTreeSet<_>>().into_iter().map(|(a, c)| Key::new(a, c)).collect();
            crate::log::ok_or_note("eviction notice failed", self.changed(ev_accounts, ev_keys, false, false, true, false));
        }
        if waiting.iter().any(|(_, m)| !here.contains(m)) {
            self.thread_skip.insert(key.clone());
        }
        for (id, m) in waiting {
            if here.contains(&m) {
                self.reply(id, Ok(Answer::Hydrated));
            } else if let Err(f) = self.queue_body(id, key.clone(), m, false, 16 * 1024 * 1024) {
                // The message alone (its own reason, or the thread call failed).
                self.reply(id, Err(f));
            }
        }
        if valid && self.opened.as_ref() == Some(&key) {
            crate::log::ok_or_note("advance_open failed", self.advance_open(&key));
        }
    }
    async fn finish(&mut self, done: Done) {
        match done {
            Done::Mesh(came) => self.came(came),
            Done::ThreadBodies { key, epoch, result } => self.finish_thread_body(key, epoch, result),
            Done::AdoptionProved { a, file, client, result } => self.finish_adoption(a, file, client, result),
            Done::OldGrantRevoked { id, a, result } => self.finish_revoke(id, a, result),
            Done::AdoptPrompted { id, a, result } => self.finish_adopt_prompted(id, a, result),
            Done::FinishedCheck { request, result } => self.reply(request, result),
            // Read for an account that is another server's to fetch by now: theirs to read.
            Done::Reread { a, entries, result } => {
                let result = if self.fetches(&a) { result } else { Err(Fault::Stale) };
                self.finish_reread(a, entries, result)
            }
            Done::Microsoft { id, input, key, result } => self.finish_ms(id, input, key, result),
            Done::Invitations { id, key, message, answer, result } => self.finish_invitations(id, key, &message, answer, result),
            Done::ServerSearch { id, results, not_searched } => self.finish_server_search(id, results, not_searched),
            Done::StepCounts { request, a, epoch, result } => {
                let r = result.and_then(|counts| self.finish_step(&a, epoch, counts));
                match request {
                    Some(id) => self.reply(id, r.map(Answer::StepChecked)),
                    None => {
                        crate::log::ok_or_note("step check", r);
                    }
                }
            }
            Done::ProviderFacts { id, lines } => self.reply(id, Ok(Answer::ProviderFacts(lines))),
            Done::LookedUp { id, a, result } => {
                let r = result.and_then(|c| {
                    let n = c.iter().filter(|x| matches!(x, inbox_source::Change::Entry(_))).count();
                    self.store.ingest_target(&a, c)?;
                    self.changed(vec![a.clone()], vec![], true, true, true, false)?;
                    Ok(Answer::Count(n))
                });
                self.reply(id, r)
            }
            Done::IdentitiesRead { id, a, epoch, result } => {
                let r = result.and_then(|aliases| {
                    if self.accounts.get(&a).is_none_or(|w| w.epoch != epoch) {
                        return Err(Fault::Stale);
                    }
                    self.store.save_aliases(&a, &aliases, submission::now())?;
                    self.changed(vec![a.clone()], vec![], true, false, false, false)?;
                    Ok(Answer::Count(aliases.len()))
                });
                self.reply(id, r)
            }
            Done::OpenCodeConnected { id, generation, typed, here, result } => self.open_connected(id, generation, typed, here, result),
            Done::RepliesSuggested { id, reserved, model, usage, answer } => self.replies_suggested(id, reserved, &model, usage, answer),
            Done::OpenCodeRead { generation, asked, results } => self.open_read(generation, asked, results),
            Done::OpenCodeLooked { id, here } => self.open_looked(id, here),
            Done::OllamaLooked { id, port, here } => self.aplos_ollama_looked(id, port, here),
            Done::Asked { id, asked, reply } => self.finish_asked(id, asked, reply),
            Done::Interpreted { id, answer, reserved, model, usage } => {
                self.settle_by_itself(reserved, &model, usage);
                self.reply(id, Ok(Answer::Know(answer)));
            }
            Done::ImapSnoozeFolder { a, epoch, result } => {
                let r = result.and_then(|(catalog, folders)| {
                    if self.accounts.get(&a).is_none_or(|w| w.epoch != epoch) || !self.store.policy_enabled(&a)? {
                        return Err(Fault::Stale);
                    }
                    if let Some(d) = catalog {
                        self.store.register(&d)?;
                    }
                    self.store.refresh_write_folders(&a, &folders)?;
                    self.changed(vec![a.clone()], vec![], true, true, false, true)?;
                    Ok(Answer::Configured)
                });
                self.snooze_label_made(&a, &r);
            }
            Done::Label { id, a, job, result } => self.finish_label(id, a, job, result),
            Done::Batch { a, epoch, result } => self.finish_batch(a, epoch, result),
            Done::LaunchChecked => {}
            Done::Scrubbed { ok } => self.finish_scrub(ok),
            Done::Resort(r) => self.resort_addresses(r),
            Done::Heads { id, a, heads } => {
                let found = self.store.suggested_from(&a, &heads).map(Answer::SuggestedAddresses).map_err(Into::into);
                self.reply(id, found);
            }
            Done::ImapBatch { a, epoch, result } => self.finish_imap_batch(a, epoch, result),
            Done::AuthFill { a, result } => {
                let result = if self.fetches(&a) { result } else { Err(Fault::Stale) };
                self.finish_auth_fill(a, result)
            }
            Done::Sure { a, after, result } => self.finish_sure(&a, after, result),
            Done::DraftSaved { id, a, rev, result } => self.finish_draft_save(id, a, rev, result),
            Done::ClientChecked { id, add, candidate, host, result } => self.finish_client(id, add, candidate, host, result),
            Done::AttachScan { a, result } => {
                self.scanning.remove(&a);
                // Kept whatever this server does now: it was asked for, and isn't asked again.
                if let Ok(keys) = result
                    && self.store.save_server_attachments(&a, &keys, submission::now()).is_ok()
                {
                    crate::log::ok_or_note("change not announced", self.changed(vec![a], vec![], false, false, true, false));
                }
            }
            Done::Attached { id, draft, result } => self.finish_attached(id, draft, result),
            Done::PartAttached { draft, att, result } => self.finish_part(draft, att, result),
            Done::Continued { id, account, entry, result } => {
                let r = result.and_then(|_| self.continue_draft(&account, &entry).map(Answer::Draft));
                self.reply(id, r)
            }
            Done::CheckIdentities {
                id,
                from,
                to,
                reply,
                account,
                epoch,
                result,
            } => {
                let r = result.and_then(|aliases| {
                    if self.accounts.get(&account).is_none_or(|w| w.epoch != epoch) {
                        return Err(Fault::Stale);
                    }
                    self.store
                        .save_aliases(&account, &aliases, submission::now())?;
                    Ok(Answer::Submission(
                        self.begin_send_check(&from, &to, reply)?,
                    ))
                });
                self.reply(id, r)
            }
            Done::CheckMail {
                id,
                op,
                a,
                b,
                epochs,
                result,
            } => {
                let r = result
                    .and_then(|(sent, inbox, mid)| self.finish_check(op, &a, &b, epochs, sent, inbox, &mid));
                self.reply(id, r)
            }
            Done::SmtpSetUp { a, epoch, result } => self.smtp_set_up(a, epoch, result),
            Done::SmtpTest {
                id,
                a,
                epoch,
                expected,
                settings,
                password,
                result,
            } => {
                let r = result.and_then(|size| {
                    self.save_smtp(&a, epoch, expected, settings, password)?;
                    // The server's SIZE, for Account.send_limit and the check before Send.
                    self.store.set_smtp_size(&a, size, submission::now())?;
                    Ok(())
                });
                self.reply(id, r.map(|()| Answer::Configured));
            }
            Done::Delivery {
                a,
                epoch,
                op,
                single,
                retry,
                result,
            } => self.finish_delivery(&a, epoch, op, single, retry, result),
            Done::Origin {
                from,
                id,
                a,
                epoch,
                entry,
                mode,
                result,
            } => {
                let r = result.and_then(|h| {
                    if self.accounts.get(&a).is_none_or(|w| w.epoch != epoch) {
                        return Err(Fault::Stale);
                    }
                    self.store.remember_headers(&a, &entry, &h)?;
                    Ok(Answer::Draft(self.begin_draft(
                        &a,
                        mode,
                        Some(&entry),
                        from.as_deref(),
                    )?))
                });
                self.reply(id, r)
            }
            Done::Policy {
                id,
                a,
                epoch,
                archive,
                trash,
                result,
            } => {
                let r = (|| {
                    if !self.accounts.get(&a).is_some_and(|w| w.epoch == epoch) {
                        return Err(Fault::Stale);
                    }
                    self.store.set_write_folders(
                        &a,
                        archive.as_deref(),
                        trash.as_deref(),
                        &result?,
                    )?;
                    if let Some(w) = self.accounts.get_mut(&a) {
                        w.rights_checked = Some(Instant::now());
                    }
                    self.changed(vec![a], vec![], true, true, false, true)?;
                    Ok(Answer::Configured)
                })();
                self.reply(id, r);
            }
            Done::Write { job, epoch, result } => self.finish_mail(job, epoch, result),
            Done::Snippet { a, serial, result } => self.finish_snippet(a, serial, result),
            Done::Google {
                id,
                input,
                add,
                modify,
                result,
            } => {
                let Some(flow) = self.flows.remove(&id) else {
                    return;
                };
                let (config, account) = (input.oauth_config.to_string_lossy().into_owned(), input.name.clone());
                let r = result.and_then(|(d, aliases, token, granted)| {
                    if self.google_config(&input.name)?.map(|c| c.credential) != flow.previous {
                        return Err(Fault::Stale);
                    }
                    // Signed in as someone else than typed: say so before the account is kept.
                    let signed = d.identity.endpoint.clone().unwrap_or_default();
                    // Round 12: signing an account in again came back as another Google account:
                    // said with both addresses, nothing kept (no Keep: the account stays its own
                    // mailbox); the person signs in again choosing the account's address.
                    if let Some(mine) = self.google_config(&input.name)?.map(|c| c.email).filter(|m| !m.is_empty())
                        && flow.previous.is_some()
                        && !google::same_google_address(&mine, &signed)
                    {
                        return Ok(Answer::SignedInAs { request: id, address: signed, asked: mine });
                    }
                    if add && let Some(asked) = flow.asked.clone().filter(|h| !google::same_google_address(h, &signed)) {
                        google::hold(id, input, d, aliases, token, modify && granted, modify && !granted);
                        return Ok(Answer::SignedInAs { request: id, address: signed, asked });
                    }
                    if add {
                        self.save_google(input, d, &aliases, &token, modify && granted)?;
                        // Added with a configuration file: given its named client at once.
                        self.adopt_file_clients();
                    }
                    // Change unticked on Google's page: added, reading only (a fact on the
                    // account: write_rights.upgrade; AuthorizeGoogleModify asks again).
                    Ok(if modify && !granted { Answer::ConnectedReadOnly } else { Answer::Connected })
                });
                if add {
                    self.note_sign_in("google", &r);
                }
                self.learn_client(&config, &account, &r);
                self.reply(id, r);
            }
            Done::Probe {
                id,
                a,
                epoch,
                result,
            } => {
                let r = if self.accounts.get(&a).is_some_and(|w| w.epoch == epoch) {
                    result
                } else {
                    Err(Fault::Stale)
                };
                if let Err(f) = &r
                    && let Err(e) = self.grant_error(&a, *f)
                {
                    self.reply(id, Err(e));
                    return;
                }
                self.reply(id, r);
            }
            Done::Head { a, epoch, result } => {
                // One between two changes gives the job back before its mail is taken in, and the
                // next change follows at once.
                let between = self.accounts.get_mut(&a).is_some_and(|w| {
                    let its = w.between.take().is_some_and(|run| run == w.run && w.writing);
                    if its {
                        w.writing = false;
                        w.job = None;
                    }
                    its
                });
                self.finish_head(a.clone(), epoch, result).await;
                // (What it brought may have begun a change of its own: that one is next then.)
                if between && self.accounts.get(&a).is_some_and(|w| w.job.is_none()) {
                    match self.start_sync(&a, None, None) {
                        Ok(()) => {}
                        // Others are at work just now: as soon as one of them is done.
                        Err(Fault::Full) => {
                            if let Some(w) = self.accounts.get_mut(&a) {
                                w.due = Instant::now();
                            }
                        }
                        Err(f) => self.sync_end(&a, Err(f)),
                    }
                }
            }
            Done::Repair { a, serial, result } => self.finish_repair(a, serial, result),
            Done::DraftCleanup { a, id, result } => self.finish_draft_cleanup(a, id, result),
            Done::Idle { a, result } => self.finish_idle(a, result),
            Done::Unsubscribed { id, result, a, message } => {
                if matches!(&result, Ok(code) if (200..300).contains(code)) {
                    crate::log::ok_or_note("store: unsubscribed failed", self.store.unsubscribed(&a, &message, "oneClick", submission::now()));
                }
                self.reply(
                id,
                result.and_then(|code| {
                    if (200..300).contains(&code) {
                        Ok(Answer::Configured)
                    } else {
                        Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Refused, "unsubscribeRefused")))
                    }
                }),
            );
            }
            Done::Attachment { id, job, result } => self.finish_attachment(id, job, result),
            Done::Sync { a, epoch, result, let_in } => {
                if self.accounts.get(&a).is_some_and(|w| w.run == epoch) {
                    if let Some(w) = self.accounts.get_mut(&a).filter(|_| let_in) {
                        w.tries.let_in();
                    }
                    let paused = matches!(result, Ok(false)) && (self.mesh_rests() || self.meta.paused.read().unwrap_or_else(|p| p.into_inner()).contains(&a));
                    let caught_up = result.as_ref().is_ok_and(|c| self.caught_up_except_failed_folders(&a, *c));
                    self.sync_end(&a, result);
                    // A folder the server won't open any more, or opens again: the places say so.
                    let refused = self.meta.refused_in(&a);
                    if let Some(w) = self.accounts.get_mut(&a)
                        && w.refused != refused
                    {
                        w.refused = refused;
                        crate::log::ok_or_note("refused folders", self.changed(vec![a.clone()], vec![], true, false, false, false));
                    }
                    // Round 13: once caught up, the account against the provider's own counts,
                    // at most every six hours.
                    if caught_up {
                        crate::log::ok_or_note("step check", self.check_step_due(&a));
                    }
                    // Backfill waits for the network; new Gmail mail still comes, by history.
                    if paused && self.google_config(&a).ok().flatten().is_some() {
                        crate::log::ok_or_note("check_head failed", self.check_head(&a, None));
                    }
                }
            }
            Done::Dial {
                id,
                mode,
                public,
                input,
                result,
            } => {
                self.adding.remove(&id);
                let r = result.and_then(|(d, c, smtp, heads)| match mode {
                    DialMode::Add => {
                        let a = d.account.clone();
                        self.save(input, d, c, public)?;
                        self.smtp_with_add(&a, public, smtp)?;
                        self.keep_heads(&a, heads);
                        Ok(Answer::Connected)
                    }
                    DialMode::Test => Ok(Answer::Connected),
                    DialMode::Prepare => {
                        self.prepared.retain(|_, p| p.expires > Instant::now());
                        if self.prepared.len() >= 4 {
                            return Err(Fault::Full);
                        }
                        let ticket = TestedImap(uuid::Uuid::new_v4());
                        self.prepared.insert(
                            ticket,
                            Prepared {
                                public,
                                input,
                                discovery: d,
                                caps: c,
                                smtp,
                                heads,
                                expires: Instant::now() + Duration::from_secs(120),
                            },
                        );
                        Ok(Answer::Prepared(ticket))
                    }
                });
                if matches!(mode, DialMode::Add) {
                    self.note_sign_in("imap", &r);
                }
                self.reply(id, r);
            }
            Done::Password {
                id,
                a,
                epoch,
                password,
                own,
                result,
            } => {
                let r = result.and_then(|(refused, still)| {
                    if !self.accounts.get(&a).is_some_and(|w| w.epoch == epoch) {
                        return Err(Fault::Stale);
                    }
                    let c = self.config(&a)?;
                    if own.is_some() && self.store.smtp(&a)? != own {
                        return Err(Fault::Stale);
                    }
                    let (key, host, file) = own.as_ref().and_then(|s| Some((s.credential.as_ref()?, &s.host, self.fixture))).unwrap_or((&c.credential, &c.host, c.file));
                    secrets::open(&self.dir, key, host, self.fixture, file)
                        .and_then(|v| v.replace(&password))
                        .map_err(|_| Fault::Credentials)?;
                    // (Reading goes on as it was.)
                    if own.is_some() {
                        if let Some(w) = self.accounts.get_mut(&a) {
                            w.sending_refused = false;
                        }
                        self.notify_account(&a);
                        self.changed(vec![a.clone()], vec![], true, false, false, false)?;
                        return Ok(Answer::Configured);
                    }
                    // An outgoing server that turned its own password down still does.
                    let still = still || self.accounts.get(&a).is_some_and(|w| w.sending_refused) && self.store.smtp(&a)?.is_some_and(|s| s.credential.is_some());
                    // An email on its way out is cut off with the account's job: one of which nothing
                    // has left waits again.
                    if let Some(w) = self.accounts.get_mut(&a)
                        && let Some(h) = w.job.take()
                    {
                        h.abort();
                        w.run = 0;
                        w.writing = false;
                    }
                    self.withdraw_sends(Some(&a));
                    self.store.interrupt_writes(&a)?;
                    self.store.set_imap_signin_needed(&a, false)?;
                    // Its outgoing server signs in with this same password and stays, as what waits to be
                    // sent does. (Not one that was saved while this one was asked.)
                    let gone = refused.is_some() && self.store.smtp(&a)? == refused;
                    if gone {
                        self.store.reset_linked_submission(&a)?;
                    }
                    self.send_setup.afresh(&a);
                    if let Some(w) = self.accounts.remove(&a) {
                        if let Some(h) = w.job {
                            h.abort();
                        }
                        if let Some(i) = w.request {
                            self.reply(i, Err(Fault::Stale));
                        }
                    }
                    self.cancel_account_reads(&a);
                    // (A look still out with the old password says nothing of this one.)
                    self.mesh.reach.remove(&a);
                    self.track(a.clone());
                    if let Some(w) = self.accounts.get_mut(&a) {
                        w.sending_refused = still;
                    }
                    self.notify_account(&a);
                    if gone {
                        self.changed(vec![a.clone()], vec![], true, false, false, false)?;
                    }
                    if still && self.store.smtp(&a)?.is_some_and(|s| s.credential.is_none()) {
                        return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "sendingStillRefused")));
                    }
                    Ok(Answer::Configured)
                });
                self.reply(id, r);
            }
            Done::Body {
                id,
                key,
                msg,
                epoch,
                result,
            } => {
                let k = (key.clone(), msg.clone());
                if !self.hydrating.get(&k).is_some_and(|w| w.serial == id) {
                    return;
                }
                let Some(job) = self.hydrating.remove(&k) else { return };
                let valid = self.accounts.get(&key.account).map_or(0, |w| w.epoch) == epoch
                    && !(epoch == 0 && !self.accounts.is_empty());
                if valid && !job.spec && matches!(result, Ok(Bodies::PrefetchLimit)) {
                    // The job was promoted after its speculative byte limit went on the wire.
                    self.meta
                        .body
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&k);
                    let mut waiters = job.wait;
                    if waiters.is_empty() {
                        waiters.push(0);
                    }
                    for waiter in waiters {
                        let retry = match job.arrival {
                            Some(seq) => self.queue_single_body(waiter, key.clone(), msg.clone(), false, 16 * 1024 * 1024, Some(seq)),
                            None => self.hydrate(waiter, key.clone(), msg.clone()),
                        };
                        if let Err(f) = retry {
                            self.reply(waiter, Err(f));
                        }
                    }
                    return;
                }
                let size_deferred = job.spec && matches!(result, Ok(Bodies::PrefetchLimit));
                if size_deferred && valid {
                    crate::log::ok_or_note("store: defer_warm_size failed", self.store.defer_warm_size(&key.account, &msg, &key.id, job.cap));
                }
                let mut evicted = Vec::new();
                let keep = self
                    .opened
                    .as_ref()
                    .or(Some(&key))
                    .map(|k| (k.account.as_str(), k.id.as_str()));
                let r = if !valid {
                    Err(Fault::Stale)
                } else {
                    result.and_then(|parts| {
                        match parts {
                            Bodies::PrefetchLimit => return Err(Fault::Invalid),
                            Bodies::Manifest(v) => {
                                evicted = self.store.google_manifest(
                                    &key.account,
                                    &msg,
                                    v,
                                    job.spec
                                        .then_some((&key.id, &job.hint, scheduling::WARM_BYTES)),
                                    keep,
                                )?;
                            }
                            Bodies::Parts(meta, p, cut) => {
                                let Some(gone) = self.store.cache_message_parts_cut(
                                    &key.account,
                                    &msg,
                                    meta,
                                    p,
                                    keep,
                                    job.spec,
                                    &cut,
                                )? else {
                                    return Err(Fault::Storage);
                                };
                                evicted = gone;
                            }
                        }
                        Ok(())
                    })
                };
                {
                    let mut states = self.meta.body.write().unwrap_or_else(|p| p.into_inner());
                    states.remove(&k);
                    if let Err(f) = r
                        && valid
                        && !job.spec
                    {
                        if states.len() >= 256 {
                            states.retain(|(key, _), v| {
                                *v == ContentState::Loading || self.opened.as_ref() == Some(key)
                            });
                        }
                        states.insert(k, ContentState::Failed(reconnect::plainly(f)));
                    }
                }
                if valid && let Err(f) = r {
                    crate::log::ok_or_note("grant_error failed", self.grant_error(&key.account, f));
                    if f.unavailable() || f == Fault::AuthRequired {
                        self.pause_warm(&key.account);
                    } else if job.spec && !size_deferred {
                        self.skips
                            .entry(key.account.clone())
                            .or_default()
                            .insert(msg.clone());
                    }
                }
                let notify = self.changed(
                    vec![key.account.clone()],
                    vec![key.clone()],
                    job.spec,
                    r.is_ok(),
                    true,
                    false,
                );
                if !evicted.is_empty() {
                    let ev_accounts: Vec<String> = evicted.iter().map(|(a, _)| a.clone()).collect::<BTreeSet<_>>().into_iter().collect();
                    let ev_keys: Vec<Key> = evicted.into_iter().map(|(a, c)| Key::new(a, c)).collect();
                    crate::log::ok_or_note("eviction notice failed", self.changed(ev_accounts, ev_keys, false, false, true, false));
                }
                for waiter in job.wait {
                    self.reply(waiter, notify.and(r).map(|_| Answer::Hydrated));
                }
                if valid {
                    if !job.spec && self.opened.as_ref() == Some(&key) {
                        crate::log::ok_or_note("advance_open failed", self.advance_open(&key));
                    }
                    if r.is_ok() && let Some(seq) = job.arrival {
                        self.arrival_body_stored(seq, &key, &msg);
                        let mut one = BTreeSet::new();
                        one.insert(key.clone());
                        self.aplos_enqueue_arrivals(&key.account, &one);
                    } else if r.is_ok() {
                        self.aplos_body_stored(&key, &msg);
                        self.image_prefetch.forget_message(&key.account, &msg);
                        self.prefetch_images(false);
                    }
                    crate::log::ok_or_note("warm failed", self.warm(&key.account));
                }
            }
            Done::RuleRead { id, generation, local, merged } => self.finish_rule_read(id, generation, local, merged),
            Done::UnsubscribedAgent { id, a, message, run, generation, result } => self.unsub_agent_done(id, a, message, run, generation, result),
            Done::AiTested { id, result } => self.reply(id, Ok(Answer::AiTestResult(result))),
            Done::AppleState { id, state } => self.finish_apple_state(id, state),
            Done::AiModelsFetched { id, provider, list } => {
                self.finish_ai_models(id, provider, list);
            }
            Done::AiDrafted { id, provider, reserved_tokens, usage, draft } => {
                self.finish_ai_draft(id, provider, reserved_tokens, usage, draft);
            }
        }
    }
}
/// Every label's own count, handed to the mailbox as they come (source_gmail::count_labels).
async fn count_labels(api: Arc<source_gmail::Api>, send: mpsc::Sender<Push>, a: String, epoch: u64) {
    source_gmail::count_labels(&api, &a, |counts| {
        let (send, a) = (send.clone(), a.clone());
        async move {
            let (tx, rx) = oneshot::channel();
            send.send(Push::Counts { a, epoch, counts, ack: tx }).await.is_ok() && matches!(rx.await, Ok(Ok(())))
        }
    })
    .await;
}
/// A page to the owner, committed before this returns.
async fn send_page(send: &mpsc::Sender<Push>, a: &str, epoch: u64, stream: &str, page: s::ChangePage) -> Result<()> {
    let (tx, rx) = oneshot::channel();
    send.send(Push::Page { a: a.to_owned(), epoch, stream: stream.to_owned(), page, ends_page: false, ack: tx }).await.map_err(|_| Fault::Closed)?;
    rx.await.map_err(|_| Fault::Closed)?
}
/// Two sign-ins (server, user name) to one mailbox. Gmail has several names for its server, and takes
/// an address in several spellings.
fn same_mailbox(a: (&str, &str), b: (&str, &str)) -> bool {
    if inbox_api::rewrites_from(a.0) && inbox_api::rewrites_from(b.0) {
        return inbox_store::same_google_address(a.1, b.1);
    }
    a.0.trim_end_matches('.').eq_ignore_ascii_case(b.0.trim_end_matches('.')) && a.1.eq_ignore_ascii_case(b.1)
}
async fn connect(
    c: ImapAccount,
    dir: PathBuf,
    fixture: bool,
    known: source_imap::Known,
    preview: bool,
) -> Result<Imap> {
    let round = source_imap::HISTORY.try_with(|_| ()).is_ok();
    if !round {
        signin::pass(&dir, &c.name)?;
    }
    // Before any sign-in is read.
    let at = network::mail_server(&c).await?;
    // Round 12: an OAuth (Microsoft) account connects with an access token, SASL XOAUTH2.
    let oauth = if c.oauth.is_some() { Some(microsoft::ms_access(&c, &dir, fixture).await?) } else { None };
    let config = Config {
        name: c.name,
        user: c.user,
        host: c.host.clone(),
        port: c.port,
        tls: if c.tls == "implicit" {
            Tls::Implicit
        } else {
            Tls::Starttls
        },
        fixture,
        test_ca: c.ca.map(PathBuf::from),
        xoauth2: oauth.is_some(),
        writes: c.writes,
        at,
    };
    let pw = match oauth {
        Some(t) => t,
        None => tokio::task::spawn_blocking(move || {
            secrets::open(Path::new(&dir), &c.credential, &c.host, fixture, c.file)
                .and_then(|v| v.get())
                .map_err(|_| Fault::Credentials)
        })
        .await
        .map_err(|_| Fault::Credentials)??,
    };
    // (One that went once the password was sent says so, for whoever decides when to try again:
    // reconnect.rs.)
    // A round alone takes a password the server says is wrong for what it is (signin.rs). To anything
    // else that is a sign-in that's needed: a change or a send would take it for a refusal of its own.
    // (As with Microsoft's own sign-in, whose refusals are final.)
    let by_round = round && !config.xoauth2;
    let refused = |e: s::SourceError| if !by_round && matches!(&e, s::SourceError::Provider(p) if p.needs_person()) { Fault::AuthRequired } else { e.into() };
    if preview { Imap::preview_session(&config, &pw).await } else { Imap::connect_telling(&config, &pw, known).await }.map_err(refused)
}

/// What Discover knows without the network (a known provider, or nothing).
fn futures_now(address: &str) -> source_gmail::discover::Discovery {
    source_gmail::discover::offline(address)
}

#[cfg(test)]
static TEST_META: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, Arc<read::Meta>>>,
> = std::sync::OnceLock::new();

#[cfg(test)]
pub(crate) fn test_meta(profile: &Path) -> Arc<read::Meta> {
    TEST_META
        .get()
        .and_then(|m| m.lock().unwrap_or_else(|p| p.into_inner()).get(profile).cloned())
        .expect("worker started for profile")
}
