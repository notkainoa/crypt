//! Every action and its shortcut, in one list. The keyboard and the command menu both read it,
//! so a shortcut the menu shows is a shortcut that works.

use crate::inbox::{Event, Inbox, Notice, Overlay, Reply, Selection};
use crate::list::Item;
use crate::mailbox::MailScope;
use crate::settings::{Accent, Appearance, TextSize, Theme, ThemeId};
use crate::views::{Density, NavigatorRule, Presentation, PresetId, Scope};

type AppearanceKind = Appearance;
type DensityKind = Density;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    /// Conversations whose sender or subject match the menu's search.
    Mail,
    Conversation,
    Move,
    GoTo,
    Layout,
    Density,
    Appearance,
    Settings,
    /// A question's answer: the conversations it comes from (the app's know.rs).
    Answer,
    /// Fresh sign-in codes and links (the app's mail/signin.rs).
    SignIn,
}

impl Group {
    pub fn name(self) -> &'static str {
        match self {
            Group::Mail => "Mail",
            Group::Conversation => "Conversation",
            Group::Move => "Move",
            Group::GoTo => "Go to",
            Group::Layout => "Layout",
            Group::Density => "Density",
            Group::Appearance => "Appearance",
            Group::Settings => "Settings",
            Group::Answer => "Answer",
            Group::SignIn => "Sign-in",
        }
    }
}

/// A key as the keymap names it, the same on every platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A character key, lowercase.
    Char(char),
    Enter,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Delete,
    Backspace,
    Tab,
}

/// A key with the modifiers that matter: Shift, and the platform's primary modifier (⌘ on
/// macOS, Ctrl elsewhere).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Hotkey {
    pub key: Key,
    pub shift: bool,
    pub primary: bool,
}

impl Hotkey {
    pub const fn plain(key: Key) -> Hotkey {
        Hotkey { key, shift: false, primary: false }
    }
    pub const fn shift(key: Key) -> Hotkey {
        Hotkey { key, shift: true, primary: false }
    }
    pub const fn primary(key: Key) -> Hotkey {
        Hotkey { key, shift: false, primary: true }
    }
}

const fn ch(c: char) -> Hotkey {
    Hotkey::plain(Key::Char(c))
}

/// The command menu, everywhere.
pub const COMMAND_MENU: Hotkey = Hotkey::primary(Key::Char('k'));

const OPEN: &[Hotkey] = &[Hotkey::plain(Key::Enter), ch('o')];
const REPLY: &[Hotkey] = &[ch('r')];
const ARCHIVE: &[Hotkey] = &[ch('e')];
const DELETE: &[Hotkey] = &[ch('#'), Hotkey::plain(Key::Delete), Hotkey::plain(Key::Backspace)];
const STAR: &[Hotkey] = &[ch('s')];
const READ: &[Hotkey] = &[Hotkey::shift(Key::Char('u'))];
const UNDO: &[Hotkey] = &[ch('z'), Hotkey::primary(Key::Char('z'))];
const NEXT: &[Hotkey] = &[ch('j'), Hotkey::plain(Key::Down)];
const PREVIOUS: &[Hotkey] = &[ch('k'), Hotkey::plain(Key::Up)];
const BACK: &[Hotkey] = &[Hotkey::plain(Key::Escape), ch('u')];
const NEXT_TAB: &[Hotkey] = &[Hotkey::plain(Key::Right)];
const PREVIOUS_TAB: &[Hotkey] = &[Hotkey::plain(Key::Left)];
const SETTINGS: &[Hotkey] = &[Hotkey::primary(Key::Char(','))];
const SWITCHER: &[Hotkey] = &[ch('g')];
const SIDEBAR: &[Hotkey] = &[Hotkey::primary(Key::Char('\\'))];

#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub group: Group,
    pub label: String,
    pub event: Event,
    /// Keys that run it; the first is the one the menu shows.
    pub keys: &'static [Hotkey],
    /// Some for a choice among several (a preset, a density): whether it's the current one.
    pub checked: Option<bool>,
}

fn cmd(group: Group, label: impl Into<String>, event: Event, keys: &'static [Hotkey]) -> Command {
    Command { group, label: label.into(), event, keys, checked: None }
}

fn choice(group: Group, label: impl Into<String>, event: Event, checked: bool) -> Command {
    Command { group, label: label.into(), event, keys: &[], checked: Some(checked) }
}

pub(crate) fn build(s: &Inbox) -> Vec<Command> {
    use Group::*;
    let view = s.view();
    let spec = view.spec;
    let mut out = Vec::new();
    match s.cursor() {
        Some(Item::Thread(id)) => {
            if let Some(t) = s.thread(&id) {
                if !matches!(s.selection(), Selection::Reading { .. }) {
                    out.push(cmd(Conversation, "Open", Event::OpenCursor, OPEN));
                }
                if !matches!(s.reply(), Reply::Open { thread } if *thread == id) {
                    out.push(cmd(Conversation, "Reply", Event::OpenReply, REPLY));
                }
                out.push(cmd(Conversation, "Archive", Event::Archive, ARCHIVE));
                out.push(cmd(Conversation, "Delete", Event::Delete, DELETE));
                out.push(cmd(Conversation, if t.starred { "Unstar" } else { "Star" }, Event::ToggleStar, STAR));
                out.push(cmd(Conversation, if t.unread { "Mark as read" } else { "Mark as unread" }, Event::ToggleRead, READ));
            }
        }
        Some(Item::More(_)) => out.push(cmd(Conversation, "Show all", Event::OpenCursor, OPEN)),
        Some(Item::Stack(id)) => {
            let name = spec.sections.iter().find(|x| x.id == id).map_or(id, |x| x.name);
            let open = spec.presentation == Presentation::Shelf && s.route().open.contains(&id);
            out.push(cmd(Conversation, format!("{} {name}", if open { "Close" } else { "Open" }), Event::OpenCursor, OPEN));
            out.push(cmd(Conversation, format!("Archive all in {name}"), Event::Archive, ARCHIVE));
        }
        None => {}
    }
    if matches!(s.notice(), Notice::Shown { undo: Some(_), .. }) {
        out.push(cmd(Conversation, "Undo", Event::Undo, UNDO));
    }

    out.push(cmd(Move, "Next conversation", Event::Move(1), NEXT));
    out.push(cmd(Move, "Previous conversation", Event::Move(-1), PREVIOUS));
    if s.can_go_back() {
        out.push(cmd(Move, "Back", Event::Back, BACK));
    }
    if s.has_tabs() {
        out.push(cmd(Move, "Next split", Event::StepTab(1), NEXT_TAB));
        out.push(cmd(Move, "Previous split", Event::StepTab(-1), PREVIOUS_TAB));
        for t in &s.list().tabs {
            out.push(choice(GoTo, t.name, Event::SetTab(t.id), s.list().active_tab == Some(t.id)));
        }
    }
    // A navigator-scoped preset's "All inboxes" is its way back to the inbox.
    if spec.all_view && spec.scope != Scope::Navigator {
        let route = s.route();
        out.push(choice(GoTo, "Inbox", Event::SetAll(false), !route.all && route.stack.is_none()));
    }
    if spec.scope == Scope::Navigator {
        if s.has_switcher() {
            out.push(cmd(GoTo, "Switch mailbox", Event::ToggleSwitcher, SWITCHER));
        }
        let route = s.route();
        let current = &route.scope;
        let here = !route.all && route.stack.is_none();
        out.push(choice(GoTo, "Inbox", Event::SetScope(MailScope::Inboxes), here && *current == MailScope::Inboxes));
        out.push(choice(GoTo, "Starred", Event::SetScope(MailScope::Starred), *current == MailScope::Starred));
        for a in s.directory().accounts() {
            let id = crate::model::MailboxId::new(format!("{}:inbox", a.id));
            let checked = matches!(current, MailScope::Mailbox(m) if *m == id);
            out.push(choice(GoTo, format!("{} inbox", a.name), Event::SetScope(MailScope::Mailbox(id)), checked));
        }
        // Every other mailbox, by name, so the menu reaches any folder or label in a few letters;
        // listed only once the search has words, so the empty menu stays short.
        if !s.command_query().is_empty() {
            for a in s.directory().accounts() {
                for m in s.directory().mailboxes_of(&a.id).filter(|m| m.role != crate::model::MailboxRole::Inbox) {
                    let checked = matches!(current, MailScope::Mailbox(id) if *id == m.id);
                    out.push(choice(GoTo, format!("{} in {}", m.name, a.name), Event::SetScope(MailScope::Mailbox(m.id.clone())), checked));
                }
            }
        }
    }
    if spec.all_view {
        out.push(choice(GoTo, "All mail", Event::SetAll(true), s.route().all));
    }

    for id in PresetId::LAYOUTS {
        out.push(choice(Layout, format!("{} layout", id.name()), Event::SetPreset(id), spec.id == id));
    }
    if spec.readers.len() > 1 {
        for r in spec.readers {
            out.push(choice(Layout, format!("Reading pane: {}", r.name().to_lowercase()), Event::SetReader(*r), view.reader == *r));
        }
    }
    if spec.navigator_rule == NavigatorRule::Optional {
        let label = if view.navigator { "Hide sidebar" } else { "Show sidebar" };
        out.push(cmd(Layout, label, Event::SetNavigator(!view.navigator), SIDEBAR));
    }
    for d in DensityKind::ALL {
        out.push(choice(Group::Density, d.name(), Event::SetDensity(d), view.density == d));
    }
    let settings = s.settings();
    for a in AppearanceKind::ALL {
        out.push(choice(Group::Appearance, a.name(), Event::SetAppearance(a), settings.appearance == a));
    }
    for t in Theme::ALL {
        out.push(choice(Group::Appearance, format!("Theme: {}", t.name()), Event::SetTheme(ThemeId::of(t), t.accent()), settings.theme == ThemeId::of(t)));
    }
    for a in Accent::ALL {
        out.push(choice(Group::Appearance, format!("Accent: {}", a.name()), Event::SetAccent(a), settings.accent == a));
    }
    for t in TextSize::ALL {
        out.push(choice(Group::Appearance, format!("Text size: {}", t.name()), Event::SetTextSize(t), settings.text_size == t));
    }
    if *s.overlay() != Overlay::Settings {
        out.push(cmd(Settings, "Open settings", Event::OpenSettings, SETTINGS));
    }
    if !s.settings().is_preset_default() {
        out.push(cmd(Settings, format!("Reset to {}", spec.name), Event::ResetPreset, &[]));
    }
    if !s.settings().is_appearance_default() {
        out.push(cmd(Settings, "Reset appearance", Event::ResetAppearance, &[]));
    }
    out
}

/// How many conversations the menu's search lists.
const MAIL_RESULTS: usize = 6;

/// Conversations outside the trash whose senders or subject contain every word of `query`,
/// newest first, each a command that opens it.
pub(crate) fn mail_matches(s: &Inbox, query: &str) -> Vec<Command> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let dir = s.directory();
    s.threads()
        .iter()
        .filter(|t| !dir.in_trash(t))
        .filter(|t| {
            let mut hay = t.subject.to_lowercase();
            for m in t.messages.iter() {
                hay.push(' ');
                hay.push_str(&m.from.name.to_lowercase());
            }
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .take(MAIL_RESULTS)
        .map(|t| cmd(Group::Mail, t.subject.clone(), Event::Activate(Item::Thread(t.id.clone())), &[]))
        .collect()
}

/// The commands whose group and label contain every word of `query`, case-insensitively.
pub(crate) fn filter(commands: Vec<Command>, query: &str) -> Vec<Command> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return commands;
    }
    commands
        .into_iter()
        .filter(|c| {
            let hay = format!("{} {}", c.group.name(), c.label).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

impl Inbox {
    /// What a key does, given the state: the command menu's own keys while it's open, Escape
    /// closing what's on top, then the command bound to the key. None leaves the key alone.
    pub fn event_for_key(&self, key: Hotkey) -> Option<Event> {
        if key == COMMAND_MENU {
            return Some(Event::ToggleCommands);
        }
        match self.overlay() {
            Overlay::Commands { .. } => {
                return match key {
                    Hotkey { key: Key::Escape, .. } => Some(Event::CloseOverlay),
                    Hotkey { key: Key::Up, .. } => Some(Event::CommandMove(-1)),
                    Hotkey { key: Key::Down, .. } => Some(Event::CommandMove(1)),
                    Hotkey { key: Key::Enter, .. } => Some(Event::CommandRun),
                    _ => None,
                };
            }
            Overlay::Settings => return (key.key == Key::Escape).then_some(Event::CloseOverlay),
            Overlay::Switcher { .. } => {
                return match key {
                    Hotkey { key: Key::Escape, .. } | Hotkey { key: Key::Char('g'), primary: false, .. } => Some(Event::CloseOverlay),
                    Hotkey { key: Key::Up | Key::Char('k'), primary: false, .. } => Some(Event::SwitcherMove(-1)),
                    Hotkey { key: Key::Down | Key::Char('j'), primary: false, .. } => Some(Event::SwitcherMove(1)),
                    Hotkey { key: Key::Enter, .. } => Some(Event::SwitcherRun),
                    Hotkey { key: Key::Char(c @ '1'..='9'), primary: false, .. } => Some(Event::SwitcherPick(c as usize - '1' as usize)),
                    _ => None,
                };
            }
            Overlay::None => {}
        }
        if key.key == Key::Escape && *self.reply() != Reply::Closed {
            return Some(Event::CloseReply);
        }
        self.commands().into_iter().find(|c| c.keys.contains(&key)).map(|c| c.event)
    }
}
