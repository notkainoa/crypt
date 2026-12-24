//! Linux desktop notifications over the session bus's `org.freedesktop.Notifications` interface.
//!
//! One worker thread owns the bus connection: it answers availability checks, posts and closes
//! notifications, and forwards the daemon's `ActionInvoked` and `NotificationClosed` signals. The
//! worker starts on first use; without a session bus it exits, and posts report failure.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use futures_util::StreamExt as _;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zbus::message::Type;
use zbus::{Connection, MatchRule, Message, MessageStream, Proxy, Variant};

use crate::{NotifyClick, NotifyMessage, NotifyPermission};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const APP_NAME: &str = "Aplos Mail";
const APP_ICON: &str = "me.kainoa.aplos";
/// How long `post` waits for the worker's answer before reporting failure.
const REPLY_TIMEOUT: Duration = Duration::from_millis(1500);

const ALLOWED: u8 = NotifyPermission::Allowed as u8;
const UNAVAILABLE: u8 = NotifyPermission::Unavailable as u8;

type ClickHandler = Arc<dyn Fn(NotifyClick) + Send + Sync>;

/// Cached result of the last availability check, as a `NotifyPermission` discriminant.
static PERMISSION: AtomicU8 = AtomicU8::new(NotifyPermission::Unknown as u8);
/// The click handler registered by `on_click`.
static CLICK: Mutex<Option<ClickHandler>> = Mutex::new(None);

enum Command {
    Refresh,
    Post(NotifyMessage, mpsc::Sender<bool>),
    Remove(Vec<String>),
}

/// A notification the daemon is showing, by the id it returned from `Notify`.
struct Shown {
    id: String,
    info: Vec<(String, String)>,
}

pub(crate) fn permission() -> NotifyPermission {
    match PERMISSION.load(Ordering::Relaxed) {
        ALLOWED => NotifyPermission::Allowed,
        UNAVAILABLE => NotifyPermission::Unavailable,
        _ => NotifyPermission::Unknown,
    }
}

pub(crate) fn refresh() {
    if let Some(worker) = worker() {
        let _ = worker.send(Command::Refresh);
    }
}

pub(crate) fn post(msg: &NotifyMessage) -> bool {
    let Some(worker) = worker() else {
        return false;
    };
    let (reply, answer) = mpsc::channel();
    if worker.send(Command::Post(msg.clone(), reply)).is_err() {
        return false;
    }
    matches!(answer.recv_timeout(REPLY_TIMEOUT), Ok(true))
}

pub(crate) fn remove(ids: &[&str]) {
    if let Some(worker) = worker() {
        let ids = ids.iter().map(|id| (*id).to_owned()).collect();
        let _ = worker.send(Command::Remove(ids));
    }
}

pub(crate) fn on_click(f: impl Fn(NotifyClick) + Send + Sync + 'static) {
    if let Ok(mut click) = CLICK.lock() {
        *click = Some(Arc::new(f));
    }
    let _ = worker();
}

/// The worker's command channel, starting the worker on first use.
fn worker() -> Option<&'static UnboundedSender<Command>> {
    static WORKER: OnceLock<Option<UnboundedSender<Command>>> = OnceLock::new();
    WORKER.get_or_init(start).as_ref()
}

fn start() -> Option<UnboundedSender<Command>> {
    let (worker, commands) = unbounded_channel();
    std::thread::Builder::new()
        .name("inbox-notify".to_owned())
        .spawn(move || run(commands))
        .ok()?;
    Some(worker)
}

fn run(commands: UnboundedReceiver<Command>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        return;
    };
    runtime.block_on(serve(commands));
}

async fn serve(mut commands: UnboundedReceiver<Command>) {
    let Ok(conn) = Connection::session().await else {
        set_permission(NotifyPermission::Unavailable);
        return;
    };
    set_permission(check_permission(&conn).await);

    let Ok(rule) = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(NAME)
        .interface(NAME)
        .path(PATH)
        .build()
    else {
        set_permission(NotifyPermission::Unavailable);
        return;
    };
    let Ok(proxy) = Proxy::new(&conn, NAME, PATH, NAME).await else {
        set_permission(NotifyPermission::Unavailable);
        return;
    };
    let Ok(mut signals) = MessageStream::for_match_rule(rule, &conn, None).await else {
        set_permission(NotifyPermission::Unavailable);
        return;
    };

    let mut shown: HashMap<u32, Shown> = HashMap::new();
    let mut by_id: HashMap<String, u32> = HashMap::new();

    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Refresh) => set_permission(check_permission(&conn).await),
                Some(Command::Post(msg, reply)) => {
                    let posted = post_one(&proxy, &msg, &mut shown, &mut by_id).await;
                    let _ = reply.send(posted);
                }
                Some(Command::Remove(to_close)) => {
                    close(&proxy, to_close, &mut shown, &mut by_id).await;
                }
                None => return,
            },
            signal = signals.next() => match signal {
                Some(Ok(message)) => click_or_close(&message, &mut shown, &mut by_id),
                // A message the stream could not read; the connection carries on.
                Some(Err(_)) => {}
                None => return,
            },
        }
    }
}

fn set_permission(state: NotifyPermission) {
    PERMISSION.store(state as u8, Ordering::Relaxed);
}

async fn check_permission(conn: &Connection) -> NotifyPermission {
    let Ok(bus) = zbus::fdo::DBusProxy::new(conn).await else {
        return NotifyPermission::Unavailable;
    };
    let Ok(name) = zbus::names::BusName::try_from(NAME) else {
        return NotifyPermission::Unavailable;
    };
    if matches!(bus.name_has_owner(name).await, Ok(true)) {
        return NotifyPermission::Allowed;
    }
    match bus.list_activatable_names().await {
        Ok(names) if names.iter().any(|name| name.as_str() == NAME) => NotifyPermission::Allowed,
        _ => NotifyPermission::Unavailable,
    }
}

/// Calls `Notify`, tracking the daemon's id so a later post replaces the same notification and
/// clicks and closes find it.
async fn post_one(
    proxy: &Proxy<'_>,
    msg: &NotifyMessage,
    shown: &mut HashMap<u32, Shown>,
    by_id: &mut HashMap<String, u32>,
) -> bool {
    let replaces_id = by_id.get(&msg.id).copied().unwrap_or(0);
    let mut actions: Vec<String> = Vec::with_capacity(2 + msg.actions.len() * 2);
    actions.push("default".to_owned());
    actions.push("Open".to_owned());
    for (id, label) in &msg.actions {
        actions.push(id.clone());
        actions.push(label.clone());
    }
    let hints: HashMap<&str, Variant<'_>> = HashMap::from([
        ("desktop-entry", Variant::from(APP_ICON)),
        ("category", Variant::from("email.arrived")),
    ]);
    let args = (
        APP_NAME,
        replaces_id,
        APP_ICON,
        msg.title.as_str(),
        msg.body.as_str(),
        actions,
        hints,
        -1i32,
    );
    let Ok(dbus_id) = proxy.call::<_, _, u32>("Notify", &args).await else {
        return false;
    };
    if dbus_id == 0 {
        return false;
    }
    if let Some(previous) = by_id.insert(msg.id.clone(), dbus_id)
        && previous != dbus_id
    {
        shown.remove(&previous);
    }
    shown.insert(dbus_id, Shown { id: msg.id.clone(), info: msg.info.clone() });
    true
}

async fn close(
    proxy: &Proxy<'_>,
    to_close: Vec<String>,
    shown: &mut HashMap<u32, Shown>,
    by_id: &mut HashMap<String, u32>,
) {
    for id in to_close {
        let Some(dbus_id) = by_id.remove(&id) else {
            continue;
        };
        shown.remove(&dbus_id);
        let _ = proxy.call::<_, _, ()>("CloseNotification", &(dbus_id,)).await;
    }
}

/// Turns the daemon's signals into a click or cleanup for the notifications we track.
fn click_or_close(message: &Message, shown: &mut HashMap<u32, Shown>, by_id: &mut HashMap<String, u32>) {
    match message.header().member().map(|member| member.as_str()) {
        Some("ActionInvoked") => {
            let Ok((dbus_id, key)) = message.body().deserialize::<(u32, String)>() else {
                return;
            };
            let Some(notification) = shown.get(&dbus_id) else {
                return;
            };
            let click = NotifyClick {
                id: notification.id.clone(),
                action: if key == "default" { None } else { Some(key) },
                info: notification.info.clone(),
            };
            let handler = CLICK.lock().ok().and_then(|handler| handler.as_ref().cloned());
            if let Some(handler) = handler {
                handler(click);
            }
        }
        Some("NotificationClosed") => {
            let Ok((dbus_id, _)) = message.body().deserialize::<(u32, u32)>() else {
                return;
            };
            if let Some(notification) = shown.remove(&dbus_id) {
                by_id.remove(&notification.id);
            }
        }
        _ => {}
    }
}
