//! The service's copy of the person's desktop choices (/api/desktop/preferences): one sparse
//! dictionary of flat keys, seeded from what this Mac already has on the first attach, changed one
//! key at a time, and watched over a revision long poll. The service serializes its answers; a call
//! waits on the link's own thread, never this frame.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;
use crate::host::Host;

/// The choices the service keeps, by name. One the person never set is absent.
const KEYS: [&str; 34] = [
    "appearance", "theme", "accent", "text_size", "density", "bundles", "done_after_copy", "fold_senders", "auto_archive_signin_codes", "keybindings_preset", "notify", "badge", "keep_running", "spellcheck", "signatures", "snippets", "splits", "pinned_labels", "tab", "nav_hidden", "morning_brief", "reader", "contact_pictures", "gravatar", "open_motion", "reduce_motion", "view_layout", "row_lines", "split_width", "quiet_hours", "auto_images", "ai_row_summaries", "ai_row_actions", "ai_home_sorting",
];
/// The built-in inbox tabs a choice can name (a split's tab isn't one of them).
const TABS: [&str; 3] = ["important", "feed", "other"];
/// The service's path.
const PATH: &str = "/api/desktop/preferences";
/// How long to wait after a service that couldn't be asked, at first and at most.
const BACKOFF: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

/// What the app last saw a key as, and the choices it compares against. The collections are
/// compared in place; only a change makes a snapshot of the whole dictionary.
#[derive(Default)]
struct Known {
    values: BTreeMap<String, Value>,
    settings: u64,
    bundles: bool,
    nav_hidden: bool,
    done_after_copy: bool,
    badge: crate::native::Badge,
    keep_running: bool,
    notify: crate::native::Notify,
    tab: Option<&'static str>,
    splits: Vec<crate::mail::splits::Saved>,
    pinned: Vec<String>,
    initialized: bool,
}

impl Known {
    /// This frame's choices, and the cheap marks another frame compares against.
    fn capture(s: &App) -> Known {
        let settings = s.mail.settings();
        let mut values = BTreeMap::new();
        values.insert("appearance".to_owned(), json(settings.appearance));
        values.insert("theme".to_owned(), json(&settings.theme));
        values.insert("accent".to_owned(), json(settings.accent));
        values.insert("text_size".to_owned(), json(settings.text_size));
        values.insert("density".to_owned(), json(s.mail.view().density));
        values.insert("bundles".to_owned(), json(s.mail.bundles()));
        values.insert("done_after_copy".to_owned(), json(crate::mail::smart::done_after_copy()));
        values.insert("fold_senders".to_owned(), json(settings.fold_senders));
        values.insert("auto_archive_signin_codes".to_owned(), json(settings.auto_archive_signin_codes));
        values.insert("keybindings_preset".to_owned(), json(crate::keybindings::preset()));
        values.insert("notify".to_owned(), json(s.native.prefs.notify));
        values.insert("badge".to_owned(), json(s.native.prefs.badge_choice()));
        values.insert("keep_running".to_owned(), json(s.native.prefs.keep_running));
        values.insert("spellcheck".to_owned(), json(settings.spellcheck));
        values.insert("signatures".to_owned(), json(&settings.signatures));
        values.insert("snippets".to_owned(), json(&settings.snippets));
        values.insert("splits".to_owned(), json(&s.mail.labels().splits));
        values.insert("pinned_labels".to_owned(), json(&s.mail.labels().pinned));
        values.insert("tab".to_owned(), json(tab(s)));
        values.insert("nav_hidden".to_owned(), json(s.mail.nav_hidden()));
        values.insert("morning_brief".to_owned(), json(settings.morning_brief));
        values.insert("reader".to_owned(), json(settings.reader));
        values.insert("contact_pictures".to_owned(), json(settings.contact_pictures));
        values.insert("gravatar".to_owned(), json(settings.gravatar));
        values.insert("open_motion".to_owned(), json(settings.open_motion));
        values.insert("reduce_motion".to_owned(), json(settings.reduce_motion));
        values.insert("view_layout".to_owned(), json(settings.view_layout));
        values.insert("row_lines".to_owned(), json(settings.row_lines));
        values.insert("split_width".to_owned(), json(settings.split_width));
        values.insert("quiet_hours".to_owned(), json(settings.quiet_hours));
        values.insert("auto_images".to_owned(), json(settings.auto_images));
        values.insert("ai_row_summaries".to_owned(), json(settings.ai_row_summaries));
        values.insert("ai_row_actions".to_owned(), json(settings.ai_row_actions));
        values.insert("ai_home_sorting".to_owned(), json(settings.ai_home_sorting));
        Known {
            values,
            settings: s.mail.revisions().settings,
            bundles: s.mail.bundles(),
            nav_hidden: s.mail.nav_hidden(),
            done_after_copy: crate::mail::smart::done_after_copy(),
            badge: s.native.prefs.badge_choice(),
            keep_running: s.native.prefs.keep_running,
            notify: s.native.prefs.notify,
            tab: tab(s),
            splits: s.mail.labels().splits.clone(),
            pinned: s.mail.labels().pinned.clone(),
            initialized: true,
        }
    }
}

/// The built-in tab on screen, if one is.
fn tab(s: &App) -> Option<&'static str> {
    let tab = s.mail.route().tab.or(s.mail.list().active_tab)?;
    TABS.into_iter().find(|t| *t == tab)
}

/// Whether the person (not an answer from the service) changed a choice since "known". Cheap
/// reads only: the one snapshot is made when this says yes.
fn differs(s: &App, known: &Known) -> bool {
    s.mail.revisions().settings != known.settings
        || s.mail.bundles() != known.bundles
        || s.mail.nav_hidden() != known.nav_hidden
        || crate::mail::smart::done_after_copy() != known.done_after_copy
        || s.native.prefs.badge_choice() != known.badge
        || s.native.prefs.keep_running != known.keep_running
        || s.native.prefs.notify != known.notify
        || tab(s) != known.tab
        || s.mail.labels().pinned != known.pinned
        || s.mail.labels().splits != known.splits
}

/// The keys whose values differ, as the dictionary an edit sends.
fn changes(known: &Known, now: &Known) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for key in KEYS {
        if known.values.get(key) != now.values.get(key)
            && let Some(value) = now.values.get(key)
        {
            out.insert(key.to_owned(), value.clone());
        }
    }
    out
}

/// Applies the service's answers, one key at a time. A key with a local edit still on its way is
/// left alone, so an answer asked for before the edit can't put the old value back. Returns
/// whether anything the app shows changed.
fn apply(s: &mut App, tx: &mut rune::Tx, values: &BTreeMap<String, Value>, held: &[String]) -> bool {
    let holds = |key: &str| held.iter().any(|k| k == key);
    let mut changed = false;
    if !holds("appearance")
        && let Some(v) = values.get("appearance").and_then(|v| serde_json::from_value::<inbox_core::Appearance>(v.clone()).ok())
        && s.mail.settings().appearance != v
    {
        s.send(Event::SetAppearance(v), tx);
        changed = true;
    }
    // Before the accent: a theme brings its own accent. An accent the service changed too (since
    // the app last saw it) wins; one it didn't change gives way, and the theme's goes back to it.
    let mut theme_brought_accent = false;
    if !holds("theme")
        && let Some(v) = values.get("theme").and_then(|v| serde_json::from_value::<inbox_core::ThemeId>(v.clone()).ok())
        && s.mail.settings().theme != v
    {
        s.send(Event::SetTheme(v), tx);
        theme_brought_accent = values.get("accent") == s.control.known.values.get("accent");
        if theme_brought_accent {
            s.control.pending.insert("accent".to_owned(), json(s.mail.settings().accent));
        }
        changed = true;
    }
    if !holds("accent")
        && !theme_brought_accent
        && let Some(v) = values.get("accent").and_then(|v| serde_json::from_value::<inbox_core::Accent>(v.clone()).ok())
        && s.mail.settings().accent != v
    {
        s.send(Event::SetAccent(v), tx);
        changed = true;
    }
    if !holds("text_size")
        && let Some(v) = values.get("text_size").and_then(|v| serde_json::from_value::<inbox_core::TextSize>(v.clone()).ok())
        && s.mail.settings().text_size != v
    {
        s.send(Event::SetTextSize(v), tx);
        changed = true;
    }
    if !holds("density")
        && let Some(v) = values.get("density").and_then(|v| serde_json::from_value::<inbox_core::Density>(v.clone()).ok())
        && s.mail.view().density != v
    {
        s.send(Event::SetDensity(v), tx);
        changed = true;
    }
    if !holds("spellcheck")
        && let Some(v) = values.get("spellcheck").and_then(Value::as_bool)
        && s.mail.settings().spellcheck != v
    {
        s.send(Event::SetSpellcheck(v), tx);
        changed = true;
    }
    if !holds("morning_brief")
        && let Some(v) = values.get("morning_brief").and_then(Value::as_bool)
        && s.mail.settings().morning_brief != v
    {
        s.send(Event::SetMorningBrief(v), tx);
        changed = true;
    }
    if !holds("reader")
        && let Some(v) = values.get("reader").and_then(|v| serde_json::from_value::<inbox_core::settings::ReaderStyle>(v.clone()).ok())
        && s.mail.settings().reader != v
    {
        s.send(Event::SetReaderStyle(v), tx);
        changed = true;
    }
    if !holds("open_motion")
        && let Some(v) = values.get("open_motion").and_then(|v| serde_json::from_value::<inbox_core::settings::OpenMotion>(v.clone()).ok())
        && s.mail.settings().open_motion != v
    {
        s.send(Event::SetOpenMotion(v), tx);
        changed = true;
    }
    if !holds("reduce_motion")
        && let Some(v) = values.get("reduce_motion").and_then(Value::as_bool)
        && s.mail.settings().reduce_motion != v
    {
        s.send(Event::SetReduceMotion(v), tx);
        changed = true;
    }
    if !holds("view_layout")
        && let Some(v) = values.get("view_layout").and_then(|v| serde_json::from_value::<inbox_core::settings::ViewLayout>(v.clone()).ok())
        && s.mail.settings().view_layout != v
    {
        s.send(Event::SetViewLayout(v), tx);
        changed = true;
    }
    if !holds("row_lines")
        && let Some(v) = values.get("row_lines").and_then(|v| serde_json::from_value::<inbox_core::settings::RowLines>(v.clone()).ok())
        && s.mail.settings().row_lines != v
    {
        s.send(Event::SetRowLines(v), tx);
        changed = true;
    }
    if !holds("split_width")
        && let Some(v) = values.get("split_width").and_then(Value::as_u64).and_then(|v| u16::try_from(v).ok())
        && s.mail.settings().split_width != v
    {
        s.send(Event::SetSplitWidth(v), tx);
        changed = true;
    }
    if !holds("quiet_hours")
        && let Some(v) = values.get("quiet_hours").and_then(|v| serde_json::from_value::<inbox_core::QuietHours>(v.clone()).ok())
        && s.mail.settings().quiet_hours != v
    {
        s.send(Event::SetQuietHours(v), tx);
        changed = true;
    }
    if !holds("auto_images")
        && let Some(v) = values.get("auto_images").and_then(Value::as_bool)
        && s.mail.settings().auto_images != v
    {
        s.send(Event::SetAutoImages(v), tx);
        changed = true;
    }
    if !holds("ai_row_actions")
        && let Some(v) = values.get("ai_row_actions").and_then(Value::as_bool)
        && s.mail.settings().ai_row_actions != v
    {
        s.send(Event::SetAiRowActions(v), tx);
        changed = true;
    }
    if !holds("ai_home_sorting")
        && let Some(v) = values.get("ai_home_sorting").and_then(Value::as_bool)
        && s.mail.settings().ai_home_sorting != v
    {
        s.send(Event::SetAiHomeSorting(v), tx);
        changed = true;
    }
    if !holds("contact_pictures")
        && let Some(v) = values.get("contact_pictures").and_then(Value::as_bool)
        && s.mail.settings().contact_pictures != v
    {
        s.send(Event::SetContactPictures(v), tx);
        changed = true;
    }
    if !holds("gravatar")
        && let Some(v) = values.get("gravatar").and_then(Value::as_bool)
        && s.mail.settings().gravatar != v
    {
        s.send(Event::SetGravatar(v), tx);
        changed = true;
    }
    if !holds("bundles")
        && let Some(v) = values.get("bundles").and_then(Value::as_bool)
        && s.mail.bundles() != v
    {
        s.send(Event::SetBundles(v), tx);
        changed = true;
    }
    if !holds("nav_hidden")
        && let Some(v) = values.get("nav_hidden").and_then(Value::as_bool)
        && s.mail.nav_hidden() != v
    {
        s.send(Event::SetNavigator(!v), tx);
        changed = true;
    }
    if !holds("done_after_copy")
        && let Some(v) = values.get("done_after_copy").and_then(Value::as_bool)
        && crate::mail::smart::done_after_copy() != v
    {
        s.send(Event::Glance(crate::mail::smart::Act::DoneAfterCopy(v)), tx);
        changed = true;
    }
    if !holds("ai_row_summaries")
        && let Some(v) = values.get("ai_row_summaries").and_then(Value::as_bool)
        && s.mail.settings().ai_row_summaries != v
    {
        s.send(Event::SetAiRowSummaries(v), tx);
        changed = true;
    }
    if !holds("fold_senders")
        && let Some(v) = values.get("fold_senders").and_then(Value::as_bool)
        && s.mail.settings().fold_senders != v
    {
        s.send(Event::FoldSenders(v), tx);
        changed = true;
    }
    if !holds("auto_archive_signin_codes")
        && let Some(v) = values.get("auto_archive_signin_codes").and_then(Value::as_bool)
        && s.mail.settings().auto_archive_signin_codes != v
    {
        s.send(Event::SetAutoArchiveSignin(v), tx);
        changed = true;
    }
    if !holds("keybindings_preset")
        && let Some(v) = values.get("keybindings_preset").and_then(|v| serde_json::from_value::<inbox_core::KeymapPreset>(v.clone()).ok())
        && crate::keybindings::preset() != v
    {
        crate::keybindings::reload();
        if crate::keybindings::preset() != v {
            s.send(Event::SetKeymapPreset(v), tx);
        }
        changed = true;
    }
    if !holds("notify")
        && let Some(v) = values.get("notify").and_then(|v| serde_json::from_value::<crate::native::Notify>(v.clone()).ok())
        && s.native.prefs.notify != v
    {
        s.set_mac(crate::native::MacChange::Notify(v), tx);
        changed = true;
    }
    if !holds("badge")
        && let Some(v) = values.get("badge").and_then(|v| serde_json::from_value::<crate::native::Badge>(v.clone()).ok())
        && s.native.prefs.badge_choice() != v
    {
        s.set_mac(crate::native::MacChange::Badge(v), tx);
        changed = true;
    }
    if !holds("keep_running")
        && let Some(v) = values.get("keep_running").and_then(Value::as_bool)
        && s.native.prefs.keep_running != v
    {
        s.set_mac(crate::native::MacChange::KeepRunning(v), tx);
        changed = true;
    }
    if !holds("signatures")
        && let Some(v) = values.get("signatures").and_then(|v| serde_json::from_value::<BTreeMap<String, inbox_core::Signature>>(v.clone()).ok())
    {
        let now = s.mail.settings().signatures.clone();
        if now != v {
            for address in now.keys().filter(|a| !v.contains_key(*a)) {
                s.send(Event::SetSignature(address.clone(), inbox_core::Signature::default()), tx);
            }
            for (address, signature) in &v {
                if now.get(address) != Some(signature) {
                    s.send(Event::SetSignature(address.clone(), signature.clone()), tx);
                    if let Some(field) = s.composer.signatures.get_mut(address) {
                        *field = rune::TextEdit::new(signature.text.clone());
                    }
                }
            }
            changed = true;
        }
    }
    if !holds("snippets")
        && let Some(v) = values.get("snippets").and_then(|v| serde_json::from_value::<Vec<inbox_core::Snippet>>(v.clone()).ok())
        && s.mail.settings().snippets != v
    {
        let fx = s.mail.set_snippets(v);
        s.run(fx, Some(tx));
        changed = true;
    }
    if !holds("pinned_labels")
        && let Some(v) = values.get("pinned_labels").and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
        && s.mail.labels().pinned != v
    {
        let mut labels = s.mail.labels().clone();
        labels.pinned = v;
        s.mail.set_labels(labels);
        s.save_panes();
        changed = true;
    }
    if !holds("splits")
        && let Some(v) = values.get("splits").and_then(|v| serde_json::from_value::<Vec<crate::mail::splits::Saved>>(v.clone()).ok())
        && s.mail.labels().splits != v
    {
        let mut labels = s.mail.labels().clone();
        labels.splits = v;
        s.mail.set_labels(labels);
        s.save_panes();
        changed = true;
    }
    if !holds("tab") && let Some(value) = values.get("tab") {
        let selected = value.as_str().and_then(|t| TABS.into_iter().find(|x| *x == t));
        if !s.control.attached || selected != s.control.last_service_tab {
            // A new selection may wait for the inbox. Clearing it cancels deferred navigation.
            s.control.wanted_tab = selected.filter(|&v| tab(s) != Some(v));
            s.control.last_service_tab = selected;
        }
    }
    changed
}

/// The choices that are many: an edit of one is what changed in it, not all of it, or it would undo what
/// was changed on a phone meanwhile.
const LISTS: [&str; 2] = ["signatures", "snippets"];
/// No revision: the service answers at once.
const NOW: u64 = u64::MAX;

/// One of the list's entries is open in Settings.
fn editing(s: &App, list: &str) -> bool {
    match list {
        "signatures" => s.composer.signature_open.is_some(),
        _ => s.composer.snippets.open.is_some(),
    }
}

/// What is left of these edits to send, by what the service has (`theirs`); of a list, put onto that one.
/// `before`: the lists as they were here before they were edited.
fn left_of(edits: BTreeMap<String, Value>, before: &BTreeMap<String, Value>, theirs: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    let onto = |key: &String, mine: Value| match (before.get(key), theirs.get(key)) {
        (Some(before), Some(now)) => inbox_server::agents::edited_onto(before, &mine, now).unwrap_or(mine),
        _ => mine,
    };
    edits.into_iter().map(|(key, mine)| { let mine = onto(&key, mine); (key, mine) }).filter(|(key, mine)| theirs.get(key) != Some(mine)).collect()
}

/// The last edits as the app quits. What the service has is read first: this window may not have heard of
/// a phone's change, or have reached the service at all, and then its own choices go there as when it starts.
fn last_edits(call: impl Fn(&str, Option<Value>) -> Option<Reply>, last: Last) {
    let theirs = match last.seed {
        Some(seed) => call("PUT", Some(json!({ "seed": seed }))),
        None if last.before.is_empty() => Some(Reply { revision: 0, values: BTreeMap::new() }),
        None => call("GET", None),
    };
    let Some(theirs) = theirs else { return };
    let left = left_of(last.edits, &last.before, &theirs.values);
    if !left.is_empty() {
        let _saved = call("PUT", Some(json!({ "changes": left })));
    }
}

struct Last {
    /// All choices, where the service was never reached.
    seed: Option<BTreeMap<String, Value>>,
    edits: BTreeMap<String, Value>,
    before: BTreeMap<String, Value>,
}

/// The long poll's asks, and its one answer each.
enum Ask {
    Seed(BTreeMap<String, Value>),
    Watch(u64),
    Change(BTreeMap<String, Value>),
    Finish(Last, std::sync::mpsc::Sender<()>),
}

#[derive(serde::Deserialize)]
struct Reply {
    revision: u64,
    #[serde(default)]
    values: BTreeMap<String, Value>,
}

enum Told {
    Answer(Reply),
    Failed,
}

/// The worker thread: one blocking call at a time, waking the window after each answer.
struct Link {
    asks: std::sync::mpsc::Sender<Ask>,
    told: std::sync::mpsc::Receiver<Told>,
}

impl Link {
    fn start(profile: &std::path::Path, wake: Arc<dyn Fn() + Send + Sync>) -> Option<Link> {
        use inbox_server::local::call;
        let (asks, asks_rx) = std::sync::mpsc::channel::<Ask>();
        let (told, told_rx) = std::sync::mpsc::channel::<Told>();
        let profile = profile.to_path_buf();
        let work = move || {
            while let Ok(ask) = asks_rx.recv() {
                let (method, path, body) = match ask {
                    Ask::Finish(last, finished) => {
                        last_edits(|method, body| serde_json::from_value(call(&profile, method, PATH, body.as_ref()).ok()?).ok(), last);
                        let _done = finished.send(());
                        return;
                    }
                    Ask::Seed(seed) => ("PUT", PATH.to_owned(), Some(json!({ "seed": seed }))),
                    Ask::Watch(after) => ("GET", format!("{PATH}?after={after}"), None),
                    Ask::Change(changes) => ("PUT", PATH.to_owned(), Some(json!({ "changes": changes }))),
                };
                let answer = call(&profile, method, &path, body.as_ref())
                    .map_err(|e| e.to_string())
                    .and_then(|v| serde_json::from_value::<Reply>(v).map_err(|_| "Aplos Mail's service gave an answer that couldn't be read.".to_owned()))
                    .map_or_else(|_| Told::Failed, Told::Answer);
                if told.send(answer).is_err() {
                    return;
                }
                wake();
            }
        };
        std::thread::Builder::new().name("inbox-control".into()).spawn(work).ok()?;
        Some(Link { asks, told: told_rx })
    }
}

impl Control {
    /// Says when a long poll may go again after a service that couldn't answer.
    fn failed(&mut self) {
        self.in_flight = false;
        self.sent.clear();
        self.retry = Some(Instant::now() + self.backoff);
        self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
    }

    /// The lists that were sent are the service's now, and an edit since then is one of them as they were.
    fn took_lists(&mut self) {
        for (key, mine) in std::mem::take(&mut self.sent) {
            if self.pending.get(&key) == Some(&mine) {
                self.pending.remove(&key);
            } else {
                self.before.insert(key, mine);
            }
        }
    }

    fn ask(&mut self, ask: Ask) {
        let sent = self.link.as_ref().is_some_and(|link| link.asks.send(ask).is_ok());
        if sent {
            self.in_flight = true;
        } else {
            self.link = None;
            self.failed();
        }
    }
}

/// The desktop choices the service keeps.
pub(super) struct Control {
    link: Option<Link>,
    /// The service's revision last applied.
    revision: Option<u64>,
    /// The first attach has been answered: watch from then on.
    attached: bool,
    /// One ask is out; the next waits for its answer.
    in_flight: bool,
    /// No ask before this time (the service couldn't be reached).
    retry: Option<Instant>,
    backoff: Duration,
    /// Local edits the service hasn't echoed back yet: its answers leave these keys alone.
    pending: BTreeMap<String, Value>,
    /// Of the lists among them: each as it was in this window before the edit.
    before: BTreeMap<String, Value>,
    /// The lists in the change that is out, as they were in this window then.
    sent: BTreeMap<String, Value>,
    /// What the service had when it last answered.
    heard: BTreeMap<String, Value>,
    /// A list was edited, or came while its editor was open: once it is closed, the service's is read first.
    read_first: bool,
    /// The service's inbox tab, while the person is elsewhere in the app.
    wanted_tab: Option<&'static str>,
    last_service_tab: Option<&'static str>,
    known: Known,
}

impl Default for Control {
    fn default() -> Control {
        Control { link: None, revision: None, attached: false, in_flight: false, retry: None, backoff: BACKOFF, pending: BTreeMap::new(), before: BTreeMap::new(), sent: BTreeMap::new(), heard: BTreeMap::new(), read_first: false, wanted_tab: None, last_service_tab: None, known: Known::default() }
    }
}

/// Keeps the service's copy of the choices current, and the app's. False with no service (the
/// engine in this process, or the store, is the whole truth then).
pub(super) fn tick(s: &mut App, tx: &mut rune::Tx) -> bool {
    if !s.engine.as_ref().is_some_and(Mailer::remote) {
        return false;
    }
    if !s.control.known.initialized {
        s.control.known = Known::capture(s);
    }
    take_edits(s);
    let mut changed = answers(s, tx);
    if let Some(wanted) = s.control.wanted_tab {
        if tab(s) == Some(wanted) {
            s.control.wanted_tab = None;
        } else if s.mail.splits_here() && s.mail.open_key().is_none() && s.mail.finder().is_none() && s.composer.draft.is_none() && *s.mail.overlay() == Overlay::None {
            s.send(Event::SetTab(wanted), tx);
            s.control.wanted_tab = None;
            s.control.known = Known::capture(s);
            changed = true;
        }
    }
    let waiting = s.control.retry.is_some_and(|at| Instant::now() < at);
    if s.control.link.is_none() && !waiting {
        let wake = s.wake_up();
        s.control.link = Link::start(&s.profile.path, wake);
        if s.control.link.is_none() {
            s.control.failed();
        }
    }
    if waiting || s.control.link.is_none() {
        return changed;
    }
    if s.control.in_flight {
        return changed;
    }
    ask_next(s);
    changed
}

/// The next ask of the service: this window's choices to begin with, then its changes, else what is new.
fn ask_next(s: &mut App) {
    let typing = LISTS.into_iter().any(|key| editing(s, key));
    let c = &mut s.control;
    if !c.attached {
        // (The lists without the edits, which go there as edits.)
        let mut seed = c.known.values.clone();
        seed.extend(c.before.clone());
        return c.ask(Ask::Seed(seed));
    }
    if c.read_first && !typing {
        return c.ask(Ask::Watch(NOW));
    }
    let (lists, mut ready): (BTreeMap<_, _>, BTreeMap<_, _>) = c.pending.clone().into_iter().partition(|(key, _)| LISTS.contains(&key.as_str()));
    if !c.read_first {
        c.sent.clone_from(&lists);
        ready.extend(lists);
    }
    if !ready.is_empty() {
        c.ask(Ask::Change(left_of(ready, &c.before, &c.heard)));
    } else if let Some(revision) = c.revision {
        c.ask(Ask::Watch(revision));
    }
}

/// A choice the person made while an ask was out waits for its answer (pending), so that
/// answer is applied around it. Taken before any answer is applied: one asked for before the
/// choice can't put the old value back.
fn take_edits(s: &mut App) {
    if !differs(s, &s.control.known) {
        return;
    }
    let now = Known::capture(s);
    let edits = changes(&s.control.known, &now);
    if edits.contains_key("tab") {
        s.control.wanted_tab = None;
    }
    let was = std::mem::replace(&mut s.control.known, now).values;
    for key in LISTS.into_iter().filter(|key| edits.contains_key(*key)) {
        if let Some(value) = was.get(key) {
            s.control.before.entry(key.to_owned()).or_insert_with(|| value.clone());
        }
        s.control.read_first = true;
    }
    s.control.pending.extend(edits);
}

/// Takes what the link has answered, applying each answer's choices. Returns whether the app
/// changed.
fn answers(s: &mut App, tx: &mut rune::Tx) -> bool {
    let mut told = Vec::new();
    if let Some(link) = &s.control.link {
        while let Ok(answer) = link.told.try_recv() {
            told.push(answer);
        }
    }
    let mut changed = false;
    for answer in told {
        s.control.in_flight = false;
        match answer {
            Told::Failed => s.control.failed(),
            Told::Answer(reply) => {
                s.control.backoff = BACKOFF;
                s.control.retry = None;
                // One ask is out at a time, so this answer is the newest (a service that
                // restarted may have a lower revision). What it has of an edit is the edit;
                // anything else stays on its way.
                s.control.took_lists();
                let left = left_of(s.control.pending.clone(), &s.control.before, &reply.values);
                s.control.pending.retain(|key, _| left.contains_key(key));
                s.control.before.retain(|key, _| left.contains_key(key));
                // A list whose editor is open waits, so that nothing moves under the cursor.
                let open: Vec<&str> = LISTS.into_iter().filter(|key| editing(s, key)).collect();
                s.control.read_first = open.iter().any(|key| reply.values.get(*key) != s.control.known.values.get(*key));
                let held: Vec<String> = s.control.pending.keys().cloned().chain(open.into_iter().map(str::to_owned)).collect();
                if apply(s, tx, &reply.values, &held) {
                    changed = true;
                    // What the app shows now is what the next frame compares against: applying
                    // the service's answer isn't a choice the person made.
                    s.control.known = Known::capture(s);
                }
                if s.control.revision != Some(reply.revision) {
                    crate::keybindings::reload();
                }
                s.control.revision = Some(reply.revision);
                s.control.heard = reply.values;
                s.control.attached = true;
            }
        }
    }
    changed
}

/// A JSON value of anything the model keeps.
fn json<T: serde::Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// On normal quit, let the existing worker finish the last local edits before stopping the service.
/// Queue behind any previous write, so an older request cannot undo a newer local choice.
pub(super) fn finish(s: &mut App) {
    s.lists_closed();
    if s.control.link.is_none() || !s.control.known.initialized { return; }
    take_edits(s);
    if s.control.pending.is_empty() { return; }
    let c = &mut s.control;
    // (Changed again since they were sent: from there. The same: as if they hadn't arrived.)
    let sent = std::mem::take(&mut c.sent).into_iter().filter(|(key, mine)| c.pending.get(key) != Some(mine));
    c.before.extend(sent);
    let seed = (!c.attached).then(|| c.known.values.clone().into_iter().chain(c.before.clone()).collect());
    let last = Last { seed, edits: c.pending.clone(), before: c.before.clone() };
    let (done, wait) = std::sync::mpsc::channel();
    if s.control.link.as_ref().is_some_and(|link| link.asks.send(Ask::Finish(last, done)).is_ok()) {
        let _done = wait.recv_timeout(Duration::from_secs(4));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::app::questions::Ran;

    fn signature(text: &str) -> inbox_core::Signature {
        inbox_core::Signature { text: text.into(), gmail_offered: true }
    }

    /// A service that keeps the choices, and answers when it is told to.
    struct Service {
        values: BTreeMap<String, Value>,
        revision: u64,
        asked: std::sync::mpsc::Receiver<Ask>,
        told: std::sync::mpsc::Sender<Told>,
    }
    impl Service {
        /// The window, and a service that has these lists and nothing else yet.
        fn start(name: &str, values: Value) -> (Ran, Service) {
            let mut ran = Ran::new(name);
            let ((asks, asked), (told, answered)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
            let s = &mut ran.rt.state;
            s.control.known = Known::capture(s);
            s.control.link = Some(Link { asks, told: answered });
            (ran, Service { values: serde_json::from_value(values).unwrap(), revision: 1, asked, told })
        }
        /// What a phone changes there.
        fn phone(&mut self, key: &str, value: Value) {
            self.values.insert(key.into(), value);
            self.revision += 1;
        }
        /// What was asked is done, and not answered yet: the answer.
        fn takes(&mut self) -> Told {
            match self.asked.try_recv().expect("something is asked") {
                Ask::Seed(seed) => {
                    for (key, value) in seed {
                        self.values.entry(key).or_insert(value);
                    }
                }
                Ask::Change(changes) => {
                    self.values.extend(changes);
                    self.revision += 1;
                }
                Ask::Watch(_) | Ask::Finish(..) => {}
            }
            Told::Answer(Reply { revision: self.revision, values: self.values.clone() })
        }
    }
    /// One look of the window at its choices and at what was answered, and its next ask.
    fn look(ran: &mut Ran) {
        ran.rt.update(|s, tx| {
            take_edits(s);
            answers(s, tx);
            if !s.control.in_flight {
                ask_next(s);
            }
        });
        ran.frames();
    }
    fn rounds(ran: &mut Ran, service: &mut Service) {
        for _ in 0..6 {
            look(ran);
            let answer = service.takes();
            service.told.send(answer).unwrap();
        }
        look(ran);
    }
    fn sign(ran: &mut Ran, address: &str, text: &str) {
        let (address, signature) = (address.to_owned(), signature(text));
        ran.rt.update(move |s, tx| s.send(Event::SetSignature(address, signature), tx));
        ran.frames();
    }
    fn signatures(ran: &Ran) -> Value {
        json(&ran.rt.state.mail.settings().signatures)
    }

    /// A signature changed here before the service was reached is that one signature: what a phone changed
    /// meanwhile stays, here and there.
    #[test]
    fn a_signature_changed_before_the_service_is_reached_leaves_the_others() {
        let (mut ran, mut service) = Service::start("control-early", json!({"signatures": {"a@example.com": signature("Phone"), "b@example.com": signature("Old")}}));
        sign(&mut ran, "a@example.com", "Old");
        sign(&mut ran, "b@example.com", "Old");
        let s = &mut ran.rt.state;
        s.control.known = Known::capture(s);
        sign(&mut ran, "b@example.com", "Mine");
        rounds(&mut ran, &mut service);
        let both = json!({"a@example.com": signature("Phone"), "b@example.com": signature("Mine")});
        assert_eq!((&service.values["signatures"], &signatures(&ran)), (&both, &both));
        assert!(ran.rt.state.control.pending.is_empty() && ran.rt.state.control.before.is_empty());
    }

    /// Typed, and taken back while the first is on its way: the answer doesn't bring it back.
    #[test]
    fn what_was_taken_back_stays_taken_back() {
        let old = json!({"a@example.com": signature("Old")});
        let (mut ran, mut service) = Service::start("control-back", json!({"signatures": old}));
        sign(&mut ran, "a@example.com", "Old");
        rounds(&mut ran, &mut service);
        sign(&mut ran, "a@example.com", "Oldx");
        while service.values["signatures"] == old {
            look(&mut ran);
            let answer = service.takes();
            if service.values["signatures"] != old {
                sign(&mut ran, "a@example.com", "Old");
            }
            service.told.send(answer).unwrap();
        }
        rounds(&mut ran, &mut service);
        assert_eq!((&service.values["signatures"], &signatures(&ran)), (&old, &old));
    }

    /// A saved reply renamed here while a phone changes another: nothing moves under the cursor and nothing
    /// half typed goes out; once it is closed both changes are there.
    #[test]
    fn a_saved_reply_renamed_while_a_phone_changes_another() {
        use crate::parts::snippets::Act;
        let snippet = |name: &str, text: &str| json!({"name": name, "text": text});
        let first = json!([snippet("ty", "Thanks!"), snippet("bye", "Bye")]);
        let (mut ran, mut service) = Service::start("control-rename", json!({"snippets": first}));
        rounds(&mut ran, &mut service);
        let shown = |ran: &Ran| json(&ran.rt.state.mail.settings().snippets);
        assert_eq!(shown(&ran), first);
        ran.send(Event::Snippet(Act::Open(Some(0))));
        let theirs = json!([snippet("ty", "Thanks!"), snippet("bye", "From the phone")]);
        for (n, typed) in ["tyx", "tyxy"].into_iter().enumerate() {
            ran.rt.state.composer.snippets.name = rune::TextEdit::new(typed);
            ran.send(Event::Snippet(Act::Edited));
            if n == 0 {
                service.phone("snippets", theirs.clone());
            }
            rounds(&mut ran, &mut service);
            assert_eq!(shown(&ran), json!([snippet(typed, "Thanks!"), snippet("bye", "Bye")]), "still as it is open");
            assert_eq!(service.values["snippets"], theirs);
        }
        // (Leaving the page closes it too.)
        ran.rt.state.set_settings_section(crate::parts::settings::Section::Look);
        rounds(&mut ran, &mut service);
        let both = json!([snippet("bye", "From the phone"), snippet("tyxy", "Thanks!")]);
        assert_eq!((&service.values["snippets"], &shown(&ran)), (&both, &both));
    }

    /// The window closed with a signature's editor open only hides, and Settings with it: what was typed
    /// goes to the service all the same.
    #[test]
    fn closing_the_window_sends_what_is_open() {
        let old = json!({"a@example.com": signature("Old")});
        let (mut ran, mut service) = Service::start("control-closed", json!({"signatures": old}));
        rounds(&mut ran, &mut service);
        ran.rt.state.composer.signature_open = Some("a@example.com".into());
        sign(&mut ran, "a@example.com", "Typed");
        rounds(&mut ran, &mut service);
        assert_eq!(service.values["signatures"], old, "not while it is open");
        ran.rt.update(crate::native::on_close);
        rounds(&mut ran, &mut service);
        assert_eq!(service.values["signatures"], json!({"a@example.com": signature("Typed")}));
    }

    /// Quitting with a new saved reply open that nothing was written in: it isn't kept.
    #[test]
    fn quitting_keeps_no_empty_saved_reply() {
        let first = json!([{"name": "ty", "text": "Thanks!"}]);
        let (mut ran, mut service) = Service::start("control-empty", json!({"snippets": first}));
        rounds(&mut ran, &mut service);
        ran.send(Event::Snippet(crate::parts::snippets::Act::New));
        look(&mut ran);
        assert!(ran.rt.state.control.pending.contains_key("snippets"), "seen as an edit already");
        let last = std::thread::spawn(move || {
            loop {
                if let Ask::Finish(last, done) = service.asked.recv().unwrap() {
                    done.send(()).unwrap();
                    return last;
                }
            }
        });
        finish(&mut ran.rt.state);
        assert_eq!(last.join().unwrap().edits.get("snippets"), Some(&first));
        assert_eq!(json(&ran.rt.state.mail.settings().snippets), first);
    }

    /// The same when the app quits at that moment: its choices go as when it starts, and of its last edits
    /// only what isn't there yet.
    #[test]
    fn quitting_before_the_service_is_reached_leaves_the_others() {
        let (old, phone) = (json!({"a@example.com": signature("Old"), "b@example.com": signature("Old")}), json!({"a@example.com": signature("Phone"), "b@example.com": signature("Old")}));
        let mine = json!({"a@example.com": signature("Old"), "b@example.com": signature("Mine")});
        let both = json!({"a@example.com": signature("Phone"), "b@example.com": signature("Mine")});
        let of = |value: &Value| BTreeMap::from([("signatures".to_owned(), value.clone())]);
        for (seed, has, sends) in [
            // Never reached, and a list of its own there already: that one is kept, and gets the edit.
            (Some(of(&mine)), &phone, Some(&both)),
            // Never reached, and joined there with what the phone had changed: nothing is left to say.
            (Some(of(&mine)), &both, None),
            // Reached before, and the phone's change not heard of yet.
            (None, &phone, Some(&both)),
        ] {
            let (said, first) = (std::cell::RefCell::new(Vec::new()), if seed.is_some() { "seed" } else { "" });
            let call = |method: &str, body: Option<Value>| {
                said.borrow_mut().push((method.to_owned(), body));
                Some(Reply { revision: 1, values: of(has) })
            };
            last_edits(call, Last { seed, edits: of(&mine), before: of(&old) });
            let said = said.into_inner();
            assert_eq!(said[0].1.as_ref().map_or("", |b| b.as_object().unwrap().keys().next().unwrap()), first);
            assert_eq!(said.get(1).map(|(_, b)| b.clone().unwrap()), sends.map(|s| json!({"changes": {"signatures": s}})));
        }
    }

    /// What a phone or an agent changes in the service is what the open window has, each on its own; one
    /// the person is changing right now is left to them.
    #[test]
    fn the_window_takes_what_was_changed_elsewhere() {
        let mut ran = Ran::new("control-elsewhere");
        let take = |ran: &mut Ran, values: Value, held: &[String]| {
            let values: BTreeMap<String, Value> = serde_json::from_value(values).expect("values");
            let held = held.to_vec();
            ran.rt.update(move |s, tx| {
                apply(s, tx, &values, &held);
            });
            ran.frames();
        };
        let now = |ran: &Ran| {
            let s = ran.rt.state.mail.settings();
            (s.auto_images, s.ai_row_summaries, s.ai_row_actions, s.ai_home_sorting, ran.rt.state.mail.bundles())
        };
        assert_eq!(now(&ran), (true, true, true, true, false));
        take(&mut ran, json!({"auto_images": false, "ai_row_summaries": false, "ai_row_actions": false, "ai_home_sorting": false, "bundles": true}), &[]);
        assert_eq!(now(&ran), (false, false, false, false, true));
        take(&mut ran, json!({"auto_images": true, "ai_row_summaries": true}), &["auto_images".to_owned()]);
        assert_eq!(now(&ran), (false, true, false, false, true));
        // And all of them are among what the app sends in its turn.
        let sent = Known::capture(&ran.rt.state).values;
        assert!(KEYS.iter().all(|key| sent.contains_key(*key)), "{:?}", KEYS.iter().filter(|k| !sent.contains_key(**k)).collect::<Vec<_>>());
    }
}
