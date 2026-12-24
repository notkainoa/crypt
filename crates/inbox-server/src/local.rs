//! A local client's calls to the running service: the registration file's address and secret, one
//! hand-written HTTP/1.1 request each, over loopback. Blocking: for a plain thread.
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::registration;

/// The most an answer may be.
const ANSWER: u64 = 1024 * 1024;
/// How long one call may wait for its answer (turning remote access on talks to the tunnel).
const WAIT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CallError {
    /// No registration, or nothing answered at its address.
    #[error("Aplos Mail's service isn't running.")]
    NotRunning,
    /// The service's own reason, else the status.
    #[error("{0}")]
    Refused(String),
    #[error("Aplos Mail's service gave an answer that couldn't be read.")]
    Malformed,
}

/// Asks a profile's service. `body` is sent as JSON; an empty answer is null.
pub fn call(profile: &Path, method: &str, path: &str, body: Option<&Value>) -> Result<Value, CallError> {
    let registration = registration::read(profile).ok_or(CallError::NotRunning)?;
    let address = registration::address(&registration.url).ok_or(CallError::NotRunning)?;
    let (status, answer) = send(address, &registration.secret, method, path, body)?;
    let value = if answer.is_empty() { Value::Null } else { serde_json::from_slice(&answer).unwrap_or(Value::Null) };
    if (200..300).contains(&status) {
        return if value.is_null() && !answer.is_empty() && answer != b"null" { Err(CallError::Malformed) } else { Ok(value) };
    }
    let why = ["error", "message", "reason"].iter().find_map(|k| value.get(k).and_then(Value::as_str)).map_or_else(|| format!("Aplos Mail's service refused ({status})."), str::to_owned);
    Err(CallError::Refused(why))
}

fn send(address: SocketAddr, secret: &str, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Vec<u8>), CallError> {
    let gone = |_| CallError::NotRunning;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(500)).map_err(gone)?;
    stream.set_read_timeout(Some(WAIT)).map_err(gone)?;
    stream.set_write_timeout(Some(Duration::from_secs(2))).map_err(gone)?;
    let json = body.map_or_else(String::new, Value::to_string);
    let kind = if body.is_some() { "Content-Type: application/json\r\n" } else { "" };
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {secret}\r\nAccept: application/json\r\n{kind}Content-Length: {}\r\nConnection: close\r\n\r\n{json}",
        address.port(),
        json.len()
    );
    stream.write_all(request.as_bytes()).map_err(gone)?;
    let mut answer = Vec::new();
    stream.take(ANSWER + 1).read_to_end(&mut answer).map_err(gone)?;
    if answer.is_empty() {
        return Err(CallError::NotRunning);
    }
    if answer.len() as u64 > ANSWER {
        return Err(CallError::Malformed);
    }
    let split = answer.windows(4).position(|w| w == b"\r\n\r\n").ok_or(CallError::Malformed)?;
    let head = std::str::from_utf8(&answer[..split]).map_err(|_| CallError::Malformed)?;
    let mut lines = head.split("\r\n");
    let status = lines.next().and_then(|l| l.split(' ').nth(1)).and_then(|s| s.parse().ok()).ok_or(CallError::Malformed)?;
    let mut length = None;
    for (name, value) in lines.filter_map(|l| l.split_once(':')) {
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(CallError::Malformed);
        }
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let mut body = answer.split_off(split + 4);
    // Cut short (the service stopped while answering), it isn't an answer.
    if let Some(n) = length {
        if body.len() < n {
            return Err(CallError::NotRunning);
        }
        body.truncate(n);
    }
    Ok((status, body))
}
