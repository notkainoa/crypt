//! Newsletters bucket (`@bucket:newsletters`): sender grouping, publication frequency rollups,
//! flat-list projection for Rune rendering, and optimistic 1-click unsubscribe state helpers.
//!
//! Pure-Rust and self-contained so Wave C can wire it directly into `Mail` and the list renderer
//! without pulling in UI or engine internals.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use inbox_api::{ActionKind, ConfirmationPolicy, Key, SuggestedAction, Summary};
use serde::{Deserialize, Serialize};

const HOUR_MS: i64 = 60 * 60 * 1_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Burst window below which multiple identical/near-simultaneous issues fall back to elapsed time
/// since `now_ms` rather than looking like a daily publication.
const BURST_SPAN_MS: i64 = 6 * HOUR_MS;
const BURST_STALE_MS: i64 = 3 * DAY_MS;

/// Estimated publishing cadence of a newsletter sender, derived from inter-issue intervals.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Cadence {
    #[default]
    Occasional,
    Monthly,
    Biweekly,
    Weekly,
    SeveralPerWeek,
    Daily,
}

impl Cadence {
    /// Human-readable badge label for a publication group header.
    pub fn label(self) -> &'static str {
        match self {
            Self::Daily => "Daily",
            Self::SeveralPerWeek => "2–3× / wk",
            Self::Weekly => "Weekly",
            Self::Biweekly => "Every 2 wks",
            Self::Monthly => "Monthly",
            Self::Occasional => "Occasional",
        }
    }
}

/// Sort order for newsletter publication groups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupSort {
    /// Newest issue first (default).
    #[default]
    MostRecent,
    /// Highest unread issue count first, breaking ties by recency.
    MostUnread,
    /// Most issues first, breaking ties by faster publishing cadence then recency.
    MostFrequent,
    /// Alphabetical by publication display name (case-insensitive).
    Alphabetical,
}

impl GroupSort {
    pub const ALL: [Self; 4] = [
        Self::MostRecent,
        Self::MostUnread,
        Self::MostFrequent,
        Self::Alphabetical,
    ];

    /// Short UI label for toolbar/sort-menu controls.
    pub fn label(self) -> &'static str {
        match self {
            Self::MostRecent => "Most recent",
            Self::MostUnread => "Most unread",
            Self::MostFrequent => "Most frequent",
            Self::Alphabetical => "A–Z",
        }
    }

    /// Cycles to the next sort order.
    pub fn next(self) -> Self {
        match self {
            Self::MostRecent => Self::MostUnread,
            Self::MostUnread => Self::MostFrequent,
            Self::MostFrequent => Self::Alphabetical,
            Self::Alphabetical => Self::MostRecent,
        }
    }
}

/// Minimum consecutive newest unread issues before a newsletter publication is flagged as a
/// smart unsubscribe suggestion.
pub const SUGGEST_UNSUB_STREAK: usize = 3;

/// Aggregated metadata for one newsletter publication / sender in `@bucket:newsletters`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewsletterGroup {
    /// Stable normalized identity key (normalized email address, or lowercased display name).
    pub sender_key: String,
    /// Preserved publication display name (falls back to address when no display name exists).
    pub display_name: String,
    /// Normalized sender email address (empty when the source rows carried no address).
    pub address: String,
    /// Thread keys belonging to this publication, ordered newest first.
    pub thread_keys: Vec<Key>,
    /// Total issues (threads) in this group.
    pub total_count: usize,
    /// Unread issues (threads) in this group (`<= total_count`).
    pub unread_count: usize,
    /// Consecutive newest issues that are currently unread (`<= unread_count`).
    pub consecutive_unread: usize,
    /// Timestamp (UTC ms) of the newest issue in this group.
    pub latest_ms: i64,
    /// Structured cadence bucket for styling or sorting.
    pub cadence: Cadence,
    /// Human-readable cadence label (e.g. `"Daily"`, `"2–3× / wk"`, `"Weekly"`, `"Monthly"`).
    pub cadence_label: String,
    /// Newest thread in the group that advertises a live unsubscribe action, or the newest thread
    /// key as fallback so the engine can inspect `List-Unsubscribe` headers.
    pub unsubscribe_target: Option<Key>,
    /// True when `unsubscribe_target` came from a verified live triage `ActionKind::Unsubscribe`.
    pub has_one_click_unsubscribe: bool,
    /// Optimistic UI flag: true while an unsubscribe is in flight or confirmed.
    pub unsubscribed: bool,
    /// True while the unsubscribe request is still pending confirmation / undo window.
    pub pending_unsubscribe: bool,
    /// True when this publication's issues are currently collapsed in grouped mode.
    pub collapsed: bool,
}

impl NewsletterGroup {
    /// True when this active publication has at least [`SUGGEST_UNSUB_STREAK`] consecutive
    /// newest unread issues and hasn't been unsubscribed yet.
    pub fn is_suggested_unsubscribe(&self) -> bool {
        !self.unsubscribed && self.consecutive_unread >= SUGGEST_UNSUB_STREAK
    }

    /// Number of read issues in this publication group.
    pub fn read_count(&self) -> usize {
        self.total_count.saturating_sub(self.unread_count)
    }

    /// Concise read-rate summary for the Clean up modal (e.g. `"0 of 5 read"`).
    pub fn read_ratio_label(&self) -> String {
        format!("{} of {} read", self.read_count(), self.total_count)
    }
}

/// One visual item in the Newsletters list, ready for Rune's virtual list renderer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewsletterRow {
    /// Publication header row showing name, unread badge, cadence pill, and 1-click Unsubscribe.
    GroupHeader(NewsletterGroup),
    /// Individual newsletter issue row pointing back into the caller's `&[Summary]` slice.
    Issue {
        group_key: String,
        summary_index: usize,
    },
}

impl NewsletterRow {
    /// Stable virtual-list key suitable for Rune row caching.
    pub fn row_key(&self, rows: &[Summary]) -> String {
        match self {
            Self::GroupHeader(group) => format!("newsletter-group:{}", group.sender_key),
            Self::Issue { summary_index, .. } => rows
                .get(*summary_index)
                .map(|row| row.key.row_key())
                .unwrap_or_else(|| format!("newsletter-issue:{summary_index}")),
        }
    }
}

/// Action plan returned by [`NewsletterState::begin_unsubscribe`] so the caller can execute
/// 1-click unsubscribe on `target_key` and optionally offer `"Archive all N issues"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsubscribePlan {
    pub sender_key: String,
    pub display_name: String,
    /// Primary thread key to unsubscribe against.
    pub target_key: Key,
    /// All other thread keys in the publication group (newest first, excluding `target_key`).
    pub remaining_keys: Vec<Key>,
    /// Every thread key in the publication group (newest first, including `target_key`).
    pub all_thread_keys: Vec<Key>,
    /// True if `target_key` had a live triage `ActionKind::Unsubscribe` row action.
    pub has_one_click_action: bool,
    /// Verified unsubscribe URL from the triage action, if present.
    pub unsubscribe_url: Option<String>,
}

impl UnsubscribePlan {
    /// Total number of issues belonging to this publication.
    pub fn total_issues(&self) -> usize {
        self.all_thread_keys.len()
    }

    /// Button/toast copy for optional bulk archive after unsubscribing.
    pub fn archive_all_label(&self) -> String {
        match self.total_issues() {
            0 => "Archive issues".to_owned(),
            1 => "Archive 1 issue".to_owned(),
            n => format!("Archive all {n} issues"),
        }
    }
}

/// Summary rollup across all visible newsletter groups for the bucket header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NewsletterStats {
    pub publication_count: usize,
    pub issue_count: usize,
    pub unread_issue_count: usize,
    pub unsubscribed_count: usize,
}

/// Per-session UI state for the Newsletters sidebar bucket (`@bucket:newsletters`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewsletterState {
    /// Group issues by sender publication (default `true` for `@bucket:newsletters`).
    pub grouped_mode: bool,
    /// Active sort order for publication groups.
    pub sort: GroupSort,
    /// Senders whose issue lists are collapsed under their header row.
    pub collapsed_senders: BTreeSet<String>,
    /// Senders with an in-flight / optimistic 1-click unsubscribe request.
    pub pending_unsub: BTreeSet<String>,
    /// Senders whose unsubscribe has been confirmed.
    pub unsubscribed_senders: BTreeSet<String>,
    /// Whether the explicit `Sort ▾` dropdown menu inside the Subscriptions modal is expanded.
    pub sort_menu_open: bool,
}

impl Default for NewsletterState {
    fn default() -> Self {
        Self {
            grouped_mode: true,
            sort: GroupSort::MostRecent,
            collapsed_senders: BTreeSet::new(),
            pending_unsub: BTreeSet::new(),
            unsubscribed_senders: BTreeSet::new(),
            sort_menu_open: false,
        }
    }
}

impl NewsletterState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Toggles between grouped-by-sender mode and flat chronological mode; returns the new state.
    pub fn toggle_grouped_mode(&mut self) -> bool {
        self.grouped_mode = !self.grouped_mode;
        self.grouped_mode
    }

    pub fn set_grouped_mode(&mut self, grouped: bool) {
        self.grouped_mode = grouped;
    }

    pub fn set_sort(&mut self, sort: GroupSort) {
        self.sort = sort;
        self.sort_menu_open = false;
    }

    pub fn toggle_sort_menu(&mut self) -> bool {
        self.sort_menu_open = !self.sort_menu_open;
        self.sort_menu_open
    }

    /// Advances to the next sort mode and returns it.
    pub fn cycle_sort(&mut self) -> GroupSort {
        self.sort = self.sort.next();
        self.sort
    }

    /// Returns `true` if `sender_key` is currently collapsed.
    pub fn is_collapsed(&self, sender_key: &str) -> bool {
        let key = normalize_lookup_key(sender_key);
        self.collapsed_senders.contains(&key)
    }

    /// Toggles collapse state for `sender_key`. Returns `true` if now collapsed, `false` if expanded.
    pub fn toggle_collapse(&mut self, sender_key: &str) -> bool {
        let key = normalize_lookup_key(sender_key);
        if key.is_empty() {
            return false;
        }
        if self.collapsed_senders.remove(&key) {
            false
        } else {
            self.collapsed_senders.insert(key);
            true
        }
    }

    /// Collapses every group in `groups`.
    pub fn collapse_all(&mut self, groups: &[NewsletterGroup]) {
        for group in groups {
            self.collapsed_senders.insert(group.sender_key.clone());
        }
    }

    /// Expands all collapsed groups.
    pub fn expand_all(&mut self) {
        self.collapsed_senders.clear();
    }

    /// Returns `true` while an unsubscribe request for `sender_key` is pending.
    pub fn is_pending_unsubscribe(&self, sender_key: &str) -> bool {
        let key = normalize_lookup_key(sender_key);
        self.pending_unsub.contains(&key)
    }

    /// Optimistic unsubscribe status: `true` if either pending or confirmed.
    pub fn is_unsubscribed(&self, sender_key: &str) -> bool {
        let key = normalize_lookup_key(sender_key);
        self.pending_unsub.contains(&key) || self.unsubscribed_senders.contains(&key)
    }

    /// Begins an optimistic 1-click unsubscribe for `sender_key` against the current `rows`.
    ///
    /// Returns `None` if `sender_key` has no matching rows or is already pending/unsubscribed.
    pub fn begin_unsubscribe(
        &mut self,
        sender_key: &str,
        rows: &[Summary],
    ) -> Option<UnsubscribePlan> {
        let key = normalize_lookup_key(sender_key);
        if key.is_empty()
            || self.pending_unsub.contains(&key)
            || self.unsubscribed_senders.contains(&key)
        {
            return None;
        }

        let mut matching: Vec<(usize, &Summary)> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| normalize_sender_key(row) == key)
            .collect();
        if matching.is_empty() {
            return None;
        }
        sort_indexed_newest_first(&mut matching);
        dedup_indexed_by_key(&mut matching);

        let (target_key, has_one_click_action, unsubscribe_url) =
            pick_unsubscribe_target(&matching)?;
        let all_thread_keys: Vec<Key> = matching.iter().map(|(_, r)| r.key.clone()).collect();
        let remaining_keys: Vec<Key> = all_thread_keys
            .iter()
            .filter(|k| *k != &target_key)
            .cloned()
            .collect();
        let address = extract_normalized_address(matching[0].1).unwrap_or_default();
        let display_name = pick_group_display_name(&matching, &address);

        self.pending_unsub.insert(key.clone());

        Some(UnsubscribePlan {
            sender_key: key,
            display_name,
            target_key,
            remaining_keys,
            all_thread_keys,
            has_one_click_action,
            unsubscribe_url,
        })
    }

    /// Convenience variant of [`Self::begin_unsubscribe`] when the caller already holds a
    /// [`NewsletterGroup`] from [`Self::visible_items`].
    pub fn begin_unsubscribe_group(&mut self, group: &NewsletterGroup) -> Option<UnsubscribePlan> {
        let key = normalize_lookup_key(&group.sender_key);
        if key.is_empty()
            || self.pending_unsub.contains(&key)
            || self.unsubscribed_senders.contains(&key)
        {
            return None;
        }
        let target_key = group
            .unsubscribe_target
            .clone()
            .or_else(|| group.thread_keys.first().cloned())?;
        let remaining_keys: Vec<Key> = group
            .thread_keys
            .iter()
            .filter(|k| *k != &target_key)
            .cloned()
            .collect();

        self.pending_unsub.insert(key.clone());

        Some(UnsubscribePlan {
            sender_key: key,
            display_name: group.display_name.clone(),
            target_key,
            remaining_keys,
            all_thread_keys: group.thread_keys.clone(),
            has_one_click_action: group.has_one_click_unsubscribe,
            unsubscribe_url: None,
        })
    }

    /// Marks an in-flight unsubscribe as confirmed by the engine.
    /// Returns `true` if the sender was previously pending.
    pub fn confirm_unsubscribe(&mut self, sender_key: &str) -> bool {
        let key = normalize_lookup_key(sender_key);
        let was_pending = self.pending_unsub.remove(&key);
        if !key.is_empty() {
            self.unsubscribed_senders.insert(key);
        }
        was_pending
    }

    /// Rolls back a pending optimistic unsubscribe if the engine reported failure.
    /// Returns `true` if a pending state was cleared.
    pub fn fail_unsubscribe(&mut self, sender_key: &str) -> bool {
        let key = normalize_lookup_key(sender_key);
        self.pending_unsub.remove(&key)
    }

    /// Undoes an optimistic or confirmed unsubscribe for `sender_key`.
    /// Returns `true` if the sender was previously pending or unsubscribed.
    pub fn undo_unsubscribe(&mut self, sender_key: &str) -> bool {
        let key = normalize_lookup_key(sender_key);
        let removed_pending = self.pending_unsub.remove(&key);
        let removed_done = self.unsubscribed_senders.remove(&key);
        removed_pending || removed_done
    }

    /// Builds sorted [`NewsletterGroup`]s with this state's collapse & unsubscribe flags applied.
    pub fn groups(&self, rows: &[Summary], now_ms: i64) -> Vec<NewsletterGroup> {
        let mut groups = group_by_sender_sorted(rows, now_ms, self.sort);
        for group in &mut groups {
            self.apply_flags(group);
        }
        groups
    }

    /// Projects `rows` into a flat list of [`NewsletterRow`] items ready for Rune rendering.
    ///
    /// - In `grouped_mode`: emits `GroupHeader(group)` followed by `Issue { group_key, summary_index }`
    ///   for each non-collapsed publication, newest issue first within each group.
    /// - In flat mode (`grouped_mode == false`): emits only `Issue` rows sorted newest first.
    pub fn visible_items(&self, rows: &[Summary], now_ms: i64) -> Vec<NewsletterRow> {
        if rows.is_empty() {
            return Vec::new();
        }
        if !self.grouped_mode {
            let mut indexed: Vec<(usize, &Summary)> = rows.iter().enumerate().collect();
            sort_indexed_newest_first(&mut indexed);
            dedup_indexed_by_key(&mut indexed);
            return indexed
                .into_iter()
                .map(|(summary_index, row)| NewsletterRow::Issue {
                    group_key: normalize_sender_key(row),
                    summary_index,
                })
                .collect();
        }

        let mut built = build_groups_with_indices(rows, now_ms, self.sort);
        let mut out = Vec::with_capacity(built.len() + rows.len());
        for (group, indices) in &mut built {
            self.apply_flags(group);
            let group_key = group.sender_key.clone();
            let collapsed = group.collapsed;
            out.push(NewsletterRow::GroupHeader(group.clone()));
            if !collapsed {
                for &summary_index in indices.iter() {
                    out.push(NewsletterRow::Issue {
                        group_key: group_key.clone(),
                        summary_index,
                    });
                }
            }
        }
        out
    }

    /// Removes collapsed/pending entries for senders no longer present in the current list.
    /// Confirmed `unsubscribed_senders` are retained across reloads within the session.
    pub fn prune_stale(&mut self, active_sender_keys: &BTreeSet<String>) {
        self.collapsed_senders
            .retain(|k| active_sender_keys.contains(k));
        self.pending_unsub
            .retain(|k| active_sender_keys.contains(k));
    }

    fn apply_flags(&self, group: &mut NewsletterGroup) {
        group.collapsed = self.collapsed_senders.contains(&group.sender_key);
        group.pending_unsubscribe = self.pending_unsub.contains(&group.sender_key);
        group.unsubscribed =
            group.pending_unsubscribe || self.unsubscribed_senders.contains(&group.sender_key);
    }
}

/// Counts active newsletter groups flagged as smart unsubscribe suggestions.
pub fn suggested_unsubscribe_count(groups: &[NewsletterGroup]) -> usize {
    groups.iter().filter(|g| g.is_suggested_unsubscribe()).count()
}

/// Splits `groups` into `(suggested_to_unsubscribe, other_publications)`, preserving the active
/// sort order within each section.
pub fn partition_suggested(groups: &[NewsletterGroup]) -> (Vec<&NewsletterGroup>, Vec<&NewsletterGroup>) {
    let mut suggested = Vec::new();
    let mut others = Vec::new();
    for g in groups {
        if g.is_suggested_unsubscribe() {
            suggested.push(g);
        } else {
            others.push(g);
        }
    }
    (suggested, others)
}

/// Computes rollup counts across a slice of newsletter groups.
pub fn summary_stats(groups: &[NewsletterGroup]) -> NewsletterStats {
    let mut stats = NewsletterStats {
        publication_count: groups.len(),
        ..NewsletterStats::default()
    };
    for group in groups {
        stats.issue_count += group.total_count;
        stats.unread_issue_count += group.unread_count;
        if group.unsubscribed {
            stats.unsubscribed_count += 1;
        }
    }
    stats
}

/// Groups newsletter `Summary` rows by normalized sender identity using default sort
/// ([`GroupSort::MostRecent`]).
pub fn group_by_sender(rows: &[Summary], now_ms: i64) -> Vec<NewsletterGroup> {
    group_by_sender_sorted(rows, now_ms, GroupSort::MostRecent)
}

/// Groups newsletter `Summary` rows by normalized sender identity and sorts using `sort`.
pub fn group_by_sender_sorted(
    rows: &[Summary],
    now_ms: i64,
    sort: GroupSort,
) -> Vec<NewsletterGroup> {
    build_groups_with_indices(rows, now_ms, sort)
        .into_iter()
        .map(|(group, _)| group)
        .collect()
}

/// Sorts an existing slice of [`NewsletterGroup`]s in place according to `sort`.
pub fn sort_groups(groups: &mut [NewsletterGroup], sort: GroupSort) {
    groups.sort_by(|a, b| compare_groups(a, b, sort));
}

/// Normalizes an email address for sender identity matching:
/// - Extracts an address inside `<...>` when present
/// - Trims whitespace and surrounding quotes
/// - Lowercases local part and domain
/// - Strips `+tag` suffixes from the local part when a non-empty base local part precedes `+`
///
/// Returns `None` if the input does not contain a valid `local@domain` structure.
pub fn normalize_address(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Handle `"Name <user@domain>"` or `<user@domain>` forms cleanly.
    let candidate = match (trimmed.rfind('<'), trimmed.rfind('>')) {
        (Some(start), Some(end)) if start < end => &trimmed[start + 1..end],
        _ => trimmed,
    };

    let cleaned = candidate
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '<' | '>'));
    if cleaned.is_empty() || cleaned.chars().any(char::is_whitespace) {
        return None;
    }

    let (local_raw, domain_raw) = cleaned.split_once('@')?;
    if local_raw.is_empty() || domain_raw.is_empty() || domain_raw.contains('@') {
        return None;
    }

    let local_lower = local_raw.to_ascii_lowercase();
    let local_base = match local_lower.split_once('+') {
        Some((base, _)) if !base.is_empty() => base,
        _ => local_lower.as_str(),
    };
    let domain_lower = domain_raw.trim_end_matches('.').to_ascii_lowercase();
    if domain_lower.is_empty() {
        return None;
    }

    Some(format!("{local_base}@{domain_lower}"))
}

/// Returns the stable normalized sender key for a conversation `Summary`.
///
/// Prefers the normalized email address of the primary external sender (stripping `+tag`s and
/// lowercasing). When no valid email address is available on the row, falls back to the
/// lowercased, whitespace-collapsed publication display name.
pub fn normalize_sender_key(summary: &Summary) -> String {
    if let Some(addr) = extract_normalized_address(summary) {
        return addr;
    }
    let name = clean_display_name(&raw_display_name(summary));
    if !name.is_empty() {
        return name.to_lowercase();
    }
    "unknown".to_owned()
}

/// Estimates publishing cadence from issue timestamps (UTC ms, in any order) as of `now_ms`.
pub fn estimate_cadence(timestamps_ms: &[i64], now_ms: i64) -> Cadence {
    if timestamps_ms.len() < 2 {
        return Cadence::Occasional;
    }

    let mut sorted: Vec<i64> = timestamps_ms.to_vec();
    sorted.sort_unstable_by(|a, b| b.cmp(a));

    let latest = sorted[0];
    let oldest = sorted[sorted.len() - 1];
    let total_span = latest.saturating_sub(oldest);

    // Guard against a 2+ issue burst arriving at nearly the exact same time long ago
    // (e.g. a double-send 20 days ago shouldn't be labeled "Daily").
    if total_span < BURST_SPAN_MS && now_ms > latest.saturating_add(BURST_STALE_MS) {
        let elapsed = now_ms.saturating_sub(oldest);
        return cadence_from_gap_ms(elapsed);
    }

    let mut gaps: Vec<i64> = sorted
        .windows(2)
        .map(|pair| pair[0].saturating_sub(pair[1]))
        .collect();
    gaps.sort_unstable();

    let mid = gaps.len() / 2;
    let median_gap_ms = if gaps.len() % 2 == 1 {
        gaps[mid]
    } else {
        let sum = i128::from(gaps[mid - 1]) + i128::from(gaps[mid]);
        (sum / 2) as i64
    };

    cadence_from_gap_ms(median_gap_ms)
}

/// Returns the live unsubscribe `SuggestedAction` on `summary`, if triage provided one.
pub fn live_unsubscribe_action(summary: &Summary) -> Option<&SuggestedAction> {
    let triage = summary.triage.as_ref()?;
    // Prefer a direct 1-click unsubscribe action first, then any other live unsubscribe action.
    triage
        .row_actions
        .iter()
        .find(|a| {
            a.live() && a.kind == ActionKind::Unsubscribe && a.confirm == ConfirmationPolicy::Direct
        })
        .or_else(|| {
            triage
                .row_actions
                .iter()
                .find(|a| a.live() && a.kind == ActionKind::Unsubscribe)
        })
}

fn cadence_from_gap_ms(gap_ms: i64) -> Cadence {
    if gap_ms <= 36 * HOUR_MS {
        Cadence::Daily
    } else if gap_ms <= 108 * HOUR_MS {
        Cadence::SeveralPerWeek
    } else if gap_ms <= 252 * HOUR_MS {
        Cadence::Weekly
    } else if gap_ms <= 18 * DAY_MS {
        Cadence::Biweekly
    } else if gap_ms <= 45 * DAY_MS {
        Cadence::Monthly
    } else {
        Cadence::Occasional
    }
}

fn normalize_lookup_key(raw: &str) -> String {
    if let Some(addr) = normalize_address(raw) {
        return addr;
    }
    clean_display_name(raw).to_lowercase()
}

fn extract_normalized_address(summary: &Summary) -> Option<String> {
    // 1. Primary external sender from `people`.
    if let Some(addr) = summary
        .people
        .iter()
        .filter(|p| p.sender && !p.me)
        .filter_map(|p| p.address.as_deref())
        .find_map(normalize_address)
    {
        return Some(addr);
    }
    // 2. Card-level newest message sender address.
    if let Some(addr) = summary
        .facts
        .sender_address
        .as_deref()
        .and_then(normalize_address)
    {
        return Some(addr);
    }
    // 3. Any non-self participant address.
    if let Some(addr) = summary
        .people
        .iter()
        .filter(|p| !p.me)
        .filter_map(|p| p.address.as_deref())
        .find_map(normalize_address)
    {
        return Some(addr);
    }
    // 4. Fallback when sender/lead itself contains a raw address.
    normalize_address(&summary.facts.sender).or_else(|| normalize_address(&summary.lead))
}

fn raw_display_name(summary: &Summary) -> String {
    let candidates = [
        summary.facts.sender.as_str(),
        summary.lead.as_str(),
        summary
            .people
            .iter()
            .find(|p| p.sender && !p.me && !p.name.trim().is_empty())
            .map(|p| p.name.as_str())
            .unwrap_or(""),
        summary
            .people
            .iter()
            .find(|p| !p.me && !p.name.trim().is_empty())
            .map(|p| p.name.as_str())
            .unwrap_or(""),
    ];

    // Prefer the first candidate that is a real name rather than a bare email address.
    for candidate in candidates {
        let cleaned = clean_display_name(candidate);
        if !cleaned.is_empty() && !looks_like_bare_address(&cleaned) {
            return cleaned;
        }
    }
    for candidate in candidates {
        let cleaned = clean_display_name(candidate);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    String::new()
}

fn clean_display_name(raw: &str) -> String {
    let stripped = raw.trim().trim_matches(|c| matches!(c, '"' | '\''));
    stripped.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn looks_like_bare_address(s: &str) -> bool {
    !s.chars().any(char::is_whitespace) && normalize_address(s).is_some()
}

fn pick_group_display_name(items: &[(usize, &Summary)], normalized_address: &str) -> String {
    // Items are sorted newest first; pick the newest non-address display name so a single issue
    // lacking a display name doesn't clobber the publication's title.
    for (_, row) in items {
        let name = raw_display_name(row);
        if !name.is_empty() && !looks_like_bare_address(&name) {
            return name;
        }
    }
    for (_, row) in items {
        let name = raw_display_name(row);
        if !name.is_empty() {
            return name;
        }
    }
    if !normalized_address.is_empty() {
        return normalized_address.to_owned();
    }
    "Unknown sender".to_owned()
}

fn pick_unsubscribe_target(items: &[(usize, &Summary)]) -> Option<(Key, bool, Option<String>)> {
    // 1. Prefer newest issue with a live direct 1-click unsubscribe action.
    for (_, row) in items {
        if let Some(action) = live_unsubscribe_action(row)
            && action.confirm == ConfirmationPolicy::Direct
        {
            return Some((row.key.clone(), true, action.url.clone()));
        }
    }
    // 2. Next prefer newest issue with any live unsubscribe action.
    for (_, row) in items {
        if let Some(action) = live_unsubscribe_action(row) {
            return Some((row.key.clone(), true, action.url.clone()));
        }
    }
    // 3. Fallback: newest thread key in the group.
    items.first().map(|(_, row)| (row.key.clone(), false, None))
}

fn is_unread_issue(summary: &Summary) -> bool {
    summary.facts.unread || summary.facts.unread_count > 0
}

fn sort_indexed_newest_first(items: &mut [(usize, &Summary)]) {
    items.sort_by(|(idx_a, a), (idx_b, b)| {
        b.facts
            .date
            .cmp(&a.facts.date)
            .then_with(|| idx_a.cmp(idx_b))
    });
}

fn dedup_indexed_by_key(items: &mut Vec<(usize, &Summary)>) {
    let mut seen: HashSet<&Key> = HashSet::with_capacity(items.len());
    items.retain(|(_, row)| seen.insert(&row.key));
}

fn build_groups_with_indices(
    rows: &[Summary],
    now_ms: i64,
    sort: GroupSort,
) -> Vec<(NewsletterGroup, Vec<usize>)> {
    if rows.is_empty() {
        return Vec::new();
    }

    let mut buckets: BTreeMap<String, Vec<(usize, &Summary)>> = BTreeMap::new();
    for (idx, row) in rows.iter().enumerate() {
        let key = normalize_sender_key(row);
        buckets.entry(key).or_default().push((idx, row));
    }

    let mut built: Vec<(NewsletterGroup, Vec<usize>)> = Vec::with_capacity(buckets.len());
    for (sender_key, mut items) in buckets {
        sort_indexed_newest_first(&mut items);
        dedup_indexed_by_key(&mut items);
        if items.is_empty() {
            continue;
        }

        let address = items
            .iter()
            .find_map(|(_, row)| extract_normalized_address(row))
            .unwrap_or_default();
        let display_name = pick_group_display_name(&items, &address);
        let thread_keys: Vec<Key> = items.iter().map(|(_, row)| row.key.clone()).collect();
        let indices: Vec<usize> = items.iter().map(|(idx, _)| *idx).collect();
        let total_count = thread_keys.len();
        let unread_count = items.iter().filter(|(_, row)| is_unread_issue(row)).count();
        let consecutive_unread = items.iter().take_while(|(_, row)| is_unread_issue(row)).count();
        let latest_ms = items[0].1.facts.date;
        let timestamps: Vec<i64> = items.iter().map(|(_, row)| row.facts.date).collect();
        let cadence = estimate_cadence(&timestamps, now_ms);
        let cadence_label = cadence.label().to_owned();
        let (unsubscribe_target, has_one_click_unsubscribe) = match pick_unsubscribe_target(&items)
        {
            Some((key, one_click, _)) => (Some(key), one_click),
            None => (None, false),
        };

        built.push((
            NewsletterGroup {
                sender_key,
                display_name,
                address,
                thread_keys,
                total_count,
                unread_count,
                consecutive_unread,
                latest_ms,
                cadence,
                cadence_label,
                unsubscribe_target,
                has_one_click_unsubscribe,
                unsubscribed: false,
                pending_unsubscribe: false,
                collapsed: false,
            },
            indices,
        ));
    }

    built.sort_by(|(a, _), (b, _)| compare_groups(a, b, sort));
    built
}

fn compare_groups(a: &NewsletterGroup, b: &NewsletterGroup, sort: GroupSort) -> Ordering {
    match sort {
        GroupSort::MostRecent => b
            .latest_ms
            .cmp(&a.latest_ms)
            .then_with(|| a.sender_key.cmp(&b.sender_key)),
        GroupSort::MostUnread => b
            .unread_count
            .cmp(&a.unread_count)
            .then_with(|| b.latest_ms.cmp(&a.latest_ms))
            .then_with(|| a.sender_key.cmp(&b.sender_key)),
        GroupSort::MostFrequent => b
            .total_count
            .cmp(&a.total_count)
            .then_with(|| b.cadence.cmp(&a.cadence))
            .then_with(|| b.latest_ms.cmp(&a.latest_ms))
            .then_with(|| a.sender_key.cmp(&b.sender_key)),
        GroupSort::Alphabetical => a
            .display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.sender_key.cmp(&b.sender_key)),
    }
}

// -----------------------------------------------------------------------------
// Rune UI: Newsletter Subscriptions & Clean Up Modal
// -----------------------------------------------------------------------------

fn publication_row<S: 'static>(
    k: &rune_kit::Kit,
    group: &NewsletterGroup,
    first: bool,
    on_unsub: impl Fn(&mut S, NewsletterGroup, &mut rune::Tx) + Clone + 'static,
) -> rune::El {
    use crate::theme::{self, ty, weight};
    use rune::{Cursor, El, TextStyle, col, el, row, text};

    let i = theme::ink(k.dark);
    let meta = format!("{} · {}", group.read_ratio_label(), group.cadence_label);
    let action_el: El = if group.unsubscribed {
        text("Unsubscribed")
            .font(ty::META)
            .color(i.faint)
            .role("status")
    } else if group.unsubscribe_target.is_some() {
        let g_clone = group.clone();
        let cb = on_unsub;
        k.interactive(theme::craft::press(
            row()
                .key(format!("nl-modal-unsub-{}", group.sender_key.replace('/', "_")))
                .role("button")
                .label(format!("Unsubscribe from {}", group.display_name))
                .h(26.0)
                .px(10.0)
                .center()
                .radius(6.0)
                .fill(i.well)
                .border(1.0, i.rule)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_group()
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(Cursor::Pointer)
                .child(
                    text("Unsubscribe")
                        .font(ty::META)
                        .color(i.muted)
                        .group_color(i.text)
                        .a11y_hidden(),
                )
                .on_press_tx(move |s: &mut S, tx: &mut rune::Tx| {
                    cb(s, g_clone.clone(), tx);
                }),
        ))
    } else {
        el().a11y_hidden()
    };

    let line = row()
        .key(format!("nl-modal-row-{}", group.sender_key.replace('/', "_")))
        .w_full()
        .px(20.0)
        .py(9.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(group.display_name.clone())
                        .font(weight(ty::UI, 540.0))
                        .color(if group.unsubscribed { i.muted } else { i.text })
                        .truncate(),
                )
                .child(
                    text(meta)
                        .font(TextStyle::new(11.5, 440.0).lh(15.0).features("'tnum' 1"))
                        .color(i.faint)
                        .truncate(),
                ),
        )
        .child(action_el);

    if first {
        line
    } else {
        col()
            .w_full()
            .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden())
            .child(line)
    }
}

/// Builds the raised `Newsletter Subscriptions / Clean up` modal panel:
/// - Explicit `Sort ▾` dropdown menu (replaces the old cycling button)
/// - `Suggested to unsubscribe` section at top for senders with 3+ consecutive unread issues
/// - Remaining publications below with read ratio, cadence, and 1-click `Unsubscribe`
#[allow(clippy::too_many_arguments)]
pub fn cleanup_modal_panel<S: 'static>(
    k: &rune_kit::Kit,
    state: &NewsletterState,
    groups: &[NewsletterGroup],
    max_body_h: f32,
    on_unsub: impl Fn(&mut S, NewsletterGroup, &mut rune::Tx) + Clone + 'static,
    on_toggle_sort: impl Fn(&mut S, &mut rune::Tx) + Clone + 'static,
    on_pick_sort: impl Fn(&mut S, GroupSort, &mut rune::Tx) + Clone + 'static,
    on_close: impl Fn(&mut S, &mut rune::Tx) + Clone + 'static,
) -> rune::El {
    use crate::icons;
    use crate::theme::{self, depth, ty, weight};
    use rune::{Cursor, ScrollSpec, TextStyle, Transition, col, el, icon, row, text};
    use rune_kit::glyphs;

    let i = theme::ink(k.dark);
    let stats = summary_stats(groups);
    let (suggested, others) = partition_suggested(groups);
    let pub_label = if stats.publication_count == 1 {
        "1 publication".to_owned()
    } else {
        format!("{} publications", stats.publication_count)
    };
    let subtitle = if stats.unread_issue_count > 0 {
        format!("{pub_label} · {} unread", stats.unread_issue_count)
    } else {
        pub_label
    };

    // Header
    let close_head = on_close.clone();
    let close_btn = k.interactive(
        row()
            .key("nl-modal-close")
            .role("button")
            .label("Close")
            .size(26.0, 26.0)
            .center()
            .radius(6.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(icon(&icons::CLOSE, 13.0).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut rune::Tx| close_head(s, tx)),
    );
    let head = row()
        .key("nl-modal-head")
        .w_full()
        .px(20.0)
        .py(14.0)
        .center_y()
        .justify_between()
        .gap(12.0)
        .child(
            col()
                .gap(2.0)
                .min_w(0.0)
                .shrink()
                .child(
                    text("Newsletter subscriptions")
                        .key("nl-modal-title")
                        .font(weight(ty::ROW, 620.0).lh(20.0))
                        .color(i.text),
                )
                .child(text(subtitle).font(ty::META).color(i.muted)),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .children((!theme::frame::finger()).then(|| crate::parts::keycap::chip(k, "Esc")))
                .child(close_btn),
        );

    // Explicit Sort ▾ dropdown toolbar (never a mystery cycling button)
    let toggle_cb = on_toggle_sort;
    let sort_trigger = k.interactive(theme::craft::press(
        row()
            .key("nl-sort-dropdown-trigger")
            .role("button")
            .label(format!("Sort publications: {}", state.sort.label()))
            .expanded(state.sort_menu_open)
            .h(26.0)
            .px(9.0)
            .gap(5.0)
            .center_y()
            .radius(6.0)
            .fill(if state.sort_menu_open { i.selected } else { i.well })
            .border(1.0, if state.sort_menu_open { i.chosen_edge } else { i.rule })
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(
                text(format!("Sort: {}", state.sort.label()))
                    .font(ty::META)
                    .color(if state.sort_menu_open { i.text } else { i.muted })
                    .group_color(i.text)
                    .a11y_hidden(),
            )
            .child(
                icon(&icons::CHEVRON_DOWN, 11.0)
                    .color(i.faint)
                    .group_color(i.muted)
                    .a11y_hidden(),
            )
            .on_press_tx(move |s: &mut S, tx: &mut rune::Tx| toggle_cb(s, tx)),
    ));

    let toolbar_meta = if !suggested.is_empty() {
        format!("{} suggested to unsubscribe", suggested.len())
    } else {
        "All caught up".to_owned()
    };
    let toolbar = row()
        .key("nl-modal-toolbar")
        .w_full()
        .h(38.0)
        .px(20.0)
        .center_y()
        .justify_between()
        .child(text(toolbar_meta).font(ty::META).color(i.faint))
        .child(sort_trigger);

    // Explicit dropdown menu rendered inline when open so every option is readable & clickable
    let sort_menu = state.sort_menu_open.then(|| {
        let mut menu = col()
            .key("nl-sort-dropdown-menu")
            .role("menu")
            .label("Sort publications")
            .w(176.0)
            .px(4.0)
            .py(4.0)
            .radius(8.0)
            .fill(i.raised)
            .border(1.0, i.edge);
        for option in GroupSort::ALL {
            let active = option == state.sort;
            let pick_cb = on_pick_sort.clone();
            let item = k.interactive(
                row()
                    .key(format!("nl-sort-opt-{:?}", option))
                    .role("menuitemradio")
                    .label(option.label())
                    .focus_selected(active)
                    .w_full()
                    .h(28.0)
                    .px(8.0)
                    .center_y()
                    .justify_between()
                    .radius(6.0)
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .hover_group()
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(Cursor::Pointer)
                    .child(
                        text(option.label())
                            .font(ty::META)
                            .color(if active { i.text } else { i.muted })
                            .group_color(i.text)
                            .a11y_hidden(),
                    )
                    .children(active.then(|| {
                        icon(&glyphs::CHECK_SMALL, 12.0)
                            .color(i.text)
                            .a11y_hidden()
                    }))
                    .on_press_tx(move |s: &mut S, tx: &mut rune::Tx| pick_cb(s, option, tx)),
            );
            menu = menu.child(item);
        }
        k.elevate(menu, &k.elevation.overlay)
            .pin(None, Some(92.0), Some(20.0), None)
    });

    // Publications list body
    let mut list_col = col().key("nl-modal-list").w_full().pb(8.0);
    if groups.is_empty() {
        list_col = list_col.child(
            row()
                .w_full()
                .py(32.0)
                .center()
                .child(text("No newsletter publications found.").font(ty::UI).color(i.faint)),
        );
    } else {
        if !suggested.is_empty() {
            list_col = list_col.child(
                row()
                    .key("nl-modal-sec-suggested")
                    .w_full()
                    .px(20.0)
                    .pt(12.0)
                    .pb(6.0)
                    .child(
                        text(format!("Suggested to unsubscribe · {}", suggested.len()))
                            .font(TextStyle::new(11.5, 600.0).lh(15.0))
                            .color(i.muted),
                    ),
            );
            for (idx, g) in suggested.iter().enumerate() {
                list_col = list_col.child(publication_row(k, g, idx == 0, on_unsub.clone()));
            }
        }
        if !others.is_empty() {
            let heading = if suggested.is_empty() {
                format!("All publications · {}", others.len())
            } else {
                format!("Active publications · {}", others.len())
            };
            list_col = list_col.child(
                row()
                    .key("nl-modal-sec-active")
                    .w_full()
                    .px(20.0)
                    .pt(if suggested.is_empty() { 12.0 } else { 16.0 })
                    .pb(6.0)
                    .child(
                        text(heading)
                            .font(TextStyle::new(11.5, 600.0).lh(15.0))
                            .color(i.faint),
                    ),
            );
            for (idx, g) in others.iter().enumerate() {
                list_col = list_col.child(publication_row(k, g, idx == 0, on_unsub.clone()));
            }
        }
    }

    let scroll = col()
        .key("nl-modal-scroll")
        .w_full()
        .max_h(max_body_h.max(180.0))
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(8.0)
        .child(list_col);

    // Footer
    let close_done = on_close;
    let done_btn = k.interactive(theme::craft::press(
        row()
            .key("nl-modal-done")
            .role("button")
            .label("Done")
            .h(28.0)
            .px(12.0)
            .center()
            .radius(7.0)
            .fill(i.well)
            .border(1.0, i.rule)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(text("Done").font(ty::META).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut rune::Tx| close_done(s, tx)),
    ));
    let foot = row()
        .key("nl-modal-foot")
        .w_full()
        .px(20.0)
        .py(11.0)
        .center_y()
        .justify_between()
        .gap(10.0)
        .child(
            text(format!("Flagged after {SUGGEST_UNSUB_STREAK}+ unread issues in a row"))
                .font(TextStyle::new(11.5, 440.0).lh(15.0))
                .color(i.faint),
        )
        .child(done_btn);

    col()
        .key("newsletters-cleanup-dialog")
        .role("dialog")
        .label("Newsletter subscriptions")
        .w_full()
        .max_w(480.0)
        .radius(depth::SHEET)
        .fill(i.raised)
        .border(1.0, i.edge)
        .clip_rounded(depth::SHEET)
        .transition(Transition::none())
        .instant_changes()
        .child(head)
        .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden())
        .child(toolbar)
        .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden())
        .child(k.scroll_bar(scroll))
        .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden())
        .child(foot)
        .children(sort_menu)
}

/// Mounts the Newsletters Subscriptions / Clean up modal in `layer` while
/// `Overlay::NewslettersCleanup` is active.
pub fn cleanup_dialog(s: &crate::app::App, k: &rune_kit::Kit, height: f32, layer: &mut Vec<rune::El>) {
    use crate::host::Host as _;
    use crate::theme::frame as f;
    use rune::{Transition, col, el};

    if *s.mail.overlay() != crate::mail::Overlay::NewslettersCleanup {
        return;
    }
    let summaries = crate::mail::receipts_view::summaries_from_mail(&s.mail);
    let now_ms = s.mail.clock().now_ms;
    let groups = s.mail.newsletters.groups(&summaries, now_ms);
    let safe = f::safe();
    let top = safe[0] + if height < 720.0 { 28.0 } else { 76.0 };
    let max_body_h = (height - top - safe[2] - 210.0).clamp(200.0, 440.0);

    let panel = cleanup_modal_panel::<crate::app::App>(
        k,
        &s.mail.newsletters,
        &groups,
        max_body_h,
        |s: &mut crate::app::App, group: NewsletterGroup, tx: &mut rune::Tx| {
            if let Some(plan) = s.mail.newsletters.begin_unsubscribe_group(&group) {
                let mut act = SuggestedAction::new(
                    format!("nl-unsub-{}", plan.sender_key),
                    ActionKind::Unsubscribe,
                    inbox_api::ActionSlot::ReaderAction,
                    "Unsubscribe",
                );
                act.detail = Some(format!("Unsubscribe from {}", plan.display_name));
                s.send(crate::mail::Event::RunAiAction { key: plan.target_key, action: act }, tx);
            }
            tx.wake_at(tx.clock());
        },
        |s: &mut crate::app::App, tx: &mut rune::Tx| {
            s.mail.newsletters.toggle_sort_menu();
            tx.wake_at(tx.clock());
        },
        |s: &mut crate::app::App, sort: GroupSort, tx: &mut rune::Tx| {
            s.mail.newsletters.set_sort(sort);
            tx.wake_at(tx.clock());
        },
        |s: &mut crate::app::App, tx: &mut rune::Tx| {
            s.mail.newsletters.sort_menu_open = false;
            s.send(crate::mail::Event::CloseOverlay, tx);
        },
    )
    .modal(true, |s: &mut crate::app::App| {
        s.mail.newsletters.sort_menu_open = false;
        s.send_quiet(crate::mail::Event::CloseOverlay);
    })
    .modal_click_outside(true);

    let panel = k.elevate(panel, &k.elevation.overlay);
    layer.push(
        el()
            .key("newsletters-cleanup-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(k.c.scrim)
            .token_motion(k.motion.overlay)
            .a11y_hidden(),
    );
    layer.push(
        col()
            .key("newsletters-cleanup-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .px(16.0)
            .pt(top)
            .items_center()
            .transition(Transition::none())
            .child(panel),
    );
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use inbox_api::{ActionSlot, Card, Participant, ThreadTriageRow};

    const NOW_MS: i64 = 1_760_000_000_000;

    fn make_summary(
        id: &str,
        sender_name: &str,
        sender_address: Option<&str>,
        date_ms: i64,
        unread: bool,
    ) -> Summary {
        let people = if sender_name.is_empty() && sender_address.is_none() {
            Vec::new()
        } else {
            vec![Participant {
                name: if sender_name.is_empty() {
                    sender_address.unwrap_or_default().to_owned()
                } else {
                    sender_name.to_owned()
                },
                address: sender_address.map(str::to_owned),
                me: false,
                sender: true,
            }]
        };
        Summary {
            key: Key::new("acct", id),
            facts: Card {
                account: "acct".to_owned(),
                id: id.to_owned(),
                subject: format!("Issue {id}"),
                date: date_ms,
                category: "Newsletters".to_owned(),
                team: false,
                unread,
                starred: false,
                attachment: false,
                invite: false,
                messages: 1,
                sender: sender_name.to_owned(),
                preview: format!("Preview for {id}"),
                sender_address: sender_address.map(str::to_owned),
                unread_count: usize::from(unread),
                draft: false,
                basis: String::new(),
                arrived_at: None,
            },
            participants: sender_name.to_owned(),
            people,
            lead: sender_name.to_owned(),
            mailboxes: vec!["INBOX".to_owned()],
            fresh: false,
            impostor: None,
            warning: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: None,
        }
    }

    fn with_unsub_action(
        mut s: Summary,
        confirm: ConfirmationPolicy,
        url: Option<&str>,
    ) -> Summary {
        let mut action = SuggestedAction::new(
            format!("act-unsub-{}", s.key.id),
            ActionKind::Unsubscribe,
            ActionSlot::RowSecondary,
            "Unsubscribe",
        );
        action.confirm = confirm;
        action.url = url.map(str::to_owned);
        s.triage = Some(ThreadTriageRow {
            row_actions: vec![action],
            ..ThreadTriageRow::default()
        });
        s
    }

    #[test]
    fn normalize_address_strips_plus_tags_case_and_brackets() {
        assert_eq!(
            normalize_address("  Digest+Issue42@Substack.COM "),
            Some("digest@substack.com".to_owned())
        );
        assert_eq!(
            normalize_address("Morning Brew <crew+daily+us@MorningBrew.com>"),
            Some("crew@morningbrew.com".to_owned())
        );
        assert_eq!(
            normalize_address("\"<news@stratechery.com>\""),
            Some("news@stratechery.com".to_owned())
        );
        // Leading '+' with no base local part is preserved rather than emptied.
        assert_eq!(
            normalize_address("+plus@example.org"),
            Some("+plus@example.org".to_owned())
        );
        // Trailing DNS root dot is trimmed.
        assert_eq!(
            normalize_address("hello@example.com."),
            Some("hello@example.com".to_owned())
        );
        // Invalid shapes return None.
        assert_eq!(normalize_address(""), None);
        assert_eq!(normalize_address("not-an-email"), None);
        assert_eq!(normalize_address("@missing-local.com"), None);
        assert_eq!(normalize_address("missing-domain@"), None);
        assert_eq!(normalize_address("two@at@signs.com"), None);
        assert_eq!(normalize_address("has space@example.com"), None);
    }

    #[test]
    fn groups_merge_plus_tags_and_preserve_clean_display_name() {
        let rows = vec![
            // Older issue has clean publication name
            make_summary(
                "1",
                "Stratechery",
                Some("email+2026-01@Stratechery.com"),
                NOW_MS - 7 * DAY_MS,
                false,
            ),
            // Newest issue only had the bare email in `facts.sender`
            make_summary(
                "2",
                "email+2026-02@stratechery.com",
                Some("EMAIL+2026-02@STRATECHERY.COM"),
                NOW_MS - DAY_MS,
                true,
            ),
            // Name-only sender with inconsistent spacing and casing
            make_summary("3", "  The   Diff ", None, NOW_MS - 2 * DAY_MS, true),
            make_summary("4", "\"the diff\"", None, NOW_MS - 9 * DAY_MS, false),
        ];

        let groups = group_by_sender(&rows, NOW_MS);
        assert_eq!(groups.len(), 2);

        let strat = &groups[0];
        assert_eq!(strat.sender_key, "email@stratechery.com");
        assert_eq!(strat.address, "email@stratechery.com");
        assert_eq!(strat.display_name, "Stratechery");
        assert_eq!(strat.total_count, 2);
        assert_eq!(strat.unread_count, 1);
        assert_eq!(
            strat.thread_keys,
            vec![Key::new("acct", "2"), Key::new("acct", "1")]
        );
        assert_eq!(strat.latest_ms, NOW_MS - DAY_MS);

        let diff = &groups[1];
        assert_eq!(diff.sender_key, "the diff");
        assert_eq!(diff.address, "");
        assert_eq!(diff.display_name, "The Diff");
        assert_eq!(diff.total_count, 2);
        assert_eq!(diff.unread_count, 1);
    }

    #[test]
    fn cadence_estimation_covers_daily_multi_weekly_biweekly_monthly_and_occasional() {
        // Daily (1 day apart, including weekday cadence with weekend gap)
        let daily = vec![
            NOW_MS - DAY_MS,
            NOW_MS - 2 * DAY_MS,
            NOW_MS - 3 * DAY_MS,
            NOW_MS - 4 * DAY_MS,
            NOW_MS - 7 * DAY_MS,
        ];
        assert_eq!(estimate_cadence(&daily, NOW_MS), Cadence::Daily);
        assert_eq!(estimate_cadence(&daily, NOW_MS).label(), "Daily");

        // 2-3x / week (every 3 days)
        let multi = vec![
            NOW_MS - DAY_MS,
            NOW_MS - 4 * DAY_MS,
            NOW_MS - 7 * DAY_MS,
            NOW_MS - 10 * DAY_MS,
        ];
        assert_eq!(estimate_cadence(&multi, NOW_MS), Cadence::SeveralPerWeek);
        assert_eq!(estimate_cadence(&multi, NOW_MS).label(), "2–3× / wk");

        // Weekly (7 days apart, passed unsorted to prove order-independence)
        let weekly = vec![NOW_MS - 15 * DAY_MS, NOW_MS - DAY_MS, NOW_MS - 8 * DAY_MS];
        assert_eq!(estimate_cadence(&weekly, NOW_MS), Cadence::Weekly);
        assert_eq!(estimate_cadence(&weekly, NOW_MS).label(), "Weekly");

        // Biweekly (14 days apart)
        let biweekly = vec![NOW_MS - DAY_MS, NOW_MS - 15 * DAY_MS, NOW_MS - 29 * DAY_MS];
        assert_eq!(estimate_cadence(&biweekly, NOW_MS), Cadence::Biweekly);
        assert_eq!(estimate_cadence(&biweekly, NOW_MS).label(), "Every 2 wks");

        // Monthly (30 days apart)
        let monthly = vec![
            NOW_MS - 2 * DAY_MS,
            NOW_MS - 32 * DAY_MS,
            NOW_MS - 62 * DAY_MS,
        ];
        assert_eq!(estimate_cadence(&monthly, NOW_MS), Cadence::Monthly);
        assert_eq!(estimate_cadence(&monthly, NOW_MS).label(), "Monthly");

        // Occasional (> 45 days apart or single issue)
        let quarterly = vec![NOW_MS - 5 * DAY_MS, NOW_MS - 95 * DAY_MS];
        assert_eq!(estimate_cadence(&quarterly, NOW_MS), Cadence::Occasional);
        assert_eq!(
            estimate_cadence(&[NOW_MS - DAY_MS], NOW_MS),
            Cadence::Occasional
        );
        assert_eq!(estimate_cadence(&[], NOW_MS), Cadence::Occasional);

        // Old simultaneous double-send should not falsely register as Daily.
        let old_double_send = vec![NOW_MS - 50 * DAY_MS, NOW_MS - 50 * DAY_MS - 5 * 60 * 1_000];
        assert_eq!(
            estimate_cadence(&old_double_send, NOW_MS),
            Cadence::Occasional
        );
    }

    #[test]
    fn sort_modes_order_groups_deterministically() {
        let rows = vec![
            // "Zeta Daily": 4 issues, 1 unread, newest (1h ago), Daily
            make_summary(
                "z1",
                "Zeta Daily",
                Some("z@news.io"),
                NOW_MS - HOUR_MS,
                true,
            ),
            make_summary(
                "z2",
                "Zeta Daily",
                Some("z@news.io"),
                NOW_MS - DAY_MS,
                false,
            ),
            make_summary(
                "z3",
                "Zeta Daily",
                Some("z@news.io"),
                NOW_MS - 2 * DAY_MS,
                false,
            ),
            make_summary(
                "z4",
                "Zeta Daily",
                Some("z@news.io"),
                NOW_MS - 3 * DAY_MS,
                false,
            ),
            // "Alpha Weekly": 3 issues, 3 unread, older (2d ago), Weekly
            make_summary(
                "a1",
                "Alpha Weekly",
                Some("a@news.io"),
                NOW_MS - 2 * DAY_MS,
                true,
            ),
            make_summary(
                "a2",
                "Alpha Weekly",
                Some("a@news.io"),
                NOW_MS - 9 * DAY_MS,
                true,
            ),
            make_summary(
                "a3",
                "Alpha Weekly",
                Some("a@news.io"),
                NOW_MS - 16 * DAY_MS,
                true,
            ),
            // "Beta Monthly": 2 issues, 2 unread, middle recency (12h ago), Monthly
            make_summary(
                "b1",
                "Beta Monthly",
                Some("b@news.io"),
                NOW_MS - 12 * HOUR_MS,
                true,
            ),
            make_summary(
                "b2",
                "Beta Monthly",
                Some("b@news.io"),
                NOW_MS - 31 * DAY_MS,
                true,
            ),
        ];

        let keys = |sort| -> Vec<String> {
            group_by_sender_sorted(&rows, NOW_MS, sort)
                .into_iter()
                .map(|g| g.sender_key)
                .collect()
        };

        assert_eq!(
            keys(GroupSort::MostRecent),
            vec!["z@news.io", "b@news.io", "a@news.io"]
        );
        assert_eq!(
            keys(GroupSort::MostUnread),
            vec!["a@news.io", "b@news.io", "z@news.io"]
        );
        assert_eq!(
            keys(GroupSort::MostFrequent),
            vec!["z@news.io", "a@news.io", "b@news.io"]
        );
        assert_eq!(
            keys(GroupSort::Alphabetical),
            vec!["a@news.io", "b@news.io", "z@news.io"]
        );
    }

    #[test]
    fn unsubscribe_target_prefers_direct_one_click_then_any_unsub_then_newest() {
        let rows = vec![
            // Newest: no triage unsubscribe action
            make_summary(
                "n3",
                "Dense Discovery",
                Some("kai@dense.co"),
                NOW_MS - DAY_MS,
                true,
            ),
            // Middle: has direct 1-click unsubscribe action
            with_unsub_action(
                make_summary(
                    "n2",
                    "Dense Discovery",
                    Some("kai@dense.co"),
                    NOW_MS - 8 * DAY_MS,
                    false,
                ),
                ConfirmationPolicy::Direct,
                Some("https://dense.co/unsub/n2"),
            ),
            // Oldest: has confirm-popover unsubscribe action
            with_unsub_action(
                make_summary(
                    "n1",
                    "Dense Discovery",
                    Some("kai@dense.co"),
                    NOW_MS - 15 * DAY_MS,
                    false,
                ),
                ConfirmationPolicy::ConfirmPopover,
                Some("https://dense.co/unsub/n1"),
            ),
            // Another sender with no triage unsubscribe actions at all -> falls back to newest
            make_summary(
                "o2",
                "Ben's Bites",
                Some("ben@bites.ai"),
                NOW_MS - 2 * DAY_MS,
                false,
            ),
            make_summary(
                "o1",
                "Ben's Bites",
                Some("ben@bites.ai"),
                NOW_MS - 4 * DAY_MS,
                false,
            ),
        ];

        let groups = group_by_sender(&rows, NOW_MS);
        let dense = groups
            .iter()
            .find(|g| g.sender_key == "kai@dense.co")
            .unwrap();
        assert_eq!(dense.unsubscribe_target, Some(Key::new("acct", "n2")));
        assert!(dense.has_one_click_unsubscribe);

        let bites = groups
            .iter()
            .find(|g| g.sender_key == "ben@bites.ai")
            .unwrap();
        assert_eq!(bites.unsubscribe_target, Some(Key::new("acct", "o2")));
        assert!(!bites.has_one_click_unsubscribe);
    }

    #[test]
    fn newsletter_state_collapse_expand_and_visible_items_projection() {
        let rows = vec![
            make_summary(
                "1",
                "Morning Brew",
                Some("crew@morningbrew.com"),
                NOW_MS - DAY_MS,
                true,
            ),
            make_summary(
                "2",
                "Morning Brew",
                Some("crew@morningbrew.com"),
                NOW_MS - 2 * DAY_MS,
                false,
            ),
            make_summary(
                "3",
                "TLDR",
                Some("dan@tldrnewsletter.com"),
                NOW_MS - 3 * DAY_MS,
                true,
            ),
        ];

        let mut state = NewsletterState::default();
        assert!(state.grouped_mode);
        assert_eq!(state.sort, GroupSort::MostRecent);

        // Expanded: 2 headers + 3 issues = 5 rows.
        let items = state.visible_items(&rows, NOW_MS);
        assert_eq!(items.len(), 5);
        assert!(
            matches!(&items[0], NewsletterRow::GroupHeader(g) if g.sender_key == "crew@morningbrew.com" && !g.collapsed)
        );
        assert!(
            matches!(&items[1], NewsletterRow::Issue { group_key, summary_index: 0 } if group_key == "crew@morningbrew.com")
        );
        assert!(
            matches!(&items[2], NewsletterRow::Issue { group_key, summary_index: 1 } if group_key == "crew@morningbrew.com")
        );
        assert!(
            matches!(&items[3], NewsletterRow::GroupHeader(g) if g.sender_key == "dan@tldrnewsletter.com")
        );
        assert!(
            matches!(&items[4], NewsletterRow::Issue { group_key, summary_index: 2 } if group_key == "dan@tldrnewsletter.com")
        );

        // Collapse Morning Brew -> hides its 2 issues, leaves header + TLDR header + TLDR issue = 3 rows.
        assert!(state.toggle_collapse("crew+daily@MorningBrew.com"));
        assert!(state.is_collapsed("crew@morningbrew.com"));
        let collapsed_items = state.visible_items(&rows, NOW_MS);
        assert_eq!(collapsed_items.len(), 3);
        assert!(
            matches!(&collapsed_items[0], NewsletterRow::GroupHeader(g) if g.sender_key == "crew@morningbrew.com" && g.collapsed)
        );
        assert!(
            matches!(&collapsed_items[1], NewsletterRow::GroupHeader(g) if g.sender_key == "dan@tldrnewsletter.com")
        );
        assert!(matches!(
            &collapsed_items[2],
            NewsletterRow::Issue {
                summary_index: 2,
                ..
            }
        ));

        // Toggle back expands it.
        assert!(!state.toggle_collapse("crew@morningbrew.com"));
        assert_eq!(state.visible_items(&rows, NOW_MS).len(), 5);

        // Flat mode omits headers and returns 3 issues newest first.
        assert!(!state.toggle_grouped_mode());
        let flat = state.visible_items(&rows, NOW_MS);
        assert_eq!(flat.len(), 3);
        assert!(
            flat.iter()
                .all(|r| matches!(r, NewsletterRow::Issue { .. }))
        );
        assert!(matches!(
            &flat[0],
            NewsletterRow::Issue {
                summary_index: 0,
                ..
            }
        ));
        assert!(matches!(
            &flat[1],
            NewsletterRow::Issue {
                summary_index: 1,
                ..
            }
        ));
        assert!(matches!(
            &flat[2],
            NewsletterRow::Issue {
                summary_index: 2,
                ..
            }
        ));
    }

    #[test]
    fn one_click_unsubscribe_optimistic_confirm_fail_and_undo_transitions() {
        let rows = vec![
            make_summary(
                "m3",
                "Money Stuff",
                Some("matt@bloomberg.net"),
                NOW_MS - DAY_MS,
                true,
            ),
            with_unsub_action(
                make_summary(
                    "m2",
                    "Money Stuff",
                    Some("matt@bloomberg.net"),
                    NOW_MS - 2 * DAY_MS,
                    false,
                ),
                ConfirmationPolicy::Direct,
                Some("https://bloomberg.net/unsub"),
            ),
            make_summary(
                "m1",
                "Money Stuff",
                Some("matt@bloomberg.net"),
                NOW_MS - 3 * DAY_MS,
                false,
            ),
        ];

        let mut state = NewsletterState::new();
        assert!(!state.is_unsubscribed("matt@bloomberg.net"));

        // 1. Begin optimistic unsubscribe.
        let plan = state
            .begin_unsubscribe("matt@bloomberg.net", &rows)
            .expect("should produce plan");
        assert_eq!(plan.sender_key, "matt@bloomberg.net");
        assert_eq!(plan.display_name, "Money Stuff");
        assert_eq!(plan.target_key, Key::new("acct", "m2"));
        assert_eq!(
            plan.remaining_keys,
            vec![Key::new("acct", "m3"), Key::new("acct", "m1")]
        );
        assert_eq!(plan.all_thread_keys.len(), 3);
        assert!(plan.has_one_click_action);
        assert_eq!(
            plan.unsubscribe_url.as_deref(),
            Some("https://bloomberg.net/unsub")
        );
        assert_eq!(plan.archive_all_label(), "Archive all 3 issues");

        // Duplicate begin while pending returns None.
        assert!(
            state
                .begin_unsubscribe("matt@bloomberg.net", &rows)
                .is_none()
        );

        // Optimistic UI reflects unsubscribed + pending immediately.
        assert!(state.is_pending_unsubscribe("matt@bloomberg.net"));
        assert!(state.is_unsubscribed("matt@bloomberg.net"));
        let groups = state.groups(&rows, NOW_MS);
        assert!(groups[0].unsubscribed);
        assert!(groups[0].pending_unsubscribe);

        // 2. Roll back on failure -> cleanly restores non-unsubscribed state.
        assert!(state.fail_unsubscribe("matt@bloomberg.net"));
        assert!(!state.is_pending_unsubscribe("matt@bloomberg.net"));
        assert!(!state.is_unsubscribed("matt@bloomberg.net"));
        assert!(!state.groups(&rows, NOW_MS)[0].unsubscribed);

        // 3. Begin again, then confirm -> no longer pending, still unsubscribed.
        assert!(
            state
                .begin_unsubscribe("matt@bloomberg.net", &rows)
                .is_some()
        );
        assert!(state.confirm_unsubscribe("matt@bloomberg.net"));
        assert!(!state.is_pending_unsubscribe("matt@bloomberg.net"));
        assert!(state.is_unsubscribed("matt@bloomberg.net"));
        let confirmed_groups = state.groups(&rows, NOW_MS);
        assert!(confirmed_groups[0].unsubscribed);
        assert!(!confirmed_groups[0].pending_unsubscribe);

        // Rollup stats track unsubscribed count.
        let stats = summary_stats(&confirmed_groups);
        assert_eq!(stats.publication_count, 1);
        assert_eq!(stats.issue_count, 3);
        assert_eq!(stats.unread_issue_count, 1);
        assert_eq!(stats.unsubscribed_count, 1);

        // 4. Undo removes confirmed unsubscribe state completely.
        assert!(state.undo_unsubscribe("matt@bloomberg.net"));
        assert!(!state.is_unsubscribed("matt@bloomberg.net"));
        assert!(!state.undo_unsubscribe("matt@bloomberg.net"));
    }

    #[test]
    fn deduplicates_repeated_keys_and_handles_empty_input() {
        let state = NewsletterState::new();
        assert!(state.visible_items(&[], NOW_MS).is_empty());
        assert!(group_by_sender(&[], NOW_MS).is_empty());

        let rows = vec![
            make_summary(
                "dup",
                "Daring Fireball",
                Some("df@daringfireball.net"),
                NOW_MS - DAY_MS,
                true,
            ),
            make_summary(
                "dup",
                "Daring Fireball",
                Some("df@daringfireball.net"),
                NOW_MS - DAY_MS,
                true,
            ),
        ];
        let groups = group_by_sender(&rows, NOW_MS);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].total_count, 1);
        assert_eq!(groups[0].unread_count, 1);
    }

    #[test]
    fn row_keys_and_sort_cycling_are_stable() {
        let rows = vec![make_summary(
            "t1",
            "Pointer",
            Some("hi@pointer.io"),
            NOW_MS - DAY_MS,
            false,
        )];
        let mut state = NewsletterState::new();
        let items = state.visible_items(&rows, NOW_MS);
        assert_eq!(items[0].row_key(&rows), "newsletter-group:hi@pointer.io");
        assert_eq!(items[1].row_key(&rows), rows[0].key.row_key());

        assert_eq!(state.cycle_sort(), GroupSort::MostUnread);
        assert_eq!(state.cycle_sort(), GroupSort::MostFrequent);
        assert_eq!(state.cycle_sort(), GroupSort::Alphabetical);
        assert_eq!(state.cycle_sort(), GroupSort::MostRecent);
    }

    #[test]
    fn skips_me_participants_and_dismissed_unsubscribe_actions() {
        let mut s_replied = make_summary(
            "r1",
            "Lenny's Newsletter",
            Some("lenny@substack.com"),
            NOW_MS - DAY_MS,
            false,
        );
        // Simulate a thread where "me" appears first in `people`.
        s_replied.people.insert(
            0,
            Participant {
                name: "Me".to_owned(),
                address: Some("me@aplos.mail".to_owned()),
                me: true,
                sender: true,
            },
        );
        // Add an already-dismissed unsubscribe action on newest issue -> should NOT be chosen as verified.
        let mut dismissed_action = SuggestedAction::new(
            "act-dismissed",
            ActionKind::Unsubscribe,
            ActionSlot::RowSecondary,
            "Unsubscribe",
        );
        dismissed_action.dismissed = true;
        s_replied.triage = Some(ThreadTriageRow {
            row_actions: vec![dismissed_action],
            ..ThreadTriageRow::default()
        });

        let older_live = with_unsub_action(
            make_summary(
                "r0",
                "Lenny's Newsletter",
                Some("lenny@substack.com"),
                NOW_MS - 8 * DAY_MS,
                false,
            ),
            ConfirmationPolicy::ConfirmPopover,
            Some("https://substack.com/unsub"),
        );

        let rows = vec![s_replied, older_live];
        let groups = group_by_sender(&rows, NOW_MS);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].sender_key, "lenny@substack.com");
        assert_eq!(groups[0].unsubscribe_target, Some(Key::new("acct", "r0")));
        assert!(groups[0].has_one_click_unsubscribe);
    }

    #[test]
    fn most_frequent_tie_breaks_by_cadence_and_group_helpers_work() {
        // Both have 3 issues, but Daily has higher cadence than Monthly.
        let rows = vec![
            make_summary(
                "m1",
                "Monthly Review",
                Some("m@pub.io"),
                NOW_MS - DAY_MS,
                false,
            ),
            make_summary(
                "m2",
                "Monthly Review",
                Some("m@pub.io"),
                NOW_MS - 31 * DAY_MS,
                false,
            ),
            make_summary(
                "m3",
                "Monthly Review",
                Some("m@pub.io"),
                NOW_MS - 61 * DAY_MS,
                false,
            ),
            make_summary(
                "d1",
                "Daily Brief",
                Some("d@pub.io"),
                NOW_MS - 2 * DAY_MS,
                false,
            ),
            make_summary(
                "d2",
                "Daily Brief",
                Some("d@pub.io"),
                NOW_MS - 3 * DAY_MS,
                false,
            ),
            make_summary(
                "d3",
                "Daily Brief",
                Some("d@pub.io"),
                NOW_MS - 4 * DAY_MS,
                false,
            ),
        ];

        let mut groups = group_by_sender(&rows, NOW_MS);
        // Default MostRecent puts Monthly Review first (1d ago vs 2d ago).
        assert_eq!(groups[0].sender_key, "m@pub.io");

        // In-place sort by MostFrequent breaks 3-vs-3 tie using cadence (Daily > Monthly).
        sort_groups(&mut groups, GroupSort::MostFrequent);
        assert_eq!(groups[0].sender_key, "d@pub.io");
        assert_eq!(groups[0].cadence_label, "Daily");
        assert_eq!(groups[1].sender_key, "m@pub.io");
        assert_eq!(groups[1].cadence_label, "Monthly");

        // collapse_all / expand_all / begin_unsubscribe_group / prune_stale
        let mut state = NewsletterState::new();
        state.collapse_all(&groups);
        assert!(state.is_collapsed("d@pub.io"));
        assert!(state.is_collapsed("m@pub.io"));

        let plan = state
            .begin_unsubscribe_group(&groups[0])
            .expect("should plan unsubscribe from group");
        assert_eq!(plan.sender_key, "d@pub.io");
        assert_eq!(plan.total_issues(), 3);
        assert_eq!(plan.remaining_keys.len(), 2);

        state.confirm_unsubscribe("d@pub.io");
        assert!(state.begin_unsubscribe_group(&groups[1]).is_some());

        // Prune with only m@pub.io active -> d@pub.io drops from collapsed, stays in unsubscribed_senders.
        let mut active = BTreeSet::new();
        active.insert("m@pub.io".to_owned());
        state.prune_stale(&active);
        assert!(!state.is_collapsed("d@pub.io"));
        assert!(state.is_collapsed("m@pub.io"));
        assert!(state.is_unsubscribed("d@pub.io"));
        assert!(state.is_pending_unsubscribe("m@pub.io"));

        state.expand_all();
        assert!(!state.is_collapsed("m@pub.io"));

        // Single-issue archive label phrasing.
        let single_row = vec![make_summary(
            "s1",
            "One-Off",
            Some("one@pub.io"),
            NOW_MS - DAY_MS,
            true,
        )];
        let single_plan = state
            .begin_unsubscribe("one@pub.io", &single_row)
            .expect("single-issue plan");
        assert_eq!(single_plan.archive_all_label(), "Archive 1 issue");
        assert!(single_plan.remaining_keys.is_empty());
    }

    #[test]
    fn smart_unsubscribe_suggestion_flags_three_plus_consecutive_unread() {
        let rows = vec![
            // Neglected sender: 3 consecutive unread newest issues
            make_summary("n1", "Fieldnotes Weekly", Some("fn@pub.io"), NOW_MS - DAY_MS, true),
            make_summary("n2", "Fieldnotes Weekly", Some("fn@pub.io"), NOW_MS - 8 * DAY_MS, true),
            make_summary("n3", "Fieldnotes Weekly", Some("fn@pub.io"), NOW_MS - 15 * DAY_MS, true),
            // Engaged sender: newest read, older unread -> streak 0
            make_summary("e1", "Stratechery", Some("ben@stratechery.com"), NOW_MS - DAY_MS, false),
            make_summary("e2", "Stratechery", Some("ben@stratechery.com"), NOW_MS - 8 * DAY_MS, true),
            make_summary("e3", "Stratechery", Some("ben@stratechery.com"), NOW_MS - 15 * DAY_MS, true),
            // Only 2 consecutive unread -> below threshold
            make_summary("t1", "Morning Tide", Some("tide@pub.io"), NOW_MS - DAY_MS, true),
            make_summary("t2", "Morning Tide", Some("tide@pub.io"), NOW_MS - 2 * DAY_MS, true),
            make_summary("t3", "Morning Tide", Some("tide@pub.io"), NOW_MS - 3 * DAY_MS, false),
        ];
        let mut state = NewsletterState::new();
        let groups = state.groups(&rows, NOW_MS);
        assert_eq!(suggested_unsubscribe_count(&groups), 1);

        let (suggested, others) = partition_suggested(&groups);
        assert_eq!(suggested.len(), 1);
        assert_eq!(suggested[0].display_name, "Fieldnotes Weekly");
        assert_eq!(suggested[0].consecutive_unread, 3);
        assert_eq!(suggested[0].read_ratio_label(), "0 of 3 read");
        assert_eq!(others.len(), 2);

        // Once unsubscribed, no longer suggested.
        assert!(state.begin_unsubscribe_group(suggested[0]).is_some());
        let after = state.groups(&rows, NOW_MS);
        assert_eq!(suggested_unsubscribe_count(&after), 0);
    }

    #[test]
    fn cleanup_modal_builds_cleanly_in_light_and_dark_themes() {
        let rows = vec![
            make_summary("n1", "Fieldnotes Weekly", Some("fn@pub.io"), NOW_MS - DAY_MS, true),
            make_summary("n2", "Fieldnotes Weekly", Some("fn@pub.io"), NOW_MS - 8 * DAY_MS, true),
            make_summary("n3", "Fieldnotes Weekly", Some("fn@pub.io"), NOW_MS - 15 * DAY_MS, true),
            make_summary("e1", "Stratechery", Some("ben@stratechery.com"), NOW_MS - 2 * DAY_MS, false),
        ];
        let mut state = NewsletterState::new();
        let groups = state.groups(&rows, NOW_MS);
        #[derive(Default)]
        struct Dummy;
        for dark in [false, true] {
            let mut look = crate::theme::look();
            look.dark = dark;
            let k = crate::theme::kit(look);
            let _closed = cleanup_modal_panel::<Dummy>(
                &k,
                &state,
                &groups,
                560.0,
                |_, _, _| {},
                |_, _| {},
                |_, _, _| {},
                |_, _| {},
            );
            state.toggle_sort_menu();
            let _open = cleanup_modal_panel::<Dummy>(
                &k,
                &state,
                &groups,
                560.0,
                |_, _, _| {},
                |_, _| {},
                |_, _, _| {},
                |_, _| {},
            );
            state.set_sort(GroupSort::MostUnread);
            assert!(!state.sort_menu_open);
        }
    }
}
