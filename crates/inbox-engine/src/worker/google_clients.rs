//! The person's own Google OAuth clients (round 8: each person brings their own client; there is
//! no app-wide verified one). Adding one checks it first; the ID and secret go to the system
//! credential store as the KEY=VALUE text a configuration file holds; the profile keeps only the
//! name, a shortened ID, the project and an internal client's organisation.
use super::*;
use inbox_store::google_clients::{CLIENT_PREFIX, StoredClient};
use source_gmail::oauth::{self, ClientProblem};
use zeroize::Zeroizing;

/// A client being added or checked, once its text is known.
pub(super) struct Candidate {
    pub client_id: String,
    pub text: Zeroizing<String>,
    pub project: String,
    pub hint: String,
}
fn domain_of(address: &str) -> Option<String> {
    address.rsplit_once('@').map(|(_, d)| d.trim().trim_end_matches('.').to_ascii_lowercase()).filter(|d| !d.is_empty())
}
fn public(c: StoredClient) -> GoogleClient {
    GoogleClient { id: c.id, name: c.name, client_hint: c.hint, project: c.project, client_id: c.client_id, internal: c.domain.is_some(), domain: c.domain.filter(|d| d != "*"), added_ms: c.added_ms, accounts: c.accounts }
}
/// The ID's form and the file's type: what needs no network.
fn candidate(source: &GoogleClientSource) -> std::result::Result<Candidate, ClientProblem> {
    let (id, secret) = match source {
        GoogleClientSource::Download(json) => oauth::from_download(json)?,
        GoogleClientSource::Parts { client_id, secret } => (client_id.trim().to_owned(), Zeroizing::new(secret.trim().to_owned())),
    };
    if !oauth::well_formed(&id) {
        return Err(ClientProblem::MalformedId);
    }
    if secret.is_empty() || secret.contains(['\r', '\n']) {
        return Err(ClientProblem::WrongSecret);
    }
    let project = oauth::project_of(&id).unwrap_or_default().to_owned();
    let key = id.trim_end_matches(".apps.googleusercontent.com").split_once('-').map(|(_, k)| k).unwrap_or_default();
    let hint = format!("{project}-{}…{}", &key[..4.min(key.len())], &key[key.len().saturating_sub(4)..]);
    Ok(Candidate { text: oauth::client_text(&id, &secret), project, hint, client_id: id })
}
/// A client refusal that needs the person (a new client, or sign in again), by its reason.
pub(super) fn client_trouble(f: &Fault) -> Option<&'static str> {
    match f {
        Fault::Provider(p) if matches!(p.reason, "clientInvalid" | "clientDeleted" | "clientDisabled" | "clientNotFound" | "clientRemoved") => Some(p.reason),
        _ => None,
    }
}
impl Worker {
    /// Every Google account connected with a configuration file (GOOGLE_CLIENT_ID…, the only way
    /// before round 8) gets a named client made from that file's exact text, so it refreshes
    /// with it even when the file moves or goes (round 9). Round 10 makes it safe to be wrong:
    /// - nothing here may show a prompt: the keychain is used with user interaction off, and a
    ///   call that would have asked holds the adoption ("keychainWouldAsk");
    /// - all or nothing: the account keeps its file until one token refresh with the new client
    ///   has worked (state "trying"); a failure removes what was written and holds it, with a
    ///   reason the app can say (Account.client_adoption), and the next start tries again;
    /// - the account's own sign-in (its token item) and the file are never changed or removed.
    ///
    /// The app runs it at start (automatic sync on); `inboxctl account adopt` runs it on demand.
    /// Never with sync off (inboxctl's other commands, check-migration): no keychain there.
    pub(super) fn adopt_file_clients(&mut self) {
        let Ok(accounts) = self.store.google_accounts() else { return };
        // The client this build carries is no file: nothing to adopt.
        for acc in accounts.into_iter().filter(|c| !c.config.starts_with(CLIENT_PREFIX) && c.config != crate::api::GOOGLE_BUILT_IN) {
            match self.adopt_file_client(&acc, None) {
                Ok(client) => self.prove_adoption(&acc, client, None),
                Err(why) => {
                    crate::log::note("google account kept on its configuration file", why);
                    crate::log::ok_or_note("store: adoption not recorded", self.store.adoption_held(&acc.id, &acc.config, why, submission::now()));
                }
            }
        }
    }
    /// The client written (or found) and named; the account still on its file. Its id.
    /// `token`: the account's sign-in, already read (with prompts allowed, because the person
    /// asked: AdoptClientNow); else it is read here with prompts off.
    fn adopt_file_client(&mut self, acc: &inbox_store::GoogleAccount, token: Option<&Zeroizing<String>>) -> std::result::Result<String, &'static str> {
        if acc.needs_auth {
            // Nothing to prove it with until the person signs in again.
            return Err("signInNeeded");
        }
        if let Ok(Some(a)) = self.store.adoption(&acc.id)
            && a.state == "trying"
            && let Some(c) = a.client
            && a.file == acc.config
            && self.store.google_client(&c).ok().flatten().is_some()
        {
            return Ok(c);
        }
        let mut raw = String::new();
        std::io::Read::read_to_string(&mut std::io::Read::take(std::fs::File::open(&acc.config).map_err(|_| "configUnreadable")?, 65537), &mut raw).map_err(|_| "configUnreadable")?;
        let text = Zeroizing::new(raw);
        let cfg = oauth::Config::parse(&text).map_err(|_| "configNotClient")?;
        let id = cfg.id().to_owned();
        if !oauth::well_formed(&id) {
            return Err("configNotClient");
        }
        let c = candidate(&GoogleClientSource::Parts { client_id: id, secret: "x".into() }).map_err(|_| "configNotClient")?;
        let host = google::credential_host(acc.base.as_deref(), self.fixture).map_err(|_| "noCredentialHost")?;
        // The account's own sign-in must answer without a prompt (an item an older build or the
        // CLI made may ask once): until it does, nothing is written.
        if token.is_none() {
            secrets::without_prompts(|| secrets::open(&self.dir, &acc.credential, &host, self.fixture, self.fixture).and_then(|v| v.get()))
                .map_err(|e| secrets::reason(&*e))?;
        }
        let existing = self.store.google_clients().map_err(|_| "store")?.into_iter().find(|x| x.project == c.project && x.hint == c.hint);
        let client = match existing {
            Some(x) => x.id,
            None => {
                let mut name = format!("Google project {}", c.project);
                let mut n = 2;
                while self.store.google_client(&name).ok().flatten().is_some() {
                    name = format!("Google project {} ({n})", c.project);
                    n += 1;
                }
                let credential = uuid::Uuid::new_v4().to_string();
                let stored = StoredClient { id: uuid::Uuid::new_v4().to_string(), name, hint: c.hint, project: c.project, domain: None, credential: credential.clone(), host: host.clone(), added_ms: submission::now(), client_id: Some(c.client_id.clone()), accounts: vec![] };
                // Reserved first (round 11): a crash before the client's row leaves an item the
                // next start can prove is its own unfinished one and remove.
                self.store.reserve_handle(&credential, &host, self.fixture).map_err(|_| "store")?;
                // Written and read back without prompts; anything short of the same text removes it.
                let written = secrets::without_prompts(|| -> std::result::Result<(), &'static str> {
                    let v = secrets::open(&self.dir, &credential, &host, self.fixture, self.fixture).map_err(|e| secrets::reason(&*e))?;
                    v.put(&text).map_err(|e| secrets::reason(&*e))?;
                    if v.get().map_err(|e| secrets::reason(&*e))?.as_str() != text.as_str() {
                        return Err("keychainError");
                    }
                    Ok(())
                });
                if let Err(why) = written {
                    secrets::without_prompts(|| google::remove_client_secret(&self.dir, &credential, &host, self.fixture));
                    crate::log::ok_or_note("store: reservation kept", self.store.forget_reservation(&credential));
                    return Err(why);
                }
                if !matches!(self.store.add_google_client(&stored), Ok(Ok(()))) {
                    secrets::without_prompts(|| google::remove_client_secret(&self.dir, &credential, &host, self.fixture));
                    crate::log::ok_or_note("store: reservation kept", self.store.forget_reservation(&credential));
                    return Err("store");
                }
                crate::log::ok_or_note("store: reservation kept", self.store.forget_reservation(&credential));
                stored.id
            }
        };
        self.store.adoption_trying(&acc.id, &acc.config, &client, submission::now()).map_err(|_| "store")?;
        Ok(client)
    }
    /// One token refresh with the adopted client, both secrets read now without prompts. Its
    /// answer decides (finish_adoption). Offline: tried at the next start.
    fn prove_adoption(&mut self, acc: &inbox_store::GoogleAccount, client: String, given: Option<Zeroizing<String>>) {
        let ready = (|| -> std::result::Result<_, &'static str> {
            let c = self.store.google_client(&client).ok().flatten().ok_or("store")?;
            let host = google::credential_host(acc.base.as_deref(), self.fixture).map_err(|_| "noCredentialHost")?;
            let text = secrets::without_prompts(|| google::client_secret_text(&self.dir, &c.credential, &c.host, self.fixture)).map_err(|_| "keychainWouldAsk")?;
            let token = match given {
                Some(t) => t,
                None => secrets::without_prompts(|| secrets::open(&self.dir, &acc.credential, &host, self.fixture, self.fixture).and_then(|v| v.get())).map_err(|e| secrets::reason(&*e))?,
            };
            let vault = google::PreRead::token(token, &self.dir, &acc.credential, &host, self.fixture);
            let mut api = source_gmail::Api::new(acc.base.as_deref(), &oauth::ClientConfig::Stored(Arc::new(google::PreRead::text(text))), None, Some(Arc::new(vault))).map_err(|_| "store")?;
            // The refresh reads Google's scopes as the account's own would (with change granted,
            // modify is expected in the answer).
            api.configure_grant(acc.modify, acc.writes_enabled);
            Ok(api)
        })();
        let api = match ready {
            Ok(api) => api,
            Err(why) => {
                self.roll_back_adoption(&acc.id, &acc.config, &client, why);
                return self.adoption_answered(&acc.id);
            }
        };
        if self.path == NetworkPath::Offline {
            crate::log::note("client adoption waits", "offline");
            crate::log::ok_or_note("store: adoption not recorded", self.store.adoption_held(&acc.id, &acc.config, "refreshWaits", submission::now()));
            return self.adoption_answered(&acc.id);
        }
        let (a, file) = (acc.id.clone(), acc.config.clone());
        self.jobs.spawn(async move {
            let result = caught("signIn", async { api.refresh_now().await.map_err(Fault::from) }).await;
            Done::AdoptionProved { a, file, client, result }
        });
    }
    pub(super) fn finish_adoption(&mut self, a: String, file: String, client: String, result: Result<()>) {
        match result {
            Ok(()) => match self.store.adoption_done(&a, &file, &client, submission::now()) {
                Ok(true) => {
                    // The account's API is rebuilt with the named client at its next use.
                    self.google_clients.remove(&a);
                }
                Ok(false) => self.roll_back_adoption(&a, &file, &client, "accountChanged"),
                Err(e) => crate::log::note("store: adoption not finished", e),
            },
            Err(f) if matches!(f, Fault::Offline | Fault::RateLimited(_)) || matches!(&f, Fault::Provider(p) if matches!(p.kind, s::FailureKind::Unavailable | s::FailureKind::RateLimited)) => {
                // The client stays written (the next start finds it by its project and proves it
                // again); the account stays on its file.
                crate::log::note("client adoption waits for the next start", f);
                crate::log::ok_or_note("store: adoption not recorded", self.store.adoption_held(&a, &file, "refreshWaits", submission::now()));
            }
            Err(f) => {
                let why = client_trouble(&f).unwrap_or(match f {
                    Fault::AuthRequired => "signInNeeded",
                    Fault::Credentials => "keychainError",
                    _ => "refreshFailed",
                });
                crate::log::note("client adoption rolled back", f);
                self.roll_back_adoption(&a, &file, &client, why);
            }
        }
        self.publish_account(&a);
        self.adoption_answered(&a);
        crate::log::ok_or_note("change not announced", self.changed(vec![a], vec![], true, false, false, false));
    }
    /// AdoptClientNow (round 11): the sign-in item read with prompts allowed, off the worker's
    /// thread (a dialog may wait for the person), then the adoption as at start, with that token.
    pub(super) fn adopt_now(&mut self, id: u64, a: &str) -> Result<()> {
        let acc = self.google_config(a)?.ok_or(Fault::Invalid)?;
        if acc.config.starts_with(CLIENT_PREFIX) || acc.config == crate::api::GOOGLE_BUILT_IN {
            self.reply(id, Ok(Answer::Configured));
            return Ok(());
        }
        let host = google::credential_host(acc.base.as_deref(), self.fixture)?;
        let (dir, handle, fixture, a) = (self.dir.clone(), acc.credential.clone(), self.fixture, acc.id.clone());
        self.jobs.spawn(async move {
            let result = tokio::task::spawn_blocking(move || secrets::open(&dir, &handle, &host, fixture, fixture).and_then(|v| v.get()).map_err(|e| secrets::reason(&*e)))
                .await
                .unwrap_or(Err("keychainError"));
            Done::AdoptPrompted { id, a, result }
        });
        Ok(())
    }
    pub(super) fn finish_adopt_prompted(&mut self, id: u64, a: String, result: std::result::Result<Zeroizing<String>, &'static str>) {
        let Ok(Some(acc)) = self.google_config(&a) else { return self.reply(id, Err(Fault::Stale)) };
        self.adopt_waiting.insert(acc.id.clone(), id);
        match result.and_then(|t| self.adopt_file_client(&acc, Some(&t)).map(|c| (c, t))) {
            Ok((client, token)) => self.prove_adoption(&acc, client, Some(token)),
            Err(why) => {
                crate::log::ok_or_note("store: adoption not recorded", self.store.adoption_held(&acc.id, &acc.config, why, submission::now()));
                self.publish_account(&acc.id);
                self.adoption_answered(&acc.id);
            }
        }
    }
    /// The answer to an AdoptClientNow waiting on this account, once its adoption ended.
    fn adoption_answered(&mut self, a: &str) {
        let Some(id) = self.adopt_waiting.remove(a) else { return };
        let r = match self.store.adoption(a) {
            Ok(Some(x)) if x.state == "done" => Ok(Answer::Configured),
            Ok(Some(x)) if x.state == "trying" => {
                // Still proving: answered when the refresh ends.
                self.adopt_waiting.insert(a.to_owned(), id);
                return;
            }
            Ok(Some(x)) => Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, held_reason(x.reason.as_deref())))),
            _ => Err(Fault::Stale),
        };
        self.reply(id, r);
    }
    /// The previous client's sign-in, forgotten without revoking it (round 10).
    pub(super) fn keep_old_grant(&mut self, a: &str) -> Result<Answer> {
        let o = self.store.revoke_offer(a)?.ok_or(Fault::Stale)?;
        secrets::open(&self.dir, &o.credential, &o.host, self.fixture, self.fixture).and_then(|v| v.remove()).map_err(|_| Fault::Credentials)?;
        self.store.forget_revoke_offer(a)?;
        self.publish_account(a);
        self.changed(vec![a.to_owned()], vec![], true, false, false, false)?;
        Ok(Answer::Configured)
    }
    /// Revoke the previous client's sign-in at Google (round 10), only when asked: the answer
    /// comes with finish_revoke. Until Google says so, the offer stays.
    pub(super) fn revoke_old_grant(&mut self, id: u64, a: &str) -> Result<()> {
        let o = self.store.revoke_offer(a)?.ok_or(Fault::Stale)?;
        let c = self.google_config(a)?.ok_or(Fault::Invalid)?;
        if self.path == NetworkPath::Offline {
            return Err(Fault::Offline);
        }
        let token = secrets::open(&self.dir, &o.credential, &o.host, self.fixture, self.fixture).and_then(|v| v.get()).map_err(|_| Fault::Credentials)?;
        let (base, a) = (c.base, a.to_owned());
        self.jobs.spawn(async move {
            let result = caught("signIn", async { oauth::revoke(base.as_deref(), &token).await.map_err(Fault::from) }).await;
            Done::OldGrantRevoked { id, a, result }
        });
        Ok(())
    }
    pub(super) fn finish_revoke(&mut self, id: u64, a: String, result: Result<()>) {
        let r = result.and_then(|()| self.keep_old_grant(&a));
        self.reply(id, r);
    }
    /// Undo what adopt_file_client wrote (the client and its item, unless another account
    /// needs them) and hold, with why. The account's file and sign-in were never touched.
    fn roll_back_adoption(&mut self, a: &str, file: &str, client: &str, why: &'static str) {
        if !self.store.client_needed(client, a).unwrap_or(true)
            && let Ok(Some(c)) = self.store.google_client(client)
        {
            secrets::without_prompts(|| google::remove_client_secret(&self.dir, &c.credential, &c.host, self.fixture));
            crate::log::ok_or_note("store: client not removed", self.store.forget_client_row(client));
        }
        crate::log::ok_or_note("store: adoption not recorded", self.store.adoption_held(a, file, why, submission::now()));
    }
    /// What a sign-in with a person's own client teaches about it (round 9): Google's
    /// org_internal refusal makes it internal, its domain the one its accounts share (or "*"
    /// until known); an internal client with an unknown domain takes the domain of the next
    /// address that signs in. Also fills a client ID missing from before round 9.
    pub(super) fn learn_client(&mut self, config: &str, account: &str, r: &Result<Answer>) {
        let Some(id) = config.strip_prefix(CLIENT_PREFIX) else { return };
        let Ok(Some(c)) = self.store.google_client(id) else { return };
        let learned = match r {
            Err(Fault::Provider(p)) if p.reason == "internalClient" && c.domain.is_none() => {
                let ds: BTreeSet<String> = self.store.client_addresses(id).unwrap_or_default().iter().filter_map(|a| domain_of(a)).collect();
                Some(if ds.len() == 1 { ds.into_iter().next().unwrap_or_default() } else { "*".to_owned() })
            }
            Ok(Answer::Connected | Answer::ConnectedReadOnly) if c.domain.as_deref() == Some("*") => {
                self.google_config(account).ok().flatten().and_then(|g| domain_of(&g.email))
            }
            _ => None,
        };
        if let Some(d) = learned {
            crate::log::ok_or_note("client domain not saved", self.store.set_client_domain(id, &d));
        }
    }
    /// Clients added before round 9 have no client ID in the profile: read once from the
    /// credential store.
    pub(super) fn fill_client_ids(&mut self) {
        for c in self.store.google_clients().unwrap_or_default().into_iter().filter(|c| c.client_id.is_none()) {
            let id = google::client_secret_text(&self.dir, &c.credential, &c.host, self.fixture).ok().and_then(|t| oauth::Config::parse(&t).ok().map(|cfg| cfg.id().to_owned()));
            match id {
                Some(v) => {
                    crate::log::ok_or_note("client id not saved", self.store.set_client_id(&c.id, &v));
                }
                None => crate::log::note("client id unreadable", &c.name),
            }
        }
    }
    pub(super) fn google_client_auth(&mut self, id: u64, i: GoogleClientInput, add: bool) -> Result<()> {
        let config = if i.client == crate::api::GOOGLE_BUILT_IN {
            i.client
        } else {
            format!("{CLIENT_PREFIX}{}", self.store.google_client(&i.client)?.ok_or(Fault::Stale)?.id)
        };
        let input = GoogleInput { name: i.name, oauth_config: config.into(), api_base: i.api_base, paste: i.paste };
        self.google_auth(id, input, add, add)
    }
    /// AddGoogleClient and CheckGoogleClient { New }: the local checks now, Google's in a job.
    pub(super) fn begin_client(&mut self, id: u64, add: Option<(String, Option<String>)>, client: ClientToCheck, api_base: Option<String>) -> Result<Option<Answer>> {
        let host = google::credential_host(api_base.as_deref(), self.fixture)?;
        if let Some((name, _)) = &add {
            let n = name.trim();
            if n.is_empty() || n.chars().count() > 100 || self.store.google_client(n)?.is_some() {
                return Err(Fault::Invalid);
            }
        }
        let c = match &client {
            ClientToCheck::New(source) => match candidate(source) {
                Ok(c) => c,
                Err(p) => return Ok(Some(Answer::GoogleClientChecked(GoogleClientCheck { project: None, problem: Some(p), asked_google: false }))),
            },
            ClientToCheck::Added(key) => {
                let s = self.store.google_client(key)?.ok_or(Fault::Stale)?;
                let text = google::client_secret_text(&self.dir, &s.credential, &s.host, self.fixture)?;
                let client_id = oauth::Config::parse(&text).map(|c| c.id().to_owned()).unwrap_or_default();
                Candidate { text, project: s.project, hint: s.hint, client_id }
            }
        };
        let base = api_base.clone();
        self.jobs.spawn(async move {
            let result = caught("signIn", async {
                async {
                let cfg = oauth::Config::parse(&c.text)?;
                oauth::check_client(base.as_deref(), &cfg).await
            }
            .await
            .map_err(Fault::from)
            })
            .await;
            Done::ClientChecked { id, add, candidate: c, host, result }
        });
        Ok(None)
    }
    pub(super) fn finish_client(&mut self, id: u64, add: Option<(String, Option<String>)>, c: Candidate, host: String, result: Result<Option<ClientProblem>>) {
        let (problem, asked) = match result {
            Ok(p) => (p, true),
            // Offline: only what was checked here; an add goes on (it is checked again at sign-in).
            Err(_) => (None, false),
        };
        let check = GoogleClientCheck { problem: problem.clone(), project: Some(c.project.clone()), asked_google: asked };
        let r = match add {
            Some((name, domain)) if problem.is_none() => self.save_client(name, domain, c, host),
            _ => Ok(Answer::GoogleClientChecked(check)),
        };
        self.reply(id, r);
    }
    fn save_client(&mut self, name: String, domain: Option<String>, c: Candidate, host: String) -> Result<Answer> {
        let credential = uuid::Uuid::new_v4().to_string();
        let stored = StoredClient {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.trim().to_owned(),
            hint: c.hint,
            project: c.project,
            domain: domain.as_deref().map(|d| d.trim().trim_start_matches('@').to_ascii_lowercase()).filter(|d| !d.is_empty()),
            credential: credential.clone(),
            host: host.clone(),
            added_ms: submission::now(),
            client_id: Some(c.client_id.clone()),
            accounts: vec![],
        };
        // The same client already here (under another name): nothing written.
        if let Some(n) = self.store.google_clients()?.into_iter().find(|x| x.project == stored.project && x.hint == stored.hint).map(|x| x.name) {
            return Ok(Answer::GoogleClientExists { name: n });
        }
        // Reserved first (round 11), as every item the engine writes.
        self.store.reserve_handle(&credential, &host, self.fixture)?;
        if let Err(f) = google::put_client_secret(&self.dir, &credential, &host, self.fixture, &c.text) {
            self.store.forget_reservation(&credential)?;
            return Err(f);
        }
        match self.store.add_google_client(&stored)? {
            Ok(()) => self.store.forget_reservation(&credential)?,
            Err(n) => {
                google::remove_client_secret(&self.dir, &credential, &host, self.fixture);
                self.store.forget_reservation(&credential)?;
                return Ok(Answer::GoogleClientExists { name: n });
            }
        }
        Ok(Answer::GoogleClientAdded(public(stored)))
    }
    pub(super) fn google_clients_list(&self) -> Result<Answer> {
        Ok(Answer::GoogleClients(self.store.google_clients()?.into_iter().map(public).collect()))
    }
    /// Round 13: every sign-in client in one list, Google's then Microsoft's.
    pub(super) fn sign_in_clients(&self) -> Result<Answer> {
        let mut v: Vec<SignInClient> = self.store.google_clients()?.into_iter().map(public).map(|c| SignInClient { id: c.id, name: c.name, provider: "google", client_id: c.client_id, tenant: None, internal: c.internal, domain: c.domain, added_ms: c.added_ms, accounts: c.accounts }).collect();
        v.extend(self.store.ms_registrations()?.into_iter().map(|r| SignInClient { id: r.id, name: r.name, provider: "microsoft", client_id: Some(r.app), tenant: Some(r.tenant), internal: false, domain: None, added_ms: r.added_ms, accounts: r.accounts }));
        Ok(Answer::SignInClients(v))
    }
    /// A name no other sign-in client has (Google's or Microsoft's), but `id`'s own.
    fn client_name_free(&self, id: &str, n: &str) -> Result<bool> {
        Ok(!self.store.google_client(n)?.is_some_and(|o| o.id != id) && !self.store.ms_registration(n)?.is_some_and(|o| o.id != id))
    }
    pub(super) fn rename_client(&mut self, client: &str, name: &str) -> Result<Answer> {
        let n = name.trim();
        // Round 13: a Microsoft registration, renamed by the same command.
        if self.store.google_client(client)?.is_none()
            && let Some(r) = self.store.ms_registration(client)?
        {
            if n.is_empty() || n.chars().count() > 100 || !self.client_name_free(&r.id, n)? {
                return Err(Fault::Invalid);
            }
            self.store.rename_ms_registration(&r.id, n)?;
            self.changed(vec![], vec![], true, false, false, false)?;
            return Ok(Answer::Configured);
        }
        let c = self.store.google_client(client)?.ok_or(Fault::Stale)?;
        if n.is_empty() || n.chars().count() > 100 || !self.client_name_free(&c.id, n)? {
            return Err(Fault::Invalid);
        }
        self.store.rename_google_client(&c.id, n)?;
        self.changed(vec![], vec![], true, false, false, false)?;
        Ok(Answer::Configured)
    }
    pub(super) fn remove_client(&mut self, client: &str) -> Result<Answer> {
        // Round 13: a Microsoft registration, removed by the same command (refused while used).
        if self.store.google_client(client)?.is_none()
            && let Some(r) = self.store.ms_registration(client)?
        {
            return Ok(match self.store.remove_ms_registration(&r.id)? {
                Err(accounts) => Answer::GoogleClientInUse { accounts },
                Ok(()) => {
                    self.changed(vec![], vec![], true, false, false, false)?;
                    Answer::Removed
                }
            });
        }
        let c = self.store.google_client(client)?.ok_or(Fault::Stale)?;
        match self.store.remove_google_client(&c.id)? {
            Err(accounts) => Ok(Answer::GoogleClientInUse { accounts }),
            Ok(()) => {
                google::remove_client_secret(&self.dir, &c.credential, &c.host, self.fixture);
                Ok(Answer::Removed)
            }
        }
    }
    /// Which of the person's clients would fit a Google address: an internal client of its
    /// organisation first, then the external ones.
    pub(super) fn client_fits(&self, address: &str) -> Vec<ClientFit> {
        let dom = domain_of(address);
        // External (or not known to be internal): any address. Internal: its organisation's,
        // known as said or learned; still unknown ("*"), the domains of its own accounts.
        let mut v: Vec<ClientFit> = self.store.google_clients().unwrap_or_default().into_iter().filter(|c| match c.domain.as_deref() {
            None => true,
            Some("*") => self.store.client_addresses(&c.id).unwrap_or_default().iter().any(|a| domain_of(a) == dom),
            Some(d) => Some(d) == dom.as_deref(),
        }).map(|c| ClientFit { internal: c.domain.is_some(), client: public(c) }).collect();
        v.sort_by_key(|f| !f.internal);
        v
    }
    /// An internal client can't sign in an address outside its organisation: said before any
    /// browser opens (Google would stop it on its own page, "org_internal").
    pub(super) fn client_refuses(&self, config: &str, address: Option<&str>) -> Result<()> {
        let Some(id) = config.strip_prefix(CLIENT_PREFIX) else { return Ok(()) };
        let c = self.store.google_client(id)?.ok_or(Fault::Stale)?;
        if let (Some(d), Some(a)) = (c.domain.as_deref().filter(|d| *d != "*"), address)
            && domain_of(a).as_deref() != Some(d)
        {
            return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "internalClient")));
        }
        Ok(())
    }
}
/// A held adoption's reason as a fixed word (ProviderFailure's reason is static).
fn held_reason(r: Option<&str>) -> &'static str {
    const KNOWN: [&str; 14] = ["keychainWouldAsk", "keychainDenied", "keychainUnavailable", "keychainMissing", "keychainError", "configUnreadable", "configNotClient", "signInNeeded", "refreshFailed", "refreshWaits", "noCredentialHost", "accountChanged", "store", "credentialFile"];
    r.and_then(|v| KNOWN.into_iter().find(|k| *k == v)).or_else(|| r.and_then(|v| ["clientInvalid", "clientDeleted", "clientDisabled", "clientNotFound", "clientRemoved"].into_iter().find(|k| *k == v))).unwrap_or("adoptionHeld")
}
