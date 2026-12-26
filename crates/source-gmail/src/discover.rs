//! Discover the incoming and outgoing servers for an address. Trusted address domains answer
//! locally. Else explicit SRV endpoints take precedence over inferred provider settings; the
//! provider table, MX and autoconfig retain their usual fallback order. Only guess as a last resort.
mod dns;
use std::collections::BTreeMap;
use std::time::Duration;
use inbox_api::providers::{self, Host, Kind, MxPick, Password, Provider, Trust, Username};
pub use inbox_api::provider::{AppPassword, Discovery, DiscoverySource, ProviderKind, Security, ServerSetting, SignIn, UsernameForm};

/// A host name: 253 characters at most, two labels or more of lower-case letters, digits and
/// hyphens (no label empty, over 63 characters, or leading or trailing a hyphen). The
/// reserved loopback name is also a complete host, without an address-domain suffix.
fn valid_host(host: &str) -> bool {
    let label = |l: &str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    host == "localhost" || host.len() <= 253 && host.contains('.') && host.split('.').all(label)
}
/// The record's host on this address's domain, in ASCII; a fixed name as it is; None for the
/// account's own (never filled in, guessed or shown), or a name that isn't one.
fn host_for(host: Host, domain: &str) -> Option<String> {
    match host {
        Host::Fixed(h) => Some(h.to_owned()),
        Host::OnDomain { before, after } => match url::Host::parse(&format!("{before}{domain}{after}")) {
            Ok(url::Host::Domain(h)) => valid_host(&h).then_some(h),
            _ => None,
        },
        Host::PerAccount => None,
    }
}
/// What the record's servers take as the user name: an empty literal one is the person's own.
fn username(form: Username) -> UsernameForm {
    match form {
        Username::Address => UsernameForm::Address,
        Username::LocalPart => UsernameForm::LocalPart,
        Username::Other => UsernameForm::Literal(String::new()),
    }
}
/// Whether the record's servers are looked up first, its own only the fallback (the table's
/// trust rule): they were never reached, or are a pattern.
fn needs_lookup(p: &Provider) -> bool {
    matches!(p.kind, Kind::Imap | Kind::Google) && p.imap.is_some() && p.trust == Trust::Unchecked
}
/// The record's answer: its kind, sign-in, servers and the one reason there are none.
fn answer(address: &str, domain: &str, p: &Provider, source: DiscoverySource, named: bool) -> Discovery {
    let setting = |s: providers::Server| -> Vec<ServerSetting> {
        let Some(host) = host_for(s.host, domain) else { return vec![] };
        vec![ServerSetting { host, port: s.port, security: s.security, username: username(p.username) }]
    };
    let (imap, smtp) = match p.kind {
        Kind::Imap | Kind::Google | Kind::Bridge => (p.imap.map(setting).unwrap_or_default(), p.smtp.map(setting).unwrap_or_default()),
        Kind::Microsoft | Kind::Unsupported => (vec![], vec![]),
    };
    let sign_in = match p.kind {
        Kind::Google => SignIn::Google,
        Kind::Microsoft => SignIn::Microsoft,
        Kind::Imap => match p.password {
            Password::AppPassword | Password::AppPasswordIf2fa => SignIn::Password {
                app_password: Some(AppPassword { provider: p.name.into(), page: p.app_password_url.unwrap_or_default().into(), needs_two_factor: p.password == Password::AppPasswordIf2fa }),
            },
            Password::Account | Password::OauthOnly => SignIn::Password { app_password: None },
        },
        Kind::Bridge | Kind::Unsupported => SignIn::Password { app_password: None },
    };
    let (reason, complete) = match p.kind {
        Kind::Bridge => (Some("bridgeRequired"), true),
        Kind::Unsupported => (Some("noImap"), true),
        Kind::Imap if matches!(p.imap.map(|s| s.host), Some(Host::PerAccount)) => (Some("accountServer"), true),
        Kind::Imap if p.imap.is_some_and(|s| matches!(s.host, Host::OnDomain { .. })) && imap.is_empty() => (Some("notFound"), false),
        Kind::Imap | Kind::Google | Kind::Microsoft => (None, true),
    };
    Discovery {
        address: address.into(),
        provider: match p.kind {
            Kind::Google => ProviderKind::Google,
            Kind::Microsoft => ProviderKind::Microsoft,
            Kind::Imap => ProviderKind::Imap,
            Kind::Bridge if !imap.is_empty() => ProviderKind::Imap,
            Kind::Bridge | Kind::Unsupported => ProviderKind::Unknown,
        },
        provider_name: named.then(|| p.name.into()),
        provider_id: named.then(|| p.id.into()),
        sign_in,
        imap,
        smtp,
        source,
        smtp_source: None,
        complete,
        reason,
    }
}

/// Recorded answers for tests: {"dns": {"MX d": ["host"], "SRV _imaps._tcp.d": [[prio, weight, port, "target"]]},
/// "http": {"url": "body"}, "delay_ms": N, "offline": bool}.
#[derive(Clone, Default, serde::Deserialize)]
struct Recorded {
    #[serde(default)]
    dns: BTreeMap<String, Vec<serde_json::Value>>,
    #[serde(default)]
    http: BTreeMap<String, String>,
    #[serde(default)]
    delay_ms: u64,
    #[serde(default)]
    offline: bool,
    #[serde(default)]
    http_delay_ms: Option<u64>,
    /// The servers that take a connection ("mail.example:993").
    #[serde(default)]
    open: Vec<String>,
}
fn recorded() -> Option<Recorded> {
    let p = inbox_source::lab_var_os!("INBOX_TEST_DISCOVERY")?;
    Some(serde_json::from_slice(&std::fs::read(p).ok()?).unwrap_or_default())
}
#[derive(Debug, PartialEq, Eq)]
enum Fail {
    Network,
    Missing,
}
/// Whether something takes connections there. Nothing is said to it. `public`: another device
/// asks, and only public addresses are tried.
async fn answers(rec: &Option<Recorded>, server: &ServerSetting, public: bool) -> bool {
    if let Some(r) = rec {
        return r.open.contains(&format!("{}:{}", server.host, server.port));
    }
    let Ok(found) = tokio::net::lookup_host((server.host.as_str(), server.port)).await else { return false };
    let found: Vec<_> = found.collect();
    !found.is_empty() && !(public && found.iter().any(|a| inbox_domain::refused_address(a.ip()))) && tokio::net::TcpStream::connect(found.as_slice()).await.is_ok()
}
/// The guesses with those that answer first, and whether any did.
async fn answering_first(rec: &Option<Recorded>, guesses: Vec<ServerSetting>, public: bool, budget: Duration) -> (Vec<ServerSetting>, bool) {
    let mut asked = Vec::new();
    for (at, server) in guesses.iter().enumerate() {
        let (rec, server) = (rec.clone(), server.clone());
        asked.push((at, tokio::spawn(async move { tokio::time::timeout(budget, answers(&rec, &server, public)).await.unwrap_or(false) })));
    }
    let mut here = std::collections::BTreeSet::new();
    for (at, asked) in asked {
        if asked.await.unwrap_or(false) {
            here.insert(at);
        }
    }
    let (first, rest): (Vec<_>, Vec<_>) = guesses.into_iter().enumerate().partition(|(at, _)| here.contains(at));
    (first.into_iter().chain(rest).map(|(_, server)| server).collect(), !here.is_empty())
}
async fn lookup_mx(resolver: &dns::Resolver, rec: &Option<Recorded>, domain: &str) -> Result<Vec<String>, Fail> {
    if let Some(r) = rec {
        tokio::time::sleep(Duration::from_millis(r.delay_ms)).await;
        if r.offline {
            return Err(Fail::Network);
        }
        return r.dns.get(&format!("MX {domain}")).map(|v| v.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).ok_or(Fail::Missing);
    }
    let rr = resolver.query(domain, 15).await?;
    let mut v: Vec<(u16, String)> = rr.into_iter().filter_map(|r| match r {
        dns::Record::Mx(p, h) => Some((p, h)),
        _ => None,
    }).collect();
    v.sort();
    if v.is_empty() {
        return Err(Fail::Missing);
    }
    Ok(v.into_iter().map(|(_, h)| h).collect())
}
async fn lookup_srv(resolver: &dns::Resolver, rec: &Option<Recorded>, name: &str, security: Security) -> Result<Vec<ServerSetting>, Fail> {
    let records = if let Some(r) = rec {
        tokio::time::sleep(Duration::from_millis(r.delay_ms)).await;
        if r.offline {
            return Err(Fail::Network);
        }
        let rows = r.dns.get(&format!("SRV {name}")).ok_or(Fail::Missing)?;
        rows.iter().filter_map(|row| {
            let (priority, weight, port, host): (u16, u16, u16, String) = serde_json::from_value(row.clone()).ok()?;
            Some(dns::Record::Srv(priority, weight, port, host))
        }).collect()
    } else {
        resolver.query(name, 33).await?
    };
    let mut candidates = Vec::new();
    for record in records {
        if let dns::Record::Srv(priority, weight, port, target) = record {
            let host = target.strip_suffix('.').unwrap_or(&target).to_ascii_lowercase();
            if port != 0 && valid_host(&host) {
                candidates.push(Candidate { priority, weight, host, port });
            }
        }
    }
    candidates.sort_by_key(|c| (c.priority, std::cmp::Reverse(c.weight)));
    let mut ordered = Vec::with_capacity(candidates.len());
    for group in candidates.chunk_by_mut(|a, b| a.priority == b.priority) {
        // RFC 2782: within one priority each remaining server gets a chance proportional
        // to its weight. Start from the same canonical order for DNS and recorded answers.
        for at in 0..group.len() {
            let rest = &mut group[at..];
            let idx = if rest.len() == 1 { 0 } else {
                weighted_index(rest, uuid::Uuid::new_v4().as_u128() as u64)
            };
            rest.swap(0, idx);
            let selected = &mut rest[0];
            ordered.push(ServerSetting { host: std::mem::take(&mut selected.host), port: selected.port, security, username: UsernameForm::Address });
        }
    }
    Ok(ordered)
}
struct Candidate {
    priority: u16,
    weight: u16,
    host: String,
    port: u16,
}

fn weighted_index(group: &[Candidate], random: u64) -> usize {
    let total: u64 = group.iter().map(|c| u64::from(c.weight)).sum();
    if total == 0 {
        return (random % group.len() as u64) as usize;
    }
    // Zero-weight records go first for the inclusive draw of zero (RFC 2782).
    let draw = random % (total + 1);
    if draw == 0 && let Some(i) = group.iter().position(|c| c.weight == 0) {
        return i;
    }
    let mut sum = 0;
    group.iter().position(|c| { sum += u64::from(c.weight); sum >= draw }).unwrap_or(0)
}

async fn fetch(rec: &Option<Recorded>, url: &str, public: bool) -> Result<String, Fail> {
    if let Some(r) = rec {
        tokio::time::sleep(Duration::from_millis(r.http_delay_ms.unwrap_or(r.delay_ms))).await;
        if r.offline {
            return Err(Fail::Network);
        }
        return r.http.get(url).cloned().ok_or(Fail::Missing);
    }
    if public && !inbox_domain::public_target(url) {
        return Err(Fail::Missing);
    }
    use rustls_platform_verifier::BuilderVerifierExt;
    let tls = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| Fail::Network)?
        .with_platform_verifier()
        .map_err(|_| Fail::Network)?
        .with_no_client_auth();
    let mut builder = reqwest::Client::builder();
    if public {
        builder = builder.dns_resolver(std::sync::Arc::new(crate::http::PublicOnly)).no_proxy();
    }
    let client = builder
        .use_preconfigured_tls(tls)
        // https only, a few redirects, all https.
        .redirect(reqwest::redirect::Policy::custom(move |a| if a.previous().len() >= 3 || a.url().scheme() != "https" || public && !inbox_domain::public_target(a.url().as_str()) { a.stop() } else { a.follow() }))
        .connect_timeout(Duration::from_millis(1500))
        .timeout(Duration::from_millis(1800))
        .build()
        .map_err(|_| Fail::Network)?;
    let r = client.get(url).send().await.map_err(|e| if e.is_connect() || e.is_timeout() { Fail::Network } else { Fail::Missing })?;
    if !r.status().is_success() {
        return Err(Fail::Missing);
    }
    let b = crate::http::bytes(r, 256 * 1024).await.map_err(|_| Fail::Missing)?;
    String::from_utf8(b).map_err(|_| Fail::Missing)
}

/// Thunderbird's autoconfig (config-v1.1.xml): the provider's name, IMAP and SMTP servers.
fn parse_autoconfig(xml: &str) -> Option<(Option<String>, Vec<ServerSetting>, Vec<ServerSetting>)> {
    fn tag<'a>(s: &'a str, name: &str) -> Option<&'a str> {
        let open = s.find(&format!("<{name}"))?;
        let start = open + s[open..].find('>')? + 1;
        let end = start + s[start..].find(&format!("</{name}>"))?;
        Some(s[start..end].trim())
    }
    fn blocks<'a>(s: &'a str, name: &str, kind: &str) -> Vec<&'a str> {
        let mut out = vec![];
        let mut rest = s;
        while let Some(i) = rest.find(&format!("<{name}")) {
            let head_end = match rest[i..].find('>') { Some(e) => i + e, None => break };
            let head = &rest[i..head_end];
            let close = format!("</{name}>");
            let Some(end) = rest[head_end..].find(&close) else { break };
            if head.contains(&format!("type=\"{kind}\"")) {
                out.push(&rest[head_end + 1..head_end + end]);
            }
            rest = &rest[head_end + end + close.len()..];
        }
        out
    }
    fn setting(b: &str) -> Option<ServerSetting> {
        let host = tag(b, "hostname")?.to_ascii_lowercase();
        if host.is_empty() || host.contains(['/', ' ', '%']) {
            return None;
        }
        let port: u16 = tag(b, "port")?.parse().ok()?;
        let security = match tag(b, "socketType")?.to_ascii_uppercase().as_str() {
            "SSL" | "TLS" => Security::Implicit,
            "STARTTLS" => Security::Starttls,
            _ => return None, // never plain
        };
        let username = match tag(b, "username").unwrap_or("%EMAILADDRESS%") {
            "%EMAILADDRESS%" => UsernameForm::Address,
            "%EMAILLOCALPART%" => UsernameForm::LocalPart,
            v => UsernameForm::Literal(v.to_owned()),
        };
        Some(ServerSetting { host, port, security, username })
    }
    if !xml.contains("<clientConfig") {
        return None;
    }
    let name = tag(xml, "displayName").map(|v| v.chars().filter(|c| !c.is_control()).take(80).collect());
    let imap: Vec<_> = blocks(xml, "incomingServer", "imap").into_iter().filter_map(setting).collect();
    let smtp: Vec<_> = blocks(xml, "outgoingServer", "smtp").into_iter().filter_map(setting).collect();
    (!imap.is_empty()).then_some((name, imap, smtp))
}

/// What can be said with no network: the provider table's answer by domain, else Unknown.
pub fn offline(address: &str) -> Discovery {
    let address = address.trim().to_owned();
    let domain = address.rsplit_once('@').map(|(_, d)| d.trim_end_matches('.').to_ascii_lowercase()).unwrap_or_default();
    match providers::by_domain(&domain) {
        Some(p) => answer(&address, &domain, p, if needs_lookup(p) { DiscoverySource::Autoconfig } else { DiscoverySource::KnownProvider }, true),
        None => Discovery { address, provider: ProviderKind::Unknown, provider_name: None, provider_id: None, sign_in: SignIn::Password { app_password: None }, imap: vec![], smtp: vec![], source: DiscoverySource::Guess, smtp_source: None, complete: false, reason: Some("offline") },
    }
}
/// Discover an address's provider and settings within two seconds. `public`: another device asks, and only public addresses
/// are asked for its autoconfig.
pub async fn discover(address: &str, public: bool) -> Discovery {
    discover_with(address, public, recorded()).await
}
/// discover, with the answers its lookups get: `rec` (the tests'), or None for live lookups.
async fn discover_with(address: &str, public: bool, rec: Option<Recorded>) -> Discovery {
    let address = address.trim().to_owned();
    let domain = match address.rsplit_once('@') {
        Some((l, d)) if !l.is_empty() && !l.contains('@') && d.contains('.') && d.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-')) => d.trim_end_matches('.').to_ascii_lowercase(),
        _ => {
            return Discovery { address, provider: ProviderKind::Unknown, provider_name: None, provider_id: None, sign_in: SignIn::Password { app_password: None }, imap: vec![], smtp: vec![], source: DiscoverySource::Guess, smtp_source: None, complete: true, reason: Some("invalidAddress") };
        }
    };
    let named = providers::by_domain(&domain);
    // Its servers need no lookup (the table trusts them, or there are none): answer at once.
    if let Some(p) = named
        && !needs_lookup(p)
    {
        return answer(&address, &domain, p, DiscoverySource::KnownProvider, true);
    }
    let budget = Duration::from_millis(1900);
    let began = tokio::time::Instant::now();
    let enc = url::form_urlencoded::byte_serialize(domain.as_bytes()).collect::<String>();
    let urls = [
        format!("https://autoconfig.{domain}/mail/config-v1.1.xml?emailaddress={}", url::form_urlencoded::byte_serialize(address.as_bytes()).collect::<String>()),
        format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
        format!("https://autoconfig.thunderbird.net/v1.1/{enc}"),
    ];
    let names = [format!("_imaps._tcp.{domain}"), format!("_imap._tcp.{domain}"), format!("_submissions._tcp.{domain}"), format!("_submission._tcp.{domain}")];
    let resolver = dns::Resolver::default();
    let lookup = |i: usize, security| tokio::time::timeout(budget, lookup_srv(&resolver, &rec, &names[i], security));
    let srv = async {
        tokio::join!(lookup(0, Security::Implicit), lookup(1, Security::Starttls), lookup(2, Security::Implicit), lookup(3, Security::Starttls))
    };
    let fallback = async {
        tokio::join!(
            tokio::time::timeout(budget, fetch(&rec, &urls[0], public)),
            tokio::time::timeout(budget, fetch(&rec, &urls[1], public)),
            tokio::time::timeout(budget, fetch(&rec, &urls[2], public)),
            tokio::time::timeout(budget, lookup_mx(&resolver, &rec, &domain)),
        )
    };
    tokio::pin!(srv, fallback);
    // Poll both immediately, but a complete SRV pair doesn't wait for HTTPS or MX.
    let (srv, fallback_done) = tokio::select! {
        srv = &mut srv => (srv, None),
        result = &mut fallback => (srv.await, Some(result)),
    };
    fn ended<T>(r: &Result<Result<T, Fail>, tokio::time::error::Elapsed>) -> u8 {
        match r {
            Err(_) => 2,
            Ok(Err(Fail::Network)) => 1,
            _ => 0,
        }
    }
    let (imaps, imap, subs, sub) = srv;
    let srv_states = [ended(&imaps), ended(&imap), ended(&subs), ended(&sub)];
    let settings = |a: Result<Result<Vec<ServerSetting>, Fail>, _>| a.ok().and_then(Result::ok).unwrap_or_default();
    let mut incoming = settings(imaps);
    incoming.extend(settings(imap));
    let mut outgoing = settings(subs);
    outgoing.extend(settings(sub));
    let mut d = match named {
        Some(p) => answer(&address, &domain, p, DiscoverySource::Autoconfig, true),
        None => Discovery { address: address.clone(), provider: ProviderKind::Imap, provider_name: None, provider_id: None, sign_in: SignIn::Password { app_password: None }, imap: vec![], smtp: vec![], source: DiscoverySource::Guess, smtp_source: None, complete: true, reason: None },
    };
    if !incoming.is_empty() && !outgoing.is_empty() {
        d.imap = incoming;
        d.smtp = outgoing;
        d.source = DiscoverySource::Srv;
        d.complete = true;
        d.reason = None;
        return d;
    }
    let (own, wellknown, ispdb, mx) = match fallback_done {
        Some(done) => done,
        None => fallback.await,
    };
    let states = [ended(&own), ended(&wellknown), ended(&ispdb), ended(&mx)];
    let offline = states.iter().chain(&srv_states).all(|s| *s == 1);
    let timed_out = states.contains(&2) || srv_states.contains(&2);
    let mx_provider = mx.ok().and_then(Result::ok).and_then(|hosts| hosts.iter().find_map(|h| providers::by_mx(h)));
    let mx_provider = mx_provider.map(|pick| match pick {
        MxPick::Provider(p) => (p, true),
        MxPick::Servers(p) => (p, false),
    });
    // An MX describes delivery, not the service the user signs in to. In particular, don't
    // select a Google/Microsoft OAuth flow for a custom domain that publishes its own IMAP.
    let provider = named.map(|p| (p, true)).or(mx_provider);
    if named.is_none() && incoming.is_empty() && let Some((p, named)) = mx_provider {
        d = answer(&address, &domain, p, DiscoverySource::Mx, named);
    }
    let xml = [own, wellknown, ispdb].into_iter().filter_map(|r| r.ok()?.ok()).find_map(|xml| parse_autoconfig(&xml));
    if let Some((name, imap, smtp)) = xml
        && (provider.is_none_or(|(p, _)| needs_lookup(p)) || !incoming.is_empty())
    {
        if d.provider_id.is_none() {
            d.provider_name = name;
        }
        d.imap = imap;
        d.smtp = smtp;
        d.source = DiscoverySource::Autoconfig;
        d.reason = None;
        d.complete = true;
    }
    if !incoming.is_empty() {
        if d.smtp.is_empty() && let Some((p, named)) = mx_provider {
            d.smtp = answer(&address, &domain, p, DiscoverySource::Mx, named).smtp;
            d.smtp_source = Some(DiscoverySource::Mx);
        } else if !d.smtp.is_empty() {
            d.smtp_source = Some(d.source);
        }
        d.imap = incoming;
        d.source = DiscoverySource::Srv;
        d.reason = None;
        d.complete = true;
    }
    if !outgoing.is_empty() {
        d.smtp = outgoing;
        d.smtp_source = (d.source != DiscoverySource::Srv).then_some(DiscoverySource::Srv);
    }
    if d.source != DiscoverySource::Guess {
        return d;
    }
    d.complete = !offline && !timed_out;
    d.reason = if offline { Some("offline") } else if timed_out { Some("timeout") } else { None };
    if offline {
        d.provider = ProviderKind::Unknown;
        return d;
    }
    // Guesses (marked so), the usual names at the address's own domain: those that take a
    // connection come first. The app tests them before using them.
    let guess = |host: String, port, security| ServerSetting { host, port, security, username: UsernameForm::Address };
    let incoming = vec![
        guess(format!("imap.{domain}"), 993, Security::Implicit),
        guess(format!("mail.{domain}"), 993, Security::Implicit),
        guess(domain.clone(), 993, Security::Implicit),
        guess(format!("mail.{domain}"), 143, Security::Starttls),
    ];
    let outgoing = vec![
        guess(format!("smtp.{domain}"), 465, Security::Implicit),
        guess(format!("mail.{domain}"), 465, Security::Implicit),
        guess(format!("smtp.{domain}"), 587, Security::Starttls),
        guess(format!("mail.{domain}"), 587, Security::Starttls),
        guess(domain.clone(), 465, Security::Implicit),
    ];
    let left = budget.saturating_sub(began.elapsed()).max(Duration::from_millis(600));
    let ((incoming, found), (outgoing, sends)) = tokio::join!(answering_first(&rec, incoming, public, left), answering_first(&rec, outgoing, public, left));
    d.imap = incoming;
    if d.smtp.is_empty() {
        d.smtp = outgoing;
    }
    // Both are there (or the domain names its outgoing one): filled in, for the person to look at. That
    // something takes connections there doesn't say that their mail is there.
    if found && (sends || d.smtp_source == Some(DiscoverySource::Srv)) {
        d.complete = true;
        d.reason = None;
    } else if d.reason.is_none() {
        d.reason = Some("notFound");
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::providers::{Kind, Mx, Password, Trust, MX, PROVIDERS};

    fn runtime() -> tokio::runtime::Runtime {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { panic!("no runtime") };
        rt
    }
    /// Recorded answers: one MX host for this domain, and nothing else.
    fn mx_recorded(domain: &str, host: &str) -> Option<Recorded> {
        Some(Recorded { dns: BTreeMap::from([(format!("MX {domain}"), vec![serde_json::Value::String(host.to_owned())])]), ..Default::default() })
    }
    /// What the table says an MX suffix names.
    fn mx_pick(suffix: &str) -> Option<Mx> {
        MX.binary_search_by(|(s, _)| (*s).cmp(suffix)).ok().and_then(|at| MX.get(at)).map(|(_, pick)| *pick)
    }

    fn srv_fixture(rows: &[(&str, serde_json::Value)]) -> Recorded {
        Recorded {
            dns: rows.iter().map(|(service, records)| (format!("SRV _{service}._tcp.custom.example"), records.as_array().cloned().unwrap_or_default())).collect(),
            ..Default::default()
        }
    }

    /// A domain that publishes nothing: of the usual names, the ones that answer are used, and
    /// the person is asked for servers only when none do.
    #[tokio::test]
    async fn the_guesses_that_answer_come_first() {
        let asks = |open: &[&str]| Some(Recorded { open: open.iter().map(|s| (*s).to_owned()).collect(), ..Default::default() });
        let found = discover_with("bea@custom.example", false, asks(&["mail.custom.example:993", "mail.custom.example:587"])).await;
        assert_eq!((found.imap[0].host.as_str(), found.imap[0].port), ("mail.custom.example", 993));
        assert_eq!((found.smtp[0].host.as_str(), found.smtp[0].port, found.smtp[0].security), ("mail.custom.example", 587, Security::Starttls));
        assert_eq!((found.source, found.complete, found.reason), (DiscoverySource::Guess, true, None));

        let none = discover_with("bea@custom.example", false, asks(&[])).await;
        assert_eq!(none.imap[0].host, "imap.custom.example");
        assert_eq!(none.reason, Some("notFound"));
    }

    #[tokio::test]
    async fn srv_beats_mx_and_slow_autoconfig_and_keeps_alternatives() {
        use serde_json::json;
        let mut rec = srv_fixture(&[
            ("imaps", json!([[20, 15, 993, "backup.example"], [5, 0, 9993, "IN.EXAMPLE."], [0,0,993,"bad_host.example"]])),
            ("imap", json!([[0, 0, 143, "upgrade.example"]])),
            ("submissions", json!([[10, 0, 2465, "submit.example"]])),
            ("submission", json!([[0, 1, 587, "submit-upgrade.example"]])),
        ]);
        rec.http_delay_ms = Some(5000);
        rec.dns.insert("MX custom.example".into(), vec![json!("aspmx.l.google.com")]);
        let d = tokio::time::timeout(Duration::from_secs(1), discover_with("me@custom.example", false, Some(rec))).await;
        let Ok(d) = d else { panic!("usable SRV pair waited for HTTP") };
        assert_eq!((d.provider, d.source, d.complete, d.reason), (ProviderKind::Imap, DiscoverySource::Srv, true, None));
        let endpoints = |s: Vec<ServerSetting>| s.into_iter().map(|s| (s.host, s.port, s.security)).collect::<Vec<_>>();
        assert_eq!(endpoints(d.imap), [("in.example".into(), 9993, Security::Implicit), ("backup.example".into(), 993, Security::Implicit), ("upgrade.example".into(), 143, Security::Starttls)]);
        assert_eq!(endpoints(d.smtp), [("submit.example".into(), 2465, Security::Implicit), ("submit-upgrade.example".into(), 587, Security::Starttls)]);
    }

    #[test]
    fn weights_select_proportionally_within_one_priority() {
        let group = [8, 2, 0].map(|weight| Candidate { priority: 10, weight, host: String::new(), port: 993 });
        let mut picked = [0; 3];
        for draw in 0..11 { picked[weighted_index(&group, draw)] += 1; }
        assert_eq!(picked, [8, 2, 1]);
    }

    #[tokio::test]
    async fn unavailable_or_invalid_targets_fall_through() {
        use serde_json::json;
        let rec = srv_fixture(&[
            ("imaps", json!([[0,1,993,"."], [0,1,0,"imap.example"], [0,1,993,""], [0,1,993,"bad..example"], [0,1,993,"bad.example.."]])),
            ("imap", json!([[5,1,1143,"alt.example."]])),
            ("submissions", json!([[0,1,465,"."], [1,1,0,"bad.example"]])),
            ("submission", json!([[0,1,1587,"out.example."]])),
        ]);
        let d = discover_with("me@custom.example", false, Some(rec)).await;
        assert_eq!((d.imap.len(), d.smtp.len()), (1,1));
        assert_eq!((&*d.imap[0].host, d.imap[0].port, d.imap[0].security), ("alt.example", 1143, Security::Starttls));
        assert_eq!((&*d.smtp[0].host, d.smtp[0].port, d.smtp[0].security), ("out.example", 1587, Security::Starttls));
    }

    #[tokio::test]
    async fn imap_survives_actual_http_timeout_without_an_outgoing_server() {
        let mut rec = srv_fixture(&[("imaps", serde_json::json!([[0,0,993,"imap.example"]]))]);
        rec.http_delay_ms = Some(5000);
        let d = discover_with("me@custom.example", false, Some(rec)).await;
        assert_eq!((d.source, d.complete, d.reason), (DiscoverySource::Srv, true, None));
        assert!(d.smtp.is_empty());
    }

    #[tokio::test]
    async fn smtp_srv_completes_autoconfig_when_it_only_names_imap() {
        let mut rec = srv_fixture(&[("submissions", serde_json::json!([[0,0,8465,"send.example."]]))]);
        rec.http.insert("https://custom.example/.well-known/autoconfig/mail/config-v1.1.xml".into(),
            r#"<clientConfig><incomingServer type="imap"><hostname>read.example</hostname><port>993</port><socketType>SSL</socketType></incomingServer></clientConfig>"#.into());
        let d = discover_with("me@custom.example", false, Some(rec)).await;
        assert_eq!((d.source, d.smtp_source), (DiscoverySource::Autoconfig, Some(DiscoverySource::Srv)));
        assert_eq!((&*d.imap[0].host, &*d.smtp[0].host, d.smtp[0].port), ("read.example", "send.example", 8465));
    }

    /// Every address domain the table gives out answers with that record: its id, kind, sign-in,
    /// servers and reason, by the table's trust.
    #[test]
    fn every_domain_names_its_provider() {
        let rt = runtime();
        let mut domains = 0;
        let mut kinds = [0usize; 5];
        for p in PROVIDERS {
            match p.kind {
                Kind::Imap => kinds[0] += 1,
                Kind::Google => kinds[1] += 1,
                Kind::Microsoft => kinds[2] += 1,
                Kind::Bridge => kinds[3] += 1,
                Kind::Unsupported => kinds[4] += 1,
            }
            for d in p.domains {
                domains += 1;
                let found = rt.block_on(discover_with(&format!("someone@{d}"), false, Some(Recorded::default())));
                assert_eq!(found.provider_id.as_deref(), Some(p.id), "{d}");
                let kind = match p.kind {
                    Kind::Google => ProviderKind::Google,
                    Kind::Microsoft => ProviderKind::Microsoft,
                    Kind::Imap => ProviderKind::Imap,
                    Kind::Bridge if p.imap.is_some() => ProviderKind::Imap,
                    Kind::Bridge | Kind::Unsupported => ProviderKind::Unknown,
                };
                assert_eq!(found.provider, kind, "{d}");
                match p.kind {
                    Kind::Google => assert!(matches!(&found.sign_in, SignIn::Google), "{d}"),
                    Kind::Microsoft => assert!(matches!(&found.sign_in, SignIn::Microsoft), "{d}"),
                    Kind::Imap if matches!(p.password, Password::AppPassword | Password::AppPasswordIf2fa) => {
                        let SignIn::Password { app_password: Some(app) } = &found.sign_in else { panic!("{d}: no app password") };
                        assert_eq!(app.provider, p.name, "{d}");
                        assert_eq!(app.page, p.app_password_url.unwrap_or_default(), "{d}");
                        assert_eq!(app.needs_two_factor, p.password == Password::AppPasswordIf2fa, "{d}");
                    }
                    Kind::Imap | Kind::Bridge | Kind::Unsupported => assert!(matches!(&found.sign_in, SignIn::Password { app_password: None }), "{d}"),
                }
                let reason = match p.kind {
                    Kind::Bridge => Some("bridgeRequired"),
                    Kind::Unsupported => Some("noImap"),
                    Kind::Imap => match p.imap.map(|s| s.host) {
                        Some(Host::PerAccount) => Some("accountServer"),
                        Some(h @ Host::OnDomain { .. }) if host_for(h, d).is_none() => Some("notFound"),
                        _ => None,
                    },
                    Kind::Google | Kind::Microsoft => None,
                };
                assert_eq!(found.reason, reason, "{d}");
                if p.kind == Kind::Imap && matches!(p.imap.map(|s| s.host), Some(Host::Fixed(_))) {
                    assert_eq!(found.imap.len(), 1, "{d}");
                    assert_eq!(found.smtp.len(), 1, "{d}");
                    for s in found.imap.iter().chain(&found.smtp) {
                        assert!(valid_host(&s.host), "{d}: {}", s.host);
                        assert!(!s.host.contains(['<', '>', '*', '%']), "{d}: {}", s.host);
                    }
                }
                if matches!(p.kind, Kind::Unsupported | Kind::Microsoft) {
                    assert!(found.imap.is_empty() && found.smtp.is_empty(), "{d}: a server guess");
                }
                if p.kind == Kind::Bridge && p.imap.is_some() {
                    assert_eq!(found.imap.len(), 1, "{d}");
                    assert_eq!(found.smtp.len(), 1, "{d}");
                    assert_eq!(found.imap[0].host, "127.0.0.1", "{d}");
                    assert_eq!(found.smtp[0].host, "127.0.0.1", "{d}");
                }
                // Nothing is recorded here: a record whose servers are looked up first answers
                // with its own (as Autoconfig), every other at once.
                let source = if needs_lookup(p) { DiscoverySource::Autoconfig } else { DiscoverySource::KnownProvider };
                assert_eq!(found.source, source, "{d}");
            }
        }
        let unchecked = PROVIDERS.iter().filter(|p| p.trust == Trust::Unchecked).count();
        println!("records: {}, domains: {domains}; imap {}, google {}, microsoft {}, bridge {}, unsupported {}; unchecked {unchecked}", PROVIDERS.len(), kinds[0], kinds[1], kinds[2], kinds[3], kinds[4]);
        assert!(domains > 0 && unchecked > 0);
    }

    /// Every MX suffix answers with the record (or servers, or nothing) the table's rule picked
    /// for it; every suffix a loaded record claims is in the table.
    #[test]
    fn every_mx_suffix_names_the_rule_s_record() {
        let rt = runtime();
        let domain = "mx-check.example";
        let (mut claimed, mut business, mut servers, mut unclear) = (0usize, 0usize, 0usize, 0usize);
        for (suffix, pick) in MX {
            let found = rt.block_on(discover_with(&format!("someone@{domain}"), false, mx_recorded(domain, &format!("mx1.{suffix}"))));
            match pick {
                Mx::Provider(i) => {
                    let p = &PROVIDERS[usize::from(*i)];
                    assert_eq!(found.provider_id.as_deref(), Some(p.id), "{suffix}");
                    assert_eq!(found.source, DiscoverySource::Mx, "{suffix}");
                    assert!(p.mx_suffixes.contains(suffix), "{suffix}: {}", p.id);
                    if PROVIDERS.iter().filter(|q| q.mx_suffixes.contains(suffix)).count() == 1 {
                        claimed += 1;
                    } else {
                        business += 1;
                    }
                    if let Some(s) = p.imap
                        && let Host::OnDomain { before, after } = s.host
                    {
                        let want = format!("{before}{domain}{after}");
                        assert_eq!(found.imap.first().map(|s| s.host.as_str()), Some(want.as_str()), "{suffix}: imap");
                    }
                    if let Some(s) = p.smtp
                        && let Host::OnDomain { before, after } = s.host
                    {
                        let want = format!("{before}{domain}{after}");
                        assert_eq!(found.smtp.first().map(|s| s.host.as_str()), Some(want.as_str()), "{suffix}: smtp");
                    }
                    if matches!(p.imap.map(|s| s.host), Some(Host::PerAccount)) {
                        assert!(found.imap.is_empty() && found.smtp.is_empty(), "{suffix}");
                        assert_eq!(found.reason, Some("accountServer"), "{suffix}");
                    }
                }
                Mx::Servers(i) => {
                    servers += 1;
                    let p = &PROVIDERS[usize::from(*i)];
                    assert!(found.provider_id.is_none() && found.provider_name.is_none(), "{suffix}");
                    assert_eq!(found.source, DiscoverySource::Mx, "{suffix}");
                    let host = p.imap.and_then(|s| host_for(s.host, domain));
                    assert_eq!(found.imap.first().map(|s| s.host.clone()), host, "{suffix}");
                }
                Mx::Unclear => {
                    unclear += 1;
                    assert!(found.provider_id.is_none(), "{suffix}");
                    assert_eq!(found.source, DiscoverySource::Guess, "{suffix}");
                }
            }
        }
        // Every claimed suffix is in the table, unless the record is a no-IMAP gateway with no
        // domains of its own (it claims nothing).
        for p in PROVIDERS {
            for suffix in p.mx_suffixes {
                if p.kind == Kind::Unsupported && p.domains.is_empty() {
                    continue;
                }
                assert!(mx_pick(suffix).is_some(), "{}: {suffix}", p.id);
            }
        }
        println!("MX: Provider naming the claimant {claimed}, naming another record {business}; Servers {servers}; Unclear {unclear}");
        assert!(claimed > 0 && business > 0 && servers > 0 && unclear > 0);
    }

    /// A server name on the address's own domain takes that domain, in ASCII; a domain that can't
    /// be a host name gives no server rather than a bad one.
    #[test]
    fn pattern_hosts_take_the_address_domain() {
        let rt = runtime();
        let domain = "bücher.example";
        let ascii = "xn--bcher-kva.example";
        let (mut records, mut checked) = (0usize, 0usize);
        let mut pattern = None;
        for (i, p) in PROVIDERS.iter().enumerate() {
            let Some(server) = p.imap else { continue };
            let Host::OnDomain { before, after } = server.host else { continue };
            records += 1;
            for suffix in p.mx_suffixes {
                if !matches!(mx_pick(suffix), Some(Mx::Provider(n)) if usize::from(n) == i) {
                    continue;
                }
                pattern.get_or_insert(*suffix);
                checked += 1;
                let found = rt.block_on(discover_with(&format!("someone@{domain}"), false, mx_recorded(domain, &format!("mx1.{suffix}"))));
                let want = format!("{before}{ascii}{after}");
                assert_eq!(found.imap.first().map(|s| s.host.as_str()), Some(want.as_str()), "{suffix}");
                assert_eq!(found.reason, None, "{suffix}");
            }
        }
        // A label of 64 characters is no host name.
        let Some(suffix) = pattern else { panic!("no host on the address's domain") };
        let bad = format!("{}.example", "a".repeat(64));
        let found = rt.block_on(discover_with(&format!("someone@{bad}"), false, mx_recorded(&bad, &format!("mx1.{suffix}"))));
        assert!(found.imap.is_empty(), "imap");
        assert_eq!(found.reason, Some("notFound"));
        assert!(!found.complete, "complete");
        println!("records with a host on the domain: {records}, MX suffixes checked: {checked}");
        assert!(records > 0 && checked > 0);
    }

    /// A checked record answers with no lookup at all; a domain the table doesn't know is a guess.
    #[test]
    fn known_domains_answer_at_once() {
        let rt = runtime();
        let mut checked = 0;
        for p in PROVIDERS.iter().filter(|p| p.trust == Trust::Checked) {
            let Some(d) = p.domains.first() else { continue };
            checked += 1;
            let start = std::time::Instant::now();
            let found = rt.block_on(discover_with(&format!("someone@{d}"), false, Some(Recorded { delay_ms: 5000, ..Default::default() })));
            assert_eq!(found.source, DiscoverySource::KnownProvider, "{d}");
            assert!(start.elapsed() < std::time::Duration::from_millis(50), "{d}: {:?}", start.elapsed());
        }
        let found = rt.block_on(discover_with("someone@nobody-knows.example", false, Some(Recorded::default())));
        assert!(found.provider_id.is_none());
        assert_eq!(found.source, DiscoverySource::Guess);
        println!("checked records that answered at once: {checked}");
        assert!(checked > 0);
    }

    /// The answers today's providers gave before the table, field by field: Gmail, Outlook, iCloud,
    /// Yahoo, AOL, Fastmail, Zoho, GMX (both), Yandex, Mail.ru and Proton by domain, and what their
    /// MX hosts named. Two deliberate changes among them: mail.protonmail.ch is Proton Mail for
    /// Business, and mx.zoho.eu answers the European record.
    #[test]
    fn today_s_providers_answer_as_before() {
        struct Want {
            id: &'static str,
            name: &'static str,
            kind: ProviderKind,
            imap: Option<(&'static str, u16, Security)>,
            smtp: Option<(&'static str, u16, Security)>,
            app: Option<(&'static str, bool)>,
            reason: Option<&'static str>,
        }
        let rt = runtime();
        let cases: [(&str, Option<&str>, Want); 20] = [
            ("someone@gmail.com", None, Want { id: "gmail", name: "Gmail", kind: ProviderKind::Google, imap: Some(("imap.gmail.com", 993, Security::Implicit)), smtp: Some(("smtp.gmail.com", 465, Security::Implicit)), app: None, reason: None }),
            ("someone@outlook.com", None, Want { id: "microsoft-outlook", name: "Outlook.com", kind: ProviderKind::Microsoft, imap: None, smtp: None, app: None, reason: None }),
            ("someone@icloud.com", None, Want { id: "icloud", name: "iCloud Mail", kind: ProviderKind::Imap, imap: Some(("imap.mail.me.com", 993, Security::Implicit)), smtp: Some(("smtp.mail.me.com", 587, Security::Starttls)), app: Some(("https://account.apple.com/account/manage/section/security", false)), reason: None }),
            ("someone@yahoo.com", None, Want { id: "yahoo", name: "Yahoo Mail", kind: ProviderKind::Imap, imap: Some(("imap.mail.yahoo.com", 993, Security::Implicit)), smtp: Some(("smtp.mail.yahoo.com", 465, Security::Implicit)), app: Some(("https://login.yahoo.com/account/security", false)), reason: None }),
            ("someone@aol.com", None, Want { id: "aol", name: "AOL Mail", kind: ProviderKind::Imap, imap: Some(("imap.aol.com", 993, Security::Implicit)), smtp: Some(("smtp.aol.com", 465, Security::Implicit)), app: Some(("https://login.aol.com/account/security", false)), reason: None }),
            ("someone@fastmail.com", None, Want { id: "fastmail", name: "Fastmail", kind: ProviderKind::Imap, imap: Some(("imap.fastmail.com", 993, Security::Implicit)), smtp: Some(("smtp.fastmail.com", 465, Security::Implicit)), app: Some(("https://app.fastmail.com/settings/security/apps", false)), reason: None }),
            ("someone@zoho.com", None, Want { id: "zoho-com", name: "Zoho Mail", kind: ProviderKind::Imap, imap: Some(("imap.zoho.com", 993, Security::Implicit)), smtp: Some(("smtp.zoho.com", 465, Security::Implicit)), app: Some(("https://accounts.zoho.com/home#security/app_password", true)), reason: None }),
            ("someone@gmx.com", None, Want { id: "gmx-com", name: "GMX", kind: ProviderKind::Imap, imap: Some(("imap.gmx.com", 993, Security::Implicit)), smtp: Some(("mail.gmx.com", 587, Security::Starttls)), app: Some(("https://www.gmx.com/mail/settings/", true)), reason: None }),
            ("someone@gmx.net", None, Want { id: "gmx-net", name: "GMX", kind: ProviderKind::Imap, imap: Some(("imap.gmx.net", 993, Security::Implicit)), smtp: Some(("mail.gmx.net", 587, Security::Starttls)), app: Some(("https://www.gmx.net/mail/settings/", true)), reason: None }),
            ("someone@yandex.com", None, Want { id: "yandex", name: "Yandex Mail", kind: ProviderKind::Imap, imap: Some(("imap.yandex.com", 993, Security::Implicit)), smtp: Some(("smtp.yandex.com", 465, Security::Implicit)), app: Some(("https://id.yandex.com/security/app-passwords", false)), reason: None }),
            ("someone@mail.ru", None, Want { id: "mail-ru", name: "Mail.ru", kind: ProviderKind::Imap, imap: Some(("imap.mail.ru", 993, Security::Implicit)), smtp: Some(("smtp.mail.ru", 465, Security::Implicit)), app: Some(("https://id.mail.ru/security", false)), reason: None }),
            ("someone@proton.me", None, Want { id: "proton", name: "Proton Mail", kind: ProviderKind::Imap, imap: Some(("127.0.0.1", 1143, Security::Starttls)), smtp: Some(("127.0.0.1", 1025, Security::Starttls)), app: None, reason: Some("bridgeRequired") }),
            ("someone@mx-check.example", Some("aspmx.l.google.com"), Want { id: "google-workspace", name: "Google Workspace", kind: ProviderKind::Google, imap: Some(("imap.gmail.com", 993, Security::Implicit)), smtp: Some(("smtp.gmail.com", 465, Security::Implicit)), app: None, reason: None }),
            ("someone@mx-check.example", Some("x.mail.protection.outlook.com"), Want { id: "microsoft-365", name: "Microsoft 365", kind: ProviderKind::Microsoft, imap: None, smtp: None, app: None, reason: None }),
            ("someone@mx-check.example", Some("mx01.mail.icloud.com"), Want { id: "icloud", name: "iCloud Mail", kind: ProviderKind::Imap, imap: Some(("imap.mail.me.com", 993, Security::Implicit)), smtp: Some(("smtp.mail.me.com", 587, Security::Starttls)), app: Some(("https://account.apple.com/account/manage/section/security", false)), reason: None }),
            ("someone@mx-check.example", Some("in1-smtp.messagingengine.com"), Want { id: "fastmail", name: "Fastmail", kind: ProviderKind::Imap, imap: Some(("imap.fastmail.com", 993, Security::Implicit)), smtp: Some(("smtp.fastmail.com", 465, Security::Implicit)), app: Some(("https://app.fastmail.com/settings/security/apps", false)), reason: None }),
            ("someone@mx-check.example", Some("mx.zoho.com"), Want { id: "zoho-com", name: "Zoho Mail", kind: ProviderKind::Imap, imap: Some(("imap.zoho.com", 993, Security::Implicit)), smtp: Some(("smtp.zoho.com", 465, Security::Implicit)), app: Some(("https://accounts.zoho.com/home#security/app_password", true)), reason: None }),
            ("someone@mx-check.example", Some("mta5.am0.yahoodns.net"), Want { id: "yahoo", name: "Yahoo Mail", kind: ProviderKind::Imap, imap: Some(("imap.mail.yahoo.com", 993, Security::Implicit)), smtp: Some(("smtp.mail.yahoo.com", 465, Security::Implicit)), app: Some(("https://login.yahoo.com/account/security", false)), reason: None }),
            ("someone@mx-check.example", Some("mail.protonmail.ch"), Want { id: "proton-business", name: "Proton Mail for Business", kind: ProviderKind::Imap, imap: Some(("127.0.0.1", 1143, Security::Starttls)), smtp: Some(("127.0.0.1", 1025, Security::Starttls)), app: None, reason: Some("bridgeRequired") }),
            ("someone@mx-check.example", Some("mx.zoho.eu"), Want { id: "zoho-eu", name: "Zoho Mail (Europe)", kind: ProviderKind::Imap, imap: Some(("imap.zoho.eu", 993, Security::Implicit)), smtp: Some(("smtp.zoho.eu", 465, Security::Implicit)), app: Some(("", true)), reason: None }),
        ];
        let count = cases.len();
        for (address, mx, want) in cases {
            let rec = match mx {
                Some(host) => Recorded { dns: BTreeMap::from([("MX mx-check.example".to_owned(), vec![serde_json::Value::String(host.to_owned())])]), ..Default::default() },
                None => Recorded::default(),
            };
            let found = rt.block_on(discover_with(address, false, Some(rec)));
            assert_eq!(found.provider_id.as_deref(), Some(want.id), "{address}");
            assert_eq!(found.provider_name.as_deref(), Some(want.name), "{address}");
            assert_eq!(found.provider, want.kind, "{address}");
            assert_eq!(found.imap.len(), usize::from(want.imap.is_some()), "{address}");
            assert_eq!(found.smtp.len(), usize::from(want.smtp.is_some()), "{address}");
            for (got, want) in [(found.imap.first(), want.imap), (found.smtp.first(), want.smtp)] {
                match (got, want) {
                    (Some(s), Some((host, port, security))) => {
                        assert_eq!((s.host.as_str(), s.port, s.security), (host, port, security), "{address}");
                        assert_eq!(s.username, UsernameForm::Address, "{address}");
                    }
                    (None, None) => {}
                    _ => panic!("{address}: a server"),
                }
            }
            match (&found.sign_in, want.app) {
                (SignIn::Google, None) => assert_eq!(want.kind, ProviderKind::Google, "{address}"),
                (SignIn::Microsoft, None) => assert_eq!(want.kind, ProviderKind::Microsoft, "{address}"),
                (SignIn::Password { app_password: Some(app) }, Some((page, two))) => {
                    assert_eq!(app.page, page, "{address}");
                    assert_eq!(app.needs_two_factor, two, "{address}");
                }
                (SignIn::Password { app_password: None }, None) => {}
                _ => panic!("{address}: sign-in"),
            }
            assert_eq!(found.reason, want.reason, "{address}");
        }
        println!("today's providers: {count} answers");
    }
}
