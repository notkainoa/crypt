//! The list of servers and devices: a union of signed entries in which a removal wins for good.
//!
//! A removed server's additions survive only when every removal of it keeps them; a remover gets
//! no exemption. A server that was never a current member can be vouched back only by a member
//! that is current now, so a removed (or stolen) member cannot make its mints current by signing
//! a removal that keeps them. The worst such a member can do is push others out, which the owner
//! repairs by joining again; no sequence of its records, its mints' records or its devices'
//! records can make an id outside the keep, or what the keep's servers added, current again, in
//! any merge order. A server's or a device's id comes from its key, so different members' signed
//! entries for that id and key are vouchers for the same thing: it is current while at least one
//! voucher's adder is current, and removing an adder takes only its voucher. Every valid voucher is
//! kept, sorted, so merge order cannot matter. An entry whose id does not match its key is not
//! valid at all.
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{Error, Identity, PublicKey, ServerId, b64, hex16, is_hex16, sha256, unb64};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Desktop,
    Portable,
}
/// 16 hex. An entry that has a key takes the first 16 hex of its SHA-256, as a server's id takes
/// its hex from its key; a device paired without a key keeps the service's random id.
pub type DeviceId = String;

/// The id a device with this key has: the first 16 hex of SHA-256 of the key, as the hex part of a
/// server's id.
pub fn device_id(key: &PublicKey) -> DeviceId {
    hex16(&sha256(&[&key.0]))
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub id: ServerId,
    pub name: String,
    pub kind: Kind,
    pub key: PublicKey,
    /// The server that invited it; its own id for the one the list began with.
    pub added_by: ServerId,
    pub added_ms: i64,
    /// What it last said of itself.
    pub facts: Facts,
}
/// A server's own mutable facts, signed by it. The higher counter stands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub counter: u64,
    pub name: String,
    /// wss:// addresses, in the order to try.
    pub addresses: Vec<String>,
    pub version: String,
    pub protocol: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: DeviceId,
    pub name: String,
    pub key: PublicKey,
    pub added_by: ServerId,
    pub added_ms: i64,
    pub removed_ms: Option<i64>,
}
/// What a merge did. (A restored backup shows as this server's own facts' counter rising by a merge.)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merged {
    pub changed: bool,
    /// Ids (servers' and devices') that went, by a removal, directly or by cascade.
    pub removed: Vec<String>,
}

/// The most bytes another server's list may be.
const MAX_BYTES: usize = 256 * 1024;
/// The most server vouchers one list may hold, removed ones included.
const MAX_SERVERS: usize = 64;
/// The most device vouchers one list may hold, removed ones included.
const MAX_DEVICES: usize = 512;
/// The most addresses a server says for itself.
pub(crate) const MAX_ADDRESSES: usize = 16;
/// The most characters in a name.
pub(crate) const MAX_NAME: usize = 64;
/// The most characters in a version.
const MAX_VERSION: usize = 32;
/// The most characters in a preference's account id.
const MAX_ACCOUNT: usize = 128;
/// The most server vouchers one member may add, so one member's flood leaves room for a removal.
const MAX_SERVERS_PER_MEMBER: usize = 8;
/// The most devices of one member's adding that aren't removed ("eight", in the app's words). A phone
/// has a new key each time it is connected, so one that is gone takes nobody's place. Asked only where
/// one is added: a list from another is read whatever it holds, up to MAX_DEVICES.
const MAX_DEVICES_PER_MEMBER: usize = 8;
/// The most removed ones of one member's adding. They stay for good, so that their keys never come back.
const MAX_REMOVED_PER_MEMBER: usize = 64;
/// From this many bytes on no device is added, whoever filled them: a list over MAX_BYTES can't be read
/// any more, and what is removed must still fit.
const ROOM_FOR_DEVICES: usize = MAX_BYTES / 2;
/// The most preferences one member may set.
const MAX_PREFERENCES_PER_MEMBER: usize = 8;
/// What every entry is signed under, so one kind's signature is never another's and another mesh's.
const ENTRY: &[u8] = b"inbox-mesh-entry-v1";

/// An entry's fields as they are signed; what the list keeps with the signature.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerBody {
    id: ServerId,
    name: String,
    kind: Kind,
    key: PublicKey,
    added_by: ServerId,
    added_ms: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceBody {
    id: DeviceId,
    name: String,
    key: PublicKey,
    added_by: ServerId,
    added_ms: i64,
}
impl From<&Device> for DeviceBody {
    fn from(d: &Device) -> DeviceBody {
        DeviceBody { id: d.id.clone(), name: d.name.clone(), key: d.key, added_by: d.added_by.clone(), added_ms: d.added_ms }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FactsBody {
    id: ServerId,
    counter: u64,
    name: String,
    addresses: Vec<String>,
    version: String,
    protocol: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RemovalBody {
    id: String,
    by: ServerId,
    /// The servers this remover still vouches for; it always includes the remover.
    keep: Vec<ServerId>,
    at_ms: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreferBody {
    account: String,
    server: Option<String>,
    by: ServerId,
    at_ms: i64,
}
/// What a removed server or device leaves behind when its own entry is evicted: its id and key,
/// so the id and key never return and a kept child's signature still verifies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tombstone {
    id: String,
    key: PublicKey,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Signed<T> {
    body: T,
    sig: Vec<u8>,
}

/// The list as bytes: one version, the mesh, and every signed entry.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    v: u8,
    mesh: String,
    servers: Vec<WireSigned<ServerBody>>,
    devices: Vec<WireSigned<DeviceBody>>,
    facts: Vec<WireSigned<FactsBody>>,
    removals: Vec<WireSigned<RemovalBody>>,
    prefer: Vec<WireSigned<PreferBody>>,
    #[serde(default)]
    tombstones: Vec<Tombstone>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSigned<T> {
    body: T,
    sig: String,
}

#[derive(Clone, Debug, Default)]
pub struct List {
    mesh: String,
    /// This copy's count of changes; not in the bytes (a list read back starts at 1).
    revision: u64,
    /// Every voucher for every server, removed ones included: a removed server's signature still
    /// holds up what it added, and its key still keeps a removed key from coming back.
    entries: Vec<Signed<ServerBody>>,
    /// Every voucher for every device, removed ones included (its view's `removed_ms` says which
    /// state).
    devices: Vec<Signed<DeviceBody>>,
    /// Each server's latest self record.
    facts: Vec<Signed<FactsBody>>,
    /// Removals by any member.
    removals: Vec<Signed<RemovalBody>>,
    /// The last word for each account.
    prefer: Vec<Signed<PreferBody>>,
    /// Current members with their facts applied, sorted by id.
    members: Vec<Server>,
    /// Every device with its removal time, sorted by id.
    device_view: Vec<Device>,
    /// Ids removed by a tombstone or by its cascade, sorted.
    gone: Vec<String>,
    /// Removed servers and devices whose own entries were evicted, sorted by id.
    tombstones: Vec<Tombstone>,
}
impl List {
    /// A new list with this server alone in it.
    pub fn found(me: &Identity, name: &str, kind: Kind, at_ms: i64) -> List {
        let key = me.public();
        let hex = hex16(&sha256(&[&key.0]));
        let id = ServerId(format!("s_{hex}"));
        let mesh = format!("m_{hex}");
        let body = ServerBody { id: id.clone(), name: clean_name(name), kind, key, added_by: id, added_ms: at_ms };
        let sig = sign(me, "server", &mesh, &body);
        let mut list = List { mesh, revision: 1, ..List::default() };
        list.entries.push(Signed { body, sig });
        list.settle();
        list
    }
    /// "m_" and 16 hex.
    pub fn mesh(&self) -> &str {
        &self.mesh
    }
    /// What another member's list says, taken in. Invalid entries refuse the whole.
    pub fn merge(&mut self, theirs: &[u8]) -> Result<Merged, Error> {
        let other = List::from_bytes(theirs)?;
        if other.mesh != self.mesh {
            return Err(Error::OtherMesh);
        }
        let before_gone = self.gone.clone();
        let before = self.to_bytes();
        let mut next = self.clone();
        next.absorb(&other);
        next.settle();
        next.check()?;
        let bytes = next.to_bytes();
        if bytes.is_empty() || bytes.len() > MAX_BYTES {
            return Err(Error::Invalid);
        }
        let changed = bytes != before;
        if changed {
            next.revision = self.revision.saturating_add(1);
        }
        let removed = next.gone.iter().filter(|id| !before_gone.contains(*id)).cloned().collect();
        *self = next;
        Ok(Merged { changed, removed })
    }
    pub fn add_server(&mut self, by: &Identity, server: Server) -> Result<(), Error> {
        let by_id = by.id();
        let Some(member) = self.server(&by_id.0) else {
            return Err(if self.removed(&by_id.0) { Error::Removed } else { Error::Invalid });
        };
        // The facts in a Server passed here are not taken: only the server itself can say those.
        if member.key != by.public() || !server_key_ok(&server) || server.added_by != by_id || server.id == by_id {
            return Err(Error::Invalid);
        }
        // A server that only lost its vouchers may be vouched again by a current member; one a
        // removal or tombstone names is out for good.
        if self.server_dead(&server.id, &server.key) {
            return Err(Error::Removed);
        }
        let body = ServerBody {
            id: server.id.clone(),
            name: server.name,
            kind: server.kind,
            key: server.key,
            added_by: server.added_by,
            added_ms: server.added_ms,
        };
        if let Some(mine) = self
            .entries
            .iter()
            .find(|e| e.body.id == body.id && e.body.added_by == body.added_by)
        {
            return if mine.body == body { Ok(()) } else { Err(Error::Invalid) };
        }
        // A second copy of a server id under another key cannot be the same server.
        if self.entries.iter().any(|e| e.body.id == body.id && e.body.key != body.key) {
            return Err(Error::Invalid);
        }
        if self.entries.len() >= MAX_SERVERS
            || self.entries.iter().filter(|entry| entry.body.added_by == by_id).count() >= MAX_SERVERS_PER_MEMBER
        {
            return Err(Error::Invalid);
        }
        let sig = sign(by, "server", &self.mesh, &body);
        self.entries.push(Signed { body, sig });
        self.settle();
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }
    /// Whether `add_device` would take it, and nothing is changed: for whoever has something else to do first.
    pub fn may_add_device(&self, by: &Identity, device: &Device) -> Result<(), Error> {
        let by_id = by.id();
        let Some(member) = self.server(&by_id.0) else {
            return Err(if self.removed(&by_id.0) { Error::Removed } else { Error::Invalid });
        };
        if member.key != by.public() || !device_ok(device) || device.added_by != by_id || device.removed_ms.is_some() {
            return Err(Error::Invalid);
        }
        if self.entries.iter().any(|entry| entry.body.key == device.key) {
            return Err(Error::Invalid);
        }
        // A device that only lost its vouchers may be vouched again by a current member; one a
        // removal or tombstone names is out for good.
        if self.device_dead(&device.id, &device.key) {
            return Err(Error::Removed);
        }
        if let Some(mine) = self.devices.iter().find(|d| d.body.id == device.id && d.body.added_by == device.added_by) {
            return if mine.body == DeviceBody::from(device) { Ok(()) } else { Err(Error::Invalid) };
        }
        // A second copy of an id under another key cannot be the same device.
        if self.devices.iter().any(|d| d.body.id == device.id && d.body.key != device.key) {
            return Err(Error::Invalid);
        }
        let (there, gone): (Vec<&str>, Vec<&str>) = self.devices.iter().filter(|d| d.body.added_by == by_id).map(|d| d.body.id.as_str()).partition(|id| self.device(id).is_some());
        if there.len() >= MAX_DEVICES_PER_MEMBER {
            return Err(Error::Full);
        }
        if gone.len() >= MAX_REMOVED_PER_MEMBER {
            return Err(Error::Marks);
        }
        if self.devices.len() >= MAX_DEVICES || self.to_bytes().len() >= ROOM_FOR_DEVICES {
            return Err(Error::NoRoom);
        }
        Ok(())
    }
    pub fn add_device(&mut self, by: &Identity, device: Device) -> Result<(), Error> {
        self.may_add_device(by, &device)?;
        let body = DeviceBody::from(&device);
        // The very same is there already.
        if self.devices.iter().any(|d| d.body == body) {
            return Ok(());
        }
        let sig = sign(by, "device", &self.mesh, &body);
        self.devices.push(Signed { body, sig });
        self.settle();
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }
    /// This server's own facts, with a counter past the last.
    pub fn say(&mut self, me: &Identity, facts: Facts) -> Result<(), Error> {
        let id = me.id();
        if self.removed(&id.0) {
            return Err(Error::Removed);
        }
        let Some(entry) = self.entries.iter().find(|e| e.body.id == id) else {
            return Err(Error::Invalid);
        };
        if entry.body.key != me.public() {
            return Err(Error::Invalid);
        }
        let last = self.facts.iter().find(|f| f.body.id == id).map_or(0, |f| f.body.counter);
        let body = FactsBody {
            id: id.clone(),
            counter: last.checked_add(1).ok_or(Error::Invalid)?,
            name: facts.name,
            addresses: facts.addresses,
            version: facts.version,
            protocol: facts.protocol,
        };
        if !facts_body_ok(&body) {
            return Err(Error::Invalid);
        }
        let sig = sign(me, "facts", &self.mesh, &body);
        match self.facts.iter_mut().find(|f| f.body.id == id) {
            Some(f) => {
                f.body = body;
                f.sig = sig;
            }
            None => self.facts.push(Signed { body, sig }),
        }
        self.settle();
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }
    /// Removes a server or a device, with what it added. `keep` names the servers this remover
    /// still vouches for; the remover is always one. Which ids went.
    pub fn remove(&mut self, by: &Identity, id: &str, keep: &[String], at_ms: i64) -> Vec<String> {
        let by_id = by.id();
        let Some(member) = self.server(&by_id.0) else {
            return Vec::new();
        };
        if member.key != by.public() || self.removed(id) || (!is_server_id(id) && !is_device_id(id)) {
            return Vec::new();
        }
        let mut kept: Vec<ServerId> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for keep_id in keep {
            if !is_server_id(keep_id) || self.server(keep_id).is_none() {
                return Vec::new();
            }
            if seen.insert(keep_id.clone()) {
                kept.push(ServerId(keep_id.clone()));
            }
        }
        if seen.insert(by_id.0.clone()) {
            kept.push(by_id.clone());
        }
        if kept.len() > MAX_SERVERS {
            return Vec::new();
        }
        kept.sort_by(|a, b| a.0.cmp(&b.0));
        let body = RemovalBody { id: id.to_owned(), by: by_id, keep: kept, at_ms };
        let sig = sign(by, "removal", &self.mesh, &body);
        self.removals.push(Signed { body, sig });
        let before = self.gone.clone();
        self.settle();
        self.revision = self.revision.saturating_add(1);
        self.gone.iter().filter(|gone| !before.contains(*gone)).cloned().collect()
    }

    /// The server ids that leave with `id` when it is removed with nothing kept but itself: the
    /// real removal rules run to their least fixed point on a copy, so a cycle of vouchers that
    /// does not reach a kept server goes too. `id` is included. Empty for a device or an id that
    /// is not a current server.
    pub fn cascade(&self, id: &str) -> Vec<String> {
        if !is_server_id(id) || self.server(id).is_none() {
            return Vec::new();
        }
        let mut next = self.clone();
        // The target removes itself, keeping only itself: the strictest removal. settle() is the
        // same rule a signed removal runs; the signature is not needed on this private copy.
        next.removals.push(Signed {
            body: RemovalBody {
                id: id.to_owned(),
                by: ServerId(id.to_owned()),
                keep: vec![ServerId(id.to_owned())],
                at_ms: 0,
            },
            sig: Vec::new(),
        });
        next.settle();
        next.gone.iter().filter(|gone| is_server_id(gone)).cloned().collect()
    }

    /// Removes `id` keeping every current server that is not in its cascade, plus the remover.
    /// This is the strict delete: an unanchored cycle of vouchers goes with the id.
    pub fn remove_cascading(&mut self, by: &Identity, id: &str, at_ms: i64) -> Vec<String> {
        let cascade = self.cascade(id);
        let keep: Vec<String> = self
            .servers()
            .iter()
            .filter(|server| !cascade.contains(&server.id.0))
            .map(|server| server.id.0.clone())
            .collect();
        self.remove(by, id, &keep, at_ms)
    }
    /// The server the person wants an account fetched by; None: none in particular. The last said
    /// stands.
    pub fn prefer(&mut self, by: &Identity, account: &str, server: Option<&str>, at_ms: i64) -> Result<(), Error> {
        let by_id = by.id();
        let Some(member) = self.server(&by_id.0) else {
            return Err(if self.removed(&by_id.0) { Error::Removed } else { Error::Invalid });
        };
        if member.key != by.public()
            || account.is_empty()
            || account.chars().count() > MAX_ACCOUNT
            || account.chars().any(char::is_control)
        {
            return Err(Error::Invalid);
        }
        if let Some(id) = server
            && (!is_server_id(id) || self.server(id).is_none())
        {
            return Err(Error::Invalid);
        }
        if self
            .prefer
            .iter()
            .filter(|prefer| prefer.body.by == by_id && prefer.body.account != account)
            .count()
            >= MAX_PREFERENCES_PER_MEMBER
        {
            return Err(Error::Invalid);
        }
        let body = PreferBody { account: account.to_owned(), server: server.map(str::to_owned), by: by_id.clone(), at_ms };
        if let Some(mine) = self
            .prefer
            .iter()
            .find(|prefer| prefer.body.account == account && prefer.body.by == by_id)
            && (at_ms < mine.body.at_ms || mine.body == body)
        {
            return Ok(());
        }
        let sig = sign(by, "prefer", &self.mesh, &body);
        match self
            .prefer
            .iter_mut()
            .find(|prefer| prefer.body.account == account && prefer.body.by == by_id)
        {
            Some(prefer) => {
                prefer.body = body;
                prefer.sig = sig;
            }
            None => self.prefer.push(Signed { body, sig }),
        }
        self.settle();
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }
    pub fn preferred(&self, account: &str) -> Option<&str> {
        self.prefer
            .iter()
            .filter(|prefer| prefer.body.account == account && self.server(&prefer.body.by.0).is_some())
            .max_by(|a, b| {
                (a.body.at_ms, a.body.by.0.as_str(), a.body.server.as_deref().unwrap_or(""))
                    .cmp(&(b.body.at_ms, b.body.by.0.as_str(), b.body.server.as_deref().unwrap_or("")))
            })
            .and_then(|prefer| prefer.body.server.as_deref())
            .filter(|id| self.server(id).is_some())
    }
    /// Current members only.
    pub fn servers(&self) -> &[Server] {
        &self.members
    }
    /// Current members only.
    pub fn server(&self, id: &str) -> Option<&Server> {
        self.members.iter().find(|s| s.id.0 == id)
    }
    /// Current members only.
    pub fn server_for_key(&self, key: &PublicKey) -> Option<&Server> {
        self.members.iter().find(|s| s.key == *key)
    }
    /// One row per device id. A device with several vouchers is current while any voucher's adder
    /// is current; a removed one is shown while its vouchers are known, and is a tombstone in the
    /// bytes after a direct removal.
    pub fn devices(&self) -> &[Device] {
        &self.device_view
    }
    /// Not a removed one.
    pub fn device(&self, id: &str) -> Option<&Device> {
        self.device_view
            .iter()
            .find(|d| d.id == id && d.removed_ms.is_none())
    }
    pub fn removed(&self, id: &str) -> bool {
        self.gone.iter().any(|gone| gone == id)
    }

    /// The adders of this id's current valid vouchers, sorted by adder. A voucher is current when
    /// its adder is a current member; a removed id's surviving vouchers are still listed.
    pub fn vouchers(&self, id: &str) -> Vec<String> {
        let mut adders: BTreeSet<String> = BTreeSet::new();
        if is_server_id(id) {
            for entry in &self.entries {
                if entry.body.id.0 == id && self.server(&entry.body.added_by.0).is_some() {
                    adders.insert(entry.body.added_by.0.clone());
                }
            }
        } else if is_device_id(id) {
            for device in &self.devices {
                if device.body.id == id && self.server(&device.body.added_by.0).is_some() {
                    adders.insert(device.body.added_by.0.clone());
                }
            }
        }
        adders.into_iter().collect()
    }

    /// Rises with every change.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// The revision P2 saved beside the bytes; this copy's never goes down.
    pub fn resume(&mut self, revision: u64) {
        self.revision = self.revision.max(revision);
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let dead = dead(&self.removals, &self.tombstones);
        let mut tombstones = self.tombstones.clone();
        for device in &self.devices {
            if dead.contains(&device.body.id) {
                tombstones.push(Tombstone { id: device.body.id.clone(), key: device.body.key });
            }
        }
        tombstones.retain(tombstone_ok);
        tombstones.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.key.0.cmp(&b.key.0)));
        tombstones.dedup_by(|a, b| a.id == b.id);
        let wire = Wire {
            v: 1,
            mesh: self.mesh.clone(),
            servers: self.entries.iter().map(|e| WireSigned { body: e.body.clone(), sig: b64(&e.sig) }).collect(),
            // Every valid voucher is kept: a device with several adders stays mergeable, and a
            // voucher that is not current yet is what a later merge uses to vouch it back.
            devices: self
                .devices
                .iter()
                .map(|d| WireSigned { body: d.body.clone(), sig: b64(&d.sig) })
                .collect(),
            facts: self.facts.iter().filter(|f| !dead.contains(&f.body.id.0)).map(|f| WireSigned { body: f.body.clone(), sig: b64(&f.sig) }).collect(),
            removals: self.removals.iter().map(|r| WireSigned { body: r.body.clone(), sig: b64(&r.sig) }).collect(),
            prefer: self
                .prefer
                .iter()
                .filter(|p| !dead.contains(&p.body.by.0))
                .map(|p| WireSigned { body: p.body.clone(), sig: b64(&p.sig) })
                .collect(),
            tombstones,
        };
        serde_json::to_vec(&wire).unwrap_or_default()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<List, Error> {
        if bytes.len() > MAX_BYTES {
            return Err(Error::Invalid);
        }
        let wire: Wire = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        if wire.v != 1
            || !mesh_ok(&wire.mesh)
            || wire.servers.len() > MAX_SERVERS
            || wire.devices.len() > MAX_DEVICES
        {
            return Err(Error::Invalid);
        }
        let mut list = List { mesh: wire.mesh, revision: 1, tombstones: wire.tombstones, ..List::default() };
        for e in wire.servers {
            list.entries.push(Signed { body: e.body, sig: unb64(&e.sig).ok_or(Error::Invalid)? });
        }
        for e in wire.devices {
            list.devices.push(Signed { body: e.body, sig: unb64(&e.sig).ok_or(Error::Invalid)? });
        }
        for e in wire.facts {
            list.facts.push(Signed { body: e.body, sig: unb64(&e.sig).ok_or(Error::Invalid)? });
        }
        for e in wire.removals {
            list.removals.push(Signed { body: e.body, sig: unb64(&e.sig).ok_or(Error::Invalid)? });
        }
        for e in wire.prefer {
            list.prefer.push(Signed { body: e.body, sig: unb64(&e.sig).ok_or(Error::Invalid)? });
        }
        list.settle();
        list.check()?;
        list.check_signatures()?;
        Ok(list)
    }

    /// The state both lists share: for one id and adder and key, the smallest signed copy; a copy
    /// with another adder is kept beside it as another voucher. The higher
    /// counter (and then the greater words, then the smaller signature) for facts, the later word
    /// for a preference, and every removal statement (settle dedupes identical ones).
    fn absorb(&mut self, other: &List) {
        for entry in &other.entries {
            match self.entries.iter_mut().find(|mine| {
                mine.body.id == entry.body.id
                    && mine.body.added_by == entry.body.added_by
                    && mine.body.key == entry.body.key
            }) {
                Some(mine) => {
                    if server_rank(entry) < server_rank(mine) {
                        *mine = entry.clone();
                    }
                }
                None => {
                    self.entries.push(entry.clone());
                }
            }
        }
        for device in &other.devices {
            match self.devices.iter_mut().find(|mine| {
                mine.body.id == device.body.id
                    && mine.body.added_by == device.body.added_by
                    && mine.body.key == device.body.key
            }) {
                Some(mine) => {
                    if device_rank(device) < device_rank(mine) {
                        *mine = device.clone();
                    }
                }
                None => {
                    self.devices.push(device.clone());
                }
            }
        }
        for facts in &other.facts {
            match self.facts.iter_mut().find(|mine| mine.body.id == facts.body.id) {
                Some(mine) => {
                    let take = match facts.body.counter.cmp(&mine.body.counter) {
                        Ordering::Greater => true,
                        Ordering::Equal => {
                            let theirs = words(&facts.body);
                            let ours = words(&mine.body);
                            theirs > ours || (theirs == ours && facts.sig < mine.sig)
                        }
                        Ordering::Less => false,
                    };
                    if take {
                        *mine = facts.clone();
                    }
                }
                None => {
                    self.facts.push(facts.clone());
                }
            }
        }
        for tombstone in &other.tombstones {
            match self.tombstones.iter_mut().find(|mine| mine.id == tombstone.id) {
                Some(mine) => {
                    if tombstone.key.0 < mine.key.0 {
                        *mine = tombstone.clone();
                    }
                }
                None => self.tombstones.push(tombstone.clone()),
            }
        }
        self.removals.extend(other.removals.iter().cloned());
        for prefer in &other.prefer {
            match self
                .prefer
                .iter_mut()
                .find(|mine| mine.body.account == prefer.body.account && mine.body.by == prefer.body.by)
            {
                Some(mine) => {
                    if prefer.body.at_ms > mine.body.at_ms
                        || (prefer.body.at_ms == mine.body.at_ms && prefer.sig < mine.sig)
                    {
                        *mine = prefer.clone();
                    }
                }
                None => {
                    self.prefer.push(prefer.clone());
                }
            }
        }
    }

    /// Everything the bytes must satisfy before any of them is used.
    fn check(&self) -> Result<(), Error> {
        if !mesh_ok(&self.mesh) || self.entries.len() > MAX_SERVERS || self.devices.len() > MAX_DEVICES {
            return Err(Error::Invalid);
        }
        let mut ids: BTreeSet<&str> = BTreeSet::new();
        for entry in &self.entries {
            if !server_body_ok(&entry.body) {
                return Err(Error::Invalid);
            }
            ids.insert(entry.body.id.0.as_str());
        }
        // A server or device with several vouchers: each copy must still be a valid entry.
        for device in &self.devices {
            if !device_body_ok(&device.body) {
                return Err(Error::Invalid);
            }
        }
        // The one the list began with: self-signed, and the mesh is its key's name.
        let mut founders = self.entries.iter().filter(|e| e.body.added_by == e.body.id);
        let founder = founders.next().ok_or(Error::Invalid)?;
        if founders.next().is_some() || self.mesh.get(2..) != founder.body.id.0.get(2..) {
            return Err(Error::Invalid);
        }
        // Everything hangs off it, through the servers that added it (removed ones included).
        let mut reached: BTreeSet<&str> = BTreeSet::new();
        reached.insert(founder.body.id.0.as_str());
        loop {
            let mut grew = false;
            for entry in &self.entries {
                if reached.contains(entry.body.added_by.0.as_str()) && reached.insert(entry.body.id.0.as_str()) {
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        if reached != ids {
            return Err(Error::Invalid);
        }
        for device in &self.devices {
            if !reached.contains(device.body.added_by.0.as_str()) {
                return Err(Error::Invalid);
            }
        }
        let mut spoken: BTreeSet<&str> = BTreeSet::new();
        for facts in &self.facts {
            if !facts_body_ok(&facts.body) || !ids.contains(facts.body.id.0.as_str()) || !spoken.insert(facts.body.id.0.as_str()) {
                return Err(Error::Invalid);
            }
        }
        let mut tomb_ids: BTreeSet<&str> = BTreeSet::new();
        for tomb in &self.tombstones {
            if !tombstone_ok(tomb) || !tomb_ids.insert(tomb.id.as_str()) {
                return Err(Error::Invalid);
            }
        }
        let server_ids: BTreeSet<&str> = ids
            .iter()
            .copied()
            .chain(self.tombstones.iter().filter(|tomb| is_server_id(&tomb.id)).map(|tomb| tomb.id.as_str()))
            .collect();
        let mut words: BTreeSet<(&str, &str)> = BTreeSet::new();
        for prefer in &self.prefer {
            if !prefer_body_ok(&prefer.body)
                || !server_ids.contains(prefer.body.by.0.as_str())
                || !words.insert((prefer.body.account.as_str(), prefer.body.by.0.as_str()))
            {
                return Err(Error::Invalid);
            }
        }
        let mut removed: BTreeSet<&str> = BTreeSet::new();
        for removal in &self.removals {
            if !removal_body_ok(&removal.body) || !server_ids.contains(removal.body.by.0.as_str()) {
                return Err(Error::Invalid);
            }
            removed.insert(removal.body.id.as_str());
        }
        // A tombstone is only the shorthand an evicted entry leaves behind: it must echo a signed
        // removal for the same id. Otherwise anyone relaying a list could delete an id in it
        // without a signature, and the person could not see who did it.
        for tomb in &self.tombstones {
            if !removed.contains(tomb.id.as_str()) {
                return Err(Error::Invalid);
            }
        }
        Ok(())
    }

    /// Every entry's signature against the key of the server that signed it.
    fn check_signatures(&self) -> Result<(), Error> {
        let keys: Vec<(&str, &PublicKey)> = self
            .entries
            .iter()
            .map(|entry| (entry.body.id.0.as_str(), &entry.body.key))
            .chain(
                self.tombstones
                    .iter()
                    .filter(|tomb| is_server_id(&tomb.id))
                    .map(|tomb| (tomb.id.as_str(), &tomb.key)),
            )
            .collect();
        let key = |id: &str| keys.iter().find(|(known, _)| *known == id).map(|(_, key)| *key);
        for entry in &self.entries {
            let adder = key(entry.body.added_by.0.as_str()).ok_or(Error::Invalid)?;
            if !signed_by(adder, "server", &self.mesh, &entry.body, &entry.sig) {
                return Err(Error::Invalid);
            }
        }
        for device in &self.devices {
            let adder = key(device.body.added_by.0.as_str()).ok_or(Error::Invalid)?;
            if !signed_by(adder, "device", &self.mesh, &device.body, &device.sig) {
                return Err(Error::Invalid);
            }
        }
        for facts in &self.facts {
            let signer = key(facts.body.id.0.as_str()).ok_or(Error::Invalid)?;
            if !signed_by(signer, "facts", &self.mesh, &facts.body, &facts.sig) {
                return Err(Error::Invalid);
            }
        }
        for removal in &self.removals {
            let signer = key(removal.body.by.0.as_str()).ok_or(Error::Invalid)?;
            if !signed_by(signer, "removal", &self.mesh, &removal.body, &removal.sig) {
                return Err(Error::Invalid);
            }
        }
        for prefer in &self.prefer {
            let signer = key(prefer.body.by.0.as_str()).ok_or(Error::Invalid)?;
            if !signed_by(signer, "prefer", &self.mesh, &prefer.body, &prefer.sig) {
                return Err(Error::Invalid);
            }
        }
        Ok(())
    }

    /// Sorts what is kept, works out what each removal takes with it, and builds the views.
    fn settle(&mut self) {
        self.entries.sort_by(|a, b| {
            a.body.id.cmp(&b.body.id).then_with(|| server_rank(a).cmp(&server_rank(b)))
        });
        self.entries.dedup_by(|a, b| {
            a.body.id == b.body.id && a.body.added_by == b.body.added_by && a.body.key == b.body.key
        });
        self.devices.sort_by(|a, b| {
            a.body.id.cmp(&b.body.id).then_with(|| device_rank(a).cmp(&device_rank(b)))
        });
        self.devices.dedup_by(|a, b| {
            a.body.id == b.body.id && a.body.added_by == b.body.added_by && a.body.key == b.body.key
        });
        self.facts.sort_by(|a, b| a.body.id.cmp(&b.body.id));
        self.prefer.sort_by(|a, b| {
            a.body
                .account
                .cmp(&b.body.account)
                .then_with(|| a.body.by.0.cmp(&b.body.by.0))
                .then_with(|| b.body.at_ms.cmp(&a.body.at_ms))
                .then_with(|| a.sig.cmp(&b.sig))
        });
        self.prefer.dedup_by(|a, b| a.body.account == b.body.account && a.body.by == b.body.by);
        self.removals.sort_by(|a, b| {
            a.body
                .id
                .cmp(&b.body.id)
                .then_with(|| a.body.by.0.cmp(&b.body.by.0))
                .then_with(|| normalized_keep(&a.body.keep).len().cmp(&normalized_keep(&b.body.keep).len()))
                .then_with(|| normalized_keep(&a.body.keep).cmp(&normalized_keep(&b.body.keep)))
                .then_with(|| a.sig.cmp(&b.sig))
        });
        // One statement per (target, remover): the smaller keep is the stricter one, and the
        // signature settles two statements of the same size in the same order.
        self.removals.dedup_by(|a, b| a.body.id == b.body.id && a.body.by == b.body.by);
        self.tombstones.retain(tombstone_ok);
        self.tombstones.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.key.0.cmp(&b.key.0)));
        self.tombstones.dedup_by(|a, b| a.id == b.id);

        let dead = dead(&self.removals, &self.tombstones);
        let mut targeted: BTreeSet<String> = BTreeSet::new();
        let mut records: BTreeMap<String, Vec<&RemovalBody>> = BTreeMap::new();
        for removal in &self.removals {
            targeted.insert(removal.body.id.clone());
            records.entry(removal.body.id.clone()).or_default().push(&removal.body);
        }
        let pairs = mutual_keeps(&self.removals);
        let mut blocked: BTreeSet<String> = BTreeSet::new();
        let mut display: BTreeMap<String, i64> = BTreeMap::new();
        for (id, seen) in &records {
            display.insert(id.clone(), seen.iter().map(|record| record.at_ms).min().unwrap_or(0));
        }
        for (first, second, at) in &pairs {
            for id in first.symmetric_difference(second) {
                blocked.insert(id.clone());
                let slot = display.entry(id.clone()).or_insert(*at);
                *slot = (*slot).min(*at);
            }
        }

        // A server is legitimate if the founder, a current member added it, or every removal of
        // its removed parent keeps it. A server that was never legitimate (a cascade) also needs a
        // voucher from a member that is current now, so a removed server cannot vouch a mint back.
        // A removed key removes every id that uses it; this repeats because a key-removed server
        // takes its own branch with it.
        let server_keys: BTreeSet<PublicKey> = self
            .entries
            .iter()
            .map(|entry| entry.body.key)
            .chain(self.tombstones.iter().filter(|tomb| is_server_id(&tomb.id)).map(|tomb| tomb.key))
            .collect();
        let mut barred: BTreeSet<String> = blocked.clone();
        barred.extend(self.tombstones.iter().map(|tomb| tomb.id.clone()));
        for device in &self.devices {
            if server_keys.contains(&device.body.key) {
                barred.insert(device.body.id.clone());
            }
        }
        let mut supported: BTreeMap<String, bool>;
        let mut current: BTreeSet<String>;
        let mut current_devices: BTreeSet<String>;
        loop {
            supported = support(&self.entries, &records, &targeted, &barred);
            current = self
                .entries
                .iter()
                .filter(|entry| {
                    supported.get(&entry.body.id.0).copied().unwrap_or(false)
                        && !targeted.contains(&entry.body.id.0)
                        && !barred.contains(&entry.body.id.0)
                })
                .map(|entry| entry.body.id.0.clone())
                .collect();
            current_devices = self
                .devices
                .iter()
                .filter(|device| {
                    !targeted.contains(&device.body.id)
                        && !barred.contains(&device.body.id)
                        && current.contains(&device.body.added_by.0)
                })
                .map(|device| device.body.id.clone())
                .collect();
            let mut removed_keys: BTreeSet<PublicKey> = BTreeSet::new();
            for entry in &self.entries {
                if !current.contains(&entry.body.id.0) {
                    removed_keys.insert(entry.body.key);
                }
            }
            for device in &self.devices {
                if !current_devices.contains(&device.body.id) && !server_keys.contains(&device.body.key) {
                    removed_keys.insert(device.body.key);
                }
            }
            for tomb in &self.tombstones {
                if is_server_id(&tomb.id) || !server_keys.contains(&tomb.key) {
                    removed_keys.insert(tomb.key);
                }
            }
            let mut grew = false;
            for entry in &self.entries {
                if removed_keys.contains(&entry.body.key) && barred.insert(entry.body.id.0.clone()) {
                    grew = true;
                }
            }
            for device in &self.devices {
                if removed_keys.contains(&device.body.key) && barred.insert(device.body.id.clone()) {
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let mut gone: BTreeSet<String> = self
            .entries
            .iter()
            .filter(|entry| !current.contains(&entry.body.id.0))
            .map(|entry| entry.body.id.0.clone())
            .collect();
        gone.extend(self.devices.iter().filter(|device| !current_devices.contains(&device.body.id)).map(|device| device.body.id.clone()));
        gone.extend(targeted.iter().cloned());
        gone.extend(barred.iter().cloned());

        drop(records);
        drop(pairs);

        // Times are for the person's eyes only: what a cascade took shows when the server above it
        // went, and the earliest cause wins. A removed thing with no cause of its own starts
        // unknown, so any real cause lowers it.
        for id in &gone {
            display.entry(id.clone()).or_insert(i64::MAX);
        }
        loop {
            let mut lowered = false;
            let parents: Vec<String> = gone.iter().cloned().collect();
            for parent in parents {
                let Some(at) = display.get(&parent).copied() else {
                    continue;
                };
                for entry in &self.entries {
                    if entry.body.added_by.0 != parent || !gone.contains(&entry.body.id.0) {
                        continue;
                    }
                    let slot = display.entry(entry.body.id.0.clone()).or_insert(at);
                    if *slot > at {
                        *slot = at;
                        lowered = true;
                    }
                }
                for device in &self.devices {
                    if device.body.added_by.0 != parent || !gone.contains(&device.body.id) {
                        continue;
                    }
                    let slot = display.entry(device.body.id.clone()).or_insert(at);
                    if *slot > at {
                        *slot = at;
                        lowered = true;
                    }
                }
            }
            if !lowered {
                break;
            }
        }
        self.gone = gone.iter().cloned().collect();
        self.members.clear();
        let mut at = 0;
        while at < self.entries.len() {
            let id = self.entries[at].body.id.0.clone();
            let mut end = at + 1;
            while end < self.entries.len() && self.entries[end].body.id.0 == id {
                end += 1;
            }
            if current.contains(&id) {
                let vouchers = &self.entries[at..end];
                // One row per server: its own voucher for the founder, then the smallest current
                // voucher, and the smallest voucher when it is current only through a keep.
                let pick = vouchers
                    .iter()
                    .find(|entry| entry.body.added_by == entry.body.id && current.contains(&entry.body.added_by.0))
                    .or_else(|| vouchers.iter().find(|entry| current.contains(&entry.body.added_by.0)))
                    .unwrap_or(&vouchers[0]);
                let facts = self
                    .facts
                    .iter()
                    .find(|facts| facts.body.id == vouchers[0].body.id)
                    .map(|facts| facts.body.facts());
                let (name, facts) = match facts {
                    Some(facts) => (facts.name.clone(), facts),
                    None => (pick.body.name.clone(), Facts::default()),
                };
                self.members.push(Server {
                    id: vouchers[0].body.id.clone(),
                    name,
                    kind: pick.body.kind,
                    key: pick.body.key,
                    added_by: pick.body.added_by.clone(),
                    added_ms: pick.body.added_ms,
                    facts,
                });
            }
            at = end;
        }
        self.device_view.clear();
        let mut at = 0;
        while at < self.devices.len() {
            let id = self.devices[at].body.id.clone();
            let mut end = at + 1;
            while end < self.devices.len() && self.devices[end].body.id == id {
                end += 1;
            }
            if !dead.contains(&id) {
                let vouchers = &self.devices[at..end];
                // One row per device: the smallest current voucher names it, or the smallest
                // voucher when none is current (a removed device still shows who added it).
                let pick = vouchers
                    .iter()
                    .find(|device| current.contains(&device.body.added_by.0))
                    .unwrap_or(&vouchers[0]);
                self.device_view.push(Device {
                    id: id.clone(),
                    name: pick.body.name.clone(),
                    key: pick.body.key,
                    added_by: pick.body.added_by.clone(),
                    added_ms: pick.body.added_ms,
                    removed_ms: if current_devices.contains(&id) {
                        None
                    } else {
                        let at = display.get(&id).copied().unwrap_or(i64::MAX);
                        Some(if at == i64::MAX { 0 } else { at })
                    },
                });
            }
            at = end;
        }
    }

    /// Whether this server is out for good: a signed removal names its id, or a tombstone names its
    /// id or key. A server that only lost its vouchers is not dead; a current member may vouch it
    /// again.
    fn server_dead(&self, id: &ServerId, key: &PublicKey) -> bool {
        self.removals.iter().any(|removal| removal.body.id == id.0)
            || self.tombstones.iter().any(|tomb| tomb.id == id.0 || tomb.key == *key)
    }

    /// Whether this device is out for good: a signed removal names its id, or a tombstone names its
    /// id or key. A device that only lost its last voucher is not dead; a current member may vouch
    /// it again.
    fn device_dead(&self, id: &str, key: &PublicKey) -> bool {
        self.removals.iter().any(|removal| removal.body.id == id)
            || self.tombstones.iter().any(|tomb| tomb.id == id || tomb.key == *key)
    }
}

impl FactsBody {
    fn facts(&self) -> Facts {
        Facts {
            counter: self.counter,
            name: self.name.clone(),
            addresses: self.addresses.clone(),
            version: self.version.clone(),
            protocol: self.protocol,
        }
    }
}

/// The order two copies of one server entry are taken in: the adder's id, then the name and kind,
/// then the bytes of the signature. (`added_ms` is for the person to read, so it never decides.)
fn server_rank(entry: &Signed<ServerBody>) -> (&str, &str, u8, &[u8]) {
    let kind = match entry.body.kind {
        Kind::Desktop => 0,
        Kind::Portable => 1,
    };
    (entry.body.added_by.0.as_str(), entry.body.name.as_str(), kind, &entry.sig)
}
/// The same for a device, its key before its name; its time never decides either.
fn device_rank(device: &Signed<DeviceBody>) -> (&str, &[u8; 65], &str, &[u8]) {
    (device.body.added_by.0.as_str(), &device.body.key.0, device.body.name.as_str(), &device.sig)
}
/// Two self records with one counter: the greater words are taken, then the smaller signature, so
/// both sides land on one.
fn words(facts: &FactsBody) -> Vec<u8> {
    serde_json::to_vec(facts).unwrap_or_default()
}
/// What a removal keeps, as a set: its words plus the remover itself.
fn keep_set(record: &RemovalBody) -> BTreeSet<String> {
    let mut keep: BTreeSet<String> = record.keep.iter().map(|id| id.0.clone()).collect();
    keep.insert(record.by.0.clone());
    keep
}
/// A keep set without an order, for comparing two statements about the same thing.
fn normalized_keep(keep: &[ServerId]) -> Vec<&str> {
    let mut ids: Vec<&str> = keep.iter().map(|id| id.0.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}
/// What every removal of one server keeps: the intersection of their words.
fn common_keep(records: &[&RemovalBody]) -> BTreeSet<String> {
    let mut sets = records.iter().map(|record| keep_set(record));
    let Some(first) = sets.next() else {
        return BTreeSet::new();
    };
    sets.fold(first, |common, next| common.intersection(&next).cloned().collect())
}
/// Every pair of members that removed each other, with what each kept and the time to show.
fn mutual_keeps(removals: &[Signed<RemovalBody>]) -> Vec<(BTreeSet<String>, BTreeSet<String>, i64)> {
    let mut pairs: BTreeMap<(String, String), Vec<&RemovalBody>> = BTreeMap::new();
    for removal in removals {
        pairs.entry((removal.body.by.0.clone(), removal.body.id.clone())).or_default().push(&removal.body);
    }
    let mut crossing = Vec::new();
    for ((by, target), there) in &pairs {
        if by >= target {
            continue;
        }
        let Some(back) = pairs.get(&(target.clone(), by.clone())) else {
            continue;
        };
        let at = there.iter().chain(back.iter()).map(|record| record.at_ms).min().unwrap_or(0);
        crossing.push((common_keep(there), common_keep(back), at));
    }
    crossing
}

/// The ids that can never be current again: any explicit target, anything a mutual removal
/// crossed out, and any tombstone. Their facts, preferences and devices are left out of the bytes.
fn dead(removals: &[Signed<RemovalBody>], tombstones: &[Tombstone]) -> BTreeSet<String> {
    let mut dead: BTreeSet<String> = removals.iter().map(|removal| removal.body.id.clone()).collect();
    dead.extend(tombstones.iter().map(|tombstone| tombstone.id.clone()));
    dead
}
/// Whether every removal of a parent keeps this child. No records means nobody vouched.
fn kept_by_all(records: Option<&[&RemovalBody]>, child: &str) -> bool {
    let Some(records) = records else {
        return false;
    };
    !records.is_empty() && records.iter().all(|record| keep_set(record).contains(child))
}
/// Whether a removal of a parent keeps this child and is signed by a member that is current now;
/// only then may a server that a cascade removed vouch a child back in.
fn has_voucher(
    records: Option<&[&RemovalBody]>,
    child: &str,
    supported: &BTreeMap<String, bool>,
    targeted: &BTreeSet<String>,
    barred: &BTreeSet<String>,
) -> bool {
    let Some(records) = records else {
        return false;
    };
    records.iter().any(|record| {
        keep_set(record).contains(child)
            && supported.get(&record.by.0).copied().unwrap_or(false)
            && !targeted.contains(&record.by.0)
            && !barred.contains(&record.by.0)
    })
}

/// The least fixed point of who was a legitimate member: the founder; the additions of a member
/// that is current; and, for a removed parent, the children every removal of it keeps. A child of
/// a server that was never legitimate also needs a current voucher, so a removed server cannot
/// vouch for what it minted.
fn support(
    entries: &[Signed<ServerBody>],
    records: &BTreeMap<String, Vec<&RemovalBody>>,
    targeted: &BTreeSet<String>,
    barred: &BTreeSet<String>,
) -> BTreeMap<String, bool> {
    let mut supported: BTreeMap<String, bool> =
        entries.iter().map(|entry| (entry.body.id.0.clone(), false)).collect();
    if let Some(founder) = entries.iter().find(|entry| entry.body.added_by == entry.body.id) {
        supported.insert(founder.body.id.0.clone(), true);
    }
    loop {
        let mut grew = false;
        for entry in entries {
            let id = entry.body.id.0.as_str();
            if supported.get(id).copied().unwrap_or(false) {
                continue;
            }
            let parent = entry.body.added_by.0.as_str();
            let parent_supported = supported.get(parent).copied().unwrap_or(false);
            let parent_current = parent_supported && !targeted.contains(parent) && !barred.contains(parent);
            let seen = records.get(parent).map(|records| records.as_slice());
            let take = if parent_current {
                true
            } else if parent_supported {
                kept_by_all(seen, id)
            } else {
                kept_by_all(seen, id) && has_voucher(seen, id, &supported, targeted, barred)
            };
            if take {
                supported.insert(id.to_owned(), true);
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    supported
}

/// What an entry is signed over: its kind, the mesh, and its fields as JSON.
fn entry_bytes<T: Serialize>(kind: &str, mesh: &str, body: &T) -> Result<Vec<u8>, Error> {
    let body = serde_json::to_vec(body).map_err(|_| Error::Invalid)?;
    let mut out = Vec::with_capacity(ENTRY.len() + kind.len() + mesh.len() + body.len() + 3);
    out.extend_from_slice(ENTRY);
    out.push(b'\n');
    out.extend_from_slice(kind.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(mesh.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(&body);
    Ok(out)
}
fn sign<T: Serialize>(by: &Identity, kind: &str, mesh: &str, body: &T) -> Vec<u8> {
    match entry_bytes(kind, mesh, body) {
        Ok(bytes) => by.sign(&bytes),
        Err(_) => Vec::new(),
    }
}
fn signed_by<T: Serialize>(key: &PublicKey, kind: &str, mesh: &str, body: &T, sig: &[u8]) -> bool {
    match entry_bytes(kind, mesh, body) {
        Ok(bytes) => crate::verify(key, &bytes, sig),
        Err(_) => false,
    }
}

/// "m_" and 16 hex.
pub(crate) fn mesh_ok(mesh: &str) -> bool {
    mesh.strip_prefix("m_").is_some_and(is_hex16)
}
fn is_server_id(id: &str) -> bool {
    id.strip_prefix("s_").is_some_and(is_hex16)
}
fn is_device_id(id: &str) -> bool {
    is_hex16(id)
}
/// 1 to 64 characters, and no control characters.
pub(crate) fn name_ok(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= MAX_NAME && !name.chars().any(char::is_control)
}
/// A name as the list keeps it: control characters out, 64 characters at most, and something to
/// read if the computer's own name was empty.
fn clean_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return "Unnamed server".to_owned();
    }
    cleaned.chars().take(MAX_NAME).collect()
}
/// A server's entry: its id from its key, a name, and the server that added it.
fn server_body_ok(body: &ServerBody) -> bool {
    is_server_id(&body.id.0)
        && body.id.0.get(2..) == Some(hex16(&sha256(&[&body.key.0])).as_str())
        && name_ok(&body.name)
        && is_server_id(&body.added_by.0)
}
fn tombstone_ok(tombstone: &Tombstone) -> bool {
    if is_server_id(&tombstone.id) {
        tombstone.id.get(2..) == Some(hex16(&sha256(&[&tombstone.key.0])).as_str())
    } else {
        is_device_id(&tombstone.id) && tombstone.id == device_id(&tombstone.key)
    }
}
/// A server as an entry: its id from its key, a name, and the server that added it.
fn server_key_ok(server: &Server) -> bool {
    is_server_id(&server.id.0)
        && server.id.0.get(2..) == Some(hex16(&sha256(&[&server.key.0])).as_str())
        && name_ok(&server.name)
        && is_server_id(&server.added_by.0)
}
/// A server as an invitation carries it: the same, with the facts it may or may not have said yet.
pub(crate) fn server_ok(server: &Server) -> bool {
    if !server_key_ok(server) {
        return false;
    }
    if server.facts.counter == 0 {
        server.facts.name.is_empty()
            && server.facts.addresses.is_empty()
            && server.facts.version.is_empty()
            && server.facts.protocol == 0
    } else {
        facts_body_ok(&FactsBody {
            id: server.id.clone(),
            counter: server.facts.counter,
            name: server.facts.name.clone(),
            addresses: server.facts.addresses.clone(),
            version: server.facts.version.clone(),
            protocol: server.facts.protocol,
        })
    }
}
fn device_body_ok(body: &DeviceBody) -> bool {
    is_device_id(&body.id)
        && body.id == device_id(&body.key)
        && name_ok(&body.name)
        && is_server_id(&body.added_by.0)
}
fn device_ok(device: &Device) -> bool {
    is_device_id(&device.id)
        && device.id == device_id(&device.key)
        && name_ok(&device.name)
        && is_server_id(&device.added_by.0)
}
fn facts_body_ok(body: &FactsBody) -> bool {
    body.counter > 0
        && name_ok(&body.name)
        && body.addresses.len() <= MAX_ADDRESSES
        && body.addresses.iter().all(|address| address_ok(address))
        && body.version.chars().count() <= MAX_VERSION
        && !body.version.chars().any(char::is_control)
}
fn removal_body_ok(body: &RemovalBody) -> bool {
    (is_server_id(&body.id) || is_device_id(&body.id))
        && is_server_id(&body.by.0)
        && body.keep.iter().all(|id| is_server_id(&id.0))
        && normalized_keep(&body.keep).len() <= MAX_SERVERS
}
fn prefer_body_ok(body: &PreferBody) -> bool {
    !body.account.is_empty()
        && body.account.chars().count() <= MAX_ACCOUNT
        && !body.account.chars().any(char::is_control)
        && body.server.as_deref().is_none_or(is_server_id)
        && is_server_id(&body.by.0)
}
/// A place another server is reached: a socket address, or a wss:// or https:// URL (the tunnel's
/// name need not be an address).
pub(crate) fn address_ok(text: &str) -> bool {
    let body = match text.strip_prefix("wss://").or_else(|| text.strip_prefix("https://")) {
        Some(body) => body,
        None => return socket_ok(text),
    };
    if body.parse::<std::net::SocketAddr>().is_ok() {
        return socket_ok(body);
    }
    host_ok(body)
}
fn socket_ok(text: &str) -> bool {
    match text.parse::<std::net::SocketAddr>() {
        Ok(address) => !address.ip().is_unspecified() && address.port() != 0,
        Err(_) => false,
    }
}
/// host[:port][/path], for the tunnel: a name or an address, no credentials, query or fragment.
fn host_ok(body: &str) -> bool {
    let (authority, path) = match body.split_once('/') {
        Some((authority, path)) => (authority, Some(path)),
        None => (body, None),
    };
    if let Some(path) = path
        && !path.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~/%:@!$&'()*+,;=".contains(&b))
    {
        return false;
    }
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => {
            if host.contains(':') {
                return false;
            }
            (host, Some(port))
        }
        None => (authority, None),
    };
    if let Some(port) = port {
        if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if !matches!(port.parse::<u16>(), Ok(port) if port != 0) {
            return false;
        }
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}


#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Identity {
        match Identity::generate() {
            Ok((key, _)) => key,
            Err(error) => panic!("no key: {error:?}"),
        }
    }
    fn ok<T>(result: Result<T, Error>) -> T {
        match result {
            Ok(value) => value,
            Err(error) => panic!("expected Ok, got {error:?}"),
        }
    }
    fn server(me: &Identity, adder: &Identity, name: &str, kind: Kind, added_ms: i64) -> Server {
        Server { id: me.id(), name: name.to_owned(), kind, key: me.public(), added_by: adder.id(), added_ms, facts: Facts::default() }
    }
    fn device(me: &Identity, adder: &Identity, name: &str, added_ms: i64) -> Device {
        Device { id: super::device_id(&me.public()), name: name.to_owned(), key: me.public(), added_by: adder.id(), added_ms, removed_ms: None }
    }
    fn did(me: &Identity) -> String {
        super::device_id(&me.public())
    }
    fn keep(ids: &[&Identity]) -> Vec<String> {
        ids.iter().map(|id| id.id().0).collect()
    }
    fn parsed(list: &List) -> List {
        match List::from_bytes(&list.to_bytes()) {
            Ok(list) => list,
            Err(error) => panic!("not read back: {error:?}"),
        }
    }
    fn value(list: &List) -> serde_json::Value {
        match serde_json::from_slice(&list.to_bytes()) {
            Ok(value) => value,
            Err(error) => panic!("not a wire: {error:?}"),
        }
    }
    fn back(value: &serde_json::Value) -> Vec<u8> {
        match serde_json::to_vec(value) {
            Ok(bytes) => bytes,
            Err(error) => panic!("not bytes: {error:?}"),
        }
    }
    fn push(value: &mut serde_json::Value, field: &str, entry: serde_json::Value) {
        match value.get_mut(field) {
            Some(serde_json::Value::Array(items)) => items.push(entry),
            _ => panic!("no {field}"),
        }
    }
    fn signed<T: Clone + Serialize>(by: &Identity, kind: &str, mesh: &str, body: &T) -> serde_json::Value {
        let bytes = ok(entry_bytes(kind, mesh, body));
        let wire = WireSigned { body: body.clone(), sig: b64(&by.sign(&bytes)) };
        match serde_json::to_value(&wire) {
            Ok(value) => value,
            Err(error) => panic!("not signed: {error:?}"),
        }
    }

    #[test]
    fn found_is_one_self_signed_server() {
        let me = key();
        let list = List::found(&me, "MacBook Air", Kind::Portable, 7);
        assert!(mesh_ok(list.mesh()));
        assert_eq!(list.mesh().len(), 18);
        assert_eq!(list.servers().len(), 1);
        assert_eq!(list.revision(), 1);
        let founder = &list.servers()[0];
        assert_eq!(founder.id, me.id());
        assert_eq!(founder.added_by, me.id());
        assert_eq!(founder.key, me.public());
        assert_eq!(founder.name, "MacBook Air");
        assert_eq!(founder.kind, Kind::Portable);
        assert_eq!(founder.added_ms, 7);
        assert_eq!(list.mesh().get(2..), founder.id.0.get(2..));
        let again = parsed(&list);
        assert_eq!(again.mesh(), list.mesh());
        assert_eq!(again.servers(), list.servers());
        assert_eq!(again.to_bytes(), list.to_bytes());
        assert_eq!(again.revision(), 1);
    }

    #[test]
    fn a_member_adds_and_says() {
        let founder = key();
        let other = key();
        let stranger = key();
        let mut list = List::found(&founder, "Studio", Kind::Desktop, 1);
        assert!(list.add_server(&stranger, server(&other, &stranger, "Air", Kind::Portable, 10)).is_err());
        assert!(list.add_server(&founder, server(&other, &other, "Air", Kind::Portable, 10)).is_err());
        assert!(list.add_server(&founder, server(&founder, &founder, "Again", Kind::Desktop, 10)).is_err());
        ok(list.add_server(&founder, server(&other, &founder, "Air", Kind::Portable, 10)));
        assert_eq!(list.servers().len(), 2);
        assert_eq!(list.server(&other.id().0).map(|s| s.name.as_str()), Some("Air"));
        assert!(list.add_server(&founder, server(&other, &founder, "Air", Kind::Portable, 10)).is_ok());
        assert!(list.add_server(&founder, server(&other, &founder, "Other", Kind::Portable, 10)).is_err());
        let facts = Facts {
            counter: 500,
            name: "Air, renamed".to_owned(),
            addresses: vec!["wss://127.0.0.1:49741".to_owned()],
            version: "0.2.0".to_owned(),
            protocol: 1,
        };
        assert!(list.say(&stranger, facts.clone()).is_err());
        ok(list.say(&other, facts.clone()));
        let said = list.server(&other.id().0);
        assert_eq!(said.map(|s| s.name.as_str()), Some("Air, renamed"));
        assert_eq!(said.map(|s| s.facts.counter), Some(1));
        ok(list.say(&other, facts));
        assert_eq!(list.server(&other.id().0).map(|s| s.facts.counter), Some(2));
    }

    #[test]
    fn the_inviting_mac_removes_the_founder() {
        let founder = key();
        let studio = key();
        let mut list = List::found(&founder, "MacBook Air", Kind::Portable, 1);
        ok(list.add_server(&founder, server(&studio, &founder, "Mac Studio", Kind::Desktop, 2)));
        let went = list.remove(&studio, &founder.id().0, &[], 3);
        assert_eq!(went, vec![founder.id().0]);
        assert!(list.server(&founder.id().0).is_none());
        assert_eq!(list.server(&studio.id().0).map(|s| s.name.as_str()), Some("Mac Studio"));
        assert_eq!(list.servers().len(), 1);
        let again = parsed(&list);
        assert!(again.server(&founder.id().0).is_none());
        assert!(again.server(&studio.id().0).is_some());
        assert!(list.removed(&founder.id().0));
        assert!(!list.removed(&studio.id().0));
    }

    #[test]
    fn a_kept_mac_keeps_what_it_added() {
        let founder = key();
        let a = key();
        let b = key();
        let mut list = List::found(&founder, "MacBook Air", Kind::Portable, 1);
        ok(list.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(list.add_server(&a, server(&b, &a, "B", Kind::Desktop, 3)));
        let went = list.remove(&a, &founder.id().0, &[], 4);
        assert_eq!(went, vec![founder.id().0]);
        assert!(list.server(&a.id().0).is_some());
        assert!(list.server(&b.id().0).is_some());
        assert_eq!(list.servers().len(), 2);
    }

    #[test]
    fn a_mac_kept_by_name_survives_its_removed_adder() {
        let founder = key();
        let a = key();
        let b = key();
        let phone = key();
        let mut list = List::found(&founder, "MacBook Air", Kind::Portable, 1);
        ok(list.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(list.add_server(&a, server(&b, &a, "B", Kind::Desktop, 3)));
        ok(list.add_device(&b, device(&phone, &b, "iPhone", 4)));
        let went = list.remove(&founder, &a.id().0, &keep(&[&b]), 5);
        assert_eq!(went, vec![a.id().0]);
        assert!(list.server(&a.id().0).is_none());
        assert!(list.server(&b.id().0).is_some());
        assert!(list.device(&did(&phone)).is_some());
        let again = parsed(&list);
        assert!(again.server(&a.id().0).is_none());
        assert!(again.server(&b.id().0).is_some());
        assert!(again.device(&did(&phone)).is_some());
    }

    #[test]
    fn a_device_can_be_removed_on_its_own() {
        let founder = key();
        let phone = key();
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(list.add_device(&founder, device(&phone, &founder, "iPhone", 2)));
        assert_eq!(list.remove(&founder, &did(&phone), &[], 3), vec![did(&phone)]);
        assert!(list.device(&did(&phone)).is_none());
        assert!(list.devices().is_empty());
        assert!(list.removed(&did(&phone)));
        assert_eq!(list.servers().len(), 1);
        let again = parsed(&list);
        assert!(again.devices().is_empty());
        assert!(again.removed(&did(&phone)));
        assert!(again.tombstones.iter().any(|tomb| tomb.id == did(&phone)));
    }

    #[test]
    fn removing_a_server_takes_what_it_added() {
        let founder = key();
        let a = key();
        let b = key();
        let c = key();
        let phone = key();
        let tablet = key();
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(list.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(list.add_server(&a, server(&b, &a, "B", Kind::Desktop, 3)));
        ok(list.add_server(&b, server(&c, &b, "C", Kind::Portable, 4)));
        ok(list.add_device(&a, device(&phone, &a, "iPhone", 5)));
        ok(list.add_device(&b, device(&tablet, &b, "iPad", 6)));
        let mut went = vec![a.id().0, b.id().0, c.id().0, did(&phone), did(&tablet)];
        went.sort();
        assert_eq!(list.remove(&founder, &a.id().0, &[], 10), went);
        assert_eq!(list.servers().len(), 1);
        assert_eq!(list.servers()[0].id, founder.id());
        assert!(list.devices().iter().all(|device| device.removed_ms == Some(10)));
        for id in &went {
            assert!(list.removed(id));
        }
        assert!(list.devices().iter().any(|device| device.id == did(&tablet) && device.removed_ms == Some(10)));
        // The cascade took their only vouchers; a current member can vouch them again.
        ok(list.add_server(&founder, server(&b, &founder, "B", Kind::Desktop, 3)));
        assert!(list.server(&b.id().0).is_some());
        // B's own device voucher comes back with B.
        assert!(list.device(&did(&tablet)).is_some());
        ok(list.add_device(&founder, device(&phone, &founder, "Again", 6)));
        assert!(list.device(&did(&phone)).is_some());
        // A device's id comes from its key, so a body that names another id is not a list.
        let body = DeviceBody { id: "00000000000000e5".to_owned(), name: "Clone".to_owned(), key: key().public(), added_by: founder.id(), added_ms: 8 };
        let mut changed = value(&list);
        push(&mut changed, "devices", signed(&founder, "device", list.mesh(), &body));
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));
        let mut again = parsed(&list);
        assert_eq!(again.servers().len(), 3);
        assert!(again.server(&b.id().0).is_some());
        assert!(again.server(&c.id().0).is_some());
        assert!(again.device(&did(&phone)).is_some());
        assert!(again.device(&did(&tablet)).is_some());
        assert_eq!(again.remove(&founder, &did(&phone), &[], 11), vec![did(&phone)]);
    }

    #[test]
    fn two_removals_keep_only_what_both_keep() {
        let founder = key();
        let a = key();
        let b = key();
        let c = key();
        let x = key();
        let mut base = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(base.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(base.add_server(&founder, server(&x, &founder, "X", Kind::Desktop, 3)));
        ok(base.add_server(&a, server(&b, &a, "B", Kind::Desktop, 4)));
        ok(base.add_server(&a, server(&c, &a, "C", Kind::Desktop, 5)));
        let mut first = base.clone();
        let mut went = vec![a.id().0, c.id().0];
        went.sort();
        assert_eq!(first.remove(&founder, &a.id().0, &keep(&[&b]), 6), went);
        assert!(first.server(&b.id().0).is_some());
        assert!(first.server(&c.id().0).is_none());
        let mut second = base;
        assert_eq!(second.remove(&x, &a.id().0, &keep(&[&b, &c]), 7), vec![a.id().0]);
        let merged = ok(first.merge(&second.to_bytes()));
        assert!(merged.changed);
        assert!(first.server(&a.id().0).is_none());
        assert!(first.server(&b.id().0).is_some());
        assert!(first.server(&c.id().0).is_none());
        assert!(first.server(&x.id().0).is_some());
        assert_eq!(first.to_bytes(), {
            let mut other = second.clone();
            ok(other.merge(&first.to_bytes()));
            other.to_bytes()
        });
    }

    #[test]
    fn a_remover_gets_no_exemption() {
        let founder = key();
        let a = key();
        let b = key();
        let mut base = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(base.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(base.add_server(&a, server(&b, &a, "B", Kind::Desktop, 3)));
        let mut first = base.clone();
        let went = first.remove(&founder, &a.id().0, &[], 4);
        assert!(went.contains(&b.id().0));
        assert!(first.server(&b.id().0).is_none());
        let mut second = base;
        assert_eq!(second.remove(&b, &a.id().0, &[], 5), vec![a.id().0]);
        assert!(second.server(&b.id().0).is_some());
        ok(first.merge(&second.to_bytes()));
        assert!(first.server(&a.id().0).is_none());
        // Being a remover no longer exempts B: F's keep and B's keep intersect to nothing.
        assert!(first.server(&b.id().0).is_none());
    }

    #[test]
    fn mutual_removals_need_both_keeps() {
        let founder = key();
        let a = key();
        let b = key();
        let c = key();
        let d = key();
        let mut base = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(base.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(base.add_server(&founder, server(&b, &founder, "B", Kind::Desktop, 3)));
        ok(base.add_server(&a, server(&c, &a, "C", Kind::Desktop, 4)));
        ok(base.add_server(&b, server(&d, &b, "D", Kind::Desktop, 5)));
        let mut first = base.clone();
        assert_eq!(first.remove(&a, &b.id().0, &keep(&[&d]), 6), vec![b.id().0]);
        assert!(first.server(&d.id().0).is_some());
        let mut second = base;
        assert_eq!(second.remove(&b, &a.id().0, &keep(&[&c, &d]), 7), vec![a.id().0]);
        assert!(second.server(&c.id().0).is_some());
        let mut backward = second.clone();
        ok(backward.merge(&first.to_bytes()));
        ok(first.merge(&second.to_bytes()));
        assert_eq!(first.to_bytes(), backward.to_bytes());
        assert!(first.server(&a.id().0).is_none());
        assert!(first.server(&b.id().0).is_none());
        assert!(first.server(&d.id().0).is_some());
        assert!(first.server(&c.id().0).is_none());
        assert!(first.server(&founder.id().0).is_some());
        let again = parsed(&first);
        assert!(again.server(&a.id().0).is_none());
        assert!(again.server(&b.id().0).is_none());
        assert!(again.server(&d.id().0).is_some());
        assert!(again.server(&c.id().0).is_none());
    }

    #[test]
    fn preferences_are_the_last_word() {
        let founder = key();
        let a = key();
        let b = key();
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(list.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(list.add_server(&founder, server(&b, &founder, "B", Kind::Desktop, 3)));
        let stranger = key();
        assert!(list.prefer(&stranger, "work", Some(&b.id().0), 30).is_err());
        ok(list.prefer(&founder, "work", Some(&a.id().0), 10));
        assert_eq!(list.preferred("work"), a.id().0.get(..));
        ok(list.prefer(&founder, "work", Some(&b.id().0), 20));
        assert_eq!(list.preferred("work"), b.id().0.get(..));
        ok(list.prefer(&founder, "work", Some(&a.id().0), 5));
        assert_eq!(list.preferred("work"), b.id().0.get(..));
        assert!(list.prefer(&founder, "work", Some("s_0000000000000000"), 40).is_err());
        ok(list.prefer(&founder, "work", None, 30));
        assert_eq!(list.preferred("work"), None);
        ok(list.prefer(&founder, "home", Some(&b.id().0), 40));
        list.remove(&founder, &b.id().0, &[], 41);
        assert_eq!(list.preferred("home"), None);
    }

    #[test]
    fn a_higher_counter_wins_a_merge() {
        let founder = key();
        let a = key();
        let mut here = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(here.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        let mut there = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(there.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        let words = |name: &str| Facts { counter: 1, name: name.to_owned(), addresses: Vec::new(), version: "1".to_owned(), protocol: 1 };
        ok(here.say(&a, words("here")));
        ok(there.say(&a, words("there")));
        ok(there.say(&a, words("there again")));
        let merged = ok(here.merge(&there.to_bytes()));
        assert!(merged.changed);
        assert!(merged.removed.is_empty());
        assert_eq!(here.server(&a.id().0).map(|s| s.name.as_str()), Some("there again"));
        assert_eq!(here.server(&a.id().0).map(|s| s.facts.counter), Some(2));
        ok(here.say(&a, words("next")));
        assert_eq!(here.server(&a.id().0).map(|s| s.facts.counter), Some(3));
    }

    #[test]
    fn a_forged_or_replayed_entry_is_refused() {
        let founder = key();
        let a = key();
        let b = key();
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(list.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(list.add_server(&founder, server(&b, &founder, "B", Kind::Desktop, 3)));
        ok(list.add_device(&founder, device(&key(), &founder, "iPhone", 4)));
        let bytes = list.to_bytes();

        let mut changed = value(&list);
        if let Some(name) = changed.pointer_mut("/servers/0/body/name") {
            *name = serde_json::Value::String("Mallory".to_owned());
        }
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));

        // A server whose id is not its key's.
        let unnamed = key();
        let body = ServerBody {
            id: ServerId("s_0000000000000000".to_owned()),
            name: "C".to_owned(),
            kind: Kind::Desktop,
            key: unnamed.public(),
            added_by: founder.id(),
            added_ms: 2,
        };
        let mut changed = value(&list);
        push(&mut changed, "servers", signed(&founder, "server", list.mesh(), &body));
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));

        // A new server entry signed by one member while it says another added it.
        let fresh = key();
        let body = ServerBody { id: fresh.id(), name: "C".to_owned(), kind: Kind::Desktop, key: fresh.public(), added_by: a.id(), added_ms: 2 };
        let mut changed = value(&list);
        push(&mut changed, "servers", signed(&founder, "server", list.mesh(), &body));
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));

        // A server's own facts signed by someone else.
        let body = FactsBody {
            id: a.id(),
            counter: 9,
            name: "A".to_owned(),
            addresses: Vec::new(),
            version: "1".to_owned(),
            protocol: 1,
        };
        let mut changed = value(&list);
        push(&mut changed, "facts", signed(&founder, "facts", list.mesh(), &body));
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));

        // A removal naming one member, signed by another.
        let body = RemovalBody { id: b.id().0, by: a.id(), keep: vec![a.id()], at_ms: 0 };
        let mut changed = value(&list);
        push(&mut changed, "removals", signed(&founder, "removal", list.mesh(), &body));
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));

        // A keep that names something that is not a server.
        let body = RemovalBody { id: b.id().0, by: founder.id(), keep: vec![ServerId("00000000000000a1".to_owned())], at_ms: 0 };
        let mut changed = value(&list);
        push(&mut changed, "removals", signed(&founder, "removal", list.mesh(), &body));
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));

        // An entry taken from another mesh.
        let other = List::found(&b, "Other", Kind::Desktop, 1);
        let mut changed = value(&other);
        if let Some(entry) = value(&list)["servers"].get(1).cloned() {
            push(&mut changed, "servers", entry);
        }
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));

        // An entry's bytes changed under its signature.
        let at = bytes.iter().position(|b| *b == b'A').unwrap_or(0);
        assert!(at > 0);
        let mut changed = bytes.clone();
        changed[at] = b'Z';
        assert!(matches!(List::from_bytes(&changed), Err(Error::Invalid)));
    }

    #[test]
    fn every_limit_is_kept() {
        let founder = key();
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        let mut big = list.to_bytes();
        big.resize(MAX_BYTES + 1, 0);
        assert!(matches!(List::from_bytes(&big), Err(Error::Invalid)));

        let long = "n".repeat(MAX_NAME);
        let too_long = "n".repeat(MAX_NAME + 1);
        let member = key();
        ok(list.add_server(&founder, server(&member, &founder, &long, Kind::Desktop, 2)));
        let another = key();
        assert!(list.add_server(&founder, server(&another, &founder, &too_long, Kind::Desktop, 3)).is_err());
        assert!(list.add_server(&founder, server(&another, &founder, "con\u{7}trol", Kind::Desktop, 3)).is_err());
        assert!(list.add_device(&founder, device(&key(), &founder, &too_long, 4)).is_err());

        let facts = |name: &str, addresses: usize| Facts {
            counter: 1,
            name: name.to_owned(),
            addresses: (0..addresses).map(|at| format!("wss://127.0.0.1:{}", 40000 + at)).collect(),
            version: "1".to_owned(),
            protocol: 1,
        };
        ok(list.say(&member, facts(&long, MAX_ADDRESSES)));
        assert_eq!(list.server(&member.id().0).map(|s| s.facts.addresses.len()), Some(MAX_ADDRESSES));
        assert!(list.say(&member, facts(&long, MAX_ADDRESSES + 1)).is_err());
        assert!(list.say(&member, facts(&too_long, 1)).is_err());
        for bad in ["nonsense", "http://127.0.0.1:49741", "wss://0.0.0.0:49741", "wss://127.0.0.1:0", "wss://host name:1"] {
            let mut facts = facts("Air", 1);
            facts.addresses = vec![bad.to_owned()];
            assert!(list.say(&member, facts).is_err(), "{bad} was taken");
        }
        for good in ["127.0.0.1:49741", "wss://127.0.0.1:49741", "wss://[::1]:49741", "wss://studio.example:49741", "https://k3j9x.tunnel.example"] {
            let mut facts = facts("Air", 1);
            facts.addresses = vec![good.to_owned()];
            assert!(list.say(&member, facts).is_ok(), "{good} was refused");
        }

        let mesh = list.mesh().to_owned();
        let mut counted = value(&List::found(&founder, "Founder", Kind::Desktop, 1));
        let keys: Vec<Identity> = (0..MAX_SERVERS).map(|_| key()).collect();
        for (at, key) in keys.iter().enumerate().take(MAX_SERVERS - 1) {
            let body = ServerBody {
                id: key.id(),
                name: "S".to_owned(),
                kind: Kind::Desktop,
                key: key.public(),
                added_by: founder.id(),
                added_ms: at as i64,
            };
            push(&mut counted, "servers", signed(&founder, "server", &mesh, &body));
        }
        assert!(List::from_bytes(&back(&counted)).is_ok());
        let last = keys.last().map(|key| key.id()).unwrap_or_else(|| founder.id());
        let body = ServerBody {
            id: last,
            name: "S".to_owned(),
            kind: Kind::Desktop,
            key: keys.last().map(|key| key.public()).unwrap_or_else(|| founder.public()),
            added_by: founder.id(),
            added_ms: MAX_SERVERS as i64,
        };
        push(&mut counted, "servers", signed(&founder, "server", &mesh, &body));
        assert!(matches!(List::from_bytes(&back(&counted)), Err(Error::Invalid)));

        let device_key = key();
        let mut counted = value(&List::found(&founder, "Founder", Kind::Desktop, 1));
        for at in 0..MAX_DEVICES {
            let body = DeviceBody {
                id: device_id(&device_key.public()),
                name: "iPhone".to_owned(),
                key: device_key.public(),
                added_by: founder.id(),
                added_ms: at as i64,
            };
            push(&mut counted, "devices", signed(&founder, "device", &mesh, &body));
        }
        assert!(List::from_bytes(&back(&counted)).is_ok());
        let body = DeviceBody {
            id: device_id(&device_key.public()),
            name: "iPhone".to_owned(),
            key: device_key.public(),
            added_by: founder.id(),
            added_ms: MAX_DEVICES as i64,
        };
        push(&mut counted, "devices", signed(&founder, "device", &mesh, &body));
        assert!(matches!(List::from_bytes(&back(&counted)), Err(Error::Invalid)));

        // What one member may add does not leave the rest of the room to one flood.
        let mut capped = List::found(&founder, "Founder", Kind::Desktop, 1);
        let extra: Vec<Identity> = (0..MAX_SERVERS_PER_MEMBER).map(|_| key()).collect();
        for key in extra.iter().take(MAX_SERVERS_PER_MEMBER - 1) {
            ok(capped.add_server(&founder, server(key, &founder, "S", Kind::Desktop, 1)));
        }
        assert!(capped.add_server(&founder, server(&extra[MAX_SERVERS_PER_MEMBER - 1], &founder, "S", Kind::Desktop, 1)).is_err());
        for _ in 0..MAX_DEVICES_PER_MEMBER {
            ok(capped.add_device(&founder, device(&key(), &founder, "iPhone", 1)));
        }
        assert!(capped.add_device(&founder, device(&key(), &founder, "iPhone", 1)).is_err());
        for at in 0..MAX_PREFERENCES_PER_MEMBER {
            ok(capped.prefer(&founder, &format!("account{at}"), None, at as i64));
        }
        assert!(capped.prefer(&founder, "account-late", None, 99).is_err());

        let mut said = facts("Air", 1);
        said.version = "v".repeat(MAX_VERSION + 1);
        assert!(list.say(&member, said).is_err());
        let mut said = facts("Air", 1);
        said.version = "v".repeat(MAX_VERSION);
        assert!(list.say(&member, said).is_ok());
        assert!(list.prefer(&founder, &"a".repeat(MAX_ACCOUNT + 1), None, 1).is_err());
        ok(list.prefer(&founder, &"a".repeat(MAX_ACCOUNT), None, 1));

        // A keep names server ids, and no more of them than a list can hold.
        let crowded = List::found(&founder, "Founder", Kind::Desktop, 1);
        let many: Vec<ServerId> = (0..MAX_SERVERS + 1).map(|at| ServerId(format!("s_{at:016x}"))).collect();
        let body = RemovalBody { id: member.id().0, by: founder.id(), keep: many, at_ms: 0 };
        let mut changed = value(&crowded);
        push(&mut changed, "removals", signed(&founder, "removal", crowded.mesh(), &body));
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));
        let body = RemovalBody { id: member.id().0, by: founder.id(), keep: vec![ServerId("00000000000000ff".to_owned())], at_ms: 0 };
        let mut changed = value(&crowded);
        push(&mut changed, "removals", signed(&founder, "removal", crowded.mesh(), &body));
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));
    }

    #[test]
    fn truncated_and_flipped_lists_never_panic() {
        let founder = key();
        let a = key();
        let b = key();
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(list.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(list.add_server(&a, server(&b, &a, "B", Kind::Desktop, 3)));
        ok(list.add_device(&founder, device(&key(), &founder, "iPhone", 4)));
        ok(list.prefer(&founder, "work", Some(&a.id().0), 5));
        let _ignored = list.remove(&founder, &a.id().0, &keep(&[&b]), 6);
        let bytes = list.to_bytes();
        for at in 0..bytes.len() {
            let _ignored = List::from_bytes(&bytes[..at]);
        }
        for at in 0..bytes.len() {
            let mut changed = bytes.clone();
            changed[at] ^= 0x01;
            let _ignored = List::from_bytes(&changed);
        }
        let mut rng = Rng(0x0123_4567_89ab_cdef);
        for _ in 0..200 {
            let length = rng.below(500);
            let noise: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
            let _ignored = List::from_bytes(&noise);
        }
    }

    #[test]
    fn resume_never_lowers() {
        let mut list = List::found(&key(), "Founder", Kind::Desktop, 1);
        assert_eq!(list.revision(), 1);
        list.resume(9);
        assert_eq!(list.revision(), 9);
        list.resume(3);
        assert_eq!(list.revision(), 9);
        assert_eq!(parsed(&list).revision(), 1);
    }

    #[test]
    fn another_mesh_is_refused() {
        let here = List::found(&key(), "Here", Kind::Desktop, 1);
        let there = List::found(&key(), "There", Kind::Desktop, 1);
        assert!(matches!(here.clone().merge(&there.to_bytes()), Err(Error::OtherMesh)));
    }

    #[test]
    fn merging_is_a_union() {
        let keys: [Identity; 6] = std::array::from_fn(|_| key());
        let devices: [Identity; 2] = std::array::from_fn(|_| key());
        let mut rng = Rng(0x5eed_1234_abcd_ef01);
        let mut mutual = false;
        let mut longest = 0;
        let mut server_vouchers = false;
        let mut device_vouchers = false;
        for _ in 0..300 {
            let a = generated(&mut rng, &keys, &devices);
            let b = generated(&mut rng, &keys, &devices);
            let c = generated(&mut rng, &keys, &devices);
            mutual |= has_mutual(&a) || has_mutual(&b) || has_mutual(&c);
            longest = longest.max(a.entries.len()).max(b.entries.len()).max(c.entries.len());
            let mut ab = a.clone();
            ok(ab.merge(&b.to_bytes()));
            let mut ba = b.clone();
            ok(ba.merge(&a.to_bytes()));
            assert_eq!(ab.to_bytes(), ba.to_bytes(), "merge is not commutative");
            server_vouchers |= ab.entries.windows(2).any(|pair| pair[0].body.id == pair[1].body.id);
            device_vouchers |= ab.devices.windows(2).any(|pair| pair[0].body.id == pair[1].body.id);
            for merged in [&ab, &ba] {
                let again = parsed(merged);
                assert_eq!(again.to_bytes(), merged.to_bytes(), "a vouchered list did not read back");
                assert_eq!(again.servers(), merged.servers());
                assert_eq!(again.devices(), merged.devices());
                let mut rows: BTreeSet<&str> = BTreeSet::new();
                for server in merged.servers() {
                    assert!(rows.insert(server.id.0.as_str()), "two rows for {}", server.id.0);
                }
                for device in merged.devices() {
                    assert!(rows.insert(device.id.as_str()), "two rows for {}", device.id);
                }
            }

            let mut aa = a.clone();
            let again = ok(aa.merge(&a.to_bytes()));
            assert!(!again.changed);
            assert!(again.removed.is_empty());
            assert_eq!(aa.to_bytes(), a.to_bytes());
            assert_eq!(aa.revision(), a.revision());

            let mut left = ab;
            ok(left.merge(&c.to_bytes()));
            let mut bc = b;
            ok(bc.merge(&c.to_bytes()));
            let mut right = a;
            ok(right.merge(&bc.to_bytes()));
            assert_eq!(left.to_bytes(), right.to_bytes());
            assert_eq!(left.servers(), right.servers());
            assert_eq!(left.devices(), right.devices());
        }
        assert!(mutual, "the generated lists never removed each other");
        assert_eq!(longest, 6, "the generated lists never reached a chain of six");
        assert!(server_vouchers, "the corpus never vouched one server from two members");
        assert!(device_vouchers, "the corpus never vouched one device from two members");
    }

    fn has_mutual(list: &List) -> bool {
        list.removals
            .iter()
            .any(|one| list.removals.iter().any(|other| one.body.by.0 == other.body.id && other.body.by.0 == one.body.id))
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }
        fn below(&mut self, below: usize) -> usize {
            if below == 0 {
                0
            } else {
                (self.next() % below as u64) as usize
            }
        }
    }

    /// A chain of three to six servers, a device or two, some words and preferences, and one or
    /// two removals, sometimes from two sides at once (the same target, or each other).
    fn generated(rng: &mut Rng, keys: &[Identity; 6], devices: &[Identity; 2]) -> List {
        let length = 3 + rng.below(4);
        let mut list = List::found(&keys[0], "Founder", Kind::Desktop, rng.below(10) as i64);
        let mut chain: Vec<&Identity> = vec![&keys[0]];
        for at in 1..length {
            let adder = chain[at - 1];
            let kind = if rng.below(2) == 0 { Kind::Desktop } else { Kind::Portable };
            ok(list.add_server(adder, server(&keys[at], adder, &format!("Mac {at}"), kind, rng.below(20) as i64)));
            chain.push(&keys[at]);
        }
        // A server outside the chain, added by a random member: two lists can name different
        // adders for the same key, which the corpus must merge both ways.
        if length < keys.len() {
            let adder = chain[rng.below(chain.len())];
            let kind = if rng.below(2) == 0 { Kind::Desktop } else { Kind::Portable };
            ok(list.add_server(adder, server(&keys[length], adder, "Extra", kind, rng.below(20) as i64)));
        }
        for (at, device_key) in devices.iter().enumerate() {
            if rng.below(2) == 0 {
                // The same device key has the same id in every list; a different adder makes the
                // two copies vouchers for one device, which the corpus must merge both ways.
                let adder = chain[1 + rng.below(chain.len() - 1)];
                ok(list.add_device(adder, device(device_key, adder, &format!("Phone {at}"), rng.below(20) as i64)));
            }
        }
        if rng.below(2) == 0 {
            let speaker = chain[rng.below(chain.len())];
            ok(list.say(
                speaker,
                Facts {
                    counter: 1,
                    name: format!("Mac {}", rng.below(4)),
                    addresses: vec!["wss://127.0.0.1:49741".to_owned()],
                    version: "0.2.0".to_owned(),
                    protocol: 1,
                },
            ));
        }
        if rng.below(2) == 0 {
            let by = chain[rng.below(chain.len())];
            let server = if rng.below(2) == 0 { Some(chain[rng.below(chain.len())].id().0) } else { None };
            let _ignored = list.prefer(by, "work", server.as_deref(), rng.below(10) as i64);
        }
        if rng.below(2) == 0 && chain.len() >= 3 {
            // Two members remove the same server with different keeps: only the intersection stays.
            let target = chain[1 + rng.below(chain.len() - 1)];
            let mut others: Vec<&Identity> = chain.iter().copied().filter(|key| key.id() != target.id()).collect();
            if others.len() >= 2 {
                let first_by = others.swap_remove(rng.below(others.len()));
                let second_by = others.swap_remove(rng.below(others.len()));
                let at = rng.below(10) as i64;
                let mut first = list.clone();
                let first_keep = random_keep(rng, &chain, first_by);
                let second_keep = random_keep(rng, &chain, second_by);
                let went_first = first.remove(first_by, &target.id().0, &first_keep, at);
                let mut second = list.clone();
                let went_second = second.remove(second_by, &target.id().0, &second_keep, at + 1);
                if !went_first.is_empty() && !went_second.is_empty() {
                    ok(first.merge(&second.to_bytes()));
                    list = first;
                }
            }
        }
        if rng.below(3) == 0 && chain.len() >= 3 {
            // Two members remove each other: neither stays, and only what both kept stays.
            let a = chain[1 + rng.below(chain.len() - 1)];
            let b = chain[1 + rng.below(chain.len() - 1)];
            if a.id() != b.id() {
                let at = rng.below(10) as i64;
                let mut first = list.clone();
                let first_keep = random_keep(rng, &chain, a);
                let second_keep = random_keep(rng, &chain, b);
                let went_first = first.remove(a, &b.id().0, &first_keep, at);
                let mut second = list.clone();
                let went_second = second.remove(b, &a.id().0, &second_keep, at + 1);
                if !went_first.is_empty() && !went_second.is_empty() {
                    ok(first.merge(&second.to_bytes()));
                    list = first;
                }
            }
        }
        for _ in 0..rng.below(2) {
            let members: Vec<String> = list.servers().iter().map(|server| server.id.0.clone()).collect();
            if members.len() < 2 {
                break;
            }
            let by_id = &members[rng.below(members.len())];
            let target = &members[rng.below(members.len())];
            if by_id == target {
                continue;
            }
            let Some(by) = chain.iter().find(|key| key.id().0 == *by_id).copied() else {
                continue;
            };
            let keep: Vec<String> = members.iter().filter(|_| rng.below(2) == 0).cloned().collect();
            let _ignored = list.remove(by, target, &keep, rng.below(10) as i64);
        }
        list
    }

    fn random_keep(rng: &mut Rng, chain: &[&Identity], remover: &Identity) -> Vec<String> {
        let mut keep: Vec<String> = chain
            .iter()
            .filter(|key| key.id() != remover.id() && rng.below(2) == 0)
            .map(|key| key.id().0)
            .collect();
        if keep.len() > 4 {
            keep.truncate(4);
        }
        keep
    }
    #[test]
    fn a_device_may_not_take_a_servers_key() {
        let founder = key();
        let host = key();
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(list.add_server(&founder, server(&host, &founder, "A", Kind::Desktop, 2)));
        assert!(list.add_device(&founder, device(&host, &founder, "Phone", 2)).is_err());
        let body = DeviceBody {
            id: device_id(&host.public()),
            name: "Phone".to_owned(),
            key: host.public(),
            added_by: founder.id(),
            added_ms: 2,
        };
        let mut changed = value(&list);
        push(&mut changed, "devices", signed(&founder, "device", list.mesh(), &body));
        let spread = match List::from_bytes(&back(&changed)) {
            Ok(list) => list,
            Err(error) => panic!("a device with a server key refused the list: {error:?}"),
        };
        assert!(spread.server(&host.id().0).is_some());
        assert!(spread.device(&device_id(&host.public())).is_none());
        assert!(spread.removed(&device_id(&host.public())));
        let mut other = List::found(&founder, "Founder", Kind::Desktop, 1);
        assert!(other.merge(&spread.to_bytes()).is_ok());
    }

    #[test]
    fn one_removal_per_remover() {
        let founder = key();
        let a = key();
        let b = key();
        let c = key();
        let x = key();
        let mut base = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(base.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(base.add_server(&founder, server(&x, &founder, "X", Kind::Desktop, 2)));
        ok(base.add_server(&a, server(&b, &a, "B", Kind::Desktop, 2)));
        ok(base.add_server(&a, server(&c, &a, "C", Kind::Desktop, 2)));
        let mut first = base.clone();
        let mut went = vec![a.id().0, c.id().0];
        went.sort();
        assert_eq!(first.remove(&x, &a.id().0, &keep(&[&b]), 10), went);
        let mut second = base;
        assert_eq!(second.remove(&x, &a.id().0, &keep(&[&b, &c]), 11), vec![a.id().0]);
        ok(first.merge(&second.to_bytes()));
        assert_eq!(first.removals.iter().filter(|removal| removal.body.id == a.id().0 && removal.body.by == x.id()).count(), 1);
        assert!(first.server(&b.id().0).is_some());
        assert!(first.server(&c.id().0).is_none());
    }

    #[test]
    fn a_device_id_comes_from_its_key() {
        let founder = key();
        let phone = key();
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        let id = did(&phone);
        ok(list.add_device(&founder, device(&phone, &founder, "iPhone", 2)));
        assert_eq!(list.device(&id).map(|device| device.key), Some(phone.public()));
        // The same key under a random id is not a device, whether offered to add or read.
        let wrong = Device {
            id: "00000000000000b2".to_owned(),
            name: "iPhone again".to_owned(),
            key: phone.public(),
            added_by: founder.id(),
            added_ms: 2,
            removed_ms: None,
        };
        assert!(matches!(list.add_device(&founder, wrong), Err(Error::Invalid)));
        let body = DeviceBody {
            id: "00000000000000b2".to_owned(),
            name: "iPhone again".to_owned(),
            key: phone.public(),
            added_by: founder.id(),
            added_ms: 2,
        };
        let mut changed = value(&list);
        push(&mut changed, "devices", signed(&founder, "device", list.mesh(), &body));
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));
        // A removal takes the key's one id with it for good.
        assert_eq!(list.remove(&founder, &id, &[], 3), vec![id.clone()]);
        assert!(list.removed(&id));
        assert!(matches!(list.add_device(&founder, device(&phone, &founder, "Again", 4)), Err(Error::Removed)));
        let mut clone = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(clone.add_device(&founder, device(&key(), &founder, "iPhone", 2)));
        ok(clone.merge(&list.to_bytes()));
        assert!(clone.removed(&id));
        assert!(clone.device(&id).is_none());
    }

    #[test]
    fn a_chain_goes_with_its_server() {
        let a = key();
        let b = key();
        let c = key();
        let d = key();
        let mut list = List::found(&a, "A", Kind::Desktop, 1);
        ok(list.add_server(&a, server(&b, &a, "B", Kind::Desktop, 2)));
        ok(list.add_server(&b, server(&c, &b, "C", Kind::Desktop, 3)));
        ok(list.add_server(&c, server(&d, &c, "D", Kind::Desktop, 4)));
        let mut expected = vec![b.id().0, c.id().0, d.id().0];
        expected.sort();
        assert_eq!(list.cascade(&b.id().0), expected);
        assert!(list.cascade(&d.id().0) == vec![d.id().0]);
        let went = list.remove_cascading(&a, &b.id().0, 5);
        for id in &expected {
            assert!(went.contains(id), "{id} did not go with B");
            assert!(list.server(id).is_none());
        }
        assert!(went.iter().all(|id| *id != a.id().0));
        assert!(list.server(&a.id().0).is_some());
        assert_eq!(list.servers().len(), 1);
    }

    #[test]
    fn a_second_voucher_saves_a_child() {
        let a = key();
        let b = key();
        let c = key();
        let d = key();
        let mut list = List::found(&a, "A", Kind::Desktop, 1);
        ok(list.add_server(&a, server(&b, &a, "B", Kind::Desktop, 2)));
        ok(list.add_server(&a, server(&c, &a, "C", Kind::Desktop, 3)));
        ok(list.add_server(&b, server(&d, &b, "D", Kind::Desktop, 4)));
        ok(list.add_server(&c, server(&d, &c, "D", Kind::Desktop, 5)));
        assert_eq!(list.cascade(&b.id().0), vec![b.id().0]);
        let went = list.remove_cascading(&a, &b.id().0, 6);
        assert!(went.contains(&b.id().0));
        assert!(!went.contains(&d.id().0));
        assert!(list.server(&d.id().0).is_some());
        assert!(!list.removed(&d.id().0));
    }

    #[test]
    fn a_voucher_cycle_goes_with_its_server() {
        let a = key();
        let b = key();
        let l = key();
        let t = key();
        // T2's id must sort before L's for its voucher to be the one the view names.
        let t2 = loop {
            let key = key();
            if key.id().0 < l.id().0 {
                break key;
            }
        };
        let mut on_a = List::found(&a, "A", Kind::Desktop, 1);
        ok(on_a.add_server(&a, server(&b, &a, "B", Kind::Desktop, 2)));
        ok(on_a.add_server(&a, server(&l, &a, "L", Kind::Desktop, 2)));
        let mut on_l = parsed(&on_a);
        ok(on_l.add_server(&l, server(&t, &l, "T", Kind::Desktop, 3)));
        ok(on_l.add_server(&t, server(&t2, &t, "T2", Kind::Desktop, 4)));
        ok(on_l.add_server(&t2, server(&t, &t2, "T", Kind::Desktop, 5)));
        ok(on_a.merge(&on_l.to_bytes()));
        assert_eq!(on_a.server(&t.id().0).map(|server| server.added_by.clone()), Some(t2.id()));
        let mut expected = vec![l.id().0, t.id().0, t2.id().0];
        expected.sort();
        assert_eq!(on_a.cascade(&l.id().0), expected);
        let went = on_a.remove_cascading(&a, &l.id().0, 6);
        for id in &expected {
            assert!(went.contains(id), "{id} stayed behind the cycle");
            assert!(on_a.server(id).is_none());
        }
        assert!(on_a.server(&a.id().0).is_some());
        assert!(on_a.server(&b.id().0).is_some());
        // Without the cycle, T still goes with L.
        let mut control = List::found(&a, "A", Kind::Desktop, 1);
        ok(control.add_server(&a, server(&b, &a, "B", Kind::Desktop, 2)));
        ok(control.add_server(&a, server(&l, &a, "L", Kind::Desktop, 2)));
        let mut on_l = parsed(&control);
        ok(on_l.add_server(&l, server(&t, &l, "T", Kind::Desktop, 3)));
        ok(control.merge(&on_l.to_bytes()));
        let mut expected = vec![l.id().0, t.id().0];
        expected.sort();
        assert_eq!(control.cascade(&l.id().0), expected);
        control.remove_cascading(&a, &l.id().0, 7);
        assert!(control.server(&t.id().0).is_none());
        assert!(control.server(&l.id().0).is_none());
    }

    #[test]
    fn a_phone_paired_on_two_macs_stays_until_both_go() {
        let founder = key();
        let a = key();
        let b = key();
        let phone = key();
        let id = did(&phone);
        let mut here = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(here.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(here.add_server(&founder, server(&b, &founder, "B", Kind::Desktop, 2)));
        ok(here.add_device(&a, device(&phone, &a, "iPhone", 3)));
        // The other Mac pairs the same phone: same key, same id, its own voucher.
        let mut there = here.clone();
        ok(there.add_device(&b, device(&phone, &b, "iPhone", 4)));
        ok(here.merge(&there.to_bytes()));
        let same = ok(here.merge(&here.to_bytes()));
        assert!(!same.changed);
        assert_eq!(here.devices().len(), 1);
        assert_eq!(here.device(&id).map(|device| device.key), Some(phone.public()));
        assert_eq!(here.devices.iter().filter(|device| device.body.id == id).count(), 2);
        let (first, second) = if a.id().0 < b.id().0 { (a.id(), b.id()) } else { (b.id(), a.id()) };
        assert_eq!(here.device(&id).map(|device| device.added_by.clone()), Some(first.clone()));
        // Removing one Mac takes only its voucher; the other Mac's keeps the phone.
        let went = here.remove(&founder, &first.0, &[], 5);
        assert!(went.contains(&first.0));
        assert!(!went.contains(&id), "the phone went with one of its two Macs");
        assert!(here.device(&id).is_some());
        assert!(!here.removed(&id));
        assert_eq!(here.device(&id).map(|device| device.added_by.clone()), Some(second.clone()));
        assert_eq!(here.devices.iter().filter(|device| device.body.id == id).count(), 2);
        let again = parsed(&here);
        assert_eq!(again.device(&id).map(|device| device.key), Some(phone.public()));
        assert!(!again.removed(&id));
        // Removing the other Mac leaves no current voucher, so the phone goes.
        let went = here.remove(&founder, &second.0, &[], 6);
        assert!(went.contains(&second.0));
        assert!(went.contains(&id), "the phone stayed without a Mac");
        assert!(here.device(&id).is_none());
        assert!(here.removed(&id));
        assert_eq!(here.devices().len(), 1);
        assert!(here.devices()[0].removed_ms.is_some());
        assert_eq!(here.devices.iter().filter(|device| device.body.id == id).count(), 2);
        let again = parsed(&here);
        assert_eq!(again.to_bytes(), here.to_bytes());
        assert!(again.device(&id).is_none());
        assert!(again.removed(&id));
        assert_eq!(again.devices.iter().filter(|device| device.body.id == id).count(), 2);
    }

    #[test]
    fn vouchers_are_the_current_adders() {
        let founder = key();
        let a = key();
        let b = key();
        let phone = key();
        let server_key = key();
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(list.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(list.add_server(&founder, server(&b, &founder, "B", Kind::Desktop, 3)));
        ok(list.add_server(&a, server(&server_key, &a, "S", Kind::Desktop, 4)));
        ok(list.add_server(&b, server(&server_key, &b, "S", Kind::Desktop, 5)));
        let device_id = did(&phone);
        ok(list.add_device(&a, device(&phone, &a, "iPhone", 6)));
        ok(list.add_device(&b, device(&phone, &b, "iPhone", 7)));
        let mut both = vec![a.id().0, b.id().0];
        both.sort();
        assert_eq!(list.vouchers(&device_id), both);
        assert_eq!(list.vouchers(&server_key.id().0), both);
        assert_eq!(list.vouchers(&founder.id().0), vec![founder.id().0]);
        assert_eq!(list.vouchers(&a.id().0), vec![founder.id().0]);
        assert!(list.vouchers("0000000000000000").is_empty());
        assert!(list.vouchers("s_0000000000000000").is_empty());
        assert!(list.vouchers("nonsense").is_empty());
        assert!(!list.remove(&founder, &a.id().0, &[], 8).is_empty());
        assert_eq!(list.vouchers(&device_id), vec![b.id().0]);
        assert_eq!(list.vouchers(&server_key.id().0), vec![b.id().0]);
        assert!(!list.remove(&founder, &b.id().0, &[], 9).is_empty());
        assert!(list.vouchers(&device_id).is_empty());
        assert!(list.vouchers(&server_key.id().0).is_empty());
        assert_eq!(list.vouchers(&founder.id().0), vec![founder.id().0]);
    }

    #[test]
    fn a_voucher_survives_one_removal_and_dies_with_all() {
        let founder = key();
        let a = key();
        let b = key();
        let phone = key();
        let id = did(&phone);
        let base = || {
            let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
            ok(list.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
            ok(list.add_server(&founder, server(&b, &founder, "B", Kind::Desktop, 2)));
            ok(list.add_device(&a, device(&phone, &a, "iPhone", 3)));
            ok(list.add_device(&b, device(&phone, &b, "iPhone", 4)));
            list
        };
        let list = base();
        assert_eq!(list.devices().len(), 1);
        let mut left = list.clone();
        assert!(!left.remove(&founder, &a.id().0, &[], 5).contains(&id));
        let mut right = list.clone();
        assert!(!right.remove(&founder, &b.id().0, &[], 6).contains(&id));
        assert!(left.device(&id).is_some());
        assert!(right.device(&id).is_some());
        let mut forward = left.clone();
        ok(forward.merge(&right.to_bytes()));
        let mut backward = right.clone();
        ok(backward.merge(&left.to_bytes()));
        assert_eq!(forward.to_bytes(), backward.to_bytes());
        assert!(forward.device(&id).is_none());
        assert!(forward.removed(&id));
        assert_eq!(forward.devices().len(), 1);
        assert_eq!(forward.devices.iter().filter(|device| device.body.id == id).count(), 2);
        // Re-merging the untouched list does not revive it: both removals stay.
        ok(forward.merge(&list.to_bytes()));
        assert!(forward.device(&id).is_none());
        assert!(forward.removed(&id));
        // A direct removal of the phone dominates a fresh voucher from another current Mac.
        let mut killed = list.clone();
        assert!(killed.remove(&founder, &id, &[], 7).contains(&id));
        let mut revived = list.clone();
        ok(revived.add_device(&founder, device(&phone, &founder, "iPhone again", 8)));
        assert!(revived.device(&id).is_some());
        let mut merged = revived.clone();
        ok(merged.merge(&killed.to_bytes()));
        let mut other = killed.clone();
        ok(other.merge(&revived.to_bytes()));
        assert_eq!(merged.to_bytes(), other.to_bytes());
        assert!(merged.device(&id).is_none());
        assert!(merged.removed(&id));
        let again = parsed(&merged);
        assert_eq!(again.to_bytes(), merged.to_bytes());
        assert!(again.device(&id).is_none());
        assert!(again.removed(&id));
    }

    /// Connected and disconnected again and again, a phone comes with another key each time.
    #[test]
    fn a_removed_device_takes_nobodys_place() {
        let me = key();
        let mut list = List::found(&me, "Mac", Kind::Desktop, 1);
        for at in 0..3 * MAX_DEVICES_PER_MEMBER {
            let phone = key();
            ok(list.add_device(&me, device(&phone, &me, "iPhone", at as i64)));
            assert_eq!(list.remove(&me, &did(&phone), &[], at as i64), [did(&phone)]);
            // The service may begin anew between any two.
            list = parsed(&list);
        }
        // Those that are there count.
        let there: Vec<Identity> = (0..MAX_DEVICES_PER_MEMBER).map(|_| key()).collect();
        for phone in &there {
            ok(list.add_device(&me, device(phone, &me, "iPhone", 99)));
        }
        assert_eq!(list.add_device(&me, device(&key(), &me, "iPhone", 99)), Err(Error::Full));
        assert_eq!(list.remove(&me, &did(&there[0]), &[], 100).len(), 1);
        ok(list.add_device(&me, device(&key(), &me, "iPhone", 100)));
        // Removed is removed: no place brings its key back.
        assert!(list.remove(&me, &did(&there[1]), &[], 101).len() == 1 && list.add_device(&me, device(&there[1], &me, "iPhone", 102)).is_err());
    }

    /// The most there can be, on several Macs that each connect and disconnect: refused then, with nothing
    /// old dropped, and what is there can still be removed and read.
    #[test]
    fn removed_devices_have_a_limit_and_none_is_dropped() {
        let macs: Vec<Identity> = (0..4).map(|_| key()).collect();
        let mut list = List::found(&macs[0], "Mac", Kind::Desktop, 1);
        for mac in &macs[1..] {
            ok(list.add_server(&macs[0], server(mac, &macs[0], "Mac", Kind::Desktop, 1)));
        }
        let (mut out, mut there, mut said) = (vec![], vec![], vec![]);
        let name = "n".repeat(MAX_NAME);
        for (at, mac) in macs.iter().enumerate() {
            let last = key();
            if list.add_device(mac, device(&last, mac, &name, i64::MAX)).is_ok() {
                there.push(did(&last));
            }
            let mut times = 0;
            let refused = loop {
                let phone = key();
                if let Err(refused) = list.add_device(mac, device(&phone, mac, &name, i64::MAX)) {
                    break refused;
                }
                assert_eq!(list.remove(mac, &did(&phone), &[], i64::MAX), [did(&phone)]);
                out.push((phone, mac));
                times += 1;
            };
            // Whoever has used up their own is told so; the later ones find the others' and no room.
            assert!(if times == MAX_REMOVED_PER_MEMBER { refused == Error::Marks } else { at > 0 && refused == Error::NoRoom }, "{at}: {refused:?} after {times}");
            assert_eq!(list.may_add_device(mac, &device(&key(), mac, "iPhone", 1)), Err(refused));
            said.push(refused);
        }
        assert!(said[0] == Error::Marks && said[3] == Error::NoRoom, "{said:?}");
        for id in &there {
            assert_eq!(list.remove(&macs[0], id, &[], 2).len(), 1);
        }
        assert!(list.to_bytes().len() < MAX_BYTES, "{}", list.to_bytes().len());
        let mut again = parsed(&list);
        for (phone, mac) in &out {
            assert!(again.removed(&did(phone)) && again.device(&did(phone)).is_none());
            assert!(again.add_device(mac, device(phone, mac, "iPhone", 3)).is_err());
        }
    }

    #[test]
    fn a_hostile_member_at_its_caps_leaves_room_for_removal() {
        let founder = key();
        let hostile = key();
        let honest = key();
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(list.add_server(&founder, server(&hostile, &founder, "Stolen", Kind::Portable, 2)));
        ok(list.add_server(&founder, server(&honest, &founder, "Honest", Kind::Desktop, 2)));
        for at in 0..MAX_SERVERS_PER_MEMBER {
            ok(list.add_server(&hostile, server(&key(), &hostile, "Mint", Kind::Desktop, at as i64)));
        }
        assert!(list.add_server(&hostile, server(&key(), &hostile, "Mint", Kind::Desktop, 9)).is_err());
        for at in 0..MAX_DEVICES_PER_MEMBER {
            ok(list.add_device(&hostile, device(&key(), &hostile, "Phone", at as i64)));
        }
        assert!(list.add_device(&hostile, device(&key(), &hostile, "Phone", 9)).is_err());
        for at in 0..MAX_PREFERENCES_PER_MEMBER {
            ok(list.prefer(&hostile, &format!("account{at}"), None, at as i64));
        }
        assert!(list.prefer(&hostile, "late", None, 99).is_err());
        ok(list.say(
            &hostile,
            Facts {
                counter: 1,
                name: "Stolen".to_owned(),
                addresses: (0..MAX_ADDRESSES).map(|at| format!("wss://127.0.0.1:{}", 41000 + at)).collect(),
                version: "v".repeat(MAX_VERSION),
                protocol: 1,
            },
        ));
        assert!(list.to_bytes().len() < MAX_BYTES);
        let went = list.remove(&honest, &hostile.id().0, &[], 10);
        assert!(went.contains(&hostile.id().0));
        assert!(list.to_bytes().len() < MAX_BYTES);
        let mut peer = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(peer.add_server(&founder, server(&honest, &founder, "Honest", Kind::Desktop, 2)));
        let mut forward = list.clone();
        ok(forward.merge(&peer.to_bytes()));
        let mut backward = peer.clone();
        ok(backward.merge(&list.to_bytes()));
        assert_eq!(forward.to_bytes(), backward.to_bytes());
    }

    #[test]
    fn a_removed_member_cannot_mint_a_way_back_in() {
        let founder = key();
        let honest = key();
        let stolen = key();
        let child = key();
        let mut rng = Rng(0xdead_beef_1234_5678);
        for round in 0..60 {
            let base = || {
                let mut base = List::found(&founder, "Founder", Kind::Desktop, 1);
                ok(base.add_server(&founder, server(&honest, &founder, "Honest", Kind::Desktop, 2)));
                ok(base.add_server(&founder, server(&stolen, &founder, "Stolen", Kind::Desktop, 2)));
                ok(base.add_server(&stolen, server(&child, &stolen, "Child", Kind::Desktop, -1)));
                base
            };
            let honest_keep = match round % 3 {
                0 => Vec::new(),
                1 => keep(&[&child]),
                _ => keep(&[&honest]),
            };
            let mut honest_list = base();
            assert!(!honest_list.remove(&honest, &stolen.id().0, &honest_keep, 10).is_empty());
            let allowed_servers: BTreeSet<String> = honest_list.servers().iter().map(|server| server.id.0.clone()).collect();
            let allowed_devices: BTreeSet<String> = honest_list
                .devices()
                .iter()
                .filter(|device| device.removed_ms.is_none())
                .map(|device| device.id.clone())
                .collect();
            let mut branches = Vec::new();
            for variant in 0..3 {
                let mut thief = base();
                let x = key();
                let y = key();
                let z = key();
                let bd = key();
                let xd = key();
                ok(thief.add_server(&stolen, server(&x, &stolen, "X", Kind::Desktop, -20)));
                ok(thief.add_server(&x, server(&y, &x, "Y", Kind::Desktop, -19)));
                ok(thief.add_server(&y, server(&z, &y, "Z", Kind::Desktop, -18)));
                ok(thief.add_device(&stolen, device(&bd, &stolen, "Thief phone", -10)));
                ok(thief.add_device(&x, device(&xd, &x, "Thief phone", -10)));
                ok(thief.say(
                    &stolen,
                    Facts { counter: 1, name: "Stolen".to_owned(), addresses: Vec::new(), version: "1".to_owned(), protocol: 1 },
                ));
                ok(thief.say(
                    &x,
                    Facts { counter: 1, name: "X".to_owned(), addresses: Vec::new(), version: "1".to_owned(), protocol: 1 },
                ));
                ok(thief.prefer(&stolen, "work", Some(&stolen.id().0), 1));
                ok(thief.prefer(&x, "work", Some(&x.id().0), 2));
                let mut stolen_keep = vec![x.id().0];
                if variant != 1 {
                    stolen_keep.push(y.id().0);
                }
                assert!(!thief.remove(&x, &stolen.id().0, &stolen_keep, 20).is_empty());
                if variant == 2 {
                    let _ignored = thief.remove(&z, &y.id().0, &keep(&[&z]), 21);
                }
                if rng.below(2) == 0 {
                    let _ignored = thief.remove(&x, &honest.id().0, &keep(&[&x]), 22);
                }
                branches.push(thief);
            }
            let mut b_branch = base();
            let bx = key();
            assert!(!b_branch.remove(&stolen, &honest.id().0, &keep(&[&stolen]), 15).is_empty());
            ok(b_branch.add_server(&stolen, server(&bx, &stolen, "X2", Kind::Desktop, -5)));
            assert!(!b_branch.remove(&bx, &stolen.id().0, &keep(&[&bx]), 16).is_empty());
            branches.push(b_branch);

            let mut forward = honest_list.clone();
            for branch in &branches {
                assert!(forward.merge(&branch.to_bytes()).is_ok());
            }
            let mut backward = branches[0].clone();
            for branch in branches.iter().skip(1) {
                assert!(backward.merge(&branch.to_bytes()).is_ok());
            }
            assert!(backward.merge(&honest_list.to_bytes()).is_ok());
            for merged in [&forward, &backward] {
                for server in merged.servers() {
                    assert!(allowed_servers.contains(&server.id.0), "round {round}: {} got in", server.id.0);
                }
                for device in merged.devices().iter().filter(|device| device.removed_ms.is_none()) {
                    assert!(allowed_devices.contains(&device.id), "round {round}: device {} got in", device.id);
                }
            }
        }
    }

    #[test]
    fn a_current_member_may_vouch_a_cascade_back() {
        let founder = key();
        let a = key();
        let b = key();
        let h = key();
        let x = key();
        let mut base = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(base.add_server(&founder, server(&a, &founder, "A", Kind::Desktop, 2)));
        ok(base.add_server(&founder, server(&h, &founder, "H", Kind::Desktop, 2)));
        ok(base.add_server(&a, server(&b, &a, "B", Kind::Desktop, 2)));
        ok(base.add_server(&b, server(&x, &b, "X", Kind::Desktop, 2)));
        let mut parent = base.clone();
        assert!(!parent.remove(&founder, &a.id().0, &[], 10).is_empty());
        assert!(parent.server(&x.id().0).is_none());
        let mut voucher = base;
        assert_eq!(voucher.remove(&h, &b.id().0, &keep(&[&x]), 11), vec![b.id().0]);
        assert!(voucher.server(&x.id().0).is_some());
        ok(parent.merge(&voucher.to_bytes()));
        assert!(parent.server(&a.id().0).is_none());
        assert!(parent.server(&b.id().0).is_none());
        assert!(parent.server(&x.id().0).is_some());
    }

    fn views_agree(list: &List) {
        let again = parsed(list);
        assert_eq!(list.servers(), again.servers(), "servers");
        assert_eq!(list.devices(), again.devices(), "devices");
        let mut ids: BTreeSet<String> = list.entries.iter().map(|entry| entry.body.id.0.clone()).collect();
        ids.extend(list.devices.iter().map(|device| device.body.id.clone()));
        ids.extend(list.tombstones.iter().map(|tomb| tomb.id.clone()));
        ids.extend(again.entries.iter().map(|entry| entry.body.id.0.clone()));
        ids.extend(again.devices.iter().map(|device| device.body.id.clone()));
        ids.extend(again.tombstones.iter().map(|tomb| tomb.id.clone()));
        for id in ids {
            assert_eq!(list.server(&id), again.server(&id), "server {id}");
            assert_eq!(list.device(&id), again.device(&id), "device {id}");
            assert_eq!(list.removed(&id), again.removed(&id), "removed {id}");
        }
        let mut accounts: BTreeSet<String> = list.prefer.iter().map(|prefer| prefer.body.account.clone()).collect();
        accounts.extend(again.prefer.iter().map(|prefer| prefer.body.account.clone()));
        for account in accounts {
            assert_eq!(list.preferred(&account), again.preferred(&account), "preferred {account}");
        }
    }

    #[test]
    fn every_view_is_the_bytes_view() {
        let keys: [Identity; 6] = std::array::from_fn(|_| key());
        let devices: [Identity; 2] = std::array::from_fn(|_| key());
        let mut rng = Rng(0xfeed_face_cafe_beef);
        for round in 0..150 {
            let mut list = generated(&mut rng, &keys, &devices);
            views_agree(&list);
            let current = |list: &List| -> Vec<&Identity> {
                keys.iter().filter(|key| list.server(&key.id().0).is_some()).collect()
            };
            let members = current(&list);
            if let Some(by) = members.first() {
                let extra = key();
                if list.add_server(by, server(&extra, by, "Extra", Kind::Desktop, round as i64)).is_ok() {
                    views_agree(&list);
                }
            }
            let members = current(&list);
            if let Some(by) = members.first() {
                let extra = key();
                let _ignored = list.add_device(by, device(&extra, by, "Phone", round as i64));
                views_agree(&list);
                let _ignored = list.say(
                    by,
                    Facts { counter: 1, name: "Renamed".to_owned(), addresses: Vec::new(), version: "1".to_owned(), protocol: 1 },
                );
                views_agree(&list);
                let _ignored = list.prefer(by, "work", None, round as i64);
                views_agree(&list);
            }
            let members = current(&list);
            if members.len() >= 2 {
                let by = &members[0];
                let target = members[1].id().0;
                let _ignored = list.remove(by, &target, &[], round as i64);
                views_agree(&list);
            }
            let other = generated(&mut rng, &keys, &devices);
            if list.merge(&other.to_bytes()).is_ok() {
                views_agree(&list);
            }
        }
    }

    #[test]
    fn no_member_can_change_anothers_entry() {
        let founder = key();
        let honest = key();
        let thief = key();
        let real_server = key();
        let real_device = key();
        let device_id = did(&real_device);
        let mut honest_list = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(honest_list.add_server(&founder, server(&honest, &founder, "Honest", Kind::Desktop, 2)));
        ok(honest_list.add_server(&honest, server(&real_server, &honest, "Real", Kind::Desktop, 3)));
        ok(honest_list.add_device(&honest, device(&real_device, &honest, "iPhone", 4)));
        let mut hostile = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(hostile.add_server(&founder, server(&thief, &founder, "Thief", Kind::Desktop, 2)));
        ok(hostile.add_server(&thief, server(&real_server, &thief, "Forged", Kind::Desktop, 3)));
        ok(hostile.add_device(&thief, device(&real_device, &thief, "Forged phone", 4)));
        // Both are vouchers: the thief can add a copy but cannot change the key, and both the
        // server and the phone stay current with the original copy kept.
        let mut forward = honest_list.clone();
        ok(forward.merge(&hostile.to_bytes()));
        let mut backward = hostile.clone();
        ok(backward.merge(&honest_list.to_bytes()));
        assert_eq!(forward.to_bytes(), backward.to_bytes());
        for merged in [&forward, &backward] {
            assert!(merged.server(&real_server.id().0).is_some());
            assert!(!merged.removed(&real_server.id().0));
            assert_eq!(merged.server_for_key(&real_server.public()).map(|server| server.id.clone()), Some(real_server.id()));
            assert_eq!(merged.entries.iter().filter(|entry| entry.body.id == real_server.id()).count(), 2);
            assert!(merged.entries.iter().any(|entry| entry.body.id == real_server.id() && entry.body.added_by == honest.id()));
            assert!(merged.entries.iter().any(|entry| entry.body.id == real_server.id() && entry.body.added_by == thief.id()));
            assert!(!merged.removed(&device_id));
            assert_eq!(merged.device(&device_id).map(|device| device.key), Some(real_device.public()));
            assert_eq!(merged.devices.iter().filter(|device| device.body.id == device_id).count(), 2);
            assert!(merged.devices.iter().any(|device| device.body.id == device_id && device.body.added_by == honest.id()));
            assert!(merged.devices.iter().any(|device| device.body.id == device_id && device.body.added_by == thief.id()));
            assert_eq!(merged.devices().len(), 1);
        }
        // Later merges of either copy keep both vouched.
        for source in [&honest_list, &hostile] {
            let mut repeated = forward.clone();
            ok(repeated.merge(&source.to_bytes()));
            assert_eq!(repeated.to_bytes(), forward.to_bytes(), "a voucher went");
            assert!(repeated.server(&real_server.id().0).is_some());
            assert!(repeated.device(&device_id).is_some());
        }
        let again = parsed(&forward);
        assert_eq!(again.to_bytes(), forward.to_bytes());
        assert!(!again.removed(&real_server.id().0));
        assert!(!again.removed(&device_id));
        assert!(again.device(&device_id).is_some());
        assert!(again.server(&real_server.id().0).is_some());
        let mut self_merge = forward.clone();
        let same = ok(self_merge.merge(&forward.to_bytes()));
        assert!(!same.changed);
        assert!(same.removed.is_empty());
        assert_eq!(self_merge.to_bytes(), forward.to_bytes());
        // A fake key under the real device's id is not even an entry.
        let body = DeviceBody {
            id: device_id.clone(),
            name: "Forged phone".to_owned(),
            key: key().public(),
            added_by: thief.id(),
            added_ms: 4,
        };
        let mut changed = value(&honest_list);
        push(&mut changed, "devices", signed(&thief, "device", honest_list.mesh(), &body));
        assert!(matches!(List::from_bytes(&back(&changed)), Err(Error::Invalid)));
        // A server's facts are only its own to sign, so a member cannot re-say them either.
        let mut changed = value(&hostile);
        push(
            &mut changed,
            "facts",
            signed(
                &thief,
                "facts",
                hostile.mesh(),
                &FactsBody {
                    id: real_server.id(),
                    counter: 9,
                    name: "Forged facts".to_owned(),
                    addresses: Vec::new(),
                    version: "9".to_owned(),
                    protocol: 1,
                },
            ),
        );
        assert!(honest_list.merge(&back(&changed)).is_err(), "forged facts were accepted");
        assert!(honest_list.server(&real_server.id().0).is_some());
        assert!(honest_list.device(&device_id).is_some());
    }

    #[test]
    fn no_generated_member_can_change_anothers_entry() {
        let founder = key();
        let honest = key();
        let thief = key();
        let mut rng = Rng(0x1a2b_3c4d_5e6f_7081);
        for round in 0..80 {
            let mut honest_list = List::found(&founder, "Founder", Kind::Desktop, 1);
            ok(honest_list.add_server(&founder, server(&honest, &founder, "Honest", Kind::Desktop, 2)));
            let mut real_servers: Vec<Identity> = Vec::new();
            for at in 0..1 + rng.below(3) {
                let key = key();
                ok(honest_list.add_server(&honest, server(&key, &honest, &format!("Real {at}"), if at % 2 == 0 { Kind::Desktop } else { Kind::Portable }, at as i64)));
                real_servers.push(key);
            }
            let mut real_devices: Vec<Identity> = Vec::new();
            for at in 0..1 + rng.below(3) {
                let key = key();
                ok(honest_list.add_device(&honest, device(&key, &honest, "Real phone", at as i64)));
                real_devices.push(key);
            }
            let mut hostile = List::found(&founder, "Founder", Kind::Desktop, 1);
            ok(hostile.add_server(&founder, server(&thief, &founder, "Thief", Kind::Desktop, 2)));
            for key in &real_servers {
                ok(hostile.add_server(&thief, server(key, &thief, "Forged", Kind::Desktop, 3)));
            }
            for key in &real_devices {
                ok(hostile.add_device(&thief, device(key, &thief, "Forged phone", 4)));
            }
            let mut forward = honest_list.clone();
            ok(forward.merge(&hostile.to_bytes()));
            let mut backward = hostile.clone();
            ok(backward.merge(&honest_list.to_bytes()));
            assert_eq!(forward.to_bytes(), backward.to_bytes(), "round {round}: merge order changed the bytes");
            for merged in [&forward, &backward] {
                for key in &real_servers {
                    assert!(merged.server(&key.id().0).is_some(), "round {round}: a vouched server went");
                    assert!(!merged.removed(&key.id().0));
                    assert_eq!(merged.entries.iter().filter(|entry| entry.body.id == key.id()).count(), 2);
                    assert!(merged.entries.iter().any(|entry| entry.body.id == key.id() && entry.body.added_by == honest.id()));
                    assert!(merged.entries.iter().any(|entry| entry.body.id == key.id() && entry.body.added_by == thief.id()));
                }
                for key in &real_devices {
                    let id = did(key);
                    assert!(merged.device(&id).is_some(), "round {round}: a vouched device went");
                    assert!(!merged.removed(&id));
                    assert_eq!(merged.device(&id).map(|device| device.key), Some(key.public()));
                    assert_eq!(merged.devices.iter().filter(|device| device.body.id == id).count(), 2);
                    assert!(merged.devices.iter().any(|device| device.body.id == id && device.body.added_by == honest.id()));
                    assert!(merged.devices.iter().any(|device| device.body.id == id && device.body.added_by == thief.id()));
                }
                assert_eq!(merged.devices().len(), real_devices.len());
                // The control server, not re-signed, is untouched.
                assert!(merged.server(&honest.id().0).is_some());
            }
        }
    }

    #[test]
    fn a_tombstone_needs_a_signed_removal() {
        let founder = key();
        let phone = key();
        let id = did(&phone);
        let mut list = List::found(&founder, "Founder", Kind::Desktop, 1);
        ok(list.add_device(&founder, device(&phone, &founder, "iPhone", 2)));
        let tombstone = |id: String, key: PublicKey| match serde_json::to_value(Tombstone { id, key }) {
            Ok(value) => value,
            Err(error) => panic!("not a tombstone: {error:?}"),
        };
        let mut changed = value(&list);
        push(&mut changed, "tombstones", tombstone(id.clone(), phone.public()));
        assert!(List::from_bytes(&back(&changed)).is_err(), "a device was deleted unsigned");
        let mut changed = value(&list);
        push(&mut changed, "tombstones", tombstone(founder.id().0, founder.public()));
        assert!(List::from_bytes(&back(&changed)).is_err(), "the founder was deleted unsigned");
        assert_eq!(list.remove(&founder, &id, &[], 3), vec![id.clone()]);
        let again = parsed(&list);
        assert!(again.removed(&id));
        assert!(again.tombstones.iter().any(|tomb| tomb.id == id));
        assert!(again.removals.iter().any(|removal| removal.body.id == id));
    }

}
