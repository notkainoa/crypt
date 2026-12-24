//! The mail controls: reminders, drafts, scheduled sends, files, unsubscribing, labels, quiet and
//! follow-ups, and the screener. Each is one existing engine command, so dispatch's schema, tier
//! and explicit confirm checks are all that stand between an agent and the engine.

use serde_json::json;

use super::Tier;
use super::catalog::{Action, Spec, object};

/// An account as the engine names it ("gmail:<uuid>").
const ACCOUNT: &str = "^[A-Za-z0-9][A-Za-z0-9_.:@-]{0,127}$";
/// This file's tools' definitions, in order.
pub(super) fn commands() -> Vec<Spec> {
    vec![
        Spec {
            group: "Mail",
            name: "snooze_conversation",
            description: "Reminds the person later: takes a conversation out of the inbox until a time, then brings it back unread at the top. It waits in Aplos Mail's own Snoozed by Inbox label or folder.",
            tier: Tier::Organize,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The conversation's account id from list_accounts or list_mailboxes." },
                "conversation": { "type": "string", "minLength": 1, "description": "A conversation id from list_conversations or search_mail." },
                "until_ms": { "type": "integer", "minimum": 1, "description": "When it comes back, in Unix milliseconds (UTC); it must be ahead of now." }
            }), &["account", "conversation", "until_ms"]),
            action: Action::Engine(|a| json!({ "Snooze": {
                "key": { "account": a["account"], "id": a["conversation"] },
                "until_ms": a["until_ms"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "list_snoozes",
            description: "Conversations the person reminded themselves about: each with its account, conversation, when it is due back, where it waits, and whether it is away or returned.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "An account id from list_accounts; every account's when left out." }
            }), &[]),
            action: Action::Engine(|a| json!({ "Snoozes": a["account"] })),
        },
        Spec {
            group: "Mail",
            name: "unsnooze_conversation",
            description: "Brings a snoozed conversation back to the inbox now, as read as it was.",
            tier: Tier::Organize,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The conversation's account id from list_accounts or list_mailboxes." },
                "conversation": { "type": "string", "minLength": 1, "description": "The snoozed conversation's id from list_snoozes or list_conversations." }
            }), &["account", "conversation"]),
            action: Action::Engine(|a| json!({ "Unsnooze": {
                "account": a["account"], "id": a["conversation"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "list_drafts",
            description: "The Drafts list: local drafts and drafts on an account's server, newest first, each with its id, revision, recipients, subject and date. Provider drafts are read-only and have revision 0.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "An account id from list_accounts; every account's when left out." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 100, "description": "How many drafts; 1 to 100." }
            }), &[]),
            action: Action::Engine(|a| json!({ "DraftRows": {
                "account": a["account"],
                "limit": a["limit"].as_u64().unwrap_or(100)
            }})),
        },
        Spec {
            group: "Mail",
            name: "read_draft",
            description: "One saved draft: its account, from, To, Cc, Bcc, subject, body, quote, revision and files. read_draft takes an id from write_draft or list_drafts.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({
                "draft": { "type": "string", "minLength": 1, "description": "A draft id from write_draft or list_drafts." }
            }), &["draft"]),
            action: Action::Engine(|a| json!({ "GetDraft": a["draft"] })),
        },
        Spec {
            group: "Mail",
            name: "send_later",
            description: "Sends a draft later: it waits in the outbox and goes at a time at least ten seconds ahead (Unix milliseconds in UTC). undo_send takes it back to a draft until then.",
            tier: Tier::Send,
            confirm: false,
            schema: object(json!({
                "draft": { "type": "string", "minLength": 1, "description": "The draft's id from write_draft or list_drafts." },
                "revision": { "type": "integer", "minimum": 1, "description": "The draft's current revision." },
                "at_ms": { "type": "integer", "minimum": 1, "description": "When it goes, in Unix milliseconds (UTC); at least ten seconds ahead." }
            }), &["draft", "revision", "at_ms"]),
            action: Action::Engine(|a| json!({ "SendLater": {
                "id": a["draft"], "revision": a["revision"], "at_ms": a["at_ms"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "reschedule_send",
            description: "Changes when a scheduled message goes, by the operation send_draft or send_later answered and a new time at least ten seconds ahead.",
            tier: Tier::Send,
            confirm: false,
            schema: object(json!({
                "op": { "type": "integer", "description": "The operation send_draft or send_later answered." },
                "at_ms": { "type": "integer", "minimum": 1, "description": "When it goes now, in Unix milliseconds (UTC); at least ten seconds ahead." }
            }), &["op", "at_ms"]),
            action: Action::Engine(|a| json!({ "Reschedule": {
                "op": a["op"], "at_ms": a["at_ms"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "list_attachments",
            description: "One conversation's files, newest first: each with its message and part ids, name, type, size, sender and date. Inline pictures, signatures and encrypted messages' parts are left out.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The conversation's account id from list_accounts or list_mailboxes." },
                "conversation": { "type": "string", "minLength": 1, "description": "A conversation id from list_conversations or search_mail." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 100, "description": "How many files; 1 to 200." },
                "cursor": { "type": "string", "minLength": 1, "description": "The next cursor from a previous call, for the page after it." }
            }), &["account", "conversation"]),
            action: Action::Engine(|a| json!({ "Files": {
                "text": "",
                "scope": "",
                "conversation": { "account": a["account"], "id": a["conversation"] },
                "after": a["cursor"],
                "limit": a["limit"].as_u64().unwrap_or(100)
            }})),
        },
        Spec {
            group: "Mail",
            name: "remove_attachment",
            description: "Takes a file off a draft by its id from read_draft, and answers the draft with its new revision.",
            tier: Tier::Organize,
            confirm: true,
            schema: object(json!({
                "draft": { "type": "string", "minLength": 1, "description": "The draft's id from read_draft." },
                "file": { "type": "string", "minLength": 1, "description": "The file's id from read_draft's attachments." }
            }), &["draft", "file"]),
            action: Action::Engine(|a| json!({ "RemoveAttachment": {
                "draft": a["draft"], "id": a["file"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "unsubscribe",
            description: "Unsubscribes from a mailing list the message offers: one_click posts the list's RFC 8058 one-click confirmation, and mail sends the list's own unsubscribe message through the ten-second hold, which undo_send takes back. Both are the engine's; opening the list's page with OpenCode is the app's own path, not this control.",
            tier: Tier::Send,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The message's account id from list_accounts or list_mailboxes." },
                "conversation": { "type": "string", "minLength": 1, "description": "The conversation the message is in, from list_conversations or search_mail." },
                "message": { "type": "string", "minLength": 1, "description": "A message id from read_conversation." },
                "how": { "type": "string", "enum": ["one_click", "mail"], "description": "one_click posts the list's own confirmation; mail sends its unsubscribe message." }
            }), &["account", "conversation", "message", "how"]),
            action: Action::Engine(|a| json!({ "Unsubscribe": {
                "key": { "account": a["account"], "id": a["conversation"] },
                "message": a["message"],
                "how": match a["how"].as_str() { Some("mail") => "Mail", _ => "OneClick" }
            }})),
        },
        Spec {
            group: "Mail",
            name: "create_label",
            description: "Creates a label in a Gmail account. A name with a slash nests it: Projects/2026 is made under Projects.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The Gmail account's id from list_accounts or list_mailboxes." },
                "name": { "type": "string", "minLength": 1, "maxLength": 225, "description": "The label's name; a slash nests it." }
            }), &["account", "name"]),
            action: Action::Engine(|a| json!({ "CreateLabel": {
                "account": a["account"], "name": a["name"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "rename_label",
            description: "Renames a Gmail label; labels nested under it move with it.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The Gmail account's id from list_accounts or list_mailboxes." },
                "label": { "type": "string", "minLength": 1, "description": "The label's mailbox id from list_mailboxes." },
                "name": { "type": "string", "minLength": 1, "maxLength": 225, "description": "The label's new name; a slash nests it." }
            }), &["account", "label", "name"]),
            action: Action::Engine(|a| json!({ "RenameLabel": {
                "account": a["account"], "label": a["label"], "name": a["name"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "delete_label",
            description: "Deletes a Gmail label. Its conversations lose only that label and are not deleted; label_impact says how many would be in no mailbox but All Mail.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The Gmail account's id from list_accounts or list_mailboxes." },
                "label": { "type": "string", "minLength": 1, "description": "The label's mailbox id from list_mailboxes." }
            }), &["account", "label"]),
            action: Action::Engine(|a| json!({ "DeleteLabel": {
                "account": a["account"], "label": a["label"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "label_impact",
            description: "What deleting a label would do: its conversations, its messages, and how many conversations would then be in no mailbox but All Mail.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The Gmail account's id from list_accounts or list_mailboxes." },
                "label": { "type": "string", "minLength": 1, "description": "The label's mailbox id from list_mailboxes." }
            }), &["account", "label"]),
            action: Action::Engine(|a| json!({ "LabelImpact": {
                "account": a["account"], "label": a["label"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "undo_label",
            description: "Takes back a label change (create, rename or delete) by the undo number it answered.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "undo": { "type": "integer", "description": "The undo number create_label, rename_label or delete_label answered." }
            }), &["undo"]),
            action: Action::Engine(|a| json!({ "UndoLabel": a["undo"] })),
        },
        Spec {
            group: "Mail",
            name: "list_quiet",
            description: "Muted conversations and blocked senders.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("Quiet")),
        },
        Spec {
            group: "Mail",
            name: "mute_conversation",
            description: "Mutes a conversation, or unmutes it: its later replies stay out of the inbox unless they are to the person alone. It is not moved by this; update_conversations done does that.",
            tier: Tier::Organize,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The conversation's account id from list_accounts or list_mailboxes." },
                "conversation": { "type": "string", "minLength": 1, "description": "A conversation id from list_conversations or search_mail." },
                "on": { "type": "boolean", "description": "true mutes it, false unmutes it." }
            }), &["account", "conversation", "on"]),
            action: Action::Engine(|a| json!({ "Mute": {
                "key": { "account": a["account"], "id": a["conversation"] },
                "on": a["on"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "set_follow_up",
            description: "Reminds the person if no reply: the conversation comes back to the inbox, unread and at the top, at a time at least a minute ahead (Unix milliseconds in UTC) unless someone else writes in it first. Gmail accounts only.",
            tier: Tier::Organize,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The Gmail account's id from list_accounts or list_mailboxes." },
                "conversation": { "type": "string", "minLength": 1, "description": "A conversation id from list_conversations or search_mail." },
                "until_ms": { "type": "integer", "minimum": 1, "description": "When it comes back, in Unix milliseconds (UTC); at least a minute ahead." }
            }), &["account", "conversation", "until_ms"]),
            action: Action::Engine(|a| json!({ "FollowUp": {
                "target": { "Conversation": { "account": a["account"], "id": a["conversation"] } },
                "until_ms": a["until_ms"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "cancel_follow_up",
            description: "Forgets a follow-up on a conversation, waiting or returned.",
            tier: Tier::Organize,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The conversation's account id from list_accounts or list_mailboxes." },
                "conversation": { "type": "string", "minLength": 1, "description": "The conversation's id from list_follow_ups or list_conversations." }
            }), &["account", "conversation"]),
            action: Action::Engine(|a| json!({ "Unfollow": {
                "Conversation": { "account": a["account"], "id": a["conversation"] }
            }})),
        },
        Spec {
            group: "Mail",
            name: "list_follow_ups",
            description: "Follow-ups waiting and returned, for one account or all.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "An account id from list_accounts; every account's when left out." }
            }), &[]),
            action: Action::Engine(|a| json!({ "FollowUps": a["account"] })),
        },
        Spec {
            group: "Mail",
            name: "set_screener",
            description: "Turns the screener on or off. On, mail from a first-time sender to the Important split is held out of the inbox from then on until the person says yes or no; off, everything it holds goes back to the inbox.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "on": { "type": "boolean", "description": "true turns it on, false turns it off." }
            }), &["on"]),
            action: Action::Engine(|a| json!({ "Screener": { "on": a["on"] } })),
        },
        Spec {
            group: "Mail",
            name: "list_screened",
            description: "Whether the screener is on, and the senders it holds, newest first.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("ScreenedSenders")),
        },
        Spec {
            group: "Mail",
            name: "watch_thread",
            description: "Watches or stops watching a conversation. Replies to a watched thread always notify, even when general notifications are muted or the thread is in Other.",
            tier: Tier::Organize,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The conversation's account id from list_accounts or list_mailboxes." },
                "conversation": { "type": "string", "minLength": 1, "description": "A conversation id from list_conversations or search_mail." },
                "on": { "type": "boolean", "default": true, "description": "true to watch the thread, false to stop watching." }
            }), &["account", "conversation"]),
            action: Action::Engine(|a| json!({ "WatchThread": {
                "key": { "account": a["account"], "id": a["conversation"] },
                "on": a["on"].as_bool().unwrap_or(true)
            }})),
        },
        Spec {
            group: "Mail",
            name: "list_watched_threads",
            description: "Lists all conversations currently marked as watched.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("WatchedThreads")),
        },
        Spec {
            group: "Mail",
            name: "list_pinned",
            description: "Lists all conversations currently pinned to the top of their inbox/split.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("Pinned")),
        },
        Spec {
            group: "Mail",
            name: "choose_sender",
            description: "Chooses what to do with a sender: keep (Cleanup leaves them out), yes (the screener lets their mail into the inbox), no (it keeps them out), or null to take the choice back.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "The sender's account id from list_accounts or list_mailboxes." },
                "sender": { "type": "string", "minLength": 3, "maxLength": 320, "description": "The sender's address." },
                "choice": { "type": ["string", "null"], "enum": ["keep", "yes", "no", "important", "feed", "other", null], "description": "keep leaves them out of Cleanup; yes/no answer the screener; important/feed/other route future mail to that inbox split; null takes the choice back." }
            }), &["account", "sender", "choice"]),
            action: Action::Engine(|a| json!({ "SenderChoice": {
                "account": a["account"], "sender": a["sender"], "choice": a["choice"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "list_recommendations",
            description: "On-device adaptive triage recommendations learned from interactive opens, replies, stars and unopened archives/deletes (zero LLMs). Each item has an id, kind, exact behavioral reason, engagement score, available actions and optional unsubscribe target.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "An account id from list_accounts; every account's when left out." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20, "description": "Maximum recommendations to return; 1 to 100." }
            }), &[]),
            action: Action::Engine(|a| json!({ "Recommendations": {
                "account": a["account"],
                "limit": a["limit"].as_u64().unwrap_or(20)
            }})),
        },
        Spec {
            group: "Mail",
            name: "sender_insights",
            description: "Learned on-device behavioral engagement stats per sender: raw open/reply/star/unopened-archive/unopened-delete counts, time-decayed Beta-Binomial p_engage score, confidence, domain prior flag, current split and plain-English why.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "An account id from list_accounts; every account's when left out." },
                "sender": { "type": "string", "minLength": 1, "maxLength": 320, "description": "Optional sender address or domain substring filter." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50, "description": "Maximum senders to return; 1 to 200." }
            }), &[]),
            action: Action::Engine(|a| json!({ "SenderInsights": {
                "account": a["account"],
                "sender": a["sender"],
                "limit": a["limit"].as_u64().unwrap_or(50)
            }})),
        },
        Spec {
            group: "Mail",
            name: "apply_recommendation",
            description: "Applies an adaptive triage recommendation by id: writes the sender's split choice immediately and refiles existing and future mail (move_to_feed, move_to_other, move_to_important, keep, or unsubscribe to file to Other when List-Unsubscribe exists).",
            tier: Tier::Organize,
            confirm: false,
            schema: object(json!({
                "id": { "type": "string", "minLength": 1, "maxLength": 512, "description": "A recommendation id from list_recommendations." },
                "action": { "type": "string", "enum": ["move_to_feed", "move_to_other", "move_to_important", "unsubscribe", "keep"], "description": "Action to apply to the recommendation." }
            }), &["id", "action"]),
            action: Action::Engine(|a| json!({ "ApplyRecommendation": {
                "id": a["id"],
                "action": a["action"]
            }})),
        },
        Spec {
            group: "Mail",
            name: "dismiss_recommendation",
            description: "Dismisses an adaptive triage recommendation by id and records a 90-day cooldown so Aplos Mail does not nag twice.",
            tier: Tier::Organize,
            confirm: false,
            schema: object(json!({
                "id": { "type": "string", "minLength": 1, "maxLength": 512, "description": "A recommendation id from list_recommendations." }
            }), &["id"]),
            action: Action::Engine(|a| json!({ "DismissRecommendation": {
                "id": a["id"]
            }})),
        },
    ]
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::super::{Tier, tiers, tools};

    #[test]
    fn adaptive_mcp_tools_registered_with_expected_tiers_and_schemas() {
        let all = tools::list();
        let find = |name: &str| {
            all.iter()
                .find(|t| t["name"].as_str() == Some(name))
                .cloned()
                .unwrap_or_else(|| panic!("missing tool {name}"))
        };

        let list_recs = find("list_recommendations");
        assert_eq!(list_recs["x-crypt-group"], "Mail");
        assert_eq!(list_recs["x-crypt-tier"], "read");
        assert_eq!(list_recs["annotations"]["readOnlyHint"], true);

        let insights = find("sender_insights");
        assert_eq!(insights["x-crypt-group"], "Mail");
        assert_eq!(insights["x-crypt-tier"], "read");
        assert!(insights["inputSchema"]["properties"]["sender"].is_object());

        let apply = find("apply_recommendation");
        assert_eq!(apply["x-crypt-group"], "Mail");
        assert_eq!(apply["x-crypt-tier"], "organize");
        assert_eq!(apply["inputSchema"]["required"], serde_json::json!(["id", "action"]));

        let dismiss = find("dismiss_recommendation");
        assert_eq!(dismiss["x-crypt-group"], "Mail");
        assert_eq!(dismiss["x-crypt-tier"], "organize");
        assert_eq!(dismiss["inputSchema"]["required"], serde_json::json!(["id"]));

        assert_eq!(tiers::command_tier("Recommendations"), Tier::Read);
        assert_eq!(tiers::command_tier("SenderInsights"), Tier::Read);
        assert_eq!(tiers::command_tier("ApplyRecommendation"), Tier::Organize);
        assert_eq!(tiers::command_tier("DismissRecommendation"), Tier::Organize);
    }
}