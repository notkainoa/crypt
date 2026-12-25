//! The clients that have connected to /mcp on this Mac, and what each may do:
//! `<profile>/agent-clients.json`, written by the service alone. A client is known by the id in
//! the owner's local bridge configuration. Reading and organizing are open to every client, known or
//! not; sending and the setup only to one the person allowed.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use inbox_core::scope::Scope;

use super::Tier;

/// The list in a profile, and the file written beside it before it is renamed in.
const FILE: &str = "agent-clients.json";
const TMP: &str = "agent-clients.json.tmp";
/// The most clients kept: a new one past these drops the least recently seen.
const CLIENTS: usize = 32;
/// The most clients without a limit whose going is remembered; one with a limit always is.
const GONE: usize = 256;
/// The longest an id or a name may be.
const LEN: usize = 40;
/// seen_ms is written at most this often.
const SAVED_EVERY: Duration = Duration::from_secs(60);

/// One client, as Settings › Agents lists it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Client {
    /// The client's own name for itself, cleaned (`id_of`): "opencode", "claude-code".
    pub id: String,
    /// What Settings calls it (`name_of`): "OpenCode", "Claude Code", else the name it gave.
    pub name: String,
    /// May send mail.
    #[serde(default)]
    pub send: bool,
    /// May change the setup.
    #[serde(default)]
    pub manage: bool,
    /// What of the mail it may see and change: all of it when nothing is named.
    #[serde(default)]
    pub scope: Scope,
    /// When it first and last connected, Unix ms.
    pub first_ms: i64,
    pub seen_ms: i64,
}

/// agent-clients.json as it is written.
#[derive(serde::Serialize, serde::Deserialize)]
struct ClientsFile {
    clients: Vec<Client>,
    /// What of the mail each client that is no longer listed could see: its row comes back with that,
    /// and its hooks hear no more. Without it, a limit was gone with its row, and nothing said so.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    gone: BTreeMap<String, Scope>,
}

pub struct Clients {
    path: PathBuf,
    state: Mutex<State>,
}

struct State {
    rows: Vec<Client>,
    gone: BTreeMap<String, Scope>,
    /// When the rows were last saved, or last tried: seen_ms is written at most a minute apart.
    saved_at: Option<Instant>,
}

impl State {
    /// Takes a row off the list; what it could see is kept.
    fn drop_row(&mut self, at: usize) {
        let row = self.rows.remove(at);
        self.gone.insert(row.id, row.scope);
        while self.gone.values().filter(|scope| scope.is_open()).count() > GONE {
            let Some(id) = self.gone.iter().find(|(_, scope)| scope.is_open()).map(|(id, _)| id.clone()) else { break };
            self.gone.remove(&id);
        }
    }
}

impl Clients {
    /// The profile's list; empty when there is none or it can't be read.
    pub fn open(profile: &Path) -> Clients {
        let path = profile.join(FILE);
        let (rows, gone) = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice::<ClientsFile>(&bytes).ok()).map_or_else(Default::default, |file| (file.clients, file.gone));
        Clients { path, state: Mutex::new(State { rows, gone, saved_at: None }) }
    }

    /// A client connected (or asked something): its row, made on its first time.
    pub fn seen(&self, given: &str) -> Client {
        let id = id_of(given);
        let name = name_of(&id, given);
        let now = now();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let here = state.rows.iter().position(|c| c.id == id);
        let client = match here {
            Some(at) => {
                let row = &mut state.rows[at];
                row.name = name;
                row.seen_ms = now;
                row.clone()
            }
            None => {
                // A full list makes room: the least recently seen goes.
                while state.rows.len() >= CLIENTS {
                    let Some((at, _)) = state.rows.iter().enumerate().min_by_key(|(_, c)| c.seen_ms) else { break };
                    state.drop_row(at);
                }
                // One that was here before has the limits it had.
                let scope = state.gone.remove(&id).unwrap_or_default();
                let row = Client { id, name, send: false, manage: false, scope, first_ms: now, seen_ms: now };
                state.rows.push(row.clone());
                row
            }
        };
        // A new client is written at once; one already here, when its seen_ms has moved a minute.
        if here.is_none() || state.saved_at.is_none_or(|at| at.elapsed() >= SAVED_EVERY) {
            state.saved_at = Some(Instant::now());
            // Best effort: the client is known here whether or not this could be written.
            let _ignored = self.save(&state);
        }
        client
    }

    /// What of the mail a client may see, listed or not any more; None for one never heard of.
    pub fn scope_of(&self, id: &str) -> Option<Scope> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.rows.iter().find(|c| c.id == id).map(|c| &c.scope).or_else(|| state.gone.get(id)).cloned()
    }

    /// Whether the client may do what `tier` names.
    pub fn allows(&self, id: &str, tier: Tier) -> bool {
        if matches!(tier, Tier::Read | Tier::Organize) {
            return true;
        }
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.rows.iter().find(|c| c.id == id).is_some_and(|c| if tier == Tier::Send { c.send } else { c.manage })
    }

    /// Every client, the most recently seen first.
    pub fn list(&self) -> Vec<Client> {
        let mut rows = self.state.lock().unwrap_or_else(|e| e.into_inner()).rows.clone();
        rows.sort_by_key(|row| std::cmp::Reverse(row.seen_ms));
        rows
    }

    /// Allows or stops one tier (Send or Manage) for a known client; its row, None when unknown.
    pub fn set(&self, id: &str, tier: Tier, on: bool) -> Option<Client> {
        if id == "unbound" && on { return None; }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let at = state.rows.iter().position(|c| c.id == id)?;
        match tier {
            Tier::Read | Tier::Organize => {}
            Tier::Send | Tier::Manage => {
                let row = &mut state.rows[at];
                if tier == Tier::Send {
                    row.send = on;
                } else {
                    row.manage = on;
                }
                state.saved_at = Some(Instant::now());
                // Best effort: what is in force here stands whether or not it could be written.
                let _ignored = self.save(&state);
            }
        }
        state.rows.get(at).cloned()
    }

    /// Sets what of the mail a known client may see and change; its row, None when it is unknown
    /// or the change couldn't be written (it is not in force then: a limit that would be gone
    /// after a restart is not one to rely on).
    pub fn set_scope(&self, id: &str, scope: Scope) -> Option<Client> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let at = state.rows.iter().position(|c| c.id == id)?;
        let before = std::mem::replace(&mut state.rows[at].scope, scope);
        state.saved_at = Some(Instant::now());
        if self.save(&state).is_err() {
            state.rows[at].scope = before;
            return None;
        }
        state.rows.get(at).cloned()
    }

    /// Forgets a client and what it was allowed; false when it wasn't known. Its limits stay for when
    /// it comes back, and for the hooks it wrote.
    pub fn forget(&self, id: &str) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(at) = state.rows.iter().position(|c| c.id == id) else { return false };
        state.drop_row(at);
        state.saved_at = Some(Instant::now());
        // Best effort: one forgotten here stays forgotten whether or not this could be written.
        let _ignored = self.save(&state);
        true
    }

    /// Writes the list beside itself, flushed, and renames it in: a crash leaves the old file whole.
    fn save(&self, state: &State) -> io::Result<()> {
        use std::io::Write as _;
        let text = serde_json::to_vec_pretty(&ClientsFile { clients: state.rows.clone(), gone: state.gone.clone() }).map_err(io::Error::other)?;
        let tmp = self.path.with_file_name(TMP);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        options.open(&tmp).and_then(|mut file| file.write_all(&text).and_then(|()| file.sync_all()))?;
        inbox_platform::atomic_replace(&tmp, &self.path)
    }
}

/// A client's id from the name it gives.
pub fn id_of(given: &str) -> String {
    let mut id = String::new();
    for c in given.chars().map(|c| c.to_ascii_lowercase()) {
        if c.is_ascii_alphanumeric() {
            id.push(c);
        } else if matches!(c, ' ' | '_' | '.' | '-') && !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
        if id.len() >= LEN {
            break;
        }
    }
    let id = id.trim_end_matches('-');
    if id.is_empty() { "unknown".to_owned() } else { id.to_owned() }
}

/// What Settings calls a client.
pub fn name_of(id: &str, given: &str) -> String {
    match id {
        "opencode" => "OpenCode".to_owned(),
        "claude-code" => "Claude Code".to_owned(),
        "codex" => "Codex".to_owned(),
        "cursor" => "Cursor".to_owned(),
        "zed" => "Zed".to_owned(),
        _ => {
            let cleaned: String = given.chars().filter(|c| !c.is_control()).collect();
            let cleaned = cleaned.trim();
            if cleaned.is_empty() { "Unknown agent".to_owned() } else { cleaned.chars().take(LEN).collect() }
        }
    }
}

/// Unix milliseconds, 0 for a clock set before 1970.
fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let dir = std::env::temp_dir().join(format!("inbox-agent-clients-{name}-{}", std::process::id()));
            let _gone = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a folder");
            Dir(dir)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn work() -> Scope {
        Scope { allowed_accounts: Some(vec!["work".into()]), ..Scope::default() }
    }

    /// Forgotten, a client loses what it was allowed and keeps what it was held to: it is there again
    /// at its next request.
    #[test]
    fn a_limit_outlives_its_entry() {
        let dir = Dir::new("forget");
        let clients = Clients::open(&dir.0);
        clients.seen("claude-code");
        clients.set("claude-code", Tier::Send, true).expect("known");
        clients.set_scope("claude-code", work()).expect("kept");
        assert!(clients.forget("claude-code"));
        assert!(clients.list().is_empty());
        assert_eq!(clients.scope_of("claude-code"), Some(work()), "for the hooks it wrote");
        // Also after a restart.
        let clients = Clients::open(&dir.0);
        assert_eq!(clients.scope_of("claude-code"), Some(work()));
        let back = clients.seen("claude-code");
        assert_eq!((back.scope, back.send), (work(), false));
        // The person lifts it, and then it is lifted.
        clients.set_scope("claude-code", Scope::default()).expect("kept");
        assert!(clients.forget("claude-code"));
        assert!(clients.seen("claude-code").scope.is_open());
    }

    /// Pushed out of a full list, the same.
    #[test]
    fn a_limit_outlives_a_full_list() {
        let dir = Dir::new("full");
        let clients = Clients::open(&dir.0);
        clients.seen("limited");
        clients.set_scope("limited", work()).expect("kept");
        clients.state.lock().expect("the list").rows[0].seen_ms = 1;
        for n in 0..CLIENTS + GONE + 10 {
            clients.seen(&format!("other-{n}"));
        }
        assert!(!clients.list().iter().any(|c| c.id == "limited"), "it was pushed out");
        assert_eq!(clients.scope_of("limited"), Some(work()));
        assert!(clients.state.lock().expect("the list").gone.len() <= GONE + 1, "the others aren't kept without end");
        assert_eq!(clients.seen("limited").scope, work());
        assert_eq!(clients.scope_of("never-here"), None);
    }

    /// A list from before limits outlived their entry is read as it was.
    #[test]
    fn a_list_from_before_still_reads() {
        let dir = Dir::new("before");
        std::fs::write(dir.0.join(FILE), r#"{"clients":[{"id":"codex","name":"Codex","scope":{"allowed_accounts":["work"]},"first_ms":1,"seen_ms":2}]}"#).expect("written");
        assert_eq!(Clients::open(&dir.0).scope_of("codex"), Some(work()));
    }
}
