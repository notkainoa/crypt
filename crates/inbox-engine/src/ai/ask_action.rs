//! What a mail's own button asks the person to do (approve, submit, confirm, sign…), as the row's
//! one action. Most real asks come from a service, not a person, and end in one link: its words
//! say which of a few fixed verbs it is. The label is always one of ours, never the mail's; a
//! link that only invites (read, view, learn more) or signs in is no ask.

use inbox_api::{ActionKind, ActionSlot, ConfirmationPolicy, SuggestedAction};

use super::preextract::VerifiedLink;
use super::verify::{build_verified_action, link_allowed_for_action};

/// Words that turn a link's meaning round or end something ("Confirm cancellation", "Don't
/// renew", "Decline to sign"): one verb out of such a link would say the opposite of what it does,
/// so it gets no button at all. ("don" and "t" are "don't", split.)
const TURNS: &[&str] = &[
    "no", "not", "t", "don", "dont", "never", "without", "instead", "cancel", "cancels", "canceling", "cancelling", "cancellation", "decline", "deny", "reject", "refuse", "dispute", "undo", "revoke",
    "delete", "deletion", "remove", "removal", "terminate", "termination", "closure", "stop", "end", "close", "leave", "skip", "opt", "off", "out", "up", "unsubscribe",
];

/// Words that make a whole mail about ending something: "Confirm" under "Cancel your booking?"
/// confirms the end of it.
const ENDS: &[&str] = &[
    "cancel", "canceled", "cancelled", "canceling", "cancelling", "cancellation", "delete", "deleted", "deletion", "remove", "removed", "removal", "terminate", "termination", "close", "closing", "closure",
    "end", "ending", "stop", "decline", "declined", "reject", "rejected",
];

/// The verb a link's words ask for, strongest first, and the kind of action that opens it.
fn verb(label: &str, url: &str) -> Option<(&'static str, ActionKind)> {
    // Time off is a thing to approve, not a "no".
    let lower = plain(label).replace("time off", "timeoff").replace("time-off", "timeoff");
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let has = |w: &str| words.contains(&w);
    let pair = |a: &str, b: &str| words.windows(2).any(|w| w == [a, b]);
    if words.len() > 8 || pair("sign", "in") || pair("sign", "up") || pair("log", "in") || has("login") || has("signin") || has("password") || words.iter().any(|w| TURNS.contains(w)) {
        return None;
    }
    let path = url.to_ascii_lowercase();
    let doc = |label| Some((label, ActionKind::ReviewDoc));
    let open = |label| Some((label, ActionKind::OpenLink));
    if path.contains("/pull/") || path.contains("/merge_requests/") || pair("pull", "request") || pair("merge", "request") {
        return doc("Review PR");
    }
    if has("approve") {
        return doc("Approve");
    }
    if has("sign") || has("esign") {
        return doc("Sign");
    }
    if has("submit") || has("upload") || pair("turn", "in") {
        return doc("Submit");
    }
    if has("form") || has("questionnaire") || ((has("complete") || has("finish")) && (has("application") || has("registration") || has("enrollment") || has("enrolment"))) {
        return doc("Fill in form");
    }
    if (has("update") || has("change")) && (has("card") || pair("payment", "method") || pair("billing", "details") || pair("billing", "information") || pair("billing", "info")) {
        return open("Update card");
    }
    if has("renew") {
        return open("Renew");
    }
    if has("confirm") {
        return open("Confirm");
    }
    if pair("a", "time") && (has("pick") || has("choose") || has("book")) || pair("book", "appointment") || pair("schedule", "appointment") {
        return open("Pick a time");
    }
    has("review").then_some(("Review", ActionKind::ReviewDoc))
}

/// How much of a mail's start says what it is about.
const START: usize = 800;

/// Words that mean a mail guards the account itself or money leaving it.
const GUARDS: &[&str] = &[
    "was this you", "is this you", "was it you", "it's you", "it was you", "wasn't you", "not you?", "if this was you", "recognize this", "recognise this", "new sign-in", "new sign in",
    "new login", "new log-in", "sign-in attempt", "sign in attempt", "login attempt", "log-in attempt", "signin attempt", "trying to sign in", "trying to log in", "tried to sign in", "tried to log in",
    "signed in", "logged in", "sign-in request", "login request", "new device", "this device", "trusted device", "another device", "unrecognized", "unrecognised", "unauthorized", "unauthorised",
    "suspicious", "unusual activity", "unusual sign", "security alert", "security notice", "your identity", "two-factor", "two-step", "2fa", "multi-factor", "passkey", "password", "passcode",
    "verification code", "security code", "one-time", "recovery", "email address", "e-mail address", "phone number", "mobile number", "change of address", "account access", "access your account",
    "access to your", "api key", "ssh key", "authenticator", "sign in to approve", "this sign-in", "this login", "attempt to sign in", "attempt to log in", "signing in", "logging in", "new browser",
    "other device", "your account was", "delete your account", "deleting your account", "account deletion", "close your account", "closing your account", "wants to connect", "third-party access",
    "nameserver", "another carrier", "port-out", "new owner", "administrator", "shipping address", "delivery address", "confirm your email", "verify your email", "confirm your payment", "transfer", "withdraw", "payout", "wire money", "payee", "beneficiary", "bank account", "direct debit",
];

/// What an Approve or a Confirm may be about: everyday things that open no door and move no
/// money. Those two words alone say nothing, and no list of dangers is ever whole, so they need
/// one of these in the subject or on the link itself.
const ORDINARY: &[&str] = &[
    "expense report", "expense claim", "expenses", "timesheet", "time sheet", "time off", "time-off", "leave request", "vacation request", "holiday request", "shift", "pull request", "merge request",
    "appointment", "booking", "reservation", "attendance", "rsvp", "meeting", "interview", "viewing", "airport transfer", "airport pickup", "permission form", "permission slip", "field trip", "proof",
    "artwork", "mockup",
];

/// A mail's words as they're matched: `plain_case`, in lower case.
fn plain(text: &str) -> String {
    plain_case(text).to_lowercase()
}

/// Single spaces, one kind of apostrophe and of hyphen, and nothing invisible or that turns the
/// writing's direction between the letters.
fn plain_case(text: &str) -> String {
    let same: String = text
        .chars()
        .filter(|c| !matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'))
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{2010}'..='\u{2015}' => '-',
            c => c,
        })
        .collect();
    same.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether an Approve or a Confirm is about something everyday (`ORDINARY`).
fn ordinary(subject: &str, label: &str) -> bool {
    let (subject, label) = (plain(subject), plain(label));
    if subject.split(|c: char| !c.is_alphanumeric()).any(|w| ENDS.contains(&w)) {
        return false;
    }
    ORDINARY.iter().any(|w| has_phrase(&subject, w) || has_phrase(&label, w))
}

/// Whether a mail is about getting into the person's account, changing how it's reached, or
/// moving money out. Such mail can be real and still have been set off by someone else, and its
/// link often acts as soon as it opens: it never gets a button, whatever the link says, so the
/// person reads it first. A button too few costs a click; one too many could cost the account.
pub(super) fn guards_account(subject: &str, text: &str) -> bool {
    // A ride from the airport moves no money.
    let read = |s: &str| plain(s).replace("airport transfer", "airport ride");
    let subject = read(subject);
    let start = read(&text.chars().take(START).collect::<String>());
    // Signing in at all, where it's the subject; in the text it's most mail's footer.
    let signs_in = ["sign in", "sign-in", "signin", "log in", "log-in", "login"].iter().any(|w| subject.contains(w));
    signs_in || GUARDS.iter().any(|w| has_phrase(&subject, w) || has_phrase(&start, w))
}

/// The link in its own words and where it goes, for the tooltip and the question before it opens:
/// our label is one verb, and only the link itself says all of what it does.
fn opens(link: &VerifiedLink) -> String {
    let words: String = plain_case(&link.label).chars().filter(|c| !c.is_control() && !matches!(c, '\u{201c}' | '\u{201d}' | '"')).take(60).collect();
    match words.trim() {
        "" => format!("Opens {}", link.host),
        words => format!("Opens \u{201c}{words}\u{201d} on {}", link.host),
    }
}

/// Whether `text` has `phrase` from the start of a word ("transfer" in "transfers", not in
/// "retransfer"); one that ends in "you" ends there too ("it's you", not "it's your turn").
fn has_phrase(text: &str, phrase: &str) -> bool {
    text.match_indices(phrase).any(|(at, _)| {
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        !word(text[..at].chars().next_back()) && !(phrase.ends_with("you") && word(text[at + phrase.len()..].chars().next()))
    })
}

/// The row's action for the first link that asks for something and goes somewhere the sender's
/// own mail may send the person (`link_allowed_for_action`): none on mail that guards the
/// account, and Approve and Confirm only for everyday things. One that may act as it opens asks
/// first.
pub(super) fn of_links(subject: &str, text: &str, links: &[VerifiedLink], sender_domain: Option<&str>, trust_tier: u8) -> Option<SuggestedAction> {
    if guards_account(subject, text) {
        return None;
    }
    links.iter().find_map(|link| {
        let (label, kind) = verb(&link.label, &link.url)?;
        if matches!(label, "Approve" | "Confirm") && !ordinary(subject, &link.label) {
            return None;
        }
        if !link_allowed_for_action(kind, link, sender_domain, trust_tier) {
            return None;
        }
        let mut action = build_verified_action(kind, ActionSlot::RowPrimary, Some(link), None, None, None, None, Some(opens(link)));
        action.label = label.to_owned();
        if matches!(label, "Approve" | "Confirm" | "Renew") {
            action.confirm = ConfirmationPolicy::ConfirmPopover;
        }
        Some(action)
    })
}

#[cfg(test)]
mod tests {
    use super::super::preextract::LinkHint;
    use super::*;

    fn said(label: &str) -> Option<&'static str> {
        verb(label, "https://acme.example/x").map(|(l, _)| l)
    }

    #[test]
    fn a_links_own_words_say_what_it_asks() {
        for (label, want) in [
            ("Approve expense report", "Approve"),
            ("Review and approve", "Approve"),
            ("Sign the agreement", "Sign"),
            ("Submit assignment", "Submit"),
            ("Upload your documents", "Submit"),
            ("Complete the permission form", "Fill in form"),
            ("Finish your application", "Fill in form"),
            ("Approve time off", "Approve"),
            ("Update payment method", "Update card"),
            ("Renew membership", "Renew"),
            ("Confirm your appointment", "Confirm"),
            ("Pick a time", "Pick a time"),
            ("Review document", "Review"),
        ] {
            assert_eq!(said(label), Some(want), "{label}");
        }
        assert_eq!(verb("View it", "https://github.com/a/b/pull/12").map(|v| v.0), Some("Review PR"));
    }

    #[test]
    fn a_link_that_asks_for_nothing_gets_no_action() {
        for label in ["Sign me up", "Leave a review", "Change billing plan", "Read more", "View in browser", "Our design system", "Sign in", "Log in to review", "Reset password", "Print proof", "Paypal", "See what our reviewers liked best about the new spring line"] {
            assert_eq!(said(label), None, "{label}");
        }
    }

    #[test]
    fn a_link_that_says_no_never_becomes_a_yes() {
        for label in [
            "Confirm cancellation", "Cancel booking", "Don't renew", "Don\u{2019}t renew", "Do not renew", "Decline to sign", "Submit cancellation request", "Confirm and close account", "Sign out everywhere",
            "Reject and submit feedback", "Never approve", "Confirm removal: remove Sam", "Stop and review", "Confirm removal", "Approve termination",
        ] {
            assert_eq!(said(label), None, "{label}");
        }
        // And what is offered is quoted whole, with nothing in it that could play a trick.
        let link = |label: &str| VerifiedLink { index: 1, url: "https://acme.example/x".into(), host: "acme.example".into(), registrable: "acme.example".into(), label: label.into(), hint: LinkHint::Generic };
        assert_eq!(opens(&link("Confirm  your appointment")), "Opens \u{201c}Confirm your appointment\u{201d} on acme.example");
        assert_eq!(opens(&link("Confirm\u{202e}\" on bank")), "Opens \u{201c}Confirm on bank\u{201d} on acme.example");
        assert_eq!(opens(&link("")), "Opens acme.example");
    }

    #[test]
    fn it_only_opens_the_senders_own_place() {
        let link = |registrable: &str, label: &str| VerifiedLink {
            index: 1,
            url: format!("https://{registrable}/x"),
            host: registrable.into(),
            registrable: registrable.into(),
            label: label.into(),
            hint: LinkHint::Generic,
        };
        let of = |subject: &str, text: &str, links: &[VerifiedLink], tier| of_links(subject, text, links, Some("acme.example"), tier);
        let approve = of("Expense report from Tom", "Tom spent $42 on lunch.", &[link("acme.example", "Read more"), link("acme.example", "Approve expense report")], 3).expect("an action");
        assert_eq!((approve.label.as_str(), approve.kind), ("Approve", ActionKind::ReviewDoc));
        // It may act as it opens, so it asks first.
        assert_eq!(approve.confirm, ConfirmationPolicy::ConfirmPopover);
        assert!(of("Expense report", "", &[link("elsewhere.example", "Approve")], 3).is_none());
        // Mail nothing vouches for offers no button at all.
        assert!(of("Your booking", "", &[link("acme.example", "Confirm")], 1).is_none());
        // Real mail from the real company, set off by somebody else: read it first.
        for (subject, text, label) in [
            ("New sign-in to your account", "", "Approve"),
            ("Confirm your new email address", "", "Confirm"),
            ("Was this you?", "", "Yes, approve"),
            ("Action needed", "Someone is trying to log in from a new device.", "Approve"),
            ("Action needed", "Confirm it\u{2019}s you to continue.", "Confirm"),
            ("Please confirm", "You asked for a transfer of $900 to a new payee.", "Confirm"),
            ("Your recovery phone number was changed", "", "Review"),
        ] {
            assert!(of(subject, text, &[link("acme.example", label)], 3).is_none(), "{subject}: {text}");
        }
        assert!(of("Tom's timesheet", "It's your turn to approve.", &[link("acme.example", "Approve")], 3).is_some());
        // Ordinary asks still have theirs, a footer about signing in included.
        let footer = "Your appointment is on Tuesday at 3. ".to_owned() + &"We look forward to it. ".repeat(3) + "Log in to see all your appointments.";
        assert_eq!(of("Your appointment on Tuesday", &footer, &[link("acme.example", "Confirm appointment")], 3).map(|a| a.label).as_deref(), Some("Confirm"));
    }

    /// Mails the testers made up to get past a list of dangers: each is worded as a real company
    /// would, and each could have been set off by somebody else.
    #[test]
    fn approve_and_confirm_are_only_for_everyday_things() {
        let link = |label: &str| VerifiedLink { index: 1, url: "https://acme.example/x".into(), host: "acme.example".into(), registrable: "acme.example".into(), label: label.into(), hint: LinkHint::Generic };
        for (subject, text) in [
            ("Confirm your email", "Tap below to confirm your email and finish the change to your account."),
            ("Action required", "Do you want to approve this sign-in from Chrome on Windows?"),
            ("Action required", "We noticed an attempt to sign in to Acme from Lagos."),
            ("Approve this request", "Somebody is signing in on a new browser."),
            ("Security check", "A new sign\u{2011}in from Windows needs your approval."),
            ("Approve new authenticator app", "An authenticator app was added to your account."),
            ("Confirm account deletion", "We got a request to delete your account."),
            ("Confirm closing your account", ""),
            ("An app wants to connect", "Backup Tool is asking to read your files. Approve to let it in."),
            ("Third-party access", "Mail Helper requested access to your mailbox."),
            ("Approve nameserver change", "The nameservers for example.com will change."),
            ("Confirm your payment", "Confirm sending $900 to J. Smith."),
            ("Approve purchase", "A purchase of $1,240 at Best Buy is waiting for you."),
            ("Port-out request", "Approve moving your number to another carrier."),
            ("Confirm new shipping address", "The delivery address on your order was changed."),
            ("Finish on your other device", "Confirm to continue in the browser you started in."),
            ("New administrator", "Approve sam@example.com as an owner of your workspace."),
            ("Confirm SSH key", "A new SSH key was added."),
            ("Turn off extra protection?", "Confirm turning off two-step verification."),
            ("New location", "Your account was used from Oslo. Approve if so."),
            // About something everyday, and about ending it.
            ("Cancel your booking?", "We got a request to cancel your table for four."),
            ("Your appointment cancellation", ""),
            // An everyday word in the text alone is not enough.
            ("Action required", "Approve to continue. Your next meeting is on Friday."),
        ] {
            for label in ["Approve", "Confirm", "Yes, approve", "Confirm now"] {
                assert!(of_links(subject, text, &[link(label)], Some("acme.example"), 3).is_none(), "{label}: {subject}");
            }
        }
        for (subject, text, label, want) in [
            ("Expense report from Tom", "Tom spent $42 on lunch.", "Approve", "Approve"),
            ("Your appointment on Tuesday", "See you at 3.", "Confirm", "Confirm"),
            ("Pull request #12", "Dana asks for a review.", "Review", "Review"),
            ("Permission form: museum trip", "Please complete it by Friday.", "Complete the form", "Fill in form"),
            ("Time off request", "Sam asked for July 3 to 7.", "Approve", "Approve"),
            ("Your airport transfer", "Confirm your pick-up time for Friday.", "Confirm", "Confirm"),
            ("Tom needs you", "", "Approve expense report", "Approve"),
        ] {
            assert_eq!(of_links(subject, text, &[link(label)], Some("acme.example"), 3).map(|a| a.label).as_deref(), Some(want), "{subject}");
        }
    }
}
