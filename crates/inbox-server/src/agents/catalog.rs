//! Shared definitions for named desktop controls. Dispatch owns input validation,
//! authorization, explicit confirmations and response redaction before returning mail data.
use super::Tier;
use serde_json::Value;

pub(super) struct Spec {
    pub group: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub tier: Tier,
    pub confirm: bool,
    pub schema: Value,
    pub action: Action,
}

pub(super) enum Action {
    /// Converts validated named arguments to the existing engine Command wire form.
    Engine(fn(&Value) -> Value),
    /// A bounded, fixed method/path selected by this definition; no caller-supplied URLs.
    Route(fn(&Value) -> (&'static str, String, Value)),
    /// Read or set one validated local choice, using the desktop value as its default.
    Preference {
        key: &'static str,
        default: Value,
        write: bool,
    },
    /// Read one account from Directory, including its history inventory.
    Account,
    AgentList,
    Views,
    AttachmentBytes,
    Compose(super::compose::Tool),
    Message(super::messages::MailTool),
    MoveGoogleAccount,
    AddImap,
    /// The person's own themes: list them with the built-ins, or install one file (`theme_controls`).
    Themes {
        install: bool,
    },
    /// Read or write `<profile>/keys.json` keybindings (preset + per-command overrides).
    Keybindings {
        write: bool,
    },
    /// A fixed native UI action on the open desktop (OS dialogs keep their own consent).
    Desktop,
    /// The public GitHub issue link Help › Send Feedback on Public GitHub… or Report an Issue on
    /// Public GitHub… opens (`crate::feedback`); sends and opens nothing.
    Feedback {
        issue: bool,
    },
}

/// A JSON Schema object; required keys and property types are validated before dispatch.
pub(super) fn object(properties: Value, required: &[&str]) -> Value {
    serde_json::json!({"type":"object", "properties":properties, "required":required, "additionalProperties":false})
}

use super::tools::{CallError, Caller, fault_words, ok, refusal};
use super::{Agents, ask};
use super::{account_controls, mail_controls, preference_controls, setup_controls};
use crate::http::Served;
use inbox_api::{Answer, Command};
use serde_json::json;
use std::sync::OnceLock;

pub(super) fn commands() -> &'static [Spec] {
    static COMMANDS: OnceLock<Vec<Spec>> = OnceLock::new();
    COMMANDS.get_or_init(|| {
        let mut all = preference_controls::commands();
        all.extend(setup_controls::commands());
        all.extend(account_controls::commands());
        all.extend(mail_controls::commands());
        all.extend(super::compose::commands());
        all.extend(super::native_controls::commands());
        all.extend(super::messages::commands());
        all.extend(additional());
        all
    })
}

/// Small adapters for settings already implemented by the engine or the native navigator.
fn additional() -> Vec<Spec> {
    let spec = |group, name, description, tier, confirm, schema, action| Spec { group, name, description, tier, confirm, schema, action };
    let empty = || object(json!({}), &[]);
    let id = || json!({"type":"string","minLength":1,"maxLength":512});
    let pins = json!({"type":"array","maxItems":256,"uniqueItems":true,"items":id()});
    vec![
        spec(
            "General",
            "feedback_draft",
            "The public GitHub link and prefilled text Help › Send Feedback on Public GitHub… opens on notkainoa/crypt: version, system, and recent crash places only (no addresses, names, subjects, folders, server names, or mail logs). Sends and opens nothing: tell the person the page is public before they open or submit it.",
            Tier::Read,
            false,
            empty(),
            Action::Feedback { issue: false },
        ),
        spec(
            "General",
            "issue_url",
            "The public GitHub link Help › Report an Issue on Public GitHub… opens on notkainoa/crypt: version, system, and recent crash places only (no addresses, names, subjects, folders, server names, or mail logs). At most 7,500 characters (older crash lines or details are left out with a note if too long). Sends and opens nothing: tell the person the page is public before they open or submit it.",
            Tier::Read,
            false,
            empty(),
            Action::Feedback { issue: true },
        ),
        spec(
            "Accounts",
            "list_sign_in_clients",
            "List configured Google clients and Microsoft registrations with their public IDs.",
            Tier::Read,
            false,
            empty(),
            Action::Engine(|_| json!("SignInClients")),
        ),
        spec(
            "Mail",
            "list_outgoing",
            "List this account's outgoing operations, including held and scheduled messages.",
            Tier::Read,
            false,
            object(json!({"account":id()}), &["account"]),
            Action::Engine(|a| json!({"ListOutgoing":a["account"]})),
        ),
        spec(
            "Mail",
            "cancel_scheduled_send",
            "Cancel an outstanding scheduled send and keep its draft.",
            Tier::Organize,
            false,
            object(json!({"operation":{"type":"integer","minimum":1}}), &["operation"]),
            Action::Engine(|a| json!({"CancelSend":a["operation"]})),
        ),
        spec(
            "Mail",
            "browse_files",
            "Browse message attachments across a mailbox. Omit scope to search all mail.",
            Tier::Read,
            false,
            object(
                json!({"scope":id(),"text":{"type":"string","maxLength":1024},"cursor":id(),"limit":{"type":"integer","minimum":1,"maximum":200}}),
                &[],
            ),
            Action::Engine(
                |a| json!({"Files":{"scope":a["scope"].as_str().unwrap_or(""),"text":a["text"].as_str().unwrap_or(""),"conversation":null,"after":a["cursor"],"limit":a["limit"].as_u64().unwrap_or(100)}}),
            ),
        ),
        spec(
            "Views",
            "list_views",
            "List the active desktop layout, built-in tabs, saved search tabs and pinned mailboxes.",
            Tier::Read,
            false,
            empty(),
            Action::Views,
        ),
        spec(
            "Views",
            "get_pinned_labels",
            "Read the ordered mailbox IDs pinned to the tab strip.",
            Tier::Read,
            false,
            empty(),
            Action::Preference { key: "pinned_labels", default: json!([]), write: false },
        ),
        spec(
            "Views",
            "set_pinned_labels",
            "Replace the ordered pinned mailboxes, using IDs from list_mailboxes.",
            Tier::Manage,
            true,
            object(json!({"value":pins}), &["value"]),
            Action::Preference { key: "pinned_labels", default: json!([]), write: true },
        ),
        spec(
            "Views",
            "open_split",
            "Show a saved search in the open desktop. Its id comes from list_views.",
            Tier::Manage,
            false,
            object(json!({"id":id()}), &["id"]),
            Action::Desktop,
        ),
        spec(
            "Mail",
            "read_attachment",
            "Read attachment bytes as base64, up to 96 KiB per call. Continue with next_offset until null. Supply the account, conversation, message and part from the file listing.",
            Tier::Read,
            false,
            object(
                json!({"account":id(),"conversation":id(),"message":id(),"part":id(),"offset":{"type":"integer","minimum":0}}),
                &["account", "conversation", "message", "part"],
            ),
            Action::AttachmentBytes,
        ),
        spec(
            "Rules",
            "parse_rule",
            "Interpret a rule sentence using the configured OpenCode connection; returns a proposal for review.",
            Tier::Manage,
            false,
            object(json!({"sentence":{"type":"string","minLength":1,"maxLength":4096}}), &["sentence"]),
            Action::Engine(|a| json!({"ReadRule":a["sentence"]})),
        ),
        spec(
            "Accounts",
            "move_google_account",
            "Start changing a Google account to another configured OAuth client. Open the returned link, then use sign_in_status.",
            Tier::Manage,
            false,
            object(json!({"account":id(),"client":id()}), &["account", "client"]),
            Action::MoveGoogleAccount,
        ),
        spec(
            "Accounts",
            "set_imap_identity",
            "Set the sending name and address for an IMAP account.",
            Tier::Manage,
            false,
            object(json!({"account":id(),"address":id(),"name":id()}), &["account", "address", "name"]),
            Action::Engine(|a| json!({"SetImapIdentity":{"account":a["account"],"identity":{"name":a["name"],"address":a["address"]}}})),
        ),
        spec(
            "Servers",
            "list_nearby_servers",
            "List nearby server offers and pairing status without codes or invitations.",
            Tier::Read,
            false,
            empty(),
            Action::Route(|_| ("GET", "/api/mesh/offers".into(), Value::Null)),
        ),
        spec(
            "Servers",
            "set_preferred_server",
            "Choose this account's preferred server, or restore automatic selection with null.",
            Tier::Manage,
            false,
            object(
                json!({"account":{"type":"string","pattern":"^[A-Za-z0-9][A-Za-z0-9_.:@-]{0,127}$"},"server":{"type":["string","null"],"pattern":"^s_[0-9a-f]{16}$"}}),
                &["account", "server"],
            ),
            Action::Route(|a| {
                ("PUT", format!("/api/mesh/accounts/{}/prefer", a["account"].as_str().unwrap_or_default()), json!({"server":a["server"]}))
            }),
        ),
    ]
}

pub(super) fn definition(spec: &Spec) -> Value {
    let mut schema = spec.schema.clone();
    if spec.confirm {
        schema["properties"]["confirm"] = json!({"type":"boolean","const":true,"description":"Explicitly confirm this destructive change."});
        if let Some(fields) = schema["required"].as_array_mut()
            && !fields.iter().any(|v| v == "confirm")
        {
            fields.push(json!("confirm"));
        }
    }
    json!({
        "name":spec.name, "title":spec.name.replace('_'," "), "description":spec.description,
        "x-crypt-group":spec.group, "x-crypt-tier":spec.tier, "inputSchema":schema,
        "annotations":{"readOnlyHint":spec.tier == Tier::Read, "destructiveHint":spec.confirm}
    })
}

/// The anchored formats used in our published schemas. An unknown format fails closed.
fn valid_pattern(text: &str, pattern: &str) -> bool {
    let hex = |s: &str| s.len() == 16 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    match pattern {
        "^(superhuman|gmail)$" => matches!(text, "superhuman" | "gmail"),
        "^[A-Za-z0-9][A-Za-z0-9_.:@-]{0,127}$" | "^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$" => {
            let punctuation = if pattern.contains(':') { "_.:@-" } else { "_-" };
            text.len() <= 128
                && text.starts_with(|c: char| c.is_ascii_alphanumeric())
                && text.chars().all(|c| c.is_ascii_alphanumeric() || punctuation.contains(c))
        }
        "^s_[0-9a-f]{16}$" => text.strip_prefix("s_").is_some_and(hex),
        inbox_core::themes::ID_PATTERN => {
            (1..=48).contains(&text.len())
                && text.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        }
        "^[0-9a-f]{16}$" => hex(text),
        "^s[1-9][0-9]{0,17}$" => {
            text.strip_prefix('s').is_some_and(|n| (1..=18).contains(&n.len()) && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()))
        }
        r"^[^\s@]+@[^\s@]+$" => {
            text.split_once('@').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@') && !text.contains(char::is_whitespace))
        }
        _ => false,
    }
}

pub(super) fn matches_schema(value: &Value, schema: &Value) -> bool {
    let kind = |name: &str| match name {
        "null" => value.is_null(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "integer" => value.is_i64() || value.is_u64(),
        "boolean" => value.is_boolean(),
        "number" => value.is_number(),
        "object" => value.is_object(),
        _ => false,
    };
    if schema.get("const").is_some_and(|v| v != value)
        || schema["enum"].as_array().is_some_and(|vs| !vs.contains(value))
        || schema["type"].as_str().is_some_and(|t| !kind(t))
        || schema["type"].as_array().is_some_and(|ts| !ts.iter().any(|t| t.as_str().is_some_and(kind)))
        || schema["oneOf"].as_array().is_some_and(|ss| ss.iter().filter(|s| matches_schema(value, s)).count() != 1)
        || schema["anyOf"].as_array().is_some_and(|ss| !ss.iter().any(|s| matches_schema(value, s)))
    {
        return false;
    }
    let size = |n: usize, min: &str, max: &str| n as u64 >= schema[min].as_u64().unwrap_or(0) && n as u64 <= schema[max].as_u64().unwrap_or(u64::MAX);
    if let Some(text) = value.as_str() {
        return size(text.chars().count(), "minLength", "maxLength") && schema["pattern"].as_str().is_none_or(|p| valid_pattern(text, p));
    }
    if let Some(n) = value.as_f64() {
        return n >= schema["minimum"].as_f64().unwrap_or(f64::NEG_INFINITY) && n <= schema["maximum"].as_f64().unwrap_or(f64::INFINITY);
    }
    if let Some(items) = value.as_array() {
        return size(items.len(), "minItems", "maxItems")
            && (schema["uniqueItems"] != true || !items.iter().enumerate().any(|(i, v)| items[..i].contains(v)))
            && items.iter().all(|i| matches_schema(i, &schema["items"]));
    }
    if let Some(map) = value.as_object() {
        return size(map.len(), "minProperties", "maxProperties")
            && schema["required"].as_array().is_none_or(|keys| keys.iter().all(|k| k.as_str().is_some_and(|k| map.contains_key(k))))
            && map.iter().all(|(key, value)| {
                if let Some(rule) = schema["properties"].get(key) {
                    matches_schema(value, rule)
                } else {
                    schema["additionalProperties"] != false && matches_schema(value, &schema["additionalProperties"])
                }
            });
    }
    true
}

pub(super) async fn call(served: &Served, agents: &Agents, caller: &Caller, spec: &Spec, arguments: &Value) -> Result<Value, CallError> {
    if !agents.clients.allows(&caller.client, spec.tier) {
        return Ok(if spec.name == "attach_file" {
            super::compose::file_denied(caller)
        } else {
            super::setup::denied(caller, spec.tier)
        });
    }
    if spec.confirm && arguments["confirm"] != true {
        return Ok(refusal("Set confirm to true to make this change. Nothing was changed."));
    }
    if !matches_schema(arguments, &definition(spec)["inputSchema"]) {
        return Err(CallError::Invalid(format!("Invalid arguments for {}; see its input schema.", spec.name)));
    }
    match &spec.action {
        Action::Preference { key, default, write } => {
            let result =
                if *write { agents.preferences.update(&json!({*key: arguments["value"]}), false).await } else { agents.preferences.snapshot().await };
            if *write && result.is_ok() {
                if *key == "auto_archive_signin_codes"
                    && let Some(on) = arguments["value"].as_bool()
                {
                    let _synced = ask(served, Command::SetAutoArchiveSignin(on)).await;
                }
                if *key == "keybindings_preset"
                    && let Some(name) = arguments["value"].as_str()
                    && let Some(preset) = inbox_core::KeymapPreset::from_id(name)
                {
                    let mut cfg = load_keybindings(&agents.profile);
                    cfg.preset = preset;
                    let _saved = save_keybindings(&agents.profile, &cfg);
                }
            }
            Ok(match result {
                Ok(snapshot) => ok(json!({"value":snapshot["values"].get(*key).unwrap_or(default), "revision":snapshot["revision"]})),
                Err(why) => refusal(why),
            })
        }
        Action::Keybindings { write } => {
            if !*write {
                let cfg = load_keybindings(&agents.profile);
                return Ok(ok(json!({
                    "preset": cfg.preset.id(),
                    "overrides": cfg.overrides,
                    "resolved": cfg.resolved(),
                })));
            }
            let mut cfg = load_keybindings(&agents.profile);
            if arguments.get("reset").and_then(Value::as_bool) == Some(true) {
                cfg.overrides.clear();
            }
            if let Some(p) = arguments.get("preset").and_then(Value::as_str) {
                let Some(preset) = inbox_core::KeymapPreset::from_id(p) else {
                    return Ok(refusal("Unknown keybindings preset; use superhuman or gmail."));
                };
                cfg.preset = preset;
            }
            if let Some(map) = arguments.get("overrides").and_then(Value::as_object) {
                for (cmd, val) in map {
                    let parsed = match val {
                        Value::Null => None,
                        Value::Array(items) => {
                            let mut list = Vec::with_capacity(items.len());
                            for item in items {
                                let Some(s) = item.as_str() else {
                                    return Ok(refusal("Shortcut values must be strings."));
                                };
                                list.push(s.to_owned());
                            }
                            Some(list)
                        }
                        _ => return Ok(refusal("Override must be an array of shortcut strings or null.")),
                    };
                    if !cfg.set_override(cmd, parsed) {
                        return Ok(refusal(format!("Invalid command id or shortcut for {cmd:?}.")));
                    }
                }
            }
            if let Err(err) = save_keybindings(&agents.profile, &cfg) {
                return Ok(refusal(format!("Could not save keys.json: {err}")));
            }
            let _bumped = agents
                .preferences
                .update(&json!({"keybindings_preset": cfg.preset.id()}), false)
                .await;
            Ok(ok(json!({
                "preset": cfg.preset.id(),
                "overrides": cfg.overrides,
                "resolved": cfg.resolved(),
            })))
        }
        Action::Account => {
            let answer = match ask(served, Command::Directory).await {
                Ok(Answer::Directory(page)) => {
                    page.accounts.into_iter().find(|a| a.info.id == arguments["account"].as_str().unwrap_or_default()).map(|account| {
                        let boxes = page.boxes.into_iter().filter(|b| b.account == account.info.id).collect::<Vec<_>>();
                        let mut value = json!(account);
                        value["boxes"] = json!(boxes);
                        value
                    })
                }
                Err(e) => return Ok(refusal(fault_words(&e))),
                _ => return Ok(refusal("Aplos Mail couldn't read this account.")),
            };
            Ok(match answer {
                Some(mut value) => {
                    super::tiers::scrub(&mut value);
                    ok(value)
                }
                None => refusal("No account with that id."),
            })
        }
        Action::Desktop if spec.name == "latest_sign_in" => match agents.desktop.request(spec.name, &json!({"client":caller.client})).await {
            Ok(value) => Ok(ok(value)),
            Err(why) => Ok(refusal(why)),
        },
        Action::Desktop => match agents.desktop.request(spec.name, arguments).await {
            Ok(value) => Ok(ok(value)),
            Err(why) => Ok(refusal(why)),
        },
        Action::AddImap => Ok(account_controls::add_imap(served, arguments).await),
        Action::MoveGoogleAccount => {
            let account = arguments["account"].as_str().unwrap_or_default().to_owned();
            let client = arguments["client"].as_str().unwrap_or_default().to_owned();
            super::signin::begin(served, Command::MoveGoogleAccount { account: account.clone(), client, paste: false }, "google", account).await
        }
        Action::Compose(tool) => Ok(tool.run(served, agents, caller, arguments).await.unwrap_or_else(|failure| failure)),
        Action::Message(tool) => Ok(tool.run(served, &agents.profile, arguments).await.unwrap_or_else(|failure| failure)),
        Action::AttachmentBytes => read_attachment(served, arguments).await,
        Action::Views => Ok(match agents.preferences.snapshot().await {
            Ok(snapshot) => ok(
                json!({"layout":"column","tabs":["important","feed","other"],"selected_tab":snapshot["values"]["tab"],"splits":snapshot["values"].get("splits").cloned().unwrap_or_else(|| json!([])),"pinned_labels":snapshot["values"].get("pinned_labels").cloned().unwrap_or_else(|| json!([]))}),
            ),
            Err(why) => refusal(why),
        }),
        Action::AgentList => Ok(ok(json!({"clients":agents.clients.list()}))),
        Action::Themes { install } => {
            let folder = agents.preferences.themes().to_path_buf();
            let selected = if *install {
                Value::Null
            } else {
                match agents.preferences.snapshot().await {
                    Ok(snapshot) => snapshot["values"].get("theme").cloned().unwrap_or_else(|| json!("opencode")),
                    Err(why) => return Ok(refusal(why)),
                }
            };
            let install = *install;
            let arguments = arguments.clone();
            let answer = tokio::task::spawn_blocking(move || {
                if install { super::theme_controls::install(&folder, &arguments) } else { super::theme_controls::list(&folder, selected) }
            })
            .await;
            Ok(answer.unwrap_or_else(|_| refusal("Aplos Mail couldn't read its themes folder.")))
        }
        Action::Feedback { issue } => {
            let (profile, version, issue) = (agents.profile.clone(), served.version.clone(), *issue);
            Ok(match tokio::task::spawn_blocking(move || crate::feedback::facts(&profile, version, String::new(), Vec::new(), None)).await {
                Ok(facts) if issue => ok(json!({"url": inbox_api::feedback::issue_url(&facts), "public": true})),
                Ok(facts) => {
                    let p = inbox_api::feedback::prefill(&facts);
                    ok(json!({"url": inbox_api::feedback::feedback_url(&facts), "public": true, "body": p.body}))
                }
                Err(_) => refusal("Aplos Mail couldn't read its crash reports."),
            })
        }
        Action::Engine(build) => {
            let shape = build(arguments);
            super::setup::run_command(served, agents, caller, &json!({"command":shape,"confirm":arguments["confirm"]})).await
        }
        Action::Route(build) => {
            let (method, path, body) = build(arguments);
            super::setup::service(served, agents, caller, &json!({"method":method,"path":path,"body":body,"confirm":arguments["confirm"]})).await
        }
    }
}

async fn read_attachment(served: &Served, args: &Value) -> Result<Value, CallError> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::io::{Read as _, Seek as _, SeekFrom};
    let text = |key: &str| args[key].as_str().unwrap_or_default().to_owned();
    let cmd = Command::Attachment {
        key: inbox_api::Key { account: text("account"), id: text("conversation") },
        message: text("message"),
        part: text("part"),
    };
    let file = match ask(served, cmd).await {
        Ok(Answer::Attachment(file)) => file,
        Err(fault) => return Ok(refusal(fault_words(&fault))),
        _ => return Ok(refusal("Aplos Mail couldn't read this attachment.")),
    };
    let offset = args["offset"].as_u64().unwrap_or(0);
    // The engine selected this cache file from a message part; the caller never names a path.
    let read = tokio::task::spawn_blocking(move || -> std::io::Result<Value> {
        let mut source = std::fs::File::open(file.path)?;
        let size = source.metadata()?.len();
        if offset > size {
            return Err(std::io::Error::other("Offset exceeds the attachment length."));
        }
        source.seek(SeekFrom::Start(offset))?;
        let mut chunk = Vec::new();
        source.take(96 * 1024).read_to_end(&mut chunk)?;
        let end = offset + chunk.len() as u64;
        Ok(json!({"name":file.name,"mime":file.mime,"size":size,"bytes":STANDARD.encode(chunk),"next_offset":(end<size).then_some(end)}))
    })
    .await;
    Ok(match read {
        Ok(Ok(value)) => ok(value),
        _ => refusal("Couldn't read this part at that offset."),
    })
}

pub(crate) fn load_keybindings(profile: &std::path::Path) -> inbox_core::KeybindingsConfig {
    let path = inbox_core::keybindings::file_path(profile);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<inbox_core::KeybindingsConfig>(&bytes)
            .map(inbox_core::keybindings::into_clean)
            .unwrap_or_default(),
        Err(_) => inbox_core::KeybindingsConfig::default(),
    }
}

pub(crate) fn save_keybindings(
    profile: &std::path::Path,
    cfg: &inbox_core::KeybindingsConfig,
) -> std::io::Result<()> {
    std::fs::create_dir_all(profile)?;
    let path = inbox_core::keybindings::file_path(profile);
    let tmp = profile.join(format!(".{}.tmp", inbox_core::keybindings::FILE_NAME));
    let bytes = serde_json::to_vec_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, bytes)?;
    inbox_platform::atomic_replace(&tmp, &path)
}

#[cfg(test)]
mod keybindings_persistence_tests {
    use super::*;
    use inbox_core::{Hotkey, Key, KeybindingsConfig, KeymapPreset};

    #[test]
    fn keys_json_persists_preset_and_overrides_on_disk() {
        let dir = std::env::temp_dir().join(format!(
            "crypt-server-keys-test-{}",
            std::process::id()
        ));
        let _cleaned = std::fs::remove_dir_all(&dir);
        let mut cfg = KeybindingsConfig {
            preset: KeymapPreset::Superhuman,
            overrides: Default::default(),
        };
        assert!(cfg.set_override("pin", Some(vec!["shift+p".into()])));
        assert!(cfg.set_override("watch", Some(vec!["cmd+w".into()])));
        save_keybindings(&dir, &cfg).expect("save keys.json");
        let loaded = load_keybindings(&dir);
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.preset, KeymapPreset::Superhuman);
        assert_eq!(loaded.keys_for("pin"), vec![Hotkey::shift(Key::Char('p'))]);
        assert_eq!(loaded.keys_for("watch"), vec![Hotkey::primary(Key::Char('w'))]);
        assert_eq!(loaded.keys_for("remind"), vec![Hotkey::plain(Key::Char('h'))]);
        let _cleaned = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn feedback_and_issue_tools_point_to_notkainoa_crypt_and_warn_public() {
        let cmds = super::commands();
        let fb = cmds.iter().find(|c| c.name == "feedback_draft").expect("feedback_draft spec");
        let issue = cmds.iter().find(|c| c.name == "issue_url").expect("issue_url spec");
        for spec in [fb, issue] {
            assert!(spec.description.contains("notkainoa/crypt"), "{} missing repo: {}", spec.name, spec.description);
            assert!(spec.description.to_ascii_lowercase().contains("public"), "{} missing public notice: {}", spec.name, spec.description);
            assert!(!spec.description.contains("anomalyco"), "{} still mentions anomalyco", spec.name);
            assert!(!spec.description.contains("nightmail"), "{} still mentions nightmail", spec.name);
        }
    }
}
