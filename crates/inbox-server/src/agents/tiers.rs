//! What each engine command and service route is, for an agent: the tier a caller needs for it
//! (`Tier`), or never. By name, not by an exhaustive match: a command added later is Manage until
//! it's placed here, so nothing new reaches an agent by default.

use inbox_api::{AccountInput, Command, ImapInput};
use serde_json::Value;

use super::Tier;

/// Commands that only read. (Not `NewsletterReading`: what the person opens is theirs, so an agent
/// needs Manage to ask.)
const READ: &[&str] = &[
    "Files", "FollowUps", "Quiet", "Rules", "DryRunRule", "ScreenedSenders", "SenderGroups", "Recommendations", "SenderInsights", "ProviderFacts", "People", "Mesh", "OpenCodeStatus", "LabelImpact", "Discover", "DiscoverAccount", "ListGoogleClients", "SignInClients", "CheckGoogleClient", "Invitation", "CheckStep", "Unreadable", "Snoozes", "ImageSenders", "GetDraft",
    "ListDrafts", "Attachment", "DraftRows", "Outgoing", "ListOutgoing", "MailReceipt", "MailSummary", "BulkParts", "SentCounts", "SuggestedAddresses", "LookForAddresses", "Directory", "View", "InboxSplits", "StackPreview", "Search", "SearchMail", "SearchMessages", "WatchEvents", "SearchServer", "Locate", "Reader", "ListChanges",
    "FindInConversation", "Summaries", "FoundAmong", "ConversationTriage", "MonthCounts", "ReaderTail", "ReaderEarlier", "ReaderWithBodies", "Hydrate", "RichBody", "Body", "NewMail", "Probe", "Open",
    // Aplos reads (the settings' view never holds a key).
    "AiConfigGet", "SharedChoices", "TriageStatus", "TriageTotals", "TriageListRules", "TriageHeroFacts", "AiChatSessions", "AiChatLoad", "AiUnifiedSearch", "AiRecentSearches",
];

/// Changes undo takes back, drafts, and what only steers this Mac's own work.
const ORGANIZE: &[&str] = &[
    "FollowUp", "Unfollow", "Mute", "ApplyRecommendation", "DismissRecommendation", "BeginDraft", "PutDraft", "ContinueDraft", "AttachBytes", "AttachPart", "AttachCopy", "RemoveAttachment", "ReorderAttachments", "DismissRepair", "RefreshIdentities",
    "RetryUnreadable", "Snooze", "Unsnooze", "CancelSend", "SaveDraftParts", "UndoDiscardDraft", "SaveDraft", "CancelAttachment", "DiscardDraft", "UndoSend", "DiscardHeldSend", "SubmitMail",
    "UndoMail", "SubmitMailAll", "SubmitMailKeys", "SubmitMailBatch", "Sync", "CheckNow", "CheckNew", "FlushDraft", "ResolveDraft", "Act", "Undo", "CloseReader", "CloseReaderFor", "VisibleScope", "RowsInView", "SetForeground", "SyncPages",
    // Aplos: moving a conversation, the suggested actions' state, re-triage (capped per call).
    "TriageFeedback", "TriageDismissAction", "TriageMarkActionExecuted", "TriageRetriage",
];

/// Aplos commands no agent may use at any tier: a provider's key, and this Mac's AI settings.
const FORBIDDEN: &[&str] = &["AiKeySet", "AiKeyClear", "AiConfigSet"];

/// Whether no agent may use this command at all, whatever its tier.
pub(crate) fn agent_forbidden(name: &str) -> bool {
    FORBIDDEN.contains(&name)
}

/// Said instead of removing an account: only the app takes back first what it hasn't sent.
pub(crate) const REMOVED_IN_THE_APP: &str = "Accounts are removed in Aplos Mail itself, on the Mac the mail is on: Settings › Accounts. Nothing was changed.";
/// And instead of saying where an account's mail goes out.
pub(crate) const OUTGOING_IN_THE_APP: &str = "The server an account's mail goes out through is set in Aplos Mail itself, on the Mac the mail is on: Settings › Accounts. Nothing was changed.";

/// Why no agent may use this command, whatever its tier: the person does it, in the app.
pub(crate) fn only_in_the_app(name: &str) -> Option<&'static str> {
    match name {
        "Remove" => Some(REMOVED_IN_THE_APP),
        "TestSmtp" => Some(OUTGOING_IN_THE_APP),
        _ => None,
    }
}

/// Whether an account to be added names an outgoing server that isn't its mail server's: the password
/// would go there.
pub(crate) fn sends_elsewhere(command: &Command) -> bool {
    let (Command::Add(input) | Command::Test(input)) = command else {
        return matches!(command, Command::PrepareImap { connection, .. } if elsewhere(connection));
    };
    matches!(input, AccountInput::Imap(i) | AccountInput::ImapWithIdentity { connection: i, .. } if elsewhere(i))
}
fn elsewhere(i: &ImapInput) -> bool {
    i.smtp.as_ref().is_some_and(|s| s.chosen && !inbox_engine::same_server(&s.host, &i.host))
}

/// What leaves this Mac as mail: a send, a test send, an unsubscribe, an answer to an invitation.
const SEND: &[&str] = &["DriveOutgoing", "RetrySend", "Unsubscribe", "RespondInvitation", "SendAnyway", "SendLater", "Reschedule", "SendDraft", "LaterNow"];

/// The tier an engine command needs, by its variant's name. Everything not listed above (the
/// setup, files on this Mac, what can't be undone, and anything new) is Manage.
pub(crate) fn command_tier(name: &str) -> Tier {
    if READ.contains(&name) {
        Tier::Read
    } else if ORGANIZE.contains(&name) {
        Tier::Organize
    } else if SEND.contains(&name) {
        Tier::Send
    } else {
        Tier::Manage
    }
}

/// A command's variant name as it travels: a unit variant is a string, any other an object with
/// one key.
pub(crate) fn variant(command: &Value) -> Option<&str> {
    match command {
        Value::String(name) => Some(name),
        Value::Object(map) if map.len() == 1 => map.keys().next().map(String::as_str),
        _ => None,
    }
}

/// The tier a service route needs; None for one no agent may use: the service's password, what each
/// agent may do, confirming another Mac's pairing code (the person compares it on both Macs),
/// stopping the service, and everything not listed.
pub(crate) fn route_tier(method: &str, path: &str) -> Option<Tier> {
    if !path.starts_with("/api/") || path.contains(['?', '#', '%', '\\']) || path.split('/').any(|component| matches!(component, "." | "..")) {
        return None;
    }
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let one = |s: &str| !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'@' | b':'));
    match (method, parts.as_slice()) {
        ("GET", ["api", "info" | "remote" | "devices" | "hosts" | "mesh"]) | ("GET", ["api", "mesh", "reach"]) => Some(Tier::Read),
        ("PUT", ["api", "remote" | "hosts"]) => Some(Tier::Manage),
        // A pairing's code and invitation are the person's, compared on both Macs, never an agent's.
        ("GET", ["api", "mesh", "offers"]) => Some(Tier::Read),
        ("GET", ["api", "mesh", "pairings", id]) if one(id) => Some(Tier::Manage),
        ("DELETE", ["api", "devices", id]) if one(id) => Some(Tier::Manage),
        ("PUT", ["api", "mesh", "name" | "reach" | "offering" | "offer"]) => Some(Tier::Manage),
        ("DELETE", ["api", "mesh", "servers", id]) if one(id) => Some(Tier::Manage),
        ("PUT", ["api", "mesh", "accounts", id, "prefer"]) if one(id) => Some(Tier::Manage),
        ("POST", ["api", "mesh", "offers", id, "connect"]) if one(id) => Some(Tier::Manage),
        ("DELETE", ["api", "mesh", "pairings", id]) if one(id) => Some(Tier::Manage),
        _ => None,
    }
}

/// Keys whose values are secrets: never in a tool's answer, whatever the engine or a route said.
fn secret(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    k.contains("password") || k.contains("secret") || (k.contains("token") && !k.contains("tokens_") && !k.contains("token_cap")) || k == "credential" || k == "refresh" || k == "cookie" || k.contains("api_key") || k.contains("apikey")
}

/// Hides every secret in an answer, at any depth.
pub(crate) fn scrub(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                if secret(key) && !v.is_null() {
                    *v = Value::String("[hidden]".into());
                } else {
                    scrub(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub),
        _ => {}
    }
}

/// Destructive setup changes and discards require explicit caller intent on both APIs.
pub(super) fn requires_confirmation(name: &str) -> bool {
    matches!(name, "RemoveGoogleClient" | "DeleteLabel" | "DeleteRule" | "RunRule" | "DisconnectOpenCode" | "KeepOldGrant" | "RemoveAttachment" | "CleanDrafts" | "DiscardDraft" | "DiscardHeldSend" | "RevokeOldGrant" | "TrashMessages")
}
