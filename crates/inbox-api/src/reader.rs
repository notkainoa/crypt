//! Reading: messages, files, invitations, and the progress of what is under way.
use crate::{DraftServer, Fault, Header, Key};
use std::path::PathBuf;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentState {
    NotLoaded,
    Loading,
    Loaded,
    Failed(Fault),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnsubscribeHow {
    OneClick,
    Mail,
    /// The list has only a page: the OpenCode server's agent opens it in a browser and finishes it.
    Agent,
}
/// Round 12: one invitation a message carries, with its start and end in the person's local
/// time ("2026-12-03 09:30"; the original zone is in invitation.start.zone).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InvitationFacts {
    pub invitation: inbox_mail::invite::Invitation,
    pub local_start: Option<String>,
    pub local_end: Option<String>,
    /// Round 13: the person's answer, kept (it lasts across restarts); None before one.
    pub answer: Option<KeptAnswer>,
}
/// Round 13: an invitation's answer as kept: what, when, the SEQUENCE it answered, the reply
/// while it is still held (DiscardHeldSend takes it back), and for a later version of the
/// invitation whether it stands (only its words changed) or wants a new answer (changed:
/// "time", "place").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptAnswer {
    pub answer: inbox_mail::invite::Partstat,
    pub at_ms: i64,
    pub sequence: i64,
    pub held: Option<i64>,
    pub stands: bool,
    #[serde(with = "inbox_domain::statics::vec")]
    pub changed: Vec<inbox_domain::statics::Text>,
}
/// Stored RFC message metadata. None for headers not retained by older profiles.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MessageHeaders {
    pub message_id_header: Option<String>,
    pub reply_to: Vec<String>,
    pub list_unsubscribe: Option<String>,
    pub delivered_to: Option<Vec<String>>,
}
/// What the reader can show of a message's text, on or offline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextState {
    /// The display text is here (`header.text`).
    Here,
    /// The message has text that is not downloaded yet: show `header.preview` and offer to
    /// fetch it (offline: say so). `parts_known` is false while even its parts (attachments)
    /// are unknown (Gmail mail synced as metadata only).
    NotFetched { parts_known: bool },
    /// The message has no text part at all (only attachments, or empty).
    NoText,
}
/// A message's text shown only in part.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextCut {
    /// Pass to Attachment or SaveAttachment to fetch the whole text to a file.
    pub part: String,
    pub shown_bytes: u64,
    /// The part's declared size (for IMAP the encoded size).
    pub total_bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReaderMessage {
    /// The text is only the message's beginning (its text part is over the reader's 8 MB
    /// limit: a 50 MB log). Say so beside it and offer the whole text as a file.
    pub text_cut: Option<TextCut>,
    /// The sender's name exactly as the message gave it (`header.from.name`, and the To and
    /// Cc names, are cleaned: stray quotes and "'Name' via List" quoting dropped).
    pub from_raw: String,
    #[serde(default)]
    pub headers: MessageHeaders,
    pub text: TextState,
    pub from_me: bool,
    pub header: Header,
    pub content: ContentState,
    /// schema.org facts in the message's HTML (round 7), inert: read at ingest or by the idle
    /// pass, never followed. Empty until its HTML is here and read.
    pub markup: Vec<Markup>,
    /// The registrable domain that authenticated the message (the receiving server's own
    /// Authentication-Results: DMARC, else aligned DKIM, else aligned SPF). Gmail: Google's
    /// mx.google.com line. IMAP: the server's line when its authserv-id is under the server's
    /// own domain. None: not said, not aligned, or mail synced before round 7.
    pub authenticated_domain: Option<String>,
    /// Round 24: the message looks like someone it isn't (the impostor guard). None for nearly
    /// all mail, on purpose.
    #[serde(default)]
    pub impostor: Option<Impostor>,
}
/// Why a message looks like an impersonation (round 24), read on the server from the people the
/// person writes to and what authenticated the message. Rare on purpose: a false alarm on
/// honest mail teaches people to ignore the line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Impostor {
    /// The sender's name is someone the person writes to, at another address; `usual` is the
    /// address the person last wrote to them at.
    Name { usual: String },
    /// The sender's domain looks like `like` (a domain the person writes to, one of their own,
    /// or a well-known one) without being it.
    Lookalike { domain: String, like: String },
    /// Nothing authenticated it as coming from `domain`, the person has never written to the
    /// sender, and it asks for money (`money`) or for a password or a sign-in (`!money`).
    Unverified { domain: String, money: bool },
}
/// One schema.org fact: a type kept (ViewAction, TrackAction, ConfirmAction, SaveAction, Order,
/// ParcelDelivery, FlightReservation, EventReservation, Invoice), the sender's name for it, its
/// target (https, port 443, a public host name, else None) and the target's registrable domain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Markup {
    pub kind: String,
    pub name: Option<String>,
    pub target: Option<String>,
    pub domain: Option<String>,
    /// The target's domain is the authenticated domain (Some(true)), isn't (Some(false)), or
    /// either is unknown (None). Only Some(true) may ever be offered as a link.
    pub sender_match: Option<bool>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReaderPage {
    /// ReaderTail / ReaderEarlier: the cursor for the messages before this page (pass it to
    /// ReaderEarlier), None when this page starts the conversation. Reader leaves it None.
    pub earlier: Option<String>,
    pub failure: Option<Fault>,
    pub failed: usize,
    pub ready: usize,
    pub start: Option<String>,
    pub focus: Option<String>,
    pub key: Key,
    pub title: String,
    pub revision: u64,
    pub total: usize,
    pub messages: Vec<ReaderMessage>,
    pub next: Option<String>,
    /// Aplos: the conversation's full triage (summary, reader actions, quick replies); None
    /// before triage has anything for it, and from an engine without Aplos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage: Option<crate::triage::ThreadTriage>,
}
/// An attachment's bytes, fetched once into the profile's cache (opened offline after that).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttachmentFile {
    /// Safe file name (the sender's, cleaned, else made from the type).
    pub name: String,
    /// The declared type.
    pub mime: String,
    /// The type the bytes say, when the declared one is generic or wrong.
    pub detected: Option<String>,
    pub bytes: u64,
    /// The cached copy, read-only for the host: copy or hand it to the system to open; the
    /// engine never opens or runs it.
    pub path: PathBuf,
    /// Where SaveAttachment wrote it.
    pub saved_to: Option<PathBuf>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferStage {
    Fetching,
    /// Already in the cache: no network.
    Cached,
    Done,
    Failed,
}
/// Progress of an Attachment or SaveAttachment request. Subscribe before submitting and match
/// `request`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferProgress {
    pub request: u64,
    pub received: u64,
    pub total: Option<u64>,
    pub stage: TransferStage,
}
/// Which version a ResolveDraft keeps. (The other way, "Open the other", is ContinueDraft on the
/// server's version, listed in Drafts as a provider draft while the conflict lasts.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DraftKeep {
    /// This Mac's: saved over the server's copy (or as a new one when it was deleted elsewhere).
    Local,
}
/// A draft's place on the server changed (Engine::subscribe_drafts): Saved, Waiting, a conflict…
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftChange {
    pub id: String,
    pub account: String,
    pub server: DraftServer,
    /// On a conflict (round 11): the other version's message (an entry of the account), to
    /// open it without searching.
    pub other: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckProgress {
    pub request: u64,
    pub action_id: Option<i64>,
    pub state: String,
}
