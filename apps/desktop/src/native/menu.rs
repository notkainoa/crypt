//! The menu bar: the app menu, File, Edit, View, Mailbox, Message and Window, each item wired to
//! the command the app already has (`mail::commands`), enabled only where that command applies,
//! with the key that runs it. Rune's standard items give Edit its Undo, Redo, Cut, Copy, Paste and
//! Select All (sent to the focused field, else `on_key`, so ⌘Z is the app's undo outside a
//! field) and Window its Minimize; AppKit adds the window list and its tiling items to Window.
//! The items are rebuilt when the mail changes, and given to Rune only when what they
//! show changed.

use crate::words as w;
use inbox_core::views::Scope;
use inbox_core::{Appearance, Hotkey, Key as K, MailScope, TextSize};
use rune::{MenuItem, Shortcut, Tx};

use crate::app::App;
use crate::compose::Mode;
use crate::host::Host;
use crate::mail::Event;

/// Places the Mailbox menu lists by name, at most (labels are a Go to Mailbox… away).
const PLACES: usize = 16;

/// The items that run a command the keyboard has: the item shows that key, is enabled exactly
/// when the key would act and runs the command the item is for (`want`: the same key may run
/// something else in another place, the switcher's J), takes the command's own title, and runs
/// what the key runs. A key without ⌘ is the item's only while it's enabled and no text field has
/// the keys, so a letter or Backspace typed in a field (even an empty one) never reaches the
/// menu.
struct Keyed {
    id: &'static str,
    menu: &'static str,
    /// The command's words (`crate::words`), titled for the menu; the command's own label when it
    /// applies (the same words, or the state's: "Unstar", "Mark as read").
    title: &'static str,
    key: Hotkey,
    /// The same key as Rune names it for the menu.
    shortcut: &'static str,
    want: fn(&Event) -> bool,
}

const fn keyed(id: &'static str, menu: &'static str, title: &'static str, key: Hotkey, shortcut: &'static str, want: fn(&Event) -> bool) -> Keyed {
    Keyed { id, menu, title, key, shortcut, want }
}

const fn ch(c: char) -> Hotkey {
    Hotkey::plain(K::Char(c))
}

const REPLY: usize = 0;
const REPLY_ALL: usize = 1;
const FORWARD: usize = 2;
const SEND: usize = 3;
const ARCHIVE: usize = 4;
const DELETE: usize = 5;
const STAR: usize = 6;
const READ: usize = 7;
const LABEL: usize = 8;
const MOVE: usize = 9;
const SWITCH: usize = 10;
const NEXT: usize = 11;
const PREVIOUS: usize = 12;
const SIDEBAR: usize = 13;
const NEXT_MESSAGE: usize = 14;
const PREVIOUS_MESSAGE: usize = 15;
const FOLD: usize = 16;
const QUOTED: usize = 17;
const DETAILS: usize = 18;
const COPY_SENDER: usize = 19;
const CHECK_MAIL: usize = 20;
const FIRST_NEW: usize = 21;
const NEWEST: usize = 22;
const UNARCHIVE: usize = 23;
const REMIND: usize = 24;
const SPAM: usize = 25;
const SEND_DONE: usize = 26;
const SHORTCUTS: usize = 27;

/// Their keys are `mail::commands`' own (the first each command lists, or the one a Mac shows).
const KEYED: [Keyed; 28] = [
    keyed("reply", "Message", w::REPLY, ch('r'), "r", |e| matches!(e, Event::Compose(Mode::Reply))),
    keyed("reply-all", "Message", w::REPLY_ALL, ch('a'), "a", |e| matches!(e, Event::Compose(Mode::ReplyAll))),
    keyed("forward", "Message", w::FORWARD, ch('f'), "f", |e| matches!(e, Event::Compose(Mode::Forward))),
    keyed("send", "Message", w::SEND, Hotkey::primary(K::Enter), "mod+enter", |e| matches!(e, Event::SendMessage)),
    keyed("archive", "Message", w::ARCHIVE, ch('e'), "e", |e| matches!(e, Event::Archive)),
    keyed("delete", "Message", w::DELETE, Hotkey::plain(K::Backspace), "backspace", |e| matches!(e, Event::Delete)),
    keyed("star", "Message", w::STAR, ch('s'), "s", |e| matches!(e, Event::ToggleStar)),
    keyed("read", "Message", w::MARK_UNREAD, ch('u'), "u", |e| matches!(e, Event::ToggleRead)),
    // Each only for its own verb: on a folder account L files as V does, and Label stays off.
    keyed("label", "Message", w::LABEL, ch('l'), "l", |e| matches!(e, Event::CommandsWith(v) if v.starts_with("Label"))),
    keyed("move", "Message", w::MOVE_TO, ch('v'), "v", |e| matches!(e, Event::CommandsWith(v) if v.starts_with("Move"))),
    keyed("folders", "Mailbox", w::FOLDERS, Hotkey::plain(K::Left), "left", |e| matches!(e, Event::ToggleSwitcher)),
    keyed("next", "Mailbox", w::NEXT_CONVERSATION, ch('j'), "j", |e| matches!(e, Event::Move(1))),
    keyed("previous", "Mailbox", w::PREVIOUS_CONVERSATION, ch('k'), "k", |e| matches!(e, Event::Move(-1))),
    keyed("sidebar", "View", w::SHOW_ASIDE, Hotkey::primary(K::Char('\\')), "mod+backslash", |e| matches!(e, Event::SetNavigator(_))),
    keyed("next-message", "Message", w::NEXT_MESSAGE, ch('n'), "n", |e| matches!(e, Event::MessageStep(1))),
    keyed("previous-message", "Message", w::PREVIOUS_MESSAGE, ch('p'), "p", |e| matches!(e, Event::MessageStep(-1))),
    keyed("fold", "Message", w::FOLD, ch('o'), "o", |e| matches!(e, Event::ToggleAt)),
    keyed("quoted", "Message", w::QUOTED, ch('q'), "q", |e| matches!(e, Event::QuoteAt)),
    keyed("details", "Message", w::MESSAGE_DETAILS, ch('i'), "i", |e| matches!(e, Event::DetailsAt)),
    keyed("copy-sender", "Message", w::COPY_SENDER, Hotkey::shift(K::Char('c')), "shift+c", |e| matches!(e, Event::CopySender)),
    keyed("check-mail", "Mailbox", w::CHECK_MAIL, Hotkey { key: K::Char('n'), shift: true, primary: true }, "mod+shift+n", |e| matches!(e, Event::CheckMail)),
    keyed("first-new", "Message", w::FIRST_NEW, Hotkey::shift(K::Char('n')), "shift+n", |e| matches!(e, Event::FirstNew)),
    keyed("newest", "Message", w::NEWEST, Hotkey::shift(K::Char('l')), "shift+l", |e| matches!(e, Event::Newest)),
    keyed("unarchive", "Message", w::UNARCHIVE, Hotkey::shift(K::Char('e')), "shift+e", |e| matches!(e, Event::Unarchive)),
    keyed("remind", "Message", w::REMIND, ch('h'), "h", |e| matches!(e, Event::CommandsWith(v) if v.starts_with("Remind"))),
    keyed("spam", "Message", w::SPAM, ch('!'), "shift+1", |e| matches!(e, Event::Spam(true))),
    keyed("send-done", "Message", w::SEND_DONE, Hotkey { key: K::Enter, shift: true, primary: true }, "mod+shift+enter", |e| matches!(e, Event::SendAndDone)),
    keyed("keyboard-shortcuts", "Help", w::KEYBOARD_SHORTCUTS, ch('?'), "shift+/", |e| matches!(e, Event::ToggleShortcuts)),
];

/// Runs the command item `I`'s key runs, as pressing it would.
fn run_keyed<const I: usize>(s: &mut App, tx: &mut Tx) {
    // The first run's setup has the window: nothing acts on the mail behind it.
    if s.first_run_over_mail() {
        return;
    }
    let commands = s.mail.commands();
    if let Some(event) = keyed_command(s, &commands, I).map(|(c, _)| c.event.clone()) {
        s.send(event, tx);
    }
}

/// The command keyed item `i` runs now, and the key that runs it: the item's own key where that
/// key runs it (the switcher's J is another command's), else the first key the command lists, so
/// an item follows the keymap when a command's key changes. None while nothing it's for applies.
fn keyed_command<'a>(s: &App, commands: &'a [crate::mail::commands::Command], i: usize) -> Option<(&'a crate::mail::commands::Command, Hotkey)> {
    let k = &KEYED[i];
    if let Some(event) = s.mail.event_for_key_in(Some(commands), k.key).filter(|e| (k.want)(e))
        && let Some(c) = commands.iter().find(|c| c.event == event && c.keys.contains(&k.key))
    {
        return Some((c, k.key));
    }
    commands.iter().find(|c| (k.want)(&c.event)).and_then(|c| c.keys.first().map(|key| (c, *key)))
}

/// A key as Rune names it for a menu: "j", "shift+c", "mod+shift+n", "shift+3" for "#".
fn shortcut_of(h: Hotkey) -> Option<String> {
    let (key, shifted) = match h.key {
        K::Char(c) => match c {
            '!' => ("1".to_owned(), true),
            '@' => ("2".to_owned(), true),
            '#' => ("3".to_owned(), true),
            '$' => ("4".to_owned(), true),
            '%' => ("5".to_owned(), true),
            '^' => ("6".to_owned(), true),
            '&' => ("7".to_owned(), true),
            '*' => ("8".to_owned(), true),
            '(' => ("9".to_owned(), true),
            ')' => ("0".to_owned(), true),
            '?' => ("slash".to_owned(), true),
            ':' => ("semicolon".to_owned(), true),
            '<' => ("comma".to_owned(), true),
            '>' => ("period".to_owned(), true),
            '_' => ("minus".to_owned(), true),
            '+' => ("plus".to_owned(), false),
            '/' => ("slash".to_owned(), false),
            '\\' => ("backslash".to_owned(), false),
            ',' => ("comma".to_owned(), false),
            '.' => ("period".to_owned(), false),
            '-' => ("minus".to_owned(), false),
            ';' => ("semicolon".to_owned(), false),
            '[' => ("bracketleft".to_owned(), false),
            ']' => ("bracketright".to_owned(), false),
            c if c.is_ascii_alphanumeric() => (c.to_ascii_lowercase().to_string(), false),
            _ => return None,
        },
        K::Enter => ("enter".to_owned(), false),
        K::Escape => ("escape".to_owned(), false),
        K::Up => ("up".to_owned(), false),
        K::Down => ("down".to_owned(), false),
        K::Left => ("left".to_owned(), false),
        K::Right => ("right".to_owned(), false),
        K::Delete => ("delete".to_owned(), false),
        K::Backspace => ("backspace".to_owned(), false),
        K::Tab => ("tab".to_owned(), false),
    };
    let mut out = String::new();
    if h.primary {
        out.push_str("mod+");
    }
    if h.shift || shifted {
        out.push_str("shift+");
    }
    out.push_str(&key);
    Some(out)
}

const RUN_KEYED: [Act; 28] = [
    run_keyed::<0>,
    run_keyed::<1>,
    run_keyed::<2>,
    run_keyed::<3>,
    run_keyed::<4>,
    run_keyed::<5>,
    run_keyed::<6>,
    run_keyed::<7>,
    run_keyed::<8>,
    run_keyed::<9>,
    run_keyed::<10>,
    run_keyed::<11>,
    run_keyed::<12>,
    run_keyed::<13>,
    run_keyed::<14>,
    run_keyed::<15>,
    run_keyed::<16>,
    run_keyed::<17>,
    run_keyed::<18>,
    run_keyed::<19>,
    run_keyed::<20>,
    run_keyed::<21>,
    run_keyed::<22>,
    run_keyed::<23>,
    run_keyed::<24>,
    run_keyed::<25>,
    run_keyed::<26>,
    run_keyed::<27>,
];

/// The menus as last given to Rune.
#[derive(Default)]
pub struct Bar {
    /// What the items were built from, so they're built again only when it changes.
    built: Option<Key>,
    shown: Vec<Shown>,
    /// The scope behind each place item, in order.
    places: Vec<MailScope>,
}

#[derive(Clone, PartialEq)]
struct Key {
    mail: crate::mail::Revisions,
    composer_open: bool,
    accounts: u64,
    shown: bool,
    full_screen: bool,
    typing: bool,
    keys_elsewhere: bool,
    nav_focus: Option<usize>,
    /// A print job under way: Print and Print All are off while it runs and on again after (the
    /// reader agent's ask: without it the menu wasn't rebuilt when a job ended).
    printing: bool,
    /// Where updating stands: the app menu's Check for Updates / Restart to Update.
    update: super::Update,
}

/// What an item shows: compared to the last set, so Rune hears only of changes.
#[derive(Clone, PartialEq)]
struct Shown {
    id: String,
    title: String,
    key: Option<String>,
    enabled: bool,
    checked: bool,
}

type Act = fn(&mut App, &mut Tx);

enum Place {
    App,
    Menu(&'static str),
    Dock,
}

struct Item {
    id: String,
    title: String,
    place: Place,
    after: Option<&'static str>,
    key: Option<String>,
    enabled: bool,
    checked: bool,
    act: Option<Act>,
}

impl Item {
    fn new(place: Place, id: impl Into<String>, title: impl Into<String>, act: Act) -> Item {
        Item { id: id.into(), title: title.into(), place, after: None, key: None, enabled: true, checked: false, act: Some(act) }
    }
    fn separator(place: Place) -> Item {
        Item { id: String::new(), title: String::new(), place, after: None, key: None, enabled: true, checked: false, act: None }
    }
    fn key(mut self, key: impl Into<String>) -> Item {
        self.key = Some(key.into());
        self
    }
    fn on(mut self, enabled: bool) -> Item {
        self.enabled = enabled;
        self
    }
    fn checked(mut self, checked: bool) -> Item {
        self.checked = checked;
        self
    }
    fn after(mut self, anchor: &'static str) -> Item {
        self.after = Some(anchor);
        self
    }

    fn shown(&self) -> Shown {
        Shown { id: self.id.clone(), title: self.title.clone(), key: self.key.clone(), enabled: self.enabled, checked: self.checked }
    }

    fn native(self) -> MenuItem<App> {
        let mut m = match self.act {
            Some(act) => MenuItem::new(self.title, act).id(self.id).enabled(self.enabled).checked(self.checked),
            None => MenuItem::separator(),
        };
        m = match self.place {
            Place::App => m,
            Place::Menu(name) => m.menu(name),
            Place::Dock => m.dock(),
        };
        if let Some(anchor) = self.after {
            m = m.after(anchor);
        }
        // The window's own key handling sees the key first (a field types it, `on_key` runs the
        // command as the keyboard always has); the item runs it only when nothing took it.
        if let Some(shortcut) = self.key.as_deref().and_then(|k| k.parse::<Shortcut>().ok()) {
            m = m.key_equivalent(shortcut).keys_first();
        }
        m
    }
}

/// What a kept key equivalent did at its turn (native/keys.rs).
pub(super) enum Ran {
    /// The item, on now, ran (its id).
    Done(String),
    /// The item is off now (its title).
    Off(String),
    /// No item has that key now.
    Gone,
}

/// Runs the item whose key is `pressed`, as the menus are now.
pub(super) fn run_chord(s: &mut App, tx: &mut Tx, pressed: &inbox_mac::Chord) -> Ran {
    let (items, _) = items(s);
    let Some(item) = items.into_iter().find(|i| i.key.as_deref().and_then(super::keys::parse).is_some_and(|k| super::keys::same(&k, pressed))) else { return Ran::Gone };
    match item.act {
        Some(act) if item.enabled => {
            act(s, tx);
            Ran::Done(item.id)
        }
        _ => Ran::Off(item.title),
    }
}

/// The menu's keys off macOS, where there is no menu bar to take them: Ctrl+Q, Ctrl+W, Ctrl+N,
/// Ctrl+= and Ctrl++, Ctrl+-, Ctrl+0 and Ctrl+F do what their items do on a Mac. Control is the
/// primary modifier there (AltGr arrives as Control+Alt, which is left to the window), and a held
/// chord acts once. True when one ran.
#[cfg(not(target_os = "macos"))]
pub(super) fn run_ctrl_chord(s: &mut App, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if !ev.mods.cmd || tx.key_repeat() {
        return false;
    }
    let sheet = s.first_run_over_mail() || matches!(s.mail.overlay(), crate::mail::Overlay::Settings | crate::mail::Overlay::AddAccount { .. } | crate::mail::Overlay::DeleteLabel { .. } | crate::mail::Overlay::DeleteSender { .. } | crate::mail::Overlay::Rule { .. } | crate::mail::Overlay::Shortcuts | crate::mail::Overlay::ReceiptsExport);
    let looks = !sheet || (matches!(s.mail.overlay(), crate::mail::Overlay::AddAccount { .. }) && s.mail.directory().none());
    // Ctrl+Alt+0 resets text zoom (Ctrl+0 belongs to the 10th sidebar destination).
    if ev.mods.alt && !ev.mods.shift && ev.is_command('0') && looks {
        text_actual(s, tx);
        return true;
    }
    if ev.mods.alt {
        return false;
    }
    // Quit and Close Window stay on under a sheet, as their items do.
    if !ev.mods.shift && ev.is_command('q') {
        quit(s, tx);
        return true;
    }
    if !ev.mods.shift && ev.is_command('w') {
        close_window(s, tx);
        return true;
    }
    if !ev.mods.shift && ev.is_command('n') && !sheet && s.mail.commands().iter().any(|c| c.event == Event::Compose(Mode::New)) {
        new_message_item(s, tx);
        return true;
    }
    if (ev.is_command('=') || ev.is_command('+')) && looks {
        text_bigger(s, tx);
        return true;
    }
    if !ev.mods.shift && ev.is_command('-') && looks {
        text_smaller(s, tx);
        return true;
    }
    // Where the reader has Find the window's own keys run it (FindHere), as they do on a Mac;
    // otherwise this is the search place the item opens.
    if !ev.mods.shift && ev.is_command('f') && !sheet && !s.mail.commands().iter().any(|c| c.event == Event::FindHere) && s.mail.plain() {
        find_mail(s, tx);
        return true;
    }
    false
}

/// Builds the items again when the mail changed, and gives them to Rune when what they show did.
#[cfg_attr(not(target_os = "macos"), allow(unreachable_code))]
pub(super) fn sync(s: &mut App) {
    // Off macOS there is no menu bar to give these to: Rune's `set_menu` refuses, and each
    // change would report it on stderr. The window's Control chords are `run_ctrl_chord`'s.
    #[cfg(not(target_os = "macos"))]
    {
        let _ = s;
        return;
    }
    let key = Key { mail: s.mail.revisions(), composer_open: s.composer.draft.is_some(), accounts: s.accounts.revision, shown: s.native.shown(), full_screen: full_screen(s), typing: s.native.typing, keys_elsewhere: s.native.keys_elsewhere, nav_focus: s.native.nav_focus, printing: s.native.printing.is_some(), update: super::update_state(s) };
    if s.native.menu.built.as_ref() == Some(&key) {
        return;
    }
    let Some(handle) = s.native.handle.clone() else { return };
    let (items, places) = items(s);
    super::keys::owned(items.iter().filter_map(|i| i.key.as_deref().and_then(super::keys::parse)).collect());
    let shown: Vec<Shown> = items.iter().map(Item::shown).collect();
    dump(&items, &shown, &s.native.menu.shown);
    s.native.menu.places = places;
    if shown == s.native.menu.shown {
        s.native.menu.built = Some(key);
        return;
    }
    match handle.set_menu(items.into_iter().map(Item::native)) {
        Ok(()) => {
            super::keys::bar_set();
            s.native.menu.built = Some(key);
            s.native.menu.shown = shown;
        }
        // Before the window starts Rune can't take menus yet; the next poll tries again.
        Err(rune::MenuError::NotRunning) => {}
        Err(e) => {
            eprintln!("inbox: menu bar: {e}");
            s.native.menu.built = Some(key);
        }
    }
}

/// The window's title, in Mission Control and the Window menu: the mailbox on screen.
pub(super) fn title(s: &App) -> String {
    // The list's own name, word for word as its band shows it: one name everywhere.
    s.mail.title()
}

/// A place as the menu bar and the window title name it.
fn place_title(entry: &crate::mail::SwitchEntry) -> String {
    // One name everywhere: word for word as the sidebar and the band name the place ("All
    // inboxes", "Work inbox"), not title-cased into a second spelling.
    match (&entry.role, &entry.account) {
        (Some(crate::mail::dir::Role::Inbox), Some(_)) => format!("{} inbox", entry.label),
        _ => entry.label.clone(),
    }
}

fn items(s: &App) -> (Vec<Item>, Vec<MailScope>) {
    use Place::{App as AppMenu, Dock, Menu};
    let shown = s.native.shown();
    let commands = s.mail.commands();
    let find = |e: &Event| commands.iter().find(|c| c.event == *e).filter(|_| shown);
    // A keyed item: enabled when its key would act now, titled as the command it runs.
    // A sheet over the window (Settings, Add Account, the first run's): only what still makes
    // sense under it stays on (About, Settings…, Quit, the window's own items, and Edit's for
    // typing in its fields); everything that would act on the mail behind it is off.
    let sheet = s.first_run_over_mail() || matches!(s.mail.overlay(), crate::mail::Overlay::Settings | crate::mail::Overlay::AddAccount { .. } | crate::mail::Overlay::DeleteLabel { .. } | crate::mail::Overlay::DeleteSender { .. } | crate::mail::Overlay::Rule { .. } | crate::mail::Overlay::Shortcuts | crate::mail::Overlay::ReceiptsExport);
    let free = shown && !sheet;
    // The first run's page isn't over any mail: how the window looks is still the person's.
    let looks = !sheet || (matches!(s.mail.overlay(), crate::mail::Overlay::AddAccount { .. }) && s.mail.directory().none());
    let keyed = |i: usize| {
        let k = &KEYED[i];
        let found = keyed_command(s, &commands, i).filter(|_| shown);
        let command = found.map(|(c, _)| c);
        // Label…, Move to… and Remind Me… ask for something before they act.
        let asks = matches!(k.id, "label" | "move" | "remind");
        let title = command.map_or_else(|| w::title(k.title, asks), |c| w::title(&c.label, asks));
        // The drawer's item says which way it goes, as View's Show and Hide items do.
        let title = if i == SWITCH { if matches!(s.mail.overlay(), crate::mail::Overlay::Switcher { .. }) { "Hide Folders".to_owned() } else { "Show Folders".to_owned() } } else { title };
        let item = Item::new(Menu(k.menu), k.id, title, RUN_KEYED[i]).on(!sheet && command.is_some());
        // The key the command has now (the item's own unless the keymap moved it).
        let (key, shortcut) = match found {
            Some((_, key)) if key != k.key => (key, shortcut_of(key)),
            _ => (k.key, Some(k.shortcut.to_owned())),
        };
        // A key without ⌘ only while the item can act and no field has the keys: a field's
        // letters and Backspace never reach the menu (entry 2W5), and a disabled item never
        // holds a key another surface needs (the switcher's J and K).
        match shortcut {
            Some(sc) if key.primary || (command.is_some() && !s.native.keys_elsewhere) => item.key(sc),
            _ => item,
        }
    };
    let settings = s.mail.settings();
    let view = s.mail.view();
    let new_message = !sheet && commands.iter().any(|c| c.event == Event::Compose(Mode::New));
    let mut out = vec![
        // Crypt (the app menu). Rune puts these right after About, which winit made and
        // `inbox_mac::tidy_menus` hides in favour of this one.
        Item::new(AppMenu, "about", "About Aplos Mail", about),
    ];
    // A build that updates itself: Check for Updates…, or Restart to Update once one is ready.
    match super::update_state(s) {
        super::Update::Off => {}
        super::Update::Ready => out.push(Item::new(AppMenu, "update", w::title(w::RESTART_TO_UPDATE, false), update)),
        super::Update::Checking => out.push(Item::new(AppMenu, "update", w::title(w::CHECKING_FOR_UPDATES, false), update).on(false)),
        super::Update::Idle | super::Update::Current => out.push(Item::new(AppMenu, "update", w::title(w::CHECK_FOR_UPDATES, true), update)),
    }
    out.extend([
        Item::separator(AppMenu),
        Item::new(AppMenu, "settings", "Settings…", open_settings).key("mod+comma"),
        // ⌘Q through the window like any key, so what was typed just before is in its field when
        // the draft is saved; then the app quits. AppKit's own Quit (hidden, `tidy_menus`) stays
        // for the Dock, logout and shutdown.
        Item::new(AppMenu, "quit", "Quit Aplos Mail", quit).key("mod+q").after("terminate:"),
        // File
        Item::new(Menu("File"), "new-message", "New Message", new_message_item).key("mod+n").on(new_message),
        // The composer's own Attach (its button, ⇧⌘A), only while a message is being written.
        Item::new(Menu("File"), "attach-file", "Attach File…", attach_file).key("mod+shift+a").on(free && s.composer.draft.is_some()),
        Item::separator(Menu("File")),
        Item::new(Menu("File"), "close-window", "Close Window", close_window).key("mod+w").on(shown),
        // The message under the reader's cursor, or the open conversation, as the provider sent it.
        Item::new(Menu("File"), "save-original", "Save Original…", save_original).on(free && super::original::can(s)),
        Item::separator(Menu("File")),
        // The open conversation, on paper or as a PDF (the system's panel).
        // The reader's Print… (it waits for the messages' text first), as ⌘P and the command
        // menu run it; `Effect::Print` then shows the system's panel (native/print.rs).
        Item::new(Menu("File"), "print", "Print…", print_conversation).key("mod+p").on(!sheet && find(&Event::Print).is_some() && !super::print::busy(s)),
        // Folded messages print whole too (the reader's "Print all messages…").
        Item::new(Menu("File"), "print-all", "Print All Messages…", print_all).on(!sheet && find(&Event::PrintAll).is_some() && !super::print::busy(s)),
        // Edit: Undo and Redo of the app's own (Rune's hide behind them: `inbox_mac::tidy_menus`),
        // Rune's Cut, Copy, Paste and Select All, then Find: within the open conversation when
        // the reader has the keys, otherwise the search place.
        Item::new(Menu("Edit"), "undo", undo_title(s), undo).key("mod+z").after("redo:").on(shown && (s.native.typing || (!sheet && s.mail.can_undo()))),
        Item::new(Menu("Edit"), "redo", redo_title(s), redo).key("mod+shift+z").after("redo:").on(shown && (s.native.typing || (!sheet && s.mail.can_redo()))),
        Item::separator(Menu("Edit")).after("selectAll:"),
        Item::new(Menu("Edit"), "find", "Find…", find_mail).key("mod+f").after("selectAll:").on(free && (find(&Event::FindHere).is_some() || s.mail.plain())),
    ]);

    // View: the command menu, the one layout's own choices, full screen, text size and appearance.
    out.push(Item::new(Menu("View"), "command-menu", w::title(COMMAND_MENU_WORDS, true), command_menu).key("mod+k").on(free));
    out.push(Item::separator(Menu("View")));
    out.push(keyed(SIDEBAR));
    out.push(Item::new(Menu("View"), "bundles", "Bundles", toggle_bundles).checked(s.mail.bundles()).on(!sheet && s.mail.plain()));
    out.push(Item::separator(Menu("View")));
    // AppKit adds this itself only to a View menu that exists as the app launches.
    let full = if full_screen(s) { "Exit Full Screen" } else { "Enter Full Screen" };
    out.push(Item::new(Menu("View"), "full-screen", full, toggle_full_screen).key("ctrl+mod+f").on(shown));
    out.push(Item::separator(Menu("View")));
    let size = settings.text_size;
    let at = TextSize::ALL.iter().position(|t| *t == size).unwrap_or(1);
    out.push(Item::new(Menu("View"), "text-bigger", "Make Text Bigger", text_bigger).key("mod+plus").on(looks && at + 1 < TextSize::ALL.len()));
    out.push(Item::new(Menu("View"), "text-smaller", "Make Text Smaller", text_smaller).key("mod+minus").on(looks && at > 0));
    out.push(Item::new(Menu("View"), "text-actual", "Actual Size", text_actual).key("alt+mod+0").on(looks && size != TextSize::Default));
    out.push(Item::separator(Menu("View")));
    for a in Appearance::ALL {
        let title = match a {
            Appearance::System => "Match System Appearance",
            Appearance::Light => "Light Appearance",
            Appearance::Dark => "Dark Appearance",
        };
        out.push(Item::new(Menu("View"), format!("appearance-{}", a.name().to_lowercase()), title, appearance(a)).checked(settings.appearance == a).on(looks));
    }

    // Mailbox: the places the sidebar and the switcher list (labels and folders are a Switch
    // Mailbox… away), then moving through the list.
    let navigator = view.spec.scope == Scope::Navigator;
    let here = s.mail.route();
    let mut places = Vec::new();
    for entry in s.mail.switcher_entries().into_iter().filter(|e| e.role != Some(crate::mail::dir::Role::Other)).take(PLACES) {
        let title = place_title(&entry);
        let checked = navigator && here.stack.is_none() && (s.mail.plain() || !here.all) && here.scope == entry.scope;
        out.push(Item::new(Menu("Mailbox"), format!("place-{}", places.len()), title, GO_PLACE[places.len()]).on(free && navigator).checked(checked));
        places.push(entry.scope);
    }
    out.push(Item::separator(Menu("Mailbox")));
    out.push(keyed(SWITCH));
    // The frame agent's Event::CheckMail, by its key (⇧⌘N), as the command menu runs it.
    out.push(keyed(CHECK_MAIL));
    out.push(Item::separator(Menu("Mailbox")));
    out.push(keyed(NEXT));
    out.push(keyed(PREVIOUS));
    // The person's own Gmail labels (engine round 5, the frame agent's events): New Label… for
    // an account that can have one, Rename Label… and Delete Label… for the label under the
    // sidebar's cursor, else the label in view. Delete asks with its impact first (a sheet).
    // With no Gmail account (only folder accounts) there are no labels, and no label items
    // (round 18: "label" never names a folder).
    let labels_here = s.mail.directory().any_labels();
    let label = label_target(s);
    let new_label = new_label_event(s, &commands, label.as_ref());
    if labels_here {
        out.push(Item::separator(Menu("Mailbox")));
        out.push(Item::new(Menu("Mailbox"), "new-label", w::title(w::NEW_LABEL, true), new_label_item).on(free && new_label.is_some()));
        out.push(Item::new(Menu("Mailbox"), "rename-label", w::title(w::RENAME_LABEL, true), rename_label_item).on(free && label.is_some()));
        out.push(Item::new(Menu("Mailbox"), "delete-label", w::title(w::DELETE_LABEL, true), delete_label_item).on(free && label.is_some()));
    }

    // Message: what the cursor's conversation (or the open one) allows.
    for i in [REPLY, REPLY_ALL, FORWARD, SEND, SEND_DONE] {
        out.push(keyed(i));
    }
    out.push(Item::new(Menu("Message"), "discard-draft", w::title(w::DISCARD_DRAFT, false), discard_draft).on(!sheet && find(&Event::DiscardDraft).is_some()));
    out.push(Item::separator(Menu("Message")));
    // The open conversation's messages.
    for i in [NEXT_MESSAGE, PREVIOUS_MESSAGE, FIRST_NEW, NEWEST, FOLD, QUOTED, DETAILS, COPY_SENDER] {
        out.push(keyed(i));
    }
    // Only while the conversation offers it (a message with a List-Unsubscribe the person hasn't
    // used yet); ⌘U, as in the command menu.
    let unsubscribe = commands.iter().any(|c| matches!(c.event, Event::Unsubscribe(_))) && shown;
    out.push(Item::new(Menu("Message"), "unsubscribe", w::title(w::UNSUBSCRIBE, false), unsubscribe_item).key("mod+u").on(!sheet && unsubscribe));
    out.push(Item::separator(Menu("Message")));
    for i in [ARCHIVE, UNARCHIVE, REMIND, DELETE, SPAM, LABEL, MOVE] {
        if i != LABEL || labels_here {
            out.push(keyed(i));
        }
    }
    out.push(Item::separator(Menu("Message")));
    out.push(keyed(STAR));
    out.push(keyed(READ));
    out.push(Item::separator(Menu("Message")));
    let plain = find(&Event::TogglePlain);
    let plain_title = plain.map_or_else(|| w::title(w::SHOW_PLAIN, false), |c| w::title(&c.label, false));
    out.push(Item::new(Menu("Message"), "plain", plain_title, toggle_plain).on(!sheet && plain.is_some()));
    out.push(Item::new(Menu("Message"), "open-in-browser", w::title(w::OPEN_IN_BROWSER, false), open_in_browser).on(!sheet && find(&Event::OpenInBrowser).is_some()));

    // Window: Rune's Minimize ⌘M, then these; AppKit lists the window after them.
    out.push(Item::new(Menu("Window"), "zoom", "Zoom", zoom).after("performMiniaturize:").on(shown));
    out.push(Item::separator(Menu("Window")));
    out.push(Item::new(Menu("Window"), "bring-all-to-front", "Bring All to Front", bring_all_to_front));

    // Help: the keyboard shortcuts sheet, then links to open a public GitHub issue on
    // notkainoa/crypt. AppKit adds its search field to a menu named Help.
    out.push(keyed(SHORTCUTS));
    out.push(Item::separator(Menu("Help")));
    out.push(Item::new(Menu("Help"), "send-feedback", w::title(w::SEND_FEEDBACK, true), send_feedback));
    out.push(Item::new(Menu("Help"), "report-issue", w::title(w::REPORT_ISSUE_ON_GITHUB, true), report_issue));

    // The Dock icon's menu.
    out.push(Item::new(Dock, "dock-new-message", "New Message", new_message_item).on(new_message));
    // Under Forward, while the command menu offers it.
    out.push(Item::new(Menu("Message"), "forward-attachment", w::title(w::FORWARD_ATTACHMENT, false), forward_attachment).after("forward").on(!sheet && find(&Event::ForwardAttachment).is_some()));
    (out, places)
}

/// Sends an event to the mail, as a key or a click on the window would.
fn mail(s: &mut App, tx: &mut Tx, event: Event) {
    s.send(event, tx);
}

fn about(s: &mut App, _: &mut Tx) {
    if s.native.headless {
        return;
    }
    // "Version 0.1.0 Beta (1234)": the whole line as the application version (`about_version`),
    // and an empty build version so AppKit adds no parentheses of its own.
    inbox_mac::about("Aplos Mail", &super::about_version(), "");
}

/// "Undo Archive": what Z takes back next, by its notice's words; "Undo" in a text field.
fn undo_title(s: &App) -> String {
    if s.native.typing {
        return "Undo".to_owned();
    }
    // Each undoable action carries its own verb (Mail::undo_verb).
    s.mail.undo_verb().map_or_else(|| "Undo".to_owned(), |w| format!("Undo {w}"))
}

/// "Redo Archive": what Shift-Z does again next; "Redo" in a text field.
fn redo_title(s: &App) -> String {
    if s.native.typing {
        return "Redo".to_owned();
    }
    s.mail.redo_verb().map_or_else(|| "Redo".to_owned(), |w| format!("Redo {w}"))
}

/// Edit › Undo: the key's own path, so a text field undoes its typing and the window the
/// session's last mail action; picked with the mouse it presses ⌘Z for the window.
fn undo(s: &mut App, tx: &mut Tx) {
    if (s.native.headless || !inbox_mac::press_command_key('z', 0x06, false)) && s.mail.can_undo() && !s.native.typing {
        mail(s, tx, Event::Undo);
    }
}

/// Edit › Redo: the key's own path, as Undo: a text field's redo, else the session's (Shift-Z
/// does the last undone mail action again).
fn redo(s: &mut App, tx: &mut Tx) {
    if (s.native.headless || !inbox_mac::press_command_key('z', 0x06, true)) && s.mail.can_redo() && !s.native.typing {
        mail(s, tx, Event::Redo);
    }
}

/// Inbox › Quit Inbox: the message being written is saved (and the engine's answer waited
/// for), then the app quits (`on_quit` stops the engine).
///
/// When the engine couldn't keep the draft (a full disk), the person is asked first: keep
/// writing (the next edit saves again), or quit without what was typed since the last save.
pub(super) fn quit(s: &mut App, tx: &mut Tx) {
    if !s.save_writing(Some(std::time::Duration::from_secs(1))) && !s.native.headless {
        // The system's alert: AppKit's on a Mac, the platform's elsewhere.
        #[cfg(target_os = "macos")]
        let ask = inbox_mac::ask;
        #[cfg(not(target_os = "macos"))]
        let ask = inbox_platform::ask;
        let chosen = ask(
            "Your draft couldn't be saved.",
            "There may not be enough space on the disk. Free some space and quit again, or quit now and lose what you typed since it was last saved.",
            &["Keep Writing", "Quit Anyway"],
        );
        // Where the platform has no modal alert (Linux, None), let quit proceed (on_quit writes unsaved-draft.json).
        #[cfg(target_os = "macos")]
        if chosen != Some(1) {
            return;
        }
        #[cfg(not(target_os = "macos"))]
        if chosen == Some(0) {
            return;
        }
    }
    tx.quit();
}

fn discard_draft(s: &mut App, tx: &mut Tx) {
    mail(s, tx, Event::DiscardDraft);
}

fn toggle_bundles(s: &mut App, tx: &mut Tx) {
    let on = !s.mail.bundles();
    mail(s, tx, Event::SetBundles(on));
}

fn text_step(s: &mut App, tx: &mut Tx, by: isize) {
    let at = TextSize::ALL.iter().position(|t| *t == s.mail.settings().text_size).unwrap_or(1) as isize;
    let to = (at + by).clamp(0, TextSize::ALL.len() as isize - 1) as usize;
    mail(s, tx, Event::SetTextSize(TextSize::ALL[to]));
}

fn text_bigger(s: &mut App, tx: &mut Tx) {
    text_step(s, tx, 1);
}

fn text_smaller(s: &mut App, tx: &mut Tx) {
    text_step(s, tx, -1);
}

fn text_actual(s: &mut App, tx: &mut Tx) {
    mail(s, tx, Event::SetTextSize(TextSize::Default));
}

/// "603d8f2" for a full commit, "603d8f2-dirty" for a build with changes.
pub(super) fn short_commit(commit: &str) -> String {
    let (hash, rest) = commit.split_once('-').unwrap_or((commit, ""));
    let short: String = hash.chars().take(7).collect();
    if rest.is_empty() { short } else { format!("{short}-{rest}") }
}

fn open_settings(s: &mut App, tx: &mut Tx) {
    s.native.show();
    if *s.mail.overlay() != crate::mail::Overlay::Settings {
        mail(s, tx, Event::OpenSettings);
    }
}

fn new_message_item(s: &mut App, tx: &mut Tx) {
    s.native.show();
    mail(s, tx, Event::Compose(Mode::New));
}

fn print_all(s: &mut App, tx: &mut Tx) {
    mail(s, tx, Event::PrintAll);
}

fn print_conversation(s: &mut App, tx: &mut Tx) {
    mail(s, tx, Event::Print);
}

/// One of the person's own Gmail labels the label items act on: the sidebar row with the keys,
/// else the mailbox in view. (account, label id, whole name).
fn label_target(s: &App) -> Option<(String, String, String)> {
    let dir = s.mail.directory();
    let own = |scope: &MailScope| -> Option<(String, String, String)> {
        let MailScope::Mailbox(id) = scope else { return None };
        let b = dir.mailbox(id)?;
        let a = dir.account(&b.account)?;
        let gmail = a.info.kind == "google" && !crate::mail::dir::Rights::of(a).read_only();
        (gmail && crate::mail::dir::Role::of(&b.role) == crate::mail::dir::Role::Other).then(|| (b.account.clone(), b.id.clone(), b.name.clone()))
    };
    let focused = s.native.nav_focus.and_then(|n| s.mail.switcher_entries().into_iter().nth(n)).map(|e| e.scope);
    match focused {
        Some(scope) => own(&scope),
        None => own(&s.mail.route().scope),
    }
}

/// New Label…'s event: in the label's account, else the command list's, else (a place that
/// spans the accounts, as Sent or Spam) the first Gmail account that can take a label.
fn new_label_event(s: &App, commands: &[crate::mail::commands::Command], label: Option<&(String, String, String)>) -> Option<Event> {
    if let Some((account, ..)) = label {
        return Some(Event::LabelNew(account.clone()));
    }
    if let Some(e) = commands.iter().map(|c| c.event.clone()).find(|e| matches!(e, Event::LabelNew(_))) {
        return Some(e);
    }
    let dir = s.mail.directory();
    dir.accounts.iter().find(|a| a.info.kind == "google" && !crate::mail::dir::Rights::of(a).read_only()).map(|a| Event::LabelNew(a.info.id.clone()))
}

fn new_label_item(s: &mut App, tx: &mut Tx) {
    let event = new_label_event(s, &s.mail.commands(), label_target(s).as_ref());
    if let Some(e) = event {
        s.native.show();
        mail(s, tx, e);
    }
}

fn rename_label_item(s: &mut App, tx: &mut Tx) {
    if let Some((account, label, name)) = label_target(s) {
        s.native.show();
        mail(s, tx, Event::LabelRenameAsk { account, label, name });
    }
}

fn delete_label_item(s: &mut App, tx: &mut Tx) {
    if let Some((account, label, name)) = label_target(s) {
        s.native.show();
        mail(s, tx, Event::LabelDeleteAsk { account, label, name });
    }
}

fn save_original(s: &mut App, tx: &mut Tx) {
    super::original::start(s, tx);
}

fn attach_file(s: &mut App, tx: &mut Tx) {
    if s.composer.draft.is_some() {
        crate::parts::compose::attach_dialog::<App>(s, tx);
    }
}

fn close_window(_: &mut App, tx: &mut Tx) {
    tx.close_window();
}

/// Find within the conversation when the reader has the keys (the reader's FindHere, offered
/// only then), otherwise the search place.
fn find_mail(s: &mut App, tx: &mut Tx) {
    s.native.show();
    let here = s.mail.commands().iter().any(|c| c.event == Event::FindHere);
    mail(s, tx, if here { Event::FindHere } else { Event::FindOpen });
}

/// The message the command menu would unsubscribe from (the newest offering it).
fn unsubscribe_item(s: &mut App, tx: &mut Tx) {
    let event = s.mail.commands().into_iter().map(|c| c.event).find(|e| matches!(e, Event::Unsubscribe(_)));
    if let Some(event) = event {
        mail(s, tx, event);
    }
}

fn appearance(a: Appearance) -> Act {
    match a {
        Appearance::System => |s, tx| mail(s, tx, Event::SetAppearance(Appearance::System)),
        Appearance::Light => |s, tx| mail(s, tx, Event::SetAppearance(Appearance::Light)),
        Appearance::Dark => |s, tx| mail(s, tx, Event::SetAppearance(Appearance::Dark)),
    }
}

/// The place items: menu actions are plain functions, so each slot has its own.
const GO_PLACE: [Act; PLACES] = [
    go_place::<0>,
    go_place::<1>,
    go_place::<2>,
    go_place::<3>,
    go_place::<4>,
    go_place::<5>,
    go_place::<6>,
    go_place::<7>,
    go_place::<8>,
    go_place::<9>,
    go_place::<10>,
    go_place::<11>,
    go_place::<12>,
    go_place::<13>,
    go_place::<14>,
    go_place::<15>,
];

fn go_place<const N: usize>(s: &mut App, tx: &mut Tx) {
    if let Some(scope) = s.native.menu.places.get(N).cloned() {
        mail(s, tx, Event::SetScope(scope));
    }
}

fn toggle_plain(s: &mut App, tx: &mut Tx) {
    mail(s, tx, Event::TogglePlain);
}

fn open_in_browser(s: &mut App, tx: &mut Tx) {
    mail(s, tx, Event::OpenInBrowser);
}

/// Whether the window is in full screen (never in a headless run).
fn full_screen(s: &App) -> bool {
    !s.native.headless && rune_mac::is_full_screen()
}

fn toggle_full_screen(_: &mut App, tx: &mut Tx) {
    tx.toggle_full_screen();
}

fn zoom(_: &mut App, tx: &mut Tx) {
    tx.toggle_maximized();
}

fn bring_all_to_front(s: &mut App, _: &mut Tx) {
    s.native.show();
    if !s.native.headless {
        inbox_mac::bring_all_to_front();
    }
}

fn forward_attachment(s: &mut App, tx: &mut Tx) {
    mail(s, tx, Event::ForwardAttachment);
}

/// The app menu's Check for Updates… or Restart to Update.
fn update(s: &mut App, tx: &mut Tx) {
    super::update_now(s, tx);
}

/// View › Command Menu…: ⌘K's menu, as the key opens it.
fn command_menu(s: &mut App, tx: &mut Tx) {
    s.native.show();
    if !matches!(s.mail.overlay(), crate::mail::Overlay::Commands { .. }) {
        mail(s, tx, Event::ToggleCommands);
    }
}

/// Help › Send Feedback on Public GitHub….
fn send_feedback(s: &mut App, tx: &mut Tx) {
    super::feedback(s, tx);
}

/// Help › Report an Issue on Public GitHub….
fn report_issue(s: &mut App, tx: &mut Tx) {
    super::report_issue(s, tx);
}

/// The command menu's item name (title case in the menu).
const COMMAND_MENU_WORDS: &str = "Command menu";

/// A debug build's look at the menu bar a headless run can't draw: INBOX_TEST_MENU=path writes
/// every item (menu, title, key, on/off, check) there whenever what the menus show changes.
fn dump(items: &[Item], shown: &[Shown], last: &[Shown]) {
    if !cfg!(debug_assertions) || shown == last {
        return;
    }
    static DUMPED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let Some(path) = inbox_api::lab_var!("INBOX_TEST_MENU").ok().filter(|p| !p.is_empty()) else { return };
    let mut out = String::new();
    for (item, seen) in items.iter().zip(shown) {
        let menu = match item.place {
            Place::App => "Aplos Mail",
            Place::Menu(name) => name,
            Place::Dock => "Dock",
        };
        if item.act.is_none() {
            out.push_str(&format!("{menu}\t---\n"));
            continue;
        }
        out.push_str(&format!("{menu}\t{}\t{}\t{}\t{}\t{}\n", seen.id, seen.title, seen.key.as_deref().unwrap_or(""), if seen.enabled { "on" } else { "off" }, if seen.checked { "checked" } else { "" }));
    }
    if let Ok(mut was) = DUMPED.lock()
        && *was != out
    {
        let _written = std::fs::write(path, &out);
        *was = out;
    }
}
