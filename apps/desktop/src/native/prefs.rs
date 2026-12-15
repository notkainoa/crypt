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
            Notify::All => "Everything",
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
        Prefs { badge: true, badge_all: false, notify: Notify::default(), keep_running: true, asked: false }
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
    Login(bool),
    /// The service goes on when the app quits.
    KeepRunning(bool),
    /// System Settings at Login Items, to allow it.
    OpenLoginItems,
    /// System Settings at Notifications, where the person turned them off.
    OpenNotificationSettings,
    /// Email links open in Inbox: the system asks the person to confirm.
    UseForMailLinks,
    /// Settings' Report an issue: a new GitHub issue in the browser (`report_issue`).
    ReportIssue,
}
