//! Named, validated draft and send controls. Path arguments are local to the MCP service;
//! the raw engine commands that can open arbitrary host paths stay local-app-only.
use super::catalog::{Action, Spec, object};
use super::tools::{Caller, fault_words, locate, ok, read_page, refusal};
use super::{Agents, Tier, ask, writes};
use crate::http::Served;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use inbox_api::{Answer, AttachState, Command, Key};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tool {
    Attach,
    Discard,
    Send,
    Reply,
    Forward,
}

fn file_schema(draft: bool, path_only: bool) -> Value {
    let string = json!({"type":"string","minLength":1,"maxLength":255});
    let mut props = json!({
        "path":{"type":"string","minLength":1,"description":"Absolute path to a regular file on this computer; copied now, subject to the provider's send limit."},
        "name":string, "mime":string
    });
    if draft {
        props["draft"] = json!({"type":"string","minLength":1});
    }
    let mut schema = object(props, if draft { &["draft"] } else { &[] });
    if path_only {
        schema["required"] = json!(["draft", "path"]);
    } else {
        schema["properties"]["bytes"] =
            json!({"type":"string","minLength":1,"maxLength":2796204,"description":"Standard padded base64, at most 2 MiB decoded."});
        schema["oneOf"] = json!([{"required":["path"]},{"required":["bytes","name","mime"]}]);
    }
    schema
}

pub(super) fn commands() -> Vec<Spec> {
    let spec = |name, description, tier, schema, tool| Spec {
        group: "Mail",
        name,
        description,
        tier,
        schema,
        confirm: tool == Tool::Discard,
        action: Action::Compose(tool),
    };
    let id = json!({"type":"string","minLength":1});
    let addresses = json!({"type":"array","items":id,"maxItems":100});
    let to = json!({"type":"array","items":id,"minItems":1,"maxItems":100});
    let fields = json!({
        "from":id, "body":{"type":"string","maxLength":200000},
        "attachments":{"type":"array","maxItems":100,"items":file_schema(false,false)}
    });
    let mut new = fields.clone();
    new["account"] = id.clone();
    new["to"] = to.clone();
    new["cc"] = addresses.clone();
    new["bcc"] = addresses.clone();
    new["subject"] = json!({"type":"string","maxLength":2048});
    let mut reply = fields.clone();
    reply["conversation"] = id.clone();
    reply["reply_all"] = json!({"type":"boolean","default":false});
    let mut forward = fields;
    forward["conversation"] = id.clone();
    forward["to"] = to;
    forward["cc"] = addresses;
    vec![
        spec(
            "send_email",
            "Compose and queue a message in one call. Returns undo_id (use as undo_send.operation), state and sends_at for the ten-second hold.",
            Tier::Send,
            object(new, &["to", "subject", "body"]),
            Tool::Send,
        ),
        spec(
            "reply",
            "Reply to the latest message in a conversation, preserving its thread and quoted history. Set reply_all:true for all recipients. Returns undo_id, state and sends_at.",
            Tier::Send,
            object(reply, &["conversation", "body"]),
            Tool::Reply,
        ),
        spec(
            "forward",
            "Forward the latest message with its quoted history and original files. Returns undo_id, state and sends_at.",
            Tier::Send,
            object(forward, &["conversation", "to"]),
            Tool::Forward,
        ),
        spec(
            "attach_bytes",
            "Copy a file onto a draft: pass path (name and mime optional), or bytes (base64, at most 2 MiB), name and mime.",
            Tier::Organize,
            file_schema(true, false),
            Tool::Attach,
        ),
        spec(
            "attach_file",
            "Copy an absolute local file path onto a draft. The name and MIME type default to the file's.",
            Tier::Manage,
            file_schema(true, true),
            Tool::Attach,
        ),
        spec(
            "discard_draft",
            "Discard a draft with confirm:true. Pass revision to require an exact match; otherwise discard its current revision.",
            Tier::Organize,
            object(json!({"draft":id,"revision":{"type":"integer","minimum":1}}), &["draft"]),
            Tool::Discard,
        ),
    ]
}

/// Resolve symlinks before checking containment. Only ordinary user files and temporary
/// files, never the service profile, hidden configuration or OS application data.
pub(super) fn local_path(path: &str, profile: &Path, directory: bool) -> Result<PathBuf, Value> {
    let path = Path::new(path);
    if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(refusal("Use an absolute path without .. components."));
    }
    let roots = [std::env::home_dir(), Some(std::env::temp_dir()), {
        #[cfg(unix)]
        {
            Some(PathBuf::from("/tmp"))
        }
        #[cfg(not(unix))]
        {
            None
        }
    }];
    let resolved = if directory && !path.exists() {
        let ancestor = path
            .ancestors()
            .find(|p| p.exists())
            .ok_or_else(|| refusal("No existing parent directory."))?;
        let base = ancestor
            .canonicalize()
            .map_err(|_| refusal("Cannot resolve the parent directory."))?;
        base.join(path.strip_prefix(ancestor).map_err(|_| refusal("Invalid parent directory."))?)
    } else {
        path.canonicalize()
            .map_err(|_| refusal("The local path does not exist or cannot be read."))?
    };
    let allowed = roots.into_iter().flatten().filter_map(|root| root.canonicalize().ok()).any(|root| {
        resolved.strip_prefix(root).is_ok_and(|relative| {
            relative.components().all(|c| {
                let name = c.as_os_str().to_string_lossy().to_ascii_lowercase();
                !name.starts_with('.') && !matches!(name.as_str(), "library" | "appdata" | "secrets" | "credentials")
            })
        })
    });
    if !allowed || resolved.starts_with(profile.canonicalize().map_err(|_| refusal("Cannot resolve the Aplos Mail profile."))?) {
        return Err(refusal(
            "Choose a file or folder outside system, configuration and Aplos Mail profile directories.",
        ));
    }
    if directory {
        std::fs::create_dir_all(&resolved).map_err(|_| refusal("Cannot create the chosen directory."))?;
        if !resolved.is_dir() {
            return Err(refusal("The destination must be a directory."));
        }
    } else if !resolved.is_file() {
        return Err(refusal("The attachment must be a regular file."));
    }
    Ok(resolved)
}

pub(super) fn file_denied(caller: &Caller) -> Value {
    refusal(format!(
        "Attaching files from this computer is off for {}. Send the bytes instead (at most 2 MiB), or let this agent manage Aplos Mail in Settings.",
        caller.name
    ))
}

fn attachment(args: &Value, draft: &str, agents: &Agents, caller: &Caller) -> Result<Command, Value> {
    let name = args["name"].as_str();
    let mime = args["mime"].as_str().map(str::to_owned);
    if let Some(path) = args["path"].as_str() {
        if !agents.clients.allows(&caller.client, Tier::Manage) {
            return Err(file_denied(caller));
        }
        if !caller.scope.is_open() {
            return Err(refusal(format!(
                "Attaching files from this computer isn't available to {} while its access to mail is limited. Send the bytes instead (at most 2 MiB).",
                caller.name
            )));
        }
        if args.get("bytes").is_some() {
            return Err(refusal("Specify path or bytes, not both."));
        }
        let default = Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or("attachment");
        let path = local_path(path, &agents.profile, false)?;
        Ok(Command::AttachFile {
            draft: draft.into(),
            path,
            name: name.unwrap_or(default).into(),
            mime,
        })
    } else {
        let bytes = STANDARD
            .decode(args["bytes"].as_str().unwrap_or_default())
            .map_err(|_| refusal("Invalid base64 attachment."))?;
        if bytes.len() > 2 * 1024 * 1024 {
            return Err(refusal("For files over 2 MiB, pass path instead of bytes."));
        }
        Ok(Command::AttachBytes {
            draft: draft.into(),
            name: name.unwrap_or_default().into(),
            mime: mime.unwrap_or_default(),
            bytes,
            id: None,
        })
    }
}

async fn request(served: &Served, command: Command) -> Result<Answer, Value> {
    ask(served, command).await.map_err(|f| refusal(fault_words(&f)))
}

/// A provider draft can be newer than the last received message. Use the latest
/// non-draft, fetching its original text before constructing the quoted history.
async fn reply_parent(served: &Served, key: &Key) -> Result<String, Value> {
    let Answer::Directory(directory) = request(served, Command::Directory).await? else {
        return Err(refusal("Could not locate the account's Drafts folder."));
    };
    let drafts: Vec<_> = directory
        .boxes
        .iter()
        .filter(|b| b.account == key.account && b.role == "drafts")
        .map(|b| &b.id)
        .collect();
    let mut before = None;
    loop {
        let page = read_page(served, key, before.as_deref()).await?;
        if let Some(parent) = page
            .messages
            .iter()
            .rev()
            .find(|m| !m.header.mailboxes.iter().any(|b| drafts.contains(&b)))
        {
            let message = parent.header.id.clone();
            if parent.header.fetchable {
                request(
                    served,
                    Command::Hydrate {
                        key: key.clone(),
                        message: message.clone(),
                    },
                )
                .await?;
            }
            return Ok(message);
        }
        if page.earlier.is_none() || page.earlier == before {
            return Err(refusal("No message to reply to or forward."));
        }
        before = page.earlier;
    }
}

impl Tool {
    pub(super) async fn run(self, served: &Served, agents: &Agents, caller: &Caller, args: &Value) -> Result<Value, Value> {
        let id = args["draft"].as_str().unwrap_or_default();
        if self == Self::Discard {
            let revision = match args["revision"].as_i64() {
                Some(rev) => rev,
                None => match request(served, Command::GetDraft(id.into())).await? {
                    Answer::Draft(d) => d.revision,
                    _ => return Err(refusal("No such draft.")),
                },
            };
            let answer = request(served, Command::DiscardDraft { id: id.into(), revision }).await?;
            return Ok(super::setup::engine_answer(&answer));
        }
        if self == Self::Attach {
            let answer = request(served, attachment(args, id, agents, caller)?).await?;
            return Ok(super::setup::engine_answer(&answer));
        }

        // Validate all attachments (tier, scope, path, base64/size) before creating a draft so
        // a refused attachment never leaves a half-created draft behind.
        let mut prepared = Vec::new();
        for file in args["attachments"].as_array().into_iter().flatten() {
            prepared.push(attachment(file, "", agents, caller)?);
        }

        let mut compose = args.clone();
        if self != Self::Send {
            let key = locate(served, args["conversation"].as_str().unwrap_or_default()).await?;
            let parent = reply_parent(served, &key).await?;
            compose["account"] = json!(key.account);
            compose["reply_to"] = json!(parent);
            compose["mode"] = json!(if self == Self::Forward {
                "forward"
            } else if args["reply_all"] == true {
                "reply_all"
            } else {
                "reply"
            });
            if compose["body"].is_null() {
                compose["body"] = json!("");
            }
        }
        let saved = writes::write_draft(served, &compose)
            .await
            .map_err(|_| refusal("Invalid draft fields."))?;
        let Some(id) = saved["structuredContent"]["draft"].as_str() else {
            return Err(saved);
        };
        let mut revision = saved["structuredContent"]["revision"]
            .as_i64()
            .ok_or_else(|| refusal("No draft revision returned."))?;
        let finish = async {
            for mut cmd in prepared {
                match &mut cmd {
                    Command::AttachFile { draft, .. } | Command::AttachBytes { draft, .. } => *draft = id.into(),
                    _ => {}
                }
                let answer = request(served, cmd).await?;
                let Answer::Attached { draft, .. } = answer else {
                    return Err(refusal("Attachment was not copied."));
                };
                if draft.revision != revision + 1 {
                    return Err(refusal("The draft was edited while attaching files."));
                }
                revision = draft.revision;
            }
            // Forwarding automatically copies the original parts asynchronously. Never
            // queue a partial forward and never adopt edits made while waiting.
            if self == Self::Forward {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
                loop {
                    let Answer::Draft(d) = request(served, Command::GetDraft(id.into())).await? else {
                        return Err(refusal("Draft unavailable."));
                    };
                    if d.revision != revision {
                        return Err(refusal("The draft changed."));
                    }
                    if d.attachments.iter().all(|f| f.state == AttachState::Ready) {
                        break;
                    }
                    if d.attachments.iter().any(|f| matches!(f.state, AttachState::Failed { .. }))
                        || tokio::time::Instant::now() >= deadline
                    {
                        return Err(refusal("The forwarded files are not ready."));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
            if !agents.clients.allows(&caller.client, Tier::Send) {
                return Err(super::setup::denied(caller, Tier::Send));
            }
            match request(served, Command::SendDraft { id: id.into(), revision }).await? {
                Answer::Submission(outgoing) => Ok(ok(writes::sent(&outgoing))),
                _ => Err(refusal("No outgoing operation returned.")),
            }
        }
        .await;
        finish.map_err(|mut failure: Value| {
            if let Some(content) = failure["content"].as_array_mut() {
                content.push(
                    json!({"type":"text","text":format!("Draft {id}, revision {revision}. Check Drafts and Outgoing before retrying.")}),
                );
            }
            failure
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attach_file_requires_manage_tier_and_local_path_allows_temp_dir() {
        let cmds = commands();
        let attach_file = cmds.iter().find(|s| s.name == "attach_file").expect("attach_file");
        assert_eq!(attach_file.tier, Tier::Manage);

        let dir = std::env::temp_dir().join(format!("aplos-compose-test-{}", std::process::id()));
        let profile = dir.join("profile");
        let _ = std::fs::create_dir_all(&profile);
        let ok_file = dir.join("export.txt");
        let profile_file = profile.join("secret.txt");
        std::fs::write(&ok_file, b"ok").expect("write temp file");
        std::fs::write(&profile_file, b"secret").expect("write profile file");
        assert!(local_path(ok_file.to_str().unwrap(), &profile, false).is_ok());
        assert!(local_path(profile_file.to_str().unwrap(), &profile, false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_denied_names_attaching_and_bytes_alternative() {
        let caller = Caller {
            client: "agent".into(),
            row: "agent".into(),
            name: "Agent".into(),
            scope: inbox_core::scope::Scope::default(),
        };
        let msg = file_denied(&caller)["content"][0]["text"].as_str().unwrap_or_default().to_owned();
        assert!(msg.contains("Attaching files") && msg.contains("bytes"), "{msg}");
    }
}
