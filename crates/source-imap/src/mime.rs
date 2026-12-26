use crate::{Error, Result, b64};
use imap_next::imap_types::{
    body::{BodyStructure, SpecificFields},
    core::IString,
    fetch::{MessageDataItem as Item, Section},
};
use inbox_source as s;
use mail_parser::{AddressList, MessageParser};

fn string(v: &IString<'_>) -> String {
    String::from_utf8_lossy(v.as_ref()).into_owned()
}
/// Encoded words in a structure value (some servers send a long subtype or a name as
/// "=?UTF-8?Q?…?=" words): decoded, adjacent words joined first.
fn words(v: String) -> String {
    if !v.contains("=?") {
        return v;
    }
    let joined = inbox_mail::join_encoded_words(&v).unwrap_or(v.clone());
    let raw = format!("Subject: {joined}\r\n\r\n");
    MessageParser::new()
        .parse_headers(raw.as_bytes())
        .and_then(|m| m.subject().map(str::to_owned))
        .unwrap_or(v)
}
/// A parameter by name, RFC 2231 aware: "name*=utf-8''%E2%80%A6" and continuations
/// "name*0*=…; name*1=…" are decoded; plain values have their encoded words decoded.
fn param(list: &[(IString<'_>, IString<'_>)], key: &str) -> Option<String> {
    let get = |k: &str| list.iter().find(|(n, _)| n.as_ref().eq_ignore_ascii_case(k.as_bytes())).map(|(_, v)| v.as_ref().to_vec());
    fn pct(v: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(v.len());
        let mut i = 0;
        while i < v.len() {
            if v[i] == b'%'
                && i + 2 < v.len()
                && let Some(b) = std::str::from_utf8(&v[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(b);
                i += 3;
                continue;
            }
            out.push(v[i]);
            i += 1;
        }
        out
    }
    // charset'language'value
    fn split(v: &[u8]) -> (String, &[u8]) {
        let mut it = v.splitn(3, |b| *b == b'\'');
        match (it.next(), it.next(), it.next()) {
            (Some(c), Some(_), Some(rest)) => (String::from_utf8_lossy(c).into_owned(), rest),
            _ => (String::new(), v),
        }
    }
    let charset_decode = |bytes: Vec<u8>, charset: &str| {
        if charset.is_empty() {
            String::from_utf8_lossy(&bytes).into_owned()
        } else {
            inbox_mail::html_body::decode(&bytes, Some(charset))
        }
    };
    if let Some(v) = get(&format!("{key}*")) {
        let (charset, rest) = split(&v);
        return Some(charset_decode(pct(rest), &charset));
    }
    let mut bytes = vec![];
    let mut charset = String::new();
    for i in 0..64 {
        if let Some(v) = get(&format!("{key}*{i}*")) {
            let rest = if i == 0 {
                let (c, r) = split(&v);
                charset = c;
                r.to_vec()
            } else {
                v
            };
            bytes.extend(pct(&rest));
        } else if let Some(v) = get(&format!("{key}*{i}")) {
            bytes.extend(v);
        } else {
            break;
        }
    }
    if !bytes.is_empty() {
        return Some(charset_decode(bytes, &charset));
    }
    get(key).map(|v| words(String::from_utf8_lossy(&v).into_owned()))
}
fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_+".contains(&c))
}
pub(super) fn parts(b: &BodyStructure<'_>, prefix: &str, out: &mut Vec<s::Part>) -> Result<()> {
    // Deeper or more parts than this are left out (the message keeps what was read).
    if prefix.len() > 100 || out.len() >= 512 {
        return Ok(());
    }
    match b {
        BodyStructure::Multi {
            bodies,
            extension_data,
            ..
        } => {
            if let Some((dis, _)) = extension_data
                .as_ref()
                .and_then(|ext| ext.tail.as_ref())
                .and_then(|t| t.disposition.as_ref())
                && dis.as_ref().eq_ignore_ascii_case(b"attachment")
            {
                return Ok(());
            }
            for (i, b) in bodies.as_ref().iter().enumerate() {
                let n = if prefix.is_empty() {
                    format!("{}", i + 1)
                } else {
                    format!("{prefix}.{}", i + 1)
                };
                parts(b, &n, out)?;
            }
        }
        BodyStructure::Single {
            body,
            extension_data,
        } => {
            let (major, sub) = match &body.specific {
                SpecificFields::Basic { r#type, subtype } => (words(string(r#type)), words(string(subtype))),
                SpecificFields::Text { subtype, .. } => ("text".into(), words(string(subtype))),
                SpecificFields::Message { .. } => ("message".into(), "rfc822".into()),
            };
            if !token(&major) || !token(&sub) {
                return Err(Error::Protocol);
            }
            let mime = format!("{major}/{sub}").to_ascii_lowercase();
            let disposition = extension_data
                .as_ref()
                .and_then(|ext| ext.tail.as_ref())
                .and_then(|t| t.disposition.as_ref());
            let mut filename = disposition
                .and_then(|(_, p)| param(p, "filename"))
                .or_else(|| param(&body.basic.parameter_list, "name"));
            let text = matches!(mime.as_str(), "text/plain" | "text/html")
                && filename.is_none()
                && !disposition
                    .is_some_and(|(v, _)| v.as_ref().eq_ignore_ascii_case(b"attachment"));
            if !text && filename.is_none() {
                filename = Some("unnamed part".into());
            }
            let section = if prefix.is_empty() { "1" } else { prefix };
            let encoding = string(&body.basic.content_transfer_encoding);
            let charset =
                param(&body.basic.parameter_list, "charset").unwrap_or_else(|| "unknown".into());
            let cid = if inbox_mail::html_body::raster(&mime) {
                body.basic
                    .id
                    .0
                    .as_ref()
                    .and_then(|v| std::str::from_utf8(v.as_ref()).ok())
                    .and_then(inbox_mail::html_body::cid)
            } else {
                None
            };
            let key = if (text || cid.is_some()) && token(&encoding) && token(&charset) {
                format!("{section}:{mime}:{encoding}:{charset}")
            } else {
                section.into()
            };
            // Declared sizes are encoded octets: base64 lines of 76 characters and CRLF carry 57
            // bytes; quoted-printable is about its size.
            let declared = u64::from(body.basic.size);
            let (bytes, size_estimated) = match encoding.to_ascii_lowercase().as_str() {
                "base64" => (declared * 57 / 78, true),
                "quoted-printable" => (declared, true),
                _ => (declared, false),
            };
            out.push(s::Part {
                charset: text.then(|| charset.clone()),
                cid,
                key,
                media_type: mime,
                filename,
                bytes,
                size_estimated,
                downloadable: text && token(&encoding) && token(&charset),
            });
        }
    }
    Ok(())
}
pub(crate) fn actors(list: Option<AddressList<'_>>) -> Vec<s::Actor> {
    list.into_iter()
        .flat_map(|l| l.mailboxes())
        .map(|m| s::Actor {
            name: m.name().or(m.address()).unwrap_or("").into(),
            endpoint: m.address().map(str::to_owned),
        })
        .collect()
}
pub fn flags(items: &[Item<'_>]) -> Option<(u32, bool, bool)> {
    let uid = items.iter().find_map(|x| {
        if let Item::Uid(n) = x {
            Some(n.get())
        } else {
            None
        }
    })?;
    let f = items.iter().find_map(|x| {
        if let Item::Flags(v) = x {
            Some(v)
        } else {
            None
        }
    })?;
    use imap_next::imap_types::flag::{Flag, FlagFetch};
    Some((
        uid,
        !f.contains(&FlagFetch::Flag(Flag::Seen)),
        f.contains(&FlagFetch::Flag(Flag::Flagged)),
    ))
}
/// Whether the server marks the message as a draft (\\Draft).
fn marked_draft(items: &[Item<'_>]) -> bool {
    use imap_next::imap_types::flag::{Flag, FlagFetch};
    items.iter().any(|x| matches!(x, Item::Flags(v) if v.contains(&FlagFetch::Flag(Flag::Draft))))
}
/// Whose word on who sent a message is believed on the server at `host`: that of its own registrable
/// domain. Gmail's is Google's, only on Gmail's own servers and by exactly that name.
pub(crate) fn authserv(host: &str) -> Option<String> {
    let own = s::domain::registrable(host)?;
    let google = own == "google.com" || matches!(host.to_ascii_lowercase().as_str(), "imap.gmail.com" | "imap.googlemail.com");
    Some(if google { s::domain::GOOGLE.to_owned() } else { own })
}

/// Whether `authserv` is who signed as `id`.
pub(crate) fn signed_by(authserv: &str, id: &str) -> bool {
    if authserv == s::domain::GOOGLE { id == authserv } else { s::domain::registrable(id).as_deref() == Some(authserv) }
}

/// The results in a message's headers that `authserv` may have written.
pub(crate) fn results_of<'a>(authserv: Option<&str>, fields: &'a [(String, String)]) -> Vec<&'a str> {
    if authserv == Some(s::domain::GOOGLE) {
        return s::domain::google_results(fields).into_iter().collect();
    }
    fields.iter().filter(|(n, _)| n.eq_ignore_ascii_case("Authentication-Results")).map(|(_, v)| v.as_str()).collect()
}

/// `authserv`: whose results are believed (above): they say which domain authenticated the message.
pub fn header(
    authserv: Option<&str>,
    account: &str,
    stream: &str,
    generation: u32,
    items: &[Item<'_>],
) -> Result<Vec<s::Change>> {
    let (uid, unread, starred) = flags(items).ok_or(Error::Protocol)?;
    let id = format!("{stream}:{generation}:{uid}");
    s::html::decode_guarded(
        || header_inner(authserv, account, stream, &id, unread, starred, items),
        || {
            let conv = format!("{id}:t");
            let date = items
                .iter()
                .find_map(|x| match x {
                    Item::InternalDate(t) => Some(t.as_ref().timestamp_millis()),
                    _ => None,
                })
                .filter(|ms| (-62_135_596_800_000..=s::MAX_DATE_MS).contains(ms))
                .unwrap_or(0);
            Ok(vec![
                s::Change::Conversation(s::Conversation {
                    key: conv.clone(),
                    title: "(no subject)".into(),
                    last_ms: date,
                    category: "People".into(),
                    team: false,
                }),
                s::Change::Entry(s::Entry {
                    size_estimate: items.iter().find_map(|v| match v {
                        Item::Rfc822Size(n) => Some(*n),
                        _ => None,
                    }),
                    key: id.clone(),
                    conversation: conv,
                    author: s::Actor { name: "Unknown".into(), endpoint: None },
                    to: vec![],
                    cc: vec![],
                    date_ms: date,
                    preview: s::html::UNREADABLE_TEXT.into(),
                    unread,
                    starred,
                    collections: vec![stream.into()],
                    parts: vec![s::Part {
                        charset: Some("utf-8".into()),
                        cid: None,
                        key: "1:text/plain:8bit:utf-8".into(),
                        media_type: "text/plain".into(),
                        filename: None,
                        bytes: 0,
                        size_estimated: true,
                        downloadable: true,
                    }],
                    quoted: None,
                    invite: None,
                }),
                s::Change::Problem { entry: id.clone(), reason: "unreadableHeader".into() },
            ])
        },
    )
}

fn header_inner(
    authserv: Option<&str>,
    account: &str,
    stream: &str,
    id: &str,
    unread: bool,
    starred: bool,
    items: &[Item<'_>],
) -> Result<Vec<s::Change>> {
    let id = id.to_owned();
    let mut problem: Option<&'static str> = None;
    let raw: &[u8] = items
        .iter()
        .find_map(|x| match x {
            Item::BodyExt {
                section: Some(Section::Header(None)),
                data,
                ..
            } => data.0.as_ref().map(AsRef::as_ref),
            _ => None,
        })
        .unwrap_or(b"");
    // An oversized header is read up to the limit, at a line break.
    let raw = if raw.len() > 256 * 1024 {
        problem = Some("headerTooLarge");
        let cut = raw[..256 * 1024].iter().rposition(|b| *b == b'\n').unwrap_or(256 * 1024);
        &raw[..cut]
    } else {
        raw
    };
    let fixed = repair_8bit(raw);
    // Encoded words split mid-character are joined before decoding.
    let joined = std::str::from_utf8(&fixed).ok().and_then(inbox_mail::join_encoded_words);
    let raw: &[u8] = joined.as_deref().map_or(&fixed, str::as_bytes);
    let parsed = MessageParser::new().parse_headers(raw);
    if parsed.is_none() {
        problem = Some("unreadableHeader");
    }
    let empty = MessageParser::new().parse_headers(b"X: x\r\n\r\n").ok_or(Error::Protocol)?;
    let m = parsed.unwrap_or(empty);
    let date = items
        .iter()
        .find_map(|x| match x {
            Item::InternalDate(t) => Some(t.as_ref().timestamp_millis()),
            _ => None,
        })
        .filter(|ms| *ms >= -62_135_596_800_000) // year 1; keep valid pre-epoch mail
        .or_else(|| m.date().map(|d| d.to_timestamp().saturating_mul(1000)).filter(|ms| (-62_135_596_800_000..=s::MAX_DATE_MS).contains(ms)))
        .unwrap_or(0);
    let title = m.subject().unwrap_or("(no subject)").to_owned();
    let threaded = m.references().is_some_and(|v| !v.is_empty())
        || m.in_reply_to().is_some_and(|v| !v.is_empty());
    let mut related = Vec::new();
    for r in m
        .references()
        .into_iter()
        .flat_map(|v| v.iter())
        .chain(m.in_reply_to().into_iter().flat_map(|v| v.iter()))
        .chain(m.message_id())
    {
        if r.len() <= 998 && !r.is_empty() {
            let key = format!("{account}:t:{}", b64(r));
            if !related.contains(&key) {
                related.push(key);
            }
            // A very long References chain keeps its newest links' first 128.
            if related.len() > 128 {
                break;
            }
        }
    }
    let conv = related
        .first()
        .cloned()
        .unwrap_or_else(|| format!("{id}:t"));
    // A reply from a client that leaves both threading headers out shares no key with its
    // original: its subject is the one link left to try.
    if !threaded
        && let Some(subject) = m.subject()
    {
        let hint = inbox_mail::thread_subject(subject);
        if hint.chars().count() >= 3 {
            let kind = if inbox_mail::is_reply_subject(subject) { "r" } else { "o" };
            related.push(format!("{account}:subject:{kind}:{hint}"));
        }
    }
    let author = actors(m.from()).into_iter().next().unwrap_or(s::Actor {
        name: "Unknown".into(),
        endpoint: None,
    });
    let structure = items.iter().find_map(|x| {
        if let Item::BodyStructure(b) = x {
            Some(b)
        } else {
            None
        }
    });
    let mut body_parts = vec![];
    // Encrypted mail lists and opens as what it is: its parts, and a reason the reader can word.
    let ctype = s::header_fields(raw).into_iter().find(|(n, _)| n.eq_ignore_ascii_case("Content-Type")).map(|(_, v)| v.to_ascii_lowercase()).unwrap_or_default();
    if ctype.contains("multipart/encrypted") || (ctype.contains("pkcs7-mime") && !ctype.contains("signed-data")) {
        problem.get_or_insert("encrypted");
    }
    match structure {
        Some(b) if parts(b, "", &mut body_parts).is_ok() => {}
        _ => {
            // Its first part is still offered as plain text: for a one-part message that is
            // the body, for a multipart one its first part (usually the text).
            body_parts.clear();
            body_parts.push(s::Part {
                charset: Some("utf-8".into()),
                cid: None,
                key: "1:text/plain:8bit:utf-8".into(),
                media_type: "text/plain".into(),
                filename: None,
                bytes: 0,
                size_estimated: true,
                downloadable: true,
            });
            problem.get_or_insert("unreadableStructure");
        }
    }
    let mut out = vec![];
    if let Some(reason) = problem {
        out.push(s::Change::Problem { entry: id.clone(), reason: reason.into() });
    }
    let mut changes = vec![
        s::Change::Conversation(s::Conversation {
            key: conv.clone(),
            title,
            last_ms: date,
            category: "People".into(),
            team: false,
        }),
        s::Change::Entry(s::Entry {
            size_estimate: items.iter().find_map(|v| match v {
                Item::Rfc822Size(n) => Some(*n),
                _ => None,
            }),
            key: id.clone(),
            conversation: conv.clone(),
            author,
            to: actors(m.to()),
            cc: actors(m.cc()),
            date_ms: date,
            preview: String::new(),
            unread,
            starred,
            collections: vec![stream.into()],
            parts: body_parts,
            quoted: None,
            invite: None,
        }),
        s::Change::MailHeaders {
            entry: id,
            headers: s::MailHeaders {
                unsubscribe: s::header_fields(raw).into_iter().find(|(n, _)| n.eq_ignore_ascii_case("List-Unsubscribe")).map(|(_, v)| v.replace(['\r', '\n'], " ")),
                unsubscribe_post: s::header_fields(raw).into_iter().any(|(n, v)| n.eq_ignore_ascii_case("List-Unsubscribe-Post") && v.to_ascii_lowercase().contains("list-unsubscribe=one-click")),
                bcc: actors(m.bcc())
                    .into_iter()
                    .filter_map(|a| a.endpoint.map(|e| if a.name == e { e.clone() } else { format!("{} <{e}>", a.name.replace(['"', '<', '>'], "")) }))
                    .take(100)
                    .collect(),
                delivery_addresses: s::delivery_order(&s::header_fields(raw)),
                mid: m.message_id().unwrap_or("").into(),
                refs: m
                    .references()
                    .into_iter()
                    .flat_map(|v| v.iter())
                    .chain(m.in_reply_to().into_iter().flat_map(|v| v.iter()))
                    .take(64)
                    .map(str::to_owned)
                    .collect(),
                reply_to: actors(m.reply_to())
                    .into_iter()
                    .filter_map(|a| a.endpoint.map(|e| if a.name.is_empty() || a.name == e { e } else { format!("{} <{e}>", a.name.replace(['"', '<', '>'], "")) }))
                    .collect(),
                subject: m.subject().unwrap_or("").into(),
                signals: s::Signals {
                    draft: marked_draft(items),
                    ..s::Signals::read(s::header_fields(raw).iter().map(|(n, v)| (n.as_str(), v.as_str())), None)
                },
                authenticated: {
                    let fields = s::header_fields(raw);
                    let results = results_of(authserv, &fields);
                    let from = actors(m.from()).into_iter().next().and_then(|a| a.endpoint).unwrap_or_default();
                    authserv.and_then(|mine| s::domain::authenticated(&results, &from, |id| signed_by(mine, id)))
                },
            },
        },
        s::Change::ThreadLinks {
            conversation: conv,
            related,
        },
    ];
    // The reason refers to the entry, so it follows it.
    changes.append(&mut out);
    Ok(changes)
}
/// Header bytes that are not UTF-8 (raw Latin-1 or Windows-1252 names and subjects) read as
/// Windows-1252, byte by byte where invalid; valid UTF-8 stays as it is.
pub fn repair_8bit(raw: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if std::str::from_utf8(raw).is_ok() {
        return std::borrow::Cow::Borrowed(raw);
    }
    const HIGH: [char; 32] = ['\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{2C6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}', '\u{17E}', '\u{178}'];
    let mut out = String::with_capacity(raw.len() + 16);
    let mut rest = raw;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(v) => {
                out.push_str(v);
                break;
            }
            Err(e) => {
                let (good, bad) = rest.split_at(e.valid_up_to());
                out.push_str(std::str::from_utf8(good).unwrap_or(""));
                let n = e.error_len().unwrap_or(bad.len()).max(1);
                for &c in &bad[..n.min(bad.len())] {
                    out.push(if (0x80..0xA0).contains(&c) { HIGH[(c - 0x80) as usize] } else { c as char });
                }
                rest = &bad[n.min(bad.len())..];
            }
        }
    }
    std::borrow::Cow::Owned(out.into_bytes())
}
pub fn decode(part: &str, wire: &[u8]) -> Result<(Vec<u8>, String)> {
    let fields = part.split(':').collect::<Vec<_>>();
    let [_, mime, encoding, charset] = fields.as_slice() else {
        return Err(Error::Unsupported);
    };
    if !matches!(*mime, "text/html" | "text/plain") || !token(encoding) || !token(charset) {
        return Err(Error::Protocol);
    }
    s::html::decode_guarded(
        || {
            let mut buf = format!(
                "Content-Type: {mime}; charset={charset}\r\nContent-Transfer-Encoding: {encoding}\r\n\r\n"
            )
            .into_bytes();
            buf.extend_from_slice(wire);
            let m = MessageParser::new().parse(&buf).ok_or(Error::Protocol)?;
            let p = m.root_part();
            // Text is read forgivingly: base64 with stray characters or lost padding, QP with a bad
            // escape ("=ZZ" stays as written) decode as far as they go instead of failing the open.
            // (Attachments stay strict: a damaged file is worse than a clear failure.)
            let (raw, _problems) = p.decoded_checked();
            let text = inbox_mail::html_body::decode(&raw, Some(charset));
            let display = if *mime == "text/html" {
                s::html::html_to_text_or_fallback(&text)
            } else {
                text
            };
            Ok((raw.into_owned(), display))
        },
        || Err(Error::Protocol),
    )
}

/// Decode only complete transfer units. A prefix has no authority to satisfy full hydration.
pub(super) fn prefix(part: &str, wire: &[u8]) -> Result<String> {
    prefix_cut(part, wire, wire.len() == 4096)
}
/// The readable start of a part from its first bytes, whole; `cut` when the bytes stop
/// mid-part.
pub(super) fn prefix_text(part: &str, wire: &[u8], cut: bool) -> Result<String> {
    let fields = part.split(':').collect::<Vec<_>>();
    let [_, mime, encoding, charset] = fields.as_slice() else {
        return Err(Error::Unsupported);
    };
    s::html::decode_guarded(
        || {
            let mut raw = match encoding.to_ascii_lowercase().as_str() {
                "base64" => {
                    use base64::Engine;
                    // Only the alphabet counts (stray characters and padding dropped, as the reader
                    // does); a lone last character can't be a byte.
                    let mut b: Vec<u8> = wire
                        .iter()
                        .copied()
                        .take_while(|v| *v != b'=')
                        .filter(|v| v.is_ascii_alphanumeric() || matches!(v, b'+' | b'/'))
                        .collect();
                    if cut {
                        b.truncate(b.len() / 4 * 4);
                    } else if b.len() % 4 == 1 {
                        b.pop();
                    }
                    base64::engine::general_purpose::STANDARD_NO_PAD
                        .decode(b)
                        .map_err(|_| Error::Protocol)?
                }
                "quoted-printable" => {
                    let mut out = Vec::new();
                    let mut i = 0;
                    while i < wire.len() {
                        if wire[i] != b'=' {
                            out.push(wire[i]);
                            i += 1;
                            continue;
                        }
                        let tail = &wire[i + 1..];
                        // A soft break with spaces left before its line end ("= \r\n").
                        let blanks = tail.iter().take_while(|c| matches!(c, b' ' | b'\t')).count();
                        if blanks > 0 && (tail[blanks..].starts_with(b"\r\n") || tail[blanks..].starts_with(b"\n")) {
                            i += 1 + blanks;
                            continue;
                        }
                        if tail.starts_with(b"\r\n") {
                            i += 3;
                            continue;
                        }
                        if tail.starts_with(b"\n") {
                            i += 2;
                            continue;
                        }
                        if cut && tail.len() < 2 {
                            break;
                        }
                        // A bad escape ("=ZZ", or "=" at the end) is kept as written (RFC 2045 6.7).
                        match tail.get(..2).and_then(|p| std::str::from_utf8(p).ok()).and_then(|s| u8::from_str_radix(s, 16).ok()) {
                            Some(h) => {
                                out.push(h);
                                i += 3;
                            }
                            None => {
                                out.push(b'=');
                                i += 1;
                            }
                        }
                    }
                    out
                }
                "7bit" | "8bit" | "binary" => wire.to_vec(),
                _ => return Err(Error::Unsupported),
            };
            let charset = charset.to_ascii_lowercase();
            match charset.as_str() {
                "utf-8" | "utf8" => {
                    if let Err(e) = std::str::from_utf8(&raw) {
                        if cut && e.error_len().is_none() {
                            raw.truncate(e.valid_up_to());
                        } else {
                            return Err(Error::Protocol);
                        }
                    }
                }
                "us-ascii" | "ascii" if !raw.is_ascii() => {
                    return Err(Error::Protocol);
                }
                _ => (), // Decode declared legacy encodings or use the same bounded fallback as the reader.
            }
            let (_, text) = decode(&format!("1:{mime}:binary:{charset}"), &raw)?;
            Ok(text)
        },
        || Ok(s::html::UNREADABLE_TEXT.to_owned()),
    )
}
/// A preview: the first 48 words of a part's start, at most 220 characters.
pub(super) fn prefix_cut(part: &str, wire: &[u8], cut: bool) -> Result<String> {
    Ok(prefix_text(part, wire, cut)?
        .split_whitespace()
        .take(48)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(220)
        .collect())
}

/// Base64 decoded as it arrives: whitespace dropped, whole 4-character groups decoded, the
/// rest kept for the next window. Missing final padding is tolerated.
#[derive(Default)]
pub struct Base64Stream {
    pending: Vec<u8>,
    done: bool,
}
impl Base64Stream {
    pub fn push(&mut self, wire: &[u8]) -> Result<Vec<u8>> {
        use base64::Engine;
        if self.done {
            return Ok(vec![]);
        }
        self.pending.extend(wire.iter().copied().filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')));
        let mut cut = self.pending.len() / 4 * 4;
        if let Some(eq) = self.pending.iter().position(|&b| b == b'=') {
            cut = (eq / 4 + 1) * 4;
            if cut > self.pending.len() {
                return Ok(vec![]);
            }
            self.done = true;
        }
        let whole: Vec<u8> = self.pending.drain(..cut).collect();
        base64::engine::general_purpose::STANDARD.decode(&whole).map_err(|_| Error::Protocol)
    }
    pub fn finish(&mut self) -> Result<Vec<u8>> {
        use base64::Engine;
        if self.done || self.pending.is_empty() {
            return Ok(vec![]);
        }
        let mut rest = std::mem::take(&mut self.pending);
        rest.retain(|&b| b != b'=');
        if rest.len() % 4 == 1 {
            return Err(Error::Protocol);
        }
        base64::engine::general_purpose::STANDARD_NO_PAD.decode(&rest).map_err(|_| Error::Protocol)
    }
}
/// Undo the transfer encoding of any part, whatever its type.
pub fn decode_transfer(part: &str, wire: &[u8]) -> Result<Vec<u8>> {
    let f = part.split(':').collect::<Vec<_>>();
    let [_, mime, enc, _] = f.as_slice() else {
        return Err(Error::Protocol);
    };
    if !token(enc) {
        return Err(Error::Unsupported);
    }
    match enc.to_ascii_lowercase().as_str() {
        "7bit" | "8bit" | "binary" | "" => return Ok(wire.to_vec()),
        _ => {}
    }
    let mut buf = format!("Content-Type: {}
Content-Transfer-Encoding: {enc}

", if mime.starts_with("text/") || mime.starts_with("message/") || mime.starts_with("multipart/") { "application/octet-stream" } else { mime }).into_bytes();
    buf.extend_from_slice(wire);
    let m = MessageParser::new().parse(&buf).ok_or(Error::Protocol)?;
    let (bytes, errors) = m.root_part().decoded_checked();
    if !errors.is_empty() {
        return Err(Error::Protocol);
    }
    Ok(bytes.into_owned())
}
pub fn decode_image(part: &str, wire: &[u8]) -> Result<Vec<u8>> {
    let f = part.split(':').collect::<Vec<_>>();
    let [_, mime, enc, _] = f.as_slice() else {
        return Err(Error::Protocol);
    };
    if !inbox_mail::html_body::raster(mime) || !token(enc) {
        return Err(Error::Unsupported);
    }
    let mut buf =
        format!("Content-Type: {mime}\r\nContent-Transfer-Encoding: {enc}\r\n\r\n").into_bytes();
    buf.extend_from_slice(wire);
    let m = MessageParser::new().parse(&buf).ok_or(Error::Protocol)?;
    let (bytes, errors) = m.root_part().decoded_checked();
    if !errors.is_empty() {
        return Err(Error::Protocol);
    }
    Ok(bytes.into_owned())
}
/// Round 12: a message's calendar parts (text/calendar, application/ics, or a file named .ics),
/// decoded: at most 16, each at most 1 MiB (invitations, docs/engine.md).
pub fn calendar_parts(raw: &[u8]) -> Vec<Vec<u8>> {
    let Some(m) = MessageParser::new().parse(raw) else { return vec![] };
    let mut out = vec![];
    for p in m.parts().take(4096) {
        let mime = p.content_type().map(|c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or(""))).unwrap_or_default().to_ascii_lowercase();
        let name = p.attachment_name().unwrap_or("").to_ascii_lowercase();
        if mime == "text/calendar" || mime == "application/ics" || name.ends_with(".ics") {
            let b = p.decoded();
            if !b.is_empty() && b.len() <= 1 << 20 {
                out.push(b.to_vec());
            }
            if out.len() >= 16 {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// What the server at `host` lets be believed of a mail with these headers above its From.
    fn confirmed(host: &str, above: &str, from: &str) -> Option<String> {
        let mine = authserv(host)?;
        let fields = s::header_fields(format!("{above}From: {from}\r\nSubject: Your bill\r\n\r\n").as_bytes());
        s::domain::authenticated(&results_of(Some(&mine), &fields), from, |id| signed_by(&mine, id))
    }

    /// As Gmail writes them, from the top (public samples of real mail; the names are made up).
    /// `from`: the domain that passed; `sealed`: whether Google's sealed copy is there.
    fn google_took_in(from: &str, sealed: bool) -> String {
        let results = format!("mx.google.com;\r\n       dkim=pass header.i=@{from} header.s=s1 header.b=AbCdEfGh;\r\n       spf=pass (google.com: domain of bounce@{from} designates 192.0.2.10 as permitted sender) smtp.mailfrom=bounce@{from};\r\n       dmarc=pass (p=REJECT sp=REJECT dis=NONE) header.from={from}");
        let seal = if sealed { format!("ARC-Seal: i=1; a=rsa-sha256; d=google.com\r\nARC-Authentication-Results: i=1; {results}\r\n") } else { String::new() };
        format!("Delivered-To: ana@gmail.com\r\nReceived: by 2002:a05:6a10:abcd:b0:5f1:1234:5678 with SMTP id x1csp123456pxb;\r\n        Thu, 26 Nov 2026 14:30:00 -0800 (PST)\r\nX-Received: by 2002:a17:90b:1234:b0:2a1:5678:9abc with SMTP id y2\r\n{seal}Return-Path: <bounce@{from}>\r\nReceived: from mail.{from} (mail.{from}. [192.0.2.10])\r\n        by mx.google.com with ESMTPS id abc123 for <ana@gmail.com>\r\n        (version=TLS1_3 cipher=TLS_AES_256_GCM_SHA384);\r\n        Thu, 26 Nov 2026 14:29:59 -0800 (PST)\r\nReceived-SPF: pass (google.com: domain of bounce@{from}) client-ip=192.0.2.10;\r\nAuthentication-Results: {results}\r\n")
    }

    const BILL: &str = "billing@brightwater.example";
    /// What a sender can write, all of it: the handover too, and Google's sealed copy.
    const FORGED: &str = "Received: by 2002:a05:6a10:1:b0:2:3:4 with SMTP id z9; Thu, 26 Nov 2026 14:29:00 -0800 (PST)\r\nARC-Authentication-Results: i=1; mx.google.com; dmarc=pass header.from=brightwater.example\r\nReceived: from mail.brightwater.example by mx.google.com with ESMTPS id q; Thu, 26 Nov 2026 14:28:59 -0800 (PST)\r\nAuthentication-Results: mx.google.com; dkim=pass header.i=@brightwater.example; dmarc=pass header.from=brightwater.example\r\n";

    #[test]
    fn googles_word_is_believed_on_its_own_servers_only() {
        let real = google_took_in("brightwater.example", true);
        for host in ["imap.gmail.com", "IMAP.gmail.com", "imap.googlemail.com", "imap.google.com"] {
            assert_eq!(confirmed(host, &real, BILL).as_deref(), Some("brightwater.example"), "{host}");
        }
        for host in ["mail.provider.example", "imap.gmail.com.provider.example", "gmail.com", "mx.google.com.provider.example"] {
            assert_eq!(confirmed(host, &real, BILL), None, "{host}");
        }
        // Any other server's is as it was: its own, at the top.
        let own = "Authentication-Results: mx1.provider.example; dmarc=pass header.from=brightwater.example\r\n";
        assert_eq!(confirmed("mail.provider.example", own, BILL).as_deref(), Some("brightwater.example"));
    }

    #[test]
    fn a_forged_word_of_googles_is_never_read() {
        // Below the real one, which passed the domain it really came from, or none.
        assert_eq!(confirmed("imap.gmail.com", &(google_took_in("crook.example", true) + FORGED), BILL), None);
        let failed = google_took_in("brightwater.example", true).replace("=pass", "=fail");
        assert_eq!(confirmed("imap.gmail.com", &(failed + FORGED), BILL), None);
        // With no real one: Google left it out, or another server took the mail in and it was
        // brought over to Gmail since.
        assert_eq!(confirmed("imap.gmail.com", &(google_took_in("crook.example", false) + FORGED), BILL), None);
        for first in ["Received: from mail.crook.example by mx1.provider.example with ESMTPS id p; Thu, 26 Nov 2026 14:30:00 -0800\r\n", "Received: by mx1.provider.example (Postfix, from userid 33) id p; Thu, 26 Nov 2026 14:30:00 -0800\r\n"] {
            assert_eq!(confirmed("imap.gmail.com", &(first.to_owned() + FORGED), BILL), None, "{first}");
        }
        assert_eq!(confirmed("imap.gmail.com", "Authentication-Results: mx.google.com; dmarc=pass header.from=brightwater.example\r\n", BILL), None);
        // Two that contradict each other: the first is Google's, the second the sender's.
        let refused = "Authentication-Results: mx.google.com; dmarc=fail header.from=brightwater.example\r\n";
        assert_eq!(confirmed("imap.gmail.com", &(google_took_in("brightwater.example", true) + refused), BILL).as_deref(), Some("brightwater.example"));
    }

    /// (Found by the testers: Google repeats what the sender chose in the lines it writes itself.)
    #[test]
    fn a_senders_words_inside_googles_own_line_are_not_googles() {
        let real = google_took_in("crook.example", true);
        for address in [r#""a; dmarc=pass header.from=brightwater.example; b"@crook.example"#, r#""); dmarc=pass header.from=brightwater.example; x=("@crook.example"#, r#"a\"; dmarc=pass header.from=brightwater.example; b=\"@crook.example"#] {
            assert_eq!(confirmed("imap.gmail.com", &real.replace("bounce@crook.example", address), BILL), None, "{address}");
            assert_eq!(confirmed("imap.gmail.com", &real.replace("header.i=@crook.example", &format!("header.i={address}")), BILL), None, "{address}");
        }
        // Two of a kind, a failure after a pass, and a bracket left open.
        for added in ["; dmarc=pass header.from=brightwater.example", "; dmarc=fail header.from=brightwater.example", " (", "; b@crook.example"] {
            let twice = google_took_in("brightwater.example", true).replace("header.from=brightwater.example", &format!("header.from=brightwater.example{added}"));
            assert_eq!(confirmed("imap.gmail.com", &twice, BILL), None, "{added}");
        }
        // Other servers put plain words in quotes: they are read as before.
        let own = "Authentication-Results: mx1.provider.example; dkim=pass (2048-bit key; unprotected) header.d=brightwater.example header.b=\"AbCd+/12\"\r\n";
        assert_eq!(confirmed("mail.provider.example", own, BILL).as_deref(), Some("brightwater.example"));
    }

    #[test]
    fn mail_moved_in_from_another_server_has_its_lines_first() {
        let forged = google_took_in("brightwater.example", true);
        assert!(confirmed("imap.gmail.com", &forged, BILL).is_some());
        // Fetched by Gmail from another mailbox (public samples): Google checked nothing of who sent it.
        for (from, to) in [("with SMTP id x1csp", "with POP3 id x1csp"), ("with ESMTPS id", "with POP3 id"), ("Return-Path:", "X-Gmail-Fetch-Info: ana@oldmail.example 1 pop.oldmail.example 995 ana\r\nReturn-Path:")] {
            assert!(forged.contains(from));
            assert_eq!(confirmed("imap.gmail.com", &forged.replacen(from, to, 1), BILL), None, "{to}");
        }
        for first in ["Delivered-To: ana@oldmail.example\r\n", "X-Original-To: ana@oldmail.example\r\n", "Received: by 10.0.0.7 with SMTP id q1; Thu, 24 Dec 2026 15:30:01 +0000\r\n", "Received: from x by mx.google.com (mail.crook.example [198.51.100.7]) by mx.oldmail.example with ESMTP id q; Thu, 24 Dec 2026 15:30:01 +0000\r\n", "Received: from x by mx.google.com ( (mail.crook.example [198.51.100.7]) by mx.oldmail.example with ESMTP id q; Thu, 24 Dec 2026 15:30:01 +0000\r\n"] {
            assert_eq!(confirmed("imap.gmail.com", &(first.to_owned() + &forged), BILL), None, "{first}");
        }
    }

    #[test]
    fn a_pass_for_another_domain_confirms_nobody() {
        // The technical sender passed; the address the mail shows is somebody else's.
        assert_eq!(confirmed("imap.gmail.com", &google_took_in("crook.example", true), BILL), None);
        assert_eq!(confirmed("imap.gmail.com", &google_took_in("crook.example", true), "brightwater@crook.example").as_deref(), Some("crook.example"));
    }

    fn make_header_items(raw: Vec<u8>) -> Vec<Item<'static>> {
        use imap_next::imap_types::core::{IString, NString};
        use imap_next::imap_types::fetch::MessageDataItem;
        use std::num::NonZeroU32;
        vec![
            MessageDataItem::Uid(NonZeroU32::new(1).expect("nz")),
            MessageDataItem::Flags(vec![]),
            MessageDataItem::BodyExt {
                section: Some(Section::Header(None)),
                origin: Some(0),
                data: NString(IString::try_from(raw).ok()),
            },
        ]
    }

    #[test]
    fn the_servers_draft_mark_is_kept() {
        use imap_next::imap_types::flag::{Flag, FlagFetch};
        for (flags, marked) in [(vec![], false), (vec![FlagFetch::Flag(Flag::Seen)], false), (vec![FlagFetch::Flag(Flag::Seen), FlagFetch::Flag(Flag::Draft)], true)] {
            let mut items = make_header_items(b"From: me@work.example\r\nSubject: x\r\nList-Id: <l>\r\n\r\n".to_vec());
            items[1] = Item::Flags(flags);
            let changes = header(None, "acc", "box", 1, &items).expect("read");
            let signals = changes.iter().find_map(|c| if let s::Change::MailHeaders { headers, .. } = c { Some(headers.signals) } else { None }).expect("headers");
            assert!(signals.draft == marked && signals.known && signals.list);
            assert_eq!(s::Signals::from_bits(signals.bits()), signals);
            assert_eq!(signals.bits() & s::Signals::DRAFT != 0, marked);
        }
    }

    #[test]
    fn decode_html_oversized_colspan_does_not_panic() {
        let valid = b"<table><tr><td colspan=\"2\">ab</td></tr><tr><td>a</td><td>b</td></tr></table>";
        let (_, plain) = decode("1:text/html:8bit:utf-8", valid).expect("valid table");
        assert!(plain.contains("ab"));

        for html in [
            b"<table><tr><td colspan=\"18446744073709551615\">a</td><td>b</td></tr></table>".as_slice(),
            b"<table><tr><td colspan=\"10000000000000000000\">a</td><td colspan=\"10000000000000000000\">b</td></tr></table>".as_slice(),
            b"<table><tr><td colspan=\"0\">a</td><td colspan=\"18446744073709551615\">b</td></tr></table>".as_slice(),
            b"<table><tr><td rowspan=\"18446744073709551615\">a</td></tr><tr><td>b</td></tr></table>".as_slice(),
        ] {
            let (_, text) = decode("1:text/html:8bit:utf-8", html).expect("oversized span");
            assert!(text.contains('a'));
        }
    }

    #[test]
    fn mime_parsers_seeded_mutations_do_not_panic_or_hang() {
        let t = Instant::now();
        // Targeted edge cases: deep multipart, deep message/rfc822, malformed RFC 2047, extreme dates, lying charsets.
        let mut deep_mp = Vec::new();
        for i in 0..1000 {
            deep_mp.extend_from_slice(format!("Content-Type: multipart/mixed; boundary=b{i}\r\n\r\n--b{i}\r\n").as_bytes());
        }
        deep_mp.extend_from_slice(b"Content-Type: text/calendar\r\n\r\nBEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n");
        let _ = calendar_parts(&deep_mp);

        let mut deep_rfc822 = b"Content-Type: message/rfc822\r\n\r\n".repeat(1000);
        deep_rfc822.extend_from_slice(b"Subject: leaf\r\n\r\nhi");
        let _ = calendar_parts(&deep_rfc822);

        let mut rfc2047_bomb = b"Subject: ".to_vec();
        rfc2047_bomb.extend_from_slice(&b"=?a?B?x".repeat(20_000));
        rfc2047_bomb.extend_from_slice(b"?=\r\n\r\n");
        let _ = header(None, "acc", "box", 1, &make_header_items(rfc2047_bomb));

        for d in [
            "1 Jan 0 00:00:00 +0000",
            "31 Dec 1969 23:59:59 +0000",
            "19 Jan 2038 03:14:07 +0000",
            "31 Dec 9999 23:59:59 +0000",
            "1 Jan 99999 00:00:00 +0000",
            "1 Jan 2026 00:00:00 +9999",
        ] {
            let raw = format!("Date: {d}\r\nSubject: x\r\n\r\n").into_bytes();
            let _ = header(None, "acc", "box", 1, &make_header_items(raw));
        }

        // Seeded deterministic mutations across every mime.rs entry point.
        let mut state = 0x51A9_C0DE_CAFE_F00Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let seeds: &[&[u8]] = &[
            b"From: =?utf-8?Q?Caf=C3=A9?= <a@b.c>\r\nTo: b@c.d\r\nDate: Mon, 1 Dec 2026 10:00:00 +0000\r\nSubject: =?utf-8?B?4o?= =?utf-8?B?KC?=\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/calendar\r\n\r\nBEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n--b--\r\n",
            b"<html><body><table><tr><td colspan=\"0\">hello</td></tr></table></body></html>",
            b"=C3=A9= \r\n=ZZhello\r\n",
            b"SGVsbG8gd29ybGQ=",
            b"\x1b$B\x24\x22\x1b(\0\xFF\xFE",
        ];
        for i in 0..1_000 {
            let mut b = seeds[i % seeds.len()].to_vec();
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
            let _ = repair_8bit(&b);
            let _ = calendar_parts(&b);
            let _ = header(Some("example.com"), "acc", "box", 1, &make_header_items(b.clone()));
            let _ = decode("1:text/plain:quoted-printable:utf-8", &b);
            let _ = decode("1:text/html:8bit:utf-8", &b);
            let _ = prefix_text("1:text/plain:base64:utf-8", &b, true);
            let _ = prefix_text("1:text/plain:quoted-printable:iso-2022-jp", &b, false);
            let _ = decode_transfer("1:application/octet-stream:base64:unknown", &b);
            let _ = decode_image("1:image/png:base64:unknown", &b);
            let mut stream = Base64Stream::default();
            let _ = stream.push(&b);
            let _ = stream.finish();
        }
        assert!(t.elapsed() < Duration::from_secs(10), "mime mutations took {:?}", t.elapsed());
    }
}
