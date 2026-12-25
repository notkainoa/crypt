//! The reader's attachments: what each file is doing (being fetched to open or save, ready,
//! saved, failed and why), the engine requests that do it, and pictures of the fetched images.
//! The engine fetches a part once into the profile's cache (`<uuid>.bin`), so the system is
//! always handed a copy under the file's own name (`named_copy`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use inbox_api::{Answer, Fault, Key, TransferProgress, TransferStage};

/// One part of one message.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Part {
    pub message: String,
    pub part: String,
}

/// Why a file is being fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    /// Hand it to the system's app for it.
    Open,
    /// Show it in Quick Look once it's here.
    Look,
    /// Copy it here (a Save dialog's answer, so replacing was already confirmed).
    Save(PathBuf),
    /// It's already on this computer: learn where, for its picture and for dragging it out.
    Peek,
}

#[derive(Clone, Debug)]
pub enum State {
    /// Asked of the engine. `ask` ties the answer to this asking (a cancelled one answers late).
    Busy { want: Want, ask: u64, request: Option<u64>, received: u64, total: Option<u64> },
    /// On this computer at `path` (the engine's cached copy). `saved`: where Save put it.
    Ready { path: PathBuf, detected: Option<String>, bytes: u64, saved: Option<PathBuf> },
    Failed { want: Want, why: Why },
}

/// Why a file couldn't be opened or saved, in the engine's typed refusals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Over the engine's 64 MiB limit.
    TooLarge,
    /// Demo mail has no bytes behind its files.
    Demo,
    /// Not on this computer and no network.
    Offline,
    /// The message or the file is gone from the server.
    Gone,
    /// The folder chosen to save into isn't there any more.
    Folder,
    /// Writing it failed (full disk, no permission).
    Disk,
    /// The account needs signing in again.
    SignIn,
    /// Anything else on the way (the server, the connection).
    Failed,
}

impl Why {
    pub fn from_fault(f: &Fault) -> Why {
        match f {
            Fault::Provider(p) if p.reason == "attachmentTooLarge" => Why::TooLarge,
            Fault::Provider(p) if p.reason == "attachmentUnavailable" => Why::Demo,
            Fault::Provider(p) if p.reason == "noSuchFolder" => Why::Folder,
            Fault::Offline => Why::Offline,
            Fault::Stale => Why::Gone,
            Fault::Storage => Why::Disk,
            Fault::AuthRequired | Fault::Credentials => Why::SignIn,
            _ => Why::Failed,
        }
    }
    /// What the row says. Whether trying again can help: `retry`.
    pub fn sentence(self) -> &'static str {
        match self {
            Why::TooLarge => "Too large to download here (over 64 MB)",
            Why::Demo => "Demo mail has no file behind it",
            Why::Offline => "Downloads when you're back online",
            Why::Gone => "No longer on the server",
            Why::Folder => "That folder isn't there anymore",
            Why::Disk => "Couldn't save the file · free some space and try again",
            Why::SignIn => "Sign in to the account again to download",
            Why::Failed => "Couldn't download · try again",
        }
    }
    pub fn retry(self) -> bool {
        matches!(self, Why::Offline | Why::Folder | Why::Disk | Why::Failed | Why::SignIn)
    }
}

/// An engine request for a file, as `backend::command` sends it.
#[derive(Clone, Debug)]
pub struct Ask {
    pub key: Key,
    pub at: Part,
    pub want: Want,
    pub ask: u64,
}

#[derive(Default)]
pub struct Files {
    states: HashMap<Part, State>,
    /// In a browser: what a file's row showed (its picture) before it was asked for again.
    shown: HashMap<Part, State>,
    queue: Vec<Ask>,
    cancel: Vec<u64>,
    serial: u64,
    /// Messages showing every one of a long list of files.
    all: HashSet<String>,
    images: Option<rune::ImageCache>,
    thumbs: RefCell<HashMap<PathBuf, rune::Image>>,
    /// Photos decoded at the reading column's size (try/conversation-flow's grid and carousel).
    photos: RefCell<HashMap<PathBuf, rune::Image>>,
    /// Inline `cid:` images decoded from memory for the prose reader.
    inline_imgs: RefCell<HashMap<String, rune::Image>>,
}

/// A message with more files than this shows the first `FEW` and a row for the rest.
pub const MANY: usize = 6;
pub const FEW: usize = 4;
/// Pictures are made for images up to this size; larger ones keep the glyph.
const THUMB_MAX: u64 = 24 * 1024 * 1024;

impl Files {
    pub fn set_images(&mut self, images: rune::ImageCache) {
        self.images = Some(images);
    }
    /// Whether any part of message `message` is being fetched for the person.
    pub fn busy_any(&self, message: &str) -> bool {
        self.states.iter().any(|(at, st)| at.message == message && matches!(st, State::Busy { want, .. } if *want != Want::Peek))
    }
    pub fn state(&self, message: &str, part: &str) -> Option<&State> {
        self.states.get(&Part { message: message.to_owned(), part: part.to_owned() })
    }
    /// What a file's picture is read from: the file itself, or in a browser what its row showed
    /// before it was asked for again.
    pub fn picture(&self, message: &str, part: &str) -> Option<&State> {
        let at = Part { message: message.to_owned(), part: part.to_owned() };
        match self.states.get(&at) {
            Some(st @ State::Ready { .. }) => Some(st),
            _ => self.shown.get(&at),
        }
    }
    pub fn shows_all(&self, message: &str) -> bool {
        self.all.contains(message)
    }
    pub fn toggle_all(&mut self, message: &str) {
        if !self.all.remove(message) {
            self.all.insert(message.to_owned());
        }
    }
    /// Fetches `at` for `want` unless it's already on its way for the same.
    pub fn want(&mut self, key: &Key, at: Part, want: Want) {
        if let Some(State::Busy { want: w, .. }) = self.states.get_mut(&at) {
            // A quiet look-up becomes the person's Open or Save; anything else is already going.
            if *w == Want::Peek && want != Want::Peek {
                *w = want;
            }
            return;
        }
        self.serial += 1;
        let ask = self.serial;
        let old = self.states.insert(at.clone(), State::Busy { want: want.clone(), ask, request: None, received: 0, total: None });
        if cfg!(target_arch = "wasm32")
            && let Some(old @ State::Ready { .. }) = old
        {
            self.shown.insert(at.clone(), old);
        }
        self.queue.push(Ask { key: key.clone(), at, want, ask });
    }
    /// A file the engine already has: where it is, quietly (its picture, dragging it out).
    pub fn peek(&mut self, key: &Key, message: &str, part: &str) {
        let at = Part { message: message.to_owned(), part: part.to_owned() };
        if !self.states.contains_key(&at) {
            self.want(key, at, Want::Peek);
        }
    }
    pub fn cancel(&mut self, at: &Part) {
        if let Some(State::Busy { request, .. }) = self.states.remove(at)
            && let Some(r) = request
        {
            self.cancel.push(r);
        }
    }
    /// What to send the engine: fetches, then cancels by request ID.
    pub fn take(&mut self) -> (Vec<Ask>, Vec<u64>) {
        (std::mem::take(&mut self.queue), std::mem::take(&mut self.cancel))
    }
    /// The engine took this asking as `request`.
    pub fn sent(&mut self, a: &Ask, request: u64) {
        match self.states.get_mut(&a.at) {
            Some(State::Busy { ask, request: r, .. }) if *ask == a.ask => *r = Some(request),
            // Cancelled before it was sent: stop it now.
            _ => self.cancel.push(request),
        }
    }
    /// The engine couldn't take it (at capacity): ask again on the next frame.
    pub fn unsent(&mut self, a: Ask) {
        if matches!(self.states.get(&a.at), Some(State::Busy { ask, .. }) if *ask == a.ask) {
            self.queue.push(a);
        }
    }
    pub fn progress(&mut self, p: &TransferProgress) -> bool {
        for s in self.states.values_mut() {
            if let State::Busy { request: Some(r), received, total, .. } = s
                && *r == p.request
            {
                if p.stage == TransferStage::Fetching || p.stage == TransferStage::Cached {
                    *received = p.received;
                    *total = p.total.or(*total);
                }
                return true;
            }
        }
        false
    }
    /// The engine's answer. Returns the file to hand the system when the person asked to open it
    /// (`.2`: in Quick Look).
    pub fn answer(&mut self, a: Ask, result: Result<Answer, Fault>) -> Option<(PathBuf, Option<String>, bool)> {
        let Some(State::Busy { ask, want, .. }) = self.states.get(&a.at) else { return None };
        if *ask != a.ask {
            return None;
        }
        let want = want.clone();
        match result {
            // A browser is given an address that answers once: what was asked for takes it, and the
            // file's row keeps the picture it had (or asks for its own).
            Ok(Answer::Attachment(f)) if cfg!(target_arch = "wasm32") && want != Want::Peek => {
                match self.shown.remove(&a.at) {
                    Some(old) => self.states.insert(a.at, old),
                    None => self.states.remove(&a.at),
                };
                Some((f.path, f.detected.or(Some(f.mime)), false))
            }
            Ok(Answer::Attachment(f)) => {
                let saved = f.saved_to.clone().or(match self.states.get(&a.at) {
                    Some(State::Ready { saved, .. }) => saved.clone(),
                    _ => None,
                });
                self.states.insert(a.at, State::Ready { path: f.path.clone(), detected: f.detected.clone(), bytes: f.bytes, saved });
                // The type it is: what its bytes say, else what it was sent as.
                matches!(want, Want::Open | Want::Look).then(|| (f.path, f.detected.or(Some(f.mime)), want == Want::Look))
            }
            Err(f) if want == Want::Peek => {
                // A quiet look-up that failed says nothing; the row stays as it was.
                let _ = f;
                self.states.remove(&a.at);
                None
            }
            Err(f) => {
                self.states.insert(a.at, State::Failed { want, why: Why::from_fault(&f) });
                None
            }
            Ok(_) => {
                self.states.insert(a.at, State::Failed { want, why: Why::Failed });
                None
            }
        }
    }
    /// How many decoded pictures are ready: it changes when one finishes decoding, so a view that
    /// keeps its rows (the attachment browser's) knows to draw them again.
    pub fn pictures_ready(&self) -> usize {
        self.thumbs.borrow().values().filter(|i| i.is_ready()).count()
    }
    /// A fetched photo decoded large enough to fill the reading column (`PHOTO_PT`), and its size
    /// in pixels; the same limits as `thumb`.
    pub fn photo(&self, path: &Path, mime: &str, bytes: u64) -> Option<(rune::Pixels, [f32; 2])> {
        let m = mime.to_ascii_lowercase();
        if !matches!(m.as_str(), "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp") || bytes > THUMB_MAX || bytes == 0 {
            return None;
        }
        let images = self.images.as_ref()?;
        let mut photos = self.photos.borrow_mut();
        if photos.len() >= THUMBS_KEPT && !photos.contains_key(path) {
            photos.clear();
        }
        let img = photos.entry(path.to_owned()).or_insert_with(|| images.file(path, PHOTO_PT, 2.0));
        if !img.is_ready() {
            return None;
        }
        let [w, h] = img.size()?;
        (w > 0 && h > 0).then(|| (img.pixels().clone(), [w as f32, h as f32]))
    }
    /// An inline `cid:` image decoded from in-memory bytes, and its natural size in pixels.
    pub fn inline_image(&self, key: &str, mime: &str, bytes: &[u8]) -> Option<(rune::Pixels, [f32; 2])> {
        if bytes.is_empty() || bytes.len() as u64 > THUMB_MAX {
            return None;
        }
        let m = mime.to_ascii_lowercase();
        let svg = m.starts_with("image/svg");
        if !svg && !matches!(m.as_str(), "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp" | "image/bmp") {
            return None;
        }
        let images = self.images.as_ref()?;
        let mut cache = self.inline_imgs.borrow_mut();
        if cache.len() >= THUMBS_KEPT && !cache.contains_key(key) {
            cache.clear();
        }
        let img = cache.entry(key.to_owned()).or_insert_with(|| if svg { images.svg(bytes.to_vec(), 240.0, 2.0) } else { images.load(bytes.to_vec()) });
        if !img.is_ready() {
            return None;
        }
        let [w, h] = img.size()?;
        (w > 0 && h > 0).then(|| (img.pixels().clone(), [w as f32, h as f32]))
    }
    /// How many large photos and inline prose images are decoded: the reader draws again when one lands.
    pub fn photos_ready(&self) -> usize {
        self.photos.borrow().values().filter(|i| i.is_ready()).count()
            + self.inline_imgs.borrow().values().filter(|i| i.is_ready()).count()
    }
    /// The picture of a fetched image, once decoded (at `PREVIEW_PT`, large enough to recognise
    /// in a file's preview), and its size in pixels. At most `THUMBS_KEPT` are kept decoded.
    pub fn thumb(&self, path: &Path, mime: &str, bytes: u64) -> Option<(rune::Pixels, [f32; 2])> {
        let m = mime.to_ascii_lowercase();
        if !matches!(m.as_str(), "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp") || bytes > THUMB_MAX || bytes == 0 {
            return None;
        }
        let images = self.images.as_ref()?;
        let mut thumbs = self.thumbs.borrow_mut();
        if thumbs.len() >= THUMBS_KEPT && !thumbs.contains_key(path) {
            thumbs.clear();
        }
        let img = thumbs.entry(path.to_owned()).or_insert_with(|| images.file(path, PREVIEW_PT, 2.0));
        if !img.is_ready() {
            return None;
        }
        let [w, h] = img.size()?;
        (w > 0 && h > 0).then(|| (img.pixels().clone(), [w as f32, h as f32]))
    }
}

/// A file the system would render with a web view (HTML, XHTML, SVG, XML, a web archive, a saved
/// message, an internet shortcut): Quick Look would load its remote pictures and styles in the
/// app's own process, which the picture blocking exists to prevent. Judged by the declared type,
/// the name, the type its bytes were found to be, and its first bytes: any one saying so is enough.
fn web_like_inner(mime: &str, name: &str, detected: Option<&str>, path: Option<&std::path::Path>) -> bool {
    const TYPES: [&str; 17] = ["text/html", "application/xhtml", "image/svg", "text/xml", "application/xml", "application/x-webarchive", "message/rfc822", "multipart/related", "application/x-mimearchive", "application/x-url", "text/x-url", "application/internet-shortcut", "application/x-mswinurl", "text/uri-list", "application/rss", "application/atom", "application/xslt"];
    const NAMES: [&str; 21] = ["html", "htm", "xhtml", "xht", "shtml", "shtm", "svg", "svgz", "xml", "xsl", "xslt", "webarchive", "mht", "mhtml", "eml", "emlx", "webloc", "url", "inetloc", "rss", "atom"];
    let typed = |t: &str| {
        let t = t.trim().to_ascii_lowercase();
        TYPES.iter().any(|w| t.starts_with(w)) || t.split(';').next().is_some_and(|base| base.ends_with("+xml"))
    };
    if typed(mime) || detected.is_some_and(typed) {
        return true;
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.trim().to_ascii_lowercase()).unwrap_or_default();
    if NAMES.contains(&ext.as_str()) {
        return true;
    }
    // Its first bytes, when they're here: a .txt that is a web page is a web page.
    let Some(path) = path else { return false };
    let mut head = [0u8; 1024];
    let n = std::fs::File::open(path).and_then(|mut f| std::io::Read::read(&mut f, &mut head)).unwrap_or(0);
    let text = String::from_utf8_lossy(&head[..n]).trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']).to_ascii_lowercase();
    ["<!doctype html", "<html", "<svg", "<?xml", "<head", "<body", "<!--", "<script", "<iframe", "<meta", "<link", "<img", "<style"].iter().any(|w| text.starts_with(w)) || text.contains("<html") || text.contains("<svg")
}

/// A web page or drawing a browser would show as a page (HTML, XHTML, SVG), by its type, name,
/// sniffed type or first bytes: opening one asks first (an attached page can look like any
/// site's sign-in). The rest of `web_like` (XML, a saved message, a web archive) opens on a
/// press without asking.
fn page_like_inner(mime: &str, name: &str, detected: Option<&str>, path: Option<&std::path::Path>) -> bool {
    let typed = |t: &str| {
        let t = t.trim().to_ascii_lowercase();
        ["text/html", "application/xhtml", "image/svg", "application/x-webarchive", "application/x-mimearchive", "multipart/related"].iter().any(|w| t.starts_with(w))
    };
    if typed(mime) || detected.is_some_and(typed) {
        return true;
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.trim().to_ascii_lowercase()).unwrap_or_default();
    // A web archive is a whole page as a browser shows it, so it asks too.
    if ["html", "htm", "xhtml", "xht", "shtml", "shtm", "svg", "svgz", "webarchive", "mht", "mhtml"].contains(&ext.as_str()) {
        return true;
    }
    let Some(path) = path else { return false };
    let mut head = [0u8; 1024];
    let n = std::fs::File::open(path).and_then(|mut f| std::io::Read::read(&mut f, &mut head)).unwrap_or(0);
    let text = String::from_utf8_lossy(&head[..n]).trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']).to_ascii_lowercase();
    ["<!doctype html", "<html", "<svg", "<head", "<body", "<script", "<iframe", "<meta"].iter().any(|w| text.starts_with(w)) || text.contains("<html") || text.contains("<svg")
}

pub fn copy_name(name: &str, detected: Option<&str>) -> String {
    // A sender's name and type, judged inside the person's own actions: a panic here costs the
    // safe answer, never the app (mail::shield).
    crate::mail::shield::quietly("files", || copy_name_inner(name, detected)).unwrap_or_else(|| "attachment".to_owned())
}

pub fn web_like(mime: &str, name: &str, detected: Option<&str>, path: Option<&std::path::Path>) -> bool {
    // A sender's name and type, judged inside the person's own actions: a panic here costs the
    // safe answer, never the app (mail::shield).
    crate::mail::shield::quietly("files", || web_like_inner(mime, name, detected, path)).unwrap_or_else(|| true)
}

pub fn page_like(mime: &str, name: &str, detected: Option<&str>, path: Option<&std::path::Path>) -> bool {
    // A sender's name and type, judged inside the person's own actions: a panic here costs the
    // safe answer, never the app (mail::shield).
    crate::mail::shield::quietly("files", || page_like_inner(mime, name, detected, path)).unwrap_or_else(|| true)
}

pub fn quick_look_ok(name: &str, mime: &str, detected: Option<&str>, path: Option<&Path>) -> bool {
    // A sender's name and type, judged inside the person's own actions: a panic here costs the
    // safe answer, never the app (mail::shield).
    crate::mail::shield::quietly("files", || quick_look_ok_inner(name, mime, detected, path)).unwrap_or_else(|| false)
}

/// What a press on a file does, with the file's bytes at `path` when they're here: the reader's
/// decision, made again by the attachment browser with the same facts and the same words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hand {
    /// Hand it to the system's app for it (a page once the person has said yes).
    Open,
    /// A shortcut, Outlook's wrapper or a program: Save it; opening one follows its address, or
    /// runs it.
    Save,
    /// A page a browser would show: ask first.
    Ask,
    /// Quick Look may show it.
    Look,
    /// Not a kind the system's panel draws: Inbox's own preview of its kind, name and size.
    Show,
    /// Web content, shortcuts and programs open nothing from Space.
    Nothing,
}

pub fn hand(name: &str, mime: &str, detected: Option<&str>, path: Option<&Path>, look: bool, trusted: bool) -> Hand {
    // A sender's name and type, judged inside the person's own actions: a panic here costs the
    // safe answer, never the app (mail::shield).
    crate::mail::shield::quietly("files", || hand_inner(name, mime, detected, path, look, trusted)).unwrap_or(if look { Hand::Nothing } else { Hand::Ask })
}

/// `look`: Space (Quick Look) rather than Return (open it); `trusted`: the person said Open to
/// this page already. A page asks once; web content and shortcuts never reach Quick Look; what
/// the panel wouldn't draw is Inbox's own preview.
fn hand_inner(name: &str, mime: &str, detected: Option<&str>, path: Option<&Path>, look: bool, trusted: bool) -> Hand {
    let copy = copy_name(name, detected);
    // What would run is saved, never opened, and never drawn as if it were something to read. Its own
    // first bytes count too, for a file fetched before its type was looked at.
    let runs = program(name, mime, detected).is_some() || path.is_some_and(runs_at);
    if !look && runs {
        return Hand::Save;
    }
    if look {
        if runs || shortcut(name, mime) || web_like(mime, name, detected, path) || web_like("", &copy, detected, None) {
            return Hand::Nothing;
        }
        // Outlook's wrapper opens in nothing: Space saves it, as Return does (never a preview).
        if outlook_wrapper(name, mime) {
            return Hand::Save;
        }
        return if quick_look_ok(name, mime, detected, path) { Hand::Look } else { Hand::Show };
    }
    if !trusted && (page_like(mime, name, detected, path) || page_like("", &copy, detected, None)) {
        return Hand::Ask;
    }
    if shortcut(name, mime) || outlook_wrapper(name, mime) {
        return Hand::Save;
    }
    Hand::Open
}

/// A file that would run something if it were opened, in a word (inbox_core::program): "program",
/// "installer", "script", "disk image".
pub fn program(name: &str, mime: &str, detected: Option<&str>) -> Option<&'static str> {
    inbox_core::program::program(name, mime, detected).or_else(|| inbox_core::program::program(&safe_file_name(name), mime, detected))
}

/// Whether the file at `path` begins as a program does.
fn runs_at(path: &Path) -> bool {
    let mut head = [0u8; 512];
    let n = std::fs::File::open(path).and_then(|mut f| std::io::Read::read(&mut f, &mut head)).unwrap_or(0);
    inbox_core::program::runs(&head[..n])
}

/// What a file's row says of a program: that it is one, and when its name looks like a document's,
/// that it isn't that.
pub fn program_words(name: &str, what: &str) -> String {
    if inbox_core::program::poses(name) {
        let a = if what.starts_with('i') { "An" } else { "A" };
        format!("{a} {what}, not a document")
    } else {
        let mut c = what.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
    }
}

pub fn shortcut(name: &str, mime: &str) -> bool {
    // A sender's name and type, judged inside the person's own actions: a panic here costs the
    // safe answer, never the app (mail::shield).
    crate::mail::shield::quietly("files", || shortcut_inner(name, mime)).unwrap_or_else(|| true)
}

/// Outlook's own wrapper of a message's files and formatting (TNEF, winmail.dat): nothing on
/// a Mac opens it, and Inbox doesn't unpack it. Saved, never opened.
pub fn outlook_wrapper(name: &str, mime: &str) -> bool {
    let m = mime.trim().to_ascii_lowercase();
    m.starts_with("application/ms-tnef") || m.starts_with("application/vnd.ms-tnef") || name.trim().eq_ignore_ascii_case("winmail.dat")
}

/// A signature part (S/MIME's smime.p7s, OpenPGP's signature.asc): proof of who sent it, not a
/// file a person wants to see. Inbox doesn't check it.
pub fn signature_part(name: &str, mime: &str) -> Option<&'static str> {
    let m = mime.trim().to_ascii_lowercase();
    let n = name.trim().to_ascii_lowercase();
    if m.starts_with("application/pkcs7-signature") || m.starts_with("application/x-pkcs7-signature") || n == "smime.p7s" {
        Some("S/MIME")
    } else if m.starts_with("application/pgp-signature") {
        Some("OpenPGP")
    } else {
        None
    }
}

/// The size a fetched picture is decoded at for its preview (points, at 2x).
pub const PREVIEW_PT: f32 = 120.0;
/// A photo in the reading column's grid or carousel is decoded this large (points).
pub const PHOTO_PT: f32 = 680.0;
/// Photos from people are fetched by themselves (the variations) up to this size each.
pub const PHOTO_MAX: u64 = 16 * 1024 * 1024;

/// What Quick Look may show: kinds its system viewers draw without loading anything (documents,
/// plain pictures, plain text, sound and video). Everything else (web pages, SVG, Office files,
/// text clippings, contact cards, archives…) shows in Inbox's own preview (files::hand).
const LOOKABLE: [&str; 24] = ["pdf", "png", "jpg", "jpeg", "gif", "webp", "heic", "heif", "tif", "tiff", "bmp", "txt", "text", "log", "md", "csv", "mp3", "m4a", "aac", "wav", "mp4", "mov", "m4v", "aiff"];

/// Whether a file at `path` (the copy the panel would be handed, or the cached file with the
/// copy's name) may go to Quick Look: its copy's extension is one it draws safely, and nothing
/// about it is web content (`web_like`).
fn quick_look_ok_inner(name: &str, mime: &str, detected: Option<&str>, path: Option<&Path>) -> bool {
    let shown = copy_name(name, detected);
    let ext = shown.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    LOOKABLE.contains(&ext.as_str()) && !web_like(mime, name, detected, path) && !web_like(mime, &shown, detected, None)
}

/// The copy itself, by its real name (the app's last look before the panel).
pub fn quick_look_copy_ok(copy: &Path) -> bool {
    let name = copy.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    LOOKABLE.contains(&ext.as_str()) && !web_like("", &name, None, Some(copy))
}

/// An internet shortcut (.webloc, .url, .inetloc, .fileloc): opening it follows whatever address
/// is inside, in any scheme. Never handed to the system's opener; Save instead.
fn shortcut_inner(name: &str, mime: &str) -> bool {
    let ext = safe_file_name(name).rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "webloc" | "url" | "inetloc" | "fileloc") || {
        let t = mime.trim().to_ascii_lowercase();
        ["application/x-url", "text/x-url", "application/internet-shortcut", "application/x-mswinurl", "wwwserver/redirection"].iter().any(|w| t.starts_with(w))
    }
}
/// Decoded previews kept at once (each about 230 KB at 2x); past it they decode again as shown.
const THUMBS_KEPT: usize = 48;

/// Forwarded messages and invitations up to this size are fetched as their message shows, so
/// the engine can say what they are (`FileInfo.calendar`, `FileInfo.message`).
pub const FACTS_MAX: u64 = 512 * 1024;

/// A file that is something mail knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    /// A whole message (message/rfc822, .eml): a forwarded message.
    Message,
    /// A calendar file (text/calendar, .ics): an invitation.
    Event,
    Other,
}

pub fn special(mime: &str, name: &str) -> Special {
    let m = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if m == "message/rfc822" || m == "message/global" || ext == "eml" {
        Special::Message
    } else if m == "text/calendar" || m == "application/ics" || ext == "ics" || ext == "ical" {
        Special::Event
    } else {
        Special::Other
    }
}


/// RFC 2047 encoded words (=?utf-8?Q?…?=, =?…?B?…?=) as text; space between two is dropped.
pub fn decode_words(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    let mut last_encoded = false;
    while let Some(i) = rest.find("=?") {
        let (before, after) = rest.split_at(i);
        let decoded = (|| {
            let body = &after[2..];
            let (charset, body) = body.split_once('?')?;
            let (enc, body) = body.split_once('?')?;
            let end = body.find("?=")?;
            let data = &body[..end];
            let bytes = match enc.to_ascii_uppercase().as_str() {
                "Q" => q_decode(data),
                "B" => b64(data)?,
                _ => return None,
            };
            let text = if charset.to_ascii_lowercase().starts_with("utf") { String::from_utf8_lossy(&bytes).into_owned() } else { bytes.iter().map(|&b| b as char).collect() };
            Some((text, 2 + charset.len() + 1 + enc.len() + 1 + end + 2))
        })();
        match decoded {
            Some((text, used)) => {
                if !(last_encoded && before.trim().is_empty()) {
                    out.push_str(before);
                }
                out.push_str(&text);
                rest = &after[used..];
                last_encoded = true;
            }
            None => {
                out.push_str(before);
                out.push_str("=?");
                rest = &after[2..];
                last_encoded = false;
            }
        }
    }
    out.push_str(rest);
    out
}

fn q_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'_' => out.push(b' '),
            b'=' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'='),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

fn b64(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        acc = (acc << 6) | val(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// A part ID as runs of words and numbers, so "2" sorts before "10" and "f9" before "f10".
pub fn part_order(id: &str) -> Vec<(bool, String, u64)> {
    let mut out: Vec<(bool, String, u64)> = Vec::new();
    for c in id.chars() {
        let digit = c.is_ascii_digit();
        match out.last_mut() {
            Some((d, s, _)) if *d == digit => s.push(c),
            _ => out.push((digit, c.to_string(), 0)),
        }
    }
    for (d, s, n) in &mut out {
        if *d {
            *n = s.parse().unwrap_or(u64::MAX);
            s.clear();
        }
    }
    out
}

/// A name every filesystem takes, for Open, Save and dragging out: no folder separators, colons
/// or control or direction-changing characters, not hidden (no leading dot), not a name Windows
/// keeps for devices, no trailing dots or spaces, at most 200 bytes with its extension kept.
pub fn safe_file_name(name: &str) -> String {
    let mut n: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}' => ' ',
            c => c,
        })
        .collect();
    n = n.split_whitespace().collect::<Vec<_>>().join(" ");
    n = n.trim_start_matches(['.', ' ', '-']).trim_end_matches(['.', ' ']).to_owned();
    if n.is_empty() {
        n = "attachment".to_owned();
    }
    let stem = n.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        n = format!("_{n}");
    }
    const MAX: usize = 200;
    if n.len() > MAX {
        let (stem, ext) = match n.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() && e.len() <= 10 => (s.to_owned(), format!(".{e}")),
            _ => (n.clone(), String::new()),
        };
        let mut cut = MAX - ext.len();
        while !stem.is_char_boundary(cut) {
            cut -= 1;
        }
        n = format!("{}{ext}", stem[..cut].trim_end());
    }
    n
}

/// The file the system is handed, to open or to take in a drag: a read-only copy of the
/// engine's cached bytes under the file's own name (with the extension its bytes call for when
/// the name says another type), in a folder of its own in the temporary folder, marked as
/// downloaded so the system checks it before anything runs it.
/// The name a copy of an attachment gets (`named_copy`): its own made safe, with the extension
/// of the type it really is when its name says another or none.
fn copy_name_inner(name: &str, detected: Option<&str>) -> String {
    let mut name = safe_file_name(name);
    // The type the file is (what its bytes say, else what it was sent as) names its extension
    // when the name's says another type or none: "lies.jpg" that's a PDF opens as lies.jpg.pdf.
    let lower = name.to_ascii_lowercase();
    let named = lower.rsplit_once('.').map(|(_, e)| e.to_owned()).filter(|e| type_of_extension(e).is_some());
    if let Some(ext) = detected.and_then(extension_for)
        && !matches!(&named, Some(e) if same_type(e, ext))
        && (named.is_some() || !lower.contains('.'))
    {
        // A made-up ".bin" gives way; a sender's own extension stays, so the name still shows it.
        if name.to_ascii_lowercase().ends_with(".bin") {
            name.truncate(name.len() - 4);
        }
        name = safe_file_name(&format!("{name}.{ext}"));
    }
    name
}

pub fn named_copy(cached: &Path, name: &str, detected: Option<&str>) -> Option<PathBuf> {
    let name = copy_name(name, detected);
    let dir = std::env::temp_dir().join("inbox-attachments").join(uuid_like());
    std::fs::create_dir_all(&dir).ok()?;
    let to = dir.join(name);
    // A copy, not a link: the engine's cached file keeps its own mode and marks.
    std::fs::copy(cached, &to).ok()?;
    quarantine(&to);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o444));
    }
    Some(to)
}

/// Marked as having come from elsewhere, as the system's browser marks a download.
pub fn quarantine(file: &Path) {
    #[cfg(target_os = "macos")]
    {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _marked = std::process::Command::new("/usr/bin/xattr").arg("-w").arg("com.apple.quarantine").arg(format!("0081;{stamp:x};Aplos Mail;")).arg(file).status();
    }
    // Windows' equivalent: the Zone.Identifier stream, so the system checks it before it runs.
    #[cfg(target_os = "windows")]
    inbox_platform::mark_downloaded(file);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = file;
}

/// Where a file fetched from another Mac is put: a folder of its own, under a plain name.
#[cfg(not(target_arch = "wasm32"))]
pub fn fetched_to() -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("inbox-attachments").join(uuid_like());
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join("part.bin"))
}

fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = uuid_time();
    format!("{}-{:x}-{}", std::process::id(), t, N.fetch_add(1, Ordering::Relaxed))
}

/// Time for a name nothing else has: the system's clock here, the page's in a browser (std's clock
/// is not implemented there and panics).
#[cfg(not(target_arch = "wasm32"))]
fn uuid_time() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}
#[cfg(target_arch = "wasm32")]
fn uuid_time() -> u128 {
    (js_sys::Date::now() * 1_000_000.0) as u128
}

/// The type an extension names, for the ones `extension_for` knows.
fn type_of_extension(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "zip" => "application/zip",
        "html" | "htm" => "text/html",
        "ics" => "text/calendar",
        _ => return None,
    })
}

fn same_type(named: &str, ext: &str) -> bool {
    type_of_extension(named).is_some_and(|t| type_of_extension(ext) == Some(t))
}

/// The usual extension for a type the bytes were found to be.
fn extension_for(mime: &str) -> Option<&'static str> {
    Some(match mime.split(';').next()?.trim().to_ascii_lowercase().as_str() {
        "application/pdf" => "pdf",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "application/zip" => "zip",
        "text/html" => "html",
        "text/calendar" => "ics",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_saved_and_never_opened_or_shown() {
        for (name, mime, bytes) in [("invoice.pdf.exe", "application/pdf", None), ("invoice.pdf", "application/pdf", Some("application/x-executable")), ("Zoom.dmg", "application/octet-stream", None)] {
            // Not even once the person has said Open to it.
            assert_eq!(hand(name, mime, bytes, None, false, true), Hand::Save, "{name}");
            assert_eq!(hand(name, mime, bytes, None, true, false), Hand::Nothing, "{name}");
        }
        assert_eq!(hand("invoice.pdf", "application/pdf", Some("application/pdf"), None, false, false), Hand::Open);
        // A program called a document and sent as one, its type not looked at when it was fetched.
        let at = std::env::temp_dir().join(format!("aplos-posing-{}", std::process::id()));
        std::fs::write(&at, b"MZ\x90\0\x03\0\0\0").expect("a file");
        assert_eq!(hand("Statement.pdf", "application/pdf", None, Some(&at), false, false), Hand::Save);
        std::fs::write(&at, b"%PDF-1.7\n").expect("a file");
        assert_eq!(hand("Statement.pdf", "application/pdf", None, Some(&at), false, false), Hand::Open);
        let _gone = std::fs::remove_file(&at);
        assert_eq!(program_words("invoice.pdf.exe", "program"), "A program, not a document");
        assert_eq!(program_words("Zoom.dmg", "disk image"), "Disk image");
    }
}
