//! Search's tips in the right column, as Superhuman's search shows them: while the search field
//! has the keys, what the field takes, each an example and what it finds (only what the engine
//! reads: mail/find.rs). Once the keys go to the results, the column is the person's again.

use rune::{El, col, text};
use rune_kit::Kit;

use crate::mail::Mail;
use crate::theme::{self, frame as f, ty, weight};

/// Each tip: what's typed, and what it finds.
const TIPS: [(&str, &str); 10] = [
    ("from:ana", "From someone called Ana"),
    ("from:me", "Mail you sent"),
    ("to:ana", "To someone called Ana"),
    ("\"exact words\"", "Those words together"),
    ("has:attachment", "With attachments"),
    ("subject:lunch", "Lunch in the subject"),
    ("in:sent", "In Sent"),
    ("is:unread", "Unread conversations (⇧U)"),
    ("is:starred", "Starred conversations (⇧S)"),
    ("older_than:1y", "More than a year old"),
];

/// The tips, while search is open with its field holding the keys; None otherwise (and for a
/// split of the person's own, which is a list, not a search).
pub fn search(k: &Kit, mail: &Mail) -> Option<El> {
    mail.finder().filter(|f| f.in_field && f.split.is_none())?;
    let i = theme::ink(k.dark);
    let mut list = col().key("search-tips").role("list").label("Search tips").w_full().px(f::SIDE_PAD).pt(4.0).pb(24.0).gap(14.0).transition(rune::Transition::none()).instant_changes();
    list = list.child(text("Tips").key("tips-heading").font(weight(ty::ROW, 600.0)).color(i.text).role("heading").level(2).label("Tips"));
    for (n, (typed, finds)) in TIPS.iter().enumerate() {
        let finds = crate::keys::here(finds);
        list = list.child(
            col()
                .key(format!("tip-{n}"))
                .role("listitem")
                .label(format!("{typed}: {finds}"))
                .w_full()
                .gap(1.0)
                .child(text((*typed).to_owned()).font(weight(ty::UI, 560.0)).color(i.text).truncate().a11y_hidden())
                .child(text(finds).font(ty::UI).color(i.muted).truncate().a11y_hidden()),
        );
    }
    Some(list)
}
