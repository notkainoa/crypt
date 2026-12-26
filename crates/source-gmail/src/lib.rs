//! Read-only Gmail v1. Page data, observation marks and cursor are committed by the engine together.
mod http;
mod counts;
pub mod discover;
pub mod oauth;
pub mod microsoft;
/// SHA-256 from the TLS stack (rustls with ring, already here for HTTPS): no hashing crate of
/// its own. Used to fingerprint the copies of files attached to drafts.
pub struct Sha256(Box<dyn rustls::crypto::hash::Context>);
impl Default for Sha256 {
    fn default() -> Self {
        let rustls::SupportedCipherSuite::Tls13(suite) = rustls::crypto::ring::cipher_suite::TLS13_AES_128_GCM_SHA256 else {
            unreachable!("a TLS 1.3 suite")
        };
        Self(suite.common.hash_provider.start())
    }
}
impl Sha256 {
    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
    /// The digest as lowercase hex.
    pub fn hex(self) -> String {
        self.0.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }
}
mod parts;
use futures_util::{StreamExt, TryStreamExt, stream};
pub use http::{HISTORY, INVENTORY_READ, Api, Lane, Priority, ProbeLimit, ProbeReport, QUOTA_WINDOW, Vault, one_click_gate, one_click_post};
pub use counts::{count_labels, counts_due, counts_over};
use inbox_source as s;
pub use s::SourceError as Error;
pub type Result<T> = std::result::Result<T, Error>;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::sync::Mutex;
pub type LiveLookup<'a> = dyn Fn(Vec<String>) -> s::Call<'static, Vec<s::ReplicaEntry>> + Sync + 'a;
pub const LIVE_STREAM: &str = "gmail-visible-history-v1";
const MAX_LIST_RESULTS: usize = 500;
pub const STREAM: &str = "gmail-history-v1";
/// The front of a first pass: the newest mail, walked back to what the pass (or the last walk)
/// had. The pass lists mail as it stood when it began and goes on from where it was however long
/// the app was closed meanwhile; what came since is in no page of it.
pub const FRONT_STREAM: &str = "gmail-front-v1";

/// Round 12 (inboxctl parse-check): one Gmail answer of the mail API read by the parser the
/// source uses for that call, then checked as the source checks it: "ok …", "unreadable …"
/// (the message is listed as one that couldn't be read, nothing stops), or the error with its
/// field path. None: a kind this doesn't know.
pub fn answer_check(kind: &str, raw: &[u8]) -> Option<std::result::Result<String, Error>> {
    use http::decode;
    let message = |m: &Message| -> String {
        if valid(&m.id).is_err() || valid(&m.thread_id).is_err() {
            return "unreadable badId".into();
        }
        for l in &m.label_ids {
            if valid(l).is_err() {
                left_out("label id");
            }
        }
        match (m.internal_date, m.payload.as_ref()) {
            (None, _) => "unreadable noDate".into(),
            (_, None) => "unreadable noPayload".into(),
            (Some(_), Some(n)) => {
                let _ = parts::compose_headers(n);
                let _ = parts::root_hint(n);
                match parts::envelope(n) {
                    Ok(_) => format!("ok labels={} snippet={}", m.label_ids.len(), m.snippet.is_some()),
                    Err(_) => "ok envelopeUnreadable".into(),
                }
            }
        }
    };
    Some(match kind {
        "getProfile" => profile_answer(raw).map(|(a, h, t)| format!("ok address={} history={} total={}", a.len(), h.len(), t.is_some())),
        "labels.list" => decode::<Labels>(kind, raw).map(|l| format!("ok labels={} named={}", l.labels.len(), l.labels.iter().filter(|x| !x.name.is_empty()).count())),
        "labels.create" => decode::<Id>(kind, raw).map(|l| format!("ok id={}", valid(&l.id).is_ok())),
        "messages.list" => decode::<Listing>(kind, raw).map(|l| format!("ok messages={} more={}", l.messages.len(), l.next_page_token.is_some())),
        "messages.get" => decode::<Message>(kind, raw).map(|m| message(&m)),
        "messages.get.raw" => decode::<Raw>(kind, raw).map(|r| format!("ok raw={}", r.raw.len())),
        "messages.attachments.get" => decode::<parts::BodyAnswer>(kind, raw).map(|b| format!("ok data={}", b.has_data())),
        "messages.send" => decode::<Id>(kind, raw).map(|i| format!("ok id={} thread={}", valid(&i.id).is_ok(), !i.thread_id.is_empty())),
        "threads.get" => decode::<Thread>(kind, raw).map(|t| format!("ok messages={} [{}]", t.messages.len(), t.messages.iter().map(&message).collect::<Vec<_>>().join("; "))),
        "history.list" => decode::<HistoryPage>(kind, raw).map(|h| {
            let n: usize = h.history.iter().map(|r| r.messages_added.len() + r.messages_deleted.len() + r.labels_added.len() + r.labels_removed.len()).sum();
            format!("ok records={} events={} more={}", h.history.len(), n, h.next_page_token.is_some())
        }),
        "drafts.create" => decode::<D>(kind, raw).map(|d| format!("ok draft={} message={}", valid(&d.id).is_ok(), valid(&d.message.id).is_ok())),
        "settings.sendAs.list" => decode::<List>(kind, raw).map(|l| format!("ok sendAs={}", l.send_as.len())),
        _ => return None,
    })
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    email_address: String,
    // Documented as a string (uint64); a number is taken too (round 10).
    #[serde(deserialize_with = "text_or_number")]
    history_id: String,
    #[serde(default, deserialize_with = "count")]
    messages_total: Option<u64>,
}
fn text_or_number<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    use serde::de::Error as _;
    match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => Ok(s),
        serde_json::Value::Number(n) if n.as_u64().is_some() => Ok(n.to_string()),
        _ => Err(D::Error::custom("historyId")),
    }
}
fn count<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<u64>, D::Error> {
    use serde::de::Error as _;
    match Option::<serde_json::Value>::deserialize(d)? {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => n.as_u64().map(Some).ok_or_else(|| D::Error::custom("messagesTotal")),
        Some(serde_json::Value::String(s)) => s.parse().map(Some).map_err(|_| D::Error::custom("messagesTotal")),
        Some(_) => Err(D::Error::custom("messagesTotal")),
    }
}
/// The Gmail profile call's answer, read as the source reads it (round 10, for checking every
/// shape): the address (never empty), the history ID, the message count if given.
pub fn profile_answer(raw: &[u8]) -> Result<(String, String, Option<u64>)> {
    let p: Profile = http::decode("getProfile", raw)?;
    if p.email_address.is_empty() || !p.email_address.contains('@') {
        return Err(Error::Protocol);
    }
    Ok((p.email_address, p.history_id, p.messages_total))
}
#[derive(Deserialize)]
struct Labels {
    #[serde(default, deserialize_with = "lenient")]
    labels: Vec<Label>,
}
/// List items of the wrong shape left out, since start (round 12; diagnostics and the fuzz).
pub static LEFT_OUT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
fn left_out(what: &str) {
    LEFT_OUT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if std::env::var_os("INBOX_LOG").is_some() {
        eprintln!("source-gmail: a {what} of the wrong shape left out");
    }
}
/// A list read item by item (round 12): one item of the wrong shape is left out (counted), never
/// failing the whole answer; a field that isn't a list reads as empty.
fn lenient<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> std::result::Result<Vec<T>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Array(a) => a
            .into_iter()
            .filter_map(|x| {
                let r = serde_json::from_value(x).ok();
                if r.is_none() {
                    left_out("list item");
                }
                r
            })
            .collect(),
        serde_json::Value::Null => vec![],
        _ => {
            left_out("list");
            vec![]
        }
    })
}
/// A listing's message IDs (round 12): an item with a usable ID is kept whatever else is wrong
/// with it (a missing or bad thread ID reads as its own); one without is left out, counted.
fn listed<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Vec<Id>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let Some(id) = x["id"].as_str().filter(|i| valid(i).is_ok()) else {
                left_out("listed message");
                return None;
            };
            let thread = x["threadId"].as_str().filter(|t| valid(t).is_ok()).unwrap_or(id);
            Some(Id { id: id.to_owned(), thread_id: thread.to_owned() })
        })
        .collect())
}
/// A history record's events (round 12): an event keeps its message when the message's ID is
/// usable, its thread and labels only when they are well formed; one without an ID is left out.
fn events<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Vec<Event>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let m = &x["message"];
            let Some(id) = m["id"].as_str().filter(|i| valid(i).is_ok()) else {
                left_out("history event");
                return None;
            };
            let strings = |v: &serde_json::Value| -> Option<Vec<String>> { v.as_array()?.iter().map(|l| l.as_str().filter(|l| valid(l).is_ok()).map(str::to_owned)).collect() };
            Some(Event {
                message: HistoryMessage {
                    id: id.to_owned(),
                    thread_id: m["threadId"].as_str().filter(|t| valid(t).is_ok()).map(str::to_owned),
                    label_ids: strings(&m["labelIds"]),
                },
                changed: strings(&x["labelIds"]).unwrap_or_default(),
            })
        })
        .collect())
}
#[derive(Deserialize)]
struct Label {
    id: String,
    /// Round 12: absent reads as the ID (as for a label not in the list).
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    color: Option<LabelColor>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LabelColor {
    #[serde(default)]
    background_color: String,
    #[serde(default)]
    text_color: String,
}
#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Id {
    id: String,
    /// Round 12: absent (messages.send's answer documents it; never trusted to be there) reads
    /// as empty; each reader puts the thread it knows, or the message's own.
    #[serde(default)]
    thread_id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    #[serde(default, deserialize_with = "listed")]
    messages: Vec<Id>,
    next_page_token: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", from = "WireMessage")]
struct Message {
    id: String,
    thread_id: String,
    label_ids: Vec<String>,
    internal_date: Option<i64>,
    size_estimate: Option<u32>,
    snippet: Option<String>,
    payload: Option<parts::Node>,
    /// The last history record that changed it (0: not given).
    history_id: u64,
}
/// A message as Gmail writes it: only the ID can't be done without (round 12); no thread ID
/// reads as the message's own conversation.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireMessage {
    id: String,
    #[serde(default)]
    thread_id: String,
    #[serde(default)]
    label_ids: Vec<String>,
    #[serde(default, deserialize_with = "millis")]
    internal_date: Option<i64>,
    #[serde(default)]
    size_estimate: Option<u32>,
    #[serde(default)]
    snippet: Option<String>,
    #[serde(default)]
    payload: Option<parts::Node>,
    #[serde(default, deserialize_with = "position")]
    history_id: u64,
}
impl From<WireMessage> for Message {
    fn from(m: WireMessage) -> Self {
        let thread_id = if m.thread_id.is_empty() { m.id.clone() } else { m.thread_id };
        Self { id: m.id, thread_id, label_ids: m.label_ids, internal_date: m.internal_date, size_estimate: m.size_estimate, snippet: m.snippet, payload: m.payload, history_id: m.history_id }
    }
}
/// A history ID (documented as a string; a number is taken too), 0 when it can't be read: only
/// where a message's state stands in the history, never a reason to leave the message out.
fn position<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<u64, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => s.parse().unwrap_or(0),
        serde_json::Value::Number(n) => n.as_u64().unwrap_or(0),
        _ => 0,
    })
}
/// What following the history says of a message beside its labels.
#[derive(Default)]
struct Seen {
    /// Label changes the history names, oldest first.
    events: Vec<s::LabelEvent>,
    /// The labels are the last event's (at this position), not a read.
    named: Option<u64>,
    /// Say the labels though they are as last known here: any state newer than this position.
    newer_than: Option<u64>,
}
// Prefer exact integer arithmetic; discard fractional milliseconds toward zero.
fn millis<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<i64>, D::Error> {
    use serde::de::Error as _;
    let Some(v) = Option::<serde_json::Value>::deserialize(d)? else {
        return Ok(None);
    };
    let s = match v {
        serde_json::Value::String(s) => s,
        serde_json::Value::Number(n) => n.to_string(),
        _ => return Err(D::Error::custom("invalid message date")),
    };
    let val = if let Ok(n) = s.parse::<i64>() {
        Some(n)
    } else if let Some((whole, fraction)) = s.split_once('.')
        && !fraction.is_empty()
        && fraction.bytes().all(|b| b.is_ascii_digit())
    {
        whole.parse::<i64>().ok()
    } else if s.contains(['e', 'E']) {
        s.parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= i64::MIN as f64 && *n < -(i64::MIN as f64))
            .map(|n| n.trunc() as i64)
    } else {
        None
    };
    val.map(Some)
        .ok_or_else(|| D::Error::custom("invalid message date"))
}
/// drafts.create / drafts.update: the draft and its message.
#[derive(Deserialize)]
struct D {
    id: String,
    message: Id,
}
/// settings.sendAs.list. Round 12: no list reads as none (the profile's address is still
/// checked); an item without an address is left out, counted.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct List {
    #[serde(default, deserialize_with = "lenient")]
    send_as: Vec<Item>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    send_as_email: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    is_default: bool,
    #[serde(default)]
    is_primary: bool,
    #[serde(default)]
    verification_status: Option<String>,
    #[serde(default)]
    signature: String,
}
/// messages.get, format=raw.
#[derive(Deserialize)]
struct Raw {
    raw: String,
}
#[derive(Deserialize)]
struct Thread {
    #[serde(default, deserialize_with = "lenient")]
    messages: Vec<Message>,
}
#[derive(Deserialize)]
struct Event {
    message: HistoryMessage,
    /// labelsAdded / labelsRemoved: the labels that changed.
    #[serde(default, rename = "labelIds")]
    changed: Vec<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryMessage {
    id: String,
    /// Gmail names the message's thread and its labels as of the event.
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    label_ids: Option<Vec<String>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct History {
    #[serde(default, deserialize_with = "position")]
    id: u64,
    #[serde(default, deserialize_with = "events")]
    messages_added: Vec<Event>,
    #[serde(default, deserialize_with = "events")]
    messages_deleted: Vec<Event>,
    #[serde(default, deserialize_with = "events")]
    labels_added: Vec<Event>,
    #[serde(default, deserialize_with = "events")]
    labels_removed: Vec<Event>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryPage {
    history_id: String,
    next_page_token: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    history: Vec<History>,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
enum Pass {
    Inbox,
    Starred,
    #[default]
    All,
}
#[derive(Serialize, Deserialize)]
enum Cursor {
    Scan {
        #[serde(default)]
        pass: Pass,
        generation: String,
        base: String,
        page: Option<String>,
    },
    Chunk {
        #[serde(default)]
        pass: Pass,
        generation: String,
        base: String,
        page: Option<String>,
        ids: Vec<Id>,
    },
    History {
        start: String,
        page: Option<String>,
        /// Always 0 (older builds counted messages here, a place that moved when a page grew; from
        /// one of theirs the page is read from its top: what is here by then costs nothing).
        skip: usize,
        /// Where in the page it is: the last record of the message last taken, and its ID. (Messages
        /// go in the order of the last record that names them, so a page that grows, or a longer
        /// one, only adds after it.)
        #[serde(default)]
        after: Option<(u64, String)>,
        generation: Option<String>,
    },
    Sweep {
        generation: String,
        head: String,
    },
    /// Reconcile a replica after its history expired: list IDs for the whole mailbox and each
    /// label (5 units per 500), and read metadata only for new messages and ones whose labels
    /// changed. `at` 0 is the whole mailbox; `at` n is `labels[n-1]`. Then Sweep.
    Relist {
        generation: String,
        base: String,
        labels: Vec<String>,
        at: usize,
        page: Option<String>,
        fetch: Vec<Id>,
    },
}
/// A persisted unsatisfied suffix belongs to the current listing page, not the next one.
pub fn inside_listing(end: &s::PageEnd) -> bool {
    matches!(end,s::PageEnd::More(v) if matches!(serde_json::from_str::<Cursor>(v),Ok(Cursor::Chunk{..})))
}
/// Distinguish a repair/initial inventory cursor from ordinary paged history.
pub fn inventory_pending(p: &s::Progress) -> bool {
    p.checkpoint.is_none()
        || p.continuation.as_deref().is_some_and(|v| {
            // Reconciling a complete replica after a history gap is not a backfill.
            !matches!(
                serde_json::from_str::<Cursor>(v),
                Ok(Cursor::History {
                    generation: None,
                    ..
                } | Cursor::Relist { .. })
            )
        })
}
/// The walk under way (FRONT_STREAM's continuation).
#[derive(Serialize, Deserialize, Clone)]
struct Front {
    /// The pass it goes before: what it reads is marked as the pass's own, which then leaves it.
    generation: String,
    /// The history when the walk began.
    history: String,
    /// Mail dated here or before was listed by the pass, or by the last walk (UTC ms).
    floor: Option<i64>,
    /// The pass has listed all mail from its newest on, so the walk goes through it too, after
    /// the Inbox.
    all: bool,
    /// Walking all mail (else the Inbox).
    #[serde(default)]
    everything: bool,
    #[serde(default)]
    page: Option<String>,
    /// Listed and not read yet, newest first.
    #[serde(default)]
    ids: Vec<Id>,
    /// No page after this one.
    #[serde(default)]
    last: bool,
    #[serde(default)]
    listed: bool,
    /// The newest date listed in this stage.
    #[serde(default)]
    newest: i64,
    /// How many in a row were at or below the floor.
    #[serde(default)]
    met: u8,
    /// More than one page's worth was missing: mail since the floor is still coming.
    #[serde(default)]
    gap: bool,
}
/// The last walk that ended (FRONT_STREAM's checkpoint).
#[derive(Serialize, Deserialize, Clone)]
struct FrontDone {
    generation: String,
    upto: i64,
    history: String,
}
/// How many messages in a row at or below the floor end a walk (dates can be a little out of
/// the list's order).
const MET: u8 = 8;
/// A first pass under way, as its durable cursor says: its generation, and whether it has begun
/// to list all mail. (Its last step, the sweep, follows a history read to the end: what comes
/// then is the next round's.)
fn pass_under_way(main: &s::Progress) -> Option<(String, bool)> {
    match serde_json::from_str::<Cursor>(main.continuation.as_deref()?).ok()? {
        Cursor::Scan { pass, generation, page, .. } => (page.is_some() || !matches!(pass, Pass::Inbox)).then_some((generation, matches!(pass, Pass::All) && page.is_some())),
        Cursor::Chunk { pass, generation, .. } => Some((generation, matches!(pass, Pass::All))),
        Cursor::History { generation: Some(g), .. } => Some((g, true)),
        _ => None,
    }
}
fn front_done(front: &s::Progress, generation: &str) -> Option<FrontDone> {
    serde_json::from_str::<FrontDone>(front.checkpoint.as_deref()?).ok().filter(|d| d.generation == generation)
}
/// Where the front walk of a first pass starts (None: no pass under way, nothing to walk). From
/// the newest mail, whatever an earlier walk had reached: what is here costs nothing but its
/// place in a list (5 units for 500), and more may have come since. Its floor stays.
pub fn front_start(main: &s::Progress, front: &s::Progress) -> Option<s::Progress> {
    let (generation, all) = pass_under_way(main)?;
    let under_way = front.continuation.as_deref().and_then(|c| serde_json::from_str::<Front>(c).ok()).filter(|f| f.generation == generation);
    let floor = match &under_way {
        Some(f) => f.floor,
        None => front_done(front, &generation).map(|d| d.upto),
    };
    let f = Front { generation, history: String::new(), floor, all, everything: false, page: None, ids: vec![], last: false, listed: false, newest: 0, met: 0, gap: under_way.is_some_and(|f| f.gap) };
    Some(s::Progress { checkpoint: front.checkpoint.clone(), continuation: serde_json::to_string(&f).ok() })
}
/// After the walk, the history: from where it was followed to (LIVE_STREAM), else from the
/// pass's start, so labels and deletions since are right now, not at the pass's end.
pub fn front_history(main: &s::Progress, live: &s::Progress) -> Option<s::Progress> {
    let n = |p: &s::Progress| history_floor(p).and_then(|v| v.parse::<u64>().ok());
    let base = n(main)?;
    if n(live).is_some_and(|l| l >= base) {
        Some(live.clone())
    } else {
        Some(s::Progress { checkpoint: Some(base.to_string()), continuation: None })
    }
}
/// Where the history stood when the last walk that ended began: where it can be followed from
/// when the pass's own start has expired (Gmail keeps about a week).
pub fn front_base(main: &s::Progress, front: &s::Progress) -> Option<String> {
    front_done(front, &pass_under_way(main)?.0).map(|d| d.history)
}
/// Whether the newest mail of a pass under way is here whole and its history followed to the end:
/// new mail then comes by the history alone.
pub fn front_settled(main: &s::Progress, front: &s::Progress, live: &s::Progress) -> bool {
    let Some((generation, ..)) = pass_under_way(main) else { return true };
    let n = |p: &s::Progress| history_floor(p).and_then(|v| v.parse::<u64>().ok());
    front.continuation.is_none() && front_done(front, &generation).is_some() && live.continuation.is_none() && live.checkpoint.is_some() && n(live).zip(n(main)).is_some_and(|(l, m)| l >= m)
}
/// Mail that came after this (UTC ms) is still being read: a walk that found more missing than
/// one page's worth. None: nothing known to be missing.
pub fn front_missing(main: &s::Progress, front: &s::Progress) -> Option<i64> {
    let (generation, ..) = pass_under_way(main)?;
    let f = serde_json::from_str::<Front>(front.continuation.as_deref()?).ok()?;
    f.floor.filter(|_| f.gap && f.generation == generation)
}
pub fn history_floor(p: &s::Progress) -> Option<String> {
    if let Some(c) = p
        .continuation
        .as_deref()
        .and_then(|v| serde_json::from_str::<Cursor>(v).ok())
    {
        return Some(match c {
            Cursor::Scan { base, .. } | Cursor::Chunk { base, .. } | Cursor::Relist { base, .. } => base,
            Cursor::History { start, .. } => start,
            Cursor::Sweep { head, .. } => head,
        });
    }
    p.checkpoint.clone()
}
/// What a page of history says of one message.
#[derive(Default)]
struct Told {
    deleted: bool,
    added: bool,
    /// Its thread and labels as the last event names them, and that event's position.
    named: Option<(String, Vec<String>, u64)>,
    /// The last event names its thread and no labels (Gmail leaves an empty list out).
    bare: Option<(String, u64)>,
    /// Every label change the page names, oldest first.
    labels: Vec<s::LabelEvent>,
    /// The last record that names it.
    last: u64,
}
/// How the history is followed: `live`, ahead of the main stream's own position (gone, it is the
/// caller's to start afresh); `pass`, while a first pass is under way; `mark`, as seen by it.
#[derive(Default)]
struct Follow {
    live: bool,
    pass: bool,
    mark: Option<String>,
}
/// One message's read (round 12): the message, gone, or an answer that couldn't be read.
enum Got {
    Message(Box<Message>),
    Gone,
    Unreadable(&'static str),
}
fn more(c: Cursor) -> Result<s::PageEnd> {
    Ok(s::PageEnd::More(
        serde_json::to_string(&c).map_err(|_| Error::Protocol)?,
    ))
}
fn valid(id: &str) -> Result<&str> {
    if id.is_empty()
        || id.len() > 512
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        Err(Error::Protocol)
    } else {
        Ok(id)
    }
}
fn query(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}
/// What domain::google_results reads: Google's sealed copy of what it found, the handovers that say
/// where the lines Google wrote end, and the lines of mail that was taken in elsewhere.
const CONFIRMS: &[&str] = &["ARC-Authentication-Results", "Received", "X-Gmail-Fetch-Info"];
fn headers(thread: bool) -> Vec<(String, String)> {
    let fields = if thread {
        "messages(id,threadId,historyId,labelIds,internalDate,sizeEstimate,snippet,payload(mimeType,filename,headers))"
    } else {
        "id,threadId,historyId,labelIds,internalDate,sizeEstimate,snippet,payload(mimeType,filename,headers)"
    };
    let mut q = query(&[("format", "metadata"), ("fields", fields)]);
    q.extend(
        [
            "Message-ID",
            "References",
            "In-Reply-To",
            "Reply-To",
            "Delivered-To",
            "X-Original-To",
            "X-Forwarded-To",
            "X-Forwarded-For",
            "Bcc",
            "Subject",
            "From",
            "To",
            "Cc",
            "List-Id",
            "List-Unsubscribe",
            "List-Unsubscribe-Post",
            "Precedence",
            "Auto-Submitted",
            "X-Auto-Response-Suppress",
            "Feedback-ID",
            "Content-Type",
            "Content-Disposition",
        ]
        .iter()
        .chain(CONFIRMS)
        .map(|n| ("metadataHeaders".into(), n.to_string())),
    );
    q
}
pub fn mailbox(a: &str, l: &str) -> String {
    format!("{a}:g:l:{l}")
}
fn collection(a: &str, id: &str, name: String, system: bool) -> s::Collection {
    s::Collection {
        key: mailbox(a, id),
        name,
        role: match id {
            "INBOX" => s::Role::Inbox,
            "SENT" => s::Role::Sent,
            "TRASH" => s::Role::Trash,
            "SPAM" => s::Role::Junk,
            "DRAFT" => s::Role::Drafts,
            "IMPORTANT" => s::Role::Important,
            "STARRED" => s::Role::Flagged,
            "UNREAD" => s::Role::Unread,
            k if k.starts_with("CATEGORY_") => s::Role::Category,
            _ if system => s::Role::System,
            _ => s::Role::Custom,
        },
    }
}
/// Lazy loader for the known entries of a subset of message keys (`Store::google_subset`).
pub type SubsetLoader =
    Arc<dyn Fn(Vec<String>) -> s::Call<'static, Vec<s::ReplicaEntry>> + Send + Sync>;
/// Lazy loader for all known entries of the account (`Store::google_known`), run at most once.
pub type FullLoader = Arc<dyn Fn() -> s::Call<'static, Vec<s::ReplicaEntry>> + Send + Sync>;

struct KnownLoader {
    subset: SubsetLoader,
    all: FullLoader,
}

struct KnownState {
    entries: BTreeMap<String, s::ReplicaEntry>,
    /// True once `entries` holds the full account replica (passed eagerly or loaded via `all`).
    all_loaded: bool,
    /// Keys already loaded (found or absent) or mutated/erased while `!all_loaded`.
    /// When `ensure_all_known` runs later on the same `Gmail`, these keys keep their in-memory
    /// state (including erasures) over what the database snapshot returns.
    loaded_keys: BTreeSet<String>,
}

pub struct Gmail {
    api: Arc<Api>,
    account: String,
    expected: Option<String>,
    baseline: Mutex<Option<String>>,
    /// The mailbox's message count from the last profile read, reported once with the next page.
    estimate: Mutex<Option<u64>>,
    /// IDs listed so far under the label a Relist is walking: (generation, label, IDs). Lost on
    /// restart, which restarts that label's listing.
    relisted: Mutex<Option<(String, String, BTreeSet<String>)>>,
    first_pull: std::sync::atomic::AtomicBool,
    known: Mutex<KnownState>,
    loader: Option<KnownLoader>,
    labels: Mutex<BTreeSet<String>>,
    /// The pass whose front was walked by this source (its generation).
    pass: Mutex<Option<String>>,
}
impl Gmail {
    pub fn new(
        api: Arc<Api>,
        account: String,
        expected: Option<String>,
        entries: Vec<s::ReplicaEntry>,
    ) -> Self {
        Self {
            api,
            account,
            expected,
            baseline: Default::default(),
            estimate: Default::default(),
            relisted: Default::default(),
            first_pull: true.into(),
            known: Mutex::new(KnownState {
                entries: entries.into_iter().map(|e| (e.id.clone(), e)).collect(),
                all_loaded: true,
                loaded_keys: BTreeSet::new(),
            }),
            loader: None,
            labels: Default::default(),
            pass: Default::default(),
        }
    }
    /// Construct a `Gmail` source that defers reading the account's replica until `pull` needs it:
    /// caught-up single-page history rounds ask `subset` for changed keys only (0 DB work when
    /// nothing changed), while multi-page histories, continuations, scans, relists, sweeps,
    /// front walks, and expired/unreadable histories load everything once via `all`.
    pub fn new_lazy(
        api: Arc<Api>,
        account: String,
        expected: Option<String>,
        subset: SubsetLoader,
        all: FullLoader,
    ) -> Self {
        Self {
            api,
            account,
            expected,
            baseline: Default::default(),
            estimate: Default::default(),
            relisted: Default::default(),
            first_pull: true.into(),
            known: Mutex::new(KnownState {
                entries: BTreeMap::new(),
                all_loaded: false,
                loaded_keys: BTreeSet::new(),
            }),
            loader: Some(KnownLoader { subset, all }),
            labels: Default::default(),
            pass: Default::default(),
        }
    }
    async fn ensure_all_known(&self, state: &mut KnownState) -> Result<()> {
        if state.all_loaded {
            return Ok(());
        }
        if let Some(loader) = &self.loader {
            for e in (loader.all)().await? {
                if !state.loaded_keys.contains(&e.id) {
                    state.entries.insert(e.id.clone(), e);
                }
            }
        }
        state.all_loaded = true;
        state.loaded_keys.clear();
        Ok(())
    }
    async fn load_subset_known(
        &self,
        state: &mut KnownState,
        lookup: Option<&LiveLookup<'_>>,
        keys: Vec<String>,
    ) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        if let Some(load) = lookup {
            let loaded = load(keys.clone()).await?;
            if !state.all_loaded {
                state.loaded_keys.extend(keys);
            }
            for e in loaded {
                state.entries.insert(e.id.clone(), e);
            }
            return Ok(());
        }
        if state.all_loaded {
            return Ok(());
        }
        let Some(loader) = &self.loader else {
            return Ok(());
        };
        let mut missing = Vec::new();
        let mut seen = BTreeSet::new();
        for k in keys {
            if !state.loaded_keys.contains(&k) && seen.insert(k.clone()) {
                missing.push(k);
            }
        }
        if !missing.is_empty() {
            let loaded = (loader.subset)(missing.clone()).await?;
            // Record keys only after the subset load succeeds so a transient failure never
            // causes a subsequent `ensure_all_known` to omit those entries.
            state.loaded_keys.extend(missing);
            for e in loaded {
                state.entries.insert(e.id.clone(), e);
            }
        }
        Ok(())
    }
    fn mid(&self, id: &str) -> String {
        format!("{}:g:m:{id}", self.account)
    }
    fn native<'a>(&self, id: &'a str) -> Result<&'a str> {
        valid(
            id.strip_prefix(&format!("{}:g:m:", self.account))
                .ok_or(Error::Gone)?,
        )
    }
    async fn profile(&self) -> Result<Profile> {
        let p: Profile = self
            .api
            .get(
                "profile",
                &query(&[("fields", "emailAddress,historyId,messagesTotal")]),
                1,
                65536,
            )
            .await?;
        if p.email_address.is_empty()
            || self
                .expected
                .as_ref()
                .is_some_and(|v| !v.eq_ignore_ascii_case(&p.email_address))
        {
            return Err(Error::Authorization);
        }
        valid(&p.history_id)?;
        Ok(p)
    }
    async fn fetch(&self, id: &str, meta: bool) -> Result<Message> {
        let q = if meta {
            headers(false)
        } else {
            query(&[("format", "minimal"), ("fields", "id,threadId,historyId,labelIds")])
        };
        let m: Message = self
            .api
            .get(&format!("messages/{}", valid(id)?), &q, 20, 1024 * 1024)
            .await?;
        if m.id != id {
            return Err(Error::Protocol);
        }
        Ok(m)
    }
    #[allow(clippy::too_many_arguments, reason = "what is known of the message, passed through")]
    /// A message whose answer couldn't be read (round 12): a new one is listed as such
    /// (s::unreadable_entry) in its thread and labels when known (else its own conversation and
    /// the inbox), to be read again on a schedule; a known one is only marked present.
    async fn mark(
        &self,
        known: &mut BTreeMap<String, s::ReplicaEntry>,
        id: &str,
        thread: Option<&str>,
        labels: &[String],
        generation: Option<&str>,
        reason: &str,
        c: &mut Vec<s::Change>,
    ) {
        let key = self.mid(id);
        if std::env::var_os("INBOX_LOG").is_some() {
            eprintln!("source-gmail: message {id} couldn't be read ({reason})");
        }
        if let Some(e) = known.get_mut(&key) {
            if let Some(g) = generation
                && e.generation.as_deref() != Some(g)
            {
                e.generation = Some(g.to_owned());
                c.push(s::Change::Observed { entry: key, generation: g.to_owned() });
            }
            return;
        }
        let mut boxes = vec![];
        {
            let mut have = self.labels.lock().await;
            for l in labels.iter().filter(|l| valid(l).is_ok()) {
                if have.insert(l.clone()) {
                    self.api.forget_catalog();
                    c.push(s::Change::Collection(collection(&self.account, l, l.clone(), false)));
                }
                boxes.push(mailbox(&self.account, l));
            }
        }
        if boxes.is_empty() {
            boxes.push(mailbox(&self.account, "INBOX"));
        }
        boxes.sort();
        boxes.dedup();
        let thread = format!("{}:g:t:{}", self.account, thread.filter(|t| valid(t).is_ok()).unwrap_or(id));
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        c.extend(s::unreadable_entry(&key, &thread, now, boxes.clone(), reason));
        known.insert(key.clone(), s::ReplicaEntry { row: i64::MAX, date_ms: now, at: 0, size_estimate: None, id: key, boxes, unread: true, starred: false, generation: generation.map(str::to_owned) });
    }
    /// observe, but a message whose fields can't be read is marked, not the page failed.
    async fn take(
        &self,
        known: &mut BTreeMap<String, s::ReplicaEntry>,
        m: Message,
        seen: Seen,
        generation: Option<&str>,
        c: &mut Vec<s::Change>,
    ) -> Result<()> {
        let (id, thread, labels) = (m.id.clone(), m.thread_id.clone(), m.label_ids.clone());
        let mut mine = vec![];
        match self.observe(known, m, seen, generation, &mut mine).await {
            Ok(()) => {
                c.extend(mine);
                Ok(())
            }
            Err(e) => match s::unreadable(&e) {
                Some(why) if valid(&id).is_ok() => {
                    self.mark(known, &id, Some(&thread), &labels, generation, why, c).await;
                    Ok(())
                }
                _ => Err(e),
            },
        }
    }
    fn erased(
        &self,
        known: &mut BTreeMap<String, s::ReplicaEntry>,
        id: &str,
        c: &mut Vec<s::Change>,
    ) {
        let key = self.mid(id);
        if known.remove(&key).is_some() {
            c.push(s::Change::RemoveEntry(key));
        }
    }
    async fn observe(
        &self,
        known: &mut BTreeMap<String, s::ReplicaEntry>,
        m: Message,
        seen: Seen,
        generation: Option<&str>,
        c: &mut Vec<s::Change>,
    ) -> Result<()> {
        let key = self.mid(valid(&m.id)?);
        let read = seen.named.is_none();
        let at = seen.named.unwrap_or(m.history_id);
        let newer = seen.newer_than.is_some_and(|p| at == 0 || at > p);
        let mail_headers = m.payload.as_ref().map(parts::compose_headers);
        let thread = format!("{}:g:t:{}", self.account, valid(&m.thread_id)?);
        let mut labels = self.labels.lock().await;
        let mut boxes = Vec::new();
        for l in &m.label_ids {
            // A label ID that can't be one is left out (round 12), not the message.
            if valid(l).is_err() {
                left_out("label id");
                continue;
            }
            if labels.insert(l.clone()) {
                // A label not in the list as read: read the list again next round for its name.
                self.api.forget_catalog();
                c.push(s::Change::Collection(collection(
                    &self.account,
                    l,
                    l.clone(),
                    false,
                )));
            }
            boxes.push(mailbox(&self.account, l));
        }
        boxes.sort();
        boxes.dedup();
        drop(labels);
        let unread = m.label_ids.iter().any(|l| l == "UNREAD");
        let starred = m.label_ids.iter().any(|l| l == "STARRED");
        if let Some(old) = known.get_mut(&key) {
            if old.size_estimate.is_none()
                && let Some(bytes) = m.size_estimate
            {
                old.size_estimate = Some(bytes);
                c.push(s::Change::SizeEstimate {
                    entry: key.clone(),
                    bytes,
                });
            }
            if newer || old.boxes != boxes || old.unread != unread || old.starred != starred {
                c.push(s::Change::Labels {
                    entry: key.clone(),
                    collections: boxes.clone(),
                    unread,
                    starred,
                    read,
                    at,
                    events: seen.events,
                });
                old.at = old.at.max(at);
                old.boxes = boxes;
                old.unread = unread;
                old.starred = starred;
            }
        } else {
            let date = m.internal_date.ok_or(Error::Protocol)?.clamp(0, s::MAX_DATE_MS);
            let n = m.payload.ok_or(Error::Protocol)?;
            // An envelope that cannot be read still lists the message, with a reason.
            let (title, author, to, cc, unreadable) = match parts::envelope(&n) {
                Ok((t, a, to, cc)) => (t, a, to, cc, false),
                Err(_) => ("(no subject)".to_string(), s::Actor { name: "Unknown".into(), endpoint: None }, vec![], vec![], true),
            };
            let category = if m.label_ids.iter().any(|s| s == "CATEGORY_SOCIAL") {
                "Social"
            } else if m.label_ids.iter().any(|s| s == "CATEGORY_PROMOTIONS") {
                "Promotions"
            } else if n.header("List-Id").is_some() {
                "Newsletters"
            } else if m.label_ids.iter().any(|s| s == "CATEGORY_UPDATES") {
                "Notifications"
            } else {
                "People"
            };
            c.push(s::Change::Conversation(s::Conversation {
                key: thread.clone(),
                title,
                last_ms: date,
                category: category.into(),
                team: false,
            }));
            c.push(s::Change::Entry(s::Entry {
                size_estimate: m.size_estimate,
                key: key.clone(),
                conversation: thread,
                author,
                to,
                cc,
                date_ms: date,
                preview: inbox_mail::gmail_snippet(m.snippet.as_deref().unwrap_or("")),
                unread,
                starred,
                collections: boxes.clone(),
                quoted: None,
                invite: None,
                parts: vec![s::Part {
                    charset: None,
                    cid: None,
                    key: parts::root_hint(&n).unwrap_or("gmail-complex").into(),
                    media_type: "message/rfc822".into(),
                    bytes: 0,
                    filename: None,
                    size_estimated: false,
                    downloadable: true,
                }],
            }));
            // Where this state stands in the history, for the events still to be read.
            if newer && at != 0 {
                c.push(s::Change::Labels { entry: key.clone(), collections: boxes.clone(), unread, starred, read, at, events: vec![] });
            }
            if unreadable {
                c.push(s::Change::Problem { entry: key.clone(), reason: "unreadableHeader".into() });
            } else if parts::encrypted(&n) {
                c.push(s::Change::Problem { entry: key.clone(), reason: "encrypted".into() });
            }
            known.insert(
                key.clone(),
                s::ReplicaEntry {
                    row: i64::MAX,
                    date_ms: date,
                    at,
                    size_estimate: m.size_estimate,
                    id: key.clone(),
                    boxes,
                    unread,
                    starred,
                    generation: None,
                },
            );
        }
        if let Some(headers) = mail_headers {
            c.push(s::Change::MailHeaders {
                entry: key.clone(),
                headers,
            });
        }
        if let Some(g) = generation
            && known
                .get(&key)
                .is_some_and(|old| old.generation.as_deref() != Some(g))
        {
            known.get_mut(&key).ok_or(Error::Protocol)?.generation = Some(g.into());
            c.push(s::Change::Observed {
                entry: key,
                generation: g.into(),
            });
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments, reason = "Gmail's request fields, passed through")]
    async fn scan(
        &self,
        pass: Pass,
        generation: String,
        base: String,
        page: Option<String>,
        size: usize,
        known: &mut BTreeMap<String, s::ReplicaEntry>,
    ) -> Result<s::ChangePage> {
        // The historical window budgets metadata work. List IDs a full Gmail page at
        // a time; chunk commits its unread suffix and yields between metadata batches.
        let size = INVENTORY_READ.try_with(|_| MAX_LIST_RESULTS).unwrap_or(size);
        let mut q = query(&[
            ("includeSpamTrash", "true"),
            ("fields", "messages(id,threadId),nextPageToken"),
        ]);
        q.push(("maxResults".into(), size.to_string()));
        match pass {
            Pass::Inbox => q.push(("labelIds".into(), "INBOX".into())),
            Pass::Starred => q.push(("labelIds".into(), "STARRED".into())),
            Pass::All => {}
        }
        let first = page.is_none();
        if let Some(p) = page {
            q.push(("pageToken".into(), p));
        }
        let ids: Listing = match self.api.get("messages", &q, 5, 2 * 1024 * 1024).await {
            Err(Error::InvalidCheckpoint) => {
                return Ok(s::ChangePage {
                    changes: vec![],
                    end: more(Cursor::Scan {
                        pass: Pass::Inbox,
                        generation: uuid::Uuid::new_v4().to_string(),
                        base: self.profile().await?.history_id,
                        page: None,
                    })?,
                });
            }
            other => other?,
        };
        if ids.messages.len() > size {
            return Err(Error::Limit);
        }
        self.chunk(
            pass,
            generation,
            base,
            ids.next_page_token,
            ids.messages,
            first,
            known,
        )
        .await
    }
    #[allow(clippy::too_many_arguments, reason = "Gmail's request fields, passed through")]
    async fn chunk(
        &self,
        pass: Pass,
        generation: String,
        base: String,
        next_page: Option<String>,
        mut ids: Vec<Id>,
        first: bool,
        known: &mut BTreeMap<String, s::ReplicaEntry>,
    ) -> Result<s::ChangePage> {
        if ids.len() > MAX_LIST_RESULTS {
            return Err(Error::Limit);
        }
        // Publish a newest-first prefix: at most one quota wave for first paint, two for backfill.
        // Keep the *identifiers*, never in-flight responses, in the atomic continuation.
        ids.retain(|i| {
            !known
                .get(&self.mid(&i.id))
                .is_some_and(|e| e.generation.as_ref() == Some(&generation))
        });
        let fresh = self
            .first_pull
            .swap(false, std::sync::atomic::Ordering::Relaxed);
        let allowance = if (fresh || first) && Lane::background() {
            20
        } else if fresh || first {
            80
        } else {
            160
        };
        // Validate even the suffix before publishing it as durable work.
        for i in &ids {
            valid(&i.id)?;
            valid(&i.thread_id)?;
        }
        let mut weights = BTreeMap::new();
        let mut units = 0;
        let mut take = 0;
        for i in &ids {
            let count = weights.entry(i.thread_id.as_str()).or_insert(0);
            let extra = if *count < 2 { 20 } else { 0 };
            if units + extra > allowance || take >= 128 {
                break;
            }
            *count += 1;
            units += extra;
            take += 1;
        }
        let rest = ids.split_off(take);
        let mut messages = vec![];
        let mut changes = vec![];
        for (id, t, m) in self.read_many(ids).await? {
            match m {
                Got::Message(m) => messages.push(*m),
                Got::Gone => self.erased(known, &id, &mut changes),
                Got::Unreadable(why) => self.mark(known, &id, Some(&t), &[], Some(&generation), why, &mut changes).await,
            }
        }
        messages.sort_by_key(|m| std::cmp::Reverse(m.internal_date.unwrap_or(0)));
        let from = base.parse().ok();
        for m in messages {
            self.take(known, m, Seen { newer_than: from, ..Default::default() }, Some(&generation), &mut changes)
                .await?;
        }
        let next = if !rest.is_empty() {
            Cursor::Chunk {
                pass,
                generation,
                base,
                page: next_page,
                ids: rest,
            }
        } else {
            match next_page {
                Some(p) => Cursor::Scan {
                    pass,
                    generation,
                    base,
                    page: Some(p),
                },
                None if !matches!(pass, Pass::All) => Cursor::Scan {
                    pass: if matches!(pass, Pass::Inbox) {
                        Pass::Starred
                    } else {
                        Pass::All
                    },
                    generation,
                    base,
                    page: None,
                },
                None => Cursor::History {
                    start: base,
                    page: None,
                    skip: 0,
                    after: None,
                    generation: Some(generation),
                },
            }
        };
        Ok(s::ChangePage {
            changes,
            end: more(next)?,
        })
    }
    /// Messages' metadata, each with its thread: one at a time, a conversation's together from
    /// three of it on (with its other messages: they were paid for).
    async fn read_many(&self, ids: Vec<Id>) -> Result<Vec<(String, String, Got)>> {
        let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for i in ids {
            groups.entry(i.thread_id).or_default().push(i.id);
        }
        let mut jobs = Vec::new();
        for (t, g) in groups {
            if g.len() >= 3 {
                jobs.push((t, g));
            } else {
                for id in g {
                    jobs.push((t.clone(), vec![id]));
                }
            }
        }
        let mut reads = stream::iter(jobs)
            .map(|(t, g)| async move {
                let mut found = BTreeMap::new();
                if g.len() >= 3 {
                    match self
                        .api
                        .get::<Thread>(&format!("threads/{t}"), &headers(true), 40, 2 * 1024 * 1024)
                        .await
                    {
                        Ok(th) => {
                            for m in th.messages {
                                // Another thread's message in the answer: left to its own read.
                                if m.thread_id != t || valid(&m.id).is_err() {
                                    left_out("thread message");
                                    continue;
                                }
                                // Keep the thread's other messages too (they were paid for): a
                                // later page then skips them instead of reading each for 20.
                                found.insert(m.id.clone(), m);
                            }
                        }
                        // Too big, gone, or an answer that can't be read: each message alone.
                        Err(e) if matches!(e, Error::Limit) || e.not_found() || s::unreadable(&e).is_some() => (),
                        Err(e) => return Err(e),
                    }
                }
                // A lone oversized thread must not fall back to a serialized chain of message GETs.
                let mut missing = g
                    .into_iter()
                    .map(|id| {
                        let cached = found.remove(&id);
                        (id, cached)
                    })
                    .collect::<Vec<_>>();
                missing.extend(found.into_iter().filter(|(id, _)| valid(id).is_ok()).map(|(id, m)| (id, Some(m))));
                let t = t.clone();
                stream::iter(missing)
                    .map(move |(id, cached)| {
                        let t = t.clone();
                        async move {
                            let m = match cached {
                                Some(m) => Got::Message(Box::new(m)),
                                None => match self.fetch(&id, true).await {
                                    Ok(m) => Got::Message(Box::new(m)),
                                    Err(e) if e.not_found() => Got::Gone,
                                    Err(e) => match s::unreadable(&e) {
                                        Some(why) => Got::Unreadable(why),
                                        None => return Err(e),
                                    },
                                },
                            };
                            Ok((id, t, m))
                        }
                    })
                    .buffered(6)
                    .try_collect::<Vec<_>>()
                    .await
            })
            .buffered(6);
        let mut out = vec![];
        while let Some(group) = reads.try_next().await? {
            out.extend(group);
        }
        Ok(out)
    }
    /// One page of the front walk: some of the newest listed mail that isn't here, read (its
    /// place kept by the caller with it). The Inbox first, then all mail, newest first, to the
    /// floor.
    async fn front(&self, mut f: Front, known: &mut BTreeMap<String, s::ReplicaEntry>) -> Result<s::ChangePage> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let mut changes = vec![];
        if f.history.is_empty() {
            let p = self.profile().await?;
            f.history = p.history_id;
            // What the mailbox holds now: what is still to come is said from here on, not when
            // the pass goes on.
            changes.extend(p.messages_total.map(|messages| s::Change::Estimate { messages }));
        }
        // Where the pass's listing began: the first message it ever kept, the newest there was then
        // (the new-mail look's carry no mark). Not the newest it has kept: it reads a conversation
        // whole, a reply that came since with it. Nothing kept: it lists what is there when it
        // begins.
        let floor = *f.floor.get_or_insert_with(|| known.values().filter(|e| e.generation.is_some() && e.date_ms <= now).min_by_key(|e| e.row).map_or(now, |e| e.date_ms));
        if f.ids.is_empty() && !f.last {
            let mut q = query(&[("includeSpamTrash", "true"), ("fields", "messages(id,threadId),nextPageToken"), ("maxResults", "500")]);
            if !f.everything {
                q.push(("labelIds".into(), "INBOX".into()));
            }
            if let Some(p) = &f.page {
                q.push(("pageToken".into(), p.clone()));
            }
            match self.api.get::<Listing>("messages", &q, 5, 512 * 1024).await {
                Ok(l) => {
                    f.last = l.next_page_token.is_none();
                    f.page = l.next_page_token;
                    f.ids = l.messages;
                }
                // A place in a list that no longer holds: from its top (what is here costs nothing).
                Err(Error::InvalidCheckpoint) if f.page.is_some() => (f.page, f.listed, f.met) = (None, false, 0),
                Err(e) => return Err(e),
            }
        }
        // As far as the reads of one commit go, or the floor.
        let allowance = 200;
        let (mut end, mut units, mut met) = (0, 0, f.met);
        let mut wanted = vec![];
        for i in &f.ids {
            match known.get(&self.mid(&i.id)) {
                Some(e) => met = if e.date_ms <= floor { met + 1 } else { 0 },
                None if units + 20 > allowance => break,
                None => {
                    units += 20;
                    wanted.push(i.clone());
                }
            }
            end += 1;
            if met >= MET {
                break;
            }
        }
        f.gap |= end < f.ids.len() && met < MET;
        let mut messages = vec![];
        for (id, t, m) in self.read_many(wanted).await? {
            match m {
                Got::Message(m) => messages.push(*m),
                Got::Gone => self.erased(known, &id, &mut changes),
                Got::Unreadable(why) => self.mark(known, &id, Some(&t), &[], Some(&f.generation), why, &mut changes).await,
            }
        }
        messages.sort_by_key(|m| std::cmp::Reverse(m.internal_date.unwrap_or(0)));
        for m in messages {
            self.take(known, m, Seen { newer_than: Some(0), ..Default::default() }, Some(&f.generation), &mut changes).await?;
        }
        // The same stretch again, every date known now.
        for i in f.ids.drain(..end).collect::<Vec<_>>() {
            let Some(e) = known.get(&self.mid(&i.id)) else { continue };
            if !f.listed && e.date_ms <= now {
                f.newest = e.date_ms;
                f.listed = true;
            }
            f.met = if e.date_ms <= floor { f.met + 1 } else { 0 };
            if f.met >= MET {
                break;
            }
        }
        if f.met >= MET || (f.ids.is_empty() && f.last) {
            if f.all && !f.everything {
                f = Front { everything: true, page: None, ids: vec![], last: false, listed: false, newest: 0, met: 0, ..f };
            } else {
                let done = FrontDone { generation: f.generation, upto: floor.max(f.newest), history: f.history };
                return Ok(s::ChangePage { changes, end: s::PageEnd::Complete(serde_json::to_string(&done).map_err(|_| Error::Protocol)?) });
            }
        }
        Ok(s::ChangePage { changes, end: s::PageEnd::More(serde_json::to_string(&f).map_err(|_| Error::Protocol)?) })
    }
    #[allow(clippy::too_many_arguments, clippy::type_complexity, reason = "the history request's fields and the caller's lookups, passed through")]
    async fn history(
        &self,
        lookup: Option<&LiveLookup<'_>>,
        follow: Follow,
        start: String,
        page: Option<String>,
        after: Option<(u64, String)>,
        generation: Option<String>,
        size: usize,
        state: &mut KnownState,
    ) -> Result<s::ChangePage> {
        let live = follow.live;
        // What it reads is marked as seen by the pass under way, which then leaves it.
        let mark = generation.clone().or(follow.mark);
        let mark = mark.as_deref();
        // At most this many messages read for a page; what costs no read isn't counted.
        let size = size.min(64);
        let mut q = query(&[
            ("startHistoryId", &start),
            (
                "fields",
                "history(id,messagesAdded,labelsAdded,labelsRemoved,messagesDeleted),historyId,nextPageToken",
            ),
        ]);
        // 2 units a page whatever it holds (500 records at most).
        q.push(("maxResults".into(), if size < 64 && after.is_none() { size } else { 500 }.to_string()));
        if let Some(p) = &page {
            q.push(("pageToken".into(), p.clone()));
        }
        let h: HistoryPage = match self.api.get("history", &q, 2, 4 * 1024 * 1024).await {
            Ok(h) => h,
            Err(Error::InvalidCheckpoint) if page.is_some() => {
                return Ok(s::ChangePage {
                    changes: vec![],
                    end: more(Cursor::History {
                        start,
                        page: None,
                        skip: 0,
                        after: None,
                        generation,
                    })?,
                });
            }
            Err(e) if (e.not_found() || s::unreadable(&e).is_some()) && live => return Err(Error::InvalidCheckpoint),
            // A history page that can't be read (round 12) is treated as history gone: the
            // mailbox is listed again, each message read alone. Load everything before checking
            // `is_empty()` so an unloaded lazy replica is never mistaken for an empty mailbox.
            Err(e) if (e.not_found() || s::unreadable(&e).is_some()) && !live => {
                self.ensure_all_known(state).await?;
                if !state.entries.is_empty() {
                    let h = self.profile().await?.history_id;
                    let mut labels: Vec<String> = self.labels.lock().await.iter().filter(|l| *l != "CHAT").cloned().collect();
                    for l in ["INBOX", "UNREAD", "STARRED", "SENT", "DRAFT", "SPAM", "TRASH", "IMPORTANT"] {
                        if !labels.iter().any(|v| v == l) {
                            labels.push(l.into());
                        }
                    }
                    return Ok(s::ChangePage {
                        changes: vec![],
                        end: more(Cursor::Relist {
                            generation: uuid::Uuid::new_v4().to_string(),
                            base: h,
                            labels,
                            at: 0,
                            page: None,
                            fetch: vec![],
                        })?,
                    });
                } else if e.not_found() {
                    let h = self.profile().await?.history_id;
                    return self
                        .scan(
                            Pass::Inbox,
                            uuid::Uuid::new_v4().to_string(),
                            h,
                            None,
                            size,
                            &mut state.entries,
                        )
                        .await;
                } else {
                    return Err(e);
                }
            }
            Err(e) => return Err(e),
        };
        if valid(&h.history_id).is_err() {
            return Err(Error::InvalidCheckpoint);
        }
        // Per message: deleted, and for a label change the labels and thread the event names
        // (the latest event wins): a message already here takes them without a read. What each
        // event changed goes along: the store tells this account's own writes coming back, which
        // must not undo a newer one here (Change::Labels).
        let mut events: BTreeMap<String, Told> = BTreeMap::new();
        for r in h.history {
            for e in r.messages_added {
                valid(&e.message.id)?;
                let t = events.entry(e.message.id).or_default();
                (t.deleted, t.named, t.bare, t.added) = (false, None, None, true);
                t.last = t.last.max(r.id);
            }
            for (e, added) in r.labels_added.into_iter().map(|e| (e, true)).chain(r.labels_removed.into_iter().map(|e| (e, false))) {
                valid(&e.message.id)?;
                let t = events.entry(e.message.id).or_default();
                t.deleted = false;
                t.last = t.last.max(r.id);
                // An added message stays a read (its headers aren't here yet).
                (t.named, t.bare) = match (e.message.thread_id, e.message.label_ids) {
                    _ if t.added => (None, None),
                    (Some(thread), Some(l)) => (Some((thread, l, r.id)), None),
                    (Some(thread), None) => (None, Some((thread, r.id))),
                    _ => (None, None),
                };
                // Once a record, however often it names it: one write is one change.
                for l in &e.changed {
                    let ev = s::LabelEvent { at: r.id, collection: mailbox(&self.account, l), added };
                    if r.id == 0 || !t.labels.contains(&ev) {
                        t.labels.push(ev);
                    }
                }
            }
            for e in r.messages_deleted {
                valid(&e.message.id)?;
                *events.entry(e.message.id).or_default() = Told { deleted: true, last: r.id, ..Default::default() };
            }
        }
        let mut events: Vec<_> = events.into_iter().map(|(id, told)| ((told.last, id), told)).filter(|(at, _)| after.as_ref().is_none_or(|a| at > a)).collect();
        events.sort_by(|a, b| a.0.cmp(&b.0));
        let n = events.len();
        let mut changes = vec![];
        // If this round has more pages to come (another history page or more events than one
        // page can take), load the full replica once before touching any entry so continuation
        // pages never merge a stale database snapshot over earlier in-round edits or erasures.
        if lookup.is_none() && !state.all_loaded && (h.next_page_token.is_some() || n > size) {
            self.ensure_all_known(state).await?;
        } else if n > 0 {
            let keys = events.iter().map(|((_, id), _)| self.mid(id)).collect();
            self.load_subset_known(state, lookup, keys).await?;
        }
        let known = &mut state.entries;
        let mut targets: Vec<_> = vec![];
        let mut taken = 0;
        let mut upto = None;
        for ((at, id), mut told) in events {
            if targets.len() >= size {
                break;
            }
            taken += 1;
            upto = Some((at, id.clone()));
            let key = self.mid(&id);
            match known.get_mut(&key) {
                // What is here of it is from after all this.
                Some(e) if !told.deleted && told.last != 0 && e.at >= told.last => {
                    if let Some(g) = mark
                        && e.generation.as_deref() != Some(g)
                    {
                        e.generation = Some(g.to_owned());
                        changes.push(s::Change::Observed { entry: key, generation: g.to_owned() });
                    }
                    continue;
                }
                // Not downloaded yet: the pass reads it as it is when it gets there. Come into the
                // Inbox, it is wanted now.
                None if follow.pass && !told.added && !told.deleted && !told.labels.iter().any(|l| l.added && l.collection == mailbox(&self.account, "INBOX")) => continue,
                _ => {}
            }
            // Metadata costs the same as minimal. Repair only IDs history already has to fetch.
            let meta = known
                .get(&self.mid(&id))
                .is_none_or(|e| e.size_estimate.is_none());
            // No labels named: none left, when what the events changed leaves none of those it had
            // here (a read message archived: a messages.get, 20 units, for each of a bulk archive's).
            if let Some((thread, at)) = told.bare.take()
                && let Some(e) = known.get(&self.mid(&id))
            {
                let mut left: BTreeSet<&String> = e.boxes.iter().collect();
                for l in &told.labels {
                    if l.added { left.insert(&l.collection) } else { left.remove(&l.collection) };
                }
                if left.is_empty() {
                    told.named = Some((thread, vec![], at));
                }
            }
            // A label change on a message already here (a bulk archive's own echo, or one made
            // elsewhere): its labels are in the event, so no messages.get (5 units each).
            if let Some((thread, labels, at)) = told.named.clone().filter(|_| !told.deleted && !meta) {
                let m = Message { id: id.clone(), thread_id: thread, label_ids: labels, internal_date: None, size_estimate: None, snippet: None, payload: None, history_id: at };
                self.take(known, m, Seen { events: told.labels, named: Some(at), newer_than: Some(0) }, mark, &mut changes).await?;
                continue;
            }
            targets.push((id, meta, told));
        }
        let mut reads = stream::iter(targets)
            .map(|(id, meta, told)| async move {
                let m = if told.deleted {
                    Got::Gone
                } else {
                    match self.fetch(&id, meta).await {
                        Ok(m) => Got::Message(Box::new(m)),
                        Err(e) if e.not_found() => Got::Gone,
                        Err(e) => match s::unreadable(&e) {
                            Some(why) => Got::Unreadable(why),
                            None => return Err(e),
                        },
                    }
                };
                Ok((id, m, told))
            })
            .buffered(6);
        while let Some((id, m, told)) = reads.try_next().await? {
            if let Got::Unreadable(why) = m {
                let (t, l) = told.named.map_or((None, vec![]), |(t, l, _)| (Some(t), l));
                self.mark(known, &id, t.as_deref(), &l, mark, why, &mut changes).await;
            } else if let Got::Message(m) = m {
                self.take(known, *m, Seen { events: told.labels, named: None, newer_than: Some(0) }, mark, &mut changes)
                    .await?;
            } else {
                if live && !known.contains_key(&self.mid(&id)) {
                    changes.push(s::Change::RemoveEntry(self.mid(&id)));
                } else {
                    self.erased(known, &id, &mut changes);
                }
            }
        }
        let end = if taken < n {
            more(Cursor::History {
                start,
                page,
                skip: 0,
                after: upto,
                generation,
            })?
        } else if let Some(token) = h.next_page_token {
            more(Cursor::History {
                start,
                page: Some(token),
                skip: 0,
                after: None,
                generation,
            })?
        } else if let Some(generation) = generation {
            more(Cursor::Sweep {
                generation,
                head: h.history_id,
            })?
        } else {
            s::PageEnd::Complete(h.history_id)
        };
        Ok(s::ChangePage { changes, end })
    }
    #[allow(clippy::too_many_arguments)]
    async fn relist(
        &self,
        generation: String,
        base: String,
        labels: Vec<String>,
        at: usize,
        mut page: Option<String>,
        mut fetch: Vec<Id>,
        size: usize,
        known: &mut BTreeMap<String, s::ReplicaEntry>,
    ) -> Result<s::ChangePage> {
        let mut changes = vec![];
        // First read the messages already found new or changed, a bounded number per page.
        if !fetch.is_empty() {
            let rest = fetch.split_off(fetch.len().min(size.max(1)));
            let label = (at > 0).then(|| labels.get(at - 1).cloned()).flatten();
            let mut reads = stream::iter(fetch)
                .map(|i| async move {
                    match self.fetch(&i.id, true).await {
                        Ok(m) => Ok((i, Got::Message(Box::new(m)))),
                        Err(e) if e.not_found() => Ok((i, Got::Gone)),
                        Err(e) => match s::unreadable(&e) {
                            Some(why) => Ok((i, Got::Unreadable(why))),
                            None => Err(e),
                        },
                    }
                })
                .buffered(6);
            while let Some((i, m)) = reads.try_next().await? {
                match m {
                    Got::Message(m) => self.take(known, *m, Seen { newer_than: base.parse().ok(), ..Default::default() }, Some(&generation), &mut changes).await?,
                    Got::Gone => self.erased(known, &i.id, &mut changes),
                    Got::Unreadable(why) => {
                        let t = (!i.thread_id.is_empty()).then_some(i.thread_id.as_str());
                        self.mark(known, &i.id, t, label.as_slice(), Some(&generation), why, &mut changes).await;
                    }
                }
            }
            return Ok(s::ChangePage {
                changes,
                end: more(Cursor::Relist { generation, base, labels, at, page, fetch: rest })?,
            });
        }
        if at > labels.len() {
            return Ok(s::ChangePage { changes, end: more(Cursor::Sweep { generation, head: base })? });
        }
        let label = (at > 0).then(|| labels[at - 1].clone());
        let tag = label.clone().unwrap_or_default();
        {
            // A restart lost the IDs listed so far under this label: list it again from the top.
            let mut seen = self.relisted.lock().await;
            if seen.as_ref().is_none_or(|(g, l, _)| *g != generation || *l != tag) {
                if page.is_some() && at > 0 {
                    page = None;
                }
                *seen = Some((generation.clone(), tag.clone(), BTreeSet::new()));
            }
        }
        let mut q = query(&[("includeSpamTrash", "true"), ("fields", "messages(id,threadId),nextPageToken"), ("maxResults", "500")]);
        if let Some(l) = &label {
            q.push(("labelIds".into(), l.clone()));
        }
        if let Some(p) = &page {
            q.push(("pageToken".into(), p.clone()));
        }
        let ids: Listing = match self.api.get("messages", &q, 5, 2 * 1024 * 1024).await {
            // A label deleted meanwhile: nothing carries it any more.
            Err(e) if label.is_some() && (e.not_found() || matches!(e, Error::Provider(s::ProviderFailure { kind: s::FailureKind::InvalidRequest, .. }))) => Listing { messages: vec![], next_page_token: None },
            other => other?,
        };
        let mut found = vec![];
        {
            let mut seen = self.relisted.lock().await;
            let set = &mut seen.as_mut().ok_or(Error::Protocol)?.2;
            for i in ids.messages {
                let key = self.mid(&i.id);
                set.insert(i.id.clone());
                match (&label, known.get_mut(&key)) {
                    // Whole mailbox: a known message only needs to be marked present.
                    (None, Some(e)) => {
                        if e.generation.as_deref() != Some(&generation) {
                            e.generation = Some(generation.clone());
                            changes.push(s::Change::Observed { entry: key, generation: generation.clone() });
                        }
                    }
                    (None, None) => found.push(i),
                    // A label: a known message that lacks it changed while history was gone.
                    (Some(l), Some(e)) => {
                        if !e.boxes.contains(&mailbox(&self.account, l)) {
                            found.push(i);
                        }
                    }
                    (Some(_), None) => {}
                }
            }
        }
        let (next_at, next_page) = match ids.next_page_token {
            Some(p) => (at, Some(p)),
            None => {
                // The label's listing is complete: known messages carrying it that were not
                // listed lost it.
                if let Some(l) = &label {
                    let seen = self.relisted.lock().await;
                    let set = &seen.as_ref().ok_or(Error::Protocol)?.2;
                    let mark = mailbox(&self.account, l);
                    for (k, e) in known.iter() {
                        if e.boxes.contains(&mark)
                            && let Ok(id) = self.native(k)
                            && !set.contains(id)
                            && !found.iter().any(|f| f.id == id)
                        {
                            found.push(Id { id: id.to_owned(), thread_id: String::new() });
                        }
                    }
                }
                (at + 1, None)
            }
        };
        Ok(s::ChangePage {
            changes,
            end: more(Cursor::Relist { generation, base, labels, at: next_at, page: next_page, fetch: found })?,
        })
    }
    /// What a sent copy is looked for by, of a message in Sent: read once. None: it is gone.
    async fn sent_mail(&self, id: &str) -> Result<Option<http::SentMail>> {
        let known = || self.api.sent_mails.lock().unwrap_or_else(|p| p.into_inner());
        let read = known().get(id).cloned();
        if read.is_some() {
            return Ok(read);
        }
        let asked = query(&[("format", "metadata"), ("metadataHeaders", "Date"), ("metadataHeaders", "Subject"), ("metadataHeaders", "To"), ("fields", "id,internalDate,payload/headers")]);
        let v: serde_json::Value = match self.api.get(&format!("messages/{}", valid(id)?), &asked, 20, 64 * 1024).await {
            Err(e) if e.not_found() => return Ok(None),
            v => v?,
        };
        let header = |name: &str| v["payload"]["headers"].as_array().into_iter().flatten().find(|x| x["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))).and_then(|x| x["value"].as_str()).unwrap_or("").replace(['\r', '\n'], " ");
        let parse = |line: String| mail_parser::MessageParser::new().parse_headers(line.as_bytes()).map(|m| (m.date().map(|d| d.to_timestamp()), parts::to_addresses(&m)));
        let mut to = parse(format!("To: {}\r\n\r\n", header("To"))).map(|m| m.1).unwrap_or_default();
        to.sort();
        let mail = http::SentMail {
            date: parse(format!("Date: {}\r\n\r\n", header("Date"))).and_then(|m| m.0),
            at_ms: v["internalDate"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0),
            subject: header("Subject"),
            to,
        };
        let mut known = known();
        if known.len() >= 2_000 {
            known.clear();
        }
        known.insert(id.to_owned(), mail.clone());
        Ok(Some(mail))
    }
    async fn verify_identity(&self) -> Result<()> {
        let mut identity = self.api.identity.lock().await;
        if identity.is_none() {
            *identity = Some(
                Lane::new(Priority::Interactive)
                    .run(self.profile())
                    .await?
                    .email_address,
            );
        }
        if let Some(e) = &self.expected
            && !identity.as_ref().is_some_and(|v| v.eq_ignore_ascii_case(e))
        {
            return Err(Error::Authorization);
        }
        drop(identity);
        Ok(())
    }
    /// `behind`: the account is downloading a backlog (its sync is running). Then only the
    /// newest inbox messages are looked at (history comes oldest first, so new mail would wait
    /// behind the backlog, which the sync reads anyway); the live checkpoint stays.
    pub async fn check_visible(
        &self,
        p: s::Progress,
        lookup: &LiveLookup<'_>,
        behind: bool,
        pass: bool,
    ) -> Result<s::ChangePage> {
        self.verify_identity().await?;
        if behind && (p.checkpoint.is_some() || p.continuation.is_some()) {
            let mut out = s::ChangePage {
                changes: vec![],
                end: match (&p.continuation, &p.checkpoint) {
                    (Some(c), _) => s::PageEnd::More(c.clone()),
                    (None, Some(h)) => s::PageEnd::Complete(h.clone()),
                    (None, None) => return Err(Error::InvalidCheckpoint),
                },
            };
            self.newest_inbox(lookup, &mut out).await?;
            counts::inbox_again(&self.api, &self.account, &mut out.changes).await;
            return Ok(out);
        }
        if p.continuation.is_none() && p.checkpoint.is_none() {
            return Ok(s::ChangePage {
                changes: vec![],
                end: s::PageEnd::Complete(self.profile().await?.history_id),
            });
        }
        let (start, page, after) = if let Some(c) = p.continuation {
            match serde_json::from_str::<Cursor>(&c).map_err(|_| Error::InvalidCheckpoint)? {
                Cursor::History {
                    start, page, after, ..
                } => (start, page, after),
                _ => return Err(Error::InvalidCheckpoint),
            }
        } else {
            (p.checkpoint.ok_or(Error::InvalidCheckpoint)?, None, None)
        };
        let mut out = self
            .history(
                Some(lookup),
                Follow { live: true, pass, mark: None },
                start,
                page,
                after,
                None,
                64,
                &mut *self.known.lock().await,
            )
            .await?;
        if !matches!(out.end, s::PageEnd::Complete(_)) {
            self.newest_inbox(lookup, &mut out).await?;
        }
        Ok(out)
    }
    /// The newest inbox messages (messages.list, 5 units) that aren't here yet, read now (20
    /// each); history finds them known later.
    async fn newest_inbox(&self, lookup: &LiveLookup<'_>, out: &mut s::ChangePage) -> Result<()> {
        {
            let ids: Listing = self
                .api
                .get("messages", &query(&[("labelIds", "INBOX"), ("maxResults", "16"), ("fields", "messages(id,threadId)")]), 5, 256 * 1024)
                .await?;
            for i in &ids.messages {
                valid(&i.id)?;
                valid(&i.thread_id)?;
            }
            let keys: Vec<String> = ids.messages.iter().map(|i| self.mid(&i.id)).collect();
            let loaded = lookup(keys.clone()).await?;
            let mut state = self.known.lock().await;
            if !state.all_loaded {
                state.loaded_keys.extend(keys);
            }
            let known = &mut state.entries;
            for e in loaded {
                known.insert(e.id.clone(), e);
            }
            let seen: std::collections::BTreeSet<String> = out
                .changes
                .iter()
                .filter_map(|c| match c {
                    s::Change::Entry(e) => Some(e.key.clone()),
                    _ => None,
                })
                .collect();
            for i in ids.messages {
                let k = self.mid(&i.id);
                if known.contains_key(&k) || seen.contains(&k) {
                    continue;
                }
                match self.fetch(&i.id, true).await {
                    Ok(m) => self.take(known, m, Seen { newer_than: Some(0), ..Default::default() }, None, &mut out.changes).await?,
                    Err(e) if e.not_found() => {}
                    Err(e) => match s::unreadable(&e) {
                        Some(why) => self.mark(known, &i.id, Some(&i.thread_id), &["INBOX".to_owned()], None, why, &mut out.changes).await,
                        None => return Err(e),
                    },
                }
            }
        }
        Ok(())
    }
    pub async fn materialize(&self, id: &str) -> Result<Vec<s::FetchedPart>> {
        self.materialize_sized(id, "gmail-manifest", 16 * 1024 * 1024, None, true)
            .await
    }
    fn label_id<'a>(&self, key: &'a str) -> Result<&'a str> {
        valid(key.strip_prefix(&format!("{}:g:l:", self.account)).ok_or(Error::Protocol)?)
    }
    /// Every message with a label now (messages.list by label, 500 a page, 5 units a page,
    /// Trash and Spam included): their entry keys.
    pub async fn label_members(&self, label_key: &str) -> Result<BTreeSet<String>> {
        let id = valid(label_key.strip_prefix(&format!("{}:g:l:", self.account)).ok_or(Error::Protocol)?)?.to_owned();
        let mut out = BTreeSet::new();
        let mut page: Option<String> = None;
        loop {
            let mut q = query(&[("labelIds", id.as_str()), ("maxResults", "500"), ("includeSpamTrash", "true"), ("fields", "messages(id,threadId),nextPageToken")]);
            if let Some(p) = &page {
                q.push(("pageToken".into(), p.clone()));
            }
            let l: Listing = self.api.get("messages", &q, 5, 4 * 1024 * 1024).await?;
            for m in l.messages {
                out.insert(self.mid(valid(&m.id)?));
            }
            match l.next_page_token {
                Some(t) if out.len() < 2_000_000 => page = Some(t),
                _ => return Ok(out),
            }
        }
    }
    /// Messages whose labels among `labels` (label keys) changed since a history id, by anyone:
    /// their entry keys. None when the history id is too old to ask about (Gmail keeps about a
    /// week).
    pub async fn label_events_since(&self, start: &str, labels: &[String]) -> Result<Option<BTreeSet<String>>> {
        let ids: BTreeSet<String> = labels.iter().filter_map(|k| k.strip_prefix(&format!("{}:g:l:", self.account)).map(str::to_owned)).collect();
        let mut out = BTreeSet::new();
        let mut page: Option<String> = None;
        for _ in 0..200 {
            let mut q = query(&[("startHistoryId", start), ("historyTypes", "labelAdded"), ("maxResults", "500"), ("fields", "history(labelsAdded,labelsRemoved),historyId,nextPageToken")]);
            q.push(("historyTypes".into(), "labelRemoved".into()));
            if let Some(p) = &page {
                q.push(("pageToken".into(), p.clone()));
            }
            let h: HistoryPage = match self.api.get("history", &q, 2, 4 * 1024 * 1024).await {
                Ok(h) => h,
                Err(Error::InvalidCheckpoint | Error::Gone) => return Ok(None),
                Err(e) if e.not_found() => return Ok(None),
                Err(e) => return Err(e),
            };
            for r in h.history {
                for e in r.labels_added.into_iter().chain(r.labels_removed) {
                    if e.changed.iter().any(|l| ids.contains(l)) {
                        out.insert(self.mid(valid(&e.message.id)?));
                    }
                }
            }
            match h.next_page_token {
                Some(t) => page = Some(t),
                None => return Ok(Some(out)),
            }
        }
        Ok(None)
    }
    /// messages.batchModify (50 units for up to 1,000 messages): the same labels added and taken
    /// off many messages at once. Google answers nothing; a message that is gone is skipped.
    pub async fn batch_modify(&self, keys: &[String], add: &[String], remove: &[String]) -> Result<()> {
        self.verify_identity().await?;
        let label = |k: &String| -> Result<String> { Ok(valid(k.strip_prefix(&format!("{}:g:l:", self.account)).ok_or(Error::Protocol)?)?.to_owned()) };
        let add: Vec<String> = add.iter().map(label).collect::<Result<_>>()?;
        let remove: Vec<String> = remove.iter().map(label).collect::<Result<_>>()?;
        for chunk in keys.chunks(1000) {
            let ids: Vec<String> = chunk.iter().map(|k| self.native(k).map(str::to_owned)).collect::<Result<_>>()?;
            self.api.post_empty("messages/batchModify", serde_json::json!({"ids": ids, "addLabelIds": add, "removeLabelIds": remove}), 50).await?;
        }
        Ok(())
    }
    /// labels.create (5 units): a new label; a "/" in the name nests it under the label before.
    /// Answers its key.
    pub async fn create_label(&self, name: &str) -> Result<String> {
        self.verify_identity().await?;
        let l: Id = self.api.post("labels", serde_json::json!({"name": name, "labelListVisibility": "labelShow", "messageListVisibility": "show"}), 5).await?;
        self.api.forget_catalog();
        Ok(mailbox(&self.account, valid(&l.id)?))
    }
    /// labels.patch (5 units): a new name (or place, by its "/" path).
    pub async fn rename_label(&self, key: &str, name: &str) -> Result<()> {
        self.verify_identity().await?;
        let id = self.label_id(key)?;
        let _: serde_json::Value = self.api.patch(&format!("labels/{id}"), serde_json::json!({"name": name}), 5).await?;
        self.api.forget_catalog();
        Ok(())
    }
    /// labels.delete (5 units): the label goes; its conversations keep everything else.
    pub async fn delete_label(&self, key: &str) -> Result<()> {
        self.verify_identity().await?;
        let id = self.label_id(key)?;
        self.api.delete(&format!("labels/{id}"), 5).await?;
        self.api.forget_catalog();
        Ok(())
    }
    /// Message keys Gmail's own search finds (messages.list q=, 500 a page, 5 units a page),
    /// spam and trash included.
    pub async fn search_keys(&self, q: &str, page: Option<String>) -> Result<(Vec<String>, Option<String>)> {
        self.search_key_page(q, page, 500, true, None).await
    }

    async fn search_key_page(&self, q: &str, page: Option<String>, limit: usize, everywhere: bool, collection: Option<&str>) -> Result<(Vec<String>, Option<String>)> {
        self.verify_identity().await?;
        let mut qq = query(&[("q", q), ("maxResults", &limit.clamp(1,500).to_string()), ("includeSpamTrash", if everywhere { "true" } else { "false" }), ("fields", "messages(id,threadId),nextPageToken")]);
        if let Some(key) = collection {
            qq.push(("labelIds".into(), self.label_id(key)?.to_owned()));
        }
        if let Some(p) = page {
            qq.push(("pageToken".into(), p));
        }
        let ids: Listing = self.api.get("messages", &qq, 5, 2 * 1024 * 1024).await?;
        let mut out = Vec::with_capacity(ids.messages.len());
        for i in ids.messages {
            valid(&i.id)?;
            out.push(self.mid(&i.id));
        }
        Ok((out, ids.next_page_token))
    }
    pub async fn submit_mime(&self, raw: &[u8], thread: Option<&str>) -> Result<(String, String)> {
        self.submit_mime_with(raw, thread, &|_, _| {}, &std::sync::atomic::AtomicBool::new(false)).await
    }
    /// submit_mime, with progress (bytes Google has, of the whole) and a cancel flag; a message
    /// over SIMPLE_SEND goes by resumable upload.
    pub async fn submit_mime_with(
        &self,
        raw: &[u8],
        thread: Option<&str>,
        progress: &(dyn Fn(u64, u64) + Send + Sync),
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<(String, String)> {
        // Round 11: a thread Google refuses (400 "Invalid thread_id": nothing was sent) is
        // dropped and the message goes as its own conversation.
        match self.submit_mime_once(raw, thread, progress, cancel).await {
            Err(Error::SendRejected(s::SendFailure::ServerSaidNo { code: Some(400), text })) if thread.is_some() && text.to_ascii_lowercase().contains("thread") => self.submit_mime_once(raw, None, progress, cancel).await,
            r => r,
        }
    }
    async fn submit_mime_once(
        &self,
        raw: &[u8],
        thread: Option<&str>,
        progress: &(dyn Fn(u64, u64) + Send + Sync),
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<(String, String)> {
        use base64::Engine as _;
        self.verify_identity().await?;
        let mut meta = serde_json::json!({});
        if let Some(t) = thread {
            meta["threadId"] = valid(
                t.strip_prefix(&format!("{}:g:t:", self.account))
                    .ok_or(Error::Protocol)?,
            )?
            .into();
        }
        let id: Id = if raw.len() > http::SIMPLE_SEND {
            self.api.upload_send(raw, meta, progress, cancel).await?
        } else {
            let mut obj = meta;
            obj["raw"] = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw).into();
            self.api.submit_mime(obj).await?
        };
        // Round 12: an answer without the thread: the one it was sent in, else its own.
        let thread = if !id.thread_id.is_empty() {
            format!("{}:g:t:{}", self.account, valid(&id.thread_id)?)
        } else {
            thread.map_or_else(|| format!("{}:g:t:{}", self.account, id.id), str::to_owned)
        };
        Ok((self.mid(valid(&id.id)?), thread))
    }
    pub async fn materialize_limited(
        &self,
        id: &str,
        hint: &str,
        cap: usize,
    ) -> Result<Vec<s::FetchedPart>> {
        self.materialize_sized(id, hint, cap, None, false).await
    }
    /// A conversation's message bodies in one threads.get, format=full (round 9): 120 units for
    /// the whole conversation where each messages.get is 60, so a reader asking for many of its
    /// earlier messages waits one call, not one call each at Google's per-user pace. Each
    /// message as materialize_sized makes it; a message that can't be made this way (its own
    /// error) is the caller's to read alone. Over 24 MB: Limit (read them one by one).
    /// A message's DKIM-Signature headers, and what Google found of them (round 10: RFC 8058's
    /// check before a one-click unsubscribe). One metadata get.
    pub async fn one_click_evidence(&self, entry: &str) -> Result<(Vec<String>, Vec<String>)> {
        self.verify_identity().await?;
        let id = valid(self.native(entry)?)?;
        let mut q = query(&[("format", "metadata"), ("metadataHeaders", "DKIM-Signature"), ("metadataHeaders", "Delivered-To"), ("fields", "payload/headers")]);
        q.extend(CONFIRMS.iter().map(|n| ("metadataHeaders".into(), n.to_string())));
        let v: serde_json::Value = crate::http::demand_read(true, self.api.get(&format!("messages/{id}"), &q, 5, 256 * 1024)).await?;
        let fields: Vec<(String, String)> = v["payload"]["headers"].as_array().into_iter().flatten().filter_map(|h| Some((h["name"].as_str()?.to_owned(), h["value"].as_str()?.to_owned()))).collect();
        let results = s::domain::google_results(&fields).map(str::to_owned).into_iter().collect();
        let sigs = fields.into_iter().filter(|(n, _)| n.eq_ignore_ascii_case("DKIM-Signature")).map(|(_, v)| v).collect();
        Ok((sigs, results))
    }
    /// Round 12 (delivery and identities checks): these messages, and every message carrying
    /// this Message-ID (Trash and Spam too), as Gmail has them now: their labels and thread,
    /// read by ID instead of waiting for a sync (a first pass can take hours). Each one found
    /// replaces what the store had (RemoveEntry, then the message); one gone is removed.
    /// Round 12: the messages with these IDs (what messages.send answered: the sender's copy,
    /// whatever Message-ID Gmail gave it) and those found by the Message-ID (mail that arrived),
    /// each read on its own. With IDs given, a search that fails doesn't stop the read-back; a
    /// message that can't be read is the error (with its call and field path).
    pub async fn look_up(&self, mid: Option<&str>, entries: &[String]) -> Result<Vec<s::Change>> {
        self.verify_identity().await?;
        let mut ids: BTreeSet<String> = entries.iter().filter_map(|e| self.native(e).ok()).filter(|i| valid(i).is_ok()).map(str::to_owned).collect();
        let by_id = !ids.is_empty();
        let mut failed = None;
        if let Some(m) = mid.and_then(inbox_mail::bare_id) {
            match self.api.get::<Listing>("messages", &query(&[("q", &format!("rfc822msgid:{m}")), ("includeSpamTrash", "true"), ("maxResults", "20"), ("fields", "messages(id,threadId)")]), 5, 64 * 1024).await {
                Ok(l) => ids.extend(l.messages.into_iter().map(|i| i.id)),
                Err(e) if by_id && !matches!(e, Error::Authorization | Error::Offline) => failed = Some(e),
                Err(e) => return Err(e),
            }
        }
        let mut c = vec![];
        for id in ids {
            match self.fetch(&id, true).await {
                Ok(m) => {
                    c.push(s::Change::RemoveEntry(self.mid(&id)));
                    self.take(&mut BTreeMap::new(), m, Seen::default(), None, &mut c).await?;
                }
                Err(e) if e.not_found() => c.push(s::Change::RemoveEntry(self.mid(&id))),
                Err(e) => return Err(e),
            }
        }
        if let Some(e) = failed {
            // The IDs were read: the search's failure is said, not fatal.
            if std::env::var_os("INBOX_LOG").is_some() {
                eprintln!("source-gmail: the Message-ID search failed; read back by ID: {e:?}");
            }
        }
        Ok(c)
    }
    pub async fn materialize_thread(&self, thread: &str, cap: usize) -> Result<Vec<(String, Result<Vec<s::FetchedPart>>)>> {
        #[derive(Deserialize)]
        struct Full {
            #[serde(default, deserialize_with = "lenient")]
            messages: Vec<Message>,
        }
        let _permit = self.api.bodies.acquire().await.map_err(|_| Error::Offline)?;
        self.verify_identity().await?;
        let tid = valid(thread.strip_prefix(&format!("{}:g:t:", self.account)).ok_or(Error::Protocol)?)?;
        let q = query(&[("format", "full"), ("fields", "messages(id,threadId,payload)")]);
        let t: Full = crate::http::demand_read(true, self.api.get(&format!("threads/{tid}"), &q, 120, 24 * 1024 * 1024)).await?;
        let mut out = vec![];
        for m in t.messages {
            let entry = self.mid(&m.id);
            let r = match m.payload {
                Some(p) => crate::http::demand_read(true, parts::materialize(&self.api, &m.id, "gmail-complex", cap, true, true, Some(p))).await,
                None => Err(Error::Protocol),
            };
            out.push((entry, r));
        }
        Ok(out)
    }
    pub async fn materialize_sized(
        &self,
        id: &str,
        hint: &str,
        cap: usize,
        mut estimate: Option<u32>,
        demand: bool,
    ) -> Result<Vec<s::FetchedPart>> {
        let _permit = self
            .api
            .bodies
            .acquire()
            .await
            .map_err(|_| Error::Offline)?;
        self.verify_identity().await?;
        let id = self.native(id)?;
        let hint = if !demand && hint == "gmail-manifest" && estimate.is_none() {
            let m = self.fetch(id, true).await?;
            estimate = m.size_estimate;
            m.payload
                .as_ref()
                .and_then(parts::root_hint)
                .unwrap_or("gmail-complex")
        } else {
            hint
        };
        let combined = demand && estimate.is_none_or(|s| s <= 256 * 1024);
        if self.api.diagnostics && demand {
            eprintln!(
                "reader_plan={} size_estimate={}",
                if combined { "bounded-full" } else { "targeted" },
                estimate.map_or_else(|| "unknown".into(), |n| n.to_string())
            );
        }
        crate::http::demand_read(
            demand,
            parts::materialize(&self.api, id, hint, cap, combined, demand, None),
        )
        .await
    }
}
fn invalid_argument(e: &Error) -> bool {
    matches!(e, Error::Provider(p) if p.status == Some(400) && p.reason == "invalidArgument")
}
impl Gmail {
    async fn save_draft_once(&self, raw: &[u8], thread: Option<&str>, previous: Option<&s::DraftCopy>) -> Result<s::DraftCopy> {
        {
            use base64::Engine as _;
            self.verify_identity().await?;
            // Larger than a simple send: Google's resumable upload (drafts.create / drafts.update
            // take it as they do messages.send; 35 MB at most, as a message).
            if raw.len() > http::SIMPLE_SEND {
                if raw.len() > 35 * 1024 * 1024 {
                    return Err(Error::Limit);
                }
                let mut message = serde_json::json!({});
                if let Some(t) = thread {
                    message["threadId"] = valid(t.strip_prefix(&format!("{}:g:t:", self.account)).ok_or(Error::Protocol)?)?.into();
                }
                let meta = serde_json::json!({ "message": message });
                let never = std::sync::atomic::AtomicBool::new(false);
                let d: D = match previous {
                    None => self.api.upload("drafts", false, 10, raw, meta, &|_, _| {}, &never).await?,
                    Some(p) => self.api.upload(&format!("drafts/{}", valid(&p.server)?), true, 15, raw, meta, &|_, _| {}, &never).await?,
                };
                return Ok(s::DraftCopy { server: valid(&d.id)?.to_owned(), entry: self.mid(valid(&d.message.id)?) });
            }
            let mut message = serde_json::json!({ "raw": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw) });
            if let Some(t) = thread {
                message["threadId"] = valid(t.strip_prefix(&format!("{}:g:t:", self.account)).ok_or(Error::Protocol)?)?.into();
            }
            let body = serde_json::json!({ "message": message });
            // drafts.create 10 units, drafts.update 15 (the same draft: one copy ever).
            let d: D = match previous {
                None => self.api.post("drafts", body, 10).await?,
                Some(p) => self.api.put(&format!("drafts/{}", valid(&p.server)?), body, 15).await?,
            };
            Ok(s::DraftCopy { server: valid(&d.id)?.to_owned(), entry: self.mid(valid(&d.message.id)?) })
        }
    }
}
impl s::Source for Gmail {
    fn send_as(&self) -> s::Call<'_, Vec<s::SendAs>> {
        Box::pin(async {
            self.verify_identity().await?;
            let authenticated = self
                .api
                .identity
                .lock()
                .await
                .clone()
                .ok_or(Error::Authorization)?;
            let list: List = self
                .api
                .get(
                    "settings/sendAs",
                    &query(&[(
                        "fields",
                        "sendAs(sendAsEmail,displayName,isDefault,isPrimary,verificationStatus,signature)",
                    )]),
                    20,
                    256 * 1024,
                )
                .await?;
            if list.send_as.len() > 256 {
                return Err(Error::Limit);
            }
            let mut seen = BTreeSet::new();
            let mut out = Vec::new();
            for i in list.send_as {
                if !seen.insert(i.send_as_email.to_ascii_lowercase())
                    || i.send_as_email.len() > 254
                    || i.display_name.len() > 512
                    || i.display_name.chars().any(char::is_control)
                    || inbox_mail::actor(&i.send_as_email).is_none_or(|(_, a)| a != i.send_as_email)
                {
                    return Err(Error::Protocol);
                }
                let primary = i.is_primary && authenticated.eq_ignore_ascii_case(&i.send_as_email);
                out.push(s::SendAs {
                    address: i.send_as_email,
                    name: i.display_name,
                    default: i.is_default,
                    verified: i
                        .verification_status
                        .as_deref()
                        .map_or(primary, |v| v == "accepted"),
                    // Gmail keeps at most 10,000 characters; anything larger is not a signature.
                    signature_html: if i.signature.len() <= 64 * 1024 { i.signature } else { String::new() },
                    signature: String::new(),
                });
            }
            Ok(out)
        })
    }
    fn place_counts<'a>(&'a self, collections: &'a [String]) -> s::Call<'a, Vec<(String, u64, u64, bool)>> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Counts {
                #[serde(default)]
                threads_total: u64,
                #[serde(default)]
                threads_unread: u64,
            }
            self.verify_identity().await?;
            let mut out = vec![];
            for c in collections.iter().take(64) {
                let id = self.label_id(c)?;
                let n: Counts = self.api.get(&format!("labels/{id}"), &query(&[("fields", "threadsTotal,threadsUnread")]), 1, 4096).await?;
                out.push((c.clone(), n.threads_total, n.threads_unread, true));
            }
            Ok(out)
        })
    }
    fn stored_mid<'a>(&'a self, entry: &'a str) -> s::Call<'a, Option<String>> {
        Box::pin(async move {
            self.verify_identity().await?;
            let id = self.native(entry)?;
            match self.fetch(id, true).await {
                Ok(m) => Ok(m.payload.as_ref().and_then(|n| n.header("Message-ID")).and_then(inbox_mail::bare_id).map(str::to_owned)),
                Err(e) if e.not_found() => Ok(None),
                Err(e) => Err(e),
            }
        })
    }
    fn search(&self, q: s::RemoteQuery) -> s::Call<'_, s::HitPage> {
        Box::pin(async move {
            let (entries, continuation) = self.search_key_page(&q.query,q.continuation,q.limit,q.include_spam_trash,q.collection.as_deref()).await?;
            Ok(s::HitPage { entries,complete:continuation.is_none(),continuation })
        })
    }
    fn find_mail<'a>(
        &'a self,
        mid: &'a str,
        collection: &'a str,
    ) -> s::Call<'a, Option<s::FoundMail>> {
        Box::pin(async move {
            self.verify_identity().await?;
            let mid = inbox_mail::bare_id(mid).ok_or(Error::Protocol)?;
            let label = valid(
                collection
                    .strip_prefix(&format!("{}:g:l:", self.account))
                    .ok_or(Error::Protocol)?,
            )?;
            let list: Listing = self
                .api
                .get(
                    "messages",
                    &query(&[
                        ("q", &format!("rfc822msgid:{mid}")),
                        ("labelIds", label),
                        ("maxResults", "2"),
                        ("fields", "messages(id,threadId),nextPageToken"),
                    ]),
                    5,
                    65536,
                )
                .await?;
            if list.messages.is_empty() {
                return Ok(None);
            }
            let [hit] = list.messages.as_slice() else {
                return Err(Error::Uncertain);
            };
            if list.next_page_token.is_some() {
                return Err(Error::Uncertain);
            }
            let m = self.fetch(&hit.id, true).await?;
            if !m.label_ids.iter().any(|v| v == label)
                || m.payload
                    .as_ref()
                    .and_then(|n| n.header("Message-ID"))
                    .and_then(inbox_mail::bare_id)
                    != Some(mid)
            {
                return Err(Error::Uncertain);
            }
            let entry = self.mid(&m.id);
            let thread = format!("{}:g:t:{}", self.account, valid(&m.thread_id)?);
            let mut changes = vec![];
            self.observe(&mut BTreeMap::new(), m, Seen::default(), None, &mut changes)
                .await?;
            // Round 12: a message already stored takes its labels as found now (an entry alone
            // doesn't change a stored one's: the send check to oneself found INBOX only on a
            // later look, and never saw it stored).
            let placed = changes.iter().find_map(|c| match c {
                s::Change::Entry(e) => Some(s::Change::Placements { entry: e.key.clone(), collections: e.collections.clone(), unread: e.unread, starred: e.starred }),
                _ => None,
            });
            changes.extend(placed);
            Ok(Some(s::FoundMail {
                entry,
                thread,
                changes,
            }))
        })
    }
    fn save_draft<'a>(&'a self, raw: &'a [u8], thread: Option<&'a str>, previous: Option<&'a s::DraftCopy>) -> s::Call<'a, s::DraftCopy> {
        Box::pin(async move {
            // Round 11: a thread Google refuses ("Invalid thread_id", 400 invalidArgument: a
            // draft's own thread once that draft is replaced or gone) is dropped and the save goes
            // again; a draft that went with the refused update is made anew. The draft is then
            // its own message, never lost.
            let saved = match self.save_draft_once(raw, thread, previous).await {
                Err(e) if thread.is_some() && invalid_argument(&e) => self.save_draft_once(raw, None, previous).await,
                r => r,
            };
            // A previous copy that is gone was sent or deleted elsewhere: the caller finds out which.
            saved.map_err(|e| if previous.is_some() && e.not_found() { Error::Gone } else { e })
        })
    }
    fn check_draft<'a>(&'a self, copy: &'a s::DraftCopy, mid: &'a str, marker: Option<&'a str>) -> s::Call<'a, s::DraftCheck> {
        Box::pin(async move {
            self.verify_identity().await?;
            let mut q = query(&[("format", "metadata"), ("metadataHeaders", "Message-ID"), ("fields", "id,message(id,internalDate,payload/headers)")]);
            q.push(("metadataHeaders".into(), inbox_mail::DRAFT_REVISION.into()));
            match self.api.get::<serde_json::Value>(&format!("drafts/{}", valid(&copy.server)?), &q, 5, 256 * 1024).await {
                Ok(v) => {
                    let entry = self.mid(valid(v["message"]["id"].as_str().ok_or(Error::Protocol)?)?);
                    if entry == copy.entry {
                        return Ok(s::DraftCheck::Same { entry });
                    }
                    // Another message in the draft: ours when it carries the revision marker we
                    // last wrote (round 13; an older build's write: its Message-ID), an update
                    // whose answer was lost; else edited elsewhere (the Message-ID is the draft's
                    // for its life, so it can't tell).
                    let header = |name: &str| v["message"]["payload"]["headers"].as_array().into_iter().flatten().find(|h| h["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))).and_then(|h| h["value"].as_str()).map(|v| v.trim().trim_matches(['<', '>']).to_owned());
                    let ours = match marker {
                        Some(m) => header(inbox_mail::DRAFT_REVISION).as_deref() == Some(m),
                        None => header("Message-ID").as_deref() == Some(mid.trim_matches(['<', '>'])),
                    };
                    if ours {
                        return Ok(s::DraftCheck::Same { entry });
                    }
                    let at_ms = v["message"]["internalDate"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0);
                    Ok(s::DraftCheck::Changed { at_ms, entry: Some(entry) })
                }
                Err(e) if e.not_found() => {
                    let m = self.api.get::<serde_json::Value>(&format!("messages/{}", self.native(&copy.entry)?), &query(&[("format", "minimal"), ("fields", "labelIds")]), 5, 64 * 1024).await;
                    if let Ok(v) = &m
                        && v["labelIds"].as_array().into_iter().flatten().any(|l| l.as_str() == Some("SENT"))
                    {
                        return Ok(s::DraftCheck::Sent);
                    }
                    // Sent from the phone or the web as a message of its own: the same
                    // Message-ID in Sent.
                    let id = mid.trim_matches(['<', '>']);
                    if !id.is_empty() && !id.contains(char::is_whitespace) {
                        let search = format!("rfc822msgid:{id} in:sent");
                        let l: serde_json::Value = self.api.get("messages", &query(&[("q", search.as_str()), ("maxResults", "1"), ("fields", "messages(id)")]), 5, 64 * 1024).await?;
                        if l["messages"].as_array().is_some_and(|a| !a.is_empty()) {
                            return Ok(s::DraftCheck::Sent);
                        }
                    }
                    Ok(s::DraftCheck::Gone)
                }
                Err(e) => Err(e),
            }
        })
    }
    fn reread<'a>(&'a self, entry: &'a str) -> s::Call<'a, Vec<s::Change>> {
        Box::pin(async move {
            self.verify_identity().await?;
            let id = self.native(entry)?.to_owned();
            let m = self.fetch(&id, true).await?;
            let mut c = vec![s::Change::RemoveEntry(entry.to_owned())];
            self.observe(&mut BTreeMap::new(), m, Seen::default(), None, &mut c).await?;
            Ok(c)
        })
    }
    fn one_click_check<'a>(&'a self, entry: &'a str) -> s::Call<'a, Option<String>> {
        Box::pin(async move {
            let (sigs, results) = self.one_click_evidence(entry).await?;
            let sigs: Vec<&str> = sigs.iter().map(String::as_str).collect();
            let results: Vec<&str> = results.iter().map(String::as_str).collect();
            Ok(s::domain::one_click_signed(&sigs, &results, |id| id == s::domain::GOOGLE))
        })
    }
    fn sent_at<'a>(&'a self, date: i64, _sent: &'a str, near: bool) -> s::Call<'a, Vec<String>> {
        Box::pin(async move {
            self.verify_identity().await?;
            // About when it was sent, so that an old one isn't lost behind all that was sent since; and the
            // newest, for one filed later.
            let near_it = format!("after:{} before:{}", date - 300, date + 300);
            let then = format!("after:{} before:{}", date - 86_400, date + 2 * 86_400);
            let since = format!("after:{}", date + 2 * 86_400);
            let mut ids: Vec<String> = vec![];
            for (q, most) in if near { vec![(&near_it, "100")] } else { vec![(&then, "100"), (&since, "25")] } {
                let l: serde_json::Value = self.api.get("messages", &query(&[("labelIds", "SENT"), ("q", q.as_str()), ("maxResults", most), ("fields", "messages(id)")]), 5, 64 * 1024).await?;
                ids.extend(l["messages"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str()).map(str::to_owned));
            }
            let mut out = vec![];
            for m in ids.iter().map(String::as_str) {
                if self.sent_mail(m).await?.is_some_and(|mail| mail.date == Some(date)) {
                    out.push(self.mid(valid(m)?));
                }
            }
            Ok(out)
        })
    }
    fn sent_elsewhere<'a>(&'a self, entries: &'a [String], mids: &'a [String], looks: &'a [s::SentLook], _sent: &'a str) -> s::Call<'a, Option<(String, bool)>> {
        Box::pin(async move {
            self.verify_identity().await?;
            for e in entries {
                let Ok(id) = self.native(e) else { continue };
                match self.api.get::<serde_json::Value>(&format!("messages/{}", valid(id)?), &query(&[("format", "minimal"), ("fields", "id,labelIds")]), 5, 64 * 1024).await {
                    Ok(v) => {
                        let labels: Vec<&str> = v["labelIds"].as_array().into_iter().flatten().filter_map(|l| l.as_str()).collect();
                        // Still a draft: nothing was sent from anywhere.
                        if labels.contains(&"DRAFT") {
                            return Ok(None);
                        }
                        // The draft itself, sent (drafts.send keeps its message).
                        if labels.contains(&"SENT") {
                            return Ok(Some((e.clone(), false)));
                        }
                    }
                    Err(err) if err.not_found() => {}
                    Err(err) => return Err(err),
                }
            }
            for m in mids {
                let id = m.trim().trim_matches(['<', '>']);
                if id.is_empty() || id.contains(char::is_whitespace) {
                    continue;
                }
                let search = format!("rfc822msgid:{id} in:sent");
                let l: serde_json::Value = self.api.get("messages", &query(&[("q", search.as_str()), ("maxResults", "1"), ("fields", "messages(id)")]), 5, 64 * 1024).await?;
                if let Some(found) = l["messages"].as_array().and_then(|a| a.first()).and_then(|m| m["id"].as_str()) {
                    return Ok(Some((self.mid(valid(found)?), false)));
                }
            }
            // No Message-ID to go by: the newest of Sent after the copy's date, the same subject
            // and recipients exactly.
            if looks.is_empty() {
                return Ok(None);
            }
            let after = looks.iter().map(|l| l.after_ms).min().unwrap_or(0);
            let l: serde_json::Value = self.api.get("messages", &query(&[("labelIds", "SENT"), ("maxResults", "25"), ("fields", "messages(id)")]), 5, 64 * 1024).await?;
            for m in l["messages"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str()) {
                let Some(http::SentMail { at_ms: at, subject, to, .. }) = self.sent_mail(m).await? else { continue };
                if at + 60_000 < after {
                    continue;
                }
                if looks.iter().any(|l| l.subject.trim() == subject.trim() && { let mut w = l.to.clone(); w.sort(); w == to } && at + 60_000 >= l.after_ms) {
                    return Ok(Some((self.mid(valid(m)?), true)));
                }
            }
            Ok(None)
        })
    }
    fn find_draft<'a>(&'a self, mid: &'a str, marker: Option<&'a str>) -> s::Call<'a, Option<s::DraftCopy>> {
        Box::pin(async move {
            self.verify_identity().await?;
            let search = format!("rfc822msgid:{}", mid.trim_matches(['<', '>']));
            let q = query(&[("q", search.as_str()), ("fields", "drafts(id,message/id)")]);
            let v: serde_json::Value = self.api.get("drafts", &q, 5, 256 * 1024).await?;
            // Round 13: every save of a draft has its Message-ID; the copy is the one whose
            // revision marker is the write's (Gmail's search can't ask for that header).
            for d in v["drafts"].as_array().into_iter().flatten().take(16) {
                let copy = s::DraftCopy { server: valid(d["id"].as_str().ok_or(Error::Protocol)?)?.to_owned(), entry: self.mid(valid(d["message"]["id"].as_str().ok_or(Error::Protocol)?)?) };
                let Some(m) = marker else { return Ok(Some(copy)) };
                let mut q = query(&[("format", "metadata"), ("fields", "message(payload/headers)")]);
                q.push(("metadataHeaders".into(), inbox_mail::DRAFT_REVISION.into()));
                let h: serde_json::Value = self.api.get(&format!("drafts/{}", copy.server), &q, 5, 64 * 1024).await?;
                if h["message"]["payload"]["headers"].as_array().into_iter().flatten().any(|x| x["value"].as_str().map(str::trim) == Some(m)) {
                    return Ok(Some(copy));
                }
            }
            Ok(None)
        })
    }
    fn draft_of<'a>(&'a self, entry: &'a str) -> s::Call<'a, Option<s::DraftCopy>> {
        Box::pin(async move {
            self.verify_identity().await?;
            let message = self.native(entry)?;
            let mut page: Option<String> = None;
            loop {
                let mut q = vec![("maxResults".to_string(), "500".to_string()), ("fields".to_string(), "drafts(id,message/id),nextPageToken".to_string())];
                if let Some(t) = &page {
                    q.push(("pageToken".into(), t.clone()));
                }
                let v: serde_json::Value = self.api.get("drafts", &q, 5, 4 * 1024 * 1024).await?;
                if let Some(id) = v["drafts"].as_array().into_iter().flatten().find(|d| d["message"]["id"].as_str() == Some(message)).and_then(|d| d["id"].as_str()) {
                    return Ok(Some(s::DraftCopy { server: valid(id)?.to_owned(), entry: entry.to_owned() }));
                }
                match v["nextPageToken"].as_str() {
                    Some(t) if page.as_deref() != Some(t) => page = Some(t.to_string()),
                    _ => return Ok(None),
                }
            }
        })
    }
    fn delete_draft<'a>(&'a self, entry: &'a str) -> s::Call<'a, ()> {
        Box::pin(async move {
            self.verify_identity().await?;
            let message = self.native(entry)?;
            // drafts.delete takes the draft's own ID: find it by its message (5 units a page).
            let mut page: Option<String> = None;
            loop {
                let mut q = vec![
                    ("maxResults".to_string(), "500".to_string()),
                    ("fields".to_string(), "drafts(id,message/id),nextPageToken".to_string()),
                ];
                if let Some(t) = &page {
                    q.push(("pageToken".into(), t.clone()));
                }
                let v: serde_json::Value = self.api.get("drafts", &q, 5, 4 * 1024 * 1024).await?;
                let hit = v["drafts"].as_array().into_iter().flatten().find(|d| d["message"]["id"].as_str() == Some(message));
                if let Some(id) = hit.and_then(|d| d["id"].as_str()) {
                    let id = valid(id)?;
                    return match self.api.delete(&format!("drafts/{id}"), 10).await {
                        Err(e) if e.not_found() => Ok(()),
                        r => r,
                    };
                }
                match v["nextPageToken"].as_str() {
                    Some(t) if page.as_deref() != Some(t) => page = Some(t.to_string()),
                    // Not a draft any more (sent or deleted elsewhere).
                    _ => return Ok(()),
                }
            }
        })
    }
    fn raw_message<'a>(&'a self, entry: &'a str, cap: usize) -> s::Call<'a, Vec<u8>> {
        Box::pin(async move {
            use base64::Engine as _;
            self.verify_identity().await?;
            let id = self.native(entry)?;
            // format=raw: 60 units; a get never marks the message read.
            let r: Raw = self
                .api
                .get(&format!("messages/{id}"), &query(&[("format", "raw"), ("fields", "raw")]), 60, cap / 3 * 4 + 64 * 1024)
                .await?;
            let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(r.raw.trim_end_matches('='))
                .map_err(|_| Error::Protocol)?;
            if bytes.len() > cap {
                return Err(Error::Limit);
            }
            Ok(bytes)
        })
    }
    fn fetch_part<'a>(&'a self, r: s::PartRequest, sink: &'a mut dyn s::PartSink) -> s::Call<'a, s::PartReceipt> {
        Box::pin(async move {
            self.verify_identity().await?;
            let bytes = parts::part_bytes(&self.api, self.native(&r.entry)?, &r.part, r.max_bytes).await?;
            sink.write(&bytes).await?;
            Ok(s::PartReceipt { bytes: bytes.len(), readable_text: None, truncated: false })
        })
    }
    fn compose_headers<'a>(&'a self, key: &'a str) -> s::Call<'a, s::MailHeaders> {
        Box::pin(async move {
            self.verify_identity().await?;
            let m = self.fetch(self.native(key)?, true).await?;
            Ok(parts::compose_headers(
                m.payload.as_ref().ok_or(Error::Protocol)?,
            ))
        })
    }
    fn discover(&self) -> s::Call<'_, s::Discovery> {
        Box::pin(async {
            // The profile (1 unit) and labels (1 unit) as read in the last 10 minutes, unless a
            // label changed meanwhile: a quiet round is then one history.list (2 units).
            let cached = self.api.catalog.lock().unwrap_or_else(|p| p.into_inner()).as_ref().filter(|(t, _, _)| t.elapsed() < std::time::Duration::from_secs(600)).map(|(_, p, l)| (p.clone(), l.clone()));
            let (profile, labels): (Profile, Labels) = match cached {
                Some((p, l)) => (http::decode_value("getProfile", p)?, http::decode_value("labels.list", l)?),
                None => {
                    let q = query(&[("fields", "labels(id,name,type,color)")]);
                    let pq = query(&[("fields", "emailAddress,historyId,messagesTotal")]);
                    let (p, l) = tokio::try_join!(
                        self.api.get::<serde_json::Value>("profile", &pq, 1, 65536),
                        self.api.get::<serde_json::Value>("labels", &q, 1, 1024 * 1024)
                    )?;
                    *self.api.catalog.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), p.clone(), l.clone()));
                    (http::decode_value("getProfile", p)?, http::decode_value("labels.list", l)?)
                }
            };
            if profile.email_address.is_empty() || self.expected.as_ref().is_some_and(|v| !v.eq_ignore_ascii_case(&profile.email_address)) {
                self.api.forget_catalog();
                return Err(Error::Authorization);
            }
            *self.baseline.lock().await = Some(profile.history_id.clone());
            *self.estimate.lock().await = profile.messages_total;
            *self.api.identity.lock().await = Some(profile.email_address.clone());
            let mut coll = vec![];
            let mut colors = vec![];
            let mut seen = self.labels.lock().await;
            let hex = |v: &str| v.len() == 7 && v.starts_with('#') && v[1..].bytes().all(|b| b.is_ascii_hexdigit());
            for l in labels.labels {
                valid(&l.id)?;
                seen.insert(l.id.clone());
                if let Some(c) = l.color.as_ref().filter(|c| hex(&c.background_color) && hex(&c.text_color)) {
                    colors.push((mailbox(&self.account, &l.id), c.background_color.to_ascii_lowercase(), c.text_color.to_ascii_lowercase()));
                }
                let name = if l.name.is_empty() { l.id.clone() } else { l.name };
                coll.push(collection(&self.account, &l.id, name, l.kind == "system"));
            }
            coll.push(s::Collection {
                key: format!("{}:g:all", self.account),
                name: "All mail".into(),
                role: s::Role::All,
            });
            Ok(s::Discovery {
                account: self.account.clone(),
                name: self.account.clone(),
                source_kind: "google".into(),
                identity: s::Actor {
                    name: self.account.clone(),
                    endpoint: Some(profile.email_address),
                },
                mark_hue: 220.,
                filing: s::Filing::Labels,
                collections: coll,
                capabilities: vec![
                    (s::Feature::Threads, s::Support::Native),
                    (s::Feature::Parts, s::Support::Native),
                ],
                stream: STREAM.into(),
                label_colors: colors,
            })
        })
    }
    fn pull(&self, r: s::PullRequest) -> s::Call<'_, s::ChangePage> {
        Box::pin(async move {
            if r.page_size == 0 {
                return Err(Error::InvalidCheckpoint);
            }
            if r.stream == FRONT_STREAM {
                let f: Front = r.progress.continuation.as_deref().and_then(|c| serde_json::from_str(c).ok()).ok_or(Error::InvalidCheckpoint)?;
                *self.pass.lock().await = Some(f.generation.clone());
                // The walk reads the mailbox's size itself; the one read for the labels may be ten
                // minutes old.
                self.estimate.lock().await.take();
                let mut state = self.known.lock().await;
                self.ensure_all_known(&mut state).await?;
                let mut page = self.front(f, &mut state.entries).await?;
                counts::inbox_again(&self.api, &self.account, &mut page.changes).await;
                return Ok(page);
            }
            if r.stream == LIVE_STREAM {
                let has_continuation = r.progress.continuation.is_some();
                let (start, page, after) = match r.progress.continuation.as_deref().map(serde_json::from_str::<Cursor>) {
                    Some(Ok(Cursor::History { start, page, after, .. })) => (start, page, after),
                    Some(_) => return Err(Error::InvalidCheckpoint),
                    None => (r.progress.checkpoint.ok_or(Error::InvalidCheckpoint)?, None, None),
                };
                let follow = Follow { live: true, pass: true, mark: self.pass.lock().await.clone() };
                let mut state = self.known.lock().await;
                if has_continuation {
                    self.ensure_all_known(&mut state).await?;
                }
                return self.history(None, follow, start, page, after, None, 64, &mut state).await;
            }
            if r.stream != STREAM {
                return Err(Error::InvalidCheckpoint);
            }
            let size = r.page_size.min(256);
            let from_finished_checkpoint =
                r.progress.continuation.is_none() && r.progress.checkpoint.is_some();
            let cursor = if let Some(token) = r.progress.continuation {
                serde_json::from_str(&token).map_err(|_| Error::InvalidCheckpoint)?
            } else if let Some(start) = r.progress.checkpoint {
                Cursor::History {
                    start,
                    page: None,
                    skip: 0,
                    after: None,
                    generation: None,
                }
            } else {
                Cursor::Scan {
                    pass: Pass::Inbox,
                    generation: uuid::Uuid::new_v4().to_string(),
                    base: match self.baseline.lock().await.take() {
                        Some(h) => h,
                        None => self.profile().await?.history_id,
                    },
                    page: None,
                }
            };
            // Round 12: Gmail's own counts while a first pass runs (every label once, beside the
            // pages from the first one on: count_labels; then the Inbox at most once a minute; the
            // new-mail look reads it too).
            let mut counts = vec![];
            if matches!(cursor, Cursor::Scan { .. } | Cursor::Chunk { .. }) {
                counts::inbox_again(&self.api, &self.account, &mut counts).await;
            }
            let mut state = self.known.lock().await;
            if !from_finished_checkpoint {
                self.ensure_all_known(&mut state).await?;
            }
            let estimate = self.estimate.lock().await.take();
            let mut page = match cursor {
                Cursor::Scan {
                    pass,
                    generation,
                    base,
                    page,
                } => {
                    self.scan(pass, generation, base, page, size, &mut state.entries)
                        .await
                }
                Cursor::Chunk {
                    pass,
                    generation,
                    base,
                    page,
                    ids,
                } => {
                    self.chunk(pass, generation, base, page, ids, false, &mut state.entries)
                        .await
                }
                Cursor::History {
                    start,
                    page,
                    after,
                    generation,
                    ..
                } => {
                    self.history(None, Follow::default(), start, page, after, generation, size, &mut state)
                        .await
                }
                Cursor::Relist { generation, base, labels, at, page, fetch } => {
                    self.relist(generation, base, labels, at, page, fetch, size, &mut state.entries).await
                }
                Cursor::Sweep { generation, head } => {
                    let known = &mut state.entries;
                    let missing: Vec<_> = known
                        .iter()
                        .filter(|(_, e)| e.generation.as_deref() != Some(&generation))
                        .take(size + 1)
                        .map(|(k, _)| k.clone())
                        .collect();
                    let mut changes = vec![];
                    let has_more = missing.len() > size;
                    let mut reads = stream::iter(missing.into_iter().take(size))
                        .map(|k| async move {
                            let id = self.native(&k)?.to_owned();
                            let m = match self.fetch(&id, false).await {
                                Ok(m) => Got::Message(Box::new(m)),
                                Err(e) if e.not_found() => Got::Gone,
                                Err(e) => match s::unreadable(&e) {
                                    Some(why) => Got::Unreadable(why),
                                    None => return Err(e),
                                },
                            };
                            Ok((id, m))
                        })
                        .buffered(6);
                    while let Some((id, m)) = reads.try_next().await? {
                        if let Got::Unreadable(why) = m {
                            self.mark(known, &id, None, &[], Some(&generation), why, &mut changes).await;
                        } else if let Got::Message(m) = m {
                            self.take(known, *m, Seen { newer_than: head.parse().ok(), ..Default::default() }, Some(&generation), &mut changes)
                                .await?;
                        } else {
                            self.erased(known, &id, &mut changes);
                        }
                    }
                    let end = if has_more {
                        more(Cursor::Sweep { generation, head })?
                    } else {
                        s::PageEnd::Complete(head)
                    };
                    Ok(s::ChangePage { changes, end })
                }
            }?;
            if let Some(messages) = estimate {
                page.changes.push(s::Change::Estimate { messages });
            }
            page.changes.extend(counts);
            Ok(page)
        })
    }
    fn hydrate<'a>(
        &'a self,
        r: s::PartRequest,
        sink: &'a mut dyn s::PartSink,
    ) -> s::Call<'a, s::PartReceipt> {
        Box::pin(async move {
            for p in self.materialize(&r.entry).await? {
                if p.part.key == r.part
                    && let Some((bytes, text)) = p.text
                {
                    if bytes.len() > r.max_bytes {
                        return Err(Error::Limit);
                    }
                    sink.write(&bytes).await?;
                    return Ok(s::PartReceipt {
                        bytes: bytes.len(),
                        readable_text: Some(text),
                        truncated: false,
                    });
                }
            }
            Err(Error::Unsupported)
        })
    }
    fn probe(&self, r: s::ProbeRequest) -> s::Call<'_, s::Evidence> {
        Box::pin(async move {
            self.verify_identity().await?;
            let mut c = vec![];
            for t in r.targets {
                let m = match self.fetch(self.native(&t.key)?, false).await {
                    Ok(m) => m,
                    Err(e) if e.not_found() => return Ok(s::Evidence::Absent),
                    Err(e) => return Err(e),
                };
                c.push(s::Change::Placements {
                    collections: m
                        .label_ids
                        .iter()
                        .map(|l| mailbox(&self.account, l))
                        .collect(),
                    entry: t.key,
                    unread: m.label_ids.iter().any(|l| l == "UNREAD"),
                    starred: m.label_ids.iter().any(|l| l == "STARRED"),
                });
            }
            Ok(s::Evidence::Present(c))
        })
    }
    fn apply(&self, op: s::BoundOperation) -> s::Call<'_, s::ApplyReport> {
        Box::pin(async move {
            let [t] = op.targets.as_slice() else {
                return Err(Error::Unsupported);
            };
            self.verify_identity().await?;
            let id = self.native(&t.key)?;
            let (method, body) = match op.action {
                s::Action::Trash => ("trash", serde_json::json!({})),
                s::Action::Restore => ("untrash", serde_json::json!({})),
                s::Action::SetRead(_)
                | s::Action::SetStar(_)
                | s::Action::AddMembership(_)
                | s::Action::RemoveMembership(_) => {
                    let mut add = vec![];
                    let mut remove = vec![];
                    for p in &op.memberships {
                        if p.entry != t.key {
                            return Err(Error::Protocol);
                        }
                        let l = valid(
                            p.collection
                                .strip_prefix(&format!("{}:g:l:", self.account))
                                .ok_or(Error::Protocol)?,
                        )?;
                        if p.desired {
                            add.push(l)
                        } else {
                            remove.push(l)
                        }
                    }
                    (
                        "modify",
                        serde_json::json!({"addLabelIds":add,"removeLabelIds":remove}),
                    )
                }
                _ => return Err(Error::Unsupported),
            };
            let m: Message = self
                .api
                .mutate(&format!("messages/{id}/{method}"), body)
                .await?;
            if m.id != id {
                return Err(Error::Protocol);
            }
            Ok(s::ApplyReport {
                targets: vec![s::TargetResult {
                    key: t.key.clone(),
                    outcome: s::Outcome::Changed,
                    replacement: None,
                }],
            })
        })
    }
}

#[cfg(test)]
mod lazy_known_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    type Handler =
        Arc<dyn Fn(&str, &str) -> (u16, String, String) + Send + Sync>;

    struct MockGoogle {
        base: String,
        requests: Arc<StdMutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl MockGoogle {
        async fn start(handler: Handler) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let base = format!("http://127.0.0.1:{}", listener.local_addr().expect("addr").port());
            let requests = Arc::new(StdMutex::new(Vec::new()));
            let log = requests.clone();
            let task = tokio::spawn(async move {
                while let Ok((mut c, _)) = listener.accept().await {
                    let log = log.clone();
                    let handler = handler.clone();
                    tokio::spawn(async move {
                        let mut seen = Vec::new();
                        let mut buf = [0u8; 4096];
                        loop {
                            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                                match c.read(&mut buf).await {
                                    Ok(n) if n > 0 => seen.extend_from_slice(&buf[..n]),
                                    _ => return,
                                }
                            }
                            let head = String::from_utf8_lossy(&seen).into_owned();
                            seen.clear();
                            let target = head.split(' ').nth(1).unwrap_or("");
                            let (raw_path, qs) = target.split_once('?').unwrap_or((target, ""));
                            let path = raw_path
                                .trim_start_matches("/gmail/v1/users/me/")
                                .to_owned();
                            log.lock().unwrap().push(format!("{path}?{qs}"));
                            let (status, extra_headers, body) = handler(&path, qs);
                            let resp = format!(
                                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}\r\n{body}",
                                body.len()
                            );
                            if c.write_all(resp.as_bytes()).await.is_err() {
                                return;
                            }
                        }
                    });
                }
            });
            Self { base, requests, task }
        }

        fn api(&self) -> Arc<Api> {
            let access = oauth::Access {
                token: zeroize::Zeroizing::new("test-token".into()),
                expires: Instant::now() + Duration::from_secs(3600),
            };
            Arc::new(
                Api::new(
                    Some(&self.base),
                    &oauth::ClientConfig::BuiltIn,
                    Some(access),
                    None,
                )
                .expect("api"),
            )
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }

        fn sorted_requests(&self) -> Vec<String> {
            let mut v = self.requests();
            v.sort();
            v
        }

        fn clear_requests(&self) {
            self.requests.lock().unwrap().clear();
        }
    }

    impl Drop for MockGoogle {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn replica_entry(acct: &str, id: &str, labels: &[&str], at: u64, row: i64) -> s::ReplicaEntry {
        let mut boxes: Vec<String> = labels.iter().map(|l| mailbox(acct, l)).collect();
        boxes.sort();
        boxes.dedup();
        s::ReplicaEntry {
            id: format!("{acct}:g:m:{id}"),
            boxes,
            unread: labels.contains(&"UNREAD"),
            starred: labels.contains(&"STARRED"),
            generation: Some("gen0".into()),
            size_estimate: Some(512),
            date_ms: 1_700_000_000_000 + row * 1000,
            at,
            row,
        }
    }

    fn msg_json(id: &str, thr: &str, history_id: u64, labels: &[&str], date_ms: i64) -> String {
        let lbls: Vec<String> = labels.iter().map(|l| format!("\"{l}\"")).collect();
        format!(
            r#"{{"id":"{id}","threadId":"{thr}","historyId":"{history_id}","labelIds":[{}],"snippet":"Hello {id}","internalDate":"{date_ms}","sizeEstimate":512,"payload":{{"mimeType":"text/plain","headers":[{{"name":"From","value":"Alice <a@example.test>"}},{{"name":"To","value":"Me <me@example.test>"}},{{"name":"Subject","value":"Subj {id}"}},{{"name":"Message-ID","value":"<{id}@example.test>"}}]}}}}"#,
            lbls.join(",")
        )
    }

    fn clone_entry(e: &s::ReplicaEntry) -> s::ReplicaEntry {
        s::ReplicaEntry {
            id: e.id.clone(),
            boxes: e.boxes.clone(),
            unread: e.unread,
            starred: e.starred,
            generation: e.generation.clone(),
            size_estimate: e.size_estimate,
            date_ms: e.date_ms,
            at: e.at,
            row: e.row,
        }
    }

    fn clone_map(m: &BTreeMap<String, s::ReplicaEntry>) -> BTreeMap<String, s::ReplicaEntry> {
        m.iter().map(|(k, v)| (k.clone(), clone_entry(v))).collect()
    }

    fn make_loaders(
        db: Arc<StdMutex<BTreeMap<String, s::ReplicaEntry>>>,
    ) -> (
        SubsetLoader,
        FullLoader,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
        Arc<StdMutex<Vec<Vec<String>>>>,
    ) {
        let subset_calls = Arc::new(AtomicUsize::new(0));
        let all_calls = Arc::new(AtomicUsize::new(0));
        let subset_args = Arc::new(StdMutex::new(Vec::<Vec<String>>::new()));

        let db_s = db.clone();
        let sc = subset_calls.clone();
        let sa = subset_args.clone();
        let subset: SubsetLoader = Arc::new(move |ids: Vec<String>| {
            sc.fetch_add(1, Ordering::SeqCst);
            sa.lock().unwrap().push(ids.clone());
            let rows: Vec<s::ReplicaEntry> = {
                let g = db_s.lock().unwrap();
                ids.iter().filter_map(|k| g.get(k).map(clone_entry)).collect()
            };
            Box::pin(async move { Ok(rows) })
        });

        let db_a = db;
        let ac = all_calls.clone();
        let all: FullLoader = Arc::new(move || {
            ac.fetch_add(1, Ordering::SeqCst);
            let rows: Vec<s::ReplicaEntry> =
                db_a.lock().unwrap().values().map(clone_entry).collect();
            Box::pin(async move { Ok(rows) })
        });

        (subset, all, subset_calls, all_calls, subset_args)
    }

    #[test]
    fn lazy_known_paths_zero_change_subset_multipage_empty_vs_unloaded_and_fallbacks() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let acct = "g1";
            let db_map: BTreeMap<String, s::ReplicaEntry> = (1..=10)
                .map(|i| {
                    let e = replica_entry(acct, &format!("m{i}"), &["INBOX", "UNREAD"], 100, i);
                    (e.id.clone(), e)
                })
                .collect();

            // (a) 0-change caught-up history poll: 0 subset loads, 0 full loads.
            {
                let mock = MockGoogle::start(Arc::new(|path, _| match path {
                    "profile" => (
                        200,
                        String::new(),
                        r#"{"emailAddress":"me@example.test","historyId":"100","messagesTotal":10}"#.into(),
                    ),
                    "labels" => (
                        200,
                        String::new(),
                        r#"{"labels":[{"id":"INBOX","name":"INBOX","type":"system"},{"id":"UNREAD","name":"UNREAD","type":"system"},{"id":"STARRED","name":"STARRED","type":"system"}]}"#.into(),
                    ),
                    "history" => (200, String::new(), r#"{"historyId":"100"}"#.into()),
                    other => panic!("unexpected path {other}"),
                }))
                .await;
                let db = Arc::new(StdMutex::new(clone_map(&db_map)));
                let (subset, all, sc, ac, _) = make_loaders(db);
                let g = Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset, all);
                let _ = s::Source::discover(&g).await.expect("discover");
                assert_eq!(sc.load(Ordering::SeqCst), 0);
                assert_eq!(ac.load(Ordering::SeqCst), 0);

                let page = s::Source::pull(
                    &g,
                    s::PullRequest {
                        stream: STREAM.into(),
                        progress: s::Progress { checkpoint: Some("100".into()), continuation: None },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await
                .expect("pull 0-change");
                assert!(matches!(page.end, s::PageEnd::Complete(ref h) if h == "100"));
                assert_eq!(sc.load(Ordering::SeqCst), 0, "0-change poll must not call google_subset");
                assert_eq!(ac.load(Ordering::SeqCst), 0, "0-change poll must not call google_known");
            }

            // (b) Small-change caught-up history poll (m1 starred, m2 deleted): 1 subset load of ONLY [m1, m2], 0 full loads.
            {
                let mock = MockGoogle::start(Arc::new(|path, _| match path {
                    "history" => (
                        200,
                        String::new(),
                        r#"{"historyId":"102","history":[{"id":"101","labelsAdded":[{"message":{"id":"m1","threadId":"t1","labelIds":["INBOX","UNREAD","STARRED"]},"labelIds":["STARRED"]}]},{"id":"102","messagesDeleted":[{"message":{"id":"m2","threadId":"t2"}}]}]}"#.into(),
                    ),
                    other => panic!("unexpected path {other}"),
                }))
                .await;
                let db = Arc::new(StdMutex::new(clone_map(&db_map)));
                let (subset, all, sc, ac, sa) = make_loaders(db);
                let g = Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset, all);
                let page = s::Source::pull(
                    &g,
                    s::PullRequest {
                        stream: STREAM.into(),
                        progress: s::Progress { checkpoint: Some("100".into()), continuation: None },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await
                .expect("pull 2-change");
                assert!(matches!(page.end, s::PageEnd::Complete(ref h) if h == "102"));
                assert_eq!(ac.load(Ordering::SeqCst), 0);
                assert_eq!(sc.load(Ordering::SeqCst), 1);
                let asked = sa.lock().unwrap()[0].clone();
                assert_eq!(asked, vec!["g1:g:m:m1".to_owned(), "g1:g:m:m2".to_owned()]);
                assert!(page.changes.iter().any(|c| matches!(c, s::Change::Labels { entry, starred: true, .. } if entry == "g1:g:m:m1")));
                assert!(page.changes.iter().any(|c| matches!(c, s::Change::RemoveEntry(k) if k == "g1:g:m:m2")));
            }

            // (c1) Watch-point #1: Multi-page history (nextPageToken present on page 1, deleting m1 on page 1).
            //      Must load full replica ONCE upfront before touching page 1; page 2 does not reload; m1 stays erased.
            {
                let mock = MockGoogle::start(Arc::new(|path, qs| match path {
                    "history" if !qs.contains("pageToken=p2") => (
                        200,
                        String::new(),
                        r#"{"historyId":"105","nextPageToken":"p2","history":[{"id":"101","messagesDeleted":[{"message":{"id":"m1","threadId":"t1"}}]}]}"#.into(),
                    ),
                    "history" => (
                        200,
                        String::new(),
                        r#"{"historyId":"105","history":[{"id":"104","messagesDeleted":[{"message":{"id":"m1","threadId":"t1"}}]}]}"#.into(),
                    ),
                    other => panic!("unexpected path {other}"),
                }))
                .await;
                let db = Arc::new(StdMutex::new(clone_map(&db_map)));
                let (subset, all, sc, ac, _) = make_loaders(db);
                let g = Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset, all);
                let p1 = s::Source::pull(
                    &g,
                    s::PullRequest {
                        stream: STREAM.into(),
                        progress: s::Progress { checkpoint: Some("100".into()), continuation: None },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await
                .expect("multipage p1");
                let s::PageEnd::More(tok) = p1.end else { panic!("expected More") };
                assert_eq!(ac.load(Ordering::SeqCst), 1, "multi-page history loads full replica upfront");
                assert_eq!(sc.load(Ordering::SeqCst), 0);
                assert!(p1.changes.iter().any(|c| matches!(c, s::Change::RemoveEntry(k) if k == "g1:g:m:m1")));

                // Page 2 sees m1 already erased in memory (no duplicate RemoveEntry, no second full load).
                let p2 = s::Source::pull(
                    &g,
                    s::PullRequest {
                        stream: STREAM.into(),
                        progress: s::Progress { checkpoint: Some("100".into()), continuation: Some(tok) },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await
                .expect("multipage p2");
                assert!(matches!(p2.end, s::PageEnd::Complete(ref h) if h == "105"));
                assert_eq!(ac.load(Ordering::SeqCst), 1, "full replica loaded at most once");
                assert!(!p2.changes.iter().any(|c| matches!(c, s::Change::RemoveEntry(k) if k == "g1:g:m:m1")));
            }

            // (c2) Watch-point #1 belt-and-suspenders: single-page subset load erases m1 and stars m2,
            //      then a later call on the same Gmail triggers ensure_all_known against a DB snapshot
            //      that still has m1 and unstarred m2 -> m1 must NOT come back and m2 must stay starred.
            {
                let step = Arc::new(AtomicUsize::new(0));
                let step_h = step.clone();
                let mock = MockGoogle::start(Arc::new(move |path, _| match path {
                    "history" => {
                        if step_h.fetch_add(1, Ordering::SeqCst) == 0 {
                            (
                                200,
                                String::new(),
                                r#"{"historyId":"102","history":[{"id":"101","messagesDeleted":[{"message":{"id":"m1","threadId":"t1"}}]},{"id":"102","labelsAdded":[{"message":{"id":"m2","threadId":"t2","labelIds":["INBOX","UNREAD","STARRED"]},"labelIds":["STARRED"]}]}]}"#.into(),
                            )
                        } else {
                            (404, String::new(), r#"{"error":{"code":404,"message":"notFound"}}"#.into())
                        }
                    }
                    "profile" => (200, String::new(), r#"{"emailAddress":"me@example.test","historyId":"200","messagesTotal":9}"#.into()),
                    other => panic!("unexpected path {other}"),
                }))
                .await;
                let db = Arc::new(StdMutex::new(clone_map(&db_map)));
                let (subset, all, sc, ac, _) = make_loaders(db);
                let g = Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset, all);

                let p1 = s::Source::pull(
                    &g,
                    s::PullRequest {
                        stream: STREAM.into(),
                        progress: s::Progress { checkpoint: Some("100".into()), continuation: None },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await
                .expect("subset pull");
                assert!(matches!(p1.end, s::PageEnd::Complete(_)));
                assert_eq!(sc.load(Ordering::SeqCst), 1);
                assert_eq!(ac.load(Ordering::SeqCst), 0);

                // Second pull hits 404 -> calls ensure_all_known against stale DB snapshot still holding m1 & unstarred m2.
                let p2 = s::Source::pull(
                    &g,
                    s::PullRequest {
                        stream: STREAM.into(),
                        progress: s::Progress { checkpoint: Some("102".into()), continuation: None },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await
                .expect("expired after subset");
                assert!(matches!(p2.end, s::PageEnd::More(ref tok) if tok.contains("Relist")));
                assert_eq!(ac.load(Ordering::SeqCst), 1);
                let ks = g.known.lock().await;
                assert!(!ks.entries.contains_key("g1:g:m:m1"), "erased m1 must never be resurrected by full load");
                assert!(ks.entries["g1:g:m:m2"].starred, "edited m2 must keep in-memory state over stale DB");
                assert_eq!(ks.entries.len(), 9, "remaining 8 unloaded entries loaded cleanly");
            }

            // (d) Watch-point #3 ("Empty isn't unknown"):
            //     1. Non-empty DB + expired history (404) on fresh lazy Gmail -> Relist (NOT Scan!).
            //     2. Truly empty DB + expired history (404) on fresh lazy Gmail -> Scan!
            //     3. Non-empty DB + unreadable history (corrupt JSON) -> Relist!
            {
                let mock = MockGoogle::start(Arc::new(|path, _| match path {
                    "history" => (404, String::new(), r#"{"error":{"code":404,"message":"notFound"}}"#.into()),
                    "profile" => (200, String::new(), r#"{"emailAddress":"me@example.test","historyId":"200","messagesTotal":10}"#.into()),
                    "messages" => (200, String::new(), r#"{"messages":[]}"#.into()),
                    other => panic!("unexpected path {other}"),
                }))
                .await;
                // Non-empty DB -> Relist
                let (subset, all, _, ac, _) = make_loaders(Arc::new(StdMutex::new(clone_map(&db_map))));
                let g = Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset, all);
                let p = s::Source::pull(
                    &g,
                    s::PullRequest {
                        stream: STREAM.into(),
                        progress: s::Progress { checkpoint: Some("100".into()), continuation: None },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await
                .expect("expired non-empty");
                assert_eq!(ac.load(Ordering::SeqCst), 1);
                assert!(
                    matches!(p.end, s::PageEnd::More(ref tok) if tok.contains("Relist")),
                    "unloaded non-empty DB must Relist on 404"
                );

                // Truly empty DB -> Scan (finishes Inbox/Starred/All scan, not Relist)
                let (subset2, all2, _, ac2, _) = make_loaders(Arc::new(StdMutex::new(BTreeMap::new())));
                let g2 = Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset2, all2);
                let p2 = s::Source::pull(
                    &g2,
                    s::PullRequest {
                        stream: STREAM.into(),
                        progress: s::Progress { checkpoint: Some("100".into()), continuation: None },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await
                .expect("expired truly empty");
                assert_eq!(ac2.load(Ordering::SeqCst), 1);
                assert!(
                    !matches!(p2.end, s::PageEnd::More(ref tok) if tok.contains("Relist")),
                    "truly empty DB must Scan, not Relist"
                );
            }

            // Unreadable history JSON on non-empty DB -> loads full replica and returns Relist.
            {
                let mock = MockGoogle::start(Arc::new(|path, _| match path {
                    "history" => (200, String::new(), "not-json{".into()),
                    "profile" => (200, String::new(), r#"{"emailAddress":"me@example.test","historyId":"200","messagesTotal":10}"#.into()),
                    other => panic!("unexpected path {other}"),
                }))
                .await;
                let (subset, all, _, ac, _) = make_loaders(Arc::new(StdMutex::new(clone_map(&db_map))));
                let g = Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset, all);
                let p = s::Source::pull(
                    &g,
                    s::PullRequest {
                        stream: STREAM.into(),
                        progress: s::Progress { checkpoint: Some("100".into()), continuation: None },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await
                .expect("unreadable non-empty");
                assert_eq!(ac.load(Ordering::SeqCst), 1);
                assert!(matches!(p.end, s::PageEnd::More(ref tok) if tok.contains("Relist")));
            }

            // (e) Initial Scan (no checkpoint) and Sweep continuation load full replica once.
            {
                let mock = MockGoogle::start(Arc::new(|path, _| match path {
                    "profile" => (200, String::new(), r#"{"emailAddress":"me@example.test","historyId":"200","messagesTotal":0}"#.into()),
                    "messages" => (200, String::new(), r#"{"messages":[]}"#.into()),
                    "labels/INBOX" => (200, String::new(), r#"{"id":"INBOX","messagesTotal":0,"messagesUnread":0}"#.into()),
                    other => panic!("unexpected path {other}"),
                }))
                .await;
                let (subset, all, sc, ac, _) = make_loaders(Arc::new(StdMutex::new(BTreeMap::new())));
                let g = Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset, all);
                let _ = s::Source::pull(
                    &g,
                    s::PullRequest {
                        stream: STREAM.into(),
                        progress: s::Progress { checkpoint: None, continuation: None },
                        page_size: 64,
                        new_only: false,
                    },
                )
                .await
                .expect("scan");
                assert_eq!(ac.load(Ordering::SeqCst), 1);
                assert_eq!(sc.load(Ordering::SeqCst), 0);
            }
        });
    }

    #[test]
    fn randomized_history_parity_lazy_vs_eager() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let acct = "g1";
            let mut seed: u64 = 0x2026_1225_9988_7766;
            let mut next_u64 = || -> u64 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };

            let all_labels = ["INBOX", "UNREAD", "STARRED", "IMPORTANT", "Label_1"];

            for trial in 0..40usize {
                let init_n = (next_u64() % 18) as usize;
                let mut db_entries = Vec::new();
                let mut server_msgs: BTreeMap<String, (String, u64, Vec<&'static str>, i64)> = BTreeMap::new();
                for i in 1..=init_n {
                    let id = format!("m{i}");
                    let thr = format!("t{i}");
                    let mut lbls = Vec::new();
                    for &l in &all_labels {
                        if next_u64() % 2 == 0 {
                            lbls.push(l);
                        }
                    }
                    let at = if next_u64() % 3 == 0 { 100 } else { 0 };
                    let mut e = replica_entry(acct, &id, &lbls, at, i as i64);
                    if next_u64() % 5 == 0 {
                        e.size_estimate = None; // forces meta fetch path too
                    }
                    db_entries.push(e);
                    server_msgs.insert(id, (thr, 100, lbls, 1_700_000_000_000 + (i as i64) * 1000));
                }

                // Decide scenario: 0 = empty history, 1..6 = single-page events, 7 = multi-page, 8 = expired 404.
                let kind = next_u64() % 9;
                let mut page1_recs = Vec::new();
                let mut page2_recs = Vec::new();
                let mut h_id = 100u64;

                let mut push_random_event = |recs: &mut Vec<String>, h_id: &mut u64, next_u64: &mut dyn FnMut() -> u64| {
                    *h_id += 1;
                    let ev_kind = next_u64() % 4;
                    if ev_kind == 0 || server_msgs.is_empty() {
                        // Message added
                        let new_i = server_msgs.len() + 100 + (*h_id as usize);
                        let id = format!("m{new_i}");
                        let thr = format!("t{new_i}");
                        let lbls = vec!["INBOX", "UNREAD"];
                        server_msgs.insert(id.clone(), (thr.clone(), *h_id, lbls, 1_700_001_000_000 + (*h_id as i64) * 1000));
                        recs.push(format!(
                            r#"{{"id":"{}","messagesAdded":[{{"message":{{"id":"{id}","threadId":"{thr}"}}}}]}}"#,
                            *h_id
                        ));
                    } else {
                        let keys: Vec<String> = server_msgs.keys().cloned().collect();
                        let id = keys[(next_u64() as usize) % keys.len()].clone();
                        let (thr, _, lbls, _) = server_msgs.get_mut(&id).unwrap();
                        let thr = thr.clone();
                        if ev_kind == 1 {
                            // Label added or removed (with full labelIds or bare archived)
                            let target = all_labels[(next_u64() as usize) % all_labels.len()];
                            if lbls.contains(&target) {
                                lbls.retain(|l| *l != target);
                                if lbls.is_empty() {
                                    // Bare label removal leaving no labels (archived read message)
                                    recs.push(format!(
                                        r#"{{"id":"{}","labelsRemoved":[{{"message":{{"id":"{id}","threadId":"{thr}"}},"labelIds":["{target}"]}}]}}"#,
                                        *h_id
                                    ));
                                } else {
                                    let cur: Vec<String> = lbls.iter().map(|l| format!("\"{l}\"")).collect();
                                    recs.push(format!(
                                        r#"{{"id":"{}","labelsRemoved":[{{"message":{{"id":"{id}","threadId":"{thr}","labelIds":[{}]}},"labelIds":["{target}"]}}]}}"#,
                                        *h_id,
                                        cur.join(",")
                                    ));
                                }
                            } else {
                                lbls.push(target);
                                let cur: Vec<String> = lbls.iter().map(|l| format!("\"{l}\"")).collect();
                                recs.push(format!(
                                    r#"{{"id":"{}","labelsAdded":[{{"message":{{"id":"{id}","threadId":"{thr}","labelIds":[{}]}},"labelIds":["{target}"]}}]}}"#,
                                    *h_id,
                                    cur.join(",")
                                ));
                            }
                        } else if ev_kind == 2 {
                            // Message deleted (including occasionally an already-absent ID)
                            server_msgs.remove(&id);
                            recs.push(format!(
                                r#"{{"id":"{}","messagesDeleted":[{{"message":{{"id":"{id}","threadId":"{thr}"}}}}]}}"#,
                                *h_id
                            ));
                        } else {
                            // Unknown/already-deleted ID
                            recs.push(format!(
                                r#"{{"id":"{}","messagesDeleted":[{{"message":{{"id":"ghost{trial}","threadId":"tghost"}}}}]}}"#,
                                *h_id
                            ));
                        }
                    }
                };

                if (1..=6).contains(&kind) {
                    let count = (next_u64() % 6 + 1) as usize;
                    for _ in 0..count {
                        push_random_event(&mut page1_recs, &mut h_id, &mut next_u64);
                    }
                } else if kind == 7 {
                    for _ in 0..3 {
                        push_random_event(&mut page1_recs, &mut h_id, &mut next_u64);
                    }
                    for _ in 0..3 {
                        push_random_event(&mut page2_recs, &mut h_id, &mut next_u64);
                    }
                }

                let expired = kind == 8;
                let final_hid = h_id.max(100);
                let msgs_snap = Arc::new(server_msgs);
                let p1_body = if page2_recs.is_empty() {
                    format!(r#"{{"historyId":"{final_hid}","history":[{}]}}"#, page1_recs.join(","))
                } else {
                    format!(
                        r#"{{"historyId":"{final_hid}","nextPageToken":"p2","history":[{}]}}"#,
                        page1_recs.join(",")
                    )
                };
                let p2_body = format!(
                    r#"{{"historyId":"{final_hid}","history":[{}]}}"#,
                    page2_recs.join(",")
                );
                let total_msgs = msgs_snap.len();

                let make_mock = || {
                    let msgs_snap = msgs_snap.clone();
                    let p1_body = p1_body.clone();
                    let p2_body = p2_body.clone();
                    MockGoogle::start(Arc::new(move |path, qs| match path {
                        "profile" => (
                            200,
                            String::new(),
                            format!(
                                r#"{{"emailAddress":"me@example.test","historyId":"{final_hid}","messagesTotal":{total_msgs}}}"#
                            ),
                        ),
                        "labels" => (
                            200,
                            String::new(),
                            r#"{"labels":[{"id":"INBOX","name":"INBOX","type":"system"},{"id":"UNREAD","name":"UNREAD","type":"system"},{"id":"STARRED","name":"STARRED","type":"system"},{"id":"IMPORTANT","name":"IMPORTANT","type":"system"},{"id":"Label_1","name":"Work","type":"user"}]}"#.into(),
                        ),
                        "history" if expired => (
                            404,
                            String::new(),
                            r#"{"error":{"code":404,"message":"notFound"}}"#.into(),
                        ),
                        "history" if qs.contains("pageToken=p2") => (200, String::new(), p2_body.clone()),
                        "history" => (200, String::new(), p1_body.clone()),
                        "messages" => (200, String::new(), r#"{"messages":[]}"#.into()),
                        p if p.starts_with("messages/") => {
                            let id = &p[9..];
                            if let Some((thr, mh, lbls, dt)) = msgs_snap.get(id) {
                                (200, String::new(), msg_json(id, thr, *mh, lbls, *dt))
                            } else {
                                (404, String::new(), r#"{"error":{"code":404,"message":"notFound"}}"#.into())
                            }
                        }
                        other => panic!("unexpected path {other}"),
                    }))
                };

                // Run EAGER (old way)
                let mock_old = make_mock().await;
                let g_old = Gmail::new(
                    mock_old.api(),
                    acct.into(),
                    Some("me@example.test".into()),
                    db_entries.iter().map(clone_entry).collect(),
                );
                let _ = s::Source::discover(&g_old).await.expect("old discover");
                let mut old_changes = Vec::new();
                let mut old_ends = Vec::new();
                let mut prog = s::Progress { checkpoint: Some("100".into()), continuation: None };
                for _ in 0..4 {
                    let page = s::Source::pull(
                        &g_old,
                        s::PullRequest { stream: STREAM.into(), progress: prog.clone(), page_size: 64, new_only: false },
                    )
                    .await
                    .expect("old pull");
                    old_changes.extend(page.changes);
                    match &page.end {
                        s::PageEnd::Complete(h) => {
                            old_ends.push(format!("Complete:{h}"));
                            break;
                        }
                        s::PageEnd::More(tok) if tok.contains("Relist") || tok.contains("Scan") => {
                            old_ends.push(if tok.contains("Relist") { "Relist".into() } else { "Scan".into() });
                            break;
                        }
                        s::PageEnd::More(tok) => {
                            old_ends.push("More:History".into());
                            prog.continuation = Some(tok.clone());
                        }
                        _ => panic!("unexpected PageEnd"),
                    }
                }

                // Run LAZY (new way)
                let mock_new = make_mock().await;
                let db_map: BTreeMap<String, s::ReplicaEntry> =
                    db_entries.into_iter().map(|e| (e.id.clone(), e)).collect();
                let (subset, all, sc, ac, _) = make_loaders(Arc::new(StdMutex::new(db_map)));
                let g_new = Gmail::new_lazy(
                    mock_new.api(),
                    acct.into(),
                    Some("me@example.test".into()),
                    subset,
                    all,
                );
                let _ = s::Source::discover(&g_new).await.expect("new discover");
                let mut new_changes = Vec::new();
                let mut new_ends = Vec::new();
                let mut prog = s::Progress { checkpoint: Some("100".into()), continuation: None };
                for _ in 0..4 {
                    let page = s::Source::pull(
                        &g_new,
                        s::PullRequest { stream: STREAM.into(), progress: prog.clone(), page_size: 64, new_only: false },
                    )
                    .await
                    .expect("new pull");
                    new_changes.extend(page.changes);
                    match &page.end {
                        s::PageEnd::Complete(h) => {
                            new_ends.push(format!("Complete:{h}"));
                            break;
                        }
                        s::PageEnd::More(tok) if tok.contains("Relist") || tok.contains("Scan") => {
                            new_ends.push(if tok.contains("Relist") { "Relist".into() } else { "Scan".into() });
                            break;
                        }
                        s::PageEnd::More(tok) => {
                            new_ends.push("More:History".into());
                            prog.continuation = Some(tok.clone());
                        }
                        _ => panic!("unexpected PageEnd"),
                    }
                }

                assert_eq!(new_ends, old_ends, "trial {trial} (kind={kind}) PageEnd mismatch");
                assert_eq!(
                    format!("{new_changes:?}"),
                    format!("{old_changes:?}"),
                    "trial {trial} (kind={kind}) changes/order mismatch"
                );
                assert_eq!(
                    mock_new.sorted_requests(),
                    mock_old.sorted_requests(),
                    "trial {trial} (kind={kind}) Google HTTP requests mismatch"
                );
                if kind == 0 {
                    assert_eq!(ac.load(Ordering::SeqCst), 0);
                    assert_eq!(sc.load(Ordering::SeqCst), 0);
                } else if (1..=6).contains(&kind) {
                    assert_eq!(ac.load(Ordering::SeqCst), 0);
                } else {
                    assert_eq!(ac.load(Ordering::SeqCst), 1);
                }
            }
        });
    }

    #[test]
    fn request_counts_match_eager_when_idle_active_and_rate_limited() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let acct = "g1";
            let db_entries: Vec<s::ReplicaEntry> = (1..=10)
                .map(|i| replica_entry(acct, &format!("m{i}"), &["INBOX", "UNREAD"], 100, i))
                .collect();
            let db_map: BTreeMap<String, s::ReplicaEntry> =
                db_entries.iter().map(|e| (e.id.clone(), clone_entry(e))).collect();

            // Helper: simulate N caught-up rounds sharing one Api (catalog cached 10 min, just like Worker).
            let run_rounds = |lazy: bool, rounds: usize, mock: &MockGoogle| {
                let db_entries: Vec<s::ReplicaEntry> = db_entries.iter().map(clone_entry).collect();
                let db_map = clone_map(&db_map);
                let api = mock.api();
                async move {
                    let mut all_loads = 0usize;
                    let mut subset_loads = 0usize;
                    let mut results = Vec::new();
                    let mut ck = "100".to_owned();
                    for _ in 0..rounds {
                        let (g, sc, ac) = if lazy {
                            let (subset, all, sc, ac, _) =
                                make_loaders(Arc::new(StdMutex::new(clone_map(&db_map))));
                            (
                                Gmail::new_lazy(api.clone(), acct.into(), Some("me@example.test".into()), subset, all),
                                Some(sc),
                                Some(ac),
                            )
                        } else {
                            all_loads += 1; // eager Remote::open_source always calls google_known
                            (
                                Gmail::new(
                                    api.clone(),
                                    acct.into(),
                                    Some("me@example.test".into()),
                                    db_entries.iter().map(clone_entry).collect(),
                                ),
                                None,
                                None,
                            )
                        };
                        let res = async {
                            let _ = s::Source::discover(&g).await?;
                            s::Source::pull(
                                &g,
                                s::PullRequest {
                                    stream: STREAM.into(),
                                    progress: s::Progress { checkpoint: Some(ck.clone()), continuation: None },
                                    page_size: 64,
                                    new_only: false,
                                },
                            )
                            .await
                        }
                        .await;
                        if let Some(sc) = sc {
                            subset_loads += sc.load(Ordering::SeqCst);
                        }
                        if let Some(ac) = ac {
                            all_loads += ac.load(Ordering::SeqCst);
                        }
                        match res {
                            Ok(page) => {
                                if let s::PageEnd::Complete(next) = page.end {
                                    ck = next;
                                }
                                results.push(Ok(()));
                            }
                            Err(e) => results.push(Err(format!("{e:?}"))),
                        }
                    }
                    (results, all_loads, subset_loads)
                }
            };

            // (1) Idle: 12 rounds (= 1 min of 5 s polls; 60x = 1 hour -> 720 history + 6 profile + 6 labels = 732 reqs/hr)
            {
                let h: Handler = Arc::new(|path, _| match path {
                    "profile" => (200, String::new(), r#"{"emailAddress":"me@example.test","historyId":"100","messagesTotal":10}"#.into()),
                    "labels" => (200, String::new(), r#"{"labels":[{"id":"INBOX","name":"INBOX","type":"system"}]}"#.into()),
                    "history" => (200, String::new(), r#"{"historyId":"100"}"#.into()),
                    other => panic!("unexpected {other}"),
                });
                let m_old = MockGoogle::start(h.clone()).await;
                let (r_old, old_all, _) = run_rounds(false, 12, &m_old).await;
                let m_new = MockGoogle::start(h).await;
                let (r_new, new_all, new_sub) = run_rounds(true, 12, &m_new).await;
                assert_eq!(r_old, r_new);
                assert_eq!(m_old.sorted_requests(), m_new.sorted_requests());
                assert_eq!(m_new.requests().len(), 14); // 1 profile + 1 labels + 12 history
                assert_eq!(old_all, 12);
                assert_eq!(new_all, 0);
                assert_eq!(new_sub, 0);
            }

            // (2) Active (new mail arriving every round): 1 new msg + 1 label edit per round.
            {
                let mk_handler = || -> Handler {
                    let seq = Arc::new(AtomicUsize::new(0));
                    Arc::new(move |path, _| match path {
                        "profile" => (200, String::new(), r#"{"emailAddress":"me@example.test","historyId":"100","messagesTotal":10}"#.into()),
                        "labels" => (200, String::new(), r#"{"labels":[{"id":"INBOX","name":"INBOX","type":"system"},{"id":"UNREAD","name":"UNREAD","type":"system"},{"id":"STARRED","name":"STARRED","type":"system"}]}"#.into()),
                        "history" => {
                            let n = seq.fetch_add(1, Ordering::SeqCst) + 1;
                            let hid = 100 + n;
                            (
                                200,
                                String::new(),
                                format!(
                                    r#"{{"historyId":"{hid}","history":[{{"id":"{hid}","messagesAdded":[{{"message":{{"id":"new{n}","threadId":"tn{n}"}}}}],"labelsAdded":[{{"message":{{"id":"m1","threadId":"t1","labelIds":["INBOX","UNREAD","STARRED"]}},"labelIds":["STARRED"]}}]}}]}}"#
                                ),
                            )
                        }
                        p if p.starts_with("messages/") => {
                            let id = &p[9..];
                            (200, String::new(), msg_json(id, "tn", 101, &["INBOX", "UNREAD"], 1_700_001_000_000))
                        }
                        other => panic!("unexpected {other}"),
                    })
                };
                let m_old = MockGoogle::start(mk_handler()).await;
                let (r_old, old_all, _) = run_rounds(false, 5, &m_old).await;
                let m_new = MockGoogle::start(mk_handler()).await;
                let (r_new, new_all, new_sub) = run_rounds(true, 5, &m_new).await;
                assert_eq!(r_old, r_new);
                assert_eq!(m_old.sorted_requests(), m_new.sorted_requests());
                // 1 profile + 1 labels + 5 * (1 history + 1 messages.get for new mail; 0 for named m1 label edit) = 12
                assert_eq!(m_new.requests().len(), 12);
                assert_eq!(old_all, 5);
                assert_eq!(new_all, 0);
                assert_eq!(new_sub, 5);
            }

            // (3) Google says "too many": 429 with Retry-After (>30s gives up immediately with
            //     RateLimited + retry_after) and 403 userRateLimitExceeded, plus a short 429
            //     that retries once and succeeds.
            for (status, headers, body) in [
                (
                    429u16,
                    "Retry-After: 31\r\n".to_owned(),
                    r#"{"error":{"code":429,"message":"Too Many Requests","errors":[{"reason":"rateLimitExceeded"}]}}"#.to_owned(),
                ),
                (
                    403u16,
                    "Retry-After: 45\r\n".to_owned(),
                    r#"{"error":{"code":403,"message":"User-rate limit exceeded","errors":[{"reason":"userRateLimitExceeded"}]}}"#.to_owned(),
                ),
            ] {
                let h: Handler = Arc::new(move |path, _| match path {
                    "profile" => (200, String::new(), r#"{"emailAddress":"me@example.test","historyId":"100","messagesTotal":10}"#.into()),
                    "labels" => (200, String::new(), r#"{"labels":[{"id":"INBOX","name":"INBOX","type":"system"}]}"#.into()),
                    "history" => (status, headers.clone(), body.clone()),
                    other => panic!("unexpected {other}"),
                });
                let m_old = MockGoogle::start(h.clone()).await;
                let (r_old, old_all, _) = run_rounds(false, 1, &m_old).await;
                let m_new = MockGoogle::start(h).await;
                let (r_new, new_all, new_sub) = run_rounds(true, 1, &m_new).await;
                assert_eq!(r_old, r_new, "status {status}: error must match eager");
                assert!(
                    matches!(r_new.first(), Some(Err(e)) if e.contains("RateLimited")),
                    "status {status}: expected RateLimited, got {r_new:?}"
                );
                assert_eq!(m_old.sorted_requests(), m_new.sorted_requests(), "status {status}: request list must match");
                assert_eq!(old_all, 1);
                assert_eq!(new_all, 0);
                assert_eq!(new_sub, 0);
                let _ = m_old.clear_requests();
            }
        });
    }

    #[test]
    fn failed_subset_load_does_not_poison_loaded_keys_for_subsequent_full_load() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let acct = "g1";
            let db_map: BTreeMap<String, s::ReplicaEntry> = (1..=3)
                .map(|i| {
                    let e = replica_entry(acct, &format!("m{i}"), &["INBOX", "UNREAD"], 100, i);
                    (e.id.clone(), e)
                })
                .collect();

            // Simulate the exact failure scenario from review finding #2:
            // 1) LIVE_STREAM history names deletion of m1; subset loader fails transiently once.
            // 2) Next pull on the SAME Gmail (STREAM continuation / History with generation) calls
            //    ensure_all_known -> m1 MUST still be loaded so its deletion emits RemoveEntry!
            let mock = MockGoogle::start(Arc::new(|path, _| match path {
                "history" => (
                    200,
                    String::new(),
                    r#"{"historyId":"102","history":[{"id":"101","messagesDeleted":[{"message":{"id":"m1","threadId":"t1"}}]}]}"#.into(),
                ),
                other => panic!("unexpected path {other}"),
            }))
            .await;

            let fail_once = Arc::new(AtomicUsize::new(0));
            let fo = fail_once.clone();
            let db_s = Arc::new(StdMutex::new(clone_map(&db_map)));
            let db_a = db_s.clone();
            let subset_calls = Arc::new(AtomicUsize::new(0));
            let all_calls = Arc::new(AtomicUsize::new(0));
            let sc = subset_calls.clone();
            let ac = all_calls.clone();

            let subset: SubsetLoader = Arc::new(move |ids: Vec<String>| {
                sc.fetch_add(1, Ordering::SeqCst);
                if fo.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Box::pin(async { Err(s::SourceError::Protocol) });
                }
                let rows: Vec<s::ReplicaEntry> = {
                    let g = db_s.lock().unwrap();
                    ids.iter().filter_map(|k| g.get(k).map(clone_entry)).collect()
                };
                Box::pin(async move { Ok(rows) })
            });
            let all: FullLoader = Arc::new(move || {
                ac.fetch_add(1, Ordering::SeqCst);
                let rows: Vec<s::ReplicaEntry> =
                    db_a.lock().unwrap().values().map(clone_entry).collect();
                Box::pin(async move { Ok(rows) })
            });

            let g = Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset, all);

            // Step 1: LIVE_STREAM fails inside subset loader.
            let err = s::Source::pull(
                &g,
                s::PullRequest {
                    stream: LIVE_STREAM.into(),
                    progress: s::Progress { checkpoint: Some("100".into()), continuation: None },
                    page_size: 64,
                    new_only: false,
                },
            )
            .await;
            assert!(matches!(err, Err(s::SourceError::Protocol)));
            assert_eq!(subset_calls.load(Ordering::SeqCst), 1);
            assert_eq!(all_calls.load(Ordering::SeqCst), 0);

            // Step 2: STREAM continuation triggers ensure_all_known on the SAME Gmail.
            let cont = serde_json::to_string(&Cursor::History {
                start: "100".into(),
                page: None,
                skip: 0,
                after: None,
                generation: Some("gen1".into()),
            })
            .expect("cursor");
            let page = s::Source::pull(
                &g,
                s::PullRequest {
                    stream: STREAM.into(),
                    progress: s::Progress { checkpoint: None, continuation: Some(cont) },
                    page_size: 64,
                    new_only: false,
                },
            )
            .await
            .expect("stream pull after failed subset");
            assert_eq!(all_calls.load(Ordering::SeqCst), 1);
            assert!(
                page.changes
                    .iter()
                    .any(|c| matches!(c, s::Change::RemoveEntry(k) if k == "g1:g:m:m1")),
                "m1 must NOT be omitted from ensure_all_known after failed subset load; got {:?}",
                page.changes
            );
        });
    }

    #[test]
    fn check_visible_and_newest_inbox_record_loaded_keys_on_lazy_gmail() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let acct = "g1";
            let db_map: BTreeMap<String, s::ReplicaEntry> = (1..=3)
                .map(|i| {
                    let e = replica_entry(acct, &format!("m{i}"), &["INBOX", "UNREAD"], 100, i);
                    (e.id.clone(), e)
                })
                .collect();

            // History deletes m1 and stars m2; returns nextPageToken so check_visible also calls
            // newest_inbox (which lists m3 from INBOX).
            let mock = MockGoogle::start(Arc::new(|path, _| match path {
                "profile" => (
                    200,
                    String::new(),
                    r#"{"emailAddress":"me@example.test","historyId":"105","messagesTotal":3}"#.into(),
                ),
                "history" => (
                    200,
                    String::new(),
                    r#"{"historyId":"105","nextPageToken":"p2","history":[{"id":"101","messagesDeleted":[{"message":{"id":"m1","threadId":"t1"}}]},{"id":"102","labelsAdded":[{"message":{"id":"m2","threadId":"t2","labelIds":["INBOX","UNREAD","STARRED"]},"labelIds":["STARRED"]}]}]}"#.into(),
                ),
                "messages" => (
                    200,
                    String::new(),
                    r#"{"messages":[{"id":"m3","threadId":"t3"}]}"#.into(),
                ),
                other => panic!("unexpected path {other}"),
            }))
            .await;

            let db = Arc::new(StdMutex::new(clone_map(&db_map)));
            let (subset, all, _, ac, _) = make_loaders(db.clone());
            let g = Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset, all);

            let db_lookup = db.clone();
            let lookup = move |ids: Vec<String>| -> s::Call<'static, Vec<s::ReplicaEntry>> {
                let rows: Vec<s::ReplicaEntry> = {
                    let guard = db_lookup.lock().unwrap();
                    ids.iter().filter_map(|k| guard.get(k).map(clone_entry)).collect()
                };
                Box::pin(async move { Ok(rows) })
            };
            let vis = g
                .check_visible(
                    s::Progress { checkpoint: Some("100".into()), continuation: None },
                    &lookup,
                    false,
                    false,
                )
                .await
                .expect("check_visible");
            assert!(vis.changes.iter().any(|c| matches!(c, s::Change::RemoveEntry(k) if k == "g1:g:m:m1")));
            assert!(vis.changes.iter().any(|c| matches!(c, s::Change::Labels { entry, starred: true, .. } if entry == "g1:g:m:m2")));

            // Now force ensure_all_known against the SAME pre-ingest DB (which still has m1 and unstarred m2).
            {
                let mut state = g.known.lock().await;
                g.ensure_all_known(&mut state).await.expect("ensure_all_known");
                assert_eq!(ac.load(Ordering::SeqCst), 1);
                assert!(
                    !state.entries.contains_key("g1:g:m:m1"),
                    "m1 erased during check_visible must NOT be resurrected by ensure_all_known"
                );
                assert!(
                    state.entries.get("g1:g:m:m2").is_some_and(|e| e.starred),
                    "m2 starred during check_visible must NOT be overwritten by ensure_all_known"
                );
                assert!(state.entries.contains_key("g1:g:m:m3"));
            }
        });
    }

    #[test]
    fn single_page_over_page_size_loads_all_and_matches_eager() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let acct = "g1";
            let db_map: BTreeMap<String, s::ReplicaEntry> = (1..=8)
                .map(|i| {
                    let e = replica_entry(acct, &format!("m{i}"), &["INBOX", "UNREAD"], 100, i);
                    (e.id.clone(), e)
                })
                .collect();

            // 6 distinct messages added/changed on ONE history page (NO nextPageToken), with page_size=4
            // (so n=6 > size=4): must load full replica upfront (all_calls=1, subset_calls=0) and match eager!
            let h: Handler = Arc::new(|path, _| match path {
                "history" => (
                    200,
                    String::new(),
                    r#"{"historyId":"110","history":[
                        {"id":"101","messagesAdded":[{"message":{"id":"n1","threadId":"tn1"}}]},
                        {"id":"102","messagesAdded":[{"message":{"id":"n2","threadId":"tn2"}}]},
                        {"id":"103","messagesAdded":[{"message":{"id":"n3","threadId":"tn3"}}]},
                        {"id":"104","messagesAdded":[{"message":{"id":"n4","threadId":"tn4"}}]},
                        {"id":"105","messagesAdded":[{"message":{"id":"n5","threadId":"tn5"}}]},
                        {"id":"106","messagesDeleted":[{"message":{"id":"m1","threadId":"t1"}}]}
                    ]}"#.into(),
                ),
                p if p.starts_with("messages/") => {
                    let id = &p[9..];
                    (200, String::new(), msg_json(id, "tn", 110, &["INBOX", "UNREAD"], 1_700_002_000_000))
                }
                other => panic!("unexpected path {other}"),
            });

            let run = |lazy: bool| {
                let h = h.clone();
                let db_map = clone_map(&db_map);
                async move {
                    let mock = MockGoogle::start(h).await;
                    let db = Arc::new(StdMutex::new(clone_map(&db_map)));
                    let (subset, all, sc, ac, _) = make_loaders(db);
                    let g = if lazy {
                        Gmail::new_lazy(mock.api(), acct.into(), Some("me@example.test".into()), subset, all)
                    } else {
                        Gmail::new(mock.api(), acct.into(), Some("me@example.test".into()), db_map.into_values().collect())
                    };
                    let mut prog = s::Progress { checkpoint: Some("100".into()), continuation: None };
                    let mut changes = Vec::new();
                    let mut pages = 0usize;
                    let final_ck;
                    loop {
                        let p = s::Source::pull(
                            &g,
                            s::PullRequest { stream: STREAM.into(), progress: prog.clone(), page_size: 4, new_only: false },
                        )
                        .await
                        .expect("pull");
                        pages += 1;
                        changes.extend(p.changes);
                        match p.end {
                            s::PageEnd::Complete(ck) => {
                                final_ck = ck;
                                break;
                            }
                            s::PageEnd::More(tok) => prog.continuation = Some(tok),
                            _ => panic!("unexpected end"),
                        }
                    }
                    (changes, final_ck, pages, sc.load(Ordering::SeqCst), ac.load(Ordering::SeqCst), mock.sorted_requests())
                }
            };

            let (old_c, old_ck, old_pages, _, _, old_reqs) = run(false).await;
            let (new_c, new_ck, new_pages, new_sc, new_ac, new_reqs) = run(true).await;
            assert!(new_pages >= 2, "must split into multiple pages when n > size");
            assert_eq!(new_pages, old_pages);
            assert_eq!(new_ck, old_ck);
            assert_eq!(format!("{new_c:?}"), format!("{old_c:?}"));
            assert_eq!(new_reqs, old_reqs);
            assert_eq!(new_ac, 1, "n > size must load full replica upfront once");
            assert_eq!(new_sc, 0);
        });
    }

    #[test]
    fn front_stream_and_live_stream_work_lazily_and_match_eager() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let acct = "g1";
            let db_map: BTreeMap<String, s::ReplicaEntry> = (1..=4)
                .map(|i| {
                    let e = replica_entry(acct, &format!("m{i}"), &["INBOX", "UNREAD"], 100, i);
                    (e.id.clone(), e)
                })
                .collect();

            // (a) FRONT_STREAM on lazy Gmail: loads full replica once, matches eager Gmail::new.
            {
                let h: Handler = Arc::new(|path, _| match path {
                    "profile" => (200, String::new(), r#"{"emailAddress":"me@example.test","historyId":"120","messagesTotal":5}"#.into()),
                    "messages" => (
                        200,
                        String::new(),
                        r#"{"messages":[{"id":"m5","threadId":"t5"},{"id":"m4","threadId":"t4"}]}"#.into(),
                    ),
                    "messages/m5" => (200, String::new(), msg_json("m5", "t5", 120, &["INBOX", "UNREAD"], 1_700_005_000_000)),
                    other => panic!("unexpected {other}"),
                });
                let front_tok = serde_json::to_string(&Front {
                    generation: "gen1".into(),
                    history: String::new(),
                    floor: None,
                    all: false,
                    everything: false,
                    page: None,
                    ids: vec![],
                    last: false,
                    listed: false,
                    newest: 0,
                    met: 0,
                    gap: false,
                })
                .unwrap();

                let m_old = MockGoogle::start(h.clone()).await;
                let g_old = Gmail::new(m_old.api(), acct.into(), Some("me@example.test".into()), clone_map(&db_map).into_values().collect());
                let p_old = s::Source::pull(
                    &g_old,
                    s::PullRequest {
                        stream: FRONT_STREAM.into(),
                        progress: s::Progress { checkpoint: None, continuation: Some(front_tok.clone()) },
                        page_size: 256,
                        new_only: false,
                    },
                )
                .await
                .expect("old front");

                let m_new = MockGoogle::start(h).await;
                let db = Arc::new(StdMutex::new(clone_map(&db_map)));
                let (subset, all, sc, ac, _) = make_loaders(db);
                let g_new = Gmail::new_lazy(m_new.api(), acct.into(), Some("me@example.test".into()), subset, all);
                let p_new = s::Source::pull(
                    &g_new,
                    s::PullRequest {
                        stream: FRONT_STREAM.into(),
                        progress: s::Progress { checkpoint: None, continuation: Some(front_tok) },
                        page_size: 256,
                        new_only: false,
                    },
                )
                .await
                .expect("new front");

                assert_eq!(ac.load(Ordering::SeqCst), 1, "FRONT_STREAM must load full replica");
                assert_eq!(sc.load(Ordering::SeqCst), 0);
                assert_eq!(format!("{:?}", p_new.changes), format!("{:?}", p_old.changes));
                assert_eq!(m_new.sorted_requests(), m_old.sorted_requests());
            }

            // (b) LIVE_STREAM on lazy Gmail: single-page small change uses subset only; continuation loads full.
            {
                let h: Handler = Arc::new(|path, _| match path {
                    "history" => (
                        200,
                        String::new(),
                        r#"{"historyId":"105","history":[{"id":"101","labelsAdded":[{"message":{"id":"m1","threadId":"t1","labelIds":["INBOX","UNREAD","STARRED"]},"labelIds":["STARRED"]}]}]}"#.into(),
                    ),
                    other => panic!("unexpected {other}"),
                });
                let m_old = MockGoogle::start(h.clone()).await;
                let g_old = Gmail::new(m_old.api(), acct.into(), Some("me@example.test".into()), clone_map(&db_map).into_values().collect());
                let p_old = s::Source::pull(
                    &g_old,
                    s::PullRequest {
                        stream: LIVE_STREAM.into(),
                        progress: s::Progress { checkpoint: Some("100".into()), continuation: None },
                        page_size: 256,
                        new_only: false,
                    },
                )
                .await
                .expect("old live");

                let m_new = MockGoogle::start(h).await;
                let db = Arc::new(StdMutex::new(clone_map(&db_map)));
                let (subset, all, sc, ac, _) = make_loaders(db);
                let g_new = Gmail::new_lazy(m_new.api(), acct.into(), Some("me@example.test".into()), subset, all);
                let p_new = s::Source::pull(
                    &g_new,
                    s::PullRequest {
                        stream: LIVE_STREAM.into(),
                        progress: s::Progress { checkpoint: Some("100".into()), continuation: None },
                        page_size: 256,
                        new_only: false,
                    },
                )
                .await
                .expect("new live");

                assert_eq!(sc.load(Ordering::SeqCst), 1, "single-page LIVE_STREAM uses subset loader");
                assert_eq!(ac.load(Ordering::SeqCst), 0);
                assert_eq!(format!("{:?}", p_new.changes), format!("{:?}", p_old.changes));
                assert_eq!(m_new.sorted_requests(), m_old.sorted_requests());
            }
        });
    }
}
