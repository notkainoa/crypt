//! Invitations, and joining another server's mesh; Macs of one tailnet user that offer themselves.
//!
//! An invitation is single use, five minutes, and carries the inviting server's key: the Mac that
//! joins speaks to that key or to nobody. An offer trusts nothing: the two people compare a short
//! code made from both keys and from nonces neither side could choose after seeing the other's, and
//! what comes of it is an invitation that only the key that asked can use.

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use inbox_api::mesh::{DECLINED, EXPIRED, FILING_SENT, UNCONFIRMED, JoinPreview, JoinRequest, MeshView, Offer, Offers as OffersAnswer, Pairing, PairingState, PlanAction, PlanLine, PlanProblem, Reach, ServerState, ServerView, UNREACHABLE, UNSENT_WORK, USED, WRONG};
use inbox_mesh::{Device, Invite, Kind, List, PublicKey, Server, commitment, confirm_code};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::{Core, Off, now_ms, peers, random, reach, socket, tls};
use crate::http::Served;

/// How long an invitation may be used, and how many are kept.
const LIVE: Duration = Duration::from_secs(300);
const INVITES: usize = 16;
/// How long one is known at all.
const KNOWN: Duration = Duration::from_secs(30 * 60);
/// The longest invitation read.
const INVITE: usize = 4096;
/// How long Settings › Servers being open here is taken for, unless it is said again.
pub const OFFERING: Duration = Duration::from_secs(60);
/// How often this person's other computers are listed while it is open.
const COMPUTERS: Duration = Duration::from_secs(15);
/// How long an offer found elsewhere is shown, and how often they are looked for.
const FOUND: Duration = Duration::from_secs(20);
const LOOK: Duration = Duration::from_secs(4);
/// How long two people have to compare the code, and how long its end can be read.
const COMPARE: Duration = Duration::from_secs(120);
const ENDED: Duration = Duration::from_secs(300);
/// How long an invitation that came by a connection is known as one (an invitation lives five minutes).
const KEPT: Duration = Duration::from_secs(30 * 60);
/// Connections asked of this Mac at once.
const INCOMING: usize = 2;
const PAIRINGS: usize = 8;
/// How long the other Mac may take to answer, and the most it may say.
const ANSWER: Duration = Duration::from_secs(8);
const PROBE: Duration = Duration::from_secs(3);
const SAID: usize = 256 * 1024;
const NAME: usize = 1024;
/// A pairing's long poll.
pub const PAIR_WAIT: Duration = Duration::from_secs(20);
/// How long to wait for the listener to be there.
const BIND: Duration = Duration::from_secs(5);
/// The most accounts another server may say it has.
const ACCOUNTS: usize = 64;

/// Why it can't be done, as a client hears it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal(pub u16, pub &'static str);

impl From<Off> for Refusal {
    fn from(off: Off) -> Refusal {
        Refusal(409, off.word())
    }
}

/// The invitations, oldest first; one that was used or ran out is known for a while, to say so.
#[derive(Default)]
pub struct Invites {
    all: Mutex<VecDeque<Live>>,
    /// This Mac's accounts as of the last invitation, what its holder is told: read by the app's own
    /// route, so that another server's runs nothing.
    accounts: Mutex<Vec<Account>>,
}

struct Live {
    code: String,
    issued: Instant,
    used: bool,
    /// The only key it is for, when it is for one.
    only: Option<PublicKey>,
}

impl Live {
    /// Why a code that is this one can't be used by this key. One that is for another key is like one
    /// that never was.
    fn check(&self, key: Option<&PublicKey>) -> Result<(), Refusal> {
        if self.only.as_ref().is_some_and(|only| Some(only) != key) {
            return Err(Refusal(410, WRONG));
        }
        if self.used {
            return Err(Refusal(410, USED));
        }
        if self.issued.elapsed() >= LIVE { Err(Refusal(410, EXPIRED)) } else { Ok(()) }
    }
}

impl Invites {
    fn lock(&self) -> MutexGuard<'_, VecDeque<Live>> {
        self.all.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn issue(&self, only: Option<PublicKey>) -> Option<String> {
        let code = URL_SAFE_NO_PAD.encode(random::<16>()?);
        let mut live = self.lock();
        live.retain(|l| l.issued.elapsed() < KNOWN);
        while live.len() >= INVITES {
            let _oldest = live.pop_front();
        }
        live.push_back(Live { code: code.clone(), issued: Instant::now(), used: false, only });
        Some(code)
    }

    /// Whether any can still be used.
    pub fn live(&self) -> bool {
        self.lock().iter().any(|l| !l.used && l.issued.elapsed() < LIVE)
    }

    /// Why a code can't be used by this key, when it can't. It isn't spent.
    pub fn check(&self, code: &str, key: Option<&PublicKey>) -> Result<(), Refusal> {
        let all = self.lock();
        let known = all.iter().find(|l| crate::pairing::well_formed(code) && l.code == code);
        known.map_or(Err(Refusal(410, WRONG)), |live| live.check(key))
    }

    /// Spends a code, the one time.
    fn redeem(&self, code: &str, key: &PublicKey) -> Result<(), Refusal> {
        let mut all = self.lock();
        let known = all.iter_mut().find(|l| crate::pairing::well_formed(code) && l.code == code);
        let live = known.ok_or(Refusal(410, WRONG))?;
        live.check(Some(key))?;
        live.used = true;
        Ok(())
    }

    fn forget(&self, code: &str) {
        self.lock().retain(|l| l.code != code);
    }
}

/// An invitation to this server's mesh. It is for anyone who has it, or for one key alone.
pub async fn invite(core: &Arc<Core>, served: &Served, only: Option<PublicKey>) -> Result<(String, u64), Refusal> {
    core.ready()?;
    let accounts = own_accounts(core, served).await;
    *core.invites.accounts.lock().unwrap_or_else(|p| p.into_inner()) = accounts;
    let _one = core.joining.lock().await;
    let code = core.invites.issue(only).ok_or(Refusal(500, "random"))?;
    if let Err(refusal) = listening(core).await {
        core.invites.forget(&code);
        core.nudge.notify_one();
        return Err(refusal);
    }
    let addresses = core.own_addresses();
    let expires_s = unix_s() + LIVE.as_secs();
    let made = core.with(|own| own.list.server(&own.me().0).cloned().map(|server| Invite { mesh: own.list.mesh().to_owned(), server, addresses, code, expires_s }));
    let text = made.flatten().map(|invite| invite.encode()).filter(|text| !text.is_empty() && text.len() <= INVITE);
    // Spent by itself when it comes to nothing: its code was never said.
    text.map(|text| (text, LIVE.as_secs())).ok_or(Refusal(500, "invite"))
}

/// Waits until this server listens where another can reach it.
async fn listening(core: &Arc<Core>) -> Result<(), Refusal> {
    let mut binding = core.binding.subscribe();
    core.nudge.notify_one();
    let bound = async {
        while core.own_addresses().is_empty() {
            if binding.changed().await.is_err() {
                return;
            }
        }
    };
    let _in_time = tokio::time::timeout(BIND, bound).await;
    if core.own_addresses().is_empty() { Err(Refusal(409, "not_reachable")) } else { Ok(()) }
}

/// This Mac's accounts, as a join compares them: every one with an address, each the mailbox its
/// engine says it is. Asked by the app's own routes alone. (The engine's view has none while this Mac
/// is the only one.)
async fn own_accounts(core: &Core, served: &Served) -> Vec<Account> {
    let Ok(inbox_api::Answer::Directory(page)) = local(served, inbox_api::Command::Directory).await else { return vec![] };
    let boxes: BTreeMap<String, String> = core.engine().map(|e| e.mailboxes()).unwrap_or_default().into_iter().collect();
    let real = page.accounts.into_iter().filter(|a| a.info.kind != "synthetic");
    let account = |a: inbox_api::AccountInfo| {
        let address = a.address.filter(|v| !v.trim().is_empty())?;
        Some(Account { mailbox: boxes.get(&a.id).cloned().unwrap_or_default(), name: Some(reach::clean(&a.name)), id: a.id, kind: a.kind, address })
    };
    real.filter_map(|a| account(a.info)).collect()
}

/// A command of the app's own, which asked for this.
async fn local(served: &Served, command: inbox_api::Command) -> Result<inbox_api::Answer, inbox_api::Fault> {
    let asking = crate::hub::Asking { who: crate::guard::Principal::Local, may: Arc::new(|| true) };
    served.hub.command(asking, inbox_api::wire::ClientMessage::new(0, command), 0).await
}

fn unix_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// Between the two servers.

/// POST /mesh/v1/join/preview.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewAsked {
    pub code: String,
}
/// What the inviting server says before it is joined.
#[derive(Serialize, Deserialize)]
pub struct PreviewSaid {
    pub accounts: Vec<Account>,
}
/// An account as another server has it: which mailbox it is, under which id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub kind: String,
    pub address: String,
    /// Which mailbox it is, whatever it is called. Said to whoever has an invitation's code, as it
    /// joins, and to nobody else.
    pub mailbox: String,
    /// What it is called, when that is known.
    #[serde(default)]
    pub name: Option<String>,
}
/// POST /mesh/v1/join. The key is the connection's.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinAsked {
    pub code: String,
    pub id: String,
    pub name: String,
    pub kind: Kind,
}

/// What an invitation's holder is told of this Mac's accounts: as they were when it was made.
pub fn invited_accounts(core: &Core) -> Vec<Account> {
    core.invites.accounts.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Another server joins this one's mesh with a code: the list it is in from here.
pub fn admit(core: &Arc<Core>, asked: JoinAsked, key: PublicKey) -> Result<Vec<u8>, Refusal> {
    // Looked at before the code is spent: a server that was removed makes a new key and asks again.
    if core.was_removed(&asked.id) {
        return Err(Refusal(403, "removed"));
    }
    core.invites.check(&asked.code, Some(&key))?;
    let there = core.with(|own| {
        let of_key = own.list.server_for_key(&key).map(|s| s.id.0.clone());
        let of_id = own.list.server(&asked.id).map(|s| s.key);
        (of_key, of_id, own.identity.public())
    });
    let Some((of_key, of_id, mine)) = there else { return Err(Refusal(409, "off")) };
    // Another's id, another's key, or this server's own.
    if key == mine || of_id.is_some_and(|k| k != key) || of_key.as_ref().is_some_and(|id| *id != asked.id) {
        return Err(Refusal(400, "identity"));
    }
    if core.device_with(&key) {
        return Err(Refusal(400, "identity"));
    }
    core.invites.redeem(&asked.code, &key)?;
    if of_key.is_none() {
        let added = core.change(|own| {
            let me = own.identity.clone();
            let name = reach::clean(&asked.name);
            let server = Server { id: inbox_mesh::ServerId(asked.id.clone()), name, kind: asked.kind, key, added_by: me.id(), added_ms: now_ms(), facts: inbox_mesh::Facts::default() };
            own.list.add_server(&me, server)?;
            // What the two know is the same from here.
            own.compared_ms = Some(now_ms());
            Ok(((), vec![]))
        });
        match added {
            Some(Ok(_)) => {}
            Some(Err(inbox_mesh::Error::Removed)) => return Err(Refusal(403, "removed")),
            Some(Err(_)) => return Err(Refusal(400, "identity")),
            None => return Err(Refusal(409, "off")),
        }
    }
    // Only a list that has it as it said it is.
    let in_it = core.with(|own| own.list.server(&asked.id).is_some_and(|s| s.key == key));
    if in_it != Some(true) {
        return Err(Refusal(400, "identity"));
    }
    core.list_bytes().ok_or(Refusal(409, "off"))
}

// On the Mac that joins.

/// What another server answers.
struct Heard {
    status: u16,
    body: Vec<u8>,
}

impl Heard {
    /// Its refusal, as this one's own.
    fn refusal(&self) -> Refusal {
        #[derive(Deserialize)]
        struct Why {
            error: String,
        }
        let why = serde_json::from_slice::<Why>(&self.body).map(|w| w.error).unwrap_or_default();
        match (self.status, why.as_str()) {
            (410, "used") => Refusal(410, USED),
            (410, "expired") => Refusal(410, EXPIRED),
            (410, _) => Refusal(410, WRONG),
            (403, "removed") => Refusal(403, "removed"),
            _ => Refusal(502, "answer"),
        }
    }
}

/// Asks the inviting server, at the addresses it named, by its key alone.
async fn ask(core: &Arc<Core>, own: Option<&tls::Own>, invite: &Invite, path: &str, body: Vec<u8>) -> Result<Heard, Refusal> {
    let config = tls::caller(own, tls::Expect::Key(invite.server.key)).map_err(|_| Refusal(500, "key"))?;
    let client = peers::builder(config).build().map_err(|_| Refusal(500, "key"))?;
    // The person asked for this one, wherever it said it is: still only the tailnet or a local network.
    let anywhere = Reach { tailnet: true, lan: true };
    for at in invite.addresses.iter().take(8).filter_map(|url| socket(url)).filter(|at| core.place.may_ask(*at, anywhere)) {
        let asked = client.post(format!("https://{at}{path}")).timeout(ANSWER).header(reqwest::header::CONTENT_TYPE, "application/json").body(body.clone());
        match asked.send().await {
            Ok(answer) => {
                let status = answer.status().as_u16();
                let body = peers::read(answer, SAID).await.ok_or(Refusal(502, "answer"))?;
                return Ok(Heard { status, body });
            }
            Err(e) if e.is_connect() => continue,
            Err(_) => break,
        }
    }
    Err(Refusal(502, UNREACHABLE))
}

fn decode(text: &str) -> Result<Invite, Refusal> {
    let invite = (text.len() <= INVITE).then(|| Invite::decode(text.trim())).flatten().ok_or(Refusal(400, WRONG))?;
    if invite.expires_s < unix_s() {
        return Err(Refusal(410, EXPIRED));
    }
    Ok(invite)
}

/// What joining would do. It spends nothing.
pub async fn preview(core: &Arc<Core>, served: &Served, text: &str) -> Result<JoinPreview, Refusal> {
    let invite = decode(text)?;
    may_join(core, &invite)?;
    let (_, said) = look(core, &invite).await?;
    let plan = plan(served, &own_accounts(core, served).await, &said.accounts).await;
    let facts = &invite.server.facts;
    let name = reach::clean(if facts.name.is_empty() { &invite.server.name } else { &facts.name });
    let addresses = invite.addresses.iter().filter_map(|url| core.address(url, Reach { tailnet: true, lan: true })).collect();
    let server = ServerView {
        id: invite.server.id.0.clone(),
        name,
        kind: super::kind(invite.server.kind),
        key: invite.server.key.text(),
        version: facts.version.chars().filter(|c| !c.is_control()).take(80).collect(),
        protocol: facts.protocol,
        state: ServerState::Connected,
        seen_ms: Some(now_ms()),
        addresses,
    };
    Ok(JoinPreview { server, plan })
}

async fn look(core: &Arc<Core>, invite: &Invite) -> Result<(Option<tls::Own>, PreviewSaid), Refusal> {
    // Its key is shown only where an invitation may be for that key alone.
    let own = core.with(|own| (!own.removed).then(|| own.tls.clone())).flatten();
    let body = serde_json::to_vec(&PreviewAsked { code: invite.code.clone() }).map_err(|_| Refusal(500, "invite"))?;
    let heard = ask(core, own.as_ref(), invite, "/mesh/v1/join/preview", body).await?;
    if heard.status != 200 {
        return Err(heard.refusal());
    }
    let said: PreviewSaid = serde_json::from_slice(&heard.body).map_err(|_| Refusal(502, "answer"))?;
    let fits = |a: &Account| super::routes::account_fits(&a.id) && a.kind.len() <= 16 && [&a.address, &a.mailbox].iter().all(|t| t.len() <= 512 && !t.chars().any(char::is_control));
    if said.accounts.len() > ACCOUNTS || !said.accounts.iter().all(fits) {
        return Err(Refusal(502, "answer"));
    }
    let mut said = said;
    for account in &mut said.accounts {
        account.name = account.name.as_deref().map(reach::clean);
    }
    Ok((own, said))
}

/// Not one it is in already, nor from a mesh of its own with others in it.
fn may_join(core: &Core, invite: &Invite) -> Result<(), Refusal> {
    if let Some(off) = core.off()
        && !off.can_begin_again()
    {
        return Err(off.into());
    }
    let refused = core.with(|own| {
        if own.removed {
            return None;
        }
        if own.list.mesh() == invite.mesh || own.list.server(&invite.server.id.0).is_some() {
            return Some(Refusal(409, "already"));
        }
        (!own.alone()).then_some(Refusal(409, "in_another"))
    });
    refused.flatten().map_or(Ok(()), Err)
}

/// Joins: this server is in the other's list from here, and its own is that one. Whatever keeps it
/// from being so leaves every account here as it was; one that is to be as the other has it is removed
/// here only after.
pub async fn join(core: &Arc<Core>, served: &Served, request: &JoinRequest) -> Result<MeshView, Refusal> {
    let _one = core.joining.lock().await;
    let invite = decode(&request.invite)?;
    // One that came by a connection asked from here: its code compared by this Mac's own person too.
    if core.offers.unconfirmed(&invite.code) {
        return Err(Refusal(409, UNCONFIRMED));
    }
    may_join(core, &invite)?;
    core.ready()?;
    let (_, said) = look(core, &invite).await?;
    let theirs = &request.use_theirs;
    let lines = plan(served, &own_accounts(core, served).await, &said.accounts).await;
    for line in &lines {
        match line.problem {
            None => {}
            Some(PlanProblem::OtherName) if theirs.contains(&line.account) => {}
            Some(PlanProblem::UnsentWork) if theirs.contains(&line.account) => return Err(Refusal(409, UNSENT_WORK)),
            Some(PlanProblem::FilingSent) if theirs.contains(&line.account) => return Err(Refusal(409, FILING_SENT)),
            Some(_) => return Err(Refusal(409, "problem")),
        }
    }
    // Only one that is the other's under another name is taken away here.
    if !theirs.iter().all(|id| lines.iter().any(|l| l.account == *id && l.problem == Some(PlanProblem::OtherName))) {
        return Err(Refusal(409, "problem"));
    }
    // This Mac leaves what it fetches to the one it joins until it has that one's feed: the inviter keeps
    // leading. (Only here: the inviting side never says so.)
    if let Some(engine) = core.engine() {
        engine.joining();
    }
    let bytes = match enter(core, &invite).await {
        // Another server removed this one before it heard: a new key is another server.
        Err(Refusal(403, "removed")) => {
            core.told_removed();
            core.ready()?;
            enter(core, &invite).await?
        }
        entered => entered?,
    };
    let list = List::from_bytes(&bytes).map_err(|_| Refusal(502, "answer"))?;
    let taken = core.change(|own| {
        let mine = list.server(&own.me().0).is_some_and(|s| s.key == own.identity.public());
        let theirs = list.server(&invite.server.id.0).is_some_and(|s| s.key == invite.server.key);
        if list.mesh() != invite.mesh || !mine || !theirs || !own.alone() {
            return Err(Refusal(502, "answer"));
        }
        let me = own.identity.clone();
        // (Alone, every voucher here is this one's.)
        let devices: Vec<Device> = own.list.devices().iter().filter(|d| d.removed_ms.is_none() && d.added_by == me.id()).cloned().collect();
        let before = own.replace_list(list);
        for device in devices {
            // One the other list has too is one device, with this one's voucher besides; one it won't
            // have (a server's key, or out for good) stays out.
            if own.list.server_for_key(&device.key).is_none() {
                let _kept = own.list.add_device(&me, device);
            }
        }
        own.compared_ms = Some(now_ms());
        own.removed = false;
        own.removed_by = None;
        Ok((before, vec![]))
    });
    match taken {
        Some(Ok((_, Ok(())))) => {}
        // It couldn't be written, so it isn't so: the other has it in its list, and the next
        // invitation takes it up.
        Some(Ok((before, Err(_)))) => {
            let _undone = core.change(|own| {
                let _theirs = own.replace_list(before);
                Ok::<_, std::convert::Infallible>(((), vec![]))
            });
            return Err(Refusal(500, "not_saved"));
        }
        Some(Err(refusal)) => return Err(refusal),
        None => return Err(Refusal(409, "off")),
    }
    // Both have it now. What was written here meanwhile stays here, under its own name.
    for account in theirs {
        if unsent(served, account).await.is_none()
            && let Err(fault) = local(served, inbox_api::Command::Remove(account.clone())).await
        {
            crate::say!("inbox: an account that was to be the other Mac's stays: {fault}");
        }
    }
    core.say_facts();
    // It answers once this server is reachable too, when it can be.
    let _when_it_can = listening(core).await;
    core.say_facts();
    core.view().ok_or(Refusal(409, "off"))
}

async fn enter(core: &Arc<Core>, invite: &Invite) -> Result<Vec<u8>, Refusal> {
    let own = core.with(|own| own.tls.clone()).ok_or(Refusal(409, "off"))?;
    let id = core.id().ok_or(Refusal(409, "off"))?;
    let asked = JoinAsked { code: invite.code.clone(), id, name: core.name(), kind: core.computer.kind };
    let body = serde_json::to_vec(&asked).map_err(|_| Refusal(500, "invite"))?;
    let heard = ask(core, Some(&own), invite, "/mesh/v1/join", body).await?;
    if heard.status == 200 { Ok(heard.body) } else { Err(heard.refusal()) }
}

/// One line for each mailbox either has.
async fn plan(served: &Served, mine: &[Account], theirs: &[Account]) -> Vec<PlanLine> {
    let mut lines = compare(mine, theirs);
    for line in &mut lines {
        // The mailbox would be taken away here and copied again: nothing unsent may be lost by it.
        if line.problem == Some(PlanProblem::OtherName)
            && let Some(problem) = unsent(served, &line.account).await
        {
            line.problem = Some(problem);
        }
    }
    lines
}

/// Which mailbox is which: by its kind and address, never by the name someone gave it.
fn compare(mine: &[Account], theirs: &[Account]) -> Vec<PlanLine> {
    let called = |account: &Account| account.name.clone().unwrap_or_else(|| account.id.clone());
    let line = |account: &Account, action, problem, there: Option<&Account>| PlanLine { account: account.id.clone(), address: account.address.clone(), action, problem, there: there.map(called) };
    let mut lines: Vec<PlanLine> = theirs
        .iter()
        .map(|their| match mine.iter().find(|m| same(m, their)) {
            Some(m) if m.id == their.id => line(m, PlanAction::Same, None, Some(their)),
            Some(m) => line(m, PlanAction::Same, Some(PlanProblem::OtherName), Some(their)),
            None if mine.iter().any(|m| m.id == their.id) => line(their, PlanAction::CopyHere, Some(PlanProblem::NameTaken), Some(their)),
            None => line(their, PlanAction::CopyHere, None, Some(their)),
        })
        .collect();
    for m in mine {
        if !theirs.iter().any(|t| same(t, m)) {
            // Its name's being another's there is said once, on the other's line.
            let taken = theirs.iter().any(|t| t.id == m.id);
            lines.push(line(m, PlanAction::CopyThere, taken.then_some(PlanProblem::NameTaken), None));
        }
    }
    lines
}

/// One mailbox, as the engines tell them apart (MeshHandle::mailboxes): one that isn't known is no other.
fn same(a: &Account, b: &Account) -> bool {
    a.kind == b.kind && !a.mailbox.is_empty() && a.mailbox == b.mailbox
}


/// Whether an account here has drafts, mail that waits to go, changes not made yet, or a recently
/// sent email whose copy is still being put into Sent. Asks the mailbox directly (stopping at the
/// first hit); fails safe to `UnsentWork` when it can't be told.
async fn unsent(served: &Served, account: &str) -> Option<PlanProblem> {
    let profile = served.mesh.profile.clone();
    let account = account.to_owned();
    let now = now_ms();
    match tokio::task::spawn_blocking(move || {
        let store = inbox_store::Store::open(&profile, false)?;
        store.join_unsent(&account, now)
    })
    .await
    {
        Ok(Ok(inbox_store::submission::JoinUnsent::None)) => None,
        Ok(Ok(inbox_store::submission::JoinUnsent::FilingSent)) => Some(PlanProblem::FilingSent),
        Ok(Ok(inbox_store::submission::JoinUnsent::Work)) | Ok(Err(_)) | Err(_) => Some(PlanProblem::UnsentWork),
    }
}

// Macs that offer themselves.

#[derive(Default)]
pub struct Offers(Mutex<Offering>);

#[derive(Default)]
struct Offering {
    /// Settings › Servers is open here: the others' offers are looked for.
    looking: Option<Instant>,
    /// This Mac offers itself (Add a Mac…): it listens, and answers an offer.
    until: Option<Instant>,
    /// This person's other computers on the tailnet, as last listed; None: it can't be told.
    computers: Option<Vec<Ipv4Addr>>,
    listing: bool,
    found: BTreeMap<String, Found>,
    looked: Option<Instant>,
    pairings: BTreeMap<String, Pair>,
    /// Codes of the invitations that came by a connection asked from here, and its id: joined only once
    /// this Mac's own person confirmed the code. Kept past the connection, until long past its time.
    paired: BTreeMap<String, (String, Instant)>,
}

struct Found {
    name: String,
    at: SocketAddr,
    key: PublicKey,
    seen: Instant,
}

/// A connection asked for, on either Mac.
struct Pair {
    name: String,
    incoming: bool,
    key: PublicKey,
    /// The other's address, on the Mac that asked; its own id for this.
    there: Option<(SocketAddr, String)>,
    committed: Option<[u8; 32]>,
    nonce: [u8; 32],
    code: Option<String>,
    state: PairingState,
    invite: Option<String>,
    /// This Mac's own person said the code is the same.
    here: bool,
    until: Instant,
    changed: watch::Sender<u64>,
}

impl Pair {
    fn end(&mut self, state: PairingState) {
        self.state = state;
        self.until = Instant::now() + ENDED;
        self.changed.send_modify(|n| *n += 1);
    }
}

impl Offers {
    fn lock(&self) -> MutexGuard<'_, Offering> {
        let mut all = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        // Asked of this Mac while it offered itself: the offer over, so is what it began.
        let offered = all.until.is_some_and(|until| until > now);
        for pair in all.pairings.values_mut() {
            if pair.state == PairingState::Waiting && (pair.until <= now || pair.incoming && !offered) {
                pair.end(PairingState::Expired);
            }
        }
        all.pairings.retain(|_, pair| pair.until > now);
        all.found.retain(|_, found| found.seen.elapsed() < FOUND);
        all.paired.retain(|_, (_, at)| at.elapsed() < KEPT);
        all
    }

    /// Whether Settings › Servers is open here, or this Mac offers itself.
    pub fn open(&self) -> bool {
        let all = self.lock();
        let now = Instant::now();
        [all.looking, all.until].iter().any(|at| at.is_some_and(|at| at > now))
    }

    /// Whether this Mac offers itself (Add a Mac…).
    pub fn offering(&self) -> bool {
        self.lock().until.is_some_and(|until| until > Instant::now())
    }

    /// Whether an offer may be answered to this address: one of this person's own computers, while
    /// this Mac offers itself.
    fn may_hear(&self, from: IpAddr) -> bool {
        let all = self.lock();
        all.until.is_some_and(|until| until > Instant::now()) && all.computers.as_ref().is_some_and(|c| c.iter().any(|ip| IpAddr::V4(*ip) == from))
    }

    /// Why an invitation may not be joined here: it came by a connection asked from this Mac, and this
    /// Mac's own person hasn't confirmed its code.
    fn unconfirmed(&self, code: &str) -> bool {
        let all = self.lock();
        all.paired.get(code).is_some_and(|(id, _)| !all.pairings.get(id).is_some_and(|p| p.here))
    }
}

/// PUT /api/mesh/offering (Settings › Servers: the others' offers are looked for) and PUT
/// /api/mesh/offer (Add a Mac…: this Mac offers itself, and listens for that while it does): how long
/// it stands.
pub fn offering(core: &Arc<Core>, offer: bool, open: bool) -> Result<u64, Refusal> {
    fn at(all: &mut Offering, offer: bool) -> &mut Option<Instant> {
        if offer { &mut all.until } else { &mut all.looking }
    }
    if !open {
        *at(&mut core.offers.lock(), offer) = None;
        core.nudge.notify_one();
        return Ok(0);
    }
    core.ready()?;
    let list = {
        let mut all = core.offers.lock();
        *at(&mut all, offer) = Some(Instant::now() + OFFERING);
        !std::mem::replace(&mut all.listing, true)
    };
    core.nudge.notify_one();
    if list {
        let core = core.clone();
        core.runtime.clone().spawn(async move {
            while core.offers.open() {
                let computers = core.place.own_computers().await;
                core.offers.lock().computers = computers;
                tokio::time::sleep(COMPUTERS).await;
            }
            let mut all = core.offers.lock();
            all.listing = false;
            all.computers = None;
            drop(all);
            // Nothing is offered: nothing needs to listen for it.
            core.nudge.notify_one();
        });
    }
    Ok(OFFERING.as_secs())
}

/// GET /api/mesh/offers.
pub fn offers(core: &Arc<Core>) -> OffersAnswer {
    let (answer, look) = {
        let mut all = core.offers.lock();
        let now = Instant::now();
        let open = [all.looking, all.until].iter().any(|at| at.is_some_and(|at| at > now));
        let look = open && all.looked.is_none_or(|at| at.elapsed() >= LOOK);
        if look {
            all.looked = Some(Instant::now());
        }
        let offers = all.found.iter().map(|(id, f)| Offer { id: id.clone(), name: f.name.clone() }).collect();
        (OffersAnswer { offers, pairings: all.pairings.iter().map(|(id, p)| said(id, p)).collect() }, look)
    };
    if look {
        let core = core.clone();
        core.runtime.clone().spawn(async move { find(&core).await });
    }
    answer
}

/// Looks for offers on this person's other computers.
async fn find(core: &Arc<Core>) {
    let computers = core.offers.lock().computers.clone().unwrap_or_default();
    let looking = computers.into_iter().map(|computer| {
        let core = core.clone();
        async move {
            for at in core.place.offered_at(computer) {
                if let Some((name, key)) = probe(at).await {
                    let known = core.with(|own| own.identity.public() == key || own.list.server_for_key(&key).is_some());
                    if known == Some(false) {
                        let mut all = core.offers.lock();
                        let id = all.found.iter().find(|(_, f)| f.key == key).map(|(id, _)| id.clone()).or_else(|| random::<16>().map(|r| URL_SAFE_NO_PAD.encode(r)));
                        if let Some(id) = id {
                            all.found.insert(id, Found { name: reach::clean(&name), at, key, seen: Instant::now() });
                        }
                        return;
                    }
                }
            }
        }
    });
    futures_util::future::join_all(looking).await;
}

/// GET /mesh/v1/offer: its name, and the key it proved. Nothing of this server's is shown.
async fn probe(at: SocketAddr) -> Option<(String, PublicKey)> {
    let seen = Arc::new(Mutex::new(None));
    let config = tls::caller(None, tls::Expect::Any(seen.clone())).ok()?;
    let client = peers::builder(config).build().ok()?;
    let answer = client.get(format!("https://{at}/mesh/v1/offer")).timeout(PROBE).send().await.ok()?;
    if answer.status() != reqwest::StatusCode::OK {
        return None;
    }
    let said: Offered = serde_json::from_slice(&peers::read(answer, NAME).await?).ok()?;
    let key = (*seen.lock().unwrap_or_else(|p| p.into_inner()))?;
    Some((said.name, key))
}

/// What an offer says: a name and nothing else.
#[derive(Serialize, Deserialize)]
pub struct Offered {
    pub name: String,
}

/// This Mac's offer, to one that may hear it.
pub fn offered(core: &Core, from: IpAddr) -> Option<Offered> {
    core.offers.may_hear(from).then(|| Offered { name: core.name() })
}

fn said(id: &str, pair: &Pair) -> Pairing {
    let left = pair.until.saturating_duration_since(Instant::now()).as_secs();
    Pairing {
        id: id.to_owned(),
        name: pair.name.clone(),
        incoming: pair.incoming,
        code: pair.code.clone(),
        state: pair.state,
        expires_in: if pair.state == PairingState::Waiting { left } else { 0 },
        // The Mac that was asked says it to the other, never on its own screen; the one that asked
        // shows it once its own person confirmed too.
        invite: if pair.incoming || !pair.here { None } else { pair.invite.clone() },
    }
}

/// POST /mesh/v1/pair, /mesh/v1/pair/<id>/open, and what GET answers.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairAsked {
    pub name: String,
    pub committed: String,
}
#[derive(Serialize, Deserialize)]
pub struct PairSaid {
    pub pairing: String,
    pub nonce: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairOpened {
    pub nonce: String,
}
#[derive(Serialize, Deserialize)]
pub struct PairEnd {
    pub state: PairingState,
    pub invite: Option<String>,
}

fn bytes32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 43 {
        return None;
    }
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}

/// Another Mac asks to connect: this one's nonce, before the other's is known.
pub fn pair_asked(core: &Core, from: IpAddr, key: PublicKey, asked: &PairAsked) -> Result<PairSaid, Refusal> {
    if !core.offers.may_hear(from) {
        return Err(Refusal(404, "offer"));
    }
    let committed = bytes32(&asked.committed).ok_or(Refusal(400, "pair"))?;
    let own = core.with(|own| (own.identity.public(), own.list.server_for_key(&key).is_some())).ok_or(Refusal(404, "offer"))?;
    if own.0 == key || own.1 {
        return Err(Refusal(409, "already"));
    }
    let (id, nonce) = (random::<16>().ok_or(Refusal(500, "random"))?, random::<32>().ok_or(Refusal(500, "random"))?);
    let id = URL_SAFE_NO_PAD.encode(id);
    let mut all = core.offers.lock();
    // Asked again by the same Mac: the last one stands.
    for pair in all.pairings.values_mut() {
        if pair.incoming && pair.key == key && pair.state == PairingState::Waiting {
            pair.end(PairingState::Expired);
        }
    }
    let waiting = all.pairings.values().filter(|p| p.incoming && p.state == PairingState::Waiting).count();
    if waiting >= INCOMING || all.pairings.len() >= PAIRINGS {
        return Err(Refusal(503, "busy"));
    }
    let pair = Pair { name: reach::clean(&asked.name), incoming: true, key, there: None, committed: Some(committed), nonce, code: None, state: PairingState::Waiting, invite: None, here: false, until: Instant::now() + COMPARE, changed: watch::channel(0).0 };
    all.pairings.insert(id.clone(), pair);
    Ok(PairSaid { pairing: id, nonce: URL_SAFE_NO_PAD.encode(nonce) })
}

/// The other Mac shows its nonce: what it committed to, or it is refused. Both have the code then.
pub fn pair_opened(core: &Core, id: &str, key: PublicKey, opened: &PairOpened) -> Result<(), Refusal> {
    let nonce = bytes32(&opened.nonce).ok_or(Refusal(400, "pair"))?;
    let mine = core.with(|own| own.identity.public()).ok_or(Refusal(404, "pair"))?;
    let mut all = core.offers.lock();
    let pair = all.pairings.get_mut(id).filter(|p| p.incoming && p.key == key && p.state == PairingState::Waiting).ok_or(Refusal(404, "pair"))?;
    // Once: it has said all it could before this Mac's nonce was known.
    let committed = pair.committed.take().ok_or(Refusal(409, "pair"))?;
    let code = match commitment(&key, &nonce) {
        Ok(shown) if shown == committed => confirm_code((&key, &nonce), (&mine, &pair.nonce)).ok(),
        _ => None,
    };
    if code.is_none() {
        pair.end(PairingState::Refused);
        return Err(Refusal(400, "pair"));
    }
    pair.code = code;
    pair.changed.send_modify(|n| *n += 1);
    Ok(())
}

/// How it stands for the Mac that asked, once it ends or `wait` is over.
pub async fn pair_end(core: &Arc<Core>, id: &str, key: PublicKey, wait: Duration) -> Result<PairEnd, Refusal> {
    let until = tokio::time::Instant::now() + wait.min(PAIR_WAIT);
    loop {
        let mut changed = {
            let all = core.offers.lock();
            let pair = all.pairings.get(id).filter(|p| p.incoming && p.key == key).ok_or(Refusal(404, "pair"))?;
            if pair.state != PairingState::Waiting || tokio::time::Instant::now() >= until {
                return Ok(PairEnd { state: pair.state, invite: pair.invite.clone() });
            }
            pair.changed.subscribe()
        };
        let _changed = tokio::time::timeout_at(until, changed.changed()).await;
    }
}

/// The Mac that asked takes it back.
pub fn pair_taken_back(core: &Core, id: &str, key: PublicKey) -> Result<(), Refusal> {
    let mut all = core.offers.lock();
    let pair = all.pairings.get_mut(id).filter(|p| p.incoming && p.key == key).ok_or(Refusal(404, "pair"))?;
    if pair.state == PairingState::Waiting {
        pair.end(PairingState::Expired);
    }
    Ok(())
}

/// POST /api/mesh/offers/<id>/connect.
pub async fn connect(core: &Arc<Core>, id: &str) -> Result<Pairing, Refusal> {
    core.ready()?;
    let (at, key, name) = {
        let all = core.offers.lock();
        if all.pairings.len() >= PAIRINGS {
            return Err(Refusal(503, "busy"));
        }
        all.found.get(id).map(|f| (f.at, f.key, f.name.clone())).ok_or(Refusal(404, EXPIRED))?
    };
    let (own, mine) = core.with(|own| (own.tls.clone(), own.identity.public())).ok_or(Refusal(409, "off"))?;
    let config = tls::caller(Some(&own), tls::Expect::Key(key)).map_err(|_| Refusal(500, "key"))?;
    let client = peers::builder(config).build().map_err(|_| Refusal(500, "key"))?;
    let nonce = random::<32>().ok_or(Refusal(500, "random"))?;
    let committed = commitment(&mine, &nonce).map_err(|_| Refusal(500, "key"))?;
    let asked = PairAsked { name: core.name(), committed: URL_SAFE_NO_PAD.encode(committed) };
    let answer = post(&client, at, "/mesh/v1/pair", &asked).await?;
    let said: PairSaid = serde_json::from_slice(&answer).map_err(|_| Refusal(502, "answer"))?;
    let theirs = bytes32(&said.nonce).filter(|_| crate::pairing::well_formed(&said.pairing)).ok_or(Refusal(502, "answer"))?;
    post(&client, at, &format!("/mesh/v1/pair/{}/open", said.pairing), &PairOpened { nonce: URL_SAFE_NO_PAD.encode(nonce) }).await?;
    let code = confirm_code((&mine, &nonce), (&key, &theirs)).map_err(|_| Refusal(500, "key"))?;
    let own_id = URL_SAFE_NO_PAD.encode(random::<16>().ok_or(Refusal(500, "random"))?);
    let pair = Pair { name, incoming: false, key, there: Some((at, said.pairing.clone())), committed: None, nonce, code: Some(code), state: PairingState::Waiting, invite: None, here: false, until: Instant::now() + COMPARE, changed: watch::channel(0).0 };
    let answer = {
        let mut all = core.offers.lock();
        let answer = self::said(&own_id, &pair);
        all.pairings.insert(own_id.clone(), pair);
        answer
    };
    let core = core.clone();
    core.runtime.clone().spawn(async move { wait_for_end(&core, &client, at, &said.pairing, &own_id, key).await });
    Ok(answer)
}

async fn post<T: Serialize>(client: &reqwest::Client, at: SocketAddr, path: &str, body: &T) -> Result<Vec<u8>, Refusal> {
    let body = serde_json::to_vec(body).map_err(|_| Refusal(500, "pair"))?;
    let asked = client.post(format!("https://{at}{path}")).timeout(ANSWER).header(reqwest::header::CONTENT_TYPE, "application/json").body(body);
    let answer = asked.send().await.map_err(|_| Refusal(502, UNREACHABLE))?;
    match answer.status().as_u16() {
        200 | 204 => peers::read(answer, SAID).await.ok_or(Refusal(502, "answer")),
        // Settings was closed there, or the codes' time was over.
        404 => Err(Refusal(404, EXPIRED)),
        409 => Err(Refusal(409, "already")),
        503 => Err(Refusal(409, DECLINED)),
        _ => Err(Refusal(502, "answer")),
    }
}

/// Asks the other Mac how it ended, until it has.
async fn wait_for_end(core: &Arc<Core>, client: &reqwest::Client, at: SocketAddr, there: &str, id: &str, key: PublicKey) {
    let mut failed = 0;
    loop {
        if !core.offers.lock().pairings.get(id).is_some_and(|p| p.state == PairingState::Waiting) {
            return;
        }
        let asked = client.get(format!("https://{at}/mesh/v1/pair/{there}")).timeout(PAIR_WAIT + ANSWER).send().await;
        let end: Option<PairEnd> = match asked {
            Ok(answer) if answer.status() == reqwest::StatusCode::OK => match peers::read(answer, SAID).await {
                Some(body) => serde_json::from_slice(&body).ok(),
                None => None,
            },
            Ok(answer) if answer.status() == reqwest::StatusCode::NOT_FOUND => Some(PairEnd { state: PairingState::Expired, invite: None }),
            _ => None,
        };
        let Some(end) = end else {
            failed += 1;
            if failed > 5 {
                return end_pairing(core, id, PairingState::Expired, None);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        };
        match end.state {
            PairingState::Waiting => {}
            PairingState::Confirmed => {
                // An invitation from the Mac whose code was compared, and no other's.
                let invite = end.invite.filter(|text| decode(text).is_ok_and(|i| i.server.key == key));
                let state = if invite.is_some() { PairingState::Confirmed } else { PairingState::Refused };
                return end_pairing(core, id, state, invite);
            }
            state => return end_pairing(core, id, state, None),
        }
    }
}

fn end_pairing(core: &Core, id: &str, state: PairingState, invite: Option<String>) {
    let mut all = core.offers.lock();
    let Some(pair) = all.pairings.get_mut(id).filter(|p| p.state == PairingState::Waiting) else { return };
    let code = invite.as_deref().and_then(|text| decode(text).ok()).map(|i| i.code);
    pair.invite = invite;
    pair.end(state);
    if let Some(code) = code {
        all.paired.insert(code, (id.to_owned(), Instant::now()));
    }
}

/// GET /api/mesh/pairings/<id>.
pub fn pairing(core: &Core, id: &str) -> Option<Pairing> {
    core.offers.lock().pairings.get(id).map(|pair| said(id, pair))
}

/// POST /api/mesh/pairings/<id>: the person on either Mac. On the one that was asked, a yes makes the
/// invitation for the other; on the one that asked, it lets its own service join with it.
pub async fn answer(core: &Arc<Core>, served: &Served, id: &str, confirm: bool) -> Result<Pairing, Refusal> {
    if core.offers.lock().pairings.get(id).is_some_and(|p| !p.incoming) {
        return answer_here(core, id, confirm);
    }
    let key = {
        let mut all = core.offers.lock();
        let pair = all.pairings.get_mut(id).ok_or(Refusal(404, EXPIRED))?;
        // Only here, only once both have the code, and only once.
        match pair.state {
            PairingState::Waiting => {}
            PairingState::Confirmed => return Err(Refusal(409, USED)),
            PairingState::Refused => return Err(Refusal(409, DECLINED)),
            PairingState::Expired => return Err(Refusal(409, EXPIRED)),
        }
        if !pair.incoming || pair.code.is_none() {
            return Err(Refusal(409, WRONG));
        }
        if !confirm {
            pair.end(PairingState::Refused);
            return Ok(said(id, pair));
        }
        pair.key
    };
    let (invite, _) = invite(core, served, Some(key)).await?;
    let mut all = core.offers.lock();
    let pair = all.pairings.get_mut(id).filter(|p| p.state == PairingState::Waiting).ok_or(Refusal(409, EXPIRED))?;
    pair.invite = Some(invite);
    pair.here = true;
    pair.end(PairingState::Confirmed);
    Ok(said(id, pair))
}

/// On the Mac that asked: its person compared the code (yes), or not (no, and the other Mac is told).
/// Before the other's answer or after it; once.
fn answer_here(core: &Arc<Core>, id: &str, confirm: bool) -> Result<Pairing, Refusal> {
    let mut all = core.offers.lock();
    let pair = all.pairings.get_mut(id).ok_or(Refusal(404, EXPIRED))?;
    match pair.state {
        PairingState::Waiting | PairingState::Confirmed => {}
        PairingState::Refused => return Err(Refusal(409, DECLINED)),
        PairingState::Expired => return Err(Refusal(409, EXPIRED)),
    }
    if pair.here {
        return Err(Refusal(409, USED));
    }
    if pair.code.is_none() {
        return Err(Refusal(409, WRONG));
    }
    if confirm {
        pair.here = true;
        return Ok(said(id, pair));
    }
    pair.invite = None;
    pair.end(PairingState::Refused);
    let answer = said(id, pair);
    let there = pair.there.clone().map(|(at, there)| (at, there, pair.key));
    drop(all);
    tell_taken_back(core, there);
    Ok(answer)
}

/// DELETE /api/mesh/pairings/<id>, on either Mac.
pub fn take_back(core: &Arc<Core>, id: &str) -> Result<(), Refusal> {
    let there = {
        let mut all = core.offers.lock();
        let mut pair = all.pairings.remove(id).ok_or(Refusal(404, EXPIRED))?;
        if pair.state == PairingState::Waiting {
            pair.end(PairingState::Expired);
        }
        pair.there.map(|(at, there)| (at, there, pair.key))
    };
    tell_taken_back(core, there);
    core.nudge.notify_one();
    Ok(())
}

/// The Mac that was asked hears that the connection is taken back.
fn tell_taken_back(core: &Arc<Core>, there: Option<(SocketAddr, String, PublicKey)>) {
    let Some((at, there, key)) = there else { return };
    let own = core.with(|own| own.tls.clone());
    core.runtime.spawn(async move {
        let client = tls::caller(own.as_ref(), tls::Expect::Key(key)).ok().and_then(|c| peers::builder(c).build().ok());
        if let Some(client) = client {
            let _unheard = client.delete(format!("https://{at}/mesh/v1/pair/{there}")).timeout(ANSWER).send().await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{Place, reach::Lab};
    use inbox_api::{Answer, Command, ComposeMode, Draft, DraftFields, DraftServer, SendFailure};
    use inbox_source::{Actor, Change, ChangePage, Collection, Discovery, Filing, PageEnd, Role};

    fn sample_draft(account: &str, id: &str) -> String {
        let d = Draft {
            action: None,
            server: DraftServer::default(),
            other_version: None,
            quote: String::new(),
            from: Some(format!("{account}@home.test")),
            id: id.into(),
            account: account.into(),
            revision: 1,
            mode: ComposeMode::New,
            fields: DraftFields {
                to: vec!["alice@friends.test".into()],
                subject: "Dinner plans".into(),
                body: "See you at seven.".into(),
                ..DraftFields::default()
            },
            thread: None,
            parent_id: None,
            refs: vec![],
            attachments: vec![],
            went: None,
        };
        serde_json::to_string(&d).expect("draft json")
    }

    async fn test_served(profile: &std::path::Path) -> Arc<Served> {
        let handle = tokio::runtime::Handle::current();
        let place = Place::Lab(Lab { machine: "lab".into(), name: "Lab".into(), ..Lab::default() });
        let mesh = crate::mesh::Core::open(profile, "lab", false, place, handle.clone()).await;
        let mut options = inbox_engine::Options::new(profile);
        options.fixture = true;
        options.demo = false;
        options.automatic_sync = false;
        options.prefetch = false;
        let hub = crate::hub::Hub::start(options, handle.clone()).expect("engine");
        let auth = Arc::new(crate::auth::Auth::open(profile).expect("auth"));
        let remote = crate::tunnel::Remote::new(handle, 1, profile.to_owned());
        let guard = Arc::new(crate::guard::Guard::new(auth.clone(), "secret".to_owned(), 1, remote.status()).expect("guard"));
        let served = Arc::new(Served {
            hub,
            auth,
            pairing: crate::pairing::Pairing::new(),
            remote,
            guard,
            mesh,
            streams: Arc::default(),
            site: crate::web::Site::find(),
            push: crate::push::Push::open(profile, true, None),
            pictures: inbox_store::image_cache::ImageDiskCache::open(profile),
            images: None,
            port: 1,
            version: "lab".to_owned(),
            stop: tokio::sync::watch::channel(false).0,
        });
        for _ in 0..600 {
            if matches!(local(&served, Command::Directory).await, Ok(Answer::Directory(_))) {
                return served;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("engine did not start");
    }

    /// Joining two Macs must not treat an unresolved "may already have been sent" prompt as
    /// finished: an account whose only open item is that question must still count as having
    /// unsent work so the account and question are not silently removed.
    #[tokio::test]
    async fn maybe_sent_elsewhere_counts_as_unsent_during_join() {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let profile = std::env::temp_dir().join(format!("aplos-join-maybe-sent-{}-{stamp}", std::process::id()));
        let _gone = std::fs::remove_dir_all(&profile);
        std::fs::create_dir_all(&profile).expect("profile dir");

        let mut store = inbox_store::Store::create(&profile, None, true).expect("store");
        store.init_credentials().expect("creds");
        store.init_google().expect("google");
        store.init_outbox().expect("outbox");
        store.init_submissions().expect("submissions");
        store.init_attachments().expect("attachments");
        store.init_search().expect("search");
        store.init_local_journal().expect("local");
        store.enable_projection(0).expect("projection");

        for (acct, addr) in [("open_q", "open@home.test"), ("finished", "done@home.test")] {
            let inbox = Collection { key: format!("{acct}:INBOX"), name: "Inbox".into(), role: Role::Inbox };
            store
                .register(&Discovery {
                    account: acct.into(),
                    name: acct.into(),
                    source_kind: "imap".into(),
                    identity: Actor { name: acct.into(), endpoint: Some(addr.into()) },
                    mark_hue: 200.0,
                    filing: Filing::Folders,
                    capabilities: vec![],
                    stream: "seed".into(),
                    collections: vec![inbox.clone()],
                    label_colors: vec![],
                })
                .expect("register");
            store.ingest(acct, "seed", ChangePage { changes: vec![Change::Collection(inbox)], end: PageEnd::Complete("1".into()) }).expect("ingest");
        }
        drop(store);

        let conn = rusqlite::Connection::open(profile.join("inbox.sqlite")).expect("sqlite");
        for (acct, addr) in [("open_q", "open@home.test"), ("finished", "done@home.test")] {
            conn.execute(
                "INSERT INTO imap_accounts(a,host,port,tls,username,test_ca,credential,fixture_file,server_caps) VALUES(?1,'127.0.0.1',993,1,?2,NULL,?3,1,'')",
                rusqlite::params![acct, addr, format!("cred-{acct}")],
            )
            .expect("imap_accounts");
        }
        let maybe_json = serde_json::to_string(&SendFailure::MaybeSentElsewhere { entry: None }).expect("json");
        let refused_json = serde_json::to_string(&SendFailure::RecipientRefused).expect("json");
        let insert = "INSERT INTO submission(a,state,due,mid,draft,raw,envelope,sender,name,filing,reply,confirmed,failure) VALUES(?1,?2,1000,?3,?4,X'','{}',?5,'Me','none',0,0,?6)";
        conn.execute(insert, rusqlite::params!["open_q", "rejected", "m-maybe@home.test", sample_draft("open_q", "d1"), "open@home.test", maybe_json]).expect("maybe row");
        conn.execute(insert, rusqlite::params!["finished", "accepted", "m-ok@home.test", sample_draft("finished", "d2"), "done@home.test", Option::<String>::None]).expect("accepted row");
        conn.execute(insert, rusqlite::params!["finished", "canceled", "m-cancel@home.test", sample_draft("finished", "d3"), "done@home.test", Option::<String>::None]).expect("canceled row");
        conn.execute(insert, rusqlite::params!["finished", "rejected", "m-refused@home.test", sample_draft("finished", "d4"), "done@home.test", refused_json]).expect("refused row");
        drop(conn);

        let served = test_served(&profile).await;
        match local(&served, Command::ListOutgoing("open_q".into())).await {
            Ok(Answer::OutgoingList(rows)) => assert_eq!(rows.len(), 1, "expected 1 outgoing row for open_q"),
            other => panic!("ListOutgoing(open_q) failed: {other:?}"),
        }
        assert_eq!(unsent(&served, "finished").await, None, "accepted, canceled, and ordinary rejected sends must count as finished");
        assert_eq!(unsent(&served, "open_q").await, Some(PlanProblem::UnsentWork), "unresolved MaybeSentElsewhere must count as unsent work");

        let mine = vec![
            Account { id: "open_q".into(), kind: "imap".into(), address: "open@home.test".into(), mailbox: "open@home.test".into(), name: Some("Open".into()) },
            Account { id: "finished".into(), kind: "imap".into(), address: "done@home.test".into(), mailbox: "done@home.test".into(), name: Some("Done".into()) },
        ];
        let theirs = vec![
            Account { id: "open_other".into(), kind: "imap".into(), address: "open@home.test".into(), mailbox: "open@home.test".into(), name: Some("Open".into()) },
            Account { id: "done_other".into(), kind: "imap".into(), address: "done@home.test".into(), mailbox: "done@home.test".into(), name: Some("Done".into()) },
        ];
        let planned = plan(&served, &mine, &theirs).await;
        let prob = |acct: &str| planned.iter().find(|l| l.account == acct).and_then(|l| l.problem);
        assert_eq!(prob("open_q"), Some(PlanProblem::UnsentWork), "account with unresolved MaybeSentElsewhere must be blocked from removal");
        assert_eq!(prob("finished"), Some(PlanProblem::OtherName), "finished account can be renamed to the other Mac's copy");

        served.hub.stop(Duration::from_secs(2)).await;
        let _gone = std::fs::remove_dir_all(&profile);
    }

    /// An accepted send whose copy is still being put into Sent blocks joining with `FilingSent`
    /// during the first hour (including past 128 newer sends), and stops blocking once an hour has
    /// passed. Questions and scheduled emails continue to block with `UnsentWork` past 128 sends.
    #[tokio::test]
    async fn unfiled_sent_copy_and_question_past_128_sends_count_as_unsent() {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let profile = std::env::temp_dir().join(format!("aplos-join-filing-128-{}-{stamp}", std::process::id()));
        let _gone = std::fs::remove_dir_all(&profile);
        std::fs::create_dir_all(&profile).expect("profile dir");

        let mut store = inbox_store::Store::create(&profile, None, true).expect("store");
        store.init_credentials().expect("creds");
        store.init_google().expect("google");
        store.init_outbox().expect("outbox");
        store.init_submissions().expect("submissions");
        store.init_attachments().expect("attachments");
        store.init_search().expect("search");
        store.init_local_journal().expect("local");
        store.enable_projection(0).expect("projection");

        let accounts = [
            ("f_deciding", "deciding@home.test"),
            ("f_pending", "pending@home.test"),
            ("f_filing", "filing@home.test"),
            ("f_uncertain", "uncertain@home.test"),
            ("f_stale", "stale@home.test"),
            ("f_failed", "failed@home.test"),
            ("past_128", "many@home.test"),
            ("sched_128", "sched@home.test"),
            ("filing_128", "filing128@home.test"),
        ];
        for (acct, addr) in accounts {
            let inbox = Collection { key: format!("{acct}:INBOX"), name: "Inbox".into(), role: Role::Inbox };
            store
                .register(&Discovery {
                    account: acct.into(),
                    name: acct.into(),
                    source_kind: "imap".into(),
                    identity: Actor { name: acct.into(), endpoint: Some(addr.into()) },
                    mark_hue: 200.0,
                    filing: Filing::Folders,
                    capabilities: vec![],
                    stream: "seed".into(),
                    collections: vec![inbox.clone()],
                    label_colors: vec![],
                })
                .expect("register");
            store.ingest(acct, "seed", ChangePage { changes: vec![Change::Collection(inbox)], end: PageEnd::Complete("1".into()) }).expect("ingest");
        }
        drop(store);

        let now = now_ms();
        let five_min_ago = now - 5 * 60_000;
        let over_hour_ago = now - 61 * 60_000;
        let conn = rusqlite::Connection::open(profile.join("inbox.sqlite")).expect("sqlite");
        for (acct, addr) in accounts {
            conn.execute(
                "INSERT INTO imap_accounts(a,host,port,tls,username,test_ca,credential,fixture_file,server_caps) VALUES(?1,'127.0.0.1',993,1,?2,NULL,?3,1,'')",
                rusqlite::params![acct, addr, format!("cred-{acct}")],
            )
            .expect("imap_accounts");
        }
        let insert = "INSERT INTO submission(a,state,due,mid,draft,raw,envelope,sender,name,filing,reply,confirmed,failure) VALUES(?1,?2,?8,?3,?4,X'','{}',?5,'Me',?6,0,0,?7)";
        for (acct, addr, filing, at) in [
            ("f_deciding", "deciding@home.test", "deciding", five_min_ago),
            ("f_pending", "pending@home.test", "pending", five_min_ago),
            ("f_filing", "filing@home.test", "filing", five_min_ago),
            ("f_uncertain", "uncertain@home.test", "uncertain", five_min_ago),
            ("f_stale", "stale@home.test", "pending", over_hour_ago),
            ("f_failed", "failed@home.test", "failed", five_min_ago),
        ] {
            conn.execute(
                insert,
                rusqlite::params![acct, "accepted", format!("m-{acct}@home.test"), sample_draft(acct, acct), addr, filing, Option::<String>::None, at],
            )
            .expect("filing row");
        }
        let maybe_json = serde_json::to_string(&SendFailure::MaybeSentElsewhere { entry: None }).expect("json");
        conn.execute(
            insert,
            rusqlite::params!["past_128", "rejected", "m-past128-maybe@home.test", sample_draft("past_128", "d0"), "many@home.test", "none", maybe_json, over_hour_ago],
        )
        .expect("maybe row");
        conn.execute(
            insert,
            rusqlite::params!["sched_128", "scheduled", "m-sched128-0@home.test", sample_draft("sched_128", "s0"), "sched@home.test", "none", Option::<String>::None, now + 3_600_000],
        )
        .expect("scheduled row");
        conn.execute(
            insert,
            rusqlite::params!["filing_128", "accepted", "m-filing128-pending@home.test", sample_draft("filing_128", "f0"), "filing128@home.test", "pending", Option::<String>::None, five_min_ago],
        )
        .expect("pending filing row");
        for (acct, addr) in [("past_128", "many@home.test"), ("sched_128", "sched@home.test"), ("filing_128", "filing128@home.test")] {
            for i in 1..=130 {
                conn.execute(
                    insert,
                    rusqlite::params![acct, "accepted", format!("m-{acct}-{i}@home.test"), sample_draft(acct, &format!("n{i}")), addr, "none", Option::<String>::None, now - 10_000 + i],
                )
                .expect("newer accepted");
            }
        }
        drop(conn);

        let served = test_served(&profile).await;
        // `init_submissions()` rewrites in-flight `filing='filing'` to `'uncertain'` on startup;
        // set `'filing'` after startup so this test genuinely exercises the live `'filing'` state.
        let conn = rusqlite::Connection::open(profile.join("inbox.sqlite")).expect("sqlite");
        conn.execute("UPDATE submission SET filing='filing' WHERE a='f_filing'", []).expect("set live filing");
        drop(conn);

        for acct in ["f_deciding", "f_pending", "f_filing", "f_uncertain", "filing_128"] {
            assert_eq!(unsent(&served, acct).await, Some(PlanProblem::FilingSent), "{acct} at 5 minutes must block with FilingSent");
        }
        assert_eq!(unsent(&served, "f_stale").await, None, "unfiled Sent copy over an hour old must allow joining");
        assert_eq!(unsent(&served, "f_failed").await, None, "failed filing must not block joining");
        assert_eq!(unsent(&served, "past_128").await, Some(PlanProblem::UnsentWork), "open MaybeSentElsewhere past 128 sends must block with UnsentWork");
        assert_eq!(unsent(&served, "sched_128").await, Some(PlanProblem::UnsentWork), "scheduled email past 128 sends must block with UnsentWork");

        served.hub.stop(Duration::from_secs(2)).await;
        let _gone = std::fs::remove_dir_all(&profile);
    }
}
