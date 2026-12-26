//! Snippets (crate::snippets): the composer's offer, over Send where the change line and Send
//! later's choices go, while ";" and a snippet's name are being typed; and Settings › Snippets,
//! where they're written, each a row like a signature's that opens in place.

use rune::{El, Key as RKey, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::compose::Composer;
use crate::host::Host;
use crate::mail::{Event, Mail};
use crate::parts::keycap;
use crate::theme::{self, ty};
use crate::theme::Craft as _;
use crate::words as w;

/// What the person did with a snippet: put one in the message (Tab, a press, ⌘K), moved the
/// offer's highlight, put the offer away (Escape), opened one in Settings (None: closed it), added
/// one, removed one, or typed in the one open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Insert(usize),
    Highlight(i32),
    Hide,
    Open(Option<usize>),
    New,
    Remove(usize),
    Edited,
}

/// Settings › Snippets' open one, as typed.
#[derive(Default)]
pub struct Editor {
    pub open: Option<usize>,
    pub name: TextEdit,
    pub text: TextEdit,
}

/// The name field's key, for the keys when a new one opens.
pub const NAME_KEY: &str = "snippet-name";

/// Tab, the arrows and Escape while the message offers snippets; false for every other key.
pub fn keys<S: Host>(s: &mut S, k: &KeyEvent, tx: &mut Tx) -> bool {
    if k.mods.cmd || k.mods.alt || k.mods.ctrl {
        return false;
    }
    let Some((_, found)) = crate::snippets::offer(s.composer(), &s.mail().settings().snippets, &s.composer().snippet_pick) else { return false };
    let at = s.composer().snippet_pick.at.min(found.len().saturating_sub(1));
    let act = match k.key {
        RKey::Tab if !k.mods.shift => Act::Insert(found[at]),
        RKey::Down => Act::Highlight(1),
        RKey::Up => Act::Highlight(-1),
        RKey::Escape => Act::Hide,
        _ => return false,
    };
    s.send(Event::Snippet(act), tx);
    true
}

/// The offer, while the message has a trigger that matches; None otherwise.
pub fn offer<S: Host>(k: &Kit, mail: &Mail, c: &Composer) -> Option<El> {
    let all = &mail.settings().snippets;
    let (_, found) = crate::snippets::offer(c, all, &c.snippet_pick)?;
    let i = theme::ink(k.dark);
    let at = c.snippet_pick.at.min(found.len().saturating_sub(1));
    // As tall as a full offer while it shows, the rows just over Send: narrowing it as letters are
    // typed moves nothing.
    let full = crate::snippets::MATCHES.min(all.len()) as f32;
    let mut list = col().key("compose-snippets").role("listbox").label(w::SNIPPETS).w_full().min_h(full * 32.0 + (full - 1.0).max(0.0) * 2.0).justify_end().gap(2.0).ml(-10.0);
    for (n, index) in found.into_iter().enumerate() {
        let s = &all[index];
        let on = n == at;
        let first = s.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_owned();
        let name = if s.name.trim().is_empty() { w::SNIPPET_UNNAMED.to_owned() } else { s.name.trim().to_owned() };
        // Spoken once: the name, then the start of its text, cut as a row's preview is (200); the
        // name alone when there's no text.
        let spoken = if first.is_empty() { name.clone() } else { format!("{name}, {}", first.chars().take(200).collect::<String>()) };
        let item = row()
            .key(format!("compose-snippet-{index}"))
            .role("option")
            .label(spoken)
            .checked(on)
            .h(32.0)
            .px(10.0)
            .gap(12.0)
            .max_w(560.0)
            .center_y()
            .radius(8.0)
            .fill(if on { i.selection } else { rune::Color::TRANSPARENT })
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(name).font(ty::UI).color(i.text).a11y_hidden())
            .child(text(first).font(ty::UI).color(i.faint).truncate().shrink().grow(1.0).a11y_hidden())
            .children(on.then(|| keycap::words(k, "Tab")))
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::Snippet(Act::Insert(index)), tx));
        list = list.child(item);
    }
    Some(list)
}

/// A quiet text button, as Settings' own (strong: the chip's fill).
fn button<S: Host>(k: &Kit, key: String, label: &'static str, strong: bool, act: Act) -> El {
    let i = theme::ink(k.dark);
    let mut b = row()
        .key(key)
        .role("button")
        .label(label)
        .h(30.0)
        .px(12.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(label).font(if strong { ty::UI_MEDIUM } else { ty::UI }).color(i.text).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::Snippet(act), tx));
    if strong {
        b = b.craft_key(k.dark);
    }
    k.interactive(b)
}

/// Settings › Snippets: each one a row (its name, its first line), open in place to edit; then
/// New snippet.
pub fn section<S: Host>(k: &Kit, mail: &Mail, c: &Composer) -> El {
    let i = theme::ink(k.dark);
    let all = &mail.settings().snippets;
    let mut out = col().key("snippets-heading").w_full().py(4.0).gap(2.0);
    for (n, s) in all.iter().enumerate() {
        let open = c.snippets.open == Some(n);
        let name = if s.name.trim().is_empty() { w::SNIPPET_UNNAMED.to_owned() } else { s.name.trim().to_owned() };
        let first = s.text.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_owned);
        let line = row()
            .key(format!("snippet-row-{n}"))
            .role("button")
            .label(name.clone())
            .description(first.clone().unwrap_or_default())
            .expanded(open)
            .w_full()
            .min_h(48.0)
            .px(12.0)
            .py(6.0)
            .gap(12.0)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(
                col().grow(1.0).min_w(0.0).gap(1.0)
                    .child(text(name).font(ty::UI).color(i.text).truncate().a11y_hidden())
                    .children(first.map(|l| text(l).font(ty::META).color(i.muted).truncate().a11y_hidden())),
            )
            .child(rune::icon(if open { &crate::icons::CHEVRON_DOWN } else { &crate::icons::CHEVRON_RIGHT }, 12.0).color(i.faint).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::Snippet(Act::Open((!open).then_some(n))), tx))
            .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                if ev.key == RKey::Enter && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.shift {
                    s.send(Event::Snippet(Act::Open((!open).then_some(n))), tx);
                    return true;
                }
                false
            });
        let mut item = col().key(format!("snippet-item-{n}")).w_full().px(12.0).child(k.interactive(line));
        if open {
            let name_field = rune::text_input(&c.snippets.name, ty::ROW)
                .key(NAME_KEY)
                .single_line()
                .w_full()
                .color(i.text)
                .placeholder(w::SNIPPET_NAME_HINT, i.faint)
                .caret(i.text, k.selection())
                .label(w::SNIPPET_NAME)
                .on_edit(|s: &mut S| s.snippet_edit(false))
                .on_input_key(super::settings::field_escape::<S>)
                .on_input_change(|s: &mut S, tx: &mut Tx| s.send(Event::Snippet(Act::Edited), tx));
            let text_field = rune::text_input(&c.snippets.text, ty::ROW)
                .key("snippet-text")
                .w_full()
                .min_h(3.0 * ty::ROW.line_px())
                .color(i.text)
                .placeholder(w::SNIPPET_TEXT_HINT, i.faint)
                .caret(i.text, k.selection())
                .label(w::SNIPPET_TEXT)
                .spellcheck(mail.settings().spellcheck)
                .on_edit(|s: &mut S| s.snippet_edit(true))
                .on_input_key(super::settings::field_escape::<S>)
                .on_input_change(|s: &mut S, tx: &mut Tx| s.send(Event::Snippet(Act::Edited), tx))
                .on_submit(|s: &mut S, tx: &mut Tx| {
                    s.snippet_edit(true).insert("\n");
                    s.send(Event::Snippet(Act::Edited), tx);
                })
                .dir_by_paragraph();
            let boxed = |f: El, key: &str| col().key(key.to_owned()).w_full().px(12.0).py(12.0).radius(8.0).border(1.0, i.edge).fill(i.page).child(f);
            item = item.child(
                col().w_full().px(12.0).pt(4.0).pb(10.0).gap(8.0)
                    .child(boxed(name_field, "snippet-name-box"))
                    .child(boxed(text_field, "snippet-text-box"))
                    .child(row().w_full().gap(6.0).child(button::<S>(k, format!("snippet-remove-{n}"), w::SNIPPET_REMOVE, false, Act::Remove(n))).child(el().grow(1.0)).child(button::<S>(k, format!("snippet-done-{n}"), w::SNIPPET_DONE, true, Act::Open(None)))),
            );
        }
        out = out.child(item);
    }
    out.child(row().key("snippet-new-row").w_full().px(12.0).pt(4.0).child(button::<S>(k, "snippet-new".to_owned(), w::NEW_SNIPPET, false, Act::New)))
}
