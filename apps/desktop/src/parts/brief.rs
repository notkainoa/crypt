//! The morning brief: from the first look at the inbox each morning until noon, one quiet
//! line under the band, on each of the inbox's splits. Who wrote since last night, what's on today (invitations, reminders
//! coming back), and who's still waiting on the person's answer from before, each part a link
//! that opens its mail. Put away with its close button, it stays away for the rest of the day.

use std::ops::Range;

use inbox_api::know::{Morning, Named};
use rune::{El, GrowthSpec, Link, LinkPaint, Span, SpringPair, Transition, Tx, col, icon, rich, row};
use rune_kit::{Kit, glyphs};

use crate::app::App;
use crate::host::Host;
use crate::mail::know::KnowEvent;
use crate::mail::{Event, Item};
use crate::theme::{self, frame as f, ty};

/// The link that opens the conversations waiting on the person.
const WAITING: &str = "waiting";
/// Its Hide button's key.
const HIDE: &str = "brief-close";

/// A name as it's said in passing: the first word of it.
fn first(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name).trim_end_matches(',')
}

/// Whom a list names (three at most, each person once: Marcus's two conversations are one
/// Marcus) and how many more people there are; conversations past those the engine named count
/// as one person each.
fn people(v: &[Named], total: usize) -> (Vec<&Named>, usize) {
    // People by their whole name (two Marcuses are two people); those named, by the first name
    // said (never "Marcus, Marcus").
    let mut people: Vec<String> = vec![];
    let mut named: Vec<&Named> = vec![];
    for n in v {
        let whole = n.who.trim().to_lowercase();
        if people.contains(&whole) {
            continue;
        }
        people.push(whole);
        if named.len() < 3 && !named.iter().any(|o| first(&o.who).eq_ignore_ascii_case(first(&n.who))) {
            named.push(n);
        }
    }
    let all = people.len() + total.saturating_sub(v.len());
    let more = all.saturating_sub(named.len());
    (named, more)
}

/// "A", "A and B", "A, B and C".
fn joined(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The brief's words, with the ranges that open something and what they open.
fn words(m: &Morning, clock: &inbox_core::LocalClock) -> (String, Vec<(Range<usize>, String)>) {
    let mut t = String::new();
    let mut links: Vec<(Range<usize>, String)> = vec![];
    // Each linked part is pushed with its range; the glue between them is plain.
    let sentence = |t: &mut String, links: &mut Vec<(Range<usize>, String)>, lead: &str, parts: Vec<(String, String)>, tail: &str| {
        if !t.is_empty() {
            t.push(' ');
        }
        t.push_str(lead);
        let n = parts.len();
        for (i, (said, id)) in parts.into_iter().enumerate() {
            if i > 0 {
                t.push_str(if i + 1 == n { " and " } else { ", " });
            }
            let start = t.len();
            t.push_str(&said);
            links.push((start..t.len(), id));
        }
        t.push_str(tail);
    };
    let id = |n: &Named| n.key.row_key();
    if m.overnight_total > 0 {
        let (named, more) = people(&m.overnight, m.overnight_total);
        let names: Vec<(String, String)> = named.into_iter().map(|n| (first(&n.who).to_owned(), id(n))).collect();
        let tail = match more {
            0 => " wrote.".to_owned(),
            1 => ", and one more.".to_owned(),
            n => format!(", and {n} more."),
        };
        // With more after them, every name is a list item: "Sasha, Marcus, Priya, and 3 more."
        // Without a name left (those named were all done with), only how many.
        if names.is_empty() {
            if !t.is_empty() {
                t.push(' ');
            }
            t.push_str(&match more {
                1 => "Since last night, one person wrote.".to_owned(),
                n => format!("Since last night, {n} people wrote."),
            });
        } else if more > 0 {
            if !t.is_empty() {
                t.push(' ');
            }
            t.push_str("Since last night: ");
            for (i, (said, link)) in names.into_iter().enumerate() {
                if i > 0 {
                    t.push_str(", ");
                }
                let start = t.len();
                t.push_str(&said);
                links.push((start..t.len(), link));
            }
            t.push_str(&tail);
        } else {
            sentence(&mut t, &mut links, "Since last night, ", names, &tail);
        }
    }
    if !m.today.is_empty() {
        let events: Vec<(String, String)> = m.today.iter().map(|n| (format!("{} at {}", if n.who.trim().is_empty() { crate::words::subject(&n.subject) } else { n.who.trim().to_owned() }, clock.time(n.at_ms)), id(n))).collect();
        sentence(&mut t, &mut links, "Today: ", events, ".");
    }
    if !m.back.is_empty() {
        let back: Vec<(String, String)> = m.back.iter().map(|n| (crate::words::subject(&n.subject), id(n))).collect();
        let when = joined(&m.back.iter().map(|n| clock.time(n.at_ms)).collect::<Vec<_>>());
        let verb = if back.len() == 1 { "comes" } else { "come" };
        sentence(&mut t, &mut links, "", back, &format!(" {verb} back at {when}."));
    }
    if m.waiting_total > 0 {
        // "Still waiting on your answer: Juliet, Grace, and 3 more." The phrase opens them all.
        if !t.is_empty() {
            t.push(' ');
        }
        let (named, more) = people(&m.waiting, m.waiting_total);
        let names: Vec<(String, String)> = named.into_iter().map(|n| (first(&n.who).to_owned(), id(n))).collect();
        let n = names.len();
        // Without a name left: "3 people are still waiting on your answer."
        let alone = n == 0;
        t.push_str(&match (alone, more) {
            (false, _) => "Still ".to_owned(),
            (true, 1) => "One person is still ".to_owned(),
            (true, more) => format!("{more} people are still "),
        });
        let start = t.len();
        t.push_str("waiting on your answer");
        links.push((start..t.len(), WAITING.to_owned()));
        if alone {
            t.push('.');
        } else {
            t.push_str(": ");
            for (i, (said, link)) in names.into_iter().enumerate() {
                if i > 0 {
                    t.push_str(if more == 0 && i + 1 == n { " and " } else { ", " });
                }
                let start = t.len();
                t.push_str(&said);
                links.push((start..t.len(), link));
            }
            t.push_str(&match more {
                0 => ".".to_owned(),
                1 => ", and one more.".to_owned(),
                n => format!(", and {n} more."),
            });
        }
    }
    (t, links)
}

/// The tab's page under the band: the brief, then the list. Everything in it lands at once, but
/// for a Done that takes
/// the brief's last name: then the brief fades in place as the row slides out, and its room is held
/// and closes with the row's, so nothing above the row goes before it and the list doesn't jump
/// (acceptance N5). The list keeps its own motion.
pub fn page(s: &App, k: &Kit, body: El) -> El {
    let page = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .growth(GrowthSpec { spring: crate::shell::turn::GAP, edge: rune::edge::NO_MASK })
        .children(block(s, k).map(El::arrives_whole))
        .child(body.arrives_whole().animated_changes());
    if s.mail.brief_leaving() {
        let out = crate::shell::turn::ROW_OUT;
        page.child_exit(Transition::opacity().springs(SpringPair::new(out, out)))
    } else {
        page.instant_changes()
    }
}

/// Put away for today; the keys go back to the list the button leaves.
fn hide(s: &mut App, tx: &mut Tx) {
    s.send(Event::Know(KnowEvent::PutAway), tx);
    tx.focus(crate::parts::list::KEY, false);
}

/// The brief, while it's the morning and it has something to say. It stays while picking: the
/// picks' bar is the dock's, at the window's foot, and the brief going would move the list under
/// the rows being picked.
pub fn block(s: &App, k: &Kit) -> Option<El> {
    let mail = &s.mail;
    let m = mail.morning()?;
    let i = theme::ink(k.dark);
    let (said, links) = words(&m, mail.clock());
    let spans: Vec<Span> = links.iter().map(|(r, _)| Span::new(r.start, r.end).color(i.text)).collect();
    // One line at every width, on every split: the first row stays where it is as tabs change.
    let mut t = rich(said.clone(), spans).key("brief-words").font(ty::UI).color(i.muted).truncate().w_full().grow(1.0).shrink().min_w(0.0).label(said);
    for (r, id) in &links {
        t = t.link(Link::new(r.clone(), id.clone()).hover(LinkPaint::new().underline(i.text)));
    }
    let keys: Vec<(String, inbox_api::Key)> = m.overnight.iter().chain(&m.today).chain(&m.back).chain(&m.waiting).map(|n| (n.key.row_key(), n.key.clone())).collect();
    t = t.on_link(move |s: &mut App, id: &str, tx: &mut Tx| {
        if id == WAITING {
            s.send(Event::FindWith("is:unanswered".to_owned()), tx);
        } else if let Some((_, key)) = keys.iter().find(|(k, _)| k == id) {
            s.send(Event::Activate(Item::Thread(key.clone())), tx);
        }
    });
    let close = row()
        .key(HIDE)
        .role("button")
        .label("Hide until tomorrow")
        .help("Hide until tomorrow")
        .w(28.0)
        .h(28.0)
        .center()
        .radius(7.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&glyphs::CLOSE, 12.0).color(i.faint).group_color(i.muted).a11y_hidden())
        .on_press_tx(hide)
        // Its own keys (Return, Space) make it a Tab stop after the brief's words, as a link is,
        // without Full Keyboard Access.
        .on_key(|s: &mut App, ev: &rune::KeyEvent, tx: &mut Tx| {
            let plain = !(ev.mods.cmd || ev.mods.alt || ev.mods.ctrl || ev.mods.shift);
            if plain && (ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(t) if t == " ")) {
                hide(s, tx);
                return true;
            }
            false
        });
    // A region of its own: F6 takes the keys to it from the list (its links, then Hide, by Tab),
    // and on to the next pane; the list keeps J and K.
    Some(row().key("brief").role("region").label("Morning brief").w_full().pl(f::text_x()).pr(f::end() - 6.0).pt(2.0).pb(12.0).gap(12.0).items_start().child(t).child(k.interactive(close).mt(-4.0)).transition(rune::Transition::none()))
}
