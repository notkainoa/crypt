//! What the Accounts settings and the add account form hold between frames: the form's
//! fields (the password in a secure field, wiped as soon as it's been handed to the engine or
//! the form closes), where a test, an add or a Google sign-in stands, and which account's
//! removal is being confirmed. The engine does the connecting and the signing in; nothing here
//! touches the network or the disk.

use inbox_api::{Fault, GoogleInput, ImapInput, MailIdentity, Tls};
use rune::TextEdit;
use zeroize::Zeroizing;

/// How the form is signing the account in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// With a password, to the account's own server.
    Imap,
    /// With Google in the browser.
    Google,
    /// With Microsoft in the browser.
    Microsoft,
}

/// How the form's connection is secured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Tls,
    Starttls,
}

impl Security {
    pub const ALL: [Security; 2] = [Security::Tls, Security::Starttls];

    pub fn name(self) -> &'static str {
        match self {
            Security::Tls => "TLS",
            Security::Starttls => "STARTTLS",
        }
    }

    /// The port this security uses unless the person says otherwise.
    pub fn port(self) -> u16 {
        match self {
            Security::Tls => 993,
            Security::Starttls => 143,
        }
    }

    fn tls(self) -> Tls {
        match self {
            Security::Tls => Tls::Implicit,
            Security::Starttls => Tls::Starttls,
        }
    }

    /// And on the outgoing server.
    pub fn out_port(self) -> u16 {
        match self {
            Security::Tls => 465,
            Security::Starttls => 587,
        }
    }
}

/// Where the form's test or add stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Editing,
    /// Continue asked the engine what the address is (Discover: two seconds at most).
    Looking,
    Testing,
    Adding,
    /// Google sign-in has started; the browser hasn't been handed the page yet.
    Opening,
    /// The browser has the sign-in page and will hand the result back on its own.
    Browser,
    /// The browser can't hand the result back (its port is taken): the person pastes the
    /// address it ended up on.
    Paste,
    /// The result is with the engine, which is finishing the sign-in.
    Finishing,
    /// The engine refused, with its reason.
    Failed(Fault),
    /// The form isn't complete: which field, and what to do about it.
    Incomplete(Field, &'static str),
}

/// Where adding an account stands: the address alone first; then, from what the address is,
/// the browser (Google) or the password (everything else).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Address,
    /// A client of the person's own (Google's ID and secret, Microsoft's registration), added now.
    Client,
    Google,
    Password,
}

/// What an address's mail is, as `discover` found it.
#[derive(Clone, Debug, PartialEq)]
pub enum Provider {
    Google,
    /// Outlook, Hotmail, Live, and domains hosted by Microsoft 365: Microsoft's sign-in.
    Microsoft,
    Imap {
        host: String,
        port: u16,
        security: Security,
        /// The username is the address's local part (else the whole address).
        local_username: bool,
        /// A username the provider gives as it is (neither the address nor its local part).
        username: Option<String>,
        app_password: Option<AppPassword>,
    },
}

/// A provider that takes an app-specific password, not the account's own: the sentence, and
/// where to make one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPassword {
    pub words: &'static str,
    pub url: String,
}

/// Google's page for making an app password.
const GOOGLE_APP_PASSWORDS: &str = inbox_api::GOOGLE_APP_PASSWORDS;

#[derive(Clone, Debug, PartialEq)]
pub struct Discovery {
    pub provider: Provider,
    /// How the engine found it: "known", "autoconfig", "mx", "srv" or "guess".
    pub source: &'static str,
    /// What the form says about it before the password ("Couldn't find the mail server for
    /// example.com. Fill it in below."), when there's something to say.
    pub note: Option<String>,
    /// Show the editable server settings when discovery needs help or DNS named the servers.
    pub open_server: bool,
    /// Its outgoing server as found (host, port, STARTTLS), set up with the account (IMAP).
    pub smtp: Option<(String, u16, bool)>,
    /// Google's mail reached with an app password instead, where the person chooses that (or
    /// this build has no sign-in of its own): its servers and where one is made.
    pub by_password: Option<Box<Discovery>>,
    /// The provider's id (`inbox_api::providers`), where discovery knows it by name.
    pub id: Option<String>,
    /// The provider has no IMAP at all: the address step says so, and there's no password step.
    pub no_imap: bool,
}

/// Its password was turned down: Aplos waits to try it again, or asks for it. Nothing but the person's
/// own press has it tried sooner: some servers lock an account that is tried over and over.
pub fn refused(a: &inbox_api::Account) -> bool {
    a.sync == inbox_api::SyncState::SignInNeeded || a.trouble.as_ref().and_then(|t| t.reason) == Some("signInUnsure")
}

/// Whether what is being added is this account's mailbox (the engine says so for good, by the same
/// rule: `mailbox_here`).
pub fn is_that(a: &inbox_api::Account, c: &ImapInput) -> bool {
    let gmail = inbox_api::rewrites_from(&c.host);
    let server = match a.server.as_deref() {
        Some(s) => s.eq_ignore_ascii_case(&c.host) || gmail && inbox_api::rewrites_from(s),
        None => gmail && a.info.kind == "google",
    };
    server && a.info.address.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(&c.user))
}

/// The engine's Discover (round 5) as the form takes it: Google, Microsoft, or an IMAP server
/// with its settings, the kind of password and where an app password is made; what to say when
/// it couldn't tell (not found, out of time), with the server fields open then.
pub fn from_engine(d: inbox_api::Discovery) -> Discovery {
    use inbox_api::{DiscoverySource, ProviderKind, SignIn, UsernameForm};
    let domain = d.address.rsplit('@').next().unwrap_or("").to_ascii_lowercase();
    let source = match d.source {
        DiscoverySource::KnownProvider => "known",
        DiscoverySource::Autoconfig => "autoconfig",
        DiscoverySource::Mx => "mx",
        DiscoverySource::Srv => "srv",
        DiscoverySource::Guess => "guess",
    };
    let imap = |app_password: Option<AppPassword>| {
        let first = d.imap.first();
        let (local_username, username) = match first.map(|s| &s.username) {
            Some(UsernameForm::LocalPart) => (true, None),
            Some(UsernameForm::Literal(u)) => (false, Some(u.clone())),
            _ => (false, None),
        };
        Provider::Imap {
            host: first.map(|s| s.host.clone()).unwrap_or_default(),
            port: first.map_or(993, |s| s.port),
            security: match first.map(|s| s.security) {
                Some(inbox_api::Security::Starttls) => Security::Starttls,
                _ => Security::Tls,
            },
            local_username,
            username,
            app_password,
        }
    };
    let smtp = d.smtp.first().map(|s| (s.host.clone(), s.port, s.security == inbox_api::Security::Starttls));
    let srv = d.source == DiscoverySource::Srv || d.smtp_source == Some(DiscoverySource::Srv);
    let mut by_password = None;
    let provider = match d.provider {
        ProviderKind::Google => {
            let app = AppPassword { words: crate::words::APP_PASSWORD_GMAIL, url: GOOGLE_APP_PASSWORDS.to_owned() };
            by_password = (!d.imap.is_empty()).then(|| Box::new(Discovery { provider: imap(Some(app)), source, note: None, open_server: srv, smtp: smtp.clone(), by_password: None, id: d.provider_id.clone(), no_imap: false }));
            Provider::Google
        }
        ProviderKind::Microsoft => Provider::Microsoft,
        ProviderKind::Imap | ProviderKind::Unknown => imap(match &d.sign_in {
            SignIn::Password { app_password: Some(p) } => Some(AppPassword { words: if p.needs_two_factor { crate::words::APP_PASSWORD_TWO_STEP } else { crate::words::APP_PASSWORD }, url: p.page.clone() }),
            _ => None,
        }),
    };
    // Found (a known provider, its own autoconfig, MX, SRV): nothing to say. Not found or out of
    // time: say so, and the server fields open, with a guess where there is one. A guess that answered
    // is shown as well: the person sees where their password goes before it does.
    let guessed = matches!(d.source, DiscoverySource::Guess);
    let unsure = matches!(d.provider, ProviderKind::Unknown) || guessed && d.reason.is_some() || (!d.complete && d.imap.is_empty());
    // A provider that names its server or its user name per account (in its control panel, or an
    // account ID): the fields open for the person to fill in, with the provider's note.
    let record = d.provider_id.as_deref().and_then(inbox_api::providers::by_id);
    let own_username = matches!(d.imap.first().map(|s| &s.username), Some(UsernameForm::Literal(u)) if u.is_empty());
    let own_server = d.reason == Some("accountServer");
    let note = match d.reason {
        Some("bridgeRequired") => Some(crate::words::BRIDGE.to_owned()),
        Some("timeout") => Some(crate::words::fill(crate::words::NO_SERVER_TIMEOUT, &[("domain", &domain)])),
        Some("noImap") => Some(record.and_then(|p| p.note).map_or_else(|| crate::words::fill(crate::words::NO_IMAP, &[("name", record.map_or("This provider", |p| p.name))]), str::to_owned)),
        _ if own_server || own_username => record.and_then(|p| p.note).map(str::to_owned),
        _ if unsure => Some(crate::words::fill(crate::words::NO_SERVER_FOUND, &[("domain", &domain)])),
        _ if guessed => Some(crate::words::fill(crate::words::SERVER_GUESSED, &[("domain", &domain)])),
        _ => None,
    };
    let bridge = d.reason == Some("bridgeRequired");
    Discovery { provider, source, note, open_server: srv || unsure || guessed || own_server || own_username || bridge, smtp, by_password, id: d.provider_id, no_imap: d.reason == Some("noImap") }
}

/// A test profile's Gmail servers are its stand-in's (INBOX_GMAIL_IMAP and INBOX_GMAIL_SMTP,
/// host:port, implicit TLS), never Google's.
pub fn stand_in_gmail(d: &mut Discovery, fixture: bool) {
    if !fixture {
        return;
    }
    let at = |v: Result<String, std::env::VarError>| v.ok().and_then(|v| v.rsplit_once(':').and_then(|(h, p)| p.parse::<u16>().ok().map(|p| (h.to_owned(), p))));
    if let (Some((h, p)), Provider::Imap { host, port, .. }) = (at(inbox_api::lab_var!("INBOX_GMAIL_IMAP")), &mut d.provider) {
        (*host, *port) = (h, p);
    }
    if let Some((h, p)) = at(inbox_api::lab_var!("INBOX_GMAIL_SMTP")) {
        d.smtp = Some((h, p, false));
    }
}

/// A test profile's other known providers (iCloud, Yahoo, Fastmail, …, by name or MX) reach a
/// stand-in too when INBOX_TEST_IMAP and INBOX_TEST_SMTP name one (host:port, implicit TLS).
pub fn stand_in_imap(d: &mut Discovery, fixture: bool) {
    if !fixture || !matches!(d.source, "known" | "mx") {
        return;
    }
    let at = |v: Result<String, std::env::VarError>| v.ok().and_then(|v| v.rsplit_once(':').and_then(|(h, p)| p.parse::<u16>().ok().map(|p| (h.to_owned(), p))));
    // Only servers the provider names (Proton's, behind its Bridge, are the person's to type).
    if let (Some((h, p)), Provider::Imap { host, port, security, .. }) = (at(inbox_api::lab_var!("INBOX_TEST_IMAP")), &mut d.provider)
        && !host.is_empty()
    {
        (*host, *port, *security) = (h, p, Security::Tls);
    }
    if let Some((h, p)) = at(inbox_api::lab_var!("INBOX_TEST_SMTP")).filter(|_| d.smtp.is_some()) {
        d.smtp = Some((h, p, false));
    }
}

/// Where letters typed on a control are going: to a field asked for the keys (and the frames
/// it's waited for them), or nowhere on the control that has them (its key).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typing {
    Field(Field, u8),
    On(String),
}

/// A field of the form, for edits and focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    Address,
    Server,
    Port,
    Username,
    /// The outgoing server (blank: the account only receives) and its port.
    OutServer,
    OutPort,
    Password,
    /// The address the browser ended up on, for a sign-in it couldn't hand back.
    Redirect,
    /// A Google client's ID and secret.
    ClientId,
    ClientSecret,
    /// Another address of an account's, typed on its page in Settings.
    OwnAddress,
}

pub struct Form {
    pub kind: Kind,
    /// Where adding stands (the address first).
    pub step: Step,
    /// What the address's mail is, once Continue has asked.
    pub discovery: Option<Discovery>,
    /// Signing an existing account in again: its name, and the form shows no fields.
    pub reauth: Option<String>,
    /// And its id: another account can have that name.
    pub reauth_id: Option<String>,
    /// What is asked for is its outgoing server's own password.
    pub outgoing: bool,
    /// That account's address, for saying which account Google must sign in as (7R5).
    pub reauth_address: Option<String>,
    /// A sign-in that didn't finish the last time Inbox ran: the address step says so once, until
    /// Continue.
    pub unfinished: Option<String>,
    /// Allowing this Google account (its id) to change its mail, through the same sign-in.
    pub modify: Option<String>,
    /// The pasted address, cleared once it's been handed to the engine.
    pub redirect: TextEdit,
    pub name: TextEdit,
    pub address: TextEdit,
    pub server: TextEdit,
    pub port: TextEdit,
    pub username: TextEdit,
    pub password: TextEdit,
    pub security: Security,
    pub out_server: TextEdit,
    pub out_port: TextEdit,
    pub out_security: Security,
    /// The person typed these themselves, so the form stops filling them in.
    pub port_set: bool,
    pub username_set: bool,
    pub server_set: bool,
    pub out_server_set: bool,
    pub out_port_set: bool,
    /// The server settings are open (the person asked, or a problem names one of them).
    pub show_server: bool,
    pub status: Status,
    /// The engine request the status waits on.
    pub request: Option<u64>,
    /// A client of the person's own: its ID and its secret (a secure field).
    pub client_id: TextEdit,
    pub client_secret: TextEdit,
    /// One more address of an account's, as typed on its page.
    pub own_address: TextEdit,
    /// The client this sign-in uses (its ID).
    pub client: Option<String>,
    /// The provider's page for making an app password was opened from this step.
    pub app_page_opened: bool,
    /// "Other ways to connect" is open.
    pub ways_open: bool,
    /// "Other ways to connect" was pressed on the address step: the next step opens with its ways
    /// shown, and Google's or Microsoft's sign-in isn't opened by itself.
    pub ways_first: bool,
    /// The address's domain is one letter from a provider's own (this one): nothing goes on, and no
    /// password is asked for, until the person takes that or says the address is right. A domain
    /// like that may be anybody's.
    pub typo: Option<&'static str>,
    /// The address (lower case) the person said is right as it is.
    pub meant: Option<String>,
    /// A Microsoft address's registration step shows the registration form: the person chose to
    /// use their own app registration (before that, one sentence and the link).
    pub ms_own: bool,
    /// Whose mail the address is, as the sheet shows it now: its logo, its colour and its words.
    /// It follows `target`, a frame after the typing, so the change animates and the typing
    /// doesn't.
    pub look: Option<Look>,
    /// The lookup of an address whose domain isn't a provider's own (its MX), while it's waited
    /// for or due.
    pub lookup: Option<Lookup>,
    /// The engine's last answer for an address (lookup or Continue): Continue takes it at once
    /// while it's the address in the field.
    pub peeked: Option<Peeked>,
    /// Continue was pressed with the provider shown: Google's or Microsoft's sign-in opens as
    /// soon as its step does (one press, not two).
    pub go_on: bool,
}

/// Whose mail an address is, as the add-your-mail steps show it.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// The provider's id (`inbox_api::providers`).
    pub id: String,
    /// What it's called here: "Google Workspace" for a domain of one's own at Google.
    pub name: String,
}

/// A lookup of what an address is, as it's typed.
#[derive(Clone, Debug)]
pub struct Lookup {
    pub address: String,
    /// When it's sent (the app's clock): at once for a provider's own domain, else once the
    /// typing has paused.
    pub due: f64,
    pub request: Option<u64>,
    /// Its time came, but the address looks like a slip: nobody is asked about it before the person was.
    pub held: bool,
    /// It has run long enough to say so ("Looking up example.com…").
    pub said: bool,
}

/// The engine's answer for an address.
#[derive(Clone, Debug)]
pub struct Peeked {
    pub address: String,
    pub answer: inbox_api::Discovery,
    /// The person's clients that fit it (a Google address).
    pub fits: Option<Vec<String>>,
}

/// How long the typing pauses before an address at a domain of its own is looked up.
pub const LOOKUP_PAUSE: f64 = 0.35;
/// How long a lookup runs before the sheet says it's looking.
pub const LOOKUP_SAID: f64 = 0.3;

/// An address whose domain is whole enough to look up: something@name.tld, two letters at least
/// after the last dot.
pub fn looks_complete(a: &str) -> bool {
    looks_like_address(a) && a.rsplit('.').next().is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
}

impl Form {
    /// Whose mail the address in the field is known to be: a provider's (`Some(Some)`), its own
    /// domain or the engine's answer for this address; no provider's (`Some(None)`), the engine
    /// answered for it and named none; or not known yet (`None`), the domain still being written
    /// or its lookup not answered.
    pub fn recognised(&self) -> Option<Option<Look>> {
        let address = self.address.text.trim();
        if !looks_complete(address) {
            return None;
        }
        if let Some(p) = self.peeked.as_ref().filter(|p| p.address.eq_ignore_ascii_case(address)) {
            let known = p.answer.provider_id.as_deref().and_then(inbox_api::providers::by_id);
            return Some(known.map(|pr| Look { id: pr.id.to_owned(), name: p.answer.provider_name.clone().unwrap_or_else(|| pr.name.to_owned()) }));
        }
        inbox_api::providers::of_address(address).map(|pr| Some(Look { id: pr.id.to_owned(), name: pr.name.to_owned() }))
    }

    /// Whose the sheet shows the address to be: what it's recognised as. Until then (the part
    /// after the "@" being edited, or its lookup out), the provider shown stays, so one provider
    /// changes straight to another; with no domain at all (no "@" left, the field cleared too),
    /// or more than one "@" (two addresses run together: not one provider's), no one's.
    pub fn target(&self) -> Option<Look> {
        if self.address.text.matches('@').count() != 1 {
            return None;
        }
        self.recognised().unwrap_or_else(|| self.look.clone())
    }

    /// A lookup is running for the address in the field.
    pub fn looking_up(&self) -> bool {
        let address = self.address.text.trim();
        self.lookup.as_ref().is_some_and(|l| l.request.is_some() && l.address.eq_ignore_ascii_case(address))
    }
}

impl Default for Form {
    fn default() -> Self {
        Form {
            kind: Kind::Google,
            step: Step::Address,
            discovery: None,
            reauth: None,
            reauth_id: None,
            outgoing: false,
            reauth_address: None,
            unfinished: None,
            modify: None,
            redirect: TextEdit::new(""),
            name: TextEdit::new(""),
            address: TextEdit::new(""),
            server: TextEdit::new(""),
            port: TextEdit::new(Security::Tls.port().to_string()),
            username: TextEdit::new(""),
            password: TextEdit::new("").secure(),
            security: Security::Tls,
            out_server: TextEdit::new(""),
            out_port: TextEdit::new(Security::Tls.out_port().to_string()),
            out_security: Security::Tls,
            port_set: false,
            username_set: false,
            server_set: false,
            out_server_set: false,
            out_port_set: false,
            show_server: false,
            status: Status::Editing,
            request: None,
            client_id: TextEdit::new(""),
            client_secret: TextEdit::new("").secure(),
            own_address: TextEdit::new(""),
            client: None,
            app_page_opened: false,
            ways_open: false,
            ways_first: false,
            typo: None,
            meant: None,
            ms_own: false,
            look: None,
            lookup: None,
            peeked: None,
            go_on: false,
        }
    }
}

/// No password typed.
pub const NO_PASSWORD: &str = "Fill in the password.";

impl Form {
    pub fn edit(&mut self, field: Field) -> &mut TextEdit {
        match field {
            Field::Name => &mut self.name,
            Field::Address => &mut self.address,
            Field::ClientId => &mut self.client_id,
            Field::ClientSecret => &mut self.client_secret,
            Field::OwnAddress => &mut self.own_address,
            Field::Server => &mut self.server,
            Field::Port => &mut self.port,
            Field::Username => &mut self.username,
            Field::OutServer => &mut self.out_server,
            Field::OutPort => &mut self.out_port,
            Field::Password => &mut self.password,
            Field::Redirect => &mut self.redirect,
        }
    }

    /// A field changed: keep the defaults that follow it, and forget a result the change made
    /// stale.
    pub fn edited(&mut self, field: Field) {
        match field {
            Field::Address => {
                self.typo = None;
                let address = self.address.text.trim().to_owned();
                if !self.username_set {
                    self.username.replace_text(address.clone());
                }
                // The server from the address, until the person types their own.
                if !self.server_set {
                    self.server.replace_text(guess_server(&address).unwrap_or_default());
                }
            }
            Field::Server => self.server_set = !self.server.text.trim().is_empty() && Some(self.server.text.trim().to_owned()) != guess_server(self.address.text.trim()),
            Field::Username => self.username_set = !self.username.text.is_empty() && self.username.text != self.address.text,
            Field::Port => self.port_set = self.port.text != self.security.port().to_string(),
            Field::OutServer => self.out_server_set = !self.out_server.text.trim().is_empty(),
            Field::OutPort => self.out_port_set = self.out_port.text != self.out_security.out_port().to_string(),
            // A sign-in in progress keeps its state while the address is pasted.
            Field::Redirect | Field::OwnAddress => return,
            // The download Google offers, pasted whole into either field: both filled.
            Field::ClientId | Field::ClientSecret => {
                let pasted = if field == Field::ClientId { self.client_id.text.clone() } else { self.client_secret.text.clone() };
                match crate::clients::from_download(&pasted) {
                    Some(Ok((id, secret))) => {
                        self.client_id.replace_text(id);
                        self.client_secret.replace_text(secret);
                    }
                    // A download that isn't a Desktop client's (or doesn't read): out of the
                    // field at once (it holds the secret, and the ID field isn't secure), and why.
                    Some(Err(why)) => {
                        self.edit(field).replace_text(String::new());
                        self.status = Status::Incomplete(field, why);
                        return;
                    }
                    None => {}
                }
            }
            _ => {}
        }
        if !self.busy() {
            self.status = Status::Editing;
        }
    }

    pub fn set_security(&mut self, s: Security) {
        self.security = s;
        if !self.port_set {
            self.port.replace_text(s.port().to_string());
        }
        if !self.busy() {
            self.status = Status::Editing;
        }
    }

    pub fn set_out_security(&mut self, s: Security) {
        self.out_security = s;
        if !self.out_port_set {
            self.out_port.replace_text(s.out_port().to_string());
        }
        if !self.busy() {
            self.status = Status::Editing;
        }
    }

    /// Whether the address has to be asked about before anything goes on from it (`typo`).
    pub fn ask_typo(&mut self) -> bool {
        let address = self.address.text.trim();
        self.typo = near_miss(address).filter(|_| self.slips(address));
        self.typo.is_some()
    }
    /// Whether the address looks like a slip and the person hasn't said that it's right.
    pub fn slips(&self, address: &str) -> bool {
        near_miss(address).is_some() && self.meant.as_deref() != Some(address.to_ascii_lowercase().as_str())
    }

    /// The person says so: it isn't asked about again.
    pub fn address_is_right(&mut self) {
        (self.typo, self.meant) = (None, Some(self.address.text.trim().to_ascii_lowercase()));
    }

    pub fn busy(&self) -> bool {
        matches!(self.status, Status::Looking | Status::Testing | Status::Adding | Status::Opening | Status::Browser | Status::Paste | Status::Finishing)
    }

    /// A Google sign-in is under way and can still be called off.
    pub fn signing_in(&self) -> bool {
        matches!(self.status, Status::Opening | Status::Browser | Status::Paste)
    }

    /// The Google sign-in's input: the account's name as the engine takes it (the typed name,
    /// else "Google", made unique among `taken`), the client configuration's path and, for a
    /// fixture profile only, a loopback stand-in for Google's servers. An account signed in
    /// again is named by its id, which is how the engine knows it.
    pub fn google_input(&self, taken: &[String], config: Option<&std::path::Path>, base: Option<String>) -> Result<GoogleInput, (Field, &'static str)> {
        let Some(config) = config else { return Err((Field::Name, NO_GOOGLE)) };
        let name = match self.reauth_id.as_ref().or(self.reauth.as_ref()) {
            Some(name) => name.clone(),
            None => {
                // The engine takes names as typed, spaces and all.
                let typed = self.name.text.trim().to_owned();
                if !typed.is_empty() && taken.iter().any(|t| t.eq_ignore_ascii_case(&typed)) {
                    return Err((Field::Name, "There's already an account with that name."));
                }
                if typed.is_empty() {
                    (1..).map(|n| if n == 1 { "Google".to_owned() } else { format!("Google-{n}") }).find(|c| !taken.iter().any(|t| t.eq_ignore_ascii_case(c))).unwrap_or_default()
                } else {
                    typed
                }
            }
        };
        Ok(GoogleInput { name, oauth_config: config.to_path_buf(), api_base: base, paste: paste_sign_in() })
    }

    /// The account's name as the engine takes it (letters, digits, - and _): the typed name,
    /// else the address's local part.
    pub fn engine_name(&self) -> String {
        let typed = self.name.text.trim();
        if typed.is_empty() { self.address.text.split('@').next().unwrap_or("").to_owned() } else { typed.to_owned() }
    }

    /// Who the account's mail is from and to: the email as typed, else the username when it
    /// looks like an address, and the account's name.
    pub fn identity(&self) -> Option<MailIdentity> {
        let typed = self.address.text.trim();
        let user = self.username.text.trim();
        let address = if typed.contains('@') { typed } else if user.contains('@') { user } else { return None };
        Some(MailIdentity { name: self.engine_name(), address: address.to_owned() })
    }

    /// The connection input, the password copied out once into memory that's wiped when the
    /// engine drops it; or what's missing. A fixture profile (every headless or isolated run)
    /// only connects to a server on this computer: it trusts `ca` and keeps the password in a
    /// file beside the profile, so automated runs never reach the keychain.
    pub fn input(&self, fixture: bool, ca: Option<std::path::PathBuf>) -> Result<ImapInput, (Field, &'static str)> {
        let name = self.engine_name();
        let host = self.server.text.trim().to_owned();
        let user = self.username.text.trim().to_owned();
        let typed = self.address.text.trim();
        if typed.is_empty() && user.is_empty() {
            return Err((Field::Address, "Fill in your email address."));
        }
        if let Some(why) = Some(typed).filter(|t| !t.is_empty()).and_then(address_problem) {
            return Err((Field::Address, why));
        }
        if name.is_empty() {
            return Err((Field::Name, "Give the account a name."));
        }
        if host.is_empty() {
            return Err((Field::Server, "Fill in the server."));
        }
        let port = self.port.text.trim().parse::<u16>().ok().filter(|p| *p > 0).ok_or((Field::Port, "The port is a number, like 993."))?;
        if user.is_empty() {
            return Err((Field::Username, "Fill in the username."));
        }
        // Gmail or Google Workspace: Google shows the app password in groups of four.
        let google = matches!(self.discovery.as_ref().map(|d| &d.provider), Some(Provider::Google));
        let password = password_letters(google, &self.password.text);
        if password.is_empty() {
            return Err((Field::Password, NO_PASSWORD));
        }
        if fixture && !source_is_loopback(&host) {
            return Err((Field::Server, "A test profile only adds a server on this Mac."));
        }
        // The outgoing server as the settings have it: the person's own choice where they can
        // change it, and blank there for an account that only receives.
        let known = self.known();
        let out = self.out_server.text.trim().to_owned();
        let smtp = if out.is_empty() {
            None
        } else {
            let port = self.out_port.text.trim().parse::<u16>().ok().filter(|p| *p > 0).ok_or((Field::OutPort, "The port is a number, like 465."))?;
            if fixture && !source_is_loopback(&out) && !known {
                return Err((Field::OutServer, "A test profile only adds a server on this Mac."));
            }
            Some(inbox_api::SmtpServer { host: out, port, tls: self.out_security.tls(), chosen: !known })
        };
        Ok(ImapInput {
            name,
            host,
            user,
            port,
            tls: self.security.tls(),
            password,
            test_ca: ca.filter(|_| fixture),
            fixture_secret_file: fixture,
            receive_only: smtp.is_none() && !known,
            smtp,
        })
    }

    /// The server it will connect to, for the sentences ("imap.example.com didn't answer.").
    pub fn host(&self) -> String {
        let h = self.server.text.trim();
        if h.is_empty() { "The server".to_owned() } else { h.to_owned() }
    }

    /// What a password signs in to: the address's own server, or Google's by an app password.
    pub fn by_password(&self) -> Option<&Discovery> {
        let d = self.discovery.as_ref()?;
        if matches!(d.provider, Provider::Imap { .. }) { Some(d) } else { d.by_password.as_deref() }
    }

    /// The provider is one the engine knows: its servers are what they are, with no settings.
    pub fn known(&self) -> bool {
        self.by_password().is_some_and(|d| d.source == "known")
    }

    /// The app password a provider wants, if the address's provider is one.
    pub fn app_password(&self) -> Option<AppPassword> {
        match self.by_password() {
            Some(Discovery { provider: Provider::Imap { app_password, .. }, .. }) => app_password.clone(),
            _ => None,
        }
    }

    /// The app password is the "only with two-step sign-in" kind: the provider takes the account's
    /// usual password as well.
    pub fn two_step(&self) -> bool {
        self.app_password().is_some_and(|p| p.words == crate::words::APP_PASSWORD_TWO_STEP)
    }

    /// Signing in with a password: the step, its servers filled in from what was found (the
    /// person's own edits kept), the keys in the password.
    pub fn use_password(&mut self) {
        let Some(d) = self.by_password().cloned() else { return };
        let Provider::Imap { host, port, security, local_username, username, .. } = d.provider else { return };
        let address = self.address.text.trim().to_owned();
        self.kind = Kind::Imap;
        self.step = Step::Password;
        self.status = Status::Editing;
        self.ways_open = false;
        if !self.server_set {
            self.server.replace_text(host);
        }
        self.security = security;
        if !self.port_set {
            self.port.replace_text(port.to_string());
        }
        if !self.username_set {
            self.username.replace_text(match username {
                Some(u) => u,
                None if local_username => address.split('@').next().unwrap_or("").to_owned(),
                None => address,
            });
        }
        let found = d.smtp.unwrap_or_default();
        // Open only when the engine couldn't tell, or where the password would go to an outgoing
        // server on another domain: that is the person's to see first.
        self.show_server = d.open_server || d.source != "known" && !same_domain(&found.0, self.server.text.trim());
        if !self.out_server_set {
            self.out_security = if found.2 { Security::Starttls } else { Security::Tls };
            self.out_server.replace_text(found.0);
            if !self.out_port_set {
                self.out_port.replace_text(if found.1 > 0 { found.1 } else { self.out_security.out_port() }.to_string());
            }
        }
        self.address.focused = false;
        self.password.focused = true;
    }

    /// Forgets the password and any pasted address: the secure field wipes its buffers as it's
    /// dropped.
    pub fn forget_password(&mut self) {
        self.forget_secrets();
        // Its ID too: not kept past the sheet.
        self.client_id = TextEdit::new("");
    }

    /// Back a step in the sheet: the password and a client's secret go, a client's ID (not a
    /// secret) stays for the person to go on with (7N4).
    pub fn forget_secrets(&mut self) {
        self.password = TextEdit::new("").secure();
        self.redirect = TextEdit::new("");
        self.client_secret = TextEdit::new("").secure();
    }
}

/// The server turned the password down, with a reason of its own or without.
pub fn password_refused(f: Fault) -> bool {
    f == Fault::AuthRequired || matches!(f, Fault::Provider(p) if p.needs_person())
}

/// The password as the server takes it: Google shows an app password as four groups of four
/// letters, and IMAP takes the sixteen letters alone, so a Gmail or Workspace one (`google`) loses
/// its spaces; any other is kept as typed (a password may have spaces of its own). Copied once, into
/// memory that's wiped when it's dropped.
pub fn password_letters(google: bool, typed: &str) -> Zeroizing<String> {
    let mut out = String::with_capacity(typed.len());
    if google {
        out.extend(typed.chars().filter(|c| !c.is_whitespace()));
    } else {
        out.push_str(typed);
    }
    Zeroizing::new(out)
}

/// Whether the person pastes the address a sign-in ended on: a browser that isn't on the service's
/// own computer can't hand it back there.
pub fn paste_sign_in() -> bool {
    #[cfg(target_arch = "wasm32")]
    return !crate::web::same_machine();
    #[cfg(not(target_arch = "wasm32"))]
    false
}

/// A remote sign-in has the service's verifier and the client's browser. Arm the listener
/// before opening the browser; dropping the handle cancels the bounded wait.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Callback {
    pub request: u64,
    pub result: std::sync::mpsc::Receiver<zeroize::Zeroizing<String>>,
    _cancel: tokio::sync::oneshot::Sender<()>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Callback {
    pub fn start(request: u64, address: &str, wake: std::sync::Arc<dyn Fn() + Send + Sync>) -> Option<Self> {
        let page = url::Url::parse(address).ok()?;
        let param = |key: &str| page.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
        let redirect = url::Url::parse(&param("redirect_uri")?).ok()?;
        // Only the two callback addresses Crypt registers, even if the service sends another.
        let port = match redirect.as_str() {
            "http://127.0.0.1:38921/v1/oauth/google/callback" => 38921,
            "http://localhost:38923/" => 38923,
            _ => return None,
        };
        let state = zeroize::Zeroizing::new(param("state")?);
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).ok()?;
        listener.set_nonblocking(true).ok()?;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
        let (cancel, closed) = tokio::sync::oneshot::channel();
        let (tx, result) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("crypt-sign-in".into()).spawn(move || rt.block_on(async {
            tokio::select! {
                _ = closed => {},
                result = tokio::time::timeout(std::time::Duration::from_secs(300), inbox_engine::client_callback(listener, redirect, state)) => {
                    if let Ok(Ok(url)) = result && tx.send(url).is_ok() { wake(); }
                }
            }
        })).ok()?;
        Some(Self { request, result, _cancel: cancel })
    }
}

/// Two servers of one domain (imap.example.com and smtp.example.com), or both on this computer.
fn same_domain(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || source_is_loopback(a) && source_is_loopback(b) || a.contains('.') && crate::mail::glance::registrable(a) == crate::mail::glance::registrable(b)
}

/// An address with a name, one @ and a domain of dotted names.
pub fn looks_like_address(a: &str) -> bool {
    address_problem(a).is_none()
}

/// Why what was typed can't be one address, in the words the field says under it; None when it
/// can be. Exactly one "@" (two addresses run together, "a@gmail.comb@northstar-lab.example",
/// passed before and the lookup ran on the last domain: fresh-install recording, 2026-12-02), a
/// name before it with no spaces, and a domain of two or more names joined by dots, each of
/// letters, digits and hyphens, not starting or ending with a hyphen.
pub fn address_problem(a: &str) -> Option<&'static str> {
    let a = a.trim();
    if a.matches('@').count() > 1 {
        return Some(crate::words::TWO_ADDRESSES);
    }
    let Some((user, domain)) = a.split_once('@') else { return Some(crate::words::NOT_AN_ADDRESS) };
    let label = |l: &str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_alphanumeric() || c == '-');
    let names: Vec<&str> = domain.split('.').collect();
    if user.is_empty() || user.starts_with('.') || user.ends_with('.') || a.contains(char::is_whitespace) || names.len() < 2 || !names.iter().all(|l| label(l)) {
        return Some(crate::words::NOT_AN_ADDRESS);
    }
    None
}

pub use inbox_api::providers::near_miss;
/// A personal Microsoft address this build has no registration for: no step after the address
/// can add it (only a developer's own app registration).
pub fn ms_blocked(f: &Form) -> bool {
    let a = f.address.text.trim();
    f.look.as_ref().and_then(|l| inbox_api::providers::by_id(&l.id)).is_some_and(|p| p.kind == inbox_api::providers::Kind::Microsoft) && crate::microsoft::built_in_for(a).is_none() && crate::microsoft::personal(a)
}

/// An address no step can add: a provider with no IMAP at all (its record says so), or a personal
/// Microsoft address this build can't sign in.
pub fn no_way_in(f: &Form) -> bool {
    ms_blocked(f) || f.look.as_ref().and_then(|l| inbox_api::providers::by_id(&l.id)).is_some_and(|p| p.kind == inbox_api::providers::Kind::Unsupported)
}

/// The IMAP server for an address: the big providers' own, else imap. and the domain (the
/// engine has no settings discovery from an address yet).
pub fn guess_server(address: &str) -> Option<String> {
    if !looks_like_address(address) {
        return None;
    }
    let domain = address.rsplit('@').next()?.to_ascii_lowercase();
    let known = match domain.as_str() {
        "gmail.com" | "googlemail.com" => "imap.gmail.com",
        "icloud.com" | "me.com" | "mac.com" => "imap.mail.me.com",
        "outlook.com" | "hotmail.com" | "live.com" | "msn.com" => "outlook.office365.com",
        "yahoo.com" | "ymail.com" => "imap.mail.yahoo.com",
        "fastmail.com" | "fastmail.fm" => "imap.fastmail.com",
        "aol.com" => "imap.aol.com",
        "proton.me" | "protonmail.com" => "127.0.0.1",
        _ => "",
    };
    Some(if known.is_empty() { format!("imap.{domain}") } else { known.to_owned() })
}

/// What the outgoing server did with the account's sign-in, from the engine's "smtp…" faults: the
/// same fault of the mail server's, and AuthRequired where it turned the sign-in down.
pub fn outgoing(f: Fault) -> Option<Fault> {
    let Fault::Provider(p) = f else { return None };
    Some(match p.reason {
        "smtpSignIn" => Fault::AuthRequired,
        "smtpCertificate" => Fault::Certificate,
        "smtpOffline" | "smtpNotPublic" => Fault::Offline,
        "smtpRefused" => Fault::ServerRefused,
        "smtpNoAnswer" => Fault::Provider(inbox_api::ProviderFailure { reason: "noAnswer", ..p }),
        // Not asked at all: the form says why under the field (`form_sentence`).
        "smtpOnlyOnTheMac" => Fault::Provider(p),
        _ => return None,
    })
}

/// What the form says when this computer has no Google sign-in configuration.
pub const NO_GOOGLE: &str = concat!("Sign-in with Google isn't set up on ", mac!(), ".");

fn source_is_loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// What the person asked of an account or the form.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// An IMAP account's page: which addresses are the person's (with the name each writes under),
    /// and which aren't, or no longer. One answer for all of them.
    AnswerAddresses { account: String, yes: Vec<inbox_api::mail::OwnAddress>, no: Vec<String> },
    /// The step after adding an account: over, and not asked again. They stay on the account's page.
    SkipAddresses,
    /// The note about them: the account's page, or not asked again.
    ShowAddresses(String),
    PutOffAddresses(String),
    /// A suggestion picked, or let go, before they're added together.
    PickAddress(String),
    /// The field for one that isn't suggested: shown, kept (Enter), left (Escape).
    TypeAddress,
    KeepAddress(String),
    CancelAddress,
    /// Open the add account form.
    Open,
    /// Start signing in with Google.
    SignIn,
    /// Stop waiting for the browser.
    CancelSignIn,
    /// Hand the pasted address to the engine.
    SubmitRedirect,
    /// The waiting step's other way: the address the browser ended on, pasted.
    PasteInstead,
    /// The client's downloaded file, chosen.
    ChooseClientFile,
    /// Sign an account that needs it in again.
    SignInAgain(String),
    /// An IMAP account's new password, from the sheet that asks for it.
    SetPassword,
    Add,
    SetSecurity(Security),
    SetOutSecurity(Security),
    Edited(Field),
    /// Show or hide the server settings.
    ToggleServer,
    /// Stop waiting for a connection test (a server that accepted and never answered).
    CancelTest,
    Sync(String),
    AskRemove(String),
    CancelRemove,
    Remove(String),
    /// Start renaming an account: its name becomes a field.
    StartRename(String),
    /// Save the new name (Enter).
    Rename,
    /// Leave the name as it was (Escape).
    CancelRename,
    /// Settings' folder rows: name this account's folder for a role at once.
    SetRole { account: String, role: &'static str, mailbox: Option<String> },
    /// Not back from the browser: give it the sign-in page again (a new sign-in).
    OpenAgain,
    /// A confirmed removal, taken back before it happens.
    UndoRemove,
    /// The read-only step: ask Google to allow changes for this account now.
    AllowNow(String),
    /// "Allow changes" on an IMAP or Microsoft account: ConfigureImapWrites.
    AllowWrites(String),
    /// The folder the person chose as the account's Archive or Trash ("archive"/"trash", its id).
    WritesFolder(&'static str, String),
    /// Adopt this account's client now, macOS allowed to ask (client_adoption held as
    /// keychainWouldAsk).
    AdoptNow(String),
    /// The read-only step: leave it read-only, close the sheet.
    NotNow,
    /// Keep the account Google signed in as, though it isn't the address typed.
    KeepOther,
    /// Not that one: it goes, and the sign-in starts again for the address typed.
    SignInAgainForTyped,
    /// An account Google stopped accepting through its client: sign it in again with another.
    ChooseClientFor(String),
    /// The client step: keep the client typed and go on to sign in (or, from Settings, close).
    SaveClient,
    /// Google's page for making a client, in the browser.
    OpenConsole(String),
    /// Show the other ways to connect.
    Ways,
    /// The address step: go on without opening the browser, with the other ways shown.
    WaysFirst,
    /// A Microsoft address's registration step: show the registration form.
    OwnMicrosoft,
    /// A way: the browser, with this client (Google's) or the registration Inbox carries
    /// (Microsoft's); an app password; a new client of the person's own.
    PickClient(String),
    UseMicrosoft,
    UsePassword,
    NewClient,
    StartClientRename(String),
    ClientRename,
    CancelClientRename,
    RemoveClient(String),
    /// A client's More in Settings: its actions, or closed again.
    ClientMore(String),
    /// A client's ID to the clipboard (an administrator trusts a client by its ID).
    CopyClientId(String),
    /// Copy a link to send someone (a Microsoft administrator's consent link).
    CopyLink(String),
    /// The address step: find out what the address's mail is and go on to its step.
    Continue,
    /// The address step's suggestion: the address's domain becomes this one.
    FixDomain(String),
    /// The address is right though its domain looks like a slip (`Form::typo`): on with it.
    AddressIsRight,
    /// The address step for one this build can't add (a personal Microsoft address with no
    /// registration): the field cleared for another.
    OtherAddress,
    /// The same address step's quiet link: on to the person's own app registration's form.
    OwnFromAddress,
    /// The password step after a lookup that ran out of time: look the address up again.
    LookAgain,
    /// Back to the address (Change).
    Back,
    /// Open the provider's page for making an app password.
    AppPasswordPage,
    /// Typed on one of the form's or Settings' controls, not a field: the letters go to the
    /// form's first field (`form`) or nowhere, and a Space or Return in the same burst is typing,
    /// never a press (None: the burst's Return).
    Typed { text: Option<String>, form: bool },
    /// A key that isn't a letter, Space or Return: the typing on a control is over.
    TypingEnd,
    /// Settings: this account's own page, and back to the list.
    OpenDetail(String),
    CloseDetail,
}

/// The roles an IMAP server may leave unnamed, in the order the step asks for them.
/// In the sidebar's order (round 18): Drafts, Sent, Archive, Spam, Trash.
pub const ROLES: [&str; 5] = ["drafts", "sent", "archive", "junk", "trash"];

/// An account just added, its logo beside its name for a moment.
#[derive(Clone, Debug)]
pub struct Arrived {
    pub account: String,
    /// Who it's with (None: the generic mark).
    pub look: Option<Look>,
    pub since: rune::time::Instant,
    /// Settings, where it was added from, has been scrolled to its row (where the logo lands).
    pub placed: bool,
}

/// How long the logo stays by a new account's name.
pub const ARRIVED_SECS: f64 = 1.6;

/// An account just added, until the directory shows it: the sheet closes then, and what the
/// person isn't asked about is set up (its name, its folders, changing its mail).
#[derive(Clone, Debug)]
pub struct Added {
    /// The accounts there were before the add (the new one is the one that isn't).
    pub known: Vec<String>,
    pub google: bool,
    /// Its name, where the person gave none: this address, or (Google) the one it signed in as.
    pub name: Option<String>,
    pub by_address: bool,
    pub since: rune::time::Instant,
    /// The sheet has closed on it.
    pub shown: bool,
}

#[derive(Default)]
pub struct Accounts {
    /// An account just added: its logo, flown from the sheet, beside its name in the accounts
    /// column for a moment.
    pub arrived: Option<Arrived>,
    /// The next frame's change animates though no input caused it (the sheet turning a
    /// provider's, the step an answer leads to, the sheet leaving on the new account).
    pub animate: bool,
    /// Settings shows this account's own page (its id) instead of the list.
    pub detail: Option<String>,
    pub added: Option<Added>,
    /// Letting Inbox change this account's mail (an IMAP or Microsoft one), asked from Settings.
    pub allowing: Option<String>,
    /// Google signed in as another account than the address typed (6W5): the new account's id,
    /// the address it signed in as, and the one typed. Keep, or Sign in again.
    pub other: Option<(u64, String, String)>,
    /// The address typed when the Google sign-in started (the form's field is cleared by the
    /// time the account arrives).
    pub typed_at_add: String,
    /// Letting Inbox change an IMAP or Microsoft account's mail (ConfigureImapWrites): the
    /// request on its way, and the folders chosen when the server names no Archive or Trash.
    pub writes: Option<WritesAsk>,
    /// That account's folders to choose from (account, folder id, name).
    pub folders_of: Vec<(String, String, String)>,
    /// A removal confirmed and waiting its 8 s (Undo takes it back): the account, since when.
    pub held_remove: Option<(String, rune::time::Instant)>,
    /// No account of the person's own yet: the sheet is "Add your mail".
    pub first: bool,
    /// When the browser was given the Google sign-in page, and whether it's been long enough
    /// with nothing back to say so (45 s).
    pub browser_at: Option<rune::time::Instant>,
    pub browser_late: bool,
    /// This Mac is offline (the system's network path, as the directory says): a browser
    /// sign-in can't finish, so its step says so at once and offers an app password.
    pub offline: bool,
    /// Letters typed on one of the form's controls are on their way (the composer's rule, its
    /// note of round 10): a Space or Return meanwhile is typing too, never a press. No clock.
    pub typing: Option<Typing>,
    /// The accounts there were when the last add was asked for.
    pub known_at_add: Vec<String>,
    pub form: Form,
    /// The account whose Remove is asking to be confirmed.
    pub confirm: Option<String>,
    /// How each account's mail comes to this Mac, where another one fetches it, and those this Mac
    /// could be signed in to too (and the Mac each comes through).
    pub through: std::collections::HashMap<String, crate::servers::Through>,
    pub sign_in_too: std::collections::HashMap<String, String>,
    /// And the message being written is its, with no other account to go on from.
    pub confirm_writing: bool,
    /// And so many emails that wait to be sent.
    pub confirm_unsent: usize,
    /// Subjects of emails whose send outcome is in doubt, when no other account can keep them.
    pub confirm_unsure: Vec<String>,
    /// Accounts with a Sync now in flight.
    pub busy: Vec<String>,
    /// Accounts with a Remove in flight; removing one cancels its Sync now.
    pub removing: Vec<String>,
    /// The last Sync now that failed, per account, as a sentence.
    pub failed: Vec<(String, Fault)>,
    /// This computer has a Google sign-in configuration (checked as the form opens).
    pub google_ready: bool,
    /// The account being renamed and its name as typed.
    pub renaming: Option<(String, rune::TextEdit)>,
    /// Google sign-in clients the person brought, and which account uses which.
    pub clients: crate::clients::Clients,
    /// A client being renamed in Settings (its ID) and its name as typed.
    pub client_renaming: Option<(String, rune::TextEdit)>,
    /// A client whose Remove was refused (its ID), and the accounts that use it.
    pub client_refused: Option<(String, Vec<String>)>,
    /// Why a client's new name wasn't taken (7R3), shown under its field.
    pub client_rename_problem: Option<&'static str>,
    /// The address Google signed in as (accounts.other) is already an account here (7R4).
    pub other_here: bool,
    /// That happened signing an account in again: no Keep, only Sign in again (the engine's round 12).
    pub other_reauth: bool,
    /// Accounts whose adoption the person asked for, waiting; and the last one that didn't go.
    pub adopting: Vec<String>,
    /// The person's Microsoft app registration for this session (crate::microsoft: the engine
    /// keeps them once its shape lands).
    pub ms_app: Option<crate::microsoft::App>,
    /// The Microsoft account being added (its name, its registration's ID).
    pub ms_adding: Option<(String, String)>,
    /// Microsoft accounts this app added, by account id, and their registration's ID
    /// (store::Frame::microsoft); and one just added, by name, until the directory lists it.
    pub ms_accounts: Vec<(String, String)>,
    pub ms_unresolved: Option<(String, String, Vec<String>)>,
    pub adopt_failed: Option<String>,
    /// The client the last add signed in with, for the account it adds.
    pub client_at_add: Option<String>,
    /// The person's clients that fit the address on the step (DiscoverAccount), best first;
    /// None: the engine didn't say.
    pub fits: Option<Vec<String>>,
    /// The client whose ID was just copied ("Copied" on its button until the next action).
    pub copied: Option<String>,
    /// The last change to an account that didn't work (its id, and the sentence), said in Settings
    /// where it was asked for, until the next thing done there.
    pub not_done: Option<(String, String)>,
    /// What became of a removed account's emails while Settings stayed open (also waits as a
    /// notice if Settings closes).
    pub removed_note: Option<String>,
    /// The client whose More is open in Settings (Copy ID, Rename, Remove).
    pub client_more: Option<String>,
    /// The last sign-in's failure (the engine's) has been looked at, once a run.
    pub failed_seen: bool,
    /// The other addresses of the IMAP account whose page is open, or that was just added.
    pub own: OwnAddresses,
    /// An account just added is looked at for them: its sheet (or the first run's page) stays until
    /// they're answered, or don't come in time.
    pub asking: Option<Asking>,
    /// How much longer than `ASK_WITHIN` and its like a test waits (`allows`).
    #[cfg(test)]
    pub patience: std::time::Duration,
    /// Accounts whose other addresses were asked about and answered (shown, added, skipped, put off),
    /// or whose mail, all of it here, names none: not asked about again by itself.
    pub asked: Vec<String>,
    /// How many addresses the mail of each of the others names.
    pub found: std::collections::BTreeMap<String, usize>,
    /// The account the standing note asks about, until it's answered (`parts::own_addresses::note`),
    /// and whether the note is on screen: nothing is over the list, and no mail is open in its place.
    pub note: Option<String>,
    pub note_up: std::cell::Cell<bool>,
    /// Bumped when any of this changes, for the views that draw it.
    pub revision: u64,
}

/// An IMAP account's page: the addresses its own mail says may be the person's, for them to decide.
#[derive(Clone, Debug, Default)]
pub struct OwnAddresses {
    pub account: String,
    pub suggested: Vec<Offered>,
    /// What the person ticked or unticked themselves. The others are as `Source::theirs` says.
    pub picked: std::collections::HashMap<String, bool>,
    /// The field to type one shows, and why what was typed wasn't taken.
    pub typing: bool,
    pub problem: Option<&'static str>,
    /// The step after adding an account: its answer is on its way to be kept (the addresses it
    /// settles, and whether the step is over with it), or wasn't, and why.
    pub saving: Option<(Vec<String>, bool)>,
    pub failed: Option<String>,
}

/// An address asked about, and how it is known: whoever finds one says so here, and the list, its
/// ticks and its words follow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offered {
    pub address: String,
    /// The name their mail from it carries, where there is any.
    pub name: String,
    pub source: Source,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The account's mail, all of it that is here: how many they sent from it, and how many came.
    Mail { sent: usize, received: usize },
    /// Its newest mail on the server alone, so how much there is isn't known.
    Newest { sent: bool },
    /// The person, in the step after adding the account.
    Typed,
}
impl Source {
    /// Likely enough to be ticked for them: mail that only came to an address may be a list's or
    /// somebody else's.
    pub fn theirs(self) -> bool {
        match self {
            Source::Mail { sent, .. } => sent > 0,
            Source::Newest { sent } => sent,
            Source::Typed => true,
        }
    }
    /// Why it is asked about.
    pub fn words(self) -> String {
        match self {
            Source::Mail { sent, received } => crate::words::own_address_seen(sent, received),
            Source::Newest { sent } => crate::words::own_address_seen_lately(sent).to_owned(),
            Source::Typed => crate::words::OWN_ADDRESS_TYPED.to_owned(),
        }
    }
}
impl Offered {
    /// Found in the account's mail; `newest`: only the newest of it was looked at.
    pub fn found(s: inbox_api::mail::SuggestedAddress, newest: bool) -> Self {
        let source = if newest { Source::Newest { sent: s.sent > 0 } } else { Source::Mail { sent: s.sent, received: s.received } };
        Self { address: s.address, name: s.name, source }
    }
}

/// "Are these yours too?" as the last step of adding an account.
#[derive(Clone, Debug)]
pub struct Asking {
    pub account: String,
    pub since: rune::time::Instant,
    /// They have come, and are asked about.
    pub shown: bool,
    /// An iCloud account: Apple shows its aliases on a page of its own.
    pub icloud: bool,
}

/// How long an account just added waits for its addresses before it goes on without them, and what the
/// engine gets of it (its answer has to come back too).
pub const ASK_WITHIN: std::time::Duration = std::time::Duration::from_millis(2_500);
/// How long an account just added may take to be listed.
pub const LISTED_WITHIN: std::time::Duration = std::time::Duration::from_secs(15);
/// How long one listed without its outgoing server waits for the list that has it.
pub const SENDS_WITHIN: std::time::Duration = std::time::Duration::from_secs(1);
pub const ASK_GIVEN_UP: std::time::Duration = std::time::Duration::from_millis(3_500);

impl Accounts {
    /// One of the times above, as it is.
    #[cfg(not(test))]
    pub fn allows(&self, time: std::time::Duration) -> std::time::Duration {
        time
    }
    /// And in a test, longer where it says so: how busy the computer is isn't what that is about.
    #[cfg(test)]
    pub fn allows(&self, time: std::time::Duration) -> std::time::Duration {
        time + self.patience
    }
}

impl OwnAddresses {
    pub fn ticked(&self, s: &Offered) -> bool {
        self.picked.get(&s.address).copied().unwrap_or(s.source.theirs())
    }
}

/// Letting Inbox change an IMAP or Microsoft account's mail.
#[derive(Clone, Debug, Default)]
pub struct WritesAsk {
    pub account: String,
    /// The engine's request on its way.
    pub request: Option<u64>,
    /// The folder the engine needs chosen: "archive" or "trash" (noArchiveFolder, noTrashFolder).
    pub need: Option<&'static str>,
    pub archive: Option<String>,
    pub trash: Option<String>,
    /// What went wrong, in words.
    pub failed: Option<String>,
    /// Allowed: the step says so, with Done.
    pub done: bool,
    /// Allowed, waiting for the directory to bring the account's new rights (polls left).
    pub settling: u16,
    /// Allowed, but the server can't move mail (no MOVE): star and read only.
    pub no_move: bool,
}

#[cfg(test)]
mod catalog {
    use super::{Provider, from_engine};
    use inbox_api::providers::{Kind, PROVIDERS};

    /// A domain that names no servers, and the usual names there answer. That says nothing of whose they
    /// are: they are shown, filled in, before a password goes to them.
    #[test]
    fn a_server_that_was_guessed_is_shown() {
        let server = |host: &str, port| inbox_api::ServerSetting { host: host.into(), port, security: inbox_api::Security::Implicit, username: inbox_api::UsernameForm::Address };
        let mut form = super::Form::default();
        form.address.replace_text("me@custom.example".to_owned());
        let found = |reason| {
            from_engine(inbox_api::Discovery {
                address: "me@custom.example".into(), provider: inbox_api::ProviderKind::Imap, provider_name: None, provider_id: None,
                sign_in: inbox_api::SignIn::Password { app_password: None }, source: inbox_api::DiscoverySource::Guess, smtp_source: None, complete: true, reason,
                imap: vec![server("mail.custom.example", 993)], smtp: vec![server("smtp.custom.example", 465)],
            })
        };
        form.discovery = Some(found(None));
        form.use_password();
        assert!(form.show_server);
        assert_eq!((&*form.server.text, &*form.out_server.text), ("mail.custom.example", "smtp.custom.example"));
        assert_eq!(found(None).note.as_deref(), Some("custom.example doesn't name its mail server. This one answered: check it before you sign in."));
        assert_eq!(found(Some("notFound")).note.as_deref(), Some("Couldn't find the mail server for custom.example."));
    }

    #[test]
    fn srv_settings_are_editable_in_the_shared_password_form() {
        use super::{Field, Form, Security};
        let server = |host: &str, port, security| inbox_api::ServerSetting {
            host: host.into(), port, security, username: inbox_api::UsernameForm::Address,
        };
        let address = "me@custom.example";
        let mut form = Form::default();
        form.address.replace_text(address.to_owned());
        form.discovery = Some(from_engine(inbox_api::Discovery {
            address: address.into(), provider: inbox_api::ProviderKind::Imap, provider_name: None, provider_id: None,
            sign_in: inbox_api::SignIn::Password { app_password: None }, source: inbox_api::DiscoverySource::Srv,
            smtp_source: None, complete: true, reason: None,
            imap: vec![server("read.custom.example", 1993, inbox_api::Security::Implicit)],
            smtp: vec![server("send.custom.example", 1587, inbox_api::Security::Starttls)],
        }));
        form.use_password();
        assert!(form.show_server && !form.known());
        assert_eq!(crate::onboard::route(&form, false), crate::onboard::Stage::Other);
        assert_eq!((&*form.server.text, &*form.port.text, form.security), ("read.custom.example", "1993", Security::Tls));
        assert_eq!((&*form.out_server.text, &*form.out_port.text, form.out_security), ("send.custom.example", "1587", Security::Starttls));
        for (field, text) in [(Field::Server, "my.example"), (Field::Port, "143"), (Field::OutServer, "out.example"), (Field::OutPort, "465"), (Field::Password, "fixture")] {
            form.edit(field).replace_text(text.to_owned());
            form.edited(field);
        }
        form.security = Security::Starttls;
        form.out_security = Security::Tls;
        let Ok(input) = form.input(false, None) else { panic!("edited form should submit") };
        let Some(smtp) = input.smtp else { panic!("missing SMTP") };
        assert_eq!((input.host.as_str(), input.port), ("my.example", 143));
        assert!(matches!(input.tls, inbox_api::Tls::Starttls));
        assert_eq!((smtp.host.as_str(), smtp.port), ("out.example", 465));
        assert!(matches!(smtp.tls, inbox_api::Tls::Implicit));
    }

    /// Every provider with no IMAP, or only through a bridge, as discovery answers it: its one
    /// sentence, and no server to try.
    #[test]
    fn no_imap_and_bridge_providers_say_so() {
        let (mut none, mut bridges) = (0, 0);
        for p in PROVIDERS.iter().filter(|p| matches!(p.kind, Kind::Unsupported | Kind::Bridge)) {
            let bridge = p.kind == Kind::Bridge;
            let d = from_engine(inbox_api::Discovery {
                address: "someone@example.com".into(),
                provider: inbox_api::ProviderKind::Unknown,
                provider_name: Some(p.name.into()),
                provider_id: Some(p.id.into()),
                sign_in: inbox_api::SignIn::Password { app_password: None },
                imap: vec![],
                smtp: vec![],
                source: inbox_api::DiscoverySource::KnownProvider,
                smtp_source: None,
                complete: true,
                reason: Some(if bridge { "bridgeRequired" } else { "noImap" }),
            });
            let want = if bridge { crate::words::BRIDGE.to_owned() } else { p.note.map_or_else(|| crate::words::fill(crate::words::NO_IMAP, &[("name", p.name)]), str::to_owned) };
            assert_eq!(d.note.as_deref(), Some(want.as_str()), "{}", p.id);
            assert_eq!(d.no_imap, !bridge, "{}", p.id);
            if bridge && p.imap.is_some() {
                assert!(d.open_server, "{}: bridge opens server details", p.id);
            } else {
                assert!(matches!(&d.provider, Provider::Imap { host, .. } if host.is_empty()), "{}: no server", p.id);
                assert!(d.smtp.is_none(), "{}: no outgoing server", p.id);
            }
            if bridge {
                bridges += 1;
            } else {
                none += 1;
            }
        }
        println!("no IMAP: {none}, bridge: {bridges}");
        assert!(none > 0 && bridges > 0);
    }
}
