//! Round 13 (inboxctl provider-facts): how an IMAP or Microsoft account's servers behave
//! (source_imap::facts), what this profile knows of its Sent filing, and, for Microsoft, how the
//! token endpoint refuses a refresh token that is none. Reads secrets, never writes them.
use super::*;
use inbox_store::submission::SmtpSettings;
use source_gmail::microsoft as ms;
use zeroize::Zeroizing;

/// A refresh token that is none, for the token endpoint's refusal codes.
const BOGUS_REFRESH: &str = "invalid-refresh-token-for-facts";

async fn read_secret(dir: &Path, key: &str, host: &str, fixture: bool, file: bool) -> std::result::Result<Zeroizing<String>, String> {
    let (d, k, h) = (dir.to_owned(), key.to_owned(), host.to_owned());
    tokio::task::spawn_blocking(move || secrets::open(&d, &k, &h, fixture, file).and_then(|v| v.get()).map_err(|_| "no password in the credential store".to_owned()))
        .await
        .map_err(|_| "no password in the credential store".to_owned())?
}
async fn gather(c: ImapAccount, settings: Option<SmtpSettings>, dir: PathBuf, fixture: bool, domain: String, mut sent: Vec<(String, String)>) -> Vec<(String, String)> {
    let at = network::mail_server(&c).await;
    let smtp_at = match &settings {
        Some(s) => network::sending_server(&c, &s.host, s.port).await,
        None => Ok(None),
    };
    let (Ok(at), Ok(smtp_at)) = (at, smtp_at) else {
        return vec![("server".into(), "not asked (another device named it, and its name doesn't lead to public addresses now)".into())];
    };
    let secret = if c.oauth.is_some() {
        microsoft::ms_access(&c, &dir, fixture).await.map_err(|e| format!("no access token: {e:?}"))
    } else {
        read_secret(&dir, &c.credential, &c.host, fixture, c.file).await
    };
    let smtp_secret = match settings.as_ref().and_then(|s| s.credential.as_ref().map(|k| (k, &s.host))) {
        Some((k, host)) if c.oauth.is_none() => read_secret(&dir, k, host, fixture, c.file).await,
        _ => secret.clone(),
    };
    let config = Config {
        name: c.name.clone(),
        user: c.user.clone(),
        host: c.host.clone(),
        port: c.port,
        tls: if c.tls == "implicit" { Tls::Implicit } else { Tls::Starttls },
        fixture,
        test_ca: c.ca.clone().map(PathBuf::from),
        xoauth2: c.oauth.is_some(),
        writes: false,
        at,
    };
    let target = settings.as_ref().map(|s| source_imap::facts::SmtpTarget {
        host: &s.host,
        port: s.port,
        starttls: s.starttls,
        at: smtp_at,
        user: &s.user,
        secret: smtp_secret.as_ref().map(|v| v.as_str()).map_err(String::as_str),
    });
    let secret = secret.as_ref().map(|v| v.as_str()).map_err(String::as_str);
    let mut lines = source_imap::facts::provider_facts(&config, secret, target, &domain).await;
    lines.append(&mut sent);
    match c.oauth.as_deref() {
        None => lines.push(("token.endpoint".into(), "not applicable (password account)".into())),
        Some(raw) => match ms::Client::from_json(raw) {
            None => lines.push(("token.endpoint".into(), "not tried (the account's registration doesn't read)".into())),
            Some(client) => match ms::token_refusal(&client, BOGUS_REFRESH).await {
                Ok(r) => {
                    lines.push(("token.status".into(), r.status.to_string()));
                    lines.push(("token.error".into(), r.error));
                    lines.push(("token.aadsts".into(), if r.aadsts.is_empty() { "none said".into() } else { format!("AADSTS{}", r.aadsts) }));
                    lines.push(("token.error_codes".into(), if r.codes.is_empty() { "none said".into() } else { r.codes }));
                }
                Err(e) => lines.push(("token.endpoint".into(), format!("not seen ({e:?})"))),
            },
        },
    }
    lines
}
impl Worker {
    pub(super) fn provider_facts(&mut self, id: u64, account: &str) -> Result<()> {
        if self.google_config(account)?.is_some() {
            return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "factsImapOnly")));
        }
        let c = self.config(account)?;
        let a = c.name.clone();
        let address = self.store.own_address(&a)?.unwrap_or_else(|| c.user.clone());
        let domain = address.rsplit_once('@').map(|(_, d)| d.to_ascii_lowercase()).unwrap_or_default();
        // Sent filing: what this profile already knows (no mail is sent).
        let settings = self.store.smtp(&a)?;
        use inbox_store::submission::SentFiling;
        let files = match settings.as_ref().map(submission::sent_filing) {
            None => "unknown (no SMTP settings)",
            Some(SentFiling::Observe) => "unknown (not observed on a sent message yet)",
            Some(SentFiling::Provider) => "yes",
            Some(SentFiling::Append) => "no (Aplos Mail files a copy)",
        };
        let sent = vec![("sent.server_files".into(), files.into())];
        let (dir, fixture) = (self.dir.clone(), self.fixture);
        self.jobs.spawn(async move { Done::ProviderFacts { id, lines: caught_or("facts", gather(c, settings, dir, fixture, domain, sent), Vec::new).await } });
        Ok(())
    }
}
