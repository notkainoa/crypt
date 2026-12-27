//! This server among the person's others: its key and the list, the listener the others reach, and
//! how it reaches them.
//!
//! The key (mesh-key) and the list (mesh.json) are in the profile, its owner's alone. A profile that
//! was copied, or whose key was made on another computer, has no mesh: the copied key is never used,
//! and joining again makes a new one. Nothing listens on the network until there is another server, a
//! device's key, or a person's own act that asks for it (an invitation, Settings › Servers open).
pub mod join;
pub mod listener;
pub mod peers;
pub mod phones;
pub mod reach;
pub mod routes;
pub mod tls;

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use inbox_api::mesh::{Address, DeviceView, MeshView, Reach, ServerKind, ServerState, ServerView, Trust, Via};
use inbox_engine::mesh::{MeshHandle, Why};
use inbox_mesh::{Device, Facts, Identity, Kind, List, PublicKey, Server, ServerId};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;

use crate::connections::Places;
use crate::http::Served;
use reach::{Computer, Place};

/// The key's and the list's files in a profile.
const KEY_FILE: &str = "mesh-key";
const LIST_FILE: &str = "mesh.json";
/// The most of either that is read.
const KEY_MAX: u64 = 4 * 1024;
const LIST_MAX: u64 = 4 * 1024 * 1024;
/// The layout of LIST_FILE.
const VERSION: u32 = 1;
/// How long after comparing lists with another server this one vouches for a device: a removal made
/// anywhere ends that device everywhere within it.
const VOUCH: Duration = Duration::from_secs(24 * 60 * 60);
/// A comparison is written down at most this often.
const COMPARED_EVERY: Duration = Duration::from_secs(10 * 60);
/// A clock that far behind one that was right is wrong.
const SKEW_MS: i64 = 5 * 60 * 1000;
/// How often the view is made again: with other servers, and without.
const LOOK: Duration = Duration::from_secs(2);
const LOOK_ALONE: Duration = Duration::from_secs(15);
/// The view is said at most this often.
const SAID_EVERY: Duration = Duration::from_secs(1);
/// Devices' keys added here within an hour, and in the list at once: the list keeps removed ones for
/// good, so one device must not be able to fill it.
const KEYS_HOUR: usize = 16;
const HOUR: Duration = Duration::from_secs(60 * 60);
const KEYS: usize = 100;
/// How long telling the others that this server leaves may take, and how long they may take to have
/// all it had.
const GOODBYE: Duration = Duration::from_millis(1500);
const LEAVE: Duration = Duration::from_secs(2);

/// Why there is no mesh here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Off {
    /// This build has no keys.
    Unsupported,
    /// The profile is a copy of another folder's: that one is the server.
    Copied,
    /// The key was made on another computer.
    OtherComputer,
    /// The key or the list can't be read, or one is there without the other.
    Unreadable,
    /// This computer's own id can't be read, so a copy couldn't be told.
    NoMachine,
}

impl Off {
    /// The word a client gets.
    pub fn word(self) -> &'static str {
        match self {
            Off::Unsupported => "unsupported",
            Off::Copied => "copied",
            Off::OtherComputer => "other_computer",
            Off::Unreadable => "unreadable",
            Off::NoMachine => "no_machine",
        }
    }

    /// Whether the person can join again, with a new key.
    fn can_begin_again(self) -> bool {
        matches!(self, Off::OtherComputer | Off::Unreadable)
    }
}

enum State {
    On(Box<Own>),
    Off(Off),
}

/// This server's own.
struct Own {
    identity: Arc<Identity>,
    tls: tls::Own,
    list: List,
    /// When keys were added here, lately.
    added: Vec<std::time::Instant>,
    reach: Reach,
    /// When lists were last compared with another server (UTC ms), and as last written.
    compared_ms: Option<i64>,
    compared_saved: Option<i64>,
    /// Another server removed this one, and which did, by its name.
    removed: bool,
    removed_by: Option<String>,
    /// What the person calls this Mac, when it isn't the computer's own name.
    name: Option<String>,
    /// What is in force couldn't be written.
    unsaved: bool,
}

impl Own {
    fn me(&self) -> ServerId {
        self.identity.id()
    }
    fn others(&self) -> impl Iterator<Item = &Server> {
        let me = self.me();
        self.list.servers().iter().filter(move |s| s.id != me)
    }
    fn alone(&self) -> bool {
        self.others().next().is_none()
    }
    /// Alone, and no device's key either.
    fn lone(&self) -> bool {
        self.alone() && !self.list.devices().iter().any(|d| d.removed_ms.is_none())
    }
    /// The device a key would be here, when it may be one; nothing is changed.
    fn may_add(&self, name: &str, key: PublicKey) -> Result<Device, AddRefused> {
        if self.removed {
            return Err(AddRefused::Off);
        }
        if self.identity.public() == key || self.list.server_for_key(&key).is_some() {
            return Err(AddRefused::Taken);
        }
        let id = inbox_mesh::device_id(&key);
        let there = self.list.device(&id).is_some_and(|d| d.removed_ms.is_none());
        if there && self.list.vouchers(&id).contains(&self.me().0) {
            return Err(AddRefused::There);
        }
        if self.added.iter().filter(|at| at.elapsed() < HOUR).count() >= KEYS_HOUR || !there && self.list.devices().iter().filter(|d| d.removed_ms.is_none()).count() >= KEYS {
            return Err(AddRefused::Many);
        }
        let device = Device { id, name: reach::clean(name), key, added_by: self.identity.id(), added_ms: now_ms(), removed_ms: None };
        self.list.may_add_device(&self.identity, &device).map_err(AddRefused::of)?;
        Ok(device)
    }
    /// Another list in this one's place: its revision goes on from here.
    fn replace_list(&mut self, mut list: List) -> List {
        list.resume(self.list.revision().saturating_add(1));
        std::mem::replace(&mut self.list, list)
    }
}

/// LIST_FILE as it is written.
#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    /// base64url of the list's own bytes.
    list: String,
    reach: Reach,
    #[serde(default)]
    compared_ms: Option<i64>,
    #[serde(default)]
    removed: bool,
    #[serde(default)]
    removed_by: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    revision: u64,
}

/// This server, as the routes, the guard and the engine (Peers) know it.
pub struct Core {
    profile: PathBuf,
    version: String,
    place: Place,
    computer: Computer,
    runtime: Handle,
    served: OnceLock<Weak<Served>>,
    state: Mutex<State>,
    /// Rises with every change of who is who: what is open looks again.
    changed: watch::Sender<u64>,
    /// Whether to listen, or where, may have changed.
    nudge: Notify,
    /// The view may have changed.
    look: Notify,
    /// Where it listens now.
    bound: Mutex<Vec<SocketAddr>>,
    binding: watch::Sender<u64>,
    pub(crate) table: peers::Table,
    pub(crate) invites: join::Invites,
    pub(crate) offers: join::Offers,
    pub(crate) challenges: routes::Challenges,
    pub(crate) phones: phones::Phones,
    /// One join, invitation or new key at a time.
    joining: tokio::sync::Mutex<()>,
}

impl Core {
    /// This server's key and list, made when the profile has none. `claimed`: the person says that
    /// this copy of a profile is the profile.
    pub async fn open(profile: &Path, version: &str, claimed: bool, place: Place, runtime: Handle) -> Arc<Core> {
        let computer = place.computer().await;
        let copy = inbox_store::plan::copy_of(profile).is_some();
        let state = match opened(profile, &computer, copy, claimed) {
            Ok(own) => State::On(Box::new(own)),
            Err(off) => State::Off(off),
        };
        if let State::Off(off) = &state
            && *off != Off::Unsupported
        {
            crate::say!("inbox: no other servers here ({})", off.word());
        }
        Arc::new(Core {
            profile: profile.to_owned(),
            version: version.to_owned(),
            place,
            computer,
            runtime,
            served: OnceLock::new(),
            state: Mutex::new(state),
            changed: watch::channel(0).0,
            nudge: Notify::new(),
            look: Notify::new(),
            bound: Mutex::new(vec![]),
            binding: watch::channel(0).0,
            table: peers::Table::default(),
            invites: join::Invites::default(),
            offers: join::Offers::default(),
            challenges: routes::Challenges::new(),
            phones: phones::Phones::default(),
            joining: tokio::sync::Mutex::new(()),
        })
    }

    /// Whether the engine is given this (Options::peers): not where there is no mesh at all. A
    /// profile whose key must be made again is given it too, for when it is.
    pub fn engine_may_ask(&self) -> bool {
        match &*self.lock() {
            State::On(_) => true,
            State::Off(off) => off.can_begin_again(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn served(&self) -> Option<Arc<Served>> {
        self.served.get()?.upgrade()
    }

    fn engine(&self) -> Option<MeshHandle> {
        Some(self.served()?.hub.engine_mesh())
    }

    /// Reads this server's own; None where there is no mesh.
    fn with<T>(&self, read: impl FnOnce(&Own) -> T) -> Option<T> {
        match &*self.lock() {
            State::On(own) => Some(read(own)),
            State::Off(_) => None,
        }
    }

    /// Changes it, and what follows from that: written, told to what is open and to the others.
    /// `change` answers what it found and the ids that went; an error means nothing was changed.
    fn change<T, E>(self: &Arc<Self>, change: impl FnOnce(&mut Own) -> Result<(T, Vec<String>), E>) -> Option<Result<(T, io::Result<()>), E>> {
        let (found, gone, kept) = {
            let mut state = self.lock();
            let State::On(own) = &mut *state else { return None };
            match change(own) {
                Ok((found, gone)) => {
                    let me = own.me();
                    if own.list.server(&me.0).is_none() {
                        own.removed = true;
                    }
                    (found, gone, self.keep(own))
                }
                Err(error) => return Some(Err(error)),
            }
        };
        self.after_change(gone);
        Some(Ok((found, kept)))
    }

    /// Writes it, remembering when it couldn't be.
    fn keep(&self, own: &mut Own) -> io::Result<()> {
        let kept = save(&self.profile, own);
        own.unsaved = kept.is_err();
        if kept.is_ok() {
            own.compared_saved = own.compared_ms;
        }
        kept
    }

    /// What a change of the list means to everything else here.
    fn after_change(self: &Arc<Self>, gone: Vec<String>) {
        let removed = self.with(|own| own.removed) == Some(true);
        if removed {
            self.trust_lost();
        }
        self.changed.send_modify(|n| *n += 1);
        if let Some(engine) = self.engine() {
            engine.changed();
        }
        self.table.reconcile(self);
        self.nudge.notify_one();
        self.look.notify_one();
        self.table.nudge_all();
        // A device that went is signed out here, with those it paired here; they are gone from the
        // list too. Not on a Mac that was removed: the list took what it added with it, and those were
        // paired here.
        if !removed && let Some(served) = self.served() {
            for id in gone.iter().filter(|id| !id.starts_with("s_")) {
                self.sign_out(&served, id);
            }
        }
    }

    /// Another Mac removed this one: what the others' list vouched for here goes. Every device that
    /// signed in by its key (paired on another Mac) is signed out, with what they paired here; only those
    /// paired on this Mac itself stay, and this computer's own programs. (A device's id is its key's, so
    /// one paired here, on another Mac too, is this Mac's own record of it.)
    fn trust_lost(self: &Arc<Self>) {
        let Some(served) = self.served() else { return };
        for id in served.auth.by_key() {
            let (gone, _kept) = served.auth.revoke(&id);
            served.push.signed_out(&gone, None);
            served.pairing.forget(&gone);
        }
    }

    fn sign_out(self: &Arc<Self>, served: &Served, id: &str) {
        let (out, _kept) = served.auth.revoke(id);
        // Disconnected on another Mac: a phone that was lost hears of it here as well.
        served.push.signed_out(&out, None);
        served.pairing.forget(&out);
        self.devices_gone(&out);
        // Its key too when it has no session here, or never had one: the key alone signs in.
        let _kept = self.remove_device(id);
    }

    /// Whether a device whose key was just taken is still signed in here, by the session that was made for
    /// it (`made`, as Auth::still_signed_in takes it). If it was signed out while that was done, nobody
    /// found its key in the list yet: it goes now, with a session the key may have made meanwhile.
    /// `before`: the key was in the list already (another Mac's phone, say). Then it isn't this one's to
    /// take away: it would go on every Mac, and the phone would take its mail off.
    pub fn still_there(self: &Arc<Self>, served: &Served, id: &str, made: Option<u64>, before: bool) -> bool {
        let there = served.auth.still_signed_in(id, made);
        if !there && !before {
            self.sign_out(served, id);
        }
        there
    }

    /// Devices were signed out here (with those they paired): their keys go everywhere.
    pub fn devices_gone(self: &Arc<Self>, ids: &[String]) {
        let listed = self.with(|own| ids.iter().any(|id| own.list.device(id).is_some()));
        if listed == Some(true) {
            let _done = self.change(|own| {
                let me = own.identity.clone();
                let mut all = Vec::new();
                for id in ids {
                    if own.list.device(id).is_some() {
                        all.extend(own.list.remove(&me, id, &[], now_ms()));
                    }
                }
                // All of them are signed out once more now that the key is gone (after_change): one that began
                // a session by its key since it was signed out has it taken away again, and can begin no other.
                Ok::<_, std::convert::Infallible>(((), all))
            });
        }
    }

    /// Removes a device's key, when the list has it.
    pub fn remove_device(self: &Arc<Self>, id: &str) -> Option<io::Result<()>> {
        if self.with(|own| own.list.device(id).is_some()) != Some(true) {
            return None;
        }
        match self.change(|own| Ok::<_, std::convert::Infallible>(((), own.list.remove(&own.identity.clone(), id, &[], now_ms())))) {
            Some(Ok(((), kept))) => Some(kept),
            _ => None,
        }
    }

    /// A new password ends every device that signed in with a code of this server's.
    pub fn own_devices_gone(self: &Arc<Self>) {
        let ids = self.with(|own| {
            let me = own.me().0;
            own.list.devices().iter().filter(|d| d.removed_ms.is_none() && own.list.vouchers(&d.id).contains(&me)).map(|d| d.id.clone()).collect::<Vec<_>>()
        });
        if let Some(ids) = ids.filter(|ids| !ids.is_empty()) {
            self.devices_gone(&ids);
        }
    }

    /// Whether `add_device` would take this key now: asked before anything else is made for it.
    pub fn may_add(&self, name: &str, key: PublicKey) -> Result<(), AddRefused> {
        match self.with(|own| own.may_add(name, key)) {
            Some(Ok(_)) | Some(Err(AddRefused::There)) => Ok(()),
            Some(Err(refused)) => Err(refused),
            None => Err(AddRefused::Off),
        }
    }

    /// Adds a device's key, under the id it derives; or, one another Mac paired already, this server's
    /// voucher for it: one device, kept while any Mac that paired it is one of them. A key is never
    /// replaced (sign out and connect again for another), and one signed out is out for good.
    pub fn add_device(self: &Arc<Self>, name: &str, key: PublicKey) -> Result<(), AddRefused> {
        let added = self.change(|own| {
            let device = own.may_add(name, key)?;
            own.added.retain(|at| at.elapsed() < HOUR);
            let me = own.identity.clone();
            own.list.add_device(&me, device).map_err(AddRefused::of)?;
            own.added.push(std::time::Instant::now());
            Ok(((), vec![]))
        });
        match added {
            Some(Ok(_)) | Some(Err(AddRefused::There)) => Ok(()),
            Some(Err(refused)) => Err(refused),
            None => Err(AddRefused::Off),
        }
    }

    /// Where Tailscale's own proxy leads to this service: names and ports.
    pub async fn served_at(&self, port: u16) -> Vec<(String, u16)> {
        self.place.served_at(port).await
    }

    pub async fn serve_no_more(&self, port: u16) -> bool {
        self.place.serve_no_more(port).await
    }

    /// This server's id; None where there is no mesh.
    pub fn id(&self) -> Option<String> {
        self.with(|own| own.me().0)
    }

    pub fn off(&self) -> Option<Off> {
        match &*self.lock() {
            State::On(_) => None,
            State::Off(off) => Some(*off),
        }
    }

    /// The server with this key, while it is a member and this one is too.
    pub fn member(&self, key: &PublicKey) -> Option<ServerId> {
        self.with(|own| {
            if own.removed || own.identity.public() == *key {
                return None;
            }
            own.list.server_for_key(key).map(|s| s.id.clone())
        })?
    }

    pub fn is_member(&self, id: &str) -> bool {
        self.with(|own| !own.removed && own.me().0 != id && own.list.server(id).is_some()) == Some(true)
    }

    /// Whether an id was a server's or a device's, and is removed for good.
    pub fn was_removed(&self, id: &str) -> bool {
        self.with(|own| own.list.removed(id)) == Some(true)
    }

    /// The same, when this server is still one to say so: not when its list can't be read, nor when
    /// another removed it, which takes out of the list what is still signed in here.
    pub fn says_removed(&self, id: &str) -> bool {
        self.with(|own| !own.removed && own.list.removed(id)) == Some(true)
    }

    /// A device with a key, not removed, when this server is still one to say so.
    pub fn device(&self, id: &str) -> Option<Device> {
        self.with(|own| if own.removed { None } else { own.list.device(id).cloned() })?
    }

    /// Whether a device, removed or not, has this key.
    pub fn device_with(&self, key: &PublicKey) -> bool {
        self.with(|own| own.list.devices().iter().any(|d| d.key == *key)) == Some(true)
    }

    fn vouches_until_own(own: &Own) -> Option<u64> {
        if own.removed {
            return None;
        }
        let now = now_ms();
        let from = if own.alone() {
            now
        } else {
            let compared = own.compared_ms?;
            // From a clock that was ahead: it says nothing of how long ago that was.
            if compared > now + SKEW_MS {
                return None;
            }
            compared.min(now)
        };
        let until = from + VOUCH.as_millis() as i64;
        (until > now).then(|| (until / 1000).max(0) as u64)
    }

    /// Until when this server vouches for a device (Unix seconds): a day from when it last compared
    /// lists with another, or from now when it is the only one. None: it has been too long.
    pub fn vouches_until(&self) -> Option<u64> {
        self.with(Self::vouches_until_own)?
    }

    /// Whether this Mac is linked to other Macs (mesh on, not removed, not alone) and has been out
    /// of touch with them for too long to vouch for devices.
    pub fn apart(&self) -> bool {
        self.with(|own| !own.removed && !own.alone() && Self::vouches_until_own(own).is_none()) == Some(true)
    }

    /// Lists were compared with a member, over a connection that proved its key.
    fn compared(&self) {
        let mut state = self.lock();
        let State::On(own) = &mut *state else { return };
        let now = now_ms();
        own.compared_ms = Some(now);
        if own.compared_saved.is_none_or(|at| (now - at).unsigned_abs() >= COMPARED_EVERY.as_millis() as u64) {
            let _later = self.keep(own);
        }
    }

    /// A member's list, taken in: whether it said anything new. An error: it wasn't one, or another
    /// mesh's, and nothing was taken.
    pub fn merge(self: &Arc<Self>, theirs: &[u8]) -> Result<bool, inbox_mesh::Error> {
        // The same, byte for byte: nothing to read.
        if self.list_bytes().is_some_and(|ours| ours == theirs) {
            self.compared();
            return Ok(false);
        }
        let merged = {
            let mut state = self.lock();
            let State::On(own) = &mut *state else { return Err(inbox_mesh::Error::Unsupported) };
            if own.removed {
                return Err(inbox_mesh::Error::Removed);
            }
            let said = own.list.server(&own.me().0).map(|s| s.facts.counter);
            let mine = |list: &List, me: &ServerId| -> std::collections::BTreeSet<String> {
                let servers = list.servers().iter().filter(|s| s.added_by == *me && s.id != *me).map(|s| s.id.0.clone());
                servers.chain(list.devices().iter().filter(|d| list.vouchers(&d.id).contains(&me.0)).map(|d| d.id.clone())).collect()
            };
            let before = mine(&own.list, &own.me());
            let merged = own.list.merge(theirs)?;
            let now = now_ms();
            own.compared_ms = Some(now);
            if !merged.changed {
                None
            } else {
                let me = own.me();
                if own.list.server(&me.0).is_none() {
                    own.removed = true;
                    own.removed_by = remover(&own.list, &me.0).or_else(|| only_other(own));
                }
                // A backup was restored here: the others have heard more of this server than it
                // knows it said. What it says from here goes past that.
                // So is one whose list has what this server added and its profile doesn't.
                let mut restored = !mine(&own.list, &me).is_subset(&before);
                if let (Some(before), Some(facts)) = (said, own.list.server(&me.0).map(|s| s.facts.clone()))
                    && facts.counter > before
                {
                    restored = true;
                    let identity = own.identity.clone();
                    let _past = own.list.say(&identity, facts);
                }
                let _later = self.keep(own);
                Some((merged.removed, restored))
            }
        };
        let changed = merged.is_some();
        if let Some((gone, restored)) = merged {
            if restored && let Some(engine) = self.engine() {
                crate::say!("inbox: this profile is older than the other Macs know it: nothing that was due goes out by itself");
                engine.restored();
            }
            self.after_change(gone);
        }
        Ok(changed)
    }

    /// A member answered that this server was removed. Which one did it isn't said: it is known when
    /// there is only one other.
    fn told_removed(self: &Arc<Self>) {
        let _done = self.change(|own| {
            own.removed = true;
            own.removed_by = only_other(own);
            Ok::<_, std::convert::Infallible>(((), vec![]))
        });
    }

    /// The list's bytes and their digest, for a member.
    fn list_bytes(&self) -> Option<Vec<u8>> {
        self.with(|own| (!own.removed).then(|| own.list.to_bytes()))?
    }

    fn digest(&self) -> Option<String> {
        self.list_bytes().map(|bytes| digest(&bytes))
    }

    /// Removes another server, with the devices it added and every server its cascade takes
    /// (`List::cascade`: those no current member outside it vouches for, voucher cycles among them
    /// included). `keep`, the person's own on this Mac, may name only servers outside that cascade: it
    /// never keeps one the cascade takes. None: it isn't there.
    pub fn remove_server(self: &Arc<Self>, id: &str, keep: Option<&[String]>) -> Option<io::Result<()>> {
        if !self.is_member(id) {
            return None;
        }
        // Each server that goes is told of it once, while it is still reached: it hears at its next
        // request all the same, but one that went because it was invited by this one may find nobody
        // listening by then (this Mac alone listens no more).
        let others = self.with(|own| own.others().map(|s| s.id.0.clone()).collect::<Vec<_>>()).unwrap_or_default();
        let words: Vec<(String, peers::LastWord)> = others.into_iter().filter_map(|m| self.table.last_word(&m).map(|w| (m, w))).collect();
        let removed = self.change(|own| {
            let me = own.identity.clone();
            let gone = match keep {
                None => own.list.remove_cascading(&me, id, now_ms()),
                Some(keep) => {
                    let cascade = own.list.cascade(id);
                    // (One kept that is gone meanwhile would undo the whole removal.)
                    let keep: Vec<String> = keep.iter().filter(|k| !cascade.contains(k) && own.list.server(k).is_some()).cloned().collect();
                    own.list.remove(&me, id, &keep, now_ms())
                }
            };
            if !own.list.removed(id) {
                return Err(inbox_mesh::Error::Invalid);
            }
            Ok(((), gone))
        });
        if let Some(bytes) = self.list_bytes() {
            for (_, last) in words.into_iter().filter(|(m, _)| !self.is_member(m)) {
                let bytes = bytes.clone();
                self.runtime.spawn(async move { last.say(bytes).await });
            }
        }
        match removed {
            Some(Ok(((), kept))) => Some(kept),
            // (The list is full, say: it is still there.)
            Some(Err(_)) => Some(Err(io::Error::other("not removed"))),
            None => None,
        }
    }

    pub fn reach(&self) -> Option<Reach> {
        self.with(|own| own.reach)
    }

    pub fn set_reach(self: &Arc<Self>, reach: Reach) -> Option<io::Result<()>> {
        let set = self.change(|own| {
            own.reach = reach;
            Ok::<_, std::convert::Infallible>(((), vec![]))
        });
        match set {
            Some(Ok(((), kept))) => Some(kept),
            _ => None,
        }
    }

    /// The server the person wants an account fetched by.
    pub fn prefer(self: &Arc<Self>, account: &str, server: Option<&str>) -> Option<Result<io::Result<()>, inbox_mesh::Error>> {
        let set = self.change(|own| {
            if server.is_some_and(|id| own.list.server(id).is_none()) {
                return Err(inbox_mesh::Error::Invalid);
            }
            let me = own.identity.clone();
            own.list.prefer(&me, account, server, now_ms())?;
            Ok(((), vec![]))
        })?;
        Some(set.map(|((), kept)| kept))
    }

    /// What this Mac is called.
    fn name(&self) -> String {
        self.with(|own| own.name.clone()).flatten().unwrap_or_else(|| self.computer.name.clone())
    }

    /// Calls it something else. None where there is no mesh.
    pub fn rename(self: &Arc<Self>, name: &str) -> Option<(String, io::Result<()>)> {
        let name = reach::clean(name);
        let kept = match self.change(|own| {
            own.name = Some(name.clone());
            Ok::<_, std::convert::Infallible>(((), vec![]))
        }) {
            Some(Ok(((), kept))) => kept,
            _ => return None,
        };
        self.say_facts();
        Some((name, kept))
    }

    /// Where it listens now.
    pub fn listening(&self) -> Vec<String> {
        self.bound.lock().unwrap_or_else(|p| p.into_inner()).iter().map(ToString::to_string).collect()
    }

    /// Whether the listener is to be there: another server, a device's key, or the person asked for
    /// it (Add a Mac…: an offer, or an invitation; a phone's code), for as long as that lives.
    /// Settings › Servers open is not asking.
    fn wants_listener(&self) -> bool {
        let there = self.with(|own| !own.removed && !own.lone());
        there == Some(true) || there.is_some() && (self.joinable() || self.phones.open() || self.farewell())
    }

    /// Whether another Mac may ask to join, or to be joined.
    fn joinable(&self) -> bool {
        self.with(|own| own.removed) == Some(true) || self.invites.live() || self.offers.offering()
    }

    /// No other Mac and no device's key: what the others' listener answers is joining alone.
    pub fn lone(&self) -> bool {
        self.with(|own| own.removed || own.lone()) != Some(false)
    }

    /// Devices with a key whose pairing session is over: signed out here, with what they paired, and
    /// their keys gone from every Mac.
    fn outlived(self: &Arc<Self>) {
        let Some(served) = self.served() else { return };
        let ended = served.auth.outlived();
        if ended.is_empty() {
            return;
        }
        let mut gone = Vec::new();
        for id in ended {
            let (out, _kept) = served.auth.revoke(&id);
            served.push.signed_out(&out, None);
            served.pairing.forget(&out);
            gone.extend(out);
        }
        self.devices_gone(&gone);
    }

    fn set_bound(self: &Arc<Self>, bound: Vec<SocketAddr>) {
        let listening = !bound.is_empty();
        {
            let mut now = self.bound.lock().unwrap_or_else(|p| p.into_inner());
            if *now == bound {
                return;
            }
            *now = bound;
        }
        self.binding.send_modify(|n| *n += 1);
        self.say_facts();
        // Rebinding to the same address leaves facts unchanged; still wake peers at once.
        if listening && self.with(|own| !own.removed) == Some(true) {
            self.table.nudge_all();
        }
    }

    /// Whether the listener is at this address now.
    pub fn listens_at(&self, name: &str, port: Option<u16>) -> bool {
        let Ok(ip) = name.parse::<std::net::Ipv4Addr>() else { return false };
        let at = SocketAddr::from((ip, port.unwrap_or(443)));
        self.bound.lock().unwrap_or_else(|p| p.into_inner()).contains(&at)
    }

    /// This server's own addresses, as the list and an invitation name them.
    fn own_addresses(&self) -> Vec<String> {
        let mut all: Vec<SocketAddr> = self.bound.lock().unwrap_or_else(|p| p.into_inner()).clone();
        all.sort_by_key(|a| self.place.via(a.ip()) != Some(Via::Tailnet));
        all.iter().map(|a| format!("wss://{a}")).collect()
    }

    /// Says this server's own facts when they changed.
    fn say_facts(self: &Arc<Self>) {
        let said = self.with(|own| (!own.removed).then(|| own.list.server(&own.me().0).map(|s| s.facts.clone())).flatten()).flatten();
        let Some(said) = said else { return };
        let mut addresses = self.own_addresses();
        // When nothing is bound (reach off, network down, start or stop), keep the last published
        // listener addresses so peers do not erase how to reach this server again.
        if addresses.is_empty() {
            addresses.extend(said.addresses.iter().filter(|url| socket(url).is_some()).cloned());
        }
        if let Some(served) = self.served()
            && let crate::tunnel::Status::On { host } = &*served.remote.status().borrow()
        {
            addresses.push(format!("wss://{host}"));
        }
        let now = Facts { counter: 0, name: self.name(), addresses, version: self.version.clone(), protocol: crate::PROTOCOL };
        let same = |f: &Facts| f.name == now.name && f.addresses == now.addresses && f.version == now.version && f.protocol == now.protocol;
        if same(&said) {
            return;
        }
        let _done = self.change(|own| {
            let me = own.identity.clone();
            own.list.say(&me, now).map(|()| ((), vec![]))
        });
    }

    /// A key to join or invite with: this server's, or a new one when the last can't be used any
    /// more (the profile was copied here, or another server removed this one).
    pub(crate) fn ready(self: &Arc<Self>) -> Result<(), Off> {
        {
            let mut state = self.lock();
            match &*state {
                State::On(own) if !own.removed => return Ok(()),
                State::On(_) => {}
                // It may only have been unreadable then.
                State::Off(Off::Unreadable) => {
                    if let Ok(own) = opened(&self.profile, &self.computer, false, false) {
                        *state = State::On(Box::new(own));
                    }
                }
                State::Off(off) if off.can_begin_again() => {}
                State::Off(off) => return Err(*off),
            }
            if matches!(&*state, State::On(own) if !own.removed) {
                drop(state);
                self.begun();
                return Ok(());
            }
            let mut own = begin(&self.profile, &self.computer)?;
            if let State::On(last) = &*state {
                own.list.resume(last.list.revision().saturating_add(1));
                own.name = last.name.clone();
                own.reach = last.reach;
            }
            *state = State::On(Box::new(own));
        }
        self.begun();
        Ok(())
    }

    /// This server has an id it had not.
    fn begun(self: &Arc<Self>) {
        if let Some(served) = self.served() {
            served.hub.set_server(self.id());
        }
        self.after_change(vec![]);
    }

    /// The servers, accounts and devices as they are now.
    pub fn view(&self) -> Option<MeshView> {
        let engine = self.engine().map(|e| e.view()).unwrap_or_default();
        // On a removed Mac, the devices paired here: the list no longer counts its vouchers.
        let paired_here: Vec<String> = self.served().map(|s| s.auth.devices().into_iter().filter(|d| d.key.is_some() && !d.by_key).map(|d| d.id).collect()).unwrap_or_default();
        let port = self.served().map(|s| s.port);
        let tunnel = self.served().and_then(|s| match &*s.remote.status().borrow() {
            crate::tunnel::Status::On { host } => Some(host.clone()),
            _ => None,
        });
        let here = self.own_addresses();
        let alive = self.table.seen();
        let called = self.name();
        self.with(|own| {
            let me = own.me();
            let servers = own.list.servers().iter().map(|s| {
                let mine = s.id == me;
                let mut addresses = Vec::new();
                if mine && let Some(port) = port {
                    addresses.push(Address { via: Via::Loopback, url: format!("ws://127.0.0.1:{port}"), trust: Trust::Local });
                }
                let said = if mine { here.iter().cloned().chain(tunnel.as_ref().map(|h| format!("wss://{h}"))).collect() } else { s.facts.addresses.clone() };
                addresses.extend(said.iter().take(8).filter_map(|url| self.address(url, Reach { tailnet: true, lan: true })));
                let seen = alive.get(&s.id.0);
                let state = match (mine, own.removed) {
                    (true, _) => ServerState::Here,
                    (false, true) => ServerState::Removed,
                    (false, false) if seen.is_some_and(|s| s.reachable) => ServerState::Connected,
                    (false, false) => ServerState::Unreachable,
                };
                let name = if mine { called.clone() } else if s.facts.name.is_empty() { reach::clean(&s.name) } else { reach::clean(&s.facts.name) };
                ServerView {
                    id: s.id.0.clone(),
                    name,
                    kind: kind(s.kind),
                    key: s.key.text(),
                    version: if mine { self.version.clone() } else { s.facts.version.chars().filter(|c| !c.is_control()).take(80).collect() },
                    protocol: if mine { crate::PROTOCOL } else { s.facts.protocol },
                    state,
                    seen_ms: if mine { Some(now_ms()) } else { seen.and_then(|s| s.heard_ms) },
                    addresses,
                }
            });
            let mut servers: Vec<ServerView> = servers.collect();
            // Removed by another: it is still the one that answers.
            if !servers.iter().any(|s| s.id == me.0) {
                let addresses = port.map(|port| Address { via: Via::Loopback, url: format!("ws://127.0.0.1:{port}"), trust: Trust::Local });
                servers.insert(0, ServerView { id: me.0.clone(), name: called.clone(), kind: kind(self.computer.kind), key: own.identity.public().text(), version: self.version.clone(), protocol: crate::PROTOCOL, state: ServerState::Removed, seen_ms: Some(now_ms()), addresses: addresses.into_iter().collect() });
            } else if own.removed && let Some(mine) = servers.iter_mut().find(|s| s.id == me.0) {
                mine.state = ServerState::Removed;
            }
            // A removed Mac shows the devices it added alone: the others' it no longer knows.
            let devices = own.list.devices().iter().filter(|d| !own.removed || paired_here.contains(&d.id)).map(|d| DeviceView { id: d.id.clone(), name: reach::clean(&d.name), key: d.key.text(), added_by: d.added_by.0.clone(), added_ms: d.added_ms, removed_ms: d.removed_ms });
            MeshView { mesh: own.list.mesh().to_owned(), revision: own.list.revision(), this: me.0.clone(), servers, accounts: engine.accounts.clone(), devices: devices.collect(), removed_by: own.removed_by.clone().filter(|_| own.removed) }
        })
    }

    /// An address as a client may be told it: one of ours in range, or a tunnel's name.
    fn address(&self, url: &str, reach: Reach) -> Option<Address> {
        if let Some(at) = socket(url) {
            return self.place.may_ask(at, reach).then(|| self.place.via(at.ip())).flatten().map(|via| Address { via, url: format!("wss://{at}"), trust: Trust::Key });
        }
        let host = url.strip_prefix("wss://")?;
        let label = |l: &str| !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        let name = host.len() <= 253 && host.split('.').count() >= 2 && host.split('.').all(label) && host.rsplit('.').next().is_some_and(|l| l.bytes().any(|b| b.is_ascii_alphabetic()));
        name.then(|| Address { via: Via::Tunnel, url: format!("wss://{host}"), trust: Trust::Web })
    }

    /// Where a member's facts say it is, of what may be asked.
    fn addresses_of(&self, facts: &Facts) -> Vec<SocketAddr> {
        let reach = self.reach().unwrap_or(Reach { tailnet: false, lan: false });
        facts.addresses.iter().take(8).filter_map(|url| socket(url)).filter(|at| self.place.may_ask(*at, reach)).collect()
    }

    /// This computer is about to sleep, or the service to stop. The engine stops asking the provider
    /// and says where it ended; the others are told, and served until those that copy from here have
    /// all of it, or for two seconds. One that can fetch does so at once.
    pub async fn leave(self: &Arc<Self>, why: Why) {
        let Some(engine) = self.engine() else { return };
        let claims = engine.leaving(why).await;
        self.release(claims).await;
    }

    /// These accounts are let go of (the engine's claims, `release` and `final_seq` set): the others
    /// are told at once, and served until each that copies one from here has asked past its last, or
    /// it is removed, or two seconds are over.
    pub async fn release(self: &Arc<Self>, claims: Vec<inbox_engine::mesh::Claim>) {
        let _in_time = tokio::time::timeout(LEAVE, self.table.let_go(self, claims)).await;
    }

    /// What couldn't be written before, again.
    fn save_again(&self) {
        let mut state = self.lock();
        if let State::On(own) = &mut *state
            && own.unsaved
        {
            let _later = self.keep(own);
        }
    }
}

/// The name of the only other member, when there is one only.
fn only_other(own: &Own) -> Option<String> {
    let mut others = own.others();
    let only = others.next().map(shown)?;
    others.next().is_none().then_some(only)
}

fn shown(server: &Server) -> String {
    reach::clean(if server.facts.name.is_empty() { &server.name } else { &server.facts.name })
}

/// The name of the server whose removal of another the list has, from the list's own bytes: the
/// list says that it is removed, not by whom. None when it can't be told.
fn remover(list: &List, id: &str) -> Option<String> {
    let all: serde_json::Value = serde_json::from_slice(&list.to_bytes()).ok()?;
    let removals = all.get("removals")?.as_array()?.iter().filter_map(|r| r.get("body"));
    let by = removals.filter(|b| b.get("id").and_then(|v| v.as_str()) == Some(id)).find_map(|b| b.get("by")?.as_str())?;
    list.server(by).map(shown)
}

/// Why a device's key isn't taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddRefused {
    /// No mesh here.
    Off,
    /// The key is another's, or the device has another one.
    Taken,
    /// It is there already.
    There,
    /// Too many were added lately, or are there.
    Many,
    /// As many of this Mac's adding are there as may be: one has to go first.
    Full,
    /// As many of this Mac's adding were removed as may be kept in mind.
    Marks,
    /// The list the Macs share has no room, whoever filled it.
    NoRoom,
}

impl AddRefused {
    fn of(why: inbox_mesh::Error) -> AddRefused {
        match why {
            inbox_mesh::Error::Full => AddRefused::Full,
            inbox_mesh::Error::Marks => AddRefused::Marks,
            inbox_mesh::Error::NoRoom => AddRefused::NoRoom,
            _ => AddRefused::Taken,
        }
    }
}

/// An address a member says: wss://, an IPv4 address and a port, and nothing else.
fn socket(url: &str) -> Option<SocketAddr> {
    let at: std::net::SocketAddrV4 = url.strip_prefix("wss://").filter(|a| a.len() <= 21)?.parse().ok()?;
    Some(SocketAddr::V4(at))
}

fn kind(kind: Kind) -> ServerKind {
    match kind {
        Kind::Desktop => ServerKind::Desktop,
        Kind::Portable => ServerKind::Portable,
    }
}

/// The profile's own, or why there is none.
fn opened(profile: &Path, computer: &Computer, copy: bool, claimed: bool) -> Result<Own, Off> {
    if copy && !claimed {
        return Err(Off::Copied);
    }
    let key = read_private(&profile.join(KEY_FILE), KEY_MAX);
    let list = read_private(&profile.join(LIST_FILE), LIST_MAX);
    // Neither is there on a first start; a key alone was left by a first start that was cut short,
    // and has been in no list. A copy that was claimed is a new server.
    if copy || matches!(list, Ok(None)) {
        return begin(profile, computer);
    }
    let machine = computer.machine.as_deref().ok_or(Off::NoMachine)?;
    let (Ok(Some(key)), Ok(Some(list))) = (key, list) else { return Err(Off::Unreadable) };
    let identity = inbox_mesh::open_key(&key, machine).map_err(|e| match e {
        inbox_mesh::Error::OtherComputer => Off::OtherComputer,
        inbox_mesh::Error::Unsupported => Off::Unsupported,
        _ => Off::Unreadable,
    })?;
    let stored: Stored = serde_json::from_slice(&list).map_err(|_| Off::Unreadable)?;
    if stored.version != VERSION {
        return Err(Off::Unreadable);
    }
    let bytes = URL_SAFE_NO_PAD.decode(&stored.list).map_err(|_| Off::Unreadable)?;
    let mut list = List::from_bytes(&bytes).map_err(|_| Off::Unreadable)?;
    list.resume(stored.revision);
    let mine = list.server(&identity.id().0).map(|s| s.key);
    // Another key's list, or (removed, or not) one this server is in under another key.
    if mine.is_some_and(|key| key != identity.public()) {
        return Err(Off::Unreadable);
    }
    let removed = stored.removed || mine.is_none();
    let tls = tls::Own::new(&identity).map_err(|_| Off::Unreadable)?;
    Ok(Own { identity: Arc::new(identity), tls, list, added: vec![], reach: stored.reach, compared_ms: stored.compared_ms, compared_saved: stored.compared_ms, removed, removed_by: stored.removed_by, name: stored.name, unsaved: false })
}

/// A new key and a list with this server alone in it, written.
fn begin(profile: &Path, computer: &Computer) -> Result<Own, Off> {
    let machine = computer.machine.as_deref().ok_or(Off::NoMachine)?;
    let unsupported = |e: inbox_mesh::Error| if e == inbox_mesh::Error::Unsupported { Off::Unsupported } else { Off::Unreadable };
    let (identity, pkcs8) = Identity::generate().map_err(unsupported)?;
    let sealed = inbox_mesh::seal_key(&pkcs8, machine).map_err(unsupported)?;
    let list = List::found(&identity, &computer.name, computer.kind, now_ms());
    let tls = tls::Own::new(&identity).map_err(|_| Off::Unreadable)?;
    let mut own = Own { identity: Arc::new(identity), tls, list, added: vec![], reach: Reach { tailnet: true, lan: false }, compared_ms: None, compared_saved: None, removed: false, removed_by: None, name: None, unsaved: false };
    // A crash between the two leaves either a key in no list, which is made again, or the last list
    // without its key, which is never used.
    write_private(profile, KEY_FILE, &sealed).map_err(|_| Off::Unreadable)?;
    save(profile, &own).map_err(|_| Off::Unreadable)?;
    own.unsaved = false;
    Ok(own)
}

fn save(profile: &Path, own: &Own) -> io::Result<()> {
    let stored = Stored { version: VERSION, list: URL_SAFE_NO_PAD.encode(own.list.to_bytes()), reach: own.reach, compared_ms: own.compared_ms, removed: own.removed, removed_by: own.removed_by.clone(), name: own.name.clone(), revision: own.list.revision() };
    write_private(profile, LIST_FILE, &serde_json::to_vec(&stored).map_err(io::Error::other)?)
}

/// A file of its owner's alone (made so when it isn't); None when there is none.
fn read_private(path: &Path, max: u64) -> io::Result<Option<zeroize::Zeroizing<Vec<u8>>>> {
    use std::io::Read as _;
    // Windows opens the extended-length form, so a profile near the path limit still opens.
    #[cfg(windows)]
    let path = &inbox_platform::long_path(path);
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let facts = file.metadata()?;
    if !facts.is_file() || facts.len() > max {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if facts.permissions().mode() & 0o077 != 0 {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
    }
    // Readable by its owner alone, as the mode makes it on Unix.
    #[cfg(windows)]
    {
        if !inbox_platform::is_owner_only(path)? {
            inbox_platform::restrict_owner_file(path)?;
        }
    }
    let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(facts.len() as usize));
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(Some(bytes))
}

/// Written beside itself with mode 0600, flushed, then renamed in: a crash leaves the old file
/// whole, and the new one is never readable by others.
pub(crate) fn write_private(profile: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let random = random::<8>().ok_or_else(|| io::Error::other("no random source"))?;
    let temp = profile.join(format!("{name}.{}.tmp", URL_SAFE_NO_PAD.encode(random)));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let written = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp).and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()));
        let done = written.and_then(|()| std::fs::rename(&temp, profile.join(name)));
        if done.is_err() {
            let _gone = std::fs::remove_file(&temp);
        }
        done
    }
    #[cfg(windows)]
    {
        // Windows opens and replaces both by name, and a new file inherits the folder's access,
        // which may let others in: the owner's alone is set before the name takes its place.
        let temp = inbox_platform::long_path(&temp);
        let dest = inbox_platform::long_path(&profile.join(name));
        let written = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp).and_then(|mut file| {
            file.write_all(bytes).and_then(|()| file.sync_all())?;
            // Shut first: Windows sets the ACLs and replaces the old file by name.
            drop(file);
            inbox_platform::restrict_owner_file(&temp)
        });
        let done = written.and_then(|()| inbox_platform::atomic_replace(&temp, &dest));
        if done.is_err() {
            let _gone = std::fs::remove_file(&temp);
        }
        done
    }
}

/// Bytes from the system's random source; None when it has none.
fn random<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0u8; N];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(bytes)
}

fn digest(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

/// Unix milliseconds.
fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// What runs for the mesh, from when the service serves until it stops.
pub struct Mesh {
    core: Arc<Core>,
    close: watch::Sender<bool>,
    running: JoinSet<()>,
}

impl Mesh {
    /// Nothing listens for a server that is the only one.
    pub fn start(served: &Arc<Served>, places: &Arc<Places>) -> Mesh {
        let core = served.mesh.clone();
        let _once = core.served.set(Arc::downgrade(served));
        // Removed before this start: nothing the others brought is trusted, whatever was left.
        if core.with(|own| own.removed) == Some(true) {
            core.trust_lost();
        }
        served.hub.set_server(core.id());
        if let Some(view) = core.view() {
            served.hub.publish_mesh(view);
        }
        let (close, closing) = watch::channel(false);
        let mut running = JoinSet::new();
        running.spawn(sleeps(core.clone(), closing.clone()));
        running.spawn(listener::run(served.clone(), core.clone(), places.clone(), closing.clone()));
        running.spawn(publish(core.clone(), closing.clone()));
        running.spawn(phones_looked_after(core.clone(), closing.clone()));
        core.table.reconcile(&core);
        core.say_facts();
        Mesh { core, close, running }
    }

    /// Before the engine stops.
    pub async fn leave(&self) {
        self.core.leave(Why::Stop).await;
    }

    /// Once the engine has stopped (`stopped`: it did, in time), what it didn't let go of by itself is
    /// let go of: it asks the provider no more. Then the listener closes.
    pub async fn stop(mut self, limit: Duration, stopped: bool) {
        if stopped {
            let _told = tokio::time::timeout(GOODBYE.min(limit), self.core.table.goodbye(&self.core)).await;
        }
        self.close.send_replace(true);
        let _ended = tokio::time::timeout(limit, async { while self.running.join_next().await.is_some() {} }).await;
        self.core.table.clear();
    }
}

/// phones::look_after, until the service closes.
async fn phones_looked_after(core: Arc<Core>, mut closing: watch::Receiver<bool>) {
    tokio::select! {
        () = phones::look_after(core) => {}
        () = closed(&mut closing) => {}
    }
}

/// More of wall time than of the clock that stops while the computer sleeps: it slept.
const WOKE: Duration = Duration::from_secs(10);
/// The engine lets the Mac sleep 2.5 s after the notice at the latest: the others are told before.
const SLEEP: Duration = Duration::from_millis(2300);

/// Tells the others before the Mac sleeps, each time the system says it is about to, and lets it.
async fn sleeps(core: Arc<Core>, mut closing: watch::Receiver<bool>) {
    let Some(engine) = core.engine() else { return };
    let mut notices = engine.sleeps();
    loop {
        tokio::select! {
            () = closed(&mut closing) => return,
            heard = notices.changed() => if heard.is_err() { return },
        }
        let _in_time = tokio::time::timeout(SLEEP, core.leave(Why::Sleep)).await;
        engine.may_sleep();
    }
}

/// Says the view when it changes, at most once a second.
async fn publish(core: Arc<Core>, mut closing: watch::Receiver<bool>) {
    let mut said: Option<MeshView> = None;
    let mut clock = (std::time::Instant::now(), SystemTime::now());
    loop {
        let every = if core.with(Own::alone) == Some(false) { LOOK } else { LOOK_ALONE };
        tokio::select! {
            () = closed(&mut closing) => return,
            () = core.look.notified() => {}
            () = tokio::time::sleep(every) => {}
        }
        let now = (std::time::Instant::now(), SystemTime::now());
        if now.1.duration_since(clock.1).unwrap_or_default().saturating_sub(now.0 - clock.0) > WOKE {
            core.table.woke();
            if let Some(engine) = core.engine() {
                engine.back();
            }
        }
        clock = now;
        core.save_again();
        core.outlived();
        core.say_facts();
        let Some(view) = core.view() else { continue };
        if said.as_ref().is_some_and(|last| same(last, &view)) {
            continue;
        }
        let Some(served) = core.served() else { return };
        served.hub.publish_mesh(view.clone());
        said = Some(view);
        tokio::select! {
            () = closed(&mut closing) => return,
            () = tokio::time::sleep(SAID_EVERY) => {}
        }
    }
}

/// Whether two views say the same: one that is there was seen a moment ago, whenever that was.
fn same(a: &MeshView, b: &MeshView) -> bool {
    let timeless = |view: &MeshView| {
        let mut view = view.clone();
        for s in &mut view.servers {
            if matches!(s.state, ServerState::Here | ServerState::Connected | ServerState::Removed) {
                s.seen_ms = None;
            }
        }
        view
    };
    timeless(a) == timeless(b)
}

/// Waits until the service closes.
async fn closed(closing: &mut watch::Receiver<bool>) {
    let _said = closing.wait_for(|closing| *closing).await;
}

#[cfg(test)]
impl Core {
    pub(crate) fn set_served_for_test(&self, served: &Arc<Served>) {
        let _once = self.served.set(Arc::downgrade(served));
    }

    /// Adds a second Mac to the mesh list and sets `compared_ms` for tests of linked-Mac rules.
    pub(crate) fn link_peer_for_test(&self, compared_ms: Option<i64>) {
        let mut state = self.lock();
        let State::On(own) = &mut *state else { panic!("mesh off") };
        let (peer, _) = Identity::generate().expect("peer id");
        own.list
            .add_server(
                &own.identity,
                Server { id: peer.id(), name: "Other Mac".into(), kind: inbox_mesh::Kind::Desktop, key: peer.public(), added_by: own.me(), added_ms: now_ms(), facts: Default::default() },
            )
            .expect("add peer");
        own.compared_ms = compared_ms;
    }

    pub(crate) fn set_compared_for_test(&self, compared_ms: Option<i64>) {
        let mut state = self.lock();
        let State::On(own) = &mut *state else { panic!("mesh off") };
        own.compared_ms = compared_ms;
    }

    pub(crate) fn set_removed_for_test(self: &Arc<Self>) {
        self.told_removed();
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::auth::SessionKind;

    #[tokio::test]
    async fn trust_lost_sends_push_signed_out_for_key_devices() {
        let dir = std::env::temp_dir().join(format!("aplos-mesh-trust-lost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let served = routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        served.push.set_test_apple_key().await;

        let (id_key, _) = Identity::generate().unwrap();
        let device = inbox_mesh::device_id(&id_key.public());
        served.mesh.add_device("iPhone", id_key.public()).unwrap();
        let until = served.mesh.vouches_until().unwrap();
        let _session = served.auth.issue_for_key(&device, "iPhone", &id_key.public().text(), until).unwrap().unwrap();
        served.push.put_test_iphone(&device, &"0a".repeat(32));
        assert!(served.push.has_phone(&device));

        served.mesh.trust_lost();

        assert!(!served.push.has_phone(&device), "push registration should be forgotten immediately");
        assert_eq!(served.push.leaving_count(), 1, "signed_out goodbye push should be queued");
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn outlived_sends_push_signed_out_for_ended_key_devices() {
        let dir = std::env::temp_dir().join(format!("aplos-mesh-outlived-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let served = routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        served.push.set_test_apple_key().await;

        let parent = served.auth.issue("Parent", SessionKind::Token, &served.auth.basis(), false).unwrap().unwrap();
        let (child_key, _) = Identity::generate().unwrap();
        let child_id = inbox_mesh::device_id(&child_key.public());
        let child_basis = served.auth.basis().asked_by(parent.device.id.clone());
        let _child = served.auth.issue_keyed(&child_id, &child_key.public().text(), "Child iPhone", SessionKind::Token, &child_basis, false).unwrap().unwrap();
        served.push.put_test_iphone(&child_id, &"0b".repeat(32));
        served.auth.expire_for_test(&parent.device.id);
        assert!(served.push.has_phone(&child_id));

        served.mesh.outlived();

        assert!(!served.push.has_phone(&child_id), "outlived phone should be forgotten immediately");
        assert_eq!(served.push.leaving_count(), 1, "signed_out goodbye push should be queued");
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

