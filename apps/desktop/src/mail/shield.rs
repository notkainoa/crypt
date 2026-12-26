//! One message that can't be shown never takes the app down with the person's work.
//!
//! Each place the reader runs on what a sender wrote (preparing a message's HTML, judging when
//! it's ready, drawing it and the words it's spoken with, finding in it, printing it) runs one
//! message at a time inside `run`. A panic there is caught, written to this run's report as
//! caught (`inbox_core::caught`, read by the panic hook, which then shows no alert), and the message is
//! marked: from then on it shows as "This message couldn't be shown", with Show original, and
//! every other message, the list, the composer and the rest go on.
//!
//! What's caught is only work that builds something new from shared state it reads (an element,
//! a list of matches, a page of HTML): a caught panic leaves nothing half-changed. The reader's
//! state changes (`Mail::step`) are never caught: a panic there could leave the reader between
//! two states, so it ends the app as before.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Messages that couldn't be shown this run, and the place that failed.
static FAILED: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
/// Moves when a message is marked, so what's drawn from the marks is drawn again.
static REVISION: AtomicU64 = AtomicU64::new(0);

/// `f` for message `id`; None, with the message marked, if it panicked.
pub fn run<T>(id: &str, place: &'static str, f: impl FnOnce() -> T) -> Option<T> {
    let out = quietly(place, f);
    if out.is_none() {
        fail(id, place);
    }
    out
}

/// `f`, None if it panicked, marking nothing: for work whose failure has a better answer than
/// "couldn't be shown" (a message's HTML not cut at its quote shows as sent).
pub fn quietly<T>(place: &'static str, f: impl FnOnce() -> T) -> Option<T> {
    let out = inbox_core::caught::caught(f);
    if out.is_none() {
        eprintln!("inbox: caught a panic in the reader's {place}");
    }
    out
}

/// Work that failed on these inputs once (by a hash of them): not tried again this run, so a
/// hostile message doesn't fail, and write its report, on every open and read-ahead.
static GAVE_UP: Mutex<Option<std::collections::HashSet<u64>>> = Mutex::new(None);

/// `quietly`, remembered by `input`'s hash: once it has failed on those bytes, None at once.
pub fn once<T>(place: &'static str, input: &[u8], f: impl FnOnce() -> T) -> Option<T> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    place.hash(&mut h);
    input.hash(&mut h);
    let key = h.finish();
    if GAVE_UP.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().is_some_and(|s| s.contains(&key)) {
        return None;
    }
    let out = quietly(place, f);
    if out.is_none() {
        GAVE_UP.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(Default::default).insert(key);
    }
    out
}

/// Marks message `id` as one that can't be shown (`place` failed on it).
pub fn fail(id: &str, place: &'static str) {
    let mut failed = FAILED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if failed.get_or_insert_with(HashMap::new).insert(id.to_owned(), place).is_none() {
        REVISION.fetch_add(1, Ordering::Relaxed);
        let tail: String = id.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
        eprintln!("inbox: message …{tail} couldn't be shown ({place})");
    }
}

/// Where message `id` failed, if it couldn't be shown.
pub fn failed(id: &str) -> Option<&'static str> {
    FAILED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().and_then(|f| f.get(id).copied())
}

pub fn revision() -> u64 {
    REVISION.load(Ordering::Relaxed)
}

/// A debug build's way to prove each boundary: `INBOX_TEST_PANIC=<place>` panics there for a
/// message whose first words (its preview) say "panic-test".
pub fn inject(place: &str, preview: &str) {
    if cfg!(debug_assertions) && preview.contains("panic-test") && inbox_api::lab_var!("INBOX_TEST_PANIC").is_ok_and(|p| p == place) {
        panic!("injected panic in the reader's {place} (INBOX_TEST_PANIC)");
    }
}

/// `inject` where only the message's HTML is at hand: it says "panic-test".
pub fn inject_bytes(place: &str, html: &[u8]) {
    if cfg!(debug_assertions) && inbox_api::lab_var!("INBOX_TEST_PANIC").is_ok_and(|p| p == place) && html.windows(10).any(|w| w == b"panic-test") {
        panic!("injected panic in the reader's {place} (INBOX_TEST_PANIC)");
    }
}
