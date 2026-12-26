//! Trait-gated subresource provider for Blitz.
//!
//! `inbox-html` links no HTTP client of its own. Inline `data:` and `cid:` parts resolve from
//! caller-supplied bytes; remote URLs are blocked by default and only fetched when the host
//! explicitly supplies a `RemoteFetcher`.

use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use blitz_dom::{drawings::plain_drawing, pictures::{decode_picture, decoded_size}};
use inbox_domain::pictures::is_raster;
pub use inbox_domain::pictures::{MAX_IMAGE_PIXELS, MAX_IMAGE_SIDE, image_size, image_too_large, is_picture};

/// An inline MIME part referenced by `cid:` from the HTML body.
#[derive(Clone, Debug)]
pub struct InlinePart {
    /// Content-ID with or without angle brackets or `cid:` prefix.
    pub content_id: String,
    /// MIME content type (e.g. `"image/png"`).
    pub mime: String,
    /// Transport-decoded bytes.
    pub bytes: Vec<u8>,
}

/// Bytes returned by a host-supplied `RemoteFetcher`.
#[derive(Clone, Debug)]
pub struct FetchedAsset {
    pub bytes: Vec<u8>,
}

/// Host-controlled remote resource fetcher used only when remote content is allowed for a message.
pub trait RemoteFetcher: Send + Sync {
    /// Fetch a remote URL (image/font/etc.) under the host's own privacy, logging, timeout, and
    /// byte-budget rules. Return `None` to reject or fail the load.
    fn fetch(&self, url: &str) -> Option<FetchedAsset>;
    /// Whether `fetch` would serve `url`. A picture the host doesn't have (offline, a failed
    /// download) keeps its placeholder instead of leaving an empty space. Defaults to yes.
    fn has(&self, _url: &str) -> bool {
        true
    }
}

/// Policy for remote network resources referenced by an email.
#[derive(Clone, Default)]
pub enum RemoteContentPolicy {
    /// Block every remote URL (default). Zero network requests are issued.
    #[default]
    Blocked,
    /// Allow remote subresources solely through the host-supplied fetcher.
    Allowed(Arc<dyn RemoteFetcher>),
}

/// The most pixels all of one message's pictures may decode to (128 MB as RGBA).
pub const MAX_MESSAGE_PIXELS: u64 = 2 * 4096 * 4096;
/// The same for its backgrounds, which aren't shrunk.
const MAX_BACKGROUND_PIXELS: u64 = 3 * 4096 * 4096;
/// The most pixels of one message that are decoded at all, large pictures counted before they're shrunk:
/// two dozen photos from a phone, and about two seconds' work.
const MAX_DECODED_PIXELS: u64 = 18 * 4096 * 4096;
/// What an element of a drawing counts for beside the pictures' pixels, by the memory it takes.
const ELEMENT_PIXELS: u64 = 128;
/// The most drawings of one message that are looked at.
const MAX_DRAWINGS: u64 = 100;

/// Adds to a count, unless it would pass `most`.
fn fits(count: &Mutex<u64>, more: u64, most: u64) -> bool {
    let mut count = count.lock().unwrap_or_else(|p| p.into_inner());
    let fits = *count + more <= most;
    if fits {
        *count += more;
    }
    fits
}

/// What a message may bring along itself: pictures, and drawings that are packed. Never a font,
/// whatever it's called and whoever asks for it.
fn is_picture_or_packed(b: &[u8]) -> bool {
    b.starts_with(&[0x1f, 0x8b]) || is_picture(b)
}

pub(crate) fn normalize_cid(raw: &str) -> String {
    let s = raw.trim();
    let s = s
        .strip_prefix("cid:")
        .or_else(|| s.strip_prefix("CID:"))
        .unwrap_or(s);
    s.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_ascii_lowercase()
}

/// Bounded LRU cache of decoded, display-sized RGBA images shared across preparations on the
/// HTML worker so streaming image arrivals, resizes and re-opens never re-decode unchanged bytes.
pub(crate) struct ImageCache {
    entries: HashMap<(u64, u32), CachedImage>,
    bytes: usize,
    tick: u64,
}

#[derive(Clone)]
pub(crate) struct CachedImage {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) data: Arc<Vec<u8>>,
    used: u64,
}

const IMAGE_CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;

impl ImageCache {
    pub(crate) fn new() -> Self {
        Self { entries: HashMap::new(), bytes: 0, tick: 0 }
    }

    pub(crate) fn get(&mut self, hash: u64, max_side: u32) -> Option<(u32, u32, Arc<Vec<u8>>)> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let e = self.entries.get_mut(&(hash, max_side))?;
        e.used = tick;
        Some((e.width, e.height, Arc::clone(&e.data)))
    }

    pub(crate) fn insert(&mut self, hash: u64, max_side: u32, width: u32, height: u32, data: Arc<Vec<u8>>) {
        let len = data.len();
        if len > IMAGE_CACHE_MAX_BYTES / 2 {
            return;
        }
        self.tick = self.tick.wrapping_add(1);
        if let Some(old) = self.entries.insert((hash, max_side), CachedImage { width, height, data, used: self.tick }) {
            self.bytes = self.bytes.saturating_sub(old.data.len());
        }
        self.bytes += len;
        while self.bytes > IMAGE_CACHE_MAX_BYTES {
            let Some(victim) = self.entries.iter().min_by_key(|(_, v)| v.used).map(|(&k, _)| k) else { break };
            if let Some(removed) = self.entries.remove(&victim) {
                self.bytes = self.bytes.saturating_sub(removed.data.len());
            }
        }
    }
}

/// Fast 64-bit content hash over image bytes (processes 8 bytes per step).
pub(crate) fn hash_bytes(b: &[u8]) -> u64 {
    let mut h: u64 = (b.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0xcbf2_9ce4_8422_2325;
    let (chunks, rem) = b.as_chunks::<8>();
    for &c in chunks {
        let v = u64::from_le_bytes(c);
        h ^= v;
        h = h.rotate_left(27).wrapping_mul(0x94d0_49bb_1331_11eb);
    }
    for &byte in rem {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^ (h >> 33)
}

/// Downscale an RGBA8 image to fit within `max_side x max_side` using a 2x2 bilinear filter,
/// preserving exact aspect ratio. Returns `None` if already within bounds.
pub(crate) fn downscale_rgba(w: u32, h: u32, src: &[u8], max_side: u32) -> Option<(u32, u32, Vec<u8>)> {
    if w <= max_side && h <= max_side || w == 0 || h == 0 || max_side == 0 {
        return None;
    }
    if src.len() < (w as usize).saturating_mul(h as usize).saturating_mul(4) {
        return None;
    }
    let (nw, nh) = if w >= h {
        let nw = max_side;
        let nh = ((h as u64 * max_side as u64 + (w as u64 / 2)) / w as u64).max(1) as u32;
        (nw, nh)
    } else {
        let nh = max_side;
        let nw = ((w as u64 * max_side as u64 + (h as u64 / 2)) / h as u64).max(1) as u32;
        (nw, nh)
    };
    let (sw, sh) = (w as usize, h as usize);
    let (dw, dh) = (nw as usize, nh as usize);
    // Fast 2x2 bilinear downscale (4 taps per output pixel, O(dw * dh) regardless of scale ratio).
    let mut dst = vec![0u8; dw * dh * 4];
    let x_map: Vec<(usize, usize, u32)> = (0..dw)
        .map(|dx| {
            let fx = (((dx as u64) * 2 + 1) * (sw as u64) * 128) / (dw as u64);
            let fx = fx.saturating_sub(128);
            let x0 = ((fx >> 8) as usize).min(sw - 1);
            let x1 = (x0 + 1).min(sw - 1);
            let wx = (fx & 0xff) as u32;
            (x0 * 4, x1 * 4, wx)
        })
        .collect();
    let row_stride = sw * 4;
    for (dy, dst_row) in dst.chunks_exact_mut(dw * 4).enumerate() {
        let fy = (((dy as u64) * 2 + 1) * (sh as u64) * 128) / (dh as u64);
        let fy = fy.saturating_sub(128);
        let y0 = ((fy >> 8) as usize).min(sh - 1);
        let y1 = (y0 + 1).min(sh - 1);
        let wy = (fy & 0xff) as u32;
        let iwy = 256 - wy;
        let r0 = &src[y0 * row_stride..(y0 + 1) * row_stride];
        let r1 = &src[y1 * row_stride..(y1 + 1) * row_stride];
        for (dst_px, &(x0, x1, wx)) in dst_row.as_chunks_mut::<4>().0.iter_mut().zip(x_map.iter()) {
            let iwx = 256 - wx;
            let w00 = iwx.wrapping_mul(iwy);
            let w10 = wx.wrapping_mul(iwy);
            let w01 = iwx.wrapping_mul(wy);
            let w11 = wx.wrapping_mul(wy);
            for c in 0..4 {
                let v = u32::from(r0[x0 + c]).wrapping_mul(w00)
                    .wrapping_add(u32::from(r0[x1 + c]).wrapping_mul(w10))
                    .wrapping_add(u32::from(r1[x0 + c]).wrapping_mul(w01))
                    .wrapping_add(u32::from(r1[x1 + c]).wrapping_mul(w11));
                dst_px[c] = (v.wrapping_add(32_768) >> 16) as u8;
            }
        }
    }
    Some((nw, nh, dst))
}

pub(crate) type CachedHit = (String, u32, u32, Arc<Vec<u8>>);

pub(crate) struct MailNetProvider {
    cids: HashMap<String, Bytes>,
    policy: RemoteContentPolicy,
    blocked: Mutex<Vec<String>>,
    cid_served: Mutex<usize>,
    data_served: Mutex<usize>,
    remote_fetched: Mutex<usize>,
    /// Pixels the message's pictures decode to so far, against `MAX_MESSAGE_PIXELS`.
    pixels: Mutex<u64>,
    /// Drawings looked at, against `MAX_DRAWINGS`.
    drawings: Mutex<u64>,
    /// The same of its backgrounds, against `MAX_BACKGROUND_PIXELS`.
    background_pixels: Mutex<u64>,
    /// Pixels decoded for them, against `MAX_DECODED_PIXELS`.
    decoded: Mutex<u64>,
    cache: Arc<Mutex<ImageCache>>,
    max_side: u32,
    /// The message's own pictures have been asked for (`take_cached_hits`): what's asked for later is a
    /// background, which isn't shrunk.
    backgrounds: AtomicBool,
    /// Cache hits deferred to `doc.load_resource` right after `HtmlDocument::from_html`.
    cached_hits: Mutex<Vec<CachedHit>>,
    /// URLs decoded by Blitz in this pass (to downscale and populate `cache`).
    decoded_misses: Mutex<HashMap<String, u64>>,
}

impl MailNetProvider {
    pub(crate) fn new(
        inline_parts: &[InlinePart],
        policy: RemoteContentPolicy,
        cache: Arc<Mutex<ImageCache>>,
        max_side: u32,
    ) -> Self {
        let mut cids = HashMap::with_capacity(inline_parts.len());
        for part in inline_parts {
            let key = normalize_cid(&part.content_id);
            if !key.is_empty() {
                cids.insert(key, Bytes::from(part.bytes.clone()));
            }
        }
        Self {
            cids,
            policy,
            blocked: Mutex::new(Vec::new()),
            cid_served: Mutex::new(0),
            data_served: Mutex::new(0),
            remote_fetched: Mutex::new(0),
            pixels: Mutex::new(0),
            drawings: Mutex::new(0),
            background_pixels: Mutex::new(0),
            decoded: Mutex::new(0),
            cache,
            max_side,
            backgrounds: AtomicBool::new(false),
            cached_hits: Mutex::new(Vec::new()),
            decoded_misses: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn take_cached_hits(&self) -> Vec<CachedHit> {
        self.backgrounds.store(true, Relaxed);
        self.cached_hits.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default()
    }

    pub(crate) fn take_decoded_misses(&self) -> HashMap<String, u64> {
        self.decoded_misses.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default()
    }

    /// Hands `bytes` to Blitz unless they would decode past a picture's or the message's
    /// limit, or are already cached at display size in `self.cache`.
    fn serve(&self, url: String, bytes: Bytes, handler: Box<dyn NetHandler>) {
        if image_too_large(&bytes) {
            handler.error(url, "picture too large to decode".into());
            return;
        }
        // What counts is what the decoder makes of it. What can't be decoded here takes nothing from the others.
        let dims = if is_raster(&bytes) { decoded_size(&bytes) } else { None };
        let background = self.backgrounds.load(Relaxed);
        let px = match dims {
            Some((w, h)) if background => u64::from(w) * u64::from(h),
            // Downscaled images consume at most max_side^2 pixels in memory.
            Some((w, h)) => {
                let (long, short, most) = (u64::from(w.max(h)), u64::from(w.min(h)), u64::from(self.max_side));
                if long > most { most * (short * most / long).max(1) } else { long * short }
            }
            // (A drawing isn't shown as a background, where it would be drawn any number of times.)
            None => match (!background && !is_raster(&bytes) && fits(&self.drawings, 1, MAX_DRAWINGS)).then(|| plain_drawing(&bytes)).flatten() {
                Some(drawing) => drawing.weight * ELEMENT_PIXELS,
                _ => {
                    handler.error(url, "no picture that can be shown here".into());
                    return;
                }
            },
        };
        let (count, most) = if background { (&self.background_pixels, MAX_BACKGROUND_PIXELS) } else { (&self.pixels, MAX_MESSAGE_PIXELS) };
        if !fits(count, px, most) {
            handler.error(url, "the message's pictures are too large to decode".into());
            return;
        }
        // Only cache raster images (image_size returns Some for PNG/JPEG/GIF/WebP/TIFF).
        if dims.is_some() && !background {
            let h = hash_bytes(&bytes);
            if let Ok(mut cache) = self.cache.lock()
                && let Some((cw, ch, data)) = cache.get(h, self.max_side)
            {
                if let Ok(mut hits) = self.cached_hits.lock() {
                    hits.push((url, cw, ch, data));
                }
                // Drop handler without calling bytes() or error(): Blitz keeps pending_images[url]
                // and we fulfill it immediately via doc.load_resource after from_html returns.
                drop(handler);
                return;
            }
        }
        if let Some((w, h)) = dims
            && !fits(&self.decoded, u64::from(w) * u64::from(h), MAX_DECODED_PIXELS)
        {
            handler.error(url, "the message's pictures are too large to decode".into());
            return;
        }
        if dims.is_some() && !background {
            let h = hash_bytes(&bytes);
            // A large one is decoded and shrunk here, by itself.
            if dims.is_some_and(|(w, h)| w > self.max_side || h > self.max_side) {
                match decode_picture(&bytes) {
                    Ok((w, ht, whole)) => {
                        let (w, ht, data) = match downscale_rgba(w, ht, &whole, self.max_side) {
                            Some((w, ht, small)) => (w, ht, Arc::new(small)),
                            None => (w, ht, Arc::new(whole)),
                        };
                        if let Ok(mut cache) = self.cache.lock() {
                            cache.insert(h, self.max_side, w, ht, data.clone());
                        }
                        if let Ok(mut hits) = self.cached_hits.lock() {
                            hits.push((url, w, ht, data));
                        }
                    }
                    Err(why) => handler.error(url, why),
                }
                return;
            }
            if let Ok(mut misses) = self.decoded_misses.lock() {
                misses.insert(url.clone(), h);
            }
        }
        handler.bytes(url, bytes);
    }

    pub(crate) fn blocked_urls(&self) -> Vec<String> {
        self.blocked
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub(crate) fn remote_fetch_count(&self) -> usize {
        self.remote_fetched.lock().map(|g| *g).unwrap_or(0)
    }

    pub(crate) fn cid_served_count(&self) -> usize {
        self.cid_served.lock().map(|g| *g).unwrap_or(0)
    }

    pub(crate) fn data_served_count(&self) -> usize {
        self.data_served.lock().map(|g| *g).unwrap_or(0)
    }
}

impl NetProvider for MailNetProvider {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url_str = request.url.as_str().to_string();
        match request.url.scheme() {
            "data" => {
                if let Ok(parsed) = data_url::DataUrl::process(&url_str)
                    && let Ok((body, _)) = parsed.decode_to_vec()
                {
                    if !is_picture_or_packed(&body) {
                        handler.error(url_str, "not a picture".into());
                        return;
                    }
                    if let Ok(mut n) = self.data_served.lock() {
                        *n += 1;
                    }
                    self.serve(url_str, Bytes::from(body), handler);
                    return;
                }
                handler.error(url_str, "invalid data url".into());
            }
            "cid" => {
                let key = normalize_cid(&url_str);
                if let Some(bytes) = self.cids.get(&key) {
                    if !is_picture_or_packed(bytes) {
                        handler.error(url_str, "not a picture".into());
                        return;
                    }
                    if let Ok(mut n) = self.cid_served.lock() {
                        *n += 1;
                    }
                    self.serve(url_str, bytes.clone(), handler);
                } else {
                    handler.error(url_str, "cid attachment unavailable".into());
                }
            }
            "http" | "https" => match &self.policy {
                RemoteContentPolicy::Blocked => {
                    if let Ok(mut b) = self.blocked.lock() {
                        b.push(url_str.clone());
                    }
                    handler.error(url_str, "remote network blocked".into());
                }
                RemoteContentPolicy::Allowed(fetcher) => {
                    if let Ok(mut n) = self.remote_fetched.lock() {
                        *n += 1;
                    }
                    if let Some(asset) = fetcher.fetch(&url_str) {
                        // Only a picture: whatever asked (a style sheet, a font, a nested
                        // document a sender's markup slipped past the sanitiser), downloaded bytes
                        // that aren't a picture never reach Blitz (round 8's attacker: a remote
                        // style sheet and font loaded after Show).
                        if !is_picture(&asset.bytes) {
                            handler.error(url_str, "not a picture".into());
                            return;
                        }
                        self.serve(url_str, Bytes::from(asset.bytes), handler);
                    } else {
                        handler.error(url_str, "remote fetch declined or failed".into());
                    }
                }
            },
            _ => {
                if let Ok(mut b) = self.blocked.lock() {
                    b.push(url_str.clone());
                }
                handler.error(url_str, "disallowed url scheme".into());
            }
        }
    }
}
