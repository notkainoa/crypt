//! Local compose values and the immutable plain-text RFC 5322 submission.
pub mod facts;
pub mod html_body;
pub mod invite;
pub mod links;
pub mod trackers;
pub mod markup;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use lettre::{
    Message,
    message::{
        Body, Mailbox, MultiPart, SinglePart,
        header::{ContentDisposition, ContentTransferEncoding, ContentType, HeaderName, HeaderValue},
    },
};
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    New,
    Reply,
    ReplyAll,
    Forward,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fields {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
}
/// Where a draft is saved (round 8), as the engine says on every Draft it answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DraftServer {
    /// Only on this Mac: never wanted on the server (empty, a demo account), or not yet.
    #[default]
    Local,
    /// A newer revision waits for a quiet moment (about 10 s) or FlushDraft.
    Pending,
    Saving,
    /// The account has this revision, since `at_ms`. "Saved" only when `revision` is the
    /// draft's own.
    Saved { revision: i64, at_ms: i64 },
    /// Not reached: "offline", "unavailable", "rateLimited"…; tried again at `next_try_ms`.
    Waiting { reason: String, next_try_ms: Option<i64> },
    /// Never saved there: "readOnly" (changes aren't allowed), "server" (it can't keep
    /// drafts: no Drafts folder, no UIDPLUS), "tooLarge" (over Gmail's simple upload).
    Off { why: String },
    /// Changed elsewhere since the last save (the phone, the web): not overwritten; both
    /// exist ("This draft was changed elsewhere": ResolveDraft keeps this one).
    Conflict { remote_at_ms: i64 },
    /// Deleted elsewhere; it is still here.
    DeletedElsewhere,
    /// Sent elsewhere: the local draft is gone (answered once, with the last revision).
    SentElsewhere,
}
/// Identifies a local developer delivery check on the frozen message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DraftAction {
    /// Generated only by the explicit local delivery-check command.
    DeliveryDiagnostic,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<DraftAction>,
    /// Where it is saved: set by the engine on each answer, never stored with the draft.
    #[serde(skip)]
    pub server: DraftServer,
    /// On a conflict (round 11): the other version's message on the account, set by the
    /// engine with `server`, never stored.
    #[serde(skip)]
    pub other_version: Option<String>,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub from: Option<String>,
    pub id: String,
    pub account: String,
    pub revision: i64,
    pub mode: Mode,
    pub fields: Fields,
    pub thread: Option<String>,
    pub parent_id: Option<String>,
    pub refs: Vec<String>,
    /// Files the message carries, in order: copies the engine holds (see AttachFile).
    #[serde(default)]
    pub attachments: Vec<DraftAttachment>,
    /// It, or the draft its words come from, was sent from elsewhere: the message that went, or "" where that
    /// isn't known. Kept with the draft for as long as there is one, and Send asks first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub went: Option<String>,
}
/// A file on a draft. The bytes are the engine's own copy (content-addressed by `blob`), taken
/// when the file was attached, so moving or editing the original later changes nothing sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAttachment {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// The copy's name in the profile's outgoing-blobs folder; empty while a forwarded part is
    /// still being fetched.
    pub blob: String,
    /// The copy's SHA-256 (hex), checked before it is sent; empty for copies taken before it
    /// was kept (round 5), which are checked by size only.
    #[serde(default)]
    pub sha256: String,
    /// When the copy was taken (UTC ms): "the copy attached is from 21:40".
    pub taken_ms: i64,
    pub state: AttachState,
    /// A forwarded message's part this came from (message ID, part), if any.
    #[serde(default)]
    pub source: Option<(String, String)>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttachState {
    Ready,
    Fetching { received: u64, total: Option<u64> },
    Failed { reason: String },
}
pub struct Origin {
    /// When the answered message was sent (UTC ms), for the quote's first line.
    pub date_ms: Option<i64>,
    pub delivery_addresses: Vec<String>,
    pub thread: String,
    pub mid: String,
    pub refs: Vec<String>,
    pub reply_to: Vec<String>,
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub text: String,
}
pub fn bare_id(value: &str) -> Option<&str> {
    let id = value.trim();
    let id = id
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(id);
    (id.len() <= 254
        && id.contains('@')
        && id
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b'"' | b'\\')))
    .then_some(id)
}
/// The address in "Name <a@b>" or "a@b", lowercased; None when it is not an address.
/// Round 12: the address of this account a message arrived at, for From in a reply and for the
/// reader: an address of the account's other than its primary among the delivery headers (the
/// alias it was delivered to, Delivered-To from the earliest hop, or forwarded from), else the
/// primary when Gmail delivered to it and it is in To or Cc, else the first of the account's
/// addresses in To, then Cc, else any of them among the delivery headers. None: none of them.
pub fn arrived_at(own: &[String], primary: Option<&str>, delivery: &[String], to: &[String], cc: &[String]) -> Option<String> {
    let mine = |v: &str| owned_as(own, &email_of(v)?);
    let primary = primary.and_then(email_of);
    let is_primary = |e: &str| primary.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(e));
    if let Some(e) = delivery.iter().filter_map(|v| mine(v)).find(|e| !is_primary(e)) {
        return Some(e);
    }
    let named = |e: &str| to.iter().chain(cc).filter_map(|v| mine(v)).any(|x| x.eq_ignore_ascii_case(e));
    if let Some(e) = delivery.iter().filter_map(|v| mine(v)).find(|e| is_primary(e) && named(e)) {
        return Some(e);
    }
    to.iter().chain(cc).filter_map(|v| mine(v)).next().or_else(|| delivery.iter().filter_map(|v| mine(v)).next())
}
pub fn email_of(v: &str) -> Option<String> {
    if let Some(m) = mailbox_of(v) {
        return Some(m.email.to_string().to_ascii_lowercase());
    }
    let bare = v.trim().trim_start_matches('<').trim_end_matches('>').trim();
    (bare.contains('@') && !bare.contains(char::is_whitespace)).then(|| bare.to_ascii_lowercase())
}
/// The mailbox in "Name <a@b>" or "a@b": what lettre reads, else the last angle-bracketed
/// address and the name before it read whole, so a stored name with structure lettre's parser
/// wants quoted ("Doe, Jo <jo@x.example>") is one mailbox and not none. A header written from
/// this keeps the name, quoted or encoded as lettre writes it.
fn mailbox_of(v: &str) -> Option<Mailbox> {
    let v = v.trim();
    // Two addresses apart at a comma, semicolon or line end are not one mailbox: taking the
    // last would send to it and quietly drop the rest ("a@x.example, Bob <b@y.example>",
    // pasted or from an agent). A name with an at sign but no separator is still one
    // ("jo@home <jo@x.example>"). Quotes and angle brackets keep their commas.
    if address_pieces(v) > 1 {
        return None;
    }
    if let Ok(m) = v.parse::<Mailbox>() {
        return Some(m);
    }
    let open = v.rfind('<')?;
    let close = open + 1 + v[open + 1..].find('>')?;
    let (name, address) = (v[..open].trim(), &v[open + 1..close]);
    if v[..open].contains('<') || !v[close + 1..].trim().is_empty() || address.contains(char::is_whitespace) {
        return None;
    }
    let name = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')).unwrap_or(name);
    Some(Mailbox::new((!name.is_empty()).then(|| name.to_owned()), address.parse().ok()?))
}
/// How many of an address field's top-level pieces (at commas, semicolons and line ends outside
/// quotes and angle brackets) are addresses themselves.
fn address_pieces(v: &str) -> usize {
    let (mut n, mut start, mut quoted, mut angle, mut esc) = (0usize, 0usize, false, 0i32, false);
    for (i, c) in v.char_indices() {
        if std::mem::take(&mut esc) {
            continue;
        }
        match c {
            '\\' if quoted => esc = true,
            '"' => quoted = !quoted,
            '<' if !quoted => angle += 1,
            '>' if !quoted => angle = (angle - 1).max(0),
            ',' | ';' | '\n' | '\r' if !quoted && angle == 0 => {
                n += usize::from(is_address(v[start..i].trim()));
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    n + usize::from(is_address(v[start..].trim()))
}
/// Whether a piece of a name is itself an address: a bare one, or "Name <a@b>".
fn is_address(part: &str) -> bool {
    let part = part.trim().trim_matches('"').trim();
    if part.parse::<lettre::Address>().is_ok() {
        return true;
    }
    let Some(open) = part.rfind('<') else { return false };
    let Some(close) = part[open + 1..].find('>').map(|i| open + 1 + i) else { return false };
    part[open + 1..close].trim().parse::<lettre::Address>().is_ok()
}
/// The address in the last angle brackets of `v`, whatever its name reads like.
fn last_bracketed(v: &str) -> Option<String> {
    let v = v.trim();
    let open = v.rfind('<')?;
    let close = open + 1 + v[open + 1..].find('>')?;
    v[open + 1..close].trim().parse::<lettre::Address>().ok().map(|a| a.to_string().to_ascii_lowercase())
}
/// One recipient per address across To, Cc and Bcc (To first, then Cc, then Bcc), keeping the
/// form with a name ("Alex Kim <alex@…>" over "alex@…") in the first place it appeared.
pub fn normalize_recipients(f: &mut Fields) {
    let mut seen: Vec<(String, usize, usize)> = vec![];
    let mut lists = [std::mem::take(&mut f.to), std::mem::take(&mut f.cc), std::mem::take(&mut f.bcc)];
    let mut out: [Vec<String>; 3] = [vec![], vec![], vec![]];
    for (n, list) in lists.iter_mut().enumerate() {
        for v in list.drain(..) {
            let key = email_of(&v).unwrap_or_else(|| v.trim().to_lowercase());
            match seen.iter().find(|(k, _, _)| *k == key) {
                Some(&(_, l, i)) => {
                    if !out[l][i].contains('<') && v.contains('<') {
                        out[l][i] = v;
                    }
                }
                None => {
                    seen.push((key, n, out[n].len()));
                    out[n].push(v);
                }
            }
        }
    }
    let [to, cc, bcc] = out;
    (f.to, f.cc, f.bcc) = (to, cc, bcc);
}
/// RFC 5322 date in a given offset: "Wed, 25 Nov 2026 22:30:03 -0500".
pub fn rfc5322_date(ms: i64, offset_s: i32) -> String {
    let t = ms.div_euclid(1000) + i64::from(offset_s);
    let (days, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(m - 1) as usize];
    let sign = if offset_s < 0 { '-' } else { '+' };
    let off = offset_s.unsigned_abs() / 60;
    format!("{wd}, {d} {mon} {y} {:02}:{:02}:{:02} {sign}{:02}{:02}", secs / 3600, secs / 60 % 60, secs % 60, off / 60, off % 60)
}
/// "Re: " or "Fwd: " in front unless the subject already starts with it (any case); other
/// languages' prefixes are the sender's and stay ("AW: Termin" becomes "Re: AW: Termin").
pub fn prefixed(subject: &str, mode: Mode) -> String {
    let s = subject.trim_start();
    let lower = s.to_lowercase();
    match mode {
        Mode::Reply | Mode::ReplyAll if !lower.starts_with("re:") => format!("Re: {s}"),
        Mode::Forward if !lower.starts_with("fwd:") && !lower.starts_with("fw:") => format!("Fwd: {s}"),
        _ => s.to_string(),
    }
}
/// Reply prefixes, as mail clients write them in their languages ("Re:", "AW:", "SV:", "回复:").
const REPLY_PREFIXES: [&str; 13] = ["re", "aw", "sv", "vs", "antw", "odp", "res", "ynt", "atb", "rif", "回复", "答复", "回覆"];
/// Forward prefixes ("Fwd:", "WG:", "TR:", "RV:", "Enc:").
const FORWARD_PREFIXES: [&str; 6] = ["fwd", "fw", "wg", "tr", "rv", "enc"];
/// The prefix at the start of `s` and what follows it: a word from `words`, then an optional
/// count ("[2]", "(2)", "^2"), then ":" or "："; the rest is trimmed at its start.
fn strip_prefix<'a>(s: &'a str, words: &[&str]) -> Option<&'a str> {
    for w in words {
        // The words are lowercase ASCII or have no case, so this compares them in any case.
        if !s.get(..w.len()).is_some_and(|h| h.eq_ignore_ascii_case(w)) {
            continue;
        }
        let mut at = w.len();
        let tail = &s[at..];
        let count = tail.strip_prefix('[').and_then(|r| r.split_once(']')).or_else(|| tail.strip_prefix('(').and_then(|r| r.split_once(')'))).filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if let Some((_, after)) = count {
            at = s.len() - after.len();
        }
        let tail = &s[at..];
        if let Some(after) = tail.strip_prefix(':').or_else(|| tail.strip_prefix('：')) {
            return Some(after.trim_start());
        }
    }
    None
}
/// Whether a subject says it answers an earlier message: it starts with a reply prefix ("Re:",
/// "AW:", "SV:", "回复:", "Re[2]:").
pub fn is_reply_subject(subject: &str) -> bool {
    strip_prefix(subject.trim_start(), &REPLY_PREFIXES).is_some()
}
/// A subject as a reply without References or In-Reply-To is matched to its conversation by:
/// every leading reply and forward prefix taken off, runs of white space made one space,
/// lowercased. Empty when nothing is left.
pub fn thread_subject(subject: &str) -> String {
    let all: Vec<&str> = REPLY_PREFIXES.iter().chain(FORWARD_PREFIXES.iter()).copied().collect();
    let mut s = subject.trim();
    while let Some(rest) = strip_prefix(s, &all) {
        s = rest;
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}
/// `own`: every address that is the person's on this account (its address and sign-in, every
/// send-as identity); the answered message's delivery addresses count too.
/// Whether an address is one of the person's own, also with a tag ("ana+shop@x.example" for
/// ana@x.example).
fn owns(own: &[String], e: &str) -> bool {
    owned_as(own, e).is_some()
}
/// Which of the person's own addresses `e` is: the very one, else the one it is with a tag.
pub fn owned_as(own: &[String], e: &str) -> Option<String> {
    let e = e.to_ascii_lowercase();
    let mine = |e: &str| own.iter().filter_map(|v| email_of(v)).find(|o| o == e);
    mine(&e).or_else(|| mine(&untagged(&e)?))
}
/// "ana@x.example" for "ana+shop@x.example"; None without a tag.
fn untagged(e: &str) -> Option<String> {
    let (local, domain) = e.split_once('@')?;
    local.split_once('+').filter(|(name, _)| !name.is_empty()).map(|(name, _)| format!("{name}@{domain}"))
}
/// A bare, whole address and nothing else ("ana@x.example"): what a person types as one of theirs.
pub fn plain_address(v: &str) -> bool {
    let whole = v.split_once('@').is_some_and(|(l, r)| !l.is_empty() && r.contains('.') && !r.contains('@') && !r.starts_with('.') && !r.ends_with('.'));
    whole && v.len() <= 1024 && !v.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | ',' | ';' | ':' | '"' | '(' | ')' | '[' | ']' | '\\')) && email_of(v).is_some_and(|e| e == v.to_ascii_lowercase())
}
/// The person's addresses a reply may go from, the likeliest first. Mail they sent themselves goes on
/// from the address it went from; any other is answered from the one it arrived at.
pub fn answer_from(own: &[String], primary: Option<&str>, o: &Origin) -> Vec<String> {
    let sent = email_of(&o.from).filter(|f| owns(own, f) && o.to.iter().chain(&o.cc).filter_map(|v| email_of(v)).any(|v| !owns(own, &v)));
    sent.into_iter()
        .chain(arrived_at(own, primary, &o.delivery_addresses, &o.to, &o.cc))
        .chain(o.to.iter().chain(&o.cc).chain(&o.delivery_addresses).cloned())
        .collect()
}
pub fn make_draft(a: &str, own: &[String], mode: Mode, o: Option<Origin>) -> Option<Draft> {
    make_draft_at(a, own, mode, o, 0)
}
/// make_draft, with the quote's date in the person's offset from UTC (seconds).
pub fn make_draft_at(a: &str, own: &[String], mode: Mode, o: Option<Origin>, offset_s: i32) -> Option<Draft> {
    make_draft_dated(a, own, mode, o, |ms| rfc5322_date(ms, offset_s))
}
/// The same, with the date above the quote ("On …, Ana wrote:") and in a forward's lines in the words
/// `when` gives it. People read that line, so it is written as the app writes it, not as a header is.
pub fn make_draft_dated(a: &str, own: &[String], mode: Mode, o: Option<Origin>, when: impl Fn(i64) -> String) -> Option<Draft> {
    let mut d = Draft {
        action: None,
        server: DraftServer::Local,
        other_version: None,
        attachments: vec![],
        quote: String::new(),
        from: None,
        id: uuid::Uuid::new_v4().to_string(),
        account: a.into(),
        revision: 1,
        mode,
        fields: Fields::default(),
        thread: None,
        parent_id: None,
        refs: vec![],
        went: None,
    };
    if mode == Mode::New {
        return o.is_none().then_some(d);
    }
    let o = o?;
    // A message with no Message-ID can still be answered or forwarded, without threading
    // headers (as mainstream clients do).
    let mid = bare_id(&o.mid).filter(|m| !m.is_empty()).map(str::to_owned);
    d.thread = Some(o.thread);
    d.parent_id = mid.clone();
    // The original's References, then the answered id, each id once at its first place.
    if let Some(mid) = &mid {
        for r in o.refs.iter().filter_map(|r| bare_id(r)).chain(std::iter::once(mid.as_str())) {
            if !d.refs.iter().any(|x| x == r) {
                d.refs.push(r.to_owned());
            }
        }
    }
    if d.refs.len() > 32 {
        d.refs.drain(1..d.refs.len() - 31);
    }
    // Re: / Fwd: in front; Gmail threads by References whatever the prefix.
    d.fields.subject = prefixed(&o.subject, mode);
    // Only what is known to be the person's own. The delivery headers name a group or a list just
    // as they name an alias, and Reply all left the whole group out (Dec 24).
    let mine = |e: &str| owns(own, e);
    let mut seen = std::collections::BTreeSet::new();
    let mut add = |v: &str, out: &mut Vec<String>| {
        let token = v.trim();
        // A stored name that reads as several addresses can't be sent as one (freeze says so,
        // visibly), but it stays in the draft: the person sees it instead of losing it.
        let key = email_of(token).or_else(|| last_bracketed(token).map(|_| token.to_lowercase()));
        if let Some(key) = key
            && !mine(&key)
            && seen.insert(key)
        {
            out.push(token.into())
        }
    };
    if mode != Mode::Forward {
        // Compare the sender by address, so "Name <me@…>" is the person too.
        let from_me = email_of(&o.from).is_some_and(|e| mine(&e));
        if from_me {
            for v in &o.to {
                add(v, &mut d.fields.to)
            }
            // From the person to nobody but the person, and somebody else asks for the answer: the
            // contact form of their own website. (Mail to others with a Reply-To is mail they sent:
            // it goes on with those others.)
            if d.fields.to.is_empty() {
                for v in &o.reply_to {
                    add(v, &mut d.fields.to)
                }
            }
            // Mail only to the person's own addresses. From one of them to another (jordan@fieldnote.example
            // to jordan@postbox.example, one message in Sent and Inbox): answered as the address it
            // arrived at answers, to the one it came from. A note to self (to the same address):
            // to that address.
            if d.fields.to.is_empty() {
                let first = o.to.iter().find(|v| email_of(v).is_some()).cloned();
                let to_other = first.as_deref().and_then(email_of).is_some_and(|t| email_of(&o.from).is_some_and(|f| f != t));
                d.fields.to = if to_other { vec![o.from.clone()] } else { first.into_iter().collect() };
                if d.fields.to.is_empty() {
                    d.fields.to.push(o.from.clone());
                }
            }
        } else if o.reply_to.is_empty() {
            add(&o.from, &mut d.fields.to)
        } else {
            for v in &o.reply_to {
                // A Reply-To that is the sender's own address keeps the sender's name.
                let named = email_of(v).is_some_and(|e| email_of(&o.from).as_deref() == Some(e.as_str()));
                add(if named { &o.from } else { v }, &mut d.fields.to)
            }
            // Asked to answer the person themselves: somebody has to get it, so the sender does.
            if d.fields.to.is_empty() {
                add(&o.from, &mut d.fields.to)
            }
        }
        if mode == Mode::ReplyAll {
            // As Gmail, Outlook and Apple Mail: the sender above, then the original's To in To
            // and its Cc in Cc; an address in both stays in To, where it was first.
            for v in &o.to {
                add(v, &mut d.fields.to)
            }
            for v in &o.cc {
                add(v, &mut d.fields.cc)
            }
        }
    }
    let when = o.date_ms.map(when);
    let mut body = if mode == Mode::Forward {
        // A forward is a header block, then the original's text as it was.
        let mut b = String::from("\n\n---------- Forwarded message ----------\n");
        b.push_str(&format!("From: {}\n", o.from));
        if let Some(w) = &when {
            b.push_str(&format!("Date: {w}\n"));
        }
        b.push_str(&format!("Subject: {}\n", o.subject));
        if !o.to.is_empty() {
            b.push_str(&format!("To: {}\n", o.to.join(", ")));
        }
        if !o.cc.is_empty() {
            b.push_str(&format!("Cc: {}\n", o.cc.join(", ")));
        }
        b.push('\n');
        b
    } else {
        match &when {
            Some(w) => format!("\n\nOn {w}, {} wrote:\n", o.from),
            None => format!("\n\n{} wrote:\n", o.from),
        }
    };
    // A forward is the message: all of it goes, or it says that it didn't. A reply's quote only
    // reminds, and stops sooner.
    let most = if mode == Mode::Forward { FORWARD_MOST } else { QUOTE_MOST };
    for line in o.text.lines() {
        if body.len() + line.len() > most {
            if mode == Mode::Forward {
                // As much of the line as fits, never part of a character.
                body.push_str(&line[..line.floor_char_boundary(most.saturating_sub(body.len()))]);
                body.push_str(&format!("\n\n{TOO_LONG}\n"));
            } else {
                body.push_str("> […]\n");
            }
            break;
        }
        if mode != Mode::Forward {
            body.push_str(if line.starts_with('>') { ">" } else { "> " });
        }
        body.push_str(line);
        body.push('\n');
    }
    d.quote = body[2..].to_owned();
    d.fields.body = body;
    normalize_recipients(&mut d.fields);
    Some(d)
}
/// The most of a message a forward carries, and of one a reply quotes, in bytes.
const FORWARD_MOST: usize = 6 * 1024 * 1024;
const QUOTE_MOST: usize = 256 * 1024;
/// The most a message's text may be, with what it quotes: a whole forward, and words over it.
pub const BODY_MOST: usize = 8 * 1024 * 1024;
/// Ends a forward that couldn't carry its message whole, for whoever reads it and for whoever
/// sends it.
pub const TOO_LONG: &str = "[The rest of this message was too long to forward.]";
pub fn fields_fit(f: &Fields) -> bool {
    f.body.len() <= BODY_MOST
        && f.subject.len() <= 2048
        && !f.subject.chars().any(char::is_control)
        && f.to.len() + f.cc.len() + f.bcc.len() <= 100
        && f.to
            .iter()
            .chain(&f.cc)
            .chain(&f.bcc)
            .all(|s| s.len() <= 512 && !s.chars().any(char::is_control))
}
pub struct Frozen {
    pub mid: String,
    pub raw: Vec<u8>,
    pub envelope: Vec<String>,
}
/// A fresh random id (UUID v4, hyphenated).
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
/// A file going out with a message.
pub struct OutFile {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}
pub fn freeze(d: &Draft, name: &str, addr: &str) -> Option<Frozen> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |v| v.as_millis() as i64);
    freeze_at(d, name, addr, now, 0, &[])
}
/// A filename safe on any system: no path separators, controls or direction marks; no leading
/// dots; a Windows device name gets a "_"; at most 200 bytes with the extension kept.
pub fn safe_filename(v: &str) -> String {
    let mut s: String = v
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{061C}' | '\u{FEFF}'))
        .map(|c| if matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    s = s.trim().trim_start_matches('.').trim().to_string();
    let (stem, ext) = match s.rfind('.') {
        Some(i) if i > 0 && s.len() - i <= 12 => (s[..i].to_string(), s[i..].to_string()),
        _ => (s.clone(), String::new()),
    };
    if ["con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "lpt1", "lpt2", "lpt3"].contains(&stem.to_ascii_lowercase().as_str()) {
        s = format!("_{s}");
    }
    if s.len() > 200 {
        let mut stem = stem;
        while stem.len() + ext.len() > 200 {
            stem.pop();
        }
        s = stem + &ext;
    }
    if s.is_empty() { "attachment".into() } else { s }
}
/// The RFC 5322 message: MIME-Version, the text in 7bit, quoted-printable or base64 as suits it,
/// Date in the sender's offset, a Message-ID at the sender's domain, threading headers, and the
/// files as a multipart/mixed (names in RFC 2231 and RFC 2047 both; a forwarded message as
/// message/rfc822). Bcc is kept in the frozen copy for Sent and dropped on the wire (smtp_bytes).
pub fn freeze_at(d: &Draft, name: &str, addr: &str, now_ms: i64, offset_s: i32, files: &[OutFile]) -> Option<Frozen> {
    freeze_draft_at(d, name, addr, now_ms, offset_s, files, None, None)
}
/// The app's own header naming one save of a draft (round 13): a draft keeps one Message-ID for
/// its life, so a change made elsewhere, or a save of ours whose answer was lost, is told by this.
/// Never on a message sent.
pub const DRAFT_REVISION: &str = "X-Inbox-Draft-Revision";
/// freeze_at with the draft's own Message-ID (`mid`, kept for its life; a new one when None or
/// unusable) and, for a save to the account, the save's revision marker (DRAFT_REVISION).
#[allow(clippy::too_many_arguments, reason = "freeze_at's, with the draft's Message-ID and the save's marker")]
pub fn freeze_draft_at(d: &Draft, name: &str, addr: &str, now_ms: i64, offset_s: i32, files: &[OutFile], mid: Option<&str>, revision: Option<&str>) -> Option<Frozen> {
    if !fields_fit(&d.fields)
        || name.chars().any(char::is_control)
        || addr.chars().any(char::is_control)
    {
        return None;
    }
    let from = Mailbox::new(Some(name.into()), addr.parse().ok()?);
    // At the sending identity's domain (RFC 5322 §3.6.4), never a local name.
    let domain = addr.rsplit_once('@').map(|(_, d)| d.to_ascii_lowercase()).filter(|d| d.contains('.'))?;
    let mid = mid.and_then(bare_id).filter(|m| !m.contains(['<', '>', ' '])).map(str::to_owned).unwrap_or_else(|| format!("{}@{domain}", uuid::Uuid::new_v4()));
    let mut b = Message::builder()
        .from(from)
        .message_id(Some(format!("<{mid}>")))
        .subject(&d.fields.subject)
        .raw_header(HeaderValue::new(HeaderName::new_from_ascii_str("Date"), rfc5322_date(now_ms, offset_s)))
        .keep_bcc();
    if let Some(r) = revision.filter(|r| !r.is_empty() && r.len() <= 64 && r.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')) {
        b = b.raw_header(HeaderValue::new(HeaderName::new_from_ascii_str(DRAFT_REVISION), r.to_owned()));
    }
    if let Some(id) = &d.parent_id {
        let mut refs: Vec<&str> = vec![];
        for r in d.refs.iter().map(String::as_str).chain(std::iter::once(bare_id(id)?)) {
            if !refs.contains(&r) {
                refs.push(r);
            }
        }
        b = b.in_reply_to(format!("<{}>", bare_id(id)?)).references(
            refs.iter().map(|s| format!("<{s}>")).collect::<Vec<_>>().join(" "),
        );
    }
    let mut envelope = vec![];
    // Round 13: a save to the account (a revision marker) keeps what was typed, as Gmail keeps a
    // draft with "bea@" in To: a field with an address that doesn't parse goes as written, and a
    // draft may have no recipient yet. A send stays strict.
    let draft = revision.is_some();
    for (i, v) in [&d.fields.to, &d.fields.cc, &d.fields.bcc]
        .into_iter()
        .enumerate()
    {
        if draft && v.iter().any(|s| mailbox_of(s).is_none()) {
            let text = v.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
            if !text.is_empty() {
                b = b.raw_header(HeaderValue::new(HeaderName::new_from_ascii_str(["To", "Cc", "Bcc"][i]), text));
            }
            continue;
        }
        for s in v {
            let m = mailbox_of(s)?;
            let e = m.email.to_string();
            if !envelope.iter().any(|a: &String| a.eq_ignore_ascii_case(&e)) {
                envelope.push(e);
            }
            b = match i {
                0 => b.to(m),
                1 => b.cc(m),
                _ => b.bcc(m),
            };
        }
    }
    if envelope.is_empty() {
        if !draft {
            return None;
        }
        // A draft's envelope is never used (it is uploaded, not sent): its sender, for lettre.
        let me: lettre::Address = addr.parse().ok()?;
        b = b.envelope(lettre::address::Envelope::new(Some(me.clone()), vec![me]).ok()?);
    }
    let text = SinglePart::plain(d.fields.body.clone());
    let message = if files.is_empty() {
        b.singlepart(text).ok()?
    } else {
        let mut mixed = MultiPart::mixed().singlepart(text);
        for f in files {
            let fname = safe_filename(&f.name);
            let enc = if fname.is_ascii() && !fname.contains(['"', '\\']) {
                fname.clone()
            } else {
                format!("=?UTF-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(fname.as_bytes()))
            };
            let base = f.mime.split(';').next().unwrap_or("application/octet-stream").trim();
            // A copy of the person's own sent mail keeps the Bcc they blind-copied on it; the
            // original embedded here must not (RFC 5322 3.6.3), however it was attached: by
            // message/rfc822 or message/global, or by its .eml name when a received part was
            // labelled something else (an octet-stream, or sniffed as text). Only the part's
            // bytes change: the file on disk is still the original's.
            let message = base.eq_ignore_ascii_case("message/rfc822")
                || base.eq_ignore_ascii_case("message/global")
                || f.name.trim_end().to_ascii_lowercase().ends_with(".eml");
            let bytes = if message { without_bcc(&f.bytes, 1) } else { f.bytes.clone() };
            let rfc822 = f.mime.eq_ignore_ascii_case("message/rfc822")
                && bytes.split(|c| *c == b'\n').all(|l| l.len() <= 998)
                && !bytes.contains(&0);
            // Round 12: an iMIP part keeps its method (RFC 6047: "text/calendar; method=REPLY"
            // is what makes a calendar apply an answer); every other parameter is dropped.
            let method = if base.eq_ignore_ascii_case("text/calendar") {
                f.mime.split(';').skip(1).find_map(|p| p.trim().strip_prefix("method=")).map(|m| m.trim().trim_matches('"')).filter(|m| !m.is_empty() && m.len() <= 16 && m.bytes().all(|b| b.is_ascii_alphabetic()))
            } else {
                None
            };
            let params = method.map(|m| format!("method={}; charset=UTF-8; ", m.to_ascii_uppercase())).unwrap_or_default();
            let ctype = if rfc822 { "message/rfc822".to_string() } else { format!("{base}; {params}name=\"{enc}\"") };
            let part = SinglePart::builder()
                .header(ContentType::parse(&ctype).or_else(|_| ContentType::parse("application/octet-stream")).ok()?)
                .header(ContentDisposition::attachment(&fname));
            let part = if rfc822 {
                // A forwarded message goes as it is (RFC 2046: never base64).
                let enc8 = if bytes.is_ascii() { ContentTransferEncoding::SevenBit } else { ContentTransferEncoding::EightBit };
                part.body(Body::dangerous_pre_encoded(bytes.clone(), enc8))
            } else {
                part.header(ContentTransferEncoding::Base64).body(Body::new_with_encoding(bytes.clone(), ContentTransferEncoding::Base64).ok()?)
            };
            mixed = mixed.singlepart(part);
        }
        b.multipart(mixed).ok()?
    };
    let raw = fold_addresses(message.formatted());
    if raw.split(|b| *b == b'\n').any(|line| line.len() > 999) {
        return None;
    }
    Some(Frozen { mid, raw, envelope })
}
/// Address headers (To, Cc, Bcc, Reply-To) folded at 78 octets (RFC 5322 2.1.1), between
/// addresses: lettre writes them as one line however long.
fn fold_addresses(raw: Vec<u8>) -> Vec<u8> {
    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else { return raw };
    let Ok(head) = std::str::from_utf8(&raw[..end]) else { return raw };
    // Logical lines: a line and its continuations.
    let mut fields: Vec<String> = vec![];
    for line in head.split("\r\n") {
        match fields.last_mut() {
            Some(last) if line.starts_with([' ', '\t']) => {
                last.push_str("\r\n");
                last.push_str(line);
            }
            _ => fields.push(line.to_owned()),
        }
    }
    let mut out = String::with_capacity(head.len() + 64);
    for f in fields {
        let name = f.split(':').next().unwrap_or("").to_ascii_lowercase();
        let long = f.split("\r\n").any(|l| l.len() > 78);
        if long && matches!(name.as_str(), "to" | "cc" | "bcc" | "reply-to") {
            let flat = f.replace("\r\n", "");
            // Words split at spaces outside angle brackets (FWS may stand at any of them, a
            // quoted display name's too, RFC 5322 3.2.4), refilled to 78 octets.
            let (mut words, mut cur, mut angle) = (vec![], String::new(), false);
            for c in flat.chars() {
                match c {
                    '<' => {
                        angle = true;
                        cur.push(c);
                    }
                    '>' => {
                        angle = false;
                        cur.push(c);
                    }
                    ' ' if !angle => {
                        if !cur.is_empty() {
                            words.push(std::mem::take(&mut cur));
                        }
                    }
                    _ => cur.push(c),
                }
            }
            if !cur.is_empty() {
                words.push(cur);
            }
            let mut line = String::new();
            for w in words {
                if line.is_empty() {
                    line = w;
                } else if line.len() + 1 + w.len() > 78 {
                    out.push_str(&line);
                    out.push_str("\r\n");
                    line = format!(" {w}");
                } else {
                    line.push(' ');
                    line.push_str(&w);
                }
            }
            out.push_str(&line);
        } else {
            out.push_str(&f);
        }
        out.push_str("\r\n");
    }
    let mut v = out.into_bytes();
    v.truncate(v.len() - 2);
    v.extend_from_slice(&raw[end..]);
    v
}
/// A forwarded original's bytes without its Bcc and Resent-Bcc fields (RFC 5322 3.6.3: the
/// copy a recipient sees doesn't carry them). The header block of the message, and of every
/// message/rfc822 part inside it, is walked; folded continuations go with their field, a
/// Bcc-like line in a body or a text part stays, and every other byte stays as it was, so a
/// signature over the body still verifies. A Bcc more than 32 levels deep stays: the honest
/// limit, about sixteen forwards inside each other (a forward is two levels, its multipart and
/// the message in it), so a stranger's message nested a hundred thousand deep can't recurse the
/// stack away.
fn without_bcc(v: &[u8], depth: u32) -> Vec<u8> {
    let (head, body) = head_and_body(v);
    let mut out = without_bcc_fields(head);
    out.extend(inside(head, body, depth));
    out
}
/// The deepest message or multipart level the walk follows.
const BCC_WALK_DEPTH: u32 = 32;
/// A message's header block, through its blank line, and its body. Only an empty line ends the
/// headers: a line that starts with a space or tab, even one of nothing but spaces, folds a
/// field onto it (RFC 5322 2.2.3); before any field, or after a line that isn't one, it continues
/// nothing, and the block is read no further (the rest is left as it is). LF, CRLF and a bare CR
/// (old Mac mail) end a line.
fn head_and_body(v: &[u8]) -> (&[u8], &[u8]) {
    let mut at = 0;
    // Whether the line being continued is a field.
    let mut field = false;
    while at < v.len() {
        let end = header_line_end(v, at);
        let line = &v[at..end];
        let content = line.strip_suffix(b"\n").unwrap_or(line);
        let content = content.strip_suffix(b"\r").unwrap_or(content);
        if content.is_empty() {
            return v.split_at(end);
        }
        if matches!(line[0], b' ' | b'\t') {
            if !field {
                return v.split_at(at);
            }
        } else {
            field = field_name(line).is_some();
        }
        at = end;
    }
    (v, &[])
}
/// The end of the next header line: LF, CRLF, or a bare CR.
fn header_line_end(v: &[u8], at: usize) -> usize {
    match v[at..].iter().position(|b| *b == b'\n' || *b == b'\r') {
        Some(i) => at + i + 1 + usize::from(v[at + i] == b'\r' && v.get(at + i + 1) == Some(&b'\n')),
        None => v.len(),
    }
}
/// The end of the next line of a MIME body, where only LF ends one.
fn line_end(v: &[u8], at: usize) -> usize {
    v[at..].iter().position(|b| *b == b'\n').map_or(v.len(), |i| at + i + 1)
}
/// The header block without its Bcc and Resent-Bcc fields.
fn without_bcc_fields(head: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(head.len());
    let mut skip = false;
    let mut at = 0;
    while at < head.len() {
        let end = header_line_end(head, at);
        let line = &head[at..end];
        if line.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            if !skip {
                out.extend_from_slice(line);
            }
        } else {
            skip = field_name(line).is_some_and(|n| n.eq_ignore_ascii_case(b"bcc") || n.eq_ignore_ascii_case(b"resent-bcc"));
            if !skip {
                out.extend_from_slice(line);
            }
        }
        at = end;
    }
    out
}
/// A header field's name: before its colon, with the space some mail leaves there taken off.
fn field_name(line: &[u8]) -> Option<&[u8]> {
    let colon = line.iter().position(|b| *b == b':')?;
    let name = line[..colon].trim_ascii_end();
    (!name.is_empty() && name.iter().all(u8::is_ascii_graphic)).then_some(name)
}
/// What a message's or part's body holds for the same walk: a message/rfc822 body is a message,
/// a multipart body's parts have types of their own, and anything else is left alone.
fn inside(head: &[u8], body: &[u8], depth: u32) -> Vec<u8> {
    if depth >= BCC_WALK_DEPTH {
        return body.to_vec();
    }
    let Some((kind, boundary)) = content_type(head) else { return body.to_vec() };
    if kind.eq_ignore_ascii_case("message/rfc822") || kind.eq_ignore_ascii_case("message/global") {
        return nested(head, body, depth);
    }
    if !kind.starts_with("multipart/") {
        return body.to_vec();
    }
    match boundary {
        Some(b) => multipart(body, &b, kind.eq_ignore_ascii_case("multipart/digest"), depth + 1),
        None => body.to_vec(),
    }
}
/// A nested message's bytes, when its part leaves them as a message (RFC 2046: message/rfc822
/// is 7bit, 8bit or binary; a part that says otherwise is encoded, and not a header block).
fn nested(head: &[u8], body: &[u8], depth: u32) -> Vec<u8> {
    if depth >= BCC_WALK_DEPTH {
        return body.to_vec();
    }
    // No Content-Transfer-Encoding leaves the message standing as it is (RFC 2046); a value
    // that reads as anything but 7bit, 8bit or binary is encoded, and left alone.
    let identity = field_count(head, b"content-transfer-encoding") <= 1 && match field_value(head, b"content-transfer-encoding") {
        None => true,
        Some(v) => mime_token(&v, 0).is_some_and(|(t, _)| t.eq_ignore_ascii_case(b"7bit") || t.eq_ignore_ascii_case(b"8bit") || t.eq_ignore_ascii_case(b"binary")),
    };
    if identity { without_bcc(body, depth + 1) } else { body.to_vec() }
}
/// A header block's Content-Type: the media type, lowercased, and its boundary parameter, read
/// as RFC 2045 writes them: tokens with folding white space and comments skipped (nested, with
/// quoted pairs), parameters split at semicolons outside quotes and comments, values as tokens
/// or quoted strings, and RFC 2231's boundary* and boundary*N forms.
fn content_type(head: &[u8]) -> Option<(String, Option<Vec<u8>>)> {
    // Two Content-Type fields are read differently by different readers (the first, the last): a
    // part that has them is left alone.
    if field_count(head, b"content-type") > 1 {
        return None;
    }
    let value = field_value(head, b"content-type")?;
    let (major, at) = mime_token(&value, 0)?;
    let at = mime_space(&value, at);
    if value.get(at) != Some(&b'/') {
        return None;
    }
    let (minor, at) = mime_token(&value, at + 1)?;
    // After the subtype, only white space and comments, then a semicolon or the end: anything else
    // ("multipart/mixed boundary=m") is no type a MIME reader takes, and the part is left alone.
    let at = mime_space(&value, at);
    if at < value.len() && value[at] != b';' {
        return None;
    }
    let kind = format!("{}/{}", String::from_utf8_lossy(&major).to_ascii_lowercase(), String::from_utf8_lossy(&minor).to_ascii_lowercase());
    let mut params: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for seg in mime_segments(&value[at..]) {
        // A segment of nothing but white space and comments says nothing; one that isn't a
        // parameter that can be read makes a type readers read differently: left alone.
        if mime_space(seg, 0) < seg.len() {
            params.push(mime_param(seg)?);
        }
    }
    Some((kind, mime_boundary(&params).filter(|b| !b.is_empty())))
}
/// Folding white space and comments, skipped where they may stand: comments are nested and may
/// hold quoted pairs; both are skipped outside quoted strings only.
fn mime_space(v: &[u8], mut at: usize) -> usize {
    loop {
        while at < v.len() && matches!(v[at], b' ' | b'\t' | b'\r' | b'\n') {
            at += 1;
        }
        if v.get(at) == Some(&b'(') {
            at = comment_end(v, at);
            continue;
        }
        return at;
    }
}
/// The end of the comment starting at the parenthesis: past its closing one, or the end when it
/// never closes; quoted pairs inside it are skipped.
fn comment_end(v: &[u8], at: usize) -> usize {
    let mut at = at + 1;
    let mut depth = 1;
    while at < v.len() && depth > 0 {
        match v[at] {
            b'\\' => at = (at + 2).min(v.len()),
            b'(' => {
                depth += 1;
                at += 1;
            }
            b')' => {
                depth -= 1;
                at += 1;
            }
            _ => at += 1,
        }
    }
    at
}
/// An RFC 2045 token: white space, tspecials and controls end it.
fn mime_token(v: &[u8], at: usize) -> Option<(Vec<u8>, usize)> {
    let start = mime_space(v, at);
    let mut end = start;
    while end < v.len() && v[end].is_ascii_graphic() && !matches!(v[end], b'(' | b')' | b'<' | b'>' | b'@' | b',' | b';' | b':' | b'\\' | b'"' | b'/' | b'[' | b']' | b'?' | b'=') {
        end += 1;
    }
    (end > start).then(|| (v[start..end].to_vec(), end))
}
/// A quoted string, its quoted pairs unescaped.
fn mime_quoted(v: &[u8], at: usize) -> Option<(Vec<u8>, usize)> {
    if v.get(at) != Some(&b'"') {
        return None;
    }
    let mut out = Vec::new();
    let mut at = at + 1;
    while at < v.len() {
        match v[at] {
            b'\\' if at + 1 < v.len() => {
                out.push(v[at + 1]);
                at += 2;
            }
            b'"' => return Some((out, at + 1)),
            c => {
                out.push(c);
                at += 1;
            }
        }
    }
    None
}
/// The parameter segments of a Content-Type value, split at semicolons outside quotes and
/// comments.
fn mime_segments(v: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut at = 0;
    while at < v.len() {
        match v[at] {
            b'(' => at = comment_end(v, at),
            b'"' => at = quoted_end(v, at),
            b';' => {
                out.push(&v[start..at]);
                start = at + 1;
                at += 1;
            }
            _ => at += 1,
        }
    }
    out.push(&v[start..]);
    out
}
/// The end of the quoted string starting at the quote.
fn quoted_end(v: &[u8], at: usize) -> usize {
    let mut at = at + 1;
    while at < v.len() {
        match v[at] {
            b'\\' => at = (at + 2).min(v.len()),
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    v.len()
}
/// One attribute=value parameter. Comments and white space may stand around it and its equals
/// sign; anything else after the value, or a missing value, is no parameter, so a boundary is never
/// read out of a malformed one.
fn mime_param(seg: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (name, at) = mime_token(seg, 0)?;
    let at = mime_space(seg, at);
    if seg.get(at) != Some(&b'=') {
        return None;
    }
    let at = mime_space(seg, at + 1);
    let (value, end) = if seg.get(at) == Some(&b'"') { mime_quoted(seg, at)? } else { mime_token(seg, at)? };
    (mime_space(seg, end) == seg.len()).then_some((name, value))
}
/// The boundary parameter's value: plain, or RFC 2231's boundary* and boundary*0, boundary*1 ...
/// forms, percent-decoded.
fn mime_boundary(params: &[(Vec<u8>, Vec<u8>)]) -> Option<Vec<u8>> {
    let (mut plain, mut extended) = (None, None);
    let mut parts: Vec<(u32, Vec<u8>)> = Vec::new();
    for (name, value) in params {
        let name = name.to_ascii_lowercase();
        let name = name.as_slice();
        if name == b"boundary" {
            plain.get_or_insert_with(|| value.clone());
        } else if name == b"boundary*" {
            extended.get_or_insert_with(|| rfc2231(value, true));
        } else if let Some(rest) = name.strip_prefix(b"boundary*") {
            let (digits, encoded) = match rest.strip_suffix(b"*") {
                Some(d) => (d, true),
                None => (rest, false),
            };
            if let Some(n) = std::str::from_utf8(digits).ok().and_then(|d| d.parse().ok()) {
                let v = if encoded { rfc2231(value, n == 0) } else { value.clone() };
                parts.push((n, v));
            }
        }
    }
    if let Some(v) = extended {
        return Some(v);
    }
    if !parts.is_empty() {
        parts.sort_by_key(|p| p.0);
        return Some(parts.into_iter().flat_map(|(_, v)| v).collect());
    }
    plain
}
/// An RFC 2231 extended value: an optional charset'language' prefix, then percent-encoded bytes.
fn rfc2231(value: &[u8], prefixed: bool) -> Vec<u8> {
    let value = if prefixed { strip_charset(value) } else { value };
    percent_decode(value)
}
fn strip_charset(v: &[u8]) -> &[u8] {
    let mut seen = 0;
    for (i, b) in v.iter().enumerate() {
        if *b == b'\'' {
            seen += 1;
            if seen == 2 {
                return &v[i + 1..];
            }
        }
    }
    v
}
fn percent_decode(v: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len());
    let mut at = 0;
    while at < v.len() {
        if v[at] == b'%' && at + 2 < v.len()
            && let (Some(h), Some(l)) = (hex_digit(v[at + 1]), hex_digit(v[at + 2]))
        {
            out.push(h << 4 | l);
            at += 3;
            continue;
        }
        out.push(v[at]);
        at += 1;
    }
    out
}
fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
/// How many fields with this name a header block has.
fn field_count(head: &[u8], name: &[u8]) -> usize {
    let mut n = 0;
    let mut at = 0;
    while at < head.len() {
        let end = header_line_end(head, at);
        let line = &head[at..end];
        if !line.first().is_some_and(|b| *b == b' ' || *b == b'\t')
            && let Some(colon) = line.iter().position(|b| *b == b':')
            && line[..colon].trim_ascii_end().eq_ignore_ascii_case(name)
        {
            n += 1;
        }
        at = end;
    }
    n
}
/// A header block's first field with this name, its continuations joined by a space.
fn field_value(head: &[u8], name: &[u8]) -> Option<Vec<u8>> {
    let mut out: Option<Vec<u8>> = None;
    let mut ours = false;
    let mut at = 0;
    while at < head.len() {
        let end = header_line_end(head, at);
        let line = &head[at..end];
        if line.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            if ours && let Some(v) = out.as_mut() {
                v.push(b' ');
                v.extend_from_slice(line.trim_ascii());
            }
        } else if let Some(colon) = line.iter().position(|b| *b == b':') {
            ours = line[..colon].trim_ascii_end().eq_ignore_ascii_case(name);
            if ours && out.is_none() {
                out = Some(line[colon + 1..].trim_ascii().to_vec());
            }
        } else {
            ours = false;
        }
        at = end;
    }
    out
}
/// A multipart body's parts, each walked as its own type asks; the boundary lines and every
/// byte around them stay as they were. A digest's part with no Content-Type of its own is a message
/// (RFC 2046 5.1.5), so its Bcc goes too; one whose Content-Type can't be read is not (RFC 2045
/// 5.2: plain text), and is left alone.
fn multipart(body: &[u8], boundary: &[u8], digest: bool, depth: u32) -> Vec<u8> {
    let mut delims: Vec<(usize, usize, bool)> = vec![];
    let mut at = 0;
    while at < body.len() {
        let end = line_end(body, at);
        if let Some(close) = delimiter(&body[at..end], boundary) {
            delims.push((at, end, close));
        }
        at = end;
    }
    let Some(&(first, _, _)) = delims.first() else { return body.to_vec() };
    let mut out = body[..first].to_vec();
    for (i, &(start, end, close)) in delims.iter().enumerate() {
        out.extend_from_slice(&body[start..end]);
        if close {
            out.extend_from_slice(&body[end..]);
            return out;
        }
        let next = delims.get(i + 1).map_or(body.len(), |d| d.0);
        let (head, rest) = head_and_body(&body[end..next]);
        out.extend_from_slice(head);
        if digest && field_value(head, b"content-type").is_none() {
            out.extend(nested(head, rest, depth));
        } else {
            out.extend(inside(head, rest, depth));
        }
    }
    out
}
/// Whether a line is this boundary ("--b") or its close ("--b--"), with the spaces and tabs mail
/// leaves after it (RFC 2046's transport padding); anything else after it, a stray CR included,
/// makes it no delimiter.
fn delimiter(line: &[u8], boundary: &[u8]) -> Option<bool> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let rest = line.strip_prefix(b"--")?.strip_prefix(boundary)?;
    let (close, padding) = match rest.strip_prefix(b"--") {
        Some(padding) => (true, padding),
        None => (false, rest),
    };
    padding.iter().all(|b| *b == b' ' || *b == b'\t').then_some(close)
}
pub fn smtp_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let mut out = Vec::with_capacity(raw.len());
    let mut skip = false;
    for line in std::str::from_utf8(&raw[..end]).ok()?.split("\r\n") {
        if !line.starts_with([' ', '\t']) {
            skip = line
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("bcc:"))
        }
        if !skip {
            out.extend_from_slice(line.as_bytes());
            out.extend_from_slice(b"\r\n")
        }
    }
    out.extend_from_slice(&raw[end + 2..]);
    Some(out)
}
/// Rewrite the RFC 5322 `Date` header in a frozen message to `now_ms`/`offset_s`, keeping
/// `Message-ID`, every other header, and all body bytes untouched.
pub fn redate(raw: &[u8], now_ms: i64, offset_s: i32) -> Option<Vec<u8>> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let date = format!("Date: {}", rfc5322_date(now_ms, offset_s));
    let mut out = Vec::with_capacity(raw.len() + 64);
    let mut skip = false;
    let mut wrote = false;
    for line in std::str::from_utf8(&raw[..end]).ok()?.split("\r\n") {
        if !line.starts_with([' ', '\t']) {
            if line.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("date:")) {
                skip = true;
                if !wrote {
                    out.extend_from_slice(date.as_bytes());
                    out.extend_from_slice(b"\r\n");
                    wrote = true;
                }
                continue;
            }
            skip = false;
        }
        if !skip {
            out.extend_from_slice(line.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
    }
    if !wrote {
        out.extend_from_slice(date.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(&raw[end + 2..]);
    Some(out)
}
pub fn imap_thread(a: &str, mid: &str) -> String {
    format!("{a}:t:{}", URL_SAFE_NO_PAD.encode(mid))
}
pub fn actor(v: &str) -> Option<(String, String)> {
    let m = v.parse::<Mailbox>().ok()?;
    let addr = m.email.to_string();
    Some((m.name.unwrap_or_else(|| addr.clone()), addr))
}

/// Gmail snippets are escaped text, not HTML documents. Decode precisely one layer.
pub fn gmail_snippet(value: &str) -> String {
    html_escape::decode_html_entities(value)
        .chars()
        .take(512)
        .collect()
}

impl Draft {
    /// An answer to an invitation (`RespondInvitation`), written by the app: refused, it's given
    /// again from the invitation, never from Drafts.
    pub fn is_invitation_answer(&self) -> bool {
        self.attachments.iter().any(|a| a.name == "reply.ics" && a.mime.to_ascii_lowercase().replace(' ', "").contains("text/calendar;method=reply"))
    }
    /// Legacy Fields.body is the complete wire text. Separation uses the recorded
    /// boundary, not a search for a phrase in what the person typed.
    pub fn authored_body(&self) -> &str {
        if self.quote.is_empty() {
            &self.fields.body
        } else {
            self.fields
                .body
                .strip_suffix(&self.quote)
                .and_then(|s| s.strip_suffix("\n\n"))
                .unwrap_or(&self.fields.body)
        }
    }
    pub fn set_parts(&mut self, mut fields: Fields, quote: String) {
        if !quote.is_empty() {
            fields.body.push_str("\n\n");
            fields.body.push_str(&quote)
        }
        self.quote = quote;
        self.fields = fields;
    }
    pub fn import_legacy_quote(&mut self) {
        self.quote.clear();
        if self.mode == Mode::New {
            return;
        }
        if let Some((_, tail)) = self.fields.body.rsplit_once("\n\n") {
            let mut lines = tail.lines();
            if lines
                .next()
                .and_then(|s| s.strip_suffix(" wrote:"))
                .is_some_and(|a| actor(a).is_some())
                && lines.clone().next().is_some()
                && lines.all(|s| s.starts_with('>'))
            {
                self.quote = tail.to_owned()
            }
        }
    }
}

/// Where an encoded word's text ends: at its "?=". None where another word begins first, so a
/// header of beginnings without ends is read once, not again to its end from each of them. A lone
/// "?" is text, as mail programs do write it ("=?utf-8?Q?How are you??=").
pub(crate) fn encoded_end(text: &str) -> Option<usize> {
    let b = text.as_bytes();
    for (i, _) in text.match_indices('?') {
        if b.get(i + 1) == Some(&b'=') {
            return Some(i);
        }
        if i > 0 && b[i - 1] == b'=' {
            return None;
        }
    }
    None
}

/// RFC 2047 in practice: adjacent encoded words of the same charset are joined (their bytes,
/// not their text) before decoding, so a character split across two words decodes whole
/// ("=?utf-8?B?4o?= =?utf-8?B?KC?=" is one euro sign). Returns None when nothing needed joining.
pub fn join_encoded_words(s: &str) -> Option<String> {
    use base64::Engine;
    struct Word<'a> {
        start: usize,
        end: usize,
        charset: &'a str,
        bytes: Vec<u8>,
    }
    fn parse_at(s: &str, i: usize) -> Option<Word<'_>> {
        let rest = s.get(i..)?.strip_prefix("=?")?;
        let q1 = rest.find('?')?;
        let charset = &rest[..q1];
        if charset.is_empty() || charset.len() > 40 || !charset.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.*:".contains(&b)) {
            return None;
        }
        let rest2 = &rest[q1 + 1..];
        let enc = rest2.get(..2)?;
        let body = rest2.get(2..)?;
        let close = encoded_end(body)?;
        let payload = &body[..close];
        if payload.contains(char::is_whitespace) {
            return None;
        }
        let bytes = match enc {
            "B?" | "b?" => {
                let clean: String = payload.chars().filter(|c| *c != '=').collect();
                base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.as_bytes()).ok()?
            }
            "Q?" | "q?" => {
                let p = payload.as_bytes();
                let mut out = Vec::with_capacity(p.len());
                let mut k = 0;
                while k < p.len() {
                    match p[k] {
                        b'_' => out.push(b' '),
                        b'=' if k + 2 < p.len() => {
                            let h = std::str::from_utf8(&p[k + 1..k + 3]).ok().and_then(|v| u8::from_str_radix(v, 16).ok())?;
                            out.push(h);
                            k += 2;
                        }
                        c => out.push(c),
                    }
                    k += 1;
                }
                out
            }
            _ => return None,
        };
        let end = i + 2 + q1 + 1 + 2 + close + 2;
        Some(Word { start: i, end, charset, bytes })
    }
    let mut words: Vec<Word<'_>> = vec![];
    let mut i = 0;
    while let Some(off) = s[i..].find("=?") {
        let at = i + off;
        match parse_at(s, at) {
            Some(w) => {
                i = w.end;
                words.push(w);
            }
            None => i = at + 2,
        }
    }
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    let mut changed = false;
    let mut n = 0;
    while n < words.len() {
        let mut m = n + 1;
        while m < words.len()
            && words[m].charset.eq_ignore_ascii_case(words[n].charset)
            && s[words[m - 1].end..words[m].start].chars().all(char::is_whitespace)
        {
            m += 1;
        }
        if m - n >= 2 {
            let bytes: Vec<u8> = words[n..m].iter().flat_map(|w| w.bytes.iter().copied()).collect();
            out.push_str(&s[last..words[n].start]);
            out.push_str(&format!("=?{}?B?{}?=", words[n].charset, base64::engine::general_purpose::STANDARD.encode(bytes)));
            last = words[m - 1].end;
            changed = true;
        }
        n = m;
    }
    if !changed {
        return None;
    }
    out.push_str(&s[last..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(from: &str, to: &[&str], cc: &[&str]) -> Origin {
        Origin {
            date_ms: None,
            delivery_addresses: vec![],
            thread: "t".into(),
            mid: "<m@x.example>".into(),
            refs: vec![],
            reply_to: vec![],
            from: from.into(),
            to: to.iter().map(|v| v.to_string()).collect(),
            cc: cc.iter().map(|v| v.to_string()).collect(),
            subject: "x".into(),
            text: "hi".into(),
        }
    }
    fn draft(mode: Mode, o: Origin) -> Draft {
        let own = vec!["me@here.example".to_owned(), "alias@here.example".to_owned()];
        match make_draft("a", &own, mode, Some(o)) {
            Some(d) => d,
            None => panic!("no draft"),
        }
    }

    /// The text of a finished plain message, as its reader's program decodes it.
    fn read_back(raw: &[u8]) -> String {
        use base64::Engine;
        let raw = String::from_utf8_lossy(raw);
        let Some((head, body)) = raw.split_once("\r\n\r\n") else { panic!("no body") };
        let head = head.to_ascii_lowercase();
        let bytes = if head.contains("content-transfer-encoding: base64") {
            base64::engine::general_purpose::STANDARD.decode(body.split_whitespace().collect::<String>()).unwrap_or_default()
        } else if head.contains("content-transfer-encoding: quoted-printable") {
            let mut out = Vec::new();
            let joined = body.replace("=\r\n", "");
            let mut rest = joined.as_bytes();
            while let Some((b, tail)) = rest.split_first() {
                match (b, tail.get(..2).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok())) {
                    (b'=', Some(x)) => {
                        out.push(x);
                        rest = &tail[2..];
                    }
                    _ => {
                        out.push(*b);
                        rest = tail;
                    }
                }
            }
            out
        } else {
            body.as_bytes().to_vec()
        };
        String::from_utf8_lossy(&bytes).replace("\r\n", "\n")
    }

    /// A message of about `size` bytes in lines of one text, and its very last words.
    fn long(size: usize, line: &str) -> String {
        let mut t = line.repeat(size / line.len());
        t.push_str("\nThe very last words: signed, Nadia.");
        t
    }

    #[test]
    fn a_forward_carries_a_long_message_to_its_last_word() {
        for text in [long(80_000, "What was agreed that day.\n"), long(1024 * 1024, "What was agreed that day.\n"), long(1024 * 1024, "その日に決まったこと、\u{1F33F} すべて。\n"), long(1024 * 1024, "one line without an end é ")] {
            let mut d = draft(Mode::Forward, Origin { text: text.clone(), ..origin("ana@x.example", &["me@here.example"], &[]) });
            assert!(d.quote.ends_with("The very last words: signed, Nadia.\n") && d.quote.contains(text.trim_end()) && !d.quote.contains(TOO_LONG));
            // Kept with words over it, and in the message that goes out.
            let (fields, quote) = (Fields { to: vec!["dave@x.example".into()], subject: "Fwd: x".into(), body: "For you.".into(), ..d.fields.clone() }, d.quote.clone());
            d.set_parts(fields, quote);
            assert!(fields_fit(&d.fields));
            let Some(sent) = freeze(&d, "Me", "me@here.example") else { panic!("not sent") };
            let body = read_back(&sent.raw);
            assert!(body.starts_with("For you.") && body.trim_end().ends_with("The very last words: signed, Nadia."), "{} bytes", text.len());
        }
    }

    #[test]
    fn a_forward_too_long_to_carry_says_so_and_never_splits_a_character() {
        for line in ["その日に決まったこと\u{1F33F}", "What was agreed that day.\n"] {
            // Each place in a character the limit can fall at.
            for by in 0..4 {
                let text = format!("{}{}", "x".repeat(by), long(FORWARD_MOST + 100, line));
                let d = draft(Mode::Forward, Origin { text: text.clone(), ..origin("ana@x.example", &["me@here.example"], &[]) });
                let Some(kept) = d.quote.trim_end().strip_suffix(TOO_LONG) else { panic!("it doesn't say it was cut") };
                let Some((_, kept)) = kept.split_once("\n\n") else { panic!("no text under its headers") };
                assert!(text.starts_with(kept.trim_end()) && kept.len() > FORWARD_MOST - 1000 && fields_fit(&d.fields));
            }
        }
    }

    #[test]
    fn a_reply_quotes_a_long_message_or_shows_where_it_stopped() {
        let d = draft(Mode::Reply, Origin { text: long(80_000, "What was agreed that day.\n"), ..origin("ana@x.example", &["me@here.example"], &[]) });
        assert!(d.quote.ends_with("> The very last words: signed, Nadia.\n"));
        let d = draft(Mode::Reply, Origin { text: long(1024 * 1024, "What was agreed that day.\n"), ..origin("ana@x.example", &["me@here.example"], &[]) });
        assert!(d.quote.ends_with("> […]\n") && d.quote.len() <= QUOTE_MOST + 10);
    }

    #[test]
    fn reply_all_keeps_the_originals_to_and_cc_apart() {
        let d = draft(
            Mode::ReplyAll,
            origin(
                "ana@x.example",
                &["me@here.example", "Dave <dave@x.example>"],
                &["carol@x.example", "alias@here.example"],
            ),
        );
        assert_eq!(d.fields.to, ["ana@x.example", "Dave <dave@x.example>"]);
        assert_eq!(d.fields.cc, ["carol@x.example"]);
    }

    #[test]
    fn reply_all_uses_the_reply_to_then_the_rest_in_to() {
        let mut o = origin("ana@x.example", &["me@here.example", "bob@x.example"], &[]);
        o.reply_to = vec!["list@x.example".into()];
        let d = draft(Mode::ReplyAll, o);
        assert_eq!(d.fields.to, ["list@x.example", "bob@x.example"]);
        assert!(d.fields.cc.is_empty());
    }

    #[test]
    fn reply_all_to_the_persons_own_message_keeps_its_recipients() {
        let d = draft(
            Mode::ReplyAll,
            origin("me@here.example", &["ana@x.example", "bob@x.example"], &["carol@x.example"]),
        );
        assert_eq!(d.fields.to, ["ana@x.example", "bob@x.example"]);
        assert_eq!(d.fields.cc, ["carol@x.example"]);
    }

    #[test]
    fn an_address_in_both_to_and_cc_stays_in_to() {
        let d = draft(
            Mode::ReplyAll,
            origin(
                "ana@x.example",
                &["me@here.example", "bob@x.example"],
                &["bob@x.example", "carol@x.example"],
            ),
        );
        assert_eq!(d.fields.to, ["ana@x.example", "bob@x.example"]);
        assert_eq!(d.fields.cc, ["carol@x.example"]);
    }

    #[test]
    fn reply_all_keeps_a_group_the_delivery_headers_name() {
        let group = |to: &[&str], cc: &[&str]| Origin { delivery_addresses: vec!["me@here.example".into(), "team@here.example".into()], ..origin("ana@x.example", to, cc) };
        let d = draft(Mode::ReplyAll, group(&["Team <team@here.example>"], &["bob@x.example"]));
        assert_eq!((d.fields.to, d.fields.cc), (vec!["ana@x.example".to_owned(), "Team <team@here.example>".into()], vec!["bob@x.example".to_owned()]));
        let d = draft(Mode::ReplyAll, group(&["me@here.example"], &["team@here.example"]));
        assert_eq!((d.fields.to, d.fields.cc), (vec!["ana@x.example".to_owned()], vec!["team@here.example".to_owned()]));
        // Written by the group's own address: its mail, not the person's.
        let d = draft(Mode::Reply, Origin { from: "team@here.example".into(), ..group(&["bob@x.example"], &[]) });
        assert_eq!(d.fields.to, ["team@here.example"]);
    }

    #[test]
    fn reply_all_leaves_out_the_persons_address_with_a_tag() {
        let d = draft(Mode::ReplyAll, origin("ana@x.example", &["Me+Shop@here.example", "me+bob@x.example"], &[]));
        assert_eq!(d.fields.to, ["ana@x.example", "me+bob@x.example"]);
    }

    #[test]
    fn a_reply_to_the_persons_own_contact_form_goes_to_who_filled_it_in() {
        let form = |to: &[&str], cc: &[&str]| Origin { reply_to: vec!["Cora <cora@shop.example>".into()], ..origin("Website <me@here.example>", to, cc) };
        for (to, cc) in [(vec!["me@here.example"], vec![]), (vec!["alias@here.example"], vec!["bob@x.example"])] {
            let d = draft(Mode::Reply, form(&to, &cc));
            assert_eq!((d.fields.to, d.fields.cc), (vec!["Cora <cora@shop.example>".to_owned()], vec![]));
            let d = draft(Mode::ReplyAll, form(&to, &cc));
            assert_eq!((d.fields.to, d.fields.cc), (vec!["Cora <cora@shop.example>".to_owned()], cc.iter().map(|v| v.to_string()).collect()));
        }
        // Mail they sent to somebody, with an address for answers: it goes on with that somebody.
        assert_eq!(draft(Mode::Reply, form(&["bob@x.example"], &[])).fields.to, ["bob@x.example"]);
        // Somebody who names the person's own address for answers gets the answer.
        assert_eq!(draft(Mode::Reply, Origin { reply_to: vec!["me@here.example".into()], ..origin("ana@x.example", &["me@here.example"], &[]) }).fields.to, ["ana@x.example"]);
        // Their own address as the one for answers: still a note to themselves.
        let note = Origin { reply_to: vec!["alias@here.example".into()], ..origin("me@here.example", &["me@here.example"], &[]) };
        assert_eq!(draft(Mode::Reply, note).fields.to, ["me@here.example"]);
    }

    #[test]
    fn a_reply_goes_only_to_the_sender() {
        let d = draft(
            Mode::Reply,
            origin("ana@x.example", &["me@here.example", "bob@x.example"], &["carol@x.example"]),
        );
        assert_eq!(d.fields.to, ["ana@x.example"]);
        assert!(d.fields.cc.is_empty());
    }

    #[test]
    fn the_subject_prefix_is_added_once() {
        assert_eq!(prefixed("x", Mode::Reply), "Re: x");
        assert_eq!(prefixed("RE: x", Mode::ReplyAll), "RE: x");
        assert_eq!(prefixed("x", Mode::Forward), "Fwd: x");
        assert_eq!(prefixed("Fw: x", Mode::Forward), "Fw: x");
    }

    #[test]
    fn references_are_the_originals_then_its_id_each_once() {
        let mut o = origin("ana@x.example", &["me@here.example"], &[]);
        o.mid = "<m2@x.example>".into();
        o.refs = vec!["<m1@x.example>".into(), "<m2@x.example>".into(), "<m1@x.example>".into()];
        let d = draft(Mode::Reply, o);
        assert_eq!(d.refs, ["m1@x.example", "m2@x.example"]);
        assert_eq!(d.parent_id.as_deref(), Some("m2@x.example"));
    }
    #[test]
    fn a_thread_subject_drops_every_reply_and_forward_prefix() {
        assert_eq!(thread_subject("Re: RE: Fwd:  Budget   for Q3 "), "budget for q3");
        assert_eq!(thread_subject("AW: SV: Termin"), "termin");
        assert_eq!(thread_subject("Re[2]: Re(3): Plans"), "plans");
        assert_eq!(thread_subject("回复：周会"), "周会");
        assert_eq!(thread_subject("Re:"), "");
        // A word that only starts like a prefix stays.
        assert_eq!(thread_subject("Review notes"), "review notes");
        assert_eq!(thread_subject("Resume: final"), "resume: final");
        assert_eq!(thread_subject("RE: İstanbul trip"), "i̇stanbul trip");
        assert_eq!(thread_subject("Ré: x"), "ré: x");
        assert!(is_reply_subject("RE: Budget"));
        assert!(is_reply_subject("Aw: x"));
        assert!(is_reply_subject("回复: x"));
        assert!(!is_reply_subject("Fwd: x"));
        assert!(!is_reply_subject("Review notes"));
        assert!(!is_reply_subject("Budget"));
    }

    #[test]
    fn a_display_name_with_a_comma_is_still_one_recipient() {
        assert_eq!(email_of("Doe, Jo <jo@x.example>").as_deref(), Some("jo@x.example"));
        let d = draft(
            Mode::ReplyAll,
            origin("Doe, Jo <ana@x.example>", &["me@here.example", "Doe, Jo <jo@x.example>"], &["Doe, Jo <cc@x.example>"]),
        );
        assert_eq!(d.fields.to, ["Doe, Jo <ana@x.example>", "Doe, Jo <jo@x.example>"]);
        assert_eq!(d.fields.cc, ["Doe, Jo <cc@x.example>"]);
        // It sends: the name is encoded (RFC 2047) rather than the field refused.
        let Some(frozen) = freeze_at(&d, "Me", "me@here.example", 0, 0, &[]) else { panic!("not frozen") };
        let Ok(raw) = String::from_utf8(frozen.raw) else { panic!("not utf-8") };
        assert!(raw.contains("<ana@x.example>") && raw.contains("<jo@x.example>") && raw.contains("<cc@x.example>"), "{raw}");
    }

    #[test]
    fn an_attached_original_loses_its_bcc_fields_and_nothing_else() {
        let original = concat!(
            "From: a@x.example\r\n",
            "Bcc: carol@x.example,\r\n dave@x.example\r\n",
            "Subject: x\nTo: b@x.example\r\n",
            "mime-version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n",
            "\r\npreamble\r\n--m\r\n",
            "Content-Type: text/plain\r\n\r\nBcc: keep@x.example\r\n",
            "--m\r\nContent-Type: message/rfc822\r\n\r\n",
            "From: c@x.example\r\nresent-bcc : eve@x.example\r\nSubject: inner\r\n",
            "\r\ninner body Bcc: no@x.example\r\n",
            "--m\r\nContent-Type: message/global\r\n\r\n",
            "From: g@x.example\r\nBcc: grace@x.example\r\nSubject: global\r\n",
            "\r\nun autre\r\n--m--\r\nepilogue\r\n",
        );
        let want = concat!(
            "From: a@x.example\r\n",
            "Subject: x\nTo: b@x.example\r\n",
            "mime-version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n",
            "\r\npreamble\r\n--m\r\n",
            "Content-Type: text/plain\r\n\r\nBcc: keep@x.example\r\n",
            "--m\r\nContent-Type: message/rfc822\r\n\r\n",
            "From: c@x.example\r\nSubject: inner\r\n",
            "\r\ninner body Bcc: no@x.example\r\n",
            "--m\r\nContent-Type: message/global\r\n\r\n",
            "From: g@x.example\r\nSubject: global\r\n",
            "\r\nun autre\r\n--m--\r\nepilogue\r\n",
        );
        assert_eq!(without_bcc(original.as_bytes(), 1), want.as_bytes());
    }

    #[test]
    fn a_digest_part_with_no_type_of_its_own_is_a_message() {
        let original = concat!(
            "Content-Type: multipart/digest; boundary=d\r\n\r\n",
            "--d\r\n\r\nFrom: a@x.example\r\nBcc: carol@x.example\r\n\r\nhi\r\n--d--\r\n",
        );
        let want = concat!(
            "Content-Type: multipart/digest; boundary=d\r\n\r\n",
            "--d\r\n\r\nFrom: a@x.example\r\n\r\nhi\r\n--d--\r\n",
        );
        assert_eq!(without_bcc(original.as_bytes(), 1), want.as_bytes());
    }

    #[test]
    fn a_token_with_two_addresses_is_not_one_mailbox() {
        for v in [
            "a@x.example, Bob <b@y.example>",
            "a@x.example; Bob <b@y.example>",
            "a@x.example\nBob <b@y.example>",
            "a@x.example\rBob <b@y.example>",
            "\"a@x.example\", Bob <b@y.example>",
            "Bob <b@y.example>, carol@z.example",
            "Bob <b@y.example>; carol@z.example",
            "Bob <b@y.example>\ncarol@z.example",
        ] {
            assert_eq!(email_of(v), None, "{v}");
        }
        for v in ["jo@home <jo@x.example>", "alice@foo.com via Groups <g@x.example>", "Doe, Jo <jo@x.example>"] {
            assert!(email_of(v).is_some(), "{v}");
        }
    }

    #[test]
    fn a_stored_sender_that_reads_as_two_addresses_stays_in_the_draft() {
        let d = draft(Mode::Reply, origin("a@x.example, Bob <b@y.example>", &["me@here.example"], &[]));
        assert_eq!(d.fields.to, ["a@x.example, Bob <b@y.example>"]);
        // It cannot be sent as one mailbox: Send refuses visibly instead of losing Bob.
        assert!(freeze_at(&d, "Me", "me@here.example", 0, 0, &[]).is_none());
    }

    #[test]
    fn a_whitespace_line_does_not_end_the_headers_and_a_bare_cr_ends_a_line() {
        let spaced = "From: a@x.example\r\nSubject: s\r\n \r\nBcc: carol@x.example\r\n\r\nbody Bcc: keep\r\n";
        let want = "From: a@x.example\r\nSubject: s\r\n \r\n\r\nbody Bcc: keep\r\n";
        assert_eq!(without_bcc(spaced.as_bytes(), 1), want.as_bytes());
        let cr = "From: a@x.example\rBcc: carol@x.example\rSubject: s\r\rbody Bcc: keep\r";
        let want = "From: a@x.example\rSubject: s\r\rbody Bcc: keep\r";
        assert_eq!(without_bcc(cr.as_bytes(), 1), want.as_bytes());
    }

    #[test]
    fn malformed_rfc2047_does_not_hang_join_encoded_words() {
        assert_eq!(join_encoded_words("=?utf-8?B?4oI=?= =?utf-8?B?rA==?=").as_deref(), Some("=?utf-8?B?4oKs?="));
        let b_bomb = format!("{}?=", "=?a?B?x".repeat(30_000));
        let q_bomb = "=?a?Q?x".repeat(30_000);
        let t = std::time::Instant::now();
        assert_eq!(join_encoded_words(&b_bomb), None);
        assert_eq!(join_encoded_words(&q_bomb), None);
        assert!(t.elapsed() < std::time::Duration::from_secs(1), "took {:?}", t.elapsed());
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_date_above_a_quote_is_in_the_words_given_and_nowhere_else() {
        let from = || Origin { date_ms: Some(1_796_137_200_000), text: "Soup?".into(), ..origin("Ben Ode <ben@mail.example>", &["me@here.example"], &[]) };
        let made = |mode| make_draft_dated("a", &["me@here.example".into()], mode, Some(from()), |ms| format!("day {ms}")).unwrap();
        assert!(made(Mode::Reply).quote.starts_with("On day 1796137200000, Ben Ode <ben@mail.example> wrote:\n> Soup?"));
        assert!(made(Mode::Forward).quote.contains("\nDate: day 1796137200000\n"));
        // Without words of its own, as a header has it.
        let plain = make_draft("a", &["me@here.example".into()], Mode::Reply, Some(from())).unwrap();
        assert!(plain.quote.starts_with("On Tue, 1 Dec 2026 15:00:00 +0000, Ben Ode"), "{}", plain.quote);
    }
}

#[cfg(test)]
mod own_address_tests {
    use super::*;

    fn own() -> Vec<String> {
        ["jordan@icloud.example", "hello@fieldnote.example"].map(str::to_owned).to_vec()
    }
    fn mail(from: &str, to: &[&str], delivered: &[&str]) -> Origin {
        let list = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        Origin { date_ms: None, delivery_addresses: list(delivered), thread: "t".into(), mid: "m@x.example".into(), refs: vec![], reply_to: vec![], from: from.into(), to: list(to), cc: vec![], subject: String::new(), text: String::new() }
    }
    fn first(o: &Origin) -> Option<String> {
        answer_from(&own(), Some("jordan@icloud.example"), o).into_iter().next()
    }

    #[test]
    fn a_reply_goes_from_the_address_it_belongs_to() {
        // Came to a tagged address: from the one it is a tag of, not from the default.
        assert_eq!(first(&mail("ana@work.example", &["jordan+shop@icloud.example"], &[])).as_deref(), Some("jordan@icloud.example"));
        assert_eq!(first(&mail("ana@work.example", &["list@x.example"], &["Hello+news@fieldnote.example"])).as_deref(), Some("hello@fieldnote.example"));
        // Sent by the person themselves: goes on from where it went from.
        assert_eq!(first(&mail("Jordan <hello@fieldnote.example>", &["ana@work.example"], &[])).as_deref(), Some("hello@fieldnote.example"));
        // From one of theirs to another: as the one it arrived at.
        assert_eq!(first(&mail("hello@fieldnote.example", &["jordan@icloud.example"], &[])).as_deref(), Some("jordan@icloud.example"));
    }
    #[test]
    fn a_tag_is_the_address_it_is_on_and_an_address_of_its_own_first() {
        let own: Vec<String> = ["ana@x.example", "ana+shop@x.example"].map(str::to_owned).to_vec();
        assert_eq!(owned_as(&own, "Ana+Shop@x.example").as_deref(), Some("ana+shop@x.example"));
        assert_eq!(owned_as(&own, "ana+bank@x.example").as_deref(), Some("ana@x.example"));
        assert_eq!(owned_as(&own, "+bank@x.example"), None);
    }
    #[test]
    fn a_typed_address_is_bare_and_whole() {
        for ok in ["a@b.example", "Ana+x@sub.b.example", "a@xn--b.example"] {
            assert!(plain_address(ok), "{ok}");
        }
        for bad in ["", "a", "a@b", "@b.example", "a@.example", "a@b.example.", "<a@b.example>", "Ana <a@b.example>", "a@b.example,c@d.example", "a b@c.example", "a@b@c.example", "a@b.example\r\nBcc: c@d.example", "\"a\"@b.example"] {
            assert!(!plain_address(bad), "{bad}");
        }
    }
    #[test]
    fn redate_rewrites_folded_date_header_and_keeps_binary_body_and_mid() {
        let mut raw = b"From: Me <me@x.test>\r\nDate: Fri, 25 Dec 2026\r\n 23:30:00 -0800\r\nMessage-ID: <keep@x.test>\r\n\r\nDate: old-in-body\r\n".to_vec();
        raw.extend_from_slice(&[0xff, 0x00, 0xfe]);
        let send_ms: i64 = 1_798_905_600_000;
        let pst: i32 = -8 * 3600;
        let out = redate(&raw, send_ms, pst).expect("redate");
        let end = out.windows(4).position(|w| w == b"\r\n\r\n").expect("sep");
        let head = std::str::from_utf8(&out[..end]).expect("utf8 head");
        let expected = format!("Date: {}", rfc5322_date(send_ms, pst));
        assert!(head.contains(&expected), "head missing new date: {head}");
        assert!(!head.contains("25 Dec 2026"), "old folded date leaked: {head}");
        assert!(head.contains("Message-ID: <keep@x.test>"));
        assert_eq!(&out[end + 4..], b"Date: old-in-body\r\n\xff\x00\xfe");
    }
}
