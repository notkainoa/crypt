//! Sticky **`Do now`** priority section for the `Needs you` Home tab (`HOME_NEEDS_YOU`).
//!
//! Promotes genuinely time-sensitive or explicitly triage-urgent `Needs you` threads into a
//! dedicated `Do now` section directly above `Today`, using the exact same `Row::Heading` +
//! `held_band` sticky header mechanism as `Today` / `Yesterday` / `Earlier this week`.
//!
//! Because promotion mutates `List.held` in-place before `List::reindex()`, visual row order and
//! logical keyboard/selection order (`J`/`K`, `↑`/`↓`, `Enter`, Shift-range pick, `E` Archive,
//! `H` Snooze, Undo, and Split-view prev/next steppers) stay 100% synchronized.

use std::cmp::Ordering;
use std::collections::HashSet;

use inbox_api::{ActionEmphasis, ActionKind, LocalClock, Row, Summary};

use super::List;

/// Stable engine-style key for the `Do now` heading row (`Row::Heading`).
pub const HEADING_KEY: &str = "h:do_now";
/// Display label rendered in the sticky heading strip (identical typography to `Today`).
pub const HEADING_LABEL: &str = "Do now";

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;
/// Standard deadline window: overdue, today, or within the next 48 hours (2 civil days).
const STANDARD_WINDOW_MS: i64 = 48 * HOUR_MS;
const STANDARD_WINDOW_DAYS: i64 = 2;
/// Unpaid bill/invoice deadline window: overdue, today, or within the next 72 hours (3 civil days).
const INVOICE_WINDOW_MS: i64 = 72 * HOUR_MS;
const INVOICE_WINDOW_DAYS: i64 = 3;

/// Explicit break-glass / urgent phrases emitted in structured `ThreadTriageRow::why` by
/// deterministic triage (`heuristic.rs`) or the triage model (never matched against raw email body).
const URGENT_WHY_PHRASES: &[&str] = &[
    "security alert",
    "delivery issue",
    "payment failed",
    "payment declined",
    "account locked",
    "account suspended",
    "urgent",
    "overdue",
    "action required",
    "immediate action",
];

/// Sort key for a thread promoted into `Do now`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoNowRank {
    /// Effective deadline in epoch ms (soonest/overdue first). `None` for undated triage-urgent
    /// threads, which sort after deadline-qualified items.
    pub due_sort_ms: Option<i64>,
    /// Thread's newest message timestamp for newest-first tie-breaking.
    pub date_ms: i64,
}

impl Ord for DoNowRank {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.due_sort_ms, other.due_sort_ms) {
            (Some(a), Some(b)) => a.cmp(&b).then_with(|| other.date_ms.cmp(&self.date_ms)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => other.date_ms.cmp(&self.date_ms),
        }
    }
}

impl PartialOrd for DoNowRank {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// True when structured triage identifies the row as an unpaid bill or invoice.
pub fn is_unpaid_invoice(summary: &Summary) -> bool {
    let Some(tr) = summary.triage.as_ref() else {
        return false;
    };
    if tr.row_actions.iter().any(|a| a.live() && a.kind == ActionKind::PayInvoice) {
        return true;
    }
    if let Some(why) = tr.why.as_deref() {
        let low = why.to_ascii_lowercase();
        if low.contains("unpaid") && (low.contains("invoice") || low.contains("bill")) {
            return true;
        }
    }
    false
}

/// True when structured triage explicitly flags the row as urgent / break-glass.
/// Never triggers on impostor-flagged mail or unplaced triage states.
pub fn is_triage_urgent(summary: &Summary) -> bool {
    if summary.impostor.is_some() {
        return false;
    }
    let Some(tr) = summary.triage.as_ref() else {
        return false;
    };
    if !tr.state.places() {
        return false;
    }
    if tr.row_actions.iter().any(|a| a.live() && a.emphasis == ActionEmphasis::Danger) {
        return true;
    }
    if let Some(why) = tr.why.as_deref() {
        let low = why.to_ascii_lowercase();
        if URGENT_WHY_PHRASES.iter().any(|p| low.contains(p)) {
            return true;
        }
    }
    false
}

/// Converts a `due_date_ms` into a comparable epoch timestamp for sorting mixed date-only and
/// exact-time deadlines: date-only civil deadlines map to local end-of-day (`23:59:59.999` local)
/// so overdue dates sort strictly before `now_ms`, today sorts before tomorrow, and a timed event
/// tomorrow (e.g. 2:00 PM) sorts ahead of an end-of-day tomorrow task.
pub fn effective_due_ms(due_ms: i64, due_date_only: bool, clock: &LocalClock) -> i64 {
    if due_date_only {
        let offset_ms = i64::from(clock.offset_s) * 1000;
        let due_days = due_ms.div_euclid(DAY_MS);
        due_days
            .saturating_add(1)
            .saturating_mul(DAY_MS)
            .saturating_sub(1)
            .saturating_sub(offset_ms)
    } else {
        due_ms
    }
}

/// Evaluates whether a `Needs you` thread qualifies for `Do now`, returning its sort rank if so.
///
/// Strict bar (zero extra LLM calls):
/// - Pinned threads stay in `Pinned` and impostor-flagged threads are never promoted.
/// - Requires placed triage (`Seeded`, `Ready`, or `Stale`).
/// - Qualifies if it has a real `due_date_ms` that is overdue, today, or within 48h / 2 civil days
///   (or within 72h / 3 civil days for unpaid bills/invoices), OR if triage explicitly flags it urgent.
pub fn qualifies(summary: &Summary, clock: &LocalClock) -> Option<DoNowRank> {
    if summary.pinned || summary.impostor.is_some() {
        return None;
    }
    let tr = summary.triage.as_ref()?;
    if !tr.state.places() {
        return None;
    }
    let invoice = is_unpaid_invoice(summary);
    if let Some(due_ms) = tr.due_date_ms {
        let within_window = if tr.due_date_only {
            let offset_ms = i64::from(clock.offset_s) * 1000;
            let today_days = clock.now_ms.saturating_add(offset_ms).div_euclid(DAY_MS);
            let due_days = due_ms.div_euclid(DAY_MS);
            let day_delta = due_days - today_days;
            let max_days = if invoice { INVOICE_WINDOW_DAYS } else { STANDARD_WINDOW_DAYS };
            day_delta <= max_days
        } else {
            let max_ms = if invoice { INVOICE_WINDOW_MS } else { STANDARD_WINDOW_MS };
            due_ms.saturating_sub(clock.now_ms) <= max_ms
        };
        if within_window {
            return Some(DoNowRank {
                due_sort_ms: Some(effective_due_ms(due_ms, tr.due_date_only, clock)),
                date_ms: summary.facts.date,
            });
        }
    }
    if is_triage_urgent(summary) {
        return Some(DoNowRank {
            due_sort_ms: None,
            date_ms: summary.facts.date,
        });
    }
    None
}

fn is_pinned_heading(row: &Row) -> bool {
    matches!(row, Row::Heading { key, label, .. } if key == "h:Pinned" || label == "Pinned")
}

/// Promotes qualifying threads in `held` into a `Do now` section directly above the first date
/// heading (preserving any leading `Pinned` section untouched). Removes promoted rows from their
/// original date sections, updates remaining heading counts, drops empty date headings, and returns
/// the net change in `held.len()`.
pub(super) fn promote_rows(held: &mut Vec<Row>, has_more_pages: bool, clock: &LocalClock) -> isize {
    if held.is_empty() {
        return 0;
    }
    let pinned_end = if is_pinned_heading(&held[0]) {
        held[1..]
            .iter()
            .position(|r| matches!(r, Row::Heading { .. }))
            .map_or(held.len(), |off| 1 + off)
    } else {
        0
    };
    // Idempotency guard: never wrap twice if `Do now` is already present.
    if matches!(held.get(pinned_end), Some(Row::Heading { key, .. }) if key == HEADING_KEY) {
        return 0;
    }

    let mut promoted: Vec<(usize, DoNowRank)> = Vec::new();
    for (idx, row) in held.iter().enumerate().skip(pinned_end) {
        if let Row::Thread(summary) = row
            && let Some(rank) = qualifies(summary, clock)
        {
            promoted.push((idx, rank));
        }
    }
    if promoted.is_empty() {
        return 0;
    }
    // Sort soonest deadline first (overdue first), then undated triage-urgent (newest first),
    // with original index as deterministic final tie-breaker.
    promoted.sort_by(|(idx_a, rank_a), (idx_b, rank_b)| rank_a.cmp(rank_b).then_with(|| idx_a.cmp(idx_b)));

    let promoted_set: HashSet<usize> = promoted.iter().map(|(idx, _)| *idx).collect();
    let old_len = held.len();
    let mut out: Vec<Row> = Vec::with_capacity(old_len + 1);

    // 1. Preserve any leading Pinned section untouched.
    out.extend(held[..pinned_end].iter().cloned());

    // 2. Insert `Do now` section directly above `Today` (or the first remaining date heading).
    out.push(Row::Heading {
        key: HEADING_KEY.to_owned(),
        label: HEADING_LABEL.to_owned(),
        count: promoted.len(),
    });
    for &(orig_idx, _) in &promoted {
        out.push(held[orig_idx].clone());
    }

    // 3. Rebuild remaining sections without duplicates, pruning date headings left empty.
    let mut pending_heading: Option<(String, String, usize)> = None;
    let mut section_rows: Vec<Row> = Vec::new();

    let flush_section = |out: &mut Vec<Row>,
                         pending: &mut Option<(String, String, usize)>,
                         rows: &mut Vec<Row>,
                         is_trailing: bool| {
        if let Some((key, label, orig_count)) = pending.take() {
            if !rows.is_empty() || (is_trailing && has_more_pages) {
                let count = if is_trailing && has_more_pages { orig_count } else { rows.len() };
                out.push(Row::Heading { key, label, count });
                out.append(rows);
            } else {
                rows.clear();
            }
        } else {
            out.append(rows);
        }
    };

    for (idx, row) in held.iter().enumerate().skip(pinned_end) {
        if promoted_set.contains(&idx) {
            continue;
        }
        match row {
            Row::Heading { key, label, count } => {
                flush_section(&mut out, &mut pending_heading, &mut section_rows, false);
                pending_heading = Some((key.clone(), label.clone(), *count));
            }
            other => {
                section_rows.push(other.clone());
            }
        }
    }
    flush_section(&mut out, &mut pending_heading, &mut section_rows, true);

    let delta = out.len() as isize - old_len as isize;
    *held = out;
    delta
}

/// Applies `Do now` promotion in-place to a `Needs you` [`List`] when anchored at `lo == 0`.
pub(super) fn apply(list: &mut List, clock: &LocalClock) -> bool {
    if list.lo() != 0 || list.held.is_empty() {
        return false;
    }
    let has_more_pages = list.end() < list.total();
    let delta = promote_rows(&mut list.held, has_more_pages, clock);
    if delta == 0 && !matches!(list.held.iter().find(|r| matches!(r, Row::Heading { key, .. } if key == HEADING_KEY)), Some(_)) {
        return false;
    }
    list.total = list.total.saturating_add_signed(delta);
    list.heading_delta += delta;
    list.reindex();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::{Event, Item, Mail};
    use inbox_api::{
        AplosJob, Card, Count, DecidedBy, HomeSection, Impostor, Key, ListPage, Section,
        SidebarBucket, SuggestedAction, ThreadTriageRow, Treatment, TriageState,
    };
    use inbox_core::views::{HOME_NEEDS_YOU, HOME_UPDATES};
    use inbox_core::{LocalClock, Settings};
    use std::collections::HashMap;

    // 2026-12-18 17:00:00 PST (UTC-8) = 2026-12-19 01:00:00 UTC.
    const PST_OFFSET_S: i32 = -8 * 3600;
    const TODAY_UTC_MIDNIGHT: i64 = 1_797_552_000_000; // 2026-12-18 00:00:00 UTC
    const NOW_MS: i64 = TODAY_UTC_MIDNIGHT + (17 + 8) * HOUR_MS; // 2026-12-18 17:00 PST

    fn test_clock() -> LocalClock {
        LocalClock::new(NOW_MS, PST_OFFSET_S)
    }

    fn make_summary(
        id: &str,
        subject: &str,
        date_ms: i64,
        due_date_ms: Option<i64>,
        due_date_only: bool,
        why: Option<&str>,
        actions: Vec<SuggestedAction>,
    ) -> Summary {
        let mut s = Summary {
            key: Key::new("work", id),
            facts: Card {
                account: "work".into(),
                id: id.into(),
                sender: "Priya Raman".into(),
                sender_address: Some("priya@fieldnote.example".into()),
                subject: subject.into(),
                preview: subject.into(),
                date: date_ms,
                unread: true,
                unread_count: 1,
                messages: 1,
                starred: false,
                attachment: false,
                draft: false,
                invite: false,
                category: "People".into(),
                team: false,
                basis: "direct".into(),
                arrived_at: None,
            },
            participants: "Priya Raman".into(),
            people: Vec::new(),
            lead: "Priya Raman".into(),
            mailboxes: vec!["work:inbox".into()],
            fresh: true,
            impostor: None,
            warning: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: Some(ThreadTriageRow {
                job: AplosJob::Ask,
                bucket: SidebarBucket::Home,
                section: Some(HomeSection::NeedsYou),
                treatment: Treatment::Brief,
                state: TriageState::Seeded,
                decided_by: DecidedBy::Decisions,
                short_summary: Some(subject.into()),
                due_date_ms,
                due_date_only,
                awaiting_reply: false,
                waiting_overdue: false,
                row_actions: actions,
                why: why.map(str::to_owned),
                quote: None,
                triage_rev: 1,
            }),
        };
        s.triage = s.triage.map(ThreadTriageRow::normalized);
        s
    }

    fn pay_action() -> SuggestedAction {
        SuggestedAction::new(
            "act-pay",
            ActionKind::PayInvoice,
            inbox_api::ActionSlot::RowPrimary,
            "Pay $3,420",
        )
    }

    fn danger_action() -> SuggestedAction {
        let mut a = SuggestedAction::new(
            "act-danger",
            ActionKind::OpenLink,
            inbox_api::ActionSlot::RowPrimary,
            "Review alert",
        );
        a.emphasis = ActionEmphasis::Danger;
        a
    }

    fn make_page(tab: &'static str, rows: Vec<Row>, clock: LocalClock) -> ListPage {
        let threads = rows.iter().filter(|r| matches!(r, Row::Thread(_))).count();
        ListPage {
            first_ordinal: 0,
            first_conversation: 0,
            revision: 1,
            epoch: 1,
            clock,
            title: "All inboxes".into(),
            rows_total: rows.len(),
            count: Count { total: threads, unread: threads },
            rows,
            next: None,
            sections: vec![
                Section { id: HOME_NEEDS_YOU, name: "Needs you", count: Count { total: threads, unread: threads } },
                Section { id: HOME_UPDATES, name: "Updates", count: Count { total: 2, unread: 1 } },
            ],
            tabs: Vec::new(),
            active_tab: Some(tab),
        }
    }

    #[test]
    fn strict_qualification_covers_deadlines_invoices_urgent_and_excludes_casual() {
        let clock = test_clock();

        // 1. Overdue date-only -> qualifies
        let overdue = make_summary("overdue", "Overdue form", NOW_MS - 3 * DAY_MS, Some(TODAY_UTC_MIDNIGHT - DAY_MS), true, None, vec![]);
        assert!(qualifies(&overdue, &clock).is_some());

        // 2. Due today date-only -> qualifies
        let today = make_summary("today", "Q3 Budget sign-off", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![]);
        assert!(qualifies(&today, &clock).is_some());

        // 3. Due in 36h exact timestamp -> qualifies (<= 48h)
        let timed_36h = make_summary("timed36", "Design review", NOW_MS - 2 * HOUR_MS, Some(NOW_MS + 36 * HOUR_MS), false, None, vec![]);
        assert!(qualifies(&timed_36h, &clock).is_some());

        // 4. Due in 52h exact timestamp (non-invoice) -> does NOT qualify (> 48h)
        let timed_52h = make_summary("timed52", "Future review", NOW_MS - 2 * HOUR_MS, Some(NOW_MS + 52 * HOUR_MS), false, None, vec![]);
        assert!(qualifies(&timed_52h, &clock).is_none());

        // 5. Non-invoice date-only due in 3 days -> does NOT qualify (standard bar is 48h / 2d)
        let non_invoice_3d = make_summary("noninv3d", "Wren & Fox menu boards", NOW_MS - 4 * HOUR_MS, Some(TODAY_UTC_MIDNIGHT + 3 * DAY_MS), true, Some("Client revision request"), vec![]);
        assert!(qualifies(&non_invoice_3d, &clock).is_none());

        // 6. Unpaid invoice date-only due in 3 days -> qualifies (<= 72h / 3d)
        let invoice_3d = make_summary("inv3d", "Stratus invoice", NOW_MS - 2 * HOUR_MS, Some(TODAY_UTC_MIDNIGHT + 3 * DAY_MS), true, Some("Unpaid vendor invoice due in 3 days"), vec![pay_action()]);
        assert!(qualifies(&invoice_3d, &clock).is_some());

        // 7. Unpaid invoice due in 16 days -> does NOT qualify (> 72h / 3d)
        let invoice_16d = make_summary("inv16d", "Studio North invoice", NOW_MS - 5 * HOUR_MS, Some(TODAY_UTC_MIDNIGHT + 16 * DAY_MS), true, Some("Unpaid contractor invoice"), vec![pay_action()]);
        assert!(qualifies(&invoice_16d, &clock).is_none());

        // 8. Explicit AI/triage urgent (security alert or Danger action) -> qualifies even without due date
        let urgent_sec = make_summary("sec", "Unusual sign-in", NOW_MS - HOUR_MS, None, false, Some("Security alert on your account"), vec![]);
        assert!(qualifies(&urgent_sec, &clock).is_some());
        let urgent_danger = make_summary("danger", "Action needed", NOW_MS - HOUR_MS, None, false, None, vec![danger_action()]);
        assert!(qualifies(&urgent_danger, &clock).is_some());

        // 9. Casual human emails without deadline -> stay in Today/Yesterday
        let lunch = make_summary("lunch", "Lunch?", NOW_MS - HOUR_MS, None, false, Some("Personal message from someone you know"), vec![]);
        assert!(qualifies(&lunch, &clock).is_none());
        let hike = make_summary("hike", "Saturday?", NOW_MS - 2 * HOUR_MS, None, false, Some("Personal message from someone you know"), vec![]);
        assert!(qualifies(&hike, &clock).is_none());

        // 10. Impostor/phishing is NEVER promoted even if why/due looks urgent
        let mut phish = make_summary("phish", "Urgent wire", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, Some("Security alert on your account"), vec![]);
        phish.impostor = Some(Impostor::Lookalike {
            domain: "p0stbox.example".into(),
            like: "postbox.example".into(),
        });
        assert!(qualifies(&phish, &clock).is_none());

        // 11. Pinned thread stays in Pinned (never duplicated into Do now)
        let mut pinned = make_summary("pinned", "Pinned urgent", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![]);
        pinned.pinned = true;
        assert!(qualifies(&pinned, &clock).is_none());
    }

    #[test]
    fn ordering_soonest_deadline_first_then_undated_urgent_newest_first_with_zero_duplicates() {
        let clock = test_clock();
        let casual_today = make_summary("casual-1", "Sunday afternoon", NOW_MS - 10 * 60_000, None, false, Some("Personal message"), vec![]);
        let inv_3d = make_summary("inv-3d", "Stratus invoice", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT + 3 * DAY_MS), true, Some("Unpaid vendor invoice"), vec![pay_action()]);
        let urgent_old = make_summary("urgent-old", "Older alert", NOW_MS - 6 * HOUR_MS, None, false, Some("Security alert on your account"), vec![]);
        let urgent_new = make_summary("urgent-new", "Newer alert", NOW_MS - 20 * 60_000, None, false, Some("Delivery issue needs action"), vec![]);
        let due_today = make_summary("due-today", "Q3 Budget", NOW_MS - 30 * 60_000, Some(TODAY_UTC_MIDNIGHT), true, None, vec![]);
        let due_tomorrow_2pm = make_summary("due-tmrw-2pm", "Design review", NOW_MS - 2 * HOUR_MS, Some(NOW_MS + 21 * HOUR_MS), false, None, vec![]);
        let due_tomorrow_eod = make_summary("due-tmrw-eod", "Proof sign-off", NOW_MS - 3 * DAY_MS, Some(TODAY_UTC_MIDNIGHT + DAY_MS), true, None, vec![]);
        let overdue = make_summary("overdue", "Past due form", NOW_MS - 2 * DAY_MS, Some(TODAY_UTC_MIDNIGHT - DAY_MS), true, None, vec![]);
        let casual_yest = make_summary("casual-2", "Christmas plans", NOW_MS - 2 * DAY_MS, None, false, Some("Personal message"), vec![]);

        let mut rows = vec![
            Row::Heading { key: "h:today".into(), label: "Today".into(), count: 6 },
            Row::Thread(casual_today),
            Row::Thread(urgent_new),
            Row::Thread(due_today),
            Row::Thread(inv_3d),
            Row::Thread(due_tomorrow_2pm),
            Row::Thread(urgent_old),
            Row::Heading { key: "h:yesterday".into(), label: "Yesterday".into(), count: 3 },
            Row::Thread(overdue),
            Row::Thread(due_tomorrow_eod),
            Row::Thread(casual_yest),
        ];

        let delta = promote_rows(&mut rows, false, &clock);
        assert_eq!(delta, 1, "added Do now heading, kept Today and Yesterday");

        let labels_and_ids: Vec<String> = rows
            .iter()
            .map(|r| match r {
                Row::Heading { label, count, .. } => format!("H:{label}({count})"),
                Row::Thread(s) => s.key.id.clone(),
                _ => "other".into(),
            })
            .collect();

        assert_eq!(
            labels_and_ids,
            vec![
                "H:Do now(7)",
                "overdue",
                "due-today",
                "due-tmrw-2pm",
                "due-tmrw-eod",
                "inv-3d",
                "urgent-new",
                "urgent-old",
                "H:Today(1)",
                "casual-1",
                "H:Yesterday(1)",
                "casual-2",
            ]
        );
        // Zero duplicates across all threads.
        let mut seen = HashSet::new();
        for r in &rows {
            if let Row::Thread(s) = r {
                assert!(seen.insert(s.key.clone()), "duplicate thread {:?}", s.key);
            }
        }
        assert_eq!(seen.len(), 9);
    }

    #[test]
    fn pinned_section_stays_above_do_now_without_duplicates() {
        let clock = test_clock();
        let mut pinned_row = make_summary("pin-1", "Pinned urgent", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![]);
        pinned_row.pinned = true;
        let urgent_row = make_summary("due-1", "Budget due today", NOW_MS - 2 * HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![]);
        let casual_row = make_summary("cas-1", "Lunch?", NOW_MS - 3 * HOUR_MS, None, false, None, vec![]);

        let mut rows = vec![
            Row::Heading { key: "h:Pinned".into(), label: "Pinned".into(), count: 1 },
            Row::Thread(pinned_row),
            Row::Heading { key: "h:today".into(), label: "Today".into(), count: 2 },
            Row::Thread(urgent_row),
            Row::Thread(casual_row),
        ];
        let delta = promote_rows(&mut rows, false, &clock);
        assert_eq!(delta, 1);
        let labels: Vec<String> = rows
            .iter()
            .map(|r| match r {
                Row::Heading { label, count, .. } => format!("H:{label}({count})"),
                Row::Thread(s) => s.key.id.clone(),
                _ => "other".into(),
            })
            .collect();
        assert_eq!(labels, vec!["H:Pinned(1)", "pin-1", "H:Do now(1)", "due-1", "H:Today(1)", "cas-1"]);
    }

    #[test]
    fn empty_do_now_is_omitted_and_empty_date_heading_is_pruned() {
        let clock = test_clock();

        // Case A: 0 qualifying threads -> no Do now heading at all.
        let mut none_qualify = vec![
            Row::Heading { key: "h:today".into(), label: "Today".into(), count: 2 },
            Row::Thread(make_summary("c1", "Lunch?", NOW_MS - HOUR_MS, None, false, None, vec![])),
            Row::Thread(make_summary("c2", "Saturday?", NOW_MS - 2 * HOUR_MS, None, false, None, vec![])),
        ];
        assert_eq!(promote_rows(&mut none_qualify, false, &clock), 0);
        assert!(matches!(&none_qualify[0], Row::Heading { label, .. } if label == "Today"));

        // Case B: All rows in Today qualify -> Today heading is pruned cleanly (no empty heading).
        let mut all_today = vec![
            Row::Heading { key: "h:today".into(), label: "Today".into(), count: 1 },
            Row::Thread(make_summary("u1", "Q3 Budget", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![])),
            Row::Heading { key: "h:yesterday".into(), label: "Yesterday".into(), count: 1 },
            Row::Thread(make_summary("c2", "Old note", NOW_MS - 30 * HOUR_MS, None, false, None, vec![])),
        ];
        let delta = promote_rows(&mut all_today, false, &clock);
        assert_eq!(delta, 0, "+1 Do now heading and -1 pruned Today heading = 0 net");
        let labels: Vec<String> = all_today
            .iter()
            .map(|r| match r {
                Row::Heading { label, count, .. } => format!("H:{label}({count})"),
                Row::Thread(s) => s.key.id.clone(),
                _ => "other".into(),
            })
            .collect();
        assert_eq!(labels, vec!["H:Do now(1)", "u1", "H:Yesterday(1)", "c2"]);
    }

    #[test]
    fn jk_navigation_matches_visual_order_and_only_applies_to_needs_you() {
        let clock = test_clock();
        let make_rows = || {
            vec![
                Row::Heading { key: "h:today".into(), label: "Today".into(), count: 3 },
                Row::Thread(make_summary("casual-today", "Sunday afternoon", NOW_MS - 10 * 60_000, None, false, None, vec![])),
                Row::Thread(make_summary("budget-today", "Q3 Budget", NOW_MS - 30 * 60_000, Some(TODAY_UTC_MIDNIGHT), true, None, vec![])),
                Row::Thread(make_summary("stratus-inv", "Stratus invoice", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT + 3 * DAY_MS), true, Some("Unpaid vendor invoice"), vec![pay_action()])),
                Row::Heading { key: "h:yesterday".into(), label: "Yesterday".into(), count: 1 },
                Row::Thread(make_summary("yest-casual", "Christmas plans", NOW_MS - 30 * HOUR_MS, None, false, None, vec![])),
            ]
        };

        // 1. Needs you tab: Do now sits above Today, and J walks cleanly top-to-bottom without jumping.
        let mut mail = Mail::new(Settings::default(), clock, &HashMap::new());
        let page = make_page(HOME_NEEDS_YOU, make_rows(), clock);
        mail.land(List::from_page(page), false, &mut crate::mail::Effects::new());

        assert!(matches!(mail.list().row(0), Some(Row::Heading { label, .. }) if label == "Do now"));
        assert!(matches!(mail.list().row(3), Some(Row::Heading { label, .. }) if label == "Today"));
        assert!(matches!(mail.list().row(5), Some(Row::Heading { label, .. }) if label == "Yesterday"));

        let mut visited = Vec::new();
        for step in 0..4 {
            let _ = mail.step(Event::Move(1), step as f64);
            if let Some(Item::Thread(k)) = mail.cursor() {
                visited.push(k.id);
            }
        }
        assert_eq!(
            visited,
            vec!["budget-today", "stratus-inv", "casual-today", "yest-casual"],
            "J must walk Do now -> Today -> Yesterday in exact visual order"
        );

        // K walks strictly back up in reverse visual order.
        let mut back = Vec::new();
        for step in 0..3 {
            let _ = mail.step(Event::Move(-1), (10 + step) as f64);
            if let Some(Item::Thread(k)) = mail.cursor() {
                back.push(k.id);
            }
        }
        assert_eq!(back, vec!["casual-today", "stratus-inv", "budget-today"]);

        // 2. Updates, New people, Waiting on, Newsletters, Receipts & Records, Other, All mail
        //    NEVER show Do now even if rows carry near-term deadlines!
        for tab in [
            HOME_UPDATES,
            inbox_core::views::HOME_NEW_PEOPLE,
            inbox_core::views::HOME_WAITING_ON,
            crate::mail::signin::HOME_SIGNINS,
        ] {
            let mut other_mail = Mail::new(Settings::default(), clock, &HashMap::new());
            let other_page = make_page(tab, make_rows(), clock);
            other_mail.land(List::from_page(other_page), false, &mut crate::mail::Effects::new());
            assert!(
                matches!(other_mail.list().row(0), Some(Row::Heading { label, .. }) if label == "Today"),
                "tab {tab} must never promote rows into Do now"
            );
        }

        for scope in [
            crate::mail::dir::bucket_scope(SidebarBucket::Newsletters),
            crate::mail::dir::bucket_scope(SidebarBucket::ReceiptsRecords),
            crate::mail::dir::bucket_scope(SidebarBucket::EverythingElse),
            inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@all".to_owned())),
        ] {
            let mut bucket_mail = Mail::new(Settings::default(), clock, &HashMap::new());
            bucket_mail.step(Event::SetScope(scope.clone()), 0.0);
            let bucket_page = make_page(HOME_NEEDS_YOU, make_rows(), clock);
            bucket_mail.land(List::from_page(bucket_page), false, &mut crate::mail::Effects::new());
            assert!(
                matches!(bucket_mail.list().row(0), Some(Row::Heading { label, .. }) if label == "Today"),
                "scope {scope:?} must never promote rows into Do now"
            );
        }
    }

    #[test]
    fn shift_range_pick_and_split_view_stay_synchronized_across_do_now_into_today() {
        let clock = test_clock();
        let rows = vec![
            Row::Heading { key: "h:today".into(), label: "Today".into(), count: 3 },
            Row::Thread(make_summary("casual-today", "Sunday afternoon", NOW_MS - 10 * 60_000, None, false, None, vec![])),
            Row::Thread(make_summary("budget-today", "Q3 Budget", NOW_MS - 30 * 60_000, Some(TODAY_UTC_MIDNIGHT), true, None, vec![])),
            Row::Thread(make_summary("stratus-inv", "Stratus invoice", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT + 3 * DAY_MS), true, Some("Unpaid vendor invoice"), vec![pay_action()])),
            Row::Heading { key: "h:yesterday".into(), label: "Yesterday".into(), count: 1 },
            Row::Thread(make_summary("yest-casual", "Christmas plans", NOW_MS - 30 * HOUR_MS, None, false, None, vec![])),
        ];

        let mut mail = Mail::new(Settings::default(), clock, &HashMap::new());
        mail.land(List::from_page(make_page(HOME_NEEDS_YOU, rows, clock)), false, &mut crate::mail::Effects::new());

        // Move cursor onto first Do now row (`budget-today`), then Shift-click `casual-today` in Today.
        let _ = mail.step(Event::Move(1), 0.1);
        assert_eq!(mail.cursor(), Some(Item::Thread(Key::new("work", "budget-today"))));
        let _ = mail.step(Event::PickTo(Key::new("work", "casual-today")), 0.2);

        // Must pick contiguous visual range: budget-today -> stratus-inv -> casual-today (NOT yest-casual).
        assert!(mail.is_picked(&Key::new("work", "budget-today")));
        assert!(mail.is_picked(&Key::new("work", "stratus-inv")));
        assert!(mail.is_picked(&Key::new("work", "casual-today")));
        assert!(!mail.is_picked(&Key::new("work", "yest-casual")));
        assert_eq!(mail.picked_count(), 3);

        // Clear picks, enable split view, open first Do now row via keyboard (`OpenCursor`),
        // and step J/K through Do now -> Today -> back to Do now in exact visual order.
        let _ = mail.step(Event::ClearPicks, 0.3);
        mail.set_split_wide(true);
        let _ = mail.step(Event::SplitShow(Key::new("work", "budget-today")), 0.4);
        assert_eq!(mail.split_key(), Some(&Key::new("work", "budget-today")));
        // First J after a pointer click (`PickTo`/`SplitShow`) reveals the keyboard cursor on the
        // current row; subsequent J presses advance strictly top-to-bottom across Do now -> Today.
        let _ = mail.step(Event::Move(1), 0.45);
        assert_eq!(mail.split_key(), Some(&Key::new("work", "budget-today")));

        let _ = mail.step(Event::Move(1), 0.5);
        assert_eq!(mail.split_key(), Some(&Key::new("work", "stratus-inv")));

        let _ = mail.step(Event::Move(1), 0.6);
        assert_eq!(mail.split_key(), Some(&Key::new("work", "casual-today")));

        let _ = mail.step(Event::Move(1), 0.65);
        assert_eq!(mail.split_key(), Some(&Key::new("work", "yest-casual")));

        let _ = mail.step(Event::Move(-1), 0.7);
        assert_eq!(mail.split_key(), Some(&Key::new("work", "casual-today")));

        let _ = mail.step(Event::Move(-1), 0.75);
        assert_eq!(mail.split_key(), Some(&Key::new("work", "stratus-inv")));
    }
}
