//! Settings › Your iPhone: what the person's phones and this Mac are to each other, and the calls
//! to the profile's service. The screens are `parts/phone`; this has no words and draws nothing.
//!
//! The service answers one read (`GET /api/phone`, [`Now`]), asked again while the page is open.
//! [`Phone::screen`] is the one place that decides which screen that makes.
//!
//! A press writes down what to ask; [`Phone::tick`] sends it, on a thread of its own, one call after
//! another, so an answer is never older than the press before it. A drawing ([`Phone::sample`]) asks
//! nothing.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use rune::time::Instant;

pub use crate::remote::Code;

/// A code is shown this long with nobody scanning it before the page says what may be missing.
const QUIET: Duration = Duration::from_secs(40);
/// And this long when Tailscale here knows that no iPhone of the person's is there.
const SOON: Duration = Duration::from_secs(5);
/// How often it's read: on the page, and while Settings is open at all.
const PAGE: Duration = Duration::from_secs(1);
const SETTINGS: Duration = Duration::from_secs(5);
/// A code is made again this long before it runs out.
const RENEW: Duration = Duration::from_secs(30);
/// And one that couldn't be made is asked for again after this long.
const AGAIN: Duration = Duration::from_secs(5);
/// A question that just came up takes no yes for this long: it may have come up under a press that was
/// meant for something else.
const JUST_UP: Duration = Duration::from_millis(700);
/// That a phone wasn't let in is said this long, beside the new code.
const SAID: Duration = Duration::from_secs(20);

/// The private network between the person's own devices, on this Mac.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tailscale {
    Missing,
    Off,
    SignedOut,
    #[default]
    On,
}

/// The person's iPhones in it, as Tailscale on this Mac lists them. Some iPhone, not surely the
/// one in their hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TailscaleIphone {
    None,
    Offline,
    Online,
}

/// GET /api/phone.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct Now {
    #[serde(default)]
    pub tailscale: Tailscale,
    /// The account Tailscale has here, for the phone's to be the same.
    #[serde(default)]
    pub tailscale_account: Option<String>,
    #[serde(default)]
    pub tailscale_iphone: Option<TailscaleIphone>,
    /// The ways to this Mac that work now ("tailnet"); none: no code can be made.
    #[serde(default)]
    pub reach: Vec<String>,
    #[serde(default)]
    pub code: Option<Link>,
    #[serde(default)]
    pub asking: Option<Asking>,
    /// The phone the code now open let in.
    #[serde(default)]
    pub just_connected: Option<String>,
    #[serde(default)]
    pub phones: Vec<Device>,
    /// The connection the script set up, while there is one.
    #[serde(default)]
    pub old_way: Option<OldWay>,
    #[serde(default)]
    pub mac: Mac,
    #[serde(default)]
    pub trouble: Option<Trouble>,
}

impl Now {
    /// Without the seconds that are left: each read has others, and nothing on the page shows them.
    fn unclocked(&self) -> Now {
        let mut now = self.clone();
        if let Some(code) = &mut now.code {
            code.expires_in = 0;
        }
        if let Some(asking) = &mut now.asking {
            asking.expires_in = 0;
        }
        now
    }
}

#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Link {
    pub link: String,
    pub expires_in: u64,
}

/// Without the link: whoever has it may ask to be let in.
impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Link({} s)", self.expires_in)
    }
}

/// GET /api/phone's `old_way`: the ids of the devices that go with it, and whether it may go yet (a
/// phone connected the new way has been here).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct OldWay {
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default)]
    pub ready: bool,
}

/// A phone that scanned the code, waiting for the person's yes.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Asking {
    pub id: String,
    pub name: String,
    /// "iPhone 16"; None: the phone didn't say.
    #[serde(default)]
    pub model: Option<String>,
    /// Six, the same on the phone.
    pub digits: String,
    pub expires_in: u64,
    /// It came by a link or the password, and shows no digits (`digits` is empty): the question can only
    /// be whether the person is connecting something just now.
    #[serde(default)]
    pub old_way: bool,
}

/// Where the person is, for how often things are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// On this page.
    Page,
    /// Elsewhere in Settings, whose first page says how the phones are.
    Settings,
    /// Settings is closed: only a phone that asks is heard of (`Phone::question`).
    Elsewhere,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub seen_ms: i64,
    #[serde(default)]
    pub added_ms: i64,
    /// Connected by the script, before Aplos could do it itself. It works like the others.
    #[serde(default)]
    pub old_way: bool,
    /// A program on this Mac itself, no device: listed, so that nothing that reads the mail hides.
    #[serde(default)]
    pub here: bool,
}

impl Asking {
    /// What to call it: iOS names every one "iPhone", so its model where it told.
    pub fn called(&self) -> &str {
        self.model.as_deref().unwrap_or(&self.name)
    }

    /// "482 913", as the phone shows them.
    pub fn spaced(&self) -> String {
        let (a, b) = self.digits.split_at_checked(3).unwrap_or((&self.digits, ""));
        format!("{a} {b}").trim_end().to_owned()
    }
}

impl Device {
    pub fn called(&self) -> &str {
        self.model.as_deref().unwrap_or(&self.name)
    }
}

/// Whether the service goes on once Aplos quits isn't here: the app knows it (`prefs.keep_running`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct Mac {
    #[serde(default)]
    pub portable: bool,
    #[serde(default)]
    pub on_battery: bool,
    /// None: it can't be told, so nothing is said of the lid.
    #[serde(default)]
    pub sleeps_when_closed: Option<bool>,
    #[serde(default)]
    pub keep_awake: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trouble {
    NoWay,
    NoKey,
}

/// A press that came to nothing. Gone with the next press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Aplos Mail's service doesn't answer.
    Unanswered,
    /// The person said yes, and the phone couldn't be let in.
    NotConnected,
    /// The same, and why: too many are connected, or too many were disconnected.
    Full,
    /// Eight, and the list shows what the other Macs connected besides.
    FullHere,
    Marks,
    /// The list the Macs share has no room, whoever filled it.
    NoRoom,
    /// The phone that asked had stopped waiting.
    TooLate,
    NotDisconnected,
    /// The old connection is still there, or what goes with it had changed: it's asked about anew.
    OldStays,
    /// It's gone, but Tailscale still has its entry, which leads to nothing now.
    EntryLeft,
    /// Staying awake couldn't be switched.
    NotSaved,
    /// A phone asked, and nobody here said yes or no in time (or it gave up by itself).
    RanOut,
}

/// What the worker says when Tailscale kept its entry.
const ENTRY_LEFT: &str = "entry_left";

/// A call to the service.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ask {
    Read,
    Code,
    End,
    Answer { id: String, allow: bool },
    KeepAwake(bool),
    Disconnect(String),
    RemoveOld(Vec<String>),
}

/// An answer: how things stand, or the service's word for why not; and what it answers.
struct Told {
    ask: Ask,
    now: Result<Now, String>,
    tailscale_app: bool,
}

type Worker = (mpsc::Sender<Ask>, mpsc::Receiver<Told>);
/// A phone that asks, or none any more, as the service says it (GET /api/phone/asking).
type Listener = mpsc::Receiver<Option<Asking>>;

/// What the person came to: the page, or on their way to one more phone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    #[default]
    Home,
    Connect,
    /// What a sleeping Mac means for the phone.
    Sleep,
}

/// What a press asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    Back,
    /// All of Settings goes.
    Close,
    /// Shows a code, or first what is missing for one.
    Connect,
    /// Yes (the digits are the same) or no to the phone that asks.
    Answer(bool),
    /// Connected, read: on to the page (or what sleep means, once).
    Done,
    /// The button of what is missing: get Tailscale, turn it on, sign in.
    Fix(Tailscale),
    Sleep,
    KeepAwake(bool),
    /// Asks first; then Disconnect or Keep.
    AskDisconnect(String),
    Disconnect,
    /// Asks first, naming what goes (`Phone::leaving`); then RemoveOld or Keep.
    AskRemoveOld,
    /// Takes the old connection away: exactly the devices that were named.
    RemoveOld,
    Keep,
    /// Not known whether a yes went through: to the list, read anew.
    See,
}

/// Nobody has scanned the code: what may be missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    /// For a while, and nothing is known of why.
    Quiet,
    /// Tailscale has no iPhone under this account.
    NoIphone,
    /// It has one, and Tailscale is off on it.
    Offline,
    /// The person just said no, and it was carried out: this code is a new one.
    Refused,
}

/// The screen there is now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Screen<'a> {
    /// Nothing was read yet.
    Looking,
    /// No phone yet.
    Start,
    /// On the way to a code: Tailscale isn't there, off or signed out on this Mac.
    Missing(Tailscale),
    /// The code (none for a moment while it's made); `hint`: nobody has scanned it.
    Code { code: Option<&'a Code>, hint: Option<Hint> },
    Asking(&'a Asking),
    Connected(&'a Device),
    /// A yes was given and no answer came: the phone may be in or not.
    Unsure,
    /// The Mac sleeps when closed, and the phone gets nothing then.
    Sleep,
    /// The phones there are; `sure`: the one asked about before it's disconnected.
    Phones { sure: Option<&'a Device> },
    Trouble(Trouble),
}

pub struct Phone {
    /// The app's mail is the service's: only then can a phone come to it.
    pub available: bool,
    pub now: Now,
    pub step: Step,
    pub code: Option<Code>,
    /// Since when a code has been up with nobody scanning it.
    since: Option<Instant>,
    sure: Option<String>,
    /// What the person was told goes with the old connection, while they're asked.
    old: Option<Vec<String>>,
    /// The answer given here that the service hasn't carried out yet: to which question, and which.
    answering: Option<(String, bool)>,
    /// The last question that is over: whatever is still on its way with it can't bring it back.
    over: Option<String>,
    /// No answer came to a yes. Until the person goes on to the list nothing else is shown, and nothing
    /// asked for: which phone in it was that one can't be told.
    unsure: bool,
    /// The page was open at the last look.
    page: bool,
    /// Another question has the window: this one waits for it (`make_way`). And the last that was up.
    held: bool,
    up: Option<String>,
    /// Anything was ever read: before that, nothing is known of any phone.
    known: bool,
    /// The question there is, and since when.
    asked: Option<(String, Instant)>,
    /// The hint as last drawn.
    hinted: Option<Hint>,
    /// Connected and read (`Act::Done`).
    greeted: Option<String>,
    /// The question that was answered here, or put away with the page: its end is no surprise.
    settled: Option<String>,
    /// When a no given here was carried out.
    refused: Option<Instant>,
    /// There's a Tailscale app to open: false only when Tailscale is here and has none.
    pub tailscale_app: bool,
    /// Why the last press did nothing.
    pub problem: Option<Problem>,
    /// Pressed, and not sent yet.
    todo: VecDeque<Ask>,
    /// This page asked for a code: it ends with the page.
    opened: bool,
    /// A code is on its way, or when the last couldn't be made, and why.
    making: bool,
    failed: Option<(Instant, Option<Trouble>)>,
    /// The link the code shown was drawn from, and until when it's good.
    drawn: Option<(String, Instant)>,
    read: Option<Instant>,
    worker: Option<Worker>,
    listener: Option<Listener>,
    sample: bool,
}

impl Default for Phone {
    fn default() -> Phone {
        Phone {
            available: false,
            now: Now::default(),
            step: Step::default(),
            code: None,
            since: None,
            sure: None,
            old: None,
            answering: None,
            over: None,
            unsure: false,
            page: false,
            held: false,
            up: None,
            known: false,
            asked: None,
            hinted: None,
            greeted: None,
            settled: None,
            refused: None,
            tailscale_app: true,
            problem: None,
            todo: VecDeque::new(),
            opened: false,
            making: false,
            failed: None,
            drawn: None,
            read: None,
            worker: None,
            listener: None,
            sample: false,
        }
    }
}

impl Phone {
    pub fn new(available: bool) -> Phone {
        Phone { available, ..Phone::default() }
    }

    pub fn screen(&self) -> Screen<'_> {
        let now = &self.now;
        // First of all, whatever the page was doing: it waits, and not for long.
        if let Some(a) = &now.asking {
            return Screen::Asking(a);
        }
        if self.unsure {
            return Screen::Unsure;
        }
        if self.step == Step::Sleep {
            return Screen::Sleep;
        }
        if let Some(d) = now.just_connected.as_ref().filter(|id| self.greeted.as_ref() != Some(id)).and_then(|id| now.phones.iter().find(|p| p.id == *id)) {
            return Screen::Connected(d);
        }
        if self.step == Step::Connect {
            if now.reach.is_empty() && now.tailscale != Tailscale::On {
                return Screen::Missing(now.tailscale);
            }
            if let Some(t) = now.trouble {
                return Screen::Trouble(t);
            }
            return Screen::Code { code: self.code.as_ref(), hint: self.hint() };
        }
        if !self.known() {
            return Screen::Looking;
        }
        // Something here that reads the mail is shown, even with no phone.
        if now.phones.is_empty() {
            return Screen::Start;
        }
        Screen::Phones { sure: self.sure.as_ref().and_then(|id| now.phones.iter().find(|p| p.id == *id)) }
    }

    /// The phone that waits for the person's yes, wherever they are in the app. `Act::Answer` answers it.
    pub fn question(&self) -> Option<&Asking> {
        self.now.asking.as_ref()
    }

    /// What was answered here to the question that is still up: yes or no.
    pub fn answering(&self) -> Option<bool> {
        let question = self.question()?;
        self.answering.as_ref().filter(|(id, _)| *id == question.id).map(|(_, allow)| *allow)
    }

    /// Whether it's known how the phones are; else nothing may be said of them.
    pub fn known(&self) -> bool {
        self.known || self.sample
    }

    /// `other`: the window asks the person something else (which addresses are theirs). A phone's question
    /// that comes then isn't put over it, nor what came of a yes: they wait until that is answered. One
    /// that was up first stays. Whether what is on screen changes.
    pub fn make_way(&mut self, other: bool) -> bool {
        let up = self.question().map(|a| a.id.clone());
        let held = other && (self.held || up.is_none() || up != self.up);
        let moved = held != self.held && (up.is_some() || self.unsure || self.problem.is_some());
        if self.held && !held {
            // Just up: it may come under the press that answered the other.
            self.asked = up.clone().map(|id| (id, Instant::now()));
        }
        if !held {
            self.up = up;
        }
        self.held = held;
        moved
    }

    pub fn held(&self) -> bool {
        self.held
    }

    /// Whether a yes was given and it isn't known what came of it: said over the mail too, where it stays
    /// until the person goes on.
    pub fn unsure(&self) -> bool {
        self.unsure && self.question().is_none()
    }

    /// Whether something about a phone stands over the mail (`parts::phone::question` draws it).
    pub fn over_mail(&self) -> bool {
        !self.held && (self.question().is_some() || self.unsure() || self.unsaid().is_some())
    }

    /// Reads it once although Settings is closed: for the offer of the first minutes.
    pub fn look(&mut self) {
        if self.available && !self.unsure && !self.known() && self.read.is_none_or(|at| at.elapsed() >= SETTINGS) {
            self.read = Some(Instant::now());
            self.ask(Ask::Read);
        }
    }

    /// A yes that came to nothing, for where the page isn't open to say so.
    pub fn unsaid(&self) -> Option<Problem> {
        self.problem.filter(|p| self.question().is_none() && matches!(p, Problem::NotConnected | Problem::Full | Problem::FullHere | Problem::Marks | Problem::NoRoom | Problem::TooLate))
    }

    fn question_is_new(&self) -> bool {
        self.question().is_some_and(|a| self.asked.as_ref().is_some_and(|(id, at)| *id == a.id && at.elapsed() < JUST_UP))
    }

    /// Whether the page may offer to take the old connection away: nobody is locked out by it.
    pub fn old_may_go(&self) -> bool {
        self.now.old_way.as_ref().is_some_and(|o| o.ready)
    }

    /// While the person is asked about that: the devices that go with it, every one to be named.
    pub fn leaving(&self) -> Option<Vec<&Device>> {
        self.old.as_ref().map(|ids| ids.iter().filter_map(|id| self.now.phones.iter().find(|p| p.id == *id)).collect())
    }

    /// Closing this Mac stops new mail for the phone, as far as is known.
    pub fn sleeps(&self) -> bool {
        self.now.mac.sleeps_when_closed == Some(true)
    }

    fn hint(&self) -> Option<Hint> {
        if self.refused.is_some_and(|at| at.elapsed() < SAID) {
            return Some(Hint::Refused);
        }
        let up = self.since?.elapsed();
        match self.now.tailscale_iphone {
            Some(TailscaleIphone::None) if up >= SOON => Some(Hint::NoIphone),
            Some(TailscaleIphone::Offline) if up >= SOON => Some(Hint::Offline),
            _ => (up >= QUIET).then_some(Hint::Quiet),
        }
    }

    /// The phone Settings' first page speaks of: one that is here, else the last one that was.
    pub fn last(&self) -> Option<&Device> {
        self.now.phones.iter().filter(|p| !p.here).max_by_key(|p| (p.connected, p.seen_ms))
    }

    /// A press. What it asks of the service goes with the next `tick`.
    pub fn act(&mut self, act: Act) {
        self.problem = None;
        self.refused = None;
        match act {
            Act::Back => {
                self.back();
            }
            Act::Close => self.leave(),
            Act::Connect => {
                self.step = Step::Connect;
                self.sure = None;
                // The same phone may be let in once more, and is greeted again.
                (self.greeted, self.now.just_connected) = (None, None);
                self.since = Some(Instant::now());
                (self.failed, self.unsure) = (None, false);
                self.make();
            }
            // The press before the person could have read it. A no is always taken.
            Act::Answer(true) if self.question_is_new() => {}
            // One answer: a second press, whichever, would find nothing waiting any more.
            Act::Answer(_) if self.answering().is_some() => {}
            Act::Answer(allow) => {
                if let Some(asking) = &self.now.asking {
                    let id = asking.id.clone();
                    self.settled = Some(id.clone());
                    self.answering = Some((id.clone(), allow));
                    self.ask(Ask::Answer { id, allow });
                }
            }
            // Opens another app or a page: App::phone_act does it.
            Act::Fix(_) => {}
            Act::KeepAwake(on) => {
                self.now.mac.keep_awake = on;
                self.ask(Ask::KeepAwake(on));
            }
            Act::Done => {
                self.greeted = self.now.just_connected.take();
                self.step = if self.sleeps() && self.now.phones.len() == 1 { Step::Sleep } else { Step::Home };
                self.end_code();
            }
            Act::Sleep => self.step = Step::Sleep,
            Act::AskDisconnect(id) => {
                // From the page that says it's connected: "Not yours?".
                if self.now.just_connected.as_ref() == Some(&id) {
                    self.greeted = self.now.just_connected.take();
                    self.step = Step::Home;
                    self.end_code();
                }
                self.sure = Some(id);
            }
            Act::Disconnect => {
                if let Some(id) = self.sure.take() {
                    self.ask(Ask::Disconnect(id));
                }
            }
            Act::AskRemoveOld => self.old = self.now.old_way.as_ref().filter(|o| o.ready).map(|o| o.devices.clone()),
            Act::RemoveOld => {
                if let Some(devices) = self.old.take() {
                    self.ask(Ask::RemoveOld(devices));
                }
            }
            Act::Keep => (self.sure, self.old, self.unsure) = (None, None, false),
            Act::See => self.see(),
        }
    }

    /// From "can't tell" to the list, which says how it is once it was read again: not before.
    fn see(&mut self) {
        (self.unsure, self.problem, self.read) = (false, None, None);
        self.known = false;
        self.step = Step::Home;
        self.end_code();
    }

    fn ask(&mut self, ask: Ask) {
        if !self.sample && !self.todo.contains(&ask) {
            self.todo.push_back(ask);
        }
    }

    /// What is pressed and not sent yet, for the tests of the pages.
    #[cfg(test)]
    pub fn waiting(&self) -> String {
        format!("{:?}", self.todo)
    }

    /// Asks for a code, where one can be made. (Where not, the page says what is missing first.)
    fn make(&mut self) {
        if self.now.tailscale == Tailscale::On && !self.making && !self.sample {
            self.making = true;
            self.opened = true;
            self.ask(Ask::Code);
        }
    }

    /// No code is shown any more, and none lives. At once: nothing ticks once Settings is closed.
    fn end_code(&mut self) {
        if self.sample {
            return;
        }
        self.code = None;
        self.drawn = None;
        self.since = None;
        self.failed = None;
        // Not sent yet: nothing will answer it.
        if self.todo.contains(&Ask::Code) {
            self.todo.retain(|a| *a != Ask::Code);
            self.making = false;
        }
        if std::mem::take(&mut self.opened)
            && let Some((send, _)) = &self.worker
        {
            // It refuses a phone that waits, too: its question goes with the page.
            if let Some(asking) = self.now.asking.take() {
                (self.settled, self.over) = (Some(asking.id.clone()), Some(asking.id));
            }
            // What was pressed before goes before: a yes just given isn't taken back by this.
            for ask in self.todo.drain(..) {
                let _gone = send.send(ask);
            }
            let _gone = send.send(Ask::End);
        }
    }

    /// One step back on the page; whether there was one (else Settings goes back itself).
    pub fn back(&mut self) -> bool {
        if self.sure.take().is_some() || self.old.take().is_some() {
            return true;
        }
        if self.unsure {
            self.see();
            return true;
        }
        if self.step != Step::Home {
            self.step = Step::Home;
            self.code = None;
            self.since = None;
            self.end_code();
            return true;
        }
        false
    }

    /// The page is put away: a code isn't left open behind it.
    pub fn leave(&mut self) {
        // A drawing stays as it was set.
        if self.sample {
            return;
        }
        (self.sure, self.old) = (None, None);
        // Over the mail it stays, whatever else opens or closes.
        self.unsure &= !std::mem::take(&mut self.page);
        // Nor does it go unread with the sheet it waits for (`make_way`).
        self.problem = self.problem.filter(|_| self.held);
        self.end_code();
        self.since = None;
        self.step = Step::Home;
    }

    /// Between frames: what was pressed is sent, answers are taken, a phone that asks is heard of, and
    /// (while Settings is open) how things stand is read again. Whether anything changed.
    pub fn tick(&mut self, place: Place, profile: &Path, wake: &Arc<dyn Fn() + Send + Sync>) -> bool {
        if self.sample || !self.available {
            return false;
        }
        let mut changed = false;
        while let Some(told) = self.worker.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) {
            changed |= self.take(told);
        }
        // The last thing heard counts: an answer given here is told by the listener too.
        if let Some(asking) = self.listener.as_ref().and_then(|rx| rx.try_iter().last()).map(|a| self.still_up(a))
            && self.now.asking != asking
        {
            self.question_is(asking.as_ref());
            self.now.asking = asking;
            changed = true;
        }
        if self.listener.is_none() {
            self.listener = listener(profile, wake.clone());
        }
        if self.question().map(|a| &a.id) != self.asked.as_ref().map(|(id, _)| id) {
            self.asked = self.question().map(|a| (a.id.clone(), Instant::now()));
        }
        let page = place == Place::Page;
        self.page = page;
        if page && self.step == Step::Connect {
            // Nothing on the page counts seconds: only another hint is worth drawing.
            let hint = self.hint();
            changed |= hint != std::mem::replace(&mut self.hinted, hint);
            self.keep_code();
        }
        let every = if page { PAGE } else { SETTINGS };
        if place != Place::Elsewhere && !self.unsure && self.read.is_none_or(|at| at.elapsed() >= every) {
            self.read = Some(Instant::now());
            self.ask(Ask::Read);
        }
        if !self.todo.is_empty() && self.worker.is_none() {
            self.worker = worker(profile, wake.clone());
        }
        while let Some(ask) = self.todo.pop_front() {
            if !self.worker.as_ref().is_some_and(|(send, _)| send.send(ask).is_ok()) {
                // Its thread is gone: another is started with the next press or read.
                self.worker = None;
                (self.making, self.answering) = (false, None);
                self.problem = Some(Problem::Unanswered);
                changed = true;
                break;
            }
        }
        changed
    }

    /// A code while the page waits for a phone: the first, the next before it runs out, and another
    /// when it's gone. None while a phone asks, or until the one just let in was read about; nor while it
    /// isn't known whether one is in, which a new code would make the service forget.
    fn keep_code(&mut self) {
        let greeting = self.now.just_connected.is_some() && self.now.just_connected != self.greeted;
        if self.now.asking.is_some() || greeting || self.unsure || self.failed.is_some_and(|(at, _)| at.elapsed() < AGAIN) {
            return;
        }
        if self.drawn.as_ref().is_none_or(|(_, until)| until.saturating_duration_since(Instant::now()) < RENEW) {
            self.make();
        }
    }

    /// The question there is now, before it takes the last one's place: one that went and that nobody
    /// here answered ran out, and a new one makes that old news.
    /// A question, unless it is the one that is over.
    fn still_up(&self, asking: Option<Asking>) -> Option<Asking> {
        asking.filter(|a| self.over.as_ref() != Some(&a.id))
    }

    fn question_is(&mut self, next: Option<&Asking>) {
        let last = self.now.asking.as_ref().map(|a| a.id.as_str());
        match next {
            Some(next) if last != Some(next.id.as_str()) => {
                self.problem = self.problem.filter(|p| *p != Problem::RanOut);
                self.refused = None;
            }
            None if last.is_some() && last != self.settled.as_deref() => self.problem = Some(Problem::RanOut),
            _ => {}
        }
    }

    /// Whether the answer changed anything.
    fn take(&mut self, told: Told) -> bool {
        let before = self.now.clone();
        if told.ask == Ask::Code {
            self.making = false;
            self.failed = match &told.now {
                Ok(now) if now.code.is_some() => None,
                // An answer without a code: none a phone could use just now. That has its pause too.
                Ok(now) => Some((Instant::now(), now.trouble)),
                // ("asking": a phone asks just now, which is heard of by itself.)
                Err(why) => Some((Instant::now(), match why.as_str() {
                    "no_way" => Some(Trouble::NoWay),
                    "no_key" => Some(Trouble::NoKey),
                    _ => None,
                })),
            };
        }
        let problem = match (&told.ask, &told.now) {
            // It answers again.
            (_, Ok(_)) => self.problem.filter(|p| *p != Problem::Unanswered),
            (Ask::Read, Err(_)) => Some(Problem::Unanswered),
            // A no to one that had gone is as good as carried out.
            (Ask::Answer { allow: false, .. }, Err(why)) if why == "gone" => None,
            (Ask::Answer { allow: false, .. }, Err(_)) => Some(Problem::Unanswered),
            (Ask::Answer { .. }, Err(why)) if why == "gone" => Some(Problem::TooLate),
            (Ask::Answer { .. }, Err(why)) if why == "not_connected" => Some(Problem::NotConnected),
            (Ask::Answer { .. }, Err(why)) if why == "full" => Some(Problem::Full),
            (Ask::Answer { .. }, Err(why)) if why == "full_here" => Some(Problem::FullHere),
            (Ask::Answer { .. }, Err(why)) if why == "marks" => Some(Problem::Marks),
            (Ask::Answer { .. }, Err(why)) if why == "no_room" => Some(Problem::NoRoom),
            // Not a problem but a state of its own (`unsure`).
            (Ask::Answer { .. }, Err(_)) => None,
            (Ask::Disconnect(_), Err(_)) => Some(Problem::NotDisconnected),
            (Ask::RemoveOld(_), Err(why)) if why == ENTRY_LEFT => Some(Problem::EntryLeft),
            (Ask::RemoveOld(_), Err(_)) => Some(Problem::OldStays),
            (Ask::KeepAwake(_), Err(_)) => Some(Problem::NotSaved),
            (Ask::Code | Ask::End, Err(_)) => self.problem,
        };
        let was_unsure = self.unsure;
        if matches!(&told.ask, Ask::Answer { allow: true, .. }) {
            match told.now.as_ref().map_err(String::as_str) {
                // Another's, after one nobody heard of: the sentence would be taken for this one.
                Ok(_) => self.unsure = false,
                Err("gone" | "not_connected" | "full" | "full_here" | "marks" | "no_room") => {}
                // The list there is may be wrong from here on, however this is put away.
                Err(_) => (self.unsure, self.known, self.read) = (true, false, None),
            }
        }
        if matches!(&told.ask, Ask::Answer { .. }) {
            // Carried out, or not: a no can be given again then.
            self.answering = None;
        }
        // A yes ends the question whatever came of it: a second one would find nothing waiting.
        if let Ask::Answer { id, allow } = &told.ask
            && (*allow || told.now.as_ref().err().is_none_or(|why| why == "gone"))
        {
            self.over = Some(id.clone());
            let asking = self.now.asking.take();
            self.now.asking = self.still_up(asking);
        }
        if let (Ask::KeepAwake(on), Err(_)) = (&told.ask, &told.now) {
            self.now.mac.keep_awake = !on;
        }
        // From "Looking…" to the list, though it has nothing new.
        let first = told.now.is_ok() && !self.known;
        self.known |= first;
        if matches!(&told.ask, Ask::Answer { allow: false, .. }) && told.now.is_ok() {
            self.refused = Some(Instant::now());
            // The new code is just up: nobody has kept it waiting yet.
            self.since = self.since.map(|_| Instant::now());
        }
        let moved = first || problem != self.problem || was_unsure != self.unsure || told.tailscale_app != self.tailscale_app;
        (self.problem, self.tailscale_app) = (problem, told.tailscale_app);
        if let Ok(mut now) = told.now {
            // The listener is the one that tells of questions: a read may have begun before one came up,
            // and would take it away for good. Without it, the reads tell.
            now.asking = if self.listener.is_some() { self.now.asking.clone() } else { self.still_up(now.asking) };
            self.question_is(now.asking.as_ref());
            self.now = now;
        }
        // No code leads anywhere any more: the list says so, and none is drawn for it.
        if self.step == Step::Connect && matches!(self.problem, Some(Problem::Marks | Problem::NoRoom)) {
            self.step = Step::Home;
            self.end_code();
        }
        // A code that couldn't be made says why until the next try, though nothing else is wrong.
        if let Some((_, Some(why))) = self.failed {
            self.now.trouble = Some(why);
        }
        self.draw();
        moved || self.now.unclocked() != before.unclocked() || self.problem != problem
    }

    /// The code for the link there is now: only on the way to a phone, and made again only for another.
    fn draw(&mut self) {
        let link = self.now.code.as_ref().filter(|_| self.step == Step::Connect);
        let Some(link) = link else {
            (self.code, self.drawn) = (None, None);
            return;
        };
        let until = Instant::now() + Duration::from_secs(link.expires_in);
        if self.drawn.as_ref().is_none_or(|(drawn, _)| *drawn != link.link) {
            self.code = Code::of(&link.link);
        }
        self.drawn = Some((link.link.clone(), until));
    }

    /// A drawing's: `state` names the screen, on made-up devices. The code says only that it is a
    /// drawing, and opens nothing.
    pub fn sample(state: &str) -> Phone {
        const MINUTE: i64 = 60_000;
        let now_ms = inbox_core::time::now_ms();
        let device = |id: &str, name: &str, connected: bool, ago: i64, added: i64| Device { id: id.to_owned(), name: "iPhone".to_owned(), model: Some(name.to_owned()), connected, seen_ms: now_ms - ago * MINUTE, added_ms: now_ms - added * MINUTE, old_way: false, here: false };
        let one = device("sample-1", "iPhone 17 Pro", true, 0, 0);
        let laptop = Mac { portable: true, on_battery: false, sleeps_when_closed: Some(true), keep_awake: false };
        let on = Now { tailscale_account: Some("demo.user@example.com".to_owned()), reach: vec!["tailnet".to_owned()], mac: laptop, ..Now::default() };
        let mut p = Phone { available: true, now: on, sample: true, ..Phone::default() };
        match state {
            "code" | "quiet" | "offline" => {
                p.step = Step::Connect;
                p.code = Code::of("This is a drawing of Aplos Mail with made-up data. It is not a real code and leads nowhere. It is only as long as a real one would be.");
                p.since = Instant::now().checked_sub(if state == "code" { Duration::ZERO } else { QUIET });
                p.now.tailscale_iphone = (state == "offline").then_some(TailscaleIphone::Offline);
            }
            "asking" | "asking-old" => {
                p.step = Step::Connect;
                let old_way = state == "asking-old";
                p.now.asking = Some(Asking { id: "sample".to_owned(), name: "iPhone".to_owned(), model: (!old_way).then(|| "iPhone 17 Pro".to_owned()), digits: if old_way { String::new() } else { "482913".to_owned() }, expires_in: 55, old_way });
            }
            "connected" => {
                p.now.just_connected = Some(one.id.clone());
                p.now.phones = vec![one];
            }
            "unsure" => {
                p.step = Step::Connect;
                p.unsure = true;
            }
            "missing" | "off" | "signed-out" => {
                p.step = Step::Connect;
                p.now.reach.clear();
                p.now.tailscale_account = None;
                p.now.tailscale = match state {
                    "off" => Tailscale::Off,
                    "signed-out" => Tailscale::SignedOut,
                    _ => Tailscale::Missing,
                };
            }
            "sleep" => {
                p.now.phones = vec![one];
                p.step = Step::Sleep;
            }
            "phones" | "sure" => {
                p.now.phones = vec![device("sample-1", "iPhone 17 Pro", true, 0, 3 * 24 * 60), device("sample-2", "iPhone 13 mini", false, 9 * 24 * 60 + 200, 40 * 24 * 60)];
                p.sure = (state == "sure").then(|| "sample-2".to_owned());
            }
            _ => {}
        }
        p
    }
}

#[cfg(target_arch = "wasm32")]
fn worker(_: &Path, _: Arc<dyn Fn() + Send + Sync>) -> Option<Worker> {
    // This Mac's own window's alone.
    None
}

#[cfg(target_arch = "wasm32")]
fn listener(_: &Path, _: Arc<dyn Fn() + Send + Sync>) -> Option<Listener> {
    None
}

/// Hears of a phone that asks, for as long as the app runs: one call that waits, again and again, and
/// the window is woken only when there's something new.
#[cfg(not(target_arch = "wasm32"))]
fn listener(profile: &Path, wake: Arc<dyn Fn() + Send + Sync>) -> Option<Listener> {
    #[derive(serde::Deserialize)]
    struct Question {
        asking: Option<Asking>,
    }
    let (heard, rx) = mpsc::channel();
    let profile = profile.to_path_buf();
    let work = move || {
        let mut last: Option<String> = None;
        loop {
            let began = std::time::Instant::now();
            let answer = inbox_server::local::call(&profile, "GET", "/api/phone/asking", None);
            let question = answer.ok().and_then(|v| serde_json::from_value::<Question>(v).ok());
            let answered = question.is_some();
            let asking = question.and_then(|q| q.asking);
            let id = asking.as_ref().map(|a| a.id.clone());
            if id != last {
                last = id;
                if heard.send(asking).is_err() {
                    return;
                }
                wake();
            }
            // While one waits it's asked every second, for its end. No service (it's starting, or
            // older than this call): not at once again.
            let least = if last.is_some() { Duration::from_secs(1) } else if answered { Duration::from_millis(200) } else { Duration::from_secs(10) };
            std::thread::sleep(least.saturating_sub(began.elapsed()));
        }
    };
    std::thread::Builder::new().name("inbox-phone-asks".into()).spawn(work).ok()?;
    Some(rx)
}

/// The calls, one after another, on a thread that ends with the page's state.
#[cfg(not(target_arch = "wasm32"))]
fn worker(profile: &Path, wake: Arc<dyn Fn() + Send + Sync>) -> Option<Worker> {
    use inbox_server::local::call;
    use serde_json::json;
    let (send, asks) = mpsc::channel::<Ask>();
    let (told, rx) = mpsc::channel::<Told>();
    let profile = profile.to_path_buf();
    let work = move || {
        while let Ok(ask) = asks.recv() {
            let read = || call(&profile, "GET", "/api/phone", None);
            let answer = match &ask {
                Ask::Read => read(),
                Ask::Code => call(&profile, "POST", "/api/phone/code", Some(&json!({}))),
                Ask::End => call(&profile, "DELETE", "/api/phone/code", None).and_then(|_| read()),
                Ask::Answer { id, allow } => call(&profile, "POST", &format!("/api/phone/asking/{id}"), Some(&json!({ "allow": allow }))),
                Ask::KeepAwake(on) => call(&profile, "PUT", "/api/phone", Some(&json!({ "keep_awake": on }))),
                Ask::Disconnect(id) => call(&profile, "DELETE", &format!("/api/devices/{id}"), None).and_then(|_| read()),
                Ask::RemoveOld(devices) => call(&profile, "DELETE", "/api/phone/old_way", Some(&json!({ "devices": devices }))).and_then(|v| {
                    // The rest is done all the same: the next read shows it.
                    if v["address_gone"] == false { Err(inbox_server::local::CallError::Refused(ENTRY_LEFT.to_owned())) } else { read() }
                }),
            };
            let now = answer.map_err(|e| e.to_string()).and_then(|v| serde_json::from_value::<Now>(v).map_err(|_| "unreadable".to_owned()));
            let tailscale_app = now.as_ref().map_or(true, |n| n.tailscale == Tailscale::Missing || tailscale_app());
            if told.send(Told { ask, now, tailscale_app }).is_err() {
                return;
            }
            wake();
        }
    };
    std::thread::Builder::new().name("inbox-phone".into()).spawn(work).ok()?;
    Some((send, rx))
}

/// Whether Tailscale has an app here to open: it can be a command alone (Homebrew's).
#[cfg(not(target_arch = "wasm32"))]
fn tailscale_app() -> bool {
    let home = std::env::var_os("HOME").map(|h| Path::new(&h).join("Applications/Tailscale.app"));
    // Elsewhere nothing opens it: the page says in words what to do.
    cfg!(target_os = "macos") && (Path::new("/Applications/Tailscale.app").exists() || home.is_some_and(|app| app.exists()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(state: &str) -> String {
        let p = Phone::sample(state);
        format!("{:?}", p.screen()).split([' ', '(', '{']).next().unwrap_or_default().to_owned()
    }

    #[test]
    fn each_sample_is_its_screen() {
        for (state, want) in [("start", "Start"), ("missing", "Missing"), ("off", "Missing"), ("code", "Code"), ("quiet", "Code"), ("asking", "Asking"), ("connected", "Connected"), ("unsure", "Unsure"), ("sleep", "Sleep"), ("phones", "Phones"), ("sure", "Phones")] {
            assert_eq!(screen(state), want, "{state}");
        }
    }

    /// Whatever is open, going back leads out of the page, one step at a time.
    #[test]
    fn back_leads_out() {
        let mut p = Phone::sample("sure");
        assert!(p.back(), "the question goes first");
        assert!(!p.back(), "then Settings goes back itself");
        let mut p = Phone::sample("code");
        assert!(p.back());
        assert_eq!(p.screen(), Screen::Start);
    }

    /// Nothing the service hasn't said: with no way to this Mac there's never a code.
    #[test]
    fn no_way_no_code() {
        let mut p = Phone::sample("missing");
        p.code = Code::of("made up");
        assert!(matches!(p.screen(), Screen::Missing(Tailscale::Missing)));
    }

    fn asks(p: &Phone) -> Vec<Ask> {
        p.todo.iter().cloned().collect()
    }

    fn told(ask: Ask, now: Result<Now, &str>) -> Told {
        Told { ask, now: now.map_err(str::to_owned), tailscale_app: true }
    }

    fn with_code(link: &str, expires_in: u64) -> Now {
        Now { reach: vec!["tailnet".to_owned()], code: Some(Link { link: link.to_owned(), expires_in }), ..Now::default() }
    }

    #[test]
    fn a_drawing_asks_nothing() {
        let mut p = Phone::sample("asking");
        for act in [Act::Answer(true), Act::KeepAwake(true), Act::Connect, Act::Done] {
            p.act(act);
        }
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        assert!(!p.tick(Place::Page, Path::new("/nowhere"), &wake));
        assert!(asks(&p).is_empty() && p.worker.is_none());
    }

    #[test]
    fn a_code_is_made_renewed_and_left_alone_while_a_phone_asks() {
        let mut p = Phone { available: true, ..Phone::default() };
        p.act(Act::Connect);
        assert_eq!(asks(&p), [Ask::Code]);
        p.keep_code();
        assert_eq!(asks(&p), [Ask::Code], "one at a time");
        p.todo.clear();
        p.take(told(Ask::Code, Ok(with_code("aplos://pair?one", 300))));
        assert!(matches!(p.screen(), Screen::Code { code: Some(_), .. }));
        p.keep_code();
        assert!(asks(&p).is_empty(), "it's good for long");
        p.take(told(Ask::Read, Ok(with_code("aplos://pair?one", 20))));
        p.keep_code();
        assert_eq!(asks(&p), [Ask::Code], "before it runs out");
        p.todo.clear();
        p.making = false;
        let asking = Asking { id: "a".to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false };
        p.take(told(Ask::Read, Ok(Now { asking: Some(asking), ..Now::default() })));
        p.keep_code();
        assert!(asks(&p).is_empty(), "a phone asks");
        p.act(Act::Answer(false));
        assert_eq!(asks(&p), [Ask::Answer { id: "a".to_owned(), allow: false }]);
    }

    /// A code that is only up changes nothing from one look to the next.
    #[test]
    fn a_code_that_waits_lets_the_window_rest() {
        let (send, asked) = mpsc::channel();
        let (_told, answers) = mpsc::channel();
        let (_heard, rx) = mpsc::channel();
        let mut p = Phone { available: true, worker: Some((send, answers)), listener: Some(rx), ..Phone::default() };
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        p.act(Act::Connect);
        p.take(told(Ask::Code, Ok(with_code("aplos://pair?one", 300))));
        let looked = |p: &mut Phone| p.tick(Place::Page, Path::new("/nowhere"), &wake);
        assert!(!looked(&mut p) && !looked(&mut p));
        p.since = Instant::now().checked_sub(QUIET);
        assert!(looked(&mut p), "the hint came");
        assert!(!looked(&mut p));
        assert!(asked.try_recv().is_ok(), "and it is still read");
    }

    #[test]
    fn what_comes_after_the_page_was_left_shows_no_code() {
        let mut p = Phone { available: true, ..Phone::default() };
        p.act(Act::Connect);
        p.leave();
        assert!(asks(&p).is_empty(), "not sent: not asked for any more");
        p.act(Act::Connect);
        assert_eq!(asks(&p), [Ask::Code], "and again when the person comes back");
        p.leave();
        p.take(told(Ask::Code, Ok(with_code("aplos://pair?late", 300))));
        assert!(p.code.is_none() && p.drawn.is_none());
    }

    #[test]
    fn leaving_ends_a_code_only_when_there_was_one() {
        let (send, asked) = mpsc::channel();
        let (_told, rx) = mpsc::channel();
        let mut p = Phone { available: true, worker: Some((send, rx)), ..Phone::default() };
        p.leave();
        assert!(asked.try_recv().is_err(), "Settings opening ends nothing");
        p.act(Act::Connect);
        p.leave();
        assert_eq!(asked.try_recv(), Ok(Ask::End));
        p.leave();
        assert!(asked.try_recv().is_err());
    }

    /// Wherever the person is, a phone that asks is heard of and can be answered.
    #[test]
    fn a_question_comes_up_anywhere() {
        let (heard, rx) = mpsc::channel();
        let (send, asked) = mpsc::channel();
        let (_told, answers) = mpsc::channel();
        let mut p = Phone { available: true, listener: Some(rx), worker: Some((send, answers)), ..Phone::default() };
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        assert!(!p.tick(Place::Elsewhere, Path::new("/nowhere"), &wake) && p.question().is_none());
        assert!(asked.try_recv().is_err(), "nothing is read while Settings is closed");
        let asking = Asking { id: "a".to_owned(), name: "iPhone".to_owned(), model: None, digits: String::new(), expires_in: 18, old_way: true };
        assert!(heard.send(Some(asking)).is_ok());
        assert!(p.tick(Place::Elsewhere, Path::new("/nowhere"), &wake));
        assert!(p.question().is_some() && matches!(p.screen(), Screen::Asking(_)));
        p.asked = None; // It has been there for a while.
        p.act(Act::Answer(true));
        p.tick(Place::Elsewhere, Path::new("/nowhere"), &wake);
        assert_eq!(asked.try_recv(), Ok(Ask::Answer { id: "a".to_owned(), allow: true }));
        assert!(heard.send(None).is_ok());
        assert!(p.tick(Place::Elsewhere, Path::new("/nowhere"), &wake) && p.question().is_none());
    }

    #[test]
    fn a_question_nobody_answered_ran_out() {
        let ask = |id: &str| Asking { id: id.to_owned(), name: "iPhone".to_owned(), model: None, digits: String::new(), expires_in: 18, old_way: true };
        let asked = |id: &str| Ok(Now { asking: Some(ask(id)), ..Now::default() });
        let mut p = Phone { available: true, ..Phone::default() };
        p.take(told(Ask::Read, asked("a")));
        assert_eq!(p.problem, None);
        assert!(p.take(told(Ask::Read, Ok(Now::default()))));
        assert_eq!(p.problem, Some(Problem::RanOut));
        p.take(told(Ask::Read, Ok(Now::default())));
        assert_eq!(p.problem, Some(Problem::RanOut), "it stays to be read");
        p.take(told(Ask::Read, asked("b")));
        assert_eq!(p.problem, None, "another asks");
        for allow in [true, false] {
            p.act(Act::Answer(allow));
            p.take(told(Ask::Answer { id: "b".to_owned(), allow }, Ok(Now::default())));
            assert_eq!(p.problem, None, "answered here");
            p.take(told(Ask::Read, asked("b")));
        }
        p.settled = None;
        p.take(told(Ask::Read, Ok(Now::default())));
        p.act(Act::Connect);
        assert_eq!(p.problem, None, "the next press");
    }

    /// What goes is what was named: not what the service counts by the time the person has read it.
    #[test]
    fn the_old_connection_goes_as_it_was_named() {
        let device = |id: &str| Device { id: id.to_owned(), name: "iPhone".to_owned(), model: None, connected: false, seen_ms: 1, added_ms: 1, old_way: true, here: false };
        let with = |ids: &[&str], ready: bool| Now { phones: ids.iter().map(|id| device(id)).collect(), old_way: Some(OldWay { devices: ids.iter().map(|id| (*id).to_owned()).collect(), ready }), ..Now::default() };
        let mut p = Phone { available: true, ..Phone::default() };
        p.take(told(Ask::Read, Ok(with(&["a"], false))));
        p.act(Act::AskRemoveOld);
        assert!(!p.old_may_go() && p.leaving().is_none(), "somebody would be locked out");
        p.take(told(Ask::Read, Ok(with(&["a"], true))));
        p.act(Act::AskRemoveOld);
        assert_eq!(p.leaving().map(|d| d.len()), Some(1));
        assert!(p.back() && p.leaving().is_none(), "back is no");
        p.act(Act::RemoveOld);
        assert!(asks(&p).is_empty(), "nothing goes unasked");
        p.act(Act::AskRemoveOld);
        p.take(told(Ask::Read, Ok(with(&["a", "b"], true))));
        p.act(Act::RemoveOld);
        assert_eq!(asks(&p), [Ask::RemoveOld(vec!["a".to_owned()])]);
        p.take(told(Ask::RemoveOld(vec!["a".to_owned()]), Err("changed")));
        assert_eq!(p.problem, Some(Problem::OldStays));
        p.take(told(Ask::RemoveOld(vec![]), Err(ENTRY_LEFT)));
        assert_eq!(p.problem, Some(Problem::EntryLeft));
    }

    /// Nor does being read again, when only seconds went by.
    #[test]
    fn a_read_that_brings_nothing_new_lets_it_rest() {
        let (send, _asked) = mpsc::channel();
        let (answers, rx) = mpsc::channel();
        let (_heard, listener) = mpsc::channel();
        let mut p = Phone { available: true, worker: Some((send, rx)), listener: Some(listener), ..Phone::default() };
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let look = |p: &mut Phone| p.tick(Place::Page, Path::new("/nowhere"), &wake);
        p.act(Act::Connect);
        assert!(answers.send(told(Ask::Code, Ok(with_code("aplos://pair?one", 300)))).is_ok());
        assert!(look(&mut p), "the code came");
        assert!(!look(&mut p) && !look(&mut p));
        assert!(answers.send(told(Ask::Read, Ok(with_code("aplos://pair?one", 299)))).is_ok());
        assert!(!look(&mut p), "a second went by, and nothing else");
        p.since = Instant::now().checked_sub(QUIET);
        assert!(look(&mut p), "the hint comes");
        assert!(!look(&mut p), "once");
    }

    #[test]
    fn a_no_is_said_beside_the_new_code() {
        let ask = |id: &str| Asking { id: id.to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false };
        let hint = |p: &Phone| if let Screen::Code { hint, .. } = p.screen() { hint } else { None };
        let mut p = Phone { available: true, ..Phone::default() };
        p.act(Act::Connect);
        p.take(told(Ask::Read, Ok(Now { asking: Some(ask("a")), ..with_code("aplos://pair?one", 300) })));
        p.act(Act::Answer(false));
        assert_eq!(p.refused, None, "not before it's carried out");
        let no = || Ask::Answer { id: "a".to_owned(), allow: false };
        p.take(told(no(), Ok(with_code("aplos://pair?two", 300))));
        assert_eq!((hint(&p), p.problem), (Some(Hint::Refused), None));
        p.take(told(Ask::Read, Ok(with_code("aplos://pair?two", 299))));
        assert_eq!(hint(&p), Some(Hint::Refused), "it stays to be read");
        p.refused = Instant::now().checked_sub(SAID);
        assert_eq!(hint(&p), None, "and goes");
        p.refused = Some(Instant::now());
        p.take(told(Ask::Read, Ok(Now { asking: Some(ask("b")), ..Now::default() })));
        assert_eq!(p.refused, None, "another asks");
        p.take(told(no(), Err("gone")));
        assert_eq!(p.refused, None, "a no that came too late isn't one");
    }

    /// The page closed while a phone waited: that's a no, and nothing ran out.
    #[test]
    fn closing_the_page_is_no_surprise() {
        let (send, _asked) = mpsc::channel();
        let (_told, rx) = mpsc::channel();
        let mut p = Phone { available: true, opened: true, worker: Some((send, rx)), ..Phone::default() };
        p.now.asking = Some(Asking { id: "a".to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false });
        p.leave();
        p.take(told(Ask::End, Ok(Now::default())));
        assert_eq!(p.problem, None);
    }

    /// It may come up under a press meant for something else: that one is no yes. A no is one at once.
    #[test]
    fn a_press_as_the_question_comes_up_is_no_yes() {
        let (heard, rx) = mpsc::channel();
        let (send, asked) = mpsc::channel();
        let (_told, answers) = mpsc::channel();
        let mut p = Phone { available: true, listener: Some(rx), worker: Some((send, answers)), ..Phone::default() };
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let asking = Asking { id: "a".to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false };
        assert!(heard.send(Some(asking)).is_ok());
        p.tick(Place::Elsewhere, Path::new("/nowhere"), &wake);
        p.act(Act::Answer(true));
        assert!(asks(&p).is_empty(), "too early to be meant");
        p.act(Act::Answer(false));
        assert_eq!(asks(&p), [Ask::Answer { id: "a".to_owned(), allow: false }]);
        // As if that no hadn't been given: one answer counts.
        p.todo.clear();
        p.answering = None;
        p.asked = Instant::now().checked_sub(JUST_UP).map(|at| ("a".to_owned(), at));
        p.act(Act::Answer(true));
        assert_eq!(asks(&p), [Ask::Answer { id: "a".to_owned(), allow: true }]);
        assert!(asked.try_recv().is_err(), "sent with the next look, not before");
    }

    /// A double click, or a no right after a yes: the first press is the answer, and nothing untrue is
    /// said beside a phone that is in.
    #[test]
    fn one_answer_counts() {
        let asking = |id: &str| Asking { id: id.to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false };
        let yes = || Ask::Answer { id: "a".to_owned(), allow: true };
        let mut p = Phone { available: true, ..Phone::default() };
        p.take(told(Ask::Read, Ok(Now { asking: Some(asking("a")), ..Now::default() })));
        assert_eq!(p.answering(), None);
        for act in [Act::Answer(true), Act::Answer(true), Act::Answer(false)] {
            p.act(act);
        }
        assert_eq!((asks(&p), p.answering()), (vec![yes()], Some(true)));
        p.take(told(yes(), Ok(Now::default())));
        assert_eq!((p.answering(), p.problem), (None, None));
        // Another one's question isn't answered by it.
        p.take(told(Ask::Read, Ok(Now { asking: Some(asking("c")), ..Now::default() })));
        p.act(Act::Answer(true));
        assert_eq!(p.answering(), Some(true));
        p.take(told(Ask::Read, Ok(Now { asking: Some(asking("b")), ..Now::default() })));
        assert_eq!(p.answering(), None);
    }

    /// Whatever came of a yes, its question is over at once, and only what is known is said.
    #[test]
    fn a_yes_that_failed_ends_its_question_and_says_what_is_true() {
        let asking = || Asking { id: "a".to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false };
        let answered = |allow: bool, why: &str| {
            let (_heard, rx) = mpsc::channel();
            let mut p = Phone { available: true, listener: Some(rx), ..Phone::default() };
            p.now.asking = Some(asking());
            p.act(Act::Answer(allow));
            p.todo.clear();
            assert!(p.take(told(Ask::Answer { id: "a".to_owned(), allow }, Err(why))));
            assert_eq!(p.answering(), None, "{allow} {why}");
            p
        };
        for (why, want) in [("not_connected", Problem::NotConnected), ("full", Problem::Full), ("full_here", Problem::FullHere), ("marks", Problem::Marks), ("no_room", Problem::NoRoom), ("gone", Problem::TooLate)] {
            let mut p = answered(true, why);
            assert_eq!((p.question(), p.unsaid()), (None, Some(want)), "{why}");
            p.act(Act::Answer(true));
            assert!(asks(&p).is_empty(), "{why}: no second yes");
        }
        // Nothing of letting in after a no.
        let p = answered(false, "gone");
        assert_eq!((p.question(), p.problem), (None, None));
        let mut p = answered(false, "no service");
        assert_eq!((p.problem, p.unsaid()), (Some(Problem::Unanswered), None));
        p.act(Act::Answer(false));
        assert_eq!(asks(&p), [Ask::Answer { id: "a".to_owned(), allow: false }], "it can be given again");
    }

    /// Eight are connected: the next code may still help, and a second try hears the same. Where the list
    /// is full for good, none is drawn or asked for, and the list of phones says why.
    #[test]
    fn a_code_that_cant_help_isnt_drawn() {
        let refused = |why: &str, times: usize| {
            let (send, asked) = mpsc::channel();
            let (_answer, answers) = mpsc::channel();
            let (heard, rx) = mpsc::channel();
            let mut p = Phone { available: true, listener: Some(rx), worker: Some((send, answers)), ..Phone::default() };
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
            let code = |link: &str| Now { phones: vec![Device { id: "one".to_owned(), name: "iPhone".to_owned(), model: None, connected: true, seen_ms: 1, added_ms: 1, old_way: false, here: false }], ..with_code(link, 300) };
            p.act(Act::Connect);
            for n in 0..times {
                p.take(told(Ask::Code, Ok(code(&format!("aplos://pair?{n}")))));
                p.todo.clear();
                let id = format!("ask {n}");
                assert!(heard.send(Some(Asking { id: id.clone(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false })).is_ok());
                p.tick(Place::Page, Path::new("/nowhere"), &wake);
                p.asked = None; // It has been there for a while.
                p.act(Act::Answer(true));
                p.take(told(Ask::Answer { id, allow: true }, Err(why)));
                assert!(!p.unsure && p.question().is_none(), "{why} {n}");
            }
            let _sent = asked.try_iter().count();
            p.drawn = None; // The one that was used is gone.
            p.todo.clear();
            for _ in 0..3 {
                p.tick(Place::Page, Path::new("/nowhere"), &wake);
            }
            let again = asked.try_iter().any(|a| a == Ask::Code);
            (p, again)
        };
        for (why, want) in [("full", Problem::Full), ("full_here", Problem::FullHere)] {
            let (p, again) = refused(why, 2);
            assert!(matches!(p.screen(), Screen::Code { .. }) && again && p.problem == Some(want), "{why}: {:?}", p.problem);
        }
        for (why, want) in [("marks", Problem::Marks), ("no_room", Problem::NoRoom)] {
            let (p, again) = refused(why, 1);
            assert!(matches!(p.screen(), Screen::Phones { .. }) && !again && p.problem == Some(want), "{why}: {:?}, asked again: {again}", p.problem);
        }
    }

    /// A person's yes, and the service stops before the answer is back: after it let the phone in, or
    /// before the yes got there. It is away for some seconds, and has forgotten codes and questions when
    /// it's back. Two minutes on the page, a look each second, in which nothing
    /// is asked of it; then the person goes on, and the list is read.
    fn the_service_stopped(arrived: bool, go_on: fn(&mut Phone)) -> Phone {
        let (send, asked) = mpsc::channel();
        let (answer, answers) = mpsc::channel();
        let (heard, rx) = mpsc::channel();
        let mut p = Phone { available: true, listener: Some(rx), worker: Some((send, answers)), ..Phone::default() };
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let look = |p: &mut Phone| p.tick(Place::Page, Path::new("/nowhere"), &wake);
        let device = |id: &str, added_ms: i64| Device { id: id.to_owned(), name: "iPhone".to_owned(), model: None, connected: false, seen_ms: added_ms, added_ms, old_way: false, here: false };
        let mut phones = vec![device("before", 1)];
        p.act(Act::Connect);
        p.take(told(Ask::Code, Ok(Now { phones: phones.clone(), ..with_code("aplos://pair?one", 300) })));
        p.todo.clear();
        assert!(heard.send(Some(Asking { id: "a".to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false })).is_ok());
        look(&mut p);
        p.asked = None; // It has been there for a while.
        p.act(Act::Answer(true));
        look(&mut p);
        let yes = Ask::Answer { id: "a".to_owned(), allow: true };
        assert_eq!(asked.try_iter().filter(|a| *a != Ask::Read).collect::<Vec<_>>(), [yes.clone()]);
        if arrived {
            phones.push(device("new", inbox_core::time::now_ms()));
        }
        assert!(answer.send(told(yes, Err("no service"))).is_ok());
        look(&mut p);
        // What was on its way as the yes was given.
        let _before = asked.try_iter().count();
        for second in 0..120 {
            p.read = None;
            look(&mut p);
            assert_eq!((p.screen(), p.problem), (Screen::Unsure, None), "{second}");
        }
        assert_eq!(asked.try_iter().collect::<Vec<_>>(), [], "no code, no list: nothing");
        go_on(&mut p);
        assert_eq!((p.screen(), p.problem), (Screen::Looking, None), "the list was read before: it is read again first");
        for now in [Err("no service"), Ok(Now { phones, reach: vec!["tailnet".to_owned()], ..Now::default() })] {
            // (One more may have gone where this ran slowly.)
            let _before = asked.try_iter().count();
            p.read = None;
            look(&mut p);
            let listed = now.is_ok();
            assert_eq!(asked.try_iter().filter(|a| *a == Ask::Read).count(), 1);
            assert!(answer.send(told(Ask::Read, now)).is_ok());
            assert!(look(&mut p) && p.known() == listed, "the window is drawn anew");
        }
        p
    }

    /// The button and Back lead to the same list, which has the phone or hasn't.
    #[test]
    fn the_list_says_what_came_of_a_yes_nobody_heard_of() {
        let ways: [fn(&mut Phone); 2] = [|p| p.act(Act::See), |p| assert!(p.back())];
        for go_on in ways {
            for (arrived, ids) in [(true, vec!["before", "new"]), (false, vec!["before"])] {
                let p = the_service_stopped(arrived, go_on);
                assert_eq!((p.screen(), p.problem), (Screen::Phones { sure: None }, None));
                assert_eq!(p.now.phones.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ids);
            }
        }
    }

    /// Closed with its page, or put away over the mail: the list from before the yes says nothing any more,
    /// not even "Not connected" while the service is away.
    #[test]
    fn what_cannot_be_told_is_put_away_with_the_old_list() {
        let ways: [fn(&mut Phone); 2] = [|p| p.leave(), |p| p.act(Act::Keep)];
        for put_away in ways {
            let mut p = Phone { available: true, page: true, ..Phone::default() };
            p.take(told(Ask::Read, Ok(Now::default())));
            assert!(p.known());
            p.read = Some(Instant::now());
            p.act(Act::Answer(true));
            p.take(told(Ask::Answer { id: "a".to_owned(), allow: true }, Err("no service")));
            p.look();
            assert!(p.unsure() && asks(&p).is_empty(), "nothing is asked meanwhile");
            put_away(&mut p);
            assert_eq!((p.unsure(), p.known(), p.screen()), (false, false, Screen::Looking));
            p.look();
            assert_eq!(asks(&p), [Ask::Read], "read at once");
            p.take(told(Ask::Read, Err("no service")));
            assert_eq!((p.known(), p.problem), (false, Some(Problem::Unanswered)));
        }
    }

    /// Another device is let in after that: the sentence doesn't come back and seem to speak of this one.
    #[test]
    fn a_yes_that_was_carried_out_ends_what_could_not_be_told() {
        let yes = |id: &str| Ask::Answer { id: id.to_owned(), allow: true };
        let mut p = Phone { available: true, ..Phone::default() };
        p.take(told(yes("a"), Err("no service")));
        p.take(told(Ask::Answer { id: "b".to_owned(), allow: false }, Ok(Now::default())));
        assert!(p.unsure(), "a no to another says nothing of the first");
        p.take(told(yes("c"), Ok(Now::default())));
        assert!(!p.unsure());
    }

    /// Over the mail it waits for the person: neither the list, read in Settings, nor something else that
    /// opens or closes takes it away unread.
    #[test]
    fn over_the_mail_it_stays_until_the_person_goes_on() {
        let (send, _asked) = mpsc::channel();
        let (_told, answers) = mpsc::channel();
        let (_heard, rx) = mpsc::channel();
        let mut p = Phone { available: true, listener: Some(rx), worker: Some((send, answers)), ..Phone::default() };
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        p.now.asking = Some(Asking { id: "a".to_owned(), name: "iPhone".to_owned(), model: None, digits: String::new(), expires_in: 18, old_way: true });
        p.act(Act::Answer(true));
        p.take(told(Ask::Answer { id: "a".to_owned(), allow: true }, Err("no service")));
        p.tick(Place::Settings, Path::new("/nowhere"), &wake);
        let new = Device { id: "new".to_owned(), name: "iPhone".to_owned(), model: None, connected: true, seen_ms: i64::MAX, added_ms: i64::MAX, old_way: true, here: false };
        p.take(told(Ask::Read, Ok(Now { phones: vec![new], ..Now::default() })));
        p.leave();
        assert!(p.unsure());
        p.act(Act::See);
        assert!(!p.unsure());
    }

    /// While the window asks something else, a phone's question waits, and then takes no yes at once.
    #[test]
    fn one_question_at_a_time() {
        let ask = |id: &str| Some(Asking { id: id.to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false });
        let old = || Instant::now().checked_sub(JUST_UP);
        let mut p = Phone { available: true, ..Phone::default() };
        assert!(!p.make_way(true) && p.held(), "nothing of the phone's was there: nothing moves");
        (p.now.asking, p.asked) = (ask("a"), old().map(|at| ("a".to_owned(), at)));
        assert!(!p.make_way(true) && p.held());
        assert!(p.make_way(false) && !p.held(), "the other is answered");
        p.act(Act::Answer(true));
        assert!(asks(&p).is_empty(), "the press that answered the other is no yes here");
        assert!(!p.make_way(true) && !p.held(), "up first, it stays");
        p.now.asking = ask("b");
        assert!(p.make_way(true) && p.held(), "the next one waits");
        (p.now.asking, p.unsure) = (None, true);
        assert!(!p.make_way(true) && p.held());
        assert!(p.make_way(false) && !p.held());
        // What came of a yes isn't cleared by the other's sheet closing: nobody has read it yet.
        (p.unsure, p.problem) = (false, Some(Problem::NotConnected));
        assert!(p.make_way(true));
        p.leave();
        assert!(p.make_way(false) && p.unsaid() == Some(Problem::NotConnected));
        p.leave();
        assert_eq!(p.unsaid(), None, "read, it goes as before");
    }

    /// The service answers, and has no code a phone could use (only the local network is on, say): that
    /// is said, and it isn't asked again without a pause.
    #[test]
    fn an_answer_without_a_code_has_its_pause() {
        let mut p = Phone { available: true, ..Phone::default() };
        p.act(Act::Connect);
        p.todo.clear();
        for trouble in [Some(Trouble::NoWay), None] {
            p.take(told(Ask::Code, Ok(Now { reach: vec!["tailnet".to_owned()], trouble, ..Now::default() })));
            p.keep_code();
            assert!(asks(&p).is_empty(), "{trouble:?}");
            assert_eq!(matches!(p.screen(), Screen::Trouble(Trouble::NoWay)), trouble.is_some());
        }
        p.failed = Instant::now().checked_sub(AGAIN).map(|at| (at, None));
        p.keep_code();
        assert_eq!(asks(&p), [Ask::Code]);
    }

    /// Told that a phone asks just now, it isn't asked for a code again at once.
    #[test]
    fn a_code_refused_for_a_question_is_asked_for_again_after_a_pause() {
        let mut p = Phone { available: true, ..Phone::default() };
        p.act(Act::Connect);
        p.todo.clear();
        p.take(told(Ask::Code, Err("asking")));
        p.keep_code();
        assert!(asks(&p).is_empty());
        p.failed = Instant::now().checked_sub(AGAIN).map(|at| (at, None));
        p.keep_code();
        assert_eq!(asks(&p), [Ask::Code]);
    }

    /// Yes, and the page closed in the same moment: the yes goes first, and counts.
    #[test]
    fn closing_the_page_does_not_overtake_a_yes() {
        let (send, asked) = mpsc::channel();
        let (_told, answers) = mpsc::channel();
        let mut p = Phone { available: true, opened: true, worker: Some((send, answers)), ..Phone::default() };
        p.now.asking = Some(Asking { id: "a".to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false });
        p.act(Act::Answer(true));
        p.act(Act::Close);
        assert_eq!(asked.try_iter().collect::<Vec<_>>(), [Ask::Answer { id: "a".to_owned(), allow: true }, Ask::End]);
        assert!(asks(&p).is_empty() && p.question().is_none());
    }

    /// The thread that sends is gone: the buttons come back, instead of "Connecting…" for minutes.
    #[test]
    fn an_answer_that_could_not_be_sent_can_be_given_again() {
        let (send, asked) = mpsc::channel();
        let (_told, answers) = mpsc::channel();
        let (_heard, rx) = mpsc::channel();
        let mut p = Phone { available: true, listener: Some(rx), worker: Some((send, answers)), ..Phone::default() };
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        p.now.asking = Some(Asking { id: "a".to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false });
        drop(asked);
        p.act(Act::Answer(true));
        assert_eq!(p.answering(), Some(true));
        p.tick(Place::Elsewhere, Path::new("/nowhere"), &wake);
        assert!(p.question().is_some());
        assert_eq!((p.answering(), p.problem), (None, Some(Problem::Unanswered)));
    }

    /// A read that began before a question came up doesn't take it away, and one that was answered isn't
    /// brought back by whatever was still on its way.
    #[test]
    fn only_the_listener_tells_of_questions() {
        let (heard, rx) = mpsc::channel();
        let (send, _asked) = mpsc::channel();
        let (_told, answers) = mpsc::channel();
        let mut p = Phone { available: true, listener: Some(rx), worker: Some((send, answers)), ..Phone::default() };
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let ask = |id: &str| Asking { id: id.to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false };
        let look = |p: &mut Phone| p.tick(Place::Elsewhere, Path::new("/nowhere"), &wake);
        assert!(heard.send(Some(ask("a"))).is_ok());
        look(&mut p);
        p.take(told(Ask::Read, Ok(Now::default())));
        assert!(p.question().is_some() && p.problem.is_none(), "the read was older");
        p.take(told(Ask::Answer { id: "a".to_owned(), allow: true }, Ok(Now::default())));
        assert!(p.question().is_none());
        assert!(heard.send(Some(ask("a"))).is_ok());
        look(&mut p);
        p.take(told(Ask::Read, Ok(Now { asking: Some(ask("a")), ..Now::default() })));
        assert!(p.question().is_none() && p.problem.is_none(), "answered is answered");
        assert!(heard.send(Some(ask("b"))).is_ok());
        look(&mut p);
        assert_eq!(p.question().map(|a| a.id.as_str()), Some("b"), "another asks");
        assert!(heard.send(None).is_ok());
        look(&mut p);
        assert_eq!((p.question(), p.problem), (None, Some(Problem::RanOut)));
    }

    /// Closing the page is a no to the phone that waits: its question doesn't come up again elsewhere.
    #[test]
    fn a_question_goes_with_its_page() {
        let (send, _asked) = mpsc::channel();
        let (_told, answers) = mpsc::channel();
        let mut p = Phone { available: true, worker: Some((send, answers)), ..Phone::default() };
        p.act(Act::Connect);
        let asking = Asking { id: "a".to_owned(), name: "iPhone".to_owned(), model: None, digits: "482913".to_owned(), expires_in: 100, old_way: false };
        p.take(told(Ask::Read, Ok(Now { asking: Some(asking.clone()), ..Now::default() })));
        assert!(p.question().is_some());
        p.leave();
        p.take(told(Ask::Read, Ok(Now { asking: Some(asking), ..Now::default() })));
        assert_eq!((p.question(), p.problem), (None, None));
    }

    #[test]
    fn staying_awake_that_was_not_saved_goes_back() {
        let mut p = Phone { available: true, ..Phone::default() };
        p.act(Act::KeepAwake(true));
        assert!(p.now.mac.keep_awake);
        p.take(told(Ask::KeepAwake(true), Err("not_saved")));
        assert_eq!((p.now.mac.keep_awake, p.problem), (false, Some(Problem::NotSaved)));
    }

    #[test]
    fn a_yes_that_came_to_nothing_can_be_said_anywhere() {
        let mut p = Phone { available: true, ..Phone::default() };
        p.take(told(Ask::Answer { id: "a".to_owned(), allow: true }, Err("not_connected")));
        assert_eq!(p.unsaid(), Some(Problem::NotConnected));
        p.act(Act::Keep);
        assert_eq!(p.unsaid(), None);
    }

    /// Until something was read it isn't said that there's no phone.
    #[test]
    fn nothing_is_said_before_anything_is_known() {
        let mut p = Phone { available: true, ..Phone::default() };
        assert_eq!(p.screen(), Screen::Looking);
        p.look();
        p.look();
        assert_eq!(asks(&p), [Ask::Read], "asked once");
        p.take(told(Ask::Read, Err("no service")));
        assert_eq!((p.screen(), p.problem), (Screen::Looking, Some(Problem::Unanswered)));
        p.take(told(Ask::Read, Ok(Now::default())));
        assert_eq!((p.screen(), p.problem), (Screen::Start, None));
        // Read again after "can't tell", and nothing is new: the page still has to go on from "Looking…".
        p.unsure = true;
        p.act(Act::See);
        assert_eq!(p.screen(), Screen::Looking);
        assert!(p.take(told(Ask::Read, Ok(Now::default()))) && p.screen() == Screen::Start);
        assert!(!p.take(told(Ask::Read, Ok(Now::default()))), "once");
    }

    /// Let in once more, the same phone is greeted once more; and "Not yours?" leads to the question.
    #[test]
    fn a_phone_let_in_again_is_greeted_again() {
        let phone = Device { id: "p".to_owned(), name: "iPhone".to_owned(), model: None, connected: true, seen_ms: 1, added_ms: 1, old_way: false, here: false };
        let came = || Ok(Now { reach: vec!["tailnet".to_owned()], phones: vec![phone.clone()], just_connected: Some("p".to_owned()), ..Now::default() });
        let mut p = Phone { available: true, ..Phone::default() };
        p.take(told(Ask::Read, came()));
        assert!(matches!(p.screen(), Screen::Connected(_)));
        p.act(Act::Done);
        p.act(Act::Connect);
        assert!(matches!(p.screen(), Screen::Code { .. }));
        p.take(told(Ask::Read, came()));
        assert!(matches!(p.screen(), Screen::Connected(_)), "not a new code, as if nothing had happened");
        p.act(Act::AskDisconnect("p".to_owned()));
        assert!(matches!(p.screen(), Screen::Phones { sure: Some(_) }));
    }

    #[test]
    fn disconnecting_names_the_one_asked_about() {
        let mut p = Phone { available: true, ..Phone::default() };
        p.act(Act::Disconnect);
        assert!(asks(&p).is_empty());
        p.act(Act::AskDisconnect("b".to_owned()));
        p.act(Act::Disconnect);
        assert_eq!(asks(&p), [Ask::Disconnect("b".to_owned())]);
        p.take(told(Ask::Disconnect("b".to_owned()), Err("no")));
        assert_eq!(p.problem, Some(Problem::NotDisconnected));
    }

    #[test]
    fn a_code_that_cannot_be_made_says_why_and_isnt_asked_for_at_once_again() {
        let mut p = Phone { available: true, ..Phone::default() };
        p.act(Act::Connect);
        p.todo.clear();
        p.take(told(Ask::Code, Err("no_way")));
        p.take(told(Ask::Read, Ok(Now { reach: vec!["tailnet".to_owned()], ..Now::default() })));
        assert_eq!(p.screen(), Screen::Trouble(Trouble::NoWay));
        p.keep_code();
        assert!(asks(&p).is_empty());
    }

    #[test]
    fn the_link_is_never_in_what_is_written_for_us() {
        let now = with_code("aplos://pair?secret", 300);
        assert!(!format!("{now:?}").contains("secret"));
    }

    #[test]
    fn the_first_laptop_is_told_of_sleep_once() {
        let mut p = Phone::sample("connected");
        p.act(Act::Done);
        assert_eq!(p.screen(), Screen::Sleep);
        p.back();
        assert!(matches!(p.screen(), Screen::Phones { sure: None }));
    }
}
