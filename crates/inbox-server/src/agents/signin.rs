//! Adding a Google or Microsoft account from an agent: the sign-in link comes back at once, for
//! the person to open, and sign_in_status says how it went.
//!
//! The engine's Add opens a browser: the link is an authorization frame on a connection of this
//! file's, sent before the add's answer. That connection stays attached until the answer, so the
//! tool gives the link back while the person is still signing in.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use inbox_api::wire::ClientMessage;
use inbox_api::{AccountInput, Answer, Command, Fault, GoogleClientInput, GoogleInput, MicrosoftClient, MicrosoftInput};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::tools::{CallError, Caller, fault_words, ok, refusal};
use super::{Agents, Tier};
use crate::guard::Principal;
use crate::hub::{Asking, Connection, Submitted};
use crate::http::Served;

/// How long the engine may take to answer a request with a link, or with why it can't.
const LINK_WAIT: Duration = Duration::from_secs(30);
/// How long a sign-in may wait for the person.
const SIGN_IN_WAIT: Duration = Duration::from_secs(15 * 60);
/// How long a cancel may take to be answered before the connection is let go anyway.
const CANCEL_WAIT: Duration = Duration::from_secs(5);
/// The sign-ins kept, by request number: past these, the oldest that finished goes.
const KEPT: usize = 32;
/// The longest an account's name may be.
const NAME: usize = 80;

/// A sign-in an agent started. Its link isn't kept: it goes back to the caller once, and is never
/// logged.
enum SignIn {
    /// The link went back to the agent; the person may still be signing in.
    Waiting { kind: &'static str, name: String },
    /// Added: the account's name in Inbox (the engine's answer carries no id).
    Added { account: String },
    /// Not added: one sentence for the model, as the engine or the wait worded it.
    Failed { why: String },
}

static SIGN_INS: OnceLock<Mutex<BTreeMap<u64, SignIn>>> = OnceLock::new();
/// The number each sign-in is given: its ClientMessage's id, from 1.
static REQUESTS: AtomicU64 = AtomicU64::new(1);

/// This file's tools' definitions, in order.
pub(crate) fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "add_account",
            "title": "Add an account",
            "description": "Starts adding a Google or Microsoft account, as Aplos Mail's own Add account does. It answers the sign-in link at once: give it to the person to open in a browser on this Mac and sign in, then call sign_in_status with the request. New Gmail and Google Workspace accounts are added with an app password: for google it answers that route (add_imap_account with Gmail's servers) instead of a link, unless Google sign-in is switched on for new accounts or name is an account already signed in with Google (signed in again). It only works when the person allowed changing the setup for this agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["google", "microsoft"],
                        "description": "The account's provider: google or microsoft."
                    },
                    "name": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 80,
                        "description": "The account's name in Aplos Mail; Google or Microsoft when left out."
                    },
                    "client": {
                        "type": "string",
                        "minLength": 1,
                        "description": "A Google client id from ListGoogleClients: sign in with that client instead of the configuration file."
                    },
                    "app_id": {"type":"string","maxLength":36,"description":"Microsoft only: the public application ID of your own registration."},
                    "tenant": {"type":"string","maxLength":255,"description":"Microsoft only, with app_id. Defaults to common."},
                    "api_base": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Tests only: the loopback stand-in's origin for Gmail."
                    }
                },
                "required": ["kind"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": true}
        }),
        json!({
            "name": "sign_in_status",
            "title": "Sign-in status",
            "description": "How a sign-in add_account started is going: still waiting for the person to finish in the browser, added (with the account's name in Aplos Mail), or failed and why.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request": {
                        "type": "integer",
                        "description": "The number add_account answered."
                    }
                },
                "required": ["request"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true, "openWorldHint": false}
        }),
    ]
}

/// Runs one of this file's tools; None when `name` isn't one of them.
pub(crate) async fn call(served: &Served, agents: &Agents, caller: &Caller, name: &str, arguments: &Value) -> Option<Result<Value, CallError>> {
    Some(match name {
        "add_account" => add_account(served, agents, caller, arguments).await,
        "sign_in_status" => sign_in_status(arguments),
        _ => return None,
    })
}

/// Starts one account's sign-in, and answers its link at once.
async fn add_account(served: &Served, agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    if !agents.clients.allows(&caller.client, Tier::Manage) {
        return Ok(refusal(format!("Changing the setup is off for {} on this Mac. The person can allow it in Aplos Mail › Settings › More › AI tools that use your mail.", caller.name)));
    }
    let args = object(arguments)?;
    // The kind's word in answers, and the account's name when the caller gives none.
    let (kind, unnamed) = match text(args, "kind")? {
        Some("google") => ("google", "Google"),
        Some("microsoft") => ("microsoft", "Microsoft"),
        Some(_) => return Err(CallError::Invalid("kind must be google or microsoft.".into())),
        None => return Err(CallError::Invalid("kind is needed: google or microsoft.".into())),
    };
    let name = match text(args, "name")?.map(str::trim).unwrap_or_default() {
        "" => unnamed.to_owned(),
        name if name.chars().count() > NAME => return Err(CallError::Invalid("name must be 80 characters or fewer.".into())),
        name => name.to_owned(),
    };
    let client = text(args, "client")?;
    let api_base = text(args, "api_base")?;
    if api_base.is_some() && !inbox_engine::LAB {
        return Err(CallError::Invalid("api_base is for test builds".into()));
    }
    if kind == "microsoft" && client.is_some() {
        return Err(CallError::Invalid("client is only for Google accounts.".into()));
    }
    if kind == "microsoft" && api_base.is_some() {
        return Err(CallError::Invalid("api_base is only for Google accounts.".into()));
    }
    // The input takes the name; the record and the task keep one for the answer.
    let app_id = text(args,"app_id")?;
    let tenant = text(args,"tenant")?;
    if (app_id.is_some() || tenant.is_some()) && kind != "microsoft" || tenant.is_some() && app_id.is_none() {
        return Err(CallError::Invalid("app_id and tenant are for a Microsoft registration.".into()));
    }
    // Google's own sign-in is off for new accounts unless CRYPT_GOOGLE_SIGN_IN=1: Gmail and Google
    // Workspace are added with an app password. A name already signed in with Google signs in
    // again either way.
    if kind == "google" && !inbox_api::google_sign_in_offered() {
        match signed_in_with_google(served, &name).await {
            Ok(true) => {}
            Ok(false) => return Ok(ok(app_password_route())),
            // Not known either way: said, rather than taking an existing account for a new one.
            Err(fault) => return Ok(refusal(fault_words(&fault))),
        }
    }
    let account = name.clone();
    // The browser comes back to the engine's own loopback.
    let input = if kind == "google" {
        let api_base = api_base.map(str::to_owned);
        if let Some(client) = client {
            AccountInput::GoogleClient(GoogleClientInput { name, client: client.to_owned(), api_base, paste: false })
        } else {
            let Some(config) = google_config(agents) else {
                return Ok(refusal("Sign-in with Google isn't set up on this computer."));
            };
            AccountInput::Google(GoogleInput { name, oauth_config: config, api_base, paste: false })
        }
    } else {
        let mut input = microsoft(name);
        if let Some(app) = app_id {
            let parts: Vec<_> = app.split('-').collect();
            let tenant = tenant.unwrap_or("common");
            if parts.len() != 5 || !parts.iter().zip([8,4,4,4,12]).all(|(p,n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit())) ||
               tenant.is_empty() || tenant.len() > 255 || !tenant.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b,b'-'|b'.')) {
                return Err(CallError::Invalid("Invalid Microsoft application ID or tenant.".into()));
            }
            input.client = MicrosoftClient::Own { app: app.to_owned(), tenant: tenant.to_owned() };
        }
        AccountInput::Microsoft(input)
    };
    begin(served, Command::Add(input), kind, account).await
}

/// An account already signed in with Google, by this name or id; or why the accounts couldn't be read.
async fn signed_in_with_google(served: &Served, name: &str) -> Result<bool, Fault> {
    match super::ask(served, Command::Directory).await? {
        Answer::Directory(page) => Ok(page.accounts.iter().any(|a| a.info.kind == "google" && (a.info.name == name || a.info.id == name))),
        _ => Err(Fault::Invalid),
    }
}

/// How a Gmail or Google Workspace account is added while Google's sign-in is off for new ones.
fn app_password_route() -> Value {
    json!({
        "state": "use_app_password",
        "why": "Google sign-in is off for new accounts in Aplos Mail: Gmail and Google Workspace are added with IMAP and an app password.",
        "app_password_page": inbox_api::GOOGLE_APP_PASSWORDS,
        "needs": "2-Step Verification on the Google account. At work or school the admin may have turned app passwords off: the person asks them to allow app passwords and IMAP for the account.",
        "next": "Ask the person to make an app password on that page, then call add_imap_account with host imap.gmail.com, port 993, tls Implicit, user the full address, that app password, and smtp {host smtp.gmail.com, port 465, tls Implicit}.",
    })
}

/// Both adding a mailbox and changing its sign-in client use the engine's authorization flow.
pub(super) async fn begin(served: &Served, command: Command, kind: &'static str, account: String) -> Result<Value, CallError> {
    let request = REQUESTS.fetch_add(1, Ordering::Relaxed);
    let asking = Asking { who: Principal::Local, may: Arc::new(|| true) };
    let mut connection = served.hub.attach(asking);
    let refused = match connection.submit(ClientMessage::new(request, command), 0) {
        Submitted::Queued => None,
        Submitted::Full => Some(Fault::Full),
        Submitted::Gone => Some(Fault::Closed),
    };
    if let Some(fault) = refused {
        return Ok(refusal(fault_words(&fault)));
    }
    let url = match tokio::time::timeout(LINK_WAIT, frame(&mut connection.rx, request)).await {
        Ok(Some(Frame::Link(url))) => url,
        // A reply before any link is the engine refusing the add.
        Ok(Some(Frame::Answer(result))) => {
            let why = match answered(&result) {
                Ok(_) => "Aplos Mail didn't start the sign-in. Try again.".to_owned(),
                Err(fault) => fault_words(&fault),
            };
            remember(request, SignIn::Failed { why: why.clone() });
            return Ok(refusal(why));
        }
        // The connection closed, or nothing came at all.
        Ok(None) | Err(_) => return Ok(refusal("Aplos Mail didn't start the sign-in. Try again.")),
    };
    remember(request, SignIn::Waiting { kind, name: account.clone() });
    tokio::spawn(follow(connection, request, account));
    Ok(ok(json!({
        "request": request,
        "sign_in_url": url,
        "next": "Give this link to the person to open in a browser on this Mac and sign in. Then call sign_in_status with this request.",
    })))
}

/// How a sign-in add_account started is going.
fn sign_in_status(arguments: &Value) -> Result<Value, CallError> {
    let args = object(arguments)?;
    let request = integer(args, "request")?.ok_or_else(|| CallError::Invalid("request is needed.".into()))?;
    let sign_ins = sign_ins().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sign_in) = u64::try_from(request).ok().and_then(|request| sign_ins.get(&request)) else {
        return Ok(refusal("No sign-in with that number."));
    };
    Ok(ok(match sign_in {
        SignIn::Waiting { kind, name } => json!({ "state": "waiting", "kind": kind, "name": name }),
        SignIn::Added { account } => json!({ "state": "added", "account": account }),
        SignIn::Failed { why } => json!({ "state": "failed", "why": why }),
    }))
}

/// Waits for a started sign-in to end, and records how it went: the answer, the fifteen minutes
/// running out, or the connection closing. A sign-in the engine still holds is let go.
async fn follow(mut connection: Connection, request: u64, account: String) {
    let ended = tokio::time::timeout(SIGN_IN_WAIT, async {
        loop {
            match frame(&mut connection.rx, request).await? {
                // The link has come already; the answer follows it.
                Frame::Link(_) => {}
                Frame::Answer(result) => return Some(answered(&result)),
            }
        }
    })
    .await;
    let (why, cancel) = match ended {
        Ok(Some(Ok(Answer::Connected | Answer::ConnectedReadOnly))) => {
            remember(request, SignIn::Added { account });
            return;
        }
        // Signed in as another account: nothing was kept, and the engine's held sign-in is let go.
        Ok(Some(Ok(Answer::SignedInAs { address, asked, .. }))) => (format!("You signed in as {address}, not {asked}. Nothing was added."), true),
        Ok(Some(Ok(_))) => (fault_words(&Fault::Invalid), false),
        Ok(Some(Err(fault))) => (fault_words(&fault), false),
        Ok(None) | Err(_) => ("The sign-in wasn't finished.".to_owned(), true),
    };
    remember(request, SignIn::Failed { why });
    if cancel && connection.submit(ClientMessage::new(0, Command::CancelGoogle { request }), 0) == Submitted::Queued {
        // The cancel names this connection's request, so it goes out before the connection is
        // let go; its own reply says the engine has it.
        let _ignored = tokio::time::timeout(CANCEL_WAIT, cancelled(&mut connection.rx)).await;
    }
}

/// The next frame for this request: the link its sign-in starts with, or the answer it ends with.
/// Everything else on the connection is this Mac's other work.
enum Frame {
    Link(String),
    /// A reply's `result` as it came: `{"ok":…}` or `{"err":…}`.
    Answer(Value),
}

async fn frame(rx: &mut mpsc::Receiver<Arc<str>>, request: u64) -> Option<Frame> {
    loop {
        let text = rx.recv().await?;
        let Ok(frame) = serde_json::from_str::<Value>(&text) else { continue };
        match frame["type"].as_str() {
            Some("authorization") if frame["authorization"]["request"].as_u64() == Some(request) => {
                return frame["authorization"]["url"].as_str().map(|url| Frame::Link(url.to_owned()));
            }
            Some("reply") if frame["id"].as_u64() == Some(request) => return Some(Frame::Answer(frame["result"].clone())),
            _ => {}
        }
    }
}

/// A reply's result as the engine gave it: what it answered, or why it couldn't.
fn answered(result: &Value) -> Result<Answer, Fault> {
    if result.get("err").is_some() {
        return serde_json::from_value::<Fault>(result["err"].clone()).map_or(Err(Fault::Invalid), Err);
    }
    serde_json::from_value(result["ok"].clone()).map_err(|_| Fault::Invalid)
}

/// Waits for a cancel's own reply: the engine has it, and the connection may go.
async fn cancelled(rx: &mut mpsc::Receiver<Arc<str>>) -> Option<()> {
    loop {
        let text = rx.recv().await?;
        let Ok(frame) = serde_json::from_str::<Value>(&text) else { continue };
        if frame["type"] == "reply" && frame["id"].as_u64() == Some(0) {
            return Some(());
        }
    }
}

/// The sign-ins this process started, by request number.
fn sign_ins() -> &'static Mutex<BTreeMap<u64, SignIn>> {
    SIGN_INS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Records how a sign-in is doing. A new one past 32 makes room by dropping the oldest that
/// finished, else the oldest of all.
fn remember(request: u64, sign_in: SignIn) {
    let mut sign_ins = sign_ins().lock().unwrap_or_else(|e| e.into_inner());
    if !sign_ins.contains_key(&request) {
        while sign_ins.len() >= KEPT {
            let finished = sign_ins.iter().find(|(_, entry)| !matches!(entry, SignIn::Waiting { .. })).map(|(request, _)| *request);
            let Some(oldest) = finished.or_else(|| sign_ins.keys().next().copied()) else { break };
            sign_ins.remove(&oldest);
        }
    }
    sign_ins.insert(request, sign_in);
}

/// Where the Google sign-in configuration is, as the app finds it: INBOX_GOOGLE_OAUTH_CONFIG,
/// else the development file, but only for a profile that isn't a test's. The settings file
/// that can name one is the app's (prefs.json); the service doesn't read it.
fn google_config(agents: &Agents) -> Option<PathBuf> {
    if inbox_engine::google_built_in() { return Some(inbox_api::GOOGLE_BUILT_IN.into()); }
    if let Some(path) = inbox_api::lab_var_os!("INBOX_GOOGLE_OAUTH_CONFIG").filter(|path| !path.is_empty()) {
        return Some(path.into());
    }
    // A profile that can't be read is given no development file: only a person's Mac takes one.
    if inbox_store::plan::is_test_profile(&agents.profile).unwrap_or(true) {
        return None;
    }
    let dev = PathBuf::from(std::env::var_os("HOME")?).join(".config/inbox-dev/google-oauth.env");
    dev.is_file().then_some(dev)
}

/// A Microsoft account's input, as the app builds it: Inbox's own registration, and a test
/// profile's stand-in from the same variables the app reads (test builds only).
fn microsoft(name: String) -> MicrosoftInput {
    let var = |value: Result<String, std::env::VarError>| value.ok().filter(|value| !value.is_empty());
    let host = |value: Result<String, std::env::VarError>| var(value).and_then(|value| value.rsplit_once(':').and_then(|(host, port)| port.parse::<u16>().ok().map(|port| (host.to_owned(), port))));
    MicrosoftInput {
        name,
        client: MicrosoftClient::BuiltIn,
        paste: false,
        authority: var(inbox_api::lab_var!("INBOX_MS_AUTHORITY")),
        imap: host(inbox_api::lab_var!("INBOX_MS_IMAP")),
        smtp: host(inbox_api::lab_var!("INBOX_MS_SMTP")),
        test_ca: var(inbox_api::lab_var!("INBOX_FIXTURE_CA")).map(PathBuf::from),
    }
}

/// The arguments object itself, or the sentence for arguments that aren't one.
fn object(arguments: &Value) -> Result<&Map<String, Value>, CallError> {
    match arguments {
        Value::Object(args) => Ok(args),
        _ => Err(CallError::Invalid("The arguments must be an object.".into())),
    }
}

/// A text argument; empty is the same as absent for the ones that have a default.
fn text<'a>(args: &'a Map<String, Value>, name: &str) -> Result<Option<&'a str>, CallError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok((!value.is_empty()).then_some(value.as_str())),
        Some(_) => Err(CallError::Invalid(format!("{name} must be a string."))),
    }
}

/// A whole-number argument; None when the caller left it out.
fn integer(args: &Map<String, Value>, name: &str) -> Result<Option<i64>, CallError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_i64().map(Some).ok_or_else(|| CallError::Invalid(format!("{name} must be a whole number."))),
    }
}
