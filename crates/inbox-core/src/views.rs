//! A view spec is plain data: what the list holds, how it is sectioned, what a row shows and
//! where the panes sit. The layouts (Column, Runway, Editorial, Shelf) are instances of it, and
//! the person's changes are kept as a small diff on top (`Settings`). The older Triage, List and
//! Classic specs stay defined for settings saved by earlier builds, but no interface offers them.

use serde::{Deserialize, Serialize};

use crate::model::{Category, Thread};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresetId {
    /// One centred column: people first, then stacks. Saved as "calm" by earlier builds.
    #[default]
    #[serde(alias = "calm")]
    Column,
    Triage,
    List,
    Classic,
    /// One list of splits over whatever mailbox the switcher picked; the reader takes its place.
    Runway,
    /// New mail, stacks and mail already seen, set like a publication, across any mailbox.
    Editorial,
    /// A slim sidebar beside a list of people by day, each day's bundles after them.
    Shelf,
    /// The default layout's inbox: Aplos Home's four tabs (Needs you, Updates, New people,
    /// Waiting on), each newest first by day. Not a layout of its own (nothing offers it); the app
    /// asks for it where the inbox shows its splits.
    Splits,
}

impl PresetId {
    pub const ALL: [PresetId; 7] =
        [PresetId::Column, PresetId::Runway, PresetId::Editorial, PresetId::Shelf, PresetId::Triage, PresetId::List, PresetId::Classic];

    /// The layouts a person can choose, in the order settings and the command menu offer them.
    pub const LAYOUTS: [PresetId; 4] = [PresetId::Column, PresetId::Runway, PresetId::Editorial, PresetId::Shelf];

    pub fn spec(self) -> &'static ViewSpec {
        match self {
            PresetId::Column => &COLUMN,
            PresetId::Triage => &TRIAGE,
            PresetId::List => &LIST,
            PresetId::Classic => &CLASSIC,
            PresetId::Runway => &RUNWAY,
            PresetId::Editorial => &EDITORIAL,
            PresetId::Shelf => &SHELF,
            PresetId::Splits => &SPLITS,
        }
    }

    /// Whether a list can be asked for in this preset: the layouts, and the inbox's splits.
    pub fn is_layout(self) -> bool {
        PresetId::LAYOUTS.contains(&self) || self == PresetId::Splits
    }

    pub fn name(self) -> &'static str {
        self.spec().name
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    Compact,
    Default,
    Roomy,
}

impl Density {
    pub const ALL: [Density; 3] = [Density::Compact, Density::Default, Density::Roomy];

    pub fn name(self) -> &'static str {
        match self {
            Density::Compact => "Compact",
            Density::Default => "Default",
            Density::Roomy => "Roomy",
        }
    }
}

/// How many lines a row shows: one (sender, subject and snippet on a line), two (sender and
/// date, then subject) or three (and the snippet).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowTemplate {
    OneLine,
    TwoLines,
    ThreeLines,
}

/// Where the reader sits. `Replace` shows it in place of the list ("Off" in settings).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReaderPosition {
    Right,
    Bottom,
    Replace,
}

impl ReaderPosition {
    pub fn name(self) -> &'static str {
        match self {
            ReaderPosition::Right => "Right",
            ReaderPosition::Bottom => "Bottom",
            ReaderPosition::Replace => "Off",
        }
    }

    /// The reader shares the window with the list.
    pub fn beside(self) -> bool {
        self != ReaderPosition::Replace
    }
}

/// Aplos Home: the four inbox tabs, as slugs (stable: stored in `scope_slot.kind` for `HOME_SCOPE`
/// rows, in saved routes and on the wire; never renamed).
pub const HOME_NEEDS_YOU: &str = "needs_you";
pub const HOME_UPDATES: &str = "updates";
pub const HOME_NEW_PEOPLE: &str = "new_people";
pub const HOME_WAITING_ON: &str = "waiting_on";
/// The Home sections in tab order.
pub const HOME_SECTIONS: [&str; 4] = [HOME_NEEDS_YOU, HOME_UPDATES, HOME_NEW_PEOPLE, HOME_WAITING_ON];
/// The projection scope that lists every inbox's Home conversations, each row's kind its Home
/// section (the store materializes it beside `@inboxes`; the Splits preset reads it).
pub const HOME_SCOPE: &str = "@home";
/// Sidebar bucket scopes. Receipts & Records gathers from `@live` (a filing cabinet: archived
/// receipts stay); Newsletters and Everything Else gather from the inboxes. Their rows keep the
/// conversation's filing bundle as kind.
pub const BUCKET_RECORDS: &str = "@bucket:records";
pub const BUCKET_NEWSLETTERS: &str = "@bucket:newsletters";
pub const BUCKET_EVERYTHING_ELSE: &str = "@bucket:everything_else";
/// Every sidebar bucket scope, in sidebar order.
pub const BUCKET_SCOPES: [&str; 3] = [BUCKET_RECORDS, BUCKET_NEWSLETTERS, BUCKET_EVERYTHING_ELSE];

/// Whether a projection kind is a Home section slug (a `HOME_SCOPE` row's).
pub fn is_home_kind(kind: &str) -> bool {
    HOME_SECTIONS.contains(&kind)
}

/// Whether a scope id is one of the sidebar bucket scopes.
pub fn is_bucket_scope(scope: &str) -> bool {
    BUCKET_SCOPES.contains(&scope)
}

/// Whether a projection scope is listed with the inbox's 30-day window: the Home scope and the
/// buckets gathered from the inboxes (Records gathers from `@live`, so it keeps every date).
pub fn windowed_scope(scope: &str) -> bool {
    scope == HOME_SCOPE || scope == BUCKET_NEWSLETTERS || scope == BUCKET_EVERYTHING_ELSE
}

/// The inbox split a tab id names: a Home section slug as it is, or a legacy id kept by earlier
/// builds and saved preferences (`important`, `do_now`, `follow_up`, `feed`, `other`, and the
/// camelCase forms Aplos used). None for an id that is no split (a saved split's own id).
pub fn split_section_id(id: &str) -> Option<&'static str> {
    Some(match id {
        "needs_you" | "needsYou" | "important" | "do_now" | "doNow" => HOME_NEEDS_YOU,
        "updates" | "feed" | "other" => HOME_UPDATES,
        "new_people" | "newPeople" => HOME_NEW_PEOPLE,
        "waiting_on" | "waitingOn" | "follow_up" | "followUp" => HOME_WAITING_ON,
        _ => return None,
    })
}

/// Every field is ANDed; an empty query matches everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Query {
    pub categories: Option<&'static [Category]>,
    /// Aplos Home sections it takes. A facet whose kind is a Home section slug (a `HOME_SCOPE`
    /// row) is matched by this alone, and never by a query without it; any other kind by
    /// `categories` as before.
    pub kinds: Option<&'static [&'static str]>,
    pub team: Option<bool>,
    pub invite: Option<bool>,
    /// Unread when the list was last refreshed (see [`crate::Inbox::is_fresh`]): mail that came
    /// in new stays with the new mail until the person leaves the view, even once it's read.
    pub fresh: Option<bool>,
}

impl Query {
    pub const ALL: Query = Query { categories: None, kinds: None, team: None, invite: None, fresh: None };

    const fn of(categories: &'static [Category]) -> Query {
        Query { categories: Some(categories), kinds: None, team: None, invite: None, fresh: None }
    }

    const fn people(fresh: bool) -> Query {
        Query { categories: Some(&[Category::People]), kinds: None, team: None, invite: None, fresh: Some(fresh) }
    }

    /// A Home section: its slug on `HOME_SCOPE` rows, and the filing bundles that stand for it
    /// where no triage applies (a single account's inbox, the in-memory model).
    const fn home(kinds: &'static [&'static str], fallback: &'static [Category]) -> Query {
        Query { categories: Some(fallback), kinds: Some(kinds), team: None, invite: None, fresh: None }
    }

    /// [`Query::matches_facets`] for a projection facet whose kind is a raw string: a Home section
    /// slug is matched by `kinds`, any other by its bundle (`category`).
    pub fn matches_kind(&self, kind: &str, category: Category, team: bool, invite: bool, fresh: bool) -> bool {
        let placed = if is_home_kind(kind) { self.kinds.is_some_and(|k| k.contains(&kind)) } else { self.categories.is_none_or(|c| c.contains(&category)) };
        placed && self.team.is_none_or(|v| v == team) && self.invite.is_none_or(|v| v == invite) && self.fresh.is_none_or(|f| fresh == f)
    }

    pub fn matches(&self, t: &Thread) -> bool {
        self.matches_fresh(t, t.unread)
    }

    /// [`Query::matches`], given whether the conversation counts as fresh.
    pub fn matches_fresh(&self, t: &Thread, fresh: bool) -> bool {
        self.matches_facets(t.category, t.team, t.has_invite, fresh)
    }

    pub fn matches_facets(&self, category: Category, team: bool, invite: bool, fresh: bool) -> bool {
        self.categories.is_none_or(|c| c.contains(&category))
            && self.team.is_none_or(|v| v == team)
            && self.invite.is_none_or(|v| v == invite)
            && self.fresh.is_none_or(|f| fresh == f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SectionKind {
    Rows,
    /// The section collapses to one row that opens in place of the list.
    Stack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub query: Query,
    pub kind: SectionKind,
    /// Consecutive sections with the same heading share one header.
    pub heading: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Every account's inbox.
    Inbox,
    /// Whatever the navigator selects.
    Navigator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Presentation {
    Stacked,
    Tabs,
    Single,
    /// By day: each day's people first, then the bundles whose newest mail came that day. A
    /// bundle collapses to one row and opens in place, its conversations under it.
    Shelf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupBy {
    None,
    Date,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavigatorRule {
    Never,
    Optional,
    Always,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionLabels {
    Words,
    Icons,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewSpec {
    pub id: PresetId,
    pub name: &'static str,
    pub scope: Scope,
    pub presentation: Presentation,
    pub sections: &'static [SectionSpec],
    pub group_by: GroupBy,
    /// A chronological "All" view one step away.
    pub all_view: bool,
    pub template: RowTemplate,
    pub density: Density,
    pub navigator: bool,
    pub reader: ReaderPosition,
    pub readers: &'static [ReaderPosition],
    pub navigator_rule: NavigatorRule,
    pub action_labels: ActionLabels,
    /// The list sits in one centred column rather than filling its pane.
    pub centred: bool,
}

/// The parts of a preset a person can change, stored per preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct PresetChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density: Option<Density>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<ReaderPosition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigator: Option<bool>,
}

impl PresetChanges {
    pub fn is_empty(&self) -> bool {
        *self == PresetChanges::default()
    }
}

/// A preset with the person's changes applied, within what the preset allows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub spec: &'static ViewSpec,
    pub density: Density,
    pub reader: ReaderPosition,
    pub navigator: bool,
}

impl View {
    pub fn resolve(id: PresetId, changes: Option<&PresetChanges>) -> View {
        let spec = id.spec();
        let c = changes.copied().unwrap_or_default();
        let reader = c.reader.filter(|r| spec.readers.contains(r)).unwrap_or(spec.reader);
        let navigator = match spec.navigator_rule {
            NavigatorRule::Never => false,
            NavigatorRule::Always => true,
            NavigatorRule::Optional => c.navigator.unwrap_or(spec.navigator),
        };
        // One density, Roomy, whatever a layout or an earlier choice says: it's no longer a
        // setting.
        let _ = c.density;
        View { spec, density: Density::Roomy, reader, navigator }
    }
}

const STACKS: [SectionSpec; 6] = [
    stack("receipts", "Receipts", &[Category::Receipts]),
    stack("deliveries", "Deliveries", &[Category::Deliveries]),
    stack("newsletters", "Newsletters", &[Category::Newsletters]),
    stack("notifications", "Notifications", &[Category::Notifications]),
    stack("promotions", "Promotions", &[Category::Promotions]),
    stack("social", "Social", &[Category::Social]),
];

const fn stack(id: &'static str, name: &'static str, categories: &'static [Category]) -> SectionSpec {
    SectionSpec { id, name, query: Query::of(categories), kind: SectionKind::Stack, heading: Some("Stacks") }
}

const fn rows(id: &'static str, name: &'static str, query: Query) -> SectionSpec {
    SectionSpec { id, name, query, kind: SectionKind::Rows, heading: None }
}

const COLUMN_SECTIONS: [SectionSpec; 7] = [
    SectionSpec {
        id: "attention",
        name: "Needs your attention",
        query: Query::of(&[Category::People]),
        kind: SectionKind::Rows,
        heading: Some("Needs your attention"),
    },
    STACKS[0],
    STACKS[1],
    STACKS[2],
    STACKS[3],
    STACKS[4],
    STACKS[5],
];

const TRIAGE_SECTIONS: [SectionSpec; 7] = [
    rows("important", "Important", Query { categories: Some(&[Category::People]), kinds: None, team: Some(false), invite: Some(false), fresh: None }),
    rows("team", "Team", Query { categories: Some(&[Category::People]), kinds: None, team: Some(true), invite: Some(false), fresh: None }),
    rows("calendar", "Calendar", Query { categories: None, kinds: None, team: None, invite: Some(true), fresh: None }),
    rows("updates", "Updates", Query::of(&[Category::Notifications])),
    rows("receipts", "Receipts", Query::of(&[Category::Receipts, Category::Deliveries])),
    rows("news", "News", Query::of(&[Category::Newsletters])),
    rows("other", "Other", Query::ALL),
];

/// Runway's splits: people first, then what machines send, each in a tab of its own.
const RUNWAY_SECTIONS: [SectionSpec; 6] = [
    rows("important", "Important", Query { categories: Some(&[Category::People]), kinds: None, team: None, invite: Some(false), fresh: None }),
    rows("calendar", "Calendar", Query { categories: None, kinds: None, team: None, invite: Some(true), fresh: None }),
    rows("updates", "Updates", Query::of(&[Category::Notifications])),
    rows("receipts", "Receipts", Query::of(&[Category::Receipts, Category::Deliveries])),
    rows("news", "News", Query::of(&[Category::Newsletters])),
    rows("other", "Other", Query::ALL),
];

pub static RUNWAY: ViewSpec = ViewSpec {
    id: PresetId::Runway,
    name: "Runway",
    scope: Scope::Navigator,
    presentation: Presentation::Tabs,
    sections: &RUNWAY_SECTIONS,
    group_by: GroupBy::None,
    all_view: false,
    template: RowTemplate::OneLine,
    density: Density::Default,
    navigator: false,
    reader: ReaderPosition::Replace,
    readers: &[ReaderPosition::Replace],
    navigator_rule: NavigatorRule::Never,
    action_labels: ActionLabels::Words,
    centred: true,
};

const EDITORIAL_SECTIONS: [SectionSpec; 8] = [
    SectionSpec { id: "new", name: "New for you", query: Query::people(true), kind: SectionKind::Rows, heading: Some("New for you") },
    STACKS[0],
    STACKS[1],
    STACKS[2],
    STACKS[3],
    STACKS[4],
    STACKS[5],
    SectionSpec { id: "seen", name: "Previously seen", query: Query::people(false), kind: SectionKind::Rows, heading: Some("Previously seen") },
];

/// Aplos Home: the inbox's four tabs. On `HOME_SCOPE` rows each conversation's kind is its Home
/// section (triage, the person's moves, or the deterministic filing fallback, resolved by the
/// store); everything else an inbox holds lives in a sidebar bucket (Receipts & Records,
/// Newsletters, Everything Else) and in no tab. Where no Home kind is known (one account's own
/// inbox, the in-memory model) the filing bundles stand in: People are Needs you, Deliveries and
/// Notifications are Updates. Legacy ids (`important`, `feed`, `other`, `do_now`, `follow_up`)
/// resolve through `split_section_id`.
const SPLIT_SECTIONS: [SectionSpec; 4] = [
    rows(HOME_NEEDS_YOU, "Needs you", Query::home(&[HOME_NEEDS_YOU], &[Category::People])),
    rows(HOME_UPDATES, "Updates", Query::home(&[HOME_UPDATES], &[Category::Deliveries, Category::Notifications])),
    rows(HOME_NEW_PEOPLE, "New people", Query::home(&[HOME_NEW_PEOPLE], &[])),
    rows(HOME_WAITING_ON, "Waiting on", Query::home(&[HOME_WAITING_ON], &[])),
];

pub static SPLITS: ViewSpec = ViewSpec {
    id: PresetId::Splits,
    name: "Splits",
    scope: Scope::Navigator,
    presentation: Presentation::Tabs,
    sections: &SPLIT_SECTIONS,
    group_by: GroupBy::Date,
    all_view: false,
    template: RowTemplate::OneLine,
    density: Density::Default,
    navigator: false,
    reader: ReaderPosition::Replace,
    readers: &[ReaderPosition::Replace],
    navigator_rule: NavigatorRule::Never,
    action_labels: ActionLabels::Words,
    centred: false,
};

pub static EDITORIAL: ViewSpec = ViewSpec {
    id: PresetId::Editorial,
    name: "Editorial",
    scope: Scope::Navigator,
    presentation: Presentation::Stacked,
    sections: &EDITORIAL_SECTIONS,
    group_by: GroupBy::None,
    all_view: true,
    template: RowTemplate::ThreeLines,
    density: Density::Default,
    navigator: false,
    reader: ReaderPosition::Replace,
    readers: &[ReaderPosition::Replace, ReaderPosition::Right],
    navigator_rule: NavigatorRule::Never,
    action_labels: ActionLabels::Words,
    centred: true,
};

pub static SHELF: ViewSpec = ViewSpec {
    id: PresetId::Shelf,
    name: "Shelf",
    scope: Scope::Navigator,
    presentation: Presentation::Shelf,
    sections: &COLUMN_SECTIONS,
    group_by: GroupBy::Date,
    all_view: false,
    template: RowTemplate::TwoLines,
    density: Density::Default,
    navigator: true,
    // The window decides: beside the list where there's room, in its place where there isn't.
    reader: ReaderPosition::Replace,
    readers: &[ReaderPosition::Replace],
    navigator_rule: NavigatorRule::Optional,
    action_labels: ActionLabels::Icons,
    centred: false,
};

pub static COLUMN: ViewSpec = ViewSpec {
    id: PresetId::Column,
    name: "Column",
    // Every inbox by default; starred and one account's mailboxes through the command menu.
    scope: Scope::Navigator,
    presentation: Presentation::Stacked,
    sections: &COLUMN_SECTIONS,
    group_by: GroupBy::None,
    all_view: true,
    template: RowTemplate::TwoLines,
    density: Density::Default,
    navigator: false,
    reader: ReaderPosition::Replace,
    readers: &[ReaderPosition::Replace],
    navigator_rule: NavigatorRule::Never,
    action_labels: ActionLabels::Words,
    centred: true,
};

pub static TRIAGE: ViewSpec = ViewSpec {
    id: PresetId::Triage,
    name: "Triage",
    scope: Scope::Inbox,
    presentation: Presentation::Tabs,
    sections: &TRIAGE_SECTIONS,
    group_by: GroupBy::None,
    all_view: false,
    template: RowTemplate::OneLine,
    density: Density::Compact,
    navigator: false,
    reader: ReaderPosition::Replace,
    readers: &[ReaderPosition::Replace],
    navigator_rule: NavigatorRule::Never,
    action_labels: ActionLabels::Icons,
    centred: false,
};

pub static LIST: ViewSpec = ViewSpec {
    id: PresetId::List,
    name: "List",
    scope: Scope::Navigator,
    presentation: Presentation::Single,
    sections: &[],
    group_by: GroupBy::Date,
    all_view: false,
    template: RowTemplate::ThreeLines,
    density: Density::Default,
    navigator: false,
    reader: ReaderPosition::Right,
    readers: &[ReaderPosition::Right, ReaderPosition::Replace],
    navigator_rule: NavigatorRule::Optional,
    action_labels: ActionLabels::Words,
    centred: false,
};

pub static CLASSIC: ViewSpec = ViewSpec {
    id: PresetId::Classic,
    name: "Classic",
    scope: Scope::Navigator,
    presentation: Presentation::Single,
    sections: &[],
    group_by: GroupBy::None,
    all_view: false,
    template: RowTemplate::OneLine,
    density: Density::Compact,
    navigator: true,
    reader: ReaderPosition::Right,
    readers: &[ReaderPosition::Right, ReaderPosition::Bottom],
    navigator_rule: NavigatorRule::Always,
    action_labels: ActionLabels::Words,
    centred: false,
};

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod aplos_tests {
    use super::*;

    #[test]
    fn splits_are_the_four_home_tabs() {
        let ids: Vec<&str> = PresetId::Splits.spec().sections.iter().map(|s| s.id).collect();
        assert_eq!(ids, HOME_SECTIONS);
        let names: Vec<&str> = PresetId::Splits.spec().sections.iter().map(|s| s.name).collect();
        assert_eq!(names, ["Needs you", "Updates", "New people", "Waiting on"]);
    }

    #[test]
    fn legacy_split_ids_resolve() {
        assert_eq!(split_section_id("important"), Some(HOME_NEEDS_YOU));
        assert_eq!(split_section_id("do_now"), Some(HOME_NEEDS_YOU));
        assert_eq!(split_section_id("follow_up"), Some(HOME_WAITING_ON));
        assert_eq!(split_section_id("feed"), Some(HOME_UPDATES));
        assert_eq!(split_section_id("other"), Some(HOME_UPDATES));
        assert_eq!(split_section_id("new_people"), Some(HOME_NEW_PEOPLE));
        assert_eq!(split_section_id("s7"), None);
    }

    #[test]
    fn home_kinds_match_only_their_section() {
        let s = PresetId::Splits.spec().sections;
        let at = |kind: &str, c: Category| s.iter().position(|x| x.query.matches_kind(kind, c, false, false, false));
        assert_eq!(at("waiting_on", Category::People), Some(3));
        assert_eq!(at("new_people", Category::People), Some(2));
        assert_eq!(at("updates", Category::People), Some(1));
        // No triage (one account's inbox): the bundles stand in, and bucketed mail is in no tab.
        assert_eq!(at("People", Category::People), Some(0));
        assert_eq!(at("Deliveries", Category::Deliveries), Some(1));
        assert_eq!(at("Newsletters", Category::Newsletters), None);
        assert_eq!(at("Receipts", Category::Receipts), None);
        // Other presets never take a Home kind.
        assert!(!Query::ALL.matches_kind("needs_you", Category::People, false, false, false));
        assert!(Query::ALL.matches_kind("Promotions", Category::Promotions, false, false, false));
    }

    #[test]
    fn bucket_scopes() {
        assert!(is_bucket_scope(BUCKET_RECORDS) && is_bucket_scope(BUCKET_NEWSLETTERS) && is_bucket_scope(BUCKET_EVERYTHING_ELSE));
        assert!(windowed_scope(HOME_SCOPE) && windowed_scope(BUCKET_NEWSLETTERS) && !windowed_scope(BUCKET_RECORDS));
    }
}
