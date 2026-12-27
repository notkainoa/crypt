//! What stands behind "Nothing needs you": an old painting of a quiet place that goes into mist,
//! moonlit in the dark look and pale in the light one, another one each day (`place_of`).
//!
//! It is painted once, on a thread of its own, straight onto the page's colour: it has no edge to
//! see, and nothing is drawn or worked out again while it stands there. The pictures come with the
//! app (assets/peace, their sources beside them); nothing is fetched. The painting is decoded when
//! the screen comes and let go when it leaves. assets/peace/places.json says the same for other
//! apps, so that a phone shows the same place on the same day.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex, PoisonError};

use rune::{El, Spring, SpringPair, Transition, el};

use inbox_core::time::LocalClock;

use crate::theme;

/// A painted place, its light brought to the same range as the others'.
pub struct Place {
    pub name: &'static str,
    picture: &'static [u8],
    /// Its horizon or waterline, as a share of the picture's height, and where that stands in the
    /// pane, as a share of the pane's.
    line: f32,
    at: f32,
    /// 1: the picture fills the width.
    zoom: f32,
    shift: f32,
    day: f32,
}

/// The places, in their order; the last is snow.
pub const PLACES: &[Place] = &[
    Place { name: "mountains", picture: include_bytes!("../../assets/peace/mountains.webp"), line: 0.68, at: 0.76, zoom: 1.0, shift: 0.0, day: 1.0 },
    Place { name: "pepin", picture: include_bytes!("../../assets/peace/pepin.webp"), line: 0.6456, at: 0.72, zoom: 1.0, shift: 0.0, day: 1.0 },
    Place { name: "newport", picture: include_bytes!("../../assets/peace/newport.webp"), line: 0.605, at: 0.72, zoom: 1.0, shift: 0.0, day: 1.0 },
    Place { name: "lakegeorge", picture: include_bytes!("../../assets/peace/lakegeorge.webp"), line: 0.66, at: 0.78, zoom: 1.0, shift: 0.0, day: 1.0 },
    Place { name: "twilight", picture: include_bytes!("../../assets/peace/twilight.webp"), line: 0.77, at: 0.75, zoom: 1.12, shift: -0.02, day: 0.92 },
    Place { name: "peaks", picture: include_bytes!("../../assets/peace/peaks.webp"), line: 0.8, at: 0.86, zoom: 0.8, shift: 0.07, day: 1.0 },
    Place { name: "evening", picture: include_bytes!("../../assets/peace/evening.webp"), line: 0.6112, at: 0.73, zoom: 1.0, shift: 0.0, day: 1.0 },
    Place { name: "winter", picture: include_bytes!("../../assets/peace/winter.webp"), line: 0.72, at: 0.7, zoom: 1.0, shift: -0.02, day: 1.0 },
];

/// The day's place (`day`: days since January 1, 1970, by the person's own calendar): each in its
/// turn, the last one (snow) from December to February. In the other months another takes its
/// turn, never the day before's or the day after's.
pub fn place_of(day: i64, month: u32) -> usize {
    let snow = PLACES.len() - 1;
    let turn = day.rem_euclid(PLACES.len() as i64) as usize;
    if turn != snow || matches!(month, 12 | 1 | 2) {
        return turn;
    }
    1 + day.div_euclid(PLACES.len() as i64).rem_euclid(snow as i64 - 2) as usize
}

/// Everything a painting depends on.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sheet {
    /// Which of `PLACES`.
    place: usize,
    /// In pixels.
    w: usize,
    h: usize,
    /// Pixels to a point.
    scale: f32,
    dark: bool,
    page: [f32; 3],
}

/// The longest side painted, in pixels: the paintings are soft, and drawn larger from there on.
const LONGEST: f32 = 1600.0;
/// Where the middle of the words stands, as a share of the pane's height.
pub const WORDS_AT: f32 = 0.45;
/// The words over a painting.
pub const WORDS: rune::TextStyle = rune::TextStyle::new(28.0, 500.0).lh(36.0).tracking(-0.4);

struct Shown {
    pixels: rune::Pixels,
    work: Arc<Mutex<Work>>,
}

/// What a painting is to be, and whether a thread is at it.
struct Work {
    sheet: Sheet,
    busy: bool,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
    /// The place on screen and the day it was chosen on.
    static HELD: Cell<Option<(usize, i64)>> = const { Cell::new(None) };
    static SCALE: Cell<f32> = const { Cell::new(2.0) };
    /// The inbox was empty at the last look (`turns`).
    static AT_ZERO: Cell<bool> = const { Cell::new(false) };
    /// The view being built shows a painting.
    static USED: Cell<bool> = const { Cell::new(false) };
}

/// Before each view (shell/mod.rs). A place stays past midnight while the person may be looking;
/// with the window behind others the new day's takes its turn.
pub fn begin(scale: f32, today: i64, in_front: impl FnOnce() -> bool) {
    SCALE.set(scale.max(0.5));
    USED.set(false);
    if HELD.get().is_some_and(|(_, day)| day != today) && !in_front() {
        HELD.set(None);
    }
}

/// Whether the emptied inbox comes or goes with this look at the mail (app.rs): Rune draws in one
/// frame what no key or click caused, unless it is asked for motion.
pub fn turns(at_zero: bool) -> bool {
    AT_ZERO.replace(at_zero) != at_zero
}

/// After each view (shell/mod.rs): whatever took the screen's place, its painting is let go.
pub fn end() {
    if !USED.get() {
        put_away();
    }
}

/// The computer woke: a new day has its own place.
pub fn woke(today: i64) {
    if HELD.get().is_some_and(|(_, day)| day != today) {
        HELD.set(None);
    }
}

/// The screen isn't there: its painting's memory goes (a fade still running keeps its own).
fn put_away() {
    HELD.set(None);
    SHOWN.set(None);
}

/// A place named by `APLOS_PLACE`, for pictures and tests.
fn asked() -> Option<usize> {
    let name = std::env::var("APLOS_PLACE").ok()?;
    PLACES.iter().position(|p| p.name == name)
}

fn sheet(dark: bool) -> Sheet {
    // (The list's own clock stands still until its next page.)
    let clock = LocalClock::now();
    let today = clock.today();
    let (place, _) = HELD.get().unwrap_or_else(|| (asked().unwrap_or_else(|| place_of(today, clock.civil(clock.now_ms).month)), today));
    HELD.set(Some((place, HELD.get().map_or(today, |(_, day)| day))));
    // In steps, so a window being resized isn't painted anew at every point.
    let step = |n: f32| (n / 32.0).ceil().max(1.0) * 32.0;
    let (w, h) = (step(theme::frame::width()), step(theme::frame::body()));
    let scale = SCALE.get().min(LONGEST / w.max(h));
    let page = theme::ink(dark).page.premul_srgb(1.0);
    Sheet { place, w: (w * scale) as usize, h: (h * scale) as usize, scale, dark, page: [page[0], page[1], page[2]] }
}

/// The day's painting, over the whole pane and under the words. None with Increase Contrast, where
/// the words stand on the plain page, and in a browser, which has no thread to paint it on.
pub fn picture(dark: bool) -> Option<El> {
    if theme::look().contrast || cfg!(target_arch = "wasm32") {
        return None;
    }
    USED.set(true);
    let want = sheet(dark);
    let pixels = SHOWN.with_borrow_mut(|shown| {
        // Another place fades in over the one before; a new size or look of the same takes its place.
        if shown.as_ref().is_none_or(|s| s.work.lock().unwrap_or_else(PoisonError::into_inner).sheet.place != want.place) {
            *shown = Some(Shown { pixels: rune::Pixels::new(), work: Arc::new(Mutex::new(Work { sheet: Sheet { w: 0, ..want }, busy: false })) });
        }
        let s = shown.as_ref()?;
        let mut work = s.work.lock().unwrap_or_else(PoisonError::into_inner);
        if work.sheet != want {
            work.sheet = want;
            if !std::mem::replace(&mut work.busy, true) {
                let (pixels, todo) = (s.pixels.clone(), s.work.clone());
                let hand = std::thread::spawn(move || keep_painting(&pixels, &todo));
                drop(work);
                // A picture taken without a window has no later frame to show it in.
                if std::env::args().any(|a| a == "--snap" || a == "--script" || a == "--video") {
                    let _ = hand.join();
                }
            }
        }
        Some(s.pixels.clone())
    })?;
    Some(
        el().key(format!("peace-{}", PLACES[want.place].name))
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .pixels(&pixels)
            .inert()
            .a11y_hidden()
            // Slowly in, once the last email has gone; quickly out when a new one comes.
            .transition(Transition::opacity().springs(SpringPair::new(Spring::new(1.8, 0.0), LEAVE)))
            .enter_delay(0.25),
    )
}

/// Paints until what was asked for last is done: a window being resized asks for several, and only
/// one is painted at a time.
fn keep_painting(pixels: &rune::Pixels, work: &Mutex<Work>) {
    let mut sheet = work.lock().unwrap_or_else(PoisonError::into_inner).sheet;
    loop {
        pixels.set(sheet.w as u32, sheet.h as u32, paint(&sheet));
        let mut work = work.lock().unwrap_or_else(PoisonError::into_inner);
        if work.sheet == sheet {
            work.busy = false;
            return;
        }
        sheet = work.sheet;
    }
}

/// How the painting goes when the list has mail again: a short fade under the new rows.
const LEAVE: Spring = Spring::new(0.28, 0.0);

/// How the words come: once the last row has closed, softly, the date a moment later.
pub fn arriving(e: El, after: f32) -> El {
    e.transition(Transition::opacity().combined(Transition::offset(0.0, 4.0)).springs(SpringPair::new(Spring::new(0.9, 0.0), Spring::new(0.16, 0.0)))).enter_delay(after)
}

// ---- painting ----

type Rgb = [f32; 3];

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * t * (t * (6.0 * t - 15.0) + 10.0)
}
fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}
fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut n = (x as u32).wrapping_mul(374_761_393).wrapping_add((y as u32).wrapping_mul(668_265_263)).wrapping_add(seed.wrapping_mul(1_442_695_041));
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    ((n ^ (n >> 16)) & 0xffff) as f32 / 65535.0
}
fn noise(x: f32, y: f32, seed: u32) -> f32 {
    let (xi, yi) = (x.floor(), y.floor());
    let (fx, fy) = (x - xi, y - yi);
    let (fx, fy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let (xi, yi) = (xi as i32, yi as i32);
    let top = hash(xi, yi, seed) * (1.0 - fx) + hash(xi + 1, yi, seed) * fx;
    let foot = hash(xi, yi + 1, seed) * (1.0 - fx) + hash(xi + 1, yi + 1, seed) * fx;
    top * (1.0 - fy) + foot * fy
}
fn cloud(x: f32, y: f32, seed: u32) -> f32 {
    noise(x, y, seed) * 0.55 + noise(x * 2.1, y * 2.1, seed + 1) * 0.3 + noise(x * 4.3, y * 4.3, seed + 2) * 0.15
}

struct Photo {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

impl Photo {
    fn open(bytes: &[u8]) -> Photo {
        // Ours, in the app: it opens (tests).
        let rgb = image::load_from_memory(bytes).map(|i| i.to_rgb8()).unwrap_or_else(|_| image::RgbImage::new(2, 2));
        Photo { w: rgb.width() as usize, h: rgb.height() as usize, rgb: rgb.into_raw() }
    }
    fn at(&self, u: f32, v: f32) -> Rgb {
        let x = (u * self.w as f32 - 0.5).clamp(0.0, self.w as f32 - 1.001);
        let y = (v * self.h as f32 - 0.5).clamp(0.0, self.h as f32 - 1.001);
        let (x0, y0) = (x as usize, y as usize);
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let p = |x: usize, y: usize, c: usize| f32::from(self.rgb[(y * self.w + x) * 3 + c]) / 255.0;
        std::array::from_fn(|c| (p(x0, y0, c) * (1.0 - fx) + p(x0 + 1, y0, c) * fx) * (1.0 - fy) + (p(x0, y0 + 1, c) * (1.0 - fx) + p(x0 + 1, y0 + 1, c) * fx) * fy)
    }
}

/// The painting as opaque pixels on the page's colour.
fn paint(s: &Sheet) -> Vec<u8> {
    let place = &PLACES[s.place];
    let photo = Photo::open(place.picture);
    fill(s, |x, y| paint_at(s, place, &photo, x, y))
}

/// `at(x, y)`, x and y from 0 to 1, gives a colour and how much of it covers the page. A little
/// noise, less than a level, keeps the long fades from showing steps.
fn fill(s: &Sheet, at: impl Fn(f32, f32) -> (Rgb, f32) + Sync) -> Vec<u8> {
    let (w, h) = (s.w.max(1), s.h.max(1));
    let mut out = vec![255u8; w * h * 4];
    let hands = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 6);
    let rows = h.div_ceil(hands);
    let across = wide(s);
    std::thread::scope(|scope| {
        for (n, part) in out.chunks_mut(rows * w * 4).enumerate() {
            let at = &at;
            scope.spawn(move || {
                for (j, line) in part.chunks_exact_mut(w * 4).enumerate() {
                    let row = n * rows + j;
                    let y = (row as f32 + 0.5) / h as f32;
                    for (i, px) in line.chunks_exact_mut(4).enumerate() {
                        let x = (i as f32 + 0.5) / w as f32;
                        let (c, a) = at(x, y);
                        // Exactly the page at the edges it fades out to, whatever the picture does.
                        let a = a.clamp(0.0, 1.0) * (1.0 + (edge(x) - 1.0) * across) * edge(y);
                        let grain = (hash(i as i32, row as i32, 7) - hash(i as i32, row as i32, 8)) * 0.8 * (a * 25.0).min(1.0);
                        for k in 0..3 {
                            let v = c[k].clamp(0.0, 1.0) * a + s.page[k] * (1.0 - a);
                            px[k] = (v * 255.0 + grain + 0.5).clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            });
        }
    });
    out
}

fn edge(x: f32) -> f32 {
    smooth(0.0, 0.05, x) * smooth(0.0, 0.05, 1.0 - x)
}
/// How far a pane is from a phone's shape: 0 in one taller than wide, where the picture runs the
/// whole width (its sides faded there, it would stand in the middle as a column), 1 in a wide one.
fn wide(s: &Sheet) -> f32 {
    smooth(0.75, 1.25, s.w as f32 / s.h as f32)
}
/// How much larger than an ordinary window's a pane is.
fn large(s: &Sheet) -> f32 {
    (s.h as f32 / s.scale / 700.0).max(1.0)
}

fn paint_at(s: &Sheet, p: &Place, photo: &Photo, x: f32, y: f32) -> (Rgb, f32) {
    let (w, h) = (s.w as f32, s.h as f32);
    let n = (cloud(x * w / s.scale / 170.0 / large(s), y * h / s.scale / 110.0 / large(s), 3) - 0.5) * 0.16;
    let span = w.max(1.5 * h) * p.zoom;
    let u = 0.5 + p.shift + (x - 0.5) * w / span;
    let v = p.line + (y - p.at) * h / (photo.h as f32 * span / photo.w as f32);
    let c = photo.at(u, v);
    let ends = |t: f32| smooth(-0.02, 0.10, t) * smooth(-0.02, 0.10, 1.0 - t);
    let across = smooth(-0.02, 0.08, u) * smooth(-0.02, 0.08, 1.0 - u);
    let side = 1.0 + (smooth(0.0, 0.42, x + n) * smooth(0.0, 0.42, 1.0 - x + n) - 1.0) * wide(s);
    let m = 0.96 * side * smooth(0.0, 0.34, 1.0 - y + n * 0.6) * ends(v) * across;
    let (dx, dy) = ((x - 0.5) * w / s.scale / 290.0 / large(s), (y - WORDS_AT) * h / s.scale / 96.0 / large(s));
    let near = (-(dx * dx + dy * dy).powf(1.25)).exp();
    if s.dark {
        // Moonlight. The land is never darker than the page: its shadows end just over it.
        let l = c[0] * 0.3 + c[1] * 0.6 + c[2] * 0.1;
        let t = (l * 0.92 + 0.04).clamp(0.0, 1.0).powf(1.12);
        let blue = mix([0.098, 0.110, 0.134], [0.485, 0.575, 0.70], t);
        (std::array::from_fn(|i| blue[i] + (c[i] - l) * 0.22), m * smooth(0.24, 0.66, y + n * 0.5) * (1.0 - 0.74 * near))
    } else {
        // Day. No shadow is heavier than a soft grey.
        (c.map(|v| 1.0 - 0.52 * (1.0 - v).powf(1.12)), m * p.day * smooth(0.26, 0.64, y + n * 0.5) * (1.0 - 0.80 * near))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_core::time::days_from_civil;

    const PAGES: [(bool, [f32; 3], [u8; 3]); 2] = [(true, [22.0 / 255.0; 3], [183; 3]), (false, [252.0 / 255.0; 3], [91; 3])];

    fn light_of(c: &[u8]) -> f32 {
        let l = |n: u8| {
            let v = f32::from(n) / 255.0;
            if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * l(c[0]) + 0.7152 * l(c[1]) + 0.0722 * l(c[2])
    }

    /// The date's quiet grey, and the link to unusual senders under it, are easy to read on every
    /// painting at every size, and a painting ends exactly in the page's colour.
    #[test]
    fn words_stay_readable_and_edges_are_the_page() {
        for (place, p) in PLACES.iter().enumerate() {
            for (dark, page, words) in PAGES {
                let mut least = f32::MAX;
                for (w, h) in [(393usize, 852usize), (520, 700), (900, 700), (1600, 900)] {
                    let s = Sheet { place, w, h, scale: if w == 1600 { 0.7 } else { 1.0 }, dark, page };
                    let px = paint(&s);
                    let own = page.map(|v| (v * 255.0).round() as u8);
                    // (A narrow pane's painting runs its whole width.)
                    let sides = (0..h).filter(|_| w > h).flat_map(|y| [(0, y), (w - 1, y)]);
                    for (x, y) in (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain(sides) {
                        let at = (y * w + x) * 4;
                        assert_eq!(px[at..at + 3], own, "{} dark {dark} {w}x{h} at {x},{y}", p.name);
                    }
                    let (cx, cy) = (w as f32 / 2.0, h as f32 * WORDS_AT);
                    for (across, down) in [(160.0, 44.0), (90.0, 56.0)] {
                        let (across, down) = (across * s.scale, down * s.scale);
                        for y in (cy - down) as usize..(cy + down) as usize {
                            for x in (cx - across) as usize..(cx + across) as usize {
                                let at = (y * w + x) * 4;
                                let (a, b) = (light_of(&words) + 0.05, light_of(&px[at..at + 3]) + 0.05);
                                least = least.min(if dark { a / b } else { b / a });
                            }
                        }
                    }
                }
                eprintln!("{} dark {dark}: {least:.2}:1", p.name);
                assert!(least >= 5.0, "{} dark {dark}: {least:.2}:1", p.name);
            }
        }
    }

    /// Never the same place two days running, over fifty years; snow only in winter; and each of
    /// them has its turn.
    #[test]
    fn a_place_a_day_in_its_season() {
        let (mut before, mut seen) = (usize::MAX, vec![0; PLACES.len()]);
        for year in 2026..2076 {
            for month in 1..=12 {
                let next = if month == 12 { days_from_civil(year + 1, 1, 1) } else { days_from_civil(year, month + 1, 1) };
                for day in days_from_civil(year, month, 1)..next {
                    let place = place_of(day, month);
                    assert_ne!(place, before, "{year}-{month}, day {day}");
                    assert!(PLACES[place].name != "winter" || matches!(month, 12 | 1 | 2));
                    seen[place] += 1;
                    before = place;
                }
            }
        }
        assert!(seen.iter().all(|n| *n > 0), "{seen:?}");
    }

    /// Held while one looks, past midnight too; let go when the window is behind, the computer
    /// wakes on another day, or the screen leaves.
    #[test]
    fn a_place_stays_while_one_looks() {
        let held = || HELD.get();
        HELD.set(Some((3, 100)));
        begin(2.0, 101, || true);
        assert_eq!(held(), Some((3, 100)), "in front at midnight");
        begin(2.0, 100, || false);
        assert_eq!(held(), Some((3, 100)), "behind, the same day");
        begin(2.0, 101, || false);
        assert_eq!(held(), None, "behind, a new day");
        HELD.set(Some((3, 100)));
        woke(100);
        assert_eq!(held(), Some((3, 100)), "woke the same day");
        woke(101);
        assert_eq!(held(), None, "woke on another");
        HELD.set(Some((3, 100)));
        put_away();
        assert_eq!(held(), None);
    }

    /// Asked for another size or look while it paints, it ends with the last one asked for.
    #[test]
    fn the_last_painting_asked_for_is_the_one_that_stays() {
        let first = Sheet { place: 0, w: 64, h: 48, scale: 0.1, dark: true, page: PAGES[0].1 };
        let last = Sheet { w: 96, dark: false, page: PAGES[1].1, ..first };
        let (pixels, work) = (rune::Pixels::new(), Arc::new(Mutex::new(Work { sheet: first, busy: true })));
        let hand = std::thread::spawn({
            let (pixels, work) = (pixels.clone(), work.clone());
            move || keep_painting(&pixels, &work)
        });
        work.lock().expect("work").sheet = last;
        hand.join().expect("painted");
        assert_eq!(pixels.size(), (96, 48));
        assert!(!work.lock().expect("work").busy);
    }

    /// places.json, for other apps, says what is drawn here.
    #[test]
    fn the_file_for_other_apps_says_the_same() {
        let file: serde_json::Value = serde_json::from_str(include_str!("../../assets/peace/places.json")).expect("JSON");
        let places = file["places"].as_array().expect("places");
        assert_eq!(places.len(), PLACES.len());
        for (there, here) in places.iter().zip(PLACES) {
            assert_eq!(there["name"], here.name);
            for (key, value) in [("line", here.line), ("at", here.at), ("zoom", here.zoom), ("shift", here.shift), ("day", here.day)] {
                assert!((there[key].as_f64().expect(key) as f32 - value).abs() < 1e-6, "{} {key}", here.name);
            }
        }
        let days = file["days"].as_array().expect("days");
        assert!(days.len() > 20);
        for d in days {
            let date = d["date"].as_str().expect("date");
            let n: Vec<i64> = date.split('-').map(|n| n.parse().expect("a number")).collect();
            let place = place_of(days_from_civil(n[0], n[1] as u32, n[2] as u32), n[1] as u32);
            assert_eq!(d["place"], PLACES[place].name, "{date}");
        }
    }

    /// Writes each painting at a phone's size, for drawings and for checking another app's (PEACE_OUT,
    /// a folder).
    #[test]
    #[ignore = "only writes pictures"]
    fn phone_pictures() {
        let Ok(out) = std::env::var("PEACE_OUT") else { return };
        for (place, p) in PLACES.iter().enumerate() {
            for (dark, page, _) in PAGES {
                let s = Sheet { place, w: 1179, h: 2556, scale: 3.0, dark, page };
                let name = format!("{out}/{}-{}.png", p.name, if dark { "dark" } else { "light" });
                image::RgbaImage::from_raw(1179, 2556, paint(&s)).expect("its own size").save(name).expect("written");
            }
        }
    }
}
