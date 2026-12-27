//! Hooks: when something happens to mail, run something — a command, a POST to a URL, or a prompt
//! to an OpenCode session.
//! They're written in `<profile>/hooks.json` (by the person, or by an agent through upsert_hook
//! when it may change the setup). There are none until one is written: nothing runs by default.
//! Each fires once per event, with a small log in `<profile>/hooks-log.json`.
//!
//! What a hook can wait for (`inbox_core::hooks::EventKind`), and where each comes from:
//!
//! - mail.arrived: the engine's arrivals feed (NewMail): unread mail that came into an inbox after
//!   its account first caught up, never the person's own. A message is an arrival only on the Mac
//!   that fetched it from its server, so with several Macs a hook fires on exactly one of them.
//! - mail.sent and mail.replied: the engine's durable event feed (WatchEvents): a message the
//!   account's server accepted. A reply fires both.
//! - mail.opened, mail.archived, mail.deleted, mail.starred, mail.labeled, mail.snoozed: what a
//!   command that passed through this service did (`inbox_engine::hooks`, tapped at the hub),
//!   whoever asked it: the app, another device, or an agent.
//!
//! Nothing here is ever waited on by the app or by sync: the hub drops a signal when this worker
//! is behind, the worker runs at most four hooks at once, and each run is stopped after 15 seconds.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use inbox_api::{Answer, Arrival, Command, Key, SplitRead};
use inbox_core::hooks::{EventKind, Facts, When, split_of};
use inbox_engine::hooks::{Did, Signal, Which};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::run::{Limits, OpenCodeTarget, Outcome, Report, Target, check_allow_urls, check_within, run_within};
use super::scope::Guard;
use super::tools::{CallError, Caller, iso, ok, refusal};
use super::{Agents, Tier, ask};
use crate::http::Served;

/// The hooks and their log, in a profile; each is written beside itself and renamed in.
const FILE: &str = "hooks.json";
const LOG: &str = "hooks-log.json";
/// The most hooks that can run, the ended firings the log keeps, the runs hook_runs answers, and
/// what one look may do.
const HOOKS: usize = 50;
const LOGGED: usize = 200;
const RUNS: usize = 50;
const EACH_LOOP: usize = 10;
const AT_ONCE: usize = 4;
/// How often the feeds and the file are looked at.
const EVERY: Duration = Duration::from_secs(3);
/// The longest one hook's command or POST may take.
const LIMIT: Duration = Duration::from_secs(15);
/// How long after a try that provably didn't arrive the next one waits, by try: 30 s, 2 min,
/// 10 min, 1 h, 6 h. A sixth gives up.
const RETRIES: [u64; 5] = [30, 120, 600, 3_600, 21_600];
/// A firing that waits for OpenCode tries again each minute, for a day, and then gives up.
const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * 60 * 1000;
/// What a firing says while it waits, and when it can go no further.
const WAITING: &str = "Waits for Settings › Sorting and AI: Connect.";
const UNCONNECTED: &str = "OpenCode wasn't connected.";
const UNSURE: &str = "Not sure it ran; it won't run again by itself.";
const OFF: &str = "Stopped: the hook is off.";
/// What a hooks.json that isn't one says.
const SHAPE: &str = r#"hooks.json is a list of hooks: {"hooks":[…]}."#;

/// One hook, as hooks.json writes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hook {
    name: String,
    /// The events it fires on; new mail alone when its file names none.
    #[serde(default = "arrived")]
    on: Vec<EventKind>,
    /// Every part given must match; none matches every event of its kinds.
    #[serde(default)]
    when: When,
    run: Target,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    off: bool,
    /// The agent that wrote it (its client id), when one did: the hook hears only of mail that
    /// agent may see, and an agent with limited access changes only its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
}

fn arrived() -> Vec<EventKind> {
    vec![EventKind::Arrived]
}

/// One firing: one hook, on one event, once. Its hook's name and its own id are what it is known
/// by, so an event that comes back in a feed never sets it off again.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Firing {
    hook: String,
    /// What happened; new mail for a firing logged before hooks knew of anything else.
    #[serde(default = "new_mail")]
    event: EventKind,
    /// The firing's own id: new mail's is its message's id (empty in a log written before there
    /// were other events), any other event's is made when it fires.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    id: String,
    conversation: String,
    /// The conversation's account, as the payload's key has it.
    #[serde(default)]
    account: String,
    /// The message, where the event is about one (new mail, a send); empty otherwise.
    message: String,
    subject: String,
    from: String,
    /// The sender's address, when they gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    /// The message's first line, as the payload gives it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    preview: String,
    /// When it first fired, Unix ms.
    at_ms: i64,
    /// When the message arrived here, Unix ms: the payload's "arrived" (new mail only).
    #[serde(default)]
    arrived_ms: i64,
    #[serde(default)]
    unread: bool,
    /// The inbox split the conversation is in, or was in when it left the inbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    split: Option<String>,
    /// mail.labeled: the label or folder's mailbox id, and its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    /// mail.snoozed: when it comes back, Unix ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    until_ms: Option<i64>,
    /// mail.sent and mail.replied: who it went to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    to: Vec<String>,
    /// A synthetic event test_hook made: no mail was touched.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    test: bool,
    state: State,
    #[serde(default)]
    tries: u32,
    /// When to try again, for a firing that is retrying or waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_ms: Option<i64>,
    /// One line saying how it went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<String>,
    /// A command's exit code, what a URL answered, and how long the last try took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    /// The start of what a command wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<String>,
}

fn new_mail() -> EventKind {
    EventKind::Arrived
}

impl Firing {
    /// What the firing is known by within its hook.
    fn key(&self) -> &str {
        if self.id.is_empty() { &self.message } else { &self.id }
    }

    /// A firing with nothing in it but who it is for and when.
    fn blank(hook: &str, event: EventKind, id: String, now: i64) -> Firing {
        Firing {
            hook: hook.to_owned(),
            event,
            id,
            conversation: String::new(),
            account: String::new(),
            message: String::new(),
            subject: String::new(),
            from: String::new(),
            address: None,
            preview: String::new(),
            at_ms: now,
            arrived_ms: 0,
            unread: false,
            split: None,
            label_id: None,
            label: None,
            until_ms: None,
            to: Vec::new(),
            test: false,
            state: State::Retrying,
            tries: 0,
            next_ms: Some(now),
            result: None,
            exit_code: None,
            http_status: None,
            duration_ms: None,
            output: None,
        }
    }
}

/// Where a firing is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Running,
    Done,
    Retrying,
    Waiting,
    Failed,
    Unsure,
}

impl State {
    /// Whether a firing has reached its end: it ran, gave up, or may have run. One still to run
    /// (queued, retrying, running) hasn't.
    fn ended(self) -> bool {
        matches!(self, State::Done | State::Failed | State::Unsure)
    }
}

/// hooks-log.json: the feeds' places read up to, and what the hooks did.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Log {
    /// The arrivals feed's seq read up to; None while no hook waits for new mail, so mail from
    /// before a hook was written never fires it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after: Option<i64>,
    /// The event feed's cursor read up to, for sends; None while no hook waits for one, so a
    /// send from before a hook was written never fires it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent_after: Option<i64>,
    /// Every firing kept, oldest first.
    #[serde(default)]
    firings: Vec<Firing>,
}

impl Log {
    /// Keeps the newest LOGGED firings that have ended, and every one still to run: a queued firing
    /// isn't history yet, so it is never dropped for room.
    fn trim(&mut self) {
        let mut over = self.firings.iter().filter(|firing| firing.state.ended()).count().saturating_sub(LOGGED);
        if over == 0 {
            return;
        }
        self.firings.retain(|firing| {
            if over > 0 && firing.state.ended() {
                over -= 1;
                false
            } else {
                true
            }
        });
    }
}

/// A profile's hooks as read: the ones that can run, the URLs off this Mac the person allowed,
/// and why none can.
#[derive(Default)]
struct Loaded {
    hooks: Vec<Hook>,
    allow_urls: Vec<String>,
    problem: Option<String>,
}

/// What the tools and the worker share: the log, and the number the next firing's id takes.
pub(crate) struct Shared {
    logs: Arc<Logs>,
    serial: AtomicU64,
}

impl Shared {
    /// The profile's log as it is on disk.
    pub(crate) fn open(profile: &Path) -> Shared {
        Shared { logs: Arc::new(Logs::open(profile)), serial: AtomicU64::new(0) }
    }

    /// A firing's id no other has: what happened, when, and a count.
    fn id(&self, event: &str, now: i64) -> String {
        format!("{event}:{now}:{}", self.serial.fetch_add(1, Ordering::Relaxed))
    }
}

/// Starts watching for what hooks wait for (once, from agents::start).
pub(crate) fn start(served: Arc<Served>, agents: Arc<Agents>) {
    let mut signals = served.hub.signals();
    tokio::spawn(async move {
        let mut session = Session::open(served, agents);
        loop {
            session.tick().await;
            tokio::select! {
                () = tokio::time::sleep(EVERY) => {}
                signal = signals.recv() => {
                    let Some(signal) = signal else { return };
                    session.heard(signal).await;
                    // Whatever else is waiting, before the next look runs them.
                    while let Ok(signal) = signals.try_recv() {
                        session.heard(signal).await;
                    }
                }
            }
        }
    });
}

/// Whether a hook is one this caller may see and change: every hook, for one with all the mail;
/// only its own, for one the person limited.
fn mine(caller: Option<&Caller>, hook: &Hook) -> bool {
    caller.is_none_or(|caller| caller.scope.is_open() || hook.by.as_deref() == Some(caller.row.as_str()))
}

/// One hook, as list_hooks and upsert_hook answer it.
fn hook_row(hook: &Hook, log: &Log) -> Value {
    let mut row = json!({ "name": hook.name, "on": hook.on, "when": hook.when, "run": hook.run });
    if hook.off {
        row["off"] = json!(true);
    }
    if let Some(by) = &hook.by {
        row["by"] = json!(by);
    }
    if let Some(firing) = log.firings.iter().rev().find(|firing| firing.hook == hook.name) {
        let mut last = json!({ "state": firing.state, "event": firing.event, "at": iso(firing.at_ms) });
        if let Some(result) = &firing.result {
            last["result"] = json!(result);
        }
        row["last"] = last;
    }
    row
}

/// The hooks and their recent firings, as Settings › Agents (no caller: the person's own view)
/// and list_hooks show them.
pub(crate) fn view(agents: &Agents, caller: Option<&Caller>) -> Value {
    let loaded = load(&agents.profile);
    let log = agents.hooks.logs.lock().clone();
    let shown: Vec<&Hook> = loaded.hooks.iter().filter(|hook| mine(caller, hook)).collect();
    let hooks = shown.iter().map(|hook| hook_row(hook, &log)).collect::<Vec<_>>();
    let recent = log
        .firings
        .iter()
        .rev()
        .filter(|firing| shown.iter().any(|hook| hook.name == firing.hook))
        .take(20)
        .map(|firing| {
            let mut row = json!({
                "hook": firing.hook,
                "event": firing.event,
                "subject": firing.subject,
                "from": firing.from,
                "state": firing.state,
                "at": iso(firing.at_ms),
            });
            if let Some(result) = &firing.result {
                row["result"] = json!(result);
            }
            if firing.tries > 1 {
                row["tries"] = json!(firing.tries);
            }
            row
        })
        .collect::<Vec<_>>();
    let mut out = json!({ "hooks": hooks, "recent": recent, "events": EventKind::ALL });
    if !loaded.allow_urls.is_empty() {
        out["allow_urls"] = json!(loaded.allow_urls);
    }
    if let Some(problem) = &loaded.problem {
        out["problem"] = json!(problem);
    }
    out
}

/// The schema of a hook's `when`, as upsert_hook takes it.
fn when_schema() -> Value {
    json!({
        "type": "object",
        "description": "Every part given must match; none matches every event of the hook's kinds.",
        "properties": {
            "account": { "type": "string", "minLength": 1, "maxLength": 200, "description": "Only this account's mail: an account id from list_mailboxes." },
            "split": { "type": "string", "description": "Only mail of this inbox split: important, feed or other." },
            "from_contains": { "type": "string", "minLength": 1, "maxLength": 200, "description": "The sender's name or address contains this, case-insensitive." },
            "subject_contains": { "type": "string", "minLength": 1, "maxLength": 200, "description": "The subject contains this, case-insensitive." },
            "unread_only": { "type": "boolean", "description": "Only while the conversation has unread mail." },
            "from": { "type": "string", "minLength": 1, "maxLength": 200, "description": r#"The sender's exact address, or "@domain" for any address there."# },
            "label": { "type": "string", "minLength": 1, "maxLength": 200, "description": "mail.arrived only: a label or folder's name, or its mailbox id." },
            "search": { "type": "string", "minLength": 1, "maxLength": 500, "description": "mail.arrived only: the app's search words, as search_mail takes them." },
            "important": { "type": "boolean", "description": "mail.arrived only: true is only mail in Important, false only the rest." }
        },
        "additionalProperties": false
    })
}

/// The schema of a hook's `run`.
fn run_schema() -> Value {
    json!({
        "type": "object",
        "description": "What to run: exactly one of command, url or opencode. The event's JSON goes to a command on stdin and to a URL as its POST body; each run is stopped after 15 seconds.",
        "oneOf": [
            { "type": "object", "properties": { "command": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 64, "description": "A program and its arguments; the first is its full path." } }, "required": ["command"], "additionalProperties": false },
            { "type": "object", "properties": { "url": { "type": "string", "maxLength": 2000, "description": "An http URL on this Mac (127.0.0.1 or [::1]), or a URL the person listed in hooks.json's allow_urls." } }, "required": ["url"], "additionalProperties": false },
            { "type": "object", "properties": { "opencode": { "type": "object", "properties": { "session": { "type": "string", "description": r#"An OpenCode session id (ses_…), or "new"."# }, "prompt": { "type": "string", "maxLength": 4000, "description": "Words to the session before the event." } }, "required": ["session"], "additionalProperties": false } }, "required": ["opencode"], "additionalProperties": false }
        ]
    })
}

/// list_hooks, set_hooks, upsert_hook, remove_hook, test_hook and hook_runs.
pub(crate) fn definitions() -> Vec<Value> {
    let events: Vec<&str> = EventKind::ALL.iter().map(|kind| kind.name()).collect();
    let name = json!({ "type": "string", "minLength": 1, "maxLength": 80, "description": "What the hook is called; each has its own name." });
    vec![
        json!({
            "name": "list_hooks",
            "title": "List hooks",
            "description": "The hooks that run when something happens to mail (it arrives, or is opened, marked done, trashed, replied to, sent, starred, labeled or snoozed), what each did last, and the event names a hook can wait for. There are none until one is added.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "set_hooks",
            "title": "Set hooks",
            "description": "Replaces every hook.",
            "inputSchema": {
                "type": "object",
                "properties": { "hooks": { "type": "array", "maxItems": 50, "description": "Every hook, in place of the ones there are." } },
                "required": ["hooks"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true }
        }),
        json!({
            "name": "upsert_hook",
            "title": "Add or change a hook",
            "description": r#"Adds a hook, or replaces the one with the same name. It runs once for each event of the kinds in on that matches when: a command on this Mac (the event's JSON on stdin), a POST of that JSON to a URL on this Mac, or a prompt to an OpenCode session ({"opencode": {"session": "ses_…"}} wakes your own session). Runs never hold up the app: at most four at once, each stopped after 15 seconds. The event's JSON: {"event", "hook", "id", "at", "test", "message": {"account", "conversation", "message", "from", "address", "subject", "preview", "unread", "split", "arrived"}}, plus "label" and "label_id" for mail.labeled, "until" for mail.snoozed and "to" for mail.sent and mail.replied. Try it with test_hook, then read hook_runs. A hook can run a command as the person, which is why this needs their permission."#,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": name,
                    "on": { "type": "array", "minItems": 1, "maxItems": 9, "uniqueItems": true, "items": { "type": "string", "enum": events }, "description": "The events it fires on." },
                    "when": when_schema(),
                    "run": run_schema(),
                    "off": { "type": "boolean", "description": "Keep it, but stop it running." }
                },
                "required": ["name", "on", "run"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true }
        }),
        json!({
            "name": "remove_hook",
            "title": "Remove a hook",
            "description": "Removes one hook by its name. What it already ran stays in hook_runs.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": name, "confirm": { "type": "boolean", "const": true, "description": "Confirm removing this hook." } },
                "required": ["name", "confirm"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "test_hook",
            "title": "Test a hook",
            "description": "Fires one synthetic sample event at a hook now, whatever its when says and even while it is off, and answers how the run went: its state, exit code or HTTP status, duration, the start of its output, and the exact JSON it was sent (test is true in it). No mail is touched.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": name,
                    "event": { "type": "string", "enum": events, "description": "Which of the hook's events to sample; its first when left out." }
                },
                "required": ["name"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true }
        }),
        json!({
            "name": "hook_runs",
            "title": "Recent hook runs",
            "description": "The most recent hook runs, newest first (at most 50): each one's hook, event, state (done, failed, retrying, waiting, running or unsure), exit code or HTTP status, duration, one line saying how it went and the start of what its command wrote.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hook": { "type": "string", "minLength": 1, "maxLength": 80, "description": "Only this hook's runs." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
    ]
}

/// Runs one of this file's tools; None when `name` isn't one of them.
pub(crate) async fn call(served: &Served, agents: &Agents, caller: &Caller, name: &str, arguments: &Value) -> Option<Result<Value, CallError>> {
    Some(match name {
        "list_hooks" => Ok(ok(view(agents, Some(caller)))),
        "set_hooks" => set_hooks(served, agents, caller, arguments),
        "upsert_hook" => upsert_hook(served, agents, caller, arguments),
        "remove_hook" => remove_hook(served, agents, caller, arguments),
        "test_hook" => test_hook(served, agents, caller, arguments).await,
        "hook_runs" => hook_runs(agents, caller, arguments),
        _ => return None,
    })
}

/// What a caller that may not change the setup is told.
fn not_allowed(caller: &Caller) -> Value {
    refusal(format!("Changing the setup is off for {} on this Mac. The person can allow it in Aplos Mail › Settings › More › AI tools that use your mail.", caller.name))
}

/// Writes the profile's hooks, keeping the URLs the person allowed, and tells the hub whether any
/// hook now waits for what commands do.
fn save(served: &Served, agents: &Agents, hooks: &[Hook], allow_urls: &[String]) -> Result<(), Value> {
    let mut file = json!({ "hooks": hooks });
    if !allow_urls.is_empty() {
        file["allow_urls"] = json!(allow_urls);
    }
    let written = serde_json::to_vec_pretty(&file).ok().and_then(|bytes| write(&agents.profile.join(FILE), &bytes).ok());
    if written.is_none() {
        return Err(refusal("The hooks couldn't be saved on this Mac."));
    }
    served.hub.want_signals(wants_signals(hooks));
    Ok(())
}

/// set_hooks: every hook replaced (by the tool's own rule only ever with none), for a client the
/// person allowed to change the setup.
fn set_hooks(served: &Served, agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    if !agents.clients.allows(&caller.client, Tier::Manage) {
        return Ok(not_allowed(caller));
    }
    if arguments.get("hooks").is_none() {
        return Err(CallError::Invalid("hooks is needed.".into()));
    }
    let loaded = load(&agents.profile);
    let hooks = parse(&json!({ "hooks": arguments["hooks"], "allow_urls": loaded.allow_urls })).map_err(CallError::Invalid)?.0;
    if let Err(refused) = save(served, agents, &hooks, &loaded.allow_urls) {
        return Ok(refused);
    }
    Ok(ok(view(agents, Some(caller))))
}

/// The profile's hooks for a change, or the refusal: a file that can't be read is the person's to
/// put right (or to clear), never written over with part of itself.
fn loaded_for_change(agents: &Agents) -> Result<Loaded, Value> {
    let loaded = load(&agents.profile);
    match &loaded.problem {
        Some(problem) => Err(refusal(format!("hooks.json has a problem, so nothing was changed: {problem} Put it right, or clear every hook with set_hooks."))),
        None => Ok(loaded),
    }
}

/// upsert_hook: one hook added, or the one of the same name replaced. The hooks are checked whole,
/// as hooks.json is read, so a file the person writes and one an agent changes are held to the
/// same rules.
fn upsert_hook(served: &Served, agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    if !agents.clients.allows(&caller.client, Tier::Manage) {
        return Ok(not_allowed(caller));
    }
    let Some(args) = arguments.as_object() else { return Err(CallError::Invalid("The arguments must be an object.".into())) };
    if args.contains_key("by") {
        return Err(CallError::Invalid(r#"upsert_hook takes no "by": it is the client that calls it."#.into()));
    }
    for needed in ["name", "on", "run"] {
        if !args.contains_key(needed) {
            return Err(CallError::Invalid(format!("{needed} is needed.")));
        }
    }
    let mut hook = serde_json::from_value::<Hook>(arguments.clone()).map_err(|error| CallError::Invalid(format!("That isn't a hook: {error}.")))?;
    if !caller.scope.is_open() && matches!(hook.run, Target::Command(_)) {
        return Ok(refusal("A limited agent cannot install command hooks."));
    }
    // The client it was written by, so it hears only of the mail that client may see.
    hook.by = Some(caller.row.clone());
    let mut loaded = match loaded_for_change(agents) {
        Ok(loaded) => loaded,
        Err(refused) => return Ok(refused),
    };
    match loaded.hooks.iter_mut().find(|had| had.name == hook.name) {
        Some(had) if !mine(Some(caller), had) => {
            return Ok(refusal(format!("There is already a hook called {:?} that {} didn't write. Use another name.", hook.name, caller.name)));
        }
        Some(had) => *had = hook.clone(),
        None => loaded.hooks.push(hook.clone()),
    }
    let checked = parse(&json!({ "hooks": loaded.hooks, "allow_urls": loaded.allow_urls })).map_err(CallError::Invalid)?.0;
    if let Err(refused) = save(served, agents, &checked, &loaded.allow_urls) {
        return Ok(refused);
    }
    let log = agents.hooks.logs.lock().clone();
    Ok(ok(json!({ "hook": hook_row(&hook, &log), "hooks": checked.len() })))
}

/// remove_hook: one hook gone, by its name.
fn remove_hook(served: &Served, agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    if !agents.clients.allows(&caller.client, Tier::Manage) {
        return Ok(not_allowed(caller));
    }
    let Some(name) = arguments.get("name").and_then(Value::as_str) else { return Err(CallError::Invalid("name is needed.".into())) };
    if arguments["confirm"] != true {
        return Ok(refusal("Set confirm to true to remove this hook. Nothing was changed."));
    }
    let mut loaded = match loaded_for_change(agents) {
        Ok(loaded) => loaded,
        Err(refused) => return Ok(refused),
    };
    let Some(at) = loaded.hooks.iter().position(|hook| hook.name == name && mine(Some(caller), hook)) else {
        return Ok(refusal(format!("No hook called {name:?}. list_hooks names the ones there are.")));
    };
    loaded.hooks.remove(at);
    if let Err(refused) = save(served, agents, &loaded.hooks, &loaded.allow_urls) {
        return Ok(refused);
    }
    Ok(ok(json!({ "removed": name, "hooks": loaded.hooks.len() })))
}

/// test_hook: one synthetic event at one hook now, and how its run went.
async fn test_hook(served: &Served, agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    if !agents.clients.allows(&caller.client, Tier::Manage) {
        return Ok(not_allowed(caller));
    }
    let Some(name) = arguments.get("name").and_then(Value::as_str) else { return Err(CallError::Invalid("name is needed.".into())) };
    let loaded = load(&agents.profile);
    if let Some(problem) = &loaded.problem {
        return Ok(refusal(format!("hooks.json has a problem, so no hook can run: {problem}")));
    }
    let Some(hook) = loaded.hooks.iter().find(|hook| hook.name == name && mine(Some(caller), hook)) else {
        return Ok(refusal(format!("No hook called {name:?}. list_hooks names the ones there are.")));
    };
    let event = match arguments.get("event").and_then(Value::as_str) {
        None => hook.on.first().copied().unwrap_or(EventKind::Arrived),
        Some(wanted) => match EventKind::parse(wanted).filter(|kind| hook.on.contains(kind)) {
            Some(kind) => kind,
            None => return Err(CallError::Invalid(format!("event must be one of this hook's own: {}.", hook.on.iter().map(|kind| kind.name()).collect::<Vec<_>>().join(", ")))),
        },
    };
    if matches!(hook.run, Target::Opencode(_)) && !matches!(ask(served, Command::OpenCodeStatus).await, Ok(Answer::OpenCode(status)) if status.on) {
        return Ok(refusal("This hook sends to OpenCode, which isn't connected: the person connects it in Aplos Mail › Settings › Sorting and AI."));
    }
    let now = now();
    let mut firing = sample(hook, event, agents.hooks.id("test", now), now);
    firing.state = State::Running;
    firing.tries = 1;
    firing.next_ms = None;
    {
        let mut log = agents.hooks.logs.lock();
        log.firings.push(firing.clone());
        agents.hooks.logs.save(&log);
    }
    let payload = payload(&firing);
    let key = format!("{}|{}", firing.hook, firing.key());
    let report = run_within(&hook.run, &payload, &told(hook, &firing), &key, Limits { time: LIMIT, allow_urls: &loaded.allow_urls }).await;
    // A test is one try: what didn't arrive failed, and isn't tried again later.
    let report = match report.outcome.clone() {
        Outcome::NotDelivered(line) => Report { outcome: Outcome::Failed(line), ..report },
        _ => report,
    };
    agents.hooks.logs.finished(&firing.hook, firing.key(), &report, now);
    let ran = agents.hooks.logs.lock().firings.iter().rev().find(|had| had.hook == firing.hook && had.key() == firing.key()).cloned().unwrap_or(firing);
    let mut out = run_row(&ran);
    out["payload"] = payload;
    Ok(ok(out))
}

/// A synthetic event for a hook: plainly a sample, and nobody's mail.
fn sample(hook: &Hook, event: EventKind, id: String, now: i64) -> Firing {
    let mut firing = Firing::blank(&hook.name, event, id, now);
    firing.test = true;
    firing.account = hook.when.account.clone().unwrap_or_else(|| "sample-account".to_owned());
    firing.conversation = "sample-conversation".to_owned();
    firing.message = if matches!(event, EventKind::Arrived | EventKind::Sent | EventKind::Replied) { "sample-message".to_owned() } else { String::new() };
    firing.from = "Ada Example".to_owned();
    firing.address = Some("ada@example.com".to_owned());
    firing.subject = "Sample event from Aplos Mail's test_hook".to_owned();
    firing.preview = "This is a synthetic event. No mail was touched.".to_owned();
    firing.unread = matches!(event, EventKind::Arrived);
    firing.split = Some(hook.when.split.clone().unwrap_or_else(|| "important".to_owned()));
    match event {
        EventKind::Arrived => firing.arrived_ms = now,
        EventKind::Labeled => {
            firing.label_id = Some("sample-label".to_owned());
            firing.label = Some("Sample label".to_owned());
        }
        EventKind::Snoozed => firing.until_ms = Some(now.saturating_add(60 * MINUTE)),
        EventKind::Sent | EventKind::Replied => {
            firing.to = vec!["grace@example.com".to_owned()];
            firing.split = None;
        }
        EventKind::Opened | EventKind::Archived | EventKind::Deleted | EventKind::Starred => {}
    }
    firing
}

/// One run, as hook_runs and test_hook answer it.
fn run_row(firing: &Firing) -> Value {
    let mut row = json!({
        "hook": firing.hook,
        "event": firing.event,
        "id": firing.key(),
        "state": firing.state,
        "at": iso(firing.at_ms),
        "account": firing.account,
        "conversation": firing.conversation,
        "subject": firing.subject,
        "from": firing.from,
    });
    let mut put = |name: &str, value: Option<Value>| {
        if let Some(value) = value {
            row[name] = value;
        }
    };
    put("exit_code", firing.exit_code.map(|code| json!(code)));
    put("http_status", firing.http_status.map(|status| json!(status)));
    put("duration_ms", firing.duration_ms.map(|ms| json!(ms)));
    put("result", firing.result.as_ref().map(|result| json!(result)));
    put("output", firing.output.as_ref().filter(|output| !output.is_empty()).map(|output| json!(output)));
    put("tries", (firing.tries > 1).then(|| json!(firing.tries)));
    put("next", firing.next_ms.map(|ms| json!(iso(ms))));
    put("test", firing.test.then_some(Value::Bool(true)));
    row
}

/// hook_runs: the newest runs, at most fifty.
fn hook_runs(agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    let limit = super::tools::number(arguments, "limit", 1, RUNS, 20)?;
    let only = match arguments.get("hook") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name.as_str()),
        Some(_) => return Err(CallError::Invalid("hook must be a string.".into())),
    };
    // A client the person limited sees its own hooks' runs alone; a hook since removed has none to show it.
    let loaded = load(&agents.profile);
    let shown = |firing: &Firing| caller.scope.is_open() || loaded.hooks.iter().any(|hook| hook.name == firing.hook && mine(Some(caller), hook));
    let log = agents.hooks.logs.lock();
    let runs = log.firings.iter().rev().filter(|firing| only.is_none_or(|name| firing.hook == name)).filter(|firing| shown(firing)).take(limit).map(run_row).collect::<Vec<_>>();
    Ok(ok(json!({ "runs": runs, "kept": RUNS })))
}

/// The profile's hook log, kept here and written there.
struct Logs {
    path: PathBuf,
    log: Mutex<Log>,
}

impl Logs {
    /// The profile's log, empty when there is none or it can't be read.
    fn open(profile: &Path) -> Logs {
        Logs { path: profile.join(LOG), log: Mutex::new(read_log(profile)) }
    }

    /// The log for one change; never held while waiting on anything.
    fn lock(&self) -> std::sync::MutexGuard<'_, Log> {
        self.log.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What a stop left: a firing still "running" is never tried again where that could act twice,
    /// and is tried again where its key lets the other end tell (OpenCode's ids, a URL's key).
    fn interrupted(&self, hooks: &[Hook], now: i64) {
        let mut log = self.lock();
        let mut changed = false;
        for firing in &mut log.firings {
            if firing.state != State::Running {
                continue;
            }
            changed = true;
            firing.next_ms = None;
            match hooks.iter().find(|hook| hook.name == firing.hook).map(|hook| &hook.run) {
                Some(Target::Opencode(_) | Target::Url(_)) if !firing.test => {
                    firing.state = State::Retrying;
                    firing.next_ms = Some(now);
                }
                _ => {
                    firing.state = State::Unsure;
                    firing.result = Some(UNSURE.to_owned());
                }
            }
        }
        if changed {
            log.trim();
            self.save(&log);
        }
    }

    /// Adds the firings no firing of the same hook and id is already here for, and saves.
    fn add(&self, fresh: Vec<Firing>) {
        if fresh.is_empty() {
            return;
        }
        let mut log = self.lock();
        for firing in fresh {
            if log.firings.iter().any(|had| had.hook == firing.hook && had.key() == firing.key()) {
                continue;
            }
            log.firings.push(firing);
        }
        log.trim();
        self.save(&log);
    }

    /// Moves a firing on, and saves.
    fn set(&self, hook: &str, id: &str, state: State, result: Option<&str>, next_ms: Option<i64>) {
        let mut log = self.lock();
        let Some(firing) = log.firings.iter_mut().rev().find(|firing| firing.hook == hook && firing.key() == id) else {
            return;
        };
        firing.state = state;
        firing.result = result.map(str::to_owned);
        firing.next_ms = next_ms;
        log.trim();
        self.save(&log);
    }

    /// Takes a firing on its next try: running now, one try more.
    fn tried(&self, hook: &str, id: &str) -> Option<Firing> {
        let mut log = self.lock();
        let firing = log.firings.iter_mut().rev().find(|firing| firing.hook == hook && firing.key() == id)?;
        firing.state = State::Running;
        firing.tries = firing.tries.saturating_add(1);
        firing.next_ms = None;
        firing.result = None;
        let tried = firing.clone();
        self.save(&log);
        Some(tried)
    }

    /// What a run came to: done, failed for good, or due again on its schedule; with its exit
    /// code, what a URL answered, how long it took and the start of what it wrote.
    fn finished(&self, hook: &str, id: &str, report: &Report, now: i64) {
        let mut log = self.lock();
        let Some(firing) = log.firings.iter_mut().rev().find(|firing| firing.hook == hook && firing.key() == id) else {
            return;
        };
        firing.next_ms = None;
        firing.exit_code = report.exit_code;
        firing.http_status = report.status;
        firing.duration_ms = Some(report.duration_ms);
        firing.output = Some(report.output.clone()).filter(|output| !output.is_empty());
        match report.outcome.clone() {
            Outcome::Done(line) => {
                firing.state = State::Done;
                firing.result = Some(line);
            }
            Outcome::Failed(line) => {
                firing.state = State::Failed;
                firing.result = Some(line);
            }
            Outcome::NotDelivered(line) => {
                if firing.tries as usize > RETRIES.len() {
                    firing.state = State::Failed;
                    firing.result = Some(format!("{line} Gave up after {} tries.", RETRIES.len() + 1));
                } else {
                    let wait = RETRIES[(firing.tries.saturating_sub(1) as usize).min(RETRIES.len() - 1)];
                    firing.state = State::Retrying;
                    firing.next_ms = Some(now.saturating_add(i64::try_from(wait.saturating_mul(1000)).unwrap_or(i64::MAX)));
                    firing.result = Some(line);
                }
            }
        }
        log.trim();
        self.save(&log);
    }

    /// What this look asks the arrivals feed: nothing while no hook that can run waits for new
    /// mail. The feed's place is forgotten then, so a hook written later starts from then.
    fn look(&self, hooks: &[Hook]) -> Look {
        let wanted = hooks.iter().any(|hook| !hook.off && hook.on.contains(&EventKind::Arrived));
        let mut log = self.lock();
        match (wanted, log.after) {
            (true, None) => Look::Begin,
            (true, Some(_)) => Look::Arrivals,
            (false, None) => Look::Nothing,
            (false, Some(_)) => {
                log.after = None;
                self.save(&log);
                Look::Nothing
            }
        }
    }

    /// Writes the log beside itself, flushed, and renames it in: a crash leaves the old one whole.
    fn save(&self, log: &Log) {
        let Ok(bytes) = serde_json::to_vec(log) else { return };
        // Best effort: what is in force here stands whether or not this could be written.
        let _ignored = write(&self.path, &bytes);
    }
}

/// What one look asks the arrivals feed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Nothing,
    /// Where the feed ends, to start from there.
    Begin,
    /// What came after the place kept.
    Arrivals,
}

/// What one event says of its mail, before a hook's filters are held against it.
#[derive(Clone, Debug)]
struct Mail {
    key: Key,
    message: String,
    subject: String,
    from: String,
    address: Option<String>,
    preview: String,
    unread: bool,
    split: Option<String>,
    arrived_ms: i64,
    to: Vec<String>,
}

impl Mail {
    fn facts(&self) -> Facts<'_> {
        Facts { account: &self.key.account, split: self.split.as_deref(), from: &self.from, address: self.address.as_deref(), subject: &self.subject, unread: self.unread }
    }
}

/// Watching for what hooks wait for: hooks.json as last read, and the log.
struct Session {
    served: Arc<Served>,
    agents: Arc<Agents>,
    profile: PathBuf,
    logs: Arc<Logs>,
    /// hooks.json's modified time when it was last read; None when it isn't there.
    seen: Option<SystemTime>,
    hooks: Vec<Hook>,
    allow_urls: Vec<String>,
    /// Why no hook can run, as hooks.json was last read.
    problem: Option<String>,
    /// The runs under way.
    running: Vec<JoinHandle<()>>,
}

/// Whether any hook that can run waits for what commands do (and so the hub should say).
fn wants_signals(hooks: &[Hook]) -> bool {
    hooks.iter().filter(|hook| !hook.off).flat_map(|hook| &hook.on).any(|kind| !matches!(kind, EventKind::Arrived | EventKind::Sent | EventKind::Replied))
}

impl Session {
    /// The profile's hooks and log as they are now, and what a stop left unfinished.
    fn open(served: Arc<Served>, agents: Arc<Agents>) -> Session {
        let profile = agents.profile.clone();
        let seen = modified(&profile);
        let loaded = load(&profile);
        let logs = agents.hooks.logs.clone();
        logs.interrupted(&loaded.hooks, now());
        served.hub.want_signals(wants_signals(&loaded.hooks));
        Session { served, agents, profile, logs, seen, hooks: loaded.hooks, allow_urls: loaded.allow_urls, problem: loaded.problem, running: Vec::new() }
    }

    /// The hooks that can run and wait for this event.
    fn waiting(&self, kind: EventKind) -> Vec<&Hook> {
        self.hooks.iter().filter(|hook| !hook.off && hook.on.contains(&kind)).collect()
    }

    /// One look: the file if it changed, what arrived and was sent, and what is due to try again.
    async fn tick(&mut self) {
        self.running.retain(|handle| !handle.is_finished());
        self.reread();
        match self.logs.look(&self.hooks) {
            Look::Nothing => {}
            Look::Begin => self.begin().await,
            Look::Arrivals => self.arrivals().await,
        }
        self.sends().await;
        self.due().await;
    }

    /// Reads hooks.json when its modified time changed.
    fn reread(&mut self) {
        let modified = modified(&self.profile);
        if modified == self.seen {
            return;
        }
        self.seen = modified;
        let loaded = load(&self.profile);
        self.hooks = loaded.hooks;
        self.allow_urls = loaded.allow_urls;
        self.problem = loaded.problem;
        self.served.hub.want_signals(wants_signals(&self.hooks));
    }

    /// The first look with a hook that waits for new mail: what came before it doesn't fire, only
    /// what comes after.
    async fn begin(&mut self) {
        let last = match ask(&self.served, Command::NewMail { after: 0, limit: 1, for_notification: false }).await {
            Ok(Answer::Arrivals(page)) => page.last,
            Ok(_) | Err(_) => return,
        };
        let mut log = self.logs.lock();
        log.after = Some(last);
        self.logs.save(&log);
    }

    /// What arrived next: a firing for each hook it sets off, and the feed's place moved past it.
    async fn arrivals(&mut self) {
        let Some(after) = self.logs.lock().after else { return };
        let page = match ask(&self.served, Command::NewMail { after, limit: 100, for_notification: false }).await {
            Ok(Answer::Arrivals(page)) => page,
            Ok(_) | Err(_) => return,
        };
        if page.items.is_empty() {
            // A store rebuilt numbers its arrivals from the start: its last is the place now, or
            // nothing new would ever come.
            if page.last < after {
                let mut log = self.logs.lock();
                log.after = Some(page.last);
                self.logs.save(&log);
            }
            return;
        }
        let now = now();
        let mut seen = Seen::default();
        let mut moved = after;
        let mut fresh = Vec::new();
        for arrival in &page.items {
            // A fault leaves this arrival for the next look, and the place before it.
            let Some(hooks) = self.matched(arrival, &mut seen).await else { break };
            moved = arrival.seq;
            fresh.extend(hooks.iter().map(|(hook, mail)| firing(hook, EventKind::Arrived, arrival.message.clone(), mail, now)));
        }
        {
            let mut log = self.logs.lock();
            log.after = Some(moved);
            self.logs.save(&log);
        }
        self.logs.add(fresh);
    }

    /// The hooks one arrival sets off, each with the arrival as its filters read it; None when
    /// the engine couldn't answer.
    async fn matched(&self, arrival: &Arrival, seen: &mut Seen) -> Option<Vec<(Hook, Mail)>> {
        let waiting = self.waiting(EventKind::Arrived);
        if waiting.is_empty() {
            return Some(Vec::new());
        }
        let mut mail = Mail {
            key: arrival.key.clone(),
            message: arrival.message.clone(),
            subject: arrival.subject.clone(),
            from: arrival.from.clone(),
            address: arrival.address.clone(),
            preview: arrival.preview.clone(),
            // The feed is unread arrivals alone.
            unread: true,
            split: None,
            arrived_ms: arrival.arrived_ms,
            to: Vec::new(),
        };
        mail.split = Some(self.split(seen, &arrival.key).await?);
        let mut matched = Vec::new();
        for hook in waiting {
            if self.matches(hook, arrival, &mail, seen).await? && self.may_hear(hook, &mail.key).await? {
                matched.push((hook.clone(), mail.clone()));
            }
        }
        Some(matched)
    }

    /// Whether every part of a hook's when matches this arrival.
    async fn matches(&self, hook: &Hook, arrival: &Arrival, mail: &Mail, seen: &mut Seen) -> Option<bool> {
        if !hook.when.matches(&mail.facts()) {
            return Some(false);
        }
        if let Some(label) = hook.when.label.as_deref() {
            let mailboxes = mailboxes(&self.served, seen, &arrival.key, &arrival.message).await?;
            boxes(&self.served, seen).await?;
            let names = seen.boxes.as_ref()?;
            if !labelled(label, &mailboxes, names) {
                return Some(false);
            }
        }
        if let Some(text) = hook.when.search.as_deref()
            && !found(&self.served, seen, hook, text, &arrival.key.id).await?
        {
            return Some(false);
        }
        if let Some(wanted) = hook.when.important
            && (self.category(seen, &arrival.key).await? == "People") != wanted
        {
            return Some(false);
        }
        Some(true)
    }

    /// Whether a hook an agent wrote may hear of this conversation: only of mail that agent may
    /// see now. A hook the person wrote hears of everything, and one of an agent nobody knows any more
    /// of nothing; None when that couldn't be worked out.
    async fn may_hear(&self, hook: &Hook, key: &Key) -> Option<bool> {
        let Some(by) = hook.by.as_deref() else { return Some(true) };
        let Some(scope) = self.agents.clients.scope_of(by) else { return Some(false) };
        if scope.is_open() {
            return Some(true);
        }
        let guard = Guard::new(&self.served, &self.agents, &scope);
        guard.visible(std::slice::from_ref(key)).await.ok().map(|seen| seen.first().copied().unwrap_or(false))
    }

    /// A conversation's bundle ("People" is Important), asked once a loop.
    async fn category(&self, seen: &mut Seen, key: &Key) -> Option<String> {
        if let Some(category) = seen.bundles.get(&key.id) {
            return Some(category.clone());
        }
        let summaries = match ask(&self.served, Command::Summaries { scope: "@inboxes".into(), keys: vec![key.clone()] }).await {
            Ok(Answer::Summaries(summaries)) => summaries,
            Ok(_) | Err(_) => return None,
        };
        let category = summaries.first().map(|summary| summary.facts.category.clone()).unwrap_or_default();
        seen.bundles.insert(key.id.clone(), category.clone());
        Some(category)
    }

    /// The inbox split a conversation is in: the engine's own word while it is in the inbox, its
    /// bundle's split once it has left.
    async fn split(&self, seen: &mut Seen, key: &Key) -> Option<String> {
        if let Ok(Answer::SplitMembers(members)) = ask(&self.served, Command::InboxSplits { mailbox: "@inboxes".into(), saved: Vec::new(), read: SplitRead::Members(vec![key.clone()]) }).await
            && let Some(member) = members.into_iter().find(|member| &member.key == key)
        {
            return Some(member.split);
        }
        Some(split_of(&self.category(seen, key).await?).to_owned())
    }

    /// What a finished command did: a firing for each hook that waits for it, for each
    /// conversation it was done to.
    async fn heard(&mut self, signal: Signal) {
        let (kind, label_id, until_ms) = match &signal.did {
            Did::Opened => (EventKind::Opened, None, None),
            Did::Archived => (EventKind::Archived, None, None),
            Did::Deleted => (EventKind::Deleted, None, None),
            Did::Starred => (EventKind::Starred, None, None),
            Did::Labeled(label) => (EventKind::Labeled, Some(label.clone()), None),
            Did::Snoozed(until) => (EventKind::Snoozed, None, Some(*until)),
        };
        // A hook written a moment ago hears this too: the file is read again before it is asked.
        self.reread();
        if self.problem.is_some() || self.waiting(kind).is_empty() {
            return;
        }
        let keys = match signal.which {
            Which::Keys(keys) => keys,
            Which::Ids(ids) => {
                let mut keys = Vec::new();
                for id in ids {
                    if let Ok(Answer::Located(key)) = ask(&self.served, Command::Locate(id)).await {
                        keys.push(key);
                    }
                }
                keys
            }
        };
        let mails = self.read(&keys).await;
        let label = match &label_id {
            Some(id) => {
                let mut seen = Seen::default();
                let _read = boxes(&self.served, &mut seen).await;
                Some(seen.boxes.and_then(|names| names.get(id).cloned()).unwrap_or_else(|| id.clone()))
            }
            None => None,
        };
        let now = now();
        let mut fresh = Vec::new();
        for mail in &mails {
            for hook in self.waiting(kind) {
                if !hook.when.matches(&mail.facts()) || self.may_hear(hook, &mail.key).await != Some(true) {
                    continue;
                }
                let mut firing = firing(hook, kind, self.agents.hooks.id(kind.name(), now), mail, now);
                firing.label_id.clone_from(&label_id);
                firing.label.clone_from(&label);
                firing.until_ms = until_ms;
                fresh.push(firing);
            }
        }
        self.logs.add(fresh);
    }

    /// Each conversation as a hook's filters read it, wherever it is filed now (an archived one is
    /// out of the inbox, a trashed one in Trash). One the engine no longer has is left out.
    async fn read(&self, keys: &[Key]) -> Vec<Mail> {
        let mut found: HashMap<Key, Mail> = HashMap::new();
        for scope in ["@live", "@trash", "@junk"] {
            let missing: Vec<Key> = keys.iter().filter(|key| !found.contains_key(*key)).cloned().collect();
            if missing.is_empty() {
                break;
            }
            let Ok(Answer::Summaries(rows)) = ask(&self.served, Command::Summaries { scope: scope.into(), keys: missing }).await else { continue };
            for row in rows {
                let mail = Mail {
                    key: row.key.clone(),
                    message: String::new(),
                    subject: row.facts.subject.clone(),
                    from: row.facts.sender.clone(),
                    address: row.facts.sender_address.clone(),
                    preview: row.facts.preview.clone(),
                    unread: row.facts.unread,
                    split: Some(split_of(&row.facts.category).to_owned()),
                    arrived_ms: 0,
                    to: Vec::new(),
                };
                found.insert(row.key, mail);
            }
        }
        // The engine's own split for the ones still in the inbox.
        let here: Vec<Key> = found.keys().cloned().collect();
        if !here.is_empty()
            && let Ok(Answer::SplitMembers(members)) = ask(&self.served, Command::InboxSplits { mailbox: "@inboxes".into(), saved: Vec::new(), read: SplitRead::Members(here) }).await
        {
            for member in members {
                if let Some(mail) = found.get_mut(&member.key) {
                    mail.split = Some(member.split);
                }
            }
        }
        keys.iter().filter_map(|key| found.remove(key)).collect()
    }

    /// What was sent next: a firing for each hook that waits for a send or a reply. While no hook
    /// does, the feed's place is forgotten, so a hook written later starts from then.
    async fn sends(&mut self) {
        let wanted = !self.waiting(EventKind::Sent).is_empty() || !self.waiting(EventKind::Replied).is_empty();
        let after = self.logs.lock().sent_after;
        if !wanted {
            if after.is_some() {
                let mut log = self.logs.lock();
                log.sent_after = None;
                self.logs.save(&log);
            }
            return;
        }
        // The first look: a kind the feed never has answers no events and where the feed ends.
        let types = vec![if after.is_some() { "message.sent" } else { "hooks.begin" }.to_owned()];
        let (events, cursor) = match ask(&self.served, Command::WatchEvents { after: after.unwrap_or(0), limit: 50, account: None, types }).await {
            Ok(Answer::WatchEvents { events, cursor, .. }) => (events, cursor),
            Ok(_) | Err(_) => return,
        };
        let now = now();
        let mut fresh = Vec::new();
        for event in &events {
            let Some(operation) = event.operation else { continue };
            let Ok(Answer::Submission(outgoing)) = ask(&self.served, Command::Outgoing(operation)).await else { continue };
            let mail = Mail {
                key: Key::new(outgoing.account.clone(), event.conversation_id.clone().or_else(|| outgoing.conversation.clone()).unwrap_or_default()),
                message: event.message_id.clone().unwrap_or_default(),
                subject: outgoing.draft.fields.subject.clone(),
                from: outgoing.sender.clone(),
                address: Some(outgoing.sender.clone()).filter(|sender| sender.contains('@')),
                preview: String::new(),
                unread: false,
                split: None,
                arrived_ms: 0,
                to: outgoing.draft.fields.to.clone(),
            };
            let kinds = if outgoing.reply { vec![EventKind::Replied, EventKind::Sent] } else { vec![EventKind::Sent] };
            for kind in kinds {
                for hook in self.waiting(kind) {
                    if !hook.when.matches(&mail.facts()) || self.may_hear(hook, &mail.key).await != Some(true) {
                        continue;
                    }
                    // The feed's own number: a send read twice fires once.
                    fresh.push(firing(hook, kind, format!("{}:{}", kind.name(), event.seq), &mail, now));
                }
            }
        }
        {
            let mut log = self.logs.lock();
            log.sent_after = Some(cursor);
            self.logs.save(&log);
        }
        self.logs.add(fresh);
    }

    /// The firings whose time has come: at most ten a look, and no more than four running at once.
    async fn due(&mut self) {
        // No valid hooks means nothing runs, retries included: the file has to be put right first.
        if self.problem.is_some() {
            return;
        }
        let mut room = EACH_LOOP.min(AT_ONCE.saturating_sub(self.running.len()));
        if room == 0 {
            return;
        }
        let at = now();
        let due = {
            let log = self.logs.lock();
            let mut due = log
                .firings
                .iter()
                .filter(|firing| matches!(firing.state, State::Retrying | State::Waiting))
                .filter_map(|firing| Some((firing.next_ms.filter(|next_ms| *next_ms <= at)?, firing.at_ms, firing.hook.clone(), firing.key().to_owned())))
                .collect::<Vec<_>>();
            due.sort();
            due
        };
        for (_, at_ms, hook, id) in due {
            if room == 0 {
                break;
            }
            // The hook is gone or off: what it was due to run doesn't run.
            let Some(config) = self.hooks.iter().find(|config| config.name == hook && !config.off).cloned() else {
                self.logs.set(&hook, &id, State::Failed, Some(OFF), None);
                continue;
            };
            if matches!(config.run, Target::Opencode(_)) && !self.connected().await {
                if at.saturating_sub(at_ms) >= DAY {
                    self.logs.set(&hook, &id, State::Failed, Some(UNCONNECTED), None);
                } else {
                    self.logs.set(&hook, &id, State::Waiting, Some(WAITING), Some(at.saturating_add(MINUTE)));
                }
                continue;
            }
            let Some(firing) = self.logs.tried(&hook, &id) else { continue };
            let text = told(&config, &firing);
            let payload = payload(&firing);
            let key = format!("{}|{}", firing.hook, firing.key());
            let logs = self.logs.clone();
            let allow_urls = self.allow_urls.clone();
            self.running.push(tokio::spawn(async move {
                let report = run_within(&config.run, &payload, &text, &key, Limits { time: LIMIT, allow_urls: &allow_urls }).await;
                logs.finished(&firing.hook, firing.key(), &report, now());
            }));
            room -= 1;
        }
    }

    /// Whether the person pressed Connect in Settings › AI; OpenCode is used only then.
    async fn connected(&self) -> bool {
        matches!(ask(&self.served, Command::OpenCodeStatus).await, Ok(Answer::OpenCode(status)) if status.on)
    }
}

/// What the loop has already asked the engine, so a page of mail costs no more than it must.
#[derive(Default)]
struct Seen {
    /// Each mailbox's name by its id, from Directory once a loop.
    boxes: Option<HashMap<String, String>>,
    /// The conversation whose messages' mailboxes are below, from ReaderTail once a loop.
    tail: Option<Key>,
    /// Each of its messages' id and mailboxes.
    messages: Vec<(String, Vec<String>)>,
    /// Each search hook's hits, once a hook a loop.
    searches: HashMap<String, HashSet<String>>,
    /// What the inbox bundles each conversation as ("People" is Important).
    bundles: HashMap<String, String>,
}

/// Reads a profile's hooks: the ones that can run, and why none can.
fn load(profile: &Path) -> Loaded {
    let bytes = match std::fs::read(profile.join(FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Loaded::default(),
        Err(_) => return Loaded { problem: Some("hooks.json couldn't be read.".to_owned()), ..Loaded::default() },
    };
    let hooks = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) => parse(&value),
        Err(error) => Err(format!("hooks.json isn't valid: {error}.")),
    };
    match hooks {
        Ok((hooks, allow_urls)) => Loaded { hooks, allow_urls, problem: None },
        Err(problem) => Loaded { problem: Some(problem), ..Loaded::default() },
    }
}

/// The hooks a hooks.json value names and the URLs it allows, or one sentence saying what is wrong
/// and where. Each hook is read by itself, so a problem names the one that has it, and every rule
/// the loop relies on is checked here too: a name it can show, events it knows, filters that can
/// match, a run that can work, no two hooks with one name.
fn parse(value: &Value) -> Result<(Vec<Hook>, Vec<String>), String> {
    let Some(file) = value.as_object() else { return Err(SHAPE.to_owned()) };
    if let Some(key) = file.keys().find(|key| !matches!(key.as_str(), "hooks" | "allow_urls")) {
        return Err(format!(r#"hooks.json has no "{key}"; it takes "hooks" and "allow_urls"."#));
    }
    let allow_urls = match file.get("allow_urls") {
        None | Some(Value::Null) => Vec::new(),
        Some(urls) => serde_json::from_value::<Vec<String>>(urls.clone()).map_err(|_| r#""allow_urls" is a list of URLs."#.to_owned())?,
    };
    if allow_urls.len() > 20 {
        return Err("allow_urls holds at most 20 URLs.".to_owned());
    }
    check_allow_urls(&allow_urls)?;
    let Some(items) = file.get("hooks").and_then(Value::as_array) else { return Err(SHAPE.to_owned()) };
    let mut hooks: Vec<Hook> = Vec::new();
    for (index, value) in items.iter().enumerate() {
        let place = place(index, value);
        if index >= HOOKS {
            return Err(format!("{place}: Only {HOOKS} hooks can run."));
        }
        let hook = serde_json::from_value::<Hook>(value.clone()).map_err(|error| format!("{place}: {error}."))?;
        if hook.name.trim().is_empty() || hook.name.chars().count() > 80 {
            return Err(format!("{place}: A hook's name must be 1 to 80 characters."));
        }
        if hooks.iter().any(|had| had.name == hook.name) {
            return Err(format!("{place}: A hook's name must be different from every other hook's."));
        }
        if hook.on.is_empty() {
            return Err(format!(r#"{place}: "on" names at least one event."#));
        }
        if hook.on.iter().enumerate().any(|(at, kind)| hook.on[..at].contains(kind)) {
            return Err(format!(r#"{place}: "on" names each event once."#));
        }
        if let Err(why) = hook.when.check() {
            return Err(format!("{place}: {why}"));
        }
        // These three ask the engine about a message that just arrived: they have no meaning for
        // a conversation that was opened or filed.
        let arrival_only = hook.when.label.is_some() || hook.when.search.is_some() || hook.when.important.is_some();
        if arrival_only && hook.on != [EventKind::Arrived] {
            return Err(format!(r#"{place}: "label", "search" and "important" are for a hook on mail.arrived alone."#));
        }
        if hook.by.as_ref().is_some_and(|by| by.is_empty() || by.chars().count() > 40) {
            return Err(format!(r#"{place}: "by" is a client's id."#));
        }
        if let Err(why) = check_within(&hook.run, &allow_urls) {
            return Err(format!("{place}: {why}"));
        }
        hooks.push(hook);
    }
    Ok((hooks, allow_urls))
}

/// Where a problem is, as the person sees the hook: "Hook 2 ("Invoices")", or "Hook 2" when it
/// gives no name to show.
fn place(index: usize, value: &Value) -> String {
    match value.get("name").and_then(Value::as_str).map(str::trim) {
        Some(name) if !name.is_empty() => format!("Hook {} ({name:?})", index + 1),
        _ => format!("Hook {}", index + 1),
    }
}

/// The profile's log as it is on disk, empty when there is none or it can't be read.
fn read_log(profile: &Path) -> Log {
    std::fs::read(profile.join(LOG)).ok().and_then(|bytes| serde_json::from_slice::<Log>(&bytes).ok()).unwrap_or_default()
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

/// When hooks.json last changed; None when it isn't there.
fn modified(profile: &Path) -> Option<SystemTime> {
    std::fs::metadata(profile.join(FILE)).and_then(|metadata| metadata.modified()).ok()
}

/// Unix milliseconds, 0 for a clock set before 1970.
fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// A firing a hook is due for one event, saved due now: a look that ends before it runs leaves it
/// for the next one, and its hook's name and its id keep it from being added again.
fn firing(hook: &Hook, event: EventKind, id: String, mail: &Mail, now: i64) -> Firing {
    let mut firing = Firing::blank(&hook.name, event, id, now);
    firing.conversation.clone_from(&mail.key.id);
    firing.account.clone_from(&mail.key.account);
    firing.message.clone_from(&mail.message);
    firing.subject.clone_from(&mail.subject);
    firing.from.clone_from(&mail.from);
    firing.address.clone_from(&mail.address);
    firing.preview.clone_from(&mail.preview);
    firing.arrived_ms = mail.arrived_ms;
    firing.unread = mail.unread;
    firing.split.clone_from(&mail.split);
    firing.to.clone_from(&mail.to);
    firing
}

/// The event's JSON: what a command reads on stdin and a URL gets as its body, the same on every
/// try. Only what the event is about, as a list row would show it: never a message's body, a
/// credential, or anything of the account but its id.
fn payload(firing: &Firing) -> Value {
    let mut message = json!({
        "account": firing.account,
        "conversation": firing.conversation,
        "message": Some(&firing.message).filter(|message| !message.is_empty()),
        "from": firing.from,
        "address": firing.address,
        "subject": firing.subject,
        "preview": firing.preview,
        "unread": firing.unread,
        "split": firing.split,
    });
    if firing.event == EventKind::Arrived {
        message["arrived"] = json!(iso(firing.arrived_ms));
    }
    let mut out = json!({
        "event": firing.event,
        "hook": firing.hook,
        "id": firing.key(),
        "at": iso(firing.at_ms),
        "test": firing.test,
        "message": message,
    });
    if firing.event == EventKind::Labeled {
        out["label"] = json!(firing.label);
        out["label_id"] = json!(firing.label_id);
    }
    if let Some(until) = firing.until_ms.filter(|_| firing.event == EventKind::Snoozed) {
        out["until"] = json!(iso(until));
    }
    if matches!(firing.event, EventKind::Sent | EventKind::Replied) {
        out["to"] = json!(firing.to);
    }
    out
}

/// What happened, as an OpenCode session is told it.
fn happened(firing: &Firing) -> String {
    match firing.event {
        EventKind::Arrived => "New mail in Aplos Mail".to_owned(),
        EventKind::Opened => "A conversation was opened in Aplos Mail".to_owned(),
        EventKind::Archived => "A conversation was marked done in Aplos Mail".to_owned(),
        EventKind::Deleted => "A conversation was moved to Trash in Aplos Mail".to_owned(),
        EventKind::Replied => "A reply was sent from Aplos Mail".to_owned(),
        EventKind::Sent => "A message was sent from Aplos Mail".to_owned(),
        EventKind::Starred => "A conversation was starred in Aplos Mail".to_owned(),
        EventKind::Labeled => format!("A conversation was labeled {:?} in Aplos Mail", firing.label.as_deref().unwrap_or_default()),
        EventKind::Snoozed => format!("A conversation was snoozed in Aplos Mail until {}", firing.until_ms.map(iso).unwrap_or_default()),
    }
}

/// What an OpenCode session is told: the hook's words for it, then the event.
fn told(hook: &Hook, firing: &Firing) -> String {
    let from = match &firing.address {
        Some(address) => format!("{} <{address}>", firing.from),
        None => firing.from.clone(),
    };
    let test = if firing.test { " (a test event from test_hook: no mail was touched)" } else { "" };
    let mail = format!(
        "{}{test}, from {from}: \"{}\"\n{}\n\nConversation {}. Read it with Aplos Mail's read_conversation tool.",
        happened(firing),
        firing.subject,
        firing.preview,
        firing.conversation
    );
    match &hook.run {
        Target::Opencode(OpenCodeTarget { prompt: Some(prompt), .. }) if !prompt.trim().is_empty() => format!("{prompt}\n\n{mail}"),
        _ => mail,
    }
}

/// Whether a message with these mailboxes is in the label or folder a hook names: its id, or its
/// name, case-insensitive.
fn labelled(wanted: &str, mailboxes: &[String], names: &HashMap<String, String>) -> bool {
    let wanted = wanted.trim();
    let lower = wanted.to_lowercase();
    mailboxes.iter().any(|id| id == wanted || names.get(id).is_some_and(|name| name.to_lowercase() == lower))
}

/// Every mailbox's name by its id, from Directory once a loop.
async fn boxes(served: &Served, seen: &mut Seen) -> Option<()> {
    if seen.boxes.is_some() {
        return Some(());
    }
    let page = match ask(served, Command::Directory).await {
        Ok(Answer::Directory(page)) => page,
        Ok(_) | Err(_) => return None,
    };
    seen.boxes = Some(page.boxes.iter().map(|b| (b.id.clone(), b.name.clone())).collect());
    Some(())
}

/// One message's mailboxes, from its conversation's tail, asked once a loop.
async fn mailboxes(served: &Served, seen: &mut Seen, key: &Key, message: &str) -> Option<Vec<String>> {
    if seen.tail.as_ref() != Some(key) {
        let page = match ask(served, Command::ReaderTail { key: key.clone() }).await {
            Ok(Answer::Reader(page)) => page,
            Ok(_) | Err(_) => return None,
        };
        seen.tail = Some(key.clone());
        seen.messages = page.messages.iter().map(|m| (m.header.id.clone(), m.header.mailboxes.clone())).collect();
    }
    Some(seen.messages.iter().find(|(id, _)| id == message).map(|(_, mailboxes)| mailboxes.clone()).unwrap_or_default())
}

/// Whether a hook's search finds a conversation, asked once a hook a loop: every page of it, as
/// the app's own search pages it, so a hit past the first page still counts.
async fn found(served: &Served, seen: &mut Seen, hook: &Hook, text: &str, conversation: &str) -> Option<bool> {
    if let Some(hits) = seen.searches.get(&hook.name) {
        return Some(hits.contains(conversation));
    }
    // A search that means to leave a word out finds it all the same: the hook doesn't run on that.
    if !inbox_core::search_text::left_out_words(text).is_empty() {
        return Some(false);
    }
    let mut hits = HashSet::new();
    let mut after = None;
    loop {
        let page = match ask(served, Command::SearchMail { text: text.to_owned(), scope: "@everywhere".into(), limit: 50, after: after.take() }).await {
            Ok(Answer::SearchPage(page)) => page,
            Ok(_) | Err(_) => return None,
        };
        hits.extend(page.hits.iter().map(|hit| hit.row.key.id.clone()));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    let found = hits.contains(conversation);
    seen.searches.insert(hook.name.clone(), hits);
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cmd() -> &'static str {
        if cfg!(windows) { r"C:\Windows\System32\cmd.exe" } else { "/usr/bin/true" }
    }

    fn hooks(value: Value) -> Result<Vec<Hook>, String> {
        parse(&value).map(|(hooks, _)| hooks)
    }

    #[test]
    fn a_file_from_before_events_still_reads_as_new_mail() {
        let read = hooks(json!({"hooks": [{"name": "Invoices", "when": {"from": "@example.com", "important": true}, "run": {"command": [test_cmd()]}}]}));
        let read = read.unwrap_or_default();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].on, vec![EventKind::Arrived]);
        assert_eq!(read[0].by, None);
        assert!(!wants_signals(&read));
    }

    #[test]
    fn a_hook_names_its_events_and_filters() {
        let read = hooks(json!({"hooks": [{
            "name": "Done in feed", "on": ["mail.archived", "mail.starred"],
            "when": {"account": "work", "split": "feed", "from_contains": "digest", "subject_contains": "weekly", "unread_only": true},
            "run": {"url": "http://127.0.0.1:4096/hook"}, "by": "opencode"
        }]}));
        let read = read.unwrap_or_default();
        assert_eq!(read[0].on, vec![EventKind::Archived, EventKind::Starred]);
        assert_eq!(read[0].when.split.as_deref(), Some("feed"));
        assert!(read[0].when.unread_only);
        assert_eq!(read[0].by.as_deref(), Some("opencode"));
        assert!(wants_signals(&read));
    }

    #[test]
    fn what_can_t_run_says_which_hook_and_why() {
        let bad = |hook: Value| hooks(json!({"hooks": [hook]})).err().unwrap_or_default();
        assert!(bad(json!({"name": "x", "on": [], "run": {"command": [test_cmd()]}})).contains("at least one event"));
        assert!(bad(json!({"name": "x", "on": ["mail.arrived", "mail.arrived"], "run": {"command": [test_cmd()]}})).contains("once"));
        assert!(bad(json!({"name": "x", "on": ["mail.exploded"], "run": {"command": [test_cmd()]}})).contains("Hook 1"));
        assert!(bad(json!({"name": "x", "on": ["mail.archived"], "when": {"split": "promos"}, "run": {"command": [test_cmd()]}})).contains("split"));
        assert!(bad(json!({"name": "x", "on": ["mail.archived"], "when": {"search": "invoice"}, "run": {"command": [test_cmd()]}})).contains("mail.arrived alone"));
        assert!(bad(json!({"name": "x", "on": ["mail.archived"], "run": {"command": ["true"]}})).contains("full path"));
        assert!(bad(json!({"name": "x", "on": ["mail.archived"], "run": {"url": "https://example.com/hook"}})).contains("allow_urls"));
        assert!(bad(json!({"name": "x", "on": ["mail.archived"], "run": {"command": [test_cmd()]}, "secret": 1})).contains("Hook 1"));
    }

    #[test]
    fn a_url_off_this_mac_runs_only_when_the_person_listed_it() {
        let hook = json!({"name": "x", "on": ["mail.archived"], "run": {"url": "https://hooks.example.com/crypt/archived"}});
        assert!(parse(&json!({"hooks": [hook.clone()]})).is_err());
        assert!(parse(&json!({"allow_urls": ["https://hooks.example.com/crypt/"], "hooks": [hook.clone()]})).is_ok());
        // Another host that merely begins the same, another path, and plain http are not it.
        assert!(parse(&json!({"allow_urls": ["https://hooks.example.com/other/"], "hooks": [hook.clone()]})).is_err());
        assert!(parse(&json!({"allow_urls": ["https://hooks.example.test/crypt/"], "hooks": [hook]})).is_err());
        let near = json!({"name": "x", "on": ["mail.archived"], "run": {"url": "https://hooks.example.com.evil.example/crypt/archived"}});
        assert!(parse(&json!({"allow_urls": ["https://hooks.example.com/crypt/"], "hooks": [near]})).is_err());
        assert!(parse(&json!({"allow_urls": ["http://example.com/"], "hooks": []})).is_err());
        assert!(parse(&json!({"allow_urls": ["https://user:pw@example.com/"], "hooks": []})).is_err());
    }

    #[test]
    fn the_event_s_json_is_what_the_tools_say_it_is() {
        let hook = hooks(json!({"hooks": [{"name": "h", "on": ["mail.labeled"], "run": {"command": [test_cmd()]}}]})).unwrap_or_default().remove(0);
        let mail = Mail { key: Key::new("acct-a", "c1"), message: String::new(), subject: "Weekly digest".into(), from: "Ada".into(), address: Some("ada@example.com".into()), preview: "First line".into(), unread: false, split: Some("feed".into()), arrived_ms: 0, to: Vec::new() };
        let mut labeled = firing(&hook, EventKind::Labeled, "mail.labeled:5:0".into(), &mail, 1_765_476_245_000);
        labeled.label_id = Some("Label_7".into());
        labeled.label = Some("Receipts".into());
        assert_eq!(
            payload(&labeled),
            json!({
                "event": "mail.labeled", "hook": "h", "id": "mail.labeled:5:0", "at": "2025-12-11T18:04:05Z", "test": false,
                "message": {"account": "acct-a", "conversation": "c1", "message": null, "from": "Ada", "address": "ada@example.com", "subject": "Weekly digest", "preview": "First line", "unread": false, "split": "feed"},
                "label": "Receipts", "label_id": "Label_7",
            })
        );
        let mut arrived = firing(&hook, EventKind::Arrived, "m9".into(), &Mail { message: "m9".into(), unread: true, arrived_ms: 1_765_476_245_000, ..mail.clone() }, 1_765_476_246_000);
        assert_eq!(payload(&arrived)["message"]["arrived"], json!("2025-12-11T18:04:05Z"));
        assert_eq!(payload(&arrived)["message"]["message"], json!("m9"));
        assert_eq!(payload(&arrived)["id"], json!("m9"));
        assert!(payload(&arrived).get("label").is_none());
        arrived.event = EventKind::Snoozed;
        arrived.until_ms = Some(1_765_476_245_000);
        assert_eq!(payload(&arrived)["until"], json!("2025-12-11T18:04:05Z"));
        assert!(payload(&arrived)["message"].get("arrived").is_none());
    }

    #[test]
    fn a_sample_is_plainly_a_sample() {
        let hook = hooks(json!({"hooks": [{"name": "h", "on": ["mail.snoozed"], "when": {"account": "work", "split": "feed"}, "run": {"command": [test_cmd()]}}]})).unwrap_or_default().remove(0);
        let made = payload(&sample(&hook, EventKind::Snoozed, "test:1:0".into(), 1_765_476_245_000));
        assert_eq!(made["test"], json!(true));
        assert_eq!(made["event"], json!("mail.snoozed"));
        assert_eq!(made["message"]["account"], json!("work"));
        assert_eq!(made["message"]["split"], json!("feed"));
        assert_eq!(made["message"]["conversation"], json!("sample-conversation"));
        assert!(made["until"].is_string());
    }

    #[test]
    fn a_log_from_before_events_keeps_its_firings_keys() {
        let old = r#"{"after":7,"firings":[{"hook":"h","conversation":"c","account":"a","message":"m1","subject":"s","from":"f","at_ms":1,"state":"done","tries":1}]}"#;
        let log: Log = serde_json::from_str(old).unwrap_or_default();
        assert_eq!(log.after, Some(7));
        assert_eq!(log.firings[0].event, EventKind::Arrived);
        assert_eq!(log.firings[0].key(), "m1");
    }

    #[test]
    fn the_log_keeps_what_is_still_to_run() {
        let mut log = Log::default();
        for n in 0..(LOGGED + 5) {
            let mut ended = Firing::blank("h", EventKind::Archived, format!("e{n}"), 0);
            ended.state = State::Done;
            log.firings.push(ended);
        }
        log.firings.insert(0, Firing::blank("h", EventKind::Archived, "queued".into(), 0));
        log.trim();
        assert_eq!(log.firings.iter().filter(|firing| firing.state.ended()).count(), LOGGED);
        assert!(log.firings.iter().any(|firing| firing.key() == "queued"));
    }

    #[test]
    fn a_limited_agent_sees_only_its_own_hooks() {
        let read = hooks(json!({"hooks": [
            {"name": "person's", "on": ["mail.archived"], "run": {"command": [test_cmd()]}},
            {"name": "agent's", "on": ["mail.archived"], "run": {"command": [test_cmd()]}, "by": "opencode"}
        ]}))
        .unwrap_or_default();
        let open = Caller { client: "opencode".into(), row: "opencode".into(), name: "OpenCode".into(), scope: inbox_core::scope::Scope::default() };
        let limited = Caller { scope: inbox_core::scope::Scope { allowed_accounts: Some(vec!["work".into()]), ..inbox_core::scope::Scope::default() }, ..Caller { client: "opencode".into(), row: "opencode".into(), name: "OpenCode".into(), scope: inbox_core::scope::Scope::default() } };
        assert!(read.iter().all(|hook| mine(Some(&open), hook)));
        assert!(read.iter().all(|hook| mine(None, hook)));
        assert_eq!(read.iter().filter(|hook| mine(Some(&limited), hook)).map(|hook| hook.name.as_str()).collect::<Vec<_>>(), vec!["agent's"]);
    }

    /// An hour of looks, one every EVERY.
    const HOUR: u64 = 3_600 / EVERY.as_secs();

    /// The loop's looks at new mail with a made-up feed in the engine's place: the seqs of the mail
    /// in it, and how many questions it was asked.
    struct Looking {
        profile: PathBuf,
        logs: Logs,
        mail: i64,
        asked: u64,
    }

    impl Looking {
        fn new(name: &str) -> io::Result<Looking> {
            let profile = std::env::temp_dir().join(format!("aplos-hooks-{name}-{}-{}", std::process::id(), now()));
            std::fs::create_dir_all(&profile)?;
            Ok(Looking { logs: Logs::open(&profile), profile, mail: 0, asked: 0 })
        }

        /// One look, as tick takes it: what it asks, then the place moved and the firings added.
        fn look(&mut self, hooks: &[Hook]) {
            let after = self.logs.lock().after;
            let look = self.logs.look(hooks);
            if look == Look::Nothing {
                return;
            }
            self.asked += 1;
            self.logs.lock().after = Some(self.mail);
            if look == Look::Begin {
                return;
            }
            let mut fresh = Vec::new();
            for seq in after.unwrap_or(0) + 1..=self.mail {
                for hook in hooks.iter().filter(|hook| !hook.off && hook.on.contains(&EventKind::Arrived)) {
                    fresh.push(Firing::blank(&hook.name, EventKind::Arrived, format!("m{seq}"), 0));
                }
            }
            self.logs.add(fresh);
        }

        fn fired(&self) -> Vec<String> {
            self.logs.lock().firings.iter().map(|firing| firing.key().to_owned()).collect()
        }
    }

    impl Drop for Looking {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.profile);
        }
    }

    fn on(events: &[&str]) -> Vec<Hook> {
        hooks(json!({"hooks": [{"name": "h", "on": events, "run": {"command": [test_cmd()]}}]})).unwrap_or_default()
    }

    #[test]
    fn new_mail_is_asked_for_only_while_a_hook_waits_for_it() -> io::Result<()> {
        let mut off = on(&["mail.arrived"]);
        off[0].off = true;
        for (name, hooks, asked) in [
            ("none", Vec::new(), 0),
            ("sent", on(&["mail.sent"]), 0),
            ("off", off, 0),
            ("arrived", on(&["mail.arrived"]), HOUR),
            ("both", on(&["mail.sent", "mail.arrived"]), HOUR),
        ] {
            let mut looking = Looking::new(name)?;
            for _ in 0..HOUR {
                looking.look(&hooks);
            }
            assert_eq!(looking.asked, asked, "{name}");
        }
        Ok(())
    }

    #[test]
    fn the_place_in_the_feed_is_forgotten_once_when_no_hook_waits() -> io::Result<()> {
        let mut looking = Looking::new("forgotten")?;
        // As an earlier version left it: a place kept, and no hook.
        std::fs::write(looking.profile.join(LOG), r#"{"after":7,"firings":[]}"#)?;
        looking.logs = Logs::open(&looking.profile);
        looking.look(&[]);
        assert_eq!(looking.logs.lock().after, None);
        assert_eq!(read_log(&looking.profile).after, None);
        // Nothing is written again: the file taken away stays away.
        std::fs::remove_file(looking.profile.join(LOG))?;
        for _ in 0..HOUR {
            looking.look(&[]);
        }
        assert!(!looking.profile.join(LOG).exists());
        Ok(())
    }

    #[test]
    fn a_hook_fires_only_for_mail_from_after_it_was_written() -> io::Result<()> {
        let hook = on(&["mail.arrived"]);
        let mut looking = Looking::new("later")?;
        looking.look(&[]);
        looking.mail = 3;
        looking.look(&[]);
        // Added later: the mail already here doesn't fire, the next one does, once.
        looking.look(&hook);
        looking.look(&hook);
        assert!(looking.fired().is_empty());
        looking.mail = 4;
        looking.look(&hook);
        looking.look(&hook);
        assert_eq!(looking.fired(), ["m4"]);
        // Removed, and added again after more mail.
        looking.look(&[]);
        looking.mail = 9;
        looking.look(&[]);
        looking.look(&hook);
        looking.look(&hook);
        assert_eq!(looking.fired(), ["m4"]);
        looking.mail = 10;
        looking.look(&hook);
        looking.look(&hook);
        assert_eq!(looking.fired(), ["m4", "m10"]);
        Ok(())
    }

    /// The loop's own looks (Session::tick) with a real engine and made-up mail.
    #[cfg(feature = "lab")]
    mod session {
        use inbox_source::{Actor, Change, ChangePage, Collection, Conversation, Discovery, Entry, Filing, PageEnd, Role};

        use super::*;
        use crate::mesh::reach::{Lab, Place};

        const ACCOUNT: &str = "made-up";
        const LETTERS: usize = 12;

        struct World {
            profile: PathBuf,
            session: Session,
            db: rusqlite::Connection,
        }

        /// A profile with letters that were there before: none is new mail yet.
        fn seed(profile: &Path) {
            let mut store = inbox_store::Store::create(profile, None, true).expect("a mailbox");
            store.init_credentials().expect("credentials");
            store.init_google().expect("google");
            store.init_outbox().expect("outbox");
            store.init_submissions().expect("submissions");
            store.init_attachments().expect("attachments");
            store.init_search().expect("search");
            store.init_local_journal().expect("journal");
            store.enable_projection(0).expect("lists");
            let inbox = || Collection { key: format!("{ACCOUNT}:INBOX"), name: "Inbox".into(), role: Role::Inbox };
            store
                .register(&Discovery {
                    account: ACCOUNT.into(),
                    name: "Made-up".into(),
                    source_kind: "synthetic".into(),
                    identity: Actor { name: "Bea".into(), endpoint: Some("bea@home.test".into()) },
                    mark_hue: 200.0,
                    filing: Filing::Folders,
                    capabilities: vec![],
                    stream: "seed".into(),
                    collections: vec![inbox()],
                    label_colors: vec![],
                })
                .expect("an account");
            let mut changes = vec![Change::Collection(inbox())];
            for n in 0..LETTERS {
                changes.push(Change::Conversation(Conversation { key: format!("c{n}"), title: format!("Letter {n}"), last_ms: now(), category: "People".into(), team: false }));
                changes.push(Change::Entry(Entry {
                    size_estimate: None,
                    key: format!("m{n}"),
                    conversation: format!("c{n}"),
                    author: Actor { name: "Mara".into(), endpoint: Some("mara@friends.test".into()) },
                    to: vec![Actor { name: "Bea".into(), endpoint: Some("bea@home.test".into()) }],
                    cc: vec![],
                    date_ms: now(),
                    preview: "The beans are up.".into(),
                    unread: true,
                    starred: false,
                    collections: vec![format!("{ACCOUNT}:INBOX")],
                    parts: vec![],
                    quoted: None,
                    invite: None,
                }));
            }
            store.ingest(ACCOUNT, "seed", ChangePage { changes, end: PageEnd::Complete("1".into()) }).expect("the letters");
        }

        /// The service as `service::start` makes it, on loopback and without a listener.
        async fn served(profile: &Path) -> Arc<Served> {
            let handle = tokio::runtime::Handle::current();
            let place = Place::Lab(Lab { machine: "lab".into(), name: "Lab".into(), ..Lab::default() });
            let mesh = crate::mesh::Core::open(profile, "lab", false, place, handle.clone()).await;
            let mut options = inbox_engine::Options::new(profile);
            options.fixture = true;
            options.demo = false;
            options.automatic_sync = false;
            options.prefetch = false;
            let hub = crate::hub::Hub::start(options, handle.clone()).expect("the engine");
            let auth = Arc::new(crate::auth::Auth::open(profile).expect("the password file"));
            let remote = crate::tunnel::Remote::new(handle, 1, profile.to_owned());
            let guard = Arc::new(crate::guard::Guard::new(auth.clone(), "secret".to_owned(), 1, remote.status()).expect("the guard"));
            let served = Arc::new(Served {
                hub,
                auth,
                pairing: crate::pairing::Pairing::new(),
                remote,
                guard,
                mesh,
                streams: Arc::default(),
                site: crate::web::Site::find(),
                push: crate::push::Push::open(profile, true, None),
                images: None,
                pictures: inbox_store::image_cache::ImageDiskCache::open(profile),
                port: 1,
                version: "lab".to_owned(),
                stop: tokio::sync::watch::channel(false).0,
            });
            for _ in 0..600 {
                if matches!(ask(&served, Command::Directory).await, Ok(Answer::Directory(_))) {
                    return served;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("the engine didn't start");
        }

        impl World {
            async fn new(name: &str) -> World {
                let profile = std::env::temp_dir().join(format!("aplos-hooks-session-{name}-{}-{}", std::process::id(), now()));
                seed(&profile);
                let served = served(&profile).await;
                let agents = Arc::new(Agents {
                    profile: profile.clone(),
                    clients: crate::agents::clients::Clients::open(&profile),
                    sessions: crate::agents::mcp::Sessions::default(),
                    desktop: crate::agents::native_controls::Desktop::default(),
                    preferences: crate::agents::desktop_preferences::Preferences::open(&profile),
                    owned: crate::agents::scope::Owned::default(),
                    hooks: Shared::open(&profile),
                });
                let db = rusqlite::Connection::open(profile.join("inbox.sqlite")).expect("the mailbox");
                db.busy_timeout(Duration::from_secs(10)).expect("a wait");
                World { session: Session::open(served, agents), profile, db }
            }

            /// The letter comes now. Times count in milliseconds: what is next is later than it.
            async fn comes(&self, n: usize) {
                tokio::time::sleep(Duration::from_millis(5)).await;
                self.comes_at(n, now());
                tokio::time::sleep(Duration::from_millis(5)).await;
            }

            fn comes_at(&self, n: usize, ms: i64) {
                self.db.execute("INSERT INTO arrival(a,entry,conversation,at_ms) VALUES(?1,'m'||?2,'c'||?2,?3)", rusqlite::params![ACCOUNT, n, ms]).expect("an arrival");
            }

            /// hooks.json as an editor saves it.
            async fn write(&self, text: &str) {
                tokio::time::sleep(Duration::from_millis(20)).await;
                std::fs::write(self.profile.join(FILE), text).expect("hooks.json");
            }

            async fn looks(&mut self, many: usize) {
                for _ in 0..many {
                    self.session.tick().await;
                }
            }

            fn fired(&self) -> Vec<String> {
                self.session.logs.lock().firings.iter().map(|firing| firing.key().to_owned()).collect()
            }

            async fn end(self) {
                self.session.served.hub.stop(Duration::from_secs(10)).await;
                let World { profile, session, db } = self;
                drop((session, db));
                let _gone = std::fs::remove_dir_all(profile);
            }
        }

        fn file(event: &str, off: bool) -> String {
            json!({"hooks": [{"name": "h", "on": [event], "off": off, "run": {"command": [test_cmd(), "/C", "exit"]}}]}).to_string()
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn mail_that_comes_while_the_file_is_broken_never_fires() {
            let mut world = World::new("broken").await;
            world.comes(0).await;
            world.write(&file("mail.arrived", false)).await;
            world.looks(2).await;
            assert!(world.fired().is_empty(), "from before the first look of all");
            world.comes(1).await;
            world.looks(2).await;
            assert_eq!(world.fired(), ["m1"]);

            world.write(r#"{"hooks": [{"name": "h", "#).await;
            world.looks(1).await;
            assert!(world.session.problem.is_some());
            assert_eq!(world.session.logs.lock().after, None, "it counts as no hook");
            // More than one question brings, then one after the last look and one right after the repair.
            for n in 0..150 {
                world.comes_at(n % LETTERS, now());
            }
            world.looks(2).await;
            world.comes(2).await;
            world.write(&file("mail.arrived", false)).await;
            world.comes(3).await;
            world.looks(3).await;
            assert_eq!(world.fired(), ["m1"], "nothing from before the look that sees it put right");
            world.comes(4).await;
            world.looks(3).await;
            assert_eq!(world.fired(), ["m1", "m4"], "what comes after fires once");
            world.end().await;
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_hook_first_written_as_the_file_is_put_right_hears_only_new_mail() {
            let hook = |name: &str| json!({"name": name, "on": ["mail.arrived"], "run": {"command": [test_cmd(), "/C", "exit"]}});
            let mut world = World::new("new-hook").await;
            let mut expected: Vec<(String, String)> = Vec::new();
            // In the other's place, then beside it.
            for (at, names) in [&["second"][..], &["second", "third"]].into_iter().enumerate() {
                world.write(&json!({"hooks": [hook("first")]}).to_string()).await;
                world.looks(2).await;
                world.write("{").await;
                world.looks(1).await;
                world.comes(2 * at).await;
                world.looks(2).await;
                world.write(&json!({"hooks": names.iter().map(|name| hook(name)).collect::<Vec<_>>()}).to_string()).await;
                world.looks(2).await;
                world.comes(2 * at + 1).await;
                world.looks(2).await;
                expected.extend(names.iter().map(|name| ((*name).to_owned(), format!("m{}", 2 * at + 1))));
                let fired: Vec<(String, String)> = world.session.logs.lock().firings.iter().map(|firing| (firing.hook.clone(), firing.key().to_owned())).collect();
                assert_eq!(fired, expected);
            }
            world.end().await;
        }

        /// Up to the look that sees it, a hook that is written, switched on or changed hears nothing;
        /// after that, each new mail once.
        #[tokio::test(flavor = "multi_thread")]
        async fn a_hook_hears_what_comes_after_the_look_that_sees_it() {
            let mut world = World::new("since").await;
            let mut expected = Vec::new();
            for (at, before) in [r#"{"hooks": []}"#.to_owned(), file("mail.arrived", true), file("mail.sent", false), "{".to_owned()].into_iter().enumerate() {
                // No place kept from the round before.
                world.write(r#"{"hooks": []}"#).await;
                world.looks(1).await;
                world.write(&before).await;
                world.looks(1).await;
                world.comes(3 * at).await;
                world.write(&file("mail.arrived", false)).await;
                world.comes(3 * at + 1).await;
                world.looks(2).await;
                assert_eq!(world.fired(), expected, "after {before}: it wasn't seen yet");
                world.comes(3 * at + 2).await;
                world.looks(2).await;
                expected.push(format!("m{}", 3 * at + 2));
                assert_eq!(world.fired(), expected, "after {before}");
            }
            world.end().await;
        }

        /// Mail came while the clock was an hour ahead, and the clock was put right.
        #[tokio::test(flavor = "multi_thread")]
        async fn a_clock_set_back_sets_no_new_hook_off_for_old_mail() {
            let mut world = World::new("clock-back").await;
            world.write(r#"{"hooks": []}"#).await;
            world.looks(1).await;
            for n in 0..3 {
                world.comes_at(n, now() + 3_600_000);
            }
            world.looks(2).await;
            world.write(&file("mail.arrived", false)).await;
            world.looks(2).await;
            assert!(world.fired().is_empty(), "{:?}", world.fired());
            world.comes(3).await;
            world.looks(2).await;
            assert_eq!(world.fired(), ["m3"]);
            world.end().await;
        }
    }
}
