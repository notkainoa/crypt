//! EXAMINE for reads; explicitly authorized fixture sessions may use targeted writes. A wire UID is meaningful only inside a folder generation.
pub use inbox_api::provider::Tls;
/// Round 13: how an account's servers behave (inboxctl provider-facts), read without changing anything.
pub mod facts;
mod heads;
mod mime;
pub mod sent_draft;
mod gmail;
/// Round 12: a message's calendar parts, for invitations.
pub use mime::calendar_parts;
pub mod secrets;
pub mod smtp;
pub mod same;
mod wire;
pub use wire::{SIGN_IN_CUT, SIGN_IN_SILENT, tls_problem};
tokio::task_local! { pub static INVENTORY_READ: Option<std::sync::Arc<dyn s::download::Download>>; }
tokio::task_local! { pub static HISTORY: std::sync::Arc<s::download::Progress>; }
/// Closes the connections no one is using (a sleep, another network).
pub fn let_go() {
    wire::let_go();
}
/// Closes an account's, once it is removed.
pub fn let_go_of(host: &str, port: u16, user: &str) {
    wire::let_go_of(host, port, user);
}
fn stage(name: &'static str, position: Option<(usize, usize)>) {
    let _observed = HISTORY.try_with(|p| p.stage(name, position));
}
mod write;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use imap_next::imap_types::{
    fetch::{MessageDataItem as Item, Section},
    sequence::SequenceSet,
    mailbox::Mailbox,
    response::Data,
};
use inbox_source as s;
pub use s::SourceError as Error;
use std::{
    collections::{BTreeMap, VecDeque},
    net::IpAddr,
    path::PathBuf,
};
use tokio::sync::Mutex;
type Result<T> = std::result::Result<T, Error>;
fn b64(s: &str) -> String {
    URL_SAFE_NO_PAD.encode(s)
}
pub fn loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Whether a connection may accept a local Bridge's self-signed TLS certificate:
/// strictly limited to explicit loopback hosts (127.0.0.1 / ::1 / localhost) with
/// no non-loopback pinned addresses, and never enabled for public hosts or test
/// fixtures that verify against a test CA.
pub fn allow_loopback_self_signed(host: &str, at: &[std::net::SocketAddr], fixture: bool) -> bool {
    !fixture && loopback(host) && at.iter().all(|addr| addr.ip().is_loopback())
}
#[derive(Clone)]
pub struct Config {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub tls: Tls,
    pub user: String,
    pub test_ca: Option<PathBuf>,
    pub fixture: bool,
    /// Round 12: the password is an OAuth access token, used with SASL XOAUTH2 (Microsoft).
    pub xoauth2: bool,
    /// Round 12: the person let Inbox change mail here (a write policy); a test profile's
    /// loopback server may be written to as before.
    pub writes: bool,
    /// The addresses to connect to, checked by whoever looked the host up (a server another device
    /// named: public ones only). Empty: the host's own, looked up as it connects.
    pub at: Vec<std::net::SocketAddr>,
}
pub type Known = Vec<s::ImapKnown>;
struct Folder {
    name: String,
    /// The name people read: modified UTF-7 decoded, the hierarchy delimiter shown as "/".
    display: String,
    role: s::Role,
    /// Gmail’s All Mail UID namespace; its displayed Archive membership is derived from labels.
    all_mail: bool,
}
/// RFC 3501 modified UTF-7 ("&AOk-" for "é"), with the server's hierarchy delimiter turned
/// into "/" so nested folders read like nested labels. Undecodable runs stay as they were.
fn folder_display(name: &str, delimiter: Option<char>) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let Some(end) = tail.find('-') else {
            out.push_str(&rest[at..]);
            rest = "";
            break;
        };
        if end == 0 {
            out.push('&');
        } else {
            let b64 = tail[..end].replace(',', "/");
            let mut bits = 0u32;
            let mut n = 0;
            let mut units = vec![];
            let mut ok = true;
            for c in b64.bytes() {
                let v = match c {
                    b'A'..=b'Z' => c - b'A',
                    b'a'..=b'z' => c - b'a' + 26,
                    b'0'..=b'9' => c - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => {
                        ok = false;
                        break;
                    }
                };
                bits = (bits << 6) | u32::from(v);
                n += 6;
                if n >= 16 {
                    n -= 16;
                    units.push(((bits >> n) & 0xFFFF) as u16);
                }
            }
            match String::from_utf16(&units) {
                Ok(v) if ok => out.push_str(&v),
                _ => out.push_str(&rest[at..at + 2 + end]),
            }
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    match delimiter {
        // A "/" that is part of a name ("Projects/Alpha" where the separator is ".") is shown
        // as "∕" (U+2215), so it isn't read as nesting; the server name is kept for commands.
        Some(d) if d != '/' => out.replace('/', "\u{2215}").replace(d, "/"),
        _ => out,
    }
}
fn reply_problem(stage: &'static str, kind: &'static str) -> s::ProviderFailure {
    let place = s::ProviderFailure::shape(&format!("{stage}: {kind}")).domain;
    s::ProviderFailure { domain: place, ..s::ProviderFailure::local(s::FailureKind::InvalidResponse, "invalidResponse") }
}
fn at_stage(e: Error, stage: &'static str, kind: &'static str) -> Error {
    match e {
        Error::Protocol => Error::Provider(reply_problem(stage, kind)),
        other => other,
    }
}
fn uid_set(uids: &[u32]) -> String {
    uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}
fn has_header(items: &[Item<'_>]) -> bool {
    items.iter().any(|i| matches!(i, Item::BodyExt { section: Some(Section::Header(None)), origin: None | Some(0), data } if data.0.is_some()))
}
/// How many of a large folder's last messages are read first when dates don't tell them apart.
const FIRST: u32 = 256;
/// A time as IMAP writes it (whole seconds, UTC).
fn internal_date(ms: i64) -> Option<imap_next::imap_types::datetime::DateTime> {
    chrono::DateTime::from_timestamp(ms.div_euclid(1000), 0).and_then(|t| t.fixed_offset().try_into().ok())
}
const METADATA: &str = "UID FLAGS INTERNALDATE RFC822.SIZE BODYSTRUCTURE BODY.PEEK[HEADER]<0.262145>";
struct Plan {
    incomplete: Option<s::ProviderFailure>,
    stream: String,
    generation: u32,
    high: u32,
    /// The folder's HIGHESTMODSEQ when this plan was made (CONDSTORE), for the next checkpoint.
    modseq: Option<u64>,
    missing: VecDeque<u32>,
    corrections: VecDeque<s::Change>,
}
enum QuickStep {
    Plan(Plan),
    Fallback,
    /// ESEARCH completed cleanly to its tagged end, but the mailbox moved since EXAMINE:
    /// re-EXAMINE once on the same connection and retry `quick_plan_once`.
    RetryExamine,
    /// ESEARCH did not reach its tagged end cleanly (BYE, cut, timeout, framing error):
    /// open a fresh connection and go straight to the old way without asking ESEARCH again.
    ReconnectFallback,
}
// Legacy generation:high:next remains valid. The optional suffix records the
// flags snapshot watermark and last verified UID (MAX = finished).
#[derive(Clone, Copy)]
struct Cursor { generation: u32, high: u32, next: u32, watermark: u64, after: u32 }
impl Cursor {
    fn parse(token: &str) -> Result<Self> {
        let mut parts = token.split(':');
        let mut number = || parts.next().and_then(|v| v.parse::<u32>().ok()).ok_or(Error::InvalidCheckpoint);
        let (generation, high, next) = (number()?, number()?, number()?);
        if next > high { return Err(Error::InvalidCheckpoint) }
        let (watermark, after) = match parts.next() {
            None => (0, 0),
            Some("f") => {
                let watermark = parts.next().and_then(|v| v.parse().ok()).ok_or(Error::InvalidCheckpoint)?;
                let after = parts.next().and_then(|v| v.parse().ok()).ok_or(Error::InvalidCheckpoint)?;
                if parts.next().is_some() { return Err(Error::InvalidCheckpoint) }
                (watermark, after)
            }
            _ => return Err(Error::InvalidCheckpoint),
        };
        Ok(Self { generation, high, next, watermark, after })
    }
    fn token(self) -> String {
        format!("{}:{}:{}:f:{}:{}", self.generation, self.high, self.next, self.watermark, self.after)
    }
}
struct State {
    wire: wire::Lease,
    plan: Option<Plan>,
    recent: Option<(String, u32, Vec<u32>)>,
    flag_scope: Option<(String, u32)>,
    flag_uids: Vec<u32>,
    observed_totals: BTreeMap<String, usize>,
    /// Number of headers in this plan, including ones not yet committed.
    planned_headers: usize,
    gmail_seen: std::collections::HashSet<u64>,
}
pub struct Imap {
    writes: bool,
    /// A test profile's loopback server.
    test: bool,
    /// Whose word on who sent a message is believed here (`mime::authserv`).
    authserv: Option<String>,
    /// The server's host name as configured (round 11: a test server's own results).
    host: String,
    account: String,
    identity: String,
    caps: Vec<String>,
    /// QRESYNC enabled on this connection (round 10): an expunge is named by VANISHED, not
    /// found by reading the folder whole.
    qresync: bool,
    folders: BTreeMap<String, Folder>,
    known: BTreeMap<String, BTreeMap<String, (bool, bool)>>,
    gmail_locations: BTreeMap<String,String>,
    state: Mutex<State>,
    /// Round 12: how to connect again when one message's answer leaves the connection unusable
    /// (a literal that lies about its size, a cut reply): the settings and the password.
    cfg: Config,
    pw: zeroize::Zeroizing<String>,
    preview: bool,
}
/// Where a folder stands on the server, as EXAMINE says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stand {
    pub generation: u32,
    /// The UID the next message gets.
    pub next: Option<u32>,
    pub modseq: Option<u64>,
}
impl Stand {
    /// Something has happened there since a round's checkpoint ("generation:high" or
    /// "generation:high:modseq"). Unsure is no: the next round looks anyway.
    fn newer_than(&self, seen: &s::Progress) -> bool {
        let Some(checkpoint) = seen.checkpoint.as_deref().filter(|_| seen.continuation.is_none()) else { return false };
        let mut parts = checkpoint.split(':');
        let (Some(Ok(generation)), Some(Ok(high))) = (parts.next().map(str::parse::<u32>), parts.next().map(str::parse::<u32>)) else { return false };
        let then = parts.next().and_then(|m| m.parse::<u64>().ok());
        self.generation != 0
            && (self.generation != generation || self.next.is_some_and(|n| n > high.saturating_add(1)) || self.modseq.zip(then).is_some_and(|(now, then)| now > then))
    }
}
impl Imap {
    pub async fn connect(c: &Config, pw: &str, known: Known) -> Result<Self> {
        Self::session(c, pw, known, false).await.map_err(wire::plainly)
    }
    /// The same, telling a connection that went once the sign-in was sent (SIGN_IN_CUT,
    /// SIGN_IN_SILENT) from a server that can't be reached: for whoever decides when to try again.
    pub async fn connect_telling(c: &Config, pw: &str, known: Known) -> Result<Self> {
        Self::session(c, pw, known, false).await
    }
    pub async fn preview_session(c: &Config, pw: &str) -> Result<Self> {
        Self::session(c, pw, vec![], true).await.map_err(wire::plainly)
    }
    /// Preserve all visible labels, including special-use names in localized namespaces.
    async fn list_folders(wire: &mut wire::Wire, account: &str, caps: &[String]) -> Result<BTreeMap<String, Folder>> {
        let gmail = caps.iter().any(|c| c.eq_ignore_ascii_case("X-GM-EXT-1"));
        let mut folders = BTreeMap::new();
        let list = wire.query("LIST \"\" \"*\"").await?;
        for d in list.data {
            if let Data::List { mailbox, items, delimiter } = d {
                let attrs = items
                    .iter()
                    .map(|v| v.to_string().to_ascii_lowercase())
                    .collect::<Vec<_>>();
                if attrs.iter().any(|v| v == "\\noselect" || v == "\\nonexistent") {
                    continue;
                }
                let name = match mailbox {
                    Mailbox::Inbox => "INBOX".into(),
                    // A name in neither UTF-7 nor UTF-8 can't be sent back as it came: that folder
                    // is left out, and the account goes on without it.
                    Mailbox::Other(v) => match String::from_utf8(v.as_ref().to_vec()) {
                        Ok(name) => name,
                        Err(_) => continue,
                    },
                };
                let role = if name.eq_ignore_ascii_case("INBOX") {
                    s::Role::Inbox
                } else if attrs.iter().any(|v| v == "\\trash") {
                    s::Role::Trash
                } else if attrs.iter().any(|v| v == "\\archive") {
                    s::Role::Archive
                } else if attrs.iter().any(|v| v == "\\all") {
                    s::Role::All
                } else if attrs.iter().any(|v| v == "\\junk") {
                    s::Role::Junk
                } else if attrs.iter().any(|v| v == "\\sent") {
                    s::Role::Sent
                } else if attrs.iter().any(|v| v == "\\drafts") {
                    s::Role::Drafts
                } else if attrs.iter().any(|v| v == "\\flagged") {
                    s::Role::Flagged
                } else if attrs.iter().any(|v| v == "\\important") {
                    s::Role::Important
                } else {
                    s::Role::Custom
                };
                let all_mail = gmail && role == s::Role::All;
                let role = if all_mail { s::Role::Archive } else { role };
                let display = folder_display(&name, delimiter.map(|d| d.inner()));
                folders.insert(
                    format!("{account}:box:{}", b64(&name)),
                    Folder { name, display, role, all_mail },
                );
            }
        }
        // Every account has an INBOX (RFC 3501 5.1), listed or not.
        folders.entry(format!("{account}:box:{}", b64("INBOX"))).or_insert_with(|| Folder { name: "INBOX".into(), display: "INBOX".into(), role: s::Role::Inbox, all_mail: false });
        Ok(folders)
    }
    /// The folders that had mail here and aren't in the server's list now: listed again, then
    /// asked for by name. A list that came up short once must not read as those folders deleted,
    /// and their mail with them. Only what the server refuses to open is gone.
    async fn find_unlisted(wire: &mut wire::Wire, account: &str, caps: &[String], folders: &mut BTreeMap<String, Folder>, known: &Known) -> Result<()> {
        let prefix = format!("{account}:box:");
        let unlisted = |folders: &BTreeMap<String, Folder>| known.iter().filter(|k| k.0.starts_with(&prefix) && !folders.contains_key(&k.0)).map(|k| k.0.clone()).collect::<std::collections::BTreeSet<_>>();
        if unlisted(folders).is_empty() {
            return Ok(());
        }
        for (key, folder) in Self::list_folders(wire, account, caps).await? {
            folders.entry(key).or_insert(folder);
        }
        for key in unlisted(folders) {
            let Some(name) = key.strip_prefix(&prefix).and_then(|v| URL_SAFE_NO_PAD.decode(v).ok()).and_then(|v| String::from_utf8(v).ok()) else { continue };
            match wire.examine(&name).await {
                Ok(_) => {
                    let display = folder_display(&name, None);
                    // (System: what it is wasn't said; the engine keeps what it knows of it.)
                    folders.insert(key, Folder { name, display, role: s::Role::System, all_mail: false });
                }
                Err(Error::Refused) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    async fn session(c: &Config, pw: &str, known: Known, preview: bool) -> Result<Self> {
        let (mut wire, caps) = wire::Wire::connect(c, pw, preview).await?;
        stage("IMAP LIST", None);
        let mut folders = Self::list_folders(&mut wire, &c.name, &caps).await.map_err(|e| at_stage(e, "IMAP LIST", "mailbox"))?;
        Self::find_unlisted(&mut wire, &c.name, &caps, &mut folders, &known).await.map_err(|e| at_stage(e, "IMAP LIST", "mailbox"))?;
        // CONDSTORE (round 9): enabled so EXAMINE says HIGHESTMODSEQ; a folder whose modseq and
        // count haven't moved is then not read again at all.
        let mut qresync = false;
        if caps.iter().any(|v| v == "CONDSTORE" || v == "QRESYNC") && caps.iter().any(|v| v == "ENABLE") {
            qresync = wire.enable_condstore(caps.iter().any(|v| v == "QRESYNC")).await?;
        }
        let mut by_folder: BTreeMap<String, BTreeMap<_, _>> = BTreeMap::new();
        let mut gmail_locations = BTreeMap::new();
        let mut gmail_seen = std::collections::HashSet::new();
        for (stream, id, u, f, canonical) in known {
            if let Some(entry) = canonical {
                if let Some(n) = entry.rsplit(':').next().and_then(|n| n.parse().ok()) { gmail_seen.insert(n); }
                gmail_locations.insert(id.clone(),entry);
            }
            by_folder.entry(stream).or_default().insert(id, (u, f));
        }
        Ok(Self {
            writes: c.writes || (c.fixture && loopback(&c.host)),
            test: c.fixture && loopback(&c.host),
            authserv: mime::authserv(&c.host),
            host: c.host.clone(),
            account: c.name.clone(),
            identity: c.user.clone(),
            folders,
            caps,
            qresync,
            known: by_folder,
            gmail_locations,
            state: Mutex::new(State { wire, plan: None, recent: None, flag_scope: None, flag_uids: vec![], observed_totals: BTreeMap::new(), planned_headers: 0, gmail_seen }),
            cfg: c.clone(),
            pw: zeroize::Zeroizing::new(pw.to_owned()),
            preview,
        })
    }
    /// Round 12: a new connection in place of one an answer left unusable, the folder examined
    /// again (its UIDVALIDITY must not have moved).
    async fn reconnect(&self, state: &mut State, folder: &str, generation: u32) -> Result<()> {
        self.reconnect_state(state, folder, generation).await?;
        Ok(())
    }
    async fn reconnect_state(&self, state: &mut State, folder: &str, generation: u32) -> Result<(u32, Option<u64>)> {
        self.replace_wire(state).await?;
        let (g, exists, modseq) = state.wire.examine_state(folder).await.map_err(|e| at_stage(e, "IMAP EXAMINE", "mailbox state"))?;
        if g != generation {
            return Err(Error::InvalidCheckpoint);
        }
        Ok((exists, modseq))
    }
    /// Bounded retry for transient unreadable responses on an inventory UID SEARCH.
    async fn search_inventory_once(&self, state: &mut State, folder: &str, generation: u32, query: &str) -> Result<Vec<u32>> {
        match state.wire.inventory(query).await.and_then(wire::Reply::uids) {
            Ok(uids) => Ok(uids),
            Err(e) if s::unreadable(&e).is_some() => {
                self.reconnect(state, folder, generation).await?;
                state.wire.inventory(query).await?.uids()
            }
            Err(e) => Err(e),
        }
    }
    async fn replace_wire(&self, state: &mut State) -> Result<()> {
        // (This password was taken a moment ago: a connection that goes now is only gone.)
        let (wire, caps) = wire::Wire::connect(&self.cfg, &self.pw, self.preview).await.map_err(wire::plainly)?;
        state.wire = wire;
        if self.qresync || (caps.iter().any(|v| v == "CONDSTORE" || v == "QRESYNC") && caps.iter().any(|v| v == "ENABLE")) {
            state.wire.enable_condstore(caps.iter().any(|v| v == "QRESYNC")).await?;
        }
        Ok(())
    }
    pub async fn part_inventory(&self, key: &str) -> Result<Vec<s::Part>> {
        let mut st = self.state.lock().await;
        let (_, f, g, uid) = self.resolve(&mut st.wire, key).await?;

        if st.wire.examine(&f.name).await?.0 != g {
            return Err(Error::InvalidCheckpoint);
        }
        for d in st
            .wire
            .query(&format!("UID FETCH {uid} (UID BODYSTRUCTURE)"))
            .await?
            .data
        {
            if let Data::Fetch { items, .. } = d
                && items
                    .as_ref()
                    .iter()
                    .any(|i| matches!(i,Item::Uid(n) if n.get()==uid))
                && let Some(b) = items.as_ref().iter().find_map(|i| {
                    if let Item::BodyStructure(b) = i {
                        Some(b)
                    } else {
                        None
                    }
                }) {
                    let mut out = vec![];
                    mime::parts(b, "", &mut out)?;
                    return Ok(out);
                }
        }
        Err(Error::Gone)
    }
    pub async fn validate_sent(&self, box_id: &str, append: bool) -> Result<()> {
        let f = self.folders.get(box_id).ok_or(Error::Gone)?;
        let mut st = self.state.lock().await;
        if append {
            use imap_next::imap_types::{command::CommandBody, response::Code};
            let r = st
                .wire
                .command(CommandBody::select(f.name.clone()).map_err(|_| Error::Protocol)?)
                .await?;
            if !r.codes.contains(&Code::ReadWrite) || r.codes.contains(&Code::ReadOnly) {
                return Err(Error::Refused);
            }
        } else {
            st.wire.examine(&f.name).await?;
        }
        Ok(())
    }
    /// Files a sent message's copy, dated `sent_ms`, when it went. Undated, the server would date it
    /// now: filed late (the connection was lost, the app was closed), it would come after an answer
    /// that is already here, and the conversation would seem to have had the person's word last.
    pub async fn append_sent(&self, box_id: &str, raw: &[u8], sent_ms: Option<i64>) -> Result<()> {
        use imap_next::imap_types::{command::CommandBody, flag::Flag};
        let f = self.folders.get(box_id).ok_or(Error::Gone)?;
        self.check_append(raw.len())?;
        let cmd = CommandBody::append(f.name.clone(), vec![Flag::Seen], sent_ms.and_then(internal_date), raw.to_vec())
            .map_err(|_| Error::Protocol)?;
        self.state.lock().await.wire.command(cmd).await?;
        Ok(())
    }
    /// Search the newest sequence positions, not a window of possibly sparse UIDs.
    /// An incomplete or partial miss is never permission to append another copy.
    async fn recent_message_ids(wire: &mut wire::Wire, exists: u32, mid: &str, cause: Error) -> Result<Vec<u32>> {
        if exists == 0 { return Ok(vec![]); }
        let start = exists.saturating_sub(49).max(1);
        let cmd = format!("FETCH {start}:{exists} (UID BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])");
        let reply = match wire.query(&cmd).await {
            Ok(r) if r.skipped == 0 => r,
            Ok(_) | Err(Error::Refused | Error::Protocol) => return Err(cause),
            Err(e) => return Err(e),
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut hits = std::collections::BTreeSet::new();
        for d in reply.data {
            let Data::Fetch { seq, items } = d else {
                if matches!(d, Data::Expunge(_) | Data::Exists(_)) { return Err(cause); }
                continue;
            };
            if !(start..=exists).contains(&seq.get()) { continue; }
            let uid = items.as_ref().iter().find_map(|i| if let Item::Uid(n) = i { Some(n.get()) } else { None });
            let header = items.as_ref().iter().find_map(|i| match i {
                Item::BodyExt { section: Some(Section::HeaderFields(None, names)), data, .. }
                    if names.as_ref().len() == 1 && names.as_ref()[0].as_ref().eq_ignore_ascii_case(b"Message-ID") => data.0.as_ref(),
                _ => None,
            });
            if let (Some(uid), Some(bytes)) = (uid, header) {
                seen.insert(seq.get());
                if s::header_fields(bytes.as_ref()).iter().any(|(name, value)| name.eq_ignore_ascii_case("Message-ID") && inbox_mail::bare_id(value.trim()) == Some(mid)) {
                    hits.insert(uid);
                }
            }
        }
        if seen.len() != (exists-start+1) as usize || hits.is_empty() && start > 1 { return Err(cause); }
        Ok(hits.into_iter().collect())
    }
    /// Ends the connection, where a test's made-up server waits for that.
    #[cfg(test)]
    async fn logout(&self) {
        self.state.lock().await.wire.logout().await;
    }
    /// Wait in IDLE on the inbox (a connection of its own) until the server reports a change,
    /// renewing IDLE on the same connection every `renew` (servers and NATs drop quiet IDLEs
    /// well under 30 minutes; renewing in-place avoids tearing down and re-logging in).
    /// Unsupported without the IDLE capability.
    ///
    /// A server only reports what happens from here on. What came since the last round looked
    /// (`seen`, of the inbox as `inbox_key` names it) is told by where the inbox stands as this
    /// begins: then it returns at once, with that. Not for the same stand twice (`told`), so that
    /// a server whose numbers never meet the round's isn't asked round after round.
    pub async fn idle_inbox(&self, renew: std::time::Duration, seen: &s::Progress, told: Option<Stand>) -> Result<Option<Stand>> {
        if !self.caps.iter().any(|c| c.eq_ignore_ascii_case("IDLE")) {
            return Err(Error::Unsupported);
        }
        let inbox = self.folders.values().find(|f| f.role == s::Role::Inbox).ok_or(Error::Unsupported)?;
        let mut st = self.state.lock().await;
        let stand = st.wire.examine_stand(&inbox.name).await?;
        if stand.newer_than(seen) && told != Some(stand) {
            return Ok(Some(stand));
        }
        loop {
            if st.wire.idle(renew).await? {
                return Ok(None);
            }
        }
    }
    /// The inbox, as the store names it.
    pub fn inbox_key(&self) -> Option<&str> {
        self.folders.iter().find(|(_, f)| f.role == s::Role::Inbox).map(|(k, _)| k.as_str())
    }
    pub fn capabilities(&self) -> &[String] {
        &self.caps
    }
    pub async fn snippet(&self, entry: &str, part: &str) -> Result<String> {
        let wire = self.section(entry, part, 4096, true).await?;
        mime::prefix(part, &wire)
    }
    /// Previews of several messages (entry, part) in as few round trips as can be: one UID FETCH
    /// for each folder's messages whose text is the same part (most are "1"), each answer read as
    /// `snippet` reads its own. Any it can't have that way (the fetch refused, a part missing
    /// from the answer) is read alone, as `snippet` does. Once the connection is gone, the rest
    /// fail with it at once (each read would wait its own timeout).
    pub async fn snippets(&self, items: &[(String, String)]) -> Vec<Result<String>> {
        // The connection went (or its TLS): an error of the same kind for each left.
        fn lost(e: &Error) -> Option<fn() -> Error> {
            match e {
                Error::Offline => Some(|| Error::Offline),
                Error::Tls => Some(|| Error::Tls),
                Error::Provider(p) if matches!(p.kind, s::FailureKind::Unavailable) => Some(|| Error::Offline),
                _ => None,
            }
        }
        let mut out: Vec<Option<Result<String>>> = items.iter().map(|_| None).collect();
        let mut groups: BTreeMap<(String, u32, String), Vec<(usize, u32)>> = BTreeMap::new();
        for (i, (entry, part)) in items.iter().enumerate() {
            let (Ok((folder, generation, uid)), Some(section)) = (self.locate(entry), part.split(':').next()) else { continue };
            groups.entry((folder.name.clone(), generation, section.to_owned())).or_default().push((i, uid));
        }
        for ((folder, generation, section), members) in groups {
            let Ok(nums) = section.split('.').map(str::parse::<std::num::NonZeroU32>).collect::<std::result::Result<Vec<_>, _>>() else { continue };
            if members.len() < 2 || nums.is_empty() || nums.len() > 32 {
                continue;
            }
            let read: Result<BTreeMap<u32, Vec<u8>>> = async {
                let mut st = self.state.lock().await;
                if st.wire.examine(&folder).await?.0 != generation {
                    return Err(Error::InvalidCheckpoint);
                }
                let set = members.iter().map(|(_, u)| u.to_string()).collect::<Vec<_>>().join(",");
                let reply = st.wire.query(&format!("UID FETCH {set} (UID BODY.PEEK[{section}]<0.4096>)")).await?;
                let mut by = BTreeMap::new();
                for d in reply.data {
                    let Data::Fetch { items, .. } = d else { continue };
                    let uid = items.as_ref().iter().find_map(|i| if let Item::Uid(n) = i { Some(n.get()) } else { None });
                    for i in items.into_inner() {
                        if let Item::BodyExt { section: Some(Section::Part(n)), data, origin } = i
                            && n.0.as_ref() == nums
                            && origin == Some(0)
                            && let (Some(u), Some(raw)) = (uid, data.into_option())
                            && raw.len() <= 4096
                        {
                            by.insert(u, raw.as_ref().to_vec());
                        }
                    }
                }
                Ok(by)
            }
            .await;
            match read {
                Ok(by) => {
                    for (i, uid) in members {
                        if let Some(wire) = by.get(&uid) {
                            out[i] = Some(mime::prefix(&items[i].1, wire));
                        }
                    }
                }
                Err(e) => {
                    if let Some(again) = lost(&e) {
                        return out.into_iter().map(|got| got.unwrap_or_else(|| Err(again()))).collect();
                    }
                }
            }
        }
        let mut done = Vec::with_capacity(items.len());
        let mut gone: Option<fn() -> Error> = None;
        for ((entry, part), got) in items.iter().zip(out) {
            done.push(match (got, gone) {
                (Some(r), _) => r,
                (None, Some(again)) => Err(again()),
                (None, None) => {
                    let r = self.snippet(entry, part).await;
                    if let Err(e) = &r {
                        gone = lost(e);
                    }
                    r
                }
            });
        }
        done
    }
    async fn section(
        &self,
        entry: &str,
        part: &str,
        budget: usize,
        preview: bool,
    ) -> Result<Vec<u8>> {
        self.section_prefix(entry, part, budget, preview.then_some(4096)).await
    }
    async fn section_prefix(
        &self,
        entry: &str,
        part: &str,
        budget: usize,
        prefix: Option<usize>,
    ) -> Result<Vec<u8>> {
        let preview = prefix.is_some();
        let mut st = self.state.lock().await;
        let (_, folder, generation, uid) = self.resolve(&mut st.wire, entry).await?;
        let section = part.split(':').next().ok_or(Error::Protocol)?;
        let nums = section
            .split('.')
            .map(str::parse::<std::num::NonZeroU32>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::Protocol)?;
        if nums.is_empty() || nums.len() > 32 || !part.contains(':') {
            return Err(Error::Unsupported);
        }

        if st.wire.examine(&folder.name).await?.0 != generation {
            return Err(Error::InvalidCheckpoint);
        }
        let partial = prefix.map(|n| format!("<0.{n}>")).unwrap_or_default();
        let cmd = format!("UID FETCH {uid} (UID BODY.PEEK[{section}]{partial})");
        let reply = match st.wire.query(&cmd).await {
            // Some servers refuse to serve section 1 of a one-part message they cannot
            // transcode (an unknown charset); its raw body is the same bytes.
            Err(Error::Refused) if section == "1" => {
                let cmd = format!("UID FETCH {uid} (UID BODY.PEEK[TEXT]{partial})");
                let reply = st.wire.query(&cmd).await?;
                for d in reply.data {
                    if let Data::Fetch { items, .. } = d {
                        for i in items.into_inner() {
                            if let Item::BodyExt { section: Some(Section::Text(None)), data, .. } = i
                                && let Some(raw) = data.into_option()
                            {
                                if raw.len() > budget {
                                    return Err(Error::Limit);
                                }
                                return Ok(raw.as_ref().to_vec());
                            }
                        }
                    }
                }
                return Err(Error::Gone);
            }
            other => other?,
        };
        if reply.data.is_empty() && reply.skipped > 0 {
            // The server sent the part in a form no parser can read (binary bytes in a
            // plain literal): say so for this message only.
            return Err(Error::Provider(s::ProviderFailure::local(s::FailureKind::InvalidResponse, "unreadablePart")));
        }
        for d in reply.data {
            if let Data::Fetch { items, .. } = d
                && items
                    .as_ref()
                    .iter()
                    .any(|i| matches!(i,Item::Uid(n) if n.get()==uid))
            {
                for i in items.into_inner() {
                    if let Item::BodyExt {
                        section: Some(Section::Part(n)),
                        data,
                        origin,
                    } = i
                        && n.0.as_ref() == nums
                        && origin == preview.then_some(0)
                        && let Some(raw) = data.into_option()
                    {
                        if raw.len() > budget {
                            return Err(Error::Limit);
                        }
                        return Ok(raw.as_ref().to_vec());
                    }
                }
            }
        }
        Err(Error::Gone)
    }
    /// One window of a part's encoded bytes: BODY.PEEK[n]<offset.len>.
    async fn section_range(&self, entry: &str, part: &str, offset: usize, len: usize) -> Result<Vec<u8>> {
        let mut st = self.state.lock().await;
        let (_, folder, generation, uid) = self.resolve(&mut st.wire, entry).await?;
        let section = part.split(':').next().ok_or(Error::Protocol)?;
        let nums = section
            .split('.')
            .map(str::parse::<std::num::NonZeroU32>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::Protocol)?;
        if nums.is_empty() || nums.len() > 32 {
            return Err(Error::Unsupported);
        }

        if st.wire.examine(&folder.name).await?.0 != generation {
            return Err(Error::InvalidCheckpoint);
        }
        let cmd = format!("UID FETCH {uid} (UID BODY.PEEK[{section}]<{offset}.{len}>)");
        let reply = st.wire.query(&cmd).await?;
        if reply.data.is_empty() && reply.skipped > 0 {
            // The part came in a form no parser can read (binary bytes in a plain literal).
            return Err(Error::Provider(s::ProviderFailure::local(s::FailureKind::InvalidResponse, "unreadablePart")));
        }
        for d in reply.data {
            if let Data::Fetch { items, .. } = d {
                for i in items.into_inner() {
                    if let Item::BodyExt { section: Some(Section::Part(n)), data, origin } = i
                        && n.0.as_ref() == nums
                        && origin.is_none_or(|o| o as usize == offset)
                    {
                        let raw = data.into_option().map(|v| v.as_ref().to_vec()).unwrap_or_default();
                        if raw.len() > len {
                            return Err(Error::Protocol);
                        }
                        return Ok(raw);
                    }
                }
            }
        }
        Err(Error::Gone)
    }
    /// A part's Content-Transfer-Encoding from its own MIME header (BODY[n.MIME]), and whether
    /// it is an attached message (message/rfc822).
    async fn part_encoding(&self, entry: &str, section: &str) -> Result<(String, bool)> {
        let mut st = self.state.lock().await;
        let (_, folder, generation, uid) = self.resolve(&mut st.wire, entry).await?;
        if section.is_empty() || section.len() > 100 || !section.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return Err(Error::Unsupported);
        }

        if st.wire.examine(&folder.name).await?.0 != generation {
            return Err(Error::InvalidCheckpoint);
        }
        let cmd = format!("UID FETCH {uid} (UID BODY.PEEK[{section}.MIME])");
        for d in st.wire.query(&cmd).await?.data {
            if let Data::Fetch { items, .. } = d {
                for i in items.into_inner() {
                    if let Item::BodyExt { section: Some(Section::Mime(_)), data, .. } = i
                        && let Some(raw) = data.into_option()
                    {
                        let fields = s::header_fields(raw.as_ref());
                        let enc = fields
                            .iter()
                            .find(|(n, _)| n.eq_ignore_ascii_case("Content-Transfer-Encoding"))
                            .map(|(_, v)| v.trim().to_ascii_lowercase())
                            .unwrap_or_else(|| "7bit".into());
                        let message = fields.iter().any(|(n, v)| n.eq_ignore_ascii_case("Content-Type") && v.trim().to_ascii_lowercase().starts_with("message/rfc822"));
                        return Ok((enc, message));
                    }
                }
            }
        }
        Ok(("7bit".into(), false))
    }
    /// An attached message's own header (BODY[n.HEADER]).
    async fn part_header(&self, entry: &str, section: &str) -> Result<Vec<u8>> {
        let mut st = self.state.lock().await;
        let (_, folder, generation, uid) = self.resolve(&mut st.wire, entry).await?;

        if st.wire.examine(&folder.name).await?.0 != generation {
            return Err(Error::InvalidCheckpoint);
        }
        let cmd = format!("UID FETCH {uid} (UID BODY.PEEK[{section}.HEADER])");
        for d in st.wire.query(&cmd).await?.data {
            if let Data::Fetch { items, .. } = d {
                for i in items.into_inner() {
                    if let Item::BodyExt { section: Some(Section::Header(Some(_))), data, .. } = i
                        && let Some(raw) = data.into_option()
                    {
                        // A header ends with an empty line; some servers leave it off.
                        let mut h = raw.as_ref().to_vec();
                        if !h.is_empty() && !h.ends_with(b"\r\n\r\n") {
                            h.extend_from_slice(if h.ends_with(b"\r\n") { b"\r\n" } else { b"\r\n\r\n" });
                        }
                        return Ok(h);
                    }
                }
            }
        }
        Ok(vec![])
    }
    fn locate(&self, key: &str) -> Result<(&Folder, u32, u32)> {
        let (prefix, uid) = key.rsplit_once(':').ok_or(Error::Gone)?;
        let (folder, generation) = prefix.rsplit_once(':').ok_or(Error::Gone)?;
        Ok((
            self.folders.get(folder).ok_or(Error::Gone)?,
            generation.parse().map_err(|_| Error::Gone)?,
            uid.parse().map_err(|_| Error::Gone)?,
        ))
    }
    fn has_esearch(&self) -> bool {
        self.caps.iter().any(|c| c.eq_ignore_ascii_case("ESEARCH"))
    }
    /// CONDSTORE (RFC 7162), from the last complete round's checkpoint "generation:high:modseq":
    /// nothing at all when the folder's HIGHESTMODSEQ and count are as they were; else the new
    /// UIDs above `high` and the flags changed since (FETCH CHANGEDSINCE). Without QRESYNC, an
    /// expunge is reconciled via a single ESEARCH `RETURN (ALL) ALL` when the server advertises
    /// ESEARCH; any doubt falls back to reading the folder whole (`Ok(None)`).
    async fn quick_plan(
        &self,
        state: &mut State,
        stream: &str,
        generation: u32,
        exists: &mut u32,
        modseq: &mut Option<u64>,
        checkpoint: &str,
    ) -> Result<Option<Plan>> {
        let folder = &self.folders[stream].name;
        let Some(m) = *modseq else { return Ok(None) };
        let retry_once = match self
            .quick_plan_once(&mut state.wire, stream, generation, *exists, m, checkpoint)
            .await
        {
            Ok(QuickStep::Plan(plan)) => return Ok(Some(plan)),
            Ok(QuickStep::Fallback) => return Ok(None),
            Ok(QuickStep::ReconnectFallback) => {
                let (e, m) = self.reconnect_state(state, folder, generation).await?;
                *exists = e;
                *modseq = m;
                return Ok(None);
            }
            Ok(QuickStep::RetryExamine) => {
                // Mail arrived/moved between EXAMINE and ESEARCH: EXAMINE again on the same
                // connection and try `quick_plan_once` once more with the fresh numbers.
                let (g, e, m) = state
                    .wire
                    .examine_state(folder)
                    .await
                    .map_err(|err| at_stage(err, "IMAP EXAMINE", "mailbox state"))?;
                if g != generation {
                    return Err(Error::InvalidCheckpoint);
                }
                *exists = e;
                *modseq = m;
                m
            }
            Err(e) if s::unreadable(&e).is_some() => {
                // Retry incremental CONDSTORE/QRESYNC once on a fresh connection so a transient
                // wire glitch doesn't force a full rescan; if it still fails, fall back cleanly.
                let (e, m) = self.reconnect_state(state, folder, generation).await?;
                *exists = e;
                *modseq = m;
                m
            }
            Err(e) => return Err(e),
        };
        let Some(m) = retry_once else { return Ok(None) };
        match self
            .quick_plan_once(&mut state.wire, stream, generation, *exists, m, checkpoint)
            .await
        {
            Ok(QuickStep::Plan(plan)) => Ok(Some(plan)),
            Ok(QuickStep::Fallback | QuickStep::RetryExamine) => Ok(None),
            Ok(QuickStep::ReconnectFallback) => {
                let (e, m) = self.reconnect_state(state, folder, generation).await?;
                *exists = e;
                *modseq = m;
                Ok(None)
            }
            Err(e) if s::unreadable(&e).is_some() => {
                let (e, m) = self.reconnect_state(state, folder, generation).await?;
                *exists = e;
                *modseq = m;
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
    async fn quick_plan_once(&self, wire: &mut wire::Wire, stream: &str, generation: u32, exists: u32, modseq: u64, checkpoint: &str) -> Result<QuickStep> {
        let f: Vec<&str> = checkpoint.split(':').collect();
        let [g, high, then] = f.as_slice() else { return Ok(QuickStep::Fallback) };
        let (Ok(g), Ok(high), Ok(then)) = (g.parse::<u32>(), high.parse::<u32>(), then.parse::<u64>()) else { return Ok(QuickStep::Fallback) };
        if g != generation || (self.gmail() && self.known.get(stream).is_some_and(|rows| rows.keys().any(|k| !self.gmail_locations.contains_key(k)))) {
            return Ok(QuickStep::Fallback);
        }
        let here: BTreeMap<u32, (String, (bool, bool))> = self.known.get(stream).map(|m| m.iter().filter_map(|(k, v)| self.locate(k).ok().filter(|(_, gg, _)| *gg == generation).map(|(_, _, u)| (u, (k.clone(), *v)))).collect()).unwrap_or_default();
        let empty = |high| Plan { incomplete: None, stream: stream.into(), generation, high, modseq: Some(modseq), missing: VecDeque::new(), corrections: VecDeque::new() };
        if modseq == then && exists as usize == here.len() {
            return Ok(QuickStep::Plan(empty(high)));
        }
        // The server began its count again (a restore, a migration): nothing since `then` can be
        // asked for by it.
        if modseq < then {
            return Ok(QuickStep::Fallback);
        }
        // If a massive burst of >50k new arrivals happened since the last checkpoint, fall back
        // to windowed reconciliation so UID SEARCH UID high+1:* stays well under reply_items.
        if (exists as usize).saturating_sub(here.len()) > 50_000 {
            return Ok(QuickStep::Fallback);
        }
        // New UIDs: above high (UIDs only grow in a generation). An expunge may hide new mail in
        // the count (one gone, one come), so they are always asked for when anything changed.
        let mut new: Vec<u32> = if exists > 0 && (exists as usize > here.len() || modseq != then) {
            match wire.search_uids(&format!("UID SEARCH UID {}:*", high.saturating_add(1))).await {
                // (Some are here already: a look at the inbox alone brings mail in ahead of this.)
                Ok(uids) => uids.into_iter().filter(|u| *u > high && !here.contains_key(u)).collect(),
                // Error::Limit stops reading mid-reply (remaining lines + tagged OK stay on the
                // socket): reconnect before falling back to the old way.
                Err(Error::Limit) => return Ok(QuickStep::ReconnectFallback),
                Err(e) => return Err(e),
            }
        } else {
            vec![]
        };
        let mut esearch_gone = std::collections::BTreeSet::new();
        if !self.qresync && exists as usize != here.len() + new.len() {
            if exists as usize > here.len() + new.len() || !self.has_esearch() {
                return Ok(QuickStep::Fallback);
            }
            let live = match wire.esearch_all_ranges().await {
                wire::EsearchAll::Ranges(live) => live,
                wire::EsearchAll::Moved => return Ok(QuickStep::RetryExamine),
                wire::EsearchAll::Unusable => return Ok(QuickStep::Fallback),
                wire::EsearchAll::Reconnect => return Ok(QuickStep::ReconnectFallback),
            };
            if range_count(&live) != Some(u64::from(exists))
                || !new.iter().all(|u| in_ranges(&live, *u))
            {
                return Ok(QuickStep::RetryExamine);
            }
            for &uid in here.keys() {
                if !in_ranges(&live, uid) {
                    esearch_gone.insert(uid);
                }
            }
            if exists as usize != here.len() - esearch_gone.len() + new.len() {
                return Ok(QuickStep::RetryExamine);
            }
        }
        let mut corrections = VecDeque::new();
        let mut vanished: Vec<SequenceSet> = vec![];
        let mut changed_labels = Vec::new();
        let top = here.keys().next_back().copied().unwrap_or(0).max(high);
        if modseq != then && top > 0 && (self.qresync || exists > 0) {
            // Partition 1..=high into disjoint UID ranges covering at most 50,000 known UIDs
            // each so CHANGEDSINCE / VANISHED works on >100k-message folders (e.g. large iCloud
            // inboxes) without exceeding Wire's 100k reply_items cap or falling back to a full
            // multi-minute folder rescan on every new message.
            for (lo, hi) in quick_ranges(here.keys().copied(), top, 50_000) {
                let q = if self.qresync {
                    format!("UID FETCH {lo}:{hi} (UID FLAGS) (CHANGEDSINCE {then} VANISHED)")
                } else {
                    format!("UID FETCH {lo}:{hi} (UID FLAGS) (CHANGEDSINCE {then})")
                };
                let reply = match wire.query(&q).await {
                    Ok(reply) => reply,
                    Err(Error::Refused) => return Ok(QuickStep::Fallback),
                    // Error::Limit stops reading mid-reply: reconnect before falling back.
                    Err(Error::Limit) => return Ok(QuickStep::ReconnectFallback),
                    Err(e) => return Err(e),
                };
                if reply.skipped > 0 {
                    return Ok(QuickStep::Fallback);
                }
                for d in reply.data {
                    match d {
                        Data::Fetch { items, .. } => {
                            if let Some((uid, unread, starred)) = mime::flags(items.as_ref())
                                && (lo..=hi).contains(&uid)
                                && !esearch_gone.contains(&uid)
                                && let Some((key, before)) = here.get(&uid)
                            {
                                if self.gmail() {
                                    // MODSEQ advances on a label edit even if FLAGS are unchanged.
                                    changed_labels.push(uid);
                                } else if *before != (unread, starred) {
                                    corrections.push_back(s::Change::Flags { entry: key.clone(), unread, starred });
                                }
                            }
                        }
                        Data::Vanished { earlier: true, known_uids } => vanished.push(known_uids),
                        _ => {}
                    }
                }
            }
        }
        // Expunged since (VANISHED (EARLIER) for QRESYNC, or ESEARCH diff without QRESYNC).
        let gone: Vec<&String> = if self.qresync {
            here.iter()
                .filter(|(u, _)| vanished.iter().any(|v| in_set(v, **u, top)))
                .map(|(_, (k, _))| k)
                .collect()
        } else {
            here.iter()
                .filter(|(u, _)| esearch_gone.contains(u))
                .map(|(_, (k, _))| k)
                .collect()
        };
        if exists as usize != here.len() - gone.len() + new.len() {
            // Doesn't add up (a server that didn't say, or mail moving meanwhile): read it whole.
            return Ok(QuickStep::Fallback);
        }
        corrections.extend(gone.into_iter().map(|k| s::Change::RemoveEntry(k.clone())));
        let mut p = empty(new.iter().copied().max().unwrap_or(top).max(top));
        new.extend(changed_labels);
        new.sort_unstable();
        new.dedup();
        p.missing = new.into_iter().rev().collect();
        p.corrections = corrections;
        Ok(QuickStep::Plan(p))
    }
    fn append_limit(&self) -> Option<u64> {
        // RFC 7889: APPENDLIMIT=N for every folder (a bare APPENDLIMIT means per folder: not read).
        self.caps.iter().find_map(|c| c.strip_prefix("APPENDLIMIT=")).and_then(|v| v.parse().ok())
    }
    /// Over the server's APPENDLIMIT (round 10): said before trying, as Provider Limit.
    pub(crate) fn check_append(&self, bytes: usize) -> Result<()> {
        match self.append_limit() {
            Some(limit) if bytes as u64 > limit => Err(Error::Provider(s::ProviderFailure::local(s::FailureKind::Limit, "appendLimit"))),
            _ => Ok(()),
        }
    }
    // Numeric message-sequence windows constrain the number of matches even in folders
    // whose UIDs have gaps of many millions. No extension or dense UID space is required.
    async fn inventory_search(&self, state: &mut State, stream: &str, generation: u32, exists: u32) -> Result<(Vec<u32>, Option<s::ProviderFailure>)> {
        const WINDOW: u32 = 512;
        let folder = &self.folders[stream].name;
        let mut found = Vec::new();
        let mut incomplete = None;
        for first in (1..=exists).step_by(WINDOW as usize) {
            let end = first.saturating_add(WINDOW - 1).min(exists);
            let mut width = WINDOW;
            let mut lo = first;
            let mut attempts = 0;
            loop {
                let mut hi = lo.saturating_add(width - 1).min(end);
                stage("IMAP SEARCH inventory", Some(((lo - 1) as usize, exists as usize)));
                // Twenty probes per normal block, including successful narrowed reads.
                // Resolve whatever remains by one numeric FETCH, never 512 reconnects.
                if attempts < 20 {
                    attempts += 1;
                    let query = if lo == 1 && hi == exists { "UID SEARCH ALL".to_owned() }
                        else { format!("UID SEARCH {lo}:{hi} ALL") };
                    match state.wire.inventory(&query).await.and_then(wire::Reply::uids) {
                        Ok(ids) if ids.len() == (hi-lo+1) as usize => {
                            found.extend(ids);
                            if hi == end { break }
                            lo = hi + 1;
                            width = (width * 2).min(WINDOW);
                            continue;
                        }
                        Ok(_) => (),
                        Err(e) if s::unreadable(&e).is_some() => self.reconnect(state, folder, generation).await?,
                        Err(e) => return Err(e),
                    }
                    if lo < hi {
                        width = (hi - lo).div_ceil(2);
                        continue;
                    }
                } else {
                    hi = end;
                }
                attempts += 1;
                stage("IMAP FETCH position", Some(((lo - 1) as usize, exists as usize)));
                let mut positions = BTreeMap::new();
                match state.wire.inventory(&format!("FETCH {lo}:{hi} (UID FLAGS)")).await {
                    Ok(reply) => {
                        for d in reply.data {
                            if let Data::Fetch { seq, items } = d && (lo..=hi).contains(&seq.get())
                                && let Some((uid, _, _)) = mime::flags(items.as_ref()) {
                                positions.insert(seq.get(), uid);
                            }
                        }
                    }
                    Err(e) if s::unreadable(&e).is_some() => self.reconnect(state, folder, generation).await?,
                    Err(e) => return Err(e),
                }
                if positions.len() != (hi-lo+1) as usize {
                    incomplete.get_or_insert_with(|| reply_problem("IMAP SEARCH inventory", "UID"));
                }
                found.extend(positions.into_values());
                if hi == end { break }
                lo = hi + 1;
                width = (width * 2).min(WINDOW);
            }
        }
        Ok((found, incomplete))
    }
    // Only locally present UIDs need a flag comparison. New headers carry FLAGS themselves.
    // A UID fence survives expunges (unlike a mailbox sequence number). Commit the actual
    // corrections and the next fence in the same page; never checkpoint an in-memory plan.
    async fn flag_page(&self, state: &mut State, r: &s::PullRequest, generation: u32, cursor: Cursor) -> Result<Option<s::ChangePage>> {
        if cursor.after == u32::MAX { return Ok(None) }
        if state.flag_scope.as_ref().is_none_or(|(folder, g)| folder != &r.stream || *g != generation) {
            state.flag_scope = Some((r.stream.clone(), generation));
            state.flag_uids = self.known.get(&r.stream).into_iter().flatten().filter_map(|(key, _)| {
                let (_, g, uid) = self.locate(key).ok()?;
                (g == generation).then_some(uid)
            }).collect();
            state.flag_uids.sort_unstable();
        }
        let at = state.flag_uids.partition_point(|u| *u <= cursor.after);
        let window = if self.gmail() { 64 } else { 512 };
        let end = (at + window).min(state.flag_uids.len());
        if at == end { state.flag_scope = None; state.flag_uids.clear(); return Ok(None) }
        stage("IMAP FETCH stored flags", Some((at, state.flag_uids.len())));
        let batch = state.flag_uids[at..end].to_vec();
        let changes = if self.gmail() {
            self.gmail_fetch(state, &r.stream, generation, &batch, false).await?.into_values().flatten().collect()
        } else {
            let folder = &self.folders[&r.stream].name;
            let query = format!("UID FETCH {} (UID FLAGS)", uid_set(&batch));
            let mut flags = BTreeMap::new();
            for attempt in 0..2 {
                match state.wire.inventory(&query).await {
                    Ok(reply) => {
                        for d in reply.data {
                            if let Data::Fetch { items, .. } = d && let Some((u, unread, starred)) = mime::flags(items.as_ref())
                                && batch.binary_search(&u).is_ok() {
                                flags.insert(u, (unread, starred));
                            }
                        }
                        break;
                    }
                    Err(e) if s::unreadable(&e).is_some() => {
                        self.reconnect(state, folder, generation).await?;
                        if attempt == 0 { continue }
                    }
                    Err(e) => return Err(e),
                }
            }
            let omitted: Vec<_> = batch.iter().copied().filter(|uid| !flags.contains_key(uid)).collect();
            if !omitted.is_empty() {
                // Missing FETCH may mean expunged, or an unreadable FLAGS. Verify membership
                // before applying any correction. At most three extra searches per batch.
                let scope = format!("UID SEARCH UID {}", uid_set(&omitted));
                let members = self.search_inventory_once(state, folder, generation, &scope).await?;
                if !members.is_empty() {
                    let unread: std::collections::BTreeSet<_> = self.search_inventory_once(state, folder, generation, &format!("{scope} UNSEEN")).await?.into_iter().collect();
                    let starred: std::collections::BTreeSet<_> = self.search_inventory_once(state, folder, generation, &format!("{scope} FLAGGED")).await?.into_iter().collect();
                    for u in members.into_iter().filter(|u| omitted.binary_search(u).is_ok()) {
                        flags.insert(u, (unread.contains(&u), starred.contains(&u)));
                    }
                }
            }
            let mut changes = vec![];
            for (uid, (unread, starred)) in flags {
                let entry = format!("{}:{generation}:{uid}", r.stream);
                if self.known[&r.stream].get(&entry) != Some(&(unread, starred)) {
                    changes.push(s::Change::Flags { entry, unread, starred });
                }
            }
            changes
        };
        stage("IMAP FETCH stored flags", Some((end, state.flag_uids.len())));
        let after = if end == state.flag_uids.len() { state.flag_scope = None; state.flag_uids.clear(); u32::MAX } else { batch[batch.len()-1] };
        Ok(Some(s::ChangePage { changes, end: s::PageEnd::Window(Cursor { after, ..cursor }.token()) }))
    }
    // A missing payload can be an unsolicited FLAGS update (even for a requested UID).
    // Only a header response identifies the requested data. Keep successful siblings.
    async fn fetch_headers(&self, state: &mut State, stream: &str, generation: u32, uids: &[u32]) -> Result<BTreeMap<u32, Vec<s::Change>>> {
        let folder = &self.folders[stream].name;
        let mut fetched = BTreeMap::new();
        for window in uids.chunks(8) {
            let mut pending = vec![window.to_vec()];
            while let Some(batch) = pending.pop() {
                let query = format!("UID FETCH {} ({METADATA})", uid_set(&batch));
                let mut too_large = false;
                let mut issue;
                match state.wire.inventory(&query).await {
                    Ok(reply) => {
                        issue = reply.first_issue;
                        for d in reply.data {
                            let Data::Fetch { items, .. } = d else { continue };
                            let items = items.as_ref();
                            let Some((uid, _, _)) = mime::flags(items) else { continue };
                            if batch.contains(&uid) && items.iter().any(|i| matches!(i, Item::BodyStructure(_)))
                                && has_header(items) {
                                let mut changes = mime::header(self.authserv.as_deref(), &self.account, stream, generation, items)?;
                                for change in &mut changes {
                                    if let s::Change::Problem { reason, .. } = change {
                                        let place = match reason.as_str() {
                                            "headerTooLarge" => "IMAP FETCH HEADER: prefix limit",
                                            "unreadableHeader" => "IMAP FETCH HEADER: header fields",
                                            "unreadableStructure" => "IMAP FETCH BODYSTRUCTURE: media type",
                                            _ => continue,
                                        };
                                        reason.push_str(" at ");
                                        reason.push_str(place);
                                    }
                                }
                                fetched.insert(uid, changes);
                            }
                        }
                    }
                    Err(e) if s::unreadable(&e).is_some() || matches!(e, Error::Offline | Error::Refused) => {
                        too_large = matches!(e, Error::Limit);
                        issue = match e {
                            Error::Provider(p) => Some(p.reason),
                            Error::Offline => Some("incomplete response"),
                            Error::Refused => Some("command refused"),
                            Error::Protocol => Some("unexpected response"),
                            _ => None,
                        };
                        self.reconnect(state, folder, generation).await?;
                    }
                    Err(e) => return Err(e),
                }
                let missing: Vec<_> = batch.iter().copied().filter(|u| !fetched.contains_key(u)).collect();
                if missing.is_empty() { continue }
                if batch.len() > 1 {
                    let mid = missing.len().div_ceil(2);
                    if mid < missing.len() { pending.push(missing[mid..].to_vec()); }
                    pending.push(missing[..mid].to_vec());
                    continue;
                }
                stage("IMAP FETCH single-message retry", None);
                let uid = batch[0];
                let mut partial = None;
                for fields in ["UID FLAGS INTERNALDATE BODY.PEEK[HEADER]<0.262145>", "UID FLAGS"] {
                    let reply = match state.wire.inventory(&format!("UID FETCH {uid} ({fields})")).await {
                        Ok(reply) => reply,
                        Err(e) if s::unreadable(&e).is_some() || matches!(e, Error::Offline | Error::Refused) => {
                            self.reconnect(state, folder, generation).await?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    issue = issue.or(reply.first_issue);
                    for d in reply.data {
                        if let Data::Fetch { items, .. } = d && mime::flags(items.as_ref()).is_some_and(|v| v.0 == uid)
                            && (has_header(items.as_ref()) || fields == "UID FLAGS") {
                            partial = Some(mime::header(self.authserv.as_deref(), &self.account, stream, generation, items.as_ref())?);
                            break;
                        }
                    }
                    if partial.is_some() { break }
                }
                if partial.is_none() {
                    // No UID in a FETCH is not evidence of expunge. Only positive SEARCH
                    // completion with no result establishes absence.
                    match state.wire.inventory(&format!("UID SEARCH UID {uid}")).await.and_then(wire::Reply::uids) {
                        Ok(found) if found.is_empty() => continue,
                        Ok(_) => (),
                        Err(e) if s::unreadable(&e).is_some() || matches!(e, Error::Refused) => {
                            self.reconnect(state, folder, generation).await?;
                        }
                        Err(e) => return Err(e),
                    }
                }
                let id = format!("{stream}:{generation}:{uid}");
                let kind = issue.unwrap_or(if too_large { "response limit" } else if partial.is_some() { "metadata" } else { "UID or payload missing" });
                let reason = if too_large { "messageTooLarge" } else { "unreadableMessage" };
                let reason = format!("{reason} at IMAP FETCH metadata: {kind}");
                let changes = match partial {
                    Some(mut changes) => {
                        changes.retain(|c| !matches!(c, s::Change::Problem { .. }));
                        changes.push(s::Change::Problem { entry: id, reason });
                        changes
                    }
                    None => {
                        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
                        s::unreadable_entry(&id, &format!("{id}:t"), now, vec![stream.into()], &reason)
                    }
                };
                fetched.insert(uid, changes);
            }
        }
        Ok(fetched)
    }
    async fn plan(
        &self,
        state: &mut State,
        stream: &str,
        generation: u32,
        exists: u32,
    ) -> Result<Plan> {
        let (all, mut incomplete) = self.inventory_search(state, stream, generation, exists).await?;
        let mut ids: std::collections::BTreeSet<_> = all.into_iter().collect();
        if ids.len() != exists as usize {
            incomplete.get_or_insert_with(|| reply_problem("IMAP SEARCH inventory", "UID count"));
        }
        let high = ids.last().copied().unwrap_or(0);
        let mut corrections = vec![];
        for (key, _) in self.known.get(stream).into_iter().flatten() {
            let (_, g, uid) = self.locate(key)?;
            let present = g == generation && ids.contains(&uid);
            if present && (!self.gmail() || self.gmail_locations.contains_key(key)) { ids.remove(&uid); }
            if !present && incomplete.is_none() {
                corrections.push(s::Change::RemoveEntry(key.clone()));
            }
        }
        let mut missing: Vec<u32> = ids.into_iter().rev().collect();
        if let Some((folder, g, seen)) = state.recent.take() && folder == stream && g == generation {
            missing.retain(|u| seen.binary_search(u).is_err());
        }
        if missing.len() > 64 { self.arrival_order(state, stream, generation, &mut missing).await?; }
        Ok(Plan {
            incomplete,
            stream: stream.into(),
            generation,
            high,
            modseq: None,
            missing: missing.into(),
            corrections: corrections.into(),
        })
    }
    async fn arrival_order(&self, state: &mut State, stream: &str, generation: u32, missing: &mut [u32]) -> Result<()> {

        // UIDs follow the order mail entered the folder, not its age (mail copied in from
        // elsewhere comes last): newest first by the server's arrival date (INTERNALDATE,
        // what SORT ARRIVAL uses). Fetch only missing dates, in bounded sets.
        let mut dates = BTreeMap::new();
        let mut processed = 0;
        for window in missing.chunks(512) {
            let mut pending = vec![window];
            while let Some(batch) = pending.pop() {
                stage("IMAP FETCH dates", Some((processed, missing.len())));
                let reply = match state.wire.inventory(&format!("UID FETCH {} (UID INTERNALDATE)", uid_set(batch))).await {
                    Ok(reply) => reply,
                    Err(e) if s::unreadable(&e).is_some() || matches!(e, Error::Refused | Error::Offline) => {
                        self.reconnect(state, &self.folders[stream].name, generation).await?;
                        if batch.len() > 1 {
                            let (left, right) = batch.split_at(batch.len()/2);
                            pending.extend([right, left]);
                        } else {
                            processed += 1;
                        }
                        continue; // unknown arrival date sorts last; still fetch its headers
                    }
                    Err(e) => return Err(e),
                };
                processed += batch.len();
                for d in reply.data {
                    if let Data::Fetch { items, .. } = d {
                        let mut uid = None;
                        let mut at = None;
                        for i in items.as_ref() {
                            match i {
                                Item::Uid(n) => uid = Some(n.get()),
                                Item::InternalDate(t) => at = Some(t.as_ref().timestamp()),
                                _ => {}
                            }
                        }
                        if let (Some(u), Some(t)) = (uid, at) {
                            dates.insert(u, t);
                        }
                    }
                }
            }
        }
        missing.sort_by_key(|u| (std::cmp::Reverse(dates.get(u).copied().unwrap_or(i64::MIN)), std::cmp::Reverse(*u)));

        Ok(())
    }
    // Ask the server for the last three weeks before enumerating a large, cold folder.
    // Preserve global arrival order within the recent set; leave all older dates to the
    // paced pass. A restart recovers the same set from transactionally committed entries.
    async fn recent_plan(&self, state: &mut State, stream: &str, generation: u32, exists: u32) -> Result<Option<Plan>> {
        if exists <= 512 || state.recent.is_some() || self.known.get(stream).is_some_and(|v| !v.is_empty()) { return Ok(None) }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
        let query = format!("UID SEARCH SINCE {}", imap_day(now - s::download::RECENT_MS));
        stage("IMAP SEARCH recent", None);
        let mut recent = match state.wire.inventory(&query).await.and_then(wire::Reply::uids) {
            Ok(uids) => uids,
            Err(e) if s::unreadable(&e).is_some() || matches!(e, Error::Refused) => {
                self.reconnect(state, &self.folders[stream].name, generation).await?;
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        recent.sort_unstable();
        recent.dedup();
        // No dates to go by: mail copied in from elsewhere came on one day, all of it; an old
        // folder has none this month. The last that came in are read first then, and the rest is
        // put in order of date after them, not before anything shows.
        if recent.is_empty() || recent.len() >= exists as usize {
            recent = match state.wire.inventory(&format!("FETCH {}:{exists} (UID FLAGS)", exists - FIRST + 1)).await {
                Ok(reply) => reply.data.iter().filter_map(|d| if let Data::Fetch { items, .. } = d { mime::flags(items.as_ref()).map(|v| v.0) } else { None }).collect(),
                Err(e) if s::unreadable(&e).is_some() || matches!(e, Error::Refused) => {
                    self.reconnect(state, &self.folders[stream].name, generation).await?;
                    return Ok(None);
                }
                Err(e) => return Err(e),
            };
            recent.sort_unstable();
            recent.dedup();
            if recent.is_empty() { return Ok(None) }
        }
        let high = recent.last().copied().unwrap_or(0);
        state.recent = Some((stream.into(), generation, recent.clone()));
        self.arrival_order(state, stream, generation, &mut recent).await?;
        Ok(Some(Plan { incomplete: None, stream: stream.into(), generation, high, modseq: None,
            missing: recent.into(), corrections: VecDeque::new() }))
    }
    async fn pull_window(&self, state: &mut State, r: &s::PullRequest, folder: &Folder) -> Result<s::ChangePage> {
        // Gmail's All Mail covers every ordinary label, even when archived with no label.
        // Keep the Inbox's fast new-mail path. A pre-24 folder gets a real reconciliation to
        // bind its legacy UIDs before its labels can be supplied entirely by All Mail.
        if self.gmail() && self.folders.values().any(|f| f.all_mail) && !folder.all_mail
            && !matches!(folder.role, s::Role::Inbox | s::Role::Trash | s::Role::Junk)
            && self.known.get(&r.stream).is_none_or(|known| known.keys().all(|k| self.gmail_locations.contains_key(k))) {
            return Ok(s::ChangePage { changes: vec![], end: s::PageEnd::Complete("gmail-labels".into()) });
        }
        stage("IMAP EXAMINE", None);
        let (generation, mut exists, mut modseq) = match state.wire.examine_state(&folder.name).await {
            // This folder may not be opened (another person's, one that is only a name): its own
            // trouble, and the connection is as good as before.
            Err(Error::Refused) => {
                let refused = s::ProviderFailure { kind: s::FailureKind::Refused, reason: "folderRefused", ..reply_problem("IMAP EXAMINE", "refused") };
                return Ok(s::ChangePage { changes: vec![], end: s::PageEnd::Deferred(refused) });
            }
            other => other.map_err(|e| at_stage(e, "IMAP EXAMINE", "mailbox state"))?,
        };
        if self.gmail() && let (Some(m), Some(checkpoint)) = (modseq, r.progress.checkpoint.as_deref())
            && r.progress.continuation.is_none() && checkpoint.split(':').count() == 3
            && checkpoint.split(':').next().and_then(|v| v.parse::<u32>().ok()) == Some(generation)
            && checkpoint.split(':').nth(2).and_then(|v| v.parse::<u64>().ok()) == Some(m)
            && self.known.get(&r.stream).map_or(0,BTreeMap::len) == exists as usize {
            return Ok(s::ChangePage { changes: vec![], end: s::PageEnd::Complete(checkpoint.to_owned()) });
        }
        // A head-only check has no HISTORY scope, so it cannot replace the main job's estimate.
        if !self.gmail() || folder.all_mail || matches!(folder.role, s::Role::Trash | s::Role::Junk) {
            let _observed = HISTORY.try_with(|progress| {
                if state.observed_totals.get(&r.stream) != Some(&(exists as usize)) {
                    state.observed_totals.insert(r.stream.clone(), exists as usize);
                    let total = self.folders.iter().filter(|(_,f)| !self.gmail() || f.all_mail || matches!(f.role, s::Role::Trash | s::Role::Junk)).map(|(stream,_)| {
                        state.observed_totals.get(stream).copied()
                            .unwrap_or_else(|| self.known.get(stream).map_or(0, BTreeMap::len))
                    }).sum();
                    progress.estimate(total);
                }
            });
        }
        if r.new_only {
            // Read arrivals without a date scan of the historical mailbox. A foreground look
            // is not a full reconciliation: leave the durable suffix pending for unmetered IO.
            state.plan = None;
            state.flag_scope = None;
            state.flag_uids.clear();
            state.recent = None;
            let here = self.known.get(&r.stream).map_or(0, |v| v.len());
            if exists == 0 && here == 0 {
                return Ok(s::ChangePage { changes: vec![], end: s::PageEnd::Complete(format!("{generation}:0")) });
            }
            let no_cursor = r.progress.continuation.is_none()
                || r.progress.continuation.as_deref() == Some("retry");
            if no_cursor && here == exists as usize
                && let (Some(m), Some(ck)) = (modseq, r.progress.checkpoint.as_ref())
                && ck.split(':').next().and_then(|g| g.parse::<u32>().ok()) == Some(generation)
                && ck.split(':').nth(2).and_then(|s| s.parse::<u64>().ok()) == Some(m) {
                return Ok(s::ChangePage { changes: vec![], end: s::PageEnd::Complete(ck.clone()) });
            }
            let anchor = r.progress.continuation.as_deref().filter(|s| *s != "retry").or(r.progress.checkpoint.as_deref())
                .and_then(|p| p.split_once(':')).and_then(|(g, tail)| {
                    (g.parse::<u32>().ok()? == generation).then(|| tail.split(':').next()?.parse::<u32>().ok()).flatten()
                }).unwrap_or(0);
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
            // While the first pass is incomplete a newer UID may be an old copy, and
            // a recent arrival may have a lower UID than the last page. Only a completed
            // snapshot has a high-water mark suitable for the freshness filter.
            let floor = if no_cursor { anchor } else { 0 };
            let since = imap_day(now - s::download::RECENT_MS);
            let query = if floor == 0 { format!("UID SEARCH SINCE {since}") }
                else { format!("UID SEARCH UID {}:* SINCE {since}", floor.saturating_add(1)) };
            let mut ids = self.search_inventory_once(state, &folder.name, generation, &query).await?;
            ids.retain(|u| *u > floor && !self.known.get(&r.stream).is_some_and(|m| m.contains_key(&format!("{}:{generation}:{u}", r.stream))));
            ids.sort_unstable_by(|a,b| b.cmp(a));
            let more = ids.len() > r.page_size.min(32);
            ids.truncate(r.page_size.min(32));
            let mut fetched = self.read_uids(state, &r.stream, generation, &ids).await?;
            let changes = ids.iter().filter_map(|u| fetched.remove(u)).flatten().collect();
            // A folder read to its end stays so: its checkpoint still says from where the next
            // whole round goes on (what came by this look is told apart there).
            if !more && !self.gmail() && no_cursor && let Some(ck) = r.progress.checkpoint.as_ref()
                && ck.split(':').next().and_then(|g| g.parse::<u32>().ok()) == Some(generation) {
                return Ok(s::ChangePage { changes, end: s::PageEnd::Complete(ck.clone()) });
            }
            // A policy-only page must not discard a committed flag scan.
            let cursor = r.progress.continuation.as_deref().filter(|s| s.contains(":f:"))
                .and_then(|s| Cursor::parse(s).ok()).filter(|c| c.generation == generation)
                .map_or_else(|| format!("{generation}:{anchor}:0"), Cursor::token);
            return Ok(s::ChangePage { changes, end: s::PageEnd::Window(cursor) });
        }
        // Round 12: the folder's own counts (EXISTS, UNSEEN) when a new plan has mail to fetch.
        let saved = r.progress.continuation.as_deref().filter(|s| *s != "retry").map(Cursor::parse).transpose()?;
        let mut cursor = saved.filter(|c| c.generation == generation)
            .unwrap_or(Cursor { generation, high: 0, next: 0, watermark: 0, after: 0 });
        if cursor.after == 0 { cursor.watermark = modseq.unwrap_or(0); }
        let mut provider = None;
        let mut p = match state.plan.take() {
            Some(p) if p.stream == r.stream && p.generation == generation => p,
            Some(_) => return Err(Error::InvalidCheckpoint),
            None => {
                let quick = match (modseq, r.progress.checkpoint.as_deref()) {
                    (Some(_), Some(ck)) if r.progress.continuation.is_none() || r.progress.continuation.as_deref() == Some("retry") => {
                        self.quick_plan(state, &r.stream, generation, &mut exists, &mut modseq, ck).await?
                    }
                    _ if r.progress.checkpoint.is_none() && r.progress.continuation.is_none() => {
                        self.recent_plan(state, &r.stream, generation, exists).await?
                    }
                    _ => None,
                };
                if cursor.after == 0 {
                    cursor.watermark = modseq.unwrap_or(0);
                }
                let mut fresh = match quick {
                    Some(p) => p,
                    None => {
                        if modseq.is_some() && r.progress.checkpoint.is_some() && std::env::var_os("INBOX_LOG").is_some() {
                            eprintln!("source-imap: folder read whole (CONDSTORE/QRESYNC couldn't say what changed)");
                        }
                        if let Some(page) = self.flag_page(state, r, generation, cursor).await? {
                            return Ok(page);
                        }
                        self.plan(state, &r.stream, generation, exists).await?
                    }
                };
                state.planned_headers = fresh.missing.len();
                fresh.modseq = if cursor.after != 0 { (cursor.watermark != 0).then_some(cursor.watermark) } else { modseq };
                if !folder.all_mail && state.recent.is_none() && !fresh.missing.is_empty()
                    && let Some(unread) = state.wire.unseen_count(&folder.name).await?
                {
                    provider = Some(s::Change::ProviderCount { collection: r.stream.clone(), total: u64::from(exists), unread: u64::from(unread), conversations: false });
                }
                fresh
            }
        };
        // On a new connection, reconstruct remaining work from the entries committed with the cursor.
        // A continuation in an older UIDVALIDITY cannot skip a UID in the new generation.
        let limit = r.page_size.min(64);
        let mut changes = p
            .corrections
            .drain(..limit.min(p.corrections.len()))
            .collect::<Vec<_>>();
        let counted = provider.is_some();
        changes.extend(provider);
        stage("IMAP FETCH metadata", Some((state.planned_headers.saturating_sub(p.missing.len()), state.planned_headers)));
        let uids: Vec<_> = p
            .missing
            .drain(..p.missing.len().min(limit - (changes.len() - usize::from(counted))))
            .collect();
        if !uids.is_empty() {
            let mut fetched = self.read_uids(state, &r.stream, generation, &uids).await?;
            for uid in uids {
                if let Some(group) = fetched.remove(&uid) {
                    changes.extend(group);
                }
            }
        }
        if self.gmail() { self.gmail_departures(state, &mut changes).await?; }
        let end = if !p.missing.is_empty() || !p.corrections.is_empty() {
            let next = p.missing.front().copied().unwrap_or(0);
            let token = if cursor.after != 0 {
                Cursor { high: p.high, next, ..cursor }.token()
            } else { format!("{}:{}:{next}", p.generation, p.high) };
            state.plan = Some(p);
            s::PageEnd::Window(token)
        } else if state.recent.is_some() {
            s::PageEnd::Window(format!("{}:{}:0", p.generation, p.high))
        } else if let Some(issue) = p.incomplete {
            s::PageEnd::Deferred(issue)
        } else {
            s::PageEnd::Complete(match p.modseq {
                Some(m) => format!("{}:{}:{m}", p.generation, p.high),
                None => format!("{}:{}", p.generation, p.high),
            })
        };
        Ok(s::ChangePage { changes, end })
    }
}
impl s::Source for Imap {
    fn discover(&self) -> s::Call<'_, s::Discovery> {
        Box::pin(async {
            let mut collections = self
                .folders
                .iter()
                .map(|(k, f)| s::Collection {
                    key: k.clone(),
                    name: f.display.clone(),
                    role: f.role,
                })
                .collect::<Vec<_>>();
            collections.sort_by_key(|b| b.role != s::Role::Inbox);
            Ok(s::Discovery {
                account: self.account.clone(),
                name: self.account.clone(),
                source_kind: "imap".into(),
                identity: s::Actor {
                    name: self.identity.clone(),
                    endpoint: None,
                },
                mark_hue: 180.,
                filing: if self.gmail() { s::Filing::Labels } else { s::Filing::Folders },
                label_colors: vec![],
                stream: collections
                    .first()
                    .map(|c| c.key.clone())
                    .unwrap_or_default(),
                collections,
                capabilities: vec![
                    (s::Feature::Parts, s::Support::Native),
                    (s::Feature::Threads, if self.gmail() { s::Support::Native } else { s::Support::LocalOnly }),
                ],
            })
        })
    }
    fn pull(&self, r: s::PullRequest) -> s::Call<'_, s::ChangePage> {
        Box::pin(async move {
            if r.page_size == 0 {
                return Err(Error::Limit);
            }
            let mut state = self.state.lock().await;
            let folder = self.folders.get(&r.stream).ok_or(Error::Gone)?;
            let estimate = || HISTORY.try_with(|p| p.snapshot().estimate).ok().flatten();
            let before = estimate();
            let mut result = self.pull_window(&mut state, &r, folder).await;
            // Only successful pages can become the basis for skipping another folder's headers.
            if self.gmail() && let Ok(page) = &result {
                for change in &page.changes {
                    match change {
                        s::Change::Entry(e) => { if let Some(id) = self.gmail_id(&e.key) { state.gmail_seen.insert(id); } }
                        s::Change::RemoveEntry(e) => { if let Some(id) = self.gmail_id(e) { state.gmail_seen.remove(&id); } }
                        _ => {}
                    }
                }
            }
            if let Ok(page) = &mut result && let Some(total) = estimate().filter(|n| Some(*n) != before) {
                page.changes.push(s::Change::Estimate { messages: total as u64 });
            }
            let problem = match result {
                Err(Error::Provider(p)) if p.at().is_some_and(|at| at.starts_with("IMAP ")) => p,
                Err(Error::Protocol) => reply_problem("IMAP inventory", "unexpected response"),
                Err(Error::Refused) => s::ProviderFailure { kind: s::FailureKind::Refused, reason: "serverRefused", ..reply_problem("IMAP inventory", "command refused") },
                Err(Error::Limit) => s::ProviderFailure { kind: s::FailureKind::Limit, reason: "responseLimit", ..reply_problem("IMAP inventory", "response limit") },
                other => return other,
            };
            state.plan = None;
            state.flag_scope = None;
            state.flag_uids.clear();
            state.recent = None;
            self.replace_wire(&mut state).await?;
            Ok(s::ChangePage { changes: vec![], end: s::PageEnd::Deferred(problem) })
        })
    }
    fn hydrate<'a>(
        &'a self,
        r: s::PartRequest,
        sink: &'a mut dyn s::PartSink,
    ) -> s::Call<'a, s::PartReceipt> {
        Box::pin(async move {
            // Read in windows, never one response over the cap: a single huge literal leaves the
            // connection unusable. The first 256 KB is all a part over the cap shows.
            const PREFIX: usize = 256 * 1024;
            const WINDOW: usize = 4 * 1024 * 1024;
            let cap = r.max_bytes.min(8 * 1024 * 1024);
            // A server that refuses the section (one it cannot transcode) is read whole the old
            // way, which falls back to BODY[TEXT].
            let (mut raw, windowed) = match self.section_range(&r.entry, &r.part, 0, PREFIX).await {
                Err(Error::Refused) => (self.section(&r.entry, &r.part, cap, false).await?, false),
                other => (other?, true),
            };
            let mut over = false;
            if windowed && raw.len() == PREFIX {
                loop {
                    let chunk = self.section_range(&r.entry, &r.part, raw.len(), WINDOW).await?;
                    let n = chunk.len();
                    raw.extend_from_slice(&chunk);
                    if raw.len() > cap {
                        over = true;
                        break;
                    }
                    if n < WINDOW {
                        break;
                    }
                }
            }
            if over {
                // A text part over the limit (a 50 MB log): its beginning, marked as cut.
                if !r.part.split(':').nth(1).is_some_and(|m| m.starts_with("text/")) {
                    return Err(Error::Limit);
                }
                raw.truncate(PREFIX);
                let display = mime::prefix_text(&r.part, &raw, true)?;
                sink.write(display.as_bytes()).await?;
                return Ok(s::PartReceipt { bytes: display.len(), readable_text: Some(display), truncated: true });
            }
            if r.part
                .split(':')
                .nth(1)
                .is_some_and(inbox_mail::html_body::raster)
            {
                let bytes = mime::decode_image(&r.part, &raw)?;
                sink.write(&bytes).await?;
                return Ok(s::PartReceipt {
                    bytes: bytes.len(),
                    readable_text: None,
                    truncated: false,
                });
            }
            let (bytes, display) = mime::decode(&r.part, &raw)?;
            sink.write(&bytes).await?;
            Ok(s::PartReceipt {
                bytes: bytes.len(),
                readable_text: Some(display),
                truncated: false,
            })
        })
    }
    fn raw_message<'a>(&'a self, entry: &'a str, cap: usize) -> s::Call<'a, Vec<u8>> {
        Box::pin(async move {
            // BODY.PEEK[] (nothing marked read) in 4 MB windows, under the response limit.
            let mut st = self.state.lock().await;
            let (_, folder, generation, uid) = self.resolve(&mut st.wire, entry).await?;
            let name = folder.name.clone();
            let len = 4 * 1024 * 1024;
            let mut out = vec![];
            loop {

                if st.wire.examine(&name).await?.0 != generation {
                    return Err(Error::InvalidCheckpoint);
                }
                let cmd = format!("UID FETCH {uid} (UID BODY.PEEK[]<{}.{len}>)", out.len());
                let reply = st.wire.query(&cmd).await?;

                let mut got = None;
                for d in reply.data {
                    if let Data::Fetch { items, .. } = d {
                        for i in items.into_inner() {
                            if let Item::BodyExt { section: None, data, .. } = i {
                                got = Some(data.into_option().map(|v| v.as_ref().to_vec()).unwrap_or_default());
                            }
                        }
                    }
                }
                let chunk = got.ok_or(Error::Gone)?;
                let n = chunk.len();
                out.extend(chunk);
                if out.len() > cap {
                    return Err(Error::Limit);
                }
                if n < len {
                    return Ok(out);
                }
            }
        })
    }
    fn fetch_part<'a>(&'a self, r: s::PartRequest, sink: &'a mut dyn s::PartSink) -> s::Call<'a, s::PartReceipt> {
        Box::pin(async move {
            // Attachments are stored by section number alone; text and inline images carry
            // their type and encoding in the key.
            let mut message = false;
            let key = if r.part.contains(':') {
                r.part.clone()
            } else {
                let (enc, m) = self.part_encoding(&r.entry, &r.part).await?;
                message = m;
                let enc = if enc.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') { enc } else { "7bit".into() };
                format!("{}:application/octet-stream:{enc}:unknown", r.part)
            };
            // Encoded size runs up to 4/3 of the decoded limit plus line breaks. Read in 4 MiB
            // windows so progress is real and no single response is huge.
            const WINDOW: usize = 4 * 1024 * 1024;
            let enc = key.split(':').nth(2).unwrap_or("7bit").to_ascii_lowercase();
            let wire_cap = r.max_bytes.saturating_mul(4) / 3 + 1024 * 1024;
            let mut offset = 0usize;
            let mut b64 = mime::Base64Stream::default();
            let mut held = vec![];
            let mut total = 0usize;
            // An attached message is its header and its body: some servers (GreenMail) give only
            // the body for BODY[n], others both. The header is added when the body lacks it.
            let mut header = if message { self.part_header(&r.entry, &r.part).await? } else { vec![] };
            loop {
                let chunk = self.section_range(&r.entry, &key, offset, WINDOW).await?;
                if !header.is_empty() {
                    let probe = header.len().min(chunk.len()).min(256);
                    let missing = probe == 0 || !chunk.starts_with(&header[..probe]);
                    if missing && header.len() <= r.max_bytes {
                        total += header.len();
                        sink.write(&header).await?;
                    }
                    header.clear();
                }
                let n = chunk.len();
                offset += n;
                if offset > wire_cap {
                    return Err(Error::Limit);
                }
                let out = match enc.as_str() {
                    "base64" => b64.push(&chunk)?,
                    "7bit" | "8bit" | "binary" | "" => chunk,
                    _ => {
                        held.extend_from_slice(&chunk);
                        vec![]
                    }
                };
                total += out.len();
                if total > r.max_bytes {
                    return Err(Error::Limit);
                }
                if !out.is_empty() {
                    sink.write(&out).await?;
                }
                if n < WINDOW {
                    break;
                }
            }
            let tail = if enc == "base64" { b64.finish()? } else if held.is_empty() { vec![] } else { mime::decode_transfer(&key, &held)? };
            total += tail.len();
            if total > r.max_bytes {
                return Err(Error::Limit);
            }
            if !tail.is_empty() {
                sink.write(&tail).await?;
            }
            Ok(s::PartReceipt { bytes: total, readable_text: None, truncated: false })
        })
    }
    fn find_mail<'a>(&'a self, mid: &'a str, box_id: &'a str) -> s::Call<'a, Option<s::FoundMail>> {
        Box::pin(async move {
            // Preserve the command that failed in Directory, without retaining any server
            // text, mailbox name or Message-ID. The user-facing fault stays InvalidResponse.
            let at = |domain| move |e| match e {
                Error::Protocol => Error::Provider(s::ProviderFailure {
                    domain, ..s::ProviderFailure::local(s::FailureKind::InvalidResponse, "invalidResponse")
                }),
                other => other,
            };
            let f = self.folders.get(box_id).ok_or(Error::Gone)?;
            let mid = inbox_mail::bare_id(mid).ok_or(Error::Protocol)?;
            let mut st = self.state.lock().await;
            let (g, exists) = st.wire.examine(&f.name).await.map_err(at("client at IMAP EXAMINE"))?;
            // HEADER search is a substring match. The bare form also finds an ID
            // stored without brackets; verify the decoded value before trusting it.
            let ids = match st.wire.message_id_uids(mid).await {
                Ok(ids) => ids,
                Err(e @ Error::Provider(_)) => Self::recent_message_ids(&mut st.wire, exists, mid, e).await?,
                Err(e) => return Err(at("client at IMAP SEARCH Message-ID")(e)),
            };
            if ids.len() > 2 {
                return Err(Error::Uncertain);
            }
            let mut found = None;
            for uid in ids {
                let cmd = format!("UID FETCH {uid} (UID FLAGS INTERNALDATE RFC822.SIZE BODYSTRUCTURE BODY.PEEK[HEADER]<0.262145>)");
                let reply = st.wire.query(&cmd).await.map_err(at("client at IMAP FETCH Message-ID"))?;
                let mut verified = false;
                for data in reply.data {
                    let Data::Fetch { items, .. } = data else { continue };
                    if !mime::flags(items.as_ref()).is_some_and(|v| v.0 == uid)
                        || !items.as_ref().iter().any(|i| matches!(i, Item::BodyExt { section: Some(Section::Header(None)), data, .. } if data.0.is_some())) { continue; }
                    let mut changes = mime::header(self.authserv.as_deref(), &self.account, box_id, g, items.as_ref()).map_err(at("client at IMAP FETCH Message-ID"))?;
                    if self.gmail() {
                        let records = st.wire.gmail_messages(&[uid]).await?;
                        let m = records.iter().find(|m|m.uid == uid).ok_or(Error::Uncertain)?;
                        self.mapped_headers(&mut changes,m,box_id);
                        changes.push(s::Change::ImapLocation { location: format!("{box_id}:{g}:{uid}"), entry:self.gmail_entry(m), folder:box_id.into() });
                    }
                    verified = true;
                    if changes.iter().any(|c| matches!(c, s::Change::MailHeaders { headers, .. } if inbox_mail::bare_id(&headers.mid) == Some(mid))) {
                        if found.is_some() { return Err(Error::Uncertain); }
                        let (entry, thread) = changes.iter().find_map(|c| match c {
                            s::Change::Entry(e) => Some((e.key.clone(), e.conversation.clone())),
                            _ => None,
                        }).ok_or(Error::Protocol)?;
                        found = Some(s::FoundMail { entry, thread, changes });
                    }
                }
                if !verified { return Err(at("client at IMAP FETCH Message-ID")(Error::Protocol)); }
            }
            Ok(found)
        })
    }
    fn compose_headers<'a>(&'a self, key: &'a str) -> s::Call<'a, s::MailHeaders> {
        Box::pin(async move {
            let mut st = self.state.lock().await;
            let (stream, folder, g, uid) = self.resolve(&mut st.wire, key).await?;

            if st.wire.examine(&folder.name).await?.0 != g {
                return Err(Error::InvalidCheckpoint);
            }

            for d in st.wire.query(&format!("UID FETCH {uid} (UID FLAGS INTERNALDATE RFC822.SIZE BODYSTRUCTURE BODY.PEEK[HEADER])")).await?.data{
            if let Data::Fetch{items,..}=d && mime::flags(items.as_ref()).is_some_and(|v|v.0==uid){
                for ch in mime::header(self.authserv.as_deref(), &self.account,stream,g,items.as_ref())?{if let s::Change::MailHeaders{headers,..}=ch{return Ok(headers)}}
            }
        }
            Err(Error::Gone)
        })
    }
    fn close(&self) -> s::Call<'_, ()> {
        // (Dropped, its connection waits for the account's next work, or is closed.)
        Box::pin(async { Ok(()) })
    }
    fn write_folders(&self) -> s::Call<'_, Vec<s::WritableFolder>> {
        Box::pin(self.writable_folders())
    }
    fn move_witness<'a>(&'a self, key: &'a str, dest: &'a str) -> s::Call<'a, String> {
        Box::pin(self.witness(key, dest))
    }
    fn locate_move<'a>(
        &'a self,
        key: &'a str,
        dest: &'a str,
        witness: &'a str,
    ) -> s::Call<'a, s::MoveLocation> {
        Box::pin(self.recover_move(key, dest, witness))
    }
    fn move_witnesses<'a>(&'a self, keys: &'a [String], dest: &'a str) -> s::Call<'a, Vec<String>> {
        Box::pin(self.witnesses(keys, dest))
    }
    fn apply(&self, op: s::BoundOperation) -> s::Call<'_, s::ApplyReport> {
        Box::pin(self.apply_bound(op))
    }
    fn save_draft<'a>(&'a self, raw: &'a [u8], _thread: Option<&'a str>, previous: Option<&'a s::DraftCopy>) -> s::Call<'a, s::DraftCopy> {
        Box::pin(self.save_draft_copy(raw, previous))
    }
    fn check_draft<'a>(&'a self, copy: &'a s::DraftCopy, mid: &'a str, _marker: Option<&'a str>) -> s::Call<'a, s::DraftCheck> {
        Box::pin(self.check_draft_copy(copy, mid))
    }
    fn find_draft<'a>(&'a self, mid: &'a str, marker: Option<&'a str>) -> s::Call<'a, Option<s::DraftCopy>> {
        Box::pin(self.find_draft_copy(mid, marker))
    }
    fn draft_of<'a>(&'a self, entry: &'a str) -> s::Call<'a, Option<s::DraftCopy>> {
        Box::pin(async move {
            let stands = self.draft_stands(&mut self.state.lock().await.wire, entry).await?;
            Ok(stands.then(|| s::DraftCopy { server: entry.to_owned(), entry: entry.to_owned() }))
        })
    }
    fn delete_draft<'a>(&'a self, entry: &'a str) -> s::Call<'a, ()> {
        Box::pin(self.remove_draft(entry))
    }
    /// Round 13: the server's own SEARCH in one folder, newest first (the highest UIDs), at most
    /// `limit`. Strings must be ASCII here (a quoted string; non-ASCII: Unsupported).
    fn search(&self, q: s::RemoteQuery) -> s::Call<'_, s::HitPage> {
        Box::pin(async move {
            let key = q.collection.clone().ok_or(Error::Unsupported)?;
            let f = self.folders.get(&key).ok_or(Error::Gone)?;
            let quote = |v: &str| -> Result<String> {
                if v.is_empty() || !v.is_ascii() || v.chars().any(char::is_control) {
                    return Err(Error::Unsupported);
                }
                Ok(format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"")))
            };
            // An IMAP date (RFC 3501 date: d-Mon-yyyy) of a UTC instant (civil from days).
            let day = |ms: i64| {
                let z = ms.div_euclid(86_400_000) + 719_468;
                let era = z.div_euclid(146_097);
                let doe = z - era * 146_097;
                let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
                let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
                let mp = (5 * doy + 2) / 153;
                let d = doy - (153 * mp + 2) / 5 + 1;
                let m = if mp < 10 { mp + 3 } else { mp - 9 };
                let y = yoe + era * 400 + i64::from(m <= 2);
                const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
                format!("{d}-{}-{y}", M[(m as usize).clamp(1, 12) - 1])
            };
            let mut keys = vec![];
            for t in &q.text {
                keys.push(format!("TEXT {}", quote(t)?));
            }
            for (name, list) in [("FROM", &q.from), ("TO", &q.to), ("SUBJECT", &q.subject)] {
                for v in list {
                    keys.push(format!("{name} {}", quote(v)?));
                }
            }
            if let Some(b) = q.before_ms {
                keys.push(format!("BEFORE {}", day(b)));
            }
            if let Some(a) = q.after_ms {
                keys.push(format!("SINCE {}", day(a)));
            }
            match q.unread {
                Some(true) => keys.push("UNSEEN".into()),
                Some(false) => keys.push("SEEN".into()),
                None => {}
            }
            match q.starred {
                Some(true) => keys.push("FLAGGED".into()),
                Some(false) => keys.push("UNFLAGGED".into()),
                None => {}
            }
            if keys.is_empty() {
                keys.push("ALL".into());
            }
            let mut st = self.state.lock().await;
            let (uv, _) = st.wire.examine(&f.name).await?;
            let mut uids = if f.all_mail && q.collection_scope {
                // The displayed Archive is narrower than the All Mail UID namespace. Apply
                // this on the server before LIMIT so newer Inbox mail cannot hide older hits.
                st.wire.gmail_archive_search(&keys.join(" ")).await?
            } else {
                st.wire.search_uids(&format!("UID SEARCH {}", keys.join(" "))).await?
            };
            // The next pull examines its own folder again.
            st.plan = None;
            uids.sort_unstable();
            let total = uids.len();
            let take = q.limit.clamp(1, 1000);
            let uids: Vec<_> = uids.into_iter().rev().take(take).collect();
            let entries = if self.gmail() {
                let mut entries = Vec::new();
                for batch in uids.chunks(64) {
                    entries.extend(st.wire.gmail_messages(batch).await?.iter().filter(|m| batch.contains(&m.uid)).map(|m|self.gmail_entry(m)));
                }
                entries
            } else { uids.iter().map(|u| format!("{key}:{uv}:{u}")).collect() };
            Ok(s::HitPage { entries, continuation: None, complete: total <= take })
        })
    }
    fn place_counts<'a>(&'a self, collections: &'a [String]) -> s::Call<'a, Vec<(String, u64, u64, bool)>> {
        Box::pin(async move {
            let mut st = self.state.lock().await;
            let mut out = vec![];
            for c in collections.iter().take(64) {
                let Some(f) = self.folders.get(c) else { continue };
                let (_, exists, _) = st.wire.examine_state(&f.name).await?;
                let unseen = if exists == 0 { 0 } else { st.wire.search_uids("UID SEARCH UNSEEN").await?.len() as u64 };
                out.push((c.clone(), u64::from(exists), unseen, false));
            }
            // The next pull examines its own folder again.
            st.plan = None;
            Ok(out)
        })
    }
    fn reread<'a>(&'a self, entry: &'a str) -> s::Call<'a, Vec<s::Change>> {
        Box::pin(async move {
            let mut st = self.state.lock().await;
            let (stream, folder, g, uid) = self.resolve(&mut st.wire, entry).await?;

            if st.wire.examine(&folder.name).await?.0 != g {
                return Err(Error::Gone);
            }

            let mut result = if self.gmail() { self.gmail_fetch(&mut st,stream,g,&[uid],true).await? } else { self.fetch_headers(&mut st,stream,g,&[uid]).await? };
            if let Some(mut changes) = result.remove(&uid) {
                for c in &changes {
                    if let s::Change::Problem { reason, .. } = c
                        && let Some((code, place)) = reason.split_once(" at ")
                        && code != "headerTooLarge"
                    {
                        let domain = s::ProviderFailure::shape(place).domain;
                        let (kind, code) = match code {
                            "messageTooLarge" => (s::FailureKind::Limit, "messageTooLarge"),
                            "unreadableHeader" => (s::FailureKind::InvalidResponse, "unreadableHeader"),
                            "unreadableStructure" => (s::FailureKind::InvalidResponse, "unreadableStructure"),
                            _ => (s::FailureKind::InvalidResponse, "unreadableMessage"),
                        };
                        return Err(Error::Provider(s::ProviderFailure { domain, ..s::ProviderFailure::local(kind, code) }));
                    }
                }
                if !self.gmail() { changes.insert(0, s::Change::RemoveEntry(entry.to_owned())); }
                return Ok(changes);
            }
            Err(Error::Gone)
        })
    }
    fn one_click_check<'a>(&'a self, entry: &'a str) -> s::Call<'a, Option<String>> {
        Box::pin(async move {
            let mut st = self.state.lock().await;
            let (_, folder, g, uid) = self.resolve(&mut st.wire, entry).await?;

            if st.wire.examine(&folder.name).await?.0 != g {
                return Err(Error::InvalidCheckpoint);
            }
            let mut raw: Vec<u8> = vec![];
            for d in st.wire.query(&format!("UID FETCH {uid} (UID BODY.PEEK[HEADER])")).await?.data {
                if let Data::Fetch { items, .. } = d
                    && mime::flags(items.as_ref()).is_none_or(|v| v.0 == uid)
                    && let Some(h) = items.as_ref().iter().find_map(|x| match x {
                        Item::BodyExt { section: Some(Section::Header(None)), data, .. } => data.0.as_ref().map(|v| v.as_ref().to_vec()),
                        _ => None,
                    })
                {
                    raw = h;
                }
            }
            drop(st);
            let fields = s::header_fields(&raw[..raw.len().min(256 * 1024)]);
            let pick = |name: &str| fields.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect::<Vec<_>>();
            // The account's own server: an authserv-id under its registrable domain (a test
            // profile's loopback server: its own host name or localhost).
            let trusted = |id: &str| {
                self.authserv.as_deref().is_some_and(|mine| mime::signed_by(mine, id))
                    || (self.test && (id.eq_ignore_ascii_case(&self.host) || id.eq_ignore_ascii_case("localhost")))
            };
            Ok(s::domain::one_click_signed(&pick("DKIM-Signature"), &mime::results_of(self.authserv.as_deref(), &fields), trusted))
        })
    }
    fn sent_at<'a>(&'a self, date: i64, sent: &'a str, near: bool) -> s::Call<'a, Vec<String>> {
        Box::pin(async move {
            let f = self.folders.get(sent).ok_or(Error::Gone)?;
            // (It searches by the day: there is no nearer.)
            if near {
                return Ok(vec![]);
            }
            let mut st = self.state.lock().await;
            let (g, _) = st.wire.examine(&f.name).await?;
            // It came there when it was sent, a day's room each way for the server's clock and the zone.
            // An old one isn't lost behind all that was sent since. And the newest: one filed later.
            let (since, before) = (imap_day(date * 1000), imap_day((date + 3 * 86_400) * 1000));
            let mut uids = st.wire.search_uids(&format!("UID SEARCH SINCE {since} BEFORE {before}")).await?;
            uids.sort_unstable_by(|a, b| b.cmp(a));
            uids.truncate(500);
            let mut newest = st.wire.search_uids(&format!("UID SEARCH SINCE {before}")).await?;
            newest.sort_unstable_by(|a, b| b.cmp(a));
            uids.extend(newest.into_iter().take(100));
            let mut hits = vec![];
            // (Some servers refuse a long line.)
            for some in uids.chunks(100) {
                let set = some.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
                for d in st.wire.query(&format!("UID FETCH {set} (UID BODY.PEEK[HEADER.FIELDS (DATE)])")).await?.data {
                    let Data::Fetch { items, .. } = d else { continue };
                    let uid = items.as_ref().iter().find_map(|i| if let Item::Uid(n) = i { Some(n.get()) } else { None });
                    let said = items.as_ref().iter().find_map(|i| if let Item::BodyExt { data, .. } = i { data.0.as_ref().and_then(|b| same::date_of(b.as_ref())) } else { None });
                    if said == Some(date) {
                        hits.extend(uid);
                    }
                }
            }
            hits.sort_unstable_by(|a, b| b.cmp(a));
            let mut out = vec![];
            for uid in hits {
                out.push(self.copy_identity(&mut st.wire, sent, g, uid).await?.entry);
            }
            Ok(out)
        })
    }
    fn sent_elsewhere<'a>(&'a self, entries: &'a [String], mids: &'a [String], looks: &'a [s::SentLook], sent: &'a str) -> s::Call<'a, Option<(String, bool)>> {
        Box::pin(async move {
            // A copy still in its folder is still a draft: not sent from anywhere.
            for e in entries {
                if self.draft_stands(&mut self.state.lock().await.wire, e).await? {
                    return Ok(None);
                }
            }
            let Some(f) = self.folders.get(sent) else { return Ok(None) };
            for m in mids {
                if let Some(found) = s::Source::find_mail(self, m, sent).await? {
                    return Ok(Some((found.entry, false)));
                }
            }
            // No Message-ID to go by: in Sent since the copy was made, to the same people, with the
            // same subject (compared here: a server may not take one that isn't plain ASCII).
            for l in looks {
                let clean = |v: &str| v.is_ascii() && !v.is_empty() && !v.contains(['"', '\\', '\r', '\n']);
                if l.subject.trim().is_empty() || l.to.is_empty() || !l.to.iter().all(|t| clean(t)) {
                    continue;
                }
                let day = imap_day(l.after_ms);
                let to: String = l.to.iter().map(|t| format!(" TO \"{t}\"")).collect();
                let mut st = self.state.lock().await;
                let (g, _) = st.wire.examine(&f.name).await?;
                let mut uids = st.wire.search_uids(&format!("UID SEARCH SINCE {day}{to}")).await?;
                uids.sort_unstable_by(|a, b| b.cmp(a));
                uids.truncate(25);
                if uids.is_empty() {
                    continue;
                }
                let set = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
                let mut same = None;
                for d in st.wire.query(&format!("UID FETCH {set} (UID INTERNALDATE BODY.PEEK[HEADER.FIELDS (SUBJECT)])")).await?.data {
                    let Data::Fetch { items, .. } = d else { continue };
                    let (mut uid, mut at, mut subject) = (None, None, None);
                    for i in items.as_ref() {
                        match i {
                            Item::Uid(n) => uid = Some(n.get()),
                            Item::InternalDate(t) => at = Some(t.as_ref().timestamp_millis()),
                            Item::BodyExt { data, .. } => subject = data.0.as_ref().and_then(|b| mail_parser::MessageParser::new().parse_headers(b.as_ref())).and_then(|m| m.subject().map(str::to_owned)),
                            _ => {}
                        }
                    }
                    if subject.is_some_and(|v| v.trim() == l.subject.trim()) && at.is_some_and(|t| t + 60_000 >= l.after_ms) {
                        same = same.max(uid);
                    }
                }
                if let Some(uid) = same {
                    let copy = self.copy_identity(&mut st.wire,sent,g,uid).await?;
                    return Ok(Some((copy.entry, true)));
                }
            }
            Ok(None)
        })
    }
    fn probe(&self, r: s::ProbeRequest) -> s::Call<'_, s::Evidence> {
        Box::pin(async move {
            let mut st = self.state.lock().await;
            let mut changes = vec![];
            for t in r.targets {
                if self.gmail() && let Some(id) = self.gmail_id(&t.key) {
                    let (stream, _, _, uid) = match self.gmail_address(&mut st.wire,id,None).await {
                        Ok(v) => v, Err(Error::Gone) => return Ok(s::Evidence::Absent), Err(e) => return Err(e),
                    };
                    let records = st.wire.gmail_messages(&[uid]).await?;
                    let m = records.iter().find(|m| m.uid == uid && m.message == id).ok_or(Error::Uncertain)?;
                    changes.push(self.placement(m,stream));
                    continue;
                }
                let (folder, generation, uid) = self.locate(&t.key)?;
                if st.wire.examine(&folder.name).await?.0 != generation {
                    return Err(Error::InvalidCheckpoint);
                }
                let facts = st
                    .wire
                    .query(&format!("UID FETCH {uid} (UID FLAGS)"))
                    .await?
                    .data
                    .into_iter()
                    .find_map(|d| match d {
                        Data::Fetch { items, .. } => {
                            mime::flags(items.as_ref()).filter(|x| x.0 == uid)
                        }
                        _ => None,
                    });
                let Some((_, unread, starred)) = facts else {
                    return Ok(s::Evidence::Absent);
                };
                changes.push(s::Change::Placements {
                    collections: vec![t.key.rsplitn(3, ':').nth(2).ok_or(Error::Protocol)?.into()],
                    entry: t.key,
                    unread,
                    starred,
                });
            }
            Ok(s::Evidence::Present(changes))
        })
    }
}
/// Whether `uid` falls inside a sorted, coalesced slice of inclusive `(lo, hi)` UID ranges.
fn in_ranges(ranges: &[(u32, u32)], uid: u32) -> bool {
    let idx = ranges.partition_point(|&(lo, _)| lo <= uid);
    idx > 0 && uid <= ranges[idx - 1].1
}

/// Total number of distinct UIDs covered by a sorted, disjoint slice of inclusive `(lo, hi)` ranges.
pub(crate) fn range_count(ranges: &[(u32, u32)]) -> Option<u64> {
    let mut total = 0u64;
    for &(lo, hi) in ranges {
        if lo == 0 || lo > hi {
            return None;
        }
        total = total.checked_add(u64::from(hi - lo) + 1)?;
    }
    Some(total)
}

/// Whether `uid` is in a sequence set a server sent (`*` read as `high`, the largest here).
fn in_set(set: &SequenceSet, uid: u32, high: u32) -> bool {
    use imap_next::imap_types::sequence::{SeqOrUid, Sequence};
    let v = |x: &SeqOrUid| match x {
        SeqOrUid::Value(n) => n.get(),
        SeqOrUid::Asterisk => high,
    };
    set.0.as_ref().iter().any(|s| match s {
        Sequence::Single(a) => v(a) == uid,
        Sequence::Range(a, b) => (v(a).min(v(b))..=v(a).max(v(b))).contains(&uid),
    })
}

/// Partition `1..=high` into disjoint inclusive UID ranges covering at most `chunk` known UIDs
/// each (expects `known` sorted ascending). Every UID in `1..=high` belongs to exactly one range.
fn quick_ranges(known: impl IntoIterator<Item = u32>, high: u32, chunk: usize) -> Vec<(u32, u32)> {
    if high == 0 || chunk == 0 {
        return vec![];
    }
    let mut ranges = Vec::new();
    let mut lo = Some(1u32);
    let mut count = 0usize;
    for u in known {
        if u > high {
            break;
        }
        count += 1;
        if count >= chunk {
            if let Some(start) = lo {
                ranges.push((start, u));
            }
            lo = u.checked_add(1).filter(|&next| next <= high);
            count = 0;
        }
    }
    if let Some(start) = lo {
        ranges.push((start, high));
    }
    ranges
}

/// An IMAP SEARCH date ("26-Nov-2026") for a UTC time in milliseconds, the day before to allow
/// for the server's zone (round 11).
fn imap_day(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000) - 1;
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{d:02}-{}-{y}", M[(m - 1).clamp(0, 11) as usize])
}

#[cfg(test)]
mod stand_tests {
    use super::*;

    #[test]
    fn what_came_since_the_round_is_news() {
        let seen = |c: &str| s::Progress { checkpoint: Some(c.into()), continuation: None };
        let stand = |generation, next, modseq| Stand { generation, next, modseq };
        let round = seen("7:40:900");
        assert!(!stand(7, Some(41), Some(900)).newer_than(&round), "as the round left it");
        assert!(stand(7, Some(42), Some(901)).newer_than(&round), "new mail");
        assert!(stand(7, Some(41), Some(901)).newer_than(&round), "a mark, a mail moved away");
        assert!(stand(8, Some(1), Some(1)).newer_than(&round), "numbered anew");
        // A server that says less.
        assert!(stand(7, Some(42), None).newer_than(&seen("7:40")));
        assert!(!stand(7, Some(41), None).newer_than(&seen("7:40")));
        assert!(!stand(7, None, None).newer_than(&round));
        // The round isn't over, or there was none: it looks itself.
        assert!(!stand(7, Some(99), Some(999)).newer_than(&s::Progress { checkpoint: Some("7:40:900".into()), continuation: Some("7:40:3".into()) }));
        assert!(!stand(7, Some(99), Some(999)).newer_than(&s::Progress { checkpoint: None, continuation: None }));
    }
}
#[cfg(test)]
mod quick_plan_tests {
    use super::{internal_date, quick_ranges};

    /// A sent message's copy is dated when it went, to the second it went in, never later.
    #[test]
    fn a_filed_copy_is_dated_when_it_was_sent() {
        let sent = 1_798_133_532_999;
        assert_eq!(internal_date(sent).expect("a date").as_ref().timestamp_millis(), 1_798_133_532_000);
        assert!(internal_date(i64::MAX).is_none());
    }

    #[test]
    fn partitions_large_uid_space_without_gaps_or_overlap() {
        assert_eq!(quick_ranges(1..=10, 10, 50_000), vec![(1, 10)]);
        assert_eq!(quick_ranges(1..=117_955, 144_290, 50_000), vec![(1, 50_000), (50_001, 100_000), (100_001, 144_290)]);
        assert_eq!(quick_ranges([2, 5, 10, 20], 20, 2), vec![(1, 5), (6, 20)]);
        assert_eq!(quick_ranges([2, 5, 10, 20], 25, 2), vec![(1, 5), (6, 20), (21, 25)]);
        assert_eq!(quick_ranges(std::iter::empty(), 100, 50_000), vec![(1, 100)]);
        assert_eq!(quick_ranges([u32::MAX], u32::MAX, 1), vec![(1, u32::MAX)]);
    }
}

#[cfg(test)]
mod vanished_reconcile_tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Mutex as StdMutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[derive(Clone, Debug)]
    struct MockMsg {
        uid: u32,
        modseq: u64,
        seen: bool,
        flagged: bool,
        /// Gmail-only fields when mock server advertises X-GM-EXT-1.
        msgid: u64,
        thrid: u64,
        labels: Vec<String>,
    }

    #[derive(Clone, Debug)]
    struct MockFolder {
        name: String,
        attrs: String,
        uidvalidity: u32,
        highestmodseq: u64,
        msgs: BTreeMap<u32, MockMsg>,
    }

    #[derive(Clone, Debug, Default)]
    enum EsearchQuirk {
        #[default]
        Normal,
        /// Split `ALL` across multiple `* ESEARCH` lines.
        InPieces,
        /// Omit the highest live UID from `ALL` (wrong count).
        WrongCountOmitLast,
        /// Replace one live UID with a bogus UID not in `here` or `new` (same count, wrong set).
        SameCountWrongUid(u32),
        /// Refuse `UID SEARCH RETURN (ALL) ALL` with `NO`.
        RefuseNo,
        /// Refuse `UID SEARCH RETURN (ALL) ALL` with a custom tagged NO/BAD suffix (e.g. `[LIMIT] ...`).
        RefuseLine(&'static str),
        /// Answer `UID SEARCH RETURN (ALL) ALL` with `* BYE` and close the connection.
        Bye,
        /// Drop the connection immediately on `UID SEARCH RETURN (ALL) ALL`.
        Cut,
        /// Read `UID SEARCH RETURN (ALL) ALL` and stay completely silent until the client times out.
        Silence,
        /// Answer `UID SEARCH RETURN (ALL) ALL` with a plain `* SEARCH ...` line instead of `* ESEARCH`.
        PlainSearch,
        /// Mutate the folder by adding a new message between `EXAMINE` and `UID SEARCH RETURN (ALL) ALL`.
        ArriveBeforeEsearch { msg: MockMsg, send_untagged_exists: bool },
        /// Mutate the folder on each consecutive `UID SEARCH RETURN (ALL) ALL` (popping front each time).
        ArriveSequence { arrivals: VecDeque<MockMsg>, send_untagged_exists: bool },
        /// Emit > 200,000 ranges followed by `G OK` to exceed `MAX_ESEARCH_RANGES`.
        TooManyRanges,
        /// Emit an unknown line in the middle of a multi-line ESEARCH reply before `G OK`.
        UnknownLineInMiddle { untagged: bool },
    }

    #[derive(Clone, Debug)]
    struct MockState {
        caps: String,
        folders: BTreeMap<String, MockFolder>,
        /// Optional phantom FETCH emitted on CHANGEDSINCE even for an already-expunged UID.
        phantom_changedsince_fetch: Option<(u32, bool, bool)>,
        /// Optional silent double-mutation fired once right after EXAMINE INBOX returns:
        /// `(expunge_uid, arrive_msg, keep_in_all_mail)`.
        post_examine_silent_swap: Option<(u32, MockMsg, bool)>,
        esearch_quirk: EsearchQuirk,
        esearch_quirk_once: bool,
        commands: Vec<String>,
        connections: usize,
    }

    fn format_ranges(uids: &[u32]) -> String {
        if uids.is_empty() {
            return String::new();
        }
        let mut parts = Vec::new();
        let mut lo = uids[0];
        let mut hi = uids[0];
        for &u in &uids[1..] {
            if u == hi + 1 {
                hi = u;
            } else {
                parts.push(if lo == hi { format!("{lo}") } else { format!("{lo}:{hi}") });
                lo = u;
                hi = u;
            }
        }
        parts.push(if lo == hi { format!("{lo}") } else { format!("{lo}:{hi}") });
        parts.join(",")
    }

    fn parse_uid_set_tokens(set: &str, max_uid: u32) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for part in set.split(',') {
            let (a, b) = part.split_once(':').unwrap_or((part, part));
            let lo = if a == "*" { max_uid } else { a.parse().unwrap_or(0) };
            let hi = if b == "*" { max_uid } else { b.parse().unwrap_or(0) };
            if lo > 0 && hi > 0 {
                out.push((lo.min(hi), lo.max(hi)));
            }
        }
        out
    }

    fn flags_str(m: &MockMsg) -> String {
        let mut f = Vec::new();
        if m.seen {
            f.push(r"\Seen");
        }
        if m.flagged {
            f.push(r"\Flagged");
        }
        f.join(" ")
    }

    fn labels_str(m: &MockMsg) -> String {
        m.labels
            .iter()
            .map(|l| if l.starts_with('\\') { l.clone() } else { format!("\"{l}\"") })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[derive(Clone, Copy, Debug)]
    enum QuickOverflow {
        /// Send > 100,000 `* SEARCH` lines (plus tagged `OK`) to `UID SEARCH UID ...` so
        /// `Wire::search_uids` returns `Err(Error::Limit)` mid-reply.
        NewSearch,
        /// Send > 100,000 `* FETCH` lines (plus tagged `OK`) to `UID FETCH ... CHANGEDSINCE ...`
        /// so `Wire::query` returns `Err(Error::Limit)` mid-reply.
        ChangedSince,
    }

    async fn start_mock(
        state: Arc<StdMutex<MockState>>,
    ) -> std::result::Result<(Config, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
        start_mock_with_overflow(state, None).await
    }

    async fn start_mock_with_overflow(
        state: Arc<StdMutex<MockState>>,
        overflow: Option<QuickOverflow>,
    ) -> std::result::Result<(Config, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()])?;
        let cert_der = rustls::pki_types::CertificateDer::from(cert.cert.der().to_vec());
        let key_der = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der())?;
        let tls_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls_cfg));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();

        let task = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let state = state.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else { return };
                    let mut r = BufReader::new(tls);
                    let caps = {
                        let mut st = state.lock().unwrap();
                        st.connections += 1;
                        st.caps.clone()
                    };
                    let _ = r
                        .get_mut()
                        .write_all(format!("* OK [CAPABILITY {caps}] ready\r\n").as_bytes())
                        .await;
                    let mut selected: Option<String> = None;
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match r.read_line(&mut line).await {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {}
                        }
                        let trimmed = line.trim_end_matches(['\r', '\n']);
                        let Some((tag, cmd)) = trimmed.split_once(' ') else { continue };
                        let upper = cmd.to_ascii_uppercase();
                        let (reply, close, hang) = {
                            let mut st = state.lock().unwrap();
                            st.commands.push(cmd.to_owned());
                            if upper.starts_with("LOGIN ") {
                                (format!("{tag} OK [CAPABILITY {}] logged in\r\n", st.caps), false, false)
                            } else if upper == "CAPABILITY" {
                                (format!("* CAPABILITY {}\r\n{tag} OK done\r\n", st.caps), false, false)
                            } else if upper.starts_with("ENABLE ") {
                                (format!("* ENABLED CONDSTORE\r\n{tag} OK enabled\r\n"), false, false)
                            } else if upper.starts_with("LIST ") {
                                let mut out = String::new();
                                for f in st.folders.values() {
                                    out.push_str(&format!(
                                        "* LIST ({}) \"/\" \"{}\"\r\n",
                                        f.attrs, f.name
                                    ));
                                }
                                out.push_str(&format!("{tag} OK LIST done\r\n"));
                                (out, false, false)
                            } else if upper.starts_with("EXAMINE ") {
                                let name = cmd[8..].trim().trim_matches('"').to_owned();
                                selected = Some(name.clone());
                                let out = if let Some(f) = st.folders.get(&name) {
                                    let next_uid = f.msgs.keys().next_back().copied().unwrap_or(0) + 1;
                                    format!(
                                        "* {} EXISTS\r\n* OK [UIDVALIDITY {}] ok\r\n* OK [UIDNEXT {}] ok\r\n* OK [HIGHESTMODSEQ {}] ok\r\n{tag} OK [READ-ONLY] EXAMINE done\r\n",
                                        f.msgs.len(),
                                        f.uidvalidity,
                                        next_uid,
                                        f.highestmodseq
                                    )
                                } else {
                                    format!("{tag} NO missing folder\r\n")
                                };
                                if name == "INBOX"
                                    && let Some((expunge_uid, arrive_msg, keep_in_all_mail)) =
                                        st.post_examine_silent_swap.take()
                                {
                                    if let Some(f) = st.folders.get_mut("INBOX") {
                                        f.msgs.remove(&expunge_uid);
                                        f.highestmodseq = f.highestmodseq.max(arrive_msg.modseq);
                                        f.msgs.insert(arrive_msg.uid, arrive_msg.clone());
                                    }
                                    if let Some(am) = st.folders.get_mut("[Gmail]/All Mail") {
                                        if keep_in_all_mail {
                                            if let Some(m) = am.msgs.get_mut(&(expunge_uid + 500)) {
                                                m.labels.clear();
                                                m.modseq = arrive_msg.modseq;
                                            }
                                        } else {
                                            am.msgs.remove(&(expunge_uid + 500));
                                        }
                                        let mut am_new = arrive_msg.clone();
                                        am_new.uid += 500;
                                        am.highestmodseq = am.highestmodseq.max(am_new.modseq);
                                        am.msgs.insert(am_new.uid, am_new);
                                    }
                                }
                                (out, false, false)
                            } else if upper.starts_with("STATUS ") {
                                let name = cmd[7..].split(" (").next().unwrap_or("").trim().trim_matches('"');
                                let unseen = st
                                    .folders
                                    .get(name)
                                    .map(|f| f.msgs.values().filter(|m| !m.seen).count())
                                    .unwrap_or(0);
                                (format!("* STATUS \"{name}\" (UNSEEN {unseen})\r\n{tag} OK STATUS done\r\n"), false, false)
                            } else if upper == "UID SEARCH RETURN (ALL) ALL" {
                                let folder_name = selected.clone().unwrap_or_default();
                                let mut untagged_prefix = String::new();
                                let quirk = if let EsearchQuirk::ArriveSequence {
                                    ref mut arrivals,
                                    send_untagged_exists,
                                } = st.esearch_quirk
                                {
                                    if let Some(msg) = arrivals.pop_front() {
                                        EsearchQuirk::ArriveBeforeEsearch {
                                            msg,
                                            send_untagged_exists,
                                        }
                                    } else {
                                        EsearchQuirk::Normal
                                    }
                                } else if st.esearch_quirk_once {
                                    std::mem::take(&mut st.esearch_quirk)
                                } else {
                                    st.esearch_quirk.clone()
                                };
                                if let EsearchQuirk::ArriveBeforeEsearch { ref msg, send_untagged_exists } = quirk
                                    && let Some(f) = st.folders.get_mut(&folder_name)
                                {
                                    f.highestmodseq = f.highestmodseq.max(msg.modseq);
                                    f.msgs.insert(msg.uid, msg.clone());
                                    if send_untagged_exists {
                                        untagged_prefix = format!("* {} EXISTS\r\n", f.msgs.len());
                                    }
                                }
                                let uids: Vec<u32> = st
                                    .folders
                                    .get(&folder_name)
                                    .map(|f| f.msgs.keys().copied().collect())
                                    .unwrap_or_default();
                                match quirk {
                                    EsearchQuirk::RefuseNo => {
                                        (format!("{tag} NO ESEARCH refused\r\n"), false, false)
                                    }
                                    EsearchQuirk::RefuseLine(suffix) => {
                                        (format!("{tag} {suffix}\r\n"), false, false)
                                    }
                                    EsearchQuirk::Bye => {
                                        ("* BYE server busy\r\n".into(), true, false)
                                    }
                                    EsearchQuirk::Cut => (String::new(), true, false),
                                    EsearchQuirk::Silence => (String::new(), false, true),
                                    EsearchQuirk::PlainSearch => {
                                        let r_str = if uids.is_empty() {
                                            format!("* SEARCH\r\n{tag} OK done\r\n")
                                        } else {
                                            let list = uids
                                                .iter()
                                                .map(u32::to_string)
                                                .collect::<Vec<_>>()
                                                .join(" ");
                                            format!("* SEARCH {list}\r\n{tag} OK done\r\n")
                                        };
                                        (r_str, false, false)
                                    }
                                    EsearchQuirk::WrongCountOmitLast => {
                                        let trimmed_uids = &uids[..uids.len().saturating_sub(1)];
                                        let r_str = if trimmed_uids.is_empty() {
                                            format!("* ESEARCH (TAG \"{tag}\") UID\r\n{tag} OK done\r\n")
                                        } else {
                                            format!(
                                                "* ESEARCH (TAG \"{tag}\") UID ALL {}\r\n{tag} OK done\r\n",
                                                format_ranges(trimmed_uids)
                                            )
                                        };
                                        (r_str, false, false)
                                    }
                                    EsearchQuirk::SameCountWrongUid(bogus) => {
                                        let mut altered = uids[..uids.len().saturating_sub(1)].to_vec();
                                        altered.push(bogus);
                                        altered.sort_unstable();
                                        let r_str = format!(
                                            "* ESEARCH (TAG \"{tag}\") UID ALL {}\r\n{tag} OK done\r\n",
                                            format_ranges(&altered)
                                        );
                                        (r_str, false, false)
                                    }
                                    EsearchQuirk::InPieces => {
                                        let mid = uids.len() / 2;
                                        let p1 = format_ranges(&uids[..mid]);
                                        let p2 = format_ranges(&uids[mid..]);
                                        let mut out = String::new();
                                        if !p2.is_empty() {
                                            out.push_str(&format!("* ESEARCH (TAG \"{tag}\") UID ALL {p2}\r\n"));
                                        }
                                        if !p1.is_empty() {
                                            out.push_str(&format!("* ESEARCH (TAG \"{tag}\") UID ALL {p1}\r\n"));
                                        }
                                        if out.is_empty() {
                                            out.push_str(&format!("* ESEARCH (TAG \"{tag}\") UID\r\n"));
                                        }
                                        out.push_str(&format!("{tag} OK done\r\n"));
                                        (out, false, false)
                                    }
                                    EsearchQuirk::TooManyRanges => {
                                        let mut all = String::with_capacity(1_600_000);
                                        for i in 0..200_005u32 {
                                            if i > 0 {
                                                all.push(',');
                                            }
                                            use std::fmt::Write as _;
                                            let _ = write!(all, "{}", i * 2 + 1);
                                        }
                                        (format!("* ESEARCH (TAG \"{tag}\") UID ALL {all}\r\n{tag} OK done\r\n"), false, false)
                                    }
                                    EsearchQuirk::UnknownLineInMiddle { untagged } => {
                                        let mid = uids.len() / 2;
                                        let p1 = format_ranges(&uids[..mid]);
                                        let p2 = format_ranges(&uids[mid..]);
                                        let weird = if untagged {
                                            "* UNKNOWN_EXTENSION foo bar\r\n"
                                        } else {
                                            "UNKNOWN_LINE_WITHOUT_STAR foo bar\r\n"
                                        };
                                        (format!(
                                            "* ESEARCH (TAG \"{tag}\") UID ALL {p1}\r\n\
                                             {weird}\
                                             * ESEARCH (TAG \"{tag}\") UID ALL {p2}\r\n\
                                             {tag} OK done\r\n"
                                        ), false, false)
                                    }
                                    EsearchQuirk::Normal
                                    | EsearchQuirk::ArriveBeforeEsearch { .. }
                                    | EsearchQuirk::ArriveSequence { .. } => {
                                        let r_str = if uids.is_empty() {
                                            format!("{untagged_prefix}* ESEARCH (TAG \"{tag}\") UID\r\n{tag} OK done\r\n")
                                        } else {
                                            format!(
                                                "{untagged_prefix}* ESEARCH (TAG \"{tag}\") UID ALL {}\r\n{tag} OK done\r\n",
                                                format_ranges(&uids)
                                            )
                                        };
                                        (r_str, false, false)
                                    }
                                }
                            } else if upper.starts_with("UID SEARCH ") {
                                let folder_name = selected.clone().unwrap_or_default();
                                let rest = cmd[11..].trim();
                                let rest_up = rest.to_ascii_uppercase();
                                if matches!(overflow, Some(QuickOverflow::NewSearch))
                                    && rest_up.starts_with("UID ")
                                    && rest_up.contains(":*")
                                {
                                    // Emit >100,000 `* SEARCH` lines plus tagged OK so Wire hits
                                    // `search_lines > reply_items` and returns `Error::Limit`
                                    // while trailing lines and `G OK` remain on the socket.
                                    let mut out = String::with_capacity(100_010 * 13);
                                    for _ in 0..100_005 {
                                        out.push_str("* SEARCH 9\r\n");
                                    }
                                    out.push_str(&format!("{tag} OK SEARCH done\r\n"));
                                    (out, false, false)
                                } else {
                                    let matched: Vec<u32> = if let Some(f) = st.folders.get(&folder_name) {
                                        let max_uid = f.msgs.keys().next_back().copied().unwrap_or(0);
                                        if rest_up == "ALL" {
                                            f.msgs.keys().copied().collect()
                                        } else if let Some(set) = rest_up.strip_prefix("UID ") {
                                            let ranges = parse_uid_set_tokens(set.split_whitespace().next().unwrap_or(""), max_uid);
                                            f.msgs
                                                .keys()
                                                .copied()
                                                .filter(|u| ranges.iter().any(|&(a, b)| (a..=b).contains(u)))
                                                .collect()
                                        } else if let Some(id_s) = rest_up.strip_prefix("X-GM-MSGID ") {
                                            let want: u64 = id_s.trim().parse().unwrap_or(0);
                                            f.msgs
                                                .values()
                                                .filter(|m| m.msgid == want)
                                                .map(|m| m.uid)
                                                .collect()
                                        } else if let Some(seq_set) = rest_up.strip_suffix(" ALL") {
                                            let ranges = parse_uid_set_tokens(seq_set.trim(), f.msgs.len() as u32);
                                            f.msgs
                                                .keys()
                                                .copied()
                                                .enumerate()
                                                .filter(|(idx, _)| {
                                                    let seq = (idx + 1) as u32;
                                                    ranges.iter().any(|&(a, b)| (a..=b).contains(&seq))
                                                })
                                                .map(|(_, u)| u)
                                                .collect()
                                        } else {
                                            f.msgs.keys().copied().collect()
                                        }
                                    } else {
                                        vec![]
                                    };
                                    if matched.is_empty() {
                                        (format!("* SEARCH\r\n{tag} OK SEARCH done\r\n"), false, false)
                                    } else {
                                        let list = matched.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
                                        (format!("* SEARCH {list}\r\n{tag} OK SEARCH done\r\n"), false, false)
                                    }
                                }
                            } else if upper.starts_with("FETCH ") {
                                let folder_name = selected.clone().unwrap_or_default();
                                let rest = cmd[6..].trim();
                                let (set_str, _) = rest.split_once(' ').unwrap_or((rest, ""));
                                let mut out = String::new();
                                if let Some(f) = st.folders.get(&folder_name) {
                                    let ranges = parse_uid_set_tokens(set_str, f.msgs.len() as u32);
                                    for (idx, m) in f.msgs.values().enumerate() {
                                        let seq = (idx + 1) as u32;
                                        if !ranges.iter().any(|&(a, b)| (a..=b).contains(&seq)) {
                                            continue;
                                        }
                                        let fl = flags_str(m);
                                        out.push_str(&format!(
                                            "* {seq} FETCH (UID {} FLAGS ({fl}))\r\n",
                                            m.uid
                                        ));
                                    }
                                }
                                out.push_str(&format!("{tag} OK FETCH done\r\n"));
                                (out, false, false)
                            } else if upper.starts_with("UID FETCH ") {
                                let folder_name = selected.clone().unwrap_or_default();
                                let rest = cmd[10..].trim();
                                let (set_str, items) = rest.split_once(' ').unwrap_or((rest, ""));
                                let items_up = items.to_ascii_uppercase();
                                let changedsince: Option<u64> = items_up.find("CHANGEDSINCE ").and_then(|pos| {
                                    items_up[pos + 13..]
                                        .split(|c: char| !c.is_ascii_digit())
                                        .next()
                                        .and_then(|s| s.parse().ok())
                                });
                                if matches!(overflow, Some(QuickOverflow::ChangedSince))
                                    && changedsince.is_some()
                                {
                                    // Emit >100,000 FETCH lines plus tagged OK so Wire hits
                                    // `reply.data.len() >= reply_items` and returns `Error::Limit`
                                    // while trailing lines and `G OK` remain on the socket.
                                    let mut out = String::with_capacity(100_010 * 28);
                                    for _ in 0..100_005 {
                                        out.push_str("* 2 FETCH (UID 2 FLAGS (\\Flagged))\r\n");
                                    }
                                    out.push_str(&format!("{tag} OK FETCH done\r\n"));
                                    (out, false, false)
                                } else {
                                let phantom = st.phantom_changedsince_fetch;
                                let mut out = String::new();
                                if let Some(f) = st.folders.get(&folder_name) {
                                    let max_uid = f.msgs.keys().next_back().copied().unwrap_or(0);
                                    let ranges = parse_uid_set_tokens(set_str, max_uid);
                                    let mut seq = 0usize;
                                    for m in f.msgs.values() {
                                        seq += 1;
                                        if !ranges.iter().any(|&(a, b)| (a..=b).contains(&m.uid)) {
                                            continue;
                                        }
                                        if let Some(since) = changedsince
                                            && m.modseq <= since
                                        {
                                            continue;
                                        }
                                        let fl = flags_str(m);
                                        if items_up.contains("X-GM-MSGID") {
                                            out.push_str(&format!(
                                                "* {seq} FETCH (UID {} FLAGS ({fl}) X-GM-MSGID {} X-GM-THRID {} X-GM-LABELS ({}))\r\n",
                                                m.uid, m.msgid, m.thrid, labels_str(m)
                                            ));
                                        } else if items_up.contains("BODY.PEEK[HEADER]") {
                                            let hdr = format!(
                                                "From: Sender <s@example.test>\r\n\
                                                 To: User <u@example.test>\r\n\
                                                 Subject: Msg {}\r\n\
                                                 Message-ID: <m-{}@example.test>\r\n\
                                                 Date: Thu, 01 Jan 2026 12:00:00 +0000\r\n\r\n",
                                                m.uid, m.msgid
                                            );
                                            out.push_str(&format!(
                                                "* {seq} FETCH (UID {} FLAGS ({fl}) INTERNALDATE \"01-Jan-2026 12:00:00 +0000\" RFC822.SIZE 256 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" 64 2) BODY[HEADER]<0> {{{}}}\r\n{hdr})\r\n",
                                                m.uid, hdr.len()
                                            ));
                                        } else {
                                            out.push_str(&format!(
                                                "* {seq} FETCH (UID {} FLAGS ({fl}))\r\n",
                                                m.uid
                                            ));
                                        }
                                    }
                                    if let (Some(_since), Some((p_uid, p_seen, p_flagged))) = (changedsince, phantom)
                                        && ranges.iter().any(|&(a, b)| (a..=b).contains(&p_uid))
                                    {
                                        let mut fl = Vec::new();
                                        if p_seen { fl.push(r"\Seen"); }
                                        if p_flagged { fl.push(r"\Flagged"); }
                                        out.push_str(&format!(
                                            "* 999 FETCH (UID {p_uid} FLAGS ({}))\r\n",
                                            fl.join(" ")
                                        ));
                                    }
                                }
                                out.push_str(&format!("{tag} OK FETCH done\r\n"));
                                (out, false, false)
                                }
                            } else if upper == "LOGOUT" {
                                (format!("* BYE\r\n{tag} OK LOGOUT\r\n"), true, false)
                            } else {
                                (format!("{tag} OK done\r\n"), false, false)
                            }
                        };
                        if hang {
                            let mut discard = String::new();
                            let _ = r.read_line(&mut discard).await;
                            break;
                        }
                        if (!reply.is_empty() && r.get_mut().write_all(reply.as_bytes()).await.is_err()) || close {
                            break;
                        }
                    }
                });
            }
        });

        let cfg = Config {
            name: "acct".into(),
            host: "127.0.0.1".into(),
            port,
            tls: Tls::Implicit,
            user: "user@example.test".into(),
            test_ca: None,
            fixture: false,
            xoauth2: false,
            writes: false,
            at: vec![],
        };
        Ok((cfg, task))
    }

    async fn pull_all(
        imap: &Imap,
        stream: &str,
        checkpoint: &str,
    ) -> Result<(Vec<s::Change>, String)> {
        let mut all_changes = Vec::new();
        let mut progress = s::Progress {
            checkpoint: Some(checkpoint.to_owned()),
            continuation: None,
        };
        for _ in 0..32 {
            let page = s::Source::pull(
                imap,
                s::PullRequest {
                    stream: stream.to_owned(),
                    progress: progress.clone(),
                    page_size: 64,
                    new_only: false,
                },
            )
            .await?;
            all_changes.extend(page.changes);
            match page.end {
                s::PageEnd::Complete(ck) => return Ok((all_changes, ck)),
                s::PageEnd::Window(tok) | s::PageEnd::More(tok) => progress.continuation = Some(tok),
                s::PageEnd::Deferred(p) => return Err(Error::Provider(p)),
            }
        }
        Err(Error::Limit)
    }

    fn plain_msg(uid: u32, modseq: u64, seen: bool, flagged: bool) -> MockMsg {
        MockMsg {
            uid,
            modseq,
            seen,
            flagged,
            msgid: 10_000 + u64::from(uid),
            thrid: 20_000 + u64::from(uid),
            labels: vec![],
        }
    }

    fn gmail_msg(uid: u32, modseq: u64, seen: bool, flagged: bool, msgid: u64, labels: &[&str]) -> MockMsg {
        MockMsg {
            uid,
            modseq,
            seen,
            flagged,
            msgid,
            thrid: 50_000 + msgid,
            labels: labels.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn inbox_stream() -> String {
        format!("acct:box:{}", b64("INBOX"))
    }
    fn all_mail_stream() -> String {
        format!("acct:box:{}", b64("[Gmail]/All Mail"))
    }

    #[test]
    fn non_qresync_reconciles_expunges_arrivals_ahead_uids_gone_flag_edits_and_empty_folder()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let inbox = inbox_stream();
            let all_mail = all_mail_stream();

            // (1) Simultaneous expunge + arrival (net exists == here.len()),
            //     plus look_inbox ahead UIDs (top = 12 > high = 10),
            //     plus phantom CHANGEDSINCE FETCH on an already-expunged UID (UID 5),
            //     plus surviving flag change on ahead UID 12.
            {
                let mut msgs = BTreeMap::new();
                for u in 1..=12u32 {
                    if u == 5 {
                        continue; // expunged!
                    }
                    let flagged = u == 12; // flag changed on ahead UID 12
                    let ms = if u == 12 { 502 } else { 500 };
                    msgs.insert(u, plain_msg(u, ms, false, flagged));
                }
                msgs.insert(13, plain_msg(13, 503, false, false)); // arrived! (exists = 12 == here.len())

                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 503,
                            msgs,
                        },
                    )]),
                    phantom_changedsince_fetch: Some((5, true, true)),
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::Normal,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let known: Known = (1..=12u32)
                    .map(|u| (inbox.clone(), format!("{inbox}:1:{u}"), true, false, None))
                    .collect();
                let imap = Imap::connect(&cfg, "pw", known).await?;
                let (changes, ck) = pull_all(&imap, &inbox, "1:10:500").await?;
                assert_eq!(ck, "1:13:503");
                // Must have used ESEARCH RETURN (ALL) ALL and NEVER fallen back to UID SEARCH ALL.
                let cmds = state.lock().unwrap().commands.clone();
                assert!(cmds.iter().any(|c| c == "UID SEARCH RETURN (ALL) ALL"));
                assert!(!cmds.iter().any(|c| c == "UID SEARCH ALL"));

                // Exactly UID 5 removed, zero stale Flags for UID 5, UID 12 starred, ONLY UID 13 fetched.
                let removed: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(removed, vec![format!("{inbox}:1:5")]);
                assert!(
                    !changes.iter().any(|c| matches!(c, s::Change::Flags { entry, .. } if entry.ends_with(":5"))),
                    "must not emit Flags for vanished UID 5"
                );
                assert!(changes.iter().any(|c| matches!(
                    c,
                    s::Change::Flags { entry, unread: true, starred: true } if entry == &format!("{inbox}:1:12")
                )));
                let added: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::Entry(e) => Some(e.key.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(added, vec![format!("{inbox}:1:13")]);
                imap.logout().await;
                task.abort();
            }

            // (2) Ahead UID itself (UID 12 > high 10) is expunged.
            {
                let mut msgs = BTreeMap::new();
                for u in 1..=11u32 {
                    msgs.insert(u, plain_msg(u, 500, false, false));
                }
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 501,
                            msgs,
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::Normal,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let known: Known = (1..=12u32)
                    .map(|u| (inbox.clone(), format!("{inbox}:1:{u}"), true, false, None))
                    .collect();
                let imap = Imap::connect(&cfg, "pw", known).await?;
                let (changes, ck) = pull_all(&imap, &inbox, "1:10:500").await?;
                assert_eq!(ck, "1:12:501");
                assert!(!state.lock().unwrap().commands.iter().any(|c| c == "UID SEARCH ALL"));
                let removed: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(removed, vec![format!("{inbox}:1:12")]);
                imap.logout().await;
                task.abort();
            }

            // (3) Gmail IMAP: archived from INBOX (gone from INBOX, still in [Gmail]/All Mail).
            //     Must emit ForgetImapLocation + updated Placements (NOT RemoveEntry of acct:gm:*!).
            {
                let mut inbox_msgs = BTreeMap::new();
                let mut all_msgs = BTreeMap::new();
                for u in 1..=5u32 {
                    let mid = 9000 + u64::from(u);
                    if u != 3 {
                        inbox_msgs.insert(u, gmail_msg(u, 500, false, false, mid, &[r"\Inbox"]));
                        all_msgs.insert(u + 100, gmail_msg(u + 100, 500, false, false, mid, &[r"\Inbox"]));
                    } else {
                        // Message 9003 archived: removed from INBOX, still in All Mail with no \Inbox label.
                        all_msgs.insert(103, gmail_msg(103, 501, false, false, mid, &[]));
                    }
                }
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH X-GM-EXT-1".into(),
                    folders: BTreeMap::from([
                        (
                            "INBOX".into(),
                            MockFolder {
                                name: "INBOX".into(),
                                attrs: r"\HasNoChildren".into(),
                                uidvalidity: 1,
                                highestmodseq: 501,
                                msgs: inbox_msgs,
                            },
                        ),
                        (
                            "[Gmail]/All Mail".into(),
                            MockFolder {
                                name: "[Gmail]/All Mail".into(),
                                attrs: r"\All".into(),
                                uidvalidity: 2,
                                highestmodseq: 501,
                                msgs: all_msgs,
                            },
                        ),
                    ]),
                    // Also simulate a stale CHANGEDSINCE FETCH for vanished UID 3: must be filtered
                    // out of `changed_labels` so gmail_fetch never requests vanished UID 3.
                    phantom_changedsince_fetch: Some((3, true, true)),
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::Normal,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let known: Known = (1..=5u32)
                    .map(|u| {
                        (
                            inbox.clone(),
                            format!("{inbox}:1:{u}"),
                            true,
                            false,
                            Some(format!("acct:gm:{}", 9000 + u)),
                        )
                    })
                    .collect();
                let imap = Imap::connect(&cfg, "pw", known).await?;
                let (changes, ck) = pull_all(&imap, &inbox, "1:5:500").await?;
                assert_eq!(ck, "1:5:501");
                assert!(state.lock().unwrap().commands.iter().any(|c| c == "UID SEARCH RETURN (ALL) ALL"));
                assert!(!state.lock().unwrap().commands.iter().any(|c| c == "UID SEARCH ALL"));
                // Never delete acct:gm:9003!
                assert!(!changes.iter().any(|c| matches!(c, s::Change::RemoveEntry(_))));
                assert!(changes.iter().any(|c| matches!(
                    c,
                    s::Change::ForgetImapLocation(loc) if loc == &format!("{inbox}:1:3")
                )));
                assert!(changes.iter().any(|c| matches!(
                    c,
                    s::Change::Placements { entry, collections, .. }
                        if entry == "acct:gm:9003" && collections == &vec![all_mail.clone()]
                )));
                imap.logout().await;
                task.abort();
            }

            // (4) Everything gone (exists == 0).
            {
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 505,
                            msgs: BTreeMap::new(),
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::Normal,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let known: Known = (1..=4u32)
                    .map(|u| (inbox.clone(), format!("{inbox}:1:{u}"), true, false, None))
                    .collect();
                let imap = Imap::connect(&cfg, "pw", known).await?;
                let (changes, ck) = pull_all(&imap, &inbox, "1:4:500").await?;
                assert_eq!(ck, "1:4:505");
                let cmds = state.lock().unwrap().commands.clone();
                assert!(cmds.iter().any(|c| c == "UID SEARCH RETURN (ALL) ALL"));
                assert!(!cmds.iter().any(|c| c == "UID SEARCH ALL"));
                let removed: BTreeSet<String> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.clone()),
                        _ => None,
                    })
                    .collect();
                let want: BTreeSet<String> = (1..=4u32).map(|u| format!("{inbox}:1:{u}")).collect();
                assert_eq!(removed, want);
                imap.logout().await;
                task.abort();
            }

            Ok(())
        })
    }

    #[test]
    fn fallbacks_handle_missing_esearch_wrong_count_pieces_refusal_race_and_new_uidvalidity()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let inbox = inbox_stream();
            let base_msgs = || -> BTreeMap<u32, MockMsg> {
                // UID 5 expunged out of 1..=8
                (1..=8u32)
                    .filter(|&u| u != 5)
                    .map(|u| (u, plain_msg(u, 500, false, false)))
                    .collect()
            };
            let base_known = || -> Known {
                (1..=8u32)
                    .map(|u| (inbox.clone(), format!("{inbox}:1:{u}"), true, false, None))
                    .collect()
            };

            // (a) Server without ESEARCH -> never sends RETURN (ALL), falls back to UID SEARCH ALL.
            {
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 501,
                            msgs: base_msgs(),
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::Normal,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let imap = Imap::connect(&cfg, "pw", base_known()).await?;
                let (changes, _) = pull_all(&imap, &inbox, "1:8:500").await?;
                let cmds = state.lock().unwrap().commands.clone();
                assert!(!cmds.iter().any(|c| c == "UID SEARCH RETURN (ALL) ALL"));
                assert!(cmds.iter().any(|c| c == "UID SEARCH ALL"));
                let removed: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(removed, vec![format!("{inbox}:1:5")]);
                imap.logout().await;
                task.abort();
            }

            // (b) ESEARCH in pieces -> reconciles in quick_plan_once WITHOUT falling back to UID SEARCH ALL.
            {
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 501,
                            msgs: base_msgs(),
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::InPieces,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let imap = Imap::connect(&cfg, "pw", base_known()).await?;
                let (changes, ck) = pull_all(&imap, &inbox, "1:8:500").await?;
                assert_eq!(ck, "1:8:501");
                let cmds = state.lock().unwrap().commands.clone();
                assert!(cmds.iter().any(|c| c == "UID SEARCH RETURN (ALL) ALL"));
                assert!(!cmds.iter().any(|c| c == "UID SEARCH ALL"));
                let removed: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(removed, vec![format!("{inbox}:1:5")]);
                imap.logout().await;
                task.abort();
            }

            // (c) Wrong count, same-count wrong-UID set, and NO refusal -> ALL fall back cleanly to UID SEARCH ALL
            //     and NEVER remove a live mail!
            for quirk in [
                EsearchQuirk::WrongCountOmitLast,
                EsearchQuirk::SameCountWrongUid(999),
                EsearchQuirk::RefuseNo,
            ] {
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 501,
                            msgs: base_msgs(),
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: quirk.clone(),
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let imap = Imap::connect(&cfg, "pw", base_known()).await?;
                let (changes, _) = pull_all(&imap, &inbox, "1:8:500").await?;
                let cmds = state.lock().unwrap().commands.clone();
                assert!(cmds.iter().any(|c| c == "UID SEARCH RETURN (ALL) ALL"), "{quirk:?}");
                assert!(cmds.iter().any(|c| c == "UID SEARCH ALL"), "{quirk:?} must fall back");
                let removed: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(removed, vec![format!("{inbox}:1:5")], "{quirk:?}");
                imap.logout().await;
                task.abort();
            }

            // (d1) Mail arrives ONCE between EXAMINE and UID SEARCH RETURN (ALL) ALL
            //      (both with untagged EXISTS and silent): re-EXAMINEs once on the SAME connection,
            //      reconciles WITHOUT `UID SEARCH ALL`, fetches UID 9, removes UID 5, and records
            //      the NEW modseq (502) in the checkpoint!
            for send_untagged_exists in [true, false] {
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 501,
                            msgs: base_msgs(),
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::ArriveBeforeEsearch {
                        msg: plain_msg(9, 502, false, false),
                        send_untagged_exists,
                    },
                    esearch_quirk_once: true,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let imap = Imap::connect(&cfg, "pw", base_known()).await?;
                let (changes, ck) = pull_all(&imap, &inbox, "1:8:500").await?;
                assert_eq!(ck, "1:9:502", "untagged={send_untagged_exists}: checkpoint must carry re-EXAMINE modseq 502");
                let (cmds, conns) = {
                    let st = state.lock().unwrap();
                    (st.commands.clone(), st.connections)
                };
                assert_eq!(conns, 1, "untagged={send_untagged_exists}: re-EXAMINE must reuse same connection");
                assert_eq!(
                    cmds.iter().filter(|c| c.starts_with("EXAMINE ")).count(),
                    2,
                    "untagged={send_untagged_exists}: expected initial EXAMINE + 1 retry EXAMINE"
                );
                assert_eq!(
                    cmds.iter().filter(|c| *c == "UID SEARCH RETURN (ALL) ALL").count(),
                    2,
                    "untagged={send_untagged_exists}: expected 2 ESEARCH calls"
                );
                assert!(
                    !cmds.iter().any(|c| c == "UID SEARCH ALL"),
                    "untagged={send_untagged_exists}: single arrival should succeed on retry without full scan"
                );
                assert!(changes.iter().any(|c| matches!(
                    c,
                    s::Change::Entry(e) if e.key == format!("{inbox}:1:9")
                )));
                let removed: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(removed, vec![format!("{inbox}:1:5")]);
                imap.logout().await;
                task.abort();
            }

            // (d2) Mail arrives TWICE IN A ROW between EXAMINE and UID SEARCH RETURN (ALL) ALL
            //      (both with untagged EXISTS and silent): re-EXAMINEs once, then falls back cleanly
            //      to the old way on the same connection without looping forever or losing mail.
            for send_untagged_exists in [true, false] {
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 501,
                            msgs: base_msgs(),
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::ArriveSequence {
                        arrivals: VecDeque::from([
                            plain_msg(9, 502, false, false),
                            plain_msg(10, 503, false, false),
                        ]),
                        send_untagged_exists,
                    },
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let imap = Imap::connect(&cfg, "pw", base_known()).await?;
                let (changes, ck) = pull_all(&imap, &inbox, "1:8:500").await?;
                // Second EXAMINE set cursor.watermark = 502 (before UID 10 at 503); after flag_page
                // yields a continuation, the follow-up pull_window EXAMINEs again and fetches both
                // UID 9 and UID 10, finishing with watermark modseq 502.
                assert_eq!(ck, "1:10:502", "twice untagged={send_untagged_exists}");
                let (cmds, conns) = {
                    let st = state.lock().unwrap();
                    (st.commands.clone(), st.connections)
                };
                assert_eq!(conns, 1, "twice untagged={send_untagged_exists}: stays on same connection");
                assert_eq!(
                    cmds.iter().filter(|c| c.starts_with("EXAMINE ")).count(),
                    3,
                    "twice untagged={send_untagged_exists}: initial + 1 retry EXAMINE + continuation EXAMINE"
                );
                assert_eq!(
                    cmds.iter().filter(|c| *c == "UID SEARCH RETURN (ALL) ALL").count(),
                    2,
                    "twice untagged={send_untagged_exists}: at most 2 ESEARCH attempts"
                );
                assert!(
                    cmds.iter().any(|c| c == "UID SEARCH ALL"),
                    "twice untagged={send_untagged_exists}: must fall back to old way after 1 retry"
                );
                assert!(changes.iter().any(|c| matches!(
                    c,
                    s::Change::Entry(e) if e.key == format!("{inbox}:1:9")
                )));
                assert!(changes.iter().any(|c| matches!(
                    c,
                    s::Change::Entry(e) if e.key == format!("{inbox}:1:10")
                )));
                let removed: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(removed, vec![format!("{inbox}:1:5")]);
                imap.logout().await;
                task.abort();
            }

            // (e) New UIDVALIDITY (1 -> 2) -> falls back to full scan, removes old generation, fetches new.
            {
                let mut new_msgs = BTreeMap::new();
                new_msgs.insert(1, plain_msg(1, 10, false, false));
                new_msgs.insert(2, plain_msg(2, 10, true, false));
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 2,
                            highestmodseq: 10,
                            msgs: new_msgs,
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::Normal,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let imap = Imap::connect(&cfg, "pw", base_known()).await?;
                let (changes, ck) = pull_all(&imap, &inbox, "1:8:500").await?;
                assert_eq!(ck, "2:2:10");
                let cmds = state.lock().unwrap().commands.clone();
                assert!(!cmds.iter().any(|c| c == "UID SEARCH RETURN (ALL) ALL"));
                assert!(cmds.iter().any(|c| c == "UID SEARCH ALL"));
                let removed: BTreeSet<String> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.clone()),
                        _ => None,
                    })
                    .collect();
                let want_removed: BTreeSet<String> = (1..=8u32).map(|u| format!("{inbox}:1:{u}")).collect();
                assert_eq!(removed, want_removed);
                let added: BTreeSet<String> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::Entry(e) => Some(e.key.clone()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    added,
                    BTreeSet::from([format!("{inbox}:2:1"), format!("{inbox}:2:2")])
                );
                imap.logout().await;
                task.abort();
            }

            Ok(())
        })
    }

    #[test]
    fn randomized_differential_parity_against_old_full_scan()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let inbox = inbox_stream();
            let all_mail = all_mail_stream();
            let mut seed: u64 = 0x5EED_CAFE_1234_5678;
            let mut next_u64 = || -> u64 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };

            #[derive(Clone, Debug, PartialEq, Eq)]
            struct LocalEntry {
                unread: bool,
                starred: bool,
                collections: BTreeSet<String>,
            }

            fn apply_changes(
                entries: &mut BTreeMap<String, LocalEntry>,
                locations: &mut BTreeSet<String>,
                changes: &[s::Change],
            ) {
                for c in changes {
                    match c {
                        s::Change::Entry(e) => {
                            entries.insert(
                                e.key.clone(),
                                LocalEntry {
                                    unread: e.unread,
                                    starred: e.starred,
                                    collections: e.collections.iter().cloned().collect(),
                                },
                            );
                        }
                        s::Change::Flags { entry, unread, starred } => {
                            if let Some(e) = entries.get_mut(entry) {
                                e.unread = *unread;
                                e.starred = *starred;
                            }
                        }
                        s::Change::Placements { entry, collections, unread, starred } => {
                            if let Some(e) = entries.get_mut(entry) {
                                e.unread = *unread;
                                e.starred = *starred;
                                e.collections = collections.iter().cloned().collect();
                            }
                        }
                        s::Change::RemoveEntry(k) => {
                            entries.remove(k);
                        }
                        s::Change::ImapLocation { location, .. } => {
                            locations.insert(location.clone());
                        }
                        s::Change::ForgetImapLocation(location) => {
                            locations.remove(location);
                        }
                        _ => {}
                    }
                }
            }

            let mut esearch_used_trials = 0usize;

            for trial in 0..40usize {
                let is_gmail = trial % 2 == 1;
                let init_count = (next_u64() % 20 + 1) as u32;
                let mut uid = 0u32;
                let mut init_uids = Vec::new();
                for _ in 0..init_count {
                    uid += (next_u64() % 3 + 1) as u32; // sparse UIDs
                    init_uids.push(uid);
                }
                let ahead_count = if init_uids.len() > 3 { (next_u64() % 3) as usize } else { 0 };
                let high = init_uids[init_uids.len() - 1 - ahead_count];
                let then_modseq = 500u64;

                let mut init_entries: BTreeMap<String, LocalEntry> = BTreeMap::new();
                let mut init_locations: BTreeSet<String> = BTreeSet::new();
                let mut known: Known = Vec::new();
                let mut inbox_msgs: BTreeMap<u32, MockMsg> = BTreeMap::new();
                let mut all_msgs: BTreeMap<u32, MockMsg> = BTreeMap::new();

                for &u in &init_uids {
                    let seen = next_u64() % 2 == 0;
                    let flagged = next_u64() % 4 == 0;
                    let mid = 30_000 + (trial as u64) * 1000 + u64::from(u);
                    let loc = format!("{inbox}:1:{u}");
                    if is_gmail {
                        let key = format!("acct:gm:{mid}");
                        known.push((inbox.clone(), loc.clone(), !seen, flagged, Some(key.clone())));
                        init_locations.insert(loc);
                        init_entries.insert(
                            key,
                            LocalEntry {
                                unread: !seen,
                                starred: flagged,
                                collections: BTreeSet::from([inbox.clone()]),
                            },
                        );
                        inbox_msgs.insert(u, gmail_msg(u, then_modseq, seen, flagged, mid, &[r"\Inbox"]));
                        all_msgs.insert(u + 500, gmail_msg(u + 500, then_modseq, seen, flagged, mid, &[r"\Inbox"]));
                    } else {
                        known.push((inbox.clone(), loc.clone(), !seen, flagged, None));
                        init_entries.insert(
                            loc,
                            LocalEntry {
                                unread: !seen,
                                starred: flagged,
                                collections: BTreeSet::from([inbox.clone()]),
                            },
                        );
                        inbox_msgs.insert(u, plain_msg(u, then_modseq, seen, flagged));
                    }
                }

                // Mutate the server randomly: expunges (including occasional wipe-all), flag edits, new arrivals.
                let mut highestmodseq = then_modseq;
                let wipe_all = next_u64() % 10 == 0;
                let mut any_expunged = false;
                for &u in &init_uids {
                    if wipe_all || next_u64() % 4 == 0 {
                        any_expunged = true;
                        let removed = inbox_msgs.remove(&u).unwrap();
                        if is_gmail {
                            if next_u64() % 2 == 0 {
                                // Archived: still in All Mail without \Inbox.
                                if let Some(am) = all_msgs.get_mut(&(u + 500)) {
                                    am.labels.clear();
                                    am.modseq = then_modseq + 1;
                                }
                            } else {
                                // Permanently deleted everywhere.
                                all_msgs.remove(&(u + 500));
                                let _ = removed;
                            }
                        }
                        if next_u64() % 3 != 0 {
                            highestmodseq = highestmodseq.max(then_modseq + 1);
                        }
                    } else if next_u64() % 3 == 0 {
                        highestmodseq = highestmodseq.max(then_modseq + 2);
                        if let Some(m) = inbox_msgs.get_mut(&u) {
                            m.seen = !m.seen;
                            m.flagged = !m.flagged;
                            m.modseq = highestmodseq;
                        }
                        if is_gmail
                            && let Some(am) = all_msgs.get_mut(&(u + 500))
                        {
                            am.seen = !am.seen;
                            am.flagged = !am.flagged;
                            am.modseq = highestmodseq;
                        }
                    }
                }
                let arrivals = if wipe_all { 0 } else { (next_u64() % 4) as u32 };
                let mut next_uid = *init_uids.last().unwrap() + 1;
                for _ in 0..arrivals {
                    highestmodseq = highestmodseq.max(then_modseq + 3);
                    let seen = next_u64() % 2 == 0;
                    let flagged = next_u64() % 5 == 0;
                    let mid = 40_000 + (trial as u64) * 1000 + u64::from(next_uid);
                    if is_gmail {
                        inbox_msgs.insert(
                            next_uid,
                            gmail_msg(next_uid, highestmodseq, seen, flagged, mid, &[r"\Inbox"]),
                        );
                        all_msgs.insert(
                            next_uid + 500,
                            gmail_msg(next_uid + 500, highestmodseq, seen, flagged, mid, &[r"\Inbox"]),
                        );
                    } else {
                        inbox_msgs.insert(next_uid, plain_msg(next_uid, highestmodseq, seen, flagged));
                    }
                    next_uid += (next_u64() % 2 + 1) as u32;
                }

                // Occasionally perform a silent double-mutation (1 expunged + 1 arrived, no
                // untagged EXISTS/EXPUNGE) between EXAMINE and UID SEARCH UID high+1:*.
                let silent_swap = if !wipe_all
                    && highestmodseq > then_modseq
                    && inbox_msgs.len() >= 2
                    && next_u64() % 4 == 0
                {
                    let victim = *inbox_msgs.keys().next().unwrap();
                    let new_ms = highestmodseq + 1;
                    let mid = 60_000 + (trial as u64) * 1000 + u64::from(next_uid);
                    let arrival = if is_gmail {
                        gmail_msg(next_uid, new_ms, false, false, mid, &[r"\Inbox"])
                    } else {
                        plain_msg(next_uid, new_ms, false, false)
                    };
                    let keep_in_all_mail = next_u64() % 2 == 0;
                    Some((victim, arrival, keep_in_all_mail))
                } else {
                    None
                };

                let mut folders = BTreeMap::from([(
                    "INBOX".into(),
                    MockFolder {
                        name: "INBOX".into(),
                        attrs: r"\HasNoChildren".into(),
                        uidvalidity: 1,
                        highestmodseq,
                        msgs: inbox_msgs,
                    },
                )]);
                if is_gmail {
                    folders.insert(
                        "[Gmail]/All Mail".into(),
                        MockFolder {
                            name: "[Gmail]/All Mail".into(),
                            attrs: r"\All".into(),
                            uidvalidity: 2,
                            highestmodseq,
                            msgs: all_msgs,
                        },
                    );
                }

                let checkpoint = format!("1:{high}:{then_modseq}");
                let base_caps = if is_gmail {
                    "IMAP4rev1 CONDSTORE ENABLE X-GM-EXT-1"
                } else {
                    "IMAP4rev1 CONDSTORE ENABLE"
                };

                // Run OLD way (no ESEARCH -> forces full plan() on any expunge).
                let old_state = Arc::new(StdMutex::new(MockState {
                    caps: base_caps.into(),
                    folders: folders.clone(),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: silent_swap.clone(),
                    esearch_quirk: EsearchQuirk::Normal,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (old_cfg, old_task) = start_mock(old_state.clone()).await?;
                let old_imap = Imap::connect(&old_cfg, "pw", known.clone()).await?;
                let (old_changes, _old_ck) = pull_all(&old_imap, &inbox, &checkpoint).await?;
                old_imap.logout().await;
                old_task.abort();

                // Run NEW way (with ESEARCH -> reconciles expunges in quick_plan_once).
                let new_state = Arc::new(StdMutex::new(MockState {
                    caps: format!("{base_caps} ESEARCH"),
                    folders,
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: silent_swap.clone(),
                    esearch_quirk: EsearchQuirk::Normal,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (new_cfg, new_task) = start_mock(new_state.clone()).await?;
                let new_imap = Imap::connect(&new_cfg, "pw", known).await?;
                let (new_changes, _new_ck) = pull_all(&new_imap, &inbox, &checkpoint).await?;
                new_imap.logout().await;
                new_task.abort();

                let mut old_entries = init_entries.clone();
                let mut old_locs = init_locations.clone();
                apply_changes(&mut old_entries, &mut old_locs, &old_changes);

                let mut new_entries = init_entries;
                let mut new_locs = init_locations;
                apply_changes(&mut new_entries, &mut new_locs, &new_changes);

                assert_eq!(
                    new_entries, old_entries,
                    "trial {trial} (gmail={is_gmail}, swap={}) final entries mismatch",
                    silent_swap.is_some()
                );
                assert_eq!(
                    new_locs, old_locs,
                    "trial {trial} (gmail={is_gmail}, swap={}) final locations mismatch",
                    silent_swap.is_some()
                );

                let new_cmds = new_state.lock().unwrap().commands.clone();
                assert!(
                    !new_cmds.iter().any(|c| c == "UID SEARCH ALL"),
                    "trial {trial} unexpectedly fell back to full UID SEARCH ALL"
                );
                if any_expunged || silent_swap.is_some() {
                    assert!(
                        new_cmds.iter().any(|c| c == "UID SEARCH RETURN (ALL) ALL"),
                        "trial {trial} with expunges should have used ESEARCH"
                    );
                    esearch_used_trials += 1;
                }
            }

            assert!(esearch_used_trials >= 20, "expected randomized trials to exercise ESEARCH");
            let _ = all_mail;
            Ok(())
        })
    }

    #[test]
    fn esearch_too_long_and_unknown_line_in_middle_never_desync_next_command()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let inbox = inbox_stream();
            for (label, quirk, expect_same_conn) in [
                ("too_many_ranges", EsearchQuirk::TooManyRanges, true),
                (
                    "unknown_untagged_in_middle",
                    EsearchQuirk::UnknownLineInMiddle { untagged: true },
                    true,
                ),
                (
                    "unknown_unframed_in_middle",
                    EsearchQuirk::UnknownLineInMiddle { untagged: false },
                    false,
                ),
            ] {
                // Server mailbox has 1..=8 with UID 5 expunged and UID 2 starred.
                let msgs: BTreeMap<u32, MockMsg> = (1..=8u32)
                    .filter(|&u| u != 5)
                    .map(|u| (u, plain_msg(u, if u == 2 { 501 } else { 500 }, false, u == 2)))
                    .collect();
                let known: Known = (1..=8u32)
                    .map(|u| (inbox.clone(), format!("{inbox}:1:{u}"), true, false, None))
                    .collect();
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 501,
                            msgs,
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: quirk,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let imap = Imap::connect(&cfg, "pw", known).await?;
                let (changes, ck) = pull_all(&imap, &inbox, "1:8:500").await?;
                assert_eq!(ck, "1:8:501", "{label}: expected clean Complete checkpoint");

                let (cmds, conns) = {
                    let st = state.lock().unwrap();
                    (st.commands.clone(), st.connections)
                };
                assert!(cmds.iter().any(|c| c == "UID SEARCH RETURN (ALL) ALL"), "{label}");
                assert!(cmds.iter().any(|c| c == "UID SEARCH ALL"), "{label}: must fall back to old way");
                if expect_same_conn {
                    assert_eq!(conns, 1, "{label}: should drain to tagged end and reuse same connection");
                } else {
                    assert!(conns >= 2, "{label}: mid-stream protocol error must reconnect, never reuse desynced wire");
                }

                // Exact server mailbox: ONLY UID 5 removed, ZERO live UIDs removed, UID 2 starred.
                let removed: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(removed, vec![format!("{inbox}:1:5")], "{label}: must remove only UID 5");
                assert!(
                    changes.iter().any(|c| matches!(
                        c,
                        s::Change::Flags { entry, unread: true, starred: true }
                            if entry == &format!("{inbox}:1:2")
                    )),
                    "{label}: must preserve UID 2 flag edit"
                );
                imap.logout().await;
                task.abort();
            }
            Ok(())
        })
    }

    #[test]
    fn esearch_refusals_bye_cut_silence_plain_search_and_over_64_gone()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let inbox = inbox_stream();
            let base_msgs = || -> BTreeMap<u32, MockMsg> {
                // 1..=8 with UID 5 expunged and UID 2 starred
                (1..=8u32)
                    .filter(|&u| u != 5)
                    .map(|u| (u, plain_msg(u, if u == 2 { 501 } else { 500 }, false, u == 2)))
                    .collect()
            };
            let base_known = || -> Known {
                (1..=8u32)
                    .map(|u| (inbox.clone(), format!("{inbox}:1:{u}"), true, false, None))
                    .collect()
            };

            // (1) NO [LIMIT], NO [UNAVAILABLE], BYE, Cut, Silence at UID SEARCH RETURN (ALL) ALL:
            //     every case must complete the round and yield the server's exact mailbox!
            //     - NO [LIMIT] / NO [UNAVAILABLE]: same connection, old way (1 ESEARCH, 1 conn).
            //     - BYE / Cut / Silence: fresh connection, straight to old way (1 ESEARCH, 2 conns).
            for (label, quirk, expect_conns) in [
                ("no_limit", EsearchQuirk::RefuseLine("NO [LIMIT] too many results"), 1usize),
                ("no_unavailable", EsearchQuirk::RefuseLine("NO [UNAVAILABLE] try again later"), 1),
                ("bye", EsearchQuirk::Bye, 2),
                ("cut", EsearchQuirk::Cut, 2),
                ("silence", EsearchQuirk::Silence, 2),
            ] {
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 501,
                            msgs: base_msgs(),
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: quirk,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let imap = Imap::connect(&cfg, "pw", base_known()).await?;
                let (changes, ck) = wire::TEST_CMD_TIMEOUT
                    .scope(std::time::Duration::from_secs(2), pull_all(&imap, &inbox, "1:8:500"))
                    .await?;
                assert_eq!(ck, "1:8:501", "{label}: round must finish with checkpoint 1:8:501");

                let (cmds, conns) = {
                    let st = state.lock().unwrap();
                    (st.commands.clone(), st.connections)
                };
                assert_eq!(conns, expect_conns, "{label}: connection count mismatch");
                assert_eq!(
                    cmds.iter().filter(|c| *c == "UID SEARCH RETURN (ALL) ALL").count(),
                    1,
                    "{label}: must not ask ESEARCH a second time after failure"
                );
                assert!(cmds.iter().any(|c| c == "UID SEARCH ALL"), "{label}: must take old way");

                let removed: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(removed, vec![format!("{inbox}:1:5")], "{label}: exact removal");
                assert!(
                    changes.iter().any(|c| matches!(
                        c,
                        s::Change::Flags { entry, unread: true, starred: true }
                            if entry == &format!("{inbox}:1:2")
                    )),
                    "{label}: UID 2 flag edit must be preserved"
                );
                imap.logout().await;
                task.abort();
            }

            // (2) Plain `* SEARCH` answer to `UID SEARCH RETURN (ALL) ALL`: reconciles in
            //     `quick_plan_once` WITHOUT falling back to `UID SEARCH ALL`.
            {
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 501,
                            msgs: base_msgs(),
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::PlainSearch,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let imap = Imap::connect(&cfg, "pw", base_known()).await?;
                let (changes, ck) = pull_all(&imap, &inbox, "1:8:500").await?;
                assert_eq!(ck, "1:8:501");
                let cmds = state.lock().unwrap().commands.clone();
                assert!(cmds.iter().any(|c| c == "UID SEARCH RETURN (ALL) ALL"));
                assert!(!cmds.iter().any(|c| c == "UID SEARCH ALL"));
                let removed: Vec<&str> = changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(removed, vec![format!("{inbox}:1:5")]);
                assert!(changes.iter().any(|c| matches!(
                    c,
                    s::Change::Flags { entry, unread: true, starred: true }
                        if entry == &format!("{inbox}:1:2")
                )));
                imap.logout().await;
                task.abort();
            }

            // (3) More than 64 gone at once (100 of 150 expunged -> spans 2 pages: 64 + 36),
            //     tested both in one continuous session and across a mid-page restart.
            {
                let live_uids: BTreeSet<u32> = (1..=150u32).filter(|u| u % 3 == 0).collect(); // 50 live, 100 gone
                let msgs: BTreeMap<u32, MockMsg> = live_uids
                    .iter()
                    .map(|&u| (u, plain_msg(u, 500, false, false)))
                    .collect();
                let known: Known = (1..=150u32)
                    .map(|u| (inbox.clone(), format!("{inbox}:1:{u}"), true, false, None))
                    .collect();
                let want_removed: BTreeSet<String> = (1..=150u32)
                    .filter(|u| !live_uids.contains(u))
                    .map(|u| format!("{inbox}:1:{u}"))
                    .collect();
                assert_eq!(want_removed.len(), 100);

                // (3a) Continuous multi-page drain on one session: no UID SEARCH ALL.
                let state = Arc::new(StdMutex::new(MockState {
                    caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                    folders: BTreeMap::from([(
                        "INBOX".into(),
                        MockFolder {
                            name: "INBOX".into(),
                            attrs: r"\HasNoChildren".into(),
                            uidvalidity: 1,
                            highestmodseq: 510,
                            msgs: msgs.clone(),
                        },
                    )]),
                    phantom_changedsince_fetch: None,
                    post_examine_silent_swap: None,
                    esearch_quirk: EsearchQuirk::Normal,
                    esearch_quirk_once: false,
                    commands: vec![],
                    connections: 0,
                }));
                let (cfg, task) = start_mock(state.clone()).await?;
                let imap = Imap::connect(&cfg, "pw", known.clone()).await?;
                let p1 = s::Source::pull(
                    &imap,
                    s::PullRequest {
                        stream: inbox.clone(),
                        progress: s::Progress { checkpoint: Some("1:150:500".into()), continuation: None },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await?;
                let s::PageEnd::Window(tok) = p1.end else { panic!("expected PageEnd::Window for >64 gone") };
                assert_eq!(p1.changes.len(), 64);
                let p2 = s::Source::pull(
                    &imap,
                    s::PullRequest {
                        stream: inbox.clone(),
                        progress: s::Progress { checkpoint: Some("1:150:500".into()), continuation: Some(tok.clone()) },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await?;
                let s::PageEnd::Complete(ck) = p2.end else { panic!("expected PageEnd::Complete on page 2") };
                assert_eq!(ck, "1:150:510");
                let mut got_removed: BTreeSet<String> = p1
                    .changes
                    .iter()
                    .chain(p2.changes.iter())
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.clone()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(got_removed, want_removed);
                let cmds = state.lock().unwrap().commands.clone();
                assert_eq!(cmds.iter().filter(|c| *c == "UID SEARCH RETURN (ALL) ALL").count(), 1);
                assert!(!cmds.iter().any(|c| c == "UID SEARCH ALL"));
                imap.logout().await;

                // (3b) Restart between page 1 and page 2: commit page 1 removals into `known`,
                //      connect fresh `Imap`, resume from `tok`, finish remaining 36 removals cleanly.
                let committed_p1: BTreeSet<String> = p1
                    .changes
                    .iter()
                    .filter_map(|c| match c {
                        s::Change::RemoveEntry(k) => Some(k.clone()),
                        _ => None,
                    })
                    .collect();
                let known_after_p1: Known = known
                    .into_iter()
                    .filter(|(_, k, _, _, _)| !committed_p1.contains(k))
                    .collect();
                let imap2 = Imap::connect(&cfg, "pw", known_after_p1).await?;
                let mut prog = s::Progress { checkpoint: Some("1:150:500".into()), continuation: Some(tok) };
                got_removed = committed_p1;
                let mut final_ck = String::new();
                for _ in 0..16 {
                    let page = s::Source::pull(
                        &imap2,
                        s::PullRequest { stream: inbox.clone(), progress: prog.clone(), page_size: 64, new_only: false },
                    )
                    .await?;
                    for c in page.changes {
                        if let s::Change::RemoveEntry(k) = c {
                            got_removed.insert(k);
                        }
                    }
                    match page.end {
                        s::PageEnd::Complete(c) => {
                            final_ck = c;
                            break;
                        }
                        s::PageEnd::Window(t) | s::PageEnd::More(t) => prog.continuation = Some(t),
                        s::PageEnd::Deferred(_) => panic!("unexpected Deferred"),
                    }
                }
                assert_eq!(final_ck, "1:150:510");
                assert_eq!(got_removed, want_removed);
                imap2.logout().await;
                task.abort();
            }

            Ok(())
        })
    }

    #[test]
    fn quick_plan_search_uids_limit_reconnects_before_fallback()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let inbox = inbox_stream();
            // 1..=8 with UID 5 expunged, UID 2 starred, UID 9 newly arrived.
            let mut msgs: BTreeMap<u32, MockMsg> = (1..=8u32)
                .filter(|&u| u != 5)
                .map(|u| (u, plain_msg(u, if u == 2 { 501 } else { 500 }, false, u == 2)))
                .collect();
            msgs.insert(9, plain_msg(9, 501, false, false));
            let known: Known = (1..=8u32)
                .map(|u| (inbox.clone(), format!("{inbox}:1:{u}"), true, false, None))
                .collect();
            let state = Arc::new(StdMutex::new(MockState {
                caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                folders: BTreeMap::from([(
                    "INBOX".into(),
                    MockFolder {
                        name: "INBOX".into(),
                        attrs: r"\HasNoChildren".into(),
                        uidvalidity: 1,
                        highestmodseq: 501,
                        msgs,
                    },
                )]),
                phantom_changedsince_fetch: None,
                post_examine_silent_swap: None,
                esearch_quirk: EsearchQuirk::Normal,
                esearch_quirk_once: false,
                commands: vec![],
                connections: 0,
            }));
            let (cfg, task) = start_mock_with_overflow(state.clone(), Some(QuickOverflow::NewSearch)).await?;
            let imap = Imap::connect(&cfg, "pw", known).await?;
            let (changes, ck) = pull_all(&imap, &inbox, "1:8:500").await?;
            assert_eq!(ck, "1:9:501");

            let (cmds, conns) = {
                let st = state.lock().unwrap();
                (st.commands.clone(), st.connections)
            };
            assert_eq!(conns, 2, "Error::Limit mid-SEARCH must reconnect before falling back");
            assert_eq!(
                cmds.iter().filter(|c| *c == "UID SEARCH UID 9:*").count(),
                1,
                "must go straight to the old way without retrying the over-limit SEARCH"
            );
            assert!(cmds.iter().any(|c| c == "UID SEARCH ALL"));

            let removed: Vec<&str> = changes
                .iter()
                .filter_map(|c| match c {
                    s::Change::RemoveEntry(k) => Some(k.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(removed, vec![format!("{inbox}:1:5")], "no live mail may be removed");
            assert!(changes.iter().any(|c| matches!(
                c,
                s::Change::Entry(e) if e.key == format!("{inbox}:1:9")
            )));
            assert!(changes.iter().any(|c| matches!(
                c,
                s::Change::Flags { entry, unread: true, starred: true }
                    if entry == &format!("{inbox}:1:2")
            )));
            imap.logout().await;
            task.abort();
            Ok(())
        })
    }

    #[test]
    fn quick_plan_changedsince_limit_reconnects_before_fallback()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let inbox = inbox_stream();
            // 1..=8 with UID 5 expunged, UID 2 starred, UID 9 newly arrived.
            let mut msgs: BTreeMap<u32, MockMsg> = (1..=8u32)
                .filter(|&u| u != 5)
                .map(|u| (u, plain_msg(u, if u == 2 { 501 } else { 500 }, false, u == 2)))
                .collect();
            msgs.insert(9, plain_msg(9, 501, false, false));
            let known: Known = (1..=8u32)
                .map(|u| (inbox.clone(), format!("{inbox}:1:{u}"), true, false, None))
                .collect();
            let state = Arc::new(StdMutex::new(MockState {
                caps: "IMAP4rev1 CONDSTORE ENABLE ESEARCH".into(),
                folders: BTreeMap::from([(
                    "INBOX".into(),
                    MockFolder {
                        name: "INBOX".into(),
                        attrs: r"\HasNoChildren".into(),
                        uidvalidity: 1,
                        highestmodseq: 501,
                        msgs,
                    },
                )]),
                phantom_changedsince_fetch: None,
                post_examine_silent_swap: None,
                esearch_quirk: EsearchQuirk::Normal,
                esearch_quirk_once: false,
                commands: vec![],
                connections: 0,
            }));
            let (cfg, task) = start_mock_with_overflow(state.clone(), Some(QuickOverflow::ChangedSince)).await?;
            let imap = Imap::connect(&cfg, "pw", known).await?;
            let (changes, ck) = pull_all(&imap, &inbox, "1:8:500").await?;
            assert_eq!(ck, "1:9:501");

            let (cmds, conns) = {
                let st = state.lock().unwrap();
                (st.commands.clone(), st.connections)
            };
            assert_eq!(conns, 2, "Error::Limit mid-CHANGEDSINCE must reconnect before falling back");
            assert_eq!(
                cmds.iter().filter(|c| c.contains("CHANGEDSINCE")).count(),
                1,
                "must go straight to the old way without retrying the over-limit CHANGEDSINCE"
            );
            assert!(cmds.iter().any(|c| c == "UID SEARCH ALL"));

            let removed: Vec<&str> = changes
                .iter()
                .filter_map(|c| match c {
                    s::Change::RemoveEntry(k) => Some(k.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(removed, vec![format!("{inbox}:1:5")], "no live mail may be removed");
            assert!(changes.iter().any(|c| matches!(
                c,
                s::Change::Entry(e) if e.key == format!("{inbox}:1:9")
            )));
            assert!(changes.iter().any(|c| matches!(
                c,
                s::Change::Flags { entry, unread: true, starred: true }
                    if entry == &format!("{inbox}:1:2")
            )));
            imap.logout().await;
            task.abort();
            Ok(())
        })
    }

    #[test]
    fn metered_new_only_after_retry_preserves_saved_checkpoint()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let inbox = inbox_stream();
            let msgs: BTreeMap<u32, MockMsg> = [1u32, 2]
                .into_iter()
                .map(|u| (u, plain_msg(u, 500, false, false)))
                .collect();
            let known: Known = [1u32, 2]
                .into_iter()
                .map(|u| (inbox.clone(), format!("{inbox}:1:{u}"), true, false, None))
                .collect();
            let state = Arc::new(StdMutex::new(MockState {
                caps: "IMAP4rev1 CONDSTORE ENABLE".into(),
                folders: BTreeMap::from([(
                    "INBOX".into(),
                    MockFolder {
                        name: "INBOX".into(),
                        attrs: r"\HasNoChildren".into(),
                        uidvalidity: 1,
                        highestmodseq: 500,
                        msgs,
                    },
                )]),
                phantom_changedsince_fetch: None,
                post_examine_silent_swap: None,
                esearch_quirk: EsearchQuirk::Normal,
                esearch_quirk_once: false,
                commands: vec![],
                connections: 0,
            }));
            let (cfg, task) = start_mock(state.clone()).await?;
            let imap = Imap::connect(&cfg, "pw", known).await?;

            // 1. Unchanged folder after a deferred failure (`continuation = Some("retry")`):
            //    metered `new_only` must preserve `1:2:500` as Complete, not overwrite with Window.
            let unchanged = s::Source::pull(
                &imap,
                s::PullRequest {
                    stream: inbox.clone(),
                    progress: s::Progress { checkpoint: Some("1:2:500".into()), continuation: Some("retry".into()) },
                    page_size: 32,
                    new_only: true,
                },
            )
            .await?;
            assert!(
                matches!(&unchanged.end, s::PageEnd::Complete(ck) if ck == "1:2:500"),
                "unchanged metered recovery after retry must keep saved checkpoint"
            );

            // 2. One new arrival while recovering on a metered link: fetches UID 3 AND keeps
            //    the saved checkpoint `1:2:500` (not `PageEnd::Window("partial:...")`).
            {
                let mut st = state.lock().unwrap();
                let f = st.folders.get_mut("INBOX").unwrap();
                f.highestmodseq = 505;
                f.msgs.insert(3, plain_msg(3, 505, false, false));
            }
            let arrived = s::Source::pull(
                &imap,
                s::PullRequest {
                    stream: inbox.clone(),
                    progress: s::Progress { checkpoint: Some("1:2:500".into()), continuation: Some("retry".into()) },
                    page_size: 32,
                    new_only: true,
                },
            )
            .await?;
            assert!(
                arrived.changes.iter().any(|c| matches!(c, s::Change::Entry(e) if e.key == format!("{inbox}:1:3"))),
                "must still fetch newly arrived UID 3 on metered recovery"
            );
            assert!(
                matches!(&arrived.end, s::PageEnd::Complete(ck) if ck == "1:2:500"),
                "metered recovery with <=32 arrivals after retry must preserve saved checkpoint"
            );

            imap.logout().await;
            task.abort();
            Ok(())
        })
    }
}
