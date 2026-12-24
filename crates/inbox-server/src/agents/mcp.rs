//! MCP over Streamable HTTP at /mcp, on the loopback listener for this computer's programs alone.
//!
//! The current revision (2026-07-28) is stateless: each request carries its version, client and
//! method in its own `_meta` and headers, and each answer says what served it. The earlier ones
//! begin with `initialize` and a session, kept here in memory; a restart ends them, and the client
//! initializes again. No SSE: one JSON-RPC message in, one answer out.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use ring::rand::{SecureRandom as _, SystemRandom};
use serde_json::Value;

use super::Agents;
use super::tools::{self, CallError};
use crate::http::{self, Arrival, Served, empty, json};

/// Every revision this server speaks, newest first: the current one, then the ones that begin with
/// `initialize` and a session.
const SUPPORTED: [&str; 4] = ["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26"];
/// The current revision: stateless, every request carrying its own version and client.
const CURRENT: &str = SUPPORTED[0];
/// What an earlier client's `initialize` gets when it names no version this build knows.
const LATEST_EARLIER: &str = SUPPORTED[1];
/// Where a current revision's request carries its protocol version, and where it names its client.
const VERSION_META: &str = "io.modelcontextprotocol/protocolVersion";
const BRIDGE_CLIENT: &str = "x-crypt-bridge-client";
/// The headers a current revision's request repeats its version, its method and its tool's name in,
/// and the one an earlier revision's session is named in.
const MCP_VERSION: &str = "mcp-protocol-version";
const MCP_METHOD: &str = "mcp-method";
const MCP_NAME: &str = "mcp-name";
const MCP_SESSION: &str = "mcp-session-id";
/// The largest message one may send, and how long one may take.
const LIMIT: usize = 4 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(30);
/// How long a tool may run before the model is told it took too long.
const CALL: Duration = Duration::from_secs(120);
/// The earlier revisions' sessions kept at once, and how long one may go unused.
const KEPT: usize = 64;
const IDLE: Duration = Duration::from_secs(24 * 60 * 60);

/// A client of an earlier revision's session (its `initialize`), by the Mcp-Session-Id it was given.
struct Legacy {
    client: String,
    version: String,
    used: Instant,
}

/// The earlier revisions' sessions, in memory: a restart ends them (the client initializes again).
#[derive(Default)]
pub struct Sessions {
    inner: Mutex<HashMap<String, Legacy>>,
}

impl Sessions {
    /// The client and version a kept session names, marked used; None when it isn't kept, or has
    /// gone unused for a day.
    fn lookup(&self, id: &str) -> Option<(String, String)> {
        let mut sessions = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let stale = {
            let session = sessions.get(id)?;
            session.used.elapsed() >= IDLE
        };
        if stale {
            sessions.remove(id);
            return None;
        }
        let session = sessions.get_mut(id)?;
        session.used = Instant::now();
        Some((session.client.clone(), session.version.clone()))
    }

    /// Keeps a session; past the number kept, the least recently used goes.
    fn keep(&self, id: &str, client: &str, version: &str) {
        let mut sessions = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        sessions.insert(id.to_owned(), Legacy { client: client.to_owned(), version: version.to_owned(), used: Instant::now() });
        while sessions.len() > KEPT {
            let Some(oldest) = sessions.iter().min_by_key(|(_, session)| session.used).map(|(id, _)| id.clone()) else {
                return;
            };
            sessions.remove(&oldest);
        }
    }

    /// Ends a session; false when it wasn't kept.
    fn end(&self, id: &str) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).remove(id).is_some()
    }
}

/// POST /mcp: one JSON-RPC message.
pub(crate) async fn post(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    // A page must never reach this, whatever it names: no Origin at all (DNS rebinding).
    if headers.contains_key(header::ORIGIN) {
        return json(
            StatusCode::FORBIDDEN,
            &serde_json::json!({
                "jsonrpc": "2.0",
                "error": {"code": -32600, "message": "Aplos Mail's MCP server takes no requests from web pages."},
            }),
        );
    }
    let bytes = match http::read(body, LIMIT, WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    let Ok(message) = serde_json::from_slice::<Value>(&bytes) else {
        return failure(StatusCode::BAD_REQUEST, &Value::Null, -32700, "Parse error");
    };
    let Some(object) = message.as_object() else {
        return invalid(&Value::Null);
    };
    let id = object.get("id").cloned().unwrap_or(Value::Null);
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return invalid(&id);
    }
    // A response, or anything else with no method, isn't a request to answer.
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return invalid(&id);
    };
    // A notification asks for nothing back, whatever it is.
    if !object.contains_key("id") {
        return empty(StatusCode::ACCEPTED);
    }
    let Some(agents) = super::agents() else {
        return empty(StatusCode::NOT_FOUND);
    };
    let nothing = Value::Null;
    let params = object.get("params").unwrap_or(&nothing);
    let meta = params.get("_meta");
    let current = match meta.and_then(|meta| meta.get(VERSION_META)) {
        Some(version) => {
            if version.as_str() != Some(CURRENT) {
                return unsupported(&id, version);
            }
            if let Some(response) = disagree(&headers, &id, method, params) {
                return response;
            }
            true
        }
        None => false,
    };
    // The owner configures a bridge identity outside the MCP message. Its local bearer
    // authenticates the header; clientInfo is display metadata, never a grant.
    let bound = headers.get(BRIDGE_CLIENT).and_then(|h| h.to_str().ok()).filter(|id| super::clients::id_of(id) == *id);
    let client = bound.unwrap_or("unbound");
    if !current && method == "initialize" {
        return initialize(&served, &agents, &id, params, client);
    }
    if !current && let Some(session) = headers.get(MCP_SESSION).and_then(|v| v.to_str().ok())
        && agents.sessions.lookup(session).is_none_or(|(saved, _)| saved != client)
    {
        return failure(StatusCode::NOT_FOUND, &id, -32001, "Session not found; initialize again.");
    }
    let row = agents.clients.seen(client);
    // What it may do is its bound id's (none when unbound); what mail it may see is its row's,
    // an unbound client's included.
    let caller = tools::Caller { client: bound.map_or_else(String::new, |_| row.id.clone()), row: row.id, name: row.name, scope: row.scope };
    let result = match method {
        "server/discover" => serde_json::json!({
            "supportedVersions": SUPPORTED,
            "capabilities": capabilities(),
            "instructions": tools::INSTRUCTIONS,
            "ttlMs": 3600000,
            "cacheScope": "private",
        }),
        "ping" => serde_json::json!({}),
        "tools/list" => serde_json::json!({"tools": tools::list(), "ttlMs": 300000, "cacheScope": "private"}),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return failure(StatusCode::OK, &id, -32602, "Missing tool name");
            };
            let arguments = match params.get("arguments") {
                None => serde_json::json!({}),
                Some(arguments) if arguments.is_object() => arguments.clone(),
                Some(_) => return failure(StatusCode::OK, &id, -32602, "Arguments must be an object"),
            };
            match tokio::time::timeout(CALL, tools::call(&served, &agents, &caller, name, arguments)).await {
                Ok(Ok(result)) => result,
                Ok(Err(CallError::Unknown)) => return failure(StatusCode::OK, &id, -32602, &format!("Unknown tool: {name}")),
                Ok(Err(CallError::Invalid(sentence))) => return failure(StatusCode::OK, &id, -32602, &sentence),
                // Too long is the tool's own failure: the model reads it and may try again.
                Err(_) => serde_json::json!({
                    "content": [{"type": "text", "text": "That took too long. Try again."}],
                    "isError": true,
                }),
            }
        }
        _ => return failure(if current { StatusCode::NOT_FOUND } else { StatusCode::OK }, &id, -32601, "Method not found"),
    };
    answer(current, &served, id, result)
}

/// GET /mcp: no stream here.
pub(crate) async fn other() -> Response {
    empty(StatusCode::METHOD_NOT_ALLOWED)
}

/// DELETE /mcp: an earlier revision's client ends its session.
pub(crate) async fn delete(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let Some(agents) = super::agents() else {
        return empty(StatusCode::NOT_FOUND);
    };
    let Some(session) = headers.get(MCP_SESSION).and_then(|value| value.to_str().ok()) else {
        return empty(StatusCode::NOT_FOUND);
    };
    if agents.sessions.end(session) { empty(StatusCode::NO_CONTENT) } else { empty(StatusCode::NOT_FOUND) }
}

/// An earlier revision's `initialize`: the answer carries the session id later requests name.
fn initialize(served: &Served, agents: &Agents, id: &Value, params: &Value, client: &str) -> Response {
    let version = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .filter(|version| SUPPORTED[1..].contains(version))
        .unwrap_or(LATEST_EARLIER);
    let _listed = agents.clients.seen(client);
    let Some(session) = session_id() else {
        return empty(StatusCode::INTERNAL_SERVER_ERROR);
    };
    // The name as the client gave it, so its later requests keep the name Settings shows.
    agents.sessions.keep(&session, client, version);
    let result = serde_json::json!({
        "protocolVersion": version,
        "capabilities": capabilities(),
        "serverInfo": server_info(served),
        "instructions": tools::INSTRUCTIONS,
    });
    let mut response = json(StatusCode::OK, &serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}));
    let Ok(value) = HeaderValue::from_str(&session) else {
        return empty(StatusCode::INTERNAL_SERVER_ERROR);
    };
    response.headers_mut().insert(MCP_SESSION, value);
    response
}

/// A result, as the revision that asked for it has it: the current revision's say what kind it is
/// and what served it.
fn answer(current: bool, served: &Served, id: Value, mut result: Value) -> Response {
    if current && let Some(named) = result.as_object_mut() {
        named.insert("resultType".to_owned(), Value::String("complete".to_owned()));
        named.insert("_meta".to_owned(), serde_json::json!({"io.modelcontextprotocol/serverInfo": server_info(served)}));
    }
    json(StatusCode::OK, &serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// A JSON-RPC error, as the answer.
fn failure(status: StatusCode, id: &Value, code: i64, message: &str) -> Response {
    json(
        status,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": message},
        }),
    )
}

/// A request that isn't one: -32600, always a 400.
fn invalid(id: &Value) -> Response {
    failure(StatusCode::BAD_REQUEST, id, -32600, "Invalid request")
}

/// A current revision this build doesn't speak: what it may ask with instead.
fn unsupported(id: &Value, requested: &Value) -> Response {
    json(
        StatusCode::BAD_REQUEST,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32022,
                "message": "Unsupported protocol version",
                "data": {"supported": SUPPORTED, "requested": requested},
            },
        }),
    )
}

/// Whether a current revision's headers agree with its body; the refusal when one doesn't.
fn disagree(headers: &HeaderMap, id: &Value, method: &str, params: &Value) -> Option<Response> {
    let says = |name: &str, wanted: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .and_then(unfold)
            .is_some_and(|text| text == wanted)
    };
    if !says(MCP_VERSION, CURRENT) {
        return Some(failure(StatusCode::BAD_REQUEST, id, -32020, "The MCP-Protocol-Version header must be the request's protocol version."));
    }
    if !says(MCP_METHOD, method) {
        return Some(failure(StatusCode::BAD_REQUEST, id, -32020, "The Mcp-Method header must be the request's method."));
    }
    if method == "tools/call" {
        let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
        if !says(MCP_NAME, name) {
            return Some(failure(StatusCode::BAD_REQUEST, id, -32020, "The Mcp-Name header must be the request's tool name."));
        }
    }
    None
}

/// A header's text, or the base64 a value not safe in a header carries in the `=?base64?…?=`
/// sentinel (MCP's own, for a tool's name).
fn unfold(value: &str) -> Option<String> {
    let Some(encoded) = value.strip_prefix("=?base64?").and_then(|rest| rest.strip_suffix("?=")) else {
        return Some(value.to_owned());
    };
    use base64::Engine as _;
    String::from_utf8(base64::engine::general_purpose::STANDARD.decode(encoded).ok()?).ok()
}


/// A new session id: 16 random bytes as 32 lowercase hex characters.
fn session_id() -> Option<String> {
    use std::fmt::Write as _;
    let mut bytes = [0u8; 16];
    SystemRandom::new().fill(&mut bytes).ok()?;
    let mut id = String::with_capacity(32);
    for byte in bytes {
        let _ignored = write!(id, "{byte:02x}");
    }
    Some(id)
}

/// The capabilities every revision's answer has: tools, whose list never changes.
fn capabilities() -> Value {
    serde_json::json!({"tools": {"listChanged": false}})
}

/// What this server calls itself.
fn server_info(served: &Served) -> Value {
    serde_json::json!({"name": "inbox", "title": "Aplos Mail", "version": &served.version})
}
