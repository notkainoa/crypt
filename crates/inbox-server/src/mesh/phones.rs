//! Connecting a phone from the app: a code the Mac's window shows, a phone that asks with it at the
//! private listener, and the person's yes on the Mac.
//!
//! The code carries this server's key (its SHA-256), so a phone speaks to this Mac or to nobody, and
//! needs no web certificate. It is good once. Whoever has it may only ask: nothing is given before
//! the person has compared six digits, made from both keys and from nonces neither side could choose
//! after seeing the other's, and said yes. For that the phone first says only what its nonce comes to
//! (`inbox_mesh::commitment`), and shows the nonce once it has this Mac's: whoever stands between the
//! two has chosen all of theirs before either sum is known. The person is asked only then. What the yes gives is the phone's own key a place in the
//! list; no token passes here. The phone then signs in by that key, as any device does
//! (/auth/key/session).
//!
//! The listener is there while a code lives or a phone waits, for as long as a phone is connected, and
//! after it was signed out until it has heard so: it takes its copy of the mail off then, and one that
//! finds nobody here would only think that this Mac is asleep.
//! Codes, digits and what a phone waits with are in memory only, and never in the log.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::{delete, get, post};
use inbox_api::connect;
use inbox_mesh::{PublicKey, ServerId, commitment, confirm_code};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::reach::{self, Power, Tailscale};
use super::routes::{base64, key_text, unbase64};
use super::{AddRefused, Core, Place, digest, random};
use crate::pairing::same;
use crate::auth::{Basis, SessionKind};
use crate::http::{self, Arrival, Served, empty, error, json};

/// How long a code may be used; and how long the one before it still may, once there is a newer.
const LIVE: Duration = Duration::from_secs(300);
const OVERLAP: Duration = Duration::from_secs(20);
/// How long a phone may take to show its nonce, once it has this Mac's.
const OPEN: Duration = Duration::from_secs(20);
/// After the password was used for a new device and nobody said yes, it asks nobody for this long.
const REST: Duration = Duration::from_secs(5 * 60);
/// How long the person has to answer, and how long the phone can read what they said.
const ANSWER: Duration = Duration::from_secs(120);
const SAID: Duration = Duration::from_secs(30);
/// How long one that comes the old way (a link at a proxy's or the tunnel's address, or the password)
/// is kept waiting for the person: the phone's own request gives up after 20 s.
const OLD_WAIT: Duration = Duration::from_secs(18);
/// A phone's long poll: shorter than a connection that isn't signed in may stay.
const POLL: Duration = Duration::from_secs(20);
/// What the system says of itself is asked again after this long, while the page is open.
const FACTS: Duration = Duration::from_secs(4);
/// How long the app's own long poll waits for a phone to ask: under its call's own limit (local::WAIT).
const LISTEN: Duration = Duration::from_secs(10);
/// How long the listener may take to be there.
const BIND: Duration = Duration::from_secs(5);
/// The largest body, and how long it may take.
const SMALL: usize = 8 * 1024;
const WAIT: Duration = Duration::from_secs(10);
/// How long one that was signed out is waited for, and how long it may ask again once it was told (it
/// asks twice before it believes it).
const FAREWELL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const TOLD_MS: i64 = 24 * 60 * 60 * 1000;
/// The most phones remembered for that.
const CAME: usize = 100;
/// The person's choices for this, and who came this way, in the profile.
const FILE: &str = "phone.json";

/// What goes on, for the one page that shows it.
pub struct Phones {
    state: Mutex<Now>,
    changed: watch::Sender<u64>,
    facts: tokio::sync::Mutex<Option<(Instant, Tailscale, Power)>>,
    /// FILE, once it was read.
    kept: Mutex<Option<Choices>>,
}

#[derive(Default)]
struct Now {
    codes: Vec<Code>,
    asking: Option<Asking>,
    /// The phone the last code let in.
    just: Option<String>,
    /// Until when the password asks nobody.
    rests: Option<Instant>,
    /// How often everything was closed: a yes that was being carried out meanwhile comes to nothing.
    closes: u64,
}

struct Code {
    code: String,
    until: Instant,
    basis: Basis,
}

struct Asking {
    /// What the phone waits with: 16 random bytes only it was told.
    id: String,
    /// What the Mac's own page names it by: not `id`, which stays the phone's.
    shown: String,
    name: String,
    model: Option<String>,
    /// The key it is let in by; None for one that came the old way, whose own request waits.
    key: Option<PublicKey>,
    /// Empty for one that came the old way: it can show none.
    digits: String,
    /// What the phone's nonce has to come to, and this Mac's own: until the phone has shown it.
    opening: Option<([u8; 32], [u8; 32])>,
    basis: Basis,
    until: Instant,
    word: Word,
}

/// Where a phone that asked stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Word {
    /// The phone hasn't shown its nonce: nobody is asked yet.
    Opening,
    Waiting,
    /// The person said yes, and it is being done: still waiting, to the phone.
    #[serde(rename = "waiting")]
    Deciding,
    Allowed,
    Refused,
    Expired,
    /// The person said yes, and it couldn't be done.
    Failed,
    /// The same, and why: too many devices are connected here. A phone that doesn't know the word reads
    /// the sentence beside it.
    #[serde(rename = "failed")]
    Full,
    /// So too, and the page lists what the person's other Macs connected besides.
    #[serde(rename = "failed")]
    FullHere,
    /// Or too many were disconnected.
    #[serde(rename = "failed")]
    Marks,
    /// Or the list the Macs share has no room, whoever filled it.
    #[serde(rename = "failed")]
    NoRoom,
}

/// What the person said of a device that comes the old way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Person {
    Yes,
    No,
    /// Nothing, in time.
    Nothing,
    /// Another is being asked about.
    Busy,
    /// Nobody was asked: the last one with the password wasn't let in just now.
    Rests,
}

impl Word {
    /// Not at its end: no other may ask.
    fn live(self) -> bool {
        matches!(self, Word::Opening | Word::Waiting | Word::Deciding)
    }
}

impl Default for Phones {
    fn default() -> Phones {
        Phones { state: Mutex::default(), changed: watch::channel(0).0, facts: tokio::sync::Mutex::default(), kept: Mutex::default() }
    }
}

impl Phones {
    /// What there is now, with what ran out put away.
    fn lock(&self) -> MutexGuard<'_, Now> {
        let mut now = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let at = Instant::now();
        now.codes.retain(|c| c.until > at);
        let mut over = false;
        if let Some(asking) = &mut now.asking
            && asking.until <= at
        {
            if matches!(asking.word, Word::Opening | Word::Waiting) {
                asking.word = Word::Expired;
                asking.until = at + SAID;
            } else {
                over = true;
            }
        }
        if over {
            now.asking = None;
        }
        now
    }

    fn say(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    /// Whether a phone may ask, or waits to hear: the listener is there for it.
    pub fn open(&self) -> bool {
        let now = self.lock();
        !now.codes.is_empty() || now.asking.as_ref().is_some_and(|a| a.key.is_some())
    }

    /// A new code; None while a phone waits for the person's answer, or without a random source. The
    /// one before it lives on a moment, for whoever scanned it just now.
    fn issue(&self, basis: Basis) -> Option<String> {
        let code = base64(&random::<16>()?);
        let mut now = self.lock();
        if now.asking.as_ref().is_some_and(|a| a.word.live()) {
            return None;
        }
        let at = Instant::now();
        // The newest and the one before it: never more.
        if now.codes.len() > 1 {
            now.codes.remove(0);
        }
        for old in &mut now.codes {
            old.until = old.until.min(at + OVERLAP);
        }
        now.codes.push(Code { code: code.clone(), until: at + LIVE, basis });
        now.just = None;
        Some(code)
    }

    /// The page is closed, or the password changed: no code lives, and a phone that waits is refused.
    pub fn close(&self) {
        {
            let mut now = self.lock();
            now.codes.clear();
            now.just = None;
            now.closes += 1;
            if let Some(asking) = &mut now.asking
                && matches!(asking.word, Word::Opening | Word::Waiting)
            {
                asking.word = Word::Refused;
                asking.until = Instant::now() + SAID;
            }
        }
        self.say();
    }

    /// Whether a code could be used now. It isn't spent.
    fn known(&self, code: &str) -> bool {
        crate::pairing::well_formed(code) && self.lock().codes.iter().any(|c| same(&c.code, code))
    }

    /// Spends a code, and every other with it: one phone asks at a time.
    fn ask(&self, code: &str, asked: impl FnOnce(Basis) -> Asking) -> bool {
        {
            let mut now = self.lock();
            if now.asking.as_ref().is_some_and(|a| a.word.live()) {
                return false;
            }
            let Some(at) = now.codes.iter().position(|c| same(&c.code, code)) else { return false };
            let spent = now.codes.swap_remove(at);
            now.codes.clear();
            now.asking = Some(asked(spent.basis));
        }
        self.say();
        true
    }

    /// Whether one is being asked about, or about to be.
    pub fn busy(&self) -> bool {
        self.lock().asking.as_ref().is_some_and(|a| a.word.live())
    }

    /// Asks the person about a device that comes the old way, and waits for the answer.
    /// `password`: that is all it has. Whoever has it can come back at once, so after a no, silence or a
    /// request that was dropped it asks nobody for REST. (A code is made on this Mac each time.)
    pub async fn ask_person(&self, name: &str, basis: &Basis, password: bool) -> Person {
        let (Some(id), Some(shown)) = (random::<16>(), random::<16>()) else { return Person::Busy };
        let id = base64(&id);
        {
            let mut now = self.lock();
            if now.asking.as_ref().is_some_and(|a| a.word.live()) {
                return Person::Busy;
            }
            if password {
                if now.rests.is_some_and(|until| until > Instant::now()) {
                    return Person::Rests;
                }
                now.rests = Some(Instant::now() + REST);
            }
            now.just = None;
            now.asking = Some(Asking { id: id.clone(), shown: base64(&shown), name: reach::clean(name), model: None, key: None, digits: String::new(), opening: None, basis: basis.clone(), until: Instant::now() + OLD_WAIT, word: Word::Waiting });
        }
        let mut changed = self.changed.subscribe();
        self.say();
        let until = tokio::time::Instant::now() + OLD_WAIT;
        loop {
            match self.word(&id) {
                Some(word) if word.live() => {}
                Some(Word::Allowed) => {
                    // Only a yes to the password itself: one to a link says nothing of who has that.
                    if password {
                        self.lock().rests = None;
                    }
                    return Person::Yes;
                }
                Some(Word::Refused) => return Person::No,
                _ => return Person::Nothing,
            }
            // At the end of its time `word` says so: a yes that comes later finds nothing waiting.
            let _woken = tokio::time::timeout_at(until, changed.changed()).await;
        }
    }

    /// The password is another: nobody was turned down with it.
    pub fn new_password(&self) {
        self.lock().rests = None;
        self.close();
    }

    /// One that came the old way is in.
    pub fn came(&self, device: &str) {
        self.lock().just = Some(device.to_owned());
        self.say();
    }

    /// The phone shows its nonce, once: whether it is the one it promised. None when that one isn't
    /// about to.
    fn open_nonce(&self, id: &str, nonce: Option<&[u8; 32]>, mine: Option<&PublicKey>) -> Option<bool> {
        let mut now = self.lock();
        let asking = now.asking.as_mut().filter(|a| same(&a.id, id) && a.word == Word::Opening)?;
        let digits = (|| {
            let ((promised, ours), key, nonce) = (asking.opening.take()?, asking.key?, nonce?);
            (commitment(&key, nonce).ok()? == promised).then_some(())?;
            confirm_code((&key, nonce), (mine?, &ours)).ok()
        })();
        let good = digits.is_some();
        (asking.digits, asking.word) = (digits.unwrap_or_default(), if good { Word::Waiting } else { Word::Failed });
        asking.until = Instant::now() + if good { ANSWER } else { SAID };
        Some(good)
    }

    /// What the one that waits says it is: its model, or its name.
    fn who(&self, id: &str) -> String {
        self.lock().asking.as_ref().filter(|a| same(&a.id, id)).map(|a| a.model.clone().unwrap_or_else(|| a.name.clone())).unwrap_or_default()
    }

    fn word(&self, id: &str) -> Option<Word> {
        self.lock().asking.as_ref().filter(|a| same(&a.id, id)).map(|a| a.word)
    }
}

impl Core {
    /// Lets the phone in that waits, or sends it away. None when that one isn't waiting any more.
    fn answer_phone(self: &Arc<Self>, served: &Served, shown: &str, allow: bool) -> Option<Word> {
        let (id, name, model, key, basis, closes) = {
            let mut now = self.phones.lock();
            let closes = now.closes;
            let asking = now.asking.as_mut().filter(|a| same(&a.shown, shown) && a.word == Word::Waiting)?;
            // Answered from here, whatever comes of it: a second press finds nothing waiting.
            asking.word = if allow { Word::Deciding } else { Word::Refused };
            asking.until = Instant::now() + SAID;
            (asking.id.clone(), asking.name.clone(), asking.model.clone(), asking.key, asking.basis.clone(), closes)
        };
        // One that came the old way is let in by its own request, which waits for this.
        if allow && key.is_none() {
            let mut now = self.phones.lock();
            if let Some(asking) = now.asking.as_mut().filter(|a| same(&a.id, &id)) {
                asking.word = Word::Allowed;
            }
        }
        if allow && let Some(key) = key {
            let done = self.let_in(served, &name, model, key, &basis, closes);
            let mut now = self.phones.lock();
            if let Some(asking) = now.asking.as_mut().filter(|a| same(&a.id, &id)) {
                asking.word = done.err().unwrap_or(Word::Allowed);
            }
            if done.is_ok() {
                now.just = Some(inbox_mesh::device_id(&key));
            }
        }
        let word = self.phones.word(&id);
        self.phones.say();
        self.nudge.notify_one();
        word
    }

    /// The phone is one of this server's devices, by its key; or why it can't be, and then nothing is kept.
    /// `closes`: as it was when the person said yes.
    fn let_in(self: &Arc<Self>, served: &Served, name: &str, model: Option<String>, key: PublicKey, basis: &Basis, closes: u64) -> Result<(), Word> {
        // First of all: a session takes the oldest one's place when there are many, and that one's key with
        // it. Nobody goes for a phone that can't stay.
        self.may_add(name, key).map_err(|why| self.why(why))?;
        let id = inbox_mesh::device_id(&key);
        // One that is connected already stays so, whatever comes of this: signed out, it would be told
        // that it was removed, and take its mail off.
        let before = self.device(&id).is_some();
        // Its token goes nowhere: the phone signs in by its key.
        let who = model.clone().unwrap_or_else(|| name.to_owned());
        let Ok(Some(session)) = served.auth.issue_phone(&id, &key.text(), name, model.unwrap_or_default(), basis) else { return Err(Word::Failed) };
        self.devices_gone(&session.gone);
        let kept = self.add_device(name, key);
        // First its session, then its key, then this look: whoever signed it out in between took the
        // session away and is seen here; whoever does from now on finds both. The same for all phones off.
        let there = self.still_there(served, &id, Some(session.device.created_ms), before);
        let closed = self.phones.lock().closes != closes;
        if kept.is_ok() && there && !closed {
            let _best_effort = self.choose(|c| {
                c.came.retain(|p| p.id != id);
                if c.came.len() >= CAME {
                    c.came.remove(0);
                }
                c.came.push(Came { id: id.clone(), who, out_ms: None, told_ms: None });
            });
            return Ok(());
        }
        // What this yes added goes; what was there before stays, unless it was signed out meanwhile.
        if !before || self.device(&id).is_none() {
            self.sign_out(served, &id);
        }
        Err(kept.err().map_or(Word::Failed, |why| self.why(why)))
    }

    /// What the person is told of a key that isn't taken.
    fn why(&self, refused: AddRefused) -> Word {
        match refused {
            AddRefused::Full if self.with(|own| own.alone()) == Some(false) => Word::FullHere,
            AddRefused::Full => Word::Full,
            AddRefused::Marks => Word::Marks,
            AddRefused::NoRoom => Word::NoRoom,
            _ => Word::Failed,
        }
    }

    /// The link the code is drawn from, while this server can be reached.
    fn phone_link(&self, code: &str) -> Option<String> {
        let key = self.with(|own| digest(&own.identity.public().0))?;
        let at = self.phone_addresses();
        (!at.is_empty()).then(|| format!("aplos://pair?v=1&k={key}&c={code}&a={}", at.join(",")))
    }

    /// Where a phone may find this server.
    fn phone_addresses(&self) -> Vec<String> {
        for_phones(&self.place, &self.bound.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// Waits until the listener is there.
    async fn phone_listener(&self) -> bool {
        let mut binding = self.binding.subscribe();
        self.nudge.notify_one();
        let bound = async {
            while self.phone_addresses().is_empty() {
                if binding.changed().await.is_err() {
                    return;
                }
            }
        };
        let _in_time = tokio::time::timeout(BIND, bound).await;
        !self.phone_addresses().is_empty()
    }

    async fn phone_facts(&self) -> (Tailscale, Power) {
        let mut kept = self.phones.facts.lock().await;
        if let Some((at, net, power)) = &*kept
            && at.elapsed() < FACTS
        {
            return (net.clone(), *power);
        }
        let (net, power) = tokio::join!(self.place.tailscale(), self.place.power());
        *kept = Some((Instant::now(), net.clone(), power));
        (net, power)
    }

    fn choices(&self) -> Choices {
        let mut kept = self.phones.kept.lock().unwrap_or_else(|p| p.into_inner());
        kept.get_or_insert_with(|| self.read_choices()).clone()
    }

    fn read_choices(&self) -> Choices {
        let read = super::read_private(&self.profile.join(FILE), 64 * 1024).ok().flatten();
        read.and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    /// Changes them, in force at once; whether that could be written.
    fn choose(&self, change: impl FnOnce(&mut Choices)) -> bool {
        let written = {
            let mut kept = self.phones.kept.lock().unwrap_or_else(|p| p.into_inner());
            let choices = kept.get_or_insert_with(|| self.read_choices());
            change(choices);
            serde_json::to_vec(choices).ok().is_some_and(|bytes| super::write_private(&self.profile, FILE, &bytes).is_ok())
        };
        self.phones.say();
        written
    }

    /// Whether one that came this way was signed out and may not know it yet.
    pub fn farewell(&self) -> bool {
        let came = self.choices().came;
        if came.is_empty() {
            return false;
        }
        let now = super::now_ms();
        let still = |at: Option<i64>, within: i64| at.is_none_or(|at| now.saturating_sub(at) < within);
        self.with(|own| came.iter().any(|p| own.list.removed(&p.id) && still(p.out_ms, FAREWELL_MS) && still(p.told_ms, TOLD_MS))) == Some(true)
    }

    /// Writes down when one was signed out: the list keeps of it only that it's gone.
    fn note_out(&self) {
        let out: Vec<String> = self.choices().came.into_iter().filter(|p| p.out_ms.is_none()).map(|p| p.id).collect();
        let out: Vec<String> = self.with(|own| out.into_iter().filter(|id| own.list.removed(id)).collect()).unwrap_or_default();
        if !out.is_empty() {
            let _best_effort = self.choose(|c| {
                for phone in c.came.iter_mut().filter(|p| out.contains(&p.id)) {
                    phone.out_ms = Some(super::now_ms());
                }
            });
        }
    }

    /// What one that came this way said it was: its model, or its name; "" for any other.
    pub fn phone_was(&self, id: &str) -> String {
        self.choices().came.into_iter().find(|p| p.id == id).map(|p| p.who).unwrap_or_default()
    }

    /// One that was signed out is being told so.
    pub fn told(&self, id: &str) {
        if self.choices().came.iter().any(|p| p.id == id && p.told_ms.is_none()) {
            let _best_effort = self.choose(|c| {
                for phone in c.came.iter_mut().filter(|p| p.id == id) {
                    phone.told_ms = Some(super::now_ms());
                }
            });
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Choices {
    /// Stay awake for the phones while plugged in.
    #[serde(default)]
    keep_awake: bool,
    /// The phones let in here, oldest first.
    #[serde(default)]
    came: Vec<Came>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Came {
    id: String,
    /// Its model, or its name.
    #[serde(default)]
    who: String,
    /// When it was signed out.
    #[serde(default)]
    out_ms: Option<i64>,
    /// When it was first told that it was signed out.
    #[serde(default)]
    told_ms: Option<i64>,
}

/// What goes on for the phones besides requests. Writes down when one was signed out, and keeps this
/// Mac from falling asleep by itself while it is plugged in, a phone is connected and the
/// person switched that on. The system's own command does it (`caffeinate -s`: "valid only when system
/// is running on AC power"), and ends with this process. A closed lid may put it to sleep all the same.
pub async fn look_after(core: Arc<Core>) {
    let mut changed = core.changed.subscribe();
    let mut said = core.phones.changed.subscribe();
    let mut awake: Option<tokio::process::Child> = None;
    loop {
        core.note_out();
        let wanted = core.place.is_system() && cfg!(target_os = "macos") && core.choices().keep_awake && core.with(|own| own.list.devices().iter().any(|d| d.removed_ms.is_none())) == Some(true);
        if awake.as_mut().is_some_and(|child| !matches!(child.try_wait(), Ok(None))) {
            awake = None;
        }
        if !wanted {
            // Ends it: kill_on_drop.
            awake = None;
        } else if awake.is_none() {
            let mut command = tokio::process::Command::new("/usr/bin/caffeinate");
            command.args(["-s", "-w", &std::process::id().to_string()]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).kill_on_drop(true);
            awake = command.spawn().ok();
        }
        tokio::select! {
            r = changed.changed() => if r.is_err() { return },
            r = said.changed() => if r.is_err() { return },
            () = tokio::time::sleep(Duration::from_secs(60)), if wanted => {}
        }
    }
}

// The app's own calls.

/// /api/phone and what is under it: this computer's own programs' alone.
pub fn api() -> Router<Arc<Served>> {
    Router::new()
        .route("/api/phone", get(status).put(choose).delete(all_off))
        .route("/api/phone/old_way", delete(old_way_off))
        .route("/api/phone/code", post(code_new).delete(code_end))
        .route("/api/phone/asking", get(asked))
        .route("/api/phone/asking/{id}", post(answer))
}

#[derive(Serialize)]
struct Status {
    tailscale: &'static str,
    /// Whose Tailscale this Mac is on, to compare with the phone's.
    tailscale_account: Option<String>,
    /// Whether an iPhone or iPad of the same person is there: "none", "offline" or "online".
    tailscale_iphone: Option<&'static str>,
    reach: Vec<&'static str>,
    code: Option<CodeSaid>,
    asking: Option<AskingSaid>,
    just_connected: Option<String>,
    phones: Vec<PhoneSaid>,
    old_way: Option<OldWay>,
    mac: MacSaid,
    trouble: Option<&'static str>,
}

/// The address the script set up, for as long as there is one.
#[derive(Serialize)]
struct OldWay {
    /// The devices that came by a link or the password: what goes with it, if the person says so.
    devices: Vec<String>,
    /// A phone connected the new way has been here with its key, so nobody is locked out.
    ready: bool,
}

#[derive(Serialize)]
struct CodeSaid {
    link: String,
    expires_in: u64,
}

#[derive(Serialize)]
struct AskingSaid {
    id: String,
    name: String,
    model: Option<String>,
    digits: String,
    expires_in: u64,
    /// It came by a link or the password, and shows no digits.
    old_way: bool,
}

#[derive(Serialize)]
struct PhoneSaid {
    id: String,
    name: String,
    model: Option<String>,
    connected: bool,
    seen_ms: u64,
    added_ms: u64,
    /// Connected before there was this page: by a link, at an address a proxy serves.
    old_way: bool,
    /// It signed in at this computer's own address, and is let in at that alone: the app itself, or
    /// another program here.
    here: bool,
}

#[derive(Serialize)]
struct MacSaid {
    portable: bool,
    on_battery: bool,
    /// None when the system doesn't say.
    sleeps_when_closed: Option<bool>,
    keep_awake: bool,
}

impl AskingSaid {
    /// The one that waits for the person's answer, if one does.
    fn of(phones: &Phones) -> Option<AskingSaid> {
        let now = phones.lock();
        let asking = now.asking.as_ref().filter(|a| a.word == Word::Waiting);
        asking.map(|a| AskingSaid { id: a.shown.clone(), name: a.name.clone(), model: a.model.clone(), digits: a.digits.clone(), expires_in: left(a.until), old_way: a.key.is_none() })
    }
}

fn left(until: Instant) -> u64 {
    until.saturating_duration_since(Instant::now()).as_secs()
}

async fn said(served: &Served) -> Status {
    let core = &served.mesh;
    let (net, power) = core.phone_facts().await;
    let live = core.phones.lock().codes.last().map(|c| (c.code.clone(), left(c.until)));
    let code = live.and_then(|(code, expires_in)| core.phone_link(&code).map(|link| CodeSaid { link, expires_in }));
    let asking = AskingSaid::of(&core.phones);
    let just_connected = core.phones.lock().just.clone();
    let open = served.streams.devices();
    // Everything from elsewhere that can read the mail now, whatever it is and however it came: one that
    // isn't named can't be disconnected. This computer's own programs that keep a session are named as
    // such (`here`): a plain forward to this address looks like one of them. Not its browsers, whose
    // session is a day's and good at this address alone, nor a session that is over (one with a key can
    // begin another).
    let now_s = u64::try_from(super::now_ms() / 1000).unwrap_or(0);
    let elsewhere = |d: &crate::auth::Device| d.kind != SessionKind::LoopbackCookie && (d.key.is_some() || d.expires_s > now_s);
    let here = served.auth.devices();
    let known: std::collections::BTreeSet<String> = here.iter().map(|d| d.id.clone()).collect();
    let mut phones: Vec<PhoneSaid> = here.into_iter().filter(elsewhere).map(|d| PhoneSaid { here: d.here, connected: open.contains(&d.id), old_way: d.phone.is_none() && !d.by_key && !d.here, model: d.phone.filter(|m| !m.is_empty()), id: d.id, name: d.name, seen_ms: d.seen_ms, added_ms: d.created_ms }).collect();
    // And what another of the person's Macs connected: it can sign in here by its key whenever it likes.
    let listed = core.with(|own| own.list.devices().iter().filter(|d| d.removed_ms.is_none() && !known.contains(&d.id)).map(|d| (d.id.clone(), d.name.clone(), d.added_ms)).collect::<Vec<_>>()).unwrap_or_default();
    phones.extend(listed.into_iter().map(|(id, name, added)| PhoneSaid { here: false, id, name, model: None, connected: false, seen_ms: 0, added_ms: u64::try_from(added).unwrap_or(0), old_way: false }));
    let old_way = served.auth.allowed_hosts().iter().any(|h| tailscale_name(h)).then(|| OldWay { devices: phones.iter().filter(|p| p.old_way).map(|p| p.id.clone()).collect(), ready: new_way_used(served) });
    let tailnet = net.state == "on" && core.reach().is_some_and(|r| r.tailnet);
    Status {
        tailscale: net.state,
        tailscale_account: net.account,
        tailscale_iphone: net.phone,
        reach: if tailnet { vec!["tailnet"] } else { vec![] },
        code,
        asking,
        just_connected,
        phones,
        old_way,
        mac: MacSaid { portable: core.computer.kind == inbox_mesh::Kind::Portable, on_battery: power.on_battery, sleeps_when_closed: power.sleeps_when_closed, keep_awake: core.choices().keep_awake },
        trouble: if core.off().is_some() { Some("no_key") } else if !tailnet { Some("no_way") } else { None },
    }
}

async fn status(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    json(StatusCode::OK, &said(&served).await)
}

#[derive(Serialize)]
struct Question {
    asking: Option<AskingSaid>,
}

/// GET /api/phone/asking: whether a phone waits for the person's answer. At once when one does, else
/// as soon as one asks, or after LISTEN with none: for the app to hear of it wherever the person is,
/// without asking the system anything.
async fn asked(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let mut changed = served.mesh.phones.changed.subscribe();
    let until = tokio::time::Instant::now() + LISTEN;
    loop {
        let asking = AskingSaid::of(&served.mesh.phones);
        if asking.is_some() || !matches!(tokio::time::timeout_at(until, changed.changed()).await, Ok(Ok(()))) {
            return json(StatusCode::OK, &Question { asking });
        }
    }
}

async fn code_new(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    // Before the asker is checked, as /api/pair: a code rests on the password as it was.
    let basis = served.auth.basis();
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    if served.mesh.ready().is_err() {
        return error(StatusCode::CONFLICT, "no_key");
    }
    if served.mesh.phones.issue(basis).is_none() {
        return error(StatusCode::CONFLICT, "asking");
    }
    if !served.mesh.phone_listener().await {
        served.mesh.phones.close();
        served.mesh.nudge.notify_one();
        return error(StatusCode::CONFLICT, "no_way");
    }
    json(StatusCode::OK, &said(&served).await)
}

async fn code_end(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    served.mesh.phones.close();
    served.mesh.nudge.notify_one();
    empty(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Answered {
    allow: bool,
}

#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
async fn sent<T: serde::de::DeserializeOwned>(body: Body) -> Result<T, Response> {
    let bytes = http::read(body, SMALL, WAIT).await?;
    serde_json::from_slice(&bytes).map_err(|_| empty(StatusCode::BAD_REQUEST))
}

async fn answer(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, Path(id): Path<String>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let answered: Answered = match sent(body).await {
        Ok(answered) => answered,
        Err(response) => return response,
    };
    match served.mesh.answer_phone(&served, &id, answered.allow) {
        None => error(StatusCode::GONE, "gone"),
        Some(Word::Failed) => error(StatusCode::CONFLICT, "not_connected"),
        Some(Word::Full) => error(StatusCode::CONFLICT, "full"),
        Some(Word::FullHere) => error(StatusCode::CONFLICT, "full_here"),
        Some(Word::Marks) => error(StatusCode::CONFLICT, "marks"),
        Some(Word::NoRoom) => error(StatusCode::CONFLICT, "no_room"),
        Some(_) => json(StatusCode::OK, &said(&served).await),
    }
}

async fn choose(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let chosen: Chosen = match sent(body).await {
        Ok(chosen) => chosen,
        Err(response) => return response,
    };
    if !served.mesh.choose(|c| c.keep_awake = chosen.keep_awake) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "not_saved");
    }
    json(StatusCode::OK, &said(&served).await)
}

/// PUT /api/phone.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chosen {
    keep_awake: bool,
}

/// Every phone connected here goes, and the listener with the last of them, at once: off is off, so
/// one that isn't connected just now doesn't hear of it. Those that came the old
/// way stay: they are named one by one (DELETE /api/devices/{id}).
async fn all_off(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    served.mesh.phones.close();
    let mut kept = served.mesh.choose(|c| *c = Choices::default());
    for phone in served.auth.devices().into_iter().filter(|d| d.phone.is_some()) {
        let (gone, saved) = served.auth.revoke(&phone.id);
        served.push.signed_out(&gone, None);
        served.pairing.forget(&gone);
        served.mesh.devices_gone(&gone);
        kept &= saved.is_ok();
    }
    served.mesh.nudge.notify_one();
    if kept { empty(StatusCode::NO_CONTENT) } else { http::not_saved() }
}

fn tailscale_name(host: &str) -> bool {
    host.ends_with(".ts.net")
}

/// Whether a phone let in with the window's code has signed in by its key since. (Letting it in gives
/// it no token: any use after that is a sign-in of its own.)
fn new_way_used(served: &Served) -> bool {
    served.auth.devices().iter().any(|d| d.phone.is_some() && d.seen_ms > d.created_ms)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OldWayOff {
    /// The devices the person was shown, all of which go.
    devices: Vec<String>,
}

#[derive(Serialize)]
struct OldWayGone {
    /// Tailscale serves nothing of Aplos any more. False: its entry is still there and leads to
    /// nothing, since the name isn't answered to.
    address_gone: bool,
}

/// DELETE /api/phone/old_way: the person's yes to taking the old connection away. First the devices
/// that came that way, then the names a request may come for, last Tailscale's own entry, so that
/// nothing is reachable between the steps that wasn't before. Any other Tailscale serve entries stay untouched.
async fn old_way_off(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let asked: OldWayOff = match sent(body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    let now = said(&served).await;
    let Some(old) = now.old_way else { return error(StatusCode::NOT_FOUND, "none") };
    if !old.ready {
        return error(StatusCode::CONFLICT, "not_yet");
    }
    // Exactly what the person was shown: one that came meanwhile, or isn't of these, is asked about anew.
    let (mut shown, mut there) = (asked.devices, old.devices);
    shown.sort();
    shown.dedup();
    there.sort();
    if shown != there {
        return error(StatusCode::CONFLICT, "changed");
    }
    let mut kept = true;
    for id in &there {
        let (gone, saved) = served.auth.revoke(id);
        served.push.signed_out(&gone, None);
        served.pairing.forget(&gone);
        served.mesh.devices_gone(&gone);
        kept &= saved.is_ok();
    }
    let others: Vec<String> = served.auth.allowed_hosts().into_iter().filter(|h| !tailscale_name(h)).collect();
    kept &= served.auth.set_allowed_hosts(&others).is_ok();
    let address_gone = served.mesh.serve_no_more(served.port).await;
    if kept { json(StatusCode::OK, &OldWayGone { address_gone }) } else { http::not_saved() }
}

// The phone's, at the private listener alone (routes::listener).

/// The three paths a phone that isn't known yet may use.
pub fn is_path(path: &str) -> bool {
    matches!(path, "/auth/phone/ask" | "/auth/phone/open" | "/auth/phone/wait")
}

pub fn listener() -> Router<Arc<Served>> {
    Router::new().route("/auth/phone/ask", post(ask)).route("/auth/phone/open", post(open)).route("/auth/phone/wait", post(wait))
}

/// POST /auth/phone/ask. `key` is the phone's P-256 point, `commitment` what `inbox_mesh::commitment`
/// makes of it and the phone's 32 random bytes, `signature` its signature over
/// `inbox_mesh::pairing_proof` (all base64url).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    code: String,
    name: String,
    #[serde(default)]
    model: Option<String>,
    key: String,
    commitment: String,
    signature: String,
}

#[derive(Serialize)]
struct Asked {
    /// What to wait with: for this phone alone.
    id: String,
    /// This server's nonce: with it, both keys and the phone's own, the phone makes the six digits.
    nonce: String,
}

async fn ask(State(served): State<Arc<Served>>, headers: HeaderMap, body: Body) -> Response {
    let asked: Ask = match sent(body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    let gone = || http::error_words(StatusCode::GONE, "code", connect::CODE_OVER);
    // First, so that nothing else is said to somebody without a code.
    if !served.mesh.phones.known(&asked.code) {
        served.guard.serve_wait().await;
        return gone();
    }
    let promised: Option<[u8; 32]> = unbase64(&asked.commitment, 64).and_then(|n| n.try_into().ok());
    let (Some(key), Some(promised)) = (key_text(&asked.key), promised) else { return empty(StatusCode::BAD_REQUEST) };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let proof = served.mesh.id().zip(host).map(|(server, host)| inbox_mesh::pairing_proof(&ServerId(server), &asked.code, host));
    if !proof.zip(unbase64(&asked.signature, 128)).is_some_and(|(proof, signature)| inbox_mesh::verify(&key, &proof, &signature)) {
        served.guard.serve_wait().await;
        return error(StatusCode::UNAUTHORIZED, "signature");
    }
    // A key that was signed out is out for good, and a server's is no phone's: said before the code is spent.
    let who = asked.model.as_deref().unwrap_or(&asked.name);
    if served.mesh.was_removed(&inbox_mesh::device_id(&key)) {
        return http::error_words(StatusCode::CONFLICT, "key", &connect::said(connect::KEY, who));
    }
    if served.mesh.with(|own| own.identity.public() == key || own.list.server_for_key(&key).is_some()) != Some(false) {
        return http::error_words(StatusCode::CONFLICT, "key", &connect::said(connect::FAILED, who));
    }
    if served.mesh.phones.busy() {
        return http::error_words(StatusCode::CONFLICT, "busy", connect::BUSY);
    }
    let made = (|| {
        Some((random::<32>()?, base64(&random::<16>()?), base64(&random::<16>()?)))
    })();
    let Some((ours, id, shown)) = made else { return empty(StatusCode::INTERNAL_SERVER_ERROR) };
    let name = reach::clean(&asked.name);
    let model = asked.model.as_deref().filter(|m| !m.trim().is_empty()).map(reach::clean);
    let waits = id.clone();
    let took = served.mesh.phones.ask(&asked.code, |basis| Asking { id: waits, shown, name, model, key: Some(key), digits: String::new(), opening: Some((promised, ours)), basis, until: Instant::now() + OPEN, word: Word::Opening });
    if !took {
        return gone();
    }
    json(StatusCode::OK, &Asked { id, nonce: base64(&ours) })
}

/// POST /auth/phone/open: the phone's nonce, now that it has this Mac's.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    id: String,
    nonce: String,
}

#[derive(Serialize)]
struct Opened {
    expires_in: u64,
    /// What to say beside the digits.
    words: &'static str,
}

/// The person is asked from here. A nonce that isn't the one promised ends it: there is one try.
async fn open(State(served): State<Arc<Served>>, body: Body) -> Response {
    let sent: Open = match sent(body).await {
        Ok(sent) => sent,
        Err(response) => return response,
    };
    let nonce: Option<[u8; 32]> = unbase64(&sent.nonce, 64).and_then(|n| n.try_into().ok());
    let mine = served.mesh.with(|own| own.identity.public());
    let who = served.mesh.phones.who(&sent.id);
    let opened = served.mesh.phones.open_nonce(&sent.id, nonce.as_ref(), mine.as_ref());
    served.mesh.phones.say();
    match opened {
        Some(true) => json(StatusCode::OK, &Opened { expires_in: ANSWER.as_secs(), words: connect::WAITING }),
        Some(false) => http::error_words(StatusCode::BAD_REQUEST, "nonce", &connect::said(connect::FAILED, &who)),
        None => {
            served.guard.serve_wait().await;
            http::error_words(StatusCode::GONE, "gone", connect::RAN_OUT)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wait {
    id: String,
}

#[derive(Serialize)]
struct Heard {
    state: Word,
    /// For the person, as it is; none once it's in.
    #[serde(skip_serializing_if = "Option::is_none")]
    words: Option<String>,
}

impl Heard {
    /// `who`: the phone's model, or its name.
    fn of(state: Word, who: &str) -> Heard {
        let words = match state {
            Word::Opening | Word::Waiting | Word::Deciding => Some(connect::WAITING),
            Word::Allowed => None,
            Word::Refused => Some(connect::REFUSED),
            Word::Expired => Some(connect::RAN_OUT),
            Word::Failed => Some(connect::FAILED),
            Word::Full => Some(connect::FULL),
            Word::FullHere => Some(connect::FULL_HERE),
            Word::Marks => Some(connect::MARKS),
            Word::NoRoom => Some(connect::NO_ROOM),
        };
        Heard { state, words: words.map(|w| connect::said(w, who)) }
    }
}

/// How the one that asked stands: at once when the person has answered, else when they do, or after
/// POLL as it is.
async fn wait(State(served): State<Arc<Served>>, body: Body) -> Response {
    let waits: Wait = match sent(body).await {
        Ok(waits) => waits,
        Err(response) => return response,
    };
    let phones = &served.mesh.phones;
    let mut changed = phones.changed.subscribe();
    let until = tokio::time::Instant::now() + POLL;
    loop {
        match phones.word(&waits.id) {
            None => {
                served.guard.serve_wait().await;
                return http::error_words(StatusCode::GONE, "gone", connect::RAN_OUT);
            }
            Some(word) if word.live() => {}
            Some(state) => return json(StatusCode::OK, &Heard::of(state, &phones.who(&waits.id))),
        }
        match tokio::time::timeout_at(until, changed.changed()).await {
            Ok(Ok(())) => {}
            _ => return json(StatusCode::OK, &Heard::of(phones.word(&waits.id).unwrap_or(Word::Expired), &phones.who(&waits.id))),
        }
    }
}

/// Of the addresses listened on, those a code may name: the tailnet's. The local network's (Settings,
/// Servers) are for the other Macs only; a phone takes a code that names one for nobody's.
fn for_phones(place: &Place, bound: &[SocketAddr]) -> Vec<String> {
    bound.iter().filter(|at| place.via(at.ip()) == Some(inbox_api::mesh::Via::Tailnet)).map(ToString::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_names_no_address_of_the_local_network() {
        let at = |text: &str| -> SocketAddr { text.parse().unwrap_or_else(|_| panic!("{text}")) };
        let (home, tailnet) = (at("192.168.1.9:49741"), at("100.64.0.1:49741"));
        assert_eq!(for_phones(&Place::System, &[home, tailnet]), ["100.64.0.1:49741"]);
        assert!(for_phones(&Place::System, &[home]).is_empty(), "then there is no code yet");
    }

    fn basis() -> Basis {
        let folder = std::env::temp_dir().join(format!("aplos-phones-{}", base64(&random::<8>().unwrap_or_default())));
        let _made = std::fs::create_dir_all(&folder);
        let auth = match crate::auth::Auth::open(&folder) {
            Ok(auth) => auth,
            Err(error) => panic!("no auth: {error}"),
        };
        auth.basis()
    }
    fn asking(basis: Basis) -> Asking {
        Asking { id: "phone".into(), shown: "shown".into(), name: "iPhone".into(), model: None, key: Some(PublicKey([4; 65])), digits: "123456".into(), opening: None, basis, until: Instant::now() + ANSWER, word: Word::Waiting }
    }

    #[test]
    fn a_code_is_good_once_and_takes_the_others_with_it() {
        let phones = Phones::default();
        let basis = basis();
        let first = phones.issue(basis.clone()).unwrap_or_default();
        let second = phones.issue(basis).unwrap_or_default();
        assert!(phones.known(&first) && phones.known(&second), "the one before lives on a moment");
        assert!(phones.ask(&first, asking));
        assert!(!phones.known(&first) && !phones.known(&second));
        assert!(!phones.ask(&second, asking));
    }

    #[test]
    fn the_one_before_lives_twenty_seconds_and_only_two_live() {
        let phones = Phones::default();
        let basis = basis();
        let codes: Vec<String> = (0..3).map(|_| phones.issue(basis.clone()).unwrap_or_default()).collect();
        assert!(!phones.known(&codes[0]) && phones.known(&codes[1]) && phones.known(&codes[2]));
        assert!(phones.lock().codes[0].until <= Instant::now() + OVERLAP);
    }

    /// Nobody is asked before the phone has shown the nonce it promised, and it has one try.
    #[test]
    fn a_nonce_has_to_be_the_one_promised() {
        let (key, mine, ours) = (PublicKey([4; 65]), PublicKey([5; 65]), [9; 32]);
        for (shown, good) in [([1; 32], true), ([2; 32], false)] {
            let phones = Phones::default();
            let basis = basis();
            let code = phones.issue(basis.clone()).unwrap_or_default();
            let promised = commitment(&key, &[1; 32]).unwrap_or_default();
            assert!(phones.ask(&code, |basis| Asking { digits: String::new(), opening: Some((promised, ours)), word: Word::Opening, ..asking(basis) }));
            assert!(AskingSaid::of(&phones).is_none(), "nobody is asked yet");
            assert!(phones.issue(basis).is_none(), "and nobody else may ask");
            assert_eq!(phones.open_nonce("phone", Some(&shown), Some(&mine)), Some(good));
            assert_eq!(AskingSaid::of(&phones).map(|a| a.digits), good.then(|| confirm_code((&key, &[1; 32]), (&mine, &ours)).unwrap_or_default()));
            assert_eq!(phones.open_nonce("phone", Some(&[1; 32]), Some(&mine)), None, "one try");
        }
    }

    #[test]
    fn no_new_code_while_a_phone_waits_and_closing_refuses_it() {
        let phones = Phones::default();
        let basis = basis();
        let code = phones.issue(basis.clone()).unwrap_or_default();
        assert!(phones.ask(&code, asking));
        assert!(phones.issue(basis.clone()).is_none());
        phones.close();
        assert_eq!(phones.word("phone"), Some(Word::Refused));
        assert_eq!(phones.word("another"), None);
        assert!(phones.issue(basis).is_some());
    }

    #[test]
    fn what_ran_out_is_over() {
        let phones = Phones::default();
        let basis = basis();
        let code = phones.issue(basis).unwrap_or_default();
        phones.lock().codes[0].until = Instant::now();
        assert!(!phones.known(&code) && !phones.open());
    }

    #[test]
    fn only_the_three_paths_are_a_strangers() {
        assert!(is_path("/auth/phone/ask") && is_path("/auth/phone/open") && is_path("/auth/phone/wait"));
        for path in ["/auth/phone", "/auth/phone/ask/", "/auth/phone/ask/x", "/api/phone", "/auth/login", "/auth/connect/x"] {
            assert!(!is_path(path), "{path}");
        }
    }

    async fn send_local(served: &Arc<Served>, method: Method, path: &str, body: Option<serde_json::Value>) -> StatusCode {
        use std::net::{IpAddr, Ipv4Addr};
        use tower_service::Service as _;

        let mut app = crate::http::router(served.clone());
        let places = Arc::new(crate::connections::Places::new(64, served.guard.clone()));
        let place = places.admit_from(crate::guard::Via::Loopback, IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("admit");
        let mut builder = axum::extract::Request::builder()
            .method(method)
            .uri(path)
            .header(axum::http::header::HOST, format!("127.0.0.1:{}", served.port))
            .header(axum::http::header::AUTHORIZATION, "Bearer secret");
        let body = match body {
            Some(v) => {
                builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let mut req = builder.body(body).expect("req");
        req.extensions_mut().insert(place);
        app.call(req).await.expect("resp").status()
    }

    #[tokio::test]
    async fn all_off_sends_push_signed_out() {
        let dir = std::env::temp_dir().join(format!("aplos-phones-all-off-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let served = super::super::routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        served.push.set_test_apple_key().await;

        let (key, _) = inbox_mesh::Identity::generate().expect("key");
        let id = inbox_mesh::device_id(&key.public());
        served.mesh.add_device("iPhone", key.public()).expect("add");
        let _session = served.auth.issue_phone(&id, &key.public().text(), "iPhone", "iPhone16,1".into(), &served.auth.basis()).expect("issue").expect("some");
        served.push.put_test_iphone(&id, &"0c".repeat(32));
        assert!(served.push.has_phone(&id));

        let st = send_local(&served, Method::DELETE, "/api/phone", None).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert!(!served.push.has_phone(&id), "all_off must forget push registration");
        assert_eq!(served.push.leaving_count(), 1, "all_off must queue signed_out goodbye push");
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn old_way_off_sends_push_signed_out() {
        let dir = std::env::temp_dir().join(format!("aplos-phones-old-way-off-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let served = super::super::routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        served.push.set_test_apple_key().await;

        // Enable old_way: a .ts.net allowed host, an old-way device, and a new-way phone that has been used.
        served.auth.set_allowed_hosts(&["mac.tail.ts.net".into()]).expect("hosts");
        let old = served.auth.issue("Old iPhone", SessionKind::Token, &served.auth.basis(), false).expect("issue").expect("some");
        served.push.put_test_iphone(&old.device.id, &"0d".repeat(32));
        let (key, _) = inbox_mesh::Identity::generate().expect("key");
        let new_id = inbox_mesh::device_id(&key.public());
        let new_phone = served.auth.issue_phone(&new_id, &key.public().text(), "New iPhone", "iPhone16,1".into(), &served.auth.basis()).expect("issue").expect("some");
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(served.auth.verify(&new_phone.token, SessionKind::Token), Some(new_id));
        assert!(served.push.has_phone(&old.device.id));

        let st = send_local(&served, Method::DELETE, "/api/phone/old_way", Some(serde_json::json!({ "devices": [old.device.id] }))).await;
        assert_eq!(st, StatusCode::OK);
        assert!(!served.push.has_phone(&old.device.id), "old_way_off must forget push registration");
        assert_eq!(served.push.leaving_count(), 1, "old_way_off must queue signed_out goodbye push");
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
