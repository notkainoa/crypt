//! Message-scoped reads and exports. IDs are passed to the engine verbatim. Exports
//! use a private directory by default; sender-supplied names never select a host path.
use std::path::PathBuf;

use inbox_api::{Answer, Command, Key, ReaderMessage, TextState};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde_json::{Value, json};

use super::catalog::{Action, Spec, object};
use super::tools::{cut, fault_words, message, ok, read_page, refusal};
use super::{Tier, ask};
use crate::http::Served;

#[derive(Clone, Copy)]
pub(super) enum MailTool {
    Read,
    Links,
    Attachments,
    Eml,
    Identities,
    Outgoing,
}

pub(super) fn commands() -> Vec<Spec> {
    let id = || json!({"type":"string","minLength":1,"maxLength":1024});
    let keys = || json!({"account":id(),"conversation":id(),"message":id()});
    let required = ["account", "conversation", "message"];
    let mut read = keys();
    read["include_html"] = json!({"type":"boolean","default":false});
    read["max_chars"] = json!({"type":"integer","minimum":1,"maximum":100000,"default":50000});
    let mut files = keys();
    files["directory"] = json!({"type":"string","minLength":1,"description":"An absolute local directory. Created if missing; existing files are never overwritten."});
    files["part"] = id();
    files["include_inline"] = json!({"type":"boolean","default":true});
    let spec = |name, description, tier, schema, tool| Spec {
        group: "Mail",
        name,
        description,
        tier,
        confirm: false,
        schema,
        action: Action::Message(tool),
    };
    vec![
        spec(
            "read_message",
            "Read one message without marking it read. Use account, conversation_id and message_id from search_messages, or a message id from read_conversation. draft: true marks the person's own draft, which was not sent. Returns plain text, recipients, stored Message-ID, Reply-To, List-Unsubscribe and Delivered-To, file part IDs (including inline files), and optionally HTML.",
            Tier::Read,
            object(read, &required),
            MailTool::Read,
        ),
        spec(
            "list_message_links",
            "List the distinct web and mail destinations in one message. Reads the HTML anchors, or plain text if there is no HTML; unwraps known redirectors locally without opening any URL. At most 200 destinations.",
            Tier::Read,
            object(keys(), &required),
            MailTool::Links,
        ),
        spec(
            "save_attachments",
            "Save a message’s files into directory, or a new private temporary folder on this computer. Returns absolute paths and individual failures. Pass part to save just one. Inline files are included unless include_inline is false.",
            Tier::Manage,
            object(files, &required),
            MailTool::Attachments,
        ),
        spec(
            "save_message_eml",
            "Export one original RFC 5322 message from its provider and return its absolute .eml path in a new private temporary folder.",
            Tier::Manage,
            object(keys(), &required),
            MailTool::Eml,
        ),
        spec(
            "list_identities",
            "List configured From addresses, their account IDs, and which addresses are verified and default. Optionally limit to one account.",
            Tier::Read,
            object(json!({"account":id()}), &[]),
            MailTool::Identities,
        ),
        spec(
            "send_status",
            "Look up an outgoing operation by the operation number returned from send_draft, including after cancellation or provider acceptance.",
            Tier::Read,
            object(json!({"operation":{"type":"integer","minimum":1}}), &["operation"]),
            MailTool::Outgoing,
        ),
    ]
}

async fn request(served: &Served, command: Command) -> Result<Answer, Value> {
    ask(served, command).await.map_err(|fault| refusal(fault_words(&fault)))
}

/// Walk backwards with the reader's own cursor: a message can be older than its newest 50.
async fn find(served: &Served, key: &Key, id: &str) -> Result<(String, ReaderMessage), Value> {
    let mut cursor = None;
    loop {
        let page = read_page(served, key, cursor.as_deref()).await?;
        if let Some(item) = page.messages.into_iter().find(|m| m.header.id == id) {
            if !matches!(item.text, TextState::NotFetched { .. }) || !item.header.fetchable {
                return Ok((page.title, item));
            }
            request(
                served,
                Command::Hydrate {
                    key: key.clone(),
                    message: id.to_owned(),
                },
            )
            .await?;
            return read_page(served, key, cursor.as_deref())
                .await?
                .messages
                .into_iter()
                .find(|m| m.header.id == id)
                .map(|item| (page.title, item))
                .ok_or_else(|| refusal("The message changed while it was being fetched."));
        }
        if page.earlier.is_none() || page.earlier == cursor {
            return Err(refusal("No message with that id in this conversation."));
        }
        cursor = page.earlier;
    }
}

pub(super) async fn html(served: &Served, key: &Key, id: &str) -> Result<Option<String>, Value> {
    match request(
        served,
        Command::Body {
            key: key.clone(),
            message: id.to_owned(),
        },
    )
    .await?
    {
        Answer::Body(bytes) => bytes
            .map(String::from_utf8)
            .transpose()
            .map_err(|_| refusal("The message HTML could not be decoded.")),
        _ => Err(refusal("Aplos Mail could not read the message HTML.")),
    }
}

fn export_dir() -> Result<PathBuf, Value> {
    let mut random = [0; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| refusal("Could not allocate an export folder."))?;
    let path = std::env::temp_dir().join(format!("crypt-mail-{:032x}", u128::from_be_bytes(random)));
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(&path).map_err(|_| refusal("Could not create the private export folder."))?;
    Ok(path)
}

impl MailTool {
    pub(super) async fn run(self, served: &Served, profile: &std::path::Path, args: &Value) -> Result<Value, Value> {
        let text = |field: &str| args[field].as_str().unwrap_or_default().to_owned();
        if matches!(self, Self::Identities) {
            let Answer::Directory(page) = request(served, Command::Directory).await? else {
                return Err(refusal("Could not list identities."));
            };
            let mut rows = Vec::new();
            for account in page.accounts {
                if args["account"].as_str().is_some_and(|id| id != account.info.id) {
                    continue;
                }
                for identity in account.identities {
                    rows.push(json!({"account":account.info.id,"address":identity.address,"name":identity.name,"default":identity.default,"verified":identity.verified}));
                }
            }
            return Ok(ok(json!({"identities":rows})));
        }
        if matches!(self, Self::Outgoing) {
            let Answer::Submission(op) = request(served, Command::Outgoing(args["operation"].as_i64().unwrap_or_default())).await? else {
                return Err(refusal("Could not read that outgoing operation."));
            };
            return Ok(ok(
                json!({"operation":op.id,"account":op.account,"state":op.state,"due_ms":op.due_ms,"message":op.remote_entry,"conversation":op.conversation,"failure":op.failure,"waiting":op.waiting}),
            ));
        }
        let key = Key::new(text("account"), text("conversation"));
        let id = text("message");
        if matches!(self, Self::Eml) {
            let dir = export_dir()?;
            let result = request(
                served,
                Command::ExportMessages {
                    key,
                    message: Some(id),
                    dir: dir.clone(),
                },
            )
            .await;
            return match result {
                Ok(Answer::Files(paths)) if paths.len() == 1 => Ok(ok(json!({"path":paths[0]}))),
                other => {
                    let _empty = std::fs::remove_dir(dir);
                    Err(other.err().unwrap_or_else(|| refusal("Could not export this message.")))
                }
            };
        }
        let (subject, item) = find(served, &key, &id).await?;
        match self {
            Self::Read => {
                let max = args["max_chars"].as_u64().unwrap_or(50_000) as usize;
                let mut out = message(&item, max);
                out["account"] = json!(key.account);
                out["conversation"] = json!(key.id);
                out["snippet"] = json!(item.header.preview);
                out["subject"] = json!(subject);
                if args["include_html"] == true
                    && let Some(body) = html(served, &key, &id).await?
                {
                    let (body, truncated) = cut(&body, max);
                    out["html"] = json!(body);
                    out["html_cut"] = json!(truncated);
                }
                Ok(ok(out))
            }
            Self::Links => {
                let body = html(served, &key, &id).await?;
                let incomplete = body.is_none() && (item.header.clipped || item.text_cut.is_some() || matches!(item.text, TextState::NotFetched { .. }));
                let (links, cut) = inbox_api::links::destinations(body.as_deref(), item.header.text.as_deref().unwrap_or_default());
                Ok(ok(json!({"message":id,"links":links,"truncated":cut || incomplete})))
            }
            Self::Attachments => save_files(served, profile, key, item, args).await,
            _ => unreachable!(),
        }
    }
}

async fn save_files(served: &Served, profile: &std::path::Path, key: Key, item: ReaderMessage, args: &Value) -> Result<Value, Value> {
    let part = args["part"].as_str();
    let files: Vec<_> = item
        .header
        .attachments
        .iter()
        .filter(|f| match part {
            Some(id) => f.id == id,
            None => !f.inline || args["include_inline"] != false,
        })
        .collect();
    if part.is_some() && files.is_empty() {
        return Err(refusal("No such part on this message."));
    }
    let mut saved = Vec::new();
    let mut failed = Vec::new();
    if !files.is_empty() {
        let choice = args["directory"].as_str();
        let dir = match choice {
            Some(path) => super::compose::local_path(path,profile,true)?,
            None => export_dir()?,
        };
        for (n, file) in files.into_iter().enumerate() {
            // The engine's safe name, and a numeric prefix so repeated names cannot collide.
            let name = std::path::Path::new(&file.name).file_name().and_then(|s| s.to_str()).unwrap_or("attachment");
            let to = dir.join(format!("{}-{name}", n + 1));
            let cmd = Command::SaveAttachment {
                key: key.clone(),
                message: item.header.id.clone(),
                part: file.id.clone(),
                to,
                overwrite: false,
            };
            match ask(served, cmd).await {
                Ok(Answer::Attachment(f)) if f.saved_to.is_some() => saved.push(json!({"part":file.id,"path":f.saved_to,"bytes":f.bytes})),
                Err(fault) => failed.push(json!({"part":file.id,"error":fault_words(&fault)})),
                _ => failed.push(json!({"part":file.id,"error":"No saved file reported."})),
            }
        }
        if choice.is_none() && saved.is_empty() {
            let _empty = std::fs::remove_dir(dir);
        }
    }
    Ok(ok(json!({"saved":saved,"failed":failed})))
}
