//! Pictures of files and inline parts, kept at the size they're drawn and not at the camera's.
//!
//! Rune decodes a photo whole and keeps every pixel of it with its smaller copies: 64 MB for
//! 12 megapixels, for a tile of 112 points. Here a photo is decoded on a thread of its own, halved
//! until one more halving would be smaller than it's drawn, and only that reaches Rune. Rune draws
//! the smallest of its halvings that covers the place, and `halve` makes the same ones, so what's
//! on screen is what it was. Callers get the photo's own size in pixels, whatever is kept.
//!
//! Few are decoded at once (each needs its full size for a moment), what was asked for last goes
//! first, and what nobody asks for anymore is dropped before it's begun. Past `KEPT`, the ones
//! that left the screen longest ago go; one on screen never does. What's on screen is known by who
//! is asked for as a frame is drawn, so nothing goes while none is (a hidden window).

use std::collections::HashMap;
use std::path::PathBuf;

use desk::Desk;

/// What pictures may hold together, in bytes, before those off screen are let go.
#[cfg(not(target_arch = "wasm32"))]
const KEPT: usize = 64 << 20;
/// In a browser: how many (each costs one). An address there may answer only once, so a picture
/// isn't let go for its size.
#[cfg(target_arch = "wasm32")]
const KEPT: usize = 48;
/// What is on the page may take more than `KEPT`, and a mail can have hundreds of large pictures. Past
/// this many bytes every other one is a still that fits into `SOFT` pixels a side (1.4 MB at most), until
/// there is room again.
const PAGE: usize = 512 << 20;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const SOFT: u32 = 512;
/// A picture landing draws the pictures on screen again, and each is asked for again. One not
/// asked for in this many such frames isn't on screen (one frame can see more than one land).
const AWAY: usize = 4;
/// A drawn size is rounded in points and again in pixels: room for both.
const ROUNDING: f32 = 3.0;

/// Which picture: a file on this computer, or a part held in memory under a key of its own.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Name {
    File(PathBuf),
    Inline(String),
}

/// A decoded picture, or that there's none to be had (`image` None).
struct Shown {
    image: Option<rune::Image>,
    /// The picture's own size, upright, in pixels.
    natural: [u32; 2],
    /// The size it's kept at.
    kept: [u32; 2],
    cost: usize,
    /// Kept smaller than it's drawn, as the page has too many (`PAGE`).
    soft: bool,
}

impl Shown {
    fn nothing() -> Shown {
        Shown { image: None, natural: [0, 0], kept: [0, 0], cost: 0, soft: false }
    }
    /// Whether it's kept large enough to cover `room`.
    fn covers(&self, room: [u32; 2]) -> bool {
        let need = if self.image.is_some() { drawn(self.natural, room) } else { [0, 0] };
        self.kept[0] >= need[0] && self.kept[1] >= need[1]
    }
}

#[derive(Default)]
struct Entry {
    shown: Option<Shown>,
    /// Being decoded, by the job's ID (a larger copy, when `shown` has a smaller one).
    asked: Option<u64>,
    /// `Pictures::turn` when it was last asked for.
    seen: usize,
}

/// One picture to decode.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct Job {
    name: Name,
    /// An inline part's bytes; a file's are read when its turn comes.
    bytes: Option<Vec<u8>>,
    /// What it has to cover, in the screen's pixels.
    room: [u32; 2],
    seen: usize,
    id: u64,
}

#[derive(Default)]
pub struct Pictures {
    desk: Option<Desk>,
    entries: HashMap<Name, Entry>,
    /// Screen pixels to a point.
    scale: f32,
    /// Moves when a picture lands, the scale changes or a page is left.
    rev: usize,
    /// Counts the frames that saw a picture land: how long ago one was asked for goes by these.
    turn: usize,
    /// A frame was drawn since `turn` last moved.
    drew: bool,
    /// What is kept in all, in bytes, as last counted.
    held: usize,
    /// A page was left with more kept than `KEPT`, and what it had goes: true once the frame without
    /// it was drawn.
    left: Option<bool>,
    told: usize,
    serial: u64,
}

impl Pictures {
    /// Where pictures decode; `wake` asks for the frame that draws one.
    pub fn set_images(&mut self, images: rune::ImageCache, wake: rune::Waker) {
        self.desk = Some(Desk::new(images, wake));
    }

    /// A frame begins, at this many screen pixels to a point.
    pub fn set_scale(&mut self, scale: f32) {
        self.drew = true;
        if self.left == Some(false) {
            self.left = Some(true);
            // `landed` comes after this frame, and lets go of what it didn't ask for.
            if let Some(desk) = self.desk.as_ref() {
                desk.wake();
            }
        }
        if self.scale != scale {
            self.scale = scale;
            // The frame that found this out draws it: `landed` needn't ask for another.
            self.rev += 1;
            self.told += 1;
        }
    }

    /// Another page is shown from the next frame on. Pictures of the last one would stay until enough
    /// others land, however long that takes: past `KEPT` they go once that frame is drawn.
    pub fn leave_page(&mut self) {
        if self.cost() > KEPT {
            self.left = Some(false);
            self.turn += AWAY;
            // Everything still shown is asked for again.
            self.rev += 1;
        }
    }

    /// Moves when a picture lands, so what's drawn from them is drawn again.
    pub fn revision(&mut self) -> usize {
        self.settle();
        self.rev
    }

    /// Whether one landed since this was last asked. (Asked between frames, never in one.)
    pub fn landed(&mut self) -> bool {
        self.settle();
        if self.left == Some(true) {
            self.left = None;
            self.clear_away();
            self.count();
            // Room again for what is soft on this page: another frame asks for it.
            self.rev += usize::from(self.held <= PAGE / 2 && self.entries.values().any(|e| e.shown.as_ref().is_some_and(|s| s.soft)));
        }
        std::mem::replace(&mut self.told, self.rev) != self.rev
    }

    /// The picture `name`, large enough to fill `room` (points; 0 for a side that follows from
    /// the other), and its own size in pixels. None until it's decoded, or when it can't be. One
    /// that's kept too small for `room` is shown until the larger copy is here.
    pub fn ask(&mut self, name: Name, bytes: Option<&[u8]>, room: [f32; 2]) -> Option<(rune::Pixels, [f32; 2])> {
        let (scale, turn) = (self.scale.max(1.0), self.turn);
        self.drew = true;
        let room = room.map(|points| (points * scale).ceil().max(0.0) as u32);
        let desk = self.desk.as_mut()?;
        let entry = self.entries.entry(name.clone()).or_default();
        entry.seen = turn;
        // (A soft one is asked for again only once there is room, and then whatever its size: it may be the
        // first picture of an animation.)
        if !entry.shown.as_ref().is_some_and(|s| if s.soft { self.held > PAGE / 2 } else { s.covers(room) }) {
            match entry.asked {
                Some(id) => desk.touch(id, room, turn),
                None => {
                    self.serial += 1;
                    entry.asked = Some(self.serial);
                    desk.push(Job { name, bytes: bytes.map(<[u8]>::to_vec), room, seen: turn, id: self.serial });
                }
            }
        }
        let shown = entry.shown.as_ref()?;
        let image = shown.image.as_ref()?;
        Some((image.pixels().clone(), shown.natural.map(|n| n as f32)))
    }

    /// Takes in what was decoded, then drops what left the screen.
    fn settle(&mut self) {
        let Some(desk) = self.desk.as_mut() else { return };
        let done = desk.done();
        if done.is_empty() {
            return;
        }
        self.rev += 1;
        self.turn += usize::from(std::mem::take(&mut self.drew));
        for (name, id, new) in done {
            let Some(entry) = self.entries.get_mut(&name).filter(|e| e.asked == Some(id)) else { continue };
            entry.asked = None;
            if new.image.is_none()
                && let Some(old) = entry.shown.as_mut()
            {
                // The larger copy can't be had (its file is gone): the one here stays, and isn't
                // asked for again.
                (old.kept, old.soft) = (old.natural, false);
            } else if new.soft
                && let Some(old) = entry.shown.as_mut().filter(|old| old.kept[0] >= new.kept[0])
            {
                // No room for a larger copy: the one here is no worse, and stays until there is.
                old.soft = true;
            } else {
                entry.shown = Some(new);
            }
        }
        // (Just after a page was left, what's on the next one is yet to be asked for.)
        if self.left.is_none() {
            self.clear_away();
        }
        self.count();
    }

    /// Drops what waits and what's kept past the limit, of what is off screen.
    fn clear_away(&mut self) {
        let Some(desk) = self.desk.as_mut() else { return };
        for (name, id) in desk.drop_away(self.turn) {
            if let Some(entry) = self.entries.get_mut(&name).filter(|e| e.asked == Some(id)) {
                entry.asked = None;
            }
        }
        self.entries.retain(|_, e| e.asked.is_some() || e.shown.is_some());
        self.let_go();
    }

    fn count(&mut self) {
        self.held = self.cost();
        if let Some(desk) = self.desk.as_ref() {
            desk.hold(self.held);
        }
    }

    fn cost(&self) -> usize {
        self.entries.values().filter_map(|e| e.shown.as_ref()).map(|s| s.cost).sum()
    }

    fn let_go(&mut self) {
        let mut over = self.cost().saturating_sub(KEPT);
        if over == 0 {
            return;
        }
        let turn = self.turn;
        let mut gone: Vec<(usize, Name, usize)> = self
            .entries
            .iter()
            .filter(|(_, e)| e.asked.is_none() && away(e.seen, turn))
            .map(|(name, e)| (e.seen, name.clone(), e.shown.as_ref().map_or(0, |s| s.cost)))
            .collect();
        gone.sort_by_key(|(seen, ..)| *seen);
        for (_, name, cost) in gone {
            if over == 0 {
                break;
            }
            over = over.saturating_sub(cost);
            self.entries.remove(&name);
        }
    }
}

fn away(seen: usize, turn: usize) -> bool {
    seen + AWAY <= turn
}

/// The pixels a picture of `natural` size takes to cover `room`: never more than it has.
fn drawn(natural: [u32; 2], room: [u32; 2]) -> [u32; 2] {
    let by = (room[0] as f32 / natural[0] as f32).max(room[1] as f32 / natural[1] as f32);
    natural.map(|n| ((n as f32 * by).ceil() + ROUNDING).min(n as f32) as u32)
}

/// Whether these bytes are a photo, going by how they start and not by what the sender called them: PNG, JPEG,
/// GIF, WebP or BMP. Nothing else of a sender's goes to Rune.
pub fn is_photo(bytes: &[u8]) -> bool {
    // (A WebP says its size more than once: always the same one.)
    let riff = |b: &[u8]| b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") && inbox_html::image_size(b).is_some();
    [&b"\x89PNG\r\n\x1a\n"[..], b"\xff\xd8\xff", b"GIF87a", b"GIF89a", b"BM"].iter().any(|start| bytes.starts_with(start)) || riff(bytes)
}

/// Whether Rune may read this whole file by itself: a photo, whose colour profile stays within our limits.
pub fn rune_may_read(bytes: &[u8]) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    let profile = {
        let mut limits = shrink::limits();
        limits.max_alloc = Some(16 * 1024 * 1024);
        shrink::profile_fits(bytes, limits)
    };
    #[cfg(target_arch = "wasm32")]
    let profile = true;
    is_photo(bytes) && profile
}

/// In a browser its own codecs decode, and Rune keeps what they give.
#[cfg(target_arch = "wasm32")]
mod desk {
    use super::{Job, Name, Shown};

    pub struct Desk {
        images: rune::ImageCache,
        loading: Vec<(Name, u64, rune::Image)>,
    }

    impl Desk {
        /// (The cache wakes the page itself once a picture is ready.)
        pub fn new(images: rune::ImageCache, _wake: rune::Waker) -> Desk {
            Desk { images, loading: Vec::new() }
        }
        pub fn push(&mut self, job: Job) {
            let image = match &job.name {
                Name::File(path) => self.images.file(path, crate::mail::files::PHOTO_PT, 2.0),
                Name::Inline(_) => self.images.load(job.bytes.unwrap_or_default()),
            };
            self.loading.push((job.name, job.id, image));
        }
        pub fn touch(&mut self, _id: u64, _room: [u32; 2], _seen: usize) {}
        pub fn wake(&self) {}
        pub fn hold(&self, _bytes: usize) {}
        pub fn drop_away(&mut self, _turn: usize) -> Vec<(Name, u64)> {
            Vec::new()
        }
        pub fn done(&mut self) -> Vec<(Name, u64, Shown)> {
            let (ready, loading) = std::mem::take(&mut self.loading).into_iter().partition(|(_, _, i): &(Name, u64, rune::Image)| i.is_ready());
            self.loading = loading;
            let ready: Vec<(Name, u64, rune::Image)> = ready;
            ready
                .into_iter()
                .map(|(name, id, image)| {
                    let shown = match image.size() {
                        Some(size) => Shown { image: Some(image), natural: size, kept: size, cost: 1, soft: false },
                        None => Shown { cost: 1, ..Shown::nothing() },
                    };
                    (name, id, shown)
                })
                .collect()
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod desk {
    use std::cmp::Reverse;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use super::shrink::{self, Shrunk, levels};
    use super::{Job, Name, PAGE, Shown, away};

    /// How many decode at once: each holds its photo whole meanwhile.
    const AT_ONCE: usize = 2;
    /// What any picture is counted as beside its pixels, so failed and tiny ones go in time too.
    const LEAST: usize = 4096;

    /// The pictures waiting to be decoded, and the threads that do it while there are any.
    pub struct Desk(Arc<Shared>);

    struct Shared {
        images: rune::ImageCache,
        wake: rune::Waker,
        threads: usize,
        state: Mutex<State>,
    }

    #[derive(Default)]
    struct State {
        waiting: Vec<Job>,
        working: usize,
        done: Vec<(Name, u64, Shown)>,
        /// What the window keeps, and what is `done`.
        held: usize,
    }

    impl State {
        /// What was asked for last goes first; of those, in the order they're on the page.
        fn next(&mut self) -> Option<Job> {
            let at = (0..self.waiting.len()).max_by_key(|&n| (self.waiting[n].seen, Reverse(self.waiting[n].id)))?;
            Some(self.waiting.swap_remove(at))
        }
    }

    impl Desk {
        pub fn new(images: rune::ImageCache, wake: rune::Waker) -> Desk {
            Desk::with_threads(images, wake, AT_ONCE)
        }
        fn with_threads(images: rune::ImageCache, wake: rune::Waker, threads: usize) -> Desk {
            Desk(Arc::new(Shared { images, wake, threads, state: Mutex::default() }))
        }
        /// One that decodes only when told to (`work`).
        #[cfg(test)]
        pub fn by_hand() -> Desk {
            Desk::with_threads(rune::ImageCache::new(Arc::new(|| {})), Arc::new(|| {}), 0)
        }
        /// Decodes one picture here; false when none waits.
        #[cfg(test)]
        pub fn work(&self) -> bool {
            self.0.work()
        }
        #[cfg(test)]
        pub fn held(&self) -> usize {
            self.0.state().held
        }
        #[cfg(test)]
        pub fn waiting(&self) -> Vec<Name> {
            self.0.state().waiting.iter().map(|j| j.name.clone()).collect()
        }

        pub fn push(&mut self, job: Job) {
            let mut state = self.0.state();
            state.waiting.push(job);
            if state.working >= self.0.threads {
                return;
            }
            state.working += 1;
            drop(state);
            let shared = self.0.clone();
            let started = std::thread::Builder::new().name("inbox-pictures".into()).spawn(move || while shared.work() {});
            if started.is_err() {
                self.0.state().working -= 1;
            }
        }
        pub fn hold(&self, bytes: usize) {
            let mut state = self.0.state();
            state.held = bytes + state.done.iter().map(|(_, _, shown)| shown.cost).sum::<usize>();
        }
        /// Asks for the window's attention, as a picture that lands does.
        pub fn wake(&self) {
            (self.0.wake)();
        }
        /// The one waiting as `id` was asked for again, maybe larger. (One being decoded is asked
        /// for again once it lands too small.)
        pub fn touch(&mut self, id: u64, room: [u32; 2], seen: usize) {
            if let Some(job) = self.0.state().waiting.iter_mut().find(|j| j.id == id) {
                job.seen = seen;
                job.room = [job.room[0].max(room[0]), job.room[1].max(room[1])];
            }
        }
        /// Drops those that left the screen before their turn came.
        pub fn drop_away(&mut self, turn: usize) -> Vec<(Name, u64)> {
            let mut gone = Vec::new();
            self.0.state().waiting.retain(|j| {
                let off = away(j.seen, turn);
                if off {
                    gone.push((j.name.clone(), j.id));
                }
                !off
            });
            gone
        }
        pub fn done(&mut self) -> Vec<(Name, u64, Shown)> {
            std::mem::take(&mut self.0.state().done)
        }
    }

    impl Shared {
        fn state(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Decodes the next one; false when none waits, and the thread is done.
        fn work(&self) -> bool {
            let next = {
                let mut state = self.state();
                let next = state.next();
                if next.is_none() {
                    state.working = state.working.saturating_sub(1);
                }
                next
            };
            let Some(job) = next else { return false };
            let (name, id) = (job.name.clone(), job.id);
            // A file a sender made can trip a codec: that picture fails, the app goes on.
            let mut shown = crate::mail::shield::quietly("pictures", || self.decode(job)).unwrap_or_else(Shown::nothing);
            shown.cost += LEAST;
            let mut state = self.state();
            state.held += shown.cost;
            state.done.push((name, id, shown));
            drop(state);
            (self.wake)();
            true
        }

        fn decode(&self, job: Job) -> Shown {
            let bytes = match (job.bytes, &job.name) {
                (Some(bytes), _) => bytes,
                (None, Name::File(path)) => match read(path) {
                    Some(bytes) => bytes,
                    None => return Shown::nothing(),
                },
                (None, Name::Inline(_)) => return Shown::nothing(),
            };
            // (Two at once can each find the last room there is: past it by one picture.)
            let soft = self.state().held > PAGE;
            match shrink::shrink(&bytes, job.room, soft) {
                Shrunk::Small { natural, size: [w, h], rgba } => {
                    drop(bytes);
                    let image = self.images.rgba(w, h, rgba);
                    let Ok(kept) = image.wait() else { return Shown::nothing() };
                    Shown { image: Some(image), natural, kept, cost: levels(kept), soft }
                }
                // An animation: decoded by Rune, and kept whole as ever.
                Shrunk::Whole => {
                    let bytes: Arc<[u8]> = bytes.into();
                    let image = self.images.load(bytes.clone());
                    // (Counted while Rune decodes. It keeps every frame at the size of the whole picture.)
                    let frames = shrink::frames(&bytes);
                    let Ok(size) = image.wait() else { return Shown::nothing() };
                    let cost = levels(size).saturating_mul(frames);
                    Shown { image: Some(image), natural: size, kept: size, cost, soft: false }
                }
                Shrunk::Broken => Shown::nothing(),
            }
        }
    }

    /// A file, unless it's larger than is shown (one being written to may have grown).
    fn read(path: &std::path::Path) -> Option<Vec<u8>> {
        use std::io::Read;
        let (most, mut bytes) = (crate::mail::files::THUMB_MAX, Vec::new());
        std::fs::File::open(path).ok()?.take(most + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= most).then_some(bytes)
    }

}

/// Decoding and halving, as Rune does both (`rune::image`): the same limits, the same turning
/// upright, the same halvings to the byte.
#[cfg(not(target_arch = "wasm32"))]
mod shrink {
    use std::io::Cursor;
    use std::sync::LazyLock;

    use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader};

    use super::{SOFT, drawn};

    pub enum Shrunk {
        /// Straight-alpha RGBA at `size`, of a picture of `natural` size.
        Small { natural: [u32; 2], size: [u32; 2], rgba: Vec<u8> },
        /// Not for here: an animation, for Rune to play.
        Whole,
        Broken,
    }

    /// `soft`: no larger than `SOFT` a side, and an animation as its first picture.
    pub fn shrink(bytes: &[u8], room: [u32; 2], soft: bool) -> Shrunk {
        // (Only photos, by their first bytes.)
        if !super::is_photo(bytes) {
            return Shrunk::Broken;
        }
        let format = image::guess_format(bytes);
        let still = soft || match format {
            Ok(ImageFormat::Jpeg | ImageFormat::Bmp) => true,
            Ok(ImageFormat::Png) => !png_moves(bytes, limits()),
            Ok(ImageFormat::WebP) => !image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).is_ok_and(|d| d.has_animation()),
            _ => false,
        };
        if !still {
            return Shrunk::Whole;
        }
        let Ok(picture) = upright(bytes) else { return Shrunk::Broken };
        let natural = [picture.width(), picture.height()];
        if natural.contains(&0) {
            return Shrunk::Broken;
        }
        let mut times = halvings(natural, room);
        while soft && natural.iter().any(|n| n >> times > SOFT) {
            times += 1;
        }
        // A photo is halved from its three channels: a fourth would cost another copy of it.
        let (mut pixels, mut channels) = match picture {
            DynamicImage::ImageRgb8(rgb) if times > 0 => (rgb.into_raw(), 3),
            other => (other.into_rgba8().into_raw(), 4),
        };
        let mut size = natural;
        for n in 0..times {
            pixels = if channels == 3 { halve::<3>(&pixels, size, true) } else { halve::<4>(&pixels, size, n == 0) };
            channels = 4;
            size = half(size);
        }
        if times > 0 {
            straighten(&mut pixels);
        }
        Shrunk::Small { natural, size, rgba: pixels }
    }

    /// What a picture may be, and take.
    pub fn limits() -> image::Limits {
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(256 * 1024 * 1024);
        limits
    }

    /// The bytes Rune holds for a picture: its pixels and its halvings.
    pub fn levels([w, h]: [u32; 2]) -> usize {
        w as usize * h as usize * 16 / 3
    }

    /// The most frames of this size that Rune keeps of an animation. None: it keeps one whatever there is, or
    /// refuses the size, before it reads any.
    pub fn most([w, h]: [u32; 2]) -> Option<usize> {
        let right = (1..=8192).contains(&w) && (1..=8192).contains(&h);
        right.then(|| (256 << 20) / levels([w, h])).filter(|most| *most > 1)
    }

    /// How many frames Rune keeps of a picture: all of them, or only the first when they are past its limit
    /// for an animation together. Read with the decoder that it uses, one at a time and no further than that.
    pub fn frames(bytes: &[u8]) -> usize {
        // Rune sets none. All it can keep fits (up to 25 megapixels, four times over); only a single frame
        // of hundreds isn't asked for a second time.
        let mut limits = image::Limits::no_limits();
        limits.max_alloc = Some(1 << 30);
        let read = || -> image::ImageResult<_> {
            let bytes = Cursor::new(bytes);
            Ok(match image::guess_format(bytes.get_ref())? {
                ImageFormat::Gif => {
                    let mut gif = image::codecs::gif::GifDecoder::new(bytes)?;
                    gif.set_limits(limits)?;
                    (gif.dimensions(), gif.into_frames())
                }
                ImageFormat::WebP => {
                    let webp = image::codecs::webp::WebPDecoder::new(bytes)?;
                    (webp.dimensions(), webp.into_frames())
                }
                _ => {
                    let png = image::codecs::png::PngDecoder::with_limits(bytes, limits)?;
                    (png.dimensions(), png.apng()?.into_frames())
                }
            })
        };
        let Ok(((w, h), frames)) = read() else { return 1 };
        let Some(most) = most([w, h]) else { return 1 };
        let found = frames.take(most + 1).take_while(Result::is_ok).count();
        if found > most { 1 } else { found.max(1) }
    }

    /// Whether a PNG is an animation, for Rune to play. Its colour profile is unpacked as it is opened, and
    /// a few hundred KB can become gigabytes. Rune opens it without a limit: one whose profile is past
    /// ours is shown as a still.
    pub fn png_moves(bytes: &[u8], limits: image::Limits) -> bool {
        let Ok(mut png) = image::codecs::png::PngDecoder::with_limits(Cursor::new(bytes), limits) else { return false };
        !cut(bytes, &mut png) && png.is_apng().unwrap_or(false)
    }

    /// Whether it has a colour profile that is past the limit it was opened with.
    fn cut(bytes: &[u8], png: &mut image::codecs::png::PngDecoder<Cursor<&[u8]>>) -> bool {
        bytes.windows(4).any(|w| w == b"iCCP") && !matches!(png.icc_profile(), Ok(Some(_)))
    }

    /// Whether a picture's colour profile unpacks within the limit (only a PNG's is packed).
    pub fn profile_fits(bytes: &[u8], limits: image::Limits) -> bool {
        if !matches!(image::guess_format(bytes), Ok(ImageFormat::Png)) {
            return true;
        }
        image::codecs::png::PngDecoder::with_limits(Cursor::new(bytes), limits).is_ok_and(|mut png| !cut(bytes, &mut png))
    }

    /// A still picture as it's meant to be seen.
    fn upright(bytes: &[u8]) -> image::ImageResult<DynamicImage> {
        let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        let mut limits = limits();
        reader.limits(limits.clone());
        let mut decoder = reader.into_decoder()?;
        limits.reserve(decoder.total_bytes())?;
        decoder.set_limits(limits)?;
        let turn = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut picture = DynamicImage::from_decoder(decoder)?;
        picture.apply_orientation(turn);
        Ok(picture)
    }

    fn half(size: [u32; 2]) -> [u32; 2] {
        size.map(|n| (n / 2).max(1))
    }

    /// How often a picture can be halved and still cover `room`.
    pub fn halvings(natural: [u32; 2], room: [u32; 2]) -> usize {
        let need = drawn(natural, room);
        let (mut size, mut times) = (natural, 0);
        loop {
            let next = half(size);
            if next == size || next[0] < need[0] || next[1] < need[1] {
                return times;
            }
            (size, times) = (next, times + 1);
        }
    }

    fn add(sum: &mut [f32; 4], pixel: [f32; 4], part: f32) {
        for (sum, light) in sum.iter_mut().zip(pixel) {
            *sum += light * part;
        }
    }

    /// `pixels` (`N` channels) at half `size`, averaged in linear light by area, as RGBA with
    /// colour times alpha. `straight`: the source's colour isn't times its alpha yet.
    pub fn halve<const N: usize>(pixels: &[u8], [w, h]: [u32; 2], straight: bool) -> Vec<u8> {
        let light = &*LIGHT;
        let read = |at: usize| -> [f32; 4] {
            let p = &pixels[at * N..at * N + N];
            let a = if N == 4 { f32::from(p[3]) / 255.0 } else { 1.0 };
            let by = if straight { a } else { 1.0 };
            [light.of[usize::from(p[0])] * by, light.of[usize::from(p[1])] * by, light.of[usize::from(p[2])] * by, a]
        };
        let [nw, nh] = half([w, h]);
        let mut out = Vec::with_capacity(nw as usize * nh as usize * 4);
        let mut write = |sum: [f32; 4], area: f32| {
            let [r, g, b, a] = sum.map(|v| v / area);
            let a = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
            out.extend_from_slice(&[light.byte(r, a), light.byte(g, a), light.byte(b, a), a]);
        };
        if w % 2 == 0 && h % 2 == 0 {
            let w = w as usize;
            for y in 0..nh as usize {
                for x in 0..nw as usize {
                    let at = 2 * y * w + 2 * x;
                    let mut sum = [0.0; 4];
                    for p in [at, at + 1, at + w, at + w + 1].map(&read) {
                        add(&mut sum, p, 1.0);
                    }
                    write(sum, 4.0);
                }
            }
            return out;
        }
        // An odd side: each new pixel covers a little more than two, the last row and column too.
        for y in 0..nh {
            let (y0, y1) = (y as f32 * h as f32 / nh as f32, (y + 1) as f32 * h as f32 / nh as f32);
            for x in 0..nw {
                let (x0, x1) = (x as f32 * w as f32 / nw as f32, (x + 1) as f32 * w as f32 / nw as f32);
                let mut sum = [0.0; 4];
                for sy in y0.floor() as u32..(y1.ceil() as u32).min(h) {
                    for sx in x0.floor() as u32..(x1.ceil() as u32).min(w) {
                        let part = ((sx + 1) as f32).min(x1) - (sx as f32).max(x0);
                        let part = part * (((sy + 1) as f32).min(y1) - (sy as f32).max(y0));
                        let p = read(sy as usize * w as usize + sx as usize);
                        add(&mut sum, p, part);
                    }
                }
                write(sum, (x1 - x0) * (y1 - y0));
            }
        }
        out
    }

    /// Colour times alpha back to plain colour, as `ImageCache::rgba` takes it. Rune multiplies
    /// again and gets the same bytes (the tests go through every one).
    pub fn straighten(pixels: &mut [u8]) {
        let light = &*LIGHT;
        for p in pixels.chunks_exact_mut(4) {
            if p[3] == 0 || p[3] == 255 {
                continue;
            }
            let a = f32::from(p[3]) / 255.0;
            for c in &mut p[..3] {
                *c = light.byte(light.of[usize::from(*c)] / a, 255);
            }
        }
    }

    const STEPS: usize = 4096;

    /// The sRGB curve both ways, without a power for each pixel.
    pub struct Light {
        /// The linear light of each byte.
        pub of: [f32; 256],
        /// The light from which a byte rounds up to the next one.
        up: [f32; 256],
        /// The byte at the low edge of each step of light; `up` settles the rest.
        coarse: [u8; STEPS + 1],
    }

    pub static LIGHT: LazyLock<Light> = LazyLock::new(|| {
        let mut up: [f32; 256] = std::array::from_fn(|n| rune::color::srgb_decode((n as f32 + 0.5) / 255.0));
        up[255] = f32::INFINITY;
        Light {
            of: std::array::from_fn(|n| rune::color::srgb_decode(n as f32 / 255.0)),
            coarse: std::array::from_fn(|n| up.partition_point(|&t| t <= n as f32 / STEPS as f32) as u8),
            up,
        }
    });

    impl Light {
        /// The byte for light `v`, at most what alpha `a` lets through.
        pub fn byte(&self, v: f32, a: u8) -> u8 {
            let v = v.clamp(0.0, f32::from(a) / 255.0);
            let n = self.coarse[(v * STEPS as f32) as usize];
            n + u8::from(v >= self.up[usize::from(n)])
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::io::Cursor;

    use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};

    use super::shrink::{LIGHT, Shrunk, frames, halve, halvings, limits, most, png_moves, shrink, straighten};
    use super::*;

    fn encoded(picture: DynamicImage, as_a: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        picture.write_to(&mut out, as_a).unwrap();
        out.into_inner()
    }

    fn photo(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| Rgb([(x * 7 + y) as u8, (y * 5) as u8, (x ^ y) as u8])))
    }

    /// A page's pictures, decoded only when `work` says so.
    fn by_hand() -> Pictures {
        Pictures { desk: Some(Desk::by_hand()), scale: 1.0, ..Pictures::default() }
    }

    fn inline(p: &mut Pictures, n: usize, bytes: &[u8], room: [f32; 2]) -> Option<([u32; 2], [f32; 2])> {
        let (px, natural) = p.ask(Name::Inline(n.to_string()), Some(bytes), room)?;
        Some((size(&px), natural))
    }

    /// Rune says that a picture is ready just before it gives the pixels their size.
    fn size(px: &rune::Pixels) -> [u32; 2] {
        let since = std::time::Instant::now();
        loop {
            let (w, h) = px.size();
            if (w, h) != (0, 0) || since.elapsed().as_secs() > 20 {
                return [w, h];
            }
            std::thread::yield_now();
        }
    }

    fn work(p: &Pictures) -> bool {
        p.desk.as_ref().unwrap().work()
    }

    /// Rune's pick (`ImageAtlas::place_at`): its smallest halving that covers what's drawn.
    fn runes_pick(natural: [u32; 2], drawn: [f32; 2]) -> [u32; 2] {
        let mut size = natural;
        loop {
            let next = size.map(|n| (n / 2).max(1));
            if next == size || (0..2).any(|c| (next[c] as f32) < drawn[c].clamp(1.0, natural[c] as f32)) {
                return size;
            }
            size = next;
        }
    }

    #[test]
    fn a_large_photo_is_kept_as_it_is_drawn_and_says_its_own_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("part.bin");
        std::fs::write(&path, encoded(photo(1600, 1200), ImageFormat::Jpeg)).unwrap();
        // As before: Rune is asked for 120 points, and keeps all of it.
        let whole = rune::ImageCache::new(std::sync::Arc::new(|| {})).file(&path, 120.0, 2.0);
        assert_eq!(whole.wait().unwrap(), [1600, 1200]);

        let mut p = by_hand();
        assert!(p.ask(Name::File(path.clone()), None, [112.0, 84.0]).is_none(), "nothing until it's decoded");
        assert!(work(&p) && p.landed() && !p.landed());
        let (px, natural) = p.ask(Name::File(path), None, [112.0, 84.0]).unwrap();
        assert_eq!(size(&px), [200, 150]);
        assert_eq!(natural, [1600.0, 1200.0]);
        assert!(p.cost() < 200 * 150 * 6 + 8192, "{} bytes", p.cost());
    }

    #[test]
    fn rune_draws_the_same_halving_from_what_is_kept() {
        for natural in [[4000u32, 3000], [3000, 4000], [4031, 3023], [8192, 300], [90, 8000], [113, 85], [64, 64], [7, 1], [1, 1]] {
            for points in [[28.0f32, 28.0], [72.0, 72.0], [112.0, 84.0], [221.0, 166.0], [338.0, 253.0], [640.0, 460.0]] {
                for scale in [1.0f32, 1.25, 1.5, 2.0, 3.0] {
                    let [w, h] = natural.map(|n| n as f32);
                    let by = (points[0] / w).max(points[1] / h);
                    let drawn = [(w * by).round() * scale, (h * by).round() * scale];
                    let room = points.map(|n| (n * scale).ceil() as u32);
                    let kept = (0..halvings(natural, room)).fold(natural, |s, _| s.map(|n| (n / 2).max(1)));
                    assert_eq!(runes_pick(kept, drawn), runes_pick(natural, drawn), "{natural:?} in {points:?} at {scale}");
                }
            }
        }
    }

    #[test]
    fn halving_gives_runes_own_numbers() {
        // The cases Rune's tests hold its halvings to (`mips_filter_linear_premultiplied…`).
        let d = halve::<4>(&[255, 0, 0, 255, 0, 255, 0, 0, 255, 0, 0, 255], [3, 1], true);
        assert_eq!((d[1], d[3]), (0, 170), "a see-through green leaves no fringe");
        assert!(d[0].abs_diff(213) <= 1);
        assert_eq!(halve::<4>(&[0, 0, 0, 255, 255, 255, 255, 255], [2, 1], true), [188, 188, 188, 255]);
        assert_eq!(halve::<4>(&[255, 255, 255, 1, 0, 0, 0, 0, 0, 0, 0, 0], [3, 1], true), [0, 0, 0, 0]);
        // Three channels are four with nothing see-through.
        for (w, h) in [(8, 6), (9, 5), (1, 7)] {
            let three = photo(w, h);
            let four = three.to_rgba8().into_raw();
            assert_eq!(halve::<3>(&three.to_rgb8().into_raw(), [w, h], true), halve::<4>(&four, [w, h], true));
        }
    }

    #[test]
    fn see_through_colour_comes_back_to_the_byte() {
        for a in 1..=254u8 {
            for c in 0..=LIGHT.byte(1.0, a) {
                let mut p = [c, 0, c, a];
                straighten(&mut p);
                // What Rune does with it.
                let again = LIGHT.byte(LIGHT.of[usize::from(p[0])] * (f32::from(a) / 255.0), a);
                assert_eq!((again, p[1], p[3]), (c, 0, a));
            }
        }
    }

    #[test]
    fn a_see_through_picture_stays_see_through() {
        let logo = RgbaImage::from_fn(400, 400, |x, _| if x < 200 { Rgba([200, 30, 30, 255]) } else { Rgba([0, 0, 0, 0]) });
        let Shrunk::Small { natural, size: [w, h], rgba } = shrink(&encoded(DynamicImage::ImageRgba8(logo), ImageFormat::Png), [90, 90], false) else { panic!("a still") };
        assert_eq!((natural, w, h), ([400, 400], 100, 100));
        assert_eq!((&rgba[..4], &rgba[99 * 4..400]), (&[200, 30, 30, 255][..], &[0, 0, 0, 0][..]));
    }

    #[test]
    fn a_photo_is_turned_by_its_exif_as_rune_turns_it() {
        // Red on the left as the camera saw it; orientation 6 puts it on top.
        let jpeg = encoded(DynamicImage::ImageRgb8(RgbImage::from_fn(640, 320, |x, _| if x < 320 { Rgb([255, 0, 0]) } else { Rgb([0, 0, 255]) })), ImageFormat::Jpeg);
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0".to_vec();
        exif.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
        let mut turned = jpeg[..2].to_vec();
        turned.extend_from_slice(&[0xff, 0xe1]);
        turned.extend_from_slice(&(exif.len() as u16 + 2).to_be_bytes());
        turned.extend_from_slice(&exif);
        turned.extend_from_slice(&jpeg[2..]);
        let whole = rune::ImageCache::new(std::sync::Arc::new(|| {})).load(turned.clone());
        let Shrunk::Small { natural, size: [w, h], rgba } = shrink(&turned, [70, 140], false) else { panic!("a still") };
        assert_eq!(natural, whole.wait().unwrap());
        assert_eq!((natural, w, h), ([320, 640], 80, 160));
        let at = |x: u32, y: u32| &rgba[((y * w + x) * 4) as usize..][..3];
        assert!(at(40, 20)[0] > 200 && at(40, 20)[2] < 60, "{:?}", at(40, 20));
        assert!(at(40, 140)[2] > 200 && at(40, 140)[0] < 60, "{:?}", at(40, 140));
    }

    #[test]
    fn what_cannot_be_shrunk_is_left_as_it_was() {
        // Smaller than its place: never enlarged.
        let mut p = by_hand();
        let small = encoded(photo(60, 40), ImageFormat::Png);
        inline(&mut p, 0, &small, [300.0, 200.0]);
        work(&p);
        p.landed();
        assert_eq!(inline(&mut p, 0, &small, [300.0, 200.0]), Some(([60, 40], [60.0, 40.0])));
        // An animation goes to Rune whole.
        let mut gif = Vec::new();
        {
            let mut to = image::codecs::gif::GifEncoder::new(&mut gif);
            for shade in [0, 250] {
                to.encode_frame(image::Frame::new(RgbaImage::from_pixel(300, 200, Rgba([shade, 0, 0, 255])))).unwrap();
            }
        }
        assert!(matches!(shrink(&gif, [20, 20], false), Shrunk::Whole));
        inline(&mut p, 1, &gif, [20.0, 20.0]);
        work(&p);
        p.landed();
        assert_eq!(inline(&mut p, 1, &gif, [20.0, 20.0]), Some(([300, 200], [300.0, 200.0])));
    }

    #[test]
    fn a_broken_or_absurd_picture_shows_nothing_and_is_not_tried_again() {
        let mut p = by_hand();
        let whole = encoded(photo(300, 200), ImageFormat::Png);
        let absurd = encoded(photo(8200, 1), ImageFormat::Png);
        for (n, bytes) in [b"not a picture".to_vec(), whole[..60].to_vec(), absurd].iter().enumerate() {
            assert_eq!(inline(&mut p, n, bytes, [50.0, 50.0]), None);
            assert!(work(&p) && p.landed());
            assert_eq!(inline(&mut p, n, bytes, [50.0, 50.0]), None);
            assert!(!work(&p), "picture {n} is tried once");
        }
    }

    #[test]
    fn a_larger_place_keeps_the_picture_until_the_larger_copy_is_here() {
        let mut p = by_hand();
        let bytes = encoded(photo(800, 600), ImageFormat::Png);
        inline(&mut p, 0, &bytes, [90.0, 60.0]);
        // Asked for larger while it waits: decoded once, for the larger place.
        inline(&mut p, 0, &bytes, [180.0, 120.0]);
        assert_eq!(p.desk.as_ref().unwrap().waiting().len(), 1);
        work(&p);
        p.landed();
        assert_eq!(inline(&mut p, 0, &bytes, [90.0, 60.0]).unwrap().0, [200, 150]);
        assert_eq!(inline(&mut p, 0, &bytes, [390.0, 250.0]).unwrap(), ([200, 150], [800.0, 600.0]));
        work(&p);
        p.landed();
        assert_eq!(inline(&mut p, 0, &bytes, [390.0, 250.0]).unwrap(), ([400, 300], [800.0, 600.0]));
        // A smaller place is served by it.
        inline(&mut p, 0, &bytes, [90.0, 60.0]);
        assert!(!work(&p));
        // The screen's scale counts.
        p.set_scale(2.0);
        inline(&mut p, 0, &bytes, [390.0, 250.0]);
        assert!(work(&p));
    }

    #[test]
    fn what_was_asked_for_last_goes_first_and_what_scrolled_away_is_dropped() {
        let mut p = by_hand();
        let bytes = encoded(photo(40, 30), ImageFormat::Png);
        for n in 0..20 {
            inline(&mut p, n, &bytes, [10.0, 10.0]);
        }
        let mut decoded = 0;
        // Scrolled on: only the last eight are on screen in each frame from here.
        while work(&p) {
            decoded += 1;
            p.landed();
            for n in 12..20 {
                inline(&mut p, n, &bytes, [10.0, 10.0]);
            }
        }
        // The first was begun before the scroll; the other eleven were never begun.
        assert_eq!(decoded, 9);
        assert!((12..20).all(|n| inline(&mut p, n, &bytes, [10.0, 10.0]).is_some()));
        // Scrolled back to: asked for anew.
        assert_eq!(inline(&mut p, 5, &bytes, [10.0, 10.0]), None);
        assert!(work(&p));
    }

    #[test]
    fn what_is_on_screen_stays_however_large_and_the_rest_goes_past_the_limit() {
        let mut p = by_hand();
        let bytes = encoded(photo(40, 30), ImageFormat::Png);
        let mut decoded = 0;
        // Each of thirty stands for a fifth of the limit, all on screen at once.
        for _ in 0..200 {
            for n in 0..30 {
                inline(&mut p, n, &bytes, [10.0, 10.0]);
            }
            decoded += usize::from(work(&p));
            p.landed();
            for e in p.entries.values_mut() {
                if let Some(s) = e.shown.as_mut() {
                    s.cost = KEPT / 5;
                }
            }
        }
        assert_eq!((decoded, p.entries.len()), (30, 30), "none is let go and decoded over and over");
        // Another page: what's kept comes down to the limit.
        for _ in 0..10 {
            for n in 100..110 {
                inline(&mut p, n, &bytes, [10.0, 10.0]);
            }
            work(&p);
            p.landed();
        }
        assert!(p.cost() <= KEPT, "{} bytes", p.cost());
        assert!((100..110).all(|n| p.entries.contains_key(&Name::Inline(n.to_string()))));
    }

    #[test]
    fn the_threads_decode_and_wake_the_window() {
        let (told, wakes) = std::sync::mpsc::channel();
        let mut p = Pictures::default();
        p.set_images(rune::ImageCache::new(std::sync::Arc::new(|| {})), std::sync::Arc::new(move || told.send(()).unwrap_or_default()));
        let bytes = encoded(photo(320, 240), ImageFormat::Png);
        for n in 0..5 {
            inline(&mut p, n, &bytes, [40.0, 30.0]);
        }
        for _ in 0..5 {
            wakes.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
        }
        assert!(p.landed());
        assert!((0..5).all(|n| inline(&mut p, n, &bytes, [40.0, 30.0]) == Some(([80, 60], [320.0, 240.0]))));
    }

    /// The scale the shell hands over (`shell::photo_scale`): the window's times the text size, once.
    #[test]
    fn the_frames_scale_has_the_text_size_in_it() {
        use std::cell::Cell;
        use std::rc::Rc;
        fn view(s: &Rc<Cell<f32>>, cx: &mut rune::Cx<Rc<Cell<f32>>>) -> rune::El {
            cx.zoom(0.9);
            s.set(crate::shell::photo_scale(cx));
            rune::el().size(10.0, 10.0)
        }
        let seen = Rc::new(Cell::new(0.0));
        let mut rt = rune::Runtime::new(seen.clone(), view, (400.0, 300.0), rune::Env::new(true, 2.0));
        rt.frame(0.0);
        assert!((seen.get() - 1.8).abs() < 1e-4, "{}", seen.get());
    }

    /// At every text size a photo is kept as large as what was drawn of the whole one.
    #[test]
    fn a_photo_is_as_sharp_as_before_at_every_text_size() {
        for zoom in [0.9f32, 1.0, 1.1, 1.25] {
            for window in [1.0f32, 1.25, 2.0] {
                let scale = window * zoom;
                for natural in [[4000u32, 3000], [4284, 5712], [3024, 4032]] {
                    for points in [[640.0f32, 0.0], [112.0, 84.0]] {
                        let room = points.map(|n| (n * scale).ceil() as u32);
                        let kept = (0..halvings(natural, room)).fold(natural, |s, _| s.map(|n| (n / 2).max(1)));
                        let [w, h] = natural.map(|n| n as f32);
                        let by = (points[0] / w).max(points[1] / h);
                        let drawn = [(w * by).round() * scale, (h * by).round() * scale];
                        let before = runes_pick(natural, drawn);
                        let what = format!("{natural:?} in {points:?} at {window} x {zoom}: {kept:?}, {before:?} before");
                        assert_eq!(runes_pick(kept, drawn), before, "{what}");
                        // A larger one only where the right one would fit to the pixel.
                        assert!(kept == before || before[0] as f32 <= drawn[0] + ROUNDING + 1.0, "{what}");
                    }
                }
            }
        }
    }

    /// Thirty pictures on screen, each of a fifth of the limit.
    fn thirty(p: &mut Pictures, bytes: &[u8]) {
        for _ in 0..40 {
            for n in 0..30 {
                inline(p, n, bytes, [10.0, 10.0]);
            }
            work(p);
            p.landed();
        }
        for e in p.entries.values_mut() {
            if let Some(s) = e.shown.as_mut() {
                s.cost = KEPT / 5;
            }
        }
        assert_eq!(p.entries.len(), 30);
    }

    #[test]
    fn a_page_that_is_left_lets_go_of_its_pictures_without_another_landing() {
        let mut p = by_hand();
        let bytes = encoded(photo(40, 30), ImageFormat::Png);
        thirty(&mut p, &bytes);
        let was = p.revision();
        p.leave_page();
        assert_ne!(p.revision(), was, "what is still shown is asked for again");
        // Nothing goes before the next page was drawn.
        for _ in 0..5 {
            p.landed();
        }
        assert_eq!(p.entries.len(), 30);
        // It has the last three of them too.
        p.set_scale(1.0);
        for n in 27..30 {
            assert!(inline(&mut p, n, &bytes, [10.0, 10.0]).is_some());
        }
        assert_eq!(p.entries.len(), 30, "nor while it is");
        p.landed();
        assert!(p.cost() <= KEPT, "{} MB", p.cost() >> 20);
        assert!((27..30).all(|n| p.entries.contains_key(&Name::Inline(n.to_string()))));
        // Nothing to do where little is kept.
        let was = p.revision();
        p.leave_page();
        assert_eq!(p.revision(), was);
    }

    #[test]
    fn while_no_frame_is_drawn_nothing_counts_as_gone() {
        let mut p = by_hand();
        let bytes = encoded(photo(40, 30), ImageFormat::Png);
        for n in 0..30 {
            inline(&mut p, n, &bytes, [10.0, 10.0]);
        }
        // The window is hidden: pictures land, and none is drawn.
        let mut decoded = 0;
        while work(&p) {
            decoded += 1;
            p.landed();
            for e in p.entries.values_mut() {
                if let Some(s) = e.shown.as_mut() {
                    s.cost = KEPT / 5;
                }
            }
        }
        assert_eq!(decoded, 30, "none is dropped before its turn");
        assert!((0..30).all(|n| inline(&mut p, n, &bytes, [10.0, 10.0]).is_some()), "all are there when it is shown again");
    }

    #[test]
    fn a_page_with_too_many_large_pictures_shows_the_rest_softer() {
        let mut p = by_hand();
        let large = encoded(photo(2000, 1500), ImageFormat::Jpeg);
        let sharp = Some(([2000, 1500], [2000.0, 1500.0]));
        inline(&mut p, 0, &large, [1900.0, 1400.0]);
        work(&p);
        p.landed();
        assert_eq!(inline(&mut p, 0, &large, [1900.0, 1400.0]), sharp);
        // It stands for all the page may take.
        let own = std::mem::replace(&mut p.entries.values_mut().next().unwrap().shown.as_mut().unwrap().cost, PAGE + 1);
        p.count();
        inline(&mut p, 1, &large, [1900.0, 1400.0]);
        work(&p);
        p.landed();
        let soft = Some(([500, 375], [2000.0, 1500.0]));
        assert_eq!(inline(&mut p, 1, &large, [1900.0, 1400.0]), soft, "smaller, and it says its own size");
        assert!(!work(&p), "and isn't decoded over and over");
        // The large one stays as it is.
        assert_eq!(inline(&mut p, 0, &large, [1900.0, 1400.0]), sharp);
        // There is room again: sharp.
        p.entries.get_mut(&Name::Inline("0".to_owned())).unwrap().shown.as_mut().unwrap().cost = own;
        p.count();
        assert_eq!(inline(&mut p, 1, &large, [1900.0, 1400.0]), soft);
        work(&p);
        p.landed();
        assert_eq!(inline(&mut p, 1, &large, [1900.0, 1400.0]), sharp);
    }

    /// An animation with frames of these sizes, the first the whole picture.
    fn gif(frames: &[(u32, u32)]) -> Vec<u8> {
        let mut gif = Vec::new();
        {
            let mut to = image::codecs::gif::GifEncoder::new(&mut gif);
            for (n, (w, h)) in frames.iter().enumerate() {
                to.encode_frame(image::Frame::new(RgbaImage::from_pixel(*w, *h, Rgba([if n == 0 { 0 } else { 250 }, 0, 0, 255])))).unwrap();
            }
        }
        gif
    }

    /// Something else on the page that takes more than a page may.
    fn too_much(p: &mut Pictures) {
        let seen = p.turn;
        p.entries.insert(Name::Inline("rest".to_owned()), Entry { shown: Some(Shown { cost: PAGE + 1, ..Shown::nothing() }), seen, ..Entry::default() });
        p.count();
    }

    #[test]
    fn an_animation_plays_once_there_is_room() {
        let gif = gif(&[(300, 200), (300, 200)]);
        let mut p = by_hand();
        too_much(&mut p);
        // The next page's first frame asks for its animation, decoded before the old page is let go.
        p.leave_page();
        p.set_scale(1.0);
        assert!(inline(&mut p, 1, &gif, [300.0, 200.0]).is_none());
        assert!(work(&p));
        assert!(p.landed());
        assert!(p.held < PAGE / 2, "the old page is gone: there is room");
        assert!(inline(&mut p, 1, &gif, [300.0, 200.0]).is_some());
        assert!(work(&p), "asked for again, to be played");
        assert!(p.landed());
        inline(&mut p, 1, &gif, [300.0, 200.0]);
        assert!(!work(&p), "and that was all");
        assert!(!p.entries[&Name::Inline("1".to_owned())].shown.as_ref().unwrap().soft);
    }

    /// The page is drawn again for its soft pictures when there is room, though nothing else lands.
    #[test]
    fn room_for_soft_pictures_draws_the_page_again() {
        let mut p = by_hand();
        too_much(&mut p);
        let large = encoded(photo(2000, 1500), ImageFormat::Jpeg);
        inline(&mut p, 1, &large, [1900.0, 1400.0]);
        assert!(work(&p) && p.landed());
        p.leave_page();
        assert!(p.landed(), "the page is left");
        p.set_scale(1.0);
        assert_eq!(inline(&mut p, 1, &large, [1900.0, 1400.0]).unwrap().0, [500, 375]);
        assert!(!work(&p), "no room yet as this frame is drawn");
        assert!(p.landed(), "there is room now");
        assert!(!p.landed(), "once");
        inline(&mut p, 1, &large, [1900.0, 1400.0]);
        assert!(work(&p) && p.landed());
        assert_eq!(inline(&mut p, 1, &large, [1900.0, 1400.0]).unwrap().0, [2000, 1500]);
    }

    #[test]
    fn an_animation_counts_every_frame_whole() {
        let held = |frames: usize| frames * 1000 * 1000 * 16 / 3;
        let mut sizes = vec![(1, 1); 41];
        sizes[0] = (1000, 1000);
        let mut p = by_hand();
        inline(&mut p, 0, &gif(&sizes), [100.0, 100.0]);
        assert!(work(&p) && p.landed());
        assert!((held(41)..held(41) + 9999).contains(&p.cost()), "{} MB", p.cost() >> 20);
        // A still says so.
        assert_eq!(frames(&encoded(photo(300, 200), ImageFormat::Png)), 1);
        assert_eq!(frames(&encoded(photo(300, 200), ImageFormat::WebP)), 1);
    }

    /// Rune keeps only the first picture of an animation past 256 MB. Two of them hold about 10 MB.
    #[test]
    fn recordings_rune_keeps_as_a_still_dont_use_up_the_page() {
        let mut sizes = vec![(1, 1); 60];
        sizes[0] = (1280, 720);
        let recording = gif(&sizes);
        let mut p = by_hand();
        for n in 0..2 {
            inline(&mut p, n, &recording, [640.0, 360.0]);
            assert!(work(&p) && p.landed());
        }
        let large = encoded(photo(2000, 1500), ImageFormat::Jpeg);
        inline(&mut p, 2, &large, [1900.0, 1400.0]);
        assert!(work(&p) && p.landed());
        assert_eq!(inline(&mut p, 2, &large, [1900.0, 1400.0]).unwrap().0, [2000, 1500], "{} MB counted", p.cost() >> 20);
    }

    #[test]
    fn a_still_gif_is_one_picture() {
        let mut n = 1u32;
        let noise = RgbaImage::from_fn(800, 600, |_, _| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [_, r, g, b] = n.to_le_bytes();
            Rgba([r, g, b, 255])
        });
        let mut still = Vec::new();
        image::codecs::gif::GifEncoder::new(&mut still).encode_frame(image::Frame::new(noise)).unwrap();
        assert_eq!(frames(&still), 1, "in {} KB", still.len() >> 10);
    }

    #[test]
    fn past_the_limit_an_icon_with_a_colour_profile_isnt_unpacked_either() {
        let (made, bare) = (png_with(&[(b"iCCP", profile(9))]), png_with(&[]));
        let chunk = &made[33..33 + made.len() - bare.len()];
        let plain = encoded(DynamicImage::ImageRgba8(RgbaImage::from_pixel(1, 1, Rgba([1, 2, 3, 255]))), ImageFormat::Png);
        let png = [&plain[..33], chunk, &plain[33..]].concat();
        let mut ico = vec![0, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1, 0, 32, 0];
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&png);
        assert!(matches!(shrink(&ico, [10, 10], false), Shrunk::Broken), "refused while there is room");
        assert!(matches!(shrink(&ico, [10, 10], true), Shrunk::Broken), "and must be past the limit");
    }

    #[test]
    fn a_larger_place_never_gets_a_smaller_copy() {
        let bytes = encoded(photo(2100, 1575), ImageFormat::Jpeg);
        let mut p = by_hand();
        inline(&mut p, 0, &bytes, [900.0, 0.0]);
        assert!(work(&p) && p.landed());
        too_much(&mut p);
        // The window is made wider.
        for _ in 0..2 {
            assert_eq!(inline(&mut p, 0, &bytes, [1200.0, 0.0]).unwrap().0, [1050, 787]);
            work(&p);
            p.landed();
        }
        // Room again.
        p.entries.remove(&Name::Inline("rest".to_owned()));
        p.count();
        inline(&mut p, 0, &bytes, [1200.0, 0.0]);
        assert!(work(&p) && p.landed());
        assert_eq!(inline(&mut p, 0, &bytes, [1200.0, 0.0]).unwrap().0, [2100, 1575]);
    }

    #[test]
    fn past_the_limit_every_shape_fits_into_the_same_square() {
        for (w, h) in [(8192, 1024), (1023, 8192), (2048, 2048), (8191, 3), (600, 500), (90, 60)] {
            let Shrunk::Small { natural, size, .. } = shrink(&encoded(photo(w, h), ImageFormat::Png), [600, 600], true) else { panic!("a still") };
            assert_eq!(natural, [w, h]);
            assert!(size.iter().all(|n| *n <= SOFT) && (size[0].max(size[1]) > SOFT / 2 || size == natural), "{natural:?}: {size:?}");
        }
    }

    /// One picture lands between the window taking what is done and saying what it keeps.
    #[test]
    fn a_picture_that_lands_while_the_window_counts_is_counted() {
        let mut p = by_hand();
        for n in 0..2 {
            inline(&mut p, n, &encoded(photo(300, 200), ImageFormat::Png), [300.0, 200.0]);
        }
        work(&p);
        let desk = p.desk.as_mut().unwrap();
        let taken: usize = desk.done().iter().map(|(_, _, shown)| shown.cost).sum();
        desk.work();
        desk.hold(taken);
        assert_eq!(desk.held(), 2 * taken);
    }

    #[test]
    fn an_icon_with_a_colour_profile_isnt_left_to_rune() {
        let icon = |png: Vec<u8>| [&b"icns"[..], &(png.len() as u32 + 16).to_be_bytes(), b"icp4", &(png.len() as u32 + 8).to_be_bytes(), &png].concat();
        assert!(matches!(shrink(&icon(png_with(&[(b"iCCP", profile(9))])), [10, 10], false), Shrunk::Broken));
        assert!(matches!(shrink(&icon(png_with(&[])), [10, 10], false), Shrunk::Broken), "nor one without: only photos are");
    }

    #[test]
    fn past_the_limit_an_animation_is_its_first_picture() {
        let gif = gif(&[(300, 200), (300, 200)]);
        let Shrunk::Small { natural, rgba, .. } = shrink(&gif, [20, 20], true) else { panic!("a still") };
        assert_eq!((natural, rgba[0]), ([300, 200], 0));
    }

    /// A chunk of a PNG.
    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let named = [&kind[..], data].concat();
        let crc = named.iter().fold(u32::MAX, |crc, b| (0..8).fold(crc ^ u32::from(*b), |c, _| if c & 1 == 1 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 }));
        [&(data.len() as u32).to_be_bytes()[..], &named, &(!crc).to_be_bytes()].concat()
    }

    /// A moving PNG of five frames, and where the fourth one's picture begins.
    fn moving_png(w: u32, h: u32) -> (Vec<u8>, usize) {
        let plain = encoded(photo(w, h), ImageFormat::Png);
        let (mut at, mut pixels) = (33, Vec::new());
        while at < plain.len() {
            let length = u32::from_be_bytes(plain[at..at + 4].try_into().unwrap()) as usize;
            if &plain[at + 4..at + 8] == b"IDAT" {
                pixels.extend_from_slice(&plain[at + 8..at + 8 + length]);
            }
            at += length + 12;
        }
        let mut out = [&plain[..33], &chunk(b"acTL", &[0, 0, 0, 5, 0, 0, 0, 0])].concat();
        let (mut serial, mut fourth) = (0u32, 0);
        for n in 0..5 {
            let place: Vec<u8> = [serial, w, h, 0, 0].iter().flat_map(|v| v.to_be_bytes()).chain([0, 1, 0, 10, 0, 0]).collect();
            out.extend(chunk(b"fcTL", &place));
            serial += 1;
            if n == 3 {
                fourth = out.len();
            }
            if n == 0 {
                out.extend(chunk(b"IDAT", &pixels));
            } else {
                out.extend(chunk(b"fdAT", &[&serial.to_be_bytes()[..], &pixels].concat()));
                serial += 1;
            }
        }
        out.extend(chunk(b"IEND", &[]));
        (out, fourth)
    }

    /// A moving WebP of five frames on a canvas of this size, and where the fourth one's picture begins.
    fn moving_webp(w: u32, h: u32) -> (Vec<u8>, usize) {
        let small = |n: u32| n.to_le_bytes()[..3].to_vec();
        let part = |kind: &[u8; 4], data: &[u8]| [&kind[..], &(data.len() as u32).to_le_bytes(), data, &vec![0; data.len() % 2]].concat();
        let still = encoded(photo(60, 40), ImageFormat::WebP);
        let mut out = part(b"VP8X", &[vec![2, 0, 0, 0], small(w - 1), small(h - 1)].concat());
        out.extend(part(b"ANIM", &[0; 6]));
        let mut fourth = 0;
        for n in 0..5 {
            if n == 3 {
                fourth = 12 + out.len() + 24;
            }
            // Its place, size and time, and the still's own picture (after RIFF, its length and WEBP).
            out.extend(part(b"ANMF", &[small(0), small(0), small(59), small(39), small(100), vec![0], still[12..].to_vec()].concat()));
        }
        ([&b"RIFF"[..], &(out.len() as u32 + 4).to_le_bytes(), b"WEBP", &out].concat(), fourth)
    }

    #[test]
    fn frames_are_counted_in_every_kind_also_in_a_file_that_is_cut_off() {
        for (kind, (file, fourth)) in [("png", moving_png(60, 40)), ("webp", moving_webp(60, 40))] {
            assert!(matches!(shrink(&file, [10, 10], false), Shrunk::Whole), "{kind}: Rune plays it");
            assert_eq!(frames(&file), 5, "{kind}");
            assert_eq!(frames(&file[..fourth + 20]), 3, "{kind}, cut off in the fourth");
        }
    }

    /// A size that Rune refuses, or keeps a single frame of, before anything of that size is asked for.
    #[test]
    fn no_frame_is_read_for_a_size_that_isnt_kept() {
        assert_eq!(most([1000, 1000]), Some(50));
        assert_eq!(most([5000, 5000]), Some(2));
        for size in [[0, 0], [0, 9], [9, 0], [65535, 65535], [8193, 1], [1, 8193], [8192, 8192], [5100, 5100]] {
            assert_eq!(most(size), None, "{size:?}");
        }
        assert_eq!(frames(&moving_webp(65535, 65535).0), 1);
        let mut nothing = gif(&[(2000, 2000); 20]);
        nothing[6..10].fill(0);
        assert_eq!(frames(&nothing), 1);
    }

    /// Frames that Rune keeps, as it sets no limit of its own to one: a sliver past 8192 pixels, and two that
    /// take 276 MB while they are put together.
    #[test]
    fn frames_that_rune_keeps_are_counted() {
        let mut sizes = vec![(1, 1); 40];
        (sizes[0], sizes[1]) = ((1000, 1000), (1, 8193));
        assert_eq!(frames(&gif(&sizes)), 40);
        assert_eq!(frames(&gif(&[(4800, 4800), (4800, 4799)])), 2);
    }

    /// A PNG of one pixel with these chunks after its header.
    fn png_with(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let plain = encoded(photo(1, 1), ImageFormat::Png);
        let mut out = plain[..33].to_vec();
        for (kind, data) in chunks {
            out.extend(chunk(kind, data));
        }
        out.extend_from_slice(&plain[33..]);
        out
    }

    /// A colour profile of zeros, 258 bytes of it for every 13 bits.
    fn profile(runs: u32) -> Vec<u8> {
        let mut bits: Vec<bool> = vec![true, true, false];
        let mut code = |value: u32, length: u32| bits.extend((0..length).rev().map(|n| value >> n & 1 == 1));
        code(0x30, 8);
        for _ in 0..runs {
            code(0xc5, 8);
            code(0, 5);
        }
        code(0, 7);
        let mut out = b"p\0\0\x78\x01".to_vec();
        out.extend(bits.chunks(8).map(|byte| byte.iter().enumerate().fold(0u8, |b, (n, on)| b | u8::from(*on) << n)));
        let length = 1 + 258 * runs;
        out.extend_from_slice(&((length % 65521) << 16 | 1).to_be_bytes());
        out
    }

    #[test]
    fn a_colour_profile_cant_unpack_to_more_than_a_picture_may_take() {
        use image::ImageDecoder;
        let moving = || (b"acTL", [2u32.to_be_bytes(), 0u32.to_be_bytes()].concat());
        let small = || {
            let mut limits = image::Limits::no_limits();
            limits.max_alloc = Some(1 << 20);
            limits
        };
        // Four MB from about 25 KB, which a decoder without a limit takes in.
        let bomb = profile(16_300);
        assert!(bomb.len() < 32 << 10);
        let still = png_with(&[(b"iCCP", bomb.clone())]);
        let opened = |bytes: &[u8]| image::codecs::png::PngDecoder::new(Cursor::new(bytes)).unwrap().icc_profile().unwrap();
        assert_eq!(opened(&still).unwrap().len(), 1 + 258 * 16_300);
        assert!(!png_moves(&still, small()));
        // An animation is one, but not with such a profile: that's never handed to Rune.
        assert!(png_moves(&png_with(&[moving()]), small()));
        assert!(png_moves(&png_with(&[(b"iCCP", profile(4)), moving()]), small()));
        assert!(!png_moves(&png_with(&[(b"iCCP", bomb), moving()]), small()));
        assert_eq!(limits().max_alloc, Some(256 << 20));
        // The picture itself is shown.
        assert!(matches!(shrink(&still, [10, 10], false), Shrunk::Small { natural: [1, 1], .. }));
    }

    #[test]
    fn a_file_that_grew_too_large_isnt_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grown.png");
        std::fs::write(&path, encoded(photo(60, 40), ImageFormat::Png)).unwrap();
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(crate::mail::files::THUMB_MAX + 1).unwrap();
        let mut p = by_hand();
        p.ask(Name::File(path.clone()), None, [30.0, 20.0]);
        assert!(work(&p) && p.landed());
        assert!(p.ask(Name::File(path), None, [30.0, 20.0]).is_none());
    }
}
