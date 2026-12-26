//! What is said while a phone is being connected, in one wording for both sides: the service sends
//! these finished to the phone (`words` beside `state` or `error`), and the app's window says the
//! same ones. A phone makes up a sentence of its own only for what no service can tell it: that it
//! can't be reached.

/// A sentence with {device} filled in, from what the device says of itself: its model, or its name.
pub fn said(words: &str, model_or_name: &str) -> String {
    words.replace("{device}", device(model_or_name))
}

/// "iPhone", "iPad", or "device" for anything else.
pub fn device(model_or_name: &str) -> &'static str {
    let is = |what: &str| model_or_name.split_whitespace().next() == Some(what);
    if is("iPhone") { "iPhone" } else if is("iPad") { "iPad" } else { "device" }
}

/// The phone waits, with its six digits on the screen.
pub const WAITING: &str = "Does your Mac show this number? Then choose Yes there, and your mail comes here.";
pub const REFUSED: &str = "Your Mac didn't let this {device} in. If that was a mistake, scan a new code.";
/// Nobody said yes or no.
pub const RAN_OUT: &str = "Nobody answered in time. Make a new code and keep Aplos open.";
/// A yes that couldn't be carried out.
pub const FAILED: &str = "Connecting this {device} didn't work. Make a new code on your Mac, then try again.";
/// The same, where another try would come to the same: too many are connected.
pub const FULL: &str = "Your Mac has eight devices connected. Disconnect one there, then scan a new code.";
/// With other Macs linked, whose devices the list there shows too: one of theirs makes no room here.
pub const FULL_HERE: &str = "Eight devices were connected through your Mac. Disconnect one of those there, then scan a new code.";
/// The list the Macs share is full, whoever filled it.
pub const NO_ROOM: &str = "There's no room for another device in the list your Macs share.";
/// Or too many were disconnected, and the Mac keeps each in mind so that it never comes back by itself.
pub const MARKS: &str = "Your Mac can't connect any more devices. It has disconnected too many.";
/// Unknown, used or over: which of them isn't said.
pub const CODE_OVER: &str = "This code doesn't work any more. Scan the one your Mac shows now.";
pub const BUSY: &str = "Your Mac is asking about another device. Answer that first, then scan again.";
/// The password was used for a new device a moment ago, and nobody let it in.
pub const LATER: &str = "Your Mac just turned a new device down. Wait five minutes, or make a new code on your Mac.";
/// The phone's key was signed out before, for good: it makes a new one for the next code.
pub const KEY: &str = "This {device} was disconnected before. Make a new code on your Mac and scan it.";
/// Signed out for good.
pub const REMOVED: &str = "This {device} isn't connected to your Mac any more. You can connect it again at your Mac.";

// What the phone says where no service can send it anything, or says of itself. It has copies of its
// own (Swift can't read these); a test of the phone's compares them with this file.

/// On the Mac, and on the phone itself.
pub const CONNECTED: &str = "Your mail is on your {device}.";
pub const CONNECTED_HERE: &str = "Your mail is on this {device}.";
pub const TAILSCALE_OFF_HERE: &str = "Tailscale seems to be off on this {device}. Your {device} reaches your Mac through it. Turn it on, with the same account as on your Mac.";
/// Nothing answers: that the Mac sleeps is a guess, and said as one.
pub const NOT_ANSWERING: &str = "Your Mac isn't answering. It may be asleep. New mail comes when it wakes.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_what_the_device_is() {
        for (who, want) in [("iPhone 16", "this iPhone in"), ("iPad Air", "this iPad in"), ("iPhone", "this iPhone in"), ("iPhoney", "this device in"), ("Chrome on Mac", "this device in"), ("", "this device in")] {
            let words = said(REFUSED, who);
            assert!(words.contains(want) && !words.contains('{'), "{who}: {words}");
        }
    }

    #[test]
    fn each_is_a_sentence_somebody_can_act_on() {
        for words in [WAITING, REFUSED, RAN_OUT, FAILED, FULL, FULL_HERE, MARKS, NO_ROOM, CODE_OVER, BUSY, LATER, KEY, REMOVED, CONNECTED, CONNECTED_HERE, TAILSCALE_OFF_HERE, NOT_ANSWERING] {
            assert!(words.ends_with('.') && !words.contains("Crypt") && !words.contains("  "), "{words}");
        }
    }
}
