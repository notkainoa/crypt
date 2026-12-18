//! Contextual thread-bottom AI action rail (`parts/suggested_actions.rs`), cleanly exporting
//! the Option-C non-sticky `.flex_wrap()` rail and deduplication helpers so Wave C can mount
//! `pub mod suggested_actions;` in `parts/mod.rs` and connect `Event::SuggestedAction`.
//!
//! Layout invariants (Wave 4B B1 & B2):
//! - Rendered in-flow immediately below `reply-bar-dock`, OUTSIDE `rune::memo("messages")`.
//! - Never stacked inside `reply-bar-dock` (which is fixed 30 pt tall).
//! - Zero `backdrop_blur` (frost budget stays 2: `reply-bar-back` and `reply-well-back`).

pub use crate::parts::chips::{
    KEYS, RailItem, collect_rail_items, display_domain_of, filter_reader_actions, is_safe_https_url,
    line as rail, take_pending_actions,
};
