//! Which of the person's Macs the app reads through, and how it gets there: what it was last told of
//! them (servers.json), the order it tries them in, its own key to them, and a session from that key.
//! Everything here that waits runs on the client's thread or one of its own.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use inbox_api::Fault;
use inbox_api::mesh::{Address, Challenge, ChallengeRequest, ConnectRequest, KeySession, KeySessionRequest, MeshView, Role, ServerKind, ServerState, ServerView, Trust, Via};
use inbox_client::{Outcome, Target, Targets};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The name the key is kept under in the credential store (one for this Mac's app).
const KEY: &str = "6f1d9c52-0b7e-4a83-9d4f-27c0e5a1b836";
/// The keychain service of this app's key: its own, not the accounts' passwords' (an earlier build
/// kept it there, and keychain-orphans lists that service).
const KEY_SERVICE: &str = "me.kainoa.aplos.device";
/// A server's copy is in step when it is this close behind.
const IN_STEP_MS: i64 = 5_000;
/// Between one address being tried and the next.
const STAGGER: Duration = Duration::from_millis(150);
/// How long finding one server may take.
const REACH: Duration = Duration::from_secs(3);
/// The most an answer may be, and a file.
const ANSWER: usize = 64 * 1024;
const FILE: usize = 64 * 1024 * 1024 + 64 * 1024;
/// A session is asked for again this long before it ends.
const EARLY: u64 = 300;

/// What servers.json keeps, outside the profile: a copied profile has none of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Kept {
    /// This Mac's own server.
    #[serde(default)]
    own: Option<String>,
    #[serde(default)]
    mesh: Option<MeshView>,
    /// Per server, the address that last worked.
    #[serde(default)]
    good: BTreeMap<String, String>,
    /// This app among the devices, and the mesh it is one in.
    #[serde(default)]
    device: Option<(String, String)>,
    /// Per server, how many accounts of the person's own its mail had when the app last read it.
    #[serde(default)]
    counts: BTreeMap<String, usize>,
    /// Accounts whose "Sign in on this Mac too" was turned down.
    #[serde(default)]
    declined: BTreeSet<String>,
}

#[derive(Default)]
struct Known {
    kept: Kept,
    /// When the view was told, and the server that told it.
    told: Option<(i64, String)>,
    /// Per account, what was last read: which server's numbers, and how far. Nothing shown may be
    /// older.
    floor: BTreeMap<String, (String, u64)>,
    /// Sessions from this app's key: server, (token, unix seconds).
    sessions: BTreeMap<String, (Zeroizing<String>, u64)>,
    /// Being put among the devices now.
    enrolling: bool,
}

struct Shared {
    known: Mutex<Known>,
    file: Option<PathBuf>,
    profile: PathBuf,
    fixture: bool,
}

#[derive(Clone)]
pub struct Links(Arc<Shared>);

/// How one server stands for one account, by the last view.
fn standing<'a>(mesh: &'a MeshView, account: &str, server: &str) -> Option<&'a inbox_api::mesh::Standing> {
    mesh.accounts.iter().find(|a| a.id == account)?.servers.iter().find(|s| s.server == server)
}

/// A server has an account in step: it fetches it, or its copy is whole and seconds behind.
fn in_step(mesh: &MeshView, account: &str, server: &str) -> bool {
    let Some(a) = mesh.accounts.iter().find(|a| a.id == account) else { return false };
    if a.lead.as_deref() == Some(server) {
        return true;
    }
    standing(mesh, account, server).is_some_and(|s| s.role == Role::Follow && s.copying.is_none() && s.behind_ms < IN_STEP_MS)
}

/// A server has every account in step. While no Mac says how it stands for an account, one whose mail
/// had no account of the person's own when read is taken not to (one not read yet, to).
pub fn whole(mesh: &MeshView, counts: &BTreeMap<String, usize>, server: &str) -> bool {
    if mesh.accounts.is_empty() {
        return counts.get(server) != Some(&0);
    }
    mesh.accounts.iter().all(|a| in_step(mesh, &a.id, server))
}

/// What was last read of some account is past what a server has (or it can't be told).
fn older(mesh: &MeshView, floor: &BTreeMap<String, (String, u64)>, server: &str) -> bool {
    floor.iter().any(|(account, (from, seq))| {
        let Some(a) = mesh.accounts.iter().find(|a| a.id == *account) else { return false };
        from != server && !(a.lead.as_deref() == Some(from) && standing(mesh, account, server).is_some_and(|s| s.role == Role::Follow && s.seq >= *seq))
    })
}

/// A server the app can be on: one of them now, of this build's protocol, somewhere to be found.
fn usable(s: &ServerView) -> bool {
    s.state != ServerState::Removed && s.protocol == inbox_api::wire::PROTOCOL && s.addresses.iter().any(reachable)
}

/// An address of another Mac's this client may go to: wss, held to its key (or, through the web, to
/// the ordinary check).
fn reachable(a: &Address) -> bool {
    a.via != Via::Loopback && a.url.starts_with("wss://") && matches!((a.via, a.trust), (Via::Tailnet | Via::Lan, Trust::Key) | (Via::Tunnel, Trust::Web))
}

/// The servers in the order to try: this Mac's own when it has every account in step, then those that
/// fetch the most accounts, desktops first; what's known not to answer last; this Mac's own at least
/// last. `own` None: not known yet, and it is tried first.
fn order(mesh: &MeshView, own: &str, floor: &BTreeMap<String, (String, u64)>, counts: &BTreeMap<String, usize>) -> Vec<String> {
    let mut rest: Vec<&ServerView> = mesh.servers.iter().filter(|s| s.id != own && usable(s)).collect();
    let leads = |id: &str| mesh.accounts.iter().filter(|a| a.lead.as_deref() == Some(id)).count();
    rest.sort_by_key(|s| (older(mesh, floor, &s.id), s.state == ServerState::Unreachable, std::cmp::Reverse(leads(&s.id)), s.kind != ServerKind::Desktop, s.id.clone()));
    let mut out: Vec<String> = rest.into_iter().map(|s| s.id.clone()).collect();
    let removed = mesh.servers.iter().any(|s| s.id == own && s.state == ServerState::Removed);
    if whole(mesh, counts, own) && !older(mesh, floor, own) || removed {
        out.insert(0, own.to_owned());
    } else {
        out.push(own.to_owned());
    }
    out
}

/// Where to go of the app's own accord, from a server that answers: never to older mail, and only to
/// this Mac's own once it has everything, or away from one whose copy is behind.
fn better(mesh: &MeshView, own: &str, floor: &BTreeMap<String, (String, u64)>, counts: &BTreeMap<String, usize>, current: &str) -> Option<String> {
    // The Mac the mail is read through was removed, or has no word of itself: this Mac's own.
    let gone = mesh.servers.iter().find(|s| s.id == current).is_none_or(|s| s.state == ServerState::Removed);
    if current != own && gone {
        return Some(own.to_owned());
    }
    if mesh.servers.len() < 2 {
        return None;
    }
    let best = order(mesh, own, floor, counts).into_iter().find(|id| id == own || mesh.servers.iter().any(|s| s.id == *id && s.state != ServerState::Unreachable))?;
    if best == current || older(mesh, floor, &best) {
        return None;
    }
    if best == own {
        return whole(mesh, counts, own).then_some(best);
    }
    (!whole(mesh, counts, current) && whole(mesh, counts, &best)).then_some(best)
}

impl Links {
    /// What was kept, for a profile. A fixture profile keeps it beside its mail, never in the
    /// person's own preferences.
    pub fn open(app_id: &str, profile: &Path, fixture: bool) -> Links {
        let file = if fixture { Some(profile.join("servers.json")) } else { rune::dirs::AppDirs::new(app_id).map(|d| d.config().join("servers.json")) };
        let kept = file.as_ref().and_then(|f| std::fs::read(f).ok()).filter(|b| b.len() <= 4 * ANSWER).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Links(Arc::new(Shared { known: Mutex::new(Known { kept, ..Known::default() }), file, profile: profile.to_owned(), fixture }))
    }

    fn with<R>(&self, f: impl FnOnce(&mut Known) -> R) -> R {
        f(&mut self.0.known.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// As `with`, and written when what's kept has changed.
    fn keep(&self, f: impl FnOnce(&mut Known)) {
        let kept = self.with(|k| {
            let before = k.kept.clone();
            f(k);
            (k.kept != before).then(|| k.kept.clone())
        });
        let (Some(kept), Some(file)) = (kept, &self.0.file) else { return };
        if let Err(e) = write(file, &kept) {
            eprintln!("inbox: servers.json not saved: {e}");
        }
    }

    pub fn own(&self) -> Option<String> {
        self.with(|k| k.kept.own.clone())
    }
    pub fn view(&self) -> Option<MeshView> {
        self.with(|k| k.kept.mesh.clone())
    }
    pub fn declined(&self) -> BTreeSet<String> {
        self.with(|k| k.kept.declined.clone())
    }
    pub fn decline(&self, account: &str) {
        self.keep(|k| {
            k.kept.declined.insert(account.to_owned());
        });
    }

    /// What this Mac's own service says the Macs are (asked as its local program): the only source
    /// of their keys, addresses and membership. servers.json keeps the last of it.
    pub fn told_here(&self, mesh: &MeshView) {
        self.keep(|k| {
            let mut mesh = mesh.clone();
            mesh.servers.iter_mut().for_each(|s| s.addresses.truncate(16));
            k.kept.own = Some(mesh.this.clone());
            k.kept.mesh = Some(mesh);
        });
    }

    /// This Mac's own service's view, asked again; nothing is started for it. A service that isn't
    /// running leaves the last list it gave.
    fn ask_here(&self) {
        let Ok(value) = inbox_server::local::call(&self.0.profile, "GET", "/api/mesh", None) else { return };
        if let Ok(mesh) = serde_json::from_value::<MeshView>(value) {
            self.told_here(&mesh);
        }
    }

    /// What the server the app reads through says, at `now`: how far each server has each account
    /// and whether it answers. Never which Macs there are, their keys or their addresses: a Mac the
    /// app reads through can't add, change or remove what the app holds them to.
    pub fn told(&self, mesh: &MeshView, now: i64) {
        self.keep(|k| {
            // Which server's numbers the mail on screen is in, and how far it goes.
            for a in &mesh.accounts {
                let Some(s) = a.servers.iter().find(|s| s.server == mesh.this) else { continue };
                let from = if s.role == Role::Lead { Some(mesh.this.clone()) } else { a.lead.clone() };
                if let Some(from) = from {
                    let seq = match k.floor.get(&a.id) {
                        Some((f, n)) if *f == from => s.seq.max(*n),
                        _ => s.seq,
                    };
                    k.floor.insert(a.id.clone(), (from, seq));
                }
            }
            k.floor.retain(|id, _| mesh.accounts.iter().any(|a| a.id == *id));
            k.told = Some((now, mesh.this.clone()));
            let Some(kept) = k.kept.mesh.as_mut().filter(|m| m.mesh == mesh.mesh) else { return };
            kept.accounts.clone_from(&mesh.accounts);
            for s in kept.servers.iter_mut().filter(|s| s.state != ServerState::Removed) {
                if let Some(t) = mesh.servers.iter().find(|t| t.id == s.id && t.state != ServerState::Removed) {
                    (s.state, s.seen_ms) = (t.state, t.seen_ms);
                }
            }
        });
    }

    /// Where the app moves by its own choice, from `current`.
    pub fn better(&self, current: &str) -> Option<String> {
        self.with(|k| better(k.kept.mesh.as_ref()?, k.kept.own.as_deref()?, &k.floor, &k.kept.counts, current))
    }

    /// The servers in the order to try; None: this Mac's own service alone.
    fn order(&self) -> Vec<String> {
        self.with(|k| match (&k.kept.mesh, &k.kept.own) {
            (Some(mesh), Some(own)) if mesh.servers.len() > 1 => order(mesh, own, &k.floor, &k.kept.counts),
            _ => Vec::new(),
        })
    }

    /// This Mac's own service, if it is running as this build; nothing is started.
    fn running_own(&self) -> Option<Target> {
        use inbox_server::registration::{Found, find};
        match find(&self.0.profile, &crate::mailer::version(), inbox_server::PROTOCOL) {
            Found::Running(r) => Some(Target::new(format!("{}/api/connect", r.url.replacen("http://", "ws://", 1)), Some(r.secret))),
            _ => None,
        }
    }

    /// Another Mac's server: where it answers, with a session of this app's there. The addresses are
    /// raced, the last that worked first.
    fn remote(&self, id: &str) -> Result<Target, Outcome> {
        let (server, good) = self.with(|k| (k.kept.mesh.as_ref().and_then(|m| m.servers.iter().find(|s| s.id == id).cloned()), k.kept.good.get(id).cloned()));
        let server = server.ok_or(Outcome::Unreachable)?;
        let mut addresses: Vec<Address> = server.addresses.into_iter().filter(reachable).collect();
        addresses.sort_by_key(|a| Some(&a.url) != good.as_ref());
        let (done, found) = mpsc::channel();
        let count = addresses.len();
        for (n, a) in addresses.into_iter().enumerate() {
            let (links, done, id, key) = (self.clone(), done.clone(), id.to_owned(), server.key.clone());
            let _thread = std::thread::Builder::new().name("inbox-reach".into()).spawn(move || {
                std::thread::sleep(STAGGER * n as u32);
                let key = (a.trust == Trust::Key).then_some(key);
                let _gone = done.send(links.session(&id, &a.url, key.as_deref()).map(|token| (a.url, token, key)));
            });
        }
        drop(done);
        let until = Instant::now() + REACH;
        let mut why = Outcome::Unreachable;
        for _ in 0..count {
            match found.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Ok((url, token, key))) => {
                    self.keep(|k| {
                        k.kept.good.insert(id.to_owned(), url.clone());
                    });
                    let pin = key.as_deref().and_then(inbox_mesh::PublicKey::parse).map(|k| k.0.to_vec());
                    return Ok(Target { url: format!("{url}/api/connect"), token: Some(token.to_string()), pin, server: Some(id.to_owned()) });
                }
                Ok(Err(o)) => {
                    if why == Outcome::Unreachable {
                        why = o;
                    }
                }
                Err(_) => break,
            }
        }
        Err(why)
    }

    /// A session of this app's at a server: the one it has while it holds, else a new one from its
    /// key, which proves the address answers.
    fn session(&self, id: &str, url: &str, key: Option<&str>) -> Result<Zeroizing<String>, Outcome> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        if let Some((token, _)) = self.with(|k| k.sessions.get(id).filter(|(_, until)| *until > now + EARLY).cloned()) {
            return Ok(token);
        }
        let (mesh, device) = self.with(|k| (k.kept.mesh.as_ref().map(|m| m.mesh.clone()), k.kept.device.clone()));
        let device = device.filter(|(m, _)| Some(m) == mesh.as_ref()).map(|(_, d)| d).ok_or(Outcome::Refused)?;
        let me = self.key().ok_or(Outcome::Refused)?;
        // A device with a key is the device of that key: its id derives from it. One kept from before
        // that (or from another key) is put among the devices again, quietly.
        if inbox_mesh::device_id(&me.public()) != device {
            self.keep(|k| k.kept.device = None);
            return Err(Outcome::Refused);
        }
        let asked = serde_json::to_vec(&ChallengeRequest { device: device.clone() }).map_err(|_| Outcome::Refused)?;
        let challenge: Challenge = answer(ask(url, key, "POST", "/auth/key/challenge", None, Some(asked), ANSWER)?)?;
        // Signed for the server it was asked of, whatever it says it is.
        let nonce: [u8; 32] = base64(&challenge.nonce).and_then(|b| b.try_into().ok()).ok_or(Outcome::Refused)?;
        if challenge.server != id {
            return Err(Outcome::WrongKey);
        }
        let proof = inbox_mesh::device_proof(&inbox_mesh::ServerId(id.to_owned()), authority(url).unwrap_or_default(), &nonce);
        let request = KeySessionRequest { device, nonce: challenge.nonce, signature: to_base64(&me.sign(&proof)) };
        let body = serde_json::to_vec(&request).map_err(|_| Outcome::Refused)?;
        let session: KeySession = answer(ask(url, key, "POST", "/auth/key/session", None, Some(body), ANSWER)?)?;
        let token = Zeroizing::new(session.token);
        self.with(|k| k.sessions.insert(id.to_owned(), (token.clone(), session.expires)));
        Ok(token)
    }

    /// A session a server no longer takes.
    fn forget(&self, id: &str) {
        self.with(|k| k.sessions.remove(id));
    }

    /// A file another Mac's server holds for this client (/api/files/…), copied to this Mac.
    pub fn fetch(&self, server: &str, path: &str, to: &Path) -> Result<(), Fault> {
        if !path.strip_prefix("/api/files/").is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))) {
            return Err(Fault::Invalid);
        }
        let target = self.remote(server).map_err(|_| Fault::Offline)?;
        let url = target.url.trim_end_matches("/api/connect");
        let key = self.with(|k| k.kept.mesh.as_ref().and_then(|m| m.servers.iter().find(|s| s.id == server)).map(|s| s.key.clone()));
        let key = key.filter(|_| target.pin.is_some());
        let (status, bytes) = ask(url, key.as_deref(), "GET", path, target.token.as_deref(), None, FILE).map_err(|_| Fault::Offline)?;
        match status {
            200 => std::fs::write(to, bytes).map_err(|_| Fault::Storage),
            404 => Err(Fault::Stale),
            _ => Err(Fault::Offline),
        }
    }

    /// How many accounts of the person's own a server's mail had when the app read it, while the Macs
    /// don't yet say how each stands for an account.
    pub fn counted_as(&self, server: &str) -> Option<usize> {
        self.with(|k| k.kept.counts.get(server).copied())
    }
    pub fn counted(&self, server: &str, accounts: usize) {
        self.keep(|k| {
            k.kept.counts.insert(server.to_owned(), accounts);
        });
    }

    /// This app's key, made the first time.
    fn key(&self) -> Option<inbox_mesh::Identity> {
        let (profile, fixture) = (&self.0.profile, self.0.fixture);
        // Sealed to this Mac, as the server's own key is: a copy that Migration Assistant or a
        // restored keychain brings to another Mac opens as nothing there, and that Mac's app is put
        // among the devices again, quietly.
        let machine = machine_id()?;
        let store = source_imap::secrets::open_in(profile, KEY_SERVICE, KEY, "127.0.0.1", fixture, fixture).ok()?;
        let plain = |text: &str| -> Option<(inbox_mesh::Identity, Zeroizing<Vec<u8>>)> {
            let der = Zeroizing::new(unhex(text)?);
            Some((inbox_mesh::Identity::from_pkcs8(&der).ok()?, der))
        };
        let sealed = |der: &[u8]| inbox_mesh::seal_key(der, &machine).ok().and_then(|b| String::from_utf8(b.to_vec()).ok()).map(Zeroizing::new);
        match store.get() {
            Ok(text) => {
                // A move whose old item couldn't be taken away then: once a run, it is now.
                static SWEPT: std::sync::Once = std::sync::Once::new();
                SWEPT.call_once(|| {
                    if let Ok(old) = source_imap::secrets::open(profile, KEY, "127.0.0.1", fixture, fixture)
                        && let Err(e) = old.remove()
                    {
                        eprintln!("inbox: the device key's old keychain item stays for now: {e}");
                    }
                });
                match inbox_mesh::open_key(text.as_bytes(), &machine) {
                    Ok(key) => Some(key),
                    Err(inbox_mesh::Error::OtherComputer) => self.made_anew(&*store, &machine),
                    // An earlier build's, not sealed: sealed in place, on the Mac it's found on.
                    Err(_) => {
                        let (key, der) = plain(&text)?;
                        store.replace(&sealed(&der)?).ok()?;
                        Some(key)
                    }
                }
            }
            // Only a store that says there is none: one that can't be read just now (locked) has it.
            Err(e) if missing(&*e) => {
                // Kept by an earlier build among the accounts' passwords: moved once, sealed, and
                // only taken away from there once it reads back from its own place.
                let old = source_imap::secrets::open(profile, KEY, "127.0.0.1", fixture, fixture).ok()?;
                match old.get() {
                    Ok(text) => {
                        // One this build can't read is no key: a new one, and the old item goes.
                        let Some((key, der)) = plain(&text) else {
                            let key = self.made_anew(&*store, &machine);
                            if key.is_some() && let Err(e) = old.remove() {
                                eprintln!("inbox: the device key's old keychain item stays for now: {e}");
                            }
                            return key;
                        };
                        let text = sealed(&der)?;
                        let moved = store.put(&text).is_ok() && store.get().is_ok_and(|back| *back == *text);
                        if moved && let Err(e) = old.remove() {
                            eprintln!("inbox: the device key's old keychain item stays for now: {e}");
                        }
                        Some(key)
                    }
                    Err(e) if missing(&*e) => self.made_anew(&*store, &machine),
                    Err(_) => None,
                }
            }
            Err(_) => None,
        }
    }

    /// A new key for this app, sealed to this Mac. The Macs know another for it, if any: it is put
    /// among the devices again, and no session from the old one is used.
    fn made_anew(&self, store: &dyn source_imap::secrets::SecretStore, machine: &str) -> Option<inbox_mesh::Identity> {
        let (key, pkcs8) = inbox_mesh::Identity::generate().ok()?;
        let sealed = inbox_mesh::seal_key(&pkcs8, machine).ok()?;
        // In place of one sealed on another Mac, when there is one.
        store.replace(std::str::from_utf8(&sealed).ok()?).ok()?;
        self.keep(|k| k.kept.device = None);
        self.with(|k| k.sessions.clear());
        Some(key)
    }

    /// This app's key as the list has it, to know it among the devices.
    pub fn device(&self) -> Option<String> {
        self.with(|k| k.kept.device.as_ref().map(|(_, d)| d.clone()))
    }

    /// Puts this app among the devices, through this Mac's own service: once there is another Mac to
    /// be on, so the list has reached it by the time it's needed. On a thread of its own.
    pub fn enrol(&self) {
        let go = self.with(|k| {
            let mesh = k.kept.mesh.as_ref().filter(|m| m.servers.len() > 1 && k.kept.own.as_deref() == Some(m.this.as_str()))?;
            if k.enrolling || k.kept.device.as_ref().is_some_and(|(m, _)| *m == mesh.mesh) {
                return None;
            }
            k.enrolling = true;
            let mac = mesh.servers.iter().find(|s| s.id == mesh.this).map_or_else(|| "this Mac".to_owned(), |s| s.name.clone());
            Some((mesh.mesh.clone(), mac))
        });
        let Some((mesh, mac)) = go else { return };
        let links = self.clone();
        let spawned = std::thread::Builder::new().name("inbox-enrol".into()).spawn(move || {
            let id = links.enrolled(&mac);
            links.keep(|k| {
                k.enrolling = false;
                if let Some(id) = id {
                    k.kept.device = Some((mesh, id));
                }
            });
        });
        if spawned.is_err() {
            self.with(|k| k.enrolling = false);
        }
    }

    fn enrolled(&self, mac: &str) -> Option<String> {
        #[derive(Deserialize)]
        struct Pair {
            code: String,
            path: String,
        }
        use inbox_server::local::call;
        let me = self.key()?;
        let server = self.with(|k| k.kept.own.clone())?;
        let pair: Pair = serde_json::from_value(call(&self.0.profile, "POST", "/api/pair", Some(&serde_json::json!({}))).ok()?).ok()?;
        // The key is shown to be held: signed over this Mac's server, the code, and the Host exactly
        // as local::call sends it (127.0.0.1 and the service's port).
        let registered = inbox_server::registration::read(&self.0.profile)?;
        let port: u16 = registered.url.strip_prefix("http://127.0.0.1:")?.trim_end_matches('/').parse().ok()?;
        let proof = inbox_mesh::pairing_proof(&inbox_mesh::ServerId(server), &pair.code, &format!("127.0.0.1:{port}"));
        let body = serde_json::to_value(ConnectRequest { device: crate::words::inbox_on(mac), key: Some(me.public().text()), signature: Some(to_base64(&me.sign(&proof))) }).ok()?;
        let session: KeySession = serde_json::from_value(call(&self.0.profile, "POST", &pair.path, Some(&body)).ok()?).ok()?;
        Some(session.device.id)
    }
}

/// Whether a credential store's error is that it has no such item.
fn missing(e: &(dyn std::error::Error + 'static)) -> bool {
    source_imap::secrets::reason(e) == "keychainMissing" || e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// The client's targets: the app's picking, over this Mac's own service.
pub struct Finder<L> {
    links: Links,
    /// Finds this Mac's own service, or starts it.
    local: L,
    /// The server to begin with (a move by choice), until it has been tried.
    first: Option<String>,
    /// Tried since the last one that answered.
    tried: Vec<String>,
    given: Option<String>,
    /// The target last given, when, and the outcome it was given after: asked again with the same
    /// outcome soon after, the transport is racing a second address beside it, and this finder has
    /// already chosen among them.
    racing: Option<(Target, Instant, Option<Outcome>)>,
}

impl<L: FnMut() -> Result<Target, Fault> + Send> Finder<L> {
    pub fn new(links: Links, first: Option<String>, local: L) -> Finder<L> {
        Finder { links, local, first, tried: Vec::new(), given: None, racing: None }
    }
}

impl<L: FnMut() -> Result<Target, Fault> + Send> Targets for Finder<L> {
    fn next(&mut self, last: Option<&Outcome>) -> Result<Target, Fault> {
        if let Some((target, at, said)) = &self.racing
            && said.as_ref() == last
            && at.elapsed() < REACH
        {
            return Ok(target.clone());
        }
        let found = self.choose(last);
        self.racing = found.as_ref().ok().map(|t| (t.clone(), Instant::now(), last.cloned()));
        found
    }

    fn standby(&mut self, current: &Target) -> Option<Target> {
        let own = self.links.own()?;
        let on = current.server.clone().unwrap_or_else(|| own.clone());
        let next = self.links.order().into_iter().find(|id| *id != on)?;
        // Kept ready, never started: the transport sends nothing while it asks, so a service that
        // takes seconds to start would hold up the mail from the Mac the app has just moved to.
        if next == own { self.links.running_own() } else { self.links.remote(&next).ok() }
    }

    fn told(&mut self, mesh: &MeshView) {
        self.links.told(mesh, inbox_core::time::now_ms());
        // Who the Macs are, and where, only ever from this Mac's own service.
        self.links.ask_here();
        self.links.enrol();
    }
}

impl<L: FnMut() -> Result<Target, Fault> + Send> Finder<L> {
    /// The next server to try after `last`.
    fn choose(&mut self, last: Option<&Outcome>) -> Result<Target, Fault> {
        let given = self.given.take();
        match (last, &given) {
            // It was there: it's tried again first, then the others.
            (Some(Outcome::Lost { .. }), _) => self.tried.clear(),
            (Some(Outcome::Refused), Some(id)) => {
                self.links.forget(id);
                self.tried.push(id.clone());
            }
            (Some(_), Some(id)) => self.tried.push(id.clone()),
            _ => {}
        }
        let own = self.links.own();
        let mut order = self.links.order();
        if let Some(first) = self.first.take() {
            order.retain(|id| *id != first);
            order.insert(0, first);
        }
        // The only Mac, as it always was.
        if order.is_empty() {
            return (self.local)();
        }
        if order.iter().all(|id| self.tried.contains(id)) {
            self.tried.clear();
        }
        let mut fault = Fault::Closed;
        for id in order {
            if self.tried.contains(&id) {
                continue;
            }
            let found = if own.as_deref() == Some(id.as_str()) {
                (self.local)()
            } else {
                self.links.remote(&id).map_err(|o| {
                    if o == Outcome::Refused {
                        self.links.forget(&id);
                    }
                    Fault::Closed
                })
            };
            match found {
                Ok(target) => {
                    self.given = Some(id);
                    return Ok(target);
                }
                // This Mac's own, said as it always was (its profile is another program's, or can't
                // be opened) only when nothing else answers either.
                Err(f) => {
                    fault = f;
                    self.tried.push(id);
                }
            }
        }
        self.tried.clear();
        Err(fault)
    }
}

/// servers.json, whole or not at all, for this person's eyes.
fn write(file: &Path, kept: &Kept) -> std::io::Result<()> {
    // One at a time: two threads' writes would take each other's temporary file.
    static WRITING: Mutex<()> = Mutex::new(());
    let _one = WRITING.lock().unwrap_or_else(|p| p.into_inner());
    let json = serde_json::to_vec(kept).map_err(std::io::Error::other)?;
    let temporary = file.with_extension("json.new");
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::remove_file(&temporary) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut f = options.open(&temporary)?;
    f.write_all(&json)?;
    f.sync_all()?;
    drop(f);
    #[cfg(unix)]
    {
        std::fs::rename(&temporary, file)
    }
    #[cfg(windows)]
    {
        // A new file inherits the folder's access, which may let others in, so the owner's alone
        // is set before it becomes servers.json.
        if let Err(e) = inbox_platform::restrict_owner_file(&temporary) {
            let _removed = std::fs::remove_file(&temporary);
            return Err(e);
        }
        if let Err(e) = inbox_platform::atomic_replace(&temporary, file) {
            let _removed = std::fs::remove_file(&temporary);
            return Err(e);
        }
        Ok(())
    }
}

/// The host and port of a wss:// address with no path.
fn authority(url: &str) -> Option<&str> {
    url.strip_prefix("wss://").filter(|a| !a.is_empty() && !a.contains(['/', '@', '?', '#', ' ']))
}

/// One request to another Mac's server and its answer: through inbox-server's client held to the
/// server's key (`key`), or through the tunnel with the ordinary check. Blocking: for a thread of its
/// own.
fn ask(url: &str, key: Option<&str>, method: &str, path: &str, token: Option<&str>, body: Option<Vec<u8>>, limit: usize) -> Result<(u16, Vec<u8>), Outcome> {
    let host = authority(url).ok_or(Outcome::Unreachable)?;
    let client = match key {
        Some(key) => inbox_server::mesh::peers::pinned(key),
        None => web(),
    }
    .ok_or(Outcome::Unreachable)?;
    let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| Outcome::Unreachable)?;
    let mut request = client.request(method, format!("https://{host}{path}"));
    if let Some(token) = token {
        let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Outcome::Refused)?;
        value.set_sensitive(true);
        request = request.header(reqwest::header::AUTHORIZATION, value);
    }
    if let Some(body) = body {
        request = request.header(reqwest::header::CONTENT_TYPE, "application/json").body(body);
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_| Outcome::Unreachable)?;
    runtime.block_on(async move {
        let answer = request.send().await.map_err(|_| Outcome::Unreachable)?;
        let status = answer.status().as_u16();
        let bytes = inbox_server::mesh::peers::read(answer, limit).await.ok_or(Outcome::Unreachable)?;
        Ok((status, bytes))
    })
}

/// Another Mac through the tunnel: a name with an ordinary certificate.
fn web() -> Option<reqwest::Client> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().ok()?.with_platform_verifier().ok()?.with_no_client_auth();
    reqwest::Client::builder().use_preconfigured_tls(tls).https_only(true).http1_only().no_proxy().redirect(reqwest::redirect::Policy::none()).connect_timeout(REACH).timeout(Duration::from_secs(30)).build().ok()
}

/// A 200's JSON. Any other answer is a refusal.
fn answer<T: serde::de::DeserializeOwned>((status, body): (u16, Vec<u8>)) -> Result<T, Outcome> {
    if status != 200 {
        return Err(Outcome::Refused);
    }
    serde_json::from_slice(&body).map_err(|_| Outcome::Refused)
}

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding.
fn to_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = c.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - c.len()));
        out.extend((0..=c.len()).map(|i| char::from(LETTERS[(n >> (18 - 6 * i) & 63) as usize])));
    }
    out
}
pub(crate) fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut n, mut bits) = (0u32, 0);
    for b in text.bytes() {
        n = n << 6 | LETTERS.iter().position(|l| *l == b)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
            n &= (1 << bits) - 1;
        }
    }
    (n == 0 && bits < 6).then_some(out)
}
/// What makes a key this computer's: the platform's own id (a test build's stand-in when it has
/// one), as the server's key is sealed to.
fn machine_id() -> Option<String> {
    static ID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        if let Ok(lab) = inbox_api::lab_var!("INBOX_TEST_MESH_MACHINE") {
            return Some(lab);
        }
        if cfg!(target_os = "macos") {
            let out = std::process::Command::new("/usr/sbin/ioreg").args(["-rd1", "-c", "IOPlatformExpertDevice"]).output().ok()?;
            let text = String::from_utf8(out.stdout).ok()?;
            let line = text.lines().find(|l| l.contains("\"IOPlatformUUID\""))?;
            let id = line.split_once('=')?.1.trim().trim_matches('"');
            return (id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')).then(|| id.to_owned());
        }
        std::fs::read_to_string("/etc/machine-id").ok().map(|id| id.trim().to_owned()).filter(|id| id.len() >= 16)
    })
    .clone()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    (text.len().is_multiple_of(2) && text.is_ascii()).then(|| (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()).flatten()
}
