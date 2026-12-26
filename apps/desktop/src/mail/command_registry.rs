//! Unified `Cmd+K` Command Registry & 4-Tier Fuzzy Matcher for Aplos Mail.
//!
//! Pure, deterministic, zero-UI-dependency module designed to sit between `Mail` state and both
//! the modal `Cmd+K` palette and the unified right-hand search/chat sidebar (Wave C wiring).
//!
//! # Key Design Invariants
//! - **Complete Aplos command surface:** Covers every navigation (`Go to Needs you`, `Updates`,
//!   `New people`, `Waiting on`, `Receipts & Records`, `Newsletters`, `Everything Else`, `Later`,
//!   plus core mailboxes and tools), compose (`New Email`, `Reply`, `Reply all`, `Forward`,
//!   `Draft reply with AI`), triage (`Mark done`, `Remind me`, `Unsubscribe`, `Mark all read`,
//!   `Sort the inbox again`, `Move to section or bucket…`, `Why is this here`), reader (`Toggle Summary
//!   / Full`), and AI (`Ask AI about this conversation`, `Open AI Chat`, `Open AI Settings`,
//!   `Switch AI Provider`) action.
//! - **4-tier fuzzy scoring with total-order determinism:** `Exact > Prefix > WordBoundary >
//!   Subsequence`, with Unicode accent/diacritic folding, char-boundary-safe UTF-8 highlight
//!   spans, thread context boosting, and bounded recency boosting that **never** beats an exact
//!   label match and **never** promotes a weak match into a strong Enter target.
//! - **`>` Command-only mode:** A leading `>` restricts the palette strictly to commands, hides
//!   Search/Ask/Email rows, raises the command cap (`COMMANDS_ONLY_LIMIT`), and always highlights
//!   the top matching command.
//! - **Zero ambiguity with `Enter -> Ask AI` (Wave 4C P0-1):** Short keyword queries (`"stripe"`,
//!   `"stripe invoice"`), weak-keyword collisions (`"file"`, `"tag"`), search operators
//!   (`"from:aws billing"`), and strong commands (`"arch"`, `"ks"`, `"reply all"`) NEVER blindly
//!   fire an LLM on `Enter`. Only explicit questions (`?`, `know_text::is_question`), AI
//!   imperatives without a matching command, `>= 4`-word phrases, `0` settled local hits, or
//!   explicit `⌘↵` (`SubmitMode::ForceAskAi`) route to Ask AI.
//! - **Rune-ready shortcut metadata:** [`ShortcutHint`] formats cleanly for macOS (`"C"`, `"V"`,
//!   `"E"`, `"⌘K"`, `"G 1"`) and non-macOS (`"Ctrl+K"`) for direct use with `.shortcut_hint(...)`,
//!   and never attaches single-thread keycaps to bulk actions.

use std::cmp::Ordering;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;

use inbox_api::{
    AiProviderId, BUCKET_EVERYTHING_ELSE, BUCKET_NEWSLETTERS, BUCKET_RECORDS, HOME_SCOPE,
    HomeSection, Key, SNOOZE_LABEL, SidebarBucket,
};
use inbox_core::views::{HOME_NEEDS_YOU, HOME_NEW_PEOPLE, HOME_UPDATES, HOME_WAITING_ON};

// ---------------------------------------------------------------------------------------------
// Stable Row Keys, Caps & Copy Constants
// ---------------------------------------------------------------------------------------------

/// Stable Rune-safe row key for the live Search trigger row (matches `unified_chat::KEY_SEARCH_ROW`).
pub const KEY_SEARCH_ROW: &str = "unified-row-search";
/// Stable Rune-safe row key for the Ask AI trigger row (matches `unified_chat::KEY_ASK_ROW`).
pub const KEY_ASK_ROW: &str = "unified-row-ask";
/// Stable Rune-safe row key for the "Show all results in list" footer row.
pub const KEY_SHOW_ALL_ROW: &str = "unified-row-show-all";
/// Stable Rune-safe row key for the explicit on-demand server search row.
pub const KEY_SEARCH_SERVER_ROW: &str = "unified-row-search-server";

/// Maximum commands returned in hybrid (search + commands + ask) mode.
pub const HYBRID_COMMAND_LIMIT: usize = 5;
/// Maximum commands returned in `>` command-only mode.
pub const COMMANDS_ONLY_LIMIT: usize = 12;
/// Maximum quick commands returned in the starter (empty query) state.
pub const STARTER_COMMAND_LIMIT: usize = 5;
/// Maximum recently executed command IDs retained for recency boosting.
pub const MAX_RECENT_COMMANDS: usize = 20;

/// Canonical palette placeholder copy (Wave 4C §10).
pub const PLACEHOLDER_TEXT: &str = "Search mail, run a command, or ask";

/// Latched command verb prefixes (compatible with `mail::commands` + Aplos verbs).
pub const VERB_LABEL: &str = "Label as ";
pub const VERB_MOVE: &str = "Move to ";
pub const VERB_REMIND: &str = "Remind me ";
pub const VERB_FOLLOW_UP: &str = "Remind me if no reply ";
pub const VERB_SEND_LATER: &str = "Send later ";
pub const VERB_GO_TO_DATE: &str = "Go to date ";
pub const VERB_TRIAGE_MOVE: &str = "Move to section or bucket ";
pub const VERB_SWITCH_AI_PROVIDER: &str = "Switch AI Provider ";

/// Builds a Rune-safe stable row key for a command ID (sanitizing `/` path separators).
pub fn command_row_key(id: &str) -> String {
    let mut sanitized = String::with_capacity(id.len());
    for ch in id.chars() {
        match ch {
            '/' | '\\' | ' ' => sanitized.push('_'),
            other => sanitized.push(other),
        }
    }
    format!("unified-cmd-{sanitized}")
}

/// Canonical Search row copy for a non-empty query.
pub fn search_row_label(query: &str) -> String {
    format!("Search mail for “{}”", query.trim())
}

/// Canonical Ask row copy for a non-empty query (Wave 4C §10: fixed `Ask “{q}”`).
pub fn ask_row_label(query: &str) -> String {
    format!("Ask “{}”", query.trim())
}

/// Canonical zero-local-hits hint copy (Wave 4C §10).
pub fn no_local_hits_hint(query: &str) -> String {
    crate::keys::here(&format!("No mail matches “{}”. ⌘↵ to ask instead.", query.trim()))
}

// ---------------------------------------------------------------------------------------------
// Structured Shortcut Hint Metadata (formatted for Rune `.shortcut_hint(...)`)
// ---------------------------------------------------------------------------------------------

/// Target keyboard legend platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortcutPlatform {
    Mac,
    Other,
}

impl ShortcutPlatform {
    /// Returns the compile-time host platform default (`Mac` on macOS, `Other` elsewhere).
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            ShortcutPlatform::Mac
        }
        #[cfg(not(target_os = "macos"))]
        {
            ShortcutPlatform::Other
        }
    }
}

/// One structured keyboard binding suitable for rendering as Rune keycaps or `.shortcut_hint(...)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortcutKind {
    /// Single key or modifier chord (`"C"`, `"V"`, `"E"`, `"⌘K"`, `"⇧⌘F"`, `"⌥⌘N"`, `"⌘↩"`).
    ///
    /// Special key names recognized by [`Self::format_for`] and [`Self::keycaps`]:
    /// `"Enter"`, `"Esc"`, `"Tab"`, `"Up"`, `"Down"`, `"Left"`, `"Right"`, `"Del"`, `"Backspace"`.
    Chord {
        primary: bool,
        shift: bool,
        alt: bool,
        key: &'static str,
    },
    /// Sequential two-key chord (`"G I"`, `"G 1"`, `"G R"`).
    Sequence {
        first: &'static str,
        second: &'static str,
    },
}

impl ShortcutKind {
    pub const fn plain(key: &'static str) -> Self {
        Self::Chord {
            primary: false,
            shift: false,
            alt: false,
            key,
        }
    }

    pub const fn shift(key: &'static str) -> Self {
        Self::Chord {
            primary: false,
            shift: true,
            alt: false,
            key,
        }
    }

    pub const fn cmd(key: &'static str) -> Self {
        Self::Chord {
            primary: true,
            shift: false,
            alt: false,
            key,
        }
    }

    pub const fn cmd_shift(key: &'static str) -> Self {
        Self::Chord {
            primary: true,
            shift: true,
            alt: false,
            key,
        }
    }

    pub const fn opt_cmd(key: &'static str) -> Self {
        Self::Chord {
            primary: true,
            shift: false,
            alt: true,
            key,
        }
    }

    pub const fn sequence(first: &'static str, second: &'static str) -> Self {
        Self::Sequence { first, second }
    }

    /// Individual keycap tokens for visual keycap rendering (`parts::keycap::chip`).
    pub fn keycaps(self, platform: ShortcutPlatform) -> Vec<String> {
        match self {
            ShortcutKind::Sequence { first, second } => {
                vec![
                    format_key_cap(first, platform).to_owned(),
                    format_key_cap(second, platform).to_owned(),
                ]
            }
            ShortcutKind::Chord {
                primary,
                shift,
                alt,
                key,
            } => {
                let mut caps = Vec::with_capacity(4);
                match platform {
                    ShortcutPlatform::Mac => {
                        if alt {
                            caps.push("⌥".to_owned());
                        }
                        if shift {
                            caps.push("⇧".to_owned());
                        }
                        if primary {
                            caps.push("⌘".to_owned());
                        }
                    }
                    ShortcutPlatform::Other => {
                        if primary {
                            caps.push("Ctrl".to_owned());
                        }
                        if shift {
                            caps.push("Shift".to_owned());
                        }
                        if alt {
                            caps.push("Alt".to_owned());
                        }
                    }
                }
                caps.push(format_key_cap(key, platform).to_owned());
                caps
            }
        }
    }

    /// Compact platform string formatted for Rune's `.shortcut_hint(...)`.
    ///
    /// Examples:
    /// - Mac: `"C"`, `"V"`, `"E"`, `"⌘K"`, `"⇧⌘F"`, `"⌥⌘N"`, `"⌘↩"`, `"G 1"`, `"G R"`
    /// - Other: `"C"`, `"V"`, `"E"`, `"Ctrl+K"`, `"Ctrl+Shift+F"`, `"Ctrl+Alt+N"`, `"Ctrl+Enter"`, `"G 1"`
    pub fn format_for(self, platform: ShortcutPlatform) -> String {
        let caps = self.keycaps(platform);
        match self {
            ShortcutKind::Sequence { .. } => caps.join(" "),
            ShortcutKind::Chord { .. } => match platform {
                ShortcutPlatform::Mac => caps.concat(),
                ShortcutPlatform::Other => caps.join("+"),
            },
        }
    }
}

fn format_key_cap(key: &'static str, platform: ShortcutPlatform) -> &'static str {
    match (key, platform) {
        ("Enter", ShortcutPlatform::Mac) => "↩",
        ("Enter", ShortcutPlatform::Other) => "Enter",
        ("Esc", _) => "Esc",
        ("Tab", ShortcutPlatform::Mac) => "⇥",
        ("Tab", ShortcutPlatform::Other) => "Tab",
        ("Up", _) => "↑",
        ("Down", _) => "↓",
        ("Left", _) => "←",
        ("Right", _) => "→",
        ("Del", ShortcutPlatform::Mac) => "⌦",
        ("Del", ShortcutPlatform::Other) => "Del",
        ("Backspace", ShortcutPlatform::Mac) => "⌫",
        ("Backspace", ShortcutPlatform::Other) => "Backspace",
        (other, _) => other,
    }
}

/// Structured shortcut metadata attached to a [`CommandDef`].
///
/// Designed to plug directly into Rune tooltips (`.help(label).shortcut_hint(hint.for_rune_hint())`)
/// without repeating shortcut text inside `.help(...)`, and into palette keycap strips via
/// [`Self::keycaps`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ShortcutHint {
    pub primary: ShortcutKind,
    pub alternate: Option<ShortcutKind>,
}

impl ShortcutHint {
    pub const fn plain(key: &'static str) -> Self {
        Self {
            primary: ShortcutKind::plain(key),
            alternate: None,
        }
    }

    pub const fn shift(key: &'static str) -> Self {
        Self {
            primary: ShortcutKind::shift(key),
            alternate: None,
        }
    }

    pub const fn cmd(key: &'static str) -> Self {
        Self {
            primary: ShortcutKind::cmd(key),
            alternate: None,
        }
    }

    pub const fn cmd_shift(key: &'static str) -> Self {
        Self {
            primary: ShortcutKind::cmd_shift(key),
            alternate: None,
        }
    }

    pub const fn opt_cmd(key: &'static str) -> Self {
        Self {
            primary: ShortcutKind::opt_cmd(key),
            alternate: None,
        }
    }

    pub const fn sequence(first: &'static str, second: &'static str) -> Self {
        Self {
            primary: ShortcutKind::sequence(first, second),
            alternate: None,
        }
    }

    pub const fn with_alternate(mut self, alternate: ShortcutKind) -> Self {
        self.alternate = Some(alternate);
        self
    }

    /// Formats the primary binding for Rune's `.shortcut_hint(...)` on the current host platform.
    pub fn for_rune_hint(self) -> String {
        self.primary.format_for(ShortcutPlatform::current())
    }

    /// Formats the primary binding for macOS (`"C"`, `"V"`, `"E"`, `"⌘K"`, `"G 1"`).
    pub fn for_mac_hint(self) -> String {
        self.primary.format_for(ShortcutPlatform::Mac)
    }

    /// Formats the primary binding for an explicit platform.
    pub fn format_for(self, platform: ShortcutPlatform) -> String {
        self.primary.format_for(platform)
    }

    /// Formats the alternate binding (if present) for an explicit platform.
    pub fn alternate_for(self, platform: ShortcutPlatform) -> Option<String> {
        self.alternate.map(|alt| alt.format_for(platform))
    }

    /// Returns keycap chips for the primary binding on an explicit platform.
    pub fn keycaps(self, platform: ShortcutPlatform) -> Vec<String> {
        self.primary.keycaps(platform)
    }

    /// True if the primary binding is a two-key sequence (`G <key>`).
    pub const fn is_sequence(self) -> bool {
        matches!(self.primary, ShortcutKind::Sequence { .. })
    }
}

// ---------------------------------------------------------------------------------------------
// Command Taxonomy, Actions, Confirmations & Context
// ---------------------------------------------------------------------------------------------

/// Logical group shown in the command palette and shortcuts sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CommandGroup {
    Conversation,
    GoTo,
    Ai,
    Navigation,
    Appearance,
    Settings,
}

impl CommandGroup {
    pub const fn name(self) -> &'static str {
        match self {
            CommandGroup::Conversation => "Conversation",
            CommandGroup::GoTo => "Go to",
            CommandGroup::Ai => "AI",
            CommandGroup::Navigation => "Navigation",
            CommandGroup::Appearance => "Appearance",
            CommandGroup::Settings => "Settings",
        }
    }

    pub const fn sort_order(self) -> u8 {
        match self {
            CommandGroup::Conversation => 0,
            CommandGroup::GoTo => 1,
            CommandGroup::Ai => 2,
            CommandGroup::Navigation => 3,
            CommandGroup::Appearance => 4,
            CommandGroup::Settings => 5,
        }
    }
}

/// Navigation target invoked by [`CommandAction::GoTo`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NavigationTarget {
    Home,
    HomeSection(HomeSection),
    Bucket(SidebarBucket),
    Later,
    AllMail,
    Done,
    Drafts,
    Sent,
    Starred,
    Spam,
    Trash,
    Labels,
    CheckMyWork,
    Files,
    Snippets,
    DateJump,
    CustomLabel(String),
}

impl NavigationTarget {
    /// Frozen Wave A projection scope string where applicable (`@home`, `@bucket:*`, etc.).
    pub fn scope_str(&self) -> Option<&'static str> {
        match self {
            NavigationTarget::Home | NavigationTarget::HomeSection(_) => Some(HOME_SCOPE),
            NavigationTarget::Bucket(SidebarBucket::Home) => Some(HOME_SCOPE),
            NavigationTarget::Bucket(SidebarBucket::ReceiptsRecords) => Some(BUCKET_RECORDS),
            NavigationTarget::Bucket(SidebarBucket::Newsletters) => Some(BUCKET_NEWSLETTERS),
            NavigationTarget::Bucket(SidebarBucket::EverythingElse) => Some(BUCKET_EVERYTHING_ELSE),
            NavigationTarget::Later => Some(SNOOZE_LABEL),
            _ => None,
        }
    }

    /// Frozen Wave A Home section slug where applicable (`needs_you`, `updates`, `new_people`, `waiting_on`).
    pub fn home_section_slug(&self) -> Option<&'static str> {
        match self {
            NavigationTarget::HomeSection(HomeSection::NeedsYou) => Some(HOME_NEEDS_YOU),
            NavigationTarget::HomeSection(HomeSection::Updates) => Some(HOME_UPDATES),
            NavigationTarget::HomeSection(HomeSection::NewPeople) => Some(HOME_NEW_PEOPLE),
            NavigationTarget::HomeSection(HomeSection::WaitingOn) => Some(HOME_WAITING_ON),
            _ => None,
        }
    }
}

/// Settings panel section opened by [`CommandAction::OpenSettings`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsDestination {
    Root,
    Ai,
    Accounts,
    Appearance,
    Inbox,
    Rules,
    Snippets,
    Keyboard,
    General,
    Privacy,
    Advanced,
}

/// Appearance theme choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeChoice {
    Toggle,
    Light,
    Dark,
    System,
}

/// Semantic command action dispatched by Wave C (`mail::Event` / `AiReq`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CommandAction {
    // Compose & conversation replies
    NewEmail,
    OpenConversation,
    Reply,
    ReplyAll,
    Forward,
    DraftReplyWithAi,
    Send,
    SendAndArchive,
    SendLater,
    DiscardDraft,

    // Navigation & filters
    GoTo(NavigationTarget),
    FilterUnread,
    FilterStarred,
    CleanUpInbox,
    GlobalSearch,
    OpenCommandPalette,

    // Thread triage & actions
    Archive,
    MoveToInbox,
    Snooze,
    FollowUp,
    MoveToTriageTarget,
    MoveThreadToSection(HomeSection),
    MoveThreadToBucket(SidebarBucket),
    WhyIsThisHere,
    ToggleRead,
    ToggleStar,
    TogglePin,
    ToggleWatch,
    LabelAs(Option<String>),
    MoveToFolder(Option<String>),
    RemoveLabel(String),
    ToggleMute,
    ReportSpam,
    NotSpam,
    Delete,
    Unsubscribe,
    ToggleBlockSender,
    MarkAllRead,
    Undo,
    Redo,

    // Reader controls
    ToggleSummaryFull,
    FindInConversation,
    OpenAttachments,
    MessageDetails,
    ToggleQuotedText,
    CopySenderAddress,
    PrintConversation,

    // AI actions
    AskAiAboutCurrentThread,
    OpenAiChat,
    NewAiChat,
    StopAiStream,
    RetriageInbox,
    RetriageCurrentThread,
    OpenAiSettings,
    SwitchAiProviderMenu,
    SwitchAiProvider(AiProviderId),

    // App, layout, appearance & settings
    CheckForNewMail,
    ToggleNavSidebar,
    SetTheme(ThemeChoice),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    OpenSettings(SettingsDestination),
    KeyboardShortcuts,
    AddAccount,
    NewRule,
}

/// Inline confirmation requirement for destructive or implicit-bulk actions (Wave 4C P0-5).
///
/// Inside an inline confirmation panel: `Enter` and `Esc` cancel by default; `⇧Enter` (or explicit
/// Confirm click) executes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CommandConfirm {
    #[default]
    None,
    Inline {
        question: String,
        consequence: String,
    },
}

impl CommandConfirm {
    pub const fn requires_confirm(&self) -> bool {
        matches!(self, CommandConfirm::Inline { .. })
    }
}

/// Pure snapshot of app context used to gate command availability, dynamic labels, and thread
/// context boosting. Constructed from `&Mail` / `&App` by Wave C.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandContext {
    /// Conversation open in the reader (`Some` only when reading a thread).
    pub open_thread: Option<Key>,
    /// Conversation under the list cursor (or open thread).
    pub cursor_thread: Option<Key>,
    /// Number of explicitly selected conversations (`0` or `1` = single target; `> 1` = multi-select).
    pub picked_count: usize,
    /// True when the reader surface is active on `open_thread`.
    pub in_reader: bool,
    /// True when any composer (inline reply or standalone draft) is open.
    pub composing: bool,
    /// True when composing a standalone new message (covers the list behind it).
    pub composing_new: bool,
    /// True when browsing attachments full-screen.
    pub browsing_files: bool,
    /// True when the search Finder view is open.
    pub in_finder: bool,
    pub in_trash: bool,
    pub in_spam: bool,
    pub in_drafts_list: bool,
    pub in_settings: bool,
    /// Active custom label name if viewing a label scope (enables `Remove label <name>`).
    pub in_custom_label: Option<String>,
    /// True for folder-based IMAP/Microsoft accounts (shows `Move to…`, hides `Label as…`).
    pub uses_folders: bool,

    // Account capabilities & rights
    pub can_compose_any: bool,
    pub can_send: bool,
    pub can_archive: bool,
    pub can_unarchive: bool,
    pub can_trash: bool,
    pub can_star: bool,
    pub can_read: bool,
    pub can_label: bool,
    pub can_move: bool,
    pub can_remind: bool,
    pub can_follow_up: bool,
    pub can_quiet: bool,

    // Open-thread facts
    pub has_summary: bool,
    pub showing_summary: bool,
    pub has_attachments: bool,
    pub has_unsubscribe: bool,
    pub block_sender_label: Option<String>,
    pub sender_blocked: bool,
    pub thread_unread: bool,
    pub thread_starred: bool,
    pub thread_pinned: bool,
    pub thread_watched: bool,
    pub thread_muted: bool,

    // Scope, undo & AI state
    pub has_unread_in_scope: bool,
    pub unread_in_scope: usize,
    pub can_undo: bool,
    pub can_redo: bool,
    pub ai_sorting_enabled: bool,
    pub ai_streaming: bool,
    pub active_ai_provider: AiProviderId,
    pub is_demo: bool,
    pub has_accounts: bool,
    pub sidebar_visible: bool,
    /// Active latched verb mode (e.g. `VERB_REMIND`, `VERB_LABEL`, `VERB_SWITCH_AI_PROVIDER`).
    pub active_verb: Option<String>,
    /// Custom user labels/folders available for dynamic `Go to` / `Label as` / `Move to` entries.
    pub available_labels: Vec<String>,
}

impl Default for CommandContext {
    fn default() -> Self {
        Self {
            open_thread: None,
            cursor_thread: None,
            picked_count: 0,
            in_reader: false,
            composing: false,
            composing_new: false,
            browsing_files: false,
            in_finder: false,
            in_trash: false,
            in_spam: false,
            in_drafts_list: false,
            in_settings: false,
            in_custom_label: None,
            uses_folders: false,
            can_compose_any: true,
            can_send: true,
            can_archive: true,
            can_unarchive: false,
            can_trash: true,
            can_star: true,
            can_read: true,
            can_label: true,
            can_move: true,
            can_remind: true,
            can_follow_up: true,
            can_quiet: true,
            has_summary: false,
            showing_summary: false,
            has_attachments: false,
            has_unsubscribe: false,
            block_sender_label: None,
            sender_blocked: false,
            thread_unread: false,
            thread_starred: false,
            thread_pinned: false,
            thread_watched: false,
            thread_muted: false,
            has_unread_in_scope: false,
            unread_in_scope: 0,
            can_undo: false,
            can_redo: false,
            ai_sorting_enabled: true,
            ai_streaming: false,
            active_ai_provider: AiProviderId::Gemini,
            is_demo: false,
            has_accounts: true,
            sidebar_visible: true,
            active_verb: None,
            available_labels: Vec::new(),
        }
    }
}

impl CommandContext {
    /// Convenience constructor for a list view with a focused cursor thread (reader closed).
    pub fn with_cursor_thread(key: Key) -> Self {
        Self {
            cursor_thread: Some(key),
            ..Self::default()
        }
    }

    /// Convenience constructor for a reader view with an open thread.
    pub fn with_open_thread(key: Key) -> Self {
        Self {
            open_thread: Some(key.clone()),
            cursor_thread: Some(key),
            in_reader: true,
            has_summary: true,
            ..Self::default()
        }
    }

    /// True when an open conversation is actively being read (gates reader-only & current-thread actions).
    pub fn has_open_thread(&self) -> bool {
        self.in_reader
            && self.open_thread.is_some()
            && !self.composing_new
            && !self.browsing_files
    }

    /// True when at least one conversation target (open or list cursor) is actionable.
    pub fn has_target_thread(&self) -> bool {
        (self.open_thread.is_some() || self.cursor_thread.is_some())
            && !self.composing_new
            && !self.browsing_files
            && !self.in_drafts_list
    }

    /// True when a single conversation target is actionable (not multi-select).
    pub fn has_single_thread(&self) -> bool {
        self.has_target_thread() && self.picked_count <= 1
    }

    /// True when multiple conversations are picked.
    pub fn is_multi_select(&self) -> bool {
        self.picked_count > 1
    }

    /// Active thread key (preferring the open reader thread over the list cursor).
    pub fn active_thread_key(&self) -> Option<&Key> {
        self.open_thread.as_ref().or(self.cursor_thread.as_ref())
    }
}

/// One registered command in the Aplos `Cmd+K` catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandDef {
    /// Stable canonical identifier (e.g. `"compose.new"`, `"go.records"`, `"conv.archive"`).
    pub id: String,
    pub group: CommandGroup,
    /// Human-readable display label (never embeds shortcut keycaps inside the label).
    pub label: String,
    /// Optional concise subtitle or dynamic detail (e.g. current AI provider, unread count).
    pub detail: Option<String>,
    pub action: CommandAction,
    /// Canonical alternate names that qualify as strong (`Exact` / `WordBoundary`) matches.
    pub primary_aliases: Vec<&'static str>,
    /// Broad searchable keywords that appear at weak (`Subsequence`) tier and NEVER steal `Enter`
    /// from Search (e.g. `"file"`, `"folder"`, `"tag"`, `"invoice"`).
    pub weak_keywords: Vec<&'static str>,
    /// Exact real keyboard shortcut for `.shortcut_hint(...)`, or `None` if unbound/bulk.
    pub shortcut: Option<ShortcutHint>,
    /// If set, activating this command latches a sub-picker verb prefix (`"Remind me "`, etc.).
    pub verb_prefix: Option<&'static str>,
    /// Safety guard: this parameterized mutation command is ONLY matchable when in `>` mode, when
    /// `active_verb` matches, or when the typed query begins with one of these prefixes (e.g.
    /// `"move"`, `"label"`, `"switch"`). Prevents `"Projects"` from mutating mail or `"openai"`
    /// from switching AI provider.
    pub requires_query_prefixes: Vec<&'static str>,
    /// Verb prefix that owns this sub-choice when latched.
    pub belongs_to_verb: Option<&'static str>,
    /// True if this command operates on the open/selected thread (receives context boost).
    pub thread_scoped: bool,
    /// True if eligible for the starter empty-state Quick Commands list.
    pub starter_eligible: bool,
    /// Optional checked state for radio choices (AI providers, theme choices).
    pub checked: Option<bool>,
    /// Destructive / implicit-bulk inline confirmation metadata.
    pub confirm: CommandConfirm,
}

impl CommandDef {
    /// Formats the command's shortcut for Rune's `.shortcut_hint(...)`, if bound.
    pub fn shortcut_hint_for(&self, platform: ShortcutPlatform) -> Option<String> {
        self.shortcut.map(|s| s.format_for(platform))
    }

    /// Formats the command's shortcut for Rune's `.shortcut_hint(...)` on the current platform.
    pub fn rune_shortcut_hint(&self) -> Option<String> {
        self.shortcut.map(ShortcutHint::for_rune_hint)
    }

    /// Stable Rune-safe row key derived from `self.id`.
    pub fn row_key(&self) -> String {
        command_row_key(&self.id)
    }
}

// ---------------------------------------------------------------------------------------------
// Catalog Construction (Contextual Availability)
// ---------------------------------------------------------------------------------------------

/// Builds the complete contextually-valid Aplos command catalog for `ctx`.
///
/// Commands whose preconditions are not satisfied (e.g., reader-only actions when no thread is
/// open, or mutating actions on read-only accounts) are omitted rather than shown with invalid
/// keycaps.
pub fn build_catalog(ctx: &CommandContext) -> Vec<CommandDef> {
    let mut out = Vec::with_capacity(64);
    let mut push = |def: CommandDef| out.push(def);

    // -------------------------------------------------------------------------
    // 1. Compose & Conversation Actions
    // -------------------------------------------------------------------------
    if ctx.can_compose_any && !ctx.composing_new {
        push(CommandDef {
            id: "compose.new".into(),
            group: CommandGroup::Conversation,
            label: "New Email".into(),
            detail: None,
            action: CommandAction::NewEmail,
            primary_aliases: vec!["new message", "compose", "write email"],
            weak_keywords: vec!["draft", "mail", "send"],
            shortcut: Some(ShortcutHint::plain("C").with_alternate(ShortcutKind::cmd("N"))),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: true,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    if ctx.composing {
        push(CommandDef {
            id: "compose.send".into(),
            group: CommandGroup::Conversation,
            label: "Send".into(),
            detail: None,
            action: CommandAction::Send,
            primary_aliases: vec!["send email", "deliver"],
            weak_keywords: vec!["mail"],
            shortcut: Some(ShortcutHint::cmd("Enter")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: true,
            checked: None,
            confirm: CommandConfirm::None,
        });
        push(CommandDef {
            id: "compose.send_archive".into(),
            group: CommandGroup::Conversation,
            label: "Send and mark done".into(),
            detail: None,
            action: CommandAction::SendAndArchive,
            primary_aliases: vec!["send and archive", "send and done"],
            weak_keywords: vec!["deliver"],
            shortcut: Some(ShortcutHint::cmd_shift("Enter")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
        push(CommandDef {
            id: "compose.send_later".into(),
            group: CommandGroup::Conversation,
            label: "Send later…".into(),
            detail: None,
            action: CommandAction::SendLater,
            primary_aliases: vec!["schedule send"],
            weak_keywords: vec!["delay", "timer"],
            shortcut: Some(ShortcutHint::opt_cmd("Enter")),
            verb_prefix: Some(VERB_SEND_LATER),
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
        push(CommandDef {
            id: "compose.discard".into(),
            group: CommandGroup::Conversation,
            label: "Discard draft".into(),
            detail: None,
            action: CommandAction::DiscardDraft,
            primary_aliases: vec!["delete draft", "cancel draft"],
            weak_keywords: vec!["throw away", "remove"],
            shortcut: None,
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::Inline {
                question: "Discard this draft?".into(),
                consequence: "Your unsent message will be permanently deleted.".into(),
            },
        });
    }

    // Thread-targeted conversation actions (only when a thread is open or selected in list)
    if ctx.has_target_thread() {
        let count = ctx.picked_count.max(1);

        if !ctx.in_reader && ctx.has_single_thread() {
            push(CommandDef {
                id: "conv.open".into(),
                group: CommandGroup::Conversation,
                label: "Open conversation".into(),
                detail: None,
                action: CommandAction::OpenConversation,
                primary_aliases: vec!["open thread"],
                weak_keywords: vec!["read", "view"],
                shortcut: Some(ShortcutHint::plain("Enter").with_alternate(ShortcutKind::plain("O"))),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.has_single_thread() && ctx.can_send && !ctx.composing {
            push(CommandDef {
                id: "conv.reply".into(),
                group: CommandGroup::Conversation,
                label: "Reply".into(),
                detail: None,
                action: CommandAction::Reply,
                primary_aliases: vec!["respond"],
                weak_keywords: vec!["answer"],
                shortcut: Some(ShortcutHint::plain("R")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: true,
                checked: None,
                confirm: CommandConfirm::None,
            });
            push(CommandDef {
                id: "conv.reply_all".into(),
                group: CommandGroup::Conversation,
                label: "Reply all".into(),
                detail: None,
                action: CommandAction::ReplyAll,
                primary_aliases: vec!["respond all"],
                weak_keywords: vec!["everyone", "answer"],
                shortcut: Some(ShortcutHint::plain("A")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
            push(CommandDef {
                id: "conv.forward".into(),
                group: CommandGroup::Conversation,
                label: "Forward".into(),
                detail: None,
                action: CommandAction::Forward,
                primary_aliases: vec!["fwd"],
                weak_keywords: vec!["share", "pass on"],
                shortcut: Some(ShortcutHint::plain("F")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.can_archive && !ctx.in_trash && !ctx.in_spam {
            push(CommandDef {
                id: "conv.archive".into(),
                group: CommandGroup::Conversation,
                label: "Mark done".into(),
                detail: None,
                action: CommandAction::Archive,
                primary_aliases: vec!["archive", "done"],
                weak_keywords: vec!["finish", "complete", "clear"],
                shortcut: Some(ShortcutHint::plain("E")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: true,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.can_unarchive && !ctx.in_spam {
            push(CommandDef {
                id: "conv.unarchive".into(),
                group: CommandGroup::Conversation,
                label: "Move to Inbox".into(),
                detail: None,
                action: CommandAction::MoveToInbox,
                primary_aliases: vec!["unarchive", "not done"],
                weak_keywords: vec!["restore", "return"],
                shortcut: Some(ShortcutHint::shift("E")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.can_remind && !ctx.in_trash && !ctx.in_spam {
            push(CommandDef {
                id: "conv.snooze".into(),
                group: CommandGroup::Conversation,
                label: "Remind me".into(),
                detail: None,
                action: CommandAction::Snooze,
                primary_aliases: vec!["snooze", "defer"],
                weak_keywords: vec!["later", "postpone", "reminder"],
                shortcut: Some(ShortcutHint::plain("H")),
                verb_prefix: Some(VERB_REMIND),
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: true,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.has_single_thread() && ctx.can_follow_up && !ctx.in_trash && !ctx.in_spam {
            push(CommandDef {
                id: "conv.followup".into(),
                group: CommandGroup::Conversation,
                label: "Remind me if no reply…".into(),
                detail: None,
                action: CommandAction::FollowUp,
                primary_aliases: vec!["follow up", "nudge"],
                weak_keywords: vec!["waiting", "unanswered"],
                shortcut: None,
                verb_prefix: Some(VERB_FOLLOW_UP),
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if !ctx.in_trash && !ctx.in_spam {
            push(CommandDef {
                id: "conv.triage_move".into(),
                group: CommandGroup::Conversation,
                label: "Move to section or bucket…".into(),
                detail: None,
                action: CommandAction::MoveToTriageTarget,
                primary_aliases: vec!["recategorize", "change bucket", "triage move"],
                weak_keywords: vec!["section", "bucket", "sort", "category"],
                shortcut: Some(ShortcutHint::plain("T")),
                verb_prefix: Some(VERB_TRIAGE_MOVE),
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });

            // Parameterized section/bucket move sub-choices (protected by verb/prefix guard)
            for section in HomeSection::ALL {
                push(CommandDef {
                    id: format!("conv.triage_move.section.{}", section.slug()),
                    group: CommandGroup::Conversation,
                    label: format!("Move to {}", section.label()),
                    detail: Some("Home section".into()),
                    action: CommandAction::MoveThreadToSection(section),
                    primary_aliases: Vec::new(),
                    weak_keywords: vec!["triage", "section"],
                    shortcut: None,
                    verb_prefix: None,
                    requires_query_prefixes: vec!["move", "triage"],
                    belongs_to_verb: Some(VERB_TRIAGE_MOVE),
                    thread_scoped: true,
                    starter_eligible: false,
                    checked: None,
                    confirm: CommandConfirm::None,
                });
            }
            for bucket in SidebarBucket::BUCKETS {
                push(CommandDef {
                    id: format!("conv.triage_move.bucket.{}", bucket.slug()),
                    group: CommandGroup::Conversation,
                    label: format!("Move to {}", bucket.label()),
                    detail: Some("Bucket".into()),
                    action: CommandAction::MoveThreadToBucket(bucket),
                    primary_aliases: Vec::new(),
                    weak_keywords: vec!["triage", "bucket"],
                    shortcut: None,
                    verb_prefix: None,
                    requires_query_prefixes: vec!["move", "triage"],
                    belongs_to_verb: Some(VERB_TRIAGE_MOVE),
                    thread_scoped: true,
                    starter_eligible: false,
                    checked: None,
                    confirm: CommandConfirm::None,
                });
            }
        }

        if ctx.has_single_thread() {
            push(CommandDef {
                id: "conv.triage_why".into(),
                group: CommandGroup::Conversation,
                label: "Why is this here".into(),
                detail: Some("What put it in this place".into()),
                action: CommandAction::WhyIsThisHere,
                primary_aliases: vec!["triage rationale", "explain triage"],
                weak_keywords: vec!["why", "sorting", "reason"],
                shortcut: Some(ShortcutHint::shift("T")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.can_read {
            let label = if ctx.thread_unread {
                "Mark as read"
            } else {
                "Mark as unread"
            };
            push(CommandDef {
                id: "conv.toggle_read".into(),
                group: CommandGroup::Conversation,
                label: label.into(),
                detail: None,
                action: CommandAction::ToggleRead,
                primary_aliases: vec!["toggle read", "mark unread", "mark read"],
                weak_keywords: vec!["seen", "unseen"],
                shortcut: Some(ShortcutHint::plain("U")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.can_star {
            push(CommandDef {
                id: "conv.toggle_star".into(),
                group: CommandGroup::Conversation,
                label: if ctx.thread_starred { "Unstar" } else { "Star" }.into(),
                detail: None,
                action: CommandAction::ToggleStar,
                primary_aliases: vec!["star", "unstar", "flag"],
                weak_keywords: vec!["favorite", "favourite", "important"],
                shortcut: Some(ShortcutHint::plain("S")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        push(CommandDef {
            id: "conv.toggle_pin".into(),
            group: CommandGroup::Conversation,
            label: if ctx.thread_pinned { "Unpin" } else { "Pin" }.into(),
            detail: None,
            action: CommandAction::TogglePin,
            primary_aliases: vec!["pin", "unpin"],
            weak_keywords: vec!["stick", "top"],
            shortcut: Some(ShortcutHint::plain("P")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });

        if ctx.has_single_thread() {
            push(CommandDef {
                id: "conv.toggle_watch".into(),
                group: CommandGroup::Conversation,
                label: if ctx.thread_watched {
                    "Stop watching"
                } else {
                    "Watch this conversation"
                }
                .into(),
                detail: None,
                action: CommandAction::ToggleWatch,
                primary_aliases: vec!["watch", "unwatch"],
                weak_keywords: vec!["follow", "notify"],
                shortcut: Some(ShortcutHint::plain("W")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.can_label && !ctx.uses_folders {
            push(CommandDef {
                id: "conv.label".into(),
                group: CommandGroup::Conversation,
                label: "Label as…".into(),
                detail: None,
                action: CommandAction::LabelAs(None),
                primary_aliases: vec!["apply label", "categorize"],
                weak_keywords: vec!["tag", "tags", "categorise"],
                shortcut: Some(ShortcutHint::plain("L")),
                verb_prefix: Some(VERB_LABEL),
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });

            for label_name in &ctx.available_labels {
                push(CommandDef {
                    id: format!("conv.label.{}", slugify(label_name)),
                    group: CommandGroup::Conversation,
                    label: format!("Label as {label_name}"),
                    detail: None,
                    action: CommandAction::LabelAs(Some(label_name.clone())),
                    primary_aliases: Vec::new(),
                    weak_keywords: vec!["tag"],
                    shortcut: None,
                    verb_prefix: None,
                    requires_query_prefixes: vec!["label"],
                    belongs_to_verb: Some(VERB_LABEL),
                    thread_scoped: true,
                    starter_eligible: false,
                    checked: None,
                    confirm: CommandConfirm::None,
                });
            }
        }

        if ctx.can_move || (ctx.uses_folders && ctx.can_label) {
            // `V` belongs to Toggle Summary / Full in ThreadReader, so Move to… only carries `V` in ThreadList.
            let move_shortcut = if !ctx.in_reader {
                Some(ShortcutHint::plain("V"))
            } else if ctx.uses_folders {
                Some(ShortcutHint::plain("L"))
            } else {
                None
            };
            push(CommandDef {
                id: "conv.move".into(),
                group: CommandGroup::Conversation,
                label: "Move to…".into(),
                detail: None,
                action: CommandAction::MoveToFolder(None),
                primary_aliases: vec!["move to folder"],
                weak_keywords: vec!["folder", "file", "filing"],
                shortcut: move_shortcut,
                verb_prefix: Some(VERB_MOVE),
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });

            for label_name in &ctx.available_labels {
                push(CommandDef {
                    id: format!("conv.move.{}", slugify(label_name)),
                    group: CommandGroup::Conversation,
                    label: format!("Move to {label_name}"),
                    detail: None,
                    action: CommandAction::MoveToFolder(Some(label_name.clone())),
                    primary_aliases: Vec::new(),
                    weak_keywords: vec!["folder", "file"],
                    shortcut: None,
                    verb_prefix: None,
                    requires_query_prefixes: vec!["move"],
                    belongs_to_verb: Some(VERB_MOVE),
                    thread_scoped: true,
                    starter_eligible: false,
                    checked: None,
                    confirm: CommandConfirm::None,
                });
            }
        }

        if ctx.can_label
            && let Some(ref custom_label) = ctx.in_custom_label
        {
            push(CommandDef {
                id: "conv.remove_label".into(),
                group: CommandGroup::Conversation,
                label: format!("Remove label {custom_label}"),
                detail: None,
                action: CommandAction::RemoveLabel(custom_label.clone()),
                primary_aliases: vec!["unlabel", "remove label"],
                weak_keywords: vec!["untag"],
                shortcut: Some(ShortcutHint::plain("Y")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.has_single_thread() && ctx.can_quiet {
            push(CommandDef {
                id: "conv.mute".into(),
                group: CommandGroup::Conversation,
                label: if ctx.thread_muted { "Unmute" } else { "Mute" }.into(),
                detail: None,
                action: CommandAction::ToggleMute,
                primary_aliases: vec!["mute", "unmute", "mute conversation"],
                weak_keywords: vec!["silence", "ignore"],
                shortcut: Some(ShortcutHint::shift("M")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.in_spam {
            push(CommandDef {
                id: "conv.not_spam".into(),
                group: CommandGroup::Conversation,
                label: "Not spam".into(),
                detail: None,
                action: CommandAction::NotSpam,
                primary_aliases: vec!["unmark spam"],
                weak_keywords: vec!["junk", "inbox"],
                shortcut: Some(ShortcutHint::plain("!")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        } else {
            let spam_q = if count > 1 {
                format!("Report {count} conversations as spam?")
            } else {
                "Report this conversation as spam?".into()
            };
            push(CommandDef {
                id: "conv.spam".into(),
                group: CommandGroup::Conversation,
                label: "Report spam".into(),
                detail: None,
                action: CommandAction::ReportSpam,
                primary_aliases: vec!["spam", "mark spam"],
                weak_keywords: vec!["junk", "phishing"],
                shortcut: Some(ShortcutHint::plain("!")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::Inline {
                    question: spam_q,
                    consequence: "Moves the message to Spam and reports the sender.".into(),
                },
            });
        }

        if ctx.can_trash && !ctx.in_trash {
            let del_q = if count > 1 {
                format!("Delete {count} conversations?")
            } else {
                "Delete this conversation?".into()
            };
            push(CommandDef {
                id: "conv.delete".into(),
                group: CommandGroup::Conversation,
                label: "Delete".into(),
                detail: None,
                action: CommandAction::Delete,
                primary_aliases: vec!["delete thread", "trash"],
                weak_keywords: vec!["bin", "remove"],
                shortcut: Some(ShortcutHint::plain("#")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::Inline {
                    question: del_q,
                    consequence: "Moves the conversation to Trash.".into(),
                },
            });
        }

        if ctx.has_single_thread()
            && let Some(ref sender) = ctx.block_sender_label
        {
            let (label, confirm) = if ctx.sender_blocked {
                (format!("Unblock {sender}"), CommandConfirm::None)
            } else {
                (
                    format!("Block {sender}"),
                    CommandConfirm::Inline {
                        question: format!("Block {sender}?"),
                        consequence: "Future mail from this sender will be routed to Spam.".into(),
                    },
                )
            };
            push(CommandDef {
                id: "conv.block".into(),
                group: CommandGroup::Conversation,
                label,
                detail: None,
                action: CommandAction::ToggleBlockSender,
                primary_aliases: vec!["block sender", "unblock sender"],
                weak_keywords: vec!["spam", "sender"],
                shortcut: None,
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm,
            });
        }
    }

    // -------------------------------------------------------------------------
    // 2. Open-Thread Reader-Only Actions (strictly gated on `has_open_thread()`)
    // -------------------------------------------------------------------------
    if ctx.has_open_thread() {
        if ctx.has_summary {
            push(CommandDef {
                id: "conv.toggle_summary".into(),
                group: CommandGroup::Conversation,
                label: "Toggle Summary / Full".into(),
                detail: Some(
                    if ctx.showing_summary {
                        "Switch to full email"
                    } else {
                        "Switch to AI summary"
                    }
                    .into(),
                ),
                action: CommandAction::ToggleSummaryFull,
                primary_aliases: vec![
                    "show summary",
                    "see full email",
                    "summary view",
                    "full email",
                ],
                weak_keywords: vec!["brief", "expand", "original", "tldr"],
                shortcut: Some(ShortcutHint::plain("V").with_alternate(ShortcutKind::shift("O"))),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: true,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        if ctx.has_unsubscribe {
            push(CommandDef {
                id: "conv.unsubscribe".into(),
                group: CommandGroup::Conversation,
                label: "Unsubscribe".into(),
                detail: None,
                action: CommandAction::Unsubscribe,
                primary_aliases: vec!["unsub", "unsubscribe sender"],
                weak_keywords: vec!["mailing list", "newsletter", "stop emails"],
                shortcut: Some(ShortcutHint::cmd("U")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::Inline {
                    question: "Unsubscribe from this mailing list?".into(),
                    consequence: "Sends a one-click unsubscribe request after a 6-second undo hold."
                        .into(),
                },
            });
        }

        push(CommandDef {
            id: "conv.find_in_thread".into(),
            group: CommandGroup::Conversation,
            label: "Find in conversation".into(),
            detail: None,
            action: CommandAction::FindInConversation,
            primary_aliases: vec!["find in thread"],
            weak_keywords: vec!["search", "text"],
            shortcut: Some(ShortcutHint::cmd("F")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });

        if ctx.has_attachments {
            push(CommandDef {
                id: "conv.open_files".into(),
                group: CommandGroup::Conversation,
                label: "Open attachments".into(),
                detail: None,
                action: CommandAction::OpenAttachments,
                primary_aliases: vec!["view attachments"],
                weak_keywords: vec!["files", "download", "pdf"],
                shortcut: Some(ShortcutHint::cmd("O")),
                verb_prefix: None,
                requires_query_prefixes: Vec::new(),
                belongs_to_verb: None,
                thread_scoped: true,
                starter_eligible: false,
                checked: None,
                confirm: CommandConfirm::None,
            });
        }

        push(CommandDef {
            id: "conv.details".into(),
            group: CommandGroup::Conversation,
            label: "Message details".into(),
            detail: None,
            action: CommandAction::MessageDetails,
            primary_aliases: vec!["show headers"],
            weak_keywords: vec!["headers", "info", "raw"],
            shortcut: Some(ShortcutHint::plain("I")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });

        push(CommandDef {
            id: "conv.quoted".into(),
            group: CommandGroup::Conversation,
            label: "Toggle quoted text".into(),
            detail: None,
            action: CommandAction::ToggleQuotedText,
            primary_aliases: vec!["show quoted text", "hide quoted text"],
            weak_keywords: vec!["quote", "trimmed"],
            shortcut: Some(ShortcutHint::plain("Q")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });

        push(CommandDef {
            id: "conv.copy_sender".into(),
            group: CommandGroup::Conversation,
            label: "Copy sender address".into(),
            detail: None,
            action: CommandAction::CopySenderAddress,
            primary_aliases: vec!["copy email"],
            weak_keywords: vec!["address", "sender"],
            shortcut: Some(ShortcutHint::shift("C")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });

        push(CommandDef {
            id: "conv.print".into(),
            group: CommandGroup::Conversation,
            label: "Print conversation…".into(),
            detail: None,
            action: CommandAction::PrintConversation,
            primary_aliases: vec!["print"],
            weak_keywords: vec!["pdf", "paper"],
            shortcut: Some(ShortcutHint::cmd("P")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    // Undo / Redo & Bulk Mark all read
    if ctx.can_undo {
        push(CommandDef {
            id: "conv.undo".into(),
            group: CommandGroup::Conversation,
            label: "Undo".into(),
            detail: None,
            action: CommandAction::Undo,
            primary_aliases: vec!["revert"],
            weak_keywords: Vec::new(),
            shortcut: Some(ShortcutHint::plain("Z").with_alternate(ShortcutKind::cmd("Z"))),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }
    if ctx.can_redo {
        push(CommandDef {
            id: "conv.redo".into(),
            group: CommandGroup::Conversation,
            label: "Redo".into(),
            detail: None,
            action: CommandAction::Redo,
            primary_aliases: Vec::new(),
            weak_keywords: Vec::new(),
            shortcut: Some(ShortcutHint::shift("Z").with_alternate(ShortcutKind::cmd_shift("Z"))),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    // Bulk action: NEVER carry a single-thread keycap (`U`/`E`) on `Mark all read`!
    if ctx.has_unread_in_scope && !ctx.in_finder && !ctx.browsing_files {
        let count_desc = if ctx.unread_in_scope > 0 {
            format!("{} unread", ctx.unread_in_scope)
        } else {
            "all unread".into()
        };
        let question = if ctx.unread_in_scope > 0 {
            format!("Mark {} unread conversations as read?", ctx.unread_in_scope)
        } else {
            "Mark all conversations in this view as read?".into()
        };
        push(CommandDef {
            id: "conv.mark_all_read".into(),
            group: CommandGroup::Conversation,
            label: "Mark all read".into(),
            detail: Some(count_desc),
            action: CommandAction::MarkAllRead,
            primary_aliases: vec!["mark all as read", "clear unread"],
            weak_keywords: vec!["unread", "read all"],
            shortcut: None,
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::Inline {
                question,
                consequence: "Clears unread badges across the current view (undoable with Z)."
                    .into(),
            },
        });
    }

    // -------------------------------------------------------------------------
    // 3. Go To Navigation (Wave A Home Sections, Buckets & Mailboxes)
    // -------------------------------------------------------------------------
    push(CommandDef {
        id: "go.home".into(),
        group: CommandGroup::GoTo,
        label: if ctx.ai_sorting_enabled {
            "Go to Home"
        } else {
            "Go to Inbox"
        }
        .into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::Home),
        primary_aliases: vec!["go to inbox", "go to home", "inbox", "home"],
        weak_keywords: vec!["main"],
        shortcut: Some(ShortcutHint::cmd("1")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: true,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.home.needs_you".into(),
        group: CommandGroup::GoTo,
        label: "Go to Needs you".into(),
        detail: Some("Home section".into()),
        action: CommandAction::GoTo(NavigationTarget::HomeSection(HomeSection::NeedsYou)),
        primary_aliases: vec!["do now"],
        weak_keywords: vec!["important", "action", "attention"],
        shortcut: Some(ShortcutHint::sequence("G", "1")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.home.updates".into(),
        group: CommandGroup::GoTo,
        label: "Go to Updates".into(),
        detail: Some("Home section".into()),
        action: CommandAction::GoTo(NavigationTarget::HomeSection(HomeSection::Updates)),
        primary_aliases: Vec::new(),
        weak_keywords: vec!["notifications", "deliveries", "feed"],
        shortcut: Some(ShortcutHint::sequence("G", "2")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.home.new_people".into(),
        group: CommandGroup::GoTo,
        label: "Go to New people".into(),
        detail: Some("Home section".into()),
        action: CommandAction::GoTo(NavigationTarget::HomeSection(HomeSection::NewPeople)),
        primary_aliases: Vec::new(),
        weak_keywords: vec!["first time", "senders", "screener"],
        shortcut: Some(ShortcutHint::sequence("G", "3")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.home.waiting_on".into(),
        group: CommandGroup::GoTo,
        label: "Go to Waiting on".into(),
        detail: Some("Home section".into()),
        action: CommandAction::GoTo(NavigationTarget::HomeSection(HomeSection::WaitingOn)),
        primary_aliases: vec!["follow up"],
        weak_keywords: vec!["unanswered", "pending", "replies"],
        shortcut: Some(ShortcutHint::sequence("G", "4")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.records".into(),
        group: CommandGroup::GoTo,
        label: "Go to Receipts & Records".into(),
        detail: Some("Bucket".into()),
        action: CommandAction::GoTo(NavigationTarget::Bucket(SidebarBucket::ReceiptsRecords)),
        primary_aliases: vec!["receipts and records"],
        weak_keywords: vec!["invoices", "bills", "orders", "statements", "confirmations"],
        shortcut: Some(ShortcutHint::cmd("3")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: true,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.newsletters".into(),
        group: CommandGroup::GoTo,
        label: "Go to Newsletters".into(),
        detail: Some("Bucket".into()),
        action: CommandAction::GoTo(NavigationTarget::Bucket(SidebarBucket::Newsletters)),
        primary_aliases: Vec::new(),
        weak_keywords: vec!["reading", "subscriptions", "digests"],
        shortcut: Some(ShortcutHint::cmd("4")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: true,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.everything_else".into(),
        group: CommandGroup::GoTo,
        label: "Go to Other".into(),
        detail: Some("Bucket".into()),
        action: CommandAction::GoTo(NavigationTarget::Bucket(SidebarBucket::EverythingElse)),
        primary_aliases: vec!["everything else", "go to everything else"],
        weak_keywords: vec!["promotions", "promos", "social", "marketing"],
        shortcut: Some(ShortcutHint::cmd("5")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.later".into(),
        group: CommandGroup::GoTo,
        label: "Go to Later".into(),
        detail: Some("Snoozed & reminders".into()),
        action: CommandAction::GoTo(NavigationTarget::Later),
        primary_aliases: vec!["go to snoozed", "go to reminders", "snoozed", "reminders"],
        weak_keywords: vec!["deferred"],
        shortcut: Some(ShortcutHint::cmd("2")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.all_mail".into(),
        group: CommandGroup::GoTo,
        label: "Go to All mail".into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::AllMail),
        primary_aliases: vec!["all mail"],
        weak_keywords: vec!["everything"],
        shortcut: Some(ShortcutHint::cmd("6")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.done".into(),
        group: CommandGroup::GoTo,
        label: "Go to Done".into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::Done),
        primary_aliases: vec!["go to archive"],
        weak_keywords: vec!["archive", "completed"],
        shortcut: Some(ShortcutHint::cmd("7")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.drafts".into(),
        group: CommandGroup::GoTo,
        label: "Go to Drafts".into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::Drafts),
        primary_aliases: vec!["drafts"],
        weak_keywords: vec!["unsent"],
        shortcut: Some(ShortcutHint::cmd("8")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.sent".into(),
        group: CommandGroup::GoTo,
        label: "Go to Sent".into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::Sent),
        primary_aliases: vec!["sent"],
        weak_keywords: vec!["outbox"],
        shortcut: Some(ShortcutHint::cmd("9")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.starred".into(),
        group: CommandGroup::GoTo,
        label: "Go to Starred".into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::Starred),
        primary_aliases: vec!["starred"],
        weak_keywords: vec!["flagged", "favorites"],
        shortcut: Some(ShortcutHint::cmd("0")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.spam".into(),
        group: CommandGroup::GoTo,
        label: "Go to Spam".into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::Spam),
        primary_aliases: vec!["go to junk"],
        weak_keywords: vec!["junk"],
        shortcut: None,
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.trash".into(),
        group: CommandGroup::GoTo,
        label: "Go to Trash".into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::Trash),
        primary_aliases: vec!["go to bin"],
        weak_keywords: vec!["bin", "deleted"],
        shortcut: None,
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.labels".into(),
        group: CommandGroup::GoTo,
        label: "Go to Labels".into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::Labels),
        primary_aliases: vec!["labels", "go to folders"],
        weak_keywords: vec!["folders", "tags"],
        shortcut: Some(ShortcutHint::sequence("G", "L")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.check_my_work".into(),
        group: CommandGroup::GoTo,
        label: "Go to Check my work".into(),
        detail: Some("Mail the AI wasn't sure about".into()),
        action: CommandAction::GoTo(NavigationTarget::CheckMyWork),
        primary_aliases: vec!["check my work", "review triage"],
        weak_keywords: vec!["uncertain", "audit", "triage"],
        shortcut: Some(ShortcutHint::sequence("G", "C")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    // Note: labeled "Go to Attachments" (alias "go to files") with `"file"` in `weak_keywords`
    // so typing `"file" + Enter` runs Search instead of jumping away (Wave 4C acceptance test #7).
    push(CommandDef {
        id: "go.files".into(),
        group: CommandGroup::GoTo,
        label: "Go to Attachments".into(),
        detail: Some("Files & documents".into()),
        action: CommandAction::GoTo(NavigationTarget::Files),
        primary_aliases: vec!["go to files"],
        weak_keywords: vec!["file", "files", "documents", "pdfs", "photos"],
        shortcut: Some(ShortcutHint::sequence("G", "F")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.snippets".into(),
        group: CommandGroup::GoTo,
        label: "Go to Snippets".into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::Snippets),
        primary_aliases: vec!["snippets"],
        weak_keywords: vec!["templates", "canned replies"],
        shortcut: Some(ShortcutHint::sequence("G", ";")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "go.date".into(),
        group: CommandGroup::GoTo,
        label: "Go to date…".into(),
        detail: None,
        action: CommandAction::GoTo(NavigationTarget::DateJump),
        primary_aliases: vec!["jump to date"],
        weak_keywords: vec!["month", "year", "older"],
        shortcut: None,
        verb_prefix: Some(VERB_GO_TO_DATE),
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    for label_name in &ctx.available_labels {
        push(CommandDef {
            id: format!("go.label.{}", slugify(label_name)),
            group: CommandGroup::GoTo,
            label: format!("Go to {label_name}"),
            detail: Some(if ctx.uses_folders { "Folder" } else { "Label" }.into()),
            action: CommandAction::GoTo(NavigationTarget::CustomLabel(label_name.clone())),
            primary_aliases: Vec::new(),
            weak_keywords: Vec::new(),
            shortcut: None,
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    // -------------------------------------------------------------------------
    // 4. AI Actions
    // -------------------------------------------------------------------------
    if ctx.has_open_thread() {
        push(CommandDef {
            id: "ai.ask_current_thread".into(),
            group: CommandGroup::Ai,
            label: "Ask AI about this conversation".into(),
            detail: Some("Only the open conversation".into()),
            action: CommandAction::AskAiAboutCurrentThread,
            primary_aliases: vec!["ask ai about current thread", "ask about this thread", "chat about thread", "ask thread"],
            weak_keywords: vec!["ai", "assistant", "explain"],
            shortcut: None,
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: true,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    if (ctx.has_single_thread() && ctx.can_send) || ctx.composing {
        push(CommandDef {
            id: "ai.draft_reply".into(),
            group: CommandGroup::Ai,
            label: "Draft reply with AI".into(),
            detail: None,
            action: CommandAction::DraftReplyWithAi,
            primary_aliases: vec!["write with ai", "ai draft"],
            weak_keywords: vec!["compose", "reply", "assistant"],
            shortcut: Some(ShortcutHint::cmd("J")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    push(CommandDef {
        id: "ai.open_chat".into(),
        group: CommandGroup::Ai,
        label: "Open AI Chat".into(),
        detail: None,
        action: CommandAction::OpenAiChat,
        primary_aliases: vec!["ask aplos", "ai chat", "ai sidebar", "toggle ai chat"],
        weak_keywords: vec!["assistant", "chat"],
        shortcut: Some(ShortcutHint::cmd("L").with_alternate(ShortcutKind::cmd_shift("K"))),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: true,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "ai.new_chat".into(),
        group: CommandGroup::Ai,
        label: "New AI Chat".into(),
        detail: None,
        action: CommandAction::NewAiChat,
        primary_aliases: vec!["start new chat", "reset chat"],
        weak_keywords: vec!["assistant", "clear conversation"],
        shortcut: Some(ShortcutHint::opt_cmd("N")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    if ctx.ai_streaming {
        push(CommandDef {
            id: "ai.stop_stream".into(),
            group: CommandGroup::Ai,
            label: "Stop AI response".into(),
            detail: None,
            action: CommandAction::StopAiStream,
            primary_aliases: vec!["stop streaming", "cancel ai", "abort stream"],
            weak_keywords: vec!["halt"],
            shortcut: Some(ShortcutHint::cmd(".")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    push(CommandDef {
        id: "ai.retriage_inbox".into(),
        group: CommandGroup::Ai,
        label: "Sort the inbox again".into(),
        detail: None,
        action: CommandAction::RetriageInbox,
        primary_aliases: vec!["re-triage inbox", "retriage inbox", "retriage", "reclassify inbox", "re-sort inbox"],
        weak_keywords: vec!["triage", "ai sort", "re-rank"],
        shortcut: None,
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    if ctx.has_target_thread() {
        push(CommandDef {
            id: "ai.retriage_thread".into(),
            group: CommandGroup::Ai,
            label: "Sort this conversation again".into(),
            detail: None,
            action: CommandAction::RetriageCurrentThread,
            primary_aliases: vec!["retriage thread", "reclassify thread"],
            weak_keywords: vec!["triage", "re-rank"],
            shortcut: None,
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: true,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    push(CommandDef {
        id: "ai.settings".into(),
        group: CommandGroup::Ai,
        label: "Open AI Settings".into(),
        detail: Some(ctx.active_ai_provider.label().into()),
        action: CommandAction::OpenAiSettings,
        primary_aliases: vec!["ai settings", "configure ai", "api keys"],
        weak_keywords: vec!["byok", "models", "provider", "keychain", "token cap"],
        shortcut: None,
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "ai.switch_provider".into(),
        group: CommandGroup::Ai,
        label: "Switch AI Provider".into(),
        detail: Some(format!("Current: {}", ctx.active_ai_provider.label())),
        action: CommandAction::SwitchAiProviderMenu,
        primary_aliases: vec!["change ai provider", "select ai provider", "switch provider"],
        weak_keywords: vec![
            "model",
            "llm",
            "gemini",
            "anthropic",
            "openai",
            "openrouter",
            "ollama",
            "opencode",
            "byok",
        ],
        shortcut: None,
        verb_prefix: Some(VERB_SWITCH_AI_PROVIDER),
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    // Per-provider direct switch choices (guarded by "switch"/"provider"/verb/`>` so searching
    // emails for "openai" or "anthropic" never accidentally switches the active AI provider!).
    for provider in AiProviderId::offered() {
        let provider_keywords: Vec<&'static str> = match provider {
            AiProviderId::Gemini => vec!["google", "gemini", "flash"],
            AiProviderId::Anthropic => vec!["anthropic", "claude", "sonnet", "haiku"],
            AiProviderId::OpenAi => vec!["openai", "gpt", "chatgpt"],
            AiProviderId::OpenRouter => vec!["openrouter"],
            AiProviderId::Ollama => vec!["ollama", "local", "offline"],
            AiProviderId::OpenCode => vec!["opencode"],
            AiProviderId::AppleIntelligence => vec!["apple", "intelligence", "local", "offline"],
        };
        push(CommandDef {
            id: format!("ai.switch_provider.{}", provider.slug()),
            group: CommandGroup::Ai,
            label: format!("Switch AI Provider: {}", provider.label()),
            detail: if ctx.active_ai_provider == provider {
                Some("Active".into())
            } else if provider.needs_key() {
                provider.env_var().map(|v| format!("Key: {v}"))
            } else {
                Some("Local / no API key".into())
            },
            action: CommandAction::SwitchAiProvider(provider),
            primary_aliases: Vec::new(),
            weak_keywords: provider_keywords,
            shortcut: None,
            verb_prefix: None,
            requires_query_prefixes: vec!["switch", "provider"],
            belongs_to_verb: Some(VERB_SWITCH_AI_PROVIDER),
            thread_scoped: false,
            starter_eligible: false,
            checked: Some(ctx.active_ai_provider == provider),
            confirm: CommandConfirm::None,
        });
    }

    // -------------------------------------------------------------------------
    // 5. Navigation, Filters & Global Tools
    // -------------------------------------------------------------------------
    push(CommandDef {
        id: "nav.command_palette".into(),
        group: CommandGroup::Navigation,
        label: "Command Palette".into(),
        detail: None,
        action: CommandAction::OpenCommandPalette,
        primary_aliases: vec!["commands", "palette"],
        weak_keywords: vec!["menu", "actions"],
        shortcut: Some(ShortcutHint::cmd("K")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "nav.global_search".into(),
        group: CommandGroup::Navigation,
        label: "Global Search".into(),
        detail: None,
        action: CommandAction::GlobalSearch,
        primary_aliases: vec!["search all mail"],
        weak_keywords: vec!["find", "lookup"],
        shortcut: Some(ShortcutHint::cmd_shift("F").with_alternate(ShortcutKind::plain("/"))),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    if !ctx.in_reader {
        push(CommandDef {
            id: "nav.filter_unread".into(),
            group: CommandGroup::Navigation,
            label: "Filter unread".into(),
            detail: None,
            action: CommandAction::FilterUnread,
            primary_aliases: vec!["only unread"],
            weak_keywords: vec!["unread", "filter"],
            shortcut: Some(ShortcutHint::shift("U")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });

        push(CommandDef {
            id: "nav.filter_starred".into(),
            group: CommandGroup::Navigation,
            label: "Filter starred".into(),
            detail: None,
            action: CommandAction::FilterStarred,
            primary_aliases: vec!["only starred"],
            weak_keywords: vec!["starred", "flagged", "filter"],
            shortcut: Some(ShortcutHint::shift("S")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    push(CommandDef {
        id: "nav.cleanup".into(),
        group: CommandGroup::Navigation,
        label: "Clean up inbox".into(),
        detail: None,
        action: CommandAction::CleanUpInbox,
        primary_aliases: vec!["cleanup", "tidy inbox"],
        weak_keywords: vec!["senders", "newsletters", "unsubscribe"],
        shortcut: None,
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    if !ctx.is_demo && ctx.has_accounts {
        push(CommandDef {
            id: "app.check_mail".into(),
            group: CommandGroup::Navigation,
            label: "Check for new mail".into(),
            detail: None,
            action: CommandAction::CheckForNewMail,
            primary_aliases: vec!["refresh", "sync mail"],
            weak_keywords: vec!["fetch", "reload"],
            shortcut: Some(ShortcutHint::cmd_shift("N")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    // -------------------------------------------------------------------------
    // 6. Appearance & Layout
    // -------------------------------------------------------------------------
    push(CommandDef {
        id: "app.toggle_sidebar".into(),
        group: CommandGroup::Appearance,
        label: if ctx.sidebar_visible {
            "Hide navigation sidebar"
        } else {
            "Show navigation sidebar"
        }
        .into(),
        detail: None,
        action: CommandAction::ToggleNavSidebar,
        primary_aliases: vec!["toggle sidebar", "navigation sidebar"],
        weak_keywords: vec!["drawer", "panel"],
        shortcut: Some(ShortcutHint::cmd("\\")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "app.toggle_theme".into(),
        group: CommandGroup::Appearance,
        label: "Toggle theme".into(),
        detail: None,
        action: CommandAction::SetTheme(ThemeChoice::Toggle),
        primary_aliases: vec!["dark mode", "light mode", "switch theme"],
        weak_keywords: vec!["appearance", "night"],
        shortcut: None,
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "app.zoom_in".into(),
        group: CommandGroup::Appearance,
        label: "Bigger text".into(),
        detail: None,
        action: CommandAction::ZoomIn,
        primary_aliases: vec!["zoom in"],
        weak_keywords: vec!["font", "larger"],
        shortcut: Some(ShortcutHint::cmd("=")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "app.zoom_out".into(),
        group: CommandGroup::Appearance,
        label: "Smaller text".into(),
        detail: None,
        action: CommandAction::ZoomOut,
        primary_aliases: vec!["zoom out"],
        weak_keywords: vec!["font", "smaller"],
        shortcut: Some(ShortcutHint::cmd("-")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "app.zoom_reset".into(),
        group: CommandGroup::Appearance,
        label: "Actual size".into(),
        detail: None,
        action: CommandAction::ZoomReset,
        primary_aliases: vec!["reset zoom"],
        weak_keywords: vec!["font", "default size"],
        shortcut: Some(ShortcutHint::opt_cmd("0")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    // -------------------------------------------------------------------------
    // 7. Settings & Help
    // -------------------------------------------------------------------------
    if !ctx.in_settings {
        push(CommandDef {
            id: "app.settings".into(),
            group: CommandGroup::Settings,
            label: "Open Settings".into(),
            detail: None,
            action: CommandAction::OpenSettings(SettingsDestination::Root),
            primary_aliases: vec!["settings", "preferences"],
            weak_keywords: vec!["options", "configure"],
            shortcut: Some(ShortcutHint::cmd(",")),
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: true,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    push(CommandDef {
        id: "app.shortcuts".into(),
        group: CommandGroup::Settings,
        label: "Keyboard shortcuts".into(),
        detail: None,
        action: CommandAction::KeyboardShortcuts,
        primary_aliases: vec!["shortcuts", "hotkeys", "cheat sheet"],
        weak_keywords: vec!["keys", "help"],
        shortcut: Some(ShortcutHint::plain("?")),
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: true,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "app.add_account".into(),
        group: CommandGroup::Settings,
        label: "Add account".into(),
        detail: None,
        action: CommandAction::AddAccount,
        primary_aliases: vec!["connect account", "sign in"],
        weak_keywords: vec!["gmail", "outlook", "icloud", "imap", "login"],
        shortcut: None,
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    push(CommandDef {
        id: "app.new_rule".into(),
        group: CommandGroup::Settings,
        label: "New rule".into(),
        detail: None,
        action: CommandAction::NewRule,
        primary_aliases: vec!["create rule", "autopilot rule"],
        weak_keywords: vec!["filter", "automate"],
        shortcut: None,
        verb_prefix: None,
        requires_query_prefixes: Vec::new(),
        belongs_to_verb: None,
        thread_scoped: false,
        starter_eligible: false,
        checked: None,
        confirm: CommandConfirm::None,
    });

    for (slug, title, dest, aliases, kw) in [
        (
            "accounts",
            "Settings: Accounts",
            SettingsDestination::Accounts,
            vec!["account settings"],
            vec!["imap", "gmail", "outlook"],
        ),
        (
            "appearance",
            "Settings: Look",
            SettingsDestination::Appearance,
            vec!["appearance settings"],
            vec!["theme", "accent", "density"],
        ),
        (
            "inbox",
            "Settings: Inbox",
            SettingsDestination::Inbox,
            vec!["inbox settings"],
            vec!["splits", "summary", "bundles"],
        ),
        (
            "rules",
            "Settings: Your own rules",
            SettingsDestination::Rules,
            vec!["rules settings"],
            vec!["autopilot", "filters"],
        ),
        (
            "keyboard",
            "Settings: Keyboard shortcuts",
            SettingsDestination::Keyboard,
            vec!["keyboard settings", "keybindings"],
            vec!["keymap", "superhuman", "gmail"],
        ),
        (
            "quiet_hours",
            "Settings: Quiet hours",
            SettingsDestination::General,
            vec!["quiet hours", "do not disturb"],
            vec!["dnd", "silence", "mute", "schedule", "night", "sleep", "notifications"],
        ),
    ] {
        push(CommandDef {
            id: format!("app.settings.{slug}"),
            group: CommandGroup::Settings,
            label: title.into(),
            detail: None,
            action: CommandAction::OpenSettings(dest),
            primary_aliases: aliases,
            weak_keywords: kw,
            shortcut: None,
            verb_prefix: None,
            requires_query_prefixes: Vec::new(),
            belongs_to_verb: None,
            thread_scoped: false,
            starter_eligible: false,
            checked: None,
            confirm: CommandConfirm::None,
        });
    }

    out
}

fn slugify(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_sep = false;
    for ch in fold_text(s).chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    out.trim_end_matches('_').to_owned()
}

// ---------------------------------------------------------------------------------------------
// Unicode Accent Folding & Char-Boundary-Safe Match Spans
// ---------------------------------------------------------------------------------------------

/// Lowercases and folds common Latin diacritics and combining marks (`é -> e`, `Café -> cafe`).
pub fn fold_text(s: &str) -> String {
    fold_with_map(s).folded
}

struct FoldedText {
    folded: String,
    /// One originating UTF-8 byte range in the source string per character in `folded`.
    char_orig_ranges: Vec<Range<usize>>,
}

fn fold_char(c: char, out: &mut String, orig_range: Range<usize>, map: &mut Vec<Range<usize>>) {
    // Strip Unicode combining diacritical marks (NFD decomposed accents).
    if matches!(c, '\u{0300}'..='\u{036F}') {
        return;
    }
    for lc in c.to_lowercase() {
        if matches!(lc, '\u{0300}'..='\u{036F}') {
            continue;
        }
        match lc {
            'à'..='å' | 'ā' | 'ă' | 'ą' => {
                out.push('a');
                map.push(orig_range.clone());
            }
            'æ' => {
                out.push('a');
                map.push(orig_range.clone());
                out.push('e');
                map.push(orig_range.clone());
            }
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => {
                out.push('c');
                map.push(orig_range.clone());
            }
            'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => {
                out.push('e');
                map.push(orig_range.clone());
            }
            'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => {
                out.push('i');
                map.push(orig_range.clone());
            }
            'ñ' | 'ń' | 'ņ' | 'ň' => {
                out.push('n');
                map.push(orig_range.clone());
            }
            'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => {
                out.push('o');
                map.push(orig_range.clone());
            }
            'œ' => {
                out.push('o');
                map.push(orig_range.clone());
                out.push('e');
                map.push(orig_range.clone());
            }
            'ß' => {
                out.push('s');
                map.push(orig_range.clone());
                out.push('s');
                map.push(orig_range.clone());
            }
            'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => {
                out.push('u');
                map.push(orig_range.clone());
            }
            'ý' | 'ÿ' | 'ŷ' => {
                out.push('y');
                map.push(orig_range.clone());
            }
            other => {
                out.push(other);
                map.push(orig_range.clone());
            }
        }
    }
}

fn fold_with_map(s: &str) -> FoldedText {
    let mut folded = String::with_capacity(s.len());
    let mut char_orig_ranges = Vec::with_capacity(s.len());
    for (byte_idx, ch) in s.char_indices() {
        let range = byte_idx..(byte_idx + ch.len_utf8());
        fold_char(ch, &mut folded, range, &mut char_orig_ranges);
    }
    FoldedText {
        folded,
        char_orig_ranges,
    }
}

impl FoldedText {
    /// Converts a char-index range in `self.folded` to merged UTF-8 byte ranges in the original text.
    fn orig_spans_for_char_range(&self, start_char: usize, end_char: usize) -> Vec<Range<usize>> {
        if start_char >= end_char || end_char > self.char_orig_ranges.len() {
            return Vec::new();
        }
        merge_spans(self.char_orig_ranges[start_char..end_char].to_vec())
    }

    /// Converts a byte range in `self.folded` to merged UTF-8 byte ranges in the original text.
    fn orig_spans_for_folded_bytes(&self, byte_start: usize, byte_end: usize) -> Vec<Range<usize>> {
        let start_char = self.folded[..byte_start].chars().count();
        let len_chars = self.folded[byte_start..byte_end].chars().count();
        self.orig_spans_for_char_range(start_char, start_char + len_chars)
    }

    /// Splits `self.folded` into alphanumeric words with their folded char-start indices.
    fn words(&self) -> Vec<(usize, &str)> {
        let mut out = Vec::new();
        let mut word_start_byte: Option<usize> = None;
        let mut word_start_char = 0usize;

        for (char_idx, (byte_idx, ch)) in self.folded.char_indices().enumerate() {
            if ch.is_alphanumeric() {
                if word_start_byte.is_none() {
                    word_start_byte = Some(byte_idx);
                    word_start_char = char_idx;
                }
            } else if let Some(start_b) = word_start_byte.take() {
                out.push((word_start_char, &self.folded[start_b..byte_idx]));
            }
        }
        if let Some(start_b) = word_start_byte {
            out.push((word_start_char, &self.folded[start_b..]));
        }
        out
    }
}

/// Sorts and merges overlapping or adjacent UTF-8 byte ranges.
pub fn merge_spans(mut spans: Vec<Range<usize>>) -> Vec<Range<usize>> {
    spans.retain(|r| r.start < r.end);
    if spans.len() <= 1 {
        return spans;
    }
    spans.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(spans.len());
    for r in spans {
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
            continue;
        }
        merged.push(r);
    }
    merged
}

// ---------------------------------------------------------------------------------------------
// 4-Tier Fuzzy Scorer
// ---------------------------------------------------------------------------------------------

/// 4-tier fuzzy match classification (ordered best to weakest).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MatchTier {
    /// Tier 0: Exact match against command label (ignoring trailing `…`/`.`) or exact primary synonym.
    Exact = 0,
    /// Tier 1: Command label starts with the query (`"mark"` -> `"Mark done"`).
    Prefix = 1,
    /// Tier 2: Every query token matches a label word boundary, alphabetic initials prefix (`"ks"`),
    /// or primary synonym prefix (`>= 3` chars).
    WordBoundary = 2,
    /// Tier 3: Substring containment, broad/weak keyword match, or ordered character subsequence
    /// (`>= 3` chars). Weak match — NEVER steals `Enter` from Search!
    Subsequence = 3,
}

impl MatchTier {
    /// True for Tier 0–2 (`Exact`, `Prefix`, `WordBoundary`) matches that qualify to win `Enter`
    /// over short keyword Search.
    pub const fn is_strong(self) -> bool {
        !matches!(self, MatchTier::Subsequence)
    }

    /// Numeric rank (`0..=3`, lower is stronger) for compatibility with `parts/commands.rs`.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// One scored command match ready for rendering and deterministic cursor selection.
#[derive(Clone, Debug, PartialEq)]
pub struct ScoredCommand {
    pub def: CommandDef,
    /// Stable Rune-safe row key (`unified-cmd-...`, no `/` separators).
    pub row_key: String,
    pub tier: MatchTier,
    /// True when `tier` is `Exact` against the command's own label (not just an alias).
    pub exact_label: bool,
    /// Scaled deterministic integer score (100 = 1.00) used for total-order sorting.
    pub score_points: i64,
    /// Floating-point convenience view (`score_points as f32 / 100.0`).
    pub effective_score: f32,
    /// Merged, char-boundary-safe UTF-8 byte spans into `def.label` for bold-600 highlighting.
    pub match_spans: Vec<Range<usize>>,
    /// True if this match is strong enough to auto-highlight over keyword Search on `Enter`.
    pub is_strong: bool,
    /// True if recency boosting contributed to `score_points`.
    pub recent_boosted: bool,
    /// True if open/selected thread context contributed to `score_points`.
    pub context_boosted: bool,
}

// Deterministic score constants (100 points == 1.00 tier unit).
const SCORE_EXACT_LABEL: i64 = 500;
const SCORE_EXACT_ALIAS: i64 = 450;
const SCORE_PREFIX: i64 = 300;
const SCORE_WORD_BOUNDARY_LABEL: i64 = 220;
const SCORE_WORD_BOUNDARY_INITIALS: i64 = 210;
const SCORE_WORD_BOUNDARY_ALIAS: i64 = 200;
const SCORE_SUBSEQUENCE_SUBSTR: i64 = 120;
const SCORE_SUBSEQUENCE_WEAK_KW: i64 = 110;
const SCORE_SUBSEQUENCE_CHARS: i64 = 100;

const BOOST_THREAD_CONTEXT: i64 = 45;
const BOOST_RECENCY_BASE: i64 = 150;
const BOOST_RECENCY_STEP: i64 = 5;
const BOOST_RECENCY_MIN: i64 = 50;
/// Cap on non-exact-label scores so recency + context can NEVER beat an exact label match (`500`).
const NON_EXACT_LABEL_CAP: i64 = 495;
/// Cap on weak (`Subsequence`) scores so recency can NEVER beat a strong `Prefix` (`300`).
const WEAK_SCORE_CAP: i64 = 290;

struct RawMatch {
    tier: MatchTier,
    exact_label: bool,
    base_points: i64,
    match_spans: Vec<Range<usize>>,
}

/// Scores a single [`CommandDef`] against a trimmed, `>`-stripped query.
///
/// Returns `None` if the command does not match or is blocked by `requires_query_prefixes`.
pub fn score_command(
    def: &CommandDef,
    raw_query_without_gt: &str,
    commands_only: bool,
    ctx: &CommandContext,
    recency_rank: Option<usize>,
) -> Option<ScoredCommand> {
    let folded_query_full = fold_text(raw_query_without_gt.trim());
    let words: Vec<&str> = folded_query_full.split_whitespace().collect();
    let normalized_query = words.join(" ");

    // Verb-mode filtering: if a verb is latched, keep only choices belonging to that verb.
    if let Some(ref active_verb) = ctx.active_verb {
        if def.belongs_to_verb != Some(active_verb.as_str()) {
            return None;
        }
    } else if !def.requires_query_prefixes.is_empty() && !commands_only {
        // Safety guard: parameterized mutation commands ("Move to Projects", "Label as Work",
        // "Switch AI Provider: OpenAI") only appear when the user explicitly types their verb
        // prefix or enters `>` commands-only mode.
        let first = words.first().copied().unwrap_or("");
        let allowed = !first.is_empty()
            && def
                .requires_query_prefixes
                .iter()
                .any(|p| first.starts_with(p) || p.starts_with(first) && first.len() >= 3);
        if !allowed {
            return None;
        }
    }

    // Empty remainder inside `>` or latched verb mode: include command with baseline score.
    if normalized_query.is_empty() {
        let (recency_pts, recent_boosted) = recency_bonus(recency_rank);
        let (ctx_pts, context_boosted) = context_bonus(def, ctx);
        let score_points = SCORE_PREFIX + recency_pts + ctx_pts;
        return Some(ScoredCommand {
            row_key: def.row_key(),
            def: def.clone(),
            tier: MatchTier::Prefix,
            exact_label: false,
            score_points,
            effective_score: score_points as f32 / 100.0,
            match_spans: Vec::new(),
            is_strong: true,
            recent_boosted,
            context_boosted,
        });
    }

    let raw = compute_raw_match(def, &normalized_query, &words)?;
    let (recency_pts, recent_boosted) = recency_bonus(recency_rank);
    let (ctx_pts, context_boosted) = context_bonus(def, ctx);

    let mut score_points = raw.base_points + recency_pts + ctx_pts;
    if !raw.exact_label {
        score_points = score_points.min(NON_EXACT_LABEL_CAP);
    }
    if !raw.tier.is_strong() {
        score_points = score_points.min(WEAK_SCORE_CAP);
    }

    // Recency or context NEVER promotes a weak Subsequence match into `is_strong`.
    let is_strong = raw.tier.is_strong();

    Some(ScoredCommand {
        row_key: def.row_key(),
        def: def.clone(),
        tier: raw.tier,
        exact_label: raw.exact_label,
        score_points,
        effective_score: score_points as f32 / 100.0,
        match_spans: raw.match_spans,
        is_strong,
        recent_boosted,
        context_boosted,
    })
}

fn recency_bonus(recency_rank: Option<usize>) -> (i64, bool) {
    match recency_rank {
        Some(rank) => {
            let pts = (BOOST_RECENCY_BASE - (rank as i64) * BOOST_RECENCY_STEP).max(BOOST_RECENCY_MIN);
            (pts, true)
        }
        None => (0, false),
    }
}

fn context_bonus(def: &CommandDef, ctx: &CommandContext) -> (i64, bool) {
    if def.thread_scoped && ctx.has_target_thread() {
        (BOOST_THREAD_CONTEXT, true)
    } else {
        (0, false)
    }
}

fn compute_raw_match(def: &CommandDef, query: &str, words: &[&str]) -> Option<RawMatch> {
    let label_folded = fold_with_map(&def.label);
    let trimmed_label = label_folded.folded.trim_end_matches(['…', '.']);

    // -------------------------------------------------------------------------
    // Tier 0: Exact (label exact beats alias exact)
    // -------------------------------------------------------------------------
    if trimmed_label == query || label_folded.folded == query {
        let len_chars = trimmed_label.chars().count();
        return Some(RawMatch {
            tier: MatchTier::Exact,
            exact_label: true,
            base_points: SCORE_EXACT_LABEL,
            match_spans: label_folded.orig_spans_for_char_range(0, len_chars),
        });
    }

    if def
        .primary_aliases
        .iter()
        .any(|alias| fold_text(alias) == query)
    {
        let spans = label_folded
            .folded
            .find(query)
            .map(|pos| label_folded.orig_spans_for_folded_bytes(pos, pos + query.len()))
            .unwrap_or_default();
        return Some(RawMatch {
            tier: MatchTier::Exact,
            exact_label: false,
            base_points: SCORE_EXACT_ALIAS,
            match_spans: spans,
        });
    }

    // -------------------------------------------------------------------------
    // Tier 1: Prefix (folded label starts with full query)
    // -------------------------------------------------------------------------
    if label_folded.folded.starts_with(query) {
        let spans = label_folded.orig_spans_for_folded_bytes(0, query.len());
        return Some(RawMatch {
            tier: MatchTier::Prefix,
            exact_label: false,
            base_points: SCORE_PREFIX,
            match_spans: spans,
        });
    }

    // -------------------------------------------------------------------------
    // Tier 2: WordBoundary (all alphanumeric words match label word starts, initials, or alias)
    // -------------------------------------------------------------------------
    let label_words = label_folded.words();
    let alpha_query_words: Vec<&str> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let single_word = words.len() == 1;
    let first = words[0];

    // 2a. Every alphanumeric query word matches a word boundary in `def.label` (handles
    // punctuation separators like `"receipts & records"`, `"summary / full"`, `"re-triage"`).
    // Require `>= 2` chars for a single-word non-prefix word-boundary hit so a stray 1-char
    // letter never steals Enter via a middle word of an unrelated command.
    if !alpha_query_words.is_empty()
        && (alpha_query_words.len() > 1 || alpha_query_words[0].chars().count() >= 2)
        && let Some(spans) = match_word_boundaries(&label_folded, &label_words, &alpha_query_words)
    {
        return Some(RawMatch {
            tier: MatchTier::WordBoundary,
            exact_label: false,
            base_points: SCORE_WORD_BOUNDARY_LABEL,
            match_spans: spans,
        });
    }

    // 2b. Single-word alphabetic initials prefix (`"ks"` -> `"Keyboard shortcuts"`).
    if single_word
        && first.chars().count() >= 2
        && first.chars().all(char::is_alphabetic)
        && let Some(spans) = match_initials(&label_folded, &label_words, first)
    {
        return Some(RawMatch {
            tier: MatchTier::WordBoundary,
            exact_label: false,
            base_points: SCORE_WORD_BOUNDARY_INITIALS,
            match_spans: spans,
        });
    }

    // 2c. Primary alias phrase prefix match (requires >= 3 chars for single word so ambiguous
    // tail words of multi-word aliases like "go to files" never hijack `"file"`).
    if (!single_word || first.chars().count() >= 3)
        && def
            .primary_aliases
            .iter()
            .any(|alias| fold_text(alias).starts_with(query))
    {
        return Some(RawMatch {
            tier: MatchTier::WordBoundary,
            exact_label: false,
            base_points: SCORE_WORD_BOUNDARY_ALIAS,
            match_spans: Vec::new(),
        });
    }

    // -------------------------------------------------------------------------
    // Tier 3: Subsequence / Weak (substring, weak keywords, multi-word loose, >= 3-char subseq)
    // NEVER strong — will NEVER steal Enter from Search!
    // -------------------------------------------------------------------------
    // 3a. Direct mid-word substring inside label (require >= 2 chars).
    if query.chars().count() >= 2
        && let Some(byte_pos) = label_folded.folded.find(query)
    {
        let spans = label_folded.orig_spans_for_folded_bytes(byte_pos, byte_pos + query.len());
        return Some(RawMatch {
            tier: MatchTier::Subsequence,
            exact_label: false,
            base_points: SCORE_SUBSEQUENCE_SUBSTR,
            match_spans: spans,
        });
    }

    // 3b. All query tokens appear across label + primary_aliases + weak_keywords + group name.
    if query.chars().count() >= 2 {
        let mut hay = String::with_capacity(
            label_folded.folded.len() + def.group.name().len() + 64,
        );
        hay.push_str(&label_folded.folded);
        hay.push(' ');
        hay.push_str(&fold_text(def.group.name()));
        for a in &def.primary_aliases {
            hay.push(' ');
            hay.push_str(&fold_text(a));
        }
        for kw in &def.weak_keywords {
            hay.push(' ');
            hay.push_str(&fold_text(kw));
        }
        if words.iter().all(|w| hay.contains(w)) {
            let mut spans = Vec::new();
            for w in words {
                if let Some(pos) = label_folded.folded.find(w) {
                    spans.extend(label_folded.orig_spans_for_folded_bytes(pos, pos + w.len()));
                }
            }
            return Some(RawMatch {
                tier: MatchTier::Subsequence,
                exact_label: false,
                base_points: SCORE_SUBSEQUENCE_WEAK_KW,
                match_spans: merge_spans(spans),
            });
        }
    }

    // 3c. Ordered character subsequence in `def.label` for single-word queries >= 3 chars.
    if single_word
        && first.chars().count() >= 3
        && let Some((spans, bonus)) = match_subsequence(&label_folded, &label_words, first)
    {
        return Some(RawMatch {
            tier: MatchTier::Subsequence,
            exact_label: false,
            base_points: SCORE_SUBSEQUENCE_CHARS + bonus,
            match_spans: spans,
        });
    }

    None
}

fn match_word_boundaries(
    label_folded: &FoldedText,
    label_words: &[(usize, &str)],
    query_words: &[&str],
) -> Option<Vec<Range<usize>>> {
    if query_words.is_empty() || label_words.is_empty() {
        return None;
    }
    let mut used = vec![false; label_words.len()];
    let mut spans = Vec::new();

    for qw in query_words {
        let mut matched_idx = None;
        for (idx, (_, lw)) in label_words.iter().enumerate() {
            if !used[idx] && lw.starts_with(qw) {
                matched_idx = Some(idx);
                break;
            }
        }
        // Fallback: allow matching an already-used word only if a repeated token appears.
        let idx = matched_idx.or_else(|| {
            label_words
                .iter()
                .position(|(_, lw)| lw.starts_with(qw))
        })?;
        used[idx] = true;
        let word_start_char = label_words[idx].0;
        let qw_chars = qw.chars().count();
        spans.extend(label_folded.orig_spans_for_char_range(word_start_char, word_start_char + qw_chars));
    }

    Some(merge_spans(spans))
}

fn match_initials(
    label_folded: &FoldedText,
    label_words: &[(usize, &str)],
    query: &str,
) -> Option<Vec<Range<usize>>> {
    if label_words.len() < 2 {
        return None;
    }
    let initials: String = label_words
        .iter()
        .filter_map(|(_, w)| w.chars().next())
        .collect();
    if !initials.starts_with(query) {
        return None;
    }
    let count = query.chars().count();
    let mut spans = Vec::with_capacity(count);
    for &(word_start_char, _) in label_words.iter().take(count) {
        spans.extend(label_folded.orig_spans_for_char_range(word_start_char, word_start_char + 1));
    }
    Some(merge_spans(spans))
}

fn match_subsequence(
    label_folded: &FoldedText,
    label_words: &[(usize, &str)],
    query: &str,
) -> Option<(Vec<Range<usize>>, i64)> {
    let needle: Vec<char> = query.chars().collect();
    if needle.is_empty() {
        return None;
    }
    let hay: Vec<char> = label_folded.folded.chars().collect();
    let word_starts: Vec<usize> = label_words.iter().map(|(c, _)| *c).collect();

    // Greedy left-to-right subsequence with word-start preference when the same character occurs
    // at an upcoming word boundary before the next needed char.
    let mut matched_indices = Vec::with_capacity(needle.len());
    let mut cursor = 0usize;
    for &nc in &needle {
        let mut found = None;
        for (idx, &hc) in hay.iter().enumerate().skip(cursor) {
            if hc == nc {
                found = Some(idx);
                if word_starts.contains(&idx) {
                    break;
                }
                // Check if there is an immediate word-start match for the same char while still
                // allowing the remainder of the needle to match; prefer the first hit otherwise.
                break;
            }
        }
        let pos = found?;
        matched_indices.push(pos);
        cursor = pos + 1;
    }

    let mut bonus = 0i64;
    let mut prev: Option<usize> = None;
    let mut spans = Vec::with_capacity(matched_indices.len());
    for idx in matched_indices {
        if word_starts.contains(&idx) {
            bonus += 3;
        }
        if prev.is_some_and(|p| idx == p + 1) {
            bonus += 2;
        }
        prev = Some(idx);
        spans.extend(label_folded.orig_spans_for_char_range(idx, idx + 1));
    }
    Some((merge_spans(spans), bonus.min(18)))
}

/// Deterministic comparator guaranteeing a strict total order on scored commands.
fn compare_scored(
    a: &(ScoredCommand, usize),
    b: &(ScoredCommand, usize),
) -> Ordering {
    // 1. Exact label matches ALWAYS rank first.
    b.0.exact_label
        .cmp(&a.0.exact_label)
        // 2. Strong matches (Tier 0-2) ALWAYS rank before weak Subsequence matches.
        .then_with(|| b.0.is_strong.cmp(&a.0.is_strong))
        // 3. Higher effective score (base tier + recency + context) first.
        .then_with(|| b.0.score_points.cmp(&a.0.score_points))
        // 4. Better base MatchTier breaks equal-score ties.
        .then_with(|| a.0.tier.cmp(&b.0.tier))
        // 5. Shorter label wins ties ("Archive" beats longer variants).
        .then_with(|| a.0.def.label.chars().count().cmp(&b.0.def.label.chars().count()))
        // 6. `GoTo` navigation beats non-GoTo actions on exact tie (safe default).
        .then_with(|| {
            let a_goto = a.0.def.group == CommandGroup::GoTo;
            let b_goto = b.0.def.group == CommandGroup::GoTo;
            b_goto.cmp(&a_goto)
        })
        // 7. Original catalog index, then canonical ID for absolute total order.
        .then_with(|| a.1.cmp(&b.1))
        .then_with(|| a.0.def.id.cmp(&b.0.def.id))
}

// ---------------------------------------------------------------------------------------------
// Deterministic Query Intent & Enter -> Ask AI Disambiguation
// ---------------------------------------------------------------------------------------------

/// Active palette operating mode derived from query syntax and latched verbs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteMode {
    /// Blank query (starter quick commands).
    Empty,
    /// Leading `>` — commands-only mode (hides Search, Ask AI, and email hits).
    CommandsOnly,
    /// Latched command verb sub-picker (`"Remind me "`, `"Label as "`, etc.).
    VerbMode(String),
    /// Standard unified hybrid mode (commands + Search + Ask AI + email hits).
    Hybrid,
}

/// Deterministic local intent classification (100% aligned with `unified_chat::QueryIntent`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QueryIntent {
    Empty,
    CommandsOnly,
    CommandMatch,
    SearchOperator,
    AskAi,
    Search,
}

/// Explicit submission modifier chord (`Enter`, `⌘Enter`, `⇧Enter`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SubmitMode {
    /// `Enter` — execute the highlighted row (`active_row_key`), falling back to deterministic default.
    Default,
    /// `⌘Enter` — force Ask AI regardless of highlight (strips leading `>` if present).
    ForceAskAi,
    /// `⇧Enter` — force Search regardless of highlight.
    ForceSearch,
}

/// Concrete outcome of submitting the palette input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmitDecision {
    /// Nothing to execute (e.g. empty query with no selected row).
    NoOp,
    /// Execute a non-destructive command immediately.
    ExecuteCommand {
        command_id: String,
        action: CommandAction,
        verb_to_latch: Option<&'static str>,
    },
    /// Open inline destructive/bulk confirmation panel (default Cancel on `Enter`, Confirm on `⇧Enter`).
    ConfirmCommand {
        command_id: String,
        action: CommandAction,
        question: String,
        consequence: String,
    },
    /// Open/run mailbox Search in Finder with `query`.
    Search { query: String },
    /// Submit `query` to AI Chat (opens or appends a turn).
    AskAi { query: String },
    /// Open the specific email row (`unified-mail-...`) the user explicitly arrowed to.
    OpenEmailRow { row_key: String },
    /// Show all matching results in the list view (`KEY_SHOW_ALL_ROW`).
    ShowAllResults { query: String },
    /// Trigger explicit on-demand server search (`KEY_SEARCH_SERVER_ROW`).
    SearchServer { query: String },
}

/// Full deterministic result of evaluating a `Cmd+K` query against the registry.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandQueryResult {
    pub mode: PaletteMode,
    pub intent: QueryIntent,
    /// Effective query text after trimming and stripping a leading `>` (if `CommandsOnly`).
    pub effective_query: String,
    /// Ranked matching commands (already capped and assigned unique Rune-safe `row_key`s).
    pub commands: Vec<ScoredCommand>,
    /// True if at least one command matched at a strong tier (`Exact`, `Prefix`, `WordBoundary`).
    pub has_strong_command_match: bool,
    /// Deterministic default highlighted row key (NEVER a numeric index, NEVER an async email row).
    pub default_row_key: Option<String>,
    /// Whether the `Search mail for “…”` row should be shown.
    pub show_search_row: bool,
    /// Whether the `Ask “…”` row should be shown.
    pub show_ask_row: bool,
    /// Whether local FTS5 matching email rows may be shown below commands/intent rows.
    pub show_email_hits: bool,
}

/// Supported mail search operators (`from:`, `to:`, `bucket:`, `before:`, etc.).
const SEARCH_OPERATORS: &[&str] = &[
    "from:",
    "to:",
    "cc:",
    "bcc:",
    "has:",
    "is:",
    "in:",
    "bucket:",
    "category:",
    "section:",
    "label:",
    "subject:",
    "before:",
    "after:",
    "older_than:",
    "newer_than:",
    "filename:",
];

/// Interrogative lead words that unambiguously open a question when followed by additional words.
const INTERROGATIVE_WORDS: &[&str] = &[
    "what", "who", "whom", "whose", "when", "where", "how", "why", "which",
];

/// Action/assistant lead words that indicate an AI request when no strong command matches.
const AI_IMPERATIVE_WORDS: &[&str] = &[
    "find",
    "summarize",
    "summarise",
    "recap",
    "brief",
    "show",
    "total",
    "list",
    "draft",
    "reply",
    "respond",
    "explain",
    "compare",
    "timeline",
    "reconcile",
    "audit",
    "triage",
    "clean",
];

/// Returns `true` if `query` contains any supported mail search operator token.
pub fn has_search_operator(query: &str) -> bool {
    let lower = query.to_lowercase();
    lower.split_whitespace().any(|tok| {
        let tok = tok.strip_prefix('-').unwrap_or(tok);
        SEARCH_OPERATORS.iter().any(|op| tok.starts_with(op))
    })
}

/// Returns `true` if `query` is an explicit question (`?`, `know_text::is_question`, or a
/// multi-word interrogative opener like `"what is ..."` / `"when did ..."`).
pub fn is_explicit_question(query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.ends_with('?') {
        return true;
    }
    if inbox_core::know_text::is_question(trimmed) {
        return true;
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.len() >= 2 {
        let first = words[0]
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase();
        if INTERROGATIVE_WORDS.contains(&first.as_str()) {
            return true;
        }
    }
    false
}

/// Returns `true` if `query` reads as an AI imperative/agentic prompt (e.g. `"summarize unread"`,
/// `"draft a reply to maya"`, `"archive all newsletters"`).
pub fn is_ai_imperative(query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return false;
    }
    let words: Vec<String> = trimmed
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .collect();
    if words.len() < 2 {
        return false;
    }
    let first = words[0].as_str();
    let second = words[1].as_str();
    if matches!((first, second), ("archive", "all") | ("snooze", "all") | ("delete", "all")) {
        return true;
    }
    AI_IMPERATIVE_WORDS.contains(&first)
}

/// Wave 4C P0 deterministic local query intent classifier (< 1 ms, zero network/LLM calls).
///
/// Priority order:
/// 1. Empty (and no active verb) → [`QueryIntent::Empty`]
/// 2. Leading `>` (or active latched verb) → [`QueryIntent::CommandsOnly`]
/// 3. Trailing `?` (always explicit question, even with operators like `from:maya did she approve?`) → [`QueryIntent::AskAi`]
/// 4. Search operator (`from:`, `to:`, `has:`, `is:`, `bucket:`, `before:`, `after:`, …) → [`QueryIntent::SearchOperator`]
/// 5. Exact/strong command match (`has_strong_command_match`) when NOT an explicit question → [`QueryIntent::CommandMatch`]
///    *(exception: exact label match such as `"Why is this here"` still wins over bare interrogative opener)*
/// 6. Explicit question (`know_text::is_question`, interrogative opener), AI imperative, `>= 4` words, or `zero_local_hits` → [`QueryIntent::AskAi`]
/// 7. Short 1–3 word keyword/entity lookup (`"stripe"`, `"file"`, `"maya chen"`) → [`QueryIntent::Search`]
pub fn classify_query(
    raw_query: &str,
    has_strong_command_match: bool,
    has_exact_label_match: bool,
    zero_local_hits: bool,
    verb_active: bool,
) -> QueryIntent {
    let trimmed = raw_query.trim();
    if verb_active {
        return QueryIntent::CommandsOnly;
    }
    if trimmed.is_empty() {
        return QueryIntent::Empty;
    }
    if trimmed.starts_with('>') {
        return QueryIntent::CommandsOnly;
    }
    if trimmed.ends_with('?') {
        return QueryIntent::AskAi;
    }
    if has_search_operator(trimmed) {
        return QueryIntent::SearchOperator;
    }
    if has_exact_label_match {
        return QueryIntent::CommandMatch;
    }
    let explicit_q = is_explicit_question(trimmed);
    if has_strong_command_match && !explicit_q {
        return QueryIntent::CommandMatch;
    }
    let word_count = trimmed.split_whitespace().count();
    if explicit_q || is_ai_imperative(trimmed) || word_count >= 4 || zero_local_hits {
        return QueryIntent::AskAi;
    }
    QueryIntent::Search
}

/// Computes the deterministic default highlighted row key for `intent`.
///
/// Async email rows are NEVER returned as the default highlight (Wave 4C P0-1/P0-2).
pub fn default_row_key(intent: QueryIntent, top_command_key: Option<&str>) -> Option<String> {
    match intent {
        QueryIntent::Empty => None,
        QueryIntent::CommandsOnly => top_command_key.map(str::to_owned),
        QueryIntent::CommandMatch => top_command_key
            .map(str::to_owned)
            .or_else(|| Some(KEY_SEARCH_ROW.to_owned())),
        QueryIntent::SearchOperator | QueryIntent::Search => Some(KEY_SEARCH_ROW.to_owned()),
        QueryIntent::AskAi => Some(KEY_ASK_ROW.to_owned()),
    }
}

/// Reconciles a key-based cursor (`active_row_key`, `user_moved`) when async search hits or
/// command lists update (Wave 4C P0-2).
///
/// - If `user_moved` and `active_row_key` still exists in `visible_row_keys`, preserves it even
///   when rows splice in above or below.
/// - Otherwise resets `user_moved` and selects `result.default_row_key` (if visible), never blindly
///   picking an arbitrary numeric index.
pub fn reconcile_active_key(
    active_row_key: &mut Option<String>,
    user_moved: &mut bool,
    visible_row_keys: &[String],
    result: &CommandQueryResult,
) {
    if *user_moved
        && let Some(cur) = active_row_key.as_deref()
        && visible_row_keys.iter().any(|k| k == cur)
    {
        return;
    }
    *user_moved = false;
    if let Some(ref default_key) = result.default_row_key
        && visible_row_keys.iter().any(|k| k == default_key)
    {
        *active_row_key = Some(default_key.clone());
        return;
    }
    *active_row_key = if result.mode == PaletteMode::Empty {
        None
    } else {
        visible_row_keys.first().cloned()
    };
}

// ---------------------------------------------------------------------------------------------
// Recency & Top-Level Query / Submit Functions
// ---------------------------------------------------------------------------------------------

/// Records a command ID as the most recently executed command (deduplicated, newest first, bounded
/// at [`MAX_RECENT_COMMANDS`]).
pub fn record_recent_command(recents: &mut VecDeque<String>, command_id: &str) {
    if command_id.is_empty() {
        return;
    }
    if let Some(pos) = recents.iter().position(|id| id == command_id) {
        recents.remove(pos);
    }
    recents.push_front(command_id.to_owned());
    while recents.len() > MAX_RECENT_COMMANDS {
        recents.pop_back();
    }
}

/// Evaluates `raw_query` against the contextually-valid Aplos command catalog.
pub fn query_commands(
    ctx: &CommandContext,
    raw_query: &str,
    recents: &VecDeque<String>,
    zero_local_hits: bool,
    limit_override: Option<usize>,
) -> CommandQueryResult {
    let catalog = build_catalog(ctx);
    query_catalog(&catalog, ctx, raw_query, recents, zero_local_hits, limit_override)
}

/// Evaluates `raw_query` against an explicit catalog slice (useful for custom/test catalogs).
pub fn query_catalog(
    catalog: &[CommandDef],
    ctx: &CommandContext,
    raw_query: &str,
    recents: &VecDeque<String>,
    zero_local_hits: bool,
    limit_override: Option<usize>,
) -> CommandQueryResult {
    let trimmed = raw_query.trim();
    let recency_index: HashMap<&str, usize> = recents
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();

    // Determine palette mode & effective query string.
    let (mode, effective_query, commands_only) = if let Some(ref verb) = ctx.active_verb {
        let stripped = trimmed.strip_prefix('>').unwrap_or(trimmed).trim();
        (PaletteMode::VerbMode(verb.clone()), stripped.to_owned(), true)
    } else if trimmed.is_empty() {
        (PaletteMode::Empty, String::new(), false)
    } else if let Some(rest) = trimmed.strip_prefix('>') {
        (PaletteMode::CommandsOnly, rest.trim().to_owned(), true)
    } else {
        (PaletteMode::Hybrid, trimmed.to_owned(), false)
    };

    let limit = limit_override.unwrap_or(match mode {
        PaletteMode::Empty => STARTER_COMMAND_LIMIT,
        PaletteMode::CommandsOnly | PaletteMode::VerbMode(_) => COMMANDS_ONLY_LIMIT,
        PaletteMode::Hybrid => HYBRID_COMMAND_LIMIT,
    });

    // Starter empty state: strictly context-valid starter commands, boosted by recency & thread context.
    if mode == PaletteMode::Empty {
        let mut starter: Vec<(ScoredCommand, usize)> = catalog
            .iter()
            .enumerate()
            .filter(|(_, def)| def.starter_eligible && def.belongs_to_verb.is_none())
            .map(|(idx, def)| {
                let rank = recency_index.get(def.id.as_str()).copied();
                let (r_pts, recent_boosted) = recency_bonus(rank);
                let (c_pts, context_boosted) = context_bonus(def, ctx);
                let score_points = SCORE_PREFIX + r_pts + c_pts;
                (
                    ScoredCommand {
                        row_key: def.row_key(),
                        def: def.clone(),
                        tier: MatchTier::Prefix,
                        exact_label: false,
                        score_points,
                        effective_score: score_points as f32 / 100.0,
                        match_spans: Vec::new(),
                        is_strong: true,
                        recent_boosted,
                        context_boosted,
                    },
                    idx,
                )
            })
            .collect();

        starter.sort_by(compare_scored);
        let commands = deduplicate_row_keys(
            starter
                .into_iter()
                .take(limit)
                .map(|(sc, _)| sc)
                .collect(),
        );
        return CommandQueryResult {
            mode,
            intent: QueryIntent::Empty,
            effective_query,
            commands,
            has_strong_command_match: false,
            default_row_key: None,
            show_search_row: false,
            show_ask_row: false,
            show_email_hits: false,
        };
    }

    // Score & rank matching commands.
    let mut scored: Vec<(ScoredCommand, usize)> = catalog
        .iter()
        .enumerate()
        .filter_map(|(idx, def)| {
            let rank = recency_index.get(def.id.as_str()).copied();
            score_command(def, &effective_query, commands_only, ctx, rank).map(|sc| (sc, idx))
        })
        .collect();

    scored.sort_by(compare_scored);
    let commands = deduplicate_row_keys(
        scored
            .into_iter()
            .take(limit)
            .map(|(sc, _)| sc)
            .collect(),
    );

    let top = commands.first();
    let has_strong_command_match = top.is_some_and(|c| c.is_strong);
    let has_exact_label_match = top.is_some_and(|c| c.exact_label);
    let intent = classify_query(
        raw_query,
        has_strong_command_match,
        has_exact_label_match,
        zero_local_hits,
        ctx.active_verb.is_some(),
    );
    let top_key = top.map(|c| c.row_key.as_str());
    let default_key = default_row_key(intent, top_key);
    let show_hybrid_extras = !commands_only;

    CommandQueryResult {
        mode,
        intent,
        effective_query,
        commands,
        has_strong_command_match,
        default_row_key: default_key,
        show_search_row: show_hybrid_extras,
        show_ask_row: show_hybrid_extras,
        show_email_hits: show_hybrid_extras,
    }
}

/// Ensures every returned [`ScoredCommand`] has a unique Rune-safe `row_key` (`-1`, `-2` on collision).
fn deduplicate_row_keys(mut items: Vec<ScoredCommand>) -> Vec<ScoredCommand> {
    let mut seen: HashMap<String, usize> = HashMap::with_capacity(items.len());
    for item in &mut items {
        let base = item.row_key.clone();
        let occ = seen.entry(base.clone()).or_insert(0);
        if *occ > 0 {
            item.row_key = format!("{base}-{}", *occ);
        }
        *occ += 1;
    }
    items
}

/// Resolves pressing `Enter`, `⌘Enter`, or `⇧Enter` into a concrete [`SubmitDecision`].
///
/// - `SubmitMode::ForceAskAi` (`⌘↵`) always asks AI on non-empty query (stripping leading `>`).
/// - `SubmitMode::ForceSearch` (`⇧↵`) always opens Search on non-empty query (stripping leading `>`).
/// - `SubmitMode::Default` (`↵`) resolves `active_row_key` by exact key match; if `active_row_key`
///   is `None` or vanished after an async update, it falls back strictly to `result.default_row_key`
///   (never an arbitrary numeric index!).
pub fn resolve_submit(
    result: &CommandQueryResult,
    active_row_key: Option<&str>,
    submit: SubmitMode,
) -> SubmitDecision {
    match submit {
        SubmitMode::ForceAskAi => {
            if result.effective_query.is_empty() {
                SubmitDecision::NoOp
            } else {
                SubmitDecision::AskAi {
                    query: result.effective_query.clone(),
                }
            }
        }
        SubmitMode::ForceSearch => {
            if result.effective_query.is_empty() {
                SubmitDecision::NoOp
            } else {
                SubmitDecision::Search {
                    query: result.effective_query.clone(),
                }
            }
        }
        SubmitMode::Default => {
            // Try explicit active_row_key first; if it doesn't resolve to a known row in the
            // current result, fall back to deterministic `result.default_row_key`.
            if let Some(key) = active_row_key
                && let Some(decision) = resolve_key(result, key)
            {
                return decision;
            }
            if let Some(default_key) = result.default_row_key.as_deref()
                && let Some(decision) = resolve_key(result, default_key)
            {
                return decision;
            }
            SubmitDecision::NoOp
        }
    }
}

fn resolve_key(result: &CommandQueryResult, key: &str) -> Option<SubmitDecision> {
    if key == KEY_SEARCH_ROW {
        if !result.show_search_row || result.effective_query.is_empty() {
            return None;
        }
        return Some(SubmitDecision::Search {
            query: result.effective_query.clone(),
        });
    }
    if key == KEY_ASK_ROW {
        if !result.show_ask_row || result.effective_query.is_empty() {
            return None;
        }
        return Some(SubmitDecision::AskAi {
            query: result.effective_query.clone(),
        });
    }
    if key == KEY_SHOW_ALL_ROW {
        if !result.show_email_hits || result.effective_query.is_empty() {
            return None;
        }
        return Some(SubmitDecision::ShowAllResults {
            query: result.effective_query.clone(),
        });
    }
    if key == KEY_SEARCH_SERVER_ROW {
        if !result.show_email_hits || result.effective_query.is_empty() {
            return None;
        }
        return Some(SubmitDecision::SearchServer {
            query: result.effective_query.clone(),
        });
    }
    if key.starts_with("unified-mail-") {
        if !result.show_email_hits {
            return None;
        }
        return Some(SubmitDecision::OpenEmailRow {
            row_key: key.to_owned(),
        });
    }
    let cmd = result.commands.iter().find(|c| c.row_key == key)?;
    Some(match &cmd.def.confirm {
        CommandConfirm::Inline {
            question,
            consequence,
        } => SubmitDecision::ConfirmCommand {
            command_id: cmd.def.id.clone(),
            action: cmd.def.action.clone(),
            question: question.clone(),
            consequence: consequence.clone(),
        },
        CommandConfirm::None => SubmitDecision::ExecuteCommand {
            command_id: cmd.def.id.clone(),
            action: cmd.def.action.clone(),
            verb_to_latch: cmd.def.verb_prefix,
        },
    })
}

// ---------------------------------------------------------------------------------------------
// Stateful Command Registry Wrapper (Recency History + Query Convenience)
// ---------------------------------------------------------------------------------------------

/// Stateful `Cmd+K` registry holding recently executed command history for deterministic recency
/// boosting. Owned by `Mail` / `UnifiedSidebarState` in Wave C.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandRegistry {
    recent_commands: VecDeque<String>,
}

impl CommandRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `command_id` as most recently executed (bounded at [`MAX_RECENT_COMMANDS`]).
    pub fn record_execution(&mut self, command_id: &str) {
        record_recent_command(&mut self.recent_commands, command_id);
    }

    /// Returns recently executed command IDs, newest first.
    pub fn recent_commands(&self) -> &VecDeque<String> {
        &self.recent_commands
    }

    /// Clears recency history.
    pub fn clear_recents(&mut self) {
        self.recent_commands.clear();
    }

    /// Builds the contextually-valid catalog for `ctx`.
    pub fn catalog(&self, ctx: &CommandContext) -> Vec<CommandDef> {
        build_catalog(ctx)
    }

    /// Queries the registry using default mode caps (`5` hybrid, `12` `>` commands-only, `5` starter).
    pub fn query(
        &self,
        ctx: &CommandContext,
        raw_query: &str,
        zero_local_hits: bool,
    ) -> CommandQueryResult {
        query_commands(ctx, raw_query, &self.recent_commands, zero_local_hits, None)
    }

    /// Queries the registry with an explicit result limit override.
    pub fn query_with_limit(
        &self,
        ctx: &CommandContext,
        raw_query: &str,
        zero_local_hits: bool,
        limit_override: Option<usize>,
    ) -> CommandQueryResult {
        query_commands(
            ctx,
            raw_query,
            &self.recent_commands,
            zero_local_hits,
            limit_override,
        )
    }

    /// Resolves a submit action against a [`CommandQueryResult`].
    pub fn resolve_submit(
        &self,
        result: &CommandQueryResult,
        active_row_key: Option<&str>,
        submit: SubmitMode,
    ) -> SubmitDecision {
        resolve_submit(result, active_row_key, submit)
    }
}

// ---------------------------------------------------------------------------------------------
// Exhaustive Unit Tests (Determinism, 4-Tier Scoring, Context Gating & Enter -> Ask AI)
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn open_thread_ctx() -> CommandContext {
        CommandContext {
            has_summary: true,
            has_unsubscribe: true,
            has_attachments: true,
            has_unread_in_scope: true,
            unread_in_scope: 14,
            can_undo: true,
            can_redo: true,
            ..CommandContext::with_open_thread(Key::new("acct", "thread-42"))
        }
    }

    fn no_thread_ctx() -> CommandContext {
        CommandContext {
            has_unread_in_scope: true,
            unread_in_scope: 7,
            ..CommandContext::default()
        }
    }

    // -------------------------------------------------------------------------
    // 1. Complete Command Coverage & Navigation Targets
    // -------------------------------------------------------------------------

    #[test]
    fn catalog_covers_every_required_aplos_command_when_thread_open() {
        let ctx = open_thread_ctx();
        let catalog = build_catalog(&ctx);
        let ids: HashSet<&str> = catalog.iter().map(|c| c.id.as_str()).collect();

        let required = [
            "compose.new",
            "go.home",
            "go.home.needs_you",
            "go.home.updates",
            "go.home.new_people",
            "go.home.waiting_on",
            "go.records",
            "go.newsletters",
            "go.everything_else",
            "go.later",
            "conv.toggle_summary",
            "ai.ask_current_thread",
            "ai.retriage_inbox",
            "ai.settings",
            "conv.archive",
            "conv.snooze",
            "conv.unsubscribe",
            "conv.mark_all_read",
            "ai.switch_provider",
            "ai.open_chat",
            "nav.command_palette",
            "app.shortcuts",
            "app.settings",
        ];

        for id in required {
            assert!(ids.contains(id), "missing required command id `{id}`");
        }

        // Every provider offered here is a provider switch choice.
        for provider in AiProviderId::offered() {
            let pid = format!("ai.switch_provider.{}", provider.slug());
            assert!(ids.contains(pid.as_str()), "missing provider switch `{pid}`");
        }
    }

    #[test]
    fn navigation_targets_align_with_frozen_wave_a_scopes_and_sections() {
        let catalog = build_catalog(&no_thread_ctx());
        let find = |id: &str| catalog.iter().find(|c| c.id == id).unwrap().clone();

        assert_eq!(
            find("go.home.needs_you").action,
            CommandAction::GoTo(NavigationTarget::HomeSection(HomeSection::NeedsYou))
        );
        if let CommandAction::GoTo(t) = find("go.home.needs_you").action {
            assert_eq!(t.scope_str(), Some(HOME_SCOPE));
            assert_eq!(t.home_section_slug(), Some(HOME_NEEDS_YOU));
        }
        if let CommandAction::GoTo(t) = find("go.home.updates").action {
            assert_eq!(t.home_section_slug(), Some(HOME_UPDATES));
        }
        if let CommandAction::GoTo(t) = find("go.home.new_people").action {
            assert_eq!(t.home_section_slug(), Some(HOME_NEW_PEOPLE));
        }
        if let CommandAction::GoTo(t) = find("go.home.waiting_on").action {
            assert_eq!(t.home_section_slug(), Some(HOME_WAITING_ON));
        }
        if let CommandAction::GoTo(t) = find("go.records").action {
            assert_eq!(t.scope_str(), Some(BUCKET_RECORDS));
        }
        if let CommandAction::GoTo(t) = find("go.newsletters").action {
            assert_eq!(t.scope_str(), Some(BUCKET_NEWSLETTERS));
        }
        if let CommandAction::GoTo(t) = find("go.everything_else").action {
            assert_eq!(t.scope_str(), Some(BUCKET_EVERYTHING_ELSE));
        }
        if let CommandAction::GoTo(t) = find("go.later").action {
            assert_eq!(t.scope_str(), Some(SNOOZE_LABEL));
        }
    }

    // -------------------------------------------------------------------------
    // 2. Contextual Availability (Thread-Specific Gating & Read-Only Safety)
    // -------------------------------------------------------------------------

    #[test]
    fn thread_specific_commands_hidden_when_no_thread_open() {
        let ctx = no_thread_ctx();
        let catalog = build_catalog(&ctx);
        let ids: HashSet<&str> = catalog.iter().map(|c| c.id.as_str()).collect();

        // Thread & reader actions must NOT appear when no thread is open/selected.
        for hidden in [
            "conv.toggle_summary",
            "ai.ask_current_thread",
            "conv.archive",
            "conv.snooze",
            "conv.unsubscribe",
            "conv.reply",
            "conv.reply_all",
            "conv.forward",
            "conv.delete",
            "conv.triage_why",
            "conv.find_in_thread",
        ] {
            assert!(!ids.contains(hidden), "`{hidden}` must be hidden without a thread");
        }

        // Global actions MUST still be present.
        for visible in [
            "compose.new",
            "go.home.needs_you",
            "go.records",
            "go.newsletters",
            "go.everything_else",
            "go.later",
            "ai.retriage_inbox",
            "ai.settings",
            "ai.switch_provider",
            "conv.mark_all_read",
        ] {
            assert!(ids.contains(visible), "`{visible}` must remain available globally");
        }
    }

    #[test]
    fn reader_only_commands_hidden_when_only_list_cursor_is_active() {
        let ctx = CommandContext {
            has_summary: true,
            has_unsubscribe: true,
            ..CommandContext::with_cursor_thread(Key::new("acct", "t1"))
        };
        let catalog = build_catalog(&ctx);
        let ids: HashSet<&str> = catalog.iter().map(|c| c.id.as_str()).collect();

        // List-level actions on the cursor thread ARE available:
        assert!(ids.contains("conv.archive"));
        assert!(ids.contains("conv.snooze"));
        assert!(ids.contains("conv.reply"));

        // Reader-only commands are hidden until the thread is actually opened:
        assert!(!ids.contains("conv.toggle_summary"));
        assert!(!ids.contains("ai.ask_current_thread"));
        assert!(!ids.contains("conv.unsubscribe"));
        assert!(!ids.contains("conv.find_in_thread"));
    }

    #[test]
    fn toggle_summary_requires_both_open_thread_and_summary_eligibility() {
        let mut ctx = open_thread_ctx();
        ctx.has_summary = false;
        let catalog = build_catalog(&ctx);
        assert!(catalog.iter().all(|c| c.id != "conv.toggle_summary"));

        ctx.has_summary = true;
        let catalog = build_catalog(&ctx);
        assert!(catalog.iter().any(|c| c.id == "conv.toggle_summary"));
    }

    #[test]
    fn starter_quick_commands_never_include_inapplicable_thread_actions() {
        let reg = CommandRegistry::new();
        let res = reg.query(&no_thread_ctx(), "", false);
        assert_eq!(res.mode, PaletteMode::Empty);
        assert_eq!(res.intent, QueryIntent::Empty);
        assert_eq!(res.default_row_key, None);
        assert!(!res.commands.is_empty());
        assert!(res.commands.len() <= STARTER_COMMAND_LIMIT);
        assert!(res.commands.iter().all(|c| !c.def.thread_scoped));
    }

    // -------------------------------------------------------------------------
    // 3. Structured Shortcut Hint Formatting for Rune `.shortcut_hint(...)`
    // -------------------------------------------------------------------------

    #[test]
    fn shortcut_hints_format_cleanly_for_mac_and_other_platforms() {
        let catalog = build_catalog(&open_thread_ctx());
        let hint_mac = |id: &str| {
            catalog
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .shortcut_hint_for(ShortcutPlatform::Mac)
        };
        let hint_other = |id: &str| {
            catalog
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .shortcut_hint_for(ShortcutPlatform::Other)
        };

        assert_eq!(hint_mac("compose.new").as_deref(), Some("C"));
        assert_eq!(hint_mac("conv.toggle_summary").as_deref(), Some("V"));
        assert_eq!(hint_mac("conv.archive").as_deref(), Some("E"));
        assert_eq!(hint_mac("conv.snooze").as_deref(), Some("H"));
        assert_eq!(hint_mac("conv.unsubscribe").as_deref(), Some("⌘U"));
        assert_eq!(hint_mac("nav.command_palette").as_deref(), Some("⌘K"));
        assert_eq!(hint_mac("ai.open_chat").as_deref(), Some("⌘L"));
        assert_eq!(hint_mac("ai.new_chat").as_deref(), Some("⌥⌘N"));
        assert_eq!(hint_mac("nav.global_search").as_deref(), Some("⇧⌘F"));
        assert_eq!(hint_mac("go.home").as_deref(), Some("⌘1"));
        assert_eq!(hint_mac("go.later").as_deref(), Some("⌘2"));
        assert_eq!(hint_mac("go.records").as_deref(), Some("⌘3"));
        assert_eq!(hint_mac("go.newsletters").as_deref(), Some("⌘4"));
        assert_eq!(hint_mac("go.everything_else").as_deref(), Some("⌘5"));
        assert_eq!(hint_mac("go.all_mail").as_deref(), Some("⌘6"));
        assert_eq!(hint_mac("go.done").as_deref(), Some("⌘7"));
        assert_eq!(hint_mac("go.drafts").as_deref(), Some("⌘8"));
        assert_eq!(hint_mac("go.sent").as_deref(), Some("⌘9"));
        assert_eq!(hint_mac("go.starred").as_deref(), Some("⌘0"));
        assert_eq!(hint_mac("go.home.needs_you").as_deref(), Some("G 1"));
        assert_eq!(hint_mac("app.zoom_reset").as_deref(), Some("⌥⌘0"));

        // Non-macOS platform formatting uses Ctrl/Shift/Alt + `+` joiner.
        assert_eq!(hint_other("nav.command_palette").as_deref(), Some("Ctrl+K"));
        assert_eq!(hint_other("nav.global_search").as_deref(), Some("Ctrl+Shift+F"));
        assert_eq!(hint_other("ai.new_chat").as_deref(), Some("Ctrl+Alt+N"));
        assert_eq!(hint_other("go.home").as_deref(), Some("Ctrl+1"));
        assert_eq!(hint_other("go.records").as_deref(), Some("Ctrl+3"));
        assert_eq!(hint_other("go.starred").as_deref(), Some("Ctrl+0"));
        assert_eq!(hint_other("app.zoom_reset").as_deref(), Some("Ctrl+Alt+0"));

        // Bulk command NEVER carries a single-thread keycap.
        assert_eq!(hint_mac("conv.mark_all_read"), None);

        // No command label embeds parenthetical shortcuts like "(A)" (AGENTS.md tooltip rule).
        for def in &catalog {
            assert!(
                !def.label.contains("(A)")
                    && !def.label.contains("(C)")
                    && !def.label.contains("(E)")
                    && !def.label.contains("(⌘"),
                "label `{}` must not embed shortcut text",
                def.label
            );
            // All Rune row keys must be free of `/` path separators.
            assert!(!def.row_key().contains('/'), "row key contains `/`: {}", def.row_key());
        }
    }

    #[test]
    fn move_to_and_toggle_summary_never_collide_on_v_shortcut() {
        // In ThreadReader: `V` belongs to Toggle Summary / Full; Move to… does not claim `V`.
        let reader_cat = build_catalog(&open_thread_ctx());
        let summary_v = reader_cat
            .iter()
            .find(|c| c.id == "conv.toggle_summary")
            .unwrap()
            .shortcut_hint_for(ShortcutPlatform::Mac);
        let move_in_reader = reader_cat
            .iter()
            .find(|c| c.id == "conv.move")
            .unwrap()
            .shortcut_hint_for(ShortcutPlatform::Mac);
        assert_eq!(summary_v.as_deref(), Some("V"));
        assert_ne!(move_in_reader.as_deref(), Some("V"));

        // In ThreadList: Toggle Summary / Full is absent, and Move to… holds `V`.
        let list_cat = build_catalog(&CommandContext::with_cursor_thread(Key::new("a", "1")));
        let move_in_list = list_cat
            .iter()
            .find(|c| c.id == "conv.move")
            .unwrap()
            .shortcut_hint_for(ShortcutPlatform::Mac);
        assert_eq!(move_in_list.as_deref(), Some("V"));
    }

    // -------------------------------------------------------------------------
    // 4. 4-Tier Fuzzy Scoring, Accent Folding & Match Spans
    // -------------------------------------------------------------------------

    #[test]
    fn four_tier_scoring_order_exact_prefix_word_boundary_subsequence() {
        let ctx = open_thread_ctx();
        let catalog = build_catalog(&ctx);
        let by_id = |id: &str| catalog.iter().find(|c| c.id == id).unwrap();

        // Tier 0: Exact label match
        let exact = score_command(by_id("conv.snooze"), "remind me", false, &ctx, None).unwrap();
        assert_eq!(exact.tier, MatchTier::Exact);
        assert!(exact.exact_label);
        assert!(exact.is_strong);
        assert_eq!(exact.match_spans, vec![0..9]);

        // Tier 1: Prefix match
        let prefix = score_command(by_id("conv.archive"), "mark", false, &ctx, None).unwrap();
        assert_eq!(prefix.tier, MatchTier::Prefix);
        assert!(!prefix.exact_label);
        assert!(prefix.is_strong);
        assert_eq!(prefix.match_spans, vec![0..4]);

        // Tier 2: WordBoundary (word start & initials)
        let wb_word = score_command(by_id("go.records"), "receipts", false, &ctx, None).unwrap();
        assert_eq!(wb_word.tier, MatchTier::WordBoundary);
        assert!(wb_word.is_strong);
        assert_eq!(&by_id("go.records").label[wb_word.match_spans[0].clone()], "Receipts");

        let wb_initials = score_command(by_id("app.shortcuts"), "ks", false, &ctx, None).unwrap();
        assert_eq!(wb_initials.tier, MatchTier::WordBoundary);
        assert!(wb_initials.is_strong);
        assert_eq!(wb_initials.match_spans.len(), 2);

        // Tier 3: Subsequence (weak — NEVER strong)
        let subseq = score_command(by_id("app.settings"), "ostg", false, &ctx, None).unwrap();
        assert_eq!(subseq.tier, MatchTier::Subsequence);
        assert!(!subseq.is_strong);

        let weak_kw = score_command(by_id("conv.move"), "file", false, &ctx, None).unwrap();
        assert_eq!(weak_kw.tier, MatchTier::Subsequence);
        assert!(!weak_kw.is_strong);

        // Verify strict monotonic score ordering without boosts.
        assert!(exact.score_points > prefix.score_points);
        assert!(prefix.score_points > wb_word.score_points);
        assert!(wb_word.score_points > subseq.score_points);
    }

    #[test]
    fn accent_folding_and_utf8_match_spans_are_char_boundary_safe() {
        let mut ctx = no_thread_ctx();
        ctx.available_labels = vec!["Café — Résumé".into()];
        let reg = CommandRegistry::new();

        let res = reg.query(&ctx, "cafe resume", false);
        let hit = res
            .commands
            .iter()
            .find(|c| c.def.label == "Go to Café — Résumé")
            .expect("should match accented label");
        assert_eq!(hit.tier, MatchTier::WordBoundary);
        assert!(!hit.match_spans.is_empty());
        for span in &hit.match_spans {
            assert!(hit.def.label.is_char_boundary(span.start));
            assert!(hit.def.label.is_char_boundary(span.end));
            assert!(span.start < span.end);
        }
        assert_eq!(&hit.def.label[hit.match_spans[0].clone()], "Café");
        assert_eq!(&hit.def.label[hit.match_spans[1].clone()], "Résumé");
    }

    // -------------------------------------------------------------------------
    // 5. Recency Boosting & Determinism Invariants
    // -------------------------------------------------------------------------

    #[test]
    fn recency_boosts_within_strong_tiers_but_never_beats_exact_label_or_promotes_weak() {
        let ctx = open_thread_ctx();
        let mut reg = CommandRegistry::new();

        // Boost `go.later`, which is about reminders too.
        reg.record_execution("go.later");
        let res = reg.query(&ctx, "remind me", false);
        assert_eq!(
            res.commands[0].def.id, "conv.snooze",
            "recency must NEVER beat an Exact label match (`Remind me`)"
        );
        assert!(res.commands[0].exact_label);

        // Boost `go.newsletters` over `go.home.new_people` when both are WordBoundary on "new"
        let mut reg2 = CommandRegistry::new();
        let baseline = reg2.query(&no_thread_ctx(), "go to n", false);
        let default_top = baseline.commands[0].def.id.clone();
        let promoted = if default_top == "go.newsletters" {
            "go.home.needs_you"
        } else {
            "go.newsletters"
        };
        reg2.record_execution(promoted);
        let boosted = reg2.query(&no_thread_ctx(), "go to n", false);
        assert_eq!(boosted.commands[0].def.id, promoted);
        assert!(boosted.commands[0].recent_boosted);

        // Recency must NEVER promote a weak keyword match ("file" -> `conv.move`) into `is_strong`.
        let mut reg3 = CommandRegistry::new();
        reg3.record_execution("conv.move");
        let file_res = reg3.query(&ctx, "file", false);
        assert!(!file_res.has_strong_command_match);
        assert_eq!(file_res.intent, QueryIntent::Search);
        assert_eq!(file_res.default_row_key.as_deref(), Some(KEY_SEARCH_ROW));
    }

    #[test]
    fn ranking_is_100_percent_deterministic_across_repeated_runs() {
        let ctx = open_thread_ctx();
        let mut reg = CommandRegistry::new();
        reg.record_execution("go.records");
        reg.record_execution("conv.archive");
        reg.record_execution("ai.open_chat");

        let queries = [
            "",
            ">",
            "> go",
            "arch",
            "go to",
            "new",
            "ai",
            "summary",
            "switch ai provider",
            "re-triage",
            "stripe",
            "from:aws billing",
            "when is the offsite?",
        ];

        for q in queries {
            let first = reg.query(&ctx, q, false);
            for _ in 0..25 {
                let again = reg.query(&ctx, q, false);
                assert_eq!(first, again, "non-deterministic result for query `{q}`");
            }
        }
    }

    #[test]
    fn recent_commands_deduplicates_and_caps_at_max_recent_commands() {
        let mut reg = CommandRegistry::new();
        for i in 0..(MAX_RECENT_COMMANDS + 10) {
            reg.record_execution(&format!("cmd.{i}"));
        }
        assert_eq!(reg.recent_commands().len(), MAX_RECENT_COMMANDS);
        assert_eq!(reg.recent_commands().front().map(String::as_str), Some("cmd.29"));

        // Re-recording an existing entry moves it to front without duplicating.
        reg.record_execution("cmd.15");
        assert_eq!(reg.recent_commands().len(), MAX_RECENT_COMMANDS);
        assert_eq!(reg.recent_commands().front().map(String::as_str), Some("cmd.15"));
        assert_eq!(
            reg.recent_commands().iter().filter(|id| *id == "cmd.15").count(),
            1
        );
    }

    // -------------------------------------------------------------------------
    // 6. `>` Command-Only Mode
    // -------------------------------------------------------------------------

    #[test]
    fn greater_than_prefix_enters_commands_only_mode_and_hides_search_and_ask() {
        let ctx = open_thread_ctx();
        let reg = CommandRegistry::new();

        // Bare `>` shows up to COMMANDS_ONLY_LIMIT commands and hides Search/Ask/Emails.
        let bare = reg.query(&ctx, ">", false);
        assert_eq!(bare.mode, PaletteMode::CommandsOnly);
        assert_eq!(bare.intent, QueryIntent::CommandsOnly);
        assert!(!bare.show_search_row);
        assert!(!bare.show_ask_row);
        assert!(!bare.show_email_hits);
        assert_eq!(bare.commands.len(), COMMANDS_ONLY_LIMIT);
        assert_eq!(
            bare.default_row_key.as_deref(),
            Some(bare.commands[0].row_key.as_str())
        );

        // `> arch` highlights Mark done (once called Archive) even if query has leading/trailing spaces.
        let arch = reg.query(&ctx, "  >   arch  ", false);
        assert_eq!(arch.mode, PaletteMode::CommandsOnly);
        assert_eq!(arch.effective_query, "arch");
        assert_eq!(arch.commands[0].def.id, "conv.archive");
        assert_eq!(
            reg.resolve_submit(&arch, arch.default_row_key.as_deref(), SubmitMode::Default),
            SubmitDecision::ExecuteCommand {
                command_id: "conv.archive".into(),
                action: CommandAction::Archive,
                verb_to_latch: None,
            }
        );

        // `> ollama` unlocks parameterized AI provider switch directly!
        let ollama = reg.query(&ctx, "> ollama", false);
        assert_eq!(ollama.mode, PaletteMode::CommandsOnly);
        assert!(
            ollama
                .commands
                .iter()
                .any(|c| c.def.action == CommandAction::SwitchAiProvider(AiProviderId::Ollama))
        );

        // Even a question mark inside `>` stays CommandsOnly!
        let q = reg.query(&ctx, "> what?", false);
        assert_eq!(q.intent, QueryIntent::CommandsOnly);
        assert!(!q.show_ask_row);
    }

    // -------------------------------------------------------------------------
    // 7. Zero Ambiguity with Enter -> Ask AI (Wave 4C Acceptance Matrix)
    // -------------------------------------------------------------------------

    #[test]
    fn wave_4c_acceptance_enter_routing_zero_ambiguity() {
        let ctx = open_thread_ctx();
        let reg = CommandRegistry::new();

        // #1: `arch` + Enter -> Mark done (CommandMatch, NO Ask AI)
        let r1 = reg.query(&ctx, "arch", false);
        assert_eq!(r1.intent, QueryIntent::CommandMatch);
        assert_eq!(r1.commands[0].def.id, "conv.archive");
        assert_eq!(
            reg.resolve_submit(&r1, r1.default_row_key.as_deref(), SubmitMode::Default),
            SubmitDecision::ExecuteCommand {
                command_id: "conv.archive".into(),
                action: CommandAction::Archive,
                verb_to_latch: None,
            }
        );

        // #2: `ks` + Enter -> Keyboard shortcuts (WordBoundary initials, NO Ask AI)
        let r2 = reg.query(&ctx, "ks", false);
        assert_eq!(r2.intent, QueryIntent::CommandMatch);
        assert_eq!(r2.commands[0].def.id, "app.shortcuts");
        assert_eq!(
            reg.resolve_submit(&r2, r2.default_row_key.as_deref(), SubmitMode::Default),
            SubmitDecision::ExecuteCommand {
                command_id: "app.shortcuts".into(),
                action: CommandAction::KeyboardShortcuts,
                verb_to_latch: None,
            }
        );

        // #3: `stripe` + Enter (with local hits) -> Search, NEVER Ask AI
        let r3 = reg.query(&ctx, "stripe", false);
        assert_eq!(r3.intent, QueryIntent::Search);
        assert_eq!(r3.default_row_key.as_deref(), Some(KEY_SEARCH_ROW));
        assert_eq!(
            reg.resolve_submit(&r3, r3.default_row_key.as_deref(), SubmitMode::Default),
            SubmitDecision::Search {
                query: "stripe".into(),
            }
        );

        // #3b: `stripe invoice` (2 words) + Enter -> Search, NEVER Ask AI
        let r3b = reg.query(&ctx, "stripe invoice", false);
        assert_eq!(r3b.intent, QueryIntent::Search);
        assert_eq!(r3b.default_row_key.as_deref(), Some(KEY_SEARCH_ROW));

        // #4: `from:aws billing` + Enter -> SearchOperator, NEVER Ask AI
        let r4 = reg.query(&ctx, "from:aws billing", false);
        assert_eq!(r4.intent, QueryIntent::SearchOperator);
        assert_eq!(r4.default_row_key.as_deref(), Some(KEY_SEARCH_ROW));
        assert_eq!(
            reg.resolve_submit(&r4, r4.default_row_key.as_deref(), SubmitMode::Default),
            SubmitDecision::Search {
                query: "from:aws billing".into(),
            }
        );

        // #4b: `from:maya did she approve?` (`?` overrides operator) -> Ask AI
        let r4b = reg.query(&ctx, "from:maya did she approve?", false);
        assert_eq!(r4b.intent, QueryIntent::AskAi);
        assert_eq!(r4b.default_row_key.as_deref(), Some(KEY_ASK_ROW));

        // #5: `when is the offsite?` + Enter -> Ask AI
        let r5 = reg.query(&ctx, "when is the offsite?", false);
        assert_eq!(r5.intent, QueryIntent::AskAi);
        assert_eq!(r5.default_row_key.as_deref(), Some(KEY_ASK_ROW));
        assert_eq!(
            reg.resolve_submit(&r5, r5.default_row_key.as_deref(), SubmitMode::Default),
            SubmitDecision::AskAi {
                query: "when is the offsite?".into(),
            }
        );

        // #5b: Natural-language imperative (`summarize unread from this morning`) -> Ask AI
        let r5b = reg.query(&ctx, "summarize unread from this morning", false);
        assert_eq!(r5b.intent, QueryIntent::AskAi);
        assert_eq!(r5b.default_row_key.as_deref(), Some(KEY_ASK_ROW));

        // #5c: 4+ word phrase (`q4 launch budget review notes`) -> Ask AI
        let r5c = reg.query(&ctx, "q4 launch budget review notes", false);
        assert_eq!(r5c.intent, QueryIntent::AskAi);
        assert_eq!(r5c.default_row_key.as_deref(), Some(KEY_ASK_ROW));

        // #5d: Zero local hits fallback (`xyzzy999`) -> Ask AI
        let r5d = reg.query(&ctx, "xyzzy999", true);
        assert_eq!(r5d.intent, QueryIntent::AskAi);
        assert_eq!(r5d.default_row_key.as_deref(), Some(KEY_ASK_ROW));

        // #6: Modifier chords override default highlight deterministically
        assert_eq!(
            reg.resolve_submit(&r3, r3.default_row_key.as_deref(), SubmitMode::ForceAskAi),
            SubmitDecision::AskAi {
                query: "stripe".into(),
            }
        );
        assert_eq!(
            reg.resolve_submit(&r5, r5.default_row_key.as_deref(), SubmitMode::ForceSearch),
            SubmitDecision::Search {
                query: "when is the offsite?".into(),
            }
        );

        // #7: `file` + Enter -> Search, NOT "Move to…" or "Go to Attachments"!
        let r7 = reg.query(&ctx, "file", false);
        assert_eq!(r7.intent, QueryIntent::Search);
        assert_eq!(r7.default_row_key.as_deref(), Some(KEY_SEARCH_ROW));
        assert_eq!(
            reg.resolve_submit(&r7, r7.default_row_key.as_deref(), SubmitMode::Default),
            SubmitDecision::Search {
                query: "file".into(),
            }
        );

        // #7b: `tag` + Enter -> Search, NOT "Label as…"
        let r7b = reg.query(&ctx, "tag", false);
        assert_eq!(r7b.intent, QueryIntent::Search);
        assert_eq!(r7b.default_row_key.as_deref(), Some(KEY_SEARCH_ROW));
    }

    #[test]
    fn exact_commands_starting_with_ai_lead_words_never_misroute_to_ask_ai() {
        let ctx = open_thread_ctx();
        let reg = CommandRegistry::new();

        for (query, expected_id) in [
            ("reply all", "conv.reply_all"),
            ("draft reply with ai", "ai.draft_reply"),
            ("find in conversation", "conv.find_in_thread"),
            ("clean up inbox", "nav.cleanup"),
            ("why is this here", "conv.triage_why"),
            ("ask ai about current thread", "ai.ask_current_thread"),
            ("toggle summary / full", "conv.toggle_summary"),
            ("summary / full", "conv.toggle_summary"),
            ("re-triage inbox", "ai.retriage_inbox"),
            ("open ai settings", "ai.settings"),
            ("switch ai provider", "ai.switch_provider"),
            ("mark all read", "conv.mark_all_read"),
            ("unsubscribe", "conv.unsubscribe"),
            ("new email", "compose.new"),
        ] {
            let res = reg.query(&ctx, query, false);
            assert_eq!(
                res.intent,
                QueryIntent::CommandMatch,
                "query `{query}` must route to CommandMatch, not AskAi"
            );
            assert_eq!(
                res.commands[0].def.id, expected_id,
                "query `{query}` expected top command `{expected_id}`"
            );
        }
    }

    // -------------------------------------------------------------------------
    // 8. Verb-Prefix Safety Guard, Destructive Confirm & Stable Cursor
    // -------------------------------------------------------------------------

    #[test]
    fn parameterized_mutation_and_provider_commands_respect_verb_prefix_guard() {
        let mut ctx = open_thread_ctx();
        ctx.available_labels = vec!["Projects".into()];
        let reg = CommandRegistry::new();

        // Typing "Projects" navigates to `Go to Projects`, NEVER `Move to Projects` or `Label as Projects`.
        let proj = reg.query(&ctx, "Projects", false);
        assert_eq!(proj.commands[0].def.id, "go.label.projects");
        assert!(proj.commands.iter().all(|c| c.def.id != "conv.move.projects"));
        assert!(proj.commands.iter().all(|c| c.def.id != "conv.label.projects"));

        // Typing "move projects" unlocks `Move to Projects`.
        let move_proj = reg.query(&ctx, "move projects", false);
        assert_eq!(move_proj.commands[0].def.id, "conv.move.projects");

        // Typing "openai" searches emails for "openai", NEVER silently switches AI provider!
        let openai = reg.query(&ctx, "openai", false);
        assert_eq!(openai.intent, QueryIntent::Search);
        assert_eq!(openai.default_row_key.as_deref(), Some(KEY_SEARCH_ROW));

        // Typing "switch provider anthropic" or latching `VERB_SWITCH_AI_PROVIDER` selects Anthropic.
        let sw = reg.query(&ctx, "switch provider anthropic", false);
        assert_eq!(sw.commands[0].def.id, "ai.switch_provider.anthropic");
        assert_eq!(
            sw.commands[0].def.action,
            CommandAction::SwitchAiProvider(AiProviderId::Anthropic)
        );

        let mut verb_ctx = open_thread_ctx();
        verb_ctx.active_verb = Some(VERB_SWITCH_AI_PROVIDER.into());
        let verb_res = reg.query(&verb_ctx, "ollama", false);
        assert_eq!(verb_res.mode, PaletteMode::VerbMode(VERB_SWITCH_AI_PROVIDER.into()));
        assert!(!verb_res.show_ask_row);
        assert_eq!(verb_res.commands[0].def.id, "ai.switch_provider.ollama");
    }

    #[test]
    fn destructive_and_bulk_commands_require_inline_confirmation_on_enter() {
        let ctx = open_thread_ctx();
        let reg = CommandRegistry::new();

        for query in ["delete", "unsubscribe", "mark all read", "report spam"] {
            let res = reg.query(&ctx, query, false);
            assert_eq!(res.intent, QueryIntent::CommandMatch);
            let decision =
                reg.resolve_submit(&res, res.default_row_key.as_deref(), SubmitMode::Default);
            assert!(
                matches!(decision, SubmitDecision::ConfirmCommand { .. }),
                "command `{query}` must require inline confirmation, got {decision:?}"
            );
        }

        // Single-thread reversible actions execute directly without confirm.
        let snooze = reg.query(&ctx, "snooze", false);
        assert!(matches!(
            reg.resolve_submit(&snooze, snooze.default_row_key.as_deref(), SubmitMode::Default),
            SubmitDecision::ExecuteCommand {
                verb_to_latch: Some(VERB_REMIND),
                ..
            }
        ));
    }

    #[test]
    fn key_based_cursor_reconciliation_survives_async_email_splices() {
        let ctx = open_thread_ctx();
        let reg = CommandRegistry::new();

        let res = reg.query(&ctx, "stripe", false);
        let mut active = res.default_row_key.clone();
        let mut user_moved = false;
        assert_eq!(active.as_deref(), Some(KEY_SEARCH_ROW));
        assert!(!user_moved);

        // User arrows down onto an explicit row (`user_moved = true`).
        active = Some(KEY_ASK_ROW.to_owned());
        user_moved = true;

        // Async email rows arrive and splice into visible_row_keys ahead/after.
        let visible = vec![
            KEY_SEARCH_ROW.to_owned(),
            "unified-mail-acct_1".to_owned(),
            "unified-mail-acct_2".to_owned(),
            KEY_ASK_ROW.to_owned(),
        ];
        reconcile_active_key(&mut active, &mut user_moved, &visible, &res);
        assert_eq!(active.as_deref(), Some(KEY_ASK_ROW));
        assert!(user_moved);

        // If the user's selected row vanishes, cursor falls back to deterministic default (not index N).
        active = Some("unified-mail-vanished".to_owned());
        reconcile_active_key(&mut active, &mut user_moved, &visible, &res);
        assert_eq!(active.as_deref(), Some(KEY_SEARCH_ROW));
        assert!(!user_moved);
    }

    #[test]
    fn vanished_active_key_on_submit_falls_back_to_deterministic_default() {
        let ctx = open_thread_ctx();
        let reg = CommandRegistry::new();
        let res = reg.query(&ctx, "stripe", false);

        let decision = reg.resolve_submit(&res, Some("unified-cmd-nonexistent"), SubmitMode::Default);
        assert_eq!(
            decision,
            SubmitDecision::Search {
                query: "stripe".into(),
            }
        );
    }

    #[test]
    fn all_command_ids_and_go_chords_are_unique_in_every_context() {
        for ctx in [
            no_thread_ctx(),
            open_thread_ctx(),
            CommandContext::with_cursor_thread(Key::new("a", "1")),
            CommandContext {
                composing: true,
                composing_new: true,
                ai_streaming: true,
                ..no_thread_ctx()
            },
        ] {
            let catalog = build_catalog(&ctx);
            let mut seen_ids = HashSet::new();
            let mut seen_go_suffixes = HashSet::new();
            for def in &catalog {
                assert!(seen_ids.insert(def.id.clone()), "duplicate command id `{}`", def.id);
                if let Some(ShortcutHint {
                    primary: ShortcutKind::Sequence { first: "G", second },
                    ..
                }) = def.shortcut
                {
                    assert!(
                        seen_go_suffixes.insert(second),
                        "duplicate Go-to chord `G {second}` on `{}`",
                        def.id
                    );
                }
            }
        }
    }

    #[test]
    fn read_only_and_multi_select_and_composing_contexts_gate_accurately() {
        // Read-only account hides mutating thread actions.
        let ro = CommandContext {
            can_archive: false,
            can_trash: false,
            can_star: false,
            can_read: false,
            can_label: false,
            can_move: false,
            can_remind: false,
            can_send: false,
            ..open_thread_ctx()
        };
        let ro_ids: HashSet<String> = build_catalog(&ro).into_iter().map(|c| c.id).collect();
        for forbidden in [
            "conv.archive",
            "conv.delete",
            "conv.toggle_star",
            "conv.toggle_read",
            "conv.label",
            "conv.move",
            "conv.snooze",
            "conv.reply",
            "conv.reply_all",
            "conv.forward",
        ] {
            assert!(!ro_ids.contains(forbidden), "read-only account must hide `{forbidden}`");
        }
        // Read-only reader actions stay available.
        assert!(ro_ids.contains("conv.toggle_summary"));
        assert!(ro_ids.contains("ai.ask_current_thread"));

        // Multi-select hides single-thread-only replies but keeps bulk-safe actions.
        let multi = CommandContext {
            picked_count: 4,
            ..CommandContext::with_cursor_thread(Key::new("a", "1"))
        };
        let multi_ids: HashSet<String> = build_catalog(&multi).into_iter().map(|c| c.id).collect();
        assert!(!multi_ids.contains("conv.reply"));
        assert!(!multi_ids.contains("conv.reply_all"));
        assert!(!multi_ids.contains("conv.forward"));
        assert!(multi_ids.contains("conv.archive"));
        assert!(multi_ids.contains("conv.delete"));

        // Standalone compose hides underlying thread actions so keys cannot mutate hidden rows.
        let comp = CommandContext {
            composing: true,
            composing_new: true,
            ..open_thread_ctx()
        };
        let comp_ids: HashSet<String> = build_catalog(&comp).into_iter().map(|c| c.id).collect();
        assert!(comp_ids.contains("compose.send"));
        assert!(comp_ids.contains("compose.discard"));
        assert!(!comp_ids.contains("conv.archive"));
        assert!(!comp_ids.contains("conv.delete"));
    }

    #[test]
    fn explicit_row_submissions_email_show_all_server_and_gt_force_ask() {
        let ctx = open_thread_ctx();
        let reg = CommandRegistry::new();

        let hybrid = reg.query(&ctx, "stripe", false);
        assert_eq!(
            reg.resolve_submit(&hybrid, Some("unified-mail-acct_99"), SubmitMode::Default),
            SubmitDecision::OpenEmailRow {
                row_key: "unified-mail-acct_99".into(),
            }
        );
        assert_eq!(
            reg.resolve_submit(&hybrid, Some(KEY_SHOW_ALL_ROW), SubmitMode::Default),
            SubmitDecision::ShowAllResults {
                query: "stripe".into(),
            }
        );
        assert_eq!(
            reg.resolve_submit(&hybrid, Some(KEY_SEARCH_SERVER_ROW), SubmitMode::Default),
            SubmitDecision::SearchServer {
                query: "stripe".into(),
            }
        );

        // In `>` mode: `⌘↵` strips `>` on non-empty remainder and no-ops on bare `>`.
        let gt_nonempty = reg.query(&ctx, "> archive", false);
        assert_eq!(
            reg.resolve_submit(&gt_nonempty, None, SubmitMode::ForceAskAi),
            SubmitDecision::AskAi {
                query: "archive".into(),
            }
        );
        let gt_empty = reg.query(&ctx, ">", false);
        assert_eq!(
            reg.resolve_submit(&gt_empty, None, SubmitMode::ForceAskAi),
            SubmitDecision::NoOp
        );
    }

    #[test]
    fn copy_helpers_match_wave_4c_specification() {
        assert_eq!(PLACEHOLDER_TEXT, "Search mail, run a command, or ask");
        assert_eq!(search_row_label("  stripe "), "Search mail for “stripe”");
        assert_eq!(ask_row_label("when is the offsite?"), "Ask “when is the offsite?”");
        assert_eq!(
            no_local_hits_hint("xyz"),
            crate::keys::here("No mail matches “xyz”. ⌘↵ to ask instead.")
        );
    }

    #[test]
    fn common_search_keywords_never_hijack_enter_over_search() {
        let reg = CommandRegistry::new();
        for ctx in [open_thread_ctx(), no_thread_ctx()] {
            for search_term in [
                "stripe",
                "stripe invoice",
                "invoice",
                "file",
                "tag",
                "openai",
                "anthropic",
                "gemini",
                "maya chen",
                "q4 budget",
            ] {
                let res = reg.query(&ctx, search_term, false);
                assert_eq!(
                    res.intent,
                    QueryIntent::Search,
                    "search keyword `{search_term}` must stay Search, not {:?}",
                    res.intent
                );
                assert_eq!(
                    res.default_row_key.as_deref(),
                    Some(KEY_SEARCH_ROW),
                    "search keyword `{search_term}` must default Enter to KEY_SEARCH_ROW"
                );
            }
        }
    }

    #[test]
    fn all_home_sections_and_buckets_are_directly_reachable_by_name() {
        let ctx = no_thread_ctx();
        let reg = CommandRegistry::new();
        for (query, expected_id) in [
            ("needs you", "go.home.needs_you"),
            ("updates", "go.home.updates"),
            ("new people", "go.home.new_people"),
            ("waiting on", "go.home.waiting_on"),
            ("receipts", "go.records"),
            ("receipts & records", "go.records"),
            ("newsletters", "go.newsletters"),
            ("other", "go.everything_else"),
            ("everything else", "go.everything_else"),
            ("later", "go.later"),
            ("go to files", "go.files"),
        ] {
            let res = reg.query(&ctx, query, false);
            assert_eq!(res.intent, QueryIntent::CommandMatch, "query `{query}`");
            assert_eq!(res.commands[0].def.id, expected_id, "query `{query}`");
        }
    }
}
