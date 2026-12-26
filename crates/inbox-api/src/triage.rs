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
            SidebarBucket::EverythingElse => "Other",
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

    /// What an invitation says once this has answered it. None for anything that isn't an answer.
    pub fn answered(self) -> Option<&'static str> {
        match self {
            ActionKind::RsvpAccept => Some("Accepted"),
            ActionKind::RsvpMaybe => Some("Answered maybe"),
            ActionKind::RsvpDecline => Some("Declined"),
            _ => None,
        }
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
    /// PayInvoice: when its page was last opened (UTC ms). That isn't paying, so it stays offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_ms: Option<i64>,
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
            opened_ms: None,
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
    /// The sentence that asks something of the person, word for word as the sender wrote it. Only in
    /// Needs you, only when the rules on this computer found one, and never for mail that may not be
    /// from who it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    /// Bumped whenever any of this changes (a row cache's key part).
    pub triage_rev: u64,
}

/// Why a conversation is where it is once the person's own reply is the last word in it (`replied`).
pub const REPLIED: &str = "You replied";

impl ThreadTriageRow {
    /// The person's reply is the last word: a row that keeps its place for a while asks nothing more,
    /// and the date it gave was for that reply.
    pub fn replied(&self) -> bool {
        self.why.as_deref() == Some(REPLIED)
    }

    /// Its invitation has the person's answer (`ActionKind::answered`): nothing is asked any more.
    pub fn invite_answered(&self) -> bool {
        [ActionKind::RsvpAccept, ActionKind::RsvpMaybe, ActionKind::RsvpDecline].iter().any(|k| self.why.is_some() && self.why.as_deref() == k.answered())
    }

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
        if self.section != Some(HomeSection::NeedsYou) {
            self.quote = None;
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

/// Where a conversation or a sender's mail is by the person's own word. Neither: nowhere, so what
/// sorts the mail decides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriagePlace {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<SidebarBucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<HomeSection>,
}

impl TriagePlace {
    /// As it is kept: a section implies Home, and no other bucket has one.
    pub fn kept(self) -> Self {
        let bucket = self.bucket.or(self.section.map(|_| SidebarBucket::Home));
        Self { bucket, section: self.section.filter(|_| bucket == Some(SidebarBucket::Home)) }
    }
}

/// Mail the person files at once (`Command::TriageFile`): one conversation, or a sender's with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageFile {
    /// The one they chose first, then what goes along with it.
    pub keys: Vec<Key>,
    pub to: TriagePlace,
    /// The first one's sender goes there from now on.
    #[serde(default)]
    pub remember_sender: bool,
}

/// The most conversations filed at once.
pub const MAX_FILED: usize = 5_000;

/// What a filing did (`Answer::TriageFiled`): `back` undoes it, given to `Command::TriageTakeBack`
/// as it is. `stood`: where the first conversation was, by whatever had put it there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageFiled {
    pub back: TriageTakeBack,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stood: Option<TriagePlace>,
}

/// One conversation to be put back: `to`, where the person had moved it before; neither bucket nor
/// section where they hadn't, so what sorts the mail (a rule for its sender too) places it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageMoveBack {
    pub key: Key,
    pub to: TriagePlace,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub treatment: Option<Treatment>,
}

/// The sender's rule as it was before a filing changed it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageRuleWas {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<AplosJob>,
    pub place: TriagePlace,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub treatment: Option<Treatment>,
    pub source: String,
    pub hits: u64,
}

/// The rule a filing made, to be taken back: `was` is the one the sender had before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageRuleBack {
    pub account: String,
    pub sender: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<TriageRuleWas>,
}

/// Undo of what the person filed at once (`Command::TriageTakeBack`). `from` is where it was put:
/// what isn't there any more has been moved since, and stays.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageTakeBack {
    pub from: TriagePlace,
    pub moves: Vec<TriageMoveBack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<TriageRuleBack>,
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
    /// The rules changed, and mail sorted by the older ones moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sorted_again: Option<SortedAgain>,
}

/// What moved because the rules that sort mail changed (`TriageStatus::sorted_again`): counts of
/// conversations in the inbox, where they really stand, so a person's own moves aren't in them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortedAgain {
    /// When it began: tells one such change from another.
    pub at_ms: i64,
    /// Into Needs you, and out of it.
    pub came: u64,
    pub left: u64,
    /// Which came in, so that their rows can say so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub came_keys: Vec<Key>,
    /// Of those that left, into Updates.
    #[serde(default)]
    pub to_updates: u64,
    /// Nothing is left to sort again: the counts are whole. Else the rest follows at a later start.
    #[serde(default = "default_true")]
    pub done: bool,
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
            sorted_again: None,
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
    /// Which AI settings this goes by: another number when any of them changed, also from another device.
    /// Whoever shows them reads them again (`AiConfigGet`). 0: a service that doesn't say.
    #[serde(default)]
    pub settings: u64,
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
    /// Apple's own model on this Mac (`ai::apple`): no key, no cost, nothing leaves the Mac.
    AppleIntelligence,
}

impl AiProviderId {
    pub const ALL: [AiProviderId; 7] = [AiProviderId::Gemini, AiProviderId::Anthropic, AiProviderId::OpenAi, AiProviderId::OpenRouter, AiProviderId::Ollama, AiProviderId::OpenCode, AiProviderId::AppleIntelligence];

    /// The providers to choose from here: Apple Intelligence only on a Mac, and only while it is offered.
    pub fn offered() -> impl Iterator<Item = AiProviderId> {
        Self::ALL.into_iter().filter(|p| *p != AiProviderId::AppleIntelligence || APPLE_OFFERED && cfg!(target_os = "macos"))
    }
    /// Whether it answers on this computer, so it can be asked while there is no internet.
    pub fn answers_here(self) -> bool {
        matches!(self, AiProviderId::Ollama | AiProviderId::OpenCode | AiProviderId::AppleIntelligence)
    }

    pub fn slug(self) -> &'static str {
        match self {
            AiProviderId::Gemini => "gemini",
            AiProviderId::Anthropic => "anthropic",
            AiProviderId::OpenAi => "open_ai",
            AiProviderId::OpenRouter => "open_router",
            AiProviderId::Ollama => "ollama",
            AiProviderId::OpenCode => "open_code",
            AiProviderId::AppleIntelligence => "apple_intelligence",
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
            "apple_intelligence" => AiProviderId::AppleIntelligence,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            AiProviderId::Gemini => "Google Gemini",
            AiProviderId::Anthropic => "Anthropic",
            AiProviderId::OpenAi => "OpenAI",
            AiProviderId::OpenRouter => "OpenRouter",
            AiProviderId::Ollama if cfg!(target_os = "macos") => "Ollama (on this Mac)",
            AiProviderId::Ollama => "Ollama (on this computer)",
            AiProviderId::OpenCode => "OpenCode",
            AiProviderId::AppleIntelligence => "Apple Intelligence (on this Mac)",
        }
    }
    /// Whether it may sort mail and write the one-line summaries.
    pub fn sorts_mail(self) -> bool {
        self != AiProviderId::AppleIntelligence || APPLE_SORTS
    }
    /// Whether it answers questions about the mail.
    pub fn answers_questions(self) -> bool {
        self != AiProviderId::AppleIntelligence || APPLE_ANSWERS
    }
    /// Whether it needs an API key (Ollama and Apple Intelligence run locally; OpenCode signs in its
    /// own way).
    pub fn needs_key(self) -> bool {
        !self.answers_here()
    }
    /// The environment variable a key may come from instead of the keychain.
    pub fn env_var(self) -> Option<&'static str> {
        match self {
            AiProviderId::Gemini => Some("GEMINI_API_KEY"),
            AiProviderId::Anthropic => Some("ANTHROPIC_API_KEY"),
            AiProviderId::OpenAi => Some("OPENAI_API_KEY"),
            AiProviderId::OpenRouter => Some("OPENROUTER_API_KEY"),
            AiProviderId::Ollama | AiProviderId::OpenCode | AiProviderId::AppleIntelligence => None,
        }
    }
    /// The fast triage model a new configuration starts with.
    pub fn default_triage_model(self) -> &'static str {
        match self {
            AiProviderId::Gemini => "gemini-3.5-flash-lite",
            AiProviderId::Anthropic => "claude-haiku-5-5",
            AiProviderId::OpenAi => "gpt-6-luna",
            AiProviderId::OpenRouter => "anthropic/claude-haiku-5.5",
            AiProviderId::Ollama => "llama3.2",
            AiProviderId::OpenCode => "",
            AiProviderId::AppleIntelligence => APPLE_MODEL,
        }
    }
    /// The capable chat model a new configuration starts with.
    pub fn default_chat_model(self) -> &'static str {
        match self {
            AiProviderId::Gemini => "gemini-4-hydrogen",
            AiProviderId::Anthropic => "claude-sonnet-5-6",
            AiProviderId::OpenAi => "gpt-6.2-sol",
            AiProviderId::OpenRouter => "anthropic/claude-sonnet-5.6",
            AiProviderId::Ollama => "llama3.2",
            AiProviderId::OpenCode => "",
            AiProviderId::AppleIntelligence => APPLE_MODEL,
        }
    }
    /// The model to use instead of `model`, when that is one Aplos itself used to start this task
    /// with and its maker has shut it down or passes it on to another. The settings keep such a name
    /// for people who never picked one. An old starting model that still works is left alone. The
    /// new one is of the same maker: this never changes which company reads the mail.
    pub fn retired_default_replacement(self, model: &str, for_chat: bool) -> Option<&'static str> {
        let (retired, new) = match (self, for_chat) {
            (AiProviderId::Gemini, false) => ("gemini-2.5-flash", self.default_triage_model()),
            (AiProviderId::Gemini, true) => ("gemini-2.5-pro", self.default_chat_model()),
            (AiProviderId::Anthropic, true) => ("claude-sonnet-4-5", self.default_chat_model()),
            (AiProviderId::OpenAi, false) => ("gpt-5-mini", self.default_triage_model()),
            (AiProviderId::OpenAi, true) => ("gpt-5", self.default_chat_model()),
            // Not today's start, which is Anthropic's.
            (AiProviderId::OpenRouter, false) => ("google/gemini-2.5-flash", "google/gemini-3.5-flash-lite"),
            _ => return None,
        };
        (model.trim() == retired).then_some(new)
    }
    /// Curated fallback models offered when live discovery is unavailable.
    pub fn default_models(self) -> Vec<AiModelInfo> {
        let model = |id: &str, name: &str, triage: bool, chat: bool| AiModelInfo {
            id: id.to_owned(),
            display_name: Some(name.to_owned()),
            created_at: None,
            recommended_triage: triage,
            recommended_chat: chat,
            sorts_only: false,
        };
        match self {
            AiProviderId::Gemini => vec![
                model("gemini-3.5-flash-lite", "Gemini 3.5 Flash-Lite", true, false),
                model("gemini-4-hydrogen", "Gemini 4 Hydrogen", false, true),
                model("gemini-3.8-flash", "Gemini 3.8 Flash", false, false),
                model("gemini-4-neon", "Gemini 4 Neon", false, false),
            ],
            AiProviderId::Anthropic => vec![
                model("claude-haiku-5-5", "Claude Haiku 5.5", true, false),
                model("claude-sonnet-5-6", "Claude Sonnet 5.6", false, true),
                model("claude-opus-5-6", "Claude Opus 5.6", false, false),
            ],
            AiProviderId::OpenAi => vec![
                model("gpt-6-luna", "GPT-6 Luna", true, false),
                model("gpt-6.2-sol", "GPT-6.2 Sol", false, true),
                model("gpt-6.1-terra", "GPT-6.1 Terra", false, false),
            ],
            AiProviderId::OpenRouter => vec![
                model("anthropic/claude-haiku-5.5", "Anthropic: Claude Haiku 5.5", true, false),
                model("anthropic/claude-sonnet-5.6", "Anthropic: Claude Sonnet 5.6", false, true),
                model("google/gemini-3.5-flash-lite", "Google: Gemini 3.5 Flash-Lite", false, false),
                model("openai/gpt-6-luna", "OpenAI: GPT-6 Luna", false, false),
                model("openai/gpt-6.2-sol", "OpenAI: GPT-6.2 Sol", false, false),
                model("openrouter/auto", "OpenRouter Auto", false, false),
            ],
            AiProviderId::Ollama => vec![
                model("llama3.2", "Llama 3.2", true, true),
                model("qwen2.5:7b", "Qwen 2.5 7B", false, false),
                model("gemma3:4b", "Gemma 3 4B", false, false),
                model("mistral", "Mistral", false, false),
            ],
            AiProviderId::OpenCode => Vec::new(),
            AiProviderId::AppleIntelligence => vec![model(APPLE_MODEL, "Apple's model on this Mac", true, true)],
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
                const CLOUD: &[&str] = &["claude-", "gpt-4", "gpt-5", "gpt-6", "gemini-", "o1-", "o3-", "o4-"];
                // (Apple Intelligence is written down under this name: `StoredAiConfig::as_kept`.)
                model != APPLE_MODEL && !CLOUD.iter().any(|p| lower.starts_with(p))
            }
            AiProviderId::OpenCode => true,
            AiProviderId::AppleIntelligence => model == APPLE_MODEL,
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

/// Whether Apple Intelligence can be chosen at all. This is the one switch for it: off, nothing in the app
/// or on a phone speaks of it, the engine takes no such choice, and one made before counts as no AI.
/// Off since its drafts were judged over made-up mail: too few could be sent, and some promised or
/// mistook something in the person's name.
pub const APPLE_OFFERED: bool = false;

/// Whether Apple Intelligence sorts mail. Off until somebody has judged how well it does: this is the
/// one switch for it. Off, it is there for drafts (and questions, `APPLE_ANSWERS`), the engine gives it no mail to sort
/// whatever is asked, and Settings says so.
pub const APPLE_SORTS: bool = false;

/// Whether Apple Intelligence answers questions about the mail. Off: judged over made-up mail, it made up
/// what no mail says. This is the one switch for it: the engine asks it nothing, and Ask, Settings and a
/// phone say so.
pub const APPLE_ANSWERS: bool = false;
/// What Ask says then.
pub const APPLE_ANSWERS_NOT: &str = "Apple Intelligence writes drafts, but it can't answer questions about your mail yet. Choose another AI in Settings.";

/// Apple Intelligence has one model and no name for it.
pub const APPLE_MODEL: &str = "apple-on-device";

/// Whether Apple Intelligence can be asked on this Mac, and if not, why. In `AiModelsList` it is the
/// `error` of a list with no live model (`sentence`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AppleAiState {
    Ready,
    /// Switched on, and macOS is still getting the model.
    Downloading,
    SwitchedOff,
    /// Apple's chip, but a macOS from before it.
    NeedsNewerMacos,
    NotThisMac,
    /// This build of the app came without the helper that asks it.
    NotInThisBuild,
    /// The helper is there and says nothing.
    HelperFailed,
    /// macOS says no without a reason this app knows.
    NotReady,
}

impl AppleAiState {
    pub const ALL: [AppleAiState; 8] = [AppleAiState::Ready, AppleAiState::Downloading, AppleAiState::SwitchedOff, AppleAiState::NeedsNewerMacos, AppleAiState::NotThisMac, AppleAiState::NotInThisBuild, AppleAiState::HelperFailed, AppleAiState::NotReady];

    pub fn sentence(self) -> &'static str {
        match self {
            AppleAiState::Ready => "Ready. It runs on this Mac, so no mail leaves it.",
            AppleAiState::Downloading => "macOS is still downloading Apple Intelligence. Keep the Mac plugged in and online; this can take a while.",
            AppleAiState::SwitchedOff => "Apple Intelligence is switched off. Turn it on in System Settings › Apple Intelligence & Siri.",
            AppleAiState::NeedsNewerMacos => "Apple Intelligence needs macOS 26 or later. Update this Mac to use it.",
            AppleAiState::NotThisMac => "This Mac can't run Apple Intelligence. It needs an Apple chip (M1 or later).",
            AppleAiState::NotInThisBuild => "This copy of Aplos Mail was built without Apple Intelligence.",
            AppleAiState::HelperFailed => "Aplos Mail couldn't ask Apple Intelligence. Check again, or restart the app.",
            AppleAiState::NotReady => "macOS says Apple Intelligence isn't ready. Check System Settings › Apple Intelligence & Siri.",
        }
    }
    pub fn from_sentence(sentence: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.sentence() == sentence)
    }
    /// Whether waiting can't change it: not while this app runs on this Mac.
    pub fn is_for_good(self) -> bool {
        matches!(self, AppleAiState::NotThisMac | AppleAiState::NeedsNewerMacos | AppleAiState::NotInThisBuild)
    }
    /// Whether System Settings is where it's put right.
    pub fn is_for_system_settings(self) -> bool {
        matches!(self, AppleAiState::SwitchedOff | AppleAiState::Downloading | AppleAiState::NotReady)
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
    /// It answers set questions about a mail and writes nothing (OpenCode's decision models): it
    /// can sort, and can't write summaries, drafts or answers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sorts_only: bool,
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

/// Configured reasoning / thinking effort for AI triage or chat calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningLevel {
    /// Let Aplos choose automatically (Off/Low for fast triage, Medium for deeper chat).
    #[default]
    Auto,
    /// Disable extended thinking where supported.
    Off,
    /// Light thinking budget.
    Low,
    /// Balanced thinking budget.
    Medium,
    /// Maximum thinking budget.
    High,
}

impl ReasoningLevel {
    pub const ALL: [ReasoningLevel; 5] = [
        ReasoningLevel::Auto,
        ReasoningLevel::Off,
        ReasoningLevel::Low,
        ReasoningLevel::Medium,
        ReasoningLevel::High,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            ReasoningLevel::Auto => "auto",
            ReasoningLevel::Off => "off",
            ReasoningLevel::Low => "low",
            ReasoningLevel::Medium => "medium",
            ReasoningLevel::High => "high",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(ReasoningLevel::Auto),
            "off" | "none" => Some(ReasoningLevel::Off),
            "low" => Some(ReasoningLevel::Low),
            "medium" | "med" => Some(ReasoningLevel::Medium),
            "high" => Some(ReasoningLevel::High),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            ReasoningLevel::Auto => "Auto",
            ReasoningLevel::Off => "Off",
            ReasoningLevel::Low => "Low",
            ReasoningLevel::Medium => "Medium",
            ReasoningLevel::High => "High",
        }
    }
}

/// Which AI workload tier is running (`Triage` favors speed & low cost; `Chat` favors depth).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AiTaskTier {
    Triage,
    Chat,
}

/// Concrete reasoning effort sent to the model provider after resolving [`ReasoningLevel::Auto`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectiveReasoning {
    #[default]
    Off,
    Low,
    Medium,
    High,
}

impl EffectiveReasoning {
    pub const fn slug(self) -> &'static str {
        match self {
            EffectiveReasoning::Off => "off",
            EffectiveReasoning::Low => "low",
            EffectiveReasoning::Medium => "medium",
            EffectiveReasoning::High => "high",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            EffectiveReasoning::Off => "Off",
            EffectiveReasoning::Low => "Low",
            EffectiveReasoning::Medium => "Medium",
            EffectiveReasoning::High => "High",
        }
    }
}

/// A model id in its plain form: without vendor (`google/`), tag (`:free`) and the `~` of
/// OpenRouter's "latest" names, in lower case. Every rule about models reads this form.
pub fn plain_model_id(model_id: &str) -> String {
    let last = model_id.trim().rsplit('/').next().unwrap_or("");
    last.trim_start_matches('~').split(':').next().unwrap_or("").to_ascii_lowercase()
}

/// Efforts from least to most thinking.
const EFFORTS: [&str; 5] = ["none", "minimal", "low", "medium", "high"];

/// The lowest effort a model takes: name start (whole words), a part of the name, from which version, effort. The
/// first row that fits counts. From the makers' pages and OpenRouter's list, Dec 24, 2026. A model
/// without a row (an unknown one, `gemini-flash-latest`, `gpt-oss`) isn't sent any for "Off".
const LOWEST_EFFORT: &[(&str, &str, (u32, u32), &str)] = &[
    ("claude-", "-fable", (0, 0), "low"),
    ("claude-", "-mythos", (0, 0), "low"),
    ("claude-", "-opus", (5, 5), "low"),
    ("claude-", "-sonnet", (5, 5), "low"),
    ("claude-", "", (5, 0), "none"),
    ("gemini-", "-pro", (2, 5), "low"),
    ("gemini-", "-lite", (3, 0), "minimal"),
    ("gemini-", "-helium", (0, 0), "minimal"),
    ("gemini-", "", (3, 7), "low"),
    ("gemini-", "", (3, 0), "minimal"),
    ("gpt-", "-codex", (5, 0), "low"),
    ("gpt-", "-astra", (6, 0), "low"),
    ("gpt-", "-sol", (6, 1), "low"),
    ("gpt-", "-terra-pro", (6, 1), "low"),
    ("gpt-", "-sol", (5, 1), "none"),
    ("gpt-", "-terra", (5, 1), "none"),
    ("gpt-", "-luna", (5, 1), "none"),
    ("gpt-", "-pro", (5, 1), "medium"),
    ("gpt-", "-pro", (5, 0), "high"),
    ("gpt-", "", (5, 1), "none"),
    ("gpt-", "", (5, 0), "minimal"),
    ("o1", "", (0, 0), "low"),
    ("o3", "", (0, 0), "low"),
    ("o4", "", (0, 0), "low"),
    ("deepseek-r1", "", (0, 0), "low"),
];

/// Models that never think and whose answers may only be short, by the start of their names: all of
/// those on OpenRouter's list of Dec 24, 2026 that manage less than 8,000 tokens. It finds no host for them when asked for more tokens.
const NEVER_THINKS: &[&str] = &[
    "command-r", "gemma-2-", "gpt-4", "hy-mt2", "l3-lunaris", "mythomax", "nova-lite", "nova-micro", "nova-pro", "summarize", "ui-tars",
];

/// Whether `model_id` is known never to think, so that its answers need no room for it.
pub fn model_never_thinks(model_id: &str) -> bool {
    let bare = plain_model_id(model_id);
    NEVER_THINKS.iter().any(|start| bare.starts_with(start))
}

/// The lowest effort `model_id` is known to take, or `None` where that isn't known.
pub fn lowest_effort(model_id: &str) -> Option<&'static str> {
    let bare = plain_model_id(model_id);
    // ChatGPT's own variants (`gpt-5.2-chat`) take none at all.
    if bare.starts_with("gpt-") && bare.contains("-chat") {
        return None;
    }
    let rank = if bare.starts_with("claude-") {
        classify_anthropic_model(&bare, None).1
    } else if bare.starts_with("gemini-") {
        classify_gemini_model(&bare, None).1
    } else {
        classify_openai_model(&bare, None).1
    };
    LOWEST_EFFORT
        .iter()
        .find(|(start, part, from, _)| {
            let starts = bare.strip_prefix(start).is_some_and(|rest| start.ends_with('-') || rest.is_empty() || rest.starts_with('-'));
            starts && bare.contains(part) && (rank.major, rank.minor) >= *from
        })
        .map(|(.., effort)| *effort)
}

/// The effort to send for a level: the level itself, or the model's lowest where that is higher.
/// `None` where it isn't known what the model takes.
pub fn effort_to_send(model_id: &str, level: EffectiveReasoning) -> Option<&'static str> {
    let place = |effort: &str| EFFORTS.iter().position(|e| *e == effort).unwrap_or(0);
    let wanted = if level == EffectiveReasoning::Off { "none" } else { level.slug() };
    lowest_effort(model_id).map(|lowest| EFFORTS[place(lowest).max(place(wanted))])
}

/// Returns `true` for models that cannot disable thinking completely (e.g., OpenAI o-series, Gemini
/// Pro, Claude Sonnet 5.6).
pub fn model_requires_min_thinking(model_id: &str) -> bool {
    matches!(lowest_effort(model_id), Some("low" | "medium" | "high"))
}

/// Deterministic resolution shared by both UI and engine so `Auto` always reports and runs the
/// exact same reasoning level:
/// - **Triage `Auto`:** `Off` (or `Low` on models that cannot disable thinking fully).
/// - **Chat `Auto`:** `Medium` (balanced depth & speed for multi-turn Q&A and drafting).
pub fn effective_reasoning(
    level: ReasoningLevel,
    tier: AiTaskTier,
    model_id: &str,
) -> EffectiveReasoning {
    match level {
        ReasoningLevel::Auto => match tier {
            AiTaskTier::Triage => {
                if model_requires_min_thinking(model_id) {
                    EffectiveReasoning::Low
                } else {
                    EffectiveReasoning::Off
                }
            }
            AiTaskTier::Chat => EffectiveReasoning::Medium,
        },
        ReasoningLevel::Off => EffectiveReasoning::Off,
        ReasoningLevel::Low => EffectiveReasoning::Low,
        ReasoningLevel::Medium => EffectiveReasoning::Medium,
        ReasoningLevel::High => EffectiveReasoning::High,
    }
}

/// Compact UI label showing the resolved level when `Auto` is selected (e.g., `"Auto · Off"`,
/// `"Auto · Low"`, `"Auto · Medium"`), or the explicit level name.
pub fn reasoning_resolved_label(
    level: ReasoningLevel,
    tier: AiTaskTier,
    model_id: &str,
) -> String {
    let eff = effective_reasoning(level, tier, model_id);
    if level == ReasoningLevel::Auto {
        format!("Auto · {}", eff.label())
    } else {
        eff.label().to_owned()
    }
}

/// Parenthetical label form (e.g., `"Auto (Off)"`, `"Auto (Low)"`, `"Auto (Medium)"`).
pub fn reasoning_paren_label(
    level: ReasoningLevel,
    tier: AiTaskTier,
    model_id: &str,
) -> String {
    let eff = effective_reasoning(level, tier, model_id);
    if level == ReasoningLevel::Auto {
        format!("Auto ({})", eff.label())
    } else {
        eff.label().to_owned()
    }
}

/// Quiet one-line explanation shown beneath the reasoning selector in `Settings → AI`.
pub fn reasoning_description(
    level: ReasoningLevel,
    tier: AiTaskTier,
    model_id: &str,
) -> String {
    let eff = effective_reasoning(level, tier, model_id);
    match level {
        ReasoningLevel::Auto => match (tier, eff) {
            (AiTaskTier::Triage, EffectiveReasoning::Off) => {
                "Doesn't think first, which is quick and cheap.".to_owned()
            }
            (AiTaskTier::Triage, EffectiveReasoning::Low) => {
                "Thinks as little as this model can, which is quick and cheap.".to_owned()
            }
            (AiTaskTier::Chat, _) => {
                "Thinks a while: a balance of care and speed.".to_owned()
            }
            _ => format!("Auto · {}", eff.label()),
        },
        ReasoningLevel::Off => {
            if model_requires_min_thinking(model_id) {
                "This model always thinks a little, so it thinks as little as it can.".to_owned()
            } else {
                "Answers at once: the quickest and cheapest.".to_owned()
            }
        }
        ReasoningLevel::Low => "Thinks briefly before it answers.".to_owned(),
        ReasoningLevel::Medium => "Thinks a while: a balance of care and speed.".to_owned(),
        ReasoningLevel::High => "Thinks longest: the most careful, slower and dearer.".to_owned(),
    }
}

// ---------------------------------------------------------------------------------------------
// Latest-per-family model deduplication
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ModelRank {
    major: u32,
    minor: u32,
    patch: u32,
    /// 2 = stable, 1 = preview, 0 = exp / alpha / beta
    stability: u8,
    /// 1 = canonical alias (no date/snapshot suffix), 0 = dated/snapshot/variant
    canonical: u8,
    /// Numeric date / snapshot suffix (e.g. 20251001, 20250807, 002)
    date_num: u32,
    /// Provider `created_at` timestamp (tie-breaker)
    created_at: i64,
}

fn parse_dotted_ver(tok: &str) -> Option<(u32, Option<u32>)> {
    let mut parts = tok.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = match parts.next() {
        Some(m) => Some(m.parse::<u32>().ok()?),
        None => None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor))
}

fn is_yyyymmdd(tok: &str) -> Option<u32> {
    if tok.len() == 8 && tok.bytes().all(|b| b.is_ascii_digit()) {
        let n = tok.parse::<u32>().ok()?;
        if (2020_0101..=2099_1231).contains(&n) {
            return Some(n);
        }
    }
    None
}

fn parse_trailing_iso_date(tokens: &[&str]) -> Option<(usize, u32)> {
    // Matches `YYYY-MM-DD` at end of tokens
    if tokens.len() >= 3 {
        let n = tokens.len();
        let (y, m, d) = (tokens[n - 3], tokens[n - 2], tokens[n - 1]);
        if y.len() == 4
            && m.len() == 2
            && d.len() == 2
            && y.bytes().all(|b| b.is_ascii_digit())
            && m.bytes().all(|b| b.is_ascii_digit())
            && d.bytes().all(|b| b.is_ascii_digit())
            && let (Ok(yv), Ok(mv), Ok(dv)) = (y.parse::<u32>(), m.parse::<u32>(), d.parse::<u32>())
            && (2020..=2099).contains(&yv)
            && (1..=12).contains(&mv)
            && (1..=31).contains(&dv)
        {
            return Some((3, yv * 10_000 + mv * 100 + dv));
        }
    }
    // Matches `MM-DD` (e.g. Gemini `05-20`, `03-25`) at end of tokens
    if tokens.len() >= 2 {
        let n = tokens.len();
        let (m, d) = (tokens[n - 2], tokens[n - 1]);
        if m.len() == 2
            && d.len() == 2
            && m.bytes().all(|b| b.is_ascii_digit())
            && d.bytes().all(|b| b.is_ascii_digit())
            && let (Ok(mv), Ok(dv)) = (m.parse::<u32>(), d.parse::<u32>())
            && (1..=12).contains(&mv)
            && (1..=31).contains(&dv)
        {
            return Some((2, mv * 100 + dv));
        }
    }
    // Matches `YYYYMMDD` at end
    if let Some(&last) = tokens.last() {
        if let Some(d) = is_yyyymmdd(last) {
            return Some((1, d));
        }
        // Matches 3-digit snapshot like `001`, `002` or 4-digit MMDD like `0613`
        if (last.len() == 3 || last.len() == 4) && last.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(v) = last.parse::<u32>() {
                return Some((1, v));
            }
        }
    }
    None
}

fn stability_score(lower: &str) -> u8 {
    if lower.contains("-exp") || lower.contains("experimental") || lower.contains("-alpha") || lower.contains("-beta") {
        0
    } else if lower.contains("preview") {
        1
    } else {
        2
    }
}

/// Extract `(family, rank)` for an Anthropic model id (without vendor prefix).
fn classify_anthropic_model(id: &str, created_at: Option<i64>) -> (String, ModelRank) {
    let lower = id.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("claude-").unwrap_or(&lower);
    let mut tokens: Vec<&str> = rest.split('-').filter(|s| !s.is_empty()).collect();

    let mut date_num = 0u32;
    let mut is_dated = false;
    if let Some((drop_n, d)) = parse_trailing_iso_date(&tokens) {
        date_num = d;
        is_dated = true;
        tokens.truncate(tokens.len().saturating_sub(drop_n));
    }

    let mut major = 0u32;
    let mut minor = 0u32;
    let mut saw_major = false;
    let mut saw_minor = false;
    let mut family_parts: Vec<&str> = Vec::new();

    for tok in &tokens {
        if matches!(*tok, "latest" | "preview" | "exp" | "experimental") {
            continue;
        }
        if let Some((a, b)) = parse_dotted_ver(tok) {
            if !saw_major {
                major = a;
                saw_major = true;
                if let Some(m) = b {
                    minor = m;
                    saw_minor = true;
                }
            } else if !saw_minor {
                minor = a;
                saw_minor = true;
            }
        } else {
            family_parts.push(*tok);
        }
    }

    let family = if family_parts.is_empty() {
        "claude-legacy".to_owned()
    } else {
        family_parts.join("-")
    };

    let rank = ModelRank {
        major,
        minor,
        patch: 0,
        stability: stability_score(&lower),
        canonical: u8::from(!is_dated),
        date_num,
        created_at: created_at.unwrap_or(0),
    };
    (family, rank)
}

/// Extract `(family, rank)` for a Gemini model id (without vendor prefix).
fn classify_gemini_model(id: &str, created_at: Option<i64>) -> (String, ModelRank) {
    let lower = id.trim().to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split('-').filter(|s| !s.is_empty()).collect();
    let (date_num, is_dated) = match parse_trailing_iso_date(&tokens) {
        Some((_, d)) => (d, true),
        None => (0, false),
    };
    let is_latest_alias = lower.ends_with("-latest");

    let (family, rest) = if let Some(r) = lower.strip_prefix("gemini-") {
        let variant = if r.contains("flash-lite") {
            "flash-lite"
        } else if r.contains("flash") {
            "flash"
        } else if r.contains("pro") {
            "pro"
        } else if r.contains("ultra") {
            "ultra"
        } else if r.contains("nano") {
            "nano"
        } else {
            // From Gemini 4 on each model has a name: `gemini-4-hydrogen`, `gemini-helium`.
            r.split('-').find(|t| t.starts_with(|c: char| c.is_ascii_alphabetic())).unwrap_or("other")
        };
        (format!("gemini-{variant}"), r)
    } else if let Some(r) = lower.strip_prefix("gemma-") {
        ("gemma".to_owned(), r)
    } else {
        (lower.clone(), lower.as_str())
    };

    let mut major = 0u32;
    let mut minor = 0u32;
    let mut patch = 0u32;
    for tok in rest.split('-') {
        if let Some((a, b)) = parse_dotted_ver(tok) {
            if major == 0 && a < 100 {
                major = a;
                minor = b.unwrap_or(0);
                break;
            }
        }
    }
    // For Gemma models, prefer larger parameter count (e.g. `27b` > `12b` > `9b`) within same version.
    if family == "gemma" {
        for tok in rest.split('-') {
            if let Some(num) = tok.strip_suffix('b').and_then(|n| n.parse::<u32>().ok()) {
                patch = num;
                break;
            }
        }
    }

    let rank = ModelRank {
        major,
        minor,
        patch,
        stability: stability_score(&lower),
        canonical: u8::from(!is_dated && !is_latest_alias),
        date_num,
        created_at: created_at.unwrap_or(0),
    };
    (family, rank)
}

/// Extract `(family, rank)` for an OpenAI model id (without vendor prefix).
fn classify_openai_model(id: &str, created_at: Option<i64>) -> (String, ModelRank) {
    let lower = id.trim().to_ascii_lowercase();
    let mut tokens: Vec<&str> = lower.split('-').filter(|s| !s.is_empty()).collect();
    let (date_num, is_dated) = match parse_trailing_iso_date(&tokens) {
        Some((drop_n, d)) => {
            tokens.truncate(tokens.len().saturating_sub(drop_n));
            (d, true)
        }
        None => (0, false),
    };
    let is_alias_variant = lower.contains("-chat-latest")
        || lower.ends_with("-latest")
        || lower.contains("-preview")
        || lower.contains("-search-");

    // o-series: `o1`, `o3`, `o4-mini`, `o3-pro`, etc.
    if let Some(first) = tokens.first()
        && first.len() >= 2
        && first.starts_with('o')
        && first.as_bytes()[1].is_ascii_digit()
        && let Ok(ver) = first[1..].parse::<u32>()
    {
        let family = if tokens.iter().any(|&t| t == "pro") {
            "o-pro"
        } else if tokens.iter().any(|&t| t == "mini") {
            "o-mini"
        } else {
            "o-full"
        };
        let rank = ModelRank {
            major: ver,
            minor: 0,
            patch: 0,
            stability: stability_score(&lower),
            canonical: u8::from(!is_dated && !is_alias_variant),
            date_num,
            created_at: created_at.unwrap_or(0),
        };
        return (family.to_owned(), rank);
    }

    // gpt / chatgpt series
    if lower.starts_with("gpt-") || lower.starts_with("chatgpt-") {
        // From GPT-5.6 on the sizes have names: `gpt-6-luna`, `gpt-6.1-terra`, `gpt-6.2-sol`.
        let named = ["luna", "terra", "sol", "astra"].into_iter().find(|n| tokens.contains(n));
        let family = if let Some(name) = named {
            let pro = if tokens.contains(&"pro") { "-pro" } else { "" };
            format!("gpt-{name}{pro}")
        } else if tokens.iter().any(|&t| t == "nano") {
            "gpt-nano".to_owned()
        } else if tokens.iter().any(|&t| t == "mini") {
            "gpt-mini".to_owned()
        } else if tokens.iter().any(|&t| t == "codex") {
            "gpt-codex".to_owned()
        } else {
            "gpt-flagship".to_owned()
        };
        let mut major = 0u32;
        let mut minor = 0u32;
        let mut patch = 1u32;
        if let Some(ver_tok) = tokens.get(1) {
            if let Some(stripped) = ver_tok.strip_suffix('o') {
                // `gpt-4o` ranks above `gpt-4` / `gpt-4-turbo`, below `gpt-4.1`
                if let Some((a, b)) = parse_dotted_ver(stripped) {
                    major = a;
                    minor = b.unwrap_or(0);
                    patch = 2;
                }
            } else if let Some((a, b)) = parse_dotted_ver(ver_tok) {
                major = a;
                minor = b.unwrap_or(0);
                patch = if tokens.iter().any(|&t| t == "turbo") { 1 } else if major <= 4 && minor == 0 { 0 } else { 1 };
            }
        }
        let is_chatgpt_alias = lower.starts_with("chatgpt-");
        let rank = ModelRank {
            major,
            minor,
            patch,
            stability: stability_score(&lower),
            canonical: u8::from(!is_dated && !is_alias_variant && !is_chatgpt_alias),
            date_num,
            created_at: created_at.unwrap_or(0),
        };
        return (family, rank);
    }

    // Fallback for any other OpenAI model: group by undating the id.
    let family = if tokens.is_empty() { lower.clone() } else { tokens.join("-") };
    let rank = ModelRank {
        major: 0,
        minor: 0,
        patch: 0,
        stability: stability_score(&lower),
        canonical: u8::from(!is_dated),
        date_num,
        created_at: created_at.unwrap_or(0),
    };
    (family, rank)
}

/// Generic classifier for third-party OpenRouter vendors (Meta, DeepSeek, Qwen, Mistral, xAI, etc.).
fn classify_generic_model(id: &str, created_at: Option<i64>) -> (String, ModelRank) {
    let lower = id.trim().to_ascii_lowercase();
    let mut tokens: Vec<&str> = lower.split('-').filter(|s| !s.is_empty()).collect();
    let (date_num, is_dated) = match parse_trailing_iso_date(&tokens) {
        Some((drop_n, d)) => {
            tokens.truncate(tokens.len().saturating_sub(drop_n));
            (d, true)
        }
        None => (0, false),
    };
    let mut major = 0u32;
    let mut minor = 0u32;
    let mut saw_ver = false;
    let mut family_parts: Vec<&str> = Vec::new();
    for tok in &tokens {
        let stripped_v = tok.strip_prefix('v').unwrap_or(tok);
        if !saw_ver && let Some((a, b)) = parse_dotted_ver(stripped_v) && a < 100 {
            major = a;
            minor = b.unwrap_or(0);
            saw_ver = true;
            continue;
        }
        if matches!(*tok, "latest" | "preview" | "exp" | "beta") {
            continue;
        }
        family_parts.push(*tok);
    }
    let family = if family_parts.is_empty() {
        lower.clone()
    } else {
        family_parts.join("-")
    };
    let rank = ModelRank {
        major,
        minor,
        patch: 0,
        stability: stability_score(&lower),
        canonical: u8::from(!is_dated && !lower.ends_with("-latest")),
        date_num,
        created_at: created_at.unwrap_or(0),
    };
    (family, rank)
}

fn classify_openrouter_model(id: &str, created_at: Option<i64>) -> (String, ModelRank) {
    let lower = id.trim().to_ascii_lowercase();
    let (without_tag, has_tag) = match lower.split_once(':') {
        Some((base, _tag)) => (base, true),
        None => (lower.as_str(), false),
    };
    let (vendor, model_part) = match without_tag.split_once('/') {
        Some((v, m)) => (v, m),
        None => ("", without_tag),
    };
    let (fam, mut rank) = match vendor {
        "anthropic" => classify_anthropic_model(model_part, created_at),
        "google" => classify_gemini_model(model_part, created_at),
        "openai" => classify_openai_model(model_part, created_at),
        "openrouter" => (
            model_part.to_owned(),
            ModelRank {
                major: 0,
                minor: 0,
                patch: 0,
                stability: 2,
                canonical: 1,
                date_num: 0,
                created_at: created_at.unwrap_or(0),
            },
        ),
        _ => classify_generic_model(model_part, created_at),
    };
    if has_tag {
        rank.canonical = 0;
    }
    (format!("{vendor}/{fam}"), rank)
}

/// Group `all_models` by provider family and return `(latest_per_family, hidden_older_models)`:
/// - Picks only the single highest-version model per family (Anthropic: `opus`, `sonnet`, `haiku`,
///   `fable`, etc.; Gemini: `pro`, `flash`, `flash-lite`, etc.; OpenAI: `gpt-flagship`, `gpt-mini`,
///   `gpt-nano`, `o-pro`, `o-full`, `o-mini`; OpenRouter: `(vendor, family)`).
/// - Keeps all locally pulled Ollama models visible by default.
/// - Always keeps any model listed in `currently_selected` visible in `latest_per_family` so the
///   picker never hides the user's active selection.
pub fn curated_latest_models(
    provider: AiProviderId,
    all_models: &[AiModelInfo],
    currently_selected: &[&str],
) -> (Vec<AiModelInfo>, Vec<AiModelInfo>) {
    if provider.answers_here() || all_models.len() <= 1 {
        return (all_models.to_vec(), Vec::new());
    }

    let mut best_by_family: std::collections::BTreeMap<String, (usize, ModelRank)> =
        std::collections::BTreeMap::new();
    for (idx, m) in all_models.iter().enumerate() {
        let (family, rank) = match provider {
            AiProviderId::Anthropic => classify_anthropic_model(&m.id, m.created_at),
            AiProviderId::Gemini => classify_gemini_model(&m.id, m.created_at),
            AiProviderId::OpenAi => classify_openai_model(&m.id, m.created_at),
            AiProviderId::OpenRouter => classify_openrouter_model(&m.id, m.created_at),
            AiProviderId::Ollama | AiProviderId::OpenCode | AiProviderId::AppleIntelligence => unreachable!(),
        };
        match best_by_family.get(&family) {
            Some((best_idx, best_rank)) => {
                let better = rank > *best_rank
                    || (rank == *best_rank && m.id < all_models[*best_idx].id);
                if better {
                    best_by_family.insert(family, (idx, rank));
                }
            }
            None => {
                best_by_family.insert(family, (idx, rank));
            }
        }
    }

    let mut winner_indices: std::collections::BTreeSet<usize> =
        best_by_family.values().map(|(idx, _)| *idx).collect();

    // Always include the user's currently selected model(s) in the visible list.
    for sel in currently_selected {
        let sel = sel.trim();
        if !sel.is_empty()
            && let Some(idx) = all_models.iter().position(|m| m.id == sel)
        {
            winner_indices.insert(idx);
        }
    }

    let mut visible = Vec::with_capacity(winner_indices.len());
    let mut hidden = Vec::with_capacity(all_models.len().saturating_sub(winner_indices.len()));
    for (idx, m) in all_models.iter().enumerate() {
        if winner_indices.contains(&idx) {
            visible.push(m.clone());
        } else {
            hidden.push(m.clone());
        }
    }
    (visible, hidden)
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
    /// Configured reasoning / thinking level for fast inbox triage (`Auto` resolves to Off or Low).
    #[serde(default)]
    pub triage_reasoning: ReasoningLevel,
    /// Configured reasoning / thinking level for chat & reply drafting (`Auto` resolves to Medium).
    #[serde(default)]
    pub chat_reasoning: ReasoningLevel,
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
    /// The person chose no AI, whatever is set up: nothing asks one until they choose one again.
    /// (Its key, models and the rest stay for then.)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// Whether the chosen provider can sort now, the same question the switch goes by; None: nobody looked.
    /// This and the five below are for a paired phone and said to it alone. Only looked at, never tried: nothing starts, signs in or
    /// is sent because a phone reads these settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<bool>,
    /// Whether it can write now, as Polish and drafts need. (One of OpenCode's models that only sort can't.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writes: Option<bool>,
    /// Whether it answers questions about the mail (Ask). Only said where it doesn't, though it may write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<bool>,
    /// A paired phone may turn sorting by itself on and off, and accounts in and out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub phone_may_change: bool,
    /// Who gets the mail (`reads`), and all that sorting sends (`sorting_sends`), for a phone to say as
    /// they are before it turns anything on. None under "No AI": nobody gets any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<MailReader>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what_is_sent: Option<String>,
}

impl AiConfigView {
    /// Whether the provider set up here can be asked: not turned off, and with a key where it
    /// takes one. (OpenCode's connection is its own: `OpenCode::on`.)
    pub fn can_ask(&self) -> bool {
        !self.off && (!self.provider.needs_key() || self.key_source != KeySource::None)
    }

    /// What another device gets of these settings: what its page shows. Not "About you", an address of the
    /// person's own, the models, what it costs or where the key is kept: only that there is one, which
    /// iPhone versions before `ready` go by. Every field is named, so a new one has to choose.
    pub fn for_another_device(self) -> Self {
        let Self {
            provider,
            triage_model: _,
            chat_model: _,
            triage_reasoning: _,
            chat_reasoning: _,
            custom_base_url: _,
            auto_triage,
            daily_token_cap: _,
            daily_tokens_used: _,
            key_source,
            personal_context: _,
            catchup_scope: _,
            disabled_accounts,
            off,
            ready,
            writes,
            answers,
            phone_may_change,
            reader,
            what_is_sent,
        } = self;
        Self {
            provider,
            triage_model: String::new(),
            chat_model: String::new(),
            triage_reasoning: ReasoningLevel::Auto,
            chat_reasoning: ReasoningLevel::Auto,
            custom_base_url: None,
            auto_triage,
            daily_token_cap: 0,
            daily_tokens_used: 0,
            key_source: if key_source == KeySource::None { KeySource::None } else { KeySource::Keychain },
            personal_context: String::new(),
            catchup_scope: TriageCatchupScope::default(),
            disabled_accounts,
            off,
            ready,
            writes,
            answers,
            phone_may_change,
            reader,
            what_is_sent,
        }
    }

    /// Who gets what this AI reads.
    pub fn reads(&self) -> MailReader {
        // As the Mac told it: another device doesn't get the address to tell it by.
        if let Some(told) = &self.reader {
            return told.clone();
        }
        let own = self.custom_base_url.as_deref().map(host).filter(|h| !h.is_empty());
        match (self.provider, own) {
            (AiProviderId::AppleIntelligence, _) | (AiProviderId::Ollama, None) => MailReader::ThisMac,
            (AiProviderId::Ollama, Some(h)) if h.eq_ignore_ascii_case("localhost") || h.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()) => MailReader::ThisMac,
            (_, Some(h)) => MailReader::Host(h.to_owned()),
            (AiProviderId::Gemini, None) => MailReader::Company("Google".to_owned()),
            (p, None) => MailReader::Company(p.label().to_owned()),
        }
    }

    /// `reads`, by name; None: it runs on the computer the mail is on.
    pub fn sent_to(&self) -> Option<String> {
        match self.reads() {
            MailReader::ThisMac => None,
            MailReader::Company(name) | MailReader::Host(name) => Some(name),
        }
    }

    /// All that goes to the AI while it sorts by itself, for the person to read before they turn it on
    /// and while it is on: what comes in, what a catch-up covers (`catchup_scope`), and what they scroll
    /// to, as the engine has it. Every place that offers the switch says this, the phone's too.
    /// `arrivals_only`: an OpenCode model that only answers set questions, and reads mail as it comes
    /// in. `here`: how the computer the mail is on is called there ("this Mac").
    pub fn sorting_sends(&self, arrivals_only: bool, here: &str) -> String {
        let what = match self.catchup_scope {
            _ if arrivals_only => "New mail is",
            TriageCatchupScope::ActiveAnd14Days => "New mail, mail from the last 14 days (30 in the inbox) and older mail you scroll to are",
            TriageCatchupScope::Last30Days => "New mail, mail from the last 30 days and older mail you scroll to are",
            TriageCatchupScope::Last90Days => "New mail, mail from the last 90 days and older mail you scroll to are",
            TriageCatchupScope::Everything => "New mail and all the mail already here are",
        };
        let mut said = match self.sent_to() {
            Some(who) => format!("{what} sent to {who} for sorting."),
            None => format!("{what} read for sorting on {here}, and nowhere else."),
        };
        // (Its suggested replies wait for the same switch.)
        if self.provider == AiProviderId::OpenCode && !self.chat_model.is_empty() {
            said.push_str(" Opening a mail that asks you something sends it too, to suggest replies.");
        }
        said
    }
}

/// Who gets the mail an AI reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MailReader {
    /// The company, as people know it.
    #[serde(rename = "company")]
    Company(String),
    /// An address of the person's own.
    #[serde(rename = "host")]
    Host(String),
    /// It runs on the computer the mail is on.
    ThisMac,
}

impl MailReader {
    /// As a phone shows it, and sends it back with what it turns on (`AiConfigPatch::shown_company`).
    pub fn shown(&self) -> &str {
        match self {
            Self::Company(name) | Self::Host(name) => name,
            Self::ThisMac => "ThisMac",
        }
    }
}

/// The host in an address: no scheme, name, port or path.
fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let rest = rest.split(['/', '?', '#']).next().unwrap_or("");
    let rest = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
    match rest.strip_prefix('[') {
        Some(six) => six.split(']').next().unwrap_or(""),
        None => rest.split(':').next().unwrap_or(""),
    }
}

impl Default for AiConfigView {
    fn default() -> Self {
        let provider = AiProviderId::default();
        Self {
            provider,
            triage_model: provider.default_triage_model().to_owned(),
            chat_model: provider.default_chat_model().to_owned(),
            triage_reasoning: ReasoningLevel::Auto,
            chat_reasoning: ReasoningLevel::Auto,
            custom_base_url: None,
            // Opt-in: no mail reaches a provider in the background until the person turns this on.
            auto_triage: false,
            daily_token_cap: DEFAULT_DAILY_TOKEN_CAP,
            daily_tokens_used: 0,
            key_source: KeySource::None,
            personal_context: String::new(),
            catchup_scope: TriageCatchupScope::default(),
            disabled_accounts: std::collections::BTreeSet::new(),
            off: false,
            ready: None,
            writes: None,
            answers: None,
            phone_may_change: false,
            reader: None,
            what_is_sent: None,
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
    pub triage_reasoning: Option<ReasoningLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_reasoning: Option<ReasoningLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_base_url: Option<String>,
    /// Drop the custom base URL (wins over `custom_base_url`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_custom_base_url: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_triage: Option<bool>,
    /// With `auto_triage` on, for OpenCode: new mail is what arrives from now, not since it was connected.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_now: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_token_cap: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catchup_scope: Option<TriageCatchupScope>,
    /// Atomically enable (`true`) or disable (`false`) AI triage for one account id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_account_enabled: Option<(String, bool)>,
    /// No AI at all (`true`), which also turns sorting by itself off. Choosing a provider, or
    /// turning sorting by itself on, ends it without being said here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<bool>,
    /// Who the mail goes to as the phone showed it (`MailReader::shown`), with whatever it turns on: by
    /// now it may be another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_company: Option<String>,
}

impl AiConfigPatch {
    /// Whether mail goes to the AI by this that didn't before.
    pub fn turns_on(&self) -> bool {
        self.auto_triage == Some(true) || self.set_account_enabled.as_ref().is_some_and(|(_, on)| *on)
    }

    /// Whether this is one of the two changes a paired phone may make: sorting by itself on or off, and
    /// one account in or out; turned on only with who the phone said gets the mail. Every field is
    /// named, so a new one has to choose.
    pub fn a_phone_may_send(&self) -> bool {
        let Self {
            provider: None,
            triage_model: None,
            chat_model: None,
            triage_reasoning: None,
            chat_reasoning: None,
            custom_base_url: None,
            clear_custom_base_url: false,
            auto_triage,
            from_now: false,
            daily_token_cap: None,
            personal_context: None,
            catchup_scope: None,
            set_account_enabled,
            off: None,
            shown_company,
        } = self
        else {
            return false;
        };
        (auto_triage.is_some() || set_account_enabled.is_some()) && (!self.turns_on() || shown_company.is_some())
    }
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
    /// The answer was made from only some of this conversation's words. Counted, not the model's claim.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_in_part: bool,
}

/// The line under an answer about conversations it was made from in part and doesn't name as a source
/// (those say it themselves, `AiCitation::read_in_part`): the text's last paragraph, plain words.
/// `named`: whether the answer names any source.
pub fn read_in_part_line(conversations: usize, named: bool) -> String {
    let other = if named { "other " } else { "" };
    format!("Read only part of {conversations} {other}conversation{}.", if conversations == 1 { "" } else { "s" })
}

/// An answer's own text, and the `read_in_part_line` under it, for an app to show it quietly.
pub fn split_read_in_part(text: &str) -> (&str, Option<&str>) {
    let Some((own, line)) = text.rsplit_once("\n\n") else { return (text, None) };
    let count = line.strip_prefix("Read only part of ").and_then(|r| r.split_once(' ')).and_then(|(n, _)| n.parse().ok());
    match count {
        Some(n) if [true, false].iter().any(|named| read_in_part_line(n, *named) == line) => (own, Some(line)),
        _ => (text, None),
    }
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
    /// An answer from before drafts were left out, which may quote one: it isn't sent to an AI again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stays_here: bool,
}

impl AiChatMessage {
    /// An earlier answer that isn't sent again. Its turn stays, so that the AI sees one was given: two
    /// questions in a row make no sense to it, and some servers refuse them.
    pub fn left_out(&mut self) {
        if !self.text.trim().is_empty() {
            self.text = "(Earlier answer left out.)".into();
        }
        self.citations.clear();
        self.proposals.clear();
    }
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
    /// Why there are no words (\"notConfigured\", \"budget\", \"offline\", \"auth\", \"rateLimited\",
    /// \"safetyBlocked\", \"provider\"; \"repeated\": it gave back what was sent along), when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

impl AiDraft {
    /// No words, and why (`problem`).
    pub fn none(problem: &str) -> Self {
        Self { text: String::new(), model: None, problem: Some(problem.to_owned()) }
    }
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
        assert_eq!(SidebarBucket::EverythingElse.label(), "Other");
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
        assert_eq!(AiProviderId::Gemini.normalize_model("claude-sonnet-4-5", true), "gemini-4-hydrogen");

        assert!(AiProviderId::Anthropic.model_matches("claude-haiku-4-5"));
        assert!(!AiProviderId::Anthropic.model_matches("gemini-2.5-flash"));
        assert!(!AiProviderId::Anthropic.model_matches("gpt-5"));
        assert!(!AiProviderId::Anthropic.model_matches("anthropic/claude-sonnet-4.5"));
        assert_eq!(AiProviderId::Anthropic.normalize_model("gpt-5", false), "claude-haiku-5-5");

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
        assert_eq!(AiProviderId::OpenRouter.normalize_model("gemini-2.5-flash", false), "anthropic/claude-haiku-5.5");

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

    #[test]
    fn reasoning_level_resolution_and_labels() {
        // Serde & slug round-trip.
        for lvl in ReasoningLevel::ALL {
            assert_eq!(ReasoningLevel::from_slug(lvl.slug()), Some(lvl));
            let json = serde_json::to_string(&lvl).unwrap();
            assert_eq!(json, format!("\"{}\"", lvl.slug()));
            let back: ReasoningLevel = serde_json::from_str(&json).unwrap();
            assert_eq!(back, lvl);
        }
        assert_eq!(ReasoningLevel::default(), ReasoningLevel::Auto);

        // Triage Auto -> Off on standard models, Low on reasoning-only models.
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Triage, "gemini-2.5-flash"),
            EffectiveReasoning::Off
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Triage, "claude-haiku-4-5"),
            EffectiveReasoning::Off
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Triage, "gpt-5-mini"),
            EffectiveReasoning::Off
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Triage, "gemini-2.5-pro"),
            EffectiveReasoning::Low
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Triage, "gemini-3-pro"),
            EffectiveReasoning::Low
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Triage, "o4-mini"),
            EffectiveReasoning::Low
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Triage, "o3"),
            EffectiveReasoning::Low
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Triage, "openai/o3-mini"),
            EffectiveReasoning::Low
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Triage, "google/gemini-2.5-pro"),
            EffectiveReasoning::Low
        );

        // Chat Auto -> Medium across models.
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Chat, "claude-sonnet-4-5"),
            EffectiveReasoning::Medium
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Chat, "gemini-2.5-pro"),
            EffectiveReasoning::Medium
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Auto, AiTaskTier::Chat, "gpt-5"),
            EffectiveReasoning::Medium
        );

        // Explicit overrides win over Auto.
        assert_eq!(
            effective_reasoning(ReasoningLevel::High, AiTaskTier::Triage, "gemini-2.5-flash"),
            EffectiveReasoning::High
        );
        assert_eq!(
            effective_reasoning(ReasoningLevel::Off, AiTaskTier::Chat, "claude-sonnet-4-5"),
            EffectiveReasoning::Off
        );

        // Human-readable resolved labels.
        assert_eq!(
            reasoning_resolved_label(ReasoningLevel::Auto, AiTaskTier::Triage, "claude-haiku-4-5"),
            "Auto · Off"
        );
        assert_eq!(
            reasoning_resolved_label(ReasoningLevel::Auto, AiTaskTier::Triage, "o4-mini"),
            "Auto · Low"
        );
        assert_eq!(
            reasoning_resolved_label(ReasoningLevel::Auto, AiTaskTier::Chat, "claude-sonnet-4-5"),
            "Auto · Medium"
        );
        assert_eq!(
            reasoning_paren_label(ReasoningLevel::Auto, AiTaskTier::Triage, "gemini-2.5-flash"),
            "Auto (Off)"
        );
        assert_eq!(
            reasoning_paren_label(ReasoningLevel::Auto, AiTaskTier::Triage, "gemini-2.5-pro"),
            "Auto (Low)"
        );
        assert_eq!(
            reasoning_paren_label(ReasoningLevel::Auto, AiTaskTier::Chat, "gpt-5"),
            "Auto (Medium)"
        );
        assert_eq!(
            reasoning_resolved_label(ReasoningLevel::High, AiTaskTier::Chat, "gpt-5"),
            "High"
        );
    }

    #[test]
    fn each_model_is_sent_only_an_effort_it_takes() {
        // What goes out for Off, Low, Medium and High.
        const FROM_NONE: Option<[&str; 4]> = Some(["none", "low", "medium", "high"]);
        const FROM_MINIMAL: Option<[&str; 4]> = Some(["minimal", "low", "medium", "high"]);
        const FROM_LOW: Option<[&str; 4]> = Some(["low", "low", "medium", "high"]);
        const FROM_MEDIUM: Option<[&str; 4]> = Some(["medium", "medium", "medium", "high"]);
        const ONLY_HIGH: Option<[&str; 4]> = Some(["high"; 4]);
        let table: &[(&[&str], Option<[&str; 4]>)] = &[
            (&["claude-haiku-5-5", "anthropic/claude-haiku-5.5", "claude-opus-5", "claude-sonnet-5"], FROM_NONE),
            (&["claude-sonnet-5-5", "claude-sonnet-5-6", "anthropic/claude-sonnet-5.6", "claude-opus-5-6", "claude-fable-5-2", "claude-mythos-5-2", "claude-mythos-preview"], FROM_LOW),
            (&["claude-haiku-4-5-20251001", "claude-opus-4-8", "~anthropic/claude-sonnet-latest"], None),
            (&["gemini-3.5-flash-lite", "google/gemini-3.5-flash-lite", "gemini-3.6-flash", "gemini-3-flash-preview", "gemini-helium"], FROM_MINIMAL),
            (&["gemini-3.7-flash", "gemini-3.8-flash", "gemini-4-hydrogen", "google/gemini-4-neon", "gemini-3.1-pro-preview", "gemini-2.5-pro"], FROM_LOW),
            (&["gemini-2.5-flash", "gemini-2.0-flash", "gemini-flash-latest"], None),
            (&["gpt-6-luna", "openai/gpt-6-luna:batch", "openai/gpt-6-luna-pro", "gpt-6.1-terra", "gpt-6-sol", "gpt-5.5", "gpt-5.4-mini"], FROM_NONE),
            (&["gpt-6.2-sol", "openai/gpt-6.2-sol-pro", "openai/gpt-6.1-terra-pro", "gpt-6.3-astra", "o3", "o4-mini"], FROM_LOW),
            (&["gpt-5-codex", "openai/gpt-5.1-codex-mini", "openai/gpt-5.1-codex-max", "gpt-5.2-codex"], FROM_LOW),
            (&["gpt-5", "openai/gpt-5-mini", "gpt-5-nano-2025-08-07"], FROM_MINIMAL),
            (&["openai/gpt-5.5-pro", "gpt-5.2-pro-2025-12-11"], FROM_MEDIUM),
            (&["gpt-5-pro", "gpt-5-pro-2025-10-06"], ONLY_HIGH),
            (&["gpt-5-chat-latest", "openai/gpt-5.2-chat", "gpt-chat-latest", "gpt-4.1", "gpt-4o", "openai/gpt-oss-120b", "~openai/gpt-sol-latest"], None),
            (&["deepseek/deepseek-r1"], FROM_LOW),
            (&["mistralai/mistral-large", "openrouter/auto", "maker/new-model", "maker/o10-chat", "maker/o365-mini", "maker/deepseek-r10", ""], None),
            (&["OpenAI/GPT-6-Luna:nitro", " ~openai/gpt-6-luna "], FROM_NONE),
        ];
        for &(models, sent) in table {
            for model in models {
                use EffectiveReasoning::{High, Low, Medium, Off};
                let got = [Off, Low, Medium, High].map(|level| effort_to_send(model, level));
                assert_eq!(got, sent.map_or([None; 4], |s| s.map(Some)), "{model}");
                // Settings says "Off" only where thinking can be off, or nearly.
                assert_eq!(model_requires_min_thinking(model), sent.is_some_and(|s| !matches!(s[0], "none" | "minimal")), "{model}");
            }
        }
        for provider in [AiProviderId::Gemini, AiProviderId::Anthropic, AiProviderId::OpenAi, AiProviderId::OpenRouter] {
            assert!(!model_requires_min_thinking(provider.default_triage_model()), "{provider:?} sorts without thinking");
        }
    }

    #[test]
    fn models_with_short_answers_are_known_never_to_think() {
        for model in [
            "cohere/command-r-08-2024", "cohere/command-r-plus-08-2024", "cohere/command-r7b-12-2024", "amazon/nova-lite-v1", "amazon/nova-micro-v1",
            "amazon/nova-pro-v1", "google/gemma-2-27b-it", "openai/gpt-4o-2024-05-13", "tencent/hy-mt2-1.8b", "tencent/hy-mt2-30b-a3b",
            "tencent/hy-mt2-7b", "bytedance/ui-tars-1.5-7b", "scaledown/summarize", "sao10k/l3-lunaris-8b", "gryphe/mythomax-l2-13b",
        ] {
            assert!(model_never_thinks(model) && lowest_effort(model).is_none(), "{model}");
        }
        for model in ["maker/new-model", "amazon/nova-2-lite-v1", "openai/gpt-oss-120b", "gpt-5-mini", "google/gemma-4-31b-it", "tencent/hy4.1-flash", "deepseek/deepseek-r1", ""] {
            assert!(!model_never_thinks(model), "{model}");
        }
    }

    #[test]
    fn only_a_starting_model_that_is_gone_is_replaced() {
        use AiProviderId::{Anthropic, Gemini, Ollama, OpenAi, OpenRouter};
        for (provider, chat, old, new) in [
            (Gemini, false, "gemini-2.5-flash", "gemini-3.5-flash-lite"),
            (Gemini, true, "gemini-2.5-pro", "gemini-4-hydrogen"),
            (Anthropic, true, "claude-sonnet-4-5", "claude-sonnet-5-6"),
            (OpenAi, false, "gpt-5-mini", "gpt-6-luna"),
            (OpenAi, true, "gpt-5", "gpt-6.2-sol"),
            (OpenRouter, false, "google/gemini-2.5-flash", "google/gemini-3.5-flash-lite"),
        ] {
            assert_eq!(provider.retired_default_replacement(old, chat), Some(new), "{old}");
            assert_eq!(provider.retired_default_replacement(old, !chat), None, "{old} was never the start of the other task");
            assert!(provider.default_models().iter().any(|m| m.id == new), "{new} is offered");
            let maker = |id: &str| id.split_once('/').map(|(maker, _)| maker.to_owned());
            assert_eq!(maker(old), maker(new), "the same company reads the mail");
        }
        for (provider, chat, kept) in [
            // Old starting models that still work.
            (Anthropic, false, "claude-haiku-4-5"),
            (OpenRouter, true, "anthropic/claude-sonnet-4.5"),
            (Ollama, false, "llama3.2"),
            // Gone or not, never Aplos's own choice.
            (Anthropic, true, "claude-opus-4-1"),
            (Anthropic, true, "claude-sonnet-4-5-20250929"),
            (OpenAi, true, "gpt-4.1"),
            (Gemini, false, "gemini-2.5-flash-lite"),
        ] {
            assert_eq!(provider.retired_default_replacement(kept, chat), None, "{kept}");
        }
    }

    #[test]
    fn the_picker_shows_one_of_each_named_model() {
        let shown = |provider: AiProviderId, ids: &[&str]| {
            let all: Vec<AiModelInfo> = ids.iter().map(|id| AiModelInfo { id: (*id).to_owned(), ..AiModelInfo::default() }).collect();
            let (visible, _) = curated_latest_models(provider, &all, &[]);
            visible.into_iter().map(|m| m.id).collect::<Vec<_>>()
        };
        assert_eq!(
            shown(AiProviderId::Gemini, &["gemini-helium", "gemini-4-neon", "gemini-4-hydrogen", "gemini-4-carbon", "gemini-3.8-flash", "gemini-3.6-flash", "gemini-3.5-flash-lite", "gemini-3.1-flash-lite"]),
            ["gemini-helium", "gemini-4-neon", "gemini-4-hydrogen", "gemini-4-carbon", "gemini-3.8-flash", "gemini-3.5-flash-lite"]
        );
        assert_eq!(
            shown(AiProviderId::OpenAi, &["gpt-6.3-astra", "gpt-6.2-astra", "gpt-6.2-sol", "gpt-6.1-sol", "gpt-6.1-terra", "gpt-5.6-terra", "gpt-6-luna", "gpt-5.6-luna", "gpt-5.5", "gpt-5.4"]),
            ["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6.1-terra", "gpt-6-luna", "gpt-5.5"]
        );
        for provider in AiProviderId::ALL {
            let defaults = provider.default_models();
            let (visible, hidden) = curated_latest_models(provider, &defaults, &[]);
            assert_eq!(visible.len(), defaults.len(), "{provider:?} hides {hidden:?}");
        }
    }

    #[test]
    fn curated_latest_models_deduplicates_anthropic_families_including_fable() {
        let mk = |id: &str, created: i64| AiModelInfo {
            id: id.to_owned(),
            display_name: None,
            created_at: Some(created),
            recommended_triage: false,
            recommended_chat: false,
            sorts_only: false,
        };
        let all = vec![
            mk("claude-opus-4-7", 1770000000),
            mk("claude-opus-4-6-20260201", 1769000000),
            mk("claude-opus-4-5-20251101", 1762000000),
            mk("claude-opus-4-1", 1754000000),
            mk("claude-opus-4-1-20250805", 1754000000),
            mk("claude-3-opus-20240229", 1709000000),
            mk("claude-sonnet-4-6", 1769500000),
            mk("claude-sonnet-4-5-20250929", 1759100000),
            mk("claude-sonnet-4-5", 1759100000),
            mk("claude-3-7-sonnet-20250219", 1739900000),
            mk("claude-3-5-sonnet-20241022", 1729550000),
            mk("claude-3-5-sonnet-20240620", 1718840000),
            mk("claude-haiku-4-5-20251001", 1759270000),
            mk("claude-haiku-4-5", 1759270000),
            mk("claude-3-5-haiku-20241022", 1729550000),
            mk("claude-3-haiku-20240307", 1709760000),
            mk("claude-fable-4-5", 1768000000),
            mk("claude-fable-4-5-20260110", 1768000000),
            mk("claude-fable-4-1-20251015", 1760500000),
        ];

        let (visible, hidden) = curated_latest_models(AiProviderId::Anthropic, &all, &[]);
        let vis_ids: Vec<&str> = visible.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            vis_ids,
            vec![
                "claude-opus-4-7",
                "claude-sonnet-4-6",
                "claude-haiku-4-5",
                "claude-fable-4-5",
            ],
            "expected strictly 1 latest per family (opus, sonnet, haiku, fable)"
        );
        assert_eq!(visible.len() + hidden.len(), all.len());
        assert!(hidden.iter().any(|m| m.id == "claude-haiku-4-5-20251001"));
        assert!(hidden.iter().any(|m| m.id == "claude-3-5-haiku-20241022"));
        assert!(hidden.iter().any(|m| m.id == "claude-fable-4-1-20251015"));

        // Currently selected older model is ALWAYS kept visible!
        let (vis_with_sel, hid_with_sel) = curated_latest_models(
            AiProviderId::Anthropic,
            &all,
            &["claude-3-5-sonnet-20241022"],
        );
        let vis_sel_ids: Vec<&str> = vis_with_sel.iter().map(|m| m.id.as_str()).collect();
        assert!(vis_sel_ids.contains(&"claude-3-5-sonnet-20241022"));
        assert!(vis_sel_ids.contains(&"claude-sonnet-4-6"));
        assert!(!hid_with_sel.iter().any(|m| m.id == "claude-3-5-sonnet-20241022"));
        assert_eq!(vis_with_sel.len(), 5);
    }

    #[test]
    fn curated_latest_models_deduplicates_gemini_openai_openrouter_and_keeps_ollama() {
        let mk = |id: &str, created: Option<i64>| AiModelInfo {
            id: id.to_owned(),
            display_name: None,
            created_at: created,
            recommended_triage: false,
            recommended_chat: false,
            sorts_only: false,
        };

        // Gemini: 1 pro, 1 flash, 1 flash-lite
        let gemini = vec![
            mk("gemini-3-pro", None),
            mk("gemini-2.5-pro", None),
            mk("gemini-2.5-pro-preview-06-05", None),
            mk("gemini-2.5-pro-exp-03-25", None),
            mk("gemini-2.5-flash", None),
            mk("gemini-2.5-flash-preview-05-20", None),
            mk("gemini-2.0-flash", None),
            mk("gemini-2.0-flash-001", None),
            mk("gemini-2.5-flash-lite", None),
            mk("gemini-2.0-flash-lite-001", None),
        ];
        let (g_vis, g_hid) = curated_latest_models(AiProviderId::Gemini, &gemini, &[]);
        let g_ids: Vec<&str> = g_vis.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(g_ids, vec!["gemini-3-pro", "gemini-2.5-flash", "gemini-2.5-flash-lite"]);
        assert_eq!(g_hid.len(), 7);

        // OpenAI: gpt-flagship, gpt-mini, gpt-nano, o-pro, o-full, o-mini
        let openai = vec![
            mk("gpt-5", Some(1755000000)),
            mk("gpt-5-2025-08-07", Some(1754500000)),
            mk("gpt-4.1", Some(1744000000)),
            mk("gpt-4o", Some(1720000000)),
            mk("gpt-4o-2024-08-06", Some(1722900000)),
            mk("gpt-5-mini", Some(1755000000)),
            mk("gpt-5-mini-2025-08-07", Some(1754500000)),
            mk("gpt-4.1-mini", Some(1744000000)),
            mk("gpt-5-nano", Some(1755000000)),
            mk("gpt-4.1-nano", Some(1744000000)),
            mk("o3-pro", Some(1750000000)),
            mk("o1-pro", Some(1740000000)),
            mk("o3", Some(1745000000)),
            mk("o3-2025-04-16", Some(1744800000)),
            mk("o1", Some(1734000000)),
            mk("o4-mini", Some(1745000000)),
            mk("o3-mini", Some(1738000000)),
        ];
        let (o_vis, o_hid) = curated_latest_models(AiProviderId::OpenAi, &openai, &[]);
        let o_ids: Vec<&str> = o_vis.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            o_ids,
            vec!["gpt-5", "gpt-5-mini", "gpt-5-nano", "o3-pro", "o3", "o4-mini"]
        );
        assert_eq!(o_hid.len(), openai.len() - 6);

        // OpenRouter: grouped by (vendor, family)
        let openrouter = vec![
            mk("openrouter/auto", Some(1700000000)),
            mk("anthropic/claude-sonnet-4.5", Some(1759000000)),
            mk("anthropic/claude-sonnet-4", Some(1747000000)),
            mk("anthropic/claude-3.5-sonnet", Some(1729000000)),
            mk("anthropic/claude-haiku-4.5", Some(1759200000)),
            mk("anthropic/claude-3.5-haiku", Some(1729000000)),
            mk("google/gemini-2.5-flash", Some(1750000000)),
            mk("google/gemini-2.5-flash:free", Some(1750000000)),
            mk("google/gemini-2.0-flash-001", Some(1739000000)),
            mk("openai/gpt-5", Some(1755000000)),
            mk("openai/gpt-4.1", Some(1744000000)),
            mk("meta-llama/llama-3.3-70b-instruct", Some(1733000000)),
            mk("meta-llama/llama-3.1-70b-instruct", Some(1721000000)),
        ];
        let (or_vis, or_hid) = curated_latest_models(AiProviderId::OpenRouter, &openrouter, &[]);
        let or_ids: Vec<&str> = or_vis.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            or_ids,
            vec![
                "openrouter/auto",
                "anthropic/claude-sonnet-4.5",
                "anthropic/claude-haiku-4.5",
                "google/gemini-2.5-flash",
                "openai/gpt-5",
                "meta-llama/llama-3.3-70b-instruct",
            ]
        );
        assert_eq!(or_hid.len(), openrouter.len() - 6);

        // Ollama: keeps all locally pulled models visible
        let ollama = vec![
            mk("llama3.2:latest", None),
            mk("llama3.2:1b", None),
            mk("qwen2.5:7b", None),
        ];
        let (oll_vis, oll_hid) = curated_latest_models(AiProviderId::Ollama, &ollama, &[]);
        assert_eq!(oll_vis.len(), 3);
        assert!(oll_hid.is_empty());
    }
}
