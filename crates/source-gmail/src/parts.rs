use crate::{Api, Error, Message, Result, query, valid};
use base64::{
    Engine,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use inbox_source::{Actor, FetchedPart, Part};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Node {
    #[serde(default)]
    part_id: String,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    headers: Vec<Header>,
    #[serde(default)]
    body: Body,
    #[serde(default)]
    parts: Vec<Node>,
}
/// Round 12: a header without a name or a value reads as empty (an empty name matches nothing).
#[derive(Deserialize)]
struct Header {
    #[serde(default)]
    name: String,
    #[serde(default)]
    value: String,
}
/// messages.attachments.get's answer, for answer_check.
pub(crate) type BodyAnswer = Body;
impl Body {
    pub(crate) fn has_data(&self) -> bool {
        self.data.is_some()
    }
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Body {
    #[serde(default)]
    size: u64,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    attachment_id: Option<String>,
}
fn invalid(reason: &'static str) -> Error {
    Error::Provider(inbox_source::ProviderFailure::local(
        inbox_source::FailureKind::InvalidResponse,
        reason,
    ))
}
impl Node {
    pub(crate) fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(key))
            .map(|h| h.value.as_str())
    }
}
fn actors(list: Option<mail_parser::AddressList<'_>>) -> Vec<Actor> {
    list.into_iter()
        .flat_map(|l| l.mailboxes())
        .take(512)
        .map(|p| Actor {
            name: p.name().or(p.address()).unwrap_or("Unknown").into(),
            endpoint: p.address().map(str::to_owned),
        })
        .collect()
}
/// A parsed header block's To addresses, lowercased (round 11: a draft sent elsewhere).
pub(crate) fn to_addresses(m: &mail_parser::Message<'_>) -> Vec<String> {
    actors(m.to()).into_iter().filter_map(|a| a.endpoint.map(|e| e.to_ascii_lowercase())).collect()
}
/// Encrypted mail (PGP/MIME or S/MIME enveloped): its text cannot be shown, and the reader
/// should say why.
pub(crate) fn encrypted(n: &Node) -> bool {
    let t = n.mime_type.to_ascii_lowercase();
    t == "multipart/encrypted"
        || ((t == "application/pkcs7-mime" || t == "application/x-pkcs7-mime")
            && !n.header("Content-Type").is_some_and(|v| v.to_ascii_lowercase().contains("signed-data")))
}
pub(crate) fn envelope(n: &Node) -> Result<(String, Actor, Vec<Actor>, Vec<Actor>)> {
    inbox_source::html::decode_guarded(|| envelope_inner(n), || Err(Error::Protocol))
}
fn envelope_inner(n: &Node) -> Result<(String, Actor, Vec<Actor>, Vec<Actor>)> {
    let mut raw = String::new();
    for k in ["Subject", "From", "To", "Cc"] {
        for h in n.headers.iter().filter(|h| h.name.eq_ignore_ascii_case(k)) {
            raw.push_str(k);
            raw.push_str(": ");
            raw.push_str(&h.value.replace(['\r', '\n'], " "));
            raw.push_str("\r\n");
        }
    }
    raw.push_str("\r\n");
    if raw.len() > 262144 {
        return Err(Error::Limit);
    }
    // Encoded words split mid-character are joined before decoding.
    if let Some(j) = inbox_mail::join_encoded_words(&raw) {
        raw = j;
    }
    let m = mail_parser::MessageParser::new()
        .parse_headers(&raw)
        .ok_or(Error::Protocol)?;
    Ok((
        m.subject().unwrap_or("(no subject)").into(),
        actors(m.from()).into_iter().next().unwrap_or(Actor {
            name: "Unknown".into(),
            endpoint: None,
        }),
        actors(m.to()),
        actors(m.cc()),
    ))
}
pub(crate) fn compose_headers(n: &Node) -> inbox_source::MailHeaders {
    inbox_source::html::decode_guarded(|| compose_headers_inner(n), Default::default)
}
fn compose_headers_inner(n: &Node) -> inbox_source::MailHeaders {
    let text = format!(
        "Reply-To: {}\r\nSubject: {}\r\n\r\n",
        n.header("Reply-To")
            .unwrap_or("")
            .replace(['\r', '\n'], " "),
        n.header("Subject").unwrap_or("").replace(['\r', '\n'], " ")
    );
    let text = inbox_mail::join_encoded_words(&text).unwrap_or(text);
    let p = mail_parser::MessageParser::new().parse_headers(&text);
    // Use delivery-only headers for selecting our identity, never for reply-all recipients
    // (round 12: in the order inbox_source::delivery_order gives).
    let fields: Vec<(String, String)> = n.headers.iter().take(512).map(|h| (h.name.clone(), h.value.clone())).collect();
    let delivery_addresses = inbox_source::delivery_order(&fields);
    let bcc_raw = format!("To: {}\r\n\r\n", n.header("Bcc").unwrap_or("").replace(['\r', '\n'], " "));
    let bcc = n.header("Bcc").is_some().then_some(())
        .and_then(|_| mail_parser::MessageParser::new().parse_headers(bcc_raw.as_bytes()))
        .map(|m| actors(m.to()).into_iter().filter_map(|a| a.endpoint.map(|e| if a.name == e { e.clone() } else { format!("{} <{e}>", a.name.replace(['"', '<', '>'], "")) })).take(100).collect())
        .unwrap_or_default();
    inbox_source::MailHeaders {
        unsubscribe: n.header("List-Unsubscribe").map(|v| v.replace(['\r', '\n'], " ")),
        unsubscribe_post: n.header("List-Unsubscribe-Post").is_some_and(|v| v.to_ascii_lowercase().contains("list-unsubscribe=one-click")),
        bcc,
        delivery_addresses,
        mid: n
            .header("Message-ID")
            .and_then(inbox_mail::bare_id)
            .unwrap_or("")
            .into(),
        // References, then In-Reply-To (a reply's draft keeps each id once).
        refs: format!("{} {}", n.header("References").unwrap_or(""), n.header("In-Reply-To").unwrap_or(""))
            .split_whitespace()
            .filter_map(inbox_mail::bare_id)
            .take(64)
            .map(str::to_owned)
            .collect(),
        reply_to: p
            .as_ref()
            .map(|m| {
                // Written with the name, so a reply keeps it.
                actors(m.reply_to())
                    .into_iter()
                    .filter_map(|a| a.endpoint.map(|e| if a.name.is_empty() || a.name == e { e } else { format!("{} <{e}>", a.name.replace(['"', '<', '>'], "")) }))
                    .collect()
            })
            .unwrap_or_default(),
        subject: p.as_ref().and_then(|m| m.subject()).unwrap_or("").into(),
        signals: inbox_source::Signals::read(
            n.headers.iter().map(|h| (h.name.as_str(), h.value.as_str())),
            Some(n.mime_type.as_str()),
        ),
        // From Google's sealed copy only: any other line may be the sender's own writing.
        authenticated: {
            let from = format!("From: {}\r\n\r\n", n.header("From").unwrap_or("").replace(['\r', '\n'], " "));
            let from = mail_parser::MessageParser::new().parse_headers(from.as_bytes()).and_then(|m| actors(m.from()).into_iter().next()).and_then(|a| a.endpoint).unwrap_or_default();
            let results: Vec<&str> = inbox_source::domain::google_results(&fields).into_iter().collect();
            inbox_source::domain::authenticated(&results, &from, |id| id == inbox_source::domain::GOOGLE)
        },
    }
}
/// Positive evidence from Gmail metadata for the immutable top-level MIME entity.
pub(crate) fn root_hint(n: &Node) -> Option<&'static str> {
    if n.filename.as_deref() != Some("") || !n.parts.is_empty() {
        return None;
    }
    let mut heads = n
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("Content-Type"));
    let mut ct = heads.next()?.value.split(';');
    if heads.next().is_some() {
        return None;
    }
    let mime = ct.next()?.trim();
    if !mime.eq_ignore_ascii_case(&n.mime_type)
        || ct.any(|p| !p.trim().to_ascii_lowercase().starts_with("charset="))
    {
        return None;
    }
    if n.headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("Content-Disposition")
            && !h.value.trim().eq_ignore_ascii_case("inline")
    }) {
        return None;
    }
    if mime.eq_ignore_ascii_case("text/plain") {
        Some("gmail-root-plain")
    } else if mime.eq_ignore_ascii_case("text/html") {
        Some("gmail-root-html")
    } else {
        None
    }
}
// MIME subtype strings are sender-controlled. Never echo an unrecognized one.
fn diagnostic_mime(s: &str) -> &'static str {
    [
        "text/plain",
        "text/html",
        "multipart/alternative",
        "multipart/mixed",
        "multipart/related",
        "multipart/report",
        "multipart/signed",
        "multipart/encrypted",
        "message/rfc822",
        "application/pdf",
        "application/octet-stream",
        "image/png",
        "image/jpeg",
        "image/gif",
        "text/calendar",
    ]
    .into_iter()
    .find(|v| s.eq_ignore_ascii_case(v))
    .unwrap_or("other")
}
struct Shape {
    depth: usize,
    mime: &'static str,
    filename: bool,
    declared: u64,
    inline: bool,
    length: Option<usize>,
    external: bool,
    check: &'static str,
}
#[derive(Default)]
struct Trace(BTreeMap<String, Shape>);
impl Trace {
    fn set(&mut self, id: &str, check: &'static str) {
        if let Some(s) = self.0.get_mut(id) {
            s.check = check;
        }
    }
    fn tree(&mut self, root: &Node) {
        let mut todo = vec![(root, 0)];
        while let Some((n, depth)) = todo.pop() {
            if self.0.len() >= 512 {
                break;
            }
            self.0.insert(
                n.part_id.clone(),
                Shape {
                    depth,
                    mime: diagnostic_mime(&n.mime_type),
                    filename: n.filename.as_deref().is_some_and(|v| !v.is_empty()),
                    declared: n.body.size,
                    inline: n.body.data.is_some(),
                    length: None,
                    external: n.body.attachment_id.is_some(),
                    check: "none",
                },
            );
            todo.extend(n.parts.iter().rev().map(|c| (c, depth + 1)));
        }
    }
}
impl Drop for Trace {
    fn drop(&mut self) {
        let mut rows = self.0.values().collect::<Vec<_>>();
        rows.sort_by_key(|s| s.depth);
        for s in rows {
            let yes = |v| if v { "yes" } else { "no" };
            eprintln!(
                "part depth={} mime={} filename={} declared={} inline={} decoded={} attachment_id={} check={}",
                s.depth,
                s.mime,
                yes(s.filename),
                s.declared,
                yes(s.inline),
                s.length.map_or_else(|| "-".into(), |v| v.to_string()),
                yes(s.external),
                s.check
            );
        }
    }
}
#[allow(clippy::too_many_arguments, reason = "one call site each for a message and a thread's message")]
pub(crate) async fn materialize(
    api: &Api,
    id: &str,
    hint: &str,
    cap: usize,
    mut combined: bool,
    demand: bool,
    // A tree already read (round 9: a message of threads.get, format=full), in place of
    // reading the message's own.
    given: Option<Node>,
) -> Result<Vec<FetchedPart>> {
    let mut trace = Trace::default();
    let path = format!("messages/{}", valid(id)?);
    // Gmail fields masks select fields, not array elements. Inspect the tree without data first.
    // Never ask for body.data at a depth where an inline non-text part could accompany it.
    let skeleton = "partId,mimeType,filename,headers,body(size,attachmentId)";
    let fast = matches!(hint, "gmail-root-plain" | "gmail-root-html");
    let mut depth = 2;
    let mut tree = if let Some(t) = given { t } else { loop {
        if combined {
            let q = query(&[("format", "full"), ("fields", "id,threadId,payload")]);
            let read = api.get::<Message>(&path, &q, 60, 512 * 1024);
            match read.await {
                Ok(m) if m.id == id => break m.payload.ok_or_else(|| invalid("missingPayload"))?,
                Ok(_) => return Err(invalid("messageMismatch")),
                Err(Error::Limit) => {
                    if api.diagnostics {
                        eprintln!("reader_fallback=wire-cap");
                    }
                    combined = false;
                }
                Err(e) => return Err(e),
            }
        }
        let mut mask = format!("{skeleton},parts/partId");
        for _ in 0..depth {
            mask = format!("{skeleton},parts({mask})");
        }
        if fast {
            mask = "partId,mimeType,filename,headers,body(size,attachmentId,data)".into();
        }
        let m: Message = api
            .get(
                &path,
                &query(&[
                    ("format", "full"),
                    ("fields", &format!("id,threadId,payload({mask})")),
                ]),
                60,
                if fast {
                    (cap * 2 + 32768).min(24 * 1024 * 1024)
                } else {
                    (cap + 32768).min(4 * 1024 * 1024)
                },
            )
            .await?;
        if m.id != id {
            return Err(invalid("messageMismatch"));
        }
        let mut root = m.payload.ok_or_else(|| invalid("missingPayload"))?;
        if fast {
            // Metadata positively identified this immutable entity. In a full response
            // omitted default filename and the empty string are equivalent, not a refusal.
            if root.filename.is_none() {
                root.filename = Some(String::new());
            }
            if root_hint(&root) != Some(hint) {
                if api.diagnostics {
                    trace.tree(&root);
                    trace.set(&root.part_id, "rootMetadataMismatch");
                }
                return Err(invalid("rootMetadataMismatch"));
            }
            break root;
        }
        let mut frontier = vec![&root];
        for _ in 0..=depth {
            frontier = frontier.into_iter().flat_map(|n| n.parts.iter()).collect();
        }
        if frontier.is_empty() {
            break root;
        }
        if depth >= 16 {
            if api.diagnostics {
                trace.tree(&root);
                for n in frontier {
                    trace.set(&n.part_id, "nestingLimit");
                }
            }
            return Err(Error::Limit);
        }
        depth *= 2;
    } };
    if api.diagnostics {
        trace.tree(&tree);
    }
    // A multipart with no boundary (or one Gmail couldn't split) comes with no parts, only its
    // bytes: those are its text, shown as plain text rather than "no text".
    fn unbounded(n: &mut Node) {
        if n.mime_type.to_ascii_lowercase().starts_with("multipart/") && n.parts.is_empty() {
            n.mime_type = "text/plain".into();
        }
        for p in &mut n.parts {
            unbounded(p);
        }
    }
    unbounded(&mut tree);
    let root_data = tree.body.data.take();
    let mut wanted = std::collections::BTreeSet::new();
    let mut inline_cid_depths = BTreeSet::new();
    let mut unsafe_depths = std::collections::BTreeSet::new();
    let mut scan = vec![(&tree, 0usize, false)];
    let mut max_depth = 0;
    let mut visited = 0;
    let mut ids = BTreeSet::new();
    while let Some((n, d, parent_file)) = scan.pop() {
        visited += 1;
        if !ids.insert(n.part_id.as_str()) {
            trace.set(&n.part_id, "duplicatePart");
            return Err(invalid("duplicatePart"));
        }
        if n.mime_type.is_empty() {
            trace.set(&n.part_id, "missingMimeType");
            return Err(invalid("missingMimeType"));
        }
        if visited > 512 || d > 16 {
            trace.set(&n.part_id, "structureLimit");
            return Err(Error::Limit);
        }
        max_depth = max_depth.max(d);
        let file = parent_file
            || (!n.parts.is_empty() && !n.mime_type.to_ascii_lowercase().starts_with("multipart/"))
            || n.filename.as_deref().is_some_and(|v| !v.is_empty())
            || n.header("Content-Disposition").is_some_and(|h| {
                h.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("attachment")
            });
        if n.parts.is_empty() && n.body.attachment_id.is_none() {
            if !file
                && matches!(
                    n.mime_type.to_ascii_lowercase().as_str(),
                    "text/html" | "text/plain"
                )
            {
                if !combined && !(fast && d == 0 && root_data.is_some()) {
                    wanted.insert(d);
                }
            } else if !parent_file
                && inbox_mail::html_body::raster(&n.mime_type.to_ascii_lowercase())
                && n.header("Content-ID")
                    .and_then(inbox_mail::html_body::cid)
                    .is_some()
            {
                inline_cid_depths.insert(d);
                // A CID sibling can be returned with text at this depth; never request it on its own until referenced.
            } else {
                unsafe_depths.insert(d);
            }
        }
        scan.extend(n.parts.iter().map(|p| (p, d + 1, file)));
    }
    if !demand && !wanted.is_disjoint(&inline_cid_depths) {
        return Err(Error::Limit);
    }
    if !wanted.is_disjoint(&unsafe_depths) {
        for row in trace
            .0
            .values_mut()
            .filter(|r| wanted.contains(&r.depth) && unsafe_depths.contains(&r.depth))
        {
            row.check = "unsafeInlineDepth";
        }
        return Err(Error::Unsupported);
    }
    let mut projected = BTreeMap::new();
    {
        if let Some(data) = root_data {
            projected.insert(
                tree.part_id.clone(),
                Body {
                    data: Some(data),
                    ..Default::default()
                },
            );
        }
        if !wanted.is_empty() {
            projected.extend(depth_data(api, &path, id, &wanted, max_depth, cap).await?);
        }
    }
    let mut images = Vec::new();
    let mut refs = BTreeSet::new();
    let mut stack = vec![(tree, 0usize)];
    let mut out = vec![];
    let mut budget = cap;
    let mut count = 0;
    while let Some((mut n, depth)) = stack.pop() {
        count += 1;
        if count > 512 || depth > 32 {
            return Err(Error::Limit);
        }
        let mime = n.mime_type.to_ascii_lowercase();
        let attachment = n.filename.as_deref().is_some_and(|v| !v.is_empty())
            || n.header("Content-Disposition").is_some_and(|d| {
                d.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("attachment")
            });
        if !attachment && mime.starts_with("multipart/") {
            stack.extend(n.parts.into_iter().rev().map(|p| (p, depth + 1)));
            continue;
        }
        let text = !attachment && matches!(mime.as_str(), "text/plain" | "text/html");
        let cid = if inbox_mail::html_body::raster(&mime) {
            n.header("Content-ID").and_then(inbox_mail::html_body::cid)
        } else {
            None
        };
        let charset = n
            .header("Content-Type")
            .and_then(inbox_mail::html_body::charset);
        let mut part = Part {
            // Gmail gives each part's decoded size.
            size_estimated: false,
            cid: cid.clone(),
            charset: charset.clone(),
            key: format!("gpart:{}", n.part_id),
            media_type: mime.clone(),
            filename: (!text).then(|| {
                n.filename
                    .clone()
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "unnamed part".into())
            }),
            bytes: n.body.size,
            downloadable: text,
        };
        let original = if text {
            let got = projected.remove(&n.part_id).unwrap_or_else(|| Body {
                data: n.body.data.take(),
                ..Default::default()
            });
            let aid = n
                .body
                .attachment_id
                .as_deref()
                .or(got.attachment_id.as_deref());
            let max = budget.min(8 * 1024 * 1024);
            if let Some(s) = trace.0.get_mut(&n.part_id) {
                s.inline = got.data.is_some();
                s.external = aid.is_some();
            }
            let data = if let Some(aid) = aid {
                trace.set(&n.part_id, "externalFetch");
                let b: Body = api
                    .get(
                        &format!("messages/{id}/attachments/{}", attachment_key(aid)?),
                        &query(&[("fields", "data,size")]),
                        20,
                        max.div_ceil(3) * 4 + 16384,
                    )
                    .await?;
                b.data
                    .or_else(|| (b.size == 0 && n.body.size == 0).then(String::new))
                    .ok_or_else(|| {
                        trace.set(&n.part_id, "missingExternalText");
                        invalid("missingExternalText")
                    })?
            } else if let Some(s) = got.data {
                s
            } else if n.body.size == 0 {
                String::new()
            } else {
                trace.set(&n.part_id, "missingTextData");
                return Err(invalid("missingTextData"));
            };
            if data.len() > max.div_ceil(3) * 4 {
                trace.set(&n.part_id, "byteLimit");
                return Err(Error::Limit);
            }
            enum DecodeOutcome {
                Ok(Vec<u8>, String, BTreeSet<String>),
                BadEncoding,
                TooLarge,
                Panicked,
            }
            let (bytes, display, part_refs) = match inbox_source::html::decode_guarded(
                || {
                    let Ok(bytes) = URL_SAFE_NO_PAD
                        .decode(&data)
                        .or_else(|_| URL_SAFE.decode(&data))
                    else {
                        return DecodeOutcome::BadEncoding;
                    };
                    if bytes.len() > max {
                        return DecodeOutcome::TooLarge;
                    }
                    let t = inbox_mail::html_body::gmail_decode(&bytes, charset.as_deref());
                    let part_refs = if mime == "text/html" {
                        inbox_mail::html_body::references(&t)
                    } else {
                        BTreeSet::new()
                    };
                    let display = if mime == "text/html" {
                        inbox_source::html::html_to_text_or_fallback(&t)
                    } else {
                        t
                    };
                    DecodeOutcome::Ok(bytes, display, part_refs)
                },
                || DecodeOutcome::Panicked,
            ) {
                DecodeOutcome::Ok(bytes, display, part_refs) => (bytes, display, part_refs),
                DecodeOutcome::BadEncoding => {
                    trace.set(&n.part_id, "invalidTextEncoding");
                    return Err(invalid("invalidTextEncoding"));
                }
                DecodeOutcome::TooLarge => {
                    trace.set(&n.part_id, "byteLimit");
                    return Err(Error::Limit);
                }
                DecodeOutcome::Panicked => {
                    trace.set(&n.part_id, "htmlTextConversionFailed");
                    return Err(invalid("htmlTextConversionFailed"));
                }
            };
            refs.extend(part_refs);
            if let Some(s) = trace.0.get_mut(&n.part_id) {
                s.length = Some(bytes.len());
                s.check = if bytes.len() as u64 != n.body.size {
                    "sizeHintDiffers"
                } else {
                    "none"
                };
            }
            part.bytes = bytes.len() as u64;
            trace.set(
                &n.part_id,
                if bytes.len() as u64 != n.body.size {
                    "sizeHintDiffers"
                } else {
                    "none"
                },
            );
            let used = bytes.len() + display.len();
            if used > budget {
                trace.set(&n.part_id, "byteLimit");
                return Err(Error::Limit);
            }
            budget -= used;
            Some((bytes, display))
        } else {
            None
        };
        if let Some(cid) = cid {
            let projected = projected.remove(&n.part_id).unwrap_or_default();
            images.push((
                out.len(),
                cid,
                depth,
                n.part_id.clone(),
                n.body.size,
                n.body.data.take().or(projected.data),
                n.body.attachment_id.take().or(projected.attachment_id),
            ));
        }
        out.push(FetchedPart {
            binary: None,
            part,
            text: original,
        });
    }
    if !demand
        && images
            .iter()
            .any(|(_, cid, _, _, _, _, _)| refs.contains(cid))
    {
        return Err(Error::Limit);
    }
    let mut counts = BTreeMap::new();
    for (_, cid, _, _, _, _, _) in &images {
        *counts.entry(cid.clone()).or_insert(0) += 1;
    }
    let needs = images
        .iter()
        .filter(|(_, cid, d, _, size, data, external)| {
            refs.contains(cid)
                && counts.get(cid) == Some(&1)
                && !unsafe_depths.contains(d)
                && *size <= budget.min(8 * 1024 * 1024) as u64
                && data.is_none()
                && external.is_none()
        })
        .map(|i| i.2)
        .collect::<BTreeSet<_>>();
    let mut extra = if needs.is_empty() {
        BTreeMap::new()
    } else {
        depth_data(api, &path, id, &needs, max_depth, budget).await?
    };
    for (index, _, _, part_id, declared, inline, external) in images
        .into_iter()
        .filter(|(_, cid, _, _, _, _, _)| refs.contains(cid) && counts.get(cid) == Some(&1))
        .take(32)
    {
        let max = budget.min(8 * 1024 * 1024);
        if declared > max as u64 {
            if cap <= 512 * 1024 && declared <= 8 * 1024 * 1024 {
                return Err(Error::Limit);
            }
            continue;
        }
        let data = if let Some(aid) = external {
            let b: Body = match api
                .get(
                    &format!("messages/{id}/attachments/{}", attachment_key(&aid)?),
                    &query(&[("fields", "data,size")]),
                    20,
                    max.div_ceil(3) * 4 + 16384,
                )
                .await
            {
                Err(e) if matches!(e, Error::Limit) || e.not_found() => continue,
                other => other?,
            };
            b.data
        } else {
            inline.or_else(|| extra.remove(&part_id).and_then(|v| v.data))
        };
        let Some(data) = data else { continue };
        if data.len() > max.div_ceil(3) * 4 {
            continue;
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(&data)
            .or_else(|_| URL_SAFE.decode(&data))
            .map_err(|_| invalid("invalidImageEncoding"))?;
        if bytes.len() > max {
            continue;
        }
        budget -= bytes.len();
        out[index].part.bytes = bytes.len() as u64;
        out[index].binary = Some(bytes);
    }
    Ok(out)
}

async fn depth_data(
    api: &Api,
    path: &str,
    id: &str,
    wanted: &BTreeSet<usize>,
    max_depth: usize,
    cap: usize,
) -> Result<BTreeMap<String, Body>> {
    let mut projected = BTreeMap::new();
    let mut sel = String::new();
    for d in (0..=max_depth).rev() {
        let fields = if wanted.contains(&d) {
            "partId,body(data,attachmentId)"
        } else {
            "partId"
        };
        sel = if sel.is_empty() {
            fields.into()
        } else {
            format!("{fields},parts({sel})")
        };
    }
    let m: Message = api
        .get(
            path,
            &query(&[
                ("format", "full"),
                ("fields", &format!("id,threadId,payload({sel})")),
            ]),
            60,
            (cap * 2 + 32768).min(24 * 1024 * 1024),
        )
        .await?;
    if m.id != id {
        return Err(Error::Protocol);
    }
    let mut todo = vec![m.payload.ok_or_else(|| invalid("missingPayload"))?];
    while let Some(n) = todo.pop() {
        if n.body.data.is_some() || n.body.attachment_id.is_some() {
            projected.insert(n.part_id, n.body);
        }
        todo.extend(n.parts);
    }
    Ok(projected)
}
fn attachment_key(s: &str) -> Result<&str> {
    if s.is_empty()
        || s.len() > 4096
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='))
    {
        Err(Error::Protocol)
    } else {
        Ok(s)
    }
}

/// The decoded bytes of one part ("gpart:ID"), whatever its type: find it in a data-free
/// structure read, then read its data (the attachment endpoint for large parts, the part's own
/// depth for small ones). Refuses parts larger than the cap.
pub(crate) async fn part_bytes(api: &Api, id: &str, key: &str, cap: usize) -> Result<Vec<u8>> {
    let part_id = key.strip_prefix("gpart:").ok_or(Error::Gone)?;
    if part_id.is_empty() || part_id.len() > 128 || !part_id.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err(Error::Gone);
    }
    let path = format!("messages/{}", valid(id)?);
    let mut sel = String::new();
    for _ in 0..=16 {
        sel = if sel.is_empty() { "partId,body(size,attachmentId)".into() } else { format!("partId,body(size,attachmentId),parts({sel})") };
    }
    let m: Message = api
        .get(&path, &query(&[("format", "full"), ("fields", &format!("id,threadId,payload({sel})"))]), 60, 4 * 1024 * 1024)
        .await?;
    if m.id != id {
        return Err(Error::Protocol);
    }
    let mut stack = vec![(m.payload.ok_or_else(|| invalid("missingPayload"))?, 0usize)];
    let mut target = None;
    while let Some((n, d)) = stack.pop() {
        if d > 32 {
            return Err(Error::Limit);
        }
        if n.part_id == part_id {
            target = Some((n.body, d));
            break;
        }
        stack.extend(n.parts.into_iter().map(|p| (p, d + 1)));
    }
    let (body, depth) = target.ok_or(Error::Gone)?;
    if body.size as usize > cap {
        return Err(Error::Limit);
    }
    let (data, aid) = if body.attachment_id.is_some() {
        (None, body.attachment_id)
    } else {
        let got = depth_data(api, &path, id, &BTreeSet::from([depth]), depth, cap).await?;
        let b = got.into_iter().find(|(k, _)| k == part_id).map(|(_, b)| b).unwrap_or_default();
        (b.data, b.attachment_id)
    };
    let data = match (data, aid) {
        (Some(d), _) => d,
        (None, Some(aid)) => {
            let b: Body = api
                .get(&format!("{path}/attachments/{}", attachment_key(&aid)?), &query(&[("fields", "data,size")]), 20, cap.div_ceil(3) * 4 + 16384)
                .await?;
            b.data.unwrap_or_default()
        }
        (None, None) => String::new(),
    };
    let bytes = URL_SAFE_NO_PAD
        .decode(data.trim_end_matches('='))
        .or_else(|_| URL_SAFE.decode(&data))
        .map_err(|_| invalid("partData"))?;
    if bytes.len() > cap {
        return Err(Error::Limit);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn html_to_text_oversized_colspan_does_not_panic() {
        let valid = "<table><tr><td colspan=\"2\">ab</td></tr><tr><td>a</td><td>b</td></tr></table>";
        let plain = inbox_source::html::html_to_text(valid).expect("valid table");
        assert!(plain.contains("ab"));

        for html in [
            "<table><tr><td colspan=\"18446744073709551615\">a</td><td>b</td></tr></table>",
            "<table><tr><td colspan=\"10000000000000000000\">a</td><td colspan=\"10000000000000000000\">b</td></tr></table>",
            "<table><tr><td colspan=\"0\">a</td><td colspan=\"18446744073709551615\">b</td></tr></table>",
            "<table><tr><td rowspan=\"18446744073709551615\">a</td></tr><tr><td>b</td></tr></table>",
        ] {
            let text = inbox_source::html::html_to_text(html).expect("oversized span");
            assert!(text.contains('a'));
        }
    }

    /// Whom Google confirmed of a mail with these headers, as messages.get gives them.
    fn confirmed(headers: &[(&str, &str)]) -> Option<String> {
        let headers = headers.iter().map(|(n, v)| Header { name: (*n).into(), value: (*v).into() }).collect();
        compose_headers(&Node { headers, ..Default::default() }).authenticated
    }

    #[test]
    fn only_googles_sealed_copy_confirms_a_sender() {
        const PASS: &str = "i=1; mx.google.com; dkim=pass header.i=@brightwater.example header.s=s1 header.b=AbCdEfGh; dmarc=pass (p=REJECT) header.from=brightwater.example";
        const INSIDE: (&str, &str) = ("Received", "by 2002:a05:6a10:abcd:b0:5f1:1234:5678 with SMTP id x1csp123456pxb; Thu, 26 Nov 2026 14:30:00 -0800 (PST)");
        const HANDOVER: (&str, &str) = ("Received", "from mail.brightwater.example (mail.brightwater.example. [192.0.2.10]) by mx.google.com with ESMTPS id a1 for <ana@gmail.com>; Thu, 26 Nov 2026 14:30:00 -0800 (PST)");
        const TO: (&str, &str) = ("Delivered-To", "ana@gmail.com");
        const SEALED: (&str, &str) = ("ARC-Authentication-Results", PASS);
        const FROM: (&str, &str) = ("From", "Brightwater <billing@brightwater.example>");
        let own = ("Authentication-Results", PASS.split_once("; ").expect("two parts").1);
        assert_eq!(confirmed(&[TO, INSIDE, SEALED, HANDOVER, own, FROM]).as_deref(), Some("brightwater.example"));
        // No sealed copy above the handover: the rest is what a sender can write.
        assert_eq!(confirmed(&[own, FROM]), None);
        assert_eq!(confirmed(&[TO, INSIDE, HANDOVER, own, FROM]), None);
        assert_eq!(confirmed(&[TO, INSIDE, HANDOVER, SEALED, HANDOVER, own, FROM]), None);
        // Brought over from another server, or fetched from one.
        assert_eq!(confirmed(&[("Received", "from x by mx1.provider.example with ESMTPS id p; Thu, 26 Nov 2026 14:30:00 -0800"), TO, INSIDE, SEALED, HANDOVER, own, FROM]), None);
        assert_eq!(confirmed(&[TO, INSIDE, SEALED, ("X-Gmail-Fetch-Info", "ana@oldmail.example 1 pop.oldmail.example 995 ana"), HANDOVER, own, FROM]), None);
        // For another domain than the one the mail shows.
        assert_eq!(confirmed(&[TO, INSIDE, SEALED, HANDOVER, own, ("From", "Brightwater <billing@crook.example>")]), None);
    }

    /// Gmail gives only the headers it's asked for.
    #[test]
    fn gmail_is_asked_for_all_that_confirms_a_sender() {
        for thread in [false, true] {
            let asked = crate::headers(thread);
            for name in ["ARC-Authentication-Results", "Received", "X-Gmail-Fetch-Info", "Delivered-To", "From"] {
                assert!(asked.iter().any(|(k, v)| k == "metadataHeaders" && v == name), "{name}");
            }
        }
    }

    #[test]
    fn gmail_parsers_seeded_mutations_do_not_panic_or_hang() {
        let t = Instant::now();
        for c in [
            r#"{"id":"1","threadId":"1","internalDate":"0"}"#,
            r#"{"id":"1","threadId":"1","internalDate":"-1"}"#,
            r#"{"id":"1","threadId":"1","internalDate":"-9223372036854775808"}"#,
            r#"{"id":"1","threadId":"1","internalDate":"9223372036854775807"}"#,
            r#"{"id":"1","threadId":"1","internalDate":"9223372036854775808"}"#,
            r#"{"id":"1","threadId":"1","internalDate":"1e300"}"#,
            r#"{"id":"1","threadId":"1","internalDate":"-1e300"}"#,
            r#"{"id":"1","threadId":"1","internalDate":1e308}"#,
        ] {
            let _ = crate::answer_check("messages.get", c.as_bytes());
        }

        let mut bomb = Node::default();
        bomb.headers.push(Header {
            name: "Subject".into(),
            value: format!("{}?=", "=?a?B?x".repeat(20_000)),
        });
        let _ = compose_headers(&bomb);
        let _ = envelope(&bomb);

        let mut state = 0x63A1_1234_5678_9ABCu64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let kinds = [
            ("getProfile", br#"{"emailAddress":"a@b.c","historyId":"123","messagesTotal":5}"#.as_slice()),
            ("labels.list", br#"{"labels":[{"id":"INBOX","name":"Inbox","type":"system"}]}"#.as_slice()),
            ("messages.list", br#"{"messages":[{"id":"m1","threadId":"t1"}]}"#.as_slice()),
            ("messages.get", br#"{"id":"m1","threadId":"t1","internalDate":"1700000000000","payload":{"mimeType":"text/plain","headers":[{"name":"Subject","value":"=?utf-8?B?4o?= =?utf-8?B?KC?="},{"name":"From","value":"a@b.c"}]}}"#.as_slice()),
            ("threads.get", br#"{"messages":[{"id":"m1","threadId":"t1","internalDate":"1700000000000","payload":{"mimeType":"text/plain","headers":[]}}]}"#.as_slice()),
            ("history.list", br#"{"historyId":"99","history":[{"id":"98","messagesAdded":[{"message":{"id":"m1","threadId":"t1","labelIds":["INBOX"]}}]}]}"#.as_slice()),
            ("settings.sendAs.list", br#"{"sendAs":[{"sendAsEmail":"a@b.c","displayName":"A"}]}"#.as_slice()),
            ("messages.attachments.get", br#"{"size":5,"data":"aGVsbG8"}"#.as_slice()),
        ];
        for i in 0..1_000 {
            let (kind, seed) = kinds[i % kinds.len()];
            let mut b = seed.to_vec();
            let edits = 1 + (next() as usize % 5);
            for _ in 0..edits {
                match next() % 4 {
                    0 if !b.is_empty() => {
                        let k = next() as usize % b.len();
                        b[k] = next() as u8;
                    }
                    1 => b.truncate(next() as usize % (b.len() + 1)),
                    2 => {
                        let k = next() as usize % (b.len() + 1);
                        b.insert(k, next() as u8);
                    }
                    _ if b.len() > 2 => {
                        let k = next() as usize % b.len();
                        b.remove(k);
                    }
                    _ => {}
                }
            }
            let _ = crate::answer_check(kind, &b);
            let _ = crate::profile_answer(&b);
        }
        assert!(t.elapsed() < Duration::from_secs(10), "gmail mutations took {:?}", t.elapsed());
    }
}
