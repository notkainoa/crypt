//! Settings › Agents: the person's own agents on this Mac, which reach the mail through the
//! service's MCP server (`inboxctl mcp`). What the section shows, the commands its setup rows
//! copy, and the calls it makes. The calls run on a thread of their own as the service's local
//! client (inbox_server::local), as Remote access's do; nothing here waits for one. Only an app
//! whose mail is the service's has the section.

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use rune::time::Instant;

/// How often the section asks again while Settings is open (an agent connecting).
const AGAIN: Duration = Duration::from_secs(2);
/// How often the declared actions are read again (they're also read as Settings closes).
const ACTIONS_AGAIN: Duration = Duration::from_secs(30);
/// How long a setup row's button says "Copied".
pub const COPIED_FOR: Duration = Duration::from_secs(3);

/// The ids the service gives the two agents Inbox has a setup for.
pub const OPENCODE_ID: &str = "opencode";
pub const CLAUDE_CODE_ID: &str = "claude-code";

/// One of GET /api/agents: an agent that has connected, and what it may do.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Client {
    pub id: String,
    pub name: String,
    /// May send mail.
    #[serde(default)]
    pub send: bool,
    /// May change the setup (accounts, other Macs, remote access).
    #[serde(default)]
    pub manage: bool,
    #[serde(default)]
    pub first_ms: Option<i64>,
    #[serde(default)]
    pub seen_ms: Option<i64>,
    /// Which mail it may see and change: all of it when nothing is named.
    #[serde(default)]
    pub scope: inbox_core::scope::Scope,
}

/// How a hook's last run went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Done,
    Failed,
    Retrying,
    Waiting,
    Unsure,
    Running,
    /// A state this build doesn't know.
    #[serde(other)]
    Other,
}

/// A hook's last run.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Run {
    pub state: RunState,
    /// RFC 3339, UTC.
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
}

impl Run {
    /// When it ran, as Unix ms.
    pub fn at_ms(&self) -> Option<i64> {
        self.at.as_deref()?.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
    }
}

/// One of GET /api/agents' hooks: what runs when new mail comes in (agents set them; they live in
/// the profile's hooks.json). Its trigger and action aren't shown here.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Hook {
    pub name: String,
    #[serde(default)]
    pub off: bool,
    #[serde(default)]
    pub last: Option<Run>,
}

/// GET /api/agents.
#[derive(Clone, Debug, Default, serde::Deserialize)]
struct List {
    #[serde(default)]
    clients: Vec<Client>,
    #[serde(default)]
    hooks: Option<Hooks>,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
struct Hooks {
    #[serde(default)]
    hooks: Vec<Hook>,
    /// Why hooks.json can't be used.
    #[serde(default)]
    problem: Option<String>,
}

/// One of GET /api/agents/actions: something the person can do to conversations, offered in the
/// command menu, a row's menu or the open conversation's More (`crate::contributed`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Action {
    pub id: String,
    pub name: String,
    /// "entry": exactly one conversation; "selection": one or more.
    #[serde(default)]
    pub target: String,
    /// Where it's listed: "menu", "row", "reader".
    #[serde(default)]
    pub show: Vec<String>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub available: bool,
    /// Why it isn't available.
    #[serde(default)]
    pub why: Option<String>,
    /// Its key: "t", "shift+t" or "cmd+shift+t".
    #[serde(default)]
    pub key: Option<String>,
    /// Shown under the pointer on a row.
    #[serde(default)]
    pub hover: bool,
    /// What a hover button says when the name is longer.
    #[serde(default)]
    pub label: Option<String>,
}

/// "t", "shift+t" or "cmd+shift+t" as a key; None for anything else.
fn hotkey(words: &str) -> Option<inbox_core::Hotkey> {
    let mut parts: Vec<&str> = words.split('+').collect();
    let mut last = parts.pop()?.chars();
    let c = last.next()?.to_ascii_lowercase();
    if last.next().is_some() || !c.is_ascii_alphanumeric() {
        return None;
    }
    let (mut shift, mut primary) = (false, false);
    for p in parts {
        match p {
            "shift" => shift = true,
            "cmd" => primary = true,
            _ => return None,
        }
    }
    (shift || !primary).then_some(inbox_core::Hotkey { key: inbox_core::Key::Char(c), shift, primary })
}

impl Action {
    /// As the menus list it.
    fn entry(&self) -> crate::contributed::Entry {
        use crate::contributed::{Entry, Needs, Press, Shown};
        let words = match self.id.as_str() {
            "inbox.send-to-opencode" => "opencode agent",
            "inbox.copy-markdown" => "copy markdown",
            _ => "",
        };
        let on = |place: &str| self.show.iter().any(|s| s == place);
        Entry {
            id: self.id.clone().into(),
            name: self.name.clone().into(),
            words,
            needs: if self.target == "selection" { Needs::Some } else { Needs::One },
            shown: Shown { menu: on("menu"), row: on("row"), reader: on("reader") },
            offered: |_| true,
            press: Press::Action(self.id.clone().into()),
            key: self.key.as_deref().and_then(hotkey),
            hover: self.hover.then(|| self.label.clone().unwrap_or_else(|| self.name.clone()).into()),
        }
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
struct Actions {
    #[serde(default)]
    actions: Vec<Action>,
}

/// An action's answer (POST /api/agents/actions/{id}/run): one line for the notice, and for Copy
/// as Markdown what goes on the clipboard.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct Ran {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub copy: Option<String>,
}

/// The agent a setup row is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    OpenCode,
    ClaudeCode,
}

/// What an agent may do, as one of its choices sets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum May {
    Send,
    Manage,
}

impl May {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "a browser has no section"))]
    fn field(self) -> &'static str {
        match self {
            May::Send => "send",
            May::Manage => "manage",
        }
    }
}

/// What a press in the section asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    Copy(Tool),
    Set(String, May, bool),
    /// Copies one of the prompts for the person's agent (`inbox_core::agent_prompts`), by its id.
    CopyPrompt(&'static str),
    /// Shows or hides one agent's mail access.
    Access(String),
    /// Sets which mail an agent may see and change.
    Scope(String, inbox_core::scope::Scope),
}

enum Ask {
    Refresh,
    Set(String, May, bool),
    Scope(String, inbox_core::scope::Scope),
    Actions,
    /// An action's id, and the conversations' ids.
    Run(String, Vec<String>),
}

enum Told {
    List(Result<List, String>),
    /// The row as the service has it now, for the choice it answers.
    Set((String, May), Result<Client, String>),
    Scope(String, Result<Client, String>),
    Actions(Result<Vec<Action>, String>),
    Ran((String, Vec<String>), Result<Ran, String>),
}

/// Takes what to ask (false: it can't), and where the answers come.
type Worker = (Box<dyn Fn(Ask) -> bool>, mpsc::Receiver<Told>);

#[derive(Default)]
pub struct Agents {
    /// The agents that have connected, most recently seen first; None until the service answers.
    pub clients: Option<Vec<Client>>,
    /// What runs when new mail comes in, in the service's order.
    pub hooks: Vec<Hook>,
    /// Why hooks.json can't be used.
    pub hooks_problem: Option<String>,
    /// Choices pressed whose answer hasn't come: what each shows meanwhile.
    pub wanted: Vec<(String, May, bool)>,
    /// The setup row just copied, and when.
    pub copied: Option<(Tool, Instant)>,
    /// The prompt just copied (its id), and when.
    pub copied_prompt: Option<(&'static str, Instant)>,
    /// The agent whose mail access is shown.
    pub access: Option<String>,
    /// Scopes set whose answer hasn't come: what each agent's access shows meanwhile.
    pub wanted_scope: Vec<(String, inbox_core::scope::Scope)>,
    /// Why the last call didn't do what was asked.
    pub problem: Option<String>,
    /// The problem is that the list couldn't be read: over once it can.
    unread: bool,
    asked: Option<Instant>,
    /// The service's actions it offers now (refused ones aren't offered).
    pub actions: Vec<Action>,
    actions_asked: Option<Instant>,
    /// Runs on their way: the action's id and the conversations' ids.
    running: Vec<(String, Vec<String>)>,
    worker: Option<Worker>,
    /// A headless run's, or a capture's: nothing is asked.
    quiet: bool,
}

impl Agents {
    /// The section for this run; a headless one never asks the service, unless a test asks it to
    /// (INBOX_TEST_AGENTS=1: the section's controls run against a stand-in service).
    pub fn new(headless: bool) -> Agents {
        let asked = inbox_api::lab_var_os!("INBOX_TEST_AGENTS").is_some_and(|v| v == "1");
        Agents { quiet: headless && !asked, ..Agents::default() }
    }

    /// What a choice shows: the press waiting for its answer, else the service's.
    pub fn may(&self, c: &Client, may: May) -> bool {
        match self.wanted.iter().rev().find(|(id, m, _)| *id == c.id && *m == may) {
            Some((_, _, on)) => *on,
            None => match may {
                May::Send => c.send,
                May::Manage => c.manage,
            },
        }
    }

    /// Whether `tool`'s button says "Copied".
    pub fn copied(&self, tool: Tool) -> bool {
        self.copied.is_some_and(|(t, at)| t == tool && at.elapsed() < COPIED_FOR)
    }

    /// Whether the prompt with this id was just copied.
    pub fn copied_prompt(&self, id: &str) -> bool {
        self.copied_prompt.is_some_and(|(p, at)| p == id && at.elapsed() < COPIED_FOR)
    }

    /// Which mail an agent may see, as its access shows it: the change waiting for its answer,
    /// else the service's.
    pub fn scope(&self, c: &Client) -> inbox_core::scope::Scope {
        match self.wanted_scope.iter().rev().find(|(id, _)| *id == c.id) {
            Some((_, scope)) => scope.clone(),
            None => c.scope.clone(),
        }
    }

    /// Whether it was asked (a headless run's never is).
    fn ask(&mut self, ask: Ask, profile: &Path, wake: &Arc<dyn Fn() + Send + Sync>) -> bool {
        if self.quiet {
            return false;
        }
        if self.worker.is_none() {
            self.worker = worker(profile, wake.clone());
        }
        let sent = self.worker.as_ref().is_some_and(|(send, _)| send(ask));
        if !sent {
            self.problem = Some(COULDNT_ASK.to_owned());
        }
        sent
    }

    /// The service's actions as read: the available ones are offered, everywhere they're shown.
    /// Returns whether those differ from the ones offered until now.
    pub fn set_actions(&mut self, all: Vec<Action>) -> bool {
        let before = std::mem::replace(&mut self.actions, all.into_iter().filter(|a| a.available).collect());
        crate::contributed::declare(self.actions.iter().map(Action::entry).collect());
        self.actions != before
    }

    /// Runs action `id` on these conversations, unless the same run is already on its way. What to
    /// say at once if it couldn't be asked.
    pub fn run(&mut self, id: &str, keys: &[inbox_api::Key], profile: &Path, wake: &Arc<dyn Fn() + Send + Sync>) -> Option<Ran> {
        let ids: Vec<String> = keys.iter().map(|k| k.id.clone()).collect();
        let run = (id.to_owned(), ids.clone());
        if self.running.contains(&run) {
            return None;
        }
        if self.quiet {
            return None;
        }
        // Said in the notice, not under Settings' section.
        let was = self.problem.clone();
        if !self.ask(Ask::Run(id.to_owned(), ids), profile, wake) {
            self.problem = was;
            return Some(Ran { ok: false, result: COULDNT_ASK.to_owned(), copy: None });
        }
        self.running.push(run);
        None
    }

    /// Settings closed: the actions are read again (an agent may have declared one meanwhile).
    pub fn settings_closed(&mut self) {
        self.actions_asked = None;
    }

    /// A press in the section. What to copy, if it copies.
    pub fn act(&mut self, act: Act, profile: &Path, wake: &Arc<dyn Fn() + Send + Sync>) -> Option<String> {
        match act {
            Act::Copy(tool) => {
                let exe = std::env::current_exe().ok()?;
                self.copied = Some((tool, Instant::now()));
                Some(setup(tool, &inboxctl(&exe, Path::is_file), profile))
            }
            Act::Set(id, may, on) => {
                self.problem = None;
                self.unread = false;
                self.wanted.push((id.clone(), may, on));
                self.ask(Ask::Set(id, may, on), profile, wake);
                None
            }
            Act::CopyPrompt(id) => {
                let prompt = inbox_core::agent_prompts::prompt(id)?;
                self.copied_prompt = Some((prompt.id, Instant::now()));
                Some(prompt.text.to_owned())
            }
            Act::Access(id) => {
                self.access = if self.access.as_deref() == Some(id.as_str()) { None } else { Some(id) };
                None
            }
            Act::Scope(id, scope) => {
                self.problem = None;
                self.unread = false;
                self.wanted_scope.push((id.clone(), scope.clone()));
                self.ask(Ask::Scope(id, scope), profile, wake);
                None
            }
        }
    }

    /// Settings closed: nothing is asked until it opens again, when the list is read at once.
    pub fn leave(&mut self) {
        self.asked = None;
        self.problem = None;
        self.unread = false;
        self.copied = None;
        self.copied_prompt = None;
        self.access = None;
    }

    /// Between frames while the app's mail is the service's; `section` while Settings shows the
    /// section. Whether it changed, and the actions' answers that came.
    pub fn tick(&mut self, profile: &Path, wake: &Arc<dyn Fn() + Send + Sync>, section: bool) -> (bool, Vec<Ran>) {
        let mut changed = false;
        let mut ran = Vec::new();
        while let Some(told) = self.worker.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) {
            // The actions are read every half minute, nearly always the same: only others are news.
            changed |= !matches!(told, Told::Actions(_));
            match told {
                Told::List(Ok(list)) => {
                    let hooks = list.hooks.unwrap_or_default();
                    self.clients = Some(list.clients);
                    self.hooks = hooks.hooks;
                    self.hooks_problem = hooks.problem;
                    if std::mem::take(&mut self.unread) {
                        self.problem = None;
                    }
                }
                Told::List(Err(e)) => {
                    // Said once; a choice's own problem stays until something else is pressed.
                    if self.problem.is_none() {
                        self.unread = true;
                        self.problem = Some(e);
                    }
                }
                Told::Set((id, may), r) => {
                    if let Some(at) = self.wanted.iter().position(|(i, m, _)| *i == id && *m == may) {
                        self.wanted.remove(at);
                    }
                    match r {
                        Ok(row) => {
                            if let Some(c) = self.clients.as_mut().and_then(|l| l.iter_mut().find(|c| c.id == row.id)) {
                                *c = row;
                            }
                        }
                        Err(e) => {
                            self.unread = false;
                            self.problem = Some(e);
                        }
                    }
                }
                Told::Scope(id, r) => {
                    if let Some(at) = self.wanted_scope.iter().position(|(i, _)| *i == id) {
                        self.wanted_scope.remove(at);
                    }
                    match r {
                        Ok(row) => {
                            if let Some(c) = self.clients.as_mut().and_then(|l| l.iter_mut().find(|c| c.id == row.id)) {
                                *c = row;
                            }
                        }
                        Err(e) => {
                            self.unread = false;
                            self.problem = Some(e);
                        }
                    }
                }
                Told::Actions(Ok(all)) => changed |= self.set_actions(all),
                // Kept as they were: nothing on screen is about the list itself.
                Told::Actions(Err(_)) => {}
                Told::Ran(run, r) => {
                    self.running.retain(|x| *x != run);
                    ran.push(r.unwrap_or_else(|e| Ran { ok: false, result: e, copy: None }));
                }
            }
        }
        if self.actions_asked.is_none_or(|t| t.elapsed() >= ACTIONS_AGAIN) {
            self.actions_asked = Some(Instant::now());
            // Nothing on screen is about the list itself: a failure to ask isn't said.
            let was = self.problem.clone();
            if !self.ask(Ask::Actions, profile, wake) {
                self.problem = was;
            }
        }
        if !section {
            return (changed, ran);
        }
        if let Some((_, at)) = self.copied
            && at.elapsed() >= COPIED_FOR
        {
            self.copied = None;
            changed = true;
        }
        if let Some((_, at)) = self.copied_prompt
            && at.elapsed() >= COPIED_FOR
        {
            self.copied_prompt = None;
            changed = true;
        }
        if self.asked.is_none_or(|t| t.elapsed() >= AGAIN) && self.wanted.is_empty() && self.wanted_scope.is_empty() {
            self.asked = Some(Instant::now());
            self.ask(Ask::Refresh, profile, wake);
        }
        (changed, ran)
    }

    /// For a capture: the two built-in actions, and (with `custom`) one an agent declared.
    pub fn sample_actions(custom: bool) -> Vec<Action> {
        let action = |id: &str, name: &str, target: &str, show: &[&str], kind: &str, builtin: bool| Action {
            id: id.to_owned(),
            name: name.to_owned(),
            target: target.to_owned(),
            show: show.iter().map(|s| (*s).to_owned()).collect(),
            kind: kind.to_owned(),
            builtin,
            available: true,
            why: None,
            key: None,
            hover: false,
            label: None,
        };
        let mut out = vec![
            Action { hover: true, label: Some("OpenCode".to_owned()), ..action("inbox.send-to-opencode", "Send to OpenCode", "selection", &["menu", "row", "reader"], "opencode", true) },
            action("inbox.copy-markdown", "Copy as Markdown", "selection", &["menu", "row", "reader"], "copy", true),
        ];
        if custom {
            out.push(action("me.summarize", "Summarize in OpenCode", "entry", &["row", "menu"], "opencode", false));
        }
        out
    }

    /// For a capture: the built-in actions and one an agent declared with a key, both shown under
    /// the pointer.
    pub fn sample_hover_actions() -> Vec<Action> {
        let mut out = Self::sample_actions(false);
        out.push(Action {
            id: "me.file".to_owned(),
            name: "File in my tracker".to_owned(),
            target: "selection".to_owned(),
            show: vec!["row".to_owned(), "menu".to_owned()],
            kind: "command".to_owned(),
            builtin: false,
            available: true,
            why: None,
            key: Some("shift+t".to_owned()),
            hover: true,
            label: Some("File".to_owned()),
        });
        out
    }

    /// For a capture: these agents, and nothing asked.
    pub fn sample(clients: Vec<Client>) -> Agents {
        Agents { clients: Some(clients), quiet: true, ..Agents::default() }
    }
}

/// The `inboxctl` beside the running program: the bundle's Helpers one (Contents/MacOS/Inbox →
/// Contents/Helpers/inboxctl) when there is one, else the one in the program's own folder (a
/// development build's target/debug).
pub fn inboxctl(exe: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let dir = exe.parent().unwrap_or(Path::new(""));
    let helper = dir.parent().map(|contents| contents.join("Helpers").join("inboxctl"));
    match helper {
        Some(h) if dir.file_name().is_some_and(|n| n == "MacOS") && exists(&h) => h,
        _ => dir.join("inboxctl"),
    }
}

/// Said when the service can't be asked at all.
const COULDNT_ASK: &str = "Aplos Mail couldn't ask its service.";

/// A path as one word for a shell: single-quoted, a quote in it closed and escaped.
fn quoted(p: &Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', r"'\''"))
}

/// An id as one segment of a path: every byte but the unreserved characters percent-encoded.
#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "a browser has no section"))]
fn segment(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for b in id.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The command that adds Inbox's MCP server to `tool` for every project.
pub fn setup(tool: Tool, inboxctl: &Path, profile: &Path) -> String {
    let client = match tool { Tool::OpenCode => OPENCODE_ID, Tool::ClaudeCode => CLAUDE_CODE_ID };
    let server = format!("{} --profile {} mcp --client {client}", quoted(inboxctl), quoted(profile));
    match tool {
        Tool::OpenCode => format!("opencode mcp add inbox --global -- {server}"),
        Tool::ClaudeCode => format!("claude mcp add --scope user inbox -- {server}"),
    }
}

#[cfg(target_arch = "wasm32")]
fn worker(_: &Path, _: Arc<dyn Fn() + Send + Sync>) -> Option<Worker> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn worker(profile: &Path, wake: Arc<dyn Fn() + Send + Sync>) -> Option<Worker> {
    use inbox_server::local::call;
    use serde_json::{Value, json};
    fn as_<T: serde::de::DeserializeOwned>(r: Result<Value, inbox_server::local::CallError>) -> Result<T, String> {
        r.map_err(|e| e.to_string()).and_then(|v| serde_json::from_value(v).map_err(|_| "Aplos Mail's service gave an answer that couldn't be read.".to_owned()))
    }
    let (tx, asks) = mpsc::channel::<Ask>();
    let (told, rx) = mpsc::channel::<Told>();
    let profile = profile.to_path_buf();
    let work = move || {
        while let Ok(ask) = asks.recv() {
            let answer = match ask {
                Ask::Refresh => Told::List(as_::<List>(call(&profile, "GET", "/api/agents", None))),
                Ask::Set(id, may, on) => {
                    let body = json!({ may.field(): on });
                    let r = as_::<Client>(call(&profile, "PUT", &format!("/api/agents/clients/{}", segment(&id)), Some(&body)));
                    Told::Set((id, may), r)
                }
                Ask::Scope(id, scope) => {
                    let body = json!({ "scope": scope });
                    let r = call(&profile, "PUT", &format!("/api/agents/clients/{}", segment(&id)), Some(&body));
                    Told::Scope(id, as_::<Client>(r))
                }
                Ask::Actions => Told::Actions(as_::<Actions>(call(&profile, "GET", "/api/agents/actions", None)).map(|a| a.actions)),
                Ask::Run(id, conversations) => {
                    let body = json!({ "conversations": conversations });
                    let r = as_::<Ran>(call(&profile, "POST", &format!("/api/agents/actions/{}/run", segment(&id)), Some(&body)));
                    Told::Ran((id, conversations), r)
                }
            };
            if told.send(answer).is_err() {
                return;
            }
            wake();
        }
    };
    std::thread::Builder::new().name("inbox-agents".into()).spawn(work).ok()?;
    Some((Box::new(move |ask| tx.send(ask).is_ok()), rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The actions are read every half minute. Before: each answer built the window again, 120 an hour.
    #[test]
    fn the_same_actions_again_are_no_news() {
        let (told, rx) = mpsc::channel();
        let mut agents = Agents { worker: Some((Box::new(|_| true), rx)), ..Agents::default() };
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let mut hears = |answer: Result<Vec<Action>, String>| {
            told.send(Told::Actions(answer)).expect("sent");
            agents.tick(Path::new("nowhere"), &wake, false).0
        };
        assert!(hears(Ok(Agents::sample_actions(false))), "the first are");
        let hour = (0..120).filter(|_| hears(Ok(Agents::sample_actions(false)))).count();
        assert_eq!(hour, 0, "an hour of the same");
        assert!(!hears(Err("away".to_owned())), "they stay as they were");
        assert!(hears(Ok(Agents::sample_actions(true))), "an agent declared one");
        let refused = Agents::sample_actions(true).into_iter().map(|a| Action { available: a.builtin, ..a }).collect();
        assert!(hears(Ok(refused)), "and it isn't offered any more");
        assert!(crate::contributed::find("me.summarize").is_none());
    }
}
