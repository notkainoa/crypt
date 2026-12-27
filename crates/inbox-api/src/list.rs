//! Lists, rows, search and what arrived.
use crate::{Card, Count, Impostor, LocalClock, PresetId, Route, Tab};
use serde::{Deserialize, Serialize};

/// Search scope prefix for a saved inbox split. Ordinary mailbox searches include its history.
pub const SPLIT_SCOPE: &str = "@split:";

#[derive(Clone, Debug, PartialEq, Eq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct Key {
    pub account: String,
    pub id: String,
}
impl Key {
    /// Opaque, stable identity shared by row selection and reveal targets.
    pub fn row_key(&self) -> String {
        let escape = |s: &str| {
            s.replace('%', "%25")
                .replace(':', "%3A")
                .replace('/', "%2F")
        };
        format!("thread:{}:{}", escape(&self.account), escape(&self.id))
    }
    pub fn new(a: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            account: a.into(),
            id: id.into(),
        }
    }
}
/// A split of the person's own: its name on the tab and the search it saves.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SavedSplit {
    pub id: String,
    pub name: String,
    pub query: String,
}

/// Inspect an inbox without navigating or resetting the open desktop's retained freshness.
#[derive(Debug, Serialize, Deserialize)]
pub enum SplitRead {
    Counts,
    Members(Vec<Key>),
    Page { split: String, text: String, unread_only: bool, limit: usize, after: Option<String> },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SplitCount {
    pub id: String,
    pub name: String,
    pub total: usize,
    pub unread: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub more: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub unread_more: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SplitMember {
    pub key: Key,
    pub split: String,
    pub saved: Vec<String>,
}

/// Agent triage for the newest non-draft message, using the reader's automation
/// classifier and the search engine's is:unanswered predicate.
#[derive(Debug, Serialize, Deserialize)]
pub struct ConversationTriage {
    pub key: Key,
    pub last_sender_is_me: bool,
    pub awaiting_my_reply: bool,
    pub is_automated: bool,
    pub has_unsubscribe: bool,
}

/// A conversation as the person saw it when they acted on it. One with unread mail newer than this stays
/// where it is: what they asked for wasn't meant for mail they haven't seen. Marked read, only what they saw is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    pub key: Key,
    /// How many messages its row said. None behind a sender's closed row, which doesn't say.
    pub messages: Option<usize>,
    /// The date of the newest.
    pub date_ms: i64,
    /// What was asked leaves it where it is (a star, a read mark, a label added): done whatever came.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stays: bool,
}

/// A mailbox's row changes since a revision, net per conversation, oldest first.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangeFeed {
    /// The changed rows as they are now (every change but Left, up to 500), so a row read on
    /// another device patches in place without asking again.
    pub rows: Vec<Summary>,
    /// The revision these bring the list to.
    pub revision: u64,
    pub changes: Vec<RowChange>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowChange {
    pub key: Key,
    pub kind: RowChangeKind,
    /// The row's date now (the list's order key) and before (where it was).
    pub date_ms: Option<i64>,
    pub old_date_ms: Option<i64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RowChangeKind {
    /// New in this mailbox: insert at date_ms.
    Appeared,
    /// Gone from it: remove.
    Left,
    /// Still here at a new date: move from old_date_ms to date_ms (and refresh).
    Moved,
    /// Still here, same place: refresh its facts (unread, star, preview, count).
    Changed,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ViewQuery {
    pub preset: PresetId,
    pub route: Route,
    /// A flat list of the mailbox's currently unread conversations, newest first. Filter
    /// before paging; a row's presentation freshness can differ from its unread state.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread_only: bool,
    /// Inspect rows without changing the foreground view's retained freshness.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub passive: bool,
    /// One row a sender, in the lists that fold (`crate::fold`); None: every conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold: Option<crate::Fold>,
    pub epoch: u64,
    pub after: Option<String>,
    pub limit: usize,
    pub at_revision: Option<u64>,
}
impl ViewQuery {
    pub fn new(preset: PresetId) -> Self {
        Self {
            preset,
            route: Route::default(),
            unread_only: false,
            passive: false,
            fold: None,
            epoch: 0,
            after: None,
            limit: 64,
            at_revision: None,
        }
    }
}
/// A person on a list row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    /// Their clean display name; their whole address when they gave none. Never cut short.
    pub name: String,
    pub address: Option<String>,
    /// One of the account's own addresses (its address or a send-as alias): word it "me".
    pub me: bool,
    /// True for a sender. False for a recipient, listed instead of the senders when every
    /// message is the person's own (Sent, a reply not yet answered, provider drafts).
    pub sender: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub key: Key,
    /// Row facts: `date` (the newest message), `unread`/`unread_count`, `messages`,
    /// `starred`, `attachment`, `draft`, `invite`, `sender` and `preview` (both clean),
    /// `category` (the bundle; "People" is never bundled) and `basis` (why).
    pub facts: Card,
    /// The row's names joined for display: first names when several, "me" for the person,
    /// the recipients when every message is the person's own. Prefer `people` to word it.
    pub participants: String,
    /// Senders in order of first appearance (up to 8), or the newest message's recipients
    /// when every message is the person's own.
    pub people: Vec<Participant>,
    /// The person the row is about: the first sender who isn't the person, else the first
    /// recipient. Clean, never "me".
    pub lead: String,
    pub mailboxes: Vec<String>,
    pub fresh: bool,
    /// Round 24: the row's newest message looks like someone it isn't (the impostor guard): sure
    /// enough to warn about, or any sign of it while the row could show a code (which isn't
    /// offered then). None for nearly all mail on purpose.
    #[serde(default)]
    pub impostor: Option<Impostor>,
    /// The scam warning to show on the row, in words ("Not Ana's usual address, asks for
    /// money"): show it whenever it's there, in every list, and nothing when it isn't. Never
    /// decided or worded by a client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// The sign-in its newest message holds, read only while that's fresh and its subject or
    /// start says sign in (inbox_core::signin); None otherwise, and for nearly all mail.
    #[serde(default)]
    pub signin: Option<SignInFacts>,
    /// Pinned to the top of its inbox/split by the user.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Watched by the user: new replies always notify even when general notifications are muted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watched: bool,
    /// Reply all reaches someone Reply doesn't: more than one person besides the account's own
    /// addresses among the senders and the newest message's To and Cc. True from an engine
    /// that doesn't say, so Reply all stays offered.
    #[serde(default = "offered")]
    pub reply_all: bool,
    /// Aplos: the row's triage (placement, one-line summary, up to two actions); None before
    /// triage has anything for it, and from an engine without Aplos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage: Option<crate::triage::ThreadTriageRow>,
}
fn offered() -> bool {
    true
}
/// What the engine read of a fresh sign-in message beyond the row's own words: its link (https,
/// on the sender's own domain) and when it says it stops working.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInFacts {
    pub link: Option<String>,
    /// ms since the Unix epoch: the message's date plus the time it says it lasts.
    pub expires: Option<i64>,
    /// It asks for a device code (`signin::asks_for_device_code`), perhaps past the row's own words: no
    /// code or link of it is offered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub device_code: bool,
    /// It is a security warning (`signin::is_security_warning`), perhaps only in its HTML: no
    /// sign-in link is offered from it (a real code, if any, is never held back).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub security_alert: bool,
    /// It couldn't be read, or not by the impostor guard: no code or link of it is offered, whatever the
    /// row's own words have.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held_back: bool,
    /// Its sign-in code, to copy: read from all of its words, and never while only their start is here
    /// (a preview can end in the middle of a number).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_to_copy: Option<String>,
    /// The login code, where the whole message leaves no doubt which it is and its sender's domain is
    /// proven (inbox_core::login_code): the only one a card may show over other apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}
impl SignInFacts {
    /// Whether nothing of it is offered, neither a code nor a link.
    pub fn offers_none(&self) -> bool {
        self.device_code || self.held_back
    }
}
/// Where a search matched, as UTF-8 byte ranges into the row's own strings, for highlighting.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Matches {
    pub subject: Vec<(usize, usize)>,
    pub sender: Vec<(usize, usize)>,
    pub participants: Vec<(usize, usize)>,
    pub preview: Vec<(usize, usize)>,
    /// People in the conversation whose address matched (at most 8), with ranges into
    /// `address`: show why a result matched when the name did not. Who wrote in it first
    /// (`sender`), then who it only went to; never the person themself. The row's own facts say
    /// who it is from, whatever matched.
    pub addresses: Vec<AddressMatch>,
    /// A short excerpt of the newest message body that matched (about 60 characters before
    /// the match and 120 after, whitespace collapsed, "…" where cut), with its ranges. None
    /// when no body matched (the match was in a name, subject or address).
    pub body: Option<Excerpt>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressMatch {
    pub name: String,
    pub address: String,
    pub ranges: Vec<(usize, usize)>,
    /// They wrote a message in the conversation; false: it only went to them.
    #[serde(default)]
    pub sender: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Excerpt {
    pub text: String,
    pub ranges: Vec<(usize, usize)>,
}
/// An operator the search did not use, and why, so the app can say so ("before: needs a date
/// like 2026-11-01"). Reasons: "badDate", "badAge", "unknownIs", "unknownHas", "noSuchMailbox",
/// "orNeedsText", "leftOut" (a word with a minus: what was found may have it), "noWords" (signs alone).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejected {
    pub token: String,
    #[serde(with = "inbox_domain::statics")]
    pub reason: inbox_domain::statics::Text,
}
/// An action's (or its undo's) outcome over every message it took: `done` (made, or already so),
/// `changed_elsewhere` (left as it is now: changed on the server or another device since; for
/// an undo, no longer as the action left it), `refused` (the server said no), `gone`
/// (deleted meanwhile), `pending` (still to send).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSummary {
    pub done: usize,
    pub changed_elsewhere: usize,
    pub refused: usize,
    pub gone: usize,
    pub pending: usize,
    /// The same by conversation, as the notices count (round 9, the frame's note: "Archived
    /// 4" counts conversations, so its summary must too). A conversation is pending while any of
    /// its messages is, else refused if any was, else changed elsewhere if any was, else done
    /// if any was done, else gone.
    pub conversations: ConversationCounts,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationCounts {
    pub done: usize,
    pub changed_elsewhere: usize,
    pub refused: usize,
    pub gone: usize,
    pub pending: usize,
}
/// One account's part of a bundled action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkPart {
    pub account: String,
    pub op: i64,
    pub conversations: usize,
    pub summary: ActionSummary,
}
/// A message that matched FindInConversation: ranges into its header's `sender` and into its
/// Reader `text`. `loaded` false: its text isn't here yet and it matched by its preview
/// (`text` ranges are then empty); open it to see where.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MessageMatch {
    pub message: String,
    pub sender: Vec<(usize, usize)>,
    pub text: Vec<(usize, usize)>,
    pub loaded: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchHit {
    /// The conversation as a list row, with the same facts as View rows.
    pub row: Summary,
    pub matches: Matches,
    /// Round 13: found by the provider's own search (SearchServer: IMAP SEARCH), not by this
    /// Mac's index; false from SearchMail.
    pub server: bool,
}
/// Matches from Gmail's native query or IMAP SEARCH, with successfully searched
/// accounts, truncated results, and accounts skipped or unavailable.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerSearch {
    #[serde(default)]
    pub ran: bool,
    #[serde(default)]
    pub messages: Vec<Key>,
    #[serde(default)]
    pub partial: Vec<String>,
    pub hits: Vec<SearchHit>,
    pub searched: Vec<String>,
    pub not_searched: Vec<(String, String)>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchPage {
    pub revision: u64,
    /// The first page's first `top` hits are top results (an exact subject, an exact sender,
    /// mail from the people written to most): show them as such above the date-ordered ones,
    /// which list them again in their place. 0 on later pages.
    pub top: usize,
    pub hits: Vec<SearchHit>,
    /// Every matching conversation in the scope, not just this page, counted up to 1,000.
    pub total: usize,
    /// More than `total` match: say "more than 1,000".
    pub more: bool,
    pub next: Option<String>,
    /// Messages not yet in the search index (a new version indexing existing mail): results
    /// can be incomplete while this is above 0.
    pub indexing: usize,
    /// Mail changed since the first page. The order stays the first page's (no page repeats or
    /// skips a conversation); rows show their current facts, and a conversation that is gone
    /// is left out. Search again to see new matches.
    pub changed: bool,
    pub rejected: Vec<Rejected>,
    /// Who the words name: people and organisations (at most three, the first page only),
    /// shown above the conversations. Empty when the words hold from: or to:.
    #[serde(default)]
    pub entities: Vec<EntityHit>,
    /// The hits are best first (who they're with, the split, where the words matched, then how
    /// recent), not newest first: no day headings among them, and `top` is 0.
    #[serde(default)]
    pub ranked: bool,
}
/// A person or an organisation the words name: matched by name, address or domain (a word's
/// start, inside a word, or a letter or two off), the people the person writes to above those
/// who only send. Choosing one scopes the search to it: `from:` and `address`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EntityHit {
    pub kind: EntityKind,
    /// As shown: a person's name, or an organisation's as its people write it ("ExampleCo"),
    /// else its domain.
    pub name: String,
    /// A person's address, or an organisation's domain ("example.org"), lowercase.
    pub address: String,
    /// Byte ranges in `name` that match a word typed (its start); none for a match a typo away.
    pub ranges: Vec<(usize, usize)>,
    /// Conversations with them: theirs, and the person's to them.
    pub conversations: usize,
    /// The person has written to them.
    pub written: bool,
    /// Their newest message, or the person's newest to them, UTC ms.
    pub last_ms: i64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EntityKind {
    Person,
    Organisation,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stack {
    #[serde(with = "inbox_domain::statics")]
    pub id: inbox_domain::statics::Text,
    #[serde(with = "inbox_domain::statics")]
    pub name: inbox_domain::statics::Text,
    pub count: Count,
    pub senders: Vec<String>,
    pub newest: i64,
    pub archivable: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Row {
    Heading {
        key: String,
        label: String,
        count: usize,
    },
    Thread(Summary),
    Stack(Stack),
    /// A sender's conversations as one row (only where the query asked to fold).
    Sender(Box<crate::SenderFold>),
    More {
        #[serde(with = "inbox_domain::statics")]
        section: inbox_domain::statics::Text,
        hidden: Count,
    },
    Member {
        row: Summary,
        #[serde(with = "inbox_domain::statics")]
        stack: inbox_domain::statics::Text,
        last: bool,
    },
}
impl Row {
    pub fn key(&self) -> String {
        match self {
            Self::Heading { key, .. } => key.clone(),
            Self::Thread(r) | Self::Member { row: r, .. } => r.key.row_key(),
            Self::Stack(s) => format!("stack:{}", s.id),
            Self::Sender(s) => format!("sender:{}", s.id),
            Self::More { section, .. } => format!("more:{section}"),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Section {
    #[serde(with = "inbox_domain::statics")]
    pub id: inbox_domain::statics::Text,
    #[serde(with = "inbox_domain::statics")]
    pub name: inbox_domain::statics::Text,
    pub count: Count,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListPage {
    /// The position of `rows[0]` in the whole list (0 at the top): "3 of 401" after a reload
    /// that starts further down, or after "Go to date" (ViewQuery.after = "date:<local midnight
    /// UTC ms>", which lands on that day's heading or first conversation, or the next older).
    pub first_ordinal: usize,
    /// How many conversations are above rows[0] (headings, bundles and More rows not counted):
    /// with `count.total`, "3 of 401" (the first conversation row is first_conversation + 1).
    pub first_conversation: usize,
    pub revision: u64,
    pub epoch: u64,
    pub clock: LocalClock,
    pub title: String,
    pub rows_total: usize,
    pub count: Count,
    pub rows: Vec<Row>,
    pub next: Option<String>,
    pub sections: Vec<Section>,
    pub tabs: Vec<Tab>,
    #[serde(default, with = "inbox_domain::statics::opt")]
    pub active_tab: Option<inbox_domain::statics::Text>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Arrival {
    pub seq: i64,
    /// The conversation (open it with this key).
    pub key: Key,
    pub message: String,
    /// The sender's clean name, else address.
    pub from: String,
    pub address: Option<String>,
    pub subject: String,
    pub preview: String,
    /// When it arrived here, and the message's own date (UTC ms).
    pub arrived_ms: i64,
    pub date_ms: i64,
    /// The conversation is watched by the user: always post a notification.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watched: bool,
    /// This message's own code, as `SignInFacts::code_to_copy`: the list can still have the
    /// conversation's last one, or be from before the text came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_to_copy: Option<String>,
    /// Whether `code_to_copy` came from the strict authenticated login-code reader
    /// (`inbox_core::login_code::popup_code`) rather than the heuristic preview extractor.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub code_verified: bool,
    /// Post-HTML security-warning check (`signin::is_security_warning`), computed once arrival
    /// hydration finishes so notifications do not rely on a pre-HTML list row.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub security_alert: bool,
    /// Some text or HTML body part has not arrived whole yet, so notifications must not fall back
    /// to a preview sign-in link before the HTML is checked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub body_incomplete: bool,
    /// The impostor guard found something in this message, or it couldn't be read: it's told of as any
    /// mail, never as a sign-in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held_back: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArrivalPage {
    pub items: Vec<Arrival>,
    /// The newest seq there is: ask again with it.
    pub last: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Target {
    Thread(Key),
    /// Several conversations at once, one action with one undo (the demo's; an account's own go by
    /// SubmitMailKeys).
    Threads(Vec<Key>),
    #[serde(with = "inbox_domain::statics")]
    Stack(inbox_domain::statics::Text),
}

/// A search hit is one message, even when several messages share a thread.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MessageHit {
    pub message_id: String,
    pub conversation_id: String,
    pub account: String,
    pub from: crate::mail::Person,
    pub to: Vec<crate::mail::Person>,
    pub cc: Vec<crate::mail::Person>,
    pub date_ms: i64,
    pub subject: String,
    pub snippet: String,
    pub unread: bool,
    #[serde(flatten)]
    pub headers: crate::MessageHeaders,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WatchEvent {
    pub seq: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub account: String,
    pub at_ms: i64,
    pub message_id: Option<String>,
    pub conversation_id: Option<String>,
    pub operation: Option<i64>,
    pub detail: Option<String>,
}
