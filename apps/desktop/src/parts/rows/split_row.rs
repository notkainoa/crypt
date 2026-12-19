//! Split view's rows (shell/split.rs): two lines a conversation in the list's column. Who it's
//! from and when on the first, with its quiet marks between; the summary or the subject and the
//! start of the newest message on the second, on one line that fades at the column's edge. Unread
//! rows stay crisp and full-brightness while read rows gently fade to calmer secondary ink and
//! regular weight (no leading unread dot). The row whose conversation reads beside the list keeps
//! a fill of its own (`Ink::selection`), a clear step past the cursor's, so the pointer and the
//! keys can be on another row without losing which one is open.
//!
//! The row is the tray's own (Detent × Strata): the measures are the frame's (`theme::frame`),
//! its corners concentric with the tray's (`theme::depth::row`), the row under the hand lifted
//! a hair (`theme::craft::lift`), a picked one latched flat, the type the list's own
//! (`column::ROW_TEXT`, `theme::ty`) and every colour the theme's (`theme::ink`).

use inbox_api::Summary;
use inbox_core::Density;
use rune::{El, col, row, text};
use rune_kit::Kit;

use super::action_pill;
use super::column::{self, ROW_TEXT, SENDER_UNREAD};
use super::{Lead, RowLook, RowState, RowTone, snippet, thread_label};
use crate::host::Host;
use crate::mail::Mail;
use crate::theme::{self, frame as f, ty, weight};

/// A row's two lines (top 19 pt + bottom 22 pt for summary & optional 22 pt action pill), and the
/// air between them. Fits identically inside every density (52 / 56 / 62 pt) with zero expansion.
const LINE: f32 = 19.0;
const BOTTOM_LINE: f32 = 22.0;
const LINES_GAP: f32 = 2.0;
/// How far the row's fill stands in from its pitch, top and bottom.
const FILL_INSET: f32 = 2.0;
/// The most of a preview a row's one line can show.
const PREVIEW_CHARS: usize = 120;

thread_local! {
    /// The split list column's actual width this frame (`shell/split.rs` sets it before building
    /// rows), so pill fitting uses the column's width rather than the full window's `f::width()`.
    static PANE_W: std::cell::Cell<f32> = const { std::cell::Cell::new(340.0) };
}

/// Sets the split list column's width for this frame.
pub fn set_pane_width(w: f32) {
    if w.is_finite() && w > 0.0 {
        PANE_W.set(w);
    }
}

/// The split list column's width for this frame.
pub fn pane_width() -> f32 {
    PANE_W.get()
}

/// A row's height: 56 points (52 compact, 62 roomy), the two-line row's on a phone's width.
pub fn row_height(d: Density) -> f32 {
    column::row_height(d, true)
}

/// The row's surface, as the full-width list's rows have theirs (column.rs `frame`): the row
/// under the hand lifted a hair off the tray, a picked one latched flat into it, nothing at
/// rest. The conversation beside the list keeps the clearest step of ink (`Ink::selection`),
/// flat while the hand is on another row and lifted with it while it's on this one.
fn surface(k: &Kit, inner: El, state: RowState, beside: bool) -> El {
    let i = theme::ink(k.dark);
    match (beside, state) {
        (true, RowState::Focused) => theme::craft::lift(inner, k.dark, i.selection),
        (true, _) => inner.fill(i.selection),
        (false, RowState::Focused) => theme::craft::lift(inner, k.dark, i.list_cursor),
        (false, RowState::Selected) => inner.fill(i.selected),
        (false, RowState::Rest) => inner,
    }
}

/// A sender's name's width at the unread weight, kept by name: one shaping a name, not one a
/// row a frame.
fn name_room(words: &str) -> f32 {
    thread_local! {
        static ROOMS: std::cell::RefCell<std::collections::HashMap<String, f32>> = std::cell::RefCell::new(std::collections::HashMap::new());
    }
    ROOMS.with_borrow_mut(|rooms| {
        if let Some(w) = rooms.get(words) {
            return *w;
        }
        let w = rune::text::measure(words, &[], weight(ROW_TEXT, SENDER_UNREAD), None).0.ceil();
        if rooms.len() > 2048 {
            rooms.clear();
        }
        rooms.insert(words.to_owned(), w);
        w
    })
}

/// Who it's from, and how many messages it holds (or how many of them are new).
fn sender(k: &Kit, t: &Summary, sent: bool, tone: RowTone) -> El {
    let i = theme::ink(k.dark);
    let (words, address) = if sent { super::sent_to(t) } else { super::who(t) };
    // The name's room is its width at the unread weight, read or not: the list stays on screen
    // while its conversation is read beside it, and the count after the name mustn't step
    // sideways as the weight eases between read and unread.
    let room = if sent { None } else { Some(name_room(&words)) };
    let mut name = text(words).key("sender-name").font(weight(ROW_TEXT, tone.sender_weight)).color(tone.sender_color).truncate().shrink().min_w(0.0);
    if let Some(a) = address {
        name = name.help(a);
    }
    // (The name's own box is the room's too, so nothing about it changes but its weight.)
    let name = match room {
        Some(w) => name.w(w),
        None => name,
    };
    let n = t.facts.messages;
    let count = if t.facts.unread_count > 1 && !sent {
        Some(text(format!("{} new", t.facts.unread_count)).font(weight(ty::META, 520.0)).color(tone.meta_color))
    } else {
        (n > 1).then(|| text(n.to_string()).font(ty::META).color(i.faint))
    };
    row().key("sender").gap(6.0).center_y().min_w(0.0).grow(1.0).shrink().child(name).children(count)
}

/// A conversation's row in Split view. `beside`: its conversation is the one the reader shows.
pub fn thread_row<S: Host>(k: &Kit, mail: &Mail, t: &Summary, look: RowLook, state: RowState, beside: bool) -> El {
    let sent = mail.in_sent();
    // Sent counts nothing as unread (W6).
    let unread = t.facts.unread && !sent;
    let tone = super::row_tone(k, unread);
    let subject = column::clean_preview(&crate::words::subject(&t.facts.subject)).into_owned();
    let preview = {
        let s = snippet(t);
        let mut end = s.len().min(PREVIEW_CHARS);
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        column::clean_preview(&s[..end]).into_owned()
    };
    let height = row_height(look.density);
    let room = (pane_width() - super::row_text_x(look.density, true, look.avatars) - f::end()).max(0.0);
    let plan = action_pill::plan(mail, t, look, false).for_state(state).fit(look, room);
    let lead_copy = super::lead_of(mail, t, false);
    // Its account's word where several are in view, its marks (omitting sign-in if promoted to pill),
    // then when: all of them quiet, none kept room for on a row without them.
    let word = column::account_word(mail, t, look.marks).map(|w| text(w).key("account-word").font(ty::META).color(tone.meta_color).a11y_hidden());
    let when = text(column::row_date(mail.clock(), t.facts.date)).key("time").font(ty::META).color(tone.time_color).a11y_hidden();
    let end = row().key("meta").gap(8.0).center_y().children(word).children(column::marks_with_triage::<S>(k, mail, t, plan.has_sign_in(), true)).child(when);
    let top = row().key("top").w_full().h(LINE).gap(10.0).center_y().a11y_hidden().child(sender(k, t, sent, tone)).child(end);
    let line = match lead_copy {
        Lead::Summary(ai_raw) => {
            let shown = column::clean_preview(super::cap_chars(ai_raw, PREVIEW_CHARS)).into_owned();
            row()
                .key("line")
                .grow(1.0)
                .min_w(0.0)
                .h(LINE)
                .clip_rounded(0.0)
                .center_y()
                .a11y_hidden()
                .child(text(shown).key("subject").font(ROW_TEXT).color(tone.lead_color).help_when_truncated(ai_raw.to_owned()).truncate_fade().grow(1.0).shrink().min_w(0.0))
        }
        Lead::Subject { summary: Some(ai_raw) } => {
            let shown = column::clean_preview(super::cap_chars(ai_raw, PREVIEW_CHARS)).into_owned();
            row()
                .key("line")
                .grow(1.0)
                .min_w(0.0)
                .h(LINE)
                .clip_rounded(0.0)
                .gap(8.0)
                .center_y()
                .a11y_hidden()
                .child(text(subject).key("subject").font(ROW_TEXT).color(tone.lead_color).truncate().shrink().min_w(0.0))
                .child(text(shown).key("snippet").font(ROW_TEXT).color(tone.tail_color).help_when_truncated(ai_raw.to_owned()).truncate_fade().grow(1.0).shrink().min_w(0.0))
        }
        Lead::Subject { summary: None } => row()
            .key("line")
            .grow(1.0)
            .min_w(0.0)
            .h(LINE)
            .clip_rounded(0.0)
            .gap(8.0)
            .center_y()
            .a11y_hidden()
            .child(text(subject).key("subject").font(ROW_TEXT).color(tone.lead_color).truncate().shrink().min_w(0.0))
            .child(text(preview).key("snippet").font(ROW_TEXT).color(tone.tail_color).truncate_fade().grow(1.0).shrink().min_w(0.0)),
    };
    // Mount any primary action pill on line 2 as a sibling AFTER `line.a11y_hidden()`, outside
    // `line`'s `clip_rounded(0.0)` so pill shadow and hit testing stay crisp.
    let pills = action_pill::cluster::<S>(k, t, look, state, &plan);
    let bottom = row().key("bottom").w_full().h(BOTTOM_LINE).gap(8.0).center_y().child(line).children(pills);
    let picked = mail.is_picked(&t.key);
    let picking = mail.picking() || picked;
    let words = col().key("text").grow(1.0).min_w(0.0).gap(LINES_GAP).child(top).child(bottom);
    let inner_h = height - 2.0 * FILL_INSET;
    let content = if look.avatars {
        let avatar = super::row_avatar(k, mail, t, sent, picked, unread, super::avatar_size(look.density, true)).mr(super::avatar_gap(true));
        row().key("body").w_full().h_full().center_y().child(avatar).child(words)
    } else {
        row()
            .key("body")
            .w_full()
            .h_full()
            .pt(((inner_h - LINE - BOTTOM_LINE - LINES_GAP) / 2.0).max(0.0).floor())
            .items_start()
            .children(picking.then(|| super::pick_slot(k, picked, LINE)))
            .child(words)
    };
    let inner = row().key("row").w_full().h(inner_h).pl(super::row_left_pad()).pr(f::end() - f::inset()).radius(theme::depth::row()).cursor(rune::Cursor::Pointer).child(content);
    let inner = surface(k, inner, state, beside);
    // A row that leaves slides out as the full-width list's do, then its room closes.
    col()
        .w_full()
        .px(f::inset())
        .py(FILL_INSET)
        .child(inner)
        .arrives_whole()
        .transition(crate::shell::turn::row())
        .role("option")
        .label(action_pill::spoken_label(thread_label(mail, t, look.marks), &plan))
        .description(super::description_of(mail, t, false))
}
