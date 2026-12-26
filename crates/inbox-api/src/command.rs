//! What a client asks for.
use crate::*;
use std::path::PathBuf;
use zeroize::Zeroizing;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub enum Command {
    RunSendCheck {
        from: String,
        to: String,
        reply: bool,
    },
    RenameAccount {
        account: String,
        name: String,
    },
    People {
        account: Option<String>,
        query: String,
        limit: usize,
    },
    /// Sign in to an account's sending server and keep it once that works. `password` None signs
    /// in with the account's own kept password, which goes only to the account's own server: its
    /// incoming host, the same registrable domain, or the sending server already kept
    /// ("smtpPasswordNeeded" otherwise). A client on another device types the password, and only
    /// to reauthenticate the existing login ("onlyOnTheMac" for any other server, or the first one).
    TestSmtp {
        account: String,
        host: String,
        port: u16,
        tls: Tls,
        user: Option<String>,
        password: Option<Zeroizing<String>>,
        sent: Option<String>,
        append: bool,
    },
    BeginSendCheck {
        from: String,
        to: String,
        reply: bool,
    },
    ConfirmSendCheck(i64),
    DriveOutgoing(i64),
    RetrySend(i64),
    BeginDraft {
        from: Option<String>,
        account: String,
        mode: ComposeMode,
        parent: Option<String>,
        /// The client's own uuid for the draft: asked again with it, the same draft.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// Its words come from a draft that was sent from elsewhere (`Draft::went`). Only with an `id`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        went: bool,
    },
    /// A draft the client carries: made under its id when there is none, replaced when
    /// `revision` is not older than the one here. Answers `Draft` with the stored revision.
    PutDraft {
        /// A uuid, the client's own.
        id: String,
        account: String,
        mode: ComposeMode,
        parent: Option<String>,
        from: Option<String>,
        revision: i64,
        fields: DraftFields,
        quote: String,
        /// As in `BeginDraft`: said again, for this may be another server than the one that knew it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        went: bool,
    },
    /// The servers this mail is on. Answers `Mesh`; over a socket the connection also hears each
    /// change from then on (ServerMessage::Mesh).
    Mesh,
    /// Connect to an OpenCode server and sort new mail with one of its models. With no `address`,
    /// this Mac's own OpenCode: its registration is read again now, and `password` is ignored.
    /// Otherwise the address and password typed in Settings, kept in the credential store once
    /// they work. Answers `OpenCode`, with `problem` set and nothing connected when it refuses.
    ConnectOpenCode {
        address: Option<String>,
        password: Option<Zeroizing<String>>,
    },
    /// Start this Mac's own OpenCode with its own command (`opencode service start`), as the person
    /// asked, then connect to it. Answers as `ConnectOpenCode` does.
    StartOpenCode,
    /// Stop sorting new mail with OpenCode at once, and drop the verdicts kept here.
    DisconnectOpenCode,
    /// How OpenCode stands here: connected or not, the model in use, and those the server offers.
    OpenCodeStatus,
    /// Sort new mail with this model, one of those the server offered.
    SetOpenCodeModel {
        provider: String,
        id: String,
    },
    /// Continue a provider draft (a DraftRow with local false) as this app's own draft:
    /// its recipients, subject and text, replying where it replied. Answers `Answer::Draft`;
    /// asking again returns the same draft. While it exists the provider draft leaves
    /// DraftRows; once it is sent (and the provider accepts it) or discarded (after the
    /// undo window) the provider's copy is deleted and its row goes. Needs mail writes.
    /// "hydrate original first" (Invalid) when the draft's text is not downloaded yet.
    ContinueDraft {
        account: String,
        entry: String,
    },
    /// Delete now the provider copies of continued drafts that are due (normally done after
    /// each sync round and accepted send). Answers `Answer::Action(n)`, how many went.
    CleanDrafts(String),
    /// Unsubscribe from a list a message came through (its `header.unsubscribe`): OneClick
    /// POSTs RFC 8058's "List-Unsubscribe=One-Click" to the first https target and answers
    /// `Configured` (a non-2xx answer is Provider "unsubscribeRefused"); Mail sends to the first
    /// mailto target through the normal hold and Undo, and answers `Submission`. Agent hands the
    /// first https target (one-click's rule for where it may point) and the account's address to
    /// the connected OpenCode server's agent, which opens the page in a browser and finishes it;
    /// it needs OpenCode connected (Permission "openCodeOff"), and answers
    /// `Configured` once the agent says it is done, else Provider Refused "unsubscribeSignIn",
    /// "unsubscribeNoBrowser" or "unsubscribeAgentFailed", or, the AI turned off meanwhile,
    /// "unsubscribeOff" (nothing was done) or "unsubscribeStopped"; or Unavailable "openCodeAway".
    /// One run a page at a time (another while it runs: Busy).
    Unsubscribe {
        key: Key,
        message: String,
        how: UnsubscribeHow,
    },
    /// Attach a file: the engine copies it into the profile now (64 MiB a file, 100 files a
    /// draft, 2 GiB of copies in all), so a file moved or edited later changes nothing sent. A
    /// new revision. Answers `Attached`; Provider Limit "attachmentTooLarge",
    /// "tooManyAttachments" or "diskFull"; Provider "fileUnreadable".
    AttachFile {
        draft: String,
        path: PathBuf,
        name: String,
        mime: Option<String>,
    },
    /// The same for bytes with no file of their own (a pasted picture).
    AttachBytes {
        draft: String,
        name: String,
        mime: String,
        #[serde(with = "crate::bytes")]
        bytes: Vec<u8>,
        /// The client's own uuid for the file: asked again with it, the same file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// A message's file (a forward's): from the attachment cache, else fetched once. Answers
    /// `Attached` at once with the row Fetching; it turns Ready (or Failed) when the copy is
    /// taken, the draft changing without a new revision. Offline when it can't be had now.
    AttachPart {
        draft: String,
        key: Key,
        message: String,
        part: String,
    },
    /// A file another draft holds (`DraftAttachment.id`), put on this draft too: how a message begun
    /// again (From changed to another account, or edited after it may have been sent) keeps its
    /// files. That draft may have been discarded in the last ten seconds, or be a message not sent
    /// yet or that may have been. A new revision; answers `Attached`. Stale when no draft holds it.
    AttachCopy {
        draft: String,
        file: String,
    },
    /// Take a file off a draft (a new revision). Answers `Draft`.
    RemoveAttachment {
        draft: String,
        id: String,
    },
    /// The person's order, every file's id once (a new revision). Answers `Draft`.
    ReorderAttachments {
        draft: String,
        ids: Vec<String>,
    },
    /// Save messages as .eml files in `dir` (an existing folder), for drag-out and Share: the
    /// provider's own bytes (Gmail raw, IMAP BODY.PEEK[]), nothing marked read. `message`: one
    /// message; None: every message of the conversation but one's own drafts. Names are the subject and date, made
    /// safe and unique. Answers `Files` with the paths, in the conversation's order.
    ExportMessages {
        key: Key,
        message: Option<String>,
        dir: PathBuf,
    },
    /// Gmail: a new label ("A/B" nests it under A). Answers `Label { undo, label }`. Gmail only
    /// (Provider "labelsGmailOnly" elsewhere); needs the account's changes allowed.
    CreateLabel {
        account: String,
        name: String,
    },
    /// Gmail: rename a label; labels nested under it move with it. Answers `Label`.
    RenameLabel {
        account: String,
        label: String,
        name: String,
    },
    /// Gmail: delete a label. Its conversations lose only this label (ask LabelImpact first to
    /// say how many, and how many it leaves in no mailbox but All Mail). Answers `Label`.
    DeleteLabel {
        account: String,
        label: String,
    },
    /// What deleting a label would do. Answers `LabelImpact`.
    LabelImpact {
        account: String,
        label: String,
    },
    /// Undo a CreateLabel, RenameLabel or DeleteLabel by its `undo` (a deleted label is made
    /// again, with a new id, and put back on the messages that had it). Answers `Label`.
    UndoLabel(i64),
    /// The repair reported in DirectoryPage.repaired was read. Answers `Configured`.
    DismissRepair,
    /// How to add an address: provider, sign-in, IMAP and SMTP servers (docs/engine.md "Adding
    /// an account"). Answers `Discovered` within 2 seconds; offline at once.
    Discover {
        address: String,
    },
    /// Discover, and for a Google address which of the person's clients would fit (an internal
    /// client of its organisation, then external ones; none: say a client is needed). Answers
    /// DiscoveredAccount. (Discover itself is unchanged: the app builds a Discovery itself.)
    DiscoverAccount {
        address: String,
    },
    /// Add a Google OAuth client (round 8). Checked first: answers GoogleClientAdded, or
    /// GoogleClientChecked with the problem (nothing added), or GoogleClientExists { name } (the
    /// same client is there already). `domain`: an internal client's organisation.
    AddGoogleClient {
        name: String,
        source: GoogleClientSource,
        domain: Option<String>,
        api_base: Option<String>,
    },
    /// Answers GoogleClients.
    ListGoogleClients,
    /// Round 13: every sign-in client in one list: Google's clients and Microsoft's app
    /// registrations. Answers SignInClients. RenameGoogleClient and RemoveGoogleClient take
    /// either kind's id or name (a Microsoft registration's removal is refused with
    /// GoogleClientInUse while an account signs in with it).
    SignInClients,
    /// Answers Configured; Stale when there's no such client; Invalid when the name is empty
    /// or taken.
    RenameGoogleClient {
        client: String,
        name: String,
    },
    /// Answers Removed, or GoogleClientInUse { accounts } (nothing removed: move or remove
    /// those accounts first). Its credential-store item goes with it.
    RemoveGoogleClient {
        client: String,
    },
    /// What can be told before any browser opens: the ID's form, the file's type, and Google's
    /// token endpoint's view of the client and secret. Answers GoogleClientChecked.
    CheckGoogleClient {
        client: ClientToCheck,
        api_base: Option<String>,
    },
    /// Sign a Google account in again with another of the person's clients: a new consent on
    /// Google's page (said as such), the same as adding. Answers Connected/ConnectedReadOnly; the
    /// account keeps its mail.
    MoveGoogleAccount {
        account: String,
        client: String,
        paste: bool,
    },
    /// Round 10: adopt every configuration file's client now, as the app's start does
    /// (inboxctl account adopt). Answers Configured at once; each account's
    /// `client_adoption` then says how it went (None once done).
    AdoptClients,
    /// Round 12: an identities check's result for one address (inboxctl delivery-check):
    /// passed, or what differed (no message content). Answers Configured.
    NoteIdentityCheck { account: String, address: String, passed: bool, why: Option<String> },
    /// Round 12: Gmail's send-as list read now (as a sync does when it is 15 minutes old).
    /// Answers Count (the addresses listed).
    RefreshIdentities(String),
    /// Round 12 tooling (delivery and identities checks): read these Gmail messages, and every
    /// one carrying this Message-ID, from Gmail now, as it has them (labels, thread), without
    /// waiting for a sync. Answers Count (messages found). Gmail only ("lookUpGmailOnly").
    LookUpMessages { account: String, mid: Option<String>, entries: Vec<String> },
    /// Round 12 tooling (a check's cleanup): move exactly these messages to Trash, never the
    /// rest of their conversations. Answers Count (messages queued).
    TrashMessages { account: String, entries: Vec<String> },
    /// Round 12: the calendar invitations a message carries (its text/calendar parts and .ics
    /// files, read from its original bytes; nothing marked read). Answers Invitations.
    Invitation { key: Key, message: String },
    /// Round 12: answer an invitation (Accepted, Tentative or Declined): an iMIP REPLY to its
    /// organiser from the address it names, through the normal send (hold and undo).
    /// Refused "notInvited" when it names none of the account's addresses. Answers Submission.
    /// A series and a moved date of it share a uid in one message: `instance`, as
    /// `InvitationFacts.instance` gave it, says which is answered (None: the first with that uid).
    /// An empty uid, from someone who answers before the file is read: the one still open. Refused
    /// "invitationSeveral" when there is more than one.
    RespondInvitation {
        key: Key,
        message: String,
        uid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance: Option<String>,
        answer: InvitationAnswer,
    },
    /// Round 13: check the account against the provider's own counts now (its Inbox).
    /// Answers StepChecked; refused (Stale) while changes are still to reach the provider.
    CheckStep { account: String },
    /// Round 13 tooling (inboxctl provider-facts): how an IMAP or Microsoft account's servers
    /// behave, read without changing anything: capabilities, folders and their attributes,
    /// APPENDLIMIT, MOVE and UIDPLUS on a UID that doesn't exist, the exact words of a refused
    /// sign-in (one wrong attempt each, IMAP and SMTP), the token endpoint's refusal codes
    /// (Microsoft), and what this profile knows of Sent filing. Nothing is sent, moved or written;
    /// no address but the account's own domain (as *@domain). Answers ProviderFacts.
    ProviderFacts { account: String },
    /// Round 12: the address new mail from this account starts from, chosen in Inbox (Some:
    /// one of its verified send-as addresses; refused fromNotVerified otherwise), or back to the
    /// provider's own default (None). Gmail's own setting is not changed. Answers Configured.
    SetDefaultFrom { account: String, address: Option<String> },
    /// The person says which addresses are theirs on this IMAP account (aliases, or ones on their
    /// own domain that arrive in the same mailbox), all or none. One confirmed is in From, it is
    /// "me" everywhere, and mail that came to it is answered from it; mail never goes from one they
    /// haven't confirmed. One dropped isn't theirs, or no longer: out of From, and never suggested
    /// again. The account's first address is SetImapIdentity's. Refused: of a Google account, whose
    /// list is Google's; "fromRewritten", where the server sends every message from the sign-in
    /// address (Gmail with an app password); "addressElsewhere", for an address that is another
    /// account here. Answers Configured.
    ChangeAddresses { account: String, confirm: Vec<crate::mail::OwnAddress>, drop: Vec<String> },
    /// Addresses that look like the person's on this IMAP account, by its own mail, the likeliest
    /// first: they decide (ChangeAddresses). Answers SuggestedAddresses.
    SuggestedAddresses { account: String },
    /// The same, asked of the account's server: the address lines of its newest mail in Sent and the
    /// inbox, for an account just added, whose mail isn't here yet. Answers SuggestedAddresses with
    /// what has come within `within_ms` (at most 15 s), nothing included; a server that is asked
    /// already isn't asked twice.
    LookForAddresses { account: String, within_ms: u32 },
    /// Round 12: send a message refused as MaybeSentElsewhere anyway (the person chose to):
    /// held again, its resemblance check off. Answers Submission.
    SendAnyway(i64),
    /// Round 12: messages recorded as ones that could not be read (one account, or all), with
    /// their reason and retry schedule. Answers Unreadable.
    Unreadable(Option<String>),
    /// Round 12: read every such message again now (one account, or all); answers Count (how
    /// many could be read, or were gone) when the reads end.
    RetryUnreadable(Option<String>),
    /// Round 11: snooze a conversation until `until_ms` (it leaves the inbox for the app's own
    /// label or folder, "Snoozed by Inbox"; back at that time, unread, at the top). Answers
    /// Action (the move) or NoChange. IMAP: the server needs that folder ("snoozeFolderMissing").
    Snooze {
        key: Key,
        until_ms: i64,
        /// What the person saw of them (`Shown`): one that unread mail came to since is left alone.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        seen: Vec<Shown>,
    },
    /// Round 11: back to the inbox now (as read as it was). Answers Configured.
    Unsnooze(Key),
    /// Round 11: snoozed conversations (one account, or all). Answers Snoozes.
    Snoozes(Option<String>),
    /// Round 11: send a draft later, at `at_ms` (at least 10 s ahead): held in the outbox in state
    /// "scheduled" (Outgoing.scheduled_ms; waiting reason "scheduled"), sent when its time comes
    /// while the app runs, else at its next start (Outgoing.released_ms says when). UndoSend
    /// takes it back to a draft until then. Answers Submission.
    SendLater { id: String, revision: i64, at_ms: i64 },
    /// Round 11: another time for a scheduled message. Answers Submission.
    Reschedule { op: i64, at_ms: i64 },
    /// Round 11 tooling: do now what is due (snoozes back, scheduled sends released), as the
    /// app's timer does. Answers Count.
    LaterNow,
    /// Round 11: adopt one account's configuration-file client now, with keychain prompts
    /// allowed, because the person asked (client_adoption held as keychainWouldAsk: "Try again"
    /// pressed). macOS may ask about the account's sign-in item once: Always Allow lets later
    /// reads go without asking; Allow is enough for this adoption. Answers Configured when the
    /// account names the client, or the reason it is held (Provider Permission).
    AdoptClientNow { account: String },
    /// Round 10: revoke at Google the sign-in an account had with its previous client
    /// (Account.old_grant), then forget it. Answers Configured; Offline keeps the offer.
    RevokeOldGrant { account: String },
    /// Round 10: forget the previous client's sign-in without revoking it (it stays valid at
    /// Google until the person removes it there). Answers Configured.
    KeepOldGrant { account: String },
    /// Diagnostics, read-only, Gmail: read one message's metadata (20 units) at rising paces
    /// (100, 150, 250, 400 units a second, up to `max_units_per_s`), past the app's own
    /// scheduler, and stop at Google's first rate-limit answer. Finds the quota the project
    /// really gets. Answers `QuotaProbed`.
    QuotaProbe {
        account: String,
        max_units_per_s: u32,
    },
    /// Stop a send while it is being handed over (a Gmail message over 4 MB goes up in
    /// chunks; `Outgoing.progress` shows how far). Nothing is sent and the message becomes a
    /// draft again (its Outgoing turns "canceled"). Provider "cancelTooLate" once the provider has
    /// it all, or for a send that isn't uploading. Answers `Action(0)`.
    CancelSend(i64),
    /// The "always show images" senders, newest first. Answers `ImageSenders`.
    ImageSenders,
    /// Always show images from a sender: an address ("Ann <ann@x.com>" works) or a domain
    /// ("@x.com" or "x.com"); `account` is where it was chosen. `added_ms` puts back a removed
    /// entry with its old time (undo); None is now. Answers `ImageSenders` with the new list.
    AllowImages {
        sender: String,
        account: Option<String>,
        added_ms: Option<i64>,
    },
    /// Stop showing a sender's images. Answers `ImageSenders`; the removed entry is not in it,
    /// so keep it to undo with AllowImages.
    ForbidImages(String),
    /// Persist whether remote images load automatically for ordinary mail (Settings › Images),
    /// so arrival-time image prefetching follows the user's current choice. Answers `Configured`.
    SetAutoImages(bool),
    /// Pin or unpin one or more conversations to the top of their inbox/split. Answers
    /// `Action(op)` (undoable via `UndoPin(op)` or `UndoMail(op)`) or `NoChange`.
    Pin {
        keys: Vec<Key>,
        on: bool,
    },
    /// Undo a previous `Pin` action by its op id. Answers `Configured`.
    UndoPin(i64),
    /// List all pinned conversations. Answers `Pinned`.
    Pinned,
    /// Mark or unmark a conversation as watched (always notifies on new replies). Answers `Configured`.
    WatchThread {
        key: Key,
        on: bool,
    },
    /// List all watched conversations. Answers `Watched`.
    WatchedThreads,
    /// Persist whether expired (15+ min old, untouched) sign-in code emails are auto-archived.
    SetAutoArchiveSignin(bool),
    /// Run one sweep of expired untouched sign-in code emails now (when enabled). Answers `Count`.
    SweepExpiredSignin,
    /// The choices the person's devices share (`choices`), as the service keeps them; one never
    /// changed has its usual value. Answers `SharedChoices`; an engine without a service `Invalid`.
    SharedChoices,
    /// Change some of them, taken whole or not at all: a field that isn't one of them, or a wrong value,
    /// is `Invalid`. The desktop app and every other client follow. Answers `Configured`.
    ChangeSharedChoices { changes: crate::choices::SharedChanges },
    /// Name which IMAP folder is the account's "sent", "drafts", "archive", "trash" or "junk"
    /// (mailbox None clears it), for servers without SPECIAL-USE. Sending files into the Sent
    /// folder, Drafts lists the Drafts folder, Archive and Trash become the write policy's
    /// defaults. The directory shows `assigned` and, for unassigned folders, `suggested_role`.
    /// Answers `Answer::Configured`.
    SetMailboxRole {
        account: String,
        role: String,
        mailbox: Option<String>,
    },
    SaveDraftParts {
        id: String,
        revision: i64,
        fields: DraftFields,
        quote: String,
        from: Option<String>,
    },
    UndoDiscardDraft {
        id: String,
        revision: i64,
    },
    SaveDraft {
        from: Option<String>,
        id: String,
        revision: i64,
        fields: DraftFields,
    },
    GetDraft(String),
    ListDrafts(String),
    /// Fetch one part's bytes (FileInfo.id) into the profile's cache, or answer from the cache
    /// with no network. Answers `Answer::Attachment`. Refusals are typed: `Fault::Provider`
    /// with kind Limit and reason "attachmentTooLarge" over 64 MiB, kind Permission and
    /// "attachmentUnavailable" for demo mail, `Offline` when not fetched and offline,
    /// `Stale` when the message or part is gone, or when cancelled.
    Attachment {
        key: Key,
        message: String,
        part: String,
    },
    /// Attachment, then copy to `to` (written beside it and renamed into place). An existing
    /// file is refused with kind InvalidRequest and reason "fileExists" unless `overwrite`.
    SaveAttachment {
        key: Key,
        message: String,
        part: String,
        to: PathBuf,
        overwrite: bool,
    },
    /// Stop an Attachment or SaveAttachment request by its ID; it answers `Err(Stale)`.
    CancelAttachment {
        request: u64,
    },
    /// A Drafts list: local drafts and provider drafts, newest first, for one account or every
    /// visible account (None). A local read. Answers `Answer::DraftRows`.
    DraftRows {
        account: Option<String>,
        limit: usize,
    },
    DiscardDraft {
        id: String,
        revision: i64,
    },
    SendDraft {
        id: String,
        revision: i64,
    },
    UndoSend(i64),
    /// Round 13: take a held send back without leaving a draft to edit (an invitation's answer
    /// taken back: the invitation offers its answers again). Answers Undone; Stale when its hold
    /// has ended.
    DiscardHeldSend(i64),
    Outgoing(i64),
    ListOutgoing(String),

    ConfigureImapWrites {
        account: String,
        archive: Option<String>,
        trash: Option<String>,
    },
    /// One action on a conversation's messages in `scope`. Answers `Action(op)`, or NoChange
    /// when every one of them is already as asked. An action that isn't one for where they all
    /// are (MailAction) is refused, Provider InvalidRequest: "archiveInTrash", "archiveInSpam",
    /// "alreadyInTrash". SubmitMailAll and SubmitMailKeys leave those out of `conversations`, and
    /// refuse when nothing else is left. With mail in it that `seen` doesn't have: "cameMeanwhile". Stale at any
    /// `revision` but the engine's newest, unless `seen` says what was seen of it.
    SubmitMail {
        key: Key,
        scope: String,
        revision: u64,
        action: MailAction,
        /// What the person saw of them (`Shown`): one that unread mail came to since is left alone.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        seen: Vec<Shown>,
    },
    UndoMail(i64),
    /// One action on every conversation in a mailbox ("Select all 3,214 in Inbox", then Archive),
    /// as the engine has them now, less `except`. One write group per account, bundled: one
    /// UndoMail of the answered op undoes them all. Answers `Bulk { op, conversations }`, or
    /// NoChange when nothing would change.
    SubmitMailAll {
        scope: String,
        revision: u64,
        action: MailAction,
        except: Vec<Key>,
    },
    /// One action on hand-picked conversations or search results, the same way as SubmitMailAll
    /// (one write group per account, bundled, durable before the answer; one UndoMail undoes
    /// them all). `scope` is where they were picked (the list's or search's scope: it says which
    /// messages of each conversation the action takes). Answers `Bulk` or NoChange. Those `seen` says have
    /// got mail since are in the answer's `left`; when that is all of them, "cameMeanwhile".
    SubmitMailKeys {
        scope: String,
        revision: u64,
        action: MailAction,
        keys: Vec<Key>,
        /// What the person saw of them (`Shown`): one that unread mail came to since is left alone.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        seen: Vec<Shown>,
    },
    /// One action on up to 500 conversations in one durable transaction. All changed
    /// conversations share one undo operation (bundled across accounts). `action: None`
    /// moves each conversation to its account's own inbox. With preview, only count and
    /// describe existing targets, without enqueueing anything.
    SubmitMailBatch {
        #[serde(default)]
        preview: bool,
        scope: String,
        conversations: Vec<String>,
        action: Option<MailAction>,
        /// What the caller saw of these conversations (`Shown`): any with newer unread mail is
        /// left alone (`Failed(cameMeanwhile)`), and Read(true) leaves newer unread replies unread.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        seen: Vec<Shown>,
    },
    MailReceipt(i64),
    /// How an action went, over its whole bundle (every account): "Undone for 2,381; 19 had
    /// changed elsewhere". Answers `ActionSummary`.
    MailSummary(i64),
    /// A bundled action's parts, one per account (SubmitMailAll / SubmitMailKeys over several
    /// accounts): each account's op, its conversations, and how it went. Answers `BulkParts`.
    BulkParts(i64),
    /// How much mail in the account's Sent is from each of its addresses (send-as included):
    /// Settings orders signatures by the one in use most. Answers `SentCounts`.
    SentCounts {
        account: String,
    },
    PrepareImap {
        connection: ImapInput,
        identity: Option<MailIdentity>,
    },
    AddPrepared(TestedImap),
    DiscardPrepared(TestedImap),
    /// A new password for an account that is here. `outgoing`: whether its outgoing server's own was asked
    /// for (Stale where that has none any more), or the account's. Left out (an older window, the iPhone),
    /// it's the one the account's trouble asks for just then.
    SetImapPassword {
        account: String,
        password: Zeroizing<String>,
        #[serde(default)]
        outgoing: Option<bool>,
    },
    Directory,
    View(ViewQuery),
    InboxSplits { mailbox: String, saved: Vec<SavedSplit>, read: SplitRead },
    StackPreview {
        view: ViewQuery,
        stack: String,
        limit: usize,
    },
    /// The command menu's six best matches. Prefer SearchMail.
    Search(String),
    /// Mail search: words (the last one matched as a prefix while typing), "phrases", and
    /// from:, to:, subject:, has:attachment, is:unread|read|starred|unstarred, in:NAME|role,
    /// before:/after:YYYY-MM-DD, older_than:/newer_than:N(d|w|m|y). `scope` is a list scope
    /// ("@live" for everything but spam and trash, any mailbox ID or unified ID) or
    /// "@everywhere". Answers `Answer::SearchPage`; continue with `after = page.next`.
    SearchMail {
        text: String,
        scope: String,
        limit: usize,
        after: Option<String>,
    },
    /// Query Gmail or IMAP for mail not downloaded or indexed on this Mac.
    /// Merge ServerSearch with the local results by account and entry identity.
    SearchServer {
        text: String,
        scope: String,
        limit: usize,
    },
    SearchMessages {
        text: String, scope: String, remote_hits: Vec<Key>, after: Option<(i64, String, String)>,
        limit: usize, conversations: bool, split: Option<String>, saved: Vec<SavedSplit>,
    },
    WatchEvents { after: i64, limit: usize, account: Option<String>, types: Vec<String> },
    Locate(String),
    Reader {
        key: Key,
        after: Option<String>,
    },
    /// What changed in one mailbox's rows since a revision (a Changed notice's or a page's),
    /// so a list can patch rows in place instead of reloading. Answers `Changes`.
    ListChanges {
        scope: String,
        since: u64,
        limit: usize,
    },
    /// Find in one conversation: words and "phrases" (from: marks the sender only). Answers
    /// `ConversationMatches`: the messages that match, oldest first.
    FindInConversation {
        key: Key,
        text: String,
    },
    /// Which of these conversations (up to 500) a search finds, wherever they are filed: every one,
    /// however many it finds in all (SearchMail's own pages end at 1,000). A local read. Answers
    /// `FoundAmong`.
    FoundAmong {
        text: String,
        keys: Vec<Key>,
    },
    /// Computed mail triage for one agent page (up to 200 conversation keys).
    ConversationTriage { keys: Vec<Key> },
    /// Some conversations' rows as a mailbox shows them (up to 500; ones not in it are left
    /// out). Answers `Summaries`.
    Summaries {
        scope: String,
        keys: Vec<Key>,
    },
    /// Conversations per local month in a mailbox, newest first, for a date bubble on the
    /// scroll bar. Answers `MonthCounts`.
    MonthCounts {
        scope: String,
    },
    /// A long conversation from its end: the newest 50 messages, `earlier` set when more come
    /// before. Answers `Reader`.
    ReaderTail {
        key: Key,
    },
    /// The 200 messages before `before` (a page's `earlier`). Answers `Reader`.
    ReaderEarlier {
        key: Key,
        before: String,
    },
    /// Reader and RichBody in one read (a cold open was two round trips): the page, and the
    /// formatted bodies of `bodies`, or with None of the messages the reader unfolds at first
    /// (the unread and the newest). Answers `ReaderWithBodies`. Bodies that together would be too
    /// large for one answer are left out of it: ask for each with `RichBody`.
    ReaderWithBodies {
        key: Key,
        after: Option<String>,
        bodies: Option<Vec<String>>,
        /// Speculative read-ahead: runs on the background WAL reader so long threads never block
        /// interactive tab switches or user-initiated reader opens.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        passive: bool,
    },
    Hydrate {
        key: Key,
        message: String,
    },
    /// A message's HTML body part as stored (transfer-decoded, in its own charset), once its
    /// text is fetched. A local read; answers `Answer::Body(None)` for mail without one.
    RichBody {
        key: Key,
        message: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        passive: bool,
    },
    Body {
        key: Key,
        message: String,
    },
    Test(AccountInput),
    Add(AccountInput),
    Remove(String),
    Sync(String),
    /// Look for new mail now: one account, or every account (None). Clears the backoff, so a
    /// failing account tries again at once ("Try now"); call it from "Check for New Mail" and
    /// after a wake. (Window activation is `SetForeground(true)`, which has its own quick look.)
    /// Answers `Configured` at once; results arrive as usual.
    CheckNow(Option<String>),
    /// What arrived since `after` (a seq from an earlier page; 0 for all kept): messages that
    /// came in after their account was first caught up, still unread and in an inbox, never
    /// the person's own, oldest first. For notifications and an "n new" pill: keep `last` and
    /// ask again with it. Answers `Answer::Arrivals`.
    NewMail {
        after: i64,
        limit: usize,
        /// Notification consumers wait briefly for newly delivered messages to be local.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        for_notification: bool,
    },
    /// Whether a window of the app is active. While it is, new mail is checked every 15 s
    /// (Gmail: one history.list, 2 quota units; IMAP without IDLE: one sync round); otherwise
    /// at the poll interval (60 s). IMAP servers with IDLE report new mail as it arrives.
    /// Coming forward (false to true) has a quick look for new mail on each account that hasn't
    /// finished one in the last 15 s and has none under way: Gmail one history.list, IMAP the
    /// inbox's new UIDs on a connection of its own (and IDLE set up again if it went). No backoff
    /// is cleared; the network coming back (`NetworkChanged` from Offline) looks the same way.
    SetForeground(bool),
    CheckNew(String),
    NetworkChanged(NetworkPath),
    /// Legacy unaddressed close: cannot safely identify an open. Returns NoChange.
    CloseReader,
    /// The request ID returned by submit(Open). A superseded close returns NoChange.
    CloseReaderFor {
        open: u64,
    },
    SetImapIdentity {
        account: String,
        identity: MailIdentity,
    },
    VisibleScope {
        account: String,
        scope: String,
    },
    /// An account's conversations on screen and the next screenful, in order (at most 200): their
    /// list previews are read first, and on an expensive or constrained network only theirs. One
    /// sorted elsewhere meanwhile keeps its place until it is no longer among them, so a row never
    /// moves from under the pointer: say an empty list when the list is left.
    RowsInView {
        account: String,
        conversations: Vec<String>,
    },
    SyncPages {
        account: String,
        max_pages: usize,
    },
    CompareGoogleStar {
        account: String,
        message: String,
    },
    StarGoogleMessage {
        account: String,
        message: String,
    },
    DisableGoogleWrites {
        account: String,
    },
    /// On a metered or Low Data Mode path, download older mail and fetch ahead anyway, for this
    /// session only (until `on: false` or the engine stops). Answer: Configured.
    DownloadAnyway {
        on: bool,
    },
    AuthorizeGoogleModify {
        account: String,
        paste: bool,
    },
    CancelGoogle {
        request: u64,
    },
    /// The composer closed or the draft was set aside: save it to the account now (Gmail that
    /// allows changes; IMAP with writes), not after its quiet. Answers Configured.
    FlushDraft {
        id: String,
    },
    /// "Keep this one": a draft changed or deleted elsewhere is saved over the server's copy
    /// (or as a new one). Answers Configured; Stale when there is nothing to resolve.
    ResolveDraft {
        id: String,
        keep: DraftKeep,
    },
    /// Keep the account of a SignedInAs answer. Answers Connected or ConnectedReadOnly.
    KeepSignIn {
        request: u64,
    },
    GoogleRedirect {
        request: u64,
        url: Zeroizing<String>,
    },
    Probe(Key),
    Open {
        key: Key,
        view: ViewQuery,
        revision: u64,
    },
    Act {
        target: Target,
        view: ViewQuery,
        revision: u64,
        edit: Edit,
        /// What the person saw of them (`Shown`): one that unread mail came to since is left alone.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        seen: Vec<Shown>,
    },
    Undo(i64),
    /// "Remind me if no reply": back to the inbox at `until_ms` (at least a minute ahead), unread
    /// and at the top, unless someone else writes in the conversation first. Gmail accounts only
    /// (Invalid elsewhere). One per conversation (or draft): setting it again moves it. Answers
    /// Configured.
    FollowUp { target: crate::followup::FollowTarget, until_ms: i64 },
    /// Not anymore: the follow-up (waiting or returned) is forgotten. Answers Configured.
    Unfollow(crate::followup::FollowTarget),
    /// Follow-ups waiting and returned (one account, or all). Answers FollowUps.
    FollowUps(Option<String>),
    /// Mute a conversation (on), or not anymore: its later replies stay out of the inbox unless
    /// they're to the person alone. It isn't moved by this (the app marks it done with its own
    /// action); undoing that action within moments unmutes it. Answers Configured.
    Mute { key: Key, on: bool },
    /// Block a sender's address (on), or not anymore: their new mail goes to Trash, on every
    /// account. `from`: the conversation it was done from (undoing that conversation's action
    /// within moments unblocks). Answers Configured.
    Block { address: String, name: String, on: bool, from: Option<Key> },
    /// Muted conversations and blocked senders. Answers Quiet.
    Quiet,
    /// Knowing the mail (know.rs): a question asked of it.
    Know(crate::know::Know),
    /// Write a message in the person's own voice with OpenCode's default model, once Settings ›
    /// OpenCode is connected: the conversation (up to the message replied to), a few messages
    /// the person sent (to the same people first, then ones like this) as examples of how they
    /// write, and `draft` rewritten as `instruction` asks when they're given. Never sends and
    /// never saves: the app puts the words in its own draft. Answers `Written`, with `problem`
    /// set and no words when OpenCode is off, away or at its limit.
    WriteDraft {
        account: String,
        /// The conversation replied to; None for a new message, written from `instruction` and
        /// the examples alone.
        conversation: Option<String>,
        /// The message replied to; the conversation's newest when None.
        message: Option<String>,
        /// Who it goes to (addresses): the examples are chosen by them first.
        to: Vec<String>,
        /// The words so far, without the signature or the quoted original; empty for a first draft.
        draft: String,
        /// What the person asked for ("shorter", "say no politely"), when they did.
        instruction: Option<String>,
        /// The signature Inbox puts under the words: taken off the answer if the model wrote it too.
        signature: String,
    },
    /// Short replies to the conversation's newest message, when it plainly asks the person
    /// something a few words settle and Settings › OpenCode is connected: two or three, in the
    /// person's voice, from OpenCode's default model. Never sends. Answers `Suggested`, with no
    /// replies when there's nothing to offer.
    SuggestReplies { account: String, conversation: String },
    /// The autopilot rules kept here and what they did lately. Answers `Autopilot`.
    Rules,
    /// Keep a rule: made under its id when new, replaced when `revision` isn't older than the
    /// kept one. A rule that is on and labels makes its label on each Gmail account it covers when
    /// there is none. Answers `Autopilot`; Invalid when it is on and `rules::problem` finds one.
    PutRule(crate::rules::Rule),
    /// Forget a rule (what it did stays undoable). Answers `Autopilot`.
    DeleteRule(String),
    /// What a rule's conditions match in the inboxes now. Answers `RuleMatches`.
    DryRunRule(crate::rules::Rule),
    /// Do a kept rule's actions now to the conversations it matches in the inboxes (as a dry run
    /// finds them), one run logged and undoable as when new mail comes. Answers `Autopilot`.
    RunRule(String),
    /// Undo one time a rule acted (`RuleRun.seq`), every conversation it touched. Answers
    /// `Autopilot`; Stale when it can't be undone anymore.
    UndoRuleRun(i64),
    /// Read a sentence as a rule: by plain rules here, then, when OpenCode is connected and words
    /// were left over, once by its model. Answers `RuleReading`.
    ReadRule(String),
    /// Every file in some mail, newest first (the attachment browser): the files of the messages
    /// a search finds (`text` as SearchMail reads it, "" for every message; `scope` as
    /// SearchMail's), or with `conversation` that conversation's (`text` and `scope` unused).
    /// Left out: parts with no file name, pictures a message shows in place (an image with a
    /// Content-ID under 24 KB), signature parts (S/MIME, OpenPGP) and encrypted messages' parts.
    /// `limit` 1 to 200; `after` continues from a page's `next`. A local read. Answers
    /// `FilePage`.
    Files {
        text: String,
        scope: String,
        conversation: Option<Key>,
        after: Option<String>,
        limit: usize,
    },
    /// Cleanup: the inbox's conversations grouped by who sent them, the most first (senders with
    /// two or more, up to 200; senders the person chose to keep are left out). Answers
    /// SenderGroups. Read from this server's store, never the network.
    SenderGroups,
    /// Every newsletter with how many issues came and how many the person opened, over the last 90
    /// days. Answers NewsletterReading.
    NewsletterReading,
    /// A choice about a sender, kept on this server: Keep (Cleanup leaves them out), Yes (the
    /// screener lets their mail into the inbox), No (it keeps it out); None takes the choice back.
    /// Answers Configured.
    SenderChoice {
        account: String,
        sender: String,
        choice: Option<SenderChoiceKind>,
    },
    /// The screener: on, mail from a first-time sender to the Important split is held out of the
    /// inbox (from now on, never what came before) until the person says yes or no
    /// (SenderChoice); off, everything it holds goes back to the inbox. Off until turned on.
    /// Answers Configured.
    Screener {
        on: bool,
    },
    /// Whether the screener is on, and the senders it holds, newest first. Answers Screened.
    ScreenedSenders,
    /// On-device adaptive triage recommendations derived from interactive behavior. Answers
    /// `Recommendations`.
    Recommendations {
        #[serde(default)]
        account: Option<String>,
        #[serde(default = "default_rec_limit")]
        limit: usize,
    },
    /// Per-sender learned engagement stats and transparent scoring reasons. Answers
    /// `SenderInsights`.
    SenderInsights {
        #[serde(default)]
        account: Option<String>,
        #[serde(default)]
        sender: Option<String>,
        #[serde(default = "default_insight_limit")]
        limit: usize,
    },
    /// Apply an adaptive recommendation (writes `sender_choice` and refiles immediately).
    /// Answers `Configured`.
    ApplyRecommendation {
        id: String,
        action: crate::adaptive::RecommendationAction,
    },
    /// Dismiss an adaptive recommendation with cooldown suppression so Crypt never nags twice.
    /// Answers `Configured`.
    DismissRecommendation {
        id: String,
    },
    // ----- Aplos: AI triage, chat and settings (crate::triage). -----
    /// This connection hears Aplos pushes from now on: `Notice::Triage`,
    /// `ServerMessage::TriageProgress` (a server sends them to no connection that didn't ask, so
    /// an older client never meets a frame it can't read). Answers `Configured`.
    AiSubscribe,
    /// The AI settings, with no key. Answers `AiConfig`.
    AiConfigGet,
    /// Change the AI settings. This Mac's own (local only), but for the two a paired phone may change
    /// (`AiConfigPatch::a_phone_may_send`). Answers `AiConfig`; to a phone also Provider "aiNotReady" or
    /// "companyChanged", and then nothing was changed.
    AiConfigSet(crate::triage::AiConfigPatch),
    /// Keep a provider's API key in this Mac's keychain. Local only, never offered to agents
    /// (MCP), never logged; nothing of the key travels back. Answers `AiConfig`.
    AiKeySet { provider: crate::triage::AiProviderId, key: Zeroizing<String> },
    /// Forget a provider's kept key. Local only. Answers `AiConfig`.
    AiKeyClear { provider: crate::triage::AiProviderId },
    /// Try a provider with its key now (one small request). Local only. Answers `AiTestResult`.
    AiTestProvider { provider: crate::triage::AiProviderId },
    /// Fetch the models a provider offers (live, cached, or defaults). Local only. Answers `AiModels`.
    AiFetchModels {
        provider: crate::triage::AiProviderId,
        #[serde(default)]
        force_refresh: bool,
    },
    /// How triage stands. Answers `TriageStatus`.
    TriageStatus,
    /// The same without the counts of the four scopes, which take longest.
    /// Answers `TriageStatus`.
    TriageTotals,
    /// Run AI triage across the inbox (catch up or re-triage all). Answers `TriageRun`.
    TriageRunInbox {
        #[serde(default)]
        mode: crate::triage::TriageRunMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<crate::triage::TriageCatchupScope>,
    },
    /// Learned and user-saved sender routing rules, newest/user first. Answers `TriageRules`.
    TriageListRules,
    /// Soft-delete a learned or user-saved sender routing rule. Answers `Configured`.
    TriageDeleteRule { account: String, sender: String, shape: String },
    /// Triage these conversations again (at most `MAX_RETRIAGE_KEYS`); `force` even when nothing
    /// changed since the last decision. Answers `Configured` at once; rows follow.
    TriageRetriage { thread_keys: Vec<Key>, force: bool },
    /// The person moved a conversation (or confirmed where it is): kept above any triage.
    /// Answers `Configured`.
    TriageFeedback(crate::triage::TriageFeedback),
    /// The person files mail by hand, and may keep its sender there: all of it or none. Answers
    /// `TriageFiled`, with what undoes it.
    TriageFile(crate::triage::TriageFile),
    /// Undo of a filing: all of it at once, but what has been moved again since stays where it is
    /// now. Answers `TriageTakenBack`.
    TriageTakeBack(crate::triage::TriageTakeBack),
    /// A learning signal from the app ("see_full": Summary switched to Full; three for a
    /// sender offer "Always show in full"). Answers `Configured`.
    TriageRecordSignal { thread_key: Key, signal: String },
    /// Stop offering one suggested action. Answers `Configured`.
    TriageDismissAction { thread_key: Key, action_id: String },
    /// A suggested action was done (by the app): it shows as done. Answers `Configured`.
    TriageMarkActionExecuted { thread_key: Key, action_id: String },
    /// Ask the assistant. Answers `AiChatStarted` at once; the turn's events follow to this
    /// connection alone (`ServerMessage::AiChat`, embedded `Event::AiChat`).
    AiChatSend(crate::triage::AiChatRequest),
    /// Stop a running turn (its last event is `Cancelled`). Answers `Configured`.
    AiChatCancel { run_id: String },
    /// Kept chats, newest first. Answers `AiChatSessions`.
    AiChatSessions,
    /// One chat's turns, oldest first. Answers `AiChatMessages`.
    AiChatLoad { session_id: String },
    /// Forget a chat. Answers `Configured`.
    AiChatDelete { session_id: String },
    /// Write a reply to a conversation's newest message in the person's voice; never sends or
    /// saves. Answers `AiDraft`.
    AiDraftReply { thread_key: Key, instruction: Option<String>, tone: Option<String> },
    /// Expand brief user notes into a ready-to-send email draft; never sends or saves.
    /// Answers `AiDraft`.
    AiComposeFromNotes {
        #[serde(default)]
        thread_key: Option<Key>,
        /// The account it is written from: a new message has no conversation to tell it by.
        #[serde(default)]
        account: Option<String>,
        notes: String,
        #[serde(default)]
        tone: crate::triage::DraftTone,
        #[serde(default)]
        subject: Option<String>,
        #[serde(default)]
        recipient: Option<String>,
    },
    /// The unified sidebar's live search: mail search plus the AI summaries' index, best first,
    /// a local read (under 10 ms). Answers `SearchPage`.
    AiUnifiedSearch { query: String, limit: usize },
    /// Persisted `Last searched` threads for the Search/Ask sidebar. Answers `AiRecentSearches`.
    AiRecentSearches,
    /// Aplos: read the extracted hero facts (flight, booking, parcel, bill) of up to 512
    /// conversations in one batch without fetching bodies. Answers `TriageHeroFacts`.
    TriageHeroFacts { thread_keys: Vec<Key> },
    /// Record a searched/opened thread in the persisted `Last searched` list. Answers `Configured`.
    AiRecordRecentSearch(crate::triage::RecentSearchItem),
}

fn default_rec_limit() -> usize {
    20
}
fn default_insight_limit() -> usize {
    50
}
impl Command {
    /// Only a client on the engine's own computer may ask for it: it reads or writes a path the
    /// client named, or uses something that is this computer's alone. Every command is listed, so
    /// a new one has to choose.
    pub fn local_only(&self) -> bool {
        match self {
            Self::AttachFile { .. } | Self::ExportMessages { .. } | Self::SaveAttachment { .. } => true,
            // This computer's network, a keychain prompt on its screen, sign-ins made wrong on
            // purpose (a provider may lock the account for them).
            Self::NetworkChanged(_) | Self::AdoptClientNow { .. } | Self::ProviderFacts { .. } => true,
            // The person's own Google clients, and what they gave access to: set up and taken away at this
            // computer. (Which there are is a read: a window on another Mac signs in again with one.)
            Self::AddGoogleClient { .. }
            | Self::RenameGoogleClient { .. }
            | Self::RemoveGoogleClient { .. }
            | Self::CheckGoogleClient { .. }
            | Self::MoveGoogleAccount { .. }
            | Self::AdoptClients
            | Self::RevokeOldGrant { .. }
            | Self::KeepOldGrant { .. }
            | Self::QuotaProbe { .. } => true,
            // The app's own word to its engine. Another device changes these with ChangeSharedChoices, or the
            // app would show one thing and the engine do another.
            Self::SetAutoImages(_) | Self::SetAutoArchiveSignin(_) => true,
            // This Mac's OpenCode server is its own: its registration, or an address and password
            // typed here, kept here.
            Self::ConnectOpenCode { .. } | Self::StartOpenCode | Self::DisconnectOpenCode | Self::OpenCodeStatus | Self::SetOpenCodeModel { .. } => true,
            // With no password typed it signs in with the one kept here, at a host the client names.
            Self::TestSmtp { password, .. } => password.is_none(),
            Self::PrepareImap { connection, .. } => connection.names_a_path(),
            Self::Test(i) | Self::Add(i) => i.names_a_path(),
            Self::RunSendCheck { .. } | Self::BeginSendCheck { .. } | Self::ConfirmSendCheck(_) => true,
            Self::RenameAccount { .. }
            | Self::People { .. }
            | Self::Files { .. }
            | Self::DriveOutgoing(_)
            | Self::RetrySend(_)
            | Self::BeginDraft { .. }
            | Self::PutDraft { .. }
            | Self::Mesh
            | Self::ContinueDraft { .. }
            | Self::CleanDrafts(_)
            | Self::Unsubscribe { .. }
            | Self::AttachBytes { .. }
            | Self::AttachPart { .. }
            | Self::AttachCopy { .. }
            | Self::RemoveAttachment { .. }
            | Self::ReorderAttachments { .. }
            | Self::CreateLabel { .. }
            | Self::RenameLabel { .. }
            | Self::DeleteLabel { .. }
            | Self::LabelImpact { .. }
            | Self::UndoLabel(_)
            | Self::DismissRepair
            | Self::Discover { .. }
            | Self::DiscoverAccount { .. }
            | Self::ListGoogleClients
            | Self::SignInClients
            | Self::NoteIdentityCheck { .. }
            | Self::RefreshIdentities(_)
            | Self::LookUpMessages { .. }
            | Self::TrashMessages { .. }
            | Self::Invitation { .. }
            | Self::RespondInvitation { .. }
            | Self::CheckStep { .. }
            | Self::SetDefaultFrom { .. }
            | Self::ChangeAddresses { .. }
            | Self::SendAnyway(_)
            | Self::Unreadable(_)
            | Self::RetryUnreadable(_)
            | Self::Snooze { .. }
            | Self::Unsnooze(_)
            | Self::Snoozes(_)
            | Self::SendLater { .. }
            | Self::Reschedule { .. }
            | Self::LaterNow
            | Self::CancelSend(_)
            | Self::ImageSenders
            | Self::AllowImages { .. }
            | Self::ForbidImages(_)
            | Self::SetMailboxRole { .. }
            | Self::SaveDraftParts { .. }
            | Self::UndoDiscardDraft { .. }
            | Self::SaveDraft { .. }
            | Self::GetDraft(_)
            | Self::ListDrafts(_)
            | Self::Attachment { .. }
            | Self::CancelAttachment { .. }
            | Self::DraftRows { .. }
            | Self::DiscardDraft { .. }
            | Self::SendDraft { .. }
            | Self::UndoSend(_)
            | Self::DiscardHeldSend(_)
            | Self::Outgoing(_)
            | Self::ListOutgoing(_)
            | Self::ConfigureImapWrites { .. }
            | Self::SubmitMail { .. }
            | Self::UndoMail(_)
            | Self::SubmitMailAll { .. }
            | Self::SubmitMailKeys { .. }
            | Self::SubmitMailBatch { .. }
            | Self::MailReceipt(_)
            | Self::MailSummary(_)
            | Self::BulkParts(_)
            | Self::SentCounts { .. }
            | Self::SuggestedAddresses { .. }
            | Self::AddPrepared(_)
            | Self::DiscardPrepared(_)
            | Self::SetImapPassword { .. }
            | Self::Directory
            | Self::InboxSplits { .. }
            | Self::View(_)
            | Self::StackPreview { .. }
            | Self::Search(_)
            | Self::SearchMail { .. }
            | Self::WatchEvents { .. }
            | Self::SearchMessages { .. }
            | Self::SearchServer { .. }
            | Self::LookForAddresses { .. }
            | Self::Locate(_)
            | Self::Reader { .. }
            | Self::ListChanges { .. }
            | Self::FindInConversation { .. }
            | Self::Summaries { .. }
            | Self::TriageHeroFacts { .. }
            | Self::FoundAmong { .. }
            | Self::ConversationTriage { .. }
            | Self::MonthCounts { .. }
            | Self::ReaderTail { .. }
            | Self::ReaderEarlier { .. }
            | Self::ReaderWithBodies { .. }
            | Self::Hydrate { .. }
            | Self::RichBody { .. }
            | Self::Body { .. }
            | Self::Remove(_)
            | Self::Sync(_)
            | Self::CheckNow(_)
            | Self::NewMail { .. }
            | Self::SetForeground(_)
            | Self::CheckNew(_)
            | Self::CloseReader
            | Self::CloseReaderFor { .. }
            | Self::SetImapIdentity { .. }
            | Self::VisibleScope { .. }
            | Self::RowsInView { .. }
            | Self::SyncPages { .. }
            | Self::CompareGoogleStar { .. }
            | Self::StarGoogleMessage { .. }
            | Self::DisableGoogleWrites { .. }
            | Self::DownloadAnyway { .. }
            | Self::AuthorizeGoogleModify { .. }
            | Self::CancelGoogle { .. }
            | Self::FlushDraft { .. }
            | Self::ResolveDraft { .. }
            | Self::KeepSignIn { .. }
            | Self::GoogleRedirect { .. }
            | Self::Probe(_)
            | Self::Open { .. }
            | Self::Act { .. }
            | Self::Rules
            | Self::PutRule(_)
            | Self::DeleteRule(_)
            | Self::DryRunRule(_)
            | Self::RunRule(_)
            | Self::UndoRuleRun(_)
            | Self::ReadRule(_)
            | Self::SenderGroups
            | Self::NewsletterReading
            | Self::SenderChoice { .. }
            | Self::Screener { .. }
            | Self::ScreenedSenders
            | Self::Recommendations { .. }
            | Self::SenderInsights { .. }
            | Self::ApplyRecommendation { .. }
            | Self::DismissRecommendation { .. }
            | Self::Undo(_) => false,
            Self::FollowUp { .. } | Self::Unfollow(_) | Self::FollowUps(_) => false,
            Self::Mute { .. } | Self::Block { .. } | Self::Quiet => false,
            Self::Pin { .. } | Self::UndoPin(_) | Self::Pinned | Self::WatchThread { .. } | Self::WatchedThreads | Self::SweepExpiredSignin => false,
            Self::Know(_) => false,
            // The server the app is on writes it, with the OpenCode its person connected there.
            Self::WriteDraft { .. } => false,
            Self::SuggestReplies { .. } => false,
            // This Mac's AI settings and keychain: only a client here changes or tries them.
            // (But for the two a paired phone may change: sorting by itself, and one account.)
            Self::AiConfigSet(patch) => !patch.a_phone_may_send(),
            Self::SharedChoices | Self::ChangeSharedChoices { .. } => false,
            Self::AiKeySet { .. } | Self::AiKeyClear { .. } | Self::AiTestProvider { .. } | Self::AiFetchModels { .. } => true,
            Self::AiSubscribe
            | Self::AiConfigGet
            | Self::TriageStatus
            | Self::TriageTotals
            | Self::TriageRunInbox { .. }
            | Self::TriageListRules
            | Self::TriageDeleteRule { .. }
            | Self::TriageRetriage { .. }
            | Self::TriageFeedback(_)
            | Self::TriageFile(_)
            | Self::TriageTakeBack(_)
            | Self::TriageRecordSignal { .. }
            | Self::TriageDismissAction { .. }
            | Self::TriageMarkActionExecuted { .. }
            | Self::AiChatSend(_)
            | Self::AiChatCancel { .. }
            | Self::AiChatSessions
            | Self::AiChatLoad { .. }
            | Self::AiChatDelete { .. }
            | Self::AiDraftReply { .. }
            | Self::AiComposeFromNotes { .. }
            | Self::AiUnifiedSearch { .. }
            | Self::AiRecentSearches
            | Self::AiRecordRecentSearch(_) => false,
        }
    }
    /// Whether it may be asked of any server, any number of times: what it names is the same on
    /// every server, and doing it again changes nothing more. A `revision` it carries is read again
    /// first (server_scoped). A command that isn't is for the server it was meant for alone, and is
    /// never asked of another. Every command is listed, so a new one has to choose.
    pub fn portable(&self) -> bool {
        match self {
            // A list's cursor is the server's own: after a move it is asked from its start.
            Self::InboxSplits { read, .. } => !matches!(read, SplitRead::Page { after: Some(_), .. }),
            Self::View(q) | Self::StackPreview { view: q, .. } => q.after.is_none(),
            Self::Reader { after, .. } | Self::ReaderWithBodies { after, .. } | Self::SearchMail { after, .. } => after.is_none(),
            Self::NewMail { after, .. } | Self::WatchEvents { after, .. } => *after <= 0,
            // With the client's own id it is made once.
            Self::BeginDraft { id, .. } | Self::AttachBytes { id, .. } => id.is_some(),
            // Reads.
            Self::People { .. }
            | Self::Files { .. }
            | Self::Directory
            | Self::Summaries { .. }
            | Self::TriageHeroFacts { .. }
            | Self::FoundAmong { .. }
            | Self::ConversationTriage { .. }
            | Self::MonthCounts { .. }
            | Self::Search(_)
            | Self::SearchMessages { .. }
            | Self::SearchServer { .. }
            | Self::LookForAddresses { .. }
            | Self::Locate(_)
            | Self::FindInConversation { .. }
            | Self::ReaderTail { .. }
            | Self::Hydrate { .. }
            | Self::RichBody { .. }
            | Self::Body { .. }
            | Self::Attachment { .. }
            | Self::Invitation { .. }
            | Self::LabelImpact { .. }
            | Self::SentCounts { .. }
            | Self::SuggestedAddresses { .. }
            | Self::Snoozes(_)
            | Self::ImageSenders
            | Self::Unreadable(_)
            | Self::GetDraft(_)
            | Self::ListDrafts(_)
            | Self::DraftRows { .. }
            | Self::ListOutgoing(_)
            | Self::ListGoogleClients
            | Self::SignInClients
            | Self::Discover { .. }
            | Self::DiscoverAccount { .. }
            | Self::Rules
            | Self::DryRunRule(_)
            | Self::ReadRule(_)
            | Self::Mesh => true,
            // Changes that say how it is to be.
            Self::SubmitMail { .. }
            | Self::SubmitMailKeys { .. }
            | Self::SubmitMailBatch { .. }
            | Self::Snooze { .. }
            | Self::Unsnooze(_)
            | Self::AllowImages { .. }
            | Self::ForbidImages(_)
            | Self::SetAutoImages(_)
            | Self::SetDefaultFrom { .. }
            | Self::ChangeAddresses { .. }
            | Self::PutDraft { .. }
            | Self::PutRule(_)
            | Self::DeleteRule(_)
            | Self::DiscardDraft { .. } => true,
            // What a window asks of whichever server it is on.
            Self::CheckNow(_)
            | Self::SetForeground(_)
            | Self::VisibleScope { .. }
            | Self::RowsInView { .. }
            | Self::SenderGroups
            | Self::NewsletterReading
            | Self::ScreenedSenders => true,
            Self::RunSendCheck { .. }
            | Self::RenameAccount { .. }
            | Self::TestSmtp { .. }
            | Self::BeginSendCheck { .. }
            | Self::ConfirmSendCheck(_)
            | Self::DriveOutgoing(_)
            | Self::RetrySend(_)
            | Self::ContinueDraft { .. }
            | Self::CleanDrafts(_)
            | Self::Unsubscribe { .. }
            | Self::AttachFile { .. }
            | Self::AttachPart { .. }
            | Self::AttachCopy { .. }
            | Self::RemoveAttachment { .. }
            | Self::ReorderAttachments { .. }
            | Self::ExportMessages { .. }
            | Self::CreateLabel { .. }
            | Self::RenameLabel { .. }
            | Self::DeleteLabel { .. }
            | Self::UndoLabel(_)
            | Self::DismissRepair
            | Self::AddGoogleClient { .. }
            | Self::RenameGoogleClient { .. }
            | Self::RemoveGoogleClient { .. }
            | Self::CheckGoogleClient { .. }
            | Self::MoveGoogleAccount { .. }
            | Self::AdoptClients
            | Self::NoteIdentityCheck { .. }
            | Self::RefreshIdentities(_)
            | Self::LookUpMessages { .. }
            | Self::TrashMessages { .. }
            | Self::RespondInvitation { .. }
            | Self::CheckStep { .. }
            | Self::ProviderFacts { .. }
            | Self::SendAnyway(_)
            | Self::RetryUnreadable(_)
            | Self::SendLater { .. }
            | Self::Reschedule { .. }
            | Self::LaterNow
            | Self::AdoptClientNow { .. }
            | Self::RevokeOldGrant { .. }
            | Self::KeepOldGrant { .. }
            | Self::QuotaProbe { .. }
            | Self::CancelSend(_)
            | Self::SetMailboxRole { .. }
            | Self::SaveDraftParts { .. }
            | Self::UndoDiscardDraft { .. }
            | Self::SaveDraft { .. }
            | Self::SaveAttachment { .. }
            | Self::CancelAttachment { .. }
            | Self::SendDraft { .. }
            | Self::UndoSend(_)
            | Self::DiscardHeldSend(_)
            | Self::Outgoing(_)
            | Self::ConfigureImapWrites { .. }
            | Self::UndoMail(_)
            | Self::SubmitMailAll { .. }
            | Self::MailReceipt(_)
            | Self::MailSummary(_)
            | Self::BulkParts(_)
            | Self::PrepareImap { .. }
            | Self::AddPrepared(_)
            | Self::DiscardPrepared(_)
            | Self::SetImapPassword { .. }
            | Self::ListChanges { .. }
            | Self::ReaderEarlier { .. }
            | Self::Test(_)
            | Self::Add(_)
            | Self::Remove(_)
            | Self::Sync(_)
            | Self::CheckNew(_)
            | Self::NetworkChanged(_)
            | Self::CloseReader
            | Self::CloseReaderFor { .. }
            | Self::SetImapIdentity { .. }
            | Self::SyncPages { .. }
            | Self::CompareGoogleStar { .. }
            | Self::StarGoogleMessage { .. }
            | Self::DisableGoogleWrites { .. }
            | Self::DownloadAnyway { .. }
            | Self::AuthorizeGoogleModify { .. }
            | Self::CancelGoogle { .. }
            | Self::FlushDraft { .. }
            | Self::ResolveDraft { .. }
            | Self::KeepSignIn { .. }
            | Self::GoogleRedirect { .. }
            | Self::Probe(_)
            | Self::Open { .. }
            | Self::Act { .. }
            | Self::ConnectOpenCode { .. }
            | Self::StartOpenCode
            | Self::DisconnectOpenCode
            | Self::OpenCodeStatus
            | Self::SetOpenCodeModel { .. }
            | Self::RunRule(_)
            | Self::UndoRuleRun(_)
            | Self::SenderChoice { .. }
            | Self::Screener { .. }
            | Self::ApplyRecommendation { .. }
            | Self::DismissRecommendation { .. }
            | Self::Undo(_) => false,
            Self::Recommendations { .. } | Self::SenderInsights { .. } => true,
            // Changes that say how it is to be, and their read.
            Self::FollowUp { .. } | Self::Unfollow(_) | Self::FollowUps(_) => true,
            Self::Mute { .. } | Self::Block { .. } | Self::Quiet => true,
            Self::Pin { .. } | Self::Pinned | Self::WatchThread { .. } | Self::WatchedThreads | Self::SetAutoArchiveSignin(_) => true,
            Self::UndoPin(_) | Self::SweepExpiredSignin => false,
            // Reads, and a question: any server answers it the same.
            Self::Know(_) => true,
            // A model's answer differs each time: asked of the server the app is on, once.
            Self::WriteDraft { .. } => false,
            Self::SuggestReplies { .. } => false,
            // Reads, and changes that say how it is to be.
            Self::AiSubscribe
            | Self::AiConfigGet
            | Self::TriageStatus
            | Self::TriageTotals
            | Self::TriageDismissAction { .. }
            | Self::TriageMarkActionExecuted { .. }
            | Self::AiChatSessions
            | Self::AiChatLoad { .. }
            | Self::AiChatDelete { .. }
            | Self::AiUnifiedSearch { .. }
            | Self::AiRecentSearches => true,
            // This Mac's settings, a spend, a learning signal counted once, a model's answer.
            Self::AiConfigSet(_)
            | Self::SharedChoices
            | Self::ChangeSharedChoices { .. }
            | Self::AiKeySet { .. }
            | Self::AiKeyClear { .. }
            | Self::AiTestProvider { .. }
            | Self::AiFetchModels { .. }
            | Self::TriageRunInbox { .. }
            | Self::TriageListRules
            | Self::TriageDeleteRule { .. }
            | Self::TriageRetriage { .. }
            | Self::TriageFeedback(_)
            | Self::TriageFile(_)
            | Self::TriageTakeBack(_)
            | Self::TriageRecordSignal { .. }
            | Self::AiChatSend(_)
            | Self::AiChatCancel { .. }
            | Self::AiDraftReply { .. }
            | Self::AiComposeFromNotes { .. }
            | Self::AiRecordRecentSearch(_) => false,
        }
    }
    /// Whether it carries a number only one server knows: a revision, a list's cursor, an op, a send,
    /// a label's undo, an arrival's seq, a request or a ticket. Every command is listed, so a new one
    /// has to choose.
    pub fn server_scoped(&self) -> bool {
        match self {
            Self::InboxSplits { read, .. } => matches!(read, SplitRead::Page { after: Some(_), .. }),
            Self::View(q) | Self::StackPreview { view: q, .. } => q.after.is_some() || q.at_revision.is_some(),
            Self::Reader { after, .. } | Self::ReaderWithBodies { after, .. } | Self::SearchMail { after, .. } => after.is_some(),
            Self::NewMail { after, .. } | Self::WatchEvents { after, .. } => *after > 0,
            Self::ConfirmSendCheck(_)
            | Self::DriveOutgoing(_)
            | Self::RetrySend(_)
            | Self::SendAnyway(_)
            | Self::Reschedule { .. }
            | Self::CancelSend(_)
            | Self::UndoSend(_)
            | Self::DiscardHeldSend(_)
            | Self::Outgoing(_)
            | Self::UndoMail(_)
            | Self::MailReceipt(_)
            | Self::MailSummary(_)
            | Self::BulkParts(_)
            | Self::UndoLabel(_)
            | Self::Undo(_)
            | Self::SubmitMail { .. }
            | Self::SubmitMailAll { .. }
            | Self::SubmitMailKeys { .. }
            | Self::SubmitMailBatch { .. }
            | Self::Open { .. }
            | Self::Act { .. }
            | Self::ListChanges { .. }
            | Self::ReaderEarlier { .. }
            | Self::CancelAttachment { .. }
            | Self::CloseReaderFor { .. }
            | Self::CancelGoogle { .. }
            | Self::KeepSignIn { .. }
            | Self::GoogleRedirect { .. }
            | Self::AddPrepared(_)
            | Self::UndoRuleRun(_)
            | Self::DiscardPrepared(_) => true,
            Self::RunSendCheck { .. }
            | Self::RenameAccount { .. }
            | Self::People { .. }
            | Self::Files { .. }
            | Self::TestSmtp { .. }
            | Self::BeginSendCheck { .. }
            | Self::BeginDraft { .. }
            | Self::PutDraft { .. }
            | Self::Mesh
            | Self::ConnectOpenCode { .. }
            | Self::StartOpenCode
            | Self::DisconnectOpenCode
            | Self::OpenCodeStatus
            | Self::SetOpenCodeModel { .. }
            | Self::ContinueDraft { .. }
            | Self::CleanDrafts(_)
            | Self::Unsubscribe { .. }
            | Self::AttachFile { .. }
            | Self::AttachBytes { .. }
            | Self::AttachPart { .. }
            | Self::AttachCopy { .. }
            | Self::RemoveAttachment { .. }
            | Self::ReorderAttachments { .. }
            | Self::ExportMessages { .. }
            | Self::CreateLabel { .. }
            | Self::RenameLabel { .. }
            | Self::DeleteLabel { .. }
            | Self::LabelImpact { .. }
            | Self::DismissRepair
            | Self::Discover { .. }
            | Self::DiscoverAccount { .. }
            | Self::AddGoogleClient { .. }
            | Self::ListGoogleClients
            | Self::SignInClients
            | Self::RenameGoogleClient { .. }
            | Self::RemoveGoogleClient { .. }
            | Self::CheckGoogleClient { .. }
            | Self::MoveGoogleAccount { .. }
            | Self::AdoptClients
            | Self::NoteIdentityCheck { .. }
            | Self::RefreshIdentities(_)
            | Self::LookUpMessages { .. }
            | Self::TrashMessages { .. }
            | Self::Invitation { .. }
            | Self::RespondInvitation { .. }
            | Self::CheckStep { .. }
            | Self::ProviderFacts { .. }
            | Self::SetDefaultFrom { .. }
            | Self::ChangeAddresses { .. }
            | Self::Unreadable(_)
            | Self::RetryUnreadable(_)
            | Self::Snooze { .. }
            | Self::Unsnooze(_)
            | Self::Snoozes(_)
            | Self::SendLater { .. }
            | Self::LaterNow
            | Self::AdoptClientNow { .. }
            | Self::RevokeOldGrant { .. }
            | Self::KeepOldGrant { .. }
            | Self::QuotaProbe { .. }
            | Self::ImageSenders
            | Self::AllowImages { .. }
            | Self::ForbidImages(_)
            | Self::SetAutoImages(_)
            | Self::SetMailboxRole { .. }
            | Self::SaveDraftParts { .. }
            | Self::UndoDiscardDraft { .. }
            | Self::SaveDraft { .. }
            | Self::GetDraft(_)
            | Self::ListDrafts(_)
            | Self::Attachment { .. }
            | Self::SaveAttachment { .. }
            | Self::DraftRows { .. }
            | Self::DiscardDraft { .. }
            | Self::SendDraft { .. }
            | Self::ListOutgoing(_)
            | Self::ConfigureImapWrites { .. }
            | Self::SentCounts { .. }
            | Self::SuggestedAddresses { .. }
            | Self::PrepareImap { .. }
            | Self::SetImapPassword { .. }
            | Self::Directory
            | Self::Search(_)
            | Self::SearchMessages { .. }
            | Self::SearchServer { .. }
            | Self::LookForAddresses { .. }
            | Self::Locate(_)
            | Self::FindInConversation { .. }
            | Self::Summaries { .. }
            | Self::TriageHeroFacts { .. }
            | Self::FoundAmong { .. }
            | Self::ConversationTriage { .. }
            | Self::MonthCounts { .. }
            | Self::ReaderTail { .. }
            | Self::Hydrate { .. }
            | Self::RichBody { .. }
            | Self::Body { .. }
            | Self::Test(_)
            | Self::Add(_)
            | Self::Remove(_)
            | Self::Sync(_)
            | Self::CheckNow(_)
            | Self::SetForeground(_)
            | Self::CheckNew(_)
            | Self::NetworkChanged(_)
            | Self::CloseReader
            | Self::SetImapIdentity { .. }
            | Self::VisibleScope { .. }
            | Self::RowsInView { .. }
            | Self::SyncPages { .. }
            | Self::CompareGoogleStar { .. }
            | Self::StarGoogleMessage { .. }
            | Self::DisableGoogleWrites { .. }
            | Self::DownloadAnyway { .. }
            | Self::AuthorizeGoogleModify { .. }
            | Self::FlushDraft { .. }
            | Self::ResolveDraft { .. }
            | Self::Rules
            | Self::PutRule(_)
            | Self::DeleteRule(_)
            | Self::DryRunRule(_)
            | Self::RunRule(_)
            | Self::ReadRule(_)
            | Self::SenderGroups
            | Self::NewsletterReading
            | Self::SenderChoice { .. }
            | Self::Screener { .. }
            | Self::ScreenedSenders
            | Self::Recommendations { .. }
            | Self::SenderInsights { .. }
            | Self::ApplyRecommendation { .. }
            | Self::DismissRecommendation { .. }
            | Self::Probe(_) => false,
            Self::FollowUp { .. } | Self::Unfollow(_) | Self::FollowUps(_) => false,
            Self::Mute { .. } | Self::Block { .. } | Self::Quiet => false,
            Self::Pin { .. } | Self::Pinned | Self::WatchThread { .. } | Self::WatchedThreads | Self::SetAutoArchiveSignin(_) | Self::SweepExpiredSignin => false,
            Self::UndoPin(_) => true,
            Self::Know(_) => false,
            Self::WriteDraft { .. } => false,
            Self::SuggestReplies { .. } => false,
            // A run's id is the server's own.
            Self::AiChatCancel { .. } => true,
            Self::AiSubscribe
            | Self::AiConfigGet
            | Self::SharedChoices
            | Self::AiConfigSet(_)
            | Self::ChangeSharedChoices { .. }
            | Self::AiKeySet { .. }
            | Self::AiKeyClear { .. }
            | Self::AiTestProvider { .. }
            | Self::AiFetchModels { .. }
            | Self::TriageStatus
            | Self::TriageTotals
            | Self::TriageRunInbox { .. }
            | Self::TriageListRules
            | Self::TriageDeleteRule { .. }
            | Self::TriageRetriage { .. }
            | Self::TriageFeedback(_)
            | Self::TriageFile(_)
            | Self::TriageTakeBack(_)
            | Self::TriageRecordSignal { .. }
            | Self::TriageDismissAction { .. }
            | Self::TriageMarkActionExecuted { .. }
            | Self::AiChatSend(_)
            | Self::AiChatSessions
            | Self::AiChatLoad { .. }
            | Self::AiChatDelete { .. }
            | Self::AiDraftReply { .. }
            | Self::AiComposeFromNotes { .. }
            | Self::AiUnifiedSearch { .. }
            | Self::AiRecentSearches
            | Self::AiRecordRecentSearch(_) => false,
        }
    }
    /// Interactive foreground UI read (non-passive list view or user-initiated reader/body):
    /// gets the dedicated UI WAL reader lane and queue priority over background/MCP reads.
    pub fn is_ui_read(&self) -> bool {
        matches!(
            self,
            Self::ReaderWithBodies { passive: false, .. }
                | Self::Reader { .. }
                | Self::ReaderTail { .. }
                | Self::ReaderEarlier { .. }
                | Self::RichBody { passive: false, .. }
                | Self::Body { .. }
                | Self::AiUnifiedSearch { .. }
                | Self::TriageHeroFacts { .. }
        ) || matches!(self, Self::View(q) | Self::StackPreview { view: q, .. } if !q.passive)
    }
    /// Only reads what is here: the engine's read pool answers it, apart from its worker.
    pub fn is_read(&self) -> bool {
        matches!(
            self,
            Self::People { .. }
            | Self::Directory
            | Self::InboxSplits { .. }
            | Self::View(_)
            | Self::StackPreview { .. }
            | Self::Reader { .. }
            | Self::Body { .. }
            | Self::RichBody { .. }
            | Self::ReaderWithBodies { .. }
            | Self::ReaderTail { .. }
            | Self::FindInConversation { .. }
            | Self::ReaderEarlier { .. }
            | Self::ListChanges { .. }
            | Self::Summaries { .. }
            | Self::TriageHeroFacts { .. }
            | Self::FoundAmong { .. }
            | Self::ConversationTriage { .. }
            | Self::MonthCounts { .. }
            | Self::Search(_)
            | Self::WatchEvents { .. }
            | Self::SearchMessages { .. }
            | Self::SearchMail { .. }
            | Self::Locate(_)
            | Self::DraftRows { .. }
            | Self::SuggestedAddresses { .. }
            | Self::Files { .. }
            | Self::SenderGroups
            | Self::NewsletterReading
            | Self::Recommendations { .. }
            | Self::SenderInsights { .. }
            | Self::Quiet
            | Self::Pinned
            | Self::WatchedThreads
            | Self::Snoozes(_)
            | Self::NewMail { for_notification: false, .. }
            | Self::TriageListRules
            | Self::AiUnifiedSearch { .. }
            | Self::AiRecentSearches
        ) || matches!(self, Self::Know(k) if k.is_read())
    }
}

impl Command {
    /// An Aplos command an agent (MCP) is never offered: it holds or changes a provider's key or
    /// this Mac's AI settings.
    pub fn agent_forbidden(&self) -> bool {
        matches!(self, Self::AiKeySet { .. } | Self::AiKeyClear { .. } | Self::AiConfigSet(_))
    }
}
