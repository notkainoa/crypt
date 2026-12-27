//! The tools that change mail: actions on conversations and their undo, drafts, and sending (only
//! for a client the person allowed). Each goes through the engine's own command, as the app's do.

use inbox_api::{Answer, Command, ComposeMode, Draft, DraftFields, DraftServer, Fault, MailAction, MailBatchOutcome, Outgoing};
use serde_json::{Map, Value, json};

use super::{Agents, Tier, ask};
use super::tools::{CallError, Caller, fault_words, iso, ok, refusal};
use crate::http::Served;

/// The changing tools' definitions, in order.
pub(crate) fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "update_conversations",
            "title": "Change conversations",
            "description": "Changes conversations: mark them done, put them back in the inbox, mark them read or unread, star or unstar them, trash them, mark them as spam or not, add or remove a label, or move them. For “here” or “get me to zero”, read current_view and list that mailbox and split first. Pass either 1–200 explicit ids or a local search query (up to 500 matches, optionally scoped). Query updates skip any conversation that got a newer unread reply since the search; passing conversation ids alone does not check for newer replies. Query previews have count and up to ten rows; limit caps both preview count and application. One undo_id takes back the entire batch; count is the number changed (zero means no undo).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversations": {
                        "type": "array",
                        "items": {"type": "string", "minLength": 1},
                        "minItems": 1,
                        "maxItems": 200,
                        "description": "Conversation ids from list_conversations or search_mail; 1 to 200."
                    },
                    "query": {"type":"string","minLength":1,"maxLength":500,"description":"A local search_mail query. All selectors are resolved before any mail changes. Words can't be left out with a minus: such a query changes nothing."},
                    "split": {"type":"string","minLength":1,"description":"Optional inbox split id, with query."},
                    "account": {"type":"string","minLength":1,"description":"Scope query to one account instead of mailbox."},
                    "mailbox": {"type":"string","minLength":1,"description":"Scope query to one mailbox instead of account."},
                    "limit": {"type":"integer","minimum":1,"maximum":500,"default":500,"description":"Maximum query matches selected."},
                    "dry_run": {"type":"boolean","default":false,"description":"Count and preview the selection without changing mail."},
                    "action": {
                        "type": "string",
                        "enum": ["done", "inbox", "read", "unread", "star", "unstar", "pin", "unpin", "trash", "spam", "not_spam", "untrash", "add_label", "remove_label", "move"],
                        "description": "What to do with every one of them."
                    },
                    "label": {
                        "type": "string",
                        "minLength": 1,
                        "description": "A mailbox id from list_mailboxes; used by add_label, remove_label and move."
                    }
                },
                "required": ["action"],
                "oneOf": [{"required":["conversations"]},{"required":["query"]}],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false}
        }),
        json!({
            "name": "undo",
            "title": "Undo a change",
            "description": "Takes back one change, by the operation number that update_conversations answered.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "operation": {"type": "integer", "description": "The operation to take back."}
                },
                "required": ["operation"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false}
        }),
        json!({
            "name": "write_draft",
            "title": "Write a draft",
            "description": "Writes a draft: a new message, or a reply, reply all or forward to one message. It appears in Drafts in Aplos Mail, where the person can read and send it; send_draft sends it when the person allowed sending for this agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": {"type": "array", "items": {"type": "string"}, "maxItems": 100, "description": "The To addresses."},
                    "cc": {"type": "array", "items": {"type": "string"}, "maxItems": 100, "description": "The Cc addresses."},
                    "bcc": {"type": "array", "items": {"type": "string"}, "maxItems": 100, "description": "The Bcc addresses."},
                    "subject": {"type": "string", "maxLength": 2048, "description": "The subject line."},
                    "body": {"type": "string", "maxLength": 200000, "description": "The words of the message, as plain text. A reply's quoted original is added by Aplos Mail."},
                    "reply_to": {"type": "string", "minLength": 1, "description": "A message id from read_conversation to reply to, reply all to or forward."},
                    "mode": {"type": "string", "enum": ["reply", "reply_all", "forward"], "description": "Only with reply_to; reply by default."},
                    "account": {"type": "string", "minLength": 1, "description": "The account to write in; by default the reply's own account, else an account that can send."},
                    "from": {"type": "string", "minLength": 1, "description": "An address of that account to write from."},
                    "draft": {"type": "string", "minLength": 1, "description": "An existing draft id, with revision, to change instead of writing a new one."},
                    "revision": {"type": "integer", "minimum": 1, "description": "The draft's revision, with draft."}
                },
                "required": ["body"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false}
        }),
        json!({
            "name": "send_draft",
            "title": "Send a draft",
            "description": "Sends a draft. The message is held for about ten seconds before it goes, during which undo_send takes it back; it only works when the person allowed sending for this agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "draft": {"type": "string", "minLength": 1, "description": "The draft's id."},
                    "revision": {"type": "integer", "minimum": 1, "description": "The draft's revision."}
                },
                "required": ["draft", "revision"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}
        }),
        json!({
            "name": "undo_send",
            "title": "Take back a send",
            "description": "Takes back a send during its hold, and the message becomes a draft again; only during the hold.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "operation": {"type": "integer", "description": "The operation send_draft answered."}
                },
                "required": ["operation"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false}
        }),
    ]
}

/// Runs one of the changing tools; None when `name` isn't one of them.
pub(crate) async fn call(served: &Served, agents: &Agents, caller: &Caller, name: &str, arguments: &Value) -> Option<Result<Value, CallError>> {
    Some(match name {
        "update_conversations" => update_conversations(served, agents, arguments).await,
        "undo" => undo(served, arguments).await,
        "write_draft" => write_draft(served, arguments).await,
        "send_draft" => send_draft(served, agents, caller, arguments).await,
        "undo_send" => undo_send(served, arguments).await,
        _ => return None,
    })
}

/// Resolve the entire selection before enqueueing: removing results while paging
/// an inbox or a saved split would otherwise skip conversations.
async fn update_conversations(served: &Served, agents: &Agents, arguments: &Value) -> Result<Value, CallError> {
    let args = object(arguments)?;
    let name = text(args, "action")?.ok_or_else(|| CallError::Invalid("action is needed.".into()))?;
    let label = text(args, "label")?;
    let pin_action = match name {
        "pin" => Some(true),
        "unpin" => Some(false),
        _ => None,
    };
    // What every conversation gets; None for "inbox", which is each account's own inbox.
    let same = match name {
        "done" => Some(MailAction::Archive),
        "inbox" | "untrash" | "pin" | "unpin" => None,
        "read" => Some(MailAction::Read(true)),
        "unread" => Some(MailAction::Read(false)),
        "star" => Some(MailAction::Star(true)),
        "unstar" => Some(MailAction::Star(false)),
        "trash" => Some(MailAction::Trash),
        "spam" => Some(MailAction::Spam(true)),
        "not_spam" => Some(MailAction::Spam(false)),
        "add_label" | "remove_label" | "move" => {
            let label = label.ok_or_else(|| CallError::Invalid(format!("label is needed for {name}.")))?;
            Some(match name {
                "add_label" => MailAction::Label { collection: label.to_owned(), apply: true },
                "remove_label" => MailAction::Label { collection: label.to_owned(), apply: false },
                _ => MailAction::Move { collection: label.to_owned() },
            })
        }
        _ => return Err(CallError::Invalid("action must be done, inbox, read, unread, star, unstar, pin, unpin, trash, spam, not_spam, untrash, add_label, remove_label or move.".into())),
    };
    let query = text(args, "query")?;
    if query.is_some() == args.contains_key("conversations") {
        return Err(CallError::Invalid("Specify either conversations or query.".into()));
    }
    let dry_run = super::tools::flag(arguments, "dry_run")?;
    // A word that was to be left out isn't, neither here nor in a tab's own search: what's found has the
    // mail that was to be spared.
    if let Some(query) = &query {
        let named = text(args, "split")?;
        let lost = super::tools::lost_words(agents, query, named.as_deref()).await;
        if !lost.is_empty() {
            return Ok(refusal(format!("Aplos Mail can't leave words out of a search yet, so {} would be found too. No mail was changed. Search without it and pass the ids you mean as conversations.", lost.join(", "))));
        }
    }
    let (conversations, seen) = if query.is_some() {
        let limit = super::tools::number(arguments, "limit", 1, 500, 500)?;
        let mut search_args = json!({"query":query, "remote":false});
        for key in ["account", "mailbox", "split"] {
            if let Some(value) = args.get(key) {
                if value.as_str().is_none_or(|s| s.trim().is_empty()) {
                    return Err(CallError::Invalid(format!("{key} must be a nonempty string.")));
                }
                search_args[key] = value.clone();
            }
        }
        let mut ids = Vec::new();
        let mut seen = Vec::new();
        let stays = matches!(same, Some(MailAction::Read(_) | MailAction::Star(_)));
        loop {
            search_args["limit"] = json!(if dry_run { limit.min(10) } else { (limit - ids.len()).min(200) });
            let (result, page_seen) = super::tools::search_seen(served, agents, &search_args, stays).await?;
            let page = &result["structuredContent"];
            let Some(rows) = page["conversations"].as_array() else { return Ok(result); };
            if page["rejected"].as_array().is_some_and(|r| !r.is_empty()) {
                let what = page["rejected"].as_array().into_iter().flatten().filter_map(|r| r["token"].as_str()).collect::<Vec<_>>().join(", ");
                return Ok(refusal(format!("The query has a filter that can't be used ({what}). No mail was changed.")));
            }
            if dry_run {
                let preview = rows.iter().map(|row| json!({
                    "id":row["id"], "from":row.get("address").unwrap_or(&row["from"]),
                    "subject":row["subject"], "date":row["date"]
                })).collect::<Vec<_>>();
                let count = page["total"].as_u64().unwrap_or(0).min(limit as u64);
                return Ok(ok(json!({"count":count,"preview":preview})));
            }
            for row in rows {
                let id = row["id"].as_str().ok_or_else(|| CallError::Invalid("Missing conversation id.".into()))?;
                ids.push(id.to_owned());
            }
            seen.extend(page_seen);
            if ids.len() >= limit || page["next"].is_null() { break; }
            search_args["cursor"] = page["next"].clone();
        }
        (ids, seen)
    } else {
        if ["split","account","mailbox","limit"].iter().any(|k| args.contains_key(*k)) {
            return Err(CallError::Invalid("split, account, mailbox and limit select a query.".into()));
        }
        let ids = texts(args, "conversations")?.unwrap_or_default();
        if !(1..=200).contains(&ids.len()) || ids.iter().any(|id| id.trim().is_empty()) {
            return Err(CallError::Invalid("Provide 1 to 200 nonempty conversation ids.".into()));
        }
        (ids, Vec::new())
    };
    if conversations.is_empty() { return Ok(ok(json!({"count":0,"undo_id":null}))); }
    // The list the action is taken from: where those conversations were shown.
    let scope = match name {
        "done" => "@inboxes",
        "not_spam" => "@junk",
        "untrash" => "@trash",
        _ => "@live",
    };
    if let Some(pin_on) = pin_action {
        let preview = match ask(
            served,
            Command::SubmitMailBatch {
                preview: true,
                scope: "@live".to_owned(),
                conversations: conversations.clone(),
                action: None,
                seen: vec![],
            },
        )
        .await
        {
            Ok(Answer::MailBatchPreview { count, rows }) => (count, rows),
            Ok(_) => return Ok(refusal(fault_words(&Fault::Invalid))),
            Err(fault) => return Ok(refusal(fault_words(&fault))),
        };
        if dry_run {
            let items = preview.1.iter().map(|s| json!({
                "id": s.key.id,
                "from": s.facts.sender_address.as_ref().unwrap_or(&s.facts.sender),
                "subject": s.facts.subject,
                "date": iso(s.facts.date)
            })).collect::<Vec<_>>();
            return Ok(ok(json!({"count": preview.0, "preview": items})));
        }
        let keys: Vec<inbox_api::Key> = preview.1.iter().map(|s| s.key.clone()).collect();
        if keys.is_empty() {
            return Ok(ok(json!({"count": 0, "undo_id": null})));
        }
        return match ask(served, Command::Pin { keys: keys.clone(), on: pin_on }).await {
            Ok(Answer::Action(op)) => {
                let done: Vec<Value> = keys.iter().map(|k| json!({"id": k.id, "operation": op})).collect();
                Ok(ok(json!({"count": done.len(), "undo_id": op, "done": done})))
            }
            Ok(Answer::NoChange) => Ok(ok(json!({"count": 0, "undo_id": null}))),
            Ok(_) => Ok(refusal(fault_words(&Fault::Invalid))),
            Err(fault) => Ok(refusal(fault_words(&fault))),
        };
    }
    // One durable transaction for the whole batch (one projection publish, one change notice),
    // including the durable undo bundle across accounts.
    let outcomes = match ask(
        served,
        Command::SubmitMailBatch {
            preview: dry_run,
            scope: scope.to_owned(),
            conversations: conversations.clone(),
            action: same,
            seen,
        },
    )
    .await
    {
        Ok(Answer::MailBatchPreview {count,rows}) => {
            let preview = rows.iter().map(|s| json!({
                "id":s.key.id, "from":s.facts.sender_address.as_ref().unwrap_or(&s.facts.sender),
                "subject":s.facts.subject, "date":iso(s.facts.date)
            })).collect::<Vec<_>>();
            return Ok(ok(json!({"count":count,"preview":preview})));
        }
        Ok(Answer::MailBatch(outcomes)) => outcomes,
        Ok(_) => return Ok(refusal(fault_words(&Fault::Invalid))),
        Err(fault) => return Ok(refusal(fault_words(&fault))),
    };
    let mut done = Vec::new();
    let mut unchanged = Vec::new();
    let mut failed = Vec::new();
    for (id, outcome) in conversations.iter().zip(outcomes) {
        match outcome {
            MailBatchOutcome::Done(operation) => done.push(json!({"id": id, "operation": operation})),
            MailBatchOutcome::Unchanged => unchanged.push(json!(id)),
            MailBatchOutcome::NotFound => failed.push(json!({"id": id, "why": "No conversation with that id. Use an id from list_conversations or search_mail."})),
            MailBatchOutcome::NoInbox => failed.push(json!({"id": id, "why": "Its account has no inbox."})),
            MailBatchOutcome::Failed(fault) => failed.push(json!({"id": id, "why": fault_words(&fault)})),
        }
    }
    let undo_id = done.first().map(|row| &row["operation"]);
    let mut answer = json!({"count":done.len(), "undo_id":undo_id});
    if query.is_none() { answer["done"] = json!(done); }
    if !unchanged.is_empty() {
        answer["unchanged"] = json!(unchanged);
    }
    if !failed.is_empty() {
        answer["failed"] = json!(failed);
    }
    Ok(ok(answer))
}

/// Takes back one change; its real outcome follows as mail receipts.
async fn undo(served: &Served, arguments: &Value) -> Result<Value, CallError> {
    let args = object(arguments)?;
    let operation = integer(args, "operation")?.ok_or_else(|| CallError::Invalid("operation is needed.".into()))?;
    match ask(served, Command::UndoMail(operation)).await {
        Ok(_) => Ok(ok(json!({"undone": operation}))),
        Err(fault) => Ok(refusal(fault_words(&fault))),
    }
}

/// Writes a draft, or changes the fields of one, and answers where Inbox keeps it.
pub(super) async fn write_draft(served: &Served, arguments: &Value) -> Result<Value, CallError> {
    let args = object(arguments)?;
    let body = text(args, "body")?.ok_or_else(|| CallError::Invalid("body is needed.".into()))?;
    if body.chars().count() > 200_000 {
        return Err(CallError::Invalid("body is at most 200,000 characters.".into()));
    }
    let (to, cc, bcc) = (texts(args, "to")?, texts(args, "cc")?, texts(args, "bcc")?);
    let subject = text(args, "subject")?;
    let reply_to = text(args, "reply_to")?;
    let mode = text(args, "mode")?;
    let account = text(args, "account")?;
    let from = text(args, "from")?;
    let existing = text(args, "draft")?;
    let revision = integer(args, "revision")?;
    if existing.is_some() && (reply_to.is_some() || mode.is_some()) {
        return Err(CallError::Invalid("reply_to and mode are only for a new draft, not with draft.".into()));
    }
    if mode.is_some() && reply_to.is_none() {
        return Err(CallError::Invalid("mode is only used with reply_to.".into()));
    }
    if existing.is_none() && revision.is_some() {
        return Err(CallError::Invalid("revision is only used with draft.".into()));
    }
    let compose = match (reply_to.is_some(), mode) {
        (false, _) => ComposeMode::New,
        (true, None | Some("reply")) => ComposeMode::Reply,
        (true, Some("reply_all")) => ComposeMode::ReplyAll,
        (true, Some("forward")) => ComposeMode::Forward,
        (true, Some(_)) => return Err(CallError::Invalid("mode must be reply, reply_all or forward.".into())),
    };
    let saved = match existing {
        Some(id) => {
            let Some(revision) = revision else {
                return Err(CallError::Invalid("revision is needed with draft.".into()));
            };
            let current = match ask(served, Command::GetDraft(id.to_owned())).await {
                Ok(Answer::Draft(draft)) => draft,
                // A draft that isn't there is a missing row, not a sick store.
                Ok(_) | Err(Fault::Storage | Fault::Invalid) => return Ok(refusal("No draft with that id. Use the draft write_draft answered.")),
                Err(fault) => return Ok(refusal(fault_words(&fault))),
            };
            if account.is_some_and(|account| account != current.account) {
                return Err(CallError::Invalid("account is not the draft's own account.".into()));
            }
            let fields = fields_to_save(&current, body, to, cc, bcc, subject);
            match ask(served, Command::SaveDraft { from: from.map(str::to_owned), id: id.to_owned(), revision, fields }).await {
                Ok(Answer::Draft(draft)) => draft,
                Ok(_) => return Ok(refusal(fault_words(&Fault::Invalid))),
                Err(fault) => return Ok(refusal(fault_words(&fault))),
            }
        }
        None => {
            let account = match account {
                Some(account) => account.to_owned(),
                None => {
                    let page = match ask(served, Command::Directory).await {
                        Ok(Answer::Directory(page)) => page,
                        Ok(_) => return Ok(refusal(fault_words(&Fault::Invalid))),
                        Err(fault) => return Ok(refusal(fault_words(&fault))),
                    };
                    let account = match (reply_to, from) {
                        (Some(parent), _) => page.accounts.iter().filter(|a| parent.strip_prefix(&a.info.id).is_some_and(|rest| rest.starts_with(':'))).max_by_key(|a| a.info.id.len()),
                        (None, Some(from)) => page.accounts.iter().find(|a| a.identities.iter().any(|i| i.address.eq_ignore_ascii_case(from))),
                        (None, None) => page.accounts.iter().find(|a| a.rights.can_send).or_else(|| page.accounts.first()),
                    };
                    let Some(account) = account else { return Ok(refusal("Specify the account to write this draft in.")); };
                    account.info.id.clone()
                }
            };
            let begun = match ask(served, Command::BeginDraft { from: from.map(str::to_owned), account, mode: compose, parent: reply_to.map(str::to_owned), id: None, went: false }).await {
                Ok(Answer::Draft(draft)) => draft,
                Ok(_) => return Ok(refusal(fault_words(&Fault::Invalid))),
                Err(fault) => return Ok(refusal(fault_words(&fault))),
            };
            let fields = fields_to_save(&begun, body, to, cc, bcc, subject);
            match ask(served, Command::SaveDraft { from: from.map(str::to_owned), id: begun.id, revision: begun.revision, fields }).await {
                Ok(Answer::Draft(draft)) => draft,
                Ok(_) => return Ok(refusal(fault_words(&Fault::Invalid))),
                Err(fault) => return Ok(refusal(fault_words(&fault))),
            }
        }
    };
    Ok(ok(json!({
        "draft": saved.id,
        "revision": saved.revision,
        "account": saved.account,
        "from": saved.from,
        "to": saved.fields.to,
        "subject": saved.fields.subject,
        "saved": server_word(&saved.server),
    })))
}

/// Sends a draft for a client the person allowed to send, through the engine's hold. Asked
/// once and never again: a send that fails may still have frozen the message.
async fn send_draft(served: &Served, agents: &Agents, caller: &Caller, arguments: &Value) -> Result<Value, CallError> {
    if !agents.clients.allows(&caller.client, Tier::Send) {
        return Ok(refusal(format!("Sending is off for {} on this Mac. The person can allow it in Aplos Mail › Settings › More › AI tools that use your mail. The draft is saved in Drafts.", caller.name)));
    }
    let args = object(arguments)?;
    let id = text(args, "draft")?.ok_or_else(|| CallError::Invalid("draft is needed.".into()))?;
    let revision = integer(args, "revision")?.ok_or_else(|| CallError::Invalid("revision is needed.".into()))?;
    match ask(served, Command::SendDraft { id: id.to_owned(), revision }).await {
        Ok(Answer::Submission(outgoing)) => Ok(ok(sent(&outgoing))),
        Ok(_) => Ok(refusal(fault_words(&Fault::Invalid))),
        // The draft isn't there (sent already, or discarded) or isn't at that revision: nothing was
        // sent by this call, and it isn't tried again.
        Err(Fault::Storage | Fault::Invalid) => Ok(refusal("No draft with that id is waiting to be sent: it was sent already or discarded. Nothing was sent.")),
        Err(Fault::Stale) => Ok(refusal("That draft changed since that revision. Nothing was sent; write_draft answers its current revision.")),
        Err(fault) => Ok(refusal(fault_words(&fault))),
    }
}

/// Takes a held send back, leaving its draft.
async fn undo_send(served: &Served, arguments: &Value) -> Result<Value, CallError> {
    let args = object(arguments)?;
    let operation = integer(args, "operation")?.ok_or_else(|| CallError::Invalid("operation is needed.".into()))?;
    match ask(served, Command::UndoSend(operation)).await {
        Ok(Answer::Draft(draft)) => Ok(ok(json!({"draft": draft.id, "undone": operation}))),
        Ok(_) => Ok(ok(json!({"undone": operation}))),
        Err(fault) => Ok(refusal(fault_words(&fault))),
    }
}

/// What a send's answer says: its operation, its state, and while it is held, when it goes.
pub(super) fn sent(outgoing: &Outgoing) -> Value {
    let held = outgoing.state == "held";
    let mut answer = json!({"operation": outgoing.id, "undo_id": outgoing.id, "state": outgoing.state});
    if held {
        answer["sends_at"] = json!(iso(outgoing.due_ms));
        answer["due_ms"] = json!(outgoing.due_ms);
    }
    if !outgoing.draft.fields.to.is_empty() {
        answer["to"] = json!(outgoing.draft.fields.to);
    }
    answer
}

/// The fields a save writes: the draft's own, what the caller gave in place of them, and the
/// body as the app saves it, the person's words then the quoted original.
fn fields_to_save(draft: &Draft, body: &str, to: Option<Vec<String>>, cc: Option<Vec<String>>, bcc: Option<Vec<String>>, subject: Option<&str>) -> DraftFields {
    let body = if draft.quote.is_empty() { body.to_owned() } else { format!("{body}\n\n{}", draft.quote) };
    DraftFields {
        to: to.unwrap_or_else(|| draft.fields.to.clone()),
        cc: cc.unwrap_or_else(|| draft.fields.cc.clone()),
        bcc: bcc.unwrap_or_else(|| draft.fields.bcc.clone()),
        subject: subject.map_or_else(|| draft.fields.subject.clone(), str::to_owned),
        body,
    }
}

/// Where a draft is saved, as one word.
fn server_word(server: &DraftServer) -> &'static str {
    match server {
        DraftServer::Local => "local",
        DraftServer::Pending => "pending",
        DraftServer::Saving => "saving",
        DraftServer::Saved { .. } => "saved",
        DraftServer::Waiting { .. } => "waiting",
        DraftServer::Off { .. } => "off",
        DraftServer::Conflict { .. } => "conflict",
        DraftServer::DeletedElsewhere => "deleted",
        DraftServer::SentElsewhere => "sent",
    }
}

/// The arguments object itself, or the sentence for arguments that aren't one.
fn object(arguments: &Value) -> Result<&Map<String, Value>, CallError> {
    match arguments {
        Value::Object(args) => Ok(args),
        _ => Err(CallError::Invalid("The arguments must be an object.".into())),
    }
}

/// A string argument; None when the caller left it out.
fn text<'a>(args: &'a Map<String, Value>, name: &str) -> Result<Option<&'a str>, CallError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(v)) => Ok(Some(v)),
        Some(_) => Err(CallError::Invalid(format!("{name} must be a string."))),
    }
}

/// A list of strings (addresses, or ids); None when the caller left it out.
fn texts(args: &Map<String, Value>, name: &str) -> Result<Option<Vec<String>>, CallError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items.iter().map(|v| v.as_str().map(str::to_owned).ok_or_else(|| CallError::Invalid(format!("{name} must be an array of strings.")))).collect::<Result<_, _>>().map(Some),
        Some(_) => Err(CallError::Invalid(format!("{name} must be an array of strings."))),
    }
}

/// A whole-number argument; None when the caller left it out.
fn integer(args: &Map<String, Value>, name: &str) -> Result<Option<i64>, CallError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().map(Some).ok_or_else(|| CallError::Invalid(format!("{name} must be a whole number."))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_source::{Actor, Change, ChangePage, Collection, Conversation, Discovery, Entry, Feature, Filing, PageEnd, Role, Support};
    use std::time::Duration;

    #[tokio::test]
    async fn query_seen_snapshot_preserves_milliseconds_and_came_meanwhile_sentence() {
        // Point 2: cameMeanwhile has its own clear sentence.
        let failure = inbox_source::ProviderFailure::local(
            inbox_source::FailureKind::InvalidRequest,
            "cameMeanwhile",
        );
        assert_eq!(
            failure.sentence(),
            "A new reply came in, so this conversation stayed."
        );
        assert!(
            fault_words(&Fault::Provider(failure)).contains("A new reply came in, so this conversation stayed.")
        );

        // Point 1: a Gmail-style timestamp with sub-second milliseconds (.750) must NOT be
        // truncated to whole seconds in the `seen` snapshot captured by `tools::search_seen`,
        // or an already-seen unread message is falsely flagged by `unseen_mail` once another
        // (read/sent) message bumps message_count, and Read(true) leaves already-seen mail unread.
        let dir = std::env::temp_dir().join(format!(
            "aplos-writes-ms-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let t_ms: i64 = 1_760_000_000_750;
        let msg = |key: &str, date_ms: i64, unread: bool, box_id: &str| {
            Change::Entry(Entry {
                key: key.into(),
                conversation: "c1".into(),
                author: Actor { name: "Ana".into(), endpoint: Some("ana@example.test".into()) },
                to: vec![Actor { name: "Me".into(), endpoint: Some("me@example.test".into()) }],
                cc: vec![],
                preview: "Hello".into(),
                date_ms,
                unread,
                starred: false,
                collections: vec![box_id.into()],
                parts: vec![],
                quoted: None,
                size_estimate: Some(100),
                invite: None,
            })
        };
        {
            let mut store = inbox_store::Store::create(&dir, None, true).unwrap();
            store.init_credentials().unwrap();
            store.init_google().unwrap();
            store.init_outbox().unwrap();
            store.init_submissions().unwrap();
            store.init_attachments().unwrap();
            store.init_search().unwrap();
            store.init_local_journal().unwrap();
            store.enable_projection(0).unwrap();
            let inbox = Collection { key: "a:inbox".into(), name: "Inbox".into(), role: Role::Inbox };
            let sent = Collection { key: "a:sent".into(), name: "Sent".into(), role: Role::Sent };
            let discovery = Discovery {
                account: "a".into(),
                name: "Mail".into(),
                source_kind: "google".into(),
                identity: Actor { name: "Me".into(), endpoint: Some("me@example.test".into()) },
                mark_hue: 0.4,
                filing: Filing::Labels,
                capabilities: vec![(Feature::Archive, Support::Native), (Feature::Read, Support::Native)],
                stream: "seed".into(),
                collections: vec![inbox.clone(), sent.clone()],
                label_colors: vec![],
            };
            store.register(&discovery).unwrap();
            store
                .ingest(
                    "a",
                    "seed",
                    ChangePage {
                        changes: vec![
                            Change::Collection(inbox),
                            Change::Collection(sent),
                            Change::Conversation(Conversation {
                                key: "c1".into(),
                                title: "Subsecond test".into(),
                                last_ms: t_ms,
                                category: "People".into(),
                                team: false,
                            }),
                            msg("e1", t_ms, true, "a:inbox"),
                        ],
                        end: PageEnd::Complete("1".into()),
                    },
                )
                .unwrap();
        }

        // Start a real in-process Served + Agents and call `tools::search_seen` (what
        // `update_conversations` uses for query-based batches).
        let handle = tokio::runtime::Handle::current();
        let place = crate::mesh::reach::Place::Lab(crate::mesh::reach::Lab { machine: "lab".into(), name: "Lab".into(), ..crate::mesh::reach::Lab::default() });
        let mesh = crate::mesh::Core::open(&dir, "lab", false, place, handle.clone()).await;
        let mut options = inbox_engine::Options::new(&dir);
        options.fixture = true;
        options.demo = false;
        options.automatic_sync = false;
        options.prefetch = false;
        let hub = crate::hub::Hub::start(options, handle.clone()).unwrap();
        let auth = std::sync::Arc::new(crate::auth::Auth::open(&dir).unwrap());
        let remote = crate::tunnel::Remote::new(handle, 1, dir.clone());
        let guard = std::sync::Arc::new(crate::guard::Guard::new(auth.clone(), "secret".to_owned(), 1, remote.status()).unwrap());
        let served = std::sync::Arc::new(Served {
            hub,
            auth,
            pairing: crate::pairing::Pairing::new(),
            remote,
            guard,
            mesh,
            streams: std::sync::Arc::default(),
            site: crate::web::Site::find(),
            push: crate::push::Push::open(&dir, true, None),
            images: None,
            pictures: inbox_store::image_cache::ImageDiskCache::open(&dir),
            port: 1,
            version: "lab".to_owned(),
            stop: tokio::sync::watch::channel(false).0,
        });
        for _ in 0..200 {
            if matches!(ask(&served, Command::Directory).await, Ok(Answer::Directory(_))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let agents = Agents {
            profile: dir.clone(),
            clients: crate::agents::clients::Clients::open(&dir),
            sessions: crate::agents::mcp::Sessions::default(),
            desktop: crate::agents::native_controls::Desktop::default(),
            preferences: crate::agents::desktop_preferences::Preferences::open(&dir),
            owned: crate::agents::scope::Owned::default(),
            hooks: crate::agents::hooks::Shared::open(&dir),
        };

        let (_, seen_list) = crate::agents::tools::search_seen(
            &served,
            &agents,
            &json!({"query": "Subsecond", "remote": false}),
            false,
        )
        .await
        .ok()
        .expect("search_seen");
        let seen = seen_list.into_iter().find(|s| s.key.id == "c1").expect("seen snapshot for c1");
        assert_eq!(seen.date_ms, t_ms, "seen snapshot must preserve exact millisecond timestamp");
        assert_eq!(seen.messages, Some(1));
        served.hub.stop(Duration::from_secs(5)).await;

        // Verify against Store: a read/sent message joining does NOT falsely flag e1 as unseen,
        // and when a newer unread reply e2 arrives, Read(true) marks e1 read and leaves e2 unread.
        let mut store = inbox_store::Store::open(&dir, true).unwrap();
        store
            .ingest(
                "a",
                "seed",
                ChangePage {
                    changes: vec![msg("e-sent", t_ms - 500, false, "a:sent")],
                    end: PageEnd::Complete("2".into()),
                },
            )
            .unwrap();
        let unseen = store.unseen_mail(&seen).unwrap();
        assert!(
            unseen.is_empty(),
            "already-seen unread message at sub-second ms must NOT be falsely flagged as unseen: {unseen:?}"
        );

        store
            .ingest(
                "a",
                "seed",
                ChangePage {
                    changes: vec![msg("e2", t_ms + 5_000, true, "a:inbox")],
                    end: PageEnd::Complete("3".into()),
                },
            )
            .unwrap();
        let mut seen_read = seen.clone();
        seen_read.stays = true;
        let targets = store
            .targets_seen("@inboxes", &MailAction::Read(true), "a", "c1", &[seen_read])
            .unwrap();
        assert_eq!(
            targets,
            Some(vec!["e1".to_owned()]),
            "Read(true) must mark seen e1 read and leave newer e2 unread"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

