//! The mail UI's parts. Each takes its data from the mail model (the engine's projections) and
//! the kit, sends events through its [`Host`](crate::host::Host), and knows nothing about which
//! layout arranges it.

pub mod accounts;
pub mod actions;
pub mod ai_ui;
pub mod answer;
pub mod bar;
pub mod brief;
pub mod browse;
pub mod commands;
pub mod compose;
pub mod keycap;
pub mod list;
pub mod mark;
pub mod reveal;
pub mod notice;
pub mod preview;
pub mod opencode;
pub mod rows;
pub mod remote;
pub mod servers;
pub mod settings;
pub mod sidebar;
pub mod thread;
pub mod tooltip;
pub mod followup;
pub mod quiet;
pub mod write;
pub mod chips;
pub mod snippets;
pub mod rules;
pub mod glance;
pub mod signin;
pub mod impostor;
pub mod agents;
pub mod shortcuts;
pub mod tips;
pub mod unsub;
pub mod clean;
pub mod suggest;
pub mod suggested_actions;
pub mod coach;
pub mod unified_sidebar;
