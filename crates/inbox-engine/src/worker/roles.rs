//! Which server fetches an account and makes its changes: the decision (a pure function), and what
//! this server does of it. With no other server nothing here runs.
use super::*;
use crate::mesh::{Ask, Claim, PeerSeen, Role, ServerKind};
use inbox_store::repl::{Led, Position};
use std::sync::atomic::AtomicU8;

/// Not heard for this long, on both clocks: gone.
pub(super) const SILENT: Duration = Duration::from_secs(90);
/// After a start, a wake or a change of network: how long the others are listened for,
const LISTEN: Duration = Duration::from_secs(15);
/// and how long nothing is taken over.
const SETTLE: Duration = Duration::from_secs(30);
/// A server that has just joined another's list leaves its mail to that one's lead this long, at most.
const JOINING: Duration = Duration::from_secs(120);
/// How much longer each better placed server has, to take over first.
const STEP: Duration = Duration::from_secs(5);
/// The wall clock went on this much further than the other: a sleep.
const SLEPT_MS: i64 = 10_000;
/// Alone for this long: only new mail and what the person asks for.
const RESTS: Duration = Duration::from_secs(300);
/// A leave the computer didn't go through with (the sleep was called off).
const CALLED_OFF: Duration = Duration::from_secs(30);
/// How long a leave waits for the changes and sends under way.
const ENDING: Duration = Duration::from_secs(3);
/// A held sleep goes on this long after it was told, whatever else is under way.
const HOLDING: Duration = Duration::from_millis(2500);
const TICK: Duration = Duration::from_secs(5);
const TICK_SOON: Duration = Duration::from_secs(1);
/// Claims are told when they change, and this often all the same.
const RETELL: Duration = Duration::from_secs(20);
/// A term past this is nobody's (JSON keeps it exactly, and one more always fits).
const TERMS: u64 = 1 << 53;
/// How far a heard term may go past the highest known here for the account, and from nothing known
/// yet (a server new to the account). Further is a forgery: ignored, said, never adopted.
const TERM_STEP: u64 = 1 << 16;
const TERM_FIRST: u64 = 1 << 40;
/// Terms heard from the others raise what is known here at most this often, by TERM_STEP at most.
const RAISE_EVERY: Duration = Duration::from_secs(5);

/// This server, for one account.
pub(super) struct Own<'a> {
    pub(super) server: &'a str,
    /// None: not known, and then nobody's kind counts.
    pub(super) kind: Option<ServerKind>,
    pub(super) signed_in: bool,
    /// The term it leads in now.
    pub(super) leads: Option<u64>,
    /// Who led last, as kept.
    pub(super) led: Option<&'a Led>,
    /// Its copy: whose, and how far.
    pub(super) copy: Option<(&'a str, u64)>,
    /// It has reached the provider since its last start or wake.
    pub(super) reached: bool,
    /// It has applied the feed of the one it follows (or followed last) to its head; or the mail
    /// here is its own (nobody else led it).
    pub(super) fed: bool,
    /// The others know a later term of its own than it does: its profile is an old one.
    pub(super) restored: bool,
    /// This computer has a network.
    pub(super) up: bool,
    /// The others are still listened for.
    pub(super) listening: bool,
    /// Since its start, its last wake or its last change of network.
    pub(super) awake: Duration,
}
/// Another server in the list.
pub(super) struct Other<'a> {
    pub(super) server: &'a str,
    pub(super) kind: ServerKind,
    /// What it last said of itself for the account.
    pub(super) claim: Option<&'a Claim>,
    /// Since it was heard, and since it was heard leading.
    pub(super) silent: Duration,
    pub(super) led: Duration,
}
impl Other<'_> {
    fn ready(&self) -> bool {
        self.claim.is_some_and(|c| c.ready)
    }
    fn leads(&self) -> bool {
        self.silent < SILENT
            && self
                .claim
                .is_some_and(|c| c.role == Role::Lead && !c.release)
    }
    fn left(&self) -> Option<&Claim> {
        self.claim.filter(|c| c.role == Role::Lead && c.release)
    }
    fn term(&self) -> u64 {
        self.claim.map_or(0, |c| c.term)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Lead { term: u64 },
    Follow { lead: String, term: u64 },
    Wait,
}
/// How long someone has been silent: what both clocks can vouch for. A wall clock set back says
/// nothing, and then the other one alone counts.
pub(super) fn silence(wall_ms: i64, mono: Duration) -> Duration {
    if wall_ms + SLEPT_MS < mono.as_millis() as i64 {
        return mono;
    }
    mono.min(Duration::from_millis(wall_ms.max(0) as u64))
}
/// Who leads an account, from what is known here alone. Every server runs it on its own: two may lead
/// for a while (nothing is lost by it), and the one placed lower yields when they hear each other.
/// Placed: the person's choice, then a desktop, then the lowest id; but only one that could lead
/// (signed in, the provider reached since its start or wake, the feed applied to its head) is placed
/// against another that could. A lead that could lead is moved only by the person's choice or by a
/// desktop over a portable, never by the id alone: that would cost a takeover for nothing. The id
/// settles who goes first where nobody leads, and which of two that lead at once yields.
pub(super) fn decide(own: &Own, others: &[Other], preferred: Option<&str>) -> Decision {
    let standing = |server: &str, kind: Option<ServerKind>| {
        (
            preferred != Some(server),
            own.kind.is_some() && kind == Some(ServerKind::Portable),
        )
    };
    let place = |server: &str, kind: Option<ServerKind>| {
        let (chosen, portable) = standing(server, kind);
        (chosen, portable, server.to_owned())
    };
    let mine = place(own.server, own.kind);
    let before_me = |o: &Other| place(o.server, Some(o.kind)) < mine;
    // A lead's feed is its own: it could lead once it is signed in and has reached the provider.
    let could = own.signed_in && own.reached;
    let ready = could && (own.leads.is_some() || own.fed);
    // One that could lead goes before one that couldn't, wherever either is placed.
    let ahead_of_me =
        |o: &Other| (!o.ready(), place(o.server, Some(o.kind))) < (!ready, mine.clone());
    let known = own.led.map_or(0, |l| l.term).max(own.leads.unwrap_or(0));
    // Never in a lower term than is known here: a lead that says one goes past it when it hears this.
    let follow = |o: &Other| Decision::Follow {
        lead: o.server.to_owned(),
        term: o.term().max(known),
    };
    let top = others.iter().map(Other::term).fold(known, u64::max);
    let lead = others
        .iter()
        .filter(|o| o.leads())
        .min_by_key(|o| (!o.ready(), place(o.server, Some(o.kind))));
    if let Some(term) = own.leads {
        return match lead {
            _ if !own.up => Decision::Wait,
            Some(l) if ahead_of_me(l) => follow(l),
            _ if !own.signed_in => Decision::Wait,
            // Its term is past every other's, a silent one's too: who followed that one takes no page of
            // a lower term, nor of the same from another server.
            _ if top > term
                || others.iter().any(|o| {
                    o.claim
                        .is_some_and(|c| c.role == Role::Lead && c.term >= term)
                }) =>
            {
                Decision::Lead { term: top + 1 }
            }
            _ => Decision::Lead { term },
        };
    }
    if !own.up {
        return Decision::Wait;
    }
    if let Some(l) = lead {
        // The person's choice, or a desktop where a portable leads, and in step with it: it takes the
        // account back.
        let level = own.copy.is_some_and(|(of, seq)| {
            of == l.server && l.claim.is_some_and(|c| c.caught_up && seq >= c.seq)
        });
        let outranks = standing(own.server, own.kind) < standing(l.server, Some(l.kind));
        // Or it leads and couldn't: one that could takes it.
        let takes_back =
            ready && (outranks && level || !l.ready()) && !own.listening && own.awake >= SETTLE;
        return if takes_back {
            Decision::Lead { term: top + 1 }
        } else {
            follow(l)
        };
    }
    if own.listening {
        return Decision::Wait;
    }
    let before = own.led.filter(|l| l.server != own.server);
    let as_before = || {
        before.map_or(Decision::Wait, |l| Decision::Follow {
            lead: l.server.clone(),
            term: l.term,
        })
    };
    if !ready {
        return as_before();
    }
    // Those that would take it first, were they to.
    let ahead = others
        .iter()
        .filter(|o| {
            o.silent < SILENT && before_me(o) && o.claim.is_some_and(|c| c.ready && !c.release)
        })
        .count() as u32;
    let patience = STEP * ahead;
    // It left, and all it had is here: at once.
    if let Some((o, c)) = others
        .iter()
        .filter_map(|o| Some((o, o.left()?)))
        .filter(|(_, c)| c.term >= known)
        .max_by_key(|(_, c)| c.term)
    {
        let here = own
            .copy
            .is_some_and(|(of, seq)| of == o.server && c.final_seq.is_some_and(|last| seq >= last));
        let first = if here {
            o.silent >= patience
        } else {
            o.led >= SILENT + patience
        };
        return if first {
            Decision::Lead { term: top + 1 }
        } else {
            follow(o)
        };
    }
    match before {
        Some(l) => {
            // Not in the list: it won't be heard again.
            let silent = others
                .iter()
                .find(|o| o.server == l.server)
                .map_or(Duration::MAX, |o| o.led);
            if silent >= SILENT + patience && own.awake >= SETTLE {
                Decision::Lead { term: top + 1 }
            } else {
                as_before()
            }
        }
        // It led itself, as far as it knows: it goes on, in its own term while that is the newest (a
        // copy under way goes on with it).
        None if own.led.is_some() && !own.restored => Decision::Lead {
            term: if top == known { known.max(1) } else { top + 1 },
        },
        // Nobody led yet, or an old profile led once: whoever is placed first.
        None if !own.restored && ahead == 0 || own.awake >= SILENT + patience => {
            Decision::Lead { term: top + 1 }
        }
        None => Decision::Wait,
    }
}

/// What this server does for an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Wait,
    Lead {
        term: u64,
    },
    Follow {
        lead: String,
        term: u64,
    },
    /// It led, and has stopped for a sleep or a quit.
    Left {
        term: u64,
        last: u64,
    },
}
/// One account among the servers.
pub(super) struct Side {
    pub(super) part: Part,
    /// Leading: the provider was read to its end in this term.
    pub(super) caught_up: bool,
    /// The feed's newest seq here, as last looked at.
    pub(super) head: u64,
    /// Following: the copy, whether all the mail is here (in the copy or from before it), whether the
    /// copy has reached the lead's end, and when it last was there (UTC ms).
    pub(super) copy: Option<Position>,
    pub(super) whole: bool,
    pub(super) level: bool,
    pub(super) level_ms: i64,
    /// The newest seq a lead's pages said it had, in this run.
    pub(super) fed_head: Option<(String, u64)>,
    /// Pages in a row from a lead not yet caught up: asked again after 50 ms, doubling.
    pub(super) unread: u32,
    /// The feed's call under way: its serial, when it began.
    pub(super) poll: Option<(u64, Instant, AbortHandle)>,
    pub(super) next_poll: Instant,
    pub(super) tries: u32,
    /// The hand-over under way, and when the next may begin; jobs handed before may not have arrived.
    pub(super) handing: bool,
    pub(super) rehand: bool,
    pub(super) next_hand: Instant,
    /// Requests that wait for a decision or for a page.
    pub(super) asked: Vec<u64>,
    /// Servers whose account of this name is another mailbox.
    pub(super) apart: BTreeSet<String>,
    /// When each server was last heard leading.
    led_by: BTreeMap<String, (Instant, i64)>,
    told: Option<(Claim, Instant)>,
}
impl Side {
    fn new(part: Part) -> Self {
        let now = Instant::now();
        Self {
            part,
            caught_up: false,
            head: 0,
            copy: None,
            whole: true,
            level: false,
            level_ms: submission::now(),
            fed_head: None,
            unread: 0,
            poll: None,
            next_poll: now,
            tries: 0,
            handing: false,
            rehand: true,
            next_hand: now,
            asked: vec![],
            apart: BTreeSet::new(),
            led_by: BTreeMap::new(),
            told: None,
        }
    }
    fn term(&self) -> Option<u64> {
        match self.part {
            Part::Lead { term } | Part::Left { term, .. } | Part::Follow { term, .. } => Some(term),
            Part::Wait => None,
        }
    }
}
pub(super) struct Mesh {
    /// Another server is in the list.
    pub(super) on: bool,
    ticked: bool,
    pub(super) me: String,
    kind: Option<ServerKind>,
    began: Instant,
    pub(super) began_ms: i64,
    /// What is heard from here on counts: the start, the last wake or change of network.
    since: Instant,
    /// Nothing but the start came before.
    pub(super) starting: bool,
    /// The others aren't known yet at the start of a server that was among them: nothing is fetched
    /// until they are, or LISTEN is up.
    held_start: bool,
    looked: (Instant, i64),
    path: Option<NetworkPath>,
    next: Instant,
    pub(super) sides: BTreeMap<String, Side>,
    leaving: Option<Leaving>,
    /// A sleep is held for the others to be told, since; the service said they are.
    sleep_held: Option<Instant>,
    sleep_told: bool,
    /// The helper tells the system's sleep (it is asked to once there are others).
    power: bool,
    pub(super) marks: bool,
    restored: bool,
    /// None of the others is reachable, since; read by the jobs under way (SHARE_*).
    alone: Option<Instant>,
    pub(super) share: Arc<AtomicU8>,
    pub(super) serial: u64,
    pub(super) held: Vec<follow::Held>,
    pub(super) held_at: u64,
    /// Servers whose jobs are here, by account.
    pub(super) origins: BTreeSet<(String, String)>,
    /// Folders and labels that jobs handed here name and this server hasn't seen, by account: looked
    /// for since.
    pub(super) looked_for: BTreeMap<(String, String), Instant>,
    pub(super) opening: BTreeMap<(Key, String), follow::Opening>,
    /// Bodies the lead couldn't give: read from the provider.
    pub(super) direct: BTreeSet<(Key, String)>,
    pub(super) relays: BTreeMap<i64, relay::Relay>,
    probed: BTreeSet<(String, String)>,
    /// The highest term heard from the others and taken, by account, and when it last rose.
    top: BTreeMap<String, (u64, Option<Instant>)>,
    /// A term ignored, by account and server: when that was last said.
    forged: BTreeMap<(String, String), Instant>,
    /// Accounts whose provider answered since the start or the last wake; of them, those read to
    /// their end while this server fetched them.
    reached: BTreeSet<String>,
    fresh: BTreeSet<String>,
    pub(super) reach: BTreeMap<String, Reach>,
    /// The service is joining this server to another's list (MeshHandle::joining), since: its mail is
    /// that one's to lead.
    joining: Option<Instant>,
    /// Alone: what the view was last made of (each account, when it was tracked, whether it needs
    /// a sign-in; this server's id), and when that was last looked at.
    lone: Option<Lone>,
    lone_looked: Option<Instant>,
}
/// A leave: what is under way ends first, for a while.
struct Leaving {
    since: Instant,
    /// Nothing more is under way: the accounts are let go.
    done: bool,
    answers: Vec<oneshot::Sender<Result<Vec<Claim>>>>,
}
/// What a lone view was made of: each account, when it was tracked, whether it needs a sign-in;
/// this server's id.
type Lone = (Vec<(String, u64, bool)>, String);
/// How much of the provider's quota its background work may take.
pub(super) const SHARE_ALL: u8 = 0;
pub(super) const SHARE_HALF: u8 = 1;
pub(super) const SHARE_NEW_ONLY: u8 = 2;
impl Default for Mesh {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            on: false,
            ticked: false,
            me: String::new(),
            kind: None,
            began: now,
            began_ms: submission::now(),
            since: now,
            starting: true,
            held_start: false,
            looked: (now, submission::now()),
            path: None,
            next: now,
            sides: BTreeMap::new(),
            leaving: None,
            sleep_held: None,
            sleep_told: false,
            power: false,
            marks: false,
            restored: false,
            alone: None,
            share: Arc::new(AtomicU8::new(SHARE_ALL)),
            serial: 0,
            held: vec![],
            held_at: 0,
            origins: BTreeSet::new(),
            looked_for: BTreeMap::new(),
            opening: BTreeMap::new(),
            direct: BTreeSet::new(),
            relays: BTreeMap::new(),
            probed: BTreeSet::new(),
            top: BTreeMap::new(),
            forged: BTreeMap::new(),
            reached: BTreeSet::new(),
            fresh: BTreeSet::new(),
            reach: BTreeMap::new(),
            joining: None,
            lone: None,
            lone_looked: None,
        }
    }
}
impl Mesh {
    /// It has just joined another's list.
    fn newcomer(&self) -> bool {
        self.joining.is_some_and(|t| t.elapsed() < JOINING)
    }
    /// The computer slept, and nothing has looked since.
    fn slept(&self) -> bool {
        submission::now() - self.looked.1 - self.looked.0.elapsed().as_millis() as i64 > SLEPT_MS
    }
    pub(super) fn side(&mut self, a: &str) -> Option<&mut Side> {
        self.sides.get_mut(a)
    }
    /// The server this one follows for an account.
    pub(super) fn lead_of(&self, a: &str) -> Option<&str> {
        match &self.sides.get(a)?.part {
            Part::Follow { lead, .. } => Some(lead),
            _ => None,
        }
    }
    pub(super) fn leads(&self, a: &str) -> bool {
        self.sides
            .get(a)
            .is_some_and(|s| matches!(s.part, Part::Lead { .. }))
    }
}
/// What another server answered, as it comes back to the worker.
pub(super) enum Came {
    Page(follow::Came),
    Hand(handoff::Came),
    Relay(relay::Came),
    /// Who a server says leads an account, and in which term.
    Probe {
        a: String,
        lead: Option<String>,
        term: u64,
    },
    /// Whether the provider answered this server for the account.
    Reached {
        a: String,
        serial: u64,
        result: Result<()>,
    },
}
/// A look at whether the provider answers, for an account this server doesn't fetch now.
#[derive(Default)]
pub(super) struct Reach {
    serial: u64,
    running: bool,
    next: Option<Instant>,
    tries: u32,
}

/// The other servers' turn of the worker's loop: what they ask, or (None) the time for roles_tick.
pub(super) async fn turn(asks: &mut mpsc::Receiver<Ask>, due: Option<Instant>) -> Option<Ask> {
    tokio::select! {
        // Nobody is left to ask: only the time is left.
        Some(ask) = asks.recv() => Some(ask),
        _ = tokio::time::sleep_until(due.unwrap_or_else(Instant::now).into()), if due.is_some() => None,
        else => std::future::pending().await,
    }
}
impl Worker {
    pub(super) fn mesh_turn(&mut self, ask: Option<Ask>) {
        match ask {
            None | Some(Ask::Heard) => self.roles_tick(),
            Some(Ask::Page {
                a,
                after,
                seed,
                wait,
                max_bytes,
                answer,
            }) => self.give_page(&a, after, seed, wait, max_bytes, answer),
            Some(Ask::Body {
                a,
                entry,
                part,
                opened,
                answer,
            }) => self.give_body(&a, &entry, &part, opened, answer),
            Some(Ask::Jobs {
                origin,
                a,
                jobs,
                answer,
            }) => self.take_jobs(&origin, &a, jobs, answer),
            Some(Ask::Send {
                origin,
                send,
                answer,
            }) => self.take_send(&origin, *send, answer),
            Some(Ask::Leave(answer)) => self.leave(Some(answer)),
            Some(Ask::Back) => {
                if self.mesh.leaving.is_some() {
                    self.awoke(true);
                    self.roles_tick();
                }
            }
            Some(Ask::MaySleep) => {
                self.mesh.sleep_told = true;
                self.ack_sleep();
            }
            Some(Ask::Restored) => {
                self.is_restored();
                self.roles_tick();
            }
            Some(Ask::Joining) => self.mesh.joining = Some(Instant::now()),
        }
    }
    pub(super) fn came(&mut self, came: Came) {
        match came {
            Came::Page(c) => self.page_came(c),
            Came::Hand(c) => self.hand_came(c),
            Came::Relay(c) => self.relay_came(c),
            Came::Probe { a, lead, term } => self.said_to_lead(&a, lead.as_deref(), term),
            Came::Reached { a, serial, result } => self.reached_came(&a, serial, result),
        }
        self.roles_tick();
    }
    /// When roles_tick is next due.
    pub(super) fn roles_due(&self) -> Option<Instant> {
        let peers = self.peers.as_ref()?;
        if self.mesh.held_start {
            return Some(self.mesh.next);
        }
        if !self.mesh.on {
            // A first other server is looked at as soon as the loop turns (one that told nothing yet is
            // looked at when it does: MeshHandle::heard).
            let me = peers.me();
            return (!me.is_empty() && peers.roster().iter().any(|p| p.server != me))
                .then(Instant::now);
        }
        // An account added meanwhile.
        if self
            .accounts
            .keys()
            .any(|a| !self.mesh.sides.contains_key(a))
        {
            return Some(Instant::now());
        }
        let held = self.mesh.held.iter().map(|h| h.until).min();
        let opening = self.mesh.opening.values().map(|o| o.until).min();
        let ending = self
            .mesh
            .leaving
            .as_ref()
            .filter(|l| !l.done)
            .map(|l| l.since + ENDING);
        let held = held
            .into_iter()
            .chain(self.mesh.sleep_held.map(|t| t + HOLDING))
            .min();
        let polls = self
            .mesh
            .sides
            .values()
            .filter(|s| matches!(s.part, Part::Follow { .. }) && s.poll.is_none())
            .map(|s| s.next_poll)
            .min();
        [Some(self.mesh.next), held, opening, polls, ending]
            .into_iter()
            .flatten()
            .min()
    }
    /// Whether this server asks the provider for an account's mail and makes its changes: always,
    /// with no other server.
    pub(super) fn fetches(&self, a: &str) -> bool {
        if self.peers.is_none() {
            return true;
        }
        match self.mesh.sides.get(a) {
            Some(s) => {
                matches!(s.part, Part::Lead { .. })
                    && self.mesh.leaving.is_none()
                    && !self.mesh.slept()
            }
            None => !self.mesh.on && !self.mesh.held_start,
        }
    }
    /// Whether the start's listening is still on: what was due before it waits.
    pub(super) fn mesh_starting(&self) -> bool {
        self.peers.is_some()
            && (self.mesh.held_start
                || self.mesh.on && self.mesh.starting && self.mesh.since.elapsed() < LISTEN)
    }
    /// Background work rests: this server has been alone with the account for a while.
    pub(super) fn mesh_rests(&self) -> bool {
        self.peers.is_some()
            && self.mesh.share.load(std::sync::atomic::Ordering::Relaxed) == SHARE_NEW_ONLY
    }
    /// Another server has the account open in its feed now: new mail is looked for as for a window.
    pub(super) fn watched(&self, a: &str) -> bool {
        self.peers.is_some() && self.mesh.held.iter().any(|h| h.a == a)
    }
    /// This server has a sign-in for the account that works, as far as it knows.
    pub(super) fn signed_in(&self, a: &str) -> bool {
        match self.google_config(a) {
            Ok(Some(c)) => !c.needs_auth,
            Ok(None) => self.config(a).is_ok() && !self.store.imap_signin_needed(a).unwrap_or(true),
            Err(_) => false,
        }
    }
    /// This server has a sign-in for the account, working or not.
    pub(super) fn has_sign_in(&self, a: &str) -> bool {
        self.google_config(a).is_ok_and(|c| c.is_some()) || self.config(a).is_ok()
    }
    /// At the start: the accounts here that another server fetches and this one has no sign-in for.
    pub(super) fn track_copied(&mut self) -> Result<()> {
        if self.peers.as_ref().is_none_or(|p| p.me().is_empty()) {
            return Ok(());
        }
        // A profile never opened before has no catalogue yet, and no copy.
        for a in self.store.catalog().map(|c| c.accounts).unwrap_or_default() {
            if a.kind != "synthetic"
                && !self.accounts.contains_key(&a.id)
                && self.store.peer_account_id(&a.id)?.is_some()
            {
                self.track(a.id);
            }
        }
        Ok(())
    }
    /// Which mailbox an account is, for the check of a join.
    pub(super) fn note_mailbox(&mut self, a: &str) {
        let google = |address: &str| {
            // As google::same_google_address tells them apart.
            let v = address.trim().to_ascii_lowercase();
            match v.rsplit_once('@') {
                Some((local, "gmail.com" | "googlemail.com")) => format!(
                    "google:{}@gmail.com",
                    local.split('+').next().unwrap_or(local).replace('.', "")
                ),
                _ => format!("google:{v}"),
            }
        };
        let canonical = match (self.google_config(a), self.config(a)) {
            (Ok(Some(c)), _) => Some(google(&c.email)),
            (_, Ok(c)) => Some(format!(
                "imap:{}:{}:{}",
                c.host.trim_end_matches('.').to_ascii_lowercase(),
                c.port,
                c.user
            )),
            _ => {
                let copied = self
                    .store
                    .catalog()
                    .ok()
                    .and_then(|c| c.accounts.into_iter().find(|i| i.id == a))
                    .filter(|i| i.kind == "google");
                copied
                    .and_then(|_| self.store.own_address(a).ok().flatten())
                    .map(|v| google(&v))
            }
        };
        let mut all = self
            .told
            .mailboxes
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        match canonical {
            Some(m) => all.insert(a.to_owned(), m),
            None => all.remove(a),
        };
    }
    /// Each turn of the loop: a sleep or another network is noticed before anything else runs, and what
    /// changed goes to those who wait for it.
    pub(super) fn mesh_look(&mut self) {
        if !self.mesh.on {
            self.lone_view();
            return;
        }
        self.look();
        self.end_leaving();
        self.ack_sleep();
        self.feed_held();
    }
    /// The system said it is about to sleep (true), or has woken.
    pub(super) fn power_notice(&mut self, sleeping: bool) {
        if !sleeping {
            // Drop any IDLE sockets that survived sleep (half-open after wake) and let
            // unavailable accounts retry right away instead of sitting out an old backoff.
            self.stop_idlers(None);
            if self.auto && self.path != NetworkPath::Offline {
                for w in self.accounts.values_mut() {
                    w.sends.clear();
                    w.changes.clear();
                    // (Not a refused password: a sleep is no reason to try it sooner.)
                    if matches!(&w.state, SyncState::Retry { cause, .. } if cause.unavailable() && cause.code() != signin::UNSURE) {
                        w.attempt = 0;
                        w.due = Instant::now();
                    }
                }
            }
            if self.mesh.leaving.is_some() {
                self.awoke(true);
            }
            // Its claims are told again, whatever they were.
            for s in self.mesh.sides.values_mut() {
                s.told = None;
            }
            self.roles_tick();
            if !self.mesh.on {
                self.freshen("awake");
            }
            return;
        }
        self.stop_idlers(None);
        self.mesh.sleep_held = Some(Instant::now());
        self.mesh.sleep_told = false;
        self.told.sleeps.0.send_modify(|n| *n += 1);
        self.leave(None);
        self.ack_sleep();
    }
    /// The held sleep goes on once the accounts are let go and the others told, or its time is up.
    fn ack_sleep(&mut self) {
        let Some(at) = self.mesh.sleep_held else {
            return;
        };
        let let_go = self.mesh.leaving.as_ref().is_none_or(|l| l.done);
        // Nobody to tell the others: the engine's own leave is all.
        let told = self.mesh.sleep_told || self.told.sleeps.0.receiver_count() == 0;
        if !(let_go && told || !self.mesh.on || at.elapsed() >= HOLDING) {
            return;
        }
        self.mesh.sleep_held = None;
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if let Some(m) = self.monitor.as_mut() {
            m.say("go");
        }
    }
    pub(super) fn mesh_monitor_started(&mut self) {
        self.mesh.power = false;
    }
    /// The helper is asked to tell the system's sleep (for mesh handoff and IDLE/wake recovery).
    pub(super) fn watch_power(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if !self.mesh.power
            && let Some(m) = self.monitor.as_mut()
        {
            self.mesh.power = m.say("power");
        }
    }
    fn look(&mut self) {
        let slept = self.mesh.slept();
        self.mesh.looked = (Instant::now(), submission::now());
        let moved = self
            .mesh
            .path
            .replace(self.real_path)
            .is_some_and(|p| p != self.real_path);
        let called_off = self
            .mesh
            .leaving
            .as_ref()
            .is_some_and(|l| l.since.elapsed() >= CALLED_OFF);
        if slept || moved || called_off {
            self.awoke(slept || called_off);
        }
    }
    /// The network changed (NetworkChanged, the path monitor): before anything is started on it.
    pub(super) fn mesh_network(&mut self) {
        if self.mesh.on {
            self.look();
        }
    }
    /// A wake or another network: nothing new is asked of a provider until the others were listened
    /// for. A copy goes on being followed.
    fn awoke(&mut self, slept: bool) {
        self.mesh.since = Instant::now();
        self.mesh.starting = false;
        for answer in self
            .mesh
            .leaving
            .take()
            .map(|l| l.answers)
            .unwrap_or_default()
        {
            let _unheard = answer.send(Ok(vec![]));
        }
        self.mesh.probed.clear();
        self.mesh.next = Instant::now();
        if slept {
            self.mesh.reached.clear();
            self.mesh.fresh.clear();
            // A look in a round's place that was on its way as the computer fell asleep is asked again,
            // and whoever pressed for it hears that it came to nothing: kept, no other press got through.
            for (a, _) in std::mem::take(&mut self.mesh.reach).into_iter().filter(|(_, r)| r.running) {
                let waits = self.waits_out(&a);
                let Some(w) = self.accounts.get_mut(&a).filter(|w| w.job.is_none()) else { continue };
                if waits {
                    w.due = Instant::now();
                }
                if let Some(id) = w.request.take() {
                    self.reply(id, Err(Fault::Offline));
                }
            }
        }
        for a in self.mesh.sides.keys().cloned().collect::<Vec<_>>() {
            if slept {
                self.give_back(&a);
            }
            let Some(s) = self.mesh.side(&a) else {
                continue;
            };
            s.next_poll = Instant::now();
            s.tries = 0;
            if !matches!(s.part, Part::Follow { .. }) {
                s.part = Part::Wait;
                s.caught_up = false;
                self.stop_fetching(&a);
            }
        }
    }
    /// The others know this profile as a later one than it is: what was due waits for the person, and
    /// nothing is led on the strength of what it remembers.
    fn is_restored(&mut self) {
        if std::mem::replace(&mut self.mesh.restored, true) {
            return;
        }
        crate::log::note(
            "mesh",
            "this profile is older than the others know it: what was due to be sent waits",
        );
        for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
            for o in self.store.outgoing_list(&a).unwrap_or_default() {
                if matches!(o.state.as_str(), "held" | "scheduled")
                    && o.due_ms <= self.mesh.began_ms.max(submission::now())
                {
                    crate::log::ok_or_note(
                        "store: send_state failed",
                        self.store.doubt(o.id, "unconfirmed"),
                    );
                }
            }
            if let Some(s) = self.mesh.side(&a)
                && matches!(s.part, Part::Lead { .. })
            {
                s.part = Part::Wait;
                self.give_back(&a);
                self.stop_fetching(&a);
            }
        }
        crate::log::ok_or_note(
            "change not announced",
            self.changed(vec![], vec![], true, false, false, false),
        );
    }
    /// A server says who leads an account, and in which term.
    pub(super) fn said_to_lead(&mut self, a: &str, lead: Option<&str>, term: u64) {
        let Ok(led) = self.store.led(a) else { return };
        if lead != Some(self.mesh.me.as_str())
            || led.as_ref().is_some_and(|l| l.term >= term)
            || !self.raise(a, "the server asked", term, true)
        {
            return;
        }
        crate::log::ok_or_note(
            "store: set_led failed",
            self.store.set_led(
                a,
                &Led {
                    term,
                    server: self.mesh.me.clone(),
                },
            ),
        );
        self.is_restored();
    }
    /// The highest term known here for an account: kept, its own, or heard and taken.
    fn term_cap(&self, a: &str) -> u64 {
        let led = self.store.led(a).ok().flatten().map_or(0, |l| l.term);
        let own = self.mesh.sides.get(a).and_then(Side::term).unwrap_or(0);
        let top = self.mesh.top.get(a).map_or(0, |t| t.0);
        led.max(own).max(top)
    }
    /// Takes a later term heard for an account (true), if it is within reach of what is known here
    /// and none rose in RAISE_EVERY; one too far is ignored, and said at most once a minute. Never
    /// past TERMS.
    fn raise(&mut self, a: &str, server: &str, term: u64, signed_in: bool) -> bool {
        let cap = self.term_cap(a);
        if term <= cap {
            return true;
        }
        let reach = if cap == 0 {
            TERM_FIRST
        } else {
            cap.saturating_add(TERM_STEP)
        };
        if term > reach.min(TERMS) {
            let k = (a.to_owned(), server.to_owned());
            if self
                .mesh
                .forged
                .get(&k)
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(60))
            {
                crate::log::note(
                    "mesh",
                    format!(
                        "{a}: {server} said term {term}, past {cap} by more than it may: ignored"
                    ),
                );
                self.mesh.forged.insert(k, Instant::now());
            }
            return false;
        }
        // Only one that could fetch the account raises it.
        if !signed_in {
            return false;
        }
        let top = self.mesh.top.entry(a.to_owned()).or_insert((0, None));
        if top.1.is_some_and(|t| t.elapsed() < RAISE_EVERY) {
            return false;
        }
        *top = (term, Some(Instant::now()));
        true
    }
    /// The others' claims for an account whose terms are past what is known here: the highest that
    /// may be taken is (raise), from a current member signed in for it. The rest aren't heard.
    fn admit_terms(
        &mut self,
        a: &str,
        roster: &[PeerSeen],
        claims: &BTreeMap<(String, String), (Claim, Instant)>,
    ) {
        let cap = self.term_cap(a);
        let mut later: Vec<(String, u64, bool)> = roster
            .iter()
            .filter_map(|p| {
                let c = claims
                    .get(&(a.to_owned(), p.server.clone()))
                    .map(|t| &t.0)
                    .or_else(|| p.claims.iter().find(|c| c.account == a))
                    .filter(|c| c.server == p.server && c.term > cap)?;
                Some((p.server.clone(), c.term, c.signed_in))
            })
            .collect();
        // The highest first: what is out of reach is said, and the next may still be taken.
        later.sort_by_key(|l| std::cmp::Reverse(l.1));
        for (server, term, signed_in) in later {
            if self.raise(a, &server, term, signed_in) {
                break;
            }
        }
    }
    /// Alone, the view has the same shape (fable 3.1): every account led here, in step. Made again
    /// only when the accounts, their sign-ins or this server's id change, looked at once a second.
    fn lone_view(&mut self) {
        if self
            .mesh
            .lone_looked
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.mesh.lone_looked = Some(Instant::now());
        let Some(peers) = self.peers.clone() else {
            return;
        };
        let me = peers.me();
        let made = |w: &Worker| -> Vec<(String, u64, bool)> {
            w.accounts
                .iter()
                .map(|(a, x)| (a.clone(), x.epoch, x.state == SyncState::SignInNeeded))
                .collect()
        };
        let now = (made(self), me);
        if self.mesh.lone.as_ref() == Some(&now) {
            return;
        }
        use inbox_api::mesh::{AccountView, MeshView, Standing};
        let catalog = self.store.catalog().map(|c| c.accounts).unwrap_or_default();
        let accounts = now
            .0
            .iter()
            .map(|(a, _, _)| AccountView {
                id: a.clone(),
                kind: catalog
                    .iter()
                    .find(|i| i.id == *a)
                    .map(|i| i.kind.clone())
                    .unwrap_or_default(),
                address: self.store.own_address(a).ok().flatten().unwrap_or_default(),
                lead: (!now.1.is_empty()).then(|| now.1.clone()),
                term: self.store.led(a).ok().flatten().map_or(0, |l| l.term),
                servers: vec![Standing {
                    server: now.1.clone(),
                    role: Role::Lead,
                    signed_in: self.signed_in(a),
                    seq: self.feed_head(a),
                    behind_ms: 0,
                    copying: None,
                }],
            })
            .collect();
        *self.told.view.lock().unwrap_or_else(|p| p.into_inner()) = MeshView {
            this: now.1.clone(),
            accounts,
            ..Default::default()
        };
        self.mesh.lone = Some(now);
    }
    /// What each server in the list last said for an account, and for how long it has been silent.
    fn others<'c>(
        &self,
        a: &str,
        roster: &'c [PeerSeen],
        claims: &'c BTreeMap<(String, String), (Claim, Instant)>,
    ) -> Vec<Other<'c>> {
        let now = submission::now();
        let side = self.mesh.sides.get(a);
        let cap = self.term_cap(a);
        roster
            .iter()
            .filter(|p| side.is_none_or(|s| !s.apart.contains(&p.server)))
            .map(|p| {
                let told = claims.get(&(a.to_owned(), p.server.clone()));
                let claim = told
                    .map(|t| &t.0)
                    .or_else(|| p.claims.iter().find(|c| c.account == a))
                    // A term past what is known here isn't heard until admit_terms takes it.
                    .filter(|c| c.term <= cap && c.server == p.server);
                let mono = [p.heard_ago, told.map(|t| t.1.elapsed())]
                    .into_iter()
                    .flatten()
                    .min();
                // Never since the start: no clock here can say more than that.
                let heard = match mono {
                    Some(m) => silence(now - p.heard_ms.max(now - m.as_millis() as i64), m),
                    None => silence(now - p.heard_ms, self.mesh.began.elapsed()),
                };
                let leads = claim.is_some_and(|c| c.role == Role::Lead && !c.release);
                let led = match side.and_then(|s| s.led_by.get(&p.server)) {
                    _ if leads => heard,
                    Some((at, ms)) => silence(now - ms, at.elapsed()),
                    None => self.mesh.began.elapsed(),
                };
                Other {
                    server: &p.server,
                    kind: p.kind,
                    claim,
                    silent: heard,
                    led,
                }
            })
            .collect()
    }
    pub(super) fn roles_tick(&mut self) {
        let Some(peers) = self.peers.clone() else {
            return;
        };
        // None before there is a key, and another after this server joined again.
        let me = peers.me();
        if me.is_empty() {
            return;
        }
        if !self.mesh.me.is_empty() && self.mesh.me != me {
            for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
                if let Ok(Some(l)) = self.store.led(&a)
                    && l.server == self.mesh.me
                {
                    crate::log::ok_or_note(
                        "store: set_led failed",
                        self.store.set_led(
                            &a,
                            &Led {
                                term: l.term,
                                server: me.clone(),
                            },
                        ),
                    );
                }
            }
        }
        let (own, roster): (Vec<_>, Vec<_>) =
            peers.roster().into_iter().partition(|p| p.server == me);
        self.mesh.kind = own.first().map(|p| p.kind);
        self.mesh.me = me;
        let first = !std::mem::replace(&mut self.mesh.ticked, true);
        if roster.is_empty() {
            // The service may not know the others yet: a server that was among them waits a little.
            if first
                && !self.mesh.on
                && self.mesh.began.elapsed() < LISTEN
                && self
                    .accounts
                    .keys()
                    .any(|a| self.store.led(a).ok().flatten().is_some())
            {
                self.mesh.ticked = false;
                self.mesh.held_start = true;
                self.mesh.next = self.mesh.began + LISTEN;
                return;
            }
            self.mesh.held_start = false;
            if self.mesh.on || first {
                self.mesh_off();
            }
            return;
        }
        self.mesh.held_start = false;
        if !self.mesh.on {
            self.mesh.on = true;
            self.mesh.looked = (Instant::now(), submission::now());
            if first {
                // What the others gave and nobody began is theirs again.
                for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
                    self.mesh.sides.insert(a.clone(), Side::new(Part::Wait));
                    self.give_back(&a);
                }
            } else {
                // Another joined this one, which was a member alone: it keeps what it fetches and
                // reaches. One that has just joined listens first, as at a start, and stops fetching.
                let newcomer = self.mesh.newcomer();
                self.mesh.starting = newcomer;
                if newcomer {
                    self.mesh.since = Instant::now();
                }
                for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
                    self.mesh.sides.insert(a.clone(), Side::new(Part::Wait));
                    if !newcomer && self.signed_in(&a) && self.mesh.reached.contains(&a) {
                        let term = self.store.led(&a).ok().flatten().map_or(0, |l| l.term) + 1;
                        self.take(&a, term, true);
                    } else {
                        self.stop_fetching(&a);
                    }
                }
            }
        }
        self.look();
        self.watch_power();
        self.drive_reach();
        let claims = self
            .told
            .heard
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        // Accounts only the others have: copied here.
        let theirs: BTreeSet<String> = roster
            .iter()
            .flat_map(|p| &p.claims)
            .chain(claims.values().map(|c| &c.0))
            .filter(|c| {
                c.role == Role::Lead
                    && !c.account.is_empty()
                    && roster.iter().any(|p| p.server == c.server)
            })
            .map(|c| c.account.clone())
            .collect();
        for a in theirs {
            if !self.accounts.contains_key(&a) {
                self.track(a);
            }
        }
        self.mesh.sides.retain(|a, _| self.accounts.contains_key(a));
        for a in self.accounts.keys() {
            self.mesh
                .sides
                .entry(a.clone())
                .or_insert_with(|| Side::new(Part::Wait));
        }
        if self.mesh.leaving.is_none() {
            // Heard, and what it says of itself with it: a server heard before its claims come isn't.
            let said = |p: &PeerSeen| {
                claims
                    .iter()
                    .filter(|((_, s), _)| *s == p.server)
                    .map(|(_, c)| c.1.elapsed())
                    .min()
                    .or(p.heard_ago.filter(|_| !p.claims.is_empty()))
            };
            let heard_all = roster
                .iter()
                .all(|p| said(p).is_some_and(|ago| ago <= self.mesh.since.elapsed()));
            let listening = self.mesh.since.elapsed() < LISTEN && !heard_all;
            for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
                self.admit_terms(&a, &roster, &claims);
                self.choose(
                    &a,
                    &roster,
                    &claims,
                    listening,
                    peers.preferred(&a).as_deref(),
                );
            }
            if !listening {
                self.mesh.starting = false;
            }
            self.probe(&roster);
            self.return_stale(&roster, &claims);
            self.share(&roster);
            for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
                self.drive_follow(&a);
                self.hand(&a);
            }
            self.drive_relays();
            self.drive_opening();
            let soon = listening || self.mesh.sides.values().any(|s| s.part == Part::Wait);
            self.mesh.next = Instant::now() + if soon { TICK_SOON } else { TICK };
        } else {
            self.mesh.next = Instant::now() + TICK_SOON;
        }
        self.feed_held();
        self.tell(&roster, &claims);
    }
    /// The last other server left the list (or there was none): everything is fetched here again.
    fn mesh_off(&mut self) {
        for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
            let followed = self
                .store
                .led(&a)
                .ok()
                .flatten()
                .filter(|l| l.server != self.mesh.me);
            match (self.has_sign_in(&a), followed) {
                (true, Some(l)) => self.take(&a, l.term + 1, false),
                (true, None) => {}
                (false, _) => {
                    self.stop_following(&a);
                    self.mesh.sides.insert(a, Side::new(Part::Wait));
                    continue;
                }
            }
            let asked = self
                .mesh
                .sides
                .remove(&a)
                .map(|s| s.asked)
                .unwrap_or_default();
            self.answer_asked(&a, asked);
        }
        self.mesh.on = false;
        self.mesh.lone = None;
        self.mesh.lone_looked = None;
        self.mesh.alone = None;
        self.mesh
            .share
            .store(SHARE_ALL, std::sync::atomic::Ordering::Relaxed);
        for h in std::mem::take(&mut self.mesh.held) {
            let _unheard = h.answer.send(Err(Fault::Stale));
        }
        *self.told.own.lock().unwrap_or_else(|p| p.into_inner()) = vec![];
        *self.told.view.lock().unwrap_or_else(|p| p.into_inner()) = Default::default();
    }
    fn choose(
        &mut self,
        a: &str,
        roster: &[PeerSeen],
        claims: &BTreeMap<(String, String), (Claim, Instant)>,
        listening: bool,
        preferred: Option<&str>,
    ) {
        let signed_in = self.signed_in(a);
        let led = self.store.led(a).ok().flatten();
        let others = self.others(a, roster, claims);
        let heard: Vec<(String, Duration)> = others
            .iter()
            .filter(|o| o.leads())
            .map(|o| (o.server.to_owned(), o.silent))
            .collect();
        let Some(s) = self.mesh.sides.get(a) else {
            return;
        };
        let decision = decide(
            &Own {
                server: &self.mesh.me,
                kind: self.mesh.kind,
                signed_in,
                leads: if let Part::Lead { term } = s.part {
                    Some(term)
                } else {
                    None
                },
                led: led.as_ref(),
                copy: s.copy.as_ref().map(|p| (p.server.as_str(), p.seq)),
                reached: self.mesh.reached.contains(a),
                fed: self.fed(a, led.as_ref(), &others),
                restored: self.mesh.restored,
                up: self.real_path != NetworkPath::Offline,
                listening,
                awake: self.mesh.since.elapsed(),
            },
            &others,
            preferred,
        );
        let now = submission::now();
        let Some(s) = self.mesh.sides.get_mut(a) else {
            return;
        };
        for (server, silent) in heard {
            if let Some(at) = Instant::now().checked_sub(silent) {
                s.led_by
                    .insert(server, (at, now - silent.as_millis() as i64));
            }
        }
        match (s.part.clone(), decision) {
            (Part::Lead { term }, Decision::Lead { term: next }) if next == term => {}
            (Part::Lead { .. }, Decision::Lead { term }) => {
                // A higher term was seen: what others gave and nobody began goes back first.
                self.give_back(a);
                if crate::log::ok_or_note(
                    "store: set_led failed",
                    self.store.set_led(
                        a,
                        &Led {
                            term,
                            server: self.mesh.me.clone(),
                        },
                    ),
                )
                .is_some()
                    && let Some(s) = self.mesh.side(a)
                {
                    s.part = Part::Lead { term };
                }
            }
            (_, Decision::Lead { term }) => self.take(a, term, false),
            (Part::Follow { lead, term }, Decision::Follow { lead: l, term: t }) if lead == l => {
                if t > term {
                    s.part = Part::Follow {
                        lead: l.clone(),
                        term: t,
                    };
                    crate::log::ok_or_note(
                        "store: set_led failed",
                        self.store.set_led(a, &Led { term: t, server: l }),
                    );
                }
            }
            (_, Decision::Follow { lead, term }) => self.go_after(a, lead, term),
            (Part::Wait, Decision::Wait) => {}
            (was, Decision::Wait) => {
                if matches!(was, Part::Lead { .. }) {
                    self.give_back(a);
                }
                self.stop_following(a);
                if let Some(s) = self.mesh.side(a) {
                    s.part = Part::Wait;
                    s.caught_up = false;
                }
                self.stop_fetching(a);
            }
        }
    }
    /// This server fetches the account from here on.
    /// `fetching`: it fetched the account itself until now, so what it has read of the provider since
    /// its start or wake counts for the new term.
    fn take(&mut self, a: &str, term: u64, fetching: bool) {
        let fresh = fetching && self.mesh.fresh.contains(a);
        let before = self.store.led(a).ok().flatten();
        // Kept first: no term is taken twice.
        if crate::log::ok_or_note(
            "store: set_led failed",
            self.store.set_led(
                a,
                &Led {
                    term,
                    server: self.mesh.me.clone(),
                },
            ),
        )
        .is_none()
        {
            return;
        }
        self.stop_following(a);
        let now = submission::now();
        if before.as_ref().is_some_and(|l| l.server != self.mesh.me)
            && let Ok(Some(p)) = self.store.repl_position(a)
            && before.is_some_and(|l| l.server == p.server)
        {
            // An incomplete copy is refused: this server's own place in the provider's history stands.
            crate::log::ok_or_note(
                "the lead's place in the history wasn't taken",
                self.store.adopt_peer_checkpoints(a, now),
            );
        }
        // What was handed and not answered is done here (each change is looked at before it is made).
        crate::log::ok_or_note("store: unhand failed", self.store.unhand(a, term));
        if !self.mesh.marks {
            self.mesh.marks =
                crate::log::ok_or_note("store: repl_enable failed", self.store.repl_enable())
                    .is_some();
        }
        let asked = match self.mesh.side(a) {
            Some(s) => {
                s.part = Part::Lead { term };
                s.caught_up = fresh;
                s.rehand = true;
                std::mem::take(&mut s.asked)
            }
            None => vec![],
        };
        if let Some(w) = self.accounts.get_mut(a) {
            w.due = Instant::now();
            w.attempt = 0;
            w.front_due = true;
        }
        self.mesh.next = Instant::now();
        crate::log::note("mesh", format!("{a}: fetched here (term {term})"));
        self.answer_asked(a, asked);
    }
    /// Another server fetches the account: its feed is followed.
    fn go_after(&mut self, a: &str, lead: String, term: u64) {
        let led = self.mesh.leads(a);
        if led {
            self.give_back(a);
        }
        self.stop_following(a);
        // A lead that says a lower term than is known here is about to say a higher one.
        if self
            .store
            .led(a)
            .ok()
            .flatten()
            .is_none_or(|l| l.term <= term)
        {
            crate::log::ok_or_note(
                "store: set_led failed",
                self.store.set_led(
                    a,
                    &Led {
                        term,
                        server: lead.clone(),
                    },
                ),
            );
        }
        let copy = self.store.repl_position(a).ok().flatten();
        crate::log::note("mesh", format!("{a}: fetched by {lead} (term {term})"));
        let own = self.own_place(a);
        if let Some(s) = self.mesh.side(a) {
            // A copy that ended once is whole; one begun over this server's own mail leaves it whole.
            s.whole = own || copy.as_ref().is_some_and(|p| p.seed.is_none());
            s.level = false;
            // Nothing applied yet: as old as the following is.
            s.level_ms = copy.as_ref().map_or_else(submission::now, |p| p.at_ms);
            s.copy = copy;
            s.part = Part::Follow { lead, term };
            s.caught_up = false;
            s.rehand = true;
            s.next_poll = Instant::now();
            s.next_hand = Instant::now();
            s.tries = 0;
        }
        self.stop_fetching(a);
        self.mesh.next = Instant::now();
    }
    /// What others gave for the account and nobody began goes back to them.
    pub(super) fn give_back(&mut self, a: &str) {
        crate::log::ok_or_note("store: return_jobs failed", self.store.return_jobs(a, None));
        self.mesh.origins.retain(|(x, _)| x != a);
        self.mesh.looked_for.retain(|(x, _), _| x != a);
    }
    /// A job of a server not heard any more isn't begun: it goes back.
    fn return_stale(
        &mut self,
        roster: &[PeerSeen],
        claims: &BTreeMap<(String, String), (Claim, Instant)>,
    ) {
        for (a, origin) in self.mesh.origins.clone() {
            let heard = self
                .others(&a, roster, claims)
                .iter()
                .any(|o| o.server == origin && o.silent < SILENT);
            if !heard {
                crate::log::ok_or_note(
                    "store: return_jobs failed",
                    self.store.return_jobs(&a, Some(&origin)),
                );
                self.mesh.origins.remove(&(a, origin));
            }
        }
    }
    /// return_stale, as a change is about to be begun.
    pub(super) fn return_stale_now(&mut self) {
        if self.mesh.origins.is_empty() {
            return;
        }
        let Some(peers) = self.peers.clone() else {
            return;
        };
        let roster = peers.roster();
        let claims = self
            .told
            .heard
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        self.return_stale(&roster, &claims);
    }
    /// Nothing more is asked of the provider for the account. A change or a send under way ends by
    /// itself: whoever began one settles it.
    pub(super) fn stop_fetching(&mut self, a: &str) {
        self.drop_head(a);
        if let Some(scan) = self.scanning.remove(a) {
            scan.abort();
        }
        self.cancel_spec(a);
        self.cancel_repair(a);
        if let Some(j) = self.idlers.remove(a) {
            j.abort();
        }
        let request = match self.accounts.get_mut(a) {
            Some(w) if !w.writing => {
                let request = w.request.take();
                if let Some(h) = w.job.take() {
                    h.abort();
                    w.run = 0;
                }
                w.deep = false;
                if matches!(w.state, SyncState::Syncing { .. }) {
                    w.state = SyncState::Idle;
                }
                request
            }
            _ => None,
        };
        if let Some(s) = self.mesh.side(a) {
            s.asked.extend(request);
        }
        self.notify_account(a);
    }
    /// Requests that waited for the decision: the account is fetched here.
    fn answer_asked(&mut self, a: &str, asked: Vec<u64>) {
        for id in asked {
            if let Err(f) = self.start_sync(a, Some(id), None) {
                self.reply(id, Err(f));
            }
        }
    }
    /// Ask each server once, after a start or a wake, whom it knows to lead: a profile from before its
    /// own last term learns it so.
    fn probe(&mut self, roster: &[PeerSeen]) {
        let Some(peers) = self.peers.clone() else {
            return;
        };
        for p in roster.iter().filter(|p| p.reachable) {
            for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
                if !self.mesh.probed.insert((p.server.clone(), a.clone())) {
                    continue;
                }
                let (peers, peer) = (peers.clone(), p.server.clone());
                self.jobs.spawn(async move {
                    // Past every feed's end: a lead answers nothing new, another says who leads.
                    let said = tokio::time::timeout(
                        Duration::from_secs(10),
                        caught_or("server", peers.changes(&peer, &a, i64::MAX as u64, None, Duration::ZERO), || Err(crate::mesh::PeerError::Invalid)),
                    )
                    .await;
                    let (lead, term) = match said {
                        Ok(Err(crate::mesh::PeerError::NotLead { lead, term })) => (lead, term),
                        _ => (None, 0),
                    };
                    Done::Mesh(Came::Probe { a, lead, term })
                });
            }
        }
    }
    /// With none of the others reachable the provider's quota may be another's too: background work
    /// takes half, and after a while none.
    fn share(&mut self, roster: &[PeerSeen]) {
        let alone = !roster.iter().any(|p| p.reachable)
            && self
                .mesh
                .sides
                .values()
                .any(|s| matches!(s.part, Part::Lead { .. }));
        if !alone {
            self.mesh.alone = None;
        }
        let share = match alone.then(|| *self.mesh.alone.get_or_insert_with(Instant::now)) {
            None => SHARE_ALL,
            Some(t) if t.elapsed() < RESTS => SHARE_HALF,
            Some(_) => SHARE_NEW_ONLY,
        };
        let was = self
            .mesh
            .share
            .swap(share, std::sync::atomic::Ordering::Relaxed);
        if share == SHARE_NEW_ONLY && was != share {
            for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
                self.cancel_spec(&a);
                self.cancel_repair(&a);
            }
        }
    }
    /// Before a sleep, a quit or an update: nothing more is asked of a provider, and once what is under
    /// way has ended every account led here is let go.
    pub(super) fn leave(&mut self, answer: Option<oneshot::Sender<Result<Vec<Claim>>>>) {
        if !self.mesh.on {
            if let Some(answer) = answer {
                let _unheard = answer.send(Ok(vec![]));
            }
            return;
        }
        if self.mesh.leaving.is_none() {
            self.mesh.leaving = Some(Leaving {
                since: Instant::now(),
                done: false,
                answers: vec![],
            });
            for a in self.mesh.sides.keys().cloned().collect::<Vec<_>>() {
                if self.mesh.leads(&a) {
                    self.give_back(&a);
                    self.stop_fetching(&a);
                }
            }
        }
        if let Some(l) = &mut self.mesh.leaving {
            l.answers.extend(answer);
        }
        self.end_leaving();
    }
    /// The worker stops: what is under way doesn't end here any more.
    pub(super) fn leave_now(&mut self) {
        self.leave(None);
        if let Some(l) = self.mesh.leaving.as_mut()
            && let Some(past) = Instant::now().checked_sub(ENDING)
        {
            l.since = l.since.min(past);
        }
        self.end_leaving();
    }
    fn end_leaving(&mut self) {
        let Some(l) = &self.mesh.leaving else { return };
        let led: Vec<String> = self
            .mesh
            .sides
            .keys()
            .filter(|a| self.mesh.leads(a))
            .cloned()
            .collect();
        let busy = |w: &Worker, a: &String| w.accounts.get(a).is_some_and(|x| x.writing);
        if !l.done && l.since.elapsed() < ENDING && led.iter().any(|a| busy(self, a)) {
            return;
        }
        let was_done = l.done;
        if !was_done {
            for a in &led {
                // Cut off: not known to have been done, and looked at when this server is back.
                if busy(self, a) {
                    if let Some(w) = self.accounts.get_mut(a) {
                        if let Some(h) = w.job.take() {
                            h.abort();
                        }
                        w.run = 0;
                        w.writing = false;
                    }
                    self.withdraw_sends(Some(a));
                    crate::log::ok_or_note(
                        "store: interrupt_writes failed",
                        self.store.interrupt_writes(a),
                    );
                }
            }
            self.let_go();
        }
        let claims: Vec<Claim> = self
            .told
            .own
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|c| c.release)
            .cloned()
            .collect();
        if let Some(l) = &mut self.mesh.leaving {
            l.done = true;
            for answer in std::mem::take(&mut l.answers) {
                let _unheard = answer.send(Ok(claims.clone()));
            }
        }
    }
    fn let_go(&mut self) {
        for a in self.mesh.sides.keys().cloned().collect::<Vec<_>>() {
            let Some(Part::Lead { term }) = self.mesh.sides.get(&a).map(|s| s.part.clone()) else {
                continue;
            };
            let last = self.feed_head(&a);
            if let Some(s) = self.mesh.side(&a) {
                s.part = Part::Left { term, last };
                s.head = last;
            }
        }
        // Those who wait have the last of it before they hear that it is.
        self.feed_held();
        let Some(peers) = self.peers.clone() else {
            return;
        };
        let roster: Vec<_> = peers
            .roster()
            .into_iter()
            .filter(|p| p.server != self.mesh.me)
            .collect();
        let claims = self
            .told
            .heard
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        self.tell(&roster, &claims);
    }
    /// This server's claims and its accounts' standing, to who asks; the changed ones to every server.
    fn tell(&mut self, roster: &[PeerSeen], claims: &BTreeMap<(String, String), (Claim, Instant)>) {
        let Some(peers) = self.peers.clone() else {
            return;
        };
        let mut own = vec![];
        for a in self.mesh.sides.keys().cloned().collect::<Vec<_>>() {
            let signed_in = self.signed_in(&a);
            let led = self.store.led(&a).ok().flatten();
            let fed = self.fed(&a, led.as_ref(), &self.others(&a, roster, claims));
            let ready = signed_in && self.mesh.reached.contains(&a) && fed;
            let Some(s) = self.mesh.side(&a) else {
                continue;
            };
            let copied = s.copy.as_ref().map_or(0, |p| p.seq);
            let (role, seq) = match s.part {
                Part::Lead { .. } | Part::Left { .. } => (Role::Lead, s.head),
                Part::Follow { .. } | Part::Wait => (Role::Follow, copied),
            };
            let claim = Claim {
                account: a.clone(),
                server: String::new(),
                term: s.term().or(led.map(|l| l.term)).unwrap_or(0),
                role,
                signed_in,
                seq,
                caught_up: s.caught_up,
                ready: ready && !matches!(s.part, Part::Left { .. }),
                release: matches!(s.part, Part::Left { .. }),
                final_seq: if let Part::Left { last, .. } = s.part {
                    Some(last)
                } else {
                    None
                },
            };
            own.push(claim);
        }
        let mut news_of = vec![];
        for c in &mut own {
            c.server = self.mesh.me.clone();
            let Some(s) = self.mesh.sides.get_mut(&c.account) else {
                continue;
            };
            // How far a feed is isn't news by itself: the feed says it.
            let news = s.told.as_ref().is_none_or(|(was, at)| {
                at.elapsed() >= RETELL
                    || (
                        was.term,
                        was.role,
                        was.signed_in,
                        was.caught_up,
                        was.ready,
                        was.release,
                    ) != (c.term, c.role, c.signed_in, c.caught_up, c.ready, c.release)
            });
            // A leave's claims go with what leaving() answers: the service tells them.
            if news && !c.release {
                s.told = Some((c.clone(), Instant::now()));
                news_of.push(c.clone());
            }
        }
        let view = self.standings(&own, roster, claims);
        *self.told.own.lock().unwrap_or_else(|p| p.into_inner()) = own;
        {
            let mut was = self.told.view.lock().unwrap_or_else(|p| p.into_inner());
            if was.accounts != view.accounts || was.this != view.this {
                *was = view;
            }
        }
        // Told once this server says the same of itself: one that hears it asks at once.
        for c in news_of {
            peers.claim(c);
        }
    }
    fn standings(
        &self,
        own: &[Claim],
        roster: &[PeerSeen],
        claims: &BTreeMap<(String, String), (Claim, Instant)>,
    ) -> inbox_api::mesh::MeshView {
        use inbox_api::mesh::{AccountView, Copying, MeshView, Standing};
        let catalog = self.store.catalog().map(|c| c.accounts).unwrap_or_default();
        let accounts = own
            .iter()
            .filter_map(|c| {
                let s = self.mesh.sides.get(&c.account)?;
                let info = catalog.iter().find(|i| i.id == c.account);
                let lead = match &s.part {
                    Part::Lead { .. } => Some(self.mesh.me.clone()),
                    Part::Follow { lead, .. } => Some(lead.clone()),
                    Part::Left { .. } => None,
                    // Not decided: who led last, for one that asks (it may be itself, and not know).
                    Part::Wait => self
                        .store
                        .led(&c.account)
                        .ok()
                        .flatten()
                        .map(|l| l.server)
                        .filter(|l| *l != self.mesh.me),
                };
                let mut servers = vec![Standing {
                    server: self.mesh.me.clone(),
                    role: c.role,
                    signed_in: c.signed_in,
                    seq: c.seq,
                    behind_ms: self.behind_ms(&c.account),
                    // Only mail that isn't here yet is being copied.
                    copying: (matches!(s.part, Part::Follow { .. }) && !s.whole).then(|| {
                        let (done, of) = self.store.inventory(&c.account).unwrap_or_default();
                        Copying {
                            done: done as u64,
                            of: of.unwrap_or(done).max(done) as u64,
                        }
                    }),
                }];
                for o in self.others(&c.account, roster, claims) {
                    let Some(theirs) = o.claim else { continue };
                    // Their copy is of this server's feed only while this one leads.
                    let level = theirs.role == Role::Lead
                        || lead.as_deref() != Some(self.mesh.me.as_str())
                        || theirs.seq >= s.head;
                    servers.push(Standing {
                        server: theirs.server.clone(),
                        role: theirs.role,
                        signed_in: theirs.signed_in,
                        seq: theirs.seq,
                        behind_ms: if level && o.silent < SILENT {
                            0
                        } else {
                            o.silent.as_millis().min(i64::MAX as u128) as i64
                        },
                        copying: None,
                    });
                }
                Some(AccountView {
                    id: c.account.clone(),
                    kind: info.map(|i| i.kind.clone()).unwrap_or_default(),
                    address: self
                        .store
                        .own_address(&c.account)
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    lead,
                    term: c.term,
                    servers,
                })
            })
            .collect();
        MeshView {
            this: self.mesh.me.clone(),
            accounts,
            ..Default::default()
        }
    }
    /// How old the newest thing a copy has is; 0 while it is in step, and for a lead.
    pub(super) fn behind_ms(&self, a: &str) -> i64 {
        let Some(s) = self.mesh.sides.get(a) else {
            return 0;
        };
        match s.part {
            Part::Follow { .. } => {
                // In step as of the last answer, and the next one is being waited for.
                let waiting = s
                    .poll
                    .as_ref()
                    .is_some_and(|(_, at, _)| at.elapsed() < follow::PATIENCE);
                if s.level && waiting && s.tries == 0 {
                    0
                } else {
                    (submission::now() - s.level_ms).max(0)
                }
            }
            _ => 0,
        }
    }
    /// The feed of the one it follows, or followed last, is applied here to the newest seq known of
    /// it; or the mail here is its own: nobody else led it, and this server hasn't just joined
    /// another's list. A lead's is its own.
    fn fed(&self, a: &str, led: Option<&Led>, others: &[Other]) -> bool {
        let Some(s) = self.mesh.sides.get(a) else {
            return false;
        };
        let of = match &s.part {
            Part::Lead { .. } | Part::Left { .. } => return true,
            Part::Follow { lead, .. } => Some(lead.as_str()),
            Part::Wait => led
                .filter(|l| l.server != self.mesh.me)
                .map(|l| l.server.as_str()),
        };
        let Some(of) = of else {
            return !self.mesh.newcomer();
        };
        let said = others
            .iter()
            .find(|o| o.server == of)
            .and_then(|o| o.claim)
            .filter(|c| c.role == Role::Lead)
            .map_or(0, |c| c.final_seq.unwrap_or(c.seq));
        let head = s
            .fed_head
            .as_ref()
            .filter(|(l, _)| l == of)
            .map_or(0, |h| h.1);
        s.copy
            .as_ref()
            .is_some_and(|p| p.server == of && p.seed.is_none() && p.seq >= said.max(head))
    }
    /// One look at the provider for each signed-in account this server doesn't fetch, once after its
    /// start or wake (again, later, while none answered): whether it could lead. Not alone, and not
    /// for what it fetches, whose own rounds say it.
    fn drive_reach(&mut self) {
        if self.mesh.leaving.is_some() || self.real_path == NetworkPath::Offline {
            return;
        }
        for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
            // (While a refused password is waited out, its own time says when it is tried: start_sync.)
            if self.mesh.reached.contains(&a) || self.fetches(&a) || !self.signed_in(&a) || self.waits_out(&a) {
                continue;
            }
            if self.mesh.reach.get(&a).is_some_and(|r| r.next.is_some_and(|t| t > Instant::now())) {
                continue;
            }
            let Ok(remote) = self.remote(&a) else {
                continue;
            };
            self.ask_provider(&a, remote);
        }
    }
    /// An account whose mail another server fetches, or none does yet, and whose password was refused:
    /// one look at whether the server takes it now, in a round's place, at a round's time or as the
    /// person asks, and ending as one (reached_came). Without it nothing here would find out: the mail
    /// isn't fetched before a look was answered, and the gate (signin.rs) lets no other look through.
    pub(super) fn look_itself(&mut self, a: &str, id: Option<u64>) -> Result<()> {
        // What the lead does for this one goes on meanwhile.
        self.hand(a);
        let leaving = self.mesh.leaving.is_some();
        let w = self.accounts.get_mut(a).ok_or(Fault::Invalid)?;
        // Its answer sets the next time; without one, not before this.
        w.due = Instant::now() + Duration::from_secs(60);
        if leaving {
            return if id.is_some() { Err(Fault::Offline) } else { Ok(()) };
        }
        if id.is_some() {
            if w.request.is_some() {
                return Err(Fault::Full);
            }
            w.request = id;
        }
        match self.reach(a, true) {
            Ok(remote) => {
                self.ask_provider(a, remote);
                Ok(())
            }
            Err(f) => {
                if let Some(w) = self.accounts.get_mut(a).filter(|_| id.is_some()) {
                    w.request = None;
                }
                Err(f)
            }
        }
    }
    /// The look itself, one at a time. It hears what a round would (what the server says is wrong).
    fn ask_provider(&mut self, a: &str, remote: google::Remote) {
        if self.mesh.reach.get(a).is_some_and(|r| r.running) {
            return;
        }
        self.mesh.serial += 1;
        let serial = self.mesh.serial;
        let r = self.mesh.reach.entry(a.to_owned()).or_default();
        r.serial = serial;
        r.running = true;
        let a = a.to_owned();
        let dir = self.dir.clone();
        self.jobs.spawn(async move {
            let asked = async {
                match remote {
                    // One unit.
                    google::Remote::Google(_, api) => api
                        .get::<serde::de::IgnoredAny>(
                            "profile",
                            &[("fields".into(), "emailAddress".into())],
                            1,
                            65536,
                        )
                        .await
                        .map(|_| ())
                        .map_err(Fault::from),
                    // One connection: the sign-in and the folders' list.
                    google::Remote::Imap(c, fixture) => {
                        source_imap::HISTORY.scope(Default::default(), connect(c, dir, fixture, vec![], true)).await.map(|_| ())
                    }
                }
            };
            let result = tokio::time::timeout(Duration::from_secs(30), caught("reach", asked)).await.unwrap_or(Err(Fault::Offline));
            Done::Mesh(Came::Reached { a, serial, result })
        });
    }
    fn reached_came(&mut self, a: &str, serial: u64, result: Result<()>) {
        let Some(r) = self.mesh.reach.get_mut(a).filter(|r| r.serial == serial) else {
            return;
        };
        r.running = false;
        // Of the password, the server's word counts alike whoever asked: it is weighed where a round's
        // is, and that says when the next may ask. (A round that began meanwhile hears it itself.)
        let refused = matches!(&result, Err(Fault::AuthRequired)) || matches!(&result, Err(Fault::Provider(p)) if p.needs_person());
        if self.by_password(a)
            && (refused || self.waits_out(a) || self.proving(a))
            && self.accounts.get(a).is_some_and(|w| w.job.is_none())
        {
            if let Err(f) = result {
                return self.sync_end(a, Err(f));
            }
            self.password_proved(a);
        }
        let Some(r) = self.mesh.reach.get_mut(a) else { return };
        if result.is_ok() {
            r.tries = 0;
            r.next = None;
            self.mesh.reached.insert(a.to_owned());
            self.mesh.next = Instant::now();
        } else {
            r.tries = r.tries.saturating_add(1);
            // 10 s, 20 s, 40 s … 5 min.
            let wait = (10u64 << (r.tries - 1).min(5)).min(300);
            r.next = Some(Instant::now() + Duration::from_secs(wait));
        }
    }
    /// A round or a look of this server's own was answered: it could lead the account.
    pub(super) fn provider_answered(&mut self, a: &str) {
        self.mesh.reached.insert(a.to_owned());
    }
    /// A round or a look ended with the provider read to its end: the copies may take what comes.
    pub(super) fn read_to_its_end(&mut self, a: &str) {
        self.mesh.fresh.insert(a.to_owned());
        self.mesh.reached.insert(a.to_owned());
        if let Some(s) = self.mesh.side(a)
            && matches!(s.part, Part::Lead { .. })
            && !std::mem::replace(&mut s.caught_up, true)
        {
            self.mesh.next = Instant::now();
            // The copies waiting for it to be read have their pages now.
            self.mesh.held_at = u64::MAX;
            self.feed_held();
        }
    }
    /// The quiet pass, which asks providers only for what is fetched here.
    pub(super) fn idle_scrub_here(&mut self) {
        let elsewhere: Vec<String> = self
            .accounts
            .keys()
            .filter(|a| !self.fetches(a) && !self.down.contains(*a))
            .cloned()
            .collect();
        self.down.extend(elsewhere.iter().cloned());
        self.idle_scrub();
        for a in elsewhere {
            self.down.remove(&a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STUDIO: &str = "s_b";
    const AIR: &str = "s_a";
    const PRO: &str = "s_c";
    const fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }
    fn claim(server: &str, role: Role, term: u64) -> Claim {
        Claim {
            account: "work".into(),
            server: server.into(),
            term,
            role,
            signed_in: true,
            seq: 10,
            caught_up: true,
            ready: true,
            release: false,
            final_seq: None,
        }
    }
    fn led(server: &str, term: u64) -> Led {
        Led {
            term,
            server: server.into(),
        }
    }
    fn kind(server: &str) -> ServerKind {
        if server == STUDIO {
            ServerKind::Desktop
        } else {
            ServerKind::Portable
        }
    }
    /// Awake and settled, signed in, whole, with nobody known.
    fn own(server: &str) -> Own<'_> {
        Own {
            server,
            kind: Some(kind(server)),
            signed_in: true,
            leads: None,
            led: None,
            copy: None,
            reached: true,
            fed: true,
            restored: false,
            up: true,
            listening: false,
            awake: s(1000),
        }
    }
    fn other<'a>(
        server: &'a str,
        claim: Option<&'a Claim>,
        silent: Duration,
        led: Duration,
    ) -> Other<'a> {
        Other {
            server,
            kind: kind(server),
            claim,
            silent,
            led,
        }
    }
    fn lead(term: u64) -> Decision {
        Decision::Lead { term }
    }
    fn follow(server: &str, term: u64) -> Decision {
        Decision::Follow {
            lead: server.into(),
            term,
        }
    }

    #[test]
    fn two_clocks_and_a_jump() {
        assert_eq!(silence(95_000, s(95)), s(95));
        // The wall clock set ahead by an hour: the other one still says 5 s.
        assert_eq!(silence(3_605_000, s(5)), s(5));
        // Set back by an hour: it says nothing, the other one counts.
        assert_eq!(silence(-3_505_000, s(95)), s(95));
        // A sleep: the wall clock went on, the other one didn't.
        assert_eq!(silence(8 * 3_600_000, s(20)), s(20));
        // A clock that counts the sleep too, and a wall clock that agrees.
        assert_eq!(silence(8 * 3_600_000, s(8 * 3600)), s(8 * 3600));
        assert_eq!(silence(-2_000, s(1)), Duration::ZERO);
    }
    #[test]
    fn alone_in_the_list_it_fetches() {
        assert_eq!(decide(&own(AIR), &[], None), lead(1));
        assert_eq!(
            decide(
                &Own {
                    leads: Some(4),
                    led: Some(&led(AIR, 4)),
                    ..own(AIR)
                },
                &[],
                None
            ),
            lead(4)
        );
        assert_eq!(
            decide(
                &Own {
                    signed_in: false,
                    ..own(AIR)
                },
                &[],
                None
            ),
            Decision::Wait
        );
    }
    #[test]
    fn it_listens_first() {
        let l = led(AIR, 3);
        let quiet = [other(STUDIO, None, s(900), s(900))];
        let waits = Own {
            led: Some(&l),
            listening: true,
            awake: s(2),
            ..own(AIR)
        };
        assert_eq!(decide(&waits, &quiet, None), Decision::Wait);
        // Nobody spoke: it goes on, in its own term unless somebody knows a later one.
        assert_eq!(
            decide(
                &Own {
                    listening: false,
                    awake: s(15),
                    ..waits
                },
                &quiet,
                None
            ),
            lead(3)
        );
        let later = claim(STUDIO, Role::Follow, 6);
        assert_eq!(
            decide(
                &Own {
                    listening: false,
                    awake: s(15),
                    ..waits
                },
                &[other(STUDIO, Some(&later), s(900), s(900))],
                None
            ),
            lead(7)
        );
        // Somebody leads: followed at once, whoever is placed first.
        let c = claim(AIR, Role::Lead, 5);
        let l = led(STUDIO, 4);
        let woke = Own {
            led: Some(&l),
            listening: true,
            awake: s(1),
            ..own(STUDIO)
        };
        assert_eq!(
            decide(&woke, &[other(AIR, Some(&c), s(0), s(0))], None),
            follow(AIR, 5)
        );
        // Without a network nothing is decided.
        assert_eq!(
            decide(
                &Own { up: false, ..woke },
                &[other(AIR, Some(&c), s(0), s(0))],
                None
            ),
            Decision::Wait
        );
        assert_eq!(
            decide(
                &Own {
                    up: false,
                    leads: Some(9),
                    listening: false,
                    ..own(AIR)
                },
                &[],
                None
            ),
            Decision::Wait
        );
    }
    #[test]
    fn a_silent_lead_is_taken_over_after_ninety_seconds() {
        let l = led(STUDIO, 7);
        let c = claim(STUDIO, Role::Lead, 7);
        let me = Own {
            led: Some(&l),
            copy: Some((STUDIO, 10)),
            ..own(AIR)
        };
        assert_eq!(
            decide(&me, &[other(STUDIO, Some(&c), s(89), s(89))], None),
            follow(STUDIO, 7)
        );
        assert_eq!(
            decide(&me, &[other(STUDIO, Some(&c), s(90), s(90))], None),
            lead(8)
        );
        // Not signed in; a copy that isn't whole; no network; just woken: not.
        let gone = [other(STUDIO, Some(&c), s(300), s(300))];
        assert_eq!(
            decide(
                &Own {
                    signed_in: false,
                    ..me
                },
                &gone,
                None
            ),
            follow(STUDIO, 7)
        );
        assert_eq!(
            decide(&Own { fed: false, ..me }, &gone, None),
            follow(STUDIO, 7)
        );
        assert_eq!(
            decide(&Own { up: false, ..me }, &gone, None),
            Decision::Wait
        );
        assert_eq!(
            decide(&Own { awake: s(29), ..me }, &gone, None),
            follow(STUDIO, 7)
        );
        assert_eq!(decide(&Own { awake: s(30), ..me }, &gone, None), lead(8));
        assert_eq!(
            decide(
                &Own {
                    awake: s(14),
                    listening: true,
                    ..me
                },
                &gone,
                None
            ),
            Decision::Wait
        );
        // Heard, but not leading any more (it restarted): counted from when it last led.
        let back = claim(STUDIO, Role::Follow, 7);
        assert_eq!(
            decide(&me, &[other(STUDIO, Some(&back), s(1), s(40))], None),
            follow(STUDIO, 7)
        );
        // (Placed first and heard, it has a little longer.)
        assert_eq!(
            decide(&me, &[other(STUDIO, Some(&back), s(1), s(92))], None),
            follow(STUDIO, 7)
        );
        assert_eq!(
            decide(&me, &[other(STUDIO, Some(&back), s(1), s(95))], None),
            lead(8)
        );
        // Taken off the list: it won't be heard again.
        assert_eq!(decide(&me, &[], None), lead(8));
    }
    #[test]
    fn of_two_that_could_the_one_placed_first_does() {
        let l = led(STUDIO, 7);
        let gone = claim(STUDIO, Role::Lead, 7);
        let there = claim(AIR, Role::Follow, 7);
        let me = Own {
            led: Some(&l),
            copy: Some((STUDIO, 10)),
            ..own(PRO)
        };
        let at = |silent| {
            [
                other(STUDIO, Some(&gone), silent, silent),
                other(AIR, Some(&there), s(3), s(900)),
            ]
        };
        assert_eq!(decide(&me, &at(s(91)), None), follow(STUDIO, 7));
        assert_eq!(decide(&me, &at(s(95)), None), lead(8));
        // The person's choice is placed first; one that couldn't lead (no sign-in, or the provider not
        // reached since its start or wake) isn't waited for.
        assert_eq!(decide(&me, &at(s(90)), Some(PRO)), lead(8));
        let unsigned = Claim {
            signed_in: false,
            ready: false,
            ..there.clone()
        };
        let unreached = Claim {
            ready: false,
            ..there.clone()
        };
        for c in [&unsigned, &unreached] {
            assert_eq!(
                decide(
                    &me,
                    &[
                        other(STUDIO, Some(&gone), s(90), s(90)),
                        other(AIR, Some(c), s(3), s(900))
                    ],
                    None
                ),
                lead(8)
            );
        }
    }
    #[test]
    fn a_release_is_taken_at_once_by_one_that_has_it_all() {
        let l = led(STUDIO, 7);
        let left = Claim {
            release: true,
            final_seq: Some(10),
            ..claim(STUDIO, Role::Lead, 7)
        };
        let has = |seq| Own {
            led: Some(&l),
            copy: Some((STUDIO, seq)),
            ..own(AIR)
        };
        let heard = [other(STUDIO, Some(&left), s(0), s(0))];
        assert_eq!(decide(&has(10), &heard, None), lead(8));
        // Even just after a wake; not while it still listens, not without a sign-in.
        assert_eq!(
            decide(
                &Own {
                    awake: s(16),
                    ..has(10)
                },
                &heard,
                None
            ),
            lead(8)
        );
        assert_eq!(
            decide(
                &Own {
                    listening: true,
                    ..has(10)
                },
                &heard,
                None
            ),
            Decision::Wait
        );
        assert_eq!(
            decide(
                &Own {
                    signed_in: false,
                    ..has(10)
                },
                &heard,
                None
            ),
            follow(STUDIO, 7)
        );
        // Not all of it yet: the rest is fetched from it while it is there, then the silence counts.
        assert_eq!(decide(&has(9), &heard, None), follow(STUDIO, 7));
        assert_eq!(
            decide(&has(9), &[other(STUDIO, Some(&left), s(90), s(90))], None),
            lead(8)
        );
        // Two could: the one placed first, the other a little later.
        let there = claim(AIR, Role::Follow, 7);
        let pro = |silent| {
            [
                other(STUDIO, Some(&left), silent, silent),
                other(AIR, Some(&there), s(1), s(900)),
            ]
        };
        let me = Own {
            led: Some(&l),
            copy: Some((STUDIO, 10)),
            ..own(PRO)
        };
        assert_eq!(decide(&me, &pro(s(1)), None), follow(STUDIO, 7));
        assert_eq!(decide(&me, &pro(s(5)), None), lead(8));
        // An old release says nothing once somebody led after it.
        let later = led(PRO, 9);
        let me = Own {
            led: Some(&later),
            copy: Some((PRO, 4)),
            ..own(AIR)
        };
        assert_eq!(
            decide(
                &me,
                &[
                    other(STUDIO, Some(&left), s(1), s(1)),
                    other(PRO, None, s(20), s(20))
                ],
                None
            ),
            follow(PRO, 9)
        );
    }
    #[test]
    fn a_release_that_is_lost_is_a_silence() {
        let l = led(STUDIO, 7);
        let before = claim(STUDIO, Role::Lead, 7);
        let me = Own {
            led: Some(&l),
            copy: Some((STUDIO, 10)),
            ..own(AIR)
        };
        assert_eq!(
            decide(&me, &[other(STUDIO, Some(&before), s(60), s(60))], None),
            follow(STUDIO, 7)
        );
        assert_eq!(
            decide(&me, &[other(STUDIO, Some(&before), s(90), s(90))], None),
            lead(8)
        );
        // It wakes, hears nobody (the other is asleep by then), and goes on; they meet later.
        let mine = led(STUDIO, 7);
        assert_eq!(
            decide(
                &Own {
                    led: Some(&mine),
                    awake: s(16),
                    ..own(STUDIO)
                },
                &[other(AIR, None, s(900), s(900))],
                None
            ),
            lead(7)
        );
    }
    #[test]
    fn two_that_lead_and_meet() {
        // The one placed lower yields, whatever its term; the other's goes past it.
        let studio = claim(STUDIO, Role::Lead, 7);
        let air = claim(AIR, Role::Lead, 9);
        // (In its own term: the other goes past it.)
        assert_eq!(
            decide(
                &Own {
                    leads: Some(9),
                    ..own(AIR)
                },
                &[other(STUDIO, Some(&studio), s(0), s(0))],
                None
            ),
            follow(STUDIO, 9)
        );
        let air_follows = claim(AIR, Role::Follow, 9);
        assert_eq!(
            decide(
                &Own {
                    leads: Some(7),
                    ..own(STUDIO)
                },
                &[other(AIR, Some(&air_follows), s(0), s(0))],
                None
            ),
            lead(10)
        );
        assert_eq!(
            decide(
                &Own {
                    leads: Some(7),
                    ..own(STUDIO)
                },
                &[other(AIR, Some(&air), s(0), s(0))],
                None
            ),
            lead(10)
        );
        // In one term.
        let same = claim(AIR, Role::Lead, 7);
        assert_eq!(
            decide(
                &Own {
                    leads: Some(7),
                    ..own(STUDIO)
                },
                &[other(AIR, Some(&same), s(0), s(0))],
                None
            ),
            lead(8)
        );
        // Already past it: nothing to change.
        let lower = claim(AIR, Role::Lead, 5);
        assert_eq!(
            decide(
                &Own {
                    leads: Some(7),
                    ..own(STUDIO)
                },
                &[other(AIR, Some(&lower), s(0), s(0))],
                None
            ),
            lead(7)
        );
        // Its sign-in ended: it goes after the other, or stops.
        assert_eq!(
            decide(
                &Own {
                    leads: Some(7),
                    signed_in: false,
                    ..own(STUDIO)
                },
                &[other(AIR, Some(&lower), s(0), s(0))],
                None
            ),
            follow(AIR, 7)
        );
        assert_eq!(
            decide(
                &Own {
                    leads: Some(7),
                    signed_in: false,
                    ..own(STUDIO)
                },
                &[],
                None
            ),
            Decision::Wait
        );
        // One that was heard to lead long ago isn't met.
        assert_eq!(
            decide(
                &Own {
                    leads: Some(7),
                    ..own(AIR)
                },
                &[other(STUDIO, Some(&studio), s(90), s(90))],
                None
            ),
            lead(8)
        );
        // One that follows a later term is told a later one still.
        let follows = claim(AIR, Role::Follow, 9);
        assert_eq!(
            decide(
                &Own {
                    leads: Some(7),
                    ..own(STUDIO)
                },
                &[other(AIR, Some(&follows), s(0), s(0))],
                None
            ),
            lead(10)
        );
    }
    #[test]
    fn placed_first_it_takes_the_account_back_once_in_step() {
        let l = led(AIR, 8);
        let c = claim(AIR, Role::Lead, 8);
        let there = [other(AIR, Some(&c), s(0), s(0))];
        let me = Own {
            led: Some(&l),
            copy: Some((AIR, 10)),
            ..own(STUDIO)
        };
        assert_eq!(decide(&me, &there, None), lead(9));
        assert_eq!(
            decide(
                &Own {
                    copy: Some((AIR, 9)),
                    ..me
                },
                &there,
                None
            ),
            follow(AIR, 8)
        );
        assert_eq!(
            decide(&Own { copy: None, ..me }, &there, None),
            follow(AIR, 8)
        );
        assert_eq!(
            decide(&Own { fed: false, ..me }, &there, None),
            follow(AIR, 8)
        );
        assert_eq!(
            decide(&Own { awake: s(29), ..me }, &there, None),
            follow(AIR, 8)
        );
        assert_eq!(
            decide(
                &Own {
                    signed_in: false,
                    ..me
                },
                &there,
                None
            ),
            follow(AIR, 8)
        );
        // Not from one that hasn't read the provider itself, nor from the person's choice.
        let behind = Claim {
            caught_up: false,
            ..c.clone()
        };
        assert_eq!(
            decide(&me, &[other(AIR, Some(&behind), s(0), s(0))], None),
            follow(AIR, 8)
        );
        assert_eq!(decide(&me, &there, Some(AIR)), follow(AIR, 8));
        // A portable doesn't take it from a desktop, nor from one where no kind is known: the id alone
        // never moves an account from a lead that could lead.
        let l = led(STUDIO, 8);
        let c = claim(STUDIO, Role::Lead, 8);
        let there = [other(STUDIO, Some(&c), s(0), s(0))];
        let me = Own {
            led: Some(&l),
            copy: Some((STUDIO, 10)),
            ..own(AIR)
        };
        assert_eq!(decide(&me, &there, None), follow(STUDIO, 8));
        assert_eq!(
            decide(&Own { kind: None, ..me }, &there, None),
            follow(STUDIO, 8)
        );
        // Nor from another of its kind with a higher id; the person's choice does.
        let l = led(PRO, 8);
        let c = claim(PRO, Role::Lead, 8);
        let there = [other(PRO, Some(&c), s(0), s(0))];
        let me = Own {
            led: Some(&l),
            copy: Some((PRO, 10)),
            ..own(AIR)
        };
        assert_eq!(decide(&me, &there, None), follow(PRO, 8));
        assert_eq!(decide(&me, &there, Some(AIR)), lead(9));
        // Two that lead at once: the id says which yields.
        let both = Own {
            leads: Some(8),
            ..me
        };
        assert_eq!(decide(&both, &there, None), lead(9));
        let pro = Own {
            leads: Some(8),
            led: Some(&l),
            ..own(PRO)
        };
        let air = claim(AIR, Role::Lead, 8);
        assert_eq!(
            decide(&pro, &[other(AIR, Some(&air), s(0), s(0))], None),
            follow(AIR, 8)
        );
    }
    #[test]
    fn nobody_led_yet() {
        let air = claim(AIR, Role::Follow, 0);
        let studio = claim(STUDIO, Role::Follow, 0);
        assert_eq!(
            decide(&own(STUDIO), &[other(AIR, Some(&air), s(0), s(900))], None),
            lead(1)
        );
        assert_eq!(
            decide(
                &Own {
                    awake: s(16),
                    ..own(AIR)
                },
                &[other(STUDIO, Some(&studio), s(0), s(900))],
                None
            ),
            Decision::Wait
        );
        // The one placed first never did: the next, in the end.
        assert_eq!(
            decide(
                &Own {
                    awake: s(95),
                    ..own(AIR)
                },
                &[other(STUDIO, Some(&studio), s(0), s(900))],
                None
            ),
            lead(1)
        );
    }
    #[test]
    fn a_profile_put_back_from_before() {
        // It remembers leading in 5; the others know 9 (kept from them before this is asked).
        let l = led(STUDIO, 9);
        let follows = claim(AIR, Role::Follow, 9);
        let me = Own {
            led: Some(&l),
            restored: true,
            awake: s(20),
            ..own(STUDIO)
        };
        assert_eq!(
            decide(&me, &[other(AIR, Some(&follows), s(0), s(20))], None),
            Decision::Wait
        );
        // Nobody else takes it: in the end it does, past every term.
        assert_eq!(
            decide(
                &Own { awake: s(90), ..me },
                &[other(AIR, Some(&follows), s(0), s(90))],
                None
            ),
            lead(10)
        );
        // Somebody leads: followed.
        let leads = claim(AIR, Role::Lead, 10);
        assert_eq!(
            decide(&me, &[other(AIR, Some(&leads), s(0), s(0))], None),
            follow(AIR, 10)
        );
    }

    /// Servers in one small world, a second at a time: who hears whom, and what each decides of it.
    struct World {
        now: u64,
        all: Vec<One>,
        /// Pairs that can't reach each other.
        cut: Vec<(usize, usize)>,
    }
    struct One {
        id: &'static str,
        signed_in: bool,
        asleep: bool,
        since: u64,
        /// Seconds this one's clock that stops in a sleep has counted.
        mono: u64,
        led: Option<Led>,
        part: Option<Decision>,
        left: Option<(u64, u64)>,
        seq: u64,
        copy: Option<(&'static str, u64)>,
        heard: BTreeMap<usize, (Claim, u64, u64)>,
        led_by: BTreeMap<usize, (u64, u64)>,
        /// The provider answers it.
        reaches: bool,
        /// It joined the others' list, at this second of its clock (its mail is theirs to lead).
        joined: Option<u64>,
        /// The feed it follows, or followed last, is applied to the newest heard of it.
        fed: bool,
    }
    impl One {
        fn claim(&self) -> Claim {
            let (role, term, seq) = match (&self.left, &self.part) {
                (Some((term, seq)), _) => (Role::Lead, *term, *seq),
                (_, Some(Decision::Lead { term })) => (Role::Lead, *term, self.seq),
                (_, Some(Decision::Follow { term, .. })) => {
                    (Role::Follow, *term, self.copy.map_or(0, |c| c.1))
                }
                _ => (
                    Role::Follow,
                    self.led.as_ref().map_or(0, |l| l.term),
                    self.copy.map_or(0, |c| c.1),
                ),
            };
            Claim {
                account: "work".into(),
                server: self.id.into(),
                term,
                role,
                signed_in: self.signed_in,
                seq,
                caught_up: true,
                ready: self.left.is_none()
                    && self.signed_in
                    && self.reaches
                    && (self.leads() || self.fed),
                release: self.left.is_some(),
                final_seq: self.left.map(|l| l.1),
            }
        }
        fn leads(&self) -> bool {
            self.left.is_none() && matches!(self.part, Some(Decision::Lead { .. }))
        }
    }
    impl World {
        fn new(ids: &[(&'static str, bool)]) -> Self {
            let all = ids
                .iter()
                .map(|(id, signed_in)| One {
                    id,
                    signed_in: *signed_in,
                    asleep: false,
                    since: 0,
                    mono: 0,
                    led: None,
                    part: None,
                    left: None,
                    seq: 1,
                    copy: None,
                    heard: BTreeMap::new(),
                    led_by: BTreeMap::new(),
                    reaches: true,
                    joined: None,
                    fed: true,
                })
                .collect();
            Self {
                now: 0,
                all,
                cut: vec![],
            }
        }
        fn reach(&self, i: usize, j: usize) -> bool {
            !self.all[i].asleep && !self.all[j].asleep && !self.cut.contains(&(i.min(j), i.max(j)))
        }
        fn sleep(&mut self, i: usize, says: bool) {
            if says && let Some(Decision::Lead { term }) = self.all[i].part {
                let seq = self.all[i].seq;
                self.all[i].left = Some((term, seq));
                self.step();
            }
            self.all[i].asleep = true;
        }
        fn wake(&mut self, i: usize) {
            let o = &mut self.all[i];
            o.asleep = false;
            o.left = None;
            o.since = o.mono;
            if matches!(o.part, Some(Decision::Lead { .. })) {
                o.part = Some(Decision::Wait);
            }
        }
        fn step(&mut self) {
            self.now += 1;
            for i in 0..self.all.len() {
                if self.all[i].asleep {
                    continue;
                }
                self.all[i].mono += 1;
                if self.all[i].leads() {
                    self.all[i].seq += 1;
                }
                for j in 0..self.all.len() {
                    if i == j || !self.reach(i, j) {
                        continue;
                    }
                    let c = self.all[j].claim();
                    let (now, mono) = (self.now, self.all[i].mono);
                    if c.role == Role::Lead && !c.release {
                        self.all[i].led_by.insert(j, (now, mono));
                    }
                    self.all[i].heard.insert(j, (c, now, mono));
                    // The feed: in step within the second.
                    if self.all[j].claim().role == Role::Lead
                        && matches!(&self.all[i].part, Some(Decision::Follow { lead, .. }) if *lead == self.all[j].id)
                    {
                        self.all[i].copy = Some((self.all[j].id, self.all[j].seq));
                    }
                }
                let o = &self.all[i];
                if o.left.is_some() {
                    continue;
                }
                let others: Vec<Other> = (0..self.all.len())
                    .filter(|j| *j != i)
                    .map(|j| {
                        let h = o.heard.get(&j);
                        let silent = h.map_or(s(o.mono), |(_, at, mono)| {
                            silence(((self.now - at) * 1000) as i64, s(o.mono - mono))
                        });
                        let led = o.led_by.get(&j).map_or(s(o.mono), |(at, mono)| {
                            silence(((self.now - at) * 1000) as i64, s(o.mono - mono))
                        });
                        Other {
                            server: self.all[j].id,
                            kind: kind(self.all[j].id),
                            claim: h.map(|h| &h.0),
                            silent,
                            led,
                        }
                    })
                    .collect();
                // As Worker::fed has it.
                let of = match (&o.part, &o.led) {
                    (Some(Decision::Lead { .. }), _) => None,
                    (Some(Decision::Follow { lead, .. }), _) => Some(lead.as_str()),
                    (_, Some(l)) if l.server != o.id => Some(l.server.as_str()),
                    _ => None,
                };
                let fed = match of {
                    None if matches!(o.part, Some(Decision::Lead { .. })) => true,
                    None => o.joined.is_none_or(|at| o.mono - at >= JOINING.as_secs()),
                    Some(of) => {
                        let said = others
                            .iter()
                            .find(|x| x.server == of)
                            .and_then(|x| x.claim)
                            .filter(|c| c.role == Role::Lead)
                            .map_or(0, |c| c.final_seq.unwrap_or(c.seq));
                        o.copy.is_some_and(|(x, seq)| x == of && seq >= said)
                    }
                };
                let awake = s(o.mono - o.since);
                let all_heard = others
                    .iter()
                    .all(|x| x.claim.is_some() && x.silent <= awake);
                let d = decide(
                    &Own {
                        server: o.id,
                        kind: Some(kind(o.id)),
                        signed_in: o.signed_in,
                        leads: if let Some(Decision::Lead { term }) = o.part {
                            Some(term)
                        } else {
                            None
                        },
                        led: o.led.as_ref(),
                        copy: o.copy,
                        reached: o.reaches,
                        fed,
                        restored: false,
                        up: true,
                        listening: awake < LISTEN && !all_heard,
                        awake,
                    },
                    &others,
                    None,
                );
                let o = &mut self.all[i];
                o.fed = fed;
                let kept = match &d {
                    Decision::Lead { term } => Some(led(o.id, *term)),
                    Decision::Follow { lead, term } => Some(led(lead, *term)),
                    Decision::Wait => None,
                };
                if let Some(k) = kept
                    && o.led.as_ref().is_none_or(|l| l.term <= k.term)
                {
                    // No term is taken that another server was known to have.
                    if matches!(d, Decision::Lead { .. }) {
                        assert!(
                            o.led
                                .as_ref()
                                .is_none_or(|l| l.term < k.term || l.server == o.id),
                            "{} took {} again",
                            o.id,
                            k.term
                        );
                    }
                    o.led = Some(k);
                }
                o.part = Some(d);
            }
        }
        fn run(&mut self, secs: u64) {
            for _ in 0..secs {
                self.step();
            }
        }
        fn leading(&self) -> Vec<&'static str> {
            self.all
                .iter()
                .filter(|o| !o.asleep && o.leads())
                .map(|o| o.id)
                .collect()
        }
        fn until(&mut self, secs: u64, want: &[&str]) -> Option<u64> {
            for n in 1..=secs {
                self.step();
                if self.leading() == want {
                    return Some(n);
                }
            }
            None
        }
    }
    #[test]
    fn a_world_of_two() {
        let mut w = World::new(&[(AIR, true), (STUDIO, true)]);
        assert!(w.until(20, &[STUDIO]).is_some());
        // It says it leaves: the other fetches at once; back, it takes the account again once settled.
        w.run(60);
        w.sleep(1, true);
        assert!(w.until(3, &[AIR]).is_some());
        w.run(3600);
        assert_eq!(w.leading(), [AIR]);
        w.wake(1);
        assert_eq!(w.until(60, &[STUDIO]), Some(31));
        w.run(120);
        assert_eq!(w.leading(), [STUDIO]);
        // It sleeps without a word: after ninety seconds.
        w.sleep(1, false);
        assert!(w.until(95, &[AIR]).is_some_and(|n| n >= 89));
        w.wake(1);
        // Thirty seconds to settle, and one for the other to hear of it.
        assert_eq!(w.until(60, &[STUDIO]), Some(31));
    }
    #[test]
    fn a_world_where_the_first_restarts_after_the_other_took_over() {
        let mut w = World::new(&[(AIR, true), (STUDIO, true)]);
        assert!(w.until(20, &[STUDIO]).is_some());
        w.run(60);
        w.sleep(1, false);
        assert!(w.until(95, &[AIR]).is_some());
        w.run(30);
        // Started again: it remembers its own term, the other is past it.
        w.wake(1);
        w.run(3);
        assert_eq!(w.leading(), [AIR]);
        assert!(w.until(60, &[STUDIO]).is_some());
        w.run(120);
        assert_eq!(w.leading(), [STUDIO]);
        let terms: Vec<u64> = w.all.iter().map(|o| o.claim().term).collect();
        assert_eq!(terms[0], terms[1]);
        assert!(w.all.iter().all(|o| {
            o.led
                .as_ref()
                .is_some_and(|l| l.server == STUDIO && l.term == terms[0])
        }));
    }
    #[test]
    fn a_world_parted_and_healed() {
        let mut w = World::new(&[(AIR, true), (STUDIO, true)]);
        w.run(60);
        w.cut.push((0, 1));
        assert!(w.until(120, &[AIR, STUDIO]).is_some());
        w.run(600);
        w.cut.clear();
        // They hear each other: the one placed lower yields, at once, and for good.
        assert!(w.until(3, &[STUDIO]).is_some());
        w.run(600);
        assert_eq!(w.leading(), [STUDIO]);
        let terms: Vec<u64> = w.all.iter().map(|o| o.claim().term).collect();
        assert_eq!(terms[0], terms[1]);
    }
    #[test]
    fn a_world_of_three_parted_in_part() {
        let mut w = World::new(&[(AIR, true), (STUDIO, true), (PRO, true)]);
        w.run(60);
        assert_eq!(w.leading(), [STUDIO]);
        // Only the Air and the Studio can't reach each other: both may lead, and nobody flaps.
        w.cut.push((0, 1));
        w.run(300);
        let before: Vec<u64> = w.all.iter().map(|o| o.claim().term).collect();
        w.run(300);
        let after: Vec<u64> = w.all.iter().map(|o| o.claim().term).collect();
        assert_eq!(before, after);
        assert!(w.leading().contains(&STUDIO));
        w.cut.clear();
        assert!(w.until(5, &[STUDIO]).is_some());
        // Both others are there when it goes: the Air alone takes it, after a word and without one.
        w.sleep(1, true);
        assert!(w.until(5, &[AIR]).is_some());
        w.run(30);
        assert_eq!(w.leading(), [AIR]);
    }
    #[test]
    fn a_world_where_one_has_no_sign_in() {
        let mut w = World::new(&[(AIR, false), (STUDIO, true)]);
        w.run(60);
        assert_eq!(w.leading(), [STUDIO]);
        w.sleep(1, true);
        w.run(3600);
        assert!(w.leading().is_empty());
        w.wake(1);
        assert!(w.until(20, &[STUDIO]).is_some());
    }
    #[test]
    fn a_world_that_all_sleeps_at_once() {
        let mut w = World::new(&[(AIR, true), (STUDIO, true), (PRO, true)]);
        w.run(60);
        for i in 0..3 {
            w.sleep(i, false);
        }
        w.now += 8 * 3600;
        for i in 0..3 {
            w.wake(i);
        }
        assert!(w.until(20, &[STUDIO]).is_some());
        w.run(200);
        assert_eq!(w.leading(), [STUDIO]);
    }
    #[test]
    fn only_one_that_could_lead_is_placed() {
        // The live run: the Studio led; the Air joined, placed first (no kinds known, the lower id),
        // and can't reach the provider.
        let studio = claim(STUDIO, Role::Lead, 1);
        let at_studio = [other(STUDIO, Some(&studio), s(0), s(0))];
        let air = Own {
            kind: None,
            reached: false,
            ..own(AIR)
        };
        assert_eq!(decide(&air, &at_studio, None), follow(STUDIO, 1));
        // Had it taken the account, it gives it up as soon as it hears the Studio.
        assert_eq!(
            decide(
                &Own {
                    leads: Some(1),
                    ..air
                },
                &at_studio,
                None
            ),
            follow(STUDIO, 1)
        );
        // The Studio goes on, whatever the Air says: it couldn't lead.
        let air_leads = Claim {
            ready: false,
            ..claim(AIR, Role::Lead, 1)
        };
        let studio_leads = Own {
            kind: None,
            leads: Some(1),
            ..own(STUDIO)
        };
        assert_eq!(
            decide(
                &studio_leads,
                &[other(AIR, Some(&air_leads), s(0), s(0))],
                None
            ),
            lead(2)
        );
        // Nor does one that hasn't applied the lead's feed to its head, or has just joined (its own
        // mail is the others' to lead): it follows, and leads nothing on its own.
        let l = led(STUDIO, 1);
        assert_eq!(
            decide(
                &Own {
                    kind: None,
                    led: Some(&l),
                    copy: Some((STUDIO, 9)),
                    fed: false,
                    ..own(AIR)
                },
                &at_studio,
                None
            ),
            follow(STUDIO, 1)
        );
        assert_eq!(
            decide(
                &Own {
                    kind: None,
                    fed: false,
                    awake: s(1),
                    listening: true,
                    ..own(AIR)
                },
                &at_studio,
                None
            ),
            follow(STUDIO, 1)
        );
        // Once it could, in step and settled: the Studio still keeps it, as the id alone moves nothing.
        assert_eq!(
            decide(
                &Own {
                    kind: None,
                    led: Some(&l),
                    copy: Some((STUDIO, 10)),
                    ..own(AIR)
                },
                &at_studio,
                None
            ),
            follow(STUDIO, 1)
        );
        // A lead that couldn't lead (signed out of nothing, but not reached since its wake) is taken
        // from by one that could, wherever it is placed.
        let air_cant = Claim {
            ready: false,
            ..claim(AIR, Role::Lead, 3)
        };
        let l = led(AIR, 3);
        assert_eq!(
            decide(
                &Own {
                    kind: None,
                    led: Some(&l),
                    copy: Some((AIR, 10)),
                    ..own(STUDIO)
                },
                &[other(AIR, Some(&air_cant), s(0), s(0))],
                None
            ),
            lead(4)
        );
    }
    #[test]
    fn a_world_joined_by_one_that_cannot_reach_the_provider() {
        // The Air is placed before the Pro (both portable, the lower id) but can't reach the provider.
        let mut w = World::new(&[(AIR, true), (PRO, true)]);
        w.all[0].reaches = false;
        w.run(60);
        assert_eq!(w.leading(), [PRO]);
        w.run(3600);
        assert_eq!(w.leading(), [PRO]);
        // It reaches it: placed first by its id alone, so the Pro keeps the account for good.
        w.all[0].reaches = true;
        w.run(3600);
        assert_eq!(w.leading(), [PRO]);
        // A desktop that reaches it, in step and settled long since, takes it from the portable.
        let mut w = World::new(&[(STUDIO, true), (PRO, true)]);
        w.all[0].reaches = false;
        w.run(3600);
        assert_eq!(w.leading(), [PRO]);
        w.all[0].reaches = true;
        assert_eq!(w.until(5, &[STUDIO]), Some(1));
    }
    #[test]
    fn a_world_where_one_joins_the_lead() {
        // The Pro leads alone; the Air, placed first, joins its list with mail of its own.
        let mut w = World::new(&[(AIR, true), (PRO, true)]);
        w.all[0].asleep = true;
        w.run(60);
        assert_eq!(w.leading(), [PRO]);
        w.all[0].joined = Some(w.all[0].mono);
        w.wake(0);
        // The Pro keeps it through the join and after: the Air is placed first by its id alone.
        w.run(3600);
        assert_eq!(w.leading(), [PRO]);
        // A desktop that joins takes it once in step and settled.
        let mut w = World::new(&[(STUDIO, true), (PRO, true)]);
        w.all[0].asleep = true;
        w.run(60);
        assert_eq!(w.leading(), [PRO]);
        w.all[0].joined = Some(w.all[0].mono);
        w.wake(0);
        let n = w.until(60, &[STUDIO]);
        assert!(n.is_some_and(|n| n >= 30), "{n:?}");
        w.run(600);
        assert_eq!(w.leading(), [STUDIO]);
    }
}
