//! The first run (onboarding v2, approved in round 3): a short welcome, then a path made for the
//! person's provider, then straight into the inbox while older mail downloads behind it.
//!
//! - Gmail and Google Workspace: an app password, checked with Gmail's servers as it's pasted
//!   (the add account form's PrepareImap and AddPrepared), or the person's own Google client and
//!   Google's sign-in in the browser (the form's AddGoogleClient, then its sign-in).
//! - Outlook.com, Hotmail and Live (personal accounts only): Microsoft's sign-in in the browser
//!   with the registration this build carries; a build with none says so on the welcome.
//! - Microsoft 365 (work or school): not yet, said calmly, with another address to use.
//! - Every other provider: the add account form's own steps, on this page.
//!
//! The pages are a view of the add account form (`App::accounts.form`, the same state the Add
//! account sheet uses) and drive it with its own actions (`App::account`): nothing here talks to
//! the engine directly. `Onboard` holds only what the form doesn't: which page shows, Help, the
//! intro's beats, the Connect button's fill, and the hand-off into the inbox.
//!
//! Files: this one (state, routing, the pages' actions and the tick), `words.rs` (all copy),
//! `kit.rs` (the parts every page is made of), `shared.rs` (the welcome and the other providers'
//! page), `gmail.rs`, `outlook.rs`, `scenes.rs` (named stills for headless checks), and `setup/`
//! (what comes between Connected and the inbox).

pub mod kit;
pub mod scenes;
pub mod setup;
pub mod words;

mod gmail;
mod outlook;
mod shared;

use inbox_api::Fault;
use rune::{El, Tx};
use rune_kit::Kit;

use crate::accounts::{Action, Field, Form, Look, Provider as FormProvider, Status, Step};
use crate::app::App;
use crate::host::Host as _;
use crate::shell::Chrome;

/// Whose mail the address is, for the providers the first run has pages of its own for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    /// gmail.com and googlemail.com.
    Gmail,
    /// A domain of its own whose mail is Google's.
    Workspace,
    /// outlook.com, hotmail.com, live.com and msn.com (and their country forms).
    Outlook,
    /// A domain of its own whose mail is Microsoft 365's (work or school).
    Microsoft365,
}

impl Provider {
    /// Its id in `inbox_api::providers` (the logo, the colour and the name come from there).
    pub fn id(self) -> &'static str {
        match self {
            Provider::Gmail => "gmail",
            Provider::Workspace => "google-workspace",
            Provider::Outlook => "microsoft-outlook",
            Provider::Microsoft365 => "microsoft-365",
        }
    }

    /// What the steps call it.
    pub fn name(self) -> &'static str {
        match self {
            Provider::Gmail => "Gmail",
            Provider::Workspace => "Google Workspace",
            Provider::Outlook => "Outlook.com",
            Provider::Microsoft365 => "Microsoft 365",
        }
    }

    /// The look the existing marks take (`parts::mark::look_mark`).
    pub fn look(self) -> Look {
        Look { id: self.id().to_owned(), name: self.name().to_owned() }
    }

    /// The provider of a look the form recognised (`Form::look`): by its id ("gmail",
    /// "google-workspace", "microsoft-outlook", "microsoft-365"); a Microsoft look for an address
    /// `crate::microsoft::personal` calls personal is Outlook whatever its id. Any other look (iCloud,
    /// Fastmail, …) or none: None. W1.
    pub fn of(look: Option<&Look>, address: &str) -> Option<Provider> {
        let look = look?;
        match look.id.as_str() {
            "gmail" => Some(Provider::Gmail),
            "google-workspace" => Some(Provider::Workspace),
            // A domain of its own hosted by Microsoft looks the same as Outlook.com: the address
            // says which it is.
            "microsoft-outlook" | "microsoft-365" if crate::microsoft::personal(address) => Some(Provider::Outlook),
            "microsoft-outlook" | "microsoft-365" => Some(Provider::Microsoft365),
            _ => None,
        }
    }
}

/// Which page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The name, what Crypt is, the address and Continue; with a recognised provider, its logo
    /// and line. Also where a build with no Microsoft registration says so (Outlook.com), and
    /// where Continue's failure is said (offline, no IMAP at this provider).
    Welcome,
    /// Gmail or Workspace: why an app password, or the person's own client.
    GmailWhy,
    /// Making the app password at Google and pasting it here, with the check.
    GmailMake,
    /// Google's page said app passwords aren't available: 2-Step Verification first.
    GmailUnavailable,
    /// A Workspace address whose admin decides.
    WorkspaceAdmin,
    /// The person's own Google client: the steps in Google Cloud and its file.
    OwnClient,
    /// Google's sign-in with that client, in the browser.
    OwnBrowser,
    /// Outlook.com: why Microsoft's sign-in, and what its page asks.
    MicrosoftWhy,
    /// Microsoft's sign-in is in the browser.
    Browser,
    /// Outlook.com refused the connection: IMAP is off in its settings (msImapRefused).
    OutlookImapOff,
    /// A work or school address (Microsoft 365): it needs a registration from IT.
    WorkLater,
    /// Any other provider: the add account form's steps (`parts::accounts::form_on_page`).
    Other,
}

/// The first run's own window: the column with room at its sides for the mail streaming by
/// (`kit::drift`), and taller for the steps with more on them.
pub const WINDOW: (f32, f32) = (920.0, 580.0);
pub const TALL: (f32, f32) = (920.0, 740.0);

impl Stage {
    /// The window this step asks for.
    pub fn window(self) -> (f32, f32) {
        match self {
            Stage::OwnClient | Stage::Other => TALL,
            Stage::Welcome | Stage::GmailWhy | Stage::GmailMake | Stage::GmailUnavailable | Stage::WorkspaceAdmin | Stage::OwnBrowser | Stage::MicrosoftWhy | Stage::Browser | Stage::OutlookImapOff | Stage::WorkLater => WINDOW,
        }
    }
}

/// The app password's field and its check, as the Connect button and the field show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// Nothing pasted yet.
    Empty,
    /// Some characters (spaces left out): this many of 16.
    Partial(usize),
    /// 16 characters: ready to check.
    Ready,
    /// Being tried with Gmail's servers (the form's Testing, then Adding).
    Checking,
    /// Gmail took it and the account is added: Connected.
    Accepted,
    /// Gmail turned it down (Fault::AuthRequired, or its SMTP's: `accounts::outgoing`).
    Refused,
}

/// An account's first download as the engine counts it (`inbox_api::Inventory`): messages here so
/// far, of about how many, and the time left (`BackfillEta::seconds`), where they're known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Sync {
    pub messages: usize,
    pub of_about: Option<usize>,
    pub eta_secs: Option<u64>,
}

/// What the person asked of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// The welcome's Continue: the engine says what the address is (`Action::WaysFirst`: nothing
    /// opens in the browser by itself), and its answer picks the next page (`route`).
    Continue,
    /// "Did you mean gmail.com?": the address with that domain, back in the field.
    FixDomain(&'static str),
    /// The address is right as it is: on with it.
    AddressIsRight,
    /// Back to the welcome with the address kept, to edit it (Change).
    Change,
    /// Back to the welcome with the field emptied (Use another address).
    UseAnother,
    /// The welcome's demo mail (offered only where `View::demo_offered`).
    DemoMail,
    /// Open a page in the browser (Privacy, Google's pages, Google Cloud, Outlook.com).
    Open(&'static str),
    /// "Make an app password": on to the make step.
    MakeOne,
    /// "Advanced: use your own Google client": on to its steps.
    OwnClient,
    /// Choose the client's downloaded file (the open dialog).
    ChooseClientFile,
    /// Help under the make step: its options open in place, or close.
    Help,
    /// Check the pasted app password.
    Connect,
    /// "Not available at Google?".
    Unavailable,
    /// Back one step.
    Back,
    /// Microsoft's sign-in in the browser; on the own-client page, keep the client and go on to
    /// Google's sign-in with it.
    SignIn,
    /// The browser again.
    OpenAgain,
    /// Stop waiting for the browser.
    Cancel,
    /// Try Microsoft's sign-in again (IMAP was off).
    TryAgain,
    /// The address the browser ended on, pasted (a browser that can't hand the sign-in back).
    SubmitRedirect,
}

/// The intro's beats (`Onboard::intro`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intro {
    /// The page alone: what's there on the very first frame doesn't animate in.
    Bare,
    /// The name types in, letter by letter, and the background fades up.
    Name,
    /// The lines, the field and the button rise in under it.
    Done,
}

/// What the first run keeps that the add account form doesn't.
pub struct Onboard {
    /// Its pages are in place of the app: no account of the person's own yet (the directory's
    /// `none()`), or the last step's Connected still showing (`connected_at`). Kept by
    /// `onboard_tick`; a scene sets it.
    pub shown: bool,
    /// The launch found no account on disk (`native::first_run`): the page stands from the first
    /// frame, before the engine's directory says the same, so the app's frame never flashes first.
    pub expected: bool,
    /// A scene's still: the tick leaves everything as the scene set it (no routing, no mirroring
    /// of the form, no fill, no hand-off).
    pub scene: bool,
    /// The account is in, and its setup is on screen (`setup/`), until the inbox is opened from it.
    pub setup: Option<setup::Setup>,
    /// That setup was begun and not finished: kept with the frame, so closing the app halfway
    /// brings it back (`resume_setup`).
    pub unfinished: bool,
    /// An account was added on these pages, and Connected hasn't shown yet.
    pub added_here: bool,
    /// A try-out (`app/trying.rs`): the pages stand over the demo's mail, until the inbox is opened.
    pub trying: bool,
    pub stage: Stage,
    /// The address on its way in, and whose mail it is (any provider's look, for the logo; ours,
    /// for the pages), as the steps show them: mirrored from the form by the tick while it has
    /// them, and kept once the account is added (the form is emptied then, and Connected still
    /// shows them).
    pub address: String,
    pub look: Option<Look>,
    pub provider: Option<Provider>,
    /// Continue went to the engine from the welcome: the page its answer leads to follows, once
    /// the form stops Looking (`route`).
    pub routing: bool,
    /// The make step's Help is open (its options in Help's row).
    pub help_open: bool,
    /// How far the Connect button has filled (0 to 1) while it connects, and the form's phase
    /// it's filling for (Testing, Adding) with since when (the app's clock) and the fill it began
    /// from (a quick test hands over to Adding wherever its fill had got to).
    pub fill: f32,
    pub phase: Option<(Status, f64, f32)>,
    /// The account was added: Connected shows from then (CONNECTED_SECS on the make step, at
    /// once elsewhere), then the inbox arrives.
    pub connected_at: Option<f64>,
    /// The inbox is arriving from the last step (its entrance plays once), since when, and
    /// whether the floating bar has come in yet (it waits for the inbox to land).
    pub arriving: bool,
    pub arrived_at: Option<f64>,
    pub dock_in: bool,
    /// The first run's intro, and since when it began (the app's clock).
    pub intro: Intro,
    pub intro_at: Option<f64>,
    /// The demo mail's band is shown (scenes only: see `View::demo_offered`).
    pub demo: bool,
    /// A scene's word for what the form can't be made to say in a still: the check, the problem
    /// sentence, the client file's ID, whether this build signs Microsoft in, and the download's
    /// numbers in the band. None: the form's and the engine's own.
    pub scene_check: Option<Check>,
    pub scene_problem: Option<String>,
    pub scene_client: Option<String>,
    pub scene_ms_ready: Option<bool>,
    pub backfill: Option<Sync>,
    /// "Try with demo mail" is offered on the welcome (scenes only: this build can't start the demo
    /// from the first run).
    pub demo_offered: bool,
    /// How many letters the code field had: more than one at a time is a paste.
    code_letters: usize,
    /// And what they were, as a number that says nothing of them: a space more is no other code.
    code_was: u64,
    hasher: std::hash::RandomState,
}

/// When the intro's beats begin after the page first shows: the name, then the lines (once its
/// last letter is in place).
pub const NAME_AT: f64 = 0.1;
pub const LINES_AT: f64 = 0.85;

/// How long Connected shows on the make step before the inbox comes.
pub const CONNECTED_SECS: f64 = 0.75;
/// After the inbox arrives: when the floating bar comes in, and the keys' coach.
pub const DOCK_AFTER: f64 = 0.7;
pub const COACH_AFTER: f64 = 1.3;
/// The Connect button's fill: the share each of the form's phases fills, and over how long
/// (eased out), so it keeps moving while the engine works and lands when the account is added.
pub const FILL_TESTING: (f32, f64) = (0.62, 1.4);
pub const FILL_ADDING: (f32, f64) = (0.28, 1.0);

impl Default for Onboard {
    fn default() -> Self {
        Onboard {
            shown: false,
            expected: false,
            scene: false,
            setup: None,
            unfinished: false,
            added_here: false,
            trying: false,
            stage: Stage::Welcome,
            address: String::new(),
            look: None,
            provider: None,
            routing: false,
            help_open: false,
            fill: 0.0,
            phase: None,
            connected_at: None,
            arriving: false,
            arrived_at: None,
            dock_in: false,
            intro: Intro::Bare,
            intro_at: None,
            demo: false,
            scene_check: None,
            scene_problem: None,
            scene_client: None,
            scene_ms_ready: None,
            backfill: None,
            demo_offered: false,
            code_letters: 0,
            code_was: 0,
            hasher: std::hash::RandomState::new(),
        }
    }
}

impl Onboard {
    /// The first run's own pages are up, to the question about an account's addresses: the add account
    /// form is one of them. Over the setup that follows, Settings and the sheets open as over the app.
    pub fn on_its_pages(&self) -> bool {
        self.shown && self.setup.is_none()
    }

    /// The app was closed before its setup was finished: it's up again, before any mail shows.
    pub fn resume_setup(&mut self) {
        let mut x = setup::Setup::new(0.0);
        // (An AI may have been on and off again before it was closed: nothing is said of who sorted.)
        x.by_rules = Some(false);
        self.setup = Some(x);
        self.unfinished = true;
        self.shown = true;
        self.intro = Intro::Done;
    }

    /// The keys' coach may come: no page shown, and COACH_AFTER past the inbox's arrival (or no
    /// arrival at all: an account added another way). W1.
    pub fn coach_may(&self, now: f64) -> bool {
        !self.shown && self.arrived_at.is_none_or(|at| now - at >= COACH_AFTER)
    }

    /// The floating bar may show: no page shown, and it has come in after an arrival
    /// (`dock_in`), or there was no arrival. W1.
    pub fn dock_may(&self) -> bool {
        !self.shown && (self.arrived_at.is_none() || self.dock_in)
    }
}

/// The page Continue's answer leads to, from the form after the engine answered (its discovery):
/// - none yet: Welcome;
/// - a provider with no IMAP at all (`Discovery::no_imap`): Welcome (its note is the problem);
/// - Google: GmailWhy;
/// - Microsoft, a personal address (`microsoft::personal`): MicrosoftWhy when `ms_ready`, else
///   Welcome (which says this build can't yet);
/// - Microsoft, any other address: WorkLater;
/// - an IMAP server (anything else): Other.
///
/// W1.
pub fn route(form: &Form, ms_ready: bool) -> Stage {
    let Some(d) = form.discovery.as_ref() else { return Stage::Welcome };
    if d.no_imap {
        return Stage::Welcome;
    }
    match d.provider {
        FormProvider::Google => Stage::GmailWhy,
        FormProvider::Microsoft if crate::microsoft::personal(form.address.text.trim()) => {
            if ms_ready {
                Stage::MicrosoftWhy
            } else {
                Stage::Welcome
            }
        }
        FormProvider::Microsoft => Stage::WorkLater,
        FormProvider::Imap { .. } => Stage::Other,
    }
}

/// The app password's check from the form: Accepted once `connected`; Checking while the form is
/// Testing or Adding; Refused when it Failed with a password refused or an outgoing
/// sign-in (`accounts::outgoing(f) == Some(Fault::AuthRequired)`); otherwise from the password's
/// letters, spaces left out (`Onboard`'s old `check_from_field`: 0 Empty, 16 Ready, else
/// Partial(n): over 16, it isn't an app password). W1.
pub fn check_of(form: &Form, connected: bool) -> Check {
    if connected {
        return Check::Accepted;
    }
    match form.status {
        Status::Testing | Status::Adding => return Check::Checking,
        // Something to put right at the provider, not the code: the same one is tried again.
        Status::Failed(Fault::Provider(p)) if matches!(p.reason, "imapOff" | "webSignInRequired" | "accountLocked" | "passwordsBlocked") => {}
        Status::Failed(f) if crate::accounts::password_refused(f) || crate::accounts::outgoing(f) == Some(Fault::AuthRequired) => return Check::Refused,
        Status::Editing | Status::Looking | Status::Failed(_) | Status::Opening | Status::Browser | Status::Paste | Status::Finishing | Status::Incomplete(_, _) => {}
    }
    // Google shows the sixteen in four groups of four: the spaces aren't letters.
    match form.password.text.chars().filter(|c| !c.is_whitespace()).count() {
        0 => Check::Empty,
        16 => Check::Ready,
        n => Check::Partial(n),
    }
}

/// Everything a page draws from, made once per frame (`View::of`).
pub struct View<'a> {
    pub o: &'a Onboard,
    /// The add account form: its fields are the pages' fields (address, password, redirect).
    pub form: &'a Form,
    pub accounts: &'a crate::accounts::Accounts,
    /// The address as the steps show it (`Onboard::address`).
    pub address: &'a str,
    /// Any provider's look, for the logo (`Onboard::look`).
    pub look: Option<&'a Look>,
    /// Ours, for the pages (`Onboard::provider`).
    pub provider: Option<Provider>,
    /// This build signs personal Microsoft addresses in: `scene_ms_ready`, else
    /// `crate::microsoft::has_built_in()`.
    pub ms_ready: bool,
    /// `scene_check`, else `check_of(form, connected_at.is_some())`.
    pub check: Check,
    /// What went wrong, as a sentence, where the page says it: `scene_problem`, else
    /// - a provider with no IMAP: its discovery's note;
    /// - Failed(f): None when `check` is Refused (the field says it); else
    ///   `parts::accounts::problem(form, accounts.google_ready)`, else
    ///   `parts::accounts::form_sentence`;
    /// - Incomplete(_, why): why;
    /// - otherwise None.
    pub problem: Option<String>,
    /// The person's own client, once its file is in: `scene_client`, else the form's client
    /// (`Form::client`, once kept: not `clients::LEGACY` or `clients::BUILT_IN`), else the ID in
    /// the form's client field when it's a valid ID (`clients::check_id`) and the secret field
    /// isn't empty (the file read: `Form::edited(ClientId)` fills both).
    pub client: Option<String>,
    /// The form is busy (`Form::busy`): a press can't start anything new.
    pub busy: bool,
    /// Continue is waiting on the engine (the form is Looking).
    pub looking: bool,
    /// The browser can't hand the sign-in back: the page asks for the address it ended on
    /// (the form's Paste).
    pub paste: bool,
    /// "Try with demo mail" is offered on the welcome (`Onboard::demo_offered`).
    pub demo_offered: bool,
}

impl<'a> View<'a> {
    /// The view of `s` this frame. W1.
    pub fn of(s: &'a App) -> View<'a> {
        let o = &s.onboard;
        let form = &s.accounts.form;
        let check = check_now(o, form);
        let problem = if let Some(problem) = o.scene_problem.clone() {
            Some(problem)
        } else if let Some(note) = form.discovery.as_ref().filter(|d| d.no_imap).and_then(|d| d.note.clone()) {
            Some(note)
        } else {
            match form.status {
                Status::Failed(_) if check == Check::Refused => None,
                Status::Failed(f) => crate::parts::accounts::problem(form, s.accounts.google_ready).or_else(|| Some(crate::parts::accounts::form_sentence(f, &form.host(), form.look.as_ref().map(|l| l.id.as_str())))),
                Status::Incomplete(_, why) => Some(why.to_owned()),
                Status::Editing | Status::Looking | Status::Testing | Status::Adding | Status::Opening | Status::Browser | Status::Paste | Status::Finishing => None,
            }
        };
        let client = own_client(o, form, &s.accounts);
        View {
            o,
            form,
            accounts: &s.accounts,
            address: &o.address,
            look: o.look.as_ref(),
            provider: o.provider,
            ms_ready: ms_ready(o),
            check,
            problem,
            client,
            busy: form.busy(),
            looking: form.status == Status::Looking,
            paste: form.status == Status::Paste,
            demo_offered: o.demo_offered,
        }
    }
}

impl App {
    /// A press on one of the pages. W1. In terms of the form's own actions (`self.account(a, tx)`,
    /// `crate::accounts::Action`):
    /// - Continue: `self.onboard.routing = true`, then `Action::WaysFirst`; if the form isn't Looking
    ///   after it (an answer already in hand), route at once as the tick would.
    /// - Change: a sign-in under way is called off (`Action::CancelSignIn` when the form is
    ///   `signing_in()`), then `Action::Back` (the form's address step, the address kept); stage
    ///   Welcome, Help closed, the fill and the phase reset; the keys to the address field
    ///   (`tx.focus_when_shown("onboard-field-address", false)`).
    /// - UseAnother: as Change, then `Action::OtherAddress` (the field emptied).
    /// - DemoMail: nothing (it's never offered in a real run).
    /// - Open(url): `tx.open_url(url)` (as the prototype did).
    /// - MakeOne: the form on its password step if it isn't (`Action::UsePassword`); stage
    ///   GmailMake; the keys to the code field ("onboard-field-code").
    /// - OwnClient: `Action::NewClient` (the form's client step, for Google); stage OwnClient.
    /// - ChooseClientFile: `Action::ChooseClientFile`.
    /// - Help: toggles `help_open`.
    /// - Connect: `Action::Add` when the check is Ready and the form isn't busy.
    /// - Unavailable: Help closed; stage WorkspaceAdmin for Workspace, else GmailUnavailable.
    /// - Back: Help closed; from GmailMake or GmailUnavailable or WorkspaceAdmin to the page before
    ///   (GmailWhy, GmailMake, GmailMake); from OwnClient to GmailWhy with the form back on its
    ///   password step (`Action::UsePassword`); from anywhere else, as Change.
    /// - SignIn: on OwnClient, `self.accounts.form.go_on = true` then `Action::SaveClient` (the
    ///   client is kept, then its sign-in opens: app.rs signs in when go_on is set); elsewhere
    ///   `Action::SignIn`. Then, if the form is signing in (Opening, Browser, Paste), stage
    ///   OwnBrowser (from OwnClient) or Browser.
    /// - OpenAgain: `Action::OpenAgain`.
    /// - Cancel: `Action::CancelSignIn`; stage OwnClient from OwnBrowser, else MicrosoftWhy.
    /// - TryAgain: as SignIn from MicrosoftWhy.
    /// - SubmitRedirect: `Action::SubmitRedirect`.
    ///
    /// After any act: `self.accounts.revision += 1` and `tx.animated()`.
    pub(crate) fn onboard_act(&mut self, act: Act, tx: &mut Tx) {
        match act {
            Act::Continue => {
                self.onboard.routing = true;
                self.account(Action::WaysFirst, tx);
                // An answer already in hand (the address was looked up as it was typed): its page
                // at once, as the tick would.
                if self.accounts.form.status != Status::Looking {
                    self.onboard_route(tx);
                }
            }
            Act::FixDomain(domain) => {
                self.account(Action::FixDomain(domain.to_owned()), tx);
                focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
            }
            Act::AddressIsRight => {
                self.accounts.form.address_is_right();
                self.onboard_act(Act::Continue, tx);
            }
            Act::Change => self.onboard_change(tx),
            Act::UseAnother => {
                self.onboard_change(tx);
                self.account(Action::OtherAddress, tx);
                // OtherAddress asks for the sheet's address field; the page's is the one on screen.
                focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
            }
            Act::DemoMail => {}
            // A try-out opens nobody's sign-in pages.
            Act::Open(_) if self.onboard.trying => {}
            Act::Open(url) => {
                let _refused = tx.open_url(url);
            }
            Act::MakeOne => {
                if self.accounts.form.step != Step::Password {
                    self.account(Action::UsePassword, tx);
                }
                self.onboard.stage = Stage::GmailMake;
                focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
            }
            Act::OwnClient => {
                self.account(Action::NewClient, tx);
                self.onboard.stage = Stage::OwnClient;
                focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
            }
            Act::ChooseClientFile => self.account(Action::ChooseClientFile, tx),
            Act::Help => self.onboard.help_open = !self.onboard.help_open,
            Act::Connect => {
                if check_now(&self.onboard, &self.accounts.form) == Check::Ready && !self.accounts.form.busy() {
                    self.account(Action::Add, tx);
                }
            }
            Act::Unavailable => {
                self.onboard.help_open = false;
                self.onboard.stage = if self.onboard.provider == Some(Provider::Workspace) { Stage::WorkspaceAdmin } else { Stage::GmailUnavailable };
                focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
            }
            Act::Back => {
                self.onboard.help_open = false;
                match self.onboard.stage {
                    Stage::GmailMake => self.onboard.stage = Stage::GmailWhy,
                    Stage::GmailUnavailable | Stage::WorkspaceAdmin => self.onboard.stage = Stage::GmailMake,
                    Stage::OwnClient => {
                        self.account(Action::UsePassword, tx);
                        self.onboard.stage = Stage::GmailWhy;
                    }
                    // Anywhere else, as Change.
                    Stage::Welcome | Stage::GmailWhy | Stage::OwnBrowser | Stage::MicrosoftWhy | Stage::Browser | Stage::OutlookImapOff | Stage::WorkLater | Stage::Other => self.onboard_change(tx),
                }
                focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
            }
            Act::SignIn => self.onboard_sign_in(tx),
            Act::OpenAgain => self.account(Action::OpenAgain, tx),
            Act::Cancel => {
                self.account(Action::CancelSignIn, tx);
                self.onboard.stage = if self.onboard.stage == Stage::OwnBrowser { Stage::OwnClient } else { Stage::MicrosoftWhy };
                focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
            }
            Act::TryAgain => self.onboard_sign_in(tx),
            Act::SubmitRedirect => self.account(Action::SubmitRedirect, tx),
        }
        self.accounts.revision += 1;
        tx.animated();
    }

    /// One of the pages' fields changed (its text is the form's already: `kit::field` edits it in
    /// place). W1: Address: `Action::Edited(Field::Address)` (the form follows the address: its
    /// lookup, its look). Code: `Action::Edited(Field::Password)`; then, on the make step with 16
    /// letters (spaces left out) and the form not busy, the check starts by itself (`Action::Add`).
    /// Redirect: `Action::Edited(Field::Redirect)`.
    pub(crate) fn onboard_edited(&mut self, field: kit::Field, tx: &mut Tx) {
        match field {
            kit::Field::Address => self.account(Action::Edited(Field::Address), tx),
            kit::Field::Code => {
                self.account(Action::Edited(Field::Password), tx);
                // Pasted whole, as Google makes them (sixteen small letters), it is checked at once:
                // no press needed. Typed by hand it waits for Connect: the usual password has a
                // sixteenth letter too, on its way to its end.
                let text = &self.accounts.form.password.text;
                let letters = text.chars().filter(|c| !c.is_whitespace()).count();
                let before = std::mem::replace(&mut self.onboard.code_letters, letters);
                let is = std::hash::BuildHasher::hash_one(&self.onboard.hasher, zeroize::Zeroizing::new(text.chars().filter(|c| !c.is_whitespace()).collect::<String>()).as_str());
                let another = std::mem::replace(&mut self.onboard.code_was, is) != is;
                // (Another one over the one before has as many letters.)
                let pasted = letters > before + 1 || letters == before && another;
                let googles = text.chars().all(|c| c.is_whitespace() || c.is_ascii_lowercase());
                if self.onboard.stage == Stage::GmailMake && letters == 16 && pasted && googles && !self.accounts.form.busy() {
                    self.account(Action::Add, tx);
                }
            }
            kit::Field::Redirect => self.account(Action::Edited(Field::Redirect), tx),
        }
    }

    /// Each poll (app.rs). W1, in this order:
    /// 1. The hand-off, once the inbox has arrived (`arrived_at`): `dock_in` at DOCK_AFTER,
    ///    `arriving` off at COACH_AFTER (app.rs's coach waits for `coach_may`); wake for the next.
    /// 2. Nothing else for a scene.
    /// 3. `shown` follows `expected || self.mail.directory().none() || connected_at.is_some()`; turned on, the
    ///    stage is Welcome.
    /// 4. Nothing more while not shown.
    /// 5. The intro's beats by the clock from when the page first showed (NAME_AT, LINES_AT), as
    ///    the prototype did.
    /// 6. While not connected: the address, look and provider mirrored from the form
    ///    (`Provider::of`), on the welcome always, elsewhere only while the form's address isn't
    ///    empty.
    /// 7. Routing: once the form isn't Looking, `routing` off and, if the form has a discovery,
    ///    the stage is `route(form, ms_ready)`, the keys to that page's first control where it has
    ///    a field (none needed elsewhere).
    /// 8. The stage follows the form: Browser or OwnBrowser and the form Failed: OutlookImapOff
    ///    for Microsoft's msImapRefused (`Fault::Provider` with that reason), MicrosoftWhy for any
    ///    other, OwnClient from OwnBrowser; Browser or OwnBrowser and the form Editing (the wait
    ///    called off from elsewhere): back the same way; MicrosoftWhy, OutlookImapOff or OwnClient
    ///    and the form signing in (Opening, Browser, Paste) or Finishing: Browser (OwnBrowser
    ///    from OwnClient); Other and the form back on its address step: Welcome.
    /// 9. The account added (`self.accounts.added.is_some() || self.onboard.added_here`) and
    ///    not connected yet: `connected_at` now, and its setup is unfinished from here.
    /// 10. The Connect button's fill while the form is Testing or Adding: each phase eases
    ///     (1 - (1 - t)^3) its share (FILL_TESTING, FILL_ADDING) on from where the last left off,
    ///     never back; connected: 1.0; neither: 0 (and `phase` None). Animating: wake every frame
    ///     (1/120 s) and bump the revision.
    /// 11. Connected: after CONNECTED_SECS on the make step (at once on any other), and once its
    ///     other addresses were asked about where there are any (`accounts.asking`), the setup
    ///     takes the page (`setup/`); "Open inbox" there brings the inbox (`onboard_arrive`).
    ///
    /// Every change the frame must draw bumps `self.accounts.revision` and calls `tx.animated()`.
    pub(crate) fn onboard_tick(&mut self, now: f64, tx: &mut Tx) {
        // 1. The inbox has arrived: the floating bar comes once it has landed, the keys' coach
        // after it (app.rs's coach waits for `coach_may`).
        if let Some(at) = self.onboard.arrived_at {
            let dt = now - at;
            if dt >= DOCK_AFTER && !self.onboard.dock_in {
                self.onboard.dock_in = true;
                self.accounts.revision += 1;
                tx.animated();
            }
            if dt >= COACH_AFTER && self.onboard.arriving {
                self.onboard.arriving = false;
                self.accounts.revision += 1;
                tx.animated();
            }
            // Its hand-off is done: every account removed later in this launch brings the first
            // run back.
            if dt >= COACH_AFTER && self.mail.directory().none() && self.accounts.added.is_none() {
                self.onboard.arrived_at = None;
                self.onboard.dock_in = false;
                self.onboard.arriving = false;
            }
            if dt < COACH_AFTER {
                let next = if self.onboard.dock_in { COACH_AFTER } else { DOCK_AFTER };
                tx.wake_after(std::time::Duration::from_secs_f64(next - dt));
            }
        }
        // The account is in and its setup is up: it has the page until the inbox is opened from it.
        if self.onboard.setup.is_some() {
            // Its account went, while the app was closed or in Settings over the setup: there's nothing to
            // set up, only one to add. The first page shows as if for the first time (3 below).
            if self.onboard.unfinished && !self.onboard.scene && self.mail.directory().none() && self.accounts.added.is_none() {
                self.onboard.setup = None;
                self.onboard.unfinished = false;
                self.onboard.connected_at = None;
                self.onboard.shown = false;
                self.mail.ai_key_input = rune::TextEdit::new("").secure();
                self.save_panes();
            } else {
                self.setup_tick(now, tx);
                return;
            }
        }
        // 2. A scene's still: everything stays where the scene put it.
        if self.onboard.scene {
            return;
        }
        // 3. The pages stand in for the app while no account of the person's own is here, and on
        // the last step's Connected until the inbox arrives. An add answer and Connected keep
        // only pages already showing: a second account added from Settings later never brings
        // the first run back. (Added, listed and set up can come in one frame, `accounts.added` gone
        // before this has seen it: `added_here` says so. An account that is only listed was here before,
        // another Mac's perhaps: the launch's guess was wrong then, and the page goes.)
        let ready = self.mail.directory().ready || self.fault.is_some();
        let settled = ready && std::mem::take(&mut self.onboard.expected);
        let shown = self.onboard.arrived_at.is_none() && (self.onboard.expected || self.onboard.trying || self.mail.directory().none() || (self.onboard.shown && (self.accounts.added.is_some() || self.onboard.added_here || self.onboard.connected_at.is_some())));
        // `settled`: the page a launch expected is confirmed; the keys go to its field now.
        if shown != self.onboard.shown || settled {
            self.onboard.shown = shown;
            if shown {
                self.onboard.stage = Stage::Welcome;
                // The last account was removed in Settings: the first run is all there is now, so
                // its steps take Settings' place, as they do at launch.
                if *self.mail.overlay() == crate::mail::Overlay::Settings {
                    self.send(crate::mail::Event::CloseOverlay, tx);
                    self.send(crate::mail::Event::AddAccount, tx);
                }
                focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
            }
            self.accounts.revision += 1;
            tx.animated();
        }
        // 4. Nothing more while not shown.
        if !self.onboard.shown {
            return;
        }
        // 5. The intro's beats, by the clock from when the page first showed.
        if self.onboard.intro != Intro::Done {
            let at = *self.onboard.intro_at.get_or_insert(now);
            // With Reduce Motion there are no beats: the whole page, its field ready for the keys.
            let beat = if now - at >= LINES_AT || crate::shell::turn::reduced() { Intro::Done } else if now - at >= NAME_AT { Intro::Name } else { Intro::Bare };
            if beat != self.onboard.intro {
                self.onboard.intro = beat;
                // The field is there now, and the keys go to it: before this there was nothing to
                // take them.
                if beat == Intro::Done && self.onboard.stage == Stage::Welcome {
                    focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
                }
                self.accounts.revision += 1;
                tx.animated();
            }
            if beat != Intro::Done {
                let next = if beat == Intro::Bare { NAME_AT } else { LINES_AT };
                tx.wake_after(std::time::Duration::from_secs_f64((next - (now - at)).max(0.0)));
            }
        }
        // 6. The address, its look and its provider come from the form: on the welcome always,
        // elsewhere while the form still has an address.
        if self.onboard.connected_at.is_none() {
            let mirror = {
                let form = &self.accounts.form;
                (self.onboard.stage == Stage::Welcome || !form.address.text.trim().is_empty()).then(|| {
                    let address = form.address.text.trim().to_owned();
                    let look = form.look.clone();
                    let provider = Provider::of(look.as_ref(), &address);
                    (address, look, provider)
                })
            };
            if let Some((address, look, provider)) = mirror
                && (self.onboard.address != address || self.onboard.look != look || self.onboard.provider != provider)
            {
                self.onboard.address = address;
                self.onboard.look = look;
                self.onboard.provider = provider;
                self.accounts.revision += 1;
                tx.animated();
            }
        }
        // 7. Continue's answer is in: the page it leads to.
        if self.onboard.routing && self.accounts.form.status != Status::Looking && self.onboard_route(tx) {
            self.accounts.revision += 1;
            tx.animated();
        }
        // 9. The account is in: Connected shows from now. Before 8, so a successful sign-in's
        // status can't send the page back a step in the frame it arrives.
        if self.onboard.connected_at.is_none() && (self.accounts.added.is_some() || self.onboard.added_here) {
            self.onboard.connected_at = Some(now);
            self.onboard.added_here = false;
            // Closed from here on, the next launch has the setup it leads to.
            if !self.onboard.trying {
                self.onboard.unfinished = true;
                self.save_panes();
            }
            self.accounts.revision += 1;
            tx.animated();
        }
        // 8. The stage follows the form: the browser's failure or its end, the wait called off, and
        // the address step the Add account sheet is back on (it stays open, unseen, under the
        // pages: Escape closes it, and reopening it returns the form to its address step). Once
        // connected, nothing moves the page: it only leaves.
        if self.onboard.connected_at.is_none() {
            let stage = self.onboard.stage;
            let on_address = self.accounts.form.step == Step::Address && !self.onboard.routing && !matches!(stage, Stage::Welcome | Stage::Browser | Stage::OwnBrowser);
            // Google signed in as another account than the address typed: the add account form's
            // own page asks Keep or Sign in again, so the first run shows that one.
            let next = if self.accounts.other.is_some() {
                Some(Stage::Other)
            } else if on_address {
                Some(Stage::Welcome)
            } else {
                match stage {
                    Stage::Browser | Stage::OwnBrowser => {
                        let back = if stage == Stage::OwnBrowser { Stage::OwnClient } else { Stage::MicrosoftWhy };
                        match self.accounts.form.status {
                            Status::Failed(Fault::Provider(p)) if p.reason == "msImapRefused" => Some(Stage::OutlookImapOff),
                            Status::Failed(_) | Status::Editing => Some(back),
                            Status::Looking | Status::Testing | Status::Adding | Status::Opening | Status::Browser | Status::Paste | Status::Finishing | Status::Incomplete(_, _) => None,
                        }
                    }
                    Stage::MicrosoftWhy | Stage::OutlookImapOff | Stage::OwnClient => {
                        (self.accounts.form.signing_in() || self.accounts.form.status == Status::Finishing).then(|| if stage == Stage::OwnClient { Stage::OwnBrowser } else { Stage::Browser })
                    }
                    Stage::Welcome | Stage::GmailWhy | Stage::GmailMake | Stage::GmailUnavailable | Stage::WorkspaceAdmin | Stage::Other | Stage::WorkLater => None,
                }
            };
            if let Some(next) = next.filter(|next| *next != stage) {
                self.onboard.stage = next;
                self.accounts.revision += 1;
                tx.animated();
                focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
            }
        }
        // 10. The Connect button's fill while the form tests and adds the account: each phase
        // eases its share on from the fill it found when it began, and never back.
        if self.onboard.connected_at.is_some() {
            self.onboard.fill = 1.0;
            self.onboard.phase = None;
        } else if matches!(self.accounts.form.status, Status::Testing | Status::Adding) {
            let status = self.accounts.form.status;
            let (share, secs) = if status == Status::Testing { FILL_TESTING } else { FILL_ADDING };
            let (at, from) = match self.onboard.phase {
                Some((phase, at, from)) if phase == status => (at, from),
                _ => (now, self.onboard.fill),
            };
            self.onboard.phase = Some((status, at, from));
            let t = ((now - at) / secs).clamp(0.0, 1.0) as f32;
            self.onboard.fill = self.onboard.fill.max((from + share * (1.0 - (1.0 - t).powi(3))).min(1.0));
            self.accounts.revision += 1;
            tx.animated();
            tx.wake_after(std::time::Duration::from_secs_f64(1.0 / 120.0));
        } else {
            self.onboard.fill = 0.0;
            self.onboard.phase = None;
        }
        // 11. Connected: the setup takes the page, after CONNECTED_SECS on the make step. The account's
        // other addresses are asked about before it, on the form's own last step. (Its answer comes
        // before the directory lists it: whether there is something to ask is known then. A try-out's
        // is never listed.)
        let listing = !self.onboard.trying && self.accounts.added.as_ref().is_some_and(|a| !a.shown);
        if let Some(at) = self.onboard.connected_at.filter(|_| !listing && self.accounts.asking.is_none()) {
            if self.onboard.stage == Stage::GmailMake && now - at < CONNECTED_SECS {
                tx.wake_after(std::time::Duration::from_secs_f64(CONNECTED_SECS - (now - at)));
            } else {
                let mut x = setup::Setup::new(now);
                if self.onboard.trying {
                    // The account that was added is played too: there is none to wait for.
                    x.rehearse(now);
                    self.accounts.added = None;
                    self.accounts.form = crate::accounts::Form::default();
                    self.close_form();
                }
                self.onboard.setup = Some(x);
                self.onboard.unfinished = true;
                // The form it came from is done with, and hears no more keys.
                self.close_form();
                // Connected has been shown: it doesn't begin a second setup.
                self.onboard.connected_at = None;
                self.save_panes();
                self.setup_focus(tx);
                self.accounts.revision += 1;
                tx.animated();
            }
        }
    }

    /// The first run has the window with an account's mail behind it already: Connected, the question
    /// about its addresses, or its setup.
    pub(crate) fn first_run_over_mail(&self) -> bool {
        self.onboard.setup.is_some() || (self.onboard.on_its_pages() && self.onboard.connected_at.is_some())
    }

    /// A key between Connected and the setup, as the setup has it (`setup_key`): None where it's for a
    /// sheet over the page. What has the keys was offered it before; Escape is the question's Skip, and
    /// nothing else gets past to the mail behind.
    pub(crate) fn connected_key(&mut self, ev: &rune::KeyEvent, tx: &mut Tx) -> Option<bool> {
        if self.onboard.setup.is_some() || !self.first_run_over_mail() || !matches!(self.mail.overlay(), crate::mail::Overlay::None | crate::mail::Overlay::AddAccount { .. }) {
            return None;
        }
        match &ev.key {
            rune::Key::Command('q' | 'w' | 'm' | 'h') | rune::Key::Tab => return Some(false),
            // Pressed before the first tick was there to have the keys (a key calls off waiting for it).
            rune::Key::Enter if tx.focused().is_none() => {
                if let Some(first) = self.first_tick() {
                    tx.focus_when_shown(first, false);
                }
            }
            rune::Key::Escape if self.accounts.asking.as_ref().is_some_and(|a| a.shown) => self.account(Action::SkipAddresses, tx),
            _ => {}
        }
        Some(true)
    }

    /// The setup is done: the page gives way to the inbox, which arrives with the download's own line in
    /// its band (the engine's) and the keys' coach after it.
    fn onboard_arrive(&mut self, now: f64, tx: &mut Tx) {
        let o = &mut self.onboard;
        o.shown = false;
        o.connected_at = None;
        o.arriving = true;
        o.arrived_at = Some(now);
        // The sidebar comes in with the inbox instead of standing there at once.
        crate::parts::sidebar::slide_in(&self.mail, now);
        o.dock_in = false;
        o.help_open = false;
        self.accounts.revision += 1;
        tx.animated();
        tx.wake_after(std::time::Duration::from_secs_f64(DOCK_AFTER));
    }

    /// Continue's answer is in (the form has stopped Looking): the page it leads to, and the keys
    /// to that page's field. A failed or incomplete answer stays on the welcome, where its
    /// sentence shows.
    fn onboard_route(&mut self, tx: &mut Tx) -> bool {
        self.onboard.routing = false;
        let form = &self.accounts.form;
        // Only an answer the form went on from: a failed or incomplete address stays on the
        // welcome, where its sentence shows, and a discovery from an address since edited isn't
        // this address's. (Nor one that is asked about first: what is known is of the address before.)
        if form.discovery.is_none() || form.status != Status::Editing || form.typo.is_some() {
            return false;
        }
        let stage = route(form, ms_ready(&self.onboard));
        let changed = self.onboard.stage != stage;
        self.onboard.stage = stage;
        focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
        changed
    }

    /// Back to the welcome with the form on its address step (Change): a sign-in or a test under
    /// way is called off first, and the next check starts its fill over.
    fn onboard_change(&mut self, tx: &mut Tx) {
        if self.accounts.form.signing_in() {
            self.account(Action::CancelSignIn, tx);
        }
        // The form's Back refuses while it's busy: a check being tried is stopped first.
        if self.accounts.form.status == Status::Testing {
            self.account(Action::CancelTest, tx);
        }
        self.account(Action::Back, tx);
        self.onboard.stage = Stage::Welcome;
        self.onboard.help_open = false;
        self.onboard.fill = 0.0;
        self.onboard.phase = None;
        focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
    }

    /// Microsoft's sign-in (or Google's again) from its page; on the own-client page the client
    /// is kept first, and its sign-in opens once it is (or is already kept: its file was saved
    /// and the wait called off, so there is nothing to save again).
    fn onboard_sign_in(&mut self, tx: &mut Tx) {
        let stage = self.onboard.stage;
        let kept = self.accounts.form.client.as_deref().is_some_and(|c| c != crate::clients::LEGACY && c != crate::clients::BUILT_IN);
        if stage == Stage::OwnClient && !(kept && self.accounts.form.step == Step::Google) {
            self.accounts.form.go_on = true;
            self.account(Action::SaveClient, tx);
        } else {
            self.account(Action::SignIn, tx);
        }
        if self.accounts.form.signing_in() {
            self.onboard.stage = if stage == Stage::OwnClient { Stage::OwnBrowser } else { Stage::Browser };
        }
        if self.onboard.stage != stage {
            focus_page(&self.onboard, &self.accounts.form, &self.accounts, tx);
        }
    }
}

/// The person's own client, once its file is in: `scene_client`, else the form's kept client
/// (not `clients::LEGACY` or `clients::BUILT_IN`) as Google's whole client ID where the app has
/// it, else the download still in its fields (its ID in one, its secret in the other).
fn own_client(o: &Onboard, form: &Form, accounts: &crate::accounts::Accounts) -> Option<String> {
    o.scene_client
        .clone()
        .or_else(|| {
            let id = form.client.as_deref().filter(|c| *c != crate::clients::LEGACY && *c != crate::clients::BUILT_IN)?;
            // The form keeps the engine's own id for the client; the page shows Google's.
            Some(accounts.clients.by_id(id).and_then(|c| accounts.clients.whole_id(&c.id)).unwrap_or(id).to_owned())
        })
        .or_else(|| crate::clients::check_id(&form.client_id.text).ok().filter(|_| !form.client_secret.text.is_empty()))
}

/// Whether this build signs personal Microsoft addresses in (a scene's word, where it has one).
fn ms_ready(o: &Onboard) -> bool {
    o.scene_ms_ready.unwrap_or_else(crate::microsoft::has_built_in)
}

/// The check the page shows for the form (a scene's word, where it has one).
fn check_now(o: &Onboard, form: &Form) -> Check {
    o.scene_check.unwrap_or_else(|| check_of(form, o.connected_at.is_some()))
}

/// The page's first control, as the keys take it: the field a step asks for, else its button
/// (never the window's Settings, when the field that had them goes).
pub(crate) fn focus_page(o: &Onboard, form: &Form, accounts: &crate::accounts::Accounts, tx: &mut Tx) {
    let key = match o.stage {
        Stage::Welcome => "onboard-field-address",
        Stage::GmailWhy => "onboard-make-one",
        Stage::GmailMake => "onboard-field-code",
        Stage::GmailUnavailable => "onboard-open-two-step",
        Stage::WorkspaceAdmin => "onboard-use-another",
        Stage::OwnClient if own_client(o, form, accounts).is_some() => "onboard-own-sign-in",
        Stage::OwnClient => "onboard-own-drop-choose",
        Stage::OwnBrowser | Stage::Browser if form.status == Status::Paste => "onboard-field-redirect",
        Stage::OwnBrowser | Stage::Browser => "onboard-open-again",
        Stage::MicrosoftWhy => "onboard-sign-in",
        Stage::OutlookImapOff => "onboard-try-again",
        Stage::WorkLater => "onboard-use-another",
        // The add account form focuses its own fields.
        Stage::Other => return,
    };
    tx.focus_when_shown(key, false);
}

/// The page in place of the app, while the first run is shown.
pub fn view(s: &App, k: &Kit, chrome: Chrome) -> Option<El> {
    if !s.onboard.shown {
        return None;
    }
    if let Some(page) = setup::page(s, k, chrome) {
        return Some(page);
    }
    let v = View::of(s);
    let card = match v.o.stage {
        Stage::Welcome => shared::welcome(k, &v),
        Stage::Other => shared::other(k, &v, kit::room(chrome)),
        Stage::GmailWhy => gmail::why(k, &v),
        Stage::GmailMake => gmail::make(k, &v),
        Stage::GmailUnavailable => gmail::unavailable(k, &v),
        Stage::WorkspaceAdmin => gmail::workspace_admin(k, &v),
        Stage::OwnClient => gmail::own_client(k, &v),
        Stage::OwnBrowser => gmail::own_browser(k, &v),
        Stage::MicrosoftWhy => outlook::why(k, &v),
        Stage::Browser => outlook::browser(k, &v),
        Stage::OutlookImapOff => outlook::imap_off(k, &v),
        Stage::WorkLater => outlook::work_later(k, &v),
    };
    Some(kit::page(k, chrome, &v, card))
}

/// The first download's numbers for the inbox's band: every account still on its first download
/// (the engine's backfill NotStarted or Partial, nothing wrong, not stopped, something here already), summed;
/// "of about" only where every one of them knows its size; the longest time left. A scene's
/// numbers where it set them. None once nothing is downloading (the line fades away).
pub fn backfill(s: &App) -> Option<Sync> {
    if let Some(b) = s.onboard.backfill {
        return Some(b);
    }
    let dir = s.mail.directory();
    let now = s.mail.clock().now_ms;
    let mut out: Option<Sync> = None;
    for a in &dir.accounts {
        let inv = &a.inventory;
        if !matches!(a.backfill, inbox_api::BackfillState::NotStarted | inbox_api::BackfillState::Partial) || a.trouble.is_some() || s.mail.has_stopped(&a.info.id) || inv.messages == 0 {
            continue;
        }
        let eta = crate::mail::dir::eta_secs(a, &dir.progress(&a.info.id), now);
        let size = inv.of_about.filter(|all| *all > inv.messages);
        out = Some(match out {
            None => Sync { messages: inv.messages, of_about: size, eta_secs: eta },
            Some(s) => Sync { messages: s.messages + inv.messages, of_about: s.of_about.zip(size).map(|(x, y)| x + y), eta_secs: s.eta_secs.max(eta) },
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_asks_for_a_window_the_app_allows_and_its_column_fits() {
        let min = crate::native::MIN_SIZE;
        for stage in [
            Stage::Welcome,
            Stage::Other,
            Stage::GmailWhy,
            Stage::GmailMake,
            Stage::GmailUnavailable,
            Stage::WorkspaceAdmin,
            Stage::OwnClient,
            Stage::OwnBrowser,
            Stage::MicrosoftWhy,
            Stage::Browser,
            Stage::OutlookImapOff,
            Stage::WorkLater,
        ] {
            let (width, height) = stage.window();
            // A size under the minimum would be clamped, and never match the one asked for.
            assert!(width >= min.0 && height >= min.1, "{stage:?} asks for {width}x{height}");
            // One width, so only the height moves between steps.
            assert_eq!(width, WINDOW.0, "{stage:?}");
            let chrome = Chrome { lights: 0.0, trailing: 0.0, width, height, side: 0.0 };
            assert_eq!(kit::column_width(chrome), kit::COLUMN, "{stage:?} squeezes its column");
        }
    }

    #[test]
    fn the_column_starts_at_one_height_in_every_step() {
        let top = |(width, height)| kit::page_top(Chrome { lights: 0.0, trailing: 0.0, width, height, side: 0.0 });
        assert_eq!(top(WINDOW), top(TALL));
        assert!(top((1400.0, 900.0)) > top(TALL), "a window made taller by hand sets it lower");
    }
}
