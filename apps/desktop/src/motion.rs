//! Pure Rune motion tokens and clock-backed timer helpers for Aplos Mail.
//!
//! Every spring here is critically damped (`bounce = 0.0`) so surfaces settle cleanly within
//! Rune's interactive motion budget without overshoot. Timed UI gates use Rune's monotonic
//! `tx.clock()` (`f64` seconds) paired with `tx.wake_at(...)` rather than `Instant::now()` so
//! layout transitions re-run deterministically in both windowed and headless runs.

use inbox_api::Key;
use rune::{Spring, Tx};

/// Detent spring for segmented pills, chevrons, and Summary/Full thumb travel (`180 ms`, zero bounce).
pub const DETENT: Spring = Spring::new(0.18, 0.0);

/// Slide spring for the docked AI Chat sidebar and leading drawers (`200 ms`, zero bounce).
pub const SIDEBAR_SLIDE: Spring = Spring::new(0.20, 0.0);

/// Quick swap spring for pill/content crossfades such as Summary <-> Full (`140 ms`, zero bounce).
pub const PILL_SWAP: Spring = Spring::new(0.14, 0.0);

/// Rolling count and triage status badge spring (`160 ms`, zero bounce).
pub const BADGE_ROLL: Spring = Spring::new(0.16, 0.0);

/// Returns `0.0` when `reduced` (Reduce Motion) is active, otherwise `secs`.
pub fn effective_duration(secs: f64, reduced: bool) -> f64 {
    if reduced || !secs.is_finite() || secs <= 0.0 {
        0.0
    } else {
        secs
    }
}

/// Returns [`Spring::NONE`] when `reduced` (Reduce Motion) is active, otherwise `spring`.
pub fn effective_spring(spring: Spring, reduced: bool) -> Spring {
    if reduced { Spring::NONE } else { spring }
}

/// Small margin past a gate's deadline when scheduling `tx.wake_at(...)` so the frame that
/// wakes is guaranteed to observe `tx.clock() >= until`.
pub const WAKE_EPSILON_SECS: f64 = 0.01;

/// Auto-resume duration for the `"Sorting paused"` triage gate (`45 s`).
pub const SORTING_PAUSED_SECS: f64 = 45.0;

/// Duration to disarm `sticky_bottom` while a reply or citation scroll glide settles (`550 ms`).
pub const GLIDE_SECS: f64 = 0.55;

/// Settle window for hybrid list top-lock after new mail or triage updates land (`150 ms`).
pub const TOP_LOCK_SETTLE_SECS: f64 = 0.15;

/// Lifetime of the cited-message highlight ring after jumping from an AI citation (`2.0 s`).
pub const CITATION_HIGHLIGHT_SECS: f64 = 2.0;

/// A Rune-clock-backed time window (`tx.clock()` seconds) that gates temporary layout or UI state
/// and computes the exact `tx.wake_at(...)` deadline needed to run `view()` once it expires.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TimedGate {
    pub armed_until: Option<f64>,
}

impl TimedGate {
    /// Creates an unarmed gate.
    pub const fn new() -> Self {
        Self { armed_until: None }
    }

    /// Arms the gate for `secs` starting at `now` (`tx.clock()`), returning the expiry timestamp.
    ///
    /// Non-positive or non-finite durations clear the gate and return `now` (or `0.0` if `now` is
    /// not finite) so a caller can never strand a gate in an invalid state.
    pub fn arm(&mut self, now: f64, secs: f64) -> f64 {
        if !now.is_finite() {
            self.armed_until = None;
            return 0.0;
        }
        if !secs.is_finite() || secs <= 0.0 {
            self.armed_until = None;
            return now;
        }
        let until = now + secs;
        self.armed_until = Some(until);
        until
    }

    /// Arms the gate using `tx.clock()` and schedules `tx.wake_at(...)` for its expiry.
    pub fn arm_tx(&mut self, tx: &mut Tx, secs: f64) -> f64 {
        let now = tx.clock();
        let until = self.arm(now, secs);
        self.wake(tx);
        until
    }

    /// Returns `true` while `now` is strictly before the armed deadline.
    pub fn is_active(&self, now: f64) -> bool {
        now.is_finite() && self.armed_until.is_some_and(|until| now < until)
    }

    /// Clears the gate immediately.
    pub fn clear(&mut self) {
        self.armed_until = None;
    }

    /// Seconds remaining until expiry, clamped to `0.0`.
    pub fn remaining(&self, now: f64) -> f64 {
        if !now.is_finite() {
            return 0.0;
        }
        self.armed_until.map_or(0.0, |until| (until - now).max(0.0))
    }

    /// Returns the next `tx.wake_at(...)` timestamp while active, or `None` once elapsed/cleared.
    pub fn next_wake(&self, now: f64) -> Option<f64> {
        self.is_active(now)
            .then(|| self.armed_until.map(|until| until + WAKE_EPSILON_SECS))
            .flatten()
    }

    /// Schedules `tx.wake_at(...)` if the gate is still active at `tx.clock()`.
    pub fn wake(&self, tx: &mut Tx) {
        if let Some(at) = self.next_wake(tx.clock()) {
            tx.wake_at(at);
        }
    }

    /// Clears an elapsed gate and returns `true` if it transitioned from armed to expired.
    pub fn expire_if_elapsed(&mut self, now: f64) -> bool {
        if let Some(until) = self.armed_until
            && now.is_finite()
            && now >= until
        {
            self.armed_until = None;
            return true;
        }
        false
    }
}

/// Active highlight ring target after jumping from an AI citation chip (`[1]`) into the reader.
#[derive(Clone, Debug, PartialEq)]
pub struct CitationHighlight {
    pub thread_key: Key,
    pub message_id: Option<String>,
    pub until: f64,
}

impl CitationHighlight {
    /// Creates a highlight lasting [`CITATION_HIGHLIGHT_SECS`] (`2.0 s`) from `now`.
    pub fn new(thread_key: Key, message_id: Option<String>, now: f64) -> Self {
        Self::with_duration(thread_key, message_id, now, CITATION_HIGHLIGHT_SECS)
    }

    /// Creates a highlight with an explicit duration in seconds from `now`.
    pub fn with_duration(thread_key: Key, message_id: Option<String>, now: f64, secs: f64) -> Self {
        let base = if now.is_finite() { now } else { 0.0 };
        let span = if secs.is_finite() && secs > 0.0 {
            secs
        } else {
            0.0
        };
        Self {
            thread_key,
            message_id,
            until: base + span,
        }
    }

    /// Returns `true` while the highlight ring is still live at `now`.
    pub fn is_active(&self, now: f64) -> bool {
        now.is_finite() && now < self.until
    }

    /// Returns `true` if this highlight is active and targets `thread_key`.
    pub fn matches_thread(&self, thread_key: &Key, now: f64) -> bool {
        self.is_active(now) && &self.thread_key == thread_key
    }

    /// Returns `true` if this highlight is active and targets `message_id` inside `thread_key`.
    pub fn matches_message(&self, thread_key: &Key, message_id: &str, now: f64) -> bool {
        self.matches_thread(thread_key, now) && self.message_id.as_deref() == Some(message_id)
    }

    /// Seconds remaining before the highlight ring clears, clamped to `0.0`.
    pub fn remaining(&self, now: f64) -> f64 {
        if !now.is_finite() {
            return 0.0;
        }
        (self.until - now).max(0.0)
    }

    /// Normalized fade-out strength in `0.0..=1.0` (`1.0` immediately when armed, `0.0` at expiry).
    pub fn strength(&self, now: f64, duration: f64) -> f32 {
        if !self.is_active(now) || !duration.is_finite() || duration <= 0.0 {
            return 0.0;
        }
        (self.remaining(now) / duration).clamp(0.0, 1.0) as f32
    }

    /// Next `tx.wake_at(...)` timestamp to clear the ring once it expires.
    pub fn next_wake(&self, now: f64) -> Option<f64> {
        self.is_active(now)
            .then_some(self.until + WAKE_EPSILON_SECS)
    }

    /// Schedules `tx.wake_at(...)` if the highlight is still active at `tx.clock()`.
    pub fn wake(&self, tx: &mut Tx) {
        if let Some(at) = self.next_wake(tx.clock()) {
            tx.wake_at(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_bounce_spring_tokens_match_spec() {
        assert_eq!(DETENT, Spring::new(0.18, 0.0));
        assert_eq!(SIDEBAR_SLIDE, Spring::new(0.20, 0.0));
        assert_eq!(PILL_SWAP, Spring::new(0.14, 0.0));
        assert_eq!(BADGE_ROLL, Spring::new(0.16, 0.0));
        assert_eq!(effective_duration(GLIDE_SECS, false), GLIDE_SECS);
        assert_eq!(effective_duration(GLIDE_SECS, true), 0.0);
        assert_eq!(effective_spring(SIDEBAR_SLIDE, false), SIDEBAR_SLIDE);
        assert_eq!(effective_spring(SIDEBAR_SLIDE, true), Spring::NONE);
    }

    #[test]
    fn timed_gate_lifecycle_and_wake_semantics() {
        let mut gate = TimedGate::new();
        assert!(!gate.is_active(10.0));
        assert_eq!(gate.next_wake(10.0), None);
        assert_eq!(gate.remaining(10.0), 0.0);

        let until = gate.arm(10.0, GLIDE_SECS);
        assert!((until - 10.55).abs() < 1e-9);
        assert_eq!(gate.armed_until, Some(until));
        assert!(gate.is_active(10.0));
        assert!(gate.is_active(10.54));
        assert!(!gate.is_active(10.55));
        assert!((gate.remaining(10.25) - 0.30).abs() < 1e-9);

        let wake = gate.next_wake(10.25);
        assert_eq!(wake, Some(until + WAKE_EPSILON_SECS));
        if let Some(wake_at) = wake {
            // Waking at `next_wake` guarantees the gate has elapsed and will not re-arm a wake.
            assert!(!gate.is_active(wake_at));
            assert_eq!(gate.next_wake(wake_at), None);
            assert!(gate.expire_if_elapsed(wake_at));
            assert_eq!(gate.armed_until, None);
            assert!(!gate.expire_if_elapsed(wake_at));
        }
    }

    #[test]
    fn timed_gate_clear_and_presets() {
        let mut paused = TimedGate::default();
        let paused_until = paused.arm(100.0, SORTING_PAUSED_SECS);
        assert!((paused_until - 145.0).abs() < 1e-9);
        assert!(paused.is_active(144.9));
        paused.clear();
        assert!(!paused.is_active(100.5));
        assert_eq!(paused.next_wake(100.5), None);

        let mut top_lock = TimedGate::new();
        let lock_until = top_lock.arm(5.0, TOP_LOCK_SETTLE_SECS);
        assert!((lock_until - 5.15).abs() < 1e-9);
        assert!(top_lock.is_active(5.10));
        assert!(!top_lock.is_active(5.15));

        // Non-positive or NaN durations disarm cleanly instead of stranding the gate.
        top_lock.arm(5.0, 0.0);
        assert_eq!(top_lock.armed_until, None);
        top_lock.arm(5.0, f64::NAN);
        assert_eq!(top_lock.armed_until, None);
    }

    #[test]
    fn citation_highlight_matching_and_expiry() {
        let key_a = Key::new("acct-1", "thread-42");
        let key_b = Key::new("acct-1", "thread-99");

        let hl = CitationHighlight::new(key_a.clone(), Some("msg-7".to_owned()), 20.0);
        assert!((hl.until - 22.0).abs() < 1e-9);
        assert!(hl.is_active(20.0));
        assert!(hl.matches_thread(&key_a, 21.0));
        assert!(!hl.matches_thread(&key_b, 21.0));
        assert!(hl.matches_message(&key_a, "msg-7", 21.0));
        assert!(!hl.matches_message(&key_a, "msg-8", 21.0));
        assert!((hl.strength(21.0, CITATION_HIGHLIGHT_SECS) - 0.5).abs() < 1e-6);

        let wake = hl.next_wake(21.0);
        assert_eq!(wake, Some(22.0 + WAKE_EPSILON_SECS));
        if let Some(wake_at) = wake {
            assert!(!hl.is_active(wake_at));
            assert!(!hl.matches_thread(&key_a, wake_at));
            assert!(!hl.matches_message(&key_a, "msg-7", wake_at));
            assert_eq!(hl.strength(wake_at, CITATION_HIGHLIGHT_SECS), 0.0);
            assert_eq!(hl.next_wake(wake_at), None);
        }

        let thread_only = CitationHighlight::new(key_a.clone(), None, 30.0);
        assert!(thread_only.matches_thread(&key_a, 30.5));
        assert!(!thread_only.matches_message(&key_a, "msg-7", 30.5));
    }
}
