//! The rest of what the app can do, for an agent: how everything stands (status), any engine
//! command (run_command) and the service's own routes (service), each held to the caller's tier.

use std::sync::OnceLock;
use std::time::Duration;

use inbox_api::mesh::ServerView;
use inbox_api::{Account, Answer, Command, NetworkPath, OpenCode, OpenCodeProblem, TroubleKind};
use serde_json::{Value, json};

use super::tiers::{command_tier, route_tier, scrub, variant};
use super::tools::{CallError, Caller, fault_words, ok, refusal};
use super::{Agents, Tier, ask};
use crate::http::Served;
use crate::registration;

/// The client for the service's own routes: this Mac alone, so no proxy, and no redirect followed.
static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();

/// This file's tools' definitions, in order.
pub(crate) fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "status",
            "title": "Aplos Mail status",
            "description": "What Aplos Mail has set up on this Mac, how each account's mail is doing, OpenCode, the other Macs, and what this agent may do.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "run_command",
            "title": "Run a Aplos Mail command",
            "description": "Runs any command Aplos Mail's app sends to its engine, in the shape docs/api.md \"Commands\" describes: a unit variant is a string such as \"Directory\", any other an object with one key such as {\"SetDefaultFrom\":{\"account\":\"work\",\"address\":null}}. Reading and organizing always work, sending and changing the setup only when the person allowed them for this agent; prefer the specific tools when one fits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "confirm": {"type":"boolean","description":"Set true to explicitly confirm a destructive change."},
                    "command": {
                        "type": ["string", "object"],
                        "description": "The engine command: a unit variant's name as a string, or an object with one key, the variant's name, and its fields."
                    }
                },
                "required": ["command"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true }
        }),
        json!({
            "name": "service",
            "title": "Use Aplos Mail's service",
            "description": "Calls the service's own routes, the ones Aplos Mail › Settings uses: this Mac and the other Macs (GET /api/mesh, DELETE /api/mesh/servers/{id} to remove one), remote access (GET and PUT /api/remote), and devices (GET /api/devices, device pairing is owner-only). Reading always works; changes need the person to allow this agent to change the setup, and a pairing code between two Macs is always confirmed by the person on both.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "confirm": {"type":"boolean","description":"Required true for DELETE."},
                    "method": { "type": "string", "enum": ["GET", "PUT", "POST", "DELETE"] },
                    "path": { "type": "string", "maxLength": 300, "description": "The route's path, such as /api/mesh or /api/devices, starting with /api/." },
                    "body": { "type": "object", "description": "The JSON body, for the routes that take one." }
                },
                "required": ["method", "path"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true }
        }),
    ]
}

/// Runs one of this file's tools; None when `name` isn't one of them.
pub(crate) async fn call(served: &Served, agents: &Agents, caller: &Caller, name: &str, arguments: &Value) -> Option<Result<Value, CallError>> {
    Some(match name {
        "status" => status(served, agents, caller).await,
        "run_command" => run_command(served, agents, caller, arguments).await,
        "service" => service(served, agents, caller, arguments).await,
        _ => return None,
    })
}

/// How everything stands here: the Mac, each account, OpenCode, the other Macs, and what this
/// caller may do.
async fn status(served: &Served, agents: &Agents, caller: &Caller) -> Result<Value, CallError> {
    let page = match ask(served, Command::Directory).await {
        Ok(Answer::Directory(page)) => page,
        Ok(_) => return Ok(refusal("Aplos Mail couldn't read the mailboxes.")),
        Err(fault) => return Ok(refusal(fault_words(&fault))),
    };
    let accounts = page.accounts.iter().map(account_row).collect::<Vec<_>>();
    let mut out = json!({
        "network": network_word(page.network),
        "accounts": accounts,
        "you": {
            "client": caller.client,
            "send": agents.clients.allows(&caller.client, Tier::Send),
            "manage": agents.clients.allows(&caller.client, Tier::Manage),
            "limited": !caller.scope.is_open(),
        },
    });
    // A fault in either is this Mac's other business: status still answers without that part.
    if let Ok(Answer::OpenCode(opencode)) = ask(served, Command::OpenCodeStatus).await {
        out["opencode"] = opencode_row(&opencode);
    }
    if let Ok(Answer::Mesh(mesh)) = ask(served, Command::Mesh).await {
        out["macs"] = json!(mesh.servers.iter().map(|server| mac_row(server, &mesh.this)).collect::<Vec<_>>());
    }
    Ok(ok(out))
}

/// Any engine command, held to the caller's tier: reading and organizing, sending if allowed, and
/// the setup if allowed.
pub(super) async fn run_command(served: &Served, agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    let shape = &arguments["command"];
    let Some(name) = variant(shape) else {
        return Err(CallError::Invalid("command must be a command's name, or an object with one key: the command's name".into()));
    };
    if matches!(name, "BeginSendCheck" | "RunSendCheck" | "ConfirmSendCheck") {
        return Ok(refusal("Send checks are a local developer diagnostic."));
    }
    // Aplos: a provider's key and this Mac's AI settings are the person's alone, before any tier.
    if super::tiers::agent_forbidden(name) {
        return Ok(refusal("AI keys and AI settings are changed in the person's own app."));
    }
    if let Some(why) = super::tiers::only_in_the_app(name) {
        return Ok(refusal(why));
    }
    let tier = command_tier(name);
    if matches!(tier, Tier::Send | Tier::Manage) && !agents.clients.allows(&caller.client, tier) {
        return Ok(denied(caller, tier));
    }
    if (super::tiers::requires_confirmation(name) || matches!(name, "Act" | "SubmitMail" | "SubmitMailKeys" | "SubmitMailAll" | "SubmitMailBatch") && (shape[name]["action"] == "Trash" || shape[name]["edit"] == "Trash")) && arguments["confirm"] != true {
        return Ok(refusal("Set confirm to true to make this change. Nothing was changed."));
    }
    if name == "Attachment" {
        return Ok(refusal("Use read_attachment to read the file without a host path."));
    }
    // A sign-in link is how Google and Microsoft accounts are added; never a password in a command.
    if matches!(name, "Add" | "Test") && matches!(variant(&shape[name]), Some("Google" | "GoogleClient" | "Microsoft")) {
        return Ok(refusal("Use add_account for Google and Microsoft accounts: it returns the sign-in link."));
    }
    if matches!(name, "AddGoogleClient" | "CheckGoogleClient") && !shape[name]["api_base"].is_null() {
        return Ok(refusal("Use the configured provider to check a client."));
    }
    let command = match serde_json::from_value::<Command>(shape.clone()) {
        Ok(command) => command,
        Err(_) => return Err(CallError::Invalid("Invalid arguments for the engine command.".to_owned())),
    };
    if command.agent_forbidden() {
        return Ok(refusal("AI keys and AI settings are changed in the person's own app."));
    }
    if super::tiers::sends_elsewhere(&command) {
        return Ok(refusal(super::tiers::OUTGOING_IN_THE_APP));
    }
    if matches!(command, Command::ConnectOpenCode { address: Some(_), .. } | Command::ConnectOpenCode { password: Some(_), .. }) {
        return Ok(refusal("Connect the local OpenCode registration, or set another server in Aplos Mail."));
    }
    if command.local_only() && !matches!(command, Command::OpenCodeStatus | Command::DisconnectOpenCode | Command::SetOpenCodeModel {..} | Command::ConnectOpenCode { .. }) {
        return Ok(refusal("This command requires the person's local app."));
    }
    let answer = match ask(served, command).await {
        Ok(answer) => answer,
        Err(fault) => return Ok(refusal(fault_words(&fault))),
    };
    Ok(engine_answer(&answer))
}

/// Preserve the named engine controls' envelope, redaction and response-size limit.
pub(super) fn engine_answer(answer: &Answer) -> Value {
    let Ok(mut answer) = serde_json::to_value(answer) else {
        return refusal("Aplos Mail couldn't read that command's answer.");
    };
    scrub(&mut answer);
    // One answer has to fit in a model's context: past this, asking for less is the way.
    if answer.to_string().len() > 400_000 {
        return refusal("The answer is too large for one call. Ask for less (a smaller limit or one conversation).");
    }
    ok(json!({ "answer": answer }))
}

/// One of the service's own routes, as Settings calls it: reading always, changes only for a caller
/// the person allowed to change the setup.
pub(super) async fn service(served: &Served, agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    let method = arguments["method"].as_str().unwrap_or_default();
    let path = arguments["path"].as_str().unwrap_or_default();
    let Some(tier) = route_tier(method, path) else {
        return Ok(refusal("Aplos Mail doesn't let agents use that."));
    };
    if tier == Tier::Manage && !agents.clients.allows(&caller.client, Tier::Manage) {
        return Ok(denied(caller, tier));
    }
    if (method == "DELETE" || (method == "PUT" && path == "/api/remote")) && arguments["confirm"] != true {
        return Ok(refusal("Set confirm to true to change this setting. Nothing was changed."));
    }
    let Some(registration) = registration::read(&agents.profile) else {
        return Ok(refusal("Aplos Mail's service can't be found."));
    };
    let Some(client) = client() else {
        return Ok(refusal("Aplos Mail's service didn't answer."));
    };
    let verb = match method {
        "GET" => reqwest::Method::GET,
        "PUT" => reqwest::Method::PUT,
        "POST" => reqwest::Method::POST,
        // route_tier answers for these four alone.
        _ => reqwest::Method::DELETE,
    };
    let mut request = client.request(verb, format!("http://127.0.0.1:{}{path}", served.port)).bearer_auth(&registration.secret);
    match arguments.get("body").filter(|body| !body.is_null()) {
        Some(body) => request = request.header(reqwest::header::CONTENT_TYPE, "application/json").body(body.to_string()),
        // A route that reads a body gets one, even when it has nothing to say.
        None if matches!(method, "PUT" | "POST") => request = request.header(reqwest::header::CONTENT_TYPE, "application/json").body("{}"),
        None => {}
    }
    let answer = match request.send().await {
        Ok(answer) => answer,
        Err(_) => return Ok(refusal("Aplos Mail's service didn't answer.")),
    };
    let status = answer.status().as_u16();
    let body = match answer.bytes().await {
        Ok(body) => body,
        Err(_) => return Ok(refusal("Aplos Mail's service didn't answer.")),
    };
    let value = if body.is_empty() { Value::Null } else { serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null) };
    if (200..300).contains(&status) {
        let mut value = value;
        if path.starts_with("/api/mesh/") {
            // The person compares pairing codes and distributes invitations.
            fn hide_pairing(value: &mut Value) {
                match value {
                    Value::Array(items) => items.iter_mut().for_each(hide_pairing),
                    Value::Object(map) => {
                        map.remove("code");
                        map.remove("invite");
                        map.values_mut().for_each(hide_pairing);
                    }
                    _ => {}
                }
            }
            hide_pairing(&mut value);
        }
        scrub(&mut value);
        return Ok(ok(json!({ "status": status, "answer": value })));
    }
    match value.get("error").and_then(Value::as_str) {
        Some(word) => Ok(refusal(format!("Aplos Mail's service refused that ({status}): {word}."))),
        None => Ok(refusal(format!("Aplos Mail's service refused that ({status})."))),
    }
}

/// One account as status says it: what it is, how its sync stands, and what it may do.
fn account_row(account: &Account) -> Value {
    let inventory = &account.inventory;
    let mut out = json!({
        "id": account.info.id,
        "name": account.info.name,
        "address": account.info.address,
        "kind": account.info.kind,
        "state": state_word(account),
        "can_send": account.rights.can_send,
    });
    // The provider's count above what's here: the mailbox is still coming, so say how much is.
    if let Some(of_about) = inventory.of_about.filter(|about| *about > inventory.messages) {
        out["syncing"] = json!({ "messages": inventory.messages, "of_about": of_about });
    }
    if !account.rights.remote_writes {
        out["read_only"] = json!(true);
    }
    out
}

/// How an account's sync stands, as one phrase: up to date, or its trouble in words.
fn state_word(account: &Account) -> &'static str {
    let Some(trouble) = &account.trouble else { return "up to date" };
    // The network can be up while the server itself can't be reached: the engine says which.
    if trouble.reason == Some("serverUnreachable") {
        return "can't reach the server";
    }
    match trouble.kind {
        TroubleKind::Offline => "offline",
        TroubleKind::SignIn => "needs to be signed in again",
        TroubleKind::Certificate => "the server's certificate isn't trusted",
        TroubleKind::ServerRefusing => "the server refused Aplos Mail",
        TroubleKind::RateLimited => "the server asked Aplos Mail to slow down",
        TroubleKind::Unavailable => "the server is unavailable",
        TroubleKind::Storage => "mail couldn't be saved on this Mac",
        TroubleKind::Other => "not syncing",
    }
}

/// This Mac's network path, as one word.
fn network_word(path: NetworkPath) -> &'static str {
    match path {
        NetworkPath::Unmetered => "online",
        NetworkPath::Offline => "offline",
        NetworkPath::Metered => "metered",
        NetworkPath::Constrained => "constrained",
        NetworkPath::Unknown => "unknown",
    }
}

/// OpenCode here: on or not, its model, and why connecting was refused.
fn opencode_row(opencode: &OpenCode) -> Value {
    let mut out = json!({ "on": opencode.on });
    if opencode.on && let Some(model) = &opencode.model {
        out["model"] = json!(model.name);
    }
    if let Some(problem) = opencode.problem {
        out["problem"] = json!(problem_word(problem));
    }
    out
}

/// Why OpenCode wasn't connected to, as one phrase.
fn problem_word(problem: OpenCodeProblem) -> &'static str {
    match problem {
        OpenCodeProblem::Password => "the password wasn't accepted",
        OpenCodeProblem::NoModels => "it offers no models",
        OpenCodeProblem::Old => "OpenCode here is older than 2.2",
        OpenCodeProblem::Start => "OpenCode didn't start",
        OpenCodeProblem::Address => "that address isn't an OpenCode server",
    }
}

/// One Mac of the person's mesh, as status says it.
fn mac_row(server: &ServerView, this: &str) -> Value {
    let mut out = json!({ "name": server.name, "state": server.state });
    if server.id == this {
        out["this_mac"] = json!(true);
    }
    out
}

/// The refusal for a tier this caller doesn't have: sending, or the setup.
pub(super) fn denied(caller: &Caller, tier: Tier) -> Value {
    let what = if tier == Tier::Send { "Sending" } else { "Changing the setup" };
    refusal(format!("{what} is off for {} on this Mac. The person can allow it in Aplos Mail › Settings › More › AI tools that use your mail.", caller.name))
}

/// The client the service's own routes are asked with, made once.
fn client() -> Option<&'static reqwest::Client> {
    CLIENT.get_or_init(|| reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(30)).build().ok()).as_ref()
}
