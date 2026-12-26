//! Every word the first run's pages say, and nothing else. Each fact is one Crypt's code or a
//! provider's own help pages state; the source is named beside it. Crypt's own sentences that
//! already exist in `crate::words` are used from there, not copied.

// The welcome.

pub const NAME: &str = "Aplos Mail";
/// What it is, in one line.
pub const WHAT: &str = concat!("A mail app that keeps your mail on ", mac!(), ".");
/// Local-first: the engine on this Mac talks to the provider's own servers (IMAP, SMTP, Gmail's
/// API, Microsoft's sign-in); there's no account of ours (crate::words::FIRST_WORDS). It has to be
/// true by itself: there is no privacy page of Aplos Mail's own to link to.
pub const HOW: &str = "It connects to your mail provider directly. There's no Aplos Mail account, and no Aplos Mail server in between.";
pub const ADDRESS: &str = "Email address";
pub const CONTINUE: &str = "Continue";
/// Offered only where the demo can be started (scenes: a release build can't open the demo from
/// the first run; see onboard::Onboard::demo_offered).
pub const DEMO: &str = "Try with demo mail";

/// The welcome's line once Crypt knows whose mail the address is (one line, 64 characters at
/// most, as the address step's line is).
pub const GMAIL_SEEN: &str = "Gmail connects with an app password you make at Google.";
pub const WORKSPACE_SEEN: &str = "Google Workspace connects with an app password.";
/// Microsoft's consent (crate::words::provider_asks, shorter).
pub const OUTLOOK_SEEN: &str = "Microsoft will ask you to sign in and allow Aplos Mail.";
/// crate::words::MS_NOT_READY_SHORT and MS_WORK_SHORT, shortened to the line's room.
pub const OUTLOOK_NOT_YET: &str = "This beta can't sign in to Outlook or Hotmail yet.";
/// This build adds personal Microsoft accounts only (tenant "consumers": source-gmail microsoft.rs's
/// built-in registration); work and school accounts need their organization's registration.
pub const WORK_SEEN: &str = crate::words::MS_WORK_SHORT;
pub const USE_ANOTHER: &str = "Use another address";
/// Back to the address, from the line at a step's top.
pub const CHANGE: &str = "Change";
pub fn continue_with(provider: &str) -> String {
    format!("Continue with {provider}")
}

// Gmail and Google Workspace: app passwords only (Ryan, 2026-12-03); why one, in what it is and
// how Crypt connects.

pub const GMAIL_WHY_TITLE: &str = "Connect Gmail with an app password";
pub const WORKSPACE_WHY_TITLE: &str = "Connect with an app password";
/// "To create an app password, you need 2-Step Verification on your Google Account." (ibid.)
pub const GMAIL_NEEDS: &str = "You'll need 2‑Step Verification turned on.";
/// Work or school accounts may not have the option (ibid.: "You're logged into a work, school, or
/// another organization account").
pub const WORKSPACE_NEEDS: &str = "You'll need 2‑Step Verification turned on, and your admin may need to allow app passwords.";
/// An app password: "a 16-digit passcode" Google makes for an app; entered once per app; works
/// until removed (or the Google password changes); removable any time (Google Account Help, "Sign
/// in with app passwords"). The code Google shows is 16 letters, so "characters". "Secure": it
/// isn't the Google password, it's kept in the macOS keychain (inbox-store plan.rs) and it goes
/// to Gmail only over TLS (imap.gmail.com:993, smtp.gmail.com:465, inbox_api::providers "gmail").
pub const WHY_LEAD: &str = "An app password is a secure, long-term way to connect: a 16‑character code Google makes for Aplos Mail.";
/// Gmail by an app password is IMAP and SMTP from this Mac to Google's servers (accounts.rs
/// from_engine, the "gmail" record); IMAP is the Internet's standard mail access protocol (RFC 9051).
pub const WHY_BODY: &str = concat!("Aplos Mail uses it to connect ", mac!(), " straight to Gmail over IMAP, the standard mail protocol, with no server in between. It stays in ", mac!(keychain), ", and you can remove it at Google any time.");
/// The why step's button: on to making one.
pub const MAKE_ONE: &str = "Make an app password";
/// Its other choice (round 3, Ryan): a Google OAuth client of the person's own, as Settings'
/// "Use your own Google client" has it (crate::clients). Named as the page it opens is, and as
/// advanced: most people have no client, and this stands beside the step they do need.
pub const OWN_CHOICE: &str = "Advanced: use your own Google client";

// Gmail with the person's own Google client (round 3): the steps in Google Cloud, the file.

pub const OWN_TITLE: &str = "Use your own Google client";
/// Crypt signs Gmail in with a person's own Desktop app client (crate::clients, GoogleInput with
/// its configuration; the engine's PKCE loopback flow).
pub const OWN_LEAD: &str = "Aplos Mail can sign in with an OAuth client from your own Google Cloud project. In Google Cloud:";
/// Google Workspace guides, "Create access credentials" (OAuth client ID, application type Desktop
/// app) and "Configure the OAuth consent screen" (Google Auth platform: Branding, Audience, Data
/// Access; user type Internal or External; test users); the Gmail API's library page; Crypt's
/// client checks (crate::words::client_problem: apiNotEnabled, notTestUser, scopeNotAllowed).
pub const OWN_STEPS: [(&str, &str, Option<&str>); 4] = [
    ("Create a project", "https://console.cloud.google.com/projectcreate", None),
    ("Turn on the Gmail API", "https://console.cloud.google.com/apis/library/gmail.googleapis.com", None),
    ("Set up Google Auth", "https://console.cloud.google.com/auth/overview", Some("Choose External and add yourself as a test user (Internal for a Workspace account), then add the gmail.modify scope.")),
    ("Create a Desktop app client", crate::clients::CONSOLE, Some("Download its JSON file.")),
];
pub const OWN_LAST: &str = "Drop the file below.";
/// "A Google Cloud Platform project with an OAuth consent screen configured for an external user
/// type and a publishing status of 'Testing' is issued a refresh token expiring in 7 days"
/// (Google for Developers, "Using OAuth 2.0 to Access Google APIs", Refresh token expiration).
pub const OWN_NOTE: &str = "While it's in Testing, Google signs you out after 7 days. An Internal app stays signed in.";
/// The downloaded file (crate::words::CLIENT_FILE_NOT names it client_secret….json).
pub const DROP_HERE: &str = "Drop client_secret….json here";
pub const CHOOSE_FILE: &str = "Choose file…";
pub const CLIENT_ADDED: &str = "Client added";
/// Google shows apps it hasn't verified a warning first (Google for Developers, "Choose Gmail
/// API scopes"); the person's own client is one.
pub const OWN_BROWSER: &str = "Google warns that it hasn't verified the app. It's your own client, so choose Continue. Aplos Mail finishes by itself when you're back.";

// Making it at Google, and pasting it here.

pub const MAKE_TITLE: &str = "Make the app password";
/// Round 2: the steps, the first of them the link to Google's page (myaccount.google.com/apppasswords,
/// inbox_api::GOOGLE_APP_PASSWORDS), whose page asks for an app name and has a Create button.
pub const MAKE_LINK: &str = "Open Google's app-password page";
pub const MAKE_REST: [&str; 2] = ["Sign in if Google asks, name it Aplos Mail, then choose Create.", "Copy the 16‑character code and paste it below."];
/// One line, as the hint it takes the place of (nothing moves).
pub const REFUSED_LINE: &str = "Google didn't accept that code. Make a new one and paste it.";
/// The Connect button, as it tries the code with Gmail's servers and once they took it.
pub const CONNECTING: &str = "Connecting…";
pub const CONNECTED: &str = "Connected";
/// Help under the make step, and what it opens in its own row.
pub const HELP: &str = "Help";
pub const HELP_UNAVAILABLE: &str = "Not available at Google?";
pub const HELP_WHY: &str = "Why an app password?";
pub const PASTE: &str = "Paste the app password";
/// Crypt drops the spaces between Google's four groups (accounts::password_letters).
pub const PASTE_HINT: &str = "Paste it as Google shows it. Spaces are fine.";
pub fn of_sixteen(n: usize) -> String {
    format!("{n} of 16")
}
pub const SIXTEEN: &str = "16 characters";
/// More than an app password has: the usual password, most likely.
pub const TOO_LONG: &str = "An app password has 16 characters. Your usual Google password doesn't work here.";
pub const CONNECT: &str = "Connect";

// Google says app passwords aren't available.

pub const TWO_STEP_TITLE: &str = "Turn on 2‑Step Verification first";
/// "App passwords can only be used with accounts that have 2-Step Verification turned on."
/// (Google Account Help, "Sign in with app passwords").
pub const TWO_STEP: &str = "Google makes app passwords only for accounts with 2‑Step Verification on. Turn it on, then come back and make the app password.";
/// Its page: myaccount.google.com/signinoptions/two-step-verification (Google Account Help, "Turn
/// on 2-Step Verification").
pub const OPEN_TWO_STEP: &str = "Open 2‑Step Verification";
pub const TWO_STEP_URL: &str = "https://myaccount.google.com/signinoptions/two-step-verification";
/// "set up only for security keys" and "Advanced Protection" (Google Account Help, "Sign in with
/// app passwords").
pub const ALREADY_ON: &str = "Already on? Google doesn't offer app passwords when 2‑Step Verification uses only security keys, or with Advanced Protection.";
pub const BACK: &str = "Back";

// A Workspace address: its admin decides.

pub const ADMIN_TITLE: &str = "Ask your Google Workspace admin";
/// Organization accounts may not offer app passwords (Google Account Help, "Sign in with app
/// passwords"); admins turn IMAP on and off for users (Google Workspace Admin Help, "Turn POP
/// and IMAP on and off for users").
pub const ADMIN: &str = "At work or school, your admin decides whether you can make app passwords and whether mail apps can reach your Gmail.";
pub const ADMIN_ASK: &str = "If Google's page says app passwords aren't available, ask them to allow both for your account.";

// In the browser.

pub const BROWSER_TITLE: &str = "Finish in your browser";
/// crate::words::waiting_for, Microsoft's.
pub const BROWSER_MICROSOFT: &str = "Sign in to Microsoft and allow Aplos Mail. Aplos Mail finishes by itself when you're back.";
pub const OPEN_AGAIN: &str = "Open again";
pub const CANCEL: &str = "Cancel";

// Outlook.com: why Microsoft's sign-in.

pub const MS_TITLE: &str = "Sign in with Microsoft";
/// Round 2: only what the person does. The sign-in is Microsoft's page in the browser (the engine's
/// PKCE flow with a loopback redirect, source-gmail microsoft.rs), asking for IMAP.AccessAsUser.All
/// and SMTP.Send (read and organize, send), as crate::words::provider_asks says.
pub const MS_OPENS: &str = "This opens Microsoft's sign-in in your browser.";
pub const MS_DO: [&str; 3] = ["Sign in to your Microsoft account.", "Allow Aplos Mail to read, organize and send your mail.", "Come back here. Aplos Mail finishes by itself."];

// Outlook.com turned the connection down: IMAP off.

pub const IMAP_TITLE: &str = "Let mail apps into Outlook.com";
/// "POP & IMAP access is disabled by default"; Settings › Mail › Forwarding and IMAP; "Let
/// devices and apps use IMAP" (Microsoft Support, "POP, IMAP, and SMTP settings for Outlook.com").
pub const IMAP_WHY: &str = "Outlook.com keeps mail apps out until you allow them.";
pub const IMAP_STEPS: [&str; 3] = ["In Outlook.com, open Settings, then Mail, then Forwarding and IMAP.", "Turn on Let devices and apps use IMAP, then Save.", "Come back and try again."];
pub const OPEN_OUTLOOK: &str = "Open Outlook.com";
pub const OUTLOOK_URL: &str = "https://outlook.live.com/mail/";
pub const TRY_AGAIN: &str = "Try again";

// Work and school (Microsoft 365): not yet. A Microsoft address that isn't a personal one
// (crate::microsoft::personal) is a work or school account: Microsoft 365 by its domain's MX
// (*.mail.protection.outlook.com, source-gmail discover.rs). The first run signs in personal
// accounts only (tenant "consumers"); Settings › Accounts has the way for the others, an app
// registration of the organization's own (crate::words::MS_WORK).

pub const WORK_LATER_TITLE: &str = "Work accounts need your IT team";
/// Why no password would do either ("Basic authentication is now disabled in all tenants",
/// Microsoft Learn), so nobody goes looking for one.
pub const WORK_LATER: &str = "Microsoft 365 lets mail apps in only through Microsoft's own sign-in, not with a password or an app password. For that, Aplos Mail needs an app registration from your organization's IT team. Once you have one, add this account in Settings › Accounts.";
/// `ready`: this build signs personal Microsoft addresses in.
pub fn work_later_other(ready: bool) -> &'static str {
    if ready { "Until then, start with another address, like a personal Gmail or Outlook.com one." } else { "Until then, start with another address, like a personal Gmail, iCloud or Fastmail one." }
}

// A browser that can't hand the sign-in back (the form's Paste): crate::words::PASTE_LINE.

pub const PASTE_TITLE: &str = "Paste the address";
pub const PASTE_FIELD: &str = "The address your browser ended on";

// The first download's time left (the band line's tooltip).

/// The time left as the sidebar's foot says it (mail::dir::eta_short: "about 10 min"), as a
/// sentence.
pub fn left(eta: &str) -> String {
    let mut c = eta.chars();
    let first = c.next().map(|f| f.to_uppercase().collect::<String>()).unwrap_or_default();
    format!("{first}{} left.", c.as_str())
}

// The inbox's band while the first download goes on (round 2: no screen waits for it).

/// The engine's counts (mail::dir::downloaded: "N of about M downloaded", "N downloaded so far").
pub fn downloading(n: &str, all: Option<&str>) -> String {
    match all {
        Some(all) => format!("Downloading · {n} of about {all}"),
        None => format!("Downloading · {n} so far"),
    }
}

// The demo mail's band.

pub const DEMO_MAIL: &str = "Demo mail";
pub const ADD_YOURS: &str = "Add your mail";