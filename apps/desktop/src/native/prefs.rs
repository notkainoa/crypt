//! The app's Mac choices, kept in the preferences file under `mac`: the Dock badge, which new
//! mail notifies, and whether the person has been asked to allow notifications. Opening at
//! login isn't kept here: the system's Login Items list is the truth for it.

use serde::{Deserialize, Serialize};

/// Which new inbox mail posts a notification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Notify {
    /// Everything that lands in an inbox, except mail bundled as promotions or notifications.
    All,
    /// Mail from people (the bundles' "People"): the default.
    #[default]
    People,
    /// Only threads explicitly marked as watched.
    Watched,
    Off,
}

impl Notify {
    pub const ALL: [Notify; 4] = [Notify::All, Notify::People, Notify::Watched, Notify::Off];

    pub fn name(self) -> &'static str {
        match self {
            Notify::All => "All but bulk",
            Notify::People => "People",
            Notify::Watched => "Watched",
            Notify::Off => "Off",
        }
    }
}

pub use inbox_core::settings::Badge;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Prefs {
    /// An unread count on the Dock icon.
    #[serde(default = "yes")]
    pub badge: bool,
    /// It counts every inbox's unread, not Important's.
    #[serde(default)]
    pub badge_all: bool,
    #[serde(default)]
    pub notify: Notify,
    /// Login codes over other apps (code_card.rs).
    #[serde(default)]
    pub code_card: super::CodeCard,
    /// The service (the engine, syncing) goes on when the app quits.
    #[serde(default = "yes")]
    pub keep_running: bool,
    /// The system has asked the person about notifications (once a real account synced).
    #[serde(default)]
    pub asked: bool,
}

fn yes() -> bool {
    true
}

impl Default for Prefs {
    fn default() -> Prefs {
        Prefs {
            badge: true,
            badge_all: false,
            notify: Notify::default(),
            code_card: super::CodeCard::default(),
            keep_running: true,
            asked: false,
        }
    }
}

impl Prefs {
    /// What the badge counts.
    pub fn badge_choice(&self) -> Badge {
        Badge::from_flags(self.badge, self.badge_all)
    }

    pub fn set_badge(&mut self, b: Badge) {
        self.badge = b != Badge::Off;
        if b != Badge::Off {
            self.badge_all = b == Badge::All;
        }
    }
}

/// What Settings shows of the Mac choices.
#[derive(Clone, Debug, PartialEq)]
pub struct MacState {
    pub prefs: Prefs,
    /// The system's answer about notifications.
    pub permission: inbox_mac::Permission,
    pub login: inbox_mac::LoginItem,
    /// Why turning opening at login on or off didn't take, said once.
    pub login_error: Option<String>,
    /// Which app opens email links (`native::read_mail_links`).
    pub mail_links: inbox_mac::MailLinks,
    /// Where updating stands (`native::Update`).
    pub update: super::Update,
}

/// A change Settings asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum MacChange {
    /// Restart to Update, or Check for Updates.
    Update,
    Badge(Badge),
    Notify(Notify),
    CodeCard(super::CodeCard),
    Login(bool),
    /// The service goes on when the app quits.
    KeepRunning(bool),
    /// System Settings at Login Items, to allow it.
    OpenLoginItems,
    /// System Settings at Notifications, where the person turned them off.
    OpenNotificationSettings,
    /// Email links open in Inbox: the system asks the person to confirm.
    UseForMailLinks,
    /// Settings' Report an issue: a new public GitHub issue on notkainoa/crypt in the browser (`report_issue`).
    ReportIssue,
}

/// Notices and quiet hours as the service keeps them, for its own watching while the app is closed.
/// What an agent changes then is there at once, and in the app's file only once the app has been
/// open. None for one it doesn't keep; and both where the app's choices have never arrived there,
/// as its own are the newer ones then (`desktop_newer` in the service).
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only the Mac's service tells of mail while the app is closed"))]
pub(super) fn kept_by_service(profile: &std::path::Path) -> (Option<Notify>, Option<inbox_core::QuietHours>) {
    let values = std::fs::read(profile.join("desktop-preferences.json")).ok().and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok()).map(|mut kept| kept["values"].take());
    let Some(values) = values.filter(|v| v.get("fold_senders").is_some()) else { return (None, None) };
    let notify = values.get("notify").and_then(|v| serde_json::from_value(v.clone()).ok());
    let quiet = values.get("quiet_hours").and_then(|v| serde_json::from_value(v.clone()).ok());
    (notify, quiet)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn what_an_agent_chose_while_the_app_was_closed_counts() {
        let dir = std::env::temp_dir().join(format!("aplos-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("desktop-preferences.json");
        let says = |text: &str| {
            std::fs::write(&file, text).unwrap();
            kept_by_service(&dir)
        };
        let quiet = inbox_core::QuietHours::new(true, 22 * 60, 7 * 60, inbox_core::QuietDays::EveryDay);
        let hours = serde_json::to_string(&quiet).unwrap();
        assert_eq!(says(&format!(r#"{{"revision":4,"values":{{"fold_senders":true,"notify":"Off","quiet_hours":{hours}}}}}"#)), (Some(Notify::Off), Some(quiet)));
        assert_eq!(says(r#"{"revision":4,"values":{"fold_senders":true}}"#), (None, None));
        // One word it can't read costs that one alone.
        assert_eq!(says(&format!(r#"{{"revision":4,"values":{{"fold_senders":true,"notify":"Later","quiet_hours":{hours}}}}}"#)), (None, Some(quiet)));
        // The app's choices never arrived: its own file is newer than this.
        assert_eq!(says(r#"{"revision":4,"values":{"notify":"Off"}}"#), (None, None));
        assert_eq!(says("not json"), (None, None));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(kept_by_service(&dir), (None, None));
    }
}
