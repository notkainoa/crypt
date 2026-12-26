//! The person's Macs, as the app knows them: Settings › Servers (what it shows, and the calls it makes
//! to this Mac's own service, on a thread of its own as Remote access's are), and which Mac an
//! account's mail comes through. `links` chooses the one the app reads through.

#[cfg(not(target_arch = "wasm32"))]
pub mod links;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use inbox_api::mesh::{JoinPreview, MeshView, Offers, Pairing, PairingState, PlanAction, PlanLine, PlanProblem, Reach, Reached, Role, ServerKind, ServerState, ServerView};
use inbox_core::LocalClock;
use rune::TextEdit;
use rune::time::Instant;

use crate::words as w;

/// How often the page asks again while it's open.
const AGAIN: Duration = Duration::from_secs(2);
/// And while two Macs are being connected.
const SOON: Duration = Duration::from_millis(700);
/// How old mail is before the Mac it waits for is named.
const AS_OF_MS: i64 = 60_000;
/// Behind by this much, a Mac that's off is said to be behind rather than when it went.
const DAYS_MS: i64 = 86_400_000;

/// What a press on the page asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// "Add a Mac…": an invitation, shown until it's used or has run out.
    Invite,
    CopyInvite,
    /// "Join another Mac": the field for an invitation.
    Join,
    Continue,
    /// "Use Mac Studio's", on an account that has another name there.
    UseTheirs(String),
    Confirm,
    /// Back from joining, or from a question.
    Cancel,
    /// A Mac that offers itself.
    Connect(String),
    /// The code that was asked for, on either Mac: called off, or answered.
    Answer(String, bool),
    AskRemove(String),
    Remove(String),
    /// "Join" beside the code, on the Mac that asked: its person compares it too.
    JoinAsked,
    /// "Rename" on this Mac's row; Enter keeps the name typed, Escape the one it had.
    Rename,
    Named,
    /// "Change", beside where this Mac can be reached.
    ReachOpen,
    Reach(Reach),
    /// Sign in to this account on this Mac too.
    SignIn(String),
    NotNow(String),
}

/// An invitation being shown.
pub struct Invitation {
    pub text: String,
    pub until: Instant,
    /// The Macs there were when it was made: one more is the one it connected.
    before: Vec<String>,
}

impl Invitation {
    pub fn left(&self) -> u64 {
        self.until.saturating_duration_since(Instant::now()).as_secs_f64().ceil() as u64
    }
}

/// Joining another Mac, in the page's place.
#[derive(Default)]
pub struct Joining {
    /// The invitation, as pasted, and the Mac it's from once it has been looked at.
    pub invite: String,
    pub preview: Option<JoinPreview>,
    /// Accounts that take the other Mac's: removed here once the join is made on both.
    pub theirs: BTreeSet<String>,
    /// Being looked at, or joined.
    pub busy: bool,
    /// Both people have said so on their Macs: nothing more is asked unless something stands in the
    /// way.
    agreed: bool,
    pub problem: Option<String>,
}

impl Joining {
    /// It may be joined: nothing in the plan stands in the way.
    pub fn can(&self) -> bool {
        self.preview.as_ref().is_some_and(|p| p.plan.iter().all(|l| l.problem.is_none() || self.takes(l)))
    }
    fn takes(&self, l: &PlanLine) -> bool {
        l.problem == Some(PlanProblem::OtherName) && self.theirs.contains(&l.account)
    }
}

#[derive(Debug)]
enum Ask {
    Refresh,
    /// The page was put away: this Mac offers itself no more.
    Away,
    Invite,
    /// The Add a Mac… sheet is up (this Mac offers itself to the others), or not.
    Offer(bool),
    Preview(String),
    /// The invitation, and the accounts to be as the other Mac has them.
    Join(String, Vec<String>),
    Connect(String),
    Pairing(String),
    Answer(String, bool),
    /// A connection asked for from here, called off.
    Off(String),
    /// A Mac, and the others the person was shown as it was confirmed.
    Remove(String, Vec<String>),
    Reach(Reach),
    Name(String),
}

enum Told {
    /// The Macs; or why this one has none (the service's word).
    View(Result<MeshView, String>),
    Offers(Offers),
    Invited(Result<inbox_api::mesh::Invited, String>),
    Preview(Result<JoinPreview, String>),
    Joined(Result<MeshView, String>),
    Pairing(Result<Pairing, String>),
    Removed(String, Result<(), String>),
    Reach(Result<Reached, String>),
    Named(Result<String, String>),
    /// A refusal the page says as it is.
    Refused(String),
    /// What removing each other Mac takes, from this Mac's own list.
    Leaving(BTreeMap<String, Leaving>),
}

type Worker = (Box<dyn Fn(Ask) -> bool>, mpsc::Receiver<Told>);

/// How an account's mail comes to this Mac, beside its state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Through {
    /// Through another Mac, which is there.
    Mac(String),
    /// The Mac it comes through is away: the mail here is as of then.
    AsOf(i64, String),
}

#[derive(Default)]
pub struct Servers {
    /// The service's answers come from a Mac that can have others.
    pub view: Option<MeshView>,
    /// The page asked for it, rather than a push: the numbers are this Mac's own.
    pub offers: Offers,
    pub invitation: Option<Invitation>,
    pub making: bool,
    pub copied: bool,
    pub field: TextEdit,
    pub joining: Option<Joining>,
    /// An offer whose Connect was pressed, until its code comes.
    pub connecting: Option<String>,
    /// The connection asked for from here.
    pub asked: Option<Pairing>,
    /// This Mac's person pressed Join beside the code: it joins once the other Mac says yes too.
    pub join_asked: bool,
    /// This Mac was last said to offer itself (the Add a Mac… sheet up).
    offered: bool,
    /// Per other Mac, what removing it takes, as this Mac's own list has it (the view doesn't say).
    pub leaving: BTreeMap<String, Leaving>,
    pub confirm: Option<String>,
    pub removing: Vec<String>,
    pub reach_open: bool,
    /// Where this Mac was just asked to listen, until the list says so.
    pub reach: Option<Reach>,
    /// This Mac's name as it's being typed.
    pub renaming: Option<TextEdit>,
    /// Why this Mac has none of it (the service's word: it was copied, or has to join again).
    pub off: Option<String>,
    pub problem: Option<String>,
    /// This app's own entry among the devices.
    pub device: Option<String>,
    pub declined: BTreeSet<String>,
    /// Opened, and the service not yet told that it's closed.
    open: bool,
    last: Option<Instant>,
    second: u64,
    worker: Option<Worker>,
    /// A headless capture's: nothing is asked.
    sample: bool,
}

impl Servers {
    fn ask(&mut self, ask: Ask, profile: &std::path::Path, wake: &Arc<dyn Fn() + Send + Sync>) {
        if self.sample || cfg!(target_arch = "wasm32") {
            return;
        }
        if self.worker.is_none() {
            self.worker = worker(profile, wake.clone());
        }
        if !self.worker.as_ref().is_some_and(|(send, _)| send(ask)) {
            self.problem = Some(w::SERVICE_ASK_FAILED.to_owned());
        }
    }

    /// The page is open.
    pub fn opened(&mut self, profile: &std::path::Path, wake: &Arc<dyn Fn() + Send + Sync>) {
        self.open = true;
        self.last = Some(Instant::now());
        self.ask(Ask::Refresh, profile, wake);
    }

    /// The page was put away: no invitation is shown again, and this Mac offers itself no more.
    pub fn leave(&mut self, profile: &std::path::Path, wake: &Arc<dyn Fn() + Send + Sync>) {
        if !std::mem::take(&mut self.open) {
            return;
        }
        if let Some(p) = self.asked.take().filter(|p| p.state == PairingState::Waiting) {
            self.ask(Ask::Off(p.id), profile, wake);
        }
        self.ask(Ask::Away, profile, wake);
        let Servers { view, device, declined, worker, sample, .. } = std::mem::take(self);
        *self = Servers { view, device, declined, worker, sample, ..Servers::default() };
    }

    /// Escape, or the back control: the question, then joining. Whether there was one.
    pub fn back(&mut self) -> bool {
        self.problem = None;
        if self.renaming.take().is_some() {
            return true;
        }
        if self.confirm.take().is_some() {
            return true;
        }
        self.joining.take().is_some()
    }

    /// With other Macs, the one a device was connected by (this one's name for its own).
    pub fn connected_by(&self, device: &str) -> Option<String> {
        let v = self.view.as_ref().filter(|v| v.servers.iter().filter(|s| s.state != ServerState::Removed).count() > 1)?;
        let by = v.devices.iter().find(|d| d.id == device).map_or(v.this.as_str(), |d| d.added_by.as_str());
        self.name(by).map(str::to_owned)
    }

    /// The name of a Mac.
    pub fn name(&self, id: &str) -> Option<&str> {
        self.view.as_ref()?.servers.iter().find(|s| s.id == id).map(|s| s.name.as_str())
    }

    /// A press on the page. What to copy, if it copies.
    pub fn act(&mut self, act: Act, profile: &std::path::Path, wake: &Arc<dyn Fn() + Send + Sync>) -> Option<String> {
        self.problem = None;
        self.copied = false;
        match act {
            Act::Invite => {
                self.making = true;
                self.ask(Ask::Invite, profile, wake);
            }
            Act::CopyInvite => {
                let text = self.invitation.as_ref()?.text.clone();
                self.copied = true;
                return Some(text);
            }
            Act::Join => {
                self.field = TextEdit::new("");
                self.field.focused = true;
                self.joining = Some(Joining::default());
            }
            Act::Continue => {
                let text = self.field.text.trim().to_owned();
                let j = self.joining.get_or_insert_default();
                if j.busy {
                    return None;
                }
                j.problem = None;
                if !invitation(&text) {
                    j.problem = Some(w::NOT_AN_INVITATION.to_owned());
                    return None;
                }
                j.busy = true;
                j.invite.clone_from(&text);
                self.ask(Ask::Preview(text), profile, wake);
            }
            Act::UseTheirs(account) => {
                if let Some(j) = &mut self.joining
                    && !j.theirs.remove(&account)
                {
                    j.theirs.insert(account);
                }
            }
            Act::Confirm => self.join(profile, wake),
            Act::Cancel => {
                self.back();
            }
            Act::Connect(offer) => {
                self.connecting = Some(offer.clone());
                self.ask(Ask::Connect(offer), profile, wake);
            }
            // This Mac's person's yes, as the other's is said there: the invitation comes once
            // both have.
            Act::JoinAsked => {
                self.join_asked = true;
                if let Some(p) = self.asked.clone() {
                    self.ask(Ask::Answer(p.id.clone(), true), profile, wake);
                    if p.state == PairingState::Confirmed && p.invite.is_some() {
                        self.paired(p, profile, wake);
                    }
                }
            }
            Act::Answer(id, yes) => {
                if self.asked.as_ref().is_some_and(|p| p.id == id) {
                    self.asked = None;
                    self.join_asked = false;
                    // A no, which ends it on both Macs.
                    self.ask(Ask::Answer(id, false), profile, wake);
                } else {
                    self.offers.pairings.retain(|p| p.id != id);
                    self.ask(Ask::Answer(id, yes), profile, wake);
                }
            }
            Act::AskRemove(id) => self.confirm = Some(id),
            Act::Remove(id) => {
                self.confirm = None;
                self.removing.push(id.clone());
                // Kept: every current Mac outside the strict cascade of this Mac's own list (the
                // service keeps the remover itself). Never every Mac shown: one a stolen Mac added,
                // or a loop of them vouching for each other, would stay behind it. With no list to
                // read, nothing is kept: the strictest removal.
                let keep = match self.leaving.get(&id) {
                    Some(l) => self.view.iter().flat_map(|v| v.servers.iter().filter(|s| s.state != ServerState::Removed && !l.cascade.contains(&s.id)).map(|s| s.id.clone())).collect(),
                    None => Vec::new(),
                };
                self.ask(Ask::Remove(id, keep), profile, wake);
            }
            Act::Rename => {
                let name = self.view.as_ref().and_then(|v| v.servers.iter().find(|s| s.id == v.this)).map(|s| s.name.clone()).unwrap_or_default();
                let mut edit = TextEdit::new(&name);
                edit.set_selection(0, name.len());
                edit.focused = true;
                self.renaming = Some(edit);
            }
            Act::Named => {
                let name = self.renaming.take().map(|e| e.text.trim().to_owned()).unwrap_or_default();
                let same = self.view.as_ref().and_then(|v| v.servers.iter().find(|s| s.id == v.this)).is_some_and(|s| s.name == name);
                if !name.is_empty() && !same {
                    if let Some(me) = self.view.as_mut().and_then(|v| { let this = v.this.clone(); v.servers.iter_mut().find(|s| s.id == this) }) {
                        me.name.clone_from(&name);
                    }
                    self.ask(Ask::Name(name), profile, wake);
                }
            }
            Act::ReachOpen => self.reach_open = !self.reach_open,
            Act::Reach(reach) => {
                self.reach = Some(reach);
                self.ask(Ask::Reach(reach), profile, wake);
            }
            Act::NotNow(account) => {
                self.declined.insert(account);
            }
            // The app's own (a sign-in is the accounts').
            Act::SignIn(_) => {}
        }
        None
    }

    fn join(&mut self, profile: &std::path::Path, wake: &Arc<dyn Fn() + Send + Sync>) {
        let Some(j) = self.joining.as_mut().filter(|j| !j.busy && j.can()) else { return };
        j.busy = true;
        j.problem = None;
        let (invite, theirs) = (j.invite.clone(), j.theirs.iter().cloned().collect());
        self.ask(Ask::Join(invite, theirs), profile, wake);
    }

    /// An invitation opened as a link, or come of a code both people confirmed: what joining would
    /// do.
    pub fn invited(&mut self, text: &str) {
        self.field = TextEdit::new(text);
        self.field.focused = true;
        self.joining = Some(Joining::default());
    }

    /// Between frames, while the page is open (or its last answers are on their way). Whether
    /// anything changed, and the view this Mac's own service gave.
    pub fn tick(&mut self, page: bool, profile: &std::path::Path, wake: &Arc<dyn Fn() + Send + Sync>) -> (bool, Option<MeshView>) {
        let mut changed = false;
        let mut view = None;
        while let Some(told) = self.worker.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) {
            changed = true;
            match told {
                Told::View(Ok(v)) => {
                    self.off = None;
                    // The invitation connected one: it's spent, and the Mac is in the list.
                    if self.invitation.as_ref().is_some_and(|i| v.servers.iter().any(|s| !i.before.contains(&s.id))) {
                        self.invitation = None;
                    }
                    self.removing.retain(|id| v.servers.iter().any(|s| s.id == *id && s.state != ServerState::Removed));
                    self.view = Some(v.clone());
                    view = Some(v);
                }
                // This Mac's copy or key isn't one to be with others: said once, in the Macs' place.
                Told::View(Err(word)) => self.off = Some(word),
                Told::Refused(why) => self.problem = Some(why),
                Told::Leaving(l) => self.leaving = l,
                Told::Named(r) => {
                    if let Err(e) = r {
                        self.problem = Some(e);
                    }
                }
                Told::Offers(o) if self.open => self.offers = o,
                Told::Offers(_) => {}
                Told::Invited(r) => {
                    self.making = false;
                    match r {
                        Ok(i) if self.open => {
                            self.offered = true;
                            self.ask(Ask::Offer(true), profile, wake);
                            let before = self.view.iter().flat_map(|v| v.servers.iter().map(|s| s.id.clone())).collect();
                            self.invitation = Some(Invitation { text: i.invite, until: Instant::now() + Duration::from_secs(i.expires_in), before });
                        }
                        Ok(_) => {}
                        Err(e) => self.problem = Some(e),
                    }
                }
                Told::Preview(r) => {
                    let mut go = false;
                    if let Some(j) = &mut self.joining {
                        j.busy = false;
                        match r {
                            Ok(p) => {
                                // Nothing is emptied and nothing is in the way: what both people
                                // agreed to by the code is all there is to ask.
                                go = j.agreed && p.plan.iter().all(|l| l.problem.is_none() && l.action != PlanAction::Same);
                                j.preview = Some(p);
                            }
                            Err(e) => j.problem = Some(e),
                        }
                    }
                    if go {
                        self.join(profile, wake);
                    }
                }
                Told::Joined(r) => match r {
                    Ok(v) => {
                        if std::env::var_os("INBOX_METRICS").is_some() {
                            eprintln!("inbox: joined at {} ms", inbox_core::time::now_ms());
                        }
                        self.joining = None;
                        self.view = Some(v.clone());
                        view = Some(v);
                    }
                    Err(e) => {
                        if let Some(j) = &mut self.joining {
                            j.busy = false;
                            j.problem = Some(e);
                        }
                    }
                },
                Told::Pairing(Ok(p)) => {
                    self.connecting = None;
                    self.paired(p, profile, wake);
                }
                Told::Pairing(Err(e)) => {
                    self.connecting = None;
                    self.asked = None;
                    self.join_asked = false;
                    self.problem = Some(e);
                }
                Told::Removed(id, r) => {
                    if let Err(e) = r {
                        self.removing.retain(|x| *x != id);
                        self.problem = Some(e);
                    }
                }
                Told::Reach(r) => match r {
                    Ok(r) => self.reach = Some(Reach { tailnet: r.tailnet, lan: r.lan }),
                    Err(e) => {
                        self.reach = None;
                        self.problem = Some(e);
                    }
                },
            }
        }
        if page && !self.open {
            self.opened(profile, wake);
        }
        if page {
            let left = self.invitation.as_ref().map_or(0, Invitation::left);
            if left != self.second {
                self.second = left;
                changed = true;
            }
            let going = self.asked.is_some() || !self.offers.pairings.is_empty();
            if self.last.is_none_or(|t| t.elapsed() >= if going { SOON } else { AGAIN }) {
                self.last = Some(Instant::now());
                if let Some(id) = self.asked.as_ref().map(|p| p.id.clone()) {
                    self.ask(Ask::Pairing(id), profile, wake);
                }
                self.ask(Ask::Refresh, profile, wake);
                // This Mac offers itself while its invitation is up (and says so again before the
                // offer runs out), and stops once it isn't.
                let want = self.invitation.as_ref().is_some_and(|i| i.left() > 0);
                if want || self.offered {
                    self.offered = want;
                    self.ask(Ask::Offer(want), profile, wake);
                }
            }
        }
        (changed, view)
    }

    /// The connection asked for from here, as it now stands.
    fn paired(&mut self, p: Pairing, profile: &std::path::Path, wake: &Arc<dyn Fn() + Send + Sync>) {
        if !self.open {
            return;
        }
        match p.state {
            PairingState::Waiting => self.asked = Some(p),
            // The other Mac's yes alone never joins: its person compares the code here too, and the
            // invitation comes once both have said yes.
            PairingState::Confirmed if !self.join_asked || !p.invite.as_deref().is_some_and(invitation) => self.asked = Some(p),
            PairingState::Confirmed => {
                self.asked = None;
                self.join_asked = false;
                let Some(invite) = p.invite.filter(|i| invitation(i)) else { return };
                self.joining = Some(Joining { invite: invite.clone(), busy: true, agreed: true, ..Joining::default() });
                self.ask(Ask::Preview(invite), profile, wake);
            }
            PairingState::Refused => {
                self.asked = None;
                self.join_asked = false;
                self.problem = Some(w::fill(w::PAIRING_REFUSED, &[("mac", &p.name)]));
            }
            PairingState::Expired => {
                self.asked = None;
                self.join_asked = false;
                self.problem = Some(w::fill(w::PAIRING_EXPIRED, &[("mac", &p.name)]));
            }
        }
    }

    /// What the page shows of this Mac and the others; none while it's the only one.
    pub fn rows(&self, account: &dyn Fn(&str) -> String, clock: &LocalClock) -> Vec<Row> {
        self.view.as_ref().map_or_else(Vec::new, |v| rows(v, account, clock))
    }

    /// Where this Mac listens for the others.
    pub fn reaches(&self) -> Reach {
        self.reach.unwrap_or(Reach { tailnet: true, lan: false })
    }

    /// For a capture.
    pub fn sample(view: MeshView) -> Servers {
        Servers { view: Some(view), open: true, sample: true, ..Servers::default() }
    }
    pub fn sample_invitation(&mut self, text: &str) {
        self.invitation = Some(Invitation { text: text.to_owned(), until: Instant::now() + Duration::from_secs(272), before: Vec::new() });
    }
}

/// One Mac's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub this: bool,
    /// Its lines, and whether each is the person's to act on.
    pub lines: Vec<(String, bool)>,
    /// An account only it is signed in for, while it's away.
    pub sign_in: Option<String>,
    pub removable: bool,
}

/// A signed-in Mac that would fetch an account before another: a desktop, then the lower id.
fn ranks(v: &MeshView, id: &str) -> (bool, String) {
    (v.servers.iter().find(|s| s.id == id).is_none_or(|s| s.kind != ServerKind::Desktop), id.to_owned())
}

/// This Mac's row, then the others'. Empty while there's only this one.
pub fn rows(v: &MeshView, account: &dyn Fn(&str) -> String, clock: &LocalClock) -> Vec<Row> {
    let others: Vec<&ServerView> = v.servers.iter().filter(|s| s.id != v.this && s.state != ServerState::Removed).collect();
    let own = v.servers.iter().find(|s| s.id == v.this);
    let removed = own.is_some_and(|s| s.state == ServerState::Removed);
    if others.is_empty() && !removed {
        return Vec::new();
    }
    let name = |id: &str| v.servers.iter().find(|s| s.id == id).map_or_else(String::new, |s| s.name.clone());
    let state = |id: &str| v.servers.iter().find(|s| s.id == id).map(|s| s.state);
    let away = |id: &str| state(id) == Some(ServerState::Unreachable);
    let names = |ids: &[&str]| w::list_and(&ids.iter().map(|a| account(a)).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
    let mut out = Vec::new();
    if let Some(me) = own {
        let mut lines = Vec::new();
        let mine = |a: &inbox_api::mesh::AccountView| a.servers.iter().find(|s| s.server == v.this).cloned();
        if removed {
            let gone: Vec<&str> = v.accounts.iter().filter(|a| !mine(a).is_some_and(|s| s.signed_in)).map(|a| a.id.as_str()).collect();
            let by = v.removed_by.as_deref();
            lines.push((w::removed_this_mac(by, &names(&gone), gone.is_empty()), true));
        } else {
            for a in &v.accounts {
                if let (Some(c), Some(from)) = (mine(a).and_then(|s| s.copying), a.lead.as_deref()) {
                    lines.push((w::copying(&account(&a.id), &name(from), c.done, c.of), false));
                }
            }
            let mut said = Vec::new();
            for s in &others {
                let gets: Vec<&str> = v.accounts.iter().filter(|a| a.lead.as_deref() == Some(s.id.as_str()) && s.state == ServerState::Connected && mine(a).is_some_and(|m| m.role == Role::Follow && m.copying.is_none())).map(|a| a.id.as_str()).collect();
                if !gets.is_empty() {
                    said.push(w::fill("Gets {accounts} through {mac}.", &[("accounts", &names(&gets)), ("mac", &s.name)]));
                }
            }
            let leads: Vec<&inbox_api::mesh::AccountView> = v.accounts.iter().filter(|a| a.lead.as_deref() == Some(v.this.as_str())).collect();
            // Another Mac's, while that one is away.
            let usual = |a: &inbox_api::mesh::AccountView| a.servers.iter().filter(|s| s.signed_in).map(|s| s.server.as_str()).min_by_key(|id| ranks(v, id)).filter(|id| *id != v.this && away(id)).map(str::to_owned);
            for s in &others {
                let over: Vec<&str> = leads.iter().filter(|a| usual(a).as_deref() == Some(s.id.as_str())).map(|a| a.id.as_str()).collect();
                if !over.is_empty() {
                    said.push(w::fill("Fetches {accounts} while {mac} is away.", &[("accounts", &names(&over)), ("mac", &s.name)]));
                }
            }
            let always: Vec<&str> = leads.iter().filter(|a| usual(a).is_none()).map(|a| a.id.as_str()).collect();
            if !always.is_empty() {
                said.push(w::fill("Fetches {accounts}.", &[("accounts", &names(&always))]));
            }
            if !said.is_empty() {
                lines.push((said.join(" "), false));
            }
        }
        out.push(Row { id: me.id.clone(), name: w::fill("This Mac · {mac}", &[("mac", &me.name)]), this: true, lines, sign_in: None, removable: false });
    }
    if removed {
        return out;
    }
    for s in others {
        let mut lines = Vec::new();
        let mut sign_in = None;
        if s.protocol > inbox_api::wire::PROTOCOL {
            lines.push((w::NEEDS_UPDATE.to_owned(), true));
        } else if s.state == ServerState::Unreachable {
            let behind = v.accounts.iter().filter_map(|a| a.servers.iter().find(|x| x.server == s.id && x.role == Role::Follow)).map(|x| x.behind_ms).max().unwrap_or(0);
            let alone: Vec<&str> = v.accounts.iter().filter(|a| a.servers.iter().any(|x| x.server == s.id && x.signed_in) && !a.servers.iter().any(|x| x.server != s.id && x.signed_in)).map(|a| a.id.as_str()).collect();
            if behind >= DAYS_MS && alone.is_empty() {
                lines.push((w::plural(usize::try_from(behind / DAYS_MS).unwrap_or(1), "{n} day behind. It catches up when it's on.", "{n} days behind. It catches up when it's on."), false));
            } else {
                lines.push((s.seen_ms.map_or_else(|| "Not reachable.".to_owned(), |ms| w::fill("Not reachable since {when}.", &[("when", &clock.list_date(ms))])), false));
            }
            if !alone.is_empty() {
                let words = w::fill(if alone.len() == 1 { "{accounts} is waiting for it. Sign in on this Mac to fetch it here." } else { "{accounts} are waiting for it. Sign in on this Mac to fetch them here." }, &[("accounts", &names(&alone))]);
                lines.push((words, true));
                sign_in = alone.first().map(|a| (*a).to_owned());
            }
        } else {
            let leads: Vec<&str> = v.accounts.iter().filter(|a| a.lead.as_deref() == Some(s.id.as_str())).map(|a| a.id.as_str()).collect();
            lines.push((if leads.is_empty() { "Connected.".to_owned() } else { w::fill("Connected. Fetches {accounts}.", &[("accounts", &names(&leads))]) }, false));
        }
        out.push(Row { id: s.id.clone(), name: s.name.clone(), this: false, lines, sign_in, removable: true });
    }
    out
}

/// What removing a Mac takes, by this Mac's own list (inbox_mesh::List::cascade).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Leaving {
    /// The strict cascade: the Mac and every Mac that leaves with it were it removed keeping
    /// nothing. Keep is every current Mac not in it.
    pub cascade: Vec<String>,
    /// Those that actually go with it: the cascade less the Mac itself, this Mac (the remover is
    /// always kept) and what this Mac vouches for in turn.
    pub with: Vec<String>,
}

/// What removing `id` takes, from the list: none when it isn't a current Mac.
#[cfg(not(target_arch = "wasm32"))]
fn leaving(list: &inbox_mesh::List, this: &str, id: &str) -> Option<Leaving> {
    let cascade = list.cascade(id);
    if cascade.is_empty() {
        return None;
    }
    // What stays: every Mac outside the cascade, this Mac, and any in it one of those vouches for,
    // to a fixed point (as the service's own rules keep them).
    let mut stays: BTreeSet<String> = list.servers().iter().map(|s| s.id.0.clone()).filter(|s| !cascade.contains(s)).collect();
    stays.insert(this.to_owned());
    loop {
        let more: Vec<String> = cascade.iter().filter(|c| *c != id && !stays.contains(*c) && list.vouchers(c).iter().any(|v| stays.contains(v))).cloned().collect();
        if more.is_empty() {
            break;
        }
        stays.extend(more);
    }
    let with = cascade.iter().filter(|c| *c != id && !stays.contains(*c)).cloned().collect();
    Some(Leaving { cascade, with })
}

/// What removing a Mac says before it's done: what stops, the Macs that go with it, the devices it
/// connected, and what would no longer be fetched.
pub fn removing(v: &MeshView, leaving: &BTreeMap<String, Leaving>, id: &str, account: &dyn Fn(&str) -> String) -> Vec<String> {
    let Some(s) = v.servers.iter().find(|s| s.id == id) else { return Vec::new() };
    let devices: Vec<&str> = v.devices.iter().filter(|d| d.added_by == id && d.removed_ms.is_none()).map(|d| d.name.as_str()).collect();
    let alone: Vec<String> = v.accounts.iter().filter(|a| a.servers.iter().any(|x| x.server == id && x.signed_in) && !a.servers.iter().any(|x| x.server != id && x.signed_in)).map(|a| account(&a.id)).collect();
    let mut first = w::fill("{mac} stops syncing with this Mac. The mail on it stays there.", &[("mac", &s.name)]);
    let with: Vec<&str> = leaving.get(id).map(|l| v.servers.iter().filter(|s| l.with.contains(&s.id)).map(|s| s.name.as_str()).collect()).unwrap_or_default();
    if !with.is_empty() {
        first.push(' ');
        first.push_str(&w::fill("{macs} stop syncing with this Mac too.", &[("macs", &w::list_and(&with))]));
    }
    if !devices.is_empty() {
        first.push(' ');
        first.push_str(&w::fill(if devices.len() == 1 { "The {devices} it connected is signed out." } else { "The {devices} it connected are signed out." }, &[("devices", &w::list_and(&devices))]));
    }
    let mut out = vec![first];
    if !alone.is_empty() {
        let names = w::list_and(&alone.iter().map(String::as_str).collect::<Vec<_>>());
        out.push(w::fill(if alone.len() == 1 { "{accounts} is fetched by {mac}. Sign in here to keep getting it." } else { "{accounts} are fetched by {mac}. Sign in here to keep getting them." }, &[("accounts", &names), ("mac", &s.name)]));
    }
    out
}

/// What joining does to one account, and whether it's in the way.
pub fn plan_line(l: &PlanLine, mac: &str, account: &dyn Fn(&str) -> String, theirs: bool) -> (String, bool) {
    let name = account(&l.account);
    // An account only the other Mac has is called by its name there.
    let name = if l.action == PlanAction::CopyHere { l.there.clone().unwrap_or(name) } else { name };
    let there = l.there.clone().unwrap_or_default();
    let values = [("account", name.as_str()), ("mac", mac), ("address", l.address.as_str()), ("there", there.as_str())];
    match (l.problem, l.action) {
        (Some(PlanProblem::OtherName), _) if theirs => (w::fill("{account} is removed here. This Mac gets {mac}'s copy of {address}.", &values), false),
        (Some(PlanProblem::OtherName), _) if !there.is_empty() => (w::fill("{address} is {account} here and {there} on {mac}.", &values), true),
        (Some(PlanProblem::OtherName), _) => (w::fill("{address} is {account} here and has another name on {mac}.", &values), true),
        (Some(PlanProblem::NameTaken), _) => (w::fill("Both Macs call an account {account}. Remove it from one Mac first.", &values), true),
        (Some(PlanProblem::UnsentWork), _) => (w::fill("{account} has drafts, unsent mail or changes on this Mac. Send or discard them first.", &values), true),
        (Some(PlanProblem::FilingSent), _) => (w::fill("An email you sent from {account} is still being put into Sent. Try again in a few minutes.", &values), true),
        (None, PlanAction::CopyHere) => (w::fill("{account} · on {mac}. This Mac gets a copy.", &values), false),
        (None, PlanAction::CopyThere) => (w::fill("{account} · on this Mac. {mac} gets a copy.", &values), false),
        (None, PlanAction::Same) => (w::fill("{account} · on both. This Mac will use {mac}'s copy. Drafts and unsent mail here stay.", &values), false),
    }
}

/// Per account, how its mail comes to this Mac (none for one it fetches itself), by the view told at
/// `told_ms`.
pub fn through(v: &MeshView, own: &str, told_ms: i64, now_ms: i64) -> HashMap<String, Through> {
    let mut out = HashMap::new();
    if v.servers.iter().filter(|s| s.state != ServerState::Removed).count() < 2 {
        return out;
    }
    let server = |id: &str| v.servers.iter().find(|s| s.id == id);
    for a in &v.accounts {
        let Some(lead) = a.lead.as_deref().and_then(server) else { continue };
        // The one answering isn't waiting for itself; another that's away is named once the mail is
        // a minute old.
        if lead.state == ServerState::Unreachable && lead.id != v.this {
            let behind = a.servers.iter().find(|s| s.server == v.this).map_or(0, |s| s.behind_ms);
            let as_of = told_ms - behind;
            if now_ms - as_of > AS_OF_MS {
                out.insert(a.id.clone(), Through::AsOf(as_of, lead.name.clone()));
                continue;
            }
        }
        if lead.id != own {
            out.insert(a.id.clone(), Through::Mac(lead.name.clone()));
        }
    }
    out
}

/// Accounts this Mac has a copy of and no sign-in for, and the Mac each comes through: "Sign in on
/// this Mac too" is offered once.
pub fn sign_in_too(v: &MeshView, own: &str, declined: &BTreeSet<String>) -> HashMap<String, String> {
    v.accounts
        .iter()
        .filter(|a| !declined.contains(&a.id))
        .filter(|a| a.servers.iter().any(|s| s.server == own && s.role == Role::Follow && !s.signed_in))
        .filter_map(|a| {
            let lead = a.lead.as_deref().filter(|l| *l != own)?;
            Some((a.id.clone(), v.servers.iter().find(|s| s.id == lead)?.name.clone()))
        })
        .collect()
}

/// Per current Mac but this one, what removing it takes, from this Mac's own list (the profile's
/// mesh.json, its signatures checked by inbox-mesh). Empty when there is none to read.
#[cfg(not(target_arch = "wasm32"))]
fn leavings(profile: &std::path::Path, this: &str) -> BTreeMap<String, Leaving> {
    // As the service keeps it: {"version":1,"list":"<base64url of the list's own bytes>",…}.
    let bytes = std::fs::read(profile.join("mesh.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).and_then(|v| v["list"].as_str().and_then(links::base64));
    let Some(list) = bytes.and_then(|b| inbox_mesh::List::from_bytes(&b).ok()) else { return BTreeMap::new() };
    list.servers().iter().filter(|s| s.id.0 != this).filter_map(|s| Some((s.id.0.clone(), leaving(&list, this, &s.id.0)?))).collect()
}

/// Whether a text is an invitation to look at.
fn invitation(text: &str) -> bool {
    text.len() <= 4096 && text.strip_prefix(INVITE).is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_graphic()))
}
pub const INVITE: &str = "inbox://join/";

/// A code as it's read aloud: "482 913".
pub fn spaced(code: &str) -> String {
    let n = code.chars().count();
    code.chars().enumerate().flat_map(|(i, c)| (i > 0 && n == 6 && i == 3).then_some(' ').into_iter().chain([c])).collect()
}

#[cfg(target_arch = "wasm32")]
fn worker(_: &std::path::Path, _: Arc<dyn Fn() + Send + Sync>) -> Option<Worker> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn worker(profile: &std::path::Path, wake: Arc<dyn Fn() + Send + Sync>) -> Option<Worker> {
    use inbox_api::mesh::{JoinRequest, OfferingRequest, PairingAnswer};
    use inbox_server::local::{CallError, call};
    use serde_json::{Value, json};
    // What the service refused, in the page's words; anything else as the service says it.
    fn as_<T: serde::de::DeserializeOwned>(r: Result<Value, CallError>) -> Result<T, String> {
        r.map_err(|e| match e {
            CallError::Refused(word) => w::refused(&word),
            e => e.to_string(),
        })
        .and_then(|v| serde_json::from_value(v).map_err(|_| w::SERVICE_UNREAD.to_owned()))
    }
    use as_ as invite;
    // Why this Mac has no Macs: the word itself, for the page to say once.
    fn view_of(r: Result<Value, CallError>) -> Told {
        match r {
            Err(CallError::Refused(word)) => Told::View(Err(word)),
            r => Told::View(as_(r).map_err(|_| String::new())),
        }
    }
    let (tx, asks) = mpsc::channel::<Ask>();
    let (told, rx) = mpsc::channel::<Told>();
    let profile = profile.to_path_buf();
    let work = move || {
        let call = |method: &str, path: &str, body: Option<Value>| call(&profile, method, path, body.as_ref());
        while let Ok(ask) = asks.recv() {
            let view = || view_of(call("GET", "/api/mesh", None));
            let answers = match ask {
                Ask::Refresh => {
                    let mut a = vec![view()];
                    let _said = call("PUT", "/api/mesh/offering", serde_json::to_value(OfferingRequest { open: true }).ok());
                    a.extend(as_(call("GET", "/api/mesh/offers", None)).ok().map(Told::Offers));
                    a.extend(as_::<Reached>(call("GET", "/api/mesh/reach", None)).ok().map(|r| Told::Reach(Ok(r))));
                    a
                }
                Ask::Offer(open) => {
                    let _said = call("PUT", "/api/mesh/offer", serde_json::to_value(OfferingRequest { open }).ok());
                    vec![]
                }
                Ask::Away => {
                    let _said = call("PUT", "/api/mesh/offer", serde_json::to_value(OfferingRequest { open: false }).ok());
                    let _said = call("PUT", "/api/mesh/offering", serde_json::to_value(OfferingRequest { open: false }).ok());
                    vec![]
                }
                Ask::Invite => vec![Told::Invited(as_(call("POST", "/api/mesh/invite", Some(json!({})))))],
                Ask::Preview(text) => vec![Told::Preview(invite(call("POST", "/api/mesh/join/preview", serde_json::to_value(JoinRequest { invite: text, use_theirs: Vec::new() }).ok())))],
                // The service removes an account to be as the other has it once both have the join.
                Ask::Join(text, use_theirs) => vec![Told::Joined(invite::<MeshView>(call("POST", "/api/mesh/join", serde_json::to_value(JoinRequest { invite: text, use_theirs }).ok())))],
                Ask::Connect(id) => vec![Told::Pairing(as_(call("POST", &format!("/api/mesh/offers/{id}/connect"), Some(json!({})))))],
                Ask::Pairing(id) => vec![Told::Pairing(as_(call("GET", &format!("/api/mesh/pairings/{id}"), None)))],
                Ask::Answer(id, confirm) => {
                    let r = call("POST", &format!("/api/mesh/pairings/{id}"), serde_json::to_value(PairingAnswer { confirm }).ok());
                    r.err().map(|e| Told::Refused(match e {
                        CallError::Refused(word) => w::refused(&word),
                        e => e.to_string(),
                    })).into_iter().chain([view()]).collect()
                }
                Ask::Off(id) => {
                    let _said = call("DELETE", &format!("/api/mesh/pairings/{id}"), None);
                    vec![]
                }
                Ask::Remove(id, keep) => {
                    let r = as_::<Value>(call("DELETE", &format!("/api/mesh/servers/{id}"), serde_json::to_value(inbox_api::mesh::RemoveServer { keep }).ok())).map(|_| ());
                    vec![Told::Removed(id, r), view()]
                }
                Ask::Reach(reach) => vec![Told::Reach(as_(call("PUT", "/api/mesh/reach", serde_json::to_value(reach).ok()))), view()],
                Ask::Name(name) => vec![Told::Named(as_::<inbox_api::mesh::MeshName>(call("PUT", "/api/mesh/name", serde_json::to_value(inbox_api::mesh::MeshName { name }).ok())).map(|n| n.name)), view()],
            };
            // Who added each Mac, beside each view: this Mac's own list has it, the view doesn't.
            let this = answers.iter().find_map(|a| if let Told::View(Ok(v)) = a { Some(v.this.clone()) } else { None });
            let leaving = this.map(|this| Told::Leaving(leavings(&profile, &this)));
            for a in answers.into_iter().chain(leaving) {
                if told.send(a).is_err() {
                    return;
                }
            }
            wake();
        }
    };
    std::thread::Builder::new().name("inbox-servers".into()).spawn(work).ok()?;
    Some((Box::new(move |ask| tx.send(ask).is_ok()), rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsent_work_explains_reason_even_when_account_has_another_name_on_other_mac() {
        let line = PlanLine {
            account: "work".into(),
            address: "work@example.test".into(),
            action: PlanAction::Same,
            problem: Some(PlanProblem::UnsentWork),
            there: Some("Office".into()),
        };
        let (sentence, stops) = plan_line(&line, "Studio", &|_| "Work".into(), false);
        assert!(stops);
        assert_eq!(
            sentence,
            "Work has drafts, unsent mail or changes on this Mac. Send or discard them first."
        );

        let filing = PlanLine { problem: Some(PlanProblem::FilingSent), ..line };
        let (sentence, stops) = plan_line(&filing, "Studio", &|_| "Work".into(), false);
        assert!(stops);
        assert_eq!(
            sentence,
            "An email you sent from Work is still being put into Sent. Try again in a few minutes."
        );
        assert_eq!(
            w::refused(inbox_api::mesh::FILING_SENT),
            "An email you sent is still being put into Sent. Try again in a few minutes."
        );
    }
}
