//! The choices the person's devices share (`inbox_api::choices`), answered here from the desktop's own:
//! read whole, and changed one by one, under the same checks as an agent's change. Whoever changes
//! one, the engine is told what it needs and every client hears of it.

use std::collections::BTreeMap;
use std::sync::Arc;

use inbox_api::choices::{InboxLayout, SharedChanges, SharedChoices};
use inbox_api::wire::ClientMessage;
use inbox_api::{Answer, Command, Fault};
use inbox_core::Snippet;
use inbox_core::settings::Settings;
use serde_json::{Value, json};

use super::ask;
use super::desktop_preferences::Preferences;
use crate::http::Served;

type Values = BTreeMap<String, Value>;

/// The keys the desktop keeps them under.
const KEYS: [&str; 10] = [
    "bundles", "ai_home_sorting", "auto_archive_signin_codes", "morning_brief", "ai_row_summaries", "ai_row_actions", "auto_images", "quiet_hours", "signatures", "snippets",
];

fn kept<T: serde::de::DeserializeOwned>(values: &Values, key: &str) -> Option<T> {
    values.get(key).and_then(|v| T::deserialize(v).ok())
}

/// The shared choices as they are among the desktop's own.
fn shown(values: &Values) -> SharedChoices {
    let usual = Settings::default();
    let on = |key: &str, usual: bool| kept(values, key).unwrap_or(usual);
    SharedChoices {
        inbox_layout: match (on("bundles", false), on("ai_home_sorting", usual.ai_home_sorting)) {
            (true, _) => InboxLayout::Bundles,
            (false, true) => InboxLayout::Tabs,
            (false, false) => InboxLayout::List,
        },
        auto_archive_signin_codes: on("auto_archive_signin_codes", usual.auto_archive_signin_codes),
        morning_brief: on("morning_brief", usual.morning_brief),
        ai_row_summaries: on("ai_row_summaries", usual.ai_row_summaries),
        ai_row_actions: on("ai_row_actions", usual.ai_row_actions),
        auto_images: on("auto_images", usual.auto_images),
        quiet_hours: kept(values, "quiet_hours").unwrap_or(usual.quiet_hours),
        signatures: kept::<BTreeMap<String, inbox_core::Signature>>(values, "signatures").unwrap_or_default().into_iter().map(|(a, s)| (a, s.text)).collect(),
        snippets: kept(values, "snippets").unwrap_or_default(),
    }
}

/// The desktop's choices a change means, among those kept now. None: something in it can't be.
pub(super) fn onto(changes: &SharedChanges, values: &Values) -> Option<Values> {
    let mut out = BTreeMap::new();
    let mut set = |key: &str, value: Value| out.insert(key.to_owned(), value);
    if let Some(layout) = changes.inbox_layout {
        set("bundles", json!(layout == InboxLayout::Bundles));
        // (With bundles the tabs are hidden, and are as they were when bundles go.)
        if layout != InboxLayout::Bundles {
            set("ai_home_sorting", json!(layout == InboxLayout::Tabs));
        }
    }
    for (key, on) in [
        ("auto_archive_signin_codes", changes.auto_archive_signin_codes),
        ("morning_brief", changes.morning_brief),
        ("ai_row_summaries", changes.ai_row_summaries),
        ("ai_row_actions", changes.ai_row_actions),
        ("auto_images", changes.auto_images),
    ] {
        if let Some(on) = on {
            set(key, json!(on));
        }
    }
    if let Some(hours) = changes.quiet_hours {
        set("quiet_hours", json!(hours));
    }
    if !changes.signatures.is_empty() {
        let mut all: BTreeMap<String, inbox_core::Signature> = kept(values, "signatures").unwrap_or_default();
        for (address, text) in &changes.signatures {
            if address.is_empty() || *address != address.trim().to_lowercase() {
                return None;
            }
            // (Written by the person: Gmail's own isn't offered in its place any more, also
            // where it was emptied.)
            all.insert(address.clone(), inbox_core::Signature { text: text.clone(), gmail_offered: true });
        }
        set("signatures", json!(all));
    }
    if !changes.snippets.is_empty() {
        let mut all: Vec<Snippet> = kept(values, "snippets").unwrap_or_default();
        for change in &changes.snippets {
            let at = all.iter().position(|s| s.name == change.name);
            match (&change.text, at) {
                (Some(_), _) if change.name.trim().is_empty() => return None,
                (Some(text), Some(at)) => all[at].text.clone_from(text),
                (Some(text), None) => all.push(Snippet { name: change.name.clone(), text: text.clone() }),
                (None, Some(at)) => drop(all.remove(at)),
                // Gone already: the Mac was quicker.
                (None, None) => {}
            }
        }
        set("snippets", json!(all));
    }
    (!out.is_empty()).then_some(out)
}

/// The answer to a command about them; None for every other command, which is the engine's.
pub(crate) async fn answer(served: &Served, message: &ClientMessage) -> Option<Result<Answer, Fault>> {
    if !matches!(message.command, Command::SharedChoices | Command::ChangeSharedChoices { .. }) {
        return None;
    }
    if let Some(fault) = served.hub.not_for_here(message) {
        return Some(Err(fault));
    }
    let Some(agents) = super::agents() else { return Some(Err(Fault::Invalid)) };
    Some(match &message.command {
        Command::ChangeSharedChoices { changes } => change(served, &agents.preferences, changes).await,
        _ => agents.preferences.values().await.map(|now| Answer::SharedChoices(shown(&now))).map_err(|_| Fault::Storage),
    })
}

async fn change(served: &Served, kept: &Preferences, changes: &SharedChanges) -> Result<Answer, Fault> {
    kept.change(changes).await?;
    // Held by the time it is answered; `follow` tells the others.
    tell_the_engine(served, kept).await;
    Ok(Answer::Configured)
}

/// What the engine acts on by itself: pictures fetched ahead, and expired codes put away.
pub(super) fn for_the_engine(values: &Values) -> impl Iterator<Item = (&'static str, bool)> {
    ["auto_archive_signin_codes", "auto_images"].into_iter().filter_map(|key| Some((key, values.get(key)?.as_bool()?)))
}

/// Tells the engine those of them it hasn't heard yet.
pub(super) async fn tell_the_engine(served: &Served, kept: &Preferences) {
    tell(kept, |key, on| async move { ask(served, if key == "auto_images" { Command::SetAutoImages(on) } else { Command::SetAutoArchiveSignin(on) }).await.is_ok() }).await;
}

/// One at a time, and each time what is kept by then: of two quick changes, whoever made them, the engine
/// is left with the last.
async fn tell<F: Future<Output = bool>>(kept: &Preferences, say: impl Fn(&'static str, bool) -> F) {
    let mut told = kept.told.lock().await;
    let Ok(now) = kept.values().await else { return };
    for (key, on) in for_the_engine(&now) {
        if told.get(key) != Some(&on) && say(key, on).await {
            told.insert(key, on);
        }
    }
}

/// Follows the choices for as long as the service runs, whoever changes them: the app, an agent or a
/// phone.
pub(crate) async fn follow(served: Arc<Served>) {
    let Some(agents) = super::agents() else { return };
    let mut changes = agents.preferences.changes();
    let Ok(mut before) = agents.preferences.values().await else { return };
    loop {
        tokio::select! {
            changed = changes.changed() => if changed.is_err() { return },
            () = served.hub.stopped() => return,
        }
        let Ok(now) = agents.preferences.values().await else { continue };
        if KEYS.iter().any(|key| before.get(*key) != now.get(*key)) {
            tell_the_engine(&served, &agents.preferences).await;
            served.hub.choices_changed();
        }
        before = now;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn change(json: &str) -> Option<SharedChanges> {
        serde_json::from_str(json).ok()
    }

    /// One it doesn't know, or a wrong value, and nothing of the change is taken.
    #[test]
    fn a_change_is_taken_whole_or_not_at_all() {
        assert!(change(r#"{"morning_brief":true}"#).is_some());
        for wrong in [
            r#"{"morning_brief":true,"theme":"dark"}"#,
            r#"{"morning_brief":"yes"}"#,
            r#"{"inbox_layout":"columns"}"#,
            r#"{"snippets":[{"name":"hi"}]}"#,
            r#"{"snippets":[{"name":"hi","text":"x","at":1}]}"#,
            r#"{"keybindings_preset":"gmail"}"#,
            r#"{"agents":[]}"#,
        ] {
            assert!(change(wrong).is_none(), "{wrong}");
        }
        let now = BTreeMap::new();
        for wrong in [r#"{}"#, r#"{"morning_brief":true,"signatures":{"Me@Example.com":"x"}}"#, r#"{"snippets":[{"name":" ","text":"x"}]}"#] {
            assert_eq!(onto(&change(wrong).unwrap(), &now), None, "{wrong}");
        }
    }

    /// What a phone with an old list changes leaves what the Mac wrote since.
    #[test]
    fn one_entry_changes_and_the_others_stay() {
        let mut now: BTreeMap<String, Value> = serde_json::from_str(r#"{"snippets":[{"name":"ty","text":"Thanks!"},{"name":"new on the Mac","text":"x"}],"signatures":{"a@example.com":{"text":"A"},"b@example.com":{"text":"B","gmail_offered":true}}}"#).unwrap();
        let all = change(r#"{"signatures":{"a@example.com":""},"snippets":[{"name":"ty","text":null},{"name":"thanks","text":"Thank you!"},{"name":"gone already","text":null}]}"#).unwrap();
        now.extend(onto(&all, &now).unwrap());
        let seen = shown(&now);
        assert_eq!(seen.signatures, BTreeMap::from([("a@example.com".to_owned(), String::new()), ("b@example.com".to_owned(), "B".to_owned())]));
        assert_eq!(seen.snippets.iter().map(|s| (s.name.as_str(), s.text.as_str())).collect::<Vec<_>>(), [("new on the Mac", "x"), ("thanks", "Thank you!")]);
        assert_eq!(now["signatures"]["a@example.com"]["gmail_offered"], true, "an emptied one stays empty");
    }

    /// Two quick changes: the engine is left with the last, however long the first takes to reach it.
    #[tokio::test]
    async fn the_engine_is_left_with_the_last_of_two_quick_changes() {
        let dir = std::env::temp_dir().join(format!("aplos-told-{}-{}", std::process::id(), std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = Preferences::open(&dir);
        let heard = std::sync::Mutex::new(vec![]);
        // The slower, the earlier it was said.
        let say = |key, on| {
            let heard = &heard;
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(if on { 1 } else { 120 })).await;
                heard.lock().unwrap().push((key, on));
                true
            }
        };
        prefs.change(&change(r#"{"auto_images":false}"#).unwrap()).await.unwrap();
        let second = async {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            prefs.change(&change(r#"{"auto_images":true}"#).unwrap()).await.unwrap();
            tell(&prefs, say).await;
        };
        tokio::join!(tell(&prefs, say), second);
        tell(&prefs, say).await;
        assert_eq!(*heard.lock().unwrap(), [("auto_images", false), ("auto_images", true)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The usual values with nothing kept, and the layout as the one choice it is.
    #[test]
    fn the_layout_is_one_choice_of_two() {
        let mut now = BTreeMap::new();
        let usual = shown(&now);
        assert_eq!(usual.inbox_layout, InboxLayout::Tabs);
        assert!(usual.auto_archive_signin_codes && usual.auto_images && !usual.morning_brief && usual.snippets.is_empty());
        for layout in [InboxLayout::List, InboxLayout::Bundles, InboxLayout::Tabs] {
            now.extend(onto(&SharedChanges { inbox_layout: Some(layout), ..SharedChanges::default() }, &now).unwrap());
            assert_eq!(shown(&now).inbox_layout, layout);
        }
    }
}
