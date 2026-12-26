//! Mute and block on screen: the reader's word for a muted conversation, and Settings' blocked
//! senders, each with Unblock.
use rune::{El, Tx, col, row, text};
use rune_kit::Kit;

use crate::host::Host;
use crate::mail::{Event, Mail};
use crate::theme::{self, ty};

/// Beside how many messages under the subject: "Muted".
pub fn byline(mail: &Mail, key: &inbox_api::Key) -> Option<String> {
    mail.is_muted(key).then(|| crate::words::MUTED.to_owned())
}

/// Settings › Blocked senders, while anyone is (nothing to manage otherwise): each by name and
/// address, with Unblock.
pub fn blocked<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
    let list = &mail.quiet().blocked;
    if list.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let mut out = col().key("blocked-list").w_full().role("list");
    for b in list {
        let shown = if b.name.trim().is_empty() || b.name == b.address { b.address.clone() } else { format!("{} · {}", b.name, b.address) };
        let address = b.address.clone();
        let unblock = row()
            .key(format!("blocked-{}-unblock", b.address))
            .role("button")
            .label(crate::words::unblock(if b.name.trim().is_empty() { &b.address } else { &b.name }))
            .h(28.0)
            .px(10.0)
            .center()
            .radius(7.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(crate::words::UNBLOCK).font(ty::UI).color(i.muted).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::Unblock(address.clone()), tx));
        out = out.child(row().key(format!("blocked-{}", b.address)).role("listitem").label(shown.clone()).w_full().h(36.0).px(24.0).gap(12.0).center_y().justify_between().child(text(shown).font(ty::CONTROL).color(i.text).truncate().shrink().a11y_hidden()).child(k.interactive(unblock)));
    }
    Some(col().key("blocked-heading").w_full().py(4.0).child(out))
}
