use super::*;
/// The last address Discover named as Google, for 10 minutes: the sign-in's login_hint.
pub(super) static GOOGLE_HINT: std::sync::Mutex<Option<(Instant, String)>> = std::sync::Mutex::new(None);
fn google_hint() -> Option<String> {
    GOOGLE_HINT.lock().unwrap_or_else(|p| p.into_inner()).as_ref().filter(|(t, _)| t.elapsed() < Duration::from_secs(600)).map(|(_, a)| a.clone())
}
use inbox_store::GoogleAccount;
use source_gmail::{
    Api, Gmail,
    oauth::{Endpoints, Flow},
};
use zeroize::Zeroizing;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub(super) fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
/// A new account's sign-in that came back as another address than the one typed: kept, not
/// saved, until KeepSignIn (or CancelGoogle, or ten minutes).
pub(super) struct Held {
    pub(super) input: GoogleInput,
    pub(super) d: s::Discovery,
    pub(super) aliases: Vec<s::SendAs>,
    pub(super) token: Zeroizing<String>,
    pub(super) modify: bool,
    pub(super) read_only: bool,
    at: Instant,
}
static HELD: std::sync::Mutex<BTreeMap<u64, Held>> = std::sync::Mutex::new(BTreeMap::new());
pub(super) fn hold(request: u64, input: GoogleInput, d: s::Discovery, aliases: Vec<s::SendAs>, token: Zeroizing<String>, modify: bool, read_only: bool) {
    let mut h = HELD.lock().unwrap_or_else(|p| p.into_inner());
    h.retain(|_, v| v.at.elapsed() < Duration::from_secs(600));
    h.insert(request, Held { input, d, aliases, token, modify, read_only, at: Instant::now() });
}
pub(super) fn take_held(request: u64) -> Option<Held> {
    HELD.lock().unwrap_or_else(|p| p.into_inner()).remove(&request).filter(|v| v.at.elapsed() < Duration::from_secs(600))
}
pub(super) use inbox_store::same_google_address;
pub(super) struct Pending {
    /// The address the person typed (the sign-in hint) for a new account.
    pub(super) asked: Option<String>,
    pub(super) job: AbortHandle,
    pub(super) name: String,
    pub(super) previous: Option<String>,
    pub(super) tx: Option<oneshot::Sender<Zeroizing<String>>>,
    /// Closing the sheet: the flow stops, keeping its loopback page for a late browser.
    pub(super) cancel: Option<oneshot::Sender<()>>,
}
pub(super) struct Cached {
    pub(super) api: Arc<Api>,
    live: Arc<std::sync::Mutex<bool>>,
}
pub(super) fn credential_host(base: Option<&str>, fixture: bool) -> Result<String> {
    if base.is_some() != fixture {
        return Err(Fault::Invalid);
    }
    Ok(Endpoints::new(base).map_err(|_| Fault::Invalid)?.host())
}
/// A person's own client's KEY=VALUE text, from the system credential store (a private file in a
/// fixture profile, loopback only).
pub(super) fn client_secret_text(dir: &Path, handle: &str, host: &str, fixture: bool) -> Result<Zeroizing<String>> {
    secrets::open(dir, handle, host, fixture, fixture).and_then(|v| v.get()).map_err(|_| Fault::Credentials)
}
pub(super) fn put_client_secret(dir: &Path, handle: &str, host: &str, fixture: bool, text: &str) -> Result<()> {
    secrets::open(dir, handle, host, fixture, fixture).and_then(|v| v.put(text)).map_err(secrets::account_fault)
}
pub(super) fn remove_client_secret(dir: &Path, handle: &str, host: &str, fixture: bool) {
    let _gone = secrets::open(dir, handle, host, fixture, fixture).and_then(|v| v.remove());
}
impl Worker {
    /// An account's or a sign-in's client: 'client:<id>' is one the person added (its text in
    /// the credential store), GOOGLE_BUILT_IN the one this build carries, anything else a
    /// configuration file's path.
    pub(super) fn client_config(&self, config: &str) -> Result<source_gmail::oauth::ClientConfig> {
        use inbox_store::google_clients::CLIENT_PREFIX;
        if config == crate::api::GOOGLE_BUILT_IN {
            // A build without one (an account added by a build that had it): as a client
            // removed, the person chooses another.
            return source_gmail::oauth::built_in()
                .map(|_| source_gmail::oauth::ClientConfig::BuiltIn)
                .ok_or(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "clientRemoved")));
        }
        match config.strip_prefix(CLIENT_PREFIX) {
            Some(id) => {
                // A client removed meanwhile (only possible with no account on it): sign in again.
                let c = self.store.google_client(id)?.ok_or(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "clientRemoved")))?;
                Ok(source_gmail::oauth::ClientConfig::Stored(Arc::new(GrantStore { host: c.host, fixture: self.fixture, dir: self.dir.clone(), handle: c.credential, live: Arc::new(std::sync::Mutex::new(true)) })))
            }
            None => Ok(source_gmail::oauth::ClientConfig::File(config.into())),
        }
    }
}
struct GrantStore {
    host: String,
    fixture: bool,
    dir: PathBuf,
    handle: String,
    live: Arc<std::sync::Mutex<bool>>,
}
impl source_gmail::Vault for GrantStore {
    fn load(&self) -> source_gmail::Result<Zeroizing<String>> {
        let live = self
            .live
            .lock()
            .map_err(|_| s::SourceError::Authorization)?;
        if !*live {
            return Err(s::SourceError::Authorization);
        }
        secrets::open(
            &self.dir,
            &self.handle,
            &self.host,
            self.fixture,
            self.fixture,
        )
        .and_then(|v| v.get())
        .map_err(|_| s::SourceError::Credentials)
    }
    fn replace(&self, token: &str) -> source_gmail::Result<()> {
        let live = self
            .live
            .lock()
            .map_err(|_| s::SourceError::Authorization)?;
        if !*live {
            return Err(s::SourceError::Authorization);
        }
        secrets::open(
            &self.dir,
            &self.handle,
            &self.host,
            self.fixture,
            self.fixture,
        )
        .and_then(|v| v.replace(token))
        .map_err(|_| s::SourceError::Credentials)
    }
}
/// A secret read once (round 10: the adoption's proof reads both with prompts off, then
/// refreshes in the background without touching the keychain); a token Google rotates is
/// still written to the account's own item.
pub(super) struct PreRead {
    value: Zeroizing<String>,
    write: Option<GrantStore>,
}
impl PreRead {
    pub(super) fn text(value: Zeroizing<String>) -> Self {
        Self { value, write: None }
    }
    pub(super) fn token(value: Zeroizing<String>, dir: &Path, handle: &str, host: &str, fixture: bool) -> Self {
        Self { value, write: Some(GrantStore { host: host.to_owned(), fixture, dir: dir.to_owned(), handle: handle.to_owned(), live: Arc::new(std::sync::Mutex::new(true)) }) }
    }
}
impl source_gmail::Vault for PreRead {
    fn load(&self) -> source_gmail::Result<Zeroizing<String>> {
        Ok(self.value.clone())
    }
    fn replace(&self, token: &str) -> source_gmail::Result<()> {
        match &self.write {
            Some(g) => g.replace(token),
            None => Err(s::SourceError::Credentials),
        }
    }
}
/// Exact engine `Fault` captured when a lazy Gmail store loader (`google_subset` / `google_known`)
/// fails before crossing the `SourceError` boundary, so `Fault::from` runs immediately (noting
/// damage / full disk) and the round ends with that exact fault on every stream.
#[derive(Clone, Default)]
pub(super) struct LoaderFault(Arc<std::sync::Mutex<Option<Fault>>>);

impl LoaderFault {
    fn record(&self, fault: Fault) {
        let mut slot = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if slot.is_none() {
            *slot = Some(fault);
        }
    }
    pub(super) fn take(&self) -> Option<Fault> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

fn map_loader_result<T>(
    res: std::result::Result<inbox_store::Result<T>, tokio::task::JoinError>,
    fault: &LoaderFault,
) -> std::result::Result<T, s::SourceError> {
    match res {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(e)) => {
            fault.record(Fault::from(e));
            Err(s::SourceError::Protocol)
        }
        Err(_) => {
            fault.record(Fault::Closed);
            Err(s::SourceError::Offline)
        }
    }
}

#[derive(Clone)]
pub(super) enum Remote {
    Imap(ImapAccount, bool),
    Google(GoogleAccount, Arc<Api>),
}
impl Remote {
    pub(super) async fn open_source(
        self,
        dir: &Path,
        replica: bool,
    ) -> Result<(Box<dyn Source>, String, bool)> {
        let (src, caps, google, _) = self.open_source_tracked(dir, replica).await?;
        Ok((src, caps, google))
    }
    pub(super) async fn open_source_tracked(
        self,
        dir: &Path,
        replica: bool,
    ) -> Result<(Box<dyn Source>, String, bool, LoaderFault)> {
        let loader_fault = LoaderFault::default();
        match self {
            Self::Imap(c, fixture) => {
                let _observed = source_imap::HISTORY.try_with(|p| p.stage("load committed messages", None));
                let known = if replica {
                    let d = dir.to_owned();
                    let a = c.name.clone();
                    tokio::task::spawn_blocking(move || Store::open(&d, false)?.known(&a))
                        .await
                        .map_err(|_| Fault::Closed)??
                } else {
                    vec![]
                };
                let _observed = source_imap::HISTORY.try_with(|p| p.stage("IMAP connect", None));
                let src = connect(c, dir.to_owned(), fixture, known, false).await?;
                let caps = src.capabilities().join(" ");
                Ok((Box::new(src), caps, false, loader_fault))
            }
            Self::Google(c, api) => {
                let gmail = if replica {
                    let d_sub = dir.to_owned();
                    let a_sub = c.id.clone();
                    let f_sub = loader_fault.clone();
                    let subset: source_gmail::SubsetLoader = Arc::new(move |ids: Vec<String>| {
                        let d = d_sub.clone();
                        let a = a_sub.clone();
                        let f = f_sub.clone();
                        Box::pin(async move {
                            let res = tokio::task::spawn_blocking(move || {
                                Store::open(&d, false)?.google_subset(&a, &ids)
                            })
                            .await;
                            map_loader_result(res, &f)
                        })
                    });
                    let d_all = dir.to_owned();
                    let a_all = c.id.clone();
                    let f_all = loader_fault.clone();
                    let all: source_gmail::FullLoader = Arc::new(move || {
                        let d = d_all.clone();
                        let a = a_all.clone();
                        let f = f_all.clone();
                        Box::pin(async move {
                            let res = tokio::task::spawn_blocking(move || {
                                Store::open(&d, false)?.google_known(&a)
                            })
                            .await;
                            map_loader_result(res, &f)
                        })
                    });
                    Gmail::new_lazy(api, c.id, Some(c.email), subset, all)
                } else {
                    Gmail::new(api, c.id, Some(c.email), vec![])
                };
                Ok((
                    Box::new(gmail),
                    "gmail.readonly history native-threads labels".into(),
                    true,
                    loader_fault,
                ))
            }
        }
    }
    pub(super) async fn open(
        self,
        dir: &Path,
        replica: bool,
    ) -> Result<(Box<dyn Source>, Vec<String>, s::Discovery, String, LoaderFault)> {
        let (source, caps, google, loader_fault) = self.open_source_tracked(dir, replica).await?;
        let d = source.discover().await?;
        let streams = if google {
            vec![d.stream.clone()]
        } else {
            d.collections.iter().map(|b| b.key.clone()).collect()
        };
        Ok((source, streams, d, caps, loader_fault))
    }
}
impl Worker {
    /// By its id or name, as `config`.
    pub(super) fn google_config(&self, a: &str) -> Result<Option<GoogleAccount>> {
        let Some(id) = self.store.find_account(a)? else { return Ok(None) };
        Ok(self.store.google_accounts()?.into_iter().find(|c| c.id == id))
    }
    pub(super) fn account_id(&self, a: &str) -> Result<String> {
        if let Some(c) = self.google_config(a)? {
            Ok(c.id)
        } else {
            match self.config(a) {
                Ok(c) => Ok(c.name),
                Err(Fault::Invalid) => self.store.peer_account_id(a)?.ok_or(Fault::Invalid),
                Err(e) => Err(e),
            }
        }
    }
    pub(super) fn retire_google(&mut self, a: &str) {
        if let Some(c) = self.google_clients.remove(a) {
            c.api.retire();
            *c.live.lock().unwrap_or_else(|p| p.into_inner()) = false;
        }
    }
    pub(super) fn remote(&mut self, a: &str) -> Result<Remote> {
        self.reach(a, false)
    }
    /// remote; `round`: a refused password is tried once more all the same (signin.rs).
    pub(super) fn reach(&mut self, a: &str, round: bool) -> Result<Remote> {
        if self.path == NetworkPath::Offline {
            return Err(Fault::Offline);
        }
        // A copy of a profile (round 11) contacts no server.
        if crate::api::PROFILE_COPY.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
            return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "profileCopy")));
        }

        if let Some(c) = self.google_config(a)? {
            if c.needs_auth {
                return Err(Fault::AuthRequired);
            }
            let wait = c.not_before.saturating_sub(now_s());
            if wait > 0 {
                return Err(Fault::RateLimited(wait));
            }
            let api = if let Some(api) = self.google_clients.get(&c.id) {
                api.api.clone()
            } else {
                let live = Arc::new(std::sync::Mutex::new(true));
                let vault = Arc::new(GrantStore {
                    host: credential_host(c.base.as_deref(), self.fixture)?,
                    fixture: self.fixture,
                    dir: self.dir.clone(),
                    handle: c.credential.clone(),
                    live: live.clone(),
                });
                let mut api = Api::new(c.base.as_deref(), &self.client_config(&c.config)?, None, Some(vault))?;
                api.diagnostics = self.diagnostics;
                api.configure_grant(c.modify, c.writes_enabled);
                let (until, units, full) = self.store.claim_google_budget(&c.id)?;
                let delay = until
                    .map(|v| Duration::from_millis(v.saturating_sub(now_ms())))
                    .unwrap_or(source_gmail::QUOTA_WINDOW);
                api.restore_budget(
                    delay,
                    units,
                    full.map(|v| Duration::from_millis(v.saturating_sub(now_ms()))),
                );
                let api = Arc::new(api);
                self.google_clients.insert(
                    c.id.clone(),
                    Cached {
                        api: api.clone(),
                        live,
                    },
                );
                api
            };
            Ok(Remote::Google(c, api))
        } else {
            if !round && self.store.imap_signin_needed(a)? {
                return Err(Fault::AuthRequired);
            }
            if !round && self.waits_out(a) {
                return Err(signin::unsure());
            }
            Ok(Remote::Imap(self.config(a)?, self.fixture))
        }
    }
    pub(super) async fn release_google_budgets(&self) -> Result<()> {
        for (a, c) in &self.google_clients {
            let (left, units, credit) = c.api.remaining_budget().await;
            self.store.release_google_budget(
                a,
                now_ms().saturating_add(left.as_millis() as u64 + 1),
                units,
                now_ms().saturating_add(credit.as_millis() as u64 + 1),
            )?;
        }
        Ok(())
    }
    pub(super) fn grant_error(&mut self, a: &str, f: Fault) -> Result<()> {
        if !self.google_clients.contains_key(a) {
            return Ok(());
        }
        match f {
            Fault::AuthRequired => self.signin_needed(a)?,
            f if let Some(secs) = f.retry_after() => {
                let seconds = secs.saturating_add(1);
                self.store
                    .google_cooldown(a, now_s().saturating_add(seconds))?;
                if let Some(w) = self.accounts.get_mut(a) {
                    let delay = Duration::from_secs(seconds);
                    w.due = Instant::now() + delay;
                    w.state = SyncState::Retry { cause: f, delay };
                }
                self.notify_account(a);
            }
            _ => (),
        }
        Ok(())
    }
    pub(super) fn signin_needed(&mut self, a: &str) -> Result<()> {
        self.store.require_google_signin(a, None)?;
        if let Some(w) = self.accounts.get_mut(a) {
            w.state = SyncState::SignInNeeded;
        }
        self.notify_account(a);
        Ok(())
    }
    pub(super) fn disable_google_writes(&mut self, account: &str) -> Result<()> {
        let c = self.google_config(account)?.ok_or(Fault::Invalid)?;
        if let Some(api) = self.google_clients.get(&c.id) {
            api.api.disable_writes();
        }
        // An email on its way out of which nothing has left waits again, so that it is a draft with the
        // others that wait. (One that has begun is looked for in Sent.)
        self.withdraw_sends(Some(&c.id));
        self.store.disable_google_writes(&c.id)?;
        // Do not let an earlier authorization callback re-enable a switch just turned off.
        let flows = self
            .flows
            .iter()
            .filter(|(_, f)| f.name == c.id)
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in flows {
            if let Some(f) = self.flows.remove(&id) {
                f.job.abort();
                self.reply(id, Err(Fault::Stale));
            }
        }
        if let Some(w) = self.accounts.get_mut(&c.id)
            && w.writing
        {
            if let Some(h) = w.job.take() {
                h.abort();
            }
            w.run = 0;
            w.writing = false;
            w.state = SyncState::Idle;
            w.due = Instant::now();
            let req = w.request.take();
            self.notify_account(&c.id);
            if let Some(id) = req {
                self.reply(id, Err(Fault::Stale));
            }
        }
        self.changed(vec![c.id], vec![], true, true, true, true)
    }
    pub(super) fn google_auth(
        &mut self,
        id: u64,
        mut input: GoogleInput,
        add: bool,
        modify: bool,
    ) -> Result<()> {
        Self::display_name(&input.name)?;
        credential_host(input.api_base.as_deref(), self.fixture)?;
        let endpoints = Endpoints::new(input.api_base.as_deref()).map_err(|_| Fault::Invalid)?;
        if input.api_base.is_some() {
            input.api_base = Some(endpoints.origin());
        }
        // A configuration file by its full path; a person's own client as 'client:<id>'; the one
        // this build carries as GOOGLE_BUILT_IN.
        let own = input.oauth_config.to_str().is_some_and(|p| p.starts_with(inbox_store::google_clients::CLIENT_PREFIX) || p == crate::api::GOOGLE_BUILT_IN);
        if !own {
            input.oauth_config = input
                .oauth_config
                .canonicalize()
                .map_err(|_| Fault::Invalid)?;
        }
        let client = self.client_config(input.oauth_config.to_str().ok_or(Fault::Invalid)?)?;
        // The account first: one signed in again may have a name another has too. From here on it
        // goes by its id.
        let existing = self.google_config(&input.name)?;
        if let Some(c) = &existing {
            input.name.clone_from(&c.id);
        }
        if self.flows.values().any(|f| f.name == input.name) {
            return Err(Fault::Full);
        }
        if existing.is_none() && self.name_taken(&input.name)? {
            return Err(Fault::Invalid);
        }
        if modify && existing.is_none() && !add {
            return Err(Fault::Invalid);
        }
        if existing.as_ref().is_some_and(|c| c.base != input.api_base) {
            return Err(Fault::Invalid);
        }
        let a = if let Some(c) = &existing {
            c.id.clone()
        } else {
            self.account_key("google", &input.name)?
        };
        let previous = existing.as_ref().map(|c| c.credential.clone());
        let expected = existing.map(|c| c.email);
        // The account to open Google's page on: this account's own address when signing in
        // again, else a name that is an address, else what Discover just named as Google.
        let hint = expected.clone().or_else(|| input.name.contains('@').then(|| input.name.trim().to_owned())).or_else(google_hint);
        let (expected_known, hint_typed) = (expected.is_some(), hint.clone());
        // An internal client and an address outside its organisation: said now, not on Google's
        // page.
        self.client_refuses(input.oauth_config.to_str().unwrap_or_default(), expected.as_deref().or(input.name.contains('@').then_some(input.name.trim())))?;
        let (tx, rx) = oneshot::channel();
        let (cancel_tx, mut cancel) = oneshot::channel::<()>();
        let name = input.name.clone();
        let push = self.push.clone();
        let (sign_in, wake) = (self.sign_in.clone(), self.wake.clone());
        // One loopback address for every sign-in: a stopped flow lingering on it lets go when a
        // new one starts (its generation moves on); an active one keeps it (the new one pastes).
        self.google_generation.send_modify(|g| *g += 1);
        let mine = *self.google_generation.borrow();
        let mut generation = self.google_generation.subscribe();
        let port = self.google_port.clone();
        let job = self.jobs.spawn(async move {
            let result = caught("signIn", async {
                let _port = tokio::time::timeout(Duration::from_secs(2), port.lock_owned()).await.ok();
                let flow = Flow::begin_scope(
                    &client,
                    input.api_base.as_deref(),
                    input.paste,
                    modify,
                    hint.as_deref(),
                )
                .await
                .map_err(|e| {
                    if matches!(e, s::SourceError::Protocol) {
                        Fault::Invalid
                    } else {
                        e.into()
                    }
                })?;
                push.send(Push::Authorization(Authorization {
                    request: id,
                    url: flow.url.to_string(),
                    mode: if flow.listener.is_some() {
                        CompletionMode::Loopback
                    } else {
                        CompletionMode::Paste
                    },
                }))
                .await
                .map_err(|_| Fault::Closed)?;
                let code = tokio::select! {
                    c = flow.code(rx) => c?,
                    _ = &mut cancel => {
                        flow.linger(async {
                            while generation.changed().await.is_ok() {
                                if *generation.borrow() != mine {
                                    break;
                                }
                            }
                        })
                        .await;
                        return Err(Fault::Stale);
                    }
                };
                drop(_port);
                // The browser came back: "Finishing sign-in…" (Cancel still stops it).
                // Nothing to do if the other side has gone: no one waits for this.
                let _unheard = sign_in.send(SignInProgress { request: id, stage: SignInStage::Finishing });
                wake();
                let rest = async {
                let grant = flow.exchange(code).await?;
                let granted_modify = grant.modify;
                let api = Arc::new(Api::new(
                    input.api_base.as_deref(),
                    &client,
                    Some(grant.access),
                    None,
                )?);
                // Round 12: read without the account's address as a condition, so a sign-in again
                // that came back as another Google account says which (Done::Google compares).
                let _ = &expected;
                let source = Gmail::new(api, a, None, vec![]);
                let d = source.discover().await?;
                let aliases = source.send_as().await?;
                Ok::<_, Fault>((d, aliases, grant.refresh, granted_modify))
                };
                tokio::select! {
                    r = rest => r,
                    _ = &mut cancel => Err(Fault::Stale),
                }
            })
            .await;
            Done::Google {
                id,
                input,
                add,
                modify,
                result,
            }
        });
        self.flows.insert(
            id,
            Pending {
                asked: if expected_known { None } else { hint_typed },
                name,
                previous,
                tx: Some(tx),
                cancel: Some(cancel_tx),
                job,
            },
        );
        Ok(())
    }
    pub(super) fn save_google(
        &mut self,
        i: GoogleInput,
        d: s::Discovery,
        aliases: &[s::SendAs],
        token: &str,
        modify: bool,
    ) -> Result<()> {
        let old = self.google_config(&i.name)?;
        if old.is_none() && self.name_taken(&i.name)? {
            return Err(Fault::Invalid);
        }
        let email = d
            .identity
            .endpoint
            .as_deref()
            .ok_or(Fault::AuthRequired)?
            .to_owned();
        if old.as_ref().is_some_and(|c| {
            c.id != d.account || !c.email.eq_ignore_ascii_case(&email) || c.base != i.api_base
        }) {
            return Err(Fault::AuthRequired);
        }
        if self.store.google_accounts()?.iter().any(|c| {
            c.id != d.account && same_google_address(&c.email, &email) && c.base == i.api_base
        }) {
            return Err(Fault::Invalid);
        }
        // The same mailbox by an app password.
        if old.is_none() && self.store.imap_accounts()?.iter().any(|c| inbox_api::rewrites_from(&c.host) && same_google_address(&c.user, &email)) {
            return Err(Fault::Invalid);
        }
        let a = d.account.clone();
        let c = GoogleAccount {
            modify,
            writes_enabled: modify,
            id: a.clone(),
            // (Signed in again by its id, it keeps its name.)
            name: old.as_ref().map_or(i.name, |o| o.name.clone()),
            email,
            base: i.api_base,
            config: i.oauth_config.to_str().ok_or(Fault::Invalid)?.into(),
            credential: uuid::Uuid::new_v4().to_string(),
            needs_auth: false,
            sign_in_reason: None,
            not_before: 0,
        };
        let host = credential_host(c.base.as_deref(), self.fixture)?;
        let vault = secrets::open(&self.dir, &c.credential, &host, self.fixture, self.fixture)
            .map_err(secrets::account_fault)?;
        self.store
            .reserve_handle(&c.credential, &host, self.fixture)?;
        let result = vault
            .put(token)
            .map_err(|_| Fault::Credentials)
            .and_then(|_| {
                self.store
                    .save_google(
                        &c,
                        &d,
                        old.as_ref().map(|x| x.credential.as_str()),
                        aliases,
                        super::submission::now(),
                    )
                    .map_err(Into::into)
            });
        if let Err(f) = result {
            vault.remove().map_err(|_| Fault::Credentials)?;
            self.store.forget_reservation(&c.credential)?;
            return Err(f);
        }
        if let Some(w) = self.accounts.remove(&a) {
            if let Some(h) = w.job {
                h.abort();
            }
            if let Some(r) = w.request {
                self.reply(r, Err(Fault::Stale));
            }
        }
        self.withdraw_sends(Some(&a));
        self.store.interrupt_writes(&a)?;
        self.cancel_account_reads(&a);
        self.retire_google(&a);
        if old.is_none() {
            self.store.release_google_budget(
                &a,
                now_ms() + source_gmail::QUOTA_WINDOW.as_millis() as u64,
                2,
                now_ms() + 22,
            )?;
        }
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        self.start_network_monitor();
        self.track(a.clone());
        self.changed(vec![], vec![], true, true, true, true)?;
        self.notify_account(&a);
        // Another client (round 10): the old sign-in is kept for the person to revoke or keep
        // (Account.old_grant); the store recorded it instead of queueing it for removal.
        if let Some(old) = old.filter(|o| o.config == c.config) {
            secrets::open(
                &self.dir,
                &old.credential,
                &host,
                self.fixture,
                self.fixture,
            )
            .and_then(|v| v.remove())
            .map_err(|_| Fault::Credentials)?;
            self.store.forget_reservation(&old.credential)?;
        }
        Ok(())
    }
    pub(super) fn direct_probe(&mut self, id: u64, key: Key) -> Result<()> {
        let a = key.account;
        let epoch = self.accounts.get(&a).ok_or(Fault::Invalid)?.epoch;
        let remote = self.remote(&a)?;
        let dir = self.dir.clone();
        let targets = self.store.member_ids(&a, &key.id)?;
        if targets.is_empty() {
            return Err(Fault::Invalid);
        }
        self.jobs.spawn(async move {
            let result = caught("look", async {
                let (src, _, _) = remote.open_source(&dir, false).await?;
                let mut boxes = BTreeMap::new();
                let mut unread = 0;
                let mut starred = 0;
                for chunk in targets.chunks(32) {
                    let s::Evidence::Present(ch) = src
                        .probe(s::ProbeRequest {
                            targets: chunk
                                .iter()
                                .map(|k| s::Target {
                                    key: k.clone(),
                                    revision: None,
                                })
                                .collect(),
                            operation: None,
                        })
                        .await?
                    else {
                        return Err(Fault::Stale);
                    };
                    for c in ch {
                        if let s::Change::Placements {
                            ref collections, ..
                        } = c
                        {
                            for b in collections {
                                *boxes.entry(b.clone()).or_insert(0) += 1;
                            }
                        }
                        if let s::Change::Placements {
                            unread: u,
                            starred: f,
                            ..
                        }
                        | s::Change::Flags {
                            unread: u,
                            starred: f,
                            ..
                        } = c
                        {
                            unread += usize::from(u);
                            starred += usize::from(f);
                        }
                    }
                }
                Ok(Answer::Probed {
                    boxes,
                    members: targets.len(),
                    unread,
                    starred,
                })
            })
            .await;
            Done::Probe {
                id,
                a,
                epoch,
                result,
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod lazy_loader_fault_tests {
    use super::*;

    #[test]
    fn map_loader_result_preserves_storage_disk_full_busy_corrupt_and_join_closed() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            // 1. DiskFull -> DISK_FULL flag set + Fault::Storage
            crate::api::DISK_FULL.store(false, std::sync::atomic::Ordering::Relaxed);
            let f = LoaderFault::default();
            let disk_full = inbox_store::Error::Io(std::io::Error::from(
                std::io::ErrorKind::StorageFull,
            ));
            let err = map_loader_result::<Vec<s::ReplicaEntry>>(Ok(Err(disk_full)), &f);
            assert!(matches!(err, Err(s::SourceError::Protocol)));
            assert!(crate::api::DISK_FULL.load(std::sync::atomic::Ordering::Relaxed));
            assert!(matches!(f.take(), Some(Fault::Storage)));
            crate::api::DISK_FULL.store(false, std::sync::atomic::Ordering::Relaxed);

            // 2. Busy -> Fault::Busy
            let f = LoaderFault::default();
            let err = map_loader_result::<Vec<s::ReplicaEntry>>(Ok(Err(inbox_store::Error::Busy)), &f);
            assert!(matches!(err, Err(s::SourceError::Protocol)));
            assert!(matches!(f.take(), Some(Fault::Busy)));

            // 3. JoinError (aborted/panicked blocking task) -> Fault::Closed
            let f = LoaderFault::default();
            let join_err = tokio::task::spawn_blocking(|| -> inbox_store::Result<Vec<s::ReplicaEntry>> {
                panic!("boom")
            })
            .await;
            let err = map_loader_result(join_err, &f);
            assert!(matches!(err, Err(s::SourceError::Offline)));
            assert!(matches!(f.take(), Some(Fault::Closed)));
        });
    }
}
