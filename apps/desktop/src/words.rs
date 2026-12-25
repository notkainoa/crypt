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
    let template = match (t.kind, next.is_some()) {
        _ if unreachable && next.is_some() => "Can't reach {server} since {since} · trying again at {time}",
        _ if unreachable => "Can't reach {server} since {since}",
        (TroubleKind::Offline, false) => "Offline since {since}",
        (TroubleKind::Offline, true) => "Offline since {since} · trying again at {time}",
        (TroubleKind::SignIn, _) => "Needs to be signed in again",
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

/// What an account's server is called in a sentence: "Gmail", or "the server".
pub fn server_of(a: &inbox_api::Account) -> &'static str {
    if a.info.kind == "google" { "Gmail" } else { "the server" }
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
        ("signIn", _) => "Couldn't send · sign in to this account again in Settings › Accounts",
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
pub const DRAFT_SENT_ELSEWHERE: &str = "This message was sent elsewhere, so it can't be sent again here.";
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
pub const SENDER_REFUSED: &str = "The server doesn't let this account send from that address. Choose another From.";
pub const SENDER_REFUSED_ONE: &str = "The server doesn't let this account send from its address. Ask whoever runs the server why.";

/// Round 18. The engine couldn't make a draft (a reply's original gone, the account without its
/// address): nothing the person wrote is wrong.
pub const NOT_BEGUN: &str = "This message couldn't be started. Try again.";

/// Round 18. An invitation's answer in its hold: the notice says what it is, with Undo.
pub fn answer_held(p: &crate::mail::invite::Partstat) -> &'static str {
    use crate::mail::invite::Partstat as P;
    match p {
        P::Declined => "Declined",
        P::Tentative => "Answered maybe",
        _ => "Accepted",
    }
}

/// Round 17. A sent message looks like this one but nothing proves it is (the engine's
/// MaybeSentElsewhere): the person decides, with Send anyway and Edit beside it.
pub const MAYBE_SENT: &str = "This may already have been sent elsewhere: a sent message has the same subject and recipients.";

/// The account's copy was sent elsewhere: the composer closes on it (round 15).
pub const SENT_ELSEWHERE: &str = "This was already sent elsewhere.";
/// … and what was written here after that is kept as a new draft.
pub const SENT_ELSEWHERE_KEPT: &str = "This was already sent elsewhere. What you wrote here after that is in Drafts.";
pub const DRAFT_KEPT_OTHER: &str = "Kept this one. The other version is in Drafts.";
pub const DRAFT_OTHER_MISSING: &str = "The other version isn't here yet. Try again in a moment.";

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
    if w.contains("from's name") {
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
/// What setting a reminder says: "Reminder set for 8:00 AM tomorrow" (Superhuman's "Reminder set").
pub fn reminder_set(when: &str) -> String {
    fill("Reminder set for {when}", &[("when", when)])
}
pub const TOMORROW: &str = "Tomorrow";
/// When a conversation waiting in Reminders comes back: "Comes back 8:00 AM Saturday".
pub fn comes_back(when: &str) -> String {
    fill("Comes back {when}", &[("when", when)])
}
/// The inbox's first split, or the whole inbox, emptied.
pub const INBOX_ZERO: &str = "Inbox zero";
pub const UNARCHIVE: &str = "Move back to inbox";
pub const REMIND: &str = "Remind me";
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
/// Undo on a message in its hold, until its draft is back (S5).
pub const UNDOING: &str = "Undoing…";
pub const UNDONE: &str = "Undone";
/// A suggested recipient with the name of someone the person writes to at another address,
/// never written to itself: the impostor guard's `Name` sign, where it's offered (W7).
pub const NOT_USUAL_ADDRESS: &str = "not the address you write to";
pub const TARGET_GONE: &str = "That conversation isn't here any more.";
pub const REMIND_INBOX: &str = "Reminders are for mail in an inbox.";
#[cfg(target_os = "macos")]
pub const IN_TRASH: &str = "It's in Trash. ⇧E moves it to Inbox.";
#[cfg(not(target_os = "macos"))]
pub const IN_TRASH: &str = "It's in Trash. Shift+E moves it to Inbox.";
pub const NO_SPAM: &str = "This account has no Spam folder.";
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

/// Said in the sidebar's foot while damage to the mail on this Mac waits for a restart to repair it.
// Adding an account: each step's one sentence, its button and its links.
/// The address step's first line for a new person: where their mail and sign-ins stay.
pub const FIRST_WORDS: &str = "Your mail and sign-ins stay on this Mac; there's no Aplos Mail account.";
/// The address step's link to Crypt's privacy page.
pub const PRIVACY: &str = "Privacy";
/// Crypt's privacy page.
pub const PRIVACY_URL: &str = "https://anoma.ly/crypt/privacy/";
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
/// Under Google's link: what to name it there, and what to bring back (16 letters, shown in four
/// groups; the spaces are left out as it's used).
pub const GOOGLE_NAME_IT: &str = "Name it Aplos Mail, then paste the 16 letters here.";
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
pub const YOURE_OFFLINE: &str = "You're offline.";
pub const NO_SERVER_FOUND: &str = "Couldn't find the mail server for {domain}.";
/// The address step's line when a typed domain is one letter from a provider's own: almost always a typo.
pub fn did_you_mean(domain: &str) -> String {
    fill("Did you mean {domain}?", &[("domain", domain)])
}
/// The address step's link that takes a provider's own domain instead.
pub fn use_domain(domain: &str) -> String {
    fill("Use {domain}", &[("domain", domain)])
}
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
pub const PASSWORD_REFUSED: &str = "That password wasn't accepted.";
/// The same where the provider takes an app password: the usual one is the likely mistake.
pub const PASSWORD_REFUSED_APP: &str = "That password wasn't accepted: it takes an app password, not your usual one.";
/// Why a mail server couldn't be used, where the engine worked it out (its worker/diagnose.rs),
/// and what to look at. None for any other reason.
pub fn server_problem(reason: &str, host: &str) -> Option<String> {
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
        "msImapRefused" => ("Your administrator has to turn on other mail apps for this mailbox.", &[]),
        "msNoBuiltInClient" => ("Aplos Mail can't sign in to Microsoft by itself yet.", &[]),
        "msClientInvalid" => ("Microsoft doesn't know this application ID.", &[Entra]),
        "msNoAddress" | "msNoRefreshToken" | "msRefused" => ("Microsoft's answer couldn't be read.", &[]),
        _ => return None,
    })
}

/// SMTP AUTH turned off for the tenant or mailbox (SendFailure::SubmissionDisabled): reading
/// works, sending needs an administrator.
pub const MS_SMTP_OFF: &str = "Your organization has turned off sending from apps for this mailbox. Reading still works. An administrator allows sending from apps for it in the Microsoft 365 admin center, under the user's Mail settings (Manage email apps).";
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

pub const RECONNECTING: &str = "Reconnecting…";
pub const CONNECTING: &str = "Opening your mail…";
pub const SERVICE_REFUSED: &str = concat!("Aplos Mail can't reach its mail. Quit Aplos Mail", mac!(on), " and open it again.");
pub const REMOTE_ACCESS: &str = "Remote access";
pub const REMOTE_FACT: &str = "Anyone with the password or a connected device can read and send your mail.";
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
pub const CONNECT_DEVICE: &str = "Connect a device";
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
pub const ADD_A_MAC_HOW: &str = "On the other Mac, open Settings › Servers › Join another Mac and paste it.";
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
        "in_another" => "This Mac is already with other Macs. Remove them here to join this one.",
        "problem" => "An account here is in the way. Look at the accounts again, then join.",
        "unsent_work" => "An account here has drafts, unsent mail or changes. Send or discard them first.",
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
pub const OTHER_MAC: &str = "your other Mac";

/// A change to all of a mailbox refused by a copy more than a minute behind the Mac that fetches it
/// (the engine's notInStep). `on`: the Mac the app reads through, when it isn't this one.
pub fn catching_up(on: Option<&str>, lead: &str) -> String {
    match on {
        None => fill("This Mac is still catching up with {mac}. Try again in a moment.", &[("mac", lead)]),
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
        'e' => "There's no Archive here.",
        '!' => "There's no Spam here.",
        '#' => "There's no Trash here.",
        _ => return None,
    })
}

// Settings › OpenCode: what leaves this Mac, and how it stands (the model and the free tier's
// end are values, not words).
pub const OPENCODE: &str = "OpenCode";
pub const OPENCODE_NOT_RUNNING: &str = "OpenCode isn't running on this Mac.";
pub const OPENCODE_OTHER: &str = "Use another server…";
pub fn opencode_sorting(model: &str) -> String {
    fill("Sorting new mail with {model}", &[("model", model)])
}
pub fn opencode_limit(time: &str) -> String {
    fill("Free limit reached, resumes at {time}", &[("time", time)])
}
/// Why connecting to an OpenCode server didn't work, in one sentence.
pub fn opencode_problem(problem: inbox_api::OpenCodeProblem) -> &'static str {
    match problem {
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
pub const WRITE_DRAFT: &str = "Draft with OpenCode";
pub const WRITE_ASK: &str = "Ask OpenCode for a change";
pub const WRITE_SAY: &str = "Tell OpenCode what to say";
pub const WRITING: &str = "Writing…";
pub const WRITE_CONNECT: &str = "Connect…";
pub const TRY_AGAIN: &str = "Try again";
pub const ACCOUNT_OFF: &str = "AI is off for this account. You can turn it on in Settings › AI.";
pub fn write_problem(problem: inbox_api::WriteProblem, until: Option<&str>) -> String {
    match (problem, until) {
        (inbox_api::WriteProblem::Off, _) => "OpenCode isn't connected.".to_owned(),
        (inbox_api::WriteProblem::Away, _) => "OpenCode didn't answer.".to_owned(),
        (inbox_api::WriteProblem::Limit, Some(time)) => fill("OpenCode's model is at its limit until {time}.", &[("time", time)]),
        (inbox_api::WriteProblem::Limit, None) => "OpenCode's model is at its limit for now.".to_owned(),
        (inbox_api::WriteProblem::AccountOff, _) => ACCOUNT_OFF.to_owned(),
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
pub const SETTINGS_ADVANCED: &str = "Settings: Advanced";
pub const SETTINGS_SNIPPETS: &str = "Settings: Snippets";
/// Settings › General: this Mac's notifications, badge, login and email links.
pub const GENERAL: &str = "General";
/// Settings › OpenCode, the one sentence: what goes out while it's connected.
pub const OPENCODE_GOES: &str = "While it's connected, parts of your mail go through OpenCode to its models.";
/// The menu of OpenCode's models: the one new mail is sorted with.
pub const OPENCODE_SORTS_WITH: &str = "Sorting new mail with";
pub const AGENTS_NOTE: &str = "Agents on this Mac can search, read, organize and draft your mail.";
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
pub const ACCESS_SPLITS: &str = "Inbox splits";
pub const ACCESS_SPLITS_NOTE: &str = "With a split unchecked, mail outside the inbox is hidden from this agent too.";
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
/// Help's item and ⌘K's: a new message to the team.
pub const SEND_FEEDBACK: &str = "Send feedback";
/// ⌘K's and Settings': a new GitHub issue, prefilled, in the browser. Help's says where.
pub const REPORT_ISSUE: &str = "Report an issue";
pub const REPORT_ISSUE_ON_GITHUB: &str = "Report an issue on GitHub";
