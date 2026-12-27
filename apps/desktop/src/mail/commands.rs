//! Every action and its shortcut, in one list: the keyboard and the command menu both read it,
//! so a shortcut the menu shows is a shortcut that works. Actions an account refuses (a
//! read-only account's read, star, archive and delete) aren't offered, by key or menu.

use inbox_core::views::{NavigatorRule, Presentation, Scope};
use inbox_core::{Accent, COMMAND_MENU, Group, Hotkey, Key, MailScope, TextSize};

use super::{Event, Item, Mail, Overlay, Reply, Selection};
use crate::parts::rows::action_pill;
use crate::words as w;

const fn ch(c: char) -> Hotkey {
    Hotkey::plain(Key::Char(c))
}

const OPEN: &[Hotkey] = &[Hotkey::plain(Key::Enter), ch('o')];
const REPLY: &[Hotkey] = &[ch('r')];
const REPLY_ALL: &[Hotkey] = &[ch('a')];
/// In an open conversation Return answers everyone.
const REPLY_ALL_HERE: &[Hotkey] = &[Hotkey::plain(Key::Enter), ch('a')];
const FORWARD: &[Hotkey] = &[ch('f')];
/// Draft with OpenCode (write.rs), in the reader and the composer alike.
const WRITE: &[Hotkey] = &[Hotkey::primary(Key::Char('j'))];
/// Reply chips (parts/chips.rs): one key each for the two inline pills, in order.
const CHIPS: [&[Hotkey]; 2] = [&[ch('1')], &[ch('2')]];
const NEW_MESSAGE: &[Hotkey] = &[ch('c')];
const SEND: &[Hotkey] = &[Hotkey::primary(Key::Enter)];
const SEND_DONE: &[Hotkey] = &[Hotkey { key: Key::Enter, shift: true, primary: true }];
const ARCHIVE: &[Hotkey] = &[ch('e')];
const UNARCHIVE: &[Hotkey] = &[Hotkey::shift(Key::Char('e'))];
/// Superhuman's key and Gmail's. One of them is the person's (keybindings.rs); the other stays a
/// command here, so that it's answered (`remind_by`) and the word typed after it goes nowhere.
const REMIND: &[Hotkey] = &[ch('h'), ch('b')];
const SPAM: &[Hotkey] = &[ch('!')];
/// In Spam the same key takes it back out, as moving back to the inbox does.
const NOT_SPAM: &[Hotkey] = &[ch('!'), Hotkey::shift(Key::Char('e'))];
const DELETE: &[Hotkey] = &[ch('#'), Hotkey::plain(Key::Delete), Hotkey::plain(Key::Backspace)];
const STAR: &[Hotkey] = &[ch('s')];
/// U alone: ⇧U is Superhuman's Unread filter (FILTER_UNREAD).
const READ: &[Hotkey] = &[ch('u')];
const UNDO: &[Hotkey] = &[ch('z'), Hotkey::primary(Key::Char('z'))];
const REDO: &[Hotkey] = &[Hotkey { key: Key::Char('z'), shift: true, primary: false }, Hotkey { key: Key::Char('z'), shift: true, primary: true }];
const NEXT: &[Hotkey] = &[ch('j'), Hotkey::plain(Key::Down)];
const PREVIOUS: &[Hotkey] = &[ch('k'), Hotkey::plain(Key::Up)];
const BACK: &[Hotkey] = &[Hotkey::plain(Key::Escape)];
// The list takes these itself (parts/list.rs): Tab elsewhere moves the keyboard's focus.
const NEXT_TAB: &[Hotkey] = &[Hotkey::plain(Key::Tab)];
const PREVIOUS_TAB: &[Hotkey] = &[Hotkey::shift(Key::Tab)];
const SETTINGS: &[Hotkey] = &[Hotkey::primary(Key::Char(','))];
/// G starts a pair: the letter after it says where to go (`place_key`).
const GO: Hotkey = ch('g');
/// The folders' drawer, from the list.
const FOLDERS: &[Hotkey] = &[Hotkey::plain(Key::Left)];
pub(crate) const SIDEBAR: &[Hotkey] = &[Hotkey::primary(Key::Char('\\'))];
const LABEL: &[Hotkey] = &[ch('l')];
const FIND: &[Hotkey] = &[ch('/')];
const MOVE: &[Hotkey] = &[ch('v')];
/// A folder account's conversation has no labels: L files it too, as V does (round 18: "Move
/// to…" and no "Label" for these accounts); the menu shows V.
const MOVE_OR_LABEL: &[Hotkey] = &[ch('v'), ch('l')];
// The composer's own key for it (⌥⌘C there too); the menu shows this one.
const ADD_CC: &[Hotkey] = &[Hotkey { key: Key::Char('c'), shift: true, primary: true }];
// Picking several conversations (mail/pick.rs).
const EXTEND_DOWN: &[Hotkey] = &[Hotkey::shift(Key::Char('j')), Hotkey::shift(Key::Down)];
const EXTEND_UP: &[Hotkey] = &[Hotkey::shift(Key::Char('k')), Hotkey::shift(Key::Up)];
/// ⌘A, and ⌘⇧A as in Superhuman.
const SELECT_ALL: &[Hotkey] = &[Hotkey::primary(Key::Char('a')), Hotkey { key: Key::Char('a'), shift: true, primary: true }];
/// The list's first and last conversation (Superhuman's Jump to Top / Bottom).
const FIRST: &[Hotkey] = &[Hotkey::primary(Key::Up)];
const LAST: &[Hotkey] = &[Hotkey::primary(Key::Down)];
const CLEAR_PICKS: &[Hotkey] = &[Hotkey::plain(Key::Escape)];
const CHECK_MAIL: &[Hotkey] = &[Hotkey { key: Key::Char('n'), shift: true, primary: true }];
// Reading a conversation by keys (the reader's).
const NEXT_MESSAGE: &[Hotkey] = &[ch('n')];
const PREVIOUS_MESSAGE: &[Hotkey] = &[ch('p')];
/// ⇧O as in Superhuman: every message of the conversation shown, or (all shown) folded.
const ALL_MESSAGES: &[Hotkey] = &[Hotkey::shift(Key::Char('o'))];
const MESSAGE_DETAILS: &[Hotkey] = &[ch('i')];
const QUOTED_TEXT: &[Hotkey] = &[ch('q')];
const COPY_SENDER: &[Hotkey] = &[Hotkey::shift(Key::Char('c'))];
/// ⌘P is the Mac menu's File > Print… there (an offscreen web view and the system's print
/// panel); elsewhere the command takes it, printing through the browser.
#[cfg(not(target_os = "macos"))]
const PRINT: &[Hotkey] = &[Hotkey::primary(Key::Char('p'))];
#[cfg(target_os = "macos")]
const PRINT: &[Hotkey] = &[];
const FIRST_NEW: &[Hotkey] = &[Hotkey::shift(Key::Char('n'))];
const NEWEST: &[Hotkey] = &[Hotkey::shift(Key::Char('l'))];
/// "?" types as itself (Shift-/ on a US layout), as "#" and "!" do.
const SHORTCUTS: &[Hotkey] = &[ch('?')];
/// ⇧M as in Superhuman.
const MUTE: &[Hotkey] = &[Hotkey::shift(Key::Char('m'))];
/// Y as in Superhuman: the label in view comes off.
const REMOVE_LABEL: &[Hotkey] = &[ch('y')];
/// Superhuman's filters: search's own Unread and Starred on the place in view (`Event::Filter`).
const FILTER_UNREAD: &[Hotkey] = &[Hotkey::shift(Key::Char('u'))];
const FILTER_STARRED: &[Hotkey] = &[Hotkey::shift(Key::Char('s'))];

/// The newest fresh sign-in's code, and its link (mail/signin.rs). While writing these are the
/// composer's Add Cc and To, so they're offered only outside it.
pub(crate) const SIGNIN_COPY: &[Hotkey] = &[Hotkey { key: Key::Char('c'), shift: true, primary: true }];
pub(crate) const SIGNIN_OPEN: &[Hotkey] = &[Hotkey { key: Key::Char('o'), shift: true, primary: true }];

/// Every single-letter command, whether or not it can run where the keys are: the keyboard
/// tells a refused command (its letters after it mustn't act) from a letter that's no command.
const LETTERS: &[&[Hotkey]] = &[OPEN, REPLY, REPLY_ALL, FORWARD, NEW_MESSAGE, ARCHIVE, DELETE, STAR, READ, UNDO, REDO, NEXT, PREVIOUS, BACK, UNARCHIVE, REMIND, SPAM, LABEL, FIND, MOVE, NEXT_MESSAGE, PREVIOUS_MESSAGE, MESSAGE_DETAILS, QUOTED_TEXT, COPY_SENDER, SHORTCUTS, MUTE, REMOVE_LABEL, FILTER_UNREAD, FILTER_STARRED, ALL_MESSAGES];

/// Whether this is the key that presses the main button of the row the keys are on.
pub(crate) fn is_row_action(key: Hotkey) -> bool {
    kb("row_action").contains(&key)
}

/// Resolve the active customizable shortcuts for a canonical command ID from `keys.json`.
fn kb(id: &str) -> Vec<Hotkey> {
    crate::keybindings::keys_for(id)
}

/// Whether `key` is a single-letter command somewhere (not a ⌘ chord, not a named key).
pub fn is_letter_command(key: Hotkey) -> bool {
    key == GO
        || crate::keybindings::is_letter_command(key)
        || !key.primary && matches!(key.key, Key::Char(_)) && LETTERS.iter().any(|keys| keys.contains(&key))
        || !key.primary && crate::contributed::is_key(key)
}

/// Why a letter command that opens a field (a menu with words to type) can't run here, in one
/// line; None for the rest, which are refused quietly.
pub fn refused_why(key: Hotkey, anything: bool) -> Option<&'static str> {
    if key.primary {
        return None;
    }
    Some(match key.key {
        Key::Char('l') if !anything => "Pick a conversation to label first.",
        Key::Char('v') if !anything => "Pick a conversation to move first.",
        Key::Char('v') => "This conversation can't be moved from here.",
        Key::Char('h' | 'b') if !anything => "Pick a conversation to be reminded of first.",
        Key::Char('h' | 'b') => "A reminder can't be set on this conversation from here.",
        Key::Char('r' | 'a') if !anything => "Pick a conversation to reply to first.",
        Key::Char('f') if !anything => "Pick a conversation to forward first.",
        // Offered only where the account can send: here it can't, and the reason is the same.
        Key::Char('r' | 'a' | 'f') => crate::compose::CANT_SEND,
        // No account can send yet (C isn't offered then): why, and where to change it.
        Key::Char('c') => crate::words::NO_ACCOUNT_SENDS,
        _ => return None,
    })
}

/// H or B where a reminder can be set, when it isn't the person's key for one: which key is.
pub fn remind_by(keys: &[Hotkey]) -> String {
    keys.first().map_or_else(|| crate::words::REMIND_BY_MENU.to_owned(), |k| crate::words::remind_by(&crate::keys::label(k)))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub group: Group,
    pub label: String,
    pub event: Event,
    /// Keys that run it; the first is the one the menu shows.
    pub keys: Vec<Hotkey>,
    /// Two keys one after the other that run it, as they're shown ("G I").
    pub chord: Option<&'static str>,
    /// Some for a choice among several: whether it's the current one.
    pub checked: Option<bool>,
}

const NO_KEYS: &[Hotkey] = &[];
const DISCARD: &[Hotkey] = &[Hotkey { key: Key::Char(','), shift: true, primary: true }];

fn cmd(group: Group, label: impl Into<String>, event: Event, keys: impl Into<Vec<Hotkey>>) -> Command {
    Command { group, label: label.into(), event, keys: keys.into(), chord: None, checked: None }
}

fn choice(group: Group, label: impl Into<String>, event: Event, checked: bool) -> Command {
    Command { group, label: label.into(), event, keys: Vec::new(), chord: None, checked: Some(checked) }
}

/// The letter after G that goes to a place, by its role in the directory.
pub fn place_key(role: super::dir::Role) -> Option<char> {
    use super::dir::Role as R;
    Some(match role {
        R::Inbox => 'i',
        R::Starred => 's',
        R::Drafts => 'd',
        R::Sent => 't',
        R::All | R::Archive => 'e',
        R::Junk => '!',
        R::Trash => '#',
        R::Other => return None,
    })
}

/// Static `⌘1`..`⌘0` (macOS) or `Ctrl+1`..`Ctrl+0` (other) chord label for a numbered left-sidebar row.
pub fn primary_digit_chord(digit: char) -> Option<&'static str> {
    if crate::keys::mac() {
        Some(match digit {
            '1' => "⌘1",
            '2' => "⌘2",
            '3' => "⌘3",
            '4' => "⌘4",
            '5' => "⌘5",
            '6' => "⌘6",
            '7' => "⌘7",
            '8' => "⌘8",
            '9' => "⌘9",
            '0' => "⌘0",
            _ => return None,
        })
    } else {
        Some(match digit {
            '1' => "Ctrl+1",
            '2' => "Ctrl+2",
            '3' => "Ctrl+3",
            '4' => "Ctrl+4",
            '5' => "Ctrl+5",
            '6' => "Ctrl+6",
            '7' => "Ctrl+7",
            '8' => "Ctrl+8",
            '9' => "Ctrl+9",
            '0' => "Ctrl+0",
            _ => return None,
        })
    }
}

/// Static `⌥⌘1`..`⌥⌘9` (macOS) or `Ctrl+Alt+1`..`Ctrl+Alt+9` (other) chord label for account switching.
pub fn opt_primary_digit_chord(digit: char) -> Option<&'static str> {
    if crate::keys::mac() {
        Some(match digit {
            '1' => "⌥⌘1",
            '2' => "⌥⌘2",
            '3' => "⌥⌘3",
            '4' => "⌥⌘4",
            '5' => "⌥⌘5",
            '6' => "⌥⌘6",
            '7' => "⌥⌘7",
            '8' => "⌥⌘8",
            '9' => "⌥⌘9",
            _ => return None,
        })
    } else {
        Some(match digit {
            '1' => "Ctrl+Alt+1",
            '2' => "Ctrl+Alt+2",
            '3' => "Ctrl+Alt+3",
            '4' => "Ctrl+Alt+4",
            '5' => "Ctrl+Alt+5",
            '6' => "Ctrl+Alt+6",
            '7' => "Ctrl+Alt+7",
            '8' => "Ctrl+Alt+8",
            '9' => "Ctrl+Alt+9",
            _ => return None,
        })
    }
}

/// Splits a command chord string into individual keycap tokens:
/// - `"⌘1"` -> `["⌘", "1"]`
/// - `"⌥⌘1"` -> `["⌥", "⌘", "1"]`
/// - `"Ctrl+1"` -> `["Ctrl", "1"]`
/// - `"Ctrl+Alt+1"` -> `["Ctrl", "Alt", "1"]`
/// - `"G ;"` -> `["G", ";"]`
pub fn chord_caps(chord: &str) -> Vec<String> {
    if chord.contains(' ') {
        return chord.split(' ').filter(|p| !p.is_empty()).map(str::to_owned).collect();
    }
    if chord.len() > 1 && chord.contains('+') {
        return chord.split('+').filter(|p| !p.is_empty()).map(str::to_owned).collect();
    }
    let mut caps = Vec::new();
    let mut rest = chord;
    while let Some(c) = rest.chars().next().filter(|c| matches!(c, '⌘' | '⇧' | '⌥' | '⌃')).filter(|_| rest.chars().count() > 1) {
        caps.push(c.to_string());
        rest = &rest[c.len_utf8()..];
    }
    if !rest.is_empty() {
        caps.push(rest.to_owned());
    }
    caps
}

/// The pair as it's shown.
pub fn place_chord(key: char) -> &'static str {
    match key {
        'i' => "G I",
        's' => "G S",
        'd' => "G D",
        't' => "G T",
        'e' => "G E",
        '!' => "G !",
        '#' => "G #",
        'h' => "G H",
        'l' => "G L",
        'o' => "G O",
        ';' => "G ;",
        _ => "",
    }
}

/// What has been typed where the commands are to show. Some are too many to list unasked (every
/// mailbox, every label), so they are offered once there are words to find them by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typed {
    /// Nothing: the empty menu, and what the keys do.
    Nothing,
    /// Words in the command menu, where "Label…" and "Move to…" give way to the names themselves.
    InMenu,
    /// Words in the box at the top, whose few rows keep those two: they lead to the whole list.
    InBox,
}

pub(super) fn build(s: &Mail) -> Vec<Command> {
    build_for(s, if s.command_query().is_empty() { Typed::Nothing } else { Typed::InMenu })
}

/// The commands there are now, for a place where `typed` is what the person has typed.
pub fn build_for(s: &Mail, typed: Typed) -> Vec<Command> {
    use Group::*;
    let view = s.view();
    let spec = view.spec;
    let mut out = Vec::new();
    // The attachment browser's own, first: they take the keys while it has them (browse.rs).
    out.extend(super::browse::commands(s));
    // Cleanup on screen: its own for the cursor's sender, and nothing done to the list behind it.
    if s.cleaning() {
        return clean_commands(s);
    }
    if s.screening() {
        return screen_commands(s);
    }
    if s.reading_places() {
        return reading_commands(s);
    }
    if s.suggesting() {
        return suggest_commands(s);
    }
    // Drafts lists the drafts themselves: open one, delete one (the app's own), move.
    if s.in_drafts()
        && s.list_shown()
        && !s.browsing()
        && s.finder().is_none()
        && let Some(d) = s.draft_rows().get(s.draft_at())
    {
        out.push(cmd(Conversation, "Open draft", Event::OpenCursor, OPEN));
        if d.local {
            out.push(cmd(Conversation, "Delete draft", Event::Delete, DELETE));
        }
    }
    // Scheduled lists the scheduled messages: Return opens the cursor's.
    if s.in_scheduled() && !s.composing_new() && !s.browsing() && s.finder().is_none() && !s.sched_open() && !s.scheduled().is_empty() {
        out.push(cmd(Conversation, w::OPEN, Event::OpenCursor, kb("open")));
    }
    // Label… or Move to… for an unpicked row (a right-click while others are picked): that row's
    // labels and rights, not the cursor's.
    // A new message covers the list: nothing is done to the row behind it. So does the
    // attachment browser.
    let covered = s.composing_new() || s.browsing();
    // The row's sign-in button, which the sign-ins' own commands below may offer already.
    let mut sign_in = None;
    // The link under the pointer or with the keys as the menu opened: Copy link and Open link
    // first; else Copy link… for one of the message's (mail/links.rs).
    if !covered {
        super::links::commands(s, &mut out);
    }
    // With mail picked, the keys and the menu are the picks': on a sender's row too, where they were the
    // sender's, and Delete took mail nobody had picked.
    let on = s.alone_target().map(|k| Item::Thread(k.clone())).or_else(|| s.cursor()).map(|item| match item {
        Item::Sender(_) if s.picking() => s.picked().iter().find(|k| s.summary(k).is_some()).map_or(item, |k| Item::Thread(k.clone())),
        _ => item,
    });
    match on.filter(|_| !covered && !(s.in_drafts() && s.finder().is_none() && s.list_shown())) {
        Some(Item::Thread(key)) => {
            if let Some(t) = s.summary(&key) {
                let rights = s.rights(&key);
                if !matches!(s.selection(), Selection::Reading { .. }) {
                    out.push(cmd(Conversation, w::OPEN, Event::OpenCursor, OPEN));
                }
                // Writing from an account that can't send isn't offered (a read-only Google
                // account offers it, and asks to allow changes).
                // Not while several are picked: a reply is to one (R says why: 4R1).
                if !s.picking() && !matches!(s.reply(), Reply::Open { thread } if *thread == key) && crate::compose::can_compose(s.directory(), &key.account) != crate::compose::Can::No {
                    out.push(cmd(Conversation, w::REPLY, Event::Compose(crate::compose::Mode::Reply), kb("reply")));
                    out.push(cmd(Conversation, w::REPLY_ALL, Event::Compose(crate::compose::Mode::ReplyAll), if matches!(s.selection(), Selection::Reading { .. }) && *s.reply() == Reply::Closed { let mut v = vec![Hotkey::plain(Key::Enter)]; v.extend(kb("reply_all")); v } else { kb("reply_all") }));
                    out.push(cmd(Conversation, w::FORWARD, Event::Compose(crate::compose::Mode::Forward), kb("forward")));
                    out.push(cmd(Conversation, w::WRITE_DRAFT, Event::Write(crate::write::Act::Start), WRITE));
                    if crate::native::forward_attachment::offered(s) {
                        out.push(cmd(Conversation, w::FORWARD_ATTACHMENT, Event::ForwardAttachment, NO_KEYS));
                    }
                }
                // The row's own buttons, with the keys on the list. The key presses the main one,
                // and only right after moving to that row by key (`Mail::row_key_ready`).
                if !s.picking() && !crate::parts::chips::reader_shortcuts_active(s) {
                    for p in action_pill::every(s, t, crate::parts::list::look(s).needs, s.finder().is_some()).into_iter().rev() {
                        let keys = if p.primary && s.row_key_ready() { kb("row_action") } else { Vec::new() };
                        let press = cmd(Conversation, p.label, action_pill::pressed(&key, &p.action), keys);
                        match p.action {
                            action_pill::PillAction::Suggested(_) => out.push(press),
                            action_pill::PillAction::Reply => {
                                if let Some(reply) = out.iter_mut().find(|c| c.event == press.event) {
                                    reply.keys.extend(press.keys);
                                }
                            }
                            action_pill::PillAction::SignInCopy { .. } | action_pill::PillAction::SignInOpen { .. } => sign_in = Some(press),
                        }
                    }
                }
                if !s.picking()
                    && let Some((rail_key, items)) = crate::parts::chips::visible_items(s)
                    && rail_key == key
                {
                    let reader_keys = crate::parts::chips::reader_shortcuts_active(s);
                    for (n, item) in items.into_iter().enumerate() {
                        let keys = if reader_keys {
                            CHIPS.get(n).copied().unwrap_or(NO_KEYS)
                        } else {
                            NO_KEYS
                        };
                        let (label, event) = if let Some(idx) = item.legacy_chip_idx {
                            (w::chip_label(&item.action.label), Event::Chip(idx))
                        } else {
                            (
                                item.action.label.clone(),
                                Event::RunAiAction {
                                    key: rail_key.clone(),
                                    action: item.action,
                                },
                            )
                        };
                        out.push(cmd(Conversation, label, event, keys));
                    }
                }
                // An account that can't change its mail (IMAP and Microsoft until the engine's
                // writes) keeps the keys: E, #, S and U say so once instead of doing nothing
                // (round 17: never a dead key). Its rows offer none of them on hover.
                let says = !(rights.archive || rights.trash || rights.star || rights.read);
                // An IMAP or Microsoft account that can change mail but has no Archive folder yet:
                // E says so and offers to choose one.
                // Or no Trash folder: # says so likewise.
                let folder_missing = !says && s.directory().account(&key.account).is_some_and(|a| a.info.kind != "google");
                // In Trash and Spam only what's true there (event_for_key says why not).
                let in_spam = s.in_spam(&key);
                let in_trash = s.in_trash(&key);
                let held = in_trash || in_spam;
                if (rights.archive || says || (folder_missing && !held)) && !s.in_done(&key) {
                    out.push(cmd(Conversation, w::ARCHIVE, Event::Archive, kb("archive")));
                }
                if (!s.picking() || in_trash) && !in_spam && s.can_unarchive(&key) {
                    out.push(cmd(Conversation, w::UNARCHIVE, Event::Unarchive, kb("unarchive")));
                }
                // Reminders: the conversation leaves the inbox and comes back at a time. Its
                // command isn't offered while a verb has the field: it would list itself.
                if (s.can_remind(&key) || s.picking() && !held) && s.command_verb().is_empty() {
                    out.push(cmd(Conversation, w::asking(w::REMIND), Event::CommandsWith(REMIND_VERB.into()), kb("remind")));
                }
                // Remind me if no reply (a Gmail account's conversation), or no longer. While
                // writing it's the message's, below.
                if !s.picking() && !held && *s.reply() == Reply::Closed && s.can_follow_up(&key) {
                    out.push(cmd(Conversation, w::asking(w::FOLLOW_UP), Event::CommandsWith(FOLLOW_VERB.into()), NO_KEYS));
                    if s.followup_of(&key).is_some() {
                        out.push(cmd(Conversation, w::UNFOLLOW, Event::Unfollow, NO_KEYS));
                    }
                }
                // A wrong pick, put right (app/triage_actions.rs).
                if !s.picking() && s.in_needs_you(&key) {
                    out.push(cmd(Conversation, w::NOT_NEEDED, Event::NotNeeded(key.clone()), kb("not_needed")));
                }
                // Mute and block (mail of the person's own).
                if !s.picking() && s.can_quiet(&key.account) {
                    let muted = s.is_muted(&key);
                    if muted || rights.archive {
                        out.push(cmd(Conversation, if muted { w::UNMUTE } else { w::MUTE }, Event::Mute(!muted), kb("mute")));
                    }
                    if let Some((name, address)) = s.block_target(&key) {
                        let blocked = s.is_blocked(&address);
                        out.push(cmd(Conversation, if blocked { w::unblock(&name) } else { w::block(&name) }, Event::Block(!blocked), NO_KEYS));
                    }
                }
                out.push(if s.has_spam(&key) { cmd(Conversation, w::NOT_SPAM, Event::Spam(false), NOT_SPAM) } else { cmd(Conversation, w::SPAM, Event::Spam(true), SPAM) });
                if rights.trash || says || (folder_missing && !held) {
                    out.push(cmd(Conversation, w::DELETE, Event::Delete, kb("delete")));
                }
                if rights.star || says {
                    out.push(cmd(Conversation, if t.facts.starred { w::UNSTAR } else { w::STAR }, Event::ToggleStar, kb("star")));
                }
                if rights.read || says {
                    out.push(cmd(Conversation, if t.facts.unread { w::MARK_READ } else { w::MARK_UNREAD }, Event::ToggleRead, kb("read")));
                out.push(cmd(Conversation, if s.is_thread_pinned(&key) { "Unpin" } else { "Pin" }, Event::TogglePinThread, kb("pin")));
                if !s.picking() {
                    out.push(cmd(Conversation, if s.is_watched(&key) { "Stop watching" } else { "Watch this conversation" }, Event::ToggleWatch, kb("watch")));
                }
                }
                // The account's labels or folders, by name, in this menu with the words typed.
                // Offered even where the account can't label: L opens the menu, which says why
                // and takes the typing that follows (the label's name), rather than the letters
                // running as commands (appearance 32).
                // A folder account (IMAP, Microsoft) has no labels: "Move to…" alone, on V and L,
                // offered even where it can't move (the menu says why), never "Label…".
                let folders = s.directory().folders(&key.account);
                if typed != Typed::InMenu && !folders {
                    out.push(cmd(Conversation, w::asking(w::LABEL), Event::CommandsWith("Label as ".into()), LABEL));
                }
                // Move to: an IMAP account's folders; on Gmail (labels, no folders) its labels,
                // where moving adds the label and takes off the one in view (3B2).
                let labels_move = !rights.move_to && rights.label;
                if typed != Typed::InMenu && folders {
                    out.push(cmd(Conversation, w::asking(w::MOVE_TO), Event::CommandsWith("Move to ".into()), MOVE_OR_LABEL));
                } else if typed != Typed::InMenu {
                    // Also where the account has neither: the tabs and the sidebar's places are there
                    // for any mail.
                    out.push(cmd(Conversation, w::asking(w::MOVE_TO), Event::CommandsWith("Move to ".into()), MOVE));
                }
                // Y: the label in view comes off (a Gmail label; a folder account has none). With
                // words typed the account's labels below offer it, with its key.
                if typed == Typed::Nothing
                    && rights.label
                    && !folders
                    && let MailScope::Mailbox(id) = &s.route().scope
                    && let Some(b) = s.directory().mailbox(id).filter(|b| b.account == key.account && super::dir::Role::of(&b.role) == super::dir::Role::Other)
                    && s.directory().account(&key.account).is_some_and(|a| a.write_rights.labels.contains(&b.id))
                {
                    out.push(cmd(Conversation, format!("Remove label {}", super::nav_name(b)), Event::Label { collection: b.id.clone(), apply: false }, REMOVE_LABEL));
                }
                // An account's labels and folders, by name, once the menu has words to find them.
                // Not for conversations picked in several accounts: a label is one account's, so
                // it would change some of them and not the others (7W1); the menu says why.
                let across = s.picking() && s.alone_target().is_none() && s.picks_span_accounts();
                if typed != Typed::Nothing
                    && !across
                    && let Some(acct) = s.directory().account(&key.account)
                {
                    let dir = s.directory();
                    // The special folders by their plain names ("Inbox", not "INBOX").
                    let name = |id: &str| dir.boxes.iter().find(|b| b.id == id).map(|b| super::nav_name(b).to_owned());
                    // Where it is: the mailbox in view, or (a folder account seen from All
                    // inboxes, Starred or a search) the one folder it's in, so that folder isn't
                    // offered as where to move it.
                    let here = match &s.route().scope {
                        MailScope::Mailbox(id) if dir.mailbox(id).is_some_and(|b| !b.account.is_empty()) => Some(id.as_str().to_owned()),
                        MailScope::Mailbox(id) if !folders => Some(id.as_str().to_owned()),
                        _ if folders => s.folder_of(&key),
                        _ => None,
                    };
                    if rights.label {
                        for id in filing_order(dir, &acct.write_rights.labels) {
                            if let Some(n) = name(id) {
                                out.push(cmd(Conversation, format!("Label as {n}"), Event::Label { collection: id.clone(), apply: true }, NO_KEYS));
                                if here.as_deref() == Some(id.as_str()) {
                                    out.push(cmd(Conversation, format!("Remove label {n}"), Event::Label { collection: id.clone(), apply: false }, REMOVE_LABEL));
                                }
                            }
                        }
                    }
                    if labels_move {
                        for id in filing_order(dir, &acct.write_rights.labels).into_iter().filter(|id| here.as_deref() != Some(id.as_str())) {
                            if let Some(n) = name(id) {
                                out.push(cmd(Conversation, format!("Move to {n}"), Event::MoveTo(id.clone()), NO_KEYS));
                            }
                        }
                    }
                    if rights.move_to {
                        for id in filing_order(dir, &acct.write_rights.folders).into_iter().filter(|id| here.as_deref() != Some(id.as_str())) {
                            if let Some(n) = name(id) {
                                out.push(cmd(Conversation, format!("Move to {n}"), Event::MoveTo(id.clone()), NO_KEYS));
                            }
                        }
                    }
                    // Back to the inbox from a label or folder (4W2): the account's inbox, where
                    // the engine can put it there (a folder; on Gmail the Inbox label added and
                    // the one in view taken off, round 5) and it isn't already offered.
                    let inbox = dir.boxes.iter().find(|b| b.account == key.account && crate::mail::dir::Role::of(&b.role) == crate::mail::dir::Role::Inbox).map(|b| b.id.clone());
                    let writable = |id: &str| acct.write_rights.folders.iter().chain(acct.write_rights.labels.iter()).any(|x| x == id);
                    // On Gmail only from one of the person's labels (round 5): from Trash or Spam
                    // adding the Inbox label wouldn't take it out of there.
                    let in_label = here.as_deref().and_then(|h| dir.boxes.iter().find(|b| b.id == h)).is_some_and(|b| crate::mail::dir::Role::of(&b.role) == crate::mail::dir::Role::Other);
                    if (labels_move || rights.move_to)
                        && let Some(inbox) = inbox.filter(|i| if labels_move { in_label } else { writable(i) })
                        && here.as_deref().is_some_and(|h| h != inbox)
                        && !out.iter().any(|c| c.event == Event::MoveTo(inbox.clone()))
                    {
                        out.push(cmd(Conversation, "Move to Inbox", Event::MoveTo(inbox), NO_KEYS));
                    }
                }
                if typed != Typed::Nothing {
                    use inbox_api::{HomeSection, SidebarBucket};
                    // Not where it is already, nor where all that are picked are.
                    let place = |k: &inbox_api::Key| s.summary(k).and_then(|t| t.triage.as_ref()).and_then(|r| r.section);
                    let at = if s.picking() && s.alone_target().is_none() { s.picked().first().and_then(place).filter(|p| s.picked().iter().all(|k| place(k) == Some(*p))) } else { place(&key) };
                    for sec in [HomeSection::NeedsYou, HomeSection::Updates, HomeSection::WaitingOn].into_iter().filter(|sec| at != Some(*sec)) {
                        out.push(cmd(
                            Conversation,
                            format!("Move to {}", sec.label()),
                            Event::MoveTriage {
                                key: key.clone(),
                                bucket: Some(SidebarBucket::Home),
                                section: Some(sec),
                                label: sec.label().to_owned(),
                            },
                            NO_KEYS,
                        ));
                    }
                    for bucket in SidebarBucket::BUCKETS {
                        out.push(cmd(
                            Conversation,
                            format!("Move to {}", bucket.label()),
                            Event::MoveTriage {
                                key: key.clone(),
                                bucket: Some(bucket),
                                section: None,
                                label: bucket.label().to_owned(),
                            },
                            NO_KEYS,
                        ));
                    }
                }
            }
        }
        Some(Item::More(_)) => out.push(cmd(Conversation, "Show all", Event::OpenCursor, OPEN)),
        Some(Item::Sender(id)) => {
            use crate::mail::fold::Act;
            if s.picking() {
                // Every pick is behind a closed row: what can be done to them is the band's.
                out.push(cmd(Conversation, w::ARCHIVE, Event::Archive, kb("archive")));
                out.push(cmd(Conversation, w::DELETE, Event::Delete, DELETE));
                if let Some(r) = s.picked().first().map(|k| s.rights(k)) {
                    out.push(cmd(Conversation, w::SPAM, Event::Spam(true), SPAM));
                    if r.star {
                        out.push(cmd(Conversation, w::STAR, Event::ToggleStar, kb("star")));
                    }
                    if r.read {
                        out.push(cmd(Conversation, if s.picks_unread() { w::MARK_READ } else { w::MARK_UNREAD }, Event::ToggleRead, kb("read")));
                    }
                }
            } else if let Some(f) = s.list().sender(&id) {
                let say = |w: &str| format!("{w} {}", f.name);
                out.push(cmd(Conversation, say(if f.open { "Close" } else { "Open" }), Event::Sender(id.clone(), Act::Toggle), OPEN));
                // Both leave what is still to come (mail/fold.rs); where that is all there is, they open
                // the row on it and say so.
                let (n, all) = (f.rest().len(), f.count.total);
                let grouped = crate::mail::dir::grouped(n);
                let asks = if n > crate::mail::fold::ASKS_OVER { "\u{2026}" } else { "" };
                let (done, delete) = match n {
                    0 => (format!("See what's left from {}", f.name), None),
                    n if n == all => (format!("Mark all {grouped} from {} done", f.name), Some(format!("Delete all {grouped} from {}{asks}", f.name))),
                    _ => (format!("Mark the rest from {} done", f.name), Some(format!("Delete the rest from {}{asks}", f.name))),
                };
                out.push(cmd(Conversation, done, Event::Sender(id.clone(), Act::Done), ARCHIVE));
                out.push(cmd(Conversation, delete.unwrap_or_else(|| format!("Delete from {}", f.name)), Event::Sender(id.clone(), Act::Delete), DELETE));
                if f.count.unread > 0 {
                    out.push(cmd(Conversation, format!("Mark all from {} as read", f.name), Event::Sender(id.clone(), Act::Read), kb("read")));
                }
                out.push(cmd(Conversation, say("Don't fold"), Event::Sender(id.clone(), Act::Unfold), NO_KEYS));
            }
        }
        Some(Item::Stack(id)) => {
            let name = spec.sections.iter().find(|x| x.id == id).map_or(id, |x| x.name);
            let open = spec.presentation == Presentation::Shelf && s.route().open.contains(&id);
            out.push(cmd(Conversation, format!("{} {name}", if open { "Close" } else { "Open" }), Event::OpenCursor, OPEN));
            if s.list().stack(id).is_some_and(|st| st.archivable) {
                out.push(cmd(Conversation, format!("Mark all in {name} done"), Event::Archive, ARCHIVE));
            }
        }
        None => {}
    }
    // Contributed commands (contributed.rs): on the picks, else the one conversation in question,
    // listed with the conversation's own commands; none on a draft's row or under a new message.
    let one = s.alone_target().map(|k| Item::Thread(k.clone())).or_else(|| s.cursor()).filter(|_| !covered && !(s.in_drafts() && s.finder().is_none() && s.list_shown()));
    let n = if covered || s.picking_everything() { 0 } else if s.picking() && s.alone_target().is_none() { s.picked_count() } else { usize::from(matches!(one, Some(Item::Thread(_)))) };
    for e in crate::contributed::offered(s, n, |at| at.menu) {
        out.push(cmd(Conversation, e.name.into_owned(), Event::Contributed(e.id.into_owned()), crate::contributed::keys_of(e.key)));
    }
    if *s.reply() != Reply::Closed || s.composing_new() {
        out.push(cmd(Conversation, "Add Cc and Bcc", Event::ShowCc, ADD_CC));
    }
    if *s.reply() != Reply::Closed {
        out.push(cmd(Conversation, w::SEND, Event::SendMessage, SEND));
        if matches!(s.reply(), Reply::Open { .. }) {
            out.push(cmd(Conversation, w::SEND_DONE, Event::SendAndDone, SEND_DONE));
        }
        // Send later, as ⌥⌘↩ in the composer: the demo's mail has no outbox to wait in.
        if !s.directory().demo() {
            out.push(cmd(Conversation, w::asking(w::SEND_LATER), Event::CommandsWith(LATER_VERB.into()), NO_KEYS));
        }
        // Remind me if no reply, once it has gone (a Gmail account's).
        if s.directory().accounts.iter().any(|a| a.info.kind == "google") {
            out.push(cmd(Conversation, w::asking(w::FOLLOW_UP), Event::CommandsWith(FOLLOW_VERB.into()), NO_KEYS));
        }
        out.push(cmd(Conversation, w::DISCARD_DRAFT, Event::DiscardDraft, DISCARD));
        out.push(cmd(Conversation, w::WRITE_DRAFT, Event::Write(crate::write::Act::Start), WRITE));
        for (n, snippet) in s.settings().snippets.iter().enumerate().filter(|(_, x)| !x.text.trim().is_empty()) {
            out.push(cmd(Conversation, w::insert_snippet(&snippet.name), Event::Snippet(crate::parts::snippets::Act::Insert(n)), NO_KEYS));
        }
    } else if s.directory().accounts.iter().any(|a| crate::compose::can_compose(s.directory(), &a.info.id) == crate::compose::Can::Yes) {
        out.push(cmd(Conversation, "New message", Event::Compose(crate::compose::Mode::New), NEW_MESSAGE));
    }
    for (id, label) in s.new_drafts() {
        out.push(cmd(GoTo, format!("Draft: {label}"), Event::OpenDraft(id.clone()), NO_KEYS));
    }
    // A message whose sending isn't known, wherever it was written from (a new message has no
    // conversation to show it in).
    for (id, label, again) in s.unclear() {
        out.push(cmd(Conversation, format!("Check again: {label}"), Event::CheckAgain(*id), NO_KEYS));
        if *again {
            out.push(cmd(Conversation, format!("Send again: {label}"), Event::SendAgain(*id), NO_KEYS));
        }
    }
    // Reading the open conversation by keys: message to message, unfold, details, quoted text,
    // the sender's address.
    if matches!(s.selection(), Selection::Reading { .. })
        && s.reader().page.as_ref().is_some_and(|p| !p.messages.is_empty())
    {
        out.push(cmd(Conversation, w::NEXT_MESSAGE, Event::MessageStep(1), kb("next_message")));
        out.push(cmd(Conversation, w::PREVIOUS_MESSAGE, Event::MessageStep(-1), kb("previous_message")));
        if s.reader_keyed().is_some() {
            out.push(cmd(Conversation, w::FOLD, Event::ToggleAt, kb("fold_message")));
        }
        if let Some(open) = s.all_messages_open() {
            out.push(cmd(Conversation, if open { w::FOLD_ALL_MESSAGES } else { w::SHOW_ALL_MESSAGES }, Event::ToggleAll, kb("all_messages")));
        }
        if s.files_to_open().is_some() {
            out.push(cmd(Conversation, w::OPEN_ATTACHMENTS, Event::OpenFiles, kb("open_files")));
        }
        out.push(cmd(Conversation, w::MESSAGE_DETAILS, Event::DetailsAt, kb("message_details")));
        out.push(cmd(Conversation, w::QUOTED, Event::QuoteAt, kb("quoted_text")));
        out.push(cmd(Conversation, w::COPY_SENDER, Event::CopySender, kb("copy_sender")));
        out.push(cmd(Conversation, "Find in conversation", Event::FindHere, kb("find_here")));
        out.push(cmd(Conversation, "Print conversation…", Event::Print, PRINT));
        out.push(cmd(Conversation, "Print all messages…", Event::PrintAll, NO_KEYS));
        if s.first_new().is_some() {
            out.push(cmd(Conversation, w::FIRST_NEW, Event::FirstNew, FIRST_NEW));
        }
        out.push(cmd(Conversation, w::NEWEST, Event::Newest, NEWEST));
        if s.invitation_target().is_some() {
            use crate::mail::invite::Partstat;
            out.push(cmd(Conversation, "Accept invitation", Event::AnswerInvitationAt(Partstat::Accepted), NO_KEYS));
            out.push(cmd(Conversation, "Maybe to invitation", Event::AnswerInvitationAt(Partstat::Tentative), NO_KEYS));
            out.push(cmd(Conversation, "Decline invitation", Event::AnswerInvitationAt(Partstat::Declined), NO_KEYS));
        }
        if let Some(id) = s.reader().page.as_ref().and_then(|p| p.messages.iter().rev().find(|m| s.unsubscribe_of(&m.header.id).is_some() && s.unsub_state(&m.header.id).is_none_or(|st| matches!(st, crate::mail::UnsubState::Failed(_))))).map(|m| m.header.id.clone()) {
            out.push(cmd(Conversation, w::UNSUBSCRIBE, Event::Unsubscribe(id), kb("unsubscribe")));
        }
    }
    if matches!(s.selection(), Selection::Reading { .. })
        && let Some(open_key) = s.open_key().cloned()
    {
        out.push(cmd(Conversation, "Sort this conversation again", Event::RetriageThread(open_key), NO_KEYS));
    }
    // The open conversation's HTML message, as plain text or in the browser.
    if matches!(s.selection(), Selection::Reading { .. })
        && let Some(id) = s.html_target()
    {
        out.push(cmd(Conversation, if s.is_plain(&id) { w::SHOW_FORMATTED } else { w::SHOW_PLAIN }, Event::TogglePlain, NO_KEYS));
        out.push(cmd(Conversation, w::OPEN_IN_BROWSER, Event::OpenInBrowser, NO_KEYS));
    }
    // A sign-in code: the open conversation's, or the cursor's row's while it's fresh.
    if let Some((key, code)) = s.code_target().filter(|_| !covered) {
        out.push(cmd(Conversation, format!("{} {code}", crate::parts::glance::COPY_CODE), Event::Glance(crate::mail::smart::Act::CopyCode(key, code.clone())), NO_KEYS));
    }
    // Fresh sign-ins across the inboxes (signin.rs): the newest code and link on their keys.
    if !covered && *s.reply() == Reply::Closed && !s.composing_new() {
        let (mut copy_key, mut open_key) = (true, true);
        for f in s.signins().iter().take(4) {
            let who = &f.sign.service;
            if let Some(code) = &f.sign.code {
                let keys = if std::mem::take(&mut copy_key) { SIGNIN_COPY } else { NO_KEYS };
                out.push(cmd(Group::SignIn, format!("Copy code {code} · {who}"), Event::Glance(crate::mail::smart::Act::CopyCode(f.key.clone(), code.clone())), keys));
            }
            if f.sign.kind == super::signin::Kind::Link {
                let keys = if std::mem::take(&mut open_key) { SIGNIN_OPEN } else { NO_KEYS };
                let words = if f.sign.link.is_some() { format!("Open sign-in link · {who}") } else { format!("Open sign-in email · {who}") };
                out.push(cmd(Group::SignIn, words, Event::Glance(crate::mail::smart::Act::SignIn(f.key.clone(), f.sign.link.clone())), keys));
            }
        }
    }
    if let Some(press) = sign_in {
        // Listed once: the row's own, where its key presses it, so the question opens on the row.
        let listed = out.iter_mut().find(|c| match (&c.event, &press.event) {
            (Event::Glance(crate::mail::smart::Act::SignIn(k, Some(_))), Event::RunRowAction { key, .. }) => k == key,
            (a, b) => a == b,
        });
        match listed {
            Some(c) if press.keys.is_empty() => _ = c,
            Some(c) => {
                c.event = press.event;
                c.keys.extend(press.keys);
            }
            None => out.push(press),
        }
    }
    if s.can_undo() {
        out.push(cmd(Conversation, "Undo", Event::Undo, kb("undo")));
    }
    if s.can_redo() {
        out.push(cmd(Conversation, "Redo", Event::Redo, kb("redo")));
    }

    // Picking: X, Shift-J/K, Cmd-A. In the list Escape lets them go; reading a conversation, it
    // goes back to the list and keeps them (Back takes Escape there).
    if s.picking() && !covered {
        let keys = if matches!(s.selection(), Selection::Reading { .. }) { NO_KEYS } else { CLEAR_PICKS };
        out.push(cmd(Conversation, format!("Clear selection ({})", s.picked_count()), Event::ClearPicks, keys));
        // Worded as the band words it: in search, the results (5R3: "Select all 74 in Inbox").
        if let Some(words) = s.more_to_pick_words() {
            out.push(cmd(Conversation, words, Event::PickEverything, NO_KEYS));
        }
    }
    // Not from an opened conversation that covers the list: its row would be picked where nobody sees
    // it.
    let picks = !covered && (s.list_shown() || s.split_on());
    // A sender's row: all of theirs in or out (mail/fold.rs).
    if let Some(Item::Sender(id)) = s.cursor().filter(|_| picks) {
        out.push(cmd(Conversation, if s.sender_picked(&id) { "Unselect" } else { "Select" }, Event::TogglePick, kb("pick")));
    }
    // One group, together, so the menu shows one heading for them.
    if let Some(Item::Thread(key)) = s.cursor().filter(|_| picks) {
        out.push(cmd(Conversation, if s.is_picked(&key) { "Unselect" } else { "Select" }, Event::TogglePick, kb("pick")));
        out.push(cmd(Conversation, "Select down", Event::ExtendPick(1), EXTEND_DOWN));
        out.push(cmd(Conversation, "Select up", Event::ExtendPick(-1), EXTEND_UP));
    }
    if !covered && ((s.list_shown() && !s.in_scheduled()) || s.finder().is_some()) {
        out.push(cmd(Conversation, "Select all", Event::PickAll, SELECT_ALL));
    }
    if !covered {
        out.push(cmd(Move, w::NEXT_CONVERSATION, Event::Move(1), kb("next")));
        out.push(cmd(Move, w::PREVIOUS_CONVERSATION, Event::Move(-1), kb("previous")));
        // On the list (reading, J and K open the next one; these would open the last).
        if !matches!(s.selection(), Selection::Reading { .. }) {
            out.push(cmd(Move, w::FIRST_CONVERSATION, Event::Move(-JUMP), FIRST));
            out.push(cmd(Move, w::LAST_CONVERSATION, Event::Move(JUMP), LAST));
        }
    }
    if s.can_go_back() {
        out.push(cmd(Move, "Back", Event::Back, kb("back")));
    }
    if s.has_tabs() {
        // Not over the attachment browser: those tabs are the list's, not what's seen.
        if !s.browsing() {
            out.push(cmd(Move, w::NEXT_TAB, Event::StepTab(1), NEXT_TAB));
            out.push(cmd(Move, w::PREVIOUS_TAB, Event::StepTab(-1), PREVIOUS_TAB));
        }
        for t in s.live_tabs() {
            let chord = (t.event == Event::SetTab("other")).then_some(place_chord('o'));
            out.push(Command { chord, ..choice(GoTo, t.name, t.event, t.active) });
        }
    }
    if spec.scope == Scope::Navigator {
        if s.has_switcher() {
            out.push(cmd(GoTo, w::FOLDERS, Event::ToggleSwitcher, if s.list_shown() { FOLDERS } else { NO_KEYS }));
        }
        let route = s.route();
        let current = &route.scope;
        let dir = s.directory();
        // Left sidebar destinations in top-to-bottom order, bound to ⌘1..⌘0 (Ctrl+1..Ctrl+0 off macOS).
        let sidebar_items = crate::parts::sidebar::shortcuts(s);
        let mut emitted_scopes: Vec<MailScope> = Vec::new();
        for item in &sidebar_items {
            let checked = item.scope.as_ref().is_some_and(|sc| *current == *sc);
            if let Some(sc) = &item.scope {
                emitted_scopes.push(sc.clone());
            }
            out.push(Command {
                chord: primary_digit_chord(item.digit),
                ..choice(GoTo, item.label.clone(), item.event.clone(), checked)
            });
        }
        // Remaining places past the first 10 sidebar slots still appear in the command menu.
        for (_, e) in s.go_places() {
            if !emitted_scopes.iter().any(|sc| *sc == e.scope) {
                out.push(choice(GoTo, e.label.clone(), Event::SetScope(e.scope.clone()), *current == e.scope));
            }
        }
        // Every other mailbox, by name, once the search has words, so the empty menu stays short.
        if typed != Typed::Nothing {
            for a in &dir.accounts {
                // Starred is offered once, above; with one account a place needs no "in …".
                for b in dir.boxes_of(&a.info.id).filter(|b| !matches!(super::dir::Role::of(&b.role), super::dir::Role::Inbox | super::dir::Role::Starred)) {
                    let scope = MailScope::Mailbox(inbox_core::model::MailboxId::new(b.id.clone()));
                    let checked = *current == scope;
                    // One account's archive is its Done, as the sidebar and the page itself call it; with
                    // one account that's offered above.
                    let done = matches!(super::dir::Role::of(&b.role), super::dir::Role::Archive | super::dir::Role::All);
                    if done && dir.accounts.len() == 1 {
                        continue;
                    }
                    let name = if done { "Done" } else { super::nav_name(b) };
                    let words = if dir.accounts.len() > 1 { format!("{name} in {}", a.info.name) } else { name.to_owned() };
                    out.push(choice(GoTo, words, Event::SetScope(scope), checked));
                }
            }
            // Cleanup, from the inbox (mail/clean.rs); the screener (mail/screen.rs).
            out.push(cmd(GoTo, CLEAN_UP, Event::Clean(super::clean::Act::Open), NO_KEYS));
            out.push(cmd(GoTo, "Review suggestions", Event::Suggest(super::suggest::Act::Open), NO_KEYS));
            if s.screener_on() && !s.screened().is_empty() {
                out.push(cmd(GoTo, "Review new senders", Event::Screen(super::screen::Act::Open), NO_KEYS));
            }
            out.push(cmd(Settings, if s.screener_on() { "Stop screening new senders" } else { "Screen new senders" }, Event::Screen(super::screen::Act::Turn(!s.screener_on())), NO_KEYS));
            // Scheduled, while something is (the app's own place, not the directory's).
            if !s.scheduled().is_empty() {
                out.push(choice(GoTo, w::SCHEDULED, Event::SetScope(MailScope::Mailbox(inbox_core::model::MailboxId::new(crate::mail::SCHEDULED_PLACE.to_owned()))), s.in_scheduled()));
            }
        }
    }
    // The sidebar's accounts, ⌥⌘1 for All accounts and ⌥⌘2 on for each in order (as its picker
    // shows them).
    for (n, scope, words, on) in account_choices(s) {
        // The tenth account and on have no key left.
        let chord = char::from_digit(n as u32 + 1, 10).filter(|_| n < 9).and_then(opt_primary_digit_chord);
        out.push(Command { chord, checked: Some(on), ..cmd(GoTo, words, Event::SetScope(scope), NO_KEYS) });
    }
    // The default layout's list is already all of the mailbox.
    if spec.all_view && !s.plain() {
        out.push(choice(GoTo, "All mail", Event::SetAll(true), s.route().all));
    }

    // Runway, Editorial and Shelf left the interface (the default layout is the product), and
    // a lone "Column layout" would switch nothing.
    if spec.readers.len() > 1 {
        for r in spec.readers {
            out.push(choice(Layout, format!("Reading pane: {}", r.name().to_lowercase()), Event::SetReader(*r), view.reader == *r));
        }
    }
    // "/" opens search, and from its results goes back to its field.
    if s.plain() {
        out.push(cmd(GoTo, if s.finder().is_some() { "Back to the search field" } else { "Search this mailbox" }, Event::FindOpen, FIND));
    }
    // Superhuman's filters: search's own on the place in view, ticked while on.
    if s.plain() && !covered && !matches!(s.selection(), Selection::Reading { .. }) && (s.list_shown() || s.finder().is_some()) {
        for (words, filter, keys) in [(w::FILTER_UNREAD, super::find::UNREAD, FILTER_UNREAD), (w::FILTER_STARRED, super::find::STARRED, FILTER_STARRED)] {
            let on = s.finder().is_some_and(|f| super::find::has(&f.query, filter));
            out.push(Command { checked: Some(on), ..cmd(GoTo, words, Event::Filter(filter), keys) });
        }
    }
    if s.plain() {
        out.push(cmd(Layout, "Newsletters you read", Event::Reading(super::reading::Act::Open), NO_KEYS));
        let folds = if s.folds_senders() { "Show every conversation" } else { "Fold mail by sender" };
        out.push(cmd(Layout, folds, Event::FoldSenders(!s.folds_senders()), NO_KEYS));
        let bundles = if s.bundles() { "Turn bundles off" } else { "Turn bundles on" };
        out.push(cmd(Layout, bundles, Event::SetBundles(!s.bundles()), NO_KEYS));
        // No Zen/Split switch: a conversation reads in Split whenever the window has room.
        // No right column to show or hide (shell/zen.rs, 2026-12-02).
        if s.sidebar_docked() {
            out.push(cmd(Layout, if s.sidebar_effectively_pinned() { "Hide sidebar" } else { "Show sidebar" }, Event::ToggleSidebar, SIDEBAR));
        }
    } else if spec.navigator_rule == NavigatorRule::Optional {
        let label = if view.navigator { "Hide sidebar" } else { "Show sidebar" };
        out.push(cmd(Layout, label, Event::SetNavigator(!view.navigator), SIDEBAR));
    }
    // The morning brief's Hide, by the keys (F6 reaches its button too).
    if !s.picking() && s.morning().is_some() {
        out.push(cmd(Layout, w::HIDE_BRIEF, Event::Know(super::know::KnowEvent::PutAway), NO_KEYS));
    }
    // Density is always Roomy: no choice of it here.
    let settings = s.settings();
    for a in inbox_core::Appearance::ALL {
        out.push(choice(Group::Appearance, a.name(), Event::SetAppearance(a), settings.appearance == a));
    }
    // Built-ins first, then the person's theme files.
    for t in inbox_core::Theme::ALL {
        let id = inbox_core::ThemeId::of(t);
        out.push(choice(Group::Appearance, format!("Theme: {}", t.name()), Event::SetTheme(id.clone()), settings.theme == id));
    }
    for t in &crate::themes::loaded().themes {
        let id = inbox_core::ThemeId(t.id.clone());
        out.push(choice(Group::Appearance, format!("Theme: {}", t.name), Event::SetTheme(id.clone()), settings.theme == id));
    }
    out.push(cmd(Group::Appearance, crate::words::THEMES_FOLDER, Event::ThemesFolder, NO_KEYS));
    out.push(cmd(Group::Appearance, crate::words::NEW_THEME, Event::NewTheme, NO_KEYS));
    for a in Accent::ALL {
        out.push(choice(Group::Appearance, format!("Accent: {}", a.name()), Event::SetAccent(a), settings.accent == a));
    }
    for t in TextSize::ALL {
        out.push(choice(Group::Appearance, format!("Text size: {}", t.name()), Event::SetTextSize(t), settings.text_size == t));
    }
    for r in inbox_core::settings::RowLines::ALL {
        out.push(choice(Group::Appearance, format!("Row layout: {}", r.name()), Event::SetRowLines(r), settings.row_lines == r));
    }
    out.push(choice(Group::Appearance, "Lines between emails", Event::SetListDividers(!settings.list_dividers), settings.list_dividers));
    if *s.overlay() != Overlay::Settings {
        out.push(cmd(Group::Settings, "Open settings", Event::OpenSettings, SETTINGS));
    }
    // Each section of Settings by name (round 17): the sheet opens scrolled to it.
    for (words, heading) in [("Settings: Accounts", "accounts-heading"), ("Settings: Addresses you send from", "signatures"), (w::SETTINGS_SNIPPETS, SNIPPETS_SECTION), ("Settings: Notifications", "mac-heading"), (w::SETTINGS_QUIET_HOURS, "quiet-hours"), ("Settings: Look", "appearance-heading"), ("Settings: Sorting and AI", "ai-heading"), ("Settings: Inbox", "inbox-heading"), ("Settings: Pictures and privacy", "images"), ("Settings: Your own rules", super::rules::SECTION), ("Settings: Keyboard shortcuts", "keyboard-heading"), (w::SETTINGS_PHONE, "settings-phone"), (w::SETTINGS_ADVANCED, "advanced")] {
        // A phone is connected on the Mac itself, not in a browser.
        if cfg!(target_arch = "wasm32") && heading == "settings-phone" {
            continue;
        }
        let chord = (heading == SNIPPETS_SECTION).then_some(place_chord(';'));
        out.push(Command { chord, ..cmd(Group::Settings, words, Event::OpenSettingsAt(heading), NO_KEYS) });
    }
    if !cfg!(target_arch = "wasm32") {
        let qh = settings.quiet_hours;
        let label = if qh.enabled { w::TURN_QUIET_HOURS_OFF } else { w::TURN_QUIET_HOURS_ON };
        let toggled = inbox_core::QuietHours { enabled: !qh.enabled, ..qh };
        out.push(cmd(Group::Settings, label, Event::SetQuietHours(toggled), NO_KEYS));
    }
    out.push(cmd(Group::Settings, "Sort the rest of the inbox", Event::RunTriageInbox(inbox_api::TriageRunMode::CatchUp), NO_KEYS));
    out.push(cmd(Group::Settings, "Sort the inbox again", Event::RunTriageInbox(inbox_api::TriageRunMode::RetriageAll), NO_KEYS));
    // Nothing to check before there's an account (the Mac's Mailbox menu reads this too).
    if !s.directory().demo() && !s.directory().none() {
        out.push(cmd(GoTo, w::CHECK_MAIL, Event::CheckMail, CHECK_MAIL));
    }
    // Somewhere in a long mailbox by its date (the picker takes a month and year).
    // Not in the bundled inbox: the engine lands a sectioned layout at its end, and not over
    // the attachment browser: that date is the hidden list's.
    if s.finder().is_none() && !s.browsing() && s.list().total() > 0 && !s.bundled_here() {
        out.push(cmd(GoTo, w::asking("Go to date"), Event::CommandsWith(DATE_VERB.into()), NO_KEYS));
    }
    if s.finder().is_none()
        && !s.browsing()
        && super::receipts_view::is_records_scope(s.band_scope())
        && !s.list().is_empty()
    {
        out.push(cmd(GoTo, "Export receipts…", Event::OpenReceiptsExport, NO_KEYS));
    }
    // The sidebar's Mark All as Read, by the keys too (review 9), for the mailbox in view. Not
    // while the attachment browser covers it: it would mark mail the person can't see.
    if s.finder().is_none() && !s.browsing() && s.directory().unread(&s.route().scope) > 0 {
        // In a split, the split's (its row in the drawer marks the whole mailbox).
        let event = if s.splits().len() > 1 { Event::MarkSplitRead } else { Event::MarkAllRead(s.route().scope.clone()) };
        out.push(cmd(GoTo, w::MARK_ALL_READ, event, NO_KEYS));
    }
    // Gmail labels (round 5): a new one in the account in view (each Gmail account's, where
    // the view spans several), and Rename and Delete for the label in view.
    if s.finder().is_none() {
        let dir = s.directory();
        let gmail = |a: &&inbox_api::Account| a.info.kind == "google" && !super::dir::Rights::of(a).read_only();
        let here = match &s.route().scope {
            MailScope::Mailbox(id) => dir.mailbox(id),
            _ => None,
        };
        // A place of one account: its own; one that spans them (Inboxes, Sent, Spam…: no
        // account of its own), every Gmail account's.
        let accounts: Vec<&inbox_api::Account> = match here.filter(|b| !b.account.is_empty()) {
            Some(b) => dir.accounts.iter().filter(|a| a.info.id == b.account).filter(gmail).collect(),
            None => dir.accounts.iter().filter(gmail).collect(),
        };
        for a in &accounts {
            let label = if accounts.len() > 1 { format!("New label in {}…", a.info.name) } else { "New label…".to_owned() };
            out.push(cmd(Group::Settings, label, Event::LabelNew(a.info.id.clone()), NO_KEYS));
        }
        if let Some(b) = here.filter(|b| super::dir::Role::of(&b.role) == super::dir::Role::Other)
            && accounts.iter().any(|a| a.info.id == b.account)
        {
            out.push(cmd(Group::Settings, format!("Rename label “{}”…", b.name), Event::LabelRenameAsk { account: b.account.clone(), label: b.id.clone(), name: b.name.clone() }, NO_KEYS));
            out.push(cmd(Group::Settings, format!("Delete label “{}”…", b.name), Event::LabelDeleteAsk { account: b.account.clone(), label: b.id.clone(), name: b.name.clone() }, NO_KEYS));
        }
    }
    out.push(cmd(Group::Settings, "Add account", Event::AddAccount, NO_KEYS));
    out.push(cmd(Group::Settings, "New rule", Event::Rule(super::rules::Act::New(String::new())), NO_KEYS));
    if let MailScope::Mailbox(id) = &s.route().scope
        && s.can_pin(id.as_str())
    {
        let words = if s.is_pinned(id.as_str()) { w::UNPIN } else { w::PIN };
        out.push(cmd(Layout, format!("{words} “{}”", s.title()), Event::TogglePin(id.as_str().to_owned()), NO_KEYS));
    }
    if !settings.is_preset_default() {
        out.push(cmd(Group::Settings, format!("Reset to {}", spec.name), Event::ResetPreset, NO_KEYS));
    }
    if !settings.is_appearance_default() {
        out.push(cmd(Group::Settings, "Reset appearance", Event::ResetAppearance, NO_KEYS));
    }
    out.extend(s.split_commands());
    // The ways into the attachment browser from here (browse.rs).
    out.extend(super::browse::entries(s));
    out.extend(s.between_command());
    if let Some((n, _, _)) = s.unusual_senders() {
        let label = format!("Show {n} unusual {}", if n == 1 { "sender" } else { "senders" });
        out.push(cmd(Group::GoTo, label, Event::ShowUnusual, NO_KEYS));
    }
    out.push(cmd(Group::Settings, w::KEYBOARD_SHORTCUTS, Event::ToggleShortcuts, kb("shortcuts")));
    out.push(cmd(Group::Settings, format!("{}…", w::SEND_FEEDBACK), Event::SendFeedback, &[]));
    out.push(cmd(Group::Settings, format!("{}…", w::REPORT_ISSUE_ON_GITHUB), Event::ReportIssue, &[]));
    out
}

/// One group of the keyboard shortcuts sheet: its name, and each line's words and keys.
pub type SheetGroup = (&'static str, Vec<(String, String)>);

/// The keyboard shortcuts sheet (?): every key Crypt has, wherever it acts, in the groups of
/// Superhuman's sheet (Actions, Messages, Labels, Filters, Conversations, Go to, Compose,
/// Navigation, and Reading for the conversation's own), each line's keys read from the keys the
/// commands above bind, so it says what works. Cleanup, the screener and the attachment
/// browser put their own keys first while they're on screen.
pub fn sheet(s: &Mail) -> Vec<SheetGroup> {
    use crate::keys::{label, mac};
    let one = |h: &[Hotkey]| h.first().map(label).unwrap_or_default();
    let or = |a: &str, b: &str| format!("{a} or {b}");
    let pair = |a: &[Hotkey], b: &[Hotkey]| or(&one(a), &one(b));
    let both = |h: &[Hotkey]| h.iter().take(2).map(label).collect::<Vec<_>>().join(" or ");
    let line = |words: &str, keys: String| (words.to_owned(), keys);
    let mut out: Vec<SheetGroup> = Vec::new();
    let here = if s.cleaning() {
        Some(("Cleanup", clean_commands(s)))
    } else if s.screening() {
        Some(("New senders", screen_commands(s)))
    } else if s.reading_places() {
        Some(("Newsletters", reading_commands(s)))
    } else if s.suggesting() {
        Some(("Suggestions", suggest_commands(s)))
    } else if s.browsing() {
        Some(("Files", super::browse::commands(s)))
    } else {
        None
    };
    if let Some((name, commands)) = here {
        let lines = commands.iter().filter(|c| c.event != Event::ToggleShortcuts).filter_map(|c| c.chord.map(str::to_owned).or_else(|| c.keys.first().map(label)).map(|k| (c.label.clone(), k))).collect();
        out.push((name, lines));
    }
    let chips = CHIPS.iter().map(|k| one(k)).collect::<Vec<_>>().join(", ");
    out.push(("Actions", vec![
        line("Command menu", label(&COMMAND_MENU)),
        line("Search", one(&kb("find"))),
        line("Undo", one(&kb("undo"))),
        line("Redo", one(&kb("redo"))),
        line(w::KEYBOARD_SHORTCUTS, one(&kb("shortcuts"))),
        line("Select", one(&kb("pick"))),
        line("Select down or up", pair(EXTEND_DOWN, EXTEND_UP)),
        line("Clear selection", one(CLEAR_PICKS)),
        line("Select all", both(SELECT_ALL)),
    ]));
    out.push(("Messages", vec![
        line("New message", one(&kb("compose"))),
        line(w::REPLY_ALL, or(&one(&kb("reply_all")), &one(REPLY_ALL_HERE))),
        line(w::REPLY, one(&kb("reply"))),
        line(w::FORWARD, one(&kb("forward"))),
        line(w::OPEN_ATTACHMENTS, one(&kb("open_files"))),
        line(w::FOLD, one(&kb("fold_message"))),
        line("Show or fold all messages", one(&kb("all_messages"))),
        line(w::WRITE_DRAFT, one(WRITE)),
        line("Suggested actions & replies", chips),
    ]));
    out.push(("Reading", vec![
        line("Next or previous message", pair(&kb("next_message"), &kb("previous_message"))),
        line(w::MESSAGE_DETAILS, one(&kb("message_details"))),
        line(w::QUOTED, one(&kb("quoted_text"))),
        line(w::COPY_SENDER, one(&kb("copy_sender"))),
        line(w::FIRST_NEW, one(FIRST_NEW)),
        line(w::NEWEST, one(NEWEST)),
        line("Find in conversation", one(&kb("find_here"))),
        line("Page down or up", or("Space", if mac() { "⇧Space" } else { "Shift+Space" })),
        line("Print conversation…", label(&Hotkey::primary(Key::Char('p')))),
    ]));
    out.push(("Labels", vec![line(&w::asking(w::LABEL), one(&kb("label"))), line("Remove label", one(&kb("remove_label"))), line(&w::asking(w::MOVE_TO), one(&kb("move")))]));
    out.push(("Filters", vec![line("Unread", one(&kb("filter_unread"))), line("Starred", one(&kb("filter_starred")))]));
    out.push(("Conversations", vec![
        line(w::ARCHIVE, one(&kb("archive"))),
        line(w::UNARCHIVE, one(&kb("unarchive"))),
        line(&w::asking(w::REMIND), both(&kb("remind"))),
        line(w::STAR, one(&kb("star"))),
        line("Pin or unpin", one(&kb("pin"))),
        line("Watch or stop watching", one(&kb("watch"))),
        line("Mark as read or unread", one(&kb("read"))),
        line(w::DELETE, both(&kb("delete"))),
        line(w::SPAM, one(&kb("spam"))),
        line(w::MUTE, one(&kb("mute"))),
        line("Press the button of the row you moved to", one(&kb("row_action"))),
        line(w::NOT_NEEDED, one(&kb("not_needed"))),
        line(w::UNSUBSCRIBE, one(&kb("unsubscribe"))),
    ]));
    let go = |c: char| place_chord(c).to_owned();
    let sidebar_items = crate::parts::sidebar::shortcuts(s);
    let mut go_lines: Vec<(String, String)> = if !sidebar_items.is_empty() {
        sidebar_items
            .iter()
            .map(|item| line(&item.label, crate::parts::sidebar::shortcut_label(item.digit)))
            .collect()
    } else {
        let defaults = [
            ("Inbox", '1'),
            ("Later", '2'),
            ("Receipts & Records", '3'),
            ("Newsletters", '4'),
            ("Other", '5'),
            ("All mail", '6'),
            ("Done", '7'),
            ("Drafts", '8'),
            ("Sent", '9'),
            ("Starred", '0'),
        ];
        defaults
            .into_iter()
            .map(|(name, d)| line(name, crate::parts::sidebar::shortcut_label(d)))
            .collect()
    };
    go_lines.push(line("Switch accounts", if mac() { "⌥⌘1–9" } else { "Ctrl+Alt+1–9" }.to_owned()));
    go_lines.push(line(w::SNIPPETS, go(';')));
    go_lines.push(line("Labels", go('l')));
    // The drawer's key: with the sidebar standing beside the list there's none to open.
    if !crate::parts::sidebar::docked(s) {
        go_lines.push(line(w::FOLDERS, one(FOLDERS)));
    }
    out.push(("Go to", go_lines));
    out.push(("Compose", vec![
        line(w::SEND, one(SEND)),
        line(w::SEND_DONE, one(SEND_DONE)),
        line(&w::asking(w::SEND_LATER), or(&label(&Hotkey { key: Key::Char('l'), shift: true, primary: true }), if mac() { "⌥⌘↩" } else { "Ctrl+Alt+Enter" })),
        line("To", label(&Hotkey { key: Key::Char('o'), shift: true, primary: true })),
        line("Add Cc", one(ADD_CC)),
        line("Add Bcc", label(&Hotkey { key: Key::Char('b'), shift: true, primary: true })),
        line("Move to Bcc (an introduction)", label(&Hotkey { key: Key::Char('i'), shift: true, primary: true })),
        line("Subject", label(&Hotkey { key: Key::Char('s'), shift: true, primary: true })),
        line("Message", label(&Hotkey { key: Key::Char('m'), shift: true, primary: true })),
        line("Attach…", label(&Hotkey { key: Key::Char('a'), shift: true, primary: true })),
        line("From", or(&label(&Hotkey { key: Key::Char('f'), shift: true, primary: true }), if mac() { "⌥⌘F" } else { "Ctrl+Alt+F" })),
        line(&w::asking(w::FOLLOW_UP), label(&Hotkey { key: Key::Char('h'), shift: true, primary: true })),
        line(w::DISCARD_DRAFT, one(DISCARD)),
        line("Insert snippet", or(";", &label(&Hotkey::primary(Key::Char(';'))))),
    ]));
    out.push(("Navigation", vec![
        line("Next or previous conversation", pair(NEXT, PREVIOUS)),
        line(w::OPEN, both(OPEN)),
        line("Back", one(BACK)),
        line("Next or previous tab", pair(NEXT_TAB, PREVIOUS_TAB)),
        // The one way out of the list by the keys: its Tab goes to the next tab.
        line("To the sidebar, the top bar and back", "F6".to_owned()),
        line("First or last conversation", pair(FIRST, LAST)),
        line("Show or hide the sidebar", one(SIDEBAR)),
        line("Settings", one(SETTINGS)),
        line(w::CHECK_MAIL, one(CHECK_MAIL)),
        line("Bigger or smaller text", (if mac() { "⌘+ or ⌘−" } else { "Ctrl+Plus or Ctrl+Minus" }).to_owned()),
        line("Actual size", if mac() { "⌥⌘0" } else { "Ctrl+Alt+0" }.to_owned()),
    ]));
    out
}

/// ⌘↑ and ⌘↓: further than any list, so the cursor stops at its first or last row.
const JUMP: i32 = 1_000_000;

/// Settings' Snippets, where G ; opens it.
pub const SNIPPETS_SECTION: &str = "snippets";

/// Where L and V file a conversation, in the order a person looks: their own labels and folders
/// A to Z, then Done, All mail, Spam and Trash. Never Drafts, Sent, Starred or the app's own
/// Reminders: nothing is filed there by hand (Move to Drafts was offered on IMAP).
fn filing_order<'a>(dir: &super::dir::Dir, ids: &'a [String]) -> Vec<&'a String> {
    use super::dir::Role as R;
    let mut out: Vec<(u8, String, &String)> = ids
        .iter()
        .filter_map(|id| {
            let b = dir.boxes.iter().find(|b| b.id == *id);
            let rank = match b.map(|b| (R::of(&b.role), b.name == inbox_api::SNOOZE_LABEL)) {
                Some((_, true)) | Some((R::Drafts | R::Sent | R::Starred, _)) => return None,
                Some((R::Other, _)) | None => 0,
                Some((R::Inbox, _)) => 1,
                Some((R::Archive, _)) => 2,
                Some((R::All, _)) => 3,
                Some((R::Junk, _)) => 4,
                Some((R::Trash, _)) => 5,
            };
            Some((rank, b.map(|b| b.name.to_lowercase()).unwrap_or_default(), id))
        })
        .collect();
    out.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    out.into_iter().map(|(_, _, id)| id).collect()
}

/// The verb "Go to date…" puts before the field.
pub const DATE_VERB: &str = "Go to date ";

/// The verb "Remind me…" puts before the field.
pub const REMIND_VERB: &str = "Remind me ";

/// "Remind me …": the times it offers, narrowed by what's typed ("tomorrow", "in 3 days").
pub(super) fn remind_matches(s: &Mail, query: &str) -> Option<Vec<Command>> {
    let rest = query.strip_prefix(REMIND_VERB)?.trim().to_lowercase();
    let clock = s.clock();
    let mut times = remind_choices(clock);
    times.retain(|(t, _)| rest.is_empty() || t.to_lowercase().contains(&rest));
    let row = |(t, at): (&str, i64)| cmd(Group::Conversation, format!("{REMIND_VERB}{t} · {}", remind_when(clock, at)), Event::Remind(at), NO_KEYS);
    // A time typed as send later takes it ("friday 3pm", "in 4 hours"), with the presets it names.
    if let Some(at) = typed_when(clock, &rest).filter(|at| times.iter().all(|t| t.1 != *at)) {
        // Its day in words and, at the row's end, when it is, as the presets show theirs.
        let ahead = (clock.day_start(at, 0) - clock.day_start(clock.now_ms, 0) + 43_200_000).div_euclid(86_400_000);
        let day = match ahead {
            0 => "Today".to_owned(),
            1 => "Tomorrow".to_owned(),
            2..=6 => clock.render("EEEE", at),
            n => format!("In {n} days"),
        };
        let when = if ahead <= 1 { clock.time(at) } else { clock.full_date(at) };
        let mut out = vec![cmd(Group::Conversation, format!("{REMIND_VERB}{day} · {when}"), Event::Remind(at), NO_KEYS)];
        out.extend(times.into_iter().map(row));
        return Some(out);
    }
    Some(times.into_iter().map(row).collect())
}

/// Remind me's choices, soonest first and none twice: Superhuman's tomorrow, this weekend and
/// next week (each at 8:00 AM), with later today while a working evening is left and a month on.
fn remind_choices(clock: &inbox_core::LocalClock) -> Vec<(&'static str, i64)> {
    let mut times = Vec::new();
    // Three hours on, while that's still today's working hours.
    let soon = clock.now_ms + 3 * 3_600_000;
    if soon < clock.at(0, 20, 0) {
        times.push(("Later today", soon));
    }
    times.push(("Tomorrow", clock.at(1, 8, 0)));
    // Monday is 0: Saturday morning while the weekend is still ahead (on Friday it's tomorrow).
    let weekday = i64::from(clock.civil(clock.now_ms).weekday);
    if weekday < 4 {
        times.push(("This weekend", clock.at(5 - weekday, 8, 0)));
    }
    // Next Monday, unless that's tomorrow.
    if weekday < 6 {
        times.push(("Next week", clock.at(7 - weekday, 8, 0)));
    }
    times.push(("In a month", clock.at(30, 8, 0)));
    times.sort_by_key(|t| t.1);
    times.dedup_by_key(|t| t.1);
    times
}

/// When a choice comes back, as its row says it: the time today or tomorrow, the weekday and time
/// within the week ("Sat 8:00 AM"), the date and time after that.
fn remind_when(clock: &inbox_core::LocalClock, at: i64) -> String {
    // Whole days apart, rounded across a clock change (a 23 or 25 hour day).
    match (clock.day_start(at, 0) - clock.day_start(clock.now_ms, 0) + 43_200_000).div_euclid(86_400_000) {
        0 | 1 => clock.time(at),
        2..=6 => format!("{} {}", clock.render("EEE", at), clock.time(at)),
        _ => clock.full_date(at),
    }
}

/// The verb "Remind me if no reply…" puts before the field.
pub const FOLLOW_VERB: &str = "Remind me if no reply ";

/// "Remind me if no reply …": in two days, three or a week (each at 8:00 AM), or a time typed as
/// Remind me reads it. Set while writing, it's counted from when the message goes.
pub(super) fn followup_matches(s: &Mail, query: &str) -> Option<Vec<Command>> {
    let rest = query.strip_prefix(FOLLOW_VERB)?.trim().to_lowercase();
    // The presets follow the command (commands::build): on a conversation, only where the person
    // wrote last; while writing, the message will be the newest.
    let writing = s.composing_new() || matches!(s.reply(), Reply::Open { .. });
    if !writing && !matches!(s.cursor(), Some(Item::Thread(key)) if s.can_follow_up(&key)) {
        return Some(Vec::new());
    }
    let clock = s.clock();
    let mut times: Vec<(&str, i64)> = vec![("In 2 days", clock.at(2, 8, 0)), ("In 3 days", clock.at(3, 8, 0)), ("In a week", clock.at(7, 8, 0))];
    times.retain(|(t, _)| rest.is_empty() || t.to_lowercase().contains(&rest));
    let mut out = Vec::new();
    if let Some(at) = typed_when(clock, &rest).filter(|at| times.iter().all(|t| t.1 != *at)) {
        out.push(cmd(Group::Conversation, format!("{FOLLOW_VERB}{}", clock.when(at)), Event::FollowUp(at), NO_KEYS));
    }
    out.extend(times.into_iter().map(|(t, at)| cmd(Group::Conversation, format!("{FOLLOW_VERB}{t} · {}", clock.when(at)), Event::FollowUp(at), NO_KEYS)));
    Some(out)
}

/// A time typed so far, as the clock reads it, or with its last word read as the unit of time it
/// starts ("in 2 mi" is two minutes on): the choice holds while a word is typed, not gone for a
/// keystroke and back.
/// A time ending in "a" or "p" ("fri 3p", "9:30a") is read as AM or PM, and a weekday's first
/// letters as the weekday, so "f", "fri", "fri 3", "fri 3p" and "fri 3pm" are one choice all the
/// way, never a line saying it isn't a time between two that are.
fn typed_when(clock: &inbox_core::LocalClock, rest: &str) -> Option<i64> {
    const DAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
    clock.parse_when(rest).or_else(|| {
        let (head, last) = rest.rsplit_once(' ').unwrap_or(("", rest));
        let half = last.strip_suffix(['a', 'p']).filter(|t| t.ends_with(|c: char| c.is_ascii_digit()));
        if half.is_some() {
            return clock.parse_when(&format!("{rest}m"));
        }
        // "8 p": the hour and its half a space apart.
        if matches!(last, "a" | "p") && head.ends_with(|c: char| c.is_ascii_digit()) {
            return clock.parse_when(&format!("{head}{last}m"));
        }
        let unit = ["minutes", "hours", "days", "weeks"].into_iter().filter(|unit| !head.is_empty() && !last.is_empty() && unit.starts_with(last)).find_map(|unit| clock.parse_when(&format!("{head} {unit}")));
        unit.or_else(|| {
            let day = DAYS.into_iter().find(|d| !last.is_empty() && last.chars().all(|c| c.is_ascii_alphabetic()) && d.starts_with(last))?;
            clock.parse_when(&if head.is_empty() { day.to_owned() } else { format!("{head} {day}") })
        })
    })
}

/// What the field under a time's verb shows while nothing is typed: words Remind me reads.
pub fn time_hint(verb: &str) -> Option<&'static str> {
    [REMIND_VERB, FOLLOW_VERB, LATER_VERB].contains(&verb).then_some("Try: 8 am, fri 3pm, in 2 days")
}

/// The verb "Send later…" puts before the field.
pub const LATER_VERB: &str = "Send later ";

/// "Send later …" while writing: later today, the composer's two mornings, and a time typed as
/// Remind me reads it ("friday 3pm", "in 4 hours"). The engine takes a time at least a minute on.
pub(super) fn later_matches(s: &Mail, query: &str) -> Option<Vec<Command>> {
    let rest = query.strip_prefix(LATER_VERB)?.trim().to_lowercase();
    let clock = s.clock();
    let mut times: Vec<(String, i64)> = Vec::new();
    let soon = clock.now_ms + 3 * 3_600_000;
    if soon < clock.at(0, 20, 0) {
        times.push(("Later today".into(), soon));
    }
    for (words, at) in crate::compose::later_choices(clock) {
        times.push((words.to_owned(), at));
    }
    times.retain(|(t, _)| rest.is_empty() || t.to_lowercase().contains(&rest));
    times.sort_by_key(|t| t.1);
    let mut out = Vec::new();
    if let Some(at) = typed_when(clock, &rest).filter(|at| times.iter().all(|t| t.1 != *at)) {
        out.push(cmd(Group::Conversation, format!("{LATER_VERB}{}", clock.when(at)), Event::SendLater(at), NO_KEYS));
    }
    out.extend(times.into_iter().map(|(t, at)| cmd(Group::Conversation, format!("{LATER_VERB}{t} · {}", clock.when(at)), Event::SendLater(at), NO_KEYS)));
    Some(out)
}

/// "March 2019", "mar 2019", "2019-03", "3/2019", "2019": the start of the month (or year)
/// after the one named, in the person's zone, and how to say it ("March 2019").
pub fn parse_month(words: &str) -> Option<(i64, String)> {
    const NAMES: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    let lower = words.trim().to_lowercase();
    let parts: Vec<&str> = lower.split(|ch: char| ch.is_whitespace() || ch == '-' || ch == '/' || ch == ',' || ch == '.').filter(|p| !p.is_empty()).collect();
    // Every word is a month's name (three letters or more), a month's number or a year: a
    // word that's neither ("Smarch") isn't a date it understands (6W3), not a year alone.
    let month_word = |p: &str| p.len() >= 3 && NAMES.iter().any(|name| name.starts_with(p));
    if parts.iter().any(|p| p.chars().any(char::is_alphabetic) && !month_word(p)) {
        return None;
    }
    let year = parts.iter().find_map(|p| (p.len() == 4).then(|| p.parse::<i16>().ok()).flatten())?;
    let month = parts.iter().find_map(|p| {
        if let Ok(n) = p.parse::<i8>() { (1..=12).contains(&n).then_some(n) } else { NAMES.iter().position(|name| p.len() >= 3 && name.starts_with(p)).map(|i| i as i8 + 1) }
    });
    let (to_y, to_m) = match month { Some(12) => (year + 1, 1), Some(mm) => (year, mm + 1), None => (year + 1, 1) };
    let start = jiff::civil::Date::new(to_y, to_m, 1).ok()?.to_zoned(inbox_core::time::zone()).ok()?.timestamp().as_millisecond();
    let label = match month { Some(mm) => format!("{} {year}", { let n = NAMES[mm as usize - 1]; let mut s = n[..1].to_uppercase(); s.push_str(&n[1..]); s }), None => year.to_string() };
    Some((start, label))
}

/// New label… and Rename…: the words typed after the verb as the one command, or nothing yet.
pub(super) fn label_matches(s: &Mail, query: &str) -> Option<Vec<Command>> {
    let (account, target) = s.label_for()?;
    let verb = match target {
        None => super::NEW_LABEL_VERB.to_owned(),
        Some((_, name)) => format!("Rename “{name}” to "),
    };
    let rest = query.strip_prefix(&verb)?.trim();
    if rest.is_empty() {
        return Some(Vec::new());
    }
    Some(vec![match target {
        None => cmd(Group::Settings, format!("Create label “{rest}”"), Event::LabelCreate { account: account.clone(), name: rest.to_owned() }, NO_KEYS),
        Some((label, from)) => cmd(Group::Settings, format!("Rename to “{rest}”"), Event::LabelRename { account: account.clone(), label: label.clone(), name: rest.to_owned(), from: from.clone() }, NO_KEYS),
    }])
}

/// "Go to date …" as typed: the one place it would go, or nothing yet.
pub(super) fn date_matches(_s: &Mail, query: &str) -> Option<Vec<Command>> {
    let lower = query.to_lowercase();
    let rest = lower.strip_prefix(&DATE_VERB.to_lowercase())?;
    Some(parse_month(rest).map(|(before_ms, label)| vec![cmd(Group::GoTo, format!("Go to {label}"), Event::GoToDate { before_ms, label }, NO_KEYS)]).unwrap_or_default())
}

/// One search: the menu's words as a single row that opens search's place with them.
pub(super) fn mail_matches(_s: &Mail, query: &str) -> Vec<Command> {
    let q = query.trim();
    // L and V put "Label as " and "Move to " there: words for a label, not a search; "Go to
    // date " a month.
    let lower = q.to_lowercase();
    if q.is_empty() || lower.starts_with("label as") || lower.starts_with("move to") || lower.starts_with("go to date") || lower.starts_with("new label in") || lower.starts_with("remind me") || _s.label_for().is_some() {
        return Vec::new();
    }
    vec![cmd(Group::Mail, format!("Search mail for “{q}”"), Event::FindWith(q.to_owned()), NO_KEYS)]
}

/// The commands whose group and label contain every word of `query`, case-insensitively. A
/// group's matches stay together, so the menu draws its heading once (B11): groups by their
/// best match's rank, Go to first where two rank the same, and within one as they rank now
/// (tier, then shorter name). An action on the conversation named after a label or folder
/// ("Label as Projects", "Move to Projects") only shows once the words start with its verb (as
/// L and V type them), so a person going to a place by its name never changes their mail (2B3).
pub(super) fn filter(commands: Vec<Command>, query: &str) -> Vec<Command> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        // One heading a group with nothing typed too: each group's rows where it first comes, in
        // the build's order.
        let mut groups: Vec<(Group, Vec<Command>)> = Vec::new();
        for c in commands {
            match groups.iter_mut().find(|(g, _)| *g == c.group) {
                Some((_, list)) => list.push(c),
                None => groups.push((c.group, vec![c])),
            }
        }
        return groups.into_iter().flat_map(|(_, list)| list).collect();
    }
    let first = words[0].as_str();
    // Where a person names it by its initials ("md", Mark done; "ks", Keyboard shortcuts): one
    // word of letters, after every match by words.
    let initials = |label: &str| -> String { label.split(|ch: char| !ch.is_alphanumeric()).filter_map(|w| w.chars().next()).flat_map(char::to_lowercase).collect() };
    let by_initials = words.len() == 1 && first.chars().count() >= 2 && first.chars().all(char::is_alphabetic);
    let hay = |c: &Command| format!("{} {} {}", c.group.name(), c.label, alias(&c.event)).to_lowercase();
    let named_action = |label: &str| -> Option<&'static str> {
        [("label as ", "label"), ("remove label ", "remove"), ("move to ", "move")].into_iter().find(|(p, _)| label.to_lowercase().starts_with(p)).map(|(_, verb)| verb)
    };
    // What starts with the words comes first: the whole name, then one of its words or of the
    // other words it goes by ("arch": Mark done, as Archive, before Search this mailbox, 4R4).
    let typed = words.join(" ");
    let tier = |c: &Command| {
        let label = c.label.to_lowercase();
        if label.starts_with(&typed) {
            0
        } else if label.split(|ch: char| !ch.is_alphanumeric()).any(|w| w.starts_with(first)) || alias(&c.event).split(' ').any(|w| w.starts_with(first)) || by_initials && initials(&label).starts_with(first) {
            // A word of its own, or one another app calls it ("arch": Mark done, as Archive), or
            // its initials ("ks"), before the words found inside another ("ks" in Larkspur).
            1
        } else {
            2
        }
    };
    // Within a tier the closest name first: "arch" is Archive before "Archive in Work". L's and
    // V's verb alone ("Move to "): the places in the order they were built (filing_order).
    let verb_only = ["label as", "move to", "remove label"].contains(&typed.as_str());
    let rank = |c: &Command| (tier(c), if tier(c) < 2 && !(verb_only && named_action(&c.label).is_some()) { c.label.chars().count() } else { 0 });
    // A group's matches stay together, so the menu draws its heading once: groups by their best
    // match's rank, Go to first where two rank the same (a place still wins over acting on
    // mail), and each group's matches by rank, a tie keeping the build's order.
    let mut groups: Vec<(Group, Vec<Command>, (i32, usize))> = Vec::new();
    // L's and V's list is of places alone, not what "Move" else heads (Next conversation).
    let verb = ["label as", "move to", "remove label"].into_iter().find(|v| typed.starts_with(v));
    for c in commands.into_iter().filter(|c| {
        if verb.is_some_and(|v| c.group != Group::Mail && !c.label.to_lowercase().starts_with(v)) {
            return false;
        }
        let hay = hay(c);
        (words.iter().all(|w| hay.contains(w.as_str())) || by_initials && initials(&c.label).starts_with(first)) && named_action(&c.label).is_none_or(|verb| verb.starts_with(first))
    }) {
        let r = rank(&c);
        match groups.iter_mut().find(|(g, ..)| *g == c.group) {
            Some((_, list, best)) => {
                list.push(c);
                *best = (*best).min(r);
            }
            None => groups.push((c.group, vec![c], r)),
        }
    }
    groups.sort_by_key(|(g, _, best)| (*best, *g != Group::GoTo));
    let mut out = Vec::new();
    for (_, mut list, _) in groups {
        list.sort_by_key(|c| rank(c));
        out.extend(list);
    }
    out
}

/// Other words a person types for a command: the words other mail apps (Superhuman, Gmail, Mail)
/// use for it, and those a person says ("compose", "trash", "preferences").
pub(crate) fn alias(event: &Event) -> &'static str {
    use crate::compose::Mode;
    match event {
        Event::Archive => "archive done",
        Event::Unarchive => "not done unarchive archive move back inbox",
        Event::CommandsWith(v) if v == REMIND_VERB => "snooze later defer",
        Event::CommandsWith(v) if v == LATER_VERB => "schedule",
        Event::CommandsWith(v) if v == FOLLOW_VERB => "follow up nudge",
        Event::CommandsWith(v) if v == DATE_VERB => "jump month year when older",
        Event::CommandsWith(v) if v.starts_with("Label") => "tag categorize categorise",
        Event::CommandsWith(v) if v.starts_with("Move") => "folder file",
        Event::Label { .. } => "tag",
        Event::MoveTo(_) => "folder file",
        Event::Mute(_) => "silence ignore",
        Event::Block(_) => "sender spam",
        Event::Delete => "trash bin remove",
        Event::Spam(_) => "junk",
        Event::ToggleStar => "flag favourite favorite",
        Event::ToggleRead => "seen",
        Event::Compose(Mode::New) => "compose write new email draft",
        Event::Compose(Mode::Reply) => "respond answer",
        Event::Compose(Mode::ReplyAll) => "respond answer everyone",
        Event::Compose(Mode::Forward) => "fwd share pass on",
        Event::SendMessage => "deliver",
        Event::SendAndDone => "deliver archive",
        Event::ShowCc => "carbon copy blind",
        Event::DiscardDraft => "delete throw away cancel",
        Event::Undo => "revert",
        Event::ClearPicks => "deselect unselect none",
        Event::PickAll | Event::PickEverything => "everything",
        Event::ToggleAt => "expand collapse fold unfold",
        Event::ToggleAll => "expand collapse fold unfold every thread",
        Event::OpenFiles => "files attachment links download",
        Event::DetailsAt => "headers info",
        Event::QuoteAt => "quote trimmed",
        Event::CopySender => "email address",
        Event::FindHere => "search in conversation",
        Event::Print | Event::PrintAll => "pdf paper",
        Event::FirstNew | Event::Newest => "jump latest bottom",
        Event::Unsubscribe(_) => "unsub mailing list stop emails",
        Event::AnswerInvitationAt(_) => "rsvp invite event calendar",
        Event::TogglePlain | Event::OpenInBrowser => "html text web",
        Event::Move(_) => "jump top bottom",
        Event::Back => "escape return list",
        Event::StepTab(_) | Event::SetTab(_) => "split",
        Event::FindOpen => "find look for",
        Event::Filter(_) => "show only",
        Event::SetBundles(_) => "group newsletters bundle",
        Event::ToggleViewLayout | Event::SetViewLayout(_) => "layout reading pane side by side columns three pane outlook list beside full width",
        Event::SetRowLines(_) => "row layout 1 line 2 lines auto rows compact list density",
        Event::SetListDividers(_) => "lines dividers separators rules borders list rows between emails",
        Event::SetDensity(_) => "spacing compact comfortable rows",
        Event::SetAppearance(_) => "mode theme night",
        Event::SetTheme(_) => "theme colours colors palette scheme look",
        Event::ThemesFolder | Event::NewTheme => "theme colours colors custom file folder json make own",
        Event::SetAccent(_) => "colour color highlight",
        Event::SetTextSize(_) => "font zoom bigger smaller larger",
        Event::OpenSettings => "preferences options configure",
        Event::OpenSettingsAt("accounts-heading") => "preferences add remove sign out gmail google outlook microsoft icloud imap",
        Event::OpenSettingsAt("signatures") => "preferences signature identity alias from name",
        Event::OpenSettingsAt(SNIPPETS_SECTION) => "preferences canned saved replies templates text",
        Event::OpenSettingsAt("mac-heading") => "preferences notifications notify new mail sound badge dock open at login startup email links default mail app keep running background",
        Event::OpenSettingsAt("quiet-hours") | Event::SetQuietHours(_) => "quiet hours do not disturb dnd mute silence schedule night sleep notifications alerts",
        Event::OpenSettingsAt("appearance-heading") => "preferences theme dark light mode accent colour color density text size font",
        Event::OpenSettingsAt("inbox-heading") => "preferences bundles sign-in codes",
        Event::OpenSettingsAt("images") => "preferences pictures remote images load trackers privacy",
        Event::OpenSettingsAt("settings-phone") => "preferences phone mobile connect get mail on my phone qr code scan lost pair ios",
        Event::OpenSettingsAt("advanced") => "preferences opencode agents mcp servers google client devices remote access browser",
        Event::OpenSettingsAt(h) if *h == super::rules::SECTION => "preferences filters automation autopilot",
        Event::CheckMail => "refresh sync fetch reload get new mail",
        Event::MarkAllRead(_) | Event::MarkSplitRead => "clear unread",
        Event::LabelNew(_) => "create tag folder",
        Event::AddAccount => "sign in log in login connect gmail google outlook microsoft icloud imap",
        Event::TogglePin(_) => "tab",
        Event::ToggleShortcuts => "keys hotkeys help cheat sheet",
        Event::OpenReceiptsExport => "export csv spend summary download receipts records",
        Event::ShowUnusual => "unusual sender warning lookalike impostor new address",
        Event::SendFeedback => "github public bug report problem feedback help idea suggestion",
        Event::ReportIssue => "github public bug problem help crash broken issue",
        Event::Clean(super::clean::Act::Open) => "cleanup tidy senders newsletters unsubscribe",
        Event::Screen(super::screen::Act::Turn(_)) => "screener new senders first-time unknown",
        Event::Screen(super::screen::Act::Open) => "screener new senders",
        Event::Suggest(super::suggest::Act::Open) => "suggestions recommendations adaptive triage demote promote",
        Event::SetNavigator(_) => "sidebar column right person contact",
        Event::ToggleSwitcher => "folders switch mailbox sidebar menu drawer labels",
        Event::Write(_) => "ai write reply compose opencode help",
        Event::Chip(_) => "quick short reply",
        Event::RunAiAction { .. } => "suggested action quick reply ai",
        Event::Snippet(_) => "snippet canned saved reply template",
        Event::Rule(super::rules::Act::New(_)) => "rule rules autopilot filter automate automation when if",
        Event::Split(_) => "tab split saved search filter tab",
        Event::Glance(crate::mail::smart::Act::CopyCode(..)) => "otp 2fa verification sign-in login passcode",
        Event::Glance(crate::mail::smart::Act::SignIn(..)) => "magic link sign-in login log in verify",
        Event::Link(_) => "url address web",
        Event::CommandsWith(v) if v == super::links::PICK_VERB => "url address web",
        Event::Contributed(id) => crate::contributed::words(id),
        Event::Files(_) => "attachments documents pictures photos",
        Event::ForwardAttachment => "eml original",
        _ => "",
    }
}

/// Cleanup's command, and its place's name.
pub const CLEAN_UP: &str = "Clean up inbox";
const CLEAN_DONE: &[Hotkey] = &[ch('e')];
const CLEAN_UNSUBSCRIBE: &[Hotkey] = &[ch('u'), Hotkey::primary(Key::Char('u'))];
const CLEAN_KEEP: &[Hotkey] = &[ch('y')];
const CLEAN_SHOW: &[Hotkey] = &[Hotkey::plain(Key::Enter)];
const CLEAN_CLOSE: &[Hotkey] = &[Hotkey::plain(Key::Escape)];

const SCREEN_YES: &[Hotkey] = &[ch('y')];
const SCREEN_NO: &[Hotkey] = &[ch('n')];

/// The screener's commands, for the sender under its cursor (mail/screen.rs keys them too).
fn suggest_commands(s: &Mail) -> Vec<Command> {
    use super::suggest::Act;
    use Group::*;
    let mut out = Vec::new();
    if let Some(r) = s.suggestions().get(s.suggest_at()).copied() {
        out.push(cmd(
            Conversation,
            format!("{} ({})", super::suggest::kind_action_label(r.kind), r.name),
            Event::Suggest(Act::Primary),
            &[],
        ));
        out.push(cmd(
            Conversation,
            format!("Dismiss suggestion for {}", r.name),
            Event::Suggest(Act::Dismiss),
            &[],
        ));
        out.push(cmd(
            Conversation,
            format!("Show mail from {}", r.name),
            Event::Suggest(Act::Show),
            &[],
        ));
    }
    out.push(cmd(GoTo, "Back to the inbox", Event::Suggest(Act::Close), CLEAN_CLOSE));
    out.push(cmd(Settings, w::KEYBOARD_SHORTCUTS, Event::ToggleShortcuts, SHORTCUTS));
    out
}

fn screen_commands(s: &Mail) -> Vec<Command> {
    use super::screen::Act;
    use Group::*;
    let mut out = Vec::new();
    if let Some(g) = s.screened().get(s.screen_at()).copied() {
        out.push(cmd(Conversation, format!("Let {}'s mail into the inbox", g.name), Event::Screen(Act::Yes), SCREEN_YES));
        out.push(cmd(Conversation, format!("Keep {}'s mail out of the inbox", g.name), Event::Screen(Act::No), SCREEN_NO));
        out.push(cmd(Conversation, format!("Show mail from {}", g.name), Event::Screen(Act::Show), CLEAN_SHOW));
    }
    out.push(cmd(GoTo, "Back to the inbox", Event::Screen(Act::Close), CLEAN_CLOSE));
    out.push(cmd(Settings, "Stop screening new senders", Event::Screen(Act::Turn(false)), NO_KEYS));
    out.push(cmd(Settings, w::KEYBOARD_SHORTCUTS, Event::ToggleShortcuts, SHORTCUTS));
    out
}

const READING_MUTE: &[Hotkey] = &[Hotkey::plain(Key::Char('m'))];

/// The commands for the newsletter under the cursor (mail/reading.rs keys them too).
fn reading_commands(s: &Mail) -> Vec<Command> {
    use super::reading::Act;
    use Group::*;
    let mut out = Vec::new();
    let at = s.reading_at();
    if let Some((_, n)) = s.reading_rows().get(at).copied() {
        let kept = s.reading_stands(n) == super::reading::Stands::Kept;
        out.push(cmd(Conversation, format!("{} {}", if kept { "Don't keep" } else { "Keep" }, n.name), Event::Reading(Act::Keep(at)), CLEAN_KEEP));
        let muted = s.sender_muted(&n.account, &n.sender);
        out.push(cmd(Conversation, format!("{} {}", if muted { "Unmute" } else { "Mute" }, n.name), Event::Reading(Act::Mute(at)), READING_MUTE));
        if n.unsubscribe.is_some() {
            out.push(cmd(Conversation, format!("Unsubscribe from {}", n.name), Event::Reading(Act::Unsubscribe(at)), CLEAN_UNSUBSCRIBE));
        }
        out.push(cmd(Conversation, format!("Show mail from {}", n.name), Event::Reading(Act::Show), CLEAN_SHOW));
    }
    out.push(cmd(GoTo, "Back to Newsletters", Event::Reading(Act::Close), CLEAN_CLOSE));
    out.push(cmd(Settings, w::KEYBOARD_SHORTCUTS, Event::ToggleShortcuts, SHORTCUTS));
    out
}

/// Cleanup's commands, for the sender under its cursor (mail/clean.rs keys them too).
fn clean_commands(s: &Mail) -> Vec<Command> {
    use super::clean::Act;
    use Group::*;
    let mut out = Vec::new();
    if let Some(g) = s.clean_groups().and_then(|gs| gs.get(s.clean_at()).copied()) {
        out.push(cmd(Conversation, format!("Mark all from {} done", g.name), Event::Clean(Act::Done), CLEAN_DONE));
        if s.clean_way(g).is_some() {
            out.push(cmd(Conversation, format!("Unsubscribe from {} and mark all done", g.name), Event::Clean(Act::Unsubscribe), CLEAN_UNSUBSCRIBE));
        }
        out.push(cmd(Conversation, format!("Keep {}", g.name), Event::Clean(Act::Keep), CLEAN_KEEP));
        out.push(cmd(Conversation, format!("Show mail from {}", g.name), Event::Clean(Act::Show), CLEAN_SHOW));
    }
    out.push(cmd(GoTo, "Close Cleanup", Event::Clean(Act::Close), CLEAN_CLOSE));
    out.push(cmd(Settings, w::KEYBOARD_SHORTCUTS, Event::ToggleShortcuts, SHORTCUTS));
    out
}

impl Mail {
    /// The open conversation's messages: whether every one shows in full (⇧O folds them all but
    /// the newest), or not (⇧O opens them all). None for a conversation of one.
    pub fn all_messages_open(&self) -> Option<bool> {
        let page = self.reader().page.as_ref()?;
        (page.messages.len() > 1).then(|| (0..page.messages.len()).all(|i| self.shows_in_full(page, i)))
    }

    /// ⌘O's files (Superhuman's Open Links & Attachments): those of the message the keys are on,
    /// else of the newest message shown in full that has any, as their rows list them (not inline
    /// pictures, an invitation's calendar file or a signature's image). The reader's own ⌘O
    /// (parts/thread.rs) follows the same rules.
    pub fn files_to_open(&self) -> Option<(String, Vec<String>)> {
        if !matches!(self.selection(), Selection::Reading { .. }) {
            return None;
        }
        let page = self.reader().page.as_ref()?;
        let shown: Vec<&inbox_api::ReaderMessage> = page.messages.iter().enumerate().filter(|(i, _)| self.shows_in_full(page, *i)).map(|(_, m)| m).collect();
        let rows = |m: &inbox_api::ReaderMessage| {
            let invited = self.invitation(m).is_some();
            let mut parts: Vec<String> = m.header.attachments.iter().filter(|a| !a.inline && !(invited && super::invite::calendar_file(&a.mime, &a.name)) && super::files::signature_part(&a.name, &a.mime).is_none()).map(|a| a.id.clone()).collect();
            parts.sort_by_cached_key(|p| super::files::part_order(p));
            parts
        };
        let at = self.reader_at().and_then(|id| shown.iter().find(|m| m.header.id == id)).filter(|m| !rows(m).is_empty());
        let m = at.or_else(|| shown.iter().rev().find(|m| !rows(m).is_empty()))?;
        Some((m.header.id.clone(), rows(m)))
    }

    /// Whether a reminder can be set on what the keys are on, or on any of those picked.
    pub fn offers_reminder(&self) -> bool {
        self.commands().iter().any(|c| matches!(&c.event, Event::CommandsWith(verb) if verb == REMIND_VERB))
            // (Offered for picked mail wherever it is; which of it can have one is asked only later.)
            && (!self.picking() || self.picked().iter().any(|k| self.can_remind(k)))
    }

    /// What a key does, given the state: the command menu's own keys while it's open, Escape
    /// closing what's on top, then the command bound to the key. None leaves the key alone.
    pub fn event_for_key(&self, key: Hotkey) -> Option<Event> {
        self.event_for_key_in(None, key)
    }

    /// Like `event_for_key`, reusing a pre-built `commands()` slice when the caller checks many
    /// shortcuts at once (e.g. menu bar sync).
    pub fn event_for_key_in(&self, prebuilt: Option<&[Command]>, key: Hotkey) -> Option<Event> {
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
            // The first run's page has the Settings button: its key too.
            Overlay::AddAccount { .. } if self.directory().none() && SETTINGS.contains(&key) => return Some(Event::OpenSettings),
            Overlay::Settings | Overlay::AddAccount { .. } => return (key.key == Key::Escape).then_some(Event::CloseOverlay),
            // The rule sheet: Escape shrinks Delete's confirm back, else closes (to Settings when
            // it came from there); ⌘↩ presses its primary button.
            Overlay::Rule { .. } => {
                return match key {
                    Hotkey { key: Key::Escape, .. } if self.rules().sheet.as_ref().is_some_and(|s| s.confirm) => Some(Event::Rule(super::rules::Act::AskDelete(false))),
                    Hotkey { key: Key::Escape, .. } => Some(Event::CloseOverlay),
                    Hotkey { key: Key::Enter, primary: true, shift: false } => Some(Event::Rule(super::rules::Act::Primary)),
                    _ => None,
                };
            }
            // "Delete label?": Return deletes, Escape keeps it.
            Overlay::DeleteLabel { .. } => {
                return match key.key {
                    Key::Escape => Some(Event::CloseOverlay),
                    Key::Enter => Some(Event::LabelDeleteConfirm),
                    _ => None,
                };
            }
            // The same of a sender's mail.
            Overlay::DeleteSender { id, .. } => {
                return match key.key {
                    Key::Escape => Some(Event::CloseOverlay),
                    Key::Enter => Some(Event::Sender(id.clone(), super::fold::Act::DeleteAsked)),
                    _ => None,
                };
            }
            Overlay::Switcher { .. } => {
                return match key {
                    Hotkey { key: Key::Escape | Key::Right, .. } => Some(Event::CloseOverlay),
                    // What opened it in a narrow window closes it.
                    k if SIDEBAR.contains(&k) => Some(Event::CloseOverlay),
                    Hotkey { key: Key::Up | Key::Char('k'), primary: false, .. } => Some(Event::SwitcherMove(-1)),
                    Hotkey { key: Key::Down | Key::Char('j'), primary: false, .. } => Some(Event::SwitcherMove(1)),
                    Hotkey { key: Key::Enter, .. } => Some(Event::SwitcherRun),
                    // G and a letter go as they do from the list.
                    Hotkey { key: Key::Char(c), primary: false, .. } if self.going() => Some(Event::Go(c)),
                    k if k == GO => Some(Event::GoNext),
                    _ => None,
                };
            }
            Overlay::None => {}
            // The keyboard shortcuts sheet: Escape or ? closes it; nothing else reaches the mail.
            Overlay::Shortcuts => {
                return match key.key {
                    Key::Escape => Some(Event::CloseOverlay),
                    _ if SHORTCUTS.contains(&key) => Some(Event::ToggleShortcuts),
                    _ => None,
                };
            }
            // Receipts & Records Export & Spend Summary / Newsletters Clean up modals: Escape closes.
            Overlay::ReceiptsExport => {
                return (key.key == Key::Escape).then_some(Event::CloseOverlay);
            }
        }
        // Cleanup, the screener, or suggestions on screen: their keys alone.
        if self.sender_overlay() {
            if SHORTCUTS.contains(&key) {
                return Some(Event::ToggleShortcuts);
            }
            return if self.cleaning() {
                self.clean_key(key)
            } else if self.screening() {
                self.screen_key(key)
            } else if self.reading_places() {
                self.reading_key(key)
            } else {
                self.suggest_key(key)
            };
        }
        // G, then where.
        if let Hotkey { key: Key::Char(c), primary: false, .. } = key
            && self.going()
        {
            return Some(Event::Go(c));
        }
        if key == GO {
            return Some(Event::GoNext);
        }
        if key.key == Key::Escape && *self.reply() != Reply::Closed {
            return Some(Event::CloseReply);
        }
        let found = match prebuilt {
            Some(cmds) => cmds.iter().find(|c| c.keys.contains(&key)).map(|c| c.event.clone()),
            None => self.commands().into_iter().find(|c| c.keys.contains(&key)).map(|c| c.event),
        };
        found.or_else(|| {
            // A key that does nothing in Trash or Spam says where the conversation is.
            // Done does nothing in the Done list, and says so too.
            let held = |k: &inbox_api::Key| self.in_trash(k) || self.in_spam(k);
            let done = matches!(self.cursor(), Some(Item::Thread(k)) if self.in_done(&k) && !held(&k));
            let letters: &[&[Hotkey]] = if done { &[ARCHIVE] } else { &[ARCHIVE, REMIND, DELETE] };
            let here = done || matches!(self.cursor(), Some(Item::Thread(k)) if held(&k));
            (here && !self.composing_new() && *self.reply() == Reply::Closed && letters.iter().any(|l| l.contains(&key))).then_some(Event::HeldHere)
        }).or_else(|| {
            // Escape with nothing else to close or go back from: the notice goes.
            (key == Hotkey::plain(Key::Escape) && matches!(self.notice(), super::Notice::Shown { .. }) && !self.notice_covered()).then_some(Event::DismissNotice)
        })
    }
}

/// The accounts to switch between, in the sidebar picker's order: All accounts, then each
/// account's inbox; with whether it's the one shown. None with a single account.
pub fn account_choices(s: &Mail) -> Vec<(usize, MailScope, String, bool)> {
    let dir = s.directory();
    if dir.accounts.len() < 2 {
        return Vec::new();
    }
    let here = s.sidebar_account();
    let mut out = vec![(0, MailScope::Inboxes, "Show all accounts".to_owned(), here.is_none())];
    for (i, a) in dir.accounts.iter().enumerate() {
        if let Some(b) = dir.inbox_of(&a.info.id) {
            let scope = MailScope::Mailbox(inbox_core::model::MailboxId::new(b.id.clone()));
            out.push((i + 1, scope, format!("{} inbox", a.info.name), here == Some(a.info.id.as_str())));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a refusal with a reason swallows the word typed after it: every letter that opens a
    /// field has one, or the rest of the word acts on mail ("h", then "evening", marked it done).
    #[test]
    fn a_letter_that_opens_a_field_says_why_it_cant() {
        for c in ['r', 'a', 'f', 'c', 'l', 'v', 'h', 'b'] {
            for anything in [false, true] {
                // L runs wherever there is a conversation, so it is refused only without one.
                if (c, anything) != ('l', true) {
                    assert!(refused_why(Hotkey::plain(Key::Char(c)), anything).is_some(), "{c}, anything: {anything}");
                }
            }
        }
        assert_eq!(refused_why(Hotkey { key: Key::Char('h'), shift: false, primary: true }, true), None);
    }

    #[test]
    fn the_other_key_for_a_reminder_names_the_persons_own() {
        use inbox_core::keybindings::{KeybindingsConfig, KeymapPreset};
        let mut cfg = KeybindingsConfig::default();
        assert_eq!(remind_by(&cfg.keys_for("remind")), "Press H to set a reminder.");
        cfg.preset = KeymapPreset::Gmail;
        assert_eq!(remind_by(&cfg.keys_for("remind")), "Press B to set a reminder.");
        assert!(cfg.set_override("remind", Some(vec!["shift+h".to_owned()])));
        assert_eq!(remind_by(&cfg.keys_for("remind")), format!("Press {} to set a reminder.", crate::keys::label(&Hotkey::shift(Key::Char('h')))));
        assert_eq!(remind_by(&[]), crate::words::REMIND_BY_MENU);
    }
}
