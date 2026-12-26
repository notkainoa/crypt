//! Google sign-in clients the person brought themselves: each Google account signs in through a
//! client its owner made (a Desktop app client with the Gmail API enabled), and an organisation
//! that blocks outside clients gets one of its own. A build that carries Anomaly's own client
//! (the engine's google_built_in()) lists it first, as BUILT_IN, and adding a Gmail account
//! signs in with it unless the person picks one of theirs.
//!
//! The engine keeps them (round 8: AddGoogleClient, ListGoogleClients, Rename, Remove, Check; the
//! ID and secret in the system credential store, never given back; each account's client by
//! name in `Account.google_client`). This is the app's copy of its list, plus the configuration
//! file this computer had before (the development client), listed as one of them.
//!
//! The engine gives an ID only shortened (`client_hint`). An administrator trusts a client by
//! its whole ID, so the app keeps the whole ID of a client added here (not a secret) in the
//! profile's `google-client-ids` file (mode 0600), to copy it.

use std::path::{Path, PathBuf};

/// Google's page for making a client.
/// Google Cloud's form for a new OAuth client (Application type: Desktop app). Without a project
/// or consent screen yet, Google's page starts there first and comes back to it.
pub const CONSOLE: &str = "https://console.cloud.google.com/auth/clients/create";
/// The key of the development client (a configuration file, not one of the engine's).
pub const LEGACY: &str = "@development";
/// The key of the client this build carries (the engine's GoogleInput.oauth_config for it).
pub const BUILT_IN: &str = inbox_api::GOOGLE_BUILT_IN;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoogleClient {
    /// The engine's id (or LEGACY).
    pub id: String,
    pub name: String,
    /// The ID shortened, as the engine gives it.
    pub hint: String,
    /// The Google Cloud project number, for its console pages.
    pub project: String,
    /// Accounts signed in with it, by name.
    pub accounts: Vec<String>,
    pub legacy: bool,
    /// The client this build carries (BUILT_IN): nothing of it to copy, rename or remove.
    pub built_in: bool,
}

#[derive(Default)]
pub struct Clients {
    pub list: Vec<GoogleClient>,
    legacy: Option<PathBuf>,
    ids: Option<PathBuf>,
    /// Whole client IDs of clients added here, by the engine's id.
    whole: Vec<(String, String)>,
    /// Asked of the engine at least once.
    pub asked: bool,
    /// They are another Mac's, whose mail is in this window: only that Mac adds, renames or removes one, or
    /// moves an account to another.
    pub elsewhere: bool,
    pub revision: u64,
}

/// What's wrong with a pasted ID or secret, said under the field as it's typed.
pub type Problem = &'static str;

impl Clients {
    /// Where this profile's whole IDs are, and the configuration this computer had before.
    pub fn place(&mut self, profile: &Path, legacy: Option<PathBuf>) {
        let ids = profile.join("google-client-ids");
        self.whole = std::fs::read_to_string(&ids).map(|t| t.lines().filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.to_owned(), b.to_owned())).collect()).unwrap_or_default();
        self.ids = Some(ids);
        // The configuration file's client ID (not its secret): to copy, for an administrator
        // to trust it.
        if let Some(id) = legacy.as_deref().and_then(read_id) {
            self.whole.retain(|(x, _)| x != LEGACY);
            self.whole.push((LEGACY.to_owned(), id));
        }
        self.legacy = legacy;
    }

    /// The engine's list, with the development client (if this computer has one) first; its
    /// accounts are the Google accounts that name no client. Before both, the client this build
    /// carries, if it carries one, with the accounts signed in with it.
    pub fn replace(&mut self, engine: &[inbox_api::GoogleClient], legacy_accounts: Vec<String>, built_in_accounts: Vec<String>) {
        let mut list: Vec<GoogleClient> = engine.iter().map(|c| GoogleClient { id: c.id.clone(), name: c.name.clone(), hint: c.client_hint.clone(), project: c.project.clone(), accounts: c.accounts.clone(), legacy: false, built_in: false }).collect();
        // A named client made from this computer's configuration file (the engine's round 9
        // does that for accounts connected with one): its whole ID is the file's, recognised by
        // the engine's shortened form ("1234567890-abcd…wxyz"), until the engine gives it.
        if let Some(file_id) = self.whole.iter().find(|(x, _)| x == LEGACY).map(|(_, w)| w.clone()) {
            for c in &list {
                if !self.whole.iter().any(|(x, _)| *x == c.id) && hint_matches(&c.hint, &file_id) {
                    self.whole.push((c.id.clone(), file_id.clone()));
                }
            }
        }
        if self.legacy.is_some() {
            list.insert(0, GoogleClient { id: LEGACY.to_owned(), name: "Development client".to_owned(), hint: String::new(), project: String::new(), accounts: legacy_accounts, legacy: true, built_in: false });
        }
        if crate::mailer::google_built_in() {
            list.insert(0, GoogleClient { id: BUILT_IN.to_owned(), name: "Aplos Mail's Google client".to_owned(), hint: String::new(), project: String::new(), accounts: built_in_accounts, legacy: false, built_in: true });
        }
        self.list = list;
        self.asked = true;
        self.revision += 1;
    }

    /// A client just added: listed at once (the engine's list follows).
    pub fn added(&mut self, c: &inbox_api::GoogleClient, whole: &str) {
        if !self.list.iter().any(|x| x.id == c.id) {
            self.list.push(GoogleClient { id: c.id.clone(), name: c.name.clone(), hint: c.client_hint.clone(), project: c.project.clone(), accounts: c.accounts.clone(), legacy: false, built_in: false });
        }
        self.whole.retain(|(id, _)| *id != c.id);
        self.whole.push((c.id.clone(), whole.to_owned()));
        if let Some(path) = &self.ids {
            let text: String = self.whole.iter().map(|(a, b)| format!("{a}\t{b}\n")).collect();
            let _ = write_private(path, &text);
        }
        self.revision += 1;
    }

    /// The whole client ID, where this app added it.
    pub fn whole_id(&self, id: &str) -> Option<&str> {
        self.whole.iter().find(|(x, _)| x == id).map(|(_, w)| w.as_str())
    }

    /// The client an account signs in with: the one this build carries, else the one it names,
    /// else (none named) the development client.
    pub fn client_of(&self, a: &inbox_api::Account) -> Option<&GoogleClient> {
        if a.google_built_in {
            return self.list.iter().find(|x| x.built_in);
        }
        match &a.google_client {
            Some(name) => self.list.iter().find(|x| !x.legacy && !x.built_in && x.name == *name),
            None => self.list.iter().find(|x| x.legacy),
        }
    }

    pub fn by_id(&self, id: &str) -> Option<&GoogleClient> {
        self.list.iter().find(|x| x.id == id)
    }

    pub fn name_of(&self, id: &str) -> Option<&str> {
        self.by_id(id).map(|x| x.name.as_str())
    }

    /// The development client's configuration file.
    pub fn legacy_config(&self) -> Option<&Path> {
        self.legacy.as_deref()
    }
}

/// Whether an engine's shortened ID ("1234567890-abcd…wxyz") is this whole one's.
fn hint_matches(hint: &str, whole: &str) -> bool {
    let key = whole.strip_suffix(".apps.googleusercontent.com").unwrap_or(whole);
    match hint.split_once('…') {
        Some((head, tail)) => !head.is_empty() && key.starts_with(head) && key.ends_with(tail),
        None => !hint.is_empty() && (key == hint || whole == hint),
    }
}

/// A configuration file's GOOGLE_CLIENT_ID line, and only that line.
fn read_id(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|l| {
        let l = l.trim();
        let l = l.strip_prefix("export ").unwrap_or(l);
        l.strip_prefix("GOOGLE_CLIENT_ID=").map(|v| v.trim().trim_matches(|c| c == '"' || c == '\'').to_owned())
    }).filter(|v| !v.is_empty())
}

/// The part after @ ("" without one).
pub fn domain(address: &str) -> &str {
    address.rsplit_once('@').map_or("", |(_, d)| d)
}

/// A pasted client ID, trimmed of what pasting brings along (spaces, quotes, a "client_id:"),
/// or what's wrong with it.
pub fn check_id(text: &str) -> Result<String, Problem> {
    let t = clean(text);
    if t.is_empty() {
        return Err("Paste the client ID.");
    }
    if t.starts_with("GOCSPX-") {
        return Err("That's the secret. An ID ends in .apps.googleusercontent.com.");
    }
    if t.chars().any(char::is_whitespace) {
        return Err("A client ID has no spaces.");
    }
    if !t.ends_with(".apps.googleusercontent.com") {
        return Err("An ID ends in .apps.googleusercontent.com.");
    }
    Ok(t)
}

/// A pasted secret, or what's wrong with it.
pub fn check_secret(text: &str) -> Result<String, Problem> {
    let t = clean(text);
    if t.is_empty() {
        return Err("Paste the client secret.");
    }
    if t.ends_with(".apps.googleusercontent.com") {
        return Err("That's the ID. Paste the secret here.");
    }
    if t.chars().any(char::is_whitespace) || t.len() < 12 {
        return Err("That isn't a complete client secret.");
    }
    Ok(t)
}

/// The JSON Google offers to download for a client, pasted whole into either field: its ID and
/// secret, or what's wrong (a Web application client isn't a Desktop one).
pub fn from_download(text: &str) -> Option<Result<(String, String), Problem>> {
    let t = text.trim();
    if !t.starts_with('{') {
        return None;
    }
    let field = |name: &str| {
        let at = t.find(&format!("\"{name}\""))?;
        let rest = t.get(at + name.len() + 2..)?;
        let rest = rest.get(rest.find(':')? + 1..)?;
        let rest = rest.get(rest.find('"')? + 1..)?;
        Some(rest.get(..rest.find('"')?)?.to_owned())
    };
    if t.contains("\"web\"") && !t.contains("\"installed\"") {
        return Some(Err("That's a Web application client. Make a Desktop app client."));
    }
    Some(match (field("client_id"), field("client_secret")) {
        (Some(id), Some(secret)) => check_id(&id).and_then(|id| check_secret(&secret).map(|s| (id, s))),
        _ => Err("That isn't a client's download."),
    })
}

/// What the engine's check found wrong with a client, as the step says it.
pub fn problem_words(p: &inbox_api::GoogleClientProblem) -> &'static str {
    use inbox_api::GoogleClientProblem as P;
    match p {
        P::MalformedId => "That isn't a Google client ID. It ends in .apps.googleusercontent.com.",
        P::WrongType { .. } => "That's a Web application client. Make a Desktop app client.",
        P::RedirectNotAllowed => "This client doesn't let Aplos Mail sign in. Make a Desktop app client.",
        P::NotFound => "Google doesn't know this client ID. Check that it's copied whole.",
        P::Deleted => "This client was deleted in Google Cloud.",
        P::Disabled => "This client is turned off in Google Cloud.",
        P::WrongSecret => "Google knows this client, but not with this secret.",
    }
}

fn clean(text: &str) -> String {
    let t = text.trim().trim_matches(|c| c == '"' || c == '\'' || c == ',').trim();
    let t = t.strip_prefix("client_id").or_else(|| t.strip_prefix("client_secret")).map_or(t, |r| r.trim_start_matches(['"', ':', '=', ' ']));
    t.trim().trim_matches(|c| c == '"' || c == '\'' || c == ',').trim().to_owned()
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?.write_all(text.as_bytes())
}
