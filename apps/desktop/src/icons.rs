//! The few glyphs the kit doesn't carry, drawn as rune-kit draws its own (`rune_kit::glyphs`):
//! a 16 point box, one-point strokes, open shapes.

use rune::Icon;

pub static REPLY: Icon = Icon {
    name: "inbox-reply",
    view: 16.0,
    body: r#"<path d="M6.5 4L2.5 8L6.5 12" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M2.5 8H9.5C11.7 8 13.5 9.8 13.5 12V12.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};
pub static ARCHIVE: Icon = Icon {
    name: "inbox-archive",
    view: 16.0,
    body: r#"<path d="M1.5 3H14.5V5.5H1.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M2.5 5.5V13H13.5V5.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M6 8.5H10" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};
pub static TRASH: Icon = Icon {
    name: "inbox-trash",
    view: 16.0,
    body: r#"<path d="M2 4H14M6 4V2.5H10V4M3.5 4L4.5 14H11.5L12.5 4" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static ENVELOPE: Icon = Icon {
    name: "inbox-envelope",
    view: 16.0,
    body: r#"<path d="M1.5 3.5H14.5V12.5H1.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M1.5 4L8 9L14.5 4" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/>"#,
};
pub static PAPERCLIP: Icon = Icon {
    name: "inbox-paperclip",
    view: 16.0,
    body: r#"<path d="M10.5 5L5.8 9.7C5.3 10.2 5.3 11 5.8 11.5C6.3 12 7.1 12 7.6 11.5L12.6 6.5C13.6 5.5 13.6 3.9 12.6 2.9C11.6 1.9 10 1.9 9 2.9L4 7.9C2.6 9.3 2.6 11.6 4 13C5.4 14.4 7.7 14.4 9.1 13L13 9.1" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static TRAY: Icon = Icon {
    name: "inbox-tray",
    view: 16.0,
    body: r#"<path d="M1.5 9L3.5 3H12.5L14.5 9V13H1.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M1.5 9H5.5L6.5 10.5H9.5L10.5 9H14.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/>"#,
};
pub static BACK: Icon = Icon {
    name: "inbox-back",
    view: 16.0,
    body: r#"<path d="M10 3.5L5.5 8L10 12.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static SLIDERS: Icon = Icon {
    name: "inbox-sliders",
    view: 16.0,
    body: r#"<path d="M2 5H14M2 11H14" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><circle cx="5.5" cy="5" r="1.75" fill="currentColor"/><circle cx="10.5" cy="11" r="1.75" fill="currentColor"/>"#,
};
pub static CALENDAR: Icon = Icon {
    name: "inbox-calendar",
    view: 16.0,
    body: r#"<path d="M2 3.5H14V13.5H2Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M2 6.5H14M5 2V4.5M11 2V4.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};
pub static CHEVRON_DOWN: Icon = Icon {
    name: "inbox-chevron-down",
    view: 16.0,
    body: r#"<path d="M4 6L8 10L12 6" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ENVELOPE_OPEN: Icon = Icon {
    name: "inbox-envelope-open",
    view: 16.0,
    body: r#"<path d="M1.5 6.5L8 2.5L14.5 6.5V13.5H1.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M1.5 6.5L8 10.5L14.5 6.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/>"#,
};
pub static CHEVRON_RIGHT: Icon = Icon {
    name: "inbox-chevron-right",
    view: 16.0,
    body: r#"<path d="M6.5 4L10.5 8L6.5 12" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static CLOSE: Icon = Icon {
    name: "inbox-close",
    view: 16.0,
    body: r#"<path d="M4 4L12 12M12 4L4 12" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};
pub static TAG: Icon = Icon {
    name: "inbox-tag",
    view: 16.0,
    body: r#"<path d="M2.5 2.5H7.5L13.5 8.5L8.5 13.5L2.5 7.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><circle cx="5.25" cy="5.25" r="1" fill="currentColor"/>"#,
};
pub static RETRY: Icon = Icon {
    name: "inbox-retry",
    view: 16.0,
    body: r#"<path d="M13 8.25A5 5 0 1 1 11.35 4.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><path d="M11.75 1.75V4.75H8.75" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
/// Undo: Try again's circle the other way round. (Reply's own arrow means Reply, nowhere else.)
pub static UNDO: Icon = Icon {
    name: "inbox-undo",
    view: 16.0,
    body: r#"<path d="M3 8.25A5 5 0 1 0 4.65 4.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><path d="M4.25 1.75V4.75H7.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
/// Something went wrong or needs the person. (The cross closes things.)
pub static ALERT: Icon = Icon {
    name: "inbox-alert",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M8 4.9V8.4" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><circle cx="8" cy="10.9" r="0.8" fill="currentColor"/>"#,
};
/// Something worth knowing.
pub static INFO: Icon = Icon {
    name: "inbox-info",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6" stroke="currentColor" stroke-width="1.25" fill="none"/><circle cx="8" cy="5.1" r="0.8" fill="currentColor"/><path d="M8 7.6V11.1" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};
pub static PLUS: Icon = Icon {
    name: "inbox-plus",
    view: 16.0,
    body: r#"<path d="M8 3V13M3 8H13" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};
pub static COMPOSE: Icon = Icon {
    name: "inbox-compose",
    view: 16.0,
    body: r#"<path d="M7.5 2.75H4C3.3 2.75 2.75 3.3 2.75 4V12C2.75 12.7 3.3 13.25 4 13.25H12C12.7 13.25 13.25 12.7 13.25 12V8.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><path d="M11.6 2.4C12.1 1.9 12.9 1.9 13.4 2.4L13.6 2.6C14.1 3.1 14.1 3.9 13.6 4.4L8.4 9.6L6.25 10.1L6.75 7.95Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/>"#,
};
pub static SENT: Icon = Icon {
    name: "inbox-sent",
    view: 16.0,
    body: r#"<path d="M14 2L7 9M14 2L9.5 14L7 9L2 6.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round" stroke-linecap="round"/>"#,
};
pub static CLOCK: Icon = Icon {
    name: "inbox-clock",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M8 4.75V8L10.25 9.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static DRAFT: Icon = Icon {
    name: "inbox-draft",
    view: 16.0,
    body: r#"<path d="M9.5 2.5H4.5C3.95 2.5 3.5 2.95 3.5 3.5V12.5C3.5 13.05 3.95 13.5 4.5 13.5H11.5C12.05 13.5 12.5 13.05 12.5 12.5V5.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M9.5 2.5V5.5H12.5M6 8.5H10M6 11H8.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static SPAM: Icon = Icon {
    name: "inbox-spam",
    view: 16.0,
    body: r#"<path d="M5.5 2.25H10.5L13.75 5.5V10.5L10.5 13.75H5.5L2.25 10.5V5.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M8 5V8.5" stroke="currentColor" stroke-width="1.4" fill="none" stroke-linecap="round"/><circle cx="8" cy="10.9" r="0.85" fill="currentColor"/>"#,
};
pub static MORE: Icon = Icon {
    name: "inbox-more",
    view: 16.0,
    body: r#"<circle cx="3.5" cy="8" r="1.15" fill="currentColor"/><circle cx="8" cy="8" r="1.15" fill="currentColor"/><circle cx="12.5" cy="8" r="1.15" fill="currentColor"/>"#,
};
pub static MENU: Icon = Icon {
    name: "inbox-menu",
    view: 16.0,
    body: r#"<path d="M2 5H14M2 11H14" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// Up and down chevrons: a pop-up button's (the sidebar's account picker).
pub static SELECTOR: Icon = Icon {
    name: "inbox-selector",
    view: 16.0,
    body: r#"<path d="M5 6.25L8 3.5L11 6.25M5 9.75L8 12.5L11 9.75" stroke="currentColor" stroke-width="1.3" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Two people, one behind the other: every account at once (the sidebar's All accounts).
pub static ACCOUNTS: Icon = Icon {
    name: "inbox-accounts",
    view: 16.0,
    body: r#"<circle cx="6" cy="5.5" r="2.4" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M1.75 13.25C1.75 10.9 3.65 9.25 6 9.25C8.35 9.25 10.25 10.9 10.25 13.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><path d="M10.4 3.4C11.55 3.55 12.4 4.45 12.4 5.55C12.4 6.65 11.55 7.55 10.4 7.7" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><path d="M12.1 9.55C13.4 10.05 14.25 11.25 14.25 12.75" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// One person: a single account chosen in the sidebar.
pub static ACCOUNT: Icon = Icon {
    name: "inbox-account",
    view: 16.0,
    body: r#"<circle cx="8" cy="5.5" r="2.6" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M3.25 13.5C3.25 11 5.35 9.25 8 9.25C10.65 9.25 12.75 11 12.75 13.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// A window with its sidebar: the band's sidebar toggle (sidebar::docked).
pub static SIDEBAR: Icon = Icon {
    name: "inbox-sidebar",
    view: 16.0,
    body: r#"<rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2.25" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M6.25 2.75V13.25" stroke="currentColor" stroke-width="1.25"/><path d="M3.6 5.5H4.6M3.6 7.5H4.6" stroke="currentColor" stroke-width="1.1" stroke-linecap="round"/>"#,
};

/// Three lines: the folders' button at the band's start.
pub static LINES: Icon = Icon {
    name: "inbox-lines",
    view: 16.0,
    body: r#"<path d="M2.5 4H13.5M2.5 8H13.5M2.5 12H13.5" stroke="currentColor" stroke-width="1.3" fill="none" stroke-linecap="round"/>"#,
};

pub static PIN: Icon = Icon {
    name: "inbox-pin",
    view: 16.0,
    body: r#"<path d="M5.5 2.5H10.5L9.5 6.5L12 8.5V10H8.75V14L8 14.5L7.25 14V10H4V8.5L6.5 6.5L5.5 2.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round" stroke-linecap="round"/>"#,
};

pub static BELL: Icon = Icon {
    name: "inbox-bell",
    view: 16.0,
    body: r#"<path d="M8 2.25C5.65 2.25 4 4.1 4 6.5V9.5L2.75 11.25H13.25L12 9.5V6.5C12 4.1 10.35 2.25 8 2.25Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M6.5 11.75C6.75 12.8 7.3 13.5 8 13.5C8.7 13.5 9.25 12.8 9.5 11.75" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// Split view: the window as a list's column and a conversation beside it (the band's view
/// button, shell/split.rs).
pub static SPLIT_VIEW: Icon = Icon {
    name: "inbox-split-view",
    view: 16.0,
    body: r#"<path d="M2 3.5H14V12.5H2Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M6.5 3.5V12.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// Gear: Settings › General.
pub static GEAR: Icon = Icon {
    name: "inbox-gear",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.25" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M8 2V3.5M8 12.5V14M2 8H3.5M12.5 8H14M3.75 3.75L4.8 4.8M11.2 11.2L12.25 12.25M12.25 3.75L11.2 4.8M4.8 11.2L3.75 12.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><circle cx="8" cy="8" r="4.6" stroke="currentColor" stroke-width="1.25" fill="none"/>"#,
};

/// Half-filled contrast circle: Settings › Appearance.
pub static APPEARANCE: Icon = Icon {
    name: "inbox-appearance",
    view: 16.0,
    body: r#"<path d="M8 2.5A5.5 5.5 0 0 1 8 13.5Z" fill="currentColor"/><circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.25" fill="none"/>"#,
};

/// Keyboard: Settings › Keyboard.
pub static KEYBOARD: Icon = Icon {
    name: "inbox-keyboard",
    view: 16.0,
    body: r#"<rect x="1.75" y="3.5" width="12.5" height="9" rx="2" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M4.25 6.5H5.5M7.35 6.5H8.65M10.5 6.5H11.75M4.75 9.75H11.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// Shield: Settings › Privacy.
pub static SHIELD: Icon = Icon {
    name: "inbox-shield",
    view: 16.0,
    body: r#"<path d="M8 2L13 4V8C13 11.1 10.8 13.2 8 14.25C5.2 13.2 3 11.1 3 8V4L8 2Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/>"#,
};

/// Terminal box: Settings › Advanced.
pub static TERMINAL: Icon = Icon {
    name: "inbox-terminal",
    view: 16.0,
    body: r#"<rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2.25" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M4.5 6.25L6.75 8.25L4.5 10.25M8.25 10.25H11.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

// Aplos Home, the sidebar's buckets and the rows' suggested actions: the same box, stroke and
// caps as the glyphs above, drawn from the shapes the things are (no sparkles).

/// A receipt slip with a notched foot and two lines of figures: Receipts & Records.
pub static RECEIPTS: Icon = Icon {
    name: "inbox-receipts",
    view: 16.0,
    body: r#"<path d="M3.5 2.5C3.5 1.95 3.95 1.5 4.5 1.5H11.5C12.05 1.5 12.5 1.95 12.5 2.5V14.5L10.5 13.25L8.75 14.5L7 13.25L5.25 14.5L3.5 13.25V2.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M5.75 5H10.25M5.75 7.75H10.25M5.75 10.5H8" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// A folded sheet with a headline block and columns: Newsletters.
pub static NEWSLETTERS: Icon = Icon {
    name: "inbox-newsletters",
    view: 16.0,
    body: r#"<rect x="2" y="2.5" width="12" height="11" rx="1.75" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M4.75 5.5H8V8.25H4.75Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M9.75 5.75H11.5M9.75 8.25H11.5M4.75 10.75H11.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// Three leaves, offset one above the next: Other.
pub static EVERYTHING_ELSE: Icon = Icon {
    name: "inbox-everything-else",
    view: 16.0,
    body: r#"<path d="M2.25 5.5L8 2.5L13.75 5.5L8 8.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M2.25 8.25L8 11.25L13.75 8.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M2.25 11L8 14L13.75 11" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// A summary: a line, a shorter one, then the last short: the row's one-line summary and the
/// reader's Summary segment.
pub static SUMMARY_LINES: Icon = Icon {
    name: "inbox-summary-lines",
    view: 16.0,
    body: r#"<path d="M2.5 4H13.5M2.5 8H11M2.5 12H7.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// The inbox's tray with its mail sorted into lines above it: legacy AI Home glyph (kept for reference).
#[allow(dead_code)]
pub static AI_INBOX: Icon = Icon {
    name: "inbox-ai-inbox",
    view: 16.0,
    body: r#"<path d="M4.5 2.5H11.5M5.75 4.75H10.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><path d="M2 10L3.75 7H12.25L14 10V13.5H2Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M2 10H5.5L6.5 11.5H9.5L10.5 10H14" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/>"#,
};

/// An arrow leaving a box: a link that opens outside the app.
pub static EXTERNAL: Icon = Icon {
    name: "inbox-external",
    view: 16.0,
    body: r#"<path d="M9.5 2.5H13.5V6.5M13.5 2.5L7.5 8.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M12.5 9V12.5C12.5 13.05 12.05 13.5 11.5 13.5H3.5C2.95 13.5 2.5 13.05 2.5 12.5V4.5C2.5 3.95 2.95 3.5 3.5 3.5H7" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// A card with its stripe and number: Pay.
pub static CREDIT_CARD: Icon = Icon {
    name: "inbox-credit-card",
    view: 16.0,
    body: r#"<rect x="1.75" y="3.5" width="12.5" height="9" rx="1.75" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M1.75 6.5H14.25M4.5 9.75H7.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// A bell struck through: muted.
pub static BELL_OFF: Icon = Icon {
    name: "inbox-bell-off",
    view: 16.0,
    body: r#"<path d="M6.1 2.7C6.68 2.4 7.32 2.25 8 2.25C10.35 2.25 12 4.1 12 6.5V8.6M13.25 11.25H2.75L4 9.5V6.5C4 5.95 4.09 5.44 4.26 4.98" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M6.5 11.75C6.75 12.8 7.3 13.5 8 13.5C8.7 13.5 9.25 12.8 9.5 11.75" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><path d="M2.5 2.5L13.5 13.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// A paper plane with a small clock: Scheduled send.
pub static SEND_CLOCK: Icon = Icon {
    name: "inbox-send-clock",
    view: 16.0,
    body: r#"<path d="M13.25 6.25L2.5 2.5L5 7.75L9 8L5.5 9.75L6.25 13L8.1 11.6" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/><circle cx="11.5" cy="11.5" r="2.75" stroke="currentColor" stroke-width="1.15" fill="none"/><path d="M11.5 10.35V11.6L12.35 12.15" stroke="currentColor" stroke-width="1.15" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Overlapping envelopes: All mail.
pub static ALL_MAIL: Icon = Icon {
    name: "inbox-all-mail",
    view: 16.0,
    body: r#"<rect x="4" y="2.5" width="10.25" height="7.75" rx="1.4" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M4.6 3.5L9.125 6.85L13.65 3.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M1.75 5.75V11.85C1.75 12.62 2.38 13.25 3.15 13.25H11.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Clean 4-point sparkle star: inline AI "Write from notes" composer helper.
pub static SPARKLE: Icon = Icon {
    name: "inbox-sparkle",
    view: 16.0,
    body: r#"<path d="M8 1.5L9.45 6.55L14.5 8L9.45 9.45L8 14.5L6.55 9.45L1.5 8L6.55 6.55Z" stroke="currentColor" stroke-width="1.2" fill="none" stroke-linejoin="round"/>"#,
};

/// Minimal key glyph: fresh sign-in codes and magic login links.
pub static KEY: Icon = Icon {
    name: "inbox-key",
    view: 16.0,
    body: r#"<circle cx="5.5" cy="9.5" r="3" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M7.75 7.25L13 2M11 4L12.75 5.75M9.5 5.5L11 7" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// One way in, two out: OpenRouter, whose own artwork the app doesn't carry.
pub static ROUTES: Icon = Icon {
    name: "inbox-routes",
    view: 16.0,
    body: r#"<path d="M1.5 8H4.5C8 8 7.5 3.5 11 3.5H14M4.5 8C8 8 7.5 12.5 11 12.5H14M12 1.5L14 3.5L12 5.5M12 10.5L14 12.5L12 14.5" stroke="currentColor" stroke-width="1.4" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// A laptop: Ollama, which runs on this Mac and whose own artwork the app doesn't carry.
pub static LAPTOP: Icon = Icon {
    name: "inbox-laptop",
    view: 16.0,
    body: r#"<path d="M3.5 3H12.5V10.5H3.5ZM1.5 13H14.5" stroke="currentColor" stroke-width="1.4" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static IPHONE: Icon = Icon {
    name: "inbox-iphone",
    view: 16.0,
    body: r#"<rect x="4" y="1.5" width="8" height="13" rx="2" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M7 3.5H9" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};
pub static MOON: Icon = Icon {
    name: "inbox-moon",
    view: 16.0,
    body: r#"<path d="M13.5 9.6A5.9 5.9 0 0 1 6.4 2.5A5.9 5.9 0 1 0 13.5 9.6Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/>"#,
};
/// Devices joined to each other.
pub static JOINED: Icon = Icon {
    name: "inbox-joined",
    view: 16.0,
    body: r#"<path d="M6.8 4.6L8.3 3.1A3.2 3.2 0 0 1 12.9 7.7L11.4 9.2M9.2 11.4L7.7 12.9A3.2 3.2 0 0 1 3.1 8.3L4.6 6.8M6.2 9.8L9.8 6.2" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
