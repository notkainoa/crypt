//! The servers a person's mail is on, as a client sees them, and the bodies of the routes about
//! them. Flat objects, lowercase enums, null for what there is none of: one Codable struct each.
use serde::{Deserialize, Serialize};

/// Every server, account and device, as one server knows them (Command::Mesh, GET /api/mesh,
/// ServerMessage::Mesh).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshView {
    /// "m_" and 16 hex.
    pub mesh: String,
    /// Of the list of servers and devices.
    pub revision: u64,
    /// The server that answers: "s_" and 16 hex.
    #[serde(rename = "self")]
    pub this: String,
    pub servers: Vec<ServerView>,
    pub accounts: Vec<AccountView>,
    pub devices: Vec<DeviceView>,
    /// The name of the Mac that removed this one; None while it is one of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_by: Option<String>,
}
impl MeshView {
    /// As a client that is not on this computer sees it: loopback is nothing to it.
    pub fn without_loopback(mut self) -> Self {
        for s in &mut self.servers {
            s.addresses.retain(|a| a.via != Via::Loopback);
        }
        self
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerView {
    pub id: String,
    pub name: String,
    pub kind: ServerKind,
    /// Its P-256 point, 65 bytes as base64url without padding.
    pub key: String,
    pub version: String,
    pub protocol: u32,
    pub state: ServerState,
    pub seen_ms: Option<i64>,
    /// In the order to try. Loopback is listed only for the answering server, and only to a client
    /// on its computer.
    pub addresses: Vec<Address>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerKind {
    Desktop,
    Portable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerState {
    /// The one that answers.
    Here,
    Connected,
    Unreachable,
    Removed,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub via: Via,
    /// ws:// on loopback, wss:// elsewhere; no path.
    pub url: String,
    pub trust: Trust,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    Loopback,
    Tailnet,
    Lan,
    Tunnel,
}
/// What a client holds the server at an address to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trust {
    /// Plain ws on this computer.
    Local,
    /// The certificate's key is the server's key.
    Key,
    /// The ordinary certificate check.
    Web,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountView {
    pub id: String,
    /// "google" or "imap".
    pub kind: String,
    pub address: String,
    /// The server that fetches it; None while none is known to.
    pub lead: Option<String>,
    pub term: u64,
    pub servers: Vec<Standing>,
}
/// How one server stands for one account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standing {
    pub server: String,
    pub role: Role,
    pub signed_in: bool,
    /// A lead's: its feed's head. A follower's: the lead's seq it has applied.
    pub seq: u64,
    /// How old the newest thing it has applied is; 0 for a lead.
    pub behind_ms: i64,
    pub copying: Option<Copying>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Lead,
    Follow,
}
/// Messages copied from the lead so far, of how many.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copying {
    pub done: u64,
    pub of: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceView {
    /// 16 hex, as GET /api/devices has it.
    pub id: String,
    pub name: String,
    pub key: String,
    /// The server that added it.
    pub added_by: String,
    pub added_ms: i64,
    pub removed_ms: Option<i64>,
}

// The app's own routes: only a client on the server's computer may ask.

/// POST /api/mesh/invite: an invitation to another Mac.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invited {
    /// inbox://join/…
    pub invite: String,
    /// Seconds.
    pub expires_in: u64,
}
/// POST /api/mesh/join/preview and /api/mesh/join (which answers the MeshView).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRequest {
    pub invite: String,
    /// join: this Mac's accounts that are the other's under another name, and that the person chose to
    /// have as the other has them. Each is removed here once the join is made on both.
    #[serde(default)]
    pub use_theirs: Vec<String>,
}
/// What joining would do (it spends nothing).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinPreview {
    pub server: ServerView,
    pub plan: Vec<PlanLine>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanLine {
    /// The account's id here, or there when only there.
    pub account: String,
    pub address: String,
    pub action: PlanAction,
    pub problem: Option<PlanProblem>,
    /// The account's name on the other Mac; None when it isn't there.
    #[serde(default)]
    pub there: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanAction {
    /// It is there: this server gets a copy.
    CopyHere,
    /// It is here: the other server gets one.
    CopyThere,
    /// Both have it.
    Same,
}
/// Why it can't be joined as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanProblem {
    /// One mailbox, under another id there.
    OtherName,
    /// One id, for another mailbox there.
    NameTaken,
    /// Drafts, unsent mail or pending changes here are in the way.
    UnsentWork,
    /// A recently sent email is still being copied into Sent on this Mac (first hour).
    FilingSent,
}
/// PUT /api/mesh/reach, and what it answers: where this server listens for the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reach {
    pub tailnet: bool,
    pub lan: bool,
}
/// GET /api/mesh/reach, and what PUT answers: the same, and where this server listens now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reached {
    pub tailnet: bool,
    pub lan: bool,
    /// "100.101.4.2:49741".
    #[serde(default)]
    pub listening: Vec<String>,
}
/// DELETE /api/mesh/servers/<id>, when it has a body: the servers the person keeps. It never keeps one
/// the removal's cascade takes (those no current Mac outside it vouches for); without a body, every
/// one outside the cascade stays.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveServer {
    #[serde(default)]
    pub keep: Vec<String>,
}
/// PUT /api/mesh/name, and what it answers: what this Mac is called on the others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshName {
    pub name: String,
}
/// PUT /api/mesh/accounts/<id>/prefer: the server that is to fetch it, or none in particular.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prefer {
    pub server: Option<String>,
}

// Macs on one tailnet that offer themselves (local-only too). An offer says its name and nothing
// else, and only while Settings › Servers is open there; both people compare a short code; what
// comes of it is an invitation, joined as a pasted one is (join/preview, join).

/// PUT /api/mesh/offering: Settings › Servers is open here (it looks for the other Macs' offers), or
/// not any more. PUT /api/mesh/offer, with the same: this Mac offers itself (the person pressed Add a
/// Mac…, and its sheet is up), or not any more. Either is said again before `expires_in`, or it stops by
/// itself. A Mac alone listens for the others only while it offers itself or an invitation of its lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferingRequest {
    pub open: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offering {
    pub open: bool,
    /// Seconds; 0 when not open.
    pub expires_in: u64,
}
/// GET /api/mesh/offers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offers {
    /// Macs that offer themselves now.
    pub offers: Vec<Offer>,
    /// Connections asked for from here and of here, until they end.
    pub pairings: Vec<Pairing>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    /// This server's own handle for it, for a while.
    pub id: String,
    pub name: String,
}
/// POST /api/mesh/offers/<id>/connect answers it; GET /api/mesh/pairings/<id> asks again, and POST
/// /api/mesh/pairings/<id> (PairingAnswer) says yes or no on the Mac that was asked. DELETE on it
/// takes it back.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pairing {
    pub id: String,
    /// The other Mac's.
    pub name: String,
    /// Asked of this Mac (its person answers), rather than from it.
    pub incoming: bool,
    /// Short digits, the same on both Macs; None until both have it.
    pub code: Option<String>,
    pub state: PairingState,
    /// Seconds.
    pub expires_in: u64,
    /// On the Mac that asked, once both people said the code is the same (the other Mac's `confirmed`,
    /// and this one's own POST /api/mesh/pairings/<id> with confirm): what join/preview and join take.
    pub invite: Option<String>,
}
/// Never the invitation.
impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pairing")
            .field("id", &self.id)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PairingState {
    Waiting,
    Confirmed,
    Refused,
    Expired,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingAnswer {
    pub confirm: bool,
}

// A device's key, and a session from it.

/// POST /auth/connect/<code>, as JSON: `key` is the device's P-256 point (65 bytes, base64url).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectRequest {
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub key: Option<String>,
    /// With a key: base64url of the device's DER ECDSA signature over `inbox_mesh::pairing_proof`
    /// (the server's id, the code and the Host as sent).
    #[serde(default)]
    pub signature: Option<String>,
}
/// POST /api/devices/key: a device already signed in adds its key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceKey {
    pub key: String,
    /// base64url of the DER ECDSA signature, made with that key, over `inbox_mesh::key_claim_proof`
    /// (the server's id, the calling session's device id and the Host as sent).
    #[serde(default)]
    pub signature: Option<String>,
}
/// POST /auth/key/challenge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChallengeRequest {
    pub device: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Challenge {
    /// 32 bytes, base64url.
    pub nonce: String,
    pub server: String,
    /// Seconds.
    pub expires_in: u64,
}
/// POST /auth/key/session: the signature (base64url of a DER ECDSA) over
/// inbox_mesh::device_proof's bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySessionRequest {
    pub device: String,
    pub nonce: String,
    pub signature: String,
}
/// What signing in answers, by a key as by a pairing code. (No Debug: it holds its token.)
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySession {
    pub token: String,
    /// Unix seconds.
    pub expires: u64,
    pub device: SignedInDevice,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedInDevice {
    pub id: String,
    pub name: String,
    pub created_ms: u64,
    pub seen_ms: u64,
    pub expires_s: u64,
    /// "token" here.
    pub kind: String,
    #[serde(default)]
    pub by: Option<String>,
}
/// Why an invitation or a connection comes to nothing, as the error of its refusal: it isn't one (or
/// another Mac answered), its five minutes are over, it was used, the person there said no, or the
/// Mac can't be reached.
pub const WRONG: &str = "wrong";
pub const EXPIRED: &str = "expired";
pub const USED: &str = "used";
pub const DECLINED: &str = "declined";
pub const UNREACHABLE: &str = "unreachable";
/// The 409's error: an account to be used as the other Mac has it has drafts, unsent mail or pending
/// changes here. Nothing was joined or removed.
pub const UNSENT_WORK: &str = "unsent_work";
/// The 409's error: a recently sent email on an account to be replaced is still being put into Sent.
pub const FILING_SENT: &str = "filing_sent";
/// The 409's error: an invitation that came by a connection asked from this Mac, whose code its own
/// person hasn't confirmed.
pub const UNCONFIRMED: &str = "unconfirmed";
/// The 409's error: this server has compared lists with no other for too long to vouch for a device.
pub const STALE_LIST: &str = "stale_list";
