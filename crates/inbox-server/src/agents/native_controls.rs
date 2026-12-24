//! Operations that require the foreground application or a system-owned dialog. A request
//! lives only until the waiting call ends; a delivered operation is never handed out twice.
use super::{
    Tier,
    catalog::{Action, Spec, object},
};
use crate::http::{self, Arrival, Served};
use axum::body::Body;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use ring::rand::{SecureRandom as _, SystemRandom};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, oneshot};

pub(super) fn commands() -> Vec<Spec> {
    let command = |group, name, description, tier, confirm, schema| Spec { group, name, description, tier, confirm, schema, action: Action::Desktop };
    let empty = || object(json!({}), &[]);
    vec![
        command(
            "General",
            "get_system_settings",
            "Read notification permission, login item and default mail app state from the open desktop.",
            Tier::Read,
            false,
            empty(),
        ),
        command(
            "General",
            "set_open_at_login",
            "Ask this desktop to set its system login item; the OS may still require approval.",
            Tier::Manage,
            false,
            object(json!({"enabled":{"type":"boolean"}}), &["enabled"]),
        ),
        command(
            "General",
            "request_default_mail_app",
            "Ask the operating system to use Aplos Mail for email links. The person confirms any system dialog.",
            Tier::Manage,
            false,
            empty(),
        ),
        command("Mail", "latest_sign_in", "Ask the person in the open Aplos Mail window to share the newest unexpired sign-in shown in the strip. Returns the code and/or destination only after approval for this request.", Tier::Manage, false, empty()),
        command("Appearance", "reset_appearance", "Restore Aplos Mail's appearance defaults in the open desktop.", Tier::Manage, true, empty()),
        command("Views", "current_view", "Read the live desktop mailbox, selected split, open conversation, search, cursor and picked rows. Call this first for ‘here’, ‘this inbox’ or ‘get me to zero’.", Tier::Read, false, empty()),
        command("Views", "current_mailbox", "Read the open desktop's mailbox scope.", Tier::Read, false, empty()),
        command(
            "Views",
            "open_mailbox",
            "Show a mailbox in the open desktop. Use an id from list_mailboxes.",
            Tier::Manage,
            false,
            object(json!({"mailbox":{"type":"string","minLength":1,"maxLength":512}}), &["mailbox"]),
        ),
        command(
            "Accounts",
            "sign_in_again",
            "Begin sign-in again for an existing account in the open app. The person finishes the sign-in there.",
            Tier::Manage,
            false,
            object(json!({"account":{"type":"string","minLength":1,"maxLength":256}}), &["account"]),
        ),
    ]
}

#[derive(Default)]
pub(crate) struct Desktop {
    slot: Mutex<Option<Request>>,
    ready: Notify,
}

struct Request {
    id: u64,
    deadline: Instant,
    message: Option<Value>,
    answer: oneshot::Sender<Result<Value, String>>,
}

impl Desktop {
    pub(super) async fn request(&self, name: &str, args: &Value) -> Result<Value, String> {
        let mut random = [0u8; 8];
        SystemRandom::new().fill(&mut random).map_err(|_| "Couldn't start a desktop request.")?;
        let id = u64::from_le_bytes(random);
        let (answer, rx) = oneshot::channel();
        let wait = Duration::from_secs(if name == "latest_sign_in" { 60 } else { 10 });
        let expires_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64 + wait.as_millis() as u64;
        {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if slot.as_ref().is_some_and(|r| r.deadline > Instant::now() && !r.answer.is_closed()) {
                return Err("Another desktop operation is pending.".into());
            }
            *slot = Some(Request {
                id,
                deadline: Instant::now() + wait,
                message: Some(json!({"id":id,"name":name,"arguments":args,"expires_ms":expires_ms})),
                answer,
            });
        }
        self.ready.notify_one();
        if let Ok(Ok(result)) = tokio::time::timeout(wait, rx).await {
            return result;
        }
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|r| r.id == id)
            && let Some(request) = slot.take()
            && request.message.is_some()
        {
            return Err("No open desktop received this request.".into());
        }
        Err("The desktop did not confirm the result. Check its current state before retrying.".into())
    }

    fn take(&self) -> Option<Value> {
        self.slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .filter(|r| r.deadline > Instant::now() && !r.answer.is_closed())
            .and_then(|r| r.message.take())
    }
}

pub(super) async fn next(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(res) = http::allow_local(&served, &method, &headers, &at).await {
        return res;
    }
    let Some(agents) = super::agents() else { return http::empty(StatusCode::NOT_FOUND) };
    let next = async {
        loop {
            if let Some(msg) = agents.desktop.take() {
                return msg;
            }
            agents.desktop.ready.notified().await;
        }
    };
    let msg = tokio::time::timeout(Duration::from_secs(3), next).await.unwrap_or_else(|_| json!({}));
    http::json(StatusCode::OK, &msg)
}

pub(super) async fn reply(
    State(served): State<Arc<Served>>,
    method: Method,
    headers: HeaderMap,
    Extension(at): Extension<Arrival>,
    body: Body,
) -> Response {
    if let Err(res) = http::allow_local(&served, &method, &headers, &at).await {
        return res;
    }
    let Some(agents) = super::agents() else { return http::empty(StatusCode::NOT_FOUND) };
    let bytes = match http::read(body, 4 * 1024 * 1024, Duration::from_secs(5)).await {
        Ok(b) => b,
        Err(res) => return res,
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else { return http::empty(StatusCode::BAD_REQUEST) };
    let Some(id) = v["id"].as_u64() else { return http::empty(StatusCode::BAD_REQUEST) };
    let answer = if let Some(err) = v["error"].as_str() {
        Err(err.to_owned())
    } else if let Some(result) = v.get("result") {
        Ok(result.clone())
    } else {
        return http::empty(StatusCode::BAD_REQUEST);
    };
    let mut slot = agents.desktop.slot.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|r| r.id == id && r.message.is_none())
        && let Some(r) = slot.take()
    {
        let _closed = r.answer.send(answer);
        http::json(StatusCode::OK, &json!({}))
    } else {
        http::empty(StatusCode::NOT_FOUND)
    }
}
