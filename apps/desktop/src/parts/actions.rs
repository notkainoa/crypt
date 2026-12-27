//! Actions, once: a conversation's actions,
//! where the open conversation sits in its list ("4 of 27"), Back, and the quick actions a
//! row shows under the pointer.

use inbox_core::{Hotkey, Key};
use inbox_api::Summary;
use rune::{El, Icon, Tx, icon, row};
use rune_kit::{Kit, glyphs};

use crate::host::Host;
use crate::icons;
use crate::mail::dir::Rights;
use crate::parts::tooltip;
use crate::mail::{Event, Item, Mail};
use crate::theme;

pub struct Action {
    /// The word on the button; it never changes, so nothing shifts when the state does.
    pub word: &'static str,
    /// What a screen reader and the tooltip say.
    pub label: &'static str,
    pub icon: &'static Icon,
    pub key: Hotkey,
    pub event: Event,
}

/// Reply, Archive, Delete, Star and Unread where the account allows them: a read-only or
/// can't-send account's conversations offer only what works.
pub fn actions(t: &Summary, rights: Rights) -> Vec<Action> {
    let (starred, unread) = (t.facts.starred, t.facts.unread);
    let pk = crate::keybindings::primary_key;
    let all = [
        Action { word: "Reply", label: "Reply", icon: &icons::REPLY, key: pk("reply", Hotkey::plain(Key::Char('r'))), event: Event::OpenReply },
        Action { word: crate::words::DONE, label: crate::words::ARCHIVE, icon: &icons::ARCHIVE, key: pk("archive", Hotkey::plain(Key::Char('e'))), event: Event::Archive },
        Action { word: "Delete", label: "Delete", icon: &icons::TRASH, key: pk("delete", Hotkey::plain(Key::Char('#'))), event: Event::Delete },
        Action {
            word: "Star",
            label: if starred { "Unstar" } else { "Star" },
            icon: if starred { &glyphs::STAR_FILLED } else { &glyphs::STAR },
            key: pk("star", Hotkey::plain(Key::Char('s'))),
            event: Event::ToggleStar,
        },
        Action {
            word: "Unread",
            label: if unread { "Mark as read" } else { "Mark as unread" },
            icon: &icons::ENVELOPE,
            key: pk("read", Hotkey::plain(Key::Char('u'))),
            event: Event::ToggleRead,
        },
    ];
    let allowed = [rights.reply, rights.archive, rights.trash, rights.star, rights.read];
    all.into_iter().zip(allowed).filter_map(|(a, ok)| ok.then_some(a)).collect()
}

/// The open conversation's actions on Column's line, in two groups: answering it (Reply, Reply
/// all where more than one other person is on it, Forward, where the account can write) and dealing with it (Archive, Delete, Star,
/// Unread, where the account allows them). Bands keep [`actions`]' five.
pub fn reading_actions(t: &Summary, rights: Rights, can_write: bool, group: bool) -> Vec<Action> {
    let mut out = Vec::new();
    let mut rest = actions(t, rights).into_iter();
    if rights.reply && can_write {
        let reply = rest.next();
        out.extend(reply);
        // Reply all only where it reaches someone Reply doesn't.
        if group {
            out.push(Action { word: "Reply all", label: "Reply all", icon: &REPLY_ALL, key: Hotkey::plain(Key::Enter), event: Event::Compose(crate::compose::Mode::ReplyAll) });
        }
        out.push(Action { word: "Forward", label: "Forward", icon: &crate::parts::thread::FORWARD, key: crate::keybindings::primary_key("forward", Hotkey::plain(Key::Char('f'))), event: Event::Compose(crate::compose::Mode::Forward) });
    } else if rights.reply {
        out.extend(rest.next());
    }
    out.extend(rest);
    // Labels or folders: the command menu, with the words for them typed.
    if rights.label {
        out.push(Action { word: "Label", label: "Label…", icon: &crate::icons::TAG, key: crate::keybindings::primary_key("label", Hotkey::plain(Key::Char('l'))), event: Event::CommandsWith("Label as ".into()) });
    } else if rights.move_to {
        out.push(Action { word: "Move", label: "Move to…", icon: &glyphs::FOLDER, key: Hotkey::plain(Key::Char('v')), event: Event::CommandsWith("Move to ".into()) });
    }
    out
}


/// Reply all: the reply glyph with a second arrow behind it.
pub static REPLY_ALL: Icon = Icon {
    name: "inbox-reply-all",
    view: 16.0,
    body: r#"<path d="M8 4.5L4.5 8L8 11.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M4.5 4.5L1 8L4.5 11.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M4.5 8H10C12.5 8 14.5 9.8 14.5 12.3V12.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// Where the open conversation sits among its list's conversations: (1-based, total). Rows
/// still to page in count as conversations.
pub fn position(mail: &Mail) -> Option<(usize, usize)> {
    // While search is open the results are the list.
    if let Some(p) = mail.search_position() {
        return Some(p);
    }
    // The conversation open, in the list's place or beside it (Split view).
    let open = mail.open_key().or_else(|| mail.split_key())?;
    if mail.in_drafts() {
        return mail.draft_open_at().map(|n| (n + 1, mail.draft_rows().len()));
    }
    let list = mail.list();
    // Its place among the conversations (the list knows it for the rows it holds), and the
    // engine's count of them, so the total doesn't move as rows page in (N4, entry 23).
    let at = list.position(&crate::mail::Item::Thread(open.clone())).and_then(|i| list.ordinal(i));
    let total = list.count.total.max(at.unwrap_or(0));
    at.map(|a| (a, total))
}

/// In Split view when a conversation was clicked beside the list (`open_key().is_none()`),
/// resolves the adjacent thread directly relative to `split_key()` so clicking `↑`/`↓` always
/// steps on the first click and never jumps from a row the pointer merely grazed on the way over.
fn split_step_target(mail: &Mail, delta: i32) -> Option<inbox_api::Key> {
    if mail.open_key().is_some() {
        return None;
    }
    let current = mail.split_key()?;
    let threads: Vec<inbox_api::Key> = mail
        .list()
        .items()
        .into_iter()
        .filter_map(|item| match item {
            crate::mail::Item::Thread(k) => Some(k),
            _ => None,
        })
        .collect();
    let idx = threads.iter().position(|k| k == current)?;
    let target = idx.checked_add_signed(delta as isize)?;
    threads.get(target).cloned()
}

fn step<S: Host>(k: &Kit, key: &str, glyph: &'static Icon, label: &str, tip: String, keyname: &str, delta: i32) -> El {
    let i = theme::ink(k.dark);
    // A finger's target on a phone's width; the glyph stays its size.
    let side = theme::frame::target();
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(tooltip::unless_touch(tip))
        .shortcut_hint(keyname.to_owned())
        .size(side, side)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
        .child(icon(glyph, 14.0).color(i.muted).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            if let Some(key) = split_step_target(s.mail(), delta) {
                s.send(Event::SplitShow(key), tx);
            } else if s.mail().open_key().is_some() || s.mail().split_key().is_none() {
                s.send(Event::Move(delta), tx);
            }
        });
    k.interactive(theme::craft::press(theme::craft::key(b, k.dark)))
}

/// Previous and next conversation, and where the open one stands among them ("Next
/// conversation, 7 of 30") in their names and tooltips only: a "6 of 30" beside the tabs' unread
/// counts read as two numbers that meant different things (acceptance O14), and Superhuman's
/// reader shows its arrows alone.
pub fn step_buttons<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
    let (at, n) = position(mail)?;
    let place = |to: usize| (1..=n).contains(&to).then(|| format!("{} of {}", crate::mail::dir::grouped(to), crate::mail::dir::grouped(n)));
    let of = |label: &str, to: usize| place(to).map_or_else(|| label.to_owned(), |p| format!("{label}, {p}"));
    // The tooltip: its name and key, and where it goes on a line under them.
    let tip = |label: &str, key: &str, to: usize| tooltip::rows([tooltip::with_keys(label, [key]), place(to).unwrap_or_default()]);
    let (up, down) = (at.saturating_sub(1), at + 1);
    let previous = step::<S>(k, "previous", &glyphs::CHEVRON_UP, &of("Previous conversation", up), tip("Previous", "K", up), "K", -1);
    let next = step::<S>(k, "next", &glyphs::CHEVRON_DOWN, &of("Next conversation", down), tip("Next", "J", down), "J", 1);
    Some(row().key("position").gap(6.0).center_y().child(previous).child(next))
}

/// Back, named for where it goes: "‹ Inbox", with Esc beside it where keys show.
/// Back as its chevron alone, where a short band needs the room for the subject (104).
pub fn back_glyph<S: Host>(k: &Kit, place: &str) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key("back")
        .role("button")
        .label(format!("Back to {place}"))
        .help(tooltip::unless_touch(tooltip::with_keys(&format!("Back to {place}"), ["Esc"])))
        .shortcut_hint("Esc")
        .size(theme::frame::target(), theme::frame::target())
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&icons::BACK, 16.0).color(i.muted).a11y_hidden());
    k.interactive(theme::craft::press(theme::craft::key(b, k.dark))).on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::Back, tx))
}

fn quick<S: Host>(k: &Kit, item: &Item, key: &str, glyph: &'static Icon, label: &str, keyname: &str, events: Vec<Event>) -> El {
    let i = theme::ink(k.dark);
    let here = item.clone();
    let down_item = item.clone();
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(tooltip::unless_touch(tooltip::with_keys(label, [keyname])))
        .shortcut_hint(keyname.to_owned())
        .size(28.0, 28.0)
        .center()
        .radius(7.0)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
        .child(icon(glyph, 15.0).color(i.muted).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            // Another row's quick button, slid under the pointer mid-glide: not what was pressed.
            if crate::parts::list::meant(s.mail(), &here, tx.clock()).as_ref() != Some(&here) {
                return;
            }
            for e in &events {
                s.send(e.clone(), tx);
            }
        })
        .on_drag(move |s: &mut S, d: &mut rune::Drag, tx: &mut Tx| match d.phase {
            rune::Phase::Down => s.send(Event::RowPress(Some(down_item.clone())), tx),
            rune::Phase::Up => s.send(Event::RowRelease, tx),
            rune::Phase::Move => tx.live_only(),
        });
    k.interactive(b)
}

/// The quick actions a row shows under the pointer in its time's place: Done and Remind me, those
/// the row's account allows. Done acts on that row and leaves the cursor where it is; Remind me
/// asks when, so its row takes the cursor.
pub fn hover_actions<S: Host>(k: &Kit, item: &Item, done: bool, remind: bool) -> El {
    let mut r = row().key("quick").center_y();
    if done {
        r = r.child(quick::<S>(k, item, "quick-archive", &icons::ARCHIVE, crate::words::ARCHIVE, "E", vec![Event::ArchiveItem(item.clone())]));
    }
    if remind {
        r = r.child(quick::<S>(k, item, "quick-remind", &icons::CLOCK, crate::words::REMIND, "H", vec![Event::Point(item.clone()), Event::CommandsWith(crate::mail::commands::REMIND_VERB.into())]));
    }
    r
}
