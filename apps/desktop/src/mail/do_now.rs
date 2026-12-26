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

use inbox_api::{ActionEmphasis, ActionKind, Key, LocalClock, Row, Summary};

use super::List;

/// Stable engine-style key for the `Do now` heading row (`Row::Heading`).
pub const HEADING_KEY: &str = "h:do_now";
/// Display label rendered in the sticky heading strip (identical typography to `Today`).
pub const HEADING_LABEL: &str = "Do now";

/// Whether a conversation stands under `Do now`, which names no day: its row says the day itself.
pub fn holds(list: &List, key: &Key) -> bool {
    let mut under = list.held.iter().skip_while(|r| !matches!(r, Row::Heading { key, .. } if key == HEADING_KEY)).skip(1).take_while(|r| !matches!(r, Row::Heading { .. }));
    under.any(|r| matches!(r, Row::Thread(t) if t.key == *key))
}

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
    // The reader's own words for those two (`Family::why`).
    "problem with your account",
    "needs a look",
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
        // The day's own end, which a daylight-saving change moves.
        clock.day_start(clock.now_ms, due_ms.div_euclid(DAY_MS) - clock.today() + 1).saturating_sub(1)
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
    // Answered, there's nothing to do now, whatever date the answer itself names.
    if tr.replied() {
        return None;
    }
    let invoice = is_unpaid_invoice(summary);
    if let Some(due_ms) = tr.due_date_ms {
        let within_window = if tr.due_date_only {
            let today_days = clock.today();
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
/// the net change in `held.len()`. `staying`: conversations that keep their place meanwhile.
pub(super) fn promote_rows(held: &mut Vec<Row>, has_more_pages: bool, clock: &LocalClock, staying: &Staying) -> isize {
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
    // Those that are up there already, in the order they stand in: place, and rank if they have one.
    let mut there: Vec<(usize, usize, Option<DoNowRank>)> = Vec::new();
    for (idx, row) in held.iter().enumerate().skip(pinned_end) {
        if let Row::Thread(summary) = row {
            if let Some(place) = staying.up.iter().position(|k| *k == summary.key) {
                there.push((place, idx, qualifies(summary, clock)));
            } else if !staying.below.contains(&summary.key)
                && let Some(rank) = qualifies(summary, clock)
            {
                promoted.push((idx, rank));
            }
        }
    }
    if promoted.is_empty() && there.is_empty() {
        return 0;
    }
    there.sort_by_key(|(place, ..)| *place);
    // Sort soonest deadline first (overdue first), then undated triage-urgent (newest first),
    // with original index as deterministic final tie-breaker.
    promoted.sort_by(|(idx_a, rank_a), (idx_b, rank_b)| rank_a.cmp(rank_b).then_with(|| idx_a.cmp(idx_b)));

    // What comes new goes in among them, and none of them changes its place among the others.
    let mut order: Vec<(usize, Option<DoNowRank>)> = there.into_iter().map(|(_, idx, rank)| (idx, rank)).collect();
    for (idx, rank) in promoted {
        let at = order.iter().position(|(_, r)| r.as_ref().is_some_and(|r| rank < *r)).unwrap_or(order.len());
        order.insert(at, (idx, Some(rank)));
    }
    let promoted: Vec<usize> = order.into_iter().map(|(idx, _)| idx).collect();
    let promoted_set: HashSet<usize> = promoted.iter().copied().collect();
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
    for &orig_idx in &promoted {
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

/// Conversations that keep their place when the list is read again in place, so none jumps from under
/// the pointer: one whose deadline has just been read, or one that has just been answered.
#[derive(Default)]
pub(super) struct Staying {
    /// On screen below `Do now`.
    below: HashSet<Key>,
    /// In `Do now`, in their order.
    up: Vec<Key>,
}

impl Staying {
    pub(super) fn of(list: &List, visible: std::ops::Range<usize>) -> Self {
        let heads = |r: &Row| matches!(r, Row::Heading { .. });
        let key = |j: usize| if let Some(Row::Thread(t)) = list.held.get(j) { Some(t.key.clone()) } else { None };
        let from = list.held.iter().position(|r| matches!(r, Row::Heading { key, .. } if key == HEADING_KEY));
        let section = from.map_or(0..0, |f| f..list.held[f + 1..].iter().position(heads).map_or(list.held.len(), |n| f + 1 + n));
        let on_screen = visible.filter_map(|i| i.checked_sub(list.lo())).filter(|j| !section.contains(j));
        Self { below: on_screen.filter_map(key).collect(), up: section.clone().filter_map(key).collect() }
    }

    /// Whether any of them stands elsewhere than it belongs in `list`.
    pub(super) fn keeps_any_back(&self, list: &List, clock: &LocalClock) -> bool {
        list.held.iter().any(|r| match r {
            Row::Thread(t) if self.below.contains(&t.key) => qualifies(t, clock).is_some(),
            Row::Thread(t) if self.up.contains(&t.key) => qualifies(t, clock).is_none(),
            _ => false,
        })
    }
}

/// Applies `Do now` promotion in-place to a `Needs you` [`List`] when anchored at `lo == 0`.
pub(super) fn apply(list: &mut List, clock: &LocalClock, staying: &Staying) -> bool {
    if list.lo() != 0 || list.held.is_empty() {
        return false;
    }
    let has_more_pages = list.end() < list.total();
    let delta = promote_rows(&mut list.held, has_more_pages, clock, staying);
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
    use crate::mail::{Changed, Event, Item, Mail, Req};
    use inbox_api::{
        ActionSlot, Answer, AplosJob, Card, ChangeFeed, Count, DecidedBy, DirectoryPage, HomeSection, Impostor, Key, ListPage, RowChange, RowChangeKind, Section,
        SidebarBucket, SuggestedAction, ThreadTriageRow, Treatment, TriageState,
    };
    use inbox_core::views::{HOME_NEEDS_YOU, HOME_UPDATES};
    use inbox_core::{LocalClock, MailScope, Settings};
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
                quote: None,
                why: why.map(str::to_owned),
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
    fn the_same_list_read_again_draws_nothing_and_any_change_in_it_does() {
        let rows = || {
            vec![
                Row::Heading { key: "today".into(), label: "Today".into(), count: 2 },
                Row::Thread(make_summary("a", "Budget sign-off", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![])),
                Row::Thread(make_summary("b", "Lunch?", NOW_MS - 2 * HOUR_MS, None, false, None, vec![])),
            ]
        };
        let mut m = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let mut land = |rows: Vec<Row>, revision: u64, change: &dyn Fn(&mut ListPage)| {
            let mut page = make_page(HOME_NEEDS_YOU, rows, test_clock());
            page.revision = revision;
            change(&mut page);
            let before = (m.revisions(), m.list().version);
            m.land(super::super::List::from_page(page), true, &mut Vec::new());
            assert_eq!(m.list().revision, revision, "what the engine's at is kept either way");
            before != (m.revisions(), m.list().version)
        };
        assert!(land(rows(), 1, &|_| {}), "the first list");
        assert!(!land(rows(), 2, &|_| {}), "the same rows at a later revision");
        assert!(land(rows(), 3, &|p| p.sections[1].count.unread += 1), "another tab's count");
        assert!(!land(rows(), 4, &|p| p.sections[1].count.unread += 1));
        let mut read = rows();
        if let Row::Thread(t) = &mut read[2] {
            t.facts.unread = false;
        }
        assert!(land(read, 5, &|p| p.sections[1].count.unread += 1), "a conversation read elsewhere");
        let mut fewer = rows();
        fewer.pop();
        assert!(land(fewer, 6, &|_| {}), "a conversation gone");
        assert!(land(rows(), 7, &|p| p.rows_total += 40), "more below what's held");
    }

    fn two() -> Vec<Row> {
        ["a", "b"].iter().zip(1..).map(|(id, h)| Row::Thread(make_summary(id, "Hello", NOW_MS - h * HOUR_MS, None, false, None, vec![]))).collect()
    }

    /// The app with `rows` on screen, read as it reads them: asked for, then answered.
    fn showing(scope: MailScope, rows: Vec<Row>) -> Mail {
        let mut m = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        m.engine_ready();
        if scope != MailScope::Inboxes {
            m.go_to(super::super::Route { scope, ..Default::default() }, &mut Vec::new());
        }
        assert!(answered(&mut m, 1, &rows, None), "the first list is drawn");
        assert_eq!(m.list().items().len(), rows.len());
        m
    }

    /// Answers what the app asks now for its list: whether the window is drawn again for it.
    fn answered(m: &mut Mail, revision: u64, rows: &[Row], feed: Option<ChangeFeed>) -> bool {
        let (mut drawn, mut read) = (false, false);
        for _ in 0..3 {
            for req in m.pump() {
                let answer = match &req {
                    Req::View { .. } => {
                        let mut page = make_page(HOME_NEEDS_YOU, rows.to_vec(), test_clock());
                        page.revision = revision;
                        Answer::View(page)
                    }
                    Req::Changes { .. } => Answer::Changes(feed.clone()),
                    _ => continue,
                };
                let before = m.sight();
                let now = m.last_now;
                let fx = m.answer(req, Ok(answer), now);
                drawn |= !fx.is_empty() || before != m.sight();
                read = true;
            }
        }
        assert!(read, "the app asked for its list");
        assert_eq!(m.list().revision, revision);
        drawn
    }

    /// The engine tells of a change somewhere else (the server, the menu bar, another window, a
    /// reminder's time), and the app reads its list again: whether the window is drawn for it.
    fn told(m: &mut Mail, revision: u64, rows: &[Row]) -> bool {
        m.last_now += 10.0;
        m.changed(Changed { revision, accounts: vec!["work".into()], threads: vec![], directory: true, list: true, reader: false, whole_account: false });
        answered(m, revision, rows, None)
    }

    #[test]
    fn the_same_rows_are_drawn_again_in_a_new_zone_or_hour_setting() {
        let mut m = showing(MailScope::Inboxes, two());
        assert!(!told(&mut m, 2, &two()));
        // What the window does when the clock says one of them changed (`Ticker::tick`).
        m.refresh_all();
        assert!(answered(&mut m, 2, &two(), None), "their times read differently now");
        assert!(!told(&mut m, 3, &two()), "once");
    }

    #[test]
    fn a_change_made_anywhere_else_is_drawn() {
        let mut m = showing(MailScope::Inboxes, two());
        assert!(!told(&mut m, 2, &two()), "nothing changed");
        // New mail, and a reminder come due: a conversation at the top.
        let mut more = two();
        more.insert(0, Row::Thread(make_summary("new", "Hi", NOW_MS, None, false, None, vec![])));
        assert!(told(&mut m, 3, &more), "a conversation came");
        assert_eq!(m.list().items().len(), 3);
        assert!(!told(&mut m, 4, &more));
        // Marked read, and then done, from the menu bar or another window.
        if let Row::Thread(t) = &mut more[0] {
            t.facts.unread = false;
        }
        assert!(told(&mut m, 5, &more), "one was read");
        more.remove(0);
        assert!(told(&mut m, 6, &more), "one was done");
        assert_eq!(m.list().items().len(), 2);
        // Undone there: it comes back.
        more.insert(0, Row::Thread(make_summary("new", "Hi", NOW_MS, None, false, None, vec![])));
        assert!(told(&mut m, 7, &more), "that was undone");
        assert_eq!(m.list().items().len(), 3);
    }

    #[test]
    fn a_reminder_come_due_on_a_conversation_already_listed_is_drawn() {
        let mut m = showing(MailScope::Inboxes, two());
        // It moves up: the same conversations and counts in another order.
        let mut moved = two();
        moved.reverse();
        assert!(told(&mut m, 2, &moved));
        assert_eq!(m.list().items(), [Item::Thread(Key::new("work", "b")), Item::Thread(Key::new("work", "a"))]);
    }

    #[test]
    fn a_row_changed_in_place_is_drawn() {
        // Starred is read by what changed, not read again whole.
        let mut m = showing(MailScope::Starred, two());
        let Row::Thread(mut b) = two().remove(1) else { panic!("a conversation") };
        b.facts.unread = false;
        m.last_now += 10.0;
        m.changed(Changed { revision: 2, accounts: vec!["work".into()], threads: vec![b.key.clone()], directory: false, list: true, reader: false, whole_account: false });
        let change = RowChange { key: b.key.clone(), kind: RowChangeKind::Changed, date_ms: Some(b.facts.date), old_date_ms: Some(b.facts.date) };
        assert!(answered(&mut m, 2, &[], Some(ChangeFeed { rows: vec![b], revision: 2, changes: vec![change] })));
        assert!(m.patched() > 0, "changed where it is");
        assert!(matches!(&m.list().held()[1], Row::Thread(t) if !t.facts.unread));
    }

    #[test]
    fn undo_here_is_drawn_when_the_engine_has_it_back() {
        let mut m = showing(MailScope::Inboxes, two());
        let a = Item::Thread(Key::new("work", "a"));
        // Done here ahead of the engine's word, then undone and read again: the row is back.
        m.list.remove(&a);
        assert_eq!(m.list().items().len(), 1);
        assert!(told(&mut m, 2, &two()));
        assert_eq!(m.list().items().len(), 2);
        // Undo put the row back at once, so the engine's list is the one on screen, but the
        // cursor goes to it only now.
        assert!(!told(&mut m, 3, &two()));
        assert_ne!(m.cursor(), Some(a.clone()));
        m.landing = Some(super::super::Landing::On(a.clone()));
        assert!(told(&mut m, 4, &two()), "the cursor moved");
        assert_eq!(m.cursor(), Some(a));
    }

    #[test]
    fn a_count_that_moved_alone_is_drawn() {
        let mut m = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let mut read = |needs_you: usize, inbox: usize| {
            let count = |n| Count { total: 9, unread: n };
            let page = DirectoryPage {
                repairing: false, network: inbox_api::NetworkPath::Unknown, download_anyway: false, leaves_replies: true, disk_full: false, damaged: false, repaired: None, failed_sign_in: None, revision: 1,
                accounts: vec![], boxes: vec![], unified: vec![], inbox: count(inbox), provider_inbox: None, needs_you: vec![("@inboxes".into(), count(needs_you))], provider_starred: None, starred: Count::default(),
            };
            let before = m.sight();
            let fx = m.answer(Req::Directory, Ok(Answer::Directory(page)), 1.0);
            !fx.is_empty() || before != m.sight()
        };
        assert!(read(2, 3), "the first");
        assert!(!read(2, 3), "the same again");
        assert!(read(1, 3), "Needs you's alone");
        assert!(read(1, 2), "the inbox's alone");
    }

    #[test]
    fn another_theme_is_drawn() {
        let mut m = showing(MailScope::Inboxes, two());
        let before = m.sight();
        let _fx = m.step(Event::SetTheme(inbox_core::settings::ThemeId("my-theme".to_owned())), 20.0);
        assert!(before != m.sight());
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
        for why in ["Reports a problem with your account", "Needs a look"] {
            assert!(qualifies(&make_summary("own", "Notice", NOW_MS - HOUR_MS, None, false, Some(why), vec![]), &clock).is_some(), "{why}");
        }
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

        let delta = promote_rows(&mut rows, false, &clock, &Staying::default());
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
        let delta = promote_rows(&mut rows, false, &clock, &Staying::default());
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
        assert_eq!(promote_rows(&mut none_qualify, false, &clock, &Staying::default()), 0);
        assert!(matches!(&none_qualify[0], Row::Heading { label, .. } if label == "Today"));

        // Case B: All rows in Today qualify -> Today heading is pruned cleanly (no empty heading).
        let mut all_today = vec![
            Row::Heading { key: "h:today".into(), label: "Today".into(), count: 1 },
            Row::Thread(make_summary("u1", "Q3 Budget", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![])),
            Row::Heading { key: "h:yesterday".into(), label: "Yesterday".into(), count: 1 },
            Row::Thread(make_summary("c2", "Old note", NOW_MS - 30 * HOUR_MS, None, false, None, vec![])),
        ];
        let delta = promote_rows(&mut all_today, false, &clock, &Staying::default());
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

    /// Needs you with `rows` under Today, as it lands: afresh, or read again in place.
    fn landed(mail: &mut Mail, rows: Vec<Summary>, again: bool, now: f64) {
        let mut all = vec![Row::Heading { key: "d:today".into(), label: "Today".into(), count: rows.len() }];
        all.extend(rows.into_iter().map(Row::Thread));
        mail.looked(now);
        mail.last_now = now;
        mail.visible = 0..mail.list.total();
        mail.land(List::from_page(make_page(HOME_NEEDS_YOU, all, test_clock())), again, &mut Vec::new());
    }

    fn order(mail: &Mail) -> Vec<String> {
        mail.list.held.iter().map(|r| match r {
            Row::Thread(t) => t.key.id.clone(),
            Row::Heading { label, .. } => label.clone(),
            _ => "?".into(),
        }).collect()
    }

    /// Its due date came with its text, a moment after it was on screen.
    #[test]
    fn a_row_goes_up_only_once_the_window_has_been_left() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let plain = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, None, false, None, vec![]);
        let due = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![]);
        let read = |mail: &mut Mail, at: f64| landed(mail, vec![plain("a"), due("b")], true, at);
        let stays = ["Today", "a", "b"];
        landed(&mut mail, vec![plain("a"), plain("b")], false, 1.0);
        // The pointer comes to rest on a row, and lies there for an hour.
        let _ = mail.step(Event::Hover(Item::Thread(Key::new("work", "a")), [600.0, 200.0]), 20.0);
        for at in [21.0, 35.0, 60.0, 3600.0] {
            read(&mut mail, at);
            let _ = mail.step(Event::Tick, at + 0.5);
            let _ = mail.show_waiting(at + 1.0);
            assert_eq!(order(&mail), stays, "at {at}");
            assert_eq!(mail.reload_wake(), None, "nothing is waited for, at {at}");
        }
        // Another window is in front, and this one again before the list was read: it stays.
        mail.set_away(true);
        let _ = mail.show_waiting(4000.0);
        assert_eq!(mail.reload_due, Some(4000.0), "the list is read again");
        mail.set_away(false);
        read(&mut mail, 4000.2);
        assert_eq!(order(&mail), stays);
        let _ = mail.show_waiting(4001.0);
        assert_eq!(mail.reload_due, Some(4000.0), "not again");
        // Left for good.
        mail.set_away(true);
        let _ = mail.show_waiting(5000.0);
        read(&mut mail, 5000.2);
        assert_eq!(order(&mail), [HEADING_LABEL, "b", "Today", "a"]);
        assert!(!mail.rises, "nothing is left to go up");
    }

    /// Answered, a row stands where it stood until nobody is looking, and in the same order.
    #[test]
    fn an_answered_row_stays_up_there_until_the_window_has_been_left() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let due = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![]);
        let plain = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, None, false, None, vec![]);
        let answered = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, None, false, Some(inbox_api::REPLIED), vec![]);
        landed(&mut mail, vec![due("a"), due("b"), plain("c")], false, 1.0);
        assert_eq!(order(&mail), [HEADING_LABEL, "a", "b", "Today", "c"]);
        landed(&mut mail, vec![answered("a"), due("b"), plain("c")], true, 2.0);
        assert_eq!(order(&mail), [HEADING_LABEL, "a", "b", "Today", "c"]);
        // Again, and with one that has just come: that one goes in, the others stay.
        landed(&mut mail, vec![due("d"), answered("a"), due("b"), plain("c")], true, 3.0);
        assert_eq!(order(&mail).iter().filter(|k| ["a", "b"].contains(&k.as_str())).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(order(&mail)[4..], ["Today", "c"]);
        mail.set_away(true);
        landed(&mut mail, vec![answered("a"), due("b"), plain("c")], true, 4.0);
        assert_eq!(order(&mail), [HEADING_LABEL, "b", "Today", "a", "c"]);
        // Nor does its answer's own date take it up.
        let mut dated = due("a");
        dated.triage.as_mut().expect("triage").why = Some(inbox_api::REPLIED.to_owned());
        assert!(qualifies(&dated, &test_clock()).is_none());
    }

    /// Opened again, the list has every row where it belongs.
    #[test]
    fn a_list_opened_again_has_the_row_up_there() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let plain = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, None, false, None, vec![]);
        let due = make_summary("b", "Hello", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![]);
        landed(&mut mail, vec![plain("a"), plain("b")], false, 1.0);
        landed(&mut mail, vec![plain("a"), due], false, 2.0);
        assert_eq!(order(&mail), [HEADING_LABEL, "b", "Today", "a"]);
    }

    #[test]
    fn the_keys_press_the_button_of_the_row_they_are_on() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let button = |id: &str, kind, slot, label: &str| {
            let mut a = SuggestedAction::new(id, kind, slot, label);
            a.url = matches!(kind, ActionKind::PayInvoice).then(|| "https://stratus.example/pay".to_owned());
            a
        };
        let bill = make_summary("bill", "Invoice", NOW_MS - HOUR_MS, None, false, None, vec![button("pay", ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay $5")]);
        let invite = make_summary("invite", "Choir", NOW_MS - 2 * HOUR_MS, None, false, None, vec![button("no", ActionKind::RsvpDecline, ActionSlot::RowSecondary, "Decline"), button("yes", ActionKind::RsvpAccept, ActionSlot::RowPrimary, "Accept")]);
        landed(&mut mail, vec![bill, invite], false, 1.0);
        let key = inbox_core::Hotkey::shift(inbox_core::Key::Enter);
        let press = |mail: &Mail| mail.commands().into_iter().filter(|c| c.keys.contains(&key)).map(|c| c.label).collect::<Vec<_>>();
        assert!(press(&mail).is_empty(), "no row shows the keys are on it");
        let _ = mail.step(Event::Move(1), 2.0);
        let on = |mail: &Mail| match mail.cursor() { Some(Item::Thread(k)) => k.id, _ => String::new() };
        for _ in 0..2 {
            let want = if on(&mail) == "bill" { "Pay $5" } else { "Accept" };
            assert_eq!(press(&mail), [want], "on {}", on(&mail));
            // The window's own clock goes on meanwhile.
            let _ = mail.step(Event::Tick, 3.0);
            assert_eq!(press(&mail), [want], "on {}, a frame later", on(&mail));
            let _ = mail.step(Event::Move(if on(&mail) == "bill" { 1 } else { -1 }), 3.0);
        }
        // Anything done elsewhere takes the key away until the next move: it's about something else.
        let _ = mail.step(Event::ToggleShortcuts, 3.5);
        let _ = mail.step(Event::CloseOverlay, 3.6);
        assert!(press(&mail).is_empty(), "a sheet was open since");
        // Nor with Ask open, whatever the keys did last.
        let _ = mail.step(Event::Move(1), 3.7);
        mail.unified_chat.open = true;
        assert!(press(&mail).is_empty(), "Ask is open");
        mail.unified_chat.open = false;
        // The pointer came to rest on another row, and took the cursor there.
        let _ = mail.step(Event::Move(if on(&mail) == "bill" { 1 } else { -1 }), 3.8);
        let (here, other) = if on(&mail) == "bill" { ("bill", "invite") } else { ("invite", "bill") };
        for at in [200.0, 210.0] {
            let _ = mail.step(Event::Hover(Item::Thread(Key::new("work", other)), [600.0, at]), 3.85);
        }
        assert!(on(&mail) == here || press(&mail).is_empty(), "the pointer chose it");
        // The row before was marked done, and the list moved on by itself.
        let _ = mail.step(Event::Move(if on(&mail) == "bill" { 1 } else { -1 }), 3.9);
        mail.did(&Event::Archive);
        assert!(press(&mail).is_empty(), "nobody chose the next one");
        // The one no key presses is in the command menu.
        let _ = mail.step(Event::Move(-1), 3.95);
        while on(&mail) != "invite" {
            let _ = mail.step(Event::Move(1), 4.0);
        }
        assert!(mail.commands().iter().any(|c| c.label == "Decline" && c.keys.is_empty()));
        // Scrolled away from it: the row comes into view, and nothing is answered unseen.
        let accept = mail.commands().into_iter().find(|c| c.keys.contains(&key)).expect("its button").event;
        mail.set_visible(0..10);
        assert_eq!(mail.out_of_sight(&accept, 10.0), None);
        mail.set_visible(0..1);
        assert!(mail.out_of_sight(&accept, 10.0).is_some());
    }

    /// Once, over the inbox's tabs, when mail was sorted again, until it's read or a day old.
    #[test]
    fn mail_sorted_again_is_explained_until_it_is_read() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        landed(&mut mail, vec![make_summary("a", "Hello", NOW_MS - HOUR_MS, None, false, None, vec![])], false, 1.0);
        let moved = |at_ms: i64, done: bool| Some(inbox_api::TriageStatus { sorted_again: Some(inbox_api::SortedAgain { at_ms, came: 1, left: 2, came_keys: vec![Key::new("work", "a")], to_updates: 2, done }), ..Default::default() });
        let marked = |mail: &Mail| ["a", "b"].map(|id| mail.came_when_sorted(&Key::new("work", id)));
        assert_eq!(mail.sorted_again_line(), None);
        mail.ai.status = moved(NOW_MS - HOUR_MS, false);
        assert!(mail.sorted_again_line().is_some_and(|w| w.ends_with("at the next start.")), "what is left is said");
        mail.ai.status = moved(NOW_MS - HOUR_MS, true);
        assert!(mail.sorted_again_line().is_some());
        assert_eq!(marked(&mail), [true, false]);
        let fx = mail.step(Event::SortedAgainRead, 2.0);
        assert_eq!(marked(&mail), [false, false]);
        assert!(fx.contains(&crate::mail::Effect::SavePanes), "kept for the next start");
        assert_eq!(mail.sorted_again_line(), None);
        // The next change of the rules is news of its own, for a day.
        mail.ai.status = moved(NOW_MS - 2, true);
        assert!(mail.sorted_again_line().is_some());
        mail.ai.status = moved(NOW_MS - 25 * HOUR_MS, true);
        assert_eq!(mail.sorted_again_line(), None);
    }

    /// Mail sorted with no AI connected says who sorted it until read; never when an AI is
    /// connected (even with sorting off), unless "No AI" (`off`) is explicitly chosen. Also shows
    /// when a chosen AI is unreachable (`absent: true` or disconnected while `auto_triage: true`)
    /// or when the startup OpenCode probe failed (`probed: true`).
    #[test]
    fn mail_sorted_without_ai_says_so_until_it_is_read() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        landed(&mut mail, vec![make_summary("a", "Hello", NOW_MS - HOUR_MS, None, false, None, vec![])], false, 1.0);
        let oc = |on: bool, absent: bool| inbox_api::OpenCode {
            on,
            model: None,
            models: Vec::new(),
            address: None,
            absent,
            here: Default::default(),
            problem: None,
            resumes_at_ms: None,
            sorting_off: false,
            writes: on && !absent,
        };
        let with = |auto_triage: bool| Some(inbox_api::AiConfigView { auto_triage, ..Default::default() });
        assert_eq!(mail.sorted_here_line(), None, "the engine hasn't said yet");
        // Connected AI with auto_triage on: silent.
        mail.ai.config = Some(inbox_api::AiConfigView {
            provider: inbox_api::AiProviderId::Anthropic,
            key_source: inbox_api::KeySource::Keychain,
            auto_triage: true,
            ..Default::default()
        });
        assert_eq!(mail.sorted_here_line(), None);
        // Before OpenCode status arrives on startup, wait rather than flashing "without AI".
        mail.ai.config = with(false);
        assert_eq!(mail.sorted_here_line(), None, "wait for OpenCode startup status");
        // Startup probe errored (`probed = true`, status still None): don't suppress forever.
        mail.opencode_mut().probed = true;
        assert!(mail.sorted_here_line().is_some_and(|w| w.contains("without AI")));
        mail.clear_opencode();
        assert_eq!(mail.sorted_here_line(), None, "cleared on Moved waits for fresh probe");
        // OpenCode connected and reachable with sorting off: silent, does not mark read.
        mail.set_opencode(oc(true, false));
        assert_eq!(mail.sorted_here_line(), None);
        assert!(!mail.sorted_here_read());
        mail.ai.config = Some(inbox_api::AiConfigView { provider: inbox_api::AiProviderId::OpenCode, auto_triage: false, ..Default::default() });
        assert_eq!(mail.sorted_here_line(), None);
        // OpenCode connected (`on: true`) while not yet running at launch (`absent: true`): the
        // engine finds it on its own once it starts, so never claim "None of it is sent anywhere"
        // and keep writing buttons available (whether auto_triage is on or off).
        mail.ai.config = Some(inbox_api::AiConfigView { provider: inbox_api::AiProviderId::OpenCode, auto_triage: true, ..Default::default() });
        mail.set_opencode(oc(true, true));
        assert_eq!(mail.ai_in_use(), Some(inbox_api::AiProviderId::OpenCode));
        assert_eq!(mail.sorted_here_line(), None);
        assert!(mail.writes_with_ai());
        mail.ai.config = Some(inbox_api::AiConfigView { provider: inbox_api::AiProviderId::OpenCode, auto_triage: false, ..Default::default() });
        assert_eq!(mail.sorted_here_line(), None);
        assert!(mail.writes_with_ai());
        // Explicit "No AI" (`off: true`) wins even while OpenCode is running.
        mail.set_opencode(oc(true, false));
        mail.ai.config = Some(inbox_api::AiConfigView { off: true, auto_triage: false, ..Default::default() });
        assert!(mail.sorted_here_line().is_some_and(|w| w.contains("without AI")));
        assert!(!mail.writes_with_ai());
        // Another provider with a key and sorting off: silent.
        mail.ai.config = Some(inbox_api::AiConfigView {
            provider: inbox_api::AiProviderId::Anthropic,
            key_source: inbox_api::KeySource::Keychain,
            auto_triage: false,
            ..Default::default()
        });
        assert_eq!(mail.sorted_here_line(), None);
        // Disconnected later with no key (even if auto_triage stayed true): still shown once until "Got it".
        mail.ai.config = with(true);
        mail.set_opencode(oc(false, false));
        assert!(mail.sorted_here_line().is_some_and(|w| w.contains("without AI")));
        let fx = mail.step(Event::SortedHereRead, 2.0);
        assert!(fx.contains(&crate::mail::Effect::SavePanes), "kept for the next start");
        assert_eq!(mail.sorted_here_line(), None);
    }

    #[test]
    fn a_row_on_screen_never_leaves_the_pointer_for_do_now() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let plain = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, None, false, None, vec![]);
        let due = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, Some(TODAY_UTC_MIDNIGHT), true, None, vec![]);
        landed(&mut mail, vec![plain("a"), plain("b")], false, 1.0);
        // Its text came, and with it a deadline today: it stays where it is on screen.
        landed(&mut mail, vec![plain("a"), due("b")], true, 2.0);
        assert_eq!(order(&mail), ["Today", "a", "b"]);
        // One that wasn't on screen goes up at once, and what is up there stays up.
        landed(&mut mail, vec![plain("a"), due("b"), due("c")], true, 3.0);
        assert_eq!(order(&mail), [HEADING_LABEL, "c", "Today", "a", "b"]);
        landed(&mut mail, vec![plain("a"), due("b"), due("c")], true, 4.0);
        assert_eq!(order(&mail), [HEADING_LABEL, "c", "Today", "a", "b"]);
        // The list come back to puts it right.
        landed(&mut mail, vec![plain("a"), due("b"), due("c")], false, 5.0);
        assert_eq!(order(&mail), [HEADING_LABEL, "b", "c", "Today", "a"]);
    }

    #[test]
    fn nothing_moves_under_a_hand_about_to_press() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        // Each came after the one before it in the alphabet.
        let row = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS + id.bytes().chain([0]).take(2).fold(0, |n, b| n * 256 + i64::from(b)), None, false, None, vec![]);
        let item = Item::Thread(Key::new("work", "a"));
        // The engine's answer to a change, at `now`: these conversations under Today.
        let comes = |mail: &mut Mail, ids: &[&str], now: f64| {
            let mut all = vec![Row::Heading { key: "d:today".into(), label: "Today".into(), count: ids.len() }];
            all.extend(ids.iter().map(|id| Row::Thread(row(id))));
            mail.last_now = now;
            mail.bring(List::from_page(make_page(HOME_NEEDS_YOU, all, test_clock())), &mut Vec::new());
        };
        landed(&mut mail, vec![row("a")], false, 1.0);
        // The pointer on a row, then new mail: nothing moves, and it's said to be there.
        let _ = mail.step(Event::Hover(item.clone(), [600.0, 200.0]), 20.0);
        comes(&mut mail, &["b", "a"], 23.0);
        assert_eq!((order(&mail), mail.waiting_new()), (vec!["Today".to_owned(), "a".into()], 1));
        // It waits from the hand's last move, and while that goes on, from when it came.
        assert_eq!(mail.reload_wake(), Some(30.0));
        let _ = mail.step(Event::Hover(item.clone(), [600.0, 201.0]), 29.0);
        assert_eq!(mail.reload_wake(), Some(33.0));
        // More of it doesn't start the wait again.
        comes(&mut mail, &["c", "b", "a"], 31.0);
        assert_eq!((mail.reload_wake(), mail.waiting_new()), (Some(33.0), 2));
        let _ = mail.show_waiting(32.9);
        assert_eq!(mail.waiting_new(), 2);
        let _ = mail.show_waiting(33.0);
        assert_eq!((order(&mail), mail.waiting_new()), (["Today", "c", "b", "a"].map(str::to_owned).to_vec(), 0));
        // Off the list: at once.
        let _ = mail.step(Event::Hover(item.clone(), [600.0, 202.0]), 40.0);
        comes(&mut mail, &["d", "a"], 41.0);
        assert_eq!(mail.waiting_new(), 1);
        let _ = mail.step(Event::Unhover, 41.5);
        assert_eq!(order(&mail), ["Today", "d", "a"]);
        // By "1 new", by the keys, or for an Undo: at once too.
        for (n, by) in [Event::SeenTop, Event::Move(1)].into_iter().enumerate() {
            let at = 50.0 + 20.0 * n as f64;
            let _ = mail.step(Event::Hover(item.clone(), [600.0, 210.0 + n as f32]), at);
            let new = format!("n{n}");
            comes(&mut mail, &[&new, "a"], at + 1.0);
            assert_eq!(mail.waiting_new(), 1);
            let _ = mail.step(by, at + 2.0);
            let _ = mail.show_waiting(at + 2.1);
            assert_eq!(order(&mail), ["Today", &new, "a"]);
        }
        let _ = mail.step(Event::Hover(item.clone(), [600.0, 220.0]), 100.0);
        comes(&mut mail, &["u", "a"], 101.0);
        mail.reload_now();
        let _ = mail.show_waiting(101.1);
        assert_eq!(order(&mail), ["Today", "u", "a"]);
        // A pointer that has only been lying there is in nobody's way.
        comes(&mut mail, &["v", "u", "a"], 130.0);
        let _ = mail.step(Event::Hover(item, [600.0, 221.0]), 131.0);
        comes(&mut mail, &["w", "v", "u", "a"], 150.0);
        assert_eq!(order(&mail), ["Today", "w", "v", "u", "a"]);
    }

    /// The cursor on the first row, then a Shift-click on the third: hovering took the cursor along, and
    /// the three of them are selected all the same.
    #[test]
    fn a_shift_click_selects_from_where_the_person_was() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let row = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, None, false, None, vec![]);
        landed(&mut mail, vec![row("a"), row("b"), row("c"), row("d")], false, 1.0);
        let key = |id: &str| Key::new("work", id);
        let _ = mail.step(Event::Point(Item::Thread(key("a"))), 2.0);
        for (n, id) in ["b", "c"].into_iter().enumerate() {
            let _ = mail.step(Event::Hover(Item::Thread(key(id)), [600.0, 200.0 + n as f32]), 3.0 + n as f64);
        }
        let _ = mail.step(Event::PickTo(key("c")), 5.0);
        let picked = |mail: &Mail| ["a", "b", "c", "d"].into_iter().filter(|id| mail.is_picked(&key(id))).collect::<Vec<_>>();
        assert_eq!(picked(&mail), ["a", "b", "c"]);
        let _ = mail.step(Event::PickTo(key("d")), 6.0);
        assert_eq!(picked(&mail), ["a", "b", "c", "d"], "and it goes on from there");
    }

    /// Last night's mail under `Do now` says its day; under its own day's heading, the time is enough.
    #[test]
    fn a_row_under_do_now_says_which_day() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let night = TODAY_UTC_MIDNIGHT - HOUR_MS;
        let row = |id: &str, due| make_summary(id, "Hello", night, due, true, None, vec![]);
        landed(&mut mail, vec![row("due", Some(TODAY_UTC_MIDNIGHT)), row("plain", None)], false, 1.0);
        let key = |id: &str| Key::new("work", id);
        assert!(holds(mail.list(), &key("due")) && !holds(mail.list(), &key("plain")));
        let says = |id: &str| crate::parts::rows::column::headed_date(&mail, &key(id), night);
        assert_eq!((says("due"), says("plain")), (mail.clock().list_date(night), mail.clock().time(night)));
        assert_ne!(says("due"), says("plain"));
    }

    /// Four unread from new people, one of them with a warning: only the unusual sender is shown
    /// under Needs you — tab and sidebar counts ("Also new: …") are never repeated there.
    #[test]
    fn an_unusual_sender_is_counted_once_under_needs_you() {
        let people = inbox_core::views::HOME_NEW_PEOPLE;
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let row = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, None, false, None, vec![]);
        let mut page = make_page(HOME_NEEDS_YOU, vec![Row::Thread(row("a"))], test_clock());
        page.sections[1].count = Count { total: 5, unread: 5 };
        page.sections.push(Section { id: people, name: "New people", count: Count { total: 4, unread: 4 } });
        mail.land(List::from_page(page), false, &mut Vec::new());
        let new: Vec<Row> = ["p", "q", "r", "s"].into_iter().map(|id| Row::Thread(Summary { warning: (id == "q").then(|| "New address".to_owned()), ..row(id) })).collect();
        mail.split_cache.insert((mail.route.scope.clone(), people), make_page(people, new, test_clock()));
        assert_eq!(crate::parts::remainder::said(&mail), ["1 unusual sender"]);
        // Reachable by keyboard via ⌘K when unusual senders exist.
        let cmds = crate::mail::commands::build_for(&mail, crate::mail::commands::Typed::InMenu);
        assert!(cmds.iter().any(|c| c.event == Event::ShowUnusual && c.label == "Show 1 unusual sender"));

        // With no unusual senders, nothing is shown at all even when other tabs have unread mail.
        let plain: Vec<Row> = ["p", "q", "r", "s"].into_iter().map(|id| Row::Thread(row(id))).collect();
        mail.split_cache.insert((mail.route.scope.clone(), people), make_page(people, plain, test_clock()));
        assert!(crate::parts::remainder::said(&mail).is_empty());
        let cmds_none = crate::mail::commands::build_for(&mail, crate::mail::commands::Typed::InMenu);
        assert!(!cmds_none.iter().any(|c| c.event == Event::ShowUnusual));
    }

    /// The number on Needs you is all of it: reading a mail doesn't lower it, being done with it does.
    /// The sidebar's Inbox has the same one; the other tabs count what is unread.
    #[test]
    fn needs_you_counts_what_still_needs_the_person_read_or_not() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let row = |id: &str, unread: bool| {
            let mut s = make_summary(id, "Hello", NOW_MS - HOUR_MS, None, false, None, vec![]);
            s.facts.unread = unread;
            Row::Thread(s)
        };
        let mut page = make_page(HOME_NEEDS_YOU, vec![Row::Heading { key: "d:today".into(), label: "Today".into(), count: 3 }, row("a", true), row("b", true), row("c", false)], test_clock());
        page.sections[0].count = Count { total: 3, unread: 2 };
        mail.land(List::from_page(page), false, &mut Vec::new());
        let numbers = |mail: &Mail| (mail.tabs().iter().take(2).map(|t| (t.count, t.all)).collect::<Vec<_>>(), mail.inbox_number(&MailScope::Inboxes));
        assert_eq!(numbers(&mail), (vec![(3, true), (1, false)], (3, true)));
        let _ = mail.step(Event::Point(Item::Thread(Key::new("work", "a"))), 1.0);
        let _ = mail.step(Event::ToggleRead, 2.0);
        assert_eq!(mail.summary(&Key::new("work", "a")).map(|s| s.facts.unread), Some(false));
        assert_eq!(numbers(&mail).1, (3, true), "read, and it still needs an answer");
        let _ = mail.step(Event::Archive, 3.0);
        assert_eq!(numbers(&mail), (vec![(2, true), (1, false)], (2, true)));
    }

    /// A reply comes while the pointer rests on the list, so its row doesn't show it yet. Done, Delete
    /// and Done on the picked ones leave that conversation and show it; asked again, it goes.
    #[test]
    fn done_never_takes_a_reply_that_is_not_on_screen_yet() {
        let row = |id: &str, messages: usize, unread: bool| {
            let mut s = make_summary(id, "Lease", NOW_MS - HOUR_MS + messages as i64, None, false, None, vec![]);
            s.facts.messages = messages;
            s.facts.unread = unread;
            s
        };
        let item = |id: &str| Item::Thread(Key::new("work", id));
        for (n, event) in [Event::Archive, Event::Delete].into_iter().enumerate() {
            let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
            landed(&mut mail, vec![row("a", 1, false), row("b", 1, false)], false, 1.0);
            let _ = mail.step(Event::Point(item("a")), 19.0);
            let _ = mail.step(Event::Hover(item("a"), [600.0, 200.0]), 20.0);
            let rows = [Row::Heading { key: "d:today".into(), label: "Today".into(), count: 2 }, Row::Thread(row("a", 2, true)), Row::Thread(row("b", 1, false))];
            mail.last_now = 21.0;
            mail.bring(List::from_page(make_page(HOME_NEEDS_YOU, rows.to_vec(), test_clock())), &mut Vec::new());
            assert!(mail.waits.is_some(), "{n}");
            let _ = mail.step(event.clone(), 22.0);
            assert_eq!(order(&mail), ["Today", "a", "b"], "{n}: it stays");
            assert_eq!((mail.summary(&Key::new("work", "a")).map(|s| s.facts.messages), mail.cursor()), (Some(2), Some(item("a"))), "{n}: and shows the reply");
            assert!(matches!(mail.notice(), crate::mail::Notice::Shown { text, .. } if text == crate::words::CAME_MEANWHILE), "{:?}", mail.notice());
            // The second press of a quick double one is no answer to that.
            let _ = mail.step(event.clone(), 22.3);
            assert_eq!(order(&mail), ["Today", "a", "b"], "{n}");
            let _ = mail.step(event, 24.0);
            assert_eq!(order(&mail), ["Today", "b"], "{n}: now it's meant");
        }
    }

    /// Open, a conversation shows a reply as it comes, below what is being read: Done pressed in that
    /// moment was meant for the rest, and it stays open.
    #[test]
    fn done_on_an_open_conversation_waits_for_a_reply_that_has_just_come() {
        let row = |messages: usize, unread: bool| {
            let mut s = make_summary("a", "Lease", NOW_MS - HOUR_MS + messages as i64, None, false, None, vec![]);
            (s.facts.messages, s.facts.unread) = (messages, unread);
            s
        };
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        landed(&mut mail, vec![row(1, false)], false, 1.0);
        let _ = mail.step(Event::Activate(Item::Thread(Key::new("work", "a"))), 10.0);
        assert!(mail.open_key().is_some());
        landed(&mut mail, vec![row(2, true)], true, 20.0);
        let _ = mail.step(Event::Archive, 20.3);
        assert_eq!(order(&mail), ["Today", "a"]);
        assert!(mail.open_key().is_some(), "still open");
        let _ = mail.step(Event::Archive, 22.0);
        assert!(!order(&mail).contains(&"a".to_owned()), "now it's meant");
    }

    #[test]
    fn only_mail_that_has_just_arrived_is_new() {
        let row = |id: &str, ago: i64| make_summary(id, "Hello", NOW_MS - ago * 60_000, None, false, None, vec![]);
        let page = |rows: Vec<Summary>| {
            let all = std::iter::once(Row::Heading { key: "d:today".into(), label: "Today".into(), count: rows.len() }).chain(rows.into_iter().map(Row::Thread));
            List::from_page(make_page(HOME_NEEDS_YOU, all.collect(), test_clock()))
        };
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        landed(&mut mail, vec![row("top", 10), row("a", 60)], false, 1.0);
        // The newest is done: what comes in from another tab is still older than it.
        landed(&mut mail, vec![row("a", 60)], true, 2.0);
        for (at, rows, new) in [(20.0, vec![row("moved", 30), row("a", 60)], 0), (40.0, vec![row("came", 1), row("moved", 30), row("a", 60)], 1)] {
            let _ = mail.step(Event::Hover(Item::Thread(Key::new("work", "a")), [600.0, 200.0 + at as f32]), at);
            mail.last_now = at + 1.0;
            mail.bring(page(rows), &mut Vec::new());
            assert!(mail.waits.is_some());
            assert_eq!(mail.waiting_new(), new);
            let _ = mail.step(Event::Unhover, at + 2.0);
        }
    }

    #[test]
    fn a_press_is_for_the_row_the_pointer_was_on() {
        let mut mail = Mail::new(Settings::default(), test_clock(), &HashMap::new());
        let plain = |id: &str| make_summary(id, "Hello", NOW_MS - HOUR_MS, None, false, None, vec![]);
        let item = |id: &str| Item::Thread(Key::new("work", id));
        landed(&mut mail, vec![plain("a"), plain("b")], false, 1.0);
        let _ = mail.step(Event::Hover(item("a"), [600.0, 200.0]), 2.0);
        // Another comes in above, under the pointer that hasn't moved.
        landed(&mut mail, vec![plain("new"), plain("a"), plain("b")], true, 3.0);
        assert_eq!(mail.meant(&item("new"), 3.1), Some(item("a")), "nobody could have seen it yet");
        assert_eq!(mail.meant(&item("new"), 4.1), Some(item("new")), "by now they have");
        // The pointer moved to it: it is what they mean.
        let _ = mail.step(Event::Hover(item("new"), [600.0, 190.0]), 3.2);
        assert_eq!(mail.meant(&item("new"), 3.2), Some(item("new")));
        // The one pointed at is gone: the press is for nothing there now.
        let _ = mail.step(Event::Hover(item("a"), [600.0, 210.0]), 4.0);
        landed(&mut mail, vec![plain("new"), plain("b")], true, 5.0);
        assert_eq!(mail.meant(&item("b"), 5.1), None);
        // Marked done by the person, it left the next row under the pointer: pressed again, that.
        mail.own_leaving.insert(Key::new("work", "a"), 4.9);
        assert_eq!(mail.meant(&item("b"), 5.1), Some(item("b")));
    }
}
