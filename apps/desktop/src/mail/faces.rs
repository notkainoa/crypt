//! A person's picture beside their name in a conversation's turns (parts/thread/turns.rs). In
//! order:
//! - the picture the person keeps for them in Contacts (macOS's own address book, read on
//!   this Mac once Settings › Pictures › From Contacts is on and macOS allowed it; macOS is
//!   asked then, never at launch);
//! - a brand's own logo for the brand's own domains (the logos the app already draws);
//! - the domain's BIMI logo (DNS `default._bimi.<domain>`, its SVG), once per domain, never
//!   for a mailbox provider's domain (its people aren't the provider);
//! - Gravatar, only when Settings turns it on (off by default: asking tells Gravatar whose
//!   mail is read);
//! - else nothing, and the turn draws the person's initials on their colour.
//!
//! Lookups that leave the app run on a thread of their own, wake the window when they find a picture,
//! and happen once per address or domain a run. They run only in a window on the person's own
//! profile: never in tests or tooling runs (which name a profile or a folder of their own). The
//! demo's people have their own book (`DEMO_*`), so the demo never reads Contacts or the network.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};

use crate::mail::Mail;
use crate::parts::mark::Provider;

pub use inbox_mac::ContactsAccess;

/// What stands for a person.
pub enum Face {
    /// A picture (Contacts, BIMI, Gravatar, the demo's), decoded, and its size in pixels.
    Picture(rune::Pixels, [f32; 2]),
    /// A brand's own logo, as the app draws it.
    Brand(Provider),
    /// Nothing (yet): initials.
    Initials,
}

/// The demo's address book: an invented picture for one of its people.
const DEMO_PICTURES: [(&str, &[u8]); 1] = [("mira@castellbakehouse.example", include_bytes!("../../assets/demo/mira.jpg"))];
/// The demo's BIMI logos: an invented one for one of its companies.
const DEMO_BIMI: [(&str, &str); 1] = [(
    "wrenandfox.example",
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" fill="#24483a"/><path d="M14 22 L22 44 L28 30 L32 40 L36 30 L42 44 L50 22" fill="none" stroke="#f1e6cc" stroke-width="4.5" stroke-linejoin="round" stroke-linecap="round"/><circle cx="32" cy="17" r="3.2" fill="#e08a45"/></svg>"##,
)];

enum Slot {
    Looking,
    Found(rune::Image),
    Nothing,
}

enum Job {
    Contacts(String),
    Bimi(String),
    Gravatar(String),
}

thread_local! {
    static SLOTS: RefCell<HashMap<String, Slot>> = RefCell::new(HashMap::new());
    static IMAGES: RefCell<Option<rune::ImageCache>> = const { RefCell::new(None) };
}
static WAKER: Mutex<Option<rune::Waker>> = Mutex::new(None);
/// A lookup's key and what it found: the bytes, and whether they're SVG.
type Found = (String, Option<(Vec<u8>, bool)>);
static DONE: Mutex<Vec<Found>> = Mutex::new(Vec::new());
static JOBS: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
static REV: AtomicU64 = AtomicU64::new(0);

/// The window's waker, for pictures that decode or arrive later (app::setup).
pub fn setup(waker: rune::Waker) {
    IMAGES.with_borrow_mut(|c| *c = Some(rune::ImageCache::new(waker.clone())));
    if let Ok(mut w) = WAKER.lock() {
        *w = Some(waker);
    }
}

fn wake() {
    REV.fetch_add(1, Ordering::Relaxed);
    if let Some(w) = WAKER.lock().ok().and_then(|w| w.clone()) {
        w();
    }
}

/// Part of the reader's version: a picture arrived or finished decoding.
pub fn revision() -> u64 {
    let ready = SLOTS.with_borrow(|s| s.values().filter(|x| matches!(x, Slot::Found(i) if i.is_ready())).count());
    REV.load(Ordering::Relaxed) + ready as u64 * 1_000_003
}

/// Whether macOS lets the app read Contacts.
pub fn contacts_access() -> ContactsAccess {
    inbox_mac::contacts_access()
}

/// Settings › Pictures › From Contacts turned on: macOS asks the person, once.
pub fn ask_contacts() {
    if inbox_mac::contacts_access() == ContactsAccess::NotAsked {
        inbox_mac::ask_contacts_access(|_| wake());
    }
}

/// Lookups that leave the app: a window on the person's own profile only (tests and tooling runs,
/// which name a profile or a folder of their own, never).
fn live() -> bool {
    !cfg!(any(test, target_arch = "wasm32")) && std::env::var_os("INBOX_PROFILE").is_none() && std::env::var_os("RUNE_DIRS_ROOT").is_none()
}

/// A brand's own domains, whose senders show its logo.
fn brand(domain: &str) -> Option<Provider> {
    let under = |d: &str| domain == d || domain.ends_with(&format!(".{d}"));
    if under("google.com") {
        Some(Provider::Google)
    } else if under("microsoft.com") || under("microsoftonline.com") {
        Some(Provider::Microsoft)
    } else if under("apple.com") {
        Some(Provider::Apple)
    } else if domain.ends_with(".yahoo.com") || under("yahooinc.com") {
        Some(Provider::Yahoo)
    } else {
        None
    }
}

/// A domain worth asking for its BIMI logo: not a mailbox provider's (its people aren't the
/// provider) and not a name that can't be on the internet.
fn bimi_domain(domain: &str) -> bool {
    const PEOPLE: [&str; 24] = ["gmail.com", "googlemail.com", "outlook.com", "hotmail.com", "live.com", "msn.com", "icloud.com", "me.com", "mac.com", "yahoo.com", "ymail.com", "aol.com", "proton.me", "protonmail.com", "pm.me", "gmx.com", "gmx.de", "gmx.net", "web.de", "hey.com", "fastmail.com", "zoho.com", "yandex.ru", "mail.ru"];
    let tld = domain.rsplit('.').next().unwrap_or_default();
    domain.contains('.') && !PEOPLE.contains(&domain) && !matches!(tld, "example" | "invalid" | "test" | "localhost" | "local")
}

fn images<T>(f: impl FnOnce(&rune::ImageCache) -> T) -> Option<T> {
    IMAGES.with_borrow(|c| c.as_ref().map(f))
}

/// What came back from the lookups since the last frame, decoded into their slots.
fn drain() {
    let done: Vec<_> = DONE.lock().map(|mut d| std::mem::take(&mut *d)).unwrap_or_default();
    for (key, got) in done {
        let slot = match got {
            Some((bytes, true)) => images(|c| c.svg(bytes, 40.0, 2.0)).map_or(Slot::Nothing, Slot::Found),
            Some((bytes, false)) => images(|c| c.load(bytes)).map_or(Slot::Nothing, Slot::Found),
            None => Slot::Nothing,
        };
        SLOTS.with_borrow_mut(|s| s.insert(key, slot));
    }
}

/// The slot for `key`, starting `start` the first time it's asked for.
fn slot(key: &str, start: impl FnOnce() -> Slot) -> Option<(rune::Pixels, [f32; 2])> {
    SLOTS.with_borrow_mut(|s| {
        let slot = s.entry(key.to_owned()).or_insert_with(start);
        match slot {
            Slot::Found(img) if img.error().is_none() && img.is_ready() => img.size().map(|[w, h]| (img.pixels().clone(), [w as f32, h as f32])),
            _ => None,
        }
    })
}

/// A lookup ended with `got`. Only a picture wakes the window: initials stand while it's looked
/// for and when there is none, so an empty answer waits for the next draw.
fn landed(key: String, got: Option<(Vec<u8>, bool)>) {
    let found = got.is_some();
    if let Ok(mut d) = DONE.lock() {
        d.push((key, got));
    }
    if found {
        wake();
    }
}

fn ask(job: Job) -> Slot {
    let jobs = JOBS.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let _worker = std::thread::Builder::new().name("faces".into()).spawn(move || {
            while let Ok(job) = rx.recv() {
                let (key, got) = match job {
                    Job::Contacts(a) => (format!("c:{a}"), inbox_mac::contact_picture(&a).map(|b| (b, false))),
                    Job::Bimi(d) => (format!("b:{d}"), net::bimi(&d).map(|b| (b, true))),
                    Job::Gravatar(a) => (format!("g:{a}"), net::gravatar(&a).map(|b| (b, false))),
                };
                landed(key, got);
            }
        });
        Mutex::new(tx)
    });
    match jobs.lock().ok().map(|tx| tx.send(job)) {
        Some(Ok(())) => Slot::Looking,
        _ => Slot::Nothing,
    }
}

/// What stands for `address` (of a message in `account`): the first picture there is, in the
/// module's order, else the brand's logo, else initials.
pub fn face(mail: &Mail, account: &str, address: &str) -> Face {
    let a = address.trim().to_lowercase();
    let Some((_, domain)) = a.rsplit_once('@') else { return Face::Initials };
    let domain = domain.trim_end_matches('.').to_owned();
    drain();
    let demo = mail.is_demo(account);
    let settings = mail.settings();
    // Contacts (the demo's own book in the demo).
    let contact = if demo {
        DEMO_PICTURES.iter().find(|(x, _)| *x == a).and_then(|(_, bytes)| slot(&format!("d:{a}"), || images(|c| c.load(*bytes)).map_or(Slot::Nothing, Slot::Found)))
    } else if settings.contact_pictures && live() && matches!(contacts_access(), ContactsAccess::Allowed | ContactsAccess::Limited) {
        slot(&format!("c:{a}"), || ask(Job::Contacts(a.clone())))
    } else {
        None
    };
    if let Some((px, size)) = contact {
        return Face::Picture(px, size);
    }
    if let Some(p) = brand(&domain) {
        return Face::Brand(p);
    }
    // BIMI (the demo's own logos in the demo).
    let bimi = if demo {
        DEMO_BIMI.iter().find(|(d, _)| *d == domain).and_then(|(_, svg)| slot(&format!("db:{domain}"), || images(|c| c.svg(svg.as_bytes().to_vec(), 40.0, 2.0)).map_or(Slot::Nothing, Slot::Found)))
    } else if live() && bimi_domain(&domain) {
        slot(&format!("b:{domain}"), || ask(Job::Bimi(domain.clone())))
    } else {
        None
    };
    if let Some((px, size)) = bimi {
        return Face::Picture(px, size);
    }
    if !demo && settings.gravatar && live()
        && let Some((px, size)) = slot(&format!("g:{a}"), || ask(Job::Gravatar(a.clone())))
    {
        return Face::Picture(px, size);
    }
    Face::Initials
}

/// The lookups that leave the app: BIMI's DNS record and logo, Gravatar's picture, over https only
/// (the remote images' client: public addresses, no redirects off https).
#[cfg(not(target_arch = "wasm32"))]
mod net {
    use std::time::Duration;

    /// The BIMI logo for `domain`: its `default._bimi` record's `l=` (https), an SVG of 32 KB at most.
    pub fn bimi(domain: &str) -> Option<Vec<u8>> {
        let record = txt(&format!("default._bimi.{domain}"))?.into_iter().find(|t| t.trim_start().to_ascii_lowercase().starts_with("v=bimi1"))?;
        let url = record.split(';').map(str::trim).find_map(|p| p.strip_prefix("l=").or_else(|| p.strip_prefix("L=")))?.trim().to_owned();
        if !url.starts_with("https://") {
            return None;
        }
        let svg = get(&url, 32 * 1024)?;
        let head = String::from_utf8_lossy(&svg[..svg.len().min(512)]).to_ascii_lowercase();
        head.contains("<svg").then_some(svg)
    }

    /// Gravatar's picture for `address` (SHA-256 of the address, lowercased), or none (404).
    pub fn gravatar(address: &str) -> Option<Vec<u8>> {
        let hash = ring::digest::digest(&ring::digest::SHA256, address.trim().to_lowercase().as_bytes());
        let hex: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        get(&format!("https://gravatar.com/avatar/{hex}?s=80&d=404"), 256 * 1024)
    }

    fn get(url: &str, max: usize) -> Option<Vec<u8>> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
        let client = crate::html::client(false, None, Default::default())?;
        rt.block_on(async move {
            let mut res = client.get(url).send().await.ok()?;
            if !res.status().is_success() {
                return None;
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = res.chunk().await.ok()? {
                if bytes.len() + chunk.len() > max {
                    return None;
                }
                bytes.extend_from_slice(&chunk);
            }
            (!bytes.is_empty()).then_some(bytes)
        })
    }

    /// A TXT record's strings, joined per record: one question over UDP to the system's resolver.
    fn txt(name: &str) -> Option<Vec<String>> {
        let conf = std::fs::read_to_string("/etc/resolv.conf").ok()?;
        let server: std::net::IpAddr = conf.lines().filter_map(|l| l.trim().strip_prefix("nameserver")).find_map(|v| v.trim().parse().ok())?;
        let id: u16 = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos()) & 0xFFFF) as u16;
        let mut q = vec![(id >> 8) as u8, id as u8, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.trim_end_matches('.').split('.') {
            if label.is_empty() || label.len() > 63 {
                return None;
            }
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.extend_from_slice(&[0, 0, 16, 0, 1]);
        let sock = std::net::UdpSocket::bind(if server.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }).ok()?;
        sock.set_read_timeout(Some(Duration::from_millis(1500))).ok()?;
        sock.connect((server, 53)).ok()?;
        sock.send(&q).ok()?;
        let mut buf = vec![0u8; 4096];
        let n = sock.recv(&mut buf).ok()?;
        let buf = &buf[..n];
        if buf.len() < 12 || buf[0..2] != q[0..2] || buf[3] & 0x0F != 0 {
            return None;
        }
        let skip = |mut at: usize| -> Option<usize> {
            loop {
                let len = *buf.get(at)? as usize;
                if len == 0 {
                    return Some(at + 1);
                }
                if len & 0xC0 == 0xC0 {
                    return Some(at + 2);
                }
                at += 1 + len;
            }
        };
        let (qd, an) = (u16::from_be_bytes([buf[4], buf[5]]) as usize, u16::from_be_bytes([buf[6], buf[7]]) as usize);
        let mut at = 12;
        for _ in 0..qd {
            at = skip(at)? + 4;
        }
        let mut out = Vec::new();
        for _ in 0..an.min(32) {
            let h = skip(at)?;
            let head = buf.get(h..h + 10)?;
            let (ty, len) = (u16::from_be_bytes([head[0], head[1]]), u16::from_be_bytes([head[8], head[9]]) as usize);
            let data = buf.get(h + 10..h + 10 + len)?;
            if ty == 16 {
                let (mut s, mut i) = (String::new(), 0);
                while i < data.len() {
                    let l = data[i] as usize;
                    s.push_str(&String::from_utf8_lossy(data.get(i + 1..i + 1 + l)?));
                    i += 1 + l;
                }
                out.push(s);
            }
            at = h + 10 + len;
        }
        Some(out)
    }
}

#[cfg(target_arch = "wasm32")]
mod net {
    pub fn bimi(_domain: &str) -> Option<Vec<u8>> {
        None
    }
    pub fn gravatar(_address: &str) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How often each kind of answer has the rows and the open mail built again, and what an
    /// empty one leaves behind. One test, since the count is the whole program's.
    #[test]
    fn only_a_found_picture_draws_the_mail_again() {
        let keys: Vec<String> = (0..20).map(|n| format!("b:no-logo-{n}.example")).collect();
        let draw = |key: &str| slot(key, || unreachable!("asked for once a run")).is_some();
        for key in &keys {
            assert!(slot(key, || Slot::Looking).is_none());
        }

        let before = revision();
        for key in &keys {
            landed(key.clone(), None);
        }
        assert_eq!(revision() - before, 0, "20 answers that found nothing");

        // Initials stood while it was looked for, and stand once the next draw takes the answer in.
        assert!(!keys.iter().any(|key| draw(key)));
        drain();
        assert!(!keys.iter().any(|key| draw(key)));
        assert!(!DONE.lock().unwrap().iter().any(|(key, _)| keys.contains(key)), "taken in, not piled up");
        assert_eq!(revision() - before, 0);

        landed("b:logo.example".into(), Some((b"<svg/>".to_vec(), true)));
        assert_eq!(revision() - before, 1, "a found picture");
    }
}
