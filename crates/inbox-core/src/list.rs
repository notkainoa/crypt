//! The list a view shows: a view spec and a route over the conversations, as rows, section
//! headers, stacks and tabs.

use std::borrow::Cow;

use crate::mailbox::{Directory, MailScope};
use crate::model::{Thread, ThreadId};
use crate::time::LocalClock;
use crate::views::{GroupBy, Presentation, PresetId, Scope, SectionKind, SectionSpec, View};

/// Something the list's cursor can rest on.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Thread(ThreadId),
    Stack(&'static str),
    /// The row that shows the rest of a section held back to keep the stacks in view.
    More(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ListItem {
    Header { key: String, label: String },
    /// A conversation, by its index in the inbox's conversations.
    Thread { index: usize },
    Stack { key: String, section: &'static SectionSpec, threads: Vec<usize>, unread: usize },
    /// The rest of a section, held back: how many conversations and how many of them unread.
    More { key: String, section: &'static str, hidden: usize, unread: usize },
    /// A conversation shown under its open bundle (Shelf); `last` closes the bundle.
    Member { index: usize, stack: &'static str, last: bool },
}

impl ListItem {
    /// The row's stable key: the conversation's id, "stack:<id>" or "h:<label>".
    pub fn key<'a>(&'a self, threads: &'a [Thread]) -> Cow<'a, str> {
        match self {
            ListItem::Header { key, .. } | ListItem::Stack { key, .. } | ListItem::More { key, .. } => Cow::Borrowed(key),
            ListItem::Thread { index } | ListItem::Member { index, .. } => {
                threads.get(*index).map_or(Cow::Borrowed(""), |t| Cow::Borrowed(t.id.as_str()))
            }
        }
    }

    pub fn item(&self, threads: &[Thread]) -> Option<Item> {
        match self {
            ListItem::Header { .. } => None,
            ListItem::Thread { index } | ListItem::Member { index, .. } => threads.get(*index).map(|t| Item::Thread(t.id.clone())),
            ListItem::Stack { section, .. } => Some(Item::Stack(section.id)),
            ListItem::More { section, .. } => Some(Item::More(section)),
        }
    }
}

/// Where the list is: the navigator's scope, an open stack, the All view, the active tab.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Route {
    pub scope: MailScope,
    #[serde(default, with = "inbox_domain::statics::opt")]
    pub stack: Option<inbox_domain::statics::Text>,
    pub all: bool,
    #[serde(default, with = "inbox_domain::statics::opt")]
    pub tab: Option<inbox_domain::statics::Text>,
    /// A stacked list shows its sections of rows in full, not just their newest.
    pub more: bool,
    /// Bundles open in place (Shelf).
    #[serde(with = "inbox_domain::statics::vec")]
    pub open: Vec<inbox_domain::statics::Text>,
}

impl Default for Route {
    fn default() -> Self {
        Route { scope: MailScope::Inboxes, stack: None, all: false, tab: None, more: false, open: Vec::new() }
    }
}

/// How many conversations Column's sections of rows show before a "more" row, so the stacks
/// below them stay in view.
pub const PREVIEW: usize = 8;

/// The preview a layout's stacked list holds its sections of rows to, if any.
fn preview(view: &View) -> Option<usize> {
    (view.spec.id == PresetId::Column).then_some(PREVIEW)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Tab {
    #[serde(with = "inbox_domain::statics")]
    pub id: inbox_domain::statics::Text,
    #[serde(with = "inbox_domain::statics")]
    pub name: inbox_domain::statics::Text,
    pub unread: usize,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct BuiltList {
    pub items: Vec<ListItem>,
    pub tabs: Vec<Tab>,
    pub active_tab: Option<&'static str>,
    pub title: String,
}

impl BuiltList {
    pub fn position(&self, threads: &[Thread], item: &Item) -> Option<usize> {
        self.items.iter().position(|i| i.item(threads).as_ref() == Some(item))
    }
}

/// The same calendar heading the virtual list uses for this timestamp.
pub fn date_heading(clock: &LocalClock, date: i64) -> String {
    bucket(clock, date)
}

fn bucket(clock: &LocalClock, date: i64) -> String {
    // Calendar days, so a day a clock change makes 23 or 25 hours long still ends at midnight.
    let now = clock.now_ms;
    if date >= clock.day_start(now, 1) {
        // Mail dated after today (a sender's clock ahead): its own month, not "Today".
        return clock.month_heading(date);
    }
    if date >= clock.day_start(now, 0) {
        return "Today".into();
    }
    if date >= clock.day_start(now, -1) {
        return "Yesterday".into();
    }
    // The week begins on the region's first day (Sunday in the United States, Monday in most of
    // Europe, Saturday in parts of the Middle East).
    if date >= clock.day_start(now, -clock.days_into_week(now)) {
        return "Earlier this week".into();
    }
    if date >= clock.start_of_month(clock.now_ms) {
        return "Earlier this month".into();
    }
    clock.month_heading(date)
}

fn with_dates(threads: &[Thread], members: &[usize], clock: &LocalClock) -> Vec<ListItem> {
    let mut out = Vec::with_capacity(members.len() + 8);
    let mut last = String::new();
    for &i in members {
        let label = bucket(clock, threads[i].last_ms);
        if label != last {
            out.push(ListItem::Header { key: format!("h:{label}"), label: label.clone() });
            last = label;
        }
        out.push(ListItem::Thread { index: i });
    }
    out
}

/// Each conversation goes to the first section whose query it matches.
fn partition(threads: &[Thread], members: &[usize], sections: &[SectionSpec], fresh: Option<&[bool]>) -> Vec<Vec<usize>> {
    let mut out = vec![Vec::new(); sections.len()];
    for &i in members {
        let is_fresh = fresh.and_then(|f| f.get(i).copied()).unwrap_or(threads[i].unread);
        if let Some(s) = sections.iter().position(|s| s.query.matches_fresh(&threads[i], is_fresh)) {
            out[s].push(i);
        }
    }
    out
}

pub fn build(dir: &Directory, threads: &[Thread], view: &View, route: &Route, clock: &LocalClock) -> BuiltList {
    build_fresh(dir, threads, view, route, clock, None)
}

/// [`build`], with which conversations count as fresh (by index); None counts the unread ones.
pub fn build_fresh(dir: &Directory, threads: &[Thread], view: &View, route: &Route, clock: &LocalClock, fresh: Option<&[bool]>) -> BuiltList {
    let spec = view.spec;
    let scope = match spec.scope {
        Scope::Inbox => MailScope::Inboxes,
        Scope::Navigator => route.scope.clone(),
    };
    let members: Vec<usize> = (0..threads.len()).filter(|&i| dir.in_scope(&threads[i], &scope)).collect();
    let thread_rows = |members: &[usize]| members.iter().map(|&index| ListItem::Thread { index }).collect::<Vec<_>>();

    // Splits sort an inbox; a navigator-scoped view of anything else (starred, an archive, a
    // label) is one plain list.
    let split = match (&spec.scope, &scope) {
        (Scope::Inbox, _) | (_, MailScope::Inboxes) => true,
        (_, MailScope::Starred) => false,
        (_, MailScope::Mailbox(id)) => dir.mailbox(id).is_some_and(|m| m.role == crate::model::MailboxRole::Inbox),
    };
    let presentation = if spec.presentation == Presentation::Tabs && !split { Presentation::Single } else { spec.presentation };
    match presentation {
        Presentation::Tabs => {
            let groups = partition(threads, &members, spec.sections, fresh);
            let tabs = spec
                .sections
                .iter()
                .zip(&groups)
                .map(|(s, g)| Tab { id: s.id, name: s.name, unread: g.iter().filter(|&&i| threads[i].unread).count() })
                .collect();
            let active = route.tab.and_then(|t| spec.sections.iter().position(|s| s.id == t || crate::views::split_section_id(&t) == Some(s.id))).unwrap_or(0);
            BuiltList {
                items: groups.get(active).map(|g| thread_rows(g)).unwrap_or_default(),
                tabs,
                active_tab: spec.sections.get(active).map(|s| s.id),
                title: if spec.scope == Scope::Navigator { dir.scope_title(&scope) } else { "Inbox".into() },
            }
        }
        Presentation::Stacked => {
            let groups = partition(threads, &members, spec.sections, fresh);
            if let Some(stack) = route.stack
                && let Some(s) = spec.sections.iter().position(|s| s.id == stack)
            {
                return BuiltList { items: with_dates(threads, &groups[s], clock), title: spec.sections[s].name.into(), ..BuiltList::default() };
            }
            if route.all {
                return BuiltList { items: with_dates(threads, &members, clock), title: "All".into(), ..BuiltList::default() };
            }
            // Starred is a short list of its own, by date rather than by kind.
            if scope == MailScope::Starred {
                return BuiltList { items: with_dates(threads, &members, clock), title: dir.scope_title(&scope), ..BuiltList::default() };
            }
            let mut items = Vec::new();
            let mut heading = "";
            for (section, group) in spec.sections.iter().zip(groups) {
                if group.is_empty() {
                    continue;
                }
                let label = section.heading.unwrap_or(section.name);
                if label != heading {
                    items.push(ListItem::Header { key: format!("h:{label}"), label: label.into() });
                    heading = label;
                }
                match section.kind {
                    SectionKind::Stack => {
                        let unread = group.iter().filter(|&&i| threads[i].unread).count();
                        items.push(ListItem::Stack { key: format!("stack:{}", section.id), section, threads: group, unread });
                    }
                    SectionKind::Rows if !route.more && preview(view).is_some_and(|n| group.len() > n + 1) => {
                        let n = preview(view).unwrap_or(group.len());
                        items.extend(thread_rows(&group[..n]));
                        let rest = &group[n..];
                        let unread = rest.iter().filter(|&&i| threads[i].unread).count();
                        items.push(ListItem::More { key: format!("more:{}", section.id), section: section.id, hidden: rest.len(), unread });
                    }
                    SectionKind::Rows => items.extend(thread_rows(&group)),
                }
            }
            let title = if scope == MailScope::Inboxes { "Inbox".into() } else { dir.scope_title(&scope) };
            BuiltList { items, title, ..BuiltList::default() }
        }
        Presentation::Shelf => {
            let groups = partition(threads, &members, spec.sections, fresh);
            let mut people = Vec::new();
            let mut stacks = Vec::new();
            for (section, group) in spec.sections.iter().zip(groups) {
                match section.kind {
                    SectionKind::Rows => people.extend(group),
                    SectionKind::Stack if !group.is_empty() => stacks.push((section, group)),
                    SectionKind::Stack => {}
                }
            }
            let newest = |i: usize| threads[i].last_ms;
            people.sort_by_key(|&i| std::cmp::Reverse(newest(i)));
            stacks.sort_by_key(|(_, g)| std::cmp::Reverse(newest(g[0])));
            let (mut p, mut s) = (0, 0);
            let mut items = Vec::with_capacity(people.len() + stacks.len() + 8);
            // Day by day, newest first: the day's people, then the bundles whose newest mail
            // came that day, each open one followed by its conversations.
            loop {
                let next = match (people.get(p), stacks.get(s)) {
                    (None, None) => break,
                    (Some(&i), None) => newest(i),
                    (None, Some((_, g))) => newest(g[0]),
                    (Some(&i), Some((_, g))) => newest(i).max(newest(g[0])),
                };
                let label = bucket(clock, next);
                items.push(ListItem::Header { key: format!("h:{label}"), label: label.clone() });
                while let Some(&i) = people.get(p)
                    && bucket(clock, newest(i)) == label
                {
                    items.push(ListItem::Thread { index: i });
                    p += 1;
                }
                while let Some((section, group)) = stacks.get(s)
                    && bucket(clock, newest(group[0])) == label
                {
                    let unread = group.iter().filter(|&&i| threads[i].unread).count();
                    items.push(ListItem::Stack { key: format!("stack:{}", section.id), section, threads: group.clone(), unread });
                    if route.open.contains(&section.id) {
                        let n = group.len();
                        items.extend(group.iter().enumerate().map(|(at, &index)| ListItem::Member { index, stack: section.id, last: at + 1 == n }));
                    }
                    s += 1;
                }
            }
            BuiltList { items, title: dir.scope_title(&scope), ..BuiltList::default() }
        }
        Presentation::Single => {
            let items = match spec.group_by {
                GroupBy::Date => with_dates(threads, &members, clock),
                GroupBy::None => thread_rows(&members),
            };
            BuiltList { items, title: dir.scope_title(&scope), ..BuiltList::default() }
        }
    }
}
