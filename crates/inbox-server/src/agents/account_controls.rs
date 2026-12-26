//! Accounts' named controls: the accounts here and one account's state, its name, roles, sync,
//! writes and IMAP password, adding an IMAP account, and the Google clients an account signs in
//! with. Each is one existing engine command (or the directory read behind one), so dispatch's
//! schema, tier and explicit confirm checks are all that stand between an agent and the engine.

use serde::Deserialize;
use serde_json::{Value, json};

use super::Tier;
use super::catalog::{Action, Spec, object};

/// An account as the engine names it ("gmail:<uuid>").
const ACCOUNT: &str = "^[A-Za-z0-9][A-Za-z0-9_.:@-]{0,127}$";

/// This file's tools' definitions, in order.
pub(super) fn commands() -> Vec<Spec> {
    vec![
        Spec {
            group: "Accounts",
            name: "list_accounts",
            description: "The accounts on this Mac: each one's id, name, address, kind, how its sync stands, what it may change on its server, and its folders with their roles. The account ids are what account_state and the other per-account tools take.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("Directory")),
        },
        Spec {
            group: "Accounts",
            name: "account_state",
            description: "One account in full: its sync state and trouble, what of its mail is still coming, its addresses and identities, the client it signs in with, what it may change on the server, and the folders it can file into.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "An account's id from list_accounts." }
            }), &["account"]),
            action: Action::Account,
        },
        Spec {
            group: "Accounts",
            name: "set_account_role",
            description: "Names the folder an IMAP account uses for a role its server doesn't: sent, drafts, archive, junk or trash. mailbox null clears it. The folder ids come from list_accounts.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT },
                "role": { "type": "string", "enum": ["sent", "drafts", "archive", "junk", "trash"] },
                "mailbox": { "type": ["string", "null"], "minLength": 1, "maxLength": 1024, "description": "A folder's id from list_accounts, or null to clear the role." }
            }), &["account", "role"]),
            action: Action::Engine(|a| json!({ "SetMailboxRole": {
                "account": a["account"],
                "role": a["role"],
                "mailbox": optional(a, "mailbox")
            }})),
        },
        Spec {
            group: "Accounts",
            name: "rename_account",
            description: "Changes an account's name in Aplos Mail. Its id, addresses, mail and sign-in stay as they are.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT },
                "name": { "type": "string", "minLength": 1, "maxLength": 256, "description": "The account's new name in Aplos Mail." }
            }), &["account", "name"]),
            action: Action::Engine(|a| json!({ "RenameAccount": { "account": a["account"], "name": a["name"] } })),
        },
        Spec {
            group: "Accounts",
            name: "remove_account",
            // (Kept, so that whoever is asked to remove one learns where.)
            description: "Says where an account is removed: only the person does that, in Aplos Mail itself. Nothing is removed.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "An account's id from list_accounts." },
                "confirm": { "type": "boolean" }
            }), &["account"]),
            action: Action::Engine(|a| json!({ "Remove": a["account"] })),
        },
        Spec {
            group: "Accounts",
            name: "sync_account",
            description: "Checks this account for new mail now, as Try now does, and answers when that round ends.",
            tier: Tier::Organize,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT, "description": "An account's id from list_accounts." }
            }), &["account"]),
            action: Action::Engine(|a| json!({ "Sync": a["account"] })),
        },
        Spec {
            group: "Accounts",
            name: "allow_account_writes",
            description: "Lets Aplos Mail change mail on an IMAP or Microsoft account's server: mark, star, file and trash. archive and trash name the folders those actions use when the server names none; without them those two actions are refused. The folder ids come from list_accounts.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT },
                "archive": { "type": ["string", "null"], "minLength": 1, "maxLength": 1024, "description": "The folder Archive files into, when the server names none." },
                "trash": { "type": ["string", "null"], "minLength": 1, "maxLength": 1024, "description": "The folder trash goes to, when the server names none." }
            }), &["account"]),
            action: Action::Engine(|a| json!({ "ConfigureImapWrites": {
                "account": a["account"],
                "archive": optional(a, "archive"),
                "trash": optional(a, "trash")
            }})),
        },
        Spec {
            group: "Accounts",
            name: "set_imap_password",
            description: "Replaces an IMAP account's kept password: Aplos Mail signs in with the new one and keeps it only if that works. A Google account is signed in again with add_account.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "account": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": ACCOUNT },
                "password": { "type": "string", "minLength": 1, "maxLength": 4096, "writeOnly": true, "description": "The account's new password; it goes only to Aplos Mail's own credential store." }
            }), &["account", "password"]),
            action: Action::Engine(|a| json!({ "SetImapPassword": { "account": a["account"], "password": a["password"] } })),
        },
        Spec {
            group: "Accounts",
            name: "add_imap_account",
            description: "Adds an IMAP account after checking its sign-in. Omit server settings to discover them from the email address (including DNS SRV), or override individual incoming settings and the outgoing server. Gmail requires an app password; use add_account for Microsoft.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "name": { "type": "string", "minLength": 1, "maxLength": 256, "description": "The account's name in Aplos Mail." },
                "host": { "type": "string", "minLength": 1, "maxLength": 255, "description": "The incoming IMAP server." },
                "port": { "type": "integer", "minimum": 1, "maximum": 65535 },
                "tls": { "type": "string", "enum": ["Implicit", "Starttls"] },
                "user": { "type": "string", "minLength": 1, "maxLength": 320, "description": "The sign-in name." },
                "password": { "type": "string", "minLength": 1, "maxLength": 4096, "writeOnly": true, "description": "The account's password; it goes only to Aplos Mail's own credential store." },
                "receive_only": { "type": "boolean", "description": "Read mail and never send." },
                "smtp": {
                    "type": "object",
                    "properties": {
                        "host": { "type": "string", "minLength": 1, "maxLength": 255, "description": "The outgoing server." },
                        "port": { "type": "integer", "minimum": 1, "maximum": 65535 },
                        "tls": { "type": "string", "enum": ["Implicit", "Starttls"] }
                    },
                    "required": ["host", "port", "tls"],
                    "additionalProperties": false,
                    "description": "The outgoing server, when it isn't the one Aplos Mail finds: on the mail server's own domain. Any other is set in the app."
                },
                "identity": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 200 },
                        "address": { "type": "string", "minLength": 3, "maxLength": 320, "pattern": "^[^\\s@]+@[^\\s@]+$" }
                    },
                    "required": ["name", "address"],
                    "additionalProperties": false,
                    "description": "The From name and address new mail starts from, when they differ from the account's sign-in."
                }
            }), &["name", "user", "password"]),
            action: Action::AddImap,
        },
        Spec {
            group: "Google clients",
            name: "list_google_clients",
            description: "The Google OAuth clients the person added, with each one's id and name, its shortened client id, its Cloud project, and the accounts signed in with it.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("ListGoogleClients")),
        },
        Spec {
            group: "Google clients",
            name: "add_google_client",
            description: "Adds a Google OAuth client from its client ID and secret, checking it with Google first and keeping the secret in Aplos Mail's own credential store. domain is an internal client's organisation.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "name": { "type": "string", "minLength": 1, "maxLength": 100, "description": "The client's name in Aplos Mail." },
                "client_id": { "type": "string", "minLength": 1, "maxLength": 512, "description": "The OAuth client ID from Google Cloud." },
                "secret": { "type": "string", "minLength": 1, "maxLength": 512, "writeOnly": true, "description": "The OAuth client secret; it goes only to Aplos Mail's own credential store." },
                "domain": { "type": ["string", "null"], "maxLength": 255, "description": "An internal client's organisation, such as example.com." }
            }), &["name", "client_id", "secret"]),
            action: Action::Engine(add_google_client),
        },
        Spec {
            group: "Google clients",
            name: "rename_google_client",
            description: "Renames a Google OAuth client. The id or name from list_google_clients names it.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "client": { "type": "string", "minLength": 1, "maxLength": 200, "description": "The client's id or name from list_google_clients." },
                "name": { "type": "string", "minLength": 1, "maxLength": 100, "description": "The client's new name in Aplos Mail." }
            }), &["client", "name"]),
            action: Action::Engine(|a| json!({ "RenameGoogleClient": { "client": a["client"], "name": a["name"] } })),
        },
        Spec {
            group: "Google clients",
            name: "remove_google_client",
            description: "Removes a Google OAuth client and its kept secret. Refused while an account signs in with it.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({
                "client": { "type": "string", "minLength": 1, "maxLength": 200, "description": "The client's id or name from list_google_clients." }
            }), &["client"]),
            action: Action::Engine(|a| json!({ "RemoveGoogleClient": { "client": a["client"] } })),
        },
        Spec {
            group: "Google clients",
            name: "adopt_google_clients",
            description: "Adopts every Google client a configuration file still names as a named client now, as Aplos Mail does at start. Each account's client_adoption then says how it went.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Engine(|_| json!("AdoptClients")),
        },
    ]
}

#[derive(Deserialize)]
struct ImapRequest {
    name: String,
    user: String,
    password: zeroize::Zeroizing<String>,
    host: Option<String>,
    port: Option<u16>,
    tls: Option<inbox_api::Tls>,
    identity: Option<inbox_api::MailIdentity>,
    smtp: Option<inbox_api::SmtpServer>,
    #[serde(default)]
    receive_only: bool,
}

impl ImapRequest {
    fn needs_lookup(&self) -> bool {
        self.host.is_none() || self.port.is_none() || self.tls.is_none() || self.smtp.is_none() && !self.receive_only
    }

    fn slip(&self) -> Option<String> {
        let meant = self.host.is_none().then(|| self.address()).flatten().and_then(inbox_api::providers::near_miss)?;
        Some(format!("Did you mean {meant}? If the address is right, name its mail server (host, port and tls)."))
    }

    fn address(&self) -> Option<&str> {
        std::iter::once(self.user.as_str()).chain(self.identity.as_ref().map(|i| i.address.as_str())).find(|a| {
            !a.contains(char::is_whitespace) && a.split_once('@').is_some_and(|(user, domain)|
                !user.is_empty() && domain.contains('.') && domain.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-')))
        })
    }

    fn resolve(self, discovery: Option<inbox_api::Discovery>) -> Result<(inbox_api::AccountInput, Value), &'static str> {
        use inbox_api::{AccountInput, DiscoverySource, ImapInput, Security, SmtpServer, Tls};
        let tls_mode = |s: Security| match s { Security::Implicit => Tls::Implicit, Security::Starttls => Tls::Starttls };
        let found = discovery.as_ref();
        let incoming = found.filter(|d| d.source != DiscoverySource::Guess).and_then(|d| d.imap.first());
        let imap_discovered = self.host.is_none() || self.port.is_none() || self.tls.is_none();
        let outgoing_source = found.map(|d| d.smtp_source.unwrap_or(d.source)).filter(|s| *s != DiscoverySource::Guess);
        let mut discovery_source = found.filter(|_| imap_discovered).map(|d| d.source);
        let missing = "Couldn't discover IMAP settings. Supply host, port and tls.";
        let host = self.host.or_else(|| incoming.map(|s| s.host.clone())).ok_or(missing)?;
        let port = self.port.or_else(|| incoming.map(|s| s.port)).ok_or(missing)?;
        let tls = self.tls.or_else(|| incoming.map(|s| tls_mode(s.security))).ok_or(missing)?;
        let smtp = if self.receive_only {
            None
        } else if let Some(smtp) = self.smtp {
            if !inbox_engine::same_server(&smtp.host, &host) {
                return Err(super::tiers::OUTGOING_IN_THE_APP);
            }
            Some(SmtpServer { chosen: true, ..smtp })
        } else {
            found.and_then(|d| d.smtp.first()).filter(|_| outgoing_source.is_some()).map(|s| {
                discovery_source = discovery_source.or(outgoing_source);
                SmtpServer { host: s.host.clone(), port: s.port, tls: tls_mode(s.security), chosen: true }
            })
        };
        let used = json!({
            "answer": "Connected",
            "imap": { "host": host, "port": port, "tls": tls },
            "smtp": smtp.as_ref().map(|s| json!({"host": s.host, "port": s.port, "tls": s.tls})),
            "discovery_source": discovery_source
        });
        let connection = ImapInput { name: self.name, user: self.user, password: self.password, host, port, tls,
            test_ca: None, fixture_secret_file: false, smtp, receive_only: self.receive_only };
        let account = match self.identity {
            Some(identity) => AccountInput::ImapWithIdentity { connection, identity },
            None => AccountInput::Imap(connection),
        };
        Ok((account, used))
    }
}

pub(super) async fn add_imap(served: &crate::http::Served, args: &Value) -> Value {
    use super::tools::{fault_words, ok, refusal};
    use inbox_api::{Answer, Command};
    let Ok(request) = ImapRequest::deserialize(args) else { return refusal("Invalid IMAP settings.") };
    // A domain one letter from a provider's may be anybody's: neither asked for its servers nor sent
    // the password, unless the server is named.
    if let Some(why) = request.slip() {
        return refusal(&why);
    }
    let found = if request.needs_lookup() && let Some(address) = request.address() {
        match super::ask(served, Command::Discover { address: address.to_owned() }).await {
            Ok(Answer::Discovered(d)) => Some(d),
            Err(fault) => return refusal(fault_words(&fault)),
            _ => return refusal("Aplos Mail couldn't read the discovered settings."),
        }
    } else { None };
    let (account, used) = match request.resolve(found) {
        Ok(resolved) => resolved,
        Err(why) => return refusal(why),
    };
    match super::ask(served, Command::Add(account)).await {
        Ok(Answer::Connected) => ok(used),
        Err(fault) => refusal(fault_words(&fault)),
        _ => refusal("Aplos Mail couldn't confirm the account was added."),
    }
}

/// A Google OAuth client from its ID and secret; never a downloaded file's path.
fn add_google_client(arguments: &Value) -> Value {
    json!({ "AddGoogleClient": {
        "name": arguments["name"],
        "source": { "Parts": { "client_id": arguments["client_id"], "secret": arguments["secret"] } },
        "domain": optional(arguments, "domain"),
        "api_base": Value::Null
    }})
}

/// An optional argument, as the engine's `Option` fields take it: null when left out.
fn optional(arguments: &Value, key: &str) -> Value {
    match arguments.get(key) {
        Some(value) => value.clone(),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::{Discovery, DiscoverySource, ProviderKind, Security, ServerSetting, SignIn, UsernameForm};

    #[test]
    fn a_mistyped_domain_is_asked_about_before_anything_goes_there() -> Result<(), Box<dyn std::error::Error>> {
        let mut args = json!({"name":"Test User","user":"user@gmial.com","password":"fixture"});
        assert!(ImapRequest::deserialize(&args)?.slip().is_some_and(|w| w.contains("gmail.com")));
        args["host"] = json!("mail.gmial.com");
        assert_eq!(ImapRequest::deserialize(&args)?.slip(), None, "the server is named");
        assert_eq!(ImapRequest::deserialize(&json!({"name":"Test User","user":"user@gmail.com","password":"fixture"}))?.slip(), None);
        Ok(())
    }

    #[test]
    fn a_published_smtp_record_does_not_turn_an_imap_guess_into_a_server() -> Result<(), Box<dyn std::error::Error>> {
        let server = |host: &str, port| ServerSetting { host: host.into(), port, security: Security::Implicit, username: UsernameForm::Address };
        let found = Discovery {
            address: "me@custom.example".into(), provider: ProviderKind::Imap, provider_id: None, provider_name: None,
            sign_in: SignIn::Password { app_password: None }, imap: vec![server("imap.custom.example",993)],
            smtp: vec![server("out.example",8465)], source: DiscoverySource::Guess, smtp_source: Some(DiscoverySource::Srv),
            complete: true, reason: Some("notFound"),
        };
        let mut args = json!({"name":"Test","user":"me@custom.example","password":"fixture"});
        assert!(ImapRequest::deserialize(&args)?.resolve(Some(found.clone())).is_err());
        args["host"] = json!("manual.example");
        args["port"] = json!(143);
        args["tls"] = json!("Starttls");
        let (_, used) = ImapRequest::deserialize(&args)?.resolve(Some(found))?;
        assert_eq!(used["imap"], json!({"host":"manual.example","port":143,"tls":"Starttls"}));
        assert_eq!(used["smtp"], json!({"host":"out.example","port":8465,"tls":"Implicit"}));
        assert_eq!(used["discovery_source"], "Srv");
        assert!(used.get("password").is_none());
        Ok(())
    }
}
