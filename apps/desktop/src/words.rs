//! The app's words, said the same way everywhere: one table for each thing more than one place
//! names.
//!
//! - States: an account that isn't syncing and a message waiting to send (Settings' account rows,
//!   the sidebar's foot, Sent's strip and a conversation's sent block). docs/style.md ("Words for
//!   states") lists them; use these, not a second set.
//! - Commands: the command menu (`mail::commands`), the Mac menu bar (`native/menu.rs`), and the
//!   list's and the reader's pop-up menus (`parts/list.rs`, `parts/thread.rs`), in the app's
//!   sentence case; [`title`] gives a Mac menu's form of them.
//!
//! Ready for translation later: each line is one whole template with its values named
//! (`{since}`, `{time}`, `{n}`), never glued from pieces, so a translation can order it as its
//! language needs; [`fill`] puts the values in, and a count's form is chosen in one place
//! ([`plural`]). Dates and times arrive as values already written for the person's region.

use inbox_core::time::LocalClock;
use inbox_api::{Trouble, TroubleKind};

/// A forward of a message longer than one can carry.
pub const FORWARD_TOO_LONG: &str = "This message is too long to forward whole. It ends with a line that says so.";

/// The person's own draft in a conversation, longer than the reader holds: where it can be carried
/// on whole, and where it can't.
pub const DRAFT_LONG: &str = "This is the start of a long draft. Open it from Drafts to continue it.";
pub const DRAFT_TOO_LONG: &str = "This is the start of a draft too long to continue here. All of it is in your mail account.";

/// A template with its named values put in: `fill("since {time}", &[("time", "9:40 PM")])`.
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    // One pass over the template: a value that itself reads "{name}" (a label so named) stays
    // as it is, never filled again.
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}').map(|close| (&after[..close], close)) {
            Some((name, close)) if let Some((_, value)) = values.iter().find(|(n, _)| *n == name) => {
                out.push_str(value);
                rest = &after[close + 1..];
            }
            _ => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A count in words, the one place its form is chosen: `plural(n, "{n} file", "{n} files")`.
/// English has two forms; a translation would pick by its language's plural rules here
/// (rune-i18n's `PluralKey` has the CLDR categories).
pub fn plural(n: usize, one: &str, other: &str) -> String {
    fill(form(n, one, other), &[("n", &n.to_string())])
}

/// As [`plural`], the count written with its thousands grouped ("2,250 conversations").
pub fn plural_grouped(n: usize, one: &str, other: &str) -> String {
    fill(form(n, one, other), &[("n", &crate::mail::dir::grouped(n))])
}

/// Which form a count takes: the one place it's chosen.
fn form<'a>(n: usize, one: &'a str, other: &'a str) -> &'a str {
    if n == 1 { one } else { other }
}

/// Where the mail is kept, in a sentence: "this Mac" on a Mac, "this computer" elsewhere.
#[cfg(target_os = "macos")]
pub const THIS_COMPUTER: &str = "this Mac";
#[cfg(not(target_os = "macos"))]
pub const THIS_COMPUTER: &str = "this computer";

/// The same word at the start of a sentence or a title.
#[cfg(target_os = "macos")]
pub const THIS_COMPUTER_CAP: &str = "This Mac";
#[cfg(target_arch = "wasm32")]
pub const THIS_COMPUTER_CAP: &str = "Your Mac";
#[cfg(all(not(target_os = "macos"), not(target_arch = "wasm32")))]
pub const THIS_COMPUTER_CAP: &str = "This computer";

/// Settings › Appearance and ⌘K: the folder a person's theme files are in, and a new one to start from.
pub const THEMES_FOLDER: &str = "Open themes folder";
pub const NEW_THEME: &str = "Copy OpenCode as a new theme";

/// An account's trouble in a line: what's wrong, since when, and when the next try is.
/// "Offline since 9:40 PM" (only when the Mac's network is gone), "Can't reach Gmail since
/// 9:40 PM" (the network is up, the server refuses or doesn't answer: the engine's
/// "serverUnreachable"), "Not syncing since Tue · trying again at 9:52 PM", "Needs to be signed
/// in again". `server`: what to call the account's server ("Gmail", "the server").
pub fn trouble(t: &Trouble, clock: &LocalClock, server: &str) -> String {
    let since = clock.list_date(t.since_ms);
    let next = t.next_attempt_ms.filter(|n| *n > clock.now_ms).map(|n| clock.time(n));
    let unreachable = t.reason == Some("serverUnreachable");
    // A password that worked until now, turned down: tried again before anyone is asked for it.
    let unsure = t.reason == Some("signInUnsure");
    let template = match (t.kind, next.is_some()) {
        _ if unsure && next.is_some() => "The server didn't accept the sign-in · trying again at {time}",
        _ if unsure => "The server didn't accept the sign-in · trying again",
        _ if unreachable && next.is_some() => "Can't reach {server} since {since} · trying again at {time}",
        _ if unreachable => "Can't reach {server} since {since}",
        (TroubleKind::Offline, false) => "Offline since {since}",
        (TroubleKind::Offline, true) => "Offline since {since} · trying again at {time}",
        (TroubleKind::SignIn, _) => t.reason.and_then(sign_in_state).unwrap_or("Needs to be signed in again"),
        (TroubleKind::Certificate, _) => "The server's certificate isn't trusted",
        (TroubleKind::ServerRefusing, false) => "The server has refused Aplos Mail since {since}",
        (TroubleKind::ServerRefusing, true) => "The server has refused Aplos Mail since {since} · trying again at {time}",
        (TroubleKind::RateLimited, false) => "The server asked Aplos Mail to slow down",
        (TroubleKind::RateLimited, true) => "The server asked Aplos Mail to slow down · trying again at {time}",
        (TroubleKind::Unavailable, false) => "The server has been unavailable since {since}",
        (TroubleKind::Unavailable, true) => "The server has been unavailable since {since} · trying again at {time}",
        (TroubleKind::Storage, _) => concat!("Mail couldn't be saved on ", mac!()),
        (TroubleKind::Other, false) => "Not syncing since {since}",
        (TroubleKind::Other, true) => "Not syncing since {since} · trying again at {time}",
    };
    fill(template, &[("since", &since), ("time", next.as_deref().unwrap_or("")), ("server", server)])
}

/// What the person has to put right somewhere else than by signing in again, in the two or three
/// words there is room for beside an account's name.
pub fn acts_short(t: &Trouble) -> Option<&'static str> {
    Some(match (t.kind, t.reason) {
        (TroubleKind::Certificate, _) => "Server not trusted",
        (TroubleKind::Storage, _) => "Disk full",
        (TroubleKind::SignIn, Some("accountLocked")) => "Locked",
        (TroubleKind::SignIn, Some("imapOff")) => "IMAP is off",
        (TroubleKind::SignIn, Some("webSignInRequired")) => "Sign in on the web",
        (TroubleKind::SignIn, Some("passwordsBlocked")) => "Passwords blocked",
        _ => return None,
    })
}

/// A sign-in turned down, where the account must be named and there is little room (the notice in
/// a narrow window, beside "Sign in again").
pub fn cant_sign_in(account: &str) -> String {
    fill("Can't sign in to {account}.", &[("account", account)])
}

/// Above a list with mail in it whose account has stopped updating (`account`: named where there
/// are several); `since`: when it last did.
pub fn not_updating_since(account: Option<&str>, since: &str) -> String {
    match account {
        Some(account) => fill("{account} hasn't updated since {since}.", &[("account", account), ("since", since)]),
        None => fill("Not updating since {since}.", &[("since", since)]),
    }
}
/// The same for more than one of them: beside it, Open Settings.
pub fn accounts_not_updating(n: usize) -> String {
    fill("{n} accounts aren't updating.", &[("n", &n.to_string())])
}
/// After it, what is wrong.
pub fn cant_reach(server: &str) -> String {
    fill("Can't reach {server}.", &[("server", server)])
}
/// The whole computer offline, over a list with mail in it: how old the mail is.
pub fn offline_since(ms: i64, clock: &LocalClock) -> String {
    let (date, time) = (clock.list_date(ms), clock.time(ms));
    if date == time {
        fill("You're offline. Mail here was last updated at {time}.", &[("time", &time)])
    } else {
        fill("You're offline. Mail here was last updated on {date}.", &[("date", &date)])
    }
}
pub const INBOX_CLOSED: &str = "The server won't open the inbox.";

/// Offline (the Mac has no network), where a line says why mail isn't here: the band's line
/// below the sidebar's width (appearance 106), a conversation's bodies not downloaded yet, once
/// for the conversation (110). The state's short form is "Offline"; with a time, `trouble`.
pub const OFFLINE_LINE: &str = "You're offline. Mail comes in when you're back online.";

/// A conversation whose bodies haven't come down, once for the conversation (110): offline, or
/// the account's server not answering (then the server by name), else not downloaded yet.
pub fn not_downloaded(offline: bool, unreachable: bool, server: &str) -> String {
    if offline {
        OFFLINE_LINE.to_owned()
    } else if unreachable {
        fill("Can't reach {server} right now. These messages download when it answers.", &[("server", server)])
    } else {
        "These messages haven't downloaded yet.".to_owned()
    }
}

/// The newer-version alert's detail (appearance 119): the version that last opened the mail,
/// without its build number or commit ("0.2.0 (901) · abcdef1" says "0.2.0").
pub fn newer_version_detail(by: Option<&str>) -> String {
    let version = by.and_then(|b| b.split_whitespace().next()).filter(|v| v.chars().next().is_some_and(|c| c.is_ascii_digit()));
    match version {
        Some(v) => fill("It was last opened by Aplos Mail {version}. Update Aplos Mail to open it. Nothing in this mail was changed.", &[("version", v)]),
        None => "A later version of Aplos Mail opened this mail. Update Aplos Mail to open it. Nothing in this mail was changed.".to_owned(),
    }
}

/// What an account's server is called in a sentence: "Gmail", "Fastmail", or "the server" where
/// its provider isn't known by name.
pub fn server_of(a: &inbox_api::Account) -> &'static str {
    if a.info.kind == "google" {
        return "Gmail";
    }
    a.info.address.as_deref().and_then(inbox_api::providers::of_address).map_or("the server", |p| p.name)
}

/// Whether the person must act (sign in, trust the certificate, free space): the red tone.
pub fn trouble_acts(t: &Trouble) -> bool {
    matches!(t.kind, TroubleKind::SignIn | TroubleKind::Certificate | TroubleKind::Storage)
}

/// Older mail still coming down (an account's first download): its time left and how much is
/// here, in the engine's numbers (`mail::dir::eta_secs`, `downloaded`). The sidebar's foot
/// says it with the time alone, Settings' account row with both. Never beside "Up to date"
/// (5W4): the newest mail is in, but the mailbox isn't.
pub fn older_mail(account: &inbox_api::Account, eta_secs: Option<u64>, downloaded: Option<&str>) -> String {
    let left = eta_secs.map(crate::mail::dir::eta_short);
    if account.info.kind != "google" && let Some(left) = &left {
        return match downloaded {
            Some(n) => fill("Older mail · {left} in this step · {n}", &[("left", left), ("n", n)]),
            None => fill("Older mail · {left} in this step", &[("left", left)]),
        };
    }
    match (left, downloaded) {
        (Some(left), Some(n)) => fill("Older mail · {left} left · {n}", &[("left", &left), ("n", n)]),
        (Some(left), None) => fill("Older mail · {left} left", &[("left", &left)]),
        (None, Some(n)) => fill("Older mail · {n}", &[("n", n)]),
        (None, None) => "Downloading older mail".to_owned(),
    }
}

/// A message past its hold that hasn't gone, from the engine's `Outgoing.waiting`: why, and
/// when it's tried again. It goes by itself when it can ("Waiting to send · the server isn't
/// answering · trying again at 2:14 PM", with Try now and Edit). "Couldn't send" only when the
/// person must fix something, and then what (`waiting_acts`, the red tone).
pub fn waiting(reason: &str, next_try_ms: Option<i64>, clock: &LocalClock) -> String {
    // When the engine tries again: within a minute and a half as a countdown ("in 20 s", the
    // engine retries a waiting send every 30 s), later as a clock time ("at 9:52 PM").
    let at = next_try_ms.filter(|n| *n > clock.now_ms).map(|n| retry_when(n, clock));
    let template = match (reason, at.is_some()) {
        ("checking", _) => "Checking whether it went",
        ("offline", _) => "Waiting to send · offline",
        ("signIn", _) => "Couldn't send · sign in to this account again",
        ("storage", _) => concat!("Couldn't send · there's no space left on ", mac!(), " to keep it"),
        ("certificate", _) => "Couldn't send · the server's certificate isn't trusted",
        ("serverRefusing", false) => "Waiting to send · the server refused it",
        ("serverRefusing", true) => "Waiting to send · the server refused it · trying again {time}",
        ("rateLimited", false) => "Waiting to send · the server asked Aplos Mail to slow down",
        ("rateLimited", true) => "Waiting to send · the server asked Aplos Mail to slow down · trying again {time}",
        ("unavailable", false) => "Waiting to send · the server isn't answering",
        ("unavailable", true) => "Waiting to send · the server isn't answering · trying again {time}",
        // Nothing sends it by itself (automatic sending is off); Try now beside it does.
        ("manual", _) => "Waiting to send · it won't go by itself",
        (_, false) => "Waiting to send",
        (_, true) => "Waiting to send · trying again {time}",
    };
    fill(template, &[("time", at.as_deref().unwrap_or(""))])
}

/// The same for an account whose sign-in is turned down for something else than the password: what,
/// for signing in again wouldn't help.
pub fn waiting_with(t: Option<&Trouble>, reason: &str, next_try_ms: Option<i64>, clock: &LocalClock) -> String {
    if reason == "signIn" && password_is_fine(t) && let Some(what) = t.and_then(|t| t.reason).and_then(sign_in_state) {
        let what = if what.starts_with("IMAP") { what.to_owned() } else { what[..1].to_lowercase() + &what[1..] };
        return format!("Couldn't send · {what}");
    }
    waiting(reason, next_try_ms, clock)
}

/// "in 20 s" within 90 s of `clock`'s now, else "at 9:52 PM": when a waiting message or
/// account is tried again.
pub fn retry_when(next_ms: i64, clock: &LocalClock) -> String {
    let secs = (next_ms - clock.now_ms + 999) / 1000;
    if secs <= 90 {
        fill("in {n} s", &[("n", &secs.max(1).to_string())])
    } else {
        fill("at {time}", &[("time", &clock.time(next_ms))])
    }
}

/// Whether a waiting message needs the person (`waiting` says what): the red tone.
pub fn waiting_acts(reason: &str) -> bool {
    matches!(reason, "signIn" | "storage" | "certificate")
}

// A send refused for its files (the engine's reasons, `compose::why`), after "Couldn't send.".
// The engine keeps its own copy of each file from the moment it's attached, so the person's
// original isn't what's wrong.

/// `attachmentsNotReady`: a copy is still being taken or fetched.
pub const FILE_NOT_READY: &str = "A file is still being attached. Send again when it's listed.";
/// `attachmentDamaged`: Inbox's copy no longer matches what was attached.
pub const FILE_COPY_DAMAGED: &str = concat!("Aplos Mail's copy of one of its files was damaged on ", mac!(), ". Remove that file and attach it again.");
/// `attachmentMissing`: Inbox's copy is gone or cut short.
pub const FILE_COPY_MISSING: &str = concat!("Aplos Mail's copy of one of its files is missing from ", mac!(), ". Remove that file and attach it again.");

/// A profile a newer version of the app has opened (the Mac's window at launch, and the in-app
/// line where no window is shown first): said one way.
pub const NEWER_VERSION: &str = "This mail was last opened by a newer version of Aplos Mail.";
pub const NEWER_VERSION_DETAIL: &str = "Update Aplos Mail to open it. Nothing in this mail was changed.";

/// A run on a test profile (INBOX_PROFILE, RUNE_DIRS_ROOT) given mail Inbox made for real use:
/// the engine opens only test mail there (its test-profile mark), so it refused it.
pub const REAL_AS_TEST: &str = "This is mail from a real Aplos Mail, so it can't be opened as a test profile.";
pub const REAL_AS_TEST_DETAIL: &str = "Open Aplos Mail with a test profile instead.";

/// Where a draft's words are kept, said quietly by the composer and when it closes: on this Mac
/// until the account's server has them, then just saved (6W9). Offline it stays on this Mac.
/// `through`: the Mac the app reads through, when it isn't this one: the draft is saved there.
pub fn draft_saved(on_server: bool, through: Option<&str>) -> String {
    // In a browser it's kept once the service has it.
    #[cfg(target_arch = "wasm32")]
    if !crate::web::link_open() {
        return "Not saved yet".to_owned();
    }
    match through {
        _ if on_server || cfg!(target_arch = "wasm32") => "Saved".to_owned(),
        Some(mac) => fill("Saved on {mac}", &[("mac", mac)]),
        None => if cfg!(target_os = "macos") { "Saved on this Mac" } else { "Saved on this computer" }.to_owned(),
    }
}

/// The same said in a notice, of a draft just put away: it names the draft.
pub fn draft_put_away(on_server: bool, through: Option<&str>) -> String {
    match draft_saved(on_server, through).strip_prefix("Saved") {
        Some(rest) => format!("Draft saved{rest}"),
        None => draft_saved(on_server, through),
    }
}

/// Forward as attachment on a row whose messages aren't here yet.
pub const OPEN_TO_ATTACH: &str = "Open the email first, then forward it as an attachment.";

/// Reply or Forward in a conversation of nothing but the person's own draft.
pub fn only_a_draft(forward: bool) -> &'static str {
    if forward { "This is your own draft. There's no mail here to forward yet." } else { "This is your own draft. There's no mail here to reply to yet." }
}

/// Reply or Forward where nothing shows which email is meant: only the person's own are there, in
/// folders that don't say they went out.
pub fn pick_what_to_answer(forward: bool) -> &'static str {
    if forward { "Press Forward on the email you mean." } else { "Press Reply on the email you mean." }
}

/// A draft's mark in the Drafts list: one only on this Mac says so beside its date.
pub fn draft_row_mark(only_here: bool, date: &str) -> String {
    if !only_here || cfg!(target_arch = "wasm32") {
        return date.to_owned();
    }
    let template = if cfg!(target_os = "macos") { "On this Mac · {date}" } else { "On this computer · {date}" };
    fill(template, &[("date", date)])
}

/// Why the mail couldn't be opened at launch, by what is true (native/launch.rs decides; the
/// Mac's window says these, and the in-app view may too).
pub const CANNOT_OPEN: &str = "Aplos Mail can't open your mail.";
#[cfg(target_os = "macos")]
pub const DISK_FULL_TITLE: &str = "Your Mac's disk is full.";
#[cfg(not(target_os = "macos"))]
pub const DISK_FULL_TITLE: &str = "Your disk is full.";
pub const NOT_WRITABLE_TITLE: &str = "Aplos Mail can't save to its folder.";
pub const CHECKING_MAIL: &str = "Checking your mail…";
pub const UPDATING_MAIL: &str = "Updating your mail…";
pub const CHECKING_MAIL_DETAIL: &str = concat!("Aplos Mail found a problem with the mail on ", mac!(), " and is checking it. Your mail is safe with your accounts.");
pub const START_AGAIN: &str = "Start Again";

/// A Google account whose owner left the change permission unticked (the engine's
/// ConnectedReadOnly, write_rights.upgrade): said once in Settings beside "Allow changes…", and
/// by every action that needs the permission instead of a failure.
/// A draft's place on the account, when something happened to it elsewhere (round 8's sync).
pub const DRAFT_CHANGED_ELSEWHERE: &str = "This draft was changed elsewhere.";
pub const DRAFT_DELETED_ELSEWHERE: &str = "This draft was deleted elsewhere. It's still here.";
pub const DRAFT_SENT_ELSEWHERE: &str = "This was already sent from another device or app, so it can't be sent again here.";
/// The account has no room for the draft (IMAP OVERQUOTA).
pub const DRAFT_NO_ROOM: &str = concat!("Your mailbox is full, so this draft is saved only on ", mac!(), ".");
/// A message went, and the account took no copy of it for Sent.
pub const SENT_NO_ROOM: &str = "Sent, but your mailbox is full, so there's no copy in Sent.";
pub const SENT_NO_COPY: &str = "Sent, but the server didn't save a copy in Sent.";
/// The outgoing server says a mailbox is full, and not whose.
pub const SEND_FULL: &str = "The message wasn't sent: a mailbox is full, the recipient's or yours.";
pub const DRAFT_TOO_LARGE: &str = concat!("With its files this draft is over 4 MB, so it's kept on ", mac!(), " only, not on the account.");
/// An address of the person's that From can't use (round 16), short in From's list and in full
/// where a draft has it.
pub fn unusable_short(why: &str) -> &'static str {
    match why {
        "notVerified" => "Not verified in Gmail",
        _ => "No longer on this account",
    }
}
pub fn unusable_line(address: &str, why: &str) -> String {
    let t = match why {
        "notVerified" => "{address} isn't verified in Gmail, so it can't send yet. Choose another From.",
        "notConfirmed" => "{address} isn't one of this account's addresses here. Add it in Settings, or choose another From.",
        _ => "{address} is no longer an address of this account. Choose another From.",
    };
    fill(t, &[("address", address)])
}

/// Send later (round 15). The notice once it's scheduled, and the line where it waits: the truth
/// about a sleeping Mac, said once, where it's seen.
pub fn scheduled_notice(when: &str) -> String {
    fill("Scheduled for {when}", &[("when", when)])
}
pub fn scheduled_line(when: &str) -> String {
    fill(concat!("Goes when ", mac!(), " is next awake after {when}"), &[("when", when)])
}
pub const UNSCHEDULED: &str = "It won't be sent. It's in Drafts.";
/// The Scheduled place (the frame's round 16): its name, a scheduled reply's mark on its
/// conversation's row, and when each goes ("Today at 5:00 PM", "Tomorrow at 8:00 AM", else the
/// `full_date` form).
pub const SCHEDULED: &str = "Scheduled";
pub const SCHEDULED_MARK_HELP: &str = "A reply is scheduled. Open Scheduled to change it.";
pub fn goes_at(clock: &inbox_core::time::LocalClock, at_ms: i64) -> String {
    // Past (a send still waiting after its time): its date, never "Today".
    if at_ms < clock.at(0, 0, 0) {
        clock.full_date(at_ms)
    } else if at_ms < clock.at(1, 0, 0) {
        fill("Today at {time}", &[("time", &clock.time(at_ms))])
    } else if at_ms < clock.at(2, 0, 0) {
        fill("Tomorrow at {time}", &[("time", &clock.time(at_ms))])
    } else {
        clock.full_date(at_ms)
    }
}

/// The server refused the From address (SMTP 553 5.7.1, Gmail's sender refused): another From
/// is the way on. Round 18: with only one address to send from, there is no other From to choose.
pub const SENDER_REFUSED: &str = "This account can't send from that address. Choose another From.";
/// The same, before it is sent: an IMAP account's address that isn't confirmed there.
pub const FROM_NOT_CONFIRMED: &str = "This From address isn't one of the account's addresses here. Add it in Settings, or choose another From.";
/// The server's copy in Sent is from another address than the one chosen.
pub fn from_rewritten(address: &str) -> String {
    fill("Your mail server put another address on your message from {address}. Check it in Sent.", &[("address", address)])
}
/// By From, when an address its server did that to is chosen again.
pub const FROM_REWRITTEN_BEFORE: &str = "Your mail server put another address on the last message from this one.";
pub const FROM_REFUSED_BEFORE: &str = "Your mail server refused the last message from this address.";
/// The same in From's list, beside the address.
pub const FROM_REFUSED_SHORT: &str = "refused last time";
pub const SENDER_REFUSED_ONE: &str = "The server doesn't let this account send from its address. Ask whoever runs the server why.";

/// Round 18. The engine couldn't make a draft (a reply's original gone, the account without its
/// address): nothing the person wrote is wrong.
/// A forward whose original couldn't be read by the service, while it's written: it never goes without it.
pub const FORWARD_NOT_READ: &str = "The email you're forwarding can't be read right now. It's tried again as you write and when you send.";
/// A forward sent before its original could be fetched.
pub const FORWARD_WAITS: &str = "Send it again in a moment: its original can't be read yet.";
/// Send, on a reply whose email isn't read out yet, so that nobody can see whom it would leave out.
pub const PEOPLE_COMING: &str = "The people on this email aren't loaded yet. Send it again in a moment.";
/// Send was pressed, and the app was closed before the message was handed over.
pub const NOT_SENT_BEFORE_CLOSING: &str = "Aplos Mail was closed before this could be sent. It's in Drafts.";
/// After a restart: a reply written here and elsewhere too, so that it stands beside the other.
pub const REPLY_ON_ITS_OWN: &str = "This was written elsewhere too, so there are two drafts. This one will go as a new message.";
/// The same where the other is no draft any more.
pub const ANSWERS_NOTHING_NOW: &str = "This will go as a new message, outside its conversation.";
/// The same as the first where it's still the reply it was.
pub const WRITTEN_TWICE: &str = "This was written elsewhere too, so there are two drafts.";
/// After a restart: a message left here unsaved had been sent, from `here` or from another device. `kept`:
/// what is written here isn't in it, as far as is known.
pub fn went_before(subject: Option<&str>, here: bool, kept: bool) -> String {
    let what = subject.map_or_else(|| "A message you had here".to_owned(), |s| format!("“{s}”"));
    // (Two lines hold it with a subject of some length.)
    format!("{what} was sent{}.{}", if here { "" } else { " from another device or app" }, if kept { " What you had here is in Drafts." } else { "" })
}
/// A message put away that isn't kept anywhere yet.
pub const DRAFT_NOT_SAVED_YET: &str = "Not saved yet";
/// A file of the forwarded message that couldn't be had.
pub fn file_not_fetched(name: &str) -> String {
    fill("“{name}” couldn't be fetched from the original message. Remove it to send the rest.", &[("name", name)])
}
/// Send now that the service couldn't do in time.
pub const STILL_SCHEDULED: &str = "Couldn't send it now. It's still scheduled.";
/// Send again pressed while the account is busy checking for mail.
pub const SEND_AGAIN_BUSY: &str = "This account is checking for mail. Try sending again in a moment.";
pub const NOT_BEGUN: &str = "This message couldn't be started. Try again.";
/// A draft on the account that can't be taken up here (its text isn't here, or the account can't be
/// written to). Nothing of it is taken into another message instead.
pub const NOT_CONTINUED: &str = "This draft can't be opened here just now. It's still in Drafts.";
/// The same of one that was sent already: it's back in Drafts.
pub const NOT_BEGUN_KEPT: &str = "Couldn't send it. It's in Drafts.";
/// The same of one being written: it stays open.
pub const NOT_KEPT_YET: &str = "This isn't saved in Drafts yet. Keep it open; it's tried again as you write and when you send.";

/// Round 18. An invitation's answer in its hold: the notice says what it is, with Undo.
pub fn answer_held(p: &crate::mail::invite::Partstat) -> &'static str {
    use crate::mail::invite::Partstat as P;
    match p {
        P::Declined => "Declined",
        P::Tentative => "Answered maybe",
        _ => "Accepted",
    }
}

/// The server refused an invitation's answer (its message's subject: "Accepted: Choir on Sunday"):
/// nothing is in Drafts, and the invitation asks again.
pub fn answer_refused(subject: &str, why: &str) -> String {
    match subject.split_once(": ").map_or(subject, |(_, event)| event).trim() {
        "" => fill("Your answer to an invitation wasn't sent. {why}", &[("why", why)]),
        event => fill("Your answer to “{event}” wasn't sent. {why}", &[("event", event), ("why", why)]),
    }
}

/// An answer the last run asked for that never went: the app was closed before it could be said.
pub fn answer_lost(event: &str) -> String {
    match event.trim() {
        "" => "Your answer to an invitation wasn't sent. Open the invitation to answer it again.".to_owned(),
        event => fill("Your answer to “{event}” wasn't sent. Open the invitation to answer it again.", &[("event", event)]),
    }
}
pub const ANSWER_SENDING: &str = "Sending your answer…";

/// A draft whose words, or some of them, went out from elsewhere: which of them isn't said, for nobody knows
/// what was changed since. In the draft, and as Send asks (with Send anyway and Edit beside it).
pub const MAY_HAVE_GONE: &str = "This may already have been sent.";
/// The same at the end of its row in Drafts.
pub const DRAFT_ROW_WENT: &str = "May have been sent";
/// Round 17. A sent message looks like this one but nothing proves it is, or there is no Sent folder
/// any more to look in (the engine's MaybeSentElsewhere): the person decides, with Send anyway and
/// Edit beside it.
pub const MAYBE_SENT: &str = "This may already have been sent. Look in Sent, or ask the recipient, before you send it again.";

/// It can't go yet, and goes by itself when it can: where it is meanwhile (Sent leads with it).
pub const NOT_SENT_YET: &str = "Not sent yet. It's waiting in Sent, under On its way.";
/// Handed over, and nothing says it arrived: it leads Drafts, with Check again. (Not Sent: there it
/// would be only if it went.)
pub const SENDING_UNSURE: &str = "Aplos Mail couldn't confirm this was sent. It's in Drafts, where you can check again.";

/// Another device is sending this draft right now (still in its undo hold or waiting to go).
pub const DRAFT_SENDING_ELSEWHERE: &str = "Being sent from another device.";
/// Another device planned this draft with Send later.
pub fn draft_scheduled_elsewhere(when: &str) -> String {
    fill("Planned for {when} from another device.", &[("when", when)])
}
/// Another device already sent this draft while it stayed open here.
pub const DRAFT_ALREADY_SENT_ELSEWHERE: &str = "Already sent from another device.";
/// The account's copy was sent elsewhere: the composer closes on it (round 15).
pub const SENT_ELSEWHERE: &str = "This was already sent from another device or app.";
/// … and what was written here after that is kept as a new draft.
pub const SENT_ELSEWHERE_KEPT: &str = "This was already sent from another device or app. What you wrote here after that is in Drafts.";
pub const DRAFT_KEPT_OTHER: &str = "Kept this one. The other version is in Drafts.";
pub const DRAFT_OTHER_MISSING: &str = "The other version isn't here yet. Try again in a moment.";
/// Two drafts left in Drafts after a failed account removal (the other device's taken-back copy
/// and the newer words typed here): Drafts row labels and composer lines so each says which it is.
pub const DRAFT_ROW_TWIN_HERE: &str = "Written here · 2 versions";
pub const DRAFT_ROW_TWIN_OTHER: &str = "Other device · 2 versions";
pub const DRAFT_TWIN_HERE: &str = "This has the newer words you typed here. The other device's version is also in Drafts.";
pub const DRAFT_TWIN_OTHER: &str = "This is the version taken back from another device. Your newer words are in another draft.";

/// C with no account that can send: Send is never offered while sending is off.
pub const NO_ACCOUNT_SENDS: &str = crate::compose::CANT_SEND;
/// Why one of an account's addresses can't be used in From (Settings' addresses; the engine's
/// round-12 identity facts add the others: gone from the account, a failed check).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityWhy {
    NotVerified,
    Gone,
}
pub fn identity_unusable(why: IdentityWhy) -> &'static str {
    match why {
        IdentityWhy::NotVerified => "Can't send from it yet: Gmail hasn't verified this address.",
        IdentityWhy::Gone => "Can't send from it: Gmail no longer lists it for this account.",
    }
}

/// The engine's last identities check of an address failed (IdentityFact.passed false): what
/// went wrong in plain words, from its "why" (a diagnostic line, never shown as it is).
/// "to jordan@postbox.example": which of the person's addresses a conversation came to (rows).
pub fn arrived_to(address: &str) -> String {
    fill("to {address}", &[("address", address)])
}

pub fn identity_check_failed(why: Option<&str>) -> &'static str {
    let w = why.unwrap_or("").to_ascii_lowercase();
    if w == "rewritten" {
        FROM_REWRITTEN_BEFORE
    } else if w == "refused" {
        FROM_REFUSED_BEFORE
    } else if w.contains("from's name") {
        "Not usable: the last test message from it arrived with another name."
    } else if w.contains("from") {
        "Not usable: the last test message from it went from another address."
    } else if w.contains("arrive") || w.contains("no message") || w.contains("not in") {
        "Not usable: the last test message from it didn't arrive."
    } else {
        "Not usable: the last test of sending from it didn't pass."
    }
}
/// Account.client_adoption held as keychainWouldAsk (the Mac agent's sentence): the account's
/// saved sign-in needs macOS to ask once; Try again lets it (AdoptClientNow).
pub const ADOPT_WOULD_ASK: &str = "Aplos Mail couldn't use its saved sign-in without asking you.";
pub const ADOPT_STILL: &str = "Aplos Mail still couldn't use its saved sign-in. Try again and choose Allow when your Mac asks.";
/// A client's name refused (7W5, 7R3): the engine keeps names unique, nonblank, up to 100.
pub const CLIENT_NAME_EMPTY: &str = "A client needs a name.";
pub const CLIENT_NAME_LONG: &str = "A client's name can be up to 100 characters.";
pub const CLIENT_NAME_TAKEN: &str = "Another client already has this name.";
pub const CLIENT_NAME_REFUSED: &str = "Aplos Mail couldn't use that name. Try another.";
/// Adding an account, the client's name (made from the address) refused: Continue again makes
/// another.
pub const CLIENT_SAVE_REFUSED: &str = "Aplos Mail couldn't keep this client. Try again.";
/// An account that can't send from Inbox yet (IMAP: its outgoing server isn't set up).
pub const NO_SMTP: &str = "This account has no outgoing mail server.";

pub const READ_ONLY: &str = "Aplos Mail can read this account's mail but not change it.";
/// The empty inbox of an account whose server won't open it: beside it, Try again.
pub fn inbox_refused(account: &str) -> String {
    fill("The server won't open the inbox of {account}. Try again, or ask your mail provider about it.", &[("account", account)])
}
/// An empty folder that isn't updating.
pub const FOLDER_REFUSED: &str = "This folder isn't updating, so new mail may be missing here.";
/// Over the inbox while no AI sorts it, until it's read.
pub const SORTED_HERE: &str = concat!("Your mail is sorted on ", mac!(), " by simple rules, without AI. None of it is sent anywhere for that.");
/// The way from there to Settings › AI.
pub const ADD_AI: &str = "Add AI";
/// The same where there is one already, for drafts and Ask.
pub const AI_SETTINGS: &str = "AI settings";
/// On the row of each mail that came into Needs you then (`sorted_again`).
pub const MOVED_HERE: &str = "Moved here";
/// The rules that sort mail changed, and mail moved in or out of Needs you (`SortedAgain`): where it
/// went, so none of it seems to have vanished.
pub fn sorted_again(s: &inbox_api::SortedAgain) -> Option<String> {
    let n = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
    let left = plural_grouped(n(s.left), "{n} email left Needs you", "{n} emails left Needs you");
    let to = match s.to_updates {
        0 => " for other places",
        all if all == s.left => " for Updates",
        most if most * 2 > s.left => ", most of them for Updates",
        _ => ", some of them for Updates",
    };
    let moved = match (s.left, s.came) {
        (0, 0) => return None,
        (0, came) => plural_grouped(n(came), "{n} email came into Needs you.", "{n} emails came into Needs you."),
        (_, 0) => format!("{left}{to}."),
        (_, came) => format!("{left}{to}, and {}.", plural_grouped(n(came), "{n} came in", "{n} came in")),
    };
    let more = if s.done { "" } else { " More may move at the next start." };
    Some(format!("Mail is sorted more carefully now. {moved} Nothing was deleted.{more}"))
}

/// One with mail in it, at its row in the sidebar.
pub const NOT_UPDATING: &str = "This folder isn't updating.";
/// What stands at that row, in place of its count.
pub const NOT_UPDATING_SHORT: &str = "Not updating";
/// The same in the account's line in Settings.
pub fn folders_refused(names: &[&str]) -> String {
    match names {
        [name] => fill("“{name}” isn't updating", &[("name", name)]),
        many => fill("{n} folders aren't updating", &[("n", &many.len().to_string())]),
    }
}
/// Letting Inbox change an IMAP or Microsoft account's mail on its server (ConfigureImapWrites).
pub const WRITES_WHAT: &str = "What you archive, delete, star, mark read and move here changes on this account's server too.";
pub const WRITES_ON: &str = "Aplos Mail can change this account's mail now.";
/// Allowed, but the server can't move mail between folders (no IMAP MOVE).
pub const WRITES_NO_MOVE: &str = "Aplos Mail can star and mark this account's mail read now. This server can't move mail between folders, so archiving, deleting and moving stay with your other mail app.";
pub const NO_MOVE_SERVER: &str = "This server can't move mail between folders, so Aplos Mail can't archive, delete or move this account's mail.";
/// Changes allowed, but the server names no Archive folder: archiving waits for the person's choice.
pub const NO_FOLDER_TO_CHOOSE: &str = "This server has no folder of yours to use. Make one in your other mail app, then choose it here.";
pub const CHOOSE_FOLDER: &str = "Choose a folder…";
pub const NO_TRASH_FOLDER: &str = "Aplos Mail doesn't know which folder is this account's Trash yet.";
pub const NO_ARCHIVE_FOLDER: &str = "Aplos Mail doesn't know which folder is this account's Archive yet.";
/// Google refused the account's refresh because its access ended (revoked, expired, a password
/// change): the engine's grantEnded.
pub const GRANT_ENDED: &str = "Google ended Aplos Mail's access to this account, so it needs to be signed in again.";
/// Settings, an IMAP account's other addresses.
pub const OWN_ADDRESS_ADD: &str = "Add an address";
pub const OWN_ADDRESS_WHOLE: &str = "Type a whole address, like you@example.com.";
pub const OWN_ADDRESS_HERE: &str = "This account has that address already.";
pub const OWN_ADDRESS_ELSEWHERE: &str = "That address is an account of its own in Aplos Mail.";
pub const OWN_ADDRESS_REWRITTEN: &str = "This account's server sends all its mail from the sign-in address.";
pub const OWN_ADDRESS_NOTE: &str = "Only add addresses that your mail provider lets you send from.";
pub const OWN_ADDRESS_REMOVE: &str = "Remove address";
pub const OWN_ADDRESSES_ASK: &str = "Are these yours too?";
pub const OWN_ADDRESS_YES: &str = "Add";
pub const OWN_ADDRESS_NOT_SAVED: &str = "Your addresses weren't changed.";
pub const OWN_ADDRESS_NO: &str = "Not mine";
pub const OWN_ADDRESSES_WHY: &str = "Aplos Mail found these in your mail. Add yours, and replies go out from the address a message came to.";
pub const OWN_ADDRESSES_SKIP: &str = "Skip";
/// Later, in a note over the list that stays until it's answered.
pub fn own_addresses_later(n: usize, account: &str) -> String {
    fill(form(n, "{n} more address in {account} may be yours.", "{n} more addresses in {account} may be yours."), &[("n", &n.to_string()), ("account", account)])
}
pub const OWN_ADDRESSES_LOOK: &str = "Show";
pub const OWN_ADDRESSES_PUT_OFF: &str = "Don't ask again";
/// Why an address is suggested: what of the account's mail it is in.
pub fn own_address_seen(sent: usize, received: usize) -> String {
    match (sent, received) {
        (0, r) => plural(r, "{n} message came to it. Sending may not be allowed.", "{n} messages came to it. Sending may not be allowed."),
        (s, 0) => plural(s, "You sent {n} message from it", "You sent {n} messages from it"),
        (s, r) => fill("You sent {s} from it, {r} came to it", &[("s", &s.to_string()), ("r", &r.to_string())]),
    }
}
/// The same when only the newest mail was looked at: no count, for it would be too low.
pub fn own_address_seen_lately(sent: bool) -> &'static str {
    if sent { "You've sent mail from it" } else { "Mail came to it. Sending may not be allowed." }
}
/// One typed in the step after adding an account.
pub const OWN_ADDRESS_TYPED: &str = "You typed it";
/// iCloud alone: Apple's page with the aliases (its Mail settings).
pub const OWN_ADDRESSES_ICLOUD: &str = "See your aliases on icloud.com";
/// An iCloud account just added whose mail names no other address, once.
pub const OWN_ADDRESSES_ICLOUD_NONE: &str = "More iCloud addresses? Add them in Settings \u{203a} Accounts.";
pub fn own_addresses_add(n: usize) -> String {
    plural(n, "Add {n} address", "Add {n} addresses")
}
/// Settings' addresses: the one new mail starts from (SetDefaultFrom).
pub const MAKE_DEFAULT: &str = "Use for new mail";
/// The server names no Archive or Trash folder: the person chooses one, once.
pub fn writes_which(need: &str) -> &'static str {
    if need == "trash" { "Which folder is this account's Trash? What you delete goes there." } else { "Which folder is this account's Archive? What you archive goes there." }
}
pub const ALLOW_CHANGES: &str = "Allow changes…";

/// Under DISK_FULL_TITLE: what's free (when it can be read), and what to do.
pub fn disk_full_detail(free: Option<&str>) -> String {
    let left = free.map(|f| fill(" (there's {free} free)", &[("free", f)])).unwrap_or_default();
    #[cfg(target_os = "windows")]
    let detail = "Aplos Mail needs some free space to open your mail{left}. Nothing was changed.\n\nEmpty the Recycle Bin or remove files you don't need, then open Aplos Mail again.";
    #[cfg(not(target_os = "windows"))]
    let detail = "Aplos Mail needs some free space to open your mail{left}. Nothing was changed.\n\nEmpty the Trash or remove files you don't need, then open Aplos Mail again.";
    fill(detail, &[("left", &left)])
}

/// Under NOT_WRITABLE_TITLE: which folder or file, and how to give Inbox back its access.
pub fn not_writable_detail(at: &str) -> String {
    #[cfg(target_os = "macos")]
    let detail = "macOS isn't letting Aplos Mail write to {at}. Nothing was changed.\n\nIn the Finder, select it, choose File › Get Info, and under Sharing & Permissions give yourself Read & Write. Then open Aplos Mail again.";
    #[cfg(target_os = "windows")]
    let detail = "Windows isn't letting Aplos Mail write to {at}. Nothing was changed.\n\nCheck the folder's permissions in File Explorer, then open Aplos Mail again.";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let detail = "The system isn't letting Aplos Mail write to {at}. Nothing was changed.\n\nCheck that your user owns and can write to it, then open Aplos Mail again.";
    fill(detail, &[("at", at)])
}

/// Under CANNOT_OPEN for a store damaged beyond repair: what happened and what is kept. The Mac's
/// window goes on with `START_AGAIN_DETAIL` (its Start Again button); the in-app view stops here.
pub fn damaged_detail(file: &str) -> String {
    #[cfg(target_os = "macos")]
    let detail = "The mail on this Mac is damaged and couldn't be repaired. Nothing has been deleted: the damaged file is at {file}.\n\nYour mail is still with your accounts.";
    #[cfg(not(target_os = "macos"))]
    let detail = "The mail on this computer is damaged and couldn't be repaired. Nothing has been deleted: the damaged file is at {file}.\n\nYour mail is still with your accounts.";
    fill(detail, &[("file", file)])
}
#[cfg(target_os = "macos")]
pub const START_AGAIN_DETAIL: &str = "Start Again sets the damaged copy aside and opens Aplos Mail empty: add your accounts and their mail downloads again. Drafts and messages waiting to send that were only on this Mac stay in the copy set aside.";
#[cfg(not(target_os = "macos"))]
pub const START_AGAIN_DETAIL: &str = "Start Again sets the damaged copy aside and opens Aplos Mail empty: add your accounts and their mail downloads again. Drafts and messages waiting to send that were only on this computer stay in the copy set aside.";

// The system's own words for what Inbox asks it to do: its badge, its file browser and the
// keychain that keeps its sign-ins.

/// Settings' name for the unread count on the app's icon.
#[cfg(target_os = "macos")]
pub const BADGE_LABEL: &str = "Dock badge";
#[cfg(target_os = "windows")]
pub const BADGE_LABEL: &str = "Taskbar badge";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const BADGE_LABEL: &str = "Unread badge";

/// The launch window's button that shows the folder in the system's file browser.
#[cfg(target_os = "macos")]
pub const SHOW_IN_FILES: &str = "Show in Finder";
#[cfg(target_os = "windows")]
pub const SHOW_IN_FILES: &str = "Show in Explorer";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const SHOW_IN_FILES: &str = "Show in Files";

/// A fault view's words when the keychain can't be reached, and what to do about it.
#[cfg(target_os = "macos")]
pub const CREDENTIALS_UNAVAILABLE_TITLE: &str = "Aplos Mail couldn't reach the keychain.";
#[cfg(target_arch = "wasm32")]
pub const CREDENTIALS_UNAVAILABLE_TITLE: &str = "Aplos Mail couldn't reach your Mac's keychain.";
#[cfg(all(not(target_arch = "wasm32"), target_os = "windows"))]
pub const CREDENTIALS_UNAVAILABLE_TITLE: &str = "Aplos Mail couldn't reach Windows Credential Manager.";
#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "macos", target_os = "windows"))))]
pub const CREDENTIALS_UNAVAILABLE_TITLE: &str = "Aplos Mail couldn't reach a system keyring.";
#[cfg(any(target_os = "macos", target_arch = "wasm32"))]
pub const CREDENTIALS_UNAVAILABLE_DETAIL: &str = "Unlock it, or allow Aplos Mail to use it, then open Aplos Mail again.";
#[cfg(all(not(target_arch = "wasm32"), target_os = "windows"))]
pub const CREDENTIALS_UNAVAILABLE_DETAIL: &str = "Sign in to your Windows account or check Credential Manager, then open Aplos Mail again.";
#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "macos", target_os = "windows"))))]
pub const CREDENTIALS_UNAVAILABLE_DETAIL: &str = "No Secret Service keyring is running (such as GNOME Keyring or KWallet). Start and unlock one, then open Aplos Mail again.";

// The composer's keys: the keycaps its buttons show, the same keys in a sentence, and the words a
// screen reader says instead.
pub fn send_key_hint() -> &'static str {
    if crate::keys::mac() { "⌘↵" } else { "Ctrl+Enter" }
}
pub fn send_key_text() -> &'static str {
    if crate::keys::mac() { "⌘↩" } else { "Ctrl+Enter" }
}
pub fn send_later_key_hint() -> &'static str {
    if crate::keys::mac() { "⌥⌘↵" } else { "Ctrl+Alt+Enter" }
}
pub fn cc_key_hint() -> &'static str {
    if crate::keys::mac() { "⌥⌘C" } else { "Ctrl+Alt+C" }
}
pub fn bcc_key_hint() -> &'static str {
    if crate::keys::mac() { "⌥⌘B" } else { "Ctrl+Alt+B" }
}
pub fn attach_key_hint() -> &'static str {
    if crate::keys::mac() { "⇧⌘A" } else { "Ctrl+Shift+A" }
}
pub fn send_key_spoken() -> &'static str {
    if crate::keys::mac() { "Command Return" } else { "Control Enter" }
}
pub fn attach_key_spoken() -> &'static str {
    if crate::keys::mac() { "Shift Command A" } else { "Control Shift A" }
}

// Commands, named in more than one menu.

pub const OPEN: &str = "Open";
pub const REPLY: &str = "Reply";
pub const REPLY_ALL: &str = "Reply all";
pub const FORWARD: &str = "Forward";
pub const SEND: &str = "Send";
pub const SEND_DONE: &str = "Send and mark done";
/// The action: the conversation is done with and leaves the inbox.
pub const ARCHIVE: &str = "Mark done";
/// On a button.
pub const DONE: &str = "Done";
pub const MARKED_DONE: &str = "Marked done";

/// The mail a sender's Done or Delete left, by name: "\u{201c}Your tickets for 29 December\u{201d}
/// stays". More than two: the first of them, and how many more.
pub fn stays(left: &[String]) -> String {
    match left {
        [] => String::new(),
        [_] => format!("{} stays", left_named(left)),
        _ => format!("{} stay", left_named(left)),
    }
}
fn left_named(left: &[String]) -> String {
    // They share the three lines a notice has (parts/notice.rs measures the longest).
    let most = match left.len() {
        1 => 44,
        2 => 20,
        _ => 32,
    };
    let name = |s: &String| {
        let s = subject(s);
        let short: String = s.chars().take(most).collect();
        if short.len() < s.len() { format!("\u{201c}{}\u{2026}\u{201d}", short.trim_end()) } else { format!("\u{201c}{s}\u{201d}") }
    };
    match left {
        [] => String::new(),
        [one] => name(one),
        [one, two] => format!("{} and {}", name(one), name(two)),
        [first, more @ ..] => format!("{} and {} more", name(first), crate::mail::dir::grouped(more.len())),
    }
}

/// After what was done to all of a sender's mail: what it left. Nothing where it left none. That they
/// were kept is said before their names, so a notice cut short never reads as if they went too.
pub fn and_stays(left: &[String]) -> String {
    if left.is_empty() { String::new() } else { format!(". Kept: {}.", left_named(left)) }
}

/// Where `and_stays` starts in a notice, if it's there: what is counted stands before it.
pub fn stays_at(text: &str) -> Option<usize> {
    [MARKED_DONE, "Deleted"].iter().any(|w| text.starts_with(w)).then(|| text.find(". Kept: \u{201c}")).flatten()
}

/// Asked to mark done or delete a sender's mail where all of it stays. The row opens on them, so
/// several are only counted: their names stand right there.
pub fn all_stays(left: &[String], delete: bool) -> String {
    let (nothing, how) = match (left.len(), delete) {
        (1, false) => ("Nothing marked done", "You can mark it done on its own row."),
        (_, false) => ("Nothing marked done", "You can mark each one done on its own row."),
        (1, true) => ("Nothing deleted", "You can delete it on its own row."),
        (_, true) => ("Nothing deleted", "You can delete each one on its own row."),
    };
    match left {
        [_] => format!("{nothing}: {}. {how}", stays(left)),
        _ => format!("{nothing}: these {} stay. {how}", crate::mail::dir::grouped(left.len())),
    }
}
/// What setting a reminder says: "Reminder set for 8:00 AM tomorrow" (Superhuman's "Reminder set").
pub fn reminder_set(when: &str) -> String {
    fill("Reminder set for {when}", &[("when", when)])
}
pub const TOMORROW: &str = "Tomorrow";
/// When a conversation waiting in Reminders comes back: "Comes back 8:00 AM Saturday".
pub fn comes_back(when: &str) -> String {
    fill("Comes back {when}", &[("when", when)])
}
/// "1 needs you", "29 need you".
pub fn need_you(n: usize) -> String {
    plural_grouped(n, "{n} needs you", "{n} need you")
}
/// The inbox's first split, or the whole inbox, emptied.
pub const NOTHING_NEEDS_YOU: &str = "Nothing needs you";
pub const INBOX_ZERO: &str = "Inbox zero";
/// The emptied inbox while its accounts are asked again after a long pause.
pub const CHECKING_NEW_MAIL: &str = "Checking for new mail…";
/// An empty list over an account that synced before and doesn't now.
pub fn nothing_since(name: &str, date: &str) -> String {
    format!("Nothing here as of {date}. {name} hasn't synced since then.")
}
pub fn isnt_syncing(name: &str) -> String {
    format!("{name} isn't syncing, so new mail may be missing here.")
}
pub const UNARCHIVE: &str = "Move back to inbox";
pub const REMIND: &str = "Remind me";
/// H or B, when the other one is the person's key for a reminder.
pub fn remind_by(key: &str) -> String {
    fill("Press {key} to set a reminder.", &[("key", key)])
}
/// The same with no key set for it.
pub const REMIND_BY_MENU: &str = "Remind me is in the command menu.";
/// Later in the sidebar, pressed while nothing is in it.
pub const LATER_IS_EMPTY: &str = "Nothing in Later. To put an email there, choose Remind me.";
pub const REMINDERS: &str = "Reminders";
pub const NO_REMINDERS_FOLDER: &str = "Reminders need a folder named “Snoozed by Inbox” on this account's server.";
pub const SPAM: &str = "Mark as spam";
pub const MARKED_SPAM: &str = "Marked as spam";
pub const NOT_SPAM: &str = "Not spam";
#[cfg(target_os = "macos")]
pub const IN_SPAM: &str = "It's in Spam. ⇧E moves it to Inbox.";
#[cfg(not(target_os = "macos"))]
pub const IN_SPAM: &str = "It's in Spam. Shift+E moves it to Inbox.";
/// A recipient that can't be sent to. The sentence reads left to right whatever the name's
/// letters (the mark before it says so).
pub fn not_an_address(name: &str) -> String {
    fill("\u{200e}“{name}” isn't a complete address.", &[("name", name)])
}
/// More people than one message can go to.
pub fn too_many_people(n: usize, most: usize) -> String {
    fill("A message can go to {most} people at most, and this one has {n}. Send it in parts.", &[("most", &most.to_string()), ("n", &n.to_string())])
}
pub const SUBJECT_TOO_LONG: &str = "The subject is too long to send. Move some of it into the message.";
/// A subject as it's shown: without the characters that would turn its letters round (each
/// replaced by one as long, so a search's marks still fall where they did), and said to be
/// missing where there's nothing to read.
pub fn subject(s: &str) -> String {
    let t = s.trim();
    let invisible = |c: char| c.is_whitespace() || matches!(c, '\u{00ad}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    if t.is_empty() || t.eq_ignore_ascii_case(NO_SUBJECT) || t.chars().all(invisible) {
        return NO_SUBJECT.to_owned();
    }
    s.chars().map(|c| if matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { '\u{200b}' } else { c }).collect()
}
pub const NO_SUBJECT: &str = "(No subject)";
/// What's typed after Label as or Move to names none.
pub fn no_such_mailbox(folders: bool, name: &str) -> String {
    fill(if folders { "No folder matches “{name}”." } else { "No label matches “{name}”." }, &[("name", name)])
}
/// A time typed for a reminder or send later that can't be read, or that has passed.
pub fn not_a_time(typed: &str) -> String {
    fill("“{typed}” isn't a time ahead that Aplos Mail can read.", &[("typed", typed)])
}
pub const SENDING_DONE: &str = "Sending, marked done";
/// Several messages refused at about the same time, in one notice.
pub fn not_sent(count: usize) -> String {
    fill("{n} messages weren't sent. They're in Drafts, each with the reason.", &[("n", &count.to_string())])
}
/// A message's notice as it goes (W5): in its hold, when it goes ("Sends in 8 s", with Undo);
/// past it, being handed to the server; then the server has it.
pub fn sends_in(secs: u64) -> String {
    fill("Sends in {n} s", &[("n", &secs.to_string())])
}
/// Whether a notice or a date slot is counting a hold down (`sends_in`).
pub fn is_sends_in(said: &str) -> bool {
    said.starts_with("Sends in ")
}
pub const SENDING: &str = "Sending…";
pub const SENT: &str = "Sent";
/// How many a message goes to, before their names: "54 people".
pub fn people(n: usize) -> String {
    plural_grouped(n, "{n} person", "{n} people")
}
/// A reply's To when it goes to all of them: "Everyone (3)".
pub fn everyone(n: usize) -> String {
    fill("Everyone ({n})", &[("n", &crate::mail::dir::grouped(n))])
}
pub const EVERYONE: &str = "Everyone";
/// Beside the sender's line in a reply's choice.
pub const WROTE_THIS: &str = "Wrote this email";
/// Beside it where the sender asked for answers somewhere else.
pub fn answers_go_to(who: &str) -> String {
    fill("Answers go to {who}", &[("who", who)])
}
/// Beside the people one's own email went to.
pub const YOU_WROTE_TO: &str = "The people you wrote to";
/// "Hannah, Devon and Priya", more than four with how many others.
pub fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] if names.len() <= 4 => format!("{} and {last}", rest.join(", ")),
        _ => format!("{} and {} others", names[..3].join(", "), crate::mail::dir::grouped(names.len() - 3)),
    }
}
/// Under "Reply to Ana": who else is on the mail and isn't among them. One or two by name, more as a
/// number: a list of names cut short would hide how many.
pub fn left_out(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("{one} won't get this."),
        [one, two] => format!("{one} and {two} won't get this."),
        more => format!("{} others won't get this.", crate::mail::dir::grouped(more.len())),
    }
}
/// What typed words changed, once the keys rest ("Typing? These keys marked 2 emails done and took the
/// star off 1 email. …"): each kind of change once, with how many.
pub fn typed_words(changes: &[Option<inbox_api::MailAction>]) -> String {
    use inbox_api::MailAction as A;
    let n = |of: fn(&A) -> bool| changes.iter().flatten().filter(|a| of(a)).count();
    let kinds: [(usize, &str, &str); 9] = [
        (n(|a| matches!(a, A::Archive)), "marked 1 email done", "marked {n} emails done"),
        (n(|a| matches!(a, A::Trash)), "deleted 1 email", "deleted {n} emails"),
        (n(|a| matches!(a, A::Spam(true))), "marked 1 email as spam", "marked {n} emails as spam"),
        (n(|a| matches!(a, A::Move { .. } | A::Label { .. } | A::Spam(false))), "moved 1 email", "moved {n} emails"),
        (n(|a| matches!(a, A::Star(true))), "starred 1 email", "starred {n} emails"),
        (n(|a| matches!(a, A::Star(false))), "took the star off 1 email", "took the star off {n} emails"),
        (n(|a| matches!(a, A::Read(true))), "marked 1 email read", "marked {n} emails read"),
        (n(|a| matches!(a, A::Read(false))), "marked 1 email unread", "marked {n} emails unread"),
        (changes.iter().filter(|c| c.is_none()).count(), "changed 1 thing more", "changed {n} things more"),
    ];
    let mut said: Vec<String> = kinds.iter().filter(|(n, ..)| *n > 0).map(|(n, one, many)| plural_grouped(*n, one, many)).collect();
    if let ([only], true) = (said.as_mut_slice(), changes.iter().all(Option::is_none)) {
        *only = plural_grouped(changes.len(), "changed 1 thing", "changed {n} things");
    }
    let did = match said.as_slice() {
        [] => return String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    format!("Typing? These keys {did}. Press / to search or C to write.")
}
/// All of it taken back.
pub fn took_back(n: usize) -> String {
    plural_grouped(n, "Took back 1 change", "Took back {n} changes")
}
/// Exporting Receipts & Records.
pub const CSV_SAVED: &str = "Receipts exported";
pub const CSV_NOT_SAVED: &str = "Couldn't save the file: it may be open in another app";
pub const CSV_COPIED: &str = "The save window couldn't open, so the receipts are on the clipboard as CSV.";
/// Under Apple Intelligence in Settings › AI: free, but small.
pub const APPLE_READS_LITTLE: &str = "It reads about one email at a time, so a long conversation may not fit.";
/// Under "Let the AI sort new mail", while Apple Intelligence may not (`APPLE_SORTS`).
pub const APPLE_SORTS_NOT: &str = if inbox_api::APPLE_ANSWERS {
    "Apple Intelligence doesn't sort mail yet. It answers your questions and writes drafts."
} else {
    "Apple Intelligence doesn't sort mail yet. It writes drafts."
};
/// Sorting by AI stopped for a while: several batches in a row got no answer in time.
pub const AI_GAVE_UP: &str = "The AI took too long to answer, so mail is sorted without it for now. Try again in Settings › Sorting and AI.";
pub const ACCOUNT_OFF: &str = "AI is off for this account. You can turn it on in Settings › Sorting and AI.";
/// Why the AI wrote nothing, and what the person can do about it, from the engine's reason
/// (`AiDraft::problem`). `offline`: this computer is, so it isn't the AI that can't be reached.
pub fn draft_problem(reason: &str, offline: bool) -> &'static str {
    match reason {
        "notConfigured" => "To draft with AI, set it up in Settings › Sorting and AI.",
        "openCodeAway" => "OpenCode isn't running. Start it in Settings › Sorting and AI.",
        "auth" => "The AI key was refused. Check it in Settings › Sorting and AI.",
        "offline" if offline => "You're offline. Try again when you're connected.",
        "offline" => "Couldn't reach the AI. Try again, or check its address in Settings › Sorting and AI.",
        "rateLimited" => "The AI is busy. Try again in a minute.",
        "budget" => "Today's AI limit is used up. You can raise it in Settings › Sorting and AI.",
        "notReady" => "Apple Intelligence isn't ready on this Mac. Settings › Sorting and AI says why.",
        "tooLong" => "This is more than Apple Intelligence can read at once, so there's no draft.",
        "refused" => "Apple Intelligence wouldn't write this one.",
        "repeated" => "This AI couldn't write a draft here. Try again, or choose another AI in Settings › Sorting and AI.",
        "noReply" => "This sender doesn't take replies, so there's no draft.",
        "safetyBlocked" => "No draft: this message looks unsafe.",
        "accountOff" => ACCOUNT_OFF,
        "emptyContext" => "There's nothing here to draft from yet.",
        _ => "The AI didn't answer. Try again.",
    }
}
/// Undo on a message in its hold, until its draft is back (S5).
pub const UNDOING: &str = "Undoing…";
pub const UNDONE: &str = "Undone";
/// Undo of a move to another tab or place: where it is again.
pub fn back_in(place: &str) -> String {
    fill("Back in {place}", &[("place", place)])
}
/// A sender's mail goes to a place from now on, and `moved` more of it with the one it began with, of
/// `offered`: what happened, also when that's none of them. `rest`: there may be others of theirs,
/// which weren't.
pub fn rule_made(sender: &str, place: &str, moved: usize, offered: usize, rest: bool) -> String {
    let said = fill("{sender}'s mail goes to {place} from now on.", &[("sender", sender), ("place", place)]);
    let moved = match moved {
        0 if offered > 0 => " None of their other mail moved.".to_owned(),
        0 => return said,
        1 => " 1 more conversation moved.".to_owned(),
        n => fill(" {n} more conversations moved.", &[("n", &crate::mail::dir::grouped(n))]),
    };
    said + &moved + if rest { " Any others stay where they are." } else { "" }
}
/// Why a filing or its Undo didn't happen, after what is still so. The engine's "can't do that here"
/// adds nothing (a service older than the app says it of what it doesn't know).
fn because(said: String, why: inbox_api::Fault) -> String {
    match why {
        inbox_api::Fault::Invalid => said,
        why => format!("{said} {}", crate::mail::dir::sentence(why)),
    }
}
/// A move to `place` that didn't happen, or (`rule`) only its sender's rule didn't.
pub fn not_filed(place: &str, rule: bool, why: inbox_api::Fault) -> String {
    because(fill(if rule { "Couldn't keep this sender's mail in {place}. The email itself was moved." } else { "Couldn't move it to {place}. It's still where it was." }, &[("place", place)]), why)
}
/// An Undo of a move to `place` that didn't happen.
pub fn not_taken_back(place: &str, all: usize, why: inbox_api::Fault) -> String {
    because(fill(if all > 1 { "Couldn't undo. They're still in {place}." } else { "Couldn't undo. It's still in {place}." }, &[("place", place)]), why)
}
/// Undo of a move, when `left` of the `all` it moved have been moved again since.
pub fn moved_since(left: usize, all: usize) -> String {
    match (left, all) {
        (_, 1) => "It has moved again since, so it stays where it is now.".to_owned(),
        (l, a) if l >= a => "They have moved again since, so they stay where they are now.".to_owned(),
        (1, a) => fill("1 of {all} has moved again since, so it stays where it is now.", &[("all", &crate::mail::dir::grouped(a))]),
        (l, a) => fill("{left} of {all} have moved again since, so they stay where they are now.", &[("left", &crate::mail::dir::grouped(l)), ("all", &crate::mail::dir::grouped(a))]),
    }
}
/// Takes a conversation out of Needs you: the pick was wrong.
pub const NOT_NEEDED: &str = "Doesn't need me";
/// A suggested recipient with the name of someone the person writes to at another address,
/// never written to itself: the impostor guard's `Name` sign, where it's offered (W7).
pub const NOT_USUAL_ADDRESS: &str = "not the address you write to";
/// A file the mail names that its server doesn't give by itself.
pub fn file_not_here(name: &str) -> String {
    fill("{name} can't be opened from here.", &[("name", name)])
}
/// A file whose copy couldn't be made to open it.
pub fn file_not_opened(name: &str) -> String {
    fill(concat!("Couldn't open {name}. Check that ", mac!(), " has free space, then try again."), &[("name", name)])
}
/// Under an opened mail's subject, where no reason says more.
pub const IN_NEEDS_YOU: &str = "In Needs you";
/// The row's key, where nobody has just moved to a row by key (a click or the pointer isn't that).
pub fn move_first(key: &str) -> String {
    fill("Move to an email with the arrow keys first, then press {key}.", &[("key", key)])
}
/// The row's key on a row that has no button.
pub const NO_BUTTON_HERE: &str = "This email has no button to press.";
pub const TARGET_GONE: &str = "That conversation isn't here anymore.";
/// Everything in a mailbox was to be changed, and mail came that can't be told from it.
pub const LIST_MOVED: &str = "Nothing was changed: more mail came in meanwhile. Look at the list, then try again.";
/// Everything was picked, and mail came that can't be told from it.
pub const PICK_AGAIN: &str = "More mail came in, so nothing is selected now. Select all again if you still want to.";
/// Several at once, and none of them changed: they were so already, or had gone.
pub const NOTHING_CHANGED: &str = "Nothing changed: they had already been changed elsewhere.";
/// A change to a search result that changed nothing: it was so already, or the mail is elsewhere.
pub const CHANGED_SINCE: &str = "Nothing was changed. The search results may be out of date. Refresh them and try again.";
/// After a delete of a search result that is filed in more than the folder it was deleted from.
pub fn still_in(folders: &str) -> String {
    fill("Deleted here · still in {folders}", &[("folders", folders)])
}
/// Select all, of a search with a word it can't leave out.
pub fn not_left_out(word: &str) -> String {
    fill("{word} isn't left out of these results. Select the ones you mean.", &[("word", &format!("\u{201c}{word}\u{201d}"))])
}
/// Several moved to a tab or a place; with everything picked, only what the list has read so far.
pub fn moved_several(dest: &str, n: usize, all: usize) -> String {
    let count = crate::mail::dir::grouped;
    if n < all { format!("Moved to {dest}: {} of {}. The rest are still here.", count(n), count(all)) } else { format!("Moved to {dest}: {}", count(n)) }
}
/// `still_in`, of several.
pub fn some_still_in(n: usize) -> String {
    plural(n, " · {n} is still in another folder", " · {n} are still in other folders")
}
pub const REMIND_INBOX: &str = "Reminders are for mail in an inbox.";
#[cfg(target_os = "macos")]
pub const IN_TRASH: &str = "It's in Trash. ⇧E moves it to Inbox.";
#[cfg(not(target_os = "macos"))]
pub const IN_TRASH: &str = "It's in Trash. Shift+E moves it to Inbox.";
#[cfg(target_os = "macos")]
pub const IN_DONE: &str = "It's done already. ⇧E moves it to Inbox.";
#[cfg(not(target_os = "macos"))]
pub const IN_DONE: &str = "It's done already. Shift+E moves it to Inbox.";
pub const NO_SPAM: &str = "This account has no Spam folder.";
/// What the demo's made-up mail can't do.
pub const DEMO_SPAM: &str = "This is made-up mail, and it has no Spam folder.";
pub const DEMO_ANSWER: &str = "This is made-up mail, so there's nobody to send your answer to.";
/// Accept pressed in the list on a mail with more than one event to answer.
pub const SEVERAL_EVENTS: &str = "This email has more than one event, so no answer was sent. Answer the one shown in it.";
pub const DEMO_REMINDER: &str = "This is made-up mail, so nothing can be put off until later.";
pub const NO_LABELS: &str = "There are no labels here.";
pub const FOLDERS: &str = "Folders";
pub const NEXT_TAB: &str = "Next tab";
pub const PREVIOUS_TAB: &str = "Previous tab";
pub const PIN: &str = "Pin to tabs";
pub const UNPIN: &str = "Remove from tabs";
pub const SHOW_ASIDE: &str = "Show conversation details";
pub const HIDE_ASIDE: &str = "Hide conversation details";
/// The command menu's way to the morning brief's Hide button.
pub const HIDE_BRIEF: &str = "Hide the morning brief until tomorrow";
pub const DELETE: &str = "Delete";
pub const STAR: &str = "Star";
pub const UNSTAR: &str = "Unstar";
pub const MARK_READ: &str = "Mark as read";
pub const MARK_UNREAD: &str = "Mark as unread";
/// A submenu of labels (the command menu asks: "Label…").
pub const LABEL: &str = "Label";
pub const NEW_LABEL: &str = "New label";
/// The menu bar's: the label in view or under the sidebar's cursor (the sidebar's own menu says
/// "Rename…" and "Delete…" on the label itself).
pub const RENAME_LABEL: &str = "Rename label";
pub const DELETE_LABEL: &str = "Delete label";
/// A submenu of folders (the command menu asks: "Move to…").
pub const MOVE_TO: &str = "Move to";

/// The person's own mailboxes, one word per kind of account (the glossary: "label on Gmail,
/// folder elsewhere"): Gmail's are labels, an IMAP or Microsoft account's are folders.
pub fn mailboxes(folders: bool) -> &'static str {
    if folders { "folders" } else { "labels" }
}

/// The sidebar's heading over them: "Folders", "Labels in Work".
pub fn mailboxes_group(folders: bool, account: Option<&str>) -> String {
    let word = if folders { "Folders" } else { "Labels" };
    account.map_or_else(|| word.to_owned(), |a| fill("{word} in {account}", &[("word", word), ("account", a)]))
}

/// The sidebar's fold: "More folders (12)", "Fewer labels".
pub fn more_mailboxes(folders: bool, hidden: usize, all: bool) -> String {
    let word = mailboxes(folders);
    if all { fill("Fewer {word}", &[("word", word)]) } else { fill("More {word} ({n})", &[("word", word), ("n", &hidden.to_string())]) }
}

/// A nested folder's or label's chevron: "Show folders in Projects".
pub fn nested_in(folders: bool, open: bool, name: &str) -> String {
    fill(if open { "Hide {word} in {name}" } else { "Show {word} in {name}" }, &[("word", mailboxes(folders)), ("name", name)])
}

/// "Move to …" for a conversation of a folder account that can't move it: why none is offered.
pub fn cant_move(demo: bool, read_only: bool, account: &str) -> String {
    if demo {
        "The demo mail can't be moved to another folder.".to_owned()
    } else if read_only {
        READ_ONLY.to_owned()
    } else {
        fill("{account} has no folders to move to.", &[("account", account)])
    }
}

/// A move's notice when the folder or label it went to isn't in the directory anymore.
pub fn moved_elsewhere(folders: bool) -> &'static str {
    if folders { "another folder" } else { "another label" }
}
pub const NEXT_CONVERSATION: &str = "Next conversation";
pub const PREVIOUS_CONVERSATION: &str = "Previous conversation";
pub const FIRST_CONVERSATION: &str = "First conversation";
pub const LAST_CONVERSATION: &str = "Last conversation";
pub const NEXT_MESSAGE: &str = "Next message";
pub const PREVIOUS_MESSAGE: &str = "Previous message";
pub const FIRST_NEW: &str = "First new message";
pub const NEWEST: &str = "Newest message";
pub const FOLD: &str = "Show or hide message";
pub const SHOW_ALL_MESSAGES: &str = "Show all messages";
pub const FOLD_ALL_MESSAGES: &str = "Fold all messages";
pub const OPEN_ATTACHMENTS: &str = "Open attachments";
pub const QUOTED: &str = "Show or hide quoted text";
pub const MESSAGE_DETAILS: &str = "Message details";
pub const COPY_SENDER: &str = "Copy sender's address";
pub const SHOW_PLAIN: &str = "Show plain text";
pub const SHOW_FORMATTED: &str = "Show formatted message";
pub const OPEN_IN_BROWSER: &str = "Open in browser";
pub const UNSUBSCRIBE: &str = "Unsubscribe from this list";
pub const DISCARD_DRAFT: &str = "Discard draft";
pub const CHECK_MAIL: &str = "Check for new mail";
pub const MARK_ALL_READ: &str = "Mark all as read";
pub const RENAME: &str = "Rename";
pub const PRINT: &str = "Print";

/// Words a Mac title leaves in lower case inside a title: articles, short conjunctions and
/// prepositions of four letters or fewer (Apple's Human Interface Guidelines).
const SMALL: [&str; 19] = ["a", "an", "and", "as", "at", "but", "by", "for", "from", "in", "into", "nor", "of", "on", "or", "per", "the", "to", "with"];

/// A command's words as a Mac menu titles them: "Mark as unread" is "Mark as Unread", "Unsubscribe
/// from this list" is "Unsubscribe from This List". `more` adds the ellipsis of an item that asks
/// for something before it acts.
pub fn title(label: &str, more: bool) -> String {
    let mut out = String::new();
    for (i, word) in label.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut chars = word.chars();
        match chars.next() {
            Some(c) if i == 0 || !SMALL.contains(&word.trim_end_matches('…')) => {
                out.extend(c.to_uppercase());
                out.push_str(chars.as_str());
            }
            _ => out.push_str(word),
        }
    }
    if more && !out.ends_with('…') {
        out.push('…');
    }
    out
}

/// The words with the ellipsis of a command that asks first ("Label…").
pub fn asking(label: &str) -> String {
    format!("{label}…")
}

/// A label change the engine couldn't take (nothing sent).
pub const LABEL_FAILED: &str = "Couldn't change the label. Try again in a moment.";

/// What a label change did, for its notice (with Undo).
pub fn label_done(act: &crate::mail::LabelAct) -> String {
    use crate::mail::LabelAct as L;
    match act {
        L::Create { name, .. } => fill("Created label “{name}”", &[("name", name)]),
        L::Rename { from, name, .. } => fill("Renamed “{from}” to “{name}”", &[("from", from), ("name", name)]),
        L::Delete { name, .. } => fill("Deleted label “{name}”", &[("name", name)]),
        L::Undo { said, .. } => said.clone(),
        L::Impact { .. } => String::new(),
    }
}

/// What a label change's Undo says once the engine has taken it back.
pub fn label_undone(act: &crate::mail::LabelAct) -> String {
    use crate::mail::LabelAct as L;
    match act {
        L::Create { name, .. } => fill("Removed label “{name}”", &[("name", name)]),
        L::Rename { from, name, .. } => fill("Renamed “{name}” back to “{from}”", &[("from", from), ("name", name)]),
        L::Delete { name, .. } => fill("Label “{name}” is back", &[("name", name)]),
        _ => String::new(),
    }
}

/// Why a label change didn't happen, in a sentence.
pub fn label_failed(act: &crate::mail::LabelAct, f: &inbox_api::Fault) -> String {
    use crate::mail::LabelAct as L;
    use inbox_api::Fault;
    let reason = match f {
        Fault::Provider(p) => p.reason,
        _ => "",
    };
    match (act, f) {
        (_, _) if reason == "labelsGmailOnly" => "Labels can be made and changed only on Gmail accounts.".to_owned(),
        (_, Fault::ReadOnly) => READ_ONLY.to_owned(),
        (_, _) if reason == "modifyScopeRequired" => READ_ONLY.to_owned(),
        (_, Fault::Stale) => "That label is gone already.".to_owned(),
        (L::Create { name, .. } | L::Rename { name, .. }, Fault::Provider(p)) if p.status == Some(409) || reason.contains("xists") || reason.contains("onflict") => fill("There's a label called “{name}” already.", &[("name", name)]),
        (L::Create { name, .. } | L::Rename { name, .. }, Fault::Invalid) => fill("“{name}” can't be a label's name.", &[("name", name)]),
        (_, Fault::Offline) => "You're offline, so the label wasn't changed.".to_owned(),
        _ => LABEL_FAILED.to_owned(),
    }
}

/// The question before a label goes: what it does to its conversations (the engine's
/// LabelImpact), or only that none are deleted until it has said.
pub fn delete_label_question(name: &str, impact: Option<(usize, usize, usize)>) -> (String, String) {
    let title = fill("Delete “{name}”?", &[("name", name)]);
    // Whole sentences, each with its count's form chosen by plural_grouped.
    let body = match impact {
        None => "Conversations with this label lose it; none are deleted.".to_owned(),
        Some((0, _, _)) => "No conversations have this label.".to_owned(),
        Some((n, _, 0)) => plural_grouped(n, "{n} conversation loses this label; none are deleted.", "{n} conversations lose this label; none are deleted."),
        Some((1, _, _)) => "1 conversation loses this label; none are deleted. It will then be only in All mail.".to_owned(),
        Some((n, _, only)) => fill("{all} conversations lose this label; none are deleted. {only} of them will then be only in All mail.", &[("all", &crate::mail::dir::grouped(n)), ("only", &crate::mail::dir::grouped(only))]),
    };
    (title, body)
}

/// Asked to mark done or delete a conversation as new mail came in it, not on screen yet.
pub const CAME_MEANWHILE: &str = "New mail has just come in this one, so it stays";
/// The same of one that isn't on the screen any more: which.
pub fn came_in(subject: &str) -> String {
    fill("New mail has just come in \u{201c}{subject}\u{201d}, so it stays", &[("subject", &self::subject(subject))])
}
/// The same of several, when it came in every one of them.
pub const CAME_IN_ALL: &str = "New mail has just come in these, so they stay";

/// What was said of `all` conversations ("Marked done: 3"), when mail came to some meanwhile: "Marked done:
/// 2 of 3 · 1 has new mail, so it stays".
pub fn some_came(said: &str, all: usize, done: usize) -> String {
    let stay = |n: usize| plural_grouped(n, "{n} has new mail, so it stays", "{n} have new mail, so they stay");
    // Some of them stayed before, and that was said: now it's of them all, once.
    let had = format!(" {} of ", crate::mail::dir::grouped(all));
    if let Some((before, rest)) = said.split_once(&had) {
        let total: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == ',').collect();
        if let Some(n) = total.replace(',', "").parse::<usize>().ok().filter(|n| *n > all) {
            let rest = rest[total.len()..].replacen(&format!(" · {}", stay(n - all)), "", 1).replacen(&format!(" {}.", stay(n - all)), "", 1);
            return some_came(&format!("{before} {total}{rest}"), n, done);
        }
    }
    let (n, of) = (crate::mail::dir::grouped(all), fill("{done} of {all}", &[("done", &crate::mail::dir::grouped(done)), ("all", &crate::mail::dir::grouped(all))]));
    // (Some notices write it without its comma.)
    let counted = [format!(": {n}"), format!(": {all}"), format!(" {n}"), format!(" {all}")].into_iter().find(|c| said.contains(c.as_str())).map_or_else(|| said.to_owned(), |c| said.replacen(&c, &format!("{}{of}", c.trim_end_matches(|x: char| x.is_ascii_digit() || x == ',')), 1));
    and_some_came(&counted, all - done)
}

/// The same after words that don't say how many as others do ("Reminder set for 2:00 PM today"): only that `left`
/// of them stay.
pub fn and_some_came(said: &str, left: usize) -> String {
    let came = plural_grouped(left, "{n} has new mail, so it stays", "{n} have new mail, so they stay");
    // (After "Kept: “Tickets”." it's a sentence of its own.)
    if said.ends_with('.') { format!("{said} {came}.") } else { format!("{said} · {came}") }
}

/// The question before many of a sender's mails go to Trash at once, and what of theirs stays.
pub fn delete_sender_question(name: &str, count: usize, left: &[String]) -> (String, String) {
    let n = crate::mail::dir::grouped(count);
    let title = if left.is_empty() { format!("Move all {n} from {name} to Trash?") } else { format!("Move {n} from {name} to Trash?") };
    let after = "Undo brings them back. Later, your mail service deletes what's in Trash for good.";
    (title, if left.is_empty() { after.to_owned() } else { format!("{}. {after}", stays(left)) })
}
pub const MOVE_TO_TRASH: &str = "Move to Trash";

/// Said in the sidebar's foot while damage to the mail on this Mac waits for a restart to repair it.
// Adding an account: each step's one sentence, its button and its links.
/// The address step's first line for a new person: where their mail and sign-ins stay.
pub const FIRST_WORDS: &str = concat!("Your mail and sign-ins stay on ", mac!(), "; there's no Aplos Mail account.");
pub const CONTINUE: &str = "Continue";
pub const CHECKING: &str = "Checking…";
pub const OTHER_WAYS: &str = "Other ways to connect";
pub const USE_APP_PASSWORD: &str = "Use an app password";
pub const USE_OWN_CLIENT: &str = "Use your own Google client";
pub const USE_ANOTHER_CLIENT: &str = "Use another Google client";
pub const USE_OWN_APP: &str = "Use your own app registration";
pub const USE_ANOTHER_APP: &str = "Use another app registration";
pub const MAKE_APP_PASSWORD: &str = "Make an app password";
pub const SERVER_SETTINGS: &str = "Server settings";
/// What the sign-in page will ask for, before it opens.
pub fn provider_asks(provider: &str) -> String {
    fill("{provider} will ask to let Aplos Mail read, organize and send your mail.", &[("provider", provider)])
}
/// Google's warning before its sign-in, said before the browser opens.
pub const GOOGLE_WARNS: &str = "Google is still reviewing Aplos Mail, so its page will warn you first.";
/// The add-your-mail sheet's line once it knows whose mail an address is: what that provider's
/// way in asks of the person, in one sentence (`name`: what it's called here).
pub fn provider_help(p: &inbox_api::providers::Provider, name: &str) -> String {
    use inbox_api::providers::{Kind, Password};
    match p.kind {
        Kind::Google if inbox_api::google_sign_in_offered() => provider_asks("Google"),
        // Gmail and Google Workspace by an app password, as any provider that takes nothing else.
        Kind::Google => fill("{name} needs an app password; the next step shows where.", &[("name", name)]),
        Kind::Microsoft => provider_asks("Microsoft"),
        Kind::Bridge => p.note.map_or_else(|| fill("{name} can't be added with a password.", &[("name", name)]), str::to_owned),
        // On one line: the provider's own words follow on Continue, where they can wrap.
        // Its record's own words follow under the button where it has them: this line only says so.
        Kind::Unsupported if p.note.is_some() => fill("Aplos Mail can't add {name} addresses.", &[("name", name)]),
        Kind::Unsupported => fill(NO_IMAP, &[("name", name)]),
        Kind::Imap if p.enable_imap.is_some() && p.password == Password::AppPassword => fill("{name} needs IMAP turned on first, then an app password.", &[("name", name)]),
        Kind::Imap if p.enable_imap.is_some() => fill("{name} needs IMAP turned on in its settings first.", &[("name", name)]),
        Kind::Imap if p.password == Password::AppPassword => fill("{name} needs an app password; the next step shows where.", &[("name", name)]),
        // Only with two-step sign-in on (otherwise its usual password works).
        Kind::Imap if p.password == Password::AppPasswordIf2fa => fill("Use your {name} password (an app password if two-step is on).", &[("name", name)]),
        Kind::Imap => fill("Sign in with your {name} password.", &[("name", name)]),
    }
}
/// The password step's sentence for a provider Crypt knows: its name, and the one thing that
/// keeps the password from being turned down. With two_step, an app password only with two-step
/// sign-in on (the engine's needs_two_factor, as its own sentence said it).
pub fn app_password_from(name: &str, two_step: bool) -> String {
    if two_step {
        fill("Use your {name} password, or an app password if you use two-step sign-in.", &[("name", name)])
    } else {
        fill("An app password is a separate password {name} makes for mail apps: make one, then paste it here.", &[("name", name)])
    }
}
/// The app password's page once it's open in the browser: make one there, then paste it here.
pub fn app_password_opened(name: Option<&str>) -> String {
    match name {
        Some(name) => fill("{name}'s page is open in your browser: make an app password there, then paste it here.", &[("name", name)]),
        None => "The page is open in your browser: make an app password there, then paste it here.".to_owned(),
    }
}
/// While a domain of its own is being looked up.
pub const LOOKING_UP: &str = "Looking up {domain}…";
pub fn continue_with(provider: &str) -> String {
    fill("Continue with {provider}", &[("provider", provider)])
}
pub fn sign_in_with(provider: &str) -> String {
    fill("Sign in with {provider}", &[("provider", provider)])
}
pub const MODIFY_ASKS: &str = "Google will ask to let Aplos Mail organize and send your mail.";
pub const WAITING_FOR_BROWSER: &str = "Finish signing in in your browser.";
/// The line while the sign-in waits in the browser: what's left there, Google's warning included.
pub fn waiting_for(provider: &str, warns: bool) -> String {
    if warns {
        "Finish in your browser: on Google's warning, choose Advanced, then Go to Aplos Mail.".to_owned()
    } else {
        fill("Finish signing in to {provider} in your browser.", &[("provider", provider)])
    }
}
/// The line while the browser has sent nothing back: its page may not have loaded.
pub const BROWSER_LATE: &str = "Nothing has come back from your browser yet: if its page didn't load, check your connection.";
pub const SIGNING_IN: &str = "Signing in…";
pub const OPEN_AGAIN: &str = "Open again";
/// An app password isn't the account's own.
pub const APP_PASSWORD: &str = "Use an app password, not your usual password.";
pub const APP_PASSWORD_TWO_STEP: &str = "With two-step sign-in on, use an app password, not your usual password.";
/// Gmail and Google Workspace by an app password: why, in one sentence.
pub const APP_PASSWORD_GMAIL: &str = "Google doesn't let mail apps use your Google password, so Aplos Mail uses an app password you make for it.";
/// Under Google's link: what to name it there, and what to bring back (Google calls it a
/// 16-character code, as the first run's page does; it is shown in four
/// groups; the spaces are left out as it's used).
pub const GOOGLE_NAME_IT: &str = "Name it Aplos Mail, then paste the 16‑character code here.";
/// Google's line once its page has been opened from here (it may have been closed since).
pub const GOOGLE_OPENED: &str = "Make one at Google, then paste it here.";
/// The app password field's hint for VoiceOver: where the link to make one is.
pub const APP_PASSWORD_WHERE: &str = "No app password yet? Make one with Make an app password, just before this field.";
/// What making one needs (Google's page says the setting isn't available without it).
pub const GOOGLE_TWO_STEP: &str = "Making one needs 2-Step Verification turned on.";
/// A Google Workspace address: Google's "not available" on its page may be the admin's doing, and
/// what to ask them.
pub const WORKSPACE_ADMIN: &str = "If Google says it isn't available, your admin may have turned app passwords off: ask them to allow app passwords and IMAP.";
pub const NOT_AN_ADDRESS: &str = "That isn't a complete address.";
pub const TWO_ADDRESSES: &str = "That's more than one address. Enter one.";
pub const YOURE_OFFLINE: &str = "You're offline. Connect to the internet, then try again.";
pub const NO_SERVER_FOUND: &str = "Couldn't find the mail server for {domain}.";
/// The usual names at the domain were tried, and one answered.
pub const SERVER_GUESSED: &str = "{domain} doesn't name its mail server. This one answered: check it before you sign in.";
/// The address step's line when a typed domain is one letter from a provider's own: almost always a typo.
pub fn did_you_mean(domain: &str) -> String {
    fill("Did you mean {domain}?", &[("domain", domain)])
}
/// The address step's link that takes a provider's own domain instead.
pub fn use_domain(domain: &str) -> String {
    fill("Use {domain}", &[("domain", domain)])
}
/// The same question's other answer.
pub const ADDRESS_IS_RIGHT: &str = "My address is right";
/// The note when a domain's lookup ran out of time: discovery gives up after about two seconds.
pub const NO_SERVER_TIMEOUT: &str = "{domain} took too long to answer: try again, or fill in its server below.";
/// The password step's way on after a lookup that ran out of time: look the address up again.
pub const LOOK_AGAIN: &str = "Try again";
pub const BRIDGE: &str = "Open Proton Mail Bridge on this computer and paste the Bridge password (not your Proton account password). Default local servers (127.0.0.1:1143 / 1025 STARTTLS) are prefilled below.";
/// The note's link to Proton Mail Bridge's page.
pub const GET_BRIDGE: &str = "Get Proton Mail Bridge";
/// Proton Mail Bridge's page.
pub const BRIDGE_URL: &str = "https://proton.me/mail/bridge";
/// A provider with no IMAP at all.
pub const NO_IMAP: &str = "{name} has no IMAP, so Aplos Mail can't add it.";
/// A provider that keeps IMAP off until it's turned on: the password step's first sentence, and
/// its link to the provider's page.
pub const ENABLE_IMAP_FIRST: &str = "First, turn on IMAP in your {name} settings.";
pub const TURN_ON_IMAP: &str = "Turn on IMAP";
pub const OPTIONAL: &str = "Optional";
/// The outgoing server turned down the sign-in the mail server took.
pub const OUTGOING_REFUSED: &str = "{server} didn't accept this username and password.";
/// An email that came back since its server refused the password; its notice has Sign in again.
pub const SIGN_IN_TO_SEND: &str = "Sign in again, then send it again.";
/// The new password is right for reading, and sending is refused as before.
pub const SENDING_STILL_REFUSED: &str = "The password is saved and mail comes in with it, but the server still refuses to send. Ask your email provider why.";
pub const PASSWORD_REFUSED: &str = "That password wasn't accepted.";
/// The same where the provider takes an app password: the usual one is the likely mistake.
pub const PASSWORD_REFUSED_APP: &str = "That password wasn't accepted: it takes an app password, not your usual one.";
/// Why a mail server couldn't be used, where the engine worked it out (its worker/diagnose.rs),
/// and what to look at. None for any other reason.
pub fn server_problem(reason: &str, host: &str, known: Option<&str>) -> Option<String> {
    // A provider's own server, whose name and port are known: nothing of them to check. Several share
    // one (Yahoo and Cox): the one the form knows (its id), or the server's name.
    let runs = |p: &&inbox_api::providers::Provider| [p.imap, p.smtp].into_iter().flatten().any(|s| matches!(s.host, inbox_api::providers::Host::Fixed(h) if h.eq_ignore_ascii_case(host)));
    let mut own = inbox_api::providers::PROVIDERS.iter().filter(runs);
    let own = known.and_then(inbox_api::providers::by_id).filter(runs).or_else(|| own.next().filter(|_| own.next().is_none()));
    if let Some(p) = own.filter(|_| reason == "noAnswer") {
        return Some(fill("{name} didn't answer. Check your connection, or try again in a few minutes.", &[("name", p.name)]));
    }
    let template = match reason {
        "serverNotFound" => "Couldn't find {host}. Check the server's name, and that you're online.",
        "portClosed" => "{host} doesn't take mail on this port. Check the port and security.",
        "noAnswer" => "{host} didn't answer. Try again, or check the server's name and port.",
        "certificateExpired" => "{host}'s certificate has expired, so your password wasn't sent. Whoever runs the server has to renew it.",
        "certificateOtherName" => "{host}'s certificate is for another name, so your password wasn't sent. Your mail host can tell you the name to use here.",
        "certificateUntrusted" => "{host}'s certificate isn't trusted, so your password wasn't sent.",
        "noStarttls" => "{host} doesn't offer STARTTLS on this port, so your password wasn't sent. Try TLS and port 993.",
        "notEncrypted" => "Couldn't make a secure connection to {host}, so your password wasn't sent. Check the port and security.",
        _ => return None,
    };
    Some(fill(template, &[("host", host)]))
}
/// Asked before an account is removed: what goes with it. `writing`: the message being written too,
/// `unsent`: emails that wait to be sent, and `unsure`: subjects of emails whose send outcome is in
/// doubt (`NotFound`, `Unclear`, `Maybe`), where no other account can keep them.
pub fn removes(writing: bool, unsent: usize, unsure: &[&str]) -> String {
    let what = if writing { "its mail, drafts, the message you're writing and sign-in" } else { "its mail, drafts and sign-in" };
    let mut said = format!("Removes {what} from this Aplos Mail service. Mail at your provider stays there.");
    match unsent {
        0 => {}
        1 => said.push_str(" 1 email that hasn't been sent yet will be deleted with it."),
        n => said.push_str(&format!(" {n} emails that haven't been sent yet will be deleted with it.")),
    }
    match unsure {
        [] => {}
        [one] => said.push_str(&fill(" “{subject}” may not have been sent and will be deleted with it.", &[("subject", &subject(one))])),
        more => {
            let shown: Vec<String> = more.iter().take(3).map(|s| format!("“{}”", subject(s))).collect();
            let list = if more.len() > 3 {
                format!("{}, +{} more", shown.join(", "), more.len() - 3)
            } else {
                shown.join(", ")
            };
            said.push_str(&fill(
                " {n} emails that may not have been sent will be deleted with it ({list}).",
                &[("n", &more.len().to_string()), ("list", &list)],
            ));
        }
    }
    said
}
/// An account that was removed, what became of the emails it hadn't sent (`kept`: they are in Drafts;
/// `answer`: one was an answer to an invitation), and those nobody can say it of, by subject.
pub fn account_removed(account: &str, kept: bool, answer: bool, left: &[&str]) -> String {
    let mut said = fill("Removed {account}", &[("account", account)]);
    if kept || answer || !left.is_empty() {
        said.push('.');
    }
    if kept {
        said.push(' ');
        said.push_str(UNSENT_IN_DRAFTS);
    }
    if answer {
        said.push(' ');
        said.push_str(ANSWER_NOT_SENT);
    }
    match left {
        [] => {}
        [one] => said.push_str(&fill(" “{subject}” may already have been sent.", &[("subject", &subject(one))])),
        more => said.push_str(&fill(" {n} emails may already have been sent.", &[("n", &more.len().to_string())])),
    }
    said
}
/// Of an account that was removed.
pub const UNSENT_IN_DRAFTS: &str = "What it hadn't sent is in Drafts.";
/// Of one that couldn't be, where some of what it was sending had been taken back by then.
pub const TAKEN_BACK_IN_DRAFTS: &str = "What was taken back before it was sent is in Drafts.";
pub const ANSWER_NOT_SENT: &str = "An answer to an invitation wasn't sent.";
/// An account that is still here, before why.
pub const NOT_REMOVED: &str = "Couldn't remove the account.";
/// What a phone, a web page or another Mac's window asked for and only the app where the mail is may do.
pub const ONLY_ON_THE_MAC: &str = "That's only possible in Aplos Mail on the Mac the mail is on.";
/// Under the sign-in clients of another Mac, whose mail is in this window.
pub const CLIENTS_THERE: &str = concat!("Rename or remove these on ", that_mac!(), ".");
/// An outgoing server on another domain than the mail server, named in a window that isn't on the Mac.
pub const OUTGOING_ONLY_THERE: &str = "This outgoing server isn't on your mail server's domain. To use it, add the account in Aplos Mail on the Mac itself.";
/// The same mailbox added twice.
pub const ALREADY_HERE: &str = "This account is already in Aplos Mail.";
/// What a mail server said is wrong as it turned a password down (`ProviderFailure::needs_person`),
/// and what to do about it. None for a reason that isn't about signing in.
pub fn sign_in_problem(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "appPasswordRequired" => PASSWORD_REFUSED_APP,
        "webSignInRequired" => "Sign in on your email provider's website first, then try again here.",
        "passwordsBlocked" => "This server doesn't accept passwords from mail apps, not even app passwords.",
        "accountLocked" => "Your email provider locked sign-in for this account. Unlock it on their website, then try again.",
        "imapOff" => "IMAP is turned off for this account. Turn it on in your email settings on the web, or ask your administrator, then try again.",
        _ => return None,
    })
}
/// The kept password isn't what is wrong: "Try again", not "Sign in again".
pub fn password_is_fine(t: Option<&Trouble>) -> bool {
    t.and_then(|t| t.reason).is_some_and(|r| inbox_api::PASSWORD_IS_FINE.contains(&r))
}
/// The same as an account's state, in a few words.
pub(crate) fn sign_in_state(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "appPasswordRequired" => "Needs an app password",
        "webSignInRequired" => "Sign in on your provider's website first",
        "passwordsBlocked" => "The server doesn't accept passwords",
        "imapOff" => "IMAP is turned off for this account",
        "accountLocked" => "Locked by your email provider",
        "sendingRefused" => "Can't send: the server refuses the password",
        "outgoingRefused" => "Can't send: the outgoing server refuses its own password",
        _ => return None,
    })
}
/// Mail comes in, and only sending is refused: said on the account's page and by the email that waits.
pub fn only_sending(t: Option<&Trouble>) -> bool {
    t.is_some_and(|t| matches!(t.reason, Some("sendingRefused" | "outgoingRefused")))
}
pub const GOOGLE_REFUSED: &str = "Google isn't letting Aplos Mail sign in.";
// Google sign-in with a client of the person's own.
pub const CLIENT_NEEDED: &str = "In Google Cloud, turn on the Gmail API and create a Desktop app client, then drop its file here or paste it below.";
pub const CLIENT_FILE: &str = "Choose its file…";
pub const CLIENT_FILE_NOT: &str = "That isn't a client's file (client_secret….json).";
pub const PASTE_INSTEAD: &str = "Paste the address instead";
pub const PASTE_LINE: &str = "Paste the address your browser ended on, even if its page didn't load.";
/// The same step for a Microsoft address: the person's own app registration (its ID only).
pub const MS_APP_NEEDED: &str = "In Microsoft Entra, register an app for any directory and personal accounts with the mobile and desktop redirect http://localhost, then paste its ID.";
// The first minutes' coach (coach.rs): one lesson at a time at the list's foot.
pub const COACH_MOVE: &str = "Try the keys: J moves down your mail, K moves up.";
pub const COACH_OPEN: &str = "Return opens the conversation you're on.";
pub const COACH_BACK: &str = "Esc takes you back to the list.";
pub const COACH_DONE: &str = "E marks it done, never deleted. Z undoes it.";
pub const COACH_COMMANDS: &str = "⌘K finds any command by its name.";
pub const COACH_END: &str = "That's the basics. ? shows every key.";
pub const COACH_SKIP: &str = "Hide tips";
/// The coach's last card, once, where another app opens email links.
pub const COACH_LINKS: &str = "Email links can open in Aplos Mail.";
pub const COACH_USE_CRYPT: &str = "Use Aplos Mail";
pub const COACH_NOT_NOW: &str = "Not now";
/// The offer after it, or in its place: Settings › Your iPhone.
pub const COACH_PHONE: &str = "Read this mail on your iPhone too?";
pub const COACH_USE_PHONE: &str = "Connect your iPhone";
/// The coach's bar, for VoiceOver.
pub const COACH_LABEL: &str = "Keys to start with";
/// A personal Microsoft address on a build with no registration of its own: no sign-in yet.
pub const MS_NOT_READY: &str = "Aplos Mail can't sign in to Outlook.com, Hotmail or Live addresses yet in this beta.";
/// The address step's line for those two, before Continue (it fits the line's one row).
pub const MS_NOT_READY_SHORT: &str = "Aplos Mail can't sign in to Outlook or Hotmail yet in this beta.";
pub const MS_WORK_SHORT: &str = "Work Microsoft accounts need an app registration from IT.";
/// The address step's button for an address no step can add (no IMAP, or a personal Microsoft
/// address this build can't sign in): the field cleared for another address.
pub const USE_ANOTHER_ADDRESS: &str = "Use another address";
/// A work or school Microsoft address: its organization's registration is the way in.
pub const MS_WORK: &str = "Work and school Microsoft accounts need an app registration from your organization's IT team.";
/// What a Microsoft sign-in or account problem's sentence leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MsNext {
    /// The registration's Authentication page in Microsoft Entra.
    Entra,
    /// The administrator's consent link, copied to send them.
    CopyConsent,
}

/// The engine's Microsoft reasons (docs/engine.md "Round 12: Microsoft accounts"): one sentence
/// each and its action, where there's one (the next ways to connect are listed under it). Those
/// that are settings in Microsoft's admin pages name the setting.
pub fn ms_problem(reason: &str) -> Option<(&'static str, &'static [MsNext])> {
    use MsNext::*;
    Some(match reason {
        "msConsentNeedsAdmin" => ("Only an administrator of your organization can allow this app.", &[CopyConsent]),
        "msTenantBlocksApp" => ("Your organization blocks this app.", &[]),
        "msWrongAccountType" => ("This registration needs to support accounts in any directory and personal accounts.", &[Entra]),
        "msRedirectNotRegistered" => ("This registration needs http://localhost as a mobile and desktop redirect.", &[Entra]),
        "msNotPublicClient" => ("This registration needs “Allow public client flows” turned on.", &[Entra]),
        "msDeclined" => ("Aplos Mail wasn't allowed on Microsoft's page.", &[]),
        "msOtherAccount" => ("That was another Microsoft account. Try again and choose this account on Microsoft's page.", &[]),
        "msImapRefused" => ("Your administrator has to turn on other mail apps for this mailbox.", &[]),
        "msNoBuiltInClient" => ("Aplos Mail can't sign in to Microsoft by itself yet.", &[]),
        "msClientInvalid" => ("Microsoft doesn't know this application ID.", &[Entra]),
        "msNoAddress" | "msNoRefreshToken" | "msRefused" => ("Microsoft's answer couldn't be read.", &[]),
        _ => return None,
    })
}

/// SMTP AUTH turned off for the tenant or mailbox (SendFailure::SubmissionDisabled): reading
/// works, sending needs an administrator.
pub const MS_SMTP_OFF: &str = "Your organization has turned off sending from apps for this mailbox. Reading still works. Ask your administrator to allow it.";
/// What comes after a Google setup problem, besides the next ways to connect: Google's page for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientNext {
    Google(&'static str),
    /// The Gmail API's page in the client's own project.
    Api,
    /// The client's ID, to hand to whoever trusts it in the organization's Google Admin.
    CopyId,
}

/// A Google setup problem the engine names (its Provider reason), as a sentence, and what to
/// do next. None for a reason that isn't about the client.
pub const CLIENT_REASONS: [&str; 10] = ["apiNotEnabled", "notTestUser", "adminPolicy", "internalClient", "scopeNotAllowed", "clientDeleted", "clientDisabled", "clientNotFound", "clientInvalid", "clientRemoved"];

pub fn client_problem(reason: &str) -> Option<(&'static str, &'static [ClientNext])> {
    use ClientNext::*;
    Some(match reason {
        "apiNotEnabled" => ("The Gmail API isn't turned on in this client's Google Cloud project.", &[Api]),
        // The app's own: a wait on the person's client called off (Google's "Access blocked"
        // never comes back here).
        "notTestUser" => ("If Google said “Access blocked”, add this address to the client's test users.", &[Google("https://console.cloud.google.com/auth/audience")]),
        "adminPolicy" => ("Your organization blocks this client until an administrator trusts its ID in Google Admin.", &[CopyId]),
        "internalClient" => ("This client is only for its own organization's accounts.", &[]),
        "scopeNotAllowed" => ("This client's consent screen is missing the gmail.modify scope.", &[Google("https://console.cloud.google.com/auth/scopes")]),
        "clientDeleted" => ("This client was deleted in Google Cloud.", &[]),
        "clientDisabled" => ("This client is turned off in Google Cloud.", &[]),
        "clientNotFound" => ("Google doesn't know this client anymore.", &[]),
        "clientInvalid" => ("Google doesn't take this client's secret anymore.", &[]),
        "clientRemoved" => ("This account's client isn't in Aplos Mail anymore.", &[]),
        _ => return None,
    })
}

pub const DOWNLOADING_ANYWAY: &str = "Downloading older mail on this connection.";
/// A failed sign-in's fault code (the engine's Fault::code()) as the first run says it.
pub fn sign_in_fault(code: &str) -> Option<&'static str> {
    Some(match code {
        "consentDenied" => "Aplos Mail wasn't allowed on Google's page.",
        "readDenied" => "Nothing was allowed on Google's page.",
        "offline" => concat!(mac!(This), " was offline."),
                "invalidResponse" => "Google's answer couldn't be read.",
        _ => return None,
    })
}

pub const STORE_REPAIRING: &str = concat!("Aplos Mail is repairing the mail on ", mac!(), ". Your mail is back in a moment.");
pub const STORE_REFUSED: &str = concat!("Aplos Mail couldn't repair the mail on ", mac!(), ". Quit and reopen Aplos Mail", mac!(there), " to try again.");
pub const SIGN_IN_UNFINISHED: &str = "Signing in didn't finish.";
pub const STORE_UNREADABLE: &str = concat!("Aplos Mail can't read the mail on ", mac!(), ". Quit and reopen Aplos Mail", mac!(there), " to repair it.");
/// Its service has words this build doesn't know (`inbox_client::UNREADABLE`).
pub const TOO_OLD: &str = "This version of Aplos Mail is too old to show this mail. Update Aplos Mail, then open it again.";
pub const STORE_DAMAGED: &str = concat!("Aplos Mail found a problem with the mail on ", mac!(), ". Quit and reopen Aplos Mail", mac!(there), " to repair it.");


/// The quiet foot line while mail lost to a repair downloads again.
pub const STORE_REDOWNLOADING: &str = concat!("Aplos Mail repaired the mail on ", mac!(), " and is downloading some of it again.");

/// The notice after a repair that couldn't keep something of the person's: what, by the
/// tables the engine names. None when only Inbox's own bookkeeping was lost (nothing the
/// person would know).
pub fn repair_lost<'a>(tables: impl Iterator<Item = &'a str>, resync: bool) -> Option<String> {
    // Named in one order (drafts first), whatever order the engine lists the tables in.
    const ORDER: [&str; 5] = ["a draft", "a message waiting to send", "a change not yet made on the server", "an account's settings", "which senders' pictures show"];
    let mut what: Vec<&str> = Vec::new();
    for t in tables {
        let w = match t {
            "compose_draft" | "discarded_draft" | "draft_saved" | "draft_continues" => "a draft",
            "submission" => "a message waiting to send",
            "write_group" | "write_job" | "write_patch" | "write_bundle" | "move_witness" | "ops" | "patches" | "local_actions" | "local_fields" => "a change not yet made on the server",
            "accounts" | "imap_accounts" | "google_accounts" | "smtp_settings" | "write_policy" | "write_folder" | "modify_grant" | "send_verified" | "pending_credential" | "profile" => "an account's settings",
            "image_sender" => "which senders' pictures show",
            _ => continue,
        };
        if !what.contains(&w) {
            what.push(w);
        }
    }
    what.sort_by_key(|w| ORDER.iter().position(|o| o == w));
    if what.is_empty() {
        return None;
    }
    let template = if resync { concat!("Aplos Mail repaired the mail on ", mac!(), " but couldn't recover {what}. Some mail is downloading again.") } else { concat!("Aplos Mail repaired the mail on ", mac!(), " but couldn't recover {what}.") };
    Some(fill(template, &[("what", &list_or(&what))]))
}

/// Things named in a sentence as alternatives: "a draft", "a draft or a message waiting to
/// send", "a, b or c". The one place a list's joining words are chosen.
pub fn list_or(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => fill("{rest} or {last}", &[("rest", &rest.join(", ")), ("last", last)]),
    }
}

/// Label as … or Move to … with conversations selected in more than one account: a label or
/// folder is one account's, so none is offered (7W1).
pub const LABEL_ACROSS: &str = "These are in more than one account. Select conversations from one account to label them.";
pub const MOVE_ACROSS: &str = "These are in more than one account. Select conversations from one account to move them.";

/// Which account a conversation is in, where a row's label names it: "in beta".
pub fn in_account(name: &str) -> String {
    fill("in {account}", &[("account", name)])
}

/// Things named together: "a", "a and b", "a, b and c".
pub fn list_and(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => fill("{rest} and {last}", &[("rest", &rest.join(", ")), ("last", last)]),
    }
}

/// Where a conversation a bulk action didn't change is now: back in the inbox (archive), back
/// where it was (delete, move), or as it was (star, read, label).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    Inbox,
    Back,
    Unchanged,
}

/// A bulk action over several accounts that some account's server didn't take (7W8): what was
/// done, then whose server didn't take how many and where those are now. `did` is the action's
/// own word ("Archived", "Labeled Projects"); `verb` its failure's ("archive them"); `names` the
/// accounts that didn't take their part. Counts are conversations.
pub fn bulk_partly(did: &str, verb: &str, done: usize, missed: usize, names: &[String], changed_only: bool, left: Left) -> String {
    let n = |v: usize| crate::mail::dir::grouped(v);
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let owners: Vec<String> = names.iter().map(|a| fill("{account}'s", &[("account", a)])).collect();
    let owners: Vec<&str> = owners.iter().map(String::as_str).collect();
    let servers = if names.len() == 1 { fill("{owner} server", &[("owner", owners[0])]) } else { fill("{owners} servers", &[("owners", &list_and(&owners))]) };
    let where_one = match left {
        Left::Inbox => "it's back in the inbox",
        Left::Back => "it's back where it was",
        Left::Unchanged => "it's unchanged",
    };
    let where_many = match left {
        Left::Inbox => "they're back in the inbox",
        Left::Back => "they're back where they were",
        Left::Unchanged => "they're unchanged",
    };
    let at = if missed == 1 { where_one } else { where_many };
    // "Archived 1", "Marked read: 1", as the action's own notice counts.
    let done_part = if did.contains(' ') { fill("{did}: {n}", &[("did", did), ("n", &n(done))]) } else { fill("{did} {n}", &[("did", did), ("n", &n(done))]) };
    let places = list_and(&names);
    match (done, changed_only) {
        (0, true) => fill(form(missed, "Couldn't {verb}. It had changed on the server in {places}.", "Couldn't {verb}. They had changed on the server in {places}."), &[("verb", verb), ("places", &places)]),
        (0, false) => fill(form(missed, "Couldn't {verb}. {servers} didn't accept it, so {at}.", "Couldn't {verb}. {servers} didn't accept them, so {at}."), &[("verb", verb), ("servers", &servers), ("at", at)]),
        (_, true) => fill(form(missed, "{done}. 1 in {places} had changed on the server, so it was left as it is.", "{done}. {m} in {places} had changed on the server, so they were left as they are."), &[("done", &done_part), ("m", &n(missed)), ("places", &places)]),
        (1, false) if missed == 1 => fill("{done}. {servers} didn't accept the other, so {at}.", &[("done", &done_part), ("servers", &servers), ("at", at)]),
        (_, false) => fill("{done}. {servers} didn't accept {m}, so {at}.", &[("done", &done_part), ("servers", &servers), ("m", &n(missed)), ("at", at)]),
    }
}

/// The background service has ended by a fault several times in a row (`inbox_server::keeper`).
pub const SERVICE_KEEPS_STOPPING: &str = "The mail service keeps stopping. New mail may be missing.";
/// The same where the band has no room for more beside the tabs.
pub const SERVICE_KEEPS_STOPPING_SHORT: &str = "Mail may be missing";
pub const SHOW_REPORTS: &str = "Show its reports in their folder";
pub const RECONNECTING: &str = "Reconnecting…";
pub const CONNECTING: &str = "Opening your mail…";
pub const SERVICE_REFUSED: &str = concat!("Aplos Mail can't reach its mail. Quit Aplos Mail", mac!(on), " and open it again.");
pub const REMOTE_ACCESS: &str = "Remote access";
pub const REMOTE_FACT: &str = "A new device needs your yes on your Mac. Then it can read and send your mail.";
/// Remote access's first time, `seconds` in, with what it met if it's trying again.
pub fn setting_up(seconds: u64, trouble: Option<&str>) -> String {
    let so_far = if seconds < 5 { String::new() } else { format!(" {}:{:02}.", seconds / 60, seconds % 60) };
    format!("Setting up…{so_far} {}", trouble.map_or_else(|| "This can take a few minutes the first time.".to_owned(), keeps_trying))
}
pub fn connecting(trouble: Option<&str>) -> String {
    trouble.map_or_else(|| "Connecting…".to_owned(), |t| format!("Connecting… {}", keeps_trying(t)))
}
fn keeps_trying(trouble: &str) -> String {
    format!("{}. Aplos Mail keeps trying.", trouble.trim().trim_end_matches('.'))
}
/// A link made with no address another device could open.
#[cfg(any(target_os = "macos", target_arch = "wasm32"))]
pub const LINK_HERE_ONLY: &str = "This link works on this Mac only. With Remote access on, a new link works on other devices.";
#[cfg(not(any(target_os = "macos", target_arch = "wasm32")))]
pub const LINK_HERE_ONLY: &str = "This link works on this computer only. With Remote access on, a new link works on other devices.";
pub const KEEP_RUNNING: &str = "Keep running after quitting Aplos Mail";
pub const THIS_BROWSER: &str = "This browser";
pub const SIGN_OUT: &str = "Sign out";
/// Signing out needs the service: this browser is still signed in.
pub const SIGN_OUT_FAILED: &str = "Aplos Mail can't reach your Mac, so this browser is still signed in. Try again when it can.";
/// The service is another version than the page, and the page couldn't get its own by itself.
pub const UPDATED: &str = "Aplos Mail was updated. Reload the page.";
pub const CONNECT_DEVICE: &str = "Connect a browser";
pub const MAKE_LINK: &str = "Make link";
pub const MAKING_LINK: &str = "Making link…";
pub const NEW_LINK: &str = "New link";
pub const LINK_EXPIRED: &str = "This link has expired.";
pub const CODE_LABEL: &str = "QR code of the link";
pub const NEW_PASSWORD: &str = "New password";
pub const NEW_PASSWORD_ASK: &str = "Every device is signed out.";

/// The service couldn't be started: what that means, and whether the disk is full.
pub fn service_failed(why: &str) -> String {
    let start = if why.contains("No space left on device") || why.contains("os error 28") {
        concat!("Aplos Mail's background service couldn't start: there's no space left on ", mac!())
    } else {
        "Aplos Mail's background service couldn't start"
    };
    fill("{start}. Your mail is open in this window; it stops when you quit, and other devices can't reach it. Quit and open Aplos Mail to try again.", &[("start", start)])
}

/// Why remote access isn't on, with the service's reason when it gave one.
pub fn remote_failed(why: &str) -> String {
    let why = why.trim().trim_end_matches('.');
    if why.is_empty() { "Remote access couldn't start.".to_owned() } else {
        let mut letters = why.chars();
        let why = letters.next().map_or_else(String::new, |c| c.to_lowercase().chain(letters).collect());
        fill("Remote access couldn't start: {why}.", &[("why", &why)])
    }
}

/// How long a pairing link still works: "4:32 left".
pub fn time_left(secs: u64) -> String {
    fill("{m}:{s} left", &[("m", &(secs / 60).to_string()), ("s", &format!("{:02}", secs % 60))])
}

/// When a connected device was last here.
pub fn last_seen(ms: i64, clock: &inbox_core::LocalClock) -> String {
    if clock.now_ms - ms < 2 * 60_000 {
        return "Here now".to_owned();
    }
    fill("Last seen {when}", &[("when", &clock.full_date(ms))])
}

// The person's Macs (Settings › Servers, the account rows, joining). "Macs", always.
pub const SERVERS: &str = "Servers";
pub const ADD_A_MAC: &str = "Add a Mac…";
pub const MAKING_INVITATION: &str = "Making invitation…";
pub const NEW_INVITATION: &str = "New invitation";
pub const ADD_A_MAC_HOW: &str = "On the other Mac, open Settings › More › Your other devices › Join another Mac and paste it.";
pub const INVITATION_EXPIRED: &str = "This invitation has expired.";
pub const JOIN_A_MAC: &str = "Join another Mac";
pub const INVITATION_FIELD: &str = "Invitation from your other Mac";
pub const NOT_AN_INVITATION: &str = "That isn't an invitation from Aplos Mail.";
pub const INVITATION_REFUSED: &str = "That invitation doesn't work anymore. Make a new one on your other Mac.";
pub const NEEDS_UPDATE: &str = "Needs Aplos Mail updated on this Mac to sync.";
pub const CONNECT: &str = "Connect";
pub const PAIRING_HERE: &str = "Check that {mac} shows this code.";
pub const PAIRING_THERE: &str = "{mac} wants to connect. Check that it shows this code.";
pub const PAIRING_REFUSED: &str = "{mac} didn't connect.";
pub const PAIRING_EXPIRED: &str = "{mac} didn't answer in time.";
pub const SIGN_IN_TOO: &str = "Sign in on this Mac too, so mail arrives when {mac} is off.";
pub const SIGN_IN: &str = "Sign in";
pub const NOT_NOW: &str = "Not now";
pub const YOUR_TAILNET: &str = "Your tailnet";
pub const LOCAL_NETWORK: &str = "Local network";
pub const SERVICE_ASK_FAILED: &str = "Aplos Mail couldn't ask its service.";
pub const SERVICE_UNREAD: &str = "Aplos Mail's service gave an answer that couldn't be read.";

/// Where this Mac can be reached by the others.
pub fn reachable(tailnet: bool, lan: bool) -> &'static str {
    match (tailnet, lan) {
        (true, true) => "Reachable on your tailnet and local network.",
        (true, false) => "Reachable on your tailnet.",
        (false, true) => "Reachable on your local network.",
        (false, false) => "Not reachable from your other Macs.",
    }
}
/// This Mac's copy of an account on its way.
pub fn copying(account: &str, mac: &str, done: u64, of: u64) -> String {
    let n = |v: u64| crate::mail::dir::grouped(usize::try_from(v).unwrap_or(usize::MAX));
    fill("Copying {account} from {mac} · {done} of {of}", &[("account", account), ("mac", mac), ("done", &n(done)), ("of", &n(of))])
}
/// Another Mac removed this one; which, where it's known. `accounts`: those with no sign-in here.
pub fn removed_this_mac(by: Option<&str>, accounts: &str, none: bool) -> String {
    let values = [("mac", by.unwrap_or_default()), ("accounts", accounts)];
    fill(
        match (by.is_some(), none) {
            (true, false) => "{mac} removed this Mac. The mail here stays; nothing new arrives for {accounts} until you sign in.",
            (true, true) => "{mac} removed this Mac. The mail here stays.",
            (false, false) => "This Mac was removed. The mail here stays; nothing new arrives for {accounts} until you sign in.",
            (false, true) => "This Mac was removed. The mail here stays.",
        },
        &values,
    )
}
/// What joining asks: "Join Mac Studio?".
pub fn join_question(mac: &str) -> String {
    fill("Join {mac}?", &[("mac", mac)])
}
/// With no account on this Mac.
pub fn join_shows(mac: &str) -> String {
    fill("This Mac will show the mail on {mac}.", &[("mac", mac)])
}
/// An account's state, with the Mac its mail comes through.
pub fn through(state: &str, mac: &str) -> String {
    fill("{state} · through {mac}", &[("state", state), ("mac", mac)])
}
/// The Mac an account's mail comes through is away, and what's here is older than a minute.
pub fn as_of(when: &str, mac: &str) -> String {
    fill("As of {when} · {mac} isn't reachable", &[("when", when), ("mac", mac)])
}
/// A device, and the Mac it was connected by.
pub fn connected_by(mac: &str, seen: &str) -> String {
    if seen.is_empty() { fill("Connected by {mac}", &[("mac", mac)]) } else { fill("Connected by {mac} · {seen}", &[("mac", mac), ("seen", seen)]) }
}
/// This app, among the devices.
pub fn inbox_on(mac: &str) -> String {
    fill("Aplos Mail on {mac}", &[("mac", mac)])
}
/// A message another Mac is holding: it goes from there.
/// A message handed to the Mac that fetches its account, which sends it.
pub fn sending_from(mac: &str) -> String {
    fill("Sending from {mac}", &[("mac", mac)])
}
pub fn waiting_from(mac: &str) -> String {
    fill("Waiting to send from {mac}", &[("mac", mac)])
}
/// Undo of what was done through a Mac that isn't the one the app is on.
pub fn undo_elsewhere(mac: &str) -> String {
    fill("That was done through {mac}, so it can't be undone from here.", &[("mac", mac)])
}
/// A message another Mac is holding, which nothing here can change.
pub fn message_elsewhere(mac: &str) -> String {
    fill("That message is on {mac}, so it can't be changed from here.", &[("mac", mac)])
}
/// Files of a draft that only the Mac it was written through has.
pub fn files_stayed(names: &str, n: usize) -> String {
    fill(form(n, "{names} isn't on this Mac. Attach it again to send it.", "{names} aren't on this Mac. Attach them again to send them."), &[("names", names)])
}
/// Files that couldn't follow a message into its new draft (From changed, or edited after it may
/// have been sent).
pub fn files_left(names: &str, n: usize) -> String {
    fill(form(n, "{names} isn't attached anymore. Attach it again before you send.", "{names} aren't attached anymore. Attach them again before you send."), &[("names", names)])
}
/// What this Mac's service refused about the Macs, from its word (docs/api.md, "Adding a Mac").
pub fn refused(word: &str) -> String {
    match word {
        "wrong" => NOT_AN_INVITATION,
        "expired" => "That invitation has run out. Make a new one on your other Mac.",
        "used" => "That invitation was used already. Make a new one on your other Mac.",
        "declined" | "busy" => "Your other Mac didn't connect.",
        "unreachable" => "Your other Mac can't be reached. Check that it's on, with Aplos Mail open.",
        "answer" => "Your other Mac gave an answer Aplos Mail couldn't use. Update Aplos Mail on both Macs, then try again.",
        "already" => "This Mac is already with that Mac.",
        "in_another" => "This Mac is already with other Macs. Remove them here to join that one.",
        "problem" => "An account here is in the way. Look at the accounts again, then join.",
        "unsent_work" => "An account here has drafts, unsent mail or changes. Send or discard them first.",
        "filing_sent" => "An email you sent is still being put into Sent. Try again in a few minutes.",
        "not_reachable" => "Your other Macs can't reach this Mac. Turn on your tailnet under Change.",
        "not_saved" => concat!("Aplos Mail couldn't save this on ", mac!(), ". Nothing was changed."),
        "other_computer" | "unreadable" => THIS_MAC_AGAIN,
        "copied" => "This is a copy of another Mac's mail, so it can't be with your other Macs.",
        _ => "Aplos Mail's service couldn't do that. Try again.",
    }
    .to_owned()
}
/// This Mac's key is gone or was made on another computer: it joins again as a new Mac.
pub const THIS_MAC_AGAIN: &str = "This Mac has to join your other Macs again.";
/// A Mac whose name isn't known.
pub const OTHER_MAC: &str = if cfg!(target_os = "macos") { "your other Mac" } else { "your other computer" };

/// A change to all of a mailbox refused by a copy more than a minute behind the Mac that fetches it
/// (the engine's notInStep). `on`: the Mac the app reads through, when it isn't this one.
pub fn catching_up(on: Option<&str>, lead: &str) -> String {
    match on {
        None => fill(concat!(mac!(This), " is still catching up with {mac}. Try again in a moment."), &[("mac", lead)]),
        Some(on) => fill("{on} is still catching up with {mac}. Try again in a moment.", &[("on", on), ("mac", lead)]),
    }
}

/// Older mail waits for a better network (Account.inventory.paused): the account's line.
pub fn backfill_paused(reason: &str) -> &'static str {
    match reason {
        "lowDataMode" => "Paused while Low Data Mode is on. New mail still arrives.",
        _ => "Paused on a metered connection. New mail still arrives.",
    }
}

/// G and a letter with no such place here: which one.
pub fn no_place(key: char) -> Option<&'static str> {
    Some(match key {
        'h' => "There are no reminders.",
        'o' => "There's no Other here.",
        'd' => "There are no drafts here.",
        't' => "There's no Sent here.",
        'e' => "There's no Done here.",
        '!' => "There's no Spam here.",
        '#' => "There's no Trash here.",
        _ => return None,
    })
}

// Settings › AI, OpenCode's row: how it stands, the next step, and what leaves this Mac.
pub const OPENCODE: &str = "OpenCode";
pub const OPENCODE_LOOKING: &str = "Checking…";
pub const OPENCODE_STARTING: &str = "Starting…";
pub const OPENCODE_CONNECTING: &str = "Connecting…";
pub const OPENCODE_STOPPED: &str = "OpenCode isn't running";
pub const OPENCODE_MISSING: &str = concat!("Not installed on ", mac!());
pub const OPENCODE_START: &str = "Start OpenCode";
pub const OPENCODE_GET: &str = "Get OpenCode";
pub const OPENCODE_LOOK: &str = "Check again";
/// Where the button goes.
pub const OPENCODE_SITE: &str = "https://opencode.ai/download";
pub const OPENCODE_INSTALL: &str = "Install version 2.2 or later, then check again.";
pub const OPENCODE_OLD: &str = "This OpenCode is too old";
/// (A newer one leaves the old server running, and restarting it ends what it is doing.)
pub const OPENCODE_UPDATE: &str = "Aplos Mail needs 2.2 or later. Update OpenCode, run \"opencode service restart\" in a terminal, then check again.";
pub const OPENCODE_KEPT: &str = concat!("This server's address and password are kept on ", mac!(), ".");
pub const OPENCODE_SENDS_NOTHING: &str = "Starting or connecting it sends none of your mail.";
pub const OPENCODE_SENDS_ASKED: &str = "Nothing is sent until you ask, or let it sort new mail.";
/// Sorting by itself went off as OpenCode was chosen or connected, said there and then.
pub const SORTING_WENT_OFF: &str = "The AI doesn't sort new mail by itself now, because you chose another one. To have it do that, turn it on here.";
pub const OPENCODE_SENDS_BESIDE: &str = "Only used when you ask for it, such as to draft with OpenCode.";
/// Under the model for questions and drafts, while OpenCode has only its free ones.
pub const OPENCODE_FREE_ONLY: &str = "OpenCode's free models only answer inside OpenCode. To ask, sum up and draft here, connect a provider in OpenCode, then refresh.";
/// Under the model for questions and drafts, while none is chosen: Aplos Mail takes none by itself
/// that may cost.
pub const OPENCODE_PICK_WRITER: &str = "Choose one to ask, sum up and draft here. It may cost, depending on its provider.";
/// Under the model for sorting, for one that answers set questions and writes nothing.
pub const OPENCODE_SORTS_ONLY: &str = "Sorts new mail into Important and Other. This model doesn't write, so there are no one-line summaries.";
pub const OPENCODE_OTHER: &str = "Use another server…";
pub fn opencode_limit(time: &str) -> String {
    fill("Free limit reached. Sorting goes on at {time}.", &[("time", time)])
}
/// Why connecting to an OpenCode server didn't work, and what to do. `typed`: another server's
/// address, not this Mac's own.
pub fn opencode_problem(problem: inbox_api::OpenCodeProblem, typed: bool) -> &'static str {
    match problem {
        inbox_api::OpenCodeProblem::Address if !typed => "OpenCode didn't answer as expected. Update it, then connect again.",
        inbox_api::OpenCodeProblem::NoModels => "OpenCode offers no models yet. Try again in a moment.",
        inbox_api::OpenCodeProblem::Old => "This OpenCode is too old: Aplos Mail needs 2.2 or later. Update it, then start it here.",
        inbox_api::OpenCodeProblem::Start => "OpenCode didn't start. Run \"opencode service start\" in a terminal to see why.",
        inbox_api::OpenCodeProblem::Password => "That password wasn't accepted.",
        inbox_api::OpenCodeProblem::Address => "That address isn't an OpenCode server.",
    }
}

// Send later from another Mac; follow-ups; mute and block.
/// A scheduled message another Mac holds: it goes from there, and waits there while that Mac is
/// off or asleep.
pub fn scheduled_from(mac: &str, when: &str) -> String {
    fill("Goes when {mac} is next awake after {when}", &[("mac", mac), ("when", when)])
}
/// Its name in the command menu (⌥⌘↩ in the composer).
pub const SEND_LATER: &str = "Send later";
/// "Remind me if no reply": the conversation comes back to the inbox at a time unless someone
/// else writes in it first. Its command, the line under the subject while it waits and once it's
/// back, and the notice when it's set or let go.
pub const FOLLOW_UP: &str = "Remind me if no reply";
pub const UNFOLLOW: &str = "Don't remind me if no reply";
pub fn followup_waiting(when: &str) -> String {
    fill("Back at {when} if no reply", &[("when", when)])
}
pub fn followup_back(since: &str) -> String {
    fill("No reply since {since}", &[("since", since)])
}
pub const FOLLOWUP_OFF: &str = "It won't come back by itself.";
pub const FOLLOWUP_FAILED: &str = "Couldn't set that reminder. Try again.";
/// What the person wrote that they'd do: search's place for it in the command menu, and the notes on
/// someone's page. They say what was written and when, never that it's still to do.
pub const PROMISES: &str = "Things you said you'd do";
pub const YOU_WROTE: &str = "Notes";
pub const YOU_WROTE_TODAY: &str = "You wrote today:";
pub const YOU_WROTE_YESTERDAY: &str = "You wrote yesterday:";
pub fn you_wrote_on(day: &str) -> String {
    fill("You wrote on {day}:", &[("day", day)])
}
pub const YOU_WROTE_FROM: &str = concat!("Read from mail you've sent, on ", mac!(), ". Nothing is sent anywhere.");
pub const CLEAR_NOTE: &str = "Clear";
pub const NOTE_CLEARED: &str = "Note cleared";
pub const NOTE_NOT_CLEARED: &str = "Couldn't clear that note. Try again.";
pub const NOTE_NOT_BACK: &str = "Couldn't bring that note back. Try again.";
/// Everything with someone (search's `with:`): the command, and the head's name.
pub fn everything_with(name: &str) -> String {
    fill("Everything with {name}", &[("name", name)])
}
pub fn files_count(n: usize, more: bool) -> String {
    if more { fill("{n}+ files", &[("n", &crate::mail::dir::grouped(n))]) } else { plural_grouped(n, "{n} file", "{n} files") }
}
/// Mute and block: the commands, their notices, the reader's word and Settings' list.
pub const MUTE: &str = "Mute";
pub const UNMUTE: &str = "Unmute";
pub const MUTED: &str = "Muted";
pub const UNMUTED: &str = "Unmuted";
pub fn block(name: &str) -> String {
    fill("Block {name}", &[("name", name)])
}
pub fn unblock(name: &str) -> String {
    fill("Unblock {name}", &[("name", name)])
}
pub fn blocked(name: &str) -> String {
    fill("Blocked {name}", &[("name", name)])
}
pub fn unblocked(name: &str) -> String {
    fill("Unblocked {name}", &[("name", name)])
}
pub const BLOCKED_SENDERS: &str = "Blocked senders";
pub const UNBLOCK: &str = "Unblock";
pub const QUIET_FAILED: &str = "Couldn't change that. Try again.";

// Draft with OpenCode (write.rs): the command, the change line in the composer's foot, and what
// it says when OpenCode wrote nothing (one sentence; the button beside it is the thing to do).
pub const WRITE_DRAFT: &str = "Draft with AI";
/// The same command, typed for, while no AI is set up: what it can do then.
pub const SET_UP_DRAFTS: &str = "Set up AI to draft replies";
pub const WRITE_ASK: &str = "Ask the AI for a change";
pub const WRITE_SAY: &str = "Tell the AI what to say";
pub const WRITING: &str = "Writing…";
pub const WRITE_CONNECT: &str = "Connect…";
pub const WRITE_CHOOSE: &str = "Choose…";
pub const TRY_AGAIN: &str = "Try again";
pub fn write_problem(problem: inbox_api::WriteProblem, until: Option<&str>) -> String {
    match (problem, until) {
        (inbox_api::WriteProblem::Off, _) => "OpenCode isn't connected.".to_owned(),
        (inbox_api::WriteProblem::Away, _) => "OpenCode didn't answer.".to_owned(),
        (inbox_api::WriteProblem::Limit, Some(time)) => fill("OpenCode's model is at its limit until {time}.", &[("time", time)]),
        (inbox_api::WriteProblem::Limit, None) => "OpenCode's model is at its limit for now.".to_owned(),
        (inbox_api::WriteProblem::AccountOff, _) => ACCOUNT_OFF.to_owned(),
        (inbox_api::WriteProblem::NoModel, _) => "No OpenCode model is chosen for drafts. Choose OpenCode in Settings › Sorting and AI, then a model.".to_owned(),
        (inbox_api::WriteProblem::FreeModel, _) => "OpenCode's free models only answer inside OpenCode. Choose another model in Settings › Sorting and AI.".to_owned(),
        (inbox_api::WriteProblem::Empty, _) => "OpenCode didn't write anything.".to_owned(),
    }
}

// Reply chips (mail/chips.rs): the group's name, and each one's, as the menu and VoiceOver say it.
pub const CHIPS: &str = "Short replies";
pub fn chip_label(words: &str) -> String {
    fill("Reply “{words}”", &[("words", words)])
}

// Snippets (snippets.rs): Settings › Snippets, the composer's offer, ⌘K.
pub const SNIPPETS: &str = "Snippets";
pub const NEW_SNIPPET: &str = "New snippet";
pub const SNIPPET_UNNAMED: &str = "Unnamed snippet";
pub const SNIPPET_NAME: &str = "Name";
pub const SNIPPET_NAME_HINT: &str = "Name, as you'd type it after ;";
pub const SNIPPET_TEXT: &str = "Snippet";
pub const SNIPPET_TEXT_HINT: &str = "What it says. {first name} is the person you're writing to.";
pub const SNIPPET_REMOVE: &str = "Remove";
pub const SNIPPET_DONE: &str = "Done";
pub fn insert_snippet(name: &str) -> String {
    let name = name.trim();
    fill("Insert snippet: {name}", &[("name", if name.is_empty() { SNIPPET_UNNAMED } else { name })])
}

// Settings › Agents: the person's own agents on this Mac, and what each may do.
pub const AGENTS: &str = "Agents";
/// Settings' last part, closed until asked for: OpenCode, agents, servers, Google clients.
pub const ADVANCED: &str = "Advanced";
pub const SETTINGS_ADVANCED: &str = "Settings: More";
pub const SETTINGS_PHONE: &str = "Your iPhone: connect it, or see how it is";
pub const SETTINGS_SNIPPETS: &str = "Settings: Snippets";
/// Settings › General: this Mac's notifications, badge, login and email links.
pub const GENERAL: &str = "General";
/// Settings › AI with Google chosen: what a free key allows, by Google's Gemini API terms.
pub const GOOGLE_FREE_KEY: &str = "With a free key, Google may use what's sent to improve its products, and people may read it. With billing turned on, it doesn't use it that way.";
pub const AGENTS_NOTE: &str = concat!("Agents on ", mac!(), " can search, read, organize and draft your mail.");
pub const CLAUDE_CODE: &str = "Claude Code";
pub const COPY_SETUP: &str = "Copy setup";
pub const COPIED: &str = "Copied";
pub const CAN_SEND: &str = "Can send mail";
pub const CAN_MANAGE: &str = "Can change setup";
pub fn last_used(when: &str) -> String {
    fill("Last used {when}", &[("when", when)])
}

// Settings › Agents: which mail one agent may see and change.
pub const MAIL_ACCESS: &str = "Mail access";
pub const ALL_MAIL: &str = "All mail";
pub const ACCESS_ACCOUNTS: &str = "Accounts";
pub const ACCESS_SPLITS: &str = "Inbox tabs";
pub const ACCESS_SPLITS_NOTE: &str = "With a tab unchecked, mail outside the inbox is hidden from this agent too.";
pub const ACCESS_HIDDEN_NOTE: &str = "Hidden senders and searches are changed by an agent you allow, or with inboxctl.";
pub const ACCESS_RESET: &str = "Allow all mail";
pub const SPLIT_IMPORTANT: &str = "Important";
pub const SPLIT_FEED: &str = "Feed";
pub const SPLIT_OTHER: &str = "Other";

// Settings › Agents: prompts to paste into the person's own agent.
pub const PROMPTS_HEADING: &str = "Copy a prompt for your agent";
pub const PROMPTS_NOTE: &str = "Paste one into OpenCode, Claude Code or Codex, then say what you want.";
pub const COPY_PROMPT: &str = "Copy prompt";

// Settings › Agents: what runs when something happens to mail, and how each one's last run went.
pub const HOOKS_HEADING: &str = "Hooks";
pub const HOOK_RUNNING: &str = "Running";
pub const HOOK_NOT_RUN: &str = "Hasn't run yet";
pub const HOOK_OFF: &str = "Off";
pub fn hook_ran(time: &str) -> String {
    fill("Ran {time}", &[("time", time)])
}
pub fn hook_retrying(result: &str) -> String {
    fill("Trying again soon · {result}", &[("result", result)])
}
pub fn hook_unsure(time: &str) -> String {
    fill("Not sure it ran {time}", &[("time", time)])
}
pub fn hook_failed(time: &str, result: &str) -> String {
    fill("Didn't run {time} · {result}", &[("time", time), ("result", result)])
}

/// The keyboard shortcuts sheet's name, and its command's (title case in native menus).
pub const KEYBOARD_SHORTCUTS: &str = "Keyboard shortcuts";
// Superhuman's filters (⇧U, ⇧S), as the command menu and the shortcuts sheet name them.
pub const FILTER_UNREAD: &str = "Filter: Unread";
pub const FILTER_STARRED: &str = "Filter: Starred";
/// The command that forwards a message as an attached .eml file.
pub const FORWARD_ATTACHMENT: &str = "Forward as attachment";

/// The right column, for someone with no other conversation or file.
pub const ONLY_CONVERSATION: &str = "Only this conversation";

// Updates and the beta: the app menu (title case there), the window's line and Settings.
/// Settings › Inbox: the morning brief's line over the inbox ("Since last night: …").
pub const MORNING_BRIEF: &str = "Morning brief";
/// Settings › Appearance › Layout & motion: the app-wide Reduce motion toggle.
pub const REDUCE_MOTION: &str = "Reduce motion";
/// Settings › General › Notifications: scheduled quiet hours and catch-up summary.
pub const QUIET_HOURS: &str = "Quiet hours";
pub const QUIET_HOURS_DESC: &str = "No alerts in these hours, except sign-in codes. One at the end says what came in.";
pub const QUIET_HOURS_SAME_TIME: &str = "Start and end match — alerts stay on.";
pub const QUIET_HOURS_HOURS: &str = "Hours";
pub const QUIET_HOURS_DAYS: &str = "Days";
pub const SETTINGS_QUIET_HOURS: &str = "Settings: Quiet hours";
pub const TURN_QUIET_HOURS_ON: &str = "Turn quiet hours on";
pub const TURN_QUIET_HOURS_OFF: &str = "Turn quiet hours off";
/// Settings › Appearance › View, and what its key, its button and ⌘K say.
pub const VIEW: &str = "View";
pub const TO_SPLIT: &str = "Switch to Split view";
pub const TO_ZEN: &str = "Switch to Zen view";
/// Split view's reader with no row chosen.
pub const NOTHING_CHOSEN: &str = "No conversation selected";
pub const CHECK_FOR_UPDATES: &str = "Check for updates";
pub const CHECKING_FOR_UPDATES: &str = "Checking for updates…";
pub const UP_TO_DATE: &str = "Aplos Mail is up to date.";
pub const UPDATE_READY: &str = "A new version of Aplos Mail is ready.";
pub const RESTART_TO_UPDATE: &str = "Restart to update";
/// Help's item and ⌘K's: a prefilled public GitHub issue on notkainoa/crypt.
pub const SEND_FEEDBACK: &str = "Send feedback on public GitHub";
/// ⌘K's, Settings', and the unshowable-message button: a prefilled public GitHub issue.
pub const REPORT_ISSUE: &str = "Report an issue on public GitHub";
pub const REPORT_ISSUE_ON_GITHUB: &str = "Report an issue on public GitHub";

/// After a question Send asks of a message that was to go later.
pub const STILL_LATER: &str = "It still goes at the time you chose.";

/// Pre-send checks (`send_check.rs`): one short sentence per issue, combined into one ask when
/// several apply. Returns `(shown, spoken)` where `shown` uses the shortcut keycaps and `spoken`
/// uses screen-reader words.
pub fn send_check(issues: &[crate::send_check::Issue]) -> (String, String) {
    use crate::send_check::Issue;
    let shown_send = send_key_text();
    let spoken_send = send_key_spoken();
    let shown_attach = attach_key_hint();
    let spoken_attach = attach_key_spoken();

    if let [single] = issues {
        return match single {
            Issue::MayHaveBeenSent => (
                fill("{said} {send} sends it anyway.", &[("said", MAY_HAVE_GONE), ("send", shown_send)]),
                fill("{said} {send} sends it anyway.", &[("said", MAY_HAVE_GONE), ("send", spoken_send)]),
            ),
            Issue::NotTheirAddress { said, .. } => (fill("{said} {send} sends it anyway.", &[("said", said), ("send", shown_send)]), fill("{said} {send} sends it anyway.", &[("said", said), ("send", spoken_send)])),
            Issue::EmptyReply => (
                fill("This reply is empty. Send it anyway? {send} sends it.", &[("send", shown_send)]),
                fill("This reply is empty. Send it anyway? {send} sends it.", &[("send", spoken_send)]),
            ),
            Issue::EmptyMessage => (
                fill("This email is empty. Send it anyway? {send} sends it.", &[("send", shown_send)]),
                fill("This email is empty. Send it anyway? {send} sends it.", &[("send", spoken_send)]),
            ),
            Issue::MissingAttachment => (
                fill("You mention an attachment, but nothing is attached. {attach} attaches a file; {send} sends it as it is.", &[("attach", shown_attach), ("send", shown_send)]),
                fill("You mention an attachment, but nothing is attached. {attach} attaches a file; {send} sends it as it is.", &[("attach", spoken_attach), ("send", spoken_send)]),
            ),
            Issue::UnfilledPlaceholder(tokens) => {
                let head = unfilled_sentence(tokens);
                (fill("{head} {send} sends it as it is.", &[("head", &head), ("send", shown_send)]), fill("{head} {send} sends it as it is.", &[("head", &head), ("send", spoken_send)]))
            }
            Issue::GreetingMismatch { greeted } => (
                fill("Your greeting says “{name}”, who isn't a recipient. {send} sends it anyway.", &[("name", greeted), ("send", shown_send)]),
                fill("Your greeting says “{name}”, who isn't a recipient. {send} sends it anyway.", &[("name", greeted), ("send", spoken_send)]),
            ),
            Issue::NearMissDomain { address, suggestion, .. } => (
                fill("“{address}” looks like a typo for {suggestion}. {send} sends it as it is.", &[("address", address), ("suggestion", suggestion), ("send", shown_send)]),
                fill("“{address}” looks like a typo for {suggestion}. {send} sends it as it is.", &[("address", address), ("suggestion", suggestion), ("send", spoken_send)]),
            ),
            Issue::NoSubject => (
                fill("No subject. Send anyway? {send} sends it.", &[("send", shown_send)]),
                fill("No subject. Send anyway? {send} sends it.", &[("send", spoken_send)]),
            ),
        };
    }

    let parts: Vec<String> = issues.iter().map(send_check_sentence).collect();
    let body = parts.join(" ");
    let has_attach = issues.iter().any(|i| matches!(i, Issue::MissingAttachment));
    if has_attach {
        (
            fill("{body} {attach} attaches a file; {send} sends it as it is.", &[("body", &body), ("attach", shown_attach), ("send", shown_send)]),
            fill("{body} {attach} attaches a file; {send} sends it as it is.", &[("body", &body), ("attach", spoken_attach), ("send", spoken_send)]),
        )
    } else {
        (
            fill("{body} {send} sends it as it is.", &[("body", &body), ("send", shown_send)]),
            fill("{body} {send} sends it as it is.", &[("body", &body), ("send", spoken_send)]),
        )
    }
}

/// Whom a message really goes to, where its mail was somebody pretending: `who`, the name it came under.
pub fn not_their_address(sign: &inbox_api::Impostor, who: &str, address: &str) -> Option<String> {
    match sign {
        inbox_api::Impostor::Name { .. } => {
            let whose = who.split_whitespace().next().filter(|w| !w.contains('@')).map_or_else(|| "their".to_owned(), |first| format!("{first}'s"));
            Some(fill("This isn't {whose} usual address. It goes to {address}.", &[("whose", &whose), ("address", address)]))
        }
        inbox_api::Impostor::Lookalike { domain, like } => Some(fill("It goes to {address}. {domain} looks like {like} but isn't.", &[("address", address), ("domain", domain), ("like", like)])),
        // An honest small shop's server often signs nothing: said over its mail, not asked about here.
        inbox_api::Impostor::Unverified { .. } => None,
    }
}

/// Over what was noticed, once Send (or a time to send at) was pressed and it wasn't sent.
pub fn not_yet(later: bool) -> &'static str {
    if later { "Not scheduled yet" } else { "Not sent yet" }
}

/// One thing noticed before Send, as a line of its own; a missing file's says how to add one.
pub fn send_check_line(issue: &crate::send_check::Issue) -> String {
    let said = send_check_sentence(issue);
    match issue {
        crate::send_check::Issue::MissingAttachment => fill("{said} {attach} attaches a file.", &[("said", &said), ("attach", attach_key_hint())]),
        _ => said,
    }
}

fn send_check_sentence(issue: &crate::send_check::Issue) -> String {
    use crate::send_check::Issue;
    match issue {
        Issue::MayHaveBeenSent => MAY_HAVE_GONE.to_owned(),
        Issue::NotTheirAddress { said, .. } => said.clone(),
        Issue::EmptyReply => "This reply is empty.".to_owned(),
        Issue::EmptyMessage => "This email is empty.".to_owned(),
        Issue::MissingAttachment => "You mention an attachment, but nothing is attached.".to_owned(),
        Issue::UnfilledPlaceholder(tokens) => unfilled_sentence(tokens),
        Issue::GreetingMismatch { greeted } => fill("Your greeting says “{name}”, who isn't a recipient.", &[("name", greeted)]),
        Issue::NearMissDomain { address, suggestion, .. } => fill("“{address}” looks like a typo for {suggestion}.", &[("address", address), ("suggestion", suggestion)]),
        Issue::NoSubject => "No subject.".to_owned(),
    }
}

fn unfilled_sentence(tokens: &[String]) -> String {
    match tokens {
        [] => "Something looks unfilled.".to_owned(),
        [a] => fill("“{a}” looks unfilled.", &[("a", a)]),
        [a, b] => fill("“{a}” and “{b}” look unfilled.", &[("a", a), ("b", b)]),
        [a, rest @ ..] => {
            let more = plural(rest.len(), "{n} more placeholder", "{n} more placeholders");
            fill("“{a}” and {more} look unfilled.", &[("a", a), ("more", &more)])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_moved_is_said_whichever_way_it_went() {
        let said = |left, to_updates, came| sorted_again(&inbox_api::SortedAgain { at_ms: 1, came, left, to_updates, done: true, ..Default::default() });
        assert_eq!(said(18, 16, 3).as_deref(), Some("Mail is sorted more carefully now. 18 emails left Needs you, most of them for Updates, and 3 came in. Nothing was deleted."));
        assert_eq!(said(1, 1, 0).as_deref(), Some("Mail is sorted more carefully now. 1 email left Needs you for Updates. Nothing was deleted."));
        assert_eq!(said(4, 1, 0).as_deref(), Some("Mail is sorted more carefully now. 4 emails left Needs you, some of them for Updates. Nothing was deleted."));
        assert_eq!(said(2, 0, 1).as_deref(), Some("Mail is sorted more carefully now. 2 emails left Needs you for other places, and 1 came in. Nothing was deleted."));
        assert_eq!(said(0, 0, 14).as_deref(), Some("Mail is sorted more carefully now. 14 emails came into Needs you. Nothing was deleted."));
        assert_eq!(said(0, 0, 0), None);
        let part = inbox_api::SortedAgain { at_ms: 1, came: 0, left: 1, to_updates: 1, done: false, ..Default::default() };
        assert_eq!(sorted_again(&part).as_deref(), Some("Mail is sorted more carefully now. 1 email left Needs you for Updates. Nothing was deleted. More may move at the next start."));
    }

    #[test]
    fn typed_words_say_what_they_changed() {
        use inbox_api::MailAction as A;
        assert_eq!(typed_words(&[Some(A::Archive), Some(A::Star(false)), Some(A::Archive)]), "Typing? These keys marked 2 emails done and took the star off 1 email. Press / to search or C to write.");
        assert_eq!(typed_words(&[Some(A::Trash), None, Some(A::Read(false))]), "Typing? These keys deleted 1 email, marked 1 email unread and changed 1 thing more. Press / to search or C to write.");
        assert_eq!(typed_words(&[None, None]), "Typing? These keys changed 2 things. Press / to search or C to write.");
        assert_eq!((took_back(1), took_back(4)), ("Took back 1 change".into(), "Took back 4 changes".into()));
    }

    #[test]
    fn who_a_reply_leaves_out_is_named_or_counted() {
        let of = |names: &[&str]| left_out(&names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>());
        assert_eq!(of(&["David Park"]), "David Park won't get this.");
        assert_eq!(of(&["David Park", "Hana Sato"]), "David Park and Hana Sato won't get this.");
        assert_eq!(of(&["x"; 3]), "3 others won't get this.");
        assert_eq!(of(&["x"; 1204]), "1,204 others won't get this.");
        assert_eq!(of(&[]), "");
    }

    #[test]
    fn a_reply_is_offered_where_somebody_reads_it() {
        use crate::mail::machine::unread_address as unread;
        for a in ["no-reply@shop.example", "noreply@shop.example", "do_not_reply@bank.example", "MAILER-DAEMON@mail.example", "shipping-noreply+77@parcel.example"] {
            assert!(unread(a), "{a}");
        }
        for a in ["billing@studio.example", "orders@shop.example", "ana.ruiz@postbox.example", "nora.eply@post.example"] {
            assert!(!unread(a), "{a}");
        }
    }

    /// A key that was refused, an AI that can't be reached, one that says nothing and a computer
    /// that's offline are four different things to do.
    #[test]
    fn a_failed_draft_says_what_to_do() {
        let said: std::collections::BTreeSet<&str> = [("auth", false), ("offline", false), ("offline", true), ("provider", false)].into_iter().map(|(reason, offline)| draft_problem(reason, offline)).collect();
        assert_eq!(said.len(), 4);
        assert!(draft_problem("auth", false).contains("key") && draft_problem("auth", false).contains("Settings"));
        assert!(draft_problem("offline", true).starts_with("You're offline"));
        // Being offline doesn't hide a refused key.
        assert_eq!(draft_problem("auth", true), draft_problem("auth", false));
    }
}
