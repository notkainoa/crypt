//! The service's WebSocket frames (docs: the server contract): JSON text, one message a frame.
use crate::{Answer, Authorization, CheckProgress, Command, DraftChange, Event, Fault, Notice, OutgoingChange, RepairProgress, SignInProgress, TransferProgress};
use serde::{Deserialize, Serialize};

/// Raised when an older client could misread a frame; a client refuses another number.
pub const PROTOCOL: u32 = 1;
/// The largest frame either side takes, in bytes.
pub const FRAME_LIMIT: usize = 32 * 1024 * 1024;

/// What a client sends. `id` is the connection's own; its reply carries it.
#[derive(Serialize, Deserialize)]
pub struct ClientMessage {
    pub id: u64,
    /// The server whose numbers the command uses (Hello's `server`): another one answers Stale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// The client's own id for one intent: asked again with it on the same server, nothing is done
    /// twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub command: Command,
}
impl ClientMessage {
    pub fn new(id: u64, command: Command) -> Self {
        Self { id, at: None, key: None, command }
    }
}
/// The longest `at` or `key`.
pub const ENVELOPE_LIMIT: usize = 64;
/// Whether an `at` or `key` is one: printable ASCII, 1 to ENVELOPE_LIMIT bytes.
pub fn envelope_fits(value: Option<&str>) -> bool {
    value.is_none_or(|v| (1..=ENVELOPE_LIMIT).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_graphic()))
}
/// Why a server doesn't take a command as it was addressed: Invalid for an `at` or `key` that
/// isn't one, Stale for a command that is another server's alone (it carries that server's numbers,
/// or may not be asked of any other). `here`: this server's id, None while it has none.
pub fn misaddressed(at: Option<&str>, key: Option<&str>, here: Option<&str>, command: &Command) -> Option<Fault> {
    if !envelope_fits(at) || !envelope_fits(key) {
        return Some(Fault::Invalid);
    }
    (at.is_some() && at != here && (command.server_scoped() || !command.portable())).then_some(Fault::Stale)
}
/// Never the command: it may carry a password.
impl std::fmt::Debug for ClientMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientMessage").field("id", &self.id).finish_non_exhaustive()
    }
}

/// What the service sends, by "type": `{"type":"reply","id":3,"result":{"ok":…}}`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant, reason = "moved, not stored")]
pub enum ServerMessage {
    /// The first frame. `local`: this client may use commands that name a path.
    Hello {
        protocol: u32,
        version: String,
        local: bool,
        account_count: usize,
        /// Which server this is, and its list's revision; None from one that has no id.
        #[serde(default)]
        server: Option<String>,
        #[serde(default)]
        mesh_revision: Option<u64>,
    },
    Ready,
    StartupFailed { fault: Fault },
    Reply {
        id: u64,
        #[serde(with = "outcome")]
        result: Result<Answer, Fault>,
    },
    Notice { notice: Notice },
    /// Notices were missed (a slow client, a new connection): read again what is shown.
    RefreshRequired { missed: u64 },
    /// A sign-in page to open (Event::Authorization), to the client that asked.
    Authorization { authorization: Authorization },
    Outgoing { change: OutgoingChange },
    /// Progress goes to the client whose request it is, with its own id.
    Check { progress: CheckProgress },
    Transfer { progress: TransferProgress },
    SignIn { progress: SignInProgress },
    Draft { change: DraftChange },
    Repair { progress: RepairProgress },
    /// The servers changed: only to a connection that asked (Command::Mesh), at most once a second.
    Mesh { mesh: crate::mesh::MeshView },
    Stopped,
    /// Aplos: triage's progress, only to a connection that asked (Command::AiSubscribe).
    TriageProgress { progress: crate::triage::TriageProgress },
    /// Aplos: one event of a chat turn, only to the connection that sent it (Command::AiChatSend).
    AiChat { run_id: String, event: crate::triage::AiChatEvent },
    /// A frame of a kind this build doesn't know (a newer server's): skipped, never a reason to
    /// drop the connection.
    #[serde(other)]
    Unknown,
}
impl From<Event> for ServerMessage {
    fn from(e: Event) -> Self {
        match e {
            Event::Authorization(authorization) => Self::Authorization { authorization },
            Event::Ready => Self::Ready,
            Event::StartupFailed(fault) => Self::StartupFailed { fault },
            Event::Stopped => Self::Stopped,
            Event::Reply { id, result } => Self::Reply { id, result },
            Event::Notice(notice) => Self::Notice { notice },
            Event::RefreshRequired { missed } => Self::RefreshRequired { missed },
            // A client's own event: no server says it.
            Event::Moved { .. } => Self::RefreshRequired { missed: 0 },
            Event::TriageProgress(progress) => Self::TriageProgress { progress },
            Event::AiChat { run_id, event } => Self::AiChat { run_id, event },
        }
    }
}
/// `{"ok": …}` or `{"err": …}`.
pub mod outcome {
    use super::*;
    use serde::{Deserializer, Serializer};
    #[derive(Serialize)]
    #[serde(rename_all = "snake_case")]
    enum Sent<'a> {
        Ok(&'a Answer),
        Err(&'a Fault),
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[allow(clippy::large_enum_variant, reason = "moved at once")]
    enum Read {
        Ok(Answer),
        Err(Fault),
    }
    pub fn serialize<S: Serializer>(v: &Result<Answer, Fault>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Ok(a) => Sent::Ok(a),
            Err(f) => Sent::Err(f),
        }
        .serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Result<Answer, Fault>, D::Error> {
        Ok(match Read::deserialize(d)? {
            Read::Ok(a) => Ok(a),
            Read::Err(f) => Err(f),
        })
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn unknown_frames_are_skipped_not_fatal() {
        let m: ServerMessage = serde_json::from_str(r#"{"type":"search_index","status":{"x":1}}"#).expect("a newer frame reads");
        assert!(matches!(m, ServerMessage::Unknown));
        let m: ServerMessage = serde_json::from_str(r#"{"type":"ready"}"#).expect("ready");
        assert!(matches!(m, ServerMessage::Ready));
    }

    #[test]
    fn aplos_frames_round_trip() {
        let p = ServerMessage::TriageProgress { progress: crate::triage::TriageProgress { active: true, pending: 3, ..Default::default() } };
        let back: ServerMessage = serde_json::from_str(&serde_json::to_string(&p).expect("ser")).expect("de");
        assert!(matches!(back, ServerMessage::TriageProgress { progress } if progress.pending == 3));
        let c = ServerMessage::AiChat { run_id: "r1".into(), event: crate::triage::AiChatEvent::Cancelled { seq: 1 } };
        let back: ServerMessage = serde_json::from_str(&serde_json::to_string(&c).expect("ser")).expect("de");
        assert!(matches!(back, ServerMessage::AiChat { run_id, .. } if run_id == "r1"));
        let n = ServerMessage::Notice { notice: Notice::Triage { rev: 7, updated: vec![crate::Key::new("a", "c")] } };
        let back: ServerMessage = serde_json::from_str(&serde_json::to_string(&n).expect("ser")).expect("de");
        assert!(matches!(back, ServerMessage::Notice { notice: Notice::Triage { rev: 7, .. } }));
    }

    #[test]
    fn key_commands_are_local_and_kept_from_agents() {
        let set = Command::AiKeySet { provider: crate::triage::AiProviderId::Anthropic, key: zeroize::Zeroizing::new("sk-x".into()) };
        assert!(set.local_only() && set.agent_forbidden() && !set.portable());
        assert!(Command::AiConfigSet(Default::default()).local_only());
        assert!(!Command::AiConfigGet.local_only() && Command::AiConfigGet.portable());
        assert!(Command::AiUnifiedSearch { query: "x".into(), limit: 8 }.is_read());
    }
}
