//! Where the mail is: the engine in this process, or the background service this profile's engine
//! runs in (inbox-server), through its client. The app asks either the same way.
//!
//! In this process: headless runs, scenes, and every test profile. Through the service: the
//! released app on the person's own mail, so mail keeps arriving after the app quits and other
//! devices reach the same engine. A development build uses the service only on a test profile,
//! and only when asked (INBOX_SERVICE=1); in a browser there is only the service.

#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use inbox_api::{Command, DraftChange, Event, Fault, OutgoingChange, RepairProgress, SignInProgress, TransferProgress};
use tokio::sync::broadcast::Receiver;

#[cfg(not(target_arch = "wasm32"))]
use crate::backend::Profile;

pub use tokio::sync::broadcast::error::TryRecvError as SubscriptionError;
pub type OutgoingSubscription = Receiver<OutgoingChange>;
pub type TransferSubscription = Receiver<TransferProgress>;
pub type SignInSubscription = Receiver<SignInProgress>;
pub type DraftSubscription = Receiver<DraftChange>;
pub type RepairSubscription = Receiver<RepairProgress>;

/// Whether this build has the test mode (the `lab` feature).
pub const LAB: bool = cfg!(feature = "lab");

/// The options the service is started with.
#[cfg(not(target_arch = "wasm32"))]
pub const SERVE: &str = "--serve";
/// How long a service may take from being started to answering.
#[cfg(not(target_arch = "wasm32"))]
const START_WITHIN: Duration = Duration::from_secs(20);

pub enum Mailer {
    #[cfg(not(target_arch = "wasm32"))]
    Embedded(inbox_engine::Engine),
    Remote(Box<Remote>),
}

/// The service, or another of the person's Macs: one client to it, and while the mail is another
/// Mac's, a second to this Mac's own service for what is this Mac's alone (its accounts' sign-ins).
pub struct Remote {
    main: inbox_client::Client,
    #[cfg(not(target_arch = "wasm32"))]
    here: Option<inbox_client::Client>,
    #[cfg(not(target_arch = "wasm32"))]
    way: Way,
    #[cfg(not(target_arch = "wasm32"))]
    sign_in_here: bool,
}

/// How this app's clients find their servers.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
struct Way {
    folder: std::path::PathBuf,
    failure: ServiceFailure,
    links: crate::servers::links::Links,
    wake: std::sync::Arc<dyn Fn() + Send + Sync>,
}

/// Marks the ids of what was asked of this Mac's own service while the mail is another Mac's.
#[cfg(not(target_arch = "wasm32"))]
const HERE: u64 = 1 << 62;

#[cfg(not(target_arch = "wasm32"))]
impl Way {
    /// This Mac's own service, found or started.
    fn local(&self) -> impl FnMut() -> Result<inbox_client::Target, Fault> + Send + use<> {
        let (folder, failure) = (self.folder.clone(), self.failure.clone());
        move || match ensure(&folder) {
            Ok(r) if failure.clear() => Ok(inbox_client::Target::new(format!("{}/api/connect", r.url.replacen("http://", "ws://", 1)), Some(r.secret))),
            Err(e) => {
                use inbox_server::registration::EnsureError;
                eprintln!("inbox: {e}");
                Err(match &e {
                    EnsureError::Busy => Fault::Busy,
                    // A fault ended it, and would end the app too if the app had the mail itself: it's
                    // started again, with the client's waits.
                    EnsureError::Ended(code) if ends_the_app_too(*code) => Fault::Closed,
                    // It can't be started and nothing holds the profile: the app has the mail
                    // itself for this run (App::take_over). A service that is there and can't be
                    // stopped or reached is waited for.
                    EnsureError::Spawn(_) | EnsureError::Ended(_) | EnsureError::Timeout if free(&folder) => {
                        failure.set(why(&folder, &e));
                        Fault::Storage
                    }
                    _ => Fault::Closed,
                })
            }
            Ok(_) => Err(Fault::Closed),
        }
    }
    /// A client of the server the app should be on (`first`: that one, to begin with).
    fn client(&self, first: Option<String>) -> inbox_client::Client {
        let wake = self.wake.clone();
        inbox_client::Client::connect_with(crate::servers::links::Finder::new(self.links.clone(), first, self.local()), move || wake())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Remote {
    /// The mail is another Mac's just now.
    fn away(&self) -> bool {
        matches!((self.main.service().and_then(|s| s.server), self.way.links.own()), (Some(on), Some(own)) if on != own)
    }
    fn submit(&mut self, mut c: Command) -> Result<u64, Fault> {
        let local = matches!(c, Command::NetworkChanged(_) | Command::AdoptClientNow { .. }) || (self.sign_in_here && this_macs(&c));
        if !self.away() || !local {
            return self.main.submit(c);
        }
        let here = self.here.get_or_insert_with(|| {
            let wake = self.way.wake.clone();
            inbox_client::Client::connect_with(self.way.local(), move || wake())
        });
        match &mut c {
            Command::CancelGoogle { request } | Command::KeepSignIn { request } | Command::GoogleRedirect { request, .. } => *request &= !HERE,
            _ => {}
        }
        here.submit(c).map(|id| id | HERE)
    }
    fn try_event(&mut self) -> Option<Event> {
        if let Some(e) = self.main.try_event() {
            return Some(e);
        }
        // Its answers and its sign-in pages; what it says of the mail isn't what's on screen.
        while let Some(e) = self.here.as_mut().and_then(inbox_client::Client::try_event) {
            match e {
                Event::Reply { id, result } => return Some(Event::Reply { id: id | HERE, result }),
                Event::Authorization(mut a) => {
                    a.request |= HERE;
                    return Some(Event::Authorization(a));
                }
                _ => {}
            }
        }
        None
    }
    fn shutdown(&self) {
        if let Some(h) = &self.here {
            h.shutdown();
        }
        self.main.shutdown();
    }
    fn stop_within(&mut self, limit: Duration) -> bool {
        self.here = None;
        self.main.stop_within(limit)
    }
    fn subscribe_sign_in(&self) -> SignInSubscription {
        if self.sign_in_here && let Some(here) = &self.here { return here.subscribe_sign_in(); }
        self.main.subscribe_sign_in()
    }
}

#[cfg(target_arch = "wasm32")]
impl Remote {
    fn submit(&mut self, c: Command) -> Result<u64, Fault> {
        self.main.submit(c)
    }
    fn try_event(&mut self) -> Option<Event> {
        self.main.try_event()
    }
    fn shutdown(&self) {
        self.main.shutdown();
    }
    fn subscribe_sign_in(&self) -> SignInSubscription {
        self.main.subscribe_sign_in()
    }
}

impl std::ops::Deref for Remote {
    type Target = inbox_client::Client;
    fn deref(&self) -> &inbox_client::Client {
        &self.main
    }
}

/// Account commands used by the explicit local-follower sign-in.
#[cfg(not(target_arch = "wasm32"))]
fn this_macs(c: &Command) -> bool {
    use Command as C;
    matches!(
        c,
        C::Test(_)
            | C::Add(_)
            | C::Remove(_)
            | C::Discover { .. }
            | C::DiscoverAccount { .. }
            | C::PrepareImap { .. }
            | C::AddPrepared(_)
            | C::DiscardPrepared(_)
            | C::SetImapPassword { .. }
            | C::SetImapIdentity { .. }
            | C::ConfigureImapWrites { .. }
            | C::TestSmtp { .. }
            | C::AddGoogleClient { .. }
            | C::ListGoogleClients
            | C::SignInClients
            | C::RenameGoogleClient { .. }
            | C::RemoveGoogleClient { .. }
            | C::CheckGoogleClient { .. }
            | C::MoveGoogleAccount { .. }
            | C::AdoptClients
            | C::AdoptClientNow { .. }
            | C::AuthorizeGoogleModify { .. }
            | C::DisableGoogleWrites { .. }
            | C::RevokeOldGrant { .. }
            | C::KeepOldGrant { .. }
            | C::CancelGoogle { .. }
            | C::KeepSignIn { .. }
            | C::GoogleRedirect { .. }
            | C::NetworkChanged(_)
    )
}

/// The same call on whichever it is.
macro_rules! either {
    ($self:ident, $m:ident => $call:expr) => {
        match $self {
            #[cfg(not(target_arch = "wasm32"))]
            Mailer::Embedded($m) => $call,
            Mailer::Remote($m) => $call,
        }
    };
}

impl Mailer {
    /// The mail for a profile. Returns at once, whichever it is: the engine opens the profile on
    /// its own threads, and the service is found or started on the client's.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(profile: &Profile, headless: bool, failure: &ServiceFailure, wake: impl Fn() + Send + Sync + 'static) -> Result<Mailer, Fault> {
        if !through_service(profile) {
            return Mailer::here(profile, headless, wake);
        }
        let way = Way { folder: profile.path.clone(), failure: failure.clone(), links: crate::servers::links::Links::open(crate::app::APP_ID, &profile.path, profile.fixture), wake: std::sync::Arc::new(wake) };
        Ok(Mailer::Remote(Box::new(Remote { main: way.client(None), here: None, sign_in_here: false, way })))
    }

    /// A second way to the mail, beginning with one Mac: the app is on it once it's ready there.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn toward(&self, server: String) -> Option<Mailer> {
        let Mailer::Remote(r) = self else { return None };
        Some(Mailer::Remote(Box::new(Remote { main: r.way.client(Some(server)), here: None, sign_in_here: false, way: r.way.clone() })))
    }

    /// Which Mac the app reads through, and its key to them.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn links(&self) -> Option<&crate::servers::links::Links> {
        match self {
            Mailer::Embedded(_) => None,
            Mailer::Remote(r) => Some(&r.way.links),
        }
    }

    /// The mail of a service at a known address.
    #[cfg(test)]
    pub fn to(target: inbox_client::Target, profile: &std::path::Path) -> Mailer {
        let way = Way { folder: profile.to_owned(), failure: ServiceFailure::default(), links: crate::servers::links::Links::open(crate::app::APP_ID, profile, true), wake: std::sync::Arc::new(|| {}) };
        Mailer::Remote(Box::new(Remote { main: inbox_client::Client::connect(target, || {}), here: None, sign_in_here: false, way }))
    }

    /// The explicit “Sign in on this Mac too” action targets the local follower.
    pub fn sign_in_here(&mut self, here: bool) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Mailer::Remote(remote) = self { remote.sign_in_here = here; }
        #[cfg(target_arch = "wasm32")]
        let _ = here;
    }

    pub fn remote_sign_in(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if let Mailer::Remote(remote) = self { return remote.away() && !remote.sign_in_here; }
        crate::accounts::paste_sign_in()
    }

    /// The mail is another Mac's just now: a file named by its path here is nothing to it.
    pub fn away(&self) -> bool {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Mailer::Embedded(_) => false,
            #[cfg(not(target_arch = "wasm32"))]
            Mailer::Remote(r) => r.away(),
            #[cfg(target_arch = "wasm32")]
            Mailer::Remote(_) => false,
        }
    }

    /// An account may be removed from here: this window is on the computer its mail is on. (Not known
    /// before the service said hello, which refuses it then.)
    pub fn may_remove(&self) -> bool {
        self.service().is_none_or(|s| s.local)
    }

    /// The sign-in clients asked for are those of the computer this window is on.
    pub fn clients_here(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if let Mailer::Remote(remote) = self && remote.sign_in_here {
            return true;
        }
        self.may_remove()
    }

    /// What the server last said the Macs are.
    pub fn mesh(&self) -> Option<inbox_api::mesh::MeshView> {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Mailer::Embedded(_) => None,
            Mailer::Remote(r) => r.main.mesh(),
        }
    }

    /// The server's id, once it has said hello.
    pub fn server(&self) -> Option<String> {
        self.service().and_then(|s| s.server)
    }

    /// The service the page came from.
    #[cfg(target_arch = "wasm32")]
    pub fn open(_: &crate::backend::Profile, _: bool, _: &ServiceFailure, wake: impl Fn() + Send + Sync + 'static) -> Result<Mailer, Fault> {
        Ok(Mailer::Remote(Box::new(Remote { main: inbox_client::Client::connect(inbox_client::Target::new(crate::web::socket(), None), wake) })))
    }

    /// The engine in this process.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn here(profile: &Profile, headless: bool, wake: impl Fn() + Send + Sync + 'static) -> Result<Mailer, Fault> {
        inbox_engine::Engine::start(crate::backend::options(profile, headless), wake).map(Mailer::Embedded)
    }

    /// A page has no engine of its own.
    #[cfg(target_arch = "wasm32")]
    pub fn here(_: &crate::backend::Profile, _: bool, _: impl Fn() + Send + Sync + 'static) -> Result<Mailer, Fault> {
        Err(Fault::Storage)
    }

    pub fn submit(&mut self, c: Command) -> Result<u64, Fault> {
        either!(self, m => m.submit(c))
    }
    /// Nonblocking.
    pub fn try_event(&mut self) -> Option<Event> {
        either!(self, m => m.try_event())
    }
    pub fn subscribe_outgoing(&self) -> OutgoingSubscription {
        either!(self, m => m.subscribe_outgoing())
    }
    pub fn subscribe_repair(&self) -> RepairSubscription {
        either!(self, m => m.subscribe_repair())
    }
    pub fn subscribe_sign_in(&self) -> SignInSubscription {
        either!(self, m => m.subscribe_sign_in())
    }
    pub fn subscribe_drafts(&self) -> DraftSubscription {
        either!(self, m => m.subscribe_drafts())
    }
    pub fn subscribe_transfers(&self) -> TransferSubscription {
        either!(self, m => m.subscribe_transfers())
    }
    /// The engine stops, or the client leaves the service (which goes on).
    pub fn shutdown(&self) {
        either!(self, m => m.shutdown())
    }
    /// A page has nothing to wait for: the link closes in this call.
    #[cfg(target_arch = "wasm32")]
    pub fn stop_within(&mut self, _: std::time::Duration) -> bool {
        self.shutdown();
        true
    }
    #[cfg(target_arch = "wasm32")]
    pub fn join(self) {
        self.shutdown();
    }
    /// As shutdown, waiting up to `limit` (the quit path).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn stop_within(&mut self, limit: Duration) -> bool {
        either!(self, m => m.stop_within(limit))
    }
    /// Blocking, until the profile is let go.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn join(self) {
        match self {
            Mailer::Embedded(e) => e.join(),
            Mailer::Remote(c) => c.shutdown(),
        }
    }
    /// The mail is the service's: it goes on when the app quits.
    pub fn remote(&self) -> bool {
        matches!(self, Mailer::Remote(_))
    }
    /// What the service last said it is.
    pub fn service(&self) -> Option<inbox_client::Service> {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Mailer::Embedded(_) => None,
            Mailer::Remote(c) => c.service(),
        }
    }
    /// How the connection to the service stands; None for an engine in this process.
    pub fn link(&self) -> Option<inbox_client::Link> {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Mailer::Embedded(_) => None,
            Mailer::Remote(c) => Some(c.state()),
        }
    }
}

/// Why the service couldn't be started, as its search last found; None while it can be.
#[derive(Clone, Default)]
pub struct ServiceFailure(std::sync::Arc<std::sync::Mutex<Option<String>>>);

impl ServiceFailure {
    pub fn get(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn set(&self, why: String) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(why);
    }
    /// It was found. Always true (a match's guard).
    #[cfg(not(target_arch = "wasm32"))]
    fn clear(&self) -> bool {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = None;
        true
    }
}

/// Whether what ended the service would end the app as well, if it took over the mail. Not a panic of the
/// service's main thread (101): the engine doesn't run on that one.
#[cfg(not(target_arch = "wasm32"))]
fn ends_the_app_too(code: Option<i32>) -> bool {
    code != Some(101) && inbox_server::service::ended_by_a_fault(code)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod takes_over_tests {
    use super::ends_the_app_too;

    #[test]
    fn the_app_takes_over_only_from_a_service_that_couldnt_start() {
        for code in [Some(1), Some(73), Some(101), Some(inbox_server::service::HELD), Some(0)] {
            assert!(!ends_the_app_too(code), "{code:?}");
        }
        for code in [None, Some(inbox_server::service::FAULT), Some(0xC000_00FD_u32 as i32), Some(0xC000_0409_u32 as i32)] {
            assert!(ends_the_app_too(code), "{code:?}");
        }
    }
}

/// Whether no service and no engine holds a profile (their locks are free just now). Asked with
/// shared locks, so another program asking meanwhile isn't told that a service has it.
#[cfg(not(target_arch = "wasm32"))]
fn free(profile: &std::path::Path) -> bool {
    ["service.lock", "owner.lock", inbox_server::keeper::LOCK].iter().all(|name| match std::fs::OpenOptions::new().read(true).write(true).open(profile.join(name)) {
        Ok(f) => f.try_lock_shared().is_ok(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    })
}

/// A failed start in a few words, for Settings: what the service itself last said, where it ran.
#[cfg(not(target_arch = "wasm32"))]
fn why(profile: &std::path::Path, e: &inbox_server::registration::EnsureError) -> String {
    use inbox_server::registration::EnsureError as E;
    match e {
        E::Spawn(e) => e.to_string(),
        E::Timeout => "it didn't answer".to_owned(),
        _ => std::fs::read_to_string(profile.join("service.log")).ok().and_then(|t| t.lines().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim_start_matches("inbox: ").chars().take(160).collect())).unwrap_or_else(|| "it ended as it started".to_owned()),
    }
}

/// Whether a profile's mail is asked for through the service.
#[cfg(not(target_arch = "wasm32"))]
pub fn through_service(profile: &Profile) -> bool {
    if !LAB {
        return true;
    }
    let on = |v: Option<std::ffi::OsString>| v.is_some_and(|v| v == "1");
    profile.fixture && !profile.disposable && on(inbox_api::lab_var_os!("INBOX_SERVICE")) && !on(inbox_api::lab_var_os!("INBOX_EMBEDDED"))
}

/// This build, as the service it starts records itself: an app of another build stops that service
/// and starts its own.
#[cfg(not(target_arch = "wasm32"))]
pub fn version() -> String {
    inbox_api::lab_var!("INBOX_TEST_VERSION").unwrap_or_else(|_| crate::native::version())
}

/// The profile's service, found or started. Blocking: for the client's thread.
#[cfg(not(target_arch = "wasm32"))]
fn ensure(profile: &std::path::Path) -> Result<inbox_server::registration::Registration, inbox_server::registration::EnsureError> {
    use inbox_server::registration as r;
    let exe = std::env::current_exe().map_err(r::EnsureError::Spawn)?;
    inbox_engine::private_folder(profile).map_err(r::EnsureError::Spawn)?;
    r::ensure(&exe, profile, &version(), inbox_server::PROTOCOL, &[SERVE.into()], START_WITHIN)
}

/// Asks the profile's service to stop, waiting up to `limit` for it to have. False when it hasn't:
/// it was asked, and goes on stopping.
#[cfg(not(target_arch = "wasm32"))]
pub fn stop_service(profile: &std::path::Path, limit: Duration) -> bool {
    let Some(r) = inbox_server::registration::read(profile) else {
        // One that a fault has ended would be started again in a while.
        inbox_server::keeper::let_go(profile, None);
        return true;
    };
    let (done, stopped) = std::sync::mpsc::channel();
    let profile = profile.to_path_buf();
    let asking = std::thread::Builder::new().name("inbox-stop".into()).spawn(move || {
        let exe = std::env::current_exe().ok();
        let _heard = done.send(inbox_server::registration::stop(&profile, &r, exe.as_deref()).is_ok());
    });
    asking.is_ok() && stopped.recv_timeout(limit).unwrap_or(false)
}

/// What is read from the profile's folder itself, with no engine: the app does this at launch and
/// when the mail can't be opened. A browser has no folder.
#[cfg(not(target_arch = "wasm32"))]
pub use inbox_engine::{SCHEMA, check_profile, google_built_in, microsoft_built_in, profile_facts, start_failure};
#[cfg(target_arch = "wasm32")]
mod nowhere {
    use inbox_api::{ProfileCheck, ProfileFacts, StartFailure};
    use std::path::Path;
    pub fn check_profile(_: &Path) -> ProfileCheck {
        ProfileCheck::Missing
    }
    pub fn profile_facts(_: &Path) -> ProfileFacts {
        ProfileFacts::default()
    }
    pub fn start_failure(_: &Path) -> Option<StartFailure> {
        None
    }
    pub fn microsoft_built_in() -> bool {
        false
    }
    pub fn google_built_in() -> bool {
        false
    }
}
#[cfg(target_arch = "wasm32")]
pub use nowhere::*;
