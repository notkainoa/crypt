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
    collections::{BTreeMap, BTreeSet},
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
    /// Those a phone set last: they stay when a desktop's own arrive for the first time.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    by_phone: BTreeSet<String>,
    /// Of the lists (`LISTS`), the entries a phone set or removed, by the list's key: only those stay then,
    /// and all others are the desktop's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    entries: BTreeMap<String, BTreeSet<String>>,
    /// The lists written here before any desktop's own had come: not whole yet, so no window is told
    /// them. It would remove what isn't in them.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    not_whole: BTreeSet<String>,
}

/// The choices that are many: each entry is the person's own words.
const LISTS: [&str; 2] = ["signatures", "snippets"];

/// A list's entries in their order, by their address or name; a second of one name counts as its own.
/// None: it isn't such a list.
fn in_order(value: &Value) -> Option<Vec<(String, &Value)>> {
    match value {
        Value::Object(map) => Some(map.iter().map(|(address, signature)| (address.clone(), signature)).collect()),
        Value::Array(all) => {
            let mut seen = BTreeMap::new();
            let mut key = |name: &str| {
                let n = seen.entry(name.to_owned()).and_modify(|n| *n += 1).or_insert(1);
                if *n == 1 { name.to_owned() } else { format!("{name}\0{n}") }
            };
            all.iter().map(|snippet| Some((key(snippet["name"].as_str()?), snippet))).collect()
        }
        _ => None,
    }
}
fn entries(value: &Value) -> Option<BTreeMap<String, &Value>> {
    in_order(value).map(|all| all.into_iter().collect())
}

/// Which entries differ between two states of a list.
fn changed(old: Option<&Value>, new: &Value) -> BTreeSet<String> {
    let (old, new) = (old.and_then(entries).unwrap_or_default(), entries(new).unwrap_or_default());
    old.keys().chain(new.keys()).filter(|name| old.get(*name) != new.get(*name)).cloned().collect()
}

/// An edit of one of the lists (`LISTS`), from `before` to `mine`, put onto the list as it is by now: what
/// was changed in it since stays. None: one of them is no such list.
pub fn edited_onto(before: &Value, mine: &Value, now: &Value) -> Option<Value> {
    if before == now {
        return entries(mine).map(|_| mine.clone());
    }
    entries(before)?;
    joined(now, mine, &changed(Some(before), mine))
}

/// The desktop's list with these entries as they are kept here: set, or gone. None: one of them is no list.
fn joined(desktops: &Value, kept: &Value, ours: &BTreeSet<String>) -> Option<Value> {
    let (theirs, here) = (entries(desktops)?, entries(kept)?);
    // In the desktop's order, and what it didn't have at the end.
    let as_kept = in_order(desktops)?.into_iter().filter_map(|(key, entry)| if ours.contains(&key) { here.get(&key).map(|own| (key, *own)) } else { Some((key, entry)) });
    let new = in_order(kept)?.into_iter().filter(|(key, _)| ours.contains(key) && !theirs.contains_key(key));
    let all = as_kept.chain(new);
    match (desktops, kept) {
        (Value::Object(_), Value::Object(_)) => Some(Value::Object(all.map(|(address, signature)| (address, signature.clone())).collect())),
        (Value::Array(_), Value::Array(_)) => Some(Value::Array(all.map(|(_, snippet)| snippet.clone()).collect())),
        _ => None,
    }
}

/// Whose values are written.
#[derive(Clone, Copy, PartialEq)]
enum By {
    /// The desktop's own as it attaches: only what isn't kept yet.
    Seed,
    /// A choice made now, on this computer.
    Here,
    Phone,
}

impl Snapshot {
    /// An old true only means enabled: until the desktop seeds its more precise choice,
    /// report Important. Keep the boolean on disk so a later seed can recover All unread.
    fn wire(&self) -> Value {
        let mut result = json!({ "revision": self.revision, "values": self.values });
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
    /// What the engine was last told of the choices it acts on by itself (`shared::tell`).
    pub(super) told: Mutex<BTreeMap<&'static str, bool>>,
}

/// Quiet hours as they are kept here; none where nobody has set any.
pub(crate) fn quiet_hours(profile: &Path) -> Option<inbox_core::QuietHours> {
    let kept = std::fs::read(profile.join("desktop-preferences.json")).ok().and_then(|bytes| serde_json::from_slice::<Snapshot>(&bytes).ok());
    kept.and_then(|k| serde_json::from_value(k.values.get("quiet_hours")?.clone()).ok())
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
        let told = snapshot.as_ref().map(|s| super::shared::for_the_engine(&s.values).collect()).unwrap_or_default();
        Self { file, themes: inbox_core::themes::folder(profile), revision, told: Mutex::new(told), state: Mutex::new(snapshot) }
    }

    pub(super) fn themes(&self) -> &Path {
        &self.themes
    }

    pub(super) async fn snapshot(&self) -> Result<Value, &'static str> {
        self.state.lock().await.as_ref().map(Snapshot::wire).map_err(|e| *e)
    }

    /// The same for the app's own window, which takes a list as all there is.
    async fn for_the_window(&self) -> Result<Value, &'static str> {
        let state = self.state.lock().await;
        let now = state.as_ref().map_err(|e| *e)?;
        let mut wire = now.wire();
        if let Some(values) = wire["values"].as_object_mut() {
            values.retain(|name, _| !now.not_whole.contains(name));
        }
        Ok(wire)
    }

    pub(crate) async fn splits(&self) -> Result<Vec<inbox_api::SavedSplit>, &'static str> {
        let state = self.state.lock().await;
        match state.as_ref().map_err(|e| *e)?.values.get("splits") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| UNREADABLE),
            None => Ok(vec![]),
        }
    }

    /// Every choice kept, by its key.
    pub(super) async fn values(&self) -> Result<BTreeMap<String, Value>, &'static str> {
        self.state.lock().await.as_ref().map(|now| now.values.clone()).map_err(|e| *e)
    }

    /// Wakes with every change.
    pub(super) fn changes(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }

    /// A phone's change, worked into what is kept at that moment.
    pub(super) async fn change(&self, changes: &inbox_api::choices::SharedChanges) -> Result<(), inbox_api::Fault> {
        use inbox_api::Fault;
        let mut locked = self.state.lock().await;
        let patch = super::shared::onto(changes, &locked.as_ref().map_err(|_| Fault::Storage)?.values).ok_or(Fault::Invalid)?;
        match self.write(&mut locked, &json!(patch), By::Phone) {
            Ok(_) => Ok(()),
            Err(UNREADABLE | UNSAVED) => Err(Fault::Storage),
            Err(_) => Err(Fault::Invalid),
        }
    }

    pub(super) async fn update(&self, patch: &Value, only_unset: bool) -> Result<Value, &'static str> {
        let mut locked = self.state.lock().await;
        self.write(&mut locked, patch, if only_unset { By::Seed } else { By::Here })
    }

    fn write(&self, locked: &mut Result<Snapshot, &'static str>, patch: &Value, by: By) -> Result<Value, &'static str> {
        let only_unset = by == By::Seed;
        let fields = patch.as_object().ok_or("Expected an object of desktop preferences.")?;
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
            let list = LISTS.contains(&name.as_str());
            let first = !current.values.contains_key(name);
            // A desktop's whole list, where a phone changed some of it before that came.
            let join = only_unset && list && !first && (current.not_whole.contains(name) || desktop_newer);
            let kept = name == "auto_archive_signin_codes" && current.values.get(name) == Some(&json!(false));
            let kept = kept || current.by_phone.contains(name);
            if only_unset
                && let Some(stored) = next.values.get(name)
                && !(theme_arrives && name == "accent")
                && !join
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
            let valid = |value: &Value| catalog::matches_schema(value, &rule.schema["properties"]["value"])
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
            // (Too many together: the desktop's, as nothing the person wrote there may go.)
            let whole = current.values.get(name).filter(|_| join).and_then(|kept| joined(value, kept, current.entries.get(name).unwrap_or(&BTreeSet::new()))).filter(&valid);
            let value = whole.as_ref().unwrap_or(value);
            let valid = valid(value);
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
            if list {
                match by {
                    By::Seed => drop(next.not_whole.remove(name)),
                    _ if by == By::Phone || first || current.not_whole.contains(name) => {
                        next.entries.entry(name.clone()).or_default().extend(changed(current.values.get(name), &stored_value));
                        if first {
                            next.not_whole.insert(name.clone());
                        }
                    }
                    _ => drop(next.entries.remove(name)),
                }
            } else {
                match by {
                    By::Phone => drop(next.by_phone.insert(name.clone())),
                    By::Here => drop(next.by_phone.remove(name)),
                    By::Seed => {}
                }
            }
            next.values.insert(name.clone(), stored_value);
        }
        if (&next.values, &next.by_phone, &next.entries, &next.not_whole) == (&current.values, &current.by_phone, &current.entries, &current.not_whole) {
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
    match agents.preferences.for_the_window().await {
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
    let kept = match agents.preferences.update(values, seed).await {
        Ok(_) => agents.preferences.for_the_window().await,
        Err(why) => Err(why),
    };
    match kept {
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

    /// Two saved replies of one name stay two, whichever is changed.
    #[test]
    fn two_of_one_name_stay_two() {
        let of = |texts: [&str; 3]| json!([{"name": "x", "text": texts[0]}, {"name": "y", "text": texts[1]}, {"name": "x", "text": texts[2]}]);
        let (before, now) = (of(["1", "y", "2"]), of(["1", "phone", "2"]));
        for (mine, both) in [(of(["mine", "y", "2"]), of(["mine", "phone", "2"])), (of(["1", "y", "mine"]), of(["1", "phone", "mine"]))] {
            assert_eq!(edited_onto(&before, &mine, &now), Some(both));
        }
        // The first of them removed: the other is left.
        let one = json!([{"name": "y", "text": "y"}, {"name": "x", "text": "2"}]);
        let left = edited_onto(&before, &one, &now).unwrap();
        assert_eq!(left, json!([{"name": "x", "text": "2"}, {"name": "y", "text": "phone"}]));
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
        // From then on what is kept here wins, as before. (What a phone chose meanwhile, in any case: below.)
        let now = prefs.update(&json!({"density": "compact", "auto_archive_signin_codes": true, "fold_senders": true}), true).await.unwrap();
        assert_eq!((&now["values"]["density"], &now["values"]["auto_archive_signin_codes"], &now["values"]["fold_senders"]), (&json!("roomy"), &json!(false), &json!(false)));
        std::fs::remove_dir_all(&dir).unwrap();

        // What a phone chose before the desktop's own ever arrived stays, and the rest is the desktop's.
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = Preferences::open(&dir);
        let change: inbox_api::choices::SharedChanges = serde_json::from_str(r#"{"auto_images":false,"morning_brief":true,"snippets":[{"name":"ty","text":"Thanks!"}]}"#).unwrap();
        prefs.change(&change).await.unwrap();
        let prefs = Preferences::open(&dir);
        let now = prefs.update(&json!({"auto_images": true, "morning_brief": false, "snippets": [], "fold_senders": true, "ai_row_actions": false}), true).await.unwrap();
        assert_eq!((&now["values"]["auto_images"], &now["values"]["morning_brief"], &now["values"]["ai_row_actions"]), (&json!(false), &json!(true), &json!(false)));
        assert_eq!(now["values"]["snippets"][0]["name"], "ty");
        std::fs::remove_dir_all(&dir).unwrap();

        // Of the lists only what the phone changed: every other signature and saved reply is the desktop's,
        // and until its own have come the window is told of neither list. It would take them for all there is.
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = Preferences::open(&dir);
        for change in [r#"{"signatures":{"a@example.com":"From the phone"},"snippets":[{"name":"ty","text":"Thanks!"},{"name":"new","text":"New"},{"name":"gone","text":"x"}]}"#, r#"{"snippets":[{"name":"gone","text":null}]}"#] {
            prefs.change(&serde_json::from_str(change).unwrap()).await.unwrap();
        }
        let prefs = Preferences::open(&dir);
        let told = prefs.for_the_window().await.unwrap();
        assert!(told["values"].get("signatures").is_none() && told["values"].get("snippets").is_none(), "{told}");
        let own = json!({"signatures": {"a@example.com": {"text": "Old"}, "b@example.com": {"text": "B"}}, "snippets": [{"name": "one", "text": "1"}, {"name": "ty", "text": "old"}, {"name": "one", "text": "2"}, {"name": "gone", "text": "x"}], "fold_senders": true});
        prefs.update(&own, true).await.unwrap();
        let now = prefs.for_the_window().await.unwrap();
        assert_eq!((&now["values"]["signatures"]["a@example.com"]["text"], &now["values"]["signatures"]["b@example.com"]["text"]), (&json!("From the phone"), &json!("B")));
        assert_eq!(now["values"]["snippets"], json!([{"name": "one", "text": "1"}, {"name": "ty", "text": "Thanks!"}, {"name": "one", "text": "2"}, {"name": "new", "text": "New"}]));
        // From then on the lists are whole: an old one of a window's brings nothing back.
        let again = prefs.update(&own, true).await.unwrap();
        assert_eq!(again["values"]["snippets"], now["values"]["snippets"]);
        std::fs::remove_dir_all(&dir).unwrap();

        // A desktop whose newer lists never arrived: they come now, with what the phone changed since.
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = Preferences::open(&dir);
        prefs.update(&json!({"snippets": [{"name": "ty", "text": "old"}, {"name": "gone", "text": "x"}]}), true).await.unwrap();
        prefs.change(&serde_json::from_str(r#"{"snippets":[{"name":"gone","text":null}]}"#).unwrap()).await.unwrap();
        let now = prefs.update(&json!({"snippets": [{"name": "ty", "text": "newer"}, {"name": "gone", "text": "x"}, {"name": "more", "text": "m"}], "fold_senders": true}), true).await.unwrap();
        assert_eq!(now["values"]["snippets"], json!([{"name": "ty", "text": "newer"}, {"name": "more", "text": "m"}]));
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
