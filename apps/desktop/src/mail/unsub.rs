//! Unsubscribing, the rest of the ladder (the one-click POST and the message to the list are the
//! engine's, `UnsubWay`): OpenCode's agent where a list has only a page, asked the first time with
//! what it gets; the next way down when one didn't work; and mail from a list after the person
//! left it ("Still sending after you unsubscribed on 12 November"), with Block beside it.

use std::collections::HashMap;

use super::UnsubWay;

/// What the ladder keeps beyond each message's state (`Mail::unsub`).
#[derive(Clone, Debug, Default)]
pub struct Ladder {
    /// Messages whose way didn't work this session, and its rung (`rank`): the next press offers
    /// only the ways below it.
    pub stepped: HashMap<String, u8>,
    /// The person said yes to OpenCode's agent once (kept with the frame): its first question,
    /// what it gets, isn't asked again.
    pub agent_ok: bool,
}

/// A way's rung, first tried first.
pub fn rank(way: &UnsubWay) -> u8 {
    match way {
        UnsubWay::OneClick => 0,
        UnsubWay::Mail => 1,
        UnsubWay::Agent(_) => 2,
        UnsubWay::Page(_) => 3,
    }
}

/// Mail from a list arriving this long after an unsubscribe is "still sending": lists get two
/// days, as Gmail's rules for bulk senders give them.
pub const GRACE_MS: i64 = 2 * 24 * 60 * 60 * 1000;

/// When the person unsubscribed, for a message dated `date` that the list sent after its grace.
pub fn still_sending(date: i64, done: Option<i64>) -> Option<i64> {
    done.filter(|d| date > d + GRACE_MS)
}

/// The reader's line while the agent works.
pub const AGENT_WORKING: &str = "OpenCode is unsubscribing…";

/// Why OpenCode's agent (or the engine on its way to it) didn't unsubscribe, in the person's words.
/// After the first three, Unsubscribe opens the list's page instead.
pub fn agent_failure(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "unsubscribeSignIn" => "The list's page wants a sign-in, so OpenCode stopped. Unsubscribe again to open the page yourself.",
        "unsubscribeNoBrowser" => "OpenCode has no browser to open the list's page with. Unsubscribe again to open it yourself.",
        "unsubscribeAgentFailed" => "OpenCode couldn't finish the list's page. Unsubscribe again to open it yourself.",
        "unsubscribeOff" => "The AI was turned off, so nothing was done.",
        "unsubscribeStopped" => "Aplos stopped because the AI was turned off. The list may already have heard. Unsubscribe again to look at its page yourself.",
        "openCodeAway" => "OpenCode isn't answering, so nothing was done. Try again when it's running.",
        "accountOff" => "AI is off for this account, so nothing was done. You can turn it on in Settings › Sorting and AI.",
        "openCodeOff" => "OpenCode isn't connected, so nothing was done. Connect it in Settings › Sorting and AI.",
        _ => return None,
    })
}
/// The same list is being unsubscribed from another of its messages.
pub const AGENT_BUSY: &str = "OpenCode is already unsubscribing from this list.";

/// The question before unsubscribing, at the message's own link: what will happen, as the menu's
/// choices. OpenCode's agent the first time says what it gets.
pub fn confirm_menu(way: &UnsubWay, agent_ok: bool) -> rune::PopupMenu {
    use crate::words::title;
    use rune::{PopupItem, PopupMenu};
    let mut menu = PopupMenu::new();
    match way {
        UnsubWay::OneClick => menu = menu.item(PopupItem::new("yes", title(crate::words::UNSUBSCRIBE, false))),
        UnsubWay::Mail => menu = menu.item(PopupItem::new("yes", title("Send the list a message to unsubscribe", false))),
        UnsubWay::Page(_) => menu = menu.item(PopupItem::new("yes", title("Open the list's unsubscribe page", false))),
        UnsubWay::Agent(_) => {
            if !agent_ok {
                menu = menu
                    .item(PopupItem::new("about", "OpenCode Opens the Page in a Browser and Finishes It").enabled(false))
                    .item(PopupItem::new("gets", "It Gets the Page's Address and Yours, Nothing Else").enabled(false))
                    .separator();
            }
            menu = menu.item(PopupItem::new("yes", title("Unsubscribe with OpenCode", false))).item(PopupItem::new("page", title("Open the list's page instead", false)));
        }
    }
    menu.item(PopupItem::new("no", "Cancel"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_sending_after_grace_only() {
        let done = 1_000_000_000_000;
        assert_eq!(still_sending(done + GRACE_MS + 1, Some(done)), Some(done));
        assert_eq!(still_sending(done + GRACE_MS, Some(done)), None);
        assert_eq!(still_sending(done - 5, Some(done)), None);
        assert_eq!(still_sending(done + GRACE_MS * 3, None), None);
    }
}
