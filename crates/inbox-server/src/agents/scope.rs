//! An agent's data scope, held at the tools: which accounts, inbox splits and senders' mail one
//! client may see and change (`inbox_core::scope::Scope`, kept with the client in
//! agent-clients.json and set by the person in Settings › Agents).
//!
//! A client with a scope is held to it by this file alone, before and after the tool it asked
//! for runs, so no tool needs to know of scopes and none can forget them:
//!
//! - a tool is open to a limited client only if it is named here. Everything else is refused,
//!   raw engine commands (`run_command`) and service routes (`service`) included: a tool added
//!   later answers a limited client nothing until it is placed here;
//! - a tool that lists mail has its rows cut to the ones the client may see, and its counts taken
//!   out (a total would say how much was kept back);
//! - a tool that names a conversation is refused for one the client may not see, in the same words
//!   as for one that doesn't exist;
//! - drafts, sends and undo work only on what this client itself wrote or did since the service
//!   started.
//!
//! What "may see" means: the conversation's account is allowed, it is in an allowed inbox split
//! (when splits are named, mail outside the inbox is kept back too), none of its senders is blocked,
//! and no exclude query finds it. When any of that can't be worked out, nothing is answered.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use inbox_api::{Answer, Command, Fault, Key, SplitRead};
use inbox_core::scope::Scope;
use serde_json::{Value, json};

use super::catalog::{self, Action};
use super::tools::{self, CallError, Caller, fault_words, ok, refusal};
use super::{Agents, Tier, ask};
use crate::http::Served;

/// The drafts and operations remembered as one client's own.
const OWNED: usize = 512;
/// What a limited client is told of a conversation it may not see, and of one that isn't there.
fn none(caller: &Caller) -> Value {
    refusal(format!("No conversation with that id is available to {}. Its access to mail is limited in Aplos Mail › Settings › More › AI tools that use your mail.", caller.name))
}

/// What a limited client is told of a tool it may not use.
fn limited(caller: &Caller, name: &str) -> Value {
    refusal(format!("{name} isn't available to {} while its access to mail is limited. The person can change that in Aplos Mail › Settings › More › AI tools that use your mail.", caller.name))
}

/// How a tool is held to a scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    /// No mail in it: runs as for anyone (its tier still applies).
    Open,
    /// status: the accounts cut to the allowed ones.
    Status,
    /// list_mailboxes and split_counts: cut to the allowed accounts and splits, without counts.
    Places,
    /// Lists mail: its rows cut to what the client may see.
    Rows,
    /// Names one conversation by `conversation` alone.
    Conversation,
    /// Names one conversation by `account` and `conversation`.
    Keyed,
    /// Names an account, or may: it must be an allowed one.
    Account,
    /// update_conversations: explicit ids only, each one visible.
    Update,
    /// Writes a new draft or message in an allowed account.
    Write,
    /// Works on a draft this client wrote (`draft`).
    OwnDraft,
    /// Works on an operation this client made (`operation` or `op`).
    OwnOperation,
    /// Not for a limited client.
    Denied,
}

/// The policy a tool is held to. By name, never by default: a tool not placed here is Denied.
fn policy(name: &str) -> Policy {
    match name {
        "status" => Policy::Status,
        "list_mailboxes" | "split_counts" => Policy::Places,
        "list_conversations" | "search_mail" | "search_messages" | "new_mail" | "events_list" => Policy::Rows,
        "read_conversation" | "reply" | "forward" => Policy::Conversation,
        "read_message" | "list_message_links" | "list_attachments" | "read_attachment" | "save_attachments" | "save_message_eml" | "snooze_conversation" | "unsnooze_conversation" | "mute_conversation"
        | "set_follow_up" | "cancel_follow_up" | "unsubscribe" => Policy::Keyed,
        "account_state" | "list_identities" | "sync_account" => Policy::Account,
        "update_conversations" => Policy::Update,
        "write_draft" | "send_email" => Policy::Write,
        "send_draft" | "send_later" | "attach_bytes" | "discard_draft" | "read_draft" | "remove_attachment" => Policy::OwnDraft,
        "undo" | "undo_send" | "reschedule_send" | "cancel_scheduled_send" | "send_status" => Policy::OwnOperation,
        // Nothing of the mail: read-only status/setup views, removing own older hooks, and narrowing own scope.
        "get_agent_scope" | "set_agent_scope" | "list_agents" | "list_hooks" | "hook_runs" | "remove_hook" | "list_actions"
        | "list_themes" | "opencode_status" | "get_system_settings" | "current_mailbox" | "sign_in_status"
        | "get_keybindings" | "list_macs" | "get_mac_reach" | "get_remote_access" | "list_devices" | "list_nearby_servers" => Policy::Open,
        // Read-only Settings choices without mail-specific data stay open; writes and mail-scoped
        // preferences (splits, signatures, snippets, pinned labels) are denied for limited clients.
        _ => match catalog::commands().iter().find(|spec| spec.name == name).map(|spec| &spec.action) {
            Some(Action::Preference { write: false, key, .. })
                if !matches!(*key, "splits" | "signatures" | "snippets" | "pinned_labels") =>
            {
                Policy::Open
            }
            _ => Policy::Denied,
        },
    }
}

/// What each limited client wrote and did here since the service started: its drafts and its
/// operations, the only ones it may send, change or take back.
#[derive(Default)]
pub(crate) struct Owned {
    inner: Mutex<HashMap<String, Own>>,
}

#[derive(Default)]
struct Own {
    drafts: VecDeque<String>,
    operations: VecDeque<i64>,
}

impl Owned {
    fn with<T>(&self, client: &str, change: impl FnOnce(&mut Own) -> T) -> T {
        let mut all = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        change(all.entry(client.to_owned()).or_default())
    }

    fn draft(&self, client: &str, id: &str) {
        self.with(client, |own| {
            if !own.drafts.iter().any(|had| had == id) {
                own.drafts.push_back(id.to_owned());
                while own.drafts.len() > OWNED {
                    own.drafts.pop_front();
                }
            }
        });
    }

    fn operation(&self, client: &str, operation: i64) {
        self.with(client, |own| {
            if !own.operations.contains(&operation) {
                own.operations.push_back(operation);
                while own.operations.len() > OWNED {
                    own.operations.pop_front();
                }
            }
        });
    }

    fn has_draft(&self, client: &str, id: &str) -> bool {
        self.with(client, |own| own.drafts.iter().any(|had| had == id))
    }

    fn has_operation(&self, client: &str, operation: i64) -> bool {
        self.with(client, |own| own.operations.contains(&operation))
    }
}

/// One call's view of a scope.
pub(crate) struct Guard<'a> {
    served: &'a Served,
    agents: &'a Agents,
    scope: &'a Scope,
}

impl<'a> Guard<'a> {
    pub(crate) fn new(served: &'a Served, agents: &'a Agents, scope: &'a Scope) -> Guard<'a> {
        Guard { served, agents, scope }
    }

    /// For each conversation, whether the client may see it. Err is the refusal when that can't be
    /// worked out: nothing is answered then.
    pub(crate) async fn visible(&self, keys: &[Key]) -> Result<Vec<bool>, Value> {
        let unsure = || refusal("Aplos Mail couldn't apply this agent's limits just now, so nothing was answered. Try again.");
        let mut seen: Vec<bool> = keys.iter().map(|key| self.scope.allows_account(&key.account)).collect();
        if self.scope.is_open() || !seen.contains(&true) {
            return Ok(seen);
        }
        let candidates = |seen: &[bool]| keys.iter().zip(seen).filter(|(_, on)| **on).map(|(key, _)| key.clone()).collect::<Vec<_>>();
        if self.scope.allowed_splits.is_some() {
            // A tab whose search means to leave a word out has that mail all the same: it lets the client
            // see none.
            let saved = self.agents.preferences.splits().await.map_err(|_| unsure())?.into_iter().filter(|s| inbox_core::search_text::left_out_words(&s.query).is_empty()).collect();
            let members = match ask(self.served, Command::InboxSplits { mailbox: "@inboxes".into(), saved, read: SplitRead::Members(candidates(&seen)) }).await {
                Ok(Answer::SplitMembers(members)) => members,
                Ok(_) | Err(_) => return Err(unsure()),
            };
            for (key, on) in keys.iter().zip(seen.iter_mut()).filter(|(_, on)| **on) {
                // A conversation outside the inbox is in no split, and so not in an allowed one.
                *on = members.iter().find(|member| &member.key == key).is_some_and(|member| self.scope.allows_split(Some(&member.split), &member.saved));
            }
        }
        if !self.scope.blocked_senders.is_empty() && seen.contains(&true) {
            let senders = self.senders(&candidates(&seen)).await.ok_or_else(unsure)?;
            for (key, on) in keys.iter().zip(seen.iter_mut()).filter(|(_, on)| **on) {
                // A conversation whose senders can't be read is kept back.
                *on = senders.get(&(key.account.clone(), key.id.clone())).is_some_and(|addresses| !addresses.iter().any(|address| self.scope.blocks_sender(address)));
            }
        }
        if (!self.scope.blocked_senders.is_empty() || !self.scope.exclude_queries.is_empty()) && seen.contains(&true) {
            let excluded = self.excluded(&candidates(&seen)).await.ok_or_else(unsure)?;
            for (key, on) in keys.iter().zip(seen.iter_mut()).filter(|(_, on)| **on) {
                *on = !excluded.contains(&(key.account.clone(), key.id.clone()));
            }
        }
        Ok(seen)
    }

    /// Whether one conversation is the client's to see.
    async fn sees(&self, key: &Key) -> Result<bool, Value> {
        Ok(self.visible(std::slice::from_ref(key)).await?.first().copied().unwrap_or(false))
    }

    /// Each conversation's senders' addresses (its row's people), wherever it is filed; None when
    /// the engine couldn't say. One that is nowhere has no entry.
    async fn senders(&self, keys: &[Key]) -> Option<HashMap<(String, String), Vec<String>>> {
        let mut found: HashMap<(String, String), Vec<String>> = HashMap::new();
        for scope in ["@live", "@junk", "@trash"] {
            let missing: Vec<Key> = keys.iter().filter(|key| !found.contains_key(&(key.account.clone(), key.id.clone()))).cloned().collect();
            if missing.is_empty() {
                break;
            }
            for chunk in missing.chunks(500) {
                let rows = match ask(self.served, Command::Summaries { scope: scope.into(), keys: chunk.to_vec() }).await {
                    Ok(Answer::Summaries(rows)) => rows,
                    Ok(_) | Err(_) => return None,
                };
                for row in rows {
                    let mut addresses: Vec<String> = row.people.iter().filter(|person| person.sender).filter_map(|person| person.address.clone()).collect();
                    addresses.extend(row.facts.sender_address.clone());
                    found.insert((row.key.account.clone(), row.key.id.clone()), addresses);
                }
            }
        }
        Some(found)
    }

    /// Those of `keys` that an exclude query or a blocked sender's own search finds, wherever they are
    /// filed; None when that can't be worked out. Asked of these alone: a search's own list ends at
    /// 1,000, and what came after was shown.
    async fn excluded(&self, keys: &[Key]) -> Option<HashSet<(String, String)>> {
        let mut queries = self.scope.exclude_queries.clone();
        // A sender past the eight a row names is still found by the index.
        queries.extend(self.scope.blocked_senders.iter().map(|sender| format!("from:{}", sender.trim_start_matches('@'))));
        let mut found = HashSet::new();
        for query in queries {
            // A word to leave out is dropped, which hides more, not less. Of nothing else there'd be
            // nothing to search for.
            let words = inbox_core::search_text::tokens(&query);
            if !words.is_empty() && words.len() == inbox_core::search_text::left_out_words(&query).len() {
                return None;
            }
            for chunk in keys.chunks(500) {
                match ask(self.served, Command::FoundAmong { text: query.clone(), keys: chunk.to_vec() }).await {
                    Ok(Answer::FoundAmong(Some(some))) => found.extend(some.into_iter().map(|key| (key.account, key.id))),
                    Ok(_) | Err(_) => return None,
                }
            }
        }
        Some(found)
    }
}

/// Runs one tool for a client with a scope. `name` is a tool there is.
pub(crate) async fn call(served: &Served, agents: &Agents, caller: &Caller, name: &str, mut arguments: Value) -> Result<Value, CallError> {
    let scope = &caller.scope;
    let guard = Guard::new(served, agents, scope);
    let text = |arguments: &Value, key: &str| arguments.get(key).and_then(Value::as_str).map(str::to_owned);
    // An account named outright is an allowed one, whatever the tool.
    let account_ok = |arguments: &Value| text(arguments, "account").is_none_or(|account| scope.allows_account(&account));
    match policy(name) {
        Policy::Denied => Ok(limited(caller, name)),
        Policy::Open => tools::dispatch(served, agents, caller, name, arguments).await,
        Policy::Status => {
            let mut result = tools::dispatch(served, agents, caller, name, arguments).await?;
            rebuild(&mut result, |content| {
                retain(content, "accounts", |row| row["id"].as_str().is_some_and(|id| scope.allows_account(id)));
                // How much mail an account has says how much is kept back.
                for row in content.get_mut("accounts").and_then(Value::as_array_mut).into_iter().flatten() {
                    if let Some(row) = row.as_object_mut() {
                        row.remove("syncing");
                    }
                }
                content["you"]["scope"] = json!(scope);
                // The other Macs and OpenCode are this Mac's setup, not mail: they stay.
            });
            Ok(result)
        }
        Policy::Places => {
            if !account_ok(&arguments) {
                return Ok(none(caller));
            }
            let mut result = tools::dispatch(served, agents, caller, name, arguments).await?;
            rebuild(&mut result, |content| {
                retain(content, "accounts", |row| row["id"].as_str().is_some_and(|id| scope.allows_account(id)));
                retain(content, "mailboxes", |row| row.get("account").and_then(Value::as_str).is_none_or(|id| scope.allows_account(id)));
                if let Some(allowed) = &scope.allowed_splits {
                    retain(content, "splits", |row| row["id"].as_str().is_some_and(|id| allowed.iter().any(|split| split == id)));
                }
                // A count would say how much is kept back.
                for list in ["mailboxes", "splits"] {
                    for row in content.get_mut(list).and_then(Value::as_array_mut).into_iter().flatten() {
                        if let Some(row) = row.as_object_mut() {
                            for count in ["unread", "total", "more", "unread_more"] {
                                row.remove(count);
                            }
                        }
                    }
                }
                content["scoped"] = json!(true);
            });
            Ok(result)
        }
        Policy::Rows => {
            if !account_ok(&arguments) {
                return Ok(refusal(format!("That account isn't available to {}. Its access to mail is limited in Aplos Mail › Settings › More › AI tools that use your mail.", caller.name)));
            }
            // A provider search names every account it asked: a limited client searches here.
            if matches!(name, "search_mail" | "search_messages") {
                arguments["remote"] = json!(false);
            }
            let mut result = tools::dispatch(served, agents, caller, name, arguments).await?;
            if let Err(refused) = rows(&guard, name, &mut result).await {
                return Ok(refused);
            }
            Ok(result)
        }
        Policy::Conversation | Policy::Keyed => {
            let Some(id) = text(&arguments, "conversation") else {
                return Err(CallError::Invalid("conversation is required.".into()));
            };
            // The engine's own word for whose it is: never the caller's.
            let key = match ask(served, Command::Locate(id)).await {
                Ok(Answer::Located(key)) => key,
                Ok(_) | Err(Fault::Storage | Fault::Invalid) => return Ok(none(caller)),
                Err(fault) => return Ok(refusal(fault_words(&fault))),
            };
            if policy(name) == Policy::Keyed && text(&arguments, "account").as_deref() != Some(key.account.as_str()) {
                return Ok(none(caller));
            }
            match guard.sees(&key).await {
                Ok(true) => {}
                Ok(false) => return Ok(none(caller)),
                Err(refused) => return Ok(refused),
            }
            if policy(name) == Policy::Keyed
                && let Some(msg) = text(&arguments, "message")
            {
                match message_allowed(served, scope, &key, &msg).await {
                    Ok(true) => {}
                    Ok(false) => return Ok(none(caller)),
                    Err(refused) => return Ok(refused),
                }
            }
            let mut result = tools::dispatch(served, agents, caller, name, arguments).await?;
            // A blocked sender past the row's own names is still never read out.
            let content = &result["structuredContent"];
            let wrote = |message: &Value| message["from"]["address"].as_str().is_some_and(|address| scope.blocks_sender(address));
            if wrote(content) || content["messages"].as_array().is_some_and(|messages| messages.iter().any(wrote)) {
                return Ok(none(caller));
            }
            remember(agents, caller, &result);
            if name == "read_conversation" {
                rebuild(&mut result, |content| content["scoped"] = json!(true));
            }
            Ok(result)
        }
        Policy::Account => {
            if scope.allowed_accounts.is_some() && text(&arguments, "account").is_none() {
                return Ok(refusal(format!("Name one of the accounts {} may use (see list_mailboxes).", caller.name)));
            }
            if !account_ok(&arguments) {
                return Ok(refusal(format!("That account isn't available to {}. Its access to mail is limited in Aplos Mail › Settings › More › AI tools that use your mail.", caller.name)));
            }
            let mut result = tools::dispatch(served, agents, caller, name, arguments).await?;
            if name == "account_state" {
                // The account's setup, without its counts: they would say how much is kept back.
                rebuild(&mut result, |content| {
                    if let Some(account) = content.as_object_mut() {
                        account.remove("inventory");
                    }
                    for folder in content.get_mut("boxes").and_then(Value::as_array_mut).into_iter().flatten() {
                        if let Some(folder) = folder.as_object_mut() {
                            folder.remove("count");
                        }
                    }
                    content["scoped"] = json!(true);
                });
            }
            Ok(result)
        }
        Policy::Update => update(served, agents, caller, &guard, arguments).await,
        Policy::Write => {
            if arguments.get("reply_to").is_some_and(|value| !value.is_null()) {
                return Ok(refusal("With limited access, reply or forward by conversation id (the reply and forward tools), not by message id."));
            }
            if let Some(draft) = text(&arguments, "draft") {
                if !agents.owned.has_draft(&caller.row, &draft) {
                    return Ok(refusal(format!("No draft with that id is available to {}: with limited access it works on the drafts it wrote itself.", caller.name)));
                }
            } else if scope.allowed_accounts.is_some() && text(&arguments, "account").is_none() {
                return Ok(refusal(format!("Name the account to write in: one {} may use (see list_mailboxes).", caller.name)));
            }
            if !account_ok(&arguments) {
                return Ok(refusal(format!("That account isn't available to {}. Its access to mail is limited in Aplos Mail › Settings › More › AI tools that use your mail.", caller.name)));
            }
            let result = tools::dispatch(served, agents, caller, name, arguments).await?;
            remember(agents, caller, &result);
            Ok(result)
        }
        Policy::OwnDraft => {
            let Some(draft) = text(&arguments, "draft") else {
                return Err(CallError::Invalid("draft is required.".into()));
            };
            if !agents.owned.has_draft(&caller.row, &draft) {
                return Ok(refusal(format!("No draft with that id is available to {}: with limited access it works on the drafts it wrote itself.", caller.name)));
            }
            let result = tools::dispatch(served, agents, caller, name, arguments).await?;
            remember(agents, caller, &result);
            Ok(result)
        }
        Policy::OwnOperation => {
            let Some(operation) = arguments.get("operation").or_else(|| arguments.get("op")).and_then(Value::as_i64) else {
                return Err(CallError::Invalid("operation is required.".into()));
            };
            if !agents.owned.has_operation(&caller.row, operation) {
                return Ok(refusal(format!("No operation with that number is available to {}: with limited access it works on what it did itself.", caller.name)));
            }
            tools::dispatch(served, agents, caller, name, arguments).await
        }
    }
}

/// update_conversations for a limited client: explicit ids only, each located and held to the
/// scope before anything changes; the ones it may not see are answered as not found.
async fn update(served: &Served, agents: &Agents, caller: &Caller, guard: &Guard<'_>, mut arguments: Value) -> Result<Value, CallError> {
    if arguments.get("query").is_some() {
        return Ok(refusal("With limited access, pass explicit conversation ids (from list_conversations or search_mail) instead of a query. No mail was changed."));
    }
    let Some(ids) = arguments.get("conversations").and_then(Value::as_array).cloned() else {
        return Err(CallError::Invalid("conversations is required.".into()));
    };
    let ids: Vec<String> = ids.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect();
    if !(1..=200).contains(&ids.len()) {
        return Err(CallError::Invalid("Provide 1 to 200 nonempty conversation ids.".into()));
    }
    let mut keys = Vec::new();
    let mut hidden = Vec::new();
    for id in &ids {
        match ask(served, Command::Locate(id.clone())).await {
            Ok(Answer::Located(key)) => keys.push(key),
            Ok(_) | Err(Fault::Storage | Fault::Invalid) => hidden.push(id.clone()),
            Err(fault) => return Ok(refusal(fault_words(&fault))),
        }
    }
    let seen = match guard.visible(&keys).await {
        Ok(seen) => seen,
        Err(refused) => return Ok(refused),
    };
    let mut allowed = Vec::new();
    for (key, on) in keys.into_iter().zip(seen) {
        if on { allowed.push(key.id) } else { hidden.push(key.id) }
    }
    const WHY: &str = "No conversation with that id. Use an id from list_conversations or search_mail.";
    let failed: Vec<Value> = ids.iter().filter(|id| hidden.contains(id)).map(|id| json!({"id": id, "why": WHY})).collect();
    if allowed.is_empty() {
        return Ok(ok(json!({"count": 0, "undo_id": null, "failed": failed})));
    }
    // In the order they were given.
    let kept: Vec<&String> = ids.iter().filter(|id| allowed.contains(id)).collect();
    arguments["conversations"] = json!(kept);
    let mut result = tools::dispatch(served, agents, caller, "update_conversations", arguments).await?;
    remember(agents, caller, &result);
    if !failed.is_empty() {
        rebuild(&mut result, |content| {
            let mut all = content.get("failed").and_then(Value::as_array).cloned().unwrap_or_default();
            all.extend(failed);
            content["failed"] = json!(all);
        });
    }
    Ok(result)
}

/// Cuts a listing tool's rows to the ones the client may see, and takes out what counts them.
async fn rows(guard: &Guard<'_>, name: &str, result: &mut Value) -> Result<(), Value> {
    let list = match name {
        "list_conversations" | "search_mail" => "conversations",
        "search_messages" | "new_mail" => "messages",
        _ => "events",
    };
    let Some(items) = result["structuredContent"].get(list).and_then(Value::as_array).cloned() else {
        // A refusal, or an answer with no rows: nothing to cut.
        return Ok(());
    };
    let word = |row: &Value, key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
    // Each row's conversation: None for an event that names none (an account's sync trouble).
    let keys: Vec<Option<Key>> = items
        .iter()
        .map(|row| {
            let account = word(row, "account")?;
            let id = match name {
                "list_conversations" | "search_mail" => word(row, "id"),
                "search_messages" | "events_list" => word(row, "conversation_id"),
                _ => word(row, "conversation"),
            }?;
            Some(Key::new(account, id))
        })
        .collect();
    let asked: Vec<Key> = keys.iter().flatten().cloned().collect();
    let seen = guard.visible(&asked).await?;
    let mut seen = seen.into_iter();
    let mut kept = Vec::new();
    for (row, key) in items.into_iter().zip(&keys) {
        let on = match key {
            Some(_) => seen.next().unwrap_or(false),
            // Only an event may name no conversation; it is its account's alone.
            None => name == "events_list" && word(&row, "account").is_some_and(|account| guard.scope.allows_account(&account)) && guard.scope.allowed_splits.is_none(),
        };
        // The message's own sender, where the row says it.
        let blocked = [row["from"]["address"].as_str(), row["address"].as_str()].into_iter().flatten().any(|address| guard.scope.blocks_sender(address));
        if on && !blocked {
            kept.push(row);
        }
    }
    rebuild(result, |content| {
        content[list] = json!(kept);
        if let Some(content) = content.as_object_mut() {
            for count in ["total", "more", "indexing"] {
                content.remove(count);
            }
        }
        content["scoped"] = json!(true);
    });
    Ok(())
}

/// Keeps the rows of `content[list]` that `keep` says.
fn retain(content: &mut Value, list: &str, keep: impl Fn(&Value) -> bool) {
    if let Some(rows) = content.get_mut(list).and_then(Value::as_array_mut) {
        rows.retain(|row| keep(row));
    }
}

/// Changes a result's structured content and writes its text block again from it. A refusal (no
/// structured content) is left as it is.
fn rebuild(result: &mut Value, change: impl FnOnce(&mut Value)) {
    let Some(mut content) = result.get("structuredContent").cloned() else { return };
    change(&mut content);
    *result = ok(content);
}

/// Remembers the draft and the operations a result names as this client's own.
fn remember(agents: &Agents, caller: &Caller, result: &Value) {
    let content = &result["structuredContent"];
    if let Some(draft) = content["draft"].as_str() {
        agents.owned.draft(&caller.row, draft);
    }
    let named = [&content["operation"], &content["undo_id"], &content["answer"]["Submission"]["id"]];
    for operation in named.into_iter().filter_map(Value::as_i64) {
        agents.owned.operation(&caller.row, operation);
    }
    for row in content["done"].as_array().into_iter().flatten() {
        if let Some(operation) = row["operation"].as_i64() {
            agents.owned.operation(&caller.row, operation);
        }
    }
}

/// get_agent_scope and set_agent_scope.
pub(crate) fn definitions() -> Vec<Value> {
    let list = |description: &str| json!({"type": ["array", "null"], "maxItems": 64, "items": {"type": "string", "minLength": 1, "maxLength": 500}, "description": description});
    vec![
        json!({
            "name": "get_agent_scope",
            "title": "Read an agent's access",
            "description": "What mail an agent may see and change on this Mac: its allowed accounts and inbox splits, the senders and searches hidden from it, and whether it may send or change the setup. Leave client out for your own.",
            "inputSchema": {
                "type": "object",
                "properties": { "client": { "type": "string", "minLength": 1, "maxLength": 40, "description": "A client id from list_agents; your own when left out." } },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "set_agent_scope",
            "title": "Limit an agent's access",
            "description": "Limits what mail an agent may see and change. A field left out stays as it is. Through this tool access can only be narrowed (fewer accounts or splits, more hidden senders or searches): widening it is the person's, in Aplos Mail › Settings › More › AI tools that use your mail or with inboxctl agents scope at a terminal.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "client": { "type": "string", "minLength": 1, "maxLength": 40, "description": "A client id from list_agents." },
                    "allowed_accounts": list("Only these accounts' mail (account ids from list_mailboxes). null or [] is every account."),
                    "allowed_splits": list("Only conversations in these inbox splits: important, feed, other, or a saved split's id from split_counts. Mail outside the inbox is then hidden too. null or [] is all mail."),
                    "blocked_senders": list("Conversations with a message from one of these are hidden: an address, or @domain for every address there."),
                    "exclude_queries": list("Conversations any of these searches finds are hidden, in search_mail's syntax (subject:payroll, from:hr@example.com)."),
                    "confirm": { "type": "boolean", "const": true, "description": "Confirm changing what this agent may access." }
                },
                "required": ["client", "confirm"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
        }),
    ]
}

/// Runs one of this file's tools; None when `name` isn't one of them.
pub(crate) async fn tool(served: &Served, agents: &Agents, caller: &Caller, name: &str, arguments: &Value) -> Option<Result<Value, CallError>> {
    Some(match name {
        "get_agent_scope" => get(agents, caller, arguments),
        "set_agent_scope" => set(served, agents, caller, arguments).await,
        _ => return None,
    })
}

/// One client's access, as both tools answer it.
fn view(client: &super::clients::Client) -> Value {
    json!({
        "client": client.id,
        "name": client.name,
        "limited": !client.scope.is_open(),
        "summary": client.scope.summary(),
        "scope": {
            "allowed_accounts": client.scope.allowed_accounts,
            "allowed_splits": client.scope.allowed_splits,
            "blocked_senders": client.scope.blocked_senders,
            "exclude_queries": client.scope.exclude_queries,
        },
        "send": client.send,
        "manage": client.manage,
    })
}

fn get(agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    let id = match arguments.get("client") {
        None | Some(Value::Null) => caller.row.clone(),
        Some(Value::String(id)) => id.clone(),
        Some(_) => return Err(CallError::Invalid("client must be a string.".into())),
    };
    match agents.clients.list().into_iter().find(|client| client.id == id) {
        Some(client) => Ok(ok(view(&client))),
        None => Ok(refusal("No agent with that id has connected to this Mac. list_agents names the ones that have.")),
    }
}

async fn set(served: &Served, agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    if !agents.clients.allows(&caller.client, Tier::Manage) {
        return Ok(super::setup::denied(caller, Tier::Manage));
    }
    if arguments["confirm"] != true {
        return Ok(refusal("Set confirm to true to change what this agent may access. Nothing was changed."));
    }
    let Some(id) = arguments.get("client").and_then(Value::as_str) else {
        return Err(CallError::Invalid("client is required.".into()));
    };
    if !caller.scope.is_open() && id != caller.row {
        return Ok(refusal("A limited agent can only narrow its own access, not another agent's. Nothing was changed."));
    }
    let Some(client) = agents.clients.list().into_iter().find(|client| client.id == id) else {
        return Ok(refusal("No agent with that id has connected to this Mac. list_agents names the ones that have."));
    };
    let mut wanted = client.scope.clone();
    let list = |key: &str| -> Result<Option<Option<Vec<String>>>, CallError> {
        match arguments.get(key) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(Value::Array(items)) => items.iter().map(|item| item.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>().map(|items| Some(Some(items))).ok_or_else(|| CallError::Invalid(format!("{key} must be an array of strings."))),
            Some(_) => Err(CallError::Invalid(format!("{key} must be an array of strings, or null."))),
        }
    };
    if let Some(accounts) = list("allowed_accounts")? {
        wanted.allowed_accounts = accounts;
    }
    if let Some(splits) = list("allowed_splits")? {
        wanted.allowed_splits = splits;
    }
    if let Some(senders) = list("blocked_senders")? {
        wanted.blocked_senders = senders.unwrap_or_default();
    }
    if let Some(queries) = list("exclude_queries")? {
        wanted.exclude_queries = queries.unwrap_or_default();
    }
    let wanted = match wanted.normalized() {
        Ok(wanted) => wanted,
        Err(why) => return Err(CallError::Invalid(why)),
    };
    // No agent widens access, its own or another's: that is the person's alone.
    if !wanted.narrows(&client.scope) {
        return Ok(refusal("That would widen this agent's access. An agent can only narrow access; the person widens it in Aplos Mail › Settings › More › AI tools that use your mail, or with inboxctl agents scope at a terminal. Nothing was changed."));
    }
    if let Err(why) = known(served, agents, &wanted).await {
        return Ok(refusal(why));
    }
    match agents.clients.set_scope(id, wanted) {
        Some(client) => Ok(ok(view(&client))),
        None => Ok(refusal("The agent's access couldn't be saved on this Mac. Nothing was changed.")),
    }
}

/// Whether a scope names only accounts and splits there are: a mistyped id would hide everything.
pub(crate) async fn known(served: &Served, agents: &Agents, scope: &Scope) -> Result<(), String> {
    if let Some(accounts) = &scope.allowed_accounts {
        let page = match ask(served, Command::Directory).await {
            Ok(Answer::Directory(page)) => page,
            Ok(_) => return Err("Aplos Mail couldn't read the accounts.".to_owned()),
            Err(fault) => return Err(fault_words(&fault)),
        };
        if let Some(unknown) = accounts.iter().find(|id| !page.accounts.iter().any(|account| &account.info.id == *id)) {
            return Err(format!("No account with the id {unknown:?}. list_mailboxes names the accounts. Nothing was changed."));
        }
    }
    if let Some(splits) = &scope.allowed_splits {
        let saved = agents.preferences.splits().await.map_err(str::to_owned)?;
        if let Some(unknown) = splits.iter().find(|id| !inbox_core::hooks::SPLITS.contains(&id.as_str()) && !saved.iter().any(|split| &split.id == *id)) {
            return Err(format!("No inbox split with the id {unknown:?}: use important, feed, other, or a saved split's id from split_counts. Nothing was changed."));
        }
    }
    Ok(())
}

/// Whether a named message both belongs to `key` and is not from a blocked sender. Checked before
/// dispatching any keyed message tool (including `unsubscribe`, `save_message_eml`,
/// `save_attachments`, and `read_attachment`), so a blocked sender or a message from another
/// conversation can never be acted on or exported.
async fn message_allowed(served: &Served, scope: &Scope, key: &Key, id: &str) -> Result<bool, Value> {
    let mut cursor = None;
    loop {
        let page = tools::read_page(served, key, cursor.as_deref()).await?;
        if let Some(item) = page.messages.into_iter().find(|m| m.header.id == id) {
            return Ok(!sender_blocked(scope, item.header.from.address.as_deref()));
        }
        if page.earlier.is_none() || page.earlier == cursor {
            return Ok(false);
        }
        cursor = page.earlier;
    }
}

fn sender_blocked(scope: &Scope, address: Option<&str>) -> bool {
    address.is_some_and(|a| scope.blocks_sender(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_not_placed_is_denied() {
        assert_eq!(policy("run_command"), Policy::Denied);
        assert_eq!(policy("service"), Policy::Denied);
        assert_eq!(policy("a_tool_added_later"), Policy::Denied);
        assert_eq!(policy("list_drafts"), Policy::Denied);
        assert_eq!(policy("current_view"), Policy::Denied);
        assert_eq!(policy("latest_sign_in"), Policy::Denied);
        assert_eq!(policy("list_accounts"), Policy::Denied);
        assert_eq!(policy("dry_run_rule"), Policy::Denied);
        assert_eq!(policy("browse_files"), Policy::Denied);
        for name in [
            "attach_file", "upsert_hook", "test_hook", "set_hooks", "set_actions", "list_views",
            "set_keybindings", "install_theme", "reset_appearance", "set_open_at_login",
            "request_default_mail_app", "open_mailbox", "open_split",
            "set_splits", "get_splits", "set_signatures", "get_signatures", "set_snippets", "get_snippets",
            "set_pinned_labels", "get_pinned_labels",
        ] {
            assert_eq!(policy(name), Policy::Denied, "{name}");
        }
        assert_eq!(policy("remove_hook"), Policy::Open);
        assert_eq!(policy("set_agent_scope"), Policy::Open);
    }

    #[test]
    fn the_tools_the_brief_names_are_each_held() {
        for name in ["list_conversations", "search_mail", "search_messages", "events_list", "new_mail"] {
            assert_eq!(policy(name), Policy::Rows, "{name}");
        }
        assert_eq!(policy("read_conversation"), Policy::Conversation);
        assert_eq!(policy("read_message"), Policy::Keyed);
        assert_eq!(policy("update_conversations"), Policy::Update);
    }

    #[test]
    fn every_tool_there_is_has_a_policy_and_settings_stay_open() {
        // Every listed tool resolves; the Settings choices are open, and nothing that reads mail is.
        let names: Vec<String> = tools::list().iter().filter_map(|tool| tool["name"].as_str().map(str::to_owned)).collect();
        assert!(names.len() > 100);
        for name in &names {
            let held = policy(name);
            if name.starts_with("get_")
                && name != "get_agent_scope"
                && !matches!(
                    name.as_str(),
                    "get_system_settings"
                        | "get_mac_reach"
                        | "get_remote_access"
                        | "get_splits"
                        | "get_signatures"
                        | "get_snippets"
                        | "get_pinned_labels"
                )
            {
                assert_eq!(held, Policy::Open, "{name}");
            }
        }
        // Each name placed by hand is a tool there is: a rename can't leave a stale entry open.
        for name in [
            "status", "list_mailboxes", "split_counts", "list_conversations", "search_mail", "search_messages", "new_mail", "events_list", "read_conversation", "reply", "forward", "read_message", "list_message_links",
            "list_attachments", "read_attachment", "save_attachments", "save_message_eml", "snooze_conversation", "unsnooze_conversation", "mute_conversation", "set_follow_up", "cancel_follow_up", "unsubscribe",
            "account_state", "list_identities", "sync_account", "update_conversations", "write_draft", "send_email", "send_draft", "send_later", "attach_bytes", "discard_draft", "read_draft",
            "remove_attachment", "undo", "undo_send", "reschedule_send", "cancel_scheduled_send", "send_status", "get_agent_scope", "set_agent_scope", "list_agents", "list_hooks", "hook_runs", "remove_hook",
            "list_actions", "list_themes", "opencode_status", "get_system_settings", "current_mailbox",
            "sign_in_status", "get_keybindings", "list_macs", "get_mac_reach", "get_remote_access", "list_devices", "list_nearby_servers",
        ] {
            assert!(names.iter().any(|known| known == name), "{name} is placed but isn't a tool");
            assert_ne!(policy(name), Policy::Denied, "{name}");
        }
    }

    #[test]
    fn the_prompts_settings_copies_name_only_tools_there_are() {
        let names: Vec<String> = tools::list().iter().filter_map(|tool| tool["name"].as_str().map(str::to_owned)).collect();
        for prompt in inbox_core::agent_prompts::PROMPTS {
            for tool in prompt.tools {
                assert!(names.iter().any(|known| known == tool), "the {} prompt names {tool}, which isn't a tool", prompt.id);
            }
        }
    }

    #[test]
    fn what_a_client_did_is_its_own_alone() {
        let owned = Owned::default();
        owned.draft("a", "d1");
        owned.operation("a", 7);
        assert!(owned.has_draft("a", "d1") && owned.has_operation("a", 7));
        assert!(!owned.has_draft("b", "d1") && !owned.has_operation("b", 7));
        assert!(!owned.has_draft("a", "d2") && !owned.has_operation("a", 8));
    }

    #[test]
    fn a_result_is_rebuilt_with_its_text() {
        let mut result = ok(json!({"conversations": [{"id": "1"}, {"id": "2"}], "total": 2}));
        rebuild(&mut result, |content| {
            retain(content, "conversations", |row| row["id"] == "2");
            if let Some(content) = content.as_object_mut() {
                content.remove("total");
            }
        });
        assert_eq!(result["structuredContent"], json!({"conversations": [{"id": "2"}]}));
        assert_eq!(result["content"][0]["text"], json!(r#"{"conversations":[{"id":"2"}]}"#));
        let mut refused = refusal("no");
        rebuild(&mut refused, |content| content["x"] = json!(1));
        assert_eq!(refused["isError"], json!(true));
        assert!(refused.get("structuredContent").is_none());
    }

    #[test]
    fn sender_blocked_matches_exact_and_domain_rules() {
        let scope = Scope {
            blocked_senders: vec!["secret@blocked.example".into(), "@private.test".into()],
            ..Scope::default()
        };
        assert!(sender_blocked(&scope, Some("secret@blocked.example")));
        assert!(sender_blocked(&scope, Some("alice@private.test")));
        assert!(!sender_blocked(&scope, Some("visible@allowed.example")));
        assert!(!sender_blocked(&scope, None));
    }
}