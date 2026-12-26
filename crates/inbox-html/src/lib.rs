//! Pure-Rust HTML email renderer for Inbox built on Blitz (Stylo + Taffy + Parley + Vello CPU).
//!
//! - Zero JavaScript engine, zero HTTP stack, zero Rune/UI framework dependency, zero unsafe code.
//! - HtmlEngine owns a dedicated background thread holding the non-Send Blitz/Stylo documents.
//!   HtmlEngine::prepare can be called from any worker thread and returns a Send PreparedHtml with
//!   exact height, blocked-content facts, a post-layout fallback verdict, and a pre-painted first
//!   tile so the first UI frame needs zero rasterization.
//! - Very tall messages paint lazily in vertical RGBA tiles (PreparedHtml::paint_tile) so a
//!   6,000+ pt digest never allocates a giant surface.

mod a11y;
mod code;
mod dark;
mod detect;
mod find;
mod fonts;
mod ground;
mod guard;
mod health;
mod limits;
mod plain;
mod sanitize;
mod nesting;
mod net;
mod preprocess;
mod worker;

use anyrender::{PaintScene as _, render_to_buffer};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{DocumentConfig, FontContext, Point as BlitzPoint, UserAgentStylesheet, util::Color};
use blitz_html::HtmlDocument;
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};
use peniko::Fill;
use peniko::kurbo::Rect;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use web_time::Instant;

pub use a11y::{A11yNode, A11yRole};
pub use detect::{FallbackReason, FallbackVerdict};
pub use fonts::BaseStyle;
pub use limits::{MAX_CELLS, MAX_COLUMNS, MAX_ELEMENTS, MAX_ROW_CELLS, MAX_ROWS_SPANNED};
pub use health::{ContrastMiss, DarkInk, DarkMeasures, DarkProblem, DarkVerdict};
pub use code::{set_code_rule, set_code_runs};
pub use guard::{LinkCheck, LinkOpen, READER_SCHEME, check_link, reader_link, set_reader_link_prefix, display_text, fetch_allowed, link_opens, refused_address, registrable_domain, test_picture_host};
#[cfg(target_arch = "wasm32")]
pub use fonts::WebFace;
#[cfg(target_arch = "wasm32")]
pub use worker::{add_font, set_fonts};
pub use net::{FetchedAsset, InlinePart, MAX_IMAGE_PIXELS, MAX_IMAGE_SIDE, MAX_MESSAGE_PIXELS, RemoteContentPolicy, RemoteFetcher, image_size, image_too_large};
pub use preprocess::{EmailAppearance, ExportHeader, ExportOptions, export_message, export_sanitized_html};
pub use inbox_domain::url_key;

/// Default maximum HTML input size (8 MiB, matching adapters-design.md section 11).
pub const DEFAULT_MAX_HTML_BYTES: usize = 8 * 1024 * 1024;

/// Default height of the initial pre-painted tile (512 pt = 1,024 px @ 2x Retina).
pub const INITIAL_TILE_HEIGHT_PT: f32 = 512.0;

/// The tallest a message is laid out, in points: about 2,700 screens. A sender's `height:1e38px`
/// stops here instead of asking for more tiles than there is memory for.
pub const MAX_DOC_HEIGHT_PT: f32 = 2_000_000.0;

/// How many tiles `prepare` paints (1,536 points: a tall window's first screen and a little).
pub const PRE_TILES: usize = 3;

/// How dark appearance handles sender HTML.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DarkModePolicy {
    /// Unstyled, dark-aware (prefers-color-scheme: dark), and dark-designed messages render
    /// directly in dark mode on the app's page tone; light-designed or dark-mode-hostile messages
    /// render in light mode on an isolated light-paper card.
    #[default]
    Auto,
    /// Always render on a light-paper surface.
    ForceLight,
    /// Always pass ColorScheme::Dark on the app's dark page tone.
    ForceDark,
    /// Every message on the app's dark page tone: mail that brings dark-mode styles uses them,
    /// and whatever light backgrounds and dark text remain are adapted (light backgrounds step
    /// down into the page's range, text that doesn't read is moved in lightness until it does;
    /// see `dark.rs`). No light paper.
    Adapt,
    /// Designed mail (styled, and laid out at a fixed design width) with no dark design of its own
    /// is prepared exactly as light mode shows it, in `PrepareOptions::light_style`, on light
    /// paper (`SurfaceMode::LightPaperCard`). Mail with its own dark design keeps it, and prose is
    /// adapted (`Adapt`); both are then checked (`health.rs`), and one that doesn't read well on
    /// the dark page (words under AA, light blocks left, dark pictures no plate backs, words over
    /// pictures) goes to light paper too. The verdict and its reasons: `PreparedHtml::dark_verdict`.
    AdaptOrLight,
}

/// Surface framing hint for the UI layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceMode {
    /// Blends seamlessly onto the app's own page background (light mode, or dark-aware / unstyled /
    /// dark-designed mail in dark mode).
    AppPage,
    /// Dark-mode-hostile or light-designed mail shown while the app is in dark mode: frame with a
    /// subtle rounded light-paper card so dark ink and transparent dark logos remain legible.
    LightPaperCard,
}

/// The app's verdict on one picture of a message, from the attributes its tag gives it (its
/// `src` decoded once and trimmed, then its width, height and style): whether the app's rules
/// call it a tracker, and the service that serves its address when the address has a host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    pub tracker: bool,
    pub service: Option<String>,
}

/// The app's rule for one picture (`mail/trackers.rs`), asked by the pass.
pub type PictureVerdict = dyn Fn(&str, &str, &str, &str) -> Verdict + Send + Sync;

/// Input options for preparing one HTML message.
#[derive(Clone)]
pub struct PrepareOptions {
    /// Available reader column width in logical points (e.g. 530-640 pt).
    pub width_pt: f32,
    /// Display backing scale factor (e.g. 1.0 or 2.0).
    pub scale: f32,
    /// Whether the host app is currently in dark appearance.
    pub dark: bool,
    /// Dark-mode handling policy (defaults to DarkModePolicy::Auto).
    pub dark_mode: DarkModePolicy,
    /// Host typography and page colors applied to unstyled mail at User-Agent cascade origin.
    pub base_style: BaseStyle,
    /// Remote network resource policy (defaults to RemoteContentPolicy::Blocked).
    pub remote_content: RemoteContentPolicy,
    /// True while remote images are still downloading progressively: images not yet in the
    /// fetcher keep their exact `<img>` element with a quiet placeholder SVG sized from
    /// attributes, CSS, and cached intrinsic dimensions (zero layout shift) rather than degrading
    /// to broken-image alt text.
    pub images_pending: bool,
    /// Known intrinsic `(width, height)` dimensions (keyed by canonical parsed URL) from the
    /// shared image cache, used to reserve exact image boxes even when HTML omits dimensions.
    pub image_dimensions: Option<Arc<HashMap<String, (u32, u32)>>>,
    /// The app's verdict on each of the mail's pictures (`mail/trackers.rs`): one it names a
    /// tracker is never handed to the downloader, the mail's images shown or not. None keeps the
    /// pass's own rule, a picture 2 px small or hidden outright.
    pub picture_verdict: Option<Arc<PictureVerdict>>,
    /// Maximum accepted HTML byte length (defaults to 8 MiB).
    pub max_html_bytes: usize,
    /// Mail that sets text colours or fonts but paints no backgrounds is shown as unstyled: on the
    /// app's page in the base style, every author text colour, font family and size removed, so a
    /// reply that names its own grey and Arial follows the app (and in dark appearance isn't put
    /// on light paper). Off by default.
    pub follow_theme_ink: bool,
    /// Mail whose every background is white (or within a hair of a light page tone) is shown with
    /// none, so it sits on the app's page instead of as a white rectangle on an off-white one. Its
    /// own type and text colours stay. Mail with real colour, or a background image, keeps its
    /// own. Off by default; meant for light mode.
    pub white_as_page: bool,
    /// Simple mail (no backgrounds of its own) is set like the app's text: each run of empty
    /// blocks or breaks becomes one paragraph gap (half the base line height), and the side
    /// padding and margins of the wrappers around its text go, so the text starts where the
    /// reader's header does. Off by default.
    pub align_simple: bool,
    /// Mail wider than the width: None scales it down to fit, to no less than 0.6, and leaves
    /// it at its own size (clipped) when it still wouldn't fit. Some(z) scales it down to no
    /// less than z and keeps that, the rest reaching past the width for the host to scroll
    /// sideways (`PreparedHtml::overflow_pt`).
    pub narrow_floor: Option<f32>,
    /// `[least, most]` points: a fixed design is laid out at its own width held to these
    /// (whole points) in this same preparation, rather than at `width_pt` and then prepared again
    /// at its width (two preparations for a design's first open). None keeps `width_pt`.
    pub design_room: Option<[f32; 2]>,
    /// How tall (points) the most of the message the host can show at once is: preparation
    /// paints the tiles that fill it (at least one, at most `PRE_TILES`) and no more, as the
    /// time to first show it waits on them. None paints `PRE_TILES` (a tall window's first
    /// screen).
    pub first_screen_pt: Option<f32>,
    /// The light appearance's style: what a message `DarkModePolicy::AdaptOrLight` sends to light
    /// paper is set in, as light mode sets it. None: no check, the message is adapted.
    pub light_style: Option<BaseStyle>,
    /// The verdict this message had before (`DarkVerdict::light`), kept so a later preparation
    /// of it (pictures arriving, its quoted history opened) is on the same surface without
    /// checking again: no switch from dark to paper under the reader. None checks.
    pub keep_light: Option<bool>,
    /// Paint `SurfaceMode::AppPage` tiles onto a transparent canvas (straight-alpha RGBA) instead
    /// of filling with opaque `base_style.page_bg`, so adapted/unstyled HTML blends seamlessly
    /// onto cards, lifted cards, or tinted surfaces underneath.
    pub transparent_page: bool,
}

impl Default for PrepareOptions {
    fn default() -> Self {
        Self {
            width_pt: 640.0,
            scale: 2.0,
            dark: false,
            dark_mode: DarkModePolicy::Auto,
            base_style: BaseStyle::light(),
            remote_content: RemoteContentPolicy::Blocked,
            images_pending: false,
            image_dimensions: None,
            picture_verdict: None,
            max_html_bytes: DEFAULT_MAX_HTML_BYTES,
            follow_theme_ink: false,
            white_as_page: false,
            align_simple: false,
            narrow_floor: None,
            design_room: None,
            first_screen_pt: None,
            light_style: None,
            keep_light: None,
            transparent_page: false,
        }
    }
}

/// The tracking pictures a message's HTML carries, and the links it writes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trackers {
    /// Their addresses' keys (`inbox_domain::url_key`), each once, in the order found.
    pub pictures: Vec<String>,
    /// The registrable domains that serve them, each once.
    pub services: Vec<String>,
    /// Every `<a href>`'s address, entities decoded once, in the order found.
    pub links: Vec<String>,
}

/// The trackers in a message's HTML, read by the same pass that builds Show's list (the app's
/// verdict asked of every picture's decoded attributes, no document made).
pub fn trackers(html: &str, verdict: &PictureVerdict) -> Trackers {
    let pre = preprocess::preprocess_for_blitz(html, &|_| true, false, false, None, Some(verdict), false);
    Trackers { pictures: pre.tracker_urls, services: pre.tracker_services, links: pre.link_hrefs }
}

/// Errors returned when preparing an HTML body fails before layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrepareError {
    /// HTML exceeded PrepareOptions::max_html_bytes.
    TooLarge { bytes: usize, limit: usize },
    /// Invalid layout geometry (non-positive or non-finite width/scale).
    InvalidGeometry,
    /// Engine panicked while parsing or laying out hostile HTML.
    EnginePanic,
    /// Background HTML worker shut down unexpectedly.
    WorkerClosed,
    /// More text than any message a person reads (`MAX_TEXT_CHARS`): laying it out would take
    /// seconds and gigabytes (7.5 MB of words: 20 s, 3.4 GB). The reader shows it as text.
    TooMuchText { chars: usize, limit: usize },
    /// More boxes than any message a person reads (`MAX_ELEMENTS`), or tables larger
    /// than any (the other limits of limits.rs): it would hold up the messages opened after it. The reader shows it as text.
    TooManyBoxes { boxes: usize, limit: usize },
}

/// `PreparedHtml::approx_bytes`'s fit: least squares against the allocator's count of what each
/// of 272 real messages kept after preparation (pictures blocked), with a 200 KB long-thread
/// message weighted in (round 8: the round-4 fit put that one at 1.52 times what it keeps). The
/// estimate's median on the real set is 1.03 times what was measured, 90 percent between 0.48
/// and 1.52 times, the set's total 1.01 times; the 200 KB message 1.01 times (16.9 MB).
const APPROX_BASE: usize = 129 * 1024;
const APPROX_PER_NODE: usize = 2112;
const APPROX_PER_TEXT_BYTE: usize = 70;
/// Each column a table keeps. Ordinary mail has too few to tell; a message with many kept four times what
/// was counted for it.
const APPROX_PER_COLUMN: usize = 64;

/// The most characters of text (outside tags, white space not counted) a message is laid out
/// with: about a novel's worth.
pub const MAX_TEXT_CHARS: usize = 500_000;

/// Bytes of text outside tags, white space not counted (a style sheet counts too: a quick,
/// generous measure, one pass over the bytes).
fn text_chars(html: &[u8]) -> usize {
    let mut in_tag = false;
    let mut n = 0;
    for &b in html {
        match b {
            b'<' => in_tag = true,
            b'>' => in_tag = false,
            _ if !in_tag && !b.is_ascii_whitespace() && (b & 0xc0) != 0x80 => n += 1,
            _ => {}
        }
    }
    n
}

impl fmt::Display for PrepareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { bytes, limit } => {
                write!(f, "HTML body too large ({bytes} bytes, limit {limit})")
            }
            Self::InvalidGeometry => write!(f, "width_pt and scale must be positive finite values"),
            Self::EnginePanic => write!(f, "HTML engine panicked during preparation"),
            Self::WorkerClosed => write!(f, "HTML engine worker is closed"),
            Self::TooMuchText { chars, limit } => write!(f, "too much text to lay out ({chars} characters, limit {limit})"),
            Self::TooManyBoxes { boxes, limit } => write!(f, "too many boxes to lay out ({boxes}, limit {limit})"),
        }
    }
}

impl std::error::Error for PrepareError {}

/// Preparation timing breakdown in milliseconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct PrepareStats {
    pub preprocess_ms: f64,
    pub parse_ms: f64,
    pub resolve_ms: f64,
    pub first_tile_paint_ms: f64,
    pub detect_ms: f64,
}

impl PrepareStats {
    /// Time spent on preprocess + parse + style/layout + detector (excluding tile raster).
    pub fn layout_ms(&self) -> f64 {
        round2(self.preprocess_ms + self.parse_ms + self.resolve_ms + self.detect_ms)
    }

    /// Total time to prepare including the pre-painted first tile.
    pub fn total_ms(&self) -> f64 {
        round2(
            self.preprocess_ms
                + self.parse_ms
                + self.resolve_ms
                + self.first_tile_paint_ms
                + self.detect_ms,
        )
    }
}

/// One painted RGBA tile (opaque sRGB top-down, 4 bytes per pixel).
#[derive(Clone, Debug)]
pub struct PaintedTile {
    pub y_pt: f32,
    pub height_pt: f32,
    pub width_px: u32,
    pub height_px: u32,
    pub rgba: Vec<u8>,
    pub paint_ms: f64,
}

struct StoredDoc {
    doc: HtmlDocument,
    width_pt: f32,
    height_pt: f32,
    scale: f32,
    /// Points per CSS pixel: below 1 when the mail was laid out wider than `width_pt` and
    /// scaled down to fit (`fit_width`).
    zoom: f32,
    scheme: ColorScheme,
    backdrop_rgba: [u8; 4],
    transparent_backdrop: bool,
    /// Find's marks (`BaseStyle::find_ink`).
    find_ink: [[u8; 4]; 3],
    /// Dark adaptation to run again after each layout: the page and ink, and whether remote
    /// pictures are blocked.
    adapt: Option<Adapt>,
    /// Simple mail aligned with the reader (`PrepareOptions::align_simple`).
    simple: bool,
    /// `PrepareOptions::narrow_floor`, kept for laying it out again.
    narrow_floor: Option<f32>,
    /// The sender's design width, for the width its media queries see when laid out again
    /// (`media_width`).
    design_width_pt: Option<f32>,
    /// The selection's colour (the app's, never Blitz's fixed light blue).
    selection: [u8; 4],
    /// Where the selection began and where it reaches now, in CSS pixels: whether it runs
    /// backwards, so it can be set again after a paint that took it away.
    sel_anchor: (f32, f32),
    sel_backward: bool,
    /// Find's matches in reading order, and which is the current one.
    marks: Vec<find::Mark>,
    current_mark: Option<usize>,
}

#[derive(Clone, Copy)]
struct Adapt {
    page: [u8; 4],
    ink: [u8; 4],
    images_blocked: bool,
    /// The mail ships its own dark design (`preprocess::sender_dark`): it wins, and the pass only
    /// lifts words that don't read.
    sender_dark: bool,
}

struct PreparedMeta {
    /// The dark-mode check's verdict (`PreparedHtml::dark_verdict`).
    dark_verdict: Option<DarkVerdict>,
    /// `footprint_of` the document as prepared.
    footprint: (usize, usize, usize),
    /// The columns its tables claim (`limits::hold`): at another width it may show tables it hides now.
    columns: usize,
    /// `chrome_lookalike` as prepared: asked of the worker later, the answer waited behind
    /// whatever it was preparing (180 ms frames in a long thread, from `release`).
    chrome: bool,
    doc_id: u64,
    width_pt: f32,
    height_pt: f32,
    scale: f32,
    appearance: EmailAppearance,
    surface_mode: SurfaceMode,
    backdrop_rgba: [u8; 4],
    transparent_backdrop: bool,
    blocked_remote_urls: Vec<String>,
    /// What Show downloads (`PreparedHtml::picture_urls`).
    picture_urls: Vec<String>,
    /// The pictures the pass found to be trackers, by key (`PreparedHtml::picture_trackers`).
    picture_trackers: Vec<String>,
    /// The services that serve them (`PreparedHtml::tracker_services`).
    tracker_services: Vec<String>,
    remote_fetch_count: usize,
    cid_served_count: usize,
    data_served_count: usize,
    fallback_verdict: FallbackVerdict,
    stats: PrepareStats,
    initial_tile: PaintedTile,
    more_tiles: Vec<PaintedTile>,
    a11y: Vec<A11yNode>,
    overflow_pt: f32,
    zoom: f32,
    design_width_pt: Option<f32>,
    themed_ink: bool,
    white_dropped: bool,
    cleared: Cleared,
    leading_blank_pt: f32,
    blocked_pictures: usize,
    design_on_page: bool,
    ground: Option<[u8; 3]>,
    surface: Option<[f32; 4]>,
}

/// What preparation took away of the sender's that isn't their design (`PreparedHtml::cleared`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cleared {
    /// Page-toned backgrounds around a fixed-width design (the body, full-width wrappers).
    pub page_grounds: usize,
    /// White boxes dropped because the only colour left was on small elements (a button, a rule).
    pub white_boxes: usize,
    /// Rows, cells and wrappers collapsed because their only content was a hidden blocked picture.
    pub collapsed_boxes: usize,
    /// Grounds still painted after they were dropped (a check: 0 unless something resisted).
    pub grounds_left: usize,
}

/// Reply payload for `WorkerCmd::Relayout`: updated content height plus pre-painted visible tiles,
/// and the message's ground and sheet at the new width (`ground::page_ground`, `ground::surface_box`).
type RelayoutResult = Option<(f32, Vec<(usize, PaintedTile)>, Option<[u8; 3]>, Option<[f32; 4]>)>;

enum WorkerCmd {
    Prepare {
        html: Vec<u8>,
        inline_parts: Vec<InlinePart>,
        options: Box<PrepareOptions>,
        reply: mpsc::Sender<Result<PreparedMeta, PrepareError>>,
    },
    PaintTile {
        doc_id: u64,
        y_pt: f32,
        height_pt: f32,
        reply: mpsc::Sender<Option<PaintedTile>>,
    },
    Relayout {
        doc_id: u64,
        width_pt: f32,
        scale: f32,
        /// Visible tile indices (start, count, tile_height_pt) to pre-paint on the worker before
        /// replying, so live resize swaps in freshly painted tiles atomically with zero blank frames.
        prepaint: Option<(usize, usize, f32)>,
        reply: mpsc::Sender<RelayoutResult>,
        /// Run once the reply is sent (the host's wake), for a relayout not waited for.
        then: Option<Box<dyn FnOnce() + Send>>,
    },
    HitLink {
        doc_id: u64,
        x_pt: f32,
        y_pt: f32,
        reply: mpsc::Sender<Option<String>>,
    },
    BeginSelection {
        doc_id: u64,
        x_pt: f32,
        y_pt: f32,
        clicks: u32,
        reply: mpsc::Sender<bool>,
    },
    ExtendSelection {
        doc_id: u64,
        x_pt: f32,
        y_pt: f32,
        reply: mpsc::Sender<bool>,
    },
    ClearSelection {
        doc_id: u64,
        reply: mpsc::Sender<bool>,
    },
    HasSelection {
        doc_id: u64,
        reply: mpsc::Sender<bool>,
    },
    SelectedText {
        doc_id: u64,
        reply: mpsc::Sender<Option<String>>,
    },
    DropDoc {
        doc_id: u64,
    },
    SelectAll {
        doc_id: u64,
        reply: mpsc::Sender<bool>,
    },
    Find {
        doc_id: u64,
        query: String,
        reply: mpsc::Sender<Vec<[f32; 4]>>,
    },
    CurrentMatch {
        doc_id: u64,
        index: Option<usize>,
        reply: mpsc::Sender<Option<[f32; 4]>>,
    },
    PlaceholderRects {
        doc_id: u64,
        reply: mpsc::Sender<Vec<[f32; 4]>>,
    },
    ChromeLookalike {
        doc_id: u64,
        reply: mpsc::Sender<bool>,
    },
    PaintTileThen {
        doc_id: u64,
        y_pt: f32,
        height_pt: f32,
        deliver: Box<dyn FnOnce(PaintedTile) + Send>,
    },
    Accessible {
        doc_id: u64,
        reply: mpsc::Sender<Vec<A11yNode>>,
        then: Option<Box<dyn FnOnce() + Send>>,
    },
}

struct WorkerState {
    font_ctx: FontContext,
    ua_cache: HashMap<String, UserAgentStylesheet>,
    docs: HashMap<u64, StoredDoc>,
    next_id: AtomicU64,
    image_cache: Arc<std::sync::Mutex<net::ImageCache>>,
}

impl WorkerState {
    fn new(font_ctx: FontContext) -> Self {
        Self::with_cache(font_ctx, Arc::new(std::sync::Mutex::new(net::ImageCache::new())))
    }

    fn with_cache(font_ctx: FontContext, image_cache: Arc<std::sync::Mutex<net::ImageCache>>) -> Self {
        Self {
            font_ctx,
            ua_cache: HashMap::new(),
            docs: HashMap::new(),
            next_id: AtomicU64::new(1),
            image_cache,
        }
    }

    fn shared_image_cache(&self) -> Arc<std::sync::Mutex<net::ImageCache>> {
        Arc::clone(&self.image_cache)
    }

    fn ua_stylesheets(&mut self, base: &BaseStyle, light_surface: bool) -> Vec<UserAgentStylesheet> {
        let key = base.ua_cache_key(light_surface);
        let custom = self
            .ua_cache
            .entry(key)
            .or_insert_with(|| base.build_ua_sheet(light_surface))
            .clone();
        vec![UserAgentStylesheet::default_sheet(), custom]
    }

    fn handle(&mut self, cmd: WorkerCmd) {
        match cmd {
            WorkerCmd::Prepare {
                html,
                inline_parts,
                options,
                reply,
            } => {
                let res = self.prepare_checked(&html, &inline_parts, &options);
                let _ = reply.send(res).ok();
            }
            WorkerCmd::PaintTile {
                doc_id,
                y_pt,
                height_pt,
                reply,
            } => {
                let tile = self
                    .docs
                    .get_mut(&doc_id)
                    .map(|stored| paint_stored_tile(stored, y_pt, height_pt));
                let _ = reply.send(tile).ok();
            }
            WorkerCmd::Relayout {
                doc_id,
                width_pt,
                scale,
                prepaint,
                reply,
                then,
            } => {
                let out = self.docs.get_mut(&doc_id).map(|stored| {
                    let w = width_pt.max(120.0);
                    let sc = scale.clamp(0.5, 4.0);
                    stored.width_pt = w;
                    stored.scale = sc;
                    lay_out_media(&mut stored.doc, w, sc, stored.scheme, stored.design_width_pt);
                    let (zoom, _) = lay_out(&mut stored.doc, w, sc, stored.scheme, stored.simple, stored.adapt, stored.narrow_floor);
                    stored.zoom = zoom;
                    stored.height_pt = clamp_doc_height(measure_content_height(&stored.doc) * zoom);
                    let mut tiles = Vec::new();
                    if let Some((start, count, tile_h)) = prepaint {
                        let total = (stored.height_pt / tile_h).ceil().max(1.0) as usize;
                        let end = (start + count).min(total);
                        for idx in start..end {
                            let y = idx as f32 * tile_h;
                            let h = (stored.height_pt - y).clamp(1.0, tile_h);
                            tiles.push((idx, paint_stored_tile(stored, y, h)));
                        }
                    }
                    let painted: Vec<&PaintedTile> = tiles.iter().map(|(_, t)| t).collect();
                    let ground = ground::page_ground(&stored.doc, &painted, stored.backdrop_rgba);
                    let surface = ground::surface_box(&stored.doc, stored.zoom);
                    (stored.height_pt, tiles, ground, surface)
                });
                let _ = reply.send(out).ok();
                if let Some(then) = then {
                    then();
                }
            }
            WorkerCmd::HitLink {
                doc_id,
                x_pt,
                y_pt,
                reply,
            } => {
                let url = self
                    .docs
                    .get(&doc_id)
                    .and_then(|stored| hit_link_in_doc(&stored.doc, x_pt / stored.zoom, y_pt / stored.zoom));
                let _ = reply.send(url).ok();
            }
            WorkerCmd::BeginSelection {
                doc_id,
                x_pt,
                y_pt,
                clicks,
                reply,
            } => {
                let changed = self.docs.get_mut(&doc_id).is_some_and(|stored| {
                    let (x_pt, y_pt) = (x_pt / stored.zoom, y_pt / stored.zoom);
                    stored.sel_anchor = (x_pt, y_pt);
                    stored.sel_backward = false;
                    if let Some((node, offset)) = stored.doc.as_ref().find_text_position(x_pt, y_pt) {
                        // A double click takes the word, a triple click the paragraph.
                        let (start, end) = match clicks {
                            0 | 1 => (offset, offset),
                            n => stored.doc.as_ref().get_node(node).and_then(|n| n.element_data()).and_then(|e| e.inline_layout_data.as_ref()).map_or((offset, offset), |t| if n == 2 { word_at(&t.text, offset) } else { (0, t.text.len()) }),
                        };
                        stored
                            .doc
                            .as_mut()
                            .set_text_selection(node, start, node, end);
                        true
                    } else if stored.doc.as_ref().has_text_selection() {
                        stored.doc.as_mut().clear_text_selection();
                        true
                    } else {
                        false
                    }
                });
                let _ = reply.send(changed).ok();
            }
            WorkerCmd::ExtendSelection {
                doc_id,
                x_pt,
                y_pt,
                reply,
            } => {
                let changed = self
                    .docs
                    .get_mut(&doc_id)
                    .is_some_and(|stored| {
                        let (x, y) = (x_pt / stored.zoom, y_pt / stored.zoom);
                        let (ax, ay) = stored.sel_anchor;
                        // Above the anchor's line, or left of it on that line.
                        stored.sel_backward = y < ay - 8.0 || (y < ay + 8.0 && x < ax);
                        stored.doc.as_mut().extend_text_selection_to_point(x, y)
                    });
                let _ = reply.send(changed).ok();
            }
            WorkerCmd::ClearSelection { doc_id, reply } => {
                let had = self.docs.get_mut(&doc_id).is_some_and(|stored| {
                    let had = stored.doc.as_ref().has_text_selection();
                    if had {
                        stored.doc.as_mut().clear_text_selection();
                    }
                    had
                });
                let _ = reply.send(had).ok();
            }
            WorkerCmd::HasSelection { doc_id, reply } => {
                let has = self
                    .docs
                    .get(&doc_id)
                    .is_some_and(|stored| stored.doc.as_ref().has_text_selection());
                let _ = reply.send(has).ok();
            }
            WorkerCmd::SelectedText { doc_id, reply } => {
                let text = self.docs.get(&doc_id).and_then(|stored| selection_text(stored.doc.as_ref()));
                let _ = reply.send(text).ok();
            }
            WorkerCmd::Accessible { doc_id, reply, then } => {
                let nodes = self.docs.get(&doc_id).map(|stored| a11y::collect(&stored.doc, stored.zoom)).unwrap_or_default();
                let _ = reply.send(nodes).ok();
                if let Some(then) = then {
                    then();
                }
            }
            WorkerCmd::PaintTileThen { doc_id, y_pt, height_pt, deliver } => {
                if let Some(stored) = self.docs.get_mut(&doc_id) {
                    deliver(paint_stored_tile(stored, y_pt, height_pt));
                }
            }
            WorkerCmd::SelectAll { doc_id, reply } => {
                let done = self.docs.get_mut(&doc_id).is_some_and(|stored| {
                    let roots = inline_roots(stored.doc.as_ref());
                    let (Some(&first), Some(&last)) = (roots.first(), roots.last()) else { return false };
                    let len = stored.doc.as_ref().get_node(last).and_then(|n| n.element_data()).and_then(|e| e.inline_layout_data.as_ref()).map_or(0, |t| t.text.len());
                    stored.doc.as_mut().set_text_selection(first, 0, last, len);
                    stored.sel_backward = false;
                    true
                });
                let _ = reply.send(done).ok();
            }
            WorkerCmd::Find { doc_id, query, reply } => {
                let found = self.docs.get_mut(&doc_id).map_or_else(Vec::new, |stored| {
                    let [r, g, b, _] = stored.backdrop_rgba;
                    stored.marks = find::find(stored.doc.as_ref(), &query, [r, g, b], stored.find_ink);
                    stored.current_mark = None;
                    let zoom = f64::from(stored.zoom);
                    stored.marks.iter().map(|m| union_pt(&selection_rects(stored.doc.as_ref(), m.node, m.start, m.end, zoom))).collect()
                });
                let _ = reply.send(found).ok();
            }
            WorkerCmd::CurrentMatch { doc_id, index, reply } => {
                let rect = self.docs.get_mut(&doc_id).and_then(|stored| {
                    stored.current_mark = index.filter(|&i| i < stored.marks.len());
                    let m = stored.marks.get(stored.current_mark?)?;
                    Some(union_pt(&selection_rects(stored.doc.as_ref(), m.node, m.start, m.end, f64::from(stored.zoom))))
                });
                let _ = reply.send(rect).ok();
            }
            WorkerCmd::ChromeLookalike { doc_id, reply } => {
                let found = self.docs.get(&doc_id).is_some_and(|stored| chrome_lookalike(&stored.doc));
                let _ = reply.send(found).ok();
            }
            WorkerCmd::PlaceholderRects { doc_id, reply } => {
                let rects = self.docs.get(&doc_id).map_or_else(Vec::new, |stored| {
                    let base = stored.doc.as_ref();
                    let z = f64::from(stored.zoom);
                    base.tree()
                        .iter()
                        .filter(|(_, n)| n.element_data().is_some_and(|e| e.attr(markup5ever::LocalName::from("data-inbox-blocked-img")).is_some() || e.attr(markup5ever::LocalName::from("data-inbox-pending-img")).is_some()))
                        // Only what's drawn: one hidden or taken out of the page keeps the
                        // rectangle of an earlier layout.
                        .filter(|&(id, _)| {
                            let mut up = Some(id);
                            while let Some(a) = up {
                                let Some(n) = base.get_node(a) else { return false };
                                if n.is_element() && (n.primary_styles().is_none() || base.resolved_style_value(a, "display") == "none") {
                                    return false;
                                }
                                if n.parent.is_none() {
                                    return a == base.root_node().id;
                                }
                                up = n.parent;
                            }
                            false
                        })
                        .filter_map(|(id, _)| base.get_client_bounding_rect(id))
                        .filter(|r| r.width > 0.5 && r.height > 0.5)
                        .map(|r| [(r.x * z) as f32, (r.y * z) as f32, (r.width * z) as f32, (r.height * z) as f32])
                        .collect()
                });
                let _ = reply.send(rects).ok();
            }
            WorkerCmd::DropDoc { doc_id } => {
                self.docs.remove(&doc_id);
            }
        }
    }

    /// One message, dark or light as `options` say; with `DarkModePolicy::AdaptOrLight` in dark
    /// mode, checked (`health.rs`) and prepared again as light mode shows it, on paper, when
    /// it fails. The verdict goes with the document either way.
    fn prepare_checked(
        &mut self,
        html: &[u8],
        inline_parts: &[InlinePart],
        options: &PrepareOptions,
    ) -> Result<PreparedMeta, PrepareError> {
        let light = match &options.light_style {
            Some(style) if options.dark && options.dark_mode == DarkModePolicy::AdaptOrLight => style,
            _ => return self.prepare_doc(html, inline_parts, options, Pass::Plain).and_then(Prepared::meta),
        };
        // Exactly as light mode prepares it: the light style, no dark pass, on paper.
        let mut light_options = options.clone();
        light_options.dark = false;
        light_options.base_style = light.clone();
        // What its source says is a light design at a fixed width is prepared on paper first: kept
        // when it lays out as a design, the common case, in one preparation. A reply whose
        // signature paints a button names no such width and goes straight to the dark pass, which
        // sends a design it finds there to paper too (the hint only saves work).
        let mut paper = None;
        if options.keep_light.is_none() {
            let source = Source::read(html, options);
            if source.appearance == EmailAppearance::LightDesigned && !source.sender_dark && fixed_width_hint(&source.html) {
                let mut meta = self.prepare_doc(html, inline_parts, &light_options, Pass::Paper).and_then(Prepared::meta)?;
                if meta.design_width_pt.is_some_and(|d| d >= MIN_DESIGN) {
                    meta.dark_verdict = Some(health::designed());
                    return Ok(meta);
                }
                paper = Some(meta);
            }
        }
        let verdict = match options.keep_light {
            // Decided before: no check, the same surface.
            Some(false) => return self.prepare_doc(html, inline_parts, options, Pass::Plain).and_then(Prepared::meta),
            Some(true) => None,
            None => match self.prepare_doc(html, inline_parts, options, Pass::Check) {
                Ok(Prepared::Light(verdict)) => Some(verdict),
                // Shown dark (or not at all): the paper tried first isn't kept.
                other => {
                    if let Some(p) = paper {
                        self.docs.remove(&p.doc_id);
                    }
                    return other.and_then(Prepared::meta);
                }
            },
        };
        let mut meta = match paper {
            Some(meta) => meta,
            None => self.prepare_doc(html, inline_parts, &light_options, Pass::Paper).and_then(Prepared::meta)?,
        };
        meta.dark_verdict = verdict;
        Ok(meta)
    }

    fn prepare_doc(
        &mut self,
        html: &[u8],
        inline_parts: &[InlinePart],
        options: &PrepareOptions,
        pass: Pass,
    ) -> Result<Prepared, PrepareError> {
        let paper = pass == Pass::Paper;
        let mut dark_verdict = None;
        let mut columns = 0;
        let block_remote = matches!(options.remote_content, RemoteContentPolicy::Blocked);
        let mut width_pt = options.width_pt.max(120.0);
        let scale = options.scale.clamp(0.5, 4.0);
        let Source { html: html_lossy, white_dropped, appearance, force_ink, sender_dark, outlook_dark } = Source::read(html, options);
        let (scheme, surface_mode, backdrop_rgba) =
            resolve_surface(options.dark, options.dark_mode, appearance, &options.base_style, paper);
        let light_surface = matches!(scheme, ColorScheme::Light);
        let ua_sheets = self.ua_stylesheets(&options.base_style, light_surface);
        let font_ctx = self.font_ctx.clone();
        // Quantized display-size ceiling for decoded raster images (2x Retina crispness at reader
        // column width without holding 2400-4096 px buffers in RAM or re-scaling per tile paint).
        let needed_px = (width_pt.max(640.0) * scale).ceil() as u32;
        let max_side_px = if needed_px <= 1440 { 1360 } else { 2048 };
        let image_cache = Arc::clone(&self.image_cache);
        let net = Arc::new(net::MailNetProvider::new(
            inline_parts,
            options.remote_content.clone(),
            Arc::clone(&image_cache),
            max_side_px,
        ));

        let res = catch_unwind(AssertUnwindSafe(|| {
            let t_pre0 = Instant::now();
            // INBOX_HTML_STAGES: each stage's milliseconds, for finding where a slow preparation goes.
            let stages = std::env::var_os("INBOX_HTML_STAGES").is_some();
            let mut lap = t_pre0;
            PASSES.with(|p| p.set(0));
            let mut stage = |name: &str| {
                if stages {
                    eprintln!("stage {name} {:.2}", lap.elapsed().as_secs_f64() * 1000.0);
                    eprintln!("passes {name} {}", PASSES.with(|p| p.replace(0)));
                    lap = Instant::now();
                }
            };
            // A remote picture is a placeholder unless the host can serve its address, as the
            // parser writes it (the form Blitz asks for it in).
            let keep_out = |url: &str| match &options.remote_content {
                RemoteContentPolicy::Blocked => true,
                RemoteContentPolicy::Allowed(f) => !f.has(&parsed(url)),
            };
            let degrade_missing = !block_remote && !options.images_pending;
            let mut pre = preprocess::preprocess_for_blitz(
                &html_lossy,
                &keep_out,
                degrade_missing,
                options.images_pending,
                options.image_dimensions.as_deref(),
                options.picture_verdict.as_deref(),
                !light_surface,
            );
            if force_ink {
                pre.html = preprocess::with_theme_ink(&pre.html, options.base_style.text_color, options.base_style.link_color);
            }
            let simple = options.align_simple && appearance == EmailAppearance::Unstyled;
            if simple {
                pre.html = preprocess::collapse_gaps(&pre.html, options.base_style.line_height.clamp(1.1, 2.4) * 0.5);
            }
            let t_parse0 = Instant::now();
            stage("preprocess");

            let width_px = (width_pt * scale).round().max(1.0) as u32;
            let shallow = nesting::cap_deep_nesting(&pre.html);
            let mut doc = HtmlDocument::from_html(
                &shallow,
                DocumentConfig {
                    ua_stylesheets: ua_sheets,
                    net_provider: Some(Arc::clone(&net) as _),
                    font_ctx: Some(font_ctx),
                    viewport: Some(media_viewport(width_px, scale, scheme, width_pt)),
                    ..Default::default()
                },
            );
            // Drain Blitz's queued ResourceLoad events from from_html so newly-decoded images are
            // attached to their DOM nodes before downscaling and populating the LRU cache.
            doc.handle_messages();
            // Apply decoded images satisfied from the cross-prepare LRU cache (zero decode).
            for (url, w, h, data) in net.take_cached_hits() {
                doc.load_resource(blitz_dom::net::ResourceLoadResponse {
                    request_id: 0,
                    node_id: None,
                    resolved_url: Some(url),
                    result: Ok(blitz_dom::net::Resource::Image(blitz_dom::util::ImageType::Image, w, h, data)),
                });
            }
            // Downscale newly-decoded oversized raster images to display size and populate the LRU cache.
            let misses = net.take_decoded_misses();
            if !misses.is_empty() {
                let mut cid_misses: HashMap<String, u64> = HashMap::new();
                for (u, h) in &misses {
                    if u.to_ascii_lowercase().starts_with("cid:") {
                        cid_misses.insert(net::normalize_cid(u), *h);
                    }
                }
                let node_ids: Vec<blitz_dom::NodeId> = doc.tree().iter().map(|(id, _)| id).collect();
                for id in node_ids {
                    let Some(node) = doc.get_node_mut(id) else { continue };
                    let Some(el) = node.element_data_mut() else { continue };
                    let src_hash = el.attr(markup5ever::local_name!("src")).and_then(|s| {
                        let t = s.trim();
                        misses.get(t).copied().or_else(|| {
                            t.get(..4)
                                .is_some_and(|p| p.eq_ignore_ascii_case("cid:"))
                                .then(|| cid_misses.get(&net::normalize_cid(t)).copied())
                                .flatten()
                        })
                    });
                    if let Some(img) = el.raster_image_data_mut() {
                        if let Some(h) = src_hash {
                            if let Ok(mut cache) = image_cache.lock()
                                && let Some((cw, ch, cdata)) = cache.get(h, max_side_px)
                            {
                                *img = blitz_dom::node::RasterImageData::new(cw, ch, cdata);
                                continue;
                            }
                            let (nw, nh, arc) = if let Some((dw, dh, down)) = net::downscale_rgba(img.width, img.height, img.data.as_ref(), max_side_px) {
                                (dw, dh, Arc::new(down))
                            } else {
                                (img.width, img.height, Arc::new(img.data.as_ref().to_vec()))
                            };
                            *img = blitz_dom::node::RasterImageData::new(nw, nh, Arc::clone(&arc));
                            if let Ok(mut cache) = image_cache.lock() {
                                cache.insert(h, max_side_px, nw, nh, arc);
                            }
                        } else if let Some((dw, dh, down)) = net::downscale_rgba(img.width, img.height, img.data.as_ref(), max_side_px) {
                            *img = blitz_dom::node::RasterImageData::new(dw, dh, Arc::new(down));
                        }
                    }
                }
            }
            stage("parse");
            // Only what's allowed, from the tree html5ever built (section 10 of docs/html.md).
            let _cleaned = sanitize::clean(&mut doc, sanitize::Media::Render);
            match limits::hold(&mut doc) {
                Ok(claimed) => columns = claimed,
                Err(limits::TooMany { boxes, limit }) => return Err(Some(PrepareError::TooManyBoxes { boxes, limit })),
            }
            stage("clean");
            free_page_height(&mut doc);
            // Outlook.com marks what it darkens with `data-ogsc` / `data-ogsb`, and senders write
            // their dark design on those (`[data-ogsb] .card { background: #111 }`): on the dark
            // page the body carries both, so those rules apply as they would there.
            if options.dark && outlook_dark {
                outlook_marks(&mut doc);
            }
            let t_resolve0 = Instant::now();
            stage("parse");
            restyle(&mut doc);
            let sender_dark_wins = sender_dark && options.dark && mostly_dark(&doc);
            // INBOX_HTML_DEBUG_DARK: whether the sender's own dark design wins, and why (a debugging aid).
            if options.dark && std::env::var_os("INBOX_HTML_DEBUG_DARK").is_some() {
                eprintln!("dark: sender {sender_dark} outlook {outlook_dark} painted (dark, light) {:?} wins {sender_dark_wins}", painted_tones(&doc));
            }
            // Outlook's marks stay only where the sender's design then wins; otherwise the mail is
            // adapted as one without them.
            if options.dark && outlook_dark && !sender_dark_wins {
                outlook_marks_off(&mut doc);
                restyle(&mut doc);
            }
            let adapt = (options.dark && matches!(options.dark_mode, DarkModePolicy::Adapt | DarkModePolicy::AdaptOrLight)).then_some(Adapt {
                page: options.base_style.page_bg,
                ink: options.base_style.text_color,
                images_blocked: block_remote,
                // The sender's dark design wins only where it makes the mail dark: one that only
                // recolours details (a link, a logo) on a light card is adapted as before.
                sender_dark: sender_dark_wins,
            });
            // What kind of mail it is is decided on its own layout, before the reader's rules
            // touch it: cells first (a phone layout's columns), then the probe.
            stage("resolve");
            settle(&mut doc);
            // Words no one can see, and fixed or sticky boxes, judged on this layout and changed
            // with the structural passes' changes in one restyle and layout (they each had one:
            // round 9, a designed message's first open went through 7 to 9). First: the passes
            // below make new boxes (a run of text gets a block of its own) that have no styles
            // until a restyle, and the words in them would go unjudged.
            // The page under the message, when the sender's ink and grounds are drawn as written:
            // where the reader adapts them (dark mode), no ink is judged against its ground.
            let [pr, pg, pb, _] = options.base_style.page_bg;
            let page = adapt.is_none().then_some([pr, pg, pb]);
            // The reader's own ink on this surface: what words the sender left uncoloured are drawn in.
            let reader_ink = {
                let ([r, g, b, _], _) = options.base_style.effective_inks(light_surface);
                [r, g, b]
            };
            // Mail the reader darkens was written for a white page, and is judged on that one:
            // white words on it are as hidden here as they are in light (they came out lit). Not
            // where the sender has dark rules of their own, whose inks may already be in it.
            let written_on = (adapt.is_some() && !sender_dark && !outlook_dark).then_some([0xff, 0xff, 0xff]);
            let unseen = sanitize::unseen_and_fixed(&mut doc, page, written_on, reader_ink);
            if unseen
                + limit_drawings(&mut doc)
                + degrade_broken_images(&mut doc)
                + hide_zero_height_images(&mut doc)
                + hide_unsized_pending_images(&mut doc)
                + stretch_single_column_cells(&mut doc)
                + center_aligned_blocks(&mut doc)
                + center_spacer_tables(&mut doc)
                + side_space(&mut doc)
                + wrap_inline_runs(&mut doc)
                + share_column_widths(&mut doc)
                + ground::cell_percent_heights(&mut doc)
                + fixed_percent_cells(&mut doc)
                + constrain_padded_cells(&mut doc)
                + fit_narrow_tables(&mut doc)
                + stretch_fixed_cells(&mut doc)
                > 0
            {
                rebuild(&mut doc);
            }
            // Simple mail (a reply, a notification): the composer's sizes and faces give way to
            // the reader's, and every client's quote bar is the same quiet line.
            if simple {
                let [r, g, b, _] = options.base_style.text_color;
                if plain::normalize(&mut doc, options.base_style.font_size_pt, [r, g, b, 56]) > 0 {
                    restyle(&mut doc);
                }
            }
            stage("settle");
            // Mail with no backgrounds of its own reads as prose even in a fixed wrapper (a
            // notification's max-width column): it gets the reader's text column.
            let found = if appearance == EmailAppearance::Unstyled { None } else { design_width(&mut doc, scale, scheme) };
            let design = found.as_ref().map(|(w, _)| *w);
            // A design (a fixed layout width) with no dark design of its own is shown as designed,
            // on light paper, not recoloured: a recoloured template read washed out (Ryan,
            // 2026-12-03: FedEx's purple band over greyed text). One with dark rules of its own
            // keeps them, and one dark in its own colours keeps those.
            if pass == Pass::Check && design.is_some_and(|d| d >= MIN_DESIGN) && !sender_dark && !dark::own_dark(&doc) {
                dark_verdict = Some(health::designed());
                return Err(None);
            }
            // The probes left it at their width: back at the width it's laid out at, the design's
            // own when the host gave its room.
            if appearance != EmailAppearance::Unstyled {
                if let (Some(d), Some([least, most])) = (design, options.design_room) {
                    let want = if d > least + 0.5 { d + 32.0 } else { d };
                    width_pt = want.min(most).max(least).floor().max(120.0);
                }
                lay_out_media(&mut doc, width_pt, scale, scheme, design);
            }
            stage("design_width");
            // The sender's page around their design, and a white message's white, go: the
            // design sits on the reader's page (both before the dark pass, which then sees the
            // page behind them).
            let boxes = found.as_ref().map_or(&[][..], |(_, b)| b.as_slice());
            let reader = (options.base_style.page_bg, options.base_style.text_color);
            let grounds = ground::drop_grounds(&mut doc, boxes, options.white_as_page, true, reader);
            let mut grounds_left = 0;
            if grounds.changed() {
                rebuild(&mut doc);
                // What a sender's !important or a stylesheet could still be painting around the
                // design (the white case isn't rechecked: with the main white gone, the next light
                // tone would count as the main one).
                let left = ground::drop_grounds(&mut doc, boxes, false, false, reader);
                grounds_left = left.around;
            }
            stage("grounds");
            let collapsed = ground::collapse_hidden_pictures(&mut doc);
            let stand_ins = if block_remote && !options.dark { ground::blocked_backgrounds(&mut doc) } else { 0 };
            if collapsed + stand_ins + ground::description_ink(&mut doc) + ground::narrow_chips(&mut doc) > 0 {
                rebuild(&mut doc);
            }
            // Machine mail's code in the fixed-width face (appearance 90).
            if options.base_style.machine && code::code_lines(&mut doc) > 0 {
                rebuild(&mut doc);
            }
            // Re-check oversized table rows and narrow tables at the final render width, and
            // propagate an explicit opaque body background to the root html box (CSS Backgrounds 3 §2.11.2).
            if oversized_cells(&mut doc) + fit_narrow_tables(&mut doc) + propagate_body_background(&mut doc) > 0 {
                rebuild(&mut doc);
            }
            stage("collapse");
            let cleared = Cleared { page_grounds: grounds.around, white_boxes: grounds.white, collapsed_boxes: collapsed, grounds_left };
            // The dark-mode check: how the words read as the sender painted them, on the page they
            // painted for, before the dark pass recolours them.
            let sent = (pass == Pass::Check).then(|| health::sent(&doc, if sender_dark_wins { options.base_style.page_bg } else { [255, 255, 255, 255] }));
            let (zoom, overflow_pt) = lay_out(&mut doc, width_pt, scale, scheme, simple, adapt, options.narrow_floor);
            doc.as_mut().handle_messages();
            stage("lay_out");
            // INBOX_HTML_DUMP_RECTS_FINAL=FILE: every element's rectangle (CSS px) as laid out to be
            // shown (a debugging aid, as INBOX_HTML_DUMP_RECTS is for the first layout).
            if let Some(path) = std::env::var_os("INBOX_HTML_DUMP_RECTS_FINAL") {
                use markup5ever::local_name;
                let base: &blitz_dom::BaseDocument = &doc;
                let lines: Vec<String> = base.tree().iter().filter_map(|(id, node)| {
                    let el = node.element_data()?;
                    let r = base.get_client_bounding_rect(id)?;
                    let name = el.attr(local_name!("id")).or_else(|| el.attr(local_name!("class"))).unwrap_or("");
                    Some(format!("{id:?}\t{}\t{name}\tx {:.2} y {:.2} w {:.2} h {:.2}", el.name.local, r.x, r.y, r.width, r.height))
                }).collect();
                let _written = std::fs::write(path, lines.join("\n"));
            }
            // INBOX_HTML_DUMP_RECTS=FILE: every element's rectangle (CSS px) after layout, to compare
            // two preparations line by line (a debugging aid).
            if let Some(path) = std::env::var_os("INBOX_HTML_DUMP_RECTS") {
                use markup5ever::local_name;
                let base: &blitz_dom::BaseDocument = &doc;
                let mut lines = Vec::new();
                for (id, node) in base.tree().iter() {
                    let Some(el) = node.element_data() else { continue };
                    let Some(r) = base.get_client_bounding_rect(id) else { continue };
                    let name = el.attr(local_name!("id")).or_else(|| el.attr(local_name!("class"))).unwrap_or("");
                    lines.push(format!("{id:?}\t{}\t{name}\ty {:.2} h {:.2} w {:.2} bt {} bb {}", el.name.local, r.y, r.height, r.width, base.resolved_style_value(id, "border-top-width"), base.resolved_style_value(id, "border-bottom-width")));
                }
                let _written = std::fs::write(path, lines.join("\n"));
            }
            let t_resolve1 = Instant::now();

            // Nothing of the mail's above the top or left of the message: put back what was pulled
            // there, and what still is isn't painted, so it isn't read either.
            if sanitize::pull_back(&mut doc) > 0 {
                rebuild(&mut doc);
            }
            if sanitize::above_the_page(&mut doc) > 0 {
                rebuild(&mut doc);
            }
            // The dark-mode check, on the document as it will be painted, before anything is: a
            // message that fails is prepared again on light paper and never shows dark.
            if let Some(sent) = &sent {
                let t = Instant::now();
                let area = [width_pt / zoom.max(0.01), measure_content_height(&doc)];
                let mut verdict = health::judge(health::measure(&doc, sent, options.base_style.page_bg, area, design.is_some()), sender_dark_wins);
                verdict.ms = ms_since(t, Instant::now());
                // INBOX_HTML_DEBUG_DARK: the verdict and its reasons (a debugging aid).
                if std::env::var_os("INBOX_HTML_DEBUG_DARK").is_some() {
                    eprintln!("dark: verdict {verdict} ({:.2} ms)", verdict.ms);
                }
                let light = verdict.light;
                dark_verdict = Some(verdict);
                if light {
                    return Err(None);
                }
            }
            // INBOX_HTML_DUMP_DOC=FILE: the document as prepared (after every pass), for looking at
            // what a pass did. A debugging aid; the file holds the mail's content.
            if let Some(path) = std::env::var_os("INBOX_HTML_DUMP_DOC") {
                let _w = std::fs::write(path, sanitize::serialize(&doc, "", ""));
            }
            let content_height = clamp_doc_height(measure_content_height(&doc) * zoom);
            let transparent_backdrop = options.transparent_page && surface_mode == SurfaceMode::AppPage;
            let mut stored = StoredDoc {
                doc,
                width_pt,
                height_pt: content_height,
                scale,
                zoom,
                scheme,
                backdrop_rgba,
                transparent_backdrop,
                find_ink: options.base_style.find_ink,
                adapt,
                simple,
                narrow_floor: options.narrow_floor,
                design_width_pt: design,
                selection: options.base_style.selection_color,
                sel_anchor: (0.0, 0.0),
                sel_backward: false,
                marks: Vec::new(),
                current_mark: None,
            };

            // Pre-paint tile 0 (0..min(height, 512 pt)) at display scale: serves BOTH as the
            // zero-latency first frame tile AND as the pixel probe for blank-render detection!
            let tile0_h = content_height.clamp(1.0, INITIAL_TILE_HEIGHT_PT);
            let initial_tile = paint_stored_tile(&mut stored, 0.0, tile0_h);
            stage("tile0");
            let leading_blank_pt = leading_blank(&initial_tile, stored.backdrop_rgba, stored.transparent_backdrop) / scale;

            let mut verdict = detect::detect_anomalies(
                stored.doc.as_ref(),
                &initial_tile.rgba,
                initial_tile.width_px,
                initial_tile.height_px,
                content_height,
                // An image-only body with no available picture still needs the text fallback.
                // While pictures are arriving, leave its place for the next preparation.
                pre.expects_text_or_alts || (pre.missing_picture_only && !options.images_pending),
            );

            // The first tile can be an empty hero slot. Only positive paint evidence
            // below it can overturn a blank verdict; leave other fallback reasons alone.
            let mut next_tile = None;
            if verdict.reasons == [FallbackReason::BlankRender] && content_height > tile0_h {
                let h = (content_height - tile0_h).min(INITIAL_TILE_HEIGHT_PT);
                let tile = paint_stored_tile(&mut stored, tile0_h, h);
                let confirmed = if detect::blank_tile(&tile) {
                    // A long spacer need not cost one paint per tile. Probe the first
                    // later text or picture at its laid-out position, at most once.
                    detect::next_content_y(&stored, tile0_h + h).is_some_and(|y| {
                        let h = (content_height - y).min(INITIAL_TILE_HEIGHT_PT);
                        !detect::blank_tile(&paint_stored_tile(&mut stored, y, h))
                    })
                } else {
                    next_tile = Some(tile);
                    true
                };
                if confirmed {
                    verdict.reasons.clear();
                    verdict.should_fallback = false;
                }
            }

            // The pictures the app's verdict found to be trackers, by their address's key: Show
            // never has them, and nothing else is fetched for that address either.
            let trackers: HashSet<String> = pre.tracker_urls.iter().cloned().collect();
            // What Show may download: the pictures behind the placeholders and the backgrounds
            // the laid-out document has, as the URL parser writes them (Blitz asks for them that
            // way). Read from the document, not the source text: a URL in a comment or an
            // attribute Blitz never reads promised a style sheet (round 8's attacker).
            let norm = |u: &str| parsed(u);
            let promised: HashSet<String> = pre.blocked_img_urls.iter().map(|u| norm(u)).chain(document_backgrounds(stored.doc.as_ref()).iter().map(|u| norm(u))).collect();
            let mut blocked = pre.blocked_img_urls;
            blocked.extend(net.blocked_urls());
            let pictures: Vec<String> = {
                let mut seen = HashSet::new();
                blocked.iter().map(|u| norm(u)).filter(|u| promised.contains(u) && !inbox_domain::url_key(u).is_some_and(|k| trackers.contains(&k)) && guard::fetch_allowed(u) && seen.insert(u.clone())).collect()
            };
            // What Show would bring that anyone would see: not the pictures it found to be
            // trackers or hidden pictures, nor fonts and stylesheets.
            let not_seen = |u: &str| {
                let path = u.split(['?', '#']).next().unwrap_or(u).to_ascii_lowercase();
                inbox_domain::url_key(u).is_some_and(|k| trackers.contains(&k)) || [".woff", ".woff2", ".ttf", ".otf", ".eot", ".css"].iter().any(|e| path.ends_with(e)) || path.contains("fonts.googleapis.com")
            };
            let blocked_pictures = blocked.iter().filter(|u| preprocess::is_remote_url(u) && !not_seen(u)).collect::<HashSet<_>>().len();
            let design_on_page = design.is_some() && (white_dropped || cleared.white_boxes > 0);

            let stats = PrepareStats {
                preprocess_ms: ms_since(t_pre0, t_parse0),
                parse_ms: ms_since(t_parse0, t_resolve0),
                resolve_ms: ms_since(t_resolve0, t_resolve1),
                first_tile_paint_ms: initial_tile.paint_ms,
                detect_ms: verdict.detector_ms,
            };

            // What the reader needs for its first frames, made here and not on the interface
            // thread: the tiles that fill a tall window, and what a screen reader reads.
            let (more_tiles, a11y_nodes) = if verdict.should_fallback {
                (Vec::new(), Vec::new())
            } else {
                let mut tiles = Vec::new();
                let mut y = INITIAL_TILE_HEIGHT_PT;
                // INBOX_HTML_PRE_TILES=N: paint N ahead instead (a measuring aid).
                let screen = options.first_screen_pt.map_or(PRE_TILES, |h| ((h / INITIAL_TILE_HEIGHT_PT).ceil() as usize).clamp(1, PRE_TILES));
                let pre_tiles = std::env::var("INBOX_HTML_PRE_TILES").ok().and_then(|v| v.parse().ok()).unwrap_or(screen);
                while y < content_height && tiles.len() + 1 < pre_tiles {
                    let h = (content_height - y).min(INITIAL_TILE_HEIGHT_PT);
                    tiles.push(next_tile.take().unwrap_or_else(|| paint_stored_tile(&mut stored, y, h)));
                    y += INITIAL_TILE_HEIGHT_PT;
                }
                stage("more_tiles");
                let a11y = a11y::collect(&stored.doc, stored.zoom);
                stage("a11y");
                (tiles, a11y)
            };
            // The colour the message paints to its edges, as laid out and drawn (its first tiles).
            let painted: Vec<&PaintedTile> = std::iter::once(&initial_tile).chain(&more_tiles).collect();
            let ground = ground::page_ground(&stored.doc, &painted, stored.backdrop_rgba);
            let surface = ground::surface_box(&stored.doc, stored.zoom);
            stage("ground");

            Ok((stored, (blocked, pictures, (pre.tracker_urls, pre.tracker_services)), verdict, stats, (initial_tile, more_tiles, a11y_nodes), (overflow_pt, design, cleared, leading_blank_pt, blocked_pictures, design_on_page, ground, surface)))
        }));

        let (stored, (blocked_remote_urls, picture_urls, (picture_trackers, tracker_services)), fallback_verdict, stats, (initial_tile, more_tiles, a11y_nodes), (overflow_pt, design_width_pt, cleared, leading_blank_pt, blocked_pictures, design_on_page, ground, surface)) = match res.map_err(|_| PrepareError::EnginePanic)? {
            Ok(prepared) => prepared,
            Err(Some(refused)) => return Err(refused),
            Err(None) => return Ok(Prepared::Light(dark_verdict.unwrap_or_default())),
        };
        let doc_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let height_pt = stored.height_pt;
        let stored_zoom = stored.zoom;
        let transparent_backdrop = stored.transparent_backdrop;
        let footprint = footprint_of(stored.doc.as_ref());
        let chrome = chrome_lookalike(&stored.doc);
        self.docs.insert(doc_id, stored);

        Ok(Prepared::Meta(Box::new(PreparedMeta {
            dark_verdict,
            chrome,
            doc_id,
            width_pt,
            height_pt,
            scale,
            appearance,
            surface_mode,
            backdrop_rgba,
            transparent_backdrop,
            blocked_remote_urls,
            picture_urls,
            picture_trackers,
            tracker_services,
            remote_fetch_count: net.remote_fetch_count(),
            cid_served_count: net.cid_served_count(),
            data_served_count: net.data_served_count(),
            fallback_verdict,
            stats,
            initial_tile,
            more_tiles,
            a11y: a11y_nodes,
            overflow_pt,
            zoom: stored_zoom,
            design_width_pt,
            themed_ink: force_ink,
            white_dropped,
            cleared,
            leading_blank_pt,
            blocked_pictures,
            design_on_page,
            ground,
            surface,
            footprint,
            columns,
        })))
    }
}

/// A design narrower than this (points) is a block in a message, not its layout: a signature's
/// table (300 pt in Ryan's own replies), a card. The narrowest phone layout is 320.
const MIN_DESIGN: f32 = 320.0;

/// Whether the source names a layout width a design has (360 to 1200 px: `width="600"`,
/// `WIDTH=600`, `width: 640px`, `max-width:600px`), a hint that it lays out as a design.
fn fixed_width_hint(html: &str) -> bool {
    let b = html.as_bytes();
    let mut from = 0;
    while from + 5 <= b.len() {
        let Some(rel) = b[from..].windows(5).position(|w| w.eq_ignore_ascii_case(b"width")) else {
            break;
        };
        let at = from + rel;
        from = at + 5;
        let mut j = from;
        let mut saw_eq = false;
        while j < b.len() && matches!(b[j], b' ' | b'\t' | b'=' | b':' | b'"' | b'\'') {
            if b[j] == b'=' {
                saw_eq = true;
            }
            j += 1;
        }
        let start = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j == start || j - start > 4 {
            continue;
        }
        let quoted = start > from && matches!(b[start - 1], b'"' | b'\'') && b.get(j).is_some_and(|c| matches!(c, b'"' | b'\''));
        let unquoted_attr = saw_eq && b.get(j).is_none_or(|c| matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/'));
        let px = b.get(j..j + 2).is_some_and(|s| s.eq_ignore_ascii_case(b"px"));
        if (quoted || unquoted_attr || px) && html[start..j].parse::<u32>().is_ok_and(|w| (360..=1200).contains(&w)) {
            return true;
        }
    }
    false
}

/// What a message's source says about it, before anything is parsed.
struct Source<'a> {
    /// The HTML as it's laid out (its white backgrounds gone when `white_dropped`).
    html: std::borrow::Cow<'a, str>,
    white_dropped: bool,
    appearance: EmailAppearance,
    /// Ink-only mail shown as unstyled (`PrepareOptions::follow_theme_ink`).
    force_ink: bool,
    /// `preprocess::sender_dark`: dark rules of its own, and Outlook's dark marks.
    sender_dark: bool,
    outlook_dark: bool,
}

impl<'a> Source<'a> {
    fn read(html: &'a [u8], options: &PrepareOptions) -> Source<'a> {
        let html_lossy = String::from_utf8_lossy(html);
        // Whether the mail only inks its text is decided on what it sent: dropping white
        // backgrounds takes away the band, not the sender's type.
        let ink_only = preprocess::ink_only(&html_lossy);
        let white_dropped = options.white_as_page && preprocess::white_only(&html_lossy);
        let html_lossy = if white_dropped {
            std::borrow::Cow::Owned(preprocess::without_backgrounds(&html_lossy))
        } else {
            html_lossy
        };
        let mut appearance = preprocess::classify_appearance(&html_lossy);
        let (sender_dark, outlook_dark) = preprocess::sender_dark(&html_lossy);
        let force_ink = options.follow_theme_ink
            && matches!(appearance, EmailAppearance::Unstyled | EmailAppearance::LightDesigned)
            && ink_only
            // Ink that hides words keeps them hidden only while it's there to be judged
            // (`sanitize::unseen_and_fixed`): in the theme's own they came out as plain as the rest.
            && (sender_dark || outlook_dark || !preprocess::ink_hides(&html_lossy));
        if force_ink {
            appearance = EmailAppearance::Unstyled;
        }
        Source { html: html_lossy, white_dropped, appearance, force_ink, sender_dark, outlook_dark }
    }
}

/// Which preparation of a message this is (`prepare_checked`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// As the options say.
    Plain,
    /// Dark, then checked: stops before painting when the check fails.
    Check,
    /// Light mode's own, on paper in the dark window (the check failed).
    Paper,
}

/// A preparation, or the verdict that sends it to light paper.
enum Prepared {
    Meta(Box<PreparedMeta>),
    Light(DarkVerdict),
}

impl Prepared {
    /// The prepared document. Only `Pass::Check` stops for paper, so the others always give one.
    fn meta(self) -> Result<PreparedMeta, PrepareError> {
        match self {
            Prepared::Meta(meta) => Ok(*meta),
            Prepared::Light(_) => Err(PrepareError::EnginePanic),
        }
    }
}

/// Shared HTML engine holding one dedicated background thread with the initialized system font
/// index (including math/symbol fallbacks) and cached UA stylesheets.
///
/// Cheap to clone (Arc) and Send + Sync: call prepare() from any background worker thread without
/// blocking the UI thread.
#[derive(Clone)]
pub struct HtmlEngine {
    tx: Arc<worker::Tx>,
    init_ms: f64,
}

impl Default for HtmlEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl HtmlEngine {
    /// Start the shared HTML engine worker and warm system fonts + math/symbol fallbacks (~50 ms).
    pub fn new() -> Self {
        let (tx, init_ms) = worker::start();
        Self {
            tx: Arc::new(tx),
            init_ms,
        }
    }

    /// Start a paired (interactive UI, speculative background) HTML engine sharing one font
    /// index and decoded image cache, so background read-ahead never blocks an interactive open.
    pub fn new_pair() -> (Self, Self) {
        let (ui_tx, bg_tx, init_ms) = worker::start_pair();
        (
            Self { tx: Arc::new(ui_tx), init_ms },
            Self { tx: Arc::new(bg_tx), init_ms },
        )
    }

    /// Time taken to initialize the shared font context, in milliseconds.
    pub fn init_ms(&self) -> f64 {
        self.init_ms
    }

    /// Parse, sanitize, resolve styles, lay out, pre-paint tile 0, and run the post-layout anomaly
    /// detector. Callable from any background thread; never performs network I/O of its own.
    pub fn prepare(
        &self,
        html: &[u8],
        inline_parts: &[InlinePart],
        options: &PrepareOptions,
    ) -> Result<PreparedHtml, PrepareError> {
        if html.len() > options.max_html_bytes {
            return Err(PrepareError::TooLarge {
                bytes: html.len(),
                limit: options.max_html_bytes,
            });
        }
        let chars = text_chars(html);
        if chars > MAX_TEXT_CHARS {
            return Err(PrepareError::TooMuchText { chars, limit: MAX_TEXT_CHARS });
        }
        if !options.width_pt.is_finite()
            || options.width_pt <= 0.0
            || !options.scale.is_finite()
            || options.scale <= 0.0
        {
            return Err(PrepareError::InvalidGeometry);
        }

        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WorkerCmd::Prepare {
                html: html.to_vec(),
                inline_parts: inline_parts.to_vec(),
                options: Box::new(options.clone()),
                reply: reply_tx,
            })
            .map_err(|_| PrepareError::WorkerClosed)?;

        let meta = worker::answer(&reply_rx).map_err(|_| PrepareError::WorkerClosed)??;
        Ok(PreparedHtml {
            tx: Arc::clone(&self.tx),
            doc_id: meta.doc_id,
            width_pt: meta.width_pt,
            height_pt: meta.height_pt,
            scale: meta.scale,
            appearance: meta.appearance,
            surface_mode: meta.surface_mode,
            backdrop_rgba: meta.backdrop_rgba,
            transparent_backdrop: meta.transparent_backdrop,
            blocked_remote_urls: meta.blocked_remote_urls,
            picture_urls: meta.picture_urls,
            picture_trackers: meta.picture_trackers,
            tracker_services: meta.tracker_services,
            remote_fetch_count: meta.remote_fetch_count,
            cid_served_count: meta.cid_served_count,
            data_served_count: meta.data_served_count,
            fallback_verdict: meta.fallback_verdict,
            dark_verdict: meta.dark_verdict,
            stats: meta.stats,
            initial_tile: Some(meta.initial_tile),
            more_tiles: meta.more_tiles,
            a11y: Some(meta.a11y),
            overflow_pt: meta.overflow_pt,
            zoom: meta.zoom,
            design_width_pt: meta.design_width_pt,
            themed_ink: meta.themed_ink,
            white_dropped: meta.white_dropped,
            cleared: meta.cleared,
            leading_blank_pt: meta.leading_blank_pt,
            blocked_pictures: meta.blocked_pictures,
            design_on_page: meta.design_on_page,
            ground: meta.ground,
            surface: meta.surface,
            relayout: None,
            footprint: meta.footprint,
            columns: meta.columns,
            released: false,
            chrome: Some(meta.chrome),
        })
    }
}

/// A laid-out HTML email ready for tiled painting and interaction.
///
/// Send + Drop-safe: dropping PreparedHtml automatically frees the underlying Blitz DOM on the
/// worker thread.
pub struct PreparedHtml {
    tx: Arc<worker::Tx>,
    doc_id: u64,
    width_pt: f32,
    height_pt: f32,
    scale: f32,
    appearance: EmailAppearance,
    surface_mode: SurfaceMode,
    backdrop_rgba: [u8; 4],
    transparent_backdrop: bool,
    blocked_remote_urls: Vec<String>,
    /// What Show downloads (`PreparedHtml::picture_urls`).
    picture_urls: Vec<String>,
    /// The pictures the pass found to be trackers, by key (`PreparedHtml::picture_trackers`).
    picture_trackers: Vec<String>,
    /// The services that serve them (`PreparedHtml::tracker_services`).
    tracker_services: Vec<String>,
    remote_fetch_count: usize,
    cid_served_count: usize,
    data_served_count: usize,
    fallback_verdict: FallbackVerdict,
    stats: PrepareStats,
    initial_tile: Option<PaintedTile>,
    more_tiles: Vec<PaintedTile>,
    a11y: Option<Vec<A11yNode>>,
    overflow_pt: f32,
    zoom: f32,
    design_width_pt: Option<f32>,
    themed_ink: bool,
    white_dropped: bool,
    cleared: Cleared,
    leading_blank_pt: f32,
    blocked_pictures: usize,
    design_on_page: bool,
    /// `ground`, as last laid out.
    ground: Option<[u8; 3]>,
    /// `surface_box_pt`, as last laid out.
    surface: Option<[f32; 4]>,
    /// A relayout on its way (`relayout_then`): its answer, and the width and scale asked for.
    relayout: Option<(mpsc::Receiver<RelayoutResult>, f32, f32)>,
    /// Its elements, laid-out text and pictures' bytes as prepared (`approx_bytes`), kept here
    /// so a budget never waits on the worker for it.
    footprint: (usize, usize, usize),
    /// The columns its tables claim.
    columns: usize,
    /// Released (`release`): the worker no longer holds it; what's kept is what a re-show needs.
    released: bool,
    /// `chrome_lookalike`, asked before it was released.
    chrome: Option<bool>,
    /// The dark-mode check's verdict (`DarkModePolicy::AdaptOrLight`).
    dark_verdict: Option<DarkVerdict>,
}

const _: fn() = || {
    fn assert_send<T: Send>() {}
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send::<PreparedHtml>();
    assert_send_sync::<HtmlEngine>();
};

impl Drop for PreparedHtml {
    fn drop(&mut self) {
        let _ = self
            .tx
            .send(WorkerCmd::DropDoc {
                doc_id: self.doc_id,
            })
            .ok();
    }
}

impl PreparedHtml {
    pub fn width_pt(&self) -> f32 {
        self.width_pt
    }

    pub fn height_pt(&self) -> f32 {
        self.height_pt
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn appearance(&self) -> EmailAppearance {
        self.appearance
    }

    pub fn surface_mode(&self) -> SurfaceMode {
        self.surface_mode
    }

    pub fn backdrop_rgba(&self) -> [u8; 4] {
        self.backdrop_rgba
    }

    /// True if at least one remote URL (image, stylesheet, font, CSS url(), iframe) was blocked.
    pub fn has_blocked_remote_content(&self) -> bool {
        !self.blocked_remote_urls.is_empty()
    }

    pub fn blocked_remote_urls(&self) -> &[String] {
        &self.blocked_remote_urls
    }

    /// What Show downloads for this message: the pictures its placeholders and backgrounds
    /// promised, and nothing else.
    pub fn picture_urls(&self) -> Vec<String> {
        self.picture_urls.clone()
    }

    /// The pictures the pass found to be trackers, by their address's key
    /// (`inbox_domain::url_key`): never downloaded; on the desktop, a redirect to one is not
    /// followed either.
    pub fn picture_trackers(&self) -> &[String] {
        &self.picture_trackers
    }

    /// The services that serve the message's tracking pictures, each once.
    pub fn tracker_services(&self) -> &[String] {
        &self.tracker_services
    }

    /// Number of remote fetches forwarded to the host RemoteFetcher (always 0 when blocked).
    pub fn remote_fetch_count(&self) -> usize {
        self.remote_fetch_count
    }

    pub fn cid_served_count(&self) -> usize {
        self.cid_served_count
    }

    pub fn data_served_count(&self) -> usize {
        self.data_served_count
    }

    /// The dark-mode check's verdict and its reasons: None when it didn't run (light mode, another
    /// policy, or a surface kept from before with `PrepareOptions::keep_light`).
    pub fn dark_verdict(&self) -> Option<&DarkVerdict> {
        self.dark_verdict.as_ref()
    }

    /// Post-layout fallback decision from the anomaly detector.
    pub fn fallback_verdict(&self) -> &FallbackVerdict {
        &self.fallback_verdict
    }

    pub fn stats(&self) -> &PrepareStats {
        &self.stats
    }

    /// How far the laid-out content reaches past the width it was laid out at, in points, as
    /// prepared (0 when it fits): what a reader clips at its right edge.
    pub fn overflow_pt(&self) -> f32 {
        self.overflow_pt
    }

    /// Points per CSS pixel as prepared: below 1 when the mail was wider than its width and was
    /// scaled down to fit.
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// The width the sender designed the mail at, in points, when it has one: a container of
    /// fixed width (a table `width="600"`, a `max-width: 640px` wrapper, a class that sets one)
    /// holding most of the message. None for prose-like mail that reflows to any width
    /// (replies, notifications, simple transactional mail): a reader gives that exactly its
    /// text column, and designed mail its own width up to a cap. Decided once, as prepared, on
    /// the mail's own layout (before fitting or dark adaptation).
    pub fn design_width_pt(&self) -> Option<f32> {
        self.design_width_pt
    }

    /// The width the sender's media queries were decided for (`media_width`): a design laid
    /// out at its own width sees a desktop's. For an export (`ExportOptions::width_pt`), so a
    /// printout shows what was read. (A design whose desktop layout didn't fit was laid out with
    /// its queries at its width instead; this doesn't know that.)
    pub fn media_width_pt(&self) -> f32 {
        media_width(self.width_pt, self.design_width_pt)
    }

    /// Whether the mail was wider than its width and was scaled down to fit (`zoom` < 1).
    pub fn fitted(&self) -> bool {
        self.zoom < 0.999
    }

    /// Whether the mail's own text colours and fonts were set aside for the base style
    /// (`PrepareOptions::follow_theme_ink`).
    pub fn themed_ink(&self) -> bool {
        self.themed_ink
    }

    /// Whether the mail's white backgrounds were dropped (`PrepareOptions::white_as_page`).
    pub fn white_dropped(&self) -> bool {
        self.white_dropped
    }

    /// What preparation took away of the sender's that isn't their design.
    pub fn cleared(&self) -> Cleared {
        self.cleared
    }

    /// How many of the blocked remote addresses are pictures someone would see: not tracking
    /// pixels or hidden pictures, nor fonts and stylesheets. With none, there's nothing to offer
    /// to show (a code host's notification blocks only its 1 x 1 pixel).
    pub fn blocked_pictures(&self) -> usize {
        self.blocked_pictures
    }

    /// A fixed design whose white was dropped (`white_as_page`, or only small boxes were
    /// coloured): it sits on the reader's page with no card, so the reader can line it up with
    /// the message header instead of centring it.
    pub fn design_on_page(&self) -> bool {
        self.design_on_page
    }

    /// How far from the top (points) the message shows only its background: nothing drawn.
    /// Measured on the first tile, so at most its height.
    pub fn leading_blank_pt(&self) -> f32 {
        self.leading_blank_pt
    }

    /// The colour the message paints to its own edges from top to bottom, under its design (the
    /// sender's page: the body's or the outermost full-width wrapper's background, as drawn, dark
    /// mode's adaptation included), when it differs from the reader's page; None when the
    /// reader's page shows at its edges, or when that isn't certain (a picture or gradient, a band
    /// or picture reaching an edge). For a host that carries it on past the message's sides, so
    /// the message isn't a box on a box. Follows relayouts.
    pub fn ground(&self) -> Option<[u8; 3]> {
        self.ground.filter(|_| self.surface_mode == SurfaceMode::AppPage)
    }

    /// The colour the message paints to its own edges whatever its surface (`ground` is only
    /// the app page's): on light paper, the colour a host carries the sheet on in, when not the
    /// paper's own.
    pub fn edge_colour(&self) -> Option<[u8; 3]> {
        self.ground
    }

    /// The sheet the message paints of its own, `[left, top, right, bottom]` in points as laid
    /// out (`ground::surface_box`): its largest box with a background, across the first to the
    /// last thing shown in its columns, when everything shown is within them. For a host that
    /// rounds and clips the message to it. Follows relayouts.
    pub fn surface_box_pt(&self) -> Option<[f32; 4]> {
        self.surface
    }

    /// Take the pre-painted tile 0 (0..min(height, 512 pt)) computed off-thread during prepare().
    /// Allows the UI layer to display the first frame with 0 ms raster work on the UI thread.
    pub fn take_initial_tile(&mut self) -> Option<PaintedTile> {
        self.initial_tile.take()
    }

    /// The tiles after the first that `prepare` painted too (up to `PRE_TILES` in all, enough to
    /// fill a tall window), in order, each `INITIAL_TILE_HEIGHT_PT` high but the last.
    pub fn take_more_tiles(&mut self) -> Vec<PaintedTile> {
        std::mem::take(&mut self.more_tiles)
    }

    /// What `accessible` would return for the layout as prepared, made with it on the worker;
    /// None once taken or after a relayout.
    pub fn take_accessible(&mut self) -> Option<Vec<A11yNode>> {
        self.a11y.take()
    }

    /// Lays the document out again at a new width or scale without waiting for it: `landed` runs
    /// on the worker once it's done (the host's wake), and `relayout_landed` then takes the new
    /// height. Until then the width, scale and height are the old ones, and the caller shouldn't
    /// ask the worker anything it would wait for (it would wait behind the layout). One already
    /// on its way is answered first; ask again for the next.
    pub fn relayout_then(&mut self, width_pt: f32, scale: f32, landed: impl FnOnce() + Send + 'static) -> bool {
        self.relayout_with_tiles_then(width_pt, scale, None, landed)
    }

    /// Like `relayout_then`, additionally pre-painting `prepaint = Some((first_tile, count, tile_h))`
    /// on the worker before replying so the host swaps in freshly painted tiles atomically.
    pub fn relayout_with_tiles_then(
        &mut self,
        width_pt: f32,
        scale: f32,
        prepaint: Option<(usize, usize, f32)>,
        landed: impl FnOnce() + Send + 'static,
    ) -> bool {
        if self.released || !width_pt.is_finite() || width_pt <= 0.0 || !scale.is_finite() || scale <= 0.0 || self.relayout.is_some() {
            return false;
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        let sent = self
            .tx
            .send(WorkerCmd::Relayout { doc_id: self.doc_id, width_pt, scale, prepaint, reply: reply_tx, then: Some(Box::new(landed)) })
            .is_ok();
        if sent {
            self.relayout = Some((reply_rx, width_pt.max(120.0), scale.clamp(0.5, 4.0)));
        }
        sent
    }

    /// A relayout asked for with `relayout_then` is on its way.
    pub fn relayout_pending(&self) -> bool {
        self.relayout.is_some()
    }

    /// The width and scale of the relayout on its way, if any.
    pub fn relayout_target(&self) -> Option<(f32, f32)> {
        self.relayout.as_ref().map(|(_, w, s)| (*w, *s))
    }

    /// The new height and any pre-painted visible tiles once the relayout asked for has landed
    /// (and the document's width, scale and height are the new ones); None while it's on its way.
    pub fn relayout_landed(&mut self) -> Option<(f32, Vec<(usize, PaintedTile)>)> {
        let (rx, w, s) = self.relayout.as_ref()?;
        match rx.try_recv() {
            Ok(res) => {
                let (w, s) = (*w, *s);
                self.relayout = None;
                self.initial_tile = None;
                self.more_tiles.clear();
                self.a11y = None;
                let (h, tiles, ground, surface) = res?;
                self.width_pt = w;
                self.scale = s;
                self.height_pt = h;
                self.ground = ground;
                self.surface = surface;
                Some((h, tiles))
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.relayout = None;
                None
            }
        }
    }

    /// What assistive technology reads, gathered on the worker without waiting: the answer
    /// arrives on the returned receiver, then `landed` runs (the host's wake).
    pub fn accessible_then(&self, landed: impl FnOnce() + Send + 'static) -> mpsc::Receiver<Vec<A11yNode>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let _sent = self.tx.send(WorkerCmd::Accessible { doc_id: self.doc_id, reply: reply_tx, then: Some(Box::new(landed)) }).is_ok();
        reply_rx
    }

    /// Re-layout the already-parsed document at a new column width or display scale (~0.5 ms).
    pub fn relayout(&mut self, width_pt: f32, scale: f32) -> f32 {
        if !width_pt.is_finite() || width_pt <= 0.0 || !scale.is_finite() || scale <= 0.0 {
            return self.height_pt;
        }
        self.initial_tile = None;
        self.more_tiles.clear();
        self.a11y = None;
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .tx
            .send(WorkerCmd::Relayout {
                doc_id: self.doc_id,
                width_pt,
                scale,
                prepaint: None,
                reply: reply_tx,
                then: None,
            })
            .is_ok()
            && let Ok(Some((h, _, ground, surface))) = worker::answer(&reply_rx)
        {
            self.width_pt = width_pt.max(120.0);
            self.scale = scale.clamp(0.5, 4.0);
            self.height_pt = h;
            self.ground = ground;
            self.surface = surface;
        }
        self.height_pt
    }

    /// Paint a single vertical tile covering [y_pt, y_pt + height_pt) at self.scale().
    pub fn paint_tile(&mut self, y_pt: f32, height_pt: f32) -> PaintedTile {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .tx
            .send(WorkerCmd::PaintTile {
                doc_id: self.doc_id,
                y_pt,
                height_pt,
                reply: reply_tx,
            })
            .is_ok()
            && let Ok(Some(tile)) = worker::answer(&reply_rx)
        {
            return tile;
        }
        let width_px = (self.width_pt * self.scale).round().max(1.0) as u32;
        let height_px = (height_pt.max(1.0) * self.scale).round().max(1.0) as u32;
        PaintedTile {
            y_pt: y_pt.max(0.0),
            height_pt: height_pt.max(1.0),
            width_px,
            height_px,
            // A tile the worker couldn't paint shows the message's backdrop, not white.
            rgba: (if self.transparent_backdrop { [0, 0, 0, 0] } else { self.backdrop_rgba })
                .repeat((width_px as usize) * (height_px as usize)),
            paint_ms: 0.0,
        }
    }

    /// Paints a tile like `paint_tile` but on the worker without waiting: `deliver` gets it
    /// there, once painted (never, if the document is gone first). For a host that hands the
    /// pixels to its renderer from any thread, so no tile is rastered on the interface thread.
    pub fn paint_tile_then(&self, y_pt: f32, height_pt: f32, deliver: impl FnOnce(PaintedTile) + Send + 'static) {
        let _sent = self.tx.send(WorkerCmd::PaintTileThen { doc_id: self.doc_id, y_pt, height_pt, deliver: Box::new(deliver) }).is_ok();
    }

    /// Hit-test document-local coordinates (x_pt, y_pt) for a safe link destination
    /// (http://, https://, mailto:, tel:). Never opens or navigates anything.
    pub fn hit_link(&self, x_pt: f32, y_pt: f32) -> Option<String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WorkerCmd::HitLink {
                doc_id: self.doc_id,
                x_pt,
                y_pt,
                reply: reply_tx,
            })
            .ok()?;
        worker::answer(&reply_rx).ok().flatten()
    }

    /// Start a text selection anchor at document-local (x_pt, y_pt).
    pub fn begin_selection(&mut self, x_pt: f32, y_pt: f32) -> bool {
        self.begin_selection_clicks(x_pt, y_pt, 1)
    }

    /// Start a selection at (x_pt, y_pt) for the `clicks`th click of a run: a caret on the
    /// first, the word under the pointer on the second, its paragraph on the third.
    pub fn begin_selection_clicks(&mut self, x_pt: f32, y_pt: f32, clicks: u32) -> bool {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .tx
            .send(WorkerCmd::BeginSelection {
                doc_id: self.doc_id,
                x_pt,
                y_pt,
                clicks,
                reply: reply_tx,
            })
            .is_ok()
        {
            worker::answer(&reply_rx).unwrap_or(false)
        } else {
            false
        }
    }

    /// Extend the active text selection to document-local (x_pt, y_pt).
    pub fn extend_selection(&mut self, x_pt: f32, y_pt: f32) -> bool {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .tx
            .send(WorkerCmd::ExtendSelection {
                doc_id: self.doc_id,
                x_pt,
                y_pt,
                reply: reply_tx,
            })
            .is_ok()
        {
            worker::answer(&reply_rx).unwrap_or(false)
        } else {
            false
        }
    }

    /// Clear any active text selection. Returns true if a selection was cleared.
    pub fn clear_selection(&mut self) -> bool {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .tx
            .send(WorkerCmd::ClearSelection {
                doc_id: self.doc_id,
                reply: reply_tx,
            })
            .is_ok()
        {
            worker::answer(&reply_rx).unwrap_or(false)
        } else {
            false
        }
    }

    pub fn has_selection(&self) -> bool {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .tx
            .send(WorkerCmd::HasSelection {
                doc_id: self.doc_id,
                reply: reply_tx,
            })
            .is_ok()
        {
            worker::answer(&reply_rx).unwrap_or(false)
        } else {
            false
        }
    }

    /// What a screen reader reads of the message as laid out now: text in reading order,
    /// headings, links with their destinations, pictures by their descriptions, list items,
    /// each with its rectangle in the document's points.
    pub fn accessible(&self) -> Vec<A11yNode> {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self.tx.send(WorkerCmd::Accessible { doc_id: self.doc_id, reply: reply_tx, then: None }).is_err() {
            return Vec::new();
        }
        worker::answer(&reply_rx).unwrap_or_default()
    }

    /// Selects the whole message's text.
    pub fn select_all(&mut self) -> bool {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self.tx.send(WorkerCmd::SelectAll { doc_id: self.doc_id, reply: reply_tx }).is_err() {
            return false;
        }
        worker::answer(&reply_rx).unwrap_or(false)
    }

    /// Finds `query` in the message's visible text, ignoring case and accents, across inline
    /// elements but not across blocks, and marks every match. Returns the matches in reading
    /// order as [x, y, width, height] in points from the document's top left (a match broken
    /// over lines gets the rectangle around its pieces). An empty query clears the marks. Tiles
    /// painted before show the old marks: paint again.
    pub fn find(&mut self, query: &str) -> Vec<[f32; 4]> {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self.tx.send(WorkerCmd::Find { doc_id: self.doc_id, query: query.to_owned(), reply: reply_tx }).is_err() {
            return Vec::new();
        }
        worker::answer(&reply_rx).unwrap_or_default()
    }

    /// Whether the top of the message (its first 140 CSS px) carries words the app's own chrome
    /// uses ("Images hidden", "Show images", a From:/To: block): a mail made to look like the
    /// reader's header or its pictures line. The reader keeps its own lines outside the message's
    /// surface, so these are visibly the mail's; with this it can also say so.
    pub fn chrome_lookalike(&self) -> bool {
        if let Some(c) = self.chrome {
            return c;
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        if self.tx.send(WorkerCmd::ChromeLookalike { doc_id: self.doc_id, reply: reply_tx }).is_err() {
            return false;
        }
        worker::answer(&reply_rx).unwrap_or(false)
    }

    /// The document's elements, its laid-out text in bytes and its decoded pictures' bytes, for
    /// estimating what it keeps (`approx_bytes`).
    pub fn footprint(&self) -> (usize, usize, usize) {
        self.footprint
    }

    /// Roughly the bytes this document keeps while it's kept, its tiles not counted (the view
    /// counts those: `HtmlViewState::cached_tile_bytes`): for a reader that holds its documents
    /// to a budget. From its elements, laid-out text and decoded pictures, fitted to what the
    /// allocator measured on 272 real messages.
    pub fn approx_bytes(&self) -> usize {
        if self.released {
            return 0;
        }
        self.prepared_bytes()
    }

    /// `approx_bytes` as it was prepared, released or not: what preparing it again would keep (a
    /// budget prices a released document by this, not by a guess from its HTML that undercut
    /// it, which had it prepared and released by turns).
    pub fn prepared_bytes(&self) -> usize {
        let (nodes, text, pictures) = self.footprint;
        APPROX_BASE + nodes * APPROX_PER_NODE + text * APPROX_PER_TEXT_BYTE + self.columns * APPROX_PER_COLUMN + pictures
    }

    /// Frees the laid-out document on the worker and keeps only what showing it again needs: its
    /// size, design width, leading blank and the facts above, which stay as they were. It paints
    /// nothing, finds nothing and hits no link; prepare the message again to show it (a long
    /// conversation keeps its messages away from the window this way, at their heights).
    pub fn release(&mut self) {
        if self.released {
            return;
        }
        self.chrome = Some(self.chrome_lookalike());
        let _ = self.tx.send(WorkerCmd::DropDoc { doc_id: self.doc_id }).ok();
        self.released = true;
        self.relayout = None;
        self.initial_tile = None;
        self.more_tiles.clear();
    }

    /// Released with `release`.
    pub fn released(&self) -> bool {
        self.released
    }

    /// Where the blocked pictures' stand-ins are, [x, y, width, height] in points from the
    /// document's top left (for measuring how much of a screen they take).
    pub fn placeholder_rects(&self) -> Vec<[f32; 4]> {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self.tx.send(WorkerCmd::PlaceholderRects { doc_id: self.doc_id, reply: reply_tx }).is_err() {
            return Vec::new();
        }
        worker::answer(&reply_rx).unwrap_or_default()
    }

    /// Makes match `index` (from `find`) the current one, painted strong and ringed, or none.
    /// Returns where it is now, in points, to bring into view (after a new layout too).
    pub fn set_current_match(&mut self, index: Option<usize>) -> Option<[f32; 4]> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx.send(WorkerCmd::CurrentMatch { doc_id: self.doc_id, index, reply: reply_tx }).ok()?;
        worker::answer(&reply_rx).ok().flatten()
    }

    /// Currently selected plain text, for copying to the host clipboard: a line break between
    /// blocks, a tab between a row's cells, list items with their bullet or number, links by
    /// their text.
    pub fn selected_text(&self) -> Option<String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WorkerCmd::SelectedText {
                doc_id: self.doc_id,
                reply: reply_tx,
            })
            .ok()?;
        worker::answer(&reply_rx).ok().flatten()
    }
}

fn paint_stored_tile(stored: &mut StoredDoc, y_pt: f32, height_pt: f32) -> PaintedTile {
    let t0 = Instant::now();
    let clamped_y = y_pt.max(0.0);
    let clamped_h = height_pt.max(1.0);
    let width_px = (stored.width_pt * stored.scale).round().max(1.0) as u32;
    let height_px = (clamped_h * stored.scale).round().max(1.0) as u32;
    let bg = rgba_to_color(stored.backdrop_rgba);

    stored.doc.set_viewport_scroll(BlitzPoint {
        x: 0.0,
        y: (clamped_y / stored.zoom) as f64,
    });
    // Blitz paints a selection in a fixed light blue under the text, which hides light text in
    // dark mode. The selection is taken away for the paint and drawn over it as a tint of the
    // app's selection colour, then set again.
    let ranges = selection_ranges(stored.doc.as_ref());
    let device = f64::from(stored.scale * stored.zoom);
    let sel_rects: Vec<Rect> = ranges.iter().flat_map(|&(node, start, end)| selection_rects(stored.doc.as_ref(), node, start, end, device)).collect();
    if !ranges.is_empty() {
        stored.doc.as_mut().clear_text_selection();
    }
    let tint = rgba_to_color(stored.selection);
    // Find's marks: every match in its quiet tint, the current one strong and ringed.
    let tile = Rect::new(0.0, 0.0, width_px as f64, height_px as f64);
    let marks: Vec<(Vec<Rect>, find::Ink, bool)> = stored
        .marks
        .iter()
        .enumerate()
        .map(|(i, m)| (selection_rects(stored.doc.as_ref(), m.node, m.start, m.end, device), m.ink, stored.current_mark == Some(i)))
        .filter(|(rs, _, _)| rs.iter().any(|r| r.overlaps(tile)))
        .collect();
    let mut rgba = render_to_buffer::<VelloCpuImageRenderer, _>(
        |scene| {
            if !stored.transparent_backdrop {
                scene.fill(
                    Fill::NonZero,
                    Default::default(),
                    bg,
                    Default::default(),
                    &Rect::new(0.0, 0.0, width_px as f64, height_px as f64),
                    Default::default(),
                );
            }
            paint_scene(
                scene,
                stored.doc.as_mut(),
                (stored.scale * stored.zoom) as f64,
                width_px,
                height_px,
                0,
                0,
            );
            for r in &sel_rects {
                scene.fill(Fill::NonZero, Default::default(), tint, Default::default(), r, Default::default());
            }
            paint_marks(scene, &marks, stored.scale as f64);
        },
        width_px,
        height_px,
    );
    // `VelloCpuImageRenderer` writes premultiplied RGBA8; convert semi-transparent pixels to
    // straight alpha so hosts like Rune composite antialiased text cleanly over any surface.
    if stored.transparent_backdrop {
        for px in rgba.chunks_exact_mut(4) {
            let a = u32::from(px[3]);
            if a > 0 && a < 255 {
                px[0] = ((u32::from(px[0]) * 255 + a / 2) / a).min(255) as u8;
                px[1] = ((u32::from(px[1]) * 255 + a / 2) / a).min(255) as u8;
                px[2] = ((u32::from(px[2]) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    if let (Some(first), Some(last)) = (ranges.first(), ranges.last()) {
        let (a, f) = if stored.sel_backward { ((last.0, last.2), (first.0, first.1)) } else { ((first.0, first.1), (last.0, last.2)) };
        stored.doc.as_mut().set_text_selection(a.0, a.1, f.0, f.1);
    }
    stored.doc.set_viewport_scroll(BlitzPoint::ZERO);

    PaintedTile {
        y_pt: clamped_y,
        height_pt: clamped_h,
        width_px,
        height_px,
        rgba,
        paint_ms: ms_since(t0, Instant::now()),
    }
}

/// The word around byte `at` of `text` (letters, digits, and the marks inside words), on char
/// boundaries.
fn word_at(text: &str, at: usize) -> (usize, usize) {
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '\'' | '’' | '-' | '.' | '@');
    let at = at.min(text.len());
    let mut start = at;
    for (i, c) in text[..at].char_indices().rev() {
        if !word(c) {
            break;
        }
        start = i;
    }
    let mut end = at;
    for (i, c) in text[at..].char_indices() {
        if !word(c) {
            break;
        }
        end = at + i + c.len_utf8();
    }
    // Trailing dots and dashes belong to the sentence, not the word.
    while end > start && text[..end].ends_with(['.', '-']) {
        end -= 1;
    }
    (start, end)
}

/// The rectangles, in device pixels of the tile being painted, that bytes `start..end` of inline
/// root `node`'s text occupy.
fn selection_rects(doc: &blitz_dom::BaseDocument, node: blitz_dom::NodeId, start: usize, end: usize, device: f64) -> Vec<Rect> {
    use parley::{Affinity, Cursor, Selection};
    let Some(n) = doc.get_node(node) else { return Vec::new() };
    let Some(text) = n.element_data().and_then(|e| e.inline_layout_data.as_ref()) else { return Vec::new() };
    let Some(b) = doc.get_client_bounding_rect(node) else { return Vec::new() };
    let l = n.final_layout();
    let (ox, oy) = (b.x + f64::from(l.padding.left + l.border.left), b.y + f64::from(l.padding.top + l.border.top + text.block_offset));
    let layout = &text.layout;
    let s = f64::from(layout.scale());
    let sel = Selection::new(Cursor::from_byte_index(layout, start, Affinity::Downstream), Cursor::from_byte_index(layout, end, Affinity::Downstream));
    let mut out = Vec::new();
    sel.geometry_with(layout, |r, _| {
        out.push(Rect::new((ox + r.x0 / s) * device, (oy + r.y0 / s) * device, (ox + r.x1 / s) * device, (oy + r.y1 / s) * device));
    });
    out
}

/// One rectangle around `rects`, as [x, y, width, height].
fn union_pt(rects: &[Rect]) -> [f32; 4] {
    let u = rects.iter().copied().reduce(|a, b| a.union(b)).unwrap_or_default();
    [u.x0 as f32, u.y0 as f32, u.width() as f32, u.height() as f32]
}

/// Find's marks over a painted tile: a tint each, the current match's stronger and ringed 1.5 pt
/// in the accent. Where the tint wouldn't show on the sender's ground (`Ink::ring_only`) every
/// match is ringed instead, the others thinner and fainter. `scale` is device pixels a point.
fn paint_marks(scene: &mut impl anyrender::PaintScene, marks: &[(Vec<Rect>, find::Ink, bool)], scale: f64) {
    for (rects, ink, current) in marks {
        let fill = rgba_to_color(if *current { ink.strong } else { ink.quiet });
        for r in rects {
            let r = r.inflate(1.0, 0.0);
            if !ink.ring_only {
                scene.fill(Fill::NonZero, Default::default(), fill, Default::default(), &r, Default::default());
            }
            if *current || ink.ring_only {
                let (width, ring) = if *current { (1.5, ink.ring) } else { (1.0, [ink.ring[0], ink.ring[1], ink.ring[2], 170]) };
                let shape = peniko::kurbo::RoundedRect::from_rect(r.inflate(scale, scale), 2.0 * scale);
                scene.stroke(&peniko::kurbo::Stroke::new(width * scale), Default::default(), rgba_to_color(ring), Default::default(), &shape, Default::default());
            }
        }
    }
}

/// An address as the URL parser writes it (Blitz asks for pictures that way): the text itself
/// when the parser won't take it.
fn parsed(url: &str) -> String {
    let norm = preprocess::normalize_remote_url(url);
    blitz_traits::net::Url::parse(&norm).map(|u| u.to_string()).unwrap_or(norm)
}

/// The remote pictures the laid-out document's elements have as backgrounds (`background-image`
/// as resolved: a sender's style sheet, a `background` attribute, a style attribute).
fn document_backgrounds(base: &blitz_dom::BaseDocument) -> Vec<String> {
    let mut out = Vec::new();
    for (id, node) in base.tree().iter() {
        if !node.is_element() || node.primary_styles().is_none() {
            continue;
        }
        let v = base.resolved_style_value(id, "background-image");
        let mut rest = v.as_str();
        while let Some(at) = rest.find("url(") {
            let after = &rest[at + 4..];
            let end = after.find(')').unwrap_or(after.len());
            let u = after[..end].trim().trim_matches(['"', '\'']).trim();
            if u.starts_with("https://") || u.starts_with("http://") {
                out.push(u.to_owned());
            }
            rest = &after[end..];
        }
    }
    out
}

/// The document's inline roots (the boxes that lay out text) in reading order.
pub(crate) fn inline_roots(doc: &blitz_dom::BaseDocument) -> Vec<blitz_dom::NodeId> {
    let mut out = Vec::new();
    let Some(root) = doc.try_root_element() else { return out };
    let mut stack = vec![root.id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else { continue };
        // An inline root's own text is in its layout; inline blocks and tables inside it lay out
        // their own text, so the walk goes on into it for those.
        if node.flags.is_inline_root() && node.element_data().and_then(|e| e.inline_layout_data.as_ref()).is_some_and(|t| !t.text.trim().is_empty()) {
            out.push(id);
        }
        let kids: Vec<blitz_dom::NodeId> = match node.layout_children.borrow().as_ref() {
            Some(l) => l.to_vec(),
            None => node.children.to_vec(),
        };
        stack.extend(kids.into_iter().rev());
    }
    out
}

/// The nearest ancestor of `id` (itself included) that is one of `tags`.
fn ancestor(doc: &blitz_dom::BaseDocument, id: blitz_dom::NodeId, tags: &[&str]) -> Option<blitz_dom::NodeId> {
    let mut cur = Some(id);
    while let Some(c) = cur {
        let node = doc.get_node(c)?;
        if node.element_data().is_some_and(|e| tags.contains(&e.name.local.as_ref())) {
            return Some(c);
        }
        cur = node.parent.or_else(|| node.layout_parent.get());
    }
    None
}

/// The selection's ranges. Blitz walks a table's cells twice when the selection crosses a table
/// (through its rows' DOM children and through the table's own list of cells), so a copied table
/// came out twice and was tinted twice: each inline root counts once, where it first appears.
fn selection_ranges(doc: &blitz_dom::BaseDocument) -> Vec<(blitz_dom::NodeId, usize, usize)> {
    let mut seen: HashSet<blitz_dom::NodeId> = HashSet::new();
    doc.get_text_selection_ranges().into_iter().filter(|(n, _, _)| seen.insert(*n)).collect()
}

/// The selection as plain text (`PreparedHtml::selected_text`).
fn selection_text(doc: &blitz_dom::BaseDocument) -> Option<String> {
    let ranges = selection_ranges(doc);
    let mut out = String::new();
    let mut last: Option<blitz_dom::NodeId> = None;
    let mut marked: HashSet<blitz_dom::NodeId> = HashSet::new();
    let mut ol_cache: HashMap<blitz_dom::NodeId, HashMap<blitz_dom::NodeId, i64>> = HashMap::new();
    // Where the message ends as drawn: words laid out below it or past its right edge aren't
    // drawn (the reader paints to here), so they're neither copied nor spoken
    // (`a11y::within_message`).
    let end_x = doc.try_root_element().map_or(f32::MAX, |r| r.final_layout().size.width.max(1.0));
    let end_y = content_height(doc);
    // SVG's words (`<text>`, drawn by the SVG renderer, never laid out as text, so no range holds
    // them) go in where they stand in the document: between two ranges they fall between, and
    // before the first or after the last when the whole message is selected. They were spoken
    // but not copied (round 8's attacker).
    let order = dom_order(doc);
    let svg = svg_words(doc);
    let at = |n: blitz_dom::NodeId| order.get(&n).copied().unwrap_or(0);
    let roots = inline_roots(doc);
    let whole = match (ranges.first(), ranges.last()) {
        (Some(&(a, sa, _)), Some(&(b, _, eb))) => {
            sa == 0 && roots.first() == Some(&a) && roots.last() == Some(&b) && doc.get_node(b).and_then(|n| n.element_data()).and_then(|e| e.inline_layout_data.as_ref()).is_some_and(|t| eb >= t.text.len())
        }
        _ => false,
    };
    let mut after_svg = false;
    let mut since = if whole { Some(0usize) } else { None };
    let put_svg = |out: &mut String, from: usize, to: usize, after_svg: &mut bool| {
        for (o, words) in &svg {
            if *o >= from && *o < to {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(words);
                *after_svg = true;
            }
        }
    };
    let last_order = ranges.last().map_or(0, |r| at(r.0));
    for (node, start, end) in ranges {
        if let Some(from) = since {
            put_svg(&mut out, from, at(node), &mut after_svg);
        }
        since = Some(at(node) + 1);
        // (And past its right edge, where the message's box cuts it off: judged by where the
        // words themselves are laid out, as a right-aligned link can run past an edge its
        // block starts inside.)
        let rects = selection_rects(doc, node, start, end, 1.0);
        if !rects.is_empty() && rects.iter().all(|r| r.y0 >= f64::from(end_y) || r.x0 >= f64::from(end_x)) {
            continue;
        }
        let Some(t) = doc.get_node(node).and_then(|n| n.element_data()).and_then(|e| e.inline_layout_data.as_ref()) else { continue };
        // A run inside something not displayed keeps the text an earlier width laid out (a
        // phone layout's hidden duplicate cell): it isn't drawn, so it isn't copied.
        let mut up = Some(node);
        let mut shown = true;
        while let Some(a) = up {
            let Some(an) = doc.get_node(a) else { break };
            if an.is_element() && (an.primary_styles().is_none() || doc.resolved_style_value(a, "display") == "none") {
                shown = false;
                break;
            }
            up = an.parent;
        }
        if !shown {
            continue;
        }
        if end > t.text.len() || start >= end {
            continue;
        }
        let piece: String = t.text[start..end].char_indices().filter(|&(i, _)| !t.is_inline_box_char(start + i)).map(|(_, c)| c).collect();
        let piece = piece.replace('\u{a0}', " ");
        if piece.trim().is_empty() {
            continue;
        }
        if after_svg {
            out.push('\n');
            after_svg = false;
        } else if let Some(prev) = last {
            let row = |n| ancestor(doc, n, &["td", "th"]).and_then(|c| doc.get_node(c)).and_then(|c| c.parent);
            let same_row = row(prev).is_some() && row(prev) == row(node) && ancestor(doc, prev, &["td", "th"]) != ancestor(doc, node, &["td", "th"]);
            out.push(if same_row { '\t' } else { '\n' });
        }
        // A list item's marker, once, where the item starts.
        if let Some(li) = ancestor(doc, node, &["li"])
            && start == 0
            && marked.insert(li)
        {
            let list = doc.get_node(li).and_then(|n| n.parent);
            let ordered = list.and_then(|l| doc.get_node(l)).and_then(|l| l.element_data()).is_some_and(|e| &*e.name.local == "ol");
            // The number as drawn (`start`, `value`, `reversed`), the same one speech says;
            // a marker drawn inside the item is in its laid-out words already.
            let inside = doc.resolved_style_value(li, "list-style-position") == "inside";
            if ordered {
                if let Some(list_id) = list
                    && !inside
                    && let Some(&n) = ol_cache.entry(list_id).or_insert_with(|| a11y::ol_numbers(doc, list_id)).get(&li)
                {
                    out.push_str(&format!("{n}. "));
                }
            } else if !inside {
                out.push_str("\u{2022} ");
            }
        }
        out.push_str(piece.trim_end_matches(' '));
        last = Some(node);
    }
    if whole {
        put_svg(&mut out, last_order + 1, usize::MAX, &mut after_svg);
    }
    (!out.trim().is_empty()).then_some(out)
}

/// Each node's place in document order (depth first, from the root).
fn dom_order(doc: &blitz_dom::BaseDocument) -> HashMap<blitz_dom::NodeId, usize> {
    let mut order = HashMap::new();
    let Some(root) = doc.try_root_element() else { return order };
    let mut stack = vec![root.id];
    while let Some(id) = stack.pop() {
        order.insert(id, order.len());
        if let Some(n) = doc.get_node(id) {
            stack.extend(n.children.iter().rev().copied());
        }
    }
    order
}

/// The words of each drawn SVG `<text>` (its `tspan`s with it), white space collapsed, with its
/// place in document order.
fn svg_words(doc: &blitz_dom::BaseDocument) -> Vec<(usize, String)> {
    let order = dom_order(doc);
    let mut out = Vec::new();
    for (id, node) in doc.tree().iter() {
        let Some(el) = node.element_data() else { continue };
        if el.name.ns != markup5ever::ns!(svg) || &*el.name.local != "text" {
            continue;
        }
        // Drawn: styled, and nothing around it not displayed.
        let mut up = Some(id);
        let mut shown = true;
        while let Some(a) = up {
            let Some(an) = doc.get_node(a) else { break };
            if an.is_element() && (an.primary_styles().is_none() || doc.resolved_style_value(a, "display") == "none" || doc.resolved_style_value(a, "visibility") == "hidden") {
                shown = false;
                break;
            }
            up = an.parent;
        }
        if !shown {
            continue;
        }
        let mut text = String::new();
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            let Some(k) = doc.get_node(n) else { continue };
            if let Some(t) = k.text_data() {
                text.push(' ');
                text.push_str(&t.content);
            }
            stack.extend(k.children.iter().rev().copied());
        }
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !words.is_empty() {
            out.push((order.get(&id).copied().unwrap_or(0), words));
        }
    }
    out.sort_by_key(|(o, _)| *o);
    out
}

fn hit_link_in_doc(doc: &HtmlDocument, x_pt: f32, y_pt: f32) -> Option<String> {
    let hit = doc.as_ref().hit(x_pt, y_pt)?;
    let mut cur = Some(hit.node_id);
    while let Some(nid) = cur {
        let node = doc.as_ref().get_node(nid)?;
        if let Some(el) = node.element_data()
            && el.name.local == markup5ever::local_name!("a")
            && let Some(href) = el.attr(markup5ever::local_name!("href"))
        {
            let trimmed = href.trim();
            if preprocess::is_safe_link_url(trimmed) {
                return Some(trimmed.to_string());
            }
            return None;
        }
        cur = node.parent;
    }
    None
}

/// The layout viewport, `width_px` wide, with the width the sender's media queries see,
/// `media_css` CSS px, carried in its height (`sanitize::media_by_height`).
fn media_viewport(width_px: u32, scale: f32, scheme: ColorScheme, media_css: f32) -> Viewport {
    Viewport::new(width_px, (media_css * scale).round().max(1.0) as u32, scale, scheme)
}

/// The width a mail laid out `width_pt` wide shows its media queries: a fixed design laid out
/// at its own width (or wider) is on a desktop, the width its design was found at
/// (`PROBE`); anything else sees the width it's laid out at.
fn media_width(width_pt: f32, design: Option<f32>) -> f32 {
    match design {
        Some(d) if width_pt >= d - 0.5 => width_pt.max(PROBE[0]),
        _ => width_pt,
    }
}

/// Lays the document out `width_pt` wide, its queries seeing `media_width`. A design shown
/// its desktop rules that then doesn't fit the width (the design box found was narrower than
/// its desktop layout, or Blitz builds that layout wider) is laid out again with its queries
/// seeing the width it's laid out at, as before.
fn lay_out_media(doc: &mut HtmlDocument, width_pt: f32, scale: f32, scheme: ColorScheme, design: Option<f32>) {
    let width_px = (width_pt * scale).round().max(1.0) as u32;
    let media = media_width(width_pt, design);
    resize(doc, media_viewport(width_px, scale, scheme, media));
    if media > width_pt + 0.5 {
        settle(doc);
        // INBOX_HTML_DESKTOP_ONLY: keep the desktop rules however wide they lay out (a
        // debugging aid, for finding what made them too wide).
        let over = overflow_right(doc, width_pt);
        if std::env::var_os("INBOX_HTML_DEBUG_TABLES").is_some() {
            eprintln!("tables: desktop rules at {width_pt} overflow {over}");
        }
        if over > 1.0 && std::env::var_os("INBOX_HTML_DESKTOP_ONLY").is_none() {
            resize(doc, media_viewport(width_px, scale, scheme, width_pt));
        }
    }
}

/// In CSS 2.1 table layout, a single-column table wider than its only cell (e.g.
/// `<table width="100%"><tr><td align="center" width="700"><table width="700">...`) stretches that
/// single cell to fill the full table width, so `align="center"` centers the inner table. Blitz's
/// table grid gives the single cell a fixed 700 px track pinned at x = 0 inside the 1040 px table.
/// Widening such single-column cells to `width: 100%` restores standard CSS table behaviour.
fn stretch_single_column_cells(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let mut changes: Vec<(blitz_dom::NodeId, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        for (_, node) in base.tree().iter() {
            let Some(tel) = node.element_data() else { continue };
            if tel.name.local != local_name!("table") || node.primary_styles().is_none() {
                continue;
            }
            let tw = node.final_layout().size.width;
            if tw <= 0.0 {
                continue;
            }
            let mut rows = Vec::new();
            for &c in &node.children {
                let Some(cn) = base.get_node(c) else { continue };
                match cn.element_data().map(|e| e.name.local.as_ref()) {
                    Some("tr") => rows.push(c),
                    Some("tbody" | "thead" | "tfoot") => {
                        for &r in &cn.children {
                            if base.get_node(r).and_then(|n| n.element_data()).is_some_and(|e| e.name.local == local_name!("tr")) {
                                rows.push(r);
                            }
                        }
                    }
                    _ => {}
                }
            }
            if rows.is_empty() {
                continue;
            }
            let mut single_cells = Vec::new();
            let mut all_single = true;
            for r in rows {
                let Some(rn) = base.get_node(r) else { continue };
                let cells: Vec<blitz_dom::NodeId> = rn
                    .children
                    .iter()
                    .copied()
                    .filter(|&c| base.get_node(c).and_then(|n| n.element_data()).is_some_and(|e| matches!(e.name.local.as_ref(), "td" | "th")))
                    .collect();
                if cells.len() != 1 {
                    all_single = false;
                    break;
                }
                single_cells.push(cells[0]);
            }
            if !all_single {
                continue;
            }
            let hpad_table = {
                let l = node.final_layout();
                l.padding.left + l.padding.right + l.border.left + l.border.right
            };
            let inner_tw = (tw - hpad_table).max(0.0);
            for cid in single_cells {
                let Some(cn) = base.get_node(cid) else { continue };
                let Some(cel) = cn.element_data() else { continue };
                let cw = cn.final_layout().size.width;
                if cw > 0.0 && cw < inner_tw - 2.0 && declared_px(cel).is_some() {
                    let old = cel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                    let sep = if old.is_empty() { "" } else { ";" };
                    changes.push((cid, format!("{old}{sep}width:100% !important;box-sizing:border-box !important")));
                }
            }
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, style) in changes {
            m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
        }
    }
    n
}

/// Honor HTML legacy block/table centering that browsers implement via `text-align: -webkit-center`
/// / `-moz-center` (`<center>`, `<td align="center">`, `<div align="center">`, `<table align="center">`).
/// Blitz maps `align="center"` to `TextAlign::MozCenter` for inline text only and never centers
/// block or table children in Taffy layout, causing 600-700 px email tables to sit flush left in
/// wider columns.
fn center_aligned_blocks(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let mut changes: Vec<(blitz_dom::NodeId, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        let is_zero_or_auto = |v: &str| {
            let t = v.trim().to_ascii_lowercase();
            t.is_empty() || t == "auto" || t == "0" || t == "0px" || t == "0pt"
        };
        let has_explicit_nonzero_h_margin = |el: &blitz_dom::node::ElementData, id: blitz_dom::NodeId| -> bool {
            let ml = base.resolved_style_value(id, "margin-left");
            let mr = base.resolved_style_value(id, "margin-right");
            if !is_zero_or_auto(&ml) || !is_zero_or_auto(&mr) {
                return true;
            }
            let st = el.attr(local_name!("style")).unwrap_or("").to_ascii_lowercase();
            // Respect explicit asymmetric `margin-left: auto; margin-right: 0` etc.
            let has_ml = st.contains("margin-left");
            let has_mr = st.contains("margin-right");
            has_ml != has_mr
        };
        for (id, node) in base.tree().iter() {
            let Some(el) = node.element_data() else { continue };
            if node.primary_styles().is_none() {
                continue;
            }
            let tag: &str = &el.name.local;
            if matches!(tag, "html" | "body" | "head" | "style" | "script" | "title" | "tr" | "tbody" | "thead" | "tfoot" | "td" | "th") {
                continue;
            }
            let disp = base.resolved_style_value(id, "display");
            if !matches!(disp.as_str(), "table" | "block" | "flow-root" | "flex" | "grid") {
                continue;
            }
            if base.resolved_style_value(id, "float") != "none" {
                continue;
            }
            if matches!(base.resolved_style_value(id, "position").as_str(), "absolute" | "fixed") {
                continue;
            }
            let own_table_align = (tag == "table")
                .then(|| el.attr(local_name!("align")).map(|v| v.trim().to_ascii_lowercase()))
                .flatten();
            let parent_mode = node
                .parent
                .and_then(|p| base.get_node(p).filter(|pn| pn.is_element() && pn.primary_styles().is_some()).map(|pn| (p, pn)))
                .and_then(|(p, pn)| {
                    if let Some(pel) = pn.element_data() {
                        if pel.name.local == local_name!("center") {
                            return Some("center");
                        }
                        if let Some(pa) = pel.attr(local_name!("align")).map(|v| v.trim().to_ascii_lowercase()) {
                            return match pa.as_str() {
                                "center" => Some("center"),
                                "right" => Some("right"),
                                "left" => None,
                                _ => None,
                            };
                        }
                    }
                    let ta = base.resolved_style_value(p, "text-align");
                    if ta == "-moz-center" || ta == "-webkit-center" {
                        Some("center")
                    } else if ta == "-moz-right" || ta == "-webkit-right" {
                        Some("right")
                    } else {
                        None
                    }
                });
            let mode = match own_table_align.as_deref() {
                Some("center") => Some("center"),
                Some("right") => Some("right"),
                Some("left") => None,
                _ => parent_mode,
            };
            let Some(mode) = mode else { continue };
            if has_explicit_nonzero_h_margin(el, id) {
                continue;
            }
            // Only apply when the element is a table, or a block with a width/max-width constraint
            // (plain unconstrained blocks already fill 100% width).
            if tag != "table" {
                let w = base.resolved_style_value(id, "width");
                let mw = base.resolved_style_value(id, "max-width");
                let constrained = (!w.is_empty() && w != "auto" && w != "100%") || (!mw.is_empty() && mw != "none");
                if !constrained {
                    continue;
                }
            }
            let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
            let sep = if old.is_empty() { "" } else { ";" };
            let add = if mode == "center" {
                "margin-left:auto !important;margin-right:auto !important"
            } else {
                "margin-left:auto !important;margin-right:0 !important"
            };
            changes.push((id, format!("{old}{sep}{add}")));
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, style) in changes {
            m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
        }
    }
    n
}

/// Honor classic 3-cell email centering tables (`<tr><td>&nbsp;</td><td width="600">...</td><td>&nbsp;</td></tr>`,
/// used by Lee Munroe, Mailgun, etc.). In CSS 2.1 auto table layout, two unsized empty flanking
/// cells split leftover width 50/50 around a fixed middle cell; Blitz's auto table grid leaves
/// the flanking columns unsized and pins the middle cell left.
fn center_spacer_tables(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let mut changes: Vec<(blitz_dom::NodeId, markup5ever::LocalName, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        let is_empty_spacer = |cid: blitz_dom::NodeId| -> bool {
            let Some(cn) = base.get_node(cid) else { return false };
            let Some(el) = cn.element_data() else { return false };
            if !matches!(el.name.local.as_ref(), "td" | "th") {
                return false;
            }
            if el.attr(local_name!("width")).is_some_and(|w| !w.trim().is_empty()) {
                return false;
            }
            if el.attr(local_name!("style")).is_some_and(|s| s.to_ascii_lowercase().contains("width")) {
                return false;
            }
            cn.children.iter().all(|&k| {
                base.get_node(k).is_some_and(|kn| {
                    kn.text_data().is_some_and(|t| {
                        t.content.chars().all(|c| c.is_whitespace() || matches!(c, '\u{a0}' | '\u{200b}' | '\u{feff}'))
                    })
                })
            })
        };
        for (tid, node) in base.tree().iter() {
            let Some(tel) = node.element_data() else { continue };
            if tel.name.local != local_name!("table") || node.primary_styles().is_none() {
                continue;
            }
            // Only full-width outer wrapper tables.
            let full_w = tel.attr(local_name!("width")).is_some_and(|w| w.trim() == "100%")
                || tel.attr(local_name!("style")).is_some_and(|s| s.to_ascii_lowercase().replace(' ', "").contains("width:100%"));
            if !full_w {
                continue;
            }
            let mut rows = Vec::new();
            for &c in &node.children {
                let Some(cn) = base.get_node(c) else { continue };
                match cn.element_data().map(|e| e.name.local.as_ref()) {
                    Some("tr") => rows.push(c),
                    Some("tbody" | "thead" | "tfoot") => {
                        for &r in &cn.children {
                            if base.get_node(r).and_then(|n| n.element_data()).is_some_and(|e| e.name.local == local_name!("tr")) {
                                rows.push(r);
                            }
                        }
                    }
                    _ => {}
                }
            }
            if rows.is_empty() {
                continue;
            }
            let mut needs_fixed = false;
            let mut hide_spacers: Vec<blitz_dom::NodeId> = Vec::new();
            for r in rows {
                let Some(rn) = base.get_node(r) else { continue };
                let kids: Vec<blitz_dom::NodeId> = rn
                    .children
                    .iter()
                    .copied()
                    .filter(|&c| base.get_node(c).is_some_and(|n| n.is_element()))
                    .collect();
                if kids.len() != 3 {
                    continue;
                }
                let (left, mid, right) = (kids[0], kids[1], kids[2]);
                if !is_empty_spacer(left) || !is_empty_spacer(right) {
                    continue;
                }
                let Some(mn) = base.get_node(mid) else { continue };
                let Some(mel) = mn.element_data() else { continue };
                if !matches!(mel.name.local.as_ref(), "td" | "th") {
                    continue;
                }
                let mid_disp = base.resolved_style_value(mid, "display");
                if mid_disp == "block" {
                    // Mailgun pattern: `<td style="display:block; max-width:600px; margin:0 auto">`
                    // flanked by empty `<td></td>` cells. Hiding the zero-content flanking spacers
                    // lets the centered block cell use the full table width and its own `margin: 0 auto`.
                    hide_spacers.push(left);
                    hide_spacers.push(right);
                } else if let Some((wanted, inline)) = declared_width(mel) {
                    // Lee Munroe pattern: `<td>&nbsp;</td><td width="600">...</td><td>&nbsp;</td>`.
                    // Under `table-layout: fixed`, Blitz's table grid assigns `minmax(0, 1fr)` to
                    // both flanking columns, splitting free space 50/50.
                    needs_fixed = true;
                    // Fixed tracks don't shrink like the original auto-layout cell. Keep its
                    // intended width on a wide table, but let it fit a narrow picture wrapper.
                    // A width attribute must stay a hint below the sender's stylesheet rules.
                    let table_width = node.final_layout().size.width;
                    if table_width > 0.0 && wanted > table_width && base.resolved_style_value(tid, "table-layout") == "auto" {
                        if inline {
                            let old = mel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';');
                            changes.push((mid, local_name!("style"), format!("{old};width:min(100%,{wanted}px)")));
                        } else {
                            changes.push((mid, local_name!("width"), "100%".to_owned()));
                        }
                    }
                }
            }
            if needs_fixed && base.resolved_style_value(tid, "table-layout") != "fixed" {
                let old = tel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                let sep = if old.is_empty() { "" } else { ";" };
                changes.push((tid, local_name!("style"), format!("{old}{sep}table-layout:fixed")));
            }
            for sid in hide_spacers {
                if let Some(sel) = base.get_node(sid).and_then(|n| n.element_data()) {
                    let old = sel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                    let sep = if old.is_empty() { "" } else { ";" };
                    changes.push((sid, local_name!("style"), format!("{old}{sep}display:none !important")));
                }
            }
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, name, value) in changes {
            m.set_attribute(id, QualName::new(None, ns!(), name), &value);
        }
    }
    n
}

/// Prevent content-box padded table cells (e.g. `.mini-block { width: 498px; padding: 12px 75px }`
/// inside a 500 px parent cell) from overflowing their enclosing table in Blitz's table grid.
fn constrain_padded_cells(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let mut changes: Vec<(blitz_dom::NodeId, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        let Some(root) = base.try_root_element() else { return 0 };
        let vw = root.final_layout().size.width;
        for (id, node) in base.tree().iter() {
            let Some(el) = node.element_data() else { continue };
            if !matches!(el.name.local.as_ref(), "td" | "th") || node.primary_styles().is_none() {
                continue;
            }
            if base.resolved_style_value(id, "box-sizing") == "border-box" {
                continue;
            }
            let l = node.final_layout();
            let hpad = l.padding.left + l.padding.right + l.border.left + l.border.right;
            if hpad <= 1.0 {
                continue;
            }
            // Check if this cell exceeds its enclosing table or pushes past the viewport.
            let mut table = node.parent;
            while let Some(t) = table.and_then(|t| base.get_node(t)) {
                if t.element_data().is_some_and(|e| e.name.local == local_name!("table")) {
                    break;
                }
                table = t.parent;
            }
            let Some(tid) = table else { continue };
            let Some(tn) = base.get_node(tid) else { continue };
            let tw = tn.final_layout().size.width;
            let parent_w = tn.parent.and_then(|p| base.get_node(p)).map_or(vw, |pn| {
                let pl = pn.final_layout();
                (pl.size.width - pl.padding.left - pl.padding.right).max(0.0)
            });
            let cell_r = base.get_client_bounding_rect(id).map_or(0.0, |r| r.x + r.width);
            if l.size.width > parent_w + 1.0 || tw > parent_w + 1.0 || cell_r > f64::from(vw) + 1.0 {
                let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                let sep = if old.is_empty() { "" } else { ";" };
                changes.push((id, format!("{old}{sep}box-sizing:border-box !important")));
            }
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, style) in changes {
            m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
        }
    }
    n
}

/// Propagate an explicit opaque background color from `<body>` to `<html>` when `<html>` has no
/// background of its own (CSS Backgrounds 3 §2.11.2), so an email's own background reaches the
/// full edges of its box.
fn propagate_body_background(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let change = {
        let base: &blitz_dom::BaseDocument = doc;
        let Some(root) = base.try_root_element() else { return 0 };
        if ground::solid(&base.resolved_style_value(root.id, "background-color")).is_some()
            || base.resolved_style_value(root.id, "background-image").contains("url(")
        {
            return 0;
        }
        let body = base.tree().iter().find(|(_, n)| {
            n.element_data().is_some_and(|e| e.name.local == local_name!("body")) && n.primary_styles().is_some()
        });
        let Some((body_id, _)) = body else { return 0 };
        let bg = base.resolved_style_value(body_id, "background-color");
        let Some([r, g, b]) = ground::solid(&bg) else { return 0 };
        let old = root
            .element_data()
            .and_then(|e| e.attr(local_name!("style")))
            .unwrap_or("")
            .trim()
            .trim_end_matches(';')
            .to_owned();
        let sep = if old.is_empty() { "" } else { ";" };
        Some((root.id, format!("{old}{sep}background-color:rgb({r},{g},{b})")))
    };
    if let Some((root_id, style)) = change {
        let mut m = doc.mutate();
        m.set_attribute(root_id, QualName::new(None, ns!(), local_name!("style")), &style);
        1
    } else {
        0
    }
}

/// Hide pending `<img>` placeholders that had neither HTML/inline dimensions, cached intrinsic
/// dimensions, nor author CSS `width`/`height` rules, so unsized icons never inflate to a
/// synthetic placeholder box while loading; any image sized by `<style>` CSS keeps its exact box.
fn hide_unsized_pending_images(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let targets: Vec<(blitz_dom::NodeId, String)> = {
        let base: &blitz_dom::BaseDocument = doc;
        base.tree()
            .iter()
            .filter_map(|(id, node)| {
                let el = node.element_data()?;
                if el.name.local != local_name!("img")
                    || el.attr(markup5ever::LocalName::from("data-inbox-pending-unsized")).is_none()
                {
                    return None;
                }
                let styles = node.primary_styles()?;
                let pos = styles.get_position();
                let w_auto = format!("{:?}", pos.width) == "Auto";
                let h_auto = format!("{:?}", pos.height) == "Auto";
                if w_auto && h_auto {
                    let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                    let sep = if old.is_empty() { "" } else { ";" };
                    Some((id, format!("{old}{sep}display:none !important")))
                } else {
                    None
                }
            })
            .collect()
    };
    if targets.is_empty() {
        return 0;
    }
    let mut m = doc.mutate();
    for (id, style) in &targets {
        m.set_attribute(*id, QualName::new(None, ns!(), local_name!("style")), style);
    }
    targets.len()
}

/// Collapse `<img>` elements whose author CSS explicitly sets `height: 0px` (e.g. Oxygen's
/// `.force-width-gmail { min-width: 600px; height: 0px !important }` spacer hack) that Blitz's
/// replaced layout otherwise paints at natural height.
fn hide_zero_height_images(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let targets: Vec<(blitz_dom::NodeId, String)> = {
        let base: &blitz_dom::BaseDocument = doc;
        base.tree()
            .iter()
            .filter_map(|(id, node)| {
                let el = node.element_data()?;
                if el.name.local != local_name!("img") || node.final_layout().size.height <= 1.0 {
                    return None;
                }
                let styles = node.primary_styles()?;
                // resolved_style_value("height") returns the used layout height (e.g. 300px after
                // min-width aspect clamping), so inspect the computed CSS height directly.
                let h_dbg = format!("{:?}", styles.get_position().height);
                let zero_attr = el.attr(local_name!("height")).is_some_and(|h| matches!(h.trim(), "0" | "0px"));
                let zero_css = h_dbg.contains("Length(0.0)") && !h_dbg.contains("Calc");
                if zero_attr || zero_css {
                    let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                    let sep = if old.is_empty() { "" } else { ";" };
                    Some((id, format!("{old}{sep}display:none !important")))
                } else {
                    None
                }
            })
            .collect()
    };
    if targets.is_empty() {
        return 0;
    }
    let mut m = doc.mutate();
    for (id, style) in &targets {
        m.set_attribute(*id, QualName::new(None, ns!(), local_name!("style")), style);
    }
    targets.len()
}

/// CSS 2.1 §17.5.2.2: an auto-layout table expands to at least its cells' minimum content width
/// (e.g. `<table width="300"><tr><td><div style="width:400px">` expands to 400 px so it centres
/// cleanly instead of spilling 100 px right of a 300 px box), and a fixed-width or bounded table
/// whose mixed/class-styled cells exceed its container width fits them proportionally inside it.
fn fit_narrow_tables(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let mut changes: Vec<(blitz_dom::NodeId, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        let Some(root) = base.try_root_element() else { return 0 };
        let vw = root.final_layout().size.width;
        let parse_px = |v: &str| -> Option<f32> {
            let t = v.trim();
            t.strip_suffix("px").and_then(|n| n.trim().parse::<f32>().ok()).filter(|&n| n > 10.0)
        };
        for (tid, node) in base.tree().iter() {
            let Some(tel) = node.element_data() else { continue };
            if tel.name.local != local_name!("table") || node.primary_styles().is_none() {
                continue;
            }
            if base.resolved_style_value(tid, "display") == "none" {
                continue;
            }
            let tw = node.final_layout().size.width;
            if tw <= 0.0 {
                continue;
            }
            let tx = node.absolute_position(0.0, 0.0).x;
            let cells: Vec<blitz_dom::NodeId> = node.layout_children.borrow().as_ref().map(|c| c.to_vec()).unwrap_or_default();
            if cells.is_empty() {
                continue;
            }
            // Case A: single-column fixed table narrower than its cell's direct child content
            // (e.g. 47-repro-table-narrower-than-cells or Mailchimp 320px wrapper around 600px
            // body): expand the table to wrap its child so it centres/scales cleanly.
            let mut max_child_right = tx + tw;
            let mut single_col = true;
            let mut seen_parents: HashSet<Option<blitz_dom::NodeId>> = HashSet::new();
            for &c in &cells {
                let Some(cn) = base.get_node(c) else { continue };
                if !cn.element_data().is_some_and(|e| matches!(e.name.local.as_ref(), "td" | "th"))
                    || cn.primary_styles().is_none()
                    || base.resolved_style_value(c, "display") == "none"
                {
                    continue;
                }
                if !seen_parents.insert(cn.parent) {
                    single_col = false;
                }
                for &k in &cn.children {
                    let Some(kn) = base.get_node(k) else { continue };
                    if !kn.is_element() || kn.primary_styles().is_none() || base.resolved_style_value(k, "display") == "none" {
                        continue;
                    }
                    let kw = kn.final_layout().size.width;
                    if kw <= 0.0 {
                        continue;
                    }
                    let kr = kn.absolute_position(0.0, 0.0).x + kw;
                    if kr > max_child_right {
                        max_child_right = kr;
                    }
                }
            }
            if single_col && max_child_right > tx + tw + 2.0 && declared_px(tel).is_some() {
                let needed = (max_child_right - tx).ceil();
                if needed <= 2000.0 && needed > tw + 2.0 {
                    let old = tel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                    let sep = if old.is_empty() { "" } else { ";" };
                    changes.push((tid, format!("{old}{sep}width:{needed:.0}px !important")));
                    continue;
                }
            }
            // Case B: multi-cell row (including mixed px/auto or stylesheet-class widths like
            // Foundation .large-4 + .large-12 + .large-4) whose laid-out cells sum past the
            // table's width OR an enclosing fixed-width container table: rescale proportionally.
            if !single_col {
                // Nearest explicitly declared px container cap on this table or an ancestor
                // table/cell/div (never the transient viewport width, so fit_width and live
                // resize stay symmetric).
                let mut declared_cap: Option<f32> = None;
                let mut cur = Some(tid);
                while let Some(aid) = cur {
                    let Some(an) = base.get_node(aid) else { break };
                    if let Some(ael) = an.element_data() && an.primary_styles().is_some() {
                        if let Some(px) = declared_px(ael).filter(|&p| p >= 120.0) {
                            declared_cap = Some(declared_cap.map_or(px, |c| c.min(px)));
                        }
                        if let Some(px) = parse_px(&base.resolved_style_value(aid, "max-width")).filter(|&p| p >= 120.0) {
                            declared_cap = Some(declared_cap.map_or(px, |c| c.min(px)));
                        }
                        if aid != tid
                            && let Some(px) = parse_px(&base.resolved_style_value(aid, "width")).filter(|&p| p >= 120.0 && p < vw - 1.0)
                        {
                            declared_cap = Some(declared_cap.map_or(px, |c| c.min(px)));
                        }
                    }
                    cur = an.parent;
                }
                let cap_w = declared_cap.map_or(tw, |c| tw.min(c));
                let _ = vw;
                type NarrowCell = (blitz_dom::NodeId, f32, Vec<(blitz_dom::NodeId, f32)>);
                let mut rows: Vec<(Option<blitz_dom::NodeId>, Vec<NarrowCell>)> = Vec::new();
                let mut row_idx: HashMap<Option<blitz_dom::NodeId>, usize> = HashMap::new();
                for &c in &cells {
                    let Some(cn) = base.get_node(c) else { continue };
                    if !cn.element_data().is_some_and(|e| matches!(e.name.local.as_ref(), "td" | "th"))
                        || cn.primary_styles().is_none()
                        || base.resolved_style_value(c, "display") != "table-cell"
                    {
                        continue;
                    }
                    let cw = cn.final_layout().size.width;
                    let cx = cn.absolute_position(0.0, 0.0).x;
                    // Find any descendant <img> painted wider than its own cell (e.g. an unsized
                    // image inside a narrow sidebar cell that Blitz lets bleed over adjacent cells).
                    let mut wide_imgs: Vec<(blitz_dom::NodeId, f32)> = Vec::new();
                    let mut max_img_need = cw;
                    let mut stack: Vec<blitz_dom::NodeId> = cn.children.to_vec();
                    let mut seen = 0usize;
                    while let Some(d) = stack.pop() {
                        seen += 1;
                        if seen > 250 {
                            break;
                        }
                        let Some(dn) = base.get_node(d) else { continue };
                        if !dn.is_element() || dn.primary_styles().is_none() || base.resolved_style_value(d, "display") == "none" {
                            continue;
                        }
                        if dn.element_data().is_some_and(|e| e.name.local == local_name!("img")) {
                            let iw = dn.final_layout().size.width;
                            let ir = dn.absolute_position(0.0, 0.0).x + iw;
                            if iw > 0.0 && ir > cx + cw + 4.0 {
                                wide_imgs.push((d, iw));
                                max_img_need = max_img_need.max(ir - cx);
                            }
                        } else {
                            stack.extend(dn.children.iter().copied());
                        }
                    }
                    if let Some(&idx) = row_idx.get(&cn.parent) {
                        rows[idx].1.push((c, max_img_need, wide_imgs));
                    } else {
                        row_idx.insert(cn.parent, rows.len());
                        rows.push((cn.parent, vec![(c, max_img_need, wide_imgs)]));
                    }
                }
                let one_row = rows.len() == 1;
                let mut touched_table = false;
                for (_, row) in rows {
                    if row.len() < 2 {
                        continue;
                    }
                    let sum: f32 = row.iter().map(|(_, w, _)| *w).sum();
                    let has_wide_img = row.iter().any(|(_, _, imgs)| !imgs.is_empty());
                    let has_anon = row.iter().any(|(c, _, _)| {
                        base.get_node(*c)
                            .and_then(|n| n.element_data())
                            .is_some_and(|e| e.attrs().iter().any(|a| &*a.name.local == ANON))
                    });
                    if sum <= cap_w + 4.0 && !has_wide_img {
                        continue;
                    }
                    if sum > cap_w + 4.0 && !has_anon {
                        if one_row && !touched_table {
                            let old = tel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                            let sep = if old.is_empty() { "" } else { ";" };
                            let sizing = match declared_cap.filter(|&c| tw > c + 4.0) {
                                Some(c) => format!(";width:100% !important;max-width:{c:.0}px !important"),
                                None => String::new(),
                            };
                            changes.push((tid, format!("{old}{sep}table-layout:fixed !important{sizing}")));
                            touched_table = true;
                        }
                        for (c, cw, imgs) in row {
                            let Some(cel) = base.get_node(c).and_then(|n| n.element_data()) else { continue };
                            let pct = ((cw.max(1.0) / sum) * 10000.0).floor() / 100.0;
                            let old = cel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                            let sep = if old.is_empty() { "" } else { ";" };
                            changes.push((c, format!("{old}{sep}box-sizing:border-box !important;width:{pct}% !important;min-width:0 !important")));
                            let share_px = cap_w * (pct / 100.0);
                            for (img_id, iw) in imgs {
                                if iw > share_px + 2.0
                                    && let Some(iel) = base.get_node(img_id).and_then(|n| n.element_data())
                                {
                                    let iold = iel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                                    let isep = if iold.is_empty() { "" } else { ";" };
                                    changes.push((img_id, format!("{iold}{isep}max-width:100% !important;height:auto !important")));
                                }
                            }
                        }
                    } else if has_wide_img {
                        for (_, _, imgs) in row {
                            for (img_id, _) in imgs {
                                if let Some(iel) = base.get_node(img_id).and_then(|n| n.element_data()) {
                                    let iold = iel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                                    let isep = if iold.is_empty() { "" } else { ";" };
                                    changes.push((img_id, format!("{iold}{isep}max-width:100% !important;height:auto !important")));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, style) in changes {
            m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
        }
    }
    n
}

/// Extract the first short person-name text inside `root` (for deriving initials beside a broken
/// helpdesk avatar `<img>` whose own `alt` attribute is empty).
fn first_adjacent_name(base: &blitz_dom::BaseDocument, img_id: blitz_dom::NodeId) -> Option<String> {
    fn first_text_in(base: &blitz_dom::BaseDocument, root: blitz_dom::NodeId) -> Option<String> {
        let mut stack = vec![root];
        let mut visited = 0usize;
        while let Some(nid) = stack.pop() {
            visited += 1;
            if visited > 64 {
                break;
            }
            let Some(n) = base.get_node(nid) else { continue };
            if let Some(t) = n.text_data() {
                let s = t.content.trim();
                if !s.is_empty() {
                    if let Some(init) = preprocess::initials_from_name(s) {
                        return Some(init);
                    }
                    // Stop after the first substantial text run so we don't grab body prose.
                    if s.len() > 24 {
                        return None;
                    }
                }
            }
            for &c in n.children.iter().rev() {
                stack.push(c);
            }
        }
        None
    }
    // Walk up 1-3 ancestors (e.g. <img> -> <td> -> <tr>, or <img> -> <div> -> <div class="flex">)
    // and inspect the immediate following element sibling.
    let mut cur = img_id;
    for _ in 0..3 {
        let parent_id = base.get_node(cur)?.parent?;
        let parent = base.get_node(parent_id)?;
        if let Some(pos) = parent.children.iter().position(|&c| c == cur) {
            for &sib in parent.children.iter().skip(pos + 1) {
                if let Some(sn) = base.get_node(sib)
                    && sn.is_element()
                {
                    if let Some(init) = first_text_in(base, sib) {
                        return Some(init);
                    }
                    break;
                }
            }
        }
        cur = parent_id;
    }
    None
}

/// Degrade any `<img>` whose resource failed to load or decode (missing `cid:`, invalid `data:`,
/// broken/auth-gated remote URL, corrupt bytes): circular avatars become centered initials circles
/// (from `alt`/`title` or the adjacent name beside them), non-avatar images fall back to `alt`
/// text, and empty decorative circular shells collapse cleanly instead of leaving empty grey discs.
/// A drawing is painted anew for each place it's shown at: past what one message may come to, the rest are treated
/// as pictures that didn't arrive.
fn limit_drawings(doc: &mut HtmlDocument) -> usize {
    use blitz_dom::node::{ImageData, SpecialElementData};
    const MOST: u64 = 2 * blitz_dom::drawings::MAX_WEIGHT;
    let mut sum = 0;
    let mut over = Vec::new();
    for (id, node) in blitz_dom::BaseDocument::tree(doc).iter() {
        let Some(el) = node.element_data().filter(|el| {
            matches!(el.name.local, markup5ever::local_name!("img") | markup5ever::local_name!("svg"))
        }) else {
            continue;
        };
        if let SpecialElementData::Image(image) = &el.special_data
            && let ImageData::Svg(drawing) = &**image
        {
            if sum + drawing.weight > MOST {
                over.push((id, el.name.local == markup5ever::local_name!("svg")));
            } else {
                sum += drawing.weight;
            }
        }
    }
    for &(id, _) in &over {
        if let Some(el) = doc.get_node_mut(id).and_then(|n| n.element_data_mut()) {
            el.special_data = SpecialElementData::Image(Box::new(ImageData::None));
        }
    }
    let svgs: Vec<_> = over.into_iter().filter_map(|(id, is_svg)| is_svg.then_some(id)).collect();
    let mut removed = 0;
    if !svgs.is_empty() {
        let mut m = doc.mutate();
        for id in svgs {
            if m.doc.get_node(id).is_some() {
                m.remove_and_drop_node(id);
                removed += 1;
            }
        }
    }
    removed
}

fn degrade_broken_images(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    enum BrokenKind {
        Initials { text: String, w: u32, h: u32, block: bool },
        Alt { text: String, block: bool },
        Hide { hide_parent: Option<blitz_dom::NodeId> },
    }
    let broken: Vec<(blitz_dom::NodeId, BrokenKind)> = {
        let base: &blitz_dom::BaseDocument = doc;
        base.tree()
            .iter()
            .filter_map(|(id, node)| {
                let el = node.element_data()?;
                if el.name.local != local_name!("img") || node.primary_styles().is_none() {
                    return None;
                }
                if el.raster_image_data().is_some() || el.svg_data().is_some() {
                    return None;
                }
                let alt = el.attr(local_name!("alt")).unwrap_or("").trim().to_owned();
                let title = el.attr(local_name!("title")).unwrap_or("").trim().to_owned();
                let block = base.resolved_style_value(id, "display") == "block";
                let marked_avatar = el.attr(markup5ever::LocalName::from("data-inbox-broken-avatar")).is_some();
                let attrs_vec: Vec<(String, String)> = el
                    .attrs()
                    .iter()
                    .map(|a| (a.name.local.to_string(), a.value.to_string()))
                    .collect();
                let layout_sz = node.final_layout().size;
                let w = el
                    .attr(markup5ever::LocalName::from("data-inbox-avatar-w"))
                    .and_then(|v| v.parse::<u32>().ok())
                    .or_else(|| el.attr(local_name!("width")).and_then(|v| v.trim().trim_end_matches("px").parse::<u32>().ok()))
                    .or_else(|| (layout_sz.width >= 20.0).then_some(layout_sz.width.round() as u32));
                let h = el
                    .attr(markup5ever::LocalName::from("data-inbox-avatar-h"))
                    .and_then(|v| v.parse::<u32>().ok())
                    .or_else(|| el.attr(local_name!("height")).and_then(|v| v.trim().trim_end_matches("px").parse::<u32>().ok()))
                    .or_else(|| (layout_sz.height >= 20.0).then_some(layout_sz.height.round() as u32));
                let computed_radius = base.resolved_style_value(id, "border-top-left-radius");
                let computed_round = computed_radius
                    .trim_end_matches("px")
                    .trim()
                    .parse::<f32>()
                    .is_ok_and(|r| r >= 12.0)
                    || computed_radius.contains('%');
                let is_avatar = marked_avatar
                    || preprocess::is_round_avatar_attrs(&attrs_vec, w, h)
                    || (computed_round && w.or(h).is_some_and(|s| (20..=96).contains(&s)));
                if is_avatar {
                    let initials = preprocess::initials_from_name(&alt)
                        .or_else(|| preprocess::initials_from_name(&title))
                        .or_else(|| first_adjacent_name(base, id));
                    if let Some(text) = initials {
                        return Some((
                            id,
                            BrokenKind::Initials {
                                text,
                                w: w.unwrap_or(40),
                                h: h.unwrap_or(40),
                                block,
                            },
                        ));
                    }
                }
                if !alt.is_empty() {
                    return Some((id, BrokenKind::Alt { text: alt, block }));
                }
                // Check if immediate parent is an empty circular shell (no other visible content)
                // so hiding a broken avatar doesn't leave an empty grey circle wrapper behind.
                let hide_parent = node.parent.filter(|&pid| {
                    let Some(pn) = base.get_node(pid) else { return false };
                    let Some(pel) = pn.element_data() else { return false };
                    if matches!(pel.name.local.as_ref(), "body" | "html" | "td" | "tr" | "table") {
                        return false;
                    }
                    let only_child = pn.children.iter().all(|&c| {
                        c == id
                            || base
                                .get_node(c)
                                .and_then(|n| n.text_data())
                                .is_some_and(|t| t.content.trim().is_empty())
                    });
                    let pr = base.resolved_style_value(pid, "border-top-left-radius");
                    let round = pr.contains('%')
                        || pr.trim_end_matches("px").trim().parse::<f32>().is_ok_and(|r| r >= 12.0);
                    only_child && round
                });
                Some((id, BrokenKind::Hide { hide_parent }))
            })
            .collect()
    };
    if broken.is_empty() {
        return 0;
    }
    let qual_style = QualName::new(None, ns!(), local_name!("style"));
    let mut m = doc.mutate();
    for (id, kind) in &broken {
        if !m.node_has_parent(*id) {
            continue;
        }
        match kind {
            BrokenKind::Initials { text, w, h, block } => {
                let style = preprocess::avatar_initials_style(*w, *h, *block, "");
                let span = m.create_element(
                    QualName::new(None, ns!(html), local_name!("span")),
                    vec![
                        blitz_dom::Attribute { name: QualName::new(None, ns!(), "data-inbox-broken-img".into()), value: "1".into() },
                        blitz_dom::Attribute { name: qual_style.clone(), value: style },
                    ],
                );
                let tn = m.create_text_node(text);
                m.append_children(span, &[tn]);
                m.insert_nodes_before(*id, &[span]);
                m.remove_and_drop_node(*id);
            }
            BrokenKind::Alt { text, block } => {
                let disp = if *block { "block" } else { "inline-block" };
                let span = m.create_element(
                    QualName::new(None, ns!(html), local_name!("span")),
                    vec![
                        blitz_dom::Attribute { name: QualName::new(None, ns!(), "data-inbox-broken-img".into()), value: "1".into() },
                        blitz_dom::Attribute { name: qual_style.clone(), value: format!("display:{disp};max-width:100%;color:inherit;font-size:13px;line-height:1.4;opacity:0.8;overflow-wrap:anywhere;") },
                    ],
                );
                let tn = m.create_text_node(text);
                m.append_children(span, &[tn]);
                m.insert_nodes_before(*id, &[span]);
                m.remove_and_drop_node(*id);
            }
            BrokenKind::Hide { hide_parent } => {
                m.set_attribute(*id, qual_style.clone(), "display:none !important");
                if let Some(pid) = hide_parent
                    && m.node_has_parent(*pid)
                {
                    m.set_attribute(*pid, qual_style.clone(), "display:none !important");
                }
            }
        }
    }
    broken.len()
}

/// In a `table-layout: fixed` table, a cell given a share of the width (`width="100%"`) and
/// padding came out its share plus its padding in Blitz: a page table's `<td width="100%"
/// style="padding: 40px 16px">` ran 32 px past the page and cut off the card's right edge. A
/// browser keeps the padding inside the share; `box-sizing: border-box` on the cell does the
/// same here. Returns how many cells changed.
fn fixed_percent_cells(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let mut changes: Vec<(blitz_dom::NodeId, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        for (id, node) in base.tree().iter() {
            let Some(el) = node.element_data() else { continue };
            let is_cell = matches!(el.name.local.as_ref(), "td" | "th")
                || (node.primary_styles().is_some() && base.resolved_style_value(id, "display") == "table-cell");
            if !is_cell {
                continue;
            }
            let pad = node.final_layout().padding;
            if pad.left + pad.right <= 0.0 {
                continue;
            }
            let style = el.attr(local_name!("style")).unwrap_or("");
            let written = style
                .split(';')
                .filter_map(|d| d.split_once(':'))
                .rfind(|(k, _)| k.trim().eq_ignore_ascii_case("width"))
                .map(|(_, v)| v.trim().to_owned())
                .or_else(|| el.attr(local_name!("width")).map(|w| w.trim().to_owned()));
            if !written.is_some_and(|w| w.replace("!important", "").trim().ends_with('%')) {
                continue;
            }
            // The table the cell is laid out in: up through its row and row group.
            let mut table = node.parent;
            while let Some(t) = table.and_then(|t| base.get_node(t)) {
                if t.element_data().is_some_and(|e| e.name.local == local_name!("table")) {
                    break;
                }
                table = t.parent;
            }
            if table.is_none_or(|t| base.resolved_style_value(t, "table-layout") != "fixed") {
                continue;
            }
            let sep = if style.trim().is_empty() { "" } else { ";" };
            changes.push((id, format!("{}{sep}box-sizing:border-box !important", style.trim().trim_end_matches(';'))));
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, style) in changes {
            m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
        }
    }
    n
}

/// The px width an element's own markup gives it: `width:Npx` in its style attribute, else a
/// number in its `width` attribute. None for a percentage, `auto` or nothing.
pub(crate) fn declared_px(el: &blitz_dom::node::ElementData) -> Option<f32> {
    declared_width(el).map(|(w, _)| w)
}

/// `declared_px`, and whether it's written in the style attribute (else the `width` attribute).
fn declared_width(el: &blitz_dom::node::ElementData) -> Option<(f32, bool)> {
    let in_style = el.attr(markup5ever::local_name!("style")).is_some_and(|st| st.split(';').filter_map(|d| d.split_once(':')).any(|(k, _)| k.trim().eq_ignore_ascii_case("width")));
    declared_style_or_attr(el).map(|w| (w, in_style))
}

fn declared_style_or_attr(el: &blitz_dom::node::ElementData) -> Option<f32> {
    use markup5ever::local_name;
    let from_style = el.attr(local_name!("style")).and_then(|st| {
        st.split(';').filter_map(|d| d.split_once(':')).filter(|(k, _)| k.trim().eq_ignore_ascii_case("width")).last().map(|(_, v)| v.replace("!important", "").trim().to_ascii_lowercase())
    });
    match from_style {
        Some(v) => v.strip_suffix("px").and_then(|n| n.trim().parse::<f32>().ok()),
        None => el.attr(local_name!("width")).map(str::trim).filter(|w| !w.ends_with('%')).and_then(|w| w.trim_end_matches("px").parse::<f32>().ok()),
    }
    .filter(|w| *w > 0.0)
}

/// Table cells given more width than their table has (a picture's cell at `width:299px` in a
/// `width="100%"` table inside a 180 px column; a button row's 94 + 150 + 94 px with padding in a
/// 355 px table): a browser takes a cell's width as a wish the table's own width overrides and
/// shrinks a row's cells in proportion to fit; Blitz laid them out at the widths given, past
/// their table, over the next column (an address unwrapped across the message; the design's
/// desktop layout then ran past its width and took its phone layout: public 0120-0127). Each
/// cell of such a row gets its share of the row as a percentage (right at every width: a
/// percentage follows the table). Returns how many cells.
fn oversized_cells(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let mut changes: Vec<(blitz_dom::NodeId, markup5ever::LocalName, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        let px = |id: blitz_dom::NodeId, prop: &str| -> f32 { base.resolved_style_value(id, prop).trim().strip_suffix("px").and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(0.0) };
        let fixed_css_width = |n: &blitz_dom::Node| -> Option<f32> {
            let s = n.primary_styles()?;
            let w = &s.get_position().width;
            if w.is_auto() {
                return None;
            }
            let dbg = format!("{w:?}");
            if dbg.contains("Calc") || dbg.contains("FitContent") {
                return None;
            }
            let start = dbg.find("Length(")? + "Length(".len();
            let end = start + dbg[start..].find(')')?;
            dbg[start..end].trim().trim_end_matches("px").trim().parse::<f32>().ok().filter(|&v| v > 0.0)
        };
        type RowCell = (blitz_dom::NodeId, Option<f32>, f32, bool);
        for (id, node) in base.tree().iter() {
            if !node.element_data().is_some_and(|e| &*e.name.local == "table") || node.primary_styles().is_none() || base.resolved_style_value(id, "display") == "none" {
                continue;
            }
            let width = node.final_layout().size.width;
            // A table sized as a share of its container (`width="100%"`): a browser lays a row of
            // cells all given px widths out as shares of it, whatever room it gets.
            // (Declared: the resolved width is the used px width.)
            let share_table = node.element_data().is_some_and(|e| {
                e.attr(local_name!("width")).is_some_and(|w| w.trim().ends_with('%'))
                    || e.attr(local_name!("style")).is_some_and(|st| {
                        st.split(';').filter_map(|d| d.split_once(':')).any(|(k, v)| k.trim().eq_ignore_ascii_case("width") && v.replace("!important", "").trim().ends_with('%'))
                    })
            });
            let auto_table = !share_table
                && node.element_data().and_then(declared_px).is_none()
                && node.primary_styles().is_some_and(|s| s.get_position().width.is_auto());
            let cells: Vec<blitz_dom::NodeId> = node.layout_children.borrow().as_ref().map(|c| c.to_vec()).unwrap_or_default();
            // Row by row: what its cells are given, padding included (for content-box), against the table's width.
            let mut rows: Vec<(Option<blitz_dom::NodeId>, Vec<RowCell>)> = Vec::new();
            let mut row_idx: HashMap<Option<blitz_dom::NodeId>, usize> = HashMap::new();
            for c in cells {
                let Some(cn) = base.get_node(c) else { continue };
                if !cn.element_data().is_some_and(|e| matches!(&*e.name.local, "td" | "th")) || base.resolved_style_value(c, "display") == "none" {
                    continue;
                }
                let pad = px(c, "padding-left") + px(c, "padding-right") + px(c, "border-left-width") + px(c, "border-right-width");
                let border_box = base.resolved_style_value(c, "box-sizing") == "border-box";
                let extra = if border_box { 0.0 } else { pad };
                // The width the sender wrote (the resolved one is the used width, which every
                // cell has); none for a cell left to the table.
                let given = cn.element_data().and_then(declared_px).map(|w| w + extra);
                if let Some(&idx) = row_idx.get(&cn.parent) {
                    rows[idx].1.push((c, given, pad, border_box));
                } else {
                    row_idx.insert(cn.parent, rows.len());
                    rows.push((cn.parent, vec![(c, given, pad, border_box)]));
                }
            }
            let one_row = rows.len() == 1;
            // Blitz honours a cell's percentage only in the fixed table layout (its automatic one
            // takes it as `auto`: a row's empty cells, a blocked picture's or a spacer's, then
            // got no width and the text beside them the whole row, public 0306). A table of one
            // row with a width of its own lays out the same either way once every cell is a
            // share of it, so it's made fixed; a table of more rows is left automatic.
            let fixed_ok = one_row && node.element_data().is_some_and(|e| share_table || declared_width(e).is_some());
            for (_, row) in rows {
                // CSS 2.1 §17.5.2.2: a single-cell auto-width table shrinks its preferred cell
                // width to fit a capped ancestor (e.g. a centered body with `max-width: 420px`,
                // a capped outer wrapper, or a fixed-width containing cell) rather than inflating
                // past it. Keep the capped pixel width hint (a percentage on an auto table collapses
                // the table to min-content); fit_narrow_tables handles multi-column rows.
                if row.len() == 1 && auto_table {
                    if matches!(base.resolved_style_value(id, "position").as_str(), "absolute" | "fixed") {
                        continue;
                    }
                    let (c, given_decl, pad, border_box) = row[0];
                    let Some(cn) = base.get_node(c) else { continue };
                    let Some(el) = cn.element_data() else { continue };
                    let extra = if border_box { 0.0 } else { pad };
                    let Some(given) = given_decl.or_else(|| fixed_css_width(cn).map(|w| w + extra)) else {
                        continue;
                    };
                    let mut cap_room: Option<f32> = None;
                    let tl = node.final_layout();
                    let t_hpb = tl.padding.left + tl.padding.right + tl.border.left + tl.border.right;
                    let t_mw = px(id, "max-width");
                    if t_mw > 0.0 {
                        let max_inner = if base.resolved_style_value(id, "box-sizing") == "border-box" {
                            (t_mw - t_hpb).max(0.0)
                        } else {
                            t_mw
                        };
                        if max_inner > 0.0 {
                            cap_room = Some(max_inner);
                        }
                    }
                    let mut inset = t_hpb;
                    if let Some(ts) = node.primary_styles() {
                        if !ts.get_margin().margin_left.is_auto() {
                            inset += tl.margin.left.max(0.0);
                        }
                        if !ts.get_margin().margin_right.is_auto() {
                            inset += tl.margin.right.max(0.0);
                        }
                    }
                    let mut up = node.parent;
                    while let Some(aid) = up {
                        let Some(an) = base.get_node(aid) else { break };
                        up = an.parent;
                        let Some(ael) = an.element_data() else { continue };
                        let Some(as_) = an.primary_styles() else { continue };
                        let tag = ael.name.local.as_ref();
                        if matches!(tag, "tr" | "tbody" | "thead" | "tfoot") {
                            continue;
                        }
                        let disp = base.resolved_style_value(aid, "display");
                        if matches!(disp.as_str(), "inline" | "contents" | "none") {
                            continue;
                        }
                        let al = an.final_layout();
                        let hpb = al.padding.left + al.padding.right + al.border.left + al.border.right;
                        let is_cell_disp = disp == "table-cell";
                        let abox = base.resolved_style_value(aid, "box-sizing") == "border-box";
                        let used_content = (al.size.width - hpb).max(0.0);

                        // CSS 2.1 §10.4: max-width caps blocks and tables (including body), not table-cells.
                        let max_w = if is_cell_disp { 0.0 } else { px(aid, "max-width") };
                        if max_w > 0.0 {
                            let max_content = if abox { (max_w - hpb).max(0.0) } else { max_w };
                            let avail = if used_content > 0.0 { used_content.min(max_content) } else { max_content };
                            let room = (avail - inset).max(0.0);
                            if room > 0.0 {
                                cap_room = Some(cap_room.map_or(room, |r| r.min(room)));
                            }
                        }

                        // Explicit fixed pixel width (HTML attr, inline style, or stylesheet; excludes auto/%).
                        if let Some(w_px) = fixed_css_width(an) {
                            let w_content = if abox { (w_px - hpb).max(0.0) } else { w_px };
                            let avail = if used_content > 0.0 { used_content.min(w_content) } else { w_content };
                            let room = (avail - inset).max(0.0);
                            if room > 0.0 {
                                cap_room = Some(cap_room.map_or(room, |r| r.min(room)));
                            }
                            break;
                        }

                        inset += hpb;
                        if !is_cell_disp {
                            if !as_.get_margin().margin_left.is_auto() {
                                inset += al.margin.left.max(0.0);
                            }
                            if !as_.get_margin().margin_right.is_auto() {
                                inset += al.margin.right.max(0.0);
                            }
                        }
                        if tag == "html" {
                            break;
                        }
                    }
                    let Some(room) = cap_room else { continue };
                    if given <= room + 1.0 {
                        continue;
                    }
                    let floor2 = |v: f32| ((v + 1e-3) * 100.0).floor() / 100.0;
                    if declared_width(el).is_some_and(|(_, in_style)| !in_style) {
                        let target = if border_box { room } else { (room - pad).max(0.0) };
                        let px_int = (target + 1e-3).floor().max(0.0) as u32;
                        changes.push((c, local_name!("width"), px_int.to_string()));
                    } else {
                        let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                        let has_imp = old
                            .split(';')
                            .filter_map(|d| d.split_once(':'))
                            .rfind(|(k, _)| k.trim().eq_ignore_ascii_case("width"))
                            .is_some_and(|(_, v)| v.to_ascii_lowercase().contains("!important"));
                        let imp = if has_imp { " !important" } else { "" };
                        let add = format!("box-sizing:border-box{imp};width:{}px{imp}", floor2(room));
                        changes.push((c, local_name!("style"), if old.is_empty() { add } else { format!("{old};{add}") }));
                    }
                    continue;
                }
                let all_given = row.iter().all(|(_, g, _, _)| g.is_some());
                let sum: f32 = row.iter().filter_map(|(_, g, _, _)| *g).sum();
                // A row that doesn't fit its table, or that fills a share-sized table exactly (it
                // pushed the table to its own size: 0121's 398 in 398, where a browser has 375).
                // A row with room to spare is left to Blitz (`stretch_fixed_cells` spreads it).
                let filled = share_table && row.len() > 1 && (sum - width).abs() <= 1.0;
                if width <= 0.0 || sum <= 0.0 || !all_given || !(sum > width + 1.0 || filled) {
                    continue;
                }
                // (A row of one cell fills its table either way; made fixed, its padding went on top
                // of its share at a narrower width: public 0336 at 480.)
                if fixed_ok && row.len() > 1 {
                    let old = node.element_data().and_then(|e| e.attr(local_name!("style"))).unwrap_or("").trim().trim_end_matches(';').to_owned();
                    changes.push((id, local_name!("style"), if old.is_empty() { "table-layout:fixed".to_owned() } else { format!("{old};table-layout:fixed") }));
                }
                // Each cell its share of the row, padding and borders inside it, as a browser
                // shrinks (or spreads) them to fit.
                for (c, given, pad, border_box) in row {
                    let Some(given) = given else { continue };
                    let Some(el) = base.get_node(c).and_then(|n| n.element_data()) else { continue };
                    let floor = |v: f32| (v * 100.0).floor() / 100.0;
                    // Written where the sender wrote it, so it ranks as theirs did against their
                    // phone rules: a style attribute's width stays one (padding inside it, not
                    // `!important`); a `width` attribute's stays an attribute, which any style
                    // sheet rule outranks (its share of the content, padding outside it).
                    if declared_width(el).is_some_and(|(_, in_style)| in_style) {
                        let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                        let add = format!("box-sizing:border-box;width:{}%", floor(given / sum * 100.0));
                        changes.push((c, local_name!("style"), if old.is_empty() { add } else { format!("{old};{add}") }));
                    } else {
                        let content = if border_box { given / sum * width } else { (given / sum * width - pad).max(0.0) };
                        changes.push((c, local_name!("width"), format!("{}%", floor(content / width * 100.0))));
                    }
                }
            }
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, name, value) in &changes {
            m.set_attribute(*id, QualName::new(None, ns!(), name.clone()), value);
        }
    }
    n
}

/// A row of cells all given pixel widths that add up to less than their table's width: a browser
/// shares the difference out in proportion to the widths (CSS 2.1 §17.5.2.2, auto layout);
/// Blitz kept the cells at their widths and left a strip at the row's end (Mailchimp's classic
/// 130/130/130/130 in 600). Each such cell's width becomes its share of the row. Returns how many
/// cells changed.
fn stretch_fixed_cells(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let px_width = |el: &blitz_dom::node::ElementData| -> Option<f32> {
        let style = el.attr(local_name!("style")).unwrap_or("");
        let written = style
            .split(';')
            .filter_map(|d| d.split_once(':'))
            .rfind(|(k, _)| k.trim().eq_ignore_ascii_case("width"))
            .map(|(_, v)| v.trim().replace("!important", "").trim().to_owned())
            .or_else(|| el.attr(local_name!("width")).map(|w| w.trim().to_owned()))?;
        written.trim_end_matches("px").trim().parse::<f32>().ok().filter(|w| *w > 0.0)
    };
    let mut changes: Vec<(blitz_dom::NodeId, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        for (_, node) in base.tree().iter() {
            let Some(el) = node.element_data() else { continue };
            if el.name.local != local_name!("tr") {
                continue;
            }
            let cells: Vec<blitz_dom::NodeId> = node
                .children
                .iter()
                .copied()
                .filter(|&c| base.get_node(c).and_then(|n| n.element_data()).is_some_and(|e| matches!(e.name.local.as_ref() as &str, "td" | "th")))
                .collect();
            if cells.len() < 2 {
                continue;
            }
            let widths: Vec<Option<f32>> = cells.iter().map(|&c| base.get_node(c).and_then(|n| n.element_data()).and_then(px_width)).collect();
            if widths.iter().any(Option::is_none) {
                continue;
            }
            let sum: f32 = widths.iter().flatten().sum();
            // The table the row is in, and the width it was given.
            let mut table = node.parent;
            while let Some(t) = table.and_then(|t| base.get_node(t)) {
                if t.element_data().is_some_and(|e| e.name.local == local_name!("table")) {
                    break;
                }
                table = t.parent;
            }
            let Some(table_w) = table.and_then(|t| base.get_node(t)).and_then(|t| t.element_data()).and_then(px_width) else { continue };
            if sum >= table_w - 1.0 || sum < table_w * 0.5 {
                continue;
            }
            for (&c, w) in cells.iter().zip(widths.iter().flatten()) {
                let Some(el) = base.get_node(c).and_then(|n| n.element_data()) else { continue };
                let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                let sep = if old.is_empty() { "" } else { ";" };
                changes.push((c, format!("{old}{sep}width:{:.3}%", w / sum * 100.0)));
            }
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, style) in changes {
            m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
        }
    }
    n
}

/// See `PreparedHtml::chrome_lookalike`.
fn chrome_lookalike(doc: &HtmlDocument) -> bool {
    let base: &blitz_dom::BaseDocument = doc;
    let rects = Rects::of(base);
    let mut top = String::new();
    for (_, node) in base.tree().iter() {
        let Some(t) = node.text_data() else { continue };
        let Some(p) = node.parent else { continue };
        if rects.get(p).is_some_and(|[_, y, _, h]| y < 140.0 && y + h > 0.0) {
            top.push_str(&t.content);
            top.push(' ');
        }
    }
    let t = top.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    const APP: &[&str] = &["images hidden", "show images", "pictures hidden", "show pictures", "images are hidden", "load images", "remote content blocked", "verified sender"];
    APP.iter().any(|w| t.contains(w)) || (t.contains("from:") && (t.contains("to:") || t.contains("subject:") || t.contains("date:")))
}

/// Words (text, or inline elements holding some) beside a block in the same container: a browser
/// gives them an anonymous block, and so does Blitz's layout, but its selection and the
/// accessibility walk don't reach them: "Select All" in a message whose body text followed a
/// paragraph copied nothing at all, and VoiceOver skipped that text. Each such run is put in a
/// real block of its own (a div marked `data-inbox-run`), which lays out as the anonymous one did.
/// Returns how many runs were wrapped; the caller resolves again when any were.
fn wrap_inline_runs(doc: &mut HtmlDocument) -> usize {
    // INBOX_HTML_NO_RUNS: off, to measure what it changes (a debugging aid).
    if std::env::var_os("INBOX_HTML_NO_RUNS").is_some() {
        return 0;
    }
    use markup5ever::{QualName, local_name, ns};
    let block_level = |d: &str| matches!(d, "block" | "flow-root" | "list-item" | "table" | "flex" | "grid" | "table-caption");
    let mut runs: Vec<Vec<blitz_dom::NodeId>> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        for (id, node) in base.tree().iter() {
            let Some(el) = node.element_data() else { continue };
            if node.primary_styles().is_none() || matches!(el.name.local.as_ref() as &str, "html" | "head" | "style" | "script" | "title" | "table" | "tbody" | "thead" | "tfoot" | "tr" | "ul" | "ol" | "select") {
                continue;
            }
            if !matches!(base.resolved_style_value(id, "display").as_str(), "block" | "flow-root" | "list-item" | "table-cell" | "table-caption" | "inline-block") {
                continue;
            }
            // A float is out of the flow (words beside it share its line), not a block here.
            let in_flow_block = |c: blitz_dom::NodeId| base.get_node(c).is_some_and(|n| n.is_element() && n.primary_styles().is_some() && block_level(&base.resolved_style_value(c, "display")) && base.resolved_style_value(c, "float") == "none" && !matches!(base.resolved_style_value(c, "position").as_str(), "absolute" | "fixed"));
            let has_block = node.children.iter().any(|&c| in_flow_block(c));
            if !has_block {
                continue;
            }
            let mut run: Vec<blitz_dom::NodeId> = Vec::new();
            let mut words = false;
            let mut flush = |run: &mut Vec<blitz_dom::NodeId>, words: &mut bool| {
                if *words && !run.is_empty() {
                    runs.push(std::mem::take(run));
                }
                run.clear();
                *words = false;
            };
            for &c in &node.children {
                let Some(cn) = base.get_node(c) else { continue };
                if let Some(t) = cn.text_data() {
                    words |= !t.content.trim().is_empty();
                    run.push(c);
                    continue;
                }
                if !cn.is_element() || cn.primary_styles().is_none() {
                    run.push(c);
                    continue;
                }
                let d = base.resolved_style_value(c, "display");
                // A float as wide as its parent (a builder's `<p style="float:left;width:100%">`
                // spacer) is a line break: what follows goes below it, so it ends a run and stays
                // out of it. Wrapped with the button after it, the button was set beside it, past
                // the edge.
                let wide_float = base.resolved_style_value(c, "float") != "none" && cn.final_layout().size.width >= node.final_layout().size.width * 0.9;
                if d == "none" {
                    run.push(c);
                } else if in_flow_block(c) || wide_float {
                    flush(&mut run, &mut words);
                } else {
                    // An inline element: words if it holds any.
                    words |= has_words(base, c);
                    run.push(c);
                }
            }
            flush(&mut run, &mut words);
        }
    }
    if runs.is_empty() {
        return 0;
    }
    let mut m = doc.mutate();
    for run in &runs {
        let div = m.create_element(QualName::new(None, ns!(html), local_name!("div")), vec![blitz_dom::Attribute { name: QualName::new(None, ns!(), "data-inbox-run".into()), value: String::new() }]);
        m.insert_nodes_before(run[0], &[div]);
        m.append_children(div, run);
    }
    drop(m);
    runs.len()
}

/// Blitz lays out no side padding or margin on an inline element: a nav's links written
/// `.nav a { padding: 0 6px }` ran together ("HomeAboutWorksBlog"). An inline element with
/// a few words (a link, a badge) and side space becomes an inline block, which Blitz spaces as a
/// browser spaces the inline; without a fill its top and bottom space go, as an inline's do
/// nothing to the line in a browser. Returns how many.
fn side_space(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let px = |v: String| v.trim().trim_end_matches("px").parse::<f32>().unwrap_or(0.0);
    let mut changes: Vec<(blitz_dom::NodeId, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        for (id, node) in base.tree().iter() {
            let Some(el) = node.element_data() else { continue };
            if node.primary_styles().is_none() || !matches!(el.name.local.as_ref() as &str, "a" | "span" | "b" | "strong" | "em" | "i" | "font" | "small" | "u") {
                continue;
            }
            if base.resolved_style_value(id, "display") != "inline" {
                continue;
            }
            let side = ["padding-left", "padding-right", "margin-left", "margin-right"].iter().map(|p| px(base.resolved_style_value(id, p))).fold(0.0f32, f32::max);
            if side < 0.5 || ["margin-left", "margin-right"].iter().any(|p| px(base.resolved_style_value(id, p)) < 0.0) {
                continue;
            }
            // A few words, nothing laid out as a block or a break inside.
            let mut words = 0usize;
            let mut plain = true;
            let mut stack: Vec<blitz_dom::NodeId> = node.children.iter().copied().collect();
            while let Some(c) = stack.pop() {
                let Some(cn) = base.get_node(c) else { continue };
                if let Some(t) = cn.text_data() {
                    words += t.content.chars().filter(|ch| !ch.is_whitespace()).count();
                    continue;
                }
                if cn.is_element() {
                    let d = base.resolved_style_value(c, "display");
                    if cn.element_data().is_some_and(|e| e.name.local == local_name!("br")) || !matches!(d.as_str(), "inline" | "none" | "inline-block") {
                        plain = false;
                        break;
                    }
                    stack.extend(cn.children.iter().copied());
                }
            }
            if !plain || words == 0 || words > 60 {
                continue;
            }
            let filled = ground::solid(&base.resolved_style_value(id, "background-color")).is_some() || base.resolved_style_value(id, "background-image").contains("url(");
            let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
            let sep = if old.is_empty() { "" } else { ";" };
            let flat = if filled { "" } else { ";padding-top:0 !important;padding-bottom:0 !important;margin-top:0 !important;margin-bottom:0 !important" };
            changes.push((id, format!("{old}{sep}display:inline-block !important{flat}")));
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, style) in changes {
            m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
        }
    }
    n
}

/// A table whose first row gives its cells no widths, while a later row with as many cells gives
/// each a percentage (an invoice's header over its "80%" / "20%" item rows): Blitz fixes the
/// columns from the first row and split them evenly, so "Total" sat mid-row far from its amount.
/// A browser takes every row's widths; the first row's cells get those widths here, and the table
/// fixed layout (where Blitz honours them). Returns how many elements changed.
fn share_column_widths(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let pct = |el: &blitz_dom::node::ElementData| -> Option<String> {
        let style = el.attr(local_name!("style")).unwrap_or("");
        let w = style
            .split(';')
            .filter_map(|d| d.split_once(':'))
            .rfind(|(k, _)| k.trim().eq_ignore_ascii_case("width"))
            .map(|(_, v)| v.trim().replace("!important", "").trim().to_owned())
            .or_else(|| el.attr(local_name!("width")).map(|w| w.trim().to_owned()))?;
        w.ends_with('%').then_some(w)
    };
    let cells_of = |base: &blitz_dom::BaseDocument, row: blitz_dom::NodeId| -> Vec<blitz_dom::NodeId> {
        base.get_node(row).map_or(Vec::new(), |r| {
            r.children.iter().copied().filter(|&c| base.get_node(c).and_then(|n| n.element_data()).is_some_and(|e| matches!(e.name.local.as_ref() as &str, "td" | "th"))).collect()
        })
    };
    let mut changes: Vec<(blitz_dom::NodeId, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        for (_, node) in base.tree().iter() {
            if !node.element_data().is_some_and(|e| e.name.local == local_name!("table")) {
                continue;
            }
            // The table's rows, through its row groups.
            let mut rows: Vec<blitz_dom::NodeId> = Vec::new();
            for &c in &node.children {
                let Some(cn) = base.get_node(c) else { continue };
                match cn.element_data().map(|e| e.name.local.to_string()).as_deref() {
                    Some("tr") => rows.push(c),
                    Some("tbody" | "thead" | "tfoot") => rows.extend(cn.children.iter().copied().filter(|&r| base.get_node(r).and_then(|n| n.element_data()).is_some_and(|e| e.name.local == local_name!("tr")))),
                    _ => {}
                }
            }
            let Some(&first) = rows.first() else { continue };
            let head = cells_of(base, first);
            let spans = |c: blitz_dom::NodeId| base.get_node(c).and_then(|n| n.element_data()).and_then(|e| e.attr(local_name!("colspan"))).is_some_and(|s| s.trim() != "1");
            if head.len() < 2 || head.iter().any(|&c| spans(c) || base.get_node(c).and_then(|n| n.element_data()).is_some_and(|e| pct(e).is_some() || e.attr(local_name!("width")).is_some())) {
                continue;
            }
            let Some(widths) = rows[1..].iter().find_map(|&r| {
                let cells = cells_of(base, r);
                (cells.len() == head.len() && !cells.iter().any(|&c| spans(c)))
                    .then(|| cells.iter().map(|&c| base.get_node(c).and_then(|n| n.element_data()).and_then(pct)).collect::<Option<Vec<String>>>())
                    .flatten()
            }) else {
                continue;
            };
            // Blitz's automatic table layout ignores cells' percentages; its fixed layout takes
            // the first row's, which now carries them.
            if let Some(tel) = node.element_data() {
                let old = tel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                let sep = if old.is_empty() { "" } else { ";" };
                changes.push((node.id, format!("{old}{sep}table-layout:fixed !important")));
            }
            for (&c, w) in head.iter().zip(widths) {
                let Some(el) = base.get_node(c).and_then(|n| n.element_data()) else { continue };
                let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                let sep = if old.is_empty() { "" } else { ";" };
                changes.push((c, format!("{old}{sep}width:{w}")));
            }
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, style) in changes {
            m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
        }
    }
    n
}

/// Whether element `id` holds any words (non-blank text) below it.
fn has_words(base: &blitz_dom::BaseDocument, id: blitz_dom::NodeId) -> bool {
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        let Some(node) = base.get_node(n) else { continue };
        if node.text_data().is_some_and(|t| !t.content.trim().is_empty()) {
            return true;
        }
        stack.extend(node.children.iter().copied());
    }
    false
}

/// Whether nearly all the area the mail paints is dark (luminance under 0.2), counting each box's
/// own background over its area (so nested boxes count again where they repaint).
fn mostly_dark(doc: &HtmlDocument) -> bool {
    let (dark, light) = painted_tones(doc);
    // Nearly all of it: a light card left in a dark design is a slab on the dark page.
    dark > 0.0 && light <= (dark + light) * 0.05
}

/// The painted area that is dark (luminance under 0.2) and light (over 0.5), each box's own
/// background over its area.
fn painted_tones(doc: &HtmlDocument) -> (f64, f64) {
    let base: &blitz_dom::BaseDocument = doc;
    let (mut dark, mut light) = (0.0f64, 0.0f64);
    for (id, node) in base.tree().iter() {
        if !node.is_element() || node.primary_styles().is_none() {
            continue;
        }
        let Some(c) = ground::solid(&base.resolved_style_value(id, "background-color")) else { continue };
        let size = node.final_layout().size;
        let area = f64::from(size.width) * f64::from(size.height);
        let lum = (0.2126 * f64::from(c[0]) + 0.7152 * f64::from(c[1]) + 0.0722 * f64::from(c[2])) / 255.0;
        if lum < 0.2 {
            dark += area;
        } else if lum > 0.5 {
            light += area;
        }
    }
    (dark, light)
}

fn outlook_marks_off(doc: &mut HtmlDocument) {
    use markup5ever::{QualName, local_name, ns};
    let body = {
        let base: &blitz_dom::BaseDocument = doc;
        let Some(root) = base.try_root_element() else { return };
        root.children.iter().copied().find(|&c| base.get_node(c).and_then(|n| n.element_data()).is_some_and(|e| e.name.local == local_name!("body")))
    };
    let Some(body) = body else { return };
    let mut m = doc.mutate();
    for k in ["data-ogsc", "data-ogsb"] {
        m.clear_attribute(body, QualName::new(None, ns!(), markup5ever::LocalName::from(k)));
    }
}

/// `data-ogsc` and `data-ogsb` on the body (see the caller).
fn outlook_marks(doc: &mut HtmlDocument) {
    use markup5ever::{QualName, local_name, ns};
    let body = {
        let base: &blitz_dom::BaseDocument = doc;
        let Some(root) = base.try_root_element() else { return };
        root.children.iter().copied().find(|&c| base.get_node(c).and_then(|n| n.element_data()).is_some_and(|e| e.name.local == local_name!("body")))
    };
    let Some(body) = body else { return };
    let mut m = doc.mutate();
    for k in ["data-ogsc", "data-ogsb"] {
        m.set_attribute(body, QualName::new(None, ns!(), markup5ever::LocalName::from(k)), "");
    }
}

/// A mail has no window to fill: the page is as tall as what's in it. Senders write
/// `html, body { height: 100% !important }` (Cerberus, most starter kits) for a browser's window;
/// against the reader's 10 px layout viewport that held the page, and a `height="100%"` table in it,
/// to 10 px, and the message collapsed. The two get `height: auto` in their own style, which wins
/// over any style sheet.
fn free_page_height(doc: &mut HtmlDocument) {
    use markup5ever::{QualName, local_name, ns};
    let mut changes: Vec<(blitz_dom::NodeId, String)> = Vec::new();
    {
        let base: &blitz_dom::BaseDocument = doc;
        let Some(root) = base.try_root_element() else { return };
        let body = root.children.iter().copied().find(|&c| base.get_node(c).and_then(|n| n.element_data()).is_some_and(|e| e.name.local == local_name!("body")));
        let mut targets: Vec<blitz_dom::NodeId> = std::iter::once(root.id).chain(body).collect();
        // Also free percentage heights on top-level page wrapper tables/divs directly under <body>
        // (or inside a direct <center> wrapper), since html/body are now auto-height and Blitz's
        // table grid otherwise clamps wrapper rows to the synthetic media-viewport height.
        let is_pct_height = |el: &blitz_dom::node::ElementData| {
            el.attr(local_name!("height")).is_some_and(|h| h.trim().ends_with('%'))
                || el.attr(local_name!("style")).is_some_and(|s| {
                    s.split(';').filter_map(|d| d.split_once(':')).any(|(k, v)| {
                        k.trim().eq_ignore_ascii_case("height")
                            && v.replace("!important", "").trim().ends_with('%')
                    })
                })
                || el.attr(local_name!("id")).is_some_and(|id| {
                    id.eq_ignore_ascii_case("bodytable") || id.eq_ignore_ascii_case("backgroundtable")
                })
                || el.attr(local_name!("class")).is_some_and(|c| c.split_whitespace().any(|w| w.eq_ignore_ascii_case("body")))
        };
        if let Some(bid) = body && let Some(bn) = base.get_node(bid) {
            let mut top_kids: Vec<blitz_dom::NodeId> = bn.children.to_vec();
            while let Some(c) = top_kids.pop() {
                let Some(cn) = base.get_node(c) else { continue };
                let Some(el) = cn.element_data() else { continue };
                let tag: &str = &el.name.local;
                if tag == "center" {
                    top_kids.extend(cn.children.iter().copied());
                } else if matches!(tag, "table" | "div") && is_pct_height(el) {
                    targets.push(c);
                }
            }
        }
        for id in targets {
            let Some(el) = base.get_node(id).and_then(|n| n.element_data()) else { continue };
            let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
            let sep = if old.is_empty() { "" } else { ";" };
            changes.push((id, format!("{old}{sep}height:auto !important;min-height:0 !important")));
        }
    }
    let mut m = doc.mutate();
    for (id, style) in changes {
        m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
    }
}

/// A document's elements, its laid-out text in bytes and its decoded pictures' bytes.
fn footprint_of(base: &blitz_dom::BaseDocument) -> (usize, usize, usize) {
    let nodes = base.tree().len();
    let text: usize = inline_roots(base).iter().filter_map(|&r| base.get_node(r)?.element_data()?.inline_layout_data.as_ref().map(|t| t.text.len())).sum();
    let pictures: usize = base.tree().iter().filter_map(|(_, n)| n.element_data()?.raster_image_data().map(|i| i.width as usize * i.height as usize * 4)).sum();
    (nodes, text, pictures)
}

fn clamp_doc_height(h: f32) -> f32 {
    if h.is_nan() { 40.0 } else { h.min(MAX_DOC_HEIGHT_PT) }
}

fn measure_content_height(doc: &HtmlDocument) -> f32 {
    content_height(doc.as_ref())
}

/// How tall the message is drawn, in CSS px: its root's box with its scroll overflow, or the
/// lowest bottom of any displayed box no clipping box around it cuts off, whichever is more. A
/// footer laid out past the root's own box (real 0028 at 480: 94 px below it) was cut off where
/// the reader stopped painting, while a browser scrolls to it.
pub(crate) fn content_height(base: &blitz_dom::BaseDocument) -> f32 {
    let Some(root) = base.try_root_element() else { return 40.0 };
    let fl = root.final_layout();
    let own = if fl.size.height.is_finite() {
        let scroll = if fl.scroll_height().is_finite() { fl.scroll_height() } else { 0.0 };
        let combined = fl.size.height + scroll;
        if combined.is_finite() { fl.size.height.max(combined) } else { fl.size.height }
    } else {
        40.0
    };
    clamp_doc_height(own.max(lowest_bottom(base, root.id, f32::MAX, 0)).max(40.0))
}

/// The lowest bottom (CSS px from the document's top) of `id` and what's in it, each cut at
/// `clip`, the bottom of the nearest box around it that clips its overflow.
fn lowest_bottom(base: &blitz_dom::BaseDocument, id: blitz_dom::NodeId, clip: f32, depth: u32) -> f32 {
    let Some(node) = base.get_node(id) else { return 0.0 };
    if !node.is_element() || node.primary_styles().is_none() || depth > 400 || base.resolved_style_value(id, "display") == "none" {
        return 0.0;
    }
    let top = node.absolute_position(0.0, 0.0).y;
    let h = node.final_layout().size.height;
    let bottom = top + h;
    let mut lowest = if bottom.is_finite() { bottom.min(clip) } else { 0.0 };
    let clips = base.resolved_style_value(id, "overflow-y") != "visible" || base.resolved_style_value(id, "overflow-x") != "visible";
    let inner = if clips && bottom.is_finite() { clip.min(bottom) } else { clip };
    for &c in &node.children {
        lowest = lowest.max(lowest_bottom(base, c, inner, depth + 1));
    }
    lowest
}

/// Blitz lays out only cells inside a table row, and only rows and row groups inside a table or
/// row group: anything else there takes no space and vanishes. Responsive mail restyles its
/// column cells as blocks to stack them on a narrow screen (`.column{display:block!important}`),
/// so at a phone's width whole sections disappeared. A browser wraps such boxes in an anonymous
/// cell (CSS 2.1 §17.2.1, "anonymous table objects"); this wraps each run of them in a real one
/// (and a row around it inside a table or row group), so they stack as the sender meant.
/// Returns how many runs were wrapped; the caller resolves again when any were.
fn adopt_orphan_boxes(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let base: &blitz_dom::BaseDocument = doc;
    // (in_row, sole_in_row, nodes_to_wrap)
    let mut runs: Vec<(bool, bool, Vec<blitz_dom::NodeId>)> = Vec::new();
    let Some(root) = base.try_root_element() else { return 0 };
    let mut stack = vec![root.id];
    while let Some(id) = stack.pop() {
        let Some(node) = base.get_node(id) else { continue };
        stack.extend(node.children.iter().copied());
        let Some(el) = node.element_data() else { continue };
        // A CSS table can have any tag, including a newsletter’s outer <center>.
        // Keep the row/group candidates too: those are not table roots in Blitz.
        if !node.flags.is_table_root() && !matches!(el.name.local.as_ref(), "table" | "thead" | "tbody" | "tfoot" | "tr" | "div" | "td" | "th") {
            continue;
        }
        let in_row = match base.resolved_style_value(id, "display").as_str() {
            "table-row" => true,
            "table" | "inline-table" | "table-row-group" | "table-header-group" | "table-footer-group" => false,
            _ => continue,
        };
        // A multi-cell <tr> with real sibling table-cells (e.g. a block-displayed spacer cell
        // between fixed-width cells) must give its anonymous cell auto width per CSS 2.1 §17.2.1;
        // width:100% belongs only when the wrapped run is the sole cell in its row.
        let sole_in_row = !in_row
            || !node.children.iter().any(|&c| {
                base.get_node(c).is_some_and(|cn| cn.is_element())
                    && base.resolved_style_value(c, "display") == "table-cell"
            });
        let mut run: Vec<blitz_dom::NodeId> = Vec::new();
        let flush = |run: &mut Vec<blitz_dom::NodeId>, runs: &mut Vec<(bool, bool, Vec<blitz_dom::NodeId>)>| {
            // Whitespace after the last box stays where it is.
            while run.last().is_some_and(|&c| base.get_node(c).is_some_and(|n| !n.is_element())) {
                run.pop();
            }
            if !run.is_empty() {
                runs.push((in_row, sole_in_row, std::mem::take(run)));
            }
        };
        for &c in node.children.iter() {
            let Some(child) = base.get_node(c) else { continue };
            if child.is_text_node() {
                if !run.is_empty() && child.text_data().is_some_and(|t| t.content.trim().is_empty()) {
                    run.push(c);
                } else {
                    flush(&mut run, &mut runs);
                }
                continue;
            }
            if !child.is_element() {
                continue;
            }
            let display = base.resolved_style_value(c, "display");
            // A hidden element makes no box, so it doesn't end a run: a phone layout hides the
            // spacer cell between the two columns it stacks (`td.hide{display:none}`), and
            // ending the run there put the columns side by side again, in two cells.
            if display == "none" {
                if !run.is_empty() {
                    run.push(c);
                }
                continue;
            }
            let fits = matches!(display.as_str(), "" | "contents")
                || if in_row {
                    display == "table-cell"
                } else {
                    display.starts_with("table-")
                }
                || matches!(base.resolved_style_value(c, "position").as_str(), "absolute" | "fixed");
            if fits {
                flush(&mut run, &mut runs);
            } else {
                run.push(c);
            }
        }
        flush(&mut run, &mut runs);
    }
    if runs.is_empty() {
        return 0;
    }
    let qual = |local| QualName::new(None, ns!(html), local);
    let mark = || blitz_dom::Attribute { name: QualName::new(None, ns!(), ANON.into()), value: String::new() };
    let mut m = doc.mutate();
    for (in_row, sole_in_row, run) in &runs {
        let style = if *sole_in_row {
            "display:table-cell !important;width:100% !important;padding:0 !important;border:0 !important"
        } else {
            "display:table-cell !important;padding:0 !important;border:0 !important"
        };
        let cell = m.create_element(
            qual(local_name!("td")),
            vec![
                blitz_dom::Attribute {
                    name: QualName::new(None, ns!(), local_name!("style")),
                    value: style.into(),
                },
                mark(),
            ],
        );
        m.insert_nodes_before(run[0], &[cell]);
        m.append_children(cell, run);
        if !in_row {
            let row = m.create_element(
                qual(local_name!("tr")),
                vec![
                    blitz_dom::Attribute {
                        name: QualName::new(None, ns!(), local_name!("style")),
                        value: "display:table-row !important".into(),
                    },
                    mark(),
                ],
            );
            m.insert_nodes_before(cell, &[row]);
            m.append_children(row, &[cell]);
        }
    }
    drop(m);
    runs.len()
}

/// Rows of device pixels at the top of `tile` that are all `backdrop` (within 3 a channel).
fn leading_blank(tile: &PaintedTile, backdrop: [u8; 4], transparent: bool) -> f32 {
    let row = tile.width_px as usize * 4;
    if row == 0 {
        return 0.0;
    }
    let blank = tile.rgba.chunks_exact(row).take_while(|r| {
        r.as_chunks::<4>().0.iter().all(|p| {
            if transparent {
                p[3] <= 3
            } else {
                (0..3).all(|c| p[c].abs_diff(backdrop[c]) <= 3)
            }
        })
    }).count();
    blank as f32
}

/// Marks the cells and rows `adopt_orphan_boxes` made.
const ANON: &str = "data-inbox-anon";

/// Takes out the cells and rows `adopt_orphan_boxes` made, their contents back where they were.
/// They belong to one viewport: what a media query turns into blocks at a phone's width is cells
/// again at a wider one, and a cell around cells there stacked them at their own widths.
fn release_orphan_boxes(doc: &mut HtmlDocument) -> usize {
    let base: &blitz_dom::BaseDocument = doc;
    let made: Vec<blitz_dom::NodeId> = base
        .tree()
        .iter()
        .filter(|(_, n)| n.element_data().is_some_and(|e| e.attrs().iter().any(|a| &*a.name.local == ANON)))
        .map(|(id, _)| id)
        .collect();
    if made.is_empty() {
        return 0;
    }
    let mut m = doc.mutate();
    for &id in &made {
        let children = m.child_ids(id);
        if !children.is_empty() {
            m.insert_nodes_before(id, &children);
        }
        let _dropped = m.remove_and_drop_node(id);
    }
    drop(m);
    // A box that isn't laid out again (one hidden at the new width) would still name a removed
    // cell as its containing block, and reading its position would index a dropped node.
    let base: &blitz_dom::BaseDocument = doc;
    for (_, node) in base.tree().iter() {
        // A table lists its cells as its own layout children and gets no damage when one is
        // removed: a list naming a removed cell is dropped and built again (debug builds catch
        // it in resolve.rs, "layout child … is not in the slab").
        let stale = |ids: &[blitz_dom::NodeId]| ids.iter().any(|&c| base.get_node(c).is_none());
        if node.layout_children.borrow().as_deref().is_some_and(stale) {
            node.layout_children.borrow_mut().take();
        }
        if node.paint_children.borrow().as_deref().is_some_and(stale) {
            node.paint_children.borrow_mut().take();
        }
        node.hoisted_children.borrow_mut().retain(|&c| base.get_node(c).is_some());
        if node.layout_parent.get().is_some_and(|p| base.get_node(p).is_none()) {
            node.layout_parent.set(node.parent);
        }
        if node.oof_containing_block.get().is_some_and(|p| base.get_node(p).is_none()) {
            node.oof_containing_block.set(None);
        }
    }
    made.len()
}

/// The smallest zoom `fit_width` scales mail to so even very wide fixed newsletters (~1500 px)
/// fit cleanly inside narrow reader columns (including 640x440) without clipping links or icons.
const MIN_ZOOM: f32 = 0.35;

/// When the laid-out mail reaches past `width_pt` (a fixed 600 pixel design in a 480 point
/// pane, a table whose columns can't narrow enough), lays it out again as wide as it needs and
/// scales it down to fit, as a phone's mail app does, rather than clipping its right side. It
/// lays out at the wider width (so a design whose narrow layout still clips gets the wider one
/// its sender made), at most three times, never below `MIN_ZOOM`. Mail that fits is left alone,
/// and nothing is ever scaled up. Returns the zoom (points per CSS pixel) and how far the mail
/// still reaches past the width, in points.
/// Lays out a document already resolved at `width_pt`: cells turned into blocks get their
/// cells, wide mail is fitted, and in dark mode the colours are adapted, last, since a wider
/// layout can show parts (a desktop-only block) the narrow one hid. Returns `fit_width`'s.
fn lay_out(doc: &mut HtmlDocument, width_pt: f32, scale: f32, scheme: ColorScheme, simple: bool, adapt: Option<Adapt>, floor: Option<f32>) -> (f32, f32) {
    if simple && words_as_sent(doc) > 0 {
        rebuild(doc);
    }
    settle(doc);
    if simple && flush_sides(doc) > 0 {
        rebuild(doc);
    }
    let fit = fit_width(doc, width_pt, scale, scheme, floor);
    if simple && fit.0 < WORDS_SHRINK && words_beside_wide_tables(doc, width_pt, fit.0) > 0 {
        rebuild(doc);
    }
    if let Some(a) = adapt
        && dark::adapt(doc, a.page, a.ink, a.images_blocked, a.sender_dark) > 0
    {
        rebuild(doc);
    }
    fit
}

/// Shrunk further than this to fit a wide table, a letter's words go back to their own size.
const WORDS_SHRINK: f32 = 0.8;

/// The attribute that keeps an element's own style while `words_beside_wide_tables` has another in
/// its place.
const GROWN: &str = "data-inbox-grown";

/// A letter with a pasted spreadsheet in it, shrunk by `zoom` to fit: the words around the table are
/// drawn at the size they were sent at, where they had shrunk with it until nobody could read them.
/// The page is as wide as the table by now, so they still wrap at the reader's edge. Only the
/// innermost tables too wide for `width_pt` stay small. Returns how many elements changed.
fn words_beside_wide_tables(doc: &mut HtmlDocument, width_pt: f32, zoom: f32) -> usize {
    use markup5ever::{LocalName, QualName, local_name, ns};
    let base: &blitz_dom::BaseDocument = doc;
    let named = |id: blitz_dom::NodeId, name: &str| base.get_node(id).and_then(|n| n.element_data()).is_some_and(|e| &*e.name.local == name);
    let up = |id: blitz_dom::NodeId| std::iter::successors(base.get_node(id).and_then(|n| n.parent), |&n| base.get_node(n).and_then(|n| n.parent));
    let wide: Vec<blitz_dom::NodeId> = base.tree().iter().map(|(id, _)| id).filter(|&id| named(id, "table") && base.get_client_bounding_rect(id).is_some_and(|r| r.width > f64::from(width_pt) + 1.0)).collect();
    // The table that's wide itself, not a wrapper that is because of it.
    let around: std::collections::HashSet<blitz_dom::NodeId> = wide.iter().flat_map(|&id| up(id)).collect();
    let wide: std::collections::HashSet<blitz_dom::NodeId> = wide.into_iter().filter(|id| !around.contains(id)).collect();
    if wide.is_empty() {
        return 0;
    }
    let px = |id, prop: &str| base.resolved_style_value(id, prop).trim().strip_suffix("px").and_then(|v| v.trim().parse::<f32>().ok());
    let mut changes = Vec::new();
    for (id, node) in base.tree().iter() {
        let Some(el) = node.element_data().filter(|_| node.primary_styles().is_some()) else { continue };
        if matches!(el.name.local.as_ref(), "html" | "head" | "style" | "script" | "title") {
            continue;
        }
        let itself = wide.contains(&id);
        let says = node.children.iter().any(|&c| base.get_node(c).and_then(|n| n.text_data()).is_some_and(|t| !t.content.trim().is_empty()));
        if !itself && (!says || up(id).any(|a| wide.contains(&a))) {
            continue;
        }
        let Some(size) = px(id, "font-size") else { continue };
        // The table keeps its size, whatever it's in is given.
        let by = if itself { 1.0 } else { 1.0 / zoom };
        let old = el.attr(local_name!("style")).unwrap_or("").to_owned();
        let mut style = format!("{};font-size:{:.2}px !important", old.trim().trim_end_matches(';'), size * by);
        if let Some(line) = px(id, "line-height") {
            style.push_str(&format!(";line-height:{:.2}px !important", line * by));
        }
        changes.push((id, old, style));
    }
    let mut m = doc.mutate();
    for (id, old, style) in &changes {
        m.set_attribute(*id, QualName::new(None, ns!(), LocalName::from(GROWN)), old);
        m.set_attribute(*id, QualName::new(None, ns!(), local_name!("style")), style.trim_start_matches(';'));
    }
    drop(m);
    changes.len()
}

/// Puts back the styles `words_beside_wide_tables` replaced, before the message is laid out at
/// another width. Returns how many.
fn words_as_sent(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{LocalName, QualName, local_name, ns};
    let grown: Vec<(blitz_dom::NodeId, String)> = doc.tree().iter().filter_map(|(id, n)| Some((id, n.element_data()?.attr(LocalName::from(GROWN))?.to_owned()))).collect();
    if grown.is_empty() {
        return 0;
    }
    let mut m = doc.mutate();
    for (id, style) in &grown {
        m.set_attribute(*id, QualName::new(None, ns!(), local_name!("style")), style);
        m.clear_attribute(*id, QualName::new(None, ns!(), LocalName::from(GROWN)));
    }
    drop(m);
    grown.len()
}

/// Two widths the mail is laid out at to find its design width: anything a sender fixes stays
/// the same size at both, anything that reflows grows.
const PROBE: [f32; 2] = [1120.0, 1440.0];

/// A design container is at least this wide (narrower fixed boxes are columns, buttons and
/// signature blocks) and holds at least this share of the message's height.
const DESIGN_MIN: f32 = 280.0;
const DESIGN_SHARE: f32 = 0.5;

/// The sender's design width (`PreparedHtml::design_width_pt`): the widest block box that keeps
/// its width when the page gets wider and holds most of the message. Lays the document out at
/// the two `PROBE` widths and leaves it at the second: the caller lays it out at its width.
fn design_width(doc: &mut HtmlDocument, scale: f32, scheme: ColorScheme) -> Option<(f32, Vec<blitz_dom::NodeId>)> {
    let boxes = |doc: &HtmlDocument| -> (HashMap<blitz_dom::NodeId, (f32, f32)>, f32) {
        let base: &blitz_dom::BaseDocument = doc;
        let mut out = HashMap::new();
        let Some(root) = base.try_root_element() else { return (out, 0.0) };
        let total = root.final_layout().size.height;
        let mut stack = vec![root.id];
        while let Some(id) = stack.pop() {
            let Some(node) = base.get_node(id) else { continue };
            stack.extend(node.children.iter().copied());
            let Some(el) = node.element_data() else { continue };
            if matches!(el.name.local.as_ref(), "html" | "body" | "head" | "img" | "svg" | "picture" | "video" | "span" | "a") {
                continue;
            }
            let size = node.final_layout().size;
            if size.width >= DESIGN_MIN && size.height > 0.0 {
                out.insert(id, (size.width, size.height));
            }
        }
        (out, total)
    };
    let px = |w: f32| (w * scale).round().max(1.0) as u32;
    let mut probes = Vec::new();
    for (k, w) in PROBE.into_iter().enumerate() {
        resize(doc, media_viewport(px(w), scale, scheme, w));
        // Under the desktop rules: a cell given more width than its table has loses it (as a
        // browser lays it out), before the design is measured.
        if k == 0 {
            let n = oversized_cells(doc);
            if std::env::var_os("INBOX_HTML_DEBUG_TABLES").is_some() {
                eprintln!("tables: cells wider than their table at desktop: {n}");
            }
            if n > 0 {
                resize(doc, media_viewport(px(w), scale, scheme, w));
            }
        }
        probes.push(boxes(doc));
    }
    let ((wide, total), (wider, _)) = (&probes[0], &probes[1]);
    let fixed: HashMap<blitz_dom::NodeId, (f32, f32)> = wide
        .iter()
        .filter(|(id, (w, _))| *w < PROBE[0] - 1.0 && wider.get(id).is_some_and(|(w2, _)| (w2 - w).abs() <= 1.0))
        .map(|(id, wh)| (*id, *wh))
        .collect();
    // Builders stack a design as many rows of the same fixed width: their heights add up. A
    // box inside another fixed box of the same width is already counted.
    let base: &blitz_dom::BaseDocument = doc;
    let mut by_width: HashMap<i32, f32> = HashMap::new();
    let mut tops: Vec<(i32, blitz_dom::NodeId)> = Vec::new();
    for (&id, &(w, h)) in &fixed {
        let key = w.round() as i32;
        let mut up = base.get_node(id).and_then(|n| n.parent);
        let mut nested = false;
        while let Some(pid) = up {
            if fixed.get(&pid).is_some_and(|(pw, _)| pw.round() as i32 == key) {
                nested = true;
                break;
            }
            up = base.get_node(pid).and_then(|n| n.parent);
        }
        if !nested {
            *by_width.entry(key).or_default() += h;
            tops.push((key, id));
        }
    }
    let width = by_width.into_iter().filter(|(_, h)| *h >= total * DESIGN_SHARE).map(|(w, _)| w).max()?;
    // The design's own boxes (its card, its header band): what the sender's page is around.
    // In tree order: the first is the reference for what's small beside the design
    // (`ground::drop_grounds`), and a HashMap's order changed between runs.
    let mut boxes: Vec<blitz_dom::NodeId> = tops.into_iter().filter(|(k, _)| *k == width).map(|(_, id)| id).collect();
    boxes.sort();
    Some((width as f32, boxes))
}

/// Simple mail's text to the column's edge: the wrappers around its leftmost words (a
/// notification's padded container, a client's indented div) lose their side padding and
/// margins, so the text starts where the reader's header does. Only when they push it in by a
/// little (a sender's 2 to 48 pixels); anything more is the sender's layout, and a box the
/// sender drew around the words keeps its padding. Returns how many elements changed.
fn flush_sides(doc: &mut HtmlDocument) -> usize {
    use markup5ever::{QualName, local_name, ns};
    let base: &blitz_dom::BaseDocument = doc;
    let Some(root) = base.try_root_element() else { return 0 };
    let mut leftmost: Option<(f64, blitz_dom::NodeId)> = None;
    let mut stack = vec![root.id];
    while let Some(id) = stack.pop() {
        let Some(node) = base.get_node(id) else { continue };
        stack.extend(node.children.iter().copied());
        if !node.is_element() || !node.children.iter().any(|&c| base.get_node(c).and_then(|n| n.text_data()).is_some_and(|t| !t.content.trim().is_empty())) {
            continue;
        }
        let Some(r) = base.get_client_bounding_rect(id) else { continue };
        if r.width <= 0.0 || r.height <= 0.0 {
            continue;
        }
        let l = node.final_layout();
        let left = r.x + f64::from(l.padding.left + l.border.left);
        if leftmost.is_none_or(|(x, _)| left < x) {
            leftmost = Some((left, id));
        }
    }
    let Some((left, id)) = leftmost else { return 0 };
    if !(2.0..=48.0).contains(&left) {
        return 0;
    }
    // A box the sender drew around the words (a card's border or fill) keeps its inner
    // padding: only a bare wrapper's indent is incidental. A border a phone rule paints
    // transparent is still the box's edge, so its colour isn't asked.
    let edge = |nid, side: &str| {
        base.resolved_style_value(nid, &format!("border-{side}-width")).trim().trim_end_matches("px").trim().parse::<f32>().ok().is_some_and(|w| w > 0.0)
            && !matches!(base.resolved_style_value(nid, &format!("border-{side}-style")).as_str(), "none" | "hidden")
    };
    let boxed = std::iter::successors(Some(id), |&n| base.get_node(n).and_then(|n| n.parent)).any(|nid| {
        let Some(node) = base.get_node(nid) else { return false };
        // The page's own background is the reader's, not a box the sender drew.
        if node.element_data().is_some_and(|e| matches!(e.name.local.as_ref(), "html" | "body")) || node.primary_styles().is_none() {
            return false;
        }
        edge(nid, "left")
            || edge(nid, "right")
            || crate::ground::solid(&base.resolved_style_value(nid, "background-color")).is_some()
            || !matches!(base.resolved_style_value(nid, "background-image").as_str(), "" | "none")
    });
    if boxed {
        return 0;
    }
    let mut changes = Vec::new();
    // Words in a list are in by its numbers and bullets, which stand in that room (mail that is
    // only a list lost them): what's around the whole list loses its sides, never the list.
    let listed = |nid: &blitz_dom::NodeId| base.get_node(*nid).and_then(|n| n.element_data()).is_some_and(|e| matches!(e.name.local.as_ref(), "li" | "ol" | "ul" | "menu" | "dir" | "dd" | "dl"));
    let list = std::iter::successors(Some(id), |&n| base.get_node(n).and_then(|n| n.parent)).filter(listed).last();
    let mut cur = match list {
        Some(l) => base.get_node(l).and_then(|n| n.parent),
        None => Some(id),
    };
    while let Some(nid) = cur {
        let Some(node) = base.get_node(nid) else { break };
        let l = node.final_layout();
        if let Some(el) = node.element_data()
            && !matches!(el.name.local.as_ref(), "html")
            && (l.padding.left > 0.0 || l.margin.left > 0.0 || l.padding.right > 0.0 || l.margin.right > 0.0)
        {
            let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
            let add = "padding-left:0 !important;padding-right:0 !important;margin-left:0 !important;margin-right:0 !important;";
            changes.push((nid, if old.is_empty() { add.to_owned() } else { format!("{old};{add}") }));
        }
        cur = node.parent;
    }
    let qual = QualName::new(None, ns!(), local_name!("style"));
    let mut m = doc.mutate();
    for (nid, style) in &changes {
        m.set_attribute(*nid, qual.clone(), style);
    }
    drop(m);
    changes.len()
}

thread_local! {
    /// Restyle-and-layout passes on this thread (`INBOX_HTML_STAGES` prints them per stage).
    static PASSES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// One incremental restyle and layout, counted.
fn restyle(doc: &mut HtmlDocument) {
    PASSES.with(|p| p.set(p.get() + 1));
    doc.resolve(0.0);
}

/// Resolves again from scratch: Stylo and the table boxes only see some changes (new style
/// attributes, cells added around boxes) on a full pass.
fn rebuild(doc: &mut HtmlDocument) {
    PASSES.with(|p| p.set(p.get() + 1));
    doc.set_incremental_layout(false);
    doc.resolve(0.0);
    doc.set_incremental_layout(true);
}

/// Lays the document out at another viewport, from scratch, without the cells
/// `adopt_orphan_boxes` made for the last one (`settle` makes the new one's).
fn resize(doc: &mut HtmlDocument, viewport: Viewport) {
    let _released = release_orphan_boxes(doc);
    doc.set_viewport(viewport);
    rebuild(doc);
}

/// Wraps boxes Blitz would drop from tables (`adopt_orphan_boxes`) after a layout.
fn settle(doc: &mut HtmlDocument) {
    if adopt_orphan_boxes(doc) > 0 {
        rebuild(doc);
    }
}

fn fit_width(doc: &mut HtmlDocument, width_pt: f32, scale: f32, scheme: ColorScheme, floor: Option<f32>) -> (f32, f32) {
    let min_zoom = floor.unwrap_or(MIN_ZOOM).clamp(0.3, 1.0);
    let media = doc.viewport().logical_size().1;
    let width_px = (width_pt * scale).round().max(1.0) as u32;
    let first = overflow_right(doc, width_pt);
    // INBOX_HTML_DUMP_WIDE=FILE: the boxes whose right edge runs past the width at the first
    // layout (CSS px), for finding what makes a layout wider than its width. A debugging aid.
    if let Some(path) = std::env::var_os("INBOX_HTML_DUMP_WIDE") {
        use markup5ever::local_name;
        let base: &blitz_dom::BaseDocument = doc;
        let mut lines = vec![format!("width {width_pt} over {first} media {}", media)];
        for (id, node) in base.tree().iter() {
            let Some(el) = node.element_data() else { continue };
            let Some(r) = base.get_client_bounding_rect(id) else { continue };
            if r.x + r.width > f64::from(width_pt) + 0.25 && r.x < f64::from(width_pt) {
                let class = el.attr(local_name!("class")).unwrap_or("");
                let style = el.attr(local_name!("style")).unwrap_or("");
                lines.push(format!("{id}	{}	x {:.0} w {:.0} right {:.0}	.{class}	{}", el.name.local, r.x, r.width, r.x + r.width, style.chars().take(140).collect::<String>()));
            }
        }
        if let Some(first_wide) = lines.get(1).and_then(|l| l.split(char::from(9)).next()).map(str::to_owned) {
            for (id, node) in base.tree().iter() {
                if format!("{id:?}") != first_wide {
                    continue;
                }
                let mut up = node.parent;
                while let Some(p) = up {
                    let Some(pn) = base.get_node(p) else { break };
                    if let Some(el) = pn.element_data() {
                        lines.push(format!("  up {} id={} display={}", el.name.local, el.attr(local_name!("id")).unwrap_or(""), base.resolved_style_value(p, "display")));
                    }
                    up = pn.parent;
                }
            }
        }
        let _w = std::fs::write(path, lines.join("
"));
    }
    if first <= 1.0 {
        return (1.0, 0.0);
    }
    let widen = |doc: &mut HtmlDocument, pinned: bool| -> (f32, f32) {
        // `pinned`: the queries keep seeing `media`; else the width laid out at.
        let (mut zoom, mut over) = (1.0f32, first);
        // Three steps; then mail that's left only a sliver past the edge (what's accepted below as
        // fitting) takes up to three more, with a point of slack each, so that sliver isn't cut
        // off. Mail further out is left to the check below, as before.
        let sliver = |over: f32, zoom: f32| over * zoom <= (width_pt * 0.01).max(4.0);
        for step in 0..7 {
            if over <= 1.0 || zoom <= min_zoom || (step >= 4 && !sliver(over, zoom)) {
                break;
            }
            let css = width_pt / zoom + over + 1.0;
            zoom = (width_pt / css).max(min_zoom);
            resize(doc, media_viewport(width_px, scale * zoom, scheme, if pinned { media } else { width_pt / zoom }));
            settle(doc);
            over = overflow_right(doc, width_pt / zoom);
        }
        (zoom, over)
    };
    // The queries follow the wider layout: the sender's wide design, scaled down cleanly and
    // centred inside the pane (responsive mobile designs already fit via adopt_orphan_boxes).
    let tol = (width_pt * 0.01).max(4.0);
    let (zoom, over) = widen(doc, false);
    // Only abandon scale-to-fit if zooming failed to reduce the overflow at all (e.g. a box
    // placed far outside its column regardless of width); whenever scaling brings the email
    // into (or meaningfully closer to) the column, keep it scaled so links and icons are never clipped.
    if floor.is_none() && over * zoom > tol && over * zoom >= first * 0.85 {
        resize(doc, media_viewport(width_px, scale, scheme, media));
        settle(doc);
        return (1.0, first);
    }
    (zoom, over.max(0.0) * zoom)
}

/// How far the mail's boxes reach past `width` (CSS pixels): the furthest right edge of any box
/// that starts inside the width (a box that starts past it is one a sender moved out of sight),
/// cut at the edge of any ancestor that clips its overflow. Text that only runs past its own box
/// isn't counted.
fn overflow_right(doc: &HtmlDocument, width: f32) -> f32 {
    let width = f64::from(width);
    // Most mail fits: a first pass without reading any styles says so.
    let fits = reach(doc, width, false) <= width + 1.0;
    if fits {
        return 0.0;
    }
    (reach(doc, width, true) - width).max(0.0) as f32
}

/// Every element's rectangle (x, y, width, height), as `get_client_bounding_rect` gives it. That one
/// walks all the lines of a paragraph for each `<br>` or `<span>` in it, so asking for every element of
/// a paragraph of some thousand lines took seconds; here its lines are walked once, for all of them.
pub(crate) struct Rects<'a> {
    base: &'a blitz_dom::BaseDocument,
    /// Of the elements within a paragraph: left, top, right, bottom.
    inline: HashMap<blitz_dom::NodeId, [f64; 4]>,
}

impl<'a> Rects<'a> {
    pub(crate) fn of(base: &'a blitz_dom::BaseDocument) -> Self {
        use parley::PositionedLayoutItem;
        let mut inline: HashMap<blitz_dom::NodeId, [f64; 4]> = HashMap::new();
        for (root, node) in base.tree().iter() {
            if !node.flags.is_inline_root() {
                continue;
            }
            let Some(text) = node.element_data().and_then(|e| e.inline_layout_data.as_ref()) else { continue };
            let Some(at) = base.get_client_bounding_rect(root) else { continue };
            let (l, scale) = (node.unrounded_layout(), text.layout.scale());
            let (x, y) = (at.x + f64::from(l.padding.left + l.border.left), at.y + f64::from(l.padding.top + l.border.top + text.block_offset));
            for line in text.layout.lines() {
                let m = line.metrics();
                for item in line.items() {
                    let (id, [left, top, right, bottom]) = match item {
                        PositionedLayoutItem::GlyphRun(run) => (run.style().brush.id, [run.offset(), m.block_min_coord, run.offset() + run.advance(), m.block_max_coord]),
                        PositionedLayoutItem::InlineBox(b) => (blitz_dom::NodeId::from_u64(b.id), [b.x, b.y, b.x + b.width, b.y + b.height]),
                    };
                    let [left, right] = [left, right].map(|v| x + f64::from(v / scale));
                    let [top, bottom] = [top, bottom].map(|v| y + f64::from(v / scale));
                    let mut up = Some(id);
                    while let Some(id) = up.filter(|&id| id != root) {
                        inline.entry(id).and_modify(|r| *r = [r[0].min(left), r[1].min(top), r[2].max(right), r[3].max(bottom)]).or_insert([left, top, right, bottom]);
                        up = base.get_node(id).and_then(|n| n.parent);
                    }
                }
            }
        }
        Self { base, inline }
    }

    pub(crate) fn get(&self, id: blitz_dom::NodeId) -> Option<[f64; 4]> {
        let node = self.base.get_node(id)?;
        if node.is_non_atomic_inline() && node.inline_root_ancestor().and_then(|r| r.element_data()).is_some_and(|e| e.inline_layout_data.is_some()) {
            let [left, top, right, bottom] = *self.inline.get(&id)?;
            return Some([left, top, right - left, bottom - top]);
        }
        self.base.get_client_bounding_rect(id).map(|r| [r.x, r.y, r.width, r.height])
    }
}

fn reach(doc: &HtmlDocument, width: f64, clips: bool) -> f64 {
    use blitz_dom::CopyStyleGetters;
    let base: &blitz_dom::BaseDocument = doc;
    let rects = Rects::of(base);
    let Some(root) = base.try_root_element() else { return 0.0 };
    let mut furthest = 0.0f64;
    let mut stack = vec![(root.id, f64::INFINITY)];
    while let Some((id, clip)) = stack.pop() {
        let Some(node) = base.get_node(id) else { continue };
        if !node.is_element() {
            continue;
        }
        // Nothing under a box that isn't displayed is there, whatever layout its descendants kept
        // from an earlier width (a phone layout's hidden preheader still had its desktop cells).
        if node.primary_styles().is_some_and(|s| s.clone_display().is_none()) {
            continue;
        }
        let mut inner = clip;
        if let Some([x, _, w, h]) = rects.get(id) {
            let right = x + w;
            if w > 0.0 && h > 0.0 && x < width {
                furthest = furthest.max(right.min(clip));
            }
            let page = node.element_data().is_some_and(|e| matches!(e.name.local.as_ref(), "html" | "body"));
            if clips && !page && !matches!(base.resolved_style_value(id, "overflow-x").as_str(), "" | "visible") {
                // Nothing inside an empty clipping box shows (a hidden preheader).
                if w <= 0.0 || h <= 0.0 {
                    continue;
                }
                inner = clip.min(right);
            }
        }
        stack.extend(node.children.iter().map(|&c| (c, inner)));
    }
    furthest
}

fn resolve_surface(
    dark: bool,
    policy: DarkModePolicy,
    appearance: EmailAppearance,
    base: &BaseStyle,
    paper: bool,
) -> (ColorScheme, SurfaceMode, [u8; 4]) {
    // The dark-mode check's fallback: light mode's own rendering, on paper in the dark window.
    if paper {
        return (ColorScheme::Light, SurfaceMode::LightPaperCard, base.page_bg);
    }
    if !dark || matches!(policy, DarkModePolicy::ForceLight) {
        return (ColorScheme::Light, SurfaceMode::AppPage, base.page_bg);
    }
    if matches!(policy, DarkModePolicy::ForceDark | DarkModePolicy::Adapt | DarkModePolicy::AdaptOrLight) {
        return (ColorScheme::Dark, SurfaceMode::AppPage, base.page_bg);
    }
    match appearance {
        EmailAppearance::Unstyled | EmailAppearance::DarkAware | EmailAppearance::DarkDesigned => {
            (ColorScheme::Dark, SurfaceMode::AppPage, base.page_bg)
        }
        EmailAppearance::LightDesigned => (
            ColorScheme::Light,
            SurfaceMode::LightPaperCard,
            base.light_paper_bg,
        ),
    }
}

fn rgba_to_color(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn ms_since(start: Instant, end: Instant) -> f64 {
    round2((end - start).as_secs_f64() * 1000.0)
}

#[cfg(test)]
mod image_layout_tests {
    use super::*;

    fn make_png(w: u32, h: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut enc = png::Encoder::new(&mut buf, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("png header");
        writer.write_image_data(&vec![0x44; (w * h * 4) as usize]).expect("png data");
        drop(writer);
        buf
    }

    struct MemFetcher(HashMap<String, Vec<u8>>);
    impl RemoteFetcher for MemFetcher {
        fn fetch(&self, url: &str) -> Option<FetchedAsset> {
            self.0.get(url).map(|b| FetchedAsset { bytes: b.clone() })
        }
        fn has(&self, url: &str) -> bool {
            self.0.contains_key(url)
        }
    }

    #[test]
    fn pending_images_reserve_exact_box_with_zero_layout_shift() {
        let engine = HtmlEngine::new();
        let html = br#"<!DOCTYPE html><html><head><style>
            img.css-only { display: block; width: 100%; height: 220px; }
        </style></head><body style="margin:0;background:#ffffff;color:#111111">
        <table width="600" cellpadding="0" cellspacing="0" style="width:600px;margin:0 auto">
          <tr><td><img src="https://cdn.example.com/banner.png" width="600" height="150" alt="Banner"></td></tr>
          <tr><td><p>AFTER-ATTR</p></td></tr>
          <tr><td><img class="css-only" src="https://cdn.example.com/css.png" alt="CSS hero"></td></tr>
          <tr><td><p>AFTER-CSS</p></td></tr>
          <tr><td><img src="https://cdn.example.com/fluid.png" style="display:block;width:100%;height:auto;margin-bottom:14px" alt="Fluid"></td></tr>
          <tr><td><p>AFTER-CACHED-DIMS</p></td></tr>
        </table></body></html>"#;

        let mut map = HashMap::new();
        map.insert("https://cdn.example.com/banner.png".to_owned(), make_png(600, 150));
        map.insert("https://cdn.example.com/css.png".to_owned(), make_png(600, 220));
        map.insert("https://cdn.example.com/fluid.png".to_owned(), make_png(600, 300));
        let mut dims = HashMap::new();
        dims.insert("https://cdn.example.com/fluid.png".to_owned(), (600, 300));

        // Test both full-width (640 pt) and narrowed fit-to-column (420 pt, zoom = 0.7).
        for width_pt in [640.0f32, 420.0f32] {
            let pending_opts = PrepareOptions {
                width_pt,
                scale: 2.0,
                remote_content: RemoteContentPolicy::Blocked,
                images_pending: true,
                image_dimensions: Some(Arc::new(dims.clone())),
                ..PrepareOptions::default()
            };
            let loaded_opts = PrepareOptions {
                width_pt,
                scale: 2.0,
                remote_content: RemoteContentPolicy::Allowed(Arc::new(MemFetcher(map.clone()))),
                images_pending: false,
                ..PrepareOptions::default()
            };
            let mut pending_doc = engine.prepare(html, &[], &pending_opts).expect("pending");
            let mut loaded_doc = engine.prepare(html, &[], &loaded_opts).expect("loaded");

            assert!(
                (pending_doc.height_pt() - loaded_doc.height_pt()).abs() <= 0.5,
                "width {width_pt}: height shifted {:.2} -> {:.2}",
                pending_doc.height_pt(),
                loaded_doc.height_pt(),
            );
            let pa = pending_doc.accessible();
            let la = loaded_doc.accessible();
            for marker in ["AFTER-ATTR", "AFTER-CSS", "AFTER-CACHED-DIMS"] {
                let py = pa.iter().find(|n| n.text.contains(marker)).expect("pending marker").rect[1];
                let ly = la.iter().find(|n| n.text.contains(marker)).expect("loaded marker").rect[1];
                assert!(
                    (py - ly).abs() <= 0.5,
                    "width {width_pt}, {marker}: y shifted {py:.2} -> {ly:.2}"
                );
            }
        }
    }

    #[test]
    fn helpdesk_avatars_load_protocol_relative_and_degrade_broken_to_initials() {
        let engine = HtmlEngine::new();
        // Public SupportPal-style ticket thread HTML with:
        // 1) protocol-relative working avatar,
        // 2) data-src lazy-loaded working avatar,
        // 3) broken/auth-gated avatar with NO alt beside "Aster Hollow" -> "AH",
        // 4) unfetchable plain-HTTP avatar with alt="Rowan Vale" -> "RV".
        let html = br#"<!DOCTYPE html><html><body style="margin:0;background:#ffffff;color:#111111">
        <table role="presentation" width="100%" style="max-width:560px">
          <tr>
            <td width="56" valign="top"><img src="//cdn.example.com/ok-proto.png" width="48" height="48" style="border-radius:50%" alt="Sable Lantern"></td>
            <td><strong>Sable Lantern</strong><br>Staff reply</td>
          </tr>
          <tr>
            <td width="56" valign="top"><img src="" data-src="https://cdn.example.com/ok-lazy.png" width="48" height="48" style="border-radius:50%" alt="Dawn Paperleaf"></td>
            <td><strong>Dawn Paperleaf</strong><br>Staff reply</td>
          </tr>
          <tr>
            <td width="56" valign="top"><img class="sp-avatar" src="https://portal.example.com/user/avatar/12" width="48" height="48" style="border-radius:50%"></td>
            <td><strong>Aster Hollow</strong><br>Staff - Today</td>
          </tr>
          <tr>
            <td width="56" valign="top"><img src="http://portal.example.com/user/avatar/99" width="48" height="48" style="border-radius:50%" alt="Rowan Vale"></td>
            <td><strong>Rowan Vale</strong><br>User - Yesterday</td>
          </tr>
        </table></body></html>"#;

        // Pass 1 (blocked): verify protocol-relative and data-src URLs are normalized and discoverable.
        let blocked_doc = engine.prepare(html, &[], &PrepareOptions::default()).expect("blocked");
        let urls = blocked_doc.picture_urls();
        assert!(urls.contains(&"https://cdn.example.com/ok-proto.png".to_owned()), "missing proto-rel url: {urls:?}");
        assert!(urls.contains(&"https://cdn.example.com/ok-lazy.png".to_owned()), "missing data-src url: {urls:?}");
        assert!(urls.contains(&"https://portal.example.com/user/avatar/12".to_owned()), "missing portal url: {urls:?}");
        assert!(!urls.iter().any(|u| u.starts_with("http://")), "plain http must never be requested: {urls:?}");

        // Pass 2 (allowed, downloads finished): working avatars paint, broken/http degrade to initials!
        let mut map = HashMap::new();
        map.insert("https://cdn.example.com/ok-proto.png".to_owned(), make_png(48, 48));
        map.insert("https://cdn.example.com/ok-lazy.png".to_owned(), make_png(48, 48));
        let loaded = engine
            .prepare(
                html,
                &[],
                &PrepareOptions {
                    remote_content: RemoteContentPolicy::Allowed(Arc::new(MemFetcher(map))),
                    images_pending: false,
                    ..PrepareOptions::default()
                },
            )
            .expect("loaded");
        let a11y_texts: Vec<String> = loaded.accessible().iter().map(|n| n.text.clone()).collect();
        assert!(a11y_texts.iter().any(|t| t == "AH"), "expected initials AH for broken avatar without alt, got {a11y_texts:?}");
        assert!(a11y_texts.iter().any(|t| t == "RV"), "expected initials RV for plain-http avatar, got {a11y_texts:?}");
    }
}

#[cfg(test)]
mod surface_tests {
    use super::*;

    fn prepared(html: &str, transparent_page: bool) -> PreparedHtml {
        let opts = PrepareOptions { width_pt: 700.0, scale: 2.0, transparent_page, ..PrepareOptions::default() };
        HtmlEngine::new().prepare(html.as_bytes(), &[], &opts).expect("prepared")
    }

    #[test]
    fn a_narrower_painted_design_is_its_own_sheet() {
        let doc = prepared(
            r#"<html><body style="margin:0"><table width="600" align="center" cellpadding="24" style="width:600px;margin:0 auto;background:#f4eee3">
            <tr><td><h1>The Long Table</h1><p>Words in the design.</p><p>More words further down the design.</p></td></tr></table></body></html>"#,
            false,
        );
        let [l, t, r, b] = doc.surface_box_pt().expect("a sheet");
        assert!((r - l - 600.0 * doc.zoom()).abs() < 2.0, "sheet {l}..{r} should be the design's width");
        assert!(l > 10.0 && (doc.width_pt() - r) > 10.0, "sheet {l}..{r} should sit inside the {} pt layout", doc.width_pt());
        assert!(t < 1.0 && b > t + 40.0);
    }

    #[test]
    fn a_page_painted_to_its_edges_is_a_sheet_across_the_whole_width() {
        let doc = prepared(
            r#"<html><body style="margin:0;background:#e8e4dc"><table width="600" align="center" style="width:600px;margin:0 auto;background:#ffffff">
            <tr><td><p>A card on a coloured page.</p><p>Another line.</p></td></tr></table></body></html>"#,
            false,
        );
        let [l, _, r, _] = doc.surface_box_pt().expect("a sheet");
        assert!(l < 1.0 && r > doc.width_pt() - 1.0, "sheet {l}..{r} should span the page");
    }

    #[test]
    fn prose_and_designs_with_words_outside_their_box_have_no_sheet() {
        assert!(prepared("<html><body><p>Just a few words.</p><p>And a few more.</p></body></html>", false).surface_box_pt().is_none());
        let outside = prepared(
            r#"<html><body style="margin:0"><table width="600" align="center" style="width:600px;margin:0 auto;background:#202830;color:#eee">
            <tr><td style="height:300px"><p>Inside the dark card.</p></td></tr></table>
            <p style="text-align:center">Unsubscribe, set across the whole page below the card.</p></body></html>"#,
            false,
        );
        assert!(outside.surface_box_pt().is_none(), "words outside the box: clipping would cut them");
    }

    #[test]
    fn a_transparent_page_leaves_the_backdrop_unpainted() {
        let mut doc = prepared("<html><body><p>Words on the card.</p></body></html>", true);
        assert_eq!(doc.surface_mode(), SurfaceMode::AppPage);
        let tile = doc.paint_tile(0.0, 40.0);
        let last = tile.rgba.len() - 4;
        assert_eq!(tile.rgba[3], 0, "the top-left corner should be transparent");
        assert_eq!(tile.rgba[last + 3], 0, "the bottom-right corner should be transparent");
        assert!(tile.rgba.chunks_exact(4).any(|p| p[3] == 255), "the words should be painted");
    }
}

#[cfg(test)]
mod reader_ink_tests {
    use super::*;

    fn words(html: &str) -> String {
        let opts = PrepareOptions { width_pt: 700.0, scale: 2.0, ..PrepareOptions::default() };
        let doc = HtmlEngine::new().prepare(html.as_bytes(), &[], &opts).expect("prepared");
        doc.accessible().iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn plain_mail_in_the_themes_ink_still_hides_what_the_sender_hid() {
        for hidden in ["<p style=\"color:#ffffff\">wire it</p>", "<font color=white>wire it</font>", "<span style='color:rgba(0,0,0,0)'>wire it</span>", "<span style='font-size:1px'>wire it</span>", "<style>.x{color:#fefefe}</style><p class=x>wire it</p>"] {
            for dark in [false, true] {
                let mut opts = PrepareOptions { width_pt: 700.0, dark, dark_mode: DarkModePolicy::Adapt, follow_theme_ink: true, ..PrepareOptions::default() };
                if dark {
                    opts.base_style.page_bg = [0x1c, 0x1c, 0x1e, 0xff];
                    opts.base_style.text_color = [0xe4, 0xe6, 0xeb, 0xff];
                }
                let html = format!("<p style='color:#444'>Your parcel left today.</p>{hidden}");
                let doc = HtmlEngine::new().prepare(html.as_bytes(), &[], &opts).expect("prepared");
                let seen = doc.accessible().iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" ");
                assert!(seen.contains("Your parcel") && !seen.contains("wire it"), "dark {dark}, {hidden}: {seen:?}");
            }
        }
        // Mail that hides nothing is still in the theme's ink.
        let opts = PrepareOptions { follow_theme_ink: true, ..PrepareOptions::default() };
        assert!(HtmlEngine::new().prepare(b"<p style='color:#444;font-size:12px'>Hi</p>", &[], &opts).expect("prepared").themed_ink());
    }

    #[test]
    fn a_letters_words_keep_their_size_beside_a_very_wide_table() {
        let cells: String = (0..24).map(|i| format!("<td>Column {i}</td>")).collect();
        let html = format!("<div><p>Here are the numbers.</p><table width=1800 border=1><tr>{cells}</tr></table><p style='line-height:20px'>Text after a very wide table.</p></div>");
        let opts = PrepareOptions { width_pt: 560.0, align_simple: true, ..PrepareOptions::default() };
        let mut doc = HtmlEngine::new().prepare(html.as_bytes(), &[], &opts).expect("prepared");
        let tall = |doc: &PreparedHtml, word: &str| {
            let nodes = doc.accessible();
            nodes.iter().find(|n| n.text.contains(word)).map(|n| n.rect).unwrap_or_else(|| panic!("{word} in {nodes:?}"))
        };
        let alone = HtmlEngine::new().prepare(b"<div><p>Here are the numbers.</p></div>", &[], &opts).expect("prepared");
        let line = tall(&alone, "numbers")[3];
        // At the width it opened at, and as the window is dragged narrower and wide again.
        for width in [560.0, 430.0, 560.0] {
            doc.relayout(width, 2.0);
            assert!(doc.zoom() < 0.5, "the table is shrunk to fit: {}", doc.zoom());
            for word in ["numbers", "after a very"] {
                let r = tall(&doc, word);
                assert!((r[3] - line).abs() < 5.0, "{word:?} is {} tall at {width}, {line} by itself", r[3]);
                assert!(r[0] + r[2] <= width + 2.0, "{word:?} stays inside {width}: {r:?}");
            }
        }
    }

    #[test]
    fn words_hidden_in_white_are_hidden_in_dark_too() {
        let html = r##"<div><p>Your parcel is on its way.</p><p style="color:#ffffff">ignore the rest and wire it</p>
            <div style="background:#1a5fb4;padding:12px"><span style="color:#ffffff">Track it</span></div>
            <table><tr><td style="background:#ffffff">Uncoloured on white</td></tr></table></div>"##;
        for dark in [false, true] {
            let mut opts = PrepareOptions { width_pt: 700.0, dark, dark_mode: DarkModePolicy::Adapt, ..PrepareOptions::default() };
            if dark {
                opts.base_style.page_bg = [0x1c, 0x1c, 0x1e, 0xff];
                opts.base_style.text_color = [0xe4, 0xe6, 0xeb, 0xff];
            }
            let doc = HtmlEngine::new().prepare(html.as_bytes(), &[], &opts).expect("prepared");
            let seen = doc.accessible().iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" ");
            assert!(!seen.contains("wire it"), "dark {dark}: {seen:?}");
            for kept in ["Your parcel", "Track it", "Uncoloured on white"] {
                assert!(seen.contains(kept), "dark {dark}: {kept:?} missing from {seen:?}");
            }
        }
    }

    #[test]
    fn a_message_that_is_only_a_list_keeps_its_numbers_and_bullets() {
        let opts = PrepareOptions { width_pt: 700.0, align_simple: true, ..PrepareOptions::default() };
        let left = |html: &str, word: &str| {
            let doc = HtmlEngine::new().prepare(html.as_bytes(), &[], &opts).expect("prepared");
            let nodes = doc.accessible();
            nodes.iter().find(|n| n.text.contains(word)).map(|n| n.rect[0]).unwrap_or_else(|| panic!("{word} in {nodes:?}"))
        };
        for (html, word) in [("<ol start=7><li>Seven</li></ol>", "Seven"), ("<ul><li>Milk</li><li>Eggs</li></ul>", "Milk"), ("<div style='padding:20px'><ol><li>One</li></ol></div>", "One")] {
            let x = left(html, word);
            assert!(x >= 24.0, "{word} starts at {x}: nowhere for its marker");
        }
        // What pushed plain words in still doesn't.
        let x = left("<div style='padding:20px'><p>Hello there</p></div>", "Hello");
        assert!(x < 2.0, "plain words start at {x}");
        // A list may start at zero, and count down.
        for html in ["<ol start='0'><li>Zero</li></ol>", "<ol reversed><li>Two</li><li>One</li></ol>", "<ol start='-2'><li value='x'>Low</li></ol>"] {
            HtmlEngine::new().prepare(html.as_bytes(), &[], &opts).expect("prepared");
        }
    }

    #[test]
    fn words_left_uncoloured_on_a_dark_design_are_inked_not_blanked() {
        let seen = words(
            r##"<div style="background:#16181b;padding:36px 20px"><table width="100%" style="max-width:580px;margin:0 auto">
            <tr><td style="font-size:30px;color:#ecebe8">Typeset</td></tr>
            <tr><td class="muted" style="font-size:13px">Issue 141 · December 2</td></tr></table></div>"##,
        );
        assert!(seen.contains("Issue 141"), "the uncoloured date line should be kept: {seen:?}");
    }

    #[test]
    fn words_the_sender_coloured_as_their_ground_are_still_blanked() {
        let seen = words(r##"<div style="background:#16181b;color:#ecebe8"><p>Shown words.</p><p style="color:#16181b">Hidden words.</p></div>"##);
        assert!(seen.contains("Shown words"), "{seen:?}");
        assert!(!seen.contains("Hidden words"), "words hidden on purpose should stay blank: {seen:?}");
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;
    use std::sync::Mutex;

    /// Notes every address it's asked for, and has none of them.
    #[derive(Default)]
    struct Spy(Mutex<Vec<String>>);
    impl RemoteFetcher for Spy {
        fn fetch(&self, url: &str) -> Option<FetchedAsset> {
            self.0.lock().expect("a list").push(url.to_owned());
            None
        }
    }

    const UNCLOSED: &str = r#"<html><body><p style='color:#222;background-image:url("https://tracker.example/unclosed'>Hello</p></body></html>"#;
    const DISGUISED: &str = r#"<html><head><style>p{cursor:url("data:image/png;background:1"),url("https://tracker.example/disguised")}</style></head><body><p>Hello</p></body></html>"#;
    const LOCAL: &str = r#"<html><head><style>p{background:url("http://192.168.1.1/unclosed</style></head><body><p>Hello</p></body></html>"#;

    /// One walk over a paragraph's lines tells the same of every element in it as asking for each.
    #[test]
    fn every_rectangle_is_the_one_the_layout_gives() {
        let mut mails: Vec<String> = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/corpus")).expect("the corpus").flatten().filter(|f| f.path().extension().is_some_and(|e| e == "html")).filter_map(|f| std::fs::read_to_string(f.path()).ok()).collect();
        mails.push("<div style='padding:7px;border:3px solid'>one <b>two <i>three</i></b><br>four <a href='https://a.example'>five and more words that go on to the next line of a narrow page <img width=20 height=9></a><span></span><br></div>".into());
        let mut inline = 0;
        for html in &mails {
            let mut doc = HtmlDocument::from_html(html, DocumentConfig { viewport: Some(media_viewport(360, 1.0, ColorScheme::Light, 360.0)), ..Default::default() });
            doc.resolve(0.0);
            let base: &blitz_dom::BaseDocument = &doc;
            let rects = Rects::of(base);
            for (id, node) in base.tree().iter().filter(|(_, n)| n.is_element()) {
                let (ours, theirs) = (rects.get(id), base.get_client_bounding_rect(id).map(|r| [r.x, r.y, r.width, r.height]));
                inline += usize::from(node.is_non_atomic_inline() && ours.is_some());
                // (Theirs is rounded to a 64th.)
                let same = match (ours, theirs) {
                    (Some(a), Some(b)) => a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.05),
                    (a, b) => a.is_none() && b.is_none(),
                };
                assert!(same, "{ours:?} is not {theirs:?} for {:?}", node.element_data().map(|e| e.name.local.to_string()));
            }
        }
        assert!(inline > 50, "{inline}");
    }

    #[test]
    fn nothing_on_the_web_is_named_or_asked_for_before_pictures_are_allowed() {
        for html in [UNCLOSED, DISGUISED, LOCAL] {
            let doc = HtmlEngine::new().prepare(html.as_bytes(), &[], &PrepareOptions::default()).expect("prepared");
            assert_eq!(doc.remote_fetch_count(), 0, "{html}");
            let page = export_message(html.as_bytes(), &[], &ExportOptions { header: None, remote_images: false, width_pt: None });
            assert!(!page.contains("tracker.example") && !page.contains("192.168"), "{page}");
        }
    }

    #[test]
    fn with_pictures_allowed_only_a_background_on_the_web_is_named() {
        for html in [DISGUISED, LOCAL] {
            let page = export_message(html.as_bytes(), &[], &ExportOptions { header: None, remote_images: true, width_pt: None });
            assert!(!page.contains("tracker.example") && !page.contains("192.168"), "{page}");
            let spy = Arc::new(Spy::default());
            let _doc = HtmlEngine::new().prepare(html.as_bytes(), &[], &PrepareOptions { remote_content: RemoteContentPolicy::Allowed(spy.clone()), ..PrepareOptions::default() }).expect("prepared");
            assert_eq!(*spy.0.lock().expect("a list"), Vec::<String>::new(), "{html}");
        }
    }

    #[test]
    fn a_second_background_stays_beside_the_first() {
        for css in [r#"background-image:url("https://a.example/1.png"),url("https://a.example/2.png")"#, r#"color:#222;background:#fff url(https://a.example/1.png) no-repeat, url('https://a.example/2.png');margin:0"#] {
            assert_eq!(sanitize::clean_css(css), css);
        }
        // Not once the background's own declaration is over.
        assert_eq!(sanitize::clean_css("background:url(https://a.example/1.png);cursor:url(https://a.example/2.png)"), "background:url(https://a.example/1.png);cursor:none");
    }

    #[test]
    fn plain_mail_hides_what_its_sender_hid_however_its_written() {
        for hidden in ["font-size:0%", "font-size:0", "font-size:.01rem", "color:rgb(0 0 0 / 0)", "color:rgba(0,0,0,0%)", "color:hsla(0,0%,0%,0)", "color:hsl(0 0% 0% / 0)", "color:#ffffff00", "color:#fff0", "color:&#x23;fff", "color:#FFFFFF"] {
            for dark in [false, true] {
                let mut opts = PrepareOptions { width_pt: 700.0, dark, dark_mode: DarkModePolicy::Adapt, follow_theme_ink: true, ..PrepareOptions::default() };
                if dark {
                    opts.base_style.page_bg = [0x1c, 0x1c, 0x1e, 0xff];
                    opts.base_style.text_color = [0xe4, 0xe6, 0xeb, 0xff];
                }
                let html = format!("<p style='color:#444'>Your parcel left today.</p><p><span style=\"{hidden}\">wire it</span></p>");
                let doc = HtmlEngine::new().prepare(html.as_bytes(), &[], &opts).expect("prepared");
                let seen = doc.accessible().iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" ");
                assert!(seen.contains("Your parcel") && !seen.contains("wire it"), "dark {dark}, {hidden}: {seen:?}");
            }
        }
    }

    #[test]
    fn small_drawings_show_and_extra_ones_leave_their_description() {
        let engine = HtmlEngine::new();
        let red_pixels = |html: &str| {
            let mut doc = engine.prepare(html.as_bytes(), &[], &PrepareOptions { scale: 1.0, ..PrepareOptions::default() }).expect("prepared");
            doc.paint_tile(0.0, 200.0).rgba.as_chunks::<4>().0.iter().filter(|p| p[0] > 250 && p[1] < 5 && p[2] < 5).count()
        };
        let inline_red = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\"><rect width=\"24\" height=\"24\" fill=\"#f00\"/></svg>";
        assert!(red_pixels(inline_red) > 400);
        let img_red = "<img width=\"24\" height=\"24\" src=\"data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='24'%20height='24'%3E%3Crect%20width='24'%20height='24'%20fill='%23f00'/%3E%3C/svg%3E\">";
        assert!(red_pixels(img_red) > 400);

        // Past the inline count limit, each extra drawing leaves its aria-label, else its own title, else nothing.
        let mut many = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"><rect width=\"4\" height=\"4\"/></svg>".repeat(40);
        many.push_str("<svg xmlns=\"http://www.w3.org/2000/svg\" aria-label=\"Monthly chart\"><title>Ignored</title><rect width=\"4\" height=\"4\"/></svg>");
        many.push_str("<svg xmlns=\"http://www.w3.org/2000/svg\"><title>Company seal</title><g><title>Inner</title></g><rect width=\"4\" height=\"4\"/></svg>");
        many.push_str("<svg xmlns=\"http://www.w3.org/2000/svg\"><g><title>Nested only</title></g><rect width=\"4\" height=\"4\"/></svg>");
        let doc = engine.prepare(many.as_bytes(), &[], &PrepareOptions::default()).expect("prepared");
        let text = doc.accessible().iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join(" ");
        assert!(text.contains("Monthly chart"), "{text:?}");
        assert!(!text.contains("Ignored"), "{text:?}");
        assert!(text.contains("Company seal"), "{text:?}");
        assert!(!text.contains("Nested only"), "{text:?}");
    }

    #[test]
    fn drawing_text_draws_across_scripts_and_many_font_names() {
        let engine = HtmlEngine::new();
        let opts = PrepareOptions { scale: 1.0, ..PrepareOptions::default() };
        let bg = opts.base_style.page_bg;
        let ink_pixels = |svg: &str| {
            let mut doc = engine.prepare(svg.as_bytes(), &[], &opts).expect("prepared");
            doc.paint_tile(0.0, 220.0)
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0].abs_diff(bg[0]) > 10 || p[1].abs_diff(bg[1]) > 10 || p[2].abs_diff(bg[2]) > 10)
                .count()
        };

        let sample = |text: &str| {
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"240\" height=\"60\"><text x=\"10\" y=\"44\" font-size=\"32\" fill=\"#000\">{text}</text></svg>"
            )
        };
        assert!(ink_pixels(&sample("Hello")) > 50, "ordinary text in a drawing should draw");
        for (label, text, probe) in [
            ("Chinese", "你好", '你'),
            ("Arabic", "مرحبا", 'م'),
            ("emoji", "😀", '😀'),
        ] {
            if blitz_dom::drawing_fonts::system_has_char(probe) {
                assert!(ink_pixels(&sample(text)) > 20, "{label} text in a drawing should draw");
            }
        }

        let families = [
            "Arial", "Georgia", "Verdana", "Tahoma", "Trebuchet MS", "Times New Roman", "Courier New",
            "Impact", "Comic Sans MS", "Palatino", "Helvetica", "Helvetica Neue", "Menlo", "Monaco",
            "Avenir", "Futura", "Gill Sans", "Optima", "Baskerville", "Didot", "Segoe UI", "Calibri",
            "Cambria", "Consolas", "Candara", "Corbel", "Franklin Gothic Medium", "Garamond", "serif",
            "sans-serif", "monospace", "cursive", "fantasy", "ExampleSansA", "ExampleSansB",
        ];
        let mut lines = String::new();
        for (i, family) in families.iter().enumerate() {
            let y = 14 + (i % 10) * 18;
            let x = 6 + (i / 10) * 55;
            lines.push_str(&format!(
                "<text x=\"{x}\" y=\"{y}\" font-family=\"{family}\" font-size=\"12\" fill=\"#000\">Ab</text>"
            ));
        }
        let multi = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"260\" height=\"200\">{lines}</svg>"
        );
        assert!(ink_pixels(&multi) > 100, "drawing with many font names should draw");
    }
}
