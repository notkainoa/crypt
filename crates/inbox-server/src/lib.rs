//! The background service: one engine per profile, served to every client (the desktop app, the
//! web UI, a phone) over loopback HTTP and WebSocket. Remote access goes through OpenTunnel.

/// A line for the service's log. `eprintln!` ends the thread when it can't be written: on a full disk the
/// service would end by its own words.
#[macro_export]
macro_rules! say {
    ($($line:tt)*) => {{
        use std::io::Write as _;
        let _full = writeln!(std::io::stderr(), $($line)*);
    }};
}

pub mod auth;
pub mod connections;
pub mod feedback;
pub mod guard;
pub mod http;
pub mod hub;
pub mod image;
pub mod keeper;
pub mod local;
pub mod mesh;
pub mod pairing;
pub mod push;
pub mod registration;
pub mod service;
pub mod tunnel;
pub mod web;
pub mod agents;

pub use inbox_api::wire::PROTOCOL;
/// The fixed username.
pub const USERNAME: &str = "inbox";
/// The port asked for first.
pub const PORT: u16 = 49731;
