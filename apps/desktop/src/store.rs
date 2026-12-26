//! Settings on disk: `settings` and the window's frame (`frame`) in Rune's preferences file
//! (`prefs.json`) in the platform's config folder (`~/Library/Application Support/<id>` on
//! macOS, `%APPDATA%\\<id>` on Windows, `$XDG_CONFIG_HOME/<id>` on Linux). Read once at startup;
//! written on a thread of its own, so no frame waits on the disk. The same file keeps when each
//! account last finished syncing (`synced`), and can hold `google_oauth_config`, the path of the
//! Google sign-in client configuration (`~/` allowed), which the app only reads; whoever sets the
//! computer up writes it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;

use inbox_core::Settings;
use rune::prefs::Prefs;

const KEY: &str = "settings";
const GOOGLE: &str = "google_oauth_config";
const SYNCED: &str = "synced";
const FRAME: &str = "frame";
const MAC: &str = "mac";
const SESSION: &str = "session";

/// What the app keeps between runs, as read at startup.
#[derive(Default)]
pub struct Saved {
    pub settings: Settings,
    /// The Google sign-in configuration's path, if the settings file names one.
    pub google: Option<PathBuf>,
    /// Per account, when it last finished a sync (milliseconds since the epoch).
    pub synced: HashMap<String, i64>,
    /// The default layout's frame as the person left it.
    pub frame: Option<Frame>,
    /// The Dock badge and notification choices (`native`).
    pub mac: Option<crate::native::Prefs>,
    /// The window as the person left it: mailbox, conversation, draft (`native`).
    pub session: Option<crate::native::Session>,
}

fn default_true() -> bool {
    true
}

/// The frame as the person left it: whether its right column is hidden, and what it keeps.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Frame {
    #[serde(default)]
    pub nav_hidden: bool,
    /// The sidebar stays open beside the list (sidebar::docked).
    #[serde(default = "default_true")]
    pub sidebar: bool,
    /// The sidebar is docked in the window (a toggle opens and closes it), not a drawer that
    /// slides over the list.
    #[serde(default = "default_true")]
    pub sidebar_docked: bool,
    /// Bundled mail collects into rows in the inbox.
    #[serde(default)]
    pub bundles: bool,
    /// Recent searches, newest first.
    #[serde(default)]
    pub recent: Vec<String>,
    /// The first run's "Add your mail" was shown and closed (or an account added): it doesn't
    /// open by itself again.
    #[serde(default)]
    pub welcomed: bool,
    /// The sidebar's labels: opened, all shown, lately gone to.
    #[serde(default)]
    pub labels: crate::mail::LabelFold,
    /// Whole-mailbox changes the engine was still sending, by profile (its folder) and operation
    /// id: followed again by a run on the same profile.
    #[serde(default)]
    pub ops_following: Vec<(String, i64)>,
    /// An address whose sign-in was waiting on the browser, by profile (7N5): offered again at
    /// the next launch if it isn't an account by then.
    #[serde(default)]
    pub signing_in: Vec<(String, String)>,
    /// Microsoft accounts added here, by profile: (profile, account id, registration's ID).
    #[serde(default)]
    pub microsoft: Vec<(String, String, String)>,
    /// The person said yes once to OpenCode's agent unsubscribing (`mail::unsub`).
    #[serde(default)]
    pub agent_unsubscribe: bool,
    /// The first minutes' coach was finished or skipped: it doesn't show again.
    #[serde(default)]
    pub coached: bool,
    /// The last change of the sorting rules the person has read of (`SortedAgain::at_ms`).
    #[serde(default)]
    pub sorted_again_read: i64,
    /// The person has read that their mail is sorted without AI (`Mail::sorted_here_line`).
    #[serde(default)]
    pub sorted_here_read: bool,
    /// The profile whose setup was begun and not finished (`onboard/setup`): it's up again at the
    /// next launch, so nobody meets sorted mail without having been asked about AI.
    #[serde(default)]
    pub setting_up: Option<String>,
    /// Accounts whose other addresses were asked about and answered: (profile, account id).
    #[serde(default)]
    pub addresses_asked: Vec<(String, String)>,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            nav_hidden: false,
            sidebar: true,
            sidebar_docked: true,
            bundles: false,
            recent: Vec::new(),
            welcomed: false,
            labels: crate::mail::LabelFold::default(),
            ops_following: Vec::new(),
            signing_in: Vec::new(),
            microsoft: Vec::new(),
            agent_unsubscribe: false,
            coached: false,
            sorted_again_read: 0,
            sorted_here_read: false,
            setting_up: None,
            addresses_asked: Vec::new(),
        }
    }
}

/// Whether the setup of the profile at `path` was begun and not finished (`Frame::setting_up`), read
/// before the window exists so it opens at the setup's size.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn setting_up(app_id: &str, path: &std::path::Path) -> bool {
    Prefs::open(app_id).get::<Frame>(FRAME).and_then(|f| f.setting_up).is_some_and(|p| p == path.display().to_string())
}

/// The settings kept, or the defaults. Kept before themes (no `theme`): they open in the default
/// theme, and the old default accent moves to its own (`Settings::adopt_themes`).
fn settings(kept: Option<serde_json::Value>) -> Settings {
    let Some(kept) = kept else { return Settings::default() };
    let before_themes = kept.get("theme").is_none();
    let mut settings = serde_json::from_value::<Settings>(kept).unwrap_or_default();
    if before_themes {
        settings.adopt_themes();
    }
    settings
}

/// Quiet hours as kept, for the service, which has no window's settings: read again at each look,
/// so a change made in Settings counts from the next one. None where the file has no settings or
/// can't be read, which isn't the same as quiet hours being off.
#[cfg(target_os = "macos")]
pub(crate) fn quiet_hours(prefs: &Prefs) -> Option<inbox_core::QuietHours> {
    prefs.get::<serde_json::Value>(KEY).map(|kept| settings(Some(kept)).quiet_hours)
}

enum Write {
    Settings(Settings),
    Frame(Frame),
    Synced(HashMap<String, i64>),
    Mac(crate::native::Prefs),
    Session(crate::native::Session),
}

pub struct Store {
    writer: Option<mpsc::Sender<Write>>,
}

impl Store {
    /// In the page's storage: read at start, written at once.
    #[cfg(target_arch = "wasm32")]
    pub fn open(_: &str) -> (Store, Saved) {
        fn get<T: serde::de::DeserializeOwned>(key: &str) -> Option<T> {
            serde_json::from_str(&crate::web::stored(&format!("inbox.{key}"))?).ok()
        }
        let saved = Saved { settings: settings(get(KEY)), google: None, synced: get(SYNCED).unwrap_or_default(), frame: get(FRAME), mac: get(MAC), session: get(SESSION) };
        (Store { writer: None }, saved)
    }

    /// Loads what was kept and starts the writer.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(app_id: &str) -> (Store, Saved) {
        let mut prefs = Prefs::open(app_id);
        let saved = Saved {
            settings: settings(prefs.get::<serde_json::Value>(KEY)),
            google: prefs.get::<String>(GOOGLE).filter(|p| !p.trim().is_empty()).map(|p| expand_home(p.trim())),
            synced: prefs.get::<HashMap<String, i64>>(SYNCED).unwrap_or_default(),
            frame: prefs.get::<Frame>(FRAME),
            mac: prefs.get::<crate::native::Prefs>(MAC),
            session: prefs.get::<crate::native::Session>(SESSION),
        };
        let (tx, rx) = mpsc::channel::<Write>();
        let spawned = std::thread::Builder::new().name("settings-writer".into()).spawn(move || {
            while let Ok(first) = rx.recv() {
                // A burst of changes saves once, as the last of each.
                let (mut settings, mut synced, mut frame) = (None, None, None);
                let (mut mac, mut session) = (None, None);
                for w in std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok())) {
                    match w {
                        Write::Settings(s) => settings = Some(s),
                        Write::Synced(m) => synced = Some(m),
                        Write::Frame(f) => frame = Some(f),
                        Write::Mac(m) => mac = Some(m),
                        Write::Session(s) => session = Some(s),
                    }
                }
                if let Some(m) = mac
                    && let Err(e) = prefs.set(MAC, &m)
                {
                    eprintln!("inbox: notification choices not saved: {e}");
                }
                if let Some(s) = session
                    && let Err(e) = prefs.set(SESSION, &s)
                {
                    eprintln!("inbox: the window's place not saved: {e}");
                }
                if let Some(m) = synced
                    && let Err(e) = prefs.set(SYNCED, &m)
                {
                    eprintln!("inbox: sync times not saved: {e}");
                }
                if let Some(s) = settings
                    && let Err(e) = prefs.set(KEY, &s)
                {
                    eprintln!("inbox: settings not saved: {e}");
                }
                if let Some(f) = frame
                    && let Err(e) = prefs.set(FRAME, &f)
                {
                    eprintln!("inbox: the window's frame not saved: {e}");
                }
            }
        });
        match spawned {
            Ok(_) => (Store { writer: Some(tx) }, saved),
            Err(e) => {
                eprintln!("inbox: settings will not be saved this session: {e}");
                (Store { writer: None }, saved)
            }
        }
    }

    /// Keeps nothing: headless runs and stories.
    pub fn memory() -> Store {
        Store { writer: None }
    }

    #[cfg(target_arch = "wasm32")]
    fn send(&self, w: Write) {
        fn put<T: serde::Serialize>(key: &str, v: &T) {
            if let Ok(text) = serde_json::to_string(v) {
                crate::web::store(&format!("inbox.{key}"), &text);
            }
        }
        match w {
            Write::Settings(s) => put(KEY, &s),
            Write::Frame(f) => put(FRAME, &f),
            Write::Synced(m) => put(SYNCED, &m),
            Write::Mac(m) => put(MAC, &m),
            Write::Session(s) => put(SESSION, &s),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn send(&self, w: Write) {
        if let Some(writer) = &self.writer
            && writer.send(w).is_err()
        {
            eprintln!("inbox: the settings writer has stopped; this change is kept for the session only");
        }
    }

    /// Keeps nothing, and counts how often the sync times would have been written since it was
    /// last asked.
    #[cfg(test)]
    pub fn counting() -> (Store, impl Fn() -> usize) {
        let (tx, rx) = mpsc::channel::<Write>();
        (Store { writer: Some(tx) }, move || rx.try_iter().filter(|w| matches!(w, Write::Synced(_))).count())
    }

    pub fn save(&self, settings: &Settings) {
        self.send(Write::Settings(settings.clone()));
    }

    pub fn save_frame(&self, frame: Frame) {
        self.send(Write::Frame(frame));
    }

    pub fn save_mac(&self, prefs: crate::native::Prefs) {
        self.send(Write::Mac(prefs));
    }

    pub fn save_session(&self, session: crate::native::Session) {
        self.send(Write::Session(session));
    }

    pub fn save_synced(&self, synced: HashMap<String, i64>) {
        self.send(Write::Synced(synced));
    }
}

/// A path with a leading `~/` taken from the home folder.
pub fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}
