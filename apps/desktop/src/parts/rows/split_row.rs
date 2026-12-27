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
pub(super) const LINE: f32 = 19.0;
pub(super) const BOTTOM_LINE: f32 = 22.0;
pub(super) const LINES_GAP: f32 = 2.0;
/// How far the row's fill stands in from its pitch, top and bottom.
fn fill_inset() -> f32 {
    if super::list_dividers_enabled() { 1.5 } else { 2.0 }
}
/// The most of a preview a row's one line can show: enough to reach the fade at the line's end
/// at any width (the narrowest run of letters is about 5 pt each), without shaping a whole message.
fn preview_chars() -> usize {
    (pane_width() / 5.0).clamp(120.0, 480.0) as usize
}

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

/// A row that isn't one conversation's (a sender's: sender_row.rs), on the same surface and pitch.
pub(super) fn framed(k: &Kit, content: El, state: RowState, density: Density, avatars: bool) -> El {
    let inset_y = fill_inset();
    let divider = super::bottom_divider_el(k, density, true, avatars);
    let inner = row().key("row").w_full().h(row_height(density) - 2.0 * inset_y).pl(super::row_left_pad()).pr(f::end() - f::inset()).radius(theme::depth::row()).cursor(rune::Cursor::Pointer).child(content);
    col().w_full().px(f::inset()).py(inset_y).child(surface(k, inner, state, false)).children(divider).arrives_whole().transition(crate::shell::turn::row())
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
pub(super) fn sender(k: &Kit, t: &Summary, sent: bool, tone: RowTone) -> El {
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

/// The least room worth cutting a subject short for, so the message's words can be read beside it.
const PREVIEW_ROOM: f32 = 160.0;
/// The least room the message's words are shown in, beside a subject that stands whole.
const PREVIEW_MIN: f32 = 40.0;

/// A subject and the message's first words on one line `room` wide. The subject is what the sender
/// called it, so it comes first: whole where that leaves a few words' room, or cut at two thirds of a
/// line long enough for the rest to say something. On a short line it has all it needs, and the message's words only what it leaves,
/// or nothing. They stand in a box of that room, at its start: an Arabic or Hebrew preview then
/// begins beside its subject, not at the row's far end.
pub(super) fn subject_first(line: El, words: &str, subject: El, preview: Option<El>, room: f32) -> El {
    // A warning that takes the line leaves no room for even a word.
    if room < 24.0 {
        return line;
    }
    let most = (room * 2.0 / 3.0).floor();
    let long = room - most >= PREVIEW_ROOM;
    let Some(p) = preview else { return line.child(subject) };
    let whole = room - rune::text::measure(words, &[], ROW_TEXT, None).0 >= PREVIEW_MIN + 14.0;
    match (whole || long).then_some(p) {
        Some(p) => line.child(if !whole { subject.max_w(most) } else { subject }).child(row().key("rest").grow(1.0).min_w(0.0).h_full().center_y().child(p)),
        None => line.child(subject),
    }
}

thread_local! {
    static AHEAD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// The row being built stands under its sender's for what is still to come in it: the day, said
/// before its subject. The list sets it for each row it builds and puts it back after.
pub fn set_ahead(day: Option<String>) {
    AHEAD.with(|a| *a.borrow_mut() = day);
}

/// The room a row's warning and its day to come take before its subject (`with_warning`).
pub(super) fn warning_room(t: &Summary) -> f32 {
    let day = AHEAD.with(|a| a.borrow().as_deref().map_or(0.0, |d| rune::text::measure(d, &[], super::sender_row::day_font(), None).0 + 10.0));
    // Its glyph, the gap after it, and the gap before the subject.
    day + t.warning.as_deref().map_or(0.0, |w| rune::text::measure(w, &[], weight(ty::META, 560.0), None).0 + 13.0 + 6.0 + 10.0)
}

/// A row's line with the impostor warning before it (`Impostor::warns`), where there is one, and
/// its day to come.
pub(super) fn with_warning(k: &Kit, t: &Summary, line: El) -> El {
    let line = match AHEAD.with(|a| a.borrow().clone()) {
        Some(day) => row().key("dated").grow(1.0).min_w(0.0).gap(10.0).center_y().a11y_hidden().child(super::sender_row::day_text(k, day)).child(line),
        None => line,
    };
    match crate::parts::impostor::on_row(k, t) {
        Some(warning) => row().key("warned").grow(1.0).min_w(0.0).gap(10.0).center_y().a11y_hidden().child(warning).child(line),
        None => line,
    }
}

/// A conversation's row in Split view. `beside`: its conversation is the one the reader shows.
pub fn thread_row<S: Host>(k: &Kit, mail: &Mail, t: &Summary, look: RowLook, state: RowState, beside: bool) -> El {
    thread_row_with_amount::<S>(k, mail, t, look, state, beside, None)
}

/// A Split-view conversation row with an optional right-aligned tabular receipt amount.
pub fn thread_row_with_amount<S: Host>(
    k: &Kit,
    mail: &Mail,
    t: &Summary,
    look: RowLook,
    state: RowState,
    beside: bool,
    receipt_amount: Option<&str>,
) -> El {
    let sent = mail.in_sent();
    // Sent counts nothing as unread (W6).
    let unread = t.facts.unread && !sent;
    let tone = super::row_tone(k, unread);
    let subject = column::clean_preview(&crate::words::subject(&t.facts.subject)).into_owned();
    let preview = {
        let s = snippet(t);
        let mut end = s.len().min(preview_chars());
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        column::clean_preview(&s[..end]).into_owned()
    };
    let height = row_height(look.density);
    let amount_reserve = super::receipt_amount_reserve(receipt_amount, unread, 64.0);
    let room = (pane_width() - super::row_text_x(look.density, true, look.avatars) - f::end()).max(0.0);
    let plan = action_pill::plan(mail, t, look, false).for_state(state).fit(look, (room - amount_reserve).max(0.0));
    let lead_copy = super::lead_of(mail, t, false);
    // Its account's word where several are in view, its marks (omitting sign-in if promoted to pill),
    // then when: all of them quiet, none kept room for on a row without them.
    let word = column::account_word(mail, t, look.marks).map(|w| text(w).key("account-word").font(ty::META).color(tone.meta_color).a11y_hidden());
    let when = text(column::headed_date(mail, &t.key, t.facts.date)).key("time").font(ty::META).color(tone.time_color).a11y_hidden();
    let end = row().key("meta").gap(8.0).center_y().children(word).children(column::marks_with_triage::<S>(k, mail, t, plan.has_sign_in(), true)).child(when);
    let top = row().key("top").w_full().h(LINE).gap(10.0).center_y().a11y_hidden().child(sender(k, t, sent, tone)).child(end);
    // A summary is as wide as its words, not the line: an Arabic or Hebrew one then starts under its
    // sender, not at the row's far end.
    let words_room = room - plan.reserve(look) - amount_reserve - warning_room(t);
    let line = match lead_copy {
        Lead::Summary(ai_raw) => {
            let shown = super::strip_repeated_receipt_amount(&column::clean_preview(super::cap_chars(ai_raw, preview_chars())), receipt_amount);
            row()
                .key("line")
                .grow(1.0)
                .min_w(0.0)
                .h(LINE)
                .clip_rounded(0.0)
                .center_y()
                .a11y_hidden()
                .child(text(shown).key("subject").font(ROW_TEXT).color(tone.lead_color).help_when_truncated(ai_raw.to_owned()).truncate().shrink().min_w(0.0))
        }
        Lead::Subject { summary: Some(ai_raw) } => {
            let shown = super::strip_repeated_receipt_amount(&column::clean_preview(super::cap_chars(ai_raw, preview_chars())), receipt_amount);
            let subj = super::strip_repeated_receipt_amount(&subject, receipt_amount);
            let line = row().key("line").grow(1.0).min_w(0.0).h(LINE).clip_rounded(0.0).gap(8.0).center_y().a11y_hidden();
            let said = (!shown.is_empty()).then(|| text(shown).key("snippet").font(ROW_TEXT).color(tone.tail_color).help_when_truncated(ai_raw.to_owned()).truncate().shrink().min_w(0.0));
            subject_first(line, &subj, text(subj.clone()).key("subject").font(ROW_TEXT).color(tone.lead_color).truncate().shrink().min_w(0.0), said, words_room)
        }
        Lead::Subject { summary: None } => {
            let subj = super::strip_repeated_receipt_amount(&subject, receipt_amount);
            let prev = super::strip_repeated_receipt_amount(&preview, receipt_amount);
            let line = row().key("line").grow(1.0).min_w(0.0).h(LINE).clip_rounded(0.0).gap(8.0).center_y().a11y_hidden();
            let said = (!prev.is_empty()).then(|| text(prev).key("snippet").font(ROW_TEXT).color(tone.tail_color).truncate().shrink().min_w(0.0));
            subject_first(line, &subj, text(subj.clone()).key("subject").font(ROW_TEXT).color(tone.lead_color).truncate().shrink().min_w(0.0), said, words_room)
        }
    };
    let line = with_warning(k, t, line);
    // Mount any primary action pill on line 2 as a sibling AFTER `line.a11y_hidden()`, outside
    // `line`'s `clip_rounded(0.0)` so pill shadow and hit testing stay crisp.
    let pills = action_pill::cluster::<S>(k, t, look, state, &plan);
    let amount_el = super::receipt_amount_cell(receipt_amount, unread, tone, 64.0).map(|a| a.ml(4.0));
    let bottom = row().key("bottom").w_full().h(BOTTOM_LINE).gap(8.0).center_y().child(line).children(pills).children(amount_el);
    let picked = mail.is_picked(&t.key);
    let picking = mail.picking() || picked;
    let words = col().key("text").grow(1.0).min_w(0.0).gap(LINES_GAP).child(top).child(bottom);
    let inset_y = fill_inset();
    let inner_h = height - 2.0 * inset_y;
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
    let divider = super::bottom_divider_el(k, look.density, true, look.avatars);
    // A row that leaves slides out as the full-width list's do, then its room closes.
    col()
        .w_full()
        .px(f::inset())
        .py(inset_y)
        .child(inner)
        .children(divider)
        .arrives_whole()
        .transition(crate::shell::turn::row())
        .role("option")
        .label(action_pill::spoken_label(super::with_spoken_amount(thread_label(mail, t, look.marks), receipt_amount), &plan))
        .description(super::description_of(mail, t, false))
}
