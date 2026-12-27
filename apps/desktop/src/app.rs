//! The app: its state (the mail model, the engine that owns the mail, what Rune needs for text
//! fields and panes, the accounts settings), how events reach the mail model, how its effects
//! run, and how the engine's answers come back between frames. The engine runs on threads of
//! its own; nothing here waits on it, the disk or the network, except headless runs, which let
//! the engine settle before their first frame so scenes and scripts start from the same state.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::time::Instant;

use inbox_core::LocalClock;
use inbox_api::{AccountInput, Answer, Authorization, Command, CompletionMode, ContentState, Event as EngineEvent, Fault, Key, Notice as EngineNotice};
use zeroize::Zeroizing;
use rune::{KeyEvent, TextEdit, Tx, Waker};

use crate::accounts::{Accounts, Action, Field, Status};
use crate::backend::{Pending, Profile, command};
use crate::host::Host;
use crate::compose::{Composer, Field as ComposeField, Mode};
use crate::html::{Html, Look as HtmlLook};
use crate::layout::Layout;
use crate::mailer::Mailer;
use crate::mail::{Changed, ComposeAct, Effect, Event, FocusTarget, Mail, Notice, NoticeKind, Overlay, Req, UndoRef};
use crate::parts::{commands, list, thread};
use crate::store::{Saved, Store};
use crate::{keys, theme};

#[cfg(not(target_arch = "wasm32"))]
mod control;
#[cfg(not(target_arch = "wasm32"))]
mod native_control;
mod followup;
mod quiet;
// When each conversation waiting in Reminders comes back (app/reminders.rs).
mod reminders;
// Draft with OpenCode's requests (crate::write).
mod write;
// Reply chips' requests (mail/chips.rs).
mod chips;
// Words typed where every letter is a command (app/typing.rs).
mod typing;
// Return on a focused button (app/enter.rs).
mod enter;
// Aplos suggested action execution, URL verification, and safe AI draft insertion.
mod triage_actions;
pub(crate) use triage_actions::{SIGN_IN, sign_in};
#[cfg(test)]
mod left_drafts;
#[cfg(test)]
mod far_row;
#[cfg(test)]
mod private_draft;
#[cfg(test)]
mod held_rows;
#[cfg(test)]
mod box_quick;
#[cfg(test)]
mod questions;
#[cfg(test)]
mod setup_again;
#[cfg(test)]
mod setup_beside;
#[cfg(all(feature = "lab", not(target_arch = "wasm32")))]
mod trying;
#[cfg(not(all(feature = "lab", not(target_arch = "wasm32"))))]
#[path = "app/not_trying.rs"]
mod trying;
#[cfg(test)]
mod found_keys;
#[cfg(test)]
mod box_words;
#[cfg(test)]
mod went_on;
#[cfg(test)]
mod undo_moves;
#[cfg(test)]
mod rows_spoken;
#[cfg(test)]
mod receipts_virtual_tests;
#[cfg(test)]
mod no_nudges;
#[cfg(test)]
mod not_remove;
#[cfg(test)]
mod on_service;
#[cfg(test)]
mod removed_sending;
#[cfg(test)]
mod too_late;
#[cfg(test)]
mod refused;
#[cfg(test)]
mod did_you_mean;
#[cfg(test)]
mod signin_says;
#[cfg(test)]
mod own_addresses;
#[cfg(test)]
mod settings_pages;
#[cfg(test)]
mod asked_after_adding;
#[cfg(test)]
mod addresses_note;
#[cfg(test)]
mod phone_page;
#[cfg(test)]
mod asked;
// Snippets: the message's offer and Settings › Snippets (parts/snippets.rs).
mod snippets;
/// Autopilot rules' asks and answers (app/rules.rs).
mod rules;
#[cfg(test)]
mod quiet_rounds;

pub const APP_ID: &str = "me.kainoa.aplos";

/// How long one poll spends draining the engine before it leaves the rest for the next frame.
const DRAIN: Duration = Duration::from_millis(2);
/// How long, in seconds, the settings file goes between two writes of when each account last
/// synced (an account's first time is written at once). They're only read at launch.
const SYNCED_EVERY: f64 = 600.0;

pub struct App {
    pub mail: Mail,
    engine: Option<Mailer>,
    /// The engine's word on messages on their way (subscribed before they're listed).
    outgoing_sub: Option<crate::mailer::OutgoingSubscription>,
    /// The engine's repairs of the mail store (native/launch.rs holds the launch on them).
    pub(crate) repairs: Option<crate::mailer::RepairSubscription>,
    /// The engine's word that a Google sign-in's browser came back (round 7): "Finishing
    /// sign-in…", with Cancel (5W6).
    sign_in_sub: Option<crate::mailer::SignInSubscription>,
    /// A repair of the mail store in this session (round 8): Repairing, Repaired, Refused.
    repair_sub: Option<crate::mailer::RepairSubscription>,
    /// Where each draft is saved on the account, as it changes (round 8's draft sync).
    draft_sub: Option<crate::mailer::DraftSubscription>,
    pending: HashMap<u64, Pending>,
    /// Why the service couldn't be started, if it couldn't.
    service_failure: crate::mailer::ServiceFailure,
    /// Since when the service has been away, whether it was ever there, and the link last seen.
    link_away: Option<Instant>,
    link_opened: bool,
    link_last: inbox_client::Link,
    link_said: Option<&'static str>,
    /// Whether this computer's service keeps ending by a fault, and when that was last looked up.
    service_stops: bool,
    service_looked: Option<Instant>,
    /// The engine in this process has ended by itself.
    engine_ended: bool,
    /// Settings › Servers: the Macs, and Remote access.
    pub servers: crate::servers::Servers,
    pub remote: crate::remote::Remote,
    /// Settings › Your iPhone.
    pub phone: crate::phone::Phone,
    /// The server the app is on, and the view of the Macs it last gave (and when).
    server_now: Option<String>,
    macs: Option<(inbox_api::mesh::MeshView, i64)>,
    macs_said: Option<Instant>,
    /// When the app last moved to another server: its directory is that one's a moment later.
    moved_at: Option<Instant>,
    /// Which server each request only one server can answer was asked of.
    asked_of: HashMap<u64, Option<String>>,
    /// The first run's try-out: adding an account is played, nothing typed goes anywhere.
    trying: Option<trying::Trying>,
    /// Those that went with their server, until it's known which the app is on now.
    parted: Vec<(Option<String>, Parted)>,
    /// A way to another Mac's server being made ready, to move to at a quiet moment.
    #[cfg(not(target_arch = "wasm32"))]
    toward: Option<Toward>,
    /// Files on their way from another Mac, or read to go to it.
    #[cfg(not(target_arch = "wasm32"))]
    carried: (std::sync::mpsc::Sender<Carried>, std::sync::mpsc::Receiver<Carried>),
    /// The service's version this page began with, and a later one it should be reloaded for.
    #[cfg(target_arch = "wasm32")]
    service_was: Option<inbox_client::Service>,
    #[cfg(target_arch = "wasm32")]
    updated: Option<Updated>,
    /// The keyboard is up, and how many more times the caret is brought into view for it.
    #[cfg(target_arch = "wasm32")]
    keyboard: Option<u8>,
    /// The directory revision DismissRepair was sent at (once per page).
    repair_dismissed: Option<u64>,
    waker: Arc<Mutex<Option<Waker>>>,
    /// How far the engine has got with attachments being fetched.
    transfers: Option<crate::mailer::TransferSubscription>,
    pub reply: TextEdit,
    pub query: TextEdit,
    /// The list pane's search field.
    pub find: TextEdit,
    /// Active section in the full Settings sheet.
    pub settings_section: crate::parts::settings::Section,
    /// Live search field in the Settings sidebar.
    pub settings_search: TextEdit,
    /// Unified right-hand sidebar search & command field (`parts/unified_sidebar.rs`).
    pub unified_search: TextEdit,
    /// Unified right-hand sidebar multi-turn AI chat input (`parts/unified_sidebar.rs`).
    pub unified_chat: TextEdit,
    /// Last `mail.ai.rev` for which `apply_ai_draft_from_state()` ran.
    ai_applied_draft_rev: u64,
    /// Last `mail.ai.config_rev` synced into `mail.ai_base_url_input`.
    ai_synced_config_rev: u64,
    /// Last saved `personal_context` synced into `mail.ai_personal_context`.
    ai_synced_personal_context: String,
    /// Last `mail.ai.key_saved_rev` that cleared & collapsed the API key editor.
    ai_synced_key_saved_rev: u64,
    /// Effects that need a frame's Tx, taken when there was none (`App::run`).
    deferred: Vec<Effect>,
    /// Where the open conversation's page goes, asked for before it was on screen (its page in,
    /// its formatting not yet: shell/zen.rs reader_visible): placed in the change that first draws
    /// it (`place_reader`).
    reader_place: Option<(inbox_api::Key, crate::mail::Opening)>,
    /// The conversation the reader has been placed for since it was last drawn: it's placed once,
    /// the change that first draws it.
    placed: Option<inbox_api::Key>,
    /// A draft deleted from the Drafts list is on its way back: it returns to the list, closed.
    quiet_back: bool,
    /// The refused messages the last such notice was about, and what it said.
    refused_said: (Vec<String>, String),
    /// When each address's mail was last seen to go out under another (`compose::rewritten`), and when
    /// this start began.
    rewritten_said: std::collections::HashMap<(String, String), i64>,
    /// Other profiles' `Frame::addresses_asked`, kept as they are; this one's accounts whose mail was
    /// looked at since the start, with whether all of it was here by then; and when a standing note was
    /// last answered.
    asked_other: Vec<(String, String)>,
    /// The accounts added since the start; and that one of them is iCloud's and its mail names no
    /// other address, which is still to be said.
    added_now: Vec<String>,
    no_aliases_seen: bool,
    ask_looked: std::collections::HashMap<String, Looked>,
    note_answered: Option<Instant>,
    ask_focus: Option<String>,
    began_ms: i64,
    /// The window's width as the view last laid it out (0 before the first frame).
    pub window_width: std::cell::Cell<f32>,
    /// Split view (shell/split.rs): where its divider is being dragged to, and whether the
    /// window last laid out had Split's room.
    pub split_drag: std::cell::Cell<Option<f32>>,
    pub split_fits: std::cell::Cell<Option<bool>>,
    /// The reader's height as the last frame laid it out (the window less the band).
    pub window_height: std::cell::Cell<f32>,
    /// A key to give the keys to at the next poll (asked for where there was no Tx).
    focus_next: Option<String>,
    /// A text field that asked for the keys and hasn't had them yet, and how many frames have
    /// begun since (5W1): typing goes into it, not to single-letter commands, until it has them,
    /// stops being wanted (its surface closed) or two frames pass without them (it won't come).
    asked: Option<(Wanted, u8)>,
    /// Typing is swallowed until then: a field the person asked for didn't open.
    swallow_until: f64,
    /// The engine was asked for the image senders (and given the settings file's) this run.
    images_asked: bool,
    /// The letter that last opened a field, and whether it has come back up (`App::blocks_opener`).
    opener: Option<(char, bool)>,
    /// The tab last brought into sight, its place among the tabs, and the window's width then.
    tab_in_sight: Option<(String, usize, i32)>,
    /// A Return that went on to a button as Space (app/enter.rs).
    entered: Option<enter::Sent>,
    /// The button a sheet was opened from by the keys, which it gives them back to (app/enter.rs).
    from_button: enter::From,
    /// A mailbox just opened: its list holds its top until then while its pages land, unless
    /// the person moves the cursor off its first row.
    top_until: f64,
    /// Until when the list is kept at its top after new mail landed there.
    stick_until: f64,
    /// A restored place's scroll, applied once its list has rows.
    restore_scroll: Option<f32>,
    /// Waiting for `visible_rows` / `receipts_visible_rows` after `restore_scroll` applied
    /// `scroll_to_instant`, so `rest_cursor()` lands in sight rather than on row 0; expires
    /// after a brief deadline if the reported range did not change.
    restore_scroll_wait: Option<f64>,
    /// A restored place's cursor whose row isn't here yet (further down, or gone), and until when
    /// it's waited for.
    restore_cursor: Option<(crate::mail::Item, Instant)>,
    /// What the account being removed hadn't sent.
    unsent: Vec<crate::compose::Draft>,
    /// What was in doubt in the engine (`NotFound`, `Unclear`, `Maybe`): kept as a draft with
    /// `went: true` if the account goes, left to `ListOutgoing` if the removal fails.
    unsure_left: Vec<crate::compose::Draft>,
    /// Pairs `(detached_here_id, engine_taken_back_id)` collected when `UndoSend` succeeds during
    /// account removal: if removal fails, both end up in Drafts and are marked so each says which
    /// version it is.
    taken_back_twins: Vec<(String, String)>,
    /// And what it may have: on its way out, and too late to take back.
    may_have_left: Vec<crate::compose::Draft>,
    /// And whether an answer to an invitation was taken back.
    answer_unsent: bool,
    /// How many of its emails are asked back and not answered for yet.
    asked_back: usize,
    /// Its removal couldn't be asked for, and why: said once those answers are in.
    not_begun: Option<(String, Fault)>,
    /// "Remind me if no reply" chosen on a conversation: its words, for the engine's answer.
    followup_notice: Option<(String, Option<String>)>,
    /// The pages it opened.
    #[cfg(test)]
    pages: Vec<String>,
    /// The mail's own files it opened, asked where to save, or brought the keys to.
    #[cfg(test)]
    files_opened: Vec<String>,
    /// What was asked of a conversation just opened, whose messages aren't here yet.
    when_read: Option<(inbox_api::Key, Event, Instant)>,
    /// The keys pressed one after another with no field to take them.
    typed_run: typing::Run,
    /// The row chosen for a list that had none (rest_cursor): not the person's choice.
    rested: Option<crate::mail::Item>,
    /// The notice's emptying bar, for the notice it belongs to.
    pub notice_timer: Option<(u64, rune::Tween<[f32; 4]>)>,
    /// What the bar was made for: the notice, when it goes, since when it stood still.
    notice_stamp: Option<(u64, u64, Option<u64>)>,
    /// A message's notice the app keeps saying where it is (`tend_send_notice`): the notice's id,
    /// the message's, and when its hold ends.
    send_notice: Option<(u64, u64, f64)>,
    /// What the rows of messages in their hold last said (`parts::compose::hold_words`): the rows
    /// and Sent's strip count down with the card (N1).
    hold_said: Vec<(u64, String)>,
    /// The keys were on the notice's button last frame (its time stands still meanwhile).
    notice_focused: bool,
    /// A notice that came where none was up, and the frame it came in: drawn from the next frame
    /// on, so it enters on its own motion (`notice::notice`'s `entering`).
    notice_entering: Option<(u64, u64)>,
    /// Frames polled so far (`notice_entering`'s clock).
    frames: u64,
    /// Lasting problems already said (`tend_troubles`), by account (None: offline).
    troubles: HashMap<Option<String>, TroubleSaid>,
    /// Accounts the person asked to try again, and when that try ended (None: still going): one
    /// still failing a moment after says so again.
    retried: Vec<(String, Option<f64>)>,
    pub accounts: Accounts,
    /// The engine couldn't open the profile.
    pub fault: Option<Fault>,
    /// A Google sign-in page waiting for a frame that can open the browser.
    sign_in_page: Option<Zeroizing<String>>,
    #[cfg(not(target_arch = "wasm32"))]
    callback: Option<crate::accounts::Callback>,
    /// The Google client configuration's path from the settings file, if it names one.
    google_saved: Option<std::path::PathBuf>,
    profile: Profile,
    pub(crate) headless: bool,
    /// The conversation Quick Look was opened over, while it may be up (headless: as if it were).
    quick_look_over: Option<inbox_api::Key>,
    /// Inbox's own Quick Look, where the system has no panel (preview.rs).
    pub(crate) preview: Option<crate::preview::Preview>,
    /// The preview's picture and whether it had finished decoding at the last poll: the frame
    /// that draws it (or another one) is asked for when either changes.
    preview_ready: Option<([u8; 32], bool)>,
    /// A headless run paced to the wall clock (`--realtime`): it lets the engine work between
    /// frames as a window does, rather than waiting for it.
    realtime: bool,
    store: Store,
    /// When the sync times were last written to the settings file, on the window's clock.
    synced_saved: Option<f64>,
    #[cfg(not(target_arch = "wasm32"))]
    control: control::Control,
    #[cfg(not(target_arch = "wasm32"))]
    native_control: native_control::NativeControl,
    metrics: Metrics,
    /// Sender HTML: the documents the reader shows and their preparation.
    pub html: Html,
    /// The last conversation or sender filed by hand (app/triage_actions.rs).
    filings: Vec<triage_actions::Filing>,
    /// The next one's number: never one used before.
    next_filing: u64,
    /// The engine request that opened the conversation in the reader, which closing it names.
    open_request: Option<u64>,
    /// The message being written and those on their way.
    pub composer: Composer,
    /// The directory revision the outbox last listed drafts for.
    composer_dir: u64,
    /// "Open in browser" files, removed as the app quits.
    opened_files: std::cell::RefCell<Vec<std::path::PathBuf>>,
    /// The find marks last asked for: (query, formatted messages laid out, documents installed).
    find_marks_for: Option<(String, Vec<String>, u64)>,
    /// The formatted match last made current.
    find_current_for: Option<(String, usize)>,
    /// The app's place in the system: its menu bar, window title and frame (`native`).
    pub(crate) native: crate::native::Native,
    /// "Now", the zone and the hour setting kept current (`clock`).
    ticker: crate::clock::Ticker,
    /// The first run's "Add your mail" was shown and closed (store::Frame::welcomed).
    welcomed: bool,
    /// The first minutes' coach (coach.rs): showing, finished or skipped once (store::Frame::coached),
    /// and due once the first account added from the first-run page has mail listed.
    pub(crate) coach: Option<crate::coach::Coach>,
    /// The first run (onboard/): its pages in place of the app until an account of the person's
    /// own is here, then the hand-off into the inbox.
    pub(crate) onboard: crate::onboard::Onboard,
    coached: bool,
    coach_due: bool,
    /// An address whose sign-in waited on the browser when the app last closed (7N5).
    signing_in: Option<String>,
    /// Microsoft accounts other profiles remember (kept as they are when this one saves), and
    /// whether this profile's changed since the last save.
    ms_other: Vec<(String, String, String)>,
    ms_dirty: bool,
    /// An account was just added and the directory doesn't list it yet: the first run's sheet
    /// isn't opened again meanwhile ("no accounts" for a moment).
    just_added: bool,
    /// Polls left to give the new account's list the keys (focus_list_after_add).
    focus_list_tries: u8,
    /// When the app last asked every account for new mail (launch, a wake, Check for new mail);
    /// None until the first, at launch once the accounts are known.
    checked: Option<Instant>,
    /// Settings › Agents: the person's own agents on this Mac.
    pub agents: crate::agents::Agents,
    /// User themes watcher has been started (deferred to `on_ready` when using a built-in theme).
    themes_started: bool,
    /// The next view loads the fallback fonts.
    warm_fonts: std::cell::Cell<bool>,
    /// Deterministic headless showcase schedule for `--scene arrivals-demo` (`None` in normal use).
    pub(crate) arrivals_demo: Option<ArrivalsDemo>,
}

#[derive(Clone, Debug)]
pub(crate) struct ArrivalsDemo {
    pub(crate) stage: u8,
    /// What arriving mail is made from where the list has none left ("peace-mail").
    pub(crate) like: Option<inbox_api::Summary>,
}

/// Timings for INBOX_METRICS=1: launch to the first list landing and to the frame after it,
/// every five seconds the longest the app spent between frames taking the engine's news, and
/// for each conversation the person opens, the time to its first readable message and to all.
struct Metrics {
    opened: Option<(Key, Instant, bool)>,
    /// The cursor's conversation since the key that moved it there, until its page is complete
    /// (`thread::page_complete`): "inbox: reader complete N ms".
    stepped: Option<(Key, Instant)>,
    /// What of the stepped-to page has come: its page, its bodies, its formatting (ms).
    stage: [Option<f64>; 3],
    /// The first conversation shown after launch is complete ("inbox: reader at launch").
    launch_reader: bool,
    /// The opened conversation, until one of its messages shows as sender HTML.
    formatted: Option<(Key, Instant)>,
    launched: Instant,
    landed: Option<Duration>,
    painted: bool,
    report: bool,
    window: Option<Instant>,
    longest_poll: Duration,
    polls: u32,
}

/// How long a way to another Mac may take to be ready, and how long until it's tried again.
#[cfg(not(target_arch = "wasm32"))]
const TOWARD_LIMIT: Duration = Duration::from_secs(10);
#[cfg(not(target_arch = "wasm32"))]
const TOWARD_AGAIN: Duration = Duration::from_secs(30);
/// The largest file one request carries to another Mac.
#[cfg(not(target_arch = "wasm32"))]
const MAX_CARRIED: u64 = 22 * 1024 * 1024;

/// A request that went with the server that alone could answer it.
enum Parted {
    Mail(Box<Req>),
    Compose(crate::compose::Ask),
}

#[cfg(not(target_arch = "wasm32"))]
struct Toward {
    way: Mailer,
    to: String,
    ready: bool,
    over: bool,
    since: Instant,
}

/// A file between this Mac and the one the mail is read through.
#[cfg(not(target_arch = "wasm32"))]
enum Carried {
    Here(Box<(Req, Result<Answer, Fault>)>),
    There(Box<(Option<Command>, Pending)>),
}

/// Only the server it's asked of can answer it.
fn pinned(c: &Command) -> bool {
    c.server_scoped() || !c.portable()
}

/// "Now" in the person's zone (`clock::Ticker` keeps it current).
fn local_clock() -> LocalClock {
    LocalClock::now()
}

impl App {
    pub fn new(saved: Saved, store: Store, profile: Profile, headless: bool, launched: Instant) -> App {
        let Saved { mut settings, google, synced, frame, mac, session } = saved;
        let ticker = crate::clock::Ticker::start(headless);
        // Settings saved under a retired preset or layout (Runway, Editorial, Shelf) open in
        // Column, the one desktop layout.
        if settings.preset != inbox_core::PresetId::Column {
            settings.preset = inbox_core::PresetId::Column;
        }
        let waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let slot = waker.clone();
        let wake = move || {
            if let Some(w) = slot.lock().ok().and_then(|g| g.clone()) {
                w();
            }
        };
        let html_wake: Arc<dyn Fn() + Send + Sync> = {
            let slot = waker.clone();
            Arc::new(move || {
                if let Some(w) = slot.lock().ok().and_then(|g| g.clone()) {
                    w();
                }
            })
        };
        // A person's theme files: read synchronously before frame 1 only when a custom user theme
        // is active (or in headless runs); built-in themes start the folder watcher from `on_ready`
        // so cold-start `init` skips unnecessary disk I/O and thread spawn.
        #[cfg(not(target_arch = "wasm32"))]
        crate::keybindings::start(&profile.path);
        let themes_started = headless || settings.theme.built_in().is_none();
        if themes_started {
            crate::themes::start(&profile.path, profile.disposable, {
                let slot = waker.clone();
                Arc::new(move || {
                    if let Some(w) = slot.lock().ok().and_then(|g| g.clone()) {
                        w();
                    }
                })
            });
        }
        let html_ca = inbox_api::lab_var_os!("INBOX_FIXTURE_CA").map(std::path::PathBuf::from).filter(|_| profile.fixture);
        let mut html = Html::new(html_wake, &profile.path, profile.fixture, html_ca);
        // (Not in a run without a window, unless a test asks for it: the app may have that profile open.)
        #[cfg(not(target_arch = "wasm32"))]
        if !headless || inbox_api::lab_var_os!("INBOX_TEST_NOTES").is_some() {
            html.starts(&profile.path);
        }
        // Senders whose pictures show without asking, as kept in Settings › Images.
        html.set_trusted_senders(settings.trusted_senders.iter().cloned());
        let service_failure = crate::mailer::ServiceFailure::default();
        let (engine, fault) = match Mailer::open(&profile, headless, &service_failure, wake) {
            Ok(e) => (Some(e), None),
            Err(f) => (None, Some(f)),
        };
        let servers = crate::servers::Servers::default();
        let remote = crate::remote::Remote::new(engine.as_ref().is_some_and(Mailer::remote));
        let phone = crate::phone::Phone::new(remote.available);
        let outgoing_sub = engine.as_ref().map(Mailer::subscribe_outgoing);
        let repairs = engine.as_ref().map(Mailer::subscribe_repair);
        let sign_in_sub = engine.as_ref().map(Mailer::subscribe_sign_in);
        let repair_sub = engine.as_ref().map(Mailer::subscribe_repair);
        let draft_sub = engine.as_ref().map(Mailer::subscribe_drafts);
        // Drafts live beside the mail (the demo's, until the engine keeps them).
        let mut composer = Composer::new(Some(&profile.path));
        crate::mail::smart::load(&profile.path);
        composer.outbox.comes_back = engine.as_ref().is_some_and(Mailer::remote);
        let transfers = engine.as_ref().map(Mailer::subscribe_transfers);
        let mut app = App {
            welcomed: false,
            coach: None,
            coached: false,
            coach_due: false,
            onboard: crate::onboard::Onboard::default(),
            signing_in: None,
            ms_other: Vec::new(),
            ms_dirty: false,
            just_added: false,
            focus_list_tries: 0,

            checked: None,
            transfers,
            mail: Mail::new(settings, local_clock(), &synced),
            engine,
            pending: HashMap::new(),
            servers,
            server_now: None,
            macs: None,
            macs_said: None,
            moved_at: None,
            asked_of: HashMap::new(),
            trying: None,
            parted: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            toward: None,
            #[cfg(not(target_arch = "wasm32"))]
            carried: std::sync::mpsc::channel(),
            remote,
            phone,
            #[cfg(target_arch = "wasm32")]
            service_was: None,
            #[cfg(target_arch = "wasm32")]
            updated: None,
            #[cfg(target_arch = "wasm32")]
            keyboard: None,
            service_failure,
            link_away: None,
            link_opened: false,
            link_last: inbox_client::Link::Connecting,
            link_said: None,
            service_stops: false,
            service_looked: None,
            engine_ended: false,
            repair_dismissed: None,
            waker,
            reply: TextEdit::new(""),
            query: TextEdit::new(""),
            find: TextEdit::new(""),
            settings_section: crate::parts::settings::Section::default(),
            settings_search: TextEdit::new(""),
            unified_search: TextEdit::new(""),
            unified_chat: TextEdit::new(""),
            ai_applied_draft_rev: 0,
            ai_synced_config_rev: 0,
            ai_synced_personal_context: String::new(),
            ai_synced_key_saved_rev: 0,
            deferred: Vec::new(),
            reader_place: None,
            placed: None,
            quiet_back: false,
            refused_said: (Vec::new(), String::new()),
            rewritten_said: std::collections::HashMap::new(),
            asked_other: Vec::new(),
            added_now: Vec::new(),
            no_aliases_seen: false,
            ask_looked: std::collections::HashMap::new(),
            note_answered: None,
            ask_focus: None,
            began_ms: inbox_core::time::now_ms(),
            window_width: std::cell::Cell::new(0.0),
            split_drag: std::cell::Cell::new(None),
            split_fits: std::cell::Cell::new(None),
            window_height: std::cell::Cell::new(0.0),
            focus_next: None,
            asked: None,
            swallow_until: f64::NEG_INFINITY,
            images_asked: false,
            opener: None,
            entered: None,
            from_button: enter::From::default(),
            arrivals_demo: None,
            tab_in_sight: None,
            top_until: f64::NEG_INFINITY,
            stick_until: f64::NEG_INFINITY,
            restore_scroll: None,
            restore_scroll_wait: None,
            restore_cursor: None,
            rested: None,
            when_read: None,
            typed_run: typing::Run::default(),
            unsent: Vec::new(),
            unsure_left: Vec::new(),
            taken_back_twins: Vec::new(),
            may_have_left: Vec::new(),
            answer_unsent: false,
            asked_back: 0,
            not_begun: None,
            followup_notice: None,
            #[cfg(test)]
            pages: Vec::new(),
            #[cfg(test)]
            files_opened: Vec::new(),
            notice_timer: None,
            notice_stamp: None,
            send_notice: None,
            hold_said: Vec::new(),
            notice_focused: false,
            notice_entering: None,
            frames: 0,
            troubles: HashMap::new(),
            retried: Vec::new(),
            accounts: Accounts::default(),
            fault,
            sign_in_page: None,
            #[cfg(not(target_arch = "wasm32"))]
            callback: None,
            google_saved: google,
            profile,
            headless,
            quick_look_over: None,
            preview: None,
            preview_ready: None,
            realtime: headless && std::env::args().any(|a| a == "--realtime"),
            store,
            synced_saved: None,
            #[cfg(not(target_arch = "wasm32"))]
            control: control::Control::default(),
            #[cfg(not(target_arch = "wasm32"))]
            native_control: native_control::NativeControl::default(),
            html,
            filings: Vec::new(),
            next_filing: 1,
            open_request: None,
            opened_files: std::cell::RefCell::new(Vec::new()),
            find_marks_for: None,
            find_current_for: None,
            composer,
            composer_dir: u64::MAX,
            outgoing_sub,
            repairs,
            draft_sub,
            sign_in_sub,
            repair_sub,
            native: crate::native::Native::default(),
            ticker,
            metrics: Metrics { launch_reader: false, stage: [None; 3], stepped: None, opened: None, formatted: None, launched, landed: None, painted: false, report: std::env::var_os("INBOX_METRICS").is_some(), window: None, longest_poll: Duration::ZERO, polls: 0 },
            agents: crate::agents::Agents::new(headless),
            themes_started,
            // A headless run has no first frame to keep quick, and its captures want the fonts.
            warm_fonts: std::cell::Cell::new(headless),
        };
        app.sync_drafts();
        if let Some(frame) = frame {
            app.mail.set_nav_hidden(frame.nav_hidden);
            app.mail.set_sidebar_pinned(frame.sidebar);
            app.mail.set_sidebar_docked(frame.sidebar_docked);
            app.mail.set_bundles(frame.bundles);
            app.mail.set_recent(frame.recent.clone());
            app.mail.set_labels(frame.labels.clone());
            // Only this profile's: an id from another profile's database means something else there.
            let here = app.profile.path.display().to_string();
            let ops: Vec<i64> = frame.ops_following.iter().filter(|(p, _)| *p == here).map(|(_, op)| *op).collect();
            app.mail.follow_ops(&ops);
            app.welcomed = frame.welcomed;
            app.coached = frame.coached;
            app.signing_in = frame.signing_in.iter().find(|(p, _)| *p == here).map(|(_, a)| a.clone());
            app.accounts.ms_accounts = frame.microsoft.iter().filter(|(p, _, _)| *p == here).map(|(_, n, id)| (n.clone(), id.clone())).collect();
            app.accounts.asked = frame.addresses_asked.iter().filter(|(p, _)| *p == here).map(|(_, a)| a.clone()).collect();
            app.asked_other = frame.addresses_asked.iter().filter(|(p, _)| *p != here).cloned().collect();
            app.ms_other = frame.microsoft.iter().filter(|(p, _, _)| *p != here).cloned().collect();
            let ids = app.accounts.ms_accounts.iter().map(|(n, _)| n.clone()).collect();
            app.mail.set_microsoft(ids);
            app.mail.set_agent_unsub_ok(frame.agent_unsubscribe);
            app.mail.set_sorted_again_read(frame.sorted_again_read);
            app.mail.set_sorted_here_read(frame.sorted_here_read);
            // Closed halfway through its setup: that's what opens, from the first frame on.
            if frame.setting_up.as_ref() == Some(&here) {
                app.onboard.resume_setup();
            }
        }
        // OpenCode's state, for what uses it outside Settings (unsubscribing through its agent),
        // and the screener's.
        app.ask_opencode();
        app.mail.screen_refresh();
        app.mail.suggest_refresh();
        app.native.prefs = mac.unwrap_or_default();
        // The mailbox the person left, before the first list is asked for (`native::session`).
        crate::native::begin(&mut app, session);
        if headless {
            app.settle(Duration::from_secs(30));
        }
        app
    }

    /// Deferred post-first-frame startup work invoked from `on_ready` (user themes folder watcher
    /// when a built-in theme was active at launch).
    pub(crate) fn on_window_ready(&mut self) {
        self.warm_fonts.set(true);
        if !self.themes_started {
            self.themes_started = true;
            let wake = self.wake_up();
            crate::themes::start(&self.profile.path, self.profile.disposable, wake);
        }
    }

    /// The Mac choices changed (`native`): kept with the settings.
    pub(crate) fn save_mac(&self) {
        self.store.save_mac(self.native.prefs.clone());
    }

    /// The window's place changed (`native::session`).
    pub(crate) fn save_session(&self, session: &crate::native::Session) {
        self.store.save_session(session.clone());
    }

    /// A request of the app's own Mac side (the inbox watch); its answer goes back there.
    pub(crate) fn submit_native(&mut self, c: Command) -> Option<u64> {
        self.submit(c, Pending::Native)
    }

    /// The message being written, saved now rather than after the pause the composer waits for:
    /// its fields (caret included) go to the outbox at once. With `wait` (quitting) the engine's
    /// answer is waited for too, up to that long, since the engine drops work still queued when
    /// it stops; a draft the engine was still beginning gets a second save once it is begun.
    /// Returns whether the draft is kept: false when the engine refused the save (a full disk) or
    /// didn't answer in time.
    pub(crate) fn save_writing(&mut self, wait: Option<Duration>) -> bool {
        // Quitting: a mail action the engine hasn't recorded yet (E a moment ago, a whole
        // mailbox's archive) goes to it first and its answer is waited for, since the engine
        // drops what's still queued when it stops (5B2).
        if let Some(limit) = wait {
            let end = Instant::now() + limit;
            while self.mail.actions_on_the_way() && Instant::now() < end {
                self.drain(0.0, None);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        if self.composer.draft.is_none() {
            return self.composer.outbox.keep_words(true);
        }
        // What's typed in To, Cc or Bcc and not yet a token is kept only in memory for an
        // account's draft (the engine stores recipients): it becomes tokens first, as closing the
        // composer does, so a quit mid-address keeps it.
        self.composer.settle();
        self.composer.save_now();
        self.pump_compose();
        let Some(limit) = wait else { return self.composer.outbox.keep_words(true) && !self.native.draft_unsaved };
        let end = Instant::now() + limit;
        let saving = |s: &App| s.pending.values().any(|p| matches!(p, Pending::Compose(_)));
        for round in 0..2 {
            while saving(self) && Instant::now() < end {
                self.drain(0.0, None);
                self.pump_compose();
                std::thread::sleep(Duration::from_millis(1));
            }
            if round == 0 && self.composer.draft.as_ref().is_some_and(|d| !d.pending()) {
                self.composer.save_now();
                self.pump_compose();
            }
        }
        // What the service hasn't answered for is written down here, for the next start.
        self.composer.outbox.keep_words(true) && !self.native.draft_unsaved
    }

    /// The button of what a phone's way to this Mac lacks: Tailscale's page to get it, or its app,
    /// where turning it on and signing in are the person's own to do.
    fn fix_tailscale(&mut self, what: crate::phone::Tailscale, tx: &mut Tx) {
        use crate::phone::Tailscale;
        match what {
            Tailscale::Missing => {
                let _refused = tx.open_url("https://tailscale.com/download");
            }
            #[cfg(target_os = "macos")]
            Tailscale::Off | Tailscale::SignedOut if self.phone.tailscale_app => {
                // Off the interface's thread: finding an app can take a moment.
                std::thread::spawn(|| std::process::Command::new("/usr/bin/open").args(["-a", "Tailscale"]).status());
            }
            _ => {}
        }
    }

    /// Wakes the window's poll from another thread.
    fn wake_up(&self) -> Arc<dyn Fn() + Send + Sync> {
        let slot = self.waker.clone();
        Arc::new(move || {
            if let Some(w) = slot.lock().ok().and_then(|g| g.clone()) {
                w();
            }
        })
    }

    /// The engine, for the app quitting to stop it (`native`).
    pub(crate) fn take_engine(&mut self) -> Option<Mailer> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.engine.as_ref().is_some_and(Mailer::remote) { control::finish(self); }
        self.engine.take()
    }

    /// A new account's address while its sign-in waits on the browser (not signing one in again).
    fn waiting_address(&self) -> Option<String> {
        let f = &self.accounts.form;
        (matches!(f.status, Status::Opening | Status::Browser | Status::Finishing) && f.reauth.is_none() && f.modify.is_none()).then(|| f.address.text.trim().to_owned()).filter(|a| !a.is_empty())
    }

    /// Keeps the frame as the person left it (store::Frame).
    pub fn save_panes(&self) {
        self.store.save_frame(self.panes());
    }

    fn panes(&self) -> crate::store::Frame {
        crate::store::Frame { nav_hidden: self.mail.nav_hidden(), sidebar: self.mail.sidebar_pinned(), sidebar_docked: self.mail.sidebar_docked(), bundles: self.mail.bundles(), recent: self.mail.recent().to_vec(), welcomed: self.welcomed, labels: self.mail.labels().clone(), ops_following: self.mail.ops_waiting().into_iter().map(|op| (self.profile.path.display().to_string(), op)).collect(), signing_in: self.waiting_address().map(|a| (self.profile.path.display().to_string(), a)).into_iter().collect(), microsoft: self.ms_other.iter().cloned().chain(self.accounts.ms_accounts.iter().map(|(n, id)| (self.profile.path.display().to_string(), n.clone(), id.clone()))).collect(), agent_unsubscribe: self.mail.agent_unsub_ok(), coached: self.coached, sorted_again_read: self.mail.sorted_again_read(), sorted_here_read: self.mail.sorted_here_read(), setting_up: self.onboard.unfinished.then(|| self.profile.path.display().to_string()), addresses_asked: self.asked_other.iter().cloned().chain(self.accounts.asked.iter().map(|a| (self.profile.path.display().to_string(), a.clone()))).collect() }
    }

    /// A notice that came where none was up isn't drawn until the next frame (`notice_entering`).
    pub fn notice_entering(&self) -> bool {
        self.notice_entering.is_some()
    }

    /// A new notice gets a fresh timer bar, one whose time stood still or goes on again a bar from
    /// where it stood; none keeps none.
    fn sync_notice(&mut self) {
        let shown = self.mail.notice_time();
        let stamp = shown.map(|(id, _, due, paused)| (id, due.to_bits(), paused.map(f64::to_bits)));
        if self.notice_stamp != stamp {
            // One coming where none was up enters on its own frame; one taking another's place
            // changes in place.
            self.notice_entering = match (self.notice_stamp, stamp) {
                (None, Some((id, ..))) => Some((id, self.frames)),
                (_, None) => None,
                _ => self.notice_entering,
            };
            self.notice_stamp = stamp;
            let region = crate::shell::notice_region(self, self.window_width.get());
            let now = self.mail.last_now();
            // One saying something under way ("Sending…", "Undoing…") has no bar: what it waits
            // for has no time to show.
            let under_way = matches!(self.mail.notice(), crate::mail::Notice::Shown { text, undo: UndoRef::None, .. } if text == crate::words::SENDING || text == crate::words::UNDOING);
            self.notice_timer = shown.filter(|_| !under_way).map(|(id, secs, due, paused)| {
                let at = paused.unwrap_or(now);
                let left = ((due - at) / secs.max(0.01)).clamp(0.0, 1.0) as f32;
                (id, crate::parts::notice::timer(left, due - at, paused.is_some(), crate::parts::notice::width_for(&self.mail, region)))
            });
        }
    }

    /// A message's notice follows it (W5): in its hold, when it goes, counting down, with Undo;
    /// past it, "Sending…" while it's handed over; "Sent" a moment once the server has it, or
    /// that it waits when it can't go yet. The same notice saying the next thing, in place:
    /// none comes afresh, and Z's history is untouched. A refusal or a doubt says itself
    /// (`happened`): "Sending…" makes way for it.
    fn tend_send_notice(&mut self, now: f64, tx: &mut Tx) {
        use crate::compose::SendState;
        let crate::mail::Notice::Shown { id, kind: NoticeKind::Sent, undo, due, text, .. } = self.mail.notice() else {
            self.send_notice = None;
            return;
        };
        let (id, due, said, held_out) = (*id, *due, text.clone(), if let UndoRef::Send(out) = undo { Some(*out) } else { None });
        // A hold's notice just put up (Send, Send now, Send again, one found on its way after a
        // restart): followed from now on. Not an invitation's answer, nor a message going up in
        // parts (its own notice says how far).
        if let Some(out) = held_out
            && self.send_notice.is_none_or(|(n, ..)| n != id)
        {
            let held = self.composer.outbox.outgoing.iter().any(|o| o.id == out && matches!(o.state, SendState::Held { .. }) && o.progress.is_none());
            self.send_notice = (held && !self.composer.outbox.is_answer(out)).then_some((id, out, due));
        }
        let Some((_, out, ends)) = self.send_notice.filter(|(n, ..)| *n == id) else { return };
        let state = self.composer.outbox.outgoing.iter().find(|o| o.id == out).filter(|o| o.progress.is_none()).map(|o| o.state.clone());
        let (next, undo, secs) = match state {
            Some(SendState::Held { .. }) if now < ends => {
                let left = (ends - now).ceil().max(1.0);
                tx.wake_at(ends - (left - 1.0));
                (crate::words::sends_in(left as u64), None, None)
            }
            // Past its hold, being handed over: "Sending…" stays while it is (a slow server), up to
            // a minute, until it says how it went.
            Some(SendState::Held { .. }) if said == crate::words::SENDING => {
                if due - now < 1.0 && now - ends < SENDING_MAX {
                    let (_, fx) = self.mail.renotice(id, None, said, None, Some(SENDING_SECS), now);
                    self.run(fx, Some(tx));
                }
                return;
            }
            Some(SendState::Held { .. }) => (crate::words::SENDING.to_owned(), Some(UndoRef::None), Some(SENDING_SECS)),
            Some(SendState::Sent) => (crate::words::SENT.to_owned(), Some(UndoRef::None), Some(SENT_SECS)),
            Some(SendState::Waiting) => (crate::words::NOT_SENT_YET.to_owned(), Some(UndoRef::None), Some(crate::mail::NOTICE_SECS)),
            // Refused, not sure it went, back as a draft, going up in parts: its own notice says
            // so, which "Sending…" was keeping waiting.
            _ => {
                self.send_notice = None;
                if said == crate::words::SENDING {
                    let fx = self.mail.step(Event::DismissNotice, now);
                    self.run(fx, Some(tx));
                }
                return;
            }
        };
        if matches!(state, Some(SendState::Sent | SendState::Waiting)) {
            self.send_notice = None;
        }
        if next != said {
            let (_, fx) = self.mail.renotice(id, None, next, undo, secs, now);
            self.run(fx, Some(tx));
        }
    }

    /// Undo on a message in its hold has an answer (S5): its draft is back ("Undoing…" says
    /// "Undone"), or it couldn't be taken back and what says why ("too late", another Mac's)
    /// takes the notice's place.
    fn undo_settled(&mut self, back: bool, now: f64) {
        let crate::mail::Notice::Shown { id, text, .. } = self.mail.notice() else { return };
        if text != crate::words::UNDOING {
            return;
        }
        let id = *id;
        let fx = if back { self.mail.renotice(id, None, crate::words::UNDONE.to_owned(), None, Some(UNDONE_SECS), now).1 } else { self.mail.step(Event::DismissNotice, now) };
        self.run(fx, None);
    }

    /// Where the open conversation's page goes: now, where the reader is drawn, and it counts as
    /// placed; else kept until the change that first draws it (`place_reader`). Asked for with no
    /// conversation open (a page read ahead under the cursor), it goes nowhere.
    fn place_page(&mut self, place: crate::mail::Opening, tx: &mut Tx) {
        let Some(key) = self.mail.shown_key().cloned() else { return };
        if crate::shell::reader_drawn(self) {
            if self.placed.as_ref() != Some(&key) {
                self.opens_by_itself(&place);
            }
            self.scroll_reader(&place, tx);
            self.placed = Some(key);
        } else {
            self.reader_place = Some((key, place));
        }
    }

    /// A conversation that opens on the message it picks itself (`Mail::opens_on`), not one a search
    /// or a notification asked for, stays at its top where that message can be read from there.
    fn opens_by_itself(&self, place: &crate::mail::Opening) {
        if let crate::mail::Opening::Message(id) = place
            && self.mail.finder().is_none()
            && self.mail.opens_on().as_ref() == Some(id)
        {
            thread::opened_on(id);
        }
    }

    fn scroll_reader(&self, place: &crate::mail::Opening, tx: &mut Tx) {
        match place {
            crate::mail::Opening::Message(id) => {
                let (key, at) = thread::reveal_at(&self.mail, id);
                tx.scroll_key_to(key, at);
            }
            crate::mail::Opening::At(y) => tx.scroll_to_y(thread::KEY, *y),
        }
    }

    /// The change that first draws the open conversation's page (an open from the list, J or K)
    /// draws it where it goes, never at its top first: where it was asked to go while it waited,
    /// else where the person left it this session, else its first new or newest message
    /// (`Mail::opening`). Placing it as the page lands wasn't enough (Ryan, 2026-12-03: a
    /// six-message conversation opened at its first): a page read ahead under the cursor lands
    /// before the conversation opens, with no reader to place.
    fn place_reader(&mut self, tx: &mut Tx) {
        // (The open conversation, or the one Split view shows beside the list.)
        let open = self.mail.shown_key().filter(|_| !self.mail.composing_new()).cloned();
        if self.reader_place.as_ref().is_some_and(|(k, _)| Some(k) != open.as_ref()) {
            self.reader_place = None;
        }
        let Some(key) = open.filter(|_| crate::shell::reader_drawn(self)) else {
            if self.mail.shown_key().is_none() {
                self.placed = None;
            }
            return;
        };
        if self.placed.as_ref() == Some(&key) {
            return;
        }
        let place = self.reader_place.take().map(|(_, p)| p).or_else(|| self.mail.opening());
        if let Some(p) = place {
            self.opens_by_itself(&p);
            self.scroll_reader(&p, tx);
        }
        self.placed = Some(key);
    }

    /// The cursor always has a place: a list that comes up with none puts it on the first
    /// row, so the first key acts and the reader has something to preview. Returns that row.
    /// Scrolls the active list (regular mailbox or virtualized Receipts & Records) so `key` is in view.
    fn reveal_list_row(&self, key: &str, tx: &mut Tx) {
        if let Some(row) = self.mail.receipt_row(key) {
            tx.scroll_into_view(format!("{}/{row}", list::receipts_rows_key(&self.mail)));
        } else {
            tx.scroll_into_view(format!("{}/{key}", list::rows_key(&self.mail)));
        }
    }

    fn rest_cursor(&mut self) -> Option<String> {
        if self.restore_scroll.is_some() || self.restore_scroll_wait.is_some() || self.restore_cursor.is_some() {
            return None;
        }
        let m = &self.mail;
        // Drafts has its own cursor over the drafts.
        if m.cursor().is_some() || !m.list_shown() || *m.overlay() != Overlay::None || m.list().items().is_empty() || m.finder().is_some_and(|f| f.query.trim().is_empty()) || m.arriving() || (m.in_drafts() && m.finder().is_none()) {
            return None;
        }
        // Put there for the first key, not shown filled until one moves it (nor chosen for
        // Split view's reader: Mail::rest_cursor).
        let fx = self.mail.rest_cursor();
        self.run(fx, None);
        self.rested = self.mail.cursor();
        self.mail.cursor().map(|i| crate::mail::item_key(&i))
    }

    /// Says how something the person asked for went, in the one notice.
    pub(crate) fn say(&mut self, kind: NoticeKind, words: String, tx: &mut Tx) {
        // What went wrong stays twice as long, as every other failure does.
        let secs = if kind == NoticeKind::Failed { 2.0 * crate::mail::NOTICE_SECS } else { crate::mail::NOTICE_SECS };
        let fx = self.mail.compose_notice(kind, words, None, UndoRef::None, secs, tx.clock());
        self.run(fx, Some(tx));
    }

    fn run(&mut self, effects: Vec<Effect>, mut tx: Option<&mut Tx>) {
        // Scrolling and focus need a frame's Tx: without one (an answer taken while headless
        // runs settle) they wait for the next frame instead of being lost.
        let effects = if tx.is_none() {
            let (later, now): (Vec<Effect>, Vec<Effect>) = effects.into_iter().partition(|e| matches!(e, Effect::RevealMessage(_) | Effect::KeepMessage(_) | Effect::Focus(_) | Effect::FocusMessage(_) | Effect::FocusKey(_) | Effect::RevealKey(..) | Effect::ScrollReader(_) | Effect::ConfirmUnsubscribe(..) | Effect::RevealMatch(..)));
            self.deferred.extend(later);
            now
        } else {
            let mut all = std::mem::take(&mut self.deferred);
            all.extend(effects);
            all
        };
        for effect in effects {
            match effect {
                Effect::Save => {
                    self.store.save(self.mail.settings());
                    // Senders whose pictures show without asking: the engine's list once it has
                    // answered (Settings › Images), the settings file's until then.
                    let trusted: Vec<String> = match &self.composer.outbox.image_senders {
                        Some(list) => list.iter().map(|s| s.sender.clone()).collect(),
                        None => self.mail.settings().trusted_senders.iter().cloned().collect(),
                    };
                    self.html.set_trusted_senders(trusted);
                }
                Effect::SavePanes => self.save_panes(),
                Effect::Draft(act) => match act {
                    crate::mail::DraftAct::Discard(id) => {
                        match self.composer.outbox.discard(&id, crate::compose::now_ms()) {
                            Ok(()) => {
                                if self.composer.draft.as_ref().is_some_and(|d| d.id == id) {
                                    self.composer.draft = None;
                                    self.mail.compose_closed();
                                }
                                self.sync_drafts();
                            }
                            Err(sending) => {
                                let line = self.elsewhere_line(&sending);
                                self.mail.restore_draft_row(&id);
                                self.sync_drafts();
                                if self.composer.draft.as_ref().is_some_and(|d| d.id == id) {
                                    self.composer.line = Some((line.clone(), false));
                                    self.composer.revision += 1;
                                }
                                let now = self.mail.last_now();
                                let fx = self.mail.compose_notice(NoticeKind::Kept, line, None, UndoRef::None, crate::mail::NOTICE_SECS, now);
                                self.run(fx, tx.as_deref_mut());
                            }
                        }
                    }
                    crate::mail::DraftAct::UndoDiscard => {
                        // Back in the Drafts list, closed: the engine's comes back by Happened::Back.
                        self.quiet_back = true;
                        if self.composer.outbox.undo_discard().is_some() {
                            self.quiet_back = false;
                        }
                        self.sync_drafts();
                    }
                },
                Effect::WakeAt(due) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.wake_at(due);
                    }
                }
                Effect::HtmlLanded => self.sync_html(true),
                Effect::AllowChanges(account) => self.allow_changes(account),
                Effect::Label(act) => self.label(act, tx.as_deref_mut()),
                Effect::TakeBackFiling(id) => self.take_back_filing(id),
                Effect::KeepAccount => {
                    self.accounts.held_remove = None;
                    self.accounts.revision += 1;
                }
                Effect::DismissRepair => self.dismiss_repair(),
                Effect::ThemesFolder => crate::themes::open_folder(),
                Effect::NewTheme => {
                    if let Ok(id) = crate::themes::new_theme() {
                        let fx = self.mail.step(Event::SetTheme(id), 0.0);
                        self.run(fx, tx.as_deref_mut());
                    }
                }
                Effect::DownloadAnyway(on) => {
                    let _sent = self.submit(Command::DownloadAnyway { on }, Pending::Repair);
                }
                Effect::Compose(act) => self.compose(act, tx.as_deref_mut()),
                Effect::OpenHtml(id) => self.open_html(&id),
                Effect::Copy(text) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        if self.headless {
                            eprintln!("inbox: copy {text}");
                        }
                        tx.copy(text);
                    }
                }
                #[cfg(target_arch = "wasm32")]
                Effect::OpenFile { path, name, .. } => crate::web::download(&path.to_string_lossy(), &name),
                #[cfg(not(target_arch = "wasm32"))]
                Effect::OpenFile { path, name, detected } => {
                    let Some(copy) = crate::mail::files::named_copy(&path, &name, detected.as_deref()) else {
                        // Its copy couldn't be made: the disk is full, or the download has gone.
                        let now = self.mail.last_now();
                        let fx = self.mail.compose_notice(NoticeKind::Failed, crate::words::file_not_opened(&name), None, UndoRef::None, crate::mail::NOTICE_SECS, now);
                        self.run(fx, tx.as_deref_mut());
                        continue;
                    };
                    #[cfg(test)]
                    self.files_opened.push(format!("file {name}"));
                    if self.headless {
                        eprintln!("inbox: open attachment {}", copy.display());
                    } else {
                        open_file(&copy);
                    }
                }
                Effect::QuickLook { files, at, part } => {
                    // Each file as a copy under its own name (what Quick Look shows as its title),
                    // with its own type. A copy that can't be made (the file gone from the cache)
                    // is left out and the pressed file keeps its own place, never the next one's;
                    // when its own copy is the one missing, nothing shows.
                    let mut pressed = None;
                    let mut copies: Vec<(std::path::PathBuf, Option<String>)> = Vec::new();
                    for (i, (p, n, d)) in files.iter().enumerate() {
                        if let Some(copy) = crate::mail::files::named_copy(p, n, d.as_deref()) {
                            if i == at {
                                pressed = Some(copies.len());
                            }
                            copies.push((copy, d.clone()));
                        }
                    }
                    let Some(at) = pressed else { continue };
                    let named: Vec<std::path::PathBuf> = copies.iter().map(|(p, _)| p.clone()).collect();
                    let own = || crate::preview::Preview::new(copies.clone(), at);
                    // The last look, at the copies by their real names: a copy the panel would
                    // draw with a web view, or a kind it has no safe viewer for, shows in Inbox's
                    // own preview instead; Space never opens a file in its app.
                    if named.len() != files.len() || !named.iter().all(|p| crate::mail::files::quick_look_copy_ok(p)) {
                        if self.headless {
                            eprintln!("inbox: quick look {} ({} of {})", named.get(at).map_or_else(|| "own".to_owned(), |p| p.display().to_string()), at + 1, named.len());
                        } else {
                            // One panel at a time: Inbox's own replaces the system's.
                            inbox_mac::quick_look_close();
                        }
                        self.quick_look_over = self.mail.reader().key.clone();
                        self.preview = Some(own());
                        continue;
                    }
                    let rect = thread::file_rect(&part);
                    self.quick_look_over = self.mail.reader().key.clone();
                    if self.headless {
                        eprintln!("inbox: quick look {} ({} of {}) at {:?}", named[at].display(), at + 1, named.len(), rect);
                        self.preview = Some(own());
                    } else {
                        // One panel at a time: the system's replaces Inbox's own.
                        self.preview = None;
                        if inbox_mac::quick_look(&named, at, rect) == inbox_mac::QuickLook::Unavailable {
                            self.preview = Some(own());
                        }
                    }
                }
                // N or P with the panel up: it follows to the message's first file here.
                Effect::QuickLookFollow { files, at, part } => {
                    if self.quick_look_up() {
                        let named: Vec<std::path::PathBuf> = files.iter().filter_map(|(p, n, d)| crate::mail::files::named_copy(p, n, d.as_deref())).collect();
                        if named.len() == files.len() && named.iter().all(|p| crate::mail::files::quick_look_copy_ok(p)) {
                            let rect = thread::file_rect(&part);
                            // Inbox's own follows too (preview.rs).
                            if let Some(p) = &mut self.preview {
                                p.follow(named.iter().cloned().zip(files.iter().map(|(_, _, d)| d.clone())).collect(), at);
                            }
                            if self.headless {
                                eprintln!("inbox: quick look follows to {} ({} of {}) at {:?}", named[at].display(), at + 1, named.len(), rect);
                            } else if self.preview.is_none() {
                                quick_look(&named, at, rect);
                            }
                        }
                    }
                }
                Effect::QuickLookClose => self.close_quick_look(),
                Effect::SaveDialog { message, part, name } => {
                    #[cfg(test)]
                    self.files_opened.push(format!("save {name}"));
                    let Some(tx) = tx.as_deref_mut() else { continue };
                    let options = rune::FileDialogOptions { title: "Save Attachment".to_owned(), directory: dirs_downloads(), file_name: Some(name), filters: Vec::new() };
                    tx.save_file(options, move |s: &mut App, result: rune::FileDialogResult, tx: &mut Tx| match result {
                        Ok(Some(to)) => s.send(Event::SaveFileTo(message, part, to), tx),
                        Ok(None) => {}
                        Err(e) => eprintln!("inbox: save dialog: {e}"),
                    });
                }
                // The engine can't yet unsubscribe (it doesn't expose List-Unsubscribe or send
                // the one-click POST): a stub says what it would do.
                // The same question from every way in, at the message's own link.
                Effect::ConfirmUnsubscribe(id, way) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        let menu = crate::mail::unsub::confirm_menu(&way, self.mail.agent_unsub_ok());
                        let anchor = format!("unsubscribe-{id}");
                        tx.popup_menu(menu, anchor, move |s: &mut App, picked, tx| match picked {
                            Some("yes") => s.send(Event::UnsubscribeNow(id.clone()), tx),
                            Some("page") => s.send(Event::UnsubscribePage(id.clone()), tx),
                            _ => {}
                        });
                    }
                }
                Effect::OpenMessageLink(url) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        self.html_event(inbox_html_rune::HtmlViewEvent::OpenLink(url), tx);
                    }
                }
                Effect::OpenUrl(url) => {
                    #[cfg(test)]
                    self.pages.push(url.clone());
                    if self.headless {
                        eprintln!("inbox: open link {url}");
                    }
                    if let Some(tx) = tx.as_deref_mut() {
                        let _refused = tx.open_url(&url);
                    }
                }
                Effect::Quiet(act) => self.quiet_act(act),
                Effect::AnswerAsked { key, message, subject } => self.composer.outbox.answer_asked(&key, message, subject, crate::compose::now_ms()),
                Effect::AnswerHeard(message) => self.composer.outbox.answer_heard(&message),
                Effect::FollowOutgoing(id) => {
                    // An invitation's answer: its hold says what it is, Undo takes it back, and a
                    // changed answer takes the held one's place (round 18).
                    if let Some((message, p)) = self.mail.invite_answer_of(id) {
                        for out in self.composer.outbox.mark_answer(id, message, crate::words::answer_held(&p)) {
                            self.mail.forget_send(out);
                        }
                    }
                    self.composer.outbox.changed(id);
                }
                // The system's print panel where there is one (native/print.rs), else the browser.
                Effect::Print => {
                    if !crate::native::print(self) {
                        self.print_conversation();
                    }
                }
                Effect::SendFeedback => {
                    if let Some(tx) = tx.as_deref_mut() {
                        crate::native::feedback(self, tx);
                    }
                }
                Effect::ReportIssue => {
                    if let Some(tx) = tx.as_deref_mut() {
                        crate::native::report_issue(self, tx);
                    }
                }
                Effect::RevealMatch(id, nth) => {
                    if let Some(at) = self.html.set_current_match(&id, Some(nth))
                        && let Some(tx) = tx.as_deref_mut()
                    {
                        thread::reveal_in_html(&id, at, crate::mail::FIND_AT, tx);
                    }
                }
                Effect::ScrollReader(y) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        self.place_page(crate::mail::Opening::At(y), tx);
                    }
                }
                Effect::RevealKey(key, at) => {
                    // A part of Settings that lives in Advanced, or on an account's own page, is
                    // opened first (⌘K's "Settings: …", Draft with OpenCode's Connect); its
                    // heading is marked while Settings stays open.
                    if *self.mail.overlay() == crate::mail::Overlay::Settings {
                        crate::parts::settings::mark_section(Some(key.clone()));
                    }
                    let key = self.reveal_in_settings(key);
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.scroll_key_to(key, at);
                    }
                }
                // Asked for outside a handler (an engine's answer): given on the next poll, not lost.
                Effect::FocusKey(key) => {
                    #[cfg(test)]
                    if key.starts_with("file-") {
                        self.files_opened.push(format!("at {key}"));
                    }
                    match tx.as_deref_mut() {
                        Some(tx) => tx.focus_when_shown(key, true),
                        None => self.focus_next = Some(key),
                    }
                }
                Effect::FocusMessage(id) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.focus_when_shown(format!("m-{id}"), false);
                    }
                }
                Effect::RevealMessage(id) => {
                    // A reply nobody has seen: the summary in the mails' place hasn't got it.
                    if self.mail.came_unseen(&id)
                        && let Some(key) = self.mail.shown_key()
                    {
                        thread::summary::ensure_full(key);
                    }
                    if let Some(tx) = tx.as_deref_mut() {
                        self.place_page(crate::mail::Opening::Message(id), tx);
                    }
                }
                // Earlier messages landed above: what was being read stays where it was drawn.
                Effect::KeepMessage(id) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        match thread::message_top(&id) {
                            Some(at) => tx.scroll_key_to(format!("m-{id}"), at),
                            None => tx.keep_on_screen(format!("m-{id}")),
                        }
                    }
                }
                Effect::Reveal(key) => {
                    self.stick_until = f64::NEG_INFINITY;
                    if let Some(tx) = tx.as_deref_mut() {
                        // While searching, the row to show is a result's, not the mailbox's
                        // underneath. Drafts and Scheduled have lists of their own.
                        if key.starts_with("draft-row-") {
                            tx.scroll_into_view(format!("draft-rows/{key}"));
                        } else if key.starts_with("sched-row-") {
                            tx.scroll_into_view(format!("sched-rows/{key}"));
                        } else if self.mail.browsing() {
                            // The attachment browser's tiles: the row of them it's in.
                            if let Some(row) = crate::parts::browse::reveal_key(&key) {
                                tx.scroll_into_view(format!("{}/{row}", crate::parts::browse::ROWS_KEY));
                            }
                        } else if self.mail.searching() {
                            tx.scroll_into_view(format!("{}/{key}", self.mail.found_key()));
                        } else if let Some(row) = self.mail.receipt_row(&key) {
                            // Receipts' rows live inside the virtualized receipts stack.
                            tx.scroll_into_view(format!("{}/{row}", list::receipts_rows_key(&self.mail)));
                        } else {
                            tx.scroll_into_view(format!("{}/{key}", list::rows_key(&self.mail)));
                        }
                    }
                }
                Effect::SelectFind => {
                    let end = self.find.text.len();
                    self.find.set_selection(0, end);
                }
                Effect::RevealNav(n) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.scroll_into_view(format!("nav-body/nav-{n}"));
                    }
                }
                Effect::RevealTab(key) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.scroll_into_view_in("tabs", crate::shell::zen::tab_key(&key));
                    }
                }
                Effect::CheckMail => self.check_mail(true),
                Effect::ContinueDraft { account, entry, conversation, had_text } => {
                    let pending = Pending::Continue { account: account.clone(), conversation, had_text };
                    let _ = self.submit(Command::ContinueDraft { account, entry }, pending);
                }
                Effect::ShowCc => {
                    if let Some(tx) = tx.as_deref_mut()
                        && self.composer.draft.is_some()
                    {
                        crate::parts::compose::show_cc(self, crate::compose::Field::Cc, tx);
                    }
                }
                Effect::FindTop => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.scroll_to_instant("find-scroll", 0.0, 0.0);
                    }
                }
                Effect::Focus(target) => match target {
                    FocusTarget::Reply => self.reply.focused = true,
                    FocusTarget::Commands => self.query.focused = true,
                    FocusTarget::Find => self.find.focused = true,
                    FocusTarget::ThreadFind => self.mail.thread_find_edit().focused = true,
                    // Behind the setup it can't have them, and asking calls off what the setup asked for.
                    FocusTarget::List if self.first_run_over_mail() => {}
                    FocusTarget::List => {
                        if let Some(tx) = tx.as_deref_mut() {
                            // While searching the results are the list (the inbox under them is
                            // inert and takes no focus).
                            let key = if self.mail.browse_place().is_some() { crate::parts::browse::GRID_KEY } else if self.mail.finder().is_some() { crate::shell::places::RESULTS_KEY } else { list::KEY };
                            // The attachment browser's grid is drawn in this change: focused in
                            // it, a closing command menu leaves it there (no hand-back to the
                            // list it covers).
                            if self.mail.browse_place().is_some() {
                                tx.focus(key, false);
                                crate::parts::browse::focus_soon();
                            } else {
                                tx.focus_when_shown(key, false);
                            }
                        }
                    }
                    FocusTarget::Reader => {
                        thread::reader_took_keys();
                        if let Some(tx) = tx.as_deref_mut() {
                            tx.focus_when_shown(thread::KEY, false);
                        }
                    }
                },
                Effect::Contributed(id, keys) => self.contributed(&id, keys, tx.as_deref_mut()),
                Effect::ClearReply => self.reply = TextEdit::new(""),
                Effect::ClearQuery => self.query = TextEdit::new(""),
                Effect::SetQuery(text) => self.query = TextEdit::new(text),
                Effect::SetFind(text) => {
                    let focused = self.find.focused;
                    self.find = TextEdit::new(text);
                    self.find.focused = focused;
                }
                Effect::ForwardAttachment(t) => crate::native::forward_attachment::start(self, t),
            }
        }
    }

    /// Sends the mail model's requests the engine hasn't been asked yet.
    fn pump(&mut self) {
        self.chips_tick();
        let Some(engine) = self.engine.as_mut() else { return };
        for req in self.mail.pump() {
            // Closing names the open it ends, so a late close can't end a newer one.
            let cmd = match &req {
                Req::CloseReader => match self.open_request.take() {
                    Some(open) => Command::CloseReaderFor { open },
                    None => continue,
                },
                // Another Mac has no path of this one's: the file is fetched, and put where it was asked for.
                Req::Attachment(a) if engine.away() => Command::Attachment { key: a.key.clone(), message: a.at.message.clone(), part: a.at.part.clone() },
                _ => command(&req),
            };
            let pinned = pinned(&cmd).then(|| engine.server());
            match engine.submit(cmd) {
                Ok(id) => {
                    if let Req::Attachment(a) = &req {
                        self.mail.file_sent(a, id);
                    }
                    if matches!(req, Req::Open { .. }) {
                        self.open_request = Some(id);
                    }
                    if let Some(at) = pinned {
                        self.asked_of.insert(id, at);
                    }
                    self.pending.insert(id, Pending::Mail(Box::new(req)));
                }
                Err(_) => self.mail.unsent(req),
            }
        }
        self.pump_rules();
    }

    /// An account's sync moved on. Returns whether the window has something to draw for it.
    fn account_synced(&mut self, account: &str, state: inbox_api::SyncState, delta: &inbox_api::Delta, now: f64) -> bool {
        let before = self.mail.directory().progress(account).synced_ms;
        if state == inbox_api::SyncState::Removed {
            self.account_left(account, now);
        }
        let news = self.mail.sync(account, state, delta);
        let dir = self.mail.directory();
        if dir.progress(account).synced_ms != before && (before.is_none() || self.synced_saved.is_none_or(|t| now - t >= SYNCED_EVERY)) {
            // When each account last finished a sync outlives this run.
            let times = dir.accounts.iter().filter_map(|a| dir.progress(&a.info.id).synced_ms.map(|ms| (a.info.id.clone(), ms))).collect();
            self.store.save_synced(times);
            self.synced_saved = Some(now);
        }
        if news {
            self.accounts.revision += 1;
        }
        news
    }

    /// Takes what the engine sent since the last frame, for at most `DRAIN`. Returns whether
    /// anything changed and whether more is waiting.
    fn drain(&mut self, now: f64, mut tx: Option<&mut Tx>) -> (bool, bool) {
        let started = Instant::now();
        let mut changed = false;
        let mut more = false;
        let mut need_aux_drain = false;
        loop {
            if started.elapsed() > DRAIN && (!self.headless || self.realtime) {
                more = true;
                break;
            }
            let Some(event) = self.played_event().or_else(|| self.engine.as_mut().and_then(Mailer::try_event)) else { break };
            match event {
                EngineEvent::Authorization(a) => {
                    changed = true;
                    self.authorization(a, tx.as_deref_mut());
                }
                EngineEvent::Ready => {
                    changed = true;
                    self.mail.engine_ready();
                    // Follow-ups, mutes and blocks as the engine has them, before anything changes.
                    self.ask_followups();
                    self.ask_quiet();
                    self.ask_snoozes();
                    // Aplos AI: subscribe to triage/chat pushes and hydrate config, status, and sessions.
                    self.ask_ai_startup();
                }
                // A service that couldn't be started: the app takes over once the client has ended.
                EngineEvent::StartupFailed(_) if self.service_gone().is_some() => { changed = true; }
                // A service of another protocol: the page gets its own build of it (web_poll).
                #[cfg(target_arch = "wasm32")]
                EngineEvent::StartupFailed(_) if self.engine.as_ref().and_then(Mailer::service).is_some_and(|s| s.protocol != inbox_api::wire::PROTOCOL) => { changed = true; }
                EngineEvent::StartupFailed(f) => {
                    changed = true;
                    self.fault = Some(f);
                }
                EngineEvent::Stopped => {
                    changed = true;
                    match self.service_gone() {
                        Some(why) => self.take_over(why),
                        None => {
                            // The service ended this browser's session (removed, or a new password).
                            #[cfg(target_arch = "wasm32")]
                            if self.engine.as_ref().and_then(Mailer::link) == Some(inbox_client::Link::Unauthorized) {
                                crate::web::sign_in();
                            }
                            #[cfg(target_arch = "wasm32")]
                            self.service_seen();
                            self.engine_ended |= self.engine.as_ref().is_some_and(|e| !e.remote());
                            self.engine = None;
                        }
                    }
                }
                EngineEvent::RefreshRequired { .. } => {
                    changed = true;
                    self.refresh_missed();
                }
                EngineEvent::Moved { to, .. } => {
                    changed = true;
                    self.moved(to, now);
                    self.mail.clear_opencode();
                    // Another Mac's: its own follow-ups, mutes and blocks.
                    self.ask_followups();
                    self.ask_quiet();
                    self.ask_snoozes();
                    self.ask_ai_startup();
                }
                EngineEvent::Notice(EngineNotice::Changed { revision, accounts, threads, directory, list, reader, whole_account }) => {
                    let before = self.mail.revisions();
                    need_aux_drain |= list || reader || whole_account || !threads.is_empty();
                    self.mail.changed(Changed { revision, accounts, threads, directory, list, reader, whole_account });
                    let settings = *self.mail.overlay() == Overlay::Settings;
                    self.mail.rules_mut().news(settings, inbox_core::time::now_ms());
                    if self.mail.revisions() != before || settings {
                        changed = true;
                    }
                }
                // Aplos: triage changed rows (refresh active @home / @bucket:* lists and open reader).
                EngineEvent::Notice(EngineNotice::Triage { rev, updated }) => {
                    changed = true;
                    self.mail.triage_updated(rev, updated);
                }
                EngineEvent::TriageProgress(progress) => {
                    changed = true;
                    // Said once, as it begins: the AI was asked a few times and didn't answer in time.
                    let gave_up = |p: &Option<inbox_api::TriageProgress>| p.as_ref().is_some_and(|p| p.reason.as_deref() == Some("timeout"));
                    let before = gave_up(&self.mail.ai.progress);
                    self.mail.ai.on_progress(progress);
                    if !before && gave_up(&self.mail.ai.progress) {
                        let fx = self.mail.compose_notice(NoticeKind::Info, crate::words::AI_GAVE_UP.to_owned(), None, UndoRef::None, 8.0, now);
                        self.run(fx, None);
                    }
                }
                EngineEvent::AiChat { run_id, event } => {
                    changed = true;
                    self.mail.ai.chat_event(run_id, event);
                }
                EngineEvent::Notice(EngineNotice::Account { account, state, delta }) => changed |= self.account_synced(&account, state, &delta, now),
                EngineEvent::Reply { id, result } => {
                    let asked_of = self.asked_of.remove(&id);
                    match self.pending.remove(&id) {
                    // Only the server it was asked of can answer it: which one the app is on now is
                    // seen first (`settle_parted`).
                    Some(Pending::Mail(req)) if asked_of.is_some() && matches!(result, Err(Fault::Closed)) && matches!(*req, Req::Undo { .. } | Req::Receipt { .. } | Req::Summary { .. }) && self.engine.as_ref().is_some_and(Mailer::remote) => {
                        changed = true;
                        self.parted.push((asked_of.flatten(), Parted::Mail(req)));
                    }
                    Some(Pending::Compose(ask)) if asked_of.is_some() && matches!(result, Err(Fault::Closed)) && self.composer.outbox.comes_back => {
                        changed = true;
                        self.parted.push((asked_of.flatten(), Parted::Compose(ask)));
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    Some(Pending::Mail(req)) if matches!((&*req, &result), (Req::Attachment(_), Ok(Answer::Attachment(_)))) && self.engine.as_ref().is_some_and(Mailer::away) => {
                        changed = true;
                        self.fetch_file(*req, result);
                    }
                    // The service went away with it: asked again, as if it had never been sent.
                    Some(Pending::Mail(req)) if matches!(result, Err(Fault::Closed)) && self.engine.as_ref().is_some_and(Mailer::remote) && Self::again(&req) => {
                        changed = true;
                        self.mail.unsent(*req);
                    }
                    // Fire-and-forget hints whose answers carry no UI state: don't trigger a full
                    // view commit (or split a wheel frame into two commits) when they finish.
                    Some(Pending::Mail(req)) if matches!(*req, Req::CloseReader | Req::VisibleScope { .. } | Req::RowsInView { .. } | Req::CancelAttachment(_)) => {
                        let fx = self.mail.answer(*req, result, now);
                        if !fx.is_empty() {
                            changed = true;
                        }
                        self.run(fx, tx.as_deref_mut());
                    }
                    // A read-ahead list page buffered off-screen or speculative Ahead cache fill
                    // changes nothing visible unless revisions, version, or effects moved. Nor
                    // does a message downloaded ahead of its conversation being opened, or a
                    // change below the rows held but for the list's length; nor a directory that
                    // says what the last one did.
                    Some(Pending::Mail(req)) if (matches!(*req, Req::Hydrate { .. }) && self.only_list()) || matches!((&*req, &result), (Req::Directory, Ok(_))) || matches!(*req, Req::View { .. } | Req::WarmSplit { .. } | Req::Ahead { .. } | Req::AheadBody { .. } | Req::Changes { .. } | Req::SignIns | Req::Recommendations) => {
                        let before = self.mail.sight();
                        let fx = self.mail.answer(*req, result, now);
                        let moved = !fx.is_empty() || before != self.mail.sight();
                        if moved {
                            changed = true;
                        }
                        self.run(fx, tx.as_deref_mut());
                    }
                    Some(Pending::Mail(req)) => {
                        changed = true;
                        let fx = self.mail.answer(*req, result, now);
                        self.run(fx, tx.as_deref_mut());
                    }
                    Some(Pending::Compose(ask)) => {
                        changed = true;
                        // A draft the engine couldn't keep (a full disk): quitting asks first.
                        if let crate::compose::Ask::Save { .. } = &ask {
                            self.native.draft_unsaved = result.is_err();
                            if result.is_ok() {
                                self.mail.refresh_draft_rows();
                            }
                        }
                        self.composer.outbox.answer(ask, result, crate::compose::now_ms());
                        self.composer.revision += 1;
                        self.sync_drafts();
                    }
                    Some(Pending::Setup(place)) => self.setup_answer(place, id, result),
                    Some(Pending::Native) => changed |= crate::native::answer(self, id, result),
                    Some(Pending::Write) => {
                        changed = true;
                        self.write_answer(id, result);
                    }
                    Some(Pending::Chips) => {
                        changed = true;
                        self.chips_answer(id, result);
                    }
                    Some(other @ (Pending::FollowUps | Pending::QuietList | Pending::Snoozes)) => {
                        let before = (self.mail.revisions(), self.mail.snooze_rev());
                        self.account_answer(other, id, result);
                        if (self.mail.revisions(), self.mail.snooze_rev()) != before {
                            changed = true;
                        }
                    }
                    Some(other) => {
                        changed = true;
                        self.account_answer(other, id, result);
                    }
                    None => {}
                    }
                }
            }
            self.pump();
        }
        if need_aux_drain {
            self.ask_followups();
            self.ask_quiet();
            self.ask_snoozes();
        }
        while let Some(t) = self.transfers.as_mut() {
            match t.try_recv() {
                Ok(p) => {
                    self.mail.transfer(&p);
                    changed = true;
                }
                Err(crate::mailer::SubscriptionError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        self.pump();
        if self.settle_parted(now) {
            changed = true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.carried_tick(now, tx.as_deref_mut()) {
            changed = true;
        }
        if self.macs_tick(tx.as_deref_mut(), now) {
            self.accounts.revision += 1;
            changed = true;
        }
        self.added_tick();
        self.addresses_tick();
        self.repair_tick();
        // A confirmed removal whose 8 s are up: now it happens.
        if self.accounts.held_remove.as_ref().is_some_and(|(_, at)| at.elapsed().as_secs_f64() >= REMOVE_HOLD_SECS) {
            self.remove_held();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(callback) = &mut self.callback {
            if self.accounts.form.request != Some(callback.request) || self.accounts.form.status != Status::Browser {
                self.callback = None;
            } else if let Ok(url) = callback.result.try_recv() {
                let request = callback.request;
                self.callback = None;
                self.accounts.form.status = Status::Finishing;
                if self.submit(Command::GoogleRedirect { request, url }, Pending::Redirect).is_none() {
                    self.accounts.form.status = Status::Failed(Fault::Closed);
                }
                self.accounts.revision += 1;
                changed = true;
            }
        }
        // Half a minute in the browser with nothing back: its address can be pasted instead.
        if self.accounts.form.status == Status::Browser
            && !self.accounts.browser_late
            && self.accounts.browser_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(30))
        {
            self.accounts.browser_late = true;
            self.accounts.revision += 1;
        }
        // The Mac's network gone (or back): the browser sign-in's step says so at once.
        let offline = self.mail.directory().network == inbox_api::NetworkPath::Offline;
        if self.accounts.offline != offline {
            self.accounts.offline = offline;
            self.accounts.revision += 1;
            changed = true;
        }
        // The first run: no mail of the person's own and the sheet never closed: it opens on
        // the demo, "Add your mail", the one thing to decide.
        // No account: the page is the add steps, so they hold the keys whenever nothing else is
        // open (Escape has nowhere else to go). The demo's first launch still offers it once.
        let none = self.mail.directory().ready && self.mail.directory().none();
        if !none {
            self.just_added = false;
        }
        self.ms_resolve();
        let none = none && !self.just_added;
        // A sign-in that failed, or was waiting on the browser, when Inbox last ran: the address
        // step says so once, with the address that waited (7N5), unless it's an account by now.
        if self.mail.directory().ready && !std::mem::replace(&mut self.accounts.failed_seen, true) && !self.accounts.form.busy() && self.accounts.form.address.text.trim().is_empty() {
            let failed = self.mail.directory().failed_sign_in.as_ref().filter(|_| none).map(|f| crate::words::client_problem(&f.fault).map(|(w, _)| w).or_else(|| crate::words::sign_in_fault(&f.fault)).unwrap_or(crate::words::SIGN_IN_UNFINISHED));
            let waited = self.signing_in.take().filter(|address| !self.mail.directory().accounts.iter().any(|a| a.info.address.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(address))));
            if let Some(words) = failed.or(waited.as_ref().map(|_| crate::words::SIGN_IN_UNFINISHED)) {
                self.accounts.form.unfinished = Some(words.to_owned());
                if let Some(address) = waited {
                    self.accounts.form.address = rune::TextEdit::new(&address);
                    // Said once: what's kept now is what's waiting now (nothing).
                    self.save_panes();
                }
                self.accounts.revision += 1;
            }
        }
        if (none || (!self.welcomed && self.mail.directory().ready && !self.mail.directory().own())) && *self.mail.overlay() == Overlay::None && !self.headless_quiet() {
            self.welcomed = true;
            let before = self.mail.overlay().clone();
            let fx = self.mail.step(Event::AddAccount, 0.0);
            self.run(fx, None);
            self.overlay_moved(&before);
        }
        // At launch, as soon as the accounts are known, ask each for what arrived while the app
        // was closed, rather than waiting for the engine's first poll (2W7).
        if self.checked.is_none() && self.mail.directory().ready && !self.mail.directory().accounts.is_empty() {
            self.check_mail(false);
        }
        self.sync_find_marks();
        self.triage_actions_tick(tx.as_deref_mut());
        if self.sync_ai_state(tx.as_deref_mut()) {
            changed = true;
        }
        if self.html.poll() {
            changed |= !self.only_list();
            // Pictures that landed above the reading place don't move the words being read.
            if let Some(tx) = tx.as_deref_mut() {
                thread::keep_place(&self.html, tx);
            }
        }
        if self.compose_tick(now) {
            changed = true;
        }
        self.sync_html(false);
        if self.metrics.opened.is_some() {
            self.report_reader();
        }
        if self.metrics.report
            && !self.metrics.launch_reader
            && let Some(key) = self.mail.reader().key.clone()
            && thread::page_complete(&self.mail, &self.html, &key)
        {
            self.metrics.launch_reader = true;
            eprintln!("inbox: reader at launch complete {:.1} ms after launch", self.metrics.launched.elapsed().as_secs_f64() * 1000.0);
        }
        if let Some((key, at)) = self.metrics.stepped.clone() {
            let ms = at.elapsed().as_secs_f64() * 1000.0;
            if let Some(page) = self.mail.reader().page.as_ref().filter(|p| p.key == key) {
                self.metrics.stage[0].get_or_insert(ms);
                let full: Vec<_> = (0..page.messages.len()).filter(|&i| self.mail.shows_in_full(page, i)).map(|i| &page.messages[i]).collect();
                if full.iter().all(|m| m.content != ContentState::NotLoaded && m.content != ContentState::Loading) {
                    self.metrics.stage[1].get_or_insert(ms);
                }
                let html = full.iter().filter(|m| m.content == ContentState::Loaded && thread::shows_html(&self.mail, m)).count();
                if html > 0 && full.iter().all(|m| !thread::shows_html(&self.mail, m) || self.html.view(&m.header.id).is_some()) {
                    self.metrics.stage[2].get_or_insert(ms);
                }
                if thread::page_complete(&self.mail, &self.html, &key) {
                    let f = |v: Option<f64>| v.map_or("-".to_owned(), |v| format!("{v:.1}"));
                    eprintln!("inbox: reader complete {ms:.1} ms (page {}, bodies {}, formatted {}; {} shown, {html} formatted)", f(self.metrics.stage[0]), f(self.metrics.stage[1]), f(self.metrics.stage[2]), full.len());
                    self.metrics.stepped = None;
                }
            }
        }
        if let Some((key, at)) = self.metrics.formatted.clone()
            && let Some(page) = self.mail.reader().page.as_ref().filter(|p| p.key == key)
            && page.messages.iter().any(|m| self.html.view(&m.header.id).is_some())
        {
            eprintln!("inbox: html first formatted {:.1} ms (prepared in {:.2} ms)", at.elapsed().as_secs_f64() * 1000.0, self.html.last_ms.unwrap_or(0.0));
            self.metrics.formatted = None;
        }
        if self.metrics.landed.is_none() && self.mail.ready() {
            self.metrics.landed = Some(self.metrics.launched.elapsed());
        }
        (changed, more)
    }

    /// Where the mail is kept, for the screen that says it couldn't be opened.
    pub fn profile_path(&self) -> &std::path::Path {
        &self.profile.path
    }

    /// This run opens its profile as a test one (named with INBOX_PROFILE, or an isolated run).
    pub fn profile_is_test(&self) -> bool {
        self.profile.fixture
    }

    /// True only on the initial launch frames so the root view can pre-warm Rune's isolated
    /// layer GPU pipeline on launch instead of stalling 60 ms on the first email open or tab switch.
    pub(crate) fn warming_gpu(&self) -> bool {
        self.frames <= 1
    }

    /// Whether this view should load the fallback fonts (`warm_fallback_fonts`): once, in the
    /// first view after the window has shown its first frame.
    pub(crate) fn take_font_warming(&self) -> bool {
        self.warm_fonts.take()
    }

    /// Where the person is, as one serialisable value (`mail::Place`): the mailbox, the open
    /// conversation or the cursor's, whether the keys are in it, the list's scroll and a draft
    /// open for writing. The Mac app keeps it with the window and hands it back on relaunch.
    #[allow(dead_code, reason = "the Mac app's window restoration (native/, mac/citizen-2) calls it")]
    pub fn place(&self) -> crate::mail::Place {
        let mut p = self.mail.place();
        p.scroll = list::scrolled();
        p.draft = self.composer.draft.as_ref().map(|d| d.id.clone());
        p
    }

    /// Back to a place (`App::place`): its mailbox, its conversation or cursor, its draft and
    /// its scroll. What's gone since falls back quietly: an unknown mailbox leaves the inbox, an
    /// unknown conversation leaves the list's first row, an unknown draft opens nothing.
    #[allow(dead_code, reason = "the Mac app's window restoration (native/, mac/citizen-2) calls it")]
    pub fn restore_place(&mut self, p: crate::mail::Place, tx: &mut Tx) {
        // Already there (begin went to it before the first list): going again reloaded the
        // list from its top and the cursor landed on the first row, not the saved one.
        if let Some(scope) = self.mail.scope_of_place(&p.mailbox).filter(|sc| *sc != self.mail.route().scope) {
            self.send(Event::SetScope(scope), tx);
        }
        self.top_until = f64::NEG_INFINITY;
        if let Some(open) = &p.open {
            let item = crate::mail::Item::Thread(open.key());
            self.send(Event::Point(item.clone()), tx);
            self.send(Event::Activate(item), tx);
            if !p.reading {
                self.send(Event::Back, tx);
            }
        } else if let Some(c) = &p.cursor {
            // Never on a row that isn't there: nothing would be chosen and E, R and the rest would
            // do nothing. One further down comes with the scroll (restore_frame).
            let item = crate::mail::Item::Thread(c.key());
            if self.mail.list().position(&item).is_some() {
                self.send(Event::Point(item), tx);
            } else if p.scroll > 0.0 {
                self.restore_cursor = Some((item, Instant::now() + RESTORE_CURSOR));
            }
        }
        if let Some(id) = p.draft
            && self.composer.outbox.draft(&id).is_some()
        {
            self.send(Event::OpenDraft(id), tx);
        }
        self.restore_scroll = (p.scroll > 0.0).then_some(p.scroll);
        self.restore_scroll_wait = None;
    }

    /// What waits for a conversation's messages, once they're here; not if the person has left it.
    /// After a while it's done as it is, which says what's wrong.
    fn read_now(&mut self, tx: &mut Tx) {
        let Some((key, event, asked)) = self.when_read.take() else { return };
        if self.mail.open_key() != Some(&key) {
            // Left before the mail showed: an answer nobody gets is never let pass for one sent.
            if matches!(event, Event::AnswerInvitationAt(_)) {
                let now = self.mail.last_now();
                let fx = self.mail.compose_notice(NoticeKind::Failed, "Your answer wasn't sent. Open the invitation to answer it.".to_owned(), None, UndoRef::None, crate::mail::NOTICE_SECS, now);
                self.run(fx, Some(tx));
            }
            return;
        }
        let here = self.mail.reader().page.as_ref().is_some_and(|p| p.key == key && !p.messages.is_empty());
        if here || asked.elapsed() > Duration::from_secs(5) {
            self.send(event, tx);
        } else {
            self.when_read = Some((key, event, asked));
            tx.wake_after(Duration::from_millis(50));
        }
    }

    /// A reply under a conversation, drawn at least partly in the window.
    fn reply_in_sight(&self) -> bool {
        let Some(d) = self.composer.draft.as_ref() else { return false };
        if d.thread.is_none() || self.mail.composing_new() {
            return false;
        }
        let [_, y, _, h] = self.composer.drawn.get();
        let window = rune::memo::layout_size("window").map_or(f32::MAX, |[_, wh]| wh);
        h > 0.0 && y < window && y + h > 0.0
    }

    /// A reply opening at a conversation's foot comes into sight with the page's own room under
    /// it (the reader scrolled to its end), not pressed against the window's edge; a new message
    /// brings its area into view.
    fn reveal_composer(&mut self, tx: &mut Tx) {
        // A reply's conversation glides to it whatever opened it: a key, or the engine handing
        // back a draft Undo took back (a commit no input caused lands its scroll at once).
        if !self.mail.composing_new() && self.composer.draft.as_ref().is_some_and(|d| d.thread.is_some()) {
            tx.animated();
            // Undo: the words go back from the message on its way into the card, as they came.
            if let Some(out) = self.composer.undoing.take() {
                tx.motion(crate::parts::compose::LAUNCH);
                tx.launch(crate::parts::compose::out_body_key(out), crate::parts::compose::BODY_KEY);
            }
        }
        // A draft taken up again with the keys in its words: where typing goes, the caret at the
        // end of them, comes first, as before 51 (the header rows scroll above).
        if self.composer.has_words() && !matches!(self.wanted_field(), Some(Wanted::Compose(f)) if f != ComposeField::Body) {
            if self.mail.composing_new() {
                tx.scroll_into_view(crate::parts::compose::AREA_KEY);
            } else {
                self.glide_to_reply(tx);
            }
            return;
        }
        if self.mail.composing_new() {
            // The page from its top: the title and every header row, the keys in To (51).
            tx.scroll_to_instant(crate::parts::compose::SCROLL_KEY, 0.0, 0.0);
        } else {
            // The card is there in the first frame (no expand, as Superhuman's inline reply); the
            // conversation glides to its end to show it, in about Superhuman's 208 ms. A short
            // window too: the card at its own height under the message it answers, not filling
            // the pane (B1: the message went out of sight, and Undo's glide to the page's end
            // left only the card's foot).
            self.glide_to_reply(tx);
        }
    }

    /// The conversation glides to its end, where a reply just opened, from the next frame: the
    /// card is laid out by then, so the glide's end is past it (asked in the frame it mounts, the
    /// offset was clamped to the conversation without it).
    fn glide_to_reply(&mut self, tx: &mut Tx) {
        self.composer.glide_end = true;
        // With Reduce Motion the page is there at once: nothing glides, so nothing waits for it.
        self.composer.glide_began = (!crate::shell::turn::reduced()).then(rune::time::Instant::now);
        tx.wake_at(tx.clock() + 1.0 / 120.0);
    }

    /// The reader pane's width as the default layout arranges the window it last laid out (the
    /// list beside it, or the conversation alone). Worked out rather than read back from layout,
    /// which only answers inside a view build, so HTML is laid out for the pane it lands in.
    fn reader_width(&self) -> Option<f32> {
        let width = self.window_width.get();
        if width <= 0.0 {
            return None;
        }
        if crate::shell::split::active(self) {
            return Some(crate::shell::split::reader_width(self, width));
        }
        Some(crate::shell::zen::arrange(self, width).main)
    }

    /// What sender HTML is prepared for now: the appearance, page tone, text size and the
    /// reader's width.
    fn html_look(&self) -> HtmlLook {
        let look = theme::look();
        let reader = Layout::of(&self.mail).reader();
        // The body's column and type, as the reader sets them for its pane's width.
        thread::set_text_size(self.mail.settings().text_size);
        thread::set_calm(self.mail.at_newsletters());
        let (width, body) = thread::body_column(reader, self.reader_width());
        // In dark mode, light mode's style too: a message the dark-mode check sends to light paper
        // is set as light mode sets it.
        let light = look.dark.then(|| crate::html::base_style(theme::Look { dark: false, ..look }, body));
        HtmlLook { dark: look.dark, width, scale: self.html.scale(), style: crate::html::base_style(look, body), light, whole: false, fold: false }
    }

    /// Brings the reader's sender HTML up to date; `now` prepares what's missing before the
    /// frame instead of on the worker.
    /// Nothing of any message's body is on screen: no conversation open or beside the list, no
    /// message being written, no files. What's prepared ahead then changes no pixel, and drawing
    /// for it made scrolling a list of designed mail rebuild the window on nearly every frame.
    fn only_list(&self) -> bool {
        !reader_shown(&self.mail) && self.composer.draft.is_none() && !self.mail.composing_new() && self.mail.browse_place().is_none()
    }

    fn sync_html(&mut self, now: bool) {
        let look = self.html_look();
        let shown = reader_shown(&self.mail);
        let widths = thread::message_widths(Layout::of(&self.mail).reader(), self.reader_width());
        // The opened message's first tiles fill the reader's height, not a tall window's (the HTML
        // agent's finding: it was never set).
        self.html.set_screen_height(self.window_height.get());
        self.html.sync(&self.mail, &look, now, shown, &widths);
    }

    /// "Open in browser": the message as a page (`Html::export`: no scripts, its header first,
    /// inline pictures embedded, remote ones only if the person showed them here or trusts the
    /// sender), written to a private temporary file and handed to the system. Headless runs only
    /// say where it went.
    #[cfg_attr(target_arch = "wasm32", allow(unreachable_code))]
    fn open_html(&self, id: &str) {
        let Some(safe) = self.html.export(&self.mail, id) else { return };
        #[cfg(target_arch = "wasm32")]
        {
            crate::web::open_page(&safe);
            return;
        }
        let dir = std::env::temp_dir().join("inbox-open-in-browser");
        let path = dir.join(format!("message-{}-{}.html", std::process::id(), self.html.revision));
        if std::fs::create_dir_all(&dir).is_err() || std::fs::write(&path, safe).is_err() {
            return;
        }
        if self.headless {
            eprintln!("inbox: open in browser {}", path.display());
        } else {
            open_file(&path);
        }
        // The browser has read it within a minute; the app's quitting takes it sooner.
        self.opened_files.borrow_mut().push(path.clone());
        let _spawned = std::thread::Builder::new().name("open-in-browser".into()).spawn(move || {
            std::thread::sleep(Duration::from_secs(60));
            let _removed = std::fs::remove_file(&path);
        });
    }

    /// The conversation's find in formatted mail: the renderer marks the query in every
    /// formatted message it has laid out, Mail counts those marks and nothing else, and the
    /// current match is the renderer's current one. Asked again only when the query or the
    /// messages laid out change.
    fn sync_find_marks(&mut self) {
        let query = self.mail.thread_find().map(|f| f.query.trim().to_owned()).unwrap_or_default();
        let ids: Vec<String> = self.mail.reader().page.as_ref().map(|p| {
            p.messages.iter().filter(|m| thread::shows_html(&self.mail, m) && self.html.view(&m.header.id).is_some()).map(|m| m.header.id.clone()).collect()
        }).unwrap_or_default();
        let current = self.mail.formatted_current();
        let key = (query.clone(), ids.clone(), self.html.revision_of_docs());
        if self.find_marks_for.as_ref() == Some(&key) {
            if self.find_current_for != current {
                self.find_current_for = current.clone();
                if current.is_none() {
                    for id in &ids {
                        self.html.set_current_match(id, None);
                    }
                }
            }
            return;
        }
        let mut marks = HashMap::new();
        if query.is_empty() {
            self.html.find("", "");
        } else {
            for id in &ids {
                let n = self.html.find(id, &query).len();
                if n > 0 {
                    marks.insert(id.clone(), n);
                }
            }
        }
        self.mail.set_formatted_marks(marks);
        self.find_marks_for = Some(key);
    }

    /// Print…: the open conversation as a page for the system's browser, which shows its print
    /// dialog (`crate::print`). Headless runs only say where it went.
    #[cfg_attr(target_arch = "wasm32", allow(unreachable_code))]
    fn print_conversation(&self) {
        let nonce = format!("{:x}{:x}", run_id(), inbox_core::time::since_epoch().as_nanos());
        let Some(page) = crate::print::page(&self.mail, &self.html, &nonce) else { return };
        #[cfg(target_arch = "wasm32")]
        {
            crate::web::print(&page);
            return;
        }
        let dir = std::env::temp_dir().join("inbox-print");
        let path = dir.join(format!("conversation-{}-{}.html", std::process::id(), self.html.revision));
        if std::fs::create_dir_all(&dir).is_err() || std::fs::write(&path, page).is_err() {
            return;
        }
        // Headless runs say where it went and leave it to be read.
        if self.headless {
            eprintln!("inbox: print {}", path.display());
            return;
        }
        open_file(&path);
        // Kept while the person prints; gone when the app quits.
        self.opened_files.borrow_mut().push(path);
    }

    /// INBOX_METRICS: once the opened conversation has a readable message, and once every
    /// message is readable, how long that took from the key or press that opened it.
    fn report_reader(&mut self) {
        let Some((key, at, first)) = self.metrics.opened.clone() else { return };
        let Some(page) = self.mail.reader().page.as_ref().filter(|p| p.key == key) else { return };
        let loaded = page.messages.iter().filter(|m| m.content == ContentState::Loaded).count();
        let ms = at.elapsed().as_secs_f64() * 1000.0;
        if loaded > 0 && !first {
            eprintln!("inbox: reader first readable {ms:.1} ms ({loaded}/{} messages)", page.total);
            self.metrics.opened = Some((key.clone(), at, true));
        }
        if loaded == page.total && page.messages.len() == page.total {
            eprintln!("inbox: reader all readable {ms:.1} ms ({} messages)", page.total);
            self.metrics.opened = None;
        }
    }

    /// Headless runs only: lets the engine answer what's been asked of the profile before the
    /// next frame or scene step, so a run doesn't race the engine. Never the network.
    fn settle(&mut self, limit: Duration) {
        let started = Instant::now();
        while started.elapsed() < limit && self.engine.is_some() {
            let (changed, _) = self.drain(0.0, None);
            self.rest_cursor();
            let remote = |k: &inbox_api::Key| self.mail.directory().account(&k.account).is_some_and(|a| a.info.kind != "synthetic");
            let waiting = self.pending.values().any(|p| p.local(&remote));
            if self.mail.ready() && self.mail.idle() && !waiting && !changed {
                break;
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        self.sync_notice();
    }

    /// The add account form opened or closed: it opens on its first field, and forgets the
    /// password as it closes, calling off a sign-in that's waiting on the browser.
    /// Asks every account of the person's own for new mail now: Check for new mail (`pressed`), and
    /// launch, which leaves out an account whose password was refused: the engine takes this for the
    /// person's press, and every start would try it again. (The window coming forward is the
    /// engine's own quick look, on SetForeground.)
    pub fn check_mail(&mut self, pressed: bool) {
        self.checked = Some(Instant::now());
        self.mail.asked_for_mail(inbox_core::time::now_ms());
        let ids: Vec<String> = self.mail.directory().accounts.iter().filter(|a| a.info.kind != "synthetic" && (pressed || !crate::accounts::refused(a))).map(|a| a.info.id.clone()).collect();
        for account in ids {
            if self.accounts.busy.contains(&account) || self.accounts.removing.contains(&account) {
                continue;
            }
            // The engine's "look now": a history check (Gmail) or a round (IMAP), with any
            // backoff cleared; it answers at once and the results arrive as usual.
            if self.submit(Command::CheckNow(Some(account.clone())), Pending::Sync(account.clone())).is_some() {
                self.accounts.busy.push(account);
            }
        }
        self.accounts.revision += 1;
    }

    /// Headless runs don't open the first run's sheet by themselves (every test's demo would start
    /// under it) unless INBOX_FIRST_RUN is set; the app does.
    /// No first-run sheet: headless runs unless INBOX_FIRST_RUN asks for it, and any run with
    /// the demo on (INBOX_DEMO=1: the demo is there to be looked at, the Mac agent's finding).
    fn headless_quiet(&self) -> bool {
        (self.headless && std::env::var_os("INBOX_FIRST_RUN").is_none()) || inbox_api::lab_var_os!("INBOX_DEMO").is_some_and(|v| v != "0")
    }

    /// Closes the add account sheet (back to Settings when it came from there).
    /// A step to say after the first run's page has given way to the mail (the account is
    /// here now): in the Add account sheet over it.
    fn sheet_for_step(&mut self) {
        if !matches!(self.mail.overlay(), Overlay::AddAccount { .. }) {
            let before = self.mail.overlay().clone();
            let fx = self.mail.step(Event::AddAccount, 0.0);
            self.run(fx, None);
            self.overlay_moved(&before);
            self.accounts.revision += 1;
        }
    }

    /// A sign-in that failed: the keys on Google's page for what's wrong with the person's own
    /// client, else on signing in again. A password turned down: in its field, what's typed next
    /// taking its place.
    fn focus_fix(&mut self) {
        let f = &mut self.accounts.form;
        let Status::Failed(fault) = f.status else { return };
        if f.step == crate::accounts::Step::Password {
            let edit = match fault {
                fault if crate::accounts::password_refused(fault) => &mut f.password,
                fault if crate::accounts::outgoing(fault).is_some() => &mut f.out_server,
                _ => return,
            };
            edit.focused = true;
            let end = edit.text.len();
            edit.set_selection(0, end);
            return;
        }
        if f.step != crate::accounts::Step::Google {
            return;
        }
        let own = f.client.as_deref().is_some_and(|c| c != crate::clients::BUILT_IN);
        let copyable = f.client.as_deref().is_some_and(|c| self.accounts.clients.whole_id(c).is_some());
        let key = match fault {
            Fault::Provider(p) if own => crate::words::client_problem(p.reason).and_then(|(_, next)| {
                next.iter().find_map(|n| match n {
                    crate::words::ClientNext::Google(_) | crate::words::ClientNext::Api => Some("fix-google"),
                    crate::words::ClientNext::CopyId => copyable.then_some("copy-client-id"),
                })
            }),
            _ => None,
        };
        self.run(vec![crate::mail::Effect::FocusKey(key.unwrap_or("sign-in").to_owned())], None);
    }

    /// A draft back in the composer: a reply opens its conversation, out of the Scheduled place
    /// first (it shows messages on their way, not conversations, and its scope is the app's own).
    fn show_composer(&mut self, thread: Option<Key>) {
        if thread.is_some() && self.mail.in_scheduled() {
            let now = self.mail.last_now();
            let fx = self.mail.step(Event::SetScope(inbox_core::MailScope::Inboxes), now);
            self.run(fx, None);
        }
        self.mail.compose_shown(thread);
    }

    /// The add account steps are on screen: their sheet, or the page of a run with no account.
    fn adding_account(&self) -> bool {
        matches!(self.mail.overlay(), Overlay::AddAccount { .. }) || (self.mail.directory().ready && self.mail.directory().none())
    }

    fn wants_client_file(&self) -> bool {
        let f = &self.accounts.form;
        f.step == crate::accounts::Step::Client && f.kind == crate::accounts::Kind::Google && !f.busy()
    }

    /// The client's downloaded file (client_secret….json), chosen or dropped: both fields filled,
    /// or what's wrong with it under the first.
    fn client_file(&mut self, path: &std::path::Path, tx: &mut Tx) {
        use std::io::Read as _;
        let mut text = String::new();
        let read = std::fs::File::open(path).and_then(|f| f.take(64 * 1024).read_to_string(&mut text));
        self.client_text(read.is_ok().then_some(text), tx);
    }

    fn client_text(&mut self, text: Option<String>, tx: &mut Tx) {
        if !self.wants_client_file() {
            return;
        }
        let text = text.unwrap_or_default();
        let f = &mut self.accounts.form;
        if text.trim_start().starts_with('{') {
            f.client_id.replace_text(text);
            f.edited(Field::ClientId);
        } else {
            f.status = Status::Incomplete(Field::ClientId, crate::words::CLIENT_FILE_NOT);
        }
        if f.status == Status::Editing {
            f.client_id.focused = false;
            f.client_secret.focused = false;
            tx.focus_when_shown("save-client", true);
        }
        self.accounts.revision += 1;
    }

    /// The client step's Continue: the client kept (its secret written once, never shown again),
    /// then on to signing in with it.
    fn save_client(&mut self) {
        use crate::accounts::Field;
        let f = &self.accounts.form;
        if f.busy() {
            return;
        }
        // A Microsoft app registration: its ID alone (a public client has no secret).
        if f.kind == crate::accounts::Kind::Microsoft {
            match crate::microsoft::check_app_id(&f.client_id.text) {
                Ok(client_id) => {
                    self.accounts.ms_app = Some(crate::microsoft::App { client_id, tenant: None });
                    let f = &mut self.accounts.form;
                    f.step = crate::accounts::Step::Google;
                    f.status = Status::Editing;
                    self.run(vec![crate::mail::Effect::FocusKey("sign-in".to_owned())], None);
                }
                Err(why) => self.accounts.form.status = Status::Incomplete(Field::ClientId, why),
            }
            self.accounts.revision += 1;
            return;
        }
        let name = crate::clients::domain(f.reauth_address.as_deref().unwrap_or(f.address.text.trim())).to_owned();
        let checked = crate::clients::check_id(&f.client_id.text).map_err(|w| (Field::ClientId, w)).and_then(|id| crate::clients::check_secret(&f.client_secret.text).map(|s| (id, s)).map_err(|w| (Field::ClientSecret, w)));
        let (id, secret) = match checked {
            Ok(x) => x,
            Err((field, why)) => {
                self.accounts.form.status = Status::Incomplete(field, why);
                self.accounts.revision += 1;
                return;
            }
        };
        // A name another client has is refused by the engine (7W5): made unique ("example.com 2").
        let taken = |n: &str| self.accounts.clients.list.iter().any(|c| c.name.eq_ignore_ascii_case(n));
        let name = if name.is_empty() { "Google client".to_owned() } else { name };
        // Within the engine's 100 characters, suffix included.
        let name: String = name.chars().take(90).collect();
        let name = if taken(&name) { (2..1000).map(|n| format!("{name} {n}")).find(|n| !taken(n)).unwrap_or(name) } else { name };
        let api_base = inbox_api::lab_var!("INBOX_GOOGLE_API_BASE").ok().filter(|_| self.profile.fixture);
        // The engine checks it (its ID, and Google's token endpoint) and keeps the ID and secret
        // in the credential store. The secret leaves the form now: it isn't kept or shown again.
        let cmd = Command::AddGoogleClient { name, source: inbox_api::GoogleClientSource::Parts { client_id: id.clone(), secret }, domain: None, api_base };
        match self.submit(cmd, Pending::Client(crate::backend::ClientAsk::Add { whole: id })) {
            Some(req) => {
                let f = &mut self.accounts.form;
                f.request = Some(req);
                f.status = Status::Adding;
                f.client_secret = rune::TextEdit::new("").secure();
            }
            None => self.accounts.form.status = Status::Failed(Fault::Full),
        }
        self.accounts.revision += 1;
    }

    /// The account is still here. What it hadn't sent was taken back all the same: that's said too, for it
    /// won't go by itself now.
    fn not_removed(&mut self, account: String, f: Fault) {
        self.accounts.removing.retain(|a| *a != account);
        self.unsure_left.clear();
        self.may_have_left.clear();
        let unsent = std::mem::take(&mut self.unsent);
        let twins = std::mem::take(&mut self.taken_back_twins);
        let taken_back = unsent.iter().any(|d| !(d.went && d.pending()));
        let mut then = if taken_back { crate::words::TAKEN_BACK_IN_DRAFTS.to_owned() } else { String::new() };
        if std::mem::take(&mut self.answer_unsent) {
            then = format!("{then} {}", crate::words::ANSWER_NOT_SENT).trim_start().to_owned();
        }
        self.composer.outbox.keep_unsent(&account, unsent);
        if !twins.is_empty() {
            self.composer.outbox.note_twins(twins);
        }
        self.not_done_and(account, crate::words::NOT_REMOVED, f, &then);
    }
    fn may_remove(&self) -> bool {
        self.engine.as_ref().is_none_or(Mailer::may_remove)
    }
    /// A change to an account that didn't work, and why: in Settings where it was asked for (its
    /// sheet covers a notice, which then came long after), elsewhere a notice.
    fn not_done(&mut self, account: String, what: &str, f: Fault) {
        self.not_done_and(account, what, f, "");
    }
    /// The same, with what else there is to know of it at the end.
    fn not_done_and(&mut self, account: String, what: &str, f: Fault, then: &str) {
        let line = format!("{what} {} {then}", crate::mail::dir::sentence(f)).trim_end().to_owned();
        let here = match &self.accounts.detail {
            Some(open) => *open == account,
            None => self.settings_section == crate::parts::settings::Section::Accounts,
        };
        if here && *self.mail.overlay() == Overlay::Settings {
            self.accounts.not_done = Some((account, line));
            self.accounts.revision += 1;
            return;
        }
        let now = self.mail.last_now();
        let fx = self.mail.compose_late_notice(crate::mail::NoticeKind::Failed, line, None, crate::mail::UndoRef::None, crate::mail::NOTICE_SECS * 2.0, now);
        self.run(fx, None);
    }

    /// A draft of the account's that can't be taken up: its conversation, and where that is open
    /// already (Continue writing was pressed in it) that it can't.
    fn not_continued(&mut self, account: String, conversation: Option<String>) {
        let Some(conversation) = conversation else { return };
        if self.mail.open_key().is_some_and(|k| k.account == account && k.id == conversation) {
            let now = self.mail.last_now();
            let fx = self.mail.compose_late_notice(crate::mail::NoticeKind::Info, crate::words::NOT_CONTINUED.to_owned(), None, crate::mail::UndoRef::None, crate::mail::NOTICE_SECS, now);
            self.run(fx, None);
            return;
        }
        let fx = self.mail.step(Event::OpenConversation { account, conversation }, 0.0);
        self.run(fx, None);
    }

    /// The engine's answers about the person's clients.
    fn client_answer(&mut self, ask: crate::backend::ClientAsk, id: u64, result: Result<Answer, Fault>) {
        use crate::backend::ClientAsk;
        use crate::accounts::Field;
        match ask {
            ClientAsk::MicrosoftAgain => {
                let f = &mut self.accounts.form;
                if f.request != Some(id) || f.kind != crate::accounts::Kind::Microsoft || f.reauth.is_none() { return; }
                f.request = None;
                let name = f.reauth.as_deref().unwrap_or_default();
                if let Ok(Answer::SignInClients(list)) = result
                    && let Some(c) = list.iter().find(|c| c.provider == "microsoft" && c.accounts.iter().any(|n| n == name))
                    && let Some(id) = c.client_id.clone()
                {
                    self.accounts.ms_app = Some(crate::microsoft::App { client_id: id, tenant: c.tenant.clone() });
                    self.sign_in();
                } else {
                    f.step = crate::accounts::Step::Client;
                    f.status = Status::Editing;
                }
            }
            ClientAsk::List => {
                if let Ok(Answer::GoogleClients(list)) = result {
                    let google = || self.mail.directory().accounts.iter().filter(|a| a.info.kind == "google");
                    let legacy_accounts = google().filter(|a| a.google_client.is_none() && !a.google_built_in).map(|a| a.info.name.clone()).collect();
                    let built_in_accounts = google().filter(|a| a.google_built_in).map(|a| a.info.name.clone()).collect();
                    self.accounts.clients.replace(&list, legacy_accounts, built_in_accounts);
                }
            }
            ClientAsk::Add { whole } => {
                if self.accounts.form.request != Some(id) {
                    return;
                }
                self.accounts.form.request = None;
                let go_on = |s: &mut Self, client: String| {
                    let f = &mut s.accounts.form;
                    f.client_id = rune::TextEdit::new("");
                    f.status = Status::Editing;
                    f.client = Some(client);
                    f.step = crate::accounts::Step::Google;
                    f.ways_open = false;
                    s.check_google();
                    s.run(vec![crate::mail::Effect::FocusKey("sign-in".to_owned())], None);
                    // The first run's "Continue with Google" kept the client and goes straight on
                    // to its sign-in (one press, not two).
                    if std::mem::take(&mut s.accounts.form.go_on) {
                        s.sign_in();
                    }
                };
                match result {
                    Ok(Answer::GoogleClientAdded(c)) => {
                        self.accounts.clients.added(&c, &whole);
                        go_on(self, c.id.clone());
                    }
                    // Already here: that one is used.
                    Ok(Answer::GoogleClientExists { name }) => {
                        let found = self.accounts.clients.list.iter().find(|x| x.name == name).map(|x| x.id.clone());
                        match found {
                            Some(c) => go_on(self, c),
                            None => self.accounts.form.status = Status::Incomplete(Field::ClientId, "This client is already in Aplos Mail."),
                        }
                    }
                    Ok(Answer::GoogleClientChecked(check)) => {
                        let why = check.problem.as_ref().map_or("Google didn't take this client.", crate::clients::problem_words);
                        let field = if matches!(check.problem, Some(inbox_api::GoogleClientProblem::WrongSecret)) { Field::ClientSecret } else { Field::ClientId };
                        self.accounts.form.status = Status::Incomplete(field, why);
                        // The keys on the field it names (the secret left the form: typed again).
                        let key = if field == Field::ClientSecret { "account-field-client-secret" } else { "account-field-client-id" };
                        self.run(vec![crate::mail::Effect::FocusKey(key.to_owned())], None);
                    }
                    // A name the engine refuses (taken meanwhile), not an account already here:
                    // said on the ID, the field there is.
                    Err(Fault::Invalid) => self.accounts.form.status = Status::Incomplete(Field::ClientId, crate::words::CLIENT_SAVE_REFUSED),
                    Err(f) => self.accounts.form.status = Status::Failed(f),
                    Ok(_) => {}
                }
                self.list_clients();
            }
            ClientAsk::Rename => {
                if result.is_err() {
                    self.accounts.client_rename_problem = Some(crate::words::CLIENT_NAME_REFUSED);
                } else {
                    // Renamed: the keys on its Rename, where they were.
                    if let Some((id, _)) = self.accounts.client_renaming.take() {
                        self.run(vec![crate::mail::Effect::FocusKey(format!("rename-client-{id}"))], None);
                    }
                }
                self.list_clients();
            }
            ClientAsk::Remove(client) => {
                match result {
                    Ok(Answer::GoogleClientInUse { accounts }) => {
                        let dir = self.mail.directory();
                        let names = accounts.iter().map(|n| dir.accounts.iter().find(|a| a.info.name == *n).and_then(|a| a.info.address.clone()).unwrap_or_else(|| n.clone())).collect();
                        self.accounts.client_refused = Some((client, names));
                    }
                    _ => self.accounts.client_refused = None,
                }
                self.list_clients();
            }
        }
        self.accounts.revision += 1;
    }

    /// The engine's list of the person's clients, asked again.
    fn list_clients(&mut self) {
        self.accounts.clients.elsewhere = !self.engine.as_ref().is_none_or(Mailer::clients_here);
        let _sent = self.submit(Command::ListGoogleClients, Pending::Client(crate::backend::ClientAsk::List));
    }

    pub(crate) fn close_form(&mut self) {
        self.accounts.other = None;
        if matches!(self.mail.overlay(), Overlay::AddAccount { .. }) {
            let before = self.mail.overlay().clone();
            let now = self.mail.last_now();
            let fx = self.mail.step(Event::CloseOverlay, now);
            self.run(fx, None);
            self.overlay_moved(&before);
        }
    }

    /// A Microsoft account just added, now in the directory: remembered by its id.
    /// Entries an earlier build kept by name become ids.
    fn ms_resolve(&mut self) {
        let named: Vec<(usize, String)> = self.accounts.ms_accounts.iter().enumerate().filter(|(_, (x, _))| self.mail.directory().account(x).is_none()).filter_map(|(i, (x, _))| self.mail.directory().accounts.iter().find(|a| a.info.name.eq_ignore_ascii_case(x)).map(|a| (i, a.info.id.clone()))).collect();
        if !named.is_empty() {
            for (i, id) in named {
                self.accounts.ms_accounts[i].0 = id;
            }
            let ids = self.accounts.ms_accounts.iter().map(|(x, _)| x.clone()).collect();
            self.mail.set_microsoft(ids);
            self.save_panes();
        }
        let Some((name, app, known)) = self.accounts.ms_unresolved.clone() else { return };
        let found = self.mail.directory().accounts.iter().find(|a| !known.contains(&a.info.id) && a.info.name.eq_ignore_ascii_case(&name)).map(|a| a.info.id.clone());
        let Some(id) = found else { return };
        self.accounts.ms_unresolved = None;
        self.accounts.ms_accounts.retain(|(x, _)| *x != id);
        self.accounts.ms_accounts.push((id.clone(), app));
        let ids = self.accounts.ms_accounts.iter().map(|(x, _)| x.clone()).collect();
        self.mail.set_microsoft(ids);
        self.save_panes();
        self.accounts.revision += 1;
    }

    /// A new account's sheet closed: the keys to its mail, with nothing else open. Asked on the
    /// next polls until the list has them (the first run's page going away left them on the band's
    /// search button), for a few polls at most.
    pub(crate) fn focus_list_after_add(&mut self) {
        // (The first run's pages have them until the inbox is opened from there.)
        if *self.mail.overlay() == Overlay::None && !self.onboard.shown {
            self.focus_list_tries = 12;
        }
    }

    /// An account just added, once the directory shows it: its sheet closes on its mail, and it is
    /// set up without asking. It's named by its address where the person gave no name (Google's
    /// comes with its first read); a folder account's folders are named where its server leaves
    /// some unnamed (the engine's suggestions), and Inbox changes its mail as the person acts on it.
    fn added_tick(&mut self) {
        let Some(added) = &self.accounts.added else { return };
        let dir = self.mail.directory();
        let Some(a) = dir.accounts.iter().find(|a| !added.known.contains(&a.info.id) && a.info.kind != "synthetic" && (a.info.kind == "google") == added.google) else {
            if added.shown {
                // It was here and has been removed since: nothing is left to set up, and the
                // first run may come back (`onboard_tick`).
                self.accounts.added = None;
            } else if added.since.elapsed() > self.accounts.allows(crate::accounts::LISTED_WITHIN) {
                self.accounts.added = None;
                self.add_over();
            }
            return;
        };
        let (id, address, google, by_address, name) = (a.info.id.clone(), a.info.address.clone().filter(|x| !x.is_empty()), added.google, added.by_address, added.name.clone());
        if !added.shown {
            let look = !google && crate::compose::takes_addresses(a);
            // The list was read after the account was saved and before its outgoing server was: the
            // next one, on its way, says whether it sends.
            if a.info.kind == "imap" && !a.rights.can_send && !self.accounts.form.out_server.text.trim().is_empty() && added.since.elapsed() < self.accounts.allows(crate::accounts::SENDS_WITHIN) {
                return;
            }
            // Asked at once only where it can be seen: a sheet closed meanwhile has the note later, and so
            // has the first run's page with Settings over it.
            let in_sight = match self.mail.overlay() {
                Overlay::AddAccount { .. } => true,
                Overlay::Settings => false,
                _ => self.onboard.on_its_pages(),
            };
            if let Some(added) = self.accounts.added.as_mut() {
                added.shown = true;
            }
            // Its other addresses are asked about before its sheet closes, where its server says them
            // in a moment.
            if look {
                // Added again after it was removed (elsewhere, too): a new question.
                self.forget_addresses(&id);
                self.added_now.push(id.clone());
            }
            if !(look && in_sight && self.look_for_addresses(&id)) {
                self.added_shows(&id);
            }
        }
        if google && by_address && address.is_none() {
            return;
        }
        let has_folders = self.mail.directory().boxes.iter().any(|b| b.account == id && crate::mail::dir::Role::of(&b.role) != crate::mail::dir::Role::Inbox);
        if !google && !has_folders {
            return;
        }
        self.accounts.added = None;
        // Never "Google-2".
        if let Some(name) = if by_address { address } else { name } {
            let _sent = self.submit(Command::RenameAccount { account: id.clone(), name }, Pending::Rename(id.clone()));
        }
        if google {
            return;
        }
        let dir = self.mail.directory();
        let boxes: Vec<&inbox_api::BoxInfo> = dir.boxes.iter().filter(|b| b.account == id && crate::mail::dir::Role::of(&b.role) != crate::mail::dir::Role::Inbox).collect();
        let unnamed: Vec<(&'static str, String)> = crate::accounts::ROLES
            .iter()
            .filter(|r| !boxes.iter().any(|b| crate::mail::dir::role_name(crate::mail::dir::Role::of(&b.role)) == Some(**r)))
            .filter_map(|r| boxes.iter().find(|b| b.suggested_role.as_deref() == Some(*r)).map(|b| (*r, b.id.clone())))
            .collect();
        let read_only = dir.account(&id).is_some_and(|a| crate::mail::dir::Rights::of(a).read_only());
        for (role, mailbox) in unnamed {
            let _ = self.submit(Command::SetMailboxRole { account: id.clone(), role: role.to_owned(), mailbox: Some(mailbox) }, Pending::Role(id.clone()));
        }
        // Refused, the account stays readable and its row in Settings offers Allow changes.
        if read_only {
            let _ = self.submit(Command::ConfigureImapWrites { account: id.clone(), archive: None, trash: None }, Pending::Role(id));
        }
    }

    /// The new account's mail in place of the sheet it was added on.
    fn added_shows(&mut self, id: &str) {
        // Its logo goes from the sheet to its name in the accounts column (aside.rs), and
        // stays there a moment; the sheet leaves on its mail.
        self.accounts.arrived = Some(crate::accounts::Arrived { account: id.to_owned(), look: self.accounts.form.look.clone(), since: Instant::now(), placed: false });
        self.accounts.animate = true;
        // Added from the first-run page: the keys' coach once its mail is listed (never for an
        // account added later, or a person who has seen it).
        self.coach_due |= !self.coached && self.accounts.first;
        self.add_over();
    }

    /// Asks the server of an account just added which addresses its mail is from and to.
    fn look_for_addresses(&mut self, account: &str) -> bool {
        let within_ms = self.accounts.allows(crate::accounts::ASK_WITHIN).as_millis() as u32;
        let asked = self.submit(Command::LookForAddresses { account: account.to_owned(), within_ms }, Pending::LookedForAddresses(account.to_owned())).is_some();
        if asked {
            self.accounts.asking = Some(crate::accounts::Asking { account: account.to_owned(), since: Instant::now(), shown: false, icloud: self.mail.directory().account(account).is_some_and(crate::compose::is_icloud) });
        }
        asked
    }

    /// What the server said in time: asked about now, or the account goes on without.
    fn looked_for_addresses(&mut self, account: String, found: Vec<inbox_api::mail::SuggestedAddress>) {
        let Some(asking) = self.accounts.asking.as_mut().filter(|x| x.account == account && !x.shown) else { return };
        if found.is_empty() {
            return self.asked_addresses(false);
        }
        asking.shown = true;
        self.accounts.own = crate::accounts::OwnAddresses { account, suggested: found.into_iter().map(|s| crate::accounts::Offered::found(s, true)).collect(), ..Default::default() };
        // The form is done with, the password first.
        self.accounts.form.forget_password();
        self.accounts.animate = true;
        self.accounts.revision += 1;
        // The keys on the first of them, never on the button: Return pressed twice on the password
        // would add them unread.
        // (Nor a ring: where one shows, Return presses, and would untick it.)
        self.ask_focus = self.first_tick();
    }

    /// The question's first tick, while it's asked.
    pub(crate) fn first_tick(&self) -> Option<String> {
        self.accounts.asking.as_ref().filter(|a| a.shown)?;
        self.accounts.own.suggested.first().map(|s| format!("own-address-pick-{}", s.address))
    }

    /// Which addresses are theirs, and which aren't, on the account's page or the step after adding it.
    fn answer_addresses(&mut self, account: String, yes: Vec<inbox_api::mail::OwnAddress>, no: Vec<String>) {
        if self.accounts.asking.is_some() {
            return self.answer_the_step(account, yes, no);
        }
        // Gone from the suggestions at once; they are read again as the answer comes.
        self.accounts.own.suggested.retain(|s| !yes.iter().map(|o| &o.address).chain(&no).any(|v| v.eq_ignore_ascii_case(&s.address)));
        if !no.is_empty() {
            self.composer.signature_open = None;
        }
        self.addresses_answered(&account);
        self.change_addresses(account, yes, no);
    }

    fn change_addresses(&mut self, account: String, confirm: Vec<inbox_api::mail::OwnAddress>, drop: Vec<String>) {
        if self.submit(Command::ChangeAddresses { account: account.clone(), confirm, drop }, Pending::OwnAddress(account.clone())).is_none() {
            self.not_done(account, crate::words::OWN_ADDRESS_NOT_SAVED, Fault::Closed);
        }
    }

    /// On the step after adding, which stays until the answer is kept: one that can't be is said
    /// there, with everything as it was. The ones added are the answer; so is the last one let go.
    fn answer_the_step(&mut self, account: String, yes: Vec<inbox_api::mail::OwnAddress>, no: Vec<String>) {
        if self.accounts.own.saving.is_some() {
            return;
        }
        let said: Vec<String> = yes.iter().map(|o| &o.address).chain(&no).cloned().collect();
        let over = !yes.is_empty() || self.accounts.own.suggested.iter().all(|s| said.contains(&s.address));
        let sent = self.submit(Command::ChangeAddresses { account: account.clone(), confirm: yes, drop: no }, Pending::OwnAddress(account));
        self.accounts.own.saving = sent.map(|_| (said, over));
        self.accounts.own.failed = sent.is_none().then(|| not_saved(Fault::Closed));
        self.accounts.revision += 1;
    }

    /// The step's answer is kept (or not): whether it was the step's.
    fn step_answered(&mut self, account: &str, result: &Result<Answer, Fault>) -> bool {
        if self.accounts.asking.as_ref().is_none_or(|a| a.account != account) {
            return false;
        }
        let own = &mut self.accounts.own;
        let Some((said, over)) = own.saving.take() else { return false };
        self.accounts.revision += 1;
        match result {
            Err(f) => own.failed = Some(not_saved(*f)),
            Ok(_) => {
                own.suggested.retain(|s| !said.contains(&s.address));
                if over {
                    self.asked_addresses(true);
                }
            }
        }
        true
    }

    /// The step is over: answered or skipped (`answered`: it isn't asked again), or not in time.
    fn asked_addresses(&mut self, answered: bool) {
        let Some(asking) = self.accounts.asking.take() else { return };
        // A phone's question that waited comes up at once, not with the next thing that wakes the window.
        self.phone.make_way(false);
        if answered {
            self.addresses_answered(&asking.account);
        }
        self.added_shows(&asking.account);
    }

    /// Accounts that were never asked about (added before this could ask, or their server didn't say in
    /// time): their mail is looked at once it's here, again once all of it is, and again as the
    /// account's addresses change: they can be answered on another computer or in another window too.
    /// What it names is asked about in a note that stands until it's answered, one account at a time.
    fn addresses_tick(&mut self) {
        if let Some(asking) = &self.accounts.asking {
            // Not in time, or taken off again on another computer.
            let gone = self.mail.directory().ready && self.mail.directory().account(&asking.account).is_none();
            if gone || (!asking.shown && asking.since.elapsed() > self.accounts.allows(crate::accounts::ASK_GIVEN_UP)) {
                self.asked_addresses(false);
            }
            return;
        }
        if !self.mail.directory().ready || self.accounts.added.is_some() {
            return;
        }
        let asked = &self.accounts.asked;
        let revision = self.mail.directory().revision;
        let mut look = Vec::new();
        for a in self.mail.directory().accounts.iter().filter(|a| crate::compose::takes_addresses(a) && !asked.contains(&a.info.id)) {
            let whole = matches!(a.backfill, inbox_api::BackfillState::Complete);
            let ready = whole || (matches!(a.sync, inbox_api::SyncState::Idle) && a.last_synced_ms.is_some());
            let own: Vec<String> = a.identities.iter().map(|i| i.address.to_lowercase()).collect();
            let again = self.ask_looked.get(&a.info.id).is_none_or(|l| {
                (whole && !l.whole) || l.own != own || (self.accounts.found.contains_key(&a.info.id) && l.revision != revision && l.at.elapsed() > Looked::AGAIN)
            });
            if ready && again {
                look.push((a.info.id.clone(), Looked { whole, own, revision, at: Instant::now() }));
            }
        }
        for (id, looked) in look {
            self.ask_looked.insert(id.clone(), looked);
            let _asked = self.submit(Command::SuggestedAddresses { account: id.clone() }, Pending::LateAddresses(id));
        }
        if let Some(on) = &self.accounts.note {
            // Its account was removed.
            if self.mail.directory().account(on).is_none() {
                self.accounts.note = None;
                self.accounts.revision += 1;
            }
            return;
        }
        // It comes into a quiet window: no other notice up, and a while after the last one's answer
        // (no clock wakes it for that: the next thing to happen does).
        if (self.accounts.found.is_empty() && !self.no_aliases_seen) || !matches!(self.mail.notice(), Notice::None) || self.coach_due || !self.addresses_note_fits() || self.note_answered.is_some_and(|at| at.elapsed() < Duration::from_secs(60)) {
            return;
        }
        if std::mem::take(&mut self.no_aliases_seen) {
            // One line that goes by itself: there is nothing to answer.
            let now = self.mail.last_now();
            let fx = self.mail.compose_late_notice(NoticeKind::Info, crate::words::OWN_ADDRESSES_ICLOUD_NONE.to_owned(), None, UndoRef::None, crate::mail::NOTICE_SECS, now);
            return self.run(fx, None);
        }
        let next = self.mail.directory().accounts.iter().map(|a| &a.info.id).find(|id| self.accounts.found.contains_key(*id)).cloned();
        if next.is_some() {
            self.accounts.note = next;
            self.accounts.revision += 1;
        }
    }

    /// Whether the note about addresses has somewhere to stand: over the list alone, never over a mail
    /// being read or written, a sheet, another page, or beside another card at the foot.
    pub(crate) fn addresses_note_fits(&self) -> bool {
        let mail = &self.mail;
        *mail.overlay() == Overlay::None
            && !self.onboard.shown
            && self.onboard.dock_may()
            && self.coach.is_none()
            && !crate::shell::list_covered(self)
            && mail.finder().is_none()
            && mail.browse_place().is_none()
            && !mail.sender_overlay()
            && !crate::parts::signin::toast_visible(mail)
    }

    fn late_addresses(&mut self, account: String, found: &[inbox_api::mail::SuggestedAddress]) {
        if self.accounts.asked.contains(&account) {
            return;
        }
        self.accounts.revision += 1;
        let added = self.added_now.iter().position(|a| *a == account).map(|n| self.added_now.remove(n)).is_some();
        self.no_aliases_seen |= added && found.is_empty() && self.mail.directory().account(&account).is_some_and(crate::compose::is_icloud);
        if !found.is_empty() {
            self.accounts.found.insert(account, found.len());
        } else {
            self.nothing_to_ask(&account);
        }
    }

    /// Its mail names no address that isn't answered: here, or anywhere else.
    fn nothing_to_ask(&mut self, account: &str) {
        if self.ask_looked.get(account).is_some_and(|l| l.whole) {
            return self.addresses_answered(account);
        }
        self.accounts.found.remove(account);
        if self.accounts.note.as_deref() == Some(account) {
            self.accounts.note = None;
            self.accounts.revision += 1;
        }
    }

    /// An account removed, or added anew: nothing said of it counts any more, after a restart neither.
    fn forget_addresses(&mut self, account: &str) {
        self.ask_looked.remove(account);
        self.added_now.retain(|a| a != account);
        self.accounts.found.remove(account);
        if self.accounts.note.as_deref() == Some(account) {
            self.accounts.note = None;
            self.accounts.revision += 1;
        }
        if self.accounts.asked.iter().any(|a| a == account) {
            self.accounts.asked.retain(|a| a != account);
            self.save_panes();
        }
    }

    /// An account isn't asked about again by itself.
    fn addresses_answered(&mut self, account: &str) {
        self.added_now.retain(|a| a != account);
        self.accounts.found.remove(account);
        if self.accounts.note.as_deref() == Some(account) {
            self.accounts.note = None;
            self.note_answered = Some(Instant::now());
            self.accounts.revision += 1;
        }
        if !self.accounts.asked.iter().any(|a| a == account) {
            self.accounts.asked.push(account.to_owned());
            self.save_panes();
        }
    }

    /// The form is done with: its sheet closes (the password with it), the keys to the mail.
    fn add_over(&mut self) {
        self.accounts.form = crate::accounts::Form { kind: self.accounts.form.kind, ..Default::default() };
        self.close_form();
        self.focus_list_after_add();
        self.accounts.revision += 1;
    }

    /// The add account form's first field has the keys, so an address typed at once lands:
    /// Email for IMAP (the name is in its server settings), the name for Google (2W6).
    /// Continue from the address: what its mail is decides the next step (Google's browser, a
    /// password, or a sentence when it's mail the app can't add yet).
    /// Add Account (IMAP): the engine connects and signs in, keeping what it found
    /// (PrepareImap); once that's back the account is added from it (AddPrepared). Cancel while
    /// it checks lets it go (DiscardPrepared), and nothing is saved.
    fn prepare_imap(&mut self) {
        if self.accounts.form.busy() {
            return;
        }
        self.accounts.known_at_add = self.mail.directory().accounts.iter().map(|a| a.info.id.clone()).collect();
        match self.accounts.form.input(self.profile.fixture && self.trying.is_none(), self.fixture_ca()) {
            Err((field, why)) => {
                self.accounts.form.status = Status::Incomplete(field, why);
                if matches!(field, Field::Server | Field::Port | Field::Username | Field::OutServer | Field::OutPort) {
                    self.accounts.form.show_server = true;
                }
            }
            Ok(connection) => {
                let here = self.mail.directory().accounts.clone();
                self.gone_before_added(&here, &connection);
                let identity = self.accounts.form.identity();
                match self.submit(Command::PrepareImap { connection, identity }, Pending::Prepare) {
                    Some(id) => {
                        self.accounts.form.request = Some(id);
                        self.accounts.form.status = Status::Testing;
                    }
                    None => self.accounts.form.status = Status::Failed(Fault::Full),
                }
            }
        }
    }

    /// An account removed a moment ago and added again is gone first, or it would be here already.
    fn gone_before_added(&mut self, here: &[inbox_api::Account], connection: &inbox_api::ImapInput) {
        let held = self.accounts.held_remove.as_ref().map(|(id, _)| id);
        if here.iter().any(|a| Some(&a.info.id) == held && crate::accounts::is_that(a, connection)) {
            self.remove_held();
        }
    }

    /// How many emails that wait to be sent would go with an account: another one keeps them as drafts.
    fn unsent_with(&self, account: &str) -> usize {
        if self.other_account(account).is_none() { self.composer.outbox.unsent_of(account) } else { 0 }
    }

    /// Subjects of emails in doubt that would go with an account when no other account can keep them.
    fn unsure_with(&self, account: &str) -> Vec<String> {
        if self.other_account(account).is_none() { self.composer.outbox.unsure_of(account) } else { Vec::new() }
    }

    /// The removal that waits for its Undo happens now.
    fn remove_held(&mut self) {
        let Some((account, _)) = self.accounts.held_remove.take() else { return };
        self.mail.removal_over();
        // (The mail may have moved to another Mac meanwhile: nothing is taken back for a removal that is refused.)
        if !self.may_remove() {
            return self.not_done(account, crate::words::NOT_REMOVED, only_there());
        }
        // (Nor for one that can't take back everything: the email would go, called unsent.)
        if self.composer.outbox.being_handed_over(&account) {
            return self.not_done(account, crate::words::NOT_REMOVED, Fault::Full);
        }
        // Flush any uncollected keystrokes on an open elsewhere draft of this account so detach
        // captures them before `take_sending` removes the draft from `outbox.drafts`.
        if self
            .composer
            .draft
            .as_ref()
            .is_some_and(|d| d.account == account && self.composer.outbox.sending_elsewhere(&d.id).is_some())
        {
            self.composer.save_now();
        }
        // What it hadn't sent is taken back first: never sent by an account that comes back. The engine
        // says of each it has whether that was in time: this window may be behind.
        let (sending, left) = self.composer.outbox.take_sending(&account, crate::compose::now_ms());
        (self.unsent, self.unsure_left, self.may_have_left, self.asked_back, self.answer_unsent) =
            (Vec::new(), Vec::new(), left, 0, false);
        self.taken_back_twins.clear();
        self.accounts.removing.push(account.clone());
        // Separate in-doubt sends (`NotFound`, `Unclear`, `Maybe`: never UndoSend'd, kept as drafts
        // with `went: true` if removed, left to ListOutgoing if removal fails), then what the engine
        // has to take back, then what only the window has (including detached elsewhere drafts).
        let (doubt, rest): (Vec<_>, Vec<_>) = sending.into_iter().partition(|s| s.in_doubt);
        for s in doubt {
            if s.answer {
                self.may_have_left.push(s.draft);
            } else {
                self.unsure_left.push(s.draft);
            }
        }
        let (asks, here): (Vec<_>, Vec<_>) = rest.into_iter().partition(|s| s.op.is_some());
        self.unsent.extend(here.into_iter().map(|s| crate::compose::Draft {
            went: s.draft.went || s.may_have_begun,
            ..s.draft
        }));
        let mut asked = true;
        for s in asks {
            let Some(op) = s.op else { continue };
            let back = if s.answer { Command::DiscardHeldSend(op) } else { Command::UndoSend(op) };
            let draft = s.draft;
            if asked && self.submit(back, Pending::TakenBack(Box::new(draft.clone()))).is_some() {
                self.asked_back += 1;
            } else {
                asked = false;
                if draft.pending() {
                    self.unsent.push(crate::compose::Draft { went: true, ..draft });
                }
            }
        }
        if !asked || self.submit(Command::Remove(account.clone()), Pending::Remove(account.clone())).is_none() {
            if self.asked_back == 0 {
                self.not_removed(account, Fault::Closed);
            } else {
                self.not_begun = Some((account, Fault::Closed));
            }
        }
        self.accounts.revision += 1;
    }

    /// The account the form signs in again.
    fn reauth_account(&self) -> Option<&inbox_api::Account> {
        self.mail.directory().account(self.accounts.form.reauth_id.as_ref()?)
    }

    /// An IMAP account's new password: the engine signs in with it, and keeps it if that worked.
    fn set_password(&mut self) {
        let f = &mut self.accounts.form;
        if f.busy() {
            return;
        }
        let Some(found) = self.reauth_account() else { return };
        let account = found.info.id.clone();
        // Gmail's or Workspace's (an app password, shown in groups of four): its sixteen letters.
        let google = found.server.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("imap.gmail.com"));
        let f = &mut self.accounts.form;
        let password = crate::accounts::password_letters(google, &f.password.text);
        if password.is_empty() {
            f.status = Status::Incomplete(Field::Password, crate::accounts::NO_PASSWORD);
            f.password.focused = true;
            self.accounts.revision += 1;
            return;
        }
        // The sheet's title says which was asked for.
        let outgoing = Some(f.outgoing);
        match self.submit(Command::SetImapPassword { account, password, outgoing }, Pending::Password) {
            Some(id) => {
                self.accounts.form.request = Some(id);
                self.accounts.form.status = Status::Testing;
            }
            None => self.accounts.form.status = Status::Failed(Fault::Full),
        }
        self.accounts.revision += 1;
    }

    /// The engine's answer to Continue (or the lookup as it was typed): the step it leads to.
    fn discovered(&mut self, d: inbox_api::Discovery) {
        if d.reason == Some("invalidAddress") {
            self.accounts.form.status = Status::Incomplete(Field::Address, crate::words::NOT_AN_ADDRESS);
            self.accounts.revision += 1;
            return;
        }
        // Offline, with nothing known about it: Continue tries again (its servers can be
        // filled in by hand too).
        if d.reason == Some("offline") && d.provider == inbox_api::ProviderKind::Unknown {
            let f = &mut self.accounts.form;
            f.discovery = Some(crate::accounts::from_engine(d));
            f.status = Status::Failed(Fault::Offline);
            f.address.focused = true;
            self.accounts.revision += 1;
            return;
        }
        self.apply_discovery(crate::accounts::from_engine(d));
    }

    /// The address changed: what was known of another address goes, a provider's own domain is
    /// looked up at once (no network: the engine knows it), any other once the typing pauses.
    /// The sheet follows a frame later (magic_tick), so its change animates and the typing doesn't.
    fn retarget(&mut self, tx: &mut Tx) {
        let f = &mut self.accounts.form;
        if f.step != crate::accounts::Step::Address || f.reauth.is_some() || f.modify.is_some() {
            return;
        }
        let address = f.address.text.trim().to_ascii_lowercase();
        if f.peeked.as_ref().is_some_and(|p| p.address != address) {
            f.peeked = None;
        }
        if f.lookup.as_ref().is_some_and(|l| l.address != address) {
            f.lookup = None;
        }
        if crate::accounts::looks_complete(&address) && f.peeked.is_none() && f.lookup.is_none() {
            let known = inbox_api::providers::of_address(&address).is_some();
            let due = tx.clock() + if known { 0.0 } else { crate::accounts::LOOKUP_PAUSE };
            f.lookup = Some(crate::accounts::Lookup { address, due, request: None, held: false, said: false });
            tx.wake_at(due);
        }
        tx.wake_after(Duration::ZERO);
    }

    /// Each frame: the coach starts once the first account's mail is listed with nothing over the
    /// list, and goes once its closing line has stayed its time.
    fn coach_tick(&mut self, now: f64, tx: &mut Tx) {
        // After the first run's hand-off has landed (onboard::Onboard::coach_may).
        if self.coach_due && self.coach.is_none() && *self.mail.overlay() == Overlay::None && self.mail.directory().own() && !self.mail.list().is_empty() && self.onboard.coach_may(now) {
            self.coach_due = false;
            self.coach = Some(crate::coach::Coach::new());
            // A test profile can say which app opens email links (headless runs don't ask the system).
            if let Some(app) = inbox_api::lab_var!("INBOX_TEST_MAIL_LINKS").ok().filter(|_| self.profile.fixture) {
                crate::native::sample_mail_links(self, inbox_mac::MailLinks::Other(app));
            }
            // A change no input caused: the frame redraws for it (poll reports the revision).
            self.accounts.revision += 1;
            tx.animated();
        }
        // Whether there's an iPhone already is known by the time it could be offered.
        if self.coach.is_some() {
            self.phone.look();
        }
        // A finished lesson's moment is up: the next one (or the closing line).
        if let Some(c) = self.coach.as_mut() {
            if c.tick(now) {
                if c.finished() {
                    tx.wake_after(Duration::from_secs_f64(crate::coach::END_SECS));
                }
                self.accounts.revision += 1;
                tx.animated();
            } else if let Some(at) = c.done_at {
                tx.wake_after(Duration::from_secs_f64((at + crate::coach::HOLD_SECS - now).max(0.0)));
            }
        }
        // The closing line's time runs only while it can be seen: ⌘K, its last lesson, opens the
        // command menu over it, so its time starts on the first frame after the menu goes, however
        // long it stayed.
        let hidden = *self.mail.overlay() != Overlay::None;
        if let Some(c) = self.coach.as_mut().filter(|c| c.finished()) {
            if hidden {
                c.ended_at = None;
            } else if c.ended_at.is_none() {
                c.ended_at = Some(now);
                tx.wake_after(Duration::from_secs_f64(crate::coach::END_SECS));
            } else if let Some(at) = c.ended_at.filter(|_| !c.over(now)) {
                tx.wake_after(Duration::from_secs_f64((at + crate::coach::END_SECS - now).max(0.0)));
            }
        }
        // After the closing line, once: email links can open in Crypt, where another app opens
        // them now (Settings › General keeps the same choice).
        if self.coach.as_ref().is_some_and(|c| c.over(now) && c.offering.is_none()) {
            let first = if self.links_elsewhere() { Some(crate::coach::Offer::Links) } else { self.phone_offer() };
            self.coach_offer(first, tx);
        }
    }

    /// The iPhone, where one can be connected and none is yet.
    fn phone_offer(&self) -> Option<crate::coach::Offer> {
        (cfg!(not(target_arch = "wasm32")) && self.phone.available && self.phone.known() && self.phone.now.phones.iter().all(|p| p.here)).then_some(crate::coach::Offer::Phone)
    }

    /// The bar's next offer; none left, and it goes for good.
    fn coach_offer(&mut self, offer: Option<crate::coach::Offer>, tx: &mut Tx) {
        let Some(c) = self.coach.as_mut().filter(|_| offer.is_some()) else { return self.coach_skip(tx) };
        c.offering = offer;
        self.accounts.revision += 1;
        tx.animated();
    }

    /// The offer is answered: the next one, if there is one.
    pub(crate) fn coach_next(&mut self, tx: &mut Tx) {
        let next = match self.coach.as_ref().and_then(|c| c.offering) {
            Some(crate::coach::Offer::Links) => self.phone_offer(),
            _ => None,
        };
        self.coach_offer(next, tx);
    }

    /// The offer of the iPhone taken: its page.
    pub(crate) fn coach_use_phone(&mut self, tx: &mut Tx) {
        self.coach_skip(tx);
        self.send(Event::OpenSettingsAt("settings-phone"), tx);
    }

    /// Where the person is, for the coach: writing (a reply or a new message), reading a
    /// conversation, or in the list.
    pub(crate) fn coach_place(&self) -> crate::coach::Place {
        use crate::coach::Place;
        if *self.mail.reply() != crate::mail::Reply::Closed {
            Place::Writing
        } else if self.mail.open_key().is_some() {
            Place::Reader
        } else {
            Place::List
        }
    }

    /// Another app opens email links on this Mac (as the system last said).
    fn links_elsewhere(&self) -> bool {
        matches!(crate::native::mac_state(self).mail_links, inbox_mac::MailLinks::Other(_))
    }

    /// The coach's last card: email links open in Crypt (the system asks the person to confirm).
    pub(crate) fn coach_use_crypt(&mut self, tx: &mut Tx) {
        crate::native::mac_change(self, crate::native::MacChange::UseForMailLinks, tx);
        self.coach_next(tx);
    }

    /// Skip on the coach's bar: gone, and not shown again.
    pub(crate) fn coach_skip(&mut self, tx: &mut Tx) {
        self.coach = None;
        self.coach_due = false;
        self.coached = true;
        self.save_panes();
        self.accounts.revision += 1;
        tx.animated();
    }

    /// Each frame: a lookup that's due is sent, one that runs a while is said, the sheet becomes
    /// the provider's the address is (or no one's), and a new account's logo leaves its name.
    /// What changes here animates (its own frame, after the typing that caused it).
    fn magic_tick(&mut self, now: f64, tx: &mut Tx) {
        if let Some(first) = self.ask_focus.take() {
            tx.focus_when_shown(first, false);
        }
        // Nothing else may happen in an idle window until an account just added is waited for no longer.
        if let Some(a) = self.accounts.asking.as_ref().filter(|a| !a.shown) {
            tx.wake_after(self.accounts.allows(crate::accounts::ASK_GIVEN_UP).saturating_sub(a.since.elapsed()) + Duration::from_millis(20));
        } else if let Some(a) = self.accounts.added.as_ref().filter(|a| !a.shown) {
            let waited = a.since.elapsed();
            let sends = self.accounts.allows(crate::accounts::SENDS_WITHIN);
            let until = if waited < sends { sends } else { self.accounts.allows(crate::accounts::LISTED_WITHIN) };
            tx.wake_after(until.saturating_sub(waited) + Duration::from_millis(20));
        }
        let due = self.accounts.form.lookup.as_ref().filter(|l| l.request.is_none() && !l.held).map(|l| (l.address.clone(), l.due));
        if let Some((address, at)) = due {
            if now >= at && self.accounts.form.slips(&address) {
                if let Some(l) = self.accounts.form.lookup.as_mut() {
                    l.held = true;
                }
                self.accounts.animate = true;
                self.accounts.revision += 1;
            } else if now >= at {
                let sent = self.submit(Command::DiscoverAccount { address }, Pending::Peek);
                let f = &mut self.accounts.form;
                match sent {
                    Some(id) => {
                        if let Some(l) = f.lookup.as_mut() {
                            l.request = Some(id);
                            l.due = now;
                        }
                        tx.wake_at(now + crate::accounts::LOOKUP_SAID);
                    }
                    None => f.lookup = None,
                }
            } else {
                tx.wake_at(at);
            }
        }
        if let Some(l) = self.accounts.form.lookup.as_mut().filter(|l| l.request.is_some() && !l.said) {
            if now >= l.due + crate::accounts::LOOKUP_SAID {
                l.said = true;
                self.accounts.animate = true;
                self.accounts.revision += 1;
            } else {
                tx.wake_at(l.due + crate::accounts::LOOKUP_SAID);
            }
        }
        // Form::target: the provider shown stays while the domain is edited, until another (or
        // none) is recognised or no "@" is left.
        let target = self.accounts.form.target();
        if target != self.accounts.form.look {
            self.accounts.form.look = target;
            self.accounts.animate = true;
            self.accounts.revision += 1;
        }
        // Back on Settings (it was added from there): its row brought into view, where the logo lands.
        if let Some(a) = self.accounts.arrived.as_mut().filter(|a| !a.placed) {
            a.placed = true;
            if *self.mail.overlay() == Overlay::Settings {
                // At once, in the frame the logo sets off, so it lands where it's seen.
                tx.scroll_center_in_instant("settings-scroll", format!("account-row-{}", a.account));
            }
        }
        if let Some(a) = &self.accounts.arrived {
            let left = crate::accounts::ARRIVED_SECS - a.since.elapsed().as_secs_f64();
            if left <= 0.0 {
                self.accounts.arrived = None;
                self.accounts.animate = true;
                self.accounts.revision += 1;
            } else {
                tx.wake_after(Duration::from_secs_f64(left));
            }
        }
        if std::mem::take(&mut self.accounts.animate) {
            tx.animated();
            // The sheet's tint on the reveal's spring, with the logo (the sheet's own spring for
            // its colours is a quick 0.15 s, for Settings and Add account trading places).
            tx.color_motion(crate::parts::reveal::REVEAL);
        }
    }

    fn continue_from_address(&mut self) {
        let f = &mut self.accounts.form;
        if f.busy() {
            return;
        }
        // The provider is shown, and it's this address's (not one held while the domain is
        // edited): its sign-in opens with its step (Continue with Google, once).
        f.go_on = f.look.is_some() && f.recognised().is_some_and(|r| r == f.look);
        let address = f.address.text.trim().to_owned();
        // Already here (5W3: adding it again ended in "Google sign-in isn't set up correctly"):
        // go to it and say so, rather than sign in to it twice.
        // (Not one that is being removed: it is gone before this one is added.)
        let leaving = |id: &String| self.accounts.held_remove.as_ref().is_some_and(|(held, _)| held == id) || self.accounts.removing.contains(id);
        let existing = self.mail.directory().accounts.iter().find(|a| a.info.kind != "synthetic" && !leaving(&a.info.id) && a.info.address.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(&address))).map(|a| a.info.id.clone());
        if let Some(id) = existing {
            let inbox = self.mail.directory().inbox_of(&id).map(|b| inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(b.id.clone())));
            // The app's clock (not 0: the notice would be gone on the next tick), and straight to
            // the mail, not back to Settings if the steps came from there.
            let now = self.mail.last_now();
            self.mail.close_overlays();
            let mut fx = Vec::new();
            if let Some(scope) = inbox {
                fx.extend(self.mail.step(Event::SetScope(scope), now));
            }
            fx.extend(self.mail.compose_own_notice(NoticeKind::Info, format!("{address} is already in Aplos Mail."), None, UndoRef::None, crate::mail::NOTICE_SECS, now));
            self.accounts.form.address.text.clear();
            self.run(fx, None);
            return;
        }
        let f = &mut self.accounts.form;
        if let Some(why) = crate::accounts::address_problem(&address) {
            f.status = Status::Incomplete(Field::Address, why);
            return;
        }
        if f.ask_typo() {
            f.status = Status::Editing;
            self.accounts.revision += 1;
            return;
        }
        // Looked up already as it was typed: on at once.
        let lower = address.to_ascii_lowercase();
        if let Some(p) = self.accounts.form.peeked.clone().filter(|p| p.address == lower) {
            self.accounts.fits = p.fits;
            self.discovered(p.answer);
            return;
        }
        // Being looked up: Continue waits for that answer, not a second one.
        let f = &mut self.accounts.form;
        if let Some(id) = f.lookup.as_ref().filter(|l| l.address == lower).and_then(|l| l.request) {
            f.request = Some(id);
            f.status = Status::Looking;
            self.accounts.revision += 1;
            return;
        }
        f.lookup = None;
        // The engine says what it is (round 5's Discover: known providers, autoconfig, MX, SRV;
        // within two seconds, offline at once).
        match self.submit(Command::DiscoverAccount { address }, Pending::Discover) {
            Some(id) => {
                let f = &mut self.accounts.form;
                f.request = Some(id);
                f.status = Status::Looking;
            }
            None => self.accounts.form.status = Status::Failed(Fault::Full),
        }
        self.accounts.revision += 1;
    }

    /// The engine's answer to Continue: the easiest way that works for the address, filled in.
    fn apply_discovery(&mut self, mut d: crate::accounts::Discovery) {
        use crate::accounts::{Kind, Provider, Step};
        // Google: an app password, unless Google's own sign-in is switched on for new accounts
        // (inbox_api::google_sign_in_offered); then the client this build carries, else the
        // person's own that fits this address (one an account at its domain uses, else the
        // newest); with none, an app password.
        self.load_clients();
        let service_fit = self.accounts.fits.as_ref().and_then(|f| f.first().cloned());
        let fit = if self.engine.as_ref().is_some_and(Mailer::remote_sign_in) {
            service_fit
        } else {
            self.accounts.clients.by_id(crate::clients::BUILT_IN).map(|c| c.id.clone()).or(service_fit).or_else(|| self.accounts.clients.legacy_config().map(|_| crate::clients::LEGACY.to_owned()))
        };
        if matches!(d.provider, Provider::Microsoft)
            && let Some(app) = crate::microsoft::built_in_for(self.accounts.form.address.text.trim())
        {
            self.accounts.ms_app = Some(app);
        }
        if let Some(gmail) = d.by_password.as_deref_mut() {
            crate::accounts::stand_in_gmail(gmail, self.profile.fixture);
        }
        crate::accounts::stand_in_imap(&mut d, self.profile.fixture);
        let have_app = self.accounts.ms_app.is_some();
        let f = &mut self.accounts.form;
        f.status = Status::Editing;
        // "Other ways to connect" from the address step: its step opens with them shown, and the
        // browser stays shut (go_on is taken below).
        let ways = std::mem::take(&mut f.ways_first);
        f.ways_open = ways;
        if ways {
            f.go_on = false;
        }
        f.address.focused = false;
        let provider = d.provider.clone();
        let by_password = d.by_password.is_some();
        let no_imap = d.no_imap;
        f.discovery = Some(d);
        match provider {
            // No IMAP at all: the address step says what the provider's way is, with no password step.
            _ if no_imap => f.address.focused = true,
            Provider::Google if (fit.is_none() || !inbox_api::google_sign_in_offered()) && by_password => f.use_password(),
            Provider::Google => {
                f.kind = Kind::Google;
                f.step = if fit.is_some() { Step::Google } else { Step::Client };
                f.client = fit;
            }
            // A personal address goes straight to the browser when Inbox ships its own
            // registration for them (the engine's microsoft_built_in()); else the person's own.
            Provider::Microsoft => {
                f.kind = Kind::Microsoft;
                f.step = if have_app { Step::Google } else { Step::Client };
            }
            Provider::Imap { .. } => f.use_password(),
        }
        let step = f.step;
        self.accounts.revision += 1;
        // The keys go to the sign-in's button (the field that had them is gone), not to the
        // window's Settings: the address, Return, Return signs in (6R1). Without a client, to its
        // ID, unless the ways are open: then nothing new takes them.
        match step {
            Step::Google => self.run(vec![crate::mail::Effect::FocusKey("sign-in".to_owned())], None),
            Step::Client if !ways => {
                let own = self.accounts.form.kind == crate::accounts::Kind::Microsoft && crate::microsoft::built_in_for(self.accounts.form.address.text.trim()).is_none();
                self.run(vec![crate::mail::Effect::FocusKey(if own { "own-microsoft" } else { "account-field-client-id" }.to_owned())], None)
            }
            _ => {}
        }
        self.check_google();
        // "Continue with Google" (or Microsoft) was pressed with the provider shown: its sign-in
        // opens now, not after a second press of the same words.
        let ready = self.accounts.google_ready || self.accounts.form.kind == Kind::Microsoft;
        if std::mem::take(&mut self.accounts.form.go_on) && step == Step::Google && ready {
            self.sign_in();
        }
    }

    fn focus_form(&mut self) {
        let f = &mut self.accounts.form;
        if (f.reauth.is_some() && f.kind != crate::accounts::Kind::Imap) || f.modify.is_some() {
            return;
        }
        // The address first; on the password step, the password.
        match f.step {
            crate::accounts::Step::Password => f.password.focused = true,
            crate::accounts::Step::Client => f.client_id.focused = true,
            _ => f.address.focused = true,
        }
    }

    /// The open draft's signature follows its From (`Composer::swap_signature`).
    fn match_signature(&mut self) {
        let Some(d) = self.composer.draft.as_ref() else { return };
        let from = if d.fields.from.is_empty() { self.mail.directory().account(&d.account).and_then(|a| a.info.address.clone()).unwrap_or_default() } else { d.fields.from.clone() };
        let block = self.mail.settings().signature(&from).map(inbox_core::Signature::block).unwrap_or_default();
        self.composer.swap_signature(&block);
    }

    /// A server that put another address on what was just sent: said once for each time. What was so
    /// before this start is on the account's page.
    fn tell_rewritten(&mut self, now: f64) {
        for (account, address, at) in crate::compose::rewritten(self.mail.directory()) {
            let new = self.rewritten_said.get(&(account.clone(), address.clone())).is_none_or(|said| at > *said);
            self.rewritten_said.insert((account, address.clone()), at);
            if new && at > self.began_ms {
                let fx = self.mail.compose_late_notice(NoticeKind::Failed, crate::words::from_rewritten(&address), None, UndoRef::None, crate::mail::NOTICE_SECS * 2.0, now);
                self.run(fx, None);
            }
        }
    }
    /// Asks which addresses in an IMAP account's own mail may be the person's too.
    fn ask_own_addresses(&mut self, account: String) {
        if !self.mail.directory().account(&account).is_some_and(crate::compose::takes_addresses) {
            return;
        }
        self.accounts.own.account.clone_from(&account);
        let _asked = self.submit(Command::SuggestedAddresses { account: account.clone() }, Pending::SuggestedAddresses(account));
    }

    /// Settings' signature fields, one per send-as address, filled from the settings as the
    /// sheet opens (what's typed then saves as it goes).
    fn fill_signatures(&mut self) {
        self.load_clients();
        // Gmail's own signature for an address (its send-as setting, as plain text) is offered
        // once, as the starting text of an empty one; emptied after that, it stays empty.
        let offers: Vec<(String, String)> = self
            .mail
            .directory()
            .accounts
            .iter()
            .flat_map(|a| a.identities.iter())
            .filter(|i| !i.signature.trim().is_empty() && !self.mail.settings().signatures.contains_key(&i.address.to_lowercase()))
            .map(|i| (i.address.clone(), i.signature.trim_end().to_owned()))
            .collect();
        for (address, text) in offers {
            let fx = self.mail.step(Event::SetSignature(address, inbox_core::Signature { text, gmail_offered: true }), 0.0);
            self.run(fx, None);
        }
        let settings = self.mail.settings().clone();
        let mut fields = std::collections::BTreeMap::new();
        for (_, address, _) in crate::compose::identities(self.mail.directory(), None) {
            let key = address.to_lowercase();
            let text = settings.signatures.get(&key).map(|s| s.text.clone()).unwrap_or_default();
            fields.insert(key, TextEdit::new(text));
        }
        self.composer.signatures = fields;
        self.composer.revision += 1;
        // Their order is by use: how much of each account's Sent is from each address.
        let own: Vec<String> = self.mail.directory().accounts.iter().filter(|a| a.info.kind != "synthetic").map(|a| a.info.id.clone()).collect();
        self.composer.outbox.ask_sent_counts(own.into_iter());
    }

    /// Settings › AI: how it stands, asked as the sheet opens.
    fn ask_opencode(&mut self) {
        let _sent = self.submit(Command::OpenCodeStatus, Pending::OpenCodeStatus);
    }

    /// Settings asked to show `key`: Advanced opened for what lives there; the addresses an account
    /// sends from shown on that account's page (the one most sent from). The key to scroll to.
    fn reveal_in_settings(&mut self, key: String) -> String {
        if *self.mail.overlay() != Overlay::Settings {
            return key;
        }
        self.settings_search = TextEdit::new("");
        self.settings_section = crate::parts::settings::section_for_key(&key);
        if self.settings_section.is_ai() {
            self.enter_ai_settings();
        }
        self.remote.leave();
        self.phone.leave();
        let wake = self.wake_up();
        self.servers.leave(&self.profile.path, &wake);
        if key == "signatures" {
            let dir = self.mail.directory();
            let used = |a: &inbox_api::Account| a.identities.iter().map(|x| self.composer.outbox.sent_counts.get(&x.address.to_lowercase()).copied().unwrap_or(0)).sum::<usize>();
            // The most sent from; on a tie, the first in the list.
            let pick = dir.accounts.iter().filter(|a| a.info.kind != "synthetic" && !a.identities.is_empty()).rev().max_by_key(|a| used(a)).map(|a| a.info.id.clone());
            if let Some(id) = pick {
                self.accounts.own = crate::accounts::OwnAddresses::default();
                self.ask_own_addresses(id.clone());
                self.accounts.detail = Some(id);
                self.accounts.revision += 1;
            }
        } else if self.accounts.detail.take().is_some() {
            self.accounts.confirm = None;
            self.accounts.renaming = None;
            self.accounts.revision += 1;
        }
        key
    }

    fn overlay_moved(&mut self, before: &Overlay) {
        let form = |o: &Overlay| matches!(o, Overlay::AddAccount { .. });
        let now = self.mail.overlay().clone();
        // Settings opened over the first run's question (the menu, a link): no answer to it, and the
        // account's page there has the list now. The note asks later.
        if now == Overlay::Settings && self.onboard.on_its_pages() && self.accounts.asking.is_some() {
            self.asked_addresses(false);
        }
        if now != Overlay::Settings && *before == Overlay::Settings {
            // What was picked there may be another model for OpenCode.
            self.ask_opencode();
        }
        if now == Overlay::Settings && *before != Overlay::Settings {
            self.fill_signatures();
            self.ask_opencode();
            self.mail.rules_mut().want_list(inbox_core::time::now_ms());
            // The first page says who sorts the mail, and how many rules there are.
            self.enter_ai_settings();
        } else if *before == Overlay::Settings && now != Overlay::Settings {
            self.mail.ai.fault = None;
        }
        if form(&now) && !form(before) {
            self.check_google();
            self.accounts.first = !self.mail.directory().own();
            // Adding starts at the address (signing in again and allowing changes have their own
            // one-button sheet).
            // Busy (a check on its way): the step it was on stays (review 10: an IMAP check
            // reopened on Google's step).
            if self.accounts.form.reauth.is_some() && self.accounts.form.kind == crate::accounts::Kind::Imap {
                self.accounts.form.step = crate::accounts::Step::Password;
            } else if self.accounts.form.reauth.is_some() || self.accounts.form.modify.is_some() {
                self.accounts.form.step = crate::accounts::Step::Google;
            } else if !self.accounts.form.busy() {
                let f = &mut self.accounts.form;
                f.step = crate::accounts::Step::Address;
                (f.app_page_opened, f.ways_first, f.ms_own) = (false, false, false);
            }
            self.focus_form();
            self.accounts.revision += 1;
        } else if form(before) && !form(&now) {
            self.accounts.allowing = None;
            // Closed on the step after adding: that's a Skip; before it came, it's asked later.
            // Either way the new account shows, and the form is done with.
            if let Some(asking) = &self.accounts.asking {
                self.asked_addresses(asking.shown);
            }
            self.cancel_sign_in();
            if let Some(engine) = self.engine.as_mut() { engine.sign_in_here(false); }
            // Closed: the first run's sheet doesn't open by itself again (saved after the sign-in
            // is called off, so no waiting address is kept, 7N5).
            if !self.welcomed {
                self.welcomed = true;
                self.save_panes();
            }
            // A password asked for again: none of it is the next add's.
            if self.accounts.form.reauth.is_some() && self.accounts.form.kind == crate::accounts::Kind::Imap {
                self.accounts.form = crate::accounts::Form::default();
            }
            self.accounts.form.reauth = None;
            self.accounts.form.reauth_id = None;
            self.accounts.form.reauth_address = None;
            self.accounts.form.modify = None;
            self.accounts.form.forget_password();
            if !self.accounts.form.busy() {
                self.accounts.form.status = Status::Editing;
            }
            self.accounts.revision += 1;
        }
        if now != Overlay::Settings {
            self.remote.leave();
        self.phone.leave();
            self.agents.leave();
            if *before == Overlay::Settings {
                self.agents.settings_closed();
            }
            let wake = self.wake_up();
            self.servers.leave(&self.profile.path, &wake);
            self.accounts.confirm = None;
            // Settings opens on its list again, Advanced closed. Keep section only when opening
            // the from-Settings AddAccount or Rule sheet so returning lands on the same section.
            if *before == Overlay::Settings {
                self.accounts.detail = None;
                self.accounts.not_done = None;
                self.accounts.removed_note = None;
                if !matches!(now, Overlay::AddAccount { from_settings: true } | Overlay::Rule { from_settings: true }) {
                    self.settings_search = TextEdit::new("");
                    self.settings_section = crate::parts::settings::Section::default();
                    crate::parts::settings::settings_closed();
                }
            }
        }
        // Settings closing with a snippet or signature open: that is closed too, and an empty snippet goes.
        if *before == Overlay::Settings && now != Overlay::Settings {
            self.lists_closed();
        }
        // Any modal/sheet closing back to Overlay::None (via Esc, ×, or click-outside): blur
        // overlay TextEdits (including Settings › AI fields) and return keyboard focus to the
        // active list or reader so J/K/E/V/1–4 work immediately without clicking the window.
        if *before != Overlay::None && now == Overlay::None {
            self.blur_overlay_fields();
            if self.composer.draft.is_none()
                && *self.mail.reply() == crate::mail::Reply::Closed
                && self.mail.thread_find().is_none()
                && !self.find.focused
                && !self.unified_search.focused
                && !self.unified_chat.focused
                && self.wanted_field().is_none()
            {
                self.restore_main_focus(None);
            }
        }
    }

    /// Clears `.focused` on every overlay TextEdit (Settings › AI, Settings search, Command
    /// palette) so closing an overlay via `×` or `Esc` never leaves a stale text-focus trap.
    fn blur_overlay_fields(&mut self) {
        self.settings_search.focused = false;
        self.query.focused = false;
        self.mail.ai_key_input.focused = false;
        self.mail.ai_base_url_input.focused = false;
        self.mail.ai_custom_triage_model.focused = false;
        self.mail.ai_custom_chat_model.focused = false;
        self.mail.ai_personal_context.focused = false;
        if matches!(self.asked, Some((Wanted::Query | Wanted::Form(_) | Wanted::Rename, _))) {
            self.asked = None;
        }
    }

    /// Active primary mail pane focus target (Reader when reading a thread without composer, else
    /// List / search results / attachment browser).
    fn main_focus_target(&self) -> FocusTarget {
        if matches!(self.mail.selection(), crate::mail::Selection::Reading { .. })
            && !self.mail.composing_new()
            && self.composer.draft.is_none()
        {
            FocusTarget::Reader
        } else {
            FocusTarget::List
        }
    }

    /// Restores keyboard focus cleanly to the active list or reader (immediately when `tx` is
    /// available, or deferred to the next poll when invoked from `send_quiet` / `App::step`).
    fn restore_main_focus(&mut self, tx: Option<&mut Tx>) {
        let target = self.main_focus_target();
        self.run(vec![Effect::Focus(target)], tx);
    }

    /// Steps the mail outside a handler (scenes, before the first frame).
    pub fn step(&mut self, event: Event) {
        let before = self.mail.overlay().clone();
        let now = self.mail.last_now();
        let fx = self.mail.step(event, now);
        self.run(fx, None);
        self.overlay_moved(&before);
        self.pump();
        if self.headless && !self.realtime {
            self.settle(Duration::from_secs(5));
        }
        self.rest_cursor();
        self.sync_notice();
    }

    /// The engine has a Google sign-in page for the form's sign-in: the browser opens it, and
    /// the form waits for the browser to hand the result back, or for the person to paste it
    /// where the browser can't. A fixture profile never opens a browser: with
    /// INBOX_FIXTURE_BROWSER it leaves the page in that folder for a test's stand-in browser.
    fn authorization(&mut self, a: Authorization, tx: Option<&mut Tx>) {
        if self.accounts.form.request != Some(a.request) || !self.accounts.form.signing_in() { return; }
        #[cfg(not(target_arch = "wasm32"))]
        let listening = {
            self.callback = self.engine.as_ref().is_some_and(Mailer::remote_sign_in)
                .then(|| crate::accounts::Callback::start(a.request, &a.url, self.wake_up())).flatten();
            self.callback.is_some()
        };
        #[cfg(target_arch = "wasm32")]
        let listening = false;
        let form = &mut self.accounts.form;
        form.status = match a.mode {
            _ if listening => Status::Browser,
            _ if crate::accounts::paste_sign_in() => Status::Paste,
            CompletionMode::Loopback => Status::Browser,
            CompletionMode::Paste => Status::Paste,
        };
        // Kept across a quit while it waits (7N5).
        self.save_panes();
        self.accounts.browser_at = Some(Instant::now());
        self.accounts.browser_late = false;
        let form = &mut self.accounts.form;
        let waiting = form.status == Status::Browser;
        if form.status == Status::Paste {
            form.redirect.focused = true;
        }
        // The button pressed is gone: focus stays in the form (and a second Return does no harm).
        if waiting {
            self.run(vec![crate::mail::Effect::FocusKey("sign-in-waiting".to_owned())], None);
        }
        self.accounts.revision += 1;
        let url = Zeroizing::new(a.url);
        if self.profile.fixture {
            if let Some(dir) = fixture_browser() {
                write_private(&dir.join("authorize-url"), &url);
            }
            return;
        }
        #[cfg(target_arch = "wasm32")]
        if crate::web::fill_tab(&url) {
            return;
        }
        match tx {
            Some(tx) => {
                let _refused = tx.open_url(&url);
            }
            None => self.sign_in_page = Some(url),
        }
    }

    /// Files were attached (or why one wasn't): shown, said aloud.
    fn say_attached(&mut self, said: Option<String>, why: Option<String>, tx: &mut Tx) {
        // Why one wasn't added is a fact, not an alarm: the quiet line beside Send.
        if let Some(w) = &why {
            self.composer.line = Some((w.clone(), false));
            self.composer.revision += 1;
        }
        // What was attached in sight above Send (it landed half under it at 1440x900): the files
        // are the message's end, and the sticky foot sits under them there.
        // Short, the files fold into the foot ("1 file"): nothing to bring into view, and
        // scrolling to the end put To under the band (c640).
        if said.is_some() && !crate::parts::compose::short() {
            tx.scroll_into_view(crate::parts::compose::END_KEY);
        }
        let words = [said, why].into_iter().flatten().collect::<Vec<_>>().join(". ");
        if !words.is_empty() {
            tx.announce(words, rune::LiveRegion::Polite);
        }
        tx.wake_at(tx.clock() + 0.7);
    }

    /// Stops waiting for a Google sign-in. The engine has no way to call one off, so an empty
    /// address ends it there (the engine would otherwise hold the name for five minutes).
    fn cancel_sign_in(&mut self) {
        let form = &mut self.accounts.form;
        if !form.signing_in() {
            return;
        }
        let request = form.request.take();
        // A wait on the person's own client called off: Google may have said "Access blocked"
        // on its own page (a consent screen in testing, this address not a test user), which
        // never comes back here; said, with the page to fix it.
        let own = form.status == Status::Browser && form.client.as_deref().is_some_and(|c| c != crate::clients::LEGACY && c != crate::clients::BUILT_IN);
        form.status = if own { Status::Failed(Fault::Provider(inbox_api::ProviderFailure { kind: inbox_api::FailureKind::Permission, status: None, reason: "notTestUser", domain: "google", retry_after: None })) } else { Status::Editing };
        form.redirect = TextEdit::new("");
        if let Some(request) = request {
            let _sent = self.submit(Command::CancelGoogle { request }, Pending::Redirect);
        }
        // Nothing waits on the browser now (7N5).
        self.save_panes();
    }

    /// The composer's draft is closed: kept, and said once if it has words in it.
    fn put_draft_away(&mut self, now: f64) {
        let Some(draft) = self.composer.draft.as_ref() else { return };
        let id = draft.id.clone();
        let account = draft.account.clone();
        let was_elsewhere = self.composer.outbox.sending_elsewhere(&id).is_some();
        let waits = draft.engine && draft.pending();
        let kept = if draft.engine { crate::words::draft_put_away(crate::compose::on_server(draft), self.composer.saved_on.as_deref()) } else { "Draft saved".to_owned() };
        // A new message isn't in sight anywhere now: the way back to it. (A reply waits in its
        // conversation.)
        let back = if draft.thread.is_none() { UndoRef::Reopen(draft.id.clone()) } else { UndoRef::None };
        if !self.composer.close() {
            return;
        }
        // A clean draft being sent, planned, or already sent elsewhere leaves Drafts quietly and
        // refreshes ListOutgoing so Scheduled/Sending/Maybe is adopted without flashing "Draft saved".
        if was_elsewhere && self.composer.outbox.drop_if_clean(&id) {
            self.composer.outbox.refresh_outgoing(&account);
            self.sync_drafts();
            return;
        }
        // Said only when it's true: the demo's file may not have been written, nor the words of one the
        // mail service hasn't made yet.
        let safe = !waits || self.composer.outbox.keep_words(false);
        let fx = if !safe && self.composer.outbox.dir().is_none() {
            self.mail.compose_notice(NoticeKind::Kept, crate::words::DRAFT_NOT_SAVED_YET.to_owned(), None, back, crate::mail::NOTICE_SECS, now)
        } else if !safe || self.composer.outbox.write_failed.get() {
            self.mail.compose_notice(NoticeKind::Failed, concat!("The draft couldn't be saved on ", mac!(), ". The disk may be full: free some space and close it again.").to_owned(), None, UndoRef::None, crate::mail::NOTICE_SECS, now)
        } else if back == UndoRef::None && matches!(self.mail.notice(), Notice::Shown { undo, .. } if *undo != UndoRef::None) {
            // The reply closed with its conversation marked done or moved: that notice, with its
            // Undo, is the one to read.
            return;
        } else {
            let secs = if back == UndoRef::None { 3.0 } else { crate::mail::UNDO_SECS };
            self.mail.compose_notice(NoticeKind::Kept, kept, None, back, secs, now)
        };
        self.run(fx, None);
    }

    /// Starts a Google sign-in for the form: a new account, or signing one in again.
    /// What the composer was asked to do.
    fn compose(&mut self, act: ComposeAct, mut tx: Option<&mut Tx>) {
        let now = tx.as_deref().map_or(0.0, Tx::clock);
        // A reply's card comes and goes in the frame it's asked for (the conversation lands its
        // changes at once), but these commits stay animated: the conversation glides to a reply
        // opening at its end, and Send and Undo carry the words between the card and the message
        // on its way (`Tx::launch`). Everything else the composer does lands in one frame: faded,
        // a new message's page showed through what takes its place.
        let card = self.composer.draft.as_ref().is_some_and(|d| d.thread.is_some()) && !self.mail.composing_new();
        let moves = match &act {
            ComposeAct::Open { thread: Some(_), mode } => *mode != Mode::New,
            ComposeAct::OpenKept { .. } => true,
            ComposeAct::Close | ComposeAct::Send | ComposeAct::SendLater(_) | ComposeAct::SendDone => card,
            // Undo brings a sent reply's card back into its conversation the way it came.
            ComposeAct::UndoSend(id) => self.composer.outbox.outgoing.iter().any(|o| o.id == *id && o.draft.thread.is_some()),
            _ => false,
        };
        if let Some(tx) = tx.as_deref_mut() {
            if moves {
                tx.animated();
            } else {
                tx.instant();
            }
        }
        let was_new = self.mail.composing_new();
        match act {
            ComposeAct::Open { mode, thread } => {
                if self.composer.draft.is_some() {
                    self.composer.close();
                }
                let draft = match thread.as_ref().and_then(|t| self.composer.outbox.draft_to_open(t, mode, |d| crate::to_choice::People::of(&self.mail, d).map_or_else(|| crate::to_choice::kind_alone(d), |p| p.kind(d))).cloned()) {
                    // A reply that has to go as a new message (begun_in) opens where it was
                    // begun, as it was written: under this conversation.
                    Some(mut d) => {
                        if d.thread.is_none() {
                            d.thread = d.begun_in.clone();
                        }
                        d
                    }
                    // Nothing there that surely went out or came in: no mail to answer, unless picked.
                    None if self.mail.reader().page.as_ref().is_some_and(|p| Some(&p.key) == thread.as_ref() && !p.messages.is_empty() && self.mail.to_answer(&p.messages, self.mail.reply_parent()).is_none()) => {
                        let drafts = self.mail.reader().page.as_ref().is_some_and(|p| p.messages.iter().all(|m| crate::parts::thread::is_draft(&self.mail, m)));
                        let words = if drafts { crate::words::only_a_draft(mode == Mode::Forward) } else { crate::words::pick_what_to_answer(mode == Mode::Forward) };
                        self.mail.compose_closed();
                        let fx = self.mail.compose_notice(NoticeKind::Failed, words.to_owned(), None, UndoRef::None, crate::mail::NOTICE_SECS, now);
                        self.run(fx, None);
                        return;
                    }
                    None => self.begin_draft(mode, thread.as_ref()),
                };
                self.composer.load(draft);
                self.say_why_not_sent();
                self.focus_compose(mode);
            }
            // This very draft, in its conversation, which can have a reply and a forward kept.
            ComposeAct::OpenKept { id, thread } => {
                if self.composer.draft.is_some() {
                    self.composer.close();
                }
                match self.composer.outbox.draft(&id).cloned() {
                    Some(mut d) => {
                        if d.thread.is_none() {
                            d.thread = d.begun_in.clone();
                        }
                        let mode = d.mode;
                        self.composer.load(d);
                        self.say_why_not_sent();
                        self.focus_compose(mode);
                    }
                    None => self.compose(ComposeAct::Open { mode: Mode::Reply, thread: Some(thread) }, tx.as_deref_mut()),
                }
            }
            ComposeAct::OpenDraft(id) => {
                if let Some(d) = self.composer.outbox.draft(&id).cloned() {
                    if self.composer.draft.is_some() {
                        self.composer.close();
                    }
                    self.composer.load(d);
                    self.say_why_not_sent();
                    self.focus_compose(Mode::New);
                }
            }
            ComposeAct::Close => {
                self.unfocus_compose(None, was_new);
                self.put_draft_away(now);
            }
            ComposeAct::SendLater(at) => {
                self.composer.later_at = Some(at);
                self.composer.later_open = false;
                self.compose(ComposeAct::Send, tx.as_deref_mut());
                self.composer.later_at = None;
            }
            ComposeAct::SendDone => {
                let reply = self.composer.draft.as_ref().and_then(|d| d.thread_key());
                self.compose(ComposeAct::Send, tx.as_deref_mut());
                // Sent (its draft is gone, not held back by a problem): its conversation is done.
                if self.composer.draft.is_none()
                    && let Some(key) = reply
                    && self.mail.rights(&key).archive
                {
                    let fx = self.mail.step(crate::mail::Event::ArchiveItem(crate::mail::Item::Thread(key)), now);
                    self.run(fx, tx.as_deref_mut());
                    let fx = self.mail.send_with_done(now);
                    self.run(fx, tx.as_deref_mut());
                }
            }
            ComposeAct::FollowUp(at) => self.followup_event(at),
            ComposeAct::SendNow(id) => {
                if let Some(out) = self.composer.outbox.send_now(id, crate::compose::now_ms()) {
                    self.composer.revision += 1;
                    self.sync_drafts();
                    let fx = self.mail.compose_notice(NoticeKind::Sent, crate::words::sends_in(crate::compose::HOLD_SECS as u64), None, UndoRef::Send(out), crate::compose::HOLD_SECS, now);
                    self.run(fx, None);
                }
            }
            ComposeAct::Unschedule(id) => {
                self.composer.outbox.unschedule(id, crate::compose::now_ms());
                self.composer.revision += 1;
                self.sync_drafts();
            }
            ComposeAct::Send => {
                if self.composer.just_asked() {
                    return;
                }
                // A time typed over Send is when it goes: pressing Send sent it at once.
                if self.composer.later_open && self.composer.later_at.is_none() && !self.composer.later.text.trim().is_empty() {
                    match self.mail.clock().parse_when(&self.composer.later.text) {
                        Some(at) => self.compose(ComposeAct::SendLater(at), tx),
                        None => {
                            self.composer.later_unread = Some(self.composer.later.text.clone());
                            self.composer.revision += 1;
                        }
                    }
                    return;
                }
                // Being sent or scheduled from another device: keep open with the truth, never send twice.
                if let Some(d) = self.composer.draft.as_ref()
                    && let Some(sending) = self.composer.outbox.sending_elsewhere(&d.id).cloned()
                    && matches!(sending, crate::compose::ElsewhereSend::Sending | crate::compose::ElsewhereSend::Scheduled { .. })
                {
                    let line = self.elsewhere_line(&sending);
                    self.composer.line = Some((line.clone(), false));
                    self.composer.revision += 1;
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.announce(&line, rune::LiveRegion::Assertive);
                    }
                    return;
                }
                // Sent from another device while open here: never a second time.
                if self.composer.draft.as_ref().is_some_and(crate::compose::sent_elsewhere) {
                    self.composer.line = Some((crate::words::DRAFT_SENT_ELSEWHERE.to_owned(), true));
                    self.composer.revision += 1;
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.announce(crate::words::DRAFT_SENT_ELSEWHERE, rune::LiveRegion::Assertive);
                    }
                    return;
                }
                // From an address it can't send from: why, and nothing chosen for the person.
                if let Some(d) = self.composer.draft.as_ref()
                    && let Some(why) = crate::compose::unusable(self.mail.directory(), &d.account, &d.fields.from)
                {
                    let line = crate::words::unusable_line(&d.fields.from, why);
                    self.composer.line = Some((line.clone(), true));
                    self.composer.revision += 1;
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.announce(&line, rune::LiveRegion::Assertive);
                    }
                    return;
                }
                self.composer.settle();
                // What stops it goes under the field to fix, which takes the keyboard; it's
                // marked invalid there and said at once.
                if let Some((field, why)) = self.composer.problem_at() {
                    self.composer.note = Some((field, why.clone()));
                    self.composer.focus(field);
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.announce(why, rune::LiveRegion::Assertive);
                        tx.scroll_into_view(crate::parts::compose::field_key(field));
                    }
                    return;
                }
                // It was another account's, which was removed: the From it has now is asked about once.
                if let Some(line) = self.composer.asked_from.take() {
                    self.composer.asked_now();
                    let mut line = format!("{line} {} sends it.", crate::words::send_key_text());
                    if self.composer.kept_later.is_some() {
                        line = format!("{line} {}", crate::words::STILL_LATER);
                    }
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.announce(line.clone(), rune::LiveRegion::Assertive);
                    }
                    self.composer.line = Some((line, false));
                    self.composer.revision += 1;
                    return;
                }
                // A forward still waiting for its message's files doesn't go without them (4W4).
                if self.composer.files_wait.is_some() {
                    self.composer.line = Some((FILES_COMING.to_owned(), true));
                    self.composer.revision += 1;
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.announce(FILES_COMING, rune::LiveRegion::Assertive);
                    }
                    return;
                }
                // An account's files go as the engine's copies (round 8: replaced "Files can't be
                // sent yet" and the stay-a-draft path). Send waits for any still being taken or
                // fetched, and names one that couldn't be fetched.
                self.composer.check_files(true);
                if let Some(why) = self.composer.files_not_ready() {
                    self.composer.line = Some((why.clone(), true));
                    self.composer.revision += 1;
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.announce(why, rune::LiveRegion::Assertive);
                    }
                    return;
                }
                // Pre-send checks (attachment mention, unfilled placeholders, greeting mismatch,
                // near-miss recipient domain, missing subject, an empty reply): asked once together in the same
                // line beside Send; pressing Send again sends, and editing so the problem is gone
                // clears the ask.
                let known_domains = self.known_correspondent_domains();
                self.composer.doubts = self.mail.pretenders().to_vec();
                let issues = self.composer.check_send(&known_domains);
                self.composer.asked_checks.retain(|i| issues.contains(i));
                let unasked: Vec<_> = issues.iter().filter(|i| !self.composer.asked_checks.contains(i)).cloned().collect();
                if !unasked.is_empty() {
                    self.composer.asked_now();
                    let (visual, spoken) = self.composer.ask_words(&unasked);
                    self.composer.asked_domains = known_domains;
                    for i in unasked {
                        if !self.composer.asked_checks.contains(&i) {
                            self.composer.asked_checks.push(i);
                        }
                    }
                    self.composer.showing_send_check = true;
                    self.composer.line = Some((visual, false));
                    self.composer.revision += 1;
                    if let Some(tx) = tx.as_deref_mut() {
                        let head = crate::words::not_yet(self.composer.kept_later.is_some());
                        tx.announce(format!("{head}. {spoken}"), rune::LiveRegion::Assertive);
                    }
                    return;
                }
                self.composer.greeting_was_fine(&issues);
                // Send later: the time it was asked for (`ComposeAct::SendLater`), before a
                // question too.
                let later = self.composer.goes_at(crate::compose::now_ms());
                self.composer.clear_send_ask();
                self.composer.save_now();
                self.composer.keep_body();
                let gone_elsewhere = self.composer.draft.as_ref().is_some_and(|d| {
                    d.went
                        || matches!(
                            self.composer.outbox.sending_elsewhere(&d.id),
                            Some(crate::compose::ElsewhereSend::Gone | crate::compose::ElsewhereSend::Maybe)
                        )
                });
                let Some(d) = self.composer.draft.take() else { return };
                let subject = crate::compose::named(&d);
                // Its conversation (or, in Drafts, the draft's own row) going is the app's doing.
                self.mail.leaving_by_own(d.thread_key());
                let out = if gone_elsewhere {
                    self.composer.outbox.send_as_new(&d.id, later, crate::compose::now_ms())
                } else {
                    match later {
                        Some(at) => self.composer.outbox.send_later(&d.id, at, crate::compose::now_ms()),
                        None => self.composer.outbox.send(&d.id, crate::compose::now_ms()),
                    }
                };
                if let Some(out) = out {
                    // The words leave the card for their place in the conversation; the card itself
                    // goes in this frame and the message on its way is there in it.
                    if card && let Some(tx) = tx.as_deref_mut() {
                        tx.motion(crate::parts::compose::LAUNCH);
                        tx.launch(crate::parts::compose::BODY_KEY, crate::parts::compose::out_body_key(out));
                    }
                    self.send_followup(&d, later);
                    // The engine's copy of a reply doesn't carry its conversation; the composer's
                    // does, and the list marks the conversation "Sending…" by it.
                    if let Some(o) = self.composer.outbox.outgoing.iter_mut().find(|o| o.id == out) && o.draft.thread.is_none() {
                        o.draft.thread = d.thread.clone();
                    }
                    self.sync_drafts();
                    self.composer.revision += 1;
                    self.mail.compose_closed();
                    self.unfocus_compose(tx.as_deref_mut(), was_new);
                    let fx = match later {
                        Some(at) => self.mail.compose_notice(NoticeKind::Sent, crate::words::scheduled_notice(&self.mail.clock().when(at)), subject, UndoRef::Send(out), crate::mail::NOTICE_SECS * 2.0, now),
                        None => self.mail.compose_notice(NoticeKind::Sent, crate::words::sends_in(crate::compose::HOLD_SECS as u64), subject, UndoRef::Send(out), crate::compose::HOLD_SECS, now),
                    };
                    self.run(fx, None);
                    // The page keeps room under its end for the notice (`thread::notice_room`): it goes
                    // there, so "Sends in 10 s" stands under the reply and its buttons, not over them.
                    if !was_new && let Some(tx) = tx.as_deref_mut() {
                        tx.scroll_to_bottom(crate::parts::thread::KEY);
                    }
                }
            }
            ComposeAct::Discard => {
                // Its last words first, as Send does: Undo brings back what was saved, and the
                // pause that saves hadn't come yet.
                self.composer.save_now();
                self.composer.keep_body();
                let Some(id) = self.composer.draft.as_ref().map(|d| d.id.clone()) else { return };
                match self.composer.outbox.discard(&id, crate::compose::now_ms()) {
                    Err(sending) => {
                        let line = self.elsewhere_line(&sending);
                        self.composer.line = Some((line.clone(), false));
                        self.composer.revision += 1;
                        if let Some(tx) = tx {
                            tx.announce(&line, rune::LiveRegion::Assertive);
                        }
                    }
                    Ok(()) => {
                        if let Some(d) = self.composer.draft.take() {
                            self.mail.leaving_by_own(d.thread_key());
                            self.composer.revision += 1;
                            self.mail.compose_closed();
                            self.unfocus_compose(tx, was_new);
                            let fx = self.mail.compose_notice(NoticeKind::Deleted, "Draft discarded".to_owned(), None, UndoRef::Discard, crate::mail::NOTICE_SECS, now);
                            self.run(fx, None);
                        }
                    }
                }
            }
            ComposeAct::UndoSend(id) => {
                if moves {
                    self.composer.undoing = Some(id);
                }
                if let Some(d) = self.composer.outbox.undo_send(id, crate::compose::now_ms()) {
                    let (thread, mode) = (d.thread_key(), d.mode);
                    self.composer.load(d);
                    self.show_composer(thread);
                    self.focus_compose(mode);
                    self.undo_settled(true, now);
                } else if !self.composer.outbox.outgoing.iter().any(|o| o.id == id && o.undoing()) {
                    // Not asked of the engine (whose answer brings the draft back): it couldn't
                    // be taken back, and what says why comes in the notice's place.
                    self.undo_settled(false, now);
                }
            }
            ComposeAct::UndoDiscard => {
                if let Some(d) = self.composer.outbox.undo_discard() {
                    let (thread, mode) = (d.thread_key(), d.mode);
                    self.composer.load(d);
                    self.show_composer(thread);
                    self.focus_compose(mode);
                }
            }
            ComposeAct::CheckAgain(id) => {
                self.composer.outbox.check_again(id);
                self.composer.revision += 1;
            }
            ComposeAct::TryNow(id) => {
                self.composer.outbox.try_now(id);
                self.composer.revision += 1;
            }
            ComposeAct::Write(act) => self.write(act, tx),
            ComposeAct::Chip(words) => self.chip_into_draft(&words),
            ComposeAct::Snippet(act) => self.snippet(act, tx),
            ComposeAct::SendAgain(id) => {
                if let Some(out) = self.composer.outbox.send_again(id, crate::compose::now_ms()) {
                    self.composer.revision += 1;
                    let fx = self.mail.compose_notice(NoticeKind::Sent, crate::words::sends_in(crate::compose::HOLD_SECS as u64), None, UndoRef::Send(out), crate::compose::HOLD_SECS, now);
                    self.run(fx, None);
                }
            }
        }
        self.pump_compose();
        self.sync_drafts();
    }

    /// Collects only domains the person has written to or owns (outgoing recipients, own
    /// addresses, and accounts' addresses/send-as identities). Incoming senders are deliberately
    /// excluded so an impostor or phishing domain (e.g. `paypa1.com`) can never become a "known"
    /// domain that steers a real address (`paypal.com`) toward the attacker.
    fn known_correspondent_domains(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut push_addr = |addr: &str| {
            if let Some((_, d)) = crate::compose::address_of(addr).trim().rsplit_once('@') {
                let d = d.trim_end_matches('.').to_ascii_lowercase();
                if d.contains('.') && !out.contains(&d) {
                    out.push(d);
                }
            }
        };
        for o in &self.composer.outbox.outgoing {
            for t in o.draft.fields.to.iter().chain(&o.draft.fields.cc).chain(&o.draft.fields.bcc) {
                push_addr(t);
            }
        }
        for addr in &self.composer.own {
            push_addr(addr);
        }
        for acc in &self.mail.directory().accounts {
            if let Some(addr) = acc.info.address.as_deref() {
                push_addr(addr);
            }
            for id in &acc.identities {
                if id.verified {
                    push_addr(&id.address);
                }
            }
        }
        out
    }

    /// The composer closed: its fields let go of the keyboard, which goes back to the
    /// conversation (or the list, after a new message).
    /// What's being written is on screen: a new message, or a reply in the conversation open.
    fn composer_in_sight(&self) -> bool {
        match self.mail.reply() {
            crate::mail::Reply::New => true,
            crate::mail::Reply::Open { thread } => !self.mail.list_shown() && self.mail.open_key() == Some(thread),
            crate::mail::Reply::Closed => false,
        }
    }

    /// What was being written isn't on screen any more (its conversation marked done, deleted, stepped
    /// past or unread; a new message left by a tab or the sidebar): it's put away as Escape puts it
    /// away, saved and said, and gives up the keys.
    fn leave_composer(&mut self, tx: &mut Tx) {
        if self.composer.draft.is_none() || self.composer_in_sight() {
            return;
        }
        for f in [ComposeField::To, ComposeField::Cc, ComposeField::Bcc, ComposeField::Subject, ComposeField::Body, ComposeField::Quote] {
            self.composer.edit(f).focused = false;
        }
        self.composer.moving = None;
        self.composer.typed = false;
        if matches!(self.asked, Some((Wanted::Compose(_), _))) {
            self.asked = None;
        }
        self.put_draft_away(tx.clock());
        self.mail.compose_closed();
        self.sync_drafts();
        // Its field took the focus with it.
        if tx.focused().is_none_or(crate::parts::compose::holds) {
            tx.focus_when_shown(if self.mail.list_shown() { list::KEY } else { thread::KEY }, false);
        }
    }

    /// What became of a message that was to go: news waits behind an Undo, but not behind the "Sends
    /// in 10 s" or "Scheduled for…" of a message that isn't going any more. That one is untrue now,
    /// and its Undo does nothing.
    fn say_of_a_send(&mut self, words: String, way_out: UndoRef, secs: f64, now: f64) {
        let over = matches!(self.mail.notice(), Notice::Shown { undo: UndoRef::Send(id), .. } if !self.composer.outbox.outgoing.iter().any(|o| o.id == *id));
        let fx = if over { self.mail.compose_own_notice(NoticeKind::Failed, words, None, way_out, secs, now) } else { self.mail.compose_late_notice(NoticeKind::Failed, words, None, way_out, secs, now) };
        self.run(fx, None);
    }

    fn unfocus_compose(&mut self, tx: Option<&mut Tx>, new: bool) {
        for f in [ComposeField::To, ComposeField::Cc, ComposeField::Bcc, ComposeField::Subject, ComposeField::Body, ComposeField::Quote] {
            self.composer.edit(f).focused = false;
        }
        if let Some(tx) = tx {
            tx.focus_when_shown(if new { list::KEY } else { thread::KEY }, false);
        }
    }

    /// The caret goes to the body, or the To field when it's empty (a new message, a forward).
    fn focus_compose(&mut self, mode: Mode) {
        let c = &mut self.composer;
        for f in [ComposeField::To, ComposeField::Cc, ComposeField::Bcc, ComposeField::Subject, ComposeField::Body, ComposeField::Quote] {
            c.edit(f).focused = false;
        }
        let to = matches!(mode, Mode::New | Mode::Forward) && c.tokens(ComposeField::To).is_empty();
        c.edit(if to { ComposeField::To } else { ComposeField::Body }).focused = true;
        self.reply.focused = false;
        c.reveal = true;
        c.revision += 1;
    }

    /// Replies and forwards begun on a row whose mail wasn't read yet, once it is: filled in from it,
    /// with what was typed meanwhile, and begun with the engine. It was asked without saying which mail,
    /// refused, and the words were gone (Dec 24).
    pub(crate) fn begin_waiting(&mut self, now: f64) -> bool {
        let mut any = false;
        for (id, mode, key) in self.composer.outbox.waiting_for_mail() {
            let open = self.composer.draft.as_ref().is_some_and(|d| d.id == id);
            let Some(page) = self.mail.page_for(&key).filter(|p| !p.messages.is_empty()) else {
                // Left meanwhile: its mail is read all the same.
                if self.mail.open_key() != Some(&key) {
                    self.mail.prepare_at_launch(key);
                }
                continue;
            };
            any = true;
            if self.mail.to_answer(&page.messages, self.mail.reply_parent().filter(|_| open)).is_none() {
                // Nothing there but the person's own draft.
                self.composer.outbox.waited(&id);
                self.composer.outbox.happened_not_begun(id, crate::words::only_a_draft(mode == Mode::Forward));
                continue;
            }
            // It's about the message that is open.
            let kept = (!open).then(|| std::mem::take(&mut self.composer.original));
            let new = self.begin_draft(mode, Some(&key));
            if let Some(original) = kept {
                self.composer.original = original;
            }
            crate::write::renamed(&mut self.composer, &id, &new.id);
            self.mail.draft_renamed(&id, &new.id);
            self.composer.fill_in(&id, new);
        }
        let _ = now;
        any
    }

    /// A new draft, filled in from the conversation: who it goes to, the subject, the original
    /// quoted below.
    fn begin_draft(&mut self, mode: Mode, thread: Option<&inbox_api::Key>) -> crate::compose::Draft {
        let dir = self.mail.directory();
        // A new message goes from the account whose mailbox is in view, when it can send (as in
        // Mail; round 13: from beta's inbox it went from alpha), else the first that can.
        let can = |id: &str| crate::compose::can_compose(dir, id) == crate::compose::Can::Yes;
        let in_view = dir.account_of(&self.mail.route().scope).map(|a| a.info.id.clone()).filter(|id| can(id));
        let account = thread.map(|t| t.account.clone()).or(in_view).or_else(|| dir.accounts.iter().find(|a| can(&a.info.id)).map(|a| a.info.id.clone())).unwrap_or_default();
        let page = thread.and_then(|t| self.mail.page_for(t));
        // The message the person replied to from its header, else the newest.
        let answered = page.and_then(|p| self.mail.to_answer(&p.messages, self.mail.reply_parent()));
        let engine = dir.account(&account).is_some_and(|a| a.info.kind != "synthetic");
        let own = dir.account(&account).and_then(|a| a.info.address.clone()).unwrap_or_default();
        // Filled in at once from what's on screen, so writing starts now; an account of the
        // person's own then takes the engine's recipients, subject and quote as they arrive.
        let mut f = crate::compose::Fields { from: if engine { String::new() } else { own.clone() }, ..Default::default() };
        // A forward of a message whose parts aren't known yet (opened a moment ago) waits for
        // them; its files and block come when they are (4W4).
        let known = answered.is_some_and(|m| matches!(m.content, inbox_api::ContentState::Loaded));
        // An account's forward gets the original's files from the engine (fetched once); the
        // demo's are added here, waiting for the message's parts when they aren't known yet.
        self.composer.files_wait = (mode == Mode::Forward && !known && !engine).then(|| thread.cloned()).flatten().map(|k| (k, answered.map(|m| m.header.id.clone())));
        // The account's own send-as addresses, for the From a reply goes from.
        let mine: Vec<String> = dir.account(&account).map(|a| a.identities.iter().filter(|i| i.verified).map(|i| i.address.clone()).chain(a.info.address.iter().cloned()).collect()).unwrap_or_default();
        if let (Some(p), Some(last)) = (page, answered) {
            let h = &last.header;
            // A reply goes from the address the message was sent to, when it's one of the
            // account's (the engine decides the same from delivery addresses; this is the screen's
            // guess until it answers, and what an offline reply that goes as new keeps).
            if mode != Mode::New
                && let Some(to_me) = h.to.iter().chain(&h.cc).filter_map(|x| x.address.as_deref()).find(|a| mine.iter().any(|m| m.eq_ignore_ascii_case(a)))
            {
                f.from = to_me.to_owned();
            }
            let token = |n: &str, a: &str| if n.is_empty() || n == a { a.to_owned() } else { format!("{n} <{a}>") };
            let from = h.from.address.clone().unwrap_or_default();
            let original: Vec<String> = h.to.iter().filter_map(|x| x.address.as_ref().map(|a| token(&x.name, a))).collect();
            if matches!(mode, Mode::Reply | Mode::ReplyAll) {
                // Whom the engine will name too: its own rule, on what the page knows.
                let people = crate::to_choice::People::of_message(&self.mail, &account, last);
                (f.to, f.cc) = people.fills(if mode == Mode::ReplyAll { &crate::to_choice::Choice::Everyone } else { &crate::to_choice::Choice::Reply });
                f.show_cc = !f.cc.is_empty();
            }
            self.composer.original = original;
            // "Re: " or "Fwd: " once; the sender's own prefixes stay (`compose::prefixed`).
            // An account's comes with the engine's draft where the title is another message's.
            let title = if !engine || self.mail.titled_by(&p.messages, &h.id) { p.title.as_str() } else { "" };
            f.subject = if title.is_empty() && engine { String::new() } else { crate::compose::prefixed(mode, title) };
            f.given_subject = f.subject.clone();
            // The message as the person reads it: its text, else its formatted body as text,
            // else the start the list shows.
            let text = self.text_here(h).unwrap_or_else(|| h.preview.clone());
            // With its year: the mail is read elsewhere and later.
            let when = self.mail.clock().mail_date(h.date);
            // The person who wrote it by name: the header's, else a name seen for that address,
            // else the address.
            let who = Some(h.from.name.trim().trim_matches('"').trim().to_owned())
                .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(&from))
                .or_else(|| self.mail.people().iter().find(|(n, a)| a.eq_ignore_ascii_case(&from) && !n.trim().is_empty() && !n.eq_ignore_ascii_case(a)).map(|(n, _)| n.clone()))
                .unwrap_or_else(|| from.clone());
            // A forward takes the message's files along (each can be taken off); pictures its
            // HTML shows in place stay with the HTML.
            if mode == Mode::Forward && known && !engine {
                f.attachments = forwarded_files(p, h);
            }
            // Quoted here only if all of it is here: the reader may hold a long message's start alone, or
            // the one line the list shows, and that would go out as all of it. The engine's own copy is
            // the whole, and comes with the draft.
            let whole = !engine || known && !crate::compose::cut_here(last) && self.text_here(h).is_some();
            f.quote = if mode == Mode::Forward && !whole {
                String::new()
            } else if mode == Mode::Forward {
                self.forward_block(title, h)
            } else {
                // The person by name, and their address, as careful clients write it.
                let who = if who.eq_ignore_ascii_case(&from) || from.is_empty() { who } else { format!("{who} <{from}>") };
                f.attribution = format!("On {when}, {who} wrote:");
                if whole { format!("{}\n{}", f.attribution, text.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n")) } else { String::new() }
            };
            f.given_quote = f.quote.clone();
        }
        f.given_from = f.from.clone();
        // The From's signature under the words to come (a new message's text, a reply's above
        // its quote): put once, here, so reopening a draft never doubles it.
        let signer = if f.from.is_empty() { own.as_str() } else { f.from.as_str() };
        if let Some(sig) = self.mail.settings().signature(signer) {
            f.signature = sig.block();
            f.body = f.signature.clone();
        }
        if engine {
            let parent = answered.map(|m| m.header.id.clone());
            // What's filled in now is replaced by the engine's lists when it answers.
            f.given_people = [f.to.clone(), f.cc.clone(), f.bcc.clone()];
            return self.composer.outbox.begin(&account, true, mode, thread, parent, f);
        }
        self.composer.outbox.begin(&account, false, mode, thread, None, f)
    }

    /// A message's text as the person reads it, or its formatted body as text. None while neither is here.
    fn text_here(&self, h: &inbox_api::Header) -> Option<String> {
        let some = |t: &String| !t.trim().is_empty();
        h.text.clone().filter(some).or_else(|| self.mail.html_body(&h.id).map(|b| inbox_core::html_to_text(&String::from_utf8_lossy(&b.html)))).filter(some)
    }

    /// The forwarded-message block: From, Date, Subject and To over the message's text, unquoted.
    fn forward_block(&self, title: &str, h: &inbox_api::Header) -> String {
        let token = |n: &str, a: &str| if n.is_empty() || n == a { a.to_owned() } else { format!("{n} <{a}>") };
        let from = h.from.address.clone().unwrap_or_default();
        let text = self.text_here(h).unwrap_or_else(|| h.preview.clone());
        let when = self.mail.clock().mail_date(h.date);
        let to = h.to.iter().filter_map(|x| x.address.as_ref().map(|a| token(&x.name, a))).collect::<Vec<_>>().join(", ");
        let to = if to.is_empty() { String::new() } else { format!("\nTo: {to}") };
        let cc = h.cc.iter().filter_map(|x| x.address.as_ref().map(|a| token(&x.name, a))).collect::<Vec<_>>().join(", ");
        let to = if cc.is_empty() { to } else { format!("{to}\nCc: {cc}") };
        format!("{}\nFrom: {}\nDate: {when}\nSubject: {title}{to}\n\n{text}", crate::compose::FORWARD_MARK, token(&h.from.name, &from))
    }

    /// A forward waiting for its message's parts (4W4): once the reader has them, its files
    /// (and the forwarded block, if it hasn't one) are added and said; if they can't be loaded,
    /// the line by Send says so. Whether anything changed.
    fn forward_files(&mut self) -> bool {
        let Some((key, msg)) = self.composer.files_wait.clone() else { return false };
        if !self.composer.draft.as_ref().is_some_and(|d| d.mode == Mode::Forward && d.thread_key().as_ref() == Some(&key)) {
            self.composer.files_wait = None;
            return false;
        }
        let Some(p) = self.mail.reader().page.as_ref().filter(|p| p.key == key) else { return false };
        let Some(m) = self.mail.to_answer(&p.messages, msg.as_deref()) else { return false };
        match &m.content {
            inbox_api::ContentState::Loaded => {
                let (files, block) = (forwarded_files(p, &m.header), self.forward_block(&p.title, &m.header));
                let n = self.composer.add_forwarded(files, Some(block));
                // The line that asked to wait for them is done with once they're listed (5N1).
                if self.composer.line.as_ref().is_some_and(|(l, _)| l == FILES_COMING) {
                    self.composer.line = None;
                    self.composer.revision += 1;
                }
                if n > 0 {
                    self.composer.said = Some(if n == 1 { "Added 1 file from the forwarded message".to_owned() } else { format!("Added {n} files from the forwarded message") });
                }
                true
            }
            inbox_api::ContentState::Failed(_) => {
                self.composer.files_wait = None;
                self.composer.line = Some(("The forwarded message's files couldn't be loaded, so none are attached.".to_owned(), true));
                self.composer.revision += 1;
                true
            }
            _ => false,
        }
    }

    /// Saves after a pause, hands the outbox's requests to the engine and shows what came of
    /// them: the engine's draft taking over a begun one, a draft back after Undo, a send that
    /// failed (back as the draft with one line why) or whose result isn't known. Returns whether
    /// anything changed.
    fn compose_tick(&mut self, now: f64) -> bool {
        let mut changed = self.composer.autosave();
        changed |= self.forward_files();
        // An account draft's files still being fetched by the engine: read again until listed.
        if self.composer.poll_files() {
            self.pump_compose();
        }
        // A file attached from this computer moved, changed or came back: its row says so.
        if self.composer.draft.as_ref().is_some_and(|d| !d.fields.attachments.is_empty()) && self.composer.check_files(false) {
            changed = true;
        }
        if self.mail.directory().revision != self.composer_dir {
            self.composer_dir = self.mail.directory().revision;
            let dir = self.mail.directory();
            let own = dir.accounts.iter().filter(|a| a.info.kind != "synthetic" && a.rights.can_send).map(|a| a.info.id.clone()).collect::<Vec<_>>();
            self.composer.outbox.sync_accounts(own.into_iter());
            self.composer.own = crate::compose::own_addresses(self.mail.directory());
            self.composer.own_ids = crate::compose::identities(self.mail.directory(), None);
            self.tell_rewritten(now);
        }
        // Settings › Images is the engine's list now (`ImageSenders`): the senders the settings
        // file kept go to it once, and leave the file when the engine's list has them.
        if !self.images_asked {
            self.images_asked = true;
            for sender in self.mail.settings().trusted_senders.iter() {
                self.composer.outbox.images(inbox_api::Command::AllowImages { sender: sender.clone(), account: None, added_ms: None });
            }
            self.composer.outbox.images(inbox_api::Command::ImageSenders);
        }
        // An address that came while Settings is open has its signature's field too.
        if *self.mail.overlay() == Overlay::Settings {
            for (_, address, _) in crate::compose::identities(self.mail.directory(), None) {
                let key = address.to_lowercase();
                if !self.composer.signatures.contains_key(&key) {
                    let text = self.mail.settings().signatures.get(&key).map(|s| s.text.clone()).unwrap_or_default();
                    self.composer.signatures.insert(key, TextEdit::new(text));
                    self.composer.revision += 1;
                }
            }
        }
        if let Some(list) = self.composer.outbox.take_images() {
            let senders: Vec<String> = list.iter().map(|s| s.sender.clone()).collect();
            let moved: Vec<String> = self.mail.settings().trusted_senders.iter().filter(|a| senders.contains(&a.to_ascii_lowercase())).cloned().collect();
            for a in moved {
                let fx = self.mail.step(Event::TrustSender(a, false), now);
                self.run(fx, None);
            }
            self.html.set_trusted_senders(senders.clone());
            self.mail.set_image_senders(senders);
            changed = true;
        }
        // A large message going up: the notice says how far, every tenth, with Undo (which stops
        // it).
        let going: Vec<(u64, u64, String)> = self.composer.outbox.outgoing.iter().filter_map(|o| o.progress.filter(|(s, t)| *t > 0 && s < t).map(|(s, t)| (o.id, s * 10 / t, o.draft.fields.subject.clone()))).collect();
        for (out, tenth, subject) in going {
            if self.composer.shown_progress.get(&out) != Some(&tenth) {
                self.composer.shown_progress.insert(out, tenth);
                let o = self.composer.outbox.outgoing.iter().find(|o| o.id == out).and_then(|o| o.progress);
                let words = crate::parts::compose::sending_words(o);
                // News of the send under way: it waits behind another action's Undo.
                let fx = self.mail.compose_late_notice(NoticeKind::Sent, words, (!subject.trim().is_empty()).then_some(subject), UndoRef::Send(out), 30.0, now);
                self.run(fx, None);
            }
        }
        if self.composer.outbox.tick(crate::compose::now_ms()) {
            changed = true;
            self.composer.revision += 1;
        }
        // Messages on their way: each change the engine reports brings its snapshot.
        if let Some(sub) = self.outgoing_sub.as_mut() {
            loop {
                match sub.try_recv() {
                    Ok(c) => self.composer.outbox.changed(c.id),
                    Err(crate::mailer::SubscriptionError::Lagged(_)) => self.composer.outbox.relist(),
                    Err(_) => break,
                }
            }
        }
        // Drafts on the account: each change of where one is saved.
        if let Some(sub) = self.draft_sub.as_mut() {
            loop {
                match sub.try_recv() {
                    Ok(ch) => {
                        changed |= self.composer.outbox.draft_changed(ch);
                    }
                    Err(crate::mailer::SubscriptionError::Lagged(_)) => self.composer.outbox.relist_drafts(),
                    Err(_) => break,
                }
            }
        }
        changed |= self.composer.refresh_server();
        // A sign-in's browser came back: the form says it's finishing, not "finish in your
        // browser" (5W6).
        // The store being repaired in this session: one line while it runs; refused, said.
        if let Some(sub) = self.repair_sub.as_mut() {
            while let Ok(p) = sub.try_recv() {
                let now = match p {
                    inbox_api::RepairProgress::Repairing => crate::mail::RepairNow::Repairing,
                    inbox_api::RepairProgress::Repaired(_) => crate::mail::RepairNow::Done,
                    inbox_api::RepairProgress::Refused { .. } => crate::mail::RepairNow::Refused,
                };
                self.mail.set_repair_now(now);
                changed = true;
            }
        }
        if let Some(sub) = self.sign_in_sub.as_mut() {
            while let Ok(p) = sub.try_recv() {
                let form = &mut self.accounts.form;
                if form.request == Some(p.request) && matches!(form.status, Status::Opening | Status::Browser | Status::Paste) && p.stage == inbox_api::SignInStage::Finishing {
                    form.status = Status::Finishing;
                    self.accounts.revision += 1;
                    changed = true;
                }
            }
        }
        self.pump_compose();
        if self.composer.apply_names() {
            changed = true;
        }
        for h in self.composer.outbox.take_happened() {
            changed = true;
            self.composer.revision += 1;
            self.happened(h, now);
        }
        if self.begin_waiting(now) {
            changed = true;
            self.pump_compose();
        }
        if changed {
            self.sync_drafts();
        }
        changed
    }

    /// Sends the outbox's requests to the engine; one the engine can't take is answered as a
    /// fault, so nothing waits on it.
    fn pump_compose(&mut self) {
        let mut asks = self.composer.outbox.take_queue().into_iter();
        // The service can be away a while: what doesn't fit in its queue waits here.
        while !self.composer.outbox.comes_back || self.pending.len() < inbox_api::MAX_REQUESTS {
            let Some((cmd, ask)) = asks.next() else { break };
            if self.submit(cmd, Pending::Compose(ask.clone())).is_none() {
                self.composer.outbox.answer(ask, Err(inbox_api::Fault::Closed), crate::compose::now_ms());
            }
        }
        self.composer.outbox.put_back(asks.collect());
    }

    /// The app is on another Mac's server: the mail on screen stays until it's been read again there,
    /// and what's being written goes along.
    pub(crate) fn moved(&mut self, to: String, now: f64) {
        let from = self.server_now.replace(to.clone());
        let Some(from) = from.filter(|f| *f != to) else { return self.mail.refresh_all() };
        self.moved_at = Some(Instant::now());
        if self.metrics.report {
            eprintln!("inbox: moved to {to} at {} ms", inbox_core::time::now_ms());
        }
        let mac = self.mac_name(&from);
        self.open_request = None;
        // Asked of the other Mac's app: here it may not be for this window to do.
        self.accounts.confirm = None;
        self.native.forget_foreground();
        let fx = self.mail.moved(Some(&from), &mac, &to, now);
        self.mail.say_scopes_again();
        let open_elsewhere = self
            .composer
            .draft
            .as_ref()
            .is_some_and(|d| self.composer.outbox.sending_elsewhere(&d.id).is_some());
        if open_elsewhere {
            self.composer.save_now();
        }
        self.composer.outbox.changed_server(Some(&from), &mac, &to);
        for h in self.composer.outbox.take_began() {
            self.happened(h, now);
        }
        if open_elsewhere
            && let Some(d) = self.composer.draft.as_mut()
            && self.composer.outbox.draft(&d.id).is_none()
        {
            d.went = true;
        }
        self.composer.refresh_server();
        // Where a draft is saved now: on the Mac read through, when it isn't this one.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let own = self.engine.as_ref().and_then(|e| e.links()).and_then(|l| l.own());
            self.composer.saved_on = own.is_some_and(|own| own != to).then(|| self.mac_name(&to));
        }
        if self.composer.draft.is_some() && !open_elsewhere {
            self.composer.save_now();
        }
        self.sync_drafts();
        self.run(fx, None);
        self.accounts.revision += 1;
    }

    /// For a capture: the app moves to another Mac's server (the same engine's, read again).
    pub(crate) fn sample_move(&mut self) {
        self.server_now = Some("s_b81c22d49e0f7751".to_owned());
        self.macs = Some((inbox_api::mesh::MeshView { servers: vec![inbox_api::mesh::ServerView { id: "s_b81c22d49e0f7751".to_owned(), name: "Mac Studio".to_owned(), kind: inbox_api::mesh::ServerKind::Desktop, key: String::new(), version: String::new(), protocol: 1, state: inbox_api::mesh::ServerState::Unreachable, seen_ms: None, addresses: Vec::new() }], ..Default::default() }, 0));
        self.moved("s_4f2a9c1e0b7d6a33".to_owned(), 0.0);
        self.pump();
        self.settle(Duration::from_secs(5));
    }

    fn mac_name(&self, id: &str) -> String {
        let named = |v: &inbox_api::mesh::MeshView| v.servers.iter().find(|s| s.id == id).map(|s| s.name.clone());
        self.macs.as_ref().and_then(|(v, _)| named(v)).or_else(|| self.servers.view.as_ref().and_then(named)).unwrap_or_else(|| crate::words::OTHER_MAC.to_owned())
    }

    /// What only one server could answer, and that went with it: asked again where it's the same one
    /// that came back, else said as it is.
    fn settle_parted(&mut self, now: f64) -> bool {
        let Some(engine) = self.engine.as_ref().filter(|e| e.link() == Some(inbox_client::Link::Open)) else { return false };
        let here = engine.server();
        let parted = std::mem::take(&mut self.parted);
        let any = !parted.is_empty();
        for (at, p) in parted {
            let mac = at.as_deref().map(|a| self.mac_name(a)).unwrap_or_else(|| crate::words::OTHER_MAC.to_owned());
            match p {
                Parted::Mail(req) if at == here => self.mail.unsent(*req),
                Parted::Mail(req) => {
                    let undo = matches!(*req, Req::Undo { .. });
                    let fx = self.mail.answer(*req, Err(Fault::Closed), now);
                    self.run(fx, None);
                    if undo {
                        let fx = self.mail.compose_late_notice(NoticeKind::Failed, crate::words::undo_elsewhere(&mac), None, UndoRef::None, crate::mail::NOTICE_SECS, now);
                        self.run(fx, None);
                    }
                }
                Parted::Compose(ask) if at == here => self.composer.outbox.answer(ask, Err(Fault::Closed), crate::compose::now_ms()),
                Parted::Compose(ask) => self.composer.outbox.parted(ask, at.as_deref(), &mac, crate::compose::now_ms()),
            }
            self.composer.revision += 1;
        }
        if any {
            self.sync_drafts();
        }
        any
    }

    /// What the app's own link says of the Macs, between frames: the account rows' words, and where
    /// the app should be.
    fn macs_tick(&mut self, tx: Option<&mut Tx>, now: f64) -> bool {
        let Some(engine) = self.engine.as_ref().filter(|e| e.remote()) else { return false };
        if self.server_now.is_none() && engine.link() == Some(inbox_client::Link::Open) {
            self.server_now = engine.server();
        }
        let mut changed = false;
        if let Some(v) = engine.mesh()
            && self.macs.as_ref().is_none_or(|(old, _)| *old != v)
        {
            self.macs = Some((v, inbox_core::time::now_ms()));
            self.macs_said = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let (Some(links), Some((v, at))) = (engine.links(), &self.macs) {
            // How many accounts this server's mail has, once its directory is the one on screen.
            if let Some(on) = self.server_now.as_deref()
                && engine.link() == Some(inbox_client::Link::Open)
                && self.mail.directory().ready
                && self.moved_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
            {
                let n = self.mail.directory().accounts.iter().filter(|a| a.info.kind != "synthetic").count();
                if links.counted_as(on) != Some(n) {
                    links.counted(on, n);
                    self.macs_said = None;
                }
            }
            if self.macs_said.is_none_or(|t| t.elapsed() >= Duration::from_secs(10)) {
                self.macs_said = Some(Instant::now());
                let own = links.own().unwrap_or_else(|| v.this.clone());
                self.servers.declined.extend(links.declined());
                self.servers.device = links.device();
                let through = crate::servers::through(v, &own, *at, inbox_core::time::now_ms());
                let name = |id: &str| v.servers.iter().find(|s| s.id == id).map(|s| s.name.clone());
                let leads = v.accounts.iter().filter_map(|a| Some((a.id.clone(), name(a.lead.as_deref().filter(|l| *l != v.this)?)?))).collect();
                self.mail.catching_up = (leads, (v.this != own).then(|| name(&v.this)).flatten());
                // Where a message relayed from here goes: the Mac that fetches its account.
                self.composer.outbox.relays = v.accounts.iter().filter_map(|a| Some((a.id.clone(), name(a.lead.as_deref().filter(|l| *l != own)?)?))).collect();
                let too = crate::servers::sign_in_too(v, &own, &self.servers.declined);
                if through != self.accounts.through || too != self.accounts.sign_in_too {
                    (self.accounts.through, self.accounts.sign_in_too) = (through, too);
                    changed = true;
                }
            }
            changed |= self.toward_tick(now);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = now;
        if self.macs.as_ref().is_some_and(|(v, _)| v.servers.len() > 1)
            && let Some(tx) = tx
        {
            tx.wake_after(Duration::from_secs(2));
        }
        changed
    }

    /// Moving by choice: the new link is made ready while the old one goes on, and taken at a quiet
    /// moment.
    #[cfg(not(target_arch = "wasm32"))]
    fn toward_tick(&mut self, now: f64) -> bool {
        let Some(here) = self.server_now.clone() else { return false };
        let open = self.engine.as_ref().and_then(Mailer::link) == Some(inbox_client::Link::Open);
        if let Some(t) = &mut self.toward {
            while let Some(e) = t.way.try_event() {
                match e {
                    EngineEvent::Ready => t.ready = true,
                    EngineEvent::StartupFailed(_) | EngineEvent::Stopped => t.over = true,
                    _ => {}
                }
            }
            let there = t.way.server();
            if t.over || (t.ready && there.as_deref() != Some(t.to.as_str())) || (!t.ready && t.since.elapsed() >= TOWARD_LIMIT) {
                t.way.shutdown();
                t.over = true;
                // Another try after a while.
                if t.since.elapsed() >= TOWARD_AGAIN {
                    self.toward = None;
                }
                return false;
            }
            if !t.ready || t.way.link() != Some(inbox_client::Link::Open) {
                return false;
            }
            // Still where it should be.
            let wanted = self.engine.as_ref().and_then(Mailer::links).and_then(|l| l.better(&here));
            if wanted.as_deref() != self.toward.as_ref().map(|t| t.to.as_str()) {
                if let Some(t) = self.toward.take() {
                    t.way.shutdown();
                }
                return false;
            }
            if self.composer.draft.is_some() && self.composer.save_if_dirty() {
                self.pump_compose();
            }
            if !open || !self.still() {
                return false;
            }
            let Some(t) = self.toward.take() else { return false };
            self.take_way(t.way, now);
            return true;
        }
        if open
            && let Some(to) = self.engine.as_ref().and_then(Mailer::links).and_then(|l| l.better(&here))
            && let Some(way) = self.engine.as_ref().and_then(|e| e.toward(to.clone()))
        {
            self.toward = Some(Toward { way, to, ready: false, over: false, since: Instant::now() });
        }
        false
    }

    /// Nothing asked and unanswered, nothing to undo on screen, nothing being handed over or signed
    /// in to.
    #[cfg(not(target_arch = "wasm32"))]
    fn still(&self) -> bool {
        let undo = matches!(self.mail.notice(), Notice::Shown { undo, .. } if !matches!(undo, UndoRef::None | UndoRef::GoOn(_) | UndoRef::Reopen(_) | UndoRef::AlwaysFile { .. }));
        self.pending.is_empty() && self.parted.is_empty() && self.mail.idle() && !self.mail.actions_on_the_way() && !undo && self.composer.outbox.quiet() && !self.accounts.form.busy()
    }

    /// The app is on `way` from here; the old one is let go.
    #[cfg(not(target_arch = "wasm32"))]
    fn take_way(&mut self, way: Mailer, now: f64) {
        let Some(to) = way.server() else { return };
        self.outgoing_sub = Some(way.subscribe_outgoing());
        self.repairs = Some(way.subscribe_repair());
        self.repair_sub = Some(way.subscribe_repair());
        self.sign_in_sub = Some(way.subscribe_sign_in());
        self.draft_sub = Some(way.subscribe_drafts());
        self.transfers = Some(way.subscribe_transfers());
        if let Some(old) = self.engine.replace(way) {
            old.shutdown();
        }
        self.asked_of.clear();
        self.moved(to, now);
    }

    /// A file another Mac has for this client: its bytes, then the answer as if it were here.
    #[cfg(not(target_arch = "wasm32"))]
    fn fetch_file(&mut self, req: Req, result: Result<Answer, Fault>) {
        let (Some(links), Some(server)) = (self.engine.as_ref().and_then(Mailer::links).cloned(), self.engine.as_ref().and_then(Mailer::server)) else { return };
        let (Ok(Answer::Attachment(mut f)), Req::Attachment(a)) = (result, &req) else { return };
        let save = match &a.want {
            crate::mail::files::Want::Save(to) => Some(to.clone()),
            _ => None,
        };
        let (done, wake) = (self.carried.0.clone(), self.wake_up());
        let spawned = std::thread::Builder::new().name("inbox-file".into()).spawn(move || {
            let result = crate::mail::files::fetched_to().map_err(|_| Fault::Storage).and_then(|to| {
                links.fetch(&server, &f.path.to_string_lossy(), &to)?;
                if let Some(save) = save {
                    std::fs::copy(&to, &save).map_err(|_| Fault::Storage)?;
                    crate::mail::files::quarantine(&save);
                    f.saved_to = Some(save);
                }
                f.path = to;
                Ok(Answer::Attachment(f))
            });
            let _gone = done.send(Carried::Here(Box::new((req, result))));
            wake();
        });
        if let Err(e) = spawned {
            eprintln!("inbox: file not fetched: {e}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_file(&mut self, draft: String, path: std::path::PathBuf, name: String, mime: Option<String>, p: Pending) {
        let (done, wake) = (self.carried.0.clone(), self.wake_up());
        let spawned = std::thread::Builder::new().name("inbox-file".into()).spawn(move || {
            // Over what a request may carry, it isn't read.
            let bytes = std::fs::metadata(&path).ok().filter(|m| m.len() <= MAX_CARRIED).and_then(|_| std::fs::read(&path).ok());
            let _gone = done.send(Carried::There(Box::new((bytes.map(|bytes| Command::AttachBytes { draft, name, mime: mime.unwrap_or_default(), bytes, id: None }), p))));
            wake();
        });
        if let Err(e) = spawned {
            eprintln!("inbox: file not read: {e}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn carried_tick(&mut self, now: f64, mut tx: Option<&mut Tx>) -> bool {
        let mut any = false;
        while let Ok(c) = self.carried.1.try_recv() {
            any = true;
            match c {
                Carried::Here(here) => {
                    let (req, result) = *here;
                    let fx = self.mail.answer(req, result, now);
                    self.run(fx, tx.as_deref_mut());
                }
                Carried::There(there) => {
                    let (cmd, Pending::Compose(ask)) = *there else { continue };
                    let went = cmd.is_some_and(|c| self.submit_now(c, Pending::Compose(ask.clone())).is_some());
                    if !went {
                        self.composer.outbox.answer(ask, Err(Fault::Full), crate::compose::now_ms());
                        self.composer.revision += 1;
                    }
                }
            }
        }
        any
    }

    /// Asked again when the service comes back, having gone with it unanswered: reads, and
    /// changes that end the same made twice. Not what would take more the second time (a whole
    /// mailbox's change), nor what is sent.
    fn again(req: &Req) -> bool {
        !matches!(
            req,
            Req::ActAll { keys: None, .. }
                | Req::Unsubscribe { .. }
                | Req::RespondInvitation { .. }
                | Req::CloseReader
                | Req::CancelAttachment(_)
                | Req::FindIn { .. }
                | Req::Ai(
                    crate::mail::ai_state::AiReq::RunInbox { .. }
                        | crate::mail::ai_state::AiReq::Retriage { .. }
                        | crate::mail::ai_state::AiReq::KeySet { .. }
                        | crate::mail::ai_state::AiReq::ChatSend(_)
                        | crate::mail::ai_state::AiReq::ComposeFromNotes { .. }
                        | crate::mail::ai_state::AiReq::DeleteRule { .. }
                )
        )
    }

    /// Why the mail's service can't be had, when it can't be started at all.
    fn service_gone(&self) -> Option<String> {
        self.engine.as_ref().filter(|e| e.remote()).and_then(|_| self.service_failure.get())
    }

    /// What went unanswered with the service, once the engine here has its mail: asked of that, as
    /// of a service that came back. Left alone it was waited for to the end of the run, a message at
    /// "Waiting to send" and every later word of its draft kept nowhere. `own`: this Mac's service.
    fn settle_here(&mut self, own: Option<&str>) {
        for (at, p) in std::mem::take(&mut self.parted) {
            let here = own.is_none() || at.is_none() || at.as_deref() == own;
            match p {
                Parted::Mail(req) if here => self.mail.unsent(*req),
                Parted::Mail(req) => {
                    let now = self.mail.last_now();
                    let fx = self.mail.answer(*req, Err(Fault::Closed), now);
                    self.run(fx, None);
                }
                Parted::Compose(ask) if here => self.composer.outbox.answer(ask, Err(Fault::Closed), crate::compose::now_ms()),
                Parted::Compose(ask) => {
                    let mac = at.as_deref().map(|a| self.mac_name(a)).unwrap_or_else(|| crate::words::OTHER_MAC.to_owned());
                    self.composer.outbox.parted(ask, at.as_deref(), &mac, crate::compose::now_ms());
                }
            }
        }
        self.composer.revision += 1;
        self.sync_drafts();
    }

    /// The service couldn't be started and nothing holds the profile: the engine opens it in this
    /// process for the rest of the run, so the mail is here all the same. Settings › Remote access
    /// says why.
    fn take_over(&mut self, why: String) {
        eprintln!("inbox: the service couldn't be started ({why}): the mail is opened in this process");
        let wake = self.wake_up();
        #[cfg(not(target_arch = "wasm32"))]
        let own = self.engine.as_ref().and_then(Mailer::links).and_then(|l| l.own());
        #[cfg(target_arch = "wasm32")]
        let own: Option<String> = None;
        match Mailer::here(&self.profile, self.headless, move || wake()) {
            Ok(m) => {
                self.outgoing_sub = Some(m.subscribe_outgoing());
                self.repairs = Some(m.subscribe_repair());
                self.repair_sub = Some(m.subscribe_repair());
                self.sign_in_sub = Some(m.subscribe_sign_in());
                self.draft_sub = Some(m.subscribe_drafts());
                self.transfers = Some(m.subscribe_transfers());
                self.engine = Some(m);
                self.remote.failed(why);
                self.native.forget_foreground();
                self.mail.say_scopes_again();
                self.open_request = None;
                self.settle_here(own.as_deref());
                self.composer.outbox.comes_back = false;
                self.composer.outbox.relist();
                self.composer.outbox.relist_drafts();
            }
            Err(f) => {
                self.engine = None;
                self.fault = Some(f);
            }
        }
        self.link_away = None;
        self.link_last = inbox_client::Link::Open;
        self.service_stops = false;
        self.accounts.revision += 1;
    }

    /// How the connection to the service stands, between frames: what the engine is told by the
    /// window is said again to one that came back, and the line that says it's away comes after
    /// 3 s.
    fn link_tick(&mut self, tx: &mut Tx) -> bool {
        use inbox_client::Link;
        let Some(link) = self.engine.as_ref().and_then(Mailer::link) else { return false };
        if link == Link::Open {
            if self.link_away.take().is_some() && self.link_opened {
                self.open_request = None;
                self.native.forget_foreground();
                self.mail.say_scopes_again();
                self.composer.outbox.relist();
                self.composer.outbox.relist_drafts();
            }
            self.link_opened = true;
        } else {
            let since = *self.link_away.get_or_insert_with(Instant::now);
            // It was there and can't be started again: waited for no longer (its client ends, and
            // the app takes over).
            if self.link_opened && since.elapsed() >= LINK_GIVE_UP && self.service_failure.get().is_some() {
                if let Some(e) = &self.engine {
                    e.shutdown();
                }
                return false;
            }
            if self.link_opened && since.elapsed() < LINK_GIVE_UP {
                tx.wake_after(LINK_GIVE_UP.saturating_sub(since.elapsed()) + Duration::from_millis(20));
            }
            let left = LINK_QUIET.saturating_sub(since.elapsed());
            if !left.is_zero() {
                tx.wake_after(left + Duration::from_millis(20));
            }
        }
        if link != self.link_last && self.metrics.report {
            eprintln!("inbox: link {link:?}");
        }
        #[cfg(not(target_arch = "wasm32"))]
        if link != self.link_last || self.service_looked.is_none_or(|at| at.elapsed() >= SERVICE_LOOK) {
            self.service_looked = Some(Instant::now());
            self.service_stops = !self.engine.as_ref().is_some_and(Mailer::away) && inbox_server::keeper::ends(&self.profile.path).is_some_and(|ends| ends.count >= inbox_server::keeper::MANY);
        }
        // (The line goes once the service has stood for a while.)
        if self.service_stops {
            tx.wake_after(SERVICE_LOOK);
        }
        self.link_last = link;
        let line = self.link_line();
        std::mem::replace(&mut self.link_said, line) != line
    }

    /// What the window says of a service that has been away more than 3 s.
    pub(crate) fn link_line(&self) -> Option<&'static str> {
        use inbox_client::Link;
        #[cfg(target_arch = "wasm32")]
        if self.updated.as_ref().is_some_and(|u| u.stuck) {
            return Some(crate::words::UPDATED);
        }
        let away = self.link_away.is_some_and(|t| t.elapsed() >= LINK_QUIET);
        if self.engine_ended {
            return Some(crate::words::SERVICE_REFUSED);
        }
        match self.link_last {
            Link::Unauthorized => Some(crate::words::SERVICE_REFUSED),
            // Also in the moments it's there: it won't be for long.
            _ if self.service_stops => Some(crate::words::SERVICE_KEEPS_STOPPING),
            Link::Lost if away => Some(crate::words::RECONNECTING),
            Link::Connecting if away => Some(crate::words::CONNECTING),
            _ => None,
        }
    }

    fn account_name(&self, id: &str) -> String {
        self.mail.directory().account(id).map_or_else(|| id.to_owned(), |a| a.info.name.clone())
    }

    /// Another account a message of `gone`'s can go on from: one that can send, else any of the
    /// person's own. Its id and name.
    fn other_account(&self, gone: &str) -> Option<(String, String)> {
        let own = || self.mail.directory().accounts.iter().filter(|a| a.info.id != gone && a.info.kind != "synthetic" && a.sync != inbox_api::SyncState::Removed);
        own().find(|a| a.rights.can_send).or_else(|| own().next()).map(|a| (a.info.id.clone(), a.info.name.clone()))
    }

    /// An account went (removed here, or by another program): what's being written from it goes on
    /// as a new message of another account's, which is said and asked about before it's sent; its
    /// other drafts went with it, as removing said; nothing of its mail stays open.
    fn account_left(&mut self, account: &str, now: f64) {
        // Adopt any pending `Happened::Began` from `remove_held` -> `take_sending` -> `detach`
        // before taking the open draft, so `taken` matches `self.unsent` and keeps `went = true`.
        for h in self.composer.outbox.take_began() {
            self.happened(h, now);
        }
        let name = self.account_name(account);
        let writing = self.composer.draft.as_ref().is_some_and(|d| d.account == account);
        let elsewhere_open = writing
            && self.composer.draft.as_ref().is_some_and(|d| {
                self.composer.outbox.sending_elsewhere(&d.id).is_some()
                    || self.unsure_left.iter().any(|l| l.id == d.id)
                    || self.may_have_left.iter().any(|l| l.id == d.id)
            });
        let mut taken = if writing { self.composer.take_ended() } else { None }
            .filter(|d| !d.is_empty())
            .map(|mut d| {
                d.went |= elsewhere_open;
                d
            });
        if let Some(t) = &taken
            && self.composer.outbox.sending_elsewhere(&t.id).is_some()
        {
            self.composer.outbox.drop_local(&t.id);
        }
        let other = self.other_account(account);
        let mut unsent = std::mem::take(&mut self.unsent);
        unsent.extend(std::mem::take(&mut self.unsure_left));
        self.taken_back_twins.clear();
        let mut left = std::mem::take(&mut self.may_have_left);
        // (Removed by another program: nobody asked the engine, and what may have gone says so.)
        let (sending, gone) = self.composer.outbox.take_sending(account, crate::compose::now_ms());
        let answer_unsent = std::mem::take(&mut self.answer_unsent) || sending.iter().any(|s| s.answer && !s.in_doubt);
        for s in sending {
            if s.answer {
                if s.in_doubt {
                    left.push(s.draft);
                }
            } else {
                unsent.push(crate::compose::Draft { went: s.draft.went || s.may_have_begun, ..s.draft });
            }
        }
        left.extend(gone);
        unsent.retain(|d| d.account == account);
        if let Some(t) = &mut taken
            && let Some(pos) = unsent.iter().position(|u| u.id == t.id)
        {
            let u = unsent.remove(pos);
            t.went |= u.went;
        }
        left.retain(|d| d.account == account);
        left.extend(unsent.iter().filter(|d| d.went).cloned());
        if let Some(t) = &taken
            && t.went
            && !left.iter().any(|l| l.id == t.id)
        {
            left.push(t.clone());
        }
        self.composer.outbox.account_left(account);
        // What it hadn't sent is kept as the other's drafts, sent by no one.
        let kept = other.as_ref().map_or(0, |(to, _)| {
            let n = unsent.len();
            for d in unsent {
                self.composer.outbox.taken_on(d, to);
            }
            n
        });
        let fx = self.mail.account_left(account);
        self.run(fx, None);
        if writing {
            self.mail.compose_closed();
        }
        if let (Some(d), Some((to, from))) = (taken, other) {
            let d = self.composer.outbox.taken_on(d, &to);
            self.composer.load(d);
            let line = crate::words::fill("{account} was removed. This will go from {from}.", &[("account", &name), ("from", &from)]);
            self.composer.line = Some((line.clone(), false));
            self.composer.asked_from = Some(line);
            self.show_composer(None);
            self.composer.focus(ComposeField::Body);
        }
        self.sync_drafts();
        if self.accounts.detail.as_deref() == Some(account) {
            self.accounts.detail = None;
        }
        let left: Vec<&str> = left.iter().map(|d| d.fields.subject.as_str()).collect();
        let secs = crate::mail::NOTICE_SECS * if left.is_empty() { 1.0 } else { 2.0 };
        let summary = crate::words::account_removed(&name, kept > 0, answer_unsent, &left);
        if *self.mail.overlay() == Overlay::Settings {
            self.accounts.removed_note = Some(summary.clone());
        }
        let fx = self.mail.compose_notice(NoticeKind::Deleted, summary, None, UndoRef::None, secs, now);
        self.run(fx, None);
        self.accounts.revision += 1;
    }

    fn elsewhere_line(&self, sending: &crate::compose::ElsewhereSend) -> String {
        match sending {
            crate::compose::ElsewhereSend::Sending => crate::words::DRAFT_SENDING_ELSEWHERE.to_owned(),
            crate::compose::ElsewhereSend::Scheduled { due_ms } => crate::words::draft_scheduled_elsewhere(&self.mail.clock().when(*due_ms)),
            crate::compose::ElsewhereSend::Maybe => crate::words::MAY_HAVE_GONE.to_owned(),
            crate::compose::ElsewhereSend::Gone => crate::words::DRAFT_ALREADY_SENT_ELSEWHERE.to_owned(),
        }
    }

    fn happened(&mut self, h: crate::compose::Happened, now: f64) {
        use crate::compose::Happened;
        let notice = |s: &mut App, kind, text: &str, undo, secs| {
            let fx = s.mail.compose_notice(kind, text.to_owned(), None, undo, secs, now);
            s.run(fx, None);
        };
        // What came back from the outbox later (a send refused or unclear, a note): it waits
        // behind another action's Undo (docs/style.md, "Notices").
        let late_notice = |s: &mut App, kind, text: &str, undo, secs| {
            let fx = s.mail.compose_late_notice(kind, text.to_owned(), None, undo, secs, now);
            s.run(fx, None);
        };
        match h {
            Happened::Began { local, draft, again } => {
                let own = crate::compose::own_addresses_of(self.mail.directory(), &draft.account);
                let original = std::mem::take(&mut self.composer.original);
                self.composer.adopt(&local, &draft, &own, &original, again);
                self.mail.draft_renamed(&local, &draft.id);
                crate::write::renamed(&mut self.composer, &local, &draft.id);
                // A forward's or a continued draft's files, as the engine has them (5N1): listed
                // now, "Getting it…" while fetched.
                if draft.engine && !draft.fields.attachments.is_empty() {
                    self.composer.apply_files(&draft.id, None, draft.fields.attachments.clone());
                }
                // The engine named the From: its signature, if the person hasn't touched it.
                self.match_signature();
                // A reply the rule left with no one to send to (round 18): the keys go to To, where
                // the person picks who; nothing is said in red.
                let c = &mut self.composer;
                if matches!(draft.mode, Mode::Reply | Mode::ReplyAll) && c.draft.as_ref().is_some_and(|d| d.id == draft.id) && c.tokens(ComposeField::To).is_empty() && c.edit(ComposeField::Body).focused && { let b = c.edit(ComposeField::Body); b.text.trim().is_empty() || b.is_pristine() } {
                    c.edit(ComposeField::Body).focused = false;
                    c.edit(ComposeField::To).focused = true;
                    c.revision += 1;
                }
            }
            Happened::Without { id, words } => {
                if self.composer.draft.as_ref().is_some_and(|d| d.id == id) {
                    self.composer.line = Some((words, false));
                    self.composer.revision += 1;
                } else {
                    self.composer.outbox.tell_later(id, words);
                }
            }
            Happened::NotBegun { local, why } => {
                if self.composer.draft.as_ref().is_some_and(|d| d.id == local) {
                    // Typed since the last save: it stays, whatever became of the engine's draft.
                    self.composer.collect();
                    if let Some(d) = self.composer.draft.clone().filter(|d| !d.is_empty()) {
                        self.composer.outbox.keep_unbegun(&d);
                        self.composer.line = Some((crate::words::NOT_KEPT_YET.to_owned(), true));
                        self.composer.revision += 1;
                        return;
                    }
                    self.composer.draft = None;
                    self.mail.compose_closed();
                }
                notice(self, NoticeKind::Failed, &why, UndoRef::None, crate::mail::NOTICE_SECS);
            }
            Happened::Back(_) if std::mem::take(&mut self.quiet_back) => self.sync_drafts(),
            Happened::Back(d) => {
                if self.composer.draft.is_some() {
                    self.composer.close();
                }
                let (thread, mode) = (d.thread_key(), d.mode);
                self.composer.load(d);
                self.show_composer(thread);
                self.focus_compose(mode);
                self.undo_settled(true, now);
            }
            Happened::Failed(d, why) => {
                // A refused From with no other From to choose (round 18).
                let why = if why == crate::words::SENDER_REFUSED && crate::compose::senders(self.mail.directory(), &d, None).len() <= 1 { crate::words::SENDER_REFUSED_ONE.to_owned() } else { why };
                // It's in Drafts ("Not sent", with why): the person is somewhere else by now, so
                // neither the window nor the keys go to it.
                let subject = crate::compose::named(&d);
                self.mail.send_failed(d.id.clone(), why.clone());
                self.sync_drafts();
                self.composer.revision += 1;
                // One notice takes another's place, so refusals that come together are said together.
                let (ids, said) = &mut self.refused_said;
                if !self.mail.says(said, now) {
                    ids.clear();
                }
                if !ids.contains(&d.id) {
                    ids.push(d.id.clone());
                }
                *said = match ids.len() {
                    1 => subject.map_or_else(|| why.clone(), |s| format!("“{s}”: {why}")),
                    n => crate::words::not_sent(n),
                };
                let (text, ids_said) = (said.clone(), ids.len());
                let way_out = if why == crate::words::SIGN_IN_TO_SEND && ids_said == 1 { UndoRef::SignIn(d.account) } else { UndoRef::None };
                self.say_of_a_send(text, way_out, crate::mail::NOTICE_SECS * 2.0, now);
            }
            Happened::StillNotSent(d, why) => {
                self.mail.send_failed(d.id, why);
                self.sync_drafts();
                self.composer.revision += 1;
            }
            Happened::Unclear(_) => late_notice(self, NoticeKind::Failed, crate::words::SENDING_UNSURE, UndoRef::None, crate::mail::NOTICE_SECS * 2.0),
            Happened::TooLate(_) => notice(self, NoticeKind::Failed, "Too late to undo. It's already being sent.", UndoRef::None, crate::mail::NOTICE_SECS),
            Happened::HeldAgain(out, secs) | Happened::Resumed(out, secs) => notice(self, NoticeKind::Sent, &crate::words::sends_in(secs.ceil() as u64), UndoRef::Send(out), secs),
            Happened::Answered(out, words, secs) => notice(self, NoticeKind::Sent, words, UndoRef::Send(out), secs),
            Happened::TakenBack(eid) => {
                self.mail.invite_taken_back(eid);
                self.undo_settled(true, now);
            }
            Happened::AnswerRefused { eid, subject, why } => {
                self.mail.invite_taken_back(eid);
                self.sync_drafts();
                self.composer.revision += 1;
                late_notice(self, NoticeKind::Failed, &crate::words::answer_refused(&subject, &why), UndoRef::None, crate::mail::NOTICE_SECS * 2.0);
            }
            Happened::AnswerLost { subject } => late_notice(self, NoticeKind::Failed, &crate::words::answer_lost(&subject), UndoRef::None, crate::mail::NOTICE_SECS * 2.0),
            Happened::Note(line) => self.say_of_a_send(line, UndoRef::None, crate::mail::NOTICE_SECS, now),
            Happened::Gone(subject) => self.composer.said = Some(if subject.trim().is_empty() { "Sent".to_owned() } else { format!("Sent: {subject}") }),
            Happened::NeedsSignIn { account, subject } => {
                let words = crate::words::fill("Couldn't send: sign in to {account} again. It's in Sent, under On its way.", &[("account", &self.account_name(&account))]);
                let fx = self.mail.compose_late_notice(NoticeKind::Failed, words, (!subject.trim().is_empty()).then_some(subject), UndoRef::SignIn(account), crate::mail::NOTICE_SECS * 2.0, now);
                self.run(fx, None);
            }
            Happened::Waiting(subject) => self.composer.said = Some(if subject.trim().is_empty() { "Waiting to send".to_owned() } else { format!("Waiting to send: {subject}") }),
            Happened::Files { id, token, list } => self.composer.apply_files(&id, token, list),
            Happened::FileRefused { id, token, fault } => {
                if let Some(words) = self.composer.file_refused(&id, token, &fault) {
                    self.composer.said = Some(words);
                }
            }
            Happened::Line(line) => {
                self.composer.line = Some((line, false));
                self.composer.revision += 1;
            }
            Happened::Server(id, server) => {
                use inbox_api::DraftServer as Ds;
                let open = self.composer.draft.as_ref().is_some_and(|d| d.id == id);
                self.composer.refresh_server();
                match server {
                    // Over the account's 4 MB: said once for this draft, where it's being written.
                    // Never over a line that's already there (a refused send's words come first).
                    Ds::Off { why } if why == "tooLarge" && open && self.composer.line.is_none() && self.composer.told_large.insert(id.clone()) => {
                        self.composer.line = Some((crate::words::DRAFT_TOO_LARGE.to_owned(), false));
                        self.composer.revision += 1;
                    }
                    // The account has no room for it: said the same way.
                    Ds::Off { why } if why == "mailboxFull" && open && self.composer.line.is_none() && self.composer.told_large.insert(id.clone()) => {
                        self.composer.line = Some((crate::words::DRAFT_NO_ROOM.to_owned(), false));
                        self.composer.revision += 1;
                    }
                    // Sent elsewhere (round 15): the engine ended the draft. Open here, the
                    // composer closes on its conversation; not open, it is quietly removed
                    // unless local-only words are kept.
                    Ds::SentElsewhere => {
                        let kept = self.composer.outbox.draft(&id).and_then(|d| d.other.clone());
                        let d = if open { self.composer.take_ended() } else { self.composer.outbox.draft(&id).cloned() };
                        if let Some(d) = d {
                            let thread = if open { d.thread.clone() } else { None };
                            if open {
                                self.mail.compose_closed();
                            }
                            let kept = self.composer.outbox.ended_elsewhere(d, kept).is_some();
                            if open || kept {
                                self.happened(crate::compose::Happened::SentElsewhere { thread, entry: None, kept }, now);
                            } else {
                                self.sync_drafts();
                            }
                        }
                    }
                    // Changed elsewhere: the account's other version fetched now, for the choice.
                    Ds::Conflict { .. } => {
                        if let Some(account) = self.composer.draft.as_ref().filter(|d| d.id == id).map(|d| d.account.clone())
                            && !self.mail.directory().account(&account).is_some_and(crate::accounts::refused)
                        {
                            self.composer.outbox.check_account(&account);
                        }
                    }
                    _ => {}
                }
            }
            Happened::OpenOther { account, entry, conversation } => {
                // This one set aside as it is (it stays in Drafts, changed elsewhere), the other
                // opened in its place.
                self.compose(ComposeAct::Close, None);
                self.run(vec![crate::mail::Effect::ContinueDraft { account, entry, conversation, had_text: false }], None);
            }
            Happened::SentElsewhere { thread, entry: _, kept } => {
                let words = if kept { crate::words::SENT_ELSEWHERE_KEPT } else { crate::words::SENT_ELSEWHERE };
                // A reply closes onto its conversation, where the sent message is; a new message
                // leaves the person where they are (it's in Sent).
                if let Some((account, conversation)) = thread {
                    let fx = self.mail.step(Event::OpenConversation { account, conversation }, 0.0);
                    self.run(fx, None);
                }
                let fx = self.mail.compose_late_notice(NoticeKind::Sent, words.to_owned(), None, UndoRef::None, crate::mail::NOTICE_SECS, now);
                self.run(fx, None);
                self.sync_drafts();
            }
            Happened::ElsewhereSend(id) => {
                // If a simultaneous Send just returned to the composer, drop its stale countdown toast.
                if matches!(self.mail.notice(), Notice::Shown { undo: UndoRef::Send(out), .. } if !self.composer.outbox.outgoing.iter().any(|o| o.id == *out)) {
                    let fx = self.mail.step(Event::DismissNotice, now);
                    self.run(fx, None);
                }
                let open = self.composer.draft.as_ref().is_some_and(|d| d.id == id);
                if open {
                    if self.composer.outbox.sending_elsewhere(&id).is_none()
                        && self.composer.line.as_ref().is_some_and(|(l, _)| {
                            l == crate::words::DRAFT_SENDING_ELSEWHERE
                                || l == crate::words::DRAFT_ALREADY_SENT_ELSEWHERE
                                || l == crate::words::MAY_HAVE_GONE
                                || l.starts_with("Planned for ")
                        })
                    {
                        self.composer.line = None;
                    }
                    self.composer.revision += 1;
                } else if self.composer.outbox.sending_elsewhere(&id).is_some() {
                    // Closed draft sent, planned, or in doubt elsewhere: drop if clean and ask
                    // ListOutgoing again so Scheduled/Sending/Maybe is adopted into the outbox;
                    // dirty drafts stay in `drafts` and show via `waiting_rows`.
                    let account = self.composer.outbox.draft(&id).map(|d| d.account.clone());
                    if self.composer.outbox.drop_if_clean(&id)
                        && let Some(account) = account
                    {
                        self.composer.outbox.refresh_outgoing(&account);
                    }
                    self.sync_drafts();
                }
            }
            Happened::KeptOther(_) => {
                self.composer.line = Some((crate::words::DRAFT_KEPT_OTHER.to_owned(), false));
                self.composer.revision += 1;
            }
        }
    }

    /// The list's Draft marks and the command menu's drafts and unclear sends, from the outbox.
    /// The draft just opened is one a send came back from: why, under it.
    fn say_why_not_sent(&mut self) {
        let Some(id) = self.composer.draft.as_ref().map(|d| d.id.clone()) else { return };
        if let Some(words) = self.composer.outbox.tell(&id) {
            self.composer.line = Some((words, false));
        }
        if let Some(why) = self.mail.draft_failure(&id) {
            self.composer.line = Some((format!("Couldn't send. {why}"), true));
        }
    }

    pub(crate) fn sync_drafts(&mut self) {
        let threads = self.composer.outbox.threads();
        let new = self.composer.outbox.new_drafts().map(|d| (d.id.clone(), d.label())).collect();
        self.mail.set_drafts(threads, new, self.composer.outbox.unclear());
        self.mail.set_waiting_drafts(self.composer.outbox.waiting_rows(), crate::compose::now_ms());
        // Messages on their way, for the rows, Sent and Drafts.
        let sending = self
            .composer
            .outbox
            .outgoing
            .iter()
            .filter_map(|o| {
                let state = match o.state {
                    crate::compose::SendState::Held { .. } => crate::mail::SendingState::Holding,
                    crate::compose::SendState::Relayed { .. } => crate::mail::SendingState::Holding,
                    crate::compose::SendState::Waiting => crate::mail::SendingState::Waiting,
                    crate::compose::SendState::Unclear => crate::mail::SendingState::Unsure,
                    crate::compose::SendState::NotFound => crate::mail::SendingState::NotFound,
                    crate::compose::SendState::Scheduled { .. } => crate::mail::SendingState::Scheduled,
                    crate::compose::SendState::Maybe => crate::mail::SendingState::MaybeSent,
                    _ => return None,
                };
                // Someone only in Cc or Bcc is a recipient too.
                let f = &o.draft.fields;
                let to = [&f.to, &f.cc, &f.bcc].into_iter().find(|l| !l.is_empty()).into_iter().flatten().map(|t| crate::compose::address_of(t).to_owned()).collect::<Vec<_>>().join(", ");
                let waiting = match state {
                    crate::mail::SendingState::MaybeSent => Some(crate::compose::may_have_gone(&o.draft).to_owned()),
                    crate::mail::SendingState::Waiting if let Some(a) = &o.away => Some(crate::words::waiting_from(&a.mac)),
                    crate::mail::SendingState::Waiting if o.draft.engine => Some(o.waits_for(&self.mail)),
                    crate::mail::SendingState::Holding if let crate::compose::SendState::Relayed { mac } = &o.state => Some(crate::words::sending_from(mac)),
                    // A large message going up: how far.
                    crate::mail::SendingState::Holding if o.progress.is_some() => Some(crate::parts::compose::sending_words(o.progress)),
                    // In its hold: the seconds it has left, as its notice counts them (N1).
                    crate::mail::SendingState::Holding => crate::parts::compose::hold_words(&self.mail, o, crate::compose::now_ms()),
                    crate::mail::SendingState::Scheduled => match o.state {
                        crate::compose::SendState::Scheduled { at_ms } => Some(o.away.as_ref().map_or_else(|| crate::words::scheduled_line(&self.mail.clock().when(at_ms)), |a| crate::words::scheduled_from(&a.mac, &self.mail.clock().when(at_ms)))),
                        _ => None,
                    },
                    _ => None,
                };
                let sign_in = o.sign_in(&self.mail);
                let at_ms = match o.state {
                    crate::compose::SendState::Scheduled { at_ms } => Some(at_ms),
                    _ => None,
                };
                Some(crate::mail::Sending { id: o.id, thread: o.draft.thread_key(), to, subject: o.draft.fields.subject.clone(), state, waiting, sign_in, at_ms })
            })
            .collect();
        self.mail.set_sending(sending);
        self.mail.set_sent_files(self.composer.outbox.sent_files().to_vec());
        // The Scheduled place goes once it's empty; a message open there that left closes.
        // Without a frame here, the list takes the keys at the next one (focus_next), not dropped.
        let (focus, fx): (Vec<_>, Vec<_>) = self.mail.settle_scheduled().into_iter().partition(|e| *e == crate::mail::Effect::Focus(crate::mail::FocusTarget::List));
        if !focus.is_empty() {
            self.focus_next = Some(crate::parts::list::KEY.to_owned());
        }
        self.run(fx, None);
    }

    /// "Allow changes" on a read-only Google account: the sign-in sheet, asking Google for
    /// permission to change mail. The change the person tried isn't replayed; they try again.
    /// A label change for the engine (round 5): create, rename, delete, what a delete would do,
    /// and Undo.
    fn label(&mut self, act: crate::mail::LabelAct, tx: Option<&mut Tx>) {
        use crate::mail::LabelAct as L;
        let c = match act.clone() {
            L::Create { account, name } => Command::CreateLabel { account, name },
            L::Rename { account, label, name, .. } => Command::RenameLabel { account, label, name },
            L::Delete { account, label, .. } => Command::DeleteLabel { account, label },
            L::Impact { account, label } => Command::LabelImpact { account, label },
            L::Undo { undo, .. } => Command::UndoLabel(undo),
        };
        if self.submit(c, Pending::Label(act)).is_none() {
            let now = self.mail.last_now();
            let fx = self.mail.step(Event::LabelFailed(crate::words::LABEL_FAILED.into()), now);
            self.run(fx, tx);
        }
    }

    /// The engine's answer to a label change: the notice (with Undo), or why it didn't happen.
    fn label_answer(&mut self, act: crate::mail::LabelAct, result: Result<Answer, Fault>) {
        use crate::mail::LabelAct as L;
        let now = self.mail.last_now();
        let event = match (act, result) {
            (L::Impact { label, .. }, Ok(Answer::LabelImpact { conversations, messages, only_here })) => Event::LabelImpactIs { label, impact: (conversations, messages, only_here) },
            // No count: the question still stands, without it.
            (L::Impact { .. }, _) => return,
            // An undo's notice has no Undo of its own.
            (L::Undo { said, .. }, Ok(Answer::Label { .. })) => Event::LabelDone { text: said, undo: None, undone: String::new(), made: None },
            (act, Ok(Answer::Label { undo, label })) => {
                let made = match &act {
                    L::Create { account, .. } => Some((account.clone(), label)),
                    _ => None,
                };
                Event::LabelDone { text: crate::words::label_done(&act), undo: Some(undo), undone: crate::words::label_undone(&act), made }
            }
            (act, Err(f)) => Event::LabelFailed(crate::words::label_failed(&act, &f)),
            (_, Ok(_)) => return,
        };
        let fx = self.mail.step(event, now);
        self.run(fx, None);
    }

    /// Tells the engine the repair was said (or had nothing to say), once per page.
    fn dismiss_repair(&mut self) {
        if self.repair_dismissed == Some(self.mail.directory().revision) {
            return;
        }
        if self.submit(Command::DismissRepair, Pending::Repair).is_some() {
            self.repair_dismissed = Some(self.mail.directory().revision);
        }
    }

    /// A repair with nothing to say is dismissed at once; mail downloading again once it is
    /// all here (every account's older mail complete and none syncing).
    fn repair_tick(&mut self) {
        use crate::mail::dir::RepairSay;
        let dir = self.mail.directory();
        let done = match &dir.repair {
            RepairSay::Quiet => true,
            // Every account that can download by itself is done. One that needs the person (signed
            // out, a certificate) doesn't hold the line up, or it would come back every launch;
            // one offline or paused for the network does (the line hides while paused).
            RepairSay::Downloading => {
                dir.ready
                    && dir.accounts.iter().filter(|a| a.info.kind != "synthetic" && a.sync != inbox_api::SyncState::SignInNeeded && a.sync != inbox_api::SyncState::Removed && !a.trouble.as_ref().is_some_and(crate::words::trouble_acts)).all(|a| a.backfill == inbox_api::BackfillState::Complete && a.sync == inbox_api::SyncState::Idle)
            }
            _ => false,
        };
        if done {
            self.dismiss_repair();
        }
    }

    /// The folders the writes step offers as an account's Trash or Archive: the person's own
    /// (never the inbox, Sent, Drafts or Spam, also when the server names them only by name),
    /// those named for the role first ("Trash", "Deleted Items"; "Archive").
    fn writes_folders(&self, account: &str, need: &str) -> Vec<(String, String, String)> {
        let last = |name: &str| name.rsplit(['/', '.']).next().unwrap_or(name).to_lowercase();
        const TRASH: &[&str] = &["trash", "deleted", "deleted items", "deleted messages", "bin"];
        const ARCHIVE: &[&str] = &["archive", "archives", "all mail"];
        const OTHER: &[&str] = &["drafts", "draft", "junk", "junk e-mail", "junk email", "spam", "bulk mail", "sent", "sent items", "sent mail", "sent messages", "outbox", "templates"];
        let fits = |n: &str| if need == "trash" { TRASH.contains(&n) } else { ARCHIVE.contains(&n) };
        let mut out: Vec<(bool, String, String)> = self
            .mail
            .directory()
            .boxes
            .iter()
            .filter(|b| b.account == account && crate::mail::dir::Role::of(&b.role) == crate::mail::dir::Role::Other)
            .filter(|b| {
                let n = last(&b.name);
                !OTHER.contains(&n.as_str()) && (fits(&n) || !(TRASH.contains(&n.as_str()) || ARCHIVE.contains(&n.as_str())))
            })
            .map(|b| (!fits(&last(&b.name)), b.id.clone(), b.name.clone()))
            .collect();
        out.sort_by_key(|f| f.0);
        out.into_iter().map(|(_, id, name)| (account.to_owned(), id, name)).collect()
    }

    /// Changes allowed: once the directory brings the account's new rights, the step asks for the
    /// Trash or Archive the engine still lacks (Trash first), or ends: "can change" with Done, or,
    /// where the server can't move mail (no MOVE), that only star and read work here.
    fn writes_settle(&mut self) {
        let Some(w) = self.accounts.writes.as_ref().filter(|w| w.settling > 0) else { return };
        let account = w.account.clone();
        let (chose_trash, chose_archive) = (w.trash.is_some(), w.archive.is_some());
        let rights = self.mail.directory().account(&account).map(|a| a.write_rights.clone());
        let left = w.settling - 1;
        let Some(r) = rights.filter(|r| r.read || r.star || !r.folders.is_empty() || left == 0) else {
            if let Some(w) = self.accounts.writes.as_mut() {
                w.settling = left;
            }
            return;
        };
        let need = if r.folders.is_empty() {
            None
        } else if r.trash.is_none() && !chose_trash {
            Some("trash")
        } else if r.archive.is_none() && !chose_archive {
            Some("archive")
        } else {
            None
        };
        let folders = need.map(|n| self.writes_folders(&account, n)).unwrap_or_default();
        let Some(w) = self.accounts.writes.as_mut() else { return };
        w.settling = 0;
        let focus = if let Some(need) = need {
            w.need = Some(need);
            let first = folders.first().map(|f| format!("writes-folder-{}", f.1));
            self.accounts.folders_of = folders;
            first
        } else {
            w.done = true;
            w.no_move = r.folders.is_empty();
            Some("writes-done".to_owned())
        };
        self.accounts.revision += 1;
        if let Some(key) = focus {
            self.run(vec![crate::mail::Effect::FocusKey(key)], None);
        }
    }

    /// ConfigureImapWrites for an IMAP or Microsoft account, with the folders chosen so far.
    fn configure_writes(&mut self, account: String, chosen: Option<(&'static str, String)>) {
        if account.is_empty() {
            return;
        }
        let mut w = self.accounts.writes.take().filter(|w| w.account == account).unwrap_or_else(|| crate::accounts::WritesAsk { account: account.clone(), ..Default::default() });
        match chosen {
            Some(("trash", id)) => w.trash = Some(id),
            Some((_, id)) => w.archive = Some(id),
            None => {}
        }
        w.need = None;
        w.failed = None;
        w.request = self.submit(Command::ConfigureImapWrites { account: account.clone(), archive: w.archive.clone(), trash: w.trash.clone() }, Pending::Writes(account));
        if w.request.is_none() {
            w.failed = Some(crate::mail::dir::sentence(Fault::Full).to_owned());
        }
        self.accounts.writes = Some(w);
        self.accounts.revision += 1;
    }

    fn allow_changes(&mut self, account: String) {
        if self.accounts.form.busy() {
            return;
        }
        // An IMAP or Microsoft account: the step that lets Inbox change its mail on the server.
        if self.mail.directory().account(&account).is_some_and(|a| a.info.kind != "google") {
            self.accounts.allowing = Some(account.clone());
            self.accounts.writes = None;
            if !matches!(self.mail.overlay(), Overlay::AddAccount { .. }) {
                let before = self.mail.overlay().clone();
                let fx = self.mail.step(Event::AddAccount, 0.0);
                self.run(fx, None);
                self.overlay_moved(&before);
            }
            // Already changing mail, a folder missing ("Choose a folder…"): straight to the question.
            let writes = self.mail.directory().account(&account).is_some_and(|a| {
                let r = crate::mail::dir::Rights::of(a);
                r.archive || r.trash || r.star || r.read
            });
            if writes {
                self.configure_writes(account, None);
                return;
            }
            self.run(vec![crate::mail::Effect::FocusKey("allow-writes".to_owned())], None);
            self.accounts.revision += 1;
            return;
        }
        self.accounts.form = crate::accounts::Form { kind: crate::accounts::Kind::Google, modify: Some(account), ..Default::default() };
        let before = self.mail.overlay().clone();
        let fx = self.mail.step(Event::AddAccount, 0.0);
        self.run(fx, None);
        self.overlay_moved(&before);
        self.accounts.revision += 1;
    }

    fn sign_in(&mut self) {
        if self.accounts.form.busy() {
            return;
        }
        let paste = self.engine.as_ref().is_some_and(Mailer::remote_sign_in);
        // A tab opens only inside the press that asks; the page's address comes later.
        #[cfg(target_arch = "wasm32")]
        crate::web::hold_tab();
        // Signing an account in again with another of the person's clients: the engine moves it
        // (a new consent on Google's page; the account keeps its mail).
        if let Some(account) = self.reauth_account()
            && let Some(chosen) = self.accounts.form.client.clone().filter(|c| *c != crate::clients::LEGACY)
            && self.accounts.clients.client_of(account).is_none_or(|own| own.id != chosen)
        {
            let account = account.info.id.clone();
            match self.submit(Command::MoveGoogleAccount { account, client: chosen, paste }, Pending::Add) {
                Some(id) => {
                    self.accounts.form.request = Some(id);
                    self.accounts.form.status = Status::Opening;
                }
                None => self.accounts.form.status = Status::Failed(Fault::Full),
            }
            return;
        }
        if let Some(account) = self.accounts.form.modify.clone() {
            match self.submit(Command::AuthorizeGoogleModify { account, paste }, Pending::Add) {
                Some(id) => {
                    self.accounts.form.request = Some(id);
                    self.accounts.form.status = Status::Opening;
                }
                None => self.accounts.form.status = Status::Failed(Fault::Full),
            }
            return;
        }
        // A Microsoft address: the engine's sign-in with the person's registration (the same
        // browser flow as Google's), named by the address.
        if self.accounts.form.kind == crate::accounts::Kind::Microsoft {
            let address = self.accounts.form.address.text.trim().to_owned();
            let Some(app) = self.accounts.ms_app.clone() else { return };
            self.accounts.known_at_add = self.mail.directory().accounts.iter().map(|a| a.info.id.clone()).collect();
            self.accounts.typed_at_add = address.clone();
            self.accounts.ms_adding = Some((address.clone(), app.client_id.clone()));
            let mut input = crate::microsoft::input(self.accounts.form.reauth_id.as_deref().unwrap_or(&address), &app, self.profile.fixture);
            input.paste = paste;
            match self.submit(Command::Add(AccountInput::Microsoft(input)), Pending::Add) {
                Some(id) => {
                    self.accounts.form.request = Some(id);
                    self.accounts.form.status = Status::Opening;
                }
                None => self.accounts.form.status = Status::Failed(Fault::Full),
            }
            self.accounts.revision += 1;
            return;
        }
        // The accounts before this sign-in: the one it adds is the one not among them, even when
        // it's in the directory before the add answers (6W5).
        self.accounts.known_at_add = self.mail.directory().accounts.iter().map(|a| a.info.id.clone()).collect();
        self.accounts.typed_at_add = self.accounts.form.address.text.trim().to_owned();
        self.accounts.client_at_add = self.accounts.form.client.clone();
        let taken: Vec<String> = self.mail.directory().accounts.iter().filter(|a| a.info.kind != "synthetic").flat_map(|a| [a.info.name.clone(), a.info.id.clone()]).collect();
        // Debug builds: a sign-in that fails with a named Google setup problem, to see its words
        // and next steps before the engine names them (INBOX_DEBUG_SIGNIN_FAULT=apiDisabled…).
        #[cfg(debug_assertions)]
        if let Ok(want) = std::env::var("INBOX_DEBUG_SIGNIN_FAULT")
            && let Some(reason) = crate::words::CLIENT_REASONS.iter().find(|r| **r == want)
        {
            self.accounts.form.status = Status::Failed(Fault::Provider(inbox_api::ProviderFailure { kind: inbox_api::FailureKind::Permission, status: Some(403), reason, domain: "google", retry_after: None }));
            self.accounts.revision += 1;
            self.focus_fix();
            return;
        }
        let base = inbox_api::lab_var!("INBOX_GOOGLE_API_BASE").ok().filter(|_| self.profile.fixture);
        // One of the person's own clients (the engine's), or the development client's file.
        let client = self.sign_in_client();
        let input = match client {
            // The client this build carries: named to the engine as its configuration.
            Some(c) if c == crate::clients::BUILT_IN && !paste => self.accounts.form.google_input(&taken, Some(std::path::Path::new(crate::clients::BUILT_IN)), base).map(AccountInput::Google),
            Some(c) if c != crate::clients::LEGACY => self.accounts.form.google_input(&taken, Some(std::path::Path::new("")), base).map(|g| AccountInput::GoogleClient(inbox_api::GoogleClientInput { name: g.name, client: c, api_base: g.api_base, paste })),
            _ => {
                let config = self.accounts.clients.legacy_config().map(std::path::Path::to_path_buf);
                self.accounts.form.google_input(&taken, config.as_deref(), base).map(AccountInput::Google)
            }
        };
        match input {
            Err((field, why)) => self.accounts.form.status = Status::Incomplete(field, why),
            Ok(input) => match self.submit(Command::Add(input), Pending::Add) {
                Some(id) => {
                    self.accounts.form.request = Some(id);
                    self.accounts.form.status = Status::Opening;
                }
                None => self.accounts.form.status = Status::Failed(Fault::Full),
            },
        }
    }

    /// Where the Google sign-in client configuration is, if this computer has one:
    /// INBOX_GOOGLE_OAUTH_CONFIG; else the path in the settings file (if a file is there); else
    /// the development default `~/.config/inbox-dev/google-oauth.env` (if it's there). Only
    /// whether a file exists is checked; the engine is the one that reads it. A fixture profile
    /// (every automated run) never falls back to the development default, so a test never hands
    /// the engine a real configuration.
    fn google_config(&self) -> Option<std::path::PathBuf> {
        if let Some(path) = inbox_api::lab_var_os!("INBOX_GOOGLE_OAUTH_CONFIG").filter(|p| !p.is_empty()) {
            return Some(path.into());
        }
        if let Some(saved) = self.google_saved.clone().filter(|p| p.is_file()) {
            return Some(saved);
        }
        if self.profile.fixture {
            return None;
        }
        Some(crate::store::expand_home("~/.config/inbox-dev/google-oauth.env")).filter(|p| p.is_file())
    }

    /// The person's clients, asked of the engine (and the development client's file placed).
    fn load_clients(&mut self) {
        if !self.accounts.clients.asked {
            let legacy = if self.engine.as_ref().is_some_and(Mailer::remote_sign_in) { None } else { self.google_config() };
            self.accounts.clients.place(&self.profile.path, legacy);
            self.accounts.clients.replace(&[], Vec::new(), Vec::new());
        }
        self.list_clients();
    }

    /// The client this sign-in uses: the one chosen on the step, else (signing in again) the
    /// account's own.
    fn sign_in_client(&self) -> Option<String> {
        if let Some(c) = &self.accounts.form.client {
            return Some(c.clone());
        }
        let a = self.reauth_account()?;
        if a.google_built_in { return Some(crate::clients::BUILT_IN.to_owned()); }
        self.accounts.clients.client_of(a).map(|c| c.id.clone())
    }

    /// Notes whether Google sign-in can start here, for the form to say so before it's pressed.
    fn check_google(&mut self) {
        self.load_clients();
        let ready = match self.sign_in_client() {
            Some(c) if c == crate::clients::LEGACY => self.accounts.clients.legacy_config().is_some(),
            Some(_) => true,
            None => false,
        } || self.accounts.form.modify.is_some();
        if self.accounts.google_ready != ready {
            self.accounts.google_ready = ready;
            self.accounts.revision += 1;
        }
    }

    /// A test's stand-in browser left the address it ended up on: it goes into the paste field
    /// as the person would paste it. Fixture profiles only.
    fn fixture_paste(&mut self) {
        if !self.profile.fixture || self.accounts.form.status != Status::Paste {
            return;
        }
        let Some(file) = fixture_browser().map(|d| d.join("redirect-url")) else { return };
        if let Ok(text) = std::fs::read_to_string(&file) {
            let _removed = std::fs::remove_file(&file);
            self.accounts.form.redirect.replace_text(text.trim().to_owned());
            self.accounts.revision += 1;
        }
    }

    pub(crate) fn submit(&mut self, c: Command, p: Pending) -> Option<u64> {
        // A file named by its path here is sent to another Mac as its bytes.
        #[cfg(not(target_arch = "wasm32"))]
        if let Command::AttachFile { draft, path, name, mime } = &c
            && self.engine.as_ref().is_some_and(Mailer::away)
        {
            self.read_file(draft.clone(), path.clone(), name.clone(), mime.clone(), p);
            return Some(0);
        }
        self.submit_now(c, p)
    }

    fn submit_now(&mut self, c: Command, p: Pending) -> Option<u64> {
        if let Some(id) = self.played(&c) {
            self.pending.insert(id, p);
            return Some(id);
        }
        let engine = self.engine.as_mut()?;
        let pinned = pinned(&c).then(|| engine.server());
        let signs_in = matches!(c, Command::Add(_) | Command::AuthorizeGoogleModify { .. });
        let id = engine.submit(c).ok()?;
        // Progress comes from the same service that started this sign-in.
        if signs_in {
            self.sign_in_sub = Some(engine.subscribe_sign_in());
        }
        if let Some(at) = pinned {
            self.asked_of.insert(id, at);
        }
        self.pending.insert(id, p);
        Some(id)
    }

    /// The test certificate authority a fixture profile trusts for a loopback server, from
    /// INBOX_FIXTURE_CA; never read for the real profile.
    fn fixture_ca(&self) -> Option<std::path::PathBuf> {
        if !self.profile.fixture {
            return None;
        }
        inbox_api::lab_var_os!("INBOX_FIXTURE_CA").map(std::path::PathBuf::from)
    }

    fn account_answer(&mut self, p: Pending, id: u64, result: Result<Answer, Fault>) {
        if matches!(p, Pending::Repair) {
            return;
        }
        if let Pending::LookedForAddresses(account) = p {
            return self.looked_for_addresses(account, if let Ok(Answer::SuggestedAddresses(list)) = result { list } else { Vec::new() });
        }
        if let Pending::LateAddresses(account) = p {
            if let Ok(Answer::SuggestedAddresses(list)) = result {
                self.late_addresses(account, &list);
            }
            return;
        }
        if let Pending::SuggestedAddresses(account) = p {
            if let Ok(Answer::SuggestedAddresses(list)) = result
                && self.accounts.own.account == account
            {
                // Asked about on its page now, or nothing is left to ask.
                if list.is_empty() {
                    self.nothing_to_ask(&account);
                } else if self.accounts.detail.as_ref() == Some(&account) {
                    self.addresses_answered(&account);
                }
                self.accounts.own.suggested = list.into_iter().map(|s| crate::accounts::Offered::found(s, false)).collect();
                self.accounts.revision += 1;
            }
            return;
        }
        if matches!(p, Pending::DefaultFrom) {
            self.mail.want_directory();
            self.pump();
            if let Err(f) = result {
                let now = self.mail.last_now();
                let fx = self.mail.compose_notice(NoticeKind::Failed, crate::mail::dir::sentence(f).to_owned(), None, UndoRef::None, crate::mail::NOTICE_SECS, now);
                self.run(fx, None);
            }
            return;
        }
        if let Pending::Writes(account) = p {
            if !self.accounts.writes.as_ref().is_some_and(|w| w.account == account && w.request == Some(id)) {
                return;
            }
            // The engine refused for want of a Trash or Archive folder: asked in the same step.
            // (Allowed, the step asks for what's still missing once the new rights arrive:
            // writes_settle.)
            let need = match &result {
                Err(Fault::Provider(p)) if p.reason == "noTrashFolder" => Some("trash"),
                Err(Fault::Provider(p)) if p.reason == "noArchiveFolder" => Some("archive"),
                _ => None,
            };
            let folders = need.map(|n| self.writes_folders(&account, n)).unwrap_or_default();
            let Some(w) = self.accounts.writes.as_mut() else { return };
            w.request = None;
            if let Some(need) = need {
                w.need = Some(need);
                let first = folders.first().map(|f| format!("writes-folder-{}", f.1));
                self.accounts.folders_of = folders;
                if let Some(key) = first {
                    self.run(vec![crate::mail::Effect::FocusKey(key)], None);
                }
            } else {
                match result {
                    Ok(_) => {
                        // On: what the account can change now comes with the directory; the step
                        // waits for it (writes_settle) to ask for a missing Trash or Archive, or
                        // to say the server can't move mail.
                        w.settling = 600;
                        self.mail.want_directory();
                        self.pump();
                    }
                    Err(f) => w.failed = Some(crate::mail::dir::sentence(f).to_owned()),
                }
            }
            self.accounts.revision += 1;
            return;
        }
        if let Pending::Adopt(account) = p {
            self.accounts.adopting.retain(|a| *a != account);
            self.accounts.adopt_failed = result.is_err().then_some(account);
            self.accounts.revision += 1;
            self.mail.want_directory();
            self.pump();
            return;
        }
        let was = self.accounts.form.status;
        // An add answered (added, refused, or another account): nothing waits on the browser.
        let add = matches!(p, Pending::Add | Pending::Redirect);
        if let Pending::Client(ask) = p {
            self.client_answer(ask, id, result);
        } else {
            self.account_answer_inner(p, id, result);
        }
        if self.accounts.form.status != was {
            self.focus_fix();
        }
        if add || std::mem::take(&mut self.ms_dirty) {
            self.save_panes();
        }
    }

    fn account_answer_inner(&mut self, p: Pending, id: u64, result: Result<Answer, Fault>) {
        if matches!(p, Pending::FollowUp | Pending::FollowUps) {
            self.followup_answer(p, result);
            return;
        }
        if matches!(p, Pending::Quiet | Pending::QuietList) {
            self.quiet_answer(p, result);
            return;
        }
        if matches!(p, Pending::Snoozes) {
            self.snoozes_answer(result);
            return;
        }
        if let Pending::Rule(ask) = p {
            self.rule_answer(ask, result);
            return;
        }
        if matches!(p, Pending::OpenCode | Pending::OpenCodeStatus) {
            // A refusal the engine couldn't ask its server about (closed, a full disk): the
            // button is free again and the row says nothing more than it knows.
            let asked = matches!(p, Pending::OpenCode);
            match result {
                Ok(Answer::OpenCode(status)) => self.mail.set_opencode(status),
                _ => {
                    self.mail.opencode_mut().busy = false;
                    self.mail.opencode_mut().starting = false;
                    self.mail.opencode_mut().probed = true;
                }
            }
            // Connected or not any more: the models to pick from, and what the settings say now.
            if asked {
                use crate::mail::ai_state::AiReq;
                self.mail.ai.ask(AiReq::ConfigGet);
                if self.mail.ai.config.as_ref().is_some_and(|c| c.provider == inbox_api::AiProviderId::OpenCode) {
                    self.mail.ai.ask(AiReq::FetchModels { provider: inbox_api::AiProviderId::OpenCode, force_refresh: true });
                }
                self.pump();
            }
            return;
        }
        if let Pending::Label(act) = p {
            self.label_answer(act, result);
            return;
        }
        // What the address is: the step it leads to.
        // What an address is, asked as it was typed: kept for Continue, and the sheet shows whose
        // it is (magic_tick). Continue waiting on it takes it as Discover's answer.
        if matches!(p, Pending::Peek) {
            let f = &mut self.accounts.form;
            let mine = f.lookup.as_ref().is_some_and(|l| l.request == Some(id));
            if !mine && f.request != Some(id) {
                return;
            }
            let address = f.lookup.take().map_or_else(|| f.address.text.trim().to_ascii_lowercase(), |l| l.address);
            if let Ok(Answer::DiscoveredAccount { discovery, google_clients }) = &result
                && discovery.reason != Some("invalidAddress")
            {
                f.peeked = Some(crate::accounts::Peeked { address, answer: discovery.clone(), fits: Some(google_clients.iter().map(|g| g.client.id.clone()).collect()) });
            }
            self.accounts.animate = true;
            self.accounts.revision += 1;
            if self.accounts.form.request != Some(id) {
                return;
            }
        }
        if matches!(p, Pending::Discover | Pending::Peek) {
            if self.accounts.form.request != Some(id) {
                return;
            }
            self.accounts.form.request = None;
            let address = self.accounts.form.address.text.trim().to_owned();
            // The person's clients that fit a Google address: an internal one of its
            // organisation first, then external ones; none fits: a client is needed.
            let (d, fits) = match result {
                Ok(Answer::DiscoveredAccount { discovery, google_clients }) => (discovery, Some(google_clients.into_iter().map(|f| f.client.id).collect::<Vec<_>>())),
                Ok(Answer::Discovered(d)) => (d, None),
                // There was no network to ask.
                Err(Fault::Offline) => {
                    self.accounts.form.status = Status::Failed(Fault::Offline);
                    self.accounts.revision += 1;
                    return;
                }
                // No answer at all: from the domain alone.
                _ => (inbox_api::Discovery {
                    address: address.clone(),
                    provider: inbox_api::ProviderKind::Unknown,
                    provider_name: None,
                    provider_id: None,
                    sign_in: inbox_api::SignIn::Password { app_password: None },
                    imap: Vec::new(),
                    smtp: Vec::new(),
                    source: inbox_api::DiscoverySource::Guess,
                    smtp_source: None,
                    complete: false,
                    reason: Some("timeout"),
                },
                None),
            };
            self.accounts.fits = fits.clone();
            if d.reason != Some("invalidAddress") {
                self.accounts.form.peeked = Some(crate::accounts::Peeked { address: address.to_ascii_lowercase(), answer: d.clone(), fits });
            }
            // An answer, not the person: the step it leads to still moves.
            self.accounts.animate = true;
            self.discovered(d);
            return;
        }
        // A server draft continued: the composer takes it as it takes any draft the engine
        // hands back (its Ask::Get), and it opens where it belongs. Refused (its text isn't
        // here yet, a read-only account): its conversation opens, as before.
        if let Pending::Continue { account, conversation, had_text } = p {
            match result {
                // A draft whose text didn't come with it (the row showed some): opening it would
                // put an empty message where the person's was, so its conversation opens instead.
                Ok(Answer::Draft(d)) if had_text && d.authored_body().trim().is_empty() => {
                    eprintln!("inbox: a continued draft came back without its text; showing its conversation");
                    self.not_continued(account, conversation);
                }
                Ok(Answer::Draft(mut d)) => {
                    let id = d.id.clone();
                    // The engine's continued draft needn't name its conversation; its Drafts row
                    // did, and the composer files a reply by it.
                    // A new message opens in the pane (its row named only its own one-message
                    // thread); a reply in its conversation.
                    let new = matches!(d.mode, inbox_api::ComposeMode::New);
                    let conversation = if new { None } else { d.thread.clone().or(conversation) };
                    d.thread.clone_from(&conversation);
                    self.composer.outbox.answer(crate::compose::Ask::Get, Ok(Answer::Draft(d)), crate::compose::now_ms());
                    // Opened from the account: these words are the account's.
                    self.composer.outbox.from_account(&id);
                    self.composer.revision += 1;
                    self.sync_drafts();
                    let fx = self.mail.step(Event::OpenOwnDraft { id, account, conversation }, 0.0);
                    self.run(fx, None);
                }
                _ => self.not_continued(account, conversation),
            }
            return;
        }
        // A prepared account: add it, or (called off meanwhile) let it go.
        if matches!(p, Pending::Prepare) {
            let mine = self.accounts.form.request == Some(id);
            match result {
                Ok(Answer::Prepared(ticket)) if mine => match self.submit(Command::AddPrepared(ticket), Pending::Add) {
                    Some(next) => {
                        self.accounts.form.request = Some(next);
                        self.accounts.form.status = Status::Adding;
                    }
                    None => self.accounts.form.status = Status::Failed(Fault::Full),
                },
                Ok(Answer::Prepared(ticket)) => {
                    let _ = self.submit(Command::DiscardPrepared(ticket), Pending::Discard);
                }
                Err(f) if mine => {
                    self.accounts.form.request = None;
                    self.accounts.form.status = Status::Failed(f);
                    self.focus_fix();
                }
                _ => {}
            }
            self.accounts.revision += 1;
            return;
        }
        let form = &mut self.accounts.form;
        match p {
            Pending::Password if form.request == Some(id) => {
                form.request = None;
                match result {
                    Ok(_) => {
                        // "Sign in again" about it has had its way.
                        if let Some(account) = form.reauth_id.clone() {
                            let now = self.mail.last_now();
                            let fx = self.mail.trouble_gone(Some(&account), now);
                            self.run(fx, None);
                        }
                        self.close_form();
                    }
                    Err(f) => {
                        form.status = Status::Failed(f);
                        form.password.focused = true;
                    }
                }
            }
            Pending::Redirect => {
                // The add the address belongs to reports how the sign-in went.
                if let Err(f) = result
                    && form.status == Status::Finishing
                {
                    form.request = None;
                    form.status = Status::Failed(f);
                    self.focus_fix();
                }
            }
            Pending::Add if form.request == Some(id) => {
                form.request = None;
                match result {
                    // Google signed in as another address than the one typed: nothing kept yet;
                    // "You signed in as X, not Y" with Keep and Sign in again (6W5, the engine's
                    // SignedInAs).
                    Ok(Answer::SignedInAs { request, address, asked }) => {
                        form.status = Status::Editing;
                        // Already here: Keep would only be refused (7R4).
                        self.accounts.other_here = self.mail.directory().accounts.iter().any(|a| a.info.address.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(&address)) || a.info.name.eq_ignore_ascii_case(&address));
                        self.accounts.other_reauth = form.reauth.is_some();
                        self.accounts.other = Some((request, address, asked));
                        self.sheet_for_step();
                        // The keys on signing in as the address typed (what was asked for).
                        self.run(vec![crate::mail::Effect::FocusKey("sign-in-again".to_owned())], None);
                    }
                    Ok(_) => {
                        // Added: the form is done with once the account's mail is here
                        // (added_tick).
                        let kind = form.kind;
                        let modifying = form.modify.is_some() || form.reauth.is_some();
                        let unnamed = form.name.text.trim().is_empty();
                        let typed = form.address.text.trim().to_owned();
                        form.status = Status::Adding;
                        // An account added: the first run is over (its sheet doesn't open again by
                        // itself).
                        if !self.welcomed {
                            self.welcomed = true;
                            self.ms_dirty = true;
                        }
                        self.just_added = true;
                        // A Microsoft account: remembered with its registration by its id, once
                        // the directory lists it (ms_resolve).
                        if kind == crate::accounts::Kind::Microsoft
                            && let Some((name, app)) = self.accounts.ms_adding.take()
                        {
                            self.accounts.ms_unresolved = Some((name, app, self.accounts.known_at_add.clone()));
                        }
                        if modifying {
                            self.accounts.form = crate::accounts::Form { kind, ..Default::default() };
                            self.close_form();
                        } else {
                            let google = kind == crate::accounts::Kind::Google;
                            let name = (kind == crate::accounts::Kind::Imap && unnamed && !typed.is_empty()).then_some(typed);
                            self.accounts.added = Some(crate::accounts::Added { known: std::mem::take(&mut self.accounts.known_at_add), google, name, by_address: google && unnamed, since: Instant::now(), shown: false });
                            // (Not one added from Settings over the setup, which has begun.)
                            self.onboard.added_here = self.onboard.on_its_pages();
                            self.added_tick();
                        }
                    }
                    Err(f) => form.status = Status::Failed(f),
                }
            }
            Pending::Role(account) => {
                self.mail.want_directory();
                if let Err(f) = result {
                    self.not_done(account, "That change wasn't saved.", f);
                }
            }
            Pending::OwnAddress(account) => {
                self.mail.want_directory();
                // Taken or refused, what is left to ask about is read again.
                if self.accounts.detail.as_ref() == Some(&account) {
                    self.ask_own_addresses(account.clone());
                }
                if !self.step_answered(&account, &result)
                    && let Err(f) = result
                {
                    self.not_done(account, crate::words::OWN_ADDRESS_NOT_SAVED, f);
                }
            }
            Pending::Rename(account) => {
                if let Err(f) = result {
                    self.not_done(account, "Couldn't rename the account.", f);
                }
            }
            Pending::Sync(account) => {
                self.accounts.busy.retain(|a| *a != account);
                self.accounts.failed.retain(|(a, _)| *a != account);
                // Stale: the account was removed (or the check replaced) while it ran.
                if let Err(f) = result
                    && !matches!(f, Fault::Stale)
                {
                    // A write that failed may mean the disk is full: the directory says so.
                    if f == Fault::Storage {
                        self.mail.want_directory();
                    }
                    self.accounts.failed.push((account, f));
                } else if self.mail.directory().disk_full {
                    self.mail.want_directory();
                }
            }
            Pending::TakenBack(d) => {
                match result {
                    // (One sent a second time: the first may have gone.)
                    Ok(Answer::Draft(back)) => {
                        if d.pending() && back.id != d.id {
                            self.taken_back_twins.push((d.id.clone(), back.id));
                        }
                        self.unsent.push(crate::compose::Draft { went: d.went || back.went.is_some(), ..*d });
                    }
                    // (An answer to an invitation: that offers its answers again.)
                    Ok(Answer::Undone) => self.answer_unsent = true,
                    Ok(_) | Err(_) if d.pending() => self.unsent.push(crate::compose::Draft { went: true, ..*d }),
                    Ok(_) | Err(_) => self.may_have_left.push(*d),
                }
                self.asked_back = self.asked_back.saturating_sub(1);
                if self.asked_back == 0
                    && let Some((account, f)) = self.not_begun.take()
                {
                    self.not_removed(account, f);
                }
            }
            Pending::Remove(account) => {
                self.accounts.removing.retain(|a| *a != account);
                if let Err(f) = result {
                    self.not_removed(account, f);
                } else {
                    self.forget_addresses(&account);
                    // A Microsoft account's registration goes with it.
                    if self.accounts.ms_accounts.iter().any(|(x, _)| *x == account) {
                        self.accounts.ms_accounts.retain(|(x, _)| *x != account);
                        let ids = self.accounts.ms_accounts.iter().map(|(x, _)| x.clone()).collect();
                        self.mail.set_microsoft(ids);
                        self.ms_dirty = true;
                    }
                    self.list_clients();
                }
            }
            _ => {}
        }
        self.accounts.revision += 1;
    }
    /// A contributed command (contributed.rs) pressed, for these conversations.
    fn contributed(&mut self, id: &str, keys: Vec<inbox_api::Key>, tx: Option<&mut Tx>) {
        use crate::contributed::Press;
        let Some(entry) = crate::contributed::find(id) else { return };
        match entry.press {
            Press::Action(action) => {
                let wake = self.wake_up();
                if let Some(said) = self.agents.run(&action, &keys, &self.profile.path, &wake) {
                    self.agents_ran(said, tx);
                }
            }
            Press::Event(event) => match tx {
                Some(tx) => self.send(event(&keys), tx),
                None => self.step(event(&keys)),
            },
            Press::Call(call) => {
                if let Some(tx) = tx {
                    call(self, &keys, tx);
                }
            }
        }
    }

    /// An action's answer: what it copies goes on the clipboard, and its line is the notice, as
    /// the service wrote it.
    pub(crate) fn agents_ran(&mut self, ran: crate::agents::Ran, mut tx: Option<&mut Tx>) {
        if let (Some(text), Some(tx)) = (ran.copy, tx.as_deref_mut()) {
            tx.copy(text);
        }
        if ran.result.trim().is_empty() {
            return;
        }
        let (kind, secs) = if ran.ok { (NoticeKind::Info, 5.0) } else { (NoticeKind::Failed, 10.0) };
        // The person's own press's answer: it doesn't wait behind an Undo.
        let fx = self.mail.compose_own_notice(kind, ran.result, None, UndoRef::None, secs, self.mail.last_now());
        self.run(fx, tx);
    }
}

/// An account's mail was looked at for other addresses of the person's: how things stood then.
struct Looked {
    /// All of its mail was here.
    whole: bool,
    /// The addresses it had, and the list of accounts that said so.
    own: Vec<String>,
    revision: u64,
    at: Instant,
}
impl Looked {
    /// While it's asked about, what may have been answered elsewhere is looked at this often at most.
    const AGAIN: Duration = Duration::from_secs(60);
}

/// The step after adding an account couldn't keep its answer.
fn not_saved(f: Fault) -> String {
    format!("{} {}", crate::words::OWN_ADDRESS_NOT_SAVED, crate::mail::dir::sentence(f))
}

impl Host for App {
    fn mail(&self) -> &Mail {
        &self.mail
    }
    fn html(&self) -> &Html {
        &self.html
    }
    fn composer(&self) -> &Composer {
        &self.composer
    }
    fn compose_mut(&mut self) -> &mut Composer {
        &mut self.composer
    }
    fn compose_edit(&mut self, field: ComposeField) -> &mut TextEdit {
        self.composer.edit(field)
    }
    fn compose_edited(&mut self, field: ComposeField, tx: &mut Tx) {
        // Undo goes back a word at a time: a space or line typed ends the step.
        if matches!(field, ComposeField::Body | ComposeField::Quote | ComposeField::Subject) {
            let e = self.composer.edit(field);
            if e.anchor == e.focus && e.text.get(..e.focus).is_some_and(|t| t.ends_with(char::is_whitespace)) {
                e.break_history_group();
            }
        }
        self.composer.edited(field);
        if field == ComposeField::Body {
            crate::write::typed(&mut self.composer);
            self.composer.snippet_pick.at = 0;
        }
        // Writing in the message's last paragraph: its end comes into view with each edit, so the
        // line being written shows above Send (Rune's caret follow would leave it under the foot
        // held at the pane's edge). Earlier in the text, the caret follow alone does.
        if field == ComposeField::Body {
            let e = self.composer.edit_ref(field);
            // The signature under the words (untouched) isn't more of the message to write.
            let sig = self.composer.draft.as_ref().map(|d| d.fields.signature.as_str()).filter(|s| !s.is_empty() && e.text.ends_with(*s)).map_or(0, str::len);
            let words_end = e.text.len() - sig;
            // Not with the quoted text open: the composer's end is under the quote then, and
            // bringing it into view scrolled the message itself away (and Rune's spelling pass
            // over a field wholly off screen panics: round 10's grid at 640x440). The caret
            // follow keeps the line being written in sight.
            let quote_open = self.composer.draft.as_ref().is_some_and(|d| d.fields.show_quote && !d.fields.quote.is_empty());
            if !quote_open && e.focus <= words_end && e.text.get(e.focus..words_end).is_some_and(|rest| !rest.contains('\n')) {
                tx.scroll_into_view(crate::parts::compose::END_KEY);
            }
        }
        if ComposeField::RECIPIENTS.contains(&field) {
            let typed = self.composer.edit_ref(field).text.clone();
            self.composer.outbox.ask_people(&typed);
            self.pump_compose();
        }
        // Saving waits for a pause; a frame comes for it.
        tx.wake_at(tx.clock() + 0.7);
    }
    fn compose_enter(&mut self, field: ComposeField) {
        if !self.compose_accept(field) {
            self.composer.settle();
        }
    }
    fn compose_suggest(&mut self, field: ComposeField, by: i32) -> bool {
        let n = self.composer.suggestions(field, self.mail.people(), self.mail.doubtful()).len();
        if n == 0 {
            return false;
        }
        let at = (self.composer.pick_at.min(n - 1) as i32 + by).rem_euclid(n as i32);
        self.composer.pick_at = at as usize;
        self.composer.revision += 1;
        true
    }
    fn compose_accept(&mut self, field: ComposeField) -> bool {
        let found = self.composer.suggestions(field, self.mail.people(), self.mail.doubtful());
        let Some(p) = found.get(self.composer.pick_at.min(found.len().saturating_sub(1))) else { return false };
        let token = Composer::token_of(p);
        self.composer.pick(field, token);
        self.composer.outbox.ask_people("");
        true
    }
    fn compose_hide_people(&mut self) {
        self.composer.people_hidden = true;
        self.composer.revision += 1;
    }
    fn compose_pick(&mut self, field: ComposeField, token: String) {
        self.composer.pick(field, token);
    }
    fn compose_remove(&mut self, field: ComposeField, at: usize) {
        self.composer.remove_token(field, at);
    }
    fn compose_show_bcc(&mut self) {
        self.composer.show_bcc();
    }
    fn compose_keep_this(&mut self) {
        use inbox_api::DraftServer as Ds;
        let Some(d) = self.composer.draft.clone() else { return };
        self.composer.save_now();
        match d.server {
            // The other version first, as its own draft, then this one over the account's copy.
            // The engine names the other version (round 11); searching only when it didn't.
            Ds::Conflict { remote_at_ms } => match d.other.clone() {
                Some(entry) => self.composer.outbox.keep_other(&d.id, &d.account, &entry),
                None => self.composer.outbox.find_other(&d.id, &d.account, remote_at_ms, false),
            },
            Ds::DeletedElsewhere => self.composer.outbox.resolve(&d.id),
            _ => {}
        }
        self.pump_compose();
    }
    fn compose_open_other(&mut self, tx: &mut Tx) {
        use inbox_api::DraftServer as Ds;
        let Some(d) = self.composer.draft.clone() else { return };
        let Ds::Conflict { remote_at_ms } = d.server else { return };
        self.composer.save_now();
        match d.other.clone() {
            Some(entry) => self.happened(crate::compose::Happened::OpenOther { account: d.account.clone(), entry, conversation: None }, tx.clock()),
            None => self.composer.outbox.find_other(&d.id, &d.account, remote_at_ms, true),
        }
        self.pump_compose();
    }
    fn compose_toggle(&mut self, cc: bool) {
        self.composer.toggle(cc);
    }
    fn compose_paste(&mut self, field: ComposeField, text: &str) {
        self.composer.paste_recipients(field, text);
    }
    fn writer_edit(&mut self) -> &mut TextEdit {
        &mut self.composer.writer.field
    }
    fn snippet_edit(&mut self, text: bool) -> &mut TextEdit {
        if text { &mut self.composer.snippets.text } else { &mut self.composer.snippets.name }
    }
    fn compose_moving(&mut self, _at: f64) {
        self.composer.moving = Some(0);
    }
    fn compose_line(&mut self, line: &str) {
        self.composer.showing_send_check = false;
        self.composer.line = Some((line.to_owned(), false));
        self.composer.revision += 1;
    }
    fn compose_attach(&mut self, paths: &[std::path::PathBuf], tx: &mut Tx) {
        let (said, why) = self.composer.attach(paths);
        self.say_attached(said, why, tx);
    }
    fn compose_attach_picture(&mut self, png: &[u8], tx: &mut Tx) {
        match self.composer.attach_picture(png) {
            Some(said) => {
                if !crate::parts::compose::short() {
                    tx.scroll_into_view(crate::parts::compose::END_KEY);
                }
                tx.announce(said, rune::LiveRegion::Polite);
            }
            None => self.compose_line("The pasted picture couldn't be kept, so it isn't attached."),
        }
        tx.wake_at(tx.clock() + 0.7);
    }
    fn compose_unattach(&mut self, at: usize, tx: &mut Tx) {
        if let Some(name) = self.composer.unattach(at) {
            tx.announce(format!("Removed {name}"), rune::LiveRegion::Polite);
            // The keys go to the next file's remove button, else the message.
            let left = self.composer.draft.as_ref().map_or(0, |d| d.fields.attachments.len());
            if left > 0 {
                self.composer.moving = Some(0);
                tx.focus(format!("compose-file-{}-remove", at.min(left - 1)), true);
            } else {
                self.composer.focus(ComposeField::Body);
            }
        }
        tx.wake_at(tx.clock() + 0.7);
    }
    fn compose_all_files(&mut self) {
        self.composer.files_all = true;
        self.composer.revision += 1;
    }
    fn opener_blocks(&mut self, key: &KeyEvent, tx: &Tx) -> bool {
        self.blocks_opener(key, tx)
    }
    fn cancel_remove(&mut self) -> bool {
        let open = self.accounts.confirm.take().is_some();
        if open {
            self.accounts.revision += 1;
        }
        open
    }
    fn signature_edit(&mut self, address: &str) -> &mut TextEdit {
        self.composer.signatures.entry(address.to_owned()).or_insert_with(|| TextEdit::new(""))
    }
    fn set_default_from(&mut self, account: &str, address: &str, _tx: &mut Tx) {
        let _sent = self.submit(Command::SetDefaultFrom { account: account.to_owned(), address: Some(address.to_owned()) }, Pending::DefaultFrom);
    }

    fn opencode_edit(&mut self) -> &mut crate::mail::OpenCodeState {
        self.mail.opencode_mut()
    }

    fn rule_edit(&mut self, field: crate::mail::rules::Field) -> &mut TextEdit {
        self.mail.rules_mut().edit(field)
    }

    fn signature_open(&mut self, address: Option<String>, tx: &mut Tx) {
        if let Some(a) = &address {
            tx.focus(format!("signature-{a}"), true);
        }
        self.composer.signature_open = address;
        self.composer.revision += 1;
    }
    fn signature_changed(&mut self, address: &str, tx: &mut Tx) {
        let text = self.composer.signatures.get(address).map(|e| e.text.clone()).unwrap_or_default();
        let gmail_offered = self.mail.settings().signatures.get(&address.to_lowercase()).is_some_and(|s| s.gmail_offered);
        self.send(Event::SetSignature(address.to_owned(), inbox_core::Signature { text, gmail_offered }), tx);
    }
    fn compose_from_open(&mut self) {
        self.composer.from_open = !self.composer.from_open;
        self.composer.revision += 1;
    }
    fn compose_from_typed(&mut self, t: &str) -> String {
        let c = &mut self.composer;
        if c.from_typed_at.is_none_or(|at| at.elapsed() > std::time::Duration::from_secs(1)) {
            c.from_typed.clear();
        }
        c.from_typed.push_str(&t.to_lowercase());
        c.from_typed_at = Some(rune::time::Instant::now());
        c.from_typed.clone()
    }
    fn compose_later_open(&mut self, open: bool) {
        self.composer.later_open = open;
        if !open {
            self.composer.later = rune::TextEdit::new("");
        }
        self.composer.revision += 1;
    }
    fn compose_later(&mut self) -> &mut rune::TextEdit {
        self.composer.revision += 1;
        &mut self.composer.later
    }
    fn compose_later_unread(&mut self) {
        self.composer.later_unread = Some(self.composer.later.text.clone());
        self.composer.revision += 1;
    }
    fn compose_from(&mut self, account: String, address: String) {
        self.composer.from_open = false;
        self.composer.collect();
        let Some(mut d) = self.composer.draft.take() else { return };
        if d.account == account {
            d.fields.from = address;
            self.composer.outbox.save(&mut d);
            self.composer.draft = Some(d);
            self.composer.revision += 1;
        } else {
            let d = self.composer.outbox.moved(d, &account, address);
            self.composer.load(d);
            self.focus_compose(Mode::New);
        }
        // Another address, another signature (unless the person edited this one).
        self.match_signature();
        self.pump_compose();
    }
    fn html_mut(&mut self) -> &mut Html {
        &mut self.html
    }
    fn html_event(&mut self, event: inbox_html_rune::HtmlViewEvent, tx: &mut Tx) {
        use inbox_html_rune::HtmlViewEvent as E;
        match event {
            E::HoverLink(url) => {
                // A known redirector's link shows, and opens, at the address it names (mail/trackers.rs).
                let url = url.map(|u| crate::mail::trackers::unwrap(&u).unwrap_or(u));
                // Another link under the pointer: what the foot asked or said goes.
                if url.is_some() && url != self.html.hover {
                    self.html.confirm = None;
                    self.html.refused = None;
                }
                self.html.hover = url;
                self.html.revision += 1;
            }
            // The reader's own "Show all N lines" (this launch's address), and any address on the
            // stand-in host a sender wrote: nowhere but here (a sender's own matches no fold).
            E::OpenLink(url) if url.starts_with(crate::mail::machine::show_code()) || crate::mail::machine::reader_own(&url) => {
                // The reader's own "Show all N lines" under a folded run of code (machine::fold_html):
                // each message whose body carries that address shows its code whole (two copies
                // of one notification carry the same one).
                let ids: Vec<String> = self.mail.reader().page.as_ref().map(|p| {
                    p.messages.iter().map(|m| m.header.id.clone()).filter(|id| self.mail.html_body(id).is_some_and(|b| b.folded_href() == Some(url.as_str()))).collect()
                }).unwrap_or_default();
                for id in ids {
                    self.send(Event::ShowCode(id), tx);
                }
            }
            E::OpenLink(url) => {
                let url = crate::mail::trackers::unwrap(&url).unwrap_or(url);
                self.html.revision += 1;
                self.html.refused = None;
                let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
                match scheme.as_str() {
                    // Mail links start a message in the composer.
                    "mailto" => {
                        // Words naming another address than the one it writes to: asked first too.
                        let doubt = self.html.check_any(&url).is_some_and(|c| c.mismatch);
                        if doubt && self.html.confirm.as_deref() != Some(url.as_str()) {
                            self.html.hover = Some(url.clone());
                            self.html.confirm = Some(url);
                            return;
                        }
                        self.html.confirm = None;
                        crate::native::open_url(self, &url, tx);
                    }
                    "http" | "https" => {
                        // Words naming another address than where it goes: the foot asks first.
                        let doubt = self.html.check_any(&url).is_some_and(|c| c.mismatch);
                        if doubt && self.html.confirm.as_deref() != Some(url.as_str()) {
                            self.html.hover = Some(url.clone());
                            self.html.confirm = Some(url);
                            return;
                        }
                        self.html.confirm = None;
                        if self.headless {
                            eprintln!("inbox: open link {url}");
                        }
                        let _refused = tx.open_url(&url);
                    }
                    // Anything else (tel:, sms:, file:, an app's own scheme) isn't opened here.
                    _ => {
                        self.html.confirm = None;
                        self.html.hover = Some(url.clone());
                        self.html.refused = Some(url);
                    }
                }
            }
            E::CopiedText(_) => {}
            // A right-click on a link or the selection (or the Menu key on a link): Mail's menu.
            E::Menu(m) => {
                let Some(menu) = crate::mail::links::menu(m.link.as_deref(), &m.words, m.selection.is_some()) else { return };
                if self.headless {
                    eprintln!("inbox: link menu {}", m.link.as_deref().unwrap_or("(selection)"));
                }
                let (href, words, selection) = (m.link.unwrap_or_default(), m.words, m.selection);
                tx.popup_menu(menu, m.at, move |s: &mut App, picked, tx| match picked {
                    Some("copy") => {
                        if let Some(text) = selection {
                            s.run(vec![crate::mail::Effect::Copy(text)], Some(tx));
                        }
                    }
                    Some(id) => {
                        if let Some(e) = crate::mail::links::picked(id, &href, &words) {
                            s.send(e, tx);
                        }
                    }
                    None => {}
                });
            }
        }
    }
    fn send(&mut self, event: Event, tx: &mut Tx) {
        // While a restored scroll offset is waiting for the list to report its visible range,
        // hold list J/K moves with no cursor rather than jumping to row 0 or the end.
        // Scheduled and local-only Drafts draw their own rows without an engine list, so never
        // hold J/K there.
        if matches!(event, Event::Move(_))
            && self.mail.list_shown()
            && !self.mail.in_scheduled()
            && !(self.mail.in_drafts() && self.mail.finder().is_none())
            && self.mail.cursor().is_none()
            && (self.restore_scroll.is_some() || self.restore_scroll_wait.is_some())
        {
            return;
        }
        self.mail.did(&event);
        enter::on_a_button(self, tx);
        // The coach counts the press its lesson asks for; the event goes on as it would.
        let at = self.coach_place();
        if let Some(c) = self.coach.as_mut()
            && c.saw(&event, at, tx.clock())
        {
            // A finished lesson stays a moment, all its keys filled, before the next (coach_tick).
            if c.done_at.is_some() {
                tx.wake_after(Duration::from_secs_f64(crate::coach::HOLD_SECS));
            }
            self.accounts.revision += 1;
        }
        // The command menu opening: the link under the pointer or with the keys, and the message's
        // links, for its Copy link rows (mail/links.rs).
        if matches!(event, Event::ToggleCommands | Event::OpenUnifiedSearch) {
            let at = self.html.focus_link.clone().or_else(|| self.html.hover.clone());
            let here = crate::mail::links::here(&self.html, &self.mail, at.as_deref());
            self.mail.set_links(here);
        }
        // Record searched/opened threads in `Last searched` whenever search or unified sidebar
        // search has an active query.
        let search_active = self.mail.finder().is_some()
            || (self.mail.unified_chat.open && !self.unified_search.text.trim().is_empty());
        if search_active {
            let opened_key = match &event {
                Event::Activate(crate::mail::Item::Thread(k))
                | Event::SplitShow(k)
                | Event::ActivateNewest(k) => Some(k.clone()),
                Event::OpenCursor => match self.mail.cursor() {
                    Some(crate::mail::Item::Thread(k)) => Some(k),
                    _ => None,
                },
                _ => None,
            };
            if let Some(key) = opened_key {
                self.record_recent_search_for_thread(&key);
            }
        }
        // Aplos AI events handled directly on App (Unified Sidebar, suggested actions).
        if let Some(index) = match &event {
            Event::CommandRun => match self.mail.overlay() {
                Overlay::Commands { active, .. } => Some(*active),
                _ => None,
            },
            Event::CommandPick(i) => Some(*i),
            _ => None,
        } && let Some(cmd) = self.mail.filtered_commands().into_iter().nth(index)
        {
            match cmd.event {
                event @ (Event::RunAiAction { .. } | Event::RunRowAction { .. } | Event::MoveTriage { .. } | Event::Glance(crate::mail::smart::Act::SignIn(_, Some(_))) | Event::NotNeeded(_) | Event::RetriageThread(_)) => {
                    let alone = self.mail.alone_target().is_some();
                    if matches!(event, Event::RunRowAction { .. } | Event::MoveTriage { .. }) && !alone && self.mail.menu_moved() {
                        let fx = self.mail.target_gone(tx.clock());
                        self.run(fx, Some(tx));
                        return;
                    }
                    self.send(Event::CloseOverlay, tx);
                    self.run_found(event, alone, tx);
                    return;
                }
                _ => {}
            }
        }
        match event {
            Event::OpenUnifiedSearch => {
                self.open_unified_search(tx);
                return;
            }
            Event::ToggleAiChat => {
                self.toggle_ai_chat(tx);
                return;
            }
            Event::RunAiAction { key, action } => {
                // The open mail's button for it (the command menu's too).
                let at = crate::parts::chips::element_key(&self.mail, &key, &action.id);
                self.execute_suggested_action(key, &action, triage_actions::Press { on_row: false, at }, false, Some(tx));
                self.pump();
                tx.wake_at(tx.clock());
                return;
            }
            Event::RunRowAction { key, action } => {
                let at = Some(crate::parts::rows::action_pill::element_key(&key, &action.id));
                self.press_on_row(key, &action, at, tx);
                return;
            }
            // From the sign-in message at the foot, or by key: of a mail nobody has opened, so its
            // page is asked about as from its row.
            Event::Glance(crate::mail::smart::Act::SignIn(key, Some(link))) => {
                let at = crate::parts::signin::open_button(&self.mail, &key).map(str::to_owned);
                self.press_on_row(key, &sign_in(link), at, tx);
                return;
            }
            Event::DismissAiAction { key, action_id } => {
                self.dismiss_suggested_action(key, action_id);
                self.pump();
                tx.wake_at(tx.clock());
                return;
            }
            Event::RunTriageInbox(mode) => {
                self.run_triage_inbox_guarded(mode, tx);
                return;
            }
            Event::RetriageThread(key) => {
                self.retriage_thread_guarded(key, tx);
                return;
            }
            Event::MoveTriage { key, bucket, section, label } => {
                // One of several picked, dragged onto a place: they go together, as onto a label.
                let keys = if self.mail.picking() && self.mail.is_picked(&key) { self.mail.picked().to_vec() } else { vec![key] };
                self.move_triage(keys, bucket, section, label, Some(tx));
                self.pump();
                tx.wake_at(tx.clock());
                return;
            }
            Event::NotNeeded(key) => {
                self.not_needed(key, Some(tx));
                self.pump();
                tx.wake_at(tx.clock());
                return;
            }
            Event::AlwaysFileSender { key, bucket, section, label } => {
                self.always_file_sender(key, bucket, section, label, Some(tx));
                self.pump();
                tx.wake_at(tx.clock());
                return;
            }
            Event::ComposeFromNotes { tone } => {
                self.compose_from_notes(tone, tx);
                return;
            }
            _ => {}
        }
        // Never Reply Blind / Find / Step / Print: switch Summary -> Full before acting.
        if matches!(
            event,
            Event::FindHere
                | Event::MessageStep(_)
                | Event::ToggleAll
                | Event::Print
                | Event::PrintAll
                | Event::Compose(_)
                | Event::OpenReply
                | Event::ReplyNewest
                | Event::ReplyTo(_, _)
                | Event::ContinueDraft { .. }
        ) && let Some(key) = self.mail.open_key().cloned()
        {
            crate::parts::thread::summary::ensure_full(&key);
        }
        // Settings › AI: the engine has it (a connect, a model, how it stands), never the
        // mail model; "Use another server…" is this sheet's own.
        match &event {
            Event::OpenCodeRemote => {
                self.mail.opencode_mut().remote = true;
                tx.wake_at(tx.clock());
                return;
            }
            Event::OpenCodeConnect => {
                let state = self.mail.opencode_mut();
                state.busy = true;
                let typed = (state.remote && !state.address.text.trim().is_empty()).then(|| state.address.text.trim().to_owned());
                let password = zeroize::Zeroizing::new(state.password.text.clone());
                let command = match typed {
                    Some(address) => Command::ConnectOpenCode { address: Some(address), password: Some(password) },
                    None => Command::ConnectOpenCode { address: None, password: None },
                };
                self.submit(command, Pending::OpenCode);
                tx.wake_at(tx.clock());
                return;
            }
            Event::OpenCodeDisconnect => {
                self.mail.opencode_mut().busy = true;
                self.submit(Command::DisconnectOpenCode, Pending::OpenCode);
                tx.wake_at(tx.clock());
                return;
            }
            Event::OpenCodeStart => {
                let state = self.mail.opencode_mut();
                (state.busy, state.starting) = (true, true);
                self.submit(Command::StartOpenCode, Pending::OpenCode);
                tx.wake_at(tx.clock());
                return;
            }
            Event::OpenCodeLook => {
                self.ask_opencode();
                tx.wake_at(tx.clock());
                return;
            }
            Event::OpenCodeGet => {
                if self.headless {
                    eprintln!("inbox: open link {}", crate::words::OPENCODE_SITE);
                }
                if self.trying.is_none() {
                    let _refused = tx.open_url(crate::words::OPENCODE_SITE);
                }
                return;
            }
            _ => {}
        }
        // "Always show images from …" and Settings' Remove: the engine keeps the list.
        if let Event::TrustSender(sender, on) = &event {
            let c = if *on { inbox_api::Command::AllowImages { sender: sender.clone(), account: None, added_ms: None } } else { inbox_api::Command::ForbidImages(sender.clone()) };
            self.composer.outbox.images(c);
            tx.wake_at(tx.clock());
            return;
        }
        // A message unfolds or folds in one frame, so rows never pass over each other.
        if matches!(event, Event::ToggleMessage(_)) {
            tx.instant();
        }
        // Search opens whole in one frame, nothing in it fading in (appearance 37), and closes
        // the same way (below).
        if matches!(event, Event::FindOpen | Event::FindWith(_)) {
            tx.instant();
        }
        let finding = self.mail.finder().is_some();
        // The cursor's fill (and active sidebar/tab selection fill) moves in the frame the input
        // lands: with J held or when switching places/tabs, one row or tab is active in every
        // frame, never a smear of fills fading in and out.
        // So too when a row leaves under it (archive, delete, move): the next row is the
        // cursor the frame it takes the place (appearance 45).
        if matches!(
            event,
            Event::Move(_)
                | Event::Point(_)
                | Event::Activate(_)
                | Event::SplitShow(_)
                | Event::Hover(..)
                | Event::Archive
                | Event::Delete
                | Event::MoveTo(_)
                | Event::Bound(..)
                | Event::SetScope(_)
                | Event::SetTab(_)
                | Event::StepTab(_)
                | Event::SwitcherPick(_)
        ) {
            tx.color_motion(rune::Spring::NONE);
        }
        // Zen, Split and Drawer/Docked sidebar layout changes swap in one frame, and Split view's
        // reader cuts to the row chosen.
        if matches!(event, Event::SetViewLayout(_) | Event::ToggleViewLayout | Event::SetRowLines(_) | Event::SetSidebarDocked(_) | Event::SplitShow(_)) {
            tx.instant();
        }
        // Rows leave or come back by the person's hand: the lists that land after it keep that
        // motion going (shell/turn.rs). Direct navigation/actions cancel an in-flight arrival wave,
        // while press-down/release preserve it so mid-glide click safety sees the active glide.
        if !matches!(event, Event::Unhover | Event::DismissNotice | Event::RowPress(_) | Event::RowRelease | Event::Tick) {
            crate::shell::turn::clear_arrivals();
        }
        crate::shell::turn::note_rows(&event, tx.clock());
        // A menu's choice that asks for words (Label…, Reply) and can't be done: the words meant
        // for it are no commands.
        let asks_for = matches!(&event, Event::Bound(_, e) | Event::Alone(_, e) if matches!(**e, Event::CommandsWith(_) | Event::Compose(_)));
        let before = self.mail.overlay().clone();
        let was_open = self.mail.open_key().cloned();
        let was_cursor = self.mail.cursor();
        let appearance = self.mail.settings().appearance;
        let wanted = self.wanted_field();
        let scope = self.mail.route().scope.clone();
        let tab = matches!(event, Event::SetTab(_) | Event::StepTab(_));
        let again = match &event {
            Event::SetTab(t) => self.mail.splits_here() && self.mail.page() == format!("split-{t}"),
            _ => false,
        };
        // INBOX_METRICS: how long an action on several picked conversations takes to apply.
        let bulk = (self.metrics.report && self.mail.picking()).then(|| (self.mail.picked().len(), format!("{event:?}"))).filter(|(_, e)| matches!(e.as_str(), "Archive" | "Delete" | "ToggleStar" | "ToggleRead"));
        let was_unified_open = self.mail.unified_chat.open;
        let suppress_rest_reveal = matches!(event, Event::ReceiptsToggleMonth(_));
        let started = Instant::now();
        let fx = self.mail.step(event, tx.clock());
        self.run(fx, Some(tx));
        if was_unified_open && !self.mail.unified_chat.open {
            self.unified_chat.focused = false;
            self.unified_search.focused = false;
            if matches!(self.asked, Some((Wanted::UnifiedSearch | Wanted::UnifiedChat, _))) {
                self.asked = None;
            }
            if tx.focused().is_some_and(|k| focus_has_prefix(k, "unified-")) {
                self.restore_main_focus(Some(tx));
            }
        }
        // Search closed (Escape, Back from the results, its close button): the list's band, its
        // brief and its rows are there whole the frame it goes, nothing fading or growing in
        // under it (acceptance O9).
        if finding && self.mail.finder().is_none() {
            tx.instant();
        }
        if let Some((n, what)) = bulk {
            eprintln!("inbox: bulk {what} on {n} applied in {:.2} ms", started.elapsed().as_secs_f64() * 1000.0);
        }
        // A scroll position belongs to one mailbox: another opens at its top (its cursor on
        // its first row), never at the offset the last one was left at.
        if self.mail.route().scope != scope {
            tx.scroll_to_instant(list::KEY, 0.0, 0.0);
            self.top_until = tx.clock() + TOP_HOLD_SECS;
        }
        // A split opens at its top (shell/turn.rs tend scrolls it as its list lands), and stays
        // there while its first rows settle. The chosen pill pressed again goes back to the top
        // too, the cursor on the first row (shown only if the keys were moving it).
        if tab {
            self.top_until = tx.clock() + TOP_HOLD_SECS;
        }
        if again {
            tx.scroll_to_instant(list::KEY, 0.0, 0.0);
            if let Some(first) = self.mail.list().items().into_iter().next()
                && self.mail.cursor().as_ref() != Some(&first)
            {
                let fx = self.mail.step(Event::Point(first), tx.clock());
                self.run(fx, Some(tx));
            }
        }
        if asks_for && matches!(self.mail.notice(), crate::mail::Notice::Shown { text, .. } if text == crate::words::TARGET_GONE) {
            self.swallow_until = tx.clock() + SWALLOW_SECS;
        }
        self.leave_composer(tx);
        // A field asked for the keys: until it has them, typing goes to it (on_key, poll).
        if let Some(w) = self.wanted_field()
            && Some(w) != wanted
        {
            self.asked = Some((w, 0));
        }
        // Light and dark switch in one frame (from Settings or the command menu): a colour tween
        // between them passes through a mid grey that reads as a flash.
        if self.mail.settings().appearance != appearance {
            tx.color_motion(rune::Spring::NONE);
            tx.instant();
        }
        self.overlay_moved(&before);
        if !self.deferred.is_empty() {
            self.run(Vec::new(), Some(tx));
        }
        // The list on screen became another page at the press (a place or a split left).
        crate::shell::turn::tend(&self.mail, tx);
        if self.metrics.report
            && let Some(crate::mail::Item::Thread(key)) = self.mail.cursor()
            && was_cursor != self.mail.cursor()
        {
            if let Some((k, at)) = self.metrics.stepped.take() {
                eprintln!("inbox: reader left incomplete {:.1} ms {}", at.elapsed().as_secs_f64() * 1000.0, crate::mail::key_str(&k).len());
            }
            self.metrics.stepped = Some((key.clone(), Instant::now()));
            self.metrics.stage = [None; 3];
            // Complete as the key is handled: the frame it draws shows it.
            if thread::page_complete(&self.mail, &self.html, &key) {
                eprintln!("inbox: reader complete 0.0 ms (in the key's frame)");
                self.metrics.stepped = None;
            }
        }
        if self.metrics.report
            && let Some(key) = self.mail.open_key()
            && was_open.as_ref() != Some(key)
        {
            self.metrics.opened = Some((key.clone(), Instant::now(), false));
            self.metrics.formatted = Some((key.clone(), Instant::now()));
            self.report_reader();
        }
        // Notify pinned AI chat when the open conversation changes (never silently re-scopes).
        if self.mail.open_key() != was_open.as_ref() {
            let open_info = self.mail.open_key().cloned().map(|k| {
                let subj = self
                    .mail
                    .summary(&k)
                    .map(|s| crate::words::subject(&s.facts.subject))
                    .unwrap_or_default();
                (k, subj)
            });
            self.mail.unified_chat.on_reader_changed(open_info);
        }
        self.pump();
        if self.mail.shown_key().is_some() || was_open.is_some() {
            self.sync_html(false);
        }
        if let Some(key) = self.rest_cursor() {
            if !suppress_rest_reveal {
                self.reveal_list_row(&key, tx);
            }
        }
        self.sync_notice();
        // A notice that just came is drawn from the next frame (notice_entering).
        if self.notice_entering.is_some() {
            tx.wake_at(tx.clock() + 1.0 / 60.0);
        }
        // A reply opening at a long conversation's foot comes into sight.
        if std::mem::take(&mut self.composer.reveal) {
            self.reveal_composer(tx);
        }
        wake_for_outbox(&self.composer, tx);
        // The command menu keeps its highlighted row in view.
        if let Overlay::Commands { active, .. } = self.mail.overlay() {
            tx.scroll_into_view(commands::active_row_key(&self.mail, *active));
        }
        tend_signins(self, tx);
        // A conversation opened, closed or stepped: its motion goes in this change (shell/turn.rs).
        crate::shell::turn::tend_reader(self, tx);
        self.place_reader(tx);
        // The menu bar and window title follow.
        crate::native::tend(self, tx);
    }
    fn send_quiet(&mut self, event: Event) {
        self.step(event);
    }
    fn reply_edit(&mut self) -> &mut TextEdit {
        &mut self.reply
    }
    fn thread_find(&self) -> &TextEdit {
        static NONE: std::sync::LazyLock<TextEdit> = std::sync::LazyLock::new(|| TextEdit::new(""));
        self.mail.thread_find().map_or(&*NONE, |f| &f.edit)
    }
    fn thread_find_edit(&mut self) -> &mut TextEdit {
        self.mail.thread_find_edit()
    }
    fn query_edit(&mut self) -> &mut TextEdit {
        &mut self.query
    }
    fn visible_rows(&mut self, range: std::ops::Range<usize>) {
        self.restore_scroll_wait = None;
        self.mail.set_visible(range);
        self.pump();
    }
    fn receipts_visible_rows(&mut self, range: std::ops::Range<usize>) {
        self.restore_scroll_wait = None;
        self.mail.set_receipts_visible(range);
        self.pump();
    }
    fn mail_in_sight(&mut self, id: &str, on: bool, now: f64) {
        self.mail.mail_in_sight(id, on, now);
    }
    fn accounts(&self) -> &Accounts {
        &self.accounts
    }
    fn mac(&self) -> crate::native::MacState {
        crate::native::mac_state(self)
    }
    fn send_when_read(&mut self, key: inbox_api::Key, event: Event, tx: &mut Tx) {
        self.when_read = Some((key, event, Instant::now()));
        self.read_now(tx);
    }
    fn set_mac(&mut self, change: crate::native::MacChange, tx: &mut Tx) {
        crate::native::mac_change(self, change, tx);
    }
    fn remote_act(&mut self, act: crate::remote::Act, tx: &mut Tx) {
        #[cfg(target_arch = "wasm32")]
        if act == crate::remote::Act::SignOut {
            self.composer.save_if_dirty();
            return crate::web::sign_out();
        }
        let wake = self.wake_up();
        if let Some(t) = self.remote.act(act, &self.profile.path, &wake) {
            tx.copy(t);
        }
        tx.wake_after(Duration::from_secs(1));
        self.accounts.revision += 1;
    }
    fn phone_act(&mut self, act: crate::phone::Act, tx: &mut Tx) {
        if act == crate::phone::Act::Close {
            return self.send(Event::CloseOverlay, tx);
        }
        if let crate::phone::Act::Fix(what) = &act {
            self.fix_tailscale(*what, tx);
        }
        let see = act == crate::phone::Act::See;
        self.phone.act(act);
        // Said over the mail, too: from there it leads to the page.
        if see && !(*self.mail.overlay() == Overlay::Settings && self.settings_section == crate::parts::settings::Section::Phone) {
            self.send(Event::OpenSettingsAt("settings-phone"), tx);
        }
        // What it asks goes with the next tick.
        tx.wake_after(Duration::ZERO);
        self.accounts.revision += 1;
    }
    fn servers_act(&mut self, act: crate::servers::Act, tx: &mut Tx) {
        use crate::servers::Act;
        match &act {
            Act::SignIn(account) => {
                let account = account.clone();
                if self.accounts.form.busy() { return; }
                if let Some(engine) = self.engine.as_mut() { engine.sign_in_here(true); }
                return self.account(Action::SignInAgain(account), tx);
            }
            #[cfg(not(target_arch = "wasm32"))]
            Act::NotNow(account) => {
                if let Some(links) = self.engine.as_ref().and_then(Mailer::links) {
                    links.decline(account);
                }
                self.accounts.sign_in_too.remove(account);
            }
            Act::Join => tx.focus_when_shown("invite-field", true),
            Act::Rename => tx.focus_when_shown("mac-name-field", true),
            _ => {}
        }
        let wake = self.wake_up();
        if let Some(t) = self.servers.act(act, &self.profile.path, &wake) {
            tx.copy(t);
        }
        tx.wake_after(Duration::from_millis(700));
        self.accounts.revision += 1;
    }
    fn invite_edit(&mut self) -> &mut TextEdit {
        &mut self.servers.field
    }
    fn mac_name_edit(&mut self) -> &mut TextEdit {
        self.servers.renaming.get_or_insert_with(|| TextEdit::new(""))
    }
    fn remote_back(&mut self) -> bool {
        // An account's own page goes back to the list (Escape there, or its Back).
        if let Some(account) = self.accounts.detail.take()
            && self.mail.directory().account(&account).is_some()
        {
            self.accounts.confirm = None;
            self.accounts.renaming = None;
            self.accounts.not_done = None;
            self.accounts.removed_note = None;
            self.focus_next = Some(format!("account-row-{account}"));
            self.accounts.revision += 1;
            return true;
        }
        if self.settings_section == crate::parts::settings::Section::Phone && self.phone.back() {
            self.accounts.revision += 1;
            return true;
        }
        if self.remote.page && self.servers.back() {
            self.accounts.revision += 1;
            return true;
        }
        let left = self.remote.back();
        if left {
            let wake = self.wake_up();
            self.servers.leave(&self.profile.path, &wake);
        }
        if left {
            self.accounts.revision += 1;
            return true;
        }
        // One page back, onto the line that opened it.
        if let Some(up) = self.settings_section.parent().filter(|_| *self.mail.overlay() == Overlay::Settings) {
            self.focus_next = Some(self.settings_section.line_key());
            self.set_settings_section(up);
            crate::parts::settings::mark_section(None);
            return true;
        }
        false
    }
    fn rename_edit(&mut self) -> &mut TextEdit {
        &mut self.accounts.renaming.get_or_insert_with(|| (String::new(), TextEdit::new(""))).1
    }
    fn client_rename_edit(&mut self) -> &mut TextEdit {
        &mut self.accounts.client_renaming.get_or_insert_with(|| (String::new(), TextEdit::new(""))).1
    }
    fn form_edit(&mut self, field: Field) -> &mut TextEdit {
        self.accounts.form.edit(field)
    }
    fn account(&mut self, action: Action, tx: &mut Tx) {
        // "Copied" says the last thing done: any other action ends it.
        if !matches!(action, Action::CopyClientId(_) | Action::CopyLink(_)) && self.accounts.copied.take().is_some() {
            self.accounts.revision += 1;
        }
        if self.accounts.not_done.take().is_some() | self.accounts.removed_note.take().is_some() {
            self.accounts.revision += 1;
        }
        match action {
            Action::AnswerAddresses { account, yes, no } => self.answer_addresses(account, yes, no),
            Action::SkipAddresses => self.asked_addresses(true),
            Action::PutOffAddresses(account) => {
                self.addresses_answered(&account);
                // The keys were on it (never put there by itself): back to where one was.
                if tx.focused().is_some_and(crate::parts::own_addresses::note_holds) {
                    tx.focus(crate::parts::notice::return_target(&self.mail), false);
                }
            }
            Action::ShowAddresses(account) => {
                self.addresses_answered(&account);
                self.send(Event::OpenSettings, tx);
                self.settings_section = crate::parts::settings::Section::Accounts;
                return self.account(Action::OpenDetail(account), tx);
            }
            Action::PickAddress(address) => {
                if let Some(on) = self.accounts.own.suggested.iter().find(|s| s.address == address).map(|s| self.accounts.own.ticked(s)) {
                    self.accounts.own.picked.insert(address, !on);
                }
            }
            Action::TypeAddress => {
                self.accounts.form.own_address = TextEdit::new("");
                self.accounts.own.typing = true;
                self.accounts.own.problem = None;
                tx.focus_when_shown("own-address-field", true);
            }
            Action::KeepAddress(account) => {
                let typed = self.accounts.form.own_address.text.trim().to_owned();
                self.accounts.own.problem = crate::compose::own_address_problem(self.mail.directory(), &account, &typed);
                if self.accounts.own.problem.is_none() && self.accounts.asking.is_some() {
                    // On the step after adding: one more of the list, added with the others.
                    let own = &mut self.accounts.own;
                    own.typing = false;
                    let address = match own.suggested.iter().find(|s| s.address.eq_ignore_ascii_case(&typed)) {
                        Some(s) => s.address.clone(),
                        None => {
                            own.suggested.push(crate::accounts::Offered { address: typed.clone(), name: String::new(), source: crate::accounts::Source::Typed });
                            typed
                        }
                    };
                    own.picked.insert(address, true);
                    tx.focus_when_shown("own-addresses-add", true);
                } else if self.accounts.own.problem.is_none() {
                    self.accounts.own.typing = false;
                    let confirm = vec![inbox_api::mail::OwnAddress { address: typed, name: None }];
                    self.change_addresses(account, confirm, vec![]);
                    tx.focus_when_shown("own-address-add", true);
                }
            }
            Action::CancelAddress => {
                self.accounts.own.typing = false;
                self.accounts.own.problem = None;
                tx.focus_when_shown("own-address-add", true);
            }
            Action::Open => return self.send(Event::AddAccount, tx),
            Action::Continue => {
                // Return in the field of an address no step can add: it stays (the button there
                // is Use another address).
                if self.accounts.form.step == crate::accounts::Step::Address && crate::accounts::no_way_in(&self.accounts.form) {
                    return;
                }
                self.accounts.form.unfinished = None;
                self.continue_from_address();
            }
            Action::OwnFromAddress => {
                self.accounts.form.unfinished = None;
                self.continue_from_address();
                self.accounts.form.ms_own = true;
                self.run(vec![crate::mail::Effect::FocusKey("account-field-client-id".to_owned())], Some(tx));
            }
            // The address step's suggestion: the provider's own domain, and the sheet knows the
            // address as it does once it's typed (the keys back in the field).
            Action::OtherAddress => {
                self.accounts.form.address.replace_text(String::new());
                self.account(Action::Edited(Field::Address), tx);
                self.run(vec![crate::mail::Effect::FocusKey("account-field-address".to_owned())], Some(tx));
            }
            Action::FixDomain(domain) => {
                let address = self.accounts.form.address.text.trim().to_owned();
                if let Some((local, _)) = address.rsplit_once('@') {
                    self.accounts.form.address.replace_text(format!("{local}@{domain}"));
                    self.account(Action::Edited(Field::Address), tx);
                    self.run(vec![crate::mail::Effect::FocusKey("account-field-address".to_owned())], Some(tx));
                }
            }
            Action::AddressIsRight => {
                self.accounts.form.address_is_right();
                self.account(Action::Continue, tx);
            }
            // The password step after a lookup that ran out of time: looked up again, none of
            // the old answer kept.
            Action::LookAgain => {
                let f = &mut self.accounts.form;
                if f.busy() {
                    return;
                }
                f.step = crate::accounts::Step::Address;
                f.status = Status::Editing;
                f.peeked = None;
                f.lookup = None;
                f.discovery = None;
                self.continue_from_address();
            }
            Action::Back => {
                let f = &mut self.accounts.form;
                if f.busy() {
                    return;
                }
                f.step = crate::accounts::Step::Address;
                f.status = Status::Editing;
                f.show_server = false;
                f.ways_open = false;
                f.app_page_opened = false;
                f.ways_first = false;
                f.ms_own = false;
                f.forget_secrets();
                f.address.focused = true;
            }
            Action::AppPasswordPage => {
                if let Some(p) = self.accounts.form.app_password().filter(|p| !p.url.is_empty()) {
                    self.sign_in_page = Some(zeroize::Zeroizing::new(p.url.to_owned()));
                }
                self.accounts.form.app_page_opened = true;
                // The paste after the browser lands in the password, not the address.
                self.run(vec![crate::mail::Effect::FocusKey("account-field-password".to_owned())], Some(tx));
            }
            Action::SignIn => self.sign_in(),
            // Backed out: the other ways to connect are there to choose.
            Action::CancelSignIn => {
                self.cancel_sign_in();
                self.accounts.form.ways_open = true;
                self.run(vec![crate::mail::Effect::FocusKey("sign-in".to_owned())], Some(tx));
            }
            // The browser still hands it back by itself if it can.
            Action::PasteInstead => {
                if self.accounts.form.status == Status::Browser {
                    self.accounts.form.status = Status::Paste;
                    tx.focus_when_shown("account-field-redirect", true);
                }
            }
            #[cfg(target_arch = "wasm32")]
            Action::ChooseClientFile => crate::web::pick(),
            #[cfg(not(target_arch = "wasm32"))]
            Action::ChooseClientFile => {
                let options = rune::FileDialogOptions { title: "Choose the client's file".to_owned(), directory: dirs_downloads(), file_name: None, filters: Vec::new() }.filter("JSON", &["json"]);
                tx.open_file(options, |s: &mut App, result: rune::FileDialogResult, tx: &mut Tx| {
                    if let Ok(Some(path)) = result {
                        s.client_file(&path, tx);
                    }
                });
            }
            Action::SubmitRedirect => {
                let form = &mut self.accounts.form;
                if form.status != Status::Paste || form.redirect.text.trim().is_empty() {
                    return;
                }
                let url = Zeroizing::new(form.redirect.text.trim().to_owned());
                form.redirect = TextEdit::new("");
                if let Some(request) = form.request {
                    form.status = Status::Finishing;
                    let _sent = self.submit(Command::GoogleRedirect { request, url }, Pending::Redirect);
                }
            }
            Action::SignInAgain(account) => {
                if self.accounts.form.busy() {
                    return;
                }
                // Gone since, or one of two with that name: nothing is begun for an account nobody named.
                let Some(a) = self.mail.directory().called(&account).cloned() else { return };
                if a.info.kind == "microsoft" {
                    let address = a.info.address.clone().unwrap_or_else(|| a.info.name.clone());
                    let registration = a.microsoft_registration.clone();
                    self.accounts.form = crate::accounts::Form {
                        kind: crate::accounts::Kind::Microsoft, reauth: Some(a.info.name.clone()), reauth_id: Some(a.info.id.clone()),
                        reauth_address: Some(address.clone()), ..Default::default()
                    };
                    self.accounts.form.address.replace_text(address);
                    self.send(Event::AddAccount, tx);
                    if registration.as_deref() == Some("Crypt") {
                        self.accounts.ms_app = Some(crate::microsoft::App { client_id: String::new(), tenant: None });
                        self.sign_in();
                    } else {
                        self.accounts.form.request = self.submit(Command::SignInClients, Pending::Client(crate::backend::ClientAsk::MicrosoftAgain));
                        if self.accounts.form.request.is_none() { self.accounts.form.status = Status::Failed(Fault::Closed); }
                    }
                    return;
                }
                // Its name is what the title says; what is done goes by its id, for another may have
                // that name.
                let (name, id) = (a.info.name.clone(), Some(a.info.id.clone()));
                let reauth_address = a.info.address.clone();
                // An account with a password: the password, nothing of Google's.
                if a.info.kind != "google" {
                    // Its server, for what is said when that is the trouble.
                    let server = TextEdit::new(a.server.clone().unwrap_or_default());
                    self.accounts.form = crate::accounts::Form { kind: crate::accounts::Kind::Imap, reauth: Some(name), reauth_id: id, reauth_address, server, outgoing: a.trouble.and_then(|t| t.reason) == Some("outgoingRefused"), step: crate::accounts::Step::Password, ..Default::default() };
                    self.send(Event::AddAccount, tx);
                    return;
                }
                // Its own client, named on the step (and listed by "Choose another client").
                self.load_clients();
                let own = self.accounts.clients.client_of(&a).map(|c| c.id.clone());
                self.accounts.form = crate::accounts::Form { kind: crate::accounts::Kind::Google, reauth: Some(name), reauth_id: id, reauth_address, client: own, ..Default::default() };
                self.send(Event::AddAccount, tx);
                self.sign_in();
            }
            Action::SetPassword => self.set_password(),
            Action::Edited(field) => {
                self.accounts.form.edited(field);
                if field == Field::Address {
                    self.retarget(tx);
                }
            }
            Action::SetSecurity(s) => self.accounts.form.set_security(s),
            Action::SetOutSecurity(s) => self.accounts.form.set_out_security(s),
            Action::ToggleServer => self.accounts.form.show_server = !self.accounts.form.show_server,
            // The test's answer, if it comes, is no longer waited for (its request is forgotten).
            Action::CancelTest => {
                if self.accounts.form.status == Status::Testing {
                    self.accounts.form.request = None;
                    self.accounts.form.status = Status::Editing;
                }
            }
            // Add Account: the connection is tested first (Cancel works while it waits; nothing
            // is kept), then added at once (the engine reuses the tested connection).
            Action::Add => self.prepare_imap(),
            Action::Sync(account) => {
                if self.submit(Command::Sync(account.clone()), Pending::Sync(account.clone())).is_some() {
                    // Still failing once it's done: said again (tend_troubles).
                    self.retried.retain(|(a, _)| *a != account);
                    self.retried.push((account.clone(), None));
                    self.accounts.busy.push(account);
                }
            }
            // Said before anything is asked or taken back.
            Action::AskRemove(account) | Action::Remove(account) if !self.may_remove() => {
                self.accounts.confirm = None;
                self.not_done(account, crate::words::NOT_REMOVED, only_there());
            }
            Action::AskRemove(account) => {
                // The message being written goes too where no other account can take it on.
                let d = self.composer.draft.as_ref().filter(|d| d.account == account && !d.is_empty());
                let last = self.other_account(&account).is_none();
                self.accounts.confirm_writing = d.is_some() && last;
                self.accounts.confirm_unsent = self.unsent_with(&account);
                self.accounts.confirm_unsure = self.unsure_with(&account);
                self.accounts.confirm = Some(account);
                tx.scroll_into_view_in("settings-scroll", "confirm");
                tx.scroll_into_view_in("settings-scroll", "confirm-remove");
            }
            Action::StartRename(account) => {
                let name = self.mail.directory().account(&account).map(|a| a.info.name.clone()).unwrap_or_default();
                let mut edit = TextEdit::new(name.clone());
                edit.set_selection(0, name.len());
                edit.focused = true;
                self.accounts.renaming = Some((account, edit));
                tx.focus_when_shown("rename-field", false);
            }
            Action::Rename => {
                if let Some((account, edit)) = self.accounts.renaming.take() {
                    let name = edit.text.trim().to_owned();
                    let current = self.mail.directory().account(&account).map(|a| a.info.name.clone());
                    if !name.is_empty() && current.as_deref() != Some(name.as_str()) {
                        let _sent = self.submit(Command::RenameAccount { account: account.clone(), name }, Pending::Rename(account));
                    }
                }
            }
            Action::CancelRename => self.accounts.renaming = None,
            Action::AllowWrites(account) => self.configure_writes(account, None),
            Action::WritesFolder(role, id) => {
                let account = self.accounts.writes.as_ref().map(|w| w.account.clone()).unwrap_or_default();
                self.configure_writes(account, Some((role, id)));
            }
            Action::AllowNow(account) if self.mail.directory().account(&account).is_some_and(|a| a.info.kind != "google") => self.allow_changes(account),
            Action::AllowNow(account) => {
                self.accounts.form = crate::accounts::Form { kind: crate::accounts::Kind::Google, modify: Some(account), ..Default::default() };
                self.accounts.revision += 1;
                self.sign_in();
            }
            Action::AdoptNow(account) => {
                // macOS may ask about the account's sign-in once (Always Allow: never again).
                if !self.accounts.adopting.contains(&account) && self.submit(Command::AdoptClientNow { account: account.clone() }, Pending::Adopt(account.clone())).is_some() {
                    self.accounts.adopting.push(account);
                    self.accounts.adopt_failed = None;
                }
            }
            Action::SaveClient => self.save_client(),
            Action::ClientMore(id) => {
                let open = self.accounts.client_more.as_deref() != Some(id.as_str());
                self.accounts.client_more = open.then(|| id.clone());
                // The button that had the keys goes as the actions show: the keys to the first of
                // them, never back to the sheet's top (Tabs from there reached an account's Remove).
                if open {
                    let first = if self.accounts.clients.whole_id(&id).is_some() { format!("copy-client-{id}") } else { format!("rename-client-{id}") };
                    tx.focus_when_shown(first, true);
                }
            }
            Action::CopyClientId(id) => {
                // The whole ID (an administrator trusts a client by it), where this app has it.
                let Some(whole) = self.accounts.clients.whole_id(&id).map(str::to_owned) else { return };
                tx.copy(whole);
                self.accounts.copied = Some(id);
                self.accounts.revision += 1;
                return;
            }
            Action::ChooseClientFor(account) => {
                // Signing it in again, the client list open on the step and nothing started: the
                // person picks, then signs in.
                if self.accounts.form.busy() {
                    return;
                }
                let Some(a) = self.mail.directory().called(&account).cloned() else { return };
                self.load_clients();
                let own = self.accounts.clients.client_of(&a).map(|c| c.id.clone());
                let first_other = self.accounts.clients.list.iter().find(|c| Some(&c.id) != own.as_ref()).map(|c| c.id.clone());
                let (name, id, reauth_address) = (a.info.name, Some(a.info.id), a.info.address);
                self.accounts.form = crate::accounts::Form { kind: crate::accounts::Kind::Google, reauth: Some(name), reauth_id: id, reauth_address, client: own, ways_open: true, ..Default::default() };
                self.send(Event::AddAccount, tx);
                // The keys on the first other client: Space picks it, Return signs in with it.
                let key = first_other.map_or("way-client".to_owned(), |id| format!("use-client-{id}"));
                self.run(vec![crate::mail::Effect::FocusKey(key)], Some(tx));
                return;
            }
            Action::OpenConsole(url) => self.run(vec![crate::mail::Effect::OpenUrl(url)], Some(tx)),
            Action::CopyLink(url) => {
                tx.copy(url.clone());
                self.accounts.copied = Some(url);
                self.accounts.revision += 1;
                return;
            }
            Action::Ways => self.accounts.form.ways_open = true,
            // The address step's other ways: on to its step with them shown, and no browser.
            Action::WaysFirst => {
                self.accounts.form.ways_first = true;
                self.accounts.form.unfinished = None;
                self.continue_from_address();
                // Nothing opens by itself with the ways chosen; an address that didn't go on (not
                // complete, already here) doesn't keep the choice for a later Continue.
                let f = &mut self.accounts.form;
                f.go_on = false;
                if f.step == crate::accounts::Step::Address && f.status != Status::Looking {
                    f.ways_first = false;
                }
            }
            // A registration of the person's own: its form, with the keys in the ID.
            Action::OwnMicrosoft => {
                self.accounts.form.ms_own = true;
                self.run(vec![crate::mail::Effect::FocusKey("account-field-client-id".to_owned())], Some(tx));
            }
            Action::PickClient(id) => {
                let f = &mut self.accounts.form;
                if f.busy() {
                    return;
                }
                f.kind = crate::accounts::Kind::Google;
                f.step = crate::accounts::Step::Google;
                f.client = Some(id);
                f.ways_open = false;
                f.status = Status::Editing;
                f.forget_secrets();
                self.check_google();
                self.run(vec![crate::mail::Effect::FocusKey("sign-in".to_owned())], Some(tx));
            }
            Action::UseMicrosoft => {
                let f = &mut self.accounts.form;
                let Some(app) = crate::microsoft::built_in_for(f.address.text.trim()).filter(|_| !f.busy()) else { return };
                f.step = crate::accounts::Step::Google;
                f.ways_open = false;
                f.status = Status::Editing;
                self.accounts.ms_app = Some(app);
                self.run(vec![crate::mail::Effect::FocusKey("sign-in".to_owned())], Some(tx));
            }
            Action::UsePassword => {
                // From the wait on the browser (its own link there): that sign-in is called off first.
                if self.accounts.form.signing_in() {
                    self.cancel_sign_in();
                }
                let f = &mut self.accounts.form;
                if !f.busy() && !(f.step == crate::accounts::Step::Address && f.ask_typo()) {
                    f.use_password();
                }
            }
            Action::NewClient => {
                let f = &mut self.accounts.form;
                if f.busy() {
                    return;
                }
                if f.kind != crate::accounts::Kind::Microsoft {
                    f.kind = crate::accounts::Kind::Google;
                }
                f.step = crate::accounts::Step::Client;
                f.ways_open = false;
                f.status = Status::Editing;
                f.forget_secrets();
                self.run(vec![crate::mail::Effect::FocusKey("account-field-client-id".to_owned())], Some(tx));
            }
            Action::StartClientRename(id) => {
                let name = self.accounts.clients.name_of(&id).unwrap_or_default().to_owned();
                let mut edit = rune::TextEdit::new(&name);
                edit.focused = true;
                self.accounts.client_renaming = Some((id, edit));
                self.accounts.client_refused = None;
                self.accounts.client_rename_problem = None;
            }
            Action::ClientRename => {
                // The engine's rules said before it's asked (7R3): the field stays, with why.
                let why = self.accounts.client_renaming.as_ref().and_then(|(id, edit)| {
                    let n = edit.text.trim();
                    if n.is_empty() {
                        Some(crate::words::CLIENT_NAME_EMPTY)
                    } else if n.chars().count() > 100 {
                        Some(crate::words::CLIENT_NAME_LONG)
                    } else if self.accounts.clients.list.iter().any(|c| c.id != *id && c.name.eq_ignore_ascii_case(n)) {
                        Some(crate::words::CLIENT_NAME_TAKEN)
                    } else {
                        None
                    }
                });
                self.accounts.client_rename_problem = why;
                if why.is_none()
                    && let Some((id, edit)) = self.accounts.client_renaming.clone()
                {
                    let unchanged = self.accounts.clients.name_of(&id).is_some_and(|n| n == edit.text.trim());
                    // The field stays until the engine answers: a refusal is said under it.
                    if unchanged || self.submit(Command::RenameGoogleClient { client: id, name: edit.text.trim().to_owned() }, Pending::Client(crate::backend::ClientAsk::Rename)).is_none() {
                        self.accounts.client_renaming = None;
                    }
                }
            }
            Action::CancelClientRename => {
                self.accounts.client_renaming = None;
                self.accounts.client_rename_problem = None;
            }
            Action::RemoveClient(id) => {
                let _sent = self.submit(Command::RemoveGoogleClient { client: id.clone() }, Pending::Client(crate::backend::ClientAsk::Remove(id)));
            }
            Action::KeepOther => {
                // Kept: the engine adds it, and the add goes on as any does.
                if let Some((request, _, _)) = self.accounts.other.take() {
                    match self.submit(Command::KeepSignIn { request }, Pending::Add) {
                        Some(id) => {
                            self.accounts.form.request = Some(id);
                            self.accounts.form.status = Status::Adding;
                        }
                        None => self.accounts.form.status = Status::Failed(Fault::Full),
                    }
                }
            }
            Action::SignInAgainForTyped => {
                // Not that one: it's let go, and the sign-in starts again for the address typed,
                // with the same client.
                if let Some((request, _, asked)) = self.accounts.other.take() {
                    let _sent = self.submit(Command::CancelGoogle { request }, Pending::Redirect);
                    let f = &mut self.accounts.form;
                    f.address.text = asked;
                    f.step = crate::accounts::Step::Google;
                    f.status = Status::Editing;
                }
                self.accounts.revision += 1;
                self.sign_in();
            }
            Action::NotNow => {
                self.accounts.allowing = None;
                self.accounts.writes = None;
                self.close_form();
                self.focus_list_after_add();
            }
            Action::OpenAgain => {
                self.cancel_sign_in();
                self.accounts.browser_late = false;
                self.sign_in();
            }
            Action::TypingEnd => self.accounts.typing = None,
            Action::Typed { text, form } => {
                use crate::accounts::Typing;
                // In the add account form, into its first field (where it was going); in
                // Settings' accounts (or Google's step), nowhere: then a Return ends the word, and
                // the next one presses the button.
                let field = form
                    .then(|| match self.accounts.form.step {
                        crate::accounts::Step::Address => Some(Field::Address),
                        crate::accounts::Step::Password => Some(Field::Password),
                        crate::accounts::Step::Client => Some(Field::ClientId),
                        crate::accounts::Step::Google => None,
                    })
                    .flatten();
                self.accounts.typing = match field {
                    Some(f) => Some(Typing::Field(f, 0)),
                    // A Return, or a Space after the letters, ends the word: the next presses.
                    None if text.is_none() || text.as_deref() == Some(" ") => None,
                    None => tx.focused().map(|k| Typing::On(k.to_owned())),
                };
                if let Some(field) = field {
                    let f = &mut self.accounts.form;
                    let e = f.edit(field);
                    e.focused = true;
                    let end = e.text.len();
                    e.set_selection(end, end);
                    e.insert(text.as_deref().unwrap_or(""));
                    f.edited(field);
                    self.accounts.revision += 1;
                }
            }
            Action::SetRole { account, role, mailbox } => {
                let _ = self.submit(Command::SetMailboxRole { account: account.clone(), role: role.to_owned(), mailbox }, Pending::Role(account));
            }
            Action::CancelRemove => self.accounts.confirm = None,
            Action::OpenDetail(account) => {
                self.accounts.own = crate::accounts::OwnAddresses::default();
                self.ask_own_addresses(account.clone());
                self.accounts.detail = Some(account);
                self.accounts.confirm = None;
                self.accounts.renaming = None;
                // The keys go to the page's way back, so Return and Space don't arm anything on it.
                tx.focus_when_shown("settings-back", false);
            }
            Action::CloseDetail => {
                if let Some(account) = self.accounts.detail.take() {
                    self.accounts.confirm = None;
                    self.accounts.renaming = None;
                    tx.focus_when_shown(format!("account-row-{account}"), true);
                }
            }
            // Confirmed: it happens in 8 s, and Undo on the row takes it back until then.
            Action::Remove(account) => {
                self.accounts.confirm = None;
                self.accounts.held_remove = Some((account.clone(), Instant::now()));
                tx.wake_at(tx.clock() + REMOVE_HOLD_SECS + 0.05);
                // Said outside Settings too, with its Undo (a notice waits for the sheet to close).
                let name = self.account_name(&account);
                let fx = self.mail.compose_notice(NoticeKind::Deleted, crate::words::fill("Removing {account}", &[("account", &name)]), None, UndoRef::Removal, REMOVE_HOLD_SECS, tx.clock());
                self.run(fx, Some(tx));
            }
            Action::UndoRemove => {
                self.accounts.held_remove = None;
                self.mail.removal_over();
            }
        }
        self.accounts.revision += 1;
    }
    fn agents_act(&mut self, act: crate::agents::Act, tx: &mut Tx) {
        let wake = self.wake_up();
        if let Some(t) = self.agents.act(act, &self.profile.path, &wake) {
            tx.copy(t);
        }
        tx.wake_after(Duration::from_secs(1));
        self.accounts.revision += 1;
    }
    fn settings_section(&self) -> crate::parts::settings::Section {
        self.settings_section
    }
    fn set_settings_section(&mut self, section: crate::parts::settings::Section) {
        if section != self.settings_section {
            self.lists_closed();
        }
        self.settings_section = section;
        self.settings_search = TextEdit::new("");
        self.accounts.detail = None;
        self.accounts.not_done = None;
        self.accounts.removed_note = None;
        self.accounts.confirm = None;
        self.accounts.renaming = None;
        self.remote.leave();
        self.phone.leave();
        let wake = self.wake_up();
        self.servers.leave(&self.profile.path, &wake);
        if section.is_ai() {
            self.enter_ai_settings();
        }
        self.accounts.revision += 1;
    }
    fn settings_search(&self) -> &TextEdit {
        &self.settings_search
    }
    fn settings_search_edit(&mut self) -> &mut TextEdit {
        self.accounts.revision += 1;
        &mut self.settings_search
    }
}

impl App {
    /// Notices were missed, as over a connection that broke: all that is on screen is read again, and who
    /// gets the mail with it.
    fn refresh_missed(&mut self) {
        self.mail.refresh_all();
        self.mail.ai.read_again();
    }

    /// Hydrates AI settings, status, recent searches, and chat sessions on engine startup / server switch.
    fn ask_ai_startup(&mut self) {
        use crate::mail::ai_state::AiReq;
        self.ask_opencode();
        self.mail.ai.ask(AiReq::Subscribe);
        self.mail.ai.read_again();
        self.mail.ai.ask(AiReq::ChatSessions);
        self.mail.ai.ask(AiReq::RecentSearches);
    }

    /// Hydrates AI config, live triage status, learned rules, and provider models on entering a page about AI.
    fn enter_ai_settings(&mut self) {
        use crate::mail::ai_state::AiReq;
        let chosen = self.mail.ai.config.as_ref().filter(|c| !c.off).map(|c| c.provider);
        self.mail.ai.ask(AiReq::ConfigGet);
        self.mail.ai.ask(AiReq::Status);
        self.mail.ai.ask(AiReq::ListRules);
        // Which models there are is asked of the provider itself, with the key: only for a page about AI,
        // and not under "No AI".
        if let Some(provider) = chosen.filter(|_| self.settings_section.is_ai()) {
            self.mail.ai.ask(AiReq::FetchModels { provider, force_refresh: false });
        }
        self.pump();
    }

    /// Single-flight guarded handler for inbox-wide triage (`CatchUp` / `RetriageAll`) shared by
    /// Settings, `Cmd+K`, and inbox header triggers.
    fn run_triage_inbox_guarded(&mut self, mode: inbox_api::TriageRunMode, tx: &mut Tx) {
        use crate::mail::ai_state::AiReq;
        self.mail.ai.expire_stale_retriage(Instant::now());
        if self.mail.ai.is_triage_running() {
            let now = tx.clock();
            let fx = self.mail.compose_notice(
                NoticeKind::Info,
                "The AI is already sorting your mail.".to_owned(),
                None,
                UndoRef::None,
                3.0,
                now,
            );
            self.run(fx, Some(tx));
            return;
        }
        let scope = Some(
            self.mail
                .ai
                .config
                .as_ref()
                .map_or(inbox_api::TriageCatchupScope::default(), |c| c.catchup_scope),
        );
        self.mail.ai.ask(AiReq::RunInbox { mode, scope });
        self.pump();
        tx.wake_at(tx.clock());
    }

    /// Single-flight guarded handler for single-thread re-triage (`Cmd+K` / Reader `"Triage now"`).
    fn retriage_thread_guarded(&mut self, key: Key, tx: &mut Tx) {
        use crate::mail::ai_state::AiReq;
        self.mail.ai.expire_stale_retriage(Instant::now());
        if self.mail.ai.is_triage_running() {
            let now = tx.clock();
            let fx = self.mail.compose_notice(
                NoticeKind::Info,
                "The AI is already sorting your mail.".to_owned(),
                None,
                UndoRef::None,
                3.0,
                now,
            );
            self.run(fx, Some(tx));
            return;
        }
        if self.mail.directory().demo() {
            let now = tx.clock();
            let fx = self.mail.compose_notice(
                NoticeKind::Info,
                "This is made-up mail. Add an account to sort your own.".to_owned(),
                None,
                UndoRef::None,
                4.0,
                now,
            );
            self.run(fx, Some(tx));
            return;
        }
        self.mail.ai.ask(AiReq::Retriage { keys: vec![key], force: true });
        self.pump();
        tx.wake_at(tx.clock());
    }

    /// Opens & focuses the Unified Sidebar in SearchAndCommands mode.
    fn open_unified_search(&mut self, tx: &mut Tx) {
        self.mail.looked(tx.clock());
        self.mail.close_overlays();
        self.blur_overlay_fields();
        if !self.mail.unified_chat.open {
            crate::parts::unified_sidebar::begin_slide(true, tx.clock());
        }
        self.mail.unified_chat.open_search();
        self.mail.unified_chat.aimed = None;
        self.mail.unified_chat.aim(self.mail.cursor_target());
        self.mail.on_ask_opened(Some(tx.clock()));
        self.unified_search.focused = true;
        self.unified_chat.focused = false;
        self.asked = Some((Wanted::UnifiedSearch, 0));
        tx.focus_when_shown(crate::parts::unified_sidebar::SEARCH_INPUT_KEY, true);
        self.pump();
    }

    /// Toggles or focuses the Unified Sidebar in AiChat mode (seeded with active thread if open).
    fn toggle_ai_chat(&mut self, tx: &mut Tx) {
        use crate::mail::unified_chat::SidebarMode;
        self.mail.looked(tx.clock());
        self.mail.close_overlays();
        self.blur_overlay_fields();
        let focused_in_unified = tx.focused().is_some_and(|k| focus_has_prefix(k, "unified-"));
        if self.mail.unified_chat.open
            && self.mail.unified_chat.mode == SidebarMode::AiChat
            && focused_in_unified
        {
            crate::parts::unified_sidebar::begin_slide(false, tx.clock());
            self.mail.unified_chat.open = false;
            self.mail.unified_chat.history_open = false;
            self.mail.unified_chat.rev += 1;
            self.mail.on_ask_closed(Some(tx.clock()));
            self.unified_chat.focused = false;
            self.unified_search.focused = false;
            self.asked = None;
            self.restore_main_focus(Some(tx));
        } else {
            if !self.mail.unified_chat.open {
                crate::parts::unified_sidebar::begin_slide(true, tx.clock());
            }
            let open = self.mail.open_key().cloned();
            self.mail.unified_chat.open_chat(open);
            self.mail.on_ask_opened(Some(tx.clock()));
            self.unified_chat.focused = true;
            self.unified_search.focused = false;
            self.asked = Some((Wanted::UnifiedChat, 0));
            tx.focus_when_shown(crate::parts::unified_sidebar::CHAT_INPUT_KEY, false);
        }
        self.pump();
    }

    /// Runs the non-destructive Escape unwind ladder for the Unified Sidebar.
    fn handle_unified_escape(&mut self, tx: &mut Tx) {
        use crate::mail::ai_state::AiReq;
        use crate::mail::unified_chat::EscOutcome;
        match self.mail.unified_chat.handle_escape() {
            EscOutcome::DismissedPopover => {}
            EscOutcome::CancelStream { run_id } => {
                if !run_id.is_empty() {
                    self.mail.ai.ask(AiReq::ChatCancel { run_id });
                    self.pump();
                }
            }
            EscOutcome::ClearDraft => {
                self.unified_chat = TextEdit::new("");
                self.unified_chat.focused = true;
            }
            EscOutcome::ClearQuery => {
                self.unified_search = TextEdit::new("");
                self.unified_search.focused = true;
            }
            EscOutcome::ReturnFocusToMail => {
                self.unified_chat.focused = false;
                self.unified_search.focused = false;
                if matches!(self.asked, Some((Wanted::UnifiedSearch | Wanted::UnifiedChat, _))) {
                    self.asked = None;
                }
                self.restore_main_focus(Some(tx));
            }
            EscOutcome::CloseSidebar => {
                crate::parts::unified_sidebar::begin_slide(false, tx.clock());
                self.mail.on_ask_closed(Some(tx.clock()));
                self.unified_chat.focused = false;
                self.unified_search.focused = false;
                if matches!(self.asked, Some((Wanted::UnifiedSearch | Wanted::UnifiedChat, _))) {
                    self.asked = None;
                }
                self.restore_main_focus(Some(tx));
            }
        }
        tx.wake_at(tx.clock());
    }

    /// Drains streaming AI chat events, mirrors engine answers into `unified_chat` and
    /// `chat_grounding`, dispatches queued follow-ups on completion, syncs AI settings inputs,
    /// surfaces toasts, and applies arriving AI drafts.
    fn sync_ai_state(&mut self, mut tx: Option<&mut Tx>) -> bool {
        use crate::mail::ai_state::AiReq;
        let mut changed = false;

        if self.mail.ai.expire_stale_retriage(Instant::now()) {
            changed = true;
        }

        if self.ai_synced_config_rev != self.mail.ai.config_rev {
            self.ai_synced_config_rev = self.mail.ai.config_rev;
            if let Some(cfg) = self.mail.ai.config.as_ref() {
                let target = cfg.custom_base_url.as_deref().unwrap_or("");
                if self.mail.ai_base_url_input.text != target {
                    self.mail.ai_base_url_input = TextEdit::new(target);
                }
                let ctx_target = cfg.personal_context.as_str();
                if ctx_target != self.ai_synced_personal_context {
                    let untouched = self.mail.ai_personal_context.text == self.ai_synced_personal_context
                        || self.mail.ai_personal_context.text.trim().is_empty();
                    self.ai_synced_personal_context = ctx_target.to_owned();
                    if untouched || !self.mail.ai_personal_context.focused {
                        self.mail.ai_personal_context = TextEdit::new(ctx_target);
                    }
                }
            }
            changed = true;
        }

        if self.ai_synced_key_saved_rev != self.mail.ai.key_saved_rev {
            self.ai_synced_key_saved_rev = self.mail.ai.key_saved_rev;
            self.mail.ai_key_input = TextEdit::new("").secure();
            crate::parts::settings::on_ai_key_saved();
            changed = true;
        }

        changed |= self.filings_answered(tx.as_deref_mut());
        if let Some(summary) = self.mail.ai.pending_retriage_toast.take() {
            let now = tx.as_deref().map_or_else(|| self.mail.last_now(), |t| t.clock());
            let fx = self.mail.compose_notice(
                NoticeKind::Info,
                summary,
                None,
                UndoRef::None,
                crate::mail::NOTICE_SECS,
                now,
            );
            self.run(fx, tx.as_deref_mut());
            changed = true;
        }

        // The setup is waiting for this very answer: its page says it, where a notice would lie behind it.
        if self.mail.ai.pending_fault_toast.is_some() && self.setup_refused() {
            changed = true;
        }
        if let Some(err_msg) = self.mail.ai.pending_fault_toast.take() {
            let now = tx.as_deref().map_or_else(|| self.mail.last_now(), |t| t.clock());
            let fx = self.mail.compose_notice(
                NoticeKind::Failed,
                err_msg,
                None,
                UndoRef::None,
                crate::mail::NOTICE_SECS,
                now,
            );
            self.run(fx, tx.as_deref_mut());
            // Keep `mail.ai.fault` visible inline when Settings › AI is open; clear elsewhere.
            if !(*self.mail.overlay() == Overlay::Settings
                && self.settings_section.is_ai())
            {
                self.mail.ai.fault = None;
            }
            changed = true;
        }

        if let Some(started) = self.mail.ai.started.take() {
            if let Some(abandoned) = self
                .mail
                .unified_chat
                .mark_run_started(started.run_id, started.session_id)
            {
                self.mail
                    .ai
                    .ask(crate::mail::ai_state::AiReq::ChatCancel { run_id: abandoned });
                self.pump();
            }
            changed = true;
        }

        if let Some(sessions) = self.mail.ai.sessions.as_ref()
            && self.mail.unified_chat.sessions != *sessions
        {
            self.mail.unified_chat.sessions = sessions.clone();
            self.mail.unified_chat.rev += 1;
            changed = true;
        }

        if let Some((session_id, messages)) = self.mail.ai.messages.take() {
            self.mail.unified_chat.load_session(session_id, messages);
            changed = true;
        }

        let events = self.mail.ai.take_chat_events();
        let mut saw_terminal = false;
        for (run_id, ev) in events {
            let terminal = matches!(
                ev,
                inbox_api::AiChatEvent::Done { .. }
                    | inbox_api::AiChatEvent::Cancelled { .. }
                    | inbox_api::AiChatEvent::Error { .. }
            );
            if self.mail.unified_chat.apply_chat_event(&run_id, &ev) {
                let _ = self.mail.chat_grounding.apply_chat_event(&ev);
                saw_terminal |= terminal;
                changed = true;
            }
        }

        if saw_terminal
            && !self.mail.unified_chat.is_streaming()
            && let Some(followup) = self.mail.unified_chat.queued_followup.take()
        {
            let trimmed = followup.trim();
            if !trimmed.is_empty() {
                let req = self
                    .mail
                    .unified_chat
                    .begin_user_turn(trimmed.to_owned(), inbox_core::time::now_ms());
                self.mail.chat_grounding.start_turn(&req.scope);
                self.mail.ai.ask(AiReq::ChatSend(req));
                changed = true;
            }
        }

        if let Some(ai_draft) = self.mail.ai.compose_notes_result.take() {
            self.apply_compose_notes_result(ai_draft);
            changed = true;
        }

        if self.mail.ai.draft.is_some()
            && self.ai_applied_draft_rev != self.mail.ai.rev
            && self.apply_ai_draft_from_state()
        {
            self.ai_applied_draft_rev = self.mail.ai.rev;
            changed = true;
        }

        if self.mail.chat_grounding.highlight.tick(Instant::now()) {
            self.mail.unified_chat.rev += 1;
            changed = true;
        }

        if changed {
            self.pump();
            if let Some(tx_ref) = tx.as_deref_mut() {
                tx_ref.wake_at(tx_ref.clock());
            }
        }
        changed
    }
}

impl crate::parts::unified_sidebar::UnifiedHost for App {
    fn unified_focus_mail(&mut self, tx: &mut Tx) {
        // The Ask fields let go, or the letters typed next go back to them.
        self.unified_chat.focused = false;
        self.unified_search.focused = false;
        if matches!(self.asked, Some((Wanted::UnifiedSearch | Wanted::UnifiedChat, _))) {
            self.asked = None;
        }
        // A message being written is what covers the list: the keys go back to its words.
        if self.composer.draft.is_some() {
            self.composer.focus(ComposeField::Body);
            tx.focus(crate::parts::compose::BODY_KEY, false);
        } else {
            self.restore_main_focus(Some(tx));
        }
    }
    fn unified(&self) -> &crate::mail::unified_chat::UnifiedSidebarState {
        &self.mail.unified_chat
    }
    fn unified_mut(&mut self) -> &mut crate::mail::unified_chat::UnifiedSidebarState {
        &mut self.mail.unified_chat
    }
    fn unified_search_edit(&mut self) -> &mut TextEdit {
        &mut self.unified_search
    }
    fn unified_chat_edit(&mut self) -> &mut TextEdit {
        &mut self.unified_chat
    }
    fn unified_ask(&mut self, req: crate::mail::ai_state::AiReq, tx: &mut Tx) {
        match &req {
            crate::mail::ai_state::AiReq::ChatSend(r) => {
                self.mail.chat_grounding.start_turn(&r.scope);
            }
            crate::mail::ai_state::AiReq::ChatDelete { session_id } => {
                if let Some(sessions) = &mut self.mail.ai.sessions {
                    sessions.retain(|s| s.id != *session_id);
                }
            }
            _ => {}
        }
        self.mail.ai.ask(req);
        self.pump();
        tx.wake_at(tx.clock());
    }

    fn unified_ask_quiet(&mut self, req: crate::mail::ai_state::AiReq) {
        self.mail.ai.ask(req);
        self.pump();
    }
    fn unified_open_search(&mut self, query: String, focus_search: bool, tx: &mut Tx) {
        let trimmed = query.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        self.mail.unified_chat.record_search(&trimmed);
        self.send(Event::FindWith(trimmed), tx);
        if focus_search {
            self.unified_chat.focused = false;
            self.unified_search.focused = false;
            self.find.focused = true;
            self.asked = Some((Wanted::Find, 0));
            tx.focus_when_shown(crate::shell::places::FIND_KEY, false);
        } else {
            // Keep keyboard focus in the Ask sidebar chat composer while search results render in center.
            self.find.focused = false;
            self.unified_chat.focused = true;
            self.asked = Some((Wanted::UnifiedChat, 0));
            tx.focus_when_shown(crate::parts::unified_sidebar::CHAT_INPUT_KEY, false);
        }
    }
    fn unified_open_citation(&mut self, key: Key, message_id: Option<String>, tx: &mut Tx) {
        let keep_focus = (!tx.mods().cmd)
            .then(|| tx.focused().map(str::to_owned))
            .flatten();
        let resolved = self
            .mail
            .chat_grounding
            .registry
            .all()
            .into_iter()
            .find(|c| c.thread_id == key)
            .cloned()
            .unwrap_or_else(|| {
                let mut c = crate::mail::chat_citations::ResolvedCitation::new(
                    0,
                    key.clone(),
                    "",
                    "",
                    "",
                );
                if let Some(mid) = message_id.clone() {
                    c = c.with_message_id(mid);
                }
                c
            });
        self.mail
            .chat_grounding
            .highlight
            .trigger_with_tx(&resolved, tx);
        if self.mail.split_on() {
            self.send(Event::SplitShow(key.clone()), tx);
        } else {
            self.send(Event::Activate(crate::mail::Item::Thread(key.clone())), tx);
        }
        if let Some(mid) = message_id {
            self.run(vec![Effect::RevealMessage(mid)], Some(tx));
        }
        if let Some(prev) = keep_focus {
            tx.focus(prev, false);
        }
    }
    fn unified_execute_proposal(&mut self, proposal: inbox_api::AiProposedAction, tx: &mut Tx) {
        let target_key = proposal
            .thread_key
            .clone()
            .or_else(|| self.mail.open_key().cloned())
            .or_else(|| match &self.mail.unified_chat.scope {
                inbox_api::AiChatScope::PinnedThread(k)
                | inbox_api::AiChatScope::FollowOpen(Some(k)) => Some(k.clone()),
                _ => None,
            })
            .or_else(|| {
                self.mail
                    .unified_chat
                    .messages
                    .iter()
                    .rev()
                    .find_map(|m| m.citations.first().map(|c| c.thread_key.clone()))
            })
            .or_else(|| match self.mail.cursor() {
                Some(crate::mail::Item::Thread(k)) => Some(k),
                _ => None,
            });
        let last = self.mail.last_change();
        if let Some(key) = target_key {
            // Its card asks whether, not where to: a page is asked about once more, by the name of its
            // site, and counts as done once it was opened (`open_page`).
            if proposal.action.url.is_some() {
                self.press_on_row(key, &proposal.action, None, tx);
                return;
            }
            let anchor = format!("unified-proposal-{}", proposal.id);
            self.execute_suggested_action(key, &proposal.action, triage_actions::Press { on_row: false, at: Some(anchor) }, true, Some(tx));
        }
        // A Done that was refused says so in its notice, and its card doesn't say "Done".
        if proposal.action.kind != inbox_api::triage::ActionKind::Archive || self.mail.last_change() != last {
            self.mail.unified_chat.mark_proposal_executed(&proposal.id);
        }
        self.pump();
        tx.wake_at(tx.clock());
    }
    fn unified_meant(&mut self, event: &Event, tx: &mut Tx) -> bool {
        // Never on a mail out of sight, as by its key: it's brought into view, and the next press acts.
        if let Some(row) = self.mail.out_of_sight(event, tx.clock()) {
            self.run(vec![crate::mail::Effect::Reveal(row)], Some(tx));
            return false;
        }
        let now = self.mail.cursor_target();
        if self.mail.picking() || !crate::mail::for_this_mail(event) || self.mail.unified_chat.aimed.as_ref().is_none_or(|at| *at == now) {
            return true;
        }
        // That mail left meanwhile, and what's listed is its neighbour's: said, and nothing done. The
        // next press is for the one the keys are on now.
        self.mail.unified_chat.aimed = Some(now);
        self.mail.unified_chat.rev += 1;
        let fx = self.mail.compose_own_notice(NoticeKind::Info, crate::words::TARGET_GONE.to_owned(), None, UndoRef::None, 5.0, tx.clock());
        self.run(fx, Some(tx));
        false
    }
    fn unified_run(&mut self, event: Event, tx: &mut Tx) {
        self.run_found(event, false, tx);
        // The keys may be on another mail by that, which the next one is for.
        self.mail.unified_chat.aimed = None;
    }
    fn unified_closed(&mut self, tx: &mut Tx) {
        self.mail.on_ask_closed(Some(tx.clock()));
        self.unified_chat.focused = false;
        self.unified_search.focused = false;
        if matches!(self.asked, Some((Wanted::UnifiedSearch | Wanted::UnifiedChat, _))) {
            self.asked = None;
        }
        tx.wake_at(tx.clock());
    }
}

impl Drop for App {
    fn drop(&mut self) {
        for path in self.opened_files.borrow().iter() {
            let _removed = std::fs::remove_file(path);
        }
        if let Some(e) = self.take_engine() {
            if self.profile.disposable {
                // A throwaway profile goes once the engine has let it go.
                e.join();
                let _removed = std::fs::remove_dir_all(&self.profile.path);
            } else {
                e.shutdown();
            }
        }
    }
}

/// How long a restored cursor's row may take to come with its list.
const RESTORE_CURSOR: Duration = Duration::from_millis(700);
/// How long the service may be away before the window says so.
const LINK_QUIET: Duration = Duration::from_secs(3);
/// How often it's looked up whether this computer's service keeps ending.
#[cfg(not(target_arch = "wasm32"))]
const SERVICE_LOOK: Duration = Duration::from_secs(15);
/// How long a service that can't be started again is waited for.
const LINK_GIVE_UP: Duration = Duration::from_secs(20);

/// A text field the app can give the keys to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wanted {
    Compose(ComposeField),
    Reply,
    Find,
    Query,
    UnifiedSearch,
    UnifiedChat,
    Form(Field),
    Rename,
}

/// The conversation gliding to a reply opening at its end (Superhuman's: about 208 ms).
const REPLY_SCROLL: rune::Spring = rune::Spring::new(0.21, 0.0);
/// Past any conversation's end: a scroll offset clamps to the content's end.
const END_OF_PAGE: f32 = 1.0e7;

/// A message's notice past its hold (`App::tend_send_notice`): "Sending…" stays up this long
/// for the server to take it; "Sent" and "Undone" this long, a moment to be read.
const SENDING_SECS: f64 = 8.0;
const SENDING_MAX: f64 = 60.0;
const SENT_SECS: f64 = 2.5;
const UNDONE_SECS: f64 = 2.5;

/// Said by Send while a forward's files haven't come (4W4); gone once they're listed (5N1).
const FILES_COMING: &str = "The forwarded message's files are still coming. Send again when they're listed.";

/// How long a mailbox's list holds its top while its first pages land (B5: as later pages were
/// measured, the virtual rows could glide a just-opened list 1,500 pt down).
const TOP_HOLD_SECS: f64 = 0.6;
/// How long the letters after a refused field-opening command are swallowed, at most (4W3).
const SWALLOW_SECS: f64 = 0.8;
/// How long a confirmed account removal waits, Undo in reach, before it happens.
const REMOVE_HOLD_SECS: f64 = 8.0;
/// As the service answers what only the app on its own computer may do.
fn only_there() -> Fault {
    Fault::Provider(inbox_api::ProviderFailure::local(inbox_api::FailureKind::Permission, "onlyOnTheMac"))
}

impl App {
    /// A letter command that can't run where the keys are: one line why when it would have
    /// opened a field, and the typing after it goes nowhere.
    fn refused(&mut self, key: inbox_core::Hotkey, tx: &mut Tx) {
        let now = tx.clock();
        // Over Settings or another sheet the letters were never meant for the mailbox behind it:
        // nothing to explain ("a" in Settings isn't a refused Reply all), nothing swallowed.
        if *self.mail.overlay() != Overlay::None {
            return;
        }
        // A new message covers the list: the letters weren't meant for the row behind it.
        if self.mail.composing_new() {
            return;
        }
        // V on a Gmail conversation: Gmail has labels where other mail has folders.
        let here = self.mail.open_key().cloned().or_else(|| match self.mail.cursor() {
            Some(crate::mail::Item::Thread(k)) => Some(k),
            _ => None,
        });
        // (On a sender's folded row there's no one conversation to answer.)
        let anything = here.is_some();
        let gmail = here.as_ref().and_then(|k| self.mail.directory().account(&k.account)).is_some_and(|a| a.info.kind == "google");
        let why = match key.key {
            // Several picked: a reply or a forward is to one conversation (4R1).
            inbox_core::Key::Char('r' | 'a') if self.mail.picking() && !key.primary => Some(if matches!(self.mail.selection(), crate::mail::Selection::Reading { .. }) { "You can reply to one conversation at a time." } else { "You can reply to one conversation at a time. Press Escape to clear the selection." }),
            inbox_core::Key::Char('f') if self.mail.picking() && !key.primary => Some(if matches!(self.mail.selection(), crate::mail::Selection::Reading { .. }) { "You can forward one conversation at a time." } else { "You can forward one conversation at a time. Press Escape to clear the selection." }),
            inbox_core::Key::Char('v') if anything && gmail && !key.primary => Some("Gmail uses labels instead of folders. Press L to add or change one."),
            // No Gmail account: there are only folders, and L files as V does.
            inbox_core::Key::Char('l') if !anything && !key.primary && !self.mail.directory().any_labels() => crate::mail::commands::refused_why(inbox_core::Hotkey::plain(inbox_core::Key::Char('v')), false),
            _ => crate::mail::commands::refused_why(key, anything),
        };
        let why = why.map(|w| match key.key {
            // Made-up mail: it's not this conversation that can't.
            inbox_core::Key::Char('h' | 'b') if anything && self.mail.directory().demo() => crate::words::DEMO_REMINDER.to_owned(),
            // Superhuman's key where Gmail's are set, or the other way round.
            inbox_core::Key::Char('h' | 'b') if self.mail.offers_reminder() => crate::mail::commands::remind_by(&crate::keybindings::keys_for("remind")),
            _ => w.to_owned(),
        });
        if let Some(why) = why {
            // The rest of the word meant for the field that didn't open goes nowhere (4W3); only
            // with this line saying why, and only for a key that would have opened a field.
            if opens_field(key) {
                self.swallow_until = now + SWALLOW_SECS;
            }
            let fx = self.mail.compose_notice(NoticeKind::Failed, why.clone(), None, UndoRef::None, 3.0, now);
            self.run(fx, Some(tx));
            tx.announce(why, rune::LiveRegion::Polite);
        }
    }

    /// A command found by its words, in the command menu or in the box. `alone`: the menu was opened on
    /// one mail, whatever is picked.
    fn run_found(&mut self, event: Event, alone: bool, tx: &mut Tx) {
        match event {
            // A row's button, from here: its row may be out of sight, and its button shows only under
            // the pointer. An answer to an invitation tells someone else: asked first, as by its key.
            Event::RunRowAction { key, action } if action.kind.answered().is_some() => self.ask_row_answer(key, action, None, tx),
            Event::RunRowAction { key, action } => self.press_on_row(key, &action, None, tx),
            Event::Glance(crate::mail::smart::Act::SignIn(key, Some(link))) => self.press_on_row(key, &sign_in(link), None, tx),
            // A tab or a place of the sidebar, for all that are picked or for the one mail.
            Event::MoveTriage { key, bucket, section, label } => {
                let keys = if alone || !self.mail.picking() { vec![key] } else { self.mail.picked().to_vec() };
                self.move_triage(keys, bucket, section, label, Some(tx));
                self.pump();
                tx.wake_at(tx.clock());
            }
            event => self.send(event, tx),
        }
    }

    /// Whether this key is the one that just opened a field: its auto-repeat, or a second press
    /// before it came back up or before the field it opened has the keys (4N7, 4B2, 5W1). It
    /// goes nowhere. Any other key ends the guard; so does a press after both.
    pub(crate) fn blocks_opener(&mut self, ev: &KeyEvent, tx: &Tx) -> bool {
        let Some((c, released)) = self.opener else { return false };
        if matches!(ev.key, rune::Key::Modifier { .. }) {
            return false;
        }
        let same = !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && typed(ev).is_some_and(|t| t.chars().eq(std::iter::once(c)));
        if same && (tx.key_repeat() || !released || self.asked.is_some()) {
            return true;
        }
        self.opener = None;
        false
    }

    /// The text field that wants the keys: the one whose edit is marked focused.
    fn wanted_field(&self) -> Option<Wanted> {
        let c = &self.composer;
        // Only a field on screen.
        if c.draft.is_some() && self.composer_in_sight() {
            for f in [ComposeField::To, ComposeField::Cc, ComposeField::Bcc, ComposeField::Subject, ComposeField::Body, ComposeField::Quote] {
                if c.edit_ref(f).focused {
                    return Some(Wanted::Compose(f));
                }
            }
        }
        if self.reply.focused {
            return Some(Wanted::Reply);
        }
        if self.find.focused && self.mail.finder().is_some() && self.mail.list_shown() {
            return Some(Wanted::Find);
        }
        if self.query.focused && matches!(self.mail.overlay(), Overlay::Commands { .. }) {
            return Some(Wanted::Query);
        }
        if self.mail.unified_chat.open {
            if self.unified_search.focused && self.mail.unified_chat.mode == crate::mail::unified_chat::SidebarMode::SearchAndCommands {
                return Some(Wanted::UnifiedSearch);
            }
            if self.unified_chat.focused && self.mail.unified_chat.mode == crate::mail::unified_chat::SidebarMode::AiChat {
                return Some(Wanted::UnifiedChat);
            }
        }
        if matches!(self.mail.overlay(), Overlay::AddAccount { .. }) {
            let form = &self.accounts.form;
            for (f, e) in [(Field::Name, &form.name), (Field::Address, &form.address), (Field::Server, &form.server), (Field::Port, &form.port), (Field::Username, &form.username), (Field::OutServer, &form.out_server), (Field::OutPort, &form.out_port), (Field::Password, &form.password), (Field::Redirect, &form.redirect)] {
                if e.focused {
                    return Some(Wanted::Form(f));
                }
            }
        }
        self.accounts.renaming.as_ref().filter(|(_, e)| e.focused).map(|_| Wanted::Rename)
    }

    /// Typing that arrived before its field had the keys: into the field, as if typed there.
    fn type_into(&mut self, w: Wanted, text: &str, tx: &mut Tx) {
        match w {
            Wanted::Compose(f) => {
                self.composer.edit(f).insert(text);
                self.compose_edited(f, tx);
            }
            Wanted::Reply => self.reply.insert(text),
            Wanted::Find => {
                self.find.insert(text);
                let q = self.find.text.clone();
                self.send(Event::FindQuery(q), tx);
            }
            Wanted::Query => {
                self.query.insert(text);
                let q = self.query.text.clone();
                self.send(Event::CommandQuery(q), tx);
            }
            Wanted::UnifiedSearch => {
                self.unified_search.insert(text);
                let q = self.unified_search.text.clone();
                let trimmed = q.trim();
                let matched = if !trimmed.is_empty() {
                    crate::parts::commands::match_commands(&self.mail, trimmed, 5)
                } else {
                    Vec::new()
                };
                let has_strong = matched.first().is_some_and(crate::parts::commands::MatchedCommand::is_strong);
                let top_key = matched.first().map(|m| m.row_key.as_str());
                self.mail.unified_chat.set_query(q.clone(), has_strong, false, top_key);
                self.mail.unified_chat.aim(self.mail.cursor_target());
                if !trimmed.is_empty() && !trimmed.starts_with('>') {
                    let limit = self.mail.unified_chat.search_limit.max(crate::parts::unified_sidebar::UNIFIED_SEARCH_INITIAL_LIMIT);
                    self.mail.ai.ask(crate::mail::ai_state::AiReq::UnifiedSearch {
                        query: trimmed.to_owned(),
                        limit,
                    });
                    self.pump();
                }
            }
            Wanted::UnifiedChat => {
                self.unified_chat.insert(text);
                self.mail.unified_chat.chat_draft = self.unified_chat.text.clone();
                self.mail.unified_chat.rev += 1;
            }
            Wanted::Form(f) => self.accounts.form.edit(f).insert(text),
            Wanted::Rename => {
                if let Some((_, e)) = &mut self.accounts.renaming {
                    e.insert(text);
                }
            }
        }
        self.composer.revision += 1;
        self.accounts.revision += 1;
    }
}

/// What a key types, if it types (no Command or Control): letters, digits, punctuation, space.
fn typed(ev: &KeyEvent) -> Option<&str> {
    match &ev.key {
        rune::Key::Text(t) if !ev.mods.cmd && !ev.mods.ctrl && !t.is_empty() => Some(t.as_str()),
        _ => None,
    }
}

/// True when any segment in a Rune focus key path starts with `prefix`.
fn focus_has_prefix(k: &str, prefix: &str) -> bool {
    k.split('/').any(|seg| seg.starts_with(prefix))
}

/// The text fields whose typing keys stay theirs.
pub(crate) fn typing(tx: &Tx) -> bool {
    matches!(
        tx.focused(),
        Some(k) if {
            let leaf = k.rsplit('/').next().unwrap_or(k);
            k.ends_with(thread::REPLY_KEY)
                || k.ends_with(commands::INPUT_KEY)
                || k.ends_with(crate::shell::places::FIND_KEY)
                || k.ends_with(thread::FIND_FIELD_KEY)
                || k.ends_with(crate::parts::settings::SEARCH_KEY)
                || k.ends_with(crate::parts::unified_sidebar::SEARCH_INPUT_KEY)
                || k.ends_with(crate::parts::unified_sidebar::CHAT_INPUT_KEY)
                || focus_has_prefix(k, "ai-")
                || k.contains("account-field")
                || leaf.ends_with("rename-field")
                || leaf == "mac-name-field"
                || leaf == "invite-field"
                || leaf == "opencode-address"
                || leaf == "opencode-password"
                || focus_has_prefix(k, "snippet-")
                || focus_has_prefix(k, "signature-")
                || focus_has_prefix(k, "rule-")
                || crate::parts::compose::is_field(k)
                || crate::parts::compose::is_field(leaf)
        }
    )
}

/// A file or picture dropped anywhere in the window (the root's handler; the composer's own
/// catches drops on it first): the files join the open draft, or with none open a new message
/// starts with them.
pub(crate) fn dropped_files(s: &mut App, files: &[std::path::PathBuf], tx: &mut Tx) {
    // While an account is being added it's for that: the client's downloaded file on its step,
    // and nothing of a message.
    if s.adding_account() {
        if s.wants_client_file()
            && let Some(path) = files.first()
        {
            s.client_file(path, tx);
        }
        return;
    }
    if s.composer.draft.is_none() {
        s.send(Event::Compose(crate::compose::Mode::New), tx);
    }
    s.compose_attach(files, tx);
}

/// Tab and Shift-Tab go round the search place while it's open (field, scope, Close, the
/// results, the filter chips, and round again), so the keys never slip from a query onto the
/// sidebar or the reader unnoticed; Escape leaves it. Called by the field's keys and the chips'
/// row (shell/column.rs). True when it took the key.
pub(crate) fn search_cycle(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // A composition in the search field: its keys are the input method's (no result opened, no
    // suggestion taken, no Tab out).
    if s.find.is_composing() {
        return true;
    }
    // "/" held, or pressed twice, opened search: it doesn't type a slash there; a held
    // Return opens one result, a held Escape closes one thing (4B2).
    if s.blocks_opener(ev, tx) || (tx.key_repeat() && matches!(ev.key, rune::Key::Enter | rune::Key::Escape)) {
        return true;
    }
    if ev.key != rune::Key::Tab || ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || s.mail.finder().is_none() {
        return false;
    }
    // The filters' last control, not From…: Date and Files after it were out of reach.
    let last = crate::shell::places::last_filter();
    match (tx.focused(), ev.mods.shift) {
        (Some(k), false) if k == last => {
            s.find.focused = true;
            true
        }
        (Some(k), true) if k == crate::shell::places::FIND_KEY => {
            s.find.focused = false;
            tx.focus(last, true);
            true
        }
        _ => false,
    }
}

/// Who has the keys: a text field (it types them), the composer (any of its controls: tokens,
/// Cc Bcc, From, the quote control, Send, Discard, suggestions), or the app's own commands (the
/// list, the reader, an overlay's keys). The one place this is decided; `on_key` acts on it.
enum Holder {
    Field,
    /// The composer, and the field a letter typed there belongs in.
    Composer(Option<ComposeField>),
    /// The search place's controls (its scope and Close): letters go to its field.
    Search,
    /// The unified right-hand Search / Commands / AI Chat sidebar (`unified-*`).
    Unified,
    App,
}

/// Whether the list and the reader have the keys (`holder` says App): the menu bar's single-key
/// items act only then (`native::menu`).
pub(crate) fn app_has_keys(s: &App, tx: &Tx) -> bool {
    matches!(holder(s, tx), Holder::App)
}

fn holder(s: &App, tx: &Tx) -> Holder {
    let moving = s.composer.draft.is_some() && s.composer.moving.is_some();
    match tx.focused() {
        _ if typing(tx) => Holder::Field,
        Some(k) if s.composer.draft.is_some() && crate::parts::compose::holds(k) => Holder::Composer(crate::parts::compose::field_near(k)),
        // Between a key that moves the keyboard to a composer field and the frame that gives it
        // to the field, nothing has focus: the keys are still the composer's, for that field.
        None if s.composer.draft.is_some() && matches!(s.wanted_field(), Some(Wanted::Compose(_))) => match s.wanted_field() {
            Some(Wanted::Compose(f)) => Holder::Composer(Some(f)),
            _ => Holder::App,
        },
        // Or to one of its controls (Shift-Tab round to Discard, a recipient selected).
        None if moving => Holder::Composer(None),
        Some(k) if (k.starts_with("find-") || k.starts_with("chip-")) && s.mail.finder().is_some() => Holder::Search,
        Some(k) if s.mail.unified_chat.open && focus_has_prefix(k, "unified-") => Holder::Unified,
        // The search place with nothing found: the list beside it shows no match, so its
        // keys (Return there moves them to it) act on nothing, rather than on the mailbox
        // behind the search.
        k if s.mail.finder().is_some_and(|f| f.hits.is_empty()) && k.is_none_or(|k| k == list::KEY) => Holder::Search,
        // A press on the composer's empty space, or on the conversation behind it (its page, a
        // formatted message's view), took the keys off every control while the composer holds
        // the person's words (73): they stay the
        // composer's, the message's, so the next sentence is never run as commands. Escape,
        // Discard, Send, ⌘ chords and opening something on purpose (a row, a mailbox) still act.
        k if s.composer.draft.as_ref().is_some_and(|d| !d.is_empty() || s.composer.has_words()) && k.is_none_or(|k| k == "reader" || k == thread::KEY || k.starts_with("conversation-") || k == crate::parts::compose::SCROLL_KEY || k == "new-message" || k.starts_with("html-")) => {
            Holder::Composer(Some(ComposeField::Body))
        }
        // Or on the list beside it where no row is (a day's heading, the space under the rows),
        // by pointer: the list has focus, but nothing was opened. A press on another row opens it
        // (the reply closes, and this no longer holds); the list reached by keyboard acts.
        Some(k) if k == list::KEY && !tx.focus_visible() && *s.mail.reply() != crate::mail::Reply::Closed && s.composer.draft.as_ref().is_some_and(|d| !d.is_empty() || s.composer.has_words()) => {
            Holder::Composer(Some(ComposeField::Body))
        }
        _ => Holder::App,
    }
}

/// Extracts a digit (`'1'..='9'`, `'0'`) from a clean primary-modifier chord (`⌘1`..`⌘0` on macOS,
/// `Ctrl+1`..`Ctrl+0` elsewhere) for left-sidebar navigation.
pub(crate) fn sidebar_shortcut_digit(ev: &KeyEvent, key_base: Option<char>) -> Option<char> {
    if !ev.mods.cmd || ev.mods.alt || ev.mods.shift {
        return None;
    }
    #[cfg(target_os = "macos")]
    if ev.mods.ctrl {
        return None;
    }
    #[cfg(not(target_os = "macos"))]
    if ev.mods.logo {
        return None;
    }
    let from_key = match &ev.key {
        rune::Key::Command(c) => Some(*c),
        rune::Key::Text(t) => {
            let mut chars = t.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            Some(c)
        }
        _ => None,
    };
    from_key
        .filter(|c| c.is_ascii_digit())
        .or_else(|| key_base.filter(|c| c.is_ascii_digit()))
}

/// Extracts a digit (`'1'..='9'`) from `⌥⌘1`..`⌥⌘9` (or `Ctrl+Alt+1`..`9` off macOS) for account
/// switching (`All accounts`, `Personal`, `Work`, ...). Uses `key_base` fallback because Option
/// remaps digit keys on macOS (e.g. `⌥1` -> `'¡'`).
pub(crate) fn account_shortcut_digit(ev: &KeyEvent, key_base: Option<char>) -> Option<char> {
    if !ev.mods.cmd || !ev.mods.alt || ev.mods.shift {
        return None;
    }
    #[cfg(target_os = "macos")]
    if ev.mods.ctrl {
        return None;
    }
    #[cfg(not(target_os = "macos"))]
    if ev.mods.logo {
        return None;
    }
    let from_key = match &ev.key {
        rune::Key::Command(c) => Some(*c),
        rune::Key::Text(t) => {
            let mut chars = t.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            Some(c)
        }
        _ => None,
    };
    let digit = from_key
        .filter(|c| matches!(c, '1'..='9'))
        .or_else(|| key_base.filter(|c| matches!(c, '1'..='9')))?;
    Some(digit)
}

/// Hears modifier key press/release transitions (and automatic clear on window blur) so holding
/// `⌘` (or `Ctrl` off macOS) swaps numbered left-sidebar icons into `[1]..[0]` badges.
pub(crate) fn on_modifiers(_s: &mut App, mods: rune::Mods, tx: &mut Tx) {
    if !crate::parts::sidebar::update_modifiers(mods) {
        tx.live_only();
    }
}

/// Where a plain `1`–`5` key press routes when `Holder::App` is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NumberKeyTarget {
    /// Trigger the `idx`-th contextual bottom reader pill (if `idx < parts::chips::KEYS.len()`),
    /// staying quietly in the reader when no pill sits at `idx`.
    ReaderPill(usize),
    /// Switch to the `idx`-th Home tab (Needs you, Updates, New people, Waiting on, Sign-ins).
    HomeTab(usize),
    /// Do not intercept (e.g. search results list while not reading a thread).
    PassThrough,
}

/// Decides whether a plain `1`–`5` digit (`idx = 0..=4`) targets the open reader's bottom
/// suggestion pills or Home tabs.
pub(crate) fn route_number_key(mail: &crate::mail::Mail, idx: usize) -> NumberKeyTarget {
    if !mail.going() && crate::parts::chips::reader_shortcuts_active(mail) {
        NumberKeyTarget::ReaderPill(idx)
    } else if mail.finder().is_none() {
        NumberKeyTarget::HomeTab(idx)
    } else {
        NumberKeyTarget::PassThrough
    }
}

/// Keys the focused control passed on, or every key while nothing has focus.
pub(crate) fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    s.mail.leave_hidden(ev.mods.cmd);
    let Some(ev) = enter::heard(s, ev, tx) else { return true };
    let ev = &ev;
    // The key that just opened a field doesn't type into it (4N7, 4B2): held, or pressed twice.
    if s.blocks_opener(ev, tx) {
        return true;
    }
    // The first run's setup is up: its own keys, and none for the mail behind it.
    if let Some(taken) = s.connected_key(ev, tx).or_else(|| s.setup_key(ev, tx)) {
        return taken;
    }
    // The first run has no mail for a letter to act on. Typed before the address field has the keys
    // (the page is still coming in, and what is under it may still have them), it is the address's.
    if s.onboard.shown && s.onboard.setup.is_none() && matches!(s.mail.overlay(), crate::mail::Overlay::None | crate::mail::Overlay::AddAccount { .. }) && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && let rune::Key::Text(t) = &ev.key {
        if s.onboard.stage == crate::onboard::Stage::Welcome && tx.focused().is_none_or(|k| !focus_has_prefix(k, "onboard-")) && !s.accounts.form.busy() {
            // (No address has a space in it.)
            if t.trim().is_empty() {
                return true;
            }
            let typed = format!("{}{t}", s.accounts.form.address.text);
            s.accounts.form.address.replace_text(typed);
            s.onboard_edited(crate::onboard::kit::Field::Address, tx);
            crate::onboard::focus_page(&s.onboard, &s.accounts.form, &s.accounts, tx);
        }
        return true;
    }
    // Left sidebar navigation (`⌘1`..`⌘9`, `⌘0` on macOS; `Ctrl+1`..`Ctrl+0` elsewhere) and
    // account switching (`⌥⌘1`..`⌥⌘9`, or `Ctrl+Alt+1`..`9` elsewhere).
    if s.preview.is_none()
        && matches!(*s.mail.overlay(), Overlay::None | Overlay::Switcher { .. })
    {
        if let Some(digit) = sidebar_shortcut_digit(ev, tx.key_base()) {
            if tx.key_repeat() {
                return true;
            }
            if crate::parts::sidebar::activate_shortcut(s, digit, tx) {
                return true;
            }
        }
        if let Some(digit) = account_shortcut_digit(ev, tx.key_base()) {
            if tx.key_repeat() {
                return true;
            }
            let idx = (digit as usize) - ('1' as usize);
            if let Some((_, scope, _, _)) = crate::mail::commands::account_choices(&s.mail).into_iter().nth(idx) {
                let switcher_open = matches!(*s.mail.overlay(), Overlay::Switcher { .. });
                s.send(Event::SetScope(scope), tx);
                if switcher_open {
                    s.send(Event::CloseOverlay, tx);
                }
                tx.focus_when_shown(list::KEY, false);
                return true;
            }
        }
    }
    // F6 with nothing focused: the keys to the notice's button. (With something focused the window's
    // panes take F6 before this hears it: the list and the notice listen for themselves.)
    if crate::parts::notice::reach(&s.mail, ev, tx) || crate::parts::own_addresses::reach(&s.accounts, ev, tx) {
        return true;
    }
    #[cfg(all(not(target_os = "macos"), not(target_arch = "wasm32")))]
    if crate::native::on_ctrl_chord(s, ev, tx) {
        return true;
    }
    // Aplos Unified Sidebar & Reader AI shortcuts (before single-key and legacy command handlers).
    if !ev.mods.alt {
        // Cmd+K -> open/focus Unified Sidebar in SearchAndCommands (toggle closed if already empty there).
        if ev.is_command('k') && !ev.mods.shift {
            if s.mail.unified_chat.open
                && s.mail.unified_chat.mode == crate::mail::unified_chat::SidebarMode::SearchAndCommands
                && s.mail.unified_chat.query.trim().is_empty()
                && tx.focused().is_some_and(|k| k.ends_with(crate::parts::unified_sidebar::SEARCH_INPUT_KEY))
            {
                s.handle_unified_escape(tx);
            } else {
                s.send(Event::OpenUnifiedSearch, tx);
            }
            return true;
        }
        // Cmd+L, Cmd+Shift+L (when not composing, where Shift+Cmd+L is Send Later), or Cmd+Shift+K
        // -> toggle/focus Unified Sidebar in AiChat mode.
        if (ev.is_command('l') && (!ev.mods.shift || s.composer.draft.is_none()))
            || (ev.is_command('k') && ev.mods.shift)
        {
            s.send(Event::ToggleAiChat, tx);
            return true;
        }
        // Cmd+Shift+F -> always open Unified Sidebar Search.
        if ev.is_command('f') && ev.mods.shift {
            s.send(Event::OpenUnifiedSearch, tx);
            return true;
        }
        // Cmd+F -> in-thread FindHere when reading a thread (switching Summary -> Full first),
        // Unified Sidebar Search when in the list.
        if ev.is_command('f') && !ev.mods.shift && *s.mail.overlay() == Overlay::None {
            if matches!(s.mail.selection(), crate::mail::Selection::Reading { .. }) {
                if let Some(key) = s.mail.open_key().cloned() {
                    crate::parts::thread::summary::ensure_full(&key);
                }
                s.send(Event::FindHere, tx);
            } else {
                s.send(Event::OpenUnifiedSearch, tx);
            }
            return true;
        }
        // Cmd+J when composer is open -> Aplos "Write from notes" (also when a non-TextEdit
        // compose control or card background has focus, so it never falls through to legacy Write).
        if ev.is_command('j')
            && !ev.mods.shift
            && !ev.mods.ctrl
            && *s.mail.overlay() == Overlay::None
            && s.composer.draft.is_some()
        {
            let tone = s.composer.ai_notes_tone;
            s.send(Event::ComposeFromNotes { tone }, tx);
            return true;
        }
    }
    // Deterministic Escape unwind ladder (priority order):
    // 1. Active popover / menu / AI stream (composer From/Later popovers, unified popover/stream)
    // 2. Inline Find (in-thread Find bar or list Finder when no modal covers it)
    // 3. Settings / Modal overlay (or Quick Look preview)
    // 4. Unified Search / Ask sidebar (non-destructive unwind, restores focus to list/reader)
    // 5. Inline Compose (saves draft, closes composer, restores focus to reader/list)
    // 6. Pending G chord -> Back / Clear selection / Dismiss notice (via event_for_key below)
    if ev.key == rune::Key::Escape && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
        if tx.key_repeat() {
            return true;
        }
        // 1. Popovers / menus / active AI stream.
        if s.composer.from_open || s.composer.to_open {
            (s.composer.from_open, s.composer.to_open) = (false, false);
            s.composer.revision += 1;
            return true;
        }
        if s.composer.later_open {
            s.composer.later_open = false;
            s.composer.later.focused = false;
            s.composer.revision += 1;
            return true;
        }
        if s.mail.unified_chat.open
            && (s.mail.unified_chat.history_open
                || s.mail.unified_chat.confirming_proposal_id.is_some()
                || s.mail.unified_chat.is_streaming())
        {
            s.handle_unified_escape(tx);
            return true;
        }
        // 2. Inline Find (when no modal overlay sits above it).
        if *s.mail.overlay() == Overlay::None {
            if s.mail.thread_find().is_some() {
                s.send(Event::ThreadFindClose, tx);
                return true;
            }
            if s.mail.finder().is_some()
                && (s.find.focused || matches!(holder(s, tx), Holder::Search))
            {
                s.find.focused = false;
                s.send(Event::FindClose, tx);
                return true;
            }
        }
        // 3. Quick Look preview or Settings / Modal overlays.
        if s.preview.is_some() {
            s.close_quick_look();
            s.restore_main_focus(Some(tx));
            return true;
        }
        if *s.mail.overlay() != Overlay::None {
            if matches!(s.mail.overlay(), Overlay::Rule { .. })
                && s.mail.rules().sheet.as_ref().is_some_and(|x| x.confirm)
            {
                s.send(Event::Rule(crate::mail::rules::Act::AskDelete(false)), tx);
                return true;
            }
            if *s.mail.overlay() == Overlay::Settings && (s.cancel_remove() || s.remote_back()) {
                return true;
            }
            s.send(Event::CloseOverlay, tx);
            return true;
        }
        // 4. Unified Search / Ask sidebar.
        if s.mail.unified_chat.open {
            let focused_in_unified = tx.focused().is_some_and(|k| focus_has_prefix(k, "unified-"));
            if focused_in_unified {
                s.handle_unified_escape(tx);
                return true;
            }
            if s.mail.unified_chat.mode == crate::mail::unified_chat::SidebarMode::SearchAndCommands {
                crate::parts::unified_sidebar::begin_slide(false, tx.clock());
                s.mail.unified_chat.open = false;
                s.mail.unified_chat.rev += 1;
                s.mail.on_ask_closed(Some(tx.clock()));
                s.unified_search.focused = false;
                s.unified_chat.focused = false;
                if matches!(s.asked, Some((Wanted::UnifiedSearch | Wanted::UnifiedChat, _))) {
                    s.asked = None;
                }
                s.restore_main_focus(Some(tx));
                tx.wake_at(tx.clock());
                return true;
            }
        }
        // 5. Inline Compose / New Message composer.
        if s.composer.draft.is_some() || *s.mail.reply() != crate::mail::Reply::Closed {
            if *s.mail.reply() != crate::mail::Reply::Closed {
                s.send(Event::CloseReply, tx);
            } else {
                s.compose(ComposeAct::Close, Some(tx));
                s.restore_main_focus(Some(tx));
            }
            return true;
        }
        // 6. Pending G navigation chord (cancel without leaving the open thread).
        if s.mail.going() {
            s.send(Event::Go('\0'), tx);
            return true;
        }
    }
    if let Holder::Unified = holder(s, tx) {
        if !(ev.mods.cmd || ev.key == rune::Key::Escape) {
            return true;
        }
    }
    // Plain 1–5 digits when not typing in any text input, overlay, composer, or sidebar:
    // - While actively reading a conversation (Zen reader, or Split view with Reader focus) and
    //   not mid-`G` chord: `1`–`3` trigger the visible bottom AI action / quick-reply pills via
    //   `parts::chips::trigger_shortcut`, and `1`–`5` stay quietly in the reader if no pill sits
    //   at that index (never accidentally kicking the user out to another Home tab).
    // - Otherwise (inbox list, Split view with List focus, or `G 1..5`): `1`–`5` switch Home tabs
    //   (Needs you, Updates, New people, Waiting on, Sign-ins).
    if !typing(tx)
        && matches!(holder(s, tx), Holder::App)
        && *s.mail.overlay() == Overlay::None
        && !s.mail.sender_overlay()
        && s.composer.draft.is_none()
        && *s.mail.reply() == crate::mail::Reply::Closed
        && s.mail.browse_place().is_none()
        && !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && !ev.mods.shift
        && let rune::Key::Text(t) = &ev.key
        && let Some((digit, idx)) = match t.as_str() {
            "1" => Some(('1', 0usize)),
            "2" => Some(('2', 1)),
            "3" => Some(('3', 2)),
            "4" => Some(('4', 3)),
            "5" => Some(('5', 4)),
            _ => None,
        }
    {
        match route_number_key(&s.mail, idx) {
            NumberKeyTarget::ReaderPill(pill_idx) => {
                if tx.key_repeat() {
                    return true;
                }
                if pill_idx < crate::parts::chips::KEYS.len()
                    && crate::parts::chips::trigger_shortcut(s, pill_idx, tx)
                    && s.wanted_field().is_some()
                {
                    s.opener = Some((digit, false));
                }
                return true;
            }
            NumberKeyTarget::HomeTab(tab_idx) => {
                if tx.key_repeat() {
                    return true;
                }
                if s.mail.going() {
                    s.send(Event::Go('\0'), tx);
                }
                if crate::mail::receipts_view::is_records_scope(s.mail.band_scope()) {
                    let summaries = crate::mail::receipts_view::summaries_from_mail(&s.mail);
                    let view = crate::mail::receipts_view::ReceiptsView::build(&summaries, &s.mail.receipts, s.mail.clock());
                    if let Some(&filter) = view.category_counts.visible_filters().get(tab_idx) {
                        crate::shell::turn::note_nav_source(crate::shell::turn::NavSource::TopTabs);
                        if matches!(s.mail.selection(), crate::mail::Selection::Reading { .. }) {
                            s.send(Event::Back, tx);
                        }
                        s.mail.receipts_show(|r| r.set_filter(filter));
                        crate::shell::turn::tend(&s.mail, tx);
                        tx.scroll_to_instant(list::KEY, 0.0, 0.0);
                        tx.focus_when_shown(list::KEY, false);
                    }
                    return true;
                }
                let target_tab = if tab_idx == 4 {
                    (s.mail.signins_here() > 0).then_some(crate::mail::signin::HOME_SIGNINS)
                } else if s.mail.settings().ai_home_sorting {
                    inbox_core::views::HOME_SECTIONS.get(tab_idx).copied()
                } else if tab_idx == 0 {
                    Some(inbox_core::views::HOME_NEEDS_YOU)
                } else {
                    None
                };
                if let Some(tab) = target_tab {
                    crate::shell::turn::note_nav_source(crate::shell::turn::NavSource::TopTabs);
                    let same_tab = s.mail.splits_here() && s.mail.page() == format!("split-{tab}");
                    if same_tab && matches!(s.mail.selection(), crate::mail::Selection::Reading { .. }) {
                        s.send(Event::Back, tx);
                    } else {
                        s.send(Event::SetTab(tab), tx);
                    }
                    tx.focus_when_shown(list::KEY, false);
                }
                return true;
            }
            NumberKeyTarget::PassThrough => {}
        }
    }
    // V in Reader (when not typing, no modifiers, no overlay, no composer): animated two-card swap
    // Summary <-> Full (preserving S = Star in list & reader, V = Move in list).
    if !typing(tx)
        && matches!(holder(s, tx), Holder::App)
        && s.composer.draft.is_none()
        && *s.mail.reply() == crate::mail::Reply::Closed
        && *s.mail.overlay() == Overlay::None
        && !s.mail.going()
        && matches!(s.mail.selection(), crate::mail::Selection::Reading { focus: crate::mail::Focus::Reader, .. })
        && !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && !ev.mods.shift
        && matches!(&ev.key, rune::Key::Text(t) if t.eq_ignore_ascii_case("v"))
        && let Some(key) = s.mail.open_key().cloned()
        && crate::parts::thread::summary::has_summary(&s.mail, &key)
    {
        if tx.key_repeat() {
            return true;
        }
        let in_summary = crate::parts::thread::summary::is_summary(&s.mail, &key, false);
        let next = if in_summary {
            crate::parts::thread::summary::ViewMode::Full
        } else {
            crate::parts::thread::summary::ViewMode::Summary
        };
        crate::parts::thread::summary::set_mode(&key, next);
        if next == crate::parts::thread::summary::ViewMode::Summary {
            tx.scroll_to(thread::KEY, 0.0, 0.0);
        }
        s.triage_actions_tick(Some(tx));
        s.pump();
        tx.wake_at(tx.clock() + 1.0 / 120.0);
        return true;
    }
    // Inside the composer no key of the list's or the reader's acts: ⌥⌘C or ⇧⌘C (B for Bcc)
    // open the copy fields, a letter goes to the field it belongs in (or nowhere), and of the
    // rest only Escape and ⌘ chords (Send, the command menu, Settings) go on.
    if let Holder::Search = holder(s, tx) {
        if let Some(text) = typed(ev) {
            s.find.focused = true;
            let end = s.find.text.len();
            s.find.set_selection(end, end);
            s.type_into(Wanted::Find, text, tx);
            return true;
        }
        if !(ev.mods.cmd || ev.key == rune::Key::Escape) {
            return true;
        }
    }
    if let Holder::Composer(near) = holder(s, tx) {
        if (ev.mods.alt || ev.mods.shift) && (ev.is_command('c') || ev.is_command('b')) {
            crate::parts::compose::show_cc::<App>(s, if ev.is_command('c') { ComposeField::Cc } else { ComposeField::Bcc }, tx);
            return true;
        }
        if ev.mods.shift && ev.is_command('a') {
            crate::parts::compose::attach_dialog::<App>(s, tx);
            return true;
        }
        // Escape closes the innermost thing: an open From list alone.
        if ev.key == rune::Key::Escape && (s.composer.from_open || s.composer.to_open) {
            (s.composer.from_open, s.composer.to_open) = (false, false);
            s.composer.revision += 1;
            return true;
        }
        if let Some(text) = typed(ev) {
            // A reply has no Subject field: the From button's letters go to the message.
            let near = match near {
                Some(ComposeField::Subject) if s.composer.draft.as_ref().is_some_and(|d| !matches!(d.mode, crate::compose::Mode::New | crate::compose::Mode::Forward)) => Some(ComposeField::Body),
                n => n,
            };
            if let Some(f) = near {
                if matches!(f, ComposeField::Cc | ComposeField::Bcc) {
                    crate::parts::compose::show_cc::<App>(s, f, tx);
                } else {
                    s.composer.focus(f);
                }
                // At the end of what's written: in the message, above an untouched signature.
                let end = if f == ComposeField::Body { s.composer.words_end() } else { s.composer.edit_ref(f).text.len() };
                s.composer.edit(f).set_selection(end, end);
                s.type_into(Wanted::Compose(f), text, tx);
                // Typed on a control, not a field: the keys are moving to the field, and the
                // composer keeps them meanwhile (holder()); a space right after is typing.
                if tx.focused().is_some_and(|k| !crate::parts::compose::is_field(k)) {
                    s.composer.typed = true;
                    s.composer.moving = Some(0);
                }
            }
            return true;
        }
        if !(ev.mods.cmd || ev.key == rune::Key::Escape) {
            return true;
        }
    }
    // Keyboard layouts (round 8): on a layout with no Latin letters (Russian, Greek, Hebrew,
    // Arabic…) a letter is the command its key sits on (the key marked E archives); "#" or "/"
    // typed with Option (⌥3 on a British Mac) is the command it types. Latin layouts (AZERTY,
    // QWERTZ, Dvorak) follow the character, as the keys' hints show it.
    let mapped = if typing(tx) { None } else { layout_key(ev, tx) };
    let ev = mapped.as_ref().unwrap_or(ev);
    // A held key acts once (4B2): the OS's auto-repeat moves (J, K, the arrows, N, P, Shift-J/K
    // extending a range) but never archives, deletes, stars, marks, labels, moves, sends,
    // discards, replies, composes, opens, undoes, redoes or selects again. Typing's repeats are
    // the fields' and the composer's, above.
    if tx.key_repeat() && !typing(tx) && !keys::hotkey(ev).is_some_and(moves) {
        return true;
    }
    // A held moving key steps without reading what it passes (5B1).
    if let Some(due) = s.mail.set_key_repeat(tx.key_repeat(), tx.clock()) {
        tx.wake_at(due);
    }
    // From the key that asks for a text field (R, A, F, C, /, Cmd-K, a click on Compose) until
    // that field has the keys, typing goes into it, never to single-letter commands (`asked`,
    // ended in poll by state, not a clock: a closed surface holds nothing). When a writing
    // command couldn't open its field (its notice says why), its word's letters are swallowed
    // for a moment rather than archiving or starring.
    if !typing(tx) && let Some(text) = typed(ev) {
        let now = tx.clock();
        if let Some((w, _)) = s.asked {
            if s.wanted_field() == Some(w) {
                s.type_into(w, text, tx);
                return true;
            }
            s.asked = None;
        }
        // After a refused L, V, R, A, F or C the person is mid-word (a label's name after L):
        // its letters go nowhere for a moment (4W3). Only plain letters: "/", digits and
        // punctuation act.
        if now < s.swallow_until && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && text.chars().all(|c| c.is_alphabetic()) {
            return true;
        }
    }
    // Anything else ends the swallow, and acts.
    if tx.clock() < s.swallow_until && !matches!(ev.key, rune::Key::Modifier { .. }) {
        s.swallow_until = f64::NEG_INFINITY;
    }
    if !typing(tx) && !tx.key_repeat() && *s.mail.overlay() == Overlay::None && matches!(holder(s, tx), Holder::App) {
        s.key_heard(ev, keys::hotkey(ev), tx);
    }
    let Some(key) = keys::hotkey(ev) else { return false };
    // In a field only the menu, settings and Escape act; the field types the rest.
    if typing(tx) && !(key.primary || key.key == inbox_core::Key::Escape) {
        return false;
    }
    // A contributed command's key (⇧⌘T too) is the field's while a field has the keys.
    if typing(tx) && crate::contributed::is_key(key) {
        return false;
    }
    let letter = !typing(tx) && crate::mail::commands::is_letter_command(key);
    // A key while the drawer waits for the place picked in it (N8): the drawer goes now and the
    // key acts on the list, as it did before the wait (the drawer's own closing keys just close it).
    if s.mail.drawer_wake().is_some() && !matches!(s.mail.event_for_key(key), Some(crate::mail::Event::CloseOverlay)) {
        s.send(crate::mail::Event::CloseOverlay, tx);
        if matches!(s.mail.event_for_key(key), Some(crate::mail::Event::ToggleSwitcher)) {
            return true;
        }
    }
    let Some(event) = s.mail.event_for_key(key) else {
        // The row's key with no row meant: said, or it seems not to work at all.
        if let Some(why) = s.mail.why_no_row_key(key) {
            let fx = s.mail.compose_notice(NoticeKind::Info, why, None, UndoRef::None, crate::mail::NOTICE_SECS, tx.clock());
            s.run(fx, Some(tx));
            return true;
        }
        // A letter command that can't run here: the letters after it mustn't act either.
        if letter {
            s.refused(key, tx);
            return true;
        }
        return false;
    };
    // Accept and Decline tell someone else: by key they ask first, as Pay does.
    if crate::mail::commands::is_row_action(key)
        && let crate::mail::Event::RunRowAction { key: row, action } = &event
        && action.kind.answered().is_some()
        && s.mail.out_of_sight(&event, tx.clock()).is_none()
    {
        let (row, action) = (row.clone(), action.clone());
        let at = Some(crate::parts::rows::action_pill::element_key(&row, &action.id));
        s.ask_row_answer(row, action, at, tx);
        return true;
    }
    // N and P from a file row or a link: from the message it's in, not the one the reader's
    // cursor last stood on.
    // (A file row says which message it's in itself, from its own key handler.)
    if matches!(event, crate::mail::Event::MessageStep(_))
        && let Some(id) = tx.focused().and_then(|f| s.html.message_for_focus(&s.mail, f))
    {
        s.send(crate::mail::Event::KeysIn(id), tx);
    }
    // A key never acts on a row out of sight: it's brought into view, and the next press acts.
    if let Some(row) = s.mail.out_of_sight(&event, tx.clock()) {
        s.run(vec![crate::mail::Effect::Reveal(row)], Some(tx));
        return true;
    }
    let before = notice_id(&s.mail);
    // A step through the list from a button (a place in the sidebar, Reply) takes the keys with it.
    if matches!(event, crate::mail::Event::Move(_))
        && *s.mail.overlay() == Overlay::None
        && matches!(holder(s, tx), Holder::App)
        && tx.focused().is_some_and(|k| !enter::page(k))
    {
        s.restore_main_focus(Some(tx));
    }
    s.send(event, tx);
    // A letter that opened a field: its repeats and a quick second press don't type there.
    if opens_field(key)
        && s.wanted_field().is_some()
        && let inbox_core::Key::Char(c) = key.key
    {
        s.opener = Some((c, false));
    }
    // One that ran and was refused (its notice says why) stops the typing after it the same way.
    if letter
        && opens_field(key)
        && notice_id(&s.mail) != before
        && matches!(s.mail.notice(), crate::mail::Notice::Shown { kind: crate::mail::NoticeKind::Failed, .. })
    {
        s.swallow_until = tx.clock() + SWALLOW_SECS;
    }
    true
}

/// The opener letter came back up (`App::blocks_opener`): a later press of it is a new one.
pub(crate) fn on_key_up(s: &mut App, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if let Some((c, false)) = s.opener
        && typed(ev).is_some_and(|t| t.chars().eq(std::iter::once(c)))
    {
        s.opener = Some((c, true));
    }
    false
}

/// At each frame's start, the key holds that wait for focus end by what happened, never by a
/// clock (5W1): a field asked for has the keys, or isn't wanted any more, or two frames went by
/// without it; the composer's keys moving to one of its controls have landed.
fn keys_settle(s: &mut App, tx: &Tx) {
    // Nothing written yet over an untouched signature: a press in the message's empty space
    // puts the caret after the signature (its end is the nearest place); it goes where the words
    // go, above it (86). A press on a signature's line keeps its place, to edit it.
    {
        let we = s.composer.words_end();
        let sig = s.composer.draft.as_ref().map_or(0, |d| d.fields.signature.len());
        let e = s.composer.edit_ref(ComposeField::Body);
        if e.focused && sig > 0 && e.anchor == e.focus && e.focus == e.text.len() && e.text.len() > we && e.text[..we].trim().is_empty() && e.text.ends_with(s.composer.draft.as_ref().map_or("", |d| d.fields.signature.as_str())) {
            s.composer.edit(ComposeField::Body).set_selection(we, we);
            s.composer.revision += 1;
        }
    }
    // Letters typed on the add form's controls: to a field until it has the keys (two frames at
    // most, or the form gone); nowhere on a control until the keys move off it.
    let form_shown = matches!(s.mail.overlay(), Overlay::AddAccount { .. }) || s.mail.directory().none() || matches!(s.mail.overlay(), Overlay::Settings);
    s.accounts.typing = match s.accounts.typing.take() {
        Some(crate::accounts::Typing::Field(f, n)) if form_shown && n < 2 && !tx.focused().is_some_and(|k| k.contains("account-field")) => Some(crate::accounts::Typing::Field(f, n + 1)),
        Some(crate::accounts::Typing::On(k)) if tx.focused() == Some(k.as_str()) => Some(crate::accounts::Typing::On(k)),
        _ => None,
    };
    if let Some((w, n)) = s.asked {
        s.asked = (!typing(tx) && s.wanted_field() == Some(w) && n < 2).then_some((w, n + 1));
    }
    if let Some(n) = s.composer.moving {
        let landed = n >= 1 && tx.focused().is_some();
        if landed || n >= 2 || s.composer.draft.is_none() {
            s.composer.moving = None;
            s.composer.typed = false;
        } else {
            s.composer.moving = Some(n + 1);
        }
    }
}

/// A message's files as a forward's attachments (pictures its HTML shows in place stay with it).
fn forwarded_files(p: &inbox_api::ReaderPage, h: &inbox_api::Header) -> Vec<crate::compose::Attached> {
    h.attachments
        .iter()
        .filter(|a| !a.inline)
        .map(|a| crate::compose::Attached {
            name: a.name.clone(),
            bytes: a.size,
            mime: a.mime.clone(),
            source: crate::compose::Source::Forwarded { account: p.key.account.clone(), thread: p.key.id.clone(), message: h.id.clone(), part: a.id.clone() },
            modified_ms: None,
            engine: None,
            token: None,
        })
        .collect()
}

/// The key as the commands should see it on this layout (`on_key`): None when it's already right.
fn layout_key(ev: &KeyEvent, tx: &Tx) -> Option<KeyEvent> {
    let rune::Key::Text(t) = &ev.key else { return None };
    let mut chars = t.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else { return None };
    if ev.mods.alt && !ev.mods.cmd && matches!(c, '#' | '/') {
        let mut mods = ev.mods;
        mods.alt = false;
        return Some(KeyEvent { key: ev.key.clone(), mods });
    }
    if c.is_alphabetic() && !is_latin(c) {
        // Where the key sits (`KeyE`): the letter it is on a Latin layout.
        let name = format!("{:?}", tx.physical_key()?);
        let l = name.strip_prefix("Key").filter(|s| s.len() == 1)?.chars().next()?.to_ascii_lowercase();
        let l = if ev.mods.shift || c.is_uppercase() { l.to_ascii_uppercase() } else { l };
        return Some(KeyEvent { key: rune::Key::Text(l.to_string()), mods: ev.mods });
    }
    None
}

/// Latin script: Basic Latin to Latin Extended-B, Latin Extended Additional, -C and -D.
fn is_latin(c: char) -> bool {
    (c as u32) < 0x0250 || ('\u{1E00}'..='\u{1EFF}').contains(&c) || ('\u{2C60}'..='\u{2C7F}').contains(&c) || ('\u{A720}'..='\u{A7FF}').contains(&c)
}

/// Letter commands that open a field or a menu with words to type: refused, the word typed
/// after them is swallowed for a moment; run, they don't type into what they opened.
fn opens_field(key: inbox_core::Hotkey) -> bool {
    !key.primary && !key.shift && matches!(key.key, inbox_core::Key::Char('c' | 'r' | 'a' | 'f' | 'h' | 'b' | 'l' | 'v' | '/'))
}

/// Keys whose auto-repeat is honoured: moving the cursor, a range, a message or a tab, in the
/// mailbox, the command menu and the switcher alike.
fn moves(key: inbox_core::Hotkey) -> bool {
    use inbox_core::Key;
    !key.primary && matches!(key.key, Key::Up | Key::Down | Key::Left | Key::Right | Key::Char('j' | 'k' | 'n' | 'p')) && !(key.shift && matches!(key.key, Key::Char('n')))
}

fn notice_id(m: &Mail) -> Option<u64> {
    match m.notice() {
        crate::mail::Notice::Shown { id, .. } => Some(*id),
        crate::mail::Notice::None => None,
    }
}

/// Between frames: the engine's answers, then the undo notice's timer.
/// A frame comes when the outbox next has something to do by itself (a hold running out), so a
/// sent message shows as sent even when nothing else wakes the app.
fn wake_for_outbox(c: &Composer, tx: &mut Tx) {
    if let Some(due) = c.outbox.next_due_ms() {
        let wait = ((due - crate::compose::now_ms()) as f64 / 1000.0).max(0.0) + 0.02;
        tx.wake_at(tx.clock() + wait);
    }
    if let Some(next) = c.outbox.next_count_ms(crate::compose::now_ms()) {
        tx.wake_at(tx.clock() + ((next - crate::compose::now_ms()) as f64 / 1000.0).max(0.0) + 0.02);
    }
}

/// A lasting problem already seen (`tend_troubles`): which it is, and since when it has been
/// over (it may come back: an account flickering between tries).
#[derive(Clone, Debug)]
struct TroubleSaid {
    what: String,
    over: Option<f64>,
    /// Only the line over the list has said it: its notice is still to come, where that line isn't.
    by_line: bool,
}

/// One that comes back within this long of being over isn't said again (an account's tries).
const TROUBLE_BACK: f64 = 30.0;
/// A Try again ends (the account isn't busy) a moment before the account's state says how it
/// went: still failing this long after, it's said again.
const RETRY_SETTLE: f64 = 1.5;

/// Lasting problems with the mail coming in (`places::troubles`): one the person must act on
/// (sign in again, a refused password) is a notice once as it starts (or as the app opens with
/// it), and again only when a Try again they asked for ends with it still there; its notice goes
/// the moment it's over. One the app works through itself is never a notice. Its account's own
/// line (the drawer's, Settings) says it for as long as it lasts, with the same action, and once
/// it has lasted so does one line above the list (`Mail::tend_stopped`).
fn tend_troubles(s: &mut App, now: f64, tx: &mut Tx) {
    if !s.mail.ready() {
        return;
    }
    let now_troubles = crate::shell::places::troubles(&s.mail);
    let now_ms = crate::compose::now_ms();
    if let Some(due) = s.mail.tend_stopped(&now_troubles, now_ms) {
        tx.wake_at(tx.clock() + ((due - now_ms) as f64 / 1000.0).max(0.0) + 0.02);
    }
    // Which accounts the person acted on: no longer a reason to say a problem again (said once).
    let _used = s.mail.take_used_accounts();
    // When each Try again ended.
    for (id, ended) in &mut s.retried {
        let busy = s.accounts.busy.contains(id);
        if busy {
            *ended = None;
        } else if ended.is_none() {
            *ended = Some(now);
        }
    }
    let mut fx = Vec::new();
    // Over: its notice goes (up or waiting); its line already reads well again.
    let over: Vec<Option<String>> = s.troubles.iter().filter(|(id, said)| said.over.is_none() && !now_troubles.iter().any(|t| t.account == **id)).map(|(id, _)| id.clone()).collect();
    for id in over {
        if let Some(said) = s.troubles.get_mut(&id) {
            said.over = Some(now);
        }
        fx.extend(s.mail.trouble_gone(id.as_deref(), now));
    }
    s.troubles.retain(|_, said| said.over.is_none_or(|t| now - t < TROUBLE_BACK));
    for t in &now_troubles {
        // The line over the list says it, with the same button: no notice while it's there.
        let on_line = t.account.as_deref().is_some_and(|id| s.mail.line_says(id));
        let retried = t.account.as_ref().is_some_and(|id| s.retried.iter().any(|(a, ended)| a == id && ended.is_some_and(|e| now - e >= RETRY_SETTLE)));
        let say = match s.troubles.get_mut(&t.account) {
            None => true,
            // Back soon after it was over (the account's next try): its line says it, quietly.
            Some(said) if said.over.is_some() => {
                said.over = None;
                said.what != t.what
            }
            // A different problem of the same account (not syncing, then signing in).
            Some(said) if said.what != t.what => true,
            Some(said) => retried || (said.by_line && !on_line),
        };
        // Only a problem the person must act on (sign in again, a refused password, a
        // certificate) is a notice, once as it starts. One the app works through by itself (a
        // server that doesn't answer, offline, a rate limit) is the drawer's account line's alone
        // (Ryan, 2026-12-02: "errors should not be shown up here"). A Try again the person asked
        // for still says how it went.
        let say = say && (t.needs || retried);
        // The Try again is answered (said again now, or not needed): done with.
        if retried {
            s.retried.retain(|(id, _)| Some(id) != t.account.as_ref());
        }
        if say && on_line {
            s.troubles.insert(t.account.clone(), TroubleSaid { what: t.what.clone(), over: None, by_line: t.needs });
        } else if say {
            s.troubles.insert(t.account.clone(), TroubleSaid { what: t.what.clone(), over: None, by_line: false });
            fx.extend(s.mail.trouble_notice(t.words.clone(), t.action.clone(), now));
        } else if let Some(said) = s.troubles.get_mut(&t.account) {
            said.what = t.what.clone();
        }
    }
    // A Try again is done with once it has ended and settled: still failing, said above; over,
    // nothing to say. One whose account is fine was done with at once.
    s.retried.retain(|(id, ended)| ended.is_none_or(|e| now - e < RETRY_SETTLE) && now_troubles.iter().any(|t| t.account.as_deref() == Some(id.as_str())));
    if !fx.is_empty() {
        s.run(fx, Some(tx));
        s.sync_notice();
    }
}

/// Lab builds only (never in a release, built without `lab`): INBOX_DEBUG_NOTICES="1.5=late-refusal,
/// 3=elsewhere" raises those notices by name at those seconds of the app's clock
/// (`Mail::debug_notice`), so a headless script can walk the notice rule's cases that can't be
/// made to happen on demand.
#[cfg(feature = "lab")]
fn debug_notices(s: &mut App, now: f64, tx: &mut Tx) {
    thread_local! {
        static PLAN: std::cell::RefCell<Option<Vec<(f64, String)>>> = const { std::cell::RefCell::new(None) };
    }
    let due: Vec<String> = PLAN.with_borrow_mut(|plan| {
        let plan = plan.get_or_insert_with(|| {
            std::env::var("INBOX_DEBUG_NOTICES").unwrap_or_default().split(',').filter_map(|p| p.split_once('=')).filter_map(|(t, n)| Some((t.trim().parse().ok()?, n.trim().to_owned()))).collect()
        });
        let (now_due, later): (Vec<_>, Vec<_>) = plan.drain(..).partition(|(t, _)| *t <= now);
        *plan = later;
        if let Some(next) = plan.iter().map(|(t, _)| *t).reduce(f64::min) {
            tx.wake_at(next);
        }
        now_due.into_iter().map(|(_, n)| n).collect()
    });
    for name in due {
        // "move": the app reads through another Mac's server from here (the same engine, read again).
        if name == "move" {
            let on = s.server_now.clone().unwrap_or_else(|| "s_b81c22d49e0f7751".to_owned());
            s.server_now = Some(on.clone());
            s.moved(if on == "s_b81c22d49e0f7751" { "s_4f2a9c1e0b7d6a33" } else { "s_b81c22d49e0f7751" }.to_owned(), now);
            s.pump();
            continue;
        }
        // "resize:WxH": the window to that size, as dragging its corner would (a live-resize walk).
        if let Some((w, h)) = name.strip_prefix("resize:").and_then(|v| v.split_once('x')) {
            if let (Ok(w), Ok(h)) = (w.parse::<f64>(), h.parse::<f64>()) {
                inbox_mac::resize_main_window(w, h);
                eprintln!("inbox: resized to {w}x{h} at {now:.1} s");
            }
            continue;
        }
        // "textsize:125%": the text size, as Settings sets it (the appearance matrix's 110 and 125%).
        if let Some(want) = name.strip_prefix("textsize:") {
            if let Some(o) = inbox_core::TextSize::ALL.iter().find(|o| o.name() == want) {
                let fx = s.mail.step(Event::SetTextSize(*o), now);
                s.run(fx, Some(tx));
            }
            continue;
        }
        let fx = s.mail.debug_notice(&name, now);
        s.run(fx, Some(tx));
    }
}

/// What a page gives between frames: files picked, dropped or pasted, and a tab held for a
/// sign-in that didn't come to one.
/// The service is another version than the page was made for.
#[cfg(target_arch = "wasm32")]
struct Updated {
    to: inbox_client::Service,
    since: Instant,
    /// It wasn't reloaded by itself: something written can't be kept first, or it already was.
    stuck: bool,
}

#[cfg(target_arch = "wasm32")]
impl App {
    /// Notices a service of another version or protocol (after it was updated and restarted).
    fn service_seen(&mut self) {
        let Some(now) = self.engine.as_ref().and_then(Mailer::service) else { return };
        let was = self.service_was.get_or_insert_with(|| now.clone());
        if self.updated.is_none() && (*was != now || now.protocol != inbox_api::wire::PROTOCOL) {
            self.updated = Some(Updated { to: now, since: Instant::now(), stuck: false });
        }
    }

    /// Reloads the page for the service's new version, once what's written is kept. One whose
    /// draft can't be kept, or that was reloaded for this version already, says so instead.
    fn reload_for_update(&mut self, tx: &mut Tx) {
        self.service_seen();
        if self.updated.as_ref().is_none_or(|u| u.stuck) {
            return;
        }
        let wrote = self.composer.save_if_dirty();
        let Some(u) = self.updated.as_mut() else { return };
        let gone = self.engine.is_none();
        if !gone && (wrote || (!self.pending.is_empty() && u.since.elapsed() < Duration::from_secs(5))) {
            tx.wake_after(Duration::from_millis(200));
            return;
        }
        // A service this page can't speak to takes no draft: one on screen stays there to copy.
        u.stuck = (gone && self.composer.draft.is_some()) || !crate::web::reload_once(&format!("{} {}", u.to.protocol, u.to.version));
        if u.stuck {
            self.accounts.revision += 1;
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn web_poll(s: &mut App, tx: &mut Tx) {
    // A phone's keyboard took the page's foot: the words being written stay in view. Again once
    // the page has been laid out in what's left.
    let up = crate::web::keyboard_up();
    if up && s.keyboard.is_none_or(|n| n > 0) && s.composer.draft.is_some() {
        tx.scroll_into_view(crate::parts::compose::CARET_KEY);
        tx.wake_after(Duration::from_millis(60));
    }
    s.keyboard = up.then(|| s.keyboard.map_or(4, |n| n.saturating_sub(1)));
    crate::web::set_link_open(s.engine.as_ref().and_then(Mailer::link) == Some(inbox_client::Link::Open));
    s.reload_for_update(tx);
    if crate::web::take_sign_out_failed() {
        s.remote.problem = Some(crate::words::SIGN_OUT_FAILED.to_owned());
        s.accounts.revision += 1;
    }
    for file in crate::web::take_files() {
        // As dropped_files.
        if s.adding_account() {
            s.client_text((file.bytes.len() <= 64 * 1024).then(|| String::from_utf8(file.bytes).ok()).flatten(), tx);
            continue;
        }
        if s.composer.draft.is_none() {
            s.send(Event::Compose(crate::compose::Mode::New), tx);
        }
        let (said, why) = s.composer.attach_bytes(file.name, file.mime, file.bytes);
        s.say_attached(said, why, tx);
    }
    if !s.accounts.form.signing_in() {
        crate::web::drop_tab();
    }
}

/// Fresh sign-ins count down by the minute and go when they end (mail/signin.rs), whatever else
/// happens or doesn't; the last one's tab goes with it.
fn tend_signins(s: &mut App, tx: &mut Tx) {
    let wall = inbox_core::time::now_ms();
    if let Some(due) = s.mail.signin_tick(wall) {
        tx.wake_at(tx.clock() + (due - wall).max(250) as f64 / 1000.0);
    }
    s.mail.cover_login_cards(crate::shell::hides_codes(s), Instant::now());
    crate::parts::signin::tend_arrival(&mut s.mail, Instant::now(), tx);
    // Once: until Needs you has landed the list is still that tab's, and `send` comes here too.
    let leaving = s.mail.route().tab == Some(inbox_core::views::HOME_NEEDS_YOU);
    if !leaving && s.mail.in_signins_tab() && s.mail.signins_here() == 0 {
        crate::shell::turn::note_nav_source(crate::shell::turn::NavSource::TopTabs);
        s.send(Event::SetTab(inbox_core::views::HOME_NEEDS_YOU), tx);
    }
}

pub(crate) fn poll(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    // A notice that came where none was up, in an earlier frame: it mounts now, in a change that
    // asks for motion, so it fades and rises whatever landed the change that raised it.
    s.frames += 1;
    let entered = s.notice_entering.is_some_and(|(_, at)| at < s.frames);
    if entered {
        s.notice_entering = None;
        tx.animated();
    }
    let started = Instant::now();
    let before = (s.mail.revisions(), s.accounts.revision);
    let ai_before = (s.mail.ai.rev, s.mail.ai.triage_rev, s.mail.unified_chat.rev, crate::parts::thread::summary::mode_rev());
    if s.playing() {
        tx.wake_after(Duration::from_millis(30));
    }
    let (changed, more) = s.drain(now, Some(tx));
    let demo_changed = s.tick_arrivals_demo(tx.clock(), tx);
    let changed = changed | demo_changed;
    s.triage_actions_tick(Some(tx));
    let ai_changed = s.sync_ai_state(Some(tx));
    s.pump();
    #[cfg(not(target_arch = "wasm32"))]
    let changed = control::tick(s, tx) | native_control::tick(s, tx) | changed;
    // A theme file changed: the frame draws it.
    let changed = crate::themes::take_change() | changed;
    // The list landed as another tab's page: it slides in; or just after rows left or came back
    // by the person's hand, they go on moving (shell/turn.rs).
    if changed && crate::shell::turn::rows_moving(tx.clock()) {
        tx.animated();
    }
    crate::shell::turn::tend(&s.mail, tx);
    s.magic_tick(now, tx);
    s.onboard_tick(now, tx);
    s.coach_tick(now, tx);
    // Mail came into the emptied inbox by itself, or its last was dealt with elsewhere: the painting goes
    // and comes by its fade all the same.
    if s.mail.ready() && crate::parts::peace::turns(crate::parts::list::at_zero(&s.mail)) {
        tx.animated();
    }
    // The preview's picture finished decoding (or another file is shown): ask for the frame
    // that draws it in its place.
    let ready = s.preview.as_ref().and_then(crate::preview::Preview::pictures_ready);
    // So does a file's picture in the reader, the attachment browser or the composer.
    let picture_landed = (std::mem::replace(&mut s.preview_ready, ready) != ready) | s.mail.files().picture_landed();
    s.leave_composer(tx);
    s.tend_typed(now);
    keys_settle(s, tx);
    #[cfg(target_arch = "wasm32")]
    web_poll(s, tx);
    if s.link_tick(tx) {
        s.accounts.revision += 1;
    }
    // Settings › Remote access: the service's answers, and the time a link has left.
    if s.remote.page {
        let wake = s.wake_up();
        let (moved, copy) = s.remote.tick(&s.profile.path, &wake);
        if let Some(t) = copy {
            tx.copy(t);
        }
        if moved {
            s.accounts.revision += 1;
        }
        tx.wake_after(Duration::from_secs(1));
    }
    // Settings › Your iPhone: the same; the first page says how the phones are, too. And a phone that
    // asks to be let in is heard of wherever the person is: its own thread wakes the window for that.
    if !cfg!(target_arch = "wasm32") && s.phone.available {
        use crate::phone::Place;
        let place = match *s.mail.overlay() {
            Overlay::Settings if s.settings_section == crate::parts::settings::Section::Phone => Place::Page,
            Overlay::Settings => Place::Settings,
            _ => Place::Elsewhere,
        };
        let wake = s.wake_up();
        let moved = s.phone.tick(place, &s.profile.path, &wake);
        // Which addresses of an account just added are the person's: nothing comes up over that.
        if s.phone.make_way(s.accounts.asking.is_some()) || moved {
            s.accounts.revision += 1;
            // Nobody pressed anything here for it: the page changes over all the same, not in a jump.
            tx.animated();
        }
        if place != Place::Elsewhere {
            tx.wake_after(Duration::from_secs(1));
        }
        crate::native::phone_asks(s);
    }
    // Settings › Agents: the agents that have connected, while the sheet shows them; the
    // service's actions, and their answers, whenever the mail is the service's.
    if !cfg!(target_arch = "wasm32") && s.remote.available {
        let section = *s.mail.overlay() == Overlay::Settings && !s.remote.page;
        let wake = s.wake_up();
        let (moved, ran) = s.agents.tick(&s.profile.path, &wake, section);
        if moved {
            s.accounts.revision += 1;
        }
        for r in ran {
            s.agents_ran(r, Some(tx));
        }
        tx.wake_after(Duration::from_secs(if section { 1 } else { 30 }));
    }
    // Lab: each frame's time on the run's clock and the wall's, to find a frame by when it was drawn.
    if crate::mailer::LAB && std::env::var_os("INBOX_METRICS_FRAMES").is_some() {
        eprintln!("inbox: frame {now:.3} s, {} ms", inbox_core::time::now_ms());
    }
    // A move's first list from the server moved to: this frame shows it.
    if s.mail.take_moved_list() && s.metrics.report {
        let from = s.mail.moved_from.take().map_or_else(|| "the top".to_owned(), |r| format!("row {r}"));
        eprintln!("inbox: moved list in the frame at {now:.3} s, {} ms, read from {from}", inbox_core::time::now_ms());
    }
    // Settings › Servers: the Macs, while the page is open.
    if s.remote.page && s.remote.failed.is_none() {
        let wake = s.wake_up();
        let (moved, view) = s.servers.tick(true, &s.profile.path, &wake);
        #[cfg(target_arch = "wasm32")]
        drop(view);
        #[cfg(not(target_arch = "wasm32"))]
        if let (Some(v), Some(links)) = (view, s.engine.as_ref().and_then(Mailer::links)) {
            // This Mac's own service's answer (the page asks it as its local program): the first
            // other Mac is heard of here before the app's link says so.
            if links.view().is_none_or(|k| k.revision < v.revision || k.this != v.this) {
                links.told_here(&v);
                links.enrol();
            }
        }
        if moved {
            s.accounts.revision += 1;
        }
    }
    // The keys left the composer (another pane, a sheet, nothing): what's written is kept now,
    // not after a pause (round 12).
    if s.composer.draft.is_some() && !tx.focused().is_some_and(crate::parts::compose::holds) {
        s.composer.save_if_dirty();
    }
    #[cfg(feature = "lab")]
    debug_notices(s, now, tx);
    tend_troubles(s, now, tx);
    // The keys on the notice's button hold its time, as the pointer over it does.
    let on_notice = tx.focused().is_some_and(crate::parts::notice::holds);
    if on_notice != s.notice_focused {
        s.notice_focused = on_notice;
        s.send(Event::NoticeFocus(on_notice), tx);
    }
    enter::back_to_the_button(s, tx);
    if let Some(key) = s.focus_next.take() {
        tx.focus_when_shown(key, true);
    }
    // The chosen tab, in sight in a strip too narrow for them all, however it came to be chosen: the app
    // opening on Updates, the window made smaller, one more tab before it.
    let chosen = s.mail.live_tabs().iter().enumerate().find(|(_, t)| t.active).map(|(n, t)| (t.key.clone(), n, s.window_width.get() as i32));
    if chosen != s.tab_in_sight {
        if let Some((key, ..)) = &chosen {
            tx.scroll_into_view_in("tabs", crate::shell::zen::tab_key(key));
        }
        s.tab_in_sight = chosen;
    }
    s.writes_settle();
    // After a new account's sheet closed: the list, until it has the keys (or something else is
    // opened meanwhile).
    // (Not while the first run has the window: its pages say what has the keys.)
    if s.first_run_over_mail() {
        s.focus_list_tries = 0;
    }
    if s.focus_list_tries > 0 {
        let k = crate::parts::list::KEY;
        let has = tx.focused().is_some_and(|f| f == k || f.ends_with(&format!("/{k}")) || f.contains(&format!("{k}/")));
        if has || *s.mail.overlay() != Overlay::None {
            s.focus_list_tries = 0;
        } else {
            s.focus_list_tries -= 1;
            tx.focus(k, false);
        }
    }
    // The client step on a short window (or at a larger text size): the field that has the keys,
    // and its problem under it, scroll into view whole (107); again when what's under it changes
    // as it's typed, for three frames (a scroll reads the layout a frame behind).
    {
        thread_local! {
            static LAST: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
            static AGAIN: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
        }
        let f = &s.accounts.form;
        let which = if f.step != crate::accounts::Step::Client {
            None
        } else if f.client_secret.focused {
            Some("client-secret")
        } else if f.client_id.focused {
            Some("client-id")
        } else {
            None
        };
        if which.is_none() {
            LAST.with_borrow_mut(String::clear);
        }
        if let Some(which) = which {
            let state = format!("{which}|{}|{}|{:?}", f.client_id.text.len(), f.client_secret.text.len(), f.status);
            if LAST.with_borrow(|l| *l != state) {
                LAST.set(state);
                AGAIN.set(3);
            }
            if AGAIN.get() > 0 {
                AGAIN.set(AGAIN.get() - 1);
                tx.scroll_into_view(format!("{which}-stack"));
                tx.wake_after(std::time::Duration::from_millis(16));
            }
        }
    }
    // An unsubscribe message's fate, from the composer's outbox.
    {
        let out = &s.composer.outbox.outgoing;
        s.mail.note_unsub_mail(|o| out.iter().find(|x| x.engine_id() == Some(o)).map(|x| (x.state == crate::compose::SendState::Sent, x.undoing())));
        // An invitation's answer, the same way (round 19, the reader's).
        s.mail.note_invite_mail(|o| {
            use crate::compose::SendState as St;
            use crate::mail::invite::Fate;
            out.iter().find(|x| x.engine_id() == Some(o)).map(|x| match x.state {
                St::Sent => Fate::Sent,
                St::Failed(_) | St::NotFound => Fate::Failed,
                _ => Fate::Held { undoing: x.undoing() },
            })
        });
    }
    // The reader's place in its conversation, kept for coming back to it this session.
    if let Some((key, y)) = thread::reader_scroll() {
        s.mail.note_place(&key, y);
    }
    if s.headless && !s.realtime {
        s.settle(Duration::from_millis(400));
    }
    if let Some(url) = s.sign_in_page.take() {
        let _refused = tx.open_url(&url);
    }
    s.fixture_paste();
    // What came while the pointer was on a row.
    let fx = s.mail.show_waiting(tx.clock());
    s.run(fx, Some(tx));
    // Tend the incoming-mail arrival wave AFTER `show_waiting` so arrivals released once a resting
    // pointer settles animate on the exact frame they land, and move the pointer highlight cleanly
    // once the glide stands still.
    let arrival_tick = crate::shell::turn::tend_arrivals(tx.clock(), tx);
    if arrival_tick == crate::shell::turn::ArrivalTick::Settled
        && s.mail.pointed()
        && !s.mail.keys_driving()
        && s.mail.list_shown()
        && *s.mail.overlay() == Overlay::None
        && let Some(at) = s.mail.hover_at()
    {
        let settled = list::item_at(&s.mail, at);
        s.mail.settle_hover_at(settled);
    }
    let _arrival_changed = arrival_tick != crate::shell::turn::ArrivalTick::Idle;
    // A change's reload waiting its turn (reloads during a sync are spaced out).
    if let Some(t) = s.mail.reload_wake() {
        tx.wake_at(t.max(tx.clock()) + 0.01);
    }
    // Triage suggestions, asked again once a burst of changes has been gathered.
    if let Some(t) = s.mail.suggest_wake() {
        tx.wake_at(t.max(tx.clock()) + 0.01);
    }
    // The date bubble goes a second after a long jump ends.
    if let Some(t) = s.mail.bubble_wake() {
        tx.wake_at(t.max(tx.clock()) + 0.01);
    }
    // A split's count held back by its second.
    if let Some(t) = s.mail.split_wake() {
        tx.wake_at(t.max(tx.clock()) + 0.01);
    }
    // The attachment browser just opened: its grid takes the keys once whatever closed in the
    // same change (the command menu) has handed focus back (parts/browse.rs).
    if crate::parts::browse::focus_due() && s.mail.browsing() && *s.mail.overlay() == Overlay::None {
        tx.focus(crate::parts::browse::GRID_KEY, false);
    }
    // When the keys are the list's and nothing holds focus (launch, a sheet just closed, the
    // conversation just closed), the list takes it, so a screen reader is on the list and hears
    // its cursor row (its active descendant) on every move (appearance 49).
    if s.mail.ready()
        && *s.mail.overlay() == Overlay::None
        // (Nor behind the first run's question or setup, as `FocusTarget::List`.)
        && !s.first_run_over_mail()
        && s.mail.list_focused()
        && !s.mail.searching()
        && s.composer.draft.is_none()
        && !s.unified_search.focused
        && !s.unified_chat.focused
        && tx.focused().is_none()
        && !s.from_button.giving()
    {
        // The attachment browser over the list takes it instead (parts/browse.rs).
        tx.focus(if s.mail.browse_place().is_some() { crate::parts::browse::GRID_KEY } else { list::KEY }, false);
    }
    // Keep the macOS display link running through active list scrolling and momentum so
    // CoreVideo isn't stopped and restarted between consecutive OS scroll events.
    #[cfg(target_os = "macos")]
    if !s.headless && (list::pacing_scroll() || (s.mail.open_key().is_some() && !crate::shell::zen::reader_visible(s))) {
        tx.wake_after(Duration::ZERO);
    }
    // At the list's top, what arrived above is in sight.
    if s.mail.arrived() > 0 && list::scrolled() < 1.0 {
        s.mail.seen_top();
    }
    // New mail at the top while the list was there: when an arrival motion is active,
    // `keep_on_screen("list-column")` holds the viewport at `y = 0` while allowing Rune's growth
    // springs to run smoothly; otherwise pin `scroll_y = 0` directly for non-animated reloads.
    if s.mail.take_stick_top() && !crate::shell::turn::arrivals_active() {
        s.stick_until = tx.clock() + crate::shell::turn::stick_top_secs();
    }
    if tx.clock() < s.stick_until && !crate::shell::turn::arrivals_active() {
        tx.scroll_to_instant(list::KEY, 0.0, 0.0);
        tx.wake_at(tx.clock() + 1.0 / 60.0);
    }
    s.read_now(tx);
    // A restored place's scroll, once its list has rows to scroll (and in Receipts, once all
    // pages have landed so scrolling far down isn't clamped to page 1).
    const RESTORE_SCROLL_WAIT: f64 = 0.25;
    if let Some(y) = s.restore_scroll
        && !s.mail.list().items().is_empty()
        && !s.mail.receipts_loading()
    {
        s.restore_scroll = None;
        tx.scroll_to_instant(list::KEY, 0.0, y);
        s.restore_scroll_wait = Some(tx.clock() + RESTORE_SCROLL_WAIT);
        tx.wake_at(tx.clock() + 1.0 / 60.0);
    }
    if let Some(until) = s.restore_scroll_wait {
        if tx.clock() >= until {
            s.restore_scroll_wait = None;
        } else {
            tx.wake_at(until);
        }
    }
    // And its cursor, once its row is here; not after the person has moved. One that isn't there
    // any more: a row in sight, where the list was left (wait until the restored range arrives).
    if let Some((item, until)) = s.restore_cursor.take()
        && s.mail.cursor().is_none_or(|c| s.rested.as_ref() == Some(&c))
    {
        if s.mail.list().position(&item).is_some() {
            s.send(Event::Point(item), tx);
        } else if Instant::now() < until {
            tx.wake_after(until - Instant::now());
            s.restore_cursor = Some((item, until));
        } else if s.restore_scroll_wait.is_some() {
            s.restore_cursor = Some((item, until));
        } else if list::scrolled() >= 1.0
            && let Some(row) = s.mail.middle_in_sight()
        {
            s.send(Event::Point(row), tx);
        }
    }
    if tx.clock() < s.top_until {
        let first = s.mail.list().items().into_iter().next();
        if s.mail.cursor().is_none() || s.mail.cursor() == first {
            tx.scroll_to_instant(list::KEY, 0.0, 0.0);
            tx.wake_at(tx.clock() + 1.0 / 60.0);
        } else {
            s.top_until = f64::NEG_INFINITY;
        }
    }
    if let Some(key) = s.rest_cursor() {
        s.reveal_list_row(&key, tx);
    }
    // A new day, zone or hour setting: the list asks again, for its headings and dates.
    if s.ticker.tick(now) {
        s.mail.refresh_all();
    }
    tx.wake_at(s.ticker.next_minute(now));
    if let Some(words) = s.composer.said.take() {
        tx.announce(words, rune::LiveRegion::Polite);
    }
    // The link the keys are on (Tab in a message): the reader's foot says where it goes.
    // A finger that opened one leaves the focus on it, not a question of where it goes.
    let focus_link = tx.focused().filter(|_| !crate::theme::frame::touch()).and_then(|f| s.html.link_for_focus(&s.mail, f));
    if focus_link != s.html.focus_link {
        s.html.focus_link = focus_link;
        s.html.revision += 1;
    }
    let first = s.composer.draft.as_ref().filter(|_| s.mail.composing_new()).and_then(|d| d.fields.to.first()).map(|t| {
        let address = crate::compose::address_of(t).to_owned();
        (crate::compose::display_name(t).or_else(|| s.mail.name_for(&address)).unwrap_or_default(), address)
    });
    s.mail.set_writing_to(first);
    // Before the tick, which takes a notice down at its time: a hold's ending says "Sending…".
    s.tend_send_notice(now, tx);
    let now_ms = crate::compose::now_ms();
    let held: Vec<_> = s.composer.outbox.outgoing.iter().filter_map(|o| crate::parts::compose::hold_words(&s.mail, o, now_ms).map(|w| (o.id, w))).collect();
    if held != s.hold_said {
        s.hold_said = held;
        s.sync_drafts();
    }
    let fx = s.mail.step(Event::Tick, now);
    s.run(fx, Some(tx));
    // What this frame's answers, timers and lasting problems raised gets its bar, and enters next
    // frame (notice_entering); one whose time ran out leaves on its own motion too, the frame it
    // goes.
    let was_up = s.notice_stamp.is_some();
    s.sync_notice();
    if was_up && s.notice_stamp.is_none() {
        tx.animated();
    }
    if s.notice_entering.is_some() {
        tx.wake_at(tx.clock() + 1.0 / 60.0);
    }
    if let Some(due) = s.mail.preview_due() {
        tx.wake_at(due.max(now));
    }
    if let Some(due) = s.mail.waiting_due() {
        tx.wake_at(due.max(now));
    }
    // Tab held down: its tab's list is read once the key stops.
    if let Some(due) = s.mail.tab_wake() {
        tx.wake_at(due.max(now));
    }
    // The drawer waiting for a picked place's list goes by this time at the latest (N8).
    if let Some(due) = s.mail.drawer_wake() {
        tx.wake_at(due.max(now));
    }
    // Fresh sign-in arrival toast reverts to the resting summary pill once its 8 s window elapses.
    tend_signins(s, tx);
    // Another conversation in the reader: Quick Look over the last one's files closes.
    if s.quick_look_over.is_some() && s.quick_look_over.as_ref() != s.mail.reader().key.as_ref() {
        s.close_quick_look();
    }
    s.sync_notice();
    if std::mem::take(&mut s.composer.glide_end) && s.composer.draft.is_some() {
        tx.animated();
        // Scroll all the way to the bottom so the full compose card lands docked at the foot
        // (not sticky over the conversation); wake once the glide finishes to arm sticky_bottom.
        tx.scroll_to_bottom(crate::parts::thread::KEY);
        s.composer.gliding_until = if crate::shell::turn::reduced() { now } else { now + 0.55 };
        tx.wake_at(s.composer.gliding_until + 0.01);
    }
    if std::mem::take(&mut s.composer.reveal) {
        s.reveal_composer(tx);
    }
    wake_for_outbox(&s.composer, tx);
    // Attached files are looked at again every two seconds while a draft has them.
    if s.composer.draft.as_ref().is_some_and(|d| d.fields.attachments.iter().any(|f| f.path().is_some())) {
        tx.wake_at(now + 2.0);
    }
    // A reply in sight stays where it shows while the conversation above it changes (its
    // messages laid out again as images land, a new message arriving): the page moves, not the
    // reply. One scrolled out of sight is left alone; a scroll in the same frame wins.
    let reflowed = s.html.take_reflowed();
    // Not while the conversation glides to a reply just opened (the hold stopped it a few points in).
    if (reflowed || changed) && s.reply_in_sight() && now >= s.composer.gliding_until {
        tx.keep_on_screen(crate::parts::compose::AREA_KEY);
    }
    if reflowed {
        tx.animated();
    }
    if more {
        tx.wake_at(now);
    }
    if s.metrics.report && !s.metrics.painted && let Some(landed) = s.metrics.landed {
        if before.0.list != s.mail.revisions().list {
            // The list landed this frame; the next poll reports it painted.
        } else {
            s.metrics.painted = true;
            let epoch = inbox_core::time::since_epoch().as_millis();
            eprintln!("inbox: first list landed {:.1} ms after launch, painted by {:.1} ms (wall clock {epoch} ms)", landed.as_secs_f64() * 1000.0, s.metrics.launched.elapsed().as_secs_f64() * 1000.0);
            if std::env::var_os("INBOX_EXIT_AFTER_PAINT").is_some() {
                std::process::exit(0);
            }
        }
    }
    if s.metrics.report {
        let m = &mut s.metrics;
        m.longest_poll = m.longest_poll.max(started.elapsed());
        m.polls += 1;
        let window = *m.window.get_or_insert_with(Instant::now);
        if window.elapsed() >= Duration::from_secs(5) {
            eprintln!("inbox: {} polls in 5 s, longest {:.2} ms", m.polls, m.longest_poll.as_secs_f64() * 1000.0);
            let (docs, bytes) = s.html.tile_bytes();
            eprintln!("inbox: html {docs} documents shown, {:.1} MiB of tiles, last prepared in {:.2} ms", bytes as f64 / 1048576.0, s.html.last_ms.unwrap_or(0.0));
            (m.window, m.longest_poll, m.polls) = (Some(Instant::now()), Duration::ZERO, 0);
        }
    }
    // A conversation came on screen in a frame no input caused (its page was read): its motion
    // goes in this change, which draws it (shell/turn.rs).
    let reader = crate::shell::turn::tend_reader(s, tx);
    s.place_reader(tx);
    // Keep narrow-window sidebar mutual exclusion reconciled before stepping slide animations.
    let narrow_reconciled = s.mail.reconcile_narrow_sidebars_if_known(Some(now));
    // The left and trailing Ask sidebars coming or going: lay the window out smoothly per frame.
    let sliding = crate::parts::sidebar::step(&s.mail, now, tx);
    let unified_sliding = crate::parts::unified_sidebar::step(s.mail.unified_chat.open, now, tx);
    changed
        // The first run's stage is drawn every frame it's up.
        || s.onboard.setup.is_some()
        || ai_changed
        || narrow_reconciled
        || sliding
        || unified_sliding
        || picture_landed
        || entered
        || reader
        || before != (s.mail.revisions(), s.accounts.revision)
        || ai_before != (s.mail.ai.rev, s.mail.ai.triage_rev, s.mail.unified_chat.rev, crate::parts::thread::summary::mode_rev())
}

/// INBOX_FIXTURE_BROWSER: the folder a test's stand-in browser watches. Read only for fixture
/// profiles.
fn fixture_browser() -> Option<std::path::PathBuf> {
    inbox_api::lab_var_os!("INBOX_FIXTURE_BROWSER").map(std::path::PathBuf::from)
}

/// Writes a file only this user can read, replacing what was there.
fn write_private(path: &std::path::Path, text: &str) {
    use std::io::Write as _;
    let _removed = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    if let Ok(mut f) = options.open(path) {
        let _written = f.write_all(text.as_bytes());
    }
}

pub(crate) fn setup(s: &mut App, waker: Waker) {
    #[cfg(target_arch = "wasm32")]
    crate::web::set_waker(waker.clone());
    if let Ok(mut slot) = s.waker.lock() {
        *slot = Some(waker.clone());
    }
    // Pictures of fetched image attachments decode off the main thread and wake it when done.
    s.mail.files_mut().set_images(waker.clone());
    // Inbox's own Quick Look decodes its pictures the same way (preview.rs).
    crate::preview::set_images(rune::ImageCache::new(waker.clone()));
    // People's pictures beside their names in a conversation's turns (mail/faces.rs).
    crate::mail::faces::setup(waker.clone());
    // Anything that arrived before the waker did gets a frame now.
    waker();
}

/// Tells this run's files from another's.
fn run_id() -> u32 {
    #[cfg(not(target_arch = "wasm32"))]
    return std::process::id();
    #[cfg(target_arch = "wasm32")]
    (crate::web::random() as u32)
}

/// Loads the window's fallback fonts (emoji, maths, CJK, Cyrillic, Arabic), so the first subject
/// that needs one doesn't drop a frame. Only from the view: there `measure` uses the window's own
/// text system, while anywhere else it fills a second one this thread would keep for good, with
/// every font again, that nothing is drawn with.
pub(crate) fn warm_fallback_fonts() {
    let _ = rune::text::measure("\u{034F}\u{2500}\u{2728}\u{1F384}\u{FE0F}🎉∑中あ한Аب", &[], crate::parts::rows::column::ROW_TEXT, None);
}

pub(crate) fn init() -> App {
    let launched = Instant::now();
    let headless = rune::tooling::headless_run().is_some();
    let profile = Profile::choose(APP_ID, headless);
    // Headless runs keep no settings, unless Rune's isolated-run variables point them at a
    // folder of their own.
    let isolated = ["RUNE_PREFS_DIR", "RUNE_DIRS_ROOT"].iter().any(|v| std::env::var_os(v).is_some());
    if headless && !isolated {
        return App::new(Saved::default(), Store::memory(), profile, true, launched);
    }
    let (store, saved) = Store::open(APP_ID);
    App::new(saved, store, profile, headless, launched)
}

/// Whether the layout shows the reader now: an open conversation, or the cursor's conversation
/// it previews.
fn reader_shown(mail: &Mail) -> bool {
    mail.shown_key().is_some()
}

/// The person's Downloads folder, where a Save dialog for an attachment starts.
fn dirs_downloads() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(std::path::PathBuf::from(home).join("Downloads")).filter(|p| p.is_dir())
}

impl App {
    /// Quick Look may be up over the open conversation (the system's panel says so; headless,
    /// as if it had opened).
    fn quick_look_up(&mut self) -> bool {
        // Inbox's own is up (preview.rs).
        if self.preview.is_some() {
            return true;
        }
        if !self.headless && !inbox_mac::quick_look_shown() {
            self.quick_look_over = None;
        }
        self.quick_look_over.is_some()
    }
    /// Closes Quick Look if it's up.
    fn close_quick_look(&mut self) {
        if self.quick_look_up() {
            self.quick_look_over = None;
            self.preview = None;
            if self.headless {
                eprintln!("inbox: quick look closes");
            } else {
                inbox_mac::quick_look_close();
            }
        }
    }

    /// Drives the deterministic `--scene arrivals-demo` schedule (no-op when `arrivals_demo` is `None`).
    fn tick_arrivals_demo(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some(stage) = self.arrivals_demo.as_ref().map(|d| d.stage) else {
            return false;
        };
        const FIRST_AT: f64 = 1.2;
        const BURST_AT: f64 = 3.4;
        let make_row = |template: &inbox_api::Summary, id: &str, name: &str, email: &str, subject: &str, summary: &str, preview: &str, date_ms: i64, urgent_due: Option<i64>| -> inbox_api::Summary {
            let mut s = template.clone();
            s.key = inbox_api::Key::new(template.key.account.clone(), id.to_owned());
            s.lead = name.to_owned();
            s.participants = name.to_owned();
            s.people = vec![inbox_api::Participant { name: name.to_owned(), address: Some(email.to_owned()), me: false, sender: true }];
            s.facts.sender = name.to_owned();
            s.facts.subject = subject.to_owned();
            s.facts.preview = preview.to_owned();
            s.facts.date = date_ms;
            s.facts.unread = true;
            s.facts.unread_count = 1;
            s.facts.messages = 1;
            s.facts.starred = false;
            s.facts.attachment = false;
            s.facts.draft = false;
            s.facts.invite = false;
            s.fresh = true;
            s.warning = None;
            s.impostor = None;
            s.signin = None;
            if let Some(t) = s.triage.as_mut() {
                t.short_summary = Some(summary.to_owned());
                t.why = Some(if urgent_due.is_some() { "Due today".to_owned() } else { "Direct question for you".to_owned() });
                t.due_date_ms = urgent_due;
                t.due_date_only = false;
            }
            s
        };
        match stage {
            0 if now >= FIRST_AT => {
                let template = self
                    .mail
                    .list()
                    .held()
                    .iter()
                    .find_map(|r| if let inbox_api::Row::Thread(t) = r { Some(t.clone()) } else { None })
                    .or_else(|| self.arrivals_demo.as_ref().and_then(|d| d.like.clone()));
                if let Some(tpl) = template {
                    let base_ms = self.mail.clock().now_ms.max(tpl.facts.date) + 60_000;
                    let due_ms = base_ms + 4 * 3_600_000;
                    let one = make_row(
                        &tpl,
                        "demo-arrive-1",
                        "Maya Lin",
                        "maya@studio-north.example",
                        "Sign-off on Tuesday studio floor plan",
                        "Maya needs sign-off on the Tuesday studio floor plan by 4:00 PM today.",
                        "Attached the revised layout with the wider bench spacing — let me know before 4 PM.",
                        base_ms,
                        Some(due_ms),
                    );
                    let fx = self.mail.deliver_demo_arrivals(vec![(one, true)], 0, now);
                    self.run(fx, Some(tx));
                }
                if let Some(d) = self.arrivals_demo.as_mut() {
                    d.stage = 1;
                }
                tx.wake_at(BURST_AT);
                true
            }
            0 => {
                tx.wake_at(FIRST_AT);
                false
            }
            1 if now >= BURST_AT => {
                let template = self
                    .mail
                    .list()
                    .held()
                    .iter()
                    .find_map(|r| if let inbox_api::Row::Thread(t) = r { Some(t.clone()) } else { None })
                    .or_else(|| self.arrivals_demo.as_ref().and_then(|d| d.like.clone()));
                if let Some(tpl) = template {
                    let base_ms = self.mail.clock().now_ms.max(tpl.facts.date) + 180_000;
                    // Due earlier than Maya Lin's 4h deadline so both burst rows land consecutively
                    // at the top of `Do now` and move together as one unified `GrowthRun` block.
                    let due_a = base_ms + 2 * 3_600_000;
                    let due_b = base_ms + 3 * 3_600_000;
                    let a = make_row(
                        &tpl,
                        "demo-arrive-2",
                        "Samira Patel",
                        "samira@fieldnote.example",
                        "Notes from this morning's studio walk-through",
                        "Samira shared notes and two open questions from this morning's walk-through.",
                        "Here are the notes from our walk-through — can you confirm the lighting budget?",
                        base_ms + 30_000,
                        Some(due_a),
                    );
                    let b = make_row(
                        &tpl,
                        "demo-arrive-3",
                        "Noah Chen",
                        "noah@brightharbor.example",
                        "Thursday print proof check",
                        "Noah asks whether Thursday 2:00 PM works for the print proof check.",
                        "Does Thursday at 2:00 PM work to check the darker green ink sample together?",
                        base_ms,
                        Some(due_b),
                    );
                    let fx = self.mail.deliver_demo_arrivals(vec![(a, true), (b, true)], 1, now);
                    self.run(fx, Some(tx));
                }
                if let Some(d) = self.arrivals_demo.as_mut() {
                    d.stage = 2;
                }
                true
            }
            1 => {
                tx.wake_at(BURST_AT);
                false
            }
            _ => false,
        }
    }
}

/// Quick Look over `files` (local paths, each named as the sender named it), showing `at` first,
/// zooming from `rect` (window points: the file's row or preview), the panel's arrows stepping
/// between them; Space or Escape closes it, and Space on the same row again too. The system's
/// panel (`inbox_mac::quick_look`); where there's none (not a Mac), the file opens as Open
/// opens it.
fn quick_look(files: &[std::path::PathBuf], at: usize, rect: Option<[f32; 4]>) {
    // Refused (a kind the panel would draw with a web view): nothing, not the system's opener.
    if inbox_mac::quick_look(files, at, rect) == inbox_mac::QuickLook::Unavailable
        && let Some(p) = files.get(at)
    {
        open_file(p);
    }
}

/// Opens a local file in the system's default app for it (the browser for HTML). Rune opens
/// only http, https and mailto links.
pub(crate) fn open_file(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("/usr/bin/open");
        let _opened = cmd.arg(path).spawn();
    }
    // Windows and Linux ask the system's own opener (`inbox_platform`: ShellExecuteW, xdg-open).
    #[cfg(all(not(target_os = "macos"), not(target_arch = "wasm32")))]
    inbox_platform::open_file(path);
    #[cfg(target_arch = "wasm32")]
    let _ = path;
}
