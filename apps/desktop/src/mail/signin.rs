//! Sign-in mail in the inbox: a magic link or a one-time code that just came, offered where the
//! person is looking (parts/signin.rs draws it). inbox_core::signin reads the words, the engine
//! adds what only the message has (its link, when it stops working: Summary.signin), and the
//! code comes from glance.rs's own rule over the row's subject and start.
//!
//! Where they come from: the newest conversations of every inbox, all splits, asked of the
//! engine whenever the directory moves on (a sign-in filed under Other still shows on
//! Important), and the list on screen. Nothing here is kept on disk: a sign-in lasts an hour at
//! most, and what was used or put away is remembered for this session.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use inbox_api::{Answer, Count, Fault, HomeSection, Key, ListPage, Row, Summary, ViewQuery};
use inbox_core::signin as words;
use inbox_core::{MailScope, PresetId, Route};

use super::{Effects, Mail, Req};

/// Ephemeral Home tab slug for active fresh sign-in codes and magic login links.
/// Only rendered in the Inbox top tab bar while ≥ 1 fresh sign-in is active.
pub const HOME_SIGNINS: &str = "signins";

/// How long a newly arrived sign-in stays pinned in its specific arrival toast (Phase 1) before
/// reverting to the resting summary pill (Phase 2).
pub const ARRIVAL_WINDOW: Duration = Duration::from_secs(8);

/// Small cushion added when scheduling `tx.wake_at(...)` so the wake always fires after
/// `ARRIVAL_WINDOW` has elapsed on `Instant::now()`.
const ARRIVAL_WAKE_EPSILON_SECS: f64 = 0.02;

/// How many of the inboxes' newest conversations are looked at.
const PAGE: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A magic link: one press signs in.
    Link,
    /// A one-time code to type.
    Code,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignIn {
    pub kind: Kind,
    /// Who it signs in to: "Harbor" of "Sign in to Harbor", else the sender's name.
    pub service: String,
    /// The code as it's typed.
    pub code: Option<String>,
    /// https, on the sender's own domain (the engine's reading). None: Open opens the mail.
    pub link: Option<String>,
    /// When it stops counting (ms since the Unix epoch).
    pub ends: i64,
    /// Whether ends is the mail's own word ("expires in 15 minutes"), and may be told as such: not
    /// the 15-minute rule, nor the hour after which one that lasts longer stops being offered.
    pub stated: bool,
}

#[derive(Clone, Debug)]
pub struct Found {
    pub key: Key,
    pub date_ms: i64,
    pub sign: SignIn,
}

/// The fresh sign-ins as last counted, with what they were counted at: the page's and the
/// list's versions, and the second.
type Counted = Option<((u64, u64, i64), Rc<Vec<Found>>)>;

/// FNV-1a over every field `of_row` reads, so a row is reclassified only when its content changes.
fn row_stamp(t: &Summary) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for b in (bytes.len() as u64).to_le_bytes().iter().chain(bytes.iter()) {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    let f = &t.facts;
    mix(&[u8::from(t.impostor.is_some())]);
    mix(&f.date.to_le_bytes());
    mix(f.subject.as_bytes());
    mix(f.preview.as_bytes());
    mix(f.sender.as_bytes());
    match &t.signin {
        Some(s) => {
            mix(&[1, u8::from(s.link.is_some()), u8::from(s.expires.is_some())]);
            if let Some(link) = &s.link {
                mix(link.as_bytes());
            }
            mix(s.code_to_copy.as_deref().unwrap_or("").as_bytes());
            if let Some(exp) = s.expires {
                mix(&exp.to_le_bytes());
            }
        }
        None => mix(&[0]),
    }
    h
}

/// The sign-ins' state in the mail model.
#[derive(Default)]
pub(super) struct SignIns {
    /// The newest conversations of every inbox, as the engine last answered.
    page: Vec<Summary>,
    /// Fresh sign-in summaries seen in loaded list pages (e.g. `Updates`) before `Req::SignIns`
    /// answers, so filtering them out of `Updates` never drops them from `Sign-ins`.
    cached_rows: HashMap<Key, Summary>,
    /// The directory revision the page was asked at, and whether that ask is out.
    asked: Option<u64>,
    busy: bool,
    /// Copied, opened or put away here: not offered again.
    used: HashSet<Key>,
    /// Keys whose bottom floating toast was dismissed via `×`: hides the toast until a newer
    /// fresh sign-in arrives, while keeping the ephemeral `Sign-ins` tab visible.
    toast_dismissed: HashSet<Key>,
    /// Active sign-in keys already observed in this session; keys present on initial load are
    /// recorded here so startup never fires a fresh-arrival toast.
    known_keys: HashSet<Key>,
    /// Becomes `true` once the first `Req::SignIns` snapshot has been observed.
    baseline_loaded: bool,
    /// A sign-in that arrived while the app was running, paired with its arrival instant.
    /// Drives Phase 1 (specific arrival toast) for `ARRIVAL_WINDOW` (8 s).
    fresh_arrival: Option<(Key, Instant)>,
    /// Each one offered and how long it has, as last drawn (`signin_tick`).
    said: Vec<(Key, String)>,
    /// Moves on whenever what's offered may have changed (a page, a use, an expiry).
    rev: u64,
    /// What was offered at the last count, kept for the frame's readers.
    found: RefCell<Counted>,
    /// `updates_signin_counts` as last counted, at the same and the list's revision.
    in_updates: std::cell::Cell<Option<((u64, u64, u64, u64, i64), (usize, usize))>>,
    /// Per-row classification cache keyed by conversation key and content stamp, so publishing
    /// more rows or advancing the clock never reclassifies already-inspected rows.
    classified: RefCell<HashMap<Key, (u64, Option<SignIn>)>>,
}

impl SignIns {
    fn classify(&self, t: &Summary) -> Option<SignIn> {
        if t.impostor.is_some() {
            return None;
        }
        let at = row_stamp(t);
        if let Some((s, cached)) = self.classified.borrow().get(&t.key)
            && *s == at
        {
            return cached.clone();
        }
        let res = of_row(t);
        let mut map = self.classified.borrow_mut();
        if map.len() >= 4096 {
            map.clear();
        }
        map.insert(t.key.clone(), (at, res.clone()));
        res
    }
}

/// A row's sign-in, read from its subject, its start and the engine's facts (its code from those alone); None on mail the
/// impostor guard flags, on mail that asks for a device code and on everything that isn't one.
pub fn of_row(t: &Summary) -> Option<SignIn> {
    let f = &t.facts;
    if t.impostor.is_some() || !words::intent(&f.subject, &f.preview) || words::asks_for_device_code(&f.subject, &f.preview) {
        return None;
    }
    let facts = t.signin.clone().unwrap_or_default();
    if facts.device_code {
        return None;
    }
    let expires = facts.expires.or_else(|| words::lasts(&f.preview).map(|ms| f.date + ms));
    let ends = words::ends(f.date, expires);
    let service = words::service(&f.subject, &f.sender);
    let make = |kind, code, link| Some(SignIn { kind, service: service.clone(), code, link, ends, stated: expires == Some(ends) });
    if let Some(code) = facts.code_to_copy {
        return make(Kind::Code, Some(code), None);
    }
    if facts.link.is_some() || words::says_link(&f.subject) {
        return make(Kind::Link, None, facts.link);
    }
    None
}

/// The engine's ask for the page: the inboxes' newest, every split.
pub(crate) fn query() -> ViewQuery {
    ViewQuery { route: Route { scope: MailScope::Inboxes, all: true, ..Route::default() }, limit: PAGE, passive: true, ..ViewQuery::new(PresetId::Column) }
}

/// "expires in 14 min", or how long ago it came when it states no expiry.
pub fn when_words(s: &SignIn, date_ms: i64, now_ms: i64) -> String {
    if s.stated {
        let left = ((s.ends - now_ms).max(0) + 59_999) / 60_000;
        return format!("expires in {left} min");
    }
    match (now_ms - date_ms) / 60_000 {
        ..=0 => "just now".to_owned(),
        n => format!("{n} min ago"),
    }
}

/// When `when_words` next says something else.
fn words_change(s: &SignIn, date_ms: i64, now_ms: i64) -> i64 {
    if s.stated {
        let left = ((s.ends - now_ms).max(0) + 59_999) / 60_000;
        return s.ends - (left - 1).max(0) * 60_000;
    }
    date_ms + ((now_ms - date_ms).max(0) / 60_000 + 1) * 60_000
}

impl Mail {
    /// The now sign-ins are counted at: the clock as the app keeps it.
    fn signin_now(&self) -> i64 {
        self.clock.now_ms
    }

    /// Whether the list is currently showing the ephemeral `Sign-ins` Home tab.
    pub fn in_signins_tab(&self) -> bool {
        self.splits_here() && (self.route.tab == Some(HOME_SIGNINS) || self.list.active_tab == Some(HOME_SIGNINS))
    }

    /// Whether `key` is currently removed locally (optimistic archive/trash) before the engine's
    /// next refresh answers.
    fn signin_locally_removed(&self, key: &Key) -> bool {
        self.list.removed.contains(key)
            || self.local.iter().any(|e| {
                !e.stays
                    && matches!(e.edit, super::Edit::Archive | super::Edit::Trash)
                    && matches!(&e.target, super::Target::Thread(k) if k == key)
            })
    }

    /// Every fresh sign-in in the inbox not used or put away here, newest first.
    pub fn signins(&self) -> Rc<Vec<Found>> {
        let now = self.signin_now();
        let stamp = (self.signins.rev, self.list.version, now / 1000);
        if let Some((s, v)) = self.signins.found.borrow().as_ref()
            && *s == stamp
        {
            return v.clone();
        }
        let mut seen: HashSet<&Key> = HashSet::new();
        let mut out = Vec::new();
        let held = self.list.held().iter().filter_map(|r| match r {
            Row::Thread(t) | Row::Member { row: t, .. } => Some(t),
            _ => None,
        });
        for t in self.signins.page.iter().chain(self.signins.cached_rows.values()).chain(held) {
            // Sign-ins never count outside [-AHEAD_MS, LONGEST_MS): skip stale rows cheaply before
            // hashing keys or running text classification.
            if !(-words::AHEAD_MS..words::LONGEST_MS).contains(&now.saturating_sub(t.facts.date)) {
                continue;
            }
            if !seen.insert(&t.key) || self.signins.used.contains(&t.key) || self.signin_locally_removed(&t.key) {
                continue;
            }
            if let Some(sign) = self.signins.classify(t).filter(|s| words::fresh(t.facts.date, Some(s.ends), now) && now < s.ends) {
                out.push(Found { key: t.key.clone(), date_ms: t.facts.date, sign });
            }
        }
        out.sort_by_key(|f| std::cmp::Reverse(f.date_ms));
        let v = Rc::new(out);
        *self.signins.found.borrow_mut() = Some((stamp, v.clone()));
        v
    }

    /// Those of the inbox on screen: one account's own has only its own, in its tab and its counts.
    /// (The toast says every account's: a code is wanted wherever the person is.)
    pub fn signins_here(&self) -> usize {
        self.signins().iter().filter(|f| self.signin_here(&f.key)).count()
    }
    fn signin_here(&self, key: &Key) -> bool {
        self.dir.account_of(&self.route.scope).is_none_or(|a| a.info.id == key.account)
    }

    /// Active fresh sign-ins for the bottom floating toast: returns all active fresh sign-ins when
    /// at least one is not in `toast_dismissed`, or an empty slice once the user dismisses the
    /// current set (reappearing automatically if a newer fresh code/link arrives).
    pub fn toast_signins(&self) -> Vec<Found> {
        let all = self.signins();
        if all.iter().any(|f| !self.signins.toast_dismissed.contains(&f.key)) {
            (*all).clone()
        } else {
            Vec::new()
        }
    }

    /// Full `Summary` rows for the inbox's currently active fresh sign-ins, newest first, for rendering
    /// the ephemeral `Sign-ins` Home tab.
    pub fn signin_summaries(&self) -> Vec<Summary> {
        let now = self.signin_now();
        let mut seen: HashSet<Key> = HashSet::new();
        let mut out: Vec<Summary> = Vec::new();
        let held = self.list.held().iter().filter_map(|r| match r {
            Row::Thread(t) | Row::Member { row: t, .. } => Some(t),
            _ => None,
        });
        for t in self.signins.page.iter().chain(self.signins.cached_rows.values()).chain(held) {
            if !(-words::AHEAD_MS..words::LONGEST_MS).contains(&now.saturating_sub(t.facts.date)) {
                continue;
            }
            if self.signins.used.contains(&t.key) || self.signin_locally_removed(&t.key) {
                continue;
            }
            if !self.signin_here(&t.key) || !seen.insert(t.key.clone()) {
                continue;
            }
            if self.signins.classify(t).is_some_and(|s| words::fresh(t.facts.date, Some(s.ends), now) && now < s.ends) {
                out.push(t.clone());
            }
        }
        out.sort_by_key(|s| std::cmp::Reverse(s.facts.date));
        out
    }

    /// Active fresh sign-in `(total, unread)` threads that came from `Updates` (so `Updates`
    /// excludes them from its count badge while they live in the ephemeral `Sign-ins` tab).
    pub(super) fn updates_signin_counts(&self) -> (usize, usize) {
        // The tabs, the sidebar and the toast each ask, every time the window is built: counted
        // once for what `signins` counts once.
        // (The list's revision too: an archive from search takes a sign-in out that isn't in the
        // rows held, so their version stands.)
        let stamp = (self.signins.rev, self.epoch, self.list.version, self.revs.list, self.signin_now() / 1000);
        if let Some((at, counts)) = self.signins.in_updates.get()
            && at == stamp
        {
            return counts;
        }
        let mut total = 0usize;
        let mut unread = 0usize;
        for s in self.signin_summaries() {
            let in_updates = match s.triage.as_ref().and_then(|tr| tr.section) {
                None | Some(HomeSection::Updates) => true,
                Some(HomeSection::NeedsYou | HomeSection::NewPeople | HomeSection::WaitingOn) => false,
            };
            if in_updates {
                total += 1;
                if s.facts.unread {
                    unread += 1;
                }
            }
        }
        self.signins.in_updates.set(Some((stamp, (total, unread))));
        (total, unread)
    }

    /// Cache any fresh sign-in summaries seen in incoming rows (e.g., an `Updates` page) before
    /// filtering them out of `Updates`, so switching to `Sign-ins` immediately has them.
    pub(super) fn remember_signin_summaries(&mut self, rows: &[Row]) {
        let now = self.signin_now();
        let mut changed = false;
        let mut moved = false;
        for r in rows {
            let (Row::Thread(t) | Row::Member { row: t, .. }) = r else { continue };
            if !(-words::AHEAD_MS..words::LONGEST_MS).contains(&now.saturating_sub(t.facts.date)) {
                continue;
            }
            if self.signins.used.contains(&t.key) || self.signin_locally_removed(&t.key) {
                continue;
            }
            if self.signins.classify(t).is_some_and(|s| words::fresh(t.facts.date, Some(s.ends), now) && now < s.ends) {
                match self.signins.cached_rows.insert(t.key.clone(), t.clone()) {
                    None => changed = true,
                    // Read, or sorted, since: the badges count it anew.
                    Some(was) => moved |= was != *t,
                }
            }
        }
        if changed || moved {
            self.signins.rev += 1;
            *self.signins.found.borrow_mut() = None;
            self.signins.in_updates.set(None);
        }
        if changed {
            self.note_signin_arrivals(false, Instant::now());
        }
    }

    /// Build the synthetic `ListPage` for the ephemeral `Sign-ins` Home tab, preserving day
    /// headings and the existing Home section counts.
    pub(super) fn signins_list_page(&self) -> ListPage {
        let summaries = self.signin_summaries();
        let unread = summaries.iter().filter(|s| s.facts.unread).count();
        let mut rows: Vec<Row> = Vec::with_capacity(summaries.len() + 2);
        let mut current_heading: Option<String> = None;
        let mut heading_idx: Option<usize> = None;
        for s in &summaries {
            let label = self.day_heading(s.facts.date);
            if current_heading.as_deref() != Some(label.as_str()) {
                heading_idx = Some(rows.len());
                rows.push(Row::Heading { key: format!("signins-{label}"), label: label.clone(), count: 0 });
                current_heading = Some(label);
            }
            if let Some(hi) = heading_idx
                && let Row::Heading { count, .. } = &mut rows[hi]
            {
                *count += 1;
            }
            rows.push(Row::Thread(s.clone()));
        }
        ListPage {
            first_ordinal: 0,
            first_conversation: 0,
            revision: self.list.revision,
            epoch: self.list.epoch,
            clock: self.clock,
            title: "Sign-ins".to_owned(),
            rows_total: rows.len(),
            count: Count { total: summaries.len(), unread },
            rows,
            next: None,
            sections: self.list.sections.clone(),
            tabs: self.list.tabs.clone(),
            active_tab: Some(HOME_SIGNINS),
        }
    }

    /// Keep the active list view synchronized when fresh sign-ins appear, are copied/archived, or
    /// expire:
    /// - If viewing `Sign-ins` and the last sign-in cleared, smoothly return to `Needs you`.
    /// - If viewing `Sign-ins` and active sign-ins remain, refresh the synthetic list in-place.
    /// - If viewing `Updates`, exclude any newly-active fresh sign-ins from `Updates`.
    pub(super) fn sync_signins_view(&mut self, fx: &mut Effects) {
        if self.in_signins_tab() {
            if self.signins_here() == 0 {
                let target = Route {
                    scope: self.route.scope.clone(),
                    stack: None,
                    tab: Some(inbox_core::views::HOME_NEEDS_YOU),
                    all: self.plain(),
                    more: false,
                    ..self.route.clone()
                };
                self.go_to(target, fx);
            } else {
                let page = self.signins_list_page();
                self.land(super::List::from_page(page), true, fx);
            }
        } else if self.splits_here() && self.list.active_tab == Some(inbox_core::views::HOME_UPDATES) {
            let keys: HashSet<Key> = self.signins().iter().map(|f| f.key.clone()).collect();
            if !keys.is_empty() && self.list.exclude_keys(&keys) {
                self.revs.list += 1;
            }
        }
    }

    /// A row's own sign-in action (`Copy 705218` / `Sign in`), shown on every active fresh sign-in
    /// row (including when only 1 fresh sign-in is active, now that the bulky top banner is gone).
    pub fn signin_of_row(&self, key: &Key) -> Option<Found> {
        self.signins().iter().find(|f| f.key == *key).cloned()
    }

    /// A row's sign-in while it's fresh, however many there are (its spoken label).
    pub fn signin_fresh(&self, key: &Key) -> Option<Found> {
        self.signins().iter().find(|f| f.key == *key).cloned()
    }

    /// Cached row classification shared with `smart::fresh_code`.
    pub(super) fn classify_signin(&self, t: &Summary) -> Option<SignIn> {
        self.signins.classify(t)
    }

    /// `(is_fresh, shows_row_action)` for `key` without cloning `Found` on virtual row builds.
    pub fn signin_row_state(&self, key: &Key) -> (bool, bool) {
        let fresh = self.signins().iter().any(|f| f.key == *key);
        (fresh, fresh)
    }

    /// What the list's rows show of sign-ins moved on (for the list's version).
    pub fn signins_rev(&self) -> u64 {
        self.signins.rev
    }

    /// Used (copied, opened) or put away: offered no more.
    pub(super) fn use_signins(&mut self, keys: impl IntoIterator<Item = Key>) {
        for key in keys {
            self.signins.cached_rows.remove(&key);
            if self.signins.fresh_arrival.as_ref().is_some_and(|(k, _)| *k == key) {
                self.signins.fresh_arrival = None;
            }
            self.signins.used.insert(key);
        }
        self.signins.rev += 1;
        *self.signins.found.borrow_mut() = None;
        self.signins.in_updates.set(None);
        self.revs.list += 1;
    }

    /// Dismiss the bottom floating sign-in toast for `keys`: hides the toast until a newer fresh
    /// sign-in arrives, without clearing the ephemeral `Sign-ins` tab.
    pub(super) fn dismiss_signin_toast(&mut self, keys: impl IntoIterator<Item = Key>) {
        self.signins.toast_dismissed.extend(keys);
        self.signins.fresh_arrival = None;
        self.signins.rev += 1;
        self.revs.list += 1;
    }

    /// Manually trigger Phase 1 (fresh arrival toast) for `key` starting now.
    #[allow(dead_code)]
    pub fn trigger_signin_arrival(&mut self, key: Key) {
        self.trigger_signin_arrival_at(key, Instant::now());
    }

    /// Manually trigger Phase 1 (fresh arrival toast) for `key` at an explicit `Instant`.
    pub fn trigger_signin_arrival_at(&mut self, key: Key, arrived_at: Instant) {
        self.signins.known_keys.insert(key.clone());
        self.signins.toast_dismissed.remove(&key);
        self.signins.fresh_arrival = Some((key, arrived_at));
        self.signins.rev += 1;
        self.revs.list += 1;
    }

    /// The active fresh-arrival sign-in if one arrived within `ARRIVAL_WINDOW` (8 s) and hasn't
    /// been used or dismissed.
    pub fn fresh_signin_arrival(&self) -> Option<Found> {
        self.fresh_signin_arrival_at(Instant::now())
    }

    /// Deterministic variant of `fresh_signin_arrival` evaluated at `now`.
    pub fn fresh_signin_arrival_at(&self, now: Instant) -> Option<Found> {
        let (key, arrived_at) = self.signins.fresh_arrival.as_ref()?;
        if now.saturating_duration_since(*arrived_at) >= ARRIVAL_WINDOW {
            return None;
        }
        if self.signins.toast_dismissed.contains(key) {
            return None;
        }
        self.signins().iter().find(|f| f.key == *key).cloned()
    }

    /// Remaining duration in the active Phase 1 arrival window, if any.
    pub fn fresh_signin_remaining(&self, now: Instant) -> Option<Duration> {
        let (key, arrived_at) = self.signins.fresh_arrival.as_ref()?;
        if self.signins.toast_dismissed.contains(key) || !self.signins().iter().any(|f| f.key == *key) {
            return None;
        }
        ARRIVAL_WINDOW.checked_sub(now.saturating_duration_since(*arrived_at)).filter(|d| !d.is_zero())
    }

    /// The `tx.clock()` timestamp at which the active Phase 1 arrival toast will expire, for
    /// scheduling `tx.wake_at(...)`.
    pub fn fresh_signin_wake_clock(&self, now: Instant, tx_clock_secs: f64) -> Option<f64> {
        if !tx_clock_secs.is_finite() {
            return None;
        }
        let rem = self.fresh_signin_remaining(now)?;
        Some(tx_clock_secs + rem.as_secs_f64() + ARRIVAL_WAKE_EPSILON_SECS)
    }

    /// Clears `fresh_arrival` once its 8-second window has elapsed (or its sign-in disappeared).
    /// Returns `true` when state transitioned so the caller can re-render/animate.
    pub fn clear_expired_signin_arrival(&mut self, now: Instant) -> bool {
        let Some((key, arrived_at)) = self.signins.fresh_arrival.as_ref() else {
            return false;
        };
        let expired = now.saturating_duration_since(*arrived_at) >= ARRIVAL_WINDOW;
        let gone = self.signins.toast_dismissed.contains(key) || !self.signins().iter().any(|f| f.key == *key);
        if expired || gone {
            self.signins.fresh_arrival = None;
            self.signins.rev += 1;
            self.revs.list += 1;
            return true;
        }
        false
    }

    /// Record active sign-in keys from the latest snapshot.
    /// - Before `baseline_loaded` (initial startup load), seeds `known_keys` quietly so startup
    ///   rests in Phase 2 (unless the debug-only `INBOX_TEST_SIGNIN_ARRIVAL` hook is set).
    /// - After `baseline_loaded`, any brand-new active sign-in key triggers Phase 1 for 8 s.
    fn note_signin_arrivals(&mut self, mark_baseline: bool, now: Instant) {
        let active = self.signins();
        if !self.signins.baseline_loaded {
            for f in active.iter() {
                self.signins.known_keys.insert(f.key.clone());
            }
            if mark_baseline {
                self.signins.baseline_loaded = true;
                if let Some(key) = debug_arrival_key(&active) {
                    self.signins.toast_dismissed.remove(&key);
                    self.signins.fresh_arrival = Some((key, now));
                    self.signins.rev += 1;
                    self.revs.list += 1;
                }
            }
            return;
        }
        let mut newest_new: Option<Key> = None;
        for f in active.iter() {
            if self.signins.known_keys.insert(f.key.clone()) && newest_new.is_none() {
                newest_new = Some(f.key.clone());
            }
        }
        if let Some(key) = newest_new {
            self.signins.toast_dismissed.remove(&key);
            self.signins.fresh_arrival = Some((key, now));
            self.signins.rev += 1;
            self.revs.list += 1;
        } else if let Some((key, _)) = &self.signins.fresh_arrival
            && !active.iter().any(|f| f.key == *key)
        {
            self.signins.fresh_arrival = None;
        }
    }

    /// The page's ask, when the directory has moved on since the last one.
    pub(super) fn signin_request(&mut self) -> Option<Req> {
        let revision = self.dir.revision;
        if !self.ready || self.signins.busy || self.signins.asked == Some(revision) {
            return None;
        }
        self.signins.busy = true;
        self.signins.asked = Some(revision);
        Some(Req::SignIns)
    }

    /// Mail changed. A text that came a moment after its row brings its code along, whatever list is open,
    /// and the directory doesn't move for it: the page is asked again where it could have one now.
    pub(super) fn signins_changed(&mut self, c: &super::Changed) {
        let now = self.signin_now();
        let waits = |t: &Summary| {
            (c.threads.contains(&t.key) || c.whole_account && c.accounts.contains(&t.key.account))
                && (-words::AHEAD_MS..words::LONGEST_MS).contains(&now.saturating_sub(t.facts.date))
                && t.signin.as_ref().is_none_or(|s| s.code_to_copy.is_none())
                && words::intent(&t.facts.subject, &t.facts.preview)
        };
        if c.list && !c.directory && self.signins.page.iter().any(waits) {
            self.signins.asked = None;
        }
    }

    /// The ask never went (the engine away): asked again at the next pump.
    pub(super) fn signin_unsent(&mut self) {
        self.signins.busy = false;
        self.signins.asked = None;
    }

    pub(super) fn signin_answer(&mut self, result: Result<Answer, Fault>, fx: &mut Effects) {
        self.signins.busy = false;
        // A failed read keeps the last page; the next revision asks again.
        if let Ok(Answer::View(v)) = result {
            let before = self.signins();
            self.signins.page = v.rows.into_iter().filter_map(|r| if let Row::Thread(t) = r { Some(t) } else { None }).collect();
            self.signins.cached_rows.clear();
            *self.signins.found.borrow_mut() = None;
            self.signins.in_updates.set(None);
            let after = self.signins();
            let same = before.len() == after.len()
                && before.iter().zip(after.iter()).all(|(a, b)| a.key == b.key && a.date_ms == b.date_ms && a.sign == b.sign);
            if !same {
                self.signins.rev += 1;
                self.revs.list += 1;
                self.sync_signins_view(fx);
            }
            self.note_signin_arrivals(true, Instant::now());
        }
    }

    /// Time moved on (wall clock ms, the app's own now): the clock follows while a sign-in is
    /// offered, so its minutes count down and it goes when it ends, each drawn as it happens.
    /// Answers when to look next: when the words of one change, or the soonest ends.
    pub fn signin_tick(&mut self, now_ms: i64) -> Option<i64> {
        if self.signins.said.is_empty() && self.signins().is_empty() {
            return None;
        }
        if now_ms > self.clock.now_ms {
            self.clock.now_ms = now_ms;
        }
        let now = self.signin_now();
        let fresh = self.signins();
        let said: Vec<(Key, String)> = fresh.iter().map(|f| (f.key.clone(), when_words(&f.sign, f.date_ms, now))).collect();
        if said != self.signins.said {
            self.signins.said = said;
            self.signins.rev += 1;
            self.revs.list += 1;
        }
        fresh.iter().map(|f| words_change(&f.sign, f.date_ms, now).min(f.sign.ends)).min()
    }
}

/// Debug-only headless capture hook (`INBOX_TEST_SIGNIN_ARRIVAL=code|link|1`) so `--snap` can
/// photograph Phase 1 (fresh arrival toast) directly on the demo profile without waiting on mail.
fn debug_arrival_key(active: &[Found]) -> Option<Key> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let mode = inbox_api::lab_var_os!("INBOX_TEST_SIGNIN_ARRIVAL")?;
    let mode = mode.to_string_lossy();
    match mode.as_ref() {
        "" | "0" => None,
        "code" => active.iter().find(|f| f.sign.code.is_some()).or_else(|| active.first()).map(|f| f.key.clone()),
        "link" => active.iter().find(|f| f.sign.code.is_none()).or_else(|| active.first()).map(|f| f.key.clone()),
        _ => active.first().map(|f| f.key.clone()),
    }
}

#[cfg(test)]
mod late_text_tests {
    use super::*;
    use crate::parts::signin::tests::{code_summary, feed_signins, test_mail};

    /// With Starred or a folder open nothing else asks for the list Sign-ins are read from.
    #[test]
    fn a_text_that_comes_late_brings_its_code_to_sign_ins() {
        let mut mail = test_mail();
        mail.ready = true;
        let mut row = code_summary("s-1", "Harbor", "482913", 60_000, true);
        row.signin = None;
        let whole = Summary { signin: code_summary("s-1", "Harbor", "482913", 60_000, true).signin, ..row.clone() };
        let _ = mail.signin_request();
        feed_signins(&mut mail, vec![row.clone()]);
        assert!(mail.signins().is_empty() && mail.signin_request().is_none(), "asked once for this directory");
        let changed = |key: &Key| crate::mail::Changed { revision: 2, accounts: vec!["acct".into()], threads: vec![key.clone()], directory: false, list: true, reader: true, whole_account: false };
        mail.changed(changed(&Key::new("acct", "another")));
        assert!(mail.signin_request().is_none(), "another mail's text");
        // An ordinary mail's text brings none.
        let mut plain = row.clone();
        (plain.key.id, plain.facts.subject, plain.facts.preview) = ("s-2".into(), "Lunch".into(), "Friday at one?".into());
        mail.signins.page.push(plain.clone());
        mail.changed(changed(&plain.key));
        assert!(mail.signin_request().is_none());
        mail.changed(changed(&row.key));
        assert!(matches!(mail.signin_request(), Some(Req::SignIns)));
        feed_signins(&mut mail, vec![whole]);
        assert_eq!(mail.signins().iter().filter_map(|f| f.sign.code.clone()).collect::<Vec<_>>(), ["482913"]);
        mail.changed(changed(&row.key));
        assert!(mail.signin_request().is_none(), "it has its code");
    }
}
