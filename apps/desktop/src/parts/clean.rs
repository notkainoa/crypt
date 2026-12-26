//! Cleanup and the screener on the list's place: one row a sender, set as the list's rows are
//! (who, "412 conversations" and their newest subject a tone back, the newest date), the cursor's
//! fill the list's. Under the pointer what the keys do takes the date's place and nothing else
//! moves: Done, Unsubscribe and Keep in Cleanup, Yes and No in the screener. Nothing shows while
//! Cleanup is being found; an empty one says so on one line. And the inbox's "New senders" line.

use inbox_api::SenderGroup;
use rune::{Cursor, El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::App;
use crate::host::Host;
use crate::mail::clean::{Act, count_words};
use crate::mail::screen::Act as Screen;
use crate::mail::{Event, Mail};
use crate::theme::{self, frame as f, ty, weight};

/// The places' names in the band.
pub const TITLE: &str = "Clean up";
pub const SCREENER: &str = "New senders";

/// The band's name for the place on screen, where the tabs were; None when neither is.
pub fn title(k: &Kit, mail: &Mail) -> Option<El> {
    let name = if mail.cleaning() {
        TITLE
    } else if mail.screening() {
        SCREENER
    } else if mail.suggesting() {
        crate::parts::suggest::TITLE
    } else if mail.reading_places() {
        crate::parts::reading::TITLE
    } else {
        return None;
    };
    let i = theme::ink(k.dark);
    Some(row().key("heading").center_y().min_w(0.0).shrink().child(text(name).key("title").font(ty::TAB_ON).color(i.text).truncate().shrink().role("heading").label(name)))
}

/// A quiet word that acts, as the reader's "Unsubscribe" is.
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
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(text(words).font(ty::META).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut App, tx: &mut Tx| s.send(event.clone(), tx)),
    )
}

/// What a row's button does, to the sender it stands beside.
fn on_clean(g: &SenderGroup, act: Act) -> Event {
    Event::Clean(Act::On(g.account.clone(), g.sender.clone(), Box::new(act)))
}
fn on_screen(g: &SenderGroup, act: Screen) -> Event {
    Event::Screen(Screen::On(g.account.clone(), g.sender.clone(), Box::new(act)))
}

/// A pointer's move over a row, as the place's event.
type Point = fn(usize, [f32; 2]) -> Event;

/// One sender's row, the screener's or Cleanup's: `acts` are its hover actions.
fn sender_row(k: &Kit, mail: &Mail, n: usize, g: &SenderGroup, screener: bool, acts: Vec<El>) -> El {
    let (cursor, at, point): (bool, Event, Point) = if screener {
        (n == mail.screen_at(), Event::Screen(Screen::At(n)), |n, at| Event::Screen(Screen::Point(n, at)))
    } else {
        (n == mail.clean_at(), Event::Clean(Act::At(n)), |n, at| Event::Clean(Act::Point(n, at)))
    };
    let i = theme::ink(k.dark);
    let height = crate::parts::rows::column::row_height(inbox_core::Density::Roomy, f::phone());
    let count = count_words(g.conversations.len());
    let unread = if g.unread > 0 { format!(", {} unread", g.unread) } else { String::new() };
    let when = mail.clock().list_date(g.latest_ms);
    let label = format!("{}, {count}{unread}, newest {}, {when}", g.name, crate::words::subject(&g.subject));
    use crate::parts::rows::column::{ROW_TEXT, SENDER_READ, SENDER_UNREAD};
    let who = text(g.name.clone()).font(weight(ROW_TEXT, if g.unread > 0 { SENDER_UNREAD } else { SENDER_READ })).color(if g.unread > 0 { i.text } else { i.muted }).truncate().shrink().min_w(0.0);
    // Two of one name (a shop's receipts and its offers): which address, where the count is.
    let twice = !screener && mail.clean_groups().is_some_and(|all| all.iter().filter(|o| o.name == g.name).count() > 1);
    let count = if twice { format!("{count} · {}", g.sender) } else { count };
    let subject = text(count).font(ROW_TEXT).color(if g.unread > 0 { i.text } else { i.faint }).truncate().shrink().min_w(0.0);
    let preview = text(crate::words::subject(&g.subject)).font(ROW_TEXT).color(i.faint).truncate().grow(1.0).shrink().min_w(0.0);
    let date = text(when).font(ty::META).color(i.faint).group_opacity(1.0, 0.0);
    let mut r = row()
        .key(format!("sender-{}-{}", g.account, g.sender))
        .role("option")
        .label(label)
        .hover_group()
        .w_full()
        .h(height)
        .pl(f::text_x() - f::inset())
        .pr(f::end() - f::inset())
        .radius(8.0)
        .center_y()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut App, tx: &mut Tx| s.send(at.clone(), tx))
        .child(row().w(f::sender()).min_w(f::sender()).child(who).a11y_hidden())
        .child(el().w(24.0))
        .child(row().grow(1.0).min_w(0.0).gap(14.0).clip_rounded(0.0).child(subject).child(preview).a11y_hidden())
        .child(el().w(16.0))
        .child(date.a11y_hidden());
    // Under the pointer: what a key does, by name, where the date was (a touch screen has none;
    // its keys and the command menu do the same).
    if !f::touch() {
        // The pointer moves the cursor as a key does (the list's way), on a move only.
        r = r.on_pointer_move_local(move |s: &mut App, p: rune::PointerEvent, tx: &mut Tx| s.send(point(n, [p.window_x, p.window_y]), tx));
        let acts = row().key(format!("sender-acts-{n}")).gap(2.0).center_y().children(acts);
        r = r.child(acts.pin(None, Some((height - 28.0) / 2.0), Some(f::end() - f::inset() - 8.0), None).group_opacity(0.0, 1.0));
    }
    if cursor {
        r = r.fill(i.selected).focus_selected(true);
    }
    col().key(format!("sender-row-{n}")).w_full().px(f::inset()).child(k.interactive(r))
}

/// The layer over the list while Cleanup or the screener is on screen.
pub fn layer(s: &App, k: &Kit) -> El {
    if s.mail.suggesting() {
        return crate::parts::suggest::layer(s, k);
    }
    if s.mail.reading_places() {
        return crate::parts::reading::layer(s, k);
    }
    let mail = &s.mail;
    let i = theme::ink(k.dark);
    let base = col().key("senders-layer").transition(rune::Transition::none()).instant_changes().absolute(0.0, 0.0).w_full().h_full().fill(i.page);
    let (name, rows): (&str, Vec<El>) = if mail.screening() {
        let held = mail.screened();
        let rows = held
            .iter()
            .enumerate()
            .map(|(n, g)| {
                let acts = vec![act(k, format!("screen-yes-{n}"), "Yes", on_screen(g, Screen::Yes)), act(k, format!("screen-no-{n}"), "No", on_screen(g, Screen::No))];
                sender_row(k, mail, n, g, true, acts)
            })
            .collect();
        (SCREENER, rows)
    } else {
        let Some(groups) = mail.clean_groups() else { return base };
        let rows = groups
            .iter()
            .enumerate()
            .map(|(n, g)| {
                let mut acts = vec![act(k, format!("clean-done-{n}"), "Done", on_clean(g, Act::Done))];
                if let Some((message, _, _)) = g.unsubscribe.as_ref().filter(|_| mail.clean_way(g).is_some()) {
                    // The question opens here, as the reader's opens at its own Unsubscribe.
                    acts.push(act(k, format!("unsubscribe-{message}"), "Unsubscribe", on_clean(g, Act::Unsubscribe)));
                }
                acts.push(act(k, format!("clean-keep-{n}"), "Keep", on_clean(g, Act::Keep)));
                sender_row(k, mail, n, g, false, acts)
            })
            .collect();
        (TITLE, rows)
    };
    if rows.is_empty() {
        let words = if name == TITLE { "Nothing to clean up. Mail that needs you, has a day still to come or a bill to pay isn't listed here." } else { "Nobody new is waiting." };
        let line = text(words).font(ty::UI).color(i.faint).role("status").label(words);
        return base.center().pb(80.0).child(line);
    }
    let body = col().key("sender-rows").role("listbox").label(name).w_full().pt(4.0).pb(64.0).children(rows);
    let scroll = col().key("senders-scroll").w_full().h_full().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).items_center().child(body);
    base.child(k.scroll_bar(scroll))
}

/// The longest the line's words run, however wide the window.
const LINE_MAX: f32 = 340.0;

/// The inbox's line while the screener holds anyone: who, and Review (its place); in a band with no
/// room for a name, "3 new senders", which is its Review. It takes only the `room` the tabs leave
/// it, so they keep theirs, and it sits in the band's own height, before Search, so it comes and
/// goes without moving the list. Returns the element and its measured width (including trailing margin).
pub fn new_senders(s: &App, k: &Kit, room: impl Fn() -> f32) -> Option<(El, f32)> {
    let Some((named, counted)) = s.mail.new_senders_line().filter(|_| !f::phone()) else {
        return crate::parts::suggest::band_line(s, k, room);
    };
    let i = theme::ink(k.dark);
    let font = weight(ty::CONTROL, 520.0);
    let (pad, gap, end) = (10.0, 6.0, 10.0);
    let review = rune::text::measure("Review", &[], font, None).0.ceil() + 2.0 * pad;
    let room = (room() - review - gap - end).min(LINE_MAX);
    let words = named.into_iter().find(|w| rune::text::measure(w, &[], ty::META, None).0.ceil() <= room);
    let (said, label) = match &words {
        Some(_) => ("Review".to_owned(), "Review new senders".to_owned()),
        None => (counted.clone(), format!("Review {counted}")),
    };
    let button_w = rune::text::measure(&said, &[], font, None).0.ceil() + 2.0 * pad;
    let words_w = words.as_ref().map_or(0.0, |w| rune::text::measure(w, &[], ty::META, None).0.ceil() + gap);
    let total_w = words_w + button_w + end;
    let button = row()
        .key("screen-review")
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
        .child(text(said).font(font).color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send(Event::Screen(Screen::Open), tx));
    Some((
        row()
            .key("new-senders-line")
            .gap(gap)
            .mr(end)
            .center_y()
            .children(words.map(|w| text(w.clone()).key("new-senders-words").font(ty::META).color(i.muted).role("status").label(w)))
            .child(k.interactive(button)),
        total_w,
    ))
}
