//! Accounts: adding them, the clients they sign in with, how they are doing, and the directory.
use crate::{BoxInfo, Count, Fault, GoogleClientProblem, IdentityFact, Tls, WriteRights, mail, AccountInfo, FailedSignIn};
use std::{path::PathBuf, time::Duration};
use zeroize::Zeroizing;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetworkPath {
    #[default]
    Unknown,
    Offline,
    Metered,
    Constrained,
    Unmetered,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefetchStatus {
    pub path: NetworkPath,
    pub targets: usize,
    pub ready: usize,
    pub messages: usize,
    pub bytes: usize,
    pub active: bool,
    pub capped: bool,
}
/// Moved, never cloned/debug-printed. Only Add persists the password.
#[derive(Serialize, Deserialize)]
pub struct ImapInput {
    pub name: String,
    pub host: String,
    pub user: String,
    pub port: u16,
    pub tls: Tls,
    pub password: Zeroizing<String>,
    pub test_ca: Option<PathBuf>,
    pub fixture_secret_file: bool,
    /// The outgoing server, as the address's discovery named it (Discovery.smtp) or as the person
    /// has it: set up with the same sign-in as the account is added. None: the engine looks it up
    /// itself (`receive_only`: it doesn't).
    #[serde(default)]
    pub smtp: Option<SmtpServer>,
    /// The person left the outgoing server blank: the account reads mail and never sends.
    #[serde(default)]
    pub receive_only: bool,
}
/// An outgoing (submission) server.
#[derive(Clone, Serialize, Deserialize)]
pub struct SmtpServer {
    pub host: String,
    pub port: u16,
    pub tls: Tls,
    /// The person's own choice, theirs to change: it may be on another domain than the mail server,
    /// and one that can't be signed in to fails the test (Provider "smtp…", its words the
    /// form's). Otherwise only the account's own server, tried again later if it fails.
    #[serde(default)]
    pub chosen: bool,
}
/// `oauth_config` naming the Google client this build of Crypt carries (Anomaly's, set when it is
/// compiled; `google_built_in()` says whether there is one) instead of a configuration file's
/// path. An account signed in with it keeps this as its client, and signs in again with it.
pub const GOOGLE_BUILT_IN: &str = "builtin:google";
/// Only the configuration path is persisted; the client secret is read on demand.
#[derive(Serialize, Deserialize)]
pub struct GoogleInput {
    pub name: String,
    pub oauth_config: PathBuf,
    pub api_base: Option<String>,
    pub paste: bool,
}
/// A mail server that doesn't refuse a From it doesn't know, but puts the sign-in address there:
/// Gmail's, signed in to with an app password. What it would let through is only in Gmail's own
/// settings, which such a sign-in can't read.
pub fn rewrites_from(host: &str) -> bool {
    matches!(host.trim_end_matches('.').to_ascii_lowercase().as_str(), "imap.gmail.com" | "imap.googlemail.com" | "smtp.gmail.com" | "smtp.googlemail.com" | "smtp-relay.gmail.com")
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MailIdentity {
    pub name: String,
    pub address: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompletionMode {
    Loopback,
    Paste,
}
#[derive(Serialize, Deserialize)]
pub struct Authorization {
    pub request: u64,
    pub url: String,
    pub mode: CompletionMode,
}
impl std::fmt::Debug for Authorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Authorization")
            .field("request", &self.request)
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}
/// Provider-specific connect data. A future source extends this enum, not the Add/Test verbs.
#[derive(Serialize, Deserialize)]
pub enum AccountInput {
    Imap(ImapInput),
    ImapWithIdentity {
        connection: ImapInput,
        identity: MailIdentity,
    },
    Google(GoogleInput),
    /// A Google account signed in with a client the person added (AddGoogleClient), round 8.
    GoogleClient(GoogleClientInput),
    /// Round 12: a Microsoft account (Microsoft 365 or outlook.com) signed in with the person's
    /// own app registration: IMAP and SMTP with XOAUTH2. Add only (Test: Invalid). Round 13:
    /// Add with the name of a Microsoft account already here signs it in again (as Google's):
    /// the same mailbox only (another one is refused "msOtherAccount"); the registration given
    /// becomes the account's.
    Microsoft(MicrosoftInput),
}
/// Round 12: a Microsoft account with the person's own app registration (docs/engine.md "Round
/// 12: Microsoft accounts with a person's own client").
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MicrosoftInput {
    /// The account's name in Inbox (an address opens Microsoft's page on it).
    pub name: String,
    /// The registration: the one Inbox carries or the person's own (the same thing with a
    /// different source).
    pub client: MicrosoftClient,
    /// Paste the address the browser comes back to instead of the loopback.
    pub paste: bool,
    /// Test profiles only (loopback): the stand-in's identity base, IMAP and SMTP, and the CA.
    pub authority: Option<String>,
    pub imap: Option<(String, u16)>,
    pub smtp: Option<(String, u16)>,
    pub test_ca: Option<PathBuf>,
}
/// Round 13: the account against the provider's own counts: when, whether they matched, and
/// each place that didn't (both figures; `unit` "conversations" for Gmail, "messages" for IMAP).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepCheck {
    pub at_ms: i64,
    pub in_step: bool,
    pub differences: Vec<StepDifference>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepDifference {
    pub place: String,
    pub provider: Count,
    pub here: Count,
    #[serde(with = "inbox_domain::statics")]
    pub unit: inbox_domain::statics::Text,
}
/// Round 12: which Microsoft registration signs an account in. BuiltIn is refused
/// "msNoBuiltInClient" while this build carries none (microsoft_built_in() says).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MicrosoftClient {
    /// The registration Inbox carries (for personal accounts).
    BuiltIn,
    /// The person's own: its application (client) ID (a GUID) and the tenant ("common" for both
    /// kinds of account, "organizations", "consumers", or one organisation's ID or domain).
    Own { app: String, tenant: String },
}
/// Sign in to Google with one of the person's own clients (by its id or name).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GoogleClientInput {
    pub name: String,
    pub client: String,
    /// Tests only: a loopback look-alike.
    pub api_base: Option<String>,
    pub paste: bool,
}
/// A Google OAuth client the person added (round 8: each person brings their own; no app-wide
/// verified client). The full client ID and the secret are in the system credential store,
/// never shown: `client_hint` is the ID shortened ("1234567890-abcd…wxyz").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoogleClient {
    pub id: String,
    pub name: String,
    pub client_hint: String,
    /// The Google Cloud project number (the ID's first part): links to its console pages.
    pub project: String,
    /// The whole client ID (not a secret): what an administrator trusts ("Copy client ID").
    /// None only for a client whose credential item can't be read.
    pub client_id: Option<String>,
    /// An internal client (its organisation's people only): said by the person when adding, or
    /// learned when Google refuses an outside address with it (org_internal).
    pub internal: bool,
    /// An internal client's organisation: as said, or learned from the addresses signed in with
    /// it (all of one domain), or from the next one that signs in. None: not internal, or not
    /// known yet.
    pub domain: Option<String>,
    pub added_ms: i64,
    /// Accounts signed in with it, by name.
    pub accounts: Vec<String>,
}
/// Round 13: a sign-in client in the one list: a Google client or a Microsoft app registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInClient {
    pub id: String,
    pub name: String,
    /// "google" or "microsoft".
    #[serde(with = "inbox_domain::statics")]
    pub provider: inbox_domain::statics::Text,
    /// Google's client ID in full, or Microsoft's application (client) ID (neither a secret).
    pub client_id: Option<String>,
    /// Microsoft: the tenant it signs in through ("common", "organizations", "consumers", or an
    /// organisation's). None for Google.
    pub tenant: Option<String>,
    /// Google: an internal client and its organisation (as GoogleClient). False for Microsoft.
    pub internal: bool,
    pub domain: Option<String>,
    pub added_ms: i64,
    /// Accounts signed in with it, by name.
    pub accounts: Vec<String>,
}
/// Where a client comes from: Google's downloaded JSON (client_secret_….json; says its type),
/// or the client ID and secret typed or pasted.
#[derive(Clone, Serialize, Deserialize)]
pub enum GoogleClientSource {
    Download(String),
    Parts { client_id: String, secret: String },
}
/// Which kind, never the secret.
impl std::fmt::Debug for GoogleClientSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Download(_) => "Download",
            Self::Parts { .. } => "Parts",
        })
    }
}
/// The client CheckGoogleClient asks about.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ClientToCheck {
    Added(String),
    New(GoogleClientSource),
}
/// What could be told about a client before any browser opens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoogleClientCheck {
    /// None: nothing wrong that can be seen from here. What only shows in the browser is not
    /// checked: the consent screen's test users, its scopes, an organisation's policy.
    pub problem: Option<GoogleClientProblem>,
    pub project: Option<String>,
    /// False: Google couldn't be asked (offline); only the ID's form and the file's type were.
    pub asked_google: bool,
}
/// One of the person's clients that fits an address (DiscoverAccount): an internal client of
/// the address's own organisation first, then external ones (any address, though one in
/// "testing" takes only its test users).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientFit {
    pub client: GoogleClient,
    pub internal: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncState {
    Idle,
    Removed,
    SignInNeeded,
    Syncing { pages: usize },
    Retry { cause: Fault, delay: Duration },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Authority {
    Remote,
    LocalOnly,
    Refused,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub can_send: bool,
    pub open: bool,
    pub mark: Authority,
    pub star: Authority,
    pub archive: Authority,
    pub trash: Authority,
    pub remote_writes: bool,
    pub server: Vec<String>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum BackfillState {
    Local,
    NotStarted,
    Partial,
    Complete,
}
/// The quiet repair that reads headers for mail synced before they were kept (bulk-mail
/// evidence for bundles, attachment marks). Nothing to show while `pending` is 0.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairStatus {
    /// Messages still waiting for their headers.
    pub pending: usize,
    /// A batch is being read now.
    pub active: bool,
}
/// What the historical job itself is doing. Positions are counts in the named stage,
/// never message IDs, UIDs, folder names or cursors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryState { Running, Waiting, Stopped }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryActivity {
    pub state: HistoryState,
    #[serde(with = "inbox_domain::statics")]
    pub stage: inbox_domain::statics::Text,
    /// Completed items and total in this stage, when known.
    pub position: Option<(usize, usize)>,
    #[serde(default, with = "inbox_domain::statics::opt")]
    pub reason: Option<inbox_domain::statics::Text>,
    pub retry_at_ms: Option<i64>,
}
/// How much of the mailbox is here: "3,200 of about 41,000". `of_about` is the provider's own
/// count (Gmail's profile; for IMAP, EXISTS in examined folders plus locally known mail elsewhere), never below `messages`. Pair with `backfill`:
/// once it is `Complete` the mailbox is whole whatever the numbers say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    /// None for a complete or local account and for a service predating this diagnostic.
    #[serde(default)]
    pub activity: Option<HistoryActivity>,
    pub messages: usize,
    pub of_about: Option<usize>,
    /// Backfill time left, for the first-run wording ("about 2 hours"). None when nothing is
    /// left to download or the mailbox's size isn't known yet.
    pub eta: Option<BackfillEta>,
    /// Older mail waits for a better network: "meteredNetwork" (an expensive path: a phone's
    /// hotspot, cellular) or "lowDataMode" (Low Data Mode is on). New mail, opening messages
    /// and sending go on; backfill resumes by itself on an unmetered path. None otherwise.
    #[serde(default, with = "inbox_domain::statics::opt")]
    pub paused: Option<inbox_domain::statics::Text>,
    /// Mail that came after this (UTC ms) is still being read, newest first, before older mail
    /// goes on: it came while the app was closed or offline during the first download, and the
    /// list has a hole from here up to the mail already read. None: no such hole.
    #[serde(default)]
    pub missing_since: Option<i64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackfillEta {
    /// Seconds remaining in the current IMAP activity stage, or in the Gmail download.
    pub seconds: u64,
    /// Messages still to download, and the provider's quota units they will cost (Gmail: 20 a
    /// message read as metadata; IMAP: 0).
    pub messages_left: u64,
    pub units_left: u64,
    /// When this was worked out (UTC ms); refreshed as the directory is read during backfill.
    pub updated_ms: i64,
    /// False until 20 seconds of progress have been seen: the first figure comes from the
    /// Gmail quota alone. IMAP reports only a measured stage rate.
    pub measured: bool,
}
/// Why an account is not syncing, in plain kinds the app can word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TroubleKind {
    /// No network, or the server cannot be reached.
    Offline,
    /// The sign-in expired or was revoked: only signing in again helps.
    SignIn,
    /// The server's certificate is not trusted.
    Certificate,
    /// The server refuses what the app asks (permissions, a bad request).
    ServerRefusing,
    /// The server asked the app to slow down.
    RateLimited,
    /// The server says it is unavailable for now.
    Unavailable,
    /// Mail on this computer could not be written (a full disk, a damaged file).
    Storage,
    Other,
}
/// The account's sync is failing: since when, how many tries, and when the next one is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trouble {
    pub kind: TroubleKind,
    /// The first failure in this run of failures, UTC ms.
    pub since_ms: i64,
    pub attempts: u32,
    /// When the engine tries again by itself, UTC ms. None when it waits for something else:
    /// the network to come back (Offline with no path) or the person (SignIn). `CheckNow`
    /// tries at once.
    pub next_attempt_ms: Option<i64>,
    /// What exactly, when the kind alone would mislead (round 12: an answer that didn't fit says
    /// where: "invalidJsonShape at messages.get payload.headers[3].value: missing field value"):
    /// "serverUnreachable" (the network is up
    /// by the Mac's own path, but the server refuses the connection, isn't found or doesn't
    /// answer: "Can't reach the server"; kind Unavailable), "networkGone" (kind Offline: no
    /// network path), "diskFull" (kind Storage), "submissionDisabled" (round 13, kind
    /// ServerRefusing: reading works but the organisation turned off sending by SMTP for this
    /// mailbox; an administrator has to allow it; kept until a send goes through). None otherwise.
    #[serde(default, with = "inbox_domain::statics::opt")]
    pub reason: Option<inbox_domain::statics::Text>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Account {
    /// Round 13: the last check of this account against the provider's own counts (after a
    /// first pass, and at most every six hours once caught up): in step, or what differs. None
    /// before the first.
    pub step_check: Option<StepCheck>,
    /// What one message may carry in files (decoded bytes, what a file meter counts): what fits
    /// in the message limit once base64 (57 bytes in 78) and 64 KB for text and headers are
    /// taken off: Gmail's 25 MB message, about 18.2 MB of files (round 12: was 25 MB of files,
    /// a 34 MB message); SMTP from the server's SIZE at the last test. None until known. Over
    /// it, Send is refused with Provider Limit "messageTooLarge".
    pub send_limit: Option<u64>,
    /// None while syncing works. Some while it fails: say what is true ("Offline since 9:40",
    /// "Sign in again", "Trying again at 9:52") instead of "Retrying in a moment".
    pub trouble: Option<Trouble>,
    /// The Google client it signs in with, by name (None: the configuration file's client, or
    /// the one Crypt carries when google_built_in).
    /// Trouble reasons "clientInvalid", "clientDeleted", "clientDisabled", "clientNotFound"
    /// are this client's to fix: say its name.
    pub google_client: Option<String>,
    /// Signed in with the Google client this build of Crypt carries (GOOGLE_BUILT_IN).
    #[serde(default)]
    pub google_built_in: bool,
    /// Round 13: the Microsoft registration it signs in with, by name ("Inbox" for the one Inbox
    /// carries); None for other accounts. A Microsoft account's kind is "microsoft" (was
    /// "imap").
    pub microsoft_registration: Option<String>,
    /// The IMAP server it reads from ("imap.gmail.com"), for saying who its mail is with (a
    /// Workspace address added with an app password is Google's). None: not an IMAP account.
    #[serde(default)]
    pub server: Option<String>,
    /// Round 10: a configuration file's client still becoming a named one (None: not on a
    /// file, or done). The account works through its file meanwhile.
    pub client_adoption: Option<ClientAdoption>,
    /// Round 10: after a move to another client, the previous client's sign-in is still valid
    /// at Google. Offer once, quietly: RevokeOldGrant or KeepOldGrant. Never automatic.
    pub old_grant: Option<OldGrant>,
    pub inventory: Inventory,
    pub repair: RepairStatus,
    pub identities: Vec<inbox_source::SendAs>,
    /// Round 12: every address this account has had in From, with what the app can say of it:
    /// unusable ("notVerified", "goneFromAccount": Gmail no longer lists it) and the last
    /// identities check (inboxctl delivery-check --identities). A gone address is here only.
    pub identity_facts: Vec<IdentityFact>,
    pub write_rights: WriteRights,
    pub backfill: BackfillState,
    pub last_checked_ms: Option<i64>,
    pub info: AccountInfo,
    pub rights: Capabilities,
    pub sync: SyncState,
    pub last_synced_ms: Option<i64>,
    pub prefetch: PrefetchStatus,
    /// Changes the person made that haven't reached the provider yet (queued, being sent, or
    /// waiting to be checked): "2,400 changes still to send". 0 when everything is there.
    pub pending_changes: usize,
}
/// A configuration file's client becoming a named one (round 10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientAdoption {
    /// The proving refresh is pending (true), or it is held until the next start (false).
    pub trying: bool,
    /// Why it is held: "keychainWouldAsk" (macOS would have asked for the keychain: nothing
    /// written; the sync's own sign-in may ask once), "keychainDenied", "keychainUnavailable",
    /// "keychainMissing" (the account's sign-in isn't in the keychain), "keychainError",
    /// "configUnreadable", "configNotClient", "signInNeeded", "refreshFailed", "refreshWaits"
    /// (offline or Google busy: the client stays written, proven at the next start), a client's
    /// trouble ("clientInvalid"…), "noCredentialHost" (a test copy of a real profile).
    pub reason: Option<String>,
    /// Starts it was tried at.
    pub tries: u32,
}
/// The sign-in an account had with its previous client (round 10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OldGrant {
    /// The previous client's name, or None: the configuration file's.
    pub client: Option<String>,
    pub since_ms: i64,
}
/// The account meant by `which`: the one with that id, else the one of that name, where no other has
/// it. Two accounts can share a name, and one's name can be another's id. The mailbox finds one the
/// same way (`Store::find_account`).
pub fn account_called<'a>(accounts: &'a [Account], which: &str) -> Option<&'a Account> {
    let mut named = accounts.iter().filter(|a| a.info.name == which);
    accounts.iter().find(|a| a.info.id == which).or_else(|| named.next().filter(|_| named.next().is_none()))
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectoryPage {
    /// The mail store was found damaged in this session and is being repaired now: hold on
    /// this page ("Repairing the mail on this Mac…"); `accounts` are the last ones read
    /// (empty only when damage was met before any). A Changed notice follows when it is done,
    /// with `repaired` saying what happened.
    pub repairing: bool,
    /// This Mac's own network path, as the system (or the app) says, apart from any account's
    /// trouble: "You're offline" only when this is Offline. Unknown: not told (no monitor).
    /// Metered or Constrained even while Download anyway is on.
    pub network: NetworkPath,
    /// Download anyway is on for this session (Command::DownloadAnyway): older mail and
    /// fetch-ahead go on a metered or Low Data Mode path, and `Inventory.paused` stays None.
    /// Offer to stop it ("Stop downloading on this connection").
    pub download_anyway: bool,
    /// This service leaves alone what got mail since the person looked (`Shown`). One from before it could
    /// doesn't say, and takes no notice of `seen`: nothing is to be tried on it for longer than it was then.
    #[serde(default)]
    pub leaves_replies: bool,
    /// A write failed because the disk is full: mail already here still reads; syncing and
    /// changes wait until space is freed (then the next round clears this).
    pub disk_full: bool,
    /// The mail database was found damaged while running. Say so ("Inbox found a problem in
    /// its mail store. Quit and reopen Inbox to repair it."); the next start checks and repairs
    /// it, keeping what can be read.
    pub damaged: bool,
    /// The last start found the database damaged and repaired it; say what happened once, then
    /// DismissRepair. `kind` "indexes": nothing lost. "rebuilt": `tables` couldn't be read
    /// whole; `resync`: mail is fetched again; `precious_lost`: some drafts, outgoing mail,
    /// pending changes or settings couldn't be read (name them from `tables`).
    pub repaired: Option<mail::Repair>,
    /// The last sign-in to add an account saved nothing (see FailedSignIn); None once an
    /// account is added. With no accounts, say this instead of showing the demo as real mail.
    pub failed_sign_in: Option<FailedSignIn>,
    pub revision: u64,
    pub accounts: Vec<Account>,
    /// Every account's mailboxes in sidebar order (roles first, then labels/folders by path),
    /// with nesting (`parent`, `leaf`, `depth`) and `hidden` system labels.
    pub boxes: Vec<BoxInfo>,
    /// The cross-account scopes a sidebar shows above the accounts: Inbox (@inboxes), Starred
    /// (@starred), Drafts (@drafts, local drafts included in its count), Sent (@sent), All mail
    /// (@live), Spam (@junk), Trash (@trash). Pass the ID as `MailScope::Mailbox`.
    pub unified: Vec<BoxInfo>,
    pub inbox: Count,
    /// Round 12: the provider's own Inbox and Starred figures while some account's first pass
    /// runs (as the unified places' BoxInfo.provider): show these instead of `inbox` and
    /// `starred`, which are only what has been downloaded so far. None when every account's
    /// count is its own.
    pub provider_inbox: Option<Count>,
    /// Needs you's count for every inbox (`@inboxes`, and each account's inbox by its mailbox id),
    /// by the rule that inbox's own list has: the number beside Inbox wherever the person is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs_you: Vec<(String, Count)>,
    pub provider_starred: Option<Count>,
    pub starred: Count,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TestedImap(pub uuid::Uuid);
/// Google sign-in progress (Engine::subscribe_sign_in), by request ID.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignInProgress {
    pub request: u64,
    pub stage: SignInStage,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignInStage {
    /// The browser came back (or the address was pasted) and the code is being exchanged and
    /// the account read: "Finishing sign-in…", with Cancel (CancelGoogle).
    Finishing,
}
impl ImapInput {
    /// Whether it names a file on the engine's computer (a certificate or a credential file: test
    /// profiles').
    pub fn names_a_path(&self) -> bool {
        self.test_ca.is_some() || self.fixture_secret_file
    }
}
impl AccountInput {
    /// As ImapInput::names_a_path.
    pub fn names_a_path(&self) -> bool {
        match self {
            Self::Imap(i) | Self::ImapWithIdentity { connection: i, .. } => i.names_a_path(),
            Self::Google(_) => true,
            Self::GoogleClient(_) => false,
            Self::Microsoft(i) => i.test_ca.is_some(),
        }
    }
}
