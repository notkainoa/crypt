//! What Needs you left out, under its last row and under nothing at all when it's empty: how much
//! new mail went elsewhere, and where, each one press away. A short list is only worth trusting
//! when it says what it isn't showing.

use inbox_api::{HomeSection, SidebarBucket};
use rune::{El, row, text};
use rune_kit::Kit;

use crate::host::Host;
use crate::mail::{Event, Mail};
use crate::theme::{self, ty};

/// One place with new mail in it: "11 updates".
struct Place {
    key: &'static str,
    words: String,
    event: Event,
}

fn places(mail: &Mail) -> Vec<Place> {
    let counted = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut out = Vec::new();
    for (section, one, many) in [(HomeSection::Updates, "update", "updates"), (HomeSection::NewPeople, "from someone new", "from new people")] {
        // (Those with a warning are said on their own, below.)
        let n = mail.home_section_unread(section.slug()).saturating_sub(mail.unusual_in(section.slug()).len());
        if n > 0 {
            out.push(Place { key: section.slug(), words: counted(n, one, many), event: Event::SetTab(section.slug()) });
        }
    }
    // Mail that looks like someone it isn't is never in Needs you, but it may be a friend on a new
    // address who does need them: said here, in words that don't cry wolf.
    if let Some((n, _, _)) = mail.unusual_senders() {
        out.insert(0, Place { key: "unusual", words: counted(n, "unusual sender", "unusual senders"), event: Event::ShowUnusual });
    }
    // The places in the sidebar hold every account's mail; one account's own list doesn't count them.
    if *mail.band_scope() == inbox_core::MailScope::Inboxes {
        for (bucket, one, many) in [
            (SidebarBucket::ReceiptsRecords, "receipt", "receipts"),
            (SidebarBucket::Newsletters, "newsletter", "newsletters"),
            (SidebarBucket::EverythingElse, "other", "others"),
        ] {
            let scope = crate::mail::dir::bucket_scope(bucket);
            let n = mail.directory().shown_unread(&scope);
            if n > 0 {
                out.push(Place { key: bucket.slug(), words: counted(n, one, many), event: Event::SetScope(scope) });
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) fn said(mail: &Mail) -> Vec<String> {
    places(mail).into_iter().map(|p| p.words).collect()
}

/// The places as one quiet line of links, or None when nothing new went anywhere else.
pub fn links<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
    let places = places(mail);
    if places.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let mut line = row().key("remainder").w_full().ml(-6.0).gap(4.0).center_y().flex_wrap().child(text("Also new:").font(ty::META).color(i.faint).ml(6.0).mr(2.0));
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

/// The line under Needs you's last row, once the whole list is here.
pub fn line<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
    if !crate::parts::list::needs_you(mail) || mail.list().end() < mail.list().total() {
        return None;
    }
    let x = crate::parts::rows::heading_x(true) - 6.0;
    Some(row().key("remainder-line").w_full().pl(x + 6.0).pr(x).pt(18.0).child(links::<S>(k, mail)?.min_w(0.0)))
}
