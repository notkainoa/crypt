//! The first run's pages as named stills (`inbox --scene onboard-gmail-why`): each sets the add
//! account form and the scene's `Onboard` fields on the demo profile; nothing reaches an engine
//! or a provider. The addresses are made up.

use inbox_core::PresetId;
use rune::TextEdit;

use super::{Check, Intro, Provider, Stage, Sync};
use crate::app::App;
use crate::mail::Event;

type Scene = (&'static str, fn(&mut App));

const GMAIL: &str = "demo.user@gmail.example";
const WORKSPACE: &str = "demo@studio.example";
const OUTLOOK: &str = "demo.user@outlook.example";
const WORK: &str = "demo@work.example";
/// Only the masked length matters in these scenes. Digits cannot be a Google app password.
const DEMO_CODE: &str = "0000 0000 0000 0000";

/// The first run shown on `stage` for `address` (its provider as given), on the demo profile:
/// the page a still, the intro done, and the form holding the address.
fn at<'a>(s: &'a mut App, stage: Stage, provider: Option<Provider>, address: &str) -> &'a mut App {
    s.step(Event::SetPreset(PresetId::Column));
    s.step(Event::DismissNotice);
    let o = &mut s.onboard;
    o.shown = true;
    o.scene = true;
    o.intro = Intro::Done;
    o.stage = stage;
    o.provider = provider;
    o.look = provider.map(Provider::look);
    o.address = address.to_owned();
    s.accounts.form.address = TextEdit::new(address);
    s
}

/// The make step's pasted code (the form's secure password field), and the check a still shows
/// for it (None: the form's own).
fn code(s: &mut App, text: &str, check: Option<Check>) {
    s.accounts.form.password = TextEdit::new(text).secure();
    s.onboard.scene_check = check;
}

/// An account just added whose server names other addresses: the form's last step.
pub(crate) fn asking(s: &mut App) {
    let found = [("demo@fieldnote.example", 142, 58), ("hello@fieldnote.example", 31, 44), ("demo@postbox.example", 9, 12), ("orders@postbox.example", 0, 17)];
    let account = s.mail.directory().accounts.first().map(|a| a.info.id.clone()).unwrap_or_default();
    s.accounts.asking = Some(crate::accounts::Asking { account: account.clone(), since: rune::time::Instant::now(), shown: true, icloud: true });
    s.accounts.own = crate::accounts::OwnAddresses {
        account,
        suggested: found.iter().map(|(address, sent, received)| inbox_api::mail::SuggestedAddress { address: (*address).into(), name: String::new(), sent: *sent, received: *received }).map(|s| crate::accounts::Offered::found(s, true)).collect(),
        ..Default::default()
    };
    s.accounts.revision += 1;
}

pub const SCENES: &[Scene] = &[
    ("onboard-own-addresses", |s| {
        at(s, Stage::Other, None, "demo.user@icloud.example");
        asking(s);
    }),
    // Shared: the welcome, the demo mail, and the first inbox with the download in its band (round 2:
    // no page waits for it).
    ("onboard-welcome", |s| {
        at(s, Stage::Welcome, None, "").accounts.form.address.focused = true;
    }),
    ("onboard-welcome-offline", |s| {
        at(s, Stage::Welcome, Some(Provider::Gmail), GMAIL).onboard.scene_problem = Some(crate::words::YOURE_OFFLINE.to_owned());
    }),
    // An address one letter from a provider's: asked about before anything is looked up.
    ("onboard-welcome-typo", |s| {
        at(s, Stage::Welcome, None, "nora@gmial.com").accounts.form.typo = Some("gmail.com");
    }),
    ("onboard-demo", |s| {
        s.step(Event::SetPreset(PresetId::Column));
        s.step(Event::DismissNotice);
        s.onboard.demo = true;
    }),
    ("onboard-inbox", |s| {
        s.step(Event::SetPreset(PresetId::Column));
        s.step(Event::DismissNotice);
        s.coach = Some(crate::coach::Coach::new());
        s.onboard.backfill = Some(Sync { messages: 1_240, of_about: Some(18_300), eta_secs: Some(540) });
    }),
    // Outlook.com's count over IMAP before its size is known: the count alone, no line.
    ("onboard-inbox-outlook", |s| {
        s.step(Event::SetPreset(PresetId::Column));
        s.step(Event::DismissNotice);
        s.coach = Some(crate::coach::Coach::new());
        s.onboard.backfill = Some(Sync { messages: 312, of_about: None, eta_secs: None });
    }),
    // Gmail.
    ("onboard-gmail-address", |s| {
        at(s, Stage::Welcome, Some(Provider::Gmail), GMAIL);
    }),
    ("onboard-gmail-why", |s| {
        at(s, Stage::GmailWhy, Some(Provider::Gmail), GMAIL);
    }),
    ("onboard-gmail-make", |s| {
        at(s, Stage::GmailMake, Some(Provider::Gmail), GMAIL).accounts.form.password.focused = true;
    }),
    ("onboard-gmail-partial", |s| {
        code(at(s, Stage::GmailMake, Some(Provider::Gmail), GMAIL), &DEMO_CODE[..14], None);
        s.accounts.form.password.focused = true;
    }),
    ("onboard-gmail-help", |s| {
        at(s, Stage::GmailMake, Some(Provider::Gmail), GMAIL).onboard.help_open = true;
    }),
    ("onboard-gmail-checking", |s| {
        code(at(s, Stage::GmailMake, Some(Provider::Gmail), GMAIL), DEMO_CODE, Some(Check::Checking));
        s.onboard.fill = 0.55;
    }),
    ("onboard-gmail-accepted", |s| {
        code(at(s, Stage::GmailMake, Some(Provider::Gmail), GMAIL), DEMO_CODE, Some(Check::Accepted));
        s.onboard.fill = 1.0;
    }),
    ("onboard-gmail-refused", |s| {
        code(at(s, Stage::GmailMake, Some(Provider::Gmail), GMAIL), DEMO_CODE, Some(Check::Refused));
    }),
    ("onboard-gmail-two-step", |s| {
        at(s, Stage::GmailUnavailable, Some(Provider::Gmail), GMAIL);
    }),
    // The person's own Google client (round 3).
    ("onboard-own-client", |s| {
        at(s, Stage::OwnClient, Some(Provider::Gmail), GMAIL);
    }),
    ("onboard-own-client-added", |s| {
        at(s, Stage::OwnClient, Some(Provider::Gmail), GMAIL).onboard.scene_client = Some("418275903164-9q2kd7c1v8a6nb4lr0t5xe3hmw.apps.googleusercontent.com".to_owned());
    }),
    ("onboard-own-browser", |s| {
        at(s, Stage::OwnBrowser, Some(Provider::Gmail), GMAIL).onboard.scene_client = Some("418275903164-9q2kd7c1v8a6nb4lr0t5xe3hmw.apps.googleusercontent.com".to_owned());
    }),
    // Google Workspace.
    ("onboard-workspace-address", |s| {
        at(s, Stage::Welcome, Some(Provider::Workspace), WORKSPACE);
    }),
    ("onboard-workspace-why", |s| {
        at(s, Stage::GmailWhy, Some(Provider::Workspace), WORKSPACE);
    }),
    ("onboard-workspace-admin", |s| {
        at(s, Stage::WorkspaceAdmin, Some(Provider::Workspace), WORKSPACE);
    }),
    // Outlook.com and Microsoft 365.
    ("onboard-outlook-address", |s| {
        at(s, Stage::Welcome, Some(Provider::Outlook), OUTLOOK).onboard.scene_ms_ready = Some(true);
    }),
    ("onboard-outlook-not-yet", |s| {
        at(s, Stage::Welcome, Some(Provider::Outlook), OUTLOOK).onboard.scene_ms_ready = Some(false);
    }),
    ("onboard-outlook-why", |s| {
        at(s, Stage::MicrosoftWhy, Some(Provider::Outlook), OUTLOOK).onboard.scene_ms_ready = Some(true);
    }),
    ("onboard-outlook-browser", |s| {
        at(s, Stage::Browser, Some(Provider::Outlook), OUTLOOK).onboard.scene_ms_ready = Some(true);
    }),
    ("onboard-outlook-imap-off", |s| {
        at(s, Stage::OutlookImapOff, Some(Provider::Outlook), OUTLOOK).onboard.scene_ms_ready = Some(true);
    }),
    ("onboard-outlook-paste", |s| {
        at(s, Stage::Browser, Some(Provider::Outlook), OUTLOOK).onboard.scene_ms_ready = Some(true);
        s.accounts.form.status = crate::accounts::Status::Paste;
        s.accounts.form.redirect.focused = true;
    }),
    ("onboard-work-address", |s| {
        at(s, Stage::Welcome, Some(Provider::Microsoft365), WORK);
    }),
    ("onboard-work-later", |s| {
        at(s, Stage::WorkLater, Some(Provider::Microsoft365), WORK);
    }),
];
