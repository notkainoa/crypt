//! Inbox's own Quick Look, where the system has no panel for it (Windows, Linux, and a headless
//! run): Space on a file (the reader's or the attachment browser's) shows it over the window, one
//! at a time, in the order of the files that are here; ← and → step between them, Space or Escape
//! closes, Return opens it in its app. Pictures and text show in place; any other kind says what
//! it is. macOS keeps the system's panel (inbox_mac::quick_look). parts/preview.rs draws it.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

/// Text shown, at most (the rest is a press of Return away).
pub const TEXT_MAX: u64 = 64 * 1024;
/// A picture's file, at most: larger ones show as their name and size.
const PICTURE_MAX: u64 = 64 * 1024 * 1024;
/// The longest side a picture is decoded at, in points (at 2x).
pub const PICTURE_PT: f32 = 1400.0;

thread_local! {
    /// Pictures decode off the main thread and wake it when done (set once at start).
    static IMAGES: RefCell<Option<rune::ImageCache>> = const { RefCell::new(None) };
}

/// Where the preview's pictures decode (the app's start gives it one).
pub fn set_images(images: rune::ImageCache) {
    IMAGES.with_borrow_mut(|slot| *slot = Some(images));
}

/// What a file shows as.
#[derive(Clone)]
pub enum Shows {
    /// A picture, decoding or decoded.
    Picture(rune::Image),
    /// Its text, the start of it when it's long; `cut` says there's more.
    Text { text: String, cut: bool },
    /// Neither: its kind, name and size, and Return opens it.
    Other,
}

/// One file the preview steps through: the copy of it under its own name (what the system's
/// apps would be handed), its type, and what it shows as once loaded.
#[derive(Clone)]
pub struct File {
    pub path: PathBuf,
    pub name: String,
    pub mime: Option<String>,
    pub bytes: u64,
}

/// The preview while it's up.
pub struct Preview {
    pub files: Vec<File>,
    pub at: usize,
    /// The current file as loaded: (its index, what it shows as).
    shown: RefCell<Option<(usize, Shows)>>,
}

impl Preview {
    /// Over `files` (local copies under their own names, with their types), showing `at`.
    pub fn new(files: Vec<(PathBuf, Option<String>)>, at: usize) -> Preview {
        let files: Vec<File> = files
            .into_iter()
            .map(|(path, mime)| {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                File { path, name, mime, bytes }
            })
            .collect();
        let at = at.min(files.len().saturating_sub(1));
        Preview { files, at, shown: RefCell::new(None) }
    }
    /// The file shown.
    pub fn current(&self) -> Option<&File> {
        self.files.get(self.at)
    }
    /// The picture shown and whether it has finished decoding, or None when the file shown
    /// isn't one. A different image is a change too: a picture that lands asks for its frame
    /// even when the one before it was already ready.
    pub fn pictures_ready(&self) -> Option<([u8; 32], bool)> {
        match self.shown.borrow().as_ref() {
            Some((_, Shows::Picture(img))) => Some((img.id(), img.is_ready())),
            _ => None,
        }
    }
    /// Steps by `by` files, as far as there are. Whether it moved.
    pub fn step(&mut self, by: i32) -> bool {
        if self.files.is_empty() {
            return false;
        }
        let at = (self.at as i64 + i64::from(by)).clamp(0, self.files.len() as i64 - 1) as usize;
        let moved = at != self.at;
        self.at = at;
        moved
    }
    /// The same message's or place's files again (more of them are here now, or the keys went to
    /// another message): the one shown stays shown where it's among them.
    pub fn follow(&mut self, files: Vec<(PathBuf, Option<String>)>, at: usize) {
        let keep = self.current().map(|f| f.name.clone());
        let next = Preview::new(files, at);
        let at = keep.and_then(|n| next.files.iter().position(|f| f.name == n)).unwrap_or(next.at);
        *self = Preview { at, ..next };
    }
    /// What the current file shows as, loading it the first time it's asked for: a picture
    /// decodes off the main thread (`Image::is_ready` says when), text is read now.
    pub fn shows(&self) -> Option<Shows> {
        let file = self.current()?;
        if let Some((i, s)) = self.shown.borrow().as_ref()
            && *i == self.at
        {
            return Some(s.clone());
        }
        let s = load(file);
        *self.shown.borrow_mut() = Some((self.at, s.clone()));
        Some(s)
    }
}

/// What a file shows as: a picture Rune decodes (PNG, JPEG, GIF, WebP), UTF-8 text (plain,
/// CSV, Markdown, a log), else nothing but its facts.
fn load(file: &File) -> Shows {
    let ext = file.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let mime = file.mime.as_deref().unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    // Nothing in it: its name and "Empty", not a blank strip.
    if file.bytes == 0 {
        return Shows::Other;
    }
    let picture = matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp") || matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp");
    // By its first bytes too.
    if picture && !read_start(&file.path).is_some_and(|bytes| crate::mail::pictures::rune_may_read(&bytes)) {
        return Shows::Other;
    }
    if picture && let Some(img) = IMAGES.with_borrow(|c| c.as_ref().map(|c| c.file(&file.path, PICTURE_PT, 2.0))) {
        return Shows::Picture(img);
    }
    let text = mime.starts_with("text/plain") || matches!(mime.as_str(), "text/csv" | "text/markdown" | "text/x-log") || matches!(ext.as_str(), "txt" | "text" | "csv" | "md" | "log");
    if text && let Some((text, cut)) = read_text(&file.path) {
        return Shows::Text { text, cut };
    }
    Shows::Other
}

/// The start of a picture, with all that comes before its pixels; None when the file is larger than is shown.
/// (Read as the window draws, so no more of it.)
fn read_start(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > PICTURE_MAX {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(1024 * 1024).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The start of a text file, as UTF-8 (a stray byte becomes U+FFFD), cut at a character.
fn read_text(path: &Path) -> Option<(String, bool)> {
    use std::io::Read;
    let mut buf = Vec::new();
    std::fs::File::open(path).ok()?.take(TEXT_MAX + 1).read_to_end(&mut buf).ok()?;
    let cut = buf.len() as u64 > TEXT_MAX;
    buf.truncate(TEXT_MAX as usize);
    // Not text after all: a NUL in its start.
    if buf.iter().take(4096).any(|b| *b == 0) {
        return None;
    }
    Some((String::from_utf8_lossy(&buf).into_owned(), cut))
}
