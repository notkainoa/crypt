//! Rune UI component for rendering an \`inbox_html::PreparedHtml\` inline inside a Rune scroll
//! column alongside native headers and reply controls.
//!
//! Tall messages are split into fixed 512 pt vertical tiles mounted via \`El::virtual_rows\` and
//! backed by a bounded LRU cache of \`rune::Pixels\` handles (at most \`MAX_CACHED_TILES\` = 6 live
//! RGBA buffers per open message). Steady-state scrolling inside cached tiles performs zero
//! Blitz rasterization.

use inbox_html::{A11yNode, A11yRole, PreparedHtml, SurfaceMode};
use rune::{
    Color, Cursor, Drag, El, GrowthSpec, Key, KeyEvent, Phase, Pixels, PointerEvent, Spring,
    SpringPair, SurfaceFit, Transition, Tx, col, el,
};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

thread_local! {
    static CATCHING: Cell<u32> = const { Cell::new(0) };
    static UNWINDING: Cell<bool> = const { Cell::new(false) };
}

/// Whether a panic on this thread now is one a message's view catches (the host's panic hook
/// asks, once per panic, as for its own catches): false for a second panic while one unwinds.
pub fn catching() -> bool {
    if CATCHING.get() == 0 || UNWINDING.get() {
        return false;
    }
    UNWINDING.set(true);
    true
}

/// `f`, None if it panicked (counted as caught for the host's panic hook).
fn caught<T>(place: &str, _armed: bool, f: impl FnOnce() -> T) -> Option<T> {
    CATCHING.set(CATCHING.get() + 1);
    UNWINDING.set(false);
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        #[cfg(debug_assertions)]
        if _armed {
            panic!("injected panic in a message view's {place} (INBOX_TEST_PANIC)");
        }
        f()
    }));
    UNWINDING.set(false);
    CATCHING.set(CATCHING.get().saturating_sub(1));
    if out.is_err() {
        eprintln!("inbox: caught a panic in a message view's {place}");
    }
    out.ok()
}

/// Logical height of each vertical tile in points (512 pt = 1,024 px at 2x Retina, well under
/// Rune's 8,192 px maximum Pixels texture dimension).
pub const TILE_HEIGHT_PT: f32 = 512.0;

/// Maximum number of live painted tile buffers kept in RAM per open HTML message.
/// Sized to hold Rune's `El::virtual_rows` 5-viewport mount window (~9 tiles at 900 pt viewport)
/// without LRU thrashing during 120 Hz scroll. Typical messages (<= 1,024 pt) hold 1-2 tiles
/// (~2-10 MiB @ 2x Retina); a 10,000+ pt digest caps live tile RAM at ~60 MiB (12 x 5.0 MiB).
pub const MAX_CACHED_TILES: usize = 12;
/// How far below the window's top, and above it, a tile is still painted (points): a tall
/// window's height below and half of it above, so a scroll finds its tiles painted.
const OFF_SCREEN_BELOW: f32 = 1800.0;
const OFF_SCREEN_ABOVE: f32 = 1800.0;

/// The event for opening `url` from a message, or None: only https, http and mailto are ever
/// opened (`inbox_html::link_opens`); javascript:, data:, file: and custom schemes do nothing.
fn open_link(url: &str) -> Option<HtmlViewEvent> {
    (inbox_html::link_opens(url) != inbox_html::LinkOpen::Never).then(|| HtmlViewEvent::OpenLink(url.to_owned()))
}

/// What a secondary press in a message (right-click, control-click, or the Menu key and Shift+F10
/// on a link with the keys) was on: the host's menu for it opens at `at`, in window points.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuAt {
    /// The link's destination, as the message wrote it.
    pub link: Option<String>,
    /// The link's words, as assistive technology reads them.
    pub words: String,
    /// The message's selected text, if any.
    pub selection: Option<String>,
    pub at: (f32, f32),
}

/// Events emitted by `html_body_view` to the host app. The component never opens URLs or
/// mutates global state on its own.
#[derive(Clone, Debug, PartialEq)]
pub enum HtmlViewEvent {
    /// Pointer entered, moved onto, or left a link destination.
    HoverLink(Option<String>),
    /// User clicked a safe link destination (\`http://\`, \`https://\`, \`mailto:\`, \`tel:\`).
    OpenLink(String),
    /// User copied selected text (already written to \`Tx::copy\`; reported for toast/status).
    CopiedText(String),
    /// A secondary press on a link or on selected text: the host's context menu.
    Menu(MenuAt),
}

struct CachedTile {
    pixels: Pixels,
    w_pt: f32,
    h_pt: f32,
    bytes: usize,
    last_used: u64,
    dirty: bool,
}

struct TileState {
    doc: PreparedHtml,
    /// What assistive technology reads, for the layout as it is (taken on first use).
    a11y: Option<Rc<Vec<A11yNode>>>,
    tiles: HashMap<usize, CachedTile>,
    tick: u64,
    tile_paints: u64,
    /// When it arrived, and when a tile of it was last drawn (`HtmlViewState::idle_since`).
    born: rune::time::Instant,
    drawn: Option<rune::time::Instant>,
    /// Where the first tile's top is in the window, in points (the body's `on_layout`, after
    /// scrolling): a tile far outside the window isn't painted.
    window_y: Option<f32>,
    /// Most recent tile index built/requested by `virtual_rows`, so `drop_far` never evicts
    /// currently mounted tiles if `window_y` lags behind a `live_only` wheel scroll.
    recent_tile: Option<usize>,
    /// The next width and scale to lay out at once the one on its way lands (a resize going on).
    next: Option<(f32, f32)>,
    /// What assistive technology reads, on its way from the worker after a relayout (until then
    /// `a11y` is the old layout's).
    a11y_rx: Option<std::sync::mpsc::Receiver<Vec<A11yNode>>>,
    /// Previous tile pixels kept briefly while newly arrived images fade in over their reserved
    /// placeholders (only when document height stayed steady so text pixels align 1:1).
    prev_tiles: Option<(HashMap<usize, Pixels>, rune::time::Instant)>,
    /// Incremented each time a new batch of images lands on an already-shown message, keying the
    /// fading tile layer so Rune's opacity transition plays smoothly without animating first paint.
    reveal_gen: u64,
}

impl TileState {
    fn new(mut doc: PreparedHtml) -> Self {
        let mut tiles = HashMap::new();
        // Every tile the worker painted with the document: the first screen needs no raster
        // on the interface thread.
        let first = doc.take_initial_tile();
        let more = if first.is_some() { doc.take_more_tiles() } else { Vec::new() };
        let w_pt = doc.width_pt();
        for (i, t) in first.into_iter().chain(more).enumerate() {
            let bytes = t.rgba.len();
            let h_pt = t.height_pt;
            let pixels = Pixels::new();
            pixels.set(t.width_px, t.height_px, t.rgba);
            tiles.insert(i, CachedTile { pixels, w_pt, h_pt, bytes, last_used: 1, dirty: false });
        }
        let a11y = doc.take_accessible().map(Rc::new);
        Self {
            doc,
            a11y,
            tiles,
            tick: 1,
            tile_paints: 0,
            born: rune::time::Instant::now(),
            drawn: None,
            window_y: None,
            recent_tile: None,
            next: None,
            a11y_rx: None,
            prev_tiles: None,
            reveal_gen: 0,
        }
    }

    const MAX_VIEW_TILES: usize = 4_096;

    fn tile_count(&self) -> usize {
        let h = self.doc.height_pt();
        if !h.is_finite() || h <= 0.0 {
            return 1;
        }
        ((h / TILE_HEIGHT_PT).ceil().max(1.0) as usize).min(Self::MAX_VIEW_TILES)
    }

    fn tile_geometry(&self, idx: usize) -> (f32, f32) {
        let y = idx as f32 * TILE_HEIGHT_PT;
        let doc_h = self.doc.height_pt();
        let doc_h = if doc_h.is_finite() && doc_h > 0.0 { doc_h } else { TILE_HEIGHT_PT };
        let h = (doc_h - y).clamp(1.0, TILE_HEIGHT_PT);
        (y, h)
    }

    fn pixels_for_tile(&mut self, idx: usize) -> Pixels {
        self.recent_tile = Some(idx);
        // Built though far outside the window (a long conversation's other messages, mounted
        // wherever they sit): what's painted shows, it isn't painted again, and it doesn't count
        // as drawn, so its tiles can go (Html keeps a long conversation's tiles where the reader
        // is). A tile with nothing painted yet is painted wherever it is built: a scroll re-runs
        // no view (the layout handler is `live_only`), so this build is its one chance to be
        // painted before it comes into view.
        let far = self.window_y.is_some_and(|top| {
            let y = top + idx as f32 * TILE_HEIGHT_PT;
            y > OFF_SCREEN_BELOW || y + TILE_HEIGHT_PT < -OFF_SCREEN_ABOVE
        });
        if !far {
            self.drawn = Some(rune::time::Instant::now());
        }
        // A layout on its way: the old pictures show (cut at the column's edge) and nothing is
        // painted, which would wait behind it and be at the old geometry. Released: nothing to
        // paint from (it's prepared again before it's near); far: what it painted shows.
        if self.doc.relayout_pending() || self.doc.released() || (far && self.tiles.contains_key(&idx)) {
            return self.tiles.get(&idx).map_or_else(Pixels::new, |t| t.pixels.clone());
        }
        self.tick = self.tick.wrapping_add(1);
        let now = self.tick;
        let needs_paint = match self.tiles.get_mut(&idx) {
            Some(entry) => {
                entry.last_used = now;
                entry.dirty
            }
            None => true,
        };
        if !needs_paint
            && let Some(entry) = self.tiles.get(&idx)
        {
            return entry.pixels.clone();
        }

        // Painted on the worker, never here: the tile's pixels are set from there when ready
        // (Pixels::set wakes the window), and until then the old picture (a selection being
        // redrawn) or nothing (a tile coming into the mount window, usually off screen) shows.
        let (y_pt, h_pt) = self.tile_geometry(idx);
        let w_pt = self.doc.width_pt();
        let scale = self.doc.scale();
        let bytes = ((w_pt * scale).round() * (h_pt * scale).round() * 4.0) as usize;
        self.tile_paints += 1;

        if let Some(entry) = self.tiles.get_mut(&idx) {
            let p = entry.pixels.clone();
            self.doc.paint_tile_then(y_pt, h_pt, move |t| p.set(t.width_px, t.height_px, t.rgba));
            entry.w_pt = w_pt;
            entry.h_pt = h_pt;
            entry.bytes = bytes;
            entry.last_used = now;
            entry.dirty = false;
            entry.pixels.clone()
        } else {
            let p = Pixels::new();
            let target = p.clone();
            self.doc.paint_tile_then(y_pt, h_pt, move |t| target.set(t.width_px, t.height_px, t.rgba));
            self.tiles.insert(
                idx,
                CachedTile {
                    pixels: p.clone(),
                    w_pt,
                    h_pt,
                    bytes,
                    last_used: now,
                    dirty: false,
                },
            );
            self.evict_lru(idx);
            p
        }
    }

    fn evict_lru(&mut self, keep_idx: usize) {
        while self.tiles.len() > MAX_CACHED_TILES {
            let victim = self
                .tiles
                .iter()
                .filter(|&(k, _)| *k != keep_idx)
                .min_by_key(|(_, v)| v.last_used)
                .map(|(&k, _)| k);
            if let Some(k) = victim {
                self.tiles.remove(&k);
            } else {
                break;
            }
        }
    }

    /// Drops the tiles now far outside the window (all but the first, what arriving at the
    /// message's top shows): a message on screen keeps only the tiles near it.
    /// Visible tile range (start, count, TILE_HEIGHT_PT) to pre-paint on the worker during
    /// an async relayout so the visible viewport swaps atomically with zero blank frames.
    fn visible_prepaint(&self) -> (usize, usize, f32) {
        let start = self
            .window_y
            .map_or(0, |top| ((-top).max(0.0) / TILE_HEIGHT_PT).floor() as usize);
        (start, 3, TILE_HEIGHT_PT)
    }

    fn drop_far(&mut self) {
        let Some(top) = self.window_y else { return };
        let recent = self.recent_tile;
        self.tiles.retain(|&i, _| {
            let y = top + i as f32 * TILE_HEIGHT_PT;
            let near_window = y <= OFF_SCREEN_BELOW && y + TILE_HEIGHT_PT >= -OFF_SCREEN_ABOVE;
            let near_mounted = recent.is_some_and(|r| i.abs_diff(r) <= 6);
            i == 0 || near_window || near_mounted
        });
    }

    fn mark_all_dirty(&mut self) {
        for entry in self.tiles.values_mut() {
            entry.dirty = true;
        }
    }

    fn clear_tiles(&mut self) {
        self.tiles.clear();
        self.prev_tiles = None;
    }

    fn cached_bytes(&self) -> usize {
        self.tiles.values().map(|t| t.bytes).sum()
    }
}

/// Per-open-message state held by the host app in its Rune state struct.
pub struct HtmlViewState {
    inner: RefCell<TileState>,
    hovered_link: Option<String>,
    dragging_selection: bool,
    drag_start: [f32; 2],
    drag_moved: bool,
    revision: u64,
    /// The host's wake: with one, a new width lays out without the interface thread waiting
    /// (`set_wake`).
    wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    /// Find's query asked while a layout was on its way, and the matches last found.
    find_after: Option<String>,
    found: Vec<[f32; 4]>,
    /// Put before each accessible piece's key ("<tag>a7"), so a host with several documents on
    /// screen can tell from the keyboard focus which one a link is in.
    key_tag: String,
    /// A panic in this message's own work (painting a tile, laying out, hit testing, selecting,
    /// a key): the view is done with and draws nothing more; the host takes it away (`failed`).
    failed: Cell<bool>,
    /// Debug builds: the place a test panic is armed at (`arm_test_panic`).
    test_panic: Option<String>,
}

impl HtmlViewState {
    /// Whether this view's own work panicked: the host should drop it and show the message
    /// another way (its text, or that it couldn't be shown).
    pub fn failed(&self) -> bool {
        self.failed.get()
    }

    /// Debug builds: panic at `place` (paint, layout, pointer, drag, key) inside this view's
    /// next guarded work, to prove the catch.
    pub fn arm_test_panic(&mut self, place: &str) {
        if cfg!(debug_assertions) {
            self.test_panic = Some(place.to_owned());
        }
    }

    /// `f` for this message, caught: a panic marks the view failed, wakes the host, and gives
    /// None (nothing it did is used again: the host drops the view).
    fn guard<T>(&self, place: &str, f: impl FnOnce() -> T) -> Option<T> {
        if self.failed.get() {
            return None;
        }
        let armed = cfg!(debug_assertions) && self.test_panic.as_deref() == Some(place);
        let out = caught(place, armed, f);
        if out.is_none() {
            self.fail();
        }
        out
    }

    /// `guard` for work that changes the view.
    fn guard_mut<T>(&mut self, place: &str, f: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if self.failed.get() {
            return None;
        }
        let armed = cfg!(debug_assertions) && self.test_panic.as_deref() == Some(place);
        let out = caught(place, armed, || f(self));
        if out.is_none() {
            self.fail();
        }
        out
    }

    fn fail(&self) {
        self.failed.set(true);
        if let Some(w) = &self.wake {
            w();
        }
    }

    /// Sets the tag before each accessible piece's key (see `key_tag`).
    pub fn set_key_tag(&mut self, tag: impl Into<String>) {
        self.key_tag = tag.into();
    }

    /// Wrap a prepared document ready to be displayed by \`html_body_view\`.
    pub fn new(doc: PreparedHtml) -> Self {
        Self {
            inner: RefCell::new(TileState::new(doc)),
            hovered_link: None,
            dragging_selection: false,
            drag_start: [0.0, 0.0],
            drag_moved: false,
            revision: 1,
            wake: None,
            find_after: None,
            found: Vec::new(),
            key_tag: String::new(),
            failed: Cell::new(false),
            test_panic: None,
        }
    }

    /// The host's wake (it runs on another thread): with it, a resize lays the message out
    /// again without the interface thread waiting, the old layout showing until the new one
    /// lands; `poll` takes it.
    pub fn set_wake(&mut self, wake: std::sync::Arc<dyn Fn() + Send + Sync>) {
        self.wake = Some(wake);
    }

    /// Carry over the previous view's painted tiles so newly arrived images crossfade smoothly
    /// from their reserved placeholders instead of popping. Only keeps the old tiles when document
    /// height did not shift (so unchanged text stays 100% crisp with zero ghosting).
    pub fn inherit_fade(&mut self, prev: &HtmlViewState) {
        let prev_inner = prev.inner.borrow();
        let mut inner = self.inner.borrow_mut();
        let same_height = (inner.doc.height_pt() - prev_inner.doc.height_pt()).abs() <= 2.0;
        let same_width = (inner.doc.width_pt() - prev_inner.doc.width_pt()).abs() <= 1.0;
        if !same_height || !same_width || prev_inner.tiles.is_empty() {
            return;
        }
        let text_aligned = match (&prev_inner.a11y, &inner.a11y) {
            (Some(old), Some(new)) => {
                // O(N) lookup table instead of O(N^2) scan over all a11y nodes on the UI thread.
                let mut by_text: HashMap<&str, Vec<(A11yRole, [f32; 2])>> = HashMap::with_capacity(new.len());
                for n in new.iter() {
                    if !matches!(n.role, A11yRole::Image) && !n.text.trim().is_empty() {
                        by_text.entry(n.text.as_str()).or_default().push((n.role, [n.rect[0], n.rect[1]]));
                    }
                }
                old.iter()
                    .filter(|n| !matches!(n.role, A11yRole::Image) && !n.text.trim().is_empty())
                    .all(|o| {
                        by_text
                            .get(o.text.as_str())
                            .and_then(|v| v.iter().find(|&&(r, xy)| r == o.role && (xy[0] - o.rect[0]).abs() <= 2.0))
                            .is_none_or(|&(_, xy)| (xy[1] - o.rect[1]).abs() <= 3.0)
                    })
            }
            _ => true,
        };
        if text_aligned {
            let snap: HashMap<usize, Pixels> = prev_inner
                .tiles
                .iter()
                .map(|(&k, v)| (k, v.pixels.clone()))
                .collect();
            inner.prev_tiles = Some((snap, rune::time::Instant::now()));
            inner.reveal_gen = prev_inner.reveal_gen.wrapping_add(1).max(1);
        }
    }

    /// Takes what the worker finished since the last frame: a relayout (its tiles then paint
    /// again, each keeping its old picture until the new one lands; another width asked for in
    /// the meantime goes next) and what assistive technology reads. True when something changed.
    pub fn poll(&mut self) -> bool {
        if self.failed.get() {
            return false;
        }
        let mut st = self.inner.borrow_mut();
        let mut changed = false;
        if st.prev_tiles.as_ref().is_some_and(|(_, at)| at.elapsed().as_secs_f32() > 0.6) {
            st.prev_tiles = None;
        }
        if let Some((_, painted)) = st.doc.relayout_landed() {
            st.mark_all_dirty();
            let n = st.tile_count();
            st.tiles.retain(|&i, _| i < n);
            let w_pt = st.doc.width_pt();
            st.tick = st.tick.wrapping_add(1);
            let now = st.tick;
            for (idx, t) in painted {
                let bytes = t.rgba.len();
                let h_pt = t.height_pt;
                if let Some(entry) = st.tiles.get_mut(&idx) {
                    entry.pixels.set(t.width_px, t.height_px, t.rgba);
                    entry.w_pt = w_pt;
                    entry.h_pt = h_pt;
                    entry.bytes = bytes;
                    entry.last_used = now;
                    entry.dirty = false;
                } else {
                    let pixels = Pixels::new();
                    pixels.set(t.width_px, t.height_px, t.rgba);
                    st.tiles.insert(idx, CachedTile { pixels, w_pt, h_pt, bytes, last_used: now, dirty: false });
                }
            }
            if let Some((w, s)) = st.next.take()
                && ((st.doc.width_pt() - w).abs() > 1.0 || (st.doc.scale() - s).abs() > 0.01)
                && let Some(wake) = self.wake.clone()
            {
                let prepaint = st.visible_prepaint();
                st.doc.relayout_with_tiles_then(w, s, Some(prepaint), move || wake());
            }
            if !st.doc.relayout_pending() {
                if let Some(wake) = self.wake.clone() {
                    st.a11y_rx = Some(st.doc.accessible_then(move || wake()));
                }
                if let Some(q) = self.find_after.take() {
                    self.found = st.doc.find(&q);
                }
            }
            changed = true;
        }
        if let Some(rx) = &st.a11y_rx
            && let Ok(nodes) = rx.try_recv()
        {
            st.a11y = Some(Rc::new(nodes));
            st.a11y_rx = None;
            changed = true;
        }
        drop(st);
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    /// Replace the document (e.g., after the user allows remote images or toggles dark mode).
    pub fn set_document(&mut self, doc: PreparedHtml) {
        *self.inner.borrow_mut() = TileState::new(doc);
        self.hovered_link = None;
        self.dragging_selection = false;
        self.revision = self.revision.wrapping_add(1);
    }

    /// The width the message is laid out at, or is being laid out at when a new one is on its
    /// way (the host places it by this; its tiles show the old layout, cut at the right, until
    /// the new one lands).
    pub fn width_pt(&self) -> f32 {
        let st = self.inner.borrow();
        st.next.or_else(|| st.doc.relayout_target()).map_or_else(|| st.doc.width_pt(), |(w, _)| w)
    }

    pub fn height_pt(&self) -> f32 {
        self.inner.borrow().doc.height_pt()
    }

    pub fn surface_mode(&self) -> SurfaceMode {
        self.inner.borrow().doc.surface_mode()
    }

    pub fn has_blocked_remote_content(&self) -> bool {
        self.inner.borrow().doc.has_blocked_remote_content()
    }

    /// The sender's design width in points, or None for prose-like mail
    /// (`PreparedHtml::design_width_pt`).
    pub fn design_width_pt(&self) -> Option<f32> {
        self.inner.borrow().doc.design_width_pt()
    }

    /// Whether the top of the message imitates the app's own lines (`PreparedHtml::chrome_lookalike`).
    pub fn chrome_lookalike(&self) -> bool {
        self.inner.borrow().doc.chrome_lookalike()
    }

    /// The width the sender's media queries were decided for (`PreparedHtml::media_width_pt`).
    pub fn media_width_pt(&self) -> f32 {
        self.inner.borrow().doc.media_width_pt()
    }

    /// Finds `query` and marks every match (`PreparedHtml::find`): the matches in reading
    /// order, [x, y, width, height] in points from the message's top left. An empty query
    /// clears the marks.
    pub fn find(&mut self, query: &str) -> Vec<[f32; 4]> {
        if self.failed.get() {
            return Vec::new();
        }
        let mut st = self.inner.borrow_mut();
        // A layout on its way: found again once it lands (the marks themselves are kept by the
        // worker and follow the layout); until then the matches last found.
        if st.doc.released() {
            return Vec::new();
        }
        if st.doc.relayout_pending() {
            self.find_after = Some(query.to_owned());
            return self.found.clone();
        }
        let found = st.doc.find(query);
        st.mark_all_dirty();
        self.revision = self.revision.wrapping_add(1);
        self.found = found.clone();
        found
    }

    /// Makes match `index` the current one (painted strong and ringed), or none; returns where
    /// it is now, in points, for the reader to bring into view.
    pub fn set_current_match(&mut self, index: Option<usize>) -> Option<[f32; 4]> {
        if self.failed.get() {
            return None;
        }
        let mut st = self.inner.borrow_mut();
        if st.doc.relayout_pending() || st.doc.released() {
            return None;
        }
        let rect = st.doc.set_current_match(index);
        st.mark_all_dirty();
        self.revision = self.revision.wrapping_add(1);
        rect
    }

    /// A fixed design with no card of its own left (`PreparedHtml::design_on_page`): line it up
    /// with the message header rather than centring it.
    pub fn design_on_page(&self) -> bool {
        self.inner.borrow().doc.design_on_page()
    }

    /// Roughly what the prepared document keeps, tiles not counted
    /// (`PreparedHtml::approx_bytes`).
    pub fn approx_bytes(&self) -> usize {
        self.inner.borrow().doc.approx_bytes()
    }

    /// What the document keeps once prepared, released or not (`PreparedHtml::prepared_bytes`).
    pub fn prepared_bytes(&self) -> usize {
        self.inner.borrow().doc.prepared_bytes()
    }

    /// How many blocked pictures someone would see (not tracking pixels, hidden pictures, fonts
    /// or stylesheets): `Document::blocked_pictures`.
    pub fn blocked_pictures(&self) -> usize {
        self.inner.borrow().doc.blocked_pictures()
    }

    /// The services that serve the message's tracking pictures
    /// (`PreparedHtml::tracker_services`): the byline counts them with its links' services.
    pub fn tracker_services(&self) -> Vec<String> {
        self.inner.borrow().doc.tracker_services().to_vec()
    }

    /// How far from the top (points) the message shows only its background
    /// (`PreparedHtml::leading_blank_pt`): the reader trims that much blank space from the top of
    /// prose-like mail.
    pub fn leading_blank_pt(&self) -> f32 {
        self.inner.borrow().doc.leading_blank_pt()
    }

    /// The colour the message paints to its own edges, when it isn't the reader's page
    /// (`PreparedHtml::ground`): a host can carry it on past the message's sides.
    pub fn ground(&self) -> Option<[u8; 3]> {
        self.inner.borrow().doc.ground()
    }

    /// The colour the message paints to its edges on any surface (`PreparedHtml::edge_colour`).
    pub fn edge_colour(&self) -> Option<[u8; 3]> {
        self.inner.borrow().doc.edge_colour()
    }

    /// The sheet the message paints of its own, in points as laid out
    /// (`PreparedHtml::surface_box_pt`).
    pub fn surface_box_pt(&self) -> Option<[f32; 4]> {
        self.inner.borrow().doc.surface_box_pt()
    }

    /// Whether the mail was scaled down to fit its width.
    pub fn fitted(&self) -> bool {
        self.inner.borrow().doc.fitted()
    }

    pub fn blocked_remote_url_count(&self) -> usize {
        self.inner.borrow().doc.blocked_remote_urls().len()
    }

    /// What assistive technology reads of the message, for its layout now.
    pub fn accessible(&self) -> Rc<Vec<A11yNode>> {
        let mut st = self.inner.borrow_mut();
        if let Some(rx) = &st.a11y_rx
            && let Ok(nodes) = rx.try_recv()
        {
            st.a11y = Some(Rc::new(nodes));
            st.a11y_rx = None;
        }
        if let Some(a) = &st.a11y {
            return a.clone();
        }
        // On its way: nothing to read for a frame rather than a wait.
        if st.a11y_rx.is_some() || st.doc.relayout_pending() || st.doc.released() {
            return Rc::new(Vec::new());
        }
        let t0 = rune::time::Instant::now();
        let a = Rc::new(st.doc.accessible());
        timing("accessible", t0);
        st.a11y = Some(a.clone());
        a
    }

    pub fn hovered_link(&self) -> Option<&str> {
        self.hovered_link.as_deref()
    }

    /// What a secondary press at (x, y), in the document's points, is on: the link there (its
    /// destination and words) and the selected text. None on neither.
    fn menu_at(&self, link: Option<(String, String)>, x: f32, y: f32, at: (f32, f32)) -> Option<MenuAt> {
        let st = self.inner.borrow();
        if st.doc.relayout_pending() || st.doc.released() {
            return None;
        }
        let link = link.or_else(|| {
            let nodes = st.a11y.as_ref()?;
            nodes.iter().rev().find(|n| n.url.is_some() && x >= n.rect[0] && x < n.rect[0] + n.rect[2] && y >= n.rect[1] && y < n.rect[1] + n.rect[3]).map(|n| (n.url.clone().unwrap_or_default(), n.text.clone()))
        });
        let link = link.filter(|(u, _)| !reader_own(u));
        let selection = if st.doc.has_selection() { st.doc.selected_text().filter(|t| !t.trim().is_empty()) } else { None };
        if link.is_none() && selection.is_none() {
            return None;
        }
        let (link, words) = link.map_or((None, String::new()), |(u, w)| (Some(u), w));
        Some(MenuAt { link, words, selection, at })
    }

    pub fn tile_count(&self) -> usize {
        self.inner.borrow().tile_count()
    }

    pub fn cached_tile_count(&self) -> usize {
        self.inner.borrow().tiles.len()
    }

    pub fn cached_tile_bytes(&self) -> usize {
        self.inner.borrow().cached_bytes()
    }

    pub fn total_tile_paints(&self) -> u64 {
        self.inner.borrow().tile_paints
    }

    /// Frees every painted tile; they paint again as they come into view. For a host whose
    /// reader is hidden but keeps the document.
    pub fn release_tiles(&mut self) {
        let mut st = self.inner.borrow_mut();
        if !st.tiles.is_empty() {
            st.clear_tiles();
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Frees the laid-out document, its tiles and its accessible pieces, keeping what showing it
    /// again needs: its size and where it is in the window (`PreparedHtml::release`). The
    /// host prepares the message again before it comes near; until then it holds its exact
    /// space and paints nothing.
    pub fn release(&mut self) {
        let mut st = self.inner.borrow_mut();
        if st.doc.released() {
            return;
        }
        st.doc.release();
        st.tiles.clear();
        st.next = None;
        st.a11y_rx = None;
        // Nor what a screen reader would read: each piece is an element in the app's tree, and
        // a long thread's husks kept 56,000 of them (about 250 MB). It's read again once the
        // message is prepared again, near the window, where it's drawn.
        st.a11y = None;
        drop(st);
        self.find_after = None;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Released with `release`.
    pub fn released(&self) -> bool {
        self.inner.borrow().doc.released()
    }

    /// Where the message's top is in the window and how tall it is, in points, as last laid out
    /// (None before its first layout).
    pub fn window_span(&self) -> Option<(f32, f32)> {
        let st = self.inner.borrow();
        st.window_y.map(|y| (y, st.doc.height_pt()))
    }

    /// Neither arrived nor drawn since `t`: off screen, as far as its tiles go.
    pub fn idle_since(&self, t: rune::time::Instant) -> bool {
        let st = self.inner.borrow();
        st.born < t && st.drawn.is_none_or(|d| d < t)
    }

    /// Frees only tiles far outside the visible window (keeps all visible & nearby tiles intact
    /// so a still message on screen never loses tiles or flickers).
    pub fn drop_far_tiles(&mut self) {
        let mut st = self.inner.borrow_mut();
        st.drop_far();
    }

    /// Frees every painted tile past the first `keep` tiles (keeping the first screenful so
    /// re-opening a recently viewed conversation paints immediately); the rest paint again as
    /// they come into view. Returns the bytes freed.
    pub fn keep_first_tiles(&mut self, keep: usize) -> usize {
        let mut st = self.inner.borrow_mut();
        let before = st.cached_bytes();
        st.tiles.retain(|&i, _| i < keep);
        let freed = before - st.cached_bytes();
        if freed > 0 {
            self.revision = self.revision.wrapping_add(1);
        }
        freed
    }

    /// Frees every painted tile but the first (what arriving at the message's top shows at once);
    /// the rest paint again as they come into view. Returns the bytes freed.
    pub fn keep_first_tile(&mut self) -> usize {
        self.keep_first_tiles(1)
    }

    /// Re-layout if the available reader column width or scale changed significantly.
    pub fn sync_geometry(&mut self, width_pt: f32, scale: f32) -> bool {
        let mut st = self.inner.borrow_mut();
        // Released: laid out again when it's prepared again.
        if st.doc.released() {
            return false;
        }
        // With the host's wake, never waited for: the width last asked for (on its way, or next)
        // is what a new one is compared with; one on its way is followed by the newest only.
        if let Some(wake) = self.wake.clone() {
            let wanted = st.next.or_else(|| st.doc.relayout_target()).unwrap_or((st.doc.width_pt(), st.doc.scale()));
            if width_pt < 120.0 || ((wanted.0 - width_pt).abs() <= 1.0 && (wanted.1 - scale).abs() <= 0.01) {
                return false;
            }
            if st.doc.relayout_pending() {
                st.next = Some((width_pt, scale));
            } else {
                let prepaint = st.visible_prepaint();
                st.doc.relayout_with_tiles_then(width_pt, scale, Some(prepaint), move || wake());
            }
            return true;
        }
        let w_diff = (st.doc.width_pt() - width_pt).abs();
        let s_diff = (st.doc.scale() - scale).abs();
        if width_pt >= 120.0 && (w_diff > 1.0 || s_diff > 0.01) {
            let t0 = rune::time::Instant::now();
            st.doc.relayout(width_pt, scale);
            timing("relayout", t0);
            st.clear_tiles();
            st.a11y = None;
            self.revision = self.revision.wrapping_add(1);
            true
        } else {
            false
        }
    }

    fn handle_pointer_move(&mut self, x: f32, y: f32) -> Option<HtmlViewEvent> {
        // A layout on its way: the link under the pointer is looked for once it lands.
        if self.inner.borrow().doc.relayout_pending() || self.inner.borrow().doc.released() {
            return None;
        }
        // From the links' rectangles the view holds (its accessible pieces, the ones a click
        // opens through), never a wait on the worker: a long thread's pointer moved over one
        // message while the worker prepared another (180 ms each), and every wheel step waited
        // for it (43% of the interface thread's time, round 9). Without them yet (a layout's on
        // the way), the link stays as it was; a host with no wake still asks the document.
        let link = {
            let st = self.inner.borrow();
            match (&st.a11y, &st.a11y_rx) {
                (Some(nodes), None) => link_at(nodes, x, y),
                _ if self.wake.is_some() => return None,
                _ => st.doc.hit_link(x, y),
            }
        };
        if link != self.hovered_link {
            self.hovered_link = link.clone();
            return Some(HtmlViewEvent::HoverLink(link));
        }
        None
    }

    fn handle_hover_leave(&mut self) -> Option<HtmlViewEvent> {
        if self.hovered_link.take().is_some() {
            return Some(HtmlViewEvent::HoverLink(None));
        }
        None
    }

    /// `from_link`: the drag began on a link's accessibility piece, whose own press opens the
    /// link on a click, so a click here opens nothing.
    fn handle_drag(&mut self, d: &Drag, shift: bool, from_link: bool) -> Option<HtmlViewEvent> {
        let mut st = self.inner.borrow_mut();
        match d.phase {
            // Shift-click carries the selection to the click, and a drag from there goes on.
            Phase::Down if shift && d.clicks <= 1 && st.doc.has_selection() => {
                self.drag_start = [d.x, d.y];
                self.drag_moved = true;
                self.dragging_selection = true;
                if st.doc.extend_selection(d.x, d.y) {
                    st.mark_all_dirty();
                    self.revision = self.revision.wrapping_add(1);
                }
                None
            }
            Phase::Down => {
                self.drag_start = [d.x, d.y];
                self.drag_moved = false;
                let had_sel = st.doc.clear_selection();
                self.dragging_selection = st.doc.begin_selection_clicks(d.x, d.y, d.clicks) && d.clicks <= 1;
                if d.clicks > 1 {
                    st.mark_all_dirty();
                    self.revision = self.revision.wrapping_add(1);
                }
                if had_sel {
                    st.mark_all_dirty();
                    self.revision = self.revision.wrapping_add(1);
                }
                None
            }
            Phase::Move => {
                let dist = (d.x - self.drag_start[0]).hypot(d.y - self.drag_start[1]);
                if dist > 3.0 {
                    self.drag_moved = true;
                }
                if self.drag_moved && self.dragging_selection && st.doc.extend_selection(d.x, d.y) {
                    st.mark_all_dirty();
                    self.revision = self.revision.wrapping_add(1);
                }
                None
            }
            Phase::Up => {
                self.dragging_selection = false;
                if !self.drag_moved && !from_link {
                    let link = st.doc.hit_link(d.x, d.y);
                    if let Some(url) = link {
                        return open_link(&url);
                    }
                }
                None
            }
        }
    }

    /// Whether the key was the message's (so it goes no further), and what to tell the host.
    fn handle_key(&mut self, key: &KeyEvent, tx: &mut Tx) -> (bool, Option<HtmlViewEvent>) {
        if key.is_command('c')
            && let Some(text) = self.inner.borrow().doc.selected_text()
        {
            tx.copy(text.clone());
            return (true, Some(HtmlViewEvent::CopiedText(text)));
        }
        // ⌘A takes the whole message while the keys are in it, and nothing else does.
        if key.is_command('a') {
            let mut st = self.inner.borrow_mut();
            if st.doc.select_all() {
                st.mark_all_dirty();
                self.revision = self.revision.wrapping_add(1);
            }
            return (true, None);
        }
        if matches!(key.key, Key::Escape) {
            let mut st = self.inner.borrow_mut();
            if st.doc.clear_selection() {
                st.mark_all_dirty();
                self.revision = self.revision.wrapping_add(1);
                return (true, None);
            }
        }
        (false, None)
    }
}

/// Reads the message's view state out of the host's state; `None` once it's gone (the message
/// closed or re-prepared under another key), and the body then draws and does nothing.
pub type ViewRef<S> = Rc<dyn Fn(&S) -> Option<&HtmlViewState>>;
/// Mutable twin of [`ViewRef`].
pub type ViewMut<S> = Rc<dyn Fn(&mut S) -> Option<&mut HtmlViewState>>;

/// How a message prepared for light paper (`SurfaceMode::LightPaperCard`) is framed. The host
/// chooses: a rounded card with a hairline ([`Paper::card`], the demo's), or a square band of
/// its own page tone reaching past the text column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paper {
    /// The paper behind the message (also its padding).
    pub fill: Color,
    /// Padding left and right of the message, in points; the element is this much wider on
    /// each side than the width the message was laid out at.
    pub pad_x: f32,
    /// Padding above and below, in points.
    pub pad_y: f32,
    pub radius: f32,
    pub border: Option<Color>,
    /// How much of `under` shows through the message (0 = none): a uniform dim, so bright
    /// light-designed mail sits quieter on a dark page.
    pub dim: f32,
    /// What shows through when `dim` is above 0 (the host's dark page).
    pub under: Color,
}

impl Paper {
    /// The demo's rounded white card with a hairline, 12 pt in from its edge.
    pub fn card(dark: bool) -> Self {
        Self { fill: Color::WHITE, pad_x: 12.0, pad_y: 12.0, radius: 10.0, border: dark.then(|| Color::WHITE.alpha(0.14)), dim: 0.0, under: Color::WHITE }
    }
}

thread_local! {
    static TOUCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Says whether a finger is what points here (`Cx::touch_controls`). Then nothing in a message
/// drags, because a finger on an element that drags moves that and not the page; a tap still
/// opens a link.
pub fn set_touch(on: bool) {
    TOUCH.set(on);
}

/// What [`set_touch`] last said.
pub fn touch() -> bool {
    TOUCH.get()
}

/// `El::on_drag`, for a pointer that isn't a finger.
trait PointerDrag {
    fn pointer_drag<S: 'static>(self, f: impl Fn(&mut S, &mut Drag, &mut Tx) + 'static) -> Self;
}

impl PointerDrag for El {
    fn pointer_drag<S: 'static>(self, f: impl Fn(&mut S, &mut Drag, &mut Tx) + 'static) -> Self {
        if touch() { self } else { self.on_drag(f) }
    }
}

/// Build the Rune element showing \`HtmlViewState\` inside a parent \`.scroll(...)\` column.
///
/// - \`key\`: unique Rune element key for this message body (e.g. \`"html-body"\` or \`message_id\`).
/// - \`scale\`: \`cx.env().scale\` from the current Rune view context.
/// - \`paper\`: how to frame a message prepared for light paper; \`None\` draws it unframed.
/// - \`access_ref\` / \`access_mut\`: accessors into the host app state \`S\` (closures, so one
///   host can show several messages, each reading its own state).
/// - \`on_event\`: callback invoked on link hover, link click, or copy.
pub fn html_body_view<S: 'static>(
    key: impl Into<String>,
    state: &HtmlViewState,
    scale: f32,
    paper: Option<Paper>,
    access_ref: ViewRef<S>,
    access_mut: ViewMut<S>,
    on_event: fn(&mut S, HtmlViewEvent, &mut Tx),
) -> El {
    let key_str = key.into();
    let tile_count = state.tile_count();
    let width_pt = state.width_pt();
    let surface_mode = state.surface_mode();
    let cursor = if state.hovered_link.is_some() {
        Cursor::Pointer
    } else {
        Cursor::Text
    };
    let paper = paper.filter(|_| surface_mode == SurfaceMode::LightPaperCard);
    let (pad_x, pad_y) = paper.map_or((0.0, 0.0), |p| (p.pad_x, p.pad_y));

    let tiles_col = col()
        .key(format!("{key_str}-tiles"))
        .role("none")
        .w_full()
        .min_w(0.0)
        // Tiles wider than the column (a layout at the old width while the new one is on its
        // way) keep their left edge and are cut at the right.
        .items_start()
        .growth(GrowthSpec::default())
        .virtual_rows(
            tile_count,
            TILE_HEIGHT_PT,
            move |_s: &S, idx: usize| Cow::Owned(format!("t{idx}")),
            move |s: &S, idx: usize| {
                let Some(st_view) = access_ref(s) else {
                    return el().w(width_pt).h(TILE_HEIGHT_PT);
                };
                // Painting the sender's page is this message's own work: a panic there costs
                // only this view (`guard`).
                let painted = st_view.guard("paint", || {
                    let mut inner = st_view.inner.borrow_mut();
                    let (_y, doc_h_pt) = inner.tile_geometry(idx);
                    let doc_w_pt = inner.doc.width_pt();
                    let pixels = inner.pixels_for_tile(idx);
                    // Draw at the tile's own painted size so mid-resize tiles stay crisp and
                    // unstretched (clipped cleanly by the column) until the new tiles land.
                    let (w_pt, h_pt) = inner
                        .tiles
                        .get(&idx)
                        .map_or((doc_w_pt, doc_h_pt), |t| (t.w_pt, t.h_pt));
                    let prev = inner.prev_tiles.as_ref().and_then(|(m, _)| m.get(&idx).cloned());
                    let rev = inner.reveal_gen;
                    (h_pt, w_pt, pixels, prev, rev)
                });
                let Some((h_pt, w_pt, pixels, prev, rev)) = painted else {
                    return el().w(width_pt).h(TILE_HEIGHT_PT);
                };
                if let Some(prev_px) = prev.filter(|_| rev > 0) {
                    // Crossfade newly loaded images quickly in place over the reserved
                    // placeholder tile using a no-bounce 160 ms opacity spring.
                    let fade = Transition::opacity()
                        .springs(SpringPair::new(Spring::new(0.16, 0.0), Spring::new(0.14, 0.0)));
                    return el()
                        .w(w_pt)
                        .h(h_pt)
                        .animated_changes()
                        .transition(Transition::none())
                        .child(
                            el().key(format!("t{idx}-prev"))
                                .w(w_pt)
                                .h(h_pt)
                                .pixels_fit(&prev_px, SurfaceFit::Fill)
                                .a11y_hidden(),
                        )
                        .child(
                            el().key(format!("t{idx}-img-{rev}"))
                                .absolute(0.0, 0.0)
                                .w(w_pt)
                                .h(h_pt)
                                .pixels_fit(&pixels, SurfaceFit::Fill)
                                .transition(fade)
                                .a11y_hidden(),
                        )
                        .a11y_hidden();
                }
                if rev > 0 {
                    return el()
                        .w(w_pt)
                        .h(h_pt)
                        .child(
                            el().key(format!("t{idx}-img-{rev}"))
                                .w(w_pt)
                                .h(h_pt)
                                .pixels_fit(&pixels, SurfaceFit::Fill)
                                .a11y_hidden(),
                        )
                        .a11y_hidden();
                }
                // The picture of the text; what it says is published by the layer over it.
                el().w(w_pt)
                    .h(h_pt)
                    .pixels_fit(&pixels, SurfaceFit::Fill)
                    .a11y_hidden()
            },
        );

    // Dimmed: the tiles show through to `under`, and the padding is the paper already mixed.
    let tiles_col = match paper {
        Some(p) if p.dim > 0.0 => col().w_full().fill(p.under).child(tiles_col.layer_opacity(1.0 - p.dim.clamp(0.0, 1.0))),
        _ => tiles_col,
    };
    // Rune can't take the document's own accessibility tree as a subtree, so its text, links,
    // headings and pictures are published by invisible labelled elements laid over the tiles
    // at the rectangles they occupy, in reading order. Memoized by the Rc<Vec<A11yNode>> identity
    // and layout box so scrolling or sibling updates never rebuild hundreds of invisible nodes.
    let nodes = state.accessible();
    let height_pt = state.height_pt();
    let a11y_key = (Rc::as_ptr(&nodes) as usize, nodes.len(), &state.key_tag, pad_x.to_bits(), pad_y.to_bits(), width_pt.to_bits(), height_pt.to_bits());
    let layer = rune::memo("a11y", a11y_key, || {
        let mut children_of: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
        let mut roots = Vec::new();
        for (i, n) in nodes.iter().enumerate() {
            if let Some(p) = n.parent && p < nodes.len() {
                children_of[p].push(i);
            } else {
                roots.push(i);
            }
        }
        col()
            .role("none")
            .absolute(pad_x, pad_y)
            .w(width_pt)
            .h(height_pt)
            .children(roots.into_iter().map(|i| a11y_tree::<S>(&state.key_tag, &nodes, &children_of, i, on_event, access_mut.clone())))
    });
    let (m_ref, m_mut, m_drag, m_key, m_menu) = (access_mut.clone(), access_mut.clone(), access_mut.clone(), access_mut.clone(), access_mut.clone());
    // As wide as the message was laid out, or narrower when the column is (a window being
    // resized): then it lays out again at its new width, and until that lands what doesn't fit
    // is cut at its edge rather than running past the pane.
    let mut body = col()
        .key(key_str)
        .w_full()
        // Never wider than the column for its tiles' sake (the old layout's, while a new one is
        // on its way): what doesn't fit is cut at the right.
        .min_w(0.0)
        .clip_rounded(paper.map_or(0.0, |p| p.radius))
        .focusable(true)
        .no_focus_ring()
        // What the group is called when the keys or a screen reader reach it: never its key.
        .label("Message text")
        .cursor(cursor)
        .child(tiles_col)
        .child(layer)
        .on_layout_tx(move |s: &mut S, [_x, y, w, _h], tx: &mut Tx| {
            let content_w = (w - pad_x * 2.0).max(120.0);
            let mut needs_rebuild = false;
            if let Some(v) = access_mut(s) {
                // Laying the sender's page out at a new width: this message's own work.
                let res = v.guard_mut("layout", |v| {
                    let mut st = v.inner.borrow_mut();
                    st.window_y = Some(y + pad_y);
                    st.drop_far();
                    drop(st);
                    let synced = v.sync_geometry(content_w, scale);
                    synced && v.wake.is_none()
                });
                needs_rebuild = res != Some(false);
            }
            if !needs_rebuild {
                tx.live_only();
            }
        })
        .on_pointer_move_local(move |s: &mut S, p: PointerEvent, tx: &mut Tx| {
            let ev = m_ref(s).and_then(|v| v.guard_mut("pointer", |v| v.handle_pointer_move(p.x - pad_x, p.y - pad_y)).flatten());
            if let Some(ev) = ev {
                on_event(s, ev, tx);
            } else {
                tx.live_only();
            }
        })
        .on_hover_change(move |s: &mut S, inside: bool, tx: &mut Tx| {
            if !inside
                && let Some(ev) = m_mut(s).and_then(|v| v.guard_mut("pointer", HtmlViewState::handle_hover_leave).flatten())
            {
                on_event(s, ev, tx);
            } else {
                tx.live_only();
            }
        })
        .pointer_drag(move |s: &mut S, d: &mut Drag, tx: &mut Tx| {
            let mut local = *d;
            local.x -= pad_x;
            local.y -= pad_y;
            let shift = tx.mods().shift;
            if let Some(ev) = m_drag(s).and_then(|v| v.guard_mut("drag", |v| v.handle_drag(&local, shift, false)).flatten()) {
                on_event(s, ev, tx);
            }
        })
        .on_key(move |s: &mut S, k: &KeyEvent, tx: &mut Tx| {
            let Some((used, ev)) = m_key(s).and_then(|v| v.guard_mut("key", |v| v.handle_key(k, tx))) else { return false };
            if let Some(ev) = ev {
                on_event(s, ev, tx);
            }
            used
        });
    // A right-click on the selection (or a link the layer over it missed): the host's menu. Only
    // where the platform has native menus: the web keeps the browser's own.
    if rune::popup_menu_supported() {
        body = body.on_secondary_press_local(move |s: &mut S, p: PointerEvent, tx: &mut Tx| {
            let at = m_menu(s).and_then(|v| v.guard("menu", || v.menu_at(None, p.x - pad_x, p.y - pad_y, (p.window_x, p.window_y))).flatten());
            if let Some(m) = at {
                on_event(s, HtmlViewEvent::Menu(m), tx);
            }
        });
    }

    if let Some(p) = paper {
        body = body.px(pad_x).py(pad_y).fill(mix(p.fill, p.under, p.dim.clamp(0.0, 1.0)));
        if p.radius > 0.0 {
            body = body.radius(p.radius);
        }
        if let Some(b) = p.border {
            body = body.border(1.0, b);
        }
    }

    body
}

/// A piece with what's inside it (a data table's rows, a row's cells, a cell's words), each
/// placed relative to the one it's in.
fn a11y_tree<S: 'static>(tag: &str, nodes: &[A11yNode], children_of: &[Vec<usize>], i: usize, on_event: fn(&mut S, HtmlViewEvent, &mut Tx), access: ViewMut<S>) -> El {
    let n = &nodes[i];
    let origin = n.parent.and_then(|p| nodes.get(p)).map_or([0.0, 0.0], |p| [p.rect[0], p.rect[1]]);
    let e = a11y_node::<S>(tag, i, n, origin, on_event, access.clone());
    let inside = &children_of[i];
    if inside.is_empty() {
        return e;
    }
    e.children(inside.iter().map(|&k| a11y_tree::<S>(tag, nodes, children_of, k, on_event, access.clone())))
}

/// Whether `url` is on the reader's own stand-in host (inbox.invalid, where "Show all N lines"
/// lives): in any scheme, case, with hidden characters or spaces around it, a user name, a port,
/// a trailing dot, or no slash after the host. Never opened, named or spoken as an address,
/// whoever wrote it (a sender can write one too).
pub fn reader_own(url: &str) -> bool {
    let clean: String = url.chars().filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}'..='\u{2064}' | '\u{feff}' | '\u{00ad}') && !c.is_whitespace() && !c.is_control()).collect::<String>().to_ascii_lowercase();
    let Some((_, rest)) = clean.split_once(':') else { return false };
    let rest = rest.trim_start_matches(['/', '\\']);
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = host.split(':').next().unwrap_or("").trim_end_matches('.');
    // And as the opener's own parser reads it (percent-encoded dots, an ideographic full stop,
    // full-width letters all come out as inbox.invalid).
    host == "inbox.invalid" || inbox_html::check_link("", url).is_some_and(|c| c.domain.trim_end_matches('.').eq_ignore_ascii_case("inbox.invalid"))
}

/// One piece of the message for assistive technology: draws nothing. Text is static text
/// (Rune's `text` role, which AccessKit gives macOS as `AXStaticText`); a link takes the keys
/// (Tab reaches the message's links in reading order, with a focus ring at the link) and opens
/// on Return, Space or VoiceOver's press, through the host like a click.
fn a11y_node<S: 'static>(tag: &str, i: usize, n: &A11yNode, origin: [f32; 2], on_event: fn(&mut S, HtmlViewEvent, &mut Tx), access: ViewMut<S>) -> El {
    let [x, y, w, h] = n.rect;
    // Placed in the one it's in (`x`, `y` stay the document's, for a drag from a link); keyed
    // with the message's tag, so two messages' pieces never share a key.
    let [px, py] = origin;
    let e = el().key(format!("{tag}a{i}")).absolute(x - px, y - py).w(w.max(1.0)).h(h.max(1.0)).label(n.text.clone());
    match n.role {
        A11yRole::Text => e.role("text"),
        A11yRole::Heading(l) => e.role("heading").level(u32::from(l)),
        A11yRole::Link => match n.url.clone().filter(|u| u.contains(':')) {
            // The reader's own control in a message ("Show all 40 lines", at an address that can't
            // resolve): a button, its address never published, spoken or copied.
            // Its press and Return go to the app as the address (which takes it as its own), and
            // a drag from it selects, as from any link.
            Some(url) if reader_own(&url) => {
                let (open, enter) = (url.clone(), url.clone());
                let own = |u: &str| Some(HtmlViewEvent::OpenLink(u.to_owned()));
                e.role("button")
                    .focusable(true)
                    .radius(3.0)
                    .cursor(Cursor::Pointer)
                    .pointer_drag(move |s: &mut S, d: &mut Drag, tx: &mut Tx| {
                        let mut local = *d;
                        local.x += x;
                        local.y += y;
                        let shift = tx.mods().shift;
                        if let Some(ev) = access(s).and_then(|v| v.guard_mut("drag", |v| v.handle_drag(&local, shift, true)).flatten()) {
                            on_event(s, ev, tx);
                        }
                    })
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                        if let Some(ev) = own(&open) {
                            on_event(s, ev, tx);
                        }
                    })
                    .on_key(move |s: &mut S, k: &KeyEvent, tx: &mut Tx| {
                        let plain = !(k.mods.cmd || k.mods.ctrl || k.mods.alt || k.mods.shift || k.mods.logo);
                        if matches!(k.key, Key::Enter) && plain {
                            if let Some(ev) = own(&enter) {
                                on_event(s, ev, tx);
                            }
                            return true;
                        }
                        false
                    })
            }
            Some(url) => {
                let (open, enter) = (url.clone(), url.clone());
                let menu = (access.clone(), url.clone(), n.text.clone());
                // Where it really goes, read after its words (the reader's foot line, for VoiceOver).
                let goes = inbox_html::check_link(&n.text, &url).map(|c| if c.mismatch { format!("Goes to {}, not where its words say", c.host) } else { format!("Goes to {}", c.host) });
                // Rune presses an element on Space; Return, as for a link in a browser, here.
                // A press or drag that lands on it with the pointer is the message's as anywhere
                // else (a drag selects, from the link's own place), only the click is the link's.
                let e = match goes {
                    Some(d) => e.description(d),
                    None => e,
                };
                let e = e
                    .href(url)
                    .focusable(true)
                    .radius(3.0)
                    .cursor(Cursor::Pointer)
                    .pointer_drag(move |s: &mut S, d: &mut Drag, tx: &mut Tx| {
                        let mut local = *d;
                        local.x += x;
                        local.y += y;
                        let shift = tx.mods().shift;
                        if let Some(ev) = access(s).and_then(|v| v.guard_mut("drag", |v| v.handle_drag(&local, shift, true)).flatten()) {
                            on_event(s, ev, tx);
                        }
                    })
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                        if let Some(ev) = open_link(&open) {
                            on_event(s, ev, tx);
                        }
                    })
                    .on_key(move |s: &mut S, k: &KeyEvent, tx: &mut Tx| {
                        let plain = !(k.mods.cmd || k.mods.ctrl || k.mods.alt || k.mods.shift || k.mods.logo);
                        if matches!(k.key, Key::Enter) && plain {
                            if let Some(ev) = open_link(&enter) {
                                on_event(s, ev, tx);
                            }
                            return true;
                        }
                        false
                    });
                // Right-click, or the Menu key and Shift+F10 with the keys on it: its menu (where
                // the platform has native menus; the web keeps the browser's own).
                if !rune::popup_menu_supported() {
                    return e;
                }
                e.on_secondary_press(move |s: &mut S, p: rune::PointerPress, tx: &mut Tx| {
                    let (access, url, words) = &menu;
                    let link = Some((url.clone(), words.clone()));
                    let at = access(s).and_then(|v| v.guard("menu", || v.menu_at(link, x, y, (p.x, p.y))).flatten());
                    if let Some(m) = at {
                        on_event(s, HtmlViewEvent::Menu(m), tx);
                    }
                })
            }
            None => e.role("link"),
        },
        A11yRole::Image => e.role("image"),
        A11yRole::ListItem => e.role("listitem"),
        A11yRole::Table { .. } => e.role("table"),
        A11yRole::Row => e.role("row"),
        A11yRole::Cell { header: true } => e.role("columnheader"),
        A11yRole::Cell { header: false } => e.role("cell"),
    }
}

/// With `INBOX_HTML_TIMING` set, how long interface-thread work took.
/// The destination of the innermost link piece whose rectangle holds (x, y), in the document's points.
fn link_at(nodes: &[A11yNode], x: f32, y: f32) -> Option<String> {
    nodes.iter().rev().find(|n| n.url.is_some() && x >= n.rect[0] && x < n.rect[0] + n.rect[2] && y >= n.rect[1] && y < n.rect[1] + n.rect[3]).and_then(|n| n.url.clone())
}

fn timing(what: &str, t0: rune::time::Instant) {
    if std::env::var_os("INBOX_HTML_TIMING").is_some() {
        eprintln!("inbox-html-rune: {what} {:.2} ms", t0.elapsed().as_secs_f64() * 1000.0);
    }
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    Color { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: a.a + (b.a - a.a) * t }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod hardening_tests {
    use super::*;
    use inbox_html::{HtmlEngine, PrepareOptions};

    #[test]
    fn huge_document_height_tile_count_is_bounded() {
        let engine = HtmlEngine::new();
        let html = br#"<div style="height:100000000px">tall</div>"#;
        let doc = engine.prepare(html, &[], &PrepareOptions::default()).unwrap();
        let view = HtmlViewState::new(doc);
        let tiles = view.tile_count();
        eprintln!("inbox-html-rune huge height: height_pt={}, tile_count={tiles}", view.height_pt());
        assert!(tiles <= 10_000, "tile_count blew up to {tiles} (height_pt={})", view.height_pt());
    }
}
