//! Microsoft accounts with a person's own app registration (round 12; docs/engine.md "Round 12:
//! Microsoft accounts with a person's own client"): the sign-in (PKCE, no secret, loopback or a
//! pasted address, through the same flows as Google's), an IMAP account reading with XOAUTH2
//! (outlook.office365.com) and sending with SMTP XOAUTH2 (smtp.office365.com, Sent filed by
//! Exchange), and the access token each connection uses, from the rotating refresh token kept
//! in the keychain.
use super::*;
use source_gmail::microsoft as ms;

/// Access tokens in memory only, per account, until a minute before they expire.
static ACCESS: std::sync::Mutex<BTreeMap<String, (zeroize::Zeroizing<String>, Instant)>> = std::sync::Mutex::new(BTreeMap::new());

/// Drops any cached Microsoft access token for `account` so a removed or newly added account with
/// the same id never reuses an earlier token.
pub(super) fn forget_access(account: &str) {
    ACCESS.lock().unwrap_or_else(|p| p.into_inner()).remove(account);
}

/// The access token for an OAuth (Microsoft) IMAP account: cached, else bought with the refresh
/// token from the keychain; the rotated refresh token is written back when this process may write
/// the credential store (an inboxctl reading command can't: Microsoft keeps the old one valid).
pub(super) async fn ms_access(c: &ImapAccount, dir: &Path, fixture: bool) -> Result<zeroize::Zeroizing<String>> {
    if let Some((t, until)) = ACCESS.lock().unwrap_or_else(|p| p.into_inner()).get(&c.name)
        && Instant::now() < *until
    {
        return Ok(t.clone());
    }
    let client = ms::Client::from_json(c.oauth.as_deref().ok_or(Fault::Invalid)?).ok_or(Fault::Invalid)?;
    let (d, key, host, file) = (dir.to_owned(), c.credential.clone(), c.host.clone(), c.file);
    let refresh = tokio::task::spawn_blocking(move || secrets::open(&d, &key, &host, fixture, file).and_then(|v| v.get()).map_err(|_| Fault::Credentials))
        .await
        .map_err(|_| Fault::Credentials)??;
    let g = ms::refresh(&client, &refresh).await.map_err(|e| match e {
        s::SourceError::Authorization => Fault::AuthRequired,
        other => Fault::from(other),
    })?;
    if let Some(new) = g.refresh.filter(|n| n.as_str() != refresh.as_str())
        && secrets::policy() == secrets::Policy::Write
    {
        let (d, key, host, file) = (dir.to_owned(), c.credential.clone(), c.host.clone(), c.file);
        let wrote = tokio::task::spawn_blocking(move || secrets::open(&d, &key, &host, fixture, file).and_then(|v| v.replace(&new)).map_err(|e| secrets::reason(&*e))).await;
        if !matches!(wrote, Ok(Ok(()))) {
            crate::log::note("microsoft: rotated refresh token not kept", c.name.clone());
        }
    }
    let until = Instant::now() + Duration::from_secs(g.expires_in.saturating_sub(60).max(30));
    ACCESS.lock().unwrap_or_else(|p| p.into_inner()).insert(c.name.clone(), (g.access.clone(), until));
    Ok(g.access)
}
/// What the sign-in brings back to the worker.
pub(super) type MsSignedIn = (zeroize::Zeroizing<String>, String, s::Discovery, String);

impl Worker {
    /// AccountInput::Microsoft: sign in with the person's own registration, then add the account
    /// (IMAP to read, SMTP to send). Test profiles name the stand-in (authority, IMAP, SMTP and
    /// the test CA), loopback only.
    pub(super) fn ms_sign_in(&mut self, id: u64, mut input: MicrosoftInput) -> Result<()> {
        Self::display_name(&input.name)?;
        let test = input.authority.is_some() || input.imap.is_some() || input.smtp.is_some() || input.test_ca.is_some();
        if test != self.fixture {
            return Err(Fault::Invalid);
        }
        let client = self.ms_client(&input)?;
        // Round 13: the name of a Microsoft account already here: sign it in again (as Google's).
        // From here on it goes by its id: its name can change, or be another's too.
        let again = self.config(&input.name).ok().filter(|c| c.oauth.is_some());
        if let Some(c) = &again {
            input.name.clone_from(&c.name);
        }
        if self.flows.values().any(|f| f.name == input.name)
            || again.is_none() && self.name_taken(&input.name)?
        {
            return Err(Fault::Invalid);
        }
        let key = match &again {
            Some(c) => c.name.clone(),
            None => self.account_key("imap", &input.name)?,
        };
        let (imap_host, imap_port) = input.imap.clone().or_else(|| again.as_ref().map(|c| (c.host.clone(), c.port))).unwrap_or((ms::IMAP_HOST.to_owned(), 993));
        if self.fixture && !source_imap::loopback(&imap_host) {
            return Err(Fault::Invalid);
        }
        // Signing in again opens Microsoft's page on the account's own address, and takes that
        // mailbox only.
        let expected = again.as_ref().map(|c| c.user.to_ascii_lowercase());
        let hint = again.as_ref().map(|c| c.user.clone()).or_else(|| input.name.contains('@').then(|| input.name.trim().to_owned()));
        let (tx, rx) = oneshot::channel();
        let (cancel_tx, mut cancel) = oneshot::channel::<()>();
        let push = self.push.clone();
        let fixture = self.fixture;
        let (key1, name, input1) = (key.clone(), input.name.clone(), input.clone());
        let job = self.jobs.spawn(async move {
            let result = caught("signIn", async {
                let flow = ms::Flow::begin(&client, input1.paste, hint.as_deref()).await?;
                push.send(Push::Authorization(Authorization {
                    request: id,
                    url: flow.url.to_string(),
                    mode: if flow.listener.is_some() { CompletionMode::Loopback } else { CompletionMode::Paste },
                }))
                .await
                .map_err(|_| Fault::Closed)?;
                let code = tokio::select! {
                    c = flow.code(rx) => c?,
                    _ = &mut cancel => return Err(Fault::Stale),
                };
                let grant = flow.exchange(code).await?;
                let address = grant.address.clone().ok_or(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidResponse, "msNoAddress")))?;
                if expected.as_ref().is_some_and(|e| *e != address.to_ascii_lowercase()) {
                    return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "msOtherAccount")));
                }
                // IMAP with the token now: IMAP turned off for the mailbox is said at sign-in.
                let config = Config {
                    name: key1.clone(),
                    user: address.clone(),
                    host: imap_host.clone(),
                    port: imap_port,
                    tls: Tls::Implicit,
                    test_ca: input1.test_ca.clone(),
                    fixture,
                    xoauth2: true,
                    writes: false,
                    at: vec![],
                };
                let source = Imap::connect(&config, &grant.access, vec![]).await?;
                let mut d = source.discover().await?;
                d.identity.endpoint = Some(address.clone());
                let refresh = grant.refresh.ok_or(Fault::AuthRequired)?;
                Ok::<MsSignedIn, Fault>((refresh, address, d, source.capabilities().join(" ")))
            })
            .await;
            Done::Microsoft { id, input: input1, key: key1, result }
        });
        self.flows.insert(id, google::Pending { asked: None, name, previous: again.map(|c| c.credential), tx: Some(tx), cancel: Some(cancel_tx), job });
        Ok(())
    }
    /// The registration an input names: the built-in one (refused while this build carries
    /// none) or the person's own; a test profile's stand-in base either way.
    fn ms_client(&self, input: &MicrosoftInput) -> Result<ms::Client> {
        let mut c = match &input.client {
            MicrosoftClient::BuiltIn => ms::built_in(self.fixture).ok_or(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "msNoBuiltInClient")))?,
            MicrosoftClient::Own { app, tenant } => {
                if !ms::well_formed_app(app) {
                    return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "msClientInvalid")));
                }
                ms::Client { app: app.clone(), tenant: tenant.clone(), base: None, source: ms::Source::Own }
            }
        };
        c.base = input.authority.clone();
        Ok(c)
    }
    pub(super) fn finish_ms(&mut self, id: u64, input: MicrosoftInput, key: String, result: Result<MsSignedIn>) {
        let Some(flow) = self.flows.remove(&id) else { return };
        let r = result.and_then(|(refresh, address, d, caps)| {
            let client = self.ms_client(&input)?;
            // Round 13: the registration named in the one list of sign-in clients.
            let named = |s: &Self| -> Result<()> {
                if matches!(client.source, ms::Source::Own) {
                    s.store.ms_registration_for(&client.app, &client.tenant, submission::now())?;
                }
                Ok(())
            };
            // Signed in again: the new refresh token in the account's own item, its registration
            // as given, and the account started afresh (as a new IMAP password does, but its
            // sending settings stay: they use the same token).
            let here = self.store.imap_accounts()?.into_iter().find(|c| c.name == key && c.oauth.is_some());
            // Removed since the page was opened, or another in its place: neither is what was signed in to.
            if here.as_ref().map(|c| &c.credential) != flow.previous.as_ref() {
                return Err(Fault::Stale);
            }
            if let Some(c) = here {
                secrets::open(&self.dir, &c.credential, &c.host, self.fixture, c.file).and_then(|v| v.replace(&refresh)).map_err(secrets::account_fault)?;
                let json = client.to_json();
                if c.oauth.as_deref() != Some(json.as_str()) {
                    self.store.set_imap_oauth(&key, &json)?;
                }
                named(self)?;
                ACCESS.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
                self.withdraw_sends(Some(&key));
                self.store.interrupt_writes(&key)?;
                // (Not reset_linked_submission: its SMTP settings use this same token and stay.)
                self.store.set_imap_signin_needed(&key, false)?;
                if let Some(w) = self.accounts.remove(&key) {
                    if let Some(h) = w.job {
                        h.abort();
                    }
                    if let Some(i) = w.request {
                        self.reply(i, Err(Fault::Stale));
                    }
                }
                self.cancel_account_reads(&key);
                self.track(key.clone());
                self.changed(vec![], vec![], true, true, true, true)?;
                self.notify_account(&key);
                return Ok(Answer::Connected);
            }
            let (imap_host, imap_port) = input.imap.clone().unwrap_or((ms::IMAP_HOST.to_owned(), 993));
            // (Added meanwhile, or by another way.)
            if self.store.imap_accounts()?.iter().any(|c| same_mailbox((&c.host, &c.user), (&imap_host, &address))) {
                return Err(Self::already_here());
            }
            if self.name_taken(&input.name)? {
                return Err(Fault::Invalid);
            }
            let (smtp_host, smtp_port) = input.smtp.clone().unwrap_or((ms::SMTP_HOST.to_owned(), 587));
            let c = ImapAccount {
                writes: false,
                name: key.clone(),
                display: input.name.clone(),
                host: imap_host,
                port: imap_port,
                tls: "implicit".into(),
                user: address.clone(),
                ca: input.test_ca.as_ref().map(|p| p.to_string_lossy().into_owned()),
                credential: uuid::Uuid::new_v4().to_string(),
                file: self.fixture,
                caps,
                oauth: Some(client.to_json()),
                imap_public: false,
                smtp_public: false,
            };
            // The refresh token is the account's item, reserved before it is written.
            self.store.reserve_credential(&c)?;
            let vault = secrets::open(&self.dir, &c.credential, &c.host, self.fixture, c.file).map_err(secrets::account_fault)?;
            if vault.put(&refresh).is_err() {
                let _gone = vault.remove();
                self.store.forget_reservation(&c.credential)?;
                return Err(Fault::Credentials);
            }
            if let Err(e) = self.store.add_imap(&c, &d) {
                let _gone = vault.remove();
                self.store.forget_reservation(&c.credential)?;
                return Err(e.into());
            }
            // Sending: Exchange's SMTP with the same token; Exchange files Sent itself.
            let sent = d.collections.iter().find(|x| x.role == s::Role::Sent).map(|x| x.key.clone()).unwrap_or_default();
            self.store.set_smtp(&key, &inbox_store::submission::SmtpSettings { host: smtp_host, port: smtp_port, starttls: true, user: address, credential: None, sent, filing: inbox_store::submission::SentFiling::Provider }, None)?;
            named(self)?;
            forget_access(&key);
            self.track(key.clone());
            self.changed(vec![], vec![], true, true, true, true)?;
            self.notify_account(&key);
            Ok(Answer::Connected)
        });
        self.note_sign_in("microsoft", &r);
        self.reply(id, r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forget_access_clears_only_the_named_account() {
        let until = Instant::now() + Duration::from_secs(600);
        {
            let mut map = ACCESS.lock().unwrap_or_else(|p| p.into_inner());
            map.insert("ms-removed".into(), (zeroize::Zeroizing::new("tok-old".into()), until));
            map.insert("ms-kept".into(), (zeroize::Zeroizing::new("tok-keep".into()), until));
        }
        forget_access("ms-removed");
        let mut map = ACCESS.lock().unwrap_or_else(|p| p.into_inner());
        assert!(!map.contains_key("ms-removed"));
        assert!(map.contains_key("ms-kept"));
        map.remove("ms-kept");
    }
}
