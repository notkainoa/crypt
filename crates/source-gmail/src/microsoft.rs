//! Microsoft accounts with a person's own app registration (round 12; docs/engine.md "Round 12:
//! Microsoft accounts with a person's own client"): Microsoft's identity platform (v2.0
//! authorize and token endpoints) for a public client: PKCE (S256), no secret, a loopback
//! redirect on any free port of http://localhost (Microsoft's rule), or a pasted address.
//! The access token is for IMAP and SMTP with XOAUTH2 (source-imap); the refresh token rotates.
use crate::{Error, Result};
use inbox_source::{FailureKind, ProviderFailure};
use oauth2::{CsrfToken, PkceCodeChallenge, PkceCodeVerifier};
use reqwest::Url;
use std::{sync::Arc, time::Duration};
use tokio::net::TcpListener;
use zeroize::Zeroizing;

/// What Inbox asks for: IMAP and SMTP as the person, a refresh token, and who they are.
pub const SCOPES: &str = "offline_access openid email profile https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send";
/// The tenant every personal Microsoft account (outlook.com, hotmail.com, live.com) belongs to.
pub const CONSUMERS_TENANT: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";
/// The servers, as Exchange Online and Outlook.com serve both kinds of account.
pub const IMAP_HOST: &str = "outlook.office365.com";
pub const SMTP_HOST: &str = "smtp.office365.com";

/// Where a registration comes from. Both are the same thing to sign in, refresh and connect:
/// one the app carries (for personal accounts: an outlook.com account can't register an app
/// without an Azure subscription) or the person's own (work accounts; round 12).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    #[default]
    Own,
    BuiltIn,
}
/// An app registration: its application (client) ID, the tenant to sign in through ("common",
/// "organizations", "consumers", a tenant ID or domain), where it comes from, and, for a test
/// profile, the stand-in's loopback base instead of login.microsoftonline.com.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Client {
    pub app: String,
    pub tenant: String,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub source: Source,
}
/// The registration this build of Inbox carries, if any: none for now (a build names one with
/// INBOX_MICROSOFT_APP_ID, its tenant with INBOX_MICROSOFT_TENANT, "consumers" when unset or
/// empty: a release workflow passes an unset repository variable as an empty string).
/// `test`: a test profile of a debug build may name one in INBOX_FIXTURE_MS_BUILT_IN
/// ("APP-ID[/TENANT]") to prove the path on the stand-in.
pub fn built_in(test: bool) -> Option<Client> {
    let named = if test && cfg!(debug_assertions) { inbox_source::lab_var!("INBOX_FIXTURE_MS_BUILT_IN").ok() } else { None };
    let (app, tenant) = match &named {
        Some(v) => v.split_once('/').map_or((v.as_str(), "consumers"), |(a, t)| (a, t)),
        None => (option_env!("INBOX_MICROSOFT_APP_ID")?.trim(), option_env!("INBOX_MICROSOFT_TENANT").map(str::trim).filter(|t| !t.is_empty()).unwrap_or("consumers")),
    };
    (well_formed_app(app) && well_formed_tenant(tenant)).then(|| Client { app: app.to_owned(), tenant: tenant.to_owned(), base: None, source: Source::BuiltIn })
}
impl Client {
    /// As kept with the account (imap_accounts.oauth).
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
    pub fn from_json(v: &str) -> Option<Self> {
        serde_json::from_str(v).ok()
    }
}
/// What a sign-in or a refresh gives.
pub struct Grant {
    pub access: Zeroizing<String>,
    pub expires_in: u64,
    /// The new refresh token (Microsoft rotates them): replaces the old one.
    pub refresh: Option<Zeroizing<String>>,
    /// The account's address and tenant, from the id_token (sign-in only).
    pub address: Option<String>,
    pub tenant_id: Option<String>,
}
/// An application ID as Microsoft writes them (a GUID).
pub fn well_formed_app(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() == 5 && parts.iter().zip([8, 4, 4, 4, 12]).all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn well_formed_tenant(t: &str) -> bool {
    !t.is_empty() && t.len() <= 128 && t.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
}
fn endpoints(c: &Client) -> Result<(Url, Url)> {
    if !well_formed_app(&c.app) || !well_formed_tenant(&c.tenant) {
        return Err(Error::Provider(ProviderFailure::local(FailureKind::InvalidRequest, "msClientInvalid")));
    }
    let base = match &c.base {
        Some(b) => {
            let u = Url::parse(b).map_err(|_| Error::Protocol)?;
            let local = u.host_str().is_some_and(|h| h == "127.0.0.1" || h.eq_ignore_ascii_case("localhost") || h == "[::1]");
            if !local || !matches!(u.scheme(), "http" | "https") || u.username() != "" || u.password().is_some() {
                return Err(Error::Protocol);
            }
            u.origin().ascii_serialization()
        }
        None => "https://login.microsoftonline.com".to_owned(),
    };
    let join = |p: &str| Url::parse(&format!("{base}/{}/oauth2/v2.0/{p}", c.tenant)).map_err(|_| Error::Protocol);
    Ok((join("authorize")?, join("token")?))
}
fn client() -> Result<reqwest::Client> {
    use rustls_platform_verifier::BuilderVerifierExt;
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Tls)?
        .with_platform_verifier()
        .map_err(|_| Error::Tls)?
        .with_no_client_auth();
    reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| Error::Protocol)
}
/// Microsoft's error (the error code and the AADSTS number at the front of its description)
/// as a reason the app says (the table in docs/engine.md).
pub fn reason(error: &str, description: &str) -> Error {
    let code = description.trim_start().strip_prefix("AADSTS").map(|r| r.chars().take_while(char::is_ascii_digit).collect::<String>()).unwrap_or_default();
    let local = |k, r| Error::Provider(ProviderFailure::local(k, r));
    match (error, code.as_str()) {
        (_, "65001" | "90094" | "90008") | ("consent_required", _) => local(FailureKind::Permission, "msConsentNeedsAdmin"),
        (_, "53003" | "7000112" | "50105" | "53000" | "530003") => local(FailureKind::Permission, "msTenantBlocksApp"),
        (_, "50020" | "700016" | "50194" | "500200" | "9002331" | "9002332") => local(FailureKind::Permission, "msWrongAccountType"),
        (_, "50011" | "500113") => local(FailureKind::InvalidRequest, "msRedirectNotRegistered"),
        (_, "7000218" | "700025") => local(FailureKind::InvalidRequest, "msNotPublicClient"),
        (_, "65004") | ("access_denied", _) => local(FailureKind::Permission, "msDeclined"),
        (_, "70008" | "700082" | "50173" | "50076" | "50079" | "54005" | "700084" | "50148") | ("invalid_grant" | "interaction_required", _) => Error::Authorization,
        ("unauthorized_client", _) => local(FailureKind::Permission, "msWrongAccountType"),
        ("invalid_client", _) => local(FailureKind::InvalidRequest, "msNotPublicClient"),
        // It answered: too busy, later (RFC 6749). Not "nobody is there", which is tried again soon.
        ("temporarily_unavailable", _) => local(FailureKind::Unavailable, "temporarily_unavailable"),
        _ => local(FailureKind::InvalidResponse, "msRefused"),
    }
}
fn token_answer(status: u16, raw: &[u8]) -> Result<Grant> {
    let v: serde_json::Value = serde_json::from_slice(raw).map_err(|_| Error::Provider(ProviderFailure::local(FailureKind::InvalidResponse, "msRefused")))?;
    if !(200..300).contains(&status) || v.get("error").is_some() {
        return Err(reason(v["error"].as_str().unwrap_or(""), v["error_description"].as_str().unwrap_or("")));
    }
    let access = v["access_token"].as_str().filter(|t| !t.is_empty() && t.len() <= 16 * 1024).ok_or(Error::Protocol)?;
    let refresh = v["refresh_token"].as_str().filter(|t| !t.is_empty() && t.len() <= 16 * 1024).map(|t| Zeroizing::new(t.to_owned()));
    let expires_in = v["expires_in"].as_u64().or_else(|| v["expires_in"].as_str().and_then(|s| s.parse().ok())).unwrap_or(3600).clamp(60, 86_400);
    // Who: the id_token's claims (not checked as a signature: it came straight from Microsoft
    // over TLS in answer to this flow's own code).
    let claims = v["id_token"].as_str().and_then(|t| t.split('.').nth(1)).and_then(|p| {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(p.trim_end_matches('=')).ok()
    }).and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let address = claims.as_ref().and_then(|c| c["email"].as_str().or(c["preferred_username"].as_str())).filter(|a| a.contains('@') && a.len() <= 254 && !a.chars().any(|ch| ch.is_control() || ch.is_whitespace())).map(str::to_ascii_lowercase);
    let tenant_id = claims.as_ref().and_then(|c| c["tid"].as_str()).filter(|t| well_formed_tenant(t)).map(str::to_owned);
    Ok(Grant { access: Zeroizing::new(access.to_owned()), expires_in, refresh, address, tenant_id })
}
async fn post_token(c: &Client, form: &[(&str, &str)]) -> Result<Grant> {
    let (_, token) = endpoints(c)?;
    let r = client()?.post(token).form(form).send().await.map_err(|e| match crate::http::transport(e) {
        // Somebody answered, and it isn't Microsoft.
        Error::Tls => Error::Tls,
        _ => Error::Offline,
    })?;
    let status = r.status().as_u16();
    if matches!(status, 429 | 503) {
        let retry_after = r.headers().get("Retry-After").and_then(|h| h.to_str().ok()).and_then(|h|
            h.parse().ok().or_else(|| httpdate::parse_http_date(h).ok().map(|t|
                t.duration_since(std::time::SystemTime::now()).unwrap_or_default().as_secs_f64().ceil() as u64)));
        return Err(Error::Provider(ProviderFailure {
            retry_after, ..ProviderFailure::local(FailureKind::RateLimited, "rateLimited")
        }));
    }
    let body = r.bytes().await.map_err(|_| Error::Offline)?;
    if body.len() > 256 * 1024 {
        return Err(Error::Limit);
    }
    token_answer(status, &body)
}
/// A new access token (and the rotated refresh token) from a refresh token.
pub async fn refresh(c: &Client, refresh_token: &str) -> Result<Grant> {
    post_token(c, &[("grant_type", "refresh_token"), ("client_id", &c.app), ("refresh_token", refresh_token), ("scope", SCOPES)]).await
}
/// Round 13 (provider facts): the token endpoint's refusal of a refresh token that is none.
pub struct TokenRefusal {
    pub status: u16,
    /// Microsoft's `error` ("invalid_grant").
    pub error: String,
    /// The AADSTS number at the front of its description.
    pub aadsts: String,
    /// Its `error_codes`, comma-separated.
    pub codes: String,
}
/// Round 13 (provider facts): ask the token endpoint, with this registration, for a token from
/// `bogus` (a refresh token that is none) and say how it refuses. No token is printed or kept.
pub async fn token_refusal(c: &Client, bogus: &str) -> Result<TokenRefusal> {
    let (_, token) = endpoints(c)?;
    let form = [("grant_type", "refresh_token"), ("client_id", c.app.as_str()), ("refresh_token", bogus), ("scope", SCOPES)];
    let r = client()?.post(token).form(&form).send().await.map_err(|_| Error::Offline)?;
    let status = r.status().as_u16();
    let body = r.bytes().await.map_err(|_| Error::Offline)?;
    if body.len() > 256 * 1024 {
        return Err(Error::Limit);
    }
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    let aadsts = v["error_description"].as_str().and_then(|d| d.trim_start().strip_prefix("AADSTS")).map(|r| r.chars().take_while(char::is_ascii_digit).collect()).unwrap_or_default();
    let codes = v["error_codes"].as_array().map(|a| a.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")).unwrap_or_default();
    Ok(TokenRefusal { status, error: v["error"].as_str().unwrap_or("").chars().take(64).collect(), aadsts, codes })
}
/// One sign-in: the page to open, and the loopback (or a pasted address) it comes back to.
pub struct Flow {
    c: Client,
    state: CsrfToken,
    verifier: PkceCodeVerifier,
    redirect: Url,
    pub url: Url,
    pub listener: Option<TcpListener>,
}
const PAGE_DONE: &str = "Microsoft let Aplos Mail in. You can close this page.";
const PAGE_OTHER: &str = "Aplos Mail isn't waiting for this page. You can close it.";
const PAGE_REFUSED: &str = "Microsoft didn't let Aplos Mail in, so nothing was added. You can close this page.";
impl Flow {
    /// `hint`: the address the person means (login_hint), so Microsoft opens on that account.
    pub async fn begin(c: &Client, paste: bool, hint: Option<&str>) -> Result<Self> {
        let (auth, _) = endpoints(c)?;
        // Any free port: Microsoft takes any port on a loopback redirect registered as
        // http://localhost. A pasted address uses a fixed one (nothing listens).
        let listener = if paste { None } else { Some(TcpListener::bind(("127.0.0.1", 0)).await.map_err(|_| Error::Offline)?) };
        let port = match &listener {
            Some(l) => l.local_addr().map_err(|_| Error::Offline)?.port(),
            None => 38923,
        };
        let redirect = Url::parse(&format!("http://localhost:{port}/")).map_err(|_| Error::Protocol)?;
        let state = CsrfToken::new_random();
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut url = auth;
        url.query_pairs_mut().extend_pairs([
            ("client_id", c.app.as_str()),
            ("response_type", "code"),
            ("redirect_uri", redirect.as_str()),
            ("response_mode", "query"),
            ("scope", SCOPES),
            ("state", state.secret().as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("prompt", "select_account"),
        ]);
        if let Some(h) = hint.filter(|h| h.len() <= 254 && h.contains('@') && !h.chars().any(|ch| ch.is_control() || ch.is_whitespace())) {
            url.query_pairs_mut().append_pair("login_hint", h);
        }
        Ok(Self { c: c.clone(), state, verifier, redirect, url, listener })
    }
    fn validate(&self, raw: &str) -> Result<Zeroizing<String>> {
        if raw.len() > 8192 {
            return Err(Error::Limit);
        }
        let mut u = Url::parse(raw.trim()).map_err(|_| Error::Protocol)?;
        let (mut state, mut code, mut error, mut description) = (None, None, None, String::new());
        for (k, v) in u.query_pairs() {
            match k.as_ref() {
                "state" if state.is_none() => state = Some(v.into_owned()),
                "code" if code.is_none() => code = Some(Zeroizing::new(v.into_owned())),
                "error" if error.is_none() => error = Some(v.into_owned()),
                "error_description" => description = v.chars().take(512).collect(),
                "error" | "code" | "state" => return Err(Error::Authorization),
                _ => (),
            }
        }
        u.set_query(None);
        u.set_fragment(None);
        let same_host = u.host_str().is_some_and(|h| h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1");
        if u.scheme() != "http" || !same_host || u.port() != self.redirect.port() || state.as_deref() != Some(self.state.secret().as_str()) {
            return Err(Error::Authorization);
        }
        if let Some(e) = error {
            return Err(reason(&e, &description));
        }
        code.filter(|s| !s.is_empty()).ok_or(Error::Authorization)
    }
    async fn listen(&self) -> Result<Zeroizing<String>> {
        let l = self.listener.as_ref().ok_or(Error::Protocol)?;
        loop {
            let (mut socket, _) = l.accept().await.map_err(|_| Error::Offline)?;
            let request = crate::oauth::read_callback(&mut socket).await.and_then(|u| self.validate(&u));
            let page = match &request {
                Ok(_) => PAGE_DONE,
                Err(Error::Provider(_)) => PAGE_REFUSED,
                Err(_) => PAGE_OTHER,
            };
            crate::oauth::respond_text(&mut socket, page, page == PAGE_OTHER).await;
            match request {
                Ok(code) => return Ok(code),
                Err(e @ Error::Provider(_)) => return Err(e),
                _ => {}
            }
        }
    }
    /// The code, from the browser coming back (loopback) or the pasted address, within five
    /// minutes. Microsoft's refusals end the flow at once, with their reason.
    pub async fn code(&self, paste: tokio::sync::oneshot::Receiver<Zeroizing<String>>) -> Result<Zeroizing<String>> {
        tokio::time::timeout(Duration::from_secs(300), async {
            tokio::select! {
                u = paste => self.validate(&u.map_err(|_| Error::Authorization)?),
                v = self.listen(), if self.listener.is_some() => v,
            }
        })
        .await
        .map_err(|_| Error::Authorization)?
    }
    /// Trade the code for tokens (no secret: the PKCE verifier proves the sign-in).
    pub async fn exchange(mut self, code: Zeroizing<String>) -> Result<Grant> {
        self.listener = None;
        let g = post_token(&self.c, &[
            ("grant_type", "authorization_code"),
            ("client_id", &self.c.app),
            ("code", &code),
            ("redirect_uri", self.redirect.as_str()),
            ("code_verifier", self.verifier.secret()),
            ("scope", SCOPES),
        ])
        .await?;
        if g.refresh.is_none() {
            return Err(Error::Provider(ProviderFailure::local(FailureKind::InvalidResponse, "msNoRefreshToken")));
        }
        Ok(g)
    }
}
