//! inbox-mail: mail actions, undo, changes made elsewhere, new mail and restarts, driven through
//! the service's `POST /api/command` against the in-repo Gmail stand-in.
//!
//! A trial gets a throwaway profile and its own stand-in (scripts/gmail-fixture.ts): four
//! conversations in alpha's inbox, a label, an account signed in with `inboxctl` for changes, and
//! `inbox --serve` on a test port. The model acts on a conversation only where docs/style.md
//! offers the action, by where the conversation is (Inbox, Archived, Trash, Spam), and every step
//! is one command and its observation: the six lists, Directory's two counts, and after Settle
//! what the stand-in itself holds for each message.
//!
//! What each list holds follows docs/style.md's "Trash and Spam": mail in Trash or Spam is in no
//! other list (Starred and labels hide it), and the stand-in keeps the labels it had there.
//!
//! To run it from the repository (README.md), point INBOX_BIN, INBOXCTL_BIN and INBOX_REPO at the
//! built programs and the checkout and BUN at bun, then
//! `tear test inbox-mail --manifest tools/tear/Cargo.toml --runs 30 --max-steps 15`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use tear_mbt_core::{Choice, HostAdapter, IdleRule, MbtError, Model, Transition};
use tear_run::stepping::{SteppingRegistry, SuiteRegistration};
use tempfile::TempDir;

/// The conversations a trial starts with, and the most it may hold: two more can arrive.
const SEEDS: usize = 4;
const MAX_CONVS: usize = 6;
/// The label a trial makes in the account, and puts on and takes off conversations.
const LABEL: &str = "Tear";
/// The scope the host's own stand-in token asks for: the one the actions need.
const SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";
/// The stand-in checks PKCE, so the host's token uses a fixed verifier and its S256 challenge
/// (the SHA-256 of the verifier, base64url, unpadded).
const VERIFIER: &str = "the-mesh-suite-code-verifier-of-forty-three-or-more";
const CHALLENGE: &str = "xCvqZdhfYMF1boipvSwZzhwKGmgOcgO1j5v9VxXaPHM";
/// How long a stand-in, a sign-in or the service may take to be ready.
const START: Duration = Duration::from_secs(30);
/// How long a change made elsewhere or a new conversation may take to show.
const APPEAR: Duration = Duration::from_secs(10);
/// How long Settle waits for the engine and the stand-in to agree.
const SETTLE: Duration = Duration::from_secs(15);
/// How long a service gets to stop before it is killed.
const STOP: Duration = Duration::from_secs(10);
/// How often a wait looks again.
const POLL: Duration = Duration::from_millis(50);

// ---------------------------------------------------------------------------------------------
// The model
// ---------------------------------------------------------------------------------------------

/// Where a conversation is, as docs/style.md's lists show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Place {
    Inbox,
    /// All mail without the inbox.
    Archived,
    Trash,
    Spam,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Conversation {
    pub subject: String,
    pub place: Place,
    pub unread: bool,
    pub starred: bool,
    /// The trial's label is on it; mail in Trash or Spam keeps labels the lists don't show.
    pub labeled: bool,
}

/// One action still on the undo stack, with the conversation exactly as it was before it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Done {
    pub subject: String,
    /// The action, which says which fields an undo restores.
    pub action: Act,
    /// The conversation exactly as it was before it.
    pub before: Conversation,
    /// The conversation as the action left it: an undo is skipped when one of the fields it
    /// changed has another value now (docs/engine.md round 7: an undo never undoes what was done
    /// elsewhere).
    pub after: Conversation,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MailState {
    /// Oldest first; a delivery goes after the last.
    pub conversations: Vec<Conversation>,
    /// Newest last: Undo takes the one at the end.
    pub done: Vec<Done>,
    /// The engine has nothing pending (a Settle just passed), so a change can be made elsewhere.
    pub settled: bool,
}

/// What a conversation offers, named as docs/style.md does. A flag is only offered when setting
/// it changes something: the engine answers NoChange for an action already true.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Act {
    /// Done: out of the inbox.
    Archive,
    Trash,
    /// Back out of Trash or Spam (Shift-E, "moves it to the inbox, out of Trash or Spam").
    MoveToInbox,
    /// true marks spam; false is "Not spam", which moves it to the inbox.
    Spam(bool),
    Read(bool),
    Star(bool),
    /// The trial's label on (true) or off (false).
    Label(bool),
}

/// A change made elsewhere, as Gmail's messages.modify makes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Remote {
    Archive,
    Read,
    Unread,
    Star,
    Unstar,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MailAction {
    Do {
        conv: String,
        action: Act,
    },
    Undo,
    /// A change made elsewhere, then the engine asked for new mail.
    Remote {
        conv: String,
        change: Remote,
    },
    /// A new conversation arrives in the inbox, unread: the newest of all.
    Deliver,
    /// Waits for the engine and the stand-in to agree, and observes what the stand-in holds.
    Settle,
    Restart,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub total: usize,
    pub unread: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub subject: String,
    pub unread: bool,
    pub starred: bool,
}

/// The six lists an observation reads, newest first as View orders them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lists {
    pub inbox: Vec<Row>,
    /// All mail: everything not in Trash or Spam.
    pub all: Vec<Row>,
    pub trash: Vec<Row>,
    pub spam: Vec<Row>,
    /// Starred, which hides mail in Trash and Spam.
    pub starred: Vec<Row>,
    /// The trial's label, which hides them too.
    pub labeled: Vec<Row>,
}

/// What the stand-in holds for a conversation: the labels it has there, as a place and flags.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub subject: String,
    pub place: Place,
    pub unread: bool,
    pub starred: bool,
    pub labeled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailObs {
    pub lists: Lists,
    pub inbox: Counts,
    pub starred: Counts,
    /// The stand-in's own labels, after a Settle only.
    pub held: Option<Vec<Held>>,
}

#[derive(Clone, Copy)]
pub struct MailModel;

impl Model for MailModel {
    type State = MailState;
    type Action = MailAction;
    type Obs = MailObs;

    fn id(&self) -> &'static str {
        "inbox-mail"
    }

    fn description(&self) -> &'static str {
        "Mail actions, undo, changes made elsewhere, new mail and restarts through the service's POST /api/command, against the Gmail stand-in"
    }

    fn initial(&self) -> Self::State {
        MailState {
            conversations: (0..SEEDS)
                .map(|n| Conversation {
                    subject: format!("tear {n}"),
                    place: Place::Inbox,
                    unread: true,
                    starred: false,
                    labeled: false,
                })
                .collect(),
            done: Vec::new(),
            settled: false,
        }
    }

    fn choices(&self, state: &Self::State) -> Vec<Choice<Self::Action>> {
        let mut choices = Vec::new();
        for conv in &state.conversations {
            for action in offered(conv) {
                choices.push(
                    Choice::exact(MailAction::Do {
                        conv: conv.subject.clone(),
                        action,
                    })
                    .weighted(2),
                );
            }
            // A change made elsewhere wants a quiet engine: one command, then read again.
            if state.settled {
                for change in remotes(conv) {
                    choices.push(
                        Choice::exact(MailAction::Remote {
                            conv: conv.subject.clone(),
                            change,
                        })
                        .weighted(1),
                    );
                }
            }
        }
        if !state.done.is_empty() {
            choices.push(Choice::exact(MailAction::Undo).weighted(3));
        }
        if state.conversations.len() < MAX_CONVS {
            choices.push(Choice::exact(MailAction::Deliver).weighted(2));
        }
        choices.push(Choice::exact(MailAction::Settle).weighted(5));
        choices.push(Choice::exact(MailAction::Restart).weighted(1));
        choices
    }

    fn step(&self, state: &Self::State, action: &Self::Action) -> Transition<Self::State, Self::Obs> {
        let mut next = state.clone();
        match action {
            MailAction::Do { conv, action } => {
                let i = next.index(conv);
                let before = next.conversations[i].clone();
                apply(&mut next.conversations[i], action);
                next.done.push(Done {
                    subject: conv.clone(),
                    action: action.clone(),
                    before,
                    after: next.conversations[i].clone(),
                });
                next.settled = false;
            }
            MailAction::Undo => {
                if let Some(done) = next.done.pop() {
                    let i = next.index(&done.subject);
                    undo(&mut next.conversations[i], &done);
                }
                next.settled = false;
            }
            MailAction::Remote { conv, change } => {
                let i = next.index(conv);
                elsewhere(&mut next.conversations[i], *change);
            }
            MailAction::Deliver => {
                next.conversations.push(Conversation {
                    subject: format!("tear {}", next.conversations.len()),
                    place: Place::Inbox,
                    unread: true,
                    starred: false,
                    labeled: false,
                });
                next.settled = false;
            }
            MailAction::Settle => next.settled = true,
            MailAction::Restart => next.settled = false,
        }
        let held = matches!(action, MailAction::Settle).then(|| {
            next.conversations
                .iter()
                .map(|c| Held {
                    subject: c.subject.clone(),
                    place: c.place,
                    unread: c.unread,
                    starred: c.starred,
                    labeled: c.labeled,
                })
                .collect()
        });
        Transition::exact(next.clone(), observe(&next, held))
    }

    /// What the places, flags, labels and the undo stack look like, for novelty to move through.
    fn coverage_key(&self, state: &Self::State) -> Option<Value> {
        let place = |p: Place| state.conversations.iter().filter(|c| c.place == p).count();
        Some(json!({
            "conversations": state.conversations.len(),
            "inbox": place(Place::Inbox),
            "archived": place(Place::Archived),
            "trash": place(Place::Trash),
            "spam": place(Place::Spam),
            "unread": state.conversations.iter().filter(|c| c.unread).count(),
            "starred": state.conversations.iter().filter(|c| c.starred).count(),
            "labeled": state.conversations.iter().filter(|c| c.labeled).count(),
            "done": state.done.len(),
            "settled": state.settled,
        }))
    }
}

impl MailState {
    fn index(&self, subject: &str) -> usize {
        self.conversations
            .iter()
            .position(|c| c.subject == subject)
            .unwrap_or_else(|| panic!("no conversation {subject:?} in the model's state"))
    }
}

/// The actions a conversation offers where it is, from docs/style.md's "Trash and Spam".
fn offered(conv: &Conversation) -> Vec<Act> {
    let flags = |out: &mut Vec<Act>| {
        out.push(Act::Read(conv.unread));
        out.push(Act::Star(!conv.starred));
    };
    match conv.place {
        Place::Inbox => {
            let mut out = vec![Act::Archive, Act::Trash, Act::Spam(true)];
            flags(&mut out);
            out.push(Act::Label(!conv.labeled));
            out
        }
        Place::Archived => {
            let mut out = vec![Act::MoveToInbox, Act::Trash, Act::Spam(true)];
            flags(&mut out);
            out.push(Act::Label(!conv.labeled));
            out
        }
        Place::Trash => {
            let mut out = vec![Act::MoveToInbox];
            flags(&mut out);
            out
        }
        // Star is not among the actions docs/style.md offers in Spam.
        Place::Spam => vec![Act::Spam(false), Act::Trash, Act::Read(conv.unread)],
    }
}

/// The changes made elsewhere that change what the lists show: archive only where it takes the
/// conversation out of the inbox, a flag only where setting it changes something, so the wait
/// for the change to show is a wait for a change.
fn remotes(conv: &Conversation) -> Vec<Remote> {
    let mut out = Vec::new();
    if conv.place == Place::Inbox {
        out.push(Remote::Archive);
    }
    out.push(if conv.unread { Remote::Read } else { Remote::Unread });
    out.push(if conv.starred { Remote::Unstar } else { Remote::Star });
    out
}

fn apply(conv: &mut Conversation, action: &Act) {
    match action {
        Act::Archive => conv.place = Place::Archived,
        Act::Trash => conv.place = Place::Trash,
        Act::MoveToInbox => conv.place = Place::Inbox,
        Act::Spam(true) => conv.place = Place::Spam,
        Act::Spam(false) => conv.place = Place::Inbox,
        Act::Read(read) => conv.unread = !read,
        Act::Star(star) => conv.starred = *star,
        Act::Label(apply) => conv.labeled = *apply,
    }
}

/// A change made elsewhere, as the engine's sync applies the stand-in's labels to the store.
fn elsewhere(conv: &mut Conversation, change: Remote) {
    match change {
        Remote::Archive => {
            if conv.place == Place::Inbox {
                conv.place = Place::Archived;
            }
        }
        Remote::Read => conv.unread = false,
        Remote::Unread => conv.unread = true,
        Remote::Star => conv.starred = true,
        Remote::Unstar => conv.starred = false,
    }
}

/// Undoes one action on a conversation as the engine does: it never undoes what was done
/// elsewhere, so when a field the action changed has another value now the undo is skipped and
/// the conversation stays as it is; otherwise only the fields it changed go back, since a change
/// elsewhere to the others stays.
fn undo(conv: &mut Conversation, done: &Done) {
    match &done.action {
        Act::Archive | Act::Trash | Act::MoveToInbox | Act::Spam(_) => {
            if conv.place == done.after.place {
                conv.place = done.before.place;
            }
        }
        Act::Read(_) => {
            if conv.unread == done.after.unread {
                conv.unread = done.before.unread;
            }
        }
        Act::Star(_) => {
            if conv.starred == done.after.starred {
                conv.starred = done.before.starred;
            }
        }
        Act::Label(_) => {
            if conv.labeled == done.after.labeled {
                conv.labeled = done.before.labeled;
            }
        }
    }
}

/// The lists, the two counts and (after a Settle) the stand-in's state the model predicts.
fn observe(state: &MailState, held: Option<Vec<Held>>) -> MailObs {
    let mut lists = Lists::default();
    for conv in state.conversations.iter().rev() {
        let row = Row {
            subject: conv.subject.clone(),
            unread: conv.unread,
            starred: conv.starred,
        };
        match conv.place {
            Place::Inbox => lists.inbox.push(row.clone()),
            Place::Trash => lists.trash.push(row.clone()),
            Place::Spam => lists.spam.push(row.clone()),
            Place::Archived => {}
        }
        if !matches!(conv.place, Place::Trash | Place::Spam) {
            lists.all.push(row.clone());
            if conv.starred {
                lists.starred.push(row.clone());
            }
            if conv.labeled {
                lists.labeled.push(row);
            }
        }
    }
    let counts = |rows: &[Row]| Counts {
        total: rows.len(),
        unread: rows.iter().filter(|r| r.unread).count(),
    };
    MailObs {
        inbox: counts(&lists.inbox),
        starred: counts(&lists.starred),
        lists,
        held,
    }
}

// ---------------------------------------------------------------------------------------------
// Idle rules
// ---------------------------------------------------------------------------------------------

/// One list's rows, their unread, and the count the list itself reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListIdle {
    pub rows: usize,
    pub unread: usize,
    pub total: usize,
}

/// What the host saw at a quiet boundary: the six lists against their counts, Directory's two
/// counts, whether one conversation sits in two places, and a Settle's provider agreement.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailIdle {
    /// In Lists' order: Inbox, All mail, Trash, Spam, Starred, the label.
    pub lists: [ListIdle; 6],
    pub inbox: Counts,
    pub starred: Counts,
    /// A conversation in two of Inbox, Trash and Spam (the first found).
    pub overlap: Option<String>,
    pub settled: bool,
    pub provider_agrees: bool,
}

fn mail_idle_rules() -> Vec<IdleRule<MailIdle>> {
    vec![
        IdleRule::new(
            "mail.rows-match-counts",
            "every list's rows are its count, and Directory's inbox and starred counts match theirs",
            |idle: &MailIdle| {
                for (i, list) in idle.lists.iter().enumerate() {
                    if list.rows != list.total {
                        return Err(format!(
                            "list {i} shows {} rows, its count is {}",
                            list.rows, list.total
                        ));
                    }
                }
                let inbox = idle.lists[0];
                if (idle.inbox.total, idle.inbox.unread) != (inbox.rows, inbox.unread) {
                    return Err(format!(
                        "Directory counts {} inbox rows ({} unread), the list shows {} ({} unread)",
                        idle.inbox.total, idle.inbox.unread, inbox.rows, inbox.unread
                    ));
                }
                let starred = idle.lists[4];
                if (idle.starred.total, idle.starred.unread) != (starred.rows, starred.unread) {
                    return Err(format!(
                        "Directory counts {} starred ({} unread), the list shows {} ({} unread)",
                        idle.starred.total, idle.starred.unread, starred.rows, starred.unread
                    ));
                }
                Ok(())
            },
        ),
        IdleRule::new(
            "mail.one-place",
            "no conversation is in two of Inbox, Trash and Spam",
            |idle: &MailIdle| match &idle.overlap {
                Some(subject) => Err(format!("{subject} is in two of Inbox, Trash and Spam")),
                None => Ok(()),
            },
        ),
        IdleRule::new(
            "mail.settled-provider",
            "after Settle the stand-in's labels agree with the store",
            |idle: &MailIdle| {
                if idle.provider_agrees {
                    Ok(())
                } else {
                    Err("the stand-in and the store disagree after a Settle".to_owned())
                }
            },
        )
        .when(|idle: &MailIdle| idle.settled)
        .optional(),
    ]
}

// ---------------------------------------------------------------------------------------------
// The host
// ---------------------------------------------------------------------------------------------

const ACCOUNT: &str = "alpha";

/// Where the programs are (README.md): the app, its CLI, the repository and bun.
struct Programs {
    inbox: String,
    ctl: String,
    repo: PathBuf,
    bun: String,
}

impl Programs {
    fn from_env() -> Result<Self, MbtError> {
        let named = |name: &str| {
            std::env::var(name).map_err(|_| {
                MbtError::new(format!("{name} is not set: the model runs the real programs (README.md)"))
            })
        };
        let program = |name: &str| {
            let path = named(name)?;
            if !Path::new(&path).is_file() {
                return Err(MbtError::new(format!("{name}={path} isn't a program")));
            }
            Ok(path)
        };
        let repo = PathBuf::from(named("INBOX_REPO")?);
        if !repo.is_dir() {
            return Err(MbtError::new(format!("INBOX_REPO={} isn't a directory", repo.display())));
        }
        Ok(Self {
            inbox: program("INBOX_BIN")?,
            ctl: program("INBOXCTL_BIN")?,
            repo,
            bun: program("BUN")?,
        })
    }
}

/// The trial's own stand-in token: its client, its refresh token and the access token in hand.
#[derive(Default)]
struct OAuth {
    client_id: String,
    client_secret: String,
    redirect: String,
    refresh: String,
    access: Option<(String, Instant)>,
}

struct Directory {
    revision: u64,
    inbox: Counts,
    starred: Counts,
    boxes: Vec<BoxRow>,
}

struct BoxRow {
    id: String,
    name: String,
    role: String,
}

impl Directory {
    fn box_id(&self, role: &str) -> Result<String, MbtError> {
        self.boxes
            .iter()
            .find(|b| b.role == role)
            .map(|b| b.id.clone())
            .ok_or_else(|| MbtError::new(format!("Directory has no {role} mailbox")))
    }
}

/// One View: the page's rows with their keys, its count and the revision it read.
struct Viewed {
    revision: u64,
    count: Counts,
    rows: Vec<Row>,
    /// Each row's conversation key, by position: account, then id.
    keys: Vec<(String, String)>,
}

/// What a command came back with.
enum CommandError {
    /// The engine's own refusal.
    Fault(Value),
    /// Nothing usable came back.
    Broken(MbtError),
}

impl From<CommandError> for MbtError {
    fn from(error: CommandError) -> Self {
        match error {
            CommandError::Fault(fault) => {
                MbtError::new(format!("the service refused it: {}", short(&fault)))
            }
            CommandError::Broken(error) => error,
        }
    }
}

/// The lines a program writes to a pipe, read on a thread so a wait can time out.
struct Lines(mpsc::Receiver<String>);

impl Lines {
    fn spawn(pipe: impl Read + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(pipe).lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self(rx)
    }

    fn next(&self, timeout: Duration) -> Option<String> {
        self.0.recv_timeout(timeout).ok()
    }
}

/// One trial's stand-in, profile, service and what its last answer said.
pub struct MailHost {
    programs: Option<Programs>,
    dir: Option<TempDir>,
    stand_in: Option<Child>,
    service: Option<Child>,
    origin: String,
    client: OAuth,
    /// The stand-in's id for the trial's label.
    label: String,
    /// Each conversation's subject and the stand-in's message id, oldest first.
    messages: Vec<(String, String)>,
    inbox_box: String,
    all_box: String,
    trash_box: String,
    spam_box: String,
    label_box: String,
    url: String,
    secret: String,
    port: u16,
    /// The actions not undone yet, newest last: Undo takes the end.
    ops: Vec<i64>,
    last: Option<MailObs>,
    /// Each list's count as View answered it, in Lists' order.
    totals: [usize; 6],
    /// The account's changes still to send, from the last Directory.
    pending: usize,
    provider_agrees: bool,
    settled: bool,
}

impl MailHost {
    pub fn new(_planted_bug: bool) -> Self {
        Self {
            programs: None,
            dir: None,
            stand_in: None,
            service: None,
            origin: String::new(),
            client: OAuth::default(),
            label: String::new(),
            messages: Vec::new(),
            inbox_box: String::new(),
            all_box: String::new(),
            trash_box: String::new(),
            spam_box: String::new(),
            label_box: String::new(),
            url: String::new(),
            secret: String::new(),
            port: 0,
            ops: Vec::new(),
            last: None,
            totals: [0; 6],
            pending: 0,
            provider_agrees: false,
            settled: false,
        }
    }

    fn programs(&self) -> Result<&Programs, MbtError> {
        self.programs
            .as_ref()
            .ok_or_else(|| MbtError::new("no trial is open"))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir
            .as_ref()
            .expect("a trial is open")
            .path()
            .join(name)
    }

    fn profile(&self) -> PathBuf {
        self.path("p")
    }

    fn log(&self, name: &str) -> String {
        tail(&self.path(name))
    }

    // -- the stand-in ---------------------------------------------------------------------------

    /// Starts the Gmail stand-in on its own port and returns its origin.
    fn start_stand_in(&mut self) -> Result<String, MbtError> {
        let programs = self.programs()?;
        let stderr = File::create(self.path("stand-in.log"))?;
        let mut child = Command::new(&programs.bun)
            .arg(programs.repo.join("scripts/gmail-fixture.ts"))
            .arg(self.path("gmail"))
            .arg(programs.repo.join("tools/gmail-adapter"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .map_err(|e| MbtError::new(format!("starting the Gmail stand-in under {}: {e}", programs.bun)))?;
        let lines = Lines::spawn(child.stdout.take().expect("the stand-in's stdout"));
        self.stand_in = Some(child);
        let line = lines.next(START).ok_or_else(|| {
            MbtError::new(format!(
                "the Gmail stand-in didn't start (bun imports tools/gmail-adapter): {}",
                self.log("stand-in.log")
            ))
        })?;
        let said: Value = serde_json::from_str(&line)
            .map_err(|e| MbtError::new(format!("the Gmail stand-in's first line isn't JSON ({e}): {line:?}")))?;
        said.get("origin")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| MbtError::new(format!("the Gmail stand-in gave no origin: {line:?}")))
    }

    fn read_oauth(&mut self) -> Result<OAuth, MbtError> {
        let text = std::fs::read_to_string(self.path("gmail/alpha.env"))
            .map_err(|e| MbtError::new(format!("the stand-in's alpha.env: {e}")))?;
        let value = |name: &str| {
            text.lines()
                .filter_map(|line| line.split_once('='))
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.trim().to_owned())
                .ok_or_else(|| MbtError::new(format!("alpha.env has no {name}")))
        };
        Ok(OAuth {
            client_id: value("GOOGLE_CLIENT_ID")?,
            client_secret: value("GOOGLE_CLIENT_SECRET")?,
            redirect: value("GOOGLE_REDIRECT_URI")?,
            refresh: String::new(),
            access: None,
        })
    }

    /// The stand-in's OAuth, as a person's browser goes through it: one code, then a refresh token.
    fn authorize(&mut self) -> Result<(), MbtError> {
        let query = format!(
            "client_id={}&scope={}&redirect_uri={}&response_type=code&state=tear&code_challenge={CHALLENGE}&code_challenge_method=S256",
            enc(&self.client.client_id),
            enc(SCOPE),
            enc(&self.client.redirect),
        );
        let reply = request(&self.origin, "GET", &format!("/oauth/authorize?{query}"), &[], None)?;
        let location = reply
            .header("location")
            .ok_or_else(|| MbtError::new(format!("the stand-in's authorize page answered HTTP {} without a redirect", reply.status)))?
            .to_owned();
        let code = param(&location, "code")
            .ok_or_else(|| MbtError::new(format!("the redirect has no code: {location}")))?;
        let form = format!(
            "grant_type=authorization_code&code={}&code_verifier={VERIFIER}&client_id={}&client_secret={}&redirect_uri={}",
            enc(&code),
            enc(&self.client.client_id),
            enc(&self.client.client_secret),
            enc(&self.client.redirect),
        );
        let reply = request(
            &self.origin,
            "POST",
            "/oauth/token",
            &[("content-type", "application/x-www-form-urlencoded")],
            Some(form.as_bytes()),
        )?;
        let token = reply.ok()?.json()?;
        self.client.refresh = text(&token, "refresh_token")?;
        self.client.access = Some((text(&token, "access_token")?, Instant::now()));
        Ok(())
    }

    /// A bearer for the stand-in, refreshed when the 120 s access token is getting old.
    fn bearer(&mut self) -> Result<String, MbtError> {
        if let Some((token, at)) = &self.client.access
            && at.elapsed() < Duration::from_secs(60)
        {
            return Ok(token.clone());
        }
        let form = format!(
            "grant_type=refresh_token&refresh_token={}&client_id={}&client_secret={}",
            enc(&self.client.refresh),
            enc(&self.client.client_id),
            enc(&self.client.client_secret),
        );
        let reply = request(
            &self.origin,
            "POST",
            "/oauth/token",
            &[("content-type", "application/x-www-form-urlencoded")],
            Some(form.as_bytes()),
        )?;
        let token = reply.ok()?.json()?;
        let access = text(&token, "access_token")?;
        self.client.access = Some((access.clone(), Instant::now()));
        Ok(access)
    }

    fn gmail(&mut self, method: &str, path: &str, body: Option<Value>) -> Result<Value, MbtError> {
        let bearer = self.bearer()?;
        let payload = body.as_ref().map(Value::to_string);
        let mut headers = vec![("authorization", bearer.as_str())];
        if payload.is_some() {
            headers.push(("content-type", "application/json"));
        }
        let reply = request(
            &self.origin,
            method,
            &format!("/gmail/v1/users/me/{path}"),
            &headers,
            payload.as_deref().map(str::as_bytes),
        )?;
        if !(200..300).contains(&reply.status) {
            return Err(MbtError::new(format!(
                "Gmail {method} {path}: HTTP {}: {}",
                reply.status,
                excerpt(&reply.body)
            )));
        }
        reply.json()
    }

    fn create_label(&mut self) -> Result<String, MbtError> {
        let answer = self.gmail("POST", "labels", Some(json!({ "name": LABEL })))?;
        text(&answer, "id")
    }

    /// Puts one conversation in the inbox, unread, at its own date.
    fn insert(&mut self, index: usize) -> Result<String, MbtError> {
        let subject = format!("tear {index}");
        let answer = self.gmail(
            "POST",
            "messages?internalDateSource=dateHeader",
            Some(json!({ "raw": raw_message(&subject, index), "labelIds": ["INBOX", "UNREAD"] })),
        )?;
        text(&answer, "id")
    }

    // -- the profile and the service ------------------------------------------------------------

    /// Signs the account in and answers the authorize URL as the hunt's signin.ts does: fetch it
    /// without following, then write the redirect's address to the waiting CLI.
    fn sign_in(&mut self, args: &[&str]) -> Result<(), MbtError> {
        let programs = self.programs()?;
        let mut child = Command::new(&programs.ctl)
            .arg("--profile")
            .arg(self.profile())
            .arg("--fixture")
            .args(args)
            .arg("--paste")
            // Google's own sign-in, off for new accounts unless switched on (inbox_api's
            // GOOGLE_SIGN_IN_VAR): the hunt adds its Gmail look-alike account with it.
            .env("CRYPT_GOOGLE_SIGN_IN", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::create(self.path("sign-in.log"))?)
            .spawn()
            .map_err(|e| MbtError::new(format!("starting {}: {e}", programs.ctl)))?;
        let lines = Lines::spawn(child.stdout.take().expect("inboxctl's stdout"));
        let deadline = Instant::now() + START;
        let mut said = Vec::new();
        let url = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let _ = child.kill();
                return Err(MbtError::new(format!(
                    "inboxctl {} printed no sign-in URL: {}",
                    args.join(" "),
                    said.join(" | ")
                )));
            }
            match lines.next(left) {
                Some(line) if line.starts_with("http://") && line.contains("/oauth/authorize?") => {
                    break line.trim().to_owned();
                }
                Some(line) => said.push(line),
                None => {
                    if let Some(status) = child.try_wait()? {
                        return Err(MbtError::new(format!(
                            "inboxctl {} exited ({status}): {} {}",
                            args.join(" "),
                            said.join(" | "),
                            self.log("sign-in.log")
                        )));
                    }
                }
            }
        };
        let reply = request(&self.origin, "GET", &url, &[], None)?;
        let location = reply
            .header("location")
            .ok_or_else(|| MbtError::new(format!("the sign-in URL answered HTTP {} without a redirect", reply.status)))?
            .to_owned();
        let stdin = child.stdin.as_mut().ok_or_else(|| MbtError::new("inboxctl's stdin is closed"))?;
        stdin.write_all(format!("{location}\n").as_bytes())?;
        stdin.flush()?;
        let _ = child.stdin.take();
        end(&mut child, START)?;
        while let Some(line) = lines.next(Duration::from_millis(100)) {
            said.push(line);
        }
        let said = said.join(" ");
        if !said.contains("saved=true") {
            return Err(MbtError::new(format!(
                "inboxctl {} didn't save the account: {} {}",
                args.join(" "),
                said.trim(),
                self.log("sign-in.log")
            )));
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<(), MbtError> {
        let programs = self.programs()?;
        let output = Command::new(&programs.ctl)
            .arg("--profile")
            .arg(self.profile())
            .args(["--fixture", "sync", ACCOUNT, "--once"])
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            return Err(MbtError::new(format!(
                "inboxctl sync {} ({}) failed: {}",
                ACCOUNT,
                output.status,
                tail_of(&String::from_utf8_lossy(&output.stderr))
            )));
        }
        Ok(())
    }

    fn start_service(&mut self) -> Result<(), MbtError> {
        let programs = self.programs()?;
        let log = File::create(self.path("service.log"))?;
        let child = Command::new(&programs.inbox)
            .arg("--serve")
            .env("INBOX_PROFILE", self.profile())
            .env("INBOX_TEST_SERVICE_PORT", self.port.to_string())
            // This process is the service itself, to be ended with it.
            .env("INBOX_TEST_NO_KEEPER", "1")
            .env("INBOX_GOOGLE_API_BASE", &self.origin)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .map_err(|e| MbtError::new(format!("starting {} --serve: {e}", programs.inbox)))?;
        self.service = Some(child);
        within("the service to write service.json", START, || {
            Ok(self.registration().is_some())
        })?;
        let registration = self
            .registration()
            .ok_or_else(|| MbtError::new("the service wrote no service.json"))?;
        self.url = text(&registration, "url")?;
        self.secret = text(&registration, "secret")?;
        Ok(())
    }

    fn registration(&self) -> Option<Value> {
        let text = std::fs::read_to_string(self.profile().join("service.json")).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn stop_service(&mut self) -> Result<(), MbtError> {
        if let Some(mut service) = self.service.take() {
            let _ = self.stop_request();
            end(&mut service, STOP)?;
        }
        within("the service's registration file to go", STOP, || {
            Ok(!self.profile().join("service.json").exists())
        })
    }

    fn stop_request(&self) -> Result<(), MbtError> {
        if self.url.is_empty() {
            return Ok(());
        }
        let auth = format!("Bearer {}", self.secret);
        request(
            &self.url,
            "POST",
            "/api/service/stop",
            &[("authorization", auth.as_str())],
            None,
        )?
        .ok()
        .map(|_| ())
    }

    fn restart(&mut self) -> Result<(), MbtError> {
        self.stop_service()?;
        self.start_service()?;
        within("the service to answer after a restart", START, || {
            Ok(self.directory().is_ok())
        })
    }

    // -- the service API ------------------------------------------------------------------------

    fn command(&self, command: Value) -> Result<Value, CommandError> {
        let body = json!({ "command": command }).to_string();
        let auth = format!("Bearer {}", self.secret);
        let reply = request(
            &self.url,
            "POST",
            "/api/command",
            &[
                ("authorization", auth.as_str()),
                ("content-type", "application/json"),
            ],
            Some(body.as_bytes()),
        )
        .map_err(|e| {
            CommandError::Broken(MbtError::new(format!("{e} ({})", self.log("service.log"))))
        })?;
        if reply.status != 200 {
            return Err(CommandError::Broken(MbtError::new(format!(
                "the service answered HTTP {}: {}",
                reply.status,
                excerpt(&reply.body)
            ))));
        }
        let answer: Value = serde_json::from_slice(&reply.body).map_err(|e| {
            CommandError::Broken(MbtError::new(format!(
                "the service's answer isn't JSON ({e}): {}",
                excerpt(&reply.body)
            )))
        })?;
        match (answer.get("answer"), answer.get("fault")) {
            (Some(answer), _) => Ok(answer.clone()),
            (None, Some(fault)) => Err(CommandError::Fault(fault.clone())),
            _ => Err(CommandError::Broken(MbtError::new(format!(
                "the service's answer has neither answer nor fault: {}",
                short(&answer)
            )))),
        }
    }

    fn directory(&mut self) -> Result<Directory, MbtError> {
        let answer = self.command(json!("Directory"))?;
        let page = field(&answer, "Directory")?;
        let accounts = field(page, "accounts")?.as_array().cloned().unwrap_or_default();
        let account = accounts
            .iter()
            .find(|a| {
                a.get("info").and_then(|i| i.get("id")).and_then(Value::as_str) == Some(ACCOUNT)
            })
            .ok_or_else(|| {
                MbtError::new(format!("Directory has no {ACCOUNT} account: {}", short(page)))
            })?;
        let rights = account.get("write_rights").cloned().unwrap_or(Value::Null);
        if rights.get("archive").is_none_or(Value::is_null) {
            return Err(MbtError::new(format!(
                "the account can't change mail: the modify authorization didn't stick ({})",
                short(&rights)
            )));
        }
        self.pending = number(account, "pending_changes")? as usize;
        let mut boxes = Vec::new();
        for b in field(page, "boxes")?.as_array().cloned().unwrap_or_default() {
            boxes.push(BoxRow {
                id: text(&b, "id")?,
                name: text(&b, "name")?,
                role: text(&b, "role")?,
            });
        }
        Ok(Directory {
            revision: number(page, "revision")?,
            inbox: counts(field(page, "inbox")?)?,
            starred: counts(field(page, "starred")?)?,
            boxes,
        })
    }

    fn view(&mut self, scope: Value) -> Result<Viewed, MbtError> {
        let answer = self.command(json!({
            "View": {
                "preset": "runway",
                "route": {
                    "scope": scope,
                    "stack": null,
                    "all": true,
                    "tab": null,
                    "more": false,
                    "open": []
                },
                "epoch": 1,
                "after": null,
                "limit": 100,
                "at_revision": null
            }
        }))?;
        let page = field(&answer, "View")?;
        let mut rows = Vec::new();
        let mut keys = Vec::new();
        for row in field(page, "rows")?.as_array().cloned().unwrap_or_default() {
            let Some(thread) = row.get("Thread") else {
                continue;
            };
            let facts = field(thread, "facts")?;
            rows.push(Row {
                subject: text(facts, "subject")?,
                unread: facts.get("unread").and_then(Value::as_bool).unwrap_or(false),
                starred: facts.get("starred").and_then(Value::as_bool).unwrap_or(false),
            });
            let key = field(thread, "key")?;
            keys.push((text(key, "account")?, text(key, "id")?));
        }
        Ok(Viewed {
            revision: number(page, "revision")?,
            count: counts(field(page, "count")?)?,
            rows,
            keys,
        })
    }

    /// The six lists and Directory's two counts, read together; one retry if a change landed
    /// between the reads (then the lists and the counts may be of different revisions).
    fn observe(&mut self, held: bool) -> Result<MailObs, MbtError> {
        for attempt in 0..2 {
            let dir = self.directory()?;
            let scopes = [
                json!({ "Mailbox": self.inbox_box }),
                json!({ "Mailbox": self.all_box }),
                json!({ "Mailbox": self.trash_box }),
                json!({ "Mailbox": self.spam_box }),
                json!("Starred"),
                json!({ "Mailbox": self.label_box }),
            ];
            let mut pages = Vec::new();
            for scope in scopes {
                pages.push(self.view(scope)?);
            }
            if attempt == 0 && pages.iter().any(|p| p.revision != dir.revision) {
                continue;
            }
            self.totals = [
                pages[0].count.total,
                pages[1].count.total,
                pages[2].count.total,
                pages[3].count.total,
                pages[4].count.total,
                pages[5].count.total,
            ];
            let lists = Lists {
                inbox: pages[0].rows.clone(),
                all: pages[1].rows.clone(),
                trash: pages[2].rows.clone(),
                spam: pages[3].rows.clone(),
                starred: pages[4].rows.clone(),
                labeled: pages[5].rows.clone(),
            };
            let held = if held { Some(self.held()?) } else { None };
            return Ok(MailObs {
                lists,
                inbox: dir.inbox,
                starred: dir.starred,
                held,
            });
        }
        unreachable!("the loop returns on its second pass")
    }

    /// What the stand-in holds for every conversation, in arrival order.
    fn held(&mut self) -> Result<Vec<Held>, MbtError> {
        let mut held = Vec::new();
        for (subject, id) in self.messages.clone() {
            let answer = self.gmail("GET", &format!("messages/{id}?format=minimal"), None)?;
            let labels: Vec<String> = answer
                .get("labelIds")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .iter()
                .filter_map(|l| l.as_str().map(str::to_owned))
                .collect();
            held.push(Held {
                subject,
                place: place_of(&labels),
                unread: labels.iter().any(|l| l == "UNREAD"),
                starred: labels.iter().any(|l| l == "STARRED"),
                labeled: labels.contains(&self.label),
            });
        }
        Ok(held)
    }

    fn check_now(&mut self) -> Result<(), MbtError> {
        let answer = self.command(json!({ "CheckNow": ACCOUNT }))?;
        if answer.as_str() != Some("Configured") {
            return Err(MbtError::new(format!(
                "CheckNow answered {} instead of Configured",
                short(&answer)
            )));
        }
        Ok(())
    }

    // -- one action -----------------------------------------------------------------------------

    /// Where the lists the host last read put a conversation; its action names that list's scope.
    fn place_of_last(&self, subject: &str) -> Result<Place, MbtError> {
        let obs = self
            .last
            .as_ref()
            .ok_or_else(|| MbtError::new("no observation yet"))?;
        let has = |rows: &[Row]| rows.iter().any(|r| r.subject == subject);
        for (place, rows) in [
            (Place::Inbox, &obs.lists.inbox),
            (Place::Archived, &obs.lists.all),
            (Place::Trash, &obs.lists.trash),
            (Place::Spam, &obs.lists.spam),
        ] {
            if has(rows) {
                return Ok(place);
            }
        }
        Err(MbtError::new(format!(
            "{subject} isn't in any of the six lists the host last read"
        )))
    }

    fn scope_of(&self, place: Place) -> String {
        match place {
            Place::Inbox => self.inbox_box.clone(),
            Place::Archived => self.all_box.clone(),
            Place::Trash => self.trash_box.clone(),
            Place::Spam => self.spam_box.clone(),
        }
    }

    fn action_json(&self, action: &Act) -> Value {
        match action {
            Act::Archive => json!("Archive"),
            Act::Trash => json!("Trash"),
            Act::MoveToInbox => json!({ "Label": { "collection": self.inbox_box, "apply": true } }),
            Act::Spam(spam) => json!({ "Spam": spam }),
            Act::Read(read) => json!({ "Read": read }),
            Act::Star(star) => json!({ "Star": star }),
            Act::Label(apply) => {
                json!({ "Label": { "collection": self.label_box, "apply": apply } })
            }
        }
    }

    /// Submits one action on a conversation, retrying once if the view it read went stale.
    fn submit(&mut self, subject: &str, action: &Act) -> Result<i64, MbtError> {
        let place = self.place_of_last(subject)?;
        let scope = self.scope_of(place);
        let action = self.action_json(action);
        let mut stale = false;
        loop {
            let page = self.view(json!({ "Mailbox": scope.clone() }))?;
            let at = page
                .rows
                .iter()
                .position(|r| r.subject == subject)
                .ok_or_else(|| {
                    MbtError::new(format!(
                        "{subject} isn't in the {place:?} list the host last read (it shows {})",
                        subjects(&page.rows)
                    ))
                })?;
            let (account, id) = page.keys[at].clone();
            let command = json!({
                "SubmitMail": {
                    "key": { "account": account, "id": id },
                    "scope": scope.clone(),
                    "revision": page.revision,
                    "action": action.clone()
                }
            });
            match self.command(command) {
                Ok(answer) => {
                    let op = answer.get("Action").and_then(Value::as_i64).ok_or_else(|| {
                        MbtError::new(format!(
                            "{action} on {subject} answered {} instead of an action",
                            short(&answer)
                        ))
                    })?;
                    return Ok(op);
                }
                Err(CommandError::Fault(fault)) if fault.as_str() == Some("Stale") && !stale => {
                    stale = true;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn undo(&mut self, op: i64) -> Result<(), MbtError> {
        let answer = self.command(json!({ "UndoMail": op }))?;
        if answer.as_str() == Some("Undone") || answer.get("Action").is_some() {
            return Ok(());
        }
        Err(MbtError::new(format!(
            "UndoMail {op} answered {} instead of Undone",
            short(&answer)
        )))
    }

    /// The conversation's message on the stand-in.
    fn message_id(&self, subject: &str) -> Result<String, MbtError> {
        self.messages
            .iter()
            .find(|(name, _)| name == subject)
            .map(|(_, id)| id.clone())
            .ok_or_else(|| MbtError::new(format!("no stand-in message for {subject}")))
    }

    /// A change made on the stand-in, then the engine asked for new mail, until the lists show it.
    fn remote(&mut self, subject: &str, change: Remote) -> Result<MailObs, MbtError> {
        let id = self.message_id(subject)?;
        let (add, remove): (&[&str], &[&str]) = match change {
            Remote::Archive => (&[], &["INBOX"]),
            Remote::Read => (&[], &["UNREAD"]),
            Remote::Unread => (&["UNREAD"], &[]),
            Remote::Star => (&["STARRED"], &[]),
            Remote::Unstar => (&[], &["STARRED"]),
        };
        self.gmail(
            "POST",
            &format!("messages/{id}/modify"),
            Some(json!({ "addLabelIds": add, "removeLabelIds": remove })),
        )?;
        self.check_now()?;
        let before = self
            .last
            .clone()
            .ok_or_else(|| MbtError::new("no observation yet"))?;
        let deadline = Instant::now() + APPEAR;
        loop {
            let obs = self.observe(false)?;
            if obs != before || Instant::now() >= deadline {
                return Ok(obs);
            }
            thread::sleep(POLL);
        }
    }

    /// A new conversation arrives in the inbox; waits until the inbox lists it.
    fn deliver(&mut self) -> Result<MailObs, MbtError> {
        let index = self.messages.len();
        let subject = format!("tear {index}");
        let id = self.insert(index)?;
        self.messages.push((subject.clone(), id));
        self.check_now()?;
        let deadline = Instant::now() + APPEAR;
        loop {
            let obs = self.observe(false)?;
            if obs.lists.inbox.iter().any(|r| r.subject == subject) || Instant::now() >= deadline {
                return Ok(obs);
            }
            thread::sleep(POLL);
        }
    }

    /// Waits for the engine to have nothing pending and the stand-in to agree with the lists.
    fn settle(&mut self) -> Result<MailObs, MbtError> {
        let deadline = Instant::now() + SETTLE;
        loop {
            let obs = self.observe(true)?;
            let agrees = obs
                .held
                .as_deref()
                .is_none_or(|held| disagree(&obs.lists, held).is_none());
            if (self.pending == 0 && agrees) || Instant::now() >= deadline {
                return Ok(obs);
            }
            thread::sleep(POLL);
        }
    }

    fn record(&mut self, obs: MailObs) -> MailObs {
        if let Some(held) = &obs.held {
            self.provider_agrees = disagree(&obs.lists, held).is_none();
        }
        self.last = Some(obs.clone());
        obs
    }
}

impl HostAdapter<MailModel> for MailHost {
    type IdleSnapshot = MailIdle;
    type Error = MbtError;

    fn open(&mut self, _seed: u64) -> Result<(), Self::Error> {
        self.close()?;
        self.programs = Some(Programs::from_env()?);
        self.dir = Some(TempDir::new().map_err(|e| MbtError::new(format!("a temporary folder: {e}")))?);
        self.messages.clear();
        self.ops.clear();
        self.last = None;
        self.pending = 0;
        self.provider_agrees = false;
        self.settled = false;
        self.url.clear();
        self.secret.clear();
        self.origin = self.start_stand_in()?;
        let client = self.read_oauth()?;
        self.client = client;
        self.authorize()?;
        self.label = self.create_label()?;
        for n in 0..SEEDS {
            let id = self.insert(n)?;
            self.messages.push((format!("tear {n}"), id));
        }
        let config = self.path("gmail/alpha.env").to_string_lossy().into_owned();
        let origin = self.origin.clone();
        let add = [
            "account",
            "add",
            "google",
            "--name",
            ACCOUNT,
            "--oauth-config",
            config.as_str(),
            "--api-base",
            origin.as_str(),
            "--access",
            "read-only",
        ];
        self.sign_in(&add)?;
        self.sign_in(&["account", "authorize", ACCOUNT, "--access", "modify"])?;
        self.sync()?;
        self.port = port();
        self.start_service()?;
        let dir = self.directory()?;
        self.inbox_box = dir.box_id("inbox")?;
        self.all_box = dir.box_id("all")?;
        self.trash_box = dir.box_id("trash")?;
        self.spam_box = dir.box_id("junk")?;
        self.label_box = dir
            .boxes
            .iter()
            .find(|b| b.role == "custom" && b.name == LABEL)
            .map(|b| b.id.clone())
            .ok_or_else(|| {
                MbtError::new(format!(
                    "{LABEL} isn't one of the account's labels: {}",
                    dir.boxes
                        .iter()
                        .map(|b| b.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
        within("the inbox to list the four conversations", START, || {
            let page = self.view(json!({ "Mailbox": self.inbox_box.clone() }))?;
            Ok((0..SEEDS).all(|n| page.rows.iter().any(|r| r.subject == format!("tear {n}"))))
        })?;
        let obs = self.observe(false)?;
        self.record(obs);
        Ok(())
    }

    fn act(&mut self, action: &MailAction) -> Result<MailObs, Self::Error> {
        let obs = match action {
            MailAction::Do { conv, action } => {
                let op = self.submit(conv, action)?;
                self.ops.push(op);
                self.settled = false;
                self.observe(false)?
            }
            MailAction::Undo => {
                let op = self
                    .ops
                    .pop()
                    .ok_or_else(|| MbtError::new("undo with nothing to undo"))?;
                self.undo(op)?;
                self.settled = false;
                self.observe(false)?
            }
            MailAction::Remote { conv, change } => {
                let obs = self.remote(conv, *change)?;
                self.settled = true;
                obs
            }
            MailAction::Deliver => {
                let obs = self.deliver()?;
                self.settled = false;
                obs
            }
            MailAction::Settle => {
                let obs = self.settle()?;
                self.settled = true;
                obs
            }
            MailAction::Restart => {
                self.restart()?;
                self.settled = false;
                self.observe(false)?
            }
        };
        Ok(self.record(obs))
    }

    fn snapshot_idle(&mut self) -> Result<MailIdle, Self::Error> {
        let empty = Lists::default();
        let lists = self.last.as_ref().map(|obs| &obs.lists).unwrap_or(&empty);
        let list = |rows: &[Row], total: usize| ListIdle {
            rows: rows.len(),
            unread: rows.iter().filter(|r| r.unread).count(),
            total,
        };
        let both = |a: &[Row], b: &[Row]| {
            a.iter()
                .find(|r| b.iter().any(|other| other.subject == r.subject))
                .map(|r| r.subject.clone())
        };
        Ok(MailIdle {
            lists: [
                list(&lists.inbox, self.totals[0]),
                list(&lists.all, self.totals[1]),
                list(&lists.trash, self.totals[2]),
                list(&lists.spam, self.totals[3]),
                list(&lists.starred, self.totals[4]),
                list(&lists.labeled, self.totals[5]),
            ],
            inbox: self.last.as_ref().map(|obs| obs.inbox.clone()).unwrap_or_default(),
            starred: self.last.as_ref().map(|obs| obs.starred.clone()).unwrap_or_default(),
            overlap: both(&lists.inbox, &lists.trash)
                .or_else(|| both(&lists.inbox, &lists.spam))
                .or_else(|| both(&lists.trash, &lists.spam)),
            settled: self.settled,
            provider_agrees: self.provider_agrees,
        })
    }

    fn close(&mut self) -> Result<(), Self::Error> {
        let stopped = if self.dir.is_some() {
            self.stop_service()
        } else {
            Ok(())
        };
        if let Some(mut stand_in) = self.stand_in.take() {
            let _ = stand_in.kill();
            let _ = stand_in.wait();
        }
        self.dir = None;
        stopped
    }
}

/// The place the stand-in's labels put a conversation.
fn place_of(labels: &[String]) -> Place {
    if labels.iter().any(|l| l == "TRASH") {
        Place::Trash
    } else if labels.iter().any(|l| l == "SPAM") {
        Place::Spam
    } else if labels.iter().any(|l| l == "INBOX") {
        Place::Inbox
    } else {
        Place::Archived
    }
}

/// The place and flags the lists show for a conversation, or None when they show it nowhere.
fn store_view(lists: &Lists, subject: &str) -> Option<(Place, bool, bool)> {
    let find = |rows: &[Row]| rows.iter().find(|r| r.subject == subject).cloned();
    if let Some(row) = find(&lists.inbox) {
        return Some((Place::Inbox, row.unread, row.starred));
    }
    if let Some(row) = find(&lists.trash) {
        return Some((Place::Trash, row.unread, row.starred));
    }
    if let Some(row) = find(&lists.spam) {
        return Some((Place::Spam, row.unread, row.starred));
    }
    find(&lists.all).map(|row| (Place::Archived, row.unread, row.starred))
}

/// The first way the stand-in's labels and the lists disagree, if any. The label is not compared:
/// the lists hide it where the stand-in keeps it (mail in Trash or Spam).
fn disagree(lists: &Lists, held: &[Held]) -> Option<String> {
    for conversation in held {
        let Some((place, unread, starred)) = store_view(lists, &conversation.subject) else {
            return Some(format!("{} is in no list", conversation.subject));
        };
        if place != conversation.place {
            return Some(format!(
                "{}: the lists have it in {place:?}, the stand-in in {:?}",
                conversation.subject, conversation.place
            ));
        }
        if unread != conversation.unread {
            return Some(format!(
                "{}: the lists say {}unread, the stand-in {}unread",
                conversation.subject,
                if unread { "" } else { "not " },
                if conversation.unread { "" } else { "not " }
            ));
        }
        if starred != conversation.starred {
            return Some(format!(
                "{}: the lists say {}starred, the stand-in {}starred",
                conversation.subject,
                if starred { "" } else { "not " },
                if conversation.starred { "" } else { "not " }
            ));
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// HTTP, JSON and processes
// ---------------------------------------------------------------------------------------------

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn ok(self) -> Result<Self, MbtError> {
        if (200..300).contains(&self.status) {
            Ok(self)
        } else {
            Err(MbtError::new(format!("HTTP {}: {}", self.status, excerpt(&self.body))))
        }
    }

    fn json(&self) -> Result<Value, MbtError> {
        serde_json::from_slice(&self.body).map_err(|e| {
            MbtError::new(format!("an answer that isn't JSON ({e}): {}", excerpt(&self.body)))
        })
    }
}

/// One HTTP/1.1 request over a fresh loopback connection (Connection: close).
fn request(
    base: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<Reply, MbtError> {
    let (host, port) = loopback(base)?;
    let mut stream = TcpStream::connect((host.as_str(), port))
        .map_err(|e| MbtError::new(format!("connecting to {base}: {e}")))?;
    stream.set_read_timeout(Some(START)).ok();
    stream.set_write_timeout(Some(START)).ok();
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if let Some(body) = body {
        stream.write_all(body)?;
    }
    stream.flush()?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| MbtError::new(format!("reading {method} {path}: {e}")))?;
    parse(&raw)
}

fn parse(raw: &[u8]) -> Result<Reply, MbtError> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| MbtError::new("an answer without a head"))?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| MbtError::new("an answer without a status"))?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect();
    let mut body = raw[split + 4..].to_vec();
    let chunked = headers
        .iter()
        .any(|(name, value)| name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked"));
    if chunked {
        body = dechunk(&body)?;
    } else if let Some(length) = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse().ok())
    {
        body.truncate(length);
    }
    Ok(Reply {
        status,
        headers,
        body,
    })
}

fn dechunk(mut body: &[u8]) -> Result<Vec<u8>, MbtError> {
    let mut out = Vec::new();
    loop {
        let end = body
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| MbtError::new("a chunk without its size"))?;
        let size = usize::from_str_radix(std::str::from_utf8(&body[..end]).unwrap_or("").trim(), 16)
            .map_err(|_| MbtError::new("a chunk's size isn't hexadecimal"))?;
        body = &body[end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if body.len() < size {
            return Err(MbtError::new("a chunk cut short"));
        }
        out.extend_from_slice(&body[..size]);
        body = body.get(size + 2..).unwrap_or(&[]);
    }
}

/// An origin's host and port; the stand-ins are loopback only.
fn loopback(base: &str) -> Result<(String, u16), MbtError> {
    let rest = base
        .strip_prefix("http://")
        .ok_or_else(|| MbtError::new(format!("{base} isn't an http origin")))?;
    let authority = rest.split('/').next().unwrap_or(rest);
    let (host, port) = authority
        .rsplit_once(':')
        .ok_or_else(|| MbtError::new(format!("{base} has no port")))?;
    if host != "127.0.0.1" {
        return Err(MbtError::new(format!("{base} isn't loopback")));
    }
    let port = port
        .parse()
        .map_err(|_| MbtError::new(format!("{base} has no port")))?;
    Ok((host.to_owned(), port))
}

fn enc(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'`') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn param(url: &str, name: &str) -> Option<String> {
    url.split(|c| c == '?' || c == '&')
        .find_map(|part| part.strip_prefix(name)?.strip_prefix('='))
        .map(str::to_owned)
}

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a Value, MbtError> {
    value
        .get(name)
        .ok_or_else(|| MbtError::new(format!("no {name:?} in {}", short(value))))
}

fn text(value: &Value, name: &str) -> Result<String, MbtError> {
    field(value, name)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| MbtError::new(format!("{name:?} isn't a string in {}", short(value))))
}

fn number(value: &Value, name: &str) -> Result<u64, MbtError> {
    field(value, name)?
        .as_u64()
        .ok_or_else(|| MbtError::new(format!("{name:?} isn't a number in {}", short(value))))
}

fn counts(value: &Value) -> Result<Counts, MbtError> {
    Ok(Counts {
        total: number(value, "total")? as usize,
        unread: number(value, "unread")? as usize,
    })
}

fn short(value: &Value) -> String {
    value.to_string().chars().take(300).collect()
}

fn excerpt(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .take(200)
        .collect::<String>()
        .replace('\r', " ")
        .replace('\n', " ")
}

fn subjects(rows: &[Row]) -> String {
    rows.iter()
        .map(|row| row.subject.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The bytes of a message the stand-in takes as it is, dated by its Date header.
fn raw_message(subject: &str, index: usize) -> String {
    let message = format!(
        "From: Tear <tear@example.org>\r\nTo: Alpha <alpha@inbox-fixture.invalid>\r\nSubject: {subject}\r\nMessage-ID: <tear-{index}@example.org>\r\nDate: {}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{subject}, a line or two of it.\r\n",
        date(index)
    );
    URL_SAFE_NO_PAD.encode(message.as_bytes())
}

/// A conversation's date: 09:00, 09:01, ... one minute apart, so each arrival is newer than the
/// last and View lists them newest first (the model keeps them in arrival order).
fn date(index: usize) -> String {
    let minutes = 9 * 60 + index;
    format!("Sun, 29 Nov 2026 {:02}:{:02}:00 +0000", minutes / 60, minutes % 60)
}

/// The test port a trial gets: one in 52000..52999, no two trials at once.
fn port() -> u16 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    52000 + (NEXT.fetch_add(1, Ordering::Relaxed) % 1000) as u16
}

/// Looks again until done or the deadline; a timeout says what was waited for.
fn within(
    what: &str,
    timeout: Duration,
    mut done: impl FnMut() -> Result<bool, MbtError>,
) -> Result<(), MbtError> {
    let deadline = Instant::now() + timeout;
    loop {
        if done()? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(MbtError::new(format!("timed out after {timeout:?} waiting for {what}")));
        }
        thread::sleep(POLL);
    }
}

/// Waits for a child to exit, killing it after timeout; reaps it either way.
fn end(child: &mut Child, timeout: Duration) -> Result<(), MbtError> {
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Ok(());
        }
        thread::sleep(POLL);
    }
}

fn tail(path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    tail_of(&text)
}

fn tail_of(text: &str) -> String {
    text.lines()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ")
}

pub fn register(registry: SteppingRegistry) -> SteppingRegistry {
    registry.register_suite(
        SuiteRegistration::new(MailModel, MailHost::new)
            .with_max_steps(10)
            .with_idle_rules(mail_idle_rules()),
    )
}
