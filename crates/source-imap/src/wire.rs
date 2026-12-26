use crate::{Config, Error, Result};
use imap_codec::{CommandCodec, decode::Decoder};
use imap_next::{
    client::{Client, Event, Options},
    imap_types::{
        IntoStatic,
        command::{Command, CommandBody},
        response::{Code, Data, GreetingKind, Status, StatusKind},
    },
    stream::Stream,
};
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
};

/// Accepts a self-signed certificate presented by a local loopback mail bridge
/// (such as Proton Mail Bridge on 127.0.0.1:1143) while still verifying the TLS
/// handshake signatures. Never installed for non-loopback hosts.
#[derive(Debug)]
struct LoopbackSelfSignedVerifier {
    algs: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl LoopbackSelfSignedVerifier {
    fn new() -> Self {
        Self {
            algs: rustls::crypto::ring::default_provider().signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for LoopbackSelfSignedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if end_entity.as_ref().is_empty() {
            return Err(rustls::Error::NoCertificatesPresented);
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}
use rustls_platform_verifier::BuilderVerifierExt;
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;

#[cfg(test)]
tokio::task_local! {
    pub(crate) static TEST_CMD_TIMEOUT: Duration;
}

fn cmd_timeout() -> Duration {
    #[cfg(test)]
    if let Ok(d) = TEST_CMD_TIMEOUT.try_with(|d| *d) {
        return d;
    }
    Duration::from_secs(30)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EsearchAll {
    /// Read cleanly to tagged OK; coalesced live UID ranges.
    Ranges(Vec<(u32, u32)>),
    /// Read cleanly to tagged OK (wire in sync), but unsolicited EXISTS/EXPUNGE/VANISHED
    /// arrived mid-command: caller may re-EXAMINE once.
    Moved,
    /// Reached tagged end cleanly (wire in sync), but refused (any NO/BAD) or answer
    /// wasn't usable: caller may fall back on the same connection.
    Unusable,
    /// Did not reach tagged end cleanly (BYE, closed connection, timeout/silence, or
    /// unframed/excessive stream): caller must reconnect before falling back.
    Reconnect,
}

pub(crate) struct Reply {
    pub data: Vec<Data<'static>>,
    pub gmail: Vec<GmailMessage>,
    pub esearch_ranges: Vec<(u32, u32)>,
    pub esearch_moved: bool,
    pub esearch_unusable: bool,
    pub codes: Vec<Code<'static>>,
    /// Untagged responses no parser could read, even after repair; skipped, not fatal.
    pub skipped: usize,
    pub first_issue: Option<&'static str>,
}
impl Reply {
    pub fn uids(self) -> Result<Vec<u32>> {
        self.data.into_iter().find_map(|d| match d {
            Data::Search(items, _) => Some(items.into_iter().map(|n| n.get()).collect()),
            _ => None,
        }).ok_or(Error::Protocol)
    }
}
// RFC 4731 / RFC 9051 servers can return ESEARCH for an ordinary UID SEARCH,
// including empty forms without UID or return data (`* ESEARCH`, `* ESEARCH (TAG "G")`).
// Translate only bounded UID results for our one outstanding tag `"G"`.
fn inventory_esearch(raw: &[u8]) -> Option<Data<'static>> {
    let raw = raw.strip_suffix(b"\r\n")?.trim_ascii_end();
    let mut fields = raw.splitn(3, |b| *b == b' ');
    if fields.next()? != b"*" || !fields.next()?.eq_ignore_ascii_case(b"ESEARCH") { return None }
    let mut rest = match fields.next() {
        Some(rest) => rest.trim_ascii_start(),
        None => return Some(Data::Search(vec![], None)),
    };
    if rest.get(..5).is_some_and(|tag| tag.eq_ignore_ascii_case(b"(TAG ")) {
        let tag = &rest[5..];
        let (end, matches) = if let Some(end) = string_end(tag, 0) {
            let value = &tag[..end];
            let m = value == b"\"G\"" || value.first() == Some(&b'{')
                && value.iter().position(|b| *b == b'\n').is_some_and(|i| &value[i+1..] == b"G");
            (end, m)
        } else {
            let close = tag.iter().position(|&b| b == b')')?;
            (close, &tag[..close] == b"G")
        };
        if !matches { return None }
        let after = tag[end..].strip_prefix(b")")?;
        if after.is_empty() {
            return Some(Data::Search(vec![], None));
        }
        rest = after.strip_prefix(b" ")?.trim_ascii_start();
    }
    if rest.is_empty() {
        return Some(Data::Search(vec![], None));
    }
    let (marker, mut rest) = rest.split_at(rest.iter().position(|b| *b == b' ').unwrap_or(rest.len()));
    if !marker.eq_ignore_ascii_case(b"UID") { return None }
    let mut ids = Vec::new();
    let mut count = None;
    let mut extrema = false;
    while !rest.is_empty() {
        let fields = rest.strip_prefix(b" ")?.trim_ascii_start();
        let space = fields.iter().position(|b| *b == b' ')?;
        let key = &fields[..space];
        let tail = fields[space+1..].trim_ascii_start();
        let end = value_end(tail)?;
        let value = &tail[..end];
        rest = &tail[end..];
        if key.eq_ignore_ascii_case(b"ALL") {
            for range in std::str::from_utf8(value).ok()?.split(',') {
                let (lo, hi) = range.split_once(':').unwrap_or((range, range));
                let (a, b) = (lo.parse::<u32>().ok()?, hi.parse::<u32>().ok()?);
                if a.min(b) == 0 || u64::from(a.abs_diff(b)) + 1 > (100_000 - ids.len()) as u64 { return None }
                ids.extend((a.min(b)..=a.max(b)).filter_map(std::num::NonZeroU32::new));
            }
        } else if key.eq_ignore_ascii_case(b"COUNT") {
            count = Some(std::str::from_utf8(value).ok()?.parse::<usize>().ok()?);
        } else if key.eq_ignore_ascii_case(b"MIN") || key.eq_ignore_ascii_case(b"MAX") {
            extrema = true;
        }
        // Additional return data can be a tagged extension value, including a list.
    }
    ids.sort_unstable();
    ids.dedup();
    if count.is_some_and(|n| n != ids.len()) || extrema && ids.is_empty() { return None }
    Some(Data::Search(ids, None))
}

/// Recover `* SEARCH` lines rejected by `imap-codec` for harmless spacing quirks
/// (extra ASCII spaces) or CONDSTORE `(MODSEQ 0)` on an empty search result.
/// Rejects any non-numeric or zero UID token so corrupted lines still fail.
fn repaired_search(raw: &[u8]) -> Option<Data<'static>> {
    let line = raw.strip_suffix(b"\r\n")?;
    let text = std::str::from_utf8(line).ok()?;
    let tokens: Vec<&str> = text.split_ascii_whitespace().collect();
    if tokens.len() < 2 || tokens[0] != "*" || !tokens[1].eq_ignore_ascii_case("SEARCH") {
        return None;
    }
    let mut rest = &tokens[2..];
    if rest.len() >= 2
        && rest[rest.len() - 2].eq_ignore_ascii_case("(MODSEQ")
        && let Some(num) = rest[rest.len() - 1].strip_suffix(')')
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit())
        && num.parse::<u64>().is_ok()
    {
        rest = &rest[..rest.len() - 2];
    } else if rest.len() >= 3
        && rest[rest.len() - 3].eq_ignore_ascii_case("(MODSEQ")
        && rest[rest.len() - 1] == ")"
        && rest[rest.len() - 2].parse::<u64>().is_ok()
    {
        rest = &rest[..rest.len() - 3];
    }
    let mut ids = Vec::with_capacity(rest.len());
    for tok in rest {
        ids.push(tok.parse::<std::num::NonZeroU32>().ok()?);
    }
    Some(Data::Search(ids, None))
}

/// Some servers (including iCloud's `iscream`) emit bare status lines without trailing
/// response text (e.g. `* BYE\r\n`, `G OK\r\n`, `G OK \r\n`, `G OK [CODE] \r\n`).
/// `imap-codec` requires at least one TEXT-CHAR after the status keyword (or after `] `).
/// Append placeholder text only for these exact forms and re-parse through `ResponseCodec`.
fn repair_status(raw: &[u8]) -> Option<Status<'static>> {
    let line = raw.strip_suffix(b"\r\n")?;
    if line.is_empty() || line.contains(&b'\r') || line.contains(&b'\n') {
        return None;
    }
    let trimmed = line.strip_suffix(b" ").unwrap_or(line);
    let fixed = if trimmed.eq_ignore_ascii_case(b"* BYE")
        || trimmed.eq_ignore_ascii_case(b"* OK")
        || trimmed.eq_ignore_ascii_case(b"* NO")
        || trimmed.eq_ignore_ascii_case(b"* BAD")
    {
        [trimmed, b" ...\r\n"].concat()
    } else {
        let sp = trimmed.iter().position(|&b| b == b' ')?;
        let rest = &trimmed[sp + 1..];
        let is_bare_state = rest.eq_ignore_ascii_case(b"OK")
            || rest.eq_ignore_ascii_case(b"NO")
            || rest.eq_ignore_ascii_case(b"BAD");
        let is_code_with_space = line.ends_with(b"] ") && {
            rest.get(..4).is_some_and(|p| p.eq_ignore_ascii_case(b"OK [") || p.eq_ignore_ascii_case(b"NO ["))
                || rest.get(..5).is_some_and(|p| p.eq_ignore_ascii_case(b"BAD [") || p.eq_ignore_ascii_case(b"BYE ["))
        };
        if is_bare_state || is_code_with_space {
            [trimmed, b" ...\r\n"].concat()
        } else {
            return None;
        }
    };
    match imap_codec::ResponseCodec::new().decode(&fixed).ok()? {
        (b"", imap_next::imap_types::response::Response::Status(s)) => Some(s.into_static()),
        _ => None,
    }
}
const MAX_ESEARCH_RANGES: usize = 200_000;

#[derive(Default)]
struct EsearchLine {
    ranges: Vec<(u32, u32)>,
    count: Option<u64>,
    extrema: bool,
}

fn coalesce_ranges(ranges: &mut Vec<(u32, u32)>) {
    if ranges.is_empty() {
        return;
    }
    ranges.sort_unstable();
    let mut out = 0usize;
    for i in 1..ranges.len() {
        let (lo, hi) = ranges[i];
        if lo <= ranges[out].1.saturating_add(1) {
            ranges[out].1 = ranges[out].1.max(hi);
        } else {
            out += 1;
            ranges[out] = (lo, hi);
        }
    }
    ranges.truncate(out + 1);
}

fn push_search_ids_as_ranges(out: &mut Vec<(u32, u32)>, ids: &[std::num::NonZeroU32]) -> bool {
    for id in ids {
        let u = id.get();
        if let Some(last) = out.last_mut()
            && u >= last.0
            && u <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(u);
        } else {
            if out.len() >= MAX_ESEARCH_RANGES {
                return false;
            }
            out.push((u, u));
        }
    }
    true
}

/// Parse one untagged `* ESEARCH` response line into inclusive `(lo, hi)` UID ranges without
/// expanding large sets. Requires the `UID` marker whenever return data is present so message
/// sequence numbers are never mistaken for UIDs. Returns `None` if malformed or over
/// `MAX_ESEARCH_RANGES` so the caller drains cleanly to the tagged end.
fn parse_esearch_ranges(raw: &[u8]) -> Option<EsearchLine> {
    let raw = raw.strip_suffix(b"\r\n").map(|s| s.trim_ascii_end())?;
    let mut fields = raw.splitn(3, |b| *b == b' ');
    if fields.next() != Some(b"*")
        || !fields
            .next()
            .is_some_and(|tok| tok.eq_ignore_ascii_case(b"ESEARCH"))
    {
        return None;
    }
    let Some(mut rest) = fields.next().map(|s| s.trim_ascii_start()) else {
        return Some(EsearchLine::default());
    };
    if rest.get(..5).is_some_and(|tag| tag.eq_ignore_ascii_case(b"(TAG ")) {
        let tag = &rest[5..];
        let (end, matches) = if let Some(end) = string_end(tag, 0) {
            let value = &tag[..end];
            let m = value == b"\"G\""
                || value.first() == Some(&b'{')
                    && value
                        .iter()
                        .position(|b| *b == b'\n')
                        .is_some_and(|i| &value[i + 1..] == b"G");
            (end, m)
        } else {
            let close = tag.iter().position(|&b| b == b')')?;
            (close, &tag[..close] == b"G")
        };
        if !matches {
            return None;
        }
        let after = tag[end..].strip_prefix(b")")?;
        if after.is_empty() {
            return Some(EsearchLine::default());
        }
        rest = after.strip_prefix(b" ")?.trim_ascii_start();
    }
    if rest.is_empty() {
        return Some(EsearchLine::default());
    }
    let (marker, mut rest) =
        rest.split_at(rest.iter().position(|b| *b == b' ').unwrap_or(rest.len()));
    if !marker.eq_ignore_ascii_case(b"UID") {
        return None;
    }
    let mut line = EsearchLine::default();
    while !rest.is_empty() {
        let fields = rest.strip_prefix(b" ")?.trim_ascii_start();
        let space = fields.iter().position(|b| *b == b' ')?;
        let key = &fields[..space];
        let tail = fields[space + 1..].trim_ascii_start();
        let end = value_end(tail)?;
        let value = &tail[..end];
        rest = &tail[end..];
        if key.eq_ignore_ascii_case(b"ALL") {
            let text = std::str::from_utf8(value).ok()?;
            for seg in text.split(',') {
                let (lo, hi) = seg.split_once(':').unwrap_or((seg, seg));
                let (a, b) = (lo.parse::<u32>().ok()?, hi.parse::<u32>().ok()?);
                if a == 0 || b == 0 || line.ranges.len() >= MAX_ESEARCH_RANGES {
                    return None;
                }
                line.ranges.push((a.min(b), a.max(b)));
            }
        } else if key.eq_ignore_ascii_case(b"COUNT") {
            let n = std::str::from_utf8(value).ok()?.parse::<u64>().ok()?;
            if line.count.replace(n).is_some() {
                return None;
            }
        } else if key.eq_ignore_ascii_case(b"MIN") || key.eq_ignore_ascii_case(b"MAX") {
            std::str::from_utf8(value)
                .ok()?
                .parse::<std::num::NonZeroU32>()
                .ok()?;
            line.extrema = true;
        } else if key.eq_ignore_ascii_case(b"MODSEQ") {
            std::str::from_utf8(value).ok()?.parse::<u64>().ok()?;
        } else {
            return None;
        }
    }
    Some(line)
}

enum QueryMode {
    Ordinary,
    Inventory,
    MessageId,
    EsearchRanges,
}

/// Why a connection failed that had sent its sign-in and heard nothing back: it went ("cut"), or
/// stayed silent. Each connection says so of itself, in its own error, whatever others for the same
/// user are doing. A server can treat a wrong password like that, so it isn't the same as one that
/// can't be reached. (`plainly`: without that difference.)
pub const SIGN_IN_CUT: &str = "signInCut";
pub const SIGN_IN_SILENT: &str = "signInSilent";
fn unavailable_as(reason: &'static str) -> Error {
    Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Unavailable, reason))
}
/// An error of the sign-in's own command: the connection going then is told apart.
fn at_sign_in(e: Error) -> Error {
    if matches!(e, Error::Offline) { unavailable_as(SIGN_IN_CUT) } else { e }
}
/// The time to connect ran out: not reached, reached and silent, or silent once the sign-in was sent.
fn out_of_time(connected: bool, signing_in: bool) -> Error {
    match (connected, signing_in) {
        (_, true) => unavailable_as(SIGN_IN_SILENT),
        // The server took the connection, then said nothing (no greeting, TLS or reply):
        // not "offline", and worth saying apart.
        (true, false) => unavailable_as("noAnswer"),
        (false, false) => Error::Offline,
    }
}
/// The error as it is for whoever doesn't mind when the connection went.
pub(crate) fn plainly(e: Error) -> Error {
    match e {
        Error::Provider(p) if p.reason == SIGN_IN_CUT => Error::Offline,
        Error::Provider(p) if p.reason == SIGN_IN_SILENT => unavailable_as("noAnswer"),
        e => e,
    }
}

pub(crate) struct Wire {
    stream: Stream,
    client: Client,
    reply_items: usize,
    _slot: Option<tokio::sync::OwnedSemaphorePermit>,
    /// What the server said as it refused the last command (its code's word and its text), for a
    /// refused sign-in: read once, never kept or logged.
    refusal: Option<(String, String)>,
    /// Gmail ends a session that has read too much with a BYE and few words; any other server's
    /// BYE is a restart or its own idle limit, and it is there again in a moment.
    gmail: bool,
    /// Every answer has been read to its end: the next command can follow.
    clean: bool,
    /// The last command had its own answer, a yes or a no: the server says nothing more of it. (Not so
    /// after a warning in between, "* NO …", whose command is still being done.)
    pub(super) answered: bool,
    caps: Vec<String>,
    /// What `enable_condstore` answered on this connection.
    enabled: Option<bool>,
    /// Where it waits for more work once this is done.
    home: Option<(Arc<Home>, Login)>,
}
/// How long a connection waits for more work: past the minute between two checks for mail, and
/// far within the half hour a server must allow (RFC 3501 5.4).
const KEEP: Duration = Duration::from_secs(75);
/// Whose connection it is. One is used again only for the very same sign-in.
#[derive(Clone, PartialEq)]
struct Login {
    implicit: bool,
    xoauth2: bool,
    fixture: bool,
    test_ca: Option<std::path::PathBuf>,
    preview: bool,
    password: zeroize::Zeroizing<String>,
}
impl Login {
    fn of(c: &Config, password: &str, preview: bool) -> Self {
        Self { implicit: matches!(c.tls, crate::Tls::Implicit), xoauth2: c.xoauth2, fixture: c.fixture, test_ca: c.test_ca.clone(), preview, password: password.to_owned().into() }
    }
}
struct Idle {
    wire: Wire,
    login: Login,
    since: std::time::Instant,
}
/// An account's connections. Each small job (a preview, a body, a check for mail) signed in anew,
/// dozens of times in a new account's first seconds, for which a strict server locks people out.
/// One whose work is done waits here for the next. Those in use and those waiting are together
/// never more than there are places.
struct Home {
    places: Arc<tokio::sync::Semaphore>,
    most: usize,
    idle: std::sync::Mutex<Vec<Idle>>,
    /// The account was removed: nothing waits here any more.
    over: std::sync::atomic::AtomicBool,
}
type Homes = std::collections::HashMap<(String, u16, String), Arc<Home>>;
static HOMES: std::sync::LazyLock<std::sync::Mutex<Homes>> = std::sync::LazyLock::new(Default::default);
/// Closes the connections no one is using: after a sleep or on another network they are dead.
pub(crate) fn let_go() {
    for home in HOMES.lock().unwrap_or_else(|p| p.into_inner()).values() {
        home.waiting().clear();
    }
}
/// The account was removed: its waiting connections are closed, and those in use as they are done.
pub(crate) fn let_go_of(host: &str, port: u16, user: &str) {
    let gone = HOMES.lock().unwrap_or_else(|p| p.into_inner()).remove(&whose(host, port, user));
    if let Some(home) = gone {
        home.over.store(true, std::sync::atomic::Ordering::SeqCst);
        home.waiting().clear();
    }
}
fn whose(host: &str, port: u16, user: &str) -> (String, u16, String) {
    (host.trim_end_matches('.').to_ascii_lowercase(), port, user.to_ascii_lowercase())
}
impl Home {
    fn waiting(&self) -> std::sync::MutexGuard<'_, Vec<Idle>> {
        self.idle.lock().unwrap_or_else(|p| p.into_inner())
    }
    /// A waiting connection for this sign-in, if it still answers. The caller has a place.
    async fn again(&self, login: &Login) -> Result<Option<Wire>> {
        let found = {
            let mut idle = self.waiting();
            // (Another password or token: signed in anew.)
            idle.retain(|i| i.since.elapsed() < KEEP && Login { preview: login.preview, ..i.login.clone() } == *login);
            match idle.iter().rposition(|i| i.login == *login) {
                Some(n) => Some(idle.remove(n).wire),
                None => {
                    // A new one is opened: where there is no room for it, one of the other kind
                    // goes. (Always, and the two kinds took turns pushing each other out, a
                    // sign-in each time.) The caller's place is among those in use.
                    let used = self.most - self.places.available_permits();
                    if used + idle.len() > self.most && !idle.is_empty() {
                        idle.remove(0);
                    }
                    None
                }
            }
        };
        let Some(mut wire) = found else { return Ok(None) };
        // Asked quickly: a connection that died unnoticed must not hold the work up.
        match crate::INVENTORY_READ.scope(None, timeout(Duration::from_secs(4), wire.command(CommandBody::Noop))).await {
            Ok(Ok(_)) => Ok(Some(wire)),
            // Asked to slow down: signing in at once would be the opposite.
            Ok(Err(Error::Provider(p))) if p.kind == inbox_source::FailureKind::RateLimited => Err(Error::Provider(p)),
            _ => {
                // What ended it (a restart, another network) ended the others.
                self.waiting().clear();
                Ok(None)
            }
        }
    }
}
/// A connection in use. Let go of, it waits for more work, or is closed where its last answer
/// wasn't read to the end.
pub(crate) struct Lease(Option<Wire>);
impl std::ops::Deref for Lease {
    type Target = Wire;
    fn deref(&self) -> &Wire {
        let Some(wire) = &self.0 else { unreachable!("it has its connection until it is dropped") };
        wire
    }
}
impl std::ops::DerefMut for Lease {
    fn deref_mut(&mut self) -> &mut Wire {
        let Some(wire) = &mut self.0 else { unreachable!("it has its connection until it is dropped") };
        wire
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let Some(mut wire) = self.0.take().filter(|w| w.clean) else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let Some((home, login)) = wire.home.clone() else { return };
        let place = wire._slot.take();
        home.waiting().push(Idle { wire, login, since: std::time::Instant::now() });
        if home.over.load(std::sync::atomic::Ordering::SeqCst) {
            home.waiting().clear();
            return;
        }
        // Only now: whoever waits for a place finds the connection.
        drop(place);
        runtime.spawn(async move {
            tokio::time::sleep(KEEP).await;
            let mut old = vec![];
            {
                let mut idle = home.waiting();
                while let Some(n) = idle.iter().position(|i| i.since.elapsed() >= KEEP) {
                    old.push(idle.remove(n).wire);
                }
            }
            for mut wire in old {
                wire.logout().await;
            }
        });
    }
}
fn options(discard: bool, preview: bool) -> Options {
    let mut o = Options::default();
    o.max_response_size = if preview { 16 * 1024 } else { 9 * 1024 * 1024 };
    o.discard_greeting = discard;
    o
}
fn transport(e: imap_next::stream::Error<imap_next::client::Error>) -> Error {
    match e {
        imap_next::stream::Error::Io(_) | imap_next::stream::Error::Closed => Error::Offline,
        imap_next::stream::Error::Tls(_) => Error::Tls,
        // One response larger than the reader's limit (a 50 MB text body).
        imap_next::stream::Error::State(imap_next::client::Error::ResponseTooLong { .. }) => Error::Limit,
        _ => Error::Protocol,
    }
}
// GreenMail 2.1 emits BODY[section]<0>{n} without the required separator. Repair
// only that framing byte in a bounded partial FETCH header, then use the ordinary
// codec for the entire response (including the literal length). Never touch body bytes.
fn partial_literal(raw: &[u8], max: usize) -> Option<Data<'static>> {
    if !raw.starts_with(b"* ") || raw.len() > max {
        return None;
    }
    let end = raw.windows(2).position(|v| v == b"\r\n")?;
    // "]<origin>{" with any origin: insert the space before the literal.
    let line = &raw[..end];
    let open = line.windows(2).position(|v| v == b"]<")? + 2;
    let digits = line[open..].iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || line.get(open + digits..open + digits + 2) != Some(b">{") {
        return None;
    }
    let pos = open + digits + 1;
    let mut fixed = raw.to_vec();
    fixed.insert(pos, b' ');
    let (tail, imap_next::imap_types::response::Response::Data(d @ Data::Fetch { .. })) =
        imap_codec::ResponseCodec::new().decode(&fixed).ok()?
    else {
        return None;
    };
    tail.is_empty().then(|| d.into_static())
}
/// Servers put raw 8-bit bytes (UTF-8 or Latin-1 file names, subjects) and stray control
/// bytes inside quoted strings, which IMAP4rev1 forbids and the codec refuses. Rewrite only
/// those quoted strings as literals of the same bytes; literals already present are copied
/// untouched. None when nothing needed rewriting or the framing is unclear.
fn requote(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() > 16 * 1024 * 1024 {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len() + 64);
    let mut i = 0;
    let mut changed = false;
    while i < raw.len() {
        match raw[i] {
            b'{' => {
                let close = raw[i..].iter().take(24).position(|&c| c == b'}');
                if let Some(close) = close {
                    let num = &raw[i + 1..i + close];
                    let num = num.strip_suffix(b"+").unwrap_or(num);
                    if let Some(n) = std::str::from_utf8(num).ok().and_then(|v| v.parse::<usize>().ok())
                        && raw.get(i + close + 1..i + close + 3) == Some(b"\r\n")
                    {
                        let end = (i + close + 3).checked_add(n)?;
                        out.extend_from_slice(raw.get(i..end)?);
                        i = end;
                        continue;
                    }
                }
                out.push(b'{');
                i += 1;
            }
            b'"' => {
                let mut j = i + 1;
                let mut content = vec![];
                let mut odd = false;
                loop {
                    match *raw.get(j)? {
                        b'\\' => {
                            content.push(*raw.get(j + 1)?);
                            j += 2;
                        }
                        b'"' => break,
                        b'\r' | b'\n' => return None,
                        c => {
                            odd |= !(0x20..0x80).contains(&c) || c == 0x7f;
                            content.push(c);
                            j += 1;
                        }
                    }
                }
                if odd {
                    out.extend_from_slice(format!("{{{}}}\r\n", content.len()).as_bytes());
                    out.extend_from_slice(&content);
                    changed = true;
                } else {
                    out.extend_from_slice(&raw[i..=j]);
                }
                i = j + 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    changed.then_some(out)
}
fn repaired(raw: &[u8]) -> Option<Data<'static>> {
    let fixed = requote(raw)?;
    match imap_codec::ResponseCodec::new().decode(&fixed).ok()? {
        (b"", imap_next::imap_types::response::Response::Data(d)) => Some(d.into_static()),
        _ => None,
    }
}
// Recovery is used only for inventory FETCHes rejected by the ordinary codec. Walk
// complete values in the already-framed response; parentheses in strings and arbitrary
// bytes inside a counted literal are payload, never protocol syntax.
fn string_end(raw: &[u8], at: usize) -> Option<usize> {
    match raw.get(at)? {
        b'"' => {
            let mut i = at + 1;
            loop {
                match raw.get(i)? {
                    b'"' => return Some(i + 1),
                    b'\\' => i += 2,
                    b'\r' | b'\n' => return None,
                    _ => i += 1,
                }
            }
        }
        b'{' => {
            let start = at + 1;
            let n = raw[start..].iter().take_while(|b| b.is_ascii_digit()).count();
            let len: usize = std::str::from_utf8(&raw[start..start+n]).ok()?.parse().ok()?;
            let close = start + n + usize::from(raw.get(start+n) == Some(&b'+'));
            if raw.get(close..close+3)? != b"}\r\n" { return None }
            (close+3).checked_add(len).filter(|end| *end <= raw.len())
        }
        _ => None,
    }
}
fn value_end(raw: &[u8]) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = 0;
    while let Some(b) = raw.get(i) {
        match b {
            b'"' | b'{' => i = string_end(raw, i)?,
            b'(' => { depth += 1; i += 1; }
            b')' if depth != 0 => { depth -= 1; i += 1; }
            b' ' | b')' if depth == 0 => break,
            b'\r' | b'\n' => return None,
            _ => i += 1,
        }
    }
    (depth == 0 && i > 0).then_some(i)
}
#[derive(Debug)]
pub(super) struct GmailMessage {
    pub uid: u32,
    pub message: u64,
    pub thread: u64,
    pub labels: Vec<String>,
    pub unread: bool,
    pub starred: bool,
}

fn gmail_labels(raw: &[u8]) -> Option<Vec<String>> {
    let mut list = raw.strip_prefix(b"(")?.strip_suffix(b")")?;
    let mut labels = Vec::new();
    while !list.is_empty() {
        let n = value_end(list)?;
        let text = match &list[..n] {
            [b'"', quoted @ .., b'"'] => {
                let mut bytes = Vec::new();
                let mut chars = quoted.iter().copied();
                while let Some(b) = chars.next() {
                    bytes.push(if b == b'\\' { chars.next()? } else { b });
                }
                String::from_utf8(bytes).ok()?
            }
            literal @ [b'{', ..] => {
                let end = literal.iter().position(|b| *b == b'\n')?;
                std::str::from_utf8(&literal[end+1..]).ok()?.to_owned()
            }
            atom => std::str::from_utf8(atom).ok()?.to_owned(),
        };
        labels.push(text);
        list = &list[n..];
        if !list.is_empty() { list = list.strip_prefix(b" ")?; }
    }
    Some(labels)
}

// The codec doesn't model Gmail FETCH items. Its framer still owns literal boundaries and
// response size limits. Read only complete top-level fields (and require all five).
fn gmail_fetch(raw: &[u8]) -> Option<GmailMessage> {
    let open = raw.iter().take(32).position(|b| *b == b'(')?;
    if !raw[..open].to_ascii_uppercase().ends_with(b" FETCH ") { return None }
    let mut rest = raw[open+1..].strip_suffix(b")\r\n")?;
    let (mut uid, mut message, mut thread, mut labels, mut flags) = (None,None,None,None,None);
    while !rest.is_empty() {
        let space = rest.iter().take(64).position(|b| *b == b' ')?;
        let name = &rest[..space];
        let tail = &rest[space+1..];
        let n = value_end(tail)?;
        let value = &tail[..n];
        let number = || std::str::from_utf8(value).ok()?.parse::<std::num::NonZeroU64>().ok().map(|v|v.get());
        if name.eq_ignore_ascii_case(b"UID") { uid = u32::try_from(number()?).ok(); }
        else if name.eq_ignore_ascii_case(b"X-GM-MSGID") { message = number(); }
        else if name.eq_ignore_ascii_case(b"X-GM-THRID") { thread = number(); }
        else if name.eq_ignore_ascii_case(b"X-GM-LABELS") { labels = gmail_labels(value); }
        else if name.eq_ignore_ascii_case(b"FLAGS") { flags = Some(value.strip_prefix(b"(")?.strip_suffix(b")")?); }
        rest = &tail[n..];
        if !rest.is_empty() { rest = rest.strip_prefix(b" ")?; }
    }
    let flags = flags?;
    let has = |flag: &[u8]| flags.split(|b|*b == b' ').any(|f| f.eq_ignore_ascii_case(flag));
    Some(GmailMessage { uid: uid?, message: message?, thread: thread?, labels: labels?,
        unread: !has(br"\Seen"), starred: has(br"\Flagged") })
}

// The RFC spells an absent address/parameter list NIL; old servers also use ().
// No empty parenthesized list is valid inside a BODYSTRUCTURE or ENVELOPE.
fn empty_lists(raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut start = 0;
    while i < raw.len() {
        if matches!(raw[i], b'"' | b'{') {
            i = string_end(raw, i)?;
        } else if raw[i..].starts_with(b"()") {
            out.extend_from_slice(&raw[start..i]);
            out.extend_from_slice(b"NIL");
            i += 2;
            start = i;
        } else { i += 1; }
    }
    if out.is_empty() { return None }
    out.extend_from_slice(&raw[start..]);
    Some(out)
}
fn inventory_fetch(raw: &[u8]) -> (Option<Data<'static>>, Option<&'static str>) {
    fn decode(prefix: &[u8], field: &[u8]) -> Option<Data<'static>> {
        let frame = [prefix, field, b")\r\n"].concat();
        match imap_codec::ResponseCodec::new().decode(&frame).ok()? {
            (b"", imap_next::imap_types::response::Response::Data(d @ Data::Fetch { .. })) => Some(d.into_static()),
            _ => None,
        }
    }
    let Some(open) = raw.iter().take(32).position(|b| *b == b'(') else { return (None, None) };
    let prefix = &raw[..=open];
    if !prefix.starts_with(b"* ") || !prefix.to_ascii_uppercase().ends_with(b" FETCH (") { return (None, None) }
    let mut rest = &raw[open+1..];
    let mut first_issue = None;
    let mut accepted = Vec::new();
    let mut seq = None;
    for _ in 0..64 {
        if rest == b")\r\n" {
            return (seq.and_then(|seq| Some(Data::Fetch { seq, items: accepted.try_into().ok()? })), first_issue);
        }
        let Some(space) = rest.iter().take(64).position(|b| *b == b' ') else { break };
        let name = &rest[..space];
        let value = &rest[space+1..];
        let kind = if name.eq_ignore_ascii_case(b"INTERNALDATE") { "date" }
            else if name.eq_ignore_ascii_case(b"RFC822.SIZE") { "size" }
            else if name.eq_ignore_ascii_case(b"UID") { "UID" }
            else if name.eq_ignore_ascii_case(b"FLAGS") { "flags" }
            else if name.eq_ignore_ascii_case(b"MODSEQ") { "modseq" }
            else if name.eq_ignore_ascii_case(b"ENVELOPE") { "address list" }
            else if name.eq_ignore_ascii_case(b"BODYSTRUCTURE") { "body structure" }
            else if name.get(..5).is_some_and(|n| n.eq_ignore_ascii_case(b"BODY[")) { "literal" }
            else { "extension" };
        let Some(n) = value_end(value) else { return (None, Some(first_issue.unwrap_or(kind))) };
        let field = &rest[..space+1+n];
        let recovered = decode(prefix, field).or_else(|| {
            let fixed = match kind {
                "body structure" | "address list" => empty_lists(field).or_else(|| requote(field))?,
                "literal" if value[..n].starts_with(b"{") && value[..n].contains(&0) => {
                    field.iter().map(|&b| if b == 0 { b' ' } else { b }).collect()
                }
                _ => return None,
            };
            decode(prefix, &fixed)
        });
        if let Some(Data::Fetch { seq: number, items }) = recovered {
            seq = Some(number);
            accepted.extend(items.into_inner());
        } else {
            first_issue.get_or_insert(kind);
        }
        rest = &value[n..];
        if let Some(next) = rest.strip_prefix(b" ") { rest = next; }
        else if rest != b")\r\n" { break; }
    }
    (None, Some(first_issue.unwrap_or("fetch items")))
}

// Tell the inventory scheduler the number of decrypted bytes before the next socket read.
// Returning a synthetic event lets it yield without discarding the codec's partial frame.
struct Metered<'a> { client: &'a mut Client, bytes: usize, extension: Option<Vec<u8>> }
impl imap_next::State for Metered<'_> {
    type Event = std::result::Result<Event, usize>;
    type Error = imap_next::client::Error;
    fn enqueue_input(&mut self, bytes: &[u8]) {
        self.client.enqueue_input(bytes);
        self.bytes += bytes.len();
    }
    fn next(&mut self) -> std::result::Result<Self::Event, imap_next::Interrupt<Self::Error>> {
        if let Some(line) = self.extension.take() { return Err(imap_next::Interrupt::Io(imap_next::Io::Output(line))) }
        if self.bytes != 0 { return Ok(Err(std::mem::take(&mut self.bytes))) }
        self.client.next().map(Ok)
    }
}
fn code_word<'a>(code: Option<&'a Code<'_>>) -> Option<&'a [u8]> {
    match code {
        Some(Code::Other(c)) => c.inner().split(|b| *b == b' ').next(),
        _ => None,
    }
}
/// Asked for less. As the answer to a sign-in, "too many login attempts" is one of its refusals
/// (`too_much`): Proton Mail Bridge says so after a few wrong passwords, and waiting alone would try
/// the same wrong one for ever.
fn throttle(code: Option<&Code<'_>>, text: &str) -> bool {
    too_much(code, text) || too_many_logins(text)
}
fn too_many_logins(text: &str) -> bool {
    text.to_ascii_lowercase().contains("too many login")
}
/// Too many connections or too much work, whoever asks: the password isn't meant.
fn too_much(code: Option<&Code<'_>>, text: &str) -> bool {
    let code = code_word(code)
        .is_some_and(|c| c.eq_ignore_ascii_case(b"THROTTLED") || c.eq_ignore_ascii_case(b"LIMIT"));
    let text = text.to_ascii_lowercase();
    code
        || text.contains("too many connections")
        || text.contains("too many simultaneous connections")
        || text.contains("maximum number of connections")
        || text.contains("connection limit")
        || text.contains("rate limit")
        || text.contains("throttl")
        || (text.contains("exceeded") && (text.contains("connection") || text.contains("limit")))
}
/// (Gmail says OVERQUOTA of its bandwidth limits too; `throttle` has those first.)
fn mailbox_full(code: Option<&Code<'_>>, text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    matches!(code, Some(Code::OverQuota)) || code_word(code).is_some_and(|c| c.eq_ignore_ascii_case(b"OVERQUOTA")) || text.contains("quota exceeded") || text.contains("over quota") || text.contains("mailbox is full")
}
fn unavailable(code: Option<&Code<'_>>, text: &str) -> bool {
    let code = code_word(code).is_some_and(|c| {
        c.eq_ignore_ascii_case(b"UNAVAILABLE")
            || c.eq_ignore_ascii_case(b"SERVERBUG")
            || c.eq_ignore_ascii_case(b"INUSE")
            || c.eq_ignore_ascii_case(b"TEMPORARY")
    });
    let text = text.to_ascii_lowercase();
    code
        || text.contains("temporarily unavailable")
        || text.contains("server unavailable")
        || text.contains("service unavailable")
        || text.contains("try again later")
        || text.contains("server busy")
        || text.contains("system error")
        || text.contains("internal server error")
}
/// Why a server refused a password, where it says: its own words name an app password, a web
/// sign-in, IMAP being off, or passwords not being taken at all. Anything else is a password that
/// wasn't accepted (`Authorization`), which is all most servers say.
fn sign_in_refusal(host: &str, code: &str, text: &str) -> Error {
    let named = |reason| Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, reason));
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let text = text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&["application-specific password", "app-specific password", "app password", "application password"]) {
        named("appPasswordRequired")
    } else if code.eq_ignore_ascii_case("WEBALERT") || has(&["via your web browser", "web login required"]) {
        named("webSignInRequired")
    } else if has(&["account locked", "is locked", "been locked", "temporarily locked", "suspended", "too many failed", "too many attempts"]) {
        named("accountLocked")
    } else if has(&["basic auth", "basicauth", "5.7.139"])
        // Microsoft's servers say only "LOGIN failed." and take no password from anyone.
        || host == "outlook.com" || host.ends_with(".outlook.com") || host.ends_with(".office365.com")
    {
        named("passwordsBlocked")
    } else if text.contains("imap") && has(&["disabled", "not enabled", "not allowed", "turned off", "switched off"]) {
        named("imapOff")
    } else {
        Error::Authorization
    }
}
/// What was wrong the last time a server's encryption was refused, by server: `Error::Tls` alone
/// says that nothing was sent, this says why (a person adding the account can act on it).
static TLS_PROBLEMS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<(String, u16), &'static str>>> = std::sync::LazyLock::new(Default::default);
fn note_problem(host: &str, port: u16, reason: &'static str) {
    TLS_PROBLEMS.lock().unwrap_or_else(|p| p.into_inner()).insert((host.to_ascii_lowercase(), port), reason);
}
pub fn tls_problem(host: &str, port: u16) -> Option<&'static str> {
    TLS_PROBLEMS.lock().unwrap_or_else(|p| p.into_inner()).get(&(host.to_ascii_lowercase(), port)).copied()
}
fn note_tls(host: &str, port: u16, e: &std::io::Error) {
    use rustls::{CertificateError as C, Error as T};
    let Some(cause) = e.get_ref().and_then(|e| e.downcast_ref::<T>()) else { return };
    note_problem(host, port, match cause {
        T::InvalidCertificate(C::Expired | C::ExpiredContext { .. }) => "certificateExpired",
        T::InvalidCertificate(C::NotValidForName | C::NotValidForNameContext { .. }) => "certificateOtherName",
        T::InvalidCertificate(_) | T::NoCertificatesPresented => "certificateUntrusted",
        // Not TLS at all: the other kind of security, or another service, on this port.
        _ => "notEncrypted",
    });
}
fn slow_down() -> Error {
    Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::RateLimited, "rateLimited"))
}
/// The round under way is told that the server took its sign-in: whatever goes wrong from here on, the
/// server is there.
fn let_in() {
    let _told = crate::HISTORY.try_with(|p| p.let_in());
}
/// What a BYE while listening for new mail means: too much, busy or shutting down (both say when to come
/// back: not at once), or only gone.
fn left(code: Option<&Code<'_>>, text: &str) -> Error {
    if throttle(code, text) {
        slow_down()
    } else if unavailable(code, text) || text.to_ascii_lowercase().contains("shutting down") {
        server_unavailable()
    } else {
        Error::Offline
    }
}
fn server_unavailable() -> Error {
    Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Unavailable, "serverUnavailable"))
}

const SEARCH_DOMAIN: &str = "client at IMAP SEARCH Message-ID";

pub(super) fn search_failure(token: &'static str) -> Error {
    Error::Provider(inbox_source::ProviderFailure {
        domain: SEARCH_DOMAIN,
        ..inbox_source::ProviderFailure::local(inbox_source::FailureKind::InvalidResponse, token)
    })
}

// This codec predates RFC 4731. For a single Message-ID only, recover enumerated
// UIDs (never sequence numbers). Three distinct hits already mean ambiguous.
fn esearch_uids(raw: &[u8]) -> Option<Data<'static>> {
    use imap_next::imap_types::sequence::SequenceSet;
    use std::num::NonZeroU32;
    if raw.len() > 4096 {
        return None;
    }
    let mut words = std::str::from_utf8(raw).ok()?.split_ascii_whitespace();
    if words.next()? != "*" || !words.next()?.eq_ignore_ascii_case("ESEARCH") {
        return None;
    }
    let Some(mut word) = words.next() else {
        return Some(Data::Search(vec![], None));
    };
    if word.eq_ignore_ascii_case("(TAG") {
        if words.next()? != "\"G\")" {
            return None;
        }
        let Some(next) = words.next() else {
            return Some(Data::Search(vec![], None));
        };
        word = next;
    }
    if !word.eq_ignore_ascii_case("UID") {
        return None;
    }
    let mut all = None;
    let mut count = None;
    let mut extrema = false;
    while let Some(key) = words.next() {
        let value = words.next()?;
        if key.eq_ignore_ascii_case("ALL") && all.is_none() && !value.contains('*') {
            let set = SequenceSet::try_from(value).ok()?;
            all = Some(set.iter(NonZeroU32::MAX).take(3).collect::<Vec<_>>());
        } else if key.eq_ignore_ascii_case("COUNT") {
            if count.replace(value.parse::<u32>().ok()?).is_some() { return None; }
        } else if key.eq_ignore_ascii_case("MIN") || key.eq_ignore_ascii_case("MAX") {
            value.parse::<NonZeroU32>().ok()?;
            extrema = true;
        } else {
            return None;
        }
    }
    let ids = all.unwrap_or_default();
    if count.is_some_and(|n| n.min(3) as usize != ids.len()) || extrema && ids.is_empty() {
        return None;
    }
    Some(Data::Search(ids, None))
}

impl Wire {
    fn caps_from_code(code: Option<&Code<'_>>) -> Option<Vec<String>> {
        match code {
            Some(Code::Capability(v)) => Some(
                v.as_ref()
                    .iter()
                    .map(|x| x.to_string().to_ascii_uppercase())
                    .collect(),
            ),
            _ => None,
        }
    }
    fn caps_from_reply(reply: &Reply) -> Option<Vec<String>> {
        reply
            .codes
            .iter()
            .find_map(|c| Self::caps_from_code(Some(c)))
            .or_else(|| {
                reply.data.iter().find_map(|d| match d {
                    Data::Capability(v) => Some(
                        v.as_ref()
                            .iter()
                            .map(|x| x.to_string().to_ascii_uppercase())
                            .collect(),
                    ),
                    _ => None,
                })
            })
    }
    async fn welcome(&mut self) -> Result<Option<Vec<String>>> {
        let ev = match self.stream.next(&mut self.client).await {
            Ok(ev) => ev,
            Err(imap_next::stream::Error::State(
                imap_next::client::Error::MalformedMessage { discarded_bytes },
            )) => match repair_status(discarded_bytes.declassify()) {
                Some(Status::Bye(b)) => {
                    return Err(if throttle(b.code.as_ref(), b.text.inner()) {
                        slow_down()
                    } else {
                        server_unavailable()
                    });
                }
                _ => return Err(Error::Protocol),
            },
            Err(e) => return Err(transport(e)),
        };
        match ev {
            Event::GreetingReceived { greeting } if greeting.kind == GreetingKind::Ok => {
                Ok(Self::caps_from_code(greeting.code.as_ref()))
            }
            Event::GreetingReceived { greeting } => {
                if throttle(greeting.code.as_ref(), greeting.text.inner()) {
                    Err(slow_down())
                } else if greeting.kind == GreetingKind::Bye
                    || unavailable(greeting.code.as_ref(), greeting.text.inner())
                {
                    Err(server_unavailable())
                } else {
                    Err(Error::Protocol)
                }
            }
            _ => Err(Error::Protocol),
        }
    }
    /// A connection signed in: one whose last work is done, else a new one.
    pub async fn connect(c: &Config, password: &str, preview: bool) -> Result<(Lease, Vec<String>)> {
        // Bound concurrent IMAP connections per (host, user) so IDLE, periodic sync, previews,
        // hydration and writes cannot pile onto a server's connection cap (e.g. iCloud, Dovecot,
        // Gmail). Gmail permits 15 simultaneous IMAP connections; general IMAP servers often cap
        // closer to 10 across all devices, so keep one Crypt instance at most 4 per account.
        let whose = whose(&c.host, c.port, &c.user);
        let host = &whose.0;
        let gmail = host == "imap.gmail.com" || host == "imap.googlemail.com";
        // (Two servers can stand behind one name.)
        let home = HOMES
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(whose)
            .or_insert_with(|| {
                let most = if gmail { 6 } else { 4 };
                Arc::new(Home { places: Arc::new(tokio::sync::Semaphore::new(most)), most, idle: Default::default(), over: Default::default() })
            })
            .clone();
        let slot = Some(
            timeout(Duration::from_secs(15), home.places.clone().acquire_owned())
                .await
                // Our own limit, not the server's word: tried again soon, and nobody is blamed.
                .map_err(|_| Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Unavailable, "connectionsInUse")))?
                .map_err(|_| Error::Offline)?,
        );
        let login = Login::of(c, password, preview);
        if let Some(mut w) = home.again(&login).await? {
            w._slot = slot;
            let caps = w.caps.clone();
            // Signed in before, and it has just answered: it lets this round in too.
            let_in();
            return Ok((Lease(Some(w)), caps));
        }
        // On its own, so that a sign-in under way is finished and waits for the next work where
        // the job that asked for it is given up meanwhile, not thrown away for another.
        let (c, password) = (c.clone(), zeroize::Zeroizing::new(password.to_owned()));
        // (It tells the round that the server let it in, also where it fails after that.)
        let round = crate::HISTORY.try_with(Arc::clone).ok();
        tokio::spawn(async move {
            let signing_in = Self::signed_in(&c, &password, preview, gmail, home, login, slot);
            match round {
                Some(round) => crate::HISTORY.scope(round, signing_in).await,
                None => signing_in.await,
            }
        })
        .await
        .map_err(|_| Error::Offline)?
    }
    async fn signed_in(c: &Config, password: &str, preview: bool, gmail: bool, home: Arc<Home>, login: Login, slot: Option<tokio::sync::OwnedSemaphorePermit>) -> Result<(Lease, Vec<String>)> {
        let connected = std::sync::atomic::AtomicBool::new(false);
        let signing_in = std::sync::atomic::AtomicBool::new(false);
        match timeout(Duration::from_secs(15), Self::open(c, password, preview, &connected, &signing_in)).await {
            Ok(result) => result.map(|(mut w, caps)| {
                w._slot = slot;
                w.gmail = gmail;
                w.caps.clone_from(&caps);
                w.home = Some((home, login));
                (Lease(Some(w)), caps)
            }),
            Err(_) => Err(out_of_time(connected.load(std::sync::atomic::Ordering::Relaxed), signing_in.load(std::sync::atomic::Ordering::Relaxed))),
        }
    }
    async fn open(c: &Config, password: &str, preview: bool, connected: &std::sync::atomic::AtomicBool, signing_in: &std::sync::atomic::AtomicBool) -> Result<(Self, Vec<String>)> {
        TLS_PROBLEMS.lock().unwrap_or_else(|p| p.into_inner()).remove(&(c.host.to_ascii_lowercase(), c.port));
        let address = if c.host.eq_ignore_ascii_case("localhost") {
            "127.0.0.1"
        } else {
            &c.host
        };
        let mut tcp = if c.at.is_empty() {
            TcpStream::connect((address, c.port)).await
        } else {
            TcpStream::connect(c.at.as_slice()).await
        }
        .map_err(|_| Error::Offline)?;
        connected.store(true, std::sync::atomic::Ordering::Relaxed);
        let upgrade = matches!(c.tls, crate::Tls::Starttls);
        if upgrade {
            let mut clear = Wire {
                stream: Stream::insecure(tcp),
                _slot: None,
                refusal: None,
                gmail: false,
                clean: false, answered: false,
                caps: vec![],
                enabled: None,
                home: None,
                reply_items: if preview { 128 } else { 100_000 },
                client: Client::new(options(false, preview)),
            };
            let clear_caps = match clear.welcome().await? {
                Some(caps) => caps,
                None => clear.capabilities().await?,
            };
            if !clear_caps.iter().any(|x| x == "STARTTLS") {
                note_problem(&c.host, c.port, "noStarttls");
                return Err(Error::Tls);
            }
            clear.command(CommandBody::StartTLS).await?;
            tcp = clear.stream.into(); // Never reuse a pre-TLS greeting, capability or parser buffer.
        }
        let builder =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|_| Error::Tls)?;
        let cfg = if let Some(ca) = &c.test_ca {
            if !c.fixture || !crate::loopback(&c.host) {
                return Err(Error::Tls);
            }
            let mut roots = RootCertStore::empty();
            roots
                .add(CertificateDer::from_pem_file(ca).map_err(|_| Error::Tls)?)
                .map_err(|_| Error::Tls)?;
            builder.with_root_certificates(roots).with_no_client_auth()
        } else if crate::allow_loopback_self_signed(&c.host, &c.at, c.fixture)
            && tcp.peer_addr().is_ok_and(|peer| peer.ip().is_loopback())
        {
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(LoopbackSelfSignedVerifier::new()))
                .with_no_client_auth()
        } else {
            builder
                .with_platform_verifier()
                .map_err(|_| Error::Tls)?
                .with_no_client_auth()
        };
        let name = ServerName::try_from(c.host.clone()).map_err(|_| Error::Tls)?;
        // Round 13: a server that closes or drops the connection during the handshake can't be
        // reached (it said nothing about its certificate); only a refused certificate is Tls.
        let mut secure = TlsConnector::from(Arc::new(cfg))
            .connect(name, tcp)
            .await
            .inspect_err(|e| note_tls(&c.host, c.port, e))
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::TimedOut => Error::Offline,
                _ => Error::Tls,
            })?;
        // imap-next hands a command's whole literal to rustls at once (write_all); rustls's
        // default 64 KiB buffer limit then refuses the rest and every APPEND over 64 KiB (a Sent
        // copy with a file) failed at once. imap-next drains the buffer itself.
        secure.get_mut().1.set_buffer_limit(None);
        let mut w = Wire {
            stream: Stream::tls(secure.into()),
            _slot: None,
            refusal: None,
            gmail: false,
            clean: false, answered: false,
            caps: vec![],
            enabled: None,
            home: None,
            reply_items: if preview { 128 } else { 100_000 },
            client: Client::new(options(upgrade, preview)),
        };
        let pre_caps = if !upgrade {
            w.welcome().await?
        } else {
            None
        };
        // Round 12: an OAuth account (Microsoft) signs in with its access token, SASL XOAUTH2.
        if c.xoauth2 {
            signing_in.store(true, std::sync::atomic::Ordering::Relaxed);
            w.xoauth2(&c.user, password).await.map_err(at_sign_in)?;
            signing_in.store(false, std::sync::atomic::Ordering::Relaxed);
            let_in();
            let caps = w.capabilities().await?;
            return Ok((w, caps));
        }
        let pre_caps = match pre_caps {
            Some(caps) => caps,
            None => w.capabilities().await?,
        };
        // On a connection that is already encrypted: this server takes no plain password.
        if pre_caps.iter().any(|x| x == "LOGINDISABLED") {
            return Err(sign_in_refusal(&c.host, "", "basic authentication"));
        }
        let login = CommandBody::login(c.user.clone(), password.to_owned())
            .map_err(|_| Error::Authorization)?;
        signing_in.store(true, std::sync::atomic::Ordering::Relaxed);
        let login_reply = match w.command(login).await {
            Ok(reply) => reply,
            Err(Error::Refused) => {
                let (code, text) = w.refusal.take().unwrap_or_default();
                return Err(sign_in_refusal(&c.host, &code, &text));
            }
            Err(e) => return Err(at_sign_in(e)),
        };
        signing_in.store(false, std::sync::atomic::Ordering::Relaxed);
        let_in();
        let caps = match Self::caps_from_reply(&login_reply) {
            Some(caps) => caps,
            None => w.capabilities().await?,
        };
        Ok((w, caps))
    }
    /// AUTHENTICATE XOAUTH2 with the initial response (RFC 4959 SASL-IR; Exchange Online and
    /// Gmail): "user=<address>^Aauth=Bearer <token>^A^A". A server's error challenge is answered
    /// with an empty line, after which it says NO: "msImapRefused" (Exchange says the same for
    /// IMAP turned off for the mailbox and for a token without the IMAP scope).
    async fn xoauth2(&mut self, user: &str, token: &str) -> Result<()> {
        use imap_next::imap_types::auth::{AuthMechanism, AuthenticateData};
        let ir = format!("user={user}\x01auth=Bearer {token}\x01\x01").into_bytes();
        let cmd = Command::new("A", CommandBody::authenticate_with_ir(AuthMechanism::XOAuth2, ir)).map_err(|_| Error::Protocol)?;
        self.client.enqueue_command(cmd);
        timeout(Duration::from_secs(30), async {
            loop {
                match self.stream.next(&mut self.client).await.map_err(transport)? {
                    Event::AuthenticateStatusReceived { status: Status::Tagged(t), .. } => {
                        return if t.body.kind == StatusKind::Ok {
                            Ok(())
                        } else if t.body.kind == StatusKind::No && throttle(t.body.code.as_ref(), t.body.text.inner()) {
                            Err(slow_down())
                        } else if t.body.kind == StatusKind::No && unavailable(t.body.code.as_ref(), t.body.text.inner()) {
                            Err(server_unavailable())
                        } else {
                            Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, "msImapRefused")))
                        };
                    }
                    Event::AuthenticateStatusReceived { .. } => return Err(Error::Protocol),
                    Event::AuthenticateContinuationRequestReceived { .. }
                        if self.client.set_authenticate_data(AuthenticateData::r#continue(Vec::new())).is_err() =>
                    {
                        return Err(Error::Protocol);
                    }
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| Error::Offline)?
    }
    async fn capabilities(&mut self) -> Result<Vec<String>> {
        let reply = self.command(CommandBody::Capability).await?;
        reply
            .data
            .into_iter()
            .find_map(|d| match d {
                Data::Capability(v) => Some(
                    v.as_ref()
                        .iter()
                        .map(|x| x.to_string().to_ascii_uppercase())
                        .collect(),
                ),
                _ => None,
            })
            .ok_or(Error::Protocol)
    }
    /// EXAMINE, with UIDNEXT and HIGHESTMODSEQ when the server says them (HIGHESTMODSEQ: once
    /// CONDSTORE is enabled on the connection).
    pub async fn examine_state(&mut self, name: &str) -> Result<(u32, u32, Option<u64>)> {
        let r = self
            .command(CommandBody::examine(name.to_owned()).map_err(|_| Error::Protocol)?)
            .await?;
        let mut generation = None;
        let mut modseq = None;
        for c in &r.codes {
            match c {
                Code::UidValidity(u) => generation = Some(u.get()),
                Code::HighestModSeq(m) => modseq = Some(m.get()),
                _ => {}
            }
        }
        let exists = r.data.iter().find_map(|d| match d {
            Data::Exists(n) => Some(*n),
            _ => None,
        });
        Ok((generation.ok_or_else(|| Error::Provider(crate::reply_problem("IMAP EXAMINE", "UIDVALIDITY")))?,
            exists.ok_or_else(|| Error::Provider(crate::reply_problem("IMAP EXAMINE", "EXISTS")))?, modseq))
    }
    /// EXAMINE, and where the folder stands: its numbering, the next UID it gives, its MODSEQ.
    pub async fn examine_stand(&mut self, name: &str) -> Result<crate::Stand> {
        let r = self.command(CommandBody::examine(name.to_owned()).map_err(|_| Error::Protocol)?).await?;
        let mut stand = crate::Stand { generation: 0, next: None, modseq: None };
        for c in &r.codes {
            match c {
                Code::UidValidity(u) => stand.generation = u.get(),
                Code::UidNext(n) => stand.next = Some(n.get()),
                Code::HighestModSeq(m) => stand.modseq = Some(m.get()),
                _ => {}
            }
        }
        Ok(stand)
    }
    /// STATUS UNSEEN is a count; EXAMINE's UNSEEN code is the first unread position.
    pub async fn unseen_count(&mut self, name: &str) -> Result<Option<u32>> {
        use imap_next::imap_types::status::{StatusDataItem, StatusDataItemName};
        let wanted = imap_next::imap_types::mailbox::Mailbox::try_from(name.to_owned()).map_err(|_| Error::Protocol)?;
        let cmd = CommandBody::Status { mailbox: wanted.clone(), item_names: vec![StatusDataItemName::Unseen].into() };
        let reply = match self.command(cmd).await {
            Ok(reply) => reply,
            Err(Error::Refused) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(reply.data.into_iter().find_map(|d| match d {
            Data::Status { mailbox, items } if mailbox == wanted => items.iter().find_map(|item| match item {
                StatusDataItem::Unseen(n) => Some(*n), _ => None,
            }),
            _ => None,
        }))
    }
    pub async fn examine(&mut self, name: &str) -> Result<(u32, u32)> {
        let r = self
            .command(CommandBody::examine(name.to_owned()).map_err(|_| Error::Protocol)?)
            .await?;
        let generation = r
            .codes
            .into_iter()
            .find_map(|c| match c {
                Code::UidValidity(u) => Some(u.get()),
                _ => None,
            })
            .ok_or(Error::Protocol)?;
        let exists = r
            .data
            .into_iter()
            .find_map(|d| match d {
                Data::Exists(n) => Some(n),
                _ => None,
            })
            .ok_or(Error::Protocol)?;
        Ok((generation, exists))
    }
    /// Only fixed LIST, UID SEARCH and numeric UID FETCH templates call this. The codec verifies the complete command.
    /// ENABLE CONDSTORE (RFC 7162): from then on EXAMINE says HIGHESTMODSEQ; with `qresync`,
    /// ENABLE CONDSTORE QRESYNC (round 10): a FETCH may then ask for VANISHED. True when the
    /// server says QRESYNC is enabled.
    pub async fn enable_condstore(&mut self, qresync: bool) -> Result<bool> {
        use imap_next::imap_types::{core::Vec1, extensions::enable::CapabilityEnable};
        if let Some(on) = self.enabled {
            return Ok(on);
        }
        let mut caps = vec![CapabilityEnable::CondStore];
        if qresync {
            caps.push(CapabilityEnable::try_from("QRESYNC").map_err(|_| Error::Protocol)?);
        }
        let r = match self.command(CommandBody::Enable { capabilities: Vec1::try_from(caps).map_err(|_| Error::Protocol)? }).await {
            // Said it could and won't: the mail is read without it.
            Err(Error::Refused) => {
                self.enabled = Some(false);
                return Ok(false);
            }
            r => r?,
        };
        let on = qresync && r.data.iter().any(|d| matches!(d, Data::Enabled { capabilities } if capabilities.iter().any(|c| c.to_string().eq_ignore_ascii_case("QRESYNC"))));
        self.enabled = Some(on);
        Ok(on)
    }
    pub async fn query(&mut self, input: &str) -> Result<Reply> {
        self.query_inner(input, QueryMode::Ordinary).await
    }

    pub async fn inventory(&mut self, input: &str) -> Result<Reply> {
        self.query_inner(input, QueryMode::Inventory).await
    }

    pub(super) async fn message_id_uids(&mut self, value: &str) -> Result<Vec<u32>> {
        // bare_id validated the generated ID; neither form needs a synchronizing literal.
        let reply = self.query_inner(&format!("UID SEARCH HEADER Message-ID \"{value}\""), QueryMode::MessageId).await?;
        let mut uids = std::collections::BTreeSet::new();
        let mut seen = false;
        for data in reply.data {
            if let Data::Search(ids, _) = data {
                seen = true;
                for uid in ids {
                    uids.insert(uid.get());
                    if uids.len() > 2 {
                        return Err(Error::Uncertain);
                    }
                }
            }
        }
        if !seen {
            return Err(search_failure("other"));
        }
        Ok(uids.into_iter().collect())
    }

    async fn query_inner(&mut self, input: &str, mode: QueryMode) -> Result<Reply> {
        let cmd = format!("G {input}\r\n");
        let (tail, c) = CommandCodec::new()
            .decode(cmd.as_bytes())
            .map_err(|_| Error::Protocol)?;
        if !tail.is_empty()
            || !matches!(
                c.body,
                CommandBody::List { .. }
                    | CommandBody::Fetch { .. }
                    | CommandBody::Search { uid: true, .. }
            )
        {
            return Err(Error::Protocol);
        }
        self.command_inner(c.into_static().body, mode).await
    }
    pub async fn search_uids(&mut self, q: &str) -> Result<Vec<u32>> {
        self.query(q).await?.uids()
    }
    /// Best-effort graceful LOGOUT so the server releases this session slot immediately instead
    /// of keeping an abruptly dropped socket counted against per-user connection limits.
    pub(super) async fn logout(&mut self) {
        self.clean = false;
        self.clean = false;
        let Ok(cmd) = Command::new("Z", CommandBody::Logout) else { return };
        self.client.enqueue_command(cmd);
        let _done = timeout(Duration::from_secs(2), async {
            loop {
                match self.stream.next(&mut self.client).await {
                    Ok(Event::StatusReceived { status: Status::Tagged(t) }) if t.tag.inner() == "Z" => break,
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        })
        .await;
    }
    /// IDLE in the selected mailbox until the server reports a change or `max` passes, then
    /// DONE. True when something changed (new mail, a removal, flags). Untagged keepalives
    /// (e.g. `* OK Still here`) stay in IDLE; `* BYE` exits immediately so the caller drops
    /// the dead socket instead of writing DONE to it.
    async fn next_idle_event(&mut self) -> Result<Event> {
        match self.stream.next(&mut self.client).await {
            Ok(ev) => Ok(ev),
            Err(imap_next::stream::Error::State(
                imap_next::client::Error::MalformedMessage { discarded_bytes },
            )) => {
                if let Some(status) = repair_status(discarded_bytes.declassify()) {
                    Ok(Event::StatusReceived { status })
                } else {
                    Err(Error::Protocol)
                }
            }
            Err(e) => Err(transport(e)),
        }
    }
    pub(super) async fn idle(&mut self, max: Duration) -> Result<bool> {
        self.clean = false;
        let cmd = Command::new("I", CommandBody::Idle).map_err(|_| Error::Protocol)?;
        self.client.enqueue_command(cmd);
        let mut changed = false;
        timeout(Duration::from_secs(30), async {
            loop {
                match self.next_idle_event().await? {
                    Event::IdleAccepted { .. } => return Ok(()),
                    Event::IdleRejected { .. } => return Err(Error::Unsupported),
                    Event::StatusReceived { status: Status::Bye(b) } => {
                        return Err(left(b.code.as_ref(), b.text.inner()));
                    }
                    Event::DataReceived { .. } => changed = true,
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| Error::Offline)??;
        let deadline = tokio::time::Instant::now() + max;
        while !changed {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                break;
            }
            // The stream is cancellation safe: a timeout leaves it ready for DONE.
            match timeout(rem, self.next_idle_event()).await {
                Err(_) => break,
                Ok(ev) => match ev? {
                    Event::DataReceived { .. } => changed = true,
                    Event::StatusReceived { status: Status::Bye(b) } => {
                        return Err(left(b.code.as_ref(), b.text.inner()));
                    }
                    Event::StatusReceived { status: Status::Untagged(_) } | Event::CommandSent { .. } => {}
                    _ => {}
                },
            }
        }
        self.client.set_idle_done();
        self.clean = timeout(Duration::from_secs(30), async {
            loop {
                match self.next_idle_event().await? {
                    Event::StatusReceived { status: Status::Tagged(t) } if t.tag.inner() == "I" => return Ok(true),
                    Event::StatusReceived { status: Status::Bye(b) } => {
                        return if changed {
                            Ok(false)
                        } else {
                            Err(left(b.code.as_ref(), b.text.inner()))
                        };
                    }
                    Event::DataReceived { .. } => changed = true,
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| Error::Offline)??;
        Ok(changed)
    }
    pub(super) async fn command(&mut self, body: CommandBody<'static>) -> Result<Reply> {
        self.command_inner(body, QueryMode::Ordinary).await
    }

    async fn command_inner(&mut self, body: CommandBody<'static>, mode: QueryMode) -> Result<Reply> {
        self.run_command(Some(body), mode, None).await
    }

    async fn gmail_command(&mut self, line: String) -> Result<Reply> {
        if line.contains(['\r','\n','\0']) || line.len() > 65536 { return Err(Error::Protocol) }
        self.run_command(None, QueryMode::Inventory, Some(format!("G {line}\r\n").into_bytes())).await
    }
    pub async fn gmail_messages(&mut self, uids: &[u32]) -> Result<Vec<GmailMessage>> {
        if uids.is_empty() { return Ok(vec![]) }
        Ok(self.gmail_command(format!("UID FETCH {} (UID FLAGS X-GM-MSGID X-GM-THRID X-GM-LABELS)", super::uid_set(uids))).await?.gmail)
    }
    pub async fn gmail_archive_search(&mut self, criteria: &str) -> Result<Vec<u32>> {
        self.gmail_command(format!(r#"UID SEARCH X-GM-RAW "-in:inbox -in:spam -in:trash -in:sent -in:drafts" {criteria}"#)).await?.uids()
    }
    pub async fn gmail_search(&mut self, message: u64) -> Result<Option<u32>> {
        let ids = self.gmail_command(format!("UID SEARCH X-GM-MSGID {message}")).await?.uids()?;
        match ids.as_slice() { [] => Ok(None), [uid] => Ok(Some(*uid)), _ => Err(Error::Protocol) }
    }
    pub async fn gmail_store(&mut self, uid: u32, add: bool, labels: &[String]) -> Result<()> {
        if labels.is_empty() { return Ok(()) }
        let mut args = Vec::new();
        for label in labels {
            if !label.is_ascii() || label.bytes().any(|b| b.is_ascii_control()) { return Err(Error::Protocol) }
            args.push(if label.starts_with('\\') && label[1..].bytes().all(|b| b.is_ascii_alphabetic()) {
                label.clone()
            } else { format!("\"{}\"", label.replace('\\', "\\\\").replace('"', "\\\"")) });
        }
        self.gmail_command(format!("UID STORE {uid} {}X-GM-LABELS ({})", if add { "+" } else { "-" }, args.join(" "))).await?;
        Ok(())
    }
    /// Ask once for every live UID as coalesced inclusive ranges via ESEARCH.
    /// Every tagged NO/BAD (including `[LIMIT]`/`[UNAVAILABLE]`) drains to its tagged end
    /// and yields `EsearchAll::Unusable` (same connection, old way). A BYE, closed connection,
    /// silence/timeout, or mid-stream framing error yields `EsearchAll::Reconnect` so the caller
    /// opens a fresh connection and goes straight to the old way without asking again.
    pub(crate) async fn esearch_all_ranges(&mut self) -> EsearchAll {
        match self
            .run_command(
                None,
                QueryMode::EsearchRanges,
                Some(b"G UID SEARCH RETURN (ALL) ALL\r\n".to_vec()),
            )
            .await
        {
            Ok(reply) if reply.esearch_unusable => EsearchAll::Unusable,
            Ok(reply) if reply.esearch_moved => EsearchAll::Moved,
            Ok(reply) => EsearchAll::Ranges(reply.esearch_ranges),
            Err(_) => EsearchAll::Reconnect,
        }
    }
    async fn run_command(&mut self, body: Option<CommandBody<'static>>, mode: QueryMode, extension: Option<Vec<u8>>) -> Result<Reply> {
        let esearch_ranges_mode = matches!(mode, QueryMode::EsearchRanges);
        let gmail = extension.is_some() && !esearch_ranges_mode;
        let gmail_host = self.gmail;
        let inventory = matches!(mode, QueryMode::Inventory);
        let message_id_search = matches!(mode, QueryMode::MessageId);
        // Apply unified UID SEARCH accumulation, ESEARCH/SEARCH recovery, and empty-result
        // handling (servers like iCloud omit the untagged `* SEARCH` line on zero matches)
        // to every non-Message-ID UID SEARCH, both Ordinary and Inventory.
        let login = matches!(body, Some(CommandBody::Login { .. }));
        let asks_for_less = |code: Option<&Code<'_>>, text: &str| if login { too_much(code, text) } else { throttle(code, text) };
        // ("Too many login attempts, try again later" is a refusal too, whatever comes after it.)
        let away = |code: Option<&Code<'_>>, text: &str| !(login && too_many_logins(text)) && unavailable(code, text);
        let uid_search = !message_id_search
            && !esearch_ranges_mode
            && (matches!(body, Some(CommandBody::Search { uid: true, .. }))
                || extension.as_ref().is_some_and(|line| line.starts_with(b"G UID SEARCH ")));
        let partial =
            self.reply_items == 128 && matches!(body, Some(CommandBody::Fetch { uid: true, .. }));
        let sync = crate::INVENTORY_READ.try_with(Clone::clone).ok();
        let download = sync.as_ref().and_then(Option::as_ref);
        self.refusal = None;
        let mut refusal = None;
        // (Left so when the work is given up part way: the rest of the answer is still to come.)
        self.clean = false;
        if let Some(d) = download { d.wait(0).await; }
        if let Some(body) = body {
            self.client.enqueue_command(Command::new("G", body).map_err(|_| Error::Protocol)?);
        }
        let mut answered = false;
        let work = async {
            let mut first = Some(std::time::Instant::now());
            let mut meter = Metered { client: &mut self.client, bytes: 0, extension };
            let mut unexpected = None;
            let mut search_ids = None;
            let mut search_lines = 0;
            let drain_limit = self.reply_items.saturating_mul(4);
            let mut esearch_ranges: Vec<(u32, u32)> = vec![];
            let mut esearch_count: Option<u64> = None;
            let mut esearch_extrema = false;
            let mut esearch_moved = false;
            let mut esearch_unusable = false;
            let mut reply = Reply {
                data: vec![],
                codes: vec![],
                gmail: vec![],
                esearch_ranges: vec![],
                esearch_moved: false,
                esearch_unusable: false,
                skipped: 0,
                first_issue: None,
            };
            loop {
                let next = if let Some(d) = download {
                    match timeout(cmd_timeout(), self.stream.next(&mut meter)).await.map_err(|_| Error::Offline)? {
                        Ok(Ok(ev)) => Ok(ev),
                        Ok(Err(bytes)) => {
                            if let Some(start) = first.take() { d.response(start.elapsed()); }
                            d.wait(bytes).await;
                            continue;
                        }
                        Err(e) => Err(e),
                    }
                } else {
                    match self.stream.next(&mut meter).await {
                        Ok(Ok(ev)) => Ok(ev), Ok(Err(_)) => continue, Err(e) => Err(e),
                    }
                };
                let ev = match next {
                    Ok(ev) => ev,
                    Err(imap_next::stream::Error::State(
                        imap_next::client::Error::MalformedMessage { discarded_bytes },
                    )) => {
                        let raw = discarded_bytes.declassify();
                        if let Some(status) = repair_status(raw) {
                            Event::StatusReceived { status }
                        } else if esearch_ranges_mode {
                            if !raw.starts_with(b"* ") {
                                return Err(Error::Protocol);
                            }
                            search_lines += 1;
                            if search_lines > drain_limit {
                                return Err(Error::Limit);
                            }
                            if esearch_unusable {
                                continue;
                            }
                            if search_lines > self.reply_items {
                                esearch_unusable = true;
                                esearch_ranges.clear();
                                continue;
                            }
                            let token = raw.split(|b| b.is_ascii_whitespace()).nth(1).unwrap_or_default();
                            if token.eq_ignore_ascii_case(b"ESEARCH") {
                                if let Some(line) = parse_esearch_ranges(raw)
                                    && esearch_ranges.len().saturating_add(line.ranges.len())
                                        <= MAX_ESEARCH_RANGES
                                    && line.count.is_none_or(|n| esearch_count.replace(n).is_none())
                                {
                                    esearch_ranges.extend(line.ranges);
                                    esearch_extrema |= line.extrema;
                                } else {
                                    esearch_unusable = true;
                                    esearch_ranges.clear();
                                }
                            } else if token.eq_ignore_ascii_case(b"SEARCH") {
                                if let Some(Data::Search(ids, _)) = repaired_search(raw)
                                    && push_search_ids_as_ranges(&mut esearch_ranges, &ids)
                                {
                                } else {
                                    esearch_unusable = true;
                                    esearch_ranges.clear();
                                }
                            } else {
                                esearch_unusable = true;
                                esearch_ranges.clear();
                            }
                            continue;
                        } else if gmail && let Some(message) = gmail_fetch(raw) {
                            if reply.gmail.len() >= self.reply_items { return Err(Error::Limit) }
                            reply.gmail.push(message);
                            continue;
                        } else {
                            // Partial fetches: GreenMail omits the space before a partial literal.
                            let bound = if partial { 16 * 1024 } else { 9 * 1024 * 1024 };
                            let esearch = message_id_search && raw.split(|b| b.is_ascii_whitespace()).nth(1)
                                .is_some_and(|token| token.eq_ignore_ascii_case(b"ESEARCH"));
                            let data = if esearch {
                                esearch_uids(raw)
                            } else if uid_search {
                                inventory_esearch(raw).or_else(|| repaired_search(raw))
                            } else {
                                partial_literal(raw, bound).or_else(|| repaired(raw)).or_else(|| {
                                    if !inventory { return None }
                                    let (data, issue) = inventory_fetch(raw);
                                    if let Some(issue) = issue { reply.first_issue.get_or_insert(issue); }
                                    data
                                })
                            };
                            match data {
                                Some(data) => Event::DataReceived { data },
                                // One response no parser can read must not fail its neighbours:
                                // count it and go on; the caller sees what is missing.
                                None if raw.starts_with(b"* ") => {
                                    if uid_search && raw.split(|b| b.is_ascii_whitespace()).nth(1)
                                        .is_some_and(|v| v.eq_ignore_ascii_case(b"ESEARCH") || v.eq_ignore_ascii_case(b"SEARCH")) {
                                        reply.first_issue = Some("SEARCH");
                                    }
                                    if message_id_search {
                                        let token = raw.split(|b| b.is_ascii_whitespace()).nth(1).unwrap_or_default();
                                        unexpected.get_or_insert(if esearch { "ESEARCH" } else if token.eq_ignore_ascii_case(b"SEARCH") { "SEARCH" } else { "other" });
                                    }
                                    reply.skipped += 1;
                                    continue;
                                }
                                None => return Err(Error::Protocol),
                            }
                        }
                    }
                    Err(e) => return Err(transport(e)),
                };
                if let Event::StatusReceived { status: Status::Tagged(t) } | Event::CommandRejected { status: Status::Tagged(t), .. } = &ev && t.tag.inner() == "G" {
                    answered = true;
                }
                match ev {
                    Event::StatusReceived { status: Status::Bye(b) } => {
                        return Err(if login && too_many_logins(b.text.inner()) {
                            Error::Authorization
                        } else if gmail_host && sync.is_some() || throttle(b.code.as_ref(), b.text.inner()) {
                            slow_down()
                        } else {
                            Error::Offline
                        });
                    }
                    // For ESEARCH all-UID reconciliation, every tagged NO/BAD (including [LIMIT],
                    // [UNAVAILABLE], [SERVERBUG], etc.) completes cleanly at our tagged end and
                    // falls back to the old way on the same connection.
                    Event::StatusReceived { status: Status::Tagged(t) }
                        if esearch_ranges_mode
                            && t.tag.inner() == "G"
                            && matches!(t.body.kind, StatusKind::No | StatusKind::Bad) =>
                    {
                        reply.esearch_unusable = true;
                        reply.esearch_ranges.clear();
                        return Ok(reply);
                    }
                    // Untagged statuses during ESEARCH must drain to our tagged end rather than
                    // aborting mid-response (leaving the tagged line on the wire).
                    Event::StatusReceived {
                        status: Status::Untagged(b),
                    } if esearch_ranges_mode => {
                        search_lines += 1;
                        if search_lines > drain_limit {
                            return Err(Error::Limit);
                        }
                        if matches!(b.kind, StatusKind::No | StatusKind::Bad) {
                            esearch_unusable = true;
                            esearch_ranges.clear();
                        } else if let Some(c) = b.code {
                            if reply.codes.len() >= 1024 {
                                esearch_unusable = true;
                                esearch_ranges.clear();
                            } else if !esearch_unusable {
                                reply.codes.push(c);
                            }
                        }
                    }
                    Event::StatusReceived { status: Status::Tagged(t) } if matches!(t.body.kind, StatusKind::No | StatusKind::Bad)
                        && asks_for_less(t.body.code.as_ref(), t.body.text.inner()) => return Err(slow_down()),
                    Event::StatusReceived { status: Status::Tagged(t) } if matches!(t.body.kind, StatusKind::No | StatusKind::Bad)
                        && away(t.body.code.as_ref(), t.body.text.inner()) => return Err(server_unavailable()),
                    Event::StatusReceived { status: Status::Untagged(b) } if matches!(b.kind, StatusKind::No | StatusKind::Bad)
                        && asks_for_less(b.code.as_ref(), b.text.inner()) => return Err(slow_down()),
                    Event::StatusReceived { status: Status::Untagged(b) } if matches!(b.kind, StatusKind::No | StatusKind::Bad)
                        && away(b.code.as_ref(), b.text.inner()) => return Err(server_unavailable()),
                    Event::DataReceived { data: Data::Search(ids, _) } if esearch_ranges_mode => {
                        search_lines += 1;
                        if search_lines > drain_limit {
                            return Err(Error::Limit);
                        }
                        if !esearch_unusable
                            && (search_lines > self.reply_items
                                || !push_search_ids_as_ranges(&mut esearch_ranges, &ids))
                        {
                            esearch_unusable = true;
                            esearch_ranges.clear();
                        }
                    }
                    Event::DataReceived { data } if esearch_ranges_mode => {
                        search_lines += 1;
                        if search_lines > drain_limit {
                            return Err(Error::Limit);
                        }
                        if matches!(data, Data::Exists(_) | Data::Expunge(_) | Data::Vanished { .. }) {
                            esearch_moved = true;
                            esearch_ranges.clear();
                        } else if reply.data.len() >= self.reply_items {
                            esearch_unusable = true;
                            esearch_ranges.clear();
                        } else if !esearch_unusable && !esearch_moved {
                            reply.data.push(data);
                        }
                    }
                    Event::DataReceived { data: Data::Search(ids, _) } if uid_search => {
                        search_lines += 1;
                        if search_lines > self.reply_items { return Err(Error::Limit) }
                        search_ids.get_or_insert_with(std::collections::BTreeSet::new).extend(ids);
                    }
                    Event::DataReceived { data } => {
                        if reply.data.len() >= self.reply_items {
                            return Err(Error::Limit);
                        }
                        reply.data.push(data);
                    }
                    Event::StatusReceived {
                        status: Status::Untagged(b),
                    } => {
                        if let Some(c) = b.code {
                            if reply.codes.len() >= 1024 {
                                return Err(Error::Limit);
                            }
                            reply.codes.push(c);
                        }
                    }
                    Event::StatusReceived {
                        status: Status::Tagged(t),
                    } if t.tag.inner() == "G" && t.body.kind == StatusKind::Ok => {
                        if let Some(c) = t.body.code {
                            reply.codes.push(c);
                        }
                        if let Some(token) = unexpected {
                            return Err(search_failure(token));
                        }
                        if esearch_ranges_mode {
                            if esearch_unusable || reply.skipped > 0 || reply.first_issue.is_some() {
                                reply.esearch_unusable = true;
                                reply.esearch_ranges.clear();
                                return Ok(reply);
                            }
                            if esearch_moved {
                                reply.esearch_moved = true;
                                reply.esearch_ranges.clear();
                                return Ok(reply);
                            }
                            coalesce_ranges(&mut esearch_ranges);
                            let total = crate::range_count(&esearch_ranges);
                            if esearch_count.is_some_and(|n| total != Some(n))
                                || esearch_extrema && esearch_ranges.is_empty()
                            {
                                reply.esearch_unusable = true;
                                reply.esearch_ranges.clear();
                                return Ok(reply);
                            }
                            reply.esearch_ranges = esearch_ranges;
                            return Ok(reply);
                        }
                        if uid_search && reply.first_issue.is_some() { return Err(Error::Protocol) }
                        if uid_search {
                            let ids = search_ids.map(|ids| ids.into_iter().collect()).unwrap_or_default();
                            reply.data.push(Data::Search(ids, None));
                        }
                        return Ok(reply);
                    }
                    Event::StatusReceived {
                        status: Status::Tagged(t),
                    } if t.tag.inner() == "G" && message_id_search => {
                        let token = if t.body.kind == StatusKind::No { "NO" } else { "BAD" };
                        return Err(search_failure(unexpected.unwrap_or(token)));
                    }
                    Event::CommandRejected { .. } if message_id_search => return Err(search_failure("literal")),
                    Event::CommandRejected { status, .. } => match status {
                        Status::Bye(b) => {
                            return Err(if gmail_host && sync.is_some() || throttle(b.code.as_ref(), b.text.inner()) {
                                slow_down()
                            } else {
                                Error::Offline
                            });
                        }
                        Status::Tagged(t) if throttle(t.body.code.as_ref(), t.body.text.inner()) => return Err(slow_down()),
                        Status::Tagged(t) if unavailable(t.body.code.as_ref(), t.body.text.inner()) => return Err(server_unavailable()),
                        Status::Untagged(b) if throttle(b.code.as_ref(), b.text.inner()) => return Err(slow_down()),
                        Status::Untagged(b) if unavailable(b.code.as_ref(), b.text.inner()) => return Err(server_unavailable()),
                        _ => return Err(Error::Refused),
                    },
                    // Exchange takes the sign-in and then refuses everything: IMAP is off for this
                    // mailbox (the default for new Outlook.com accounts).
                    Event::StatusReceived { status: Status::Tagged(t) } if t.tag.inner() == "G" && t.body.text.inner().to_ascii_lowercase().contains("authenticated but not connected") => {
                        return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, "msImapRefused")));
                    }
                    // The mailbox is full (a copy, a move, a draft): asking again won't help.
                    Event::StatusReceived { status: Status::Tagged(t) } if t.tag.inner() == "G" && t.body.kind == StatusKind::No && mailbox_full(t.body.code.as_ref(), t.body.text.inner()) => {
                        return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Refused, "mailboxFull")));
                    }
                    Event::StatusReceived { status: Status::Tagged(t) } if t.tag.inner() == "G" => {
                        let word = match t.body.code.as_ref() {
                            Some(Code::Alert) => "ALERT".into(),
                            code => code_word(code).map(|w| String::from_utf8_lossy(w).into_owned()).unwrap_or_default(),
                        };
                        refusal = Some((word, t.body.text.inner().to_owned()));
                        return Err(Error::Refused);
                    }
                    Event::CommandSent { .. } => (),
                    _ => return Err(Error::Protocol),
                }
            }
        };
        let done = if download.is_some() { work.await } else { timeout(cmd_timeout(), work).await.map_err(|_| Error::Offline)? };
        self.refusal = refusal;
        self.answered = answered;
        self.clean = matches!(done, Ok(_) | Err(Error::Refused));
        done
    }
}

#[cfg(test)]
mod gmail_tests {
    use super::*;

    #[test]
    fn reads_all_gmail_fields_without_treating_label_contents_as_protocol() {
        let raw = b"* 8 FETCH (X-GM-LABELS (\\Inbox \"two words\" \"a\\\"b\" {7}\r\na) UID ) X-GM-THRID 18446744073709551615 FLAGS (\\Seen \\Flagged) UID 7 X-GM-MSGID 9223372036854775810)\r\n";
        let Some(m) = gmail_fetch(raw) else { panic!("Gmail FETCH not decoded") };
        assert_eq!((m.uid, m.message, m.thread), (7, 9223372036854775810, u64::MAX));
        assert_eq!(m.labels, [r"\Inbox", "two words", "a\"b", "a) UID "]);
        assert!(!m.unread && m.starred);
        assert!(gmail_fetch(b"* 1 FETCH (UID 7 X-GM-MSGID 1 FLAGS ())\r\n").is_none());
        assert_eq!(gmail_labels(b"()"), Some(vec![]));
    }

    #[test]
    fn classifies_throttle_and_unavailable_separately_from_auth_refusal() {
        let decode_code = |line: &[u8]| -> (Option<Code<'static>>, String) {
            let Ok((tail, imap_next::imap_types::response::Response::Status(Status::Tagged(t)))) =
                imap_codec::ResponseCodec::new().decode(line)
            else {
                panic!("expected tagged status");
            };
            assert!(tail.is_empty());
            (t.body.code.map(IntoStatic::into_static), t.body.text.inner().to_owned())
        };
        let (c, t) = decode_code(b"G NO [LIMIT] Busy\r\n");
        assert!(throttle(c.as_ref(), &t));
        let (c, t) = decode_code(b"G NO [THROTTLED] Slow down\r\n");
        assert!(throttle(c.as_ref(), &t));
        let (c, t) = decode_code(b"G NO Maximum number of connections from user+IP exceeded\r\n");
        assert!(throttle(c.as_ref(), &t));
        let (c, t) = decode_code(b"G NO Too many simultaneous connections\r\n");
        assert!(throttle(c.as_ref(), &t));
        let (c, t) = decode_code(b"G NO [AUTHENTICATIONFAILED] Invalid credentials\r\n");
        assert!(!throttle(c.as_ref(), &t) && !unavailable(c.as_ref(), &t));

        let (c, t) = decode_code(b"G NO [UNAVAILABLE] Temporary failure\r\n");
        assert!(unavailable(c.as_ref(), &t));
        let (c, t) = decode_code(b"G NO [SERVERBUG] Backend error\r\n");
        assert!(unavailable(c.as_ref(), &t));
        let (c, t) = decode_code(b"G NO [INUSE] Mailbox busy\r\n");
        assert!(unavailable(c.as_ref(), &t));
        let (c, t) = decode_code(b"G NO Server temporarily unavailable, please try again later\r\n");
        assert!(unavailable(c.as_ref(), &t));

        // While it listens for new mail: only a server that says nothing of the kind is just gone.
        assert!(!matches!(left(c.as_ref(), &t), Error::Offline));
        let (c, t) = decode_code(b"G NO Too many simultaneous connections\r\n");
        assert!(!matches!(left(c.as_ref(), &t), Error::Offline));
        assert!(!matches!(left(None, "Server shutting down."), Error::Offline));
        assert!(matches!(left(None, "Autologout; idle for too long"), Error::Offline));
    }

    #[test]
    fn repairs_bare_status_lines_without_masking_garbage() {
        assert!(matches!(repair_status(b"* BYE\r\n"), Some(Status::Bye(_))));
        assert!(matches!(repair_status(b"* BYE \r\n"), Some(Status::Bye(_))));
        assert!(matches!(
            repair_status(b"* BYE [UNAVAILABLE] \r\n"),
            Some(Status::Bye(b)) if unavailable(b.code.as_ref(), b.text.inner())
        ));
        assert!(matches!(
            repair_status(b"* OK\r\n"),
            Some(Status::Untagged(b)) if b.kind == StatusKind::Ok
        ));
        assert!(matches!(
            repair_status(b"G OK\r\n"),
            Some(Status::Tagged(t)) if t.tag.inner() == "G" && t.body.kind == StatusKind::Ok
        ));
        assert!(matches!(
            repair_status(b"G OK \r\n"),
            Some(Status::Tagged(t)) if t.tag.inner() == "G" && t.body.kind == StatusKind::Ok
        ));
        assert!(matches!(
            repair_status(b"A2 OK\r\n"),
            Some(Status::Tagged(t)) if t.tag.inner() == "A2" && t.body.kind == StatusKind::Ok
        ));
        assert!(matches!(
            repair_status(b"G NO\r\n"),
            Some(Status::Tagged(t)) if t.tag.inner() == "G" && t.body.kind == StatusKind::No
        ));
        assert!(matches!(
            repair_status(b"G BAD\r\n"),
            Some(Status::Tagged(t)) if t.tag.inner() == "G" && t.body.kind == StatusKind::Bad
        ));
        assert!(matches!(
            repair_status(b"G OK [READ-ONLY] \r\n"),
            Some(Status::Tagged(t)) if t.body.code == Some(Code::ReadOnly)
        ));
        assert!(repair_status(b"* SEARCH bad\r\n").is_none());
        assert!(repair_status(b"GARBAGE\r\n").is_none());
    }

    #[test]
    fn parses_empty_esearch_and_repaired_search_while_rejecting_corrupt_lines() {
        let uids = |d: Option<Data<'static>>| -> Option<Vec<u32>> {
            match d? {
                Data::Search(v, _) => Some(v.into_iter().map(|n| n.get()).collect()),
                _ => None,
            }
        };
        assert_eq!(uids(inventory_esearch(b"* ESEARCH\r\n")), Some(vec![]));
        assert_eq!(uids(inventory_esearch(b"* ESEARCH (TAG \"G\")\r\n")), Some(vec![]));
        assert_eq!(uids(inventory_esearch(b"* ESEARCH (TAG {1}\r\nG)\r\n")), Some(vec![]));
        assert_eq!(uids(inventory_esearch(b"* ESEARCH (TAG G)\r\n")), Some(vec![]));
        assert_eq!(uids(inventory_esearch(b"* ESEARCH (TAG \"G\") UID\r\n")), Some(vec![]));
        assert_eq!(uids(inventory_esearch(b"* ESEARCH (TAG \"G\") UID \r\n")), Some(vec![]));
        assert_eq!(
            uids(inventory_esearch(b"* ESEARCH (TAG \"G\") UID ALL 1:3,5\r\n")),
            Some(vec![1, 2, 3, 5])
        );
        assert!(inventory_esearch(b"* ESEARCH (TAG \"X\") UID ALL 1\r\n").is_none());
        assert!(inventory_esearch(b"* ESEARCH (TAG \"G\") ALL 1:3\r\n").is_none());
        assert!(inventory_esearch(b"* ESEARCH (TAG \"G\") UID MIN 1\r\n").is_none());

        assert_eq!(uids(esearch_uids(b"* ESEARCH\r\n")), Some(vec![]));
        assert_eq!(uids(esearch_uids(b"* ESEARCH (TAG \"G\")\r\n")), Some(vec![]));
        assert!(esearch_uids(b"* ESEARCH (TAG \"X\")\r\n").is_none());

        assert_eq!(uids(repaired_search(b"* SEARCH (MODSEQ 0)\r\n")), Some(vec![]));
        assert_eq!(uids(repaired_search(b"* SEARCH  1  2  3 \r\n")), Some(vec![1, 2, 3]));
        assert_eq!(uids(repaired_search(b"* SEARCH 4 9 (MODSEQ 0)\r\n")), Some(vec![4, 9]));
        assert!(repaired_search(b"* SEARCH 0\r\n").is_none());
        assert!(repaired_search(b"* SEARCH not-a-uid\r\n").is_none());
    }

    #[test]
    fn wire_handles_icloud_omitted_empty_search_multiline_bare_status_and_rejects_corrupt_search() -> std::result::Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let addr = listener.local_addr()?;
            let server = tokio::spawn(async move {
                let (sock, _) = listener.accept().await?;
                let mut r = BufReader::new(sock);
                let mut line = String::new();
                // 1. Inventory UID SEARCH with omitted * SEARCH (iCloud empty result)
                line.clear();
                r.read_line(&mut line).await?;
                assert!(line.starts_with("G UID SEARCH UID 144350"));
                r.get_mut()
                    .write_all(b"G OK SEARCH completed (took 1 ms)\r\n")
                    .await?;
                // 2. Ordinary search_uids (quick_plan style) with omitted * SEARCH and bare OK
                line.clear();
                r.read_line(&mut line).await?;
                assert!(line.starts_with("G UID SEARCH UID 144439:*"));
                r.get_mut().write_all(b"G OK\r\n").await?;
                // 3. Ordinary search_uids with multi-line * SEARCH + * SEARCH (MODSEQ 0)
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"* SEARCH 10 20\r\n* SEARCH 30\r\n* SEARCH (MODSEQ 0)\r\nG OK Completed\r\n")
                    .await?;
                // 4. Ordinary search_uids with empty ESEARCH (no UID token)
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"* ESEARCH (TAG \"G\")\r\nG OK Completed\r\n")
                    .await?;
                // 5. Malformed * SEARCH must still fail (never silently treated as empty)
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"* SEARCH garbage\r\nG OK Completed\r\n")
                    .await?;
                // 6. BAD [SERVERBUG] classifies as Unavailable, not Refused
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"G BAD [SERVERBUG] Backend error\r\n")
                    .await?;
                // 7. IDLE receives bare * OK keepalive then bare * BYE (iCloud style)
                line.clear();
                r.read_line(&mut line).await?;
                assert!(line.starts_with("I IDLE"));
                r.get_mut()
                    .write_all(b"+ idling\r\n* OK\r\n* BYE\r\n")
                    .await?;
                Ok::<_, std::io::Error>(())
            });

            let tcp = TcpStream::connect(addr).await?;
            let mut w = Wire {
                stream: Stream::insecure(tcp),
                client: Client::new(options(true, false)),
                reply_items: 100_000,
                _slot: None,
                refusal: None,
                gmail: false,
                clean: false, answered: false,
                caps: vec![],
                enabled: None,
                home: None,
            };

            assert_eq!(w.inventory("UID SEARCH UID 144350").await?.uids()?, Vec::<u32>::new());
            assert_eq!(w.search_uids("UID SEARCH UID 144439:*").await?, Vec::<u32>::new());
            assert_eq!(w.search_uids("UID SEARCH ALL").await?, vec![10, 20, 30]);
            assert_eq!(w.search_uids("UID SEARCH UNSEEN").await?, Vec::<u32>::new());
            assert!(matches!(
                w.inventory("UID SEARCH UID 1").await,
                Err(Error::Protocol)
            ));
            assert!(matches!(
                w.search_uids("UID SEARCH UID 1").await,
                Err(Error::Provider(p)) if p.kind == inbox_source::FailureKind::Unavailable
            ));
            assert!(matches!(
                w.idle(Duration::from_secs(5)).await,
                Err(Error::Offline)
            ));

            server.await??;
            Ok(())
        })
    }

    /// Each line as the provider's server says it; what is kept is only the reason.
    #[test]
    fn a_refused_password_keeps_the_reason_the_server_gave() {
        let why = |host: &str, code: &str, text: &str| match sign_in_refusal(host, code, text) {
            Error::Provider(p) if p.needs_person() => p.reason,
            Error::Authorization => "password",
            other => panic!("{other:?}"),
        };
        for (host, code, text, reason) in [
            ("imap.gmail.com", "AUTHENTICATIONFAILED", "Invalid credentials (Failure)", "password"),
            ("imap.gmail.com", "ALERT", "Application-specific password required: https://support.google.com/accounts/answer/185833 (Failure)", "appPasswordRequired"),
            ("imap.gmail.com", "ALERT", "Please log in via your web browser: https://support.google.com/mail/accounts/answer/78754 (Failure)", "webSignInRequired"),
            ("imap.gmail.com", "WEBALERT", "Web login required.", "webSignInRequired"),
            ("imap.gmail.com", "ALERT", "Your account is not enabled for IMAP use. Please visit your Gmail settings page and enable your account for IMAP access. (Failure)", "imapOff"),
            ("imap.gmail.com", "ALERT", "IMAP access is disabled for your domain. Please contact your domain administrator for questions about this feature. (Failure)", "imapOff"),
            ("outlook.office365.com", "", "LOGIN failed.", "passwordsBlocked"),
            ("imap-mail.outlook.com", "", "LOGIN failed.", "passwordsBlocked"),
            ("mail.school.example", "", "Basic authentication is disabled.", "passwordsBlocked"),
            ("imap.gmail.com", "ALERT", "IMAP access is not allowed for this account. (Failure)", "imapOff"),
            ("127.0.0.1", "", "no such user", "password"),
            ("mail.example.org", "", "Account is temporarily locked.", "accountLocked"),
            ("mail.example.org", "AUTHENTICATIONFAILED", "Too many failed login attempts.", "accountLocked"),
            ("imap.mail.me.com", "AUTHENTICATIONFAILED", "Authentication Failed", "password"),
            ("mail.example.org", "AUTHENTICATIONFAILED", "Authentication failed.", "password"),
            ("notoutlook.com", "", "LOGIN failed.", "password"),
        ] {
            assert_eq!(why(host, code, text), reason, "{host}: {text}");
        }
    }

    /// The same through a connection: LOGIN's own reply is what is read.
    #[test]
    fn a_login_refused_for_an_app_password_says_so() -> std::result::Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
            let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()])?.self_signed(&key)?;
            let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_single_cert(vec![CertificateDer::from(cert.der().to_vec())], rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der())?)?;
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let addr = listener.local_addr()?;
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await?;
                let mut r = BufReader::new(acceptor.accept(socket).await?);
                r.get_mut().write_all(b"* OK [CAPABILITY IMAP4rev1] ready\r\n").await?;
                let mut line = String::new();
                r.read_line(&mut line).await?;
                assert!(line.starts_with("G LOGIN"), "got: {line}");
                r.get_mut().write_all(b"G NO [ALERT] Application-specific password required: https://support.example/185833 (Failure)\r\n").await?;
                r.get_mut().flush().await?;
                // Held open until the client is done with it.
                let _closed = r.read_line(&mut line).await;
                Ok::<_, std::io::Error>(())
            });
            let cfg = Config { name: "t".into(), host: "127.0.0.1".into(), port: addr.port(), tls: crate::Tls::Implicit, user: "bea@mail.test".into(), test_ca: None, fixture: false, xoauth2: false, writes: false, at: vec![] };
            let got = Wire::connect(&cfg, "usual-password", false).await.err();
            assert!(matches!(&got, Some(Error::Provider(p)) if p.reason == "appPasswordRequired"), "got: {got:?}");
            server.await??;
            Ok(())
        })
    }

    /// "Too many login attempts" as the answer to a sign-in is a refusal: waited out, and then the person
    /// is asked. Too many connections isn't, there either: the password wasn't looked at. Anywhere else
    /// both ask for less.
    #[test]
    fn too_many_sign_ins_is_a_refusal_only_as_the_answer_to_one() -> std::result::Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        for words in ["Too many login attempts", "Too many logins, slow down"] {
            assert!(throttle(None, words) && !too_much(None, words), "{words}");
        }
        for words in ["Too many simultaneous connections", "Maximum number of connections exceeded", "Rate limit hit"] {
            assert!(throttle(None, words) && too_much(None, words), "{words}");
        }
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let addr = listener.local_addr()?;
            let answers = [
                "G NO Too many login attempts, please try again later\r\n",
                "* BYE Too many login attempts\r\n",
                "G NO [LIMIT] Too many simultaneous connections\r\n",
            ];
            let server = tokio::spawn(async move {
                for answer in answers {
                    let (socket, _) = listener.accept().await?;
                    let mut r = BufReader::new(socket);
                    let mut line = String::new();
                    r.read_line(&mut line).await?;
                    r.get_mut().write_all(answer.as_bytes()).await?;
                    r.get_mut().flush().await?;
                    let _closed = r.read_line(&mut line).await;
                }
                Ok::<_, std::io::Error>(())
            });
            let mut said = vec![];
            for _ in answers {
                let mut w = Wire {
                    stream: Stream::insecure(TcpStream::connect(addr).await?),
                    client: Client::new(options(true, false)),
                    reply_items: 100_000,
                    _slot: None,
                    refusal: None,
                    gmail: false,
                    clean: false, answered: false,
                    caps: vec![],
                    enabled: None,
                    home: None,
                };
                said.push(match w.command(CommandBody::login("bea@mail.test", "made-up")?).await {
                    Err(Error::Refused | Error::Authorization) => "refused",
                    Err(Error::Provider(p)) => p.reason,
                    other => return Err(format!("{:?}", other.err()).into()),
                });
            }
            assert_eq!(said, ["refused", "refused", "rateLimited"]);
            server.await??;
            Ok(())
        })
    }

    #[test]
    fn proton_bridge_loopback_tls_allows_loopback_and_rejects_public_hosts()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;

        assert!(crate::allow_loopback_self_signed("127.0.0.1", &[], false));
        assert!(crate::allow_loopback_self_signed("localhost", &[], false));
        assert!(crate::allow_loopback_self_signed("::1", &[], false));
        assert!(!crate::allow_loopback_self_signed("imap.example.com", &[], false));
        assert!(!crate::allow_loopback_self_signed("192.0.2.1", &[], false));
        assert!(!crate::allow_loopback_self_signed("127.0.0.1", &[], true));
        assert!(!crate::allow_loopback_self_signed(
            "127.0.0.1",
            &[std::net::SocketAddr::from(([192, 0, 2, 1], 1143))],
            false,
        ));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let key_pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
            let params = rcgen::CertificateParams::new(vec![
                "127.0.0.1".to_owned(),
                "localhost".to_owned(),
                "public.example".to_owned(),
            ])?;
            let cert = params.self_signed(&key_pair)?;
            let cert_der = CertificateDer::from(cert.der().to_vec());
            let key_der = rustls::pki_types::PrivateKeyDer::try_from(key_pair.serialize_der())?;
            let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![cert_der], key_der)?;
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));

            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let addr = listener.local_addr()?;

            // Spawn a mock Proton Mail Bridge STARTTLS server handling 3 connections:
            // 1) 127.0.0.1 (succeeds), 2) localhost (succeeds), 3) public.example pinned to loopback (must fail TLS).
            let server = tokio::spawn(async move {
                for i in 0..3 {
                    let (mut sock, _) = listener.accept().await?;
                    sock.write_all(b"* OK [CAPABILITY IMAP4rev1 STARTTLS] Proton Bridge ready\r\n")
                        .await?;
                    let mut r = BufReader::new(sock);
                    let mut line = String::new();
                    r.read_line(&mut line).await?;
                    let tag = line.split_whitespace().next().unwrap_or("A1").to_owned();
                    assert!(line.to_ascii_uppercase().contains("STARTTLS"), "got: {line}");
                    r.get_mut()
                        .write_all(format!("{tag} OK Begin TLS\r\n").as_bytes())
                        .await?;
                    let tcp = r.into_inner();
                    let tls = acceptor.accept(tcp).await;
                    if i == 2 {
                        // Public host must reject the self-signed certificate during handshake.
                        assert!(tls.is_err(), "public host should have rejected self-signed cert");
                        continue;
                    }
                    let mut tls = tls?;
                    let mut r = BufReader::new(&mut tls);
                    // Post-STARTTLS CAPABILITY, LOGIN, CAPABILITY
                    for _ in 0..3 {
                        line.clear();
                        let n = r.read_line(&mut line).await?;
                        if n == 0 {
                            break;
                        }
                        let tag = line.split_whitespace().next().unwrap_or("A").to_owned();
                        let upper = line.to_ascii_uppercase();
                        if upper.contains("CAPABILITY") {
                            r.get_mut()
                                .write_all(
                                    format!(
                                        "* CAPABILITY IMAP4rev1\r\n{tag} OK CAPABILITY completed\r\n"
                                    )
                                    .as_bytes(),
                                )
                                .await?;
                            r.get_mut().flush().await?;
                        } else if upper.contains("LOGIN") {
                            r.get_mut()
                                .write_all(format!("{tag} OK LOGIN completed\r\n").as_bytes())
                                .await?;
                            r.get_mut().flush().await?;
                        }
                    }
                }
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            });

            // 1. 127.0.0.1 with STARTTLS succeeds against self-signed cert
            let cfg_ip = Config {
                name: "proton-bridge-test".into(),
                host: "127.0.0.1".into(),
                port: addr.port(),
                tls: crate::Tls::Starttls,
                user: "user@bridge.example".into(),
                test_ca: None,
                fixture: false,
                xoauth2: false,
                writes: false,
                at: vec![],
            };
            let (_w, caps) = Wire::connect(&cfg_ip, "bridge-pass", false).await?;
            assert!(caps.iter().any(|c| c.eq_ignore_ascii_case("IMAP4rev1")));

            // 2. localhost with STARTTLS succeeds against self-signed cert
            let cfg_local = Config {
                host: "localhost".into(),
                ..cfg_ip.clone()
            };
            let (_w2, caps2) = Wire::connect(&cfg_local, "bridge-pass", false).await?;
            assert!(caps2.iter().any(|c| c.eq_ignore_ascii_case("IMAP4rev1")));

            // 3. Public host MUST strictly reject the exact same self-signed cert
            let cfg_public = Config {
                host: "public.example".into(),
                at: vec![addr],
                ..cfg_ip
            };
            let res = Wire::connect(&cfg_public, "bridge-pass", false).await;
            assert!(
                matches!(res, Err(Error::Tls)),
                "public host must fail with Error::Tls, got: {:?}",
                res.err()
            );

            server.await.map_err(|e| format!("join: {e}"))?.map_err(|e| format!("server: {e}"))?;
            Ok(())
        })
    }

    /// A server for sign-in tests. What a connection meets goes by its password: "cut" is dropped at
    /// the sign-in, "held" waits there until `release`, "no" is refused, anything else is taken. A
    /// token (XOAUTH2) is dropped. Once in, NOOP drops the connection. `quiet`: so many connections
    /// first go before a word, then as many before the sign-in.
    struct Signing {
        config: Config,
        held: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        _server: tokio::task::JoinHandle<()>,
    }
    async fn signing(user: &str, quiet: usize) -> std::result::Result<Signing, Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()])?.self_signed(&key)?;
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der())?)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let (held, release) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
        let (h, r) = (held.clone(), release.clone());
        let server = tokio::spawn(async move {
            let mut nth = 0;
            while let Ok((socket, _)) = listener.accept().await {
                nth += 1;
                if nth <= quiet {
                    continue;
                }
                let early = nth <= quiet * 2;
                let (acceptor, h, r) = (acceptor.clone(), h.clone(), r.clone());
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(socket).await else { return };
                    let mut stream = BufReader::new(tls);
                    let _hello = stream.get_mut().write_all(b"* OK ready\r\n").await;
                    let mut line = String::new();
                    while matches!(stream.read_line(&mut line).await, Ok(n) if n > 0) {
                        let asked = std::mem::take(&mut line);
                        let tag = asked.split_whitespace().next().unwrap_or("*").to_owned();
                        let end = match asked.split_whitespace().nth(1).unwrap_or_default() {
                            _ if early => return,
                            "NOOP" | "AUTHENTICATE" => return,
                            "LOGIN" if asked.contains("cut") => return,
                            "LOGIN" if asked.contains("held") => {
                                h.notify_one();
                                r.notified().await;
                                "OK done"
                            }
                            "LOGIN" if asked.contains("no") => "NO wrong",
                            _ => "OK done",
                        };
                        let _sent = stream.get_mut().write_all(format!("* CAPABILITY IMAP4rev1\r\n{tag} {end}\r\n").as_bytes()).await;
                        let _sent = stream.get_mut().flush().await;
                    }
                });
            }
        });
        let config = Config {
            name: "signing".into(),
            host: "127.0.0.1".into(),
            port,
            tls: crate::Tls::Implicit,
            user: user.into(),
            test_ca: None,
            fixture: false,
            xoauth2: false,
            writes: false,
            at: vec![],
        };
        Ok(Signing { config, held, release, _server: server })
    }
    fn said<T>(r: &Result<T>) -> &'static str {
        match r {
            Ok(_) => "in",
            Err(Error::Offline) => "away",
            Err(Error::Authorization) => "refused",
            Err(Error::Provider(p)) => p.reason,
            Err(_) => "something else",
        }
    }
    fn block_on(work: impl Future<Output = std::result::Result<(), Box<dyn std::error::Error>>>) -> std::result::Result<(), Box<dyn std::error::Error>> {
        tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(work)
    }

    /// A connection that goes as the password is sent isn't taken for a server that can't be
    /// reached: some servers answer a wrong password like that.
    #[test]
    fn a_sign_in_that_nobody_answers_is_told_from_a_server_that_is_away() -> std::result::Result<(), Box<dyn std::error::Error>> {
        block_on(async {
            let s = signing("told@mail.test", 1).await?;
            // Before a word, before the sign-in, at it, answered with no, taken, and at it again.
            for (password, end) in [("fine", "away"), ("fine", "away"), ("cut", SIGN_IN_CUT), ("no", "refused"), ("fine", "in"), ("cut", SIGN_IN_CUT)] {
                assert_eq!(said(&Wire::connect(&s.config, password, false).await), end, "{password}");
            }
            // A token that goes unanswered is the same as a password.
            let token = Config { xoauth2: true, ..s.config.clone() };
            assert_eq!(said(&Wire::connect(&token, "made-up", false).await), SIGN_IN_CUT);
            // Whoever doesn't decide about trying again hears what it always did.
            assert_eq!(said(&crate::Imap::connect(&s.config, "cut", vec![]).await), "away");
            assert_eq!(said(&crate::Imap::connect_telling(&s.config, "cut", vec![]).await), SIGN_IN_CUT);
            Ok(())
        })
    }
    /// Several connections for one user at once: what each says is about itself.
    #[test]
    fn a_sign_in_cut_beside_other_connections_is_still_told() -> std::result::Result<(), Box<dyn std::error::Error>> {
        block_on(async {
            let s = signing("beside@mail.test", 0).await?;
            for _ in 0..8 {
                let mut at_once = vec![];
                for password in ["cut", "fine", "cut"] {
                    let config = s.config.clone();
                    at_once.push(tokio::spawn(async move { said(&Wire::connect(&config, password, false).await) }));
                }
                let mut ends = vec![];
                for connection in at_once {
                    ends.push(connection.await?);
                }
                assert_eq!(ends, [SIGN_IN_CUT, "in", SIGN_IN_CUT]);
            }
            Ok(())
        })
    }
    /// The other way round: one that was in and goes is only gone, though another is at its sign-in.
    #[test]
    fn a_drop_beside_a_sign_in_under_way_is_only_a_drop() -> std::result::Result<(), Box<dyn std::error::Error>> {
        block_on(async {
            let s = signing("under-way@mail.test", 0).await?;
            let (mut inside, _) = Wire::connect(&s.config, "fine", false).await?;
            let config = s.config.clone();
            let other = tokio::spawn(async move { said(&Wire::connect(&config, "held", false).await) });
            s.held.notified().await;
            let gone = said(&inside.command(CommandBody::Noop).await);
            s.release.notify_one();
            assert_eq!([other.await?, gone], ["in", "away"]);
            Ok(())
        })
    }
    #[test]
    fn the_time_to_connect_runs_out_in_three_ways() {
        let words = |connected, signing_in| said::<()>(&Err(out_of_time(connected, signing_in)));
        assert_eq!([words(false, false), words(true, false), words(true, true)], ["away", "noAnswer", SIGN_IN_SILENT]);
        assert_eq!(said::<()>(&Err(plainly(out_of_time(true, true)))), "noAnswer");
        assert_eq!(said::<()>(&Err(plainly(at_sign_in(Error::Offline)))), "away");
        assert_eq!(said::<()>(&Err(at_sign_in(Error::Refused))), "something else");
    }

    #[test]
    fn parses_esearch_ranges_and_rejects_malformed_or_non_uid() {
        let ranges = |raw: &[u8]| -> Option<Vec<(u32, u32)>> {
            let mut r = parse_esearch_ranges(raw)?.ranges;
            coalesce_ranges(&mut r);
            Some(r)
        };
        assert_eq!(ranges(b"* ESEARCH\r\n"), Some(vec![]));
        assert_eq!(ranges(b"* ESEARCH (TAG \"G\")\r\n"), Some(vec![]));
        assert_eq!(ranges(b"* ESEARCH (TAG {1}\r\nG)\r\n"), Some(vec![]));
        assert_eq!(ranges(b"* ESEARCH (TAG G) UID\r\n"), Some(vec![]));
        assert_eq!(
            ranges(b"* ESEARCH (TAG \"G\") UID ALL 1:49999,50001:100000\r\n"),
            Some(vec![(1, 49_999), (50_001, 100_000)])
        );
        assert_eq!(
            ranges(b"* ESEARCH (TAG \"G\") UID ALL 10:5,1:4,11\r\n"),
            Some(vec![(1, 11)])
        );
        // Must reject missing UID (sequence numbers), wrong tag, zero, wildcard, PARTIAL, unknown keys.
        assert!(ranges(b"* ESEARCH (TAG \"G\") ALL 1:10\r\n").is_none());
        assert!(ranges(b"* ESEARCH (TAG \"X\") UID ALL 1:10\r\n").is_none());
        assert!(ranges(b"* ESEARCH (TAG \"G\") UID ALL 0:10\r\n").is_none());
        assert!(ranges(b"* ESEARCH (TAG \"G\") UID ALL 1:*\r\n").is_none());
        assert!(ranges(b"* ESEARCH (TAG \"G\") UID PARTIAL (1:10 1:10)\r\n").is_none());
        assert!(ranges(b"* ESEARCH (TAG \"G\") UID BOGUS 1\r\n").is_none());
    }

    #[test]
    fn wire_esearch_all_ranges_handles_pieces_empty_and_rejects_concurrent_or_bad()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let addr = listener.local_addr()?;
            let server = tokio::spawn(async move {
                let (sock, _) = listener.accept().await?;
                let mut r = BufReader::new(sock);
                let mut line = String::new();

                // 1. Multi-piece ESEARCH (out of order + adjacent)
                line.clear();
                r.read_line(&mut line).await?;
                assert_eq!(line, "G UID SEARCH RETURN (ALL) ALL\r\n");
                r.get_mut()
                    .write_all(
                        b"* ESEARCH (TAG \"G\") UID ALL 5001:10000\r\n\
                          * ESEARCH (TAG \"G\") UID ALL 1:4999\r\n\
                          G OK SEARCH completed\r\n",
                    )
                    .await?;

                // 2. Empty folder ESEARCH
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"* ESEARCH (TAG \"G\") UID\r\nG OK SEARCH completed\r\n")
                    .await?;

                // 3. Wrong COUNT in ESEARCH -> Protocol error
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"* ESEARCH (TAG \"G\") UID COUNT 5 ALL 1:4\r\nG OK SEARCH completed\r\n")
                    .await?;

                // 4. Concurrent EXISTS during ESEARCH -> Uncertain
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"* 11 EXISTS\r\n* ESEARCH (TAG \"G\") UID ALL 1:11\r\nG OK SEARCH completed\r\n")
                    .await?;

                // 5. Server refuses RETURN (ALL) with NO -> Refused
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"G NO RETURN (ALL) unsupported\r\n")
                    .await?;

                // 6. Missing UID marker -> drained to tagged end -> Unusable
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"* ESEARCH (TAG \"G\") ALL 1:5\r\nG OK SEARCH completed\r\n")
                    .await?;

                // 7. Tagged NO [LIMIT] and NO [UNAVAILABLE] -> Unusable (wire stays in sync)
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"G NO [LIMIT] too many results\r\n")
                    .await?;
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"G NO [UNAVAILABLE] try again later\r\n")
                    .await?;

                // 8. Plain `* SEARCH` answer to UID SEARCH RETURN (ALL) ALL -> Ranges
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"* SEARCH 1 2 3 4 6 7 8\r\nG OK SEARCH completed\r\n")
                    .await?;

                // 9. Follow-up NOOP confirms wire stayed synchronized after every non-Reconnect outcome
                line.clear();
                r.read_line(&mut line).await?;
                assert_eq!(line, "G NOOP\r\n");
                r.get_mut().write_all(b"G OK NOOP completed\r\n").await?;

                // 10. Unframed garbage (no `* `) mid-stream -> Reconnect
                line.clear();
                r.read_line(&mut line).await?;
                r.get_mut()
                    .write_all(b"NOT_IMAP_AT_ALL\r\nG OK SEARCH completed\r\n")
                    .await?;

                Ok::<_, std::io::Error>(())
            });

            let tcp = TcpStream::connect(addr).await?;
            let mut w = Wire {
                stream: Stream::insecure(tcp),
                client: Client::new(options(true, false)),
                reply_items: 100_000,
                _slot: None,
                refusal: None,
                gmail: false,
                clean: false, answered: false,
                caps: vec![],
                enabled: None,
                home: None,
            };

            assert_eq!(w.esearch_all_ranges().await, EsearchAll::Ranges(vec![(1, 4999), (5001, 10000)]));
            assert_eq!(w.esearch_all_ranges().await, EsearchAll::Ranges(vec![]));
            assert_eq!(w.esearch_all_ranges().await, EsearchAll::Unusable);
            assert_eq!(w.esearch_all_ranges().await, EsearchAll::Moved);
            assert_eq!(w.esearch_all_ranges().await, EsearchAll::Unusable);
            assert_eq!(w.esearch_all_ranges().await, EsearchAll::Unusable);
            assert_eq!(w.esearch_all_ranges().await, EsearchAll::Unusable);
            assert_eq!(w.esearch_all_ranges().await, EsearchAll::Unusable);
            assert_eq!(w.esearch_all_ranges().await, EsearchAll::Ranges(vec![(1, 4), (6, 8)]));
            w.command(CommandBody::Noop).await?;
            assert_eq!(w.esearch_all_ranges().await, EsearchAll::Reconnect);

            server.await??;
            Ok(())
        })
    }
}
