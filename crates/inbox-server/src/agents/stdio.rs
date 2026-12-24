//! `inboxctl mcp`: MCP over stdio, for an agent that starts it as its server, carried to the
//! profile's running service (POST /mcp over loopback, the registration's secret as a Bearer).
//!
//! One line in is one message, one line out is the answer: nothing else ever goes to stdout. Each
//! request is carried on a thread of its own, so a slow tool doesn't hold the others, and the
//! session an earlier revision's initialize began is kept here to repeat when the service restarts
//! and forgets it.

use std::io::{self, BufRead as _, Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

use crate::registration;

/// The most an answer may be, and how long one may take: a send waits on the person's own mail
/// server.
const ANSWER: u64 = 16 * 1024 * 1024;
const CONNECT: Duration = Duration::from_millis(500);
const WAIT: Duration = Duration::from_secs(150);
const WRITE: Duration = Duration::from_secs(5);
/// Requests carried at once: the reading thread waits for one to finish before starting the
/// seventeenth.
const AT_ONCE: usize = 16;

/// Reads JSON-RPC messages from stdin, one a line, until it ends; writes each answer to stdout, one
/// a line. The exit code: 0 when stdin ended.
pub fn run(profile: &Path) -> i32 {
    run_as(profile, None)
}

/// Bind the transport to the identity in the owner's launch configuration.
pub fn run_as(profile: &Path, client: Option<&str>) -> i32 {
    if client.is_some_and(|id| id == "unbound" || super::clients::id_of(id) != id) {
        eprintln!("inboxctl: invalid client id");
        return 2;
    }
    let carried = Arc::new(Carried { client: client.map(str::to_owned), profile: profile.to_path_buf(), out: Mutex::new(()), session: Mutex::new(Session::default()), restart: Mutex::new(()) });
    // The request threads still on their way.
    let running = Arc::new(AtomicUsize::new(0));
    let mut stdin = io::stdin().lock();
    let mut line = String::new();
    loop {
        line.clear();
        match stdin.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            // Not UTF-8: not a message, and the lines after it still are.
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                write(&carried, &parse_error());
                continue;
            }
            Err(_) => break,
        }
        let text = line.trim_end_matches(['\r', '\n']);
        if text.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(text) else {
            write(&carried, &parse_error());
            continue;
        };
        let id = message.get("id").cloned();
        if id.is_some() && message.get("method").and_then(Value::as_str) == Some("initialize") {
            // Before the next line is read: what follows names this session.
            answered(&carried, text, &message, id.as_ref());
            continue;
        }
        if id.is_none() {
            // A notification is posted here; nothing of its answer is written.
            let _said = carry(&carried, text, &message);
            continue;
        }
        // Every other request has a thread of its own, so a slow tool doesn't hold the others.
        while running.load(Ordering::Relaxed) >= AT_ONCE {
            std::thread::sleep(Duration::from_millis(5));
        }
        running.fetch_add(1, Ordering::Relaxed);
        let slot = Slot(running.clone());
        let carried = carried.clone();
        let text = text.to_owned();
        std::thread::spawn(move || {
            let _slot = slot;
            answered(&carried, &text, &message, id.as_ref());
        });
    }
    // The answers still on their way are written before this ends.
    while running.load(Ordering::Relaxed) > 0 {
        std::thread::sleep(Duration::from_millis(20));
    }
    0
}

/// What the reading thread and each request's thread share.
struct Carried {
    client: Option<String>,
    profile: PathBuf,
    /// Whose turn it is to write an answer: no two lines interleave.
    out: Mutex<()>,
    /// The initialize's answer, kept for what follows it.
    session: Mutex<Session>,
    /// One restart at a time: messages that found the session gone repeat one initialize.
    restart: Mutex<()>,
}

/// What an initialize left: the line a restart repeats, the session it was given, and the version
/// it negotiated.
#[derive(Default)]
struct Session {
    line: Option<String>,
    id: Option<String>,
    version: Option<String>,
}

/// One request's thread, counted until its answer is written.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Why a message had no answer: the service isn't there, or it answered with no message.
enum Absent {
    /// No registration, no address, or nothing read as an answer.
    NotRunning,
    Unavailable,
    /// An answer whose body isn't a JSON-RPC message: the status it came with.
    Refused(u16),
}

/// Carries one message and writes its answer, if it has one: a failure says why there is none.
fn answered(carried: &Carried, text: &str, message: &Value, id: Option<&Value>) {
    let answer = match carry(carried, text, message) {
        Ok(answer) => answer,
        Err(Absent::Unavailable) => id.map(|id| serde_json::json!({
            "jsonrpc":"2.0","id":id,"error":{"code":-31000,
            "message":"Aplos Mail is restarting or unavailable. Retry in 3 seconds.",
            "data":{"reason":"service_unavailable","retry_after_seconds":3}}
        })),
        Err(Absent::NotRunning) => failed(id, -31002, "Aplos Mail disconnected before answering. Check the result before repeating a change."),
        Err(Absent::Refused(status)) => failed(id, -31001, &format!("Aplos Mail's service refused this ({status}).")),
    };
    if let Some(answer) = answer {
        write(carried, &answer);
    }
}

/// Carries one message to the service: the message it answered with, if any (202 has none). A 404
/// to a message sent with a session id is the service's restart: its initialize again, silently,
/// then the message once more.
fn carry(carried: &Carried, text: &str, message: &Value) -> Result<Option<Value>, Absent> {
    let mut headers = {
        let session = carried.session.lock().unwrap_or_else(|e| e.into_inner());
        message_headers(message, &session)
    };
    let mut answer = post(carried, text, &headers.lines)?;
    if answer.status == 404
        && let Some(sent) = headers.session.as_deref()
    {
        repeated(carried, sent)?;
        headers = {
            let session = carried.session.lock().unwrap_or_else(|e| e.into_inner());
            message_headers(message, &session)
        };
        answer = post(carried, text, &headers.lines)?;
    }
    if answer.status == 202 {
        return Ok(None);
    }
    if message.get("method").and_then(Value::as_str) == Some("initialize") {
        // What follows names this session, and a restart repeats the line that began it.
        let mut session = carried.session.lock().unwrap_or_else(|e| e.into_inner());
        session.line = Some(text.to_owned());
        session.id = answer.session;
        session.version = negotiated(&answer.body);
    }
    let said = serde_json::from_slice::<Value>(&answer.body).ok().filter(Value::is_object);
    match said {
        Some(said) => Ok(Some(said)),
        None => Err(Absent::Refused(answer.status)),
    }
}

/// Repeats the initialize that began the session the service forgot; its answer is not written.
fn repeated(carried: &Carried, sent: &str) -> Result<(), Absent> {
    let _one = carried.restart.lock().unwrap_or_else(|e| e.into_inner());
    let line = {
        let session = carried.session.lock().unwrap_or_else(|e| e.into_inner());
        // Another message may have repeated it already.
        if session.id.as_deref() != Some(sent) {
            return Ok(());
        }
        session.line.clone()
    };
    let Some(line) = line else { return Ok(()) };
    let Ok(message) = serde_json::from_str::<Value>(&line) else { return Ok(()) };
    // The initialize that began it all: no session's headers yet.
    let headers = message_headers(&message, &Session::default());
    let answer = post(carried, &line, &headers.lines)?;
    let mut session = carried.session.lock().unwrap_or_else(|e| e.into_inner());
    session.id = answer.session;
    session.version = negotiated(&answer.body);
    Ok(())
}

/// The headers one message carries: its own revision's, else the session's. The session id it names
/// is kept, because a 404 to a message that named one is the service's restart.
#[derive(Default)]
struct Headers {
    lines: Vec<(&'static str, String)>,
    session: Option<String>,
}

/// What one message carries: a current revision names itself; an earlier one, its initialize's
/// session.
fn message_headers(message: &Value, session: &Session) -> Headers {
    let mut headers = Headers::default();
    let Some(version) = revision(message) else {
        // After an initialize: the version it negotiated and the session it was given.
        if let Some(version) = session.version.as_deref().filter(|version| plain(version)) {
            headers.lines.push(("MCP-Protocol-Version", version.to_owned()));
        }
        if let Some(id) = session.id.as_deref().filter(|id| plain(id)) {
            headers.lines.push(("Mcp-Session-Id", id.to_owned()));
            headers.session = Some(id.to_owned());
        }
        return headers;
    };
    if plain(version) {
        headers.lines.push(("MCP-Protocol-Version", version.to_owned()));
    }
    let Some(method) = message.get("method").and_then(Value::as_str).filter(|method| plain(method)) else { return headers };
    headers.lines.push(("Mcp-Method", method.to_owned()));
    let name = match method {
        "resources/read" => message.get("params").and_then(|params| params.get("uri")),
        "tools/call" | "prompts/get" => message.get("params").and_then(|params| params.get("name")),
        _ => None,
    };
    if let Some(name) = name.and_then(Value::as_str) {
        headers.lines.push(("Mcp-Name", named(name)));
    }
    headers
}

/// The revision a message names for itself: one that needs no session.
fn revision(message: &Value) -> Option<&str> {
    message.get("params").and_then(|params| params.get("_meta")).and_then(|meta| meta.get("io.modelcontextprotocol/protocolVersion")).and_then(Value::as_str)
}

/// Whether text can be a header value as it is: printable ASCII, and no space at either end.
fn plain(text: &str) -> bool {
    !text.starts_with(' ') && !text.ends_with(' ') && text.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
}

/// A name as a header value: as it is when it can be, else its UTF-8 in base64.
fn named(name: &str) -> String {
    if plain(name) { name.to_owned() } else { format!("=?base64?{}?=", STANDARD.encode(name)) }
}

/// One answer from the service: its status, the session it names, and its body.
struct Answer {
    status: u16,
    session: Option<String>,
    body: Vec<u8>,
}

/// One hand-written HTTP/1.1 POST to /mcp: the service is on this computer, so a client dependency
/// buys nothing. The registration is read again here: its port and secret change when the service
/// restarts.
fn post(carried: &Carried, message: &str, headers: &[(&'static str, String)]) -> Result<Answer, Absent> {
    // Retry discovery and connection only. Once bytes have been sent a tool could
    // already have changed mail; replaying it after an interrupted reply is unsafe.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut delay = Duration::from_millis(50);
    let (registration, address, mut stream) = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Absent::Unavailable);
        }
        if let Some(reg) = registration::read(&carried.profile)
            && let Some(address) = registration::address(&reg.url)
            && let Ok(stream) = TcpStream::connect_timeout(&address, CONNECT.min(remaining))
        {
            break (reg, address, stream);
        }
        std::thread::sleep(delay.min(deadline.saturating_duration_since(Instant::now())));
        delay = (delay * 2).min(Duration::from_millis(500));
    };
    stream.set_read_timeout(Some(WAIT)).map_err(|_| Absent::NotRunning)?;
    stream.set_write_timeout(Some(WRITE)).map_err(|_| Absent::NotRunning)?;
    let mut head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        address.port(),
        registration.secret,
        message.len()
    );
    if let Some(client) = &carried.client {
        head.push_str(&format!("X-Crypt-Bridge-Client: {client}\r\n"));
    }
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).map_err(|_| Absent::NotRunning)?;
    stream.write_all(message.as_bytes()).map_err(|_| Absent::NotRunning)?;
    read_answer(stream)
}

/// Reads one answer: its head, then the body its headers frame. What came before a cut is still
/// worth reading, and the head says whether the whole answer is there.
fn read_answer(stream: TcpStream) -> Result<Answer, Absent> {
    let mut whole = Vec::new();
    let _read = stream.take(ANSWER + 1).read_to_end(&mut whole);
    let split = whole.windows(4).position(|w| w == b"\r\n\r\n").ok_or(Absent::NotRunning)?;
    let head = std::str::from_utf8(&whole[..split]).map_err(|_| Absent::NotRunning)?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines.next().and_then(|line| line.split(' ').nth(1)).and_then(|status| status.parse().ok()).ok_or(Absent::NotRunning)?;
    let mut length = None;
    let mut chunked = false;
    let mut session = None;
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            length = value.parse().ok();
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.split(',').any(|coding| coding.trim().eq_ignore_ascii_case("chunked"));
        } else if name.eq_ignore_ascii_case("mcp-session-id") {
            session = Some(value.to_owned());
        }
    }
    if whole.len() as u64 > ANSWER {
        return Err(Absent::Refused(status));
    }
    let mut body = whole.split_off(split + 4);
    if chunked {
        body = unchunk(&body).ok_or(Absent::Refused(status))?;
    } else if let Some(length) = length {
        // Cut short (the service stopped while answering), it isn't an answer.
        if body.len() < length {
            return Err(Absent::NotRunning);
        }
        body.truncate(length);
    }
    Ok(Answer { status, session, body })
}

/// A chunked body, decoded: each chunk's size line, its bytes, and the end at the last.
fn unchunk(body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        let end = at + body.get(at..)?.windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&body[at..end]).ok()?.split(';').next()?.trim(), 16).ok()?;
        at = end + 2;
        if size == 0 {
            return Some(out);
        }
        let next = at.checked_add(size)?;
        out.extend_from_slice(body.get(at..next)?);
        if body.get(next..next + 2) != Some(&b"\r\n"[..]) {
            return None;
        }
        at = next + 2;
    }
}

/// The version an initialize's answer negotiated.
fn negotiated(body: &[u8]) -> Option<String> {
    let said: Value = serde_json::from_slice(body).ok()?;
    said.get("result")?.get("protocolVersion")?.as_str().map(str::to_owned)
}

/// What a line that isn't a message is answered with.
fn parse_error() -> Value {
    serde_json::json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } })
}

/// A failure's answer, for a request; a notification has none to write.
fn failed(id: Option<&Value>, code: i64, message: &str) -> Option<Value> {
    let id = id?;
    Some(serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }))
}

/// Writes one answer to stdout, one line and flushed: nothing else goes there. A write that fails
/// is a client that has gone, with no answer left to carry.
fn write(carried: &Carried, answer: &Value) {
    let Ok(mut line) = serde_json::to_string(answer) else { return };
    line.push('\n');
    let written = {
        let _turn = carried.out.lock().unwrap_or_else(|e| e.into_inner());
        let mut stdout = io::stdout().lock();
        stdout.write_all(line.as_bytes()).and_then(|()| stdout.flush())
    };
    if written.is_err() {
        std::process::exit(0);
    }
}
