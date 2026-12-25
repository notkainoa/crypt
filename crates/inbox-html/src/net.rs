//! Trait-gated subresource provider for Blitz.
//!
//! `inbox-html` links no HTTP client of its own. Inline `data:` and `cid:` parts resolve from
//! caller-supplied bytes; remote URLs are blocked by default and only fetched when the host
//! explicitly supplies a `RemoteFetcher`.

use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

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

/// The most pixels one picture may decode to (4096 × 4096, 64 MB as RGBA), and the longest side.
/// Blitz decodes a whole picture into memory however small it is drawn, and a few kilobytes of
/// PNG can describe 20,000 × 20,000 pixels (1.6 GB).
pub const MAX_IMAGE_PIXELS: u64 = 4096 * 4096;
pub const MAX_IMAGE_SIDE: u32 = 16_384;
/// The most pixels all of one message's pictures may decode to (128 MB as RGBA).
pub const MAX_MESSAGE_PIXELS: u64 = 2 * MAX_IMAGE_PIXELS;

/// A raster picture's size from its header, without decoding it: PNG, GIF, JPEG, WebP, BMP, ICO
/// and TIFF (what the decoder reads). `None` for anything else (an SVG, which is drawn at its
/// laid-out size, or bytes no decoder takes).
pub fn image_size(b: &[u8]) -> Option<(u32, u32)> {
    let be16 = |i: usize| b.get(i..i + 2).map(|s| u16::from_be_bytes([s[0], s[1]]) as u32);
    let le16 = |i: usize| b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as u32);
    let be32 = |i: usize| b.get(i..i + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]));
    let le32 = |i: usize| b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    let le24 = |i: usize| b.get(i..i + 3).map(|s| u32::from_le_bytes([s[0], s[1], s[2], 0]));
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((be32(16)?, be32(20)?));
    }
    if b.starts_with(b"GIF8") {
        return Some((le16(6)?, le16(8)?));
    }
    if b.starts_with(b"BM") {
        let dib = le32(14)?;
        if dib == 12 {
            // BITMAPCOREHEADER (OS/2 1.x): 16-bit unsigned width & height.
            return Some((le16(18)?, le16(20)?));
        }
        if dib >= 40 {
            // BITMAPINFOHEADER and newer: 32-bit signed width & height (negative height = top-down).
            let w = (le32(18)? as i32).unsigned_abs();
            let h = (le32(22)? as i32).unsigned_abs();
            return Some((w, h));
        }
        return None;
    }
    if b.starts_with(&[0, 0, 1, 0]) {
        // ICO directory: pick the largest image entry (0 means 256 px).
        let count = le16(4)? as usize;
        if count == 0 {
            return None;
        }
        let mut best: Option<(u32, u32)> = None;
        for idx in 0..count.min(256) {
            let at = 6usize.checked_add(idx.checked_mul(16)?)?;
            let entry = b.get(at..at + 16)?;
            let w = if entry[0] == 0 { 256 } else { u32::from(entry[0]) };
            let h = if entry[1] == 0 { 256 } else { u32::from(entry[1]) };
            if best.is_none_or(|(bw, bh)| u64::from(w) * u64::from(h) > u64::from(bw) * u64::from(bh)) {
                best = Some((w, h));
            }
        }
        return best;
    }
    if b.starts_with(&[0xff, 0xd8]) {
        let mut i = 2;
        while i + 4 <= b.len() {
            if b[i] != 0xff {
                return None;
            }
            let m = b[i + 1];
            if m == 0xff {
                i += 1;
                continue;
            }
            if matches!(m, 0x01 | 0xd0..=0xd9) {
                i += 2;
                continue;
            }
            if matches!(m, 0xc0..=0xcf) && !matches!(m, 0xc4 | 0xc8 | 0xcc) {
                return Some((be16(i + 7)?, be16(i + 5)?));
            }
            i += 2 + be16(i + 2)? as usize;
        }
        return None;
    }
    if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        return match b.get(12..16)? {
            b"VP8 " => Some((le16(26)? & 0x3fff, le16(28)? & 0x3fff)),
            b"VP8L" => {
                let v = le32(21)?;
                Some(((v & 0x3fff) + 1, ((v >> 14) & 0x3fff) + 1))
            }
            b"VP8X" => Some((le24(24)? + 1, le24(27)? + 1)),
            _ => None,
        };
    }
    type Read<'a> = &'a dyn Fn(usize) -> Option<u32>;
    let (rd16, rd32): (Read, Read) = if b.starts_with(b"II*\0") {
        (&le16, &le32)
    } else if b.starts_with(b"MM\0*") {
        (&be16, &be32)
    } else {
        return None;
    };
    let ifd = rd32(4)? as usize;
    let (mut w, mut h) = (None, None);
    for e in 0..rd16(ifd)? as usize {
        let at = ifd.checked_add(2)?.checked_add(e.checked_mul(12)?)?;
        let value = match rd16(at + 2)? {
            3 => rd16(at + 8)?,
            4 => rd32(at + 8)?,
            _ => continue,
        };
        match rd16(at)? {
            256 => w = Some(value),
            257 => h = Some(value),
            _ => {}
        }
    }
    Some((w?, h?))
}

/// Whether a picture is too large to decode: over `MAX_IMAGE_PIXELS` or `MAX_IMAGE_SIDE`, or a
/// raster whose header can't be read.
/// Bytes that are a picture: PNG, GIF, JPEG, WebP, AVIF/HEIF, BMP, ICO, TIFF, or SVG (an XML
/// document whose first element is `svg`).
pub fn is_picture(b: &[u8]) -> bool {
    let raster = b.starts_with(b"\x89PNG\r\n\x1a\n")
        || b.starts_with(b"GIF87a")
        || b.starts_with(b"GIF89a")
        || b.starts_with(&[0xff, 0xd8, 0xff])
        || (b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"))
        || (b.get(4..8) == Some(b"ftyp") && b.get(8..12).is_some_and(|t| matches!(t, b"avif" | b"avis" | b"heic" | b"heix" | b"mif1")))
        || b.starts_with(b"BM")
        || b.starts_with(&[0, 0, 1, 0])
        || b.starts_with(b"II*\0")
        || b.starts_with(b"MM\0*");
    if raster {
        return true;
    }
    // SVG: past a byte-order mark, white space, an XML declaration, comments and a doctype, the
    // first element is <svg.
    let head = String::from_utf8_lossy(&b[..b.len().min(4096)]).to_ascii_lowercase();
    let mut t = head.trim_start_matches('\u{feff}').trim_start();
    loop {
        if let Some(rest) = t.strip_prefix("<?") {
            t = rest.find("?>").map_or("", |e| &rest[e + 2..]).trim_start();
        } else if let Some(rest) = t.strip_prefix("<!--") {
            t = rest.find("-->").map_or("", |e| &rest[e + 3..]).trim_start();
        } else if let Some(rest) = t.strip_prefix("<!doctype") {
            t = rest.find('>').map_or("", |e| &rest[e + 1..]).trim_start();
        } else {
            break;
        }
    }
    t.starts_with("<svg")
}

pub fn image_too_large(b: &[u8]) -> bool {
    let raster = b.starts_with(b"\x89PNG")
        || b.starts_with(b"GIF8")
        || b.starts_with(&[0xff, 0xd8])
        || (b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"))
        || b.starts_with(b"BM")
        || b.starts_with(&[0, 0, 1, 0])
        || b.starts_with(b"II*\0")
        || b.starts_with(b"MM\0*");
    match image_size(b) {
        Some((w, h)) => w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE || w as u64 * h as u64 > MAX_IMAGE_PIXELS,
        None => raster,
    }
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
    cache: Arc<Mutex<ImageCache>>,
    max_side: u32,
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
            cache,
            max_side,
            cached_hits: Mutex::new(Vec::new()),
            decoded_misses: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn take_cached_hits(&self) -> Vec<CachedHit> {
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
        let dims = image_size(&bytes);
        let px = dims.map_or(0, |(w, h)| {
            // Downscaled images consume at most max_side^2 pixels in memory.
            let (sw, sh) = if w > self.max_side || h > self.max_side {
                if w >= h {
                    (self.max_side, ((h as u64 * self.max_side as u64) / w.max(1) as u64).max(1) as u32)
                } else {
                    (((w as u64 * self.max_side as u64) / h.max(1) as u64).max(1) as u32, self.max_side)
                }
            } else {
                (w, h)
            };
            sw as u64 * sh as u64
        });
        if let Ok(mut total) = self.pixels.lock() {
            if *total + px > MAX_MESSAGE_PIXELS {
                handler.error(url, "the message's pictures are too large to decode".into());
                return;
            }
            *total += px;
        }
        // Only cache raster images (image_size returns Some for PNG/JPEG/GIF/WebP/TIFF).
        if dims.is_some() {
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
