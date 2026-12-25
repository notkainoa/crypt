//! The tabs across the top: the inbox's splits, then the labels the person pinned. The splits'
//! counts are shown only while they're on screen (from the list the engine just gave); from a
//! pinned label they're names to go back by.

use super::*;

/// A tab in the band.
#[derive(Clone, Debug, PartialEq)]
pub struct Tabbed {
    pub key: String,
    pub name: String,
    pub active: bool,
    /// The number beside its name: what is unread in it, or with `all` (Needs you) everything there.
    pub count: usize,
    pub all: bool,
    pub event: Event,
}

impl Mail {
    /// The tabs the band shows: the last place's while its list is still on screen (Mail::held).
    /// Keys and menus step through live_tabs, the place's own.
    pub fn tabs(&self) -> Vec<Tabbed> {
        match self.held_band() {
            Some((_, tabs, _)) => tabs.clone(),
            None => self.live_tabs(),
        }
    }

    /// The tabs in sight, or none where the place isn't an inbox or a pinned label.
    pub fn live_tabs(&self) -> Vec<Tabbed> {
        let pins = self.pins();
        let here = match &self.route.scope {
            MailScope::Mailbox(id) => Some(id.as_str()),
            _ => None,
        };
        let on_pin = pins.iter().any(|b| Some(b.id.as_str()) == here);
        let sorting = self.settings().ai_home_sorting;
        let mut out: Vec<Tabbed> = if self.splits_here() {
            if !self.ready() && self.list.sections.is_empty() {
                return Vec::new();
            }
            if !sorting {
                // AI Home sorting off: collapse cleanly to a single Inbox tab (preserving custom splits & pins).
                vec![Tabbed {
                    key: format!("split-{}", inbox_core::views::HOME_NEEDS_YOU),
                    name: "Inbox".to_owned(),
                    active: true,
                    count: self.dir.shown_unread(&self.route.scope),
                    all: false,
                    event: Event::SetTab(inbox_core::views::HOME_NEEDS_YOU),
                }]
            } else {
                // Always keep all 4 canonical Home tabs visible (Needs you · Updates · New people ·
                // Waiting on), even at 0 count, so the strip stays still as mail is triaged.
                let marked = self.marked_tab().or_else(|| PresetId::Splits.spec().sections.first().map(|s| s.id));
                PresetId::Splits
                    .spec()
                    .sections
                    .iter()
                    .map(|sec| {
                        // Read or not, it still needs the person until it's answered or done.
                        let all = sec.id == inbox_core::views::HOME_NEEDS_YOU;
                        let count = self.home_section_count(sec.id);
                        Tabbed {
                            key: format!("split-{}", sec.id),
                            name: sec.name.to_owned(),
                            active: Some(sec.id) == marked,
                            count: if all { count.total } else { count.unread },
                            all,
                            event: Event::SetTab(sec.id),
                        }
                    })
                    .collect()
            }
        } else if on_pin {
            if !sorting {
                vec![Tabbed {
                    key: format!("split-{}", inbox_core::views::HOME_NEEDS_YOU),
                    name: "Inbox".to_owned(),
                    active: false,
                    count: 0,
                    all: false,
                    event: Event::SetTab(inbox_core::views::HOME_NEEDS_YOU),
                }]
            } else {
                PresetId::Splits
                    .spec()
                    .sections
                    .iter()
                    .map(|sec| Tabbed {
                        key: format!("split-{}", sec.id),
                        name: sec.name.to_owned(),
                        active: false,
                        count: 0,
                        all: false,
                        event: Event::SetTab(sec.id),
                    })
                    .collect()
            }
        } else {
            return Vec::new();
        };
        // Ephemeral `Sign-ins` Home tab: only appears when ≥ 1 active fresh sign-in code or magic
        // login link is in Inbox, disappearing automatically once copied/archived or expired.
        let active_signins = self.signins_here();
        if active_signins > 0 {
            let active = self.splits_here() && self.marked_tab() == Some(super::signin::HOME_SIGNINS);
            out.push(Tabbed {
                key: format!("split-{}", super::signin::HOME_SIGNINS),
                name: "Sign-ins".to_owned(),
                active,
                count: active_signins,
                all: false,
                event: Event::SetTab(super::signin::HOME_SIGNINS),
            });
        }
        self.own_tabs(&mut out, self.splits_here());
        for b in pins {
            let scope = MailScope::Mailbox(m::MailboxId::new(b.id.clone()));
            let name = if b.leaf.trim().is_empty() { b.name.clone() } else { b.leaf.clone() };
            out.push(Tabbed { key: format!("pin-{}", b.id), name, active: Some(b.id.as_str()) == here, count: self.dir.shown_unread(&scope), all: false, event: Event::SetScope(scope) });
        }
        out
    }

    /// Live `(total, unread)` count for a Home section slug (`needs_you`, `updates`, `new_people`,
    /// `waiting_on`), adjusted for optimistically removed rows when it is the active tab and for
    /// active fresh sign-ins routed out of `Updates` into the ephemeral `Sign-ins` tab.
    fn home_section_count(&self, id: &str) -> inbox_api::Count {
        if let Some(s) = self.list.sections.iter().find(|s| s.id == id) {
            let mut count = if Some(s.id) == self.list.active_tab { self.list.less(&s.count) } else { s.count.clone() };
            if id == inbox_core::views::HOME_UPDATES {
                let (sign_total, sign_unread) = self.updates_signin_counts();
                count.total = count.total.saturating_sub(sign_total);
                count.unread = count.unread.saturating_sub(sign_unread);
            }
            return count;
        }
        inbox_api::Count::default()
    }

    /// Total items in a Home section (`0` when empty or not yet loaded).
    pub fn home_section_total(&self, id: &str) -> usize {
        self.home_section_count(id).total
    }

    /// The rows on screen changed for a look at them (scenes.rs), each by its place among them,
    /// and again whenever the list is read again: never the mail itself.
    pub fn sample_rows(&mut self, change: fn(usize, &mut inbox_api::Summary)) {
        self.sample = Some(change);
        sample(&mut self.list, change);
        self.revs.list += 1;
    }

    /// Whether a conversation is in Needs you, as its row (or the reader's page) has it.
    pub fn in_needs_you(&self, key: &Key) -> bool {
        let needs = |r: &inbox_api::ThreadTriageRow| r.section == Some(inbox_api::HomeSection::NeedsYou) && r.state.places();
        match self.summary(key).and_then(|s| s.triage.as_ref()) {
            Some(r) => needs(r),
            None => self.reader().page.as_ref().filter(|p| p.key == *key).and_then(|p| p.triage.as_ref()).is_some_and(|t| needs(&t.row)),
        }
    }

    /// Unread mail with a scam warning in the inbox's other tabs: how many, and the tab the first
    /// is in. From the pages kept ready for those tabs, so of each tab's newest.
    pub fn unusual_senders(&self) -> Option<(usize, &'static str, Key)> {
        let found: Vec<_> = inbox_core::views::HOME_SECTIONS.into_iter().flat_map(|tab| self.unusual_in(tab).into_iter().map(move |key| (tab, key))).collect();
        let count = found.len();
        found.into_iter().next().map(|(tab, key)| (count, tab, key))
    }

    /// Those of one tab (none of Needs you's: they are never there).
    pub fn unusual_in(&self, tab: &str) -> Vec<Key> {
        if tab == inbox_core::views::HOME_NEEDS_YOU {
            return Vec::new();
        }
        let page = self.split_cache.iter().find(|((scope, id), _)| *scope == self.route.scope && *id == tab).map(|(_, page)| page);
        let rows = page.into_iter().flat_map(|p| &p.rows);
        rows.filter_map(|r| match r {
            inbox_api::Row::Thread(t) | inbox_api::Row::Member { row: t, .. } if t.warning.is_some() && t.facts.unread => Some(t.key.clone()),
            _ => None,
        })
        .collect()
    }

    /// Unread items in a Home section.
    pub fn home_section_unread(&self, id: &str) -> usize {
        self.home_section_count(id).unread
    }

    /// The number on a sidebar **Inbox** row (`inbox`: its scope): Needs you's, all of it, the same
    /// wherever the person is, and true with it. From its own list while that is on screen (which
    /// has the changes just made), else from the directory; the unread mail, and false, only when
    /// Home isn't sorted.
    pub fn inbox_number(&self, inbox: &MailScope) -> (usize, bool) {
        if self.settings().ai_home_sorting {
            if self.band_scope() == inbox
                && let Some(s) = self.list.sections.iter().find(|s| s.id == inbox_core::views::HOME_NEEDS_YOU)
            {
                return (if Some(s.id) == self.list.active_tab { self.list.less(&s.count).total } else { s.count.total }, true);
            }
            if let Some(n) = self.dir.needs_you(inbox) {
                return (n, true);
            }
        }
        (self.dir.shown_unread(inbox), false)
    }

    /// Number of conversations currently snoozed / waiting in Later.
    pub fn snoozed_count(&self) -> usize {
        self.snoozes.len()
    }

    /// Scope of the Reminders / Later mailbox for the active account (or the first account that has
    /// one in All accounts).
    pub fn reminders_scope(&self) -> Option<MailScope> {
        let current = self.sidebar_account().filter(|_| self.dir.accounts.len() > 1);
        self.dir
            .boxes
            .iter()
            .find(|b| b.name == REMINDERS && current.is_none_or(|acct| b.account == acct))
            .map(|b| MailScope::Mailbox(m::MailboxId::new(b.id.clone())))
    }

    /// Active sidebar bucket when viewing `@bucket:records`, `@bucket:newsletters`, or
    /// `@bucket:everything_else`.
    pub fn active_bucket(&self) -> Option<inbox_api::SidebarBucket> {
        dir::bucket_of(&self.route.scope)
    }

    /// The split the band marks: always matches the split whose rows are on screen so a new
    /// pill never sits over the old split's rows. Warm splits swap synchronously on Frame 0;
    /// a cold split holds the pill until its first page lands.
    fn marked_tab(&self) -> Option<&'static str> {
        self.list.active_tab
    }

    /// What the list on screen is, as a tab's key where it's one ("split-feed", "own-…",
    /// "pin-…"), else the place: the list's page in the window is kept by it (shell/turn.rs). A
    /// split of the person's own is its page once its results have answered (they take the
    /// list's place), as an inbox split's is once its list has landed.
    pub fn page(&self) -> String {
        match (self.split_shown(), &self.finder) {
            (Some(s), Some(f)) if !f.answered.is_empty() && f.answered == super::find::engine_text(&f.query) => format!("own-{}", s.id),
            _ => self.page.clone(),
        }
    }

    /// The page the route's list is: read as the list lands, so it's the list's and not a route
    /// still on its way.
    fn page_here(&self) -> String {
        match &self.route.scope {
            _ if self.splits_here() => format!("split-{}", self.list.active_tab.unwrap_or("inbox")),
            MailScope::Mailbox(id) if self.is_pinned(id.as_str()) => format!("pin-{}", id.as_str()),
            _ => format!("place-{}-{}", self.scope_id(), self.route.stack.unwrap_or("")),
        }
    }

    /// A list landed: the page it is.
    pub(super) fn turn_page(&mut self) {
        self.page = self.page_here();
        // Drafts' or Scheduled's rows, held over the place left for this one, go with it.
        self.leaving_drafts = false;
        self.leaving_scheduled = false;
    }

    /// The pinned labels that belong to the inbox in view (every account's in All inboxes), in
    /// the order they were pinned.
    fn pins(&self) -> Vec<&inbox_api::BoxInfo> {
        let home = if self.splits_here() { &self.route.scope } else { &self.home };
        let account = self.dir.account_of(home).map(|a| a.info.id.as_str());
        self.labels.pinned.iter().filter_map(|id| self.dir.boxes.iter().find(|b| b.id == *id)).filter(|b| account.is_none_or(|a| a == b.account)).collect()
    }

    /// A label or folder of the person's own that can be pinned.
    pub fn can_pin(&self, id: &str) -> bool {
        self.dir.boxes.iter().any(|b| b.id == id && dir::Role::of(&b.role) == dir::Role::Other)
    }
    pub fn is_pinned(&self, id: &str) -> bool {
        self.labels.pinned.iter().any(|p| p == id)
    }
    pub(super) fn toggle_pin(&mut self, id: String, fx: &mut Effects) {
        if self.is_pinned(&id) {
            self.labels.pinned.retain(|p| *p != id);
        } else if self.can_pin(&id) {
            self.labels.pinned.push(id.clone());
        }
        // The label on screen: its page is the pinned tab's now (or the place's again), the same
        // page in the window (shell/turn.rs `same_page`), so nothing moves or scrolls.
        if matches!(&self.route.scope, MailScope::Mailbox(here) if here.as_str() == id) && !self.arriving() {
            self.turn_page();
        }
        self.revs.list += 1;
        fx.push(Effect::SavePanes);
    }

    /// A conversation opened from the inbox's Feed is on screen: it's set to be read (the Feed's
    /// reading layout), with no reply box at its end (R still replies).
    pub fn on_feed(&self) -> bool {
        self.splits_here() && self.list.active_tab == Some("feed") && self.open_key().is_some() && self.split_shown().is_none()
    }

    /// Visible category tabs for Receipts & Records (`All` plus non-empty categories in canonical
    /// order), derived from the records currently held by `self.list`.
    pub fn visible_receipts_filters(&self) -> Vec<receipts_view::ReceiptFilter> {
        let summaries = receipts_view::summaries_from_mail(self);
        let view = receipts_view::ReceiptsView::build(&summaries, &self.receipts, self.clock());
        view.category_counts.visible_filters()
    }

    /// Effective active category filter for Receipts & Records, falling back to `All` whenever
    /// the stored filter currently has zero matching records.
    pub fn effective_receipts_filter(&self) -> receipts_view::ReceiptFilter {
        let summaries = receipts_view::summaries_from_mail(self);
        let view = receipts_view::ReceiptsView::build(&summaries, &self.receipts, self.clock());
        view.effective_filter
    }

    /// Resets `self.receipts.filter` back to `All` when the currently selected category has zero
    /// matching records in the active Receipts & Records list/period.
    pub fn reconcile_receipts_filter(&mut self) {
        if self.receipts.filter == receipts_view::ReceiptFilter::All {
            return;
        }
        let summaries = receipts_view::summaries_from_mail(self);
        let view = receipts_view::ReceiptsView::build(&summaries, &self.receipts, self.clock());
        self.receipts_show(|r| r.reconcile_filter(view.category_counts));
    }

    /// Tab and Shift-Tab: the tab before or after, round the ends.
    pub(super) fn step_tab(&mut self, delta: i32, now: f64, fx: &mut Effects) {
        if receipts_view::is_records_scope(self.band_scope()) && self.finder().is_none() {
            let filters = self.visible_receipts_filters();
            if filters.len() < 2 {
                self.receipts_show(|r| r.set_filter(receipts_view::ReceiptFilter::All));
                return;
            }
            let current = self.effective_receipts_filter();
            let at = filters.iter().position(|&f| f == current).unwrap_or(0) as i32;
            let next = filters[(at + delta).rem_euclid(filters.len() as i32) as usize];
            self.receipts_show(|r| r.set_filter(next));
            return;
        }
        let tabs = self.live_tabs();
        if tabs.len() < 2 {
            return;
        }
        // If a cold split load is still in flight, advance from the requested tab so rapid Tab
        // presses still step cleanly without letting the visible pill detach from the rows.
        let pending_key = (self.tab_due || matches!(self.load, Some(Load { kind: LoadKind::Replace, .. })))
            .then(|| self.splits_here().then_some(self.route.tab).flatten())
            .flatten()
            .map(|id| format!("split-{id}"));
        let at = pending_key
            .as_deref()
            .and_then(|k| tabs.iter().position(|t| t.key == k))
            .or_else(|| tabs.iter().position(|t| t.active))
            .unwrap_or(0) as i32;
        // Round the end it goes on to the first (or last) tab; the pill slides there as to any.
        let next = &tabs[(at + delta).rem_euclid(tabs.len() as i32) as usize];
        let event = next.event.clone();
        // A pinned label's tab has no event of its own to show it: the row scrolls to it here
        // (the engine's splits and the person's show themselves as they change).
        if let Event::SetScope(_) = event {
            fx.push(Effect::RevealTab(next.key.clone()));
        }
        fx.extend(self.step_inner(event, now));
    }
}

/// `sample_rows`, over one list.
pub(super) fn sample(list: &mut List, change: fn(usize, &mut Summary)) {
    let threads = list.held.iter_mut().filter_map(|r| if let Row::Thread(t) | Row::Member { row: t, .. } = r { Some(t) } else { None });
    for (n, t) in threads.enumerate() {
        change(n, t);
    }
    list.version += 1;
}
