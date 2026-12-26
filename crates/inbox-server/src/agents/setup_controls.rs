//! Settings' named controls: rules, blocked senders and image trust, OpenCode, the address new
//! mail starts from and its identities, the agents on this Mac, and the service's own safe reads
//! and writes. Each is one existing engine command or one fixed service route, so dispatch's
//! schema, tier and explicit confirm checks are all that stand between an agent and the engine.

use serde_json::{Value, json};

use super::Tier;
use super::catalog::{Action, Spec, object};

/// An account as the engine names it ("gmail:<uuid>").
const ACCOUNT: &str = "^[A-Za-z0-9][A-Za-z0-9_.:@-]{0,127}$";
/// A rule's own uuid.
const RULE: &str = "^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$";
/// Another Mac's id: "s_" and 16 hex.
const SERVER: &str = "^s_[0-9a-f]{16}$";
/// A device's id: 16 hex.
const DEVICE: &str = "^[0-9a-f]{16}$";

/// This file's tools' definitions, in order.
pub(super) fn commands() -> Vec<Spec> {
    vec![
        Spec {
            group: "Rules",
            name: "list_rules",
            description: "The autopilot rules kept here and what they did lately, oldest rule first and newest run first.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("Rules")),
        },
        Spec {
            group: "Rules",
            name: "dry_run_rule",
            description: "What a rule's conditions match in the inboxes now, without doing anything: up to 50 conversation keys, the total matched, and how many were looked at.",
            tier: Tier::Read,
            confirm: false,
            schema: rule_args(),
            action: Action::Engine(|a| json!({ "DryRunRule": a["rule"] })),
        },
        Spec {
            group: "Rules",
            name: "put_rule",
            description: "Keeps a rule: made under its id when new, replaced when revision is not older than the kept one. A rule that is on must have readable conditions and actions, and problems are refused.",
            tier: Tier::Manage,
            confirm: false,
            schema: rule_args(),
            action: Action::Engine(|a| json!({ "PutRule": a["rule"] })),
        },
        Spec {
            group: "Rules",
            name: "delete_rule",
            description: "Forgets a rule. What it did stays undoable through undo_rule_run.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({ "rule": rule_id() }), &["rule"]),
            action: Action::Engine(|a| json!({ "DeleteRule": a["rule"] })),
        },
        Spec {
            group: "Rules",
            name: "run_rule",
            description: "Does a kept rule's actions now to the conversations its conditions match in the inboxes, as a dry run finds them: one run, logged and undoable as when new mail comes.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({ "rule": rule_id() }), &["rule"]),
            action: Action::Engine(|a| json!({ "RunRule": a["rule"] })),
        },
        Spec {
            group: "Rules",
            name: "undo_rule_run",
            description: "Undoes one time a rule acted (a run's seq from list_rules), every conversation it touched. Refused once the run is too old or already undone.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({ "seq": { "type": "integer", "minimum": 0 } }), &["seq"]),
            action: Action::Engine(|a| json!({ "UndoRuleRun": a["seq"] })),
        },
        Spec {
            group: "Senders",
            name: "block_sender",
            description: "Blocks a sender's address: their new mail goes to Trash, on every account. unblock_sender takes it back.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "address": { "type": "string", "minLength": 1, "maxLength": 320, "pattern": "^[^\\s@]+@[^\\s@]+$", "description": "The sender's address." },
                "name": { "type": "string", "maxLength": 200, "description": "The sender's name, as Settings shows it; empty when unknown." }
            }), &["address"]),
            action: Action::Engine(|a| json!({ "Block": {
                "address": a["address"],
                "name": a["name"].as_str().unwrap_or_default(),
                "on": true,
                "from": Value::Null
            }})),
        },
        Spec {
            group: "Senders",
            name: "unblock_sender",
            description: "Stops blocking a sender's address: their new mail no longer goes to Trash.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "address": { "type": "string", "minLength": 1, "maxLength": 320, "pattern": "^[^\\s@]+@[^\\s@]+$", "description": "The blocked sender's address." }
            }), &["address"]),
            action: Action::Engine(|a| json!({ "Block": {
                "address": a["address"],
                "name": "",
                "on": false,
                "from": Value::Null
            }})),
        },
        Spec {
            group: "Senders",
            name: "list_image_senders",
            description: "The senders whose images always show, newest first: an address or a whole domain.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("ImageSenders")),
        },
        Spec {
            group: "Senders",
            name: "allow_images",
            description: "Always show images from a sender: an address (\"Ann <ann@x.com>\" works) or a domain (\"@x.com\" or \"x.com\"). added_ms puts back a removed entry with its old time.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "sender": { "type": "string", "minLength": 1, "maxLength": 320, "description": "An address, or a domain with or without a leading @." },
                "account": { "type": ["string", "null"], "maxLength": 128, "pattern": ACCOUNT, "description": "The account where the choice was made." },
                "added_ms": { "type": ["integer", "null"], "minimum": 0, "description": "The entry's old time, when restoring a removed one." }
            }), &["sender"]),
            action: Action::Engine(|a| json!({ "AllowImages": {
                "sender": a["sender"],
                "account": optional(a, "account"),
                "added_ms": optional(a, "added_ms")
            }})),
        },
        Spec {
            group: "Senders",
            name: "forbid_images",
            description: "Stop always showing a sender's images. Keep the removed entry to restore it with allow_images and its added_ms.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "sender": { "type": "string", "minLength": 1, "maxLength": 320, "description": "The address or domain as list_image_senders gave it." }
            }), &["sender"]),
            action: Action::Engine(|a| json!({ "ForbidImages": a["sender"] })),
        },
        Spec {
            group: "OpenCode",
            name: "opencode_status",
            description: "How OpenCode stands here: on or not, the model in use and those the server offers, its address, and why connecting was refused.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("OpenCodeStatus")),
        },
        Spec {
            group: "OpenCode",
            name: "connect_opencode",
            description: "Connects to this Mac's own OpenCode, reading its registration again now. Never takes an address or a password; use opencode_status to see the models offered.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!({ "ConnectOpenCode": { "address": Value::Null, "password": Value::Null } })),
        },
        Spec {
            group: "OpenCode",
            name: "disconnect_opencode",
            description: "Stops sorting new mail with OpenCode at once, and drops the verdicts kept here.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("DisconnectOpenCode")),
        },
        Spec {
            group: "OpenCode",
            name: "set_opencode_model",
            description: "Sort new mail with one model the connected OpenCode server offers: its provider and id, as opencode_status lists them.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "provider": { "type": "string", "minLength": 1, "maxLength": 200 },
                "id": { "type": "string", "minLength": 1, "maxLength": 200 }
            }), &["provider", "id"]),
            action: Action::Engine(|a| json!({ "SetOpenCodeModel": { "provider": a["provider"], "id": a["id"] } })),
        },
        Spec {
            group: "Addresses",
            name: "set_default_from",
            description: "The address new mail from this account starts from: one of its verified send-as addresses, or null for the provider's own default. Gmail's own setting is not changed.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT },
                "address": { "type": ["string", "null"], "maxLength": 320, "description": "A verified send-as address, or null to go back to the provider's default." }
            }), &["account"]),
            action: Action::Engine(|a| json!({ "SetDefaultFrom": {
                "account": a["account"],
                "address": optional(a, "address")
            }})),
        },
        Spec {
            group: "Addresses",
            name: "refresh_identities",
            description: "Reads Gmail's send-as list for an account now, as a sync does when it is 15 minutes old.",
            tier: Tier::Organize,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT }
            }), &["account"]),
            action: Action::Engine(|a| json!({ "RefreshIdentities": a["account"] })),
        },
        Spec {
            group: "Agents",
            name: "list_agents",
            description: "The agents that have connected to this Mac, when each was last used, and whether it may send or change the setup. It changes nothing: what each may do is the person's choice in Settings.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::AgentList,
        },
        Spec {
            group: "Servers",
            name: "list_macs",
            description: "This Mac and the others of the person's mesh: each Mac's id and state, the accounts and their copies, and the devices.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Route(|_| ("GET", "/api/mesh".to_owned(), Value::Null)),
        },
        Spec {
            group: "Servers",
            name: "get_mac_reach",
            description: "Where this Mac listens for the others: its tailnet and local network choices, and where it is listening now.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Route(|_| ("GET", "/api/mesh/reach".to_owned(), Value::Null)),
        },
        Spec {
            group: "Servers",
            name: "rename_mac",
            description: "What this Mac is called on the others. At most 64 characters; control characters are dropped.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "name": { "type": "string", "minLength": 1, "maxLength": 64 }
            }), &["name"]),
            action: Action::Route(|a| ("PUT", "/api/mesh/name".to_owned(), json!({ "name": a["name"] }))),
        },
        Spec {
            group: "Servers",
            name: "set_mac_reach",
            description: "Where this Mac listens for the others: its tailnet, its local network, or both.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "tailnet": { "type": "boolean" },
                "lan": { "type": "boolean" }
            }), &["tailnet", "lan"]),
            action: Action::Route(|a| ("PUT", "/api/mesh/reach".to_owned(), json!({ "tailnet": a["tailnet"], "lan": a["lan"] }))),
        },
        Spec {
            group: "Servers",
            name: "remove_mac",
            description: "Removes another Mac, with the devices it connected and the Macs its cascade takes. It keeps the mail it has and can join again only as another server.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({
                "server": { "type": "string", "minLength": 18, "maxLength": 18, "pattern": SERVER, "description": "A Mac's id from list_macs, s_ and 16 hex." }
            }), &["server"]),
            action: Action::Route(|a| ("DELETE", format!("/api/mesh/servers/{}", path_id(a["server"].as_str().unwrap_or_default(), Some("s_"))), Value::Null)),
        },
        Spec {
            group: "Remote access",
            name: "get_remote_access",
            description: "Whether remote access is on, how it stands, its address when on, and why it is off or failed.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Route(|_| ("GET", "/api/remote".to_owned(), Value::Null)),
        },
        Spec {
            group: "Remote access",
            name: "set_remote_access",
            description: "Turns remote access to this Mac on or off. Only a local client may expose this computer.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({
                "enabled": { "type": "boolean" }
            }), &["enabled"]),
            action: Action::Route(|a| ("PUT", "/api/remote".to_owned(), json!({ "enabled": a["enabled"] }))),
        },
        Spec {
            group: "Remote access",
            name: "list_devices",
            description: "Every device paired or signed in to this Mac, oldest first, as Settings › More › Your other devices lists them.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Route(|_| ("GET", "/api/devices".to_owned(), Value::Null)),
        },
        Spec {
            group: "Remote access",
            name: "remove_device",
            description: "Forgets one device now, and its key on every Mac, for good. A device may end its own session; this is the owner ending another's.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({
                "device": { "type": "string", "minLength": 16, "maxLength": 16, "pattern": DEVICE, "description": "A device's id from list_devices: 16 lowercase hex." }
            }), &["device"]),
            action: Action::Route(|a| ("DELETE", format!("/api/devices/{}", path_id(a["device"].as_str().unwrap_or_default(), None)), Value::Null)),
        },
    ]
}

/// One rule, exactly as `inbox_api::rules::Rule` travels.
fn rule() -> Value {
    let condition = json!({ "oneOf": [
        { "type": "object", "properties": { "is": { "const": "from" }, "value": { "type": "string" } }, "required": ["is", "value"], "additionalProperties": false },
        { "type": "object", "properties": { "is": { "const": "to" }, "value": { "type": "string" } }, "required": ["is", "value"], "additionalProperties": false },
        { "type": "object", "properties": { "is": { "const": "subject" }, "value": { "type": "string" } }, "required": ["is", "value"], "additionalProperties": false },
        { "type": "object", "properties": { "is": { "const": "words" }, "value": { "type": "string" } }, "required": ["is", "value"], "additionalProperties": false },
        { "type": "object", "properties": { "is": { "const": "kind" }, "value": { "enum": ["person", "receipt", "delivery", "newsletter", "notification", "promotion", "social"] } }, "required": ["is", "value"], "additionalProperties": false },
        { "type": "object", "properties": { "is": { "const": "list" } }, "required": ["is"], "additionalProperties": false },
        { "type": "object", "properties": { "is": { "const": "attachment" } }, "required": ["is"], "additionalProperties": false },
        { "type": "object", "properties": { "is": { "const": "outreach" } }, "required": ["is"], "additionalProperties": false }
    ] });
    let action = json!({ "oneOf": [
        { "type": "object", "properties": { "do": { "const": "label" }, "value": { "type": "string" } }, "required": ["do", "value"], "additionalProperties": false },
        { "type": "object", "properties": { "do": { "const": "done" } }, "required": ["do"], "additionalProperties": false },
        { "type": "object", "properties": { "do": { "const": "star" } }, "required": ["do"], "additionalProperties": false },
        { "type": "object", "properties": { "do": { "const": "read" } }, "required": ["do"], "additionalProperties": false },
        { "type": "object", "properties": { "do": { "const": "remind" }, "value": { "type": "string" } }, "required": ["do", "value"], "additionalProperties": false },
        { "type": "object", "properties": { "do": { "const": "quiet" } }, "required": ["do"], "additionalProperties": false }
    ] });
    json!({
        "type": "object",
        "properties": {
            "id": rule_id(),
            "said": { "type": "string" },
            "when": { "type": "array", "items": condition },
            "then": { "type": "array", "items": action },
            "account": { "type": ["string", "null"], "maxLength": 128, "pattern": ACCOUNT, "description": "Only this account's mail; null for every account." },
            "on": { "type": "boolean" },
            "revision": { "type": "integer", "minimum": 0 },
            "changed_ms": { "type": "integer", "minimum": 0, "description": "When the rule was last changed (UTC ms); the engine keeps the time itself." }
        },
        "required": ["id", "said", "when", "then", "account", "on", "revision", "changed_ms"],
        "additionalProperties": false
    })
}

/// The argument a rule tool takes: `{"rule": …}`.
fn rule_args() -> Value {
    object(json!({ "rule": rule() }), &["rule"])
}

/// A rule's id, as the app makes it: a uuid.
fn rule_id() -> Value {
    json!({ "type": "string", "minLength": 1, "maxLength": 128, "pattern": RULE })
}

/// An optional argument, as the engine's `Option` fields take it: null when left out.
fn optional(arguments: &Value, key: &str) -> Value {
    match arguments.get(key) {
        Some(value) => value.clone(),
        None => Value::Null,
    }
}

/// A path id when it has the shape the route names, else an empty segment (which the route
/// allowlist refuses before any request is made); `prefix` is the server id's "s_".
fn path_id(raw: &str, prefix: Option<&str>) -> String {
    let hex = |text: &str| text.len() == 16 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    let safe = match prefix {
        Some(prefix) => raw.strip_prefix(prefix).is_some_and(hex),
        None => hex(raw),
    };
    if safe { raw.to_owned() } else { String::new() }
}
