//! Account-bound, transport-independent changes. All resource keys are scoped to the source.
pub mod download;
pub mod domain;
pub mod html;

/// An environment variable that exists for tests (a test profile's servers, a stand-in's
/// settings, INBOX_TEST_* and INBOX_FIXTURE_*), read only in a build with the `lab` feature,
/// which every development build has by default and the release (bundle-mac.sh) is built
/// without. Without it the name isn't compiled in at all and the variable reads as unset. The
/// `cfg` is the calling crate's: each crate that reads one has its own `lab` feature.
#[macro_export]
macro_rules! lab_var {
    ($name:literal) => {{
        #[cfg(feature = "lab")]
        let v = ::std::env::var($name);
        #[cfg(not(feature = "lab"))]
        let v: ::std::result::Result<::std::string::String, ::std::env::VarError> = ::std::result::Result::Err(::std::env::VarError::NotPresent);
        v
    }};
}
/// As `lab_var!`, for `std::env::var_os`.
#[macro_export]
macro_rules! lab_var_os {
    ($name:literal) => {{
        #[cfg(feature = "lab")]
        let v = ::std::env::var_os($name);
        #[cfg(not(feature = "lab"))]
        let v: ::std::option::Option<::std::ffi::OsString> = ::std::option::Option::None;
        v
    }};
}
use std::{future::Future, pin::Pin};
use thiserror::Error;

pub type Call<'a, T> = Pin<Box<dyn Future<Output = Result<T, SourceError>> + Send + 'a>>;

/// Only allowlisted protocol symbols, never a provider-supplied message or identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FailureKind {
    RateLimited,
    Permission,
    NotFound,
    InvalidRequest,
    Refused,
    Unavailable,
    InvalidResponse,
    Limit,
}
/// Why a mail server turned a password down, where it says: it takes only an app password, it
/// takes no password at all (Microsoft 365), IMAP is off for this mailbox, the person must sign
/// in on the provider's web page first, or the provider locked the account.
pub const SIGN_IN_REASONS: [&str; 5] = ["appPasswordRequired", "passwordsBlocked", "imapOff", "webSignInRequired", "accountLocked"];
/// An email's `SendFailure` where the password couldn't be read here: no server refused it.
pub const PASSWORD_UNREAD: &str = "The password couldn't be read";
/// Those put right on the provider's own site: the kept password is as good as before, so it is
/// tried again rather than asked for.
pub const PASSWORD_IS_FINE: [&str; 4] = ["imapOff", "webSignInRequired", "accountLocked", "passwordsBlocked"];
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderFailure {
    pub kind: FailureKind,
    pub status: Option<u16>,
    #[serde(with = "inbox_domain::statics")]
    pub reason: inbox_domain::statics::Text,
    #[serde(with = "inbox_domain::statics")]
    pub domain: inbox_domain::statics::Text,
    pub retry_after: Option<u64>,
}
impl ProviderFailure {
    pub fn sentence(&self) -> &'static str {
        if self.reason == "noSecretService" {
            return "No Secret Service is available; run inboxctl --profile PATH credentials file on the server to store passwords in private files.";
        }
        if self.reason == "noAi" {
            return "The person chose No AI in Aplos Mail. Only they can choose one again, in Settings.";
        }
        if self.reason == "cameMeanwhile" {
            return "A new reply came in, so this conversation stayed.";
        }
        match self.kind {
            FailureKind::RateLimited => "The provider asked Aplos Mail to slow down.",
            FailureKind::Permission => "The provider denied permission for this mail request.",
            FailureKind::NotFound => "The requested mail is no longer available.",
            FailureKind::InvalidRequest => "The provider rejected a mail request as invalid.",
            FailureKind::Unavailable => "The mail provider is temporarily unavailable.",
            FailureKind::Refused => "The mail provider refused this request.",
            FailureKind::InvalidResponse => "Aplos Mail could not interpret the mail response.",
            FailureKind::Limit => "The message exceeds the reader's size or nesting limit.",
        }
    }
    /// A sign-in the server turned down saying what is wrong, where trying again changes nothing
    /// and only the person (or their administrator) can put it right.
    pub fn needs_person(&self) -> bool {
        self.kind == FailureKind::Permission && SIGN_IN_REASONS.contains(&self.reason)
    }
    /// Round 12: an answer that doesn't fit what the documented schema allows: reason
    /// invalidJsonShape, and where, in `at()`: the call and the field path with what was wrong
    /// there ("messages.get payload.headers[3].value: missing"), never a value from the answer.
    /// Kept in `domain` as "client at …" (interned: at most 512 distinct places a process).
    pub fn shape(at: &str) -> Self {
        let mut f = Self::local(FailureKind::InvalidResponse, "invalidJsonShape");
        f.domain = intern(format!("client at {at}"));
        f
    }
    /// Where an unreadable answer went wrong (Self::shape), if known.
    pub fn at(&self) -> Option<&'static str> {
        self.domain.strip_prefix("client at ")
    }
    /// The reason with its place when there is one ("invalidJsonShape at messages.get …"), for
    /// facts that carry one string (an account's trouble).
    pub fn reason_at(&self) -> &'static str {
        match self.at() {
            Some(at) => intern(format!("{} at {at}", self.reason)),
            None => self.reason,
        }
    }
    pub fn local(kind: FailureKind, reason: &'static str) -> Self {
        Self {
            kind,
            status: None,
            reason,
            domain: "client",
            retry_after: None,
        }
    }
}
/// A string kept for the life of the process, at most 512 distinct (then one fixed text).
fn intern(s: String) -> &'static str {
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<std::collections::BTreeSet<&'static str>>> = OnceLock::new();
    let mut seen = SEEN.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    if let Some(v) = seen.get(s.as_str()) {
        return v;
    }
    if seen.len() >= 512 {
        return "client at (too many distinct places to keep)";
    }
    let v: &'static str = Box::leak(s.into_boxed_str());
    seen.insert(v);
    v
}
impl std::fmt::Display for ProviderFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(at) = self.at() {
            return write!(f, "{} (reason={}, domain=client, at={at})", self.sentence(), self.reason);
        }
        write!(
            f,
            "{} (reason={}, domain={})",
            self.sentence(),
            self.reason,
            self.domain
        )
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SendFailure {
    RecipientRefused,
    MessageTooLarge,
    SignInNeeded,
    SenderNotAllowed,
    RateLimited { retry_after: Option<u64> },
    ServerSaidNo { code: Option<u16>, text: String },
    /// Already sent from another device (round 11): the draft's copy on the account is gone and
    /// a sent message with its Message-ID exists (`entry`: that message, to open). Nothing was
    /// sent from here.
    /// `kept`: the draft that has what was written here past what was sent.
    SentElsewhere {
        entry: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept: Option<String>,
    },
    /// Round 12: a sent message looks like this one (the same subject and recipients, sent
    /// during the draft's life) but nothing proves it is it (no Message-ID in common: many programs
    /// send a draft under a new one), or it has another version of the draft than the one here. "This may already have been sent from another device": the
    /// person opens it (`entry`) or sends anyway (Command::SendAnyway). Nothing was sent.
    MaybeSentElsewhere { entry: Option<String> },
    /// Round 12: the server's organisation turned off sending by SMTP for this mailbox (Exchange
    /// Online's 535 5.7.139, "SmtpClientAuthentication is disabled"): reading works; an
    /// administrator has to allow SMTP AUTH for it. Signing in again doesn't help.
    SubmissionDisabled,
}
impl SendFailure {
    pub fn server(code: Option<u16>, text: &str) -> Self {
        let text = text
            .chars()
            .filter(|c| !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(160)
            .collect::<String>();
        Self::ServerSaidNo {
            code,
            text: text.trim().to_owned(),
        }
    }
}
#[derive(Debug, Error)]
pub enum SourceError {
    #[error("submission rejected")]
    SendRejected(SendFailure),
    #[error("{0}")]
    Provider(ProviderFailure),
    #[error("operation not supported")]
    Unsupported,
    #[error("checkpoint no longer valid")]
    InvalidCheckpoint,
    #[error("resource not found")]
    Gone,
    #[error("source limit exceeded")]
    Limit,
    #[error("offline: connection unavailable")]
    Offline,
    #[error("credential store unavailable")]
    Credentials,
    #[error("authorization required")]
    Authorization,
    #[error("invalid protocol response")]
    Protocol,
    #[error("server refused the command")]
    Refused,
    #[error("verified TLS unavailable")]
    Tls,
    #[error("source throttled")]
    Throttled,
    #[error("source throttled; retry after {0} seconds")]
    RetryAfter(u64),
    #[error("operation outcome unknown")]
    Uncertain,
    /// The request never reached the server (connection refused, the name not found, no
    /// route, the connection not made in time): nothing was done, so it may be asked again.
    #[error("not sent: the connection to the server was never made")]
    NotSent,
}

impl SourceError {
    pub fn not_found(&self) -> bool {
        matches!(
            self,
            Self::Gone
                | Self::Provider(ProviderFailure {
                    kind: FailureKind::NotFound,
                    ..
                })
        )
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filing {
    Folders,
    Labels,
    None,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Inbox,
    Archive,
    All,
    Trash,
    Drafts,
    Flagged,
    Junk,
    Sent,
    Important,
    Unread,
    Category,
    System,
    Custom,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    Native,
    LocalOnly,
    Unsupported,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    Threads,
    Archive,
    Move,
    Labels,
    Read,
    Star,
    Trash,
    Draft,
    Reply,
    Send,
    Snooze,
    Hints,
    Search,
    Parts,
}

#[derive(Clone, Debug)]
pub struct Actor {
    pub name: String,
    pub endpoint: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Collection {
    pub key: String,
    pub name: String,
    pub role: Role,
}
#[derive(Debug)]
pub struct Discovery {
    pub account: String,
    pub name: String,
    pub source_kind: String,
    pub identity: Actor,
    pub mark_hue: f32,
    pub filing: Filing,
    pub collections: Vec<Collection>,
    pub capabilities: Vec<(Feature, Support)>,
    pub stream: String,
    /// Labels' own colours where the provider has them (Gmail): (collection key, background,
    /// text), "#rrggbb".
    pub label_colors: Vec<(String, String, String)>,
}
impl Discovery {
    pub fn support(&self, feature: Feature) -> Support {
        self.capabilities
            .iter()
            .find(|(f, _)| *f == feature)
            .map_or(Support::Unsupported, |(_, s)| *s)
    }
}

#[derive(Debug)]
pub struct Conversation {
    pub key: String,
    pub title: String,
    pub last_ms: i64,
    pub category: String,
    pub team: bool,
}
#[derive(Debug)]
pub struct Part {
    pub charset:Option<String>,pub cid:Option<String>,
    pub key: String,
    pub media_type: String,
    pub filename: Option<String>,
    pub bytes: u64,
    /// `bytes` is an estimate of the decoded size (IMAP declares base64 or quoted-printable
    /// parts by their encoded size).
    pub size_estimated: bool,
    pub downloadable: bool,
}
#[derive(Debug)]
pub struct Invite {
    pub title: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub location: String,
}
#[derive(Debug)]
pub struct Entry {
    pub size_estimate: Option<u32>,
    pub key: String,
    pub conversation: String,
    pub author: Actor,
    pub to: Vec<Actor>,
    pub cc: Vec<Actor>,
    pub date_ms: i64,
    pub preview: String,
    pub unread: bool,
    pub starred: bool,
    pub collections: Vec<String>,
    pub parts: Vec<Part>,
    pub quoted: Option<(String, String)>,
    pub invite: Option<Invite>,
}
#[derive(Clone, Debug, Default)]
pub struct MailHeaders {
    /// List-Unsubscribe as written, and whether List-Unsubscribe-Post offers RFC 8058 one-click.
    pub unsubscribe: Option<String>,
    pub unsubscribe_post: bool,
    /// Bcc as written ("Name <a@b>" or "a@b"): a draft's blind copies, kept to continue it.
    pub bcc: Vec<String>,
    pub delivery_addresses: DeliveryHeaders,
    pub mid: String,
    pub refs: Vec<String>,
    pub reply_to: Vec<String>,
    pub subject: String,
    /// What the headers say about how the message was sent, for filing.
    pub signals: Signals,
    /// The registrable domain that authenticated the message, by the receiving server's own
    /// Authentication-Results (domain::authenticated): Gmail's (mx.google.com); an IMAP
    /// server's when its authserv-id shares the server's registrable domain. None: unknown.
    pub authenticated: Option<String>,
}
/// Header evidence for filing mail into bundles, read once at sync with no body request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Signals {
    /// The headers were read (false for mail synced before signals existed).
    pub known: bool,
    /// List-Id: sent through a mailing list or a list-like service.
    pub list: bool,
    /// List-Unsubscribe.
    pub unsubscribe: bool,
    /// Precedence: bulk, list or junk.
    pub bulk: bool,
    /// Auto-Submitted other than "no", or X-Auto-Response-Suppress: sent by a program.
    pub auto: bool,
    /// Feedback-ID: a bulk sender's campaign identifier.
    pub campaign: bool,
    /// Reply-To is a per-conversation reply address (reply+token@…, reply.domain): replies go
    /// to a service that threads them, as notification mail from code hosts and trackers does.
    pub reply_token: bool,
    /// The top-level entity is multipart/mixed: the message most likely carries attachments.
    pub mixed: bool,
    /// Not from the headers: the server marks it as not finished (IMAP's \\Draft), whatever folder it is
    /// in. False where nobody looked, as for mail synced before this was read.
    pub draft: bool,
}
impl Signals {
    /// `draft`, among the bits.
    pub const DRAFT: i64 = 1 << 8;
    /// Read the signals from header (name, value) pairs and the top-level MIME type.
    pub fn read<'a>(headers: impl IntoIterator<Item = (&'a str, &'a str)>, root_mime: Option<&str>) -> Self {
        let mut s = Self {
            known: true,
            mixed: root_mime.is_some_and(|m| m.trim().to_ascii_lowercase().starts_with("multipart/mixed")),
            ..Self::default()
        };
        for (name, value) in headers {
            let v = value.trim().to_ascii_lowercase();
            match name.trim().to_ascii_lowercase().as_str() {
                "list-id" => s.list = !v.is_empty(),
                "list-unsubscribe" => s.unsubscribe |= !v.is_empty(),
                "precedence" => s.bulk |= matches!(v.as_str(), "bulk" | "list" | "junk"),
                "auto-submitted" => s.auto |= !v.is_empty() && !v.starts_with("no"),
                "x-auto-response-suppress" => s.auto |= !v.is_empty(),
                "feedback-id" => s.campaign |= !v.is_empty(),
                "reply-to" => s.reply_token |= reply_token(&v),
                "content-type" if root_mime.is_none() => s.mixed |= v.starts_with("multipart/mixed"),
                _ => {}
            }
        }
        s
    }
    /// The header fields a source must fetch for [`Signals::read`].
    pub const FIELDS: [&'static str; 7] = ["List-Id", "List-Unsubscribe", "Precedence", "Auto-Submitted", "X-Auto-Response-Suppress", "Feedback-ID", "Reply-To"];
    pub fn bits(self) -> i64 {
        [self.known, self.list, self.unsubscribe, self.bulk, self.auto, self.campaign, self.reply_token, self.mixed, self.draft]
            .iter()
            .enumerate()
            .map(|(i, &b)| i64::from(b) << i)
            .sum()
    }
    pub fn from_bits(v: i64) -> Self {
        let b = |i: u32| v & (1 << i) != 0;
        Self { known: b(0), list: b(1), unsubscribe: b(2), bulk: b(3), auto: b(4), campaign: b(5), reply_token: b(6), mixed: b(7), draft: b(8) }
    }
}
/// A per-conversation reply address: "reply+AB12…@host", "reply-…@host" or "…@reply.host",
/// with a long opaque token.
fn reply_token(v: &str) -> bool {
    v.split([',', '<', '>', ' ', '"']).filter(|p| p.contains('@')).any(|addr| {
        let Some((local, domain)) = addr.rsplit_once('@') else { return false };
        let tokenish = |t: &str| t.len() >= 16 && t.chars().all(|c| c.is_ascii_alphanumeric() || "-_=.".contains(c));
        domain.starts_with("reply.")
            || domain.starts_with("reply-")
            || local.strip_prefix("reply").is_some_and(|r| r.starts_with(['+', '-', '.']) && tokenish(&r[1..]))
            || local.split_once('+').is_some_and(|(_, t)| tokenish(t) && local.starts_with("reply"))
    })
}
/// Unfolded (name, value) pairs of a raw RFC 5322 header block.
pub fn header_fields(raw: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(raw);
    let mut out: Vec<(String, String)> = vec![];
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if let Some(last) = out.last_mut() {
                last.1.push(' ');
                last.1.push_str(line.trim());
            }
        } else if let Some((n, v)) = line.split_once(':') {
            out.push((n.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}
/// A draft's copy on the server as this app last wrote it: the provider's draft (Gmail's draft
/// ID; IMAP: the message's key) and the message it holds (an entry key, as sync names it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftCopy {
    pub server: String,
    pub entry: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftCheck {
    /// Still ours (`entry`: the message it holds now, ours).
    Same { entry: String },
    /// Edited elsewhere (on the phone, the web) since: when, and the message the draft holds
    /// now (round 11: the other version, for the app to open), when known.
    Changed { at_ms: i64, entry: Option<String> },
    /// Sent elsewhere (it is in Sent now).
    Sent,
    /// Deleted elsewhere.
    Gone,
}
/// Keep the actual Delivered-To fields distinct from the forwarding and blind-copy
/// evidence used to select a sending identity.
#[derive(Clone, Debug, Default)]
pub struct DeliveryHeaders {
    pub addresses: Vec<String>,
    pub delivered_to: Vec<String>,
}
/// Round 12: the addresses a message was delivered to, from its header fields in message order,
/// for choosing the identity it arrived at (never reply-all recipients): every Delivered-To from
/// the earliest hop (the last one written) to the latest, then X-Forwarded-For's addresses (the
/// address forwarded from, then to), X-Forwarded-To, X-Original-To, and Bcc (a sent copy's).
/// Bare addresses, lowercased, at most 100.
pub fn delivery_order(fields: &[(String, String)]) -> DeliveryHeaders {
    let addrs = |v: &str| -> Vec<String> {
        v.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '<' | '>' | '"'))
            .map(|t| t.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '\'')))
            .filter(|t| t.len() <= 254 && t.matches('@').count() == 1 && !t.starts_with('@') && !t.ends_with('@'))
            .map(str::to_ascii_lowercase)
            .collect()
    };
    let of = |name: &str| fields.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect::<Vec<_>>();
    let mut out: Vec<String> = vec![];
    for v in of("Delivered-To").into_iter().rev().chain(of("X-Forwarded-For")).chain(of("X-Forwarded-To")).chain(of("X-Original-To")).chain(of("Bcc")) {
        for a in addrs(v) {
            if out.len() < 100 && !out.contains(&a) {
                out.push(a);
            }
        }
    }
    DeliveryHeaders { addresses: out, delivered_to: of("Delivered-To").into_iter().take(100).map(str::to_owned).collect() }
}
/// Who one message is from and to, as its server gives those lines alone: enough to see which
/// addresses are the person's, long before their mail is here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddressHead {
    /// In Sent (else in the inbox or the archive).
    pub sent: bool,
    pub from: String,
    pub name: String,
    /// To and Cc, and what the server says it delivered to: bare addresses, lowercased.
    pub to: Vec<String>,
    pub delivered_to: Vec<String>,
    /// Through a mailing list.
    pub list: bool,
}
/// A name as it can be kept and shown: on one line, and no longer than names are.
pub fn tidy_name(name: &str) -> String {
    let line: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    line.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect()
}
/// Round 12: the reasons a message is recorded as one that could not be read (its answer, its
/// fields or its size), kept as an entry so the app shows it, and read again on a schedule.
pub const UNREADABLE: [&str; 2] = ["unreadableMessage", "messageTooLarge"];
/// Whether a source's error is about one message's answer rather than the account or the
/// connection (round 12): such a message is recorded and the sync goes on.
pub fn unreadable(e: &SourceError) -> Option<&'static str> {
    match e {
        SourceError::Protocol => Some("unreadableMessage"),
        SourceError::Limit => Some("messageTooLarge"),
        SourceError::Provider(p) if p.at().is_some_and(|at| at.starts_with("IMAP ")) && matches!(p.kind, FailureKind::InvalidResponse | FailureKind::Limit) => Some(p.reason_at()),
        SourceError::Provider(p) if matches!(p.kind, FailureKind::InvalidResponse | FailureKind::Limit) => Some("unreadableMessage"),
        SourceError::Provider(p) if p.kind == FailureKind::InvalidRequest && p.status == Some(400) => Some("unreadableMessage"),
        _ => None,
    }
}
/// The latest date a message may carry (the year 9999); one beyond is read as this (round 12:
/// no arithmetic on a sender's or server's date may overflow).
pub const MAX_DATE_MS: i64 = 253_402_300_799_999;
/// A message that could not be read, as an entry (round 12): its own conversation unless the
/// thread is known, dated when it was found, in the collections known for it (else the inbox
/// given), with the reason recorded beside it.
pub fn unreadable_entry(key: &str, conversation: &str, date_ms: i64, collections: Vec<String>, reason: &str) -> Vec<Change> {
    vec![
        Change::Conversation(Conversation {
            key: conversation.to_owned(),
            title: "(This message couldn't be read)".into(),
            last_ms: date_ms.clamp(0, MAX_DATE_MS),
            category: "People".into(),
            team: false,
        }),
        Change::Entry(Entry {
            size_estimate: None,
            key: key.to_owned(),
            conversation: conversation.to_owned(),
            author: Actor { name: "Unknown".into(), endpoint: None },
            to: vec![],
            cc: vec![],
            date_ms: date_ms.clamp(0, MAX_DATE_MS),
            preview: String::new(),
            unread: true,
            starred: false,
            collections,
            parts: vec![],
            quoted: None,
            invite: None,
        }),
        Change::Problem { entry: key.to_owned(), reason: reason.to_owned() },
    ]
}
/// A draft's copy as last known here, to recognise it in Sent (round 11).
#[derive(Clone, Debug, Default)]
pub struct SentLook {
    pub subject: String,
    /// Its To addresses, lowercased.
    pub to: Vec<String>,
    /// Its date: a match was sent after it.
    pub after_ms: i64,
}
/// Folder, UID locator, unread, starred and (on Gmail) the stable entry it addresses.
pub type ImapKnown = (String, String, bool, bool, Option<String>);

#[derive(Debug)]
pub enum Change {
    /// Round 12: the provider's own count for a place, read while older mail is still to come
    /// (Gmail labels.get: conversations; IMAP: the folder's EXISTS and UNSEEN, messages).
    ProviderCount {
        collection: String,
        total: u64,
        unread: u64,
        conversations: bool,
    },
    MailHeaders {
        entry: String,
        headers: MailHeaders,
    },
    SizeEstimate {
        entry: String,
        bytes: u32,
    },
    Collection(Collection),
    Conversation(Conversation),
    Entry(Entry),
    /// A mailbox observation changes only these flags, not the cached content.
    Flags {
        entry: String,
        unread: bool,
        starred: bool,
    },
    /// Replace observed label memberships and flags. Pending journal patches are separate.
    Placements {
        entry: String,
        collections: Vec<String>,
        unread: bool,
        starred: bool,
    },
    /// A message's labels as the provider's change log (Gmail history) gives them, or as they were
    /// read while following it: `collections` and the flags as of `at`, and what the log said
    /// changed, oldest first. The store knows which of these are this account's own writes coming
    /// back, and which are older than what it already has.
    Labels {
        entry: String,
        collections: Vec<String>,
        unread: bool,
        starred: bool,
        /// Read from the provider now (not named by an event): the whole truth at `at`.
        read: bool,
        /// The log position these labels are from (0: not known).
        at: u64,
        events: Vec<LabelEvent>,
    },
    /// A full inventory has positively observed this entry; applied with its page continuation.
    Observed {
        entry: String,
        generation: String,
    },
    /// Account-local identifiers that denote a connected reply graph.
    ThreadLinks {
        conversation: String,
        related: Vec<String>,
    },
    /// A Gmail message's folder-local address, observed together with its stable entry.
    ImapLocation { location: String, entry: String, folder: String },
    ForgetImapLocation(String),
    RemoveEntry(String),
    RemoveConversation(String),
    /// The message could only be read in part: a typed reason the reader shows beside it
    /// ("headerTooLarge", "unreadableHeader", "unreadableStructure", "unreadableMessage").
    Problem {
        entry: String,
        reason: String,
    },
    /// The provider's own count of messages in the mailbox, for honest backfill progress.
    Estimate {
        messages: u64,
    },
}
/// One label put on or taken off a message, at a position in the provider's change log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelEvent {
    pub at: u64,
    pub collection: String,
    pub added: bool,
}
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub checkpoint: Option<String>,
    pub continuation: Option<String>,
}
pub struct PullRequest {
    pub stream: String,
    pub progress: Progress,
    pub page_size: usize,
    /// New mail only (a metered or low-data path): what arrived after the newest message here,
    /// none of the older mail still to come. Sources without the distinction ignore it.
    pub new_only: bool,
}
pub enum PageEnd {
    More(String),
    /// A committed IMAP inventory window, distinct from a completed delta checkpoint.
    Window(String),
    /// No deletion or completed inventory can be inferred for this folder.
    Deferred(ProviderFailure),
    Complete(String),
}
pub struct ChangePage {
    pub changes: Vec<Change>,
    pub end: PageEnd,
}

pub struct PartRequest {
    pub entry: String,
    pub part: String,
    pub max_bytes: usize,
}
pub struct PartReceipt {
    pub bytes: usize,
    pub readable_text: Option<String>,
    /// Only the beginning was read: the part is over the reader's limit and `readable_text` is
    /// its first 256 KB. The whole part can still be fetched to a file (fetch_part).
    pub truncated: bool,
}
pub trait PartSink: Send {
    /// Accept original bytes up to the agreed budget; no provider-chosen path.
    fn write<'a>(&'a mut self, bytes: &'a [u8]) -> Call<'a, ()>;
}

#[derive(Clone, Debug)]
pub struct Target {
    pub key: String,
    pub revision: Option<String>,
}
#[derive(Clone, Debug)]
pub enum Action {
    SetRead(bool),
    SetStar(bool),
    AddMembership(String),
    RemoveMembership(String),
    Move { from: String, to: String },
    Archive,
    Restore,
    Trash,
    Reply { text: String },
    Submit { text: String },
}
#[derive(Clone, Debug)]
pub struct MembershipChange {
    pub entry: String,
    pub collection: String,
    pub before: bool,
    pub desired: bool,
}
#[derive(Clone, Debug)]
pub struct BoundOperation {
    pub id: String,
    pub action: Action,
    pub targets: Vec<Target>,
    /// The original (or inverse) placement patch; a restore must not guess a destination.
    pub memberships: Vec<MembershipChange>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WritableFolder {
    pub id: String,
    pub read: bool,
    pub star: bool,
}
pub enum MoveLocation {
    Original,
    Destination(String),
    Ambiguous,
}
pub enum Outcome {
    Changed,
    Unchanged,
    Conflict,
    Gone,
    Denied,
    Uncertain,
    /// Round 13: copied where the server has no MOVE, but its answer didn't confirm the copy
    /// (no COPYUID): the original is left where it was, never removed on a guess.
    CopiedUnconfirmed,
}
pub struct TargetResult {
    pub key: String,
    pub outcome: Outcome,
    pub replacement: Option<String>,
}
pub struct ApplyReport {
    pub targets: Vec<TargetResult>,
}
pub struct ProbeRequest {
    pub targets: Vec<Target>,
    pub operation: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SendAs {
    pub address: String,
    pub name: String,
    pub default: bool,
    pub verified: bool,
    /// The provider's own signature for this address, as it keeps it (Gmail: HTML), and as
    /// plain text for a plain-text composer. Empty when there is none.
    pub signature_html: String,
    pub signature: String,
}
pub struct FoundMail {
    pub entry: String,
    pub thread: String,
    pub changes: Vec<Change>,
}
pub enum Evidence {
    Present(Vec<Change>),
    Absent,
    Ambiguous,
    Unknown,
}
/// Round 13: a search the provider runs (IMAP SEARCH), all of it ANDed: words and phrases
/// anywhere in the message, the from:, to: and subject: values, dates (UTC ms), read and starred.
#[derive(Clone, Debug, Default)]
pub struct RemoteQuery {
    /// Original search text for providers with a native query language (Gmail q=).
    pub query: String,
    pub include_spam_trash: bool,
    /// The person selected this collection (rather than searching across folders).
    pub collection_scope: bool,
    pub text: Vec<String>,
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub subject: Vec<String>,
    pub before_ms: Option<i64>,
    pub after_ms: Option<i64>,
    pub unread: Option<bool>,
    pub starred: Option<bool>,
    pub collection: Option<String>,
    pub continuation: Option<String>,
    pub limit: usize,
}
pub struct HitPage {
    pub entries: Vec<String>,
    pub continuation: Option<String>,
    pub complete: bool,
}
pub struct HintRequest {
    pub stream: String,
}
pub struct ChangeHint {
    pub stream: String,
}

/// One authenticated account. Only the engine/store may publish changes or advance progress.
pub trait Source: Send + Sync {
    /// Effective rights, roles, identity and stream.
    fn discover(&self) -> Call<'_, Discovery>;
    /// One bounded change page from durable progress.
    fn pull(&self, request: PullRequest) -> Call<'_, ChangePage>;
    /// Fetch original bytes; readable text is a separate derivative.
    fn hydrate<'a>(
        &'a self,
        part: PartRequest,
        sink: &'a mut dyn PartSink,
    ) -> Call<'a, PartReceipt>;
    /// Selectable writable filing destinations, with their independent permanent flag rights.
    fn send_as(&self) -> Call<'_, Vec<SendAs>> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    fn find_mail<'a>(&'a self, _mid: &'a str, _collection: &'a str) -> Call<'a, Option<FoundMail>> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// Round 12: the Message-ID the provider stored for a message it was given to send, read
    /// by the ID it answered with (Gmail replaces the one it is sent with on some accounts:
    /// the recipients get Gmail's). None where the provider keeps it (IMAP) or no longer has it.
    fn stored_mid<'a>(&'a self, _entry: &'a str) -> Call<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    /// Round 13: the provider's own counts for these places now: (collection, total, unread,
    /// conversations?) (Gmail labels.get: conversations; IMAP the folder's EXISTS and UNSEEN:
    /// messages). Empty where the provider gives none.
    fn place_counts<'a>(&'a self, _collections: &'a [String]) -> Call<'a, Vec<(String, u64, u64, bool)>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn compose_headers<'a>(&'a self, _entry: &'a str) -> Call<'a, MailHeaders> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// Save a draft's copy on the server (round 8): create it, or replace `previous` (Gmail:
    /// drafts.update of the same draft, so one copy ever; IMAP: APPEND to Drafts, then remove
    /// the previous UID). `raw` is the whole message as it would be sent, Bcc kept.
    // (Gone: the draft `previous` names stands there no more; nothing was saved.)
    fn save_draft<'a>(&'a self, _raw: &'a [u8], _thread: Option<&'a str>, _previous: Option<&'a DraftCopy>) -> Call<'a, DraftCopy> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// The server copy now, against what this app last wrote: still it (or a write of ours
    /// whose answer was lost: the revision `marker` we wrote, round 13; for a draft last written
    /// by an older build, the Message-ID `mid`), changed elsewhere, sent, or gone.
    fn check_draft<'a>(&'a self, _copy: &'a DraftCopy, _mid: &'a str, _marker: Option<&'a str>) -> Call<'a, DraftCheck> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// A copy whose create's answer was lost, found by the revision marker it was written with
    /// (by its Message-ID for an older build's).
    fn find_draft<'a>(&'a self, _mid: &'a str, _marker: Option<&'a str>) -> Call<'a, Option<DraftCopy>> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// The server draft holding a message (a provider draft continued here).
    fn draft_of<'a>(&'a self, _entry: &'a str) -> Call<'a, Option<DraftCopy>> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// Read one message again (round 12): a message recorded as unreadable (Problem with one of
    /// UNREADABLE), on its retry schedule. Ok: the changes that replace it (RemoveEntry first,
    /// then the message as a page would give it). Err with unreadable() still Some: not yet.
    fn reread<'a>(&'a self, _entry: &'a str) -> Call<'a, Vec<Change>> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// RFC 8058's condition for a one-click unsubscribe of `entry` (round 11): a DKIM signature
    /// covering List-Unsubscribe and List-Unsubscribe-Post, verified by the account's own
    /// receiving server (its Authentication-Results at the top, under a hostname this source
    /// trusts). The signing domain, or None (not shown to be so: no one-click).
    fn one_click_check<'a>(&'a self, _entry: &'a str) -> Call<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    /// Before a draft is sent (round 11): was it already sent from another device? `entries`
    /// are the draft's copies on the account as this app last knew them, `mids` the
    /// Message-IDs they carried. None while any copy is still a draft, or when no sent message
    /// carries one of the Message-IDs; else the sent message's entry. `sent`: the Sent folder.
    /// When every copy is gone and no Message-ID matched (a draft begun on a device that wrote
    /// none, sent from there), `looks` are the copies' subject, To and date: a message in Sent
    /// after that date with exactly that subject and those recipients is taken as it, by
    /// resemblance (round 12: the answer's bool is true; the person decides).
    fn sent_elsewhere<'a>(&'a self, _entries: &'a [String], _mids: &'a [String], _looks: &'a [SentLook], _sent: &'a str) -> Call<'a, Option<(String, bool)>> {
        Box::pin(async { Ok(None) })
    }
    /// Delete the provider's copy of a draft once it was sent or discarded here (Gmail
    /// drafts.delete; an IMAP Drafts message flagged deleted and expunged by UID). A draft
    /// already gone is not an error.
    fn delete_draft<'a>(&'a self, _entry: &'a str) -> Call<'a, ()> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// The decoded bytes of any part (an attachment, an inline image) up to `max_bytes`,
    /// written to the sink; `Limit` when larger. Never interprets the bytes.
    fn fetch_part<'a>(&'a self, _request: PartRequest, _sink: &'a mut dyn PartSink) -> Call<'a, PartReceipt> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// The messages in `sent` whose Date is this second (a Unix time): of those that came there
    /// about then, and of the newest, for a copy filed much later. Gone where there is no such folder.
    /// `near`: only those of the minutes around it, where that spares the server work, else none.
    fn sent_at<'a>(&'a self, _date: i64, _sent: &'a str, _near: bool) -> Call<'a, Vec<String>> {
        Box::pin(async { Ok(vec![]) })
    }
    /// The whole message as the provider keeps it (RFC 5322 bytes), read without marking it
    /// read; Limit past `cap` bytes.
    fn raw_message<'a>(&'a self, _entry: &'a str, _cap: usize) -> Call<'a, Vec<u8>> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    fn write_folders(&self) -> Call<'_, Vec<WritableFolder>> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    fn move_witness<'a>(&'a self, _key: &'a str, _dest: &'a str) -> Call<'a, String> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// Witnesses for moving many messages of one folder (by set where the source can).
    fn move_witnesses<'a>(&'a self, keys: &'a [String], dest: &'a str) -> Call<'a, Vec<String>> {
        Box::pin(async move {
            let mut v = vec![];
            for k in keys {
                v.push(self.move_witness(k, dest).await?);
            }
            Ok(v)
        })
    }
    fn locate_move<'a>(
        &'a self,
        _key: &'a str,
        _dest: &'a str,
        _witness: &'a str,
    ) -> Call<'a, MoveLocation> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// Apply a desired action to an exact set of already-bound targets.
    fn apply(&self, operation: BoundOperation) -> Call<'_, ApplyReport>;
    fn probe(&self, _: ProbeRequest) -> Call<'_, Evidence> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    fn search(&self, _: RemoteQuery) -> Call<'_, HitPage> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    fn next_hint(&self, _: HintRequest) -> Call<'_, ChangeHint> {
        Box::pin(async { Err(SourceError::Unsupported) })
    }
    /// Best-effort graceful disconnect (e.g. IMAP LOGOUT) before dropping a session.
    fn close(&self) -> Call<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// The observed base, never the optimistic membership overlay.
pub struct ReplicaEntry {
    /// Where it came in the order messages were first kept here (smaller: earlier).
    pub row: i64,
    pub date_ms: i64,
    /// Where in the provider's change log what is here of it stands (0: not known).
    pub at: u64,
    pub size_estimate: Option<u32>,
    pub id: String,
    pub boxes: Vec<String>,
    pub unread: bool,
    pub starred: bool,
    pub generation: Option<String>,
}
/// A delayed MIME manifest. Only displayable text may carry original bytes and a derivative.
pub struct FetchedPart {
    pub binary:Option<Vec<u8>>,
    pub part: Part,
    pub text: Option<(Vec<u8>, String)>,
}
