//! The impostor guard's line in the reader (the engine reads the signs: inbox-engine's
//! impostor.rs): one calm sentence under the message's header saying what doesn't match, in
//! place of the name-and-address doubt (`thread::sender_doubt`) when both would speak. Never a
//! banner, never red words: the glyph alone carries the warning's colour.

use inbox_api::{Impostor, ReaderMessage};
use rune::{El, Icon, icon, row, text};
use rune_kit::Kit;

use crate::theme::{self, ty};

pub static ALERT: Icon = Icon {
    name: "inbox-alert",
    view: 16.0,
    body: r#"<path d="M8 2.25L14.25 13.25H1.75Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M8 6.5V9.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><circle cx="8" cy="11.25" r="0.75" fill="currentColor"/>"#,
};

/// What the line says for message `m`, when the engine found a sign.
pub fn words(m: &ReaderMessage) -> Option<String> {
    let from = m.header.from.address.as_deref().unwrap_or("");
    // As it stands over the mail: "Ana Ruiz", and not "Ana Ruiz via Team", is who the person writes to.
    let name = super::rows::without_relay(&m.header.from.name);
    Some(match m.impostor.as_ref()? {
        Impostor::Name { usual, .. } => format!("You write to {name} at {usual}; this came from {from}."),
        // A name with no domain of its own: this app's.
        Impostor::Lookalike { domain, like } if !like.contains('.') => format!("This isn't from {like}. It came from {domain}."),
        Impostor::Lookalike { domain, like } => format!("This came from {domain}, which looks like {like} but isn't."),
        // Only said on Google accounts, whose server always says what authenticated a message.
        Impostor::Unverified { domain, money } => {
            let asks = if *money { "money" } else { "a password or a sign-in" };
            format!("Gmail couldn't confirm this came from {domain}, and it asks for {asks}.")
        }
    })
}

/// What a suggested recipient's address carries when the guard doubts it (W7), in a few words
/// beside it: a sign found on a message from it.
pub fn short_words(sign: &Impostor) -> String {
    match sign {
        Impostor::Name { .. } => crate::words::NOT_USUAL_ADDRESS.to_owned(),
        Impostor::Lookalike { like, .. } => format!("looks like {like}"),
        Impostor::Unverified { .. } => "not confirmed as its sender".to_owned(),
    }
}

/// The line, or None.
pub fn line(k: &Kit, m: &ReaderMessage) -> Option<El> {
    let said = words(m)?;
    let i = theme::ink(k.dark);
    Some(
        row()
            .key("impostor")
            .w_full()
            .mt(-6.0)
            .gap(6.0)
            .items_start()
            .role("note")
            .label(said.clone())
            .child(row().h(ty::META.line_height).center_y().child(icon(&ALERT, 13.0).color(k.c.danger.fg).a11y_hidden()))
            .child(text(said).font(ty::META).color(i.text).wrap().shrink().a11y_hidden()),
    )
}

/// The warning on a row in any list (`Summary.warning`, the engine's words), or None.
pub fn on_row(k: &Kit, s: &inbox_api::Summary) -> Option<El> {
    let said = s.warning.clone()?;
    Some(
        row()
            .key("impostor")
            .gap(6.0)
            .center_y()
            .min_w(0.0)
            .shrink()
            .child(icon(&ALERT, 13.0).color(k.c.danger.fg).a11y_hidden())
            .child(text(said).font(crate::theme::weight(ty::META, 560.0)).color(k.c.danger.fg).truncate().shrink().min_w(0.0)),
    )
}
