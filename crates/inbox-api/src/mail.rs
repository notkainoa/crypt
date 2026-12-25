//! Mail as the store reads it for a client: places, cards, headers, outgoing mail, the facts kept.
use inbox_mail::Draft;
use inbox_source::WritableFolder;
use serde::{Deserialize, Serialize};

/// One attachment larger than this is refused (Gmail's own limit is 25 MB).
pub const ATTACHMENT_LIMIT: u64 = 64 * 1024 * 1024;
/// One file: the same limit as the attachment cache.
pub const FILE_LIMIT: u64 = 64 * 1024 * 1024;
/// Files on one draft.
pub const FILES_PER_DRAFT: usize = 100;
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Count {
    pub total: usize,
    pub unread: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub owner: String,
    pub address: Option<String>,
    pub hue: f32,
    pub filing: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxInfo {
    /// The owning account; empty for a unified scope ("@sent") across every visible account.
    pub account: String,
    /// The scope to pass in `MailScope::Mailbox` and `SubmitMail.scope`.
    pub id: String,
    /// The whole display name ("Projects/Inbox app"); system labels get their usual words.
    pub name: String,
    pub role: String,
    pub count: Count,
    /// The nearest existing ancestor's ID for a nested label or folder ("Projects" for
    /// "Projects/Inbox app"), so a sidebar can nest it. None at the top level.
    pub parent: Option<String>,
    /// What to show under the parent: the name past the parent's own ("Inbox app").
    pub leaf: String,
    /// How many ancestors it has in this directory.
    pub depth: usize,
    /// Not a mailbox people navigate to (Gmail categories, Unread, Important, Chat and other
    /// system labels): leave it out of a sidebar. Its scope still lists.
    pub hidden: bool,
    /// Whether older mail can still arrive here: an empty mailbox is empty for good only
    /// when this is Complete.
    pub backfill: BoxBackfill,
    /// The server won't let it be opened: what is here isn't updated, and `backfill` is Unknown.
    /// A field of its own: an earlier reader passes over it, where another word in `backfill` would
    /// make the whole directory unreadable to it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
    /// The role was assigned by the person (SetMailboxRole), not named by the server.
    pub assigned: bool,
    /// An IMAP folder whose name suggests a role the account has no folder for yet ("sent",
    /// "drafts", "archive", "trash", "junk"): offer to assign it. None otherwise.
    pub suggested_role: Option<String>,
    /// The label's own colour on the provider (Gmail): (background, text), "#rrggbb".
    pub color: Option<(String, String)>,
    /// Round 12: the provider's own count for this place while older mail is still to come
    /// (backfill Pending): `count` is only what has been downloaded so far, this is true from
    /// the pass's first look (Gmail: labels.get threadsTotal and threadsUnread, read at the
    /// pass's start and with the new-mail look; IMAP: the folder's EXISTS and UNSEEN). None
    /// when the place is complete (`count` is true) or the provider gave none. A unified scope
    /// sums its accounts: the provider's figure where a pass runs, the local one elsewhere.
    pub provider: Option<Count>,
    /// What the provider's figures count: "conversations" (Gmail, as `count` does) or
    /// "messages" (IMAP); "mixed" for a unified scope summing both.
    #[serde(default, with = "inbox_domain::statics::opt")]
    pub provider_unit: Option<inbox_domain::statics::Text>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoxBackfill {
    /// Every message the provider has for it is here.
    Complete,
    /// Older mail is still to be fetched.
    Pending,
    /// Not known yet (never synced). (Builds of 24 December 2026 say "Refused" for a folder that
    /// can't be opened: `BoxInfo::refused` now.)
    #[default]
    #[serde(alias = "Refused")]
    Unknown,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub account: String,
    pub id: String,
    pub subject: String,
    pub date: i64,
    pub category: String,
    pub team: bool,
    pub unread: bool,
    pub starred: bool,
    pub attachment: bool,
    pub invite: bool,
    pub messages: usize,
    /// The newest message's sender, as a clean display name (the whole address when the
    /// sender gave no name). Never cut short.
    pub sender: String,
    /// One line of the newest message: whitespace collapsed, no invisible padding or markup.
    pub preview: String,
    /// The newest message's sender address.
    pub sender_address: Option<String>,
    /// How many of the conversation's messages are unread.
    pub unread_count: usize,
    /// A draft belongs to it: a local reply being written, or a provider draft in it.
    pub draft: bool,
    /// Why provider mail is in its bundle (`category`), as short phrases joined by "; ":
    /// "Gmail filed it under Promotions", "per-conversation reply address; [tagged] subject",
    /// "you wrote in it". Empty for demo mail.
    pub basis: String,
    /// Round 12: the account's address the newest message arrived at (as Header.arrived_at:
    /// Delivered-To and the like, then To and Cc); None for mail the account sent, or when it
    /// can't be told.
    pub arrived_at: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    pub address: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileInfo {
    /// The part to pass to Attachment / SaveAttachment.
    pub id: String,
    /// A safe file name: the sender's, cleaned, else one made from the type ("image-2.png").
    pub name: String,
    pub size: u64,
    pub mime: String,
    pub downloadable: bool,
    /// The message's HTML shows it in place (referenced by Content-ID): leave it out of the
    /// attachment list.
    pub inline: bool,
    /// Already fetched: opens and saves offline.
    pub cached: bool,
    /// The type its bytes say, once fetched, when the declared type was generic or wrong.
    pub detected: Option<String>,
    /// `size` is estimated from the encoded size (IMAP, not fetched yet): say "about".
    pub size_estimated: bool,
    /// Over the attachment limit (`attach::ATTACHMENT_LIMIT`, 64 MiB decoded): it cannot be
    /// fetched, so the row is not a button.
    pub too_large: bool,
    /// Once fetched: a calendar file's event (title, start, end, place, organiser, method).
    pub calendar: Option<inbox_mail::facts::CalendarFacts>,
    /// Once fetched: a message file's subject, from and date.
    pub message: Option<inbox_mail::facts::MessageFacts>,
    /// The sender's own file name when `name` (the safe one) differs: show it as written; save
    /// under `name`.
    pub original_name: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Invitation {
    pub title: String,
    pub start: i64,
    pub end: i64,
    pub location: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Header {
    /// A program sent it, and the evidence: "list" (List-Id), "autoSubmitted" (Auto-Submitted
    /// or X-Auto-Response-Suppress), "bulk" (Precedence bulk, list or junk), "noReply" (a
    /// no-reply, notifications or mailer-daemon sender), "category" (Gmail filed it under
    /// Promotions, Social, Updates or Forums). None: nothing says so (a person, as far as the
    /// headers tell).
    #[serde(default, with = "inbox_domain::statics::opt")]
    pub automated: Option<inbox_domain::statics::Text>,
    /// The sender (or their domain) is on the "always show images" list.
    pub images_allowed: bool,
    /// List-Unsubscribe targets and one-click, when the message has them.
    pub unsubscribe: Option<Unsubscribe>,
    /// The message could only be read in part: "headerTooLarge", "unreadableHeader",
    /// "unreadableStructure" or "unreadableMessage". None when it read whole.
    pub problem: Option<String>,
    /// Round 12: the account's address this message arrived at (inbox_mail::arrived_at: the
    /// alias it was delivered or forwarded to before To and Cc). None for mail it sent.
    pub arrived_at: Option<String>,
    pub starred: bool,
    pub size_estimate: Option<u32>,
    pub unread: bool,
    pub parts: Vec<PartMeta>,
    pub mailboxes: Vec<String>,
    pub id: String,
    pub date: i64,
    pub from: Person,
    pub to: Vec<Person>,
    pub cc: Vec<Person>,
    pub preview: String,
    pub quoted: Option<(String, String)>,
    pub invite: Option<Invitation>,
    pub attachments: Vec<FileInfo>,
    pub mime: Option<String>,
    pub fetchable: bool,
    pub text: Option<String>,
    pub clipped: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PartMeta {
    pub id: String,
    pub mime: String,
    pub bytes: u64,
    pub attachment: bool,
    pub cached: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonHit {
    pub name: String,
    pub address: String,
    pub written_to: bool,
    pub last_seen_ms: i64,
    /// Messages the person wrote to them in the last 90 days.
    pub written_recently: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InlineImage {
    pub content_id: String,
    pub mime: String,
    #[serde(with = "crate::bytes")]
    pub bytes: Vec<u8>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HtmlBody {
    pub html: String,
    pub inline_images: Vec<InlineImage>,
    pub legacy_metadata: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageSender {
    /// A lowercased address, or "@domain".
    pub sender: String,
    /// The account it was added from (None: added for every account).
    pub account: Option<String>,
    pub added_ms: i64,
}
/// The label (Gmail) or folder (IMAP) a snoozed conversation waits in.
pub const SNOOZE_LABEL: &str = "Snoozed by Inbox";
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snooze {
    pub a: String,
    pub conversation: String,
    pub until_ms: i64,
    pub at_ms: i64,
    /// The label or folder it waits in (a collection key).
    pub label: String,
    /// "away" (snoozed), "returned" (back in the inbox; kept for its place at the top).
    pub state: String,
    pub returned_ms: Option<i64>,
}
/// One message recorded as one that could not be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub a: String,
    pub entry: String,
    pub reason: String,
    /// Reads tried again so far, and when the next is due (None: not retried, e.g. "encrypted").
    pub tries: i64,
    pub next_ms: Option<i64>,
}
/// An address the person says is theirs on an IMAP account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnAddress {
    pub address: String,
    /// The name their mail from it carries. None: the account's own.
    #[serde(default)]
    pub name: Option<String>,
}
/// An address that may be the person's on an IMAP account, by the account's own mail. Nothing is
/// sent from it until they confirm it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestedAddress {
    pub address: String,
    /// The name their mail from it carries ("" when none was sent from it).
    pub name: String,
    /// Messages in Sent that went from it.
    pub sent: usize,
    /// Messages that came to it alone.
    pub received: usize,
}
/// What the app can say about one address in From.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityFact {
    pub address: String,
    /// None: usable in From. "notVerified": Gmail lists it, not verified (or no longer);
    /// "goneFromAccount": this account had it, Gmail no longer lists it.
    #[serde(default, with = "inbox_domain::statics::opt")]
    pub unusable: Option<inbox_domain::statics::Text>,
    /// The last identities check of this address: when, whether it passed, and what differed.
    pub checked_ms: Option<i64>,
    pub passed: Option<bool>,
    pub why: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsubscribeMail {
    pub to: String,
    pub subject: String,
    pub body: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unsubscribe {
    /// https targets in header order (plain http only for loopback test servers).
    pub https: Vec<String>,
    pub mailto: Vec<UnsubscribeMail>,
    /// RFC 8058: List-Unsubscribe-Post offers one-click and there is an https target. The DKIM
    /// signature RFC 8058 also asks for is not checked.
    pub one_click: bool,
    /// The person already unsubscribed from this sender's list (UTC ms) and how ("oneClick" |
    /// "mail"), remembered across relaunches. None: not yet.
    pub done_ms: Option<i64>,
    pub done_how: Option<String>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum Edit {
    Read(bool),
    Star(bool),
    Archive,
    Trash,
}
/// What an action does, message by message (those of the conversation in the scope it was asked
/// in). On Gmail, Trash and Spam are over every other label: mail in one is in no inbox, whatever
/// labels it has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MailAction {
    Read(bool),
    Star(bool),
    /// Out of the Inbox. Gmail: refused of mail in Trash ("archiveInTrash") or Spam
    /// ("archiveInSpam"), Provider InvalidRequest; nothing is changed. IMAP: to the Archive
    /// folder, from wherever it is.
    Archive,
    /// To Trash; from Spam, out of Spam too. Refused of mail already in Trash ("alreadyInTrash").
    Trash,
    /// true: to Spam (out of the Inbox and Trash). false: to the Inbox (out of Spam and Trash).
    Spam(bool),
    /// A label put on or taken off. Gmail's Inbox put on (Move to Inbox) also takes the mail out
    /// of Trash and Spam, in the same change; one undo puts it all back.
    Label { collection: String, apply: bool },
    /// Out of the Inbox to a label or folder. Gmail: out of Trash and Spam too; to the Inbox
    /// itself it is Label { Inbox, true }.
    Move { collection: String },
}
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct WriteRights {
    pub read: bool,
    pub star: bool,
    pub flag_folders: Vec<WritableFolder>,
    pub archive: Option<String>,
    pub trash: Option<String>,
    pub labels: Vec<String>,
    pub folders: Vec<String>,
    pub upgrade: bool,
    /// Gmail over IMAP, whose folders are labels: the inbox, the one folder Archive takes mail out
    /// of, wherever it was asked.
    #[serde(default)]
    pub archive_from: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionFailure {
    ServerRejected,
    UndoConflict,
    StateConflict,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub reason: Option<ActionFailure>,
    /// The server's own reason for a refusal (state "rejected"): "invalidArgument",
    /// "insufficientPermissions", an IMAP NO's text kind… None otherwise.
    pub detail: Option<String>,
    pub id: i64,
    pub op: i64,
    pub a: String,
    pub entry: String,
    pub thread: String,
    pub verb: String,
    pub dest: String,
    pub state: String,
    pub inverse: Option<i64>,
    pub witness: Option<String>,
    pub undo_requested: bool,
    pub patches: Vec<(String, bool, bool)>,
}
/// Why a message has not gone yet, and when it is tried again (UTC ms).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    /// "held" (the undo window; `next_try_ms` is when it ends), "checking" (it may have gone:
    /// the engine is looking in Sent), "offline", "signIn", "certificate", "serverRefusing", "rateLimited",
    /// "unavailable", "storage" or "other" (the account's trouble kind).
    #[serde(with = "inbox_domain::statics")]
    pub reason: inbox_domain::statics::Text,
    pub next_try_ms: Option<i64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Outgoing {
    /// Not sent yet: why, and when it is tried again. None once accepted, rejected or canceled,
    /// or while it is being handed over.
    pub waiting: Option<Waiting>,
    /// While a large message is being handed over (Gmail resumable upload): bytes the provider
    /// has, of the whole. CancelSend works until they are equal.
    pub progress: Option<(u64, u64)>,
    /// Send later (round 11): the time it was to go (state "scheduled" until then).
    pub scheduled_ms: Option<i64>,
    /// When its time was acted on: at its time while the app ran, later when the Mac was asleep
    /// or the app closed then (sent at its next start: say how late).
    pub released_ms: Option<i64>,
    /// Round 12: the provider's own ID for the message once accepted (Gmail: the sent message's
    /// ID), so a check can read it back from the provider instead of waiting for a sync.
    pub remote_entry: Option<String>,
    pub failure: Option<inbox_source::SendFailure>,
    pub conversation: Option<String>,
    #[serde(with = "crate::drafts")]
    pub draft: Draft,
    pub sender: String,
    pub id: i64,
    pub account: String,
    pub state: String,
    pub due_ms: i64,
    pub mid: String,
    pub filing: String,
    pub check_to: Option<String>,
    pub reply: bool,
    pub confirmed: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutgoingChange {
    pub id: i64,
    pub account: String,
    pub state: String,
    pub filing: String,
    /// During a large send: bytes handed over, of the whole.
    pub progress: Option<(u64, u64)>,
}
/// One row of a Drafts list: a local draft, or a provider draft synced from the server.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftRow {
    /// The account's server has this draft's latest revision (always false for a provider
    /// draft row, which is the server's own).
    pub on_server: bool,
    pub account: String,
    /// The local draft ID (GetDraft/SaveDraftParts), or the provider message ID.
    pub id: String,
    /// True for this app's own drafts; false for a provider draft (read-only, opened as its
    /// conversation).
    pub local: bool,
    /// The local draft's revision; 0 for a provider draft.
    pub revision: i64,
    /// The conversation it belongs to: the replied-to conversation, or the provider draft's.
    pub conversation: Option<String>,
    /// Recipients' display names (To, then Cc), best name first; empty when none yet.
    pub to: Vec<String>,
    pub subject: String,
    /// The authored text, whitespace collapsed, up to 200 characters.
    pub preview: String,
    /// When it was last saved (local) or dated (provider), UTC milliseconds. A local draft
    /// saved before save times were kept is dated when this version first opened the profile.
    pub date: i64,
    /// It may have been sent from elsewhere already (`Draft::went`).
    #[serde(default)]
    pub went: bool,
}
/// What a check found and what was done.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repair {
    pub at_ms: i64,
    /// "indexes": rebuilt from their tables, nothing lost. "rebuilt": a new file from what
    /// could be read.
    pub kind: String,
    /// The tables that couldn't be read whole: (name, kind, rows saved).
    pub tables: Vec<(String, String, u64)>,
    /// The damaged file, kept in the profile folder.
    pub kept: Option<String>,
    /// Mail couldn't all be read: every account syncs again from its server.
    pub resync: bool,
    /// Drafts, outgoing mail, pending changes or account settings couldn't all be read
    /// (the tables are named in `tables`).
    pub precious_lost: bool,
}
