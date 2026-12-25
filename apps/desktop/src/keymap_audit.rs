//! Zero-collision Aplos Mail keyboard specification and conflict detector.
//!
//! Pure data table + static verification harness covering every shortcut across Aplos's five
//! interaction contexts (`Global`, `ThreadList`, `ThreadReader`, `UnifiedSidebar`, `Compose`),
//! all `G <key>` navigation chords, macOS reserved chords, and the deterministic 8-step `Esc`
//! unwind stack.

use std::fmt;

/// Interaction context in which a keyboard shortcut is active.
///
/// `Global` overlaps every other context; the four surface-specific contexts (`ThreadList`,
/// `ThreadReader`, `UnifiedSidebar`, `Compose`) are mutually disjoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Context {
    Global,
    ThreadList,
    ThreadReader,
    UnifiedSidebar,
    Compose,
}

/// Returns `true` when two contexts can be active simultaneously and therefore cannot share a
/// shortcut without colliding.
pub const fn contexts_overlap(a: Context, b: Context) -> bool {
    matches!((a, b), (Context::Global, _) | (_, Context::Global)) || (a as u8 == b as u8)
}

/// Platform-neutral key code for Aplos shortcut auditing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyCode {
    Char(char),
    Enter,
    Escape,
    Tab,
    Up,
    Down,
    Left,
    Right,
    Delete,
    Backspace,
    F6,
}

impl KeyCode {
    const fn normalized(self) -> Self {
        match self {
            KeyCode::Char(c) => KeyCode::Char(c.to_ascii_lowercase()),
            other => other,
        }
    }
}

/// A single keystroke with primary (`Cmd` on macOS / `Ctrl` elsewhere), `Shift`, and `Opt`/`Alt`
/// modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Shortcut {
    pub primary: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: KeyCode,
}

impl Shortcut {
    pub const fn plain(key: KeyCode) -> Self {
        Self {
            primary: false,
            shift: false,
            alt: false,
            key: key.normalized(),
        }
    }

    pub const fn shift(key: KeyCode) -> Self {
        Self {
            primary: false,
            shift: true,
            alt: false,
            key: key.normalized(),
        }
    }

    pub const fn cmd(key: KeyCode) -> Self {
        Self {
            primary: true,
            shift: false,
            alt: false,
            key: key.normalized(),
        }
    }

    pub const fn cmd_shift(key: KeyCode) -> Self {
        Self {
            primary: true,
            shift: true,
            alt: false,
            key: key.normalized(),
        }
    }

    pub const fn opt_cmd(key: KeyCode) -> Self {
        Self {
            primary: true,
            shift: false,
            alt: true,
            key: key.normalized(),
        }
    }

    pub const fn normalized(self) -> Self {
        Self {
            key: self.key.normalized(),
            ..self
        }
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.alt {
            f.write_str("Opt+")?;
        }
        if self.primary {
            f.write_str("Cmd+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        match self.key {
            KeyCode::Char(c) => write!(f, "{}", c.to_ascii_uppercase()),
            KeyCode::Enter => f.write_str("Enter"),
            KeyCode::Escape => f.write_str("Esc"),
            KeyCode::Tab => f.write_str("Tab"),
            KeyCode::Up => f.write_str("Up"),
            KeyCode::Down => f.write_str("Down"),
            KeyCode::Left => f.write_str("Left"),
            KeyCode::Right => f.write_str("Right"),
            KeyCode::Delete => f.write_str("Delete"),
            KeyCode::Backspace => f.write_str("Backspace"),
            KeyCode::F6 => f.write_str("F6"),
        }
    }
}

/// One shortcut binding entry in the canonical Aplos keymap table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub command_id: &'static str,
    pub label: &'static str,
    pub context: Context,
    pub shortcut: Shortcut,
}

/// One two-key `G <suffix>` navigation chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GoChord {
    pub suffix: char,
    pub command_id: &'static str,
    pub destination: &'static str,
}

/// One layer in Aplos's deterministic 8-step `Esc` unwind order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EscLayer {
    AbortAiStream,
    CloseInlinePopover,
    CloseModalOverlay,
    BlurOrCollapseSidebar,
    SaveAndCloseComposer,
    CloseFindOrSearch,
    CancelPendingGoChord,
    BackOrClearSelection,
}

/// Ordered entry in [`ESC_UNWIND_ORDER`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EscStep {
    pub priority: u8,
    pub layer: EscLayer,
    pub description: &'static str,
}

/// Collision between two bindings whose contexts overlap on the same shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub first: Binding,
    pub second: Binding,
}

/// Collision between two `G <suffix>` chords sharing the same suffix key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GoChordConflict {
    pub suffix: char,
    pub first: &'static str,
    pub second: &'static str,
}

/// Collision between an app binding and a macOS-reserved system shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OsReservedConflict {
    pub binding: Binding,
    pub os_action: &'static str,
}

const fn b(
    command_id: &'static str,
    label: &'static str,
    context: Context,
    shortcut: Shortcut,
) -> Binding {
    Binding {
        command_id,
        label,
        context,
        shortcut: shortcut.normalized(),
    }
}

/// Canonical Aplos Mail shortcut table audited for zero collisions across all 5 contexts.
pub const APLOS_BINDINGS: &[Binding] = &[
    // --- Global ---
    b(
        "unified_palette",
        "Unified Search, Commands & Ask",
        Context::Global,
        Shortcut::cmd(KeyCode::Char('k')),
    ),
    b(
        "global_search",
        "Global Search",
        Context::Global,
        Shortcut::cmd_shift(KeyCode::Char('f')),
    ),
    b(
        "toggle_ai_sidebar",
        "Toggle AI Chat Sidebar",
        Context::Global,
        Shortcut::cmd(KeyCode::Char('l')),
    ),
    b(
        "toggle_ai_sidebar",
        "Toggle AI Chat Sidebar (alias)",
        Context::Global,
        Shortcut::cmd_shift(KeyCode::Char('l')),
    ),
    b(
        "toggle_ai_sidebar",
        "Toggle AI Chat Sidebar (alias)",
        Context::Global,
        Shortcut::cmd_shift(KeyCode::Char('k')),
    ),
    b(
        "new_ai_chat",
        "New AI Chat",
        Context::Global,
        Shortcut::opt_cmd(KeyCode::Char('n')),
    ),
    b(
        "new_message",
        "New message",
        Context::Global,
        Shortcut::cmd(KeyCode::Char('n')),
    ),
    b(
        "toggle_nav_sidebar",
        "Toggle navigation sidebar",
        Context::Global,
        Shortcut::cmd(KeyCode::Char('\\')),
    ),
    b(
        "open_settings",
        "Open settings",
        Context::Global,
        Shortcut::cmd(KeyCode::Char(',')),
    ),
    b(
        "check_mail",
        "Check for new mail",
        Context::Global,
        Shortcut::cmd_shift(KeyCode::Char('n')),
    ),
    b(
        "zoom_in",
        "Zoom in",
        Context::Global,
        Shortcut::cmd(KeyCode::Char('=')),
    ),
    b(
        "zoom_out",
        "Zoom out",
        Context::Global,
        Shortcut::cmd(KeyCode::Char('-')),
    ),
    b(
        "zoom_reset",
        "Reset zoom",
        Context::Global,
        Shortcut::opt_cmd(KeyCode::Char('0')),
    ),
    b(
        "cycle_pane_focus",
        "Cycle pane focus",
        Context::Global,
        Shortcut::plain(KeyCode::F6),
    ),
    // --- ThreadList ---
    b(
        "list_search",
        "Search in list",
        Context::ThreadList,
        Shortcut::cmd(KeyCode::Char('f')),
    ),
    b(
        "quick_search",
        "Quick search mail",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('/')),
    ),
    b(
        "row_primary_action",
        "Run primary suggested action",
        Context::ThreadList,
        Shortcut::cmd(KeyCode::Enter),
    ),
    b(
        "row_secondary_action",
        "Run secondary suggested action",
        Context::ThreadList,
        Shortcut::cmd_shift(KeyCode::Enter),
    ),
    b(
        "next_thread",
        "Next conversation",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('j')),
    ),
    b(
        "next_thread",
        "Next conversation",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Down),
    ),
    b(
        "prev_thread",
        "Previous conversation",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('k')),
    ),
    b(
        "prev_thread",
        "Previous conversation",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Up),
    ),
    b(
        "first_thread",
        "First conversation",
        Context::ThreadList,
        Shortcut::cmd(KeyCode::Up),
    ),
    b(
        "last_thread",
        "Last conversation",
        Context::ThreadList,
        Shortcut::cmd(KeyCode::Down),
    ),
    b(
        "open_thread",
        "Open conversation",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Enter),
    ),
    b(
        "open_thread",
        "Open conversation",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('o')),
    ),
    b(
        "next_section",
        "Next Home section",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Tab),
    ),
    b(
        "prev_section",
        "Previous Home section",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Tab),
    ),
    b(
        "home_section_all",
        "All Home",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('0')),
    ),
    b(
        "home_section_1",
        "Needs you",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('1')),
    ),
    b(
        "home_section_2",
        "Updates",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('2')),
    ),
    b(
        "home_section_3",
        "New people",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('3')),
    ),
    b(
        "home_section_4",
        "Waiting on",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('4')),
    ),
    b(
        "compose",
        "New message",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('c')),
    ),
    b(
        "reply",
        "Reply",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('r')),
    ),
    b(
        "reply_all",
        "Reply all",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('a')),
    ),
    b(
        "forward",
        "Forward",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('f')),
    ),
    b(
        "archive",
        "Mark done",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('e')),
    ),
    b(
        "unarchive",
        "Move to inbox",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Char('e')),
    ),
    b(
        "remind",
        "Remind me",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('h')),
    ),
    b(
        "triage_move",
        "Move to section / bucket",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('t')),
    ),
    b(
        "triage_why",
        "Why it's here",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Char('t')),
    ),
    b(
        "delete",
        "Delete",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('#')),
    ),
    b(
        "delete",
        "Delete",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Delete),
    ),
    b(
        "delete",
        "Delete",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Backspace),
    ),
    b(
        "spam",
        "Report spam",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('!')),
    ),
    b(
        "star",
        "Star / Unstar",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('s')),
    ),
    b(
        "toggle_read",
        "Mark read / unread",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('u')),
    ),
    b(
        "pin",
        "Pin / Unpin",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('p')),
    ),
    b(
        "watch",
        "Watch / Stop watching",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('w')),
    ),
    b(
        "mute",
        "Mute conversation",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Char('m')),
    ),
    b(
        "row_action",
        "Press the button of the row you moved to",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Enter),
    ),
    b(
        "not_needed",
        "Doesn't need me",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('-')),
    ),
    b(
        "label",
        "Label",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('l')),
    ),
    b(
        "move_folder",
        "Move to folder",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('v')),
    ),
    b(
        "remove_label",
        "Remove current label",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('y')),
    ),
    b(
        "undo",
        "Undo",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('z')),
    ),
    b(
        "undo",
        "Undo",
        Context::ThreadList,
        Shortcut::cmd(KeyCode::Char('z')),
    ),
    b(
        "redo",
        "Redo",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Char('z')),
    ),
    b(
        "redo",
        "Redo",
        Context::ThreadList,
        Shortcut::cmd_shift(KeyCode::Char('z')),
    ),
    b(
        "pick",
        "Select conversation",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('x')),
    ),
    b(
        "extend_pick_down",
        "Extend selection down",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Char('j')),
    ),
    b(
        "extend_pick_down",
        "Extend selection down",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Down),
    ),
    b(
        "extend_pick_up",
        "Extend selection up",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Char('k')),
    ),
    b(
        "extend_pick_up",
        "Extend selection up",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Up),
    ),
    b(
        "select_all",
        "Select all conversations",
        Context::ThreadList,
        Shortcut::cmd(KeyCode::Char('a')),
    ),
    b(
        "filter_unread",
        "Filter unread",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Char('u')),
    ),
    b(
        "filter_starred",
        "Filter starred",
        Context::ThreadList,
        Shortcut::shift(KeyCode::Char('s')),
    ),
    b(
        "shortcuts_help",
        "Keyboard shortcuts",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('?')),
    ),
    b(
        "toggle_folders_drawer",
        "Toggle folders drawer",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Left),
    ),
    b(
        "go_prefix",
        "Go-to chord prefix",
        Context::ThreadList,
        Shortcut::plain(KeyCode::Char('g')),
    ),
    // --- ThreadReader ---
    b(
        "find_in_thread",
        "Find in conversation",
        Context::ThreadReader,
        Shortcut::cmd(KeyCode::Char('f')),
    ),
    b(
        "reader_primary_action",
        "Press the row's button",
        Context::ThreadReader,
        Shortcut::cmd(KeyCode::Enter),
    ),
    b(
        "toggle_summary",
        "Toggle Summary / Full",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('v')),
    ),
    b(
        "toggle_summary",
        "Toggle Summary / Full (alias)",
        Context::ThreadReader,
        Shortcut::shift(KeyCode::Char('o')),
    ),
    b(
        "star",
        "Star / Unstar",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('s')),
    ),
    b(
        "reply",
        "Reply",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('r')),
    ),
    b(
        "reply_all",
        "Reply all",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('a')),
    ),
    b(
        "forward",
        "Forward",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('f')),
    ),
    b(
        "compose",
        "New message",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('c')),
    ),
    b(
        "draft_with_ai",
        "Draft with AI",
        Context::ThreadReader,
        Shortcut::cmd(KeyCode::Char('j')),
    ),
    b(
        "home_section_1",
        "Needs you",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('1')),
    ),
    b(
        "home_section_2",
        "Updates",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('2')),
    ),
    b(
        "home_section_3",
        "New people",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('3')),
    ),
    b(
        "home_section_4",
        "Waiting on",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('4')),
    ),
    b(
        "archive",
        "Mark done",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('e')),
    ),
    b(
        "unarchive",
        "Move to inbox",
        Context::ThreadReader,
        Shortcut::shift(KeyCode::Char('e')),
    ),
    b(
        "remind",
        "Remind me",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('h')),
    ),
    b(
        "triage_move",
        "Move to section / bucket",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('t')),
    ),
    b(
        "triage_why",
        "Why it's here",
        Context::ThreadReader,
        Shortcut::shift(KeyCode::Char('t')),
    ),
    b(
        "delete",
        "Delete",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('#')),
    ),
    b(
        "delete",
        "Delete",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Delete),
    ),
    b(
        "delete",
        "Delete",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Backspace),
    ),
    b(
        "spam",
        "Report spam",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('!')),
    ),
    b(
        "toggle_read",
        "Mark read / unread",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('u')),
    ),
    b(
        "pin",
        "Pin / Unpin",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('p')),
    ),
    b(
        "watch",
        "Watch / Stop watching",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('w')),
    ),
    b(
        "mute",
        "Mute conversation",
        Context::ThreadReader,
        Shortcut::shift(KeyCode::Char('m')),
    ),
    b(
        "not_needed",
        "Doesn't need me",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('-')),
    ),
    b(
        "label",
        "Label",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('l')),
    ),
    b(
        "remove_label",
        "Remove current label",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('y')),
    ),
    b(
        "undo",
        "Undo",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('z')),
    ),
    b(
        "undo",
        "Undo",
        Context::ThreadReader,
        Shortcut::cmd(KeyCode::Char('z')),
    ),
    b(
        "redo",
        "Redo",
        Context::ThreadReader,
        Shortcut::shift(KeyCode::Char('z')),
    ),
    b(
        "redo",
        "Redo",
        Context::ThreadReader,
        Shortcut::cmd_shift(KeyCode::Char('z')),
    ),
    b(
        "next_thread",
        "Next conversation",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('j')),
    ),
    b(
        "next_thread",
        "Next conversation",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Down),
    ),
    b(
        "prev_thread",
        "Previous conversation",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('k')),
    ),
    b(
        "prev_thread",
        "Previous conversation",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Up),
    ),
    b(
        "next_message",
        "Next message",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('n')),
    ),
    b(
        "prev_message",
        "Previous message",
        Context::ThreadReader,
        Shortcut::shift(KeyCode::Char('p')),
    ),
    b(
        "fold_message",
        "Expand / collapse message",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('o')),
    ),
    b(
        "quoted_text",
        "Toggle quoted text",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('q')),
    ),
    b(
        "message_details",
        "Message details",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('i')),
    ),
    b(
        "turn_original",
        "Show original message",
        Context::ThreadReader,
        Shortcut::shift(KeyCode::Char('i')),
    ),
    b(
        "copy_sender",
        "Copy sender address",
        Context::ThreadReader,
        Shortcut::shift(KeyCode::Char('c')),
    ),
    b(
        "first_new_message",
        "Jump to first unread message",
        Context::ThreadReader,
        Shortcut::shift(KeyCode::Char('n')),
    ),
    b(
        "newest_message",
        "Jump to newest message",
        Context::ThreadReader,
        Shortcut::shift(KeyCode::Char('l')),
    ),
    b(
        "open_files",
        "Open attachments",
        Context::ThreadReader,
        Shortcut::cmd(KeyCode::Char('o')),
    ),
    b(
        "unsubscribe",
        "Unsubscribe",
        Context::ThreadReader,
        Shortcut::cmd(KeyCode::Char('u')),
    ),
    b(
        "print_thread",
        "Print conversation",
        Context::ThreadReader,
        Shortcut::cmd(KeyCode::Char('p')),
    ),
    b(
        "shortcuts_help",
        "Keyboard shortcuts",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('?')),
    ),
    b(
        "go_prefix",
        "Go-to chord prefix",
        Context::ThreadReader,
        Shortcut::plain(KeyCode::Char('g')),
    ),
    // --- UnifiedSidebar ---
    b(
        "force_ask_ai",
        "Force Ask AI",
        Context::UnifiedSidebar,
        Shortcut::cmd(KeyCode::Enter),
    ),
    b(
        "sidebar_submit",
        "Submit search / Send chat message",
        Context::UnifiedSidebar,
        Shortcut::plain(KeyCode::Enter),
    ),
    b(
        "sidebar_newline",
        "Insert newline",
        Context::UnifiedSidebar,
        Shortcut::shift(KeyCode::Enter),
    ),
    b(
        "sidebar_cycle_mode",
        "Next sidebar mode / control",
        Context::UnifiedSidebar,
        Shortcut::plain(KeyCode::Tab),
    ),
    b(
        "sidebar_cycle_mode_prev",
        "Previous sidebar mode / control",
        Context::UnifiedSidebar,
        Shortcut::shift(KeyCode::Tab),
    ),
    b(
        "sidebar_prev_item",
        "Previous result / history",
        Context::UnifiedSidebar,
        Shortcut::plain(KeyCode::Up),
    ),
    b(
        "sidebar_next_item",
        "Next result / history",
        Context::UnifiedSidebar,
        Shortcut::plain(KeyCode::Down),
    ),
    b(
        "sidebar_unwind",
        "Abort stream / blur / collapse",
        Context::UnifiedSidebar,
        Shortcut::plain(KeyCode::Escape),
    ),
    // --- Compose ---
    b(
        "send_message",
        "Send message",
        Context::Compose,
        Shortcut::cmd(KeyCode::Enter),
    ),
    b(
        "send_and_archive",
        "Send & Done",
        Context::Compose,
        Shortcut::cmd_shift(KeyCode::Enter),
    ),
    b(
        "send_later",
        "Send later",
        Context::Compose,
        Shortcut::opt_cmd(KeyCode::Enter),
    ),
    b(
        "attach_file",
        "Attach file",
        Context::Compose,
        Shortcut::cmd_shift(KeyCode::Char('a')),
    ),
    b(
        "draft_with_ai",
        "Draft with AI",
        Context::Compose,
        Shortcut::cmd(KeyCode::Char('j')),
    ),
    b(
        "focus_cc",
        "Focus Cc",
        Context::Compose,
        Shortcut::cmd_shift(KeyCode::Char('c')),
    ),
    b(
        "focus_bcc",
        "Focus Bcc",
        Context::Compose,
        Shortcut::cmd_shift(KeyCode::Char('b')),
    ),
    b(
        "insert_snippet",
        "Insert snippet",
        Context::Compose,
        Shortcut::cmd(KeyCode::Char(';')),
    ),
    b(
        "save_and_close_composer",
        "Save draft & close",
        Context::Compose,
        Shortcut::plain(KeyCode::Escape),
    ),
];

/// Canonical `G <key>` navigation chords audited for 100% suffix uniqueness.
pub const APLOS_GO_CHORDS: &[GoChord] = &[
    GoChord {
        suffix: 'i',
        command_id: "go_home",
        destination: "Home",
    },
    GoChord {
        suffix: '1',
        command_id: "go_home_needs_you",
        destination: "Home: Needs you",
    },
    GoChord {
        suffix: '2',
        command_id: "go_home_updates",
        destination: "Home: Updates",
    },
    GoChord {
        suffix: '3',
        command_id: "go_home_new_people",
        destination: "Home: New people",
    },
    GoChord {
        suffix: '4',
        command_id: "go_home_waiting_on",
        destination: "Home: Waiting on",
    },
    GoChord {
        suffix: 'h',
        command_id: "go_later",
        destination: "Later",
    },
    GoChord {
        suffix: 'n',
        command_id: "go_newsletters",
        destination: "Newsletters",
    },
    GoChord {
        suffix: 'r',
        command_id: "go_records",
        destination: "Receipts & records",
    },
    GoChord {
        suffix: 'o',
        command_id: "go_everything_else",
        destination: "Other",
    },
    GoChord {
        suffix: 'a',
        command_id: "go_all_mail",
        destination: "All mail",
    },
    GoChord {
        suffix: 'e',
        command_id: "go_done",
        destination: "Done",
    },
    GoChord {
        suffix: 'd',
        command_id: "go_drafts",
        destination: "Drafts",
    },
    GoChord {
        suffix: 't',
        command_id: "go_sent",
        destination: "Sent",
    },
    GoChord {
        suffix: 's',
        command_id: "go_starred",
        destination: "Starred",
    },
    GoChord {
        suffix: '!',
        command_id: "go_spam",
        destination: "Spam",
    },
    GoChord {
        suffix: '#',
        command_id: "go_trash",
        destination: "Trash",
    },
    GoChord {
        suffix: 'l',
        command_id: "go_labels",
        destination: "Labels",
    },
    GoChord {
        suffix: 'c',
        command_id: "go_check_my_work",
        destination: "Check my work",
    },
    GoChord {
        suffix: 'f',
        command_id: "go_files",
        destination: "Files",
    },
    GoChord {
        suffix: ';',
        command_id: "go_snippets",
        destination: "Snippets",
    },
];

/// Deterministic 8-step `Esc` unwind stack: each press pops strictly the highest-priority active
/// layer.
pub const ESC_UNWIND_ORDER: [EscStep; 8] = [
    EscStep {
        priority: 1,
        layer: EscLayer::AbortAiStream,
        description: "Abort active AI stream while preserving partial output and prompt",
    },
    EscStep {
        priority: 2,
        layer: EscLayer::CloseInlinePopover,
        description: "Close active inline popover or AI confirmation card",
    },
    EscStep {
        priority: 3,
        layer: EscLayer::CloseModalOverlay,
        description: "Close Command Palette, Settings, Shortcuts, or Quick Look overlay",
    },
    EscStep {
        priority: 4,
        layer: EscLayer::BlurOrCollapseSidebar,
        description: "Blur Unified AI Sidebar input or collapse sidebar while keeping session",
    },
    EscStep {
        priority: 5,
        layer: EscLayer::SaveAndCloseComposer,
        description: "Save active draft and close Composer",
    },
    EscStep {
        priority: 6,
        layer: EscLayer::CloseFindOrSearch,
        description: "Close Reader Find bar or unwind Mailbox Search",
    },
    EscStep {
        priority: 7,
        layer: EscLayer::CancelPendingGoChord,
        description: "Cancel pending G navigation chord without leaving the thread",
    },
    EscStep {
        priority: 8,
        layer: EscLayer::BackOrClearSelection,
        description: "Return to Thread List, clear multi-select picks, or dismiss notice",
    },
];

/// macOS-reserved shortcuts that Aplos bindings must never hijack.
pub const MACOS_RESERVED: &[(Shortcut, &str)] = &[
    (Shortcut::cmd(KeyCode::Char('q')), "macOS Quit"),
    (Shortcut::cmd(KeyCode::Char('w')), "macOS Close Window"),
    (Shortcut::cmd(KeyCode::Char('h')), "macOS Hide App"),
    (Shortcut::cmd(KeyCode::Char('m')), "macOS Minimize Window"),
    (
        Shortcut::cmd_shift(KeyCode::Char('3')),
        "macOS Screenshot (Full)",
    ),
    (
        Shortcut::cmd_shift(KeyCode::Char('4')),
        "macOS Screenshot (Area)",
    ),
    (
        Shortcut::cmd_shift(KeyCode::Char('5')),
        "macOS Screenshot Panel",
    ),
];

/// Detects every pair of bindings whose contexts overlap and whose normalized shortcuts match.
pub fn detect_conflicts(bindings: &[Binding]) -> Vec<Conflict> {
    let mut conflicts = Vec::new();
    for (i, first) in bindings.iter().enumerate() {
        for second in &bindings[i + 1..] {
            if contexts_overlap(first.context, second.context)
                && first.shortcut.normalized() == second.shortcut.normalized()
            {
                conflicts.push(Conflict {
                    first: *first,
                    second: *second,
                });
            }
        }
    }
    conflicts
}

/// Detects duplicate `G <suffix>` chord suffixes (ASCII case-insensitive).
pub fn detect_go_chord_conflicts(chords: &[GoChord]) -> Vec<GoChordConflict> {
    let mut conflicts = Vec::new();
    for (i, first) in chords.iter().enumerate() {
        for second in &chords[i + 1..] {
            if first.suffix.eq_ignore_ascii_case(&second.suffix) {
                conflicts.push(GoChordConflict {
                    suffix: first.suffix.to_ascii_lowercase(),
                    first: first.command_id,
                    second: second.command_id,
                });
            }
        }
    }
    conflicts
}

/// Detects bindings that collide with macOS-reserved system shortcuts.
pub fn detect_os_reserved_conflicts(bindings: &[Binding]) -> Vec<OsReservedConflict> {
    let mut conflicts = Vec::new();
    for binding in bindings {
        let norm = binding.shortcut.normalized();
        for &(reserved, os_action) in MACOS_RESERVED {
            if norm == reserved.normalized() {
                conflicts.push(OsReservedConflict {
                    binding: *binding,
                    os_action,
                });
            }
        }
    }
    conflicts
}

/// Returns every binding registered for `command_id` in [`APLOS_BINDINGS`].
pub fn bindings_for(command_id: &str) -> Vec<Binding> {
    APLOS_BINDINGS
        .iter()
        .copied()
        .filter(|entry| entry.command_id == command_id)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn zero_conflicts_across_all_aplos_bindings() {
        let conflicts = detect_conflicts(APLOS_BINDINGS);
        assert!(
            conflicts.is_empty(),
            "detected shortcut conflicts: {conflicts:#?}"
        );
    }

    #[test]
    fn zero_os_reserved_conflicts() {
        let reserved = detect_os_reserved_conflicts(APLOS_BINDINGS);
        assert!(
            reserved.is_empty(),
            "detected macOS-reserved conflicts: {reserved:#?}"
        );
    }

    #[test]
    fn detector_catches_real_collisions_and_allows_disjoint_contexts() {
        let disjoint = [
            b(
                "find_in_thread",
                "Find in thread",
                Context::ThreadReader,
                Shortcut::cmd(KeyCode::Char('f')),
            ),
            b(
                "list_search",
                "Search in list",
                Context::ThreadList,
                Shortcut::cmd(KeyCode::Char('f')),
            ),
            b(
                "force_ask_ai",
                "Force Ask AI",
                Context::UnifiedSidebar,
                Shortcut::cmd(KeyCode::Enter),
            ),
            b(
                "send_message",
                "Send",
                Context::Compose,
                Shortcut::cmd(KeyCode::Enter),
            ),
        ];
        assert!(detect_conflicts(&disjoint).is_empty());

        let same_context_collision = [
            b(
                "star",
                "Star",
                Context::ThreadList,
                Shortcut::plain(KeyCode::Char('s')),
            ),
            b(
                "toggle_summary",
                "Summary",
                Context::ThreadList,
                Shortcut::plain(KeyCode::Char('S')),
            ),
        ];
        assert_eq!(detect_conflicts(&same_context_collision).len(), 1);

        let global_shadow_collision = [
            b(
                "toggle_ai_sidebar",
                "AI Sidebar",
                Context::Global,
                Shortcut::cmd(KeyCode::Char('l')),
            ),
            b(
                "other_cmd",
                "Other",
                Context::Compose,
                Shortcut::cmd(KeyCode::Char('l')),
            ),
        ];
        assert_eq!(detect_conflicts(&global_shadow_collision).len(), 1);

        let os_clash = [b(
            "bad_hide",
            "Bad",
            Context::Global,
            Shortcut::cmd(KeyCode::Char('h')),
        )];
        let os_conflicts = detect_os_reserved_conflicts(&os_clash);
        assert_eq!(os_conflicts.len(), 1);
        assert_eq!(os_conflicts[0].os_action, "macOS Hide App");
    }

    #[test]
    fn aplos_search_chat_and_sidebar_invariants() {
        // Cmd+K -> Unified Search/Commands/Ask
        let palette = bindings_for("unified_palette");
        assert_eq!(palette.len(), 1);
        assert_eq!(palette[0].context, Context::Global);
        assert_eq!(palette[0].shortcut, Shortcut::cmd(KeyCode::Char('k')));
        assert_eq!(palette[0].shortcut.to_string(), "Cmd+K");

        // Cmd+F -> In-thread Find in Reader / Search in List
        let reader_find = bindings_for("find_in_thread");
        assert_eq!(reader_find.len(), 1);
        assert_eq!(reader_find[0].context, Context::ThreadReader);
        assert_eq!(reader_find[0].shortcut, Shortcut::cmd(KeyCode::Char('f')));

        let list_search = bindings_for("list_search");
        assert_eq!(list_search.len(), 1);
        assert_eq!(list_search[0].context, Context::ThreadList);
        assert_eq!(list_search[0].shortcut, Shortcut::cmd(KeyCode::Char('f')));

        // Cmd+Shift+F -> Global Search
        let global_search = bindings_for("global_search");
        assert_eq!(global_search.len(), 1);
        assert_eq!(global_search[0].context, Context::Global);
        assert_eq!(
            global_search[0].shortcut,
            Shortcut::cmd_shift(KeyCode::Char('f'))
        );
        assert_eq!(global_search[0].shortcut.to_string(), "Cmd+Shift+F");

        // Cmd+L, Cmd+Shift+L & Cmd+Shift+K -> AI Chat Sidebar (never Cmd+J, Cmd+\, or Cmd+Shift+A)
        let ai_sidebar = bindings_for("toggle_ai_sidebar");
        let ai_keys: Vec<Shortcut> = ai_sidebar.iter().map(|entry| entry.shortcut).collect();
        assert!(ai_keys.contains(&Shortcut::cmd(KeyCode::Char('l'))));
        assert!(ai_keys.contains(&Shortcut::cmd_shift(KeyCode::Char('l'))));
        assert!(ai_keys.contains(&Shortcut::cmd_shift(KeyCode::Char('k'))));
        assert!(!ai_keys.contains(&Shortcut::cmd(KeyCode::Char('j'))));
        assert!(!ai_keys.contains(&Shortcut::cmd(KeyCode::Char('\\'))));
        assert!(!ai_keys.contains(&Shortcut::cmd_shift(KeyCode::Char('a'))));

        // Opt+Cmd+N -> New AI Chat (never Cmd+N, which stays New Message)
        let new_chat = bindings_for("new_ai_chat");
        assert_eq!(new_chat.len(), 1);
        assert_eq!(new_chat[0].shortcut, Shortcut::opt_cmd(KeyCode::Char('n')));
        assert_eq!(new_chat[0].shortcut.to_string(), "Opt+Cmd+N");
        let new_msg = bindings_for("new_message");
        assert_eq!(new_msg.len(), 1);
        assert_eq!(new_msg[0].shortcut, Shortcut::cmd(KeyCode::Char('n')));

        // Cmd+Enter -> Force Ask AI in UnifiedSidebar / Send in Compose
        let force_ask = bindings_for("force_ask_ai");
        assert_eq!(force_ask.len(), 1);
        assert_eq!(force_ask[0].context, Context::UnifiedSidebar);
        assert_eq!(force_ask[0].shortcut, Shortcut::cmd(KeyCode::Enter));
        let send = bindings_for("send_message");
        assert_eq!(send.len(), 1);
        assert_eq!(send[0].context, Context::Compose);
        assert_eq!(send[0].shortcut, Shortcut::cmd(KeyCode::Enter));
    }

    #[test]
    fn summary_toggle_star_reply_all_and_attach_invariants() {
        // V or Shift+O -> Summary <-> Full in ThreadReader (never S / Star collision in List)
        let summary = bindings_for("toggle_summary");
        assert_eq!(summary.len(), 2);
        assert!(
            summary
                .iter()
                .all(|entry| entry.context == Context::ThreadReader)
        );
        let summary_keys: Vec<Shortcut> = summary.iter().map(|entry| entry.shortcut).collect();
        assert!(summary_keys.contains(&Shortcut::plain(KeyCode::Char('v'))));
        assert!(summary_keys.contains(&Shortcut::shift(KeyCode::Char('o'))));
        assert!(!summary_keys.contains(&Shortcut::plain(KeyCode::Char('s'))));

        // S stays Star in ThreadList & ThreadReader
        let star = bindings_for("star");
        assert!(star.iter().any(|e| e.context == Context::ThreadList
            && e.shortcut == Shortcut::plain(KeyCode::Char('s'))));
        assert!(star.iter().any(|e| e.context == Context::ThreadReader
            && e.shortcut == Shortcut::plain(KeyCode::Char('s'))));

        // A preserved for Reply All in both ThreadList and ThreadReader
        let reply_all = bindings_for("reply_all");
        assert!(reply_all.iter().any(|e| e.context == Context::ThreadList
            && e.shortcut == Shortcut::plain(KeyCode::Char('a'))));
        assert!(reply_all.iter().any(|e| e.context == Context::ThreadReader
            && e.shortcut == Shortcut::plain(KeyCode::Char('a'))));

        // Cmd+Shift+A exclusively owned by Compose Attach File (Select All uses Cmd+A only)
        let attach = bindings_for("attach_file");
        assert_eq!(attach.len(), 1);
        assert_eq!(attach[0].context, Context::Compose);
        assert_eq!(attach[0].shortcut, Shortcut::cmd_shift(KeyCode::Char('a')));
        let select_all = bindings_for("select_all");
        assert_eq!(select_all.len(), 1);
        assert_eq!(select_all[0].shortcut, Shortcut::cmd(KeyCode::Char('a')));
    }

    #[test]
    fn go_chords_are_unique_and_cover_required_aplos_destinations() {
        let conflicts = detect_go_chord_conflicts(APLOS_GO_CHORDS);
        assert!(
            conflicts.is_empty(),
            "detected G-chord conflicts: {conflicts:#?}"
        );

        for required in ['i', 'r', 'n', 'o', 'h', 'a', '1', '2', '3', '4'] {
            assert!(
                APLOS_GO_CHORDS
                    .iter()
                    .any(|c| c.suffix == required && !c.destination.is_empty()),
                "missing required G {required} chord"
            );
        }

        let dup = [
            GoChord {
                suffix: 'i',
                command_id: "go_home",
                destination: "Home",
            },
            GoChord {
                suffix: 'I',
                command_id: "go_inbox_dup",
                destination: "Inbox",
            },
        ];
        let dup_conflicts = detect_go_chord_conflicts(&dup);
        assert_eq!(dup_conflicts.len(), 1);
        assert_eq!(dup_conflicts[0].suffix, 'i');
    }

    #[test]
    fn esc_unwind_order_has_8_distinct_monotonic_steps() {
        assert_eq!(ESC_UNWIND_ORDER.len(), 8);
        let mut seen = HashSet::new();
        for (idx, step) in ESC_UNWIND_ORDER.iter().enumerate() {
            assert_eq!(step.priority, (idx + 1) as u8);
            assert!(!step.description.is_empty());
            assert!(
                seen.insert(step.layer),
                "duplicate Esc layer: {:?}",
                step.layer
            );
        }
        assert_eq!(ESC_UNWIND_ORDER[0].layer, EscLayer::AbortAiStream);
        assert_eq!(ESC_UNWIND_ORDER[7].layer, EscLayer::BackOrClearSelection);
    }

    #[test]
    fn shortcut_display_covers_all_key_variants() {
        assert_eq!(Shortcut::plain(KeyCode::Escape).to_string(), "Esc");
        assert_eq!(Shortcut::plain(KeyCode::Tab).to_string(), "Tab");
        assert_eq!(Shortcut::plain(KeyCode::Up).to_string(), "Up");
        assert_eq!(Shortcut::plain(KeyCode::Down).to_string(), "Down");
        assert_eq!(Shortcut::plain(KeyCode::Left).to_string(), "Left");
        assert_eq!(Shortcut::plain(KeyCode::Right).to_string(), "Right");
        assert_eq!(Shortcut::plain(KeyCode::Delete).to_string(), "Delete");
        assert_eq!(Shortcut::plain(KeyCode::Backspace).to_string(), "Backspace");
        assert_eq!(Shortcut::plain(KeyCode::F6).to_string(), "F6");
        assert_eq!(Shortcut::cmd(KeyCode::Enter).to_string(), "Cmd+Enter");
    }

    #[test]
    fn home_tabs_1_to_4_and_core_triage_invariants() {
        // 1–4 switch Home tabs in both ThreadList and ThreadReader without colliding with any
        // other command (including Shift+1 = '!' Spam and Shift+3 = '#' Delete).
        for (digit, cmd_id, expected_label) in [
            ('1', "home_section_1", "Needs you"),
            ('2', "home_section_2", "Updates"),
            ('3', "home_section_3", "New people"),
            ('4', "home_section_4", "Waiting on"),
        ] {
            let entries = bindings_for(cmd_id);
            assert!(
                entries.iter().any(|e| {
                    e.context == Context::ThreadList
                        && e.shortcut == Shortcut::plain(KeyCode::Char(digit))
                        && e.label == expected_label
                }),
                "missing ThreadList binding for {digit} -> {cmd_id}"
            );
            assert!(
                entries.iter().any(|e| {
                    e.context == Context::ThreadReader
                        && e.shortcut == Shortcut::plain(KeyCode::Char(digit))
                        && e.label == expected_label
                }),
                "missing ThreadReader binding for {digit} -> {cmd_id}"
            );
        }

        // Core reading & triage shortcuts: J/K, R/A/F, E, Cmd+J (Write from notes in Compose & Reader).
        for (cmd_id, ch) in [
            ("next_thread", 'j'),
            ("prev_thread", 'k'),
            ("reply", 'r'),
            ("reply_all", 'a'),
            ("forward", 'f'),
            ("archive", 'e'),
        ] {
            let entries = bindings_for(cmd_id);
            assert!(
                entries.iter().any(|e| e.context == Context::ThreadList
                    && e.shortcut == Shortcut::plain(KeyCode::Char(ch))),
                "missing ThreadList binding for {cmd_id} ({ch})"
            );
            assert!(
                entries.iter().any(|e| e.context == Context::ThreadReader
                    && e.shortcut == Shortcut::plain(KeyCode::Char(ch))),
                "missing ThreadReader binding for {cmd_id} ({ch})"
            );
        }

        let draft_ai = bindings_for("draft_with_ai");
        assert!(draft_ai.iter().any(|e| e.context == Context::Compose
            && e.shortcut == Shortcut::cmd(KeyCode::Char('j'))));
        assert!(draft_ai.iter().any(|e| e.context == Context::ThreadReader
            && e.shortcut == Shortcut::cmd(KeyCode::Char('j'))));
    }

    #[test]
    fn zero_conflicts_between_aplos_and_default_preset_keybindings() {
        use inbox_core::keybindings::{CUSTOMIZABLE_COMMANDS, KeybindingsConfig, KeymapPreset};

        fn to_shortcut(h: inbox_core::Hotkey) -> Shortcut {
            let key = match h.key {
                inbox_core::Key::Char(c) => KeyCode::Char(c),
                inbox_core::Key::Enter => KeyCode::Enter,
                inbox_core::Key::Escape => KeyCode::Escape,
                inbox_core::Key::Tab => KeyCode::Tab,
                inbox_core::Key::Up => KeyCode::Up,
                inbox_core::Key::Down => KeyCode::Down,
                inbox_core::Key::Left => KeyCode::Left,
                inbox_core::Key::Right => KeyCode::Right,
                inbox_core::Key::Delete => KeyCode::Delete,
                inbox_core::Key::Backspace => KeyCode::Backspace,
            };
            Shortcut {
                primary: h.primary,
                shift: h.shift,
                alt: false,
                key: key.normalized(),
            }
        }

        let preset = KeybindingsConfig {
            preset: KeymapPreset::Superhuman,
            overrides: Default::default(),
        };

        // None of the default preset's commands may collide with Aplos's 1–4 Home tab keys,
        // Cmd+K (Command palette), Cmd+L / Cmd+Shift+L (Ask/Chat sidebar), or Cmd+J (Write from notes).
        let reserved_aplos = [
            Shortcut::plain(KeyCode::Char('1')),
            Shortcut::plain(KeyCode::Char('2')),
            Shortcut::plain(KeyCode::Char('3')),
            Shortcut::plain(KeyCode::Char('4')),
            Shortcut::cmd(KeyCode::Char('k')),
            Shortcut::cmd(KeyCode::Char('l')),
            Shortcut::cmd_shift(KeyCode::Char('l')),
            Shortcut::cmd(KeyCode::Char('j')),
        ];
        for spec in CUSTOMIZABLE_COMMANDS {
            for hk in preset.keys_for(spec.id) {
                let sc = to_shortcut(hk);
                assert!(
                    !reserved_aplos.contains(&sc),
                    "Command `{}` ({sc}) collides with Aplos reserved shortcut",
                    spec.id
                );
            }
        }

        // The core shortcuts must match Aplos bindings cleanly.
        assert!(preset.keys_for("next").contains(&inbox_core::Hotkey::plain(inbox_core::Key::Char('j'))));
        assert!(preset.keys_for("previous").contains(&inbox_core::Hotkey::plain(inbox_core::Key::Char('k'))));
        assert!(preset.keys_for("reply").contains(&inbox_core::Hotkey::plain(inbox_core::Key::Char('r'))));
        assert!(preset.keys_for("reply_all").contains(&inbox_core::Hotkey::plain(inbox_core::Key::Char('a'))));
        assert!(preset.keys_for("forward").contains(&inbox_core::Hotkey::plain(inbox_core::Key::Char('f'))));
        assert!(preset.keys_for("archive").contains(&inbox_core::Hotkey::plain(inbox_core::Key::Char('e'))));
        assert!(preset.keys_for("find_here").contains(&inbox_core::Hotkey::primary(inbox_core::Key::Char('f'))));
        assert!(preset.keys_for("back").contains(&inbox_core::Hotkey::plain(inbox_core::Key::Escape)));
    }
}
