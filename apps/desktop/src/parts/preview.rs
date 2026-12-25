//! Inbox's own Quick Look over the window (preview.rs has its state): the file shown large, its
//! name and where it is among the files, ← and → between them, Space or Escape to close, Return
//! to open it in its app.

use rune::{Align, El, Key, KeyEvent, Tx, col, el, icon, row, text};
use rune_kit::Kit;

use crate::app::App;
use crate::mail::files;
use crate::preview::{File, Shows};
use crate::theme::{self, ty};

/// The overlay's key: it takes the keys while it's up.
pub const KEY: &str = "preview";

/// The text's scroll view, which the page keys move.
const TEXT_KEY: &str = "preview-text";
/// The header's height.
const HEAD: f32 = 44.0;
/// The room around the file inside the panel.
const PAD: f32 = 16.0;
/// What the window keeps clear of the panel, each way.
const MARGIN: f32 = 96.0;
/// A picture's box while it decodes and its size isn't known.
const WAITING: [f32; 2] = [480.0, 320.0];
/// Pictures decode at 2x: two pixels to a point.
const SCALE: f32 = 2.0;
/// The panel's narrowest, so a small picture still leaves its name room.
const NARROWEST: f32 = 320.0;
/// The window's size before it's been laid out once.
const FALLBACK: [f32; 2] = [1200.0, 800.0];

/// The preview while it's up: a scrim and the file over the window.
pub fn layer(s: &App, k: &Kit) -> Option<El> {
    let p = s.preview.as_ref()?;
    let file = p.current()?;
    let i = theme::ink(k.dark);
    let [win_w, win_h] = rune::memo::layout_size("window").unwrap_or(FALLBACK);
    // The file's largest: the window less the margin each way, less the header and the padding.
    let room = [(win_w - MARGIN - 2.0 * PAD).max(120.0), (win_h - MARGIN - HEAD - 2.0 * PAD).max(80.0)];
    let (body, body_w) = match p.shows() {
        Some(Shows::Picture(img)) => match img.size() {
            Some([w, h]) if img.is_ready() => {
                let [w, h] = fit([w as f32 / SCALE, h as f32 / SCALE], room);
                let picture = el().key("preview-picture").size(w, h).radius(8.0).pixels(img.pixels()).role("img").label(format!("{}, picture", file.name));
                (picture, w)
            }
            // Decoded with no size: it couldn't be read as a picture, so it's told as any file.
            _ if img.is_ready() => other(k, file, Some("This picture can't be shown here. The file may be damaged.")),
            // Still decoding: its place held, still.
            _ => {
                let [w, h] = fit(WAITING, room);
                (el().key("preview-waiting").size(w, h).radius(8.0).fill(i.sidebar).a11y_hidden(), w)
            }
        },
        Some(Shows::Text { text: words, cut }) => {
            let w = 720.0_f32.min(room[0]);
            let tall = (win_h - 160.0).max(120.0);
            let mut content = col().key("preview-text-content").w_full().gap(12.0).child(text(words).key("preview-words").font(ty::UI).color(i.text).wrap().w_full().selectable(true).selection_color(k.selection()));
            if cut {
                content = content.child(text("Only the start of this file is shown here. Return opens all of it.").key("preview-cut").font(ty::META).color(i.faint).wrap().w_full());
            }
            let scroll = col().key(TEXT_KEY).w(w).max_h(tall).scroll(rune::ScrollSpec { stick_bottom: false }).scroll_edge_fade(20.0).child(content);
            (scroll, w)
        }
        Some(Shows::Other) | None => other(k, file, None),
    };
    let width = (body_w + 2.0 * PAD).max(NARROWEST).min((win_w - MARGIN).max(NARROWEST));
    let mut head = row()
        .key("preview-head")
        .w_full()
        .h(HEAD)
        .px(16.0)
        .gap(12.0)
        .center_y()
        .child(text(file.name.clone()).key("preview-name").role("heading").font(ty::UI_MEDIUM).color(i.text).truncate().grow(1.0).shrink().min_w(0.0));
    if p.files.len() >= 2 {
        head = head.child(text(format!("{} of {}", p.at + 1, p.files.len())).key("preview-at").font(ty::META).color(i.faint));
    }
    let close = |s: &mut App| s.preview = None;
    let panel = col()
        .key(KEY)
        .role("dialog")
        .label("Quick Look")
        .w(width)
        .radius(theme::depth::SHEET)
        .fill(i.raised)
        .border(1.0, i.edge)
        .clip_rounded(theme::depth::SHEET)
        // Whole the frame it opens and gone the frame it closes, as the command menu is; a step
        // to the next file lands at once too.
        .transition(rune::Transition::none())
        .instant_changes()
        .modal(true, close)
        .modal_click_outside(true)
        .focusable(true)
        .autofocus()
        .no_focus_ring()
        .on_key(keys)
        .child(head)
        .child(col().key("preview-body").w_full().padding(PAD).items_center().child(body));
    let panel = k.elevate(panel, &k.elevation.overlay);
    let scrim = el().key("preview-scrim").absolute(0.0, 0.0).w_full().h_full().fill(k.c.scrim).token_motion(k.motion.overlay).a11y_hidden();
    Some(col().key("preview-layer").absolute(0.0, 0.0).w_full().h_full().center().transition(rune::Transition::none()).child(scrim).child(panel))
}

/// `size` made to fit `room` whole, never larger than it is.
fn fit([w, h]: [f32; 2], [rw, rh]: [f32; 2]) -> [f32; 2] {
    let s = (rw / w.max(1.0)).min(rh / h.max(1.0)).min(1.0);
    [(w * s).round().max(1.0), (h * s).round().max(1.0)]
}

/// A file that shows as neither picture nor text: its kind's glyph, its name, its kind and size,
/// and what Return does; `why` says what's wrong with one that should have shown. Its width
/// beside it.
fn other(k: &Kit, file: &File, why: Option<&'static str>) -> (El, f32) {
    let i = theme::ink(k.dark);
    let (word, glyph) = crate::parts::thread::kind(file.mime.as_deref().unwrap_or(""), &file.name);
    let size = crate::parts::thread::file_size(file.bytes);
    let card = col()
        .key("preview-other")
        .w(360.0)
        .padding(48.0)
        .items_center()
        .child(icon(glyph, 32.0).key("preview-glyph").color(i.faint).a11y_hidden())
        .child(text(file.name.clone()).key("preview-other-name").font(ty::UI_MEDIUM).color(i.text).align(Align::Center).wrap().max_lines(3).w_full().pt(16.0))
        .child(text(format!("{word} · {size}")).key("preview-kind").font(ty::META).color(i.faint).align(Align::Center).wrap().w_full().pt(4.0))
        .children(why.map(|w| text(w).key("preview-why").font(ty::META).color(i.muted).align(Align::Center).wrap().w_full().pt(12.0)))
        .child(text("Return opens it.").key("preview-return").font(ty::META).color(i.faint).align(Align::Center).w_full().pt(12.0));
    (card, 360.0)
}

/// The panel's keys. Every key without ⌘ or Ctrl stops here, so nothing reaches the mailbox
/// behind; the chords go on to the app's menus.
fn keys(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl {
        return false;
    }
    let Some(p) = s.preview.as_mut() else { return false };
    let text = matches!(ev.key, Key::PageUp | Key::PageDown | Key::Home | Key::End) && matches!(p.shows(), Some(Shows::Text { .. }));
    match &ev.key {
        Key::Left => {
            p.step(-1);
        }
        Key::Right => {
            p.step(1);
        }
        // The page keys still page the text, as they would if they went on.
        Key::PageUp if text => tx.scroll_page(TEXT_KEY, -1),
        Key::PageDown if text => tx.scroll_page(TEXT_KEY, 1),
        Key::Home if text => tx.scroll_page(TEXT_KEY, -1000),
        Key::End if text => tx.scroll_page(TEXT_KEY, 1000),
        // The press that opened it, held, doesn't close it: a repeat does nothing.
        Key::Escape | Key::Text(_) if tx.key_repeat() => {}
        Key::Escape => s.preview = None,
        Key::Text(t) if t == " " => s.preview = None,
        // A held Return opens it once, and only when the reader's decision for it is Open:
        // never a page, a shortcut or Outlook's wrapper.
        Key::Enter if !tx.key_repeat() => {
            if let Some(f) = p.current() {
                let open = files::hand(&f.name, f.mime.as_deref().unwrap_or(""), f.mime.as_deref(), Some(&f.path), false, false) == files::Hand::Open;
                let path = f.path.clone();
                if open {
                    if s.headless {
                        eprintln!("inbox: open attachment {}", path.display());
                    } else {
                        crate::app::open_file(&path);
                    }
                    s.preview = None;
                }
            }
        }
        _ => {}
    }
    true
}
