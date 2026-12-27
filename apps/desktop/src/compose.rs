//! Composing and sending: a reply, reply all, forward or new message as a draft that saves as
//! the person types, the ten-second hold after Send that Undo reverses exactly, and what the
//! conversation shows of a message on its way (held, sent, failed, not sure).
//!
//! `Outbox` is the seam: the one place compose actions become sending work. An account of the
//! person's own goes through the engine (docs/engine.md, "Compose, hold and submission"):
//!
//! | Outbox | Engine |
//! |---|---|
//! | `begin` | `BeginDraft { account, mode, parent: the original's entry id, from: None }` → `Draft`: recipients, subject, the quoted original and From filled in by the engine |
//! | `save` | `SaveDraftParts { id, revision, fields, quote, from }`, one at a time per draft: the person's text and the quoted original apart |
//! | `sync_accounts` | `ListDrafts(account)` → `DraftIds`, then `GetDraft(id)` for each |
//! | `discard` / `undo_discard` | `DiscardDraft { id, revision }`, then `UndoDiscardDraft { id, revision }` within ten seconds |
//! | `send` | `SendDraft { id, revision }` → `Submission(Outgoing)`: held until `due_ms` |
//! | `undo_send` | `UndoSend(id)` → the exact draft |
//! | `sync_accounts` / `changed` | `ListOutgoing(account)` once, then `Outgoing(id)` for each change `Engine::subscribe_outgoing()` reports: snapshots with the conversation, fields, sender, state, failure and hold deadline, so a message on its way shows after a restart too |
//! | `ask_people` | `People { account: None, query, limit }` → recipients to complete |
//! | `check_again` | `DriveOutgoing(id)`: looks for it in Sent |
//! | `send_again` | `RetrySend(id)`, offered only once Sent has no match (`unconfirmed`) |
//!
//! The demo's accounts can't send through the engine, so for them the same calls are answered
//! here: drafts kept in the profile (`compose-drafts.json`), and sends that complete once the hold
//! is over (a recipient at fail.example is turned down and one at unclear.example is unclear, so
//! those states can be shown).
//!
//! Kept beside an engine draft, in memory: the caret, whether Cc/Bcc and the original are open,
//! what's typed but not yet a token, and the original's entry id.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::time::Instant;

use inbox_api::{Answer, Command, ComposeMode, DraftFields, Fault, Key};
use rune::TextEdit;
use serde::{Deserialize, Serialize};

/// The hold between Send and the message leaving, during which Undo takes it back.
pub const HOLD_SECS: f64 = 10.0;
/// How long a message the engine sent stays drawn in its conversation waiting for the copy the
/// conversation will show (`Outbox::outgoing_for`).
pub const COPY_WAIT_MS: i64 = 10_000;
/// How long after its hold a message nobody has taken counts as waiting rather than sending.
const WAIT_GRACE_MS: i64 = 1500;
/// How long a refusal nobody has seen is news at the next launch.
const REFUSED_NEWS_MS: i64 = 30 * 24 * 3_600_000;

/// What an account that can't send says, without blaming anyone.
/// What one paste into a recipient field may add (4N6).
const PASTE_PEOPLE: usize = 500;
const PASTE_CHARS: usize = 50_000;

/// A token quoted in a line: its first 60 characters, then "…".
pub fn shortened(t: &str) -> String {
    if t.chars().count() <= 60 { t.to_owned() } else { format!("{}…", t.chars().take(60).collect::<String>()) }
}

/// A forward's block over the original starts with this line.
pub const FORWARD_MARK: &str = "---------- Forwarded message ----------";
pub const CANT_SEND: &str = "No outgoing account is available.";
/// A refusal the server gave no reason for (7R6: a 404 was worded as the addresses' fault).
const REJECTED: &str = "The server didn't accept it and didn't say why, so nothing was sent. Try sending it again.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    New,
    Reply,
    ReplyAll,
    Forward,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::New => "New message",
            Mode::Reply => "Reply",
            Mode::ReplyAll => "Reply all",
            Mode::Forward => "Forward",
        }
    }
    fn engine(self) -> ComposeMode {
        match self {
            Mode::New => ComposeMode::New,
            Mode::Reply => ComposeMode::Reply,
            Mode::ReplyAll => ComposeMode::ReplyAll,
            Mode::Forward => ComposeMode::Forward,
        }
    }
    fn of(m: ComposeMode) -> Mode {
        match m {
            ComposeMode::New => Mode::New,
            ComposeMode::Reply => Mode::Reply,
            ComposeMode::ReplyAll => Mode::ReplyAll,
            ComposeMode::Forward => Mode::Forward,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fields {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    /// The original, quoted, below the body (replies and forwards); editable once opened.
    pub quote: String,
    /// What's typed in a recipient field but not yet a token.
    pub typing: [String; 3],
    /// The caret in the body, in bytes.
    pub caret: usize,
    pub show_cc: bool,
    /// Bcc shown too: the person asked for it (Cc Bcc, Bcc, ⌥⌘B), or it has someone. A reply
    /// all that brings a Cc shows Cc alone (round 12: an empty Bcc row asked to be filled).
    #[serde(default)]
    pub show_bcc: bool,
    pub show_quote: bool,
    pub from: String,
    /// The files going with it (Attached), in the order they were added.
    #[serde(default)]
    pub attachments: Vec<Attached>,
    /// The signature block put at the end of the body when it was begun (or From changed),
    /// as it was put: while the body still ends with it, the person hasn't touched it.
    #[serde(default)]
    pub signature: String,
    /// The subject as it was filled in ("Fwd: …"): spelling is marked in it only once the person
    /// has changed it, never in the original's words.
    #[serde(default)]
    pub given_subject: String,
    /// The original forwarded/quoted block as it was filled in, so Forward can offer Reset.
    #[serde(default)]
    pub given_quote: String,
    /// The From as it was filled in: another one is the person's choice.
    #[serde(default)]
    pub given_from: String,
    /// To, Cc and Bcc as they were filled in from the screen while the engine makes the draft: its own
    /// lists take their place, and whoever isn't there any more was taken off.
    #[serde(default)]
    pub given_people: [Vec<String>; 3],
    /// The line over the quote ("On Monday, Ben wrote:"), while the original's text isn't here to quote.
    #[serde(default)]
    pub attribution: String,
    /// The person changed what was filled in for them (someone added or taken off, the subject,
    /// the quoted text): worth keeping with no word written.
    #[serde(default)]
    pub changed: bool,
}

/// A file going with a draft. One on this computer is named by its path and never copied (a
/// pasted picture has no file of its own, so it's written into the profile once); one of a
/// forwarded message's files is named by its part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attached {
    pub name: String,
    pub bytes: u64,
    #[serde(default)]
    pub mime: String,
    pub source: Source,
    /// The file's modification time when it was added (ms since the epoch): a later one means
    /// it changed since. Only the demo's files are read again at Send; an account's are the
    /// engine's copy (`engine`), taken when attached.
    #[serde(default)]
    pub modified_ms: Option<i64>,
    /// The engine's copy, for an account's draft: its id, how it stands, when it was taken.
    #[serde(default)]
    pub engine: Option<EngineFile>,
    /// Asked of the engine and not answered yet (the copy is being taken): the request's token.
    #[serde(default)]
    pub token: Option<u64>,
}

/// A file the engine holds for a draft (`inbox_api::DraftAttachment`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineFile {
    pub id: String,
    pub state: inbox_api::AttachState,
    pub taken_ms: i64,
}

/// A file operation on an account's draft, run one at a time between its saves (each makes a
/// new revision).
#[derive(Clone, Debug)]
pub enum FileOp {
    Path { token: u64, path: PathBuf, name: String, mime: String },
    Bytes { token: u64, name: String, mime: String, bytes: Vec<u8> },
    Part { token: u64, key: Key, message: String, part: String },
    /// A file another draft holds, by the engine's ID.
    Copy { token: u64, file: String },
    Remove { id: String },
}

impl FileOp {
    fn token(&self) -> Option<u64> {
        match self {
            FileOp::Path { token, .. } | FileOp::Bytes { token, .. } | FileOp::Part { token, .. } | FileOp::Copy { token, .. } => Some(*token),
            FileOp::Remove { .. } => None,
        }
    }
    fn command(&self, draft: &str) -> Command {
        let draft = draft.to_owned();
        match self.clone() {
            FileOp::Path { path, name, mime, .. } => Command::AttachFile { draft, path, name, mime: Some(mime) },
            FileOp::Bytes { name, mime, bytes, .. } => Command::AttachBytes { draft, name, mime, bytes, id: None },
            FileOp::Part { key, message, part, .. } => Command::AttachPart { draft, key, message, part },
            FileOp::Copy { file, .. } => Command::AttachCopy { draft, file },
            FileOp::Remove { id } => Command::RemoveAttachment { draft, id },
        }
    }
}

/// An account draft's files as the engine has them, keeping where each came from as the app knew
/// it (a file's path, a forwarded part); a request not answered yet (other than `answered`)
/// stays after them. A request in `done` was answered before: a copy of its row that comes back
/// (what was written, saved from before the answer) is not one still open.
pub fn merge_files(old: &[Attached], d: &inbox_api::Draft, answered: Option<u64>, done: &HashSet<u64>) -> Vec<Attached> {
    let mut out = Vec::new();
    let mut taken_by_answer = false;
    for a in &d.attachments {
        let prev = old.iter().find(|o| o.engine.as_ref().is_some_and(|e| e.id == a.id));
        let from_answer = (prev.is_none() && !taken_by_answer).then(|| answered.and_then(|t| old.iter().find(|o| o.token == Some(t)))).flatten();
        taken_by_answer |= from_answer.is_some();
        let source = prev.or(from_answer).map(|p| p.source.clone()).unwrap_or_else(|| match &a.source {
            Some((message, part)) => Source::Forwarded { account: d.account.clone(), thread: d.thread.clone().unwrap_or_default(), message: message.clone(), part: part.clone() },
            None => Source::Copied,
        });
        out.push(Attached { name: a.name.clone(), bytes: a.size, mime: a.mime.clone(), source, modified_ms: None, engine: Some(EngineFile { id: a.id.clone(), state: a.state.clone(), taken_ms: a.taken_ms }), token: None });
    }
    out.extend(old.iter().filter(|o| o.engine.is_none() && o.token.is_some_and(|t| Some(t) != answered && !done.contains(&t))).cloned());
    out
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    File(PathBuf),
    /// A picture pasted from the clipboard, written into the profile's compose-files folder.
    Pasted(PathBuf),
    /// One of the forwarded message's own files.
    Forwarded { account: String, thread: String, message: String, part: String },
    /// A copy only the engine holds (a continued draft's file, a pasted picture).
    Copied,
}

/// How a file on this computer stands now, against when it was added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileNow {
    Here,
    Gone,
    /// Its size now.
    Changed(u64),
}

impl Attached {
    pub fn path(&self) -> Option<&Path> {
        match &self.source {
            Source::File(p) | Source::Pasted(p) => Some(p),
            Source::Forwarded { .. } | Source::Copied => None,
        }
    }
    pub fn now(&self) -> FileNow {
        // The engine's copy was taken when it was attached: moving or editing the file since
        // changes nothing sent.
        if self.engine.is_some() || self.token.is_some() {
            return FileNow::Here;
        }
        let Some(p) = self.path() else { return FileNow::Here };
        match std::fs::metadata(p) {
            Ok(m) if m.is_file() => {
                let at = modified_ms(&m);
                let moved_on = matches!((at, self.modified_ms), (Some(a), Some(b)) if a != b);
                if m.len() != self.bytes || moved_on { FileNow::Changed(m.len()) } else { FileNow::Here }
            }
            _ => FileNow::Gone,
        }
    }
    pub fn is_picture(&self) -> bool {
        self.mime.starts_with("image/")
    }
    /// The file on this computer is still the one the engine copied (or was being given).
    fn unchanged(&self) -> bool {
        let Some(m) = self.path().and_then(|p| std::fs::metadata(p).ok()).filter(std::fs::Metadata::is_file) else { return false };
        let taken = self.engine.as_ref().map(|e| e.taken_ms).or(self.modified_ms);
        m.len() == self.bytes && taken.is_none_or(|t| modified_ms(&m).is_none_or(|at| at <= t))
    }
}

/// The same file of the same message.
fn same_part(a: &Source, b: &Source) -> bool {
    matches!((a, b), (Source::Forwarded { message: m, part: p, .. }, Source::Forwarded { message: n, part: q, .. }) if m == n && p == q)
}

fn modified_ms(m: &std::fs::Metadata) -> Option<i64> {
    m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

/// A file's type from its name, for its row now and its MIME part once it can be sent.
pub fn mime_of(name: &str) -> String {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "tif" | "tiff" => "image/tiff",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "txt" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "ics" => "text/calendar",
        "eml" => "message/rfc822",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "key" => "application/vnd.apple.keynote",
        "pages" => "application/vnd.apple.pages",
        "numbers" => "application/vnd.apple.numbers",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        _ => "application/octet-stream",
    }
    .to_owned()
}

pub const MB: u64 = 1024 * 1024;

/// A file's name as it's shown and sent: direction marks and overrides (a right-to-left
/// override can make "...gnp.exe" read "...exe.png") and other control characters taken out.
pub fn shown_name(name: &str) -> String {
    let clean: String = name.chars().filter(|c| !c.is_control() && !matches!(*c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{061C}')).collect();
    if clean.trim().is_empty() { "Untitled".to_owned() } else { clean }
}


/// Whether what the person wrote (not a quoted line or forwarded block) speaks of a file.
pub fn mentions_attachment(body: &str) -> bool {
    crate::send_check::mentions_attachment(body)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub id: String,
    pub account: String,
    /// Where the account has it (the engine's Draft.server, round 8): from every answer and each
    /// DraftChange; never written to the demo's file.
    #[serde(skip)]
    pub server: inbox_api::DraftServer,
    /// On a conflict, the account's other version (the engine's DraftChange.other and
    /// Draft.other_version, round 11): Keep this one and Open the other use it.
    #[serde(skip)]
    pub other: Option<String>,
    /// What the account last had of these words (`words_key`): when the account has this
    /// revision, and when the draft is opened from the account. Words past it are only here.
    #[serde(skip)]
    pub account_words: Option<u64>,
    pub mode: Mode,
    /// The conversation it answers, as account and conversation id.
    pub thread: Option<(String, String)>,
    pub revision: i64,
    pub fields: Fields,
    /// Kept by the engine (an account of the person's own), not in the demo's file.
    #[serde(default)]
    pub engine: bool,
    /// The original's entry id (replies and forwards begun this run).
    #[serde(default)]
    pub parent: Option<String>,
    /// The conversation a reply was begun in when it has to go as a new message (its original
    /// wasn't on this computer): R there, and the reply box, continue this draft.
    #[serde(default)]
    pub begun_in: Option<(String, String)>,
    /// The Message-ID of what it answers, where only that is known (a draft of another run or device).
    #[serde(default)]
    pub answers: Option<String>,
    /// It, or the draft its words come from, was sent from elsewhere (the engine's Draft.went): it says so
    /// for as long as it stands, and Send asks.
    #[serde(default)]
    pub went: bool,
}

/// Whether the account's server has this draft's latest words. Drafts are saved to the account
/// (6W9: begun on the Mac, there on the phone), but the engine keeps them on this Mac only until
/// its draft sync lands (run/ask-engine-draft-sync.md: `Draft.server` Saved at this revision).
/// Until then every draft says it's on this Mac, and that's the truth.
pub fn on_server(d: &Draft) -> bool {
    matches!(&d.server, inbox_api::DraftServer::Saved { revision, .. } if *revision == d.revision)
}

/// The account's other version of a draft changed elsewhere: its server draft (a Drafts row the
/// account has, not this app's) nearest the time the engine saw it change. The engine doesn't
/// name it yet (asked: DraftServer::Conflict to carry its entry).
pub fn other_version(rows: &[inbox_api::DraftRow], account: &str, at_ms: i64) -> Option<String> {
    rows.iter().filter(|r| !r.local && r.account == account).min_by_key(|r| (r.date - at_ms).abs()).map(|r| r.id.clone())
}

/// Sent from another device while it was open here (the engine ended the local draft): it can't
/// be sent again, and isn't saved again.
pub fn sent_elsewhere(d: &Draft) -> bool {
    d.server == inbox_api::DraftServer::SentElsewhere
}

/// What Send asks of a message that may have gone from elsewhere already: what is known of it.
pub fn may_have_gone(d: &Draft) -> &'static str {
    if d.went { crate::words::MAY_HAVE_GONE } else { crate::words::MAYBE_SENT }
}

/// The id of a draft the engine hasn't answered for: this run's own count, from 1 at every start.
pub fn pending(id: &str) -> bool {
    id.starts_with("pending-")
}

impl Draft {
    pub fn thread_key(&self) -> Option<Key> {
        self.thread.as_ref().map(|(a, t)| Key::new(a.clone(), t.clone()))
    }
    /// Nothing the person wrote or changed: a reply's recipients and subject are filled in for
    /// them, and a forward's files are the original's.
    pub fn is_empty(&self) -> bool {
        let f = &self.fields;
        let typing = f.typing.iter().any(|t| !t.trim().is_empty());
        let added = typing || !(f.to.is_empty() && f.cc.is_empty() && f.bcc.is_empty());
        let own_files = f.attachments.iter().any(|a| self.mode != Mode::Forward || !matches!(a.source, Source::Forwarded { .. }));
        let written = f.body.strip_suffix(f.signature.as_str()).filter(|_| !f.signature.is_empty()).unwrap_or(&f.body);
        written.trim().is_empty() && !own_files && match self.mode {
            Mode::Reply | Mode::ReplyAll => !typing && !f.changed,
            Mode::Forward => !added && !f.changed,
            Mode::New => !added && f.subject.trim().is_empty(),
        }
    }
    /// Begun, but the engine hasn't answered with its id yet.
    pub fn pending(&self) -> bool {
        pending(&self.id)
    }
    /// A short name for menus: the subject, else the first recipient.
    pub fn label(&self) -> String {
        let f = &self.fields;
        if f.subject.trim().is_empty() { f.to.first().cloned().unwrap_or_else(|| "New message".to_owned()) } else { f.subject.clone() }
    }
}

/// The draft's own id, made here for a draft being begun as `local`: asked again with it (the
/// service went away, or another Mac answers now), it is the same draft. The same `local` gives the
/// same id in this run, and no other run's.
fn begin_id(local: &str) -> String {
    use std::hash::BuildHasher as _;
    static SEED: std::sync::OnceLock<std::collections::hash_map::RandomState> = std::sync::OnceLock::new();
    let seed = SEED.get_or_init(std::collections::hash_map::RandomState::new);
    // A browser's hash keys are the same on every page: this run's own random, drawn once here,
    // tells its ids from another run's.
    #[cfg(target_arch = "wasm32")]
    let page = {
        static PAGE: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
        *PAGE.get_or_init(|| (crate::web::random(), crate::web::random()))
    };
    #[cfg(target_arch = "wasm32")]
    let half = |n: u8| seed.hash_one((n, local, page));
    #[cfg(not(target_arch = "wasm32"))]
    let half = |n: u8| seed.hash_one((n, local));
    let (a, b) = (half(0), half(1));
    // Version 4, variant 1, as a UUID is.
    let a = (a & !0xF000) | 0x4000;
    let b = (b & !(0xC << 60)) | (0x8 << 60);
    format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", a >> 32, (a >> 16) & 0xFFFF, a & 0xFFFF, b >> 48, b & 0xFFFF_FFFF_FFFF)
}

/// The fields the engine keeps, the person's own text apart from the quoted original.
fn engine_fields(f: &Fields) -> DraftFields {
    DraftFields { to: f.to.clone(), cc: f.cc.clone(), bcc: f.bcc.clone(), subject: f.subject.clone(), body: f.body.clone() }
}

/// What a draft says, to tell one version from another (its line ends and edges aside).
fn said(f: &Fields) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for list in [&f.to, &f.cc, &f.bcc] {
        list.iter().map(|a| address_of(a).to_lowercase()).collect::<Vec<_>>().hash(&mut h);
    }
    for text in [&f.subject, &f.body, &f.quote] {
        text.replace('\r', "").trim().hash(&mut h);
    }
    h.finish()
}

fn said_nothing(f: &Fields) -> bool {
    f.body.trim().is_empty() && f.subject.trim().is_empty()
}

/// The engine's draft, shown: its body apart from the quoted original, with what the app keeps
/// beside it carried over from `beside`.
fn from_engine(d: inbox_api::Draft, beside: Option<&Draft>) -> Draft {
    // The engine's files (copies it took, a forward's and a continued draft's own), with what the
    // app knew of where each came from; requests still open stay.
    let files = merge_files(beside.map_or(&[][..], |b| &b.fields.attachments), &d, None, &HashSet::new());
    // Mail's line endings (a version written on the phone comes as CRLF) as the field's own, and
    // without the line break mail ends on, so what's typed at the end goes on the last line.
    // Text written here never has CRLF and keeps exactly what was typed.
    let mail_text = |t: &str| if t.contains("\r\n") { t.strip_suffix("\r\n").unwrap_or(t).replace("\r\n", "\n") } else { t.to_owned() };
    let (body, quote) = (mail_text(d.authored_body()), d.quote.replace("\r\n", "\n"));
    let mut fields = Fields { to: d.fields.to, cc: d.fields.cc, bcc: d.fields.bcc, subject: d.fields.subject, body, quote, from: d.from.unwrap_or_default(), ..Fields::default() };
    fields.attachments = files;
    if let Some(b) = beside {
        fields.signature = b.fields.signature.clone();
        fields.given_subject = b.fields.given_subject.clone();
        fields.given_quote = b.fields.given_quote.clone();
        fields.changed = b.fields.changed;
        fields.typing = b.fields.typing.clone();
        fields.caret = b.fields.caret;
        fields.show_cc = b.fields.show_cc;
        fields.show_bcc = b.fields.show_bcc;
        fields.show_quote = b.fields.show_quote;
    } else {
        fields.caret = fields.body.len();
    }
    fields.show_cc |= !fields.cc.is_empty() || !fields.bcc.is_empty();
    fields.show_bcc |= !fields.bcc.is_empty();
    let answers = d.parent_id;
    let thread = d.thread.map(|t| (d.account.clone(), t)).or_else(|| beside.and_then(|b| b.thread.clone()));
    let saved_here = matches!(&d.server, inbox_api::DraftServer::Saved { revision, .. } if *revision == d.revision);
    let other = d.other_version.clone();
    let went = d.went.is_some() || beside.is_some_and(|b| b.went);
    let mut back = Draft { went, other, account_words: None, server: d.server, id: d.id, account: d.account, mode: Mode::of(d.mode), thread, revision: d.revision, fields, engine: true, parent: beside.and_then(|b| b.parent.clone()), begun_in: beside.and_then(|b| b.begun_in.clone()), answers };
    // The account has exactly these words: an edit past them is only on this Mac. Carried over
    // from the copy beside it otherwise.
    back.account_words = if saved_here { Some(words_key(&back.fields)) } else { beside.and_then(|b| b.account_words) };
    back
}

/// A scheduled message's state: its time, or the ordinary hold once it's ten seconds or less
/// away (Send now), where Undo takes it back.
fn scheduled(s: &inbox_api::Outgoing, now_ms: i64) -> SendState {
    let at_ms = s.scheduled_ms.unwrap_or(s.due_ms);
    if at_ms - now_ms <= (HOLD_SECS * 1000.0) as i64 + 1000 { SendState::Held { due_ms: at_ms } } else { SendState::Scheduled { at_ms } }
}

/// Send later's choices: tomorrow morning, and Monday morning when that's another day (8:00 AM).
pub fn later_choices(clock: &inbox_core::LocalClock) -> Vec<(&'static str, i64)> {
    let mut out = vec![("Tomorrow morning", clock.at(1, 8, 0))];
    let weekday = i64::from(clock.civil(clock.now_ms).weekday);
    let to_monday = (7 - weekday).rem_euclid(7);
    let to_monday = if to_monday == 0 { 7 } else { to_monday };
    if to_monday > 1 {
        out.push(("Monday morning", clock.at(to_monday, 8, 0)));
    }
    out
}

/// A message's size as it's sent (round 16, 7R6): each file in base64, 57 bytes in 78 with its
/// line breaks, and the text and headers; and what the account takes in one message as sent
/// (Gmail's 35 MB; an SMTP server's SIZE, from the files' limit the engine gives).
pub fn sent_size(files: u64, text: usize) -> u64 {
    files.div_ceil(57) * 78 + text as u64 + 8 * 1024
}
pub fn sent_limit(a: &inbox_api::Account) -> Option<u64> {
    if a.info.kind == "google" {
        return Some(35 * MB);
    }
    a.send_limit.map(|files| files / 57 * 78 + 64 * 1024)
}

/// A fingerprint of a draft's words and recipients: what was sent elsewhere, and what's here.
pub fn words_key(f: &Fields) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&f.to, &f.cc, &f.bcc, f.subject.trim(), f.body.trim_end(), f.quote.trim_end()).hash(&mut h);
    h.finish()
}

/// Where the account has a draft, taken in: at this revision, the words it has are these.
pub fn note_server(d: &mut Draft, server: &inbox_api::DraftServer) {
    d.server = server.clone();
    if matches!(server, inbox_api::DraftServer::Saved { revision, .. } if *revision == d.revision) {
        d.account_words = Some(words_key(&d.fields));
    }
}

/// Whether a draft holds words the account never had (written here after its last save there,
/// or never saved there): those are kept when the account's copy was sent elsewhere (round 15).
pub fn own_words(d: &Draft) -> bool {
    !d.is_empty() && d.account_words != Some(words_key(&d.fields))
}

#[derive(Clone, Debug, PartialEq)]
pub enum SendState {
    /// In the hold until this time (ms), or being handed over ("Sending…").
    Held { due_ms: i64 },
    /// The hold is over but it can't go yet (offline, the account busy or signed out): it goes
    /// by itself when it can, and until it's handed over it can still be taken back to edit
    /// ("Waiting to send"). Not the same as sending.
    Waiting,
    Sent,
    /// The server turned it down: why, in a sentence.
    Failed(String),
    /// Handed over, but whether it arrived isn't known yet: Check again looks in Sent.
    Unclear,
    /// Looked for in Sent and not found: Send again is offered (it may arrive twice).
    NotFound,
    /// Send later (round 15): waits in the engine's outbox until this time (ms), sent then or
    /// when this Mac is next awake after it. Edit, Send now and Cancel.
    Scheduled { at_ms: i64 },
    /// Round 17: refused because a sent message looks like it (MaybeSentElsewhere): waits for the
    /// person, Send anyway (the engine's SendAnyway) or Edit (its words back as a draft).
    Maybe,
    /// Handed to the Mac that fetches its account, which sends it ("Sending from Mac Studio"): kept
    /// here until what happened there comes back through the feed. No Undo or Edit: it has left.
    Relayed { mac: String },
}

/// An email an account was sending as it is removed (`Outbox::take_sending`).
pub struct Sending {
    pub draft: Draft,
    /// The engine's id for it, to be asked back by.
    pub op: Option<i64>,
    /// Its time has come: without the engine's word nobody can say that nothing of it has left.
    pub may_have_begun: bool,
    /// It answers an invitation, which offers its answers again: never a draft.
    pub answer: bool,
    /// Already in doubt in the engine (`NotFound`, `Unclear`, `Maybe`): never asked back with
    /// UndoSend, moved to a remaining account's Drafts with `went: true` if removed, and left to
    /// `ListOutgoing` if the removal fails.
    pub in_doubt: bool,
}

#[derive(Clone, Debug)]
pub struct Outgoing {
    pub id: u64,
    /// The engine's submission id, once it has one.
    pub engine: Option<i64>,
    pub draft: Draft,
    pub state: SendState,
    pub at_ms: i64,
    /// Send waits for a save in flight (or the engine's id for a draft just begun).
    waiting: bool,
    /// Undo asked for: the draft is on its way back.
    undo: bool,
    /// The engine is handing it over (`submitting`): no longer waiting, no longer takeable.
    claimed: bool,
    asking: bool,
    next_ms: i64,
    /// Past its hold and not gone: the engine's reason and next try (`Outgoing.waiting`), for
    /// `words::waiting`. None in the hold and for the demo.
    pub why: Option<(String, Option<i64>)>,
    /// A large send going up (bytes sent, of all): Undo then cancels it (`CancelSend`).
    pub progress: Option<(u64, u64)>,
    /// Send later: the time asked for, until the engine has it (`SendLater`, not `SendDraft`).
    later: Option<i64>,
    /// Cancel on a scheduled message: back to Drafts without opening it.
    quiet: bool,
    /// It's with another Mac than the one the app is on: it goes from there, and nothing here can
    /// change it meanwhile.
    pub away: Option<Away>,
    /// The engine's newest send of this same draft before this one: an earlier try, taken back or
    /// refused, whose fate isn't this one's.
    after: i64,
    /// Send now asked for: the time it was scheduled for, and how often it was asked.
    sooner: Option<(i64, u8)>,
}

/// The Mac that has a message on its way.
#[derive(Clone, Debug)]
pub struct Away {
    server: String,
    pub mac: String,
    /// Its id there; None when its Send went unanswered.
    engine: Option<i64>,
}

impl Outgoing {
    /// Past its hold and not gone: why, in words.
    pub fn waits_for(&self, mail: &crate::mail::Mail) -> String {
        let trouble = mail.directory().account(&self.draft.account).and_then(|a| a.trouble.as_ref());
        self.why.as_ref().map_or_else(|| "Waiting to send".to_owned(), |(r, n)| crate::words::waiting_with(trouble, r, *n, mail.clock()))
    }
    /// The account to sign in again before this goes: trying it now can't help. None where the
    /// provider turns the sign-in down for something else than the password.
    pub fn sign_in(&self, mail: &crate::mail::Mail) -> Option<String> {
        let account = &self.draft.account;
        let fine = crate::words::password_is_fine(mail.directory().account(account).and_then(|a| a.trouble.as_ref()));
        (self.state == SendState::Waiting && self.away.is_none() && !fine && self.why.as_ref().is_some_and(|(r, _)| r == "signIn")).then(|| account.clone())
    }
    /// The engine's id, on whichever Mac has it.
    pub fn engine_id(&self) -> Option<i64> {
        self.engine.or(self.away.as_ref().and_then(|a| a.engine))
    }
    /// Undo was asked for: it's on its way back to a draft, not to the recipient.
    pub fn undoing(&self) -> bool {
        self.undo
    }
}

/// Whether an account can be written from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Can {
    Yes,
    /// A Google account that's read-only for now: offered, and the first try asks to allow
    /// changes.
    Allow,
    No,
}

pub fn can_compose(dir: &crate::mail::dir::Dir, account: &str) -> Can {
    dir.account(account).map_or(Can::No, can_account)
}

/// Whether an account can send: the demo's always (here), the person's own when the engine says
/// `can_send`; a read-only Google account is offered and asks to allow changes first.
pub fn can_account(a: &inbox_api::Account) -> Can {
    if a.info.kind == "synthetic" || a.rights.can_send {
        Can::Yes
    } else if a.info.kind == "google" && a.write_rights.upgrade {
        Can::Allow
    } else {
        Can::No
    }
}

/// The addresses a draft can go from (account, address, label), grouped by account: the account
/// in view (`first`) first, then the rest in the sidebar's order; within one, its own address
/// first, then its default, then the others as the provider lists them (113). A reply stays with
/// its account.
pub fn senders(dir: &crate::mail::dir::Dir, d: &Draft, first: Option<&str>) -> Vec<(String, String, String)> {
    let shared = shared_names(dir);
    let mut accounts: Vec<_> = dir.accounts.iter().filter(|a| can_account(a) == Can::Yes && (d.mode == Mode::New || a.info.id == d.account)).collect();
    accounts.sort_by_key(|a| Some(a.info.id.as_str()) != first);
    let mut out = Vec::new();
    for a in accounts {
        if a.info.kind == "synthetic" {
            if let Some(addr) = &a.info.address {
                out.push((a.info.id.clone(), addr.clone(), addr.clone()));
            }
            continue;
        }
        let own = a.info.address.clone().unwrap_or_default();
        let mut ids: Vec<_> = a.identities.iter().filter(|i| i.verified && unusable(dir, &a.info.id, &i.address).is_none()).collect();
        ids.sort_by_key(|i| (!i.address.eq_ignore_ascii_case(&own), !i.default));
        for i in ids {
            out.push((a.info.id.clone(), i.address.clone(), sender_label(&shared, &i.address, &i.name)));
        }
    }
    out
}

/// The address a draft of `account`'s goes from until the engine names its From: the account's
/// default send-as address, else its own (as the engine picks for a new message).
pub fn default_sender(dir: &crate::mail::dir::Dir, account: &str) -> Option<String> {
    let a = dir.accounts.iter().find(|a| a.info.id == account)?;
    a.identities.iter().find(|i| i.default && i.verified).map(|i| i.address.clone()).or_else(|| a.info.address.clone()).filter(|x| !x.trim().is_empty())
}

/// Names two or more of the person's addresses share (lowercased): an address with one of
/// them is shown as the address alone, since the name can't say which.
fn shared_names(dir: &crate::mail::dir::Dir) -> HashSet<String> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for a in &dir.accounts {
        for i in a.identities.iter().filter(|i| i.verified) {
            if !seen.iter().any(|(x, _)| x.eq_ignore_ascii_case(&i.address)) {
                seen.push((i.address.clone(), i.name.trim().to_lowercase()));
            }
        }
    }
    let mut shared = HashSet::new();
    for (k, (_, n)) in seen.iter().enumerate() {
        if !n.is_empty() && seen[k + 1..].iter().any(|(_, m)| m == n) {
            shared.insert(n.clone());
        }
    }
    shared
}

/// "Name <address>" when the name is the address's own among the person's, else the address.
fn sender_label(shared: &HashSet<String>, address: &str, name: &str) -> String {
    let n = name.trim();
    if n.is_empty() || shared.contains(&n.to_lowercase()) { address.to_owned() } else { format!("{n} <{address}>") }
}

/// What a notice names a message by: its subject, else who it's to.
pub fn named(d: &Draft) -> Option<String> {
    (!d.fields.subject.trim().is_empty()).then(|| d.fields.subject.clone()).or_else(|| {
        let all: Vec<String> = d.fields.to.iter().chain(&d.fields.cc).chain(&d.fields.bcc).map(|t| display_name(t).unwrap_or_else(|| address_of(t).to_owned())).collect();
        let first = all.first()?.clone();
        Some(if all.len() > 1 { format!("to {first} and {} more", all.len() - 1) } else { format!("to {first}") })
    })
}

/// An address of the person's, as the reader names it: "me" when it's `account`'s, "me · beta"
/// when it's another account's; None for anyone else.
pub fn own_name(dir: &crate::mail::dir::Dir, address: &str, account: &str) -> Option<String> {
    let mine = |a: &&inbox_api::Account| a.info.address.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(address)) || a.identities.iter().any(|i| i.address.eq_ignore_ascii_case(address));
    // This account first: an address that is also another account's send-as is this one's.
    let owner = dir.accounts.iter().find(|a| a.info.id == account).filter(mine).or_else(|| dir.accounts.iter().find(mine))?;
    Some(if owner.info.id == account { "me".to_owned() } else { format!("me · {}", account_name(dir, &owner.info.id)) })
}

/// A row of From's list: what tells this address from its account's others first. When the
/// account's addresses all share the part before the @, the domain
/// leads ("postbox.example") with the whole address after it; otherwise the label as it is.
/// (text, the whole address when it's not the text.)
pub fn list_label(dir: &crate::mail::dir::Dir, account: &str, address: &str, label: &str) -> (String, Option<String>) {
    let local = |a: &str| a.split('@').next().unwrap_or(a).to_lowercase();
    let mine = dir.account(account).map(|a| a.identities.iter().map(|i| i.address.clone()).collect::<Vec<_>>()).unwrap_or_default();
    let shared = mine.len() > 1 && mine.iter().all(|a| local(a) == local(address));
    match address.split_once('@') {
        Some((_, domain)) if shared => (domain.to_owned(), Some(address.to_owned())),
        _ => (label.to_owned(), None),
    }
}

/// Whether the person says themselves which addresses an account has: a mail server can't (IMAP).
/// Google's list is Google's (with an app password too: Gmail would send from the sign-in address
/// all the same), and an account another computer fetches is changed there.
pub fn takes_addresses(a: &inbox_api::Account) -> bool {
    a.info.kind == "imap" && a.rights.can_send && a.server.as_deref().is_some_and(|host| !inbox_api::rewrites_from(host))
}

/// iCloud's: Apple shows the aliases on a page of its own.
pub fn is_icloud(a: &inbox_api::Account) -> bool {
    a.info.kind == "imap" && a.server.as_deref().is_some_and(|host| host.trim_end_matches('.').eq_ignore_ascii_case("imap.mail.me.com"))
}

/// Why a typed address can't be kept as one more of the account's.
pub fn own_address_problem(dir: &crate::mail::dir::Dir, account: &str, typed: &str) -> Option<&'static str> {
    if !inbox_mail::plain_address(typed) {
        return Some(crate::words::OWN_ADDRESS_WHOLE);
    }
    let is = |v: &str| v.trim().eq_ignore_ascii_case(typed);
    if own_addresses_of(dir, account).iter().any(|v| is(v)) {
        return Some(crate::words::OWN_ADDRESS_HERE);
    }
    let elsewhere = dir.accounts.iter().filter(|a| a.info.id != account).any(|a| a.info.address.as_deref().is_some_and(is) || is(&a.info.owner));
    elsewhere.then_some(crate::words::OWN_ADDRESS_ELSEWHERE)
}

/// The IMAP accounts' addresses whose last message went out under another one (account, address), and
/// when it was sent: the server puts its own in place of one it doesn't let the account send from,
/// without a word.
pub fn rewritten(dir: &crate::mail::dir::Dir) -> Vec<(String, String, i64)> {
    let mut out = Vec::new();
    for a in dir.accounts.iter().filter(|a| a.info.kind == "imap") {
        for f in a.identity_facts.iter().filter(|f| f.passed == Some(false) && f.why.as_deref() == Some("rewritten")) {
            out.extend(f.checked_ms.map(|at| (a.info.id.clone(), f.address.clone(), at)));
        }
    }
    out
}

/// Whether the server turned down the last message from this address of an IMAP account. It can still
/// be chosen: once the provider allows it, the next message goes, and this with it.
pub fn refused_before(dir: &crate::mail::dir::Dir, account: &str, address: &str) -> bool {
    dir.account(account).is_some_and(|a| a.info.kind == "imap" && a.identity_facts.iter().any(|f| f.passed == Some(false) && f.why.as_deref() == Some("refused") && f.address.eq_ignore_ascii_case(address)))
}

/// Why an address of the person's can't be used in From (round 16): the engine's fact
/// (`Account.identity_facts` `unusable`, its round 12: "notVerified", "goneFromAccount"), else what
/// it lists ("notVerified" for an identity it marks unverified, "goneFromAccount" for an address a
/// draft has that the account no longer lists).
pub fn unusable(dir: &crate::mail::dir::Dir, account: &str, address: &str) -> Option<&'static str> {
    let a = dir.account(account)?;
    if address.is_empty() {
        return None;
    }
    if a.info.kind == "imap" {
        // Never said to be theirs (a draft written in another program), or taken off the account since
        // the draft was written: the engine wouldn't send from it.
        let here = a.identities.is_empty() || a.identities.iter().any(|i| i.verified && i.address.eq_ignore_ascii_case(address)) || a.info.address.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(address));
        return (!here).then_some("notConfirmed");
    }
    if a.info.kind != "google" {
        return None;
    }
    if let Some(f) = a.identity_facts.iter().find(|f| f.address.eq_ignore_ascii_case(address)) {
        return f.unusable;
    }
    if a.identities.is_empty() {
        return None;
    }
    match a.identities.iter().find(|i| i.address.eq_ignore_ascii_case(address)) {
        Some(i) if !i.verified => Some("notVerified"),
        Some(_) => None,
        None if a.info.address.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(address)) => None,
        None => Some("goneFromAccount"),
    }
}

/// The addresses From's list shows but can't take, with why (an account's, beside its usable ones).
pub fn unusable_senders(dir: &crate::mail::dir::Dir, d: &Draft) -> Vec<(String, String, &'static str)> {
    let mut out = Vec::new();
    for a in dir.accounts.iter().filter(|a| can_account(a) == Can::Yes && (d.mode == Mode::New || a.info.id == d.account)) {
        for i in a.identities.iter() {
            if let Some(why) = unusable(dir, &a.info.id, &i.address) {
                out.push((a.info.id.clone(), i.address.clone(), why));
            }
        }
    }
    out
}

/// An account's name where it heads its addresses in From's list.
pub fn account_name(dir: &crate::mail::dir::Dir, id: &str) -> String {
    dir.account(id).map(|a| if a.info.name.trim().is_empty() { a.info.address.clone().unwrap_or_default() } else { a.info.name.clone() }).unwrap_or_default()
}

/// Every send-as address the person can write from, across accounts: (account, address,
/// label), for Settings' signatures. The demo's accounts send from their one address. `only`: one
/// account's, also those another account has too.
pub fn identities(dir: &crate::mail::dir::Dir, only: Option<&str>) -> Vec<(String, String, String)> {
    let shared = shared_names(dir);
    let mut out: Vec<(String, String, String)> = Vec::new();
    for a in dir.accounts.iter().filter(|a| only.is_none_or(|x| x == a.info.id)) {
        if can_account(a) != Can::Yes {
            continue;
        }
        let mut push = |address: &str, name: &str| {
            if !out.iter().any(|(_, x, _)| x.eq_ignore_ascii_case(address)) {
                let label = sender_label(&shared, address, name);
                out.push((a.info.id.clone(), address.to_owned(), label));
            }
        };
        if a.info.kind == "synthetic" {
            if let Some(addr) = &a.info.address {
                push(addr, "");
            }
            continue;
        }
        for i in a.identities.iter().filter(|i| i.verified) {
            push(&i.address, &i.name);
        }
    }
    out
}

/// Every address that is the person's: each account's address and sign-in, and every send-as
/// identity (verified or not), lowercased. A reply never goes to these.
pub fn own_addresses(dir: &crate::mail::dir::Dir) -> Vec<String> {
    let mut out = Vec::new();
    for a in &dir.accounts {
        out.extend(a.info.address.iter().cloned());
        if a.info.owner.contains('@') {
            out.push(a.info.owner.clone());
        }
        out.extend(a.identities.iter().map(|i| i.address.clone()));
    }
    out.iter().map(|a| a.trim().to_lowercase()).collect()
}

/// Whether the reader holds only the start of a message's text: it shows so much of a long one.
pub fn cut_here(m: &inbox_api::ReaderMessage) -> bool {
    m.header.clipped || m.text_cut.is_some()
}

/// The addresses of one account of the person's (its address, sign-in and send-as identities),
/// lowercased: what a reply from that account leaves out of its To and Cc. The person's other
/// accounts stay where the original had them (a Cc stays a Cc, never moved into To), so each
/// mailbox gets the reply once and its conversation reads whole, as Gmail and the engine's own
/// draft do (round 14: the app took every account's out, the engine only the sending one's).
pub fn own_addresses_of(dir: &crate::mail::dir::Dir, account: &str) -> Vec<String> {
    let mut out = Vec::new();
    for a in dir.accounts.iter().filter(|a| a.info.id == account) {
        out.extend(a.info.address.iter().cloned());
        if a.info.owner.contains('@') {
            out.push(a.info.owner.clone());
        }
        out.extend(a.identities.iter().map(|i| i.address.clone()));
    }
    out.iter().map(|a| a.trim().to_lowercase()).collect()
}

/// A reply's To and Cc without the person in them: their own addresses come out, Cc loses
/// what To has and repeats, and when nobody is left in To (a reply to their own message) it
/// goes to that message's own recipients (`original`), themselves only when there's no one else.
pub fn without_own(to: &mut Vec<String>, cc: &mut Vec<String>, own: &[String], original: &[String]) {
    let is_own = |t: &String| own.iter().any(|o| o.eq_ignore_ascii_case(address_of(t)));
    let first_own = to.iter().chain(cc.iter()).find(|t| is_own(t)).cloned();
    to.retain(|t| !is_own(t));
    if to.is_empty() {
        to.extend(original.iter().filter(|t| !is_own(t)).cloned());
    }
    if to.is_empty()
        && let Some(me) = first_own
    {
        to.push(me);
    }
    let mut seen: HashSet<String> = to.iter().map(|t| address_of(t).to_lowercase()).collect();
    cc.retain(|t| !is_own(t) && seen.insert(address_of(t).to_lowercase()));
}

/// A reply's subject with "Re: " in front, a forward's with "Fwd: ", unless it already starts
/// so (any case; "Fw:" counts). Other languages' prefixes ("AW:", "SV:", "回复:") are the
/// sender's and stay, after ours.
pub fn prefixed(mode: Mode, subject: &str) -> String {
    let s = subject.trim();
    let starts = |p: &str| s.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p));
    match mode {
        Mode::Reply | Mode::ReplyAll if !starts("re:") => format!("Re: {s}"),
        Mode::Forward if !(starts("fwd:") || starts("fw:")) => format!("Fwd: {s}"),
        _ => s.to_owned(),
    }
}

/// A quote's first line when it's an attribution ("… wrote:").
fn attribution(quote: &str) -> Option<&str> {
    let line = quote.split('\n').next()?;
    line.trim_end().ends_with("wrote:").then_some(line)
}

/// The "Subject:" line of a forwarded-message block.
fn said_subject(quote: &str) -> Option<&str> {
    quote.split('\n').take(6).find(|l| l.starts_with("Subject:"))
}

/// `quote` with its "Subject:" line as the engine has it: the message's own, where the screen had the
/// conversation's title, which can be another message's. None where it's the same.
fn own_subject(quote: &str, engine: &Fields) -> Option<String> {
    let ours = said_subject(quote).filter(|_| quote.starts_with(FORWARD_MARK))?;
    let own = engine.subject.strip_prefix("Fwd: ").unwrap_or(&engine.subject);
    let theirs = said_subject(&engine.quote).map_or_else(|| format!("Subject: {own}"), str::to_owned);
    (ours != theirs).then(|| quote.replacen(&format!("\n{ours}\n"), &format!("\n{theirs}\n"), 1))
}

/// How much of a message stands when something about it comes late.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stands {
    /// Open, or closed before its mail was here: what the person changed.
    Changed,
    /// Who gets it was chosen (`to_choice`), and what the person changed.
    People,
    /// Sent, closed, or begun again from its own words: everything it says.
    All,
}

/// Whom the person hides, by address: who is in Bcc, and an address typed there still.
fn hidden(f: &Fields) -> HashSet<String> {
    let typed = tokens(&f.typing[2]);
    f.bcc.iter().chain(typed.iter().filter(|t| valid(address_of(t)))).map(|t| address_of(t).trim().to_lowercase()).collect()
}

/// Nobody hidden stands in To or Cc as well.
fn out_of_sight(f: &mut Fields, hidden: &HashSet<String>) {
    for list in [&mut f.to, &mut f.cc] {
        list.retain(|t| !hidden.contains(&address_of(t).trim().to_lowercase()));
    }
}

/// The one rule for what comes late: the mail a message answers, read out after it was begun, or the
/// engine's draft of it. What the person has done stands; `theirs` fills in only what is empty or as the
/// app had filled it in (`given_…`), and nobody leaves Bcc by it.
/// The files and the words themselves aren't its business.
fn late(mine: &Fields, theirs: &Fields, mode: Mode, stands: Stands) -> Fields {
    let filled = &mine.given_people;
    let mut f = mine.clone();
    let plain = |t: &str| t.replace('\r', "").trim_end().to_owned();
    let untouched = |now: &str, given: &str| if stands == Stands::All { now.is_empty() && given.is_empty() } else { plain(now) == plain(given) };
    let at = |t: &String| address_of(t).trim().to_lowercase();
    let hide = hidden(mine);
    if stands == Stands::Changed {
        // Whoever was filled in and isn't there any more was taken off, or moved to another field.
        let off: Vec<String> = filled.iter().zip([&mine.to, &mine.cc, &mine.bcc]).flat_map(|(was, now)| was.iter().map(at).filter(|a| !now.iter().any(|t| at(t) == *a))).collect();
        for ((list, theirs), filled) in [(&mut f.to, &theirs.to), (&mut f.cc, &theirs.cc), (&mut f.bcc, &theirs.bcc)].into_iter().zip(filled) {
            let now = std::mem::take(list);
            // Everyone taken off: a Reply-To of theirs doesn't come instead.
            let emptied = !filled.is_empty() && filled.iter().all(|t| off.contains(&at(t)));
            *list = theirs.iter().filter(|t| !emptied && !off.contains(&at(t))).cloned().collect();
            for t in now {
                if !filled.contains(&t) && !list.iter().any(|x| at(x) == at(&t)) {
                    list.push(t);
                }
            }
        }
    }
    out_of_sight(&mut f, &hide);
    one_each(&mut f.to, &mut f.cc, &mut f.bcc);
    if !theirs.from.is_empty() && (f.from.is_empty() || untouched(&f.from, &f.given_from)) {
        f.from.clone_from(&theirs.from);
        f.given_from.clone_from(&theirs.from);
    }
    if !theirs.subject.trim().is_empty() && untouched(&f.subject, &f.given_subject) {
        // A reply says Re:, a forward Fwd:, once (the engine keeps the original's subject).
        f.subject = prefixed(mode, &theirs.subject);
        f.given_subject.clone_from(&f.subject);
    }
    if f.attribution.is_empty() {
        f.attribution.clone_from(&theirs.attribution);
    }
    if mode == Mode::Forward && f.quote.starts_with(FORWARD_MARK) {
        // A forward keeps the screen's block (From, Date, Subject, then the text, unquoted). Its subject
        // is the message's own, which the engine knows; the screen had the conversation's title, which
        // can be another message's.
        if (f.given_quote.is_empty() || said_subject(&f.quote) == said_subject(&f.given_quote))
            && let Some(quote) = own_subject(&f.quote, theirs)
        {
            if let Some(given) = own_subject(&f.given_quote, theirs) {
                f.given_quote = given;
            }
            f.quote = quote;
        }
    } else if !theirs.quote.trim().is_empty() && untouched(&f.quote, &f.given_quote) {
        // The engine's quoted text, under the screen's attribution where there is one: it names the
        // person ("On 24 Nov, Alex Kim wrote:"), the engine's the bare header.
        let ours = attribution(&f.quote).or(Some(f.attribution.as_str()).filter(|a| !a.is_empty()));
        let quote = match (ours, attribution(&theirs.quote)) {
            (Some(ours), Some(theirs_line)) => format!("{ours}{}", &theirs.quote[theirs_line.len()..]),
            _ => theirs.quote.clone(),
        };
        f.given_quote.clone_from(&quote);
        f.quote = quote;
    }
    f
}

/// `late` for a message nobody has open: its files are the engine's too (a forward's come with its draft,
/// and nobody has seen them to take one off), with those added here meanwhile, already among them.
fn as_written(old: &Fields, engine: &Fields, mode: Mode) -> Fields {
    let mut f = late(old, engine, mode, Stands::All);
    let own = std::mem::take(&mut f.attachments);
    f.attachments.clone_from(&engine.attachments);
    f.attachments.extend(own.into_iter().filter(|a| a.engine.is_none() && a.token.is_none()));
    f
}

/// Why a message's files keep it from going: Ok while they are on their way, the words for one that
/// can't be had. None once they are all here.
fn files_open(d: &Draft) -> Option<Result<(), String>> {
    use inbox_api::AttachState::{Failed, Fetching};
    let state = |a: &Attached| a.engine.as_ref().map(|e| e.state.clone());
    if let Some(a) = d.fields.attachments.iter().find(|a| matches!(state(a), Some(Failed { .. }))) {
        return Some(Err(crate::words::file_not_fetched(&a.name)));
    }
    d.fields.attachments.iter().any(|a| matches!(state(a), Some(Fetching { .. }))).then_some(Ok(()))
}

/// Recipients are a set keyed by address (trimmed, any case): one token each across To, Cc and
/// Bcc, the first kept (To before Cc before Bcc, and in a field the earlier one, which is the one
/// with the name when the engine's list repeats a bare address).
pub fn one_each(to: &mut Vec<String>, cc: &mut Vec<String>, bcc: &mut Vec<String>) {
    let mut seen: HashSet<String> = HashSet::new();
    for list in [to, cc, bcc] {
        // Within a field the named form wins over a bare one, wherever it stands.
        let named: HashSet<String> = list.iter().filter(|t| display_name(t).is_some()).map(|t| address_of(t).trim().to_lowercase()).collect();
        list.retain(|t| {
            let key = address_of(t).trim().to_lowercase();
            if display_name(t).is_none() && named.contains(&key) {
                return false;
            }
            seen.insert(key)
        });
    }
}

/// An address as typed, checked: one @, something before it, a dotted domain after.
pub fn valid(address: &str) -> bool {
    let a = address.trim();
    let Some((local, domain)) = a.rsplit_once('@') else { return false };
    !local.is_empty() && !local.contains(char::is_whitespace) && !local.contains('@') && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.') && !domain.contains(char::is_whitespace)
}

/// The address in "Name <address>" or a bare address.
pub fn address_of(token: &str) -> &str {
    match (token.rfind('<'), token.rfind('>')) {
        (Some(a), Some(b)) if a < b => &token[a + 1..b],
        _ => token.trim(),
    }
}

/// Where a list of recipients splits: commas, semicolons and line ends outside quotes, angle
/// brackets and parentheses (`"Doe, Jo" <jo@x.com>` is one).
fn top_level_splits(text: &str) -> Vec<usize> {
    let (mut quoted, mut angle, mut paren) = (false, 0i32, 0i32);
    let mut out = Vec::new();
    let mut esc = false;
    for (i, c) in text.char_indices() {
        if std::mem::take(&mut esc) {
            continue;
        }
        match c {
            '\\' if quoted => esc = true,
            '"' => quoted = !quoted,
            '<' if !quoted => angle += 1,
            '>' if !quoted => angle = (angle - 1).max(0),
            '(' if !quoted => paren += 1,
            ')' if !quoted => paren = (paren - 1).max(0),
            ',' | ';' | '\n' | '\r' if !quoted && angle == 0 && paren == 0 => out.push(i),
            _ => {}
        }
    }
    out
}

/// An address with what people paste around it taken off: "mailto:", brackets, quotes, and
/// the full stop or comma of the sentence it came from.
fn bare(a: &str) -> String {
    let a = a.trim();
    let a = a.strip_prefix("mailto:").or_else(|| a.strip_prefix("MAILTO:")).unwrap_or(a);
    a.trim_matches(|c: char| matches!(c, '<' | '>' | '(' | ')' | '"' | '\'' | '[' | ']') || c.is_whitespace())
        .trim_end_matches(['.', ',', ';', ':'])
        .to_owned()
}

/// A display name as people mean it: surrounding quotes (double or single) off, backslash
/// escapes undone (`"Ivan \"The\" Terrible"` reads Ivan "The" Terrible).
pub fn unquote(name: &str) -> String {
    let n = name.trim();
    let n = n.strip_prefix('"').and_then(|x| x.strip_suffix('"')).or_else(|| n.strip_prefix('\'').and_then(|x| x.strip_suffix('\''))).unwrap_or(n);
    let mut out = String::with_capacity(n.len());
    let mut esc = false;
    for c in n.chars() {
        if esc {
            out.push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else {
            out.push(c);
        }
    }
    out.trim().to_owned()
}

/// The name a token shows: its display name, unquoted, or None for a bare address.
pub fn display_name(token: &str) -> Option<String> {
    let at = token.rfind('<')?;
    let n = unquote(&token[..at]);
    (!n.is_empty()).then_some(n)
}

/// "Name <address>", the name quoted (and its quotes escaped) when it holds a comma or another
/// character a header would read as structure.
fn mailbox(name: &str, address: &str) -> String {
    let name = unquote(name);
    if name.is_empty() || name.eq_ignore_ascii_case(address) {
        return address.to_owned();
    }
    if name.contains([',', ';', ':', '@', '<', '>', '(', ')', '[', ']', '"', '\\']) {
        format!("\"{}\" <{address}>", name.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        format!("{name} <{address}>")
    }
}

/// What a piece of a recipient list is made of.
enum Bit<'a> {
    /// `"Doe, Jo"`, with its quotes.
    Quoted(&'a str),
    /// What stands in `<…>`.
    Angle(&'a str),
    /// What stands in `(…)`.
    Aside(&'a str),
    Word(&'a str),
}
fn bits(c: &str) -> Vec<Bit<'_>> {
    let mut out = Vec::new();
    let mut rest = c.trim_start();
    while let Some(first) = rest.chars().next() {
        let close = match first {
            '"' => {
                let mut esc = false;
                rest.char_indices().skip(1).find(|(_, c)| if std::mem::take(&mut esc) { false } else { esc = *c == '\\'; *c == '"' }).map(|(i, _)| i)
            }
            '<' => rest.find('>'),
            '(' => rest.find(')'),
            _ => None,
        };
        let end = match close {
            Some(at) => {
                out.push(match first {
                    '"' => Bit::Quoted(&rest[..=at]),
                    '<' => Bit::Angle(&rest[1..at]),
                    _ => Bit::Aside(&rest[1..at]),
                });
                at + 1
            }
            // A word ends where a bracket begins: "Ana<ana@example.com>".
            None => {
                let at = rest.char_indices().skip(1).find(|(_, c)| c.is_whitespace() || matches!(c, '<' | '(')).map_or(rest.len(), |(i, _)| i);
                out.push(Bit::Word(&rest[..at]));
                at
            }
        };
        rest = rest[end..].trim_start();
    }
    out
}

/// Several people in one piece, with nothing but words between them ("ana@a.example and
/// bob@b.example", "Ana <ana@a.example> Bob <bob@b.example>"): each of them, with the name that stands
/// before the address or in brackets after it. None where it names one at most.
fn several(c: &str) -> Option<Vec<String>> {
    let named = |w: &str| w.chars().next().is_some_and(|c| c.is_uppercase() || !c.is_ascii());
    let mut out: Vec<String> = Vec::new();
    let mut name: Vec<&str> = Vec::new();
    // The last one came without a name, or as a bare address that may turn out to be one.
    let (mut nameless, mut word) = (false, false);
    for bit in bits(c) {
        match bit {
            Bit::Angle(a) if valid(&bare(a)) => {
                let address = bare(a);
                // "ana@a.example <ana@a.example>": the address as its own name.
                if word && name.is_empty() && out.last().is_some_and(|x| x.eq_ignore_ascii_case(&address)) && let Some(shown) = out.pop() {
                    out.push(mailbox(&shown, &address));
                } else {
                    out.push(mailbox(&name.join(" "), &address));
                }
                name.clear();
                (nameless, word) = (false, false);
            }
            Bit::Word(w) if valid(&bare(w)) => {
                out.push(mailbox(&name.join(" "), &bare(w)));
                (nameless, word) = (name.is_empty(), name.is_empty());
                name.clear();
            }
            // "Choir (ana@a.example)": the address itself. After another one it is a remark on that.
            Bit::Aside(a) if !word && valid(&bare(a)) => {
                out.push(mailbox(&name.join(" "), &bare(a)));
                name.clear();
                nameless = false;
            }
            Bit::Aside(a) => {
                if nameless && !a.contains('@') && let Some(address) = out.pop() {
                    out.push(mailbox(a, &address));
                }
                (nameless, word) = (false, false);
            }
            Bit::Quoted(q) => {
                name = vec![q];
                word = false;
            }
            // Only the words right before an address are its name, and "and" is none.
            Bit::Word(w) if named(w) => {
                name.push(w);
                word = false;
            }
            Bit::Word(_) | Bit::Angle(_) => {
                name.clear();
                word = false;
            }
        }
    }
    (out.len() > 1).then_some(out)
}

/// One piece of a recipient list as a token, or several when it names several.
fn chunk_tokens(chunk: &str) -> Vec<String> {
    let c = chunk.trim();
    if c.is_empty() {
        return Vec::new();
    }
    if let Some(all) = several(c) {
        return all;
    }
    // "Name <address>"
    if let (Some(a), Some(b)) = (c.rfind('<'), c.rfind('>'))
        && a < b
    {
        let address = bare(&c[a + 1..b]);
        return vec![mailbox(&c[..a], &address)];
    }
    // "address (Name)"
    if let (Some(a), Some(b)) = (c.find('('), c.rfind(')'))
        && a < b
        && valid(&bare(&c[..a]))
    {
        return vec![mailbox(&c[a + 1..b], &bare(&c[..a]))];
    }
    let words: Vec<&str> = c.split_whitespace().collect();
    let addresses: Vec<String> = words.iter().map(|w| bare(w)).collect();
    if words.len() > 1 && addresses.iter().all(|a| valid(a)) {
        return addresses;
    }
    // "Ana Ruiz ana@example.com": a name (capitalised words), then the address. A sentence
    // around an address ("Write to hal@example.com.") gives just the address.
    let named = |w: &&str| w.chars().next().is_some_and(|c| c.is_uppercase() || !c.is_ascii());
    if words.len() > 1 && valid(&addresses[words.len() - 1]) && words[..words.len() - 1].iter().all(named) && !addresses[..words.len() - 1].iter().any(|a| a.contains('@')) {
        return vec![mailbox(&words[..words.len() - 1].join(" "), &addresses[words.len() - 1])];
    }
    if let Some(at) = addresses.iter().rposition(|a| valid(a)) {
        return vec![addresses[at].clone()];
    }
    let one = bare(c);
    vec![if valid(&one) { one } else { c.to_owned() }]
}

/// Recipients in any form people type or paste them: "Name <a@b>", bare addresses, lists split
/// by commas, semicolons, line ends or spaces, "a@b (Name)", mailto: links, a column or two
/// copied from a spreadsheet (a name cell and an address cell on each line), quoted names with
/// commas in them. Each address once, the first spelling kept.
pub fn parse_recipients(text: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out: Vec<String> = Vec::new();
    // Line by line: a line with tabs is a spreadsheet's row (a name and an address in their
    // cells, or several addresses), any other line a list.
    for line in text.split('\n') {
        if !line.contains('\t') {
            out.extend(parse_list(line));
            continue;
        }
        let cells: Vec<&str> = line.split('\t').map(str::trim).filter(|c| !c.is_empty()).collect();
        let (addr, names): (Vec<&str>, Vec<&str>) = cells.iter().partition(|c| valid(&bare(c)));
        if addr.len() == 1 && names.iter().all(|n| !n.contains(['@', ',', ';'])) {
            out.push(mailbox(&names.join(" "), &bare(addr[0])));
        } else if !cells.iter().any(|c| c.contains('@')) {
            // A header row ("Name", "Email"), or an empty one.
        } else {
            for c in cells {
                out.extend(parse_list(c));
            }
        }
    }
    let mut seen = HashSet::new();
    out.retain(|t| seen.insert(address_of(t).to_lowercase()));
    out
}

/// A list on one line: split on commas and semicolons outside quotes and brackets.
fn parse_list(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    for at in top_level_splits(text).into_iter().chain(std::iter::once(text.len())) {
        out.extend(chunk_tokens(&text[start..at]));
        start = (at + 1).min(text.len());
    }
    out
}

/// Splits typed recipients into tokens (`parse_recipients`).
pub fn tokens(text: &str) -> Vec<String> {
    parse_recipients(text)
}

/// What's typed in a recipient field, as the tokens it already makes and what's still being
/// typed: everything before the last comma, semicolon or line end outside quotes, plus a last
/// piece that's plainly finished ("Name <a@b>").
pub fn split_typing(text: &str) -> (Vec<String>, String) {
    let splits = top_level_splits(text);
    let Some(&last) = splits.last() else {
        let t = text.trim();
        return if t.ends_with('>') && t.contains('<') && valid(address_of(t)) { (parse_recipients(t), String::new()) } else { (Vec::new(), text.to_owned()) };
    };
    (parse_recipients(&text[..last]), text[last + 1..].trim_start().to_owned())
}

/// Why sending (or starting a draft) didn't work, in a sentence.
fn why(f: &Fault) -> String {
    match f {
        Fault::Provider(p) if p.reason == "fromNotVerified" => "This From address isn't verified in Gmail, so it can't send yet. Choose another From.".to_owned(),
        // The engine's round 12: an address the account had in From that Gmail no longer lists.
        Fault::Provider(p) if p.reason == "fromGone" => "This From address is no longer an address of this account. Choose another From.".to_owned(),
        Fault::Provider(p) if matches!(p.reason, "fromNotConfirmed" | "fromRewritten") => crate::words::FROM_NOT_CONFIRMED.to_owned(),
        Fault::Provider(p) if p.reason == "smtpTestRequired" => CANT_SEND.to_owned(),
        // Over the account's send_limit (the line by the files said so before Send).
        Fault::Provider(p) if p.reason == "messageTooLarge" => "Its files are over what this account can send in one message. Remove some files, or send them in two messages.".to_owned(),
        Fault::Provider(p) if matches!(p.reason, "attachmentNotReady" | "attachmentsNotReady") => crate::words::FILE_NOT_READY.to_owned(),
        // The engine checks its own copy of each file (taken when it was attached) before sending
        // (round 5): the person's original isn't involved, and nothing was sent.
        Fault::Provider(p) if p.reason == "attachmentDamaged" => crate::words::FILE_COPY_DAMAGED.to_owned(),
        Fault::Provider(p) if p.reason == "attachmentMissing" => crate::words::FILE_COPY_MISSING.to_owned(),
        Fault::Invalid => "One of the addresses can't be used. Check the recipients.".to_owned(),
        f => crate::mail::dir::sentence(*f).to_owned(),
    }
}

/// The most people one message goes to, and the longest subject, in bytes: the engine's limits.
const MOST_PEOPLE: usize = 100;
const LONGEST_SUBJECT: usize = 2048;

/// What an engine request was for.
#[derive(Clone, Debug)]
pub enum Ask {
    Begin { local: String },
    Save { id: String },
    /// The engine's revision of a draft whose save went unanswered (the service went away) or
    /// came from an older one (it was edited on another device): then what's written is saved.
    Reread { id: String },
    /// Whether a draft that couldn't be read again is gone (its account's drafts).
    Gone { id: String },
    /// Whether a send that went unanswered began: what's on its way from its account.
    Unsure { out: u64 },
    Discard,
    Send { out: u64 },
    Undo { out: u64 },
    /// Round 18: an invitation's answer taken back (Undo, or a changed answer in its place):
    /// no draft comes of it. `replaced`: a later answer took its place.
    TakeBack { out: u64, replaced: bool },
    Poll { out: u64 },
    Drive { out: u64 },
    Retry { out: u64 },
    /// A rejected message: its draft, back in the engine as it was.
    Recover { out: u64 },
    List(String),
    Get,
    ListOut,
    /// A change the subscription reported for a message not followed yet.
    Adopt,
    /// The draft of a message refused with nobody looking: whether its words still wait as they
    /// were sent. `news`: its key (`refusal`), when it hasn't been said and isn't long ago.
    Refused { why: String, fields: Box<inbox_api::DraftFields>, news: Option<String> },
    /// The account's sends, for the answers the last run asked for and never heard back about.
    Answers { account: String },
    UndoDiscard,
    People { query: String },
    /// The name the engine knows for an address committed bare (pasted, or typed then a comma).
    Name { address: String },
    /// The original of a reply begun as `local`, fetched so the engine can begin it again.
    Original { local: String },
    /// "Try now": the account checked at once. Nothing to do with the answer.
    Check,
    /// The image senders' list, asked for or changed.
    Images,
    /// A file operation on a draft (`FileOp`); the token of an attach.
    Files { id: String, token: Option<u64> },
    /// How much of an account's Sent is from each of its addresses (Settings' signature order).
    SentCounts,
    /// FlushDraft: nothing to do with the answer.
    Flush,
    /// "Keep this one": the other version kept as its own draft first (ContinueDraft), then this
    /// one saved over the account's copy (ResolveDraft): neither loses a word.
    KeepOther { id: String },
    /// ResolveDraft's answer.
    Resolve { id: String },
    /// The account's drafts, to find the other version of a draft changed elsewhere: kept as
    /// its own draft first ("Keep this one"), or opened ("Open the other").
    FindOther { id: String, account: String, at_ms: i64, open: bool },
    /// Stopping a large send going up.
    Cancel { out: u64 },
}

impl Ask {
    /// Answered from the profile on this computer (headless runs wait for these).
    pub fn local(&self) -> bool {
        !matches!(self, Ask::Drive { .. } | Ask::Retry { .. } | Ask::Original { .. } | Ask::Check | Ask::Files { .. } | Ask::Cancel { .. })
    }
}

/// What another device is doing (or did) with a draft kept here. Never closes, locks,
/// rereads, or overwrites an open draft: only shows one quiet line and guards Send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ElsewhereSend {
    Sending,
    Scheduled { due_ms: i64 },
    Maybe,
    Gone,
}

/// What the app should show for an engine answer.
#[derive(Debug)]
pub enum Happened {
    /// The engine made the draft begun as `local`, filling in what it knows. `again`: it was begun for
    /// words that were there before, and they stand as they are.
    Began { local: String, draft: Draft, again: bool },
    /// The engine can't begin it from its original now, and what that means: said where it's written.
    Without { id: String, words: String },
    /// The engine couldn't begin it.
    NotBegun { local: String, why: String },
    /// Undo returned the draft as it was before Send.
    Back(Draft),
    /// It didn't send: back as a draft, with why.
    Failed(Draft, String),
    /// The same of one said before, or refused long ago: its row in Drafts says so, and no
    /// notice does.
    StillNotSent(Draft, String),
    /// Whether it arrived isn't known.
    Unclear(u64),
    /// Undo came too late: it's on its way.
    TooLate(u64),
    /// Sent again: a new hold of this many seconds.
    HeldAgain(u64, f64),
    /// Found on its way after a restart, still in its hold for this many seconds.
    Resumed(u64, f64),
    /// Round 18: an invitation's answer in its hold: what it is ("Accepted"), for this many
    /// seconds.
    Answered(u64, &'static str, f64),
    /// Round 18: an invitation's answer taken back by Undo (the engine's id): unanswered again.
    TakenBack(i64),
    /// The server refused an invitation's answer (the engine's id, its subject, and why).
    AnswerRefused { eid: i64, subject: String, why: String },
    /// An invitation's answer that never went, found at the next start: the invitation's title.
    AnswerLost { subject: String },
    /// It has gone: its subject.
    Gone(String),
    /// The hold is over and it's waiting to be able to go: its subject.
    Waiting(String),
    /// It can't go until its account is signed in again: the account, and its subject.
    NeedsSignIn { account: String, subject: String },
    /// One plain line for the notice.
    Note(String),
    /// One quiet line under the message being written.
    Line(String),
    /// An account draft's files as the engine now has them; `token` is the attach just answered.
    Files { id: String, token: Option<u64>, list: Vec<Attached> },
    /// A file couldn't be attached (or taken off).
    FileRefused { id: String, token: Option<u64>, fault: Fault },
    /// Where a draft is saved changed (the engine's DraftChange).
    Server(String, inbox_api::DraftServer),
    /// Another device began, scheduled, or canceled a send of this draft.
    ElsewhereSend(String),
    /// "Keep this one": the other version was kept as its own draft (its subject).
    KeptOther(String),
    /// Already sent from elsewhere: its conversation (account, id) and the sent message, and
    /// whether words only here were kept as a new draft.
    SentElsewhere { thread: Option<(String, String)>, entry: Option<String>, kept: bool },
    /// "Open the other": the account's version of a draft changed elsewhere, to continue.
    OpenOther { account: String, entry: String, conversation: Option<String> },
}

/// Why a file couldn't be attached to an account's draft, in a sentence with its name.
fn attach_refused(f: &Fault, name: &str) -> String {
    let template = match f {
        Fault::Provider(p) if p.reason == "attachmentTooLarge" => "“{name}” is over the 64 MB one file can be, so it isn't attached.",
        Fault::Provider(p) if p.reason == "tooManyAttachments" => "“{name}” isn't attached: a message can carry 100 files.",
        Fault::Provider(p) if p.reason == "diskFull" => concat!("There isn't room on ", mac!(), " to keep a copy of “{name}”, so it isn't attached."),
        Fault::Provider(p) if p.reason == "fileUnreadable" => "“{name}” couldn't be read, so it isn't attached.",
        Fault::Offline => "“{name}” couldn't be fetched: the server can't be reached. Try again when it can.",
        _ => "“{name}” couldn't be attached. Try attaching it again.",
    };
    crate::words::fill(template, &[("name", name)])
}

/// The server says a mailbox has no room left (not that the day's sending is used up).
fn mailbox_full(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    !t.contains("sending") && (t.contains("5.2.2") || ["over quota", "quota exceeded", "mailbox full", "mailbox is full", "out of storage"].iter().any(|w| t.contains(w)))
}

/// Why the server turned a message down, in the app's words. The server's own text is shown as
/// plain text, on one line.
fn failure_words(f: Option<&inbox_api::SendFailure>) -> String {
    use inbox_api::SendFailure as F;
    match f {
        Some(F::RecipientRefused) => "The server refused a recipient address.".to_owned(),
        Some(F::MessageTooLarge) => "The message is larger than the server allows.".to_owned(),
        Some(F::SignInNeeded) => crate::words::SIGN_IN_TO_SEND.to_owned(),
        Some(F::ServerSaidNo { code: None, text }) if text == inbox_api::PASSWORD_UNREAD => crate::mail::dir::sentence(Fault::Credentials).to_owned(),
        Some(F::SenderNotAllowed) => crate::words::SENDER_REFUSED.to_owned(),
        Some(F::SubmissionDisabled) => crate::words::MS_SMTP_OFF.to_owned(),
        Some(F::RateLimited { retry_after }) => crate::words::plural(retry_after.map_or(1, |s| s.div_ceil(60).max(1) as usize), "The server asked Aplos Mail to wait before sending more. Try again in a minute.", "The server asked Aplos Mail to wait before sending more. Try again in {n} minutes."),
        Some(F::ServerSaidNo { text, .. }) if mailbox_full(text) => crate::words::SEND_FULL.to_owned(),
        Some(F::ServerSaidNo { text, .. }) if !text.trim().is_empty() => {
            // Its words, without the reply code ahead of them ("550 5.7.1").
            let words: Vec<&str> = text.split_whitespace().skip_while(|w| w.trim_end_matches('-').chars().all(|c| c.is_ascii_digit() || c == '.')).collect();
            let line: String = words.join(" ").chars().take(160).collect();
            if line.is_empty() { REJECTED.to_owned() } else { format!("The server refused the message: “{line}”.") }
        }
        _ => REJECTED.to_owned(),
    }
}

pub struct Outbox {
    /// Per account, the Mac that fetches it when that isn't this one: where a relayed message goes.
    pub relays: HashMap<String, String>,
    file: Option<PathBuf>,
    /// The profile: account drafts' files are kept in it (compose-attachments.json), pasted
    /// pictures in compose-files.
    dir: Option<PathBuf>,
    /// What this app keeps of an account draft that the engine doesn't, by draft id.
    files: HashMap<String, Local>,
    drafts: Vec<Draft>,
    pub outgoing: Vec<Outgoing>,
    /// Round 18: invitation answers on their way, by the engine's id: the invitation (its
    /// message) and what the answer is, in the hold's words. Undo takes one back; a changed
    /// answer takes the held one's place.
    answers: HashMap<i64, (String, &'static str)>,
    /// Round 18: conversations of messages sent with files, this session: their rows are marked
    /// from the first frame (Mail::set_sent_files).
    sent_files: Vec<Key>,
    /// The last draft discarded and when its Undo runs out (ms): the engine's is deleted then.
    discarded: Option<(Draft, i64)>,
    seq: u64,
    queue: Vec<(Command, Ask)>,
    /// The mail is the service's, which comes back when it goes away: a request it left
    /// unanswered is asked again where that's safe.
    pub comes_back: bool,
    /// Drafts the server the app is on may not have (it was on another one when they were written):
    /// the next save puts the whole of each there.
    carry: HashSet<String>,
    /// Files being copied from another draft: the token, and the file's ID there.
    copies: HashMap<u64, String>,
    /// The server the app is on ("" for this Mac's own, until the first move names it).
    on: String,
    /// What each draft said when it was last saved on each server it went to: one with an older
    /// version is given the newest when the app is back on it.
    held: HashMap<String, HashMap<String, u64>>,
    /// What the save on its way said, until it's answered.
    sent_said: HashMap<String, u64>,
    /// Drafts whose revision was read again and whose save hasn't been answered since.
    reread: HashSet<String>,
    /// What this app knows each engine draft to have said (read from the engine, or saved to it),
    /// the last few: anything else it's found saying was written on another device.
    known: HashMap<String, std::collections::VecDeque<u64>>,
    /// What the engine said last that each draft says.
    confirmed: HashMap<String, u64>,
    saving: HashSet<String>,
    again: HashSet<String>,
    /// Drafts begun again whose fields are kept once the engine has made them.
    keep: HashSet<String>,
    /// Drafts dropped before the engine made them.
    drop: HashSet<String>,
    /// The engine's newest send of each draft, as far as it said.
    subs: HashMap<String, i64>,
    /// The engine's sends that committed or went out, by their id: the draft, and what it said.
    gone_out: HashMap<i64, (String, u64)>,
    /// Drafts currently held (10s undo window) or scheduled to send from another device.
    sending_elsewhere: HashMap<String, (i64, ElsewhereSend)>,
    /// Replies and forwards begun before the mail they answer was read (`App::begin_waiting`).
    waits: HashSet<String>,
    /// Messages with something written that the engine couldn't begin.
    unbegun: HashSet<String>,
    /// When (ms) a forward was last refused because its original can't be read.
    refused_at: HashMap<String, i64>,
    /// What a message that wasn't open has to say when it's opened: that its original can't be had.
    untold: HashMap<String, String>,
    /// Pairs of drafts that belong together after a failed removal (the other device's taken-back
    /// version and the newer words typed here): draft id -> (partner id, is_written_here).
    twins: HashMap<String, (String, bool)>,
    /// Words the last run left that the engine may not have (`Kept`), until they are taken up.
    kept: Vec<Kept>,
    /// What of this run is written there now, and since when (ms) a save has gone unanswered.
    kept_now: Vec<u8>,
    unanswered: Option<i64>,
    /// It's been so long that they are written down.
    slow: bool,
    /// The engine's id a message was begun with in the run before, by its own.
    begun: HashMap<String, String>,
    /// Messages of that run being begun again: what they say stands.
    brought: HashSet<String>,
    /// The draft a crash left words of, by the id it has now.
    crashed: Option<String>,
    /// Why messages the engine hasn't made yet came back from sending.
    came_back: HashMap<String, String>,
    /// Those of them that were to be sent: said once the engine has answered, for one may have gone.
    unsent: HashSet<String>,
    /// Drafts of that run the engine doesn't list any more, asked for by their own id.
    asked_back: HashMap<String, Kept>,
    /// Messages whose people the person has settled, by sending them or by typing somebody and closing:
    /// the mail they answer adds nobody when it comes.
    settled_for: HashSet<String>,
    /// The drafts each account has, as it last said.
    lists: HashMap<String, HashSet<String>>,
    listed: HashSet<String>,
    /// Replies the engine couldn't begin once, waiting for their original.
    retried: HashSet<String>,
    happened: Vec<Happened>,
    /// People matching what's typed in a recipient field: (name, address), and the query.
    pub people: Vec<(String, String)>,
    pub people_query: String,
    /// Of `people`, the addresses the impostor guard would doubt (lowercased): ones with the name
    /// of someone the person writes to at another address, never written to themselves (W7).
    people_doubt: Vec<String>,
    /// Names found for addresses committed bare: (address, name), until applied.
    named: Vec<(String, String)>,
    /// The demo's drafts file couldn't be written the last time (a full disk, a read-only
    /// folder): closing a draft says so instead of "Draft saved".
    pub write_failed: std::cell::Cell<bool>,
    /// The engine's "always show images" senders (Settings › Images), once it has answered.
    pub image_senders: Option<Vec<inbox_api::ImageSender>>,
    /// The list changed since the app last took it (`take_images`).
    images_changed: bool,
    /// Drafts to save to the account at once once their last save is answered (the composer
    /// closed: FlushDraft after it, never before, so the account gets the last words).
    flush_wanted: HashSet<String>,
    /// The seconds a waiting message's line counts down from, as last drawn.
    countdown: Option<i64>,
    /// Messages in Sent from each send-as address (lowercased), as the engine counted them when
    /// Settings last opened: its signature rows go in order of use (round 12).
    pub sent_counts: std::collections::BTreeMap<String, usize>,
    /// File operations on account drafts not sent yet, by draft id, in order.
    file_ops: Vec<(String, FileOp)>,
    /// File requests taken back before they were answered: their files come off when they are.
    cancelled: HashSet<u64>,
    /// Messages whose account needs signing in again, said.
    told_sign_in: HashSet<u64>,
    /// Sent without a copy in Sent, and said so.
    told_unfiled: HashSet<u64>,
    /// Sends said to be unclear, so each is said once.
    told_unclear: HashSet<u64>,
    /// Refused sends looked into in this run, by the engine's number.
    told_refused: HashSet<i64>,
    /// Refusals a notice has said, in any run (`refusal`), oldest first: each is said once.
    refusals: Vec<String>,
    /// Answers asked for in this run, and those the last one left without an outcome.
    asked: Vec<Asked>,
    asked_before: Vec<Asked>,
    /// Accounts whose sends were looked through again for those, once.
    asking_answers: HashSet<String>,
    /// File requests answered, taken or refused.
    files_done: HashSet<u64>,
    token: u64,
}

/// What this app keeps of account drafts that the engine doesn't, by draft id, in the profile.
const FILES_FILE: &str = "compose-local.json";
/// The refusals said (`Outbox::refusals`), beside the profile, and how many are kept.
const REFUSALS_FILE: &str = "compose-refused.json";
const REFUSALS_KEPT: usize = 200;
/// Invitation answers asked for and not heard back about (`Asked`), beside the profile.
const ANSWERS_FILE: &str = "compose-answers.json";
/// Messages with words the engine may not have (`Kept`), beside the profile.
const KEPT_FILE: &str = "compose-waiting.json";
/// How often a forward whose original can't be read is asked for again while it's written.
const ASK_AGAIN_MS: i64 = 5_000;
/// How long a save goes unanswered before its words are written there too.
const UNANSWERED_MS: i64 = 400;

/// A message the engine hasn't made or saved yet (its mail isn't read out, the service is slow or away),
/// as it was last typed. The app may be closed before it is: kept, so the next run has it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Kept {
    draft: Draft,
    /// Send was pressed, and it hadn't gone to the engine.
    #[serde(default)]
    sent: bool,
    /// The id it was asked for with: asked again with it, it's the same draft.
    #[serde(default)]
    begun: Option<String>,
    /// What this app knows the engine to have of it, or to be getting (`Outbox::known`): a draft found
    /// saying one of these wasn't written by anybody else.
    #[serde(default)]
    known: Vec<u64>,
    /// Why it came back from sending, if it did: Drafts goes on saying it.
    #[serde(default)]
    why: Option<String>,
}

/// The engine has given up on an answer well within this, so one it doesn't list by then is lost.
const ANSWER_GIVEN_UP_MS: i64 = 120_000;

/// An invitation's answer on its way to the engine. The app may be closed before it says how it
/// went: kept, so the next run can tell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Asked {
    account: String,
    thread: String,
    message: String,
    subject: String,
    at_ms: i64,
}
/// One refused send of one draft: sent again and refused again is news again. The draft's id is
/// in it because another Mac's service numbers its sends from 1 too.
fn refusal(draft: &str, send: i64) -> String {
    format!("{draft} {send}")
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Local {
    #[serde(default)]
    attachments: Vec<Attached>,
    #[serde(default)]
    begun_in: Option<(String, String)>,
    #[serde(default)]
    signature: String,
    #[serde(default)]
    given_subject: String,
    #[serde(default)]
    given_quote: String,
    #[serde(default)]
    changed: bool,
}
/// Where pasted pictures are written, in the profile.
pub const PASTED_DIR: &str = "compose-files";

/// Writes f whole or not at all: a .tmp beside it, synced, renamed over it. A full disk leaves
/// the last good file, never an empty one.
/// A debug build's record of saving, for the crash proof (INBOX_TEST_SAVE_LOG=FILE): one line
/// per change to the open draft ("edit" and the message's length), per save sent to the engine
/// ("send") and per save the store confirmed ("saved"), each after the wall clock in ms, written
/// and flushed at once so a kill leaves it whole up to the moment.
fn save_log(line: impl FnOnce() -> String) {
    if !cfg!(debug_assertions) {
        return;
    }
    thread_local! {
        static LOG: std::cell::RefCell<Option<Option<std::fs::File>>> = const { std::cell::RefCell::new(None) };
    }
    LOG.with_borrow_mut(|log| {
        let file = log.get_or_insert_with(|| inbox_api::lab_var_os!("INBOX_TEST_SAVE_LOG").and_then(|p| std::fs::OpenOptions::new().create(true).append(true).open(p).ok()));
        if let Some(f) = file {
            use std::io::Write as _;
            let ms = inbox_core::time::since_epoch().as_millis();
            let _written = writeln!(f, "{ms} {}", line());
        }
    });
}

fn write_whole(f: &Path, bytes: &[u8]) -> bool {
    let tmp = f.with_extension("tmp");
    let written = std::fs::File::create(&tmp).and_then(|mut file| {
        use std::io::Write as _;
        file.write_all(bytes)?;
        file.sync_all()
    });
    match written.and_then(|()| std::fs::rename(&tmp, f)) {
        Ok(()) => true,
        Err(_) => {
            let _removed = std::fs::remove_file(&tmp);
            false
        }
    }
}

/// Pasted pictures no draft names any more (sent, discarded, removed), a week after they were
/// written: the folder is the app's own, nothing else lives there.
fn tidy_pasted(dir: Option<&Path>, files: &HashMap<String, Local>, drafts: &[Draft]) {
    let Some(dir) = dir else { return };
    let Ok(entries) = std::fs::read_dir(dir.join(PASTED_DIR)) else { return };
    let named: HashSet<PathBuf> = files
        .values()
        .flat_map(|l| l.attachments.iter())
        .chain(drafts.iter().flat_map(|d| d.fields.attachments.iter()))
        .filter_map(|a| match &a.source {
            Source::Pasted(p) => Some(p.clone()),
            _ => None,
        })
        .collect();
    let week = std::time::Duration::from_secs(7 * 24 * 3600);
    for e in entries.flatten() {
        let p = e.path();
        let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|age| age > week);
        if old && !named.contains(&p) {
            let _removed = std::fs::remove_file(&p);
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    drafts: Vec<Draft>,
}

const UNDO_MS: i64 = (crate::mail::NOTICE_SECS * 1000.0) as i64;

impl Outbox {
    /// The demo's drafts, kept in `profile`.
    pub fn open(profile: Option<&Path>) -> Outbox {
        let file = profile.map(|p| p.join("compose-drafts.json"));
        let drafts = file.as_ref().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice::<Saved>(&b).ok()).map(|s| s.drafts).unwrap_or_default();
        let dir = profile.map(Path::to_path_buf);
        let files: HashMap<String, Local> = dir.as_ref().and_then(|d| std::fs::read(d.join(FILES_FILE)).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let asked_before = dir.as_ref().and_then(|d| std::fs::read(d.join(ANSWERS_FILE)).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let refusals = dir.as_ref().and_then(|d| std::fs::read(d.join(REFUSALS_FILE)).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let kept_now = dir.as_ref().and_then(|d| std::fs::read(d.join(KEPT_FILE)).ok()).unwrap_or_default();
        let kept: Vec<Kept> = serde_json::from_slice(&kept_now).unwrap_or_default();
        let named: Vec<Draft> = drafts.iter().chain(kept.iter().map(|k| &k.draft)).cloned().collect();
        tidy_pasted(dir.as_deref(), &files, &named);
        Outbox { relays: HashMap::new(), file, dir, files, drafts, outgoing: Vec::new(), answers: HashMap::new(), sent_files: Vec::new(), discarded: None, seq: 0, queue: Vec::new(), comes_back: false, carry: HashSet::new(), copies: HashMap::new(), on: String::new(), held: HashMap::new(), sent_said: HashMap::new(), reread: HashSet::new(), known: HashMap::new(), confirmed: HashMap::new(), saving: HashSet::new(), again: HashSet::new(), keep: HashSet::new(), drop: HashSet::new(), subs: HashMap::new(), gone_out: HashMap::new(), sending_elsewhere: HashMap::new(), waits: HashSet::new(), unbegun: HashSet::new(), untold: HashMap::new(), twins: HashMap::new(), refused_at: HashMap::new(), kept, kept_now, unanswered: None, slow: false, begun: HashMap::new(), brought: HashSet::new(), crashed: None, came_back: HashMap::new(), unsent: HashSet::new(), asked_back: HashMap::new(), settled_for: HashSet::new(), lists: HashMap::new(), listed: HashSet::new(), retried: HashSet::new(), happened: Vec::new(), people: Vec::new(), people_query: String::new(), people_doubt: Vec::new(), named: Vec::new(), write_failed: std::cell::Cell::new(false), image_senders: None, images_changed: false, sent_counts: std::collections::BTreeMap::new(), flush_wanted: HashSet::new(), countdown: None, file_ops: Vec::new(), cancelled: HashSet::new(), files_done: HashSet::new(), told_sign_in: HashSet::new(), told_unfiled: HashSet::new(), told_unclear: HashSet::new(), told_refused: HashSet::new(), refusals, asked: Vec::new(), asked_before, asking_answers: HashSet::new(), token: 0 }
    }

    /// The profile folder, where pasted pictures go.
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Keeps what the engine doesn't of an account draft (its files; the conversation a reply
    /// that has to go as new was begun in) beside the profile, so it comes back after a quit or
    /// a restart; writes only when it changed.
    fn keep_files(&mut self, d: &Draft) {
        if !d.engine {
            return;
        }
        let now = Local { attachments: d.fields.attachments.iter().filter(|a| a.engine.is_none() && a.token.is_none()).cloned().collect(), begun_in: d.begun_in.clone(), signature: d.fields.signature.clone(), given_subject: d.fields.given_subject.clone(), given_quote: d.fields.given_quote.clone(), changed: d.fields.changed };
        if self.files.get(&d.id).unwrap_or(&Local::default()) == &now {
            return;
        }
        if now == Local::default() {
            self.files.remove(&d.id);
        } else {
            self.files.insert(d.id.clone(), now);
        }
        self.write_files();
    }

    fn forget_files(&mut self, id: &str) {
        if self.files.remove(id).is_some() {
            self.write_files();
        }
    }

    fn write_files(&self) {
        let Some(dir) = &self.dir else { return };
        if let Ok(b) = serde_json::to_vec(&self.files) {
            let _kept = write_whole(&dir.join(FILES_FILE), &b);
        }
    }

    /// An engine draft as this app shows it: with the files kept for it.
    fn with_files(&self, mut d: Draft) -> Draft {
        if let Some(l) = self.files.get(&d.id) {
            if d.fields.attachments.is_empty() {
                d.fields.attachments = l.attachments.clone();
            }
            if d.thread.is_none() && d.begun_in.is_none() {
                d.begun_in = l.begun_in.clone();
            }
            if d.fields.signature.is_empty() {
                d.fields.signature = l.signature.clone();
            }
            if d.fields.given_subject.is_empty() {
                d.fields.given_subject = l.given_subject.clone();
            }
            if d.fields.given_quote.is_empty() {
                d.fields.given_quote = l.given_quote.clone();
            }
            d.fields.changed |= l.changed;
        }
        d
    }

    fn write(&self) {
        let Some(f) = &self.file else { return };
        let demo: Vec<Draft> = self.drafts.iter().filter(|d| !d.engine).cloned().collect();
        if let Ok(b) = serde_json::to_vec(&Saved { drafts: demo }) {
            self.write_failed.set(!write_whole(f, &b));
        }
    }

    /// The engine requests to submit, and what each is for.
    /// One of the engine's drafts, for the app's own tests.
    #[cfg(test)]
    pub(crate) fn has_draft(&mut self, id: &str) {
        let mut d = tests::draft(id, Mode::New);
        d.engine = true;
        self.drafts.push(d);
    }

    pub fn take_queue(&mut self) -> Vec<(Command, Ask)> {
        std::mem::take(&mut self.queue)
    }
    /// Requests that couldn't go yet, before the ones made since.
    pub fn put_back(&mut self, mut rest: Vec<(Command, Ask)>) {
        rest.append(&mut self.queue);
        self.queue = rest;
    }
    pub fn take_happened(&mut self) -> Vec<Happened> {
        std::mem::take(&mut self.happened)
    }

    /// Takes only pending `Happened::Began` events, leaving every other event in order for its
    /// own pump (so adopting a detached draft never flushes unrelated notices early).
    pub fn take_began(&mut self) -> Vec<Happened> {
        let mut began = Vec::new();
        let mut rest = Vec::with_capacity(self.happened.len());
        for h in std::mem::take(&mut self.happened) {
            if matches!(h, Happened::Began { .. }) {
                began.push(h);
            } else {
                rest.push(h);
            }
        }
        self.happened = rest;
        began
    }

    /// A token for a file request.
    pub fn next_token(&mut self) -> u64 {
        self.token += 1;
        self.token
    }

    /// Runs a file operation on an account's draft: now, or after the save or file operation in
    /// flight (each makes a new revision), or once the draft is begun.
    pub fn file_op(&mut self, draft: &str, op: FileOp) {
        self.file_ops.push((draft.to_owned(), op));
        self.next_file_op(draft);
    }

    /// A file request taken back before it was answered: its file comes off when it is.
    pub fn cancel_file(&mut self, token: u64) {
        let before = self.file_ops.len();
        self.file_ops.retain(|(_, op)| op.token() != Some(token));
        if self.file_ops.len() == before {
            self.cancelled.insert(token);
        }
    }

    /// Sends the draft's next file operation when nothing else is in flight for it; true when one
    /// went.
    /// Reads an account draft's files again (`GetDraft` through `Ask::Files`): a forwarded or
    /// saved draft's part turns Ready or Failed in the engine without a new revision, so while
    /// one is Fetching the composer asks (`Composer::poll_files`). Not while a save or a file
    /// operation is under way for it.
    pub fn refresh_files(&mut self, id: &str) -> bool {
        if self.saving.contains(id) || id.starts_with("pending-") {
            return false;
        }
        self.saving.insert(id.to_owned());
        self.queue.push((Command::GetDraft(id.to_owned()), Ask::Files { id: id.to_owned(), token: None }));
        true
    }

    fn next_file_op(&mut self, id: &str) -> bool {
        if self.saving.contains(id) || id.starts_with("pending-") {
            return false;
        }
        let Some(at) = self.file_ops.iter().position(|(d, _)| d == id) else { return false };
        let (_, op) = self.file_ops.remove(at);
        self.queue.push((op.command(id), Ask::Files { id: id.to_owned(), token: op.token() }));
        self.saving.insert(id.to_owned());
        true
    }

    /// A save or file operation for `id` answered: its next file operation, else a save asked
    /// for meanwhile, else the sends waiting on it.
    fn settled(&mut self, id: &str) {
        if self.next_file_op(id) {
            return;
        }
        if self.again.remove(id) {
            self.queue_save(id);
            return;
        }
        for out in self.waiting_on(id) {
            self.try_send(out);
        }
    }

    /// Asks the engine about the senders whose images always show: `ImageSenders`,
    /// `AllowImages` or `ForbidImages`, each answered with the whole list.
    pub fn images(&mut self, c: Command) {
        self.queue.push((c, Ask::Images));
    }
    /// The image senders' list, when it changed since the last time.
    pub fn take_images(&mut self) -> Option<&[inbox_api::ImageSender]> {
        if !std::mem::take(&mut self.images_changed) {
            return None;
        }
        self.image_senders.as_deref()
    }

    /// Save to the account now (the composer closed or the draft was set aside), after the save
    /// in flight, if any.
    pub fn flush(&mut self, id: &str) {
        if !self.find_mut(id).is_some_and(|d| d.engine) {
            return;
        }
        if self.saving.contains(id) || self.again.contains(id) {
            self.flush_wanted.insert(id.to_owned());
        } else {
            self.queue.push((Command::FlushDraft { id: id.to_owned() }, Ask::Flush));
        }
    }

    /// A draft the engine ended (sent from another device): forgotten here, without a discard.
    pub fn forget(&mut self, id: &str) {
        self.drafts.retain(|x| x.id != id);
        self.write();
    }

    /// The account's drafts asked for, to find the other version of `id` (changed elsewhere at
    /// `at_ms`): kept as its own draft, or opened.
    pub fn find_other(&mut self, id: &str, account: &str, at_ms: i64, open: bool) {
        self.queue.push((Command::DraftRows { account: Some(account.to_owned()), limit: 100 }, Ask::FindOther { id: id.to_owned(), account: account.to_owned(), at_ms, open }));
    }

    /// A draft changed elsewhere: the account checked at once, so its other version is here by
    /// the time the person chooses.
    pub fn check_account(&mut self, account: &str) {
        self.queue.push((Command::CheckNow(Some(account.to_owned())), Ask::Check));
    }

    /// "Keep this one" with a conflict: the account's other version continued as its own draft,
    /// then this one saved over the account's copy (the KeepOther answer queues it).
    pub fn keep_other(&mut self, id: &str, account: &str, entry: &str) {
        self.queue.push((Command::ContinueDraft { account: account.to_owned(), entry: entry.to_owned() }, Ask::KeepOther { id: id.to_owned() }));
    }

    /// A draft opened from the account (continued): its words are the account's.
    pub fn from_account(&mut self, id: &str) {
        if let Some(x) = self.find_mut(id) {
            x.account_words = Some(words_key(&x.fields));
        }
    }

    /// The account's copy was sent elsewhere and the engine ended this draft: what was written
    /// here past the account's words is kept as a new draft (returned), the rest goes. `kept`: the
    /// engine has made that draft already.
    pub fn ended_elsewhere(&mut self, mut d: Draft, kept: Option<String>) -> Option<Draft> {
        // A new message's words stay a new message, and not one in the conversation of the sent one,
        // where no page shows it.
        if d.mode == Mode::New {
            d.thread = None;
        }
        // Send asks from now on, whatever is written in it: what it was made from went.
        d.went = true;
        // The engine already ended it: nothing to discard there.
        self.drafts.retain(|x| x.id != d.id);
        self.forget_files(&d.id);
        save_log(|| format!("ended-elsewhere kept={}", own_words(&d)));
        if let Some(id) = kept {
            let d = Draft { id: id.clone(), server: inbox_api::DraftServer::Local, account_words: None, other: None, ..d };
            self.drafts.retain(|x| x.id != id);
            self.drafts.push(d.clone());
            self.keep_files(&d);
            // What was typed here since the engine last had it.
            self.queue_save(&id);
            return Some(d);
        }
        // The engine had just this, as it confirmed last, and kept none of it: it went, or was the account's
        // already. With a save or a file still under way nobody knows, and the words stay.
        let under_way = self.saving.contains(&d.id) || self.again.contains(&d.id) || self.file_ops.iter().any(|(x, _)| *x == d.id) || d.fields.attachments.iter().any(|a| a.engine.is_none());
        let its = !under_way && self.confirmed.get(&d.id) == Some(&said(&d.fields));
        if its || !own_words(&d) && (!under_way || d.is_empty()) {
            return None;
        }
        let from = (!d.fields.from.is_empty()).then(|| d.fields.from.clone());
        let mut kept = d;
        kept.server = inbox_api::DraftServer::Local;
        kept.account_words = None;
        kept.other = None;
        // (Without the message it answers it becomes a new one: `again`.)
        if kept.parent.is_none() {
            kept.thread = None;
        }
        Some(self.again(kept, from))
    }

    /// "Keep it" (deleted elsewhere): saved to the account again, as a new copy.
    pub fn resolve(&mut self, id: &str) {
        self.queue.push((Command::ResolveDraft { id: id.to_owned(), keep: inbox_api::DraftKeep::Local }, Ask::Resolve { id: id.to_owned() }));
    }

    /// The engine's word on where a draft is saved (Engine::subscribe_drafts). Returns whether
    /// it's one of ours.
    pub fn draft_changed(&mut self, ch: inbox_api::DraftChange) -> bool {
        // Sent elsewhere while on its way here (Send's own save found it): it never comes back
        // to the composer with Send, whatever the send's answer says next.
        if ch.server == inbox_api::DraftServer::SentElsewhere
            && let Some(at) = self.outgoing.iter().position(|o| o.draft.id == ch.id && !matches!(o.state, SendState::Sent))
        {
            let o = self.outgoing.remove(at);
            let thread = o.draft.thread.clone();
            let kept = self.ended_elsewhere(o.draft, ch.other).is_some();
            self.happened.push(Happened::SentElsewhere { thread, entry: None, kept });
            return true;
        }
        // (Asked for by its id, the answer to that says it.)
        if self.asked_back.contains_key(&ch.id) {
            return false;
        }
        let Some(x) = self.find_mut(&ch.id) else { return false };
        // (Named with any other state, it is what may have gone out as this draft.)
        let went = ch.other.is_some() && !matches!(ch.server, inbox_api::DraftServer::Conflict { .. } | inbox_api::DraftServer::SentElsewhere);
        let news = went && !x.went;
        x.went |= went;
        if !went && ch.other.is_some() || ch.server == inbox_api::DraftServer::SentElsewhere {
            x.other.clone_from(&ch.other);
        }
        if x.server == ch.server {
            return news;
        }
        note_server(x, &ch.server);
        self.happened.push(Happened::Server(ch.id, ch.server));
        true
    }

    /// Asks each account how much of its Sent is from each address (Settings opening).
    pub fn ask_sent_counts(&mut self, accounts: impl Iterator<Item = String>) {
        for account in accounts {
            self.queue.push((Command::SentCounts { account }, Ask::SentCounts));
        }
    }

    /// Lists the drafts kept for accounts not asked about yet.
    /// The draft subscription fell behind: each account's drafts listed again (their places on
    /// the account come with them).
    pub fn relist_drafts(&mut self) {
        for a in self.listed.clone() {
            self.queue.push((Command::ListDrafts(a.clone()), Ask::List(a)));
        }
    }

    pub fn sync_accounts(&mut self, accounts: impl Iterator<Item = String>) {
        for a in accounts {
            if self.listed.insert(a.clone()) {
                self.queue.push((Command::ListDrafts(a.clone()), Ask::List(a.clone())));
                // Ready before Settings opens, so its signature rows don't reorder as it does.
                self.queue.push((Command::SentCounts { account: a.clone() }, Ask::SentCounts));
                if self.asked_before.iter().any(|x| x.account == a) {
                    self.queue.push((Command::ListOutgoing(a.clone()), Ask::Answers { account: a.clone() }));
                }
                self.queue.push((Command::ListOutgoing(a), Ask::ListOut));
            }
        }
    }

    /// An invitation's answer goes to the engine now.
    pub fn answer_asked(&mut self, key: &Key, message: String, subject: String, now_ms: i64) {
        self.asked.retain(|x| x.message != message);
        self.asked.push(Asked { account: key.account.clone(), thread: key.id.clone(), message, subject, at_ms: now_ms });
        self.write_asked();
    }

    /// The engine said how an answer went, and the person has been told.
    pub fn answer_heard(&mut self, message: &str) {
        self.asked.retain(|x| x.message != message);
        self.write_asked();
    }

    fn write_asked(&self) {
        let Some(dir) = &self.dir else { return };
        let all: Vec<&Asked> = self.asked_before.iter().chain(&self.asked).collect();
        if let Ok(b) = serde_json::to_vec(&all) {
            let _kept = write_whole(&dir.join(ANSWERS_FILE), &b);
        }
    }

    /// The last run's answers against what `account` has sent since: one that's there went, or is
    /// said as any send is; one that isn't, once the engine has had its time, never went.
    fn look_for_answers(&mut self, account: &str, sends: &[inbox_api::Outgoing], now_ms: i64) {
        for x in std::mem::take(&mut self.asked_before) {
            let went = |o: &inbox_api::Outgoing| o.draft.is_invitation_answer() && o.draft.thread.as_deref() == Some(x.thread.as_str()) && o.due_ms >= x.at_ms;
            if x.account != account || (!sends.iter().any(went) && now_ms < x.at_ms + ANSWER_GIVEN_UP_MS) {
                self.asked_before.push(x);
            } else if !sends.iter().any(went) {
                self.happened.push(Happened::AnswerLost { subject: x.subject });
            }
        }
        self.write_asked();
    }

    /// When the last run's answers are next looked for: once the engine must have given up.
    fn answers_due_ms(&self) -> Option<i64> {
        self.asked_before.iter().filter(|x| self.listed.contains(&x.account)).map(|x| x.at_ms + ANSWER_GIVEN_UP_MS).min()
    }

    fn find_mut(&mut self, id: &str) -> Option<&mut Draft> {
        if let Some(at) = self.drafts.iter().position(|d| d.id == id) {
            return Some(&mut self.drafts[at]);
        }
        if let Some((d, _)) = self.discarded.as_mut().filter(|(d, _)| d.id == id) {
            return Some(d);
        }
        self.outgoing.iter_mut().map(|o| &mut o.draft).find(|d| d.id == id)
    }

    /// A new draft. The demo's is filled in from `fields`; the engine fills in an account's own
    /// from the original (`parent`, its entry id).
    pub fn begin(&mut self, account: &str, engine: bool, mode: Mode, thread: Option<&Key>, parent: Option<String>, fields: Fields) -> Draft {
        self.seq += 1;
        let id = if engine { format!("pending-{}", self.seq) } else { format!("d{}-{}", now_ms(), self.seq) };
        let d = Draft { went: false, other: None, account_words: None, server: inbox_api::DraftServer::Local, id: id.clone(), account: account.to_owned(), mode, thread: thread.map(|k| (k.account.clone(), k.id.clone())), revision: i64::from(!engine), fields, engine, parent: parent.clone(), begun_in: None, answers: None };
        self.drafts.push(d.clone());
        if engine && mode != Mode::New && parent.is_none() && thread.is_some() {
            // The mail it answers isn't read yet: the engine is asked once it is.
            self.waits.insert(id);
        } else if engine {
            self.queue.push((Command::BeginDraft { from: None, account: account.to_owned(), mode: mode.engine(), parent, id: Some(begin_id(&id)), went: false }, Ask::Begin { local: id }));
        }
        d
    }

    /// Replies and forwards whose mail wasn't read when they were begun: their id, way and conversation.
    pub fn waiting_for_mail(&mut self) -> Vec<(String, Mode, Key)> {
        let ids: Vec<String> = self.waits.iter().cloned().collect();
        let mut out = Vec::new();
        for id in ids {
            match self.find_mut(&id).and_then(|d| Some((d.mode, d.thread_key()?))) {
                Some((mode, key)) => out.push((id, mode, key)),
                None => {
                    self.waits.remove(&id);
                }
            }
        }
        out
    }

    /// A reply that can't be begun: said, and closed or kept as `NotBegun` does.
    pub fn happened_not_begun(&mut self, local: String, why: &str) {
        let sent = self.waiting_on(&local);
        if !sent.is_empty() {
            return sent.into_iter().for_each(|out| self.fail(out, why.to_owned()));
        }
        self.happened.push(Happened::NotBegun { local, why: why.to_owned() });
    }

    /// `id` waits for no mail any more.
    pub fn waited(&mut self, id: &str) {
        self.waits.remove(id);
    }

    /// `new`, just begun with its mail, in the place of `old`, begun without it: with what was written
    /// in that, wherever it is by now.
    pub fn take_place(&mut self, old: &str, new: &Draft) {
        self.waits.remove(old);
        if let Some(words) = self.untold.remove(old) {
            self.untold.insert(new.id.clone(), words);
        }
        if let Some(why) = self.came_back.remove(old) {
            self.came_back.insert(new.id.clone(), why);
        }
        for (d, _) in self.file_ops.iter_mut().filter(|(d, _)| d == old) {
            d.clone_from(&new.id);
        }
        self.drafts.retain(|d| d.id != new.id);
        match self.find_mut(old) {
            Some(d) => *d = new.clone(),
            None => self.drafts.push(new.clone()),
        }
    }

    /// The engine couldn't begin `d`, which is open with something written: kept, and asked for again
    /// as it's written on or sent.
    pub fn keep_unbegun(&mut self, d: &Draft) {
        self.unbegun.insert(d.id.clone());
        match self.drafts.iter_mut().find(|x| x.id == d.id) {
            Some(x) => x.fields = d.fields.clone(),
            None => self.drafts.push(d.clone()),
        }
    }

    /// The account has said that it has no drafts.
    #[cfg(test)]
    pub fn lists_none(&mut self, account: &str) {
        self.lists.insert(account.to_owned(), HashSet::new());
    }

    #[cfg(test)]
    pub fn keep_in(&mut self, dir: &Path) {
        self.dir = Some(dir.to_path_buf());
    }

    #[cfg(test)]
    pub fn kept(&self) -> impl Iterator<Item = &Draft> {
        self.drafts.iter()
    }

    /// The file asked for as `token` is known by its name now, in a draft closed meanwhile, which takes
    /// `subject` where it has none.
    pub fn name_file(&mut self, token: u64, name: &str, subject: &str) {
        let Some(d) = self.drafts.iter_mut().find(|d| d.fields.attachments.iter().any(|a| a.token == Some(token))) else { return };
        for a in d.fields.attachments.iter_mut().filter(|a| a.token == Some(token)) {
            name.clone_into(&mut a.name);
        }
        if d.fields.subject.trim().is_empty() {
            subject.clone_into(&mut d.fields.subject);
        }
        let id = d.id.clone();
        if !id.starts_with("pending-") {
            self.queue_save(&id);
        }
    }

    /// The kept draft that holds the file asked for as `token`.
    pub fn holding(&self, token: u64) -> Option<&Draft> {
        self.drafts.iter().find(|d| d.fields.attachments.iter().any(|a| a.token == Some(token)))
    }

    /// `d` as a new engine draft that keeps its fields (sent as `from` when given): a rejected
    /// message coming back, a new message moved to another account. Without its original it
    /// can only come back as a new message.
    fn again(&mut self, mut d: Draft, from: Option<String>) -> Draft {
        self.seq += 1;
        d.id = format!("pending-{}", self.seq);
        if d.parent.is_none() {
            d.mode = Mode::New;
        }
        self.keep.insert(d.id.clone());
        self.drafts.push(d.clone());
        self.queue.push((Command::BeginDraft { from, account: d.account.clone(), mode: d.mode.engine(), parent: d.parent.clone(), id: Some(self.begun_as(&d.id)), went: d.went }, Ask::Begin { local: d.id.clone() }));
        d
    }

    /// A message the last run left before the engine had made its draft, as it was last typed: a new draft
    /// with all of it, begun as it was then (`begun`), or once its mail is read where it waited for that.
    pub fn bring_back(&mut self, mut d: Draft, begun: Option<String>) -> Draft {
        // Its files are attached again from this computer; what was only on its way is gone.
        let mut lost = Vec::new();
        let mut ops = Vec::new();
        for mut a in std::mem::take(&mut d.fields.attachments) {
            match a.path().map(Path::to_path_buf).filter(|p| p.is_file()) {
                Some(path) => {
                    let token = self.next_token();
                    ops.push(FileOp::Path { token, path, name: a.name.clone(), mime: a.mime.clone() });
                    (a.engine, a.token) = (None, Some(token));
                    d.fields.attachments.push(a);
                }
                // The original's own come with its draft.
                None if d.mode == Mode::Forward && matches!(a.source, Source::Forwarded { .. }) => {}
                None => lost.push(a.name),
            }
        }
        d.server = inbox_api::DraftServer::Local;
        let waited = d.pending() && d.mode != Mode::New && d.parent.is_none() && d.thread.is_some();
        self.seq += 1;
        d.id = format!("pending-{}", self.seq);
        if d.parent.is_none() && !waited {
            d.mode = Mode::New;
        }
        self.file_ops.extend(ops.into_iter().map(|op| (d.id.clone(), op)));
        if !lost.is_empty() {
            let names: Vec<&str> = lost.iter().map(String::as_str).collect();
            self.untold.insert(d.id.clone(), crate::words::files_left(&crate::words::list_and(&names), names.len()));
        }
        self.drafts.push(d.clone());
        if waited {
            self.waits.insert(d.id.clone());
            return d;
        }
        self.brought.insert(d.id.clone());
        if let Some(begun) = begun {
            self.begun.insert(d.id.clone(), begun);
        }
        self.ask_to_begin(&d.id);
        d
    }

    /// The words of `d`, which a crash left (or a quit whose save failed), are newer than those kept of it:
    /// `take_up` puts them where they belong, by the same rule as any others.
    pub fn crash_left(&mut self, d: Draft) {
        self.crashed = Some(d.id.clone());
        match self.kept.iter_mut().find(|k| k.draft.id == d.id) {
            Some(k) => k.draft = Draft { went: d.went || k.draft.went, ..d },
            None => self.kept.push(Kept { draft: d, sent: false, begun: None, known: Vec::new(), why: None }),
        }
    }

    /// The draft the crash's words are in now, to be opened, once.
    pub fn take_crashed(&mut self) -> Option<String> {
        if self.crashed.as_ref().is_some_and(|id| self.kept.iter().any(|k| k.draft.id == *id) || self.asked_back.contains_key(id)) {
            return None;
        }
        self.crashed.take()
    }

    /// The last run's words the engine may not have are taken up, for the accounts that are here
    /// (`known`) and have said which drafts they have. One it has is put right there, one it doesn't
    /// list is asked for by its own id: it may have been sent meanwhile. Returns whether any was, and
    /// whether some wait still.
    pub fn take_up(&mut self, known: impl Fn(&str) -> bool) -> (bool, bool) {
        let before = self.kept.len();
        for k in std::mem::take(&mut self.kept) {
            let (id, account) = (k.draft.id.clone(), k.draft.account.clone());
            let at = self.drafts.iter().position(|d| d.id == id);
            // (Which drafts there are is asked before anything is made: the words may be in one.)
            let Some(ids) = self.lists.get(&account).filter(|_| known(&account)) else {
                self.kept.push(k);
                continue;
            };
            let listed = ids.contains(&id);
            let back = if k.draft.pending() {
                let back = self.bring_back(k.draft.clone(), k.begun.clone());
                if k.sent {
                    self.settled_for.insert(back.id.clone());
                } else if let Some(why) = &k.why {
                    self.came_back.insert(back.id.clone(), why.clone());
                    self.happened.push(Happened::StillNotSent(back.clone(), why.clone()));
                }
                Some(back)
            } else if let Some(at) = at {
                let there = &self.drafts[at];
                let now = said(&there.fields);
                // Ours still, though the engine took the save that was on its way since.
                let ours = there.revision <= k.draft.revision || now == said(&k.draft.fields) || k.known.contains(&now);
                Some(if ours { self.put_right(at, &k.draft) } else { self.beside(k.draft.clone(), true) })
            } else if !listed {
                self.ask_back(k);
                continue;
            } else {
                None
            };
            if let Some(back) = &back
                && self.crashed.as_ref() == Some(&id)
            {
                self.crashed = Some(back.id.clone());
            }
            match back {
                Some(back) if k.sent && self.brought.contains(&back.id) => {
                    self.unsent.insert(back.id);
                }
                Some(back) if k.sent => self.say_unsent(back),
                Some(_) => {}
                None => self.kept.push(k),
            }
        }
        (self.kept.len() < before, !self.kept.is_empty())
    }

    fn say_unsent(&mut self, d: Draft) {
        if d.pending() {
            self.came_back.insert(d.id.clone(), crate::words::NOT_SENT_BEFORE_CLOSING.to_owned());
        }
        self.happened.push(Happened::Failed(d, crate::words::NOT_SENT_BEFORE_CLOSING.to_owned()));
    }

    /// The files of `list` the engine never took, for `id`: attached again from this computer, or named
    /// when `id` is opened. The engine's own stay as they are.
    fn attach_again(&mut self, id: &str, list: Vec<Attached>) -> Vec<Attached> {
        let (mut files, mut lost) = (Vec::new(), Vec::new());
        for mut a in list {
            if a.engine.is_none() {
                let Some(path) = a.path().map(Path::to_path_buf).filter(|p| p.is_file()) else {
                    lost.push(a.name);
                    continue;
                };
                let token = self.next_token();
                self.file_ops.push((id.to_owned(), FileOp::Path { token, path, name: a.name.clone(), mime: a.mime.clone() }));
                a.token = Some(token);
            }
            files.push(a);
        }
        if !lost.is_empty() {
            let names: Vec<&str> = lost.iter().map(String::as_str).collect();
            self.untold.insert(id.to_owned(), crate::words::files_left(&crate::words::list_and(&names), names.len()));
        }
        files
    }

    /// The draft at `at`, as the last run left it (`ours`): its words, its From, and the files the engine
    /// hadn't taken.
    fn put_right(&mut self, at: usize, ours: &Draft) -> Draft {
        let id = ours.id.clone();
        let theirs = std::mem::take(&mut self.drafts[at].fields.attachments);
        let missing: Vec<Attached> = ours.fields.attachments.iter().filter(|a| a.engine.is_none() && !theirs.iter().any(|t| t.name == a.name && t.bytes == a.bytes)).cloned().collect();
        let more = self.attach_again(&id, missing);
        let now = &self.drafts[at].fields;
        let same = said(now) == said(&ours.fields) && (ours.fields.from.is_empty() || now.from == ours.fields.from) && more.is_empty();
        if same {
            self.drafts[at].fields.attachments = theirs;
        } else {
            self.drafts[at].fields = Fields { attachments: theirs.into_iter().chain(more).collect(), ..ours.fields.clone() };
            self.queue_save(&id);
        }
        self.drafts[at].clone()
    }

    /// `d`, whose draft there says something else now, or is gone: a draft of its own. `two`: the other is
    /// still a draft too.
    fn beside(&mut self, mut d: Draft, two: bool) -> Draft {
        // Those the engine never took are attached anew: the numbers they were asked for by are the last run's.
        let (files, new) = std::mem::take(&mut d.fields.attachments).into_iter().partition(|a| a.engine.is_some());
        d.fields.attachments = files;
        let from = (!d.fields.from.is_empty()).then(|| d.fields.from.clone());
        d.server = inbox_api::DraftServer::Local;
        (d.account_words, d.other) = (None, None);
        // Without the message it answers it can only go as a new one, in no conversation.
        let alone = d.mode != Mode::New && d.parent.is_none();
        if d.parent.is_none() {
            d.thread = None;
        }
        let mut back = self.again(d, from);
        let new = self.attach_again(&back.id, new);
        if let Some(x) = self.find_mut(&back.id) {
            x.fields.attachments.extend(new);
            back = x.clone();
        }
        let words = match (two, alone) {
            (true, true) => crate::words::REPLY_ON_ITS_OWN,
            (true, false) => crate::words::WRITTEN_TWICE,
            (false, true) => crate::words::ANSWERS_NOTHING_NOW,
            (false, false) => return back,
        };
        self.tell_too(back.id.clone(), words);
        back
    }

    /// Detaches newer words typed on this Mac from a draft another device holds, planned, or sent:
    /// clears every trace of the old id (`sending_elsewhere`, `saving`, `again`, `reread`, `carry`,
    /// `confirmed`), and if the words aren't empty or verbatim what already went out, turns them
    /// into a draft of their own with a new id and no send number of another device. `went`: marks
    /// `d.went = true` so Send asks first (pass `false` only when taking back a future scheduled
    /// send whose own `d.went` stands until the engine answers). When `begin` is true, queues
    /// `BeginDraft` via `beside` now; when false (account removal), returns the detached draft for
    /// `taken_on` or `keep_unsent`.
    fn detach(&mut self, mut d: Draft, begin: bool, went: bool) -> Option<Draft> {
        let old = d.id.clone();
        self.drafts.retain(|x| x.id != old);
        self.sending_elsewhere.remove(&old);
        self.saving.remove(&old);
        self.again.remove(&old);
        self.reread.remove(&old);
        self.carry.remove(&old);
        self.confirmed.remove(&old);
        self.forget_files(&old);
        self.file_ops.retain(|(id, _)| id != &old);
        let ours = said(&d.fields);
        if d.is_empty()
            || self.gone_out.values().any(|(id, s)| id == &old && *s == ours)
            || self.stands_in(&old, ours).is_some()
        {
            return None;
        }
        d.went |= went;
        let back = if begin {
            self.beside(d, false)
        } else {
            self.seq += 1;
            d.id = format!("pending-{}", self.seq);
            d.server = inbox_api::DraftServer::Local;
            (d.account_words, d.other) = (None, None);
            if d.parent.is_none() {
                d.mode = Mode::New;
                d.thread = None;
            }
            d
        };
        if self.crashed.as_ref() == Some(&old) {
            self.crashed = Some(back.id.clone());
        }
        self.happened.push(Happened::Began { local: old, draft: back.clone(), again: true });
        Some(back)
    }

    /// Asks the engine for a draft of the last run's that it doesn't list: it says if that one went out,
    /// and makes it again if it's only gone (`heard_back`).
    fn ask_back(&mut self, k: Kept) {
        let mut d = k.draft.clone();
        let id = d.id.clone();
        d.server = inbox_api::DraftServer::Local;
        if d.parent.is_none() {
            d.mode = Mode::New;
        }
        d.fields.attachments = self.attach_again(&id, std::mem::take(&mut d.fields.attachments));
        self.drafts.push(d);
        self.carry.insert(id.clone());
        self.asked_back.insert(id.clone(), k);
        self.queue_save(&id);
    }

    /// The engine's word on it.
    fn heard_back(&mut self, id: &str, result: Result<Answer, Fault>) {
        self.saving.remove(id);
        if matches!(result, Err(Fault::Closed)) && self.comes_back {
            return self.queue_save(id);
        }
        let Some(k) = self.asked_back.remove(id) else { return };
        self.sent_said.remove(id);
        let not_sent = |o: &mut Self, back: Draft| {
            if k.sent {
                o.happened.push(Happened::Failed(back, crate::words::NOT_SENT_BEFORE_CLOSING.to_owned()));
            }
        };
        match result {
            Ok(Answer::Draft(d)) if d.server != inbox_api::DraftServer::SentElsewhere => {
                self.carried(id, &d);
                let Some(x) = self.find_mut(id) else { return };
                x.revision = d.revision;
                x.went |= d.went.is_some();
                note_server(x, &d.server);
                if let Some(from) = d.from {
                    x.fields.from = from;
                }
                if x.mode == Mode::New {
                    x.thread = None;
                }
                let back = x.clone();
                self.keep_files(&back);
                not_sent(self, back);
                self.settled(id);
            }
            Err(Fault::Provider(p)) if matches!(p.reason, "draftSending" | "sentElsewhere") => {
                // Another device holds, scheduled, or sent `id`: detach newer words typed here as
                // a draft of their own (new id, `went = true`, no `sending_elsewhere`).
                if let Some(back) = self.detach(k.draft, true, true) {
                    not_sent(self, back);
                }
            }
            result => {
                let Ok(Answer::Draft(d)) = result else {
                    self.drafts.retain(|d| d.id != id);
                    self.carry.remove(id);
                    self.again.remove(id);
                    self.forget_files(id);
                    self.file_ops.retain(|(d, _)| d != id);
                    let back = self.beside(k.draft.clone(), false);
                    return not_sent(self, back);
                };
                // The words are left out only if these very ones went: from here, by what the engine lists as
                // sent, or from elsewhere, by its comparing. In doubt they detach as a draft of their own
                // with `went = true`, never as fresh.
                let ours = said(&k.draft.fields);
                let from_here: Vec<u64> = self.gone_out.values().filter(|(draft, _)| draft == id).map(|(_, said)| *said).collect();
                let files = |a: &Attached| d.attachments.iter().any(|t| t.name == a.name);
                let went = from_here.contains(&ours) || (d.other_version.is_some() && k.draft.fields.attachments.iter().all(files));
                if went {
                    self.drafts.retain(|d| d.id != id);
                    self.sending_elsewhere.remove(id);
                    self.carry.remove(id);
                    self.again.remove(id);
                    self.forget_files(id);
                    self.file_ops.retain(|(d, _)| d != id);
                } else {
                    let _ = self.detach(k.draft.clone(), true, true);
                }
                if !from_here.contains(&ours) {
                    self.happened.push(Happened::Note(crate::words::went_before(named(&k.draft).as_deref(), !from_here.is_empty(), !went)));
                }
            }
        }
    }

    /// Writes down the messages with words that are only here (`Kept`), or that none are any more:
    /// those the engine hasn't made, and with `all` those whose save it hasn't answered. Returns whether
    /// they are safe.
    pub fn keep_words(&mut self, all: bool) -> bool {
        // What is written down stays there until the engine has the words themselves.
        let all = all || !self.kept_now.is_empty();
        let only_here = |d: &Draft| {
            d.engine
                && !d.is_empty()
                && (d.pending()
                    || all && (self.saving.contains(&d.id) || self.again.contains(&d.id))
                    || self.has_unconfirmed(d)
                        && (self.sending_elsewhere.contains_key(&d.id)
                            || (all && self.confirmed.contains_key(&d.id))))
        };
        let begun = |d: &Draft| (d.pending() && !self.waits.contains(&d.id)).then(|| self.begun_as(&d.id));
        let known = |d: &Draft| self.known.get(&d.id).map(|l| l.iter().copied().collect()).unwrap_or_default();
        let kept = |d: &Draft, sent: bool| {
            let went = d.went || self.sending_elsewhere.contains_key(&d.id);
            match self.asked_back.get(&d.id) {
                Some(k) => Kept { draft: Draft { fields: d.fields.clone(), went: went || k.draft.went, ..k.draft.clone() }, ..k.clone() },
                None => Kept { draft: Draft { went, ..d.clone() }, sent, begun: begun(d), known: known(d), why: self.came_back.get(&d.id).cloned() },
            }
        };
        let drafts = self.drafts.iter().filter(|d| only_here(d)).map(|d| kept(d, false));
        let sends = self.outgoing.iter().filter(|o| o.waiting && only_here(&o.draft)).map(|o| kept(&o.draft, true));
        let list: Vec<Kept> = self.kept.iter().cloned().chain(drafts).chain(sends).collect();
        if list.is_empty() && self.kept_now.is_empty() {
            return true;
        }
        let Some(file) = self.dir.as_ref().map(|d| d.join(KEPT_FILE)) else { return list.is_empty() };
        if list.is_empty() {
            let _gone = std::fs::remove_file(file);
            self.kept_now.clear();
            return true;
        }
        let Ok(words) = serde_json::to_vec(&list) else { return false };
        if words != self.kept_now {
            if !write_whole(&file, &words) {
                return false;
            }
            self.kept_now = words;
        }
        true
    }

    /// Marks pairs of drafts that belong together after a failed removal so Drafts and the
    /// composer tell which has the newer words typed here and which came back from another device.
    pub fn note_twins(&mut self, pairs: Vec<(String, String)>) {
        for (ours, theirs) in pairs {
            self.twins.insert(ours.clone(), (theirs.clone(), true));
            self.twins.insert(theirs.clone(), (ours.clone(), false));
            self.tell_too(ours, crate::words::DRAFT_TWIN_HERE);
            self.tell_too(theirs, crate::words::DRAFT_TWIN_OTHER);
        }
    }

    /// Short Drafts-row mark for one half of a twin pair, saying which version it is.
    pub fn twin_mark(&self, id: &str) -> Option<&'static str> {
        self.twins.get(id).map(|(_, here)| if *here { crate::words::DRAFT_ROW_TWIN_HERE } else { crate::words::DRAFT_ROW_TWIN_OTHER })
    }

    fn untwin(&mut self, id: &str) {
        if let Some((other, _)) = self.twins.remove(id) {
            self.twins.remove(&other);
            for key in [id, other.as_str()] {
                if self.untold.get(key).is_some_and(|w| w == crate::words::DRAFT_TWIN_HERE || w == crate::words::DRAFT_TWIN_OTHER) {
                    self.untold.remove(key);
                }
            }
        }
    }

    /// What `id` has to say on being opened, once.
    pub fn tell(&mut self, id: &str) -> Option<String> {
        self.untold.remove(id)
    }

    /// `id` says `words` when it's opened, after what it has to say already.
    fn tell_too(&mut self, id: String, words: &str) {
        let all = self.untold.entry(id).or_default();
        if !all.is_empty() {
            all.push(' ');
        }
        all.push_str(words);
    }

    /// `id` isn't open, so it says `words` when it is.
    pub fn tell_later(&mut self, id: String, words: String) {
        if self.draft(&id).is_some() {
            self.untold.insert(id, words);
        }
    }

    /// Send was asked of the engine for one of the account's, and it hasn't said yet that it has it: there
    /// is nothing to ask it back by, and it will go.
    pub fn being_handed_over(&self, account: &str) -> bool {
        self.outgoing.iter().any(|o| {
            o.draft.account == account && o.draft.engine && !o.waiting && o.engine.is_none() && matches!(o.state, SendState::Held { .. } | SendState::Waiting | SendState::Scheduled { .. })
        })
    }

    /// How many of an account's emails wait to be sent.
    pub fn unsent_of(&self, account: &str) -> usize {
        let waits = |o: &&Outgoing| o.draft.account == account && o.away.is_none() && matches!(o.state, SendState::Held { .. } | SendState::Waiting | SendState::Scheduled { .. });
        self.outgoing.iter().filter(waits).count()
    }

    /// Subjects of an account's emails whose send outcome is in doubt (`NotFound`, `Unclear`,
    /// `Maybe`, or newer words typed here in an elsewhere-tracked draft), for the confirmation
    /// question when no other account can keep them.
    pub fn unsure_of(&self, account: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .outgoing
            .iter()
            .filter(|o| {
                o.draft.account == account
                    && o.away.is_none()
                    && matches!(o.state, SendState::NotFound | SendState::Unclear | SendState::Maybe)
            })
            .map(|o| o.draft.fields.subject.clone())
            .collect();
        for d in &self.drafts {
            if d.account == account
                && self.sending_elsewhere.contains_key(&d.id)
                && !d.is_empty()
                && !self.gone_out.values().any(|(id, s)| id == &d.id && *s == said(&d.fields))
                && self.stands_in(&d.id, said(&d.fields)).is_none()
            {
                out.push(d.fields.subject.clone());
            }
        }
        out
    }

    /// An account is being removed: what it was sending comes out of here. First what waits, is on
    /// its way, or is in doubt (`in_doubt: true`), then what is with another Mac: nobody here can
    /// take that back.
    pub fn take_sending(&mut self, account: &str, now_ms: i64) -> (Vec<Sending>, Vec<Draft>) {
        let its = |o: &Outgoing| o.draft.account == account && !matches!(o.state, SendState::Sent | SendState::Failed(_));
        let (its, others): (Vec<Outgoing>, Vec<Outgoing>) = std::mem::take(&mut self.outgoing).into_iter().partition(its);
        self.outgoing = others;
        let (mut sending, mut left) = (Vec::new(), Vec::new());
        for o in its {
            let answer = o.engine.is_some_and(|e| self.answers.contains_key(&e));
            match o.state {
                SendState::Held { due_ms } => {
                    if o.away.is_some() {
                        left.push(o.draft);
                        continue;
                    }
                    let had = o.draft.engine && !o.waiting;
                    sending.push(Sending {
                        may_have_begun: had && (o.claimed || due_ms <= now_ms),
                        op: o.engine.filter(|_| had),
                        answer,
                        in_doubt: false,
                        draft: o.draft,
                    });
                }
                SendState::Waiting => {
                    if o.away.is_some() {
                        left.push(o.draft);
                        continue;
                    }
                    let had = o.draft.engine && !o.waiting;
                    sending.push(Sending {
                        may_have_begun: had,
                        op: o.engine.filter(|_| had),
                        answer,
                        in_doubt: false,
                        draft: o.draft,
                    });
                }
                SendState::Scheduled { at_ms } => {
                    if o.away.is_some() {
                        left.push(o.draft);
                        continue;
                    }
                    let had = o.draft.engine && !o.waiting;
                    sending.push(Sending {
                        may_have_begun: had && (o.claimed || at_ms <= now_ms),
                        op: o.engine.filter(|_| had),
                        answer,
                        in_doubt: false,
                        draft: o.draft,
                    });
                }
                SendState::NotFound | SendState::Unclear | SendState::Maybe => {
                    if o.away.is_some() {
                        left.push(o.draft);
                        continue;
                    }
                    sending.push(Sending {
                        may_have_begun: true,
                        op: None,
                        answer,
                        in_doubt: true,
                        draft: Draft { went: true, ..o.draft },
                    });
                }
                SendState::Relayed { .. } => left.push(o.draft),
                SendState::Sent | SendState::Failed(_) => {}
            }
        }
        // Newer words typed here in a draft another device holds, planned, or sent: detach them
        // as their own draft. A future scheduled send with a known id is still taken back by the
        // engine (so it only counts as `went` if UndoSend is too late); everything else carries
        // `went = true` without touching the other device's send.
        let elsewhere: Vec<(Draft, Option<i64>, bool)> = self
            .drafts
            .iter()
            .filter_map(|d| {
                if d.account != account {
                    return None;
                }
                let (sid, st) = self.sending_elsewhere.get(&d.id)?;
                let future_sched = matches!(st, ElsewhereSend::Scheduled { due_ms } if *due_ms > now_ms) && *sid != 0;
                Some((d.clone(), future_sched.then_some(*sid), !future_sched))
            })
            .collect();
        for (d, op, may_have_begun) in elsewhere {
            if let Some(back) = self.detach(d, false, may_have_begun) {
                sending.push(Sending { may_have_begun, op, answer: false, in_doubt: false, draft: back });
            }
        }
        (sending, left)
    }

    /// The account is still here: what was taken back is its drafts again, and what wasn't is listed anew.
    pub fn keep_unsent(&mut self, account: &str, drafts: Vec<Draft>) {
        self.queue.push((Command::ListOutgoing(account.to_owned()), Ask::ListOut));
        for d in drafts {
            if !self.drafts.iter().any(|x| x.id == d.id) {
                if d.engine && d.pending() {
                    let id = d.id.clone();
                    self.keep.insert(id.clone());
                    self.drafts.push(d);
                    self.ask_to_begin(&id);
                } else {
                    self.drafts.push(d);
                }
            }
        }
        self.write();
        self.keep_words(false);
        self.relist();
        self.relist_drafts();
    }

    #[cfg(test)]
    pub fn sending_id(&self, draft: &str) -> Option<u64> {
        self.outgoing.iter().find(|o| o.draft.id == draft).map(|o| o.id)
    }

    #[cfg(test)]
    pub fn drafts(&self) -> &[Draft] {
        &self.drafts
    }

    /// The engine has it, as `op` (none: Send is asked and not answered yet); `claimed`: and says that it
    /// is handing it over.
    #[cfg(test)]
    pub fn on_its_way(&mut self, id: &str, op: impl Into<Option<i64>>, claimed: bool) {
        let op = op.into();
        for o in self.outgoing.iter_mut().filter(|o| o.draft.id == id) {
            (o.engine, o.claimed, o.waiting, o.draft.engine) = (op, claimed, false, true);
        }
    }

    /// An account was removed, its drafts with it.
    pub fn account_left(&mut self, account: &str) {
        self.outgoing.retain(|o| o.draft.account != account);
        let ids: Vec<String> = self.drafts.iter().filter(|d| d.account == account).map(|d| d.id.clone()).collect();
        for id in &ids {
            self.drop_local(id);
        }
        self.listed.remove(account);
        if self.discarded.as_ref().is_some_and(|(d, _)| d.account == account) {
            self.discarded = None;
        }
        let live_out: Vec<u64> = self.outgoing.iter().map(|o| o.id).collect();
        self.happened.retain(|h| match h {
            Happened::Began { draft, .. } | Happened::Back(draft) | Happened::Failed(draft, _) | Happened::StillNotSent(draft, _) => draft.account != account,
            Happened::NeedsSignIn { account: a, .. } | Happened::OpenOther { account: a, .. } => a != account,
            Happened::SentElsewhere { thread: Some((a, _)), .. } => a != account,
            Happened::Unclear(out) | Happened::TooLate(out) | Happened::HeldAgain(out, _) | Happened::Resumed(out, _) | Happened::Answered(out, _, _) => live_out.contains(out),
            Happened::Without { id, .. } | Happened::Files { id, .. } | Happened::FileRefused { id, .. } | Happened::Server(id, _) | Happened::ElsewhereSend(id) => !ids.contains(id),
            _ => true,
        });
    }

    /// A draft the engine no longer has: forgotten here, with nothing asked of the engine.
    pub fn drop_local(&mut self, id: &str) {
        self.drafts.retain(|d| d.id != id);
        self.forget_files(id);
        self.file_ops.retain(|(d, _)| d != id);
        self.sending_elsewhere.remove(id);
        self.untwin(id);
        self.again.remove(id);
        self.reread.remove(id);
        self.saving.remove(id);
    }

    /// What was being written from an account that's gone, as a new message of `account`'s: its
    /// words and recipients, and the files still on this computer.
    pub fn taken_on(&mut self, mut d: Draft, account: &str) -> Draft {
        d.account = account.to_owned();
        d.mode = Mode::New;
        d.parent = None;
        d.thread = None;
        d.begun_in = None;
        d.server = inbox_api::DraftServer::Local;
        d.account_words = None;
        d.other = None;
        d.fields.from = String::new();
        d.fields.attachments.retain(|a| a.path().is_some());
        for a in &mut d.fields.attachments {
            a.engine = None;
            a.token = None;
        }
        self.again(d, None)
    }

    /// A new message moved to another account (From changed): the old draft goes, a new one
    /// keeps what was written.
    pub fn moved(&mut self, mut d: Draft, account: &str, from: String) -> Draft {
        d.went |= self.sending_elsewhere.remove(&d.id).is_some();
        self.drop_draft(&d.id);
        d.account = account.to_owned();
        d.fields.from = from.clone();
        if d.engine {
            return self.again(d, Some(from));
        }
        self.drafts.push(d.clone());
        self.write();
        d
    }

    pub fn save(&mut self, d: &mut Draft) {
        if !d.engine {
            d.revision += 1;
            match self.drafts.iter_mut().find(|x| x.id == d.id) {
                Some(x) => *x = d.clone(),
                None => self.drafts.push(d.clone()),
            }
            self.write();
            return;
        }
        match self.drafts.iter_mut().find(|x| x.id == d.id) {
            Some(x) => {
                x.fields = d.fields.clone();
                d.revision = x.revision;
            }
            None => self.drafts.push(d.clone()),
        }
        // The outbox's own record: the composer's copy doesn't carry begun_in.
        if let Some(kept) = self.drafts.iter().find(|x| x.id == d.id).cloned() {
            self.keep_files(&kept);
        }
        if self.sending_elsewhere.contains_key(&d.id) {
            self.keep_words(false);
        } else if d.pending() {
            // One whose original can't be read isn't asked for with every word.
            if self.refused_at.get(&d.id).is_none_or(|at| now_ms() - at >= ASK_AGAIN_MS) {
                self.begin_after_all(&d.id);
            }
        } else {
            self.queue_save(&d.id);
        }
    }

    /// The engine's draft, other than `id`, that says just `ours`.
    fn stands_in(&self, id: &str, ours: u64) -> Option<&Draft> {
        self.drafts.iter().find(|x| x.engine && !x.pending() && x.id != id && said(&x.fields) == ours)
    }

    /// Whether the engine's draft `d` of the message begun as `local` isn't that any more: it went out, or,
    /// begun by the run before, somebody else has written in it since.
    fn is_another(&mut self, local: &str, d: &inbox_api::Draft) -> bool {
        let Some(ours) = self.find_mut(local).map(|x| said(&x.fields)) else { return false };
        if d.server == inbox_api::DraftServer::SentElsewhere {
            return true;
        }
        let written = |x: &Draft| !x.is_empty() && said(&x.fields) != ours;
        self.brought.contains(local) && (written(&from_engine(d.clone(), None)) || self.drafts.iter().any(|x| x.id == d.id && written(x)))
    }

    /// Asks the engine for the draft of the message begun here as `local`.
    fn ask_to_begin(&mut self, local: &str) {
        let id = self.begun_as(local);
        let Some(d) = self.find_mut(local) else { return };
        let from = (d.parent.is_none() && !d.fields.from.is_empty()).then(|| d.fields.from.clone());
        let cmd = Command::BeginDraft { from, account: d.account.clone(), mode: d.mode.engine(), parent: d.parent.clone(), id: Some(id), went: d.went };
        self.queue.push((cmd, Ask::Begin { local: local.to_owned() }));
    }

    fn begun_as(&self, local: &str) -> String {
        self.begun.get(local).cloned().unwrap_or_else(|| begin_id(local))
    }

    /// Asks again for the draft of a message the engine couldn't begin.
    fn begin_after_all(&mut self, id: &str) {
        if !self.unbegun.remove(id) {
            return;
        }
        self.ask_to_begin(id);
    }

    fn queue_save(&mut self, id: &str) {
        if self.sending_elsewhere.contains_key(id) {
            return;
        }
        if self.saving.contains(id) {
            self.again.insert(id.to_owned());
            return;
        }
        let Some(d) = self.find_mut(id) else { return };
        if d.server == inbox_api::DraftServer::SentElsewhere {
            return;
        }
        let from = (!d.fields.from.is_empty()).then(|| d.fields.from.clone());
        save_log(|| format!("send {}", d.fields.body.len()));
        let said = said(&d.fields);
        let (account, mode, parent, revision, fields, quote, went) = (d.account.clone(), d.mode.engine(), d.parent.clone(), d.revision, engine_fields(&d.fields), d.fields.quote.clone(), d.went);
        let cmd = if self.carry.contains(id) {
            Command::PutDraft { id: id.to_owned(), account, mode, parent, from, revision, fields, quote, went }
        } else {
            Command::SaveDraftParts { id: id.to_owned(), revision, fields, quote, from }
        };
        self.knows(id, said);
        self.sent_said.insert(id.to_owned(), said);
        self.queue.push((cmd, Ask::Save { id: id.to_owned() }));
        self.saving.insert(id.to_owned());
    }

    /// Whether this Mac has words in `d` that the service has not confirmed (and that were not
    /// already sent verbatim from another device).
    fn has_unconfirmed(&self, d: &Draft) -> bool {
        if d.is_empty() {
            return false;
        }
        let now = said(&d.fields);
        self.confirmed.get(&d.id) != Some(&now)
            && !self.gone_out.values().any(|(id, s)| id == &d.id && *s == now)
    }

    /// Drops a closed draft that was sent elsewhere ONLY if this Mac has no unconfirmed words
    /// of its own in it. Returns whether it was removed.
    pub fn drop_if_clean(&mut self, id: &str) -> bool {
        let Some(at) = self.drafts.iter().position(|x| x.id == id) else { return false };
        if self.has_unconfirmed(&self.drafts[at]) {
            return false;
        }
        self.drafts.remove(at);
        self.forget_files(id);
        self.sending_elsewhere.remove(id);
        self.saving.remove(id);
        self.again.remove(id);
        self.reread.remove(id);
        true
    }

    /// Sends a draft whose original id was already sent elsewhere (or carries `d.went`) as a
    /// brand-new draft after the person explicitly confirmed "Send anyway".
    pub fn send_as_new(&mut self, id: &str, later: Option<i64>, now_ms: i64) -> Option<u64> {
        let elsewhere = self.sending_elsewhere.remove(id);
        let mut d = if elsewhere.is_some() {
            let at = self.drafts.iter().position(|d| d.id == id)?;
            let d = self.drafts.remove(at);
            self.saving.remove(id);
            self.again.remove(id);
            self.reread.remove(id);
            self.forget_files(id);
            d
        } else {
            let d = self.draft(id)?.clone();
            self.drop_draft(id);
            d
        };
        if let Some((sid, ElsewhereSend::Maybe)) = elsewhere
            && sid != 0
        {
            self.queue.push((Command::DiscardHeldSend(sid), Ask::Discard));
        }
        d.server = inbox_api::DraftServer::Local;
        d.account_words = None;
        d.other = None;
        d.went = false;
        let from = (!d.fields.from.is_empty()).then(|| d.fields.from.clone());
        let fresh = self.again(d, from);
        match later {
            Some(at_ms) => self.send_later(&fresh.id, at_ms, now_ms),
            None => self.send(&fresh.id, now_ms),
        }
    }

    /// Asks the engine for `account`'s outgoing list again so a closed draft just removed from
    /// `drafts` can be adopted into `outgoing` (Scheduled / Sending / Maybe).
    pub fn refresh_outgoing(&mut self, account: &str) {
        self.queue.push((Command::ListOutgoing(account.to_owned()), Ask::ListOut));
    }

    /// Whether another device currently has this draft held, scheduled, or already sent.
    pub fn sending_elsewhere(&self, id: &str) -> Option<&ElsewhereSend> {
        self.sending_elsewhere.get(id).map(|(_, st)| st)
    }

    /// Keeps the engine's newest send of each draft (`Outgoing::after`) and updates the quiet
    /// elsewhere-send status without ever closing, rereading, or overwriting an open draft.
    fn sent_as(&mut self, s: &inbox_api::Outgoing) {
        let newest = self.subs.entry(s.draft.id.clone()).or_default();
        *newest = s.id.max(*newest);
        let rejected_sent = s.state == "rejected"
            && matches!(
                s.failure,
                Some(inbox_api::SendFailure::SentElsewhere { .. } | inbox_api::SendFailure::MaybeSentElsewhere { .. })
            );
        let surely_sent = s.state == "accepted"
            || (s.state == "rejected" && matches!(s.failure, Some(inbox_api::SendFailure::SentElsewhere { .. })));
        if s.state == "canceled" || (s.state == "rejected" && !rejected_sent) {
            self.gone_out.remove(&s.id);
            if self.sending_elsewhere.get(&s.draft.id).is_some_and(|(sid, _)| *sid == s.id || *sid == 0) {
                self.sending_elsewhere.remove(&s.draft.id);
                if self.drafts.iter().find(|d| d.id == s.draft.id).is_some_and(|d| self.has_unconfirmed(d)) {
                    self.queue_save(&s.draft.id);
                    self.keep_words(true);
                }
                self.happened.push(Happened::ElsewhereSend(s.draft.id.clone()));
            }
        } else if matches!(s.state.as_str(), "held" | "scheduled" | "submitting" | "relayed") {
            self.gone_out.remove(&s.id);
            if s.check_to.is_none() {
                let st = if s.state == "scheduled" {
                    ElsewhereSend::Scheduled { due_ms: s.due_ms }
                } else {
                    ElsewhereSend::Sending
                };
                self.record_elsewhere(&s.draft.id, s.id, st, false, false);
            }
        } else if surely_sent {
            let sent_said = said(&from_engine(s.draft.clone(), None).fields);
            self.gone_out.insert(s.id, (s.draft.id.clone(), sent_said));
            if s.check_to.is_none() {
                self.record_elsewhere(&s.draft.id, s.id, ElsewhereSend::Gone, false, false);
            }
        } else {
            // In doubt ("uncertain", "unconfirmed", or rejected with MaybeSentElsewhere): never
            // claim "Already sent" and never quietly drop a closed draft.
            if s.check_to.is_none() {
                self.record_elsewhere(&s.draft.id, s.id, ElsewhereSend::Maybe, false, false);
            }
        }
    }

    /// Records what another device is doing (or did) with `id`, clears any in-flight saves so
    /// autosave never clones, and when `return_outgoing` is true (simultaneous Send error),
    /// returns that draft from `outgoing` back into `drafts` once so nothing wedges.
    fn record_elsewhere(&mut self, id: &str, sid: i64, state: ElsewhereSend, return_outgoing: bool, ask_list: bool) {
        let in_drafts = self.drafts.iter().any(|x| x.id == id);
        let in_outgoing = return_outgoing && self.outgoing.iter().any(|o| o.draft.id == id && o.engine.is_none());
        if !in_drafts && !in_outgoing {
            return;
        }
        self.saving.remove(id);
        self.again.remove(id);
        self.reread.remove(id);
        let prev = self.sending_elsewhere.get(id).cloned();
        let entry = (if sid != 0 { sid } else { prev.as_ref().map_or(0, |(s, _)| *s) }, state.clone());
        let changed = prev.as_ref() != Some(&entry);
        self.sending_elsewhere.insert(id.to_owned(), entry);
        // Simultaneous Send on this Mac: put the draft back into `drafts` exactly once, with any
        // extra words intact, instead of leaving it wedged in `outgoing`.
        if in_outgoing
            && let Some(at) = self.outgoing.iter().position(|o| o.draft.id == id && o.engine.is_none())
        {
            let o = self.outgoing.remove(at);
            self.drafts.retain(|x| x.id != id);
            self.drafts.push(o.draft.clone());
            self.keep_words(false);
            self.happened.push(Happened::Back(o.draft));
            self.happened.push(Happened::ElsewhereSend(id.to_owned()));
        } else if in_drafts {
            self.keep_words(false);
            if changed {
                self.happened.push(Happened::ElsewhereSend(id.to_owned()));
            }
        }
        if ask_list
            && matches!(state, ElsewhereSend::Sending)
            && let Some(account) = self.drafts.iter().find(|x| x.id == id).map(|x| x.account.clone())
        {
            self.queue.push((Command::ListOutgoing(account), Ask::ListOut));
        }
    }

    fn knows(&mut self, id: &str, said: u64) {
        let list = self.known.entry(id.to_owned()).or_default();
        if !list.contains(&said) {
            list.push_back(said);
            if list.len() > 16 {
                list.pop_front();
            }
        }
    }

    /// The engine's version of a draft being saved here, when another device wrote it: kept as a
    /// draft of its own (a new message: its files stay with the first) before this one is saved
    /// over it.
    fn keep_theirs(&mut self, d: &inbox_api::Draft) {
        let mut theirs = from_engine(d.clone(), None);
        let now = said(&theirs.fields);
        if self.known.get(&d.id).is_none_or(|list| list.contains(&now)) {
            return;
        }
        self.knows(&d.id, now);
        let (f, ours) = (&theirs.fields, self.find_mut(&d.id).map(|x| x.fields.clone()).unwrap_or_default());
        if said_nothing(f) || said(&ours) == now {
            return;
        }
        theirs.parent = None;
        theirs.thread = None;
        theirs.fields.attachments.clear();
        theirs.server = inbox_api::DraftServer::Local;
        let from = (!theirs.fields.from.is_empty()).then(|| theirs.fields.from.clone());
        let subject = theirs.fields.subject.clone();
        self.again(theirs, from);
        self.happened.push(Happened::KeptOther(subject));
    }

    /// A draft whose save went unanswered: the engine's revision of it, then what's written.
    fn read_again(&mut self, id: &str) {
        self.reread.insert(id.to_owned());
        self.saving.insert(id.to_owned());
        self.queue.push((Command::GetDraft(id.to_owned()), Ask::Reread { id: id.to_owned() }));
    }

    /// Drops a draft at once, without Undo (an empty one left behind).
    pub fn drop_draft(&mut self, id: &str) {
        let Some(at) = self.drafts.iter().position(|d| d.id == id) else { return };
        let d = self.drafts.remove(at);
        self.forget_files(&d.id);
        self.untwin(&d.id);
        if !d.engine {
            self.write();
        } else if d.pending() {
            self.drop.insert(d.id);
        } else {
            self.queue.push((Command::DiscardDraft { id: d.id, revision: d.revision }, Ask::Discard));
        }
    }

    /// Discard, which Undo can take back until `now_ms` plus the notice's time (the engine
    /// keeps a discarded draft ten seconds for it). Refuses while another device is actively
    /// sending or has scheduled the draft.
    pub fn discard(&mut self, id: &str, now_ms: i64) -> Result<(), ElsewhereSend> {
        if let Some(st @ (ElsewhereSend::Sending | ElsewhereSend::Scheduled { .. })) = self.sending_elsewhere(id).cloned() {
            return Err(st);
        }
        self.flush_discarded();
        if let Some(at) = self.drafts.iter().position(|d| d.id == id) {
            let d = self.drafts.remove(at);
            let local_only = self.sending_elsewhere.contains_key(&d.id);
            if !d.engine {
                self.write();
            } else if !local_only && !d.pending() && !self.saving.contains(&d.id) {
                self.queue.push((Command::DiscardDraft { id: d.id.clone(), revision: d.revision }, Ask::Discard));
            }
            // (A save in flight discards it once it has its revision.)
            self.discarded = Some((d, now_ms + UNDO_MS));
            if local_only {
                self.keep_words(false);
            }
        }
        Ok(())
    }

    fn flush_discarded(&mut self) {
        if let Some((d, _)) = self.discarded.take() {
            self.forget_files(&d.id);
            self.sending_elsewhere.remove(&d.id);
            self.untwin(&d.id);
        }
    }

    /// Undo a discard: the demo's at once; the engine's when it answers (`Happened::Back`).
    pub fn undo_discard(&mut self) -> Option<Draft> {
        let (d, _) = self.discarded.take()?;
        // With a save still on its way, or a draft whose server copy is already elsewhere, the
        // engine was never told to discard it: restore it locally at once so Undo never loses it.
        let local_only = self.sending_elsewhere.contains_key(&d.id);
        if d.engine && !local_only && !d.pending() && !self.saving.contains(&d.id) {
            self.queue.push((Command::UndoDiscardDraft { id: d.id.clone(), revision: d.revision }, Ask::UndoDiscard));
            self.discarded = Some((d, i64::MAX));
            return None;
        }
        self.drafts.push(d.clone());
        if !d.engine {
            self.write();
        } else if local_only {
            self.keep_words(false);
        }
        Some(d)
    }

    /// Asks who matches what's typed in a recipient field.
    /// Asks for the name of someone committed by address alone; it's applied when it comes
    /// (`Composer::apply_names`).
    pub fn ask_name(&mut self, address: &str) {
        self.queue.push((Command::People { account: None, query: address.to_owned(), limit: 6 }, Ask::Name { address: address.to_owned() }));
    }

    pub fn ask_people(&mut self, query: &str) {
        let q = query.trim().to_owned();
        if q == self.people_query {
            return;
        }
        self.people_query.clone_from(&q);
        if q.is_empty() {
            self.people.clear();
            return;
        }
        self.queue.push((Command::People { account: None, query: q.clone(), limit: 6 }, Ask::People { query: q }));
    }

    /// The engine reported a change to a message on its way: ask for its snapshot.
    /// Round 18: the engine's id `eid` is an answer to the invitation `message` (the reader's).
    /// An earlier answer to it still in its hold is taken back, so one answer is held, not two.
    /// Returns the ones taken back, for their Undo to be forgotten.
    pub fn mark_answer(&mut self, eid: i64, message: String, words: &'static str) -> Vec<u64> {
        let earlier: Vec<u64> = self
            .outgoing
            .iter()
            .filter(|o| o.engine.is_some_and(|e| e != eid && self.answers.get(&e).is_some_and(|(m, _)| *m == message)))
            .filter(|o| !o.claimed && matches!(o.state, SendState::Held { .. } | SendState::Waiting))
            .map(|o| o.id)
            .collect();
        self.answers.insert(eid, (message, words));
        for &out in &earlier {
            self.take_back(out, true);
        }
        earlier
    }

    /// Conversations of messages sent with files this session (their rows show files at once).
    pub fn sent_files(&self) -> &[Key] {
        &self.sent_files
    }

    /// Whether this message on its way is an invitation's answer.
    pub fn is_answer(&self, out: u64) -> bool {
        self.outgoing.iter().any(|o| o.id == out && o.engine.is_some_and(|e| self.answers.contains_key(&e)))
    }

    /// An answer taken back: gone, with no draft. Until the engine's own command for it is on
    /// main (its round 13), this is its Undo with the draft it returns discarded at once.
    fn take_back(&mut self, out: u64, replaced: bool) {
        let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) else { return };
        let Some(eid) = o.engine else { return };
        o.undo = true;
        o.asking = true;
        self.queue.push((Command::UndoSend(eid), Ask::TakeBack { out, replaced }));
    }

    pub fn changed(&mut self, id: i64) {
        match self.outgoing.iter_mut().find(|o| o.engine == Some(id)) {
            // A stop asked for while it went up (`CancelSend`) is followed too: "canceled" brings
            // the draft back (`moved_to`). The hold's Undo is answered by its own request.
            Some(o) if !o.undo || o.progress.is_some() => {
                o.asking = true;
                let out = o.id;
                self.queue.push((Command::Outgoing(id), Ask::Poll { out }));
            }
            Some(_) => {}
            None => self.queue.push((Command::Outgoing(id), Ask::Adopt)),
        }
    }

    /// The subscription fell behind: list again.
    pub fn relist(&mut self) {
        for a in self.listed.clone() {
            self.queue.push((Command::ListOutgoing(a), Ask::ListOut));
        }
    }

    fn answer_refused(&mut self, key: String, s: &inbox_api::Outgoing) {
        self.refusal_said(key);
        self.happened.push(Happened::AnswerRefused { eid: s.id, subject: s.draft.fields.subject.clone(), why: failure_words(s.failure.as_ref()) });
    }

    /// Follows a snapshot found by listing or a change: one on its way, or not sure.
    fn adopt(&mut self, s: &inbox_api::Outgoing, now_ms: i64) {
        // Refused with nobody looking (the app closed, or sent from a phone): said, while its
        // words still wait in Drafts as they were.
        if s.state == "rejected" && !matches!(s.failure, Some(inbox_api::SendFailure::MaybeSentElsewhere { .. } | inbox_api::SendFailure::SentElsewhere { .. })) && s.check_to.is_none() {
            if !self.outgoing.iter().any(|o| o.engine == Some(s.id)) && self.told_refused.insert(s.id) {
                let key = refusal(&s.draft.id, s.id);
                let news = (s.due_ms + REFUSED_NEWS_MS >= now_ms && !self.refusals.contains(&key)).then_some(key);
                // An invitation's answer has no draft: the invitation asks again. (One an older
                // version put in Drafts is marked there, as any other.)
                if s.draft.is_invitation_answer()
                    && let Some(key) = news
                {
                    self.answer_refused(key, s);
                    return;
                }
                let ask = Ask::Refused { why: failure_words(s.failure.as_ref()), fields: Box::new(s.draft.fields.clone()), news };
                self.queue.push((Command::GetDraft(s.draft.id.clone()), ask));
            }
            return;
        }
        if self.drafts.iter().any(|x| x.id == s.draft.id) || self.outgoing.iter().any(|o| o.engine == Some(s.id)) || !(matches!(s.state.as_str(), "held" | "submitting" | "uncertain" | "unconfirmed" | "scheduled" | "relayed") || (s.state == "rejected" && matches!(s.failure, Some(inbox_api::SendFailure::MaybeSentElsewhere { .. })))) || s.check_to.is_some() {
            return;
        }
        let mut draft = from_engine(s.draft.clone(), None);
        if let Some(c) = &s.conversation {
            draft.thread = Some((s.account.clone(), c.clone()));
        }
        draft.fields.from.clone_from(&s.sender);
        self.seq += 1;
        let state = match s.state.as_str() {
            "scheduled" => scheduled(s, now_ms),
            "relayed" => SendState::Relayed { mac: self.relay_mac(&s.account) },
            "rejected" => SendState::Maybe,
            "uncertain" => SendState::Unclear,
            "unconfirmed" => SendState::NotFound,
            "held" if s.due_ms + WAIT_GRACE_MS <= now_ms => SendState::Waiting,
            _ => SendState::Held { due_ms: s.due_ms },
        };
        if let SendState::Held { due_ms } = state
            && due_ms > now_ms
        {
            let secs = (due_ms - now_ms) as f64 / 1000.0;
            self.happened.push(match self.answers.get(&s.id) {
                Some((_, words)) => Happened::Answered(self.seq, words, secs),
                None => Happened::Resumed(self.seq, secs),
            });
        }
        // Left open by the last run: said now, or a message that may never have gone waits in
        // Drafts with nobody told. One still being looked for is said once it isn't found.
        if state == SendState::NotFound {
            self.say_unclear(self.seq);
        }
        let claimed = matches!(s.state.as_str(), "submitting" | "relayed");
        let why = s.waiting.as_ref().filter(|w| w.reason != "held").map(|w| (w.reason.to_owned(), w.next_try_ms));
        self.outgoing.push(Outgoing { id: self.seq, engine: Some(s.id), draft, state, at_ms: now_ms, waiting: false, undo: false, claimed, asking: false, next_ms: 0, why, progress: s.progress, later: None, quiet: false, away: None, after: 0, sooner: None });
    }

    /// Keeps that a refusal has been said, so the next launch doesn't say it again.
    fn refusal_said(&mut self, key: String) {
        if self.refusals.contains(&key) {
            return;
        }
        self.refusals.push(key);
        let over = self.refusals.len().saturating_sub(REFUSALS_KEPT);
        self.refusals.drain(..over);
        if let Some(dir) = &self.dir
            && let Ok(b) = serde_json::to_vec(&self.refusals)
        {
            let _kept = write_whole(&dir.join(REFUSALS_FILE), &b);
        }
    }

    /// Says once that whether a message went isn't known.
    fn say_unclear(&mut self, out: u64) {
        if self.told_unclear.insert(out) {
            self.happened.push(Happened::Unclear(out));
        }
    }

    /// The drafts the engine hasn't made yet (or that have unconfirmed local words while another
    /// device took the draft), as rows of Drafts: the engine can't list them itself.
    pub fn waiting_rows(&self) -> Vec<inbox_api::DraftRow> {
        self.shown()
            .filter(|d| {
                d.engine
                    && !d.is_empty()
                    && (d.pending()
                        || (self.sending_elsewhere.contains_key(&d.id) && self.has_unconfirmed(d)))
            })
            .map(|d| {
                let f = &d.fields;
                let text = f.body.split_whitespace().collect::<Vec<_>>().join(" ");
                inbox_api::DraftRow {
                    on_server: false,
                    account: d.account.clone(),
                    id: d.id.clone(),
                    local: true,
                    revision: 0,
                    conversation: d.thread.as_ref().or(d.begun_in.as_ref()).map(|(_, c)| c.clone()),
                    to: f.to.iter().chain(&f.cc).map(|t| display_name(t).unwrap_or_else(|| address_of(t).to_owned())).collect(),
                    subject: f.subject.clone(),
                    preview: text.chars().take(200).collect(),
                    date: 0,
                    went: d.went || matches!(self.sending_elsewhere(&d.id), Some(ElsewhereSend::Gone | ElsewhereSend::Maybe)),
                }
            })
            .collect()
    }

    /// The drafts there are to open: not one the engine is still being asked about (`ask_back`).
    fn shown(&self) -> impl DoubleEndedIterator<Item = &Draft> {
        self.drafts.iter().filter(|d| !self.asked_back.contains_key(&d.id))
    }

    /// The conversation's draft, if it has one.
    pub fn draft_for(&self, thread: &Key) -> Option<&Draft> {
        let here = |t: &Option<(String, String)>| t.as_ref().is_some_and(|(a, c)| *a == thread.account && *c == thread.id);
        self.shown().rev().find(|d| here(&d.thread) || here(&d.begun_in))
    }
    /// The draft that answering this way carries on: one begun the same way. The others go to
    /// other people and stay in Drafts: R on a kept Reply all still had everybody in To, and A on a
    /// kept Reply only its sender. The Continue button opens the kept one itself.
    /// `kind`: what a draft is by who it goes to, which can have changed since it was begun.
    pub fn draft_to_open(&self, thread: &Key, mode: Mode, kind: impl Fn(&Draft) -> Mode) -> Option<&Draft> {
        let here = |t: &Option<(String, String)>| t.as_ref().is_some_and(|(a, c)| *a == thread.account && *c == thread.id);
        self.shown().rev().find(|d| (here(&d.thread) || here(&d.begun_in)) && kind(d) == mode)
    }
    pub fn draft(&self, id: &str) -> Option<&Draft> {
        self.shown().find(|d| d.id == id)
    }
    /// New messages not sent yet, newest first.
    pub fn new_drafts(&self) -> impl Iterator<Item = &Draft> {
        self.shown().rev().filter(|d| d.thread.is_none())
    }
    /// Conversations with a draft, as list row keys.
    pub fn threads(&self) -> Vec<Key> {
        self.shown().filter_map(Draft::thread_key).collect()
    }
    /// Messages whose sending isn't known: (id, label, Send again offered).
    pub fn unclear(&self) -> Vec<(u64, String, bool)> {
        self.outgoing.iter().filter_map(|o| match o.state {
            SendState::NotFound => Some((o.id, o.draft.label(), true)),
            SendState::Unclear => Some((o.id, o.draft.label(), !o.draft.engine)),
            _ => None,
        }).collect()
    }

    /// Send: the draft leaves the drafts for the hold at once; the engine's is sent once any
    /// save in flight has its revision.
    pub fn send(&mut self, id: &str, now_ms: i64) -> Option<u64> {
        if self.sending_elsewhere.contains_key(id) {
            return None;
        }
        let at = self.drafts.iter().position(|d| d.id == id)?;
        let draft = self.drafts.remove(at);
        if !draft.engine {
            self.write();
        }
        self.seq += 1;
        let engine = draft.engine;
        let due_ms = now_ms + (HOLD_SECS * 1000.0) as i64;
        self.settled_for.insert(id.to_owned());
        self.came_back.remove(id);
        self.untwin(id);
        self.outgoing.push(Outgoing { id: self.seq, engine: None, draft, state: SendState::Held { due_ms }, at_ms: now_ms, waiting: engine, undo: false, claimed: false, asking: false, next_ms: 0, why: None, progress: None, later: None, quiet: false, away: None, after: 0, sooner: None });
        if engine {
            self.begin_after_all(id);
            self.try_send(self.seq);
        }
        Some(self.seq)
    }

    /// Send later: as Send, but the engine holds it until `at_ms` (`SendLater`). Only the
    /// engine's drafts (the demo has no outbox to keep it in).
    pub fn send_later(&mut self, id: &str, at_ms: i64, now_ms: i64) -> Option<u64> {
        if self.sending_elsewhere.contains_key(id) {
            return None;
        }
        let at = self.drafts.iter().position(|d| d.id == id && d.engine)?;
        let draft = self.drafts.remove(at);
        self.seq += 1;
        self.settled_for.insert(id.to_owned());
        self.came_back.remove(id);
        self.untwin(id);
        self.outgoing.push(Outgoing { id: self.seq, engine: None, draft, state: SendState::Scheduled { at_ms }, at_ms: now_ms, waiting: true, undo: false, claimed: false, asking: false, next_ms: 0, why: None, progress: None, later: Some(at_ms), quiet: false, away: None, after: 0, sooner: None });
        self.begin_after_all(id);
        self.try_send(self.seq);
        Some(self.seq)
    }

    /// Send now, on a scheduled message: it goes in ten seconds, with the ordinary hold's Undo
    /// (the engine's `Reschedule` takes a time at least 10 s ahead).
    /// Send anyway, on one refused as maybe sent: the engine holds it again, its resemblance
    /// check off, and it goes through the ordinary hold.
    pub fn send_anyway(&mut self, id: u64, now_ms: i64) -> Option<u64> {
        let o = self.outgoing.iter_mut().find(|o| o.id == id && o.state == SendState::Maybe)?;
        let op = o.engine?;
        o.state = SendState::Held { due_ms: now_ms + (HOLD_SECS * 1000.0) as i64 };
        o.asking = true;
        self.told_unclear.remove(&id);
        self.queue.push((Command::SendAnyway(op), Ask::Retry { out: id }));
        Some(id)
    }

    pub fn send_now(&mut self, id: u64, now_ms: i64) -> Option<u64> {
        let o = self.outgoing.iter_mut().find(|o| o.id == id && matches!(o.state, SendState::Scheduled { .. }))?;
        let op = o.engine?;
        let due_ms = now_ms + (HOLD_SECS * 1000.0) as i64 + 500;
        if let SendState::Scheduled { at_ms } = o.state {
            o.sooner = Some((at_ms, 1));
        }
        o.state = SendState::Held { due_ms };
        o.asking = true;
        self.queue.push((Command::Reschedule { op, at_ms: due_ms }, Ask::Retry { out: id }));
        Some(id)
    }

    /// Cancel, on a scheduled message: it isn't sent, and its words go back to Drafts.
    pub fn unschedule(&mut self, id: u64, now_ms: i64) {
        if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == id && matches!(o.state, SendState::Scheduled { .. })) {
            o.quiet = true;
        }
        if let Some(d) = self.undo_send(id, now_ms) {
            // Taken back here at once (not yet the engine's): to Drafts, as the engine's answer does.
            self.happened.push(Happened::Note(crate::words::UNSCHEDULED.to_owned()));
            let _ = d;
        }
    }

    fn try_send(&mut self, out: u64) {
        let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) else { return };
        if !o.waiting || o.draft.pending() || self.saving.contains(&o.draft.id) {
            return;
        }
        // Sent before its draft was there, a forward's files may still be on their way (`tick` asks).
        match files_open(&o.draft) {
            Some(Ok(())) => return,
            Some(Err(why)) => return self.fail(out, why),
            None => {}
        }
        // This server has to have it first.
        if self.carry.contains(&o.draft.id) {
            let id = o.draft.id.clone();
            return self.queue_save(&id);
        }
        o.waiting = false;
        o.asking = true;
        o.after = self.subs.get(&o.draft.id).copied().unwrap_or(0);
        let cmd = match o.later {
            Some(at_ms) => Command::SendLater { id: o.draft.id.clone(), revision: o.draft.revision, at_ms },
            None => Command::SendDraft { id: o.draft.id.clone(), revision: o.draft.revision },
        };
        self.queue.push((cmd, Ask::Send { out }));
    }

    /// The app is on another Mac's server than before: what's on its way stays with the one that has
    /// it, drafts go along, and what this one has is listed. Nothing is sent again by this.
    pub fn changed_server(&mut self, from: Option<&str>, mac: &str, to: &str) {
        // Server-local submission IDs belong only to the server that minted them: detach any
        // elsewhere-tracked draft into its own `went = true` draft saved onto the new Mac without
        // ever carrying Mac A's send id.
        self.subs.clear();
        let elsewhere: Vec<String> = std::mem::take(&mut self.sending_elsewhere).into_keys().collect();
        for id in elsewhere {
            if let Some(d) = self.draft(&id).cloned() {
                let _ = self.detach(d, true, true);
            }
        }
        if let Some(from) = from
            && self.on.is_empty()
        {
            for m in self.held.values_mut() {
                if let Some(said) = m.remove("") {
                    m.insert(from.to_owned(), said);
                }
            }
        }
        to.clone_into(&mut self.on);
        let mut look = Vec::new();
        for o in self.outgoing.iter_mut().filter(|o| o.draft.engine) {
            match (o.away.take(), o.engine.take()) {
                (Some(a), _) if a.server == to => {
                    o.asking = false;
                    o.engine = a.engine;
                    if a.engine.is_none() {
                        o.asking = true;
                        o.away = Some(a);
                        look.push((o.draft.account.clone(), o.id));
                    }
                }
                (Some(a), _) => o.away = Some(a),
                (None, Some(id)) if from.is_some() => {
                    o.away = Some(Away { server: from.unwrap_or_default().to_owned(), mac: mac.to_owned(), engine: Some(id) });
                    o.asking = false;
                    o.undo = false;
                    o.progress = None;
                    o.why = None;
                    if matches!(o.state, SendState::Held { .. }) {
                        o.state = SendState::Waiting;
                    }
                }
                (None, id) => o.engine = id,
            }
        }
        for (account, out) in look {
            self.queue.push((Command::ListOutgoing(account), Ask::Unsure { out }));
        }
        self.carry = self.drafts.iter().chain(self.outgoing.iter().filter(|o| o.waiting).map(|o| &o.draft)).filter(|d| d.engine && !d.pending()).map(|d| d.id.clone()).collect();
        // One this server has an older version of (written here, then on another Mac) is given the
        // newest, with the same id, before anything else is asked of it.
        let mut held = std::mem::take(&mut self.held);
        held.retain(|id, _| self.find_mut(id).is_some());
        let behind: Vec<String> = held.iter().filter(|(id, m)| self.carry.contains(*id) && m.get(to).is_some_and(|s| self.drafts.iter().chain(self.outgoing.iter().map(|o| &o.draft)).find(|d| d.id == **id).is_some_and(|d| said(&d.fields) != *s))).map(|(id, _)| id.clone()).collect();
        self.held = held;
        for id in behind {
            let before = self.queue.len();
            self.queue_save(&id);
            if self.queue.len() > before
                && let Some(put) = self.queue.pop()
            {
                self.queue.insert(0, put);
            }
        }
        self.relist();
        self.relist_drafts();
    }

    /// What was asked of a server only it can answer, and that went with it: said as it is, never
    /// asked of another.
    pub fn parted(&mut self, ask: Ask, from: Option<&str>, mac: &str, now_ms: i64) {
        match ask {
            Ask::Send { out } | Ask::Unsure { out } => {
                let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) else { return };
                o.asking = false;
                o.state = SendState::Unclear;
                o.at_ms = now_ms;
                o.away = Some(Away { server: from.unwrap_or_default().to_owned(), mac: mac.to_owned(), engine: None });
                self.happened.push(Happened::Unclear(out));
            }
            Ask::Undo { out } | Ask::TakeBack { out, .. } | Ask::Cancel { out } => {
                if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) {
                    o.undo = false;
                    o.asking = false;
                }
                self.happened.push(Happened::Note(crate::words::message_elsewhere(mac)));
            }
            Ask::Save { id } | Ask::Reread { id } | Ask::Gone { id } => {
                self.saving.remove(&id);
                self.reread.remove(&id);
                self.queue_save(&id);
            }
            other => self.answer(other, Err(Fault::Stale), now_ms),
        }
    }

    /// Whether nothing here is on its way to the server: a moment the app may move to another.
    pub fn quiet(&self) -> bool {
        self.queue.is_empty() && self.saving.is_empty() && self.file_ops.is_empty() && !self.outgoing.iter().any(|o| o.draft.engine && (o.asking || o.waiting || o.undo || (o.away.is_none() && matches!(o.state, SendState::Held { .. }))))
    }

    /// A draft put on this server goes on with the files that can follow it: those still on this Mac
    /// are attached again, and the others are said to have stayed.
    fn carried(&mut self, id: &str, here: &inbox_api::Draft) {
        if !self.carry.remove(id) {
            return;
        }
        let Some(x) = self.find_mut(id) else { return };
        let lost = |a: &Attached| a.engine.as_ref().is_some_and(|e| !here.attachments.iter().any(|h| h.id == e.id));
        let gone: Vec<Attached> = x.fields.attachments.iter().filter(|a| lost(a)).cloned().collect();
        if gone.is_empty() {
            return;
        }
        x.fields.attachments.retain(|a| !lost(a));
        let mut stayed = Vec::new();
        for mut a in gone {
            match a.path().map(Path::to_path_buf).filter(|p| p.is_file()) {
                Some(path) => {
                    let token = self.next_token();
                    self.file_ops.push((id.to_owned(), FileOp::Path { token, path, name: a.name.clone(), mime: a.mime.clone() }));
                    (a.engine, a.token) = (None, Some(token));
                    if let Some(x) = self.find_mut(id) {
                        x.fields.attachments.push(a);
                    }
                }
                None => stayed.push(a.name),
            }
        }
        let list = self.find_mut(id).map(|x| x.fields.attachments.clone()).unwrap_or_default();
        self.happened.push(Happened::Files { id: id.to_owned(), token: None, list });
        if !stayed.is_empty() {
            let names: Vec<&str> = stayed.iter().map(String::as_str).collect();
            self.happened.push(Happened::Line(crate::words::files_stayed(&crate::words::list_and(&names), names.len())));
            // A message that was to go with them waits for the person.
            for out in self.waiting_on(id) {
                self.fail(out, crate::words::files_stayed(&crate::words::list_and(&names), names.len()));
            }
        }
    }

    /// A new engine draft that keeps another's words (`again`) starts with none of its files: they
    /// belong to the old draft. The engine copies each one over (`AttachCopy`); one it never took is
    /// attached again from this computer or its message, and any that can't be had leaves the list
    /// and is named, so the list never shows a file that wouldn't go. `theirs`: what the engine put
    /// on the new draft by itself (a forward's).
    fn bring_files(&mut self, id: &str, mut theirs: Vec<Attached>) {
        let going: HashSet<u64> = self.file_ops.iter().filter(|(d, _)| d == id).filter_map(|(_, op)| op.token()).collect();
        let Some(x) = self.find_mut(id) else { return };
        let had = std::mem::take(&mut x.fields.attachments);
        let nothing_to_do = theirs.is_empty() && had.iter().all(|a| a.engine.is_none() && a.token.is_none_or(|t| going.contains(&t)));
        let (mut list, mut ops, mut stayed) = (Vec::new(), Vec::new(), Vec::new());
        for mut a in had {
            // Not handed to any draft yet, or on its way to this one.
            if a.engine.is_none() && a.token.is_none_or(|t| going.contains(&t)) {
                list.push(a);
                continue;
            }
            let forwarded = matches!(a.source, Source::Forwarded { .. });
            if let Some(at) = theirs.iter().position(|t| t.engine == a.engine || (forwarded && same_part(&t.source, &a.source))) {
                list.push(theirs.remove(at));
                continue;
            }
            let held = a.engine.as_ref().map(|e| e.id.clone()).or_else(|| a.token.and_then(|t| self.copies.get(&t).cloned()));
            // Still waiting its turn for the draft before this one.
            if held.is_none()
                && let Some(at) = self.file_ops.iter().position(|(_, op)| op.token().is_some() && op.token() == a.token)
            {
                self.file_ops[at].0 = id.to_owned();
                list.push(a);
                continue;
            }
            let token = self.next_token();
            let op = match &a.source {
                _ if held.is_some() => {
                    let file = held.unwrap_or_default();
                    self.copies.insert(token, file.clone());
                    FileOp::Copy { token, file }
                }
                Source::File(path) | Source::Pasted(path) if a.unchanged() => FileOp::Path { token, path: path.clone(), name: a.name.clone(), mime: a.mime.clone() },
                Source::Forwarded { account, thread, message, part } if !thread.is_empty() => FileOp::Part { token, key: Key { account: account.clone(), id: thread.clone() }, message: message.clone(), part: part.clone() },
                _ => {
                    stayed.push(a.name);
                    continue;
                }
            };
            ops.push((id.to_owned(), op));
            (a.engine, a.token) = (None, Some(token));
            list.push(a);
        }
        // The original's own files that the person had taken off stay off.
        ops.extend(theirs.into_iter().filter_map(|t| t.engine).map(|e| (id.to_owned(), FileOp::Remove { id: e.id })));
        self.file_ops.extend(ops);
        if let Some(x) = self.find_mut(id) {
            x.fields.attachments.clone_from(&list);
        }
        if nothing_to_do {
            return;
        }
        self.happened.push(Happened::Files { id: id.to_owned(), token: None, list });
        if !stayed.is_empty() {
            let names: Vec<&str> = stayed.iter().map(String::as_str).collect();
            let words = crate::words::files_left(&crate::words::list_and(&names), names.len());
            // A message that was to go with them waits for the person.
            for out in self.waiting_on(id) {
                self.fail(out, words.clone());
            }
            self.happened.push(Happened::Line(words));
        }
    }

    fn waiting_on(&self, id: &str) -> Vec<u64> {
        self.outgoing.iter().filter(|o| o.waiting && o.draft.id == id).map(|o| o.id).collect()
    }

    /// Undo: the draft as it was, now (the demo's, or one not handed to the engine yet) or once the
    /// engine returns it (`Happened::Back`). The engine says whether it's too late: it takes one back for
    /// as long as nothing of it has left, a little past the hold.
    pub fn undo_send(&mut self, id: u64, now_ms: i64) -> Option<Draft> {
        if self.elsewhere(id) {
            return None;
        }
        // An invitation's answer is taken back, not opened to edit (round 18).
        if self.is_answer(id) && self.outgoing.iter().any(|o| o.id == id && !o.claimed && matches!(o.state, SendState::Held { .. } | SendState::Waiting)) {
            self.take_back(id, false);
            return None;
        }
        // Edit on one refused as maybe sent: its words come back as a draft of their own (the
        // engine ends the refused one, which nothing sends now).
        if let Some(at) = self.outgoing.iter().position(|o| o.id == id && o.state == SendState::Maybe) {
            let o = self.outgoing.remove(at);
            // The refused one ends with it, or it is back at the next launch with Send anyway.
            if let Some(eid) = o.engine {
                self.queue.push((Command::DiscardHeldSend(eid), Ask::Discard));
            }
            let from = (!o.draft.fields.from.is_empty()).then(|| o.draft.fields.from.clone());
            let mut d = o.draft;
            d.server = inbox_api::DraftServer::Local;
            d.account_words = None;
            // It may have gone still, however it is changed now.
            d.went = true;
            return Some(self.again(d, from));
        }
        // Going up (a large message in chunks): Undo stops it, and the draft comes back when the
        // engine says it's canceled (`moved_to`).
        if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == id && o.claimed && o.progress.is_some_and(|(s, t)| s < t)) {
            if let Some(eid) = o.engine {
                o.undo = true;
                o.asking = true;
                self.queue.push((Command::CancelSend(eid), Ask::Cancel { out: id }));
            }
            return None;
        }
        // (An answer on its way has no draft to come back as.)
        if self.is_answer(id) && self.outgoing.iter().any(|o| o.id == id && o.claimed) {
            return None;
        }
        // In the hold, waiting after it, or on its way out. (The demo's goes as its hold ends.)
        let takes = |o: &Outgoing| match o.state {
            SendState::Held { due_ms } => o.draft.engine || due_ms > now_ms,
            SendState::Scheduled { .. } | SendState::Waiting => true,
            _ => false,
        };
        let at = self.outgoing.iter().position(|o| o.id == id && !o.undo && takes(o))?;
        let o = &mut self.outgoing[at];
        if !o.draft.engine || o.waiting {
            let o = self.outgoing.remove(at);
            self.drafts.push(o.draft.clone());
            if !o.draft.engine {
                self.write();
            }
            return Some(o.draft);
        }
        o.undo = true;
        if let Some(eid) = o.engine {
            o.asking = true;
            self.queue.push((Command::UndoSend(eid), Ask::Undo { out: id }));
        }
        None
    }

    /// Moves sends on. The demo's complete here once the hold is over; the engine's are asked
    /// about while they're on their way. A discarded draft's Undo running out deletes it.
    /// Returns whether anything changed.
    pub fn tick(&mut self, now_ms: i64) -> bool {
        let mut changed = false;
        self.unanswered = if self.saving.is_empty() { None } else { self.unanswered.or(Some(now_ms)) };
        self.slow = self.unanswered.is_some_and(|since| now_ms - since >= UNANSWERED_MS);
        let _safe = self.keep_words(self.slow);
        // A countdown shown ("trying again in 20 s"): drawn again as its second changes.
        let shown = self.outgoing.iter().filter(|o| o.state == SendState::Waiting).filter_map(|o| o.why.as_ref().and_then(|(_, n)| *n)).filter(|n| *n > now_ms && *n - now_ms <= 90_000).map(|n| (n - now_ms + 999) / 1000).min();
        if shown != self.countdown {
            self.countdown = shown;
            changed = true;
        }
        if self.discarded.as_ref().is_some_and(|(_, until)| *until <= now_ms) {
            self.flush_discarded();
        }
        if self.answers_due_ms().is_some_and(|at| at <= now_ms) && !self.queue.iter().any(|(_, a)| matches!(a, Ask::Answers { .. })) {
            let due: Vec<String> = self.asked_before.iter().filter(|x| x.at_ms + ANSWER_GIVEN_UP_MS <= now_ms).map(|x| x.account.clone()).collect::<HashSet<_>>().into_iter().filter(|a| self.listed.contains(a) && self.asking_answers.insert(a.clone())).collect();
            for a in due {
                self.queue.push((Command::ListOutgoing(a.clone()), Ask::Answers { account: a }));
            }
        }
        let mut files = Vec::new();
        for o in self.outgoing.iter_mut().filter(|o| o.waiting && o.draft.engine && !o.draft.pending() && o.next_ms <= now_ms && files_open(&o.draft).is_some()) {
            o.next_ms = now_ms + 1000;
            files.push(o.draft.id.clone());
        }
        for id in files {
            self.refresh_files(&id);
        }
        let mut done = Vec::new();
        for o in &mut self.outgoing {
            // The engine's messages move on their own; its subscription says when. One whose
            // hold ended a moment ago and that nobody has taken is waiting to be able to go.
            if o.draft.engine {
                if let SendState::Held { due_ms } = o.state
                    && !o.claimed
                    && due_ms + WAIT_GRACE_MS <= now_ms
                {
                    o.state = SendState::Waiting;
                    o.at_ms = now_ms;
                    self.happened.push(Happened::Waiting(o.draft.fields.subject.clone()));
                    // Why it waits and when it's tried (`Outgoing.waiting`): the last snapshot was
                    // taken in the hold.
                    if let Some(eid) = o.engine {
                        self.queue.push((Command::Outgoing(eid), Ask::Poll { out: o.id }));
                    }
                    changed = true;
                }
                continue;
            }
            if let SendState::Held { due_ms } = o.state
                && due_ms <= now_ms
            {
                let all: Vec<&String> = o.draft.fields.to.iter().chain(&o.draft.fields.cc).chain(&o.draft.fields.bcc).collect();
                // The demo's stand-in for being offline: a recipient at wait.example waits.
                if all.iter().any(|a| address_of(a).ends_with("@wait.example")) {
                    o.state = SendState::Waiting;
                    o.at_ms = now_ms;
                    self.happened.push(Happened::Waiting(o.draft.fields.subject.clone()));
                    changed = true;
                    continue;
                }
                if all.iter().any(|a| address_of(a).ends_with("@fail.example")) {
                    done.push(o.id);
                } else if all.iter().any(|a| address_of(a).ends_with("@unclear.example")) {
                    o.state = SendState::Unclear;
                    self.happened.push(Happened::Unclear(o.id));
                } else {
                    o.state = SendState::Sent;
                    self.happened.push(Happened::Gone(o.draft.fields.subject.clone()));
                }
                o.at_ms = now_ms;
                changed = true;
            }
        }
        for id in done {
            if let Some(at) = self.outgoing.iter().position(|o| o.id == id) {
                let o = self.outgoing.remove(at);
                self.drafts.push(o.draft.clone());
                self.write();
                self.happened.push(Happened::Failed(o.draft, "The server refused a recipient address.".to_owned()));
            }
        }
        changed
    }

    /// A message another Mac has: nothing here can change it, which is said.
    fn elsewhere(&mut self, id: u64) -> bool {
        let Some(mac) = self.outgoing.iter().find(|o| o.id == id).and_then(|o| o.away.as_ref()).map(|a| a.mac.clone()) else { return false };
        self.happened.push(Happened::Note(crate::words::message_elsewhere(&mac)));
        true
    }

    /// "Check again" on a message whose sending isn't known: looks for it in Sent (the demo's
    /// was sent).
    pub fn check_again(&mut self, id: u64) {
        if self.elsewhere(id) {
            return;
        }
        let Some(o) = self.outgoing.iter_mut().find(|o| o.id == id && matches!(o.state, SendState::Unclear | SendState::NotFound)) else { return };
        match (o.draft.engine, o.engine) {
            (false, _) => o.state = SendState::Sent,
            (true, Some(eid)) => {
                o.asking = true;
                self.queue.push((Command::DriveOutgoing(eid), Ask::Drive { out: id }));
            }
            _ => {}
        }
    }

    /// "Try now" on a message waiting to send: the engine checks the account at once (its
    /// backoff cleared) and tries the message.
    pub fn try_now(&mut self, id: u64) {
        if self.elsewhere(id) {
            return;
        }
        let Some(o) = self.outgoing.iter_mut().find(|o| o.id == id && o.state == SendState::Waiting) else { return };
        if let Some(eid) = o.engine {
            o.asking = true;
            let account = o.draft.account.clone();
            self.queue.push((Command::CheckNow(Some(account)), Ask::Check));
            self.queue.push((Command::DriveOutgoing(eid), Ask::Drive { out: id }));
        }
    }

    /// "Send again": a new hold. The demo's at once (its unclear address resolves the second
    /// time); the engine's only once Sent has no match, when it answers (`Happened::HeldAgain`).
    pub fn send_again(&mut self, id: u64, now_ms: i64) -> Option<u64> {
        if self.elsewhere(id) {
            return None;
        }
        if self.outgoing.iter().any(|o| o.id == id && o.state == SendState::Maybe) {
            return self.send_anyway(id, now_ms);
        }
        let at = self.outgoing.iter().position(|o| o.id == id && matches!(o.state, SendState::Unclear | SendState::NotFound))?;
        if self.outgoing[at].draft.engine {
            let o = &mut self.outgoing[at];
            if let (SendState::NotFound, Some(eid)) = (&o.state, o.engine) {
                o.asking = true;
                self.queue.push((Command::RetrySend(eid), Ask::Retry { out: id }));
            }
            return None;
        }
        let mut o = self.outgoing.remove(at);
        for t in o.draft.fields.to.iter_mut().chain(o.draft.fields.cc.iter_mut()) {
            *t = t.replace("@unclear.example", "@example.test");
        }
        self.seq += 1;
        o.id = self.seq;
        o.state = SendState::Held { due_ms: now_ms + (HOLD_SECS * 1000.0) as i64 };
        self.outgoing.push(o);
        Some(self.seq)
    }

    /// When (wall-clock ms) the outbox next has something to do by itself: a demo message's
    /// hold running out, an engine message to ask about, a discarded draft's Undo running out.
    pub fn next_due_ms(&self) -> Option<i64> {
        let sends = self.outgoing.iter().filter_map(|o| match (o.draft.engine, &o.state) {
            (false, SendState::Held { due_ms }) => Some(*due_ms),
            _ => None,
        });
        let write_down = self.unanswered.filter(|_| !self.slow).map(|since| since + UNANSWERED_MS);
        sends.chain(write_down).chain(self.discarded.as_ref().map(|(_, until)| *until)).chain(self.answers_due_ms().filter(|_| self.asking_answers.is_empty())).min()
    }

    /// When (wall-clock ms) a message in its hold next shows a second less (N1: its card and row
    /// count down with its notice, even once another notice has taken that one's place).
    pub fn next_count_ms(&self, now_ms: i64) -> Option<i64> {
        self.outgoing
            .iter()
            .filter_map(|o| match o.state {
                SendState::Held { due_ms } if o.progress.is_none() && due_ms > now_ms => Some(due_ms - ((due_ms - now_ms) as u64).div_ceil(1000).saturating_sub(1) as i64 * 1000),
                _ => None,
            })
            .min()
    }

    /// What a conversation shows of its messages on their way. Once the engine has accepted
    /// one, the conversation has the message itself: it stays until the conversation shows that
    /// copy (`thread_view`; W5: for a frame between them the reply under it moved up into its
    /// place), at most `COPY_WAIT_MS`. One Undo is taking back stays until its draft is back,
    /// which takes its place in that frame (the words travel from it, `Tx::launch`).
    pub fn outgoing_for(&self, thread: &Key, now_ms: i64) -> impl Iterator<Item = &Outgoing> {
        let t = (thread.account.clone(), thread.id.clone());
        self.outgoing.iter().filter(move |o| o.draft.thread.as_ref() == Some(&t) && !matches!(o.state, SendState::Failed(_)) && !(o.draft.engine && o.state == SendState::Sent && now_ms - o.at_ms > COPY_WAIT_MS))
    }

    /// The engine answered `ask`.
    pub fn answer(&mut self, ask: Ask, result: Result<Answer, Fault>, now_ms: i64) {
        match &result {
            Ok(Answer::Draft(d)) => {
                let now = said(&from_engine(d.clone(), None).fields);
                self.confirmed.insert(d.id.clone(), now);
                if !matches!(ask, Ask::Reread { .. }) {
                    self.knows(&d.id, now);
                }
            }
            Ok(Answer::Submission(s)) => self.sent_as(s),
            Ok(Answer::OutgoingList(list)) => list.iter().for_each(|s| self.sent_as(s)),
            _ => {}
        }
        if let Ask::Save { id } = &ask
            && self.asked_back.contains_key(id)
        {
            let id = id.clone();
            return self.heard_back(&id, result);
        }
        match (ask, result) {
            // The service went away with these on their way: whether they took is asked first, or
            // they are asked again, so nothing written is lost and nothing is sent twice.
            (Ask::Begin { local }, Err(Fault::Closed)) if self.comes_back => {
                self.ask_to_begin(&local);
            }
            (Ask::Save { id } | Ask::Reread { id }, Err(Fault::Closed)) if self.comes_back => self.read_again(&id),
            (Ask::Save { id }, Err(Fault::Provider(p))) if p.reason == "sentElsewhere" => {
                self.record_elsewhere(&id, 0, ElsewhereSend::Gone, true, false);
            }
            (Ask::Save { id }, Err(Fault::Provider(p))) if p.reason == "draftSending" => {
                self.record_elsewhere(&id, 0, ElsewhereSend::Sending, true, true);
            }
            // (A draft that's gone answers as a storage fault.)
            (Ask::Save { id }, Err(Fault::Stale | Fault::Storage | Fault::Invalid)) if self.comes_back && !self.reread.contains(&id) => self.read_again(&id),
            (Ask::Files { id, token }, Err(Fault::Closed)) if self.comes_back => {
                self.files_done.extend(token);
                if let Some(x) = self.find_mut(&id) {
                    x.fields.attachments.retain(|a| token.is_none() || a.token != token);
                }
                self.happened.push(Happened::FileRefused { id: id.clone(), token, fault: Fault::Closed });
                self.read_again(&id);
            }
            (Ask::Reread { id }, Err(Fault::Provider(p))) if p.reason == "sentElsewhere" => {
                self.record_elsewhere(&id, 0, ElsewhereSend::Gone, true, false);
            }
            (Ask::Reread { id }, Err(Fault::Provider(p))) if p.reason == "draftSending" => {
                self.record_elsewhere(&id, 0, ElsewhereSend::Sending, true, true);
            }
            (Ask::Reread { id }, result) => {
                self.saving.remove(&id);
                if let Ok(Answer::Draft(d)) = &result {
                    self.keep_theirs(d);
                    if let Some(x) = self.find_mut(&id) {
                        x.revision = d.revision;
                    }
                }
                if result.is_ok() && self.find_mut(&id).is_some() {
                    self.again.remove(&id);
                    self.queue_save(&id);
                } else if result.is_err()
                    && let Some(account) = self.drafts.iter().find(|x| x.id == id).map(|x| x.account.clone())
                {
                    // It may be gone: discarded on another device while it's written here.
                    self.queue.push((Command::ListDrafts(account), Ask::Gone { id }));
                } else {
                    self.reread.remove(&id);
                    self.settled(&id);
                }
            }
            (Ask::Gone { id }, result) => {
                self.reread.remove(&id);
                if self.sending_elsewhere.contains_key(&id) {
                    self.settled(&id);
                } else if self.gone_out.values().any(|(d, _)| d == &id) {
                    self.record_elsewhere(&id, 0, ElsewhereSend::Gone, true, false);
                } else {
                    let gone = matches!(&result, Ok(Answer::DraftIds(ids)) if !ids.contains(&id));
                    let at = self.drafts.iter().position(|x| x.id == id);
                    match at.filter(|at| gone && !said_nothing(&self.drafts[*at].fields)) {
                        // What's written here goes on as a new draft, with the files that can follow it.
                        Some(at) => {
                            self.again.remove(&id);
                            let mut d = self.drafts.remove(at);
                            self.forget_files(&id);
                            d.server = inbox_api::DraftServer::Local;
                            d.account_words = None;
                            d.other = None;
                            let from = (!d.fields.from.is_empty()).then(|| d.fields.from.clone());
                            let draft = self.again(d, from);
                            self.happened.push(Happened::Began { local: id, draft, again: true });
                        }
                        None => self.settled(&id),
                    }
                }
            }
            (Ask::Send { out }, Err(Fault::Closed)) | (Ask::Unsure { out }, Err(Fault::Closed)) if self.comes_back => {
                if let Some(o) = self.outgoing.iter().find(|o| o.id == out) {
                    self.queue.push((Command::ListOutgoing(o.draft.account.clone()), Ask::Unsure { out }));
                }
            }
            (Ask::Unsure { out }, Ok(Answer::OutgoingList(list))) => {
                let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) else { return };
                let draft = o.draft.id.clone();
                o.asking = false;
                // Asked again only now, the Mac it was sent through being back: the person has been
                // told since, so it's never sent by itself.
                let parted = o.away.take().is_some();
                // Undo was pressed while nobody could answer: it counts now, whatever became of the
                // message.
                let undo = std::mem::take(&mut o.undo);
                let (after, at_ms) = (o.after, o.at_ms);
                let earlier = |s: &&inbox_api::Outgoing| s.id <= after || matches!(s.state.as_str(), "canceled" | "rejected") && s.due_ms <= at_ms;
                match list.iter().filter(|s| s.draft.id == draft && !earlier(s)).max_by_key(|s| s.id) {
                    Some(s) if undo && s.state != "canceled" => {
                        (o.engine, o.undo, o.asking) = (Some(s.id), true, true);
                        self.queue.push((Command::UndoSend(s.id), Ask::Undo { out }));
                    }
                    // It began: followed from here, as if it had been answered.
                    Some(s) => {
                        (o.engine, o.undo) = (Some(s.id), undo);
                        self.moved_to(out, s, now_ms);
                    }
                    // The engine never had it, and isn't given it any more: the draft again.
                    None if undo => {
                        if let Some(at) = self.outgoing.iter().position(|o| o.id == out) {
                            let o = self.outgoing.remove(at);
                            self.drafts.push(o.draft.clone());
                            self.happened.push(Happened::Back(o.draft));
                        }
                    }
                    None if parted => self.fail(out, "Couldn't send. It's in Drafts.".to_owned()),
                    // The engine never had it: sent now.
                    None => {
                        o.waiting = true;
                        self.try_send(out);
                    }
                }
            }
            (Ask::Unsure { out }, result) => {
                let f = result.err().unwrap_or(Fault::Invalid);
                self.fail(out, why(&f));
            }
            (Ask::Undo { out }, Err(Fault::Closed)) if self.comes_back => {
                if let Some(e) = self.outgoing.iter().find(|o| o.id == out).and_then(|o| o.engine) {
                    self.queue.push((Command::UndoSend(e), Ask::Undo { out }));
                }
            }
            // The one it was begun as went out already, or was written in elsewhere since the last run: these
            // words were never in it. They begin a draft of their own, and that one stays as it is.
            (Ask::Begin { local }, Ok(Answer::Draft(d))) if self.is_another(&local, &d) => {
                if d.server != inbox_api::DraftServer::SentElsewhere {
                    if !self.drafts.iter().any(|x| x.id == d.id) {
                        let theirs = self.with_files(from_engine(d.clone(), None));
                        self.drafts.push(theirs);
                    }
                    self.tell_too(local.clone(), crate::words::WRITTEN_TWICE);
                } else if self.brought.contains(&local)
                    && let Some(ours) = self.find_mut(&local).map(|x| x.clone())
                {
                    self.unsent.remove(&local);
                    let here = self.gone_out.values().any(|(draft, _)| *draft == d.id);
                    self.happened.push(Happened::Note(crate::words::went_before(named(&ours).as_deref(), here, true)));
                    // The engine kept what wasn't sent of it: these very words, in a draft already.
                    if let Some(there) = self.stands_in(&d.id, said(&ours.fields)).cloned() {
                        self.brought.remove(&local);
                        self.drafts.retain(|x| x.id != local);
                        self.file_ops.retain(|(d, _)| *d != local);
                        self.happened.push(Happened::Began { local, draft: there, again: true });
                        return;
                    }
                }
                let sent_there = d.server == inbox_api::DraftServer::SentElsewhere && !self.gone_out.values().any(|(draft, _)| *draft == d.id);
                if let Some(x) = self.find_mut(&local) {
                    x.went |= sent_there;
                }
                self.seq += 1;
                self.begun.insert(local.clone(), begin_id(&format!("{local}-{}", self.seq)));
                self.ask_to_begin(&local);
            }
            (Ask::Begin { local }, Ok(Answer::Draft(d))) => {
                let keep = self.keep.remove(&local);
                let brought = self.brought.remove(&local);
                let drop = self.drop.remove(&local);
                let sent = !self.waiting_on(&local).is_empty();
                let thrown = self.discarded.as_ref().is_some_and(|(d, _)| d.id == local);
                // Begun in the run before, it may be listed already, without the words that are here.
                if self.find_mut(&local).is_some() {
                    self.drafts.retain(|x| x.id != d.id);
                }
                let Some(old) = self.find_mut(&local) else {
                    self.queue.push((Command::DiscardDraft { id: d.id, revision: d.revision }, Ask::Discard));
                    return;
                };
                let mut new = from_engine(d, Some(old));
                let id = new.id.clone();
                let theirs: Vec<Attached> = new.fields.attachments.iter().filter(|a| a.engine.is_some()).cloned().collect();
                // Sent, or closed with something written, before the engine made it: what the
                // person saw is what stays. (Open in the composer, `adopt` puts the two together.)
                let made = new.clone();
                let written = !keep && !drop && (sent || !old.is_empty());
                if written {
                    new.fields = as_written(&old.fields, &made.fields, new.mode);
                    new.thread = new.thread.take().or_else(|| old.thread.clone());
                }
                if keep {
                    new.fields = late(&old.fields, &made.fields, new.mode, Stands::All);
                    new.thread = old.thread.clone();
                }
                *old = new.clone();
                self.begun.remove(&local);
                self.refused_at.remove(&local);
                self.came_back.remove(&local);
                if self.unsent.remove(&local) {
                    self.say_unsent(new.clone());
                }
                if let Some(words) = self.untold.remove(&local) {
                    self.untold.insert(id.clone(), words);
                }
                if let Some((partner, here)) = self.twins.remove(&local) {
                    if let Some((back_ref, _)) = self.twins.get_mut(&partner) {
                        *back_ref = id.clone();
                    }
                    self.twins.insert(id, (partner, here));
                }
                // Its files follow it to the engine's id.
                self.forget_files(&local);
                self.keep_files(&new);
                for (d, _) in self.file_ops.iter_mut().filter(|(d, _)| *d == local) {
                    d.clone_from(&new.id);
                }
                if drop {
                    self.file_ops.retain(|(d, _)| *d != new.id);
                    self.drafts.retain(|x| x.id != new.id);
                    self.queue.push((Command::DiscardDraft { id: new.id, revision: new.revision }, Ask::Discard));
                    return;
                }
                self.happened.push(Happened::Began { local, draft: if written { made } else { new.clone() }, again: keep || brought });
                if keep {
                    self.bring_files(&new.id, theirs);
                }
                // Files attached while it was being begun go now.
                self.next_file_op(&new.id);
                if keep || written {
                    self.queue_save(&new.id);
                } else if thrown {
                    self.queue.push((Command::DiscardDraft { id: new.id.clone(), revision: new.revision }, Ask::Discard));
                }
                for out in self.waiting_on(&new.id) {
                    self.try_send(out);
                }
            }
            (Ask::Begin { local }, result) => {
                if self.unsent.remove(&local)
                    && let Some(d) = self.find_mut(&local).map(|d| d.clone())
                {
                    self.say_unsent(d);
                }
                // A reply or forward the engine can't begin from its original (its text isn't
                // on this computer yet): the person keeps writing while the original is fetched
                // and the engine tries again; failing that, it goes as a new message.
                // Sent already or not: it's found where it is now.
                let reply = self.find_mut(&local).filter(|d| d.mode != Mode::New && d.parent.is_some()).map(|d| (d.thread_key(), d.parent.clone(), d.account.clone(), d.fields.from.clone()));
                let refused = matches!(&result, Err(Fault::Invalid | Fault::Offline | Fault::Stale) | Err(Fault::Provider(_)));
                if let Some((thread, Some(parent), account, from)) = reply.filter(|_| refused && !self.drop.contains(&local)) {
                    if !self.retried.contains(&local)
                        && let Some(key) = thread
                    {
                        self.retried.insert(local.clone());
                        self.queue.push((Command::Hydrate { key, message: parent }, Ask::Original { local }));
                        return;
                    }
                    self.retried.remove(&local);
                    let forward = self.find_mut(&local).is_some_and(|d| d.mode == Mode::Forward);
                    let sent = self.waiting_on(&local);
                    // A forward is its original: it never goes without. It stays what it is, asked for
                    // again as it's written on and when it's sent; sent already, it waits in Drafts.
                    if forward {
                        self.unbegun.insert(local.clone());
                        self.refused_at.insert(local.clone(), now_ms);
                        if sent.is_empty() {
                            self.happened.push(Happened::Without { id: local, words: crate::words::FORWARD_NOT_READ.to_owned() });
                        }
                        for out in sent {
                            self.fail(out, crate::words::FORWARD_WAITS.to_owned());
                        }
                        return;
                    }
                    let mut went = false;
                    if let Some(d) = self.find_mut(&local) {
                        d.mode = Mode::New;
                        d.parent = None;
                        d.begun_in = d.thread.take();
                        went = d.went;
                    }
                    self.keep.insert(local.clone());
                    // From the address the message was sent to, as the reply would have been.
                    let from = (!from.is_empty()).then_some(from);
                    self.queue.push((Command::BeginDraft { from, account, mode: ComposeMode::New, parent: None, id: Some(self.begun_as(&local)), went }, Ask::Begin { local: local.clone() }));
                    // A forward says what it goes without before it's sent.
                    if sent.is_empty() {
                        let words = concat!("The original isn't on ", mac!(), " yet, so this will go as a new message.");
                        self.happened.push(Happened::Without { id: local, words: words.to_owned() });
                    }
                    return;
                }
                self.keep.remove(&local);
                self.drop.remove(&local);
                self.retried.remove(&local);
                // Not about any address the person wrote (none yet): an Invalid here is the engine
                // unable to make the draft, never "one of the addresses can't be used" (round 18).
                let why = match result {
                    Err(Fault::Invalid) | Ok(_) => crate::words::NOT_BEGUN.to_owned(),
                    Err(f) => why(&f),
                };
                // With something written it stays, in Drafts or open as it is, and says so; its draft
                // is asked for again as it's written on or sent.
                let sent = self.waiting_on(&local);
                if !sent.is_empty() || self.draft(&local).is_some_and(|d| !d.is_empty()) {
                    self.unbegun.insert(local);
                    if sent.is_empty() {
                        self.happened.push(Happened::Line(crate::words::NOT_KEPT_YET.to_owned()));
                    }
                    for out in sent {
                        self.fail(out, crate::words::NOT_BEGUN_KEPT.to_owned());
                    }
                    return;
                }
                self.drafts.retain(|d| d.id != local);
                self.happened.push(Happened::NotBegun { local, why });
            }
            (Ask::Original { local }, _) => {
                // Fetched or not, the engine tries again; a second refusal sends it as new.
                self.ask_to_begin(&local);
            }
            (Ask::Save { id }, result) => {
                self.saving.remove(&id);
                self.reread.remove(&id);
                match result {
                    Ok(Answer::Draft(d)) => {
                        save_log(|| format!("saved {}", d.fields.body.len()));
                        if let Some(said) = self.sent_said.remove(&id) {
                            self.held.entry(id.clone()).or_default().insert(self.on.clone(), said);
                        }
                        self.carried(&id, &d);
                        if let Some(x) = self.find_mut(&id) {
                            x.revision = d.revision;
                            x.went |= d.went.is_some();
                            note_server(x, &d.server);
                            if let Some(f) = d.from {
                                x.fields.from = f;
                            }
                        }
                        if self.discarded.as_ref().is_some_and(|(x, until)| x.id == id && *until != i64::MAX) {
                            self.again.remove(&id);
                            self.queue.push((Command::DiscardDraft { id: id.clone(), revision: d.revision }, Ask::Discard));
                            return;
                        }
                        self.settled(&id);
                        if !self.again.contains(&id) && self.flush_wanted.remove(&id) {
                            self.queue.push((Command::FlushDraft { id: id.clone() }, Ask::Flush));
                        }
                    }
                    Err(f) => {
                        self.sent_said.remove(&id);
                        self.again.remove(&id);
                        self.flush_wanted.remove(&id);
                        for out in self.waiting_on(&id) {
                            self.fail(out, why(&f));
                        }
                        self.next_file_op(&id);
                    }
                    Ok(_) => {}
                }
            }
            (Ask::ListOut, Ok(Answer::OutgoingList(list))) => {
                for o in &list {
                    match self.outgoing.iter().find(|x| x.engine == Some(o.id)).map(|x| x.id) {
                        Some(out) => self.moved_to(out, o, now_ms),
                        None => self.adopt(o, now_ms),
                    }
                }
            }
            (Ask::Answers { account }, result) => {
                // Not answered: looked for again at the next start.
                if let Ok(Answer::OutgoingList(list)) = result {
                    self.look_for_answers(&account, &list, now_ms);
                }
            }
            (Ask::Adopt, Ok(Answer::Submission(o))) => self.adopt(&o, now_ms),
            (Ask::Refused { why, fields, news }, Ok(Answer::Draft(d))) => {
                // Changed since: the person has it in hand.
                if d.fields != *fields {
                    return;
                }
                let back = match self.drafts.iter().find(|x| x.id == d.id) {
                    Some(here) => here.clone(),
                    None => {
                        let back = self.with_files(from_engine(d, None));
                        self.drafts.push(back.clone());
                        back
                    }
                };
                if let Some(key) = news {
                    self.refusal_said(key);
                    self.happened.push(Happened::Failed(back, why));
                } else {
                    self.happened.push(Happened::StillNotSent(back, why));
                }
            }
            // Sent again, or discarded, since.
            (Ask::Refused { .. }, _) => {}
            (Ask::ListOut | Ask::Adopt, _) => {}
            (Ask::UndoDiscard, Ok(Answer::Draft(d))) => {
                let old = self.discarded.take().map(|(d, _)| d);
                let back = from_engine(d, old.as_ref());
                self.keep_files(&back);
                self.drafts.push(back.clone());
                self.happened.push(Happened::Back(back));
            }
            (Ask::UndoDiscard, _) => {
                self.flush_discarded();
                self.happened.push(Happened::Note("The draft couldn't be brought back: it was discarded too long ago.".to_owned()));
            }
            (Ask::People { query }, Ok(Answer::People(hits))) => {
                if query == self.people_query {
                    let name = |n: &str| n.trim().to_lowercase();
                    self.people_doubt = hits.iter().filter(|h| !h.written_to && !name(&h.name).is_empty() && hits.iter().any(|o| o.written_to && name(&o.name) == name(&h.name) && !o.address.eq_ignore_ascii_case(&h.address))).map(|h| h.address.to_ascii_lowercase()).collect();
                    self.people = hits.into_iter().map(|h| (h.name, h.address)).collect();
                }
            }
            (Ask::People { .. }, _) => {}
            (Ask::Name { address }, Ok(Answer::People(hits))) => {
                if let Some(h) = hits.into_iter().find(|h| h.address.eq_ignore_ascii_case(&address) && !h.name.trim().is_empty() && !h.name.eq_ignore_ascii_case(&h.address)) {
                    self.named.push((address, h.name));
                }
            }
            (Ask::Name { .. }, _) => {}
            (Ask::Check, _) => {}
            (Ask::Images, Ok(Answer::ImageSenders(list))) => {
                self.image_senders = Some(list);
                self.images_changed = true;
            }
            (Ask::Images, _) => {}
            (Ask::SentCounts, Ok(Answer::SentCounts(list))) => {
                for (address, n) in list {
                    self.sent_counts.insert(address.to_lowercase(), n);
                }
                // Drawn again with the next answer's frame, as the image senders are.
                self.images_changed = true;
            }
            (Ask::SentCounts, _) => {}
            (Ask::Flush, _) => {}
            (Ask::KeepOther { id }, Ok(Answer::Draft(other))) => {
                let other = from_engine(other, None);
                let subject = other.fields.subject.clone();
                if !self.drafts.iter().any(|x| x.id == other.id) {
                    self.drafts.push(other);
                }
                self.happened.push(Happened::KeptOther(subject));
                self.queue.push((Command::ResolveDraft { id: id.clone(), keep: inbox_api::DraftKeep::Local }, Ask::Resolve { id }));
            }
            (Ask::KeepOther { .. }, Err(f)) => self.happened.push(Happened::Line(format!("The other version couldn't be kept, so this one wasn't saved over it. {}", why(&f)))),
            (Ask::KeepOther { .. }, _) => {}
            (Ask::Resolve { .. }, Err(f)) => self.happened.push(Happened::Line(format!("This version couldn't be saved to the account. {}", why(&f)))),
            (Ask::Resolve { .. }, _) => {}
            (Ask::FindOther { id, account, at_ms, open }, Ok(Answer::DraftRows(rows))) => match other_version(&rows, &account, at_ms) {
                Some(entry) if open => {
                    let conversation = rows.iter().find(|r| !r.local && r.id == entry).and_then(|r| r.conversation.clone());
                    self.happened.push(Happened::OpenOther { account, entry, conversation });
                }
                Some(entry) => self.keep_other(&id, &account, &entry),
                None => self.happened.push(Happened::Line(crate::words::DRAFT_OTHER_MISSING.to_owned())),
            },
            (Ask::FindOther { .. }, _) => self.happened.push(Happened::Line(crate::words::DRAFT_OTHER_MISSING.to_owned())),
            (Ask::Cancel { out }, result) => {
                if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) {
                    o.asking = false;
                    if result.is_err() {
                        o.undo = false;
                        self.happened.push(Happened::TooLate(out));
                    }
                }
            }
            (Ask::Files { id, token }, result) => {
                self.saving.remove(&id);
                self.files_done.extend(token);
                let done = self.files_done.clone();
                match result {
                    Ok(Answer::Attached { draft, .. } | Answer::Draft(draft)) => {
                        let list = match self.find_mut(&id) {
                            Some(x) => {
                                x.revision = draft.revision;
                                x.fields.attachments = merge_files(&x.fields.attachments, &draft, token, &done);
                                x.fields.attachments.clone()
                            }
                            None => merge_files(&[], &draft, token, &done),
                        };
                        // Taken off while it was being attached: off it comes now.
                        if let Some(t) = token
                            && self.cancelled.remove(&t)
                            && let Some(newest) = draft.attachments.iter().max_by_key(|a| a.taken_ms)
                        {
                            self.file_ops.insert(0, (id.clone(), FileOp::Remove { id: newest.id.clone() }));
                        }
                        let x = self.find_mut(&id).cloned();
                        if let Some(x) = x {
                            self.keep_files(&x);
                        }
                        self.happened.push(Happened::Files { id: id.clone(), token, list });
                    }
                    Err(f) => {
                        let mut name = None;
                        if let Some(x) = self.find_mut(&id) {
                            name = x.fields.attachments.iter().find(|a| token.is_some() && a.token == token).map(|a| a.name.clone());
                            x.fields.attachments.retain(|a| token.is_none() || a.token != token);
                        }
                        // A message waiting to go never goes without a file it was to carry.
                        if let Some(name) = name {
                            for out in self.waiting_on(&id) {
                                self.fail(out, attach_refused(&f, &name));
                            }
                        }
                        self.happened.push(Happened::FileRefused { id: id.clone(), token, fault: f });
                    }
                    Ok(_) => {}
                }
                self.settled(&id);
            }
            (ask @ (Ask::Discard | Ask::List(_) | Ask::Get), Ok(Answer::DraftIds(ids))) => {
                if let Ask::List(account) = ask {
                    self.lists.insert(account, ids.iter().cloned().collect());
                }
                for id in ids {
                    if self.find_mut(&id).is_none() {
                        self.queue.push((Command::GetDraft(id), Ask::Get));
                    }
                }
            }
            (Ask::Get, Ok(Answer::Draft(d))) => {
                if self.find_mut(&d.id).is_none() {
                    let d = self.with_files(from_engine(d, None));
                    self.drafts.push(d);
                }
            }
            (Ask::Discard | Ask::List(_) | Ask::Get, _) => {}
            (Ask::Send { out }, Ok(Answer::Submission(s))) => {
                let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) else { return };
                o.engine = Some(s.id);
                o.asking = false;
                if o.undo {
                    o.asking = true;
                    self.queue.push((Command::UndoSend(s.id), Ask::Undo { out }));
                } else {
                    self.moved_to(out, &s, now_ms);
                }
            }
            (Ask::Send { out }, result) => {
                let f = result.err().unwrap_or(Fault::Invalid);
                let id = self.outgoing.iter().find(|o| o.id == out).map(|o| o.draft.id.clone());
                if matches!(&f, Fault::Provider(p) if p.reason == "draftSending")
                    && let Some(id) = id
                {
                    self.record_elsewhere(&id, 0, ElsewhereSend::Sending, true, true);
                } else if matches!(&f, Fault::Provider(p) if p.reason == "sentElsewhere")
                    && let Some(id) = id
                {
                    self.record_elsewhere(&id, 0, ElsewhereSend::Gone, true, false);
                } else if f == Fault::Storage
                    && let Some(id) = id
                {
                    if let Some((_, st)) = self.sending_elsewhere.get(&id).cloned() {
                        self.record_elsewhere(&id, 0, st, true, false);
                    } else if self.gone_out.values().any(|(d, _)| d == &id) {
                        self.record_elsewhere(&id, 0, ElsewhereSend::Gone, true, false);
                    } else {
                        self.fail(out, why(&f));
                    }
                } else {
                    self.fail(out, why(&f));
                }
            }
            (Ask::TakeBack { out, replaced }, Ok(Answer::Draft(d))) => {
                if let Some(at) = self.outgoing.iter().position(|o| o.id == out) {
                    let o = self.outgoing.remove(at);
                    if let Some(e) = o.engine {
                        self.answers.remove(&e);
                        if !replaced {
                            self.happened.push(Happened::TakenBack(e));
                        }
                    }
                }
                save_log(|| "answer-taken-back".to_owned());
                self.queue.push((Command::DiscardDraft { id: d.id, revision: d.revision }, Ask::Discard));
            }
            // A later answer took its place and the engine had already ended it, or it's no
            // longer in its hold: what it is now is asked (canceled goes quietly; gone is sent).
            (Ask::TakeBack { out, replaced: true }, _) => {
                if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) {
                    o.next_ms = 0;
                    if let Some(e) = o.engine {
                        self.queue.push((Command::Outgoing(e), Ask::Poll { out }));
                    }
                }
            }
            (Ask::TakeBack { out, replaced: false }, _) => {
                if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) {
                    o.undo = false;
                    o.asking = false;
                    o.next_ms = 0;
                }
                self.happened.push(Happened::TooLate(out));
            }
            (Ask::Undo { out }, Ok(Answer::Draft(d))) => {
                let Some(at) = self.outgoing.iter().position(|o| o.id == out) else { return };
                let o = self.outgoing.remove(at);
                if let Some(e) = o.engine {
                    self.gone_out.remove(&e);
                }
                self.sending_elsewhere.remove(&d.id);
                let back = from_engine(d, Some(&o.draft));
                self.drafts.retain(|x| x.id != back.id);
                self.drafts.push(back.clone());
                if o.quiet {
                    self.happened.push(Happened::Note(crate::words::UNSCHEDULED.to_owned()));
                } else {
                    self.happened.push(Happened::Back(back));
                }
            }
            (Ask::Undo { out }, _) => {
                if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) {
                    o.undo = false;
                    o.asking = false;
                    o.next_ms = 0;
                }
                self.happened.push(Happened::TooLate(out));
            }
            (Ask::Poll { out } | Ask::Drive { out } | Ask::Retry { out }, Ok(Answer::Submission(s))) => {
                let mut still = false;
                if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) {
                    o.asking = false;
                    // Send now didn't reach it: it goes when it was to go, and says so.
                    still = o.sooner.take().is_some_and(|(at_ms, _)| s.state == "scheduled" && s.due_ms == at_ms);
                }
                if still {
                    self.happened.push(Happened::Note(crate::words::STILL_SCHEDULED.to_owned()));
                }
                self.moved_to(out, &s, now_ms);
            }
            // Send now came too late for the ten seconds it needs: asked again with a little more, and
            // if that doesn't do it either, the message is what it was, and says so.
            (Ask::Retry { out } | Ask::Poll { out }, Err(Fault::Closed)) if self.comes_back && self.outgoing.iter().any(|o| o.id == out && o.sooner.is_some() && o.engine.is_some()) => {
                // It may have taken the new time before it went away: how it stands is asked first.
                if let Some(op) = self.outgoing.iter().find(|o| o.id == out).and_then(|o| o.engine) {
                    self.queue.push((Command::Outgoing(op), Ask::Poll { out }));
                }
            }
            (Ask::Retry { out }, Err(f)) if self.outgoing.iter().any(|o| o.id == out && o.sooner.is_some()) => {
                let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) else { return };
                let Some(((at_ms, tries), op)) = o.sooner.zip(o.engine) else { return };
                if f == Fault::Invalid && tries < 4 {
                    let due_ms = now_ms + (HOLD_SECS * 1000.0) as i64 + 1_000 * (i64::from(tries) + 1);
                    (o.sooner, o.state) = (Some((at_ms, tries + 1)), SendState::Held { due_ms });
                    self.queue.push((Command::Reschedule { op, at_ms: due_ms }, Ask::Retry { out }));
                    return;
                }
                (o.sooner, o.asking, o.next_ms) = (None, false, 0);
                o.state = SendState::Scheduled { at_ms };
                self.happened.push(Happened::Note(crate::words::STILL_SCHEDULED.to_owned()));
                // The service gone with it: what it made of it is asked.
                self.queue.push((Command::Outgoing(op), Ask::Poll { out }));
            }
            (Ask::Retry { out }, Err(Fault::Full)) => {
                if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) {
                    o.asking = false;
                    o.next_ms = 0;
                    self.happened.push(Happened::Note(crate::words::SEND_AGAIN_BUSY.to_owned()));
                }
            }
            (Ask::Poll { out } | Ask::Drive { out } | Ask::Retry { out }, _) => {
                if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) {
                    o.asking = false;
                    o.next_ms = 0;
                }
            }
            (Ask::Recover { out }, result) => {
                let Some(at) = self.outgoing.iter().position(|o| o.id == out) else { return };
                let o = self.outgoing.remove(at);
                if let Some(e) = o.engine {
                    self.refusal_said(refusal(&o.draft.id, e));
                }
                let why = match &o.state {
                    SendState::Failed(w) => w.clone(),
                    _ => REJECTED.to_owned(),
                };
                let back = match result {
                    Ok(Answer::Draft(d)) => {
                        let back = from_engine(d, Some(&o.draft));
                        self.drafts.push(back.clone());
                        back
                    }
                    _ => {
                        let from = (!o.draft.fields.from.is_empty()).then(|| o.draft.fields.from.clone());
                        self.again(o.draft, from)
                    }
                };
                save_log(|| format!("send-failed {why}"));
                self.happened.push(Happened::Failed(back, why));
            }
        }
    }

    /// A send that didn't start: the engine kept the draft, which comes back as it was.
    fn fail(&mut self, out: u64, why: String) {
        let Some(at) = self.outgoing.iter().position(|o| o.id == out) else { return };
        let o = self.outgoing.remove(at);
        save_log(|| format!("send-failed {why}"));
        if o.draft.pending() {
            self.came_back.insert(o.draft.id.clone(), why.clone());
        }
        self.drafts.push(o.draft.clone());
        self.happened.push(Happened::Failed(o.draft, why));
    }

    /// The engine's word on a message on its way.
    /// The Mac a relayed message of this account went to, by the last view.
    fn relay_mac(&self, account: &str) -> String {
        self.relays.get(account).cloned().unwrap_or_else(|| crate::words::OTHER_MAC.to_owned())
    }

    fn moved_to(&mut self, out: u64, s: &inbox_api::Outgoing, now_ms: i64) {
        let relay = (s.state == "relayed").then(|| self.relay_mac(&s.account));
        let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) else { return };
        let before = o.state.clone();
        // Relayed: handed to the Mac that sends it, whose word on it comes later; never back here.
        o.claimed = matches!(s.state.as_str(), "submitting" | "relayed");
        o.why = s.waiting.as_ref().filter(|w| w.reason != "held").map(|w| (w.reason.to_owned(), w.next_try_ms));
        o.progress = s.progress;
        o.state = match s.state.as_str() {
            "held" if s.due_ms + WAIT_GRACE_MS <= now_ms => SendState::Waiting,
            "held" | "submitting" => SendState::Held { due_ms: s.due_ms },
            "scheduled" => scheduled(s, now_ms),
            "accepted" => SendState::Sent,
            "uncertain" => SendState::Unclear,
            "unconfirmed" => SendState::NotFound,
            // Gone to the Mac that sends it: never the draft again here, whatever Undo was pressed
            // meanwhile (that Mac sends it), until its outcome comes back.
            "relayed" => {
                o.undo = false;
                o.asking = false;
                SendState::Relayed { mac: relay.unwrap_or_default() }
            }
            "rejected" if matches!(s.failure, Some(inbox_api::SendFailure::MaybeSentElsewhere { .. })) => {
                if o.state != SendState::Maybe {
                    save_log(|| "maybe-sent".to_owned());
                    o.state = SendState::Maybe;
                    o.at_ms = now_ms;
                    o.asking = false;
                    self.happened.push(Happened::Note(may_have_gone(&o.draft).to_owned()));
                }
                return;
            }
            "rejected" if matches!(s.failure, Some(inbox_api::SendFailure::SentElsewhere { .. })) => {
                // Already sent from elsewhere (the engine refused a second send and ended the
                // draft): never back in the composer with Send; what was only here is kept.
                let (entry, own) = match &s.failure { Some(inbox_api::SendFailure::SentElsewhere { entry, kept }) => (entry.clone(), kept.clone()), _ => (None, None) };
                let at = self.outgoing.iter().position(|o| o.id == out).unwrap_or(0);
                let o = self.outgoing.remove(at);
                let thread = o.draft.thread.clone();
                let kept = self.ended_elsewhere(o.draft, own).is_some();
                self.happened.push(Happened::SentElsewhere { thread, entry, kept });
                return;
            }
            "rejected" => {
                if matches!(o.state, SendState::Failed(_)) { return; }
                self.told_refused.insert(s.id);
                if s.draft.is_invitation_answer() {
                    self.outgoing.retain(|o| o.id != out);
                    self.answers.remove(&s.id);
                    self.answer_refused(refusal(&s.draft.id, s.id), s);
                    return;
                }
                o.asking = true;
                o.state = SendState::Failed(failure_words(s.failure.as_ref()));
                let id = o.draft.id.clone();
                self.queue.push((Command::GetDraft(id), Ask::Recover { out }));
                return;
            }
            _ => {
                // Canceled: stopped by Undo while going up, it's the draft again here; otherwise
                // it went back to the drafts some other way.
                let answer = self.outgoing.iter().find(|o| o.id == out).and_then(|o| o.engine).and_then(|e| self.answers.remove(&e));
                if answer.is_some() {
                    self.outgoing.retain(|o| o.id != out);
                } else if let Some(at) = self.outgoing.iter().position(|o| o.id == out && o.undo) {
                    let o = self.outgoing.remove(at);
                    self.drafts.push(o.draft.clone());
                    self.happened.push(Happened::Back(o.draft));
                } else {
                    self.outgoing.retain(|o| o.id != out);
                }
                return;
            }
        };
        if o.state == SendState::Sent && before != SendState::Sent && !o.draft.fields.attachments.is_empty() {
            let key = s.conversation.as_ref().map(|c| Key::new(s.account.clone(), c.clone())).or_else(|| o.draft.thread_key());
            if let Some(k) = key.filter(|k| !self.sent_files.contains(k)) {
                self.sent_files.push(k);
            }
        }
        let Some(o) = self.outgoing.iter_mut().find(|o| o.id == out) else { return };
        // Said once: otherwise a new message with nowhere on screen just seems to vanish.
        if o.state == SendState::Waiting && o.why.as_ref().is_some_and(|(r, _)| r == "signIn") {
            if self.told_sign_in.insert(out) {
                self.happened.push(Happened::NeedsSignIn { account: o.draft.account.clone(), subject: o.draft.fields.subject.clone() });
            }
        } else {
            self.told_sign_in.remove(&out);
        }
        // Sent, and no copy of it kept on the account: else it is looked for in Sent in vain.
        if o.state == SendState::Sent && matches!(s.filing.as_str(), "failed" | "mailboxFull") && self.told_unfiled.insert(out) {
            self.happened.push(Happened::Note(if s.filing == "failed" { crate::words::SENT_NO_COPY } else { crate::words::SENT_NO_ROOM }.to_owned()));
        }
        if o.state != before {
            o.at_ms = now_ms;
            match (&before, &o.state) {
                (_, SendState::Sent) => self.happened.push(Happened::Gone(o.draft.fields.subject.clone())),
                (SendState::Held { .. }, SendState::Waiting) => self.happened.push(Happened::Waiting(o.draft.fields.subject.clone())),
                (SendState::Held { .. } | SendState::Waiting, SendState::Unclear | SendState::NotFound) | (SendState::Unclear, SendState::NotFound) => self.say_unclear(out),
                // Sent again: if this one is unclear too, that is news.
                (SendState::NotFound, SendState::Held { due_ms }) => {
                    self.told_unclear.remove(&out);
                    self.happened.push(Happened::HeldAgain(out, ((due_ms - now_ms) as f64 / 1000.0).clamp(1.0, HOLD_SECS)));
                }
                _ => {}
            }
        }
    }
}

pub fn now_ms() -> i64 {
    inbox_core::time::since_epoch().as_millis() as i64
}

/// The composer's fields, in tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    To,
    Cc,
    Bcc,
    Subject,
    Body,
    Quote,
}

impl Field {
    pub const RECIPIENTS: [Field; 3] = [Field::To, Field::Cc, Field::Bcc];
}

/// Saving: after a pause in typing this long, and never later than `SAVE_WITHIN` after the first
/// change not saved yet, however steadily the person types. A crash or a power cut then loses
/// under a quarter second of typing: `SAVE_WITHIN` plus the store's write (16 ms median, 31 ms
/// worst on the Studio). Round 16: 200 ms, from 250, which with the write let the kill proof's
/// worst reach 0.266 s; it costs five saves a second instead of four while typing steadily (round
/// 12: it was everything since the last pause of 0.6 s). The store's write is cheap (the draft's
/// text, one row); the crash file stays as the last line of defence.
const SAVE_PAUSE: Duration = Duration::from_millis(150);
const SAVE_WITHIN: Duration = Duration::from_millis(200);

/// The message being written and everything on its way: the open draft's fields as the person
/// edits them, the quiet line under it, and the outbox.
pub struct Composer {
    pub draft: Option<Draft>,
    /// The Mac the app reads through when it isn't this one: "Saved on Mac Studio".
    pub saved_on: Option<String>,
    pub to: TextEdit,
    pub cc: TextEdit,
    pub bcc: TextEdit,
    pub subject: TextEdit,
    pub body: TextEdit,
    pub quote: TextEdit,
    /// One plain line beside Send: why it didn't send, that attachments can't go yet. (text, a
    /// problem)
    pub line: Option<(String, bool)>,
    /// Why it can't be sent, under the field to fix (Send was pressed).
    pub note: Option<(Field, String)>,
    /// Words for a screen reader once the frame is done: "Sent", "Waiting to send".
    pub said: Option<String>,
    /// The message text of drafts left this run, with their undo history, so Undo still works
    /// after leaving a draft and coming back (a few, newest last).
    kept: Vec<(String, TextEdit)>,
    /// The answered message's own To, for a reply to the person's own message.
    pub original: Vec<String>,
    /// The composer moved the keys to one of its own controls, frames begun since: until focus
    /// lands there (the next frame), keys in between are still the composer's (`app::keys_settle`).
    pub moving: Option<u8>,
    /// Where the composer was last drawn, in window points.
    pub drawn: rune::Live<[f32; 4]>,
    /// How each attached file on this computer stands (checked on opening, every two seconds
    /// while writing, and before Send), in the draft's order.
    pub files_now: Vec<FileNow>,
    files_checked: Option<Instant>,
    /// When the open draft's files were last read again from the engine (`poll_files`).
    files_polled: Option<Instant>,
    /// Every file row shown, past the first few.
    pub files_all: bool,
    /// Pre-send checks already asked once for this draft; pressing Send again with no new issues
    /// sends it. Editing the draft so a problem is gone clears it here and clears the ask line.
    pub asked_checks: Vec<crate::send_check::Issue>,
    /// Known correspondent domains snapshotted when the ask was shown, so edits can re-check and
    /// clear the ask immediately.
    pub asked_domains: Vec<String>,
    /// Whether `self.line` currently holds a pre-send check ask.
    pub showing_send_check: bool,
    /// Every pre-send check, not only a missing file or subject (`send_check::EXTRA_CHECKS`).
    pub extra_checks: bool,
    /// Addresses whose mail was somebody pretending, and what Send says of each (`Mail::pretenders`),
    /// as Send was pressed.
    pub doubts: Vec<(String, String)>,
    /// When Send last asked something: the second click of a double-click isn't the answer to a
    /// question that has only just appeared (`just_asked`).
    pub asked_at: Option<Instant>,
    /// The time it was to go when Send asked something (Send later): the next Send still means then.
    pub kept_later: Option<i64>,
    /// Greetings sent as they were though asked about: the name, and whom it went to.
    greets_fine: Vec<(String, String)>,
    /// The account it was written from was removed: what Send says once, with the From it has now.
    pub asked_from: Option<String>,
    /// A letter typed on one of the composer's controls (Send, Discard…) was sent on to the
    /// message and the keys haven't landed there yet: a Space or Return meanwhile is typing too.
    pub typed: bool,
    /// The tenth of a large send's upload the notice last said, by outgoing id.
    pub shown_progress: HashMap<u64, u64>,
    /// A forward begun before its message's parts were known waits for them here: the
    /// conversation, and the message when it was known (`App::forward_files`).
    pub files_wait: Option<(inbox_api::Key, Option<String>)>,
    /// Every address that is the person's (own_addresses), kept out of suggestions.
    pub own: Vec<String>,
    /// The person's send-as addresses by account (account, address, label): another account of
    /// theirs is offered in To (writing from one account to the other; the engine leaves own
    /// addresses out of its people).
    pub own_ids: Vec<(String, String, String)>,
    /// Settings' signature fields, by send-as address (lowercased), as they're typed.
    pub signatures: std::collections::BTreeMap<String, TextEdit>,
    /// The address whose signature is open for editing in Settings (97).
    pub signature_open: Option<String>,
    /// The From choices are showing.
    pub from_open: bool,
    /// Letters typed in From's open list, and when the last came (they move to the address whose
    /// distinguishing part starts so; a pause of a second starts again).
    pub from_typed: String,
    pub from_typed_at: Option<Instant>,
    /// Send later's choices shown beside Send (round 15), its typed time, and the time a Send
    /// under way was asked for.
    pub later_open: bool,
    /// Words in its time field Return couldn't read.
    pub later_unread: Option<String>,
    pub later: TextEdit,
    pub later_at: Option<i64>,
    /// The writing area just opened: the view scrolls it into sight once.
    pub reveal: bool,
    /// A reply's To, Cc and Bcc shown as their rows (a press on its one-line summary, ⇧⌘O, a
    /// key into one of them); until then a reply shows who it goes to on one line.
    pub recipients_open: bool,
    /// The lines of a reply's To are showing, and what was chosen among them (`to_choice`).
    pub to_open: bool,
    pub picked: crate::to_choice::Picked,
    /// Files are being dragged over the writing area.
    pub drop_over: bool,
    /// A reply just opened at its conversation's end: the next frame (its card laid out) glides the
    /// conversation to show it (`App::reveal_composer`).
    pub glide_end: bool,
    /// Until when (frame clock) that glide runs: nothing holds the reply where it shows meanwhile.
    pub gliding_until: f64,
    /// When that glide was asked for: while it runs the card's foot rides with the card instead
    /// of holding to the pane's foot (it showed there alone, the card still under the fold).
    pub glide_began: Option<Instant>,
    /// Undo asked for a sent reply (its outgoing id): when its draft comes back, its words travel
    /// from the message on its way back into the card (`App::reveal_composer`).
    pub undoing: Option<u64>,
    /// The highlighted suggestion under a recipient field, and whether Escape put them away.
    pub pick_at: usize,
    pub people_hidden: bool,
    dirty: Option<Instant>,
    /// The first change since the last save (`SAVE_WITHIN` counts from it).
    dirty_first: Option<Instant>,
    /// Drafts already told they're over the account's 4 MB and kept on this Mac (said once).
    pub told_large: HashSet<String>,
    pub outbox: Outbox,
    /// Bumped whenever what the composer or the outbox shows changes.
    pub revision: u64,
    /// "Remind me if no reply" chosen while writing: the draft it's for, and when it comes back
    /// if it went now (a Send later moves it on by as much).
    pub followup: Option<(String, i64)>,
    /// Draft with OpenCode's change line and its request (write.rs).
    pub writer: crate::write::Writer,
    /// Settings › Snippets' open one, and the message's snippet offer (snippets.rs).
    pub snippets: crate::parts::snippets::Editor,
    pub snippet_pick: crate::snippets::Pick,
    /// Active tone for inline AI "Write from notes" (`⌘J`).
    pub ai_notes_tone: inbox_api::DraftTone,
    /// Original rough shorthand notes remembered per draft `(draft_id, notes)` so switching tone
    /// rewrites from the original notes instead of degrading on repeated rewrites.
    pub last_rough_notes: Option<(String, String)>,
    /// Last AI-written body per draft `(draft_id, body)` to detect whether the user edited text
    /// since the last `⌘J` rewrite.
    pub last_ai_written_body: Option<(String, String)>,
    /// In-flight `⌘J` compose-from-notes request `(draft_id, body_before_signature)` so stale or
    /// superseded responses never overwrite the wrong draft or newly typed text.
    pub compose_notes_req: Option<(String, String)>,
}

/// Whom a message goes to, as one line to compare.
fn whom(to: &[String]) -> String {
    let mut all: Vec<String> = to.iter().map(|t| address_of(t).trim().to_lowercase()).collect();
    all.sort();
    all.join(",")
}

impl Composer {
    /// The forwarded message's files and block, once its parts are known (4W4): added to the
    /// forward begun before them, without doubling any already there. The quote becomes the
    /// forwarded-message block unless it already is one. Returns how many files were added.
    pub fn add_forwarded(&mut self, files: Vec<Attached>, block: Option<String>) -> usize {
        let Some(d) = self.draft.as_mut() else { return 0 };
        let before = d.fields.attachments.len();
        for f in files {
            if !d.fields.attachments.iter().any(|a| a.source == f.source) {
                d.fields.attachments.push(f);
            }
        }
        if let Some(b) = block
            && !d.fields.quote.starts_with(FORWARD_MARK)
        {
            d.fields.quote = b.clone();
            d.fields.given_quote = b.clone();
            self.quote.replace_text(b);
        }
        let added = d.fields.attachments.len() - before;
        self.files_wait = None;
        self.touch();
        self.refresh_send_ask();
        self.revision += 1;
        added
    }

    /// Runs pre-send checks on the open draft using `known_domains`.
    pub fn check_send(&self, known_domains: &[String]) -> Vec<crate::send_check::Issue> {
        let Some(d) = self.draft.as_ref() else { return Vec::new() };
        let with_typed = |settled: &[String], typed: &str| -> Vec<String> {
            let mut out = settled.to_vec();
            for t in tokens(typed) {
                if valid(address_of(&t)) && !out.iter().any(|x| address_of(x).eq_ignore_ascii_case(address_of(&t))) {
                    out.push(t);
                }
            }
            out
        };
        let to = with_typed(&d.fields.to, &self.to.text);
        let cc = with_typed(&d.fields.cc, &self.cc.text);
        let bcc = with_typed(&d.fields.bcc, &self.bcc.text);
        let pretends = to.iter().chain(&cc).chain(&bcc).filter_map(|t| {
            let a = address_of(t).to_ascii_lowercase();
            self.doubts.iter().find(|(x, _)| *x == a).map(|(address, said)| crate::send_check::Issue::NotTheirAddress { address: address.clone(), said: said.clone() })
        });
        let found = crate::send_check::check(&crate::send_check::Input {
            to: &to,
            cc: &cc,
            bcc: &bcc,
            subject: &self.subject.text,
            body: &self.body.text,
            signature: &d.fields.signature,
            has_attachments: !d.fields.attachments.is_empty(),
            fresh: matches!(d.mode, Mode::New | Mode::Forward),
            forward: d.mode == Mode::Forward,
            known_domains,
            extra: self.extra_checks,
        });
        let mut issues = Vec::new();
        if matches!(
            self.outbox.sending_elsewhere(&d.id),
            Some(ElsewhereSend::Gone | ElsewhereSend::Maybe)
        ) || d.went
        {
            issues.push(crate::send_check::Issue::MayHaveBeenSent);
        }
        issues.extend(
            pretends
                .chain(found)
                .filter(|i| !matches!(i, crate::send_check::Issue::GreetingMismatch { greeted } if self.greets_fine.contains(&(greeted.to_lowercase(), whom(&to))))),
        );
        issues
    }

    /// Sent though the greeting was asked about: that's what the person calls them, so it isn't
    /// asked again while the app runs.
    pub fn greeting_was_fine(&mut self, issues: &[crate::send_check::Issue]) {
        let Some(d) = self.draft.as_ref() else { return };
        let to = whom(&d.fields.to);
        for i in issues {
            if let crate::send_check::Issue::GreetingMismatch { greeted } = i {
                let said = (greeted.to_lowercase(), to.clone());
                if !self.greets_fine.contains(&said) {
                    self.greets_fine.push(said);
                }
            }
        }
    }

    /// Send asks something: when, and the time the message was to go at, if one was chosen.
    pub fn asked_now(&mut self) {
        self.asked_at = Some(Instant::now());
        self.kept_later = self.later_at.or(self.kept_later);
    }

    /// Send asked a moment ago, too short to have read it.
    pub fn just_asked(&self) -> bool {
        self.asked_at.is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(600))
    }

    /// When it's to go, where a time was chosen: just now, or before Send asked something. One that
    /// passed while the question waited has come: it goes now.
    pub fn goes_at(&self, now_ms: i64) -> Option<i64> {
        self.later_at.or(self.kept_later.filter(|at| *at > now_ms + (HOLD_SECS * 1000.0) as i64 + 1000))
    }

    /// What Send asks, to show and to say.
    pub fn ask_words(&self, issues: &[crate::send_check::Issue]) -> (String, String) {
        let (shown, spoken) = crate::words::send_check(issues);
        match self.kept_later {
            Some(_) => (format!("{shown} {}", crate::words::STILL_LATER), format!("{spoken} {}", crate::words::STILL_LATER)),
            None => (shown, spoken),
        }
    }

    /// Clears all pre-send ask state and removes the ask line if it is currently shown.
    pub fn clear_send_ask(&mut self) {
        self.asked_at = None;
        self.kept_later = None;
        self.asked_checks.clear();
        self.asked_domains.clear();
        if self.showing_send_check {
            self.line = None;
            self.showing_send_check = false;
        }
    }

    /// Re-evaluates active pre-send checks after an edit. Any issue that has been fixed is dropped
    /// from `asked_checks`; when no asked issues remain, the ask line clears automatically.
    pub fn refresh_send_ask(&mut self) {
        if !self.showing_send_check && self.asked_checks.is_empty() {
            return;
        }
        let current = self.check_send(&self.asked_domains);
        self.asked_checks.retain(|i| current.contains(i));
        if self.showing_send_check {
            let shown: Vec<_> = current.iter().filter(|i| self.asked_checks.contains(i)).cloned().collect();
            if shown.is_empty() {
                self.line = None;
                self.showing_send_check = false;
                self.asked_domains.clear();
            } else {
                self.line = Some((self.ask_words(&shown).0, false));
            }
        }
    }

    /// The message holds words of the person's, besides an untouched signature.
    pub fn has_words(&self) -> bool {
        let sig = self.draft.as_ref().map_or("", |d| d.fields.signature.as_str());
        let text = self.body.text.as_str();
        !text.strip_suffix(sig).filter(|_| !sig.is_empty()).unwrap_or(text).trim().is_empty()
    }

    pub fn new(profile: Option<&Path>) -> Composer {
        Composer {
            saved_on: None,
            draft: None,
            to: TextEdit::new(""),
            cc: TextEdit::new(""),
            bcc: TextEdit::new(""),
            subject: TextEdit::new(""),
            body: TextEdit::new(""),
            quote: TextEdit::new(""),
            line: None,
            note: None,
            said: None,
            kept: Vec::new(),
            original: Vec::new(),
            moving: None,
            drawn: rune::Live::new([0.0; 4]),
            files_now: Vec::new(),
            files_checked: None,
            files_polled: None,
            files_all: false,
            asked_checks: Vec::new(),
            asked_domains: Vec::new(),
            showing_send_check: false,
            extra_checks: crate::send_check::EXTRA_CHECKS,
            doubts: Vec::new(),
            asked_at: None,
            kept_later: None,
            greets_fine: Vec::new(),
            asked_from: None,
            signatures: std::collections::BTreeMap::new(),
            signature_open: None,
            own: Vec::new(),
            own_ids: Vec::new(),
            files_wait: None,
            shown_progress: HashMap::new(),
            typed: false,
            from_open: false,
            from_typed: String::new(),
            from_typed_at: None,
            later_open: false,
            later_unread: None,
            later: TextEdit::new(""),
            later_at: None,
            reveal: false,
            recipients_open: false,
            to_open: false,
            picked: crate::to_choice::Picked::default(),
            drop_over: false,
            undoing: None,
            glide_end: false,
            gliding_until: 0.0,
            glide_began: None,
            pick_at: 0,
            people_hidden: false,
            dirty: None,
            dirty_first: None,
            told_large: HashSet::new(),
            outbox: Outbox::open(profile),
            revision: 0,
            followup: None,
            writer: crate::write::Writer::default(),
            snippets: crate::parts::snippets::Editor::default(),
            snippet_pick: crate::snippets::Pick::default(),
            ai_notes_tone: inbox_api::DraftTone::Concise,
            last_rough_notes: None,
            last_ai_written_body: None,
            compose_notes_req: None,
        }
    }

    pub fn edit(&mut self, f: Field) -> &mut TextEdit {
        match f {
            Field::To => &mut self.to,
            Field::Cc => &mut self.cc,
            Field::Bcc => &mut self.bcc,
            Field::Subject => &mut self.subject,
            Field::Body => &mut self.body,
            Field::Quote => &mut self.quote,
        }
    }
    pub fn edit_ref(&self, f: Field) -> &TextEdit {
        match f {
            Field::To => &self.to,
            Field::Cc => &self.cc,
            Field::Bcc => &self.bcc,
            Field::Subject => &self.subject,
            Field::Body => &self.body,
            Field::Quote => &self.quote,
        }
    }
    pub fn tokens(&self, f: Field) -> &[String] {
        let Some(d) = &self.draft else { return &[] };
        match f {
            Field::To => &d.fields.to,
            Field::Cc => &d.fields.cc,
            Field::Bcc => &d.fields.bcc,
            _ => &[],
        }
    }
    fn tokens_mut(&mut self, f: Field) -> Option<&mut Vec<String>> {
        let d = self.draft.as_mut()?;
        Some(match f {
            Field::To => &mut d.fields.to,
            Field::Cc => &mut d.fields.cc,
            Field::Bcc => &mut d.fields.bcc,
            _ => return None,
        })
    }

    /// The conversation is gliding to a reply just opened (`glide_began`, for about its spring).
    pub fn gliding(&self) -> bool {
        self.glide_end || self.glide_began.is_some_and(|at| at.elapsed() < Duration::from_millis(550))
    }

    /// Shows `d` in the fields, caret and all.
    pub fn load(&mut self, mut d: Draft) {
        self.later_open = false;
        self.recipients_open = false;
        self.to_open = false;
        self.drop_over = false;
        self.later = TextEdit::new("");
        self.asked_checks.clear();
        self.asked_domains.clear();
        self.showing_send_check = false;
        self.asked_at = None;
        self.kept_later = None;
        self.asked_from = None;
        self.files_all = false;
        self.files_checked = None;
        // A draft saved before recipients were a set (or by another app) may name someone twice.
        let fl = &mut d.fields;
        one_each(&mut fl.to, &mut fl.cc, &mut fl.bcc);
        self.picked = crate::to_choice::Picked::opened(fl);
        if fl.given_quote.is_empty() && !fl.quote.is_empty() {
            fl.given_quote = fl.quote.clone();
        }
        let f = &d.fields;
        self.to = TextEdit::new(f.typing[0].clone());
        self.cc = TextEdit::new(f.typing[1].clone());
        self.bcc = TextEdit::new(f.typing[2].clone());
        self.subject = TextEdit::new(f.subject.clone());
        self.quote = TextEdit::new(f.quote.clone());
        // The same draft's text as it was left, history and all, when nothing changed it since.
        match self.kept.iter().position(|(id, e)| *id == d.id && e.text == f.body) {
            Some(at) => {
                self.body = self.kept.remove(at).1;
                self.body.focused = false;
            }
            None => {
                self.body = TextEdit::new(f.body.clone());
                let caret = f.caret.min(f.body.len());
                let caret = (0..=caret).rev().find(|&i| f.body.is_char_boundary(i)).unwrap_or(0);
                self.body.set_selection(caret, caret);
            }
        }
        self.draft = Some(d);
        self.dirty = None;
        self.dirty_first = None;
        self.hand_over_files();
        self.check_files(true);
        self.revision += 1;
    }

    /// The mail of a reply or forward begun without it is here: `new`, filled in from it, takes the
    /// place of `old`, with everything written meanwhile.
    pub fn fill_in(&mut self, old: &str, mut new: Draft) {
        let open = self.draft.as_ref().is_some_and(|d| d.id == old);
        if open {
            self.collect();
        }
        let sent = self.outbox.outgoing.iter().any(|o| o.draft.id == old);
        let was = if open { self.draft.clone() } else { self.outbox.find_mut(old).map(|d| d.clone()) };
        let Some(was) = was.map(|d| d.fields) else { return };
        if open {
            self.picked = crate::to_choice::Picked::opened(&new.fields);
        }
        let wrote = was.body != was.signature;
        // Nobody was filled in without the mail: whoever is there was typed. Sent, now or once, or closed
        // so, it's for them alone; open, the others come in sight.
        let somebody = !was.to.is_empty();
        let stands = if sent {
            Stands::All
        } else if somebody && (!open || self.outbox.settled_for.contains(old)) {
            Stands::People
        } else {
            Stands::Changed
        };
        if stands != Stands::Changed {
            self.outbox.settled_for.insert(new.id.clone());
        }
        let mut f = late(&was, &new.fields, new.mode, stands);
        if !wrote {
            (f.body, f.signature, f.caret) = (new.fields.body, new.fields.signature, new.fields.caret);
        }
        f.show_cc |= new.fields.show_cc || !f.cc.is_empty();
        f.show_bcc |= new.fields.show_bcc || !f.bcc.is_empty();
        f.given_people = new.fields.given_people;
        new.fields = f;
        self.outbox.take_place(old, &new);
        if open {
            if !wrote {
                self.body.replace_text(new.fields.body.clone());
                self.body.set_selection(0, 0);
            }
            self.subject.replace_text(new.fields.subject.clone());
            self.quote.replace_text(new.fields.quote.clone());
            self.draft = Some(new);
            self.people_came();
            self.revision += 1;
        }
    }

    /// Whoever it goes to is filled in: what Send said was missing isn't any more, and the keys, which it had
    /// put in To, go to the message.
    fn people_came(&mut self) {
        let there = self.draft.as_ref().is_some_and(|d| !d.fields.to.is_empty());
        let typed = Field::RECIPIENTS.iter().any(|f| !self.edit_ref(*f).text.trim().is_empty());
        if there && !typed && self.note.as_ref().is_some_and(|(f, _)| Field::RECIPIENTS.contains(f)) {
            self.note = None;
            if self.to.focused {
                self.focus(Field::Body);
            }
        }
    }

    /// The engine made the draft begun as `local`: it takes the engine's id, recipients,
    /// subject, From and quoted original, keeping whatever the person added meanwhile (not what
    /// was filled in from the screen while it waited: the engine's lists replace that, Reply-To
    /// and all). The person's own addresses (`own`) never stay in a reply's To or Cc; when that
    /// empties To, it goes to the answered message's recipients (`original`).
    pub fn adopt(&mut self, local: &str, d: &Draft, own: &[String], original: &[String], again: bool) {
        if self.draft.as_ref().is_some_and(|c| c.id == local) {
            self.collect();
        }
        let Some(cur) = self.draft.as_mut().filter(|c| c.id == local) else { return };
        cur.id = d.id.clone();
        cur.revision = d.revision;
        cur.mode = d.mode;
        cur.went |= d.went;
        cur.thread = d.thread.clone().or(cur.thread.take());
        let f = &d.fields;
        // Once they chose who gets it, only they change that.
        let chosen = self.picked.chosen() || self.outbox.settled_for.contains(local);
        let stands = if again { Stands::All } else if chosen { Stands::People } else { Stands::Changed };
        let hide = hidden(&cur.fields);
        let in_to: HashSet<String> = cur.fields.to.iter().map(|t| address_of(t).trim().to_lowercase()).filter(|a| !hide.contains(a)).collect();
        cur.fields = late(&cur.fields, f, cur.mode, stands);
        if matches!(cur.mode, Mode::Reply | Mode::ReplyAll) && stands == Stands::Changed {
            // Somebody taken out of To by hand, or hidden, is replaced by nobody.
            let taken = cur.fields.given_people[0].iter().any(|t| !in_to.contains(&address_of(t).trim().to_lowercase()));
            let nobody = taken && cur.fields.to.is_empty();
            without_own(&mut cur.fields.to, &mut cur.fields.cc, own, if taken { &[] } else { original });
            if nobody {
                cur.fields.to.clear();
            }
            out_of_sight(&mut cur.fields, &hide);
            cur.fields.show_cc |= !cur.fields.cc.is_empty();
        }
        self.picked.given(&f.cc);
        cur.fields.show_cc |= f.show_cc;
        cur.fields.show_bcc |= f.show_bcc;
        if self.subject.text != cur.fields.subject {
            self.subject.replace_text(cur.fields.subject.clone());
        }
        if self.quote.text != cur.fields.quote {
            self.quote.replace_text(cur.fields.quote.clone());
        }
        self.people_came();
        let Some(cur) = self.draft.as_mut() else { return };
        // What the engine doesn't have yet is saved to it.
        if !self.body.text.trim().is_empty() || chosen || cur.fields.changed || !f.from.is_empty() && cur.fields.from != f.from {
            self.touch();
        }
        self.revision += 1;
    }

    /// Who to suggest under recipient field `f` for what's typed there: the engine's people
    /// (written to first, then recent), or for the demo's accounts the people in conversations
    /// read this run. Those already in the field are left out.
    /// Why the impostor guard doubts a suggested address (W7), in a few words: a sign on a message
    /// from it read this run (`doubtful`, Mail's), or it has the name of someone the person writes
    /// to at another address and was never written to.
    pub fn doubt(&self, address: &str, doubtful: &[(String, String)]) -> Option<String> {
        let a = address.to_ascii_lowercase();
        doubtful.iter().find(|(x, _)| *x == a).map(|(_, why)| why.clone()).or_else(|| self.outbox.people_doubt.contains(&a).then(|| crate::words::NOT_USUAL_ADDRESS.to_owned()))
    }

    pub fn suggestions(&self, f: Field, seen: &[(String, String)], doubtful: &[(String, String)]) -> Vec<(String, String)> {
        let edit = self.edit_ref(f);
        let typed = edit.text.trim().to_lowercase();
        if typed.is_empty() || !edit.focused || self.people_hidden || !Field::RECIPIENTS.contains(&f) {
            return Vec::new();
        }
        let taken = |a: &str| self.tokens(f).iter().any(|t| address_of(t).eq_ignore_ascii_case(a));
        let from_engine = self.outbox.people_query.to_lowercase() == typed && !self.outbox.people.is_empty();
        let list: Vec<(String, String)> = if from_engine {
            self.outbox.people.clone()
        } else if self.draft.is_some() {
            // The people seen in conversations this run, at once, until the engine answers.
            seen.iter().filter(|(n, a)| n.to_lowercase().split_whitespace().any(|w| w.starts_with(&typed)) || a.to_lowercase().starts_with(&typed)).cloned().collect()
        } else {
            Vec::new()
        };
        // The person's other accounts first (never the one it's written from).
        let from_account = self.draft.as_ref().map(|d| d.account.clone()).unwrap_or_default();
        let mine: Vec<(String, String)> = self
            .own_ids
            .iter()
            // Every address of the person's but the one it's written from: another account's, and
            // this account's own other send-as addresses (round 16: jordan@fieldnote.example to
            // jordan@postbox.example).
            .filter(|(acc, addr, _)| !(*acc == from_account && self.draft.as_ref().is_some_and(|d| d.fields.from.eq_ignore_ascii_case(addr))))
            .filter(|(_, addr, label)| addr.to_lowercase().starts_with(&typed) || label.to_lowercase().split_whitespace().any(|w| w.trim_start_matches('<').starts_with(&typed)))
            .map(|(_, addr, label)| (display_name(label).unwrap_or_else(|| addr.clone()), addr.clone()))
            .collect();
        // The engine ranks and filters (accents folded, how often, own addresses and list senders
        // out: round 4); the app only leaves out who's already in the field.
        let mut seen_addr: Vec<String> = Vec::new();
        let mut found: Vec<(String, String)> = mine
            .into_iter()
            .chain(list)
            .filter(|(_, a)| !taken(a))
            .filter(|(_, a)| {
                let a = a.to_lowercase();
                let new = !seen_addr.contains(&a);
                seen_addr.push(a);
                new
            })
            .collect();
        // An address the impostor guard doubts comes after the rest, marked (W7: "Ana Ruiz" at
        // the impostor's address was offered as an equal of the real one).
        found.sort_by_key(|(_, a)| self.doubt(a, doubtful).is_some());
        found.truncate(6);
        found
    }

    /// The token a suggestion becomes.
    pub fn token_of((n, a): &(String, String)) -> String {
        if n.trim().is_empty() || n == a { a.clone() } else { format!("{n} <{a}>") }
    }

    /// The fields as edited, into the draft.
    pub fn collect(&mut self) {
        let typing = [self.to.text.clone(), self.cc.text.clone(), self.bcc.text.clone()];
        let (subject, body, quote, caret) = (self.subject.text.clone(), self.body.text.clone(), self.quote.text.clone(), self.body.focus);
        let Some(d) = self.draft.as_mut() else { return };
        d.fields.typing = typing;
        d.fields.subject = subject;
        d.fields.body = body;
        d.fields.quote = quote;
        d.fields.caret = caret;
    }

    /// A field changed: a recipient field turns what's typed before a comma into a token;
    /// saving waits for a pause.
    pub fn edited(&mut self, f: Field) {
        if matches!(f, Field::Subject | Field::Quote)
            && let Some(d) = self.draft.as_mut()
        {
            d.fields.changed = true;
        }
        if Field::RECIPIENTS.contains(&f) {
            let text = self.edit_ref(f).text.clone();
            let (new, rest) = split_typing(&text);
            // A comma after something that isn't an address leaves it as typed (`settle`).
            if !new.is_empty() && new.iter().all(|t| valid(address_of(t))) {
                self.add_tokens(f, new);
                self.edit(f).replace_text(rest);
            } else if text.starts_with(char::is_whitespace) {
                // A space after a comma starts nothing: the next name begins at the field's start.
                let rest = text.trim_start().to_owned();
                let end = rest.len();
                self.edit(f).replace_text(rest);
                self.edit(f).set_selection(end, end);
            }
        }
        self.touch();
        if self.note.as_ref().is_some_and(|(n, _)| *n == f || Field::RECIPIENTS.contains(&f) && Field::RECIPIENTS.contains(n)) {
            self.note = None;
        }
        if self.showing_send_check || !self.asked_checks.is_empty() {
            self.refresh_send_ask();
        } else {
            self.line = None;
        }
        self.pick_at = 0;
        self.people_hidden = false;
        self.revision += 1;
    }

    /// Whatever's typed in the recipient fields becomes tokens (on Enter, on leaving, before
    /// sending).
    /// Only complete addresses become tokens: what isn't one stays typed in its field, as the
    /// person wrote it, its note under the field saying why (`loose`), never a red token.
    pub fn settle(&mut self) {
        for f in Field::RECIPIENTS {
            let text = std::mem::take(&mut self.edit(f).text);
            let (good, bad): (Vec<String>, Vec<String>) = tokens(&text).into_iter().partition(|t| valid(address_of(t)));
            let left = bad.join(", ");
            let end = left.len();
            self.edit(f).replace_text(left);
            self.edit(f).set_selection(end, end);
            self.add_tokens(f, good);
        }
        self.refresh_send_ask();
        self.revision += 1;
    }

    /// What's still typed in a recipient field once the person has left it: not an address
    /// (`settle` makes the rest tokens). None while they're typing there.
    pub fn loose(&self, f: Field) -> Option<String> {
        let e = self.edit_ref(f);
        let t = e.text.trim();
        (!t.is_empty() && !e.focused).then(|| t.to_owned())
    }

    /// Adds tokens to a recipient field, leaving out addresses it already has.
    fn add_tokens(&mut self, f: Field, new: Vec<String>) {
        // Closing settles every field: with nothing typed there, nothing changed.
        if new.is_empty() {
            return;
        }
        let mut bare = Vec::new();
        if let Some(t) = self.tokens_mut(f) {
            for n in new {
                if !t.iter().any(|x| address_of(x).eq_ignore_ascii_case(address_of(&n))) {
                    if display_name(&n).is_none() && valid(address_of(&n)) {
                        bare.push(address_of(&n).to_owned());
                    }
                    t.push(n);
                }
            }
        }
        if let Some(d) = self.draft.as_mut() {
            d.fields.changed = true;
        }
        // Someone the mail knows, committed by address alone, takes their name when it's found.
        for a in bare {
            self.outbox.ask_name(&a);
        }
    }

    /// Puts the names found for bare addresses on their tokens. Returns whether any changed.
    pub fn apply_names(&mut self) -> bool {
        let named = std::mem::take(&mut self.outbox.named);
        let Some(d) = self.draft.as_mut() else { return false };
        let mut changed = false;
        for (address, name) in named {
            for list in [&mut d.fields.to, &mut d.fields.cc, &mut d.fields.bcc] {
                for t in list.iter_mut() {
                    if display_name(t).is_none() && address_of(t).eq_ignore_ascii_case(&address) {
                        *t = mailbox(&name, address_of(t));
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.touch();
            self.refresh_send_ask();
            self.revision += 1;
        }
        changed
    }

    /// Text pasted into a recipient field: every recipient in it becomes a token at once, in
    /// whatever form it came; what was typed before stays with it.
    pub fn paste_recipients(&mut self, f: Field, text: &str) {
        let typed = self.edit_ref(f).text.clone();
        // A paste adds at most PASTE_PEOPLE recipients from its first PASTE_CHARS characters
        // (4N6); the line by Send says what was left.
        let cut = text.chars().count() > PASTE_CHARS;
        let text: String = text.chars().take(PASTE_CHARS).collect();
        let mut all = parse_recipients(&format!("{typed}\n{text}"));
        let more = all.len() > PASTE_PEOPLE;
        all.truncate(PASTE_PEOPLE);
        self.add_tokens(f, all.clone());
        self.edit(f).replace_text(String::new());
        self.touch();
        self.note = None;
        if cut || more {
            self.showing_send_check = false;
            self.line = Some((crate::words::plural(all.len(), "Only the first recipient pasted was added.", "Only the first {n} recipients pasted were added."), false));
        } else {
            self.refresh_send_ask();
        }
        self.revision += 1;
    }

    /// The tokens in `f` that aren't complete addresses.
    pub fn incomplete(&self, f: Field) -> Vec<&String> {
        self.tokens(f).iter().filter(|t| !valid(address_of(t))).collect()
    }

    /// Why it can't be sent yet, and the field to fix.
    pub fn problem_at(&self) -> Option<(Field, String)> {
        let d = self.draft.as_ref()?;
        for f in Field::RECIPIENTS {
            let typed = self.edit_ref(f).text.trim();
            if !typed.is_empty() {
                return Some((f, crate::words::not_an_address(&shortened(typed))));
            }
            if let Some(t) = self.incomplete(f).first() {
                return Some((f, crate::words::not_an_address(&shortened(address_of(t)))));
            }
        }
        // Somebody in Cc or Bcc, and the email's own people still to come: it would leave them out unseen.
        // (Somebody typed in To is whom it's for.)
        if d.fields.to.is_empty() && matches!(d.mode, Mode::Reply | Mode::ReplyAll) && self.outbox.waits.contains(&d.id) {
            return Some((Field::To, crate::words::PEOPLE_COMING.to_owned()));
        }
        // Last: what is typed and isn't an address is the thing to fix.
        if d.fields.to.is_empty() && d.fields.cc.is_empty() && d.fields.bcc.is_empty() {
            return Some((Field::To, "Add someone to send it to.".to_owned()));
        }
        // What the engine takes at most (`inbox_mail::fields_fit`), said before the hold.
        let people = d.fields.to.len() + d.fields.cc.len() + d.fields.bcc.len();
        if people > MOST_PEOPLE {
            let f = Field::RECIPIENTS.into_iter().max_by_key(|f| self.tokens(*f).len()).unwrap_or(Field::To);
            return Some((f, crate::words::too_many_people(people, MOST_PEOPLE)));
        }
        if d.fields.subject.len() > LONGEST_SUBJECT {
            return Some((Field::Subject, crate::words::SUBJECT_TOO_LONG.to_owned()));
        }
        None
    }

    /// Puts the keyboard in `f` and nowhere else in the composer.
    pub fn focus(&mut self, f: Field) {
        for g in [Field::To, Field::Cc, Field::Bcc, Field::Subject, Field::Body, Field::Quote] {
            self.edit(g).focused = g == f;
        }
        let is_fwd = self.draft.as_ref().is_some_and(|d| d.mode == Mode::Forward);
        if (is_fwd && matches!(f, Field::Cc | Field::Bcc | Field::Subject)) || (!is_fwd && Field::RECIPIENTS.contains(&f)) {
            self.recipients_open = true;
        }
        self.revision += 1;
    }

    pub fn pick(&mut self, f: Field, token: String) {
        self.add_tokens(f, vec![token]);
        self.edit(f).replace_text(String::new());
        self.touch();
        self.refresh_send_ask();
        self.revision += 1;
    }

    /// Writes a reply to `choice` of the people on the email it answers.
    pub fn choose_to(&mut self, people: &crate::to_choice::People, choice: &crate::to_choice::Choice) {
        self.to_open = false;
        if let Some(d) = &mut self.draft {
            people.choose(choice, &mut d.fields, &mut self.picked);
        }
        self.note = None;
        self.touch();
        self.refresh_send_ask();
        self.revision += 1;
    }

    pub fn remove_token(&mut self, f: Field, at: usize) {
        if let Some(t) = self.tokens_mut(f)
            && at < t.len()
        {
            t.remove(at);
        }
        if let Some(d) = self.draft.as_mut() {
            d.fields.changed = true;
        }
        self.touch();
        self.refresh_send_ask();
        self.revision += 1;
    }

    /// Superhuman's "move to Bcc" for an introduction (⇧⌘I): who the reply was to (the
    /// introducer) goes to Bcc and the people copied (the ones introduced) become its To. Nothing
    /// changes, and false comes back, when no one is copied.
    pub fn move_to_bcc(&mut self) -> bool {
        let Some(d) = self.draft.as_mut() else { return false };
        if d.fields.cc.is_empty() {
            return false;
        }
        let to = std::mem::replace(&mut d.fields.to, std::mem::take(&mut d.fields.cc));
        d.fields.show_cc = true;
        d.fields.show_bcc = true;
        self.add_tokens(Field::Bcc, to);
        self.recipients_open = true;
        self.touch();
        self.refresh_send_ask();
        self.revision += 1;
        true
    }

    /// Bcc shown, beside a Cc that came with a reply all.
    pub fn show_bcc(&mut self) {
        if let Some(d) = self.draft.as_mut() {
            d.fields.show_cc = true;
            d.fields.show_bcc = true;
        }
        self.touch();
        self.revision += 1;
    }

    pub fn toggle(&mut self, cc: bool) {
        if let Some(d) = self.draft.as_mut() {
            if cc {
                // Opened by the person: both copy fields, as in Mail.
                d.fields.show_cc = !d.fields.show_cc;
                d.fields.show_bcc = d.fields.show_cc;
            } else {
                d.fields.show_quote = !d.fields.show_quote;
            }
        }
        self.touch();
        self.revision += 1;
    }

    /// A change to the open draft: saved after a pause, or within `SAVE_WITHIN` at most.
    fn touch(&mut self) {
        let now = Instant::now();
        self.dirty = Some(now);
        self.dirty_first.get_or_insert(now);
        save_log(|| format!("edit {}", self.body.text.len()));
    }

    /// Saves once the person has paused, or once a change has waited `SAVE_WITHIN`. Returns
    /// whether it saved.
    pub fn autosave(&mut self) -> bool {
        let paused = self.dirty.is_some_and(|t| t.elapsed() >= SAVE_PAUSE);
        let overdue = self.dirty_first.is_some_and(|t| t.elapsed() >= SAVE_WITHIN);
        if !(paused || overdue) {
            return false;
        }
        self.save_now();
        true
    }

    /// Saves at once if anything's waiting: the keys left the composer, the window went to the
    /// back, or something long is about to happen (the Attach dialog, a file copied in).
    pub fn save_if_dirty(&mut self) -> bool {
        if self.dirty.is_none() {
            return false;
        }
        self.save_now();
        true
    }

    /// The open draft's place on the account, as the outbox last heard it (with the revision it
    /// speaks of). Returns whether it changed.
    pub fn refresh_server(&mut self) -> bool {
        let Some(d) = self.draft.as_mut() else { return false };
        let Some(x) = self.outbox.drafts.iter().find(|x| x.id == d.id) else { return false };
        if x.server == d.server && x.revision == d.revision && x.other == d.other && x.went == d.went {
            return false;
        }
        d.went = x.went;
        d.revision = d.revision.max(x.revision);
        d.other.clone_from(&x.other);
        let server = x.server.clone();
        note_server(d, &server);
        self.revision += 1;
        true
    }

    pub fn save_now(&mut self) {
        self.dirty = None;
        self.dirty_first = None;
        // Sent from another device: the engine ended the draft; saving would bring it back.
        if self.draft.as_ref().is_some_and(sent_elsewhere) {
            return;
        }
        self.collect();
        if let Some(mut d) = self.draft.take() {
            self.outbox.save(&mut d);
            self.draft = Some(d);
        }
    }

    /// Why it can't be sent yet, in a sentence.
    pub fn problem(&self) -> Option<&'static str> {
        let d = self.draft.as_ref()?;
        let all: Vec<&String> = d.fields.to.iter().chain(&d.fields.cc).chain(&d.fields.bcc).collect();
        if all.is_empty() {
            return Some("Add someone to send it to.");
        }
        if all.iter().any(|t| !valid(address_of(t))) {
            return Some("One address isn't complete. Fix it or remove it.");
        }
        None
    }

    /// Keeps the open draft's message text, with its undo history, for when it comes back.
    pub fn keep_body(&mut self) {
        let Some(id) = self.draft.as_ref().map(|d| d.id.clone()) else { return };
        let body = std::mem::replace(&mut self.body, TextEdit::new(""));
        self.kept.retain(|(k, _)| *k != id);
        self.kept.push((id, body));
        if self.kept.len() > 8 {
            self.kept.remove(0);
        }
    }

    /// Where the person's words end in the message: before the signature while it's untouched,
    /// else the end. Typing sent into the message from elsewhere goes here.
    pub fn words_end(&self) -> usize {
        let text = &self.body.text;
        let sig = self.draft.as_ref().map(|d| d.fields.signature.as_str()).filter(|s| !s.is_empty() && text.ends_with(*s)).map_or(0, str::len);
        let end = text.len() - sig;
        // Before the blank line that leads into the signature, when the words are empty.
        text[..end].trim_end_matches('\n').len().min(end)
    }

    /// Puts `block` (a signature, or nothing) where the draft's signature is: replacing the one
    /// it was begun with while the body still ends with it untouched, or under the words when it
    /// had none. One the person edited stays as it is. Returns whether the body changed.
    pub fn swap_signature(&mut self, block: &str) -> bool {
        let Some(d) = self.draft.as_mut() else { return false };
        let old = d.fields.signature.clone();
        if old == block {
            return false;
        }
        let body = self.body.text.clone();
        let base = match body.strip_suffix(old.as_str()) {
            Some(base) if !old.is_empty() => base.to_owned(),
            _ if old.is_empty() => body.trim_end().to_owned(),
            // Edited: the person's now.
            _ => return false,
        };
        let text = format!("{base}{block}");
        let caret = self.body.focus.min(base.len());
        self.body.replace_text(text.clone());
        self.body.set_selection(caret, caret);
        d.fields.signature = block.to_owned();
        d.fields.body = text;
        self.touch();
        self.refresh_send_ask();
        self.revision += 1;
        true
    }

    /// Adds files from this computer to the open draft (a drop, a paste, the Attach dialog).
    /// Returns what to say aloud, and a line for beside Send when one couldn't be added.
    pub fn attach(&mut self, paths: &[PathBuf]) -> (Option<String>, Option<String>) {
        // Copying a large file in takes a moment: what's written is kept first.
        self.save_if_dirty();
        let Some(d) = self.draft.as_mut() else { return (None, None) };
        let mut added: Vec<String> = Vec::new();
        let mut why: Option<String> = None;
        for p in paths {
            let name = shown_name(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()));
            match std::fs::metadata(p) {
                // A folder isn't one file; zipping it would be a guess about what the person wants.
                Ok(m) if m.is_dir() => why = Some(format!("“{name}” is a folder, and folders can't be attached. Compress it in Finder (Compress “{name}”) and attach the .zip.")),
                Ok(m) => {
                    // The same file twice, by any path to it, is one attachment.
                    let real = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
                    if d.fields.attachments.iter().any(|a| a.path().is_some_and(|q| std::fs::canonicalize(q).unwrap_or_else(|_| q.to_path_buf()) == real)) {
                        why = Some(format!("“{name}” is already attached."));
                        continue;
                    }
                    // An account's draft: the engine takes its copy now (the request's token marks
                    // it until it answers); the demo's keeps the path.
                    let token = d.engine.then(|| self.outbox.next_token());
                    if let Some(token) = token {
                        self.outbox.file_op(&d.id, FileOp::Path { token, path: real.clone(), name: name.clone(), mime: mime_of(&name) });
                    }
                    d.fields.attachments.push(Attached { name: name.clone(), bytes: m.len(), mime: mime_of(&name), source: Source::File(real), modified_ms: modified_ms(&m), engine: None, token });
                    added.push(name);
                }
                Err(_) => why = Some(format!("“{name}” couldn't be read, so it isn't attached.")),
            }
        }
        let said = match added.len() {
            0 => None,
            1 => Some(format!("Attached {}", added[0])),
            n => Some(crate::words::plural(n, "Attached {n} file", "Attached {n} files")),
        };
        if !added.is_empty() {
            self.edited_files();
        }
        (said, why)
    }

    /// A file given as its bytes (a browser has no paths): the engine keeps them. As `attach`
    /// answers. One frame of the service's socket carries it, so it has a size of its own to keep to.
    #[cfg(target_arch = "wasm32")]
    pub fn attach_bytes(&mut self, name: String, mime: String, bytes: Vec<u8>) -> (Option<String>, Option<String>) {
        const MAX: usize = 22 * 1024 * 1024;
        self.save_if_dirty();
        let name = shown_name(&name);
        if bytes.len() > MAX {
            return (None, Some(format!("“{name}” is over 22 MB, too large to attach from a browser.")));
        }
        let token = self.outbox.next_token();
        let Some(d) = self.draft.as_mut() else { return (None, None) };
        if !d.engine {
            return (None, Some(format!("“{name}” couldn't be attached to this draft.")));
        }
        let mime = if mime.is_empty() { mime_of(&name) } else { mime };
        d.fields.attachments.push(Attached { name: name.clone(), bytes: bytes.len() as u64, mime: mime.clone(), source: Source::Copied, modified_ms: None, engine: None, token: Some(token) });
        self.outbox.file_op(&d.id, FileOp::Bytes { token, name: name.clone(), mime, bytes });
        self.edited_files();
        (Some(format!("Attached {name}")), None)
    }

    /// A picture pasted from the clipboard: it has no file, so it's written into the profile
    /// once and attached as "Pasted picture.png".
    pub fn attach_picture(&mut self, png: &[u8]) -> Option<String> {
        // An account's draft: the engine keeps the picture's bytes; nothing is written here.
        if self.draft.as_ref().is_some_and(|d| d.engine) {
            let token = self.outbox.next_token();
            let d = self.draft.as_mut()?;
            let taken = |n: &str| d.fields.attachments.iter().any(|a| a.name == n);
            let name = (1..).map(|n| if n == 1 { "Pasted picture.png".to_owned() } else { format!("Pasted picture {n}.png") }).find(|n| !taken(n))?;
            self.outbox.file_op(&d.id, FileOp::Bytes { token, name: name.clone(), mime: "image/png".to_owned(), bytes: png.to_vec() });
            d.fields.attachments.push(Attached { name: name.clone(), bytes: png.len() as u64, mime: "image/png".to_owned(), source: Source::Copied, modified_ms: None, engine: None, token: Some(token) });
            self.edited_files();
            return Some(format!("Attached {name}"));
        }
        let dir = self.outbox.dir()?.join(PASTED_DIR);
        std::fs::create_dir_all(&dir).ok()?;
        let d = self.draft.as_mut()?;
        let taken = |n: &str| d.fields.attachments.iter().any(|a| a.name == n);
        let name = (1..).map(|n| if n == 1 { "Pasted picture.png".to_owned() } else { format!("Pasted picture {n}.png") }).find(|n| !taken(n))?;
        let path = dir.join(format!("{}-{}.png", now_ms(), d.fields.attachments.len()));
        if !write_whole(&path, png) {
            return None;
        }
        let m = std::fs::metadata(&path).ok()?;
        d.fields.attachments.push(Attached { name: name.clone(), bytes: m.len(), mime: "image/png".to_owned(), source: Source::Pasted(path), modified_ms: modified_ms(&m), engine: None, token: None });
        self.edited_files();
        Some(format!("Attached {name}"))
    }

    /// Takes a file off the draft (a pasted picture's own copy goes too). Returns its name.
    pub fn unattach(&mut self, at: usize) -> Option<String> {
        let d = self.draft.as_mut()?;
        if at >= d.fields.attachments.len() {
            return None;
        }
        let a = d.fields.attachments.remove(at);
        if let Source::Pasted(p) = &a.source {
            let _removed = std::fs::remove_file(p);
        }
        // The engine's copy comes off with it (or, still being taken, once it is).
        match (&a.engine, a.token) {
            (Some(e), _) => self.outbox.file_op(&d.id, FileOp::Remove { id: e.id.clone() }),
            (None, Some(token)) => self.outbox.cancel_file(token),
            _ => {}
        }
        self.edited_files();
        Some(a.name)
    }

    /// Why an account draft's files can't go yet: one couldn't be fetched, or some are still
    /// being attached or fetched. None when they're all the engine's copies.
    pub fn files_not_ready(&self) -> Option<String> {
        use inbox_api::AttachState;
        let d = self.draft.as_ref().filter(|d| d.engine)?;
        if let Some(a) = d.fields.attachments.iter().find(|a| matches!(a.engine.as_ref().map(|e| &e.state), Some(AttachState::Failed { .. }))) {
            return Some(crate::words::file_not_fetched(&a.name));
        }
        let open = d.fields.attachments.iter().filter(|a| a.token.is_some() || matches!(a.engine.as_ref().map(|e| &e.state), Some(AttachState::Fetching { .. }))).count();
        (open > 0).then(|| crate::words::plural(open, "One file is still being attached. Send again when it's listed.", "{n} files are still being attached. Send again when they're listed."))
    }

    /// The engine's answer about the open draft's files (`Happened::Files`): its list, keeping
    /// where an answered file came from and the requests still open here.
    pub fn apply_files(&mut self, id: &str, token: Option<u64>, list: Vec<Attached>) {
        let Some(d) = self.draft.as_mut().filter(|d| d.id == id) else { return };
        let mine = std::mem::take(&mut d.fields.attachments);
        let mut out = Vec::new();
        for mut a in list {
            if matches!(a.source, Source::Copied)
                && let Some(t) = token
                && let Some(p) = mine.iter().find(|m| m.token == Some(t))
            {
                a.source = p.source.clone();
            }
            out.push(a);
        }
        let open: Vec<Attached> = mine.into_iter().filter(|m| m.engine.is_none() && m.token.is_some_and(|t| Some(t) != token && !self.outbox.files_done.contains(&t)) && !out.iter().any(|o| o.token == m.token)).collect();
        out.extend(open);
        d.fields.attachments = out;
        self.revision += 1;
        // A line by Send that asked to wait for files ("… Send again when they're listed.") is
        // done with once they all are (5N1).
        if self.line.as_ref().is_some_and(|(l, _)| l.ends_with("listed.")) && self.files_not_ready().is_none() && self.files_wait.is_none() {
            self.line = None;
        }
    }

    /// A file the engine couldn't take: off the list, with why beside Send.
    pub fn file_refused(&mut self, id: &str, token: Option<u64>, fault: &Fault) -> Option<String> {
        let d = self.draft.as_mut().filter(|d| d.id == id)?;
        let name = token.and_then(|t| d.fields.attachments.iter().find(|a| a.token == Some(t))).map(|a| a.name.clone())?;
        d.fields.attachments.retain(|a| a.token != token);
        let words = attach_refused(fault, &name);
        self.showing_send_check = false;
        self.line = Some((words.clone(), true));
        self.revision += 1;
        Some(words)
    }

    /// An account draft's files the engine doesn't have yet (kept beside the draft before the
    /// engine took copies): handed to it once, when the draft opens.
    fn hand_over_files(&mut self) {
        let Some(d) = self.draft.as_mut().filter(|d| d.engine) else { return };
        for a in d.fields.attachments.iter_mut().filter(|a| a.engine.is_none() && a.token.is_none()) {
            let Some(path) = a.path().map(Path::to_path_buf) else { continue };
            let token = self.outbox.next_token();
            self.outbox.file_op(&d.id, FileOp::Path { token, path, name: a.name.clone(), mime: a.mime.clone() });
            a.token = Some(token);
        }
    }

    fn edited_files(&mut self) {
        self.touch();
        if self.showing_send_check || !self.asked_checks.is_empty() {
            self.refresh_send_ask();
        } else {
            self.line = None;
        }
        self.check_files(true);
        self.revision += 1;
    }

    /// Looks again at the attached files on this computer (gone, changed); \`now\` asks at once,
    /// otherwise at most every two seconds. Returns whether any stands differently.
    pub fn check_files(&mut self, now: bool) -> bool {
        if !now && self.files_checked.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return false;
        }
        self.files_checked = Some(Instant::now());
        let states: Vec<FileNow> = self.draft.as_ref().map(|d| d.fields.attachments.iter().map(Attached::now).collect()).unwrap_or_default();
        let changed = states != self.files_now;
        self.files_now = states;
        if changed {
            self.revision += 1;
        }
        changed
    }

    /// An account draft whose files the engine is still fetching (a forward's, a saved draft's)
    /// is read again every second until they're Ready or Failed, so each row turns from "Getting
    /// it…" to its size, and Send's line goes, without the person doing anything (5N1).
    pub fn poll_files(&mut self) -> bool {
        use inbox_api::AttachState;
        let Some(d) = self.draft.as_ref().filter(|d| d.engine) else { return false };
        let ours = d.fields.attachments.iter().any(|a| matches!(a.engine.as_ref().map(|e| &e.state), Some(AttachState::Fetching { .. })));
        let theirs = self.outbox.drafts.iter().find(|x| x.id == d.id).is_some_and(|x| x.fields.attachments.iter().any(|a| matches!(a.engine.as_ref().map(|e| &e.state), Some(AttachState::Fetching { .. }))));
        if !(ours || theirs) || self.files_polled.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return false;
        }
        self.files_polled = Some(Instant::now());
        let id = d.id.clone();
        self.outbox.refresh_files(&id)
    }

    /// The attached files' size together, as they are now.
    pub fn files_bytes(&self) -> u64 {
        let Some(d) = self.draft.as_ref() else { return 0 };
        d.fields.attachments.iter().enumerate().map(|(n, a)| match self.files_now.get(n) {
            Some(FileNow::Changed(b)) => *b,
            Some(FileNow::Gone) => 0,
            _ => a.bytes,
        }).sum()
    }

    /// Closes the composer, keeping its draft (an empty one is dropped). Returns whether a
    /// draft was kept.
    /// The open draft, as written now, taken out without saving: the engine ended it (sent
    /// elsewhere), so a save would bring it back.
    pub fn take_ended(&mut self) -> Option<Draft> {
        self.settle();
        self.collect();
        self.keep_body();
        let d = self.draft.take()?;
        self.dirty = None;
        self.dirty_first = None;
        self.line = None;
        self.asked_checks.clear();
        self.asked_domains.clear();
        self.showing_send_check = false;
        self.asked_at = None;
        self.kept_later = None;
        self.compose_notes_req = None;
        self.revision += 1;
        Some(d)
    }

    pub fn close(&mut self) -> bool {
        // Closed while the conversation was still gliding to it: the bar that takes its place
        // stands at the foot at once, not when the glide would have ended.
        self.glide_end = false;
        self.glide_began = None;
        self.gliding_until = 0.0;
        self.later_open = false;
        self.later = TextEdit::new("");
        self.settle();
        self.collect();
        self.keep_body();
        let Some(mut d) = self.draft.take() else { return false };
        self.dirty = None;
        self.dirty_first = None;
        self.line = None;
        self.asked_checks.clear();
        self.asked_domains.clear();
        self.showing_send_check = false;
        self.asked_at = None;
        self.kept_later = None;
        self.compose_notes_req = None;
        self.revision += 1;
        if sent_elsewhere(&d) {
            // Gone already (the engine ended it when it was sent elsewhere): nothing to keep.
            self.outbox.drafts.retain(|x| x.id != d.id);
            return false;
        }
        if d.is_empty() {
            self.outbox.drop_draft(&d.id);
            return false;
        }
        self.outbox.save(&mut d);
        // Closed: to the account now, not after its quiet (FlushDraft, after this save).
        self.outbox.flush(&d.id);
        true
    }
}

#[cfg(test)]
pub(crate) fn tests_draft(mode: Mode) -> Draft {
    Draft { mode, ..Outbox::open(None).begin("a", false, mode, Some(&Key::new("a", "t")), None, Fields::default()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A send as the engine lists it when the app opens.
    fn listed(state: &str, failure: serde_json::Value) -> inbox_api::Outgoing {
        serde_json::from_value(serde_json::json!({
            "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
            "failure": failure, "conversation": null,
            "draft": {
                "server": "Local", "other_version": null, "quote": "", "from": "me@example.com", "id": "d1", "account": "a",
                "revision": 2, "mode": "New", "fields": { "to": ["sam@example.com"], "cc": [], "bcc": [], "subject": "Lease", "body": "Signed." },
                "thread": null, "parent_id": null, "refs": [], "attachments": []
            },
            "sender": "me@example.com", "id": 7, "account": "a", "state": state, "due_ms": 1_000, "mid": "m@example.com",
            "filing": "none", "check_to": null, "reply": false, "confirmed": false
        }))
        .unwrap()
    }
    /// A long message forwarded: the draft begins without the reader's shortened text, and what
    /// goes out is the engine's, to its last word.
    #[test]
    fn a_forward_without_its_text_here_takes_the_engines_whole() {
        let whole = format!("{FORWARD_MARK}\nFrom: Ana <ana@x.example>\n\n{}\nThe very last words.\n", "What was agreed that day.\n".repeat(40_000));
        for typed in ["", "For you."] {
            let mut c = Composer::new(None);
            let mut d = draft("pending-1", Mode::Forward);
            d.engine = true;
            c.draft = Some(d);
            c.body.replace_text(typed.to_owned());
            let mut o = listed("held", serde_json::Value::Null).draft;
            o.id = "d9".into();
            o.mode = ComposeMode::Forward;
            o.quote = whole.clone();
            c.adopt("pending-1", &from_engine(o, None), &[], &[], false);
            assert_eq!(c.quote.text, whole);
            assert!(c.draft.as_ref().is_some_and(|d| d.fields.quote == whole && d.fields.given_quote == whole));
            assert_eq!(c.body.text, typed);
        }
    }

    /// A forward says the subject of the message it forwards, never the conversation's title, which can
    /// be that of one's own mail in the Trash (Dec 24).
    #[test]
    fn a_forward_says_its_own_messages_subject() {
        for (title, engines) in [("", ""), ("My private words", ""), ("My private words", "Subject: Design review\n")] {
            let mut c = Composer::new(None);
            let mut d = draft("pending-1", Mode::Forward);
            d.engine = true;
            d.fields.quote = format!("{FORWARD_MARK}\nFrom: Ben <ben@x.example>\nDate: Thu\nSubject: {title}\nTo: me@x.example\n\nCan you look?");
            d.fields.given_quote.clone_from(&d.fields.quote);
            c.quote.replace_text(d.fields.quote.clone());
            c.draft = Some(d);
            let mut o = listed("held", serde_json::Value::Null).draft;
            o.id = "d9".into();
            o.mode = ComposeMode::Forward;
            o.fields.subject = "Fwd: Design review".into();
            o.quote = if engines.is_empty() { String::new() } else { format!("{FORWARD_MARK}\nFrom: Ben <ben@x.example>\n{engines}\nCan you look?") };
            c.adopt("pending-1", &from_engine(o, None), &[], &[], false);
            assert_eq!(c.quote.text, format!("{FORWARD_MARK}\nFrom: Ben <ben@x.example>\nDate: Thu\nSubject: Design review\nTo: me@x.example\n\nCan you look?"), "{title:?}");
            assert_eq!(c.subject.text, "Fwd: Design review");
        }
    }

    /// Chosen while the engine was still making the draft: its late answer adds nobody.
    #[test]
    fn who_was_chosen_is_not_changed_by_a_late_draft() {
        use crate::to_choice::{Choice, People};
        let t = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let people = People::new("Hannah <hannah@x.example>", &[], &t(&["me@x.example", "Devon <devon@x.example>"]), &t(&["priya@x.example"]), &t(&["me@x.example"]), |a| a == "me@x.example");
        let mut c = Composer::new(None);
        let mut d = draft("pending-1", Mode::ReplyAll);
        d.engine = true;
        (d.fields.to, d.fields.cc) = people.fills(&Choice::Everyone);
        d.fields.given_people = [d.fields.to.clone(), d.fields.cc.clone(), vec![]];
        c.load(d.clone());
        c.choose_to(&people, &Choice::One("devon@x.example".into()));
        let mut o = listed("held", serde_json::Value::Null).draft;
        (o.id, o.mode) = ("d9".into(), ComposeMode::ReplyAll);
        (o.fields.to, o.fields.cc) = (t(&["list@team.example", "Devon <devon@x.example>"]), t(&["priya@x.example"]));
        c.dirty = None;
        c.adopt("pending-1", &from_engine(o, None), &[], &[], false);
        let f = &c.draft.as_ref().expect("open").fields;
        assert_eq!((f.to.len(), address_of(&f.to[0]), f.cc.len()), (1, "devon@x.example", 0), "{:?} {:?}", f.to, f.cc);
        assert!(c.dirty.is_some(), "and the engine's draft is told");
    }

    fn unclear(happened: &[Happened]) -> usize {
        happened.iter().filter(|h| matches!(h, Happened::Unclear(_))).count()
    }

    /// Sent from elsewhere: the engine has kept what was written here, as a draft of its own. It is
    /// that one here too, with what was typed since, and not a second one.
    #[test]
    fn the_words_kept_from_a_draft_sent_elsewhere_are_one_draft() {
        let mut o = Outbox::open(None);
        let (id, ask, made) = quick(&mut o, Mode::Reply, "Yes, Friday.");
        o.answer(ask, Ok(Answer::Draft(made)), 0);
        let _asked = o.take_queue();
        assert!(o.draft(&id).is_none());
        o.draft_changed(inbox_api::DraftChange { id: "e1".into(), account: "a".into(), server: inbox_api::DraftServer::SentElsewhere, other: Some("k1".into()) });
        let d = o.draft("e1").cloned().expect("still here until the window has heard");
        assert_eq!(d.other.as_deref(), Some("k1"));
        assert!(o.ended_elsewhere(d, Some("k1".into())).is_some());
        assert!(o.draft("e1").is_none());
        assert_eq!(o.draft("k1").map(|d| (d.fields.body.as_str(), d.other.is_none())), Some(("Yes, Friday.", true)));
        let asked: Vec<Command> = o.take_queue().into_iter().map(|(c, _)| c).collect();
        assert!(!asked.iter().any(|c| matches!(c, Command::BeginDraft { .. })), "a second draft of it");
        assert!(asked.iter().any(|c| matches!(c, Command::SaveDraftParts { id, .. } if id == "k1")));
        // A new message begun in another program has the conversation it stands in there; what is kept
        // of it has none, or no page would show it. A reply keeps its own.
        let there = Some(("a".to_owned(), "c1".to_owned()));
        for (mode, parent, thread) in [(Mode::New, None, None), (Mode::Reply, Some("m1".to_owned()), there.clone())] {
            let words = Draft { id: "e2".into(), mode, parent, thread: there.clone(), ..o.draft("k1").cloned().expect("it") };
            assert_eq!(o.ended_elsewhere(words.clone(), Some("k2".into())).expect("kept").thread, thread, "{mode:?}");
            assert_eq!(o.ended_elsewhere(words, None).map(|d| d.thread), Some(thread), "{mode:?}");
        }
    }

    #[test]
    fn a_send_left_unclear_by_the_last_run_is_said_at_launch() {
        let mut o = Outbox::open(None);
        o.adopt(&listed("unconfirmed", serde_json::Value::Null), 60_000);
        assert_eq!(unclear(&o.happened), 1);
        // Listed again: said once.
        o.adopt(&listed("unconfirmed", serde_json::Value::Null), 61_000);
        assert_eq!(unclear(&o.happened), 1);
    }

    /// A reply to Ben begun with the engine, typed, and not answered for yet: the engine's request,
    /// and what it will make of it (no words, and people of its own).
    fn quick(o: &mut Outbox, mode: Mode, body: &str) -> (String, Ask, inbox_api::Draft) {
        let fields = Fields { to: vec!["ben@x.example".into()], subject: "Re: Lunch".into(), quote: "On Monday, Ben wrote:\n> Friday?".into(), ..Fields::default() };
        let mut d = o.begin("a", true, mode, Some(&Key::new("a", "t")), Some("m1".into()), fields);
        d.fields.body = body.into();
        o.save(&mut d);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::BeginDraft { .. })).expect("asked for a draft");
        let mut made = listed("held", serde_json::Value::Null).draft;
        (made.id, made.mode) = ("e1".into(), mode.engine());
        (made.fields.to, made.fields.subject, made.fields.body) = (vec!["ben@x.example".into(), "cat@x.example".into()], "Re: Lunch".into(), String::new());
        (d.id, ask, made)
    }
    /// The engine takes the save it was asked for, and what is sent then.
    fn saved_then_sent(o: &mut Outbox, made: &inbox_api::Draft) -> (Vec<String>, String, i64) {
        let q = o.take_queue();
        assert!(!q.iter().any(|(c, _)| matches!(c, Command::SendDraft { .. })), "sent before what was written was saved");
        let (save, ask) = q.into_iter().find(|(c, _)| matches!(c, Command::SaveDraftParts { .. })).expect("what was written is saved");
        let Command::SaveDraftParts { fields, .. } = save else { unreachable!() };
        let mut now = made.clone();
        (now.fields, now.revision) = (fields.clone(), made.revision + 1);
        o.answer(ask, Ok(Answer::Draft(now)), 300);
        let sent = o.take_queue().into_iter().find_map(|(c, _)| if let Command::SendDraft { id, revision } = c { (id == "e1").then_some(revision) } else { None }).expect("sent");
        (fields.to, fields.body, sent)
    }

    fn file(id: &str, state: inbox_api::AttachState) -> inbox_api::DraftAttachment {
        inbox_api::DraftAttachment { id: id.into(), name: format!("{id}.pdf"), mime: "application/pdf".into(), size: 9, blob: String::new(), sha256: String::new(), taken_ms: 1, state, source: Some(("m1".into(), "2".into())) }
    }
    fn names(d: Option<&Draft>) -> Vec<String> {
        d.map(|d| d.fields.attachments.iter().map(|a| a.name.clone()).collect()).unwrap_or_default()
    }

    /// A forward typed in, closed or sent before the engine's draft came with the original's files: they
    /// were all taken off again.
    #[test]
    fn a_forward_keeps_its_files_whenever_its_draft_comes() {
        use inbox_api::AttachState::{Failed, Fetching, Ready};
        let removes = |q: &[(Command, Ask)]| q.iter().any(|(c, _)| matches!(c, Command::RemoveAttachment { .. }));
        // Closed.
        let mut o = Outbox::open(None);
        let (_, ask, mut made) = quick(&mut o, Mode::Forward, "For you");
        made.attachments = vec![file("notes", Ready), file("plan", Fetching { received: 0, total: None })];
        o.answer(ask, Ok(Answer::Draft(made.clone())), 200);
        assert_eq!(names(o.draft("e1")), ["notes.pdf", "plan.pdf"]);
        assert!(!removes(&o.take_queue()));
        // Sent: it waits for the one still on its way, and goes with both.
        let mut o = Outbox::open(None);
        let (id, ask, _) = quick(&mut o, Mode::Forward, "For you");
        o.send(&id, 0);
        o.answer(ask, Ok(Answer::Draft(made.clone())), 200);
        let q = o.take_queue();
        assert!(!removes(&q));
        let (save, ask) = q.into_iter().find(|(c, _)| matches!(c, Command::SaveDraftParts { .. })).expect("saved");
        let Command::SaveDraftParts { fields, .. } = save else { unreachable!() };
        made.fields = fields;
        made.revision += 1;
        o.answer(ask, Ok(Answer::Draft(made.clone())), 300);
        let asks_send = |o: &mut Outbox| o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SendDraft { .. }));
        assert!(asks_send(&mut o).is_none(), "a file is still on its way");
        o.tick(2_000);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::GetDraft(id) if id == "e1")).expect("asks how it stands");
        made.attachments[1].state = Ready;
        o.answer(ask, Ok(Answer::Draft(made.clone())), 2_100);
        assert!(asks_send(&mut o).is_some(), "now it goes");
        assert_eq!(names(o.outgoing.first().map(|x| &x.draft)), ["notes.pdf", "plan.pdf"]);
        // One that can't be had: back in Drafts, and said.
        let mut o = Outbox::open(None);
        let (id, ask, mut lost) = quick(&mut o, Mode::Forward, "For you");
        lost.attachments = vec![file("plan", Failed { reason: "gone".into() })];
        o.send(&id, 0);
        o.answer(ask, Ok(Answer::Draft(lost.clone())), 200);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SaveDraftParts { .. })).expect("saved");
        o.answer(ask, Ok(Answer::Draft(lost)), 300);
        assert!(asks_send(&mut o).is_none());
        assert!(o.happened.iter().any(|h| matches!(h, Happened::Failed(d, why) if d.id == "e1" && why.contains("plan.pdf"))));
    }

    /// Files added meanwhile (Forward as attachment's email among them) come along too.
    #[test]
    fn a_file_added_before_the_draft_came_stays() {
        let mut o = Outbox::open(None);
        let fields = Fields { to: vec!["ben@x.example".into()], body: "Here".into(), ..Fields::default() };
        let mut d = o.begin("a", true, Mode::New, None, None, fields);
        let token = o.next_token();
        d.fields.attachments.push(Attached { name: "Email.eml".into(), bytes: 0, mime: "message/rfc822".into(), source: Source::Copied, modified_ms: None, engine: None, token: Some(token) });
        o.save(&mut d);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::BeginDraft { .. })).expect("begun");
        let mut made = listed("held", serde_json::Value::Null).draft;
        (made.id, made.fields.body) = ("e1".into(), String::new());
        o.answer(ask, Ok(Answer::Draft(made)), 200);
        assert_eq!(names(o.draft("e1")), ["Email.eml"]);
        assert!(!o.happened.iter().any(|h| matches!(h, Happened::Line(_))), "nothing was lost, so nothing is said");
    }

    /// Sent, taken back and sent again, and the service gone before it answered: what the first send
    /// became isn't this one's answer.
    #[test]
    fn a_second_send_is_not_answered_by_the_first() {
        for first in ["canceled", "rejected"] {
            let mut o = Outbox::open(None);
            o.comes_back = true;
            let mut d = draft("d1", Mode::New);
            d.engine = true;
            o.drafts.push(d);
            o.send("d1", 0);
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SendDraft { .. })).unwrap();
            let mut s = listed("held", serde_json::Value::Null);
            s.due_ms = 10_000;
            o.answer(ask, Ok(Answer::Submission(s.clone())), 100);
            o.undo_send(o.outgoing[0].id, 200);
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::UndoSend(7))).unwrap();
            o.answer(ask, Ok(Answer::Draft(s.draft.clone())), 300);
            o.send("d1", 1_000);
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SendDraft { .. })).unwrap();
            o.answer(ask, Err(Fault::Closed), 1_100);
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::ListOutgoing(_))).unwrap();
            let mut old = listed(first, if first == "rejected" { serde_json::json!("MessageTooLarge") } else { serde_json::Value::Null });
            old.due_ms = 10_000;
            o.answer(ask, Ok(Answer::OutgoingList(vec![old])), 1_200);
            assert_eq!(o.outgoing.len(), 1, "{first}: still on its way");
            assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::SendDraft { .. })), "{first}: the engine never had it, so it's sent");
        }
    }

    /// Sent before its draft was there, and the service gone: it's asked for again.
    #[test]
    fn one_sent_before_its_draft_goes_though_the_service_died() {
        let mut o = Outbox::open(None);
        o.comes_back = true;
        let (id, ask, made) = quick(&mut o, Mode::Reply, "ok");
        o.send(&id, 0);
        o.answer(ask, Err(Fault::Closed), 100);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::BeginDraft { .. })).expect("asked for again");
        o.answer(ask, Ok(Answer::Draft(made.clone())), 200);
        assert_eq!(saved_then_sent(&mut o, &made).1, "ok");
    }

    /// Discard and Undo at once, with the last save still on its way: nothing was discarded yet.
    #[test]
    fn undo_right_after_discard_brings_it_back() {
        let mut o = Outbox::open(None);
        let mut d = draft("d1", Mode::New);
        d.engine = true;
        d.fields.body = "Words".into();
        o.drafts.push(d.clone());
        o.save(&mut d);
        let (_, save) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SaveDraftParts { .. })).unwrap();
        o.discard("d1", 0).expect("discard");
        assert_eq!(o.undo_discard().map(|d| d.fields.body).as_deref(), Some("Words"));
        assert!(o.draft("d1").is_some());
        let mut saved = listed("held", serde_json::Value::Null).draft;
        saved.fields.body = "Words".into();
        o.answer(save, Ok(Answer::Draft(saved)), 100);
        assert!(!o.take_queue().iter().any(|(c, _)| matches!(c, Command::DiscardDraft { .. } | Command::UndoDiscardDraft { .. })));
        assert!(o.draft("d1").is_some());
    }

    /// Discarded before the engine made it: it is discarded there too, with its words for Undo.
    #[test]
    fn one_discarded_before_its_draft_came_is_gone_there_too() {
        let mut o = Outbox::open(None);
        let (id, ask, made) = quick(&mut o, Mode::Reply, "Never mind");
        o.discard(&id, 0).expect("discard");
        o.answer(ask, Ok(Answer::Draft(made.clone())), 100);
        let (save, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SaveDraftParts { .. })).expect("its words first");
        let Command::SaveDraftParts { fields, .. } = save else { unreachable!() };
        assert_eq!(fields.body, "Never mind");
        o.answer(ask, Ok(Answer::Draft(inbox_api::Draft { fields, revision: made.revision + 1, ..made })), 200);
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::DiscardDraft { id, .. } if id == "e1")));
    }

    /// Send now that reached the engine too late for its ten seconds: asked again, and if it can't be
    /// done the message says it's still scheduled.
    #[test]
    fn send_now_is_asked_again_or_says_it_did_not() {
        let mut o = Outbox::open(None);
        let mut s = listed("scheduled", serde_json::Value::Null);
        (s.scheduled_ms, s.due_ms) = (Some(90_000_000), 90_000_000);
        o.adopt(&s, 0);
        let id = o.outgoing[0].id;
        o.send_now(id, 1_000);
        let (mut now, mut tries) = (1_000, 0);
        while let Some((_, ask)) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::Reschedule { .. })) {
            tries += 1;
            now += 2_000;
            o.answer(ask, Err(Fault::Invalid), now);
        }
        assert!((2..=5).contains(&tries), "asked {tries} times");
        assert_eq!(o.outgoing[0].state, SendState::Scheduled { at_ms: 90_000_000 });
        assert!(o.happened.iter().any(|h| matches!(h, Happened::Note(w) if w == crate::words::STILL_SCHEDULED)));
    }

    /// A crash's last words of a message the engine hadn't answered for ("pending-1", of that run): a
    /// message of their own, with all of it, whatever this run has begun already.
    #[test]
    fn a_crashs_last_words_are_a_message_of_their_own() {
        let mut o = Outbox::open(None);
        let first = o.begin("a", true, Mode::Reply, Some(&Key::new("a", "t")), Some("m1".into()), Fields { to: vec!["ben@x.example".into()], ..Fields::default() });
        let mut kept = first.clone();
        (kept.mode, kept.thread, kept.parent) = (Mode::New, None, None);
        kept.fields = Fields { to: vec!["ana@x.example".into()], subject: "For Ana".into(), body: "Only for Ana.".into(), ..Fields::default() };
        assert!(kept.pending() && kept.id == first.id, "the same count, another message");
        let back = o.bring_back(kept, None);
        assert_ne!(back.id, first.id);
        assert_eq!(o.draft(&first.id).map(|d| d.fields.to.clone()), Some(vec!["ben@x.example".to_owned()]), "Ben's is as it was");
        let (_, ask) = o.take_queue().into_iter().rfind(|(c, _)| matches!(c, Command::BeginDraft { .. })).expect("asked for a draft");
        let mut made = listed("held", serde_json::Value::Null).draft;
        (made.id, made.mode, made.fields) = ("e2".into(), Mode::New.engine(), DraftFields::default());
        o.answer(ask, Ok(Answer::Draft(made)), 200);
        let save = o.take_queue().into_iter().find_map(|(c, _)| if let Command::SaveDraftParts { id, fields, .. } = c { Some((id, fields.to, fields.subject, fields.body)) } else { None });
        assert_eq!(save, Some(("e2".into(), vec!["ana@x.example".into()], "For Ana".into(), "Only for Ana.".into())));
    }

    /// Reply, a word, Send, and only then the engine's draft (Dec 24): it went out with no words, to
    /// the people the engine named.
    #[test]
    fn what_was_written_goes_out_when_the_draft_comes_after_send() {
        let mut o = Outbox::open(None);
        let (id, ask, made) = quick(&mut o, Mode::Reply, "ok");
        o.send(&id, 0);
        o.answer(ask, Ok(Answer::Draft(made.clone())), 200);
        assert_eq!(saved_then_sent(&mut o, &made), (vec!["ben@x.example".to_owned()], "ok".to_owned(), made.revision + 1));
    }

    /// The same with its original still to be fetched: it never went.
    #[test]
    fn a_reply_sent_before_its_original_was_here_goes_once_it_is() {
        let mut o = Outbox::open(None);
        let (id, ask, made) = quick(&mut o, Mode::Reply, "ok");
        o.answer(ask, Err(Fault::Stale), 100);
        let (_, fetch) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::Hydrate { .. })).expect("fetches it");
        o.send(&id, 150);
        o.answer(fetch, Err(Fault::Stale), 200);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::BeginDraft { .. })).expect("asks again");
        o.answer(ask, Ok(Answer::Draft(made.clone())), 250);
        assert_eq!(saved_then_sent(&mut o, &made).1, "ok");
        // And sent before the first refusal.
        let mut o = Outbox::open(None);
        let (id, ask, _) = quick(&mut o, Mode::Reply, "ok");
        o.send(&id, 0);
        o.answer(ask, Err(Fault::Stale), 100);
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::Hydrate { .. })), "fetches it");
    }

    /// A forward sent, and its original can't be fetched: it went as a new message, without the files, and
    /// nobody was told. It's in Drafts, says so, and is still that forward.
    #[test]
    fn a_forward_never_goes_without_its_original() {
        let mut o = Outbox::open(None);
        let (id, ask, _) = quick(&mut o, Mode::Forward, "For you");
        o.send(&id, 0);
        let refused = |o: &mut Outbox, ask: Ask| {
            o.answer(ask, Err(Fault::Stale), 100);
            let (_, fetch) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::Hydrate { .. })).expect("fetches it");
            o.answer(fetch, Err(Fault::Offline), 200);
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::BeginDraft { .. })).expect("asks again");
            o.answer(ask, Err(Fault::Stale), 300);
        };
        refused(&mut o, ask);
        assert!(o.outgoing.is_empty(), "it doesn't go");
        // Refused while it's still being written: said, and it's no new message either.
        let mut w = Outbox::open(None);
        let (open, ask, _) = quick(&mut w, Mode::Forward, "For you");
        refused(&mut w, ask);
        assert!(w.take_queue().is_empty());
        assert!(w.happened.iter().any(|h| matches!(h, Happened::Without { id, .. } if *id == open)));
        w.send(&open, 400);
        assert!(w.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { mode: ComposeMode::Forward, .. })), "asked for again as it's sent");
        assert!(!o.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { mode: ComposeMode::New, .. })), "and is no new message");
        assert!(o.happened.iter().any(|h| matches!(h, Happened::Failed(d, _) if d.fields.body == "For you")), "it's said");
        assert_eq!(o.draft(&id).map(|d| (d.mode, d.fields.body.as_str())), Some((Mode::Forward, "For you")));
        // Drafts goes on saying why, after a restart too; not once it's sent again.
        let dir = profile("still-not-sent");
        o.keep_in(&dir);
        assert!(o.keep_words(true));
        for again in [false, true] {
            let mut n = Outbox::open(Some(&dir));
            n.lists_none("a");
            n.take_up(|_| true);
            let back = n.kept().next().expect("back").id.clone();
            let says = |o: &Outbox| o.happened.iter().filter(|h| matches!(h, Happened::StillNotSent(d, w) if d.id == back && w == crate::words::FORWARD_WAITS)).count();
            assert_eq!((says(&n), not_sent(&n)), (1, 0), "said in Drafts, with no notice of its own");
            assert!(n.keep_words(true));
            let on_disk = |o: &Outbox| o.kept_now.windows(18).any(|w| w == b"Send it again in a");
            assert!(on_disk(&n), "and at the start after that");
            if again {
                n.send(&back, 500);
                assert!(n.keep_words(true));
                assert!(!on_disk(&n));
            }
        }
        let _gone = std::fs::remove_dir_all(&dir);
        // Sent again, it's asked for again.
        o.send(&id, 400);
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { mode: ComposeMode::Forward, .. })));
    }

    /// The subject, the From and the quote as the person changed them, and somebody hidden: the engine's
    /// late draft takes none of it back.
    #[test]
    fn what_the_person_changed_stays_when_the_draft_comes() {
        let mut c = Composer::new(None);
        let quote = "On Monday, Ben <ben@x.example> wrote:\n> Friday?\n> My number is 555.";
        let fields = Fields { to: vec!["ben@x.example".into()], subject: "Re: Lunch".into(), given_subject: "Re: Lunch".into(), quote: quote.into(), given_quote: quote.into(), given_people: [vec!["ben@x.example".into()], vec![], vec![]], ..Fields::default() };
        let d = c.outbox.begin("a", true, Mode::ReplyAll, Some(&Key::new("a", "t")), Some("m1".into()), fields);
        let id = d.id.clone();
        c.load(d);
        c.subject.replace_text("Dinner".to_owned());
        c.edited(Field::Subject);
        c.quote.replace_text("On Monday, Ben <ben@x.example> wrote:\n> Friday?".to_owned());
        c.edited(Field::Quote);
        c.pick(Field::Bcc, "Cat <cat@x.example>".into());
        c.draft.as_mut().expect("open").fields.from = "other@x.example".into();
        let mut o = listed("held", serde_json::Value::Null).draft;
        (o.id, o.mode, o.quote) = ("d9".into(), ComposeMode::ReplyAll, "On Monday, ben@x.example wrote:\n> Friday?\n> My number is 555.".into());
        (o.fields.to, o.fields.cc, o.fields.subject) = (vec!["ben@x.example".into()], vec!["cat@x.example".into()], "Re: Lunch".into());
        c.adopt(&id, &from_engine(o, None), &[], &[], false);
        let f = &c.draft.as_ref().expect("open").fields;
        assert_eq!((c.subject.text.as_str(), f.subject.as_str()), ("Dinner", "Dinner"));
        assert!(!c.quote.text.contains("555") && !f.quote.contains("555"), "{}", c.quote.text);
        assert_eq!(f.from, "other@x.example");
        assert_eq!((f.cc.len(), f.bcc.len()), (0, 1), "Cat stays hidden: {:?}", f.cc);
        assert!(c.dirty.is_some(), "and the engine is told");
    }

    /// Somebody taken off a reply, which is closed; another is begun, and the first opened again before
    /// its draft comes: they stay off.
    #[test]
    fn who_was_taken_off_stays_off_though_another_reply_was_begun() {
        let mut c = Composer::new(None);
        let people = |who: &[&str]| who.iter().map(|a| format!("{a}@x.example")).collect::<Vec<_>>();
        let mut begin = |c: &mut Composer, thread: &str, who: &[&str]| {
            let fields = Fields { to: people(who), given_people: [people(who), vec![], vec![]], ..Fields::default() };
            let d = c.outbox.begin("a", true, Mode::ReplyAll, Some(&Key::new("a", thread)), Some("m1".into()), fields);
            c.load(d.clone());
            d.id
        };
        let first = begin(&mut c, "t", &["ben", "cat"]);
        c.draft.as_mut().expect("open").fields.to.pop();
        c.body.replace_text("Only for Ben.".to_owned());
        c.close();
        begin(&mut c, "u", &["dan"]);
        c.close();
        let d = c.outbox.draft(&first).expect("kept").clone();
        c.load(d);
        let mut o = listed("held", serde_json::Value::Null).draft;
        (o.id, o.mode, o.fields.to) = ("d9".into(), ComposeMode::ReplyAll, people(&["ben", "cat"]));
        c.adopt(&first, &from_engine(o, None), &[], &[], false);
        assert_eq!(c.draft.as_ref().expect("open").fields.to, people(&["ben"]));
    }

    /// Closed or sent while the engine hasn't made its draft, and the app goes: its words are there at
    /// the next start.
    #[test]
    fn what_waits_for_its_draft_is_there_after_a_restart() {
        for sent in [false, true] {
            let dir = std::env::temp_dir().join(format!("aplos-waits-{}-{sent}", std::process::id()));
            let _old = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a profile");
            let mut o = Outbox::open(Some(&dir));
            let (id, ..) = quick(&mut o, Mode::Reply, "Half a thought");
            if sent {
                o.send(&id, 0);
            }
            o.tick(100);
            drop(o);
            let kept = std::fs::read_dir(&dir).expect("the profile").flatten().any(|f| std::fs::read_to_string(f.path()).is_ok_and(|t| t.contains("Half a thought")));
            assert!(kept, "sent {sent}");
            let _gone = std::fs::remove_dir_all(&dir);
        }
    }

    /// What the last run wrote down comes back whole: asked for with the id it had, its people as they
    /// were, and said if it was to be sent. Nothing is left to come back a second time.
    #[test]
    fn the_next_run_takes_up_what_the_last_one_left() {
        let begin = |o: &mut Outbox| o.take_queue().into_iter().find_map(|(c, a)| if let Command::BeginDraft { id, mode, parent, .. } = c { Some((id, mode, parent, a)) } else { None });
        for sent in [false, true] {
            let dir = std::env::temp_dir().join(format!("aplos-takes-{}-{sent}", std::process::id()));
            let _old = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a profile");
            let mut o = Outbox::open(Some(&dir));
            let fields = Fields { to: vec!["ben@x.example".into()], body: "Half a thought".into(), ..Fields::default() };
            let mut d = o.begin("a", true, Mode::Forward, Some(&Key::new("a", "t")), Some("m1".into()), fields);
            let first = begin(&mut o).expect("asked for").0;
            o.save(&mut d);
            // And one whose mail wasn't read out yet.
            let mut far = o.begin("a", true, Mode::Reply, Some(&Key::new("a", "u")), None, Fields { body: "For later".into(), ..Fields::default() });
            o.save(&mut far);
            if sent {
                o.send(&d.id, 0);
            }
            assert!(o.keep_words(true));
            drop(o);

            let mut o = Outbox::open(Some(&dir));
            assert_eq!(o.take_up(|a| a == "a"), (false, true), "its drafts aren't listed yet");
            o.lists_none("a");
            assert_eq!(o.take_up(|_| false), (false, true), "its account isn't here yet");
            assert_eq!(o.take_up(|a| a == "a"), (true, false));
            let (id, mode, parent, ask) = begin(&mut o).expect("asked for again");
            assert_eq!((id, mode, parent.as_deref()), (first, ComposeMode::Forward, Some("m1")));
            assert_eq!(not_sent(&o), 0, "whether it went isn't known yet");
            assert!(o.outgoing.is_empty(), "nothing goes by itself");
            let mail = o.waiting_for_mail();
            assert!(matches!(mail.as_slice(), [(_, Mode::Reply, k)] if k.id == "u"), "{mail:?}");
            // The engine's draft of it: with its files and its text, and the people as they were.
            let mut made = listed("held", serde_json::Value::Null).draft;
            (made.id, made.mode, made.quote) = ("e1".into(), ComposeMode::Forward, "The original.".into());
            (made.fields.to, made.fields.subject, made.fields.body) = (vec![], "Fwd: Lunch".into(), String::new());
            made.attachments = vec![file("notes", inbox_api::AttachState::Ready)];
            // The service made it as the app went, and has listed it, with nothing written in it.
            o.drafts.insert(0, from_engine(made.clone(), None));
            o.answer(ask, Ok(Answer::Draft(made.clone())), 200);
            assert_eq!(o.drafts.iter().filter(|d| d.id == "e1").count(), 1, "one, not two");
            assert_eq!(not_sent(&o), usize::from(sent));
            let back = o.draft("e1").expect("a draft again").clone();
            let f = &back.fields;
            assert_eq!((f.body.as_str(), f.to.as_slice(), f.quote.as_str()), ("Half a thought", ["ben@x.example".to_owned()].as_slice(), "The original."));
            assert_eq!(names(Some(&back)), ["notes.pdf"]);
            // Saved there: only the other is left to keep.
            let (save, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SaveDraftParts { .. })).expect("saved");
            let Command::SaveDraftParts { fields, .. } = save else { unreachable!() };
            assert!(o.keep_words(false));
            let on_disk = || std::fs::read_to_string(dir.join(KEPT_FILE)).unwrap_or_default();
            assert!(on_disk().contains("Half a thought"), "until the engine has it");
            (made.fields, made.revision) = (fields, 3);
            o.answer(ask, Ok(Answer::Draft(made)), 300);
            assert!(o.keep_words(false));
            assert!(!on_disk().contains("Half a thought") && on_disk().contains("For later"));
            let _gone = std::fs::remove_dir_all(&dir);
        }
    }

    /// Words of a draft the engine has, typed while it didn't answer: they're put into it, unless it was
    /// written elsewhere since; then they're a draft of their own.
    #[test]
    fn words_a_save_never_brought_there_are_put_back() {
        for elsewhere in [false, true] {
            let dir = std::env::temp_dir().join(format!("aplos-put-back-{}-{elsewhere}", std::process::id()));
            let _old = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a profile");
            let mut o = Outbox::open(Some(&dir));
            o.has_draft("e1");
            let mut d = o.draft("e1").expect("one").clone();
            d.fields.body = "The last words".into();
            o.save(&mut d);
            o.tick(0);
            assert!(!dir.join(KEPT_FILE).exists(), "an ordinary save writes nothing down");
            o.tick(UNANSWERED_MS);
            assert!(dir.join(KEPT_FILE).exists());
            drop(o);
            let mut o = Outbox::open(Some(&dir));
            assert_eq!(o.take_up(|_| true), (false, true), "not listed yet");
            o.has_draft("e1");
            let account = o.draft("e1").expect("one").account.clone();
            o.lists.insert(account, HashSet::from(["e1".to_owned()]));
            if elsewhere {
                let x = o.drafts.iter_mut().find(|x| x.id == "e1").expect("listed");
                (x.fields.body, x.revision) = ("From the phone".into(), d.revision + 2);
            }
            assert_eq!(o.take_up(|_| true), (true, false), "the app shows it and sends it on");
            let bodies: Vec<&str> = o.drafts.iter().map(|d| d.fields.body.as_str()).collect();
            assert_eq!(bodies, if elsewhere { vec!["From the phone", "The last words"] } else { vec!["The last words"] });
            let _gone = std::fs::remove_dir_all(&dir);
        }
    }

    /// A profile of its own, empty.
    fn profile(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aplos-restart-{}-{name}", std::process::id()));
        let _old = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a profile");
        dir
    }
    fn takes_up(o: &mut Outbox) -> bool {
        o.take_up(|_| true).1
    }
    /// The app closed with `words` typed in a draft the engine has (at revision 3), its save on its way;
    /// `more` typed after it.
    fn closed_with(dir: &Path, words: &str, more: Option<&str>, send: bool, change: impl Fn(&mut Draft)) {
        let mut o = Outbox::open(Some(dir));
        o.has_draft("e1");
        let mut d = o.draft("e1").expect("one").clone();
        d.revision = 3;
        o.drafts[0].revision = 3;
        d.fields = Fields { to: vec!["ben@x.example".into()], body: words.into(), ..Fields::default() };
        change(&mut d);
        (o.drafts[0].mode, o.drafts[0].parent) = (d.mode, d.parent.clone());
        o.save(&mut d);
        if let Some(more) = more {
            d.fields.body = more.into();
            o.save(&mut d);
        }
        if send {
            o.send("e1", 0);
        }
        assert!(o.keep_words(true));
    }
    /// The next start, the account's drafts listed: `there`.
    fn next_start(dir: &Path, there: Option<inbox_api::Draft>) -> Outbox {
        let mut o = Outbox::open(Some(dir));
        o.sync_accounts(["a".to_owned()].into_iter());
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::ListDrafts(_))).expect("asks for the drafts");
        o.answer(ask, Ok(Answer::DraftIds(there.iter().map(|d| d.id.clone()).collect())), 0);
        if let Some(d) = there {
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::GetDraft(_))).expect("reads it");
            o.answer(ask, Ok(Answer::Draft(d)), 0);
        }
        o
    }
    fn engines(id: &str, revision: i64, body: &str) -> inbox_api::Draft {
        let mut d = listed("held", serde_json::Value::Null).draft;
        (d.id, d.revision, d.from) = (id.into(), revision, None);
        (d.fields.to, d.fields.subject, d.fields.body) = (vec!["ben@x.example".into()], String::new(), body.into());
        d
    }
    fn not_sent(o: &Outbox) -> usize {
        o.happened.iter().filter(|h| matches!(h, Happened::Failed(..))).count()
    }

    /// Send, the service away, the app closed; the service saves it, and the person sends it from their
    /// phone. It isn't a draft again here, and never "couldn't be sent". Words the account never had are.
    #[test]
    fn one_sent_from_another_device_does_not_come_back_as_a_draft() {
        for (more, send) in [(None, true), (None, false), (Some("All of it, and more"), true)] {
            let dir = profile(&format!("elsewhere-{}-{send}", more.is_some()));
            closed_with(&dir, "All of it", more, send, |_| {});
            let mut o = next_start(&dir, None);
            takes_up(&mut o);
            let q = o.take_queue();
            assert!(!q.iter().any(|(c, _)| matches!(c, Command::BeginDraft { .. })), "it's asked for by its own id first");
            assert_eq!(not_sent(&o), 0, "nothing is known yet");
            let (_, ask) = q.into_iter().find(|(c, _)| matches!(c, Command::PutDraft { id, .. } if id == "e1")).expect("asked for by its own id");
            let mut gone = engines("e1", 4, "All of it");
            gone.server = inbox_api::DraftServer::SentElsewhere;
            gone.other_version = more.is_none().then(|| "m9".into());
            o.answer(ask, Ok(Answer::Draft(gone)), 100);
            assert_eq!(not_sent(&o), 0);
            assert!(o.draft("e1").is_none());
            assert_eq!(o.kept().map(|d| d.fields.body.as_str()).collect::<Vec<_>>(), more.into_iter().collect::<Vec<_>>());
            assert_eq!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { .. })), more.is_some());
            assert!(o.happened.iter().any(|h| matches!(h, Happened::Note(w) if w.contains("sent from another device"))));
            let _gone = std::fs::remove_dir_all(&dir);
        }
        // Not sent, only gone there: it's the draft again, and says it didn't go.
        let dir = profile("deleted");
        closed_with(&dir, "All of it", None, true, |_| {});
        let mut o = next_start(&dir, None);
        takes_up(&mut o);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::PutDraft { id, .. } if id == "e1")).expect("asked for by its own id");
        o.answer(ask, Ok(Answer::Draft(engines("e1", 3, "All of it"))), 100);
        assert_eq!((o.kept().count(), not_sent(&o)), (1, 1));
        let _gone = std::fs::remove_dir_all(&dir);
    }

    /// A send the service lists at the start, of the draft "e1", saying `body`.
    fn sends(o: &mut Outbox, state: &str, body: &str) {
        let mut s = listed(state, serde_json::Value::Null);
        s.draft = engines("e1", 4, body);
        o.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![s])), 50);
    }

    /// Sent, taken back, written on, and the app closed; the older words went from the phone. What was written
    /// after that is a draft: a send that was taken back proves nothing. One that went with these very words
    /// does.
    #[test]
    fn a_send_taken_back_does_not_say_that_the_words_went() {
        for (state, body, kept) in [("canceled", "The words", 1), ("rejected", "The words", 1), ("accepted", "Older words", 1), ("accepted", "The words", 0)] {
            let dir = profile(&format!("taken-back-{state}-{}", body.len()));
            closed_with(&dir, "The words", None, false, |_| {});
            let mut o = next_start(&dir, None);
            sends(&mut o, state, body);
            o.happened.clear();
            takes_up(&mut o);
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::PutDraft { .. })).expect("asked for by its own id");
            let mut gone = engines("e1", 3, "The words");
            gone.server = inbox_api::DraftServer::SentElsewhere;
            o.answer(ask, Ok(Answer::Draft(gone)), 100);
            assert_eq!(o.kept().filter(|d| d.fields.body == "The words").count(), kept, "{state} {body}");
            let says: Vec<_> = o.happened.iter().filter_map(|h| if let Happened::Note(w) = h { Some(w.contains("another device")) } else { None }).collect();
            // From here it went, or the words are in Drafts: where it went from is said only where it's known.
            assert_eq!(says, match (state, kept) { ("accepted", 1) => vec![false], ("accepted", _) => vec![], _ => vec![true] }, "{state} {body}");
            let _gone = std::fs::remove_dir_all(&dir);
        }
    }

    /// Two drafts after a restart, and the one from here has a file the engine had and one it didn't: each is
    /// attached as itself, whatever this run has numbered already.
    #[test]
    fn the_files_of_a_draft_of_its_own_are_its_own() {
        let dir = profile("own-files");
        let photo = dir.join("photo.jpg");
        std::fs::write(&photo, "a photo").expect("a file");
        closed_with(&dir, "The words", None, false, |d| {
            d.fields.attachments.push(attached(Source::File(dir.join("contract.pdf")), "contract.pdf", 9));
            d.fields.attachments.push(Attached { engine: None, token: Some(1), ..attached(Source::File(photo.clone()), "photo.jpg", 7) });
        });
        let mut o = next_start(&dir, Some(engines("e1", 6, "Written on the phone")));
        takes_up(&mut o);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::BeginDraft { .. })).expect("a draft of its own");
        o.answer(ask, Ok(Answer::Draft(engines("e2", 1, ""))), 100);
        assert_eq!(names(o.draft("e2")), ["contract.pdf", "photo.jpg"]);
        let mut asked: Vec<(u64, String)> = o.file_ops.iter().map(|(_, op)| op).chain(std::iter::empty()).filter_map(|op| match op {
            FileOp::Copy { token, file } => Some((*token, file.clone())),
            FileOp::Path { token, name, .. } => Some((*token, name.clone())),
            _ => None,
        }).collect();
        for (c, _) in o.take_queue() {
            match c {
                Command::AttachCopy { file, .. } => asked.push((0, file)),
                Command::AttachFile { name, .. } => asked.push((0, name)),
                _ => {}
            }
        }
        let mut what: Vec<_> = asked.iter().map(|(_, w)| w.as_str()).collect();
        what.sort_unstable();
        assert_eq!(what, ["e-contract.pdf", "photo.jpg"], "{asked:?}");
        let _gone = std::fs::remove_dir_all(&dir);
    }

    /// Closed while the draft was being begun; it was sent from elsewhere, and the service kept these very words
    /// as a draft of its own already: there is that one, not two.
    #[test]
    fn words_that_stand_in_a_draft_make_no_second_one() {
        let dir = profile("stands-in");
        let mut o = Outbox::open(Some(&dir));
        let (id, ..) = quick(&mut o, Mode::Reply, "Half a thought");
        o.send(&id, 0);
        assert!(o.keep_words(true));
        let mut there = engines("k1", 1, "Half a thought");
        (there.fields.subject, there.quote) = ("Re: Lunch".into(), "On Monday, Ben wrote:\n> Friday?".into());
        (there.mode, there.fields.body) = (ComposeMode::Reply, format!("Half a thought\n\n{}", there.quote));
        drop(o);
        let mut o = next_start(&dir, Some(there));
        takes_up(&mut o);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::BeginDraft { .. })).expect("asked for");
        let mut gone = engines("e1", 1, "");
        gone.server = inbox_api::DraftServer::SentElsewhere;
        o.answer(ask, Ok(Answer::Draft(gone)), 100);
        assert_eq!(o.kept().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["k1"]);
        assert_eq!(not_sent(&o), 0, "it went");
        assert!(!o.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { .. })));
        assert!(o.happened.iter().any(|h| matches!(h, Happened::Note(w) if w.contains("in Drafts"))), "and it's said");
        let _gone = std::fs::remove_dir_all(&dir);
    }

    /// All of it was on the account when it went from the phone, whether nothing was being saved but a file,
    /// or the save had come through before: at the same revision or a later one, it's no second draft. With a
    /// file missing from what went it is, and that is said.
    #[test]
    fn a_message_that_went_whole_is_no_second_draft() {
        let file = |name: &str| file(name.trim_end_matches(".pdf"), inbox_api::AttachState::Ready);
        for (revision, sent, kept) in [(3, vec!["contract.pdf", "photo.pdf"], 0), (5, vec!["contract.pdf", "photo.pdf"], 0), (5, vec!["contract.pdf"], 1)] {
            let dir = profile(&format!("whole-{revision}-{}", sent.len()));
            let photo = dir.join("photo.pdf");
            std::fs::write(&photo, "a photo").expect("a file");
            closed_with(&dir, "The words", None, true, |d| {
                (d.mode, d.parent) = (Mode::Reply, Some("m1".into()));
                d.fields.attachments.push(attached(Source::File(dir.join("contract.pdf")), "contract.pdf", 9));
                d.fields.attachments.push(Attached { engine: None, token: Some(1), ..attached(Source::File(photo.clone()), "photo.pdf", 7) });
            });
            let mut o = next_start(&dir, None);
            takes_up(&mut o);
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::PutDraft { .. })).expect("asked for by its own id");
            let mut gone = engines("e1", revision, "The words");
            (gone.server, gone.other_version, gone.attachments) = (inbox_api::DraftServer::SentElsewhere, Some("m9".into()), sent.iter().map(|n| file(n)).collect());
            o.answer(ask, Ok(Answer::Draft(gone)), 100);
            assert_eq!(o.kept().count(), kept, "{revision} {sent:?}");
            let says: Vec<_> = o.happened.iter().filter_map(|h| if let Happened::Note(w) = h { Some(w.contains("in Drafts")) } else { None }).collect();
            assert_eq!((says, not_sent(&o)), (vec![kept == 1], 0), "{revision} {sent:?}");
            assert!(o.kept().next().is_none_or(|d| d.mode == Mode::Reply && !o.untold.contains_key(&d.id)), "and it's the reply it was, with nothing said of two drafts");
            let _gone = std::fs::remove_dir_all(&dir);
        }
    }

    /// The service found the draft sent from elsewhere and kept nothing of it. Only what it had confirmed last
    /// went; what was typed since, a save it hasn't answered, words it had once and a file on its way stay.
    #[test]
    fn only_what_the_engine_confirmed_last_went() {
        for (way, stays) in [("as it was", false), ("being saved", true), ("the save was refused", true), ("as it was once", true), ("a file on its way", true)] {
            let mut o = Outbox::open(None);
            o.has_draft("e1");
            let mut d = o.draft("e1").expect("one").clone();
            let mut say = |o: &mut Outbox, words: &str, answered: Option<bool>| {
                d.fields = Fields { to: vec!["ben@x.example".into()], body: words.into(), ..Fields::default() };
                o.save(&mut d);
                let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SaveDraftParts { .. })).expect("saved");
                match answered {
                    Some(true) => o.answer(ask, Ok(Answer::Draft(engines("e1", 5, words))), 10),
                    Some(false) => o.answer(ask, Err(Fault::Storage), 10),
                    None => {}
                }
            };
            say(&mut o, "First.", Some(true));
            say(&mut o, "First. Second.", Some(true));
            match way {
                "being saved" => say(&mut o, "First. Second. Third.", None),
                "the save was refused" => say(&mut o, "First. Second. Third.", Some(false)),
                _ => {}
            }
            let mut now = o.draft("e1").expect("here").clone();
            match way {
                "as it was once" => now.fields.body = "First.".into(),
                "a file on its way" => now.fields.attachments.push(Attached { engine: None, token: Some(1), ..attached(Source::File("photo.jpg".into()), "photo.jpg", 7) }),
                _ => {}
            }
            let words = now.fields.body.clone();
            let kept = o.ended_elsewhere(now, None);
            assert_eq!(kept.map(|d| d.fields.body), stays.then_some(words), "{way}");
        }
    }

    /// Given to another server, a draft that may have gone already says so with it.
    #[test]
    fn a_draft_that_may_have_gone_says_so_to_another_server() {
        for went in [false, true] {
            let mut o = Outbox::open(None);
            o.has_draft("e1");
            o.find_mut("e1").expect("one").went = went;
            let mut d = o.draft("e1").expect("one").clone();
            d.fields = Fields { to: vec!["ben@x.example".into()], body: "Only here".into(), ..Fields::default() };
            o.save(&mut d);
            o.take_queue();
            o.saving.clear();
            o.carry.insert("e1".into());
            o.queue_save("e1");
            assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::PutDraft { went: said, .. } if *said == went)), "{went}");
        }
    }

    /// Edit on a message that may have gone already: the draft it becomes says so, and Send asks again.
    #[test]
    fn a_message_edited_after_the_question_is_asked_about_again() {
        let mut o = Outbox::open(None);
        o.adopt(&listed("rejected", serde_json::json!({ "MaybeSentElsewhere": { "entry": null } })), 60_000);
        let id = o.outgoing.iter().find(|x| x.state == SendState::Maybe).expect("asked about").id;
        assert!(o.undo_send(id, 60_000).expect("a draft again").went);
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { went: true, .. })));
    }

    /// What stays here of a draft sent from elsewhere says so for as long as it stands: kept by the engine or
    /// begun anew from here, over a restart before the engine has it, and heard of while it's open.
    #[test]
    fn what_stays_of_a_draft_sent_elsewhere_goes_on_saying_so() {
        let ended = |kept: Option<String>| {
            let mut o = Outbox::open(None);
            o.has_draft("e1");
            let mut d = o.draft("e1").expect("one").clone();
            d.fields = Fields { to: vec!["ben@x.example".into()], body: "Only here".into(), ..Fields::default() };
            assert!(!d.went);
            let back = o.ended_elsewhere(d, kept).expect("it stays");
            (o, back)
        };
        let (o, back) = ended(Some("k1".into()));
        assert!(back.went && o.draft("k1").is_some_and(|d| d.went));
        let (mut o, back) = ended(None);
        assert!(back.went && o.waiting_rows().iter().all(|r| r.went));
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { went: true, .. })), "the engine is told");
        let read: Draft = serde_json::from_str(&serde_json::to_string(&back).expect("json")).expect("read");
        let mut next = Outbox::open(None);
        next.bring_back(read, None);
        assert!(next.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { went: true, .. })), "nor is it lost with a restart");

        // The sent message can't be read, or doesn't say who was in Bcc.
        let mut o = Outbox::open(None);
        o.has_draft("e1");
        o.draft_changed(inbox_api::DraftChange { id: "e1".into(), account: "a".into(), server: inbox_api::DraftServer::DeletedElsewhere, other: None });
        assert!(!o.draft("e1").expect("one").went, "only deleted");
        assert!(o.draft_changed(inbox_api::DraftChange { id: "e1".into(), account: "a".into(), server: inbox_api::DraftServer::DeletedElsewhere, other: Some("m9".into()) }));
        let d = o.draft("e1").expect("one");
        assert!(d.went);
        assert_eq!(may_have_gone(d), crate::words::MAY_HAVE_GONE);
    }

    /// A file put on a draft whose words the account has, or a save of just those still on its way, as the draft
    /// is found sent: the words alone say that nothing is new, and the file would be gone.
    #[test]
    fn a_file_on_its_way_keeps_a_draft_the_account_has() {
        for way in ["nothing", "a file here", "a file asked for", "a save"] {
            let mut o = Outbox::open(None);
            o.has_draft("e1");
            let mut d = o.draft("e1").expect("one").clone();
            d.fields = Fields { to: vec!["ben@x.example".into()], body: "The words".into(), ..Fields::default() };
            let revision = d.revision;
            note_server(&mut d, &inbox_api::DraftServer::Saved { revision, at_ms: 1 });
            assert!(!own_words(&d), "the account has them");
            match way {
                "a file here" => d.fields.attachments.push(Attached { engine: None, token: Some(1), ..attached(Source::File("photo.jpg".into()), "photo.jpg", 7) }),
                "a file asked for" => o.file_ops.push(("e1".into(), FileOp::Path { token: 1, path: "photo.jpg".into(), name: "photo.jpg".into(), mime: "image/jpeg".into() })),
                "a save" => {
                    o.saving.insert("e1".into());
                }
                _ => {}
            }
            assert_eq!(o.ended_elsewhere(d, None).is_some(), way != "nothing", "{way}");
        }
    }

    /// The service says that the draft it was asked to begin again went out already: the words here were
    /// never in it, and begin one of their own.
    #[test]
    fn words_begun_again_for_a_message_that_went_begin_anew() {
        let mut o = Outbox::open(None);
        let (id, ask, mut made) = quick(&mut o, Mode::Reply, "Half a thought");
        made.server = inbox_api::DraftServer::SentElsewhere;
        o.answer(ask, Ok(Answer::Draft(made)), 100);
        assert_eq!(o.draft(&id).map(|d| d.fields.body.as_str()), Some("Half a thought"));
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { id: Some(id), .. } if *id != begin_id("pending-1"))));
    }

    /// Closed while the service was making the draft; it made it, and somebody wrote in it on their phone,
    /// before the next start. Those newer words stay as they are, and the ones left here stand beside them,
    /// as the reply they are.
    #[test]
    fn a_draft_written_in_elsewhere_is_never_written_over() {
        for listed in [false, true] {
            let dir = profile(&format!("edited-{listed}"));
            let mut o = Outbox::open(Some(&dir));
            quick(&mut o, Mode::Reply, "Half a thought");
            assert!(o.keep_words(true));
            drop(o);
            let made = |body: &str, revision| {
                let mut d = engines("e1", revision, body);
                d.mode = ComposeMode::Reply;
                d
            };
            let mut o = next_start(&dir, listed.then(|| made("Written on the phone", 4)));
            takes_up(&mut o);
            let begun = |o: &mut Outbox| o.take_queue().into_iter().find_map(|(c, a)| if let Command::BeginDraft { id, mode, parent, .. } = c { Some((id, mode, parent, a)) } else { None }).expect("asked for");
            let (first, .., ask) = begun(&mut o);
            o.answer(ask, Ok(Answer::Draft(made("Written on the phone", 4))), 100);
            let (second, mode, parent, ask) = begun(&mut o);
            assert_ne!(first, second);
            assert_eq!((mode, parent.as_deref()), (ComposeMode::Reply, Some("m1")));
            let mut own = made("", 1);
            own.id = "e2".into();
            o.answer(ask, Ok(Answer::Draft(own)), 200);
            let mut bodies: Vec<_> = o.kept().map(|d| (d.id.as_str(), d.fields.body.as_str())).collect();
            bodies.sort_unstable();
            assert_eq!(bodies, [("e1", "Written on the phone"), ("e2", "Half a thought")], "listed {listed}");
            assert!(!o.take_queue().iter().any(|(c, _)| matches!(c, Command::SaveDraftParts { id, .. } if id == "e1")));
            assert!(o.tell("e2").is_some(), "and it's said");
            let _gone = std::fs::remove_dir_all(&dir);
        }
    }

    /// Words put under a reply by hand while its original wasn't here are theirs, not the engine's to replace.
    #[test]
    fn a_quote_typed_by_hand_is_kept() {
        let mut c = Composer::new(None);
        let d = c.outbox.begin("a", true, Mode::Reply, Some(&Key::new("a", "t")), Some("m1".into()), Fields { to: vec!["ben@x.example".into()], ..Fields::default() });
        let id = d.id.clone();
        c.load(d);
        c.quote.replace_text("> Only this line of yours".to_owned());
        c.edited(Field::Quote);
        let mut o = engines("d9", 1, "");
        (o.mode, o.quote) = (ComposeMode::Reply, "On Monday, ben@x.example wrote:\n> All of it".into());
        c.adopt(&id, &from_engine(o, None), &[], &[], false);
        assert_eq!(c.quote.text, "> Only this line of yours");
    }

    /// The service took the save that was on its way as the app closed: that is no other device's version,
    /// and there is one draft, with the last words.
    #[test]
    fn its_own_late_save_makes_no_second_draft() {
        let dir = profile("own-save");
        closed_with(&dir, "The first words", Some("The last words"), false, |_| {});
        let mut o = next_start(&dir, Some(engines("e1", 4, "The first words")));
        takes_up(&mut o);
        assert_eq!(o.kept().map(|d| (d.id.as_str(), d.fields.body.as_str())).collect::<Vec<_>>(), [("e1", "The last words")]);
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::SaveDraftParts { id, fields, .. } if id == "e1" && fields.body == "The last words")));
        // Not listed yet, however long that takes: it waits.
        let mut o = Outbox::open(Some(&dir));
        assert!(takes_up(&mut o));
        assert_eq!(o.kept().count(), 0);
        let _gone = std::fs::remove_dir_all(&dir);
    }

    /// Only the From changed, or a file added that hadn't been taken yet: that comes back too, and a file
    /// that can't is named.
    #[test]
    fn a_chosen_from_and_files_on_their_way_come_back() {
        let dir = profile("from");
        closed_with(&dir, "The words", None, false, |d| d.fields.from = "other@x.example".into());
        let mut o = next_start(&dir, Some(engines("e1", 3, "The words")));
        takes_up(&mut o);
        assert_eq!(o.draft("e1").map(|d| d.fields.from.as_str()), Some("other@x.example"));
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::SaveDraftParts { from: Some(f), .. } if f == "other@x.example")));

        let dir = profile("files");
        let here = dir.join("plan.txt");
        std::fs::write(&here, "the plan").expect("a file");
        closed_with(&dir, "The words", None, false, |d| {
            for (n, path) in [here.clone(), dir.join("moved.txt")].into_iter().enumerate() {
                let name = path.file_name().expect("a name").to_string_lossy().into_owned();
                d.fields.attachments.push(Attached { engine: None, token: Some(n as u64 + 1), ..attached(Source::File(path), &name, 8) });
            }
        });
        let mut o = next_start(&dir, Some(engines("e1", 3, "The words")));
        takes_up(&mut o);
        assert_eq!(names(o.draft("e1")), ["plan.txt"]);
        assert!(o.file_ops.iter().any(|(d, op)| d == "e1" && matches!(op, FileOp::Path { name, .. } if name == "plan.txt")), "it's attached again");
        assert!(o.tell("e1").is_some_and(|w| w.contains("moved.txt")), "and the other is named");
        let _gone = std::fs::remove_dir_all(&dir);
    }

    /// After a crash the last words are asked for with the id they had, so the service's empty draft of them
    /// isn't left beside them.
    #[test]
    fn a_crashs_words_begin_as_they_had() {
        let dir = profile("crash");
        let mut o = Outbox::open(Some(&dir));
        let (id, ..) = quick(&mut o, Mode::Reply, "Half");
        assert!(o.keep_words(true));
        let crashed = o.draft(&id).expect("open").clone();
        drop(o);
        let mut o = Outbox::open(Some(&dir));
        let mut last = crashed;
        last.fields.body = "Half a thought".into();
        o.crash_left(last);
        o.lists_none("a");
        assert_eq!(o.take_crashed(), None, "not yet");
        assert_eq!(o.take_up(|_| true), (true, false), "nothing else is left of it");
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { id: Some(b), .. } if *b == begin_id(&id))));
        assert_eq!(o.kept().map(|d| (d.id.clone(), d.fields.body.clone())).collect::<Vec<_>>(), [(o.crashed.clone().expect("its id now"), "Half a thought".to_owned())]);
        assert!(o.take_crashed().is_some() && o.take_crashed().is_none(), "opened once");
        let _gone = std::fs::remove_dir_all(&dir);
        // Of a draft the engine had, and that was written in elsewhere since: both stay.
        let dir = profile("crash-edited");
        closed_with(&dir, "Before the crash", None, false, |_| {});
        let mut last = Outbox::open(Some(&dir)).kept[0].draft.clone();
        last.fields.body = "As the app crashed".into();
        let mut o = next_start(&dir, Some(engines("e1", 6, "Written on the phone")));
        o.crash_left(last);
        takes_up(&mut o);
        let mut bodies: Vec<_> = o.kept().map(|d| d.fields.body.as_str()).collect();
        bodies.sort_unstable();
        assert_eq!(bodies, ["As the app crashed", "Written on the phone"]);
        let _gone = std::fs::remove_dir_all(&dir);
    }

    /// Unanswered saves are written down in time though nothing else wakes the app, and once.
    #[test]
    fn a_save_without_an_answer_wakes_the_app_to_write_it_down() {
        let mut o = Outbox::open(None);
        o.has_draft("e1");
        let mut d = o.draft("e1").expect("one").clone();
        d.fields.body = "Words".into();
        o.save(&mut d);
        o.tick(1_000);
        assert_eq!(o.next_due_ms(), Some(1_000 + UNANSWERED_MS));
        o.tick(1_000 + UNANSWERED_MS);
        assert_eq!(o.next_due_ms(), None);
    }

    /// The only person taken out of To while the engine makes the draft: nobody else on the mail takes
    /// their place, and neither does oneself.
    #[test]
    fn who_was_taken_out_of_to_is_replaced_by_nobody() {
        for (own, hidden) in [(vec![], false), (vec!["me@x.example".to_owned()], false), (vec!["me@x.example".to_owned()], true)] {
            let mut c = Composer::new(None);
            let ben = vec!["ben@x.example".to_owned()];
            let fields = Fields { to: ben.clone(), given_people: [ben.clone(), vec![], vec![]], ..Fields::default() };
            let d = c.outbox.begin("a", true, Mode::Reply, Some(&Key::new("a", "t")), Some("m1".into()), fields);
            let id = d.id.clone();
            c.load(d);
            if hidden {
                c.pick(Field::Bcc, "ben@x.example".into());
            } else {
                c.draft.as_mut().expect("open").fields.to.clear();
            }
            let mut o = listed("held", serde_json::Value::Null).draft;
            (o.id, o.mode, o.fields.to) = ("d9".into(), ComposeMode::Reply, ben);
            c.adopt(&id, &from_engine(o, None), &own, &["me@x.example".into(), "dana@x.example".into()], false);
            assert_eq!(c.draft.as_ref().expect("open").fields.to, Vec::<String>::new());
        }
    }

    /// Send now, and the service gone before it answered: it may have taken it, so nothing is said until
    /// it's known.
    #[test]
    fn send_now_says_nothing_it_does_not_know() {
        for took in [true, false] {
            let mut o = Outbox::open(None);
            o.comes_back = true;
            let mut s = listed("scheduled", serde_json::Value::Null);
            (s.scheduled_ms, s.due_ms) = (Some(90_000_000), 90_000_000);
            o.adopt(&s, 0);
            let id = o.outgoing[0].id;
            o.send_now(id, 1_000);
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::Reschedule { .. })).expect("asked");
            let still = |o: &Outbox| o.happened.iter().any(|h| matches!(h, Happened::Note(w) if w == crate::words::STILL_SCHEDULED));
            o.answer(ask, Err(Fault::Closed), 1_100);
            assert!(!still(&o), "not known yet");
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::Outgoing(_))).expect("asks how it stands");
            if took {
                (s.state, s.scheduled_ms, s.due_ms) = ("held".into(), None, 11_500);
            }
            o.answer(ask, Ok(Answer::Submission(s)), 2_000);
            assert_eq!(still(&o), !took);
            assert_eq!(matches!(o.outgoing[0].state, SendState::Scheduled { at_ms: 90_000_000 }), !took, "{:?}", o.outgoing[0].state);
        }
    }

    /// The engine can't make a draft at all: the message is in Drafts with its words, and says so.
    #[test]
    fn one_that_cannot_be_begun_stays_with_its_words() {
        let mut o = Outbox::open(None);
        let (id, ask, made) = quick(&mut o, Mode::New, "ok");
        o.send(&id, 0);
        o.answer(ask, Err(Fault::Storage), 100);
        assert!(o.outgoing.is_empty());
        assert_eq!(o.draft(&id).map(|d| d.fields.body.as_str()), Some("ok"));
        assert!(o.happened.iter().any(|h| matches!(h, Happened::Failed(d, _) if d.id == id)));
        // Send again asks for its draft again.
        o.send(&id, 200);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::BeginDraft { .. })).expect("asks again");
        o.answer(ask, Ok(Answer::Draft(made.clone())), 300);
        assert_eq!(saved_then_sent(&mut o, &made).1, "ok");
    }

    /// Closed, not sent, before the engine's draft: what was written is still in it.
    #[test]
    fn a_reply_closed_before_its_draft_came_keeps_its_words() {
        let mut o = Outbox::open(None);
        let (_, ask, made) = quick(&mut o, Mode::ReplyAll, "Half a thought");
        o.answer(ask, Ok(Answer::Draft(made)), 200);
        assert_eq!(o.draft("e1").map(|d| d.fields.body.as_str()), Some("Half a thought"));
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::SaveDraftParts { fields, .. } if fields.body == "Half a thought")), "and is saved there");
    }

    /// Someone taken off a Reply all, or moved to Bcc, before the engine's draft came: they came back.
    #[test]
    fn who_was_taken_off_stays_off_when_the_draft_comes() {
        for bcc in [false, true] {
            let mut c = Composer::new(None);
            let mut d = draft("pending-1", Mode::ReplyAll);
            d.engine = true;
            let (ben, cat) = ("ben@x.example".to_owned(), "Cat Fox <cat@x.example>".to_owned());
            d.fields.to = vec![ben.clone()];
            d.fields.bcc = if bcc { vec![cat.clone()] } else { vec![] };
            d.fields.given_people = [vec![ben.clone(), cat], vec![], vec![]];
            c.draft = Some(d);
            let mut o = listed("held", serde_json::Value::Null).draft;
            (o.id, o.mode) = ("d9".into(), ComposeMode::ReplyAll);
            (o.fields.to, o.fields.cc) = (vec!["Ben Ode <ben@x.example>".into(), "cat@x.example".into()], vec!["dan@x.example".into()]);
            c.adopt("pending-1", &from_engine(o, None), &[], &[], false);
            let f = &c.draft.as_ref().expect("open").fields;
            assert_eq!(f.to.iter().map(|t| address_of(t)).collect::<Vec<_>>(), ["ben@x.example"]);
            assert_eq!(f.cc, ["dan@x.example"], "the engine's others still come");
            assert_eq!(f.bcc.len(), usize::from(bcc));
        }
    }

    /// Send pressed, and the service gone before it answered. Then it is back, and says what it has.
    fn lost(list: Vec<inbox_api::Outgoing>) -> Outbox {
        let mut o = Outbox::open(None);
        o.comes_back = true;
        let mut d = draft("d1", Mode::New);
        d.engine = true;
        o.drafts.push(d);
        o.send("d1", 0);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SendDraft { .. })).unwrap();
        o.answer(ask, Err(Fault::Closed), 200);
        let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::ListOutgoing(_))).unwrap();
        o.answer(ask, Ok(Answer::OutgoingList(list)), 300);
        o
    }

    /// Undo pressed while the service was gone, on a message whose answer went with it: taken back
    /// once the service says it has it, and never sent where it never got it.
    #[test]
    fn undo_counts_though_the_answer_to_send_was_lost() {
        let undone = |list: Vec<inbox_api::Outgoing>| {
            let mut o = Outbox::open(None);
            o.comes_back = true;
            let mut d = draft("d1", Mode::New);
            d.engine = true;
            o.drafts.push(d);
            let out = o.send("d1", 0).expect("on its way");
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SendDraft { .. })).unwrap();
            assert!(o.undo_send(out, 100).is_none(), "nobody can say yet");
            o.answer(ask, Err(Fault::Closed), 200);
            let (_, ask) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::ListOutgoing(_))).unwrap();
            o.answer(ask, Ok(Answer::OutgoingList(list)), 300);
            o
        };
        let mut o = undone(vec![listed("held", serde_json::Value::Null)]);
        let asked = o.take_queue();
        assert!(asked.iter().any(|(c, _)| matches!(c, Command::UndoSend(7))), "it is taken back");
        assert!(!asked.iter().any(|(c, _)| matches!(c, Command::SendDraft { .. })));
        let mut o = undone(vec![]);
        assert!(!o.take_queue().iter().any(|(c, _)| matches!(c, Command::SendDraft { .. })), "never sent after Undo");
        assert!(o.outgoing.is_empty() && o.drafts.iter().any(|d| d.id == "d1"));
        assert!(o.happened.iter().any(|h| matches!(h, Happened::Back(d) if d.id == "d1")), "the draft again");
    }

    /// Closed as it was sent, and refused after: the next launch lists it.
    #[test]
    fn a_message_refused_while_the_app_was_closed_is_said_at_the_next_launch() {
        let refused = || listed("rejected", serde_json::json!("MessageTooLarge"));
        let said = |o: &Outbox| o.happened.iter().filter(|h| matches!(h, Happened::Failed(d, why) if d.id == "d1" && !why.is_empty())).count();
        let look = |o: &mut Outbox, now: i64| {
            o.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![refused()])), now);
            o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::GetDraft(id) if id == "d1")).map(|(_, ask)| ask)
        };
        let mut o = Outbox::open(None);
        let ask = look(&mut o, 60_000).unwrap();
        o.answer(ask, Ok(Answer::Draft(refused().draft)), 60_000);
        assert_eq!(said(&o), 1);
        assert!(o.outgoing.is_empty() && o.drafts.iter().any(|d| d.id == "d1"));
        assert!(look(&mut o, 61_000).is_none(), "once in a run");
        // Changed since, or gone: the person has it in hand.
        let mut o = Outbox::open(None);
        let ask = look(&mut o, 60_000).unwrap();
        let mut changed = refused().draft;
        changed.fields.body = "Signed, and shorter.".into();
        o.answer(ask, Ok(Answer::Draft(changed)), 60_000);
        assert_eq!(said(&o), 0);
        let mut o = Outbox::open(None);
        let ask = look(&mut o, 60_000).unwrap();
        o.answer(ask, Err(Fault::Storage), 60_000);
        assert!(o.happened.is_empty() && o.drafts.is_empty(), "a draft that has gone never comes back");
        // Long ago: its row says so, and no notice does.
        let mut o = Outbox::open(None);
        let ask = look(&mut o, 2_000 + REFUSED_NEWS_MS).unwrap();
        o.answer(ask, Ok(Answer::Draft(refused().draft)), 2_000 + REFUSED_NEWS_MS);
        assert!(said(&o) == 0 && o.happened.iter().any(|h| matches!(h, Happened::StillNotSent(..))));
    }

    /// An invitation's answer: no draft comes back, and it's said once, now or at the next launch.
    #[test]
    fn a_refused_answer_is_said_as_an_answer() {
        let refused = |state: &str| {
            let mut x = listed(state, if state == "rejected" { serde_json::json!("RecipientRefused") } else { serde_json::Value::Null });
            x.draft.fields.subject = "Accepted: Choir on Sunday".into();
            x.draft.attachments = vec![serde_json::from_value(serde_json::json!({ "id": "f", "name": "reply.ics", "mime": "text/calendar; method=REPLY; charset=UTF-8", "size": 9, "blob": "b", "taken_ms": 1, "state": "Ready" })).unwrap()];
            x
        };
        let said = |o: &Outbox| o.happened.iter().filter(|h| matches!(h, Happened::AnswerRefused { eid: 7, subject, why } if subject == "Accepted: Choir on Sunday" && !why.is_empty())).count();
        // Refused with the app closed.
        let mut o = Outbox::open(None);
        for now in [60_000, 61_000] {
            o.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![refused("rejected")])), now);
        }
        assert_eq!(said(&o), 1);
        // Refused while it's followed.
        let mut o = Outbox::open(None);
        o.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![refused("submitting")])), 2_000);
        let out = o.outgoing[0].id;
        o.answer(Ask::Poll { out }, Ok(Answer::Submission(refused("rejected"))), 3_000);
        assert_eq!((said(&o), o.outgoing.len()), (1, 0));
        assert!(!o.take_queue().iter().any(|(c, _)| matches!(c, Command::GetDraft(_))) && o.drafts.is_empty(), "nothing is looked for in Drafts");
        assert_eq!(crate::words::answer_refused("Accepted: Choir on Sunday", "Why."), "Your answer to “Choir on Sunday” wasn't sent. Why.");
    }

    /// Pressed, and the app closed before the engine said how it went.
    #[test]
    fn an_answer_nobody_heard_about_is_said_at_the_next_start() {
        let dir = std::env::temp_dir().join(format!("inbox-asked-{}", inbox_core::time::since_epoch().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = Key::new("a", "t1");
        let press = |heard: bool| {
            let mut o = Outbox::open(Some(&dir));
            o.asked_before.clear();
            o.answer_asked(&key, "m1".into(), "Choir on Sunday".into(), 10_000);
            if heard {
                o.answer_heard("m1");
            }
        };
        let look = |sends: Vec<inbox_api::Outgoing>, now: i64| {
            let mut o = Outbox::open(Some(&dir));
            o.sync_accounts(["a".to_owned()].into_iter());
            for (_, ask) in o.take_queue().into_iter().filter(|(_, a)| matches!(a, Ask::Answers { .. })) {
                o.answer(ask, Ok(Answer::OutgoingList(sends.clone())), now);
            }
            o.happened.iter().filter(|h| matches!(h, Happened::AnswerLost { subject } if subject == "Choir on Sunday")).count()
        };
        let late = 10_000 + ANSWER_GIVEN_UP_MS;
        press(true);
        assert_eq!(look(vec![], late), 0, "its outcome was said then");
        press(false);
        assert_eq!(look(vec![], 20_000), 0, "the engine may still be at it");
        assert_eq!(look(vec![], late), 1);
        assert_eq!(look(vec![], late), 0, "said once");
        // It went after all.
        press(false);
        let mut sent = listed("accepted", serde_json::Value::Null);
        (sent.due_ms, sent.draft.thread) = (15_000, Some("t1".into()));
        sent.draft.attachments = vec![serde_json::from_value(serde_json::json!({ "id": "f", "name": "reply.ics", "mime": "text/calendar; method=REPLY; charset=UTF-8", "size": 9, "blob": "b", "taken_ms": 1, "state": "Ready" })).unwrap()];
        assert_eq!(look(vec![sent], late), 0);
        // Opened again at once: looked for again when the engine must have given up.
        press(false);
        let mut o = Outbox::open(Some(&dir));
        o.sync_accounts(["a".to_owned()].into_iter());
        let first = o.take_queue().into_iter().find(|(_, a)| matches!(a, Ask::Answers { .. })).unwrap().1;
        o.answer(first, Ok(Answer::OutgoingList(vec![])), 20_000);
        assert_eq!(o.next_due_ms(), Some(late));
        let _ = o.tick(late);
        let again = o.take_queue().into_iter().find(|(_, a)| matches!(a, Ask::Answers { .. })).unwrap().1;
        o.answer(again, Ok(Answer::OutgoingList(vec![])), late);
        assert!(matches!(o.happened.last(), Some(Happened::AnswerLost { .. })) && o.next_due_ms().is_none());
        let _gone = std::fs::remove_dir_all(&dir);
    }

    /// Each refusal is said once however often the app is opened, and its row in Drafts always.
    #[test]
    fn a_refusal_is_said_at_one_launch_only() {
        let dir = std::env::temp_dir().join(format!("inbox-refusals-{}", inbox_core::time::since_epoch().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let refused = |id: i64, draft: &str| {
            let mut x = listed("rejected", serde_json::json!("MessageTooLarge"));
            (x.id, x.draft.id) = (id, draft.into());
            x
        };
        // A launch: the notices, and the rows marked without one.
        let launch = |list: Vec<inbox_api::Outgoing>| {
            let mut o = Outbox::open(Some(&dir));
            o.answer(Ask::ListOut, Ok(Answer::OutgoingList(list.clone())), 60_000);
            for (c, ask) in o.take_queue() {
                if let Command::GetDraft(id) = c {
                    let d = list.iter().find(|x| x.draft.id == id).unwrap().draft.clone();
                    o.answer(ask, Ok(Answer::Draft(d)), 60_000);
                }
            }
            let count = |f: fn(&Happened) -> bool| o.happened.iter().filter(|h| f(h)).count();
            (count(|h| matches!(h, Happened::Failed(..))), count(|h| matches!(h, Happened::StillNotSent(..))))
        };
        assert_eq!(launch(vec![refused(7, "d1"), refused(8, "d2")]), (2, 0), "two at once are both said");
        assert_eq!(launch(vec![refused(7, "d1"), refused(8, "d2")]), (0, 2));
        // One is sent again as it was, and refused again.
        assert_eq!(launch(vec![refused(9, "d1"), refused(8, "d2")]), (1, 1));
        // One heard as it happened isn't said again after a restart.
        let mut o = Outbox::open(Some(&dir));
        o.adopt(&{ let mut x = refused(10, "d3"); x.state = "held".into(); x.failure = None; x }, 500);
        let out = o.outgoing[0].id;
        o.moved_to(out, &refused(10, "d3"), 2_000);
        o.answer(Ask::Recover { out }, Ok(Answer::Draft(refused(10, "d3").draft)), 2_000);
        assert_eq!(launch(vec![refused(10, "d3")]), (0, 1));
        let _gone = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refusal_the_window_did_not_hear_of_brings_the_words_back_and_never_says_sent() {
        let mut older = listed("accepted", serde_json::Value::Null);
        (older.id, older.draft.id) = (3, "another".into());
        let mut o = lost(vec![older, listed("rejected", serde_json::json!("MessageTooLarge"))]);
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::GetDraft(id) if id == "d1")));
        assert!(matches!(o.outgoing[0].state, SendState::Failed(_)));
        assert!(!o.happened.iter().any(|h| matches!(h, Happened::Gone(_))));
    }

    #[test]
    fn an_invitations_answer_is_told_apart_as_its_account_is_removed() {
        let mut o = Outbox::open(None);
        o.adopt(&listed("held", serde_json::Value::Null), 500);
        o.answers.insert(7, ("m1".into(), "Accepted"));
        let (sending, _) = o.take_sending("a", 600);
        assert_eq!(sending.iter().map(|s| (s.op, s.answer)).collect::<Vec<_>>(), [(Some(7), true)]);
    }

    #[test]
    fn a_password_that_cant_be_read_is_no_refused_one() {
        let said = failure_words(Some(&inbox_api::SendFailure::server(None, inbox_api::PASSWORD_UNREAD)));
        assert_eq!(said, crate::mail::dir::sentence(Fault::Credentials));
    }

    #[test]
    fn a_send_still_being_looked_for_is_said_only_once_it_isnt_found() {
        let mut o = Outbox::open(None);
        o.adopt(&listed("uncertain", serde_json::Value::Null), 60_000);
        assert_eq!(unclear(&o.happened), 0, "it is usually found within a second");
        let out = o.outgoing[0].id;
        o.moved_to(out, &listed("unconfirmed", serde_json::Value::Null), 61_000);
        assert_eq!(unclear(&o.happened), 1);
    }

    #[test]
    fn a_send_that_became_unclear_in_this_run_is_said_once() {
        let mut o = Outbox::open(None);
        o.adopt(&listed("held", serde_json::Value::Null), 500);
        let out = o.outgoing[0].id;
        o.moved_to(out, &listed("uncertain", serde_json::Value::Null), 2_000);
        o.moved_to(out, &listed("unconfirmed", serde_json::Value::Null), 3_000);
        assert_eq!(unclear(&o.happened), 1);
    }

    #[test]
    fn editing_one_that_may_have_gone_ends_it_so_it_never_comes_back() {
        let mut o = Outbox::open(None);
        o.adopt(&listed("rejected", serde_json::json!({ "MaybeSentElsewhere": { "entry": null } })), 60_000);
        let out = o.outgoing[0].id;
        assert!(o.undo_send(out, 61_000).is_some());
        assert!(o.outgoing.is_empty());
        assert!(o.queue.iter().any(|(c, _)| matches!(c, Command::DiscardHeldSend(7))));
    }

    use inbox_api::AttachState;

    fn attached(source: Source, name: &str, bytes: u64) -> Attached {
        Attached { name: name.into(), bytes, mime: "application/pdf".into(), source, modified_ms: None, engine: Some(EngineFile { id: format!("e-{name}"), state: AttachState::Ready, taken_ms: i64::MAX }), token: None }
    }
    /// From changed on a message with these files, and the engine began its new draft, putting
    /// `theirs` on it by itself.
    fn moved_with(files: Vec<Attached>, send: bool, theirs: serde_json::Value) -> (Outbox, Vec<(Command, Ask)>) {
        let mut o = Outbox::open(None);
        let mut d = draft("d1", Mode::New);
        d.fields.attachments = files;
        o.drafts.push(d.clone());
        let d = o.moved(d, "b", "me@b.example".into());
        if send {
            o.send(&d.id, 0);
        }
        o.take_queue();
        let mut begun = listed("held", serde_json::Value::Null).draft;
        (begun.id, begun.account) = ("d9".into(), "b".into());
        begun.attachments = serde_json::from_value(theirs).unwrap();
        o.answer(Ask::Begin { local: d.id }, Ok(Answer::Draft(begun)), 0);
        let queue = o.take_queue();
        (o, queue)
    }
    fn list_shown(o: &Outbox) -> Option<Vec<String>> {
        o.happened.iter().rev().find_map(|h| match h { Happened::Files { id, list, .. } if id == "d9" => Some(list.iter().map(|a| a.name.clone()).collect()), _ => None })
    }

    #[test]
    fn a_file_follows_its_message_to_another_account() {
        let (o, queue) = moved_with(vec![attached(Source::Copied, "lease.pdf", 5), attached(Source::Copied, "plan.pdf", 5)], false, serde_json::json!([]));
        assert!(queue.iter().any(|(c, _)| matches!(c, Command::AttachCopy { draft, file } if draft == "d9" && file == "e-lease.pdf")), "the engine's own copy goes to the new draft");
        assert!(o.file_ops.iter().any(|(d, op)| d == "d9" && matches!(op, FileOp::Copy { file, .. } if file == "e-plan.pdf")), "and the next one after it");
        assert_eq!(list_shown(&o), Some(vec!["lease.pdf".to_owned(), "plan.pdf".to_owned()]));
    }

    /// From changed again before the engine had copied the files the first time.
    #[test]
    fn files_follow_a_message_that_moves_twice() {
        let (mut o, _) = moved_with(vec![attached(Source::Copied, "lease.pdf", 5)], false, serde_json::json!([]));
        let d = o.drafts.iter().find(|d| d.id == "d9").cloned().unwrap();
        assert!(d.fields.attachments[0].engine.is_none(), "still on its way");
        let d = o.moved(d, "a", "me@example.com".into());
        o.take_queue();
        let mut begun = listed("held", serde_json::Value::Null).draft;
        begun.id = "d10".into();
        o.answer(Ask::Begin { local: d.id }, Ok(Answer::Draft(begun)), 0);
        assert!(o.take_queue().iter().any(|(c, _)| matches!(c, Command::AttachCopy { draft, file } if draft == "d10" && file == "e-lease.pdf")));
    }

    #[test]
    fn a_file_that_cannot_follow_is_named_and_the_message_waits() {
        let (mut o, queue) = moved_with(vec![attached(Source::Copied, "lease.pdf", 5)], true, serde_json::json!([]));
        assert!(!queue.iter().any(|(c, _)| matches!(c, Command::SendDraft { .. })), "it waits for its file");
        let token = o.file_ops.iter().find_map(|(_, op)| op.token()).or_else(|| queue.iter().find_map(|(_, ask)| match ask { Ask::Files { token, .. } => *token, _ => None }));
        o.answer(Ask::Files { id: "d9".into(), token }, Err(Fault::Stale), 0);
        let queue = o.take_queue();
        assert!(o.happened.iter().any(|h| matches!(h, Happened::Failed(d, why) if d.id == "d9" && why.contains("lease.pdf"))));
        assert!(o.outgoing.is_empty());
        assert!(!queue.iter().any(|(c, _)| matches!(c, Command::SendDraft { .. })));
    }

    #[test]
    fn a_forwards_files_come_once_and_one_taken_off_stays_off() {
        let part = |n: &str| Source::Forwarded { account: "a".into(), thread: "t".into(), message: "m".into(), part: n.into() };
        let theirs = serde_json::json!([
            { "id": "n1", "name": "lease.pdf", "mime": "application/pdf", "size": 5, "blob": "b1", "sha256": "", "taken_ms": 1, "state": "Ready", "source": ["m", "1"] },
            { "id": "n2", "name": "private.pdf", "mime": "application/pdf", "size": 5, "blob": "b2", "sha256": "", "taken_ms": 1, "state": "Ready", "source": ["m", "2"] }
        ]);
        let (o, queue) = moved_with(vec![attached(part("1"), "lease.pdf", 5), attached(part("3"), "plan.pdf", 5)], false, theirs);
        assert_eq!(list_shown(&o), Some(vec!["lease.pdf".to_owned(), "plan.pdf".to_owned()]));
        let asked: Vec<&Command> = queue.iter().map(|(c, _)| c).collect();
        assert!(asked.iter().any(|c| matches!(c, Command::AttachCopy { file, .. } if file == "e-plan.pdf")));
        assert!(!asked.iter().any(|c| matches!(c, Command::AttachCopy { file, .. } if file == "e-lease.pdf")), "the engine already put it on");
        assert!(o.file_ops.iter().any(|(d, op)| d == "d9" && matches!(op, FileOp::Remove { id } if id == "n2")));
    }

    pub(super) fn draft(id: &str, mode: Mode) -> Draft {
        let mut d = from_engine(listed("held", serde_json::Value::Null).draft, None);
        d.id = id.to_owned();
        d.mode = mode;
        d.thread = Some(("a".into(), "t".into()));
        d.fields.body = String::new();
        d.fields.to = vec!["sam@example.com".into()];
        d
    }

    #[test]
    fn someone_added_to_a_reply_is_worth_keeping_and_an_untouched_one_isnt() {
        let mut d = draft("r", Mode::Reply);
        assert!(d.is_empty(), "its To was filled in for them");
        d.fields.changed = true;
        assert!(!d.is_empty());
        d.fields.changed = false;
        d.fields.typing[1] = "bos".into();
        assert!(!d.is_empty(), "half an address in Cc");
        // A new message says it by what's in it: someone added and taken off leaves nothing.
        let mut n = draft("n", Mode::New);
        n.fields.to.clear();
        n.fields.subject.clear();
        n.fields.changed = true;
        assert!(n.is_empty());
    }

    #[test]
    fn a_reply_closed_with_nothing_typed_leaves_no_draft() {
        let closed = |typed: &str, cc: &str| {
            let mut c = Composer::new(None);
            let mut d = draft("r", Mode::Reply);
            d.engine = false;
            c.outbox.drafts.push(d.clone());
            c.load(d);
            c.body.replace_text(typed.to_owned());
            c.cc.replace_text(cc.to_owned());
            (c.close(), c.outbox.draft("r").is_some())
        };
        assert_eq!(closed("", ""), (false, false));
        assert_eq!(closed("Yes, Friday works", ""), (true, true));
        assert_eq!(closed("", "boss@example.com"), (true, true), "someone added in Cc");
    }

    #[test]
    fn too_many_people_and_too_long_a_subject_are_said_before_the_hold() {
        let stops = |people: usize, subject: usize| {
            let mut c = Composer::new(None);
            let mut d = draft("n", Mode::New);
            d.engine = false;
            d.fields.to = vec!["sam@example.com".into()];
            d.fields.cc = (1..people).map(|n| format!("p{n}@example.com")).collect();
            d.fields.subject = "x".repeat(subject);
            c.outbox.drafts.push(d.clone());
            c.load(d);
            c.problem_at()
        };
        assert_eq!(stops(100, 2048), None);
        assert_eq!(stops(101, 5).map(|(f, _)| f), Some(Field::Cc));
        assert!(stops(101, 5).is_some_and(|(_, why)| why.contains("100") && why.contains("101")));
        assert_eq!(stops(1, 2049), Some((Field::Subject, crate::words::SUBJECT_TOO_LONG.to_owned())));
    }

    /// Several people typed or pasted without a comma: every one of them is there (only the last was).
    #[test]
    fn everyone_in_a_list_without_commas_is_a_recipient() {
        let who = |t: &str| parse_recipients(t).iter().map(|x| address_of(x).to_owned()).collect::<Vec<_>>();
        let both = ["ana@one.example", "bob@two.example"];
        for text in [
            "ana@one.example and bob@two.example",
            "ana@one.example & bob@two.example",
            "Ana ana@one.example Bob bob@two.example",
            "Ana Ruiz <ana@one.example> Bob Lee <bob@two.example>",
            "Ana Ruiz <ana@one.example> and Bob Lee <bob@two.example>",
            "ana@one.example (Ana) bob@two.example (Bob)",
            "to ana@one.example, bob@two.example",
            "Ana <ana@one.example> bob@two.example",
            "ana@one.example Bob Lee <bob@two.example>",
            "Please ask ana@one.example or bob@two.example.",
            "Ana (ana@one.example) Bob (bob@two.example)",
        ] {
            assert_eq!(who(text), both, "{text}");
        }
        assert_eq!(parse_recipients("Ana Ruiz <ana@one.example> Bob Lee <bob@two.example>"), ["Ana Ruiz <ana@one.example>", "Bob Lee <bob@two.example>"]);
        assert_eq!(parse_recipients("Ana ana@one.example Bob bob@two.example"), ["Ana <ana@one.example>", "Bob <bob@two.example>"]);
        // An address before another in brackets is somebody else, not a name.
        assert_eq!(who("ana@one.example <bob@two.example>"), both);
        // One person, their address in their name too.
        assert_eq!(who("\"ana@one.example\" <ana@one.example>"), ["ana@one.example"]);
        assert_eq!(who("\"bob@two.example via List\" <list@x.example>"), ["list@x.example"]);
        assert_eq!(who("list@x.example (bob@two.example)"), ["list@x.example"]);
    }

    #[test]
    fn a_forward_with_only_the_originals_files_is_empty() {
        let mut d = draft("f", Mode::Forward);
        d.fields.to.clear();
        let file = |source| Attached { name: "invite.ics".into(), bytes: 1, mime: String::new(), source, modified_ms: None, engine: None, token: None };
        d.fields.attachments = vec![file(Source::Forwarded { account: "a".into(), thread: "t".into(), message: "m".into(), part: "2".into() })];
        assert!(d.is_empty());
        d.fields.attachments.push(file(Source::Copied));
        assert!(!d.is_empty(), "one the person added");
    }

    #[test]
    fn each_way_of_answering_carries_on_its_own_draft() {
        let mut o = Outbox::open(None);
        let t = Key::new("a", "t");
        o.drafts.push(draft("reply", Mode::Reply));
        assert!(o.draft_to_open(&t, Mode::Forward, |d| d.mode).is_none(), "F began in the reply, to its sender");
        assert!(o.draft_to_open(&t, Mode::ReplyAll, |d| d.mode).is_none(), "A began in the reply, to its sender alone");
        o.drafts.push(draft("forward", Mode::Forward));
        let open = |m| o.draft_to_open(&t, m, |d| d.mode).map(|d| d.id.clone());
        assert_eq!(open(Mode::Reply).as_deref(), Some("reply"));
        assert_eq!(open(Mode::Forward).as_deref(), Some("forward"));
        o.drafts[0] = draft("all", Mode::ReplyAll);
        assert!(o.draft_to_open(&t, Mode::Reply, |d| d.mode).is_none(), "R began with everybody in To");
        assert_eq!(o.draft_to_open(&t, Mode::ReplyAll, |d| d.mode).map(|d| d.id.as_str()), Some("all"));
    }

    #[test]
    fn draft_elsewhere_three_states_held_undo_and_committed() {
        let mut o = Outbox::open(None);
        o.comes_back = true;
        let held = listed("held", serde_json::Value::Null);
        let mut d = from_engine(held.draft.clone(), None);
        d.fields.body = "Hi Tom".into();
        o.confirmed.insert("d1".into(), said(&d.fields));
        o.drafts.push(d.clone());

        // On its way out (`held`): quiet line, never closes or adopts into outgoing, blocks Send/save.
        o.answer(Ask::Adopt, Ok(Answer::Submission(held)), 500);
        assert_eq!(o.sending_elsewhere("d1"), Some(&ElsewhereSend::Sending));
        assert!(o.outgoing.is_empty(), "must not take over another device's sending");
        assert_eq!(o.draft("d1").map(|x| x.server.clone()), Some(inbox_api::DraftServer::Local));
        assert!(o.send("d1", 500).is_none(), "must not send a draft held on another device");
        // Typing while held stays in `drafts` without hitting SaveDraftParts.
        d.fields.body = "Hi Tom — typing on Mac while held".into();
        o.save(&mut d);
        assert!(
            !o.take_queue().iter().any(|(c, _)| matches!(c, Command::SaveDraftParts { .. } | Command::PutDraft { .. })),
            "must not save or clone while held on another device"
        );

        // Undone on phone while typing on Mac (`canceled`): line clears, Mac typing stays intact,
        // saves the unconfirmed words via SaveDraftParts, and does NOT call read_again / GetDraft.
        let canceled = listed("canceled", serde_json::Value::Null);
        o.answer(Ask::Adopt, Ok(Answer::Submission(canceled)), 600);
        assert_eq!(o.sending_elsewhere("d1"), None);
        assert_eq!(o.draft("d1").unwrap().fields.body, "Hi Tom — typing on Mac while held");
        let after_cancel = o.take_queue();
        assert!(
            after_cancel.iter().any(|(c, _)| matches!(c, Command::SaveDraftParts { id, .. } if id == "d1")),
            "must save unconfirmed words typed while held"
        );
        assert!(
            !after_cancel.iter().any(|(c, _)| matches!(c, Command::GetDraft(_))),
            "must not reread or overwrite on cancel"
        );

        // Gone (`accepted`): marks ElsewhereSend::Gone, does NOT emit Server(SentElsewhere) or close.
        let committed = listed("accepted", serde_json::Value::Null);
        o.answer(Ask::Adopt, Ok(Answer::Submission(committed)), 700);
        assert_eq!(o.sending_elsewhere("d1"), Some(&ElsewhereSend::Gone));
        assert!(!o.happened.iter().any(|h| matches!(h, Happened::Server(_, inbox_api::DraftServer::SentElsewhere))));
        // Dirty draft is NOT dropped by `drop_if_clean`, while a clean draft IS dropped.
        assert!(!o.drop_if_clean("d1"), "must keep closed draft with unconfirmed Mac words");
        assert!(o.draft("d1").is_some());
        // Confirmed "Send anyway" via `send_as_new` detaches from the gone id and queues a fresh send.
        let out = o.send_as_new("d1", None, 800).expect("send_as_new");
        assert!(o.outgoing.iter().any(|x| x.id == out && x.draft.id != "d1"));
    }

    #[test]
    fn draft_elsewhere_send_later_then_canceled_and_refused_send() {
        let mut o = Outbox::open(None);
        o.comes_back = true;
        let mut sched = listed("scheduled", serde_json::Value::Null);
        sched.due_ms = 1_800_000_000_000;
        let d = from_engine(sched.draft.clone(), None);
        o.confirmed.insert("d1".into(), said(&d.fields));
        o.drafts.push(d);

        // Send later from phone: Scheduled, never adopts into outgoing, blocks Send/saves.
        o.answer(Ask::Adopt, Ok(Answer::Submission(sched)), 500);
        assert_eq!(o.sending_elsewhere("d1"), Some(&ElsewhereSend::Scheduled { due_ms: 1_800_000_000_000 }));
        assert!(o.outgoing.is_empty());
        assert!(o.send("d1", 500).is_none());

        // Canceled Send later: line clears, no reread/overwrite.
        let canceled = listed("canceled", serde_json::Value::Null);
        o.answer(Ask::Adopt, Ok(Answer::Submission(canceled)), 600);
        assert_eq!(o.sending_elsewhere("d1"), None);
        assert!(o.take_queue().is_empty());

        // Ordinary refused send (ServerSaidNo): line clears, draft stays Local.
        let held = listed("held", serde_json::Value::Null);
        o.answer(Ask::Adopt, Ok(Answer::Submission(held)), 700);
        assert_eq!(o.sending_elsewhere("d1"), Some(&ElsewhereSend::Sending));
        let refused = listed("rejected", serde_json::json!({ "ServerSaidNo": { "code": 550, "text": "no" } }));
        o.answer(Ask::Adopt, Ok(Answer::Submission(refused)), 800);
        assert_eq!(o.sending_elsewhere("d1"), None);

        // Refused as MaybeSentElsewhere: marks ElsewhereSend::Maybe (in doubt, never "Already sent").
        let sent_refused = listed("rejected", serde_json::json!({ "MaybeSentElsewhere": { "entry": null } }));
        o.answer(Ask::Adopt, Ok(Answer::Submission(sent_refused)), 900);
        assert_eq!(o.sending_elsewhere("d1"), Some(&ElsewhereSend::Maybe));
    }

    #[test]
    fn simultaneous_send_with_extra_words_returns_draft_once_and_never_wedges() {
        // Both press Send in the same second: Mac typed extra words, save_now() started an
        // in-flight SaveDraftParts, and outbox.send() moved d1 to outgoing (`waiting: true`).
        // Save gets `sentElsewhere` -> must clear `saving`, pull d1 out of `outgoing` (nothing
        // wedged!), put d1 back into `drafts` ONCE with extra words intact, and never emit Failed.
        let mut o = Outbox::open(None);
        o.comes_back = true;
        let mut d = from_engine(listed("accepted", serde_json::Value::Null).draft, None);
        o.confirmed.insert("d1".into(), said(&d.fields));
        d.fields.body = "Extra words typed right before Send.".into();
        o.save(&mut d);
        let (_, ask_save) = o.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SaveDraftParts { .. })).expect("SaveDraftParts");
        let _out = o.send("d1", 500).expect("send");
        assert_eq!(o.outgoing.len(), 1);
        assert!(o.drafts.is_empty());

        let gone_fault = Fault::Provider(inbox_api::ProviderFailure::local(inbox_api::FailureKind::NotFound, "sentElsewhere"));
        o.answer(ask_save, Err(gone_fault), 510);
        assert!(o.outgoing.is_empty(), "send must not stay wedged in outgoing");
        assert!(o.saving.is_empty(), "saving flag must be cleared");
        assert_eq!(o.drafts.iter().filter(|x| x.id == "d1").count(), 1, "draft returned exactly once");
        assert_eq!(o.draft("d1").unwrap().fields.body, "Extra words typed right before Send.");
        assert_eq!(o.sending_elsewhere("d1"), Some(&ElsewhereSend::Gone));
        assert!(!o.happened.iter().any(|h| matches!(h, Happened::Failed(..))));
        assert!(o.happened.iter().any(|h| matches!(h, Happened::Back(b) if b.id == "d1" && b.fields.body == "Extra words typed right before Send.")));

        // Direct SendDraft race (`draftSending`) also returns once without Failed.
        let mut o2 = Outbox::open(None);
        o2.comes_back = true;
        let mut d2 = from_engine(listed("held", serde_json::Value::Null).draft, None);
        d2.fields.body = "Mac words in direct Send race.".into();
        o2.drafts.push(d2);
        let _out2 = o2.send("d1", 500).expect("send");
        let (_, ask_send) = o2.take_queue().into_iter().find(|(c, _)| matches!(c, Command::SendDraft { .. })).expect("SendDraft");
        let sending_fault = Fault::Provider(inbox_api::ProviderFailure::local(inbox_api::FailureKind::NotFound, "draftSending"));
        o2.answer(ask_send, Err(sending_fault), 500);
        assert!(o2.outgoing.is_empty());
        assert_eq!(o2.drafts.iter().filter(|x| x.id == "d1").count(), 1);
        assert_eq!(o2.draft("d1").unwrap().fields.body, "Mac words in direct Send race.");
        assert_eq!(o2.sending_elsewhere("d1"), Some(&ElsewhereSend::Sending));
        assert!(!o2.happened.iter().any(|h| matches!(h, Happened::Failed(..))));
    }

    #[test]
    fn typing_while_held_or_scheduled_elsewhere_survives_a_crash() {
        let dir = std::env::temp_dir().join(format!(
            "aplos-elsewhere-crash-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut o = Outbox::open(Some(&dir));
        o.comes_back = true;
        let mut sched = listed("scheduled", serde_json::Value::Null);
        sched.due_ms = 1_800_000_000_000;
        let mut d = from_engine(sched.draft.clone(), None);
        o.confirmed.insert("d1".into(), said(&d.fields));
        o.drafts.push(d.clone());
        o.answer(Ask::Adopt, Ok(Answer::Submission(sched)), 500);
        assert_eq!(o.sending_elsewhere("d1"), Some(&ElsewhereSend::Scheduled { due_ms: 1_800_000_000_000 }));

        // User types on Mac while phone has it scheduled, then Mac crashes before any sync.
        d.fields.body = "Hours of careful editing while scheduled on phone.".into();
        o.save(&mut d);
        drop(o);

        // Relaunch from the same profile directory: crash recovery has the exact typed words.
        let reloaded = Outbox::open(Some(&dir));
        assert!(
            reloaded.kept.iter().any(|k| k.draft.id == "d1" && k.draft.fields.body == "Hours of careful editing while scheduled on phone."),
            "typing while scheduled/held elsewhere must survive a crash in compose-waiting.json"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn typed_words_survive_elsewhere_cancel_and_stay_in_crash_file_until_confirmed() {
        let dir = profile("elsewhere-cancel-survive");
        let mut o = Outbox::open(Some(&dir));
        o.comes_back = true;
        let held = listed("held", serde_json::Value::Null);
        let mut d = from_engine(held.draft.clone(), None);
        o.confirmed.insert("d1".into(), said(&d.fields));
        o.drafts.push(d.clone());

        // Phone holds d1, then user types extra words on Mac.
        o.answer(Ask::Adopt, Ok(Answer::Submission(held.clone())), 500);
        d.fields.body = "Extra words typed while phone held the send.".into();
        o.save(&mut d);
        let _ = o.take_queue();
        let on_disk = || std::fs::read_to_string(dir.join(KEPT_FILE)).unwrap_or_default();
        assert!(on_disk().contains("Extra words typed while phone held the send."));

        // Phone cancels/undoes: Mac must queue SaveDraftParts and MUST NOT delete compose-waiting.json
        // on tick() before the service confirms the save (nor after a transient save failure).
        let canceled = listed("canceled", serde_json::Value::Null);
        o.answer(Ask::Adopt, Ok(Answer::Submission(canceled)), 600);
        assert_eq!(o.sending_elsewhere("d1"), None);
        let queued = o.take_queue();
        let save_ask = queued
            .into_iter()
            .find_map(|(c, a)| match c {
                Command::SaveDraftParts { id, fields, .. } if id == "d1" && fields.body.contains("Extra words typed while phone held") => Some(a),
                _ => None,
            })
            .expect("canceling elsewhere must queue SaveDraftParts for unconfirmed typed words");
        o.tick(700);
        assert!(
            on_disk().contains("Extra words typed while phone held the send."),
            "crash file must keep unconfirmed typed words across tick() until confirmed"
        );
        // Transient save failure: crash file still keeps the words!
        o.answer(save_ask, Err(Fault::Offline), 750);
        o.tick(800);
        assert!(
            on_disk().contains("Extra words typed while phone held the send."),
            "crash file must keep unconfirmed typed words even if the save fails transiently"
        );
        // Once a save succeeds and confirms those exact words, the crash file clears cleanly.
        let mut confirmed_draft = held.draft;
        confirmed_draft.revision = 2;
        confirmed_draft.fields.body = d.fields.body.clone();
        o.answer(Ask::Save { id: "d1".into() }, Ok(Answer::Draft(confirmed_draft)), 900);
        o.tick(950);
        assert!(!on_disk().contains("Extra words typed while phone held the send."));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn elsewhere_send_states_do_not_call_in_flight_or_uncertain_already_sent() {
        let mut o = Outbox::open(None);
        o.comes_back = true;
        let base = listed("held", serde_json::Value::Null);
        let d = from_engine(base.draft.clone(), None);
        o.confirmed.insert("d1".into(), said(&d.fields));
        o.drafts.push(d);

        for in_flight in ["submitting", "relayed"] {
            o.answer(Ask::Adopt, Ok(Answer::Submission(listed(in_flight, serde_json::Value::Null))), 500);
            assert_eq!(
                o.sending_elsewhere("d1"),
                Some(&ElsewhereSend::Sending),
                "{in_flight} is still on its way, not Gone"
            );
        }
        for uncertain in [
            listed("uncertain", serde_json::Value::Null),
            listed("unconfirmed", serde_json::Value::Null),
            listed("rejected", serde_json::json!({ "MaybeSentElsewhere": { "entry": null } })),
        ] {
            o.answer(Ask::Adopt, Ok(Answer::Submission(uncertain)), 600);
            assert_eq!(
                o.sending_elsewhere("d1"),
                Some(&ElsewhereSend::Maybe),
                "uncertain/unconfirmed/MaybeSentElsewhere must map to Maybe, never Already sent"
            );
        }
        o.answer(Ask::Adopt, Ok(Answer::Submission(listed("accepted", serde_json::Value::Null))), 700);
        assert_eq!(o.sending_elsewhere("d1"), Some(&ElsewhereSend::Gone));
    }

    /// Restarting while another device holds/scheduled or has `Maybe` on `d1`
    /// detaches this Mac's newer words into a draft of their own (new id, `went = true`, no
    /// `sending_elsewhere`), leaving the other device's send standing cleanly by itself in
    /// `outgoing` with zero duplicate ids or double-counting.
    #[test]
    fn crash_relaunch_while_scheduled_keeps_single_draft_without_cloning() {
        for (name, state, failure, put_answer_sending) in [
            ("elsewhere-crash-scheduled", "scheduled", serde_json::Value::Null, true),
            ("elsewhere-crash-maybe", "rejected", serde_json::json!({ "MaybeSentElsewhere": { "entry": null } }), false),
        ] {
            let dir = profile(name);
            let mut o = Outbox::open(Some(&dir));
            o.comes_back = true;
            let mut sub = listed(state, failure);
            sub.id = 81;
            sub.due_ms = 1_800_000_000_000;
            sub.draft.fields.subject = format!("Subj {name}");
            let mut d = from_engine(sub.draft.clone(), None);
            o.confirmed.insert("d1".into(), said(&d.fields));
            o.drafts.push(d.clone());
            o.answer(Ask::Adopt, Ok(Answer::Submission(sub.clone())), 500);
            d.fields.body = "Typed after phone acted on it.".into();
            o.save(&mut d);
            drop(o);

            // Relaunch: ListOutgoing arrives BEFORE take_up and adopts the phone's send cleanly
            // into `outgoing`, then take_up -> PutDraft detaches our newer words into a new id.
            let mut n = Outbox::open(Some(&dir));
            n.comes_back = true;
            n.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![sub.clone()])), 550);
            assert_eq!(n.outgoing.len(), 1, "phone send stands by itself in outgoing");
            n.lists_none("a");
            n.take_up(|_| true);
            let put_ask = n
                .take_queue()
                .into_iter()
                .find_map(|(c, a)| matches!(c, Command::PutDraft { ref id, .. } if id == "d1").then_some(a))
                .expect("PutDraft for recovered d1");
            if put_answer_sending {
                let sending_fault = Fault::Provider(inbox_api::ProviderFailure::local(inbox_api::FailureKind::NotFound, "draftSending"));
                n.answer(put_ask, Err(sending_fault), 600);
            } else {
                let mut gone = sub.draft.clone();
                gone.server = inbox_api::DraftServer::SentElsewhere;
                gone.other_version = None;
                n.answer(put_ask, Ok(Answer::Draft(gone)), 600);
            }

            assert_eq!(n.outgoing.len(), 1, "{name}: phone send stays once in outgoing");
            assert_eq!(n.drafts.len(), 1, "{name}: newer Mac words detached as one draft");
            let detached = &n.drafts[0];
            assert_ne!(detached.id, "d1", "{name}: detached draft must have a new id");
            assert!(detached.went, "{name}: detached draft must have went=true");
            assert_eq!(detached.fields.body, "Typed after phone acted on it.");
            assert!(n.sending_elsewhere("d1").is_none() && n.sending_elsewhere(&detached.id).is_none());
            // No double-counting in unsent_of/unsure_of.
            assert_eq!(n.unsent_of("a"), usize::from(put_answer_sending), "{name}: unsent_of must not double-count");
            assert_eq!(n.unsure_of("a").len(), usize::from(!put_answer_sending), "{name}: unsure_of must not double-count");
            assert!(
                n.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { went: true, .. })),
                "{name}: detached draft must queue BeginDraft with went=true"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn moving_elsewhere_draft_to_another_account_keeps_went_mark() {
        let mut o = Outbox::open(None);
        o.comes_back = true;
        let committed = listed("accepted", serde_json::Value::Null);
        let d = from_engine(committed.draft.clone(), None);
        o.confirmed.insert("d1".into(), said(&d.fields));
        o.drafts.push(d.clone());
        o.answer(Ask::Adopt, Ok(Answer::Submission(committed)), 500);
        assert_eq!(o.sending_elsewhere("d1"), Some(&ElsewhereSend::Gone));
        let _ = o.take_queue();

        // Change From to another account ("b"): must preserve went=true so Send still asks.
        let moved = o.moved(d, "b", "me@b.example".into());
        assert!(moved.went, "moving an elsewhere-sent draft to another account must keep went=true");
        assert!(o.sending_elsewhere("d1").is_none(), "old sending_elsewhere entry must be cleared");
        let queued = o.take_queue();
        assert!(
            queued.iter().any(|(c, _)| matches!(c, Command::BeginDraft { account, went: true, .. } if account == "b")),
            "BeginDraft for moved draft must carry went=true"
        );
    }

    #[test]
    fn send_as_new_drops_went_only_draft_and_discards_held_maybe_send() {
        // (a) Draft that only carries d.went=true (not in sending_elsewhere): send_as_new must
        // discard the old engine draft via drop_draft and begin a fresh one with went=false.
        let mut o = Outbox::open(None);
        o.comes_back = true;
        let mut d = draft("d-went", Mode::New);
        d.revision = 3;
        d.went = true;
        d.fields.to = vec!["bob@example.test".into()];
        d.fields.body = "Body".into();
        o.drafts.push(d);

        let out = o.send_as_new("d-went", None, 500).expect("send_as_new");
        let q = o.take_queue();
        assert!(
            q.iter().any(|(c, _)| matches!(c, Command::DiscardDraft { id, revision: 3 } if id == "d-went")),
            "went-only draft must be discarded via drop_draft so it is not left in Drafts twice"
        );
        assert!(
            q.iter().any(|(c, _)| matches!(c, Command::BeginDraft { went: false, .. })),
            "fresh confirmed send must carry went=false so engine does not ask again"
        );
        assert!(o.outgoing.iter().any(|x| x.id == out && !x.draft.went));

        // (b) Draft in ElsewhereSend::Maybe with a submission id: send_as_new must also queue
        // DiscardHeldSend(sid) so the old question does not return with its own Send anyway.
        let mut o2 = Outbox::open(None);
        o2.comes_back = true;
        let mut maybe = listed("rejected", serde_json::json!({ "MaybeSentElsewhere": { "entry": null } }));
        maybe.id = 42;
        let d2 = from_engine(maybe.draft.clone(), None);
        o2.confirmed.insert("d1".into(), said(&d2.fields));
        o2.drafts.push(d2);
        o2.answer(Ask::Adopt, Ok(Answer::Submission(maybe)), 500);
        assert_eq!(o2.sending_elsewhere("d1"), Some(&ElsewhereSend::Maybe));
        let _ = o2.take_queue();

        let _out2 = o2.send_as_new("d1", None, 600).expect("send_as_new maybe");
        let q2 = o2.take_queue();
        assert!(
            q2.iter().any(|(c, _)| matches!(c, Command::DiscardHeldSend(42))),
            "send_as_new on Maybe must queue DiscardHeldSend(42)"
        );
        assert!(
            !q2.iter().any(|(c, _)| matches!(c, Command::DiscardDraft { id, .. } if id == "d1")),
            "draft already in sending_elsewhere must not also queue DiscardDraft"
        );
    }

    /// Switching Macs detaches any elsewhere-tracked draft into a new `went = true`
    /// draft saved on Mac B (never emitting Mac A's DiscardHeldSend and never losing words on quit).
    #[test]
    fn changed_server_clears_sending_elsewhere_so_send_anyway_never_cancels_wrong_macs_mail() {
        let dir = profile("changed-server-detach");
        let mut o = Outbox::open(Some(&dir));
        o.comes_back = true;
        o.on = "mac-a".into();
        let mut maybe = listed("rejected", serde_json::json!({ "MaybeSentElsewhere": { "entry": null } }));
        maybe.id = 42;
        let mut d = from_engine(maybe.draft.clone(), None);
        o.confirmed.insert("d1".into(), said(&d.fields));
        o.drafts.push(d.clone());
        o.answer(Ask::Adopt, Ok(Answer::Submission(maybe)), 500);
        assert_eq!(o.sending_elsewhere("d1"), Some(&ElsewhereSend::Maybe));
        d.fields.body = "Newer Mac words before switching Macs".into();
        o.save(&mut d);
        let _ = o.take_queue();

        // Switch window from Mac A to Mac B: detaches into a new draft with went=true and queues
        // BeginDraft { went: true } (never carrying Mac A's submission id 42).
        o.changed_server(Some("mac-a"), "Mac A", "mac-b");
        assert!(o.sending_elsewhere("d1").is_none());
        assert_eq!(o.drafts.len(), 1);
        let detached = o.drafts[0].clone();
        assert_ne!(detached.id, "d1", "changed_server must detach into a new draft id");
        assert!(detached.went, "detached draft must keep went=true so Send asks on Mac B");
        assert_eq!(detached.fields.body, "Newer Mac words before switching Macs");
        // Must stay visible in Drafts (`waiting_rows`) and survive quit (`keep_words(true)`).
        assert_eq!(o.waiting_rows().len(), 1);
        assert!(o.keep_words(true) && dir.join(KEPT_FILE).is_file(), "detached draft must be persisted on quit");
        let q = o.take_queue();
        assert!(q.iter().any(|(c, _)| matches!(c, Command::BeginDraft { went: true, .. })));
        assert!(!q.iter().any(|(c, _)| matches!(c, Command::DiscardHeldSend(42))));

        // Confirm "Send anyway" on Mac B: must NEVER send DiscardHeldSend(42) to Mac B!
        let _out = o.send_as_new(&detached.id, None, 900).expect("send_as_new on Mac B");
        let q2 = o.take_queue();
        assert!(
            !q2.iter().any(|(c, _)| matches!(c, Command::DiscardHeldSend(42))),
            "Send anyway on Mac B must NEVER emit Mac A's DiscardHeldSend(42)"
        );

        // Also test the exact restart-then-changed_server sequence:
        // after restarting from `compose-waiting.json`, `heard_back` detaches into a pending
        // `went = true` draft; switching Mac A -> Mac B keeps it in `waiting_rows` and on disk.
        let dir2 = profile("changed-server-after-restart");
        let mut s1 = Outbox::open(Some(&dir2));
        s1.comes_back = true;
        let mut accepted = listed("accepted", serde_json::Value::Null);
        accepted.id = 43;
        accepted.draft.id = "d-re".into();
        let mut dr = from_engine(accepted.draft.clone(), None);
        s1.confirmed.insert("d-re".into(), said(&dr.fields));
        s1.drafts.push(dr.clone());
        s1.answer(Ask::Adopt, Ok(Answer::Submission(accepted.clone())), 500);
        dr.fields.body = "Typed on Mac A before restart and switch".into();
        s1.save(&mut dr);
        drop(s1);

        let mut s2 = Outbox::open(Some(&dir2));
        s2.comes_back = true;
        s2.on = "mac-a".into();
        s2.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![accepted.clone()])), 600);
        s2.lists_none("a");
        s2.take_up(|_| true);
        let put_ask = s2
            .take_queue()
            .into_iter()
            .find_map(|(c, a)| matches!(c, Command::PutDraft { ref id, .. } if id == "d-re").then_some(a))
            .expect("PutDraft for d-re");
        let mut gone = accepted.draft.clone();
        gone.server = inbox_api::DraftServer::SentElsewhere;
        gone.other_version = None;
        s2.answer(put_ask, Ok(Answer::Draft(gone)), 650);
        s2.changed_server(Some("mac-a"), "Mac A", "mac-b");
        assert_eq!(s2.waiting_rows().len(), 1, "restart + changed_server must keep detached draft in waiting_rows");
        assert!(s2.waiting_rows()[0].went);
        assert!(s2.keep_words(true) && dir2.join(KEPT_FILE).is_file(), "restart + changed_server must keep crash file on quit");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn changed_server_marks_scheduled_and_sending_elsewhere_went() {
        let mut o = Outbox::open(None);
        o.comes_back = true;
        o.on = "mac-a".into();
        for (id, sid, state, subj) in [("d-sched", 51, "scheduled", "Sched subj"), ("d-held", 52, "held", "Held subj")] {
            let mut s = listed(state, serde_json::Value::Null);
            s.id = sid;
            s.due_ms = 1_900_000_000_000;
            s.draft.id = id.into();
            s.draft.fields.subject = subj.into();
            let d = from_engine(s.draft.clone(), None);
            o.confirmed.insert(id.into(), said(&d.fields));
            o.drafts.push(d);
            o.answer(Ask::Adopt, Ok(Answer::Submission(s)), 500);
        }
        assert_eq!(o.sending_elsewhere("d-sched"), Some(&ElsewhereSend::Scheduled { due_ms: 1_900_000_000_000 }));
        assert_eq!(o.sending_elsewhere("d-held"), Some(&ElsewhereSend::Sending));

        o.changed_server(Some("mac-a"), "Mac A", "mac-b");
        assert!(o.sending_elsewhere("d-sched").is_none() && o.sending_elsewhere("d-held").is_none());
        assert_eq!(o.drafts.len(), 2);
        for subj in ["Sched subj", "Held subj"] {
            let d = o.drafts.iter().find(|d| d.fields.subject == subj).expect("detached draft");
            assert!(d.pending(), "{subj} must detach into a new draft");
            assert!(d.went, "{subj} held/scheduled on Mac A must have went=true on Mac B");
        }
    }

    #[test]
    fn unsent_of_and_take_sending_include_elsewhere_scheduled_held_and_maybe_drafts() {
        let mut o = Outbox::open(None);
        o.comes_back = true;
        let make = |id: &str, sid: i64, state: &str, due_ms: i64, failure: serde_json::Value, body: &str| {
            let mut s = listed(state, failure);
            s.id = sid;
            s.due_ms = due_ms;
            s.draft.id = id.into();
            s.draft.fields.subject = format!("Subj {id}");
            s.draft.fields.body = body.into();
            s
        };
        let sched = make("d-sched", 21, "scheduled", 1_900_000_000_000, serde_json::Value::Null, "Base");
        let held = make("d-held", 22, "held", 10_000, serde_json::Value::Null, "Held");
        let maybe = make("d-maybe", 23, "rejected", 0, serde_json::json!({ "MaybeSentElsewhere": { "entry": null } }), "Maybe");
        let gone = make("d-gone", 24, "accepted", 0, serde_json::Value::Null, "Gone");

        for s in [&sched, &held, &maybe, &gone] {
            let d = from_engine(s.draft.clone(), None);
            o.confirmed.insert(d.id.clone(), said(&d.fields));
            o.drafts.push(d);
            o.answer(Ask::Adopt, Ok(Answer::Submission(s.clone())), 500);
        }
        // User typed unconfirmed local edits on d-sched while phone had it scheduled.
        let mut edited = o.draft("d-sched").unwrap().clone();
        edited.fields.body = "Local edits on scheduled".into();
        o.save(&mut edited);

        // Other device's sends aren't counted in unsent_of (no double-counting with outgoing);
        // non-verbatim elsewhere drafts are named in unsure_of and detached with went=true on removal.
        assert_eq!(o.unsent_of("a"), 0);
        let mut unsure = o.unsure_of("a");
        unsure.sort();
        assert_eq!(unsure, vec!["Subj d-held", "Subj d-maybe", "Subj d-sched"]);

        let (sending, left) = o.take_sending("a", 500);
        assert!(left.is_empty());
        assert_eq!(sending.len(), 3, "clean verbatim Gone is dropped; other 3 detach");
        let s_sched = sending.iter().find(|s| s.draft.fields.subject == "Subj d-sched").expect("detached sched");
        assert_eq!(s_sched.op, Some(21), "future scheduled send with known id is still taken back by the engine");
        assert!(!s_sched.may_have_begun && !s_sched.draft.went, "future scheduled send does not falsely count as went");
        assert!(s_sched.draft.pending());
        assert_eq!(s_sched.draft.fields.body, "Local edits on scheduled");
        for (subj, body) in [("Subj d-held", "Held"), ("Subj d-maybe", "Maybe")] {
            let s = sending.iter().find(|s| s.draft.fields.subject == subj).expect("detached sending");
            assert!(s.op.is_none(), "{subj}: detached draft must never carry other device's sid");
            assert!(s.may_have_begun && s.draft.went, "{subj}: detached draft must carry went=true");
            assert!(s.draft.pending(), "{subj}: detached draft must have a new pending id");
            assert_eq!(s.draft.fields.body, body);
        }
        assert!(!sending.iter().any(|s| s.draft.fields.subject == "Subj d-gone"));
    }

    #[test]
    fn outbox_discard_guards_sending_elsewhere_and_undo_restores_local_words() {
        let mut o = Outbox::open(None);
        o.comes_back = true;

        // 1. Outbox::discard itself refuses Sending and Scheduled drafts.
        for (id, state) in [("d-sched", "scheduled"), ("d-held", "held")] {
            let mut s = listed(state, serde_json::Value::Null);
            s.draft.id = id.into();
            let d = from_engine(s.draft.clone(), None);
            o.confirmed.insert(id.into(), said(&d.fields));
            o.drafts.push(d);
            o.answer(Ask::Adopt, Ok(Answer::Submission(s)), 500);
            let _ = o.take_queue();

            let _ = o.discard(id, 600);
            assert!(o.draft(id).is_some(), "Outbox::discard must refuse {state} elsewhere draft");
            assert!(
                !o.take_queue().iter().any(|(c, _)| matches!(c, Command::DiscardDraft { .. })),
                "refused discard must not send DiscardDraft"
            );
        }

        // 2. Discarding a Gone/Maybe draft with unconfirmed Mac words is local-only: no DiscardDraft,
        //    and undo_discard restores the words immediately without sending UndoDiscardDraft.
        let mut gone = listed("accepted", serde_json::Value::Null);
        gone.draft.id = "d-gone".into();
        let mut d = from_engine(gone.draft.clone(), None);
        o.confirmed.insert("d-gone".into(), said(&d.fields));
        o.drafts.push(d.clone());
        o.answer(Ask::Adopt, Ok(Answer::Submission(gone)), 500);
        d.fields.body = "Keep my words after undo".into();
        o.save(&mut d);
        let _ = o.take_queue();

        let _ = o.discard("d-gone", 700);
        assert!(o.draft("d-gone").is_none());
        assert!(
            !o.take_queue().iter().any(|(c, _)| matches!(c, Command::DiscardDraft { .. })),
            "discarding an elsewhere-sent draft must not send DiscardDraft"
        );
        let restored = o.undo_discard().expect("undo_discard must restore local-only elsewhere draft immediately");
        assert_eq!(restored.id, "d-gone");
        assert_eq!(restored.fields.body, "Keep my words after undo");
        assert_eq!(o.draft("d-gone").map(|x| x.fields.body.as_str()), Some("Keep my words after undo"));
        assert_eq!(o.sending_elsewhere("d-gone"), Some(&ElsewhereSend::Gone));
        assert!(
            !o.take_queue().iter().any(|(c, _)| matches!(c, Command::UndoDiscardDraft { .. })),
            "undo_discard of elsewhere-sent draft must never send UndoDiscardDraft"
        );
    }

    /// Walk Step 21 with two restarts: newer words typed after another device sent an open draft
    /// detach on restart 1 into a `went = true` draft of their own (full fields in `waiting_rows`,
    /// saved to the engine as a real draft with `went = true`), and survive restart 2 intact —
    /// both when saved to the engine AND if the app closes again before `BeginDraft` answers.
    #[test]
    fn reopen_elsewhere_sent_draft_from_crash_file_keeps_fields_row_and_guard() {
        let dir = profile("elsewhere-sent-reopen");
        let mut o = Outbox::open(Some(&dir));
        o.comes_back = true;
        let mut accepted = listed("accepted", serde_json::Value::Null);
        accepted.id = 77;
        accepted.draft.id = "d21".into();
        accepted.draft.fields.to = vec!["ben@mail.test".into()];
        accepted.draft.fields.subject = "Draft fresh 21".into();
        accepted.draft.fields.body = "Original text".into();

        let mut d = from_engine(accepted.draft.clone(), None);
        o.confirmed.insert("d21".into(), said(&d.fields));
        o.drafts.push(d.clone());
        o.answer(Ask::Adopt, Ok(Answer::Submission(accepted.clone())), 500);
        assert_eq!(o.sending_elsewhere("d21"), Some(&ElsewhereSend::Gone));

        // User types newer words after another device sent the draft, then closes the app.
        d.fields.body = "Original text IMPORTANT NEWER WORDS".into();
        o.save(&mut d);
        assert!(dir.join(KEPT_FILE).is_file(), "compose-waiting.json must be written");
        drop(o);

        // Restart 1: ListOutgoing has the accepted send, ListDrafts is empty, PutDraft answers SentElsewhere.
        let mut n = Outbox::open(Some(&dir));
        n.comes_back = true;
        n.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![accepted.clone()])), 600);
        n.lists_none("a");
        assert_eq!(n.take_up(|_| true), (true, false));
        let put_ask = n
            .take_queue()
            .into_iter()
            .find_map(|(c, a)| matches!(c, Command::PutDraft { ref id, .. } if id == "d21").then_some(a))
            .expect("PutDraft for d21");
        let mut gone = accepted.draft.clone();
        gone.server = inbox_api::DraftServer::SentElsewhere;
        gone.other_version = None;
        n.answer(put_ask, Ok(Answer::Draft(gone)), 650);

        // 1. Detached immediately with new id, went=true, no sending_elsewhere, and full waiting_rows.
        assert!(n.draft("d21").is_none() && n.sending_elsewhere("d21").is_none());
        let rows = n.waiting_rows();
        assert_eq!(rows.len(), 1, "detached draft must appear in waiting_rows with all fields");
        assert_eq!(rows[0].to, vec!["ben@mail.test".to_owned()]);
        assert_eq!(rows[0].subject, "Draft fresh 21");
        assert_eq!(rows[0].preview, "Original text IMPORTANT NEWER WORDS");
        assert!(rows[0].went, "Drafts row must keep May have been sent mark");

        // 2. Restart 2A (before BeginDraft answered): crash file preserves pending detached draft.
        assert!(n.keep_words(true));
        {
            let mut n2a = Outbox::open(Some(&dir));
            n2a.comes_back = true;
            n2a.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![accepted.clone()])), 700);
            n2a.lists_none("a");
            assert_eq!(n2a.take_up(|_| true), (true, false));
            let rows2 = n2a.waiting_rows();
            assert_eq!(rows2.len(), 1);
            assert_eq!(rows2[0].to, vec!["ben@mail.test".to_owned()]);
            assert_eq!(rows2[0].subject, "Draft fresh 21");
            assert_eq!(rows2[0].preview, "Original text IMPORTANT NEWER WORDS");
            assert!(rows2[0].went);
            assert!(n2a.drafts[0].went && n2a.sending_elsewhere(&n2a.drafts[0].id).is_none());
        }

        // 3. Complete BeginDraft -> SaveDraftParts on Restart 1, then Restart 2B from engine draft.
        let begin_ask = n
            .take_queue()
            .into_iter()
            .find_map(|(c, a)| matches!(c, Command::BeginDraft { went: true, .. }).then_some(a))
            .expect("detached draft must queue BeginDraft { went: true }");
        let mut engine_new = accepted.draft.clone();
        engine_new.id = "d21-detached".into();
        engine_new.went = Some(String::new());
        engine_new.fields = inbox_api::DraftFields::default();
        n.answer(begin_ask, Ok(Answer::Draft(engine_new.clone())), 750);
        let (save_fields, save_ask) = n
            .take_queue()
            .into_iter()
            .find_map(|(c, a)| match c {
                Command::SaveDraftParts { id, fields, .. } if id == "d21-detached" => Some((fields, a)),
                _ => None,
            })
            .expect("SaveDraftParts must save all fields onto detached engine draft");
        assert_eq!(save_fields.to, vec!["ben@mail.test".to_owned()]);
        assert_eq!(save_fields.subject, "Draft fresh 21");
        assert_eq!(save_fields.body, "Original text IMPORTANT NEWER WORDS");
        engine_new.fields = save_fields;
        engine_new.revision = 2;
        n.answer(save_ask, Ok(Answer::Draft(engine_new.clone())), 800);
        assert!(n.keep_words(true));
        assert!(!dir.join(KEPT_FILE).exists(), "confirmed detached draft clears compose-waiting.json");
        drop(n);

        // Restart 2B: engine lists `d21-detached` directly with all fields and `went: true`.
        let n2b = next_start(&dir, Some(engine_new));
        let final_d = n2b.draft("d21-detached").expect("d21-detached listed on 2nd restart");
        assert!(final_d.went, "2nd restart keeps went=true so Send asks first");
        assert_eq!(final_d.fields.to, vec!["ben@mail.test".to_owned()]);
        assert_eq!(final_d.fields.subject, "Draft fresh 21");
        assert_eq!(final_d.fields.body, "Original text IMPORTANT NEWER WORDS");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn older_crash_file_without_elsewhere_still_marks_went_when_service_says_sent() {
        let dir = profile("elsewhere-sent-older-file");
        let mut accepted = listed("accepted", serde_json::Value::Null);
        accepted.id = 78;
        accepted.draft.id = "d21-old".into();
        accepted.draft.fields.to = vec!["ben@mail.test".into()];
        accepted.draft.fields.subject = "Draft fresh 21".into();
        accepted.draft.fields.body = "Original text".into();

        // Simulate an older `compose-waiting.json` written before `elsewhere` existed (and `went: false`).
        let mut old_draft = from_engine(accepted.draft.clone(), None);
        old_draft.went = false;
        old_draft.fields.body = "Original text IMPORTANT NEWER WORDS".into();
        let legacy = serde_json::json!([{
            "draft": old_draft,
            "sent": false,
            "begun": null,
            "known": [],
            "why": null
        }]);
        std::fs::write(dir.join(KEPT_FILE), serde_json::to_vec(&legacy).unwrap()).expect("write legacy kept");

        // Reopen: ListOutgoing has the accepted send (so `gone_out` is non-empty!), ListDrafts is empty.
        let mut n = Outbox::open(Some(&dir));
        n.comes_back = true;
        n.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![accepted.clone()])), 600);
        n.lists_none("a");
        n.take_up(|_| true);
        let put_ask = n
            .take_queue()
            .into_iter()
            .find_map(|(c, a)| matches!(c, Command::PutDraft { ref id, .. } if id == "d21-old").then_some(a))
            .expect("PutDraft for legacy crash file");
        let mut gone = accepted.draft.clone();
        gone.server = inbox_api::DraftServer::SentElsewhere;
        gone.other_version = None;
        n.answer(put_ask, Ok(Answer::Draft(gone)), 700);

        let recovered = n.kept().next().expect("recovered draft");
        assert!(
            recovered.went,
            "older crash file without `elsewhere` must still be marked went=true when service says SentElsewhere"
        );
        assert!(
            n.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { went: true, .. })),
            "BeginDraft for legacy SentElsewhere recovery must carry went=true, never fresh"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crash_file_with_legacy_elsewhere_field_is_read_and_detaches_with_went() {
        for (name, elsewhere_json, put_answer_sending) in [
            ("legacy-elsewhere-gone", serde_json::json!("Gone"), false),
            ("legacy-elsewhere-scheduled", serde_json::json!({ "Scheduled": { "due_ms": 1_800_000_000_000_i64 } }), true),
        ] {
            let dir = profile(name);
            let mut sub = listed(if put_answer_sending { "scheduled" } else { "accepted" }, serde_json::Value::Null);
            sub.id = 79;
            sub.draft.id = "d21-with-elsewhere".into();
            sub.draft.fields.to = vec!["ben@mail.test".into()];
            sub.draft.fields.subject = format!("Legacy {name}");
            sub.draft.fields.body = "Original text".into();

            // Simulate a crash file written by the previous build that included `Kept.elsewhere`
            // (and even `went: false`, as Scheduled/Sending wrote before).
            let mut old_draft = from_engine(sub.draft.clone(), None);
            old_draft.went = false;
            old_draft.fields.body = "Original text PLUS NEWER MAC WORDS".into();
            let prev = serde_json::json!([{
                "draft": old_draft,
                "sent": false,
                "begun": null,
                "known": [],
                "why": null,
                "elsewhere": elsewhere_json
            }]);
            std::fs::write(dir.join(KEPT_FILE), serde_json::to_vec(&prev).unwrap()).expect("write prev kept");

            let mut n = Outbox::open(Some(&dir));
            n.comes_back = true;
            n.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![sub.clone()])), 600);
            n.lists_none("a");
            assert_eq!(n.take_up(|_| true), (true, false), "{name}: unknown `elsewhere` field must be ignored and draft recovered");
            let put_ask = n
                .take_queue()
                .into_iter()
                .find_map(|(c, a)| matches!(c, Command::PutDraft { ref id, .. } if id == "d21-with-elsewhere").then_some(a))
                .expect("PutDraft for legacy crash file with elsewhere field");
            if put_answer_sending {
                let sending_fault = Fault::Provider(inbox_api::ProviderFailure::local(inbox_api::FailureKind::NotFound, "draftSending"));
                n.answer(put_ask, Err(sending_fault), 700);
            } else {
                let mut gone = sub.draft.clone();
                gone.server = inbox_api::DraftServer::SentElsewhere;
                gone.other_version = None;
                n.answer(put_ask, Ok(Answer::Draft(gone)), 700);
            }

            assert!(n.draft("d21-with-elsewhere").is_none());
            assert!(n.sending_elsewhere("d21-with-elsewhere").is_none());
            assert_eq!(n.drafts.len(), 1);
            let detached = &n.drafts[0];
            assert_ne!(detached.id, "d21-with-elsewhere");
            assert!(detached.went, "{name}: must detach with went=true so Send asks first");
            assert_eq!(detached.fields.body, "Original text PLUS NEWER MAC WORDS");
            assert!(
                n.take_queue().iter().any(|(c, _)| matches!(c, Command::BeginDraft { went: true, .. })),
                "{name}: must queue BeginDraft with went=true"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn send_again_while_account_is_checking_says_so() {
        let mut o = Outbox::open(None);
        o.comes_back = true;
        let mut sub = listed("unconfirmed", serde_json::Value::Null);
        sub.id = 91;
        o.answer(Ask::ListOut, Ok(Answer::OutgoingList(vec![sub])), 500);
        let out = o.outgoing.iter().find(|x| x.state == SendState::NotFound).expect("unconfirmed").id;
        let _ = o.take_happened();

        assert_eq!(o.send_again(out, 600), None);
        let ask = o
            .take_queue()
            .into_iter()
            .find_map(|(c, a)| matches!(c, Command::RetrySend(91)).then_some(a))
            .expect("RetrySend queued");
        o.answer(ask, Err(Fault::Full), 700);

        assert!(!o.outgoing.iter().find(|x| x.id == out).expect("still there").asking);
        assert!(
            o.take_happened()
                .iter()
                .any(|h| matches!(h, Happened::Note(words) if words == crate::words::SEND_AGAIN_BUSY)),
            "Send again while account is checking must tell the user instead of failing silently"
        );
    }
}
