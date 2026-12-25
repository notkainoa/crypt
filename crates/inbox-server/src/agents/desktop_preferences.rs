//! One writer for desktop choices. The UI imports old choices with seed; thereafter
//! every writer submits only changed keys. Readers wake after the replacement succeeds.
use super::catalog::{self, Action};
use crate::http::{self, Arrival, Served};
use axum::{
    body::Body,
    extract::{Extension, Query, State},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use inbox_core::settings::{Badge, Theme};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, watch};

const LIMIT: usize = 512 * 1024;
const UNREADABLE: &str = "Aplos Mail couldn't read its saved desktop preferences.";
const UNSAVED: &str = "Aplos Mail couldn't save its desktop preferences.";
const NO_THEME: &str = "No theme with that id; list_themes lists them.";

#[derive(Clone, Default, Serialize, Deserialize)]
struct Snapshot {
    revision: u64,
    values: BTreeMap<String, Value>,
}

impl Snapshot {
    /// An old true only means enabled: until the desktop seeds its more precise choice,
    /// report Important. Keep the boolean on disk so a later seed can recover All unread.
    fn wire(&self) -> Value {
        let mut result = json!(self);
        if let Some(enabled) = self.values.get("badge").and_then(Value::as_bool) {
            result["values"]["badge"] = json!(Badge::from_flags(enabled, false));
        }
        // A shortcut set kept here under a retired name ("crypt") is the one it opens as.
        if let Some(preset) = self.values.get("keybindings_preset").and_then(|v| serde_json::from_value::<inbox_core::KeymapPreset>(v.clone()).ok()) {
            result["values"]["keybindings_preset"] = json!(preset.id());
        }
        result
    }
}

pub(crate) struct Preferences {
    file: PathBuf,
    /// The person's own theme files (`inbox_core::themes::folder`), which a chosen theme must name.
    themes: PathBuf,
    state: Mutex<Result<Snapshot, &'static str>>,
    revision: watch::Sender<u64>,
}

impl Preferences {
    pub(super) fn open(profile: &Path) -> Self {
        let file = profile.join("desktop-preferences.json");
        let snapshot = match std::fs::read(&file) {
            Ok(bytes) if bytes.len() <= LIMIT => serde_json::from_slice::<Snapshot>(&bytes).map_err(|_| UNREADABLE),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Snapshot::default()),
            _ => Err(UNREADABLE),
        };
        let (revision, _) = watch::channel(snapshot.as_ref().map_or(0, |s| s.revision));
        Self { file, themes: inbox_core::themes::folder(profile), revision, state: Mutex::new(snapshot) }
    }

    pub(super) fn themes(&self) -> &Path {
        &self.themes
    }

    pub(super) async fn snapshot(&self) -> Result<Value, &'static str> {
        self.state.lock().await.as_ref().map(Snapshot::wire).map_err(|e| *e)
    }

    pub(crate) async fn splits(&self) -> Result<Vec<inbox_api::SavedSplit>, &'static str> {
        let state = self.state.lock().await;
        match state.as_ref().map_err(|e| *e)?.values.get("splits") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| UNREADABLE),
            None => Ok(vec![]),
        }
    }

    pub(super) async fn update(&self, patch: &Value, only_unset: bool) -> Result<Value, &'static str> {
        let fields = patch.as_object().ok_or("Expected an object of desktop preferences.")?;
        let mut locked = self.state.lock().await;
        let current = locked.as_mut().map_err(|e| *e)?;
        let mut next = current.clone();
        // A desktop from before themes kept no theme here: its accent moved with its new
        // default theme, so a seed naming a theme brings its accent too.
        let theme_arrives = only_unset && fields.contains_key("theme") && !current.values.contains_key("theme");
        // A desktop whose choices never arrived (0.1.0 (670) sent two this service didn't know, and
        // all of them were turned down) has newer ones than those kept here from before. Only
        // "Keep" for sign-in mail stays whoever chose it: mail kept too long costs nothing.
        let desktop_newer = only_unset && fields.contains_key("fold_senders") && !current.values.contains_key("fold_senders");
        for (name, value) in fields {
            let kept = name == "auto_archive_signin_codes" && current.values.get(name) == Some(&json!(false));
            if only_unset
                && let Some(stored) = next.values.get(name)
                && !(theme_arrives && name == "accent")
                && (!desktop_newer || kept)
            {
                // A legacy disabled badge stays off. For an enabled badge the desktop
                // kept the Important/All bit locally. A newer explicit choice always wins.
                if name == "badge"
                    && let Some(enabled) = stored.as_bool()
                    && let Ok(choice) = serde_json::from_value::<Badge>(value.clone())
                {
                    next.values.insert(name.clone(), json!(Badge::from_flags(enabled, choice == Badge::All)));
                }
                continue;
            }
            let rule = catalog::commands().iter().find(|s| matches!(s.action, Action::Preference {key,write:true,..} if key == name));
            let Some(rule) = rule else {
                // One choice this service is too old to know doesn't keep the others out.
                if only_unset {
                    continue;
                }
                return Err("Unknown desktop preference.");
            };
            let valid = catalog::matches_schema(value, &rule.schema["properties"]["value"])
                && match name.as_str() {
                    "splits" => value.as_array().is_some_and(|items| {
                        let mut ids = std::collections::HashSet::new();
                        items.iter().all(|item| ids.insert(item["id"].as_str()))
                    }),
                    "signatures" => value
                        .as_object()
                        .is_some_and(|map| map.keys().all(|address| !address.is_empty() && address == &address.trim().to_lowercase())),
                    _ => true,
                };
            if valid && !only_unset && name == "theme" && !self.theme_exists(value.as_str().unwrap_or_default()) {
                return Err(NO_THEME);
            }
            if !valid {
                // A malformed legacy collection must not prevent other keys from attaching.
                if only_unset {
                    continue;
                }
                return Err("Invalid desktop preference.");
            }
            let stored_value = if name == "theme" {
                value.as_str().and_then(Theme::from_id).map_or_else(|| value.clone(), |t| json!(t.id()))
            } else {
                value.clone()
            };
            next.values.insert(name.clone(), stored_value);
        }
        if next.values == current.values {
            return Ok(current.wire());
        }
        next.revision = current.revision.checked_add(1).ok_or(UNSAVED)?;
        let bytes = serde_json::to_vec(&next).map_err(|_| UNSAVED)?;
        if bytes.len() > LIMIT {
            return Err("The desktop preferences are too large.");
        }
        // No await between replacement and publication: cancelling an HTTP request cannot
        // commit to disk while leaving the running process on an older revision.
        save(&self.file, &bytes).map_err(|_| UNSAVED)?;
        *current = next;
        self.revision.send_replace(current.revision);
        Ok(current.wire())
    }

    /// A built-in's id, or a user theme file that reads without a problem.
    fn theme_exists(&self, id: &str) -> bool {
        Theme::from_id(id).is_some() || super::theme_controls::load(&self.themes, id).is_ok()
    }
}

fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    inbox_platform::atomic_replace(&tmp, path)
}

#[derive(Deserialize)]
pub(super) struct Since {
    after: Option<u64>,
}

pub(super) async fn get(
    State(served): State<Arc<Served>>,
    method: Method,
    headers: HeaderMap,
    Extension(at): Extension<Arrival>,
    Query(since): Query<Since>,
) -> Response {
    if let Err(res) = http::allow_local(&served, &method, &headers, &at).await {
        return res;
    }
    let Some(agents) = super::agents() else { return http::empty(StatusCode::NOT_FOUND) };
    let mut changes = agents.preferences.revision.subscribe();
    if since.after == Some(*changes.borrow_and_update()) {
        let _elapsed = tokio::time::timeout(Duration::from_secs(3), changes.changed()).await;
    }
    match agents.preferences.snapshot().await {
        Ok(v) => http::json(StatusCode::OK, &v),
        Err(why) => http::error(StatusCode::INTERNAL_SERVER_ERROR, why),
    }
}

pub(super) async fn put(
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
    let bytes = match http::read(body, LIMIT, Duration::from_secs(5)).await {
        Ok(b) => b,
        Err(res) => return res,
    };
    let Ok(Value::Object(map)) = serde_json::from_slice(&bytes) else { return http::empty(StatusCode::BAD_REQUEST) };
    if map.len() != 1 {
        return http::empty(StatusCode::BAD_REQUEST);
    }
    let seed = map.contains_key("seed");
    let Some(values) = map.get(if seed { "seed" } else { "changes" }) else { return http::empty(StatusCode::BAD_REQUEST) };
    match agents.preferences.update(values, seed).await {
        Ok(v) => http::json(StatusCode::OK, &v),
        Err(why) => http::error(if matches!(why, UNREADABLE | UNSAVED) { StatusCode::INTERNAL_SERVER_ERROR } else { StatusCode::BAD_REQUEST }, why),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// Every choice the app sends is one the service keeps: it turned all of them down for one it
    /// didn't know.
    #[test]
    fn every_choice_of_the_app_is_known_here() {
        let app = include_str!("../../../../apps/desktop/src/app/control.rs");
        let keys = app.split_once("const KEYS").and_then(|(_, s)| s.split_once("= [")).and_then(|(_, s)| s.split_once("];")).unwrap().0;
        let keys: Vec<&str> = keys.split('"').skip(1).step_by(2).collect();
        assert!(keys.len() >= 30, "{keys:?}");
        let unknown: Vec<&&str> = keys.iter().filter(|k| !catalog::commands().iter().any(|s| matches!(s.action, Action::Preference { key, write: true, .. } if key == **k))).collect();
        assert!(unknown.is_empty(), "{unknown:?}");
    }

    /// The Crypt shortcuts are gone: a service that still keeps their name says what they open as, a
    /// name `set_keybindings_preset` takes.
    #[tokio::test]
    async fn a_retired_shortcut_set_is_told_as_the_one_it_opens_as() {
        let dir = std::env::temp_dir().join(format!("aplos-retired-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (kept, told) in [("crypt", "superhuman"), ("superhuman", "superhuman"), ("gmail", "gmail")] {
            std::fs::write(dir.join("desktop-preferences.json"), json!({"revision": 1, "values": {"keybindings_preset": kept}}).to_string()).unwrap();
            assert_eq!(Preferences::open(&dir).snapshot().await.unwrap()["values"]["keybindings_preset"], told);
            assert!(std::fs::read_to_string(dir.join("desktop-preferences.json")).unwrap().contains(kept), "asking changes nothing kept");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Choices made while none of them arrived aren't undone by the older ones kept here.
    #[tokio::test]
    async fn choices_that_never_arrived_win_over_older_ones() {
        let dir = std::env::temp_dir().join(format!("aplos-newer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = Preferences::open(&dir);
        prefs.update(&json!({"density": "compact", "auto_archive_signin_codes": true, "morning_brief": false}), true).await.unwrap();
        let now = prefs.update(&json!({"density": "roomy", "auto_archive_signin_codes": false, "fold_senders": false, "not_known_here": 1}), true).await.unwrap();
        assert_eq!(now["values"]["density"], "roomy");
        assert_eq!(now["values"]["auto_archive_signin_codes"], false);
        assert_eq!(now["values"]["fold_senders"], false);
        // From then on what is kept here wins, as before.
        let now = prefs.update(&json!({"density": "compact", "auto_archive_signin_codes": true, "fold_senders": true}), true).await.unwrap();
        assert_eq!((&now["values"]["density"], &now["values"]["auto_archive_signin_codes"], &now["values"]["fold_senders"]), (&json!("roomy"), &json!(false), &json!(false)));
        std::fs::remove_dir_all(&dir).unwrap();

        // "Keep" chosen for the service itself stays too.
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = Preferences::open(&dir);
        prefs.update(&json!({"auto_archive_signin_codes": false}), false).await.unwrap();
        let now = prefs.update(&json!({"auto_archive_signin_codes": true, "fold_senders": true}), true).await.unwrap();
        assert_eq!(now["values"]["auto_archive_signin_codes"], false);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
