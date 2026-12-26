//! Actions: buttons the person adds to the app (Ryan: "extend buttons on emails… send it to an
//! OpenCode session… command K"). Declared in `<profile>/actions.json` in the providers'
//! declared-actions vocabulary (docs/adapters-design.md §6: an id, a version, a name, a target —
//! one conversation or a selection — and an effect), plus where each shows and what it runs (a
//! command, a loopback URL, an OpenCode session: `run::Target`). Two are built in: "Send to
//! OpenCode" and "Copy as Markdown". The app lists them in ⌘K, a row's right-click menu and the
//! reader's More, and runs one with `POST /api/agents/actions/{id}/run`; the conversations go as
//! JSON, and one line comes back to show.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Extension, Path as UrlPath, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use inbox_api::{Answer, Command, LocalClock};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::run::{OpenCodeTarget, Outcome, Target, check, run};
use super::tools::{CallError, Caller, call as tool_call, ok, refusal};
use super::{Agents, Tier, agents, ask};
use crate::http::{Arrival, Served, allow_local, empty, error, read};

/// The actions, in a profile; the file is written beside itself and renamed in.
const FILE: &str = "actions.json";
/// The most actions a file may declare, and the most conversations one press may run for.
const ACTIONS: usize = 30;
const CONVERSATIONS: usize = 50;
/// What an OpenCode action says when it can't run, and what a read that failed says.
const CONNECT: &str = "Connect OpenCode in Settings › Sorting and AI first.";
const UNREAD: &str = "Aplos Mail couldn't read that conversation.";
/// What a copy answers, and what an actions.json that isn't one says.
const COPIED: &str = "Copied as Markdown.";
const SHAPE: &str = r#"actions.json is a list of actions: {"actions":[…]}."#;
/// What an action's id may be, as one sentence for a file that gives another.
const ID: &str = r#"An action's id is 3 to 64 characters of a–z, 0–9, "." and "-", with a "." in it; ids starting with "inbox." are Aplos Mail's own."#;

/// One action, as actions.json writes it and as the app has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    /// Its name in a file, and what the app runs it by.
    id: String,
    /// A whole number from 1; 1 when its file gives none.
    #[serde(default = "version_one")]
    version: u16,
    /// What the button says.
    name: String,
    target: Scope,
    effect: Effect,
    /// Where it shows: ⌘K, a conversation's right-click menu, the open conversation's More.
    #[serde(default = "everywhere")]
    show: Vec<Show>,
    run: Run,
    /// A key that runs it on the row under the pointer, or the picks: a letter or digit, alone or
    /// with ⇧ or ⇧⌘, kept as "t", "shift+t" or "cmd+shift+t" (`key_of`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    /// A button under the pointer beside Done and Remind me; the app shows the first two.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    hover: bool,
    /// What that button says when the name is longer: 14 characters at most.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

/// What an action works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    /// One conversation.
    Entry,
    /// One conversation or more.
    Selection,
}

/// What an action does to the mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Effect {
    /// Changes nothing.
    Read,
    /// Changes mail, which Inbox's undo takes back.
    DesiredSet,
    /// Can't be put back; Inbox doesn't run one from a file.
    Irreversible,
    /// Submits something; Inbox doesn't run one from a file.
    Submit,
}

/// Where an action shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Show {
    Menu,
    Row,
    Reader,
}

/// What an action runs: what its file names, or the app's clipboard for "Copy as Markdown", which
/// no file may name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Run {
    Target(Target),
    CopyMarkdown,
}

impl<'de> serde::Deserialize<'de> for Run {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Run, D::Error> {
        Target::deserialize(deserializer).map(Run::Target)
    }
}

impl serde::Serialize for Run {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Run::Target(target) => target.serialize(serializer),
            // The clipboard is Inbox's own; a file that said it would be one Inbox couldn't read.
            Run::CopyMarkdown => Err(serde::ser::Error::custom("the clipboard is built in")),
        }
    }
}

/// An action's version when its file gives none.
fn version_one() -> u16 {
    1
}

/// An action shows everywhere when its file doesn't say.
fn everywhere() -> Vec<Show> {
    vec![Show::Menu, Show::Row, Show::Reader]
}

/// GET /api/agents/actions (local): every action the app may show, built-in ones first.
pub(crate) async fn list_route(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let Some(agents) = agents() else { return empty(StatusCode::NOT_FOUND) };
    crate::http::json(StatusCode::OK, &view(&served, &agents).await)
}

/// What the app sends when the person presses an action: the conversations it was pressed on.
#[derive(Deserialize)]
struct Pressed {
    conversations: Vec<String>,
}

/// What a press answers: whether it ran, one line to show, and the copy's text.
#[derive(Serialize)]
struct Ran {
    ok: bool,
    result: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    copy: Option<String>,
}

/// POST /api/agents/actions/{id}/run (local) `{"conversations":[ids]}`: runs one, once.
pub(crate) async fn run_route(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, UrlPath(id): UrlPath<String>, body: Body) -> Response {
    if let Err(response) = allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let Some(agents) = agents() else { return empty(StatusCode::NOT_FOUND) };
    let bytes = match read(body, 64 * 1024, Duration::from_secs(10)).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    let Ok(pressed) = serde_json::from_slice::<Pressed>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "conversations");
    };
    if pressed.conversations.is_empty() || pressed.conversations.len() > CONVERSATIONS {
        return error(StatusCode::BAD_REQUEST, "conversations");
    }
    // A file with a problem is left out whole: what it names isn't one the app shows.
    let loaded = load(&agents.profile);
    let Some(action) = builtin().into_iter().chain(loaded.actions).find(|action| action.id == id) else {
        return empty(StatusCode::NOT_FOUND);
    };
    if action.target == Scope::Entry && pressed.conversations.len() > 1 {
        return error(StatusCode::BAD_REQUEST, "one");
    }
    if matches!(action.run, Run::Target(Target::Opencode(_))) && !connected(&served).await {
        return crate::http::json(StatusCode::OK, &Ran { ok: false, result: CONNECT.to_owned(), copy: None });
    }
    // The same reader the agents' own read_conversation tool goes through: one answer for both.
    let caller = Caller { client: "inbox".into(), row: "inbox".into(), name: "Aplos Mail".into(), scope: inbox_core::scope::Scope::default() };
    let mut conversations = Vec::new();
    for conversation in &pressed.conversations {
        let answer = match tool_call(&served, &agents, &caller, "read_conversation", json!({ "conversation": conversation, "max_chars": 20000 })).await {
            Ok(answer) => answer,
            Err(_) => return crate::http::json(StatusCode::OK, &Ran { ok: false, result: UNREAD.to_owned(), copy: None }),
        };
        if answer.get("isError").and_then(Value::as_bool).unwrap_or(false) {
            return crate::http::json(StatusCode::OK, &Ran { ok: false, result: words(&answer).unwrap_or_else(|| UNREAD.to_owned()), copy: None });
        }
        let Some(content) = answer.get("structuredContent") else {
            return crate::http::json(StatusCode::OK, &Ran { ok: false, result: UNREAD.to_owned(), copy: None });
        };
        conversations.push(content.clone());
    }
    let markdown = markdown(&conversations);
    match &action.run {
        Run::CopyMarkdown => crate::http::json(StatusCode::OK, &Ran { ok: true, result: COPIED.to_owned(), copy: Some(markdown) }),
        Run::Target(target) => {
            let text = match target {
                Target::Opencode(OpenCodeTarget { prompt: Some(prompt), .. }) if !prompt.trim().is_empty() => format!("{prompt}\n\n{markdown}"),
                _ => markdown,
            };
            // A press is one intent: its key is its own, so nothing tried it before and nothing tries
            // it again by itself.
            let Some(key) = press_key(&action.id) else {
                return empty(StatusCode::INTERNAL_SERVER_ERROR);
            };
            let payload = json!({ "action": action.id, "version": action.version, "conversations": conversations });
            let ran = match run(target, &payload, &text, &key).await {
                Outcome::Done(line) => Ran { ok: true, result: line, copy: None },
                Outcome::Failed(line) | Outcome::NotDelivered(line) => Ran { ok: false, result: line, copy: None },
            };
            crate::http::json(StatusCode::OK, &ran)
        }
    }
}

/// list_actions and set_actions.
pub(crate) fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "list_actions",
            "title": "List actions",
            "description": "The buttons the person has in Aplos Mail's ⌘K, conversation menus and reader, built-in ones first.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "set_actions",
            "title": "Set actions",
            "description": r#"Replaces the person's own actions; Aplos Mail's built-in ones stay. Each shows where "show" says and runs only when the person presses it. An action can run a command on this Mac, which is why it needs the person's permission."#,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "actions": {
                        "type": "array",
                        "maxItems": 30,
                        "description": "Every action, in place of the ones the person has.",
                        "items": action_schema(),
                    }
                },
                "required": ["actions"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true }
        }),
    ]
}

/// Runs one of this file's tools; None when `name` isn't one of them.
pub(crate) async fn call(served: &Served, agents: &Agents, caller: &Caller, name: &str, arguments: &Value) -> Option<Result<Value, CallError>> {
    Some(match name {
        "list_actions" => Ok(ok(view(served, agents).await)),
        "set_actions" => set_actions(served, agents, caller, arguments).await,
        _ => return None,
    })
}

/// set_actions: the person's own actions replaced, for a client the person allowed to change the
/// setup. They're checked as actions.json is read, so a file the person writes and one an agent sets
/// are held to the same rules.
async fn set_actions(served: &Served, agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    if !agents.clients.allows(&caller.client, Tier::Manage) {
        return Ok(refusal(format!("Changing the setup is off for {} on this Mac. The person can allow it in Aplos Mail › Settings › More › AI tools that use your mail.", caller.name)));
    }
    if arguments.get("actions").is_none() {
        return Err(CallError::Invalid("actions is needed.".into()));
    }
    let actions = parse(arguments).map_err(CallError::Invalid)?;
    let Ok(bytes) = serde_json::to_vec_pretty(&json!({ "actions": actions })) else {
        return Ok(refusal("The actions couldn't be saved on this Mac."));
    };
    if write(&agents.profile.join(FILE), &bytes).is_err() {
        return Ok(refusal("The actions couldn't be saved on this Mac."));
    }
    Ok(ok(view(served, agents).await))
}

/// Every action, built-in ones first, with the file's problem when its actions are left out: what
/// GET /api/agents/actions and list_actions answer.
async fn view(served: &Served, agents: &Agents) -> Value {
    let loaded = load(&agents.profile);
    let opencode = connected(served).await;
    let rows = builtin()
        .iter()
        .map(|action| row(action, true, opencode))
        .chain(loaded.actions.iter().map(|action| row(action, false, opencode)))
        .collect::<Vec<_>>();
    let mut out = json!({ "actions": rows });
    if let Some(problem) = &loaded.problem {
        out["problem"] = json!(problem);
    }
    out
}

/// One action as the app lists it: what it is, where it shows, what it runs, and whether it can.
fn row(action: &Action, built_in: bool, opencode: bool) -> Value {
    let kind = kind(&action.run);
    let available = kind != "opencode" || opencode;
    let mut out = json!({
        "id": action.id,
        "version": action.version,
        "name": action.name,
        "target": action.target,
        "effect": action.effect,
        "show": action.show,
        "kind": kind,
        "available": available,
    });
    if built_in {
        out["builtin"] = json!(true);
    }
    if let Some(key) = &action.key {
        out["key"] = json!(key);
    }
    if action.hover {
        out["hover"] = json!(true);
    }
    if let Some(label) = &action.label {
        out["label"] = json!(label);
    }
    if !available {
        out["why"] = json!(CONNECT);
    }
    out
}

/// What an action runs, as the app names it: "opencode", "command", "url" or "copy".
fn kind(run: &Run) -> &'static str {
    match run {
        Run::Target(Target::Command(_)) => "command",
        Run::Target(Target::Url(_)) => "url",
        Run::Target(Target::Opencode(_)) => "opencode",
        Run::CopyMarkdown => "copy",
    }
}

/// The two actions Inbox always has, first in every list: not in the file, and not changeable.
fn builtin() -> Vec<Action> {
    vec![
        Action {
            id: "inbox.send-to-opencode".to_owned(),
            version: 1,
            name: "Send to OpenCode".to_owned(),
            target: Scope::Selection,
            effect: Effect::Read,
            show: everywhere(),
            run: Run::Target(Target::Opencode(OpenCodeTarget { session: "new".to_owned(), prompt: Some("The person sent you this from Aplos Mail.".to_owned()) })),
            key: None,
            // Under the pointer once OpenCode is connected (it's offered only then).
            hover: true,
            label: Some("OpenCode".to_owned()),
        },
        Action {
            id: "inbox.copy-markdown".to_owned(),
            version: 1,
            name: "Copy as Markdown".to_owned(),
            target: Scope::Selection,
            effect: Effect::Read,
            show: everywhere(),
            run: Run::CopyMarkdown,
            key: None,
            hover: false,
            label: None,
        },
    ]
}

/// Whether the person pressed Connect in Settings › AI: an action that sends to OpenCode is
/// available only then, as a hook's is used only then.
async fn connected(served: &Served) -> bool {
    matches!(ask(served, Command::OpenCodeStatus).await, Ok(Answer::OpenCode(status)) if status.on)
}

/// The conversations as Markdown: what "Copy as Markdown" puts on the clipboard and what an OpenCode
/// session is sent, under each conversation's subject, one message after another.
fn markdown(conversations: &[Value]) -> String {
    let clock = LocalClock::now();
    let mut out = String::new();
    for conversation in conversations {
        out.push_str("# ");
        out.push_str(field(conversation, "subject"));
        out.push_str("\n\n");
        for (at, message) in conversation.get("messages").and_then(Value::as_array).into_iter().flatten().enumerate() {
            if at > 0 {
                out.push_str("---\n\n");
            }
            let from = &message["from"];
            out.push_str("**");
            out.push_str(who(from));
            out.push_str("** <");
            out.push_str(field(from, "address"));
            out.push_str("> · ");
            out.push_str(&said(&clock, field(message, "date")));
            out.push('\n');
            let to = message.get("to").and_then(Value::as_array).map(|people| people.iter().map(who).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            if !to.is_empty() {
                out.push_str("To: ");
                out.push_str(&to);
                out.push('\n');
            }
            out.push('\n');
            match message.get("text").and_then(Value::as_str).filter(|text| !text.is_empty()) {
                // Mail's own line ends are CRLF; Markdown on this Mac's clipboard has LF.
                Some(text) => out.push_str(text.replace("\r\n", "\n").trim_end()),
                None => out.push_str("(No text)"),
            }
            out.push('\n');
            for file in message.get("attachments").and_then(Value::as_array).into_iter().flatten() {
                out.push_str("Attachment: ");
                out.push_str(&file_name(field(file, "name"), field(file, "original_name")));
                out.push('\n');
            }
            out.push('\n');
        }
    }
    out
}

/// A person as Markdown shows them: their name, or their address when the name is empty.
fn who(person: &Value) -> &str {
    let name = field(person, "name");
    if name.is_empty() { field(person, "address") } else { name }
}

/// A field's text, or "" when it isn't there.
fn field<'a>(value: &'a Value, name: &str) -> &'a str {
    value.get(name).and_then(Value::as_str).unwrap_or_default()
}

/// A file's name as the reader shows it: the sender's own when there is one, on one line (the
/// reader's `file_name`, which this crate can't call), else the name it's kept under.
fn file_name(name: &str, original: &str) -> String {
    let raw = if original.trim().is_empty() { name } else { original };
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{feff}'))
        .collect();
    if clean.trim().is_empty() { name.to_owned() } else { clean }
}

/// A date as the reader says it ("Monday, November 30, 2026 at 12:11 AM"): the clock's
/// `print_date` of the RFC 3339 instant the tools carry, or the date as it came.
fn said(clock: &LocalClock, date: &str) -> String {
    match instant(date) {
        Some(ms) => clock.print_date(ms),
        None => date.to_owned(),
    }
}

/// The instant an RFC 3339 UTC date names, in Unix milliseconds: "2026-11-30T05:11:19Z".
fn instant(date: &str) -> Option<i64> {
    let (day, time) = date.strip_suffix('Z')?.split_once('T')?;
    let mut d = day.split('-');
    let (year, month, mday) = (d.next()?.parse::<i64>().ok()?, d.next()?.parse::<u32>().ok()?, d.next()?.parse::<u32>().ok()?);
    let mut t = time.split(':').map(|n| n.parse::<i64>().ok());
    let (hour, minute, second) = (t.next()??, t.next()??, t.next()??);
    Some((inbox_core::time::days_from_civil(year, month, mday) * 86_400 + hour * 3_600 + minute * 60 + second) * 1_000)
}

/// What a tool's answer says, as the one line the app shows.
fn words(answer: &Value) -> Option<String> {
    answer.get("content")?.as_array()?.first()?.get("text")?.as_str().map(str::to_owned)
}

/// This press's own key: "action|<id>|" and 16 random hex characters, so no try before it is this
/// one and nothing tries it again by itself.
fn press_key(id: &str) -> Option<String> {
    use std::fmt::Write as _;
    let mut bytes = [0u8; 8];
    SystemRandom::new().fill(&mut bytes).ok()?;
    let mut key = format!("action|{id}|");
    for byte in bytes {
        let _ignored = write!(key, "{byte:02x}");
    }
    Some(key)
}

/// A profile's actions as read: the ones that can run, and why none can.
struct Loaded {
    actions: Vec<Action>,
    problem: Option<String>,
}

/// Reads a profile's actions: the ones that can run, and why none can.
fn load(profile: &Path) -> Loaded {
    let bytes = match std::fs::read(profile.join(FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Loaded { actions: Vec::new(), problem: None },
        Err(_) => return Loaded { actions: Vec::new(), problem: Some("actions.json couldn't be read.".to_owned()) },
    };
    let actions = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) => parse(&value),
        Err(error) => Err(format!("actions.json isn't valid: {error}.")),
    };
    match actions {
        Ok(actions) => Loaded { actions, problem: None },
        Err(problem) => Loaded { actions: Vec::new(), problem: Some(problem) },
    }
}

/// The actions an actions.json value names, or one sentence saying what and where. Each action is
/// read by itself, so a problem names the one that has it, and every rule the app relies on is
/// checked here too: an id it can run, a name it can show, a run that can work, no two with one id.
fn parse(value: &Value) -> Result<Vec<Action>, String> {
    let Some(file) = value.as_object() else { return Err(SHAPE.to_owned()) };
    if let Some(key) = file.keys().find(|key| key.as_str() != "actions") {
        return Err(format!(r#"actions.json has no "{key}"; it takes "actions"."#));
    }
    let Some(items) = file.get("actions").and_then(Value::as_array) else { return Err(SHAPE.to_owned()) };
    let mut actions: Vec<Action> = Vec::new();
    for (index, value) in items.iter().enumerate() {
        let place = place(index, value);
        if index >= ACTIONS {
            return Err(format!("{place}: Only {ACTIONS} actions can be added."));
        }
        let action = serde_json::from_value::<Action>(value.clone()).map_err(|error| format!("{place}: {error}."))?;
        if !id_ok(&action.id) {
            return Err(format!("{place}: {ID}"));
        }
        if actions.iter().any(|had| had.id == action.id) {
            return Err(format!("{place}: An action's id must be different from every other action's."));
        }
        if action.name.trim().is_empty() || action.name.chars().count() > 60 {
            return Err(format!("{place}: An action's name must be 1 to 60 characters."));
        }
        if action.name.chars().any(char::is_control) {
            return Err(format!("{place}: An action's name can't have control characters."));
        }
        if action.version == 0 {
            return Err(format!("{place}: An action's version is 1 to 65535."));
        }
        if action.show.is_empty() {
            return Err(format!(r#"{place}: An action shows in at least one of "menu", "row" or "reader"."#));
        }
        // Inbox runs a declared action only when what it does can be put back.
        let unsupported = match action.effect {
            Effect::Read | Effect::DesiredSet => None,
            Effect::Irreversible => Some("irreversible"),
            Effect::Submit => Some("submit"),
        };
        if let Some(effect) = unsupported {
            return Err(format!("{place}: Aplos Mail runs actions that read or change what can be put back; this one is {effect}."));
        }
        if let Run::Target(target) = &action.run
            && let Err(why) = check(target)
        {
            return Err(format!("{place}: {why}"));
        }
        let mut action = action;
        if let Some(label) = &action.label
            && (label.trim().is_empty() || label.chars().count() > LABEL || label.chars().any(char::is_control))
        {
            return Err(format!("{place}: An action's label is 1 to {LABEL} characters."));
        }
        if action.hover && action.label.is_none() && action.name.chars().count() > LABEL {
            return Err(format!("{place}: A button under the pointer needs a label of {LABEL} characters at most; its name is longer."));
        }
        if let Some(text) = action.key.take() {
            let key = key_of(&text).map_err(|why| format!("{place}: {why}"))?;
            if let Some(what) = reserved(&key) {
                return Err(format!("{place}: {} is Aplos Mail's own key for {what}.", shown(&key)));
            }
            if let Some(other) = actions.iter().find(|had| had.key.as_deref() == Some(key.as_str())) {
                return Err(format!("{place}: {} is already the key for {:?}.", shown(&key), other.name));
            }
            action.key = Some(key);
        }
        actions.push(action);
    }
    Ok(actions)
}

/// Where a problem is, as the person sees the action: "Action 2 ("Invoices")", or "Action 2" when
/// it gives no name to show.
fn place(index: usize, value: &Value) -> String {
    match value.get("name").and_then(Value::as_str).map(str::trim) {
        Some(name) if !name.is_empty() => format!("Action {} ({name:?})", index + 1),
        _ => format!("Action {}", index + 1),
    }
}

/// Whether an id is one an action may have: 3 to 64 of a–z, 0–9, "." and "-", with a ".", and not
/// one of the built-ins' ("inbox.").
fn id_ok(id: &str) -> bool {
    (3..=64).contains(&id.len())
        && id.contains('.')
        && !id.starts_with("inbox.")
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
}

/// One action's schema, for set_actions (apart: one json! of it all is past the macro's depth).
fn action_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "minLength": 3, "maxLength": 64, "description": r#"a–z, 0–9, "." and "-", with a "." in it; not starting with "inbox.", which are Aplos Mail's own."# },
            "version": { "type": "integer", "minimum": 1, "maximum": 65535, "default": 1, "description": "A whole number from 1; 1 when left out." },
            "name": { "type": "string", "minLength": 1, "maxLength": 60, "description": "What the button says." },
            "target": { "type": "string", "enum": ["entry", "selection"], "description": r#""entry": one conversation; "selection": one or more."# },
            "effect": { "type": "string", "enum": ["read", "desired_set", "irreversible", "submit"], "description": r#""read" changes nothing; "desired_set" changes mail, which undo takes back. Aplos Mail runs only these two from a file."# },
            "show": { "type": "array", "minItems": 1, "default": ["menu", "row", "reader"], "description": r#""menu" is ⌘K, "row" a conversation's right-click menu, "reader" the open conversation's More; all three when left out."#, "items": { "type": "string", "enum": ["menu", "row", "reader"] } },
            "key": { "type": "string", "description": r#"A key that runs it on the row under the pointer, or the picks: a letter or digit, alone, with "shift+" or "cmd+shift+". Aplos Mail's own keys are refused."# },
            "hover": { "type": "boolean", "default": false, "description": "A button under the pointer beside Done and Remind me; the first two declared show, the rest stay in the menus." },
            "label": { "type": "string", "minLength": 1, "maxLength": 14, "description": "What that button says, when the name is longer than 14 characters." },
            "run": {
                "type": "object",
                "description": "What the action runs.",
                "oneOf": [
                    { "type": "object", "properties": { "command": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "A program and its arguments; the first is its full path. The payload is written to its stdin." } }, "required": ["command"], "additionalProperties": false },
                    { "type": "object", "properties": { "url": { "type": "string", "description": "An http URL on this Mac (127.0.0.1 or [::1]); the payload is POSTed to it." } }, "required": ["url"], "additionalProperties": false },
                    { "type": "object", "properties": { "opencode": { "type": "object", "properties": { "session": { "type": "string", "description": r#"An OpenCode session id (ses_…), or "new"."# }, "prompt": { "type": "string", "maxLength": 4000, "description": "Words to the session before the conversations." } }, "required": ["session"], "additionalProperties": false } }, "required": ["opencode"], "additionalProperties": false }
                ]
            }
        },
        "required": ["id", "name", "target", "effect", "run"],
        "additionalProperties": false
    })
}

/// The most a button under the pointer says.
const LABEL: usize = 14;

/// An action's key as written ("T", "shift+t", "⇧⌘T", "cmd+shift+t"), kept one way: "t",
/// "shift+t" or "cmd+shift+t". The app's keys are a character with ⇧ and ⌘; ⌘ alone is the Mac's
/// menus'.
fn key_of(text: &str) -> Result<String, String> {
    const WHAT: &str = r#"An action's key is a letter or digit, alone or with ⇧ or ⇧⌘ ("t", "shift+t", "cmd+shift+t")."#;
    let lower = text.trim().to_lowercase().replace('⌘', "cmd+").replace('⇧', "shift+");
    let parts: Vec<&str> = lower.split('+').map(str::trim).filter(|part| !part.is_empty()).collect();
    let Some((last, mods)) = parts.split_last() else { return Err(WHAT.to_owned()) };
    let mut chars = last.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else { return Err(WHAT.to_owned()) };
    if !c.is_ascii_lowercase() && !c.is_ascii_digit() {
        return Err(WHAT.to_owned());
    }
    let shift = mods.contains(&"shift");
    let cmd = mods.iter().any(|m| matches!(*m, "cmd" | "command"));
    if mods.iter().any(|m| !matches!(*m, "shift" | "cmd" | "command")) || mods.len() > usize::from(shift) + usize::from(cmd) {
        return Err(WHAT.to_owned());
    }
    match (cmd, shift) {
        (true, false) => Err("⌘ with a key is the Mac's menus'; use ⇧⌘, ⇧ or the key alone.".to_owned()),
        (true, true) => Ok(format!("cmd+shift+{c}")),
        (false, true) => Ok(format!("shift+{c}")),
        (false, false) => Ok(c.to_string()),
    }
}

/// A kept key as the app shows it: "T", "⇧T", "⇧⌘T".
fn shown(key: &str) -> String {
    let c = key.rsplit('+').next().unwrap_or(key).to_uppercase();
    match (key.starts_with("cmd+"), key.contains("shift+")) {
        (true, _) => format!("⇧⌘{c}"),
        (false, true) => format!("⇧{c}"),
        (false, false) => c,
    }
}

/// What Inbox's own keys do (apps/desktop/src/mail/commands.rs and docs/style.md's Keys), for a
/// kept key: an action never takes one of them.
fn reserved(key: &str) -> Option<&'static str> {
    Some(match key {
        "o" => "Open",
        "r" => "Reply",
        "a" => "Reply all",
        "f" => "Forward",
        "c" => "New message",
        "e" => "Mark done",
        "h" | "b" => "Remind me",
        "s" => "Star",
        "u" | "shift+u" => "Read or unread",
        "z" => "Undo",
        "j" => "Next",
        "k" => "Previous",
        "g" => "going to a place (G then a letter)",
        "l" => "Label",
        "v" => "Move",
        "x" => "Select",
        "n" => "Next message",
        "p" => "Previous message",
        "i" => "Message details",
        "q" => "Quoted text",
        "y" | "m" | "d" => "answering an invitation",
        "1" | "2" | "3" => "a short reply",
        "shift+e" => "Back to the inbox",
        "shift+z" | "cmd+shift+z" => "Redo",
        "shift+j" | "shift+k" => "selecting more",
        "shift+c" => "copying the sender's address",
        "shift+n" => "the first new message",
        "shift+l" => "the newest message",
        "cmd+shift+c" => "Add Cc and Bcc",
        "cmd+shift+n" => "Check for new mail",
        "cmd+shift+3" | "cmd+shift+4" | "cmd+shift+5" => "the Mac's screenshots",
        _ => return None,
    })
}

/// Writes a file beside itself, flushed, and renames it in: a crash leaves the old one whole.
fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(&tmp).and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))?;
    inbox_platform::atomic_replace(&tmp, path)
}
