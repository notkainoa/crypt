//! Bounded on-disk remote image cache inside a profile's derived cache area
//! (`<profile>/cache/images/`).
//!
//! Shared between the engine's arrival-time background prefetcher and the reader's HTML pipeline:
//! both read and write the exact same files so prefetched images open immediately with zero
//! network wait, and on-demand reader fetches persist across restarts. Everything here is derived
//! data and safe to delete at any time.

use ring::digest::{SHA256, digest};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Default disk budget per profile (128 MiB).
pub const DEFAULT_MAX_BYTES: u64 = 128 * 1024 * 1024;
/// Default maximum number of cached image files per profile.
pub const DEFAULT_MAX_FILES: usize = 4096;
/// Maximum size of a single cached image (5 MiB, matching the reader's cap).
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// Maximum entries kept in the derived dimensions sidecar (`dims.tsv`).
const MAX_DIMS_ENTRIES: usize = 4096;
/// Minimum age before a cache hit refreshes the file's mtime (avoids disk writes on hot reads).
const TOUCH_INTERVAL: Duration = Duration::from_secs(3600);
/// Maximum decoded pixels for one raster image (4096 x 4096 = 64 MiB RGBA).
pub const MAX_IMAGE_PIXELS: u64 = 4096 * 4096;
/// Maximum side length in pixels for one raster image.
pub const MAX_IMAGE_SIDE: u32 = 16_384;
/// Temporary files older than this are swept during eviction.
const STALE_TMP_AGE: Duration = Duration::from_secs(300);

/// Extract a raster image's `(width, height)` from its header without decoding pixels.
/// Supports PNG, GIF, JPEG, WebP, and TIFF. Returns `None` for SVG or unrecognized bytes.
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
        let at = ifd + 2 + e * 12;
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

/// Whether `b` starts with a supported picture format (raster or SVG), never trusting the
/// server's `Content-Type` header.
pub fn is_picture(b: &[u8]) -> bool {
    let raster = b.starts_with(b"\x89PNG\r\n\x1a\n")
        || b.starts_with(b"GIF87a")
        || b.starts_with(b"GIF89a")
        || b.starts_with(&[0xff, 0xd8, 0xff])
        || (b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"))
        || (b.get(4..8) == Some(b"ftyp")
            && b.get(8..12)
                .is_some_and(|t| matches!(t, b"avif" | b"avis" | b"heic" | b"heix" | b"mif1")))
        || b.starts_with(b"BM")
        || b.starts_with(&[0, 0, 1, 0])
        || b.starts_with(b"II*\0")
        || b.starts_with(b"MM\0*");
    if raster {
        return true;
    }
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

/// Whether a picture exceeds safe decode limits (`MAX_IMAGE_PIXELS` or `MAX_IMAGE_SIDE`), or is
/// a raster whose header cannot be parsed.
pub fn image_too_large(b: &[u8]) -> bool {
    let raster = b.starts_with(b"\x89PNG")
        || b.starts_with(b"GIF8")
        || b.starts_with(&[0xff, 0xd8])
        || (b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"))
        || b.starts_with(b"II*\0")
        || b.starts_with(b"MM\0*");
    match image_size(b) {
        Some((w, h)) => {
            w == 0 || h == 0 || w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE || w as u64 * h as u64 > MAX_IMAGE_PIXELS
        }
        None => raster,
    }
}
const DIMS_FILE: &str = "dims.tsv";

/// Handle to a profile's bounded on-disk remote image cache. Cheaply cloneable and thread-safe.
#[derive(Clone, Debug)]
pub struct ImageDiskCache {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    dir: PathBuf,
    max_bytes: u64,
    max_files: usize,
    dims: Mutex<HashMap<String, (u32, u32)>>,
    evict_lock: Mutex<()>,
    write_seq: AtomicU64,
}

impl ImageDiskCache {
    /// Open the image cache under `profile_dir/cache/images`. Never creates files until the
    /// first `put`, and never fails if the directory doesn't exist yet.
    pub fn open(profile_dir: &Path) -> Self {
        let mut max_bytes = DEFAULT_MAX_BYTES;
        #[cfg(debug_assertions)]
        if let Ok(v) = std::env::var("INBOX_TEST_IMAGE_CACHE_BYTES")
            && let Ok(parsed) = v.trim().parse::<u64>()
            && parsed >= 1024
        {
            max_bytes = parsed;
        }
        Self::with_limits(profile_dir, max_bytes, DEFAULT_MAX_FILES)
    }

    /// Open the image cache with explicit byte and file-count bounds.
    pub fn with_limits(profile_dir: &Path, max_bytes: u64, max_files: usize) -> Self {
        let dir = profile_dir.join("cache").join("images");
        let dims = load_dims(&dir);
        Self {
            inner: Arc::new(Inner {
                dir,
                max_bytes: max_bytes.max(1024),
                max_files: max_files.max(1),
                dims: Mutex::new(dims),
                evict_lock: Mutex::new(()),
                write_seq: AtomicU64::new(1),
            }),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }

    pub fn max_bytes(&self) -> u64 {
        self.inner.max_bytes
    }

    /// Lowercase SHA-256 hex key for a canonical URL.
    pub fn key(url: &str) -> String {
        let d = digest(&SHA256, url.as_bytes());
        let mut out = String::with_capacity(64);
        for b in d.as_ref() {
            use std::fmt::Write as _;
            let _written = write!(out, "{b:02x}");
        }
        out
    }

    fn img_path(&self, key: &str) -> PathBuf {
        self.inner.dir.join(format!("{key}.img"))
    }

    /// Fast existence check on disk without reading file contents.
    pub fn contains(&self, url: &str) -> bool {
        self.img_path(&Self::key(url)).is_file()
    }

    /// Read cached image bytes for `url`, refreshing its LRU mtime when stale.
    pub fn get(&self, url: &str) -> Option<Vec<u8>> {
        let path = self.img_path(&Self::key(url));
        let meta = fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() as usize > MAX_IMAGE_BYTES {
            return None;
        }
        let bytes = fs::read(&path).ok()?;
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
            return None;
        }
        if meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age >= TOUCH_INTERVAL)
            && let Ok(f) = fs::OpenOptions::new().write(true).open(&path)
        {
            let _touched = f.set_modified(SystemTime::now());
        }
        Some(bytes)
    }

    /// Atomically store verified image bytes for `url`, record its intrinsic dimensions if
    /// known, and evict least-recently-used entries whenever the cache exceeds its bound.
    pub fn put(&self, url: &str, bytes: &[u8], dims: Option<(u32, u32)>) -> bool {
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES || bytes.len() as u64 > self.inner.max_bytes {
            return false;
        }
        if fs::create_dir_all(&self.inner.dir).is_err() {
            return false;
        }
        let key = Self::key(url);
        let target = self.img_path(&key);
        let seq = self.inner.write_seq.fetch_add(1, Ordering::Relaxed);
        let tmp = self.inner.dir.join(format!("{key}.{}.{seq}.tmp", std::process::id()));
        let write_ok = (|| -> std::io::Result<()> {
            let mut f = File::create(&tmp)?;
            f.write_all(bytes)?;
            f.flush()?;
            drop(f);
            atomic_rename(&tmp, &target)
        })();
        if write_ok.is_err() {
            let _removed = fs::remove_file(&tmp);
            return false;
        }
        if let Some((w, h)) = dims
            && w > 0
            && h > 0
        {
            self.record_dims_key(&key, (w, h));
        }
        self.evict_if_needed(&key);
        true
    }

    /// Look up known intrinsic `(width, height)` for `url` from the dimensions map.
    pub fn dims(&self, url: &str) -> Option<(u32, u32)> {
        let key = Self::key(url);
        self.inner.dims.lock().ok()?.get(&key).copied()
    }

    /// Record intrinsic `(width, height)` for `url` (used even if bytes are later evicted).
    pub fn record_dims(&self, url: &str, dims: (u32, u32)) {
        if dims.0 > 0 && dims.1 > 0 {
            self.record_dims_key(&Self::key(url), dims);
        }
    }

    /// Gather known intrinsic dimensions for a batch of URLs.
    pub fn dims_for(&self, urls: &[String]) -> HashMap<String, (u32, u32)> {
        let mut out = HashMap::new();
        let Ok(guard) = self.inner.dims.lock() else {
            return out;
        };
        if guard.is_empty() {
            return out;
        }
        for url in urls {
            if let Some(&d) = guard.get(&Self::key(url)) {
                out.insert(url.clone(), d);
            }
        }
        out
    }

    /// Current `(file_count, total_bytes)` of `.img` files in the cache directory.
    pub fn stats(&self) -> (usize, u64) {
        let Ok(entries) = fs::read_dir(&self.inner.dir) else {
            return (0, 0);
        };
        let mut count = 0usize;
        let mut total = 0u64;
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|s| s.to_str()) != Some("img") {
                continue;
            }
            if let Ok(meta) = e.metadata()
                && meta.is_file()
            {
                count += 1;
                total = total.saturating_add(meta.len());
            }
        }
        (count, total)
    }

    fn record_dims_key(&self, key: &str, dims: (u32, u32)) {
        let snapshot = {
            let Ok(mut guard) = self.inner.dims.lock() else {
                return;
            };
            if guard.get(key) == Some(&dims) {
                return;
            }
            if guard.len() >= MAX_DIMS_ENTRIES {
                // Trim roughly a quarter of entries to stay bounded.
                let drop_n = MAX_DIMS_ENTRIES / 4;
                let victims: Vec<String> = guard.keys().take(drop_n).cloned().collect();
                for v in victims {
                    guard.remove(&v);
                }
            }
            guard.insert(key.to_owned(), dims);
            guard.clone()
        };
        save_dims(&self.inner.dir, &snapshot, &self.inner.write_seq);
    }

    fn evict_if_needed(&self, protect_key: &str) {
        let Ok(_guard) = self.inner.evict_lock.lock() else {
            return;
        };
        let Ok(entries) = fs::read_dir(&self.inner.dir) else {
            return;
        };
        let protect_name = format!("{protect_key}.img");
        let mut items: Vec<(u128, String, PathBuf, u64)> = Vec::new();
        let mut total_bytes = 0u64;
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(meta) = e.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            if name.ends_with(".tmp") {
                if meta.modified().ok().and_then(|m| m.elapsed().ok()).is_some_and(|age| age >= STALE_TMP_AGE) {
                    let _removed = fs::remove_file(&path);
                }
                continue;
            }
            if !name.ends_with(".img") {
                continue;
            }
            let len = meta.len();
            total_bytes = total_bytes.saturating_add(len);
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            items.push((mtime, name, path, len));
        }

        if total_bytes <= self.inner.max_bytes && items.len() <= self.inner.max_files {
            return;
        }
        // Evict oldest-mtime files down to 85% low-water mark (never exceeding max_bytes/max_files).
        let low_bytes = (self.inner.max_bytes * 85) / 100;
        let low_files = ((self.inner.max_files * 85) / 100).max(1);
        items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut remaining_files = items.len();
        for (_, name, path, len) in items {
            if total_bytes <= low_bytes && remaining_files <= low_files {
                break;
            }
            if name == protect_name {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                total_bytes = total_bytes.saturating_sub(len);
                remaining_files = remaining_files.saturating_sub(1);
            }
        }
    }
}

fn atomic_rename(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        inbox_platform::atomic_replace(from, to)
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
}

fn load_dims(dir: &Path) -> HashMap<String, (u32, u32)> {
    let mut map = HashMap::new();
    let Ok(text) = fs::read_to_string(dir.join(DIMS_FILE)) else {
        return map;
    };
    for line in text.lines().take(MAX_DIMS_ENTRIES) {
        let mut parts = line.split('\t');
        if let (Some(k), Some(w), Some(h)) = (parts.next(), parts.next(), parts.next())
            && k.len() == 64
            && let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>())
            && w > 0
            && h > 0
        {
            map.insert(k.to_owned(), (w, h));
        }
    }
    map
}

fn save_dims(dir: &Path, map: &HashMap<String, (u32, u32)>, write_seq: &AtomicU64) {
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let seq = write_seq.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("dims.{}.{seq}.tmp", std::process::id()));
    let mut buf = String::with_capacity(map.len() * 76);
    for (k, (w, h)) in map {
        use std::fmt::Write as _;
        let _written = writeln!(buf, "{k}\t{w}\t{h}");
    }
    if fs::write(&tmp, buf.as_bytes()).is_ok() {
        if atomic_rename(&tmp, &dir.join(DIMS_FILE)).is_err() {
            let _removed = fs::remove_file(&tmp);
        }
    } else {
        let _removed = fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_profile(name: &str) -> PathBuf {
        // Counted: a Mac's clock can give two threads the same number.
        static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "inbox-imgcache-test-{name}-{}-{}-{n}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::create_dir_all(&p);
        p
    }

    #[test]
    fn put_get_and_eviction_respects_bound() {
        let dir = temp_profile("bound");
        let cache = ImageDiskCache::with_limits(&dir, 4096, 16);
        let payload = vec![0xab; 1024];
        for i in 0..8 {
            let url = format!("https://cdn.example.com/img-{i}.png");
            assert!(cache.put(&url, &payload, Some((600, 300))));
            // Ensure distinct mtimes across insertions.
            std::thread::sleep(Duration::from_millis(5));
        }
        let (count, bytes) = cache.stats();
        assert!(bytes <= 4096, "cache bytes {bytes} exceeded bound 4096");
        assert!(count <= 4, "expected at most 4 files, got {count}");
        // Most recent item must survive eviction.
        let newest = "https://cdn.example.com/img-7.png";
        assert_eq!(cache.get(newest).as_deref(), Some(payload.as_slice()));
        // Dimensions persist across reopen.
        let reopened = ImageDiskCache::with_limits(&dir, 4096, 16);
        assert_eq!(reopened.dims(newest), Some((600, 300)));
        let _ = fs::remove_dir_all(&dir);
    }
}
