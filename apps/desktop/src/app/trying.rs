//! A try-out of the first run (`scripts/try-onboarding.sh`): adding an account is played in the app,
//! so an address and a password typed there go nowhere. Everything that would look one up, sign one
//! in, keep a key or ask an AI is answered here instead of by the engine, and links to a provider's
//! pages don't open. Only a test build has it.

use super::*;
use inbox_api::{Discovery, DiscoverySource, ProviderKind, Security, ServerSetting, SignIn, TestedImap, UsernameForm};

/// What's been asked and when it's answered, the soonest first.
#[derive(Default)]
pub(crate) struct Trying {
    asked: u64,
    due: Vec<(Instant, u64, Result<Answer, Fault>)>,
}

/// Ids far from the engine's own.
const FIRST: u64 = 1 << 60;

/// What an address is, from the app's own table; a made-up server for a domain it doesn't know.
fn known(address: &str) -> Discovery {
    let d = inbox_engine::known_provider(address);
    if d.provider != ProviderKind::Unknown {
        return Discovery { complete: true, reason: None, ..d };
    }
    let Some((_, domain)) = address.trim().rsplit_once('@').filter(|(n, d)| !n.is_empty() && d.contains('.')) else {
        return Discovery { complete: true, reason: Some("invalidAddress"), ..d };
    };
    let server = |kind: &str, port: u16| vec![ServerSetting { host: format!("{kind}.{domain}"), port, security: Security::Implicit, username: UsernameForm::Address }];
    Discovery { provider: ProviderKind::Imap, sign_in: SignIn::Password { app_password: None }, imap: server("imap", 993), smtp: server("smtp", 465), source: DiscoverySource::Autoconfig, complete: true, reason: None, ..d }
}

impl Trying {
    /// The answer to `c`, and after how long; None where the engine may have it.
    fn answer(c: &Command) -> Option<(u64, Result<Answer, Fault>)> {
        Some(match c {
            Command::DiscoverAccount { address } => (450, Ok(Answer::DiscoveredAccount { discovery: known(address), google_clients: Vec::new() })),
            Command::Discover { address } => (450, Ok(Answer::Discovered(known(address)))),
            Command::PrepareImap { .. } => (1300, Ok(Answer::Prepared(TestedImap(Default::default())))),
            Command::AddPrepared(_) => (500, Ok(Answer::Configured)),
            Command::DiscardPrepared(_) => (0, Ok(Answer::Configured)),
            // A sign-in in the browser, a client of one's own, a key, a model: nothing here has any.
            Command::Add(_)
            | Command::AuthorizeGoogleModify { .. }
            | Command::MoveGoogleAccount { .. }
            | Command::AddGoogleClient { .. }
            | Command::SetImapPassword { .. }
            | Command::AiKeySet { .. }
            | Command::AiTestProvider { .. }
            | Command::AiFetchModels { .. }
            | Command::ConnectOpenCode { .. }
            | Command::StartOpenCode => (300, Err(Fault::Offline)),
            _ => return None,
        })
    }
}

impl App {
    /// The first run as a new person meets it, over the demo's mail.
    pub(crate) fn try_out(&mut self) {
        self.trying = Some(Trying::default());
        self.onboard.trying = true;
        self.onboard.shown = true;
    }

    /// In a try-out, takes `c` in place of the engine: the id its answer comes with. None: the
    /// engine has it.
    pub(super) fn played(&mut self, c: &Command) -> Option<u64> {
        let trying = self.trying.as_mut()?;
        let (after, answer) = Trying::answer(c)?;
        trying.asked += 1;
        let id = FIRST + trying.asked;
        trying.due.push((Instant::now() + Duration::from_millis(after), id, answer));
        Some(id)
    }

    /// The next answer that's due, as the engine's own would come.
    pub(super) fn played_event(&mut self) -> Option<EngineEvent> {
        let due = &mut self.trying.as_mut()?.due;
        let n = due.iter().position(|(at, ..)| *at <= Instant::now())?;
        let (_, id, result) = due.remove(n);
        Some(EngineEvent::Reply { id, result })
    }

    /// One is on its way: the window looks again soon.
    pub(super) fn playing(&self) -> bool {
        self.trying.as_ref().is_some_and(|t| !t.due.is_empty())
    }
}
