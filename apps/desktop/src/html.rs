//! Sender HTML in the reader. One `HtmlEngine`, made on a thread of its own at launch (its font
//! index takes tens of milliseconds) and shared. A message's HTML is prepared on that thread
//! when it arrives and again when the look changes (appearance, text size, the
//! reader's width) or the person asks for its images; the reader shows the result in place of
//! the display text, or the display text when the renderer says the HTML would read worse
//! (its fallback verdict) or fails. A conversation that lands with its HTML already here is
//! prepared on the interface thread before the frame (under a millisecond for most mail), so it
//! opens formatted. Documents are kept by message: the open conversation's, the ones read ahead
//! of the cursor (`Mail::html_ahead`, prepared after the open conversation's on the same
//! worker, skipped once the cursor has moved on) and the last few shown, whose tiles go.
//!
//! Remote images load only for a message the person asks to show them for, and only here:
//! `fetch` downloads the addresses the renderer reported blocked, https only, into memory, and
//! the message is prepared again with a fetcher that serves those bytes and nothing else.

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use rune::time::Instant;

use inbox_api::{ContentState, Key};
use inbox_html::{BaseStyle, DarkModePolicy, FetchedAsset, HtmlEngine, PrepareError, PrepareOptions, PreparedHtml, RemoteContentPolicy, RemoteFetcher, SurfaceMode};
use inbox_html_rune::HtmlViewState;

use crate::mail::Mail;

#[cfg(not(target_arch = "wasm32"))]
mod batch;
#[cfg(not(target_arch = "wasm32"))]
mod last;
#[cfg(not(target_arch = "wasm32"))]
pub use batch::batch;
#[cfg(target_arch = "wasm32")]
mod web;

/// What a preparation depends on besides the message.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub dark: bool,
    /// The width the message is laid out at, in points.
    pub width: f32,
    /// Pixels per point: the display's scale times the text size.
    pub scale: f32,
    pub style: BaseStyle,
    /// In dark mode, light mode's style: what a message the dark-mode check sends to light paper
    /// is set in (`DarkModePolicy::AdaptOrLight`).
    pub light: Option<BaseStyle>,
    /// The message's quoted history is open: its whole HTML is laid out, not the cut.
    pub whole: bool,
    /// Its long code is folded ("Show all N lines"): machine mail, until that's pressed.
    pub fold: bool,
}

/// What the reader shows for an HTML message.
pub enum Shown<'a> {
    /// Not prepared yet: hold its space.
    Waiting,
    Html(&'a HtmlViewState),
    /// The display text: the renderer's verdict, a failure, or the person's choice.
    Text,
}

enum Ready {
    Html(Box<HtmlViewState>),
    Text,
}

#[cfg(not(target_arch = "wasm32"))]
type ProbedUrls = (usize, Vec<String>, Arc<HashSet<String>>);

#[cfg(not(target_arch = "wasm32"))]
type ImageDimsMap = Arc<HashMap<String, (u32, u32)>>;

#[cfg(not(target_arch = "wasm32"))]
type DiskProbe = (usize, usize, Arc<HashSet<String>>, Option<ImageDimsMap>);

type BaseStyleKey = (crate::theme::Look, u32, u32, rune::Family);
type BaseStyleSlot = (Option<BaseStyleKey>, Option<BaseStyle>);

struct Entry {
    ready: Option<Ready>,
    /// The look and pictures `ready` was prepared with: None, its remote pictures blocked;
    /// Some((n, pending)), allowed, with the n that had arrived and whether downloads are in flight.
    made: Option<(Look, Option<(usize, bool)>)>,
    /// The same for the newest preparation asked for.
    asked: Option<(Look, Option<(usize, bool)>)>,
    /// True if the in-flight preparation was dispatched on the background read-ahead queue
    /// (`jobs_bg`); an interactive open (`!ahead`) preempts it immediately onto `jobs_ui`.
    asked_ahead: bool,
    serial: u64,
    blocked: Vec<String>,
    /// The keys of the pictures the message's pass found to be trackers
    /// (`PreparedHtml::picture_trackers`): never requested, not even as a redirect's target.
    refused: Vec<String>,
    /// How many of `blocked` are pictures someone would see (`PreparedHtml::blocked_pictures`).
    pictures: usize,
    /// The document's own size (`PreparedHtml::approx_bytes`), measured once where it was made.
    bytes: usize,
}

/// What Show or auto-load has for one message, backed by the shared on-disk cache plus in-memory
/// session copies (`PICTURES_KEPT` bytes in all).
#[derive(Default)]
struct Pictures {
    /// The pictures that arrived in memory, each behind an `Arc` so cloning the map on batch
    /// arrivals clones 8-byte pointers instead of deep-copying megabytes on the UI thread.
    got: Arc<HashMap<String, Arc<Vec<u8>>>>,
    /// Canonical URLs already satisfied by the shared on-disk cache (`<profile>/cache/images/`).
    cached: HashSet<String>,
    /// All canonical non-tracker URLs already checked/requested for this message.
    asked_urls: HashSet<String>,
    /// Tracker `url_key`s refused for this message (never fetched or served from disk cache).
    refused: Arc<HashSet<String>>,
    /// The addresses that couldn't be fetched (refused, failed, too large, timed out).
    failed: HashSet<String>,
    /// How many addresses were asked for (cached + network).
    asked: usize,
    /// Number of in-flight fetch batches currently running for this message.
    in_flight: usize,
    /// Downloads still running.
    loading: bool,
    bytes: usize,
    /// When it was last wanted, for keeping the most recent.
    used: u64,
}

impl Pictures {
    fn arrived_count(&self) -> usize {
        self.cached.len() + self.got.keys().filter(|u| !self.cached.contains(*u)).count()
    }
}

/// What a message's picture download reports, as it goes.
enum Arrival {
    /// Pictures that arrived (bytes) or failed (None) since the last report.
    Some(Vec<(String, Option<Vec<u8>>)>),
    /// Everything asked for has arrived, failed or run out of time.
    Done,
}

/// How a message's remote pictures stand, for the reader's line in its header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PictureCounts {
    /// Addresses the message's pictures come from (https; others are never fetched).
    pub total: usize,
    pub arrived: usize,
    pub failed: usize,
    /// Still downloading.
    pub loading: usize,
}

/// Bytes of downloaded pictures kept across conversations in a session.
const PICTURES_KEPT: usize = 64 * 1024 * 1024;
/// Short coalesce window before reporting the first arrived images so fast assets paint promptly.
#[cfg(not(target_arch = "wasm32"))]
const FIRST_REPORT_COALESCE: Duration = Duration::from_millis(40);
/// How often subsequent downloads report what arrived while pictures come in.
#[cfg(not(target_arch = "wasm32"))]
const REPORT_EVERY: Duration = Duration::from_millis(120);

#[cfg(not(target_arch = "wasm32"))]
struct FetchJob {
    id: String,
    urls: Vec<String>,
    blocked: Arc<HashSet<String>>,
}

struct Job {
    id: String,
    serial: u64,
    /// Read ahead of the cursor: made after the open conversation's.
    #[cfg(target_arch = "wasm32")]
    ahead: bool,
    html: Arc<crate::mail::Body>,
    look: Look,
    images: Option<Arc<HashMap<String, Arc<Vec<u8>>>>>,
    #[cfg(not(target_arch = "wasm32"))]
    disk_cache: Option<inbox_engine::image_cache::ImageDiskCache>,
    refused_keys: Arc<HashSet<String>>,
    image_dimensions: Option<Arc<HashMap<String, (u32, u32)>>>,
    fixture: bool,
    /// Exact `(arrived_count, images_pending)` tag matching `entry.asked` (counts both in-memory
    /// and disk-cached images so `entry.made == entry.asked` once this job finishes).
    images_tag: Option<(usize, bool)>,
    /// True while more remote images are still in flight (keep reserved boxes, don't degrade yet).
    images_pending: bool,
    /// A message whose design width isn't known yet: the least and most width a design is laid
    /// out at, so its first preparation lays a design out at its own width
    /// (`PrepareOptions::design_room`), not at the text column and then again.
    room: Option<[f32; 2]>,
    /// The reader's height (`Html::set_screen_height`).
    screen: Option<f32>,
    /// The surface the message had when last prepared in dark mode (`Html::papers`).
    keep_light: Option<bool>,
}

struct Done {
    id: String,
    serial: u64,
    look: Look,
    images: Option<(usize, bool)>,
    result: Result<PreparedHtml, PrepareError>,
    ms: f64,
    /// `PreparedHtml::approx_bytes`, asked here: it's a round trip to the document's worker,
    /// which on the interface thread waited behind whatever the worker was preparing (up to
    /// 117 ms 0.73 s after a key, the read-ahead's next document: 6, the worst frames).
    bytes: usize,
}

pub struct Html {
    reflowed: bool,
    jobs: mpsc::Sender<Job>,
    #[cfg(not(target_arch = "wasm32"))]
    jobs_bg: mpsc::Sender<Job>,
    done: mpsc::Receiver<Done>,
    #[cfg(target_arch = "wasm32")]
    fetched_tx: mpsc::Sender<(String, Arrival)>,
    fetched: mpsc::Receiver<(String, Arrival)>,
    wake: Arc<dyn Fn() + Send + Sync>,
    entries: HashMap<String, Entry>,
    /// The conversation the entries belong to.
    key: Option<Key>,
    /// Each message's downloaded pictures, by message id, kept for the session.
    pictures: HashMap<String, Pictures>,
    /// Senders (lower-case addresses) whose pictures show without asking when auto-load is off.
    trusted: HashSet<String>,
    /// Messages in the open conversation for which remote images are allowed (auto or explicit),
    /// recorded before fetch starts so the "Images hidden" row never flashes on first paint.
    auto_wanted: HashSet<String>,
    /// For a message just laid out again with more pictures: previous accessibility nodes and
    /// height so the reader keeps its scroll position steady (`follow` / `scroll_delta`).
    before: HashMap<String, (std::rc::Rc<Vec<inbox_html::A11yNode>>, f32)>,
    tick: u64,
    serial: u64,
    /// Bumped whenever what the reader shows for a message changes.
    pub revision: u64,
    /// Documents installed so far (a message laid out, or laid out again): the reader's find
    /// asks for marks again when it changes.
    installs: u64,
    /// The link under the pointer, shown quietly at the reader's foot.
    pub hover: Option<String>,
    /// The link the keys are on, if any (`link_for_focus`).
    pub focus_link: Option<String>,
    /// The messages of the open conversation laid out now (`sync`'s `current`).
    shown_ids: Vec<String>,
    /// A link whose words name another address than where it goes, pressed once: the foot asks
    /// before it opens.
    pub confirm: Option<String>,
    /// A link that won't open here (not http, https or mailto), pressed: the foot says why.
    pub refused: Option<String>,
    /// Pixels per point of the frame being drawn, which the view keeps current.
    scale: Cell<f32>,
    /// How tall the reader is (points), when the app has said: a message's preparation paints
    /// only the tiles that fill it, so it opens sooner.
    screen: Option<f32>,
    /// Shared profile on-disk remote image cache (`<profile>/cache/images/`), fed by both
    /// arrival-time prefetching and on-demand reader downloads.
    #[cfg(not(target_arch = "wasm32"))]
    disk_cache: inbox_engine::image_cache::ImageDiskCache,
    /// Persistent pooled background image fetcher (reuses one Tokio runtime, TLS verifier, and
    /// HTTP/2 + keep-alive connection pool across messages).
    #[cfg(not(target_arch = "wasm32"))]
    pool: mpsc::Sender<FetchJob>,
    /// Fixture profiles trust only the test certificate authority and loopback hosts.
    fixture: bool,
    /// Milliseconds the last preparation took, for INBOX_METRICS.
    pub last_ms: Option<f64>,
    /// The height each message had when last prepared, by width, kept across conversations
    /// (at most `HEIGHTS`), so a reader can hold a body's exact space before it's prepared.
    heights: HashMap<(String, u32), f32>,
    /// The open conversation's messages past `KEPT_BYTES` / `OPEN_DOCS` from where the reader is:
    /// shown as text until it comes near them.
    over: HashSet<String>,
    budget_seen: (usize, usize),
    /// The last formatted message seen in the reader's window: the budget's anchor while the
    /// reader rests.
    anchor: Option<String>,
    /// What the last sync of the open conversation wanted.
    held: HashSet<String>,
    /// The preparation each message still wants (its serial), shared with the worker, which
    /// skips a job no longer wanted (the cursor moved on).
    wanted: Arc<Mutex<HashMap<String, u64>>>,
    /// Messages shown lately, newest first: their documents are kept (tiles released) so going
    /// back shows them at once.
    recent: VecDeque<String>,
    /// Find's query while the reader's find is open, the messages searched, and the current
    /// match (in one message at a time).
    finding: Option<String>,
    found: HashSet<String>,
    current_match: HashMap<String, usize>,
    /// Each message's design width once known (None: prose-like), kept across conversations
    /// (at most `HEIGHTS`), so its next preparation is at the right width the first time.
    designs: HashMap<String, Option<f32>>,
    /// Each message's dark-mode verdict once made (true: on light paper), kept across
    /// conversations (at most `HEIGHTS`): a later preparation (pictures arriving, the quote
    /// opened, the conversation opened again) keeps the surface, never switching under the reader.
    papers: HashMap<String, bool>,
    /// Cached `mail.is_machine(id)` classification (at most `HEIGHTS`), avoiding repeated
    /// full-text line scans in `sync_html` every frame.
    machines: HashMap<String, bool>,
    /// The open conversation's messages prepared with one painted tile (`LONG_CONVERSATION`).
    lone: HashSet<String>,
    /// The anchor and the two messages nearest it (they keep a first tile when idle).
    near: Vec<String>,
    /// Messages the HTML engine panicked on (shown as their text; `engine_panicked`).
    panicked: HashSet<String>,
    /// Messages the app ended on while it prepared them.
    #[cfg(not(target_arch = "wasm32"))]
    last: Arc<last::Last>,
    /// Cached remote-image extraction results per message id & source length so html5ever
    /// never runs twice on the UI thread across ahead probing and interactive open.
    #[cfg(not(target_arch = "wasm32"))]
    probed_urls: HashMap<String, ProbedUrls>,
    /// What each document kept when it was last prepared (`approx_bytes`), also of those let go: one that
    /// didn't fit among those ahead isn't prepared again only to be let go again.
    sizes: HashMap<String, usize>,
    /// A wake is due to let idle documents' tiles go.
    trim_wake: Arc<std::sync::atomic::AtomicBool>,
}

/// How many recently shown messages keep their documents (going back is mostly one to three
/// conversations; preparing again is about 1 ms median, 23 ms at p95, off the interface thread).
/// INBOX_HTML_RECENT overrides it, to measure.
const RECENT: usize = 16;
/// Painted first-screen tiles kept across recently shown messages so re-opening them paints immediately.
const RECENT_TILE_BYTES: usize = 48 * 1024 * 1024;
/// Bytes the recently shown documents may hold together (each its approx_bytes and its live
/// tiles), least recently shown going first.
const RECENT_BYTES: usize = 96 * 1024 * 1024;
/// The most of one conversation prepared at once, in the HTML it lays out and in messages: a
/// thread of thousands of large unread messages (each 200 KB one is about 17 MB laid out and
/// 25 ms to prepare) is prepared outward from where the reader is, the rest showing its text
/// until the reader comes near it. Ordinary conversations are far inside it.
const OPEN_DOCS: usize = 16;
/// What one conversation's prepared documents may keep together (their `approx_bytes`): the
/// same 64 MB as the recently shown ones. A 200 KB long-thread message keeps about 17 MB, so a
/// thread of them holds three or four at a time, nearest the reader first.
const KEPT_BYTES: usize = RECENT_BYTES;
/// What the documents prepared ahead of the reader may keep together, nearest first; the nearest is always
/// prepared. Sixteen conversations of ordinary mail stay inside it, newsletters with a few pictures each too.
const AHEAD_BYTES: usize = 256 * 1024 * 1024;
/// One not prepared yet counts with the real set's median here: what it keeps is known once it's done, and
/// then those furthest from the reader are let go.
const AHEAD_PER_HTML_BYTE: usize = 37;
/// A message not prepared yet is counted at this many bytes kept per byte of its HTML: the
/// real set's documents keep 37 at the median and 77 at most, a 200 KB long-thread message 85.
const EST_PER_HTML_BYTE: usize = 80;
/// Past this many formatted messages, a conversation's messages away from the reader are
/// prepared with one painted tile.
const LONG_CONVERSATION: usize = 4;
/// A conversation's formatted messages reach the reader together (one frame, not one each),
/// in groups once they've taken this long to prepare, so a long one fills in as it goes.
const GROUP_MS: f64 = 50.0;
/// The painted first screens the documents prepared ahead may keep together.
const AHEAD_TILE_BYTES: usize = 32 * 1024 * 1024;

/// Which of the documents ahead fit into `AHEAD_BYTES`, nearest first, by what each keeps.
struct Ahead {
    bytes: usize,
    any: bool,
}
impl Ahead {
    fn takes(&mut self, size: usize) -> bool {
        let fits = !self.any || self.bytes.saturating_add(size) <= AHEAD_BYTES;
        if fits {
            self.bytes = self.bytes.saturating_add(size);
            self.any = true;
        }
        fits
    }
}

fn recent_limit() -> usize {
    std::env::var("INBOX_HTML_RECENT").ok().and_then(|v| v.parse().ok()).unwrap_or(RECENT)
}

/// Lays out one message.
fn prepare(engine: &HtmlEngine, job: Job) -> Done {
    let started = Instant::now();
    let allow_remote = job.images.is_some();
    #[cfg(not(target_arch = "wasm32"))]
    let disk_cache = job.disk_cache.clone();
    let mut opts = options_with_cache(
        &job.look,
        allow_remote,
        job.images.clone(),
        #[cfg(not(target_arch = "wasm32"))]
        disk_cache,
        job.refused_keys.clone(),
        job.fixture,
    );
    opts.images_pending = job.images_pending;
    opts.image_dimensions = job.image_dimensions.clone();
    opts.design_room = job.room;
    opts.first_screen_pt = job.screen;
    opts.keep_light = job.keep_light;
    let source = if job.look.whole {
        job.html.whole()
    } else if job.look.fold {
        job.html.folded()
    } else {
        &job.html.html
    };
    // Laying out one message never stops the worker for the rest (shield): a panic
    // outside the engine's own catch is that message's failure.
    let result = crate::mail::shield::quietly("measure", || {
        crate::mail::shield::inject_bytes("measure", source);
        engine.prepare(source, &job.html.inline, &opts)
    })
    .unwrap_or(Err(PrepareError::EnginePanic));
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    // A design laid out at its own width was made at that width.
    let mut look = job.look;
    if let Ok(doc) = &result {
        look.width = doc.width_pt();
    }
    let bytes = result.as_ref().map_or(0, PreparedHtml::approx_bytes);
    Done { id: job.id, serial: job.serial, look, images: job.images_tag, result, ms, bytes }
}

/// How many prepared heights `Html` remembers.
const HEIGHTS: usize = 2048;

impl Html {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>, profile_dir: &std::path::Path, fixture: bool, fixture_ca: Option<PathBuf>) -> Html {
        let (jobs, rx) = mpsc::channel::<Job>();
        #[cfg(not(target_arch = "wasm32"))]
        let (jobs_bg, rx_bg) = mpsc::channel::<Job>();
        let wanted: Arc<Mutex<HashMap<String, u64>>> = Arc::new(Mutex::new(HashMap::new()));
        let still = wanted.clone();
        let (done_tx, done) = mpsc::channel();
        let (fetched_tx, fetched) = mpsc::channel();
        #[cfg(not(target_arch = "wasm32"))]
        let disk_cache = inbox_engine::image_cache::ImageDiskCache::open(profile_dir);
        #[cfg(target_arch = "wasm32")]
        let _ = profile_dir;
        #[cfg(not(target_arch = "wasm32"))]
        let pool = spawn_image_pool(
            disk_cache.clone(),
            fixture,
            fixture_ca,
            fetched_tx,
            wake.clone(),
        );
        let wake2 = wake.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let last = Arc::new(last::Last::default());
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (last_ui, last_bg) = (last.clone(), last.clone());
            let still_bg = wanted.clone();
            let done_bg = done_tx.clone();
            let wake_bg = wake.clone();
            let _spawned = std::thread::Builder::new().name("html-prepare-ui".into()).spawn(move || {
                // Machine mail's code lines: the reader's rule, one for plain text and HTML.
                inbox_html::set_code_rule(crate::mail::machine::code_line);
                inbox_html::set_code_runs(crate::mail::machine::code_runs);
                inbox_html::set_reader_link_prefix(crate::mail::machine::reader_links());
                let (engine_ui, engine_bg) = HtmlEngine::new_pair();
                // Spawn the dedicated speculative read-ahead dispatcher sharing the font index and
                // decoded image cache, so background read-ahead never head-of-line blocks interactive opens.
                let _bg = std::thread::Builder::new().name("html-prepare-bg".into()).spawn(move || {
                    let mut pending: Vec<Job> = Vec::new();
                    let push_newest = |pending: &mut Vec<Job>, job: Job| {
                        pending.retain(|j| j.id != job.id);
                        pending.push(job);
                    };
                    loop {
                        if pending.is_empty() {
                            let Ok(first) = rx_bg.recv() else { break };
                            push_newest(&mut pending, first);
                        }
                        for job in rx_bg.try_iter() {
                            push_newest(&mut pending, job);
                        }
                        let job = pending.remove(0);
                        if still_bg.lock().ok().and_then(|w| w.get(&job.id).copied()) != Some(job.serial) {
                            continue;
                        }
                        let id = job.id.clone();
                        let stage = last::stage(job.look.whole, job.images.is_some());
                        let done = last_bg.during(last::On::Ahead, stage, &id, || {
                            let done = prepare(&engine_bg, job);
                            let went = done.result.as_ref().map(|_| ()).map_err(|_| ());
                            (done, went)
                        });
                        if done_bg.send(done).is_err() {
                            return;
                        }
                        wake_bg();
                    }
                });
                wake2();
                let mut pending: Vec<Job> = Vec::new();
                let mut open: Vec<Done> = Vec::new();
                let mut open_ms = 0.0f64;
                let flush = |open: &mut Vec<Done>| -> bool {
                    if open.is_empty() {
                        return true;
                    }
                    for done in open.drain(..) {
                        if done_tx.send(done).is_err() {
                            return false;
                        }
                    }
                    wake2();
                    true
                };
                let push_newest = |pending: &mut Vec<Job>, job: Job| {
                    pending.retain(|j| j.id != job.id);
                    pending.push(job);
                };
                loop {
                    if pending.is_empty() {
                        if !flush(&mut open) {
                            return;
                        }
                        open_ms = 0.0;
                        let Ok(first) = rx.recv() else { break };
                        push_newest(&mut pending, first);
                    }
                    for job in rx.try_iter() {
                        push_newest(&mut pending, job);
                    }
                    let job = pending.remove(0);
                    // The cursor moved on, or a newer preparation was asked for.
                    if still.lock().ok().and_then(|w| w.get(&job.id).copied()) != Some(job.serial) {
                        if std::env::var_os("INBOX_HTML_DEBUG_BUDGET").is_some() {
                            eprintln!("inbox: html budget: skipped {} serial {}", &job.id[job.id.len().saturating_sub(6)..], job.serial);
                        }
                        continue;
                    }
                    let id = job.id.clone();
                    let stage = last::stage(job.look.whole, job.images.is_some());
                    let pending_imgs = job.images_pending;
                    let done = last_ui.during(last::On::Open, stage, &id, || {
                        let done = prepare(&engine_ui, job);
                        let went = match &done.result {
                            Ok(doc) if !pending_imgs && !doc.fallback_verdict().should_fallback => Ok(()),
                            _ => Err(()),
                        };
                        (done, went)
                    });
                    open_ms += done.ms;
                    open.push(done);
                    if open_ms >= GROUP_MS || pending.is_empty() {
                        open_ms = 0.0;
                        if !flush(&mut open) {
                            return;
                        }
                    }
                }
            });
        }
        #[cfg(target_arch = "wasm32")]
        web::serve(rx, still, done_tx, wake2);
        #[cfg(target_arch = "wasm32")]
        let _ = fixture_ca;
        Html {
            jobs,
            #[cfg(not(target_arch = "wasm32"))]
            jobs_bg,
            done,
            #[cfg(target_arch = "wasm32")]
            fetched_tx,
            fetched,
            wake,
            entries: HashMap::new(),
            key: None,
            pictures: HashMap::new(),
            trusted: HashSet::new(),
            auto_wanted: HashSet::new(),
            before: HashMap::new(),
            tick: 0,
            serial: 0,
            revision: 0,
            installs: 0,
            hover: None,
            confirm: None,
            refused: None,
            focus_link: None,
            shown_ids: Vec::new(),
            scale: Cell::new(2.0),
            screen: None,
            #[cfg(not(target_arch = "wasm32"))]
            disk_cache,
            #[cfg(not(target_arch = "wasm32"))]
            pool,
            reflowed: false,
            fixture,
            last_ms: None,
            heights: HashMap::new(),
            over: HashSet::new(),
            budget_seen: (0, 0),
            anchor: None,
            held: HashSet::new(),
            wanted,
            recent: VecDeque::new(),
            finding: None,
            found: HashSet::new(),
            current_match: HashMap::new(),
            designs: HashMap::new(),
            papers: HashMap::new(),
            machines: HashMap::new(),
            lone: HashSet::new(),
            near: Vec::new(),
            panicked: HashSet::new(),
            #[cfg(not(target_arch = "wasm32"))]
            last,
            #[cfg(not(target_arch = "wasm32"))]
            probed_urls: HashMap::new(),
            sizes: HashMap::new(),
            trim_wake: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// The app starts on this profile: from now on what is being prepared is noted there, and a message it
    /// ended on before isn't prepared ahead.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn starts(&self, profile_dir: &std::path::Path) {
        self.last.begin(profile_dir, &crate::mailer::version());
    }

    /// The app quits: what is being prepared has no part in it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn quits(&self) {
        self.last.quits();
    }

    pub fn set_scale(&self, scale: f32) {
        self.scale.set(scale);
    }
    pub fn scale(&self) -> f32 {
        self.scale.get()
    }

    /// What the reader shows for message `id`.
    pub fn shown(&self, id: &str) -> Shown<'_> {
        match self.entries.get(id).and_then(|e| e.ready.as_ref()) {
            Some(Ready::Html(v)) => Shown::Html(v),
            Some(Ready::Text) => Shown::Text,
            None if self.over.contains(id) => Shown::Text,
            None => Shown::Waiting,
        }
    }
    pub fn view(&self, id: &str) -> Option<&HtmlViewState> {
        match self.entries.get(id)?.ready.as_ref()? {
            Ready::Html(v) => Some(v),
            Ready::Text => None,
        }
    }
    pub fn view_mut(&mut self, id: &str) -> Option<&mut HtmlViewState> {
        match self.entries.get_mut(id)?.ready.as_mut()? {
            Ready::Html(v) => Some(v),
            Ready::Text => None,
        }
    }
    /// The message's remote images are blocked (images are off for this message — setting off,
    /// Spam, or flagged suspicious — and the person has not pressed Show).
    pub fn images_hidden(&self, id: &str) -> bool {
        // Only tracking pixels (or fonts) blocked, or images already allowed/loading: nothing hidden.
        !self.auto_wanted.contains(id)
            && !self.pictures.contains_key(id)
            && self.entries.get(id).is_some_and(|e| e.pictures > 0 && e.made.as_ref().is_some_and(|(_, images)| images.is_none()))
    }
    /// Message `id` is a fixed design whose white was dropped: line it up with the header
    /// instead of centring it (`PreparedHtml::design_on_page`).
    pub fn design_on_page(&self, id: &str) -> bool {
        self.view(id).is_some_and(HtmlViewState::design_on_page)
    }
    /// How message `id`'s remote pictures stand: how many there are, arrived, failed and still
    /// loading. All zero until Show (or a trusted sender) asked for them.
    pub fn picture_counts(&self, id: &str) -> PictureCounts {
        let Some(p) = self.pictures.get(id) else { return PictureCounts::default() };
        let arrived = p.arrived_count();
        let failed = p.failed.len();
        PictureCounts { total: p.asked, arrived, failed, loading: if p.loading { p.asked.saturating_sub(arrived + failed) } else { 0 } }
    }
    /// How many of the message's pictures couldn't be loaded after Show (offline, refused, too
    /// large, out of time), once its downloads have finished: their placeholders stay, and the
    /// reader can say so and offer to try again.
    pub fn images_failed(&self, id: &str) -> usize {
        self.pictures.get(id).filter(|p| !p.loading).map_or(0, |p| p.failed.len())
    }
    /// Forgets what Show downloaded for message `id`, so the next sync asks again ("Try again").
    pub fn retry_images(&mut self, id: &str) {
        self.pictures.remove(id);
    }
    /// Find in formatted mail (the reader's Cmd+F): marks every match of `query` in message
    /// `id` and returns them in reading order, [x, y, width, height] in points from the top
    /// left of the message's HTML (ignoring case and accents, across inline elements, never in
    /// hidden text). The query is kept: a message prepared again (pictures, theme, width) is
    /// searched again and keeps its current match. An empty query clears every message's marks.
    pub fn find(&mut self, id: &str, query: &str) -> Vec<[f32; 4]> {
        if query.trim().is_empty() {
            self.finding = None;
            // Only the documents a query was put to have marks: clearing is a round trip to the
            // worker each, which waits behind what it's preparing (asked of every document on
            // each new conversation, it cost up to 48 ms 0.1 s after a key).
            for id in &self.found {
                if let Some(Entry { ready: Some(Ready::Html(v)), .. }) = self.entries.get_mut(id) {
                    v.find("");
                }
            }
            self.current_match.clear();
            self.found.clear();
            return Vec::new();
        }
        if self.finding.as_deref() != Some(query) {
            self.finding = Some(query.to_owned());
            self.current_match.clear();
        }
        self.found.insert(id.to_owned());
        self.revision += 1;
        self.view_mut(id).map(|v| v.find(query)).unwrap_or_default()
    }
    /// What the reader should show for the link to `href` in message `id` while it's under the
    /// pointer or has the keys: where it really goes (its host, punycode when its letters mix
    /// scripts), and whether its words name another address (`mismatch`: show the host
    /// prominently, or a warning). None for a link that isn't to the web or mail.
    pub fn check_link(&self, id: &str, href: &str) -> Option<inbox_html::LinkCheck> {
        let text = self.view(id).and_then(|v| v.accessible().iter().find(|n| n.url.as_deref() == Some(href)).map(|n| n.text.clone())).unwrap_or_default();
        inbox_html::check_link(&text, href)
    }
    /// The message a focused link piece ("<tag>a7") is in.
    pub fn message_for_focus(&self, mail: &Mail, focused: &str) -> Option<String> {
        let (tag, i) = focused.rsplit_once('a')?;
        i.parse::<usize>().ok()?;
        let page = mail.reader().page.as_ref()?;
        page.messages.iter().find(|m| focus_tag(&m.header.id) == tag).map(|m| m.header.id.clone())
    }
    /// The address of the link with keyboard focus `focused` (`Tx::focused`): a formatted
    /// message's link stand-in ("a7": the seventh node of its accessible text, in whichever
    /// message shown in full has a link there), or plain text's own link (its address).
    pub fn link_for_focus(&self, mail: &Mail, focused: &str) -> Option<String> {
        if focused.starts_with("http://") || focused.starts_with("https://") || focused.starts_with("mailto:") {
            return Some(focused.to_owned());
        }
        // "<tag>a7": the seventh piece of the message whose tag it is.
        let (tag, i) = focused.rsplit_once('a')?;
        let i: usize = i.parse().ok()?;
        let page = mail.reader().page.as_ref()?;
        let m = page.messages.iter().find(|m| focus_tag(&m.header.id) == tag)?;
        let n = self.view(&m.header.id)?.accessible().get(i)?.clone();
        matches!(n.role, inbox_html::A11yRole::Link).then_some(n.url).flatten()
    }
    /// `check_link` for a link in whichever prepared message has it (the pointer's and a press's
    /// link carry no message).
    ///
    /// The press carries only the address, not which link was pressed, so every link in the open
    /// conversation with that address counts: if any one's words name another address (a logo
    /// link and a "www.paypal.com" link to the same place), it's a mismatch. Documents read
    /// ahead or shown before never decide it.
    pub fn check_any(&self, href: &str) -> Option<inbox_html::LinkCheck> {
        let mut first = None;
        for id in &self.shown_ids {
            let Some(Ready::Html(v)) = self.entries.get(id).and_then(|e| e.ready.as_ref()) else { continue };
            for n in v.accessible().iter().filter(|n| n.url.as_deref() == Some(href)) {
                let c = inbox_html::check_link(&n.text, href);
                if c.as_ref().is_some_and(|c| c.mismatch) {
                    return c;
                }
                first = first.or(c);
            }
        }
        first.or_else(|| inbox_html::check_link("", href))
    }
    /// Makes match `index` of message `id` the current one (strong, ringed), or none; every other
    /// message's current match goes. Returns where it is now, in points from the top of the
    /// message's HTML, to bring into view.
    pub fn set_current_match(&mut self, id: &str, index: Option<usize>) -> Option<[f32; 4]> {
        let others: Vec<String> = self.current_match.keys().filter(|k| *k != id).cloned().collect();
        for o in others {
            self.current_match.remove(&o);
            if let Some(v) = self.view_mut(&o) {
                v.set_current_match(None);
            }
        }
        match index {
            Some(i) => self.current_match.insert(id.to_owned(), i),
            None => self.current_match.remove(id),
        };
        self.revision += 1;
        self.view_mut(id)?.set_current_match(index)
    }
    /// The images are on their way (some may have arrived and show already).
    pub fn images_loading(&self, id: &str) -> bool {
        self.pictures.get(id).is_some_and(|p| p.loading)
    }
    /// Message `id` as a page for a browser or a printer ("Open in browser"): its whole HTML (the
    /// quoted history the reader trims included), inline pictures embedded, its header (subject,
    /// from, to, cc, date) at the top, and its remote pictures loaded only if the person showed
    /// them here (Show for this message, or a sender they trust). None when it has no HTML.
    pub fn export(&self, mail: &Mail, id: &str) -> Option<String> {
        let body = mail.html_body(id)?;
        let page = mail.reader().page.as_ref();
        let message = page.and_then(|p| p.messages.iter().find(|m| m.header.id == id));
        let person = |name: &str, address: Option<&str>| match (name.trim(), address) {
            ("", Some(a)) => a.to_owned(),
            (n, Some(a)) => format!("{n} <{a}>"),
            (n, None) => n.to_owned(),
        };
        let people = |list: Vec<String>| list.join(", ");
        let header = message.map(|m| {
            let (t, clock) = (m.header.date, mail.clock());
            inbox_html::ExportHeader {
                subject: page.map(|p| p.title.clone()).unwrap_or_default(),
                from: person(&m.header.from.name, m.header.from.address.as_deref()),
                to: people(m.header.to.iter().map(|p| person(&p.name, p.address.as_deref())).collect()),
                cc: people(m.header.cc.iter().map(|p| person(&p.name, p.address.as_deref())).collect()),
                // The one printed date (docs/style.md, `print_date`).
                date: clock.print_date(t),
            }
        });
        let remote = match (page, message) {
            (Some(p), Some(m)) => mail.wants_remote_images(&p.key, m, m.header.from.address.as_deref().is_some_and(|a| self.trusts(a))),
            _ => mail.allows_remote(id) || message.and_then(|m| m.header.from.address.as_deref()).is_some_and(|a| self.trusts(a)),
        };
        let html = body.whole();
        // The sender's width rules as the reader decided them, so the printout shows what was read.
        let width_pt = self.view(id).map(HtmlViewState::media_width_pt);
        let doc = inbox_html::export_message(html, &body.inline, &inbox_html::ExportOptions { header, remote_images: remote, width_pt });
        // Shown pictures go in as the copies already downloaded; the browser loads nothing
        // (round 8's attacker: it fetched again, names the app's downloader had refused).
        Some(if remote { self.downloaded_only(id, doc) } else { doc })
    }

    /// `export` without the export's own header, for a printout that heads every message the same
    /// way (`crate::print::head`).
    pub fn export_bare(&self, mail: &Mail, id: &str) -> Option<String> {
        let body = mail.html_body(id)?;
        let page = mail.reader().page.as_ref();
        let message = page.and_then(|p| p.messages.iter().find(|m| m.header.id == id));
        let remote = match (page, message) {
            (Some(p), Some(m)) => mail.wants_remote_images(&p.key, m, m.header.from.address.as_deref().is_some_and(|a| self.trusts(a))),
            _ => mail.allows_remote(id) || message.and_then(|m| m.header.from.address.as_deref()).is_some_and(|a| self.trusts(a)),
        };
        let html = body.whole();
        let width_pt = self.view(id).map(HtmlViewState::media_width_pt);
        Some(inbox_html::export_message(html, &body.inline, &inbox_html::ExportOptions { header: None, remote_images: remote, width_pt }))
    }

    /// `export_bare` for printing: the pictures the person showed set into it from the copies
    /// already downloaded (data: addresses, so the page loads nothing; an http: one prints
    /// too); any that didn't download stay out.
    pub fn export_printable(&self, mail: &Mail, id: &str) -> Option<String> {
        let doc = self.export_bare(mail, id)?;
        Some(self.downloaded_only(id, doc))
    }

    /// An exported page with its shown pictures set in from the copies already downloaded (data:
    /// addresses) and a policy that loads pictures from nowhere else, so any that didn't
    /// download (refused, failed, never asked) stay out instead of loading in the browser.
    fn downloaded_only(&self, id: &str, mut doc: String) -> String {
        const MAX_PRINT_DATA_URI_BYTES: usize = 48 * 1024 * 1024;
        let mut added_bytes = 0usize;
        let mut omitted = false;
        let mut inline_url = |url: &str, bytes: &[u8]| {
            if bytes.is_empty() {
                return;
            }
            let est = bytes.len().div_ceil(3).saturating_mul(4).saturating_add(32);
            let forms = [url.to_owned(), url.replace('&', "&amp;")];
            let has_match = forms.iter().any(|form| {
                doc.contains(&format!("\"{form}\"")) || doc.contains(&format!("'{form}'"))
            });
            if !has_match {
                return;
            }
            if added_bytes.saturating_add(est) > MAX_PRINT_DATA_URI_BYTES {
                omitted = true;
                return;
            }
            let data = format!("data:{};base64,{}", crate::print::picture_type(bytes), crate::print::base64(bytes));
            for form in forms {
                for quote in ['"', '\''] {
                    let needle = format!("{quote}{form}{quote}");
                    let count = doc.matches(&needle).count();
                    if count == 0 {
                        continue;
                    }
                    let repl = format!("{quote}{data}{quote}");
                    let per = repl.len().max(1);
                    let room = MAX_PRINT_DATA_URI_BYTES.saturating_sub(added_bytes) / per;
                    if room == 0 {
                        omitted = true;
                        continue;
                    }
                    let take = count.min(room);
                    if take < count {
                        omitted = true;
                    }
                    doc = doc.replacen(&needle, &repl, take);
                    added_bytes = added_bytes.saturating_add(take.saturating_mul(per));
                }
            }
        };
        let mut embedded: HashSet<String> = HashSet::new();
        if let Some(p) = self.pictures.get(id) {
            let mut got_urls: Vec<&String> = p.got.keys().collect();
            got_urls.sort();
            for url in got_urls {
                if let Some(bytes) = p.got.get(url) {
                    inline_url(url, bytes);
                    embedded.insert(url.clone());
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let mut cached_urls: Vec<&String> = p.cached.iter().collect();
                cached_urls.sort();
                for url in cached_urls {
                    if !embedded.contains(url)
                        && !refused(url, &p.refused)
                        && let Some(bytes) = self.disk_cache.get(url)
                        && inbox_engine::image_cache::is_picture(&bytes)
                        && !inbox_html::image_too_large(&bytes)
                    {
                        inline_url(url, &bytes);
                        embedded.insert(url.clone());
                    }
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(e) = self.entries.get(id) {
            let blocked: HashSet<String> = e.refused.iter().cloned().collect();
            for url in &e.blocked {
                if !embedded.contains(url)
                    && allowed(url, self.fixture)
                    && !refused(url, &blocked)
                    && let Some(bytes) = self.disk_cache.get(url)
                    && inbox_engine::image_cache::is_picture(&bytes)
                    && !inbox_html::image_too_large(&bytes)
                {
                    inline_url(url, &bytes);
                }
            }
        }
        if omitted {
            let note = "<p class=\"note\">Some pictures were left out because this email is too large to print whole.</p>";
            if let Some(pos) = doc.to_ascii_lowercase().rfind("</body>") {
                doc.insert_str(pos, note);
            } else {
                doc.push_str(note);
            }
        }
        doc.replacen("img-src data: https:;", "img-src data:;", 1)
    }

    /// Whether the document shown for `id` was prepared whole (its quoted history kept): the
    /// reader's fold control follows what's drawn.
    pub fn prepared_whole(&self, id: &str) -> bool {
        self.entries.get(id).and_then(|e| e.made.as_ref()).is_some_and(|(l, _)| l.whole)
    }

    /// How many of message `id`'s pictures a printout leaves out: those the person never showed
    /// (none is fetched to print). 0 when its pictures are allowed for it or its sender.
    pub fn pictures_left_out(&self, mail: &Mail, id: &str) -> usize {
        let page = mail.reader().page.as_ref();
        let message = page.and_then(|p| p.messages.iter().find(|m| m.header.id == id));
        let allowed = match (page, message) {
            (Some(p), Some(m)) => mail.wants_remote_images(&p.key, m, m.header.from.address.as_deref().is_some_and(|a| self.trusts(a))),
            _ => mail.allows_remote(id) || message.and_then(|m| m.header.from.address.as_deref()).is_some_and(|a| self.trusts(a)),
        };
        if allowed {
            return 0;
        }
        // The view's count, else the preparation's, else the message's own remote pictures
        // (Print All prints messages never shown, and so never prepared).
        self.view(id).map(|v| v.blocked_pictures()).or_else(|| self.entries.get(id).map(|e| e.pictures)).unwrap_or_else(|| mail.html_body(id).map_or(0, |b| remote_pictures(b.whole())))
    }

    /// The HTML engine panicked on this message (it shows as its text).
    pub fn engine_panicked(&self, id: &str) -> bool {
        self.panicked.contains(id)
    }

    /// The senders (addresses, any case) whose pictures show without asking, as the person set
    /// them in Settings: Show's choice made once for every message from them.
    pub fn set_trusted_senders(&mut self, senders: impl IntoIterator<Item = String>) {
        let next: HashSet<String> = senders.into_iter().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect();
        if next != self.trusted {
            self.trusted = next;
            self.revision += 1;
        }
    }
    /// Whether pictures from `address` show without asking: the address, or its whole domain
    /// ("@example.com", as the store keeps a domain).
    pub fn trusts(&self, address: &str) -> bool {
        let a = address.trim().to_ascii_lowercase();
        self.trusted.contains(&a) || a.rsplit_once('@').is_some_and(|(_, domain)| self.trusted.contains(&format!("@{domain}")))
    }
    /// How many documents have been installed: changes whenever a message is laid out (again).
    pub fn revision_of_docs(&self) -> u64 {
        self.installs
    }
    /// The messages laid out again with more pictures at the last `poll`: their reading place
    /// is kept with `follow`.
    pub fn relaid(&self) -> Vec<String> {
        self.before.keys().cloned().collect()
    }
    /// Where a reading position `y` points (from the top of message `id`'s body) moved to when
    /// the message was laid out again with more pictures: the same words, found by what a
    /// screen reader reads. None when nothing moved or the words aren't found. Good until the
    /// next `poll`.
    pub fn follow(&self, id: &str, y: f32) -> Option<f32> {
        let (old, old_h) = self.before.get(id)?;
        let view = self.view(id)?;
        // Message sits completely above the viewport top: shift by its total height delta.
        if y >= *old_h - 0.5 {
            return Some(y + (view.height_pt() - *old_h));
        }
        let new = view.accessible();
        // Prefer anchoring to a stable text/heading/link node (images themselves may change height).
        let text_like = |r: &inbox_html::A11yRole| !matches!(r, inbox_html::A11yRole::Image);
        let picked = old
            .iter()
            .enumerate()
            .find(|(_, n)| text_like(&n.role) && !n.text.trim().is_empty() && n.rect[1] + n.rect[3] > y)
            .or_else(|| old.iter().enumerate().find(|(_, n)| n.rect[1] + n.rect[3] > y));
        let Some((k, at)) = picked else {
            return Some(y + (view.height_pt() - *old_h));
        };
        let offset = y - at.rect[1];
        let near = |j: usize| new.get(j).filter(|n| n.text == at.text && n.role == at.role);
        let found = (0..=200)
            .find_map(|d| near(k + d).or_else(|| k.checked_sub(d).and_then(near)))
            .or_else(|| new.iter().find(|n| n.text == at.text && n.role == at.role))?;
        Some(found.rect[1] + offset.min(found.rect[3]))
    }

    /// Scroll adjustment (points) needed when message `id` relaid out with newly arrived images,
    /// accounting for both content height changes above the viewport and top-trim changes.
    pub fn scroll_delta(&self, id: &str, room_top: f32, view_top: f32, old_trim: f32, new_trim: f32) -> Option<f32> {
        // Only anchor when the visible top of the message's body has scrolled above the viewport's
        // top edge: adding `old_trim` before this check falsely anchored messages still below the
        // viewport top (e.g. at scroll 0 when `old_trim > room_top - view_top`), jumping the whole
        // page upward when images landed.
        if view_top <= room_top {
            return None;
        }
        let y = view_top - room_top + old_trim;
        let to = self.follow(id, y)?;
        Some((to - new_trim) - (y - old_trim))
    }
    /// How wide the reader should set message `id`'s formatted body: `Some(None)` for prose-like
    /// mail (exactly the text column), `Some(Some(w))` for a fixed design `w` points wide (its
    /// own width up to a cap, centred), None while it isn't prepared or shows as text.
    pub fn design_width(&self, id: &str) -> Option<Option<f32>> {
        self.view(id).map(HtmlViewState::design_width_pt)
    }
    /// The surface the message was prepared for.
    pub fn surface(&self, id: &str) -> Option<SurfaceMode> {
        self.view(id).map(HtmlViewState::surface_mode)
    }
    /// Whether message `id` was last prepared on light paper (the dark-mode check failed it): its
    /// space is held with the paper's padding before it's prepared again.
    pub fn papered(&self, id: &str) -> bool {
        self.papers.get(id).copied().unwrap_or(false)
    }
    /// Live tile and document memory, for INBOX_METRICS.
    pub fn tile_bytes(&self) -> (usize, usize) {
        let views = self.entries.values().filter_map(|e| match &e.ready {
            Some(Ready::Html(v)) => Some(v),
            _ => None,
        });
        views.fold((0, 0), |(n, b), v| (n + 1, b + v.cached_tile_bytes()))
    }

    /// The height message `id`'s HTML had when last prepared at `width` points, to reserve its
    /// exact space while it prepares again.
    pub fn known_height(&self, id: &str, width: f32) -> Option<f32> {
        self.heights.get(&(id.to_owned(), width.round() as u32)).copied()
    }
    fn remember_height(&mut self, id: &str) {
        if let Some((w, h)) = self.view(id).map(|v| (v.width_pt(), v.height_pt())) {
            if self.heights.len() >= HEIGHTS {
                self.heights.clear();
            }
            self.heights.insert((id.to_owned(), w.round() as u32), h);
        }
    }

    /// Whether a shown message was laid out again since the last ask.
    pub fn take_reflowed(&mut self) -> bool {
        std::mem::take(&mut self.reflowed)
    }

    /// Takes finished preparations and downloaded images. Returns whether the reader changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        self.before.clear();
        // A message's view whose own work panicked (painting, laying out, hit testing: the view
        // catches it): the view goes, and the message shows as its text, or as one that couldn't
        // be shown when it has none (the reader's `engine_panicked` rule).
        for (id, e) in self.entries.iter_mut() {
            if matches!(&e.ready, Some(Ready::Html(v)) if v.failed()) {
                e.ready = Some(Ready::Text);
                self.panicked.insert(id.clone());
                self.revision += 1;
                changed = true;
            }
        }
        while let Ok((id, arrival)) = self.fetched.try_recv() {
            // A download for a message the person asked to try again: it starts afresh.
            let Some(p) = self.pictures.get_mut(&id) else { continue };
            match arrival {
                Arrival::Some(batch) => {
                    let any_bytes = batch.iter().any(|(_, b)| b.is_some());
                    if any_bytes {
                        let got = Arc::make_mut(&mut p.got);
                        for (url, bytes) in batch {
                            match bytes {
                                Some(b) => {
                                    p.bytes += b.len();
                                    got.insert(url, Arc::new(b));
                                }
                                None => {
                                    p.failed.insert(url);
                                }
                            }
                        }
                    } else {
                        for (url, _) in batch {
                            p.failed.insert(url);
                        }
                    }
                }
                Arrival::Done => {
                    p.in_flight = p.in_flight.saturating_sub(1);
                    p.loading = p.in_flight > 0;
                }
            }
            if std::env::var_os("INBOX_HTML_TIMING").is_some() {
                eprintln!("inbox: html pictures {} arrived, {} failed, still loading: {}", p.got.len(), p.failed.len(), p.loading);
            }
            // The header's line about them changes even when no picture did.
            self.revision += 1;
            changed = true;
        }
        while let Ok(done) = self.done.try_recv() {
            // A message whose view panicked stays as its text: a preparation already on its way
            // isn't shown.
            if self.panicked.contains(&done.id) {
                continue;
            }
            // (Also of one let go while it was prepared, or it would be prepared for nothing again.)
            if self.sizes.len() >= HEIGHTS {
                self.sizes.clear();
            }
            self.sizes.insert(done.id.clone(), done.bytes);
            let Some(entry) = self.entries.get_mut(&done.id) else { continue };
            if entry.serial != done.serial {
                continue;
            }
            self.last_ms = Some(done.ms);
            let was_html = matches!(entry.ready, Some(Ready::Html(_)));
            // More pictures in the same look: keep what was read before, so the reader can keep
            // its place (`follow`) and crossfade newly arrived images over their placeholders.
            let more = matches!(&entry.made, Some((look, n)) if *look == done.look && *n != done.images);
            if more && let Some(Ready::Html(v)) = &entry.ready {
                self.before.insert(done.id.clone(), (v.accessible(), v.height_pt()));
            }
            // Asked at the text column with room for a design, made at the design's width: that's
            // what was asked for now, so the next sync (which knows the width) doesn't ask again.
            if entry.asked.as_ref().is_some_and(|(l, n)| *n == done.images && l.width != done.look.width) {
                entry.asked = Some((done.look.clone(), done.images));
            }
            let t0 = Instant::now();
            entry.bytes = done.bytes;
            // The engine gave up on it with a panic (its own catch, or the worker's), or before it was laid
            // out for being too large: it shows as its text, as before; with no text it can't be shown
            // (the reader marks it).
            if matches!(done.result, Err(PrepareError::EnginePanic | PrepareError::TooManyBoxes { .. })) {
                self.panicked.insert(done.id.clone());
            }
            entry.asked_ahead = false;
            let dark = done.look.dark;
            install(entry, &done.id, done.result, (done.look, done.images), more, &self.wake);
            // Debug builds: INBOX_TEST_PANIC=paint|layout|pointer|drag|key arms a panic inside
            // the view of a message whose text says "panic-test" (proves the view's catch).
            if cfg!(debug_assertions)
                && let Ok(place) = inbox_api::lab_var!("INBOX_TEST_PANIC")
                && matches!(place.as_str(), "paint" | "layout" | "pointer" | "drag" | "key")
                && let Some(Ready::Html(v)) = &mut entry.ready
                && v.accessible().iter().any(|n| n.text.contains("panic-test"))
            {
                v.arm_test_panic(&place);
            }
            self.installs += 1;
            if std::env::var_os("INBOX_HTML_TIMING").is_some() {
                eprintln!("inbox: html installed {:.2} ms", t0.elapsed().as_secs_f64() * 1000.0);
            }
            let id = done.id.clone();
            self.remember_height(&id);
            // Find goes on in a message prepared again.
            if let Some(q) = self.finding.clone().filter(|_| self.found.contains(&id)) {
                let current = self.current_match.get(&id).copied();
                if let Some(v) = self.view_mut(&id) {
                    v.find(&q);
                    if current.is_some() {
                        v.set_current_match(current);
                    }
                }
            }
            if let Some(d) = self.view(&id).map(HtmlViewState::design_width_pt) {
                if self.designs.len() >= HEIGHTS {
                    self.designs.clear();
                }
                self.designs.insert(id.clone(), d);
            }
            if dark && let Some(paper) = self.view(&id).map(|v| v.surface_mode() == SurfaceMode::LightPaperCard) {
                if self.papers.len() >= HEIGHTS {
                    self.papers.clear();
                }
                self.papers.insert(id.clone(), paper);
            }
            let Some(entry) = self.entries.get_mut(&id) else { continue };
            // A shown message laid out again (its images arrived): what's under it moves on the
            // reader's motion instead of jumping.
            if was_html && matches!(entry.ready, Some(Ready::Html(_))) {
                self.reflowed = true;
            }
            self.revision += 1;
            changed = true;
        }
        changed
    }

    /// Brings every HTML message the reader shows in full up to date with `look`: asks the
    /// worker for the preparations it lacks, and drops the ones it no longer shows. Nothing is
    /// prepared on the interface thread: the reader holds a conversation until its formatting
    /// is in, so `_now` (once: prepare small mail before the frame) no longer changes anything.
    /// `width_for` sets each message's width from its design width once known (None for
    /// prose-like mail, or before it's first prepared): `parts::thread::html_width`.
    /// The reader's height in points (the most of a message on screen at once): a message's
    /// first preparation paints only the tiles that fill it. Unset, it paints a tall window's.
    pub fn set_screen_height(&mut self, pt: f32) {
        self.screen = (pt > 0.0).then_some(pt);
    }

    pub fn sync(&mut self, mail: &Mail, look: &Look, _now: bool, shown: bool, width_for: &dyn Fn(Option<f32>) -> f32) {
        // What the worker finished since the last frame: a resize's layouts and what a screen
        // reader reads of them (never waited for on this thread).
        for e in self.entries.values_mut() {
            if let Some(Ready::Html(v)) = &mut e.ready
                && v.poll()
            {
                self.revision += 1;
            }
        }
        let reader = mail.reader();
        if !shown {
            self.hover = None;
        }
        // Another conversation: documents are kept by message (the ones read ahead of the
        // cursor are what it shows now), only the link under the pointer goes.
        if reader.key != self.key {
            self.key = reader.key.clone();
            self.held.clear();
            self.hover = None;
            self.confirm = None;
            self.refused = None;
            self.revision += 1;
            self.keep_pictures();
        }
        // A diagnostic: no sender HTML at all, to tell its cost from the rest of a frame's.
        if std::env::var_os("INBOX_HTML_OFF").is_some() {
            return;
        }
        let page = reader.page.as_ref().filter(|_| shown);
        let mut keep = HashSet::new();
        let mut current = HashSet::new();
        let mut auto_wanted = HashSet::new();
        let mut asks: Vec<(String, Arc<crate::mail::Body>, bool, bool)> = Vec::new();
        let mut husks: HashSet<String> = HashSet::new();
        if let Some(page) = page {
            let mut dupes = 0usize;
            for (i, m) in page.messages.iter().enumerate() {
                let id = &m.header.id;
                if !mail.shows_in_full(page, i) || m.content != ContentState::Loaded || mail.is_plain(id) {
                    continue;
                }
                let Some(body) = mail.html_body(id) else { continue };
                let trusted = m.header.from.address.as_deref().is_some_and(|a| self.trusts(a));
                let wants_images = mail.wants_remote_images(&page.key, m, trusted);
                if wants_images {
                    auto_wanted.insert(id.clone());
                }
                // Once each: a page can list a message twice while its pages gather.
                if !current.insert(id.clone()) {
                    dupes += 1;
                    continue;
                }
                asks.push((id.clone(), body.clone(), wants_images, false));
            }
            self.auto_wanted = auto_wanted;
            let n = page.messages.len();
            let places: HashMap<&str, usize> = page.messages.iter().enumerate().map(|(i, m)| (m.header.id.as_str(), i)).collect();
            let pos = |id: &str| places.get(id).copied();
            let screen = self.screen.unwrap_or(1200.0);
            let lately = Instant::now().checked_sub(Duration::from_secs(1));
            let in_window = page.messages.iter().position(|m| {
                self.view(&m.header.id).is_some_and(|v| lately.is_some_and(|t| !v.idle_since(t)) && v.window_span().is_some_and(|(y, h)| y < screen && y + h > 0.0))
            });
            if let Some(i) = in_window {
                self.anchor = Some(page.messages[i].header.id.clone());
            }
            let rested = self.anchor.as_deref().and_then(pos);
            let anchor = in_window.or(rested).or_else(|| mail.reader_at().and_then(pos)).or_else(|| reader.focus.as_deref().and_then(pos)).unwrap_or(n.saturating_sub(1));
            asks.sort_by_key(|a| {
                let i = pos(&a.0).unwrap_or(0);
                (u8::from(i != anchor), i.abs_diff(anchor))
            });
            let (mut bytes, mut docs) = (0usize, 0usize);
            let unbounded = std::env::var_os("INBOX_HTML_UNBOUNDED").is_some();
            let mut over = HashSet::new();
            let entries = &self.entries;
            asks.retain(|a| {
                let size = match entries.get(&a.0).and_then(|e| e.ready.as_ref()) {
                    Some(Ready::Html(v)) => v.prepared_bytes(),
                    _ => a.1.html.len() * EST_PER_HTML_BYTE,
                };
                let fits = docs == 0 || unbounded || (bytes + size <= KEPT_BYTES && docs < OPEN_DOCS);
                if fits {
                    bytes += size;
                    docs += 1;
                } else {
                    over.insert(a.0.clone());
                }
                fits
            });
            current.retain(|id| !over.contains(id));
            for id in &over {
                if let Some(e) = self.entries.get_mut(id)
                    && let Some(Ready::Html(v)) = &mut e.ready
                {
                    if !v.released() {
                        v.release();
                        e.asked = None;
                        e.made = None;
                    }
                    husks.insert(id.clone());
                }
            }
            self.lone = if asks.len() > LONG_CONVERSATION { asks.iter().skip(1).map(|a| a.0.clone()).collect() } else { HashSet::new() };
            self.near = asks.iter().take(3).map(|a| a.0.clone()).collect();
            if std::env::var_os("INBOX_HTML_DEBUG_BUDGET").is_some() && (docs, over.len()) != self.budget_seen {
                self.budget_seen = (docs, over.len());
                eprintln!("inbox: html budget: {docs} kept (about {:.1} MB), {} past it ({} released), anchor {anchor} of {n}, {dupes} listed twice", bytes as f64 / 1e6, over.len(), husks.len());
            }
            self.over = over;
        } else {
            self.auto_wanted.clear();
            self.over.clear();
            self.lone.clear();
            self.near.clear();
        }
        // Then the HTML of the conversations next in the direction of travel, prepared ahead:
        // uses already-cached disk images when allowed (zero network requests), so stepping onto
        // prefetched mail draws its images on the very first frame.
        let mut room = Ahead { bytes: 0, any: false };
        for (id, body, wants) in mail.html_ahead() {
            // (One the app ended on isn't tried before somebody opens it.)
            #[cfg(not(target_arch = "wasm32"))]
            if self.last.not_ahead(&id) {
                continue;
            }
            if !current.contains(&id) && !asks.iter().any(|a| a.0 == id) && room.takes(self.sizes.get(&id).copied().unwrap_or(body.html.len() * AHEAD_PER_HTML_BYTE)) {
                asks.push((id, body, wants, true));
            }
        }
        for (id, body, wants_images, ahead) in asks {
            keep.insert(id.clone());
            #[cfg(not(target_arch = "wasm32"))]
            if self.last.as_text(&id) {
                self.panicked.insert(id.clone());
            }
            // Designed mail is laid out at its own width (up to the reader's cap), prose-like
            // mail at the text column.
            let design = match self.entries.get(&id).and_then(|e| e.ready.as_ref()) {
                Some(Ready::Html(v)) => v.design_width_pt(),
                _ => self.designs.get(&id).copied().flatten(),
            };
            let width = width_for(design);
            let mut mine = if (width - look.width).abs() > 0.5 { Look { width, ..look.clone() } } else { look.clone() };
            let is_machine = if let Some(&cached) = self.machines.get(&id) {
                cached
            } else {
                let v = mail.is_machine(&id);
                if self.machines.len() >= HEIGHTS {
                    self.machines.clear();
                }
                self.machines.insert(id.clone(), v);
                v
            };
            // Machine mail's unstyled text a step down, as the reader sets its plain text.
            if is_machine {
                // Its code in the fixed-width face, by the reader's rule (appearance 90).
                mine.style.machine = true;
                let line = mine.style.font_size_pt * mine.style.line_height;
                mine.style.font_size_pt -= 1.0;
                mine.style.line_height = ((line - 2.0) / mine.style.font_size_pt * 100.0).round() / 100.0;
            }
            // "Show quoted text" on a cut message: the whole HTML as sent.
            // Cut history that isn't in the earlier messages shows whole (it may be the person's).
            mine.whole = body.trimmed() && (mail.is_quoted_open(&id) || !mail.quote_holds(&id));
            mine.fold = is_machine && !mail.is_code_open(&id);

            let source_bytes = if mine.whole {
                body.whole()
            } else if mine.fold {
                body.folded()
            } else {
                &body.html
            };

            if wants_images && !ahead {
                self.ensure_pictures(&id, source_bytes);
            }
            self.tick += 1;
            if let Some(p) = self.pictures.get_mut(&id).filter(|_| wants_images) {
                p.used = self.tick;
            }

            // Fast skip for already-asked read-ahead entries BEFORE probing disk cache so we
            // never re-run html5ever + filesystem stat on the UI thread every frame.
            if ahead
                && self.entries.get(&id).is_some_and(|e| e.asked.as_ref().is_some_and(|(l, _)| *l == mine))
            {
                continue;
            }
            // Build the remote-image state for this prepare job:
            // - Prefetched / warm cache: all URLs already on disk -> allow disk cache on Frame 1
            //   with images_pending = false (zero network wait, zero placeholder frame).
            // - Cold open: downloads kicked off immediately in parallel -> images_pending = true
            //   keeps still-loading <img> boxes reserved at their exact size (zero layout shift).
            // - Ahead read-ahead: never triggers network; uses disk cache only when already cached.
            let (images, images_pending, allow_disk, refused_keys, image_dimensions, target_imgs) = if !wants_images {
                #[cfg(not(target_arch = "wasm32"))]
                let dims = self.dims_for_entry(&id);
                #[cfg(target_arch = "wasm32")]
                let dims = None;
                (None, false, false, Arc::new(HashSet::new()), dims, None)
            } else if ahead {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let (cached_n, missing_n, refused, dims) = self.probe_disk_cache(&id, source_bytes);
                    // Match the exact target_imgs that interactive open will compute on Frame 1:
                    // - missing_n == 0 (including 0 remote images): Some((cached_n, false)), zero re-prepare on open.
                    // - missing_n > 0: Some((cached_n, true)) with cached disk images + reserved boxes, matching
                    //   interactive open's initial loading state so clicking opens in 0 ms with zero re-prepare.
                    if missing_n == 0 {
                        (Some(Arc::new(HashMap::new())), false, cached_n > 0, refused, None, Some((cached_n, false)))
                    } else {
                        (Some(Arc::new(HashMap::new())), true, true, refused, dims, Some((cached_n, true)))
                    }
                }
                #[cfg(target_arch = "wasm32")]
                {
                    (None, false, false, Arc::new(HashSet::new()), None, None)
                }
            } else if let Some(p) = self.pictures.get(&id) {
                let arrived = p.arrived_count();
                let pending = p.loading;
                #[cfg(not(target_arch = "wasm32"))]
                let dims = if pending {
                    let urls: Vec<String> = p.asked_urls.iter().cloned().collect();
                    let map = self.disk_cache.dims_for(&urls);
                    (!map.is_empty()).then(|| Arc::new(map))
                } else {
                    None
                };
                #[cfg(target_arch = "wasm32")]
                let dims = None;
                let has_any_or_loading = arrived > 0 || pending || !p.failed.is_empty() || p.asked == 0;
                if has_any_or_loading {
                    (Some(p.got.clone()), pending, true, p.refused.clone(), dims, Some((arrived, pending)))
                } else {
                    (None, false, false, p.refused.clone(), dims, None)
                }
            } else {
                (None, false, false, Arc::new(HashSet::new()), None, None)
            };

            let look = &mine;
            let target = (look.clone(), target_imgs);
            let entry = self.entries.entry(id.clone()).or_insert_with(|| Entry { ready: None, made: None, asked: None, asked_ahead: false, serial: 0, blocked: Vec::new(), refused: Vec::new(), pictures: 0, bytes: 0 });
            // Its view panicked once (the engine, or painting and laying it out): it stays as its
            // text this run, not laid out again to panic again (an evicted entry comes back as text).
            if self.panicked.contains(&id) {
                entry.ready = Some(Ready::Text);
                entry.asked = Some(target.clone());
                entry.asked_ahead = false;
                entry.made = Some(target);
                continue;
            }
            // If an interactive open needs a document whose preparation is still queued on the
            // background read-ahead worker (jobs_bg), preempt it onto jobs_ui immediately so it
            // never waits behind other queued read-ahead documents.
            let promote_from_bg = !ahead && entry.asked_ahead && entry.asked != entry.made;
            // Prepared ahead without images: as good as asked for until the person shows them.
            if !promote_from_bg && (entry.asked.as_ref() == Some(&target) || (ahead && entry.asked.as_ref().is_some_and(|(l, _)| *l == target.0))) {
                continue;
            }
            // Live resize (width/scale-only change on an already-prepared view): relayout in
            // place on the worker without re-parsing HTML or replacing the view, keeping the
            // last painted tiles visible until freshly painted tiles land atomically.
            if !ahead
                && let Some(Ready::Html(v)) = &mut entry.ready
                && !v.released()
                && let Some((made_look, made_imgs)) = &entry.made
                && *made_imgs == target.1
                && made_look.dark == look.dark
                && made_look.style == look.style
                && made_look.whole == look.whole
                && made_look.fold == look.fold
            {
                v.sync_geometry(look.width, look.scale);
                entry.asked = Some(target.clone());
                entry.asked_ahead = false;
                entry.made = Some(target);
                continue;
            }
            // Only more pictures: wait for the preparation already on its way, then ask with all
            // that have arrived by then (a page of pictures isn't laid out once per picture).
            let in_flight = entry.asked != entry.made;
            let same_look = entry.asked.as_ref().is_some_and(|(l, _)| *l == target.0);
            if !promote_from_bg && in_flight && same_look {
                continue;
            }
            self.serial += 1;
            entry.serial = self.serial;
            entry.asked = Some(target.clone());
            entry.asked_ahead = ahead;
            if let Ok(mut w) = self.wanted.lock() {
                w.insert(id.clone(), entry.serial);
            }
            let room = if design.is_none() && !self.designs.contains_key(&id) { Some([width_for(Some(0.0)), width_for(Some(1.0e6))]) } else { None };
            if std::env::var_os("INBOX_HTML_DEBUG_BUDGET").is_some() {
                eprintln!("inbox: html budget: asked {} serial {} ahead {ahead}", &id[id.len().saturating_sub(6)..], entry.serial);
            }
            let screen = if !ahead && self.lone.contains(&id) { Some(inbox_html::INITIAL_TILE_HEIGHT_PT) } else { self.screen };
            let job = Job {
                id: id.clone(),
                serial: entry.serial,
                #[cfg(target_arch = "wasm32")]
                ahead,
                html: body.clone(),
                look: look.clone(),
                images,
                #[cfg(not(target_arch = "wasm32"))]
                disk_cache: allow_disk.then(|| self.disk_cache.clone()),
                refused_keys,
                image_dimensions,
                fixture: self.fixture,
                images_tag: target_imgs,
                images_pending,
                room,
                screen,
                keep_light: look.dark.then(|| self.papers.get(&id).copied()).flatten(),
            };
            #[cfg(not(target_arch = "wasm32"))]
            let _sent = if ahead { self.jobs_bg.send(job) } else { self.jobs.send(job) };
            #[cfg(target_arch = "wasm32")]
            let _sent = self.jobs.send(job);
            #[cfg(target_arch = "wasm32")]
            let _ = allow_disk;
            #[cfg(target_arch = "wasm32")]
            web::asked();
        }
        // What was shown lately stays (going back is instant); its tiles go.
        for id in &current {
            self.recent.retain(|r| r != id);
            self.recent.push_front(id.clone());
        }
        self.recent.truncate(recent_limit());
        // Within the count, the bytes: the newest shown first, until the cap (the open
        // conversation and the ones ahead are kept apart from it).
        let mut bytes = 0usize;
        let mut kept = 0usize;
        for id in &self.recent {
            if keep.contains(id) {
                kept += 1;
                continue;
            }
            // Each document's own size (PreparedHtml::approx_bytes) and its trimmed first-screen tiles.
            bytes += match self.entries.get(id).and_then(|e| e.ready.as_ref()) {
                Some(Ready::Html(v)) => self.entries.get(id).map_or(0, |e| e.bytes) + v.cached_tile_bytes().min(12 * 1024 * 1024),
                _ => 0,
            };
            if bytes > RECENT_BYTES {
                break;
            }
            kept += 1;
        }
        self.recent.truncate(kept);
        self.shown_ids = page
            .map(|p| p.messages.iter().map(|m| m.header.id.clone()).filter(|id| current.contains(id)).collect())
            .unwrap_or_default();
        let recent: HashSet<&String> = self.recent.iter().collect();
        let before = self.entries.len();
        // Hold only the open conversation's own messages across partial page loads (never stale
        // ahead jobs from a previous conversation, so a newly-clicked email preempts them immediately).
        let held: HashSet<String> = keep.union(&self.held).cloned().collect();
        self.held = current.clone();
        let keep = held;
        self.entries.retain(|id, _| keep.contains(id) || recent.contains(id) || husks.contains(id));
        // Keep painted first screens for ahead documents (up to AHEAD_TILE_BYTES) AND Tile 0 for
        // recently viewed documents (up to RECENT_TILE_BYTES) so going Back and re-opening a
        // conversation paints immediately on Frame 1 with zero blank tile flash.
        let mut ahead_bytes = 0usize;
        let mut ahead_kept: HashSet<String> = HashSet::new();
        for (id, _, _) in mail.html_ahead() {
            if current.contains(&id) {
                continue;
            }
            if let Some(Ready::Html(v)) = self.entries.get(&id).and_then(|e| e.ready.as_ref()) {
                ahead_bytes += v.cached_tile_bytes();
                if ahead_bytes <= AHEAD_TILE_BYTES {
                    ahead_kept.insert(id);
                }
            }
        }
        let mut recent_bytes = 0usize;
        let mut recent_tile0: HashSet<String> = HashSet::new();
        for id in &self.recent {
            if current.contains(id) || ahead_kept.contains(id) {
                continue;
            }
            if let Some(Ready::Html(v)) = self.entries.get_mut(id).and_then(|e| e.ready.as_mut())
                && v.cached_tile_count() > 0
            {
                // Keep the full first screen (2 tiles = 1,024 pt) while within RECENT_TILE_BYTES so
                // re-opening a recently viewed email never blanks the bottom half of the viewport.
                v.keep_first_tiles(2);
                if recent_bytes + v.cached_tile_bytes() > RECENT_TILE_BYTES {
                    v.keep_first_tile();
                }
                recent_bytes += v.cached_tile_bytes();
                if recent_bytes <= RECENT_TILE_BYTES {
                    recent_tile0.insert(id.clone());
                }
            }
        }
        for (id, e) in self.entries.iter_mut() {
            if !current.contains(id)
                && !ahead_kept.contains(id)
                && !recent_tile0.contains(id)
                && let Some(Ready::Html(v)) = &mut e.ready
                && v.cached_tile_count() > 0
            {
                v.release_tiles();
            }
        }
        // The open conversation's documents keep their tiles where the reader is. One not drawn
        // for a second (and not just arrived) lets them go, as they paint again ahead of the
        // reader coming near; the two nearest where the reader is keep their first tile, so
        // stepping onto one shows its top at once. Until then, a wake a second on does it.
        let idle = Instant::now().checked_sub(Duration::from_secs(1));
        let screen = self.screen.unwrap_or(1200.0);
        let mut busy = false;
        for id in &current {
            if let (Some(t), Some(Ready::Html(v))) = (idle, self.entries.get_mut(id).and_then(|e| e.ready.as_mut())) {
                // Keep all visible tiles for any message currently intersecting the viewport: when
                // the window sits still at rest, Rune draws no frames so `v.drawn` ages past 1 s,
                // and calling `keep_first_tile` on a visible message deleted Tile 1+ (below 512 pt)
                // and caused a repeating 1.2 s blank flash + async repaint flicker loop.
                let on_screen = v
                    .window_span()
                    .map_or_else(|| self.near.iter().any(|n| n == id), |(y, h)| y < screen && y + h > 0.0);
                if on_screen {
                    v.drop_far_tiles();
                    continue;
                }
                let near = self.near.iter().any(|n| n == id);
                if v.cached_tile_count() > usize::from(near) {
                    if v.idle_since(t) {
                        if near {
                            v.keep_first_tile();
                        } else {
                            v.release_tiles();
                        }
                    } else {
                        busy = true;
                    }
                }
            }
        }
        if busy && !self.trim_wake.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let (flag, wake) = (self.trim_wake.clone(), self.wake.clone());
            let trim = move || {
                flag.store(false, std::sync::atomic::Ordering::Relaxed);
                wake();
            };
            #[cfg(not(target_arch = "wasm32"))]
            let _spawned = std::thread::Builder::new().name("html-trim".into()).spawn(move || {
                std::thread::sleep(Duration::from_millis(1200));
                trim();
            });
            #[cfg(target_arch = "wasm32")]
            let _timer = rune::task::spawn_after("html-trim", Duration::from_millis(1200), trim);
        }
        // A preparation asked for a message no longer wanted is skipped by the worker: it's asked
        // again if the message is wanted again.
        for (id, e) in self.entries.iter_mut() {
            if !keep.contains(id) && e.asked != e.made {
                e.asked = e.made.clone();
            }
        }
        if let Ok(mut w) = self.wanted.lock() {
            w.retain(|id, _| keep.contains(id));
        }
        if self.entries.len() != before {
            self.revision += 1;
        }
    }

    /// Extract remote image URLs and tracker keys once per `(id, source_bytes.len())`.
    #[cfg(not(target_arch = "wasm32"))]
    fn cached_remote_urls(&mut self, id: &str, source_bytes: &[u8]) -> (Vec<String>, Arc<HashSet<String>>) {
        let len = source_bytes.len();
        if let Some((cached_len, urls, refused)) = self.probed_urls.get(id)
            && *cached_len == len
        {
            return (urls.clone(), refused.clone());
        }
        let html = String::from_utf8_lossy(source_bytes);
        let extracted = crate::mail::trackers::extract_remote_images(&html);
        let refused_set: Arc<HashSet<String>> = Arc::new(
            extracted
                .tracker_urls
                .iter()
                .filter_map(|u| inbox_html::url_key(u))
                .collect(),
        );
        if self.probed_urls.len() >= 512 {
            self.probed_urls.clear();
        }
        self.probed_urls.insert(id.to_owned(), (len, extracted.urls.clone(), refused_set.clone()));
        (extracted.urls, refused_set)
    }

    /// Ensure message `id`'s remote image URLs are checked against the shared on-disk cache and
    /// any uncached URLs are dispatched immediately to the persistent pooled fetcher (without
    /// waiting for Frame 1's Blitz layout to finish).
    fn ensure_pictures(&mut self, id: &str, source_bytes: &[u8]) {
        let is_first = !self.pictures.contains_key(id);
        let (mut urls, mut refused_keys): (Vec<String>, HashSet<String>) = if is_first {
            #[cfg(not(target_arch = "wasm32"))]
            {
                let (u, r) = self.cached_remote_urls(id, source_bytes);
                (u, (*r).clone())
            }
            #[cfg(target_arch = "wasm32")]
            {
                let html = String::from_utf8_lossy(source_bytes);
                let extracted = crate::mail::trackers::extract_remote_images(&html);
                let refused_set: HashSet<String> = extracted
                    .tracker_urls
                    .iter()
                    .filter_map(|u| inbox_html::url_key(u))
                    .collect();
                (extracted.urls, refused_set)
            }
        } else {
            (Vec::new(), HashSet::new())
        };
        if let Some(e) = self.entries.get(id) {
            for k in &e.refused {
                refused_keys.insert(k.clone());
            }
            for u in &e.blocked {
                if !urls.contains(u) {
                    urls.push(u.clone());
                }
            }
        }
        let existing_refused = self.pictures.get(id).map(|p| p.refused.clone());
        if let Some(prev) = existing_refused {
            refused_keys.extend(prev.iter().cloned());
        }
        let mut new_urls: Vec<String> = Vec::new();
        {
            let already = self.pictures.get(id);
            let mut seen: HashSet<String> = already.map(|p| p.asked_urls.clone()).unwrap_or_default();
            for u in urls {
                if seen.len() >= MAX_URLS {
                    break;
                }
                if allowed(&u, self.fixture) && !refused(&u, &refused_keys) && seen.insert(u.clone()) {
                    new_urls.push(u);
                }
            }
        }
        if !is_first && new_urls.is_empty() {
            return;
        }
        let refused_arc = Arc::new(refused_keys);
        let p = self.pictures.entry(id.to_owned()).or_insert_with(|| Pictures {
            used: self.tick,
            ..Pictures::default()
        });
        p.refused = refused_arc.clone();

        let mut missing = Vec::new();
        for u in new_urls {
            p.asked_urls.insert(u.clone());
            p.asked += 1;
            #[cfg(not(target_arch = "wasm32"))]
            if self.disk_cache.contains(&u) {
                p.cached.insert(u);
                continue;
            }
            missing.push(u);
        }

        if missing.is_empty() {
            return;
        }
        p.in_flight += 1;
        p.loading = true;

        #[cfg(target_arch = "wasm32")]
        {
            let (tx, wake) = (self.fetched_tx.clone(), self.wake.clone());
            web::fetch(id.to_owned(), missing, (*refused_arc).clone(), tx, wake);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _sent = self.pool.send(FetchJob {
                id: id.to_owned(),
                urls: missing,
                blocked: refused_arc,
            });
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn probe_disk_cache(&mut self, id: &str, source_bytes: &[u8]) -> DiskProbe {
        let (urls, refused_set) = self.cached_remote_urls(id, source_bytes);
        let mut cached = 0usize;
        let mut missing = 0usize;
        let mut asked_urls: Vec<String> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for u in &urls {
            if seen.len() >= MAX_URLS {
                break;
            }
            if !allowed(u, self.fixture) || refused(u, &refused_set) || !seen.insert(u.as_str()) {
                continue;
            }
            asked_urls.push(u.clone());
            if self.disk_cache.contains(u) {
                cached += 1;
            } else {
                missing += 1;
            }
        }
        let dims = if missing > 0 {
            let map = self.disk_cache.dims_for(&asked_urls);
            (!map.is_empty()).then(|| Arc::new(map))
        } else {
            None
        };
        (cached, missing, refused_set, dims)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn dims_for_entry(&self, id: &str) -> Option<Arc<HashMap<String, (u32, u32)>>> {
        let e = self.entries.get(id)?;
        if e.blocked.is_empty() {
            return None;
        }
        let map = self.disk_cache.dims_for(&e.blocked);
        (!map.is_empty()).then(|| Arc::new(map))
    }

    /// Keeps the session's downloaded pictures under `PICTURES_KEPT`, the least recently wanted
    /// going first (a message whose pictures went shows its placeholders until asked again).
    fn keep_pictures(&mut self) {
        let mut total: usize = self.pictures.values().map(|p| p.bytes).sum();
        while total > PICTURES_KEPT {
            let Some(oldest) = self.pictures.iter().filter(|(_, p)| !p.loading).min_by_key(|(_, p)| p.used).map(|(k, _)| k.clone()) else { break };
            if let Some(p) = self.pictures.remove(&oldest) {
                total -= p.bytes;
            }
        }
    }
}

/// How many `<img>` elements in a message's HTML load from the web (http or https): the
/// pictures a print leaves out when they weren't shown.
fn remote_pictures(html: &[u8]) -> usize {
    let s = String::from_utf8_lossy(html).to_ascii_lowercase();
    let b = s.as_bytes();
    let mut n = 0;
    let mut at = 0;
    while let Some(rel) = s[at..].find("<img") {
        let start = at + rel;
        let end = s[start..].find('>').map_or(s.len(), |e| start + e);
        // Its own src attribute (not data-src), spaces allowed around "=", quoted or not; a
        // web address or one that starts "//".
        let mut i = start + 4;
        let mut remote = false;
        while let Some(r) = s[i..end].find("src") {
            let p = i + r;
            i = p + 3;
            if !b[p - 1].is_ascii_whitespace() {
                continue;
            }
            let rest = s[i..end].trim_start();
            if let Some(v) = rest.strip_prefix('=') {
                let v = v.trim_start().trim_start_matches(['"', '\'']);
                remote = v.starts_with("http:") || v.starts_with("https:") || v.starts_with("//");
                break;
            }
        }
        n += usize::from(remote);
        at = end.max(start + 4);
    }
    n
}

/// The tag a message's link pieces are keyed with: `m<hash of its id>-`.
fn focus_tag(id: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut h);
    format!("m{:x}-", h.finish())
}

fn install(entry: &mut Entry, id: &str, result: Result<PreparedHtml, PrepareError>, made: (Look, Option<(usize, bool)>), more: bool, wake: &Arc<dyn Fn() + Send + Sync>) {
    if std::env::var_os("INBOX_METRICS").is_some() {
        match &result {
            Ok(doc) if doc.fallback_verdict().should_fallback => eprintln!("inbox: html shows the text instead: {:?}", doc.fallback_verdict()),
            Err(e) => eprintln!("inbox: html couldn't be prepared: {e}"),
            Ok(doc) => {
                let s = doc.stats();
                eprintln!("inbox: html prepared preprocess {:.1} parse {:.1} layout {:.1} detect {:.1} first tile {:.1} ms at {} pt", s.preprocess_ms, s.parse_ms, s.resolve_ms, s.detect_ms, s.first_tile_paint_ms, made.0.width);
            }
        }
    }
    // INBOX_HTML_DEBUG_DARK: each message's dark-mode verdict and why it went to light paper.
    if std::env::var_os("INBOX_HTML_DEBUG_DARK").is_some()
        && let Ok(doc) = &result
        && let Some(v) = doc.dark_verdict()
    {
        eprintln!("inbox: dark-mode check {}: {v}", &id[id.len().saturating_sub(8)..]);
    }
    entry.ready = Some(match result {
        Ok(doc) if !doc.fallback_verdict().should_fallback => {
            // What Show downloads: the pictures the placeholders and backgrounds promised, never
            // a style sheet, a font or an address on the person's own network.
            entry.blocked = doc.picture_urls();
            entry.refused = doc.picture_trackers().to_vec();
            entry.pictures = doc.blocked_pictures();
            let mut view = HtmlViewState::new(doc);
            if more && let Some(Ready::Html(prev)) = &entry.ready {
                view.inherit_fade(prev);
            }
            // Its link pieces keyed by message, for the keyboard focus (`link_for_focus`): every
            // view is made with its tag.
            view.set_key_tag(focus_tag(id));
            // A resize lays it out again without the interface thread waiting (round 7, item 6).
            view.set_wake(wake.clone());
            Ready::Html(Box::new(view))
        }
        _ => Ready::Text,
    });
    entry.made = Some(made);
}

/// The type and colours sender HTML is set in where it sets none: the reader's body type `body`
/// and the look's ink, links in the accent, on the page.
pub fn base_style(look: crate::theme::Look, body: rune::TextStyle) -> BaseStyle {
    thread_local! {
        static CACHE: std::cell::RefCell<[BaseStyleSlot; 2]> =
            const { std::cell::RefCell::new([(None, None), (None, None)]) };
    }
    let slot = usize::from(look.dark);
    let key = (look, body.size.to_bits(), body.line_height.to_bits(), body.family);
    if let Some(hit) = CACHE.with_borrow(|c| (c[slot].0.as_ref() == Some(&key)).then(|| c[slot].1.clone()).flatten()) {
        return hit;
    }
    let i = crate::theme::palette(look);
    let rgba = |c: rune::Color| {
        let p = c.premul_srgb(1.0);
        [(p[0] * 255.0).round() as u8, (p[1] * 255.0).round() as u8, (p[2] * 255.0).round() as u8, 255]
    };
    let size = body.size;
    let line = if body.line_height > 0.0 { body.line_height } else { size * 1.25 };
    // The reader's face: a family it names first, then the system's.
    let system = "-apple-system, BlinkMacSystemFont, 'Segoe UI', Inter, sans-serif";
    let font_family = match body.family {
        rune::Family::Named(name) => format!("{name}, {system}"),
        rune::Family::Mono | rune::Family::SystemMono => "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace".to_owned(),
        _ => system.to_owned(),
    };
    let over = |top: rune::Color, under: rune::Color| {
        let t = top.premul_srgb(1.0);
        let u = under.premul_srgb(1.0);
        let inv = 1.0 - t[3];
        [
            ((t[0] + u[0] * inv).clamp(0.0, 1.0) * 255.0).round() as u8,
            ((t[1] + u[1] * inv).clamp(0.0, 1.0) * 255.0).round() as u8,
            ((t[2] + u[2] * inv).clamp(0.0, 1.0) * 255.0).round() as u8,
            255,
        ]
    };
    let style = BaseStyle {
        font_family,
        font_size_pt: size,
        line_height: (line / size * 100.0).round() / 100.0,
        text_color: rgba(i.body),
        link_color: rgba(i.accent),
        // In dark mode, adapted HTML sits on message cards (`card_ink` over `page`) rather than
        // directly on `page`, so contrast checks and adapted light surfaces target the card tone.
        page_bg: if look.dark { over(crate::parts::thread::card_ink(true), i.page) } else { rgba(i.page) },
        light_paper_bg: rgba(crate::theme::palette(crate::theme::Look { dark: false, ..look }).page),
        // The accent as a tint over the text, as the app's own selection is.
        selection_color: { let [r, g, b, _] = rgba(i.accent); [r, g, b, if look.dark { 0x5c } else { 0x4c }] },
        machine: false,
        // Find's marks as the reader draws them in plain text: one design (thread::find_ink).
        find_ink: {
            let (quiet, strong, ring) = crate::parts::thread::find_ink(&crate::theme::kit(look));
            [quiet, strong, ring].map(|c| {
                let h = c.hex();
                let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0);
                [b(1), b(3), b(5), b(7)]
            })
        },
    };
    CACHE.with_borrow_mut(|c| c[slot] = (Some(key), Some(style.clone())));
    style
}

fn options(look: &Look, images: Option<Arc<HashMap<String, Arc<Vec<u8>>>>>) -> PrepareOptions {
    let allow_remote = images.is_some();
    options_with_cache(
        look,
        allow_remote,
        images,
        #[cfg(not(target_arch = "wasm32"))]
        None,
        Arc::new(HashSet::new()),
        false,
    )
}

fn options_with_cache(
    look: &Look,
    allow_remote: bool,
    images: Option<Arc<HashMap<String, Arc<Vec<u8>>>>>,
    #[cfg(not(target_arch = "wasm32"))] disk_cache: Option<inbox_engine::image_cache::ImageDiskCache>,
    refused_keys: Arc<HashSet<String>>,
    fixture: bool,
) -> PrepareOptions {
    PrepareOptions {
        width_pt: look.width,
        scale: look.scale,
        dark: look.dark,
        // A picture the tracker rules name is never downloaded, images shown or not (mail/trackers.rs).
        picture_verdict: Some(Arc::new(crate::mail::trackers::verdict)),
        // In dark mode every message sits on the dark page, its light colours adapted, unless
        // the dark-mode check finds it doesn't read well there: then it's shown as light mode
        // shows it, on paper (docs/html.md, section 6).
        dark_mode: DarkModePolicy::AdaptOrLight,
        light_style: look.light.clone(),
        base_style: look.style.clone(),
        remote_content: if allow_remote {
            RemoteContentPolicy::Allowed(Arc::new(Fetched {
                mem: images.unwrap_or_else(|| Arc::new(HashMap::new())),
                #[cfg(not(target_arch = "wasm32"))]
                disk: disk_cache,
                refused: refused_keys,
                fixture,
            }))
        } else {
            RemoteContentPolicy::Blocked
        },
        follow_theme_ink: true,
        // White mail sits on the page in both appearances (dark mode adapts its ink), so a
        // message is laid out the same way in each.
        white_as_page: true,
        // Replies and notifications line up with the header and keep the reader's paragraph gap.
        align_simple: true,
        // Paint `AppPage` tiles on a transparent canvas so adapted HTML blends seamlessly onto
        // message cards (`card_ink`, lifted unread cards, and tinted own-message cards).
        transparent_page: true,
        ..PrepareOptions::default()
    }
}

/// Serves verified image bytes from memory or the shared profile disk cache on the HTML worker
/// thread, refusing trackers and making zero network requests.
struct Fetched {
    mem: Arc<HashMap<String, Arc<Vec<u8>>>>,
    #[cfg(not(target_arch = "wasm32"))]
    disk: Option<inbox_engine::image_cache::ImageDiskCache>,
    refused: Arc<HashSet<String>>,
    fixture: bool,
}

impl RemoteFetcher for Fetched {
    fn fetch(&self, url: &str) -> Option<FetchedAsset> {
        if !url.starts_with("https://") || refused(url, &self.refused) {
            return None;
        }
        if let Some(b) = self.mem.get(url) {
            return Some(FetchedAsset { bytes: (**b).clone() });
        }
        #[cfg(not(target_arch = "wasm32"))]
        if allowed(url, self.fixture)
            && let Some(disk) = &self.disk
            && let Some(bytes) = disk.get(url)
        {
            return Some(FetchedAsset { bytes });
        }
        None
    }
    fn has(&self, url: &str) -> bool {
        if !url.starts_with("https://") || refused(url, &self.refused) {
            return false;
        }
        if self.mem.contains_key(url) {
            return true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if allowed(url, self.fixture)
            && let Some(disk) = &self.disk
            && disk.contains(url)
        {
            return true;
        }
        false
    }
}

/// At most this many images per message, each at most `MAX_IMAGE`, all of them at most
/// `MAX_TOTAL`.
const MAX_URLS: usize = 64;
const MAX_IMAGE: usize = 5 * 1024 * 1024;
const MAX_TOTAL: usize = 24 * 1024 * 1024;
/// Downloads at once.
const AT_ONCE: usize = 6;
/// The longest one message's downloads take together; what hasn't arrived by then keeps its
/// placeholder.
const ALL_WITHIN: Duration = Duration::from_secs(20);

/// One-shot batch download helper used by `html::batch` (`--html-batch --images`).
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::type_complexity, reason = "matches batch.rs progress callback signature")]
fn fetch(urls: &[String], blocked: &HashSet<String>, fixture: bool, ca: Option<&std::path::Path>, report: &dyn Fn(Vec<(String, Option<Vec<u8>>)>)) -> HashMap<String, Vec<u8>> {
    let mut out = HashMap::new();
    let urls: Vec<String> = urls
        .iter()
        .filter(|u| allowed(u, fixture) && !refused(u, blocked))
        .take(MAX_URLS)
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if urls.is_empty() {
        return out;
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        return out;
    };
    let Some(client) = pool_client(fixture, ca) else {
        return out;
    };
    let blocked = Arc::new(blocked.clone());
    let mut total = 0usize;
    rt.block_on(async {
        let mut set = tokio::task::JoinSet::new();
        let mut queue = urls.into_iter();
        let spawn = |set: &mut tokio::task::JoinSet<_>, url: String| {
            let client = client.clone();
            let blocked = blocked.clone();
            set.spawn(async move {
                let bytes = download_checked(&client, &url, &blocked, fixture).await;
                (url, bytes)
            });
        };
        for url in queue.by_ref().take(AT_ONCE) {
            spawn(&mut set, url);
        }
        while let Some(done) = set.join_next().await {
            if let Some(url) = queue.next() {
                spawn(&mut set, url);
            }
            if let Ok((url, bytes)) = done {
                let kept = bytes.filter(|b| total + b.len() <= MAX_TOTAL);
                if let Some(b) = &kept {
                    total += b.len();
                    out.insert(url.clone(), b.clone());
                }
                report(vec![(url, kept)]);
            }
        }
    });
    out
}

/// Spawns one persistent background thread + Tokio runtime + lazily-built pooled HTTP/2 client
/// shared across every message open in this session, eliminating per-message thread, runtime,
/// platform TLS verifier, DNS, and TCP/TLS handshake startup latency.
#[cfg(not(target_arch = "wasm32"))]
fn spawn_image_pool(
    disk_cache: inbox_engine::image_cache::ImageDiskCache,
    fixture: bool,
    ca: Option<PathBuf>,
    tx: mpsc::Sender<(String, Arrival)>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> mpsc::Sender<FetchJob> {
    let (job_tx, job_rx) = mpsc::channel::<FetchJob>();
    let _spawned = std::thread::Builder::new().name("html-images-pool".into()).spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return;
        };
        let (async_tx, mut async_rx) = tokio::sync::mpsc::unbounded_channel::<FetchJob>();
        // Bridge std::sync::mpsc -> tokio unbounded channel so jobs arrive with zero polling.
        let _bridge = std::thread::Builder::new().name("html-images-bridge".into()).spawn(move || {
            while let Ok(job) = job_rx.recv() {
                if async_tx.send(job).is_err() {
                    break;
                }
            }
        });
        rt.block_on(async move {
            let mut pooled_client: Option<reqwest::Client> = None;
            let mut client_failed = false;
            while let Some(job) = async_rx.recv().await {
                if pooled_client.is_none() && !client_failed {
                    match pool_client(fixture, ca.as_deref()) {
                        Some(c) => pooled_client = Some(c),
                        None => client_failed = true,
                    }
                }
                let Some(client) = pooled_client.clone() else {
                    let failed = job.urls.into_iter().map(|u| (u, None)).collect();
                    let _s1 = tx.send((job.id.clone(), Arrival::Some(failed)));
                    let _s2 = tx.send((job.id, Arrival::Done));
                    wake();
                    continue;
                };
                let cache = disk_cache.clone();
                let tx = tx.clone();
                let wake = wake.clone();
                tokio::spawn(async move {
                    fetch_into_pool(client, cache, job, fixture, tx, wake).await;
                });
            }
        });
    });
    job_tx
}

#[cfg(not(target_arch = "wasm32"))]
async fn fetch_into_pool(
    client: reqwest::Client,
    disk_cache: inbox_engine::image_cache::ImageDiskCache,
    job: FetchJob,
    fixture: bool,
    tx: mpsc::Sender<(String, Arrival)>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let id = job.id;
    let blocked = job.blocked;
    let urls: Vec<String> = job
        .urls
        .into_iter()
        .filter(|u| allowed(u, fixture) && !refused(u, &blocked))
        .take(MAX_URLS)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if urls.is_empty() {
        if tx.send((id, Arrival::Done)).is_ok() {
            wake();
        }
        return;
    }
    let report = |batch: Vec<(String, Option<Vec<u8>>)>| {
        if !batch.is_empty() && tx.send((id.clone(), Arrival::Some(batch))).is_ok() {
            wake();
        }
    };
    let deadline = Instant::now() + ALL_WITHIN;
    let mut total = 0usize;
    let mut left: HashSet<String> = urls.iter().cloned().collect();
    let mut queue = urls.into_iter();
    let mut set = tokio::task::JoinSet::new();
    let spawn = |set: &mut tokio::task::JoinSet<_>, url: String| {
        let client = client.clone();
        let cache = disk_cache.clone();
        let blocked = blocked.clone();
        set.spawn(async move {
            // Check disk cache first (prefetcher may have landed it milliseconds ago).
            let cache_read = cache.clone();
            let u_read = url.clone();
            if let Ok(Some(bytes)) = tokio::task::spawn_blocking(move || cache_read.get(&u_read)).await {
                return (url, Some(bytes));
            }
            let bytes = download_checked(&client, &url, &blocked, fixture).await;
            if let Some(ref b) = bytes {
                let dims = inbox_html::image_size(b);
                let cache_write = cache.clone();
                let u_write = url.clone();
                let b_copy = b.clone();
                let _stored = tokio::task::spawn_blocking(move || cache_write.put(&u_write, &b_copy, dims)).await;
            }
            (url, bytes)
        });
    };
    for url in queue.by_ref().take(AT_ONCE) {
        spawn(&mut set, url);
    }
    let mut pending: Vec<(String, Option<Vec<u8>>)> = Vec::new();
    let mut first_arrived_at: Option<Instant> = None;
    let mut reported_once = false;
    let mut last_report = Instant::now();
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let next_flush = if !reported_once {
            first_arrived_at.map_or(deadline, |t| t + FIRST_REPORT_COALESCE)
        } else if !pending.is_empty() {
            last_report + REPORT_EVERY
        } else {
            deadline
        };
        let wait = next_flush.max(now).min(deadline) - now;
        match tokio::time::timeout(wait, set.join_next()).await {
            Ok(None) => break,
            Ok(Some(done)) => {
                if let Some(url) = queue.next() {
                    spawn(&mut set, url);
                }
                if let Ok((url, bytes)) = done {
                    left.remove(&url);
                    let kept = bytes.filter(|b| total + b.len() <= MAX_TOTAL);
                    if let Some(b) = &kept {
                        total += b.len();
                    }
                    if first_arrived_at.is_none() {
                        first_arrived_at = Some(Instant::now());
                    }
                    pending.push((url, kept));
                }
            }
            Err(_elapsed) => {}
        }
        let now = Instant::now();
        let should_flush = !pending.is_empty()
            && ((!reported_once && first_arrived_at.is_some_and(|t| now >= t + FIRST_REPORT_COALESCE))
                || (reported_once && now >= last_report + REPORT_EVERY));
        if should_flush {
            report(std::mem::take(&mut pending));
            reported_once = true;
            last_report = Instant::now();
        }
    }
    report(pending);
    if !left.is_empty() {
        report(left.into_iter().map(|u| (u, None)).collect());
    }
    if tx.send((id, Arrival::Done)).is_ok() {
        wake();
    }
}

fn allowed(url: &str, fixture: bool) -> bool {
    if !fixture {
        return inbox_html::fetch_allowed(url);
    }
    // A test naming its picture host (debug builds) is held to that host and port, redirects
    // included: any loopback port let a redirect reach another server (round 8's attacker).
    // (The check itself is compiled in debug builds only, so no shipped binary names the variable:
    // Mac round 15's release check looks for it with strings.)
    #[cfg(debug_assertions)]
    if inbox_api::lab_var_os!("INBOX_TEST_PICTURE_HOST").is_some() {
        return inbox_html::test_picture_host(url);
    }
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

/// Whether a message's download must leave `url` alone: an address that doesn't parse, a known
/// tracker's, or one of the pictures the message's own pass found to be trackers (`blocked` is
/// their keys). The blocked set wins for the address, so a normal picture written as the same
/// address as a pixel isn't fetched either.
fn refused(url: &str, blocked: &HashSet<String>) -> bool {
    inbox_html::url_key(url).is_none_or(|key| crate::mail::trackers::is_tracker(&key) || blocked.contains(&key))
}

#[cfg(not(target_arch = "wasm32"))]
async fn download_checked(client: &reqwest::Client, start_url: &str, blocked: &HashSet<String>, fixture: bool) -> Option<Vec<u8>> {
    let mut current = start_url.to_owned();
    for hop in 0..=3 {
        if !allowed(&current, fixture) || refused(&current, blocked) {
            return None;
        }
        let mut res = client.get(&current).send().await.ok()?;
        let status = res.status();
        if status.is_redirection() {
            if hop >= 3 {
                return None;
            }
            let loc = res.headers().get(reqwest::header::LOCATION)?.to_str().ok()?;
            let base = url::Url::parse(&current).ok()?;
            let next = base.join(loc.trim()).ok()?;
            if next.scheme() != "https" {
                return None;
            }
            current = next.to_string();
            continue;
        }
        if !status.is_success() || res.content_length().is_some_and(|n| n as usize > MAX_IMAGE) {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = res.chunk().await.ok()? {
            if bytes.len() + chunk.len() > MAX_IMAGE {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        // Refused here rather than by the renderer, so the picture keeps its placeholder.
        return (!bytes.is_empty() && inbox_engine::image_cache::is_picture(&bytes) && !inbox_html::image_too_large(&bytes)).then_some(bytes);
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn pool_client(fixture: bool, ca: Option<&std::path::Path>) -> Option<reqwest::Client> {
    use rustls::pki_types::{CertificateDer, pem::PemObject};
    use rustls_platform_verifier::BuilderVerifierExt;
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().ok()?;
    let mut tls = if fixture {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_file(ca?).ok()?).ok()?;
        builder.with_root_certificates(roots)
    } else {
        builder.with_platform_verifier().ok()?
    }
    .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let builder = reqwest::Client::builder();
    let builder = if fixture { builder } else { builder.dns_resolver(Arc::new(PublicOnly)) };
    builder
        .use_preconfigured_tls(tls)
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .no_proxy()
        .https_only(true)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(15))
        .user_agent("Mozilla/5.0")
        .build()
        .ok()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn client(fixture: bool, ca: Option<&std::path::Path>, blocked: Arc<HashSet<String>>) -> Option<reqwest::Client> {
    use rustls::pki_types::{CertificateDer, pem::PemObject};
    use rustls_platform_verifier::BuilderVerifierExt;
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().ok()?;
    let mut tls = if fixture {
        // Trust the test authority alone; never the system's roots for a fixture profile.
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_file(ca?).ok()?).ok()?;
        builder.with_root_certificates(roots)
    } else {
        builder.with_platform_verifier().ok()?
    }
    .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    // A redirect goes on only to where the first request could have gone, and never to a known
    // tracker or a picture this message's pass found to be one.
    let https_only = reqwest::redirect::Policy::custom(move |a| {
        if a.previous().len() >= 3 || a.url().scheme() != "https" || !allowed(a.url().as_str(), fixture) || refused(a.url().as_str(), &blocked) {
            a.stop()
        } else {
            a.follow()
        }
    });
    let builder = reqwest::Client::builder();
    // A name that resolves to the person's own network is refused (a fixture's loopback server
    // is the one exception, and only for a fixture profile).
    let builder = if fixture { builder } else { builder.dns_resolver(Arc::new(PublicOnly)) };
    builder
        .use_preconfigured_tls(tls)
        .redirect(https_only)
        .referer(false)
        .no_proxy()
        .https_only(true)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(15))
        .user_agent("Mozilla/5.0")
        .build()
        .ok()
}

/// Resolves names for picture downloads, refusing any that resolve to the person's own network
/// (`inbox_html::refused_address`): a message mustn't make the app probe it, however its addresses
/// are written.
#[cfg(not(target_arch = "wasm32"))]
struct PublicOnly;

#[cfg(not(target_arch = "wasm32"))]
impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let found = tokio::task::spawn_blocking(move || {
                use std::net::ToSocketAddrs;
                (host.as_str(), 443).to_socket_addrs().map(|a| a.collect::<Vec<_>>())
            })
            .await
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)??;
            if found.is_empty() || found.iter().any(|a| inbox_html::refused_address(a.ip())) {
                return Err("refused: the name resolves to a private or local address".into());
            }
            let addrs: reqwest::dns::Addrs = Box::new(found.into_iter());
            Ok(addrs)
        })
    }
}

#[cfg(test)]
mod ahead_tests {
    use super::*;

    const MB: usize = 1024 * 1024;

    fn taken(sizes: &[usize]) -> Vec<bool> {
        let mut room = Ahead { bytes: 0, any: false };
        sizes.iter().map(|s| room.takes(*s)).collect()
    }

    /// Ordinary mail is prepared ahead as ever; of very large messages the nearest alone, and small ones
    /// behind it as far as there's room.
    #[test]
    fn documents_ahead_stay_within_their_memory() {
        assert!(taken(&[15 * MB; 16]).iter().all(|t| *t));
        assert!(taken(&[2 * MB; 64]).iter().all(|t| *t));
        assert_eq!(taken(&[300 * MB, 300 * MB, MB]), [true, false, false]);
        assert_eq!(taken(&[150 * MB, 150 * MB, 100 * MB, 20 * MB]), [true, false, true, false]);
        assert_eq!(taken(&[usize::MAX, usize::MAX]), [true, false]);
    }
}
