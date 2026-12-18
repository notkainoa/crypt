//! Aplos: pure client-side AI ergonomics state machines, decoupled from Rune views and the engine.
//!
//! Three small, deterministic machines driven purely by explicit millisecond timestamps (`now_ms`)
//! so they work identically on native desktop, `wasm32`, and unit tests, and schedule wakes via
//! `tx.wake_at(...)` without polling:
//!
//! 1. [`ArrivalHoldState`] — anti-jump arrival hold while the pointer hovers or keys are typed,
//!    with a max hold cap and a quiet `"N new"` flush pill.
//! 2. [`LearningOfferState`] — 3× `Summary -> Full` sender learning loop producing a non-intrusive
//!    offer banner and a [`TriageFeedback`] (`treatment: Some(Treatment::Full), remember_sender: true`)
//!    on accept, remembering dismissed senders for the session.
//! 3. [`AiToastDeck`] — non-evicting undo toast deck (`MAX_TOASTS = 3`) with `1.8s` rapid-action
//!    coalescing, `Cmd+Z` / `Z` LIFO undo (prioritizing live grace holds), and durable `6s`
//!    Unsubscribe / `7s` RSVP grace-hold commit tracking.

use inbox_api::{Key, Treatment, TriageFeedback};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------------------------

/// Keystroke anti-jump window (ms), matching `aplos-mail`.
pub const KEYSTROKE_HOLD_MS: i64 = 450;
/// Short trailing pointer-activity grace window (ms) so crossing row gaps does not jump the list.
pub const POINTER_HOLD_MS: i64 = 650;
/// Maximum duration (ms) arrivals may be held from the first held arrival so rows never stall.
pub const MAX_ARRIVAL_HOLD_MS: i64 = 8_000;
/// Maximum deduplicated keys buffered in [`ArrivalHoldState`] (matches `AiState::updated` cap).
pub const MAX_HELD_KEYS: usize = 512;

/// Number of distinct `Summary -> Full` opens for one sender before offering an "always full" rule.
pub const LEARNING_OFFER_AT: u32 = 3;
/// Signal slug paired with `Command::TriageRecordSignal` / `Store::record_triage_signal`.
pub const SIGNAL_SEE_FULL: &str = "see_full";

/// Maximum toasts shown simultaneously in the deck. Active `Undoable` and `GraceHold` toasts are
/// never silently evicted; overflow remains live behind [`AiToastDeck::overflow_count`].
pub const MAX_TOASTS: usize = 3;
/// Lifetime (ms) of plain informational toasts (e.g. "Copied 482 910").
pub const INFO_TOAST_MS: i64 = 4_000;
/// Lifetime (ms) of undoable action toasts (Archive, Snooze, MoveBucket, FollowUp).
pub const UNDO_TOAST_MS: i64 = 9_000;
/// Durable grace-hold window (ms) before committing a network Unsubscribe.
pub const GRACE_UNSUB_MS: i64 = 6_000;
/// Durable grace-hold window (ms) before committing an iMIP RSVP reply.
pub const GRACE_RSVP_MS: i64 = 7_000;
/// Window (ms) within which rapid repeated undoable actions of the same kind coalesce in place.
pub const COALESCE_WINDOW_MS: i64 = 1_800;
/// Threshold (ms) below which hovering a grace-hold toast extends its commit deadline once.
pub const GRACE_EXTEND_THRESHOLD_MS: i64 = 2_000;
/// One-time hover extension (ms) added to an imminent grace hold so `[Undo]` does not vanish.
pub const GRACE_HOVER_EXTEND_MS: i64 = 3_000;

// ---------------------------------------------------------------------------------------------
// Combined ergonomic state bundle
// ---------------------------------------------------------------------------------------------

/// All three Aplos AI ergonomics state machines bundled for single-field wiring on `Mail` / `App`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AiErgonomics {
    pub arrival_hold: ArrivalHoldState,
    pub learning: LearningOfferState,
    pub toasts: AiToastDeck,
}

impl AiErgonomics {
    pub fn new() -> Self {
        Self::default()
    }

    /// Earliest timestamp (ms) at which either `arrival_hold` or `toasts` needs a frame wake
    /// (`tx.wake_at(...)`). Returns `None` when nothing is pending.
    pub fn next_wake_ms(&self) -> Option<i64> {
        match (self.arrival_hold.next_wake_ms(), self.toasts.next_wake_ms()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 1. Anti-Jump Arrival Hold + "N new" Pill
// ---------------------------------------------------------------------------------------------

/// Result of feeding incoming triage updates into [`ArrivalHoldState::on_triage_arrivals`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoldDecision {
    /// Safe to patch/re-sort the list immediately (includes any previously held keys that came due).
    ApplyNow(Vec<Key>),
    /// Arrivals are held while the user is interacting; show `"N new"` and schedule `wake_at_ms`.
    Held {
        pending_count: usize,
        wake_at_ms: i64,
    },
}

/// Holds incoming triage re-sorts while the pointer is hovering a row or the user is actively
/// typing/navigating, exposing a quiet `"N new"` pill and a bounded max-hold deadline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArrivalHoldState {
    hovered: Option<Key>,
    pointer_active_until_ms: i64,
    key_typing_until_ms: i64,
    held_keys: Vec<Key>,
    hold_deadline_ms: Option<i64>,
    pointer_hold_ms: i64,
    keystroke_hold_ms: i64,
    max_hold_ms: i64,
}

impl Default for ArrivalHoldState {
    fn default() -> Self {
        Self {
            hovered: None,
            pointer_active_until_ms: 0,
            key_typing_until_ms: 0,
            held_keys: Vec::new(),
            hold_deadline_ms: None,
            pointer_hold_ms: POINTER_HOLD_MS,
            keystroke_hold_ms: KEYSTROKE_HOLD_MS,
            max_hold_ms: MAX_ARRIVAL_HOLD_MS,
        }
    }
}

impl ArrivalHoldState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct with custom hold durations (useful for tuning or deterministic tests).
    pub fn with_windows(pointer_hold_ms: i64, keystroke_hold_ms: i64, max_hold_ms: i64) -> Self {
        Self {
            pointer_hold_ms: pointer_hold_ms.max(0),
            keystroke_hold_ms: keystroke_hold_ms.max(0),
            max_hold_ms: max_hold_ms.max(0),
            ..Self::default()
        }
    }

    /// The row currently under the pointer, if any.
    pub fn hovered(&self) -> Option<&Key> {
        self.hovered.as_ref()
    }

    /// Timestamp (ms) until which trailing pointer activity keeps arrivals held.
    pub fn pointer_active_until_ms(&self) -> i64 {
        self.pointer_active_until_ms
    }

    /// Timestamp (ms) until which recent keystrokes keep arrivals held (`450ms` window).
    pub fn key_typing_until_ms(&self) -> i64 {
        self.key_typing_until_ms
    }

    /// Currently buffered triage keys, deduplicated in first-seen order.
    pub fn held_keys(&self) -> &[Key] {
        &self.held_keys
    }

    /// Hard deadline (ms) at which buffered keys will flush even if the user stays hovered.
    pub fn hold_deadline_ms(&self) -> Option<i64> {
        self.hold_deadline_ms
    }

    /// Number of unique conversations currently held back from re-sorting.
    pub fn pending_count(&self) -> usize {
        self.held_keys.len()
    }

    /// Quiet pill label (`"1 new"`, `"4 new"`), or `None` when nothing is held.
    pub fn pill_label(&self) -> Option<String> {
        match self.held_keys.len() {
            0 => None,
            n => Some(format!("{n} new")),
        }
    }

    /// Whether a specific conversation key is currently held.
    pub fn contains(&self, key: &Key) -> bool {
        self.held_keys.contains(key)
    }

    /// Whether user interaction is currently suppressing list re-sorts at `now_ms`.
    pub fn is_interaction_active(&self, now_ms: i64) -> bool {
        self.hovered.is_some()
            || now_ms < self.pointer_active_until_ms
            || now_ms < self.key_typing_until_ms
    }

    /// Record pointer hover entering a row (`Some(key)`) or leaving the row (`None`).
    ///
    /// Entering a row extends the trailing pointer-activity grace window (`POINTER_HOLD_MS`).
    /// Leaving a row (`None`) clears `hovered` while preserving the short trailing window so
    /// moving across row gaps does not cause a sudden jump; call [`Self::clear_pointer`] when
    /// leaving the list surface altogether.
    pub fn note_pointer_hover(&mut self, key: Option<Key>, now_ms: i64) {
        if key.is_some() {
            let until = now_ms.saturating_add(self.pointer_hold_ms);
            self.pointer_active_until_ms = self.pointer_active_until_ms.max(until);
        }
        self.hovered = key;
    }

    /// Immediately clear hover and trailing pointer grace (e.g. pointer left the window/list).
    pub fn clear_pointer(&mut self) {
        self.hovered = None;
        self.pointer_active_until_ms = 0;
    }

    /// Record a keystroke, extending the `450ms` keystroke anti-jump window.
    pub fn note_keystroke(&mut self, now_ms: i64) {
        let until = now_ms.saturating_add(self.keystroke_hold_ms);
        self.key_typing_until_ms = self.key_typing_until_ms.max(until);
    }

    /// Next timestamp (ms) at which `flush_due` should be invoked (`tx.wake_at(...)`).
    ///
    /// Returns `None` when no keys are held. While a row is hovered, returns the max-hold cap
    /// (`hold_deadline_ms`); otherwise returns the earlier of the activity window end and the cap.
    pub fn next_wake_ms(&self) -> Option<i64> {
        if self.held_keys.is_empty() {
            return None;
        }
        let deadline = self.hold_deadline_ms?;
        if self.hovered.is_some() {
            Some(deadline)
        } else {
            let activity_end = self.pointer_active_until_ms.max(self.key_typing_until_ms);
            Some(activity_end.min(deadline))
        }
    }

    /// Handle newly arrived triage updates from `Notice::Triage`.
    ///
    /// - When idle (or when an existing hold's max cap has already elapsed), flushes any buffered
    ///   keys plus the new arrivals (deduplicated, in order) via [`HoldDecision::ApplyNow`].
    /// - When interaction is active and the max cap has not elapsed, buffers the deduplicated keys
    ///   and returns [`HoldDecision::Held`] with the next wake timestamp.
    pub fn on_triage_arrivals(&mut self, keys: Vec<Key>, now_ms: i64) -> HoldDecision {
        if keys.is_empty() && self.held_keys.is_empty() {
            return HoldDecision::ApplyNow(Vec::new());
        }

        let cap_reached = self.hold_deadline_ms.is_some_and(|d| now_ms >= d);
        if !self.is_interaction_active(now_ms) || cap_reached {
            let mut out = self.flush_now();
            push_unique(&mut out, keys);
            return HoldDecision::ApplyNow(out);
        }

        push_unique(&mut self.held_keys, keys);
        if self.held_keys.len() > MAX_HELD_KEYS {
            let excess = self.held_keys.len() - MAX_HELD_KEYS;
            self.held_keys.drain(..excess);
        }

        let deadline = *self
            .hold_deadline_ms
            .get_or_insert_with(|| now_ms.saturating_add(self.max_hold_ms));
        let wake_at_ms = self.next_wake_ms().unwrap_or(deadline);
        HoldDecision::Held {
            pending_count: self.held_keys.len(),
            wake_at_ms,
        }
    }

    /// Flush buffered keys if the hold has expired (interaction became idle or max-hold cap hit).
    /// Returns an empty `Vec` if still holding or nothing is buffered.
    pub fn flush_due(&mut self, now_ms: i64) -> Vec<Key> {
        if self.held_keys.is_empty() {
            return Vec::new();
        }
        let cap_reached = self.hold_deadline_ms.is_some_and(|d| now_ms >= d);
        if cap_reached || !self.is_interaction_active(now_ms) {
            self.flush_now()
        } else {
            Vec::new()
        }
    }

    /// Immediately flush all buffered keys (called when the user clicks the `"N new"` pill).
    pub fn flush_now(&mut self) -> Vec<Key> {
        self.hold_deadline_ms = None;
        std::mem::take(&mut self.held_keys)
    }

    /// Discard buffered keys and hover state (e.g. when switching mailbox, tab, or bucket scope).
    pub fn reset(&mut self) {
        self.hovered = None;
        self.pointer_active_until_ms = 0;
        self.key_typing_until_ms = 0;
        self.held_keys.clear();
        self.hold_deadline_ms = None;
    }
}

fn push_unique(dest: &mut Vec<Key>, keys: Vec<Key>) {
    for key in keys {
        if !dest.contains(&key) {
            dest.push(key);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 2. 3× Summary -> Full Sender Learning Offer Loop
// ---------------------------------------------------------------------------------------------

/// Pending non-intrusive learning banner shown in the thread reader after 3 `Summary -> Full`
/// switches for the same sender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LearningOffer {
    pub thread_key: Key,
    /// Normalized sender key (lowercased email address or canonical sender identifier).
    pub sender: String,
    /// Human-readable sender label shown in the banner.
    pub label: String,
    /// Ready-to-render prompt copy, e.g. `"Always open emails from Stripe in full?"`.
    pub prompt: String,
    /// Timestamp (ms) when the offer banner was shown.
    pub shown_at_ms: i64,
}

/// Tracks `Summary -> Full` opens per sender and manages the non-intrusive `"Always open emails
/// from {sender} in full?"` learning offer banner.
///
/// Dismissing or accepting an offer suppresses further offers for that sender for the rest of the
/// session. Accepting returns a [`TriageFeedback`] ready to send via `AiReq::Feedback(...)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LearningOfferState {
    pending: Option<LearningOffer>,
    see_full_threads: HashMap<String, Vec<Key>>,
    dismissed_senders: HashSet<String>,
    accepted_senders: HashSet<String>,
}

impl LearningOfferState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Currently active offer banner, if any.
    pub fn pending(&self) -> Option<&LearningOffer> {
        self.pending.as_ref()
    }

    /// Active offer banner only if it belongs to `thread_key`.
    pub fn pending_for(&self, thread_key: &Key) -> Option<&LearningOffer> {
        self.pending
            .as_ref()
            .filter(|offer| &offer.thread_key == thread_key)
    }

    /// Whether `sender` was dismissed in this session and must not be offered again.
    pub fn is_dismissed(&self, sender: &str) -> bool {
        let key = normalize_sender(sender);
        !key.is_empty() && self.dismissed_senders.contains(&key)
    }

    /// Whether `sender` was already accepted in this session.
    pub fn is_accepted(&self, sender: &str) -> bool {
        let key = normalize_sender(sender);
        !key.is_empty() && self.accepted_senders.contains(&key)
    }

    /// Number of distinct conversations opened in full for `sender` in this session.
    pub fn seen_count(&self, sender: &str) -> u32 {
        let key = normalize_sender(sender);
        self.see_full_threads.get(&key).map_or(0, |threads| {
            u32::try_from(threads.len()).unwrap_or(u32::MAX)
        })
    }

    /// Record a `Summary -> Full` toggle on `thread_key` for `sender`.
    ///
    /// Deduplicates by `thread_key` so repeatedly toggling a single email does not trigger a
    /// sender-wide rule. When distinct conversations for `sender` reach [`LEARNING_OFFER_AT`] (3),
    /// activates and returns the pending [`LearningOffer`].
    pub fn record_see_full(
        &mut self,
        thread_key: Key,
        sender: &str,
        label: &str,
        now_ms: i64,
    ) -> Option<&LearningOffer> {
        let sender_key = normalize_sender(sender);
        if sender_key.is_empty() || self.is_suppressed(&sender_key) {
            return None;
        }

        let threads = self.see_full_threads.entry(sender_key.clone()).or_default();
        if !threads.contains(&thread_key) {
            threads.push(thread_key.clone());
        }
        let count = u32::try_from(threads.len()).unwrap_or(u32::MAX);
        if count < LEARNING_OFFER_AT {
            return None;
        }

        self.pending = Some(build_learning_offer(thread_key, sender_key, label, now_ms));
        self.pending.as_ref()
    }

    /// Surface an offer immediately (for example, when `Store::record_triage_signal(..., "see_full")`
    /// reports `offer_now == true` across sessions). Respects session dismissals and accepts.
    pub fn offer_now(&mut self, thread_key: Key, sender: &str, label: &str, now_ms: i64) -> bool {
        let sender_key = normalize_sender(sender);
        if sender_key.is_empty() || self.is_suppressed(&sender_key) {
            return false;
        }
        self.pending = Some(build_learning_offer(thread_key, sender_key, label, now_ms));
        true
    }

    /// Accept the pending learning offer, returning the [`TriageFeedback`] to submit to the engine
    /// (`treatment: Some(Treatment::Full), remember_sender: true`).
    pub fn accept(&mut self) -> Option<TriageFeedback> {
        let offer = self.pending.take()?;
        self.see_full_threads.remove(&offer.sender);
        self.accepted_senders.insert(offer.sender);
        Some(TriageFeedback {
            thread_key: offer.thread_key,
            bucket: None,
            section: None,
            treatment: Some(Treatment::Full),
            remember_sender: true,
        })
    }

    /// Dismiss the pending learning offer and remember the sender so it never nags again in this
    /// session. Returns `true` if a pending offer was dismissed.
    pub fn dismiss(&mut self) -> bool {
        let Some(offer) = self.pending.take() else {
            return false;
        };
        self.see_full_threads.remove(&offer.sender);
        self.dismissed_senders.insert(offer.sender);
        true
    }

    /// Hide the pending banner if it belongs to `thread_key` without marking the sender dismissed
    /// (e.g. when the user archives the thread without interacting with the banner).
    pub fn clear_pending_for(&mut self, thread_key: &Key) {
        if self
            .pending
            .as_ref()
            .is_some_and(|o| &o.thread_key == thread_key)
        {
            self.pending = None;
        }
    }

    fn is_suppressed(&self, normalized_sender: &str) -> bool {
        self.dismissed_senders.contains(normalized_sender)
            || self.accepted_senders.contains(normalized_sender)
    }
}

fn normalize_sender(sender: &str) -> String {
    sender.trim().to_ascii_lowercase()
}

fn build_learning_offer(
    thread_key: Key,
    normalized_sender: String,
    label: &str,
    shown_at_ms: i64,
) -> LearningOffer {
    let trimmed = label.trim();
    let display = if trimmed.is_empty() {
        normalized_sender.clone()
    } else {
        trimmed.to_owned()
    };
    let prompt = format!("Always open emails from {display} in full?");
    LearningOffer {
        thread_key,
        sender: normalized_sender,
        label: display,
        prompt,
        shown_at_ms,
    }
}

// ---------------------------------------------------------------------------------------------
// 3. Undoable AI Action Toast Queue + Durable Grace Holds
// ---------------------------------------------------------------------------------------------

/// Grouping key for `1.8s` rapid-click compound coalescing (e.g. `"Archived 3 threads"`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CoalesceKind {
    Archive,
    Snooze,
    Delete,
    MoveBucket(String),
    Custom(String),
}

impl CoalesceKind {
    fn compound_message(&self, count: usize) -> String {
        let noun = if count == 1 { "thread" } else { "threads" };
        match self {
            CoalesceKind::Archive => format!("Archived {count} {noun}"),
            CoalesceKind::Snooze => format!("Snoozed {count} {noun}"),
            CoalesceKind::Delete => format!("Deleted {count} {noun}"),
            CoalesceKind::MoveBucket(bucket) => format!("Moved {count} {noun} to {bucket}"),
            CoalesceKind::Custom(verb) => format!("{verb} {count} {noun}"),
        }
    }
}

/// Kind of toast entry in [`AiToastDeck`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastKind {
    /// Evictable informational toast (`INFO_TOAST_MS`).
    Info,
    /// Non-evicting undoable action toast (`UNDO_TOAST_MS`).
    Undoable {
        op_id: String,
        undo_label: String,
        expires_at_ms: i64,
    },
    /// Non-evicting deferred network action (`6s` Unsubscribe / `7s` RSVP) held before commit.
    GraceHold {
        op_id: String,
        action_label: String,
        commit_at_ms: i64,
        duration_ms: i64,
    },
}

/// One live entry in [`AiToastDeck`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiToast {
    pub id: u64,
    pub message: String,
    pub kind: ToastKind,
    pub created_at_ms: i64,
    pub last_updated_ms: i64,
    pub expires_at_ms: i64,
    pub coalesce: Option<CoalesceKind>,
    pub count: usize,
    /// Every operation represented by this toast (length > 1 after compound coalescing).
    pub op_ids: Vec<String>,
    /// Whether this grace hold already received its one-time hover extension.
    pub grace_extended: bool,
}

impl AiToast {
    /// Whether this toast may be evicted when the deck exceeds [`MAX_TOASTS`].
    pub fn is_evictable(&self) -> bool {
        matches!(self.kind, ToastKind::Info)
    }

    /// Whether this toast is an active deferred grace hold.
    pub fn is_grace_hold(&self) -> bool {
        matches!(self.kind, ToastKind::GraceHold { .. })
    }

    /// Remaining milliseconds until commit/expiry at `now_ms`, clamped to `0`.
    pub fn remaining_ms(&self, now_ms: i64) -> i64 {
        self.expires_at_ms.saturating_sub(now_ms).max(0)
    }

    /// Whole seconds remaining (rounded up) for countdown labels (`"Unsubscribing in 6s"`).
    pub fn remaining_secs(&self, now_ms: i64) -> u32 {
        let rem = self.remaining_ms(now_ms);
        if rem <= 0 {
            return 0;
        }
        u32::try_from((rem.saturating_add(999)) / 1_000).unwrap_or(u32::MAX)
    }

    /// Fraction of time remaining (`1.0` fresh → `0.0` expired) for linear countdown bars.
    pub fn progress(&self, now_ms: i64) -> f32 {
        let total = match self.kind {
            ToastKind::GraceHold { duration_ms, .. } => duration_ms,
            ToastKind::Undoable { expires_at_ms, .. } => {
                expires_at_ms.saturating_sub(self.last_updated_ms)
            }
            ToastKind::Info => self.expires_at_ms.saturating_sub(self.last_updated_ms),
        };
        if total <= 0 {
            return 0.0;
        }
        let rem = self.remaining_ms(now_ms);
        ((rem as f64) / (total as f64)).clamp(0.0, 1.0) as f32
    }
}

/// Operation popped by `Cmd+Z` / `Z` ([`AiToastDeck::pop_latest_undo`]) or targeted `[Undo]` click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoTarget {
    pub toast_id: u64,
    /// Primary (most recent) operation id.
    pub op_id: String,
    /// All operation ids to reverse (chronological order; length > 1 for coalesced actions).
    pub op_ids: Vec<String>,
    /// `true` when cancelling an uncommitted [`ToastKind::GraceHold`] (Unsubscribe / RSVP).
    pub is_grace_hold: bool,
    /// Human-readable label of the toast/action being undone.
    pub label: String,
}

/// Expired grace hold returned by [`AiToastDeck::tick`] (or [`AiToastDeck::commit_hold_now`])
/// indicating the deferred network operation should now execute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommittedHold {
    pub toast_id: u64,
    pub op_id: String,
    pub action_label: String,
    pub committed_at_ms: i64,
}

/// Non-evicting AI action toast deck (`MAX_TOASTS = 3`) with `1.8s` compound coalescing,
/// LIFO `Cmd+Z` / `Z` undo (aborting live grace holds first), and durable grace-hold tracking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiToastDeck {
    next_id: u64,
    toasts: Vec<AiToast>,
}

impl Default for AiToastDeck {
    fn default() -> Self {
        Self {
            next_id: 1,
            toasts: Vec::new(),
        }
    }
}

impl AiToastDeck {
    pub fn new() -> Self {
        Self::default()
    }

    /// Total live toasts currently in the deck (including overflow beyond [`MAX_TOASTS`]).
    pub fn len(&self) -> usize {
        self.toasts.len()
    }

    /// Whether no live toasts exist.
    pub fn is_empty(&self) -> bool {
        self.toasts.is_empty()
    }

    /// Every live toast in chronological order (oldest first).
    pub fn all(&self) -> &[AiToast] {
        &self.toasts
    }

    /// Number of live toasts hidden behind the `+N` overflow indicator.
    pub fn overflow_count(&self) -> usize {
        self.toasts.len().saturating_sub(MAX_TOASTS)
    }

    /// Up to [`MAX_TOASTS`] toasts to display, in chronological order.
    ///
    /// When overflow exists, live [`ToastKind::GraceHold`] toasts are prioritized first so active
    /// countdowns never hide behind overflow, followed by the newest [`ToastKind::Undoable`] and
    /// then newest [`ToastKind::Info`] toasts.
    pub fn visible(&self) -> Vec<&AiToast> {
        if self.toasts.len() <= MAX_TOASTS {
            return self.toasts.iter().collect();
        }

        let mut picked = Vec::with_capacity(MAX_TOASTS);
        // 1. Newest grace holds first.
        for (idx, t) in self.toasts.iter().enumerate().rev() {
            if picked.len() == MAX_TOASTS {
                break;
            }
            if matches!(t.kind, ToastKind::GraceHold { .. }) {
                picked.push(idx);
            }
        }
        // 2. Newest undoable toasts next.
        for (idx, t) in self.toasts.iter().enumerate().rev() {
            if picked.len() == MAX_TOASTS {
                break;
            }
            if matches!(t.kind, ToastKind::Undoable { .. }) {
                picked.push(idx);
            }
        }
        // 3. Newest info toasts last.
        for (idx, t) in self.toasts.iter().enumerate().rev() {
            if picked.len() == MAX_TOASTS {
                break;
            }
            if matches!(t.kind, ToastKind::Info) {
                picked.push(idx);
            }
        }
        picked.sort_unstable();
        picked
            .into_iter()
            .filter_map(|i| self.toasts.get(i))
            .collect()
    }

    /// Look up a live toast by id.
    pub fn get(&self, toast_id: u64) -> Option<&AiToast> {
        self.toasts.iter().find(|t| t.id == toast_id)
    }

    /// Push a plain informational toast (`INFO_TOAST_MS = 4s`).
    pub fn push_info(&mut self, message: impl Into<String>, now_ms: i64) -> u64 {
        let expires_at_ms = now_ms.saturating_add(INFO_TOAST_MS);
        self.evict_info_if_full();
        let id = self.alloc_id();
        self.toasts.push(AiToast {
            id,
            message: message.into(),
            kind: ToastKind::Info,
            created_at_ms: now_ms,
            last_updated_ms: now_ms,
            expires_at_ms,
            coalesce: None,
            count: 1,
            op_ids: Vec::new(),
            grace_extended: false,
        });
        id
    }

    /// Push an undoable action toast (`UNDO_TOAST_MS = 9s`), coalescing into a matching live toast
    /// of the same [`CoalesceKind`] when pushed within [`COALESCE_WINDOW_MS`] (`1.8s`).
    pub fn push_undoable(
        &mut self,
        op_id: impl Into<String>,
        message: impl Into<String>,
        undo_label: impl Into<String>,
        coalesce: Option<CoalesceKind>,
        now_ms: i64,
    ) -> u64 {
        let op_id = op_id.into();
        let expires_at_ms = now_ms.saturating_add(UNDO_TOAST_MS);

        if let Some(ref group) = coalesce
            && let Some(pos) = self.toasts.iter().rposition(|t| {
                matches!(t.kind, ToastKind::Undoable { .. })
                    && t.coalesce.as_ref() == Some(group)
                    && now_ms < t.expires_at_ms
                    && now_ms >= t.last_updated_ms
                    && now_ms.saturating_sub(t.last_updated_ms) <= COALESCE_WINDOW_MS
            })
        {
            let mut existing = self.toasts.remove(pos);
            existing.count = existing.count.saturating_add(1);
            existing.message = group.compound_message(existing.count);
            existing.last_updated_ms = now_ms;
            existing.expires_at_ms = expires_at_ms;
            existing.op_ids.push(op_id.clone());
            if let ToastKind::Undoable {
                op_id: ref mut latest_op,
                expires_at_ms: ref mut kind_exp,
                ..
            } = existing.kind
            {
                *latest_op = op_id;
                *kind_exp = expires_at_ms;
            }
            let id = existing.id;
            self.toasts.push(existing);
            return id;
        }

        self.evict_info_if_full();
        let id = self.alloc_id();
        self.toasts.push(AiToast {
            id,
            message: message.into(),
            kind: ToastKind::Undoable {
                op_id: op_id.clone(),
                undo_label: undo_label.into(),
                expires_at_ms,
            },
            created_at_ms: now_ms,
            last_updated_ms: now_ms,
            expires_at_ms,
            coalesce,
            count: 1,
            op_ids: vec![op_id],
            grace_extended: false,
        });
        id
    }

    /// Push a deferred grace-hold toast (e.g. `GRACE_UNSUB_MS = 6s` or `GRACE_RSVP_MS = 7s`).
    /// Never evicted while live; commits when [`Self::tick`] reaches `now_ms + duration_ms`.
    pub fn push_grace_hold(
        &mut self,
        op_id: impl Into<String>,
        message: impl Into<String>,
        action_label: impl Into<String>,
        duration_ms: i64,
        now_ms: i64,
    ) -> u64 {
        let duration_ms = duration_ms.max(0);
        let commit_at_ms = now_ms.saturating_add(duration_ms);
        let op_id = op_id.into();
        self.evict_info_if_full();
        let id = self.alloc_id();
        self.toasts.push(AiToast {
            id,
            message: message.into(),
            kind: ToastKind::GraceHold {
                op_id: op_id.clone(),
                action_label: action_label.into(),
                commit_at_ms,
                duration_ms,
            },
            created_at_ms: now_ms,
            last_updated_ms: now_ms,
            expires_at_ms: commit_at_ms,
            coalesce: None,
            count: 1,
            op_ids: vec![op_id],
            grace_extended: false,
        });
        id
    }

    /// Convenience helper for the canonical `6s` Unsubscribe durable grace hold.
    pub fn push_unsubscribe_hold(
        &mut self,
        op_id: impl Into<String>,
        sender_label: &str,
        now_ms: i64,
    ) -> u64 {
        let trimmed = sender_label.trim();
        let msg = if trimmed.is_empty() {
            "Unsubscribing".to_owned()
        } else {
            format!("Unsubscribing from {trimmed}")
        };
        self.push_grace_hold(op_id, msg, "Unsubscribe", GRACE_UNSUB_MS, now_ms)
    }

    /// Convenience helper for the canonical `7s` iMIP RSVP durable grace hold.
    pub fn push_rsvp_hold(
        &mut self,
        op_id: impl Into<String>,
        answer_label: &str,
        now_ms: i64,
    ) -> u64 {
        let trimmed = answer_label.trim();
        let msg = if trimmed.is_empty() {
            "Sending RSVP".to_owned()
        } else {
            format!("Replying {trimmed}")
        };
        self.push_grace_hold(op_id, msg, "Send RSVP", GRACE_RSVP_MS, now_ms)
    }

    /// Handle `Cmd+Z` / `Z`: pops the newest live [`ToastKind::GraceHold`] first (so an imminent
    /// network Unsubscribe/RSVP is always aborted before older local actions), else pops the newest
    /// live [`ToastKind::Undoable`]. Ignores already-expired entries.
    pub fn pop_latest_undo(&mut self, now_ms: i64) -> Option<UndoTarget> {
        let hold_pos = self.toasts.iter().rposition(|t| match &t.kind {
            ToastKind::GraceHold { commit_at_ms, .. } => now_ms < *commit_at_ms,
            _ => false,
        });
        let pos = hold_pos.or_else(|| {
            self.toasts.iter().rposition(|t| match &t.kind {
                ToastKind::Undoable { expires_at_ms, .. } => now_ms < *expires_at_ms,
                _ => false,
            })
        })?;
        let toast = self.toasts.remove(pos);
        toast_to_undo_target(toast)
    }

    /// Targeted `[Undo]` click on a specific toast id (works for both `Undoable` and `GraceHold`).
    pub fn cancel_toast(&mut self, toast_id: u64, now_ms: i64) -> Option<UndoTarget> {
        let pos = self.toasts.iter().position(|t| t.id == toast_id)?;
        let live = match &self.toasts[pos].kind {
            ToastKind::GraceHold { commit_at_ms, .. } => now_ms < *commit_at_ms,
            ToastKind::Undoable { expires_at_ms, .. } => now_ms < *expires_at_ms,
            ToastKind::Info => false,
        };
        if !live {
            return None;
        }
        let toast = self.toasts.remove(pos);
        toast_to_undo_target(toast)
    }

    /// Cancel a live undoable toast or grace hold by any matching `op_id`.
    pub fn cancel_by_op(&mut self, op_id: &str, now_ms: i64) -> Option<UndoTarget> {
        let pos = self.toasts.iter().rposition(|t| {
            let live = match &t.kind {
                ToastKind::GraceHold { commit_at_ms, .. } => now_ms < *commit_at_ms,
                ToastKind::Undoable { expires_at_ms, .. } => now_ms < *expires_at_ms,
                ToastKind::Info => false,
            };
            live && t.op_ids.iter().any(|id| id == op_id)
        })?;
        let toast = self.toasts.remove(pos);
        toast_to_undo_target(toast)
    }

    /// Immediately commit a live grace hold ("Send now" / "Unsubscribe now"), removing it from the
    /// deck and returning the [`CommittedHold`] ready to execute.
    pub fn commit_hold_now(&mut self, toast_id: u64, now_ms: i64) -> Option<CommittedHold> {
        let pos = self
            .toasts
            .iter()
            .position(|t| t.id == toast_id && t.is_grace_hold())?;
        let toast = self.toasts.remove(pos);
        match toast.kind {
            ToastKind::GraceHold {
                op_id,
                action_label,
                ..
            } => Some(CommittedHold {
                toast_id: toast.id,
                op_id,
                action_label,
                committed_at_ms: now_ms,
            }),
            _ => None,
        }
    }

    /// Dismiss a non-grace-hold toast without undoing it. Returns `false` if not found or if the
    /// toast is an active grace hold (use [`Self::cancel_toast`] or [`Self::commit_hold_now`]).
    pub fn dismiss_toast(&mut self, toast_id: u64) -> bool {
        let Some(pos) = self
            .toasts
            .iter()
            .position(|t| t.id == toast_id && !t.is_grace_hold())
        else {
            return false;
        };
        self.toasts.remove(pos);
        true
    }

    /// Extend a live grace hold once by [`GRACE_HOVER_EXTEND_MS`] (`+3s`) when the user hovers it
    /// with less than [`GRACE_EXTEND_THRESHOLD_MS`] (`2s`) remaining. Returns the new `commit_at_ms`.
    pub fn extend_grace_on_hover(&mut self, toast_id: u64, now_ms: i64) -> Option<i64> {
        let toast = self.toasts.iter_mut().find(|t| t.id == toast_id)?;
        if toast.grace_extended {
            return None;
        }
        let ToastKind::GraceHold {
            commit_at_ms,
            duration_ms,
            ..
        } = &mut toast.kind
        else {
            return None;
        };
        let remaining = commit_at_ms.saturating_sub(now_ms);
        if remaining <= 0 || remaining >= GRACE_EXTEND_THRESHOLD_MS {
            return None;
        }
        let next_commit = commit_at_ms.saturating_add(GRACE_HOVER_EXTEND_MS);
        *commit_at_ms = next_commit;
        *duration_ms = duration_ms.saturating_add(GRACE_HOVER_EXTEND_MS);
        toast.expires_at_ms = next_commit;
        toast.last_updated_ms = now_ms;
        toast.grace_extended = true;
        Some(next_commit)
    }

    /// Advance the deck to `now_ms`:
    /// - Removes and returns every [`ToastKind::GraceHold`] whose `commit_at_ms <= now_ms`.
    /// - Prunes expired [`ToastKind::Undoable`] and [`ToastKind::Info`] toasts.
    pub fn tick(&mut self, now_ms: i64) -> Vec<CommittedHold> {
        let mut committed = Vec::new();
        let existing = std::mem::take(&mut self.toasts);
        for toast in existing {
            match toast.kind {
                ToastKind::GraceHold {
                    op_id,
                    action_label,
                    commit_at_ms,
                    duration_ms,
                } => {
                    if now_ms >= commit_at_ms {
                        committed.push(CommittedHold {
                            toast_id: toast.id,
                            op_id,
                            action_label,
                            committed_at_ms: commit_at_ms,
                        });
                    } else {
                        self.toasts.push(AiToast {
                            kind: ToastKind::GraceHold {
                                op_id,
                                action_label,
                                commit_at_ms,
                                duration_ms,
                            },
                            ..toast
                        });
                    }
                }
                ToastKind::Undoable { expires_at_ms, .. } => {
                    if now_ms < expires_at_ms {
                        self.toasts.push(toast);
                    }
                }
                ToastKind::Info => {
                    if now_ms < toast.expires_at_ms {
                        self.toasts.push(toast);
                    }
                }
            }
        }
        committed
    }

    /// Earliest deadline (ms) across all live toasts for `tx.wake_at(...)`, or `None` when empty.
    pub fn next_wake_ms(&self) -> Option<i64> {
        self.toasts
            .iter()
            .map(|t| match t.kind {
                ToastKind::GraceHold { commit_at_ms, .. } => commit_at_ms,
                ToastKind::Undoable { expires_at_ms, .. } => expires_at_ms,
                ToastKind::Info => t.expires_at_ms,
            })
            .min()
    }

    /// Earliest wake timestamp (ms) including whole-second countdown ticks for live grace holds
    /// (for smooth `"6s" -> "5s" -> ...` UI updates without 60 Hz polling).
    pub fn next_countdown_wake_ms(&self, now_ms: i64) -> Option<i64> {
        self.toasts
            .iter()
            .map(|t| match t.kind {
                ToastKind::GraceHold { commit_at_ms, .. } => {
                    let rem = commit_at_ms.saturating_sub(now_ms);
                    if rem <= 1_000 {
                        commit_at_ms
                    } else {
                        let secs_left = (rem.saturating_add(999)) / 1_000;
                        let next_boundary = commit_at_ms
                            .saturating_sub((secs_left.saturating_sub(1)).saturating_mul(1_000));
                        next_boundary.min(commit_at_ms)
                    }
                }
                ToastKind::Undoable { expires_at_ms, .. } => expires_at_ms,
                ToastKind::Info => t.expires_at_ms,
            })
            .min()
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    fn evict_info_if_full(&mut self) {
        if self.toasts.len() >= MAX_TOASTS
            && let Some(pos) = self.toasts.iter().position(AiToast::is_evictable)
        {
            self.toasts.remove(pos);
        }
    }
}

fn toast_to_undo_target(toast: AiToast) -> Option<UndoTarget> {
    match toast.kind {
        ToastKind::GraceHold {
            op_id,
            action_label,
            ..
        } => Some(UndoTarget {
            toast_id: toast.id,
            op_id,
            op_ids: toast.op_ids,
            is_grace_hold: true,
            label: action_label,
        }),
        ToastKind::Undoable {
            op_id, undo_label, ..
        } => Some(UndoTarget {
            toast_id: toast.id,
            op_id,
            op_ids: toast.op_ids,
            is_grace_hold: false,
            label: undo_label,
        }),
        ToastKind::Info => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn key(id: &str) -> Key {
        Key::new("acct-1", id)
    }

    // ---- ArrivalHoldState tests ----

    #[test]
    fn arrival_hold_applies_immediately_when_idle_and_deduplicates() {
        let mut hold = ArrivalHoldState::new();
        assert_eq!(hold.pending_count(), 0);
        assert_eq!(hold.pill_label(), None);
        assert_eq!(hold.next_wake_ms(), None);

        let decision = hold.on_triage_arrivals(vec![key("a"), key("b"), key("a")], 1_000);
        assert_eq!(decision, HoldDecision::ApplyNow(vec![key("a"), key("b")]));
        assert_eq!(hold.pending_count(), 0);
        assert_eq!(hold.next_wake_ms(), None);
    }

    #[test]
    fn arrival_hold_buffers_during_keystroke_window_and_flushes_at_450ms() {
        let mut hold = ArrivalHoldState::new();
        hold.note_keystroke(1_000);
        assert_eq!(hold.key_typing_until_ms(), 1_000 + KEYSTROKE_HOLD_MS);

        let decision = hold.on_triage_arrivals(vec![key("t1")], 1_100);
        assert_eq!(
            decision,
            HoldDecision::Held {
                pending_count: 1,
                wake_at_ms: 1_000 + KEYSTROKE_HOLD_MS
            }
        );
        assert_eq!(hold.pill_label().as_deref(), Some("1 new"));
        assert_eq!(hold.next_wake_ms(), Some(1_450));

        // Still inside the 450ms keystroke window.
        assert!(hold.flush_due(1_449).is_empty());

        // Another keystroke extends the window to 1_850ms.
        hold.note_keystroke(1_400);
        assert_eq!(hold.next_wake_ms(), Some(1_850));
        assert!(hold.flush_due(1_500).is_empty());

        // Second arrival deduplicates t1 and appends t2.
        let decision2 = hold.on_triage_arrivals(vec![key("t1"), key("t2")], 1_600);
        assert_eq!(
            decision2,
            HoldDecision::Held {
                pending_count: 2,
                wake_at_ms: 1_850
            }
        );
        assert_eq!(hold.pill_label().as_deref(), Some("2 new"));

        // At 1_850ms the keystroke window expires and both flush in order.
        assert_eq!(hold.flush_due(1_850), vec![key("t1"), key("t2")]);
        assert_eq!(hold.pending_count(), 0);
        assert_eq!(hold.pill_label(), None);
        assert_eq!(hold.next_wake_ms(), None);
    }

    #[test]
    fn arrival_hold_hover_respects_max_hold_cap_so_rows_never_stick() {
        let mut hold = ArrivalHoldState::new();
        hold.note_pointer_hover(Some(key("hovered")), 2_000);
        assert_eq!(hold.hovered(), Some(&key("hovered")));

        let d = hold.on_triage_arrivals(vec![key("n1"), key("n2")], 2_100);
        let expected_cap = 2_100 + MAX_ARRIVAL_HOLD_MS;
        assert_eq!(
            d,
            HoldDecision::Held {
                pending_count: 2,
                wake_at_ms: expected_cap
            }
        );
        assert_eq!(hold.hold_deadline_ms(), Some(expected_cap));
        assert_eq!(hold.next_wake_ms(), Some(expected_cap));

        // Continuous arrivals do NOT push the max-hold cap further out.
        let d2 = hold.on_triage_arrivals(vec![key("n3"), key("n4")], 6_000);
        assert_eq!(
            d2,
            HoldDecision::Held {
                pending_count: 4,
                wake_at_ms: expected_cap
            }
        );
        assert_eq!(hold.pill_label().as_deref(), Some("4 new"));

        // Still held right before the cap even though pointer_active_until_ms elapsed.
        assert!(hold.flush_due(expected_cap - 1).is_empty());

        // Flushes at the cap even while pointer remains hovered on the row.
        assert_eq!(
            hold.flush_due(expected_cap),
            vec![key("n1"), key("n2"), key("n3"), key("n4")]
        );
        assert_eq!(hold.pending_count(), 0);
        assert_eq!(hold.hold_deadline_ms(), None);
        assert_eq!(hold.next_wake_ms(), None);
    }

    #[test]
    fn arrival_hold_pointer_leave_waits_for_trailing_grace_then_flushes() {
        let mut hold = ArrivalHoldState::new();
        hold.note_pointer_hover(Some(key("row")), 1_000);
        let _ = hold.on_triage_arrivals(vec![key("a")], 1_100);
        assert_eq!(hold.next_wake_ms(), Some(1_100 + MAX_ARRIVAL_HOLD_MS));

        // Leaving the row lowers next_wake_ms to the trailing pointer grace window (1_650).
        hold.note_pointer_hover(None, 1_200);
        assert_eq!(hold.hovered(), None);
        assert_eq!(hold.next_wake_ms(), Some(1_000 + POINTER_HOLD_MS));
        assert!(hold.flush_due(1_649).is_empty());
        assert_eq!(hold.flush_due(1_650), vec![key("a")]);
    }

    #[test]
    fn arrival_hold_flush_now_pill_click_empties_immediately() {
        let mut hold = ArrivalHoldState::new();
        hold.note_pointer_hover(Some(key("row")), 500);
        let _ = hold.on_triage_arrivals(vec![key("k1"), key("k2")], 600);
        assert_eq!(hold.pending_count(), 2);

        let flushed = hold.flush_now();
        assert_eq!(flushed, vec![key("k1"), key("k2")]);
        assert_eq!(hold.pending_count(), 0);
        assert_eq!(hold.pill_label(), None);
        assert_eq!(hold.hold_deadline_ms(), None);
        assert_eq!(hold.next_wake_ms(), None);
    }

    #[test]
    fn arrival_hold_flushes_stale_buffered_keys_on_new_arrival_after_idle() {
        let mut hold = ArrivalHoldState::new();
        hold.note_keystroke(1_000);
        let _ = hold.on_triage_arrivals(vec![key("first")], 1_100);

        // No explicit flush_due called; new arrival comes after keystroke window expired.
        let decision = hold.on_triage_arrivals(vec![key("second"), key("first")], 2_000);
        assert_eq!(
            decision,
            HoldDecision::ApplyNow(vec![key("first"), key("second")])
        );
        assert_eq!(hold.pending_count(), 0);
    }

    #[test]
    fn arrival_hold_empty_arrival_never_starts_hold() {
        let mut hold = ArrivalHoldState::new();
        hold.note_keystroke(1_000);
        assert_eq!(
            hold.on_triage_arrivals(vec![], 1_100),
            HoldDecision::ApplyNow(vec![])
        );
        assert_eq!(hold.hold_deadline_ms(), None);
        assert_eq!(hold.next_wake_ms(), None);
    }

    // ---- LearningOfferState tests ----

    #[test]
    fn learning_offer_triggers_on_third_distinct_thread_and_accept_emits_feedback() {
        let mut state = LearningOfferState::new();

        // Same thread toggled twice only counts once.
        assert!(
            state
                .record_see_full(key("t1"), "Billing@Stripe.com", "Stripe", 100)
                .is_none()
        );
        assert!(
            state
                .record_see_full(key("t1"), "billing@stripe.com", "Stripe", 200)
                .is_none()
        );
        assert_eq!(state.seen_count("billing@stripe.com"), 1);

        // Second distinct thread: still below LEARNING_OFFER_AT (3).
        assert!(
            state
                .record_see_full(key("t2"), "billing@stripe.com", "Stripe", 300)
                .is_none()
        );
        assert_eq!(state.seen_count("billing@stripe.com"), 2);
        assert!(state.pending().is_none());

        // Third distinct thread triggers the banner.
        let offer = state
            .record_see_full(key("t3"), "billing@stripe.com", "Stripe", 400)
            .expect("third distinct see_full should trigger offer");
        assert_eq!(offer.thread_key, key("t3"));
        assert_eq!(offer.sender, "billing@stripe.com");
        assert_eq!(offer.label, "Stripe");
        assert_eq!(offer.prompt, "Always open emails from Stripe in full?");
        assert_eq!(offer.shown_at_ms, 400);
        assert!(state.pending_for(&key("t3")).is_some());
        assert!(state.pending_for(&key("t2")).is_none());

        // Accepting produces TriageFeedback with Treatment::Full + remember_sender: true.
        let fb = state.accept().expect("accept should emit TriageFeedback");
        assert_eq!(
            fb,
            TriageFeedback {
                thread_key: key("t3"),
                bucket: None,
                section: None,
                treatment: Some(Treatment::Full),
                remember_sender: true,
            }
        );
        assert!(state.pending().is_none());
        assert!(state.accept().is_none());
        assert!(state.is_accepted("BILLING@STRIPE.COM"));

        // Further toggles for the accepted sender never nag again.
        assert!(
            state
                .record_see_full(key("t4"), "billing@stripe.com", "Stripe", 500)
                .is_none()
        );
        assert!(!state.offer_now(key("t4"), "billing@stripe.com", "Stripe", 500));
    }

    #[test]
    fn learning_offer_dismiss_suppresses_sender_for_session_without_blocking_others() {
        let mut state = LearningOfferState::new();
        assert!(state.offer_now(key("a1"), "news@acme.io", "", 1_000));
        let pending = state.pending().expect("offer should be pending");
        // Empty label falls back to normalized sender.
        assert_eq!(pending.label, "news@acme.io");
        assert_eq!(
            pending.prompt,
            "Always open emails from news@acme.io in full?"
        );

        assert!(state.dismiss());
        assert!(!state.dismiss());
        assert!(state.pending().is_none());
        assert!(state.is_dismissed("NEWS@ACME.IO"));

        // Dismissed sender never triggers again via record_see_full or offer_now.
        for i in 0..5 {
            assert!(
                state
                    .record_see_full(key(&format!("a{i}")), "news@acme.io", "Acme", 2_000 + i)
                    .is_none()
            );
        }
        assert!(!state.offer_now(key("a9"), "news@acme.io", "Acme", 3_000));

        // Another sender still works normally.
        assert!(state.offer_now(key("b1"), "ada@example.com", "Ada", 3_100));
        assert_eq!(
            state.pending().map(|o| o.prompt.as_str()),
            Some("Always open emails from Ada in full?")
        );
    }

    #[test]
    fn learning_offer_ignores_empty_sender_and_clear_pending_does_not_dismiss() {
        let mut state = LearningOfferState::new();
        assert!(
            state
                .record_see_full(key("t1"), "   ", "Nobody", 100)
                .is_none()
        );
        assert!(!state.offer_now(key("t1"), "", "Nobody", 100));

        assert!(state.offer_now(key("t2"), "ops@example.com", "Ops", 200));
        state.clear_pending_for(&key("t2"));
        assert!(state.pending().is_none());
        assert!(!state.is_dismissed("ops@example.com"));
        assert!(state.offer_now(key("t3"), "ops@example.com", "Ops", 300));
    }

    // ---- AiToastDeck tests ----

    #[test]
    fn toast_deck_coalesces_rapid_repeated_actions_within_1800ms() {
        let mut deck = AiToastDeck::new();
        let id1 = deck.push_undoable(
            "op-1",
            "Archived",
            "Undo",
            Some(CoalesceKind::Archive),
            1_000,
        );
        let id2 = deck.push_undoable(
            "op-2",
            "Archived",
            "Undo",
            Some(CoalesceKind::Archive),
            2_000,
        );
        let id3 = deck.push_undoable(
            "op-3",
            "Archived",
            "Undo",
            Some(CoalesceKind::Archive),
            3_800, // exactly 1800ms after 2_000
        );

        assert_eq!(id1, id2);
        assert_eq!(id2, id3);
        assert_eq!(deck.len(), 1);

        let toast = deck.get(id1).expect("coalesced toast exists");
        assert_eq!(toast.message, "Archived 3 threads");
        assert_eq!(toast.count, 3);
        assert_eq!(toast.op_ids, vec!["op-1", "op-2", "op-3"]);
        assert_eq!(toast.expires_at_ms, 3_800 + UNDO_TOAST_MS);

        // Pushing past the 1.8s window creates a separate toast.
        let id4 = deck.push_undoable(
            "op-4",
            "Archived",
            "Undo",
            Some(CoalesceKind::Archive),
            3_800 + COALESCE_WINDOW_MS + 1,
        );
        assert_ne!(id4, id1);
        assert_eq!(deck.len(), 2);

        // Cmd+Z pops the newest (id4) first, then the 3-op coalesced toast (id1).
        let u1 = deck.pop_latest_undo(6_000).expect("pops id4");
        assert_eq!(u1.toast_id, id4);
        assert_eq!(u1.op_ids, vec!["op-4"]);
        assert!(!u1.is_grace_hold);

        let u2 = deck.pop_latest_undo(6_000).expect("pops coalesced id1");
        assert_eq!(u2.toast_id, id1);
        assert_eq!(u2.op_id, "op-3");
        assert_eq!(u2.op_ids, vec!["op-1", "op-2", "op-3"]);
        assert!(deck.is_empty());
    }

    #[test]
    fn toast_deck_evicts_info_first_and_never_silently_evicts_undo_or_holds() {
        let mut deck = AiToastDeck::new();
        let i1 = deck.push_info("Copied 111 222", 1_000);
        let u1 = deck.push_undoable("op-1", "Archived", "Undo", None, 1_100);
        let i2 = deck.push_info("Copied 333 444", 1_200);
        assert_eq!(deck.len(), 3);

        // 4th toast evicts the oldest Info toast (i1), keeping u1 and i2.
        let u2 = deck.push_undoable("op-2", "Snoozed", "Undo", None, 1_300);
        assert_eq!(deck.len(), 3);
        assert!(deck.get(i1).is_none());
        assert!(deck.get(u1).is_some());
        assert!(deck.get(i2).is_some());
        assert!(deck.get(u2).is_some());

        // 5th toast evicts remaining Info toast (i2).
        let h1 = deck.push_unsubscribe_hold("unsub-1", "Daily Digest", 1_400);
        assert_eq!(deck.len(), 3);
        assert!(deck.get(i2).is_none());

        // 6th toast with 3 non-evictable toasts present MUST NOT evict any of them!
        let u3 = deck.push_undoable("op-3", "Moved", "Undo", None, 1_500);
        assert_eq!(deck.len(), 4);
        assert_eq!(deck.overflow_count(), 1);
        assert!(deck.get(u1).is_some());
        assert!(deck.get(u2).is_some());
        assert!(deck.get(h1).is_some());
        assert!(deck.get(u3).is_some());

        // Visible slice caps at MAX_TOASTS = 3 and keeps the active GraceHold visible.
        let visible_ids: Vec<u64> = deck.visible().into_iter().map(|t| t.id).collect();
        assert_eq!(visible_ids, vec![u2, h1, u3]);
    }

    #[test]
    fn toast_deck_grace_hold_cancellation_vs_commit_and_undo_priority() {
        let mut deck = AiToastDeck::new();
        let unsub_id = deck.push_unsubscribe_hold("unsub-1", "Promo Co", 1_000);
        let rsvp_id = deck.push_rsvp_hold("rsvp-1", "Yes", 1_500);
        let arch_id = deck.push_undoable("arch-1", "Archived", "Undo", None, 2_000);

        assert_eq!(
            deck.get(unsub_id)
                .map(|t| (t.message.as_str(), t.expires_at_ms)),
            Some(("Unsubscribing from Promo Co", 1_000 + GRACE_UNSUB_MS))
        );
        assert_eq!(
            deck.get(rsvp_id)
                .map(|t| (t.message.as_str(), t.expires_at_ms)),
            Some(("Replying Yes", 1_500 + GRACE_RSVP_MS))
        );
        assert_eq!(deck.next_wake_ms(), Some(7_000));

        // Cmd+Z prioritizes the newest live GraceHold (rsvp_id) over the newer Undoable (arch_id)!
        let undone = deck
            .pop_latest_undo(2_500)
            .expect("aborts rsvp grace hold first");
        assert_eq!(undone.toast_id, rsvp_id);
        assert_eq!(undone.op_id, "rsvp-1");
        assert!(undone.is_grace_hold);
        assert_eq!(undone.label, "Send RSVP");

        // Before 7_000ms nothing commits.
        assert!(deck.tick(6_999).is_empty());

        // At 7_000ms unsub_id commits, while rsvp_id was cancelled and arch_id is still live.
        let committed = deck.tick(7_000);
        assert_eq!(
            committed,
            vec![CommittedHold {
                toast_id: unsub_id,
                op_id: "unsub-1".to_owned(),
                action_label: "Unsubscribe".to_owned(),
                committed_at_ms: 7_000,
            }]
        );
        assert_eq!(deck.len(), 1);
        assert!(deck.get(arch_id).is_some());
        assert_eq!(deck.next_wake_ms(), Some(2_000 + UNDO_TOAST_MS));

        // At 11_000ms arch_id expires and is pruned.
        assert!(deck.tick(11_000).is_empty());
        assert!(deck.is_empty());
        assert_eq!(deck.next_wake_ms(), None);
    }

    #[test]
    fn toast_deck_targeted_cancel_commit_now_and_hover_extension() {
        let mut deck = AiToastDeck::new();
        let h1 = deck.push_unsubscribe_hold("unsub-a", "Store", 1_000); // commits at 7_000
        let h2 = deck.push_rsvp_hold("rsvp-b", "Maybe", 2_000); // commits at 9_000

        // Hover extension does not trigger when >= 2s remain.
        assert_eq!(deck.extend_grace_on_hover(h1, 4_500), None);

        // Hover extension triggers once when < 2s remain (7_000 - 5_500 = 1_500ms).
        assert_eq!(deck.extend_grace_on_hover(h1, 5_500), Some(10_000));
        // Second hover does not extend again.
        assert_eq!(deck.extend_grace_on_hover(h1, 8_500), None);
        assert_eq!(deck.next_wake_ms(), Some(9_000));

        // Commit h2 immediately ("Send now").
        let committed_now = deck.commit_hold_now(h2, 6_000).expect("commits h2");
        assert_eq!(committed_now.op_id, "rsvp-b");
        assert_eq!(committed_now.committed_at_ms, 6_000);

        // Targeted cancel by op_id cancels h1 before its extended 10_000 deadline.
        let cancelled = deck.cancel_by_op("unsub-a", 9_500).expect("cancels h1");
        assert_eq!(cancelled.toast_id, h1);
        assert!(cancelled.is_grace_hold);
        assert!(deck.tick(12_000).is_empty());
        assert!(deck.is_empty());
    }

    #[test]
    fn toast_deck_countdown_wake_and_ergonomics_combined_next_wake() {
        let mut erg = AiErgonomics::new();
        assert_eq!(erg.next_wake_ms(), None);

        // Hold an arrival during keystroke: wakes at 1_450.
        erg.arrival_hold.note_keystroke(1_000);
        let _ = erg.arrival_hold.on_triage_arrivals(vec![key("m1")], 1_100);
        assert_eq!(erg.next_wake_ms(), Some(1_450));

        // Push a 6s grace hold at 1_200 (commits at 7_200): arrival hold still wakes sooner.
        let h = erg.toasts.push_unsubscribe_hold("u1", "Shop", 1_200);
        assert_eq!(erg.next_wake_ms(), Some(1_450));
        assert_eq!(erg.toasts.get(h).map(|t| t.remaining_secs(1_200)), Some(6));
        assert_eq!(erg.toasts.next_countdown_wake_ms(1_200), Some(2_200));
        assert_eq!(erg.toasts.next_countdown_wake_ms(6_500), Some(7_200));

        // Once arrival hold flushes, combined wake advances to the grace hold's commit deadline.
        let _ = erg.arrival_hold.flush_due(1_450);
        assert_eq!(erg.next_wake_ms(), Some(7_200));

        // Once grace hold commits, combined wake returns None.
        let committed = erg.toasts.tick(7_200);
        assert_eq!(committed.len(), 1);
        assert_eq!(erg.next_wake_ms(), None);
    }

    #[test]
    fn arrival_hold_clear_pointer_reset_and_cap_on_new_arrival() {
        let mut hold = ArrivalHoldState::with_windows(500, 300, 1_000);
        hold.note_pointer_hover(Some(key("row")), 100);
        let _ = hold.on_triage_arrivals(vec![key("a")], 200);
        assert!(hold.contains(&key("a")));
        assert_eq!(hold.hold_deadline_ms(), Some(1_200));

        // Arriving at or past the max-hold cap while still hovered flushes existing + new.
        let decision = hold.on_triage_arrivals(vec![key("b")], 1_200);
        assert_eq!(decision, HoldDecision::ApplyNow(vec![key("a"), key("b")]));
        assert_eq!(hold.pending_count(), 0);

        // clear_pointer drops hover and trailing pointer grace immediately.
        let _ = hold.on_triage_arrivals(vec![key("c")], 1_300);
        assert_eq!(hold.pending_count(), 1);
        hold.clear_pointer();
        assert_eq!(hold.hovered(), None);
        assert_eq!(hold.pointer_active_until_ms(), 0);
        assert_eq!(hold.flush_due(1_300), vec![key("c")]);

        // reset clears everything cleanly (e.g. on scope switch).
        hold.note_keystroke(2_000);
        let _ = hold.on_triage_arrivals(vec![key("d")], 2_050);
        hold.reset();
        assert_eq!(hold.pending_count(), 0);
        assert_eq!(hold.next_wake_ms(), None);
        assert!(!hold.is_interaction_active(2_050));
    }

    #[test]
    fn toast_deck_expired_entries_not_popped_dismiss_guards_holds_and_progress_clamps() {
        let mut deck = AiToastDeck::new();
        let info_id = deck.push_info("Copied code", 1_000);
        let move_id = deck.push_undoable(
            "mv-1",
            "Moved to Newsletters",
            "Undo",
            Some(CoalesceKind::MoveBucket("Newsletters".to_owned())),
            1_000,
        );
        let _ = deck.push_undoable(
            "mv-2",
            "Moved to Newsletters",
            "Undo",
            Some(CoalesceKind::MoveBucket("Newsletters".to_owned())),
            1_500,
        );
        assert_eq!(
            deck.get(move_id).map(|t| t.message.as_str()),
            Some("Moved 2 threads to Newsletters")
        );

        let hold_id = deck.push_unsubscribe_hold("unsub-z", "", 2_000);
        assert_eq!(
            deck.get(hold_id).map(|t| t.message.as_str()),
            Some("Unsubscribing")
        );
        // Progress clamps cleanly across start, midpoint, and expiry.
        assert!((deck.get(hold_id).unwrap().progress(2_000) - 1.0).abs() < 1e-5);
        assert!((deck.get(hold_id).unwrap().progress(5_000) - 0.5).abs() < 1e-5);
        assert_eq!(deck.get(hold_id).unwrap().progress(9_000), 0.0);

        // dismiss_toast cannot silently drop a live GraceHold, but can dismiss Info.
        assert!(!deck.dismiss_toast(hold_id));
        assert!(deck.dismiss_toast(info_id));
        assert!(deck.get(info_id).is_none());

        // At 12_000ms both the hold (8_000) and undoable (10_500) are expired -> pop_latest_undo returns None.
        assert!(deck.pop_latest_undo(12_000).is_none());
        assert!(deck.cancel_toast(hold_id, 12_000).is_none());

        // tick(12_000) still commits the un-cancelled hold and prunes the expired undoable.
        let committed = deck.tick(12_000);
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0].op_id, "unsub-z");
        assert!(deck.is_empty());
    }
}
