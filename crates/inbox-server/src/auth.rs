//! Passwords, sessions and devices: <profile>/service-auth.json (0600), and the forms a request
//! carries them in.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use ring::hmac;
use ring::rand::{SecureRandom as _, SystemRandom};
use serde::{Deserialize, Serialize};

/// The auth file in a profile.
const FILE: &str = "service-auth.json";
/// The layout this build reads and writes.
const VERSION: u32 = 2;
/// A generated password's length.
const PASSWORD_LEN: usize = 32;
/// A session lasts 30 days, but for a browser's on this computer.
const SESSION_SECONDS: u64 = 30 * 24 * 60 * 60;
/// A browser's on loopback lasts a day: cookies ignore ports, so any other program serving a page
/// on this computer's loopback can be sent it.
const LOOPBACK_SECONDS: u64 = 24 * 60 * 60;
/// One that a device's key made lasts a day at most: the device proves it again.
const KEY_SECONDS: u64 = 24 * 60 * 60;
/// How many random bytes the session key is salted with.
const SALT_LEN: usize = 32;
/// The label the session key is derived with.
const SESSION_LABEL: &[u8] = b"inbox-session-v1";
/// Devices kept: one more signing in drops the least recently seen.
const DEVICES: usize = 100;
/// A device name is kept at most this long.
const NAME_LEN: usize = 80;
/// seen_ms is written at most this often.
const SAVED_EVERY: Duration = Duration::from_secs(60);
/// Failed attempts before a delay starts.
const FREE_ATTEMPTS: u32 = 3;
/// The delay after the first failure that waits, doubling from there.
const FIRST_DELAY_MS: u64 = 250;
/// The longest a failed attempt waits.
const MAX_DELAY: Duration = Duration::from_secs(5);
/// Failures are forgotten this long after the last.
const FAILURES_KEPT: Duration = Duration::from_secs(60);

/// How a session was made, which is the only way it is taken: a token captured one way is no use
/// another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// A browser's cookie at this computer's loopback address: taken there only, for a day.
    LoopbackCookie,
    /// A browser's cookie through the tunnel or at an allowed host: taken there only.
    RemoteCookie,
    /// An app's token: taken as Bearer only.
    Token,
}

impl SessionKind {
    fn seconds(self) -> u64 {
        match self {
            SessionKind::LoopbackCookie => LOOPBACK_SECONDS,
            SessionKind::RemoteCookie | SessionKind::Token => SESSION_SECONDS,
        }
    }
}

/// What a session to come rests on: the password as it was then, and the device that asked for it
/// (a pairing code's). Both must still stand when it is issued, and it lasts no longer than that
/// device's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Basis {
    generation: u64,
    by: Option<DeviceId>,
    /// The password was given for it.
    password: bool,
    pub(crate) setup: Option<String>,
}

impl Basis {
    /// The same, asked for by a device.
    pub fn asked_by(self, id: DeviceId) -> Basis {
        Basis { by: Some(id), ..self }
    }

    /// The device that asked for it.
    pub fn by(&self) -> Option<&str> {
        self.by.as_deref()
    }
}

/// How a device came, written down with its session in one step.
#[derive(Clone, Debug, Default)]
struct Came {
    /// By the window's code: its model, "" when it didn't say.
    phone: Option<String>,
    /// At this computer's own address.
    here: bool,
}

/// One signed-in device: its sessions belong to it, so revoking it ends them.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// When it first signed in (Unix milliseconds).
    pub created_ms: u64,
    /// When its session was last used (Unix milliseconds), as last written.
    pub seen_ms: u64,
    /// When its session ends (Unix seconds).
    pub expires_s: u64,
    pub kind: SessionKind,
    /// The device whose pairing code signed it in: it goes when that one is signed out. None for
    /// one the app paired, or that gave the password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<DeviceId>,
    /// Its own key (text), when it has one: no other makes a session in its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// It gave the password, so it may sign others out. One that came by a pairing link or its key
    /// may sign out itself alone; so may one kept since before this was.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub password: bool,
    /// It signed in by its key, paired by another Mac: only the others' list vouches for it here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_key: bool,
    /// It was let in with a code the Mac's window showed (mesh::phones): its model, "" when it didn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    /// It signed in at this computer's own address: a program here (the app itself), not a phone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub here: bool,
    /// Digest of the installer link redeemed by this browser. A loopback cookie alone is insufficient.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) setup: Option<String>,
}

/// A device's id: 16 lowercase hex characters. One with a key has the id its key derives (the list's
/// `inbox_mesh::device_id`), the same on every Mac; one without, an id made here.
pub type DeviceId = String;

/// A session just issued. (No Debug: it holds its token.)
pub struct Session {
    pub token: String,
    pub device: Device,
    pub expires_s: u64,
    /// Devices that went to make room (with those they paired): their keys go too.
    pub gone: Vec<DeviceId>,
}

/// What a request's Authorization header names. (No Debug: it holds a secret.)
pub enum Credential {
    Basic { user: String, pass: String },
    Bearer(String),
}

/// service-auth.json as it is written. (No Debug: it holds the password.)
#[derive(Clone, Serialize, Deserialize)]
struct AuthFile {
    version: u32,
    password: String,
    /// Random bytes (base64url) the session key is made with, new with each password: a token says
    /// nothing about the password to someone who has only the token.
    salt: String,
    remote: bool,
    allowed_hosts: Vec<String>,
    devices: Vec<Device>,
}

/// A file's version, and what an earlier version of it still says.
#[derive(Deserialize)]
struct Earlier {
    version: u32,
    #[serde(default)]
    password: String,
    #[serde(default)]
    remote: bool,
    #[serde(default)]
    allowed_hosts: Vec<String>,
}

/// The profile's password, remote setting and devices, shared by every connection.
pub struct Auth {
    path: PathBuf,
    /// check_password tags both sides under this key: random per process, so no tag outlives the
    /// run that made it.
    secret: hmac::Key,
    rng: SystemRandom,
    state: Mutex<State>,
}

struct State {
    file: AuthFile,
    /// Counts the passwords this process has had: a session rests on one of them (Basis).
    generation: u64,
    /// Consecutive failed attempts in this process (see delay).
    failures: u32,
    /// When the last of them failed: its delay is served from then.
    failed_at: Option<Instant>,
    /// When devices were last written (None: not yet).
    saved_at: Option<Instant>,
    /// What is in force here is not what the file says: a sign-out, a new password or remote access
    /// turned off that couldn't be written. Written as soon as it can be.
    unsaved: bool,
}

impl Auth {
    /// Loads <profile>/service-auth.json, making one (a new password, no devices) when it is
    /// missing. A file that does not parse is an error and is left as it is. One others on this
    /// computer could read is made the owner's alone first. A file of version 1 (no salt, sessions
    /// not bound to how they were made) keeps its settings and its password, when that is one this
    /// service made; its devices sign in again.
    pub fn open(profile: &Path) -> io::Result<Auth> {
        let path = profile.join(FILE);
        let rng = SystemRandom::new();
        let bad = |e: serde_json::Error| io::Error::new(io::ErrorKind::InvalidData, format!("{FILE} cannot be read ({:?})", e.classify()));
        let (file, changed) = match std::fs::read(&path) {
            Ok(bytes) => {
                owner_only(&path)?;
                let earlier: Earlier = serde_json::from_slice(&bytes).map_err(bad)?;
                match earlier.version {
                    VERSION => (serde_json::from_slice(&bytes).map_err(bad)?, false),
                    1 => {
                        let password = if generated(&earlier.password) { earlier.password } else { new_password(&rng)? };
                        let file = AuthFile { version: VERSION, password, salt: new_salt(&rng)?, remote: earlier.remote, allowed_hosts: earlier.allowed_hosts, devices: Vec::new() };
                        (file, true)
                    }
                    other => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{FILE} is version {other}, not {VERSION}"))),
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let file = AuthFile { version: VERSION, password: new_password(&rng)?, salt: new_salt(&rng)?, remote: false, allowed_hosts: Vec::new(), devices: Vec::new() };
                (file, true)
            }
            Err(e) => return Err(e),
        };
        if changed {
            save(&path, &rng, &file)?;
        }
        let secret = hmac::Key::generate(hmac::HMAC_SHA256, &rng).map_err(|_| io::Error::other("no random source"))?;
        Ok(Auth { path, secret, rng, state: Mutex::new(State { file, generation: 0, failures: 0, failed_at: None, saved_at: None, unsaved: false }) })
    }

    /// The password in use, for Basic auth and the sign-in page.
    pub fn password(&self) -> String {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.file.password.clone()
    }

    /// Makes a new password, which ends every session and everything a session could still be
    /// made from (a sign-in under way, a pairing code). Returns it. Passwords are only ever made
    /// here: 192 random bits cannot be guessed, however fast the guesses come. An error is a file
    /// that couldn't be written: the new password is in force all the same, until a restart.
    pub fn new_password(&self) -> io::Result<String> {
        let password = new_password(&self.rng)?;
        let salt = new_salt(&self.rng)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.file.password = password.clone();
        state.file.salt = salt;
        state.file.devices.clear();
        state.generation += 1;
        self.keep(&mut state)?;
        Ok(password)
    }

    /// A locally paired first browser may set a password without learning the existing one.
    /// Check its grant and commit under the same lock: revocation wins over a stale session.
    pub(crate) fn setup_password(&self, id: &str, digest: &str, password: String) -> io::Result<bool> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.file.devices.iter().any(|d| d.id == id && d.setup.as_deref() == Some(digest) && d.expires_s > now_ms() / 1000) {
            return Ok(false);
        }
        let mut next = state.file.clone();
        next.password = password;
        next.salt = new_salt(&self.rng)?;
        next.devices.clear();
        self.save(&next)?;
        state.file = next;
        state.generation += 1;
        state.unsaved = false;
        Ok(true)
    }

    /// Whether remote access (OpenTunnel) is on.
    pub fn remote(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.file.remote
    }

    /// Turns remote access on or off and saves it. Off is so whether or not it could be saved; on
    /// only once it is.
    pub fn set_remote(&self, on: bool) -> io::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let was = std::mem::replace(&mut state.file.remote, on);
        let kept = self.keep(&mut state);
        if kept.is_err() && on {
            state.file.remote = was;
        }
        kept
    }

    /// Hosts a request may name besides loopback and the tunnel's, against DNS rebinding: a
    /// proxy's in front of the service.
    pub fn allowed_hosts(&self) -> Vec<String> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.file.allowed_hosts.clone()
    }

    /// Whether a name is one of them.
    pub fn allows_host(&self, name: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.file.allowed_hosts.iter().any(|allowed| allowed.eq_ignore_ascii_case(name))
    }

    /// Replaces them and saves. InvalidInput when one is no host name, InvalidData when there are
    /// too many. One taken away is gone whether or not that could be saved; one added is there only
    /// once it is.
    pub fn set_allowed_hosts(&self, hosts: &[String]) -> io::Result<Vec<String>> {
        let mut kept: Vec<String> = Vec::with_capacity(hosts.len());
        for host in hosts {
            let name = host_name(host).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a host name"))?;
            if !kept.contains(&name) {
                kept.push(name);
            }
        }
        if kept.len() > HOSTS {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "too many hosts"));
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let was = std::mem::replace(&mut state.file.allowed_hosts, kept.clone());
        if let Err(error) = self.keep(&mut state) {
            state.file.allowed_hosts.retain(|host| was.contains(host));
            return Err(error);
        }
        Ok(kept)
    }

    /// Whether user and pass are the service's own, and what a session made from them rests on.
    /// Compared in constant time: both are HMACs under a random per-process key, so neither the
    /// comparison nor a length difference leaks.
    pub fn check_password(&self, user: &str, pass: &str) -> Option<Basis> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let expected_pass = hmac::sign(&self.secret, state.file.password.as_bytes());
        let basis = Basis { generation: state.generation, by: None, password: true, setup: None };
        drop(state);
        let expected_user = hmac::sign(&self.secret, crate::USERNAME.as_bytes());
        let pass_ok = hmac::verify(&self.secret, pass.as_bytes(), expected_pass.as_ref()).is_ok();
        let user_ok = hmac::verify(&self.secret, user.as_bytes(), expected_user.as_ref()).is_ok();
        (user_ok && pass_ok).then_some(basis)
    }

    /// What a session asked for now would rest on: the password in use.
    pub fn basis(&self) -> Basis {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Basis { generation: state.generation, by: None, password: false, setup: None }
    }

    /// Whether the password is still the one of this basis, and a device still signed in. Nothing
    /// is written, and the device isn't taken for seen.
    pub fn stands(&self, generation: u64, device: Option<&str>) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.generation == generation && device.is_none_or(|id| state.file.devices.iter().any(|d| d.id == id && d.expires_s > now_ms() / 1000))
    }

    /// Which password this process has now, counted.
    pub fn generation(&self) -> u64 {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.generation
    }

    /// Whether the session that was just made is still the one here: not signed out since, nor made
    /// anew by the device's key in between. `made`: when it was (Device::created_ms); None: any that
    /// wasn't made by the key alone.
    pub fn still_signed_in(&self, id: &str, made: Option<u64>) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.file.devices.iter().any(|d| d.id == id && !d.by_key && made.is_none_or(|at| d.created_ms == at))
    }

    /// Whether a device signed in at this computer's own address, and so is let in at that alone.
    pub fn is_here(&self, id: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.file.devices.iter().any(|d| d.id == id && d.here)
    }

    /// How a device's session was made.
    pub fn kind(&self, id: &str) -> Option<SessionKind> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.file.devices.iter().find(|d| d.id == id).map(|d| d.kind)
    }

    /// A refused attempt, and the wait it must serve before it is answered: none for the first
    /// three, then 250 ms doubling to 5 s. Per process, not per address: through the tunnel every
    /// visitor arrives from loopback, so there is no visitor address to count against.
    pub fn note_failure(&self) -> Duration {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.failed_at.is_some_and(|at| at.elapsed() >= FAILURES_KEPT) {
            state.failures = 0;
        }
        state.failures = state.failures.saturating_add(1);
        state.failed_at = Some(Instant::now());
        delay_after(state.failures)
    }

    /// Signs a device in: its name cleaned, a fresh id and a token. None when what it rests on no
    /// longer stands: the password was changed since, or the device that asked was signed out. A
    /// session a device asked for ends with that device's own at the latest. Past 100 devices those
    /// whose sessions are over go, and then the least recently seen, with those it paired: never the one
    /// that asks, or one it was paired through, so no session outlives the one it came from; and for a
    /// device that may sign out itself alone, only one it paired, or its code makes no session.
    /// `here`: it signs in at this computer's own address, and is let in at that alone.
    pub fn issue(&self, device_name: &str, kind: SessionKind, basis: &Basis, here: bool) -> io::Result<Option<Session>> {
        self.issue_as(device_name, kind, basis, None, Came { phone: None, here })
    }

    /// As `issue`, for a device that pairs with its key: under the id its key derives, in place of
    /// whatever record of that key was here (one that came by its key, or an earlier pairing).
    pub fn issue_keyed(&self, id: &DeviceId, key: &str, device_name: &str, kind: SessionKind, basis: &Basis, here: bool) -> io::Result<Option<Session>> {
        self.issue_as(device_name, kind, basis, Some((id, key)), Came { phone: None, here })
    }

    /// The same for a phone let in by the window's code, which is written down as one in the same step:
    /// whoever signs all of them out meanwhile finds it. `model`: "" when it didn't say.
    pub fn issue_phone(&self, id: &DeviceId, key: &str, name: &str, model: String, basis: &Basis) -> io::Result<Option<Session>> {
        self.issue_as(name, SessionKind::Token, basis, Some((id, key)), Came { phone: Some(model), here: false })
    }

    fn issue_as(&self, device_name: &str, kind: SessionKind, basis: &Basis, keyed: Option<(&DeviceId, &str)>, came: Came) -> io::Result<Option<Session>> {
        let now = now_ms();
        let mut expires_s = now / 1000 + kind.seconds();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if basis.generation != state.generation {
            return Ok(None);
        }
        if let Some(by) = &basis.by {
            let Some(asker) = state.file.devices.iter().find(|d| d.id == *by && d.expires_s > now / 1000) else { return Ok(None) };
            expires_s = expires_s.min(asker.expires_s);
        }
        let mut file = state.file.clone();
        if let Some((id, _)) = keyed {
            // (A device's code for itself.)
            if basis.by.as_ref() == Some(id) {
                return Ok(None);
            }
            file.devices.retain(|d| d.id != *id);
        }
        let mut gone = Vec::new();
        if file.devices.len() >= DEVICES {
            gone.extend(expired(&mut file, now));
        }
        if file.devices.len() >= DEVICES {
            let kept = paired_through(&file.devices, basis.by.as_ref());
            let its_own = basis.by.as_ref().filter(|by| !file.devices.iter().any(|d| d.id == **by && d.password)).map(|by| with_paired(&file.devices, by.clone()));
            let may_go = |d: &&Device| !kept.contains(&d.id) && its_own.as_ref().is_none_or(|own| own.contains(&d.id));
            let oldest = file.devices.iter().filter(may_go).min_by_key(|d| (d.seen_ms, d.created_ms)).map(|d| d.id.clone());
            let Some(oldest) = oldest else { return Ok(None) };
            let out = with_paired(&file.devices, oldest);
            file.devices.retain(|d| !out.contains(&d.id));
            gone.extend(out);
        }
        let (id, key) = match keyed {
            Some((id, key)) => (id.clone(), Some(key.to_owned())),
            None => (random_hex(&self.rng)?, None),
        };
        let device = Device { id, name: clean_name(device_name), created_ms: now, seen_ms: now, expires_s, kind, by: basis.by.clone(), key, password: basis.password, by_key: false, phone: came.phone, here: came.here, setup: basis.setup.clone().filter(|_| kind != SessionKind::Token) };
        let signed = format!("{}.{expires_s}", device.id);
        let token = format!("{signed}.{}", sign(&session_key(&file), &signed));
        file.devices.push(device.clone());
        self.save(&file)?;
        state.file = file;
        state.unsaved = false;
        Ok(Some(Session { token, device, expires_s, gone }))
    }

    /// An app signed in with a token takes its key: from here it is the device of that key, under the id
    /// the key derives (`derived`), with what it paired, in place of any record of that key here; and
    /// its token is a new one, as the one it had names an id that is gone. None when it isn't an app's,
    /// or has another key.
    pub fn take_key(&self, id: &str, key: &str, derived: &DeviceId) -> io::Result<Option<Session>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = state.file.clone();
        let Some(mut device) = file.devices.iter().find(|d| d.id == id && d.kind == SessionKind::Token).cloned() else { return Ok(None) };
        if device.key.as_deref().is_some_and(|there| there != key) {
            return Ok(None);
        }
        file.devices.retain(|d| d.id != id && d.id != *derived);
        for paired in &mut file.devices {
            if paired.by.as_deref() == Some(id) {
                paired.by = Some(derived.clone());
            }
        }
        device.id = derived.clone();
        device.key = Some(key.to_owned());
        device.by_key = false;
        file.devices.push(device.clone());
        let expires_s = device.expires_s;
        let signed = format!("{}.{expires_s}", device.id);
        let token = format!("{signed}.{}", sign(&session_key(&file), &signed));
        // In force whether or not it can be written, as a sign-out is: the key is in the list already, and
        // the device must not be here under two names.
        state.file = file;
        let _tried_later = self.keep(&mut state);
        Ok(Some(Session { token, device, expires_s, gone: Vec::new() }))
    }

    /// Signs a device in that proved its key, until then at the latest: its token is this server's own
    /// and lasts as long, whatever else the device has here. One that was paired here keeps what it
    /// has, but may sign out itself alone from then: its token says nothing of how it came. None when its
    /// id is another kind of session's, or a device's whose key this isn't (the list of keys is every
    /// server's to add to, and an id in it is whoever added it's word), or when there are 100 already:
    /// a key puts nobody out. One paired here through another device's session lasts no longer than
    /// that one, and has none once it is over.
    pub fn issue_for_key(&self, device: &DeviceId, name: &str, key: &str, until_s: u64) -> io::Result<Option<Session>> {
        let now = now_ms();
        let mut expires_s = until_s.min(now / 1000 + KEY_SECONDS);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if expires_s <= now / 1000 {
            return Ok(None);
        }
        let mut file = state.file.clone();
        let mut gone = Vec::new();
        if let Some(by) = file.devices.iter().find(|d| d.id == *device).and_then(|d| d.by.clone()) {
            let Some(parent) = file.devices.iter().find(|d| d.id == by && d.expires_s > now / 1000) else { return Ok(None) };
            expires_s = expires_s.min(parent.expires_s);
        }
        let device = match file.devices.iter_mut().find(|d| d.id == *device) {
            Some(there) if there.kind != SessionKind::Token || there.key.as_deref() != Some(key) => return Ok(None),
            Some(there) => {
                there.seen_ms = now;
                there.expires_s = there.expires_s.max(expires_s);
                there.password = false;
                there.clone()
            }
            None => {
                if file.devices.len() >= DEVICES {
                    gone.extend(expired(&mut file, now));
                }
                if file.devices.len() >= DEVICES {
                    return Ok(None);
                }
                let made = Device { id: device.clone(), name: clean_name(name), created_ms: now, seen_ms: now, expires_s, kind: SessionKind::Token, by: None, key: Some(key.to_owned()), password: false, by_key: true, phone: None, here: false, setup: None };
                file.devices.push(made.clone());
                made
            }
        };
        let signed = format!("{}.{expires_s}", device.id);
        let token = format!("{signed}.{}", sign(&session_key(&file), &signed));
        self.save(&file)?;
        state.file = file;
        state.unsaved = false;
        Ok(Some(Session { token, device, expires_s, gone }))
    }

    /// Devices with a key that were paired through another device's session, which is over (it ran
    /// out, or that device isn't here any more): they end with it.
    pub fn outlived(&self) -> Vec<DeviceId> {
        let now = now_ms() / 1000;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let devices = &state.file.devices;
        let over = |by: &DeviceId| !devices.iter().any(|d| d.id == *by && d.expires_s > now);
        devices.iter().filter(|d| d.key.is_some() && d.by.as_ref().is_some_and(over)).map(|d| d.id.clone()).collect()
    }

    #[cfg(test)]
    pub(crate) fn expire_for_test(&self, id: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = state.file.devices.iter_mut().find(|d| d.id == id) {
            d.expires_s = 1;
        }
    }

    /// The device a token was issued to, if its signature holds, it has not expired, that device
    /// is still listed, and it came the way it was made for. seen_ms follows use, and is written
    /// at most once a minute.
    pub fn verify(&self, token: &str, came_as: SessionKind) -> Option<DeviceId> {
        let (signed, sig) = token.rsplit_once('.')?;
        let (id, expires) = signed.split_once('.')?;
        let expires: u64 = expires.parse().ok()?;
        let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(sig).ok()?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if hmac::verify(&session_key(&state.file), signed.as_bytes(), &sig).is_err() {
            return None;
        }
        let now = now_ms();
        if expires <= now / 1000 {
            return None;
        }
        let device = state.file.devices.iter_mut().find(|d| d.id == id && d.kind == came_as)?;
        device.seen_ms = now;
        if state.saved_at.is_none_or(|at| at.elapsed() >= SAVED_EVERY) {
            state.saved_at = Some(Instant::now());
            // Best effort: the token is good whether or not this minute's seen_ms was written.
            let _ignored = self.save(&state.file).map(|()| state.unsaved = false);
        }
        Some(id.to_owned())
    }

    /// Says that a device signed in at this computer's own address. Best effort: it only says what it is.
    pub fn set_here(&self, id: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(device) = state.file.devices.iter_mut().find(|d| d.id == id) {
            if device.here {
                return;
            }
            device.here = true;
        }
        let _tried_later = self.keep(&mut state);
    }

    /// Writes what is in force and couldn't be written before (a full disk).
    pub fn save_again(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.unsaved {
            let _tried_later = self.keep(&mut state);
        }
    }

    /// Every device, in the order they signed in.
    pub fn devices(&self) -> Vec<Device> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.file.devices.clone()
    }

    /// The devices that signed in by their keys, paired by another Mac.
    pub fn by_key(&self) -> Vec<DeviceId> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.file.devices.iter().filter(|d| d.by_key).map(|d| d.id.clone()).collect()
    }

    /// Whether a device may sign another out: itself always, others when it gave the password.
    pub fn may_sign_out(&self, asker: &str, id: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        asker == id || state.file.devices.iter().any(|d| d.id == asker && d.password)
    }

    /// Ends a device's sessions by forgetting it, and those of every device it paired, and they
    /// paired in turn. Which went: none when it wasn't listed. They are out from here; the file is
    /// written before the answer, so a restart agrees, and the error says when it couldn't be.
    pub fn revoke(&self, id: &str) -> (Vec<DeviceId>, io::Result<()>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.file.devices.iter().any(|d| d.id == id) {
            return (Vec::new(), Ok(()));
        }
        let gone = with_paired(&state.file.devices, id.to_owned());
        state.file.devices.retain(|d| !gone.contains(&d.id));
        let kept = self.keep(&mut state);
        (gone, kept)
    }

    /// Writes what is in force now, remembering when it couldn't be.
    fn keep(&self, state: &mut State) -> io::Result<()> {
        let kept = self.save(&state.file);
        state.unsaved = kept.is_err();
        kept
    }

    fn save(&self, file: &AuthFile) -> io::Result<()> {
        save(&self.path, &self.rng, file)
    }
}

/// Takes out the devices whose sessions are over, with those they paired: which went.
fn expired(file: &mut AuthFile, now_ms: u64) -> Vec<DeviceId> {
    let over: Vec<DeviceId> = file.devices.iter().filter(|d| d.expires_s <= now_ms / 1000).map(|d| d.id.clone()).collect();
    let gone: Vec<DeviceId> = over.into_iter().flat_map(|id| with_paired(&file.devices, id)).collect();
    file.devices.retain(|d| !gone.contains(&d.id));
    gone
}

/// A device, those it paired, and those they paired in turn.
fn with_paired(devices: &[Device], id: DeviceId) -> Vec<DeviceId> {
    let mut all = vec![id];
    let mut at = 0;
    while let Some(by) = all.get(at).cloned() {
        let paired = devices.iter().filter(|d| d.by.as_ref() == Some(&by) && !all.contains(&d.id)).map(|d| d.id.clone());
        let paired: Vec<DeviceId> = paired.collect();
        all.extend(paired);
        at += 1;
    }
    all
}

/// A device, the one that paired it, and so on to the first.
fn paired_through(devices: &[Device], id: Option<&DeviceId>) -> Vec<DeviceId> {
    let mut all = Vec::new();
    let mut next = id;
    while let Some(id) = next.filter(|id| !all.contains(*id)) {
        all.push(id.clone());
        next = devices.iter().find(|d| d.id == *id).and_then(|d| d.by.as_ref());
    }
    all
}

/// What an Authorization header names, if it is one of the two forms the service takes.
pub fn parse_authorization(header: &str) -> Option<Credential> {
    let (scheme, rest) = header.split_once(' ')?;
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    if scheme.eq_ignore_ascii_case("basic") {
        let decoded = base64::engine::general_purpose::STANDARD.decode(rest).ok()?;
        let pair = String::from_utf8(decoded).ok()?;
        let (user, pass) = pair.split_once(':')?;
        return Some(Credential::Basic { user: user.to_owned(), pass: pass.to_owned() });
    }
    if scheme.eq_ignore_ascii_case("bearer") {
        return Some(Credential::Bearer(rest.to_owned()));
    }
    None
}

/// The session cookie's name: cookies ignore ports, so instances on other ports need their own
/// names; one reached at a default port (a host written without one) uses the plain name. Over TLS
/// it is a __Host- cookie, which only this host itself can set: a sibling (another route on the
/// tunnel) can't add a second one, which would be refused.
pub fn cookie_name(port: u16, secure: bool) -> String {
    let prefix = if secure { "__Host-" } else { "" };
    match port {
        80 | 443 => format!("{prefix}inbox_session"),
        port => format!("{prefix}inbox_session_{port}"),
    }
}

/// A cookie's value from a Cookie header ("a=b; c=d") when the name matches exactly. The header
/// is read here rather than through a crate: one name is wanted and nothing is decoded.
pub fn session_cookie<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header.split(';').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key.trim() == name).then_some(value.trim())
    })
}

/// A Set-Cookie value for a session token: the whole site, HTTPS-only when the request was, and
/// on loopback never sent because another site led there.
pub fn set_cookie(name: &str, session: &Session, secure: bool) -> String {
    let kind = session.device.kind;
    let same_site = if kind == SessionKind::LoopbackCookie { "Strict" } else { "Lax" };
    let left = session.expires_s.saturating_sub(session.device.created_ms / 1000);
    let mut cookie = format!("{name}={}; Path=/; HttpOnly; SameSite={same_site}; Max-Age={left}", session.token);
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// A Set-Cookie value that removes a session cookie.
pub fn clear_cookie(name: &str, secure: bool) -> String {
    let mut cookie = format!("{name}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// The HMAC key session tokens are signed with: HMAC(salt, "inbox-session-v1" and the password), so
/// changing the password ends every session, and a token is no test of the password without the
/// salt.
fn session_key(file: &AuthFile) -> hmac::Key {
    let mut derive = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, file.salt.as_bytes()));
    derive.update(SESSION_LABEL);
    derive.update(file.password.as_bytes());
    hmac::Key::new(hmac::HMAC_SHA256, derive.sign().as_ref())
}

/// A token's signature over "<device id>.<expires>": base64url without padding.
fn sign(key: &hmac::Key, signed: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hmac::sign(key, signed.as_bytes()).as_ref())
}

/// The delay after this many consecutive failures: the first three wait for nothing.
fn delay_after(failures: u32) -> Duration {
    if failures <= FREE_ATTEMPTS {
        return Duration::ZERO;
    }
    // Past five doublings it is already over the cap.
    let doublings = (failures - FREE_ATTEMPTS - 1).min(5);
    Duration::from_millis(FIRST_DELAY_MS << doublings).min(MAX_DELAY)
}

/// A device's name as it is kept: control characters dropped, trimmed, at most 80 characters,
/// and "Unnamed device" when nothing is left.
fn clean_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return "Unnamed device".to_owned();
    }
    cleaned.chars().take(NAME_LEN).collect()
}

/// The most allowed hosts kept.
const HOSTS: usize = 32;

/// A host name as it is kept, lowercase; None for anything else: a port, an address, a name of this
/// computer's own (a page on loopback must not become an allowed host).
pub fn host_name(text: &str) -> Option<String> {
    let name = text.trim().to_ascii_lowercase();
    let labels: Vec<&str> = name.split('.').collect();
    let label = |l: &&str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let last_is_a_name = labels.last().is_some_and(|l| l.bytes().any(|b| b.is_ascii_alphabetic()));
    let own = name == "localhost" || name.ends_with(".localhost");
    (name.len() <= 253 && labels.len() >= 2 && labels.iter().all(label) && last_is_a_name && !own).then_some(name)
}

/// The salt of a new session key: 32 random bytes as base64url.
fn new_salt(rng: &SystemRandom) -> io::Result<String> {
    let mut bytes = [0u8; SALT_LEN];
    rng.fill(&mut bytes).map_err(|_| io::Error::other("no random source"))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// Makes a file readable by its owner alone, when it isn't.
fn owner_only(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if std::fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(windows)]
    inbox_platform::restrict_owner_file(path)?;
    Ok(())
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Whether a password is one new_password makes.
fn generated(password: &str) -> bool {
    password.len() == PASSWORD_LEN && password.bytes().all(|b| ALPHABET.contains(&b))
}

/// A new password: 32 characters of base64's url-safe alphabet, each from 6 random bits, so
/// every character is equally likely.
fn new_password(rng: &SystemRandom) -> io::Result<String> {
    let mut bytes = [0u8; PASSWORD_LEN];
    rng.fill(&mut bytes).map_err(|_| io::Error::other("no random source"))?;
    Ok(bytes.iter().map(|b| char::from(ALPHABET[usize::from(b & 0x3f)])).collect())
}

/// 16 lowercase hex characters from the system's random source: a device id, a temp file's
/// suffix.
fn random_hex(rng: &SystemRandom) -> io::Result<String> {
    let mut bytes = [0u8; 8];
    rng.fill(&mut bytes).map_err(|_| io::Error::other("no random source"))?;
    Ok(hex(&bytes))
}

/// Lowercase hex, two characters a byte.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        // Writing to a String cannot fail.
        let _ignored = write!(s, "{b:02x}");
    }
    s
}

/// Unix milliseconds, 0 for a clock set before 1970.
fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Writes the file beside itself with mode 0600, flushed, then renamed in: a crash leaves the old
/// file whole, and the new one is never readable by others.
fn save(path: &Path, rng: &SystemRandom, file: &AuthFile) -> io::Result<()> {
    use std::io::Write as _;
    let text = serde_json::to_vec_pretty(file).map_err(io::Error::other)?;
    let tmp = path.with_file_name(format!("{FILE}.{}.tmp", random_hex(rng)?));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let written = options.open(&tmp).and_then(|mut f| f.write_all(&text).and_then(|()| f.sync_all()));
    if let Err(e) = written {
        let _ignored = std::fs::remove_file(&tmp);
        return Err(e);
    }
    #[cfg(windows)]
    if let Err(e) = inbox_platform::restrict_owner_file(&tmp) {
        let _ignored = std::fs::remove_file(&tmp);
        return Err(e);
    }
    #[cfg(unix)]
    let replaced = std::fs::rename(&tmp, path);
    #[cfg(windows)]
    let replaced = inbox_platform::atomic_replace(&tmp, path);
    if let Err(e) = replaced {
        let _ignored = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}
