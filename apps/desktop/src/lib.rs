//! The universal inbox as a native Rune desktop app on the embedded mail engine. `mail` is the
//! mail on screen and how it changes, fed by the engine's projections (`backend` bridges the
//! two); `parts` are the mail UI's pieces; `layout` says what each layout changes, and `shell`
//! arranges the parts per layout. In a browser (apps/web) the same code runs on the service's mail.

#![cfg(not(inbox_web_host))]
#![cfg_attr(target_arch = "wasm32", allow(dead_code, unused_imports, unused_mut, reason = "what only a Mac's window, files or headless runs call compiles here unused"))]

/// Where the mail is kept, in the app's sentences: this Mac or, read in a browser, the Mac whose
/// service the page is from.
#[cfg(target_os = "macos")]
macro_rules! mac {
    () => { "this Mac" };
    (This) => { "This Mac" };
    (keychain) => { "the keychain" };
    (there) => { "" };
    (on) => { "" };
}
#[cfg(all(not(target_arch = "wasm32"), target_os = "windows"))]
macro_rules! mac {
    () => { "this computer" };
    (This) => { "This computer" };
    (keychain) => { "Windows Credential Manager" };
    (there) => { "" };
    (on) => { "" };
}
#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "macos", target_os = "windows"))))]
macro_rules! mac {
    () => { "this computer" };
    (This) => { "This computer" };
    (keychain) => { "your system keyring" };
    (there) => { "" };
    (on) => { "" };
}
#[cfg(target_arch = "wasm32")]
macro_rules! mac {
    () => { "your Mac" };
    (This) => { "Your Mac" };
    (keychain) => { "your Mac's keychain" };
    (there) => { " there" };
    (on) => { " on your Mac" };
}

/// The Mac whose mail is in a window that isn't on it.
#[cfg(not(target_arch = "wasm32"))]
macro_rules! that_mac {
    () => { "that Mac" };
}
#[cfg(target_arch = "wasm32")]
macro_rules! that_mac {
    () => { "your Mac" };
}

pub mod accounts;
pub mod clients;
pub mod coach;
pub mod compose;
mod app;
mod backend;
mod clock;
#[cfg(not(target_arch = "wasm32"))]
pub mod guard;
pub mod html;
pub mod host;
pub mod icons;
pub mod logos;
pub mod keybindings;
pub mod keys;
pub mod layout;
pub mod mailer;
pub mod mail;
pub mod microsoft;
pub mod motion;
#[cfg(test)]
mod keymap_audit;
mod native;
/// The first run: the welcome and each provider's steps, in place of the app until an account of
/// the person's own is here.
mod onboard;
pub mod parts;
pub mod phone;
pub mod preview;
mod print;
pub mod remote;
mod scenes;
pub mod send_check;
#[cfg(not(target_arch = "wasm32"))]
pub mod serve;
mod servers;
mod shell;
mod store;
pub mod theme;
pub mod to_choice;
pub mod themes;
#[cfg(target_arch = "wasm32")]
mod web;
pub mod words;
pub mod write;
pub mod snippets;
pub mod agents;
pub mod contributed;

pub use native::{code_card_alone, run};
