//! The service's requests for the open desktop (/api/desktop/next, /api/desktop/reply): what the
//! system says about notifications, opening at login and email links; setting the login item;
//! asking for email links; resetting the appearance; showing a mailbox or saved search; signing
//! an account in again. The service hands out one request at a time and waits on its answer; the
//! worker waits on a thread of its own, wakes the window, and posts back what the window did. A
//! request run here is run once: the service never hands it out twice, and nothing is kept to
//! replay.

use serde_json::{Value, json};

use super::*;

/// The service's paths.
const NEXT: &str = "/api/desktop/next";
const REPLY: &str = "/api/desktop/reply";
/// How long the worker waits after a service that couldn't answer, at first and at most.
const BACKOFF: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

/// One request the service is waiting on.
struct Ask {
    id: u64,
    name: String,
    arguments: Value,
    expires_ms: u64,
}

/// The window's answer to one request.
struct Told {
    id: u64,
    result: Result<Value, String>,
}

/// The worker thread: one blocking call at a time, waking the window when a request comes and
/// posting the window's answer.
struct Link {
    /// The requests, as the worker takes them from the service.
    next: std::sync::mpsc::Receiver<Ask>,
    /// The window's answers, which the worker posts back.
    reply: std::sync::mpsc::Sender<Told>,
}

impl Link {
    fn start(profile: &std::path::Path, wake: Arc<dyn Fn() + Send + Sync>) -> Option<Link> {
        use inbox_server::local::call;
        let (next, next_rx) = std::sync::mpsc::channel::<Ask>();
        let (reply, reply_rx) = std::sync::mpsc::channel::<Told>();
        let profile = profile.to_path_buf();
        let work = move || {
            let mut backoff = BACKOFF;
            loop {
                if matches!(reply_rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)) { return; }
                let asked = match call(&profile, "GET", NEXT, None) {
                    Ok(asked) => asked,
                    Err(_) => {
                        if !wait(&reply_rx, backoff) {
                            return;
                        }
                        backoff = (backoff * 2).min(BACKOFF_MAX);
                        continue;
                    }
                };
                let (Some(id), Some(name)) = (asked["id"].as_u64(), asked["name"].as_str()) else { continue };
                let ask = Ask { id, expires_ms: asked["expires_ms"].as_u64().unwrap_or(0), name: name.to_owned(), arguments: asked.get("arguments").cloned().unwrap_or(Value::Null) };
                if next.send(ask).is_err() {
                    return;
                }
                wake();
                let Ok(told) = reply_rx.recv() else { return };
                let body = match told.result {
                    Ok(result) => json!({ "id": told.id, "result": result }),
                    Err(why) => json!({ "id": told.id, "error": why }),
                };
                match call(&profile, "POST", REPLY, Some(&body)) {
                    Ok(_) => backoff = BACKOFF,
                    Err(_) => {
                        if !wait(&reply_rx, backoff) {
                            return;
                        }
                        backoff = (backoff * 2).min(BACKOFF_MAX);
                    }
                }
            }
        };
        std::thread::Builder::new().name("inbox-native-control".into()).spawn(work).ok()?;
        Some(Link { next: next_rx, reply })
    }
}

/// Waits out a service that couldn't answer; false once the app has gone (its end is closed).
fn wait(reply: &std::sync::mpsc::Receiver<Told>, backoff: Duration) -> bool {
    !matches!(reply.recv_timeout(backoff), Err(std::sync::mpsc::RecvTimeoutError::Disconnected))
}

/// What the system says about notifications, as the tool names it.
fn notification(permission: inbox_mac::Permission) -> &'static str {
    use inbox_mac::Permission;
    match permission {
        Permission::Unknown => "unknown",
        Permission::Allowed => "allowed",
        Permission::Refused => "refused",
        Permission::Unavailable => "unavailable",
    }
}

/// Whether the app opens at login, as the system's Login Items list says.
fn login(item: inbox_mac::LoginItem) -> &'static str {
    use inbox_mac::LoginItem;
    match item {
        LoginItem::Off => "off",
        LoginItem::On => "on",
        LoginItem::NeedsApproval => "needs_approval",
        LoginItem::Unavailable => "unavailable",
    }
}

/// Which app opens email links: this one, the other's name, or unknown.
fn mail_app(links: &inbox_mac::MailLinks) -> String {
    use inbox_mac::MailLinks;
    match links {
        MailLinks::Unknown => "unknown".to_owned(),
        MailLinks::Inbox => "Aplos Mail".to_owned(),
        MailLinks::Other(app) => app.clone(),
    }
}

/// The system settings the tool reads, as Settings shows them (the last read: opening at login
/// and email links are asked of the system on a thread of their own).
fn settings(s: &App) -> Value {
    let mac = s.mac();
    json!({
        "notifications": notification(mac.permission),
        "open_at_login": login(mac.login),
        "default_mail_app": mail_app(&mac.mail_links),
    })
}

/// The visible scope and band, plus the live selection (an unopened preview is only a cursor).
fn current_view(mail: &Mail) -> Value {
    use crate::mail::Item;
    let finder = mail.finder();
    let search = finder.filter(|f| f.split.is_none());
    let scope = mail.band_scope();
    let split = if search.is_some() { None } else {
        mail.tabs().into_iter().find(|t| t.active).and_then(|t| match t.event {
            Event::SetTab(id) => Some(id.to_owned()),
            Event::Split(crate::mail::splits::Act::Open(id)) => Some(id),
            _ => None,
        })
    };
    let cursor = if finder.is_none() && mail.in_drafts() && mail.list_shown() {
        mail.draft_rows().get(mail.draft_at()).map(|d| json!({"kind":"draft","account":d.account,"id":d.id}))
    } else if finder.is_none() && mail.in_scheduled() {
        mail.scheduled().get(mail.sched_at()).map(|s| json!({"kind":"scheduled","id":s.id}))
    } else {
        mail.cursor().map(|item| match item {
            Item::Thread(key) => json!({"kind":"conversation","account":key.account,"id":key.id}),
            Item::Stack(id) => json!({"kind":"stack","id":id}),
            Item::Sender(id) => json!({"kind":"sender","id":id}),
            Item::More(id) => json!({"kind":"more","id":id}),
        })
    };
    json!({
        "mailbox":scope.mailbox_id(), "account":mail.directory().account_of(scope).map(|a| &a.info.id),
        "split":split, "open":mail.open_key(), "query":search.map(|f| &f.query),
        "search_everywhere":search.map(|f| f.everywhere), "cursor":cursor,
        "picked":mail.picked(), "picked_all":mail.picking_everything(), "picked_except":mail.pick_exceptions()
    })
}

/// Runs one request with the window's own state. An error is what the agent is told; a result
/// says only what was done or asked for, never that the system agreed.
fn run(s: &mut App, name: &str, arguments: &Value, tx: &mut rune::Tx) -> Result<Value, String> {
    if (s.headless || s.profile_is_test()) && matches!(name, "set_open_at_login" | "request_default_mail_app" | "sign_in_again" | "latest_sign_in") {
        return Err("This action needs the person's foreground desktop.".into());
    }
    match name {
        "open_split" => {
            let id = arguments["id"].as_str().unwrap_or_default();
            if !s.mail.labels().splits.iter().any(|split| split.id == id) { return Err("No saved split with that id.".into()); }
            s.send(Event::Split(crate::mail::splits::Act::Open(id.to_owned())), tx);
            if s.mail.split_shown().is_none_or(|split| split.id != id) { return Err("The split could not be shown in this mailbox.".into()); }
            Ok(json!({"split":id}))
        }
        "latest_sign_in" => {
            if !cfg!(target_os = "macos") || cfg!(debug_assertions) && std::env::var_os("INBOX_TEST_ALERT_PNG").is_some() {
                return Err("Sharing a sign-in needs a live approval dialog on this Mac.".into());
            }
            let found = s.mail.signins();
            let Some(item) = found.first() else { return Ok(json!({"sign_in":null})); };
            let sign = &item.sign;
            let client = arguments["client"].as_str().ok_or("Missing client identity.")?;
            let host = sign.link.as_deref().and_then(inbox_core::signin::host);
            let detail = format!("Allow {client} to use this sign-in from account {}? Destination: {}.", item.key.account, host.unwrap_or("one-time code"));
            if inbox_mac::ask("Share this sign-in once?", &detail, &["Cancel", "Share Once"]) != Some(1) {
                return Err("The sign-in was not shared.".to_owned());
            }
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
            if now >= sign.ends.max(0) as u128 { return Err("This sign-in expired.".to_owned()); }
            Ok(json!({"sign_in":{"account":item.key.account,"conversation":item.key.id,"service":sign.service,
                "code":sign.code,"link":sign.link,"expires_ms":sign.ends}}))
        }
        "get_system_settings" => Ok(settings(s)),
        "set_open_at_login" => {
            let enabled = arguments.get("enabled").and_then(Value::as_bool).ok_or_else(|| "The request didn't say whether to open at login.".to_owned())?;
            s.set_mac(crate::native::MacChange::Login(enabled), tx);
            // The system sets it on a thread of its own and may still need the person's approval.
            Ok(json!({ "requested": true }))
        }
        "request_default_mail_app" => {
            // The system asks the person to confirm, and answers on a thread of its own.
            #[cfg(target_os = "macos")]
            s.set_mac(crate::native::MacChange::UseForMailLinks, tx);
            #[cfg(target_os = "macos")]
            return Ok(json!({ "requested": true }));
            #[cfg(not(target_os = "macos"))]
            return Err("This system has no default mail app setting to request.".to_owned());
        }
        "reset_appearance" => {
            s.send(Event::ResetAppearance, tx);
            Ok(json!({ "reset": true }))
        }
        "open_mailbox" => {
            let mailbox = arguments.get("mailbox").and_then(Value::as_str).ok_or_else(|| "The request named no mailbox.".to_owned())?;
            let Some(scope) = s.mail.scope_of_place(mailbox) else { return Err("No mailbox with that id.".to_owned()) };
            s.send(Event::SetScope(scope), tx);
            Ok(json!({ "mailbox": s.mail.place().mailbox }))
        }
        "current_view" => Ok(current_view(&s.mail)),
        "current_mailbox" => Ok(json!({ "mailbox": s.mail.place().mailbox })),
        "sign_in_again" => {
            let account = arguments.get("account").and_then(Value::as_str).ok_or_else(|| "The request named no account.".to_owned())?;
            if !s.mail.directory().accounts.iter().any(|a| a.info.name == account || a.info.id == account) {
                return Err("No account with that id.".to_owned());
            }
            if s.accounts.form.busy() {
                return Err("The account sheet is already open.".to_owned());
            }
            s.account(Action::SignInAgain(account.to_owned()), tx);
            // The person finishes the sign-in in the app (or on its page).
            Ok(json!({ "requested": true }))
        }
        other => Err(format!("The open desktop doesn't know {other}.")),
    }
}

/// The service's requests for the open desktop, run between frames.
#[derive(Default)]
pub(super) struct NativeControl {
    link: Option<Link>,
    /// No new worker before then, after one couldn't be started.
    retry: Option<Instant>,
}

/// Takes the service's requests and answers them with the window's state. False where there is
/// no service to ask. A request that changes the system needs the person's own desktop
/// (`run`), so a headless or test run answers that one with its reason instead.
pub(super) fn tick(s: &mut App, tx: &mut rune::Tx) -> bool {
    if !s.engine.as_ref().is_some_and(Mailer::remote) {
        return false;
    }
    if s.native_control.link.is_none() {
        if s.native_control.retry.is_some_and(|at| Instant::now() < at) {
            return false;
        }
        let wake = s.wake_up();
        s.native_control.link = Link::start(s.profile_path(), wake);
        s.native_control.retry = s.native_control.link.is_none().then(|| Instant::now() + BACKOFF);
    }
    let mut asks = Vec::new();
    if let Some(link) = &s.native_control.link {
        while let Ok(ask) = link.next.try_recv() {
            asks.push(ask);
        }
    }
    let mut changed = false;
    for ask in asks {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
        let result = if now >= u128::from(ask.expires_ms) {
            Err("The request expired before the desktop could apply it.".to_owned())
        } else { run(s, &ask.name, &ask.arguments, tx) };
        changed |= result.is_ok();
        let told = Told { id: ask.id, result };
        if s.native_control.link.as_ref().is_none_or(|link| link.reply.send(told).is_err()) {
            s.native_control.link = None;
            s.native_control.retry = None;
        }
    }
    changed
}
