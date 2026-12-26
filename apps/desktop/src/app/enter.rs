//! Return on a button the keys are on presses it. The window presses only on Space and hands Return
//! on to the page's own commands, so Return on "Reply" (to one person) answered everyone, and on a
//! place in the sidebar opened the mail behind it. Here Return is sent on as Space; where nothing was
//! there to press, the Space comes back and does what Return does.

use super::*;

/// The Return that went on as Space: where the keys were, and when.
pub(super) struct Sent {
    on: String,
    at: f64,
}

/// How long the Space sent for a Return may take to come back (it does with the next frame).
const BACK: f64 = 0.5;

fn plain(ev: &KeyEvent) -> bool {
    ev.mods == rune::Mods::default()
}

/// What holds the keys as a page, not as a button: Return there is the page's own ("open", "Reply all"),
/// and Space turns the page.
pub(super) fn page(k: &str) -> bool {
    let leaf = k.rsplit('/').next().unwrap_or(k);
    k == list::KEY || k == thread::KEY || leaf == "reader" || leaf == "heading" || leaf == "new-message" || k == crate::parts::compose::SCROLL_KEY || leaf.starts_with("conversation-") || leaf.starts_with("html-")
}

/// A tick in the question that comes by itself after adding an account: a Return meant for the password
/// before it changes nothing there. Space does, as on any tick.
fn unread_tick(s: &App, k: &str) -> bool {
    s.accounts.asking.is_some() && k.rsplit('/').next().unwrap_or(k).starts_with("own-address-pick-")
}

/// The key as the page hears it, or `None` when a Return went on to the button the keys are on.
pub(super) fn heard(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> Option<KeyEvent> {
    let now = tx.clock();
    if let Some(sent) = s.entered.take()
        && now - sent.at < BACK
        && plain(ev)
        && matches!(&ev.key, rune::Key::Text(t) if t == " ")
        && tx.focused() == Some(sent.on.as_str())
    {
        return Some(KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() });
    }
    if ev.key == rune::Key::Enter
        && plain(ev)
        && tx.focus_visible()
        && !typing(tx)
        && s.composer.moving.is_none()
        && let Some(on) = tx.focused().filter(|k| !page(k) && !unread_tick(s, k)).map(str::to_owned)
    {
        // Held, it presses once.
        if !tx.key_repeat() {
            s.entered = Some(Sent { on, at: now });
            tx.send_key(KeyEvent { key: rune::Key::Text(" ".into()), mods: rune::Mods::default() });
        }
        return None;
    }
    Some(ev.clone())
}

/// Where the keys were as a sheet opened over the window.
#[derive(Default)]
pub(super) struct From {
    /// The button they were on as the last thing was done, while no sheet was up.
    last: Option<String>,
    /// A sheet is up, opened from this button.
    under: Option<String>,
    sheet: bool,
    /// The sheet has closed and this button is to have the keys: asked for until it has them, a few
    /// looks at most.
    giving: Option<(String, u8)>,
}

impl From {
    /// The keys are on their way to a button: nobody else is to take them for want of an owner.
    pub(super) fn giving(&self) -> bool {
        self.giving.is_some()
    }
}

fn sheet_up(s: &App) -> bool {
    matches!(s.mail.overlay(), Overlay::Settings | Overlay::Shortcuts | Overlay::Rule { .. } | Overlay::AddAccount { .. } | Overlay::DeleteLabel { .. } | Overlay::ReceiptsExport)
}

/// Before anything is done: the button the keys are on now, in case a sheet opens from it. Asked here,
/// not as time goes by: nothing draws between one key and the next, so what was seen last was a button
/// back.
pub(super) fn on_a_button(s: &mut App, tx: &Tx) {
    // Not once a sheet is open: more is sent before the next look at it (`back_to_the_button`), and the
    // keys are the sheet's by then.
    if !s.from_button.sheet && !sheet_up(s) {
        s.from_button.last = tx.focused().filter(|k| tx.focus_visible() && !page(k) && !typing(tx)).map(str::to_owned);
    }
}

/// Settings, the keyboard help and the other sheets give the keys back to the button that opened them;
/// they went to the list, and Tab began again at the top of the window.
pub(super) fn back_to_the_button(s: &mut App, tx: &mut Tx) {
    let sheet = sheet_up(s);
    // The first run's question and setup see to their own: the page can change under a sheet, and a button
    // from before it is gone.
    if s.first_run_over_mail() {
        s.from_button = From { sheet, ..From::default() };
        return;
    }
    match (s.from_button.sheet, sheet) {
        (false, true) => s.from_button.under = s.from_button.last.take(),
        (true, false) => {
            // Unless what closed it asked for the keys itself (a field, a mail it opened).
            if let Some(key) = s.from_button.under.take()
                // (A sheet closed by Escape asks for the list, for want of anything better.)
                && s.focus_next.as_deref().is_none_or(page)
                && s.wanted_field().is_none()
                && *s.mail.overlay() == Overlay::None
            {
                s.focus_list_tries = 0;
                s.focus_next = None;
                s.from_button.giving = Some((key, 12));
            }
        }
        (false, false) | (true, true) => {}
    }
    s.from_button.sheet = sheet;
    // The sheet still holds the keys while it fades, so the button may not get them at once.
    if let Some((key, left)) = s.from_button.giving.take() {
        let has = tx.focused();
        let its = has == Some(key.as_str());
        // The person has gone on to something else.
        if sheet || !its && has.is_some_and(|k| !page(k)) {
            return;
        }
        if !its {
            tx.focus(key.clone(), true);
        }
        // It has them: two looks more, for the list was asked to take them as the sheet closed, and may
        // only now get to it.
        let left = if its { left.min(2) } else { left };
        s.from_button.giving = left.checked_sub(1).map(|n| (key, n));
    }
}

#[cfg(test)]
mod tests {
    use super::super::questions::Ran;
    use super::*;
    use crate::mail::{Item, Selection};

    /// The app with the window's own keys, as the window has them.
    fn window(name: &str) -> Ran {
        let mut ran = Ran::new(name);
        ran.rt.on_key = Some(on_key);
        ran
    }

    fn key(ran: &mut Ran, key: rune::Key) {
        ran.rt.key(KeyEvent { key, mods: rune::Mods::default() });
        ran.frames();
    }

    fn on(ran: &Ran) -> Option<String> {
        ran.rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key)
    }

    /// Tab until the keys are on `want`.
    fn tab_to(ran: &mut Ran, want: &str) {
        for _ in 0..60 {
            if on(ran).as_deref() == Some(want) {
                return;
            }
            key(ran, rune::Key::Tab);
        }
        panic!("Tab never came to {want}");
    }

    fn first(ran: &Ran) -> Item {
        ran.rt.state.mail.list().items().iter().find(|i| matches!(i, Item::Thread(_))).cloned().expect("mail")
    }

    #[test]
    fn return_on_reply_answers_the_one_it_names() {
        let mut ran = window("enter-reply");
        let mail = first(&ran);
        ran.send(Event::Activate(mail));
        assert!(matches!(ran.rt.state.mail.selection(), Selection::Reading { .. }));
        tab_to(&mut ran, "reply-first");
        key(&mut ran, rune::Key::Enter);
        let mode = ran.rt.state.composer.draft.as_ref().map(|d| d.mode);
        assert_eq!(mode, Some(crate::compose::Mode::Reply), "not everyone");
    }

    #[test]
    fn a_sheet_gives_the_keys_back_to_the_button_it_came_from() {
        let mut ran = window("enter-back");
        ran.rt.state.focus_next = Some("nav-settings".to_owned());
        ran.frames();
        assert_eq!(on(&ran).as_deref(), Some("nav-settings"));
        key(&mut ran, rune::Key::Enter);
        assert_eq!(*ran.rt.state.mail.overlay(), Overlay::Settings, "Return opens it");
        key(&mut ran, rune::Key::Escape);
        assert_eq!(*ran.rt.state.mail.overlay(), Overlay::None);
        assert_eq!(on(&ran).as_deref(), Some("nav-settings"));
    }

    /// By its own key from another button, as well.
    #[test]
    fn settings_by_its_key_gives_the_keys_back_too() {
        let mut ran = window("enter-back-key");
        for _ in 0..3 {
            key(&mut ran, rune::Key::Function(6));
            if on(&ran).is_some_and(|k| !page(&k)) {
                break;
            }
        }
        key(&mut ran, rune::Key::Tab);
        let was = on(&ran);
        assert!(was.as_deref().is_some_and(|k| !page(k)), "{was:?}");
        ran.send(Event::OpenSettings);
        key(&mut ran, rune::Key::Escape);
        assert_eq!(on(&ran), was);
    }

    /// To's lines were open and To became an ordinary field: Escape still closes what is written.
    #[test]
    fn escape_is_not_kept_by_lines_that_are_gone() {
        let mut ran = window("enter-to-gone");
        ran.send(Event::Compose(crate::compose::Mode::New));
        ran.rt.state.composer.to_open = true;
        ran.rt.state.composer.focus(crate::compose::Field::Body);
        ran.frames();
        for _ in 0..2 {
            key(&mut ran, rune::Key::Escape);
        }
        assert!(ran.rt.state.composer.draft.is_none(), "closed");
    }

    #[test]
    fn return_on_a_page_is_the_pages_own() {
        let mut ran = window("enter-page");
        key(&mut ran, rune::Key::Down);
        key(&mut ran, rune::Key::Enter);
        assert!(matches!(ran.rt.state.mail.selection(), Selection::Reading { .. }), "from the list it opens");
        key(&mut ran, rune::Key::Enter);
        assert!(ran.rt.state.composer.draft.is_some(), "and in the mail it answers");
    }

    /// Down from a place in the sidebar moves the list's highlight, and takes the keys there: with the
    /// ring still on the place, two things looked chosen, and Return went to the wrong one.
    #[test]
    fn the_arrows_take_the_keys_from_a_button_to_the_list() {
        let mut ran = window("enter-arrows");
        for _ in 0..6 {
            if on(&ran).is_some_and(|k| !page(&k)) {
                break;
            }
            key(&mut ran, rune::Key::Function(6));
        }
        let was = on(&ran);
        assert!(was.as_deref().is_some_and(|k| !page(k)), "{was:?}");
        key(&mut ran, rune::Key::Down);
        assert!(on(&ran).is_none_or(|k| page(&k)), "{:?}", on(&ran));
        key(&mut ran, rune::Key::Enter);
        assert!(matches!(ran.rt.state.mail.selection(), Selection::Reading { .. }));
    }
}
