//! Web-application OAuth for a local client using its exact registered loopback redirect.
use crate::{Error, Result, http};
use oauth2::{CsrfToken, PkceCodeChallenge, PkceCodeVerifier};
use reqwest::Url;
use serde::Deserialize;
use std::{io::Read, net::IpAddr, path::{Path, PathBuf}, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
pub use inbox_api::provider::ClientProblem;
use zeroize::Zeroizing;
/// The one permission Inbox asks Google for: it reads, changes labels, keeps drafts and sends
/// (every Gmail call the source makes accepts it), and can't delete for good.
pub const MODIFY: &str = "https://www.googleapis.com/auth/gmail.modify";
/// Never asked for since the app's Google verification set: still taken in a token answer, so an
/// account whose grant listed it (asked together with gmail.modify before, or read-only) refreshes
/// as it did, with no new consent.
pub const SCOPE: &str = "https://www.googleapis.com/auth/gmail.readonly";
pub struct Config {
    pub(crate) id: String,
    secret: Zeroizing<String>,
    redirect: Url,
}
/// Where a sign-in client's id, secret and redirect come from (round 8): a KEY=VALUE file (tests,
/// the development client), or the text of a client the person added, kept in the system
/// credential store (the same three lines), or the client this build carries (built_in).
#[derive(Clone)]
pub enum ClientConfig {
    File(PathBuf),
    Stored(Arc<dyn http::Vault>),
    BuiltIn,
}
impl ClientConfig {
    pub fn load(&self) -> Result<Config> {
        match self {
            Self::File(p) => Config::load(p),
            Self::Stored(v) => Config::parse(&v.load()?),
            Self::BuiltIn => built_in().ok_or(Error::Protocol),
        }
    }
}
/// The Google client this build of Crypt carries, if any: Anomaly's "Desktop app" client, named
/// when the build is compiled by CRYPT_GOOGLE_CLIENT_ID and CRYPT_GOOGLE_CLIENT_SECRET (both set
/// and not empty; neither is ever in the repository). An installed app's secret ships inside it
/// and Google doesn't treat it as confidential; PKCE is what protects the sign-in. It signs in on
/// the same loopback address as a person's own client.
pub fn built_in() -> Option<Config> {
    let id = option_env!("CRYPT_GOOGLE_CLIENT_ID")?.trim();
    let secret = option_env!("CRYPT_GOOGLE_CLIENT_SECRET")?.trim();
    if id.is_empty() || secret.is_empty() || id.contains(char::is_whitespace) || secret.contains(char::is_whitespace) {
        return None;
    }
    Some(Config { id: id.to_owned(), secret: Zeroizing::new(secret.to_owned()), redirect: Url::parse(LOOPBACK).ok()? })
}
/// The loopback address a person's own desktop client signs in on (desktop clients take any
/// loopback port; the same one the development client registers).
pub const LOOPBACK: &str = "http://127.0.0.1:38921/v1/oauth/google/callback";
impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let mut raw = Zeroizing::new(String::new());
        std::fs::File::open(path)
            .map_err(|_| Error::Protocol)?
            .take(65537)
            .read_to_string(&mut raw)
            .map_err(|_| Error::Protocol)?;
        if raw.len() > 65536 {
            return Err(Error::Limit);
        }
        Self::parse(&raw)
    }
    /// GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET and GOOGLE_REDIRECT_URI, one per line.
    pub fn parse(raw: &str) -> Result<Self> {
        let (mut id, mut secret, mut redirect) = (None, None, None);
        for l in raw.lines() {
            let l = l.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let (k, v) = l
                .strip_prefix("export ")
                .unwrap_or(l)
                .split_once('=')
                .ok_or(Error::Protocol)?;
            let v = v.trim();
            let v = if v.starts_with('"') || v.starts_with('\'') {
                let q = v.as_bytes()[0];
                if v.len() < 2 || v.as_bytes().last() != Some(&q) {
                    return Err(Error::Protocol);
                }
                &v[1..v.len() - 1]
            } else {
                v
            };
            if v.is_empty() {
                return Err(Error::Protocol);
            }
            match k.trim() {
                "GOOGLE_CLIENT_ID" if id.is_none() => id = Some(v.into()),
                "GOOGLE_CLIENT_SECRET" if secret.is_none() => {
                    secret = Some(Zeroizing::new(v.into()))
                }
                "GOOGLE_REDIRECT_URI" if redirect.is_none() => redirect = Some(v),
                _ => return Err(Error::Protocol),
            }
        }
        let redirect = Url::parse(redirect.ok_or(Error::Protocol)?).map_err(|_| Error::Protocol)?;
        if !local(&redirect)
            || redirect.scheme() != "http"
            || redirect.port().is_none()
            || redirect.path() == "/"
            || !clean(&redirect)
        {
            return Err(Error::Protocol);
        }
        Ok(Self {
            id: id.ok_or(Error::Protocol)?,
            secret: secret.ok_or(Error::Protocol)?,
            redirect,
        })
    }
    pub fn id(&self) -> &str {
        &self.id
    }
}
/// The project number in a client ID, the part before the dash.
pub fn project_of(id: &str) -> Option<&str> {
    let (n, _) = id.split_once('-')?;
    (!n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())).then_some(n)
}
pub fn well_formed(id: &str) -> bool {
    id.strip_suffix(".apps.googleusercontent.com").and_then(|r| r.split_once('-')).is_some_and(|(n, k)| {
        !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) && k.len() >= 16 && k.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    })
}
/// A client from Google's downloaded JSON (client_secret_….json): the KEY=VALUE text, or why
/// not. "installed" is a desktop client; "web" needs this app's loopback address registered.
pub fn from_download(json: &str) -> std::result::Result<(String, Zeroizing<String>), ClientProblem> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| ClientProblem::MalformedId)?;
    let (kind, c) = v.as_object().and_then(|o| o.iter().next()).ok_or(ClientProblem::MalformedId)?;
    let id = c["client_id"].as_str().unwrap_or_default().to_owned();
    let secret = Zeroizing::new(c["client_secret"].as_str().unwrap_or_default().to_owned());
    if !well_formed(&id) {
        return Err(ClientProblem::MalformedId);
    }
    match kind.as_str() {
        "installed" => Ok((id, secret)),
        "web" if c["redirect_uris"].as_array().is_some_and(|r| r.iter().any(|u| u.as_str() == Some(LOOPBACK))) => Ok((id, secret)),
        "web" => Err(ClientProblem::WrongType { found: "web".into() }),
        other => Err(ClientProblem::WrongType { found: other.into() }),
    }
}
/// The KEY=VALUE text a client is kept as.
pub fn client_text(id: &str, secret: &str) -> Zeroizing<String> {
    Zeroizing::new(format!("GOOGLE_CLIENT_ID={id}\nGOOGLE_CLIENT_SECRET={secret}\nGOOGLE_REDIRECT_URI={LOOPBACK}\n"))
}
/// Ask Google's token endpoint about the client without a browser: an exchange of a code that
/// can't exist. "invalid_grant" means Google took the client and its secret (the code is what it
/// refuses); its client errors name the problem. Ok(None): the client is good as far as can be
/// told; Err: it couldn't be asked (offline).
pub async fn check_client(base: Option<&str>, cfg: &Config) -> Result<Option<ClientProblem>> {
    let e = Endpoints::new(base)?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(15)).redirect(reqwest::redirect::Policy::none()).build().map_err(|_| Error::Offline)?;
    let r = client
        .post(e.token.clone())
        .form(&[("grant_type", "authorization_code"), ("code", "inbox-client-check"), ("client_id", cfg.id.as_str()), ("client_secret", cfg.secret.as_str()), ("redirect_uri", cfg.redirect.as_str()), ("code_verifier", "inbox-client-check-inbox-client-check-inbox-client-check")])
        .send()
        .await
        .map_err(http::transport)?;
    let v: serde_json::Value = serde_json::from_slice(&http::bytes(r, 8192).await.unwrap_or_default()).unwrap_or_default();
    Ok(client_error(v["error"].as_str().unwrap_or_default(), v["error_description"].as_str().unwrap_or_default()))
}
/// Revoke a refresh token at Google (round 10): Google's revoke endpoint, the token in a form
/// body. Revoking it ends that client's grant for the account. A token Google already doesn't
/// know (400 invalid_token) counts as revoked; anything else is the failure, nothing assumed.
pub async fn revoke(base: Option<&str>, token: &str) -> Result<()> {
    let e = Endpoints::new(base)?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(15)).redirect(reqwest::redirect::Policy::none()).build().map_err(|_| Error::Offline)?;
    let r = client.post(e.revoke.clone()).form(&[("token", token)]).send().await.map_err(http::transport)?;
    let status = r.status();
    if status.is_success() {
        return Ok(());
    }
    let v: serde_json::Value = serde_json::from_slice(&http::bytes(r, 8192).await.unwrap_or_default()).unwrap_or_default();
    if status.as_u16() == 400 && v["error"].as_str() == Some("invalid_token") {
        return Ok(());
    }
    Err(Error::Provider(http::issue(status.as_u16(), &v, false)))
}
fn client_error(error: &str, description: &str) -> Option<ClientProblem> {
    match error {
        "deleted_client" => Some(ClientProblem::Deleted),
        "disabled_client" => Some(ClientProblem::Disabled),
        "invalid_client" if description.to_ascii_lowercase().contains("not found") => Some(ClientProblem::NotFound),
        "invalid_client" | "unauthorized_client" => Some(ClientProblem::WrongSecret),
        "redirect_uri_mismatch" => Some(ClientProblem::RedirectNotAllowed),
        _ => None,
    }
}
/// A client error from the token endpoint as the reason the person sees (Provider Permission):
/// "clientDeleted", "clientDisabled", "clientNotFound", "clientInvalid" (the secret changed, or
/// the client went: what a refresh months later meets).
fn client_reason(error: &str, description: &str) -> Option<&'static str> {
    Some(match client_error(error, description)? {
        ClientProblem::Deleted => "clientDeleted",
        ClientProblem::Disabled => "clientDisabled",
        ClientProblem::NotFound => "clientNotFound",
        _ => "clientInvalid",
    })
}
fn clean(u: &Url) -> bool {
    u.username().is_empty()
        && u.password().is_none()
        && u.query().is_none()
        && u.fragment().is_none()
}
pub(crate) fn local(u: &Url) -> bool {
    match u.host() {
        Some(urlhost) => match urlhost {
            url::Host::Domain(h) => h.eq_ignore_ascii_case("localhost"),
            url::Host::Ipv4(ip) => ip.is_loopback(),
            url::Host::Ipv6(ip) => ip.is_loopback(),
        },
        None => false,
    }
}
#[derive(Clone)]
pub struct Endpoints {
    pub(crate) api: Url,
    auth: Url,
    token: Url,
    revoke: Url,
}
impl Endpoints {
    pub(crate) fn fixture_tls(&self) -> bool {
        self.api.scheme() == "https" && local(&self.api)
    }
    pub fn host(&self) -> String {
        // Endpoints::new accepts only URLs with a host: never empty in practice.
        self.api.host().map(|h| h.to_string()).unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned()
    }
    pub fn origin(&self) -> String {
        self.api.origin().ascii_serialization()
    }
    pub fn new(base: Option<&str>) -> Result<Self> {
        let fixed = |s: &str| Url::parse(s).map_err(|_| Error::Protocol);
        if let Some(base) = base {
            let u = fixed(base)?;
            if !local(&u)
                || !clean(&u)
                || !matches!(u.scheme(), "http" | "https")
                || !matches!(u.path(), "/" | "/gmail/v1" | "/gmail/v1/")
            {
                return Err(Error::Protocol);
            }
            let join = |p| u.join(p).map_err(|_| Error::Protocol);
            Ok(Self {
                api: join("/gmail/v1/users/me/")?,
                auth: join("/oauth/authorize")?,
                token: join("/oauth/token")?,
                revoke: join("/oauth/revoke")?,
            })
        } else {
            Ok(Self {
                api: fixed("https://gmail.googleapis.com/gmail/v1/users/me/")?,
                auth: fixed("https://accounts.google.com/o/oauth2/v2/auth")?,
                token: fixed("https://oauth2.googleapis.com/token")?,
                revoke: fixed("https://oauth2.googleapis.com/revoke")?,
            })
        }
    }
}
pub struct Grant {
    pub access: Access,
    pub refresh: Zeroizing<String>,
    /// The change permission (gmail.modify) was granted. A grant that lists gmail.readonly alone
    /// (from before gmail.modify was the only scope asked) reads only: the account is read-only.
    pub modify: bool,
}
pub struct Access {
    pub(crate) token: Zeroizing<String>,
    pub(crate) expires: std::time::Instant,
}
#[derive(Deserialize)]
struct Tokens {
    access_token: Option<String>,
    refresh_token: Option<String>,
    #[serde(default, deserialize_with = "seconds")]
    expires_in: Option<u64>,
    scope: Option<String>,
    token_type: Option<String>,
}
/// expires_in as a number (as Google documents) or a string of digits; anything else fails the
/// answer (Protocol).
fn seconds<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<u64>, D::Error> {
    use serde::de::Error as _;
    match Option::<serde_json::Value>::deserialize(d)? {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => n.as_u64().map(Some).ok_or_else(|| D::Error::custom("expires_in")),
        Some(serde_json::Value::String(v)) => v.trim().parse::<u64>().map(Some).map_err(|_| D::Error::custom("expires_in")),
        Some(_) => Err(D::Error::custom("expires_in")),
    }
}
async fn exchange_tokens(
    client: &reqwest::Client,
    e: &Endpoints,
    params: &[(&str, &str)],
    diagnostics: bool,
    modify: bool,
    refresh: bool,
) -> Result<(Access, Option<Zeroizing<String>>, bool)> {
    let path = if e.token.path() == "/oauth/token" {
        "/oauth/token"
    } else {
        "/token"
    };
    let r = client
        .post(e.token.clone())
        .form(params)
        .send()
        .await
        .map_err(|e| {
            http::trace(diagnostics, "POST", path, &[], None, None);
            http::transport(e)
        })?;
    let status = r.status();
    if status.is_success() {
        http::trace(diagnostics, "POST", path, &[], Some(status.as_u16()), None);
    }
    let raw = Zeroizing::new(if status.is_success() {
        http::bytes(r, 32768).await?
    } else {
        http::bytes(r, 32768).await.unwrap_or_default()
    });
    if !status.is_success() {
        let error = serde_json::from_slice::<serde_json::Value>(&raw).ok();
        let issue = http::issue(status.as_u16(), error.as_ref().unwrap_or(&serde_json::Value::Null), false);
        http::trace(diagnostics, "POST", path, &[], Some(status.as_u16()), Some(issue));
    }
    let answer = token_answer(status.as_u16(), &raw, modify, refresh);
    // Round 12: a refresh Google refuses with invalid_grant (the grant expired or was revoked:
    // a testing-mode client's 7 days, the person's own revocation, a password change) says so;
    // Api::token turns it back into Authorization (sign in again) after keeping the reason.
    if refresh
        && matches!(answer, Err(Error::Authorization))
        && serde_json::from_slice::<serde_json::Value>(&raw).ok().is_some_and(|j| j["error"].as_str() == Some("invalid_grant"))
    {
        return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, "grantEnded")));
    }
    answer
}
/// A token endpoint's answer (code exchange or refresh), read (round 10: split from the call so
/// every shape Google documents, and others, can be checked): the access token, a new refresh
/// token if one came, and whether change was granted. An unknown shape is an error, never a
/// success and never a panic.
pub fn token_answer(status: u16, raw: &[u8], modify: bool, refresh: bool) -> Result<(Access, Option<Zeroizing<String>>, bool)> {
    if !(200..300).contains(&status) {
        let error = serde_json::from_slice::<serde_json::Value>(raw).ok();
        let mut issue = http::issue(status, error.as_ref().unwrap_or(&serde_json::Value::Null), false);
        // RFC 6749's "try later" (round 10): not a refusal.
        if error.as_ref().and_then(|j| j["error"].as_str()) == Some("temporarily_unavailable") {
            issue.kind = inbox_source::FailureKind::Unavailable;
        }
        let (code, said) = error.as_ref().map_or(("", ""), |j| (j["error"].as_str().unwrap_or_default(), j["error_description"].as_str().unwrap_or_default()));
        // The client itself refused (deleted, disabled, not found, its secret changed): the
        // person's own client to fix, said as such, not "sign in again".
        if let Some(reason) = client_reason(code, said) {
            return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, reason)));
        }
        return Err(
            if error
                .as_ref()
                .and_then(|j| j["error"].as_str())
                .is_some_and(|s| matches!(s, "invalid_grant" | "invalid_client" | "access_denied"))
            {
                Error::Authorization
            } else {
                Error::Provider(issue)
            },
        );
    }
    let t: Tokens = serde_json::from_slice(raw).map_err(|_| Error::Protocol)?;
    // A scope listed must be one this app asked for; a refresh never adds the change permission
    // to an account that hasn't it (modify is the account's, not the answer's). A fresh consent may come back with read alone (gmail.readonly granted to this client before, the change box
    // unticked): a read-only grant, not a failure. Neither: the person allowed nothing to read.
    // No scope at all: RFC 6749 §5.1 lets the server leave it out when it granted what was
    // asked, so that is what it means (before round 8 a fresh consent without it failed). A
    // grant narrower than it says is refused by Gmail on the first write (403, a Permission
    // fault), never taken silently.
    // Round 9: Google may also list scopes the person granted this client before (an
    // organisation's project whose consent screen has gmail.compose, say). Those below are
    // taken and ignored (the engine never uses them); any other is refused by name
    // (unexpectedScope) rather than as a generic authorization failure.
    const IGNORED: [&str; 8] = [
        "https://www.googleapis.com/auth/gmail.compose",
        "https://www.googleapis.com/auth/gmail.send",
        "https://www.googleapis.com/auth/gmail.labels",
        "https://www.googleapis.com/auth/gmail.metadata",
        "openid",
        "email",
        "https://www.googleapis.com/auth/userinfo.email",
        "https://www.googleapis.com/auth/userinfo.profile",
    ];
    if let Some(v) = t.scope.as_deref()
        && let Some(other) = v.split_whitespace().find(|s| *s != MODIFY && *s != SCOPE && !IGNORED.contains(s))
    {
        if std::env::var_os("INBOX_LOG").is_some() {
            eprintln!("source-gmail: the token lists a scope not asked for: {other}");
        }
        return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, "unexpectedScope")));
    }
    let ours = |v: &str| v.split_whitespace().filter(|s| *s == MODIFY || *s == SCOPE).collect::<Vec<_>>().join(" ");
    let known = |_: &str| true;
    let (scope_ok, granted_modify) = match t.scope.as_deref() {
        None => (true, modify),
        Some(v) if modify && v.split_whitespace().any(|s| s == MODIFY) => (known(v), true),
        Some(v) if modify && !refresh && v.split_whitespace().any(|s| s == SCOPE) => (known(v), false),
        Some(_) if modify && !refresh => {
            return Err(Error::Provider(inbox_source::ProviderFailure::local(
                inbox_source::FailureKind::Permission,
                "readDenied",
            )));
        }
        // A read-only account: something readable listed (modify, granted to this client
        // elsewhere, includes reading) is taken as read; the account stays read-only.
        Some(v) => (!ours(v).is_empty(), false),
    };
    // Google always says Bearer; anything else is an answer this build doesn't know: not a
    // reason to ask the person to sign in again (round 10).
    if !t.token_type.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("Bearer")) {
        return Err(Error::Protocol);
    }
    if !scope_ok {
        return Err(Error::Authorization);
    }
    let ttl = t
        .expires_in
        .filter(|v| *v > 0)
        .ok_or(Error::Protocol)?
        .min(86400);
    Ok((
        Access {
            token: Zeroizing::new(
                t.access_token
                    .filter(|s| !s.is_empty())
                    .ok_or(Error::Protocol)?,
            ),
            expires: std::time::Instant::now() + Duration::from_secs(ttl - ttl.min(60) / 2),
        },
        t.refresh_token
            .filter(|s| !s.is_empty())
            .map(Zeroizing::new),
        granted_modify,
    ))
}
pub async fn refresh(
    client: &reqwest::Client,
    e: &Endpoints,
    c: &Config,
    token: &str,
    diagnostics: bool,
    modify: bool,
) -> Result<(Access, Option<Zeroizing<String>>)> {
    let (access, rotated, _) = exchange_tokens(
        client,
        e,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", token),
            ("client_id", &c.id),
            ("client_secret", &c.secret),
        ],
        diagnostics,
        modify,
        true,
    )
    .await?;
    Ok((access, rotated))
}
pub struct Listener {
    primary: TcpListener,
    other: Option<TcpListener>,
}
impl Listener {
    async fn accept(&self) -> std::io::Result<(tokio::net::TcpStream, std::net::SocketAddr)> {
        match &self.other {
            None => self.primary.accept().await,
            Some(l) => tokio::select! {v=self.primary.accept()=>v,v=l.accept()=>v},
        }
    }
}
pub struct Flow {
    modify: bool,
    client: reqwest::Client,
    cfg: Config,
    endpoints: Endpoints,
    state: CsrfToken,
    verifier: PkceCodeVerifier,
    pub url: Url,
    pub listener: Option<Listener>,
}
impl Flow {
    pub async fn begin(path: &Path, base: Option<&str>, paste: bool) -> Result<Self> {
        Self::begin_scope(&ClientConfig::File(path.into()), base, paste, false, None).await
    }
    /// `hint`: the address the person means (login_hint), so Google's page opens on that
    /// account rather than whichever one the browser last used.
    pub async fn begin_scope(
        client: &ClientConfig,
        base: Option<&str>,
        paste: bool,
        modify: bool,
        hint: Option<&str>,
    ) -> Result<Self> {
        let cfg = client.load()?;
        let endpoints = Endpoints::new(base)?;
        let state = CsrfToken::new_random();
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut url = endpoints.auth.clone();
        url.query_pairs_mut().extend_pairs([
            ("client_id", cfg.id.as_str()),
            ("redirect_uri", cfg.redirect.as_str()),
            ("response_type", "code"),
            // gmail.modify alone, whatever the account will be allowed to do: the narrowest scope
            // that reads and changes mail, and the one the consent screen declares. A read-only
            // account is Inbox's own setting (writes_enabled), not a narrower grant.
            ("scope", MODIFY),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("state", state.secret()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ]);
        if let Some(h) = hint.filter(|h| h.len() <= 254 && h.contains('@') && !h.chars().any(|c| c.is_control() || c.is_whitespace())) {
            url.query_pairs_mut().append_pair("login_hint", h);
        }
        let host = cfg
            .redirect
            .host_str()
            .ok_or(Error::Protocol)?
            .trim_matches(['[', ']']);
        let ip = if host.eq_ignore_ascii_case("localhost") {
            IpAddr::from([127, 0, 0, 1])
        } else {
            host.parse().map_err(|_| Error::Protocol)?
        };
        let port = cfg.redirect.port().ok_or(Error::Protocol)?;
        let listener = if paste {
            None
        } else {
            match TcpListener::bind((ip, port)).await {
                Ok(primary) if host.eq_ignore_ascii_case("localhost") => {
                    match TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, port)).await {
                        Ok(other) => Some(Listener {
                            primary,
                            other: Some(other),
                        }),
                        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => None,
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::AddrNotAvailable
                                    | std::io::ErrorKind::Unsupported
                            ) =>
                        {
                            Some(Listener {
                                primary,
                                other: None,
                            })
                        }
                        Err(_) => return Err(Error::Offline),
                    }
                }
                Ok(primary) => Some(Listener {
                    primary,
                    other: None,
                }),
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => None,
                Err(_) => return Err(Error::Offline),
            }
        };
        Ok(Self {
            modify,
            client: http::client(&endpoints, client)?,
            cfg,
            endpoints,
            state,
            verifier,
            url,
            listener,
        })
    }
    fn validate(&self, raw: &str) -> Result<Zeroizing<String>> {
        if raw.len() > 8192 {
            return Err(Error::Limit);
        }
        let mut u = Url::parse(raw.trim()).map_err(|_| Error::Protocol)?;
        if u.fragment().is_some() {
            return Err(Error::Authorization);
        }
        let mut state = None;
        let mut code = None;
        let mut error = None;
        for (k, v) in u.query_pairs() {
            match k.as_ref() {
                "state" if state.is_none() => state = Some(v.into_owned()),
                "code" if code.is_none() => code = Some(Zeroizing::new(v.into_owned())),
                "error" if error.is_none() => error = Some(v.into_owned()),
                "error" | "code" | "state" => return Err(Error::Authorization),
                _ => (),
            }
        }
        u.set_query(None);
        if u != self.cfg.redirect || state.as_deref() != Some(self.state.secret().as_str()) {
            return Err(Error::Authorization);
        }
        // Google sends the person back with error=access_denied when they refuse (or any other
        // error): this flow is over, now, rather than at its five-minute limit.
        // An organisation's block (admin_policy_enforced, org_internal) when Google sends the
        // person back at all; it usually says so on its own page.
        match error.as_deref() {
            Some("admin_policy_enforced") => return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, "adminPolicy"))),
            // An internal client (its organisation's people only) used by an outside address.
            Some("org_internal") => return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, "internalClient"))),
            // A scope the client's consent screen doesn't allow.
            Some("invalid_scope") => return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, "scopeNotAllowed"))),
            Some("unauthorized_client" | "invalid_client") => return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, "clientInvalid"))),
            Some(_) => return Err(denied()),
            None => {}
        }
        code.filter(|s| !s.is_empty()).ok_or(Error::Authorization)
    }
    /// A single successful callback consumes this flow, and so does a refusal or a block with
    /// this flow's state. Unrelated paths and bad states get a plain page and are ignored.
    async fn listen(&self) -> Result<Zeroizing<String>> {
        let l = self.listener.as_ref().ok_or(Error::Protocol)?;
        loop {
            let (mut socket, _) = l.accept().await.map_err(|_| Error::Offline)?;
            let request = read_callback(&mut socket).await.and_then(|u| self.validate(&u));
            let page = match &request {
                Ok(_) => PAGE_DONE,
                Err(e) if is_denied(e) => PAGE_REFUSED,
                Err(e) if is_blocked(e) => PAGE_BLOCKED,
                Err(_) => PAGE_OTHER,
            };
            respond(&mut socket, page).await;
            match request {
                Ok(code) => return Ok(code),
                Err(e) if is_denied(&e) || is_blocked(&e) => return Err(e),
                _ => {}
            }
        }
    }
    /// The code, from the browser coming back (loopback) or the pasted address, within five
    /// minutes.
    pub async fn code(
        &self,
        paste: tokio::sync::oneshot::Receiver<Zeroizing<String>>,
    ) -> Result<Zeroizing<String>> {
        tokio::time::timeout(Duration::from_secs(300), async {
            tokio::select! {
               u=paste=>self.validate(&u.map_err(|_|Error::Authorization)?),
               v=self.listen(),if self.listener.is_some()=>v
            }
        })
        .await
        .map_err(|_| Error::Authorization)?
    }
    /// After the person closed the sign-in sheet in Inbox: keep the loopback address for up to
    /// two minutes (or until `until`, a new sign-in wanting it) so a browser that comes back
    /// late says so in plain words rather than failing to connect.
    pub async fn linger(&self, until: impl std::future::Future<Output = ()>) {
        let Some(l) = self.listener.as_ref() else { return };
        let path = self.cfg.redirect.path().to_owned();
        let serve = async {
            loop {
                let Ok((mut socket, _)) = l.accept().await else { return };
                let page = match read_callback(&mut socket).await {
                    Ok(u) if Url::parse(&u).is_ok_and(|u| u.path() == path) => PAGE_CLOSED,
                    _ => PAGE_OTHER,
                };
                respond(&mut socket, page).await;
            }
        };
        tokio::select! {
            _ = serve => {}
            _ = until => {}
            _ = tokio::time::sleep(Duration::from_secs(120)) => {}
        }
    }
    /// Trade the code for tokens.
    pub async fn exchange(mut self, code: Zeroizing<String>) -> Result<Grant> {
        // The loopback address is free again for another sign-in.
        self.listener = None;
        let (access, r, modify) = exchange_tokens(
            &self.client,
            &self.endpoints,
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("code_verifier", self.verifier.secret()),
                ("client_id", &self.cfg.id),
                ("client_secret", &self.cfg.secret),
                ("redirect_uri", self.cfg.redirect.as_str()),
            ],
            false,
            self.modify,
            false,
        )
        .await?;
        Ok(Grant {
            access,
            refresh: r.ok_or(Error::Authorization)?,
            modify,
        })
    }
    pub async fn finish(
        self,
        paste: tokio::sync::oneshot::Receiver<Zeroizing<String>>,
    ) -> Result<Grant> {
        let code = self.code(paste).await?;
        self.exchange(code).await
    }
}

const PAGE_DONE: &str = "Google let Aplos Mail in. You can close this page.";
const PAGE_REFUSED: &str = "Aplos Mail wasn't allowed, so nothing was added. You can close this page.";
const PAGE_BLOCKED: &str = "Your organization doesn't allow Aplos Mail, so nothing was added. You can close this page.";
const PAGE_CLOSED: &str = "Signing in was stopped in Aplos Mail. You can close this page.";
const PAGE_OTHER: &str = "Aplos Mail isn't waiting for this page. You can close it.";
/// Receive the redirect on a native client's loopback when the engine is on another machine.
/// The engine still owns the verifier, validates the redirect and exchanges the code.
pub async fn client_callback(listener: std::net::TcpListener, redirect: Url, state: Zeroizing<String>) -> Result<Zeroizing<String>> {
    let listener = TcpListener::from_std(listener).map_err(|_| Error::Offline)?;
    loop {
        let (mut socket, _) = listener.accept().await.map_err(|_| Error::Offline)?;
        let request = read_callback(&mut socket).await.map(Zeroizing::new);
        let valid = request.as_ref().ok().and_then(|raw| Url::parse(raw).ok()).is_some_and(|mut u| {
            let mut states = u.query_pairs().filter(|(k, _)| k == "state");
            let matches = states.next().is_some_and(|(_, v)| v == state.as_str()) && states.next().is_none();
            u.set_query(None);
            matches && u == redirect
        });
        respond_text(&mut socket, if valid { "Return to Aplos Mail to finish signing in." } else { PAGE_OTHER }, !valid).await;
        if valid { return request; }
    }
}

/// Read one HTTP request's head from the loopback socket: the full callback address.
pub(crate) async fn read_callback(socket: &mut tokio::net::TcpStream) -> Result<String> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut buf = Zeroizing::new(Vec::new());
        let mut chunk = [0; 512];
        while !buf.windows(4).any(|x| x == b"\r\n\r\n") {
            let n = socket.read(&mut chunk).await.map_err(|_| Error::Offline)?;
            if n == 0 || buf.len() + n > 8192 {
                return Err(Error::Protocol);
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let hdr = std::str::from_utf8(&buf).map_err(|_| Error::Protocol)?;
        let mut words = hdr
            .lines()
            .next()
            .ok_or(Error::Protocol)?
            .split_whitespace();
        if words.next() != Some("GET") {
            return Err(Error::Protocol);
        }
        let target = words.next().ok_or(Error::Protocol)?;
        if !target.starts_with('/') || target.starts_with("//") {
            return Err(Error::Protocol);
        }
        let mut hosts = hdr
            .lines()
            .skip(1)
            .filter_map(|l| l.split_once(':'))
            .filter(|(n, _)| n.eq_ignore_ascii_case("host"));
        let host = hosts.next().ok_or(Error::Protocol)?.1.trim();
        if hosts.next().is_some() || host.contains(['@', '/', '?', '#']) {
            return Err(Error::Protocol);
        }
        Ok(format!("http://{host}{target}"))
    })
    .await
    .map_err(|_| Error::Protocol)?
}
/// A plain page: what happened, and that the page can be closed.
async fn respond(socket: &mut tokio::net::TcpStream, page: &str) {
    let status = if std::ptr::eq(page, PAGE_OTHER) { "404 Not Found" } else { "200 OK" };
    let r = format!(
        "HTTP/1.1 {status}\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\r\n{page}",
        page.len()
    );
    let _written = socket.write_all(r.as_bytes()).await;
}
/// A plain page for another sign-in's loopback (round 12: Microsoft's).
pub(crate) async fn respond_text(socket: &mut tokio::net::TcpStream, page: &str, not_found: bool) {
    let status = if not_found { "404 Not Found" } else { "200 OK" };
    let r = format!(
        "HTTP/1.1 {status}\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\r\n{page}",
        page.len()
    );
    let _written = socket.write_all(r.as_bytes()).await;
}
/// The person refused the consent (Provider Permission "consentDenied").
fn denied() -> Error {
    Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, "consentDenied"))
}
fn is_denied(e: &Error) -> bool {
    matches!(e, Error::Provider(p) if p.reason == "consentDenied")
}
/// An organisation's policy stopped it (Provider Permission "adminPolicy").
fn is_blocked(e: &Error) -> bool {
    matches!(e, Error::Provider(p) if p.reason == "adminPolicy")
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The built-in client is the build's own: none unless CRYPT_GOOGLE_CLIENT_ID and
    /// CRYPT_GOOGLE_CLIENT_SECRET were both set when it was compiled; then exactly those, on the
    /// loopback every sign-in uses. (The gate runs it both ways, the second with fake values.)
    #[test]
    fn built_in_client_is_the_builds() {
        let named = option_env!("CRYPT_GOOGLE_CLIENT_ID").zip(option_env!("CRYPT_GOOGLE_CLIENT_SECRET")).filter(|(i, s)| !i.trim().is_empty() && !s.trim().is_empty());
        match (named, ClientConfig::BuiltIn.load()) {
            (None, loaded) => assert!(loaded.is_err() && built_in().is_none()),
            (Some((id, secret)), Ok(c)) => {
                assert_eq!(c.id(), id.trim());
                assert_eq!(c.secret.as_str(), secret.trim());
                assert_eq!(c.redirect.as_str(), LOOPBACK);
            }
            (Some(_), Err(_)) => panic!("CRYPT_GOOGLE_CLIENT_ID and CRYPT_GOOGLE_CLIENT_SECRET are set but no client was built in"),
        }
    }
}
