//! Calm, flat Suggestions surface (zero AI badges, zero layout shift, pure `theme::ink` tokens).
//! Renders either the quiet one-line band prompt or the list-place review view matching `clean.rs`.
use inbox_api::{Recommendation, RecommendationAction};
use rune::{Cursor, El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::App;
use crate::host::Host;
use crate::mail::suggest::{Act, TO_FEED, TO_IMPORTANT, TO_OTHER};
use crate::mail::{Event, Mail};
use crate::theme::{self, frame as f, ty, weight};

pub const TITLE: &str = "Suggestions";
const LINE_MAX: f32 = 340.0;

fn act(k: &Kit, key: String, words: &'static str, event: Event) -> El {
    let i = theme::ink(k.dark);
    k.interactive(
        row()
            .key(key)
            .role("button")
            .label(words)
            .h(28.0)
            .px(8.0)
            .center()
            .radius(6.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(text(words).font(ty::META).color(i.muted).a11y_hidden())
            .on_press_tx(move |s: &mut App, tx: &mut Tx| s.send(event.clone(), tx)),
    )
}

fn suggest_row(k: &Kit, mail: &Mail, n: usize, r: &Recommendation) -> El {
    let i = theme::ink(k.dark);
    let cursor = n == mail.suggest_at();
    let height = crate::parts::rows::column::row_height(inbox_core::Density::Roomy, f::phone());
    use crate::parts::rows::column::{ROW_TEXT, SENDER_READ};

    let who = text(r.name.clone())
        .font(weight(ROW_TEXT, SENDER_READ))
        .color(i.text)
        .truncate()
        .shrink();
    let reason = text(r.reason.clone())
        .font(ROW_TEXT)
        .color(i.muted)
        .truncate()
        .grow(1.0)
        .shrink()
        .min_w(0.0);

    let mut acts = Vec::new();
    for &action in &r.actions {
        let label = match action {
            RecommendationAction::MoveToFeed => TO_FEED,
            RecommendationAction::MoveToOther => TO_OTHER,
            RecommendationAction::MoveToImportant => TO_IMPORTANT,
            RecommendationAction::Unsubscribe => {
                if mail.suggest_way(r).is_none() {
                    continue;
                }
                "Unsubscribe"
            }
            RecommendationAction::Keep => "Keep",
        };
        acts.push(act(
            k,
            // Its question opens here, as the reader's opens at its own Unsubscribe.
            match &r.unsubscribe {
                Some((message, _, _)) if action == RecommendationAction::Unsubscribe => format!("unsubscribe-{message}"),
                _ => format!("suggest-act-{n}-{label}"),
            },
            label,
            Event::Suggest(Act::ApplyAt(n, action)),
        ));
    }
    acts.push(act(
        k,
        format!("suggest-dismiss-{n}"),
        "Dismiss",
        Event::Suggest(Act::DismissAt(n)),
    ));

    let a11y_label = format!("{}: {}", r.name, r.reason);
    let mut row_el = row()
        .key(format!("suggest-{}", r.id))
        .role("option")
        .label(a11y_label)
        .hover_group()
        .w_full()
        .h(height)
        .pl(f::text_x() - f::inset())
        .pr(f::end() - f::inset())
        .radius(8.0)
        .center_y()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut App, tx: &mut Tx| s.send(Event::Suggest(Act::At(n)), tx))
        .child(row().w(f::sender()).min_w(f::sender()).child(who).a11y_hidden())
        .child(el().w(24.0))
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .clip_rounded(0.0)
                .child(reason)
                .a11y_hidden(),
        );

    if !f::touch() {
        row_el = row_el.on_pointer_move_local(move |s: &mut App, p: rune::PointerEvent, tx: &mut Tx| {
            s.send(Event::Suggest(Act::Point(n, [p.window_x, p.window_y])), tx)
        });
        let acts_row = row()
            .key(format!("suggest-acts-{n}"))
            .gap(2.0)
            .center_y()
            .children(acts);
        let group_vis = if cursor {
            acts_row
        } else {
            acts_row.group_opacity(0.0, 1.0)
        };
        row_el = row_el.child(group_vis.pin(
            None,
            Some((height - 28.0) / 2.0),
            Some(f::end() - f::inset() - 8.0),
            None,
        ));
    }

    if cursor {
        row_el = row_el.fill(i.selected).focus_selected(true);
    }
    col()
        .key(format!("suggest-row-{n}"))
        .w_full()
        .px(f::inset())
        .child(k.interactive(row_el))
}

/// Full list-place overlay when Suggestions is open.
pub fn layer(s: &App, k: &Kit) -> El {
    let mail = &s.mail;
    let i = theme::ink(k.dark);
    let base = col()
        .key("suggestions-layer")
        .transition(rune::Transition::none())
        .instant_changes()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(i.page);
    let items = mail.suggestions();
    if items.is_empty() {
        let words = "No suggestions right now.";
        let line = text(words)
            .font(ty::UI)
            .color(i.faint)
            .role("status")
            .label(words);
        return base.center().pb(80.0).child(line);
    }
    let rows: Vec<El> = items
        .iter()
        .enumerate()
        .map(|(n, r)| suggest_row(k, mail, n, r))
        .collect();
    let body = col()
        .key("suggestion-rows")
        .role("listbox")
        .label(TITLE)
        .w_full()
        .pt(4.0)
        .pb(64.0)
        .children(rows);
    let scroll = col()
        .key("suggestions-scroll")
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .items_center()
        .child(body);
    base.child(k.scroll_bar(scroll))
}

/// Quiet in-band strip shown in the band's own height when suggestions exist (zero layout shift).
/// Returns the element and its measured width (including trailing margin).
pub fn band_line(s: &App, k: &Kit, room: impl Fn() -> f32) -> Option<(El, f32)> {
    let (named, compact) = s.mail.suggestions_line().filter(|_| !f::phone())?;
    let i = theme::ink(k.dark);
    // As quiet as the words beside it: it can wait, and the tabs are what the bar is for.
    let font = weight(ty::META, 520.0);
    let (pad, gap, end) = (10.0, 6.0, 10.0);
    let review = rune::text::measure("Review", &[], font, None).0.ceil() + 2.0 * pad;
    let avail = (room() - review - gap - end).min(LINE_MAX);
    let words = named
        .into_iter()
        .find(|w| rune::text::measure(w, &[], ty::META, None).0.ceil() <= avail);
    // With no room even for the count it waits for a wider window (the command menu still has it):
    // a suggestion never costs the tabs their names.
    let count = rune::text::measure(&compact, &[], font, None).0.ceil() + 2.0 * pad + end;
    if words.is_none() && count > room() {
        return None;
    }
    let (said, label) = match &words {
        Some(_) => ("Review".to_owned(), "Review suggestions".to_owned()),
        None => (compact.clone(), format!("Review {compact}")),
    };
    let button_w = rune::text::measure(&said, &[], font, None).0.ceil() + 2.0 * pad;
    let words_w = words.as_ref().map_or(0.0, |w| rune::text::measure(w, &[], ty::META, None).0.ceil() + gap);
    let total_w = words_w + button_w + end;
    let button = row()
        .key("suggest-review")
        .role("button")
        .label(label)
        .h(28.0)
        .px(pad)
        .center_y()
        .radius(7.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .hover_group()
        .child(text(said).font(font).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send(Event::Suggest(Act::Open), tx));
    Some((
        row()
            .key("suggestions-line")
            .gap(gap)
            .mr(end)
            .center_y()
            .children(words.map(|w| {
                text(w.clone())
                    .key("suggestions-words")
                    .font(ty::META)
                    .color(i.muted)
                    .role("status")
                    .label(w)
            }))
            .child(k.interactive(button)),
        total_w,
    ))
}