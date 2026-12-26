//! What the engine answers and says.
use crate::*;
use std::{path::PathBuf, time::Duration};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Delta {
    pub visible_check: bool,
    pub added: usize,
    pub removed: usize,
    pub flags: usize,
    pub pages: usize,
    pub labels: usize,
    pub complete: bool,
    pub max_commit_us: u64,
    #[serde(skip)]
    pub last_commit: Option<(std::time::Instant, Duration)>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum MailBatchOutcome {
    Done(i64),
    Unchanged,
    NotFound,
    NoInbox,
    Failed(Fault),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Answer {
    SplitCounts(Vec<SplitCount>),
    SplitMembers(Vec<SplitMember>),
    SplitPage { rows: Vec<Summary>, members: Vec<SplitMember>, total: usize, more: bool, next: Option<String> },
    QuotaProbed(crate::provider::ProbeReport),
    /// A whole-mailbox action: its op (undo with UndoMail) and how many conversations it covers.
    Bulk {
        op: i64,
        conversations: usize,
        /// Not touched: mail came to them that the person hadn't seen (`Shown`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        left: Vec<Key>,
    },
    /// Per-conversation outcomes of `Command::SubmitMailBatch`, in input order.
    MailBatch(Vec<MailBatchOutcome>),
    MailBatchPreview { count: usize, rows: Vec<Summary> },
    Discovered(Discovery),
    DiscoveredAccount {
        discovery: Discovery,
        google_clients: Vec<ClientFit>,
    },
    GoogleClients(Vec<GoogleClient>),
    GoogleClientAdded(GoogleClient),
    /// Round 11: snoozed conversations.
    Snoozes(Vec<Snooze>),
    /// Pinned conversation keys, most recently pinned first.
    Pinned(Vec<Key>),
    /// Watched conversation keys, most recently watched first.
    Watched(Vec<Key>),
    /// Round 12: messages that could not be read.
    Unreadable(Vec<UnreadableMessage>),
    /// Round 12: a message's invitations.
    Invitations(Vec<InvitationFacts>),
    /// Round 13: CheckStep's result.
    StepChecked(StepCheck),
    /// Round 13: ProviderFacts's lines, (key, value), in order.
    ProviderFacts(Vec<(String, String)>),
    /// Round 11: how many things were done.
    Count(usize),
    GoogleClientChecked(GoogleClientCheck),
    GoogleClientExists {
        name: String,
    },
    GoogleClientInUse {
        accounts: Vec<String>,
    },
    /// Round 13: SignInClients's answer: Google's clients, then Microsoft's registrations.
    SignInClients(Vec<SignInClient>),
    Summaries(Vec<Summary>),
    /// TriageHeroFacts's answer: extracted hero facts per requested conversation key.
    TriageHeroFacts(Vec<(Key, crate::triage::HeroFact)>),
    /// FoundAmong's answer; None when a message of one of them isn't in the search index yet, so that
    /// it can't be told.
    FoundAmong(Option<Vec<Key>>),
    ConversationTriage(Vec<ConversationTriage>),
    /// (year, month 1-12, conversations), newest first.
    MonthCounts(Vec<(i32, u8, usize)>),
    /// FindInConversation's answer: the matching messages, oldest first.
    ConversationMatches(Vec<MessageMatch>),
    /// A label change made: undo it with UndoLabel(undo); the label's key.
    Label {
        undo: i64,
        label: String,
    },
    /// Deleting the label would take it off `messages` messages in `conversations`
    /// conversations, `only_here` of which would then be in no mailbox but All Mail.
    LabelImpact {
        conversations: usize,
        messages: usize,
        only_here: usize,
    },
    /// Files written (ExportMessages).
    Files(Vec<PathBuf>),
    /// A file on a draft, and the draft with its new revision.
    Attached {
        attachment: DraftAttachment,
        #[serde(with = "crate::drafts")]
        draft: Draft,
    },
    People(Vec<PersonHit>),
    SendCheck {
        sent: bool,
        inbox: bool,
        threads: bool,
    },
    #[serde(with = "crate::drafts")]
    Draft(Draft),
    DraftIds(Vec<String>),
    DraftRows(Vec<DraftRow>),
    Attachment(AttachmentFile),
    Arrivals(ArrivalPage),
    ImageSenders(Vec<ImageSender>),
    Submission(Outgoing),
    OutgoingList(Vec<Outgoing>),
    GoogleStar {
        local: bool,
        server: bool,
    },
    MailReceipt(Vec<MailReceipt>),
    ActionSummary(ActionSummary),
    BulkParts(Vec<BulkPart>),
    /// (address lowercased, messages in Sent from it), most first; addresses not used are
    /// left out (0).
    SentCounts(Vec<(String, usize)>),
    /// Addresses that may be the person's on an IMAP account (Command::SuggestedAddresses).
    SuggestedAddresses(Vec<crate::mail::SuggestedAddress>),
    Prepared(TestedImap),
    Directory(DirectoryPage),
    View(ListPage),
    StackMembers {
        total: usize,
        members: Vec<Summary>,
    },
    Search(Vec<Summary>),
    SearchPage(SearchPage),
    /// Round 13: SearchServer's answer.
    ServerSearch(ServerSearch),
    MessageHits { messages: Vec<MessageHit>, indexing: usize, total: usize, rows: Vec<Summary> },
    WatchEvents { events: Vec<WatchEvent>, cursor: i64, has_more: bool },
    Located(Key),
    Reader(ReaderPage),
    Opened {
        reader: ReaderPage,
        undo: Option<i64>,
    },
    Action(i64),
    NoChange,
    Connected,
    /// Added (or signed in again), but the change permission was unticked on Google's page:
    /// the account reads only (write_rights.upgrade). Not a failure.
    ConnectedReadOnly,
    /// A new Google account's sign-in came back as `address`, not the `asked` address the
    /// person typed: nothing is kept yet. Say "You signed in as X, not Y" with Keep
    /// (KeepSignIn { request }) and Sign in again (CancelGoogle { request }, then a new Add).
    /// Held ten minutes. Round 12: also when signing an existing account in again came back as
    /// another Google account (`asked` is the account's own address): nothing changed, and
    /// there is no Keep (KeepSignIn answers Stale); only Sign in again.
    SignedInAs {
        request: u64,
        address: String,
        asked: String,
    },
    RedirectReceived,
    Probed {
        boxes: std::collections::BTreeMap<String, usize>,
        members: usize,
        unread: usize,
        starred: usize,
    },
    Removed,
    Hydrated,
    #[serde(with = "crate::bytes::opt")]
    Body(Option<Vec<u8>>),
    RichBody(Option<HtmlBody>),
    /// ListChanges: None when `since` is older than the feed keeps (about 2,000 revisions) or
    /// the changes don't fit `limit`: reload the list.
    Changes(Option<ChangeFeed>),
    /// The page and, per message asked (in page order), its formatted body as RichBody gives it.
    ReaderWithBodies {
        page: ReaderPage,
        bodies: Vec<(String, Option<HtmlBody>)>,
    },
    Synced(Delta),
    Configured,
    Undone,
    /// Mesh's answer.
    Mesh(crate::mesh::MeshView),
    /// OpenCode's answer: how it stands, and what it offers.
    OpenCode(OpenCode),
    /// Follow-ups waiting and returned.
    FollowUps(Vec<crate::followup::FollowUp>),
    /// Muted conversations and blocked senders.
    Quiet(crate::quiet::Quiet),
    /// Knowing the mail (know.rs): a question's answer.
    Know(crate::know::KnowAnswer),
    /// WriteDraft's answer: the words, or why there are none.
    Written(Written),
    /// SuggestReplies' answer.
    Suggested(Suggested),
    /// The autopilot rules kept here and what they did lately.
    Autopilot(crate::rules::Autopilot),
    /// A dry run's answer: what a rule matches now.
    RuleMatches(crate::rules::RuleMatches),
    /// ReadRule's answer.
    RuleReading(crate::rules::Reading),
    /// A page of every file in some mail (Files).
    FilePage(crate::FilePage),
    /// Cleanup's groups, the most conversations first.
    SenderGroups(Vec<SenderGroup>),
    /// What the person reads of each newsletter.
    NewsletterReading(Vec<crate::NewsletterReading>),
    /// The screener: on or off, and the senders it holds, newest first.
    Screened {
        on: bool,
        senders: Vec<SenderGroup>,
    },
    /// Adaptive on-device triage recommendations, strongest first.
    Recommendations(Vec<crate::adaptive::Recommendation>),
    /// Learned per-sender behavioral engagement insights.
    SenderInsights(Vec<crate::adaptive::SenderInsight>),
    /// Aplos: the AI settings, with no key (AiConfigGet, AiConfigSet, AiKeySet, AiKeyClear).
    AiConfig(crate::triage::AiConfigView),
    /// Aplos: a provider's connection test.
    AiTestResult(crate::triage::AiProviderTestResult),
    /// Aplos: a provider's available models (AiFetchModels).
    AiModels(crate::triage::AiModelsList),
    /// Aplos: how triage stands.
    TriageStatus(crate::triage::TriageStatus),
    /// Aplos: outcome of an inbox triage run (TriageRunInbox).
    TriageRun(crate::triage::TriageRunOutcome),
    /// Aplos: learned and user-saved sender routing rules (TriageListRules).
    TriageRules(Vec<crate::triage::TriageSenderRuleView>),
    /// Aplos: mail was filed by hand (TriageFile).
    TriageFiled(crate::triage::TriageFiled),
    /// Aplos: a filing was taken back (TriageTakeBack), but for these conversations, moved again
    /// since.
    TriageTakenBack { left: Vec<Key> },
    /// Aplos: a chat turn began; its events follow.
    AiChatStarted(crate::triage::AiChatStarted),
    /// Aplos: kept chats, newest first.
    AiChatSessions(Vec<crate::triage::AiChatSession>),
    /// Aplos: one chat's turns, oldest first.
    AiChatMessages(Vec<crate::triage::AiChatMessage>),
    /// Aplos: an AI-written reply or composed draft for the composer.
    AiDraft(crate::triage::AiDraft),
    /// Aplos: persisted `Last searched` threads for the Search/Ask sidebar (AiRecentSearches).
    AiRecentSearches(Vec<crate::triage::RecentSearchItem>),
    /// Aplos: the choices the person's devices share (SharedChoices).
    SharedChoices(crate::choices::SharedChoices),
}
/// How this Mac's OpenCode connection stands, for Settings › OpenCode.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenCode {
    /// Sorting new mail now.
    pub on: bool,
    /// The model new mail is sorted with (the server's own id and name).
    pub model: Option<OpenCodeModel>,
    /// The models the server offers for a decision, in its order.
    pub models: Vec<OpenCodeModel>,
    /// The server's address, when it isn't this Mac's own (typed in Settings).
    pub address: Option<String>,
    /// This Mac's OpenCode isn't running: nothing answers where its registration says.
    pub absent: bool,
    /// This computer's own OpenCode, as last looked at.
    #[serde(default)]
    pub here: OpenCodeHere,
    /// Why connecting was refused, when it was.
    pub problem: Option<OpenCodeProblem>,
    /// The free tier is spent until this UTC ms (the server's Retry-After).
    pub resumes_at_ms: Option<i64>,
    /// This connect turned sorting new mail by itself off (AiConfigView.auto_triage).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sorting_off: bool,
    /// Connected, and a model was picked for writing with it, whichever provider is chosen now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub writes: bool,
}
/// One model an OpenCode server offers for a decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenCodeModel {
    pub provider: String,
    pub id: String,
    /// The name the server gives it; its id when it gives none.
    pub name: String,
}
/// How this computer's own OpenCode stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OpenCodeHere {
    /// Not looked at yet.
    #[default]
    Unknown,
    /// Its background server answers.
    Running,
    /// It is installed, and its server doesn't answer (it may have left its registration behind).
    Stopped,
    /// It isn't installed where this app can find it.
    Missing,
    /// One runs that is too old for this app (before 2.2).
    Old,
}
/// Why an OpenCode server wasn't connected to (the app's words are its own).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OpenCodeProblem {
    /// It refused the password.
    Password,
    /// That address isn't an OpenCode server.
    Address,
    /// It answers, and offers no model yet or any more.
    NoModels,
    /// The OpenCode installed here is too old for this app (before 2.2).
    Old,
    /// OpenCode was told to start and didn't.
    Start,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Notice {
    Changed {
        revision: u64,
        accounts: Vec<String>,
        threads: Vec<Key>,
        directory: bool,
        list: bool,
        reader: bool,
        whole_account: bool,
    },
    Account {
        account: String,
        state: SyncState,
        delta: Delta,
    },
    /// Aplos: triage changed these conversations' rows (placement, summary, actions) at triage
    /// revision `rev`. A server sends it only to connections that sent `Command::AiSubscribe`.
    Triage {
        rev: u64,
        updated: Vec<Key>,
    },
}
#[derive(Debug, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant, reason = "public: boxing a variant would change the app's API; values are moved, not stored")]
pub enum Event {
    Authorization(Authorization),
    Ready,
    StartupFailed(Fault),
    Stopped,
    Reply {
        id: u64,
        result: Result<Answer, Fault>,
    },
    Notice(Notice),
    RefreshRequired {
        missed: u64,
    },
    /// The client is on another server now (inbox-client only): its cursors, revisions and op ids
    /// were `from`'s. Read again what is shown.
    Moved {
        from: Option<String>,
        to: String,
    },
    /// Aplos: triage's progress (`ServerMessage::TriageProgress` over a socket).
    TriageProgress(crate::triage::TriageProgress),
    /// Aplos: one event of a running chat turn (`ServerMessage::AiChat`), for the client that
    /// sent it.
    AiChat {
        run_id: String,
        event: crate::triage::AiChatEvent,
    },
}

/// A message OpenCode wrote (WriteDraft): its words, plain text without the signature, or why
/// there are none (the app's words are its own).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Written {
    pub text: String,
    pub problem: Option<WriteProblem>,
    /// The model's limit ends at this UTC ms (problem Limit), when the server said.
    pub resumes_at_ms: Option<i64>,
}
/// Why OpenCode wrote nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WriteProblem {
    /// OpenCode isn't connected here (Settings › OpenCode).
    Off,
    /// The server didn't answer in time, refused, or isn't running.
    Away,
    /// The model is at its limit.
    Limit,
    /// It answered with nothing to use.
    Empty,
    /// The person switched the AI off for this account (Settings › AI): nothing was sent.
    AccountOff,
    /// The model is one of OpenCode's free ones, which only answer inside OpenCode.
    FreeModel,
    /// No model was picked for writing with OpenCode, and its own default may cost.
    NoModel,
}
/// Short replies OpenCode offers for a conversation's newest message (SuggestReplies): none when
/// it doesn't plainly ask the person something, or OpenCode is off or unsure.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Suggested {
    /// The message they answer.
    pub message: String,
    pub replies: Vec<String>,
}
/// Cleanup's group: one sender's conversations in an account's inbox.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SenderGroup {
    pub account: String,
    /// The sender's address, lowercased.
    pub sender: String,
    /// The name on their newest message; their address when it has none.
    pub name: String,
    /// Their conversations in the inbox, newest first.
    pub conversations: Vec<String>,
    /// How many of those have something unread.
    pub unread: u32,
    pub latest_ms: i64,
    /// The newest conversation's subject.
    pub subject: String,
    /// Their newest message that can be unsubscribed from, the conversation it's in, and how
    /// (its List-Unsubscribe): None when none of theirs can.
    pub unsubscribe: Option<(String, String, crate::mail::Unsubscribe)>,
}
/// What the person chose about a sender (`Command::SenderChoice`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SenderChoiceKind {
    /// Cleanup leaves them out.
    Keep,
    /// The screener lets their mail into the inbox.
    Yes,
    /// The screener keeps their mail out of the inbox.
    No,
    /// Route future mail from this sender to Important (People).
    Important,
    /// Route future mail from this sender to Feed (Newsletters).
    Feed,
    /// Route future mail from this sender to Other.
    Other,
}
