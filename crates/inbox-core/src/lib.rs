//! The universal inbox's core: the provider-neutral mail model, a seeded synthetic mailbox, the
//! view specs behind the four presets, the queries and sections they make, local actions with
//! undo, and settings stored as a preset plus the person's changes. No UI and no I/O: the app
//! reads the state and runs the effects [`Inbox::step`] returns.

pub mod commands;
pub mod data;
pub mod format;
pub mod hooks;
mod html_text;
pub mod inbox;
pub mod keybindings;
pub mod know_text;
pub mod list;
pub mod login_code;
pub mod mailbox;
pub mod model;
pub mod promise;
pub mod tender;
pub mod program;
pub mod quiet_hours;
mod random;
pub mod agent_prompts;
pub mod scope;
pub mod search_text;
pub mod settings;
pub mod signin;
pub mod themes;
pub mod time;
pub mod views;

pub use inbox_domain::caught;
pub use commands::{COMMAND_MENU, Command, Group, Hotkey, Key};
pub use keybindings::{KeybindingsConfig, KeymapPreset};
pub use html_text::html_to_text;
pub use inbox::{Effect, Effects, Event, Focus, FocusTarget, Inbox, Notice, NoticeKind, Overlay, Reply, Revisions, Selection, SwitchEntry, Undo};
pub use list::{BuiltList, Item, ListItem, Route, Tab};
pub use mailbox::{Directory, MailScope};
pub use quiet_hours::{HeldArrival, QuietDays, QuietHold, QuietHours, QuietSummary};
pub use settings::{Accent, Appearance, RowLines, Settings, Signature, Snippet, TextSize, Theme, ThemeId};
pub use time::LocalClock;
pub use views::{Density, PresetId, ReaderPosition, RowTemplate, View, ViewSpec};
