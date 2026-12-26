//! The person's own agents through the running service: `mcp` (MCP over stdio, for an agent to
//! start as its server), `tool` (one of its tools from a shell, as the client "inboxctl", held to
//! that client's tier like any other), `control` (one of the named controls that `help` groups)
//! and `agents`, what each client that connected may do.
//! Allowing a client to send or to change the setup is this computer's person's: the app's
//! Settings › Agents, or here at a terminal, typing the client's name to confirm, so an agent
//! with a shell can't allow itself.
use inbox_server::agents::command_catalog;
use inbox_server::local::call;
use serde_json::{Value, json};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
/// The most one `-` reads from stdin: the service's own limit for one MCP message.
const STDIN_LIMIT: u64 = 4 * 1024 * 1024;

pub fn handles(c: &[&str]) -> bool {
    matches!(c, ["mcp"] | ["help"] | ["help", _] | ["help", _, "--json"] | ["tool", _] | ["tool", _, _] | ["control", _] | ["control", _, _] | ["agents"] | ["agents", "allow" | "stop", _, "send" | "manage"] | ["agents", "scope", _] | ["agents", "scope", _, _] | ["agents", "forget", _] | ["agents", "forget", _, "--confirm"])
}

pub fn run(profile: &Path, c: &[&str]) -> Result<()> {
    match c {
        ["mcp"] => std::process::exit(inbox_server::agents::stdio::run(profile)),
        ["help"] => help(None, false)?,
        ["help", group] => help(Some(*group), false)?,
        ["help", group, "--json"] => help(Some(*group), true)?,
        ["tool", name, rest @ ..] => tool(profile, name, rest.first().copied())?,
        ["control", name, rest @ ..] => control(profile, name, rest.first().copied())?,
        ["agents"] => {
            let view = call(profile, "GET", "/api/agents", None)?;
            let clients = view.get("clients").and_then(Value::as_array).cloned().unwrap_or_default();
            for client in &clients {
                let word = |k: &str| client.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                let on = |k: &str| client.get(k).and_then(Value::as_bool).unwrap_or(false);
                println!("client={} name={:?} send={} manage={} scope={} seen_ms={}", word("id"), word("name"), on("send"), on("manage"), scope_of(client).map_or_else(|| "unreadable".to_owned(), |scope| format!("{:?}", scope.summary())), client.get("seen_ms").and_then(Value::as_i64).unwrap_or(0));
            }
            if clients.is_empty() {
                println!("none");
            }
        }
        ["agents", verb @ ("allow" | "stop"), id, tier] => {
            if *verb == "allow" {
                confirm(id, tier)?;
            }
            let row = call(profile, "PUT", &format!("/api/agents/clients/{id}"), Some(&json!({ *tier: *verb == "allow" })))?;
            println!("client={} send={} manage={}", row.get("id").and_then(Value::as_str).unwrap_or(id), row.get("send").and_then(Value::as_bool).unwrap_or(false), row.get("manage").and_then(Value::as_bool).unwrap_or(false));
        }
        ["agents", "scope", id] => {
            let client = client_row(profile, id)?;
            let scope = scope_of(&client).ok_or("the service's answer couldn't be read")?;
            println!("client={id} scope={:?}", scope.summary());
            println!("{}", serde_json::to_string_pretty(&scope)?);
        }
        ["agents", "scope", id, wanted] => {
            let client = client_row(profile, id)?;
            let had = scope_of(&client).ok_or("the service's answer couldn't be read")?;
            let text = if *wanted == "-" { from_stdin()? } else { (*wanted).to_owned() };
            // "all" is the whole mail again; anything else is the scope's JSON, whole.
            let wanted: inbox_core::scope::Scope = if text.trim() == "all" {
                inbox_core::scope::Scope::default()
            } else {
                serde_json::from_str(&text).map_err(|e| format!("the scope isn't JSON like {{\"allowed_accounts\":[\"ID\"],\"allowed_splits\":[\"feed\"],\"blocked_senders\":[\"hr@example.com\"],\"exclude_queries\":[\"subject:payroll\"]}} (or the word all): {e}"))?
            };
            let wanted = wanted.normalized()?;
            // Showing an agent more is the person's to do, typed at a terminal; less needs no asking.
            if !wanted.narrows(&had) {
                confirm_words(id, &format!("Let {id} see more mail on this Mac ({})?", wanted.summary()))?;
            }
            let row = call(profile, "PUT", &format!("/api/agents/clients/{id}"), Some(&json!({ "scope": wanted })))?;
            let now = scope_of(&row).ok_or("the service's answer couldn't be read")?;
            println!("client={id} scope={:?}", now.summary());
            println!("{}", serde_json::to_string_pretty(&now)?);
        }
        ["agents", "forget", id] => return Err(format!("forgetting {id} removes it and what it was allowed: run \"inboxctl agents forget {id} --confirm\" if that is what you mean. Nothing was changed.").into()),
        ["agents", "forget", id, "--confirm"] => {
            call(profile, "DELETE", &format!("/api/agents/clients/{id}"), None)?;
            println!("forgot client={id} (a limit on which mail it may see stays for when it comes back)");
        }
        _ => return Err("agents | agents allow|stop CLIENT send|manage | agents scope CLIENT [JSON|all|-] | agents forget CLIENT --confirm | help [GROUP] | control NAME [JSON|-] | tool NAME [JSON|-] | mcp".into()),
    }
    Ok(())
}

/// One client's row from the service, by its id.
fn client_row(profile: &Path, id: &str) -> Result<Value> {
    let view = call(profile, "GET", "/api/agents", None)?;
    view.get("clients").and_then(Value::as_array).and_then(|clients| clients.iter().find(|client| client.get("id").and_then(Value::as_str) == Some(id)).cloned()).ok_or_else(|| format!("no agent {id:?} has connected to this Mac; \"inboxctl agents\" lists the ones that have").into())
}

/// A client row's data scope; all mail when the row names none.
fn scope_of(client: &Value) -> Option<inbox_core::scope::Scope> {
    match client.get("scope") {
        None | Some(Value::Null) => Some(inbox_core::scope::Scope::default()),
        Some(scope) => serde_json::from_value(scope.clone()).ok(),
    }
}

/// The person, at a terminal, types the client's name: nothing else allows it here.
fn confirm(id: &str, tier: &str) -> Result<()> {
    let what = if tier == "send" { "send mail" } else { "change your setup (accounts, other Macs, remote access, and hooks that run commands as you)" };
    confirm_words(id, &format!("Allow {id} to {what} from this Mac?"))
}

/// The question, answered by typing the client's name at a terminal.
fn confirm_words(id: &str, question: &str) -> Result<()> {
    if !std::io::stdin().is_terminal() {
        return Err("allowing an agent is yours to do: run this yourself in Terminal (it asks you to confirm), or use Aplos Mail › Settings › More › AI tools that use your mail. Nothing was changed.".into());
    }
    eprint!("{question} Type {id} to confirm: ");
    std::io::stderr().flush()?;
    let mut typed = String::new();
    std::io::stdin().lock().read_line(&mut typed)?;
    if typed.trim() != id {
        return Err("not confirmed; nothing was changed".into());
    }
    Ok(())
}

/// One tool through this program's own `mcp`, as the client "inboxctl": its answer's JSON, or why
/// it was refused. A tool may be any MCP tool.
fn tool(profile: &Path, name: &str, arguments: Option<&str>) -> Result<()> {
    call_tool(profile, name, arguments, &command_catalog())
}

/// One of the catalog's named controls: the same call, for a name the catalog groups, so a
/// mistyped control is answered as one.
fn control(profile: &Path, name: &str, arguments: Option<&str>) -> Result<()> {
    let catalog = command_catalog();
    if !catalog.iter().any(|definition| field(definition, "name") == Some(name) && field(definition, "x-crypt-group").is_some()) {
        return Err(format!("no control named {name:?}; run \"inboxctl help\" for the groups").into());
    }
    call_tool(profile, name, arguments, &catalog)
}

/// The catalog's groups, or one group's controls: each name, its arguments, what it is for and the
/// tier it needs, on stdout (no service, no pager).
fn help(group: Option<&str>, full: bool) -> Result<()> {
    let catalog = command_catalog();
    let groups = group_names(&catalog);
    let Some(group) = group else {
        println!("usage: inboxctl help GROUP | inboxctl control NAME [JSON|-]");
        for name in groups {
            let controls = catalog.iter().filter(|definition| field(definition, "x-crypt-group") == Some(name)).count();
            println!("group={name} controls={controls}");
        }
        return Ok(());
    };
    if !groups.contains(&group) {
        return Err(format!("no group {group:?}; groups: {}", groups.join(", ")).into());
    }
    let definitions = catalog.iter().filter(|definition| field(definition, "x-crypt-group") == Some(group));
    if full {
        println!("{}", serde_json::to_string(&definitions.collect::<Vec<_>>())?);
        return Ok(());
    }
    println!("group={group}");
    for definition in definitions {
        let Some(name) = field(definition, "name") else { continue };
        println!("name={name} tier={}", field(definition, "x-crypt-tier").unwrap_or("unknown"));
        if let Some(description) = field(definition, "description") {
            println!("  {description}");
        }
        println!("  args={}", arguments(definition.get("inputSchema").unwrap_or(&Value::Null)));
    }
    Ok(())
}

/// The catalog's groups, each once, in its order.
fn group_names(catalog: &[Value]) -> Vec<&str> {
    let mut groups: Vec<&str> = Vec::new();
    for definition in catalog {
        if let Some(group) = field(definition, "x-crypt-group")
            && !groups.contains(&group)
        {
            groups.push(group);
        }
    }
    groups
}

/// A schema's arguments as `name:type` (` required` when it must be there), or `none`; an enum's
/// values follow its type.
fn arguments(schema: &Value) -> String {
    let Some(properties) = schema.get("properties").and_then(Value::as_object).filter(|properties| !properties.is_empty()) else {
        return "none".to_owned();
    };
    let required = schema.get("required").and_then(Value::as_array);
    properties
        .iter()
        .map(|(name, property)| {
            let kind = match property.get("type") {
                Some(Value::String(kind)) => kind.clone(),
                Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("|"),
                _ => "any".to_owned(),
            };
            let word = |value: &Value| value.as_str().map_or_else(|| value.to_string(), str::to_owned);
            let kind = match property.get("enum").and_then(Value::as_array) {
                Some(values) => format!("{kind}({})", values.iter().map(word).collect::<Vec<_>>().join("|")),
                None => kind,
            };
            let required = required.is_some_and(|required| required.iter().any(|key| key.as_str() == Some(name.as_str())));
            format!("{name}:{kind}{}", if required { " required" } else { "" })
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// One string field of a definition, as the catalog writes it.
fn field<'a>(definition: &'a Value, key: &str) -> Option<&'a str> {
    definition.get(key).and_then(Value::as_str)
}

/// Whether a tool's arguments can hold a credential, so they are read only from stdin: a write-only
/// field anywhere, a property named for one, or the raw `run_command` and `service`, whose fields
/// are any command's or route's.
fn stdin_only(catalog: &[Value], name: &str) -> bool {
    matches!(name, "run_command" | "service")
        || catalog.iter().filter(|definition| field(definition, "name") == Some(name)).any(holds_secret)
}

fn holds_secret(definition: &Value) -> bool {
    definition.get("inputSchema").is_some_and(schema_secret)
}

/// A schema at any depth: a write-only field, or a property named for a credential.
fn schema_secret(schema: &Value) -> bool {
    match schema {
        Value::Object(map) => {
            map.get("writeOnly").and_then(Value::as_bool).unwrap_or(false)
                || map.get("properties").and_then(Value::as_object).is_some_and(|properties| {
                    properties.iter().any(|(name, property)| secret_name(name) || schema_secret(property))
                })
                || map.iter().filter(|(key, _)| key.as_str() != "properties").any(|(_, value)| schema_secret(value))
        }
        Value::Array(items) => items.iter().any(schema_secret),
        _ => false,
    }
}

/// Whether a field's name says it holds a credential, whatever its schema calls it.
fn secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("password")
        || name.contains("secret")
        || name.contains("credential")
        || name.contains("redirect")
        || name.contains("token")
        || name.contains("oauth")
        || name == "code"
        || name.ends_with("_code")
}

/// The arguments `-` reads: one JSON value, bounded as the service bounds one MCP message, and
/// so not in this Mac's process list.
fn from_stdin() -> Result<String> {
    let mut text = String::new();
    std::io::stdin().take(STDIN_LIMIT + 1).read_to_string(&mut text)?;
    if text.len() as u64 > STDIN_LIMIT {
        return Err(format!("the arguments on stdin are over {STDIN_LIMIT} bytes").into());
    }
    Ok(text)
}

/// One call: a credential-bearing definition's arguments only from stdin; the request is the one
/// `tool` always sent.
fn call_tool(profile: &Path, name: &str, arguments: Option<&str>, catalog: &[Value]) -> Result<()> {
    let arguments: Value = match arguments {
        Some("-") => serde_json::from_str(&from_stdin()?).map_err(|e| format!("the arguments on stdin aren't JSON: {e}"))?,
        Some(_) if stdin_only(catalog, name) => {
            return Err(format!("{name}'s arguments can hold a credential, so they are read only from stdin: pass - and write the JSON there. Nothing was changed.").into());
        }
        Some(text) => serde_json::from_str(text).map_err(|e| format!("the arguments aren't JSON: {e}"))?,
        None => json!({}),
    };
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {
            "name": name, "arguments": arguments,
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": { "name": "inboxctl", "version": env!("CARGO_PKG_VERSION") },
                "io.modelcontextprotocol/clientCapabilities": {},
            },
        },
    });
    let mut child = Command::new(std::env::current_exe()?).arg("--profile").arg(profile).args(["mcp", "--client", "inboxctl"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        writeln!(stdin, "{request}")?;
    }
    let mut line = String::new();
    if let Some(stdout) = child.stdout.take() {
        std::io::BufReader::new(stdout).read_line(&mut line)?;
    }
    let _status = child.wait()?;
    let answer: Value = serde_json::from_str(&line).map_err(|_| "no answer from Aplos Mail's service")?;
    if let Some(error) = answer.get("error") {
        return Err(error.get("message").and_then(Value::as_str).unwrap_or("refused").to_owned().into());
    }
    let result = answer.get("result").cloned().unwrap_or(Value::Null);
    let text = result.pointer("/content/0/text").and_then(Value::as_str).unwrap_or("");
    if result.get("isError").and_then(Value::as_bool).unwrap_or(false) {
        return Err(text.to_owned().into());
    }
    match result.get("structuredContent") {
        Some(structured) => println!("{}", serde_json::to_string_pretty(structured)?),
        None => println!("{text}"),
    }
    Ok(())
}
