//! Aplos: AI triage, summaries, suggested actions, the AI chat sidebar and the AI settings, as
//! they travel. Types alone (native and wasm; no store, network or keychain).
//!
//! The model is two axes. **Where** a conversation lives: its `AplosJob` decides a
//! `SidebarBucket` (Home, or one of the three buckets), and on Home a `HomeSection` (one of the
//! inbox's four tabs). **How much** of it shows: its `Treatment` (a line, a brief, the whole
//! thing, or hidden from Home). Rows carry a compact `ThreadTriageRow` (`Summary.triage`); the
//! reader carries the full `ThreadTriage` (`ReaderPage.triage`).
//!
//! Slugs are stable: the store keeps them (`slug()` / `from_slug()`), and serde writes the same
//! snake_case words. Aliases are read at the wire's edge only, never written. Button labels are
//! the engine's own templates, never free-form model text; URLs, codes and attachments come from
//! what the engine verified in the mail, never from the model.
use crate::Key;
use serde::{Deserialize, Serialize};
/// The projection's Aplos scopes and Home section ids (inbox-core's, for every side).
pub use inbox_core::views::{BUCKET_EVERYTHING_ELSE, BUCKET_NEWSLETTERS, BUCKET_RECORDS, BUCKET_SCOPES, HOME_SCOPE, HOME_SECTIONS, is_bucket_scope, is_home_kind, split_section_id, windowed_scope};

/// Most action pills a row shows (Secondary on the left, Primary rightmost).
pub const MAX_ROW_ACTIONS: usize = 2;
/// Most contextual actions under a conversation in the reader.
pub const MAX_READER_ACTIONS: usize = 4;
/// Most quick-reply chips under a conversation.
pub const MAX_QUICK_REPLIES: usize = 3;
/// The longest row summary kept (characters): 55 to 90 reads best.
pub const SHORT_SUMMARY_MAX_CHARS: usize = 110;
/// Most conversation keys one `TriageRetriage` takes; more is refused (Invalid).
pub const MAX_RETRIAGE_KEYS: usize = 25;
/// The daily background token budget a new profile starts with.
pub const DEFAULT_DAILY_TOKEN_CAP: u64 = 150_000;

// ---------------------------------------------------------------------------------------------
// Taxonomy
// ---------------------------------------------------------------------------------------------

/// What a conversation is for the person: the triage's one decision, from which its bucket,
/// Home section and treatment follow (`default_bucket`, `default_section`, `default_treatment`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AplosJob {
    /// Someone asks something of the person: Home › Needs you.
    Ask,
    /// News about something under way (shipping, travel, an account): Home › Updates.
    Update,
    /// Something to read (a newsletter): the Newsletters bucket.
    Read,
    /// A person writing for the first time: Home › New people.
    #[serde(alias = "newPerson")]
    NewPerson,
    /// A receipt, statement or record to keep: Receipts & Records.
    Record,
    /// Everything else (promotions, social, notifications no one acts on): Everything Else.
    #[default]
    Other,
}

impl AplosJob {
    pub const ALL: [AplosJob; 6] = [AplosJob::Ask, AplosJob::Update, AplosJob::Read, AplosJob::NewPerson, AplosJob::Record, AplosJob::Other];

    /// The stored slug (also its serde name).
    pub fn slug(self) -> &'static str {
        match self {
            AplosJob::Ask => "ask",
            AplosJob::Update => "update",
            AplosJob::Read => "read",
            AplosJob::NewPerson => "new_person",
            AplosJob::Record => "record",
            AplosJob::Other => "other",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        Some(match slug {
            "ask" => AplosJob::Ask,
            "update" => AplosJob::Update,
            "read" => AplosJob::Read,
            "new_person" | "newPerson" => AplosJob::NewPerson,
            "record" => AplosJob::Record,
            "other" => AplosJob::Other,
            _ => return None,
        })
    }

    /// Where this job lives unless the person moved it.
    pub fn default_bucket(self) -> SidebarBucket {
        match self {
            AplosJob::Ask | AplosJob::Update | AplosJob::NewPerson => SidebarBucket::Home,
            AplosJob::Read => SidebarBucket::Newsletters,
            AplosJob::Record => SidebarBucket::ReceiptsRecords,
            AplosJob::Other => SidebarBucket::EverythingElse,
        }
    }

    /// Its Home tab, for a job that lives on Home (a thread awaiting the person's reply's answer
    /// goes to Waiting on instead: `HomeSection::for_job`).
    pub fn default_section(self) -> Option<HomeSection> {
        match self {
            AplosJob::Ask => Some(HomeSection::NeedsYou),
            AplosJob::Update => Some(HomeSection::Updates),
            AplosJob::NewPerson => Some(HomeSection::NewPeople),
            AplosJob::Read | AplosJob::Record | AplosJob::Other => None,
        }
    }

    /// How much of it shows by default.
    pub fn default_treatment(self) -> Treatment {
        match self {
            AplosJob::Ask => Treatment::Brief,
            AplosJob::Update => Treatment::Line,
            AplosJob::Read | AplosJob::NewPerson => Treatment::Full,
            AplosJob::Record | AplosJob::Other => Treatment::Hidden,
        }
    }
}

/// Where a conversation lives in the sidebar: Home (the Inbox with its four tabs) or a bucket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarBucket {
    #[default]
    #[serde(alias = "inbox")]
    Home,
    #[serde(alias = "receiptsRecords", alias = "records", alias = "receipts")]
    ReceiptsRecords,
    Newsletters,
    #[serde(alias = "everythingElse", alias = "other")]
    EverythingElse,
}

impl SidebarBucket {
    pub const ALL: [SidebarBucket; 4] = [SidebarBucket::Home, SidebarBucket::ReceiptsRecords, SidebarBucket::Newsletters, SidebarBucket::EverythingElse];
    /// The three buckets that aren't Home, in sidebar order.
    pub const BUCKETS: [SidebarBucket; 3] = [SidebarBucket::ReceiptsRecords, SidebarBucket::Newsletters, SidebarBucket::EverythingElse];

    /// The stored slug (also its serde name).
    pub fn slug(self) -> &'static str {
        match self {
            SidebarBucket::Home => "home",
            SidebarBucket::ReceiptsRecords => "receipts_records",
            SidebarBucket::Newsletters => "newsletters",
            SidebarBucket::EverythingElse => "everything_else",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        Some(match slug {
            "home" | "inbox" => SidebarBucket::Home,
            "receipts_records" | "receiptsRecords" | "records" | "receipts" => SidebarBucket::ReceiptsRecords,
            "newsletters" => SidebarBucket::Newsletters,
            "everything_else" | "everythingElse" | "other" => SidebarBucket::EverythingElse,
            _ => return None,
        })
    }

    /// The list scope that lists it (`MailScope::Mailbox(scope_str())`; Home is every inbox).
    pub fn scope_str(self) -> &'static str {
        match self {
            SidebarBucket::Home => "@inboxes",
            SidebarBucket::ReceiptsRecords => inbox_core::views::BUCKET_RECORDS,
            SidebarBucket::Newsletters => inbox_core::views::BUCKET_NEWSLETTERS,
            SidebarBucket::EverythingElse => inbox_core::views::BUCKET_EVERYTHING_ELSE,
        }
    }

    pub fn from_scope(scope: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.scope_str() == scope)
    }

    /// Its name in the sidebar.
    pub fn label(self) -> &'static str {
        match self {
            SidebarBucket::Home => "Inbox",
            SidebarBucket::ReceiptsRecords => "Receipts & Records",
            SidebarBucket::Newsletters => "Newsletters",
            SidebarBucket::EverythingElse => "Everything Else",
        }
    }
}

/// One of Home's four tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeSection {
    #[default]
    #[serde(alias = "needsYou", alias = "do_now", alias = "doNow", alias = "important")]
    NeedsYou,
    Updates,
    #[serde(alias = "newPeople")]
    NewPeople,
    #[serde(alias = "waitingOn", alias = "follow_up", alias = "followUp")]
    WaitingOn,
}

impl HomeSection {
    pub const ALL: [HomeSection; 4] = [HomeSection::NeedsYou, HomeSection::Updates, HomeSection::NewPeople, HomeSection::WaitingOn];

    /// The tab id: `inbox_core::views::HOME_SECTIONS`, the Splits preset's section ids and the
    /// `@home` rows' kind.
    pub fn slug(self) -> &'static str {
        match self {
            HomeSection::NeedsYou => inbox_core::views::HOME_NEEDS_YOU,
            HomeSection::Updates => inbox_core::views::HOME_UPDATES,
            HomeSection::NewPeople => inbox_core::views::HOME_NEW_PEOPLE,
            HomeSection::WaitingOn => inbox_core::views::HOME_WAITING_ON,
        }
    }

    /// A tab id or a legacy one (`important`, `do_now`, `follow_up`, …).
    pub fn from_slug(slug: &str) -> Option<Self> {
        let canonical = inbox_core::views::split_section_id(slug)?;
        Self::ALL.into_iter().find(|s| s.slug() == canonical)
    }

    /// Its name on the tab.
    pub fn label(self) -> &'static str {
        match self {
            HomeSection::NeedsYou => "Needs you",
            HomeSection::Updates => "Updates",
            HomeSection::NewPeople => "New people",
            HomeSection::WaitingOn => "Waiting on",
        }
    }

    /// The tab a Home job lands in: Waiting on whenever the person awaits a reply, else the
    /// job's own (None for a job that doesn't live on Home).
    pub fn for_job(job: AplosJob, awaiting_reply: bool) -> Option<Self> {
        let own = job.default_section()?;
        Some(if awaiting_reply { HomeSection::WaitingOn } else { own })
    }
}

/// How much of a conversation shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Treatment {
    /// One line: the row summary stands for it.
    Line,
    /// A brief: the row summary plus a reader summary card.
    Brief,
    /// Read in full; nothing is shortened.
    #[default]
    Full,
    /// Out of Home (in its bucket).
    Hidden,
}

impl Treatment {
    pub fn slug(self) -> &'static str {
        match self {
            Treatment::Line => "line",
            Treatment::Brief => "brief",
            Treatment::Full => "full",
            Treatment::Hidden => "hidden",
        }
    }
    pub fn from_slug(slug: &str) -> Option<Self> {
        Some(match slug {
            "line" => Treatment::Line,
            "brief" => Treatment::Brief,
            "full" => Treatment::Full,
            "hidden" => Treatment::Hidden,
            _ => return None,
        })
    }
}

/// Where a conversation's triage stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageState {
    /// Queued; the deterministic placement shows meanwhile.
    #[default]
    Pending,
    /// Placed by facts, heuristics or kind memory (no model yet, or none needed).
    Seeded,
    /// Decided.
    Ready,
    /// New mail came after the decision: shown as it was until it is decided again.
    Stale,
    /// Gave up (budget, provider, malformed answers): the deterministic placement shows.
    Failed,
}

impl TriageState {
    pub fn slug(self) -> &'static str {
        match self {
            TriageState::Pending => "pending",
            TriageState::Seeded => "seeded",
            TriageState::Ready => "ready",
            TriageState::Stale => "stale",
            TriageState::Failed => "failed",
        }
    }
    pub fn from_slug(slug: &str) -> Option<Self> {
        Some(match slug {
            "pending" => TriageState::Pending,
            "seeded" => TriageState::Seeded,
            "ready" | "done" => TriageState::Ready,
            "stale" => TriageState::Stale,
            "failed" | "error" => TriageState::Failed,
            _ => return None,
        })
    }
    /// Whether the projection places the conversation by this decision.
    pub fn places(self) -> bool {
        matches!(self, TriageState::Seeded | TriageState::Ready | TriageState::Stale)
    }
}

/// What decided a placement, for \"Why it's here\".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecidedBy {
    #[default]
    Unknown,
    /// Plain facts (headers, structured data).
    Facts,
    /// The deterministic filing heuristics.
    Heuristic,
    /// The fast triage model.
    Decisions,
    /// The capable model, asked again for an unsure thread.
    Thinking,
    /// The sender's earlier mail of the same kind (no model asked).
    KindMemory,
    /// The person.
    #[serde(alias = "you")]
    User,
}

impl DecidedBy {
    pub fn slug(self) -> &'static str {
        match self {
            DecidedBy::Unknown => "unknown",
            DecidedBy::Facts => "facts",
            DecidedBy::Heuristic => "heuristic",
            DecidedBy::Decisions => "decisions",
            DecidedBy::Thinking => "thinking",
            DecidedBy::KindMemory => "kind_memory",
            DecidedBy::User => "user",
        }
    }
    pub fn from_slug(slug: &str) -> Self {
        match slug {
            "facts" => DecidedBy::Facts,
            "heuristic" => DecidedBy::Heuristic,
            "decisions" => DecidedBy::Decisions,
            "thinking" => DecidedBy::Thinking,
            "kind_memory" => DecidedBy::KindMemory,
            "user" | "you" => DecidedBy::User,
            _ => DecidedBy::Unknown,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Summaries
// ---------------------------------------------------------------------------------------------

/// Whether a reader summary is worth showing first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryEligibility {
    /// Short or human: read it in full.
    #[default]
    Skip,
    /// Offered, not opened first.
    Optional,
    /// Dense or structured: open it in Summary.
    Recommended,
}

/// A wall-clock time as written by the sender (encoded as UTC milliseconds so a zero-offset clock
/// renders the exact time written without timezone shifts). `date_only`: no time of day given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HeroWall {
    pub ms: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub date_only: bool,
}

const HERO_MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Zero-offset wall clock aligned to the user's local calendar day so a `HeroWall` renders
/// exactly the wall time written by the sender without timezone conversion.
pub fn hero_wall_clock(clock: &inbox_core::LocalClock) -> inbox_core::LocalClock {
    let mut c = inbox_core::LocalClock::new(
        clock.now_ms.saturating_add(i64::from(clock.offset_s) * 1000),
        0,
    );
    c.hour12 = clock.hour12;
    c
}

/// Format a civil date-only UTC timestamp as `"Jan 5"` (always UTC / zero offset, never shifts
/// calendar days across timezones and never appends a time of day).
pub fn format_date_only_utc(ms: i64) -> String {
    let utc = inbox_core::LocalClock::new(0, 0);
    let c = utc.civil(ms);
    let mon = HERO_MONTHS_SHORT
        .get(c.month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("Jan");
    format!("{mon} {}", c.day)
}

/// Format a `HeroWall` in canonical UTC ISO form: `"YYYY-MM-DD"` when `date_only`, else `"YYYY-MM-DD HH:MM"`.
pub fn format_hero_wall_iso(wall: &HeroWall) -> String {
    let utc = inbox_core::LocalClock::new(0, 0);
    let c = utc.civil(wall.ms);
    if wall.date_only {
        format!("{:04}-{:02}-{:02}", c.year, c.month, c.day)
    } else {
        format!("{:04}-{:02}-{:02} {:02}:{:02}", c.year, c.month, c.day, c.hour, c.minute)
    }
}

/// Format a `HeroWall` for display using a zero-offset wall clock:
/// - `date_only == true`: renders `"Jan 5"` in UTC (never shifts days in PST/UTC/Tokyo and never adds a time).
/// - `date_only == false`: renders the sender's wall-clock date and time via `hero_wall_clock(clock)`.
pub fn format_hero_wall(wall: &HeroWall, clock: &inbox_core::LocalClock) -> String {
    if wall.date_only {
        format_date_only_utc(wall.ms)
    } else {
        hero_wall_clock(clock).full_date(wall.ms)
    }
}

/// Format the second wall time of a pair (e.g. flight arrival or booking end): collapses to the
/// time alone when it falls on the same civil day as `first`, and stays date-only when `wall.date_only`.
pub fn format_hero_wall_then(
    first: Option<&HeroWall>,
    wall: &HeroWall,
    clock: &inbox_core::LocalClock,
) -> String {
    if wall.date_only {
        return format_date_only_utc(wall.ms);
    }
    let wc = hero_wall_clock(clock);
    let same_day = first
        .is_some_and(|f| f.ms.div_euclid(86_400_000) == wall.ms.div_euclid(86_400_000));
    if same_day {
        wc.time(wall.ms)
    } else {
        wc.full_date(wall.ms)
    }
}

/// Where a package is in transit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeroPackageStage {
    Preparing,
    #[default]
    Shipped,
    OutForDelivery,
    Delivered,
    Problem,
}

/// Kind of reservation or booking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeroBookingKind {
    Hotel,
    Restaurant,
    Event,
}

/// Kind of monetary total.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeroTotalKind {
    Receipt,
    Invoice,
    Refund,
}

/// Typed, deterministic hero fact extracted from the newest non-impostor message in a thread.
/// Mirrors `inbox_engine::ai::glance::Glance` as a serde-serializable wire/storage type so the
/// Summary card and compact strip can render it at 0 ms before any LLM finishes, with typed
/// glyphs and wall-clock formatting.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HeroFact {
    Code {
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        for_what: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<String>,
    },
    Package {
        stage: HeroPackageStage,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        carrier: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arrives: Option<HeroWall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<String>,
    },
    Flight {
        number: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        airline: Option<String>,
        #[serde(default)]
        from: String,
        #[serde(default)]
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        departs: Option<HeroWall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arrives: Option<HeroWall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirmation: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<String>,
    },
    Booking {
        #[serde(rename = "booking_kind")]
        kind: HeroBookingKind,
        #[serde(default)]
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        starts: Option<HeroWall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ends: Option<HeroWall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirmation: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<String>,
    },
    Total {
        #[serde(rename = "total_kind")]
        kind: HeroTotalKind,
        amount: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due: Option<HeroWall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<String>,
    },
}

/// One verbatim fact from the mail (an amount, a code, a date, a tracking number).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryFact {
    pub label: String,
    /// Exactly as the mail has it (checked against its visible text).
    pub value: String,
    /// Offer a one-click copy (codes, amounts, numbers).
    #[serde(default)]
    pub copyable: bool,
}

/// A conversation's reader summary.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSummary {
    /// The one-sentence takeaway (also shown on the collapsed summary strip and search index).
    pub lead: String,
    /// Optional 2–3 tight, non-overlapping action items for multi-ask human emails.
    /// Empty for single-item asks (which render `lead` as clean prose) and structured hero mail.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bullets: Vec<String>,
    /// Deterministic typed hero fact from the newest non-impostor message (preserved across LLM merges).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero: Option<HeroFact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<SummaryFact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_questions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settled: Vec<String>,
    #[serde(default)]
    pub eligibility: SummaryEligibility,
    /// The newest message it reads (an entry id): a provenance chip jumps there in Full.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance_msg_id: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Suggested actions
// ---------------------------------------------------------------------------------------------

/// Where an action shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionSlot {
    /// The row's rightmost pill.
    #[default]
    RowPrimary,
    /// The row's pill left of the primary (paired archetypes only).
    RowSecondary,
    /// The reader's contextual line under the reply dock.
    ReaderAction,
    /// A quick-reply chip.
    QuickReply,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionEmphasis {
    Primary,
    #[default]
    Secondary,
    Quiet,
    Danger,
}

/// What pressing it asks for first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationPolicy {
    /// Done at once (with Undo where it changes mail).
    #[default]
    Direct,
    /// A popover says what happens (a payment's domain, a bulk move) and asks.
    ConfirmPopover,
    /// Shown, but not allowed (an unverified link on suspicious mail): explains why.
    Blocked,
}

/// What an action does. The engine fills its payload (`url`, `code`, `draft_body`,
/// `target_*`) from verified mail; the label is a fixed template.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    QuickReply,
    AiDraftReply,
    ReplyAll,
    Archive,
    Snooze,
    FollowUp,
    OpenLink,
    TrackPackage,
    PayInvoice,
    RsvpAccept,
    RsvpDecline,
    RsvpMaybe,
    AddToCalendar,
    Unsubscribe,
    CopyCode,
    ViewAttachment,
    ReviewDoc,
    AllowSender,
    BlockSender,
    MoveBucket,
    /// A kind a newer engine offers: an older client skips it.
    #[serde(other)]
    Unknown,
}

impl ActionKind {
    /// Whether it changes mail or settings (an action from mail the model was told to distrust
    /// always asks first, whatever its policy).
    pub fn mutates(self) -> bool {
        !matches!(self, ActionKind::OpenLink | ActionKind::TrackPackage | ActionKind::CopyCode | ActionKind::ViewAttachment | ActionKind::ReviewDoc | ActionKind::AiDraftReply | ActionKind::QuickReply | ActionKind::Unknown)
    }
}

/// One suggested action. `id` is stable for its content (a hash of kind and payload), so a
/// re-triage between showing and pressing it can't make it mean something else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestedAction {
    pub id: String,
    pub kind: ActionKind,
    pub slot: ActionSlot,
    #[serde(default)]
    pub emphasis: ActionEmphasis,
    /// Short (16 characters at most on rows), from a template.
    pub label: String,
    /// A tooltip or the confirmation's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// OpenLink, TrackPackage, PayInvoice, ReviewDoc: a verified https link from the mail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// CopyCode: the code, verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// QuickReply / AiDraftReply: the words put in the composer (never sent by pressing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_body: Option<String>,
    /// MoveBucket: where to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_bucket: Option<SidebarBucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_section: Option<HomeSection>,
    #[serde(default)]
    pub confirm: ConfirmationPolicy,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub executed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dismissed: bool,
}

impl SuggestedAction {
    /// A plain action with nothing filled in beyond what every action has.
    pub fn new(id: impl Into<String>, kind: ActionKind, slot: ActionSlot, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            slot,
            emphasis: if slot == ActionSlot::RowPrimary { ActionEmphasis::Primary } else { ActionEmphasis::Secondary },
            label: label.into(),
            detail: None,
            url: None,
            code: None,
            draft_body: None,
            target_bucket: None,
            target_section: None,
            confirm: ConfirmationPolicy::Direct,
            executed: false,
            dismissed: false,
        }
    }

    /// Still offered: neither done nor dismissed, and of a kind this build knows.
    pub fn live(&self) -> bool {
        !self.executed && !self.dismissed && self.kind != ActionKind::Unknown
    }
}

/// A stable action id: FNV-1a over its kind and payload, as hex (\"act-\" + 16 digits).
pub fn action_id(kind: ActionKind, payload: &str) -> String {
    let kind = serde_kind(kind);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in kind.bytes().chain(std::iter::once(0)).chain(payload.bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("act-{h:016x}")
}

fn serde_kind(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::QuickReply => "quick_reply",
        ActionKind::AiDraftReply => "ai_draft_reply",
        ActionKind::ReplyAll => "reply_all",
        ActionKind::Archive => "archive",
        ActionKind::Snooze => "snooze",
        ActionKind::FollowUp => "follow_up",
        ActionKind::OpenLink => "open_link",
        ActionKind::TrackPackage => "track_package",
        ActionKind::PayInvoice => "pay_invoice",
        ActionKind::RsvpAccept => "rsvp_accept",
        ActionKind::RsvpDecline => "rsvp_decline",
        ActionKind::RsvpMaybe => "rsvp_maybe",
        ActionKind::AddToCalendar => "add_to_calendar",
        ActionKind::Unsubscribe => "unsubscribe",
        ActionKind::CopyCode => "copy_code",
        ActionKind::ViewAttachment => "view_attachment",
        ActionKind::ReviewDoc => "review_doc",
        ActionKind::AllowSender => "allow_sender",
        ActionKind::BlockSender => "block_sender",
        ActionKind::MoveBucket => "move_bucket",
        ActionKind::Unknown => "unknown",
    }
}

// ---------------------------------------------------------------------------------------------
// Per-conversation triage
// ---------------------------------------------------------------------------------------------

/// A row's triage (`Summary.triage`): compact, read for every visible row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadTriageRow {
    pub job: AplosJob,
    /// Where it lives now, the person's moves applied.
    pub bucket: SidebarBucket,
    /// Its Home tab; None when it lives in a bucket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<HomeSection>,
    pub treatment: Treatment,
    pub state: TriageState,
    pub decided_by: DecidedBy,
    /// The row's one-line summary (front-loaded, 55 to 90 characters); None while pending, for
    /// short human mail, and whenever prompt injection was suspected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_summary: Option<String>,
    /// A deadline the mail states (ms since the Unix epoch): Needs you sorts dated first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date_ms: Option<i64>,
    /// True when `due_date_ms` is a civil date-only deadline (stored at UTC midnight; render without time or timezone shift).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub due_date_only: bool,
    /// The person wrote last and waits for an answer: Waiting on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_reply: bool,
    /// Waiting on thread has passed its follow-up threshold (e.g. >= 3 days or promised date passed).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting_overdue: bool,
    /// Up to `MAX_ROW_ACTIONS`, live ones only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_actions: Vec<SuggestedAction>,
    /// \"Why it's here\", in a few words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// Bumped whenever any of this changes (a row cache's key part).
    pub triage_rev: u64,
}

impl ThreadTriageRow {
    /// Held to its limits: at most two live row actions, the summary within its length.
    pub fn normalized(mut self) -> Self {
        self.row_actions.retain(SuggestedAction::live);
        self.row_actions.truncate(MAX_ROW_ACTIONS);
        if let Some(s) = &mut self.short_summary
            && s.chars().count() > SHORT_SUMMARY_MAX_CHARS
        {
            *s = s.chars().take(SHORT_SUMMARY_MAX_CHARS - 1).collect::<String>() + "…";
        }
        if self.bucket != SidebarBucket::Home {
            self.section = None;
        }
        if self.bucket != SidebarBucket::Home || self.section != Some(HomeSection::WaitingOn) {
            self.waiting_overdue = false;
        }
        self
    }
}

/// A conversation's full triage (`ReaderPage.triage`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadTriage {
    pub row: ThreadTriageRow,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<ThreadSummary>,
    /// Up to `MAX_READER_ACTIONS`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reader_actions: Vec<SuggestedAction>,
    /// Up to `MAX_QUICK_REPLIES`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quick_replies: Vec<SuggestedAction>,
    /// The model's own score (uncalibrated), 0 to 1.
    #[serde(default)]
    pub confidence: f32,
    #[serde(default)]
    pub sure: bool,
    /// The mail tried to instruct the model: no AI summary, actions or why are shown for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prompt_injection_suspected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl ThreadTriage {
    /// Held to its limits (`ThreadTriageRow::normalized`, four reader actions, three quick
    /// replies), and with nothing AI-written left when prompt injection was suspected.
    pub fn normalized(mut self) -> Self {
        self.row = self.row.normalized();
        self.reader_actions.retain(SuggestedAction::live);
        self.reader_actions.truncate(MAX_READER_ACTIONS);
        self.quick_replies.retain(SuggestedAction::live);
        self.quick_replies.truncate(MAX_QUICK_REPLIES);
        if self.prompt_injection_suspected {
            self.summary = None;
            self.reader_actions.clear();
            self.quick_replies.clear();
            self.row.row_actions.clear();
            self.row.short_summary = None;
            self.row.why = None;
        }
        self
    }
}

// ---------------------------------------------------------------------------------------------
// Triage control
// ---------------------------------------------------------------------------------------------

/// The person moved a conversation (or confirmed where it is). Kept as an override above any
/// triage; `remember_sender` also keeps it as the sender's rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageFeedback {
    pub thread_key: Key,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<SidebarBucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<HomeSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub treatment: Option<Treatment>,
    #[serde(default)]
    pub remember_sender: bool,
}

fn default_true() -> bool {
    true
}

/// Which conversations a catch-up or re-triage run covers (`AiConfigView.catchup_scope`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageCatchupScope {
    #[default]
    ActiveAnd14Days,
    Last30Days,
    Last90Days,
    Everything,
}

impl TriageCatchupScope {
    pub const ALL: [Self; 4] = [
        Self::ActiveAnd14Days,
        Self::Last30Days,
        Self::Last90Days,
        Self::Everything,
    ];

    pub fn days(self) -> Option<i64> {
        match self {
            Self::ActiveAnd14Days => Some(14),
            Self::Last30Days => Some(30),
            Self::Last90Days => Some(90),
            Self::Everything => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ActiveAnd14Days => "Active inbox & last 14 days",
            Self::Last30Days => "Last 30 days",
            Self::Last90Days => "Last 90 days",
            Self::Everything => "Everything",
        }
    }
}

/// Live conversation counts per catch-up scope for instant Settings → AI previews.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageScopeCounts {
    pub active_14d: u64,
    pub last_30d: u64,
    pub last_90d: u64,
    pub everything: u64,
    pub active_14d_untriaged: u64,
    pub last_30d_untriaged: u64,
    pub last_90d_untriaged: u64,
    pub everything_untriaged: u64,
}

impl TriageScopeCounts {
    pub fn total_for(self, scope: TriageCatchupScope) -> u64 {
        match scope {
            TriageCatchupScope::ActiveAnd14Days => self.active_14d,
            TriageCatchupScope::Last30Days => self.last_30d,
            TriageCatchupScope::Last90Days => self.last_90d,
            TriageCatchupScope::Everything => self.everything,
        }
    }

    pub fn untriaged_for(self, scope: TriageCatchupScope) -> u64 {
        match scope {
            TriageCatchupScope::ActiveAnd14Days => self.active_14d_untriaged,
            TriageCatchupScope::Last30Days => self.last_30d_untriaged,
            TriageCatchupScope::Last90Days => self.last_90d_untriaged,
            TriageCatchupScope::Everything => self.everything_untriaged,
        }
    }
}

/// A learned or user-saved sender routing rule, editable in Settings → AI (`Answer::TriageRules`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageSenderRuleView {
    pub account: String,
    pub sender: String,
    pub shape: String,
    pub bucket: SidebarBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<HomeSection>,
    pub source: String,
    pub hits: u32,
    pub updated_ms: i64,
}

/// How an inbox-wide triage run chooses conversations (`Command::TriageRunInbox`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageRunMode {
    #[default]
    CatchUp,
    RetriageAll,
}

/// Outcome of an inbox-wide triage run (`Answer::TriageRun`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageRunOutcome {
    pub mode: TriageRunMode,
    pub enqueued: u64,
    pub skipped: u64,
    #[serde(default)]
    pub already_running: bool,
    #[serde(default)]
    pub demo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// How triage stands (`Command::TriageStatus`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageStatus {
    /// Triage is running now.
    pub active: bool,
    pub pending_count: u64,
    pub completed_count: u64,
    /// Paused: the day's budget is spent, the provider refused, or the person turned it off.
    pub paused: bool,
    pub daily_tokens_used: u64,
    pub daily_token_cap: u64,
    #[serde(default)]
    pub total_count: u64,
    #[serde(default)]
    pub triaged_count: u64,
    #[serde(default)]
    pub untriaged_count: u64,
    #[serde(default)]
    pub failed_count: u64,
    #[serde(default = "default_true")]
    pub auto_catchup_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_flight_mode: Option<TriageRunMode>,
    #[serde(default)]
    pub in_flight_done: u64,
    #[serde(default)]
    pub in_flight_total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub scope_counts: TriageScopeCounts,
}

impl Default for TriageStatus {
    fn default() -> Self {
        Self {
            active: false,
            pending_count: 0,
            completed_count: 0,
            paused: false,
            daily_tokens_used: 0,
            daily_token_cap: 0,
            total_count: 0,
            triaged_count: 0,
            untriaged_count: 0,
            failed_count: 0,
            auto_catchup_enabled: true,
            in_flight_mode: None,
            in_flight_done: 0,
            in_flight_total: 0,
            last_run_summary: None,
            reason: None,
            scope_counts: TriageScopeCounts::default(),
        }
    }
}

/// Triage's progress, pushed to connections that asked (`ServerMessage::TriageProgress`, after
/// `Command::AiSubscribe`) at most twice a second and on every start and stop.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageProgress {
    pub active: bool,
    pub pending: u64,
    pub done: u64,
    #[serde(default)]
    pub paused: bool,
    /// Why it paused, in the app's words' key ("budget", "auth", "off", "offline").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The newest triage revision committed (a row cache's key part).
    #[serde(default)]
    pub triage_rev: u64,
    #[serde(default)]
    pub total_count: u64,
    #[serde(default)]
    pub triaged_count: u64,
    #[serde(default)]
    pub untriaged_count: u64,
    #[serde(default)]
    pub failed_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_flight_mode: Option<TriageRunMode>,
    #[serde(default)]
    pub in_flight_done: u64,
    #[serde(default)]
    pub in_flight_total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_summary: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// AI settings
// ---------------------------------------------------------------------------------------------

/// A model provider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderId {
    #[default]
    Gemini,
    Anthropic,
    #[serde(alias = "openai")]
    OpenAi,
    #[serde(alias = "openrouter")]
    OpenRouter,
    Ollama,
    #[serde(alias = "opencode")]
    OpenCode,
}

impl AiProviderId {
    pub const ALL: [AiProviderId; 6] = [AiProviderId::Gemini, AiProviderId::Anthropic, AiProviderId::OpenAi, AiProviderId::OpenRouter, AiProviderId::Ollama, AiProviderId::OpenCode];

    pub fn slug(self) -> &'static str {
        match self {
            AiProviderId::Gemini => "gemini",
            AiProviderId::Anthropic => "anthropic",
            AiProviderId::OpenAi => "open_ai",
            AiProviderId::OpenRouter => "open_router",
            AiProviderId::Ollama => "ollama",
            AiProviderId::OpenCode => "open_code",
        }
    }
    pub fn from_slug(slug: &str) -> Option<Self> {
        Some(match slug {
            "gemini" => AiProviderId::Gemini,
            "anthropic" => AiProviderId::Anthropic,
            "open_ai" | "openai" => AiProviderId::OpenAi,
            "open_router" | "openrouter" => AiProviderId::OpenRouter,
            "ollama" => AiProviderId::Ollama,
            "open_code" | "opencode" => AiProviderId::OpenCode,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            AiProviderId::Gemini => "Google Gemini",
            AiProviderId::Anthropic => "Anthropic",
            AiProviderId::OpenAi => "OpenAI",
            AiProviderId::OpenRouter => "OpenRouter",
            AiProviderId::Ollama => "Ollama (on this Mac)",
            AiProviderId::OpenCode => "OpenCode",
        }
    }
    /// Whether it needs an API key (Ollama runs locally; OpenCode signs in its own way).
    pub fn needs_key(self) -> bool {
        !matches!(self, AiProviderId::Ollama | AiProviderId::OpenCode)
    }
    /// The environment variable a key may come from instead of the keychain.
    pub fn env_var(self) -> Option<&'static str> {
        match self {
            AiProviderId::Gemini => Some("GEMINI_API_KEY"),
            AiProviderId::Anthropic => Some("ANTHROPIC_API_KEY"),
            AiProviderId::OpenAi => Some("OPENAI_API_KEY"),
            AiProviderId::OpenRouter => Some("OPENROUTER_API_KEY"),
            AiProviderId::Ollama | AiProviderId::OpenCode => None,
        }
    }
    /// The fast triage model a new configuration starts with.
    pub fn default_triage_model(self) -> &'static str {
        match self {
            AiProviderId::Gemini => "gemini-2.5-flash",
            AiProviderId::Anthropic => "claude-haiku-4-5",
            AiProviderId::OpenAi => "gpt-5-mini",
            AiProviderId::OpenRouter => "google/gemini-2.5-flash",
            AiProviderId::Ollama => "llama3.2",
            AiProviderId::OpenCode => "",
        }
    }
    /// The capable chat model a new configuration starts with.
    pub fn default_chat_model(self) -> &'static str {
        match self {
            AiProviderId::Gemini => "gemini-2.5-pro",
            AiProviderId::Anthropic => "claude-sonnet-4-5",
            AiProviderId::OpenAi => "gpt-5",
            AiProviderId::OpenRouter => "anthropic/claude-sonnet-4.5",
            AiProviderId::Ollama => "llama3.2",
            AiProviderId::OpenCode => "",
        }
    }
    /// Curated fallback models offered when live discovery is unavailable.
    pub fn default_models(self) -> Vec<AiModelInfo> {
        let model = |id: &str, name: &str, triage: bool, chat: bool| AiModelInfo {
            id: id.to_owned(),
            display_name: Some(name.to_owned()),
            created_at: None,
            recommended_triage: triage,
            recommended_chat: chat,
        };
        match self {
            AiProviderId::Gemini => vec![
                model("gemini-2.5-flash", "Gemini 2.5 Flash", true, false),
                model("gemini-2.5-pro", "Gemini 2.5 Pro", false, true),
                model("gemini-2.5-flash-lite", "Gemini 2.5 Flash-Lite", false, false),
                model("gemini-2.0-flash", "Gemini 2.0 Flash", false, false),
            ],
            AiProviderId::Anthropic => vec![
                model("claude-haiku-4-5", "Claude Haiku 4.5", true, false),
                model("claude-sonnet-4-5", "Claude Sonnet 4.5", false, true),
                model("claude-opus-4-1", "Claude Opus 4.1", false, false),
            ],
            AiProviderId::OpenAi => vec![
                model("gpt-5-mini", "GPT-5 mini", true, false),
                model("gpt-5", "GPT-5", false, true),
                model("gpt-4.1-mini", "GPT-4.1 mini", false, false),
                model("gpt-4.1", "GPT-4.1", false, false),
            ],
            AiProviderId::OpenRouter => vec![
                model("google/gemini-2.5-flash", "Google: Gemini 2.5 Flash", true, false),
                model("anthropic/claude-sonnet-4.5", "Anthropic: Claude Sonnet 4.5", false, true),
                model("openai/gpt-5-mini", "OpenAI: GPT-5 mini", false, false),
                model("openai/gpt-5", "OpenAI: GPT-5", false, false),
                model("openrouter/auto", "OpenRouter Auto", false, false),
            ],
            AiProviderId::Ollama => vec![
                model("llama3.2", "Llama 3.2", true, true),
                model("qwen2.5:7b", "Qwen 2.5 7B", false, false),
                model("gemma3:4b", "Gemma 3 4B", false, false),
                model("mistral", "Mistral", false, false),
            ],
            AiProviderId::OpenCode => Vec::new(),
        }
    }
    /// Whether `model` is a safe, plausible model id for this provider (rejects path/query
    /// injection and cross-provider model ids).
    pub fn model_matches(self, model: &str) -> bool {
        if model.is_empty() {
            return self == AiProviderId::OpenCode;
        }
        if model.chars().any(|c| c.is_whitespace() || c.is_control())
            || model.contains('?')
            || model.contains('#')
            || model.contains("..")
            || model.contains('\\')
        {
            return false;
        }
        let lower = model.to_ascii_lowercase();
        match self {
            AiProviderId::Gemini => {
                if model.contains('/') {
                    return false;
                }
                const FOREIGN: &[&str] = &[
                    "claude-", "gpt-", "o1", "o3", "o4-", "chatgpt-", "llama", "qwen", "mistral", "mixtral",
                    "deepseek", "phi", "command-", "anthropic/", "openai/", "google/", "meta-llama/",
                ];
                !FOREIGN.iter().any(|p| lower.starts_with(p))
            }
            AiProviderId::Anthropic => !model.contains('/') && lower.starts_with("claude-"),
            AiProviderId::OpenAi => {
                if model.contains('/') {
                    return false;
                }
                const FOREIGN: &[&str] = &[
                    "claude-", "gemini-", "gemma-", "learnlm-", "llama", "qwen", "mistral", "mixtral", "deepseek",
                    "command-",
                ];
                !FOREIGN.iter().any(|p| lower.starts_with(p))
            }
            AiProviderId::OpenRouter => {
                !model.starts_with('/') && !model.ends_with('/') && model.contains('/') && !model.contains("//")
            }
            AiProviderId::Ollama => {
                if model.starts_with('/') || model.ends_with('/') || model.contains("//") {
                    return false;
                }
                const CLOUD: &[&str] = &["claude-", "gpt-4", "gpt-5", "gemini-", "o1-", "o3-", "o4-"];
                !CLOUD.iter().any(|p| lower.starts_with(p))
            }
            AiProviderId::OpenCode => true,
        }
    }
    /// Trims `model`; returns it when valid for this provider, otherwise the provider's default.
    pub fn normalize_model(self, model: &str, for_chat: bool) -> String {
        let trimmed = model.trim();
        if self.model_matches(trimmed) {
            trimmed.to_owned()
        } else if for_chat {
            self.default_chat_model().to_owned()
        } else {
            self.default_triage_model().to_owned()
        }
    }
}

/// Where a provider's model list came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiModelsSource {
    Live,
    Cached,
    #[default]
    Defaults,
}

/// One model offered by a provider.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recommended_triage: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recommended_chat: bool,
}

/// A provider's available models (`Answer::AiModels`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiModelsList {
    pub provider: AiProviderId,
    pub models: Vec<AiModelInfo>,
    pub source: AiModelsSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Where the provider's key comes from. The key itself never travels back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    #[default]
    None,
    /// The provider's environment variable (`AiProviderId::env_var`).
    Env,
    /// The macOS keychain (AiKeySet).
    Keychain,
}

/// The AI settings as any client may read them: no key, no part of one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiConfigView {
    pub provider: AiProviderId,
    pub triage_model: String,
    pub chat_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_base_url: Option<String>,
    /// Triage new mail as it comes (off: only what the person asks).
    pub auto_triage: bool,
    pub daily_token_cap: u64,
    pub daily_tokens_used: u64,
    /// The selected provider's key source.
    pub key_source: KeySource,
    /// User-authored personal context injected into triage & drafting prompts (capped at 4,000 chars).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub personal_context: String,
    /// Saved default catch-up scope for background and manual inbox triage runs.
    #[serde(default)]
    pub catchup_scope: TriageCatchupScope,
    /// Account ids with AI triage disabled.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub disabled_accounts: std::collections::BTreeSet<String>,
}

impl Default for AiConfigView {
    fn default() -> Self {
        let provider = AiProviderId::default();
        Self {
            provider,
            triage_model: provider.default_triage_model().to_owned(),
            chat_model: provider.default_chat_model().to_owned(),
            custom_base_url: None,
            auto_triage: true,
            daily_token_cap: DEFAULT_DAILY_TOKEN_CAP,
            daily_tokens_used: 0,
            key_source: KeySource::None,
            personal_context: String::new(),
            catchup_scope: TriageCatchupScope::default(),
            disabled_accounts: std::collections::BTreeSet::new(),
        }
    }
}

/// A change to the AI settings: what is Some changes, the rest stays.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiConfigPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<AiProviderId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_base_url: Option<String>,
    /// Drop the custom base URL (wins over `custom_base_url`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_custom_base_url: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_triage: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_token_cap: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catchup_scope: Option<TriageCatchupScope>,
    /// Atomically enable (`true`) or disable (`false`) AI triage for one account id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_account_enabled: Option<(String, bool)>,
}

/// A provider's connection test.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiProviderTestResult {
    pub provider: AiProviderId,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// What to say: \"Connected\", or why not.
    pub message: String,
}

// ---------------------------------------------------------------------------------------------
// AI chat
// ---------------------------------------------------------------------------------------------

/// What a chat turn reads. Stamped on every turn, so opening another email never silently
/// re-scopes an earlier one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum AiChatScope {
    #[default]
    AllMail,
    /// One conversation, kept whatever opens next.
    PinnedThread(Key),
    /// Whatever conversation is open (the one open when the turn was sent).
    FollowOpen(Option<Key>),
    Bucket(SidebarBucket),
}

/// A numbered source an answer cites (`[1]`, `[2]`, …).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiCitation {
    /// 1-based, as the answer's text writes it.
    pub index: u8,
    pub thread_key: Key,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub sender: String,
    pub subject: String,
    pub date_label: String,
    /// A short verbatim passage, for the hover.
    pub quote: String,
}

/// An action the assistant proposes; nothing happens until the person confirms it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiProposedAction {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub affected_count: usize,
    /// It came from reading mail (prompt-injection taint): always asks, never one click.
    pub tainted: bool,
    #[serde(default)]
    pub executed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_key: Option<Key>,
    pub action: SuggestedAction,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiChatRole {
    #[default]
    User,
    Assistant,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiChatMessageStatus {
    Streaming,
    #[default]
    Done,
    Cancelled,
    Failed,
}

impl AiChatMessageStatus {
    pub fn slug(self) -> &'static str {
        match self {
            AiChatMessageStatus::Streaming => "streaming",
            AiChatMessageStatus::Done => "done",
            AiChatMessageStatus::Cancelled => "cancelled",
            AiChatMessageStatus::Failed => "failed",
        }
    }
    pub fn from_slug(slug: &str) -> Self {
        match slug {
            "streaming" => AiChatMessageStatus::Streaming,
            "cancelled" => AiChatMessageStatus::Cancelled,
            "failed" => AiChatMessageStatus::Failed,
            _ => AiChatMessageStatus::Done,
        }
    }
}

/// One turn of a chat.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiChatMessage {
    pub id: String,
    pub session_id: String,
    pub role: AiChatRole,
    /// Markdown for the assistant; as typed for the person.
    pub text: String,
    pub scope: AiChatScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<AiCitation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<AiProposedAction>,
    #[serde(default)]
    pub status: AiChatMessageStatus,
    pub created_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// A kept chat, for the session menu.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiChatSession {
    pub id: String,
    pub title: String,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub message_count: u32,
    #[serde(default)]
    pub scope: AiChatScope,
    /// The last turn's start.
    #[serde(default)]
    pub preview: String,
}

/// A turn to send (`Command::AiChatSend`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiChatRequest {
    /// None starts a new chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub text: String,
    #[serde(default)]
    pub scope: AiChatScope,
}

/// A chat turn began: its events follow as `ServerMessage::AiChat { run_id, .. }` to this
/// connection alone (embedded: `Event::AiChat`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiChatStarted {
    pub run_id: String,
    pub session_id: String,
}

/// One event of a running chat turn, in order (`seq` from 0, no gaps).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AiChatEvent {
    /// What it's doing (\"Searching your mail\"): shown until the first token.
    Step { seq: u32, label: String },
    /// More of the answer's text (Markdown).
    Token { seq: u32, text: String },
    Citation { seq: u32, citation: AiCitation },
    Proposal { seq: u32, proposal: AiProposedAction },
    /// Finished: the kept assistant turn's id.
    Done { seq: u32, message_id: String },
    /// Failed: a code the app words (\"notConfigured\", \"budget\", \"provider\", \"offline\").
    Error { seq: u32, code: String, message: String },
    /// Stopped by AiChatCancel.
    Cancelled { seq: u32 },
}

impl AiChatEvent {
    pub fn seq(&self) -> u32 {
        match self {
            Self::Step { seq, .. } | Self::Token { seq, .. } | Self::Citation { seq, .. } | Self::Proposal { seq, .. } | Self::Done { seq, .. } | Self::Error { seq, .. } | Self::Cancelled { seq } => *seq,
        }
    }
    /// The last event a run sends.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Error { .. } | Self::Cancelled { .. })
    }
}

/// A recently searched or opened thread kept for the Search/Ask sidebar's `Last searched` list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentSearchItem {
    pub thread_key: Key,
    pub sender_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_address: Option<String>,
    pub subject: String,
    pub preview: String,
    pub touched_ms: i64,
}

impl Default for RecentSearchItem {
    fn default() -> Self {
        Self {
            thread_key: Key::new("", ""),
            sender_name: String::new(),
            sender_address: None,
            subject: String::new(),
            preview: String::new(),
            touched_ms: 0,
        }
    }
}

/// Requested writing tone for AI-composed drafts (`Command::AiComposeFromNotes`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftTone {
    #[default]
    Natural,
    Concise,
    Warm,
    Direct,
    Formal,
}

impl DraftTone {
    pub const ALL: [Self; 5] = [
        Self::Natural,
        Self::Concise,
        Self::Warm,
        Self::Direct,
        Self::Formal,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Natural => "natural",
            Self::Concise => "concise",
            Self::Warm => "warm",
            Self::Direct => "direct",
            Self::Formal => "formal",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "natural" | "default" | "auto" => Some(Self::Natural),
            "concise" | "brief" | "short" | "terse" => Some(Self::Concise),
            "warm" | "friendly" | "kind" => Some(Self::Warm),
            "direct" | "crisp" | "clear" | "action" => Some(Self::Direct),
            "formal" | "professional" | "polished" => Some(Self::Formal),
            _ => None,
        }
    }

    pub fn from_option(raw: Option<&str>) -> Self {
        raw.and_then(Self::from_slug).unwrap_or(Self::Natural)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Natural => "Natural",
            Self::Concise => "Concise",
            Self::Warm => "Warm",
            Self::Direct => "Direct",
            Self::Formal => "Formal",
        }
    }
}

/// An AI-written reply (`Command::AiDraftReply`, `Command::AiComposeFromNotes`): the words for the
/// composer, never sent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiDraft {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Why there are no words (\"notConfigured\", \"budget\", \"provider\"), when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn slugs_round_trip_and_match_serde() {
        let wire = |v: &dyn erased::Ser| v.json();
        for j in AplosJob::ALL {
            assert_eq!(AplosJob::from_slug(j.slug()), Some(j));
            assert_eq!(wire(&j), format!("\"{}\"", j.slug()));
        }
        for b in SidebarBucket::ALL {
            assert_eq!(SidebarBucket::from_slug(b.slug()), Some(b));
            assert_eq!(SidebarBucket::from_scope(b.scope_str()), Some(b));
            assert_eq!(wire(&b), format!("\"{}\"", b.slug()));
        }
        for s in HomeSection::ALL {
            assert_eq!(HomeSection::from_slug(s.slug()), Some(s));
            assert_eq!(wire(&s), format!("\"{}\"", s.slug()));
        }
        for p in AiProviderId::ALL {
            assert_eq!(AiProviderId::from_slug(p.slug()), Some(p));
            assert_eq!(wire(&p), format!("\"{}\"", p.slug()));
        }
        for t in [Treatment::Line, Treatment::Brief, Treatment::Full, Treatment::Hidden] {
            assert_eq!(wire(&t), format!("\"{}\"", t.slug()));
        }
        let aliased: HomeSection = serde_json::from_str("\"needsYou\"").expect("alias");
        assert_eq!(aliased, HomeSection::NeedsYou);
        let aliased: AplosJob = serde_json::from_str("\"newPerson\"").expect("alias");
        assert_eq!(aliased, AplosJob::NewPerson);
        let unknown: ActionKind = serde_json::from_str("\"teleport\"").expect("unknown kinds read");
        assert_eq!(unknown, ActionKind::Unknown);
        assert_eq!(HomeSection::from_slug("do_now"), Some(HomeSection::NeedsYou));
        assert_eq!(HomeSection::from_slug("follow_up"), Some(HomeSection::WaitingOn));
        assert_eq!(SidebarBucket::ReceiptsRecords.scope_str(), "@bucket:records");
        assert_eq!(SidebarBucket::EverythingElse.label(), "Everything Else");
    }

    mod erased {
        pub trait Ser {
            fn json(&self) -> String;
        }
        impl<T: serde::Serialize> Ser for T {
            fn json(&self) -> String {
                serde_json::to_string(self).expect("serializes")
            }
        }
    }

    #[test]
    fn triage_and_chat_round_trip() {
        let row = ThreadTriageRow { job: AplosJob::Ask, section: Some(HomeSection::NeedsYou), triage_rev: 4, row_actions: vec![SuggestedAction::new("a", ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay")], ..ThreadTriageRow::default() };
        let t = ThreadTriage { row, summary: Some(ThreadSummary { lead: "Pay by Friday".into(), facts: vec![SummaryFact { label: "Amount".into(), value: "$42.10".into(), copyable: true }], ..ThreadSummary::default() }), confidence: 0.9, sure: true, ..ThreadTriage::default() };
        let back: ThreadTriage = serde_json::from_str(&serde_json::to_string(&t).expect("ser")).expect("de");
        assert_eq!(back, t);
        for scope in [AiChatScope::AllMail, AiChatScope::PinnedThread(Key::new("a", "c")), AiChatScope::FollowOpen(None), AiChatScope::Bucket(SidebarBucket::Newsletters)] {
            let back: AiChatScope = serde_json::from_str(&serde_json::to_string(&scope).expect("ser")).expect("de");
            assert_eq!(back, scope);
        }
        let e = AiChatEvent::Token { seq: 2, text: "Hi".into() };
        assert_eq!(serde_json::to_string(&e).expect("ser"), r#"{"type":"token","seq":2,"text":"Hi"}"#);
    }

    #[test]
    fn jobs_place_by_default() {
        assert_eq!(HomeSection::for_job(AplosJob::Ask, true), Some(HomeSection::WaitingOn));
        assert_eq!(HomeSection::for_job(AplosJob::Update, false), Some(HomeSection::Updates));
        assert_eq!(HomeSection::for_job(AplosJob::Record, false), None);
        assert_eq!(AplosJob::Read.default_bucket(), SidebarBucket::Newsletters);
        assert_eq!(AplosJob::Record.default_treatment(), Treatment::Hidden);
    }

    #[test]
    fn rows_hold_their_limits() {
        let a = |n: &str| SuggestedAction::new(n, ActionKind::CopyCode, ActionSlot::RowPrimary, n);
        let mut done = a("x");
        done.executed = true;
        let row = ThreadTriageRow { row_actions: vec![done, a("a"), a("b"), a("c")], short_summary: Some("y".repeat(200)), bucket: SidebarBucket::Newsletters, section: Some(HomeSection::Updates), ..ThreadTriageRow::default() }.normalized();
        assert_eq!(row.row_actions.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(row.short_summary.as_deref().map(|s| s.chars().count()), Some(SHORT_SUMMARY_MAX_CHARS));
        assert_eq!(row.section, None, "a bucketed row has no Home tab");
        let t = ThreadTriage { row: ThreadTriageRow { short_summary: Some("hi".into()), ..row }, summary: Some(ThreadSummary::default()), prompt_injection_suspected: true, ..ThreadTriage::default() }.normalized();
        assert!(t.summary.is_none() && t.row.short_summary.is_none() && t.row.row_actions.is_empty());
    }

    #[test]
    fn action_ids_are_stable_and_distinct() {
        assert_eq!(action_id(ActionKind::CopyCode, "123456"), action_id(ActionKind::CopyCode, "123456"));
        assert_ne!(action_id(ActionKind::CopyCode, "123456"), action_id(ActionKind::OpenLink, "123456"));
        assert!(action_id(ActionKind::Archive, "").starts_with("act-"));
    }

    #[test]
    fn chat_events_know_their_end() {
        assert!(AiChatEvent::Done { seq: 3, message_id: "m".into() }.is_terminal());
        assert!(!AiChatEvent::Token { seq: 1, text: "a".into() }.is_terminal());
        assert_eq!(AiChatEvent::Cancelled { seq: 9 }.seq(), 9);
    }

    #[test]
    fn provider_model_matching_normalization_and_defaults() {
        for p in AiProviderId::ALL {
            let defaults = p.default_models();
            if p == AiProviderId::OpenCode {
                assert!(defaults.is_empty());
                assert!(p.model_matches(""));
                assert!(p.model_matches("anthropic/claude-sonnet-4.5"));
                assert_eq!(p.normalize_model("  ", false), "");
                assert_eq!(p.normalize_model("custom-model", true), "custom-model");
            } else {
                assert!(!defaults.is_empty(), "{p:?} should have default models");
                assert!(p.model_matches(p.default_triage_model()), "{p:?} triage default must match");
                assert!(p.model_matches(p.default_chat_model()), "{p:?} chat default must match");
                assert!(
                    defaults.iter().any(|m| m.id == p.default_triage_model() && m.recommended_triage),
                    "{p:?} default_models must mark recommended_triage"
                );
                assert!(
                    defaults.iter().any(|m| m.id == p.default_chat_model() && m.recommended_chat),
                    "{p:?} default_models must mark recommended_chat"
                );
                for m in &defaults {
                    assert!(p.model_matches(&m.id), "{p:?} default model {} must match", m.id);
                }
                assert!(!p.model_matches(""));
                assert!(!p.model_matches("   "));
            }
            for bad in ["../foo", "foo?key=x", "foo#bar", "foo bar", "foo\nbar", "foo\0bar", "a\\b"] {
                assert!(!p.model_matches(bad), "{p:?} must reject unsafe model {bad:?}");
                assert_eq!(p.normalize_model(bad, false), p.default_triage_model());
                assert_eq!(p.normalize_model(bad, true), p.default_chat_model());
            }
        }

        // Cross-provider rejections & normalizations.
        assert!(AiProviderId::Gemini.model_matches("gemini-2.5-flash"));
        assert!(!AiProviderId::Gemini.model_matches("claude-sonnet-4-5"));
        assert!(!AiProviderId::Gemini.model_matches("google/gemini-2.5-flash"));
        assert!(!AiProviderId::Gemini.model_matches("gpt-5"));
        assert_eq!(AiProviderId::Gemini.normalize_model("claude-sonnet-4-5", true), "gemini-2.5-pro");

        assert!(AiProviderId::Anthropic.model_matches("claude-haiku-4-5"));
        assert!(!AiProviderId::Anthropic.model_matches("gemini-2.5-flash"));
        assert!(!AiProviderId::Anthropic.model_matches("gpt-5"));
        assert!(!AiProviderId::Anthropic.model_matches("anthropic/claude-sonnet-4.5"));
        assert_eq!(AiProviderId::Anthropic.normalize_model("gpt-5", false), "claude-haiku-4-5");

        assert!(AiProviderId::OpenAi.model_matches("gpt-5-mini"));
        assert!(AiProviderId::OpenAi.model_matches("o4-mini"));
        assert!(!AiProviderId::OpenAi.model_matches("claude-sonnet-4-5"));
        assert!(!AiProviderId::OpenAi.model_matches("gemini-2.5-flash"));
        assert!(!AiProviderId::OpenAi.model_matches("openai/gpt-5"));

        assert!(AiProviderId::OpenRouter.model_matches("google/gemini-2.5-flash"));
        assert!(AiProviderId::OpenRouter.model_matches("openrouter/auto"));
        assert!(!AiProviderId::OpenRouter.model_matches("gemini-2.5-flash"));
        assert!(!AiProviderId::OpenRouter.model_matches("claude-sonnet-4-5"));
        assert!(!AiProviderId::OpenRouter.model_matches("/google/gemini-2.5-flash"));
        assert!(!AiProviderId::OpenRouter.model_matches("google/gemini-2.5-flash/"));
        assert_eq!(AiProviderId::OpenRouter.normalize_model("gemini-2.5-flash", false), "google/gemini-2.5-flash");

        assert!(AiProviderId::Ollama.model_matches("llama3.2"));
        assert!(AiProviderId::Ollama.model_matches("qwen2.5:7b"));
        assert!(AiProviderId::Ollama.model_matches("hf.co/org/model:q4"));
        assert!(!AiProviderId::Ollama.model_matches("claude-sonnet-4-5"));
        assert!(!AiProviderId::Ollama.model_matches("gpt-5"));
        assert!(!AiProviderId::Ollama.model_matches("gemini-2.5-flash"));
    }

    #[test]
    fn hero_fact_and_due_date_only_serde_round_trip() {
        let wall_date = HeroWall { ms: 1_799_107_200_000, date_only: true };
        let wall_time = HeroWall { ms: 1_799_141_400_000, date_only: false };
        let cases = vec![
            HeroFact::Code { code: "482913".into(), for_what: Some("Lumen".into()), link: None },
            HeroFact::Package {
                stage: HeroPackageStage::OutForDelivery,
                carrier: Some("UPS".into()),
                item: Some("Kettle".into()),
                number: Some("1Z999AA10123456784".into()),
                arrives: Some(wall_date),
                link: Some("https://www.ups.com/track?tracknum=1Z999AA10123456784".into()),
            },
            HeroFact::Flight {
                number: "NH 107".into(),
                airline: Some("ANA".into()),
                from: "SFO".into(),
                to: "HND".into(),
                departs: Some(wall_time),
                arrives: Some(HeroWall { ms: 1_799_253_900_000, date_only: false }),
                confirmation: Some("K9M4TX".into()),
                link: None,
            },
            HeroFact::Booking {
                kind: HeroBookingKind::Hotel,
                name: "Hotel Aoyama".into(),
                starts: Some(wall_date),
                ends: Some(HeroWall { ms: 1_799_452_800_000, date_only: true }),
                place: Some("Minato-ku, Tokyo".into()),
                confirmation: Some("HT-88210".into()),
                link: None,
            },
            HeroFact::Total {
                kind: HeroTotalKind::Invoice,
                amount: "$3,420.00".into(),
                due: Some(wall_date),
                reference: Some("INV-2026-0941".into()),
                link: Some("https://pay.stratuscloud.example/inv/2026-0941".into()),
            },
        ];
        for hero in cases {
            let sum = ThreadSummary {
                lead: "Lead".into(),
                hero: Some(hero.clone()),
                ..ThreadSummary::default()
            };
            let json = serde_json::to_string(&sum).unwrap();
            let back: ThreadSummary = serde_json::from_str(&json).unwrap();
            assert_eq!(back.hero, Some(hero));
        }

        // Backward compatibility: older JSON without `hero`, `bullets`, or `due_date_only` deserializes cleanly.
        let legacy_sum: ThreadSummary = serde_json::from_str(r#"{"lead":"Legacy"}"#).unwrap();
        assert!(legacy_sum.hero.is_none());
        assert!(legacy_sum.bullets.is_empty());

        let bullet_sum = ThreadSummary {
            lead: "Two asks".into(),
            bullets: vec!["First ask".into(), "Second ask".into()],
            ..ThreadSummary::default()
        };
        let bullet_json = serde_json::to_string(&bullet_sum).unwrap();
        assert!(bullet_json.contains(r#""bullets":["First ask","Second ask"]"#));
        let bullet_back: ThreadSummary = serde_json::from_str(&bullet_json).unwrap();
        assert_eq!(bullet_back.bullets, bullet_sum.bullets);

        let row = ThreadTriageRow {
            due_date_ms: Some(wall_date.ms),
            due_date_only: true,
            ..ThreadTriageRow::default()
        };
        let row_json = serde_json::to_string(&row).unwrap();
        assert!(row_json.contains(r#""due_date_only":true"#));
        let row_back: ThreadTriageRow = serde_json::from_str(&row_json).unwrap();
        assert!(row_back.due_date_only);
        assert_eq!(row_back.due_date_ms, Some(wall_date.ms));
    }
}
