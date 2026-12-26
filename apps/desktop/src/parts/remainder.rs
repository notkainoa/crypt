//! Unusual senders under Needs you (at the bottom of the list, and when Needs you is empty):
//! mail that looks like someone it isn't is never in Needs you, but it may be a friend on a new
//! address who does need the person, and nowhere else in the UI points to it. Everything else
//! lives in the tabs and sidebar, so no "Also new:" counts are shown here.

use rune::{El, row, text};
use rune_kit::Kit;

use crate::host::Host;
use crate::mail::{Event, Mail};
use crate::theme::{self, ty};

/// One quiet link for unusual senders when any exist: "1 unusual sender".
struct Place {
    key: &'static str,
    words: String,
    event: Event,
}

fn places(mail: &Mail) -> Vec<Place> {
    let Some((n, _, _)) = mail.unusual_senders() else {
        return Vec::new();
    };
    let words = format!("{n} {}", if n == 1 { "unusual sender" } else { "unusual senders" });
    vec![Place { key: "unusual", words, event: Event::ShowUnusual }]
}

#[cfg(test)]
pub(crate) fn said(mail: &Mail) -> Vec<String> {
    places(mail).into_iter().map(|p| p.words).collect()
}

/// Quiet link to unusual senders when present, or `None` when there are none.
pub fn links<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
    let places = places(mail);
    if places.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let mut line = row().key("remainder").w_full().ml(-6.0).gap(4.0).center_y().flex_wrap();
    for p in places {
        let event = p.event;
        line = line.child(
            k.interactive(
                row()
                    .key(format!("remainder-{}", p.key))
                    .role("link")
                    .label(p.words.clone())
                    .h(24.0)
                    .px(6.0)
                    .center_y()
                    .radius(theme::craft::KEYCAP)
                    .hover(i.hover)
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .cursor(rune::Cursor::Pointer)
                    .child(text(p.words).font(ty::META).color(i.muted).a11y_hidden())
                    .on_press_tx(move |s: &mut S, tx| s.send(event.clone(), tx)),
            ),
        );
    }
    Some(line)
}

/// The quiet unusual-sender link under Needs you's last row, once the whole list is here.
pub fn line<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
    if !crate::parts::list::needs_you(mail) || mail.list().end() < mail.list().total() {
        return None;
    }
    let x = crate::parts::rows::heading_x(true) - 6.0;
    Some(row().key("remainder-line").w_full().pl(x + 6.0).pr(x).pt(18.0).child(links::<S>(k, mail)?.min_w(0.0)))
}
