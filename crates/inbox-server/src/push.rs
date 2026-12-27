//! Telling a phone that mail has come while the phone app is closed. Off for every phone until its
//! person turns it on, on that phone. What is worth telling is decided here, once, for every kind of
//! phone; there are two ways to carry it:
//!
//! - **The iPhone app**, through Apple's push service with the person's own key (`apple`, `key`). What
//!   it says is sealed for that phone (`seal`), by the rules in `tell`; docs/phone-notifications.md
//!   has the format. It needs no window, no screen and no Mac.
//! - **A browser's app** (Web Push, RFC 8030, with this service's own key, RFC 8292):
//!
//! A push goes through the phone's browser maker (Apple, Google, Mozilla or Microsoft): no page can
//! be woken any other way. So it says nothing: it has no body at all. What the push service can see
//! is that this address sent something to that phone, when, and from which IP address; never who
//! wrote, what about, how many, or whose mail it is. Woken, the phone asks this service itself what
//! came (`GET /api/push/news`), over its own signed-in connection, and shows that; when it can't
//! reach this computer it says only that there is new mail.
//!
//! The key is made here, the first time a phone asks, and is this profile's alone: no account with
//! anybody. What is kept (`push.json`, 0600) is that key and one row for each phone.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use inbox_api::triage::{HomeSection, TriageState};
use inbox_api::{Answer, Arrival, Command, Key, Summary};
use inbox_engine::announced::{self, Listed, Offer};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use serde::{Deserialize, Serialize};

use crate::guard::Principal;
use crate::http::{self, Arrival as At, Served, empty, error, json};

async fn ask(served: &Served, command: Command) -> Result<Answer, inbox_api::Fault> {
    #[cfg(test)]
    served.push.engine_asks.fetch_add(1, Ordering::Relaxed);
    crate::agents::ask(served, command).await
}

mod apple;
mod carry;
mod key;
mod seal;
mod tell;

use apple::Trouble;
use key::{KeyPlace, Named, SystemPlace};
use tell::Apple;

/// The person's quiet hours as they stand now, from whoever keeps them (the Mac app's settings, or
/// else the service's own copy of them).
/// None where they have none: then the service's own copy counts, which an agent can set before the app ever has.
pub type Quiet = Arc<dyn Fn() -> Option<inbox_core::QuietHours> + Send + Sync>;
type Hours = Arc<dyn Fn() -> inbox_core::QuietHours + Send + Sync>;

const FILE: &str = "push.json";
/// How often what came is looked for, while any phone wants to know.
const EVERY: Duration = Duration::from_secs(5);
/// The longest a push service may take.
const WAIT: Duration = Duration::from_secs(15);
/// How long a push service keeps a push for a phone that is off: a day. Never 0, which Apple refuses.
const TTL: &str = "86400";
/// How long one signature is good for, and how long it is used: Apple refuses new ones too often,
/// and any made for more than a day.
const SIGNED_FOR: u64 = 12 * 3600;
const SIGNED_AGAIN: u64 = 6 * 3600;
/// The contact RFC 8292 asks for. It must be an address of some kind, and the person's own would
/// tell the push service whose mail this is.
const CONTACT: &str = "https://example.com/";
/// How long after a push that didn't go through it is tried again: twice as long each time, or as
/// long as the push service asks, up to an hour.
const FIRST_TRY: Duration = Duration::from_secs(10);
const LAST_TRY: Duration = Duration::from_secs(3600);
/// Set times a phone may have in a day.
const TIMES: usize = 6;
/// How long after a set time it is still told, in seconds: this computer may have been asleep then.
/// Later than that, what came waits for the next: evening mail is no reason to buzz at midnight.
const LATE: i64 = 2 * 3600;
/// Hundreds of arrivals looked through at once.
const PAGES: usize = 20;
/// Phones kept: as many as the profile keeps devices.
const MOST: usize = 100;
/// Arrivals told of at once.
const NEWS: usize = 20;
/// How long an arrival that isn't in Needs you is looked at again, for as long as its sorting isn't
/// final: a model can take minutes, and one that can't be reached longer.
const SORTED_WITHIN: i64 = 3_600_000;
/// Conversations whose rows are asked for at once: the most the engine answers.
const ROWS: usize = 500;
/// Such arrivals kept for one phone.
const UNSORTED: usize = 200;
/// Arrivals whose time is kept for one phone, the newest: one nobody uses leaves them all unasked for.
const TIMED: usize = 200;
/// How often what an iPhone shows is looked at for having been read or put away.
const TIDY: Duration = Duration::from_secs(15);
/// Silent pushes to take something back: iOS lets a few through in an hour, so this many may go one
/// after the other, and then one each `TAKE_BACK_EACH`. What waits goes with the next notification.
const TAKE_BACK: u32 = 3;
const TAKE_BACK_EACH: Duration = Duration::from_secs(20 * 60);
/// How long one signature for Apple is used: it wants a new one within the hour, and none sooner
/// than after twenty minutes.
const APPLE_SIGNED_AGAIN: u64 = 45 * 60;
const APPLE_SIGNED_SOONEST: u64 = 20 * 60;
/// How long until a push key that couldn't be read is looked for again.
const KEY_AGAIN: Duration = Duration::from_secs(60);
/// How long an iPhone rests after Apple refuses its push key or topic before one daily try.
const REST: Duration = Duration::from_secs(24 * 3600);

/// Which mail a phone wants to hear of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum What {
    /// Only what lands in Needs you.
    #[default]
    NeedsYou,
    /// Everything that comes into an inbox.
    All,
    /// No mail (an iPhone may still hear of login codes).
    None,
}

/// One phone that asked to be told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Phone {
    /// The session it asked with: signed out, it hears nothing more.
    device: String,
    endpoint: String,
    what: What,
    /// The newest arrival it was woken for, and the newest it has read about.
    woken: i64,
    told: i64,
    /// The only times it is woken, in minutes after midnight where the phone is; none: whenever
    /// mail comes. Nothing comes early, whatever it is: a push outside the times would say by itself
    /// that this one was different.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    times: Vec<u16>,
    /// Minutes the phone's clock is ahead of UTC. It says so again each time the app is opened.
    #[serde(default)]
    offset: i16,
    /// The last set time that was dealt with, in Unix seconds.
    #[serde(default)]
    kept_time: i64,
    /// Login codes and sign-in links too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    codes: bool,
    /// Accounts it hears nothing of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    muted: Vec<String>,
    /// What waits to be sorted (`Late`), kept over a restart: every update is one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    waiting: Vec<Waiting>,
    /// Login codes after `woken` it was told of before the rest, by their number (`codes_first`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    early: Vec<i64>,
    /// It is the iPhone app: told through Apple, and `endpoint` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    apple: Option<Apple>,
}

/// An arrival that waits to be sorted, by its number in the feed, and since when (Unix ms).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Waiting {
    seq: i64,
    since: i64,
}

/// Whether a phone may be woken now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    /// It has no set times.
    Always,
    /// It is this set time's turn (Unix seconds).
    At(i64),
    /// This one went by too long ago.
    Missed(i64),
    NotYet,
}
impl Phone {
    /// Everything up to `last` has been dealt with. `heard`: the phone has the words too. `before`: its
    /// places when that began; it may have asked meanwhile, and is further by now. A set time is over
    /// also when nothing had come, or it would be its turn again at every look.
    fn looked(&mut self, before: (i64, i64), last: i64, heard: bool, turn: Turn) {
        if self.woken == before.0 || last > self.woken {
            self.woken = last;
        }
        if heard && (self.told == before.1 || last > self.told) {
            self.told = last;
        }
        self.early.clear();
        if let Turn::At(time) = turn {
            // Times chosen this moment count from this moment.
            self.kept_time = self.kept_time.max(time);
        }
    }
    fn turn(&self, now: i64) -> Turn {
        const DAY: i64 = 86_400;
        let ahead = i64::from(self.offset) * 60;
        let (day, second) = ((now + ahead).div_euclid(DAY), (now + ahead).rem_euclid(DAY));
        let times = || self.times.iter().map(|t| i64::from(*t) * 60);
        // The newest set time there has been: today's, or else yesterday's last.
        let Some(last) = times().filter(|t| *t <= second).max().map(|t| day * DAY + t).or_else(|| times().max().map(|t| (day - 1) * DAY + t)) else { return Turn::Always };
        let last = last - ahead;
        match now - last {
            _ if last <= self.kept_time => Turn::NotYet,
            late if late > LATE => Turn::Missed(last),
            _ => Turn::At(last),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    /// The signing key, PKCS#8 in base64. None until a phone first asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(default)]
    phones: Vec<Phone>,
    /// Which push key the person gave for Apple. The key itself is in `key::KeyPlace` alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    apple: Option<Named>,
}

/// How a push went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Woke {
    Sent,
    /// Not now: no connection, or the push service is busy; and how long it asked for, when it did.
    Later(Option<Duration>),
    /// The subscription is over: the phone took it back, or the app is gone from it.
    Gone,
    /// It may have arrived, but no answer came (`carry` alone, which settles it).
    Unsure,
    /// Paused while linked Macs have been out of touch for over a day.
    Paused,
    /// Apple refused the push key or the topic: rests until a day passes, restart, or the key/topic/token changes.
    Trouble,
    /// The Apple push key changed while this try was under way: its answer doesn't count against the new key.
    KeyChanged,
}

/// What came for a phone and wasn't yet what it wants to hear of when it was looked at.
/// The file has only its numbers (`Waiting`).
#[derive(Default)]
struct Late {
    /// Not sorted for good yet, and since when.
    unsure: Vec<(Arrival, i64)>,
    /// It is since, and the phone was woken for it: said the next time it asks, also where it has read
    /// past them. And when it was found to be.
    said_next: Vec<(Arrival, i64)>,
    /// Since when an arrival has been what it wants, by number: from then on it's news. An app that was open before
    /// that has not shown it there.
    wanted: HashMap<i64, i64>,
    /// How far the feed was looked through for that. It goes ahead of the phone's own place between set times.
    scanned: i64,
}
impl Late {
    /// Keeps what isn't sorted for good, the newest of it.
    fn wait_for(&mut self, unsure: Vec<Arrival>, now: i64) {
        let new: Vec<(Arrival, i64)> = unsure.into_iter().filter(|a| !self.unsure.iter().any(|(u, _)| u.seq == a.seq)).map(|a| (a, now)).collect();
        self.unsure.extend(new);
        let over = self.unsure.len().saturating_sub(UNSORTED);
        let _oldest = self.unsure.drain(..over);
    }
    /// Those of them it wants to hear of by now. The rest wait on, unless they are settled or
    /// have waited long enough.
    fn look(&mut self, place: impl Fn(&Arrival) -> Place, now: i64) -> Vec<Arrival> {
        let mut found = Vec::new();
        let Late { unsure, wanted, .. } = self;
        unsure.retain(|(a, since)| {
            let place = place(a);
            if place == Place::Wanted {
                wanted.entry(a.seq).or_insert(now);
                found.push(a.clone());
                return true;
            }
            // Also of one that is let go: if it comes back, it's from then.
            if !a.watched {
                wanted.remove(&a.seq);
            }
            // A clock that is set back or on must not keep it for ever.
            place == Place::Unsure && (now - *since).abs() < SORTED_WITHIN
        });
        found
    }
    /// The feed after `from` and up to `last` has these for the phone now. What it doesn't want any more loses its time: an
    /// app opened meanwhile hasn't shown it as something it wants, and if it comes back, it's from then. Those that wait
    /// to be sorted are `look`'s.
    fn still(&mut self, items: &[Arrival], from: i64, last: i64) {
        let Late { unsure, wanted, .. } = self;
        wanted.retain(|seq, _| *seq <= from || *seq > last || items.iter().chain(unsure.iter().map(|(a, _)| a)).any(|a| a.seq == *seq));
    }
    /// The feed was looked through up to `last`: these are what it wants from now on, and those may yet be.
    fn scan(&mut self, items: &[Arrival], unsure: Vec<Arrival>, last: i64, now: i64) {
        for a in items {
            self.wanted.entry(a.seq).or_insert(now);
        }
        if self.wanted.len() > TIMED {
            let mut all: Vec<i64> = self.wanted.keys().copied().collect();
            all.sort_unstable();
            let oldest = all[all.len() - TIMED];
            self.wanted.retain(|seq, _| *seq >= oldest);
        }
        self.wait_for(unsure, now);
        self.scanned = last;
    }
    /// These are dealt with by the feed. Nothing up to `place` is asked about any more.
    fn done(&mut self, items: &[i64], place: i64) {
        self.unsure.retain(|(a, _)| !items.contains(&a.seq));
        self.wanted.retain(|seq, _| *seq > place || self.unsure.iter().any(|(a, _)| a.seq == *seq));
    }
    /// The phone is woken for these, or shows them itself. Answers with what they were, for `not_woken`.
    fn woke_for(&mut self, found: Vec<Arrival>, shown: bool, now: i64) -> Vec<(Arrival, i64)> {
        let (these, rest) = std::mem::take(&mut self.unsure).into_iter().partition(|(a, _)| found.iter().any(|f| f.seq == a.seq));
        self.unsure = rest;
        for a in found {
            // Kept as well: the feed still has it for a phone that hasn't asked yet, and whether the app has shown it goes by that.
            let at = *self.wanted.entry(a.seq).or_insert(now);
            if !shown {
                self.said_next.push((a, at));
            }
        }
        these
    }
    /// The push didn't go through: they are found again at the next look. Not those it has asked about meanwhile.
    fn not_woken(&mut self, these: Vec<(Arrival, i64)>) {
        for (a, since) in these {
            if let Some(at) = self.said_next.iter().position(|(s, _)| s.seq == a.seq) {
                self.wanted.insert(a.seq, self.said_next.remove(at).1);
                self.unsure.push((a, since));
            }
        }
    }
    /// The push said these itself: there is nothing left the phone would ask for.
    fn said(&mut self, these: &[(Arrival, i64)]) {
        self.said_next.retain(|(a, _)| !these.iter().any(|(t, _)| t.seq == a.seq));
    }
    fn waiting(&self) -> Vec<Waiting> {
        self.unsure.iter().map(|(a, since)| Waiting { seq: a.seq, since: *since }).collect()
    }
    /// These wait as before a restart, of what is still unread: from now, as nobody sorted anything meanwhile.
    fn again(&mut self, waiting: &[Waiting], here: Vec<Arrival>, now: i64) {
        self.wait_for(here.into_iter().filter(|a| waiting.iter().any(|w| w.seq == a.seq)).collect(), now);
    }
    fn slept(&mut self, gap: i64) {
        for (_, since) in &mut self.unsure {
            *since += gap;
        }
    }
    /// What the app has shown itself since is no news the next time. `had`: whether it has shown what was found then.
    fn seen(&mut self, had: impl Fn(i64) -> bool) {
        self.said_next.retain(|(_, found)| !had(*found));
    }
    /// What the phone is told now: these since it last asked, and those that were sorted later.
    fn tell(&mut self, mut news: Vec<Arrival>) -> Vec<Arrival> {
        news.extend(std::mem::take(&mut self.said_next).into_iter().map(|(a, _)| a));
        news.sort_by_key(|a| a.seq);
        news.dedup_by_key(|a| a.seq);
        // One that was sorted this moment is said with the rest: it doesn't wake the phone once more.
        self.unsure.retain(|(a, _)| !news.iter().any(|n| n.seq == a.seq));
        self.wanted.retain(|seq, _| !news.iter().any(|n| n.seq == *seq));
        news
    }
}

/// There is a look every few seconds. After a longer while without one this computer was asleep (ms).
const SLEPT: i64 = 60_000;
/// An open connection that says nothing is closed by the service after a minute (`IDLE` in http.rs).
/// Longer than this nobody waits for a sign of life.
const ANSWERS: i64 = 75_000;
/// For a login code that is far too long: somebody is waiting for it at this moment. A living app is
/// asked after four seconds (`Streams::ask_soon`) and has answered by then. With a look every five
/// seconds the code is on its way within twelve.
const CODE_ANSWERS: i64 = 7_000;

/// What is known of the phone's own app: it shows new mail itself, as long as it's really there.
#[derive(Clone, Copy, Debug)]
struct Sight {
    /// It has a connection. That alone says little: it may be a dead one.
    open: bool,
    /// When it was last surely in use.
    heard: Option<i64>,
    now: i64,
}
impl Sight {
    /// It was on screen after this came, so it has shown it. A time still to come is from before the
    /// clock was set back, and says nothing.
    fn had(self, came: i64) -> bool {
        self.heard.is_some_and(|heard| heard <= self.now && heard - came >= http::LEAVES)
    }
    /// The last of these up to which it has shown them all: what comes after is told of alone.
    fn had_to(self, items: &[Arrival], since: impl Fn(&Arrival) -> i64) -> Option<i64> {
        items.iter().take_while(|a| self.had(since(a))).last().map(|a| a.seq)
    }
    /// A login code that has waited long enough for a sign of life. `news`: when it was found to be one,
    /// which can be a while after the mail came. An app that was there in between gets a moment more.
    fn code_is_due(self, came: i64, news: i64) -> bool {
        let long = |since: i64| !(0..CODE_ANSWERS).contains(&(self.now - since));
        long(came) && (long(news) || !self.had(came))
    }
    /// In how many milliseconds to ask it for a sign of life, so that the answer counts for each of these
    /// as soon as it can: asked for the first alone, it would come too early for the next.
    fn asks(self, news: &[i64]) -> BTreeSet<u64> {
        news.iter().map(|came| u64::try_from(came + http::LEAVES + 200 - self.now).unwrap_or(0).div_ceil(500) * 500).collect()
    }
    /// It may be, and will say so in a moment, or its connection will be closed.
    fn may_have(self, came: i64) -> bool {
        self.open && (0..ANSWERS).contains(&(self.now - came))
    }
}

/// What an arrival is to one phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// It wants to hear of it.
    Wanted,
    /// Not yet: the sorting isn't done with it.
    Unsure,
    Elsewhere,
}
/// The one rule for what notifies, by the arrival's row as it is now.
fn place(phone: &Phone, a: &Arrival, row: Option<&Summary>, now_ms: i64) -> Place {
    // Read, archived or moved on: seen.
    let Some(row) = row.filter(|r| r.facts.unread) else { return Place::Elsewhere };
    // Whoever it claims to be from, a warned mail never comes as an ordinary notification.
    if row.warning.is_some() || phone.muted.contains(&a.key.account) {
        return Place::Elsewhere;
    }
    if phone.codes {
        if signin(a, row, now_ms).is_some() {
            return Place::Wanted;
        }
        // A login code that ran out is no news. A link's mail may be about something else as well ("Your results are here:
        // sign in"), so it still comes, without its words (`ran_out`).
        if ran_out(a, row, now_ms).is_some_and(|s| !s.link) {
            return Place::Elsewhere;
        }
    }
    match (phone.what, &row.triage) {
        (What::None, _) => Place::Elsewhere,
        (What::All, _) => Place::Wanted,
        _ if a.watched => Place::Wanted,
        (_, Some(t)) if t.section == Some(HomeSection::NeedsYou) => Place::Wanted,
        (_, Some(t)) if matches!(t.state, TriageState::Ready | TriageState::Failed) => Place::Elsewhere,
        _ => Place::Unsure,
    }
}
/// The same for one that waited to be sorted. Whoever starts to follow its conversation meanwhile has it before them:
/// that alone wakes no phone. (One that was followed when it came never waits.)
fn place_of_waiting(phone: &Phone, a: &Arrival, row: Option<&Summary>, now_ms: i64) -> Place {
    place(phone, &Arrival { watched: false, ..a.clone() }, row, now_ms)
}
/// The login code's or sign-in link's mail an arrival is, by the one rule for that (`inbox_engine::announced`), and the code as the
/// engine read it from all of this very mail. None for a mail that isn't the newest of its conversation: what the
/// row says of its sender is that one's.
fn signin(a: &Arrival, row: &Summary, now_ms: i64) -> Option<tell::SignIn> {
    if row.warning.is_some() || a.date_ms < row.facts.date {
        return None;
    }
    let listed = Listed { impostor: row.impostor.is_some(), subject: &row.facts.subject, preview: &row.facts.preview, date_ms: row.facts.date, facts: row.signin.as_ref() };
    let found = announced::sign_in(a, Some(&listed), now_ms, inbox_engine::ai::glance::code)?;
    let link = matches!(found.offer, Offer::Link(_));
    // Only one that was read from all of this mail is shown: what its start has (`found`) can be
    // half of one, and a row older than this arrival still holds the previous message's code.
    // Prefer a verified login code (`a.code_verified` or `row.signin.code`) over any unverified
    // heuristic `a.code_to_copy`.
    let row_code = (row.facts.date >= a.date_ms)
        .then(|| row.signin.as_ref()?.code.clone())
        .flatten();
    let code = if a.code_verified {
        a.code_to_copy.clone().or(row_code)
    } else {
        row_code.or_else(|| a.code_to_copy.clone())
    }
    .filter(|_| !link);
    Some(tell::SignIn { link, code, ends: found.ends })
}

/// The sign-in of a mail that brought one when it came, and doesn't work any more.
fn ran_out(a: &Arrival, row: &Summary, now_ms: i64) -> Option<tell::SignIn> {
    signin(a, row, a.date_ms).filter(|_| signin(a, row, now_ms).is_none())
}

/// Whether an arrival carries a login/verification code or is a sign-in mail. With login codes off,
/// such a mail is shown as `Who` at most so a code never lands on a locked screen.
fn has_code(a: &Arrival, row: Option<&Summary>, now_ms: i64) -> bool {
    a.code_to_copy.is_some()
        || inbox_engine::ai::glance::code(&a.subject, &a.preview).is_some()
        || inbox_core::signin::asks_for_device_code(&a.subject, &a.preview)
        || row.is_some_and(|r| {
            r.signin.as_ref().is_some_and(|f| f.code.is_some() || f.code_to_copy.is_some() || f.device_code || f.link.is_some())
                || signin(a, r, now_ms).is_some()
                || signin(a, r, a.date_ms).is_some()
                || inbox_engine::ai::glance::code(&r.facts.subject, &r.facts.preview).is_some()
                || inbox_core::signin::asks_for_device_code(&r.facts.subject, &r.facts.preview)
        })
}

/// Whether notifications for `device` pause because it signs in by its key and this Mac is linked
/// to other Macs it hasn't compared lists with recently enough to vouch for it.
fn apart(served: &Served, device: &str) -> bool {
    served.auth.devices().iter().any(|d| d.id == device && d.key.is_some()) && served.mesh.apart()
}

struct Inner {
    kept: Kept,
    /// By phone.
    late: HashMap<String, Late>,
    /// The sign of life of each phone's app up to which what it has shown was noted.
    noted: HashMap<String, i64>,
    /// Phones whose waiting mail of before this service's start has been taken up.
    taken_up: HashSet<String>,
    /// Those that were signed out here and are told so once more. Never written down.
    leaving: Vec<carry::Leaving>,
    /// When the phones were last looked after (Unix ms).
    looked: Option<i64>,
    /// Phones whose last push didn't go through: tries so far, and when the next is due.
    later: HashMap<String, (u32, Instant)>,
    signer: Option<EcdsaKeyPair>,
    /// Signatures in use, by the push service each was made for.
    signed: Vec<(String, u64, String)>,
    /// Apple's: generation bumped on every `new_key`, the signature in use and when it was made,
    /// and when the key was last looked for in vain.
    key_gen: u64,
    apple_signed: Option<(u64, String)>,
    apple_missed: Option<Instant>,
    /// iPhones resting after Apple refused the key or topic, and since when. In memory only so a
    /// restart tries once.
    rests: HashMap<String, Instant>,
    /// iPhones: when each was last tidied, what is left of its silent pushes and since when, and the
    /// mails that may have reached it although no answer came.
    tidied: HashMap<String, Instant>,
    take_back: HashMap<String, (u32, Instant, bool)>,
    unsure: HashSet<(String, String)>,
    /// iPhones resuming from a parked state whose `woken`/`told` should jump to the feed head on their
    /// next look so mail that arrived while parked isn't told one by one.
    advance: HashSet<String>,
}

impl Inner {
    fn resting(&self, device: &str, now: Instant) -> bool {
        self.rests.get(device).is_some_and(|at| now.saturating_duration_since(*at) < REST)
    }

    fn key_waiting(&self, device: &str, now: Instant) -> bool {
        self.apple_missed.is_some_and(|at| now.saturating_duration_since(at) < KEY_AGAIN || self.later.get(device).is_some_and(|(_, due)| *due > now))
    }

    fn phone_active(&self, phone: &Phone, now: Instant) -> bool {
        phone.apple.as_ref().is_none_or(|_| self.kept.apple.is_some() && !self.resting(&phone.device, now) && !self.key_waiting(&phone.device, now))
    }
}

/// The phones to tell, and the key they know this service by.
pub struct Push {
    profile: PathBuf,
    place: Arc<dyn KeyPlace>,
    quiet: Option<Hours>,
    inner: Mutex<Inner>,
    /// Made for the first push there is to send.
    http: OnceLock<Option<reqwest::Client>>,
    /// A phone has asked: there is something to watch for.
    asked: tokio::sync::Notify,
    #[cfg(test)]
    apns_base: Mutex<Option<String>>,
    #[cfg(test)]
    engine_asks: AtomicUsize,
    #[cfg(test)]
    clock_offset: Mutex<Duration>,
    #[cfg(test)]
    test_place: Mutex<Option<Arc<dyn KeyPlace>>>,
}

impl Push {
    /// What the profile keeps. A file that can't be read is as none: phones ask again when opened.
    pub fn open(profile: &Path, fixture: bool, quiet: Option<Quiet>) -> Push {
        let own = profile.to_path_buf();
        let hours: Hours = Arc::new(move || quiet.as_ref().and_then(|quiet| quiet()).or_else(|| crate::agents::quiet_hours(&own)).unwrap_or_default());
        Push::with(profile, Arc::new(SystemPlace { profile: profile.to_path_buf(), fixture }), Some(hours))
    }

    fn with(profile: &Path, place: Arc<dyn KeyPlace>, quiet: Option<Hours>) -> Push {
        let kept: Kept = std::fs::read(profile.join(FILE)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        let signer = kept.key.as_deref().and_then(signer);
        // Without its key a phone's subscription is dead: it was made for that key alone.
        // An iPhone's doesn't hang on it.
        let mut kept = kept;
        if signer.is_none() {
            kept.key = None;
            kept.phones.retain(|p| p.apple.is_some());
        }
        let inner = Inner {
            kept,
            signer,
            late: HashMap::new(),
            noted: HashMap::new(),
            taken_up: HashSet::new(),
            leaving: Vec::new(),
            looked: None,
            later: HashMap::new(),
            signed: Vec::new(),
            key_gen: 0,
            apple_signed: None,
            apple_missed: None,
            rests: HashMap::new(),
            tidied: HashMap::new(),
            take_back: HashMap::new(),
            unsure: HashSet::new(),
            advance: HashSet::new(),
        };
        Push {
            profile: profile.to_path_buf(),
            place,
            quiet,
            inner: Mutex::new(inner),
            http: OnceLock::new(),
            asked: tokio::sync::Notify::new(),
            #[cfg(test)]
            apns_base: Mutex::new(None),
            #[cfg(test)]
            engine_asks: AtomicUsize::new(0),
            #[cfg(test)]
            clock_offset: Mutex::new(Duration::ZERO),
            #[cfg(test)]
            test_place: Mutex::new(None),
        }
    }

    fn now_inst(&self) -> Instant {
        #[cfg(test)]
        {
            Instant::now() + *self.clock_offset.lock().unwrap_or_else(|e| e.into_inner())
        }
        #[cfg(not(test))]
        {
            Instant::now()
        }
    }

    fn key_place(&self) -> Arc<dyn KeyPlace> {
        #[cfg(test)]
        {
            if let Some(p) = self.test_place.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                return p;
            }
        }
        self.place.clone()
    }

    #[cfg(test)]
    fn advance_clock(&self, by: Duration) {
        *self.clock_offset.lock().unwrap_or_else(|e| e.into_inner()) += by;
    }

    #[cfg(test)]
    fn set_place_for_test(&self, place: Arc<dyn KeyPlace>) {
        *self.test_place.lock().unwrap_or_else(|e| e.into_inner()) = Some(place);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, inner: &Inner) -> io::Result<()> {
        crate::mesh::write_private(&self.profile, FILE, &serde_json::to_vec(&inner.kept)?)
    }

    /// The key a phone's browser is given (an uncompressed P-256 point, base64url), made now if
    /// there is none.
    fn key(&self) -> io::Result<String> {
        let mut inner = self.lock();
        if inner.signer.is_none() {
            let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).map_err(|_| io::Error::other("no random source"))?;
            let text = STANDARD.encode(made.as_ref());
            inner.signer = signer(&text);
            inner.kept.key = Some(text);
            self.save(&inner)?;
        }
        let signer = inner.signer.as_ref().ok_or_else(|| io::Error::other("no key"))?;
        Ok(URL_SAFE_NO_PAD.encode(signer.public_key().as_ref()))
    }

    fn phone(&self, device: &str) -> Option<Phone> {
        self.lock().kept.phones.iter().find(|p| p.device == device).cloned()
    }

    #[cfg(test)]
    fn put(&self, phone: Phone) -> io::Result<()> {
        let mut inner = self.lock();
        let wake = self.put_locked(&mut inner, phone)?;
        drop(inner);
        if wake {
            self.asked.notify_one();
        }
        Ok(())
    }

    /// Keeps a phone, in place of what it asked before and of any other session of the same phone. Whether there is
    /// something to watch for now.
    fn put_locked(&self, inner: &mut Inner, phone: Phone) -> io::Result<bool> {
        let now_inst = self.now_inst();
        if phone.apple.as_ref().is_none_or(|a| a.trouble.is_none()) {
            inner.rests.remove(&phone.device);
        }
        let wake = inner.phone_active(&phone, now_inst);
        let same = |p: &Phone| match (&p.apple, &phone.apple) {
            (Some(a), Some(b)) => a.token == b.token,
            (None, None) => p.endpoint == phone.endpoint,
            _ => false,
        };
        inner.kept.phones.retain(|p| p.device != phone.device && !same(p));
        while inner.kept.phones.len() >= MOST {
            let _oldest = inner.kept.phones.remove(0);
        }
        inner.kept.phones.push(phone);
        self.save(inner)?;
        Ok(wake)
    }

    /// Reads and updates a phone's registration under one lock so a concurrent `new_key` or round
    /// is never overwritten. `last` is the feed head fetched before taking the lock.
    fn register(&self, device: String, asked: Asked, last: i64) -> io::Result<()> {
        let mut inner = self.lock();
        let before = inner.kept.phones.iter().find(|p| p.device == device).cloned();
        let before_apple = before.as_ref().and_then(|p| p.apple.as_ref());
        let was_parked = before_apple.is_some_and(|b| inner.kept.apple.is_none() || b.trouble.is_some());
        let (woken, told) = match before.as_ref() {
            Some(p) if !was_parked => (p.woken, p.told),
            _ => (last, last),
        };
        let early = if was_parked { Vec::new() } else { before.as_ref().map(|p| p.early.clone()).unwrap_or_default() };
        // New times count from now: one that has gone by today isn't made up for.
        let kept_time = before.as_ref().filter(|p| p.times == asked.times).map_or_else(|| now().cast_signed(), |p| p.kept_time);
        // What waits to be sorted waits on, by whatever is chosen now.
        let waiting = if was_parked { Vec::new() } else { before.as_ref().map(|p| p.waiting.clone()).unwrap_or_default() };
        let apple = asked.apple.map(|a| {
            let token = a.token.to_ascii_lowercase();
            // Asked again with the same token and topic, a key or topic Apple refused is no better:
            // it begins again immediately only when the key, topic or token changes.
            let trouble = before_apple.filter(|b| b.token == token && b.topic == a.topic).and_then(|b| b.trouble);
            // The same phone says so again at each start: what it shows stays known. With a new key its
            // tags are others, and with a new token it is as a new phone.
            let kept = before_apple.filter(|b| b.key == a.key);
            let (shown, held, owed, summed, summed_at, gone) = kept.map(|b| (b.shown.clone(), b.held.clone(), b.owed, b.summed, b.summed_at, b.gone.clone())).unwrap_or_default();
            Apple { token, topic: a.topic, sandbox: a.sandbox, key: a.key, show: asked.show, badge: asked.badge, shown, held, owed, summed, summed_at, gone, trouble }
        });
        if apple.as_ref().is_none_or(|a| a.trouble.is_none()) {
            inner.later.remove(&device);
            inner.rests.remove(&device);
        }
        if was_parked {
            inner.late.remove(&device);
            inner.advance.remove(&device);
        }
        let codes = asked.codes && apple.is_some();
        let phone = Phone { device, endpoint: asked.endpoint, what: asked.what, woken, told, times: asked.times, offset: asked.offset, kept_time, codes, muted: asked.muted, waiting, early, apple };
        let wake = self.put_locked(&mut inner, phone)?;
        drop(inner);
        if wake {
            self.asked.notify_one();
        }
        Ok(())
    }

    /// What waited for a phone before this service started waits on: `here` is what of it is still
    /// unread. What the phone has asked for meanwhile stays as it is.
    fn take_up(&self, device: &str, waiting: Vec<Waiting>, here: Vec<Arrival>) {
        let mut inner = self.lock();
        inner.taken_up.insert(device.to_owned());
        inner.late.entry(device.to_owned()).or_default().again(&waiting, here, now_ms());
    }

    /// Since when each of these has been what this phone wants. Not known, as after a restart, or for one that came into
    /// Needs you long after it was looked at: from now, so that it is told of once too often and never too seldom. That is
    /// kept: with a new time at each look nobody could ever have seen it. All mail is wanted from when it came.
    fn since(&self, phone: &Phone, these: &[&[Arrival]], now: i64) -> impl Fn(&Arrival) -> i64 + use<> {
        let wanted = (phone.what != What::All).then(|| {
            let mut inner = self.lock();
            let wanted = &mut inner.late.entry(phone.device.clone()).or_default().wanted;
            for a in these.iter().copied().flatten() {
                wanted.entry(a.seq).or_insert(now);
            }
            wanted.clone()
        });
        move |a| wanted.as_ref().map_or(a.arrived_ms, |w| w.get(&a.seq).copied().unwrap_or(now))
    }

    /// Before each look: a longer while without one was sleep, in which nothing could be sorted. It
    /// doesn't count for what waits.
    fn slept(&self, now: i64) {
        let mut inner = self.lock();
        let gap = inner.looked.replace(now).map_or(0, |last| now - last);
        if gap > SLEPT {
            for late in inner.late.values_mut() {
                late.slept(gap);
            }
        }
    }

    /// Writes down what waits to be sorted for a phone, where that has changed.
    fn keep_waiting(&self, device: &str) {
        let mut inner = self.lock();
        let Inner { kept, late, taken_up, .. } = &mut *inner;
        // Until then the file knows more than this.
        let Some(late) = late.get(device).filter(|_| taken_up.contains(device)) else { return };
        let Some(phone) = kept.phones.iter_mut().find(|p| p.device == device) else { return };
        let waiting = late.waiting();
        if phone.waiting != waiting {
            phone.waiting = waiting;
            let _kept = self.save(&inner);
        }
    }

    /// Whether the last try to read the Apple push key from the keychain failed.
    fn key_missed(&self) -> bool {
        let inner = self.lock();
        inner.kept.apple.is_some() && inner.apple_missed.is_some()
    }

    fn key_waiting(&self, device: &str) -> bool {
        self.lock().key_waiting(device, self.now_inst())
    }

    /// Whether this phone can be notified right now: a web phone always, an iPhone only while there
    /// is an Apple push key, it isn't resting after a refused key/topic, and it isn't waiting
    /// between keychain retries.
    fn active(&self, phone: &Phone) -> bool {
        self.lock().phone_active(phone, self.now_inst())
    }

    /// Evaluates whether the watch loop should run, wait for the next rest/keychain retry, or
    /// sleep until notified — all under one lock and one timestamp so crossing a deadline can
    /// never return "idle with no wake time".
    fn watch_wait(&self) -> WatchWait {
        let inner = self.lock();
        let now = self.now_inst();
        Self::watch_wait_at(&inner, now)
    }

    fn watch_wait_at(inner: &Inner, now: Instant) -> WatchWait {
        if !inner.leaving.is_empty() || inner.kept.phones.iter().any(|p| inner.phone_active(p, now)) {
            return WatchWait::Work;
        }
        if inner.kept.apple.is_none() {
            return WatchWait::Forever;
        }
        let mut soonest: Option<Duration> = None;
        for phone in &inner.kept.phones {
            if phone.apple.is_none() {
                continue;
            }
            let wait = if let Some(&at) = inner.rests.get(&phone.device).filter(|&&at| now.saturating_duration_since(at) < REST) {
                Some(REST.saturating_sub(now.saturating_duration_since(at)))
            } else if let Some(missed) = inner.apple_missed {
                let key_due = missed + KEY_AGAIN;
                let due = inner.later.get(&phone.device).map_or(key_due, |(_, due)| (*due).max(key_due));
                due.checked_duration_since(now)
            } else {
                None
            };
            if let Some(wait) = wait {
                soonest = Some(soonest.map_or(wait, |s| s.min(wait)));
            }
        }
        match soonest {
            Some(wait) => WatchWait::Until(wait),
            None => WatchWait::Forever,
        }
    }

    #[cfg(test)]
    fn nobody(&self) -> bool {
        !matches!(self.watch_wait(), WatchWait::Work)
    }

    #[cfg(test)]
    fn next_wake(&self) -> Option<Duration> {
        match self.watch_wait() {
            WatchWait::Until(wait) => Some(wait),
            WatchWait::Work | WatchWait::Forever => None,
        }
    }

    /// Forgets the phones `gone` says are gone.
    fn forget(&self, gone: impl FnMut(&Phone) -> bool) -> io::Result<()> {
        let mut inner = self.lock();
        self.forget_locked(&mut inner, gone)
    }

    /// Forgets matching phones only if the Apple push key is still `key_gen`. Returns whether the
    /// generation still matched.
    fn forget_if_gen(&self, key_gen: u64, gone: impl FnMut(&Phone) -> bool) -> bool {
        let mut inner = self.lock();
        if inner.key_gen != key_gen {
            return false;
        }
        let _kept = self.forget_locked(&mut inner, gone);
        true
    }

    fn forget_locked(&self, inner: &mut Inner, mut gone: impl FnMut(&Phone) -> bool) -> io::Result<()> {
        let before = inner.kept.phones.len();
        inner.kept.phones.retain(|p| !gone(p));
        let Inner { kept, late, noted, taken_up, rests, tidied, take_back, unsure, advance, .. } = inner;
        let here = |device: &String| kept.phones.iter().any(|p| p.device == *device);
        late.retain(|device, _| here(device));
        noted.retain(|device, _| here(device));
        taken_up.retain(here);
        rests.retain(|device, _| here(device));
        tidied.retain(|device, _| here(device));
        take_back.retain(|device, _| here(device));
        unsure.retain(|(device, _)| here(device));
        advance.retain(here);
        if inner.kept.phones.len() == before { Ok(()) } else { self.save(inner) }
    }

    #[cfg(test)]
    pub(crate) fn has_phone(&self, device: &str) -> bool {
        self.lock().kept.phones.iter().any(|p| p.device == device)
    }

    #[cfg(test)]
    pub(crate) fn leaving_count(&self) -> usize {
        self.lock().leaving.len()
    }

    #[cfg(test)]
    pub(crate) async fn set_test_apple_key(&self) {
        let pem = key::made_up();
        self.take_key(&pem, Named { key_id: "ABC123DEFG".into(), team_id: "TEAM123456".into() }, None).await.expect("test key");
    }

    #[cfg(test)]
    pub(crate) fn put_test_iphone(&self, device: &str, token: &str) {
        let key: seal::PhoneKey = serde_json::from_str(r#""AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8""#).expect("key");
        let apple = Apple {
            token: token.to_owned(),
            topic: "me.kainoa.aplos.ios".into(),
            sandbox: true,
            key,
            show: tell::Show::Words,
            badge: false,
            shown: Vec::new(),
            held: Vec::new(),
            owed: false,
            summed: 0,
            summed_at: 0,
            gone: Vec::new(),
            trouble: None,
        };
        self.put(Phone {
            device: device.to_owned(),
            endpoint: String::new(),
            what: What::All,
            woken: 0,
            told: 0,
            times: Vec::new(),
            offset: 0,
            kept_time: 0,
            codes: true,
            muted: Vec::new(),
            waiting: Vec::new(),
            early: Vec::new(),
            apple: Some(apple),
        })
        .expect("put test iphone");
    }

    fn change(&self, device: &str, change: impl FnOnce(&mut Phone)) {
        let mut inner = self.lock();
        if let Some(phone) = inner.kept.phones.iter_mut().find(|p| p.device == device) {
            change(phone);
            // A place in the feed lost to a full disk is at worst a second notification.
            let _kept = self.save(&inner);
        }
    }

    /// The Authorization header for one push service, by `now` (Unix seconds).
    fn authorization(&self, origin: &str, now: u64) -> Option<String> {
        let mut inner = self.lock();
        inner.signed.retain(|(_, at, _)| now >= *at && now - *at < SIGNED_AGAIN);
        if let Some((_, _, header)) = inner.signed.iter().find(|(o, _, _)| o == origin) {
            return Some(header.clone());
        }
        let signer = inner.signer.as_ref()?;
        let header = vapid(signer, origin, now)?;
        inner.signed.push((origin.to_owned(), now, header.clone()));
        Some(header)
    }

    /// Whether a phone is to be left until a later try.
    fn waits(&self, device: &str, now: Instant) -> bool {
        self.lock().later.get(device).is_some_and(|(_, due)| *due > now)
    }

    /// Notes when to try a phone again. The place it has been woken to stays where it was, so the
    /// same mail wakes it then.
    fn put_off(&self, device: &str, asked: Option<Duration>, now: Instant) {
        let mut inner = self.lock();
        let tries = inner.later.get(device).map_or(0, |(tries, _)| *tries);
        let wait = FIRST_TRY.saturating_mul(1 << tries.min(12)).max(asked.unwrap_or_default()).min(LAST_TRY);
        inner.later.insert(device.to_owned(), (tries + 1, now + wait));
    }

    /// Wakes one phone.
    async fn wake(&self, phone: &Phone) -> Woke {
        let (Some(http), Some(origin)) = (self.http.get_or_init(client), origin(&phone.endpoint)) else { return Woke::Later(None) };
        let Some(authorization) = self.authorization(&origin, now()) else { return Woke::Later(None) };
        let sent = http
            .post(&phone.endpoint)
            .header("Authorization", authorization)
            .header("TTL", TTL)
            // One waiting for a phone that is off is enough, however much comes.
            .header("Topic", "mail")
            .header("Urgency", "high")
            .header("Content-Length", "0")
            .timeout(WAIT)
            .send()
            .await;
        match sent {
            Ok(answer) if answer.status().is_success() => Woke::Sent,
            Ok(answer) if matches!(answer.status().as_u16(), 404 | 410) => Woke::Gone,
            // As seconds alone: one that names a date is tried by our own count.
            Ok(answer) => Woke::Later(answer.headers().get("retry-after").and_then(|v| v.to_str().ok()?.trim().parse().ok()).map(Duration::from_secs)),
            Err(_) => Woke::Later(None),
        }
    }
}

fn signer(text: &str) -> Option<EcdsaKeyPair> {
    let bytes = STANDARD.decode(text).ok()?;
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &bytes, &SystemRandom::new()).ok()
}

/// `vapid t=<JWT>, k=<key>` (RFC 8292): a token for that push service alone, signed by this key.
fn vapid(signer: &EcdsaKeyPair, origin: &str, now: u64) -> Option<String> {
    let head = URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = serde_json::json!({ "aud": origin, "exp": now + SIGNED_FOR, "sub": CONTACT });
    let signed = format!("{head}.{}", URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).ok()?));
    let signature = signer.sign(&SystemRandom::new(), signed.as_bytes()).ok()?;
    Some(format!("vapid t={signed}.{}, k={}", URL_SAFE_NO_PAD.encode(signature.as_ref()), URL_SAFE_NO_PAD.encode(signer.public_key().as_ref())))
}

/// The push services of the browsers there are. A phone names its own endpoint, and this computer
/// then sends to it: anywhere else would let a signed-in phone aim it at what it can't reach itself.
fn known(host: &str) -> bool {
    ["fcm.googleapis.com", "updates.push.services.mozilla.com"].contains(&host) || [".push.apple.com", ".notify.windows.com"].iter().any(|end| host.len() > end.len() && host.ends_with(end))
}

/// An endpoint's origin, when it is one of a known push service: https on its own port, no user name.
fn origin(endpoint: &str) -> Option<String> {
    if endpoint.len() > 2048 || !endpoint.bytes().all(|b| (b'!'..=b'~').contains(&b)) {
        return None;
    }
    #[cfg(feature = "lab")]
    if let Some(local) = lab_origin(endpoint) {
        return Some(local);
    }
    let host = endpoint.strip_prefix("https://")?.split(['/', '?', '#']).next()?;
    (host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-')) && known(host)).then(|| format!("https://{host}"))
}
/// A test's stand-in push service on this computer (a development build alone).
#[cfg(feature = "lab")]
fn lab_origin(endpoint: &str) -> Option<String> {
    let port = endpoint.strip_prefix("http://127.0.0.1:")?.split('/').next()?;
    (inbox_api::lab_var_os!("INBOX_TEST_PUSH").is_some() && port.parse::<u16>().is_ok()).then(|| format!("http://127.0.0.1:{port}"))
}

/// The pictures' fetcher's rules for reaching out (image.rs), but it follows nothing.
fn client() -> Option<reqwest::Client> {
    use rustls_platform_verifier::BuilderVerifierExt;
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().ok()?;
    let mut tls = builder.with_platform_verifier().ok()?.with_no_client_auth();
    // Apple's speaks HTTP/2 alone.
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let builder = reqwest::Client::builder().use_preconfigured_tls(tls).redirect(reqwest::redirect::Policy::none()).referer(false).no_proxy().connect_timeout(Duration::from_secs(8)).timeout(WAIT);
    // No User-Agent: it would say which program this is.
    // A test's push service is on this computer, which the rest of the rules are there to refuse.
    let testing = inbox_api::lab_var_os!("INBOX_TEST_PUSH").is_some() || inbox_api::lab_var_os!("INBOX_TEST_APNS").is_some();
    let builder = if testing { builder } else { builder.https_only(true).dns_resolver(Arc::new(crate::image::PublicOnly)) };
    builder.build().ok()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

// ----- Watching -----

/// What the watch loop should do next, decided under one lock and one timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatchWait {
    /// At least one phone is active or a goodbye is pending.
    Work,
    /// Nobody is active right now, but a rest or keychain retry comes due after this duration.
    Until(Duration),
    /// Nobody is active and nothing is scheduled to wake until `asked` is notified.
    Forever,
}

/// Watches what comes in, for the phones that asked, for as long as the service runs. With none
/// there is nothing to watch, and it sleeps until one asks.
pub(crate) fn start(served: Arc<Served>) {
    tokio::spawn(async move {
        loop {
            match served.push.watch_wait() {
                WatchWait::Work => {}
                WatchWait::Until(wait) => {
                    let _ = tokio::time::timeout(wait, served.push.asked.notified()).await;
                    continue;
                }
                WatchWait::Forever => {
                    served.push.asked.notified().await;
                    continue;
                }
            }
            tokio::time::sleep(EVERY).await;
            // A last word to one phone holds up no other.
            tokio::join!(served.push.goodbyes(), look(&served));
        }
    });
}

async fn look(served: &Served) {
    let push = &served.push;
    push.slept(now_ms());
    let devices: Vec<String> = push.lock().kept.phones.iter().map(|p| p.device.clone()).collect();
    if devices.is_empty() {
        return;
    }
    let signed_in: Vec<String> = served.auth.devices().into_iter().map(|d| d.id).collect();
    let _kept = push.forget(|p| !signed_in.contains(&p.device));
    for device in devices {
        // As it is now: another phone's push may have taken half a minute.
        let Some(phone) = push.phone(&device) else { continue };
        // Without an Apple key, or after Apple refused the key or topic, an iPhone counts as nobody.
        if !push.active(&phone) {
            continue;
        }
        // Linked Macs out of touch for over a day: pause notifications for key-signed-in devices.
        if apart(served, &device) {
            continue;
        }
        // Resuming from a parked state: jump to the feed head so what came meanwhile isn't told one by one.
        if !advance_if_needed(served, &device).await {
            return;
        }
        let Some(phone) = push.phone(&device) else { continue };
        // Also between set times and while a push waits: when something became what the phone wants is only known by
        // looking.
        if !remembered(served, &phone).await || !scan(served, &phone).await {
            return;
        }
        let Some(mut late) = sorted_since(served, &phone).await else { return };
        let sight = Sight { open: served.streams.listening(&Principal::Device(device.clone())), heard: served.streams.heard(&device), now: now_ms() };
        if !note_seen(served, &phone, sight).await {
            return;
        }
        // Now, not only when it is told: until the next set time there can be an update.
        push.keep_waiting(&device);
        let Some(phone) = push.phone(&device) else { continue };
        let turn = phone.turn(now().cast_signed());
        match turn {
            Turn::NotYet => {
                // What the app shows until then is no news at the next time.
                if sight.open {
                    served.streams.ask_soon(Duration::ZERO);
                }
                continue;
            }
            Turn::Missed(time) => {
                push.lock().later.remove(&device);
                push.change(&device, |p| p.kept_time = p.kept_time.max(time));
                continue;
            }
            Turn::Always | Turn::At(_) => {}
        }
        if push.waits(&device, push.now_inst()) {
            continue;
        }
        let Some(News { mut items, unsure, last, head }) = news(served, &phone, phone.woken).await else { return };
        // Signed out while another phone's push was waited for: that can take half a minute.
        if !served.auth.devices().iter().any(|d| d.id == device) {
            continue;
        }
        let iphone = phone.apple.is_some();
        let was_trouble = phone.apple.as_ref().is_some_and(|a| a.trouble.is_some());
        // Those the feed still has for this phone come with it.
        late.retain(|a| a.seq <= phone.woken);
        let from_feed: Vec<i64> = items.iter().map(|a| a.seq).collect();
        items.retain(|a| !phone.early.contains(&a.seq));
        let since = push.since(&phone, &[&items, &late], sight.now);
        // An app in use shows new mail itself.
        let (came, had_to) = (items.len(), sight.had_to(&items, &since));
        items.retain(|a| !sight.had(since(a)));
        let (had, late): (Vec<Arrival>, Vec<Arrival>) = late.into_iter().partition(|a| sight.had(since(a)));
        // Connected, and no sign of life since: wait for one, and above all move nothing. The connection may be a dead
        // one, and then the service closes it.
        let mut news: Vec<i64> = items.iter().chain(&late).map(&since).collect();
        if news.iter().min().is_some_and(|first| sight.may_have(*first)) {
            let codes = iphone && phone.codes;
            if codes {
                // A code goes by when it came, too: a living app answers for it before it is due.
                news.extend(items.iter().chain(&late).map(|a| a.arrived_ms));
            }
            for wait in sight.asks(&news) {
                served.streams.ask_soon(Duration::from_millis(wait));
            }
            if codes {
                let due = |a: &Arrival| sight.code_is_due(a.arrived_ms, since(a));
                items.retain(due);
                codes_first(served, &phone, items, late.into_iter().filter(due).collect()).await;
            }
            continue;
        }
        let nothing = items.is_empty() && late.is_empty();
        // It has shown whatever there was to show, and has nothing left to ask about from before.
        let shown = nothing && (sight.open || came > 0 || !had.is_empty()) && phone.told >= phone.woken;
        // Seen in the app, and something newer to tell of: the phone isn't told of both when it asks.
        if let Some(to) = had_to.filter(|to| *to > phone.told && phone.told >= phone.woken) {
            push.change(&device, |p| p.told = p.told.max(to));
        }
        if phone.apple.as_ref().is_some_and(|a| a.last_summed().is_some_and(|at| sight.had(at))) {
            push.change_apple(&device, Apple::opened);
        }
        // Before the push: the phone asks as soon as it is there.
        let these = {
            let mut inner = push.lock();
            let waiting = inner.late.entry(device.clone()).or_default();
            waiting.wait_for(unsure, sight.now);
            let _seen = waiting.woke_for(had, true, sight.now);
            waiting.woke_for(late.clone(), false, sight.now)
        };
        // How it is woken is all that differs from one kind of phone to the other.
        let woke = if nothing && (sight.open || !iphone) {
            Woke::Sent
        } else if iphone {
            carry::iphone(served, &phone, &items, &late).await
        } else {
            push.wake(&phone).await
        };
        if let Some(waiting) = push.lock().late.get_mut(&device) {
            match woke {
                Woke::Sent if iphone => waiting.said(&these),
                Woke::Sent => {}
                _ => waiting.not_woken(these),
            }
        }
        match woke {
            Woke::Sent => {
                push.lock().later.remove(&device);
                let cleared_trouble = was_trouble && push.phone(&device).and_then(|p| p.apple).is_some_and(|a| a.trouble.is_none());
                if cleared_trouble {
                    // A push just went through after resting: advance to the feed head as it stood
                    // for this try so mail that arrived while resting isn't sent one by one, while
                    // anything newer than `head` is kept.
                    let target = if last < phone.woken { last } else { head.max(last) };
                    if target < phone.woken {
                        push.change_apple(&device, Apple::counts_anew);
                    }
                    push.change(&device, |p| {
                        p.woken = target;
                        p.told = target;
                        p.waiting.clear();
                        p.early.clear();
                    });
                    push.lock().late.remove(&device);
                } else {
                    if last < phone.woken {
                        push.change_apple(&device, Apple::counts_anew);
                    }
                    // What it was woken for and hasn't asked about yet keeps its times.
                    let mut place = last.min(phone.told);
                    if last != phone.woken || matches!(turn, Turn::At(_)) {
                        push.change(&device, |p| {
                            // Shown in the app: no news for the next notification.
                            p.looked((phone.woken, phone.told), last, shown || iphone, turn);
                            place = p.told.min(p.woken);
                        });
                    }
                    if let Some(waiting) = push.lock().late.get_mut(&device) {
                        waiting.done(&from_feed, place);
                        waiting.scanned = if last < phone.woken { last } else { waiting.scanned.max(last) };
                    }
                }
            }
            Woke::Unsure => push.put_off(&device, None, push.now_inst()),
            Woke::Later(asked) => push.put_off(&device, asked, push.now_inst()),
            Woke::Paused | Woke::Trouble | Woke::KeyChanged => {
                push.lock().later.remove(&device);
            }
            // An iPhone's was forgotten with its address, if it still has that one.
            Woke::Gone => {
                let _kept = push.forget(|p| p.device == device && p.apple.is_none() && p.endpoint == phone.endpoint);
            }
        }
        push.keep_waiting(&device);
    }
}

/// If a phone is resuming after being parked (no Apple key, or key/topic refused), advances its
/// feed markers to now so mail that arrived meanwhile isn't told one by one.
async fn advance_if_needed(served: &Served, device: &str) -> bool {
    if !served.push.lock().advance.contains(device) {
        return true;
    }
    let Ok(Answer::Arrivals(page)) = ask(served, Command::NewMail { after: i64::MAX, limit: 1, for_notification: false }).await else {
        return false;
    };
    let push = &served.push;
    push.change(device, |p| {
        p.woken = page.last;
        p.told = page.last;
        p.waiting.clear();
        p.early.clear();
    });
    let mut inner = push.lock();
    inner.late.remove(device);
    inner.advance.remove(device);
    true
}

/// Notes since when what came is what a phone wants. (One that wants all mail wants it from when it came.) False when the
/// engine can't say.
async fn scan(served: &Served, phone: &Phone) -> bool {
    if phone.what == What::All {
        return true;
    }
    let from = served.push.lock().late.get(&phone.device).map_or(0, |l| l.scanned).max(phone.woken);
    let Some(News { items, unsure, last, .. }) = news(served, phone, from).await else { return false };
    if last != from {
        served.push.lock().late.entry(phone.device.clone()).or_default().scan(&items, unsure, last, now_ms());
    }
    true
}

/// Notes what a phone's app has shown itself, by the signs of life from it: mail it was woken for and hasn't asked about is
/// no news then. Only what was there well before such a sign: a connection may stand long after the phone is gone. While
/// something is left the open app is asked for one. False when the engine can't say.
async fn note_seen(served: &Served, phone: &Phone, sight: Sight) -> bool {
    let push = &served.push;
    if !sight.open && (sight.heard.is_none() || push.lock().noted.get(&phone.device).copied() == sight.heard) {
        return true;
    }
    let mut left: Vec<i64> = Vec::new();
    let picky = phone.what != What::All;
    if picky || phone.told < phone.woken {
        let from = phone.told.min(phone.woken);
        let Some(News { mut items, last, .. }) = news(served, phone, from).await else { return false };
        // Before this sign of life counts for anything: what isn't wanted now, the app hasn't shown as wanted.
        if picky {
            push.lock().late.entry(phone.device.clone()).or_default().still(&items, from, last);
        }
        let since = push.since(phone, &[&items], sight.now);
        items.retain(|a| a.seq > phone.told && a.seq <= phone.woken);
        left.extend(items.iter().map(&since).filter(|came| !sight.had(*came)));
        // All of them: then it is as far as it was woken. Else as far as the first it can't have shown.
        let to = if left.is_empty() { sight.heard.map(|_| last.min(phone.woken)) } else { sight.had_to(&items, &since) };
        if let Some(to) = to.filter(|to| *to > phone.told) {
            push.change(&phone.device, |p| p.told = p.told.max(to));
        }
    }
    {
        let mut inner = push.lock();
        if let Some(late) = inner.late.get_mut(&phone.device) {
            late.seen(|found| sight.had(found));
            left.extend(late.said_next.iter().map(|(_, found)| *found));
        }
        if let Some(heard) = sight.heard {
            let _before = inner.noted.insert(phone.device.clone(), heard);
        }
    }
    if sight.open {
        for wait in sight.asks(&left) {
            served.streams.ask_soon(Duration::from_millis(wait));
        }
    }
    true
}

/// Of what waits for a sign of life, the login codes go now, and nothing else moves. Each is written
/// down as told, so that it doesn't come again with the rest.
async fn codes_first(served: &Served, phone: &Phone, mut items: Vec<Arrival>, mut late: Vec<Arrival>) {
    if !served.push.active(phone) || apart(served, &phone.device) {
        return;
    }
    let all: Vec<Arrival> = items.iter().chain(&late).cloned().collect();
    if all.is_empty() {
        return;
    }
    let Some(Rows { all: rows, .. }) = rows_of(served, &all).await else { return };
    let is_code = |a: &Arrival| rows.iter().find(|r| r.key == a.key).is_some_and(|r| signin(a, r, now_ms()).is_some());
    items.retain(is_code);
    late.retain(is_code);
    if items.is_empty() && late.is_empty() {
        return;
    }
    let push = &served.push;
    let was_trouble = phone.apple.as_ref().is_some_and(|a| a.trouble.is_some());
    match carry::iphone(served, phone, &items, &late).await {
        Woke::Sent => {
            if was_trouble && push.phone(&phone.device).and_then(|p| p.apple).is_some_and(|a| a.trouble.is_none()) {
                push.lock().advance.insert(phone.device.clone());
            }
            push.change(&phone.device, |p| p.early.extend(items.iter().map(|a| a.seq)));
            if let Some(waiting) = push.lock().late.get_mut(&phone.device) {
                let _said = waiting.woke_for(late, true, now_ms());
            }
            push.keep_waiting(&phone.device);
        }
        Woke::Unsure => push.put_off(&phone.device, None, push.now_inst()),
        Woke::Later(asked) => push.put_off(&phone.device, asked, push.now_inst()),
        Woke::Paused | Woke::Trouble | Woke::KeyChanged => {
            push.lock().later.remove(&phone.device);
        }
        Woke::Gone => {}
    }
}

/// Takes up what waited to be sorted for a phone before this service was started. False when the
/// engine can't say.
async fn remembered(served: &Served, phone: &Phone) -> bool {
    if served.push.lock().taken_up.contains(&phone.device) {
        return true;
    }
    let (Some(first), Some(end)) = (phone.waiting.iter().map(|w| w.seq).min(), phone.waiting.iter().map(|w| w.seq).max()) else {
        served.push.take_up(&phone.device, Vec::new(), Vec::new());
        return true;
    };
    let (mut here, mut after) = (Vec::new(), first - 1);
    for _ in 0..PAGES {
        let Ok(Answer::Arrivals(page)) = ask(served, Command::NewMail { after, limit: 100, for_notification: false }).await else { return false };
        let more;
        (after, more) = read_on(&page);
        here.extend(page.items);
        if !more || after >= end {
            break;
        }
    }
    served.push.take_up(&phone.device, phone.waiting.clone(), here);
    true
}

/// What came for a phone.
#[derive(Default)]
struct News {
    /// As it wants it, the oldest first.
    items: Vec<Arrival>,
    /// Not that, and not sorted for good yet.
    unsure: Vec<Arrival>,
    /// Where reading stopped.
    last: i64,
    /// The newest arrival in the store as of the last page read.
    head: i64,
}

/// What came for a phone after `after`. None when the engine can't say: asked again at the next
/// look. Read to its end: at a set time a whole night is behind it, and what needs somebody may be
/// the last of it.
async fn news(served: &Served, phone: &Phone, after: i64) -> Option<News> {
    let mut came = News { last: after, head: after, ..News::default() };
    for _ in 0..PAGES {
        let Ok(Answer::Arrivals(page)) = ask(served, Command::NewMail { after: came.last, limit: 100, for_notification: true }).await else { return None };
        came.head = page.last;
        let more;
        (came.last, more) = read_on(&page);
        let (items, unsure) = wanted(served, phone, page.items).await?;
        came.items.extend(items);
        came.unsure.extend(unsure);
        if !more {
            break;
        }
    }
    Some(came)
}

/// Where the feed goes on after a page, and whether there is more of it now. With nothing in the page
/// that is where the feed itself is, also when that is before our own place: a store made anew
/// counts from the start again, and a phone that waited for the old number would hear nothing more.
fn read_on(page: &inbox_api::ArrivalPage) -> (i64, bool) {
    page.items.last().map_or((page.last, false), |a| (a.seq, a.seq < page.last))
}

/// Those of these the phone wants to hear of, and those it may yet.
async fn wanted(served: &Served, phone: &Phone, items: Vec<Arrival>) -> Option<(Vec<Arrival>, Vec<Arrival>)> {
    let rows = rows_of(served, &items).await?.all;
    let (mut wanted, mut unsure) = (Vec::new(), Vec::new());
    for a in items {
        let row = rows.iter().find(|r| r.key == a.key);
        match place(phone, &a, row, now_ms()) {
            Place::Wanted => wanted.push(as_it_may_be_named(a, row)),
            Place::Unsure => unsure.push(a),
            Place::Elsewhere => {}
        }
    }
    Some((wanted, unsure))
}

/// What waited to be sorted for this phone and is what it wants to hear of by now.
async fn sorted_since(served: &Served, phone: &Phone) -> Option<Vec<Arrival>> {
    let waiting: Vec<Arrival> = served.push.lock().late.get(&phone.device).map(|l| l.unsure.iter().map(|(a, _)| a.clone()).collect()).unwrap_or_default();
    if waiting.is_empty() {
        return Some(waiting);
    }
    let rows = rows_of(served, &waiting).await?.all;
    let mut inner = served.push.lock();
    let late = inner.late.entry(phone.device.clone()).or_default();
    let row = |a: &Arrival| rows.iter().find(|r| r.key == a.key);
    // One in a conversation that is watched by now keeps since when it was wanted. It isn't news for that
    // (`place_of_waiting`).
    for (a, _) in &mut late.unsure {
        a.watched = row(a).is_some_and(|r| r.watched);
    }
    Some(late.look(|a| place_of_waiting(phone, a, row(a), now_ms()), now_ms()).into_iter().map(|a| { let row = row(&a); as_it_may_be_named(a, row) }).collect())
}

/// A mail that shows any sign of not being from who it says is told of by its address: the name is
/// what a crook would choose. (One sure enough to warn about isn't told of at all.)
fn as_it_may_be_named(a: Arrival, row: Option<&Summary>) -> Arrival {
    if row.is_some_and(|r| r.impostor.is_some()) { Arrival { from: a.address.clone().unwrap_or_default(), ..a } } else { a }
}

/// Arrivals' conversations as they are now.
struct Rows {
    all: Vec<Summary>,
    /// Those the person follows that are in no inbox. They are told of all the same (the feed hands
    /// them over on purpose), so nobody may take their being elsewhere for having been put away.
    outside: HashSet<Key>,
}
async fn rows_of(served: &Served, items: &[Arrival]) -> Option<Rows> {
    let mut all = rows(served, "@inboxes", keys(items)).await?;
    let missing: Vec<Key> = items.iter().filter(|a| a.watched && !all.iter().any(|r| r.key == a.key)).map(|a| a.key.clone()).collect();
    let more = rows(served, "@live", missing).await?;
    let outside = more.iter().map(|r| r.key.clone()).collect();
    all.extend(more);
    Some(Rows { all, outside })
}

fn keys(items: &[Arrival]) -> Vec<Key> {
    items.iter().map(|a| a.key.clone()).collect()
}

/// These conversations as they are now, those that are in `scope`.
async fn rows(served: &Served, scope: &str, keys: Vec<Key>) -> Option<Vec<Summary>> {
    if keys.is_empty() {
        return Some(Vec::new());
    }
    let mut all = Vec::with_capacity(keys.len());
    // More than it takes at once would be left out without a word: after a full night, that is.
    for some in keys.chunks(ROWS) {
        let Ok(Answer::Summaries(rows)) = ask(served, Command::Summaries { scope: scope.into(), keys: some.to_vec() }).await else { return None };
        all.extend(rows);
    }
    Some(all)
}

// ----- Routes -----

pub fn routes() -> Router<Arc<Served>> {
    Router::new().route("/api/push", get(about).put(turn_on).delete(turn_off)).route("/api/push/news", get(told)).route("/api/push/stop", post(stop)).route("/api/push/key", get(key_which).put(key_put).delete(key_gone))
}

/// The phone asking: a signed-in device's own session, never a program here or the password alone.
#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
async fn device(served: &Served, method: &Method, headers: &HeaderMap, at: &At) -> Result<String, Response> {
    match http::allow(served, method, headers, at).await? {
        Principal::Device(id) => Ok(id),
        _ => Err(empty(StatusCode::FORBIDDEN)),
    }
}

#[derive(Serialize)]
struct About {
    key: String,
    on: bool,
    what: What,
    /// The set times, in minutes after midnight; empty: whenever mail comes.
    times: Vec<u16>,
    /// How it stands with the iPhone app's way.
    apple: AboutApple,
}
#[derive(Serialize)]
struct AboutApple {
    on: bool,
    /// The person has given a push key.
    ready: bool,
    trouble: Option<Trouble>,
}

/// The key to subscribe with, and what this phone hears of now.
async fn about(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<At>) -> Response {
    let device = match device(&served, &method, &headers, &at).await {
        Ok(device) => device,
        Err(response) => return response,
    };
    let phone = served.push.phone(&device);
    match served.push.key() {
        Ok(key) => {
            let (what, times) = phone.as_ref().map(|p| (p.what, p.times.clone())).unwrap_or_default();
            let iphone = phone.as_ref().and_then(|p| p.apple.as_ref());
            let trouble = iphone.and_then(|a| {
                a.trouble
                    .or_else(|| served.push.key_missed().then_some(Trouble::Key))
                    .or_else(|| apart(&served, &device).then_some(Trouble::Apart))
            });
            let apple = AboutApple { on: iphone.is_some(), ready: served.push.ready(), trouble };
            json(StatusCode::OK, &About { key, on: phone.is_some(), what, times, apple })
        }
        Err(_) => http::not_saved(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    #[serde(default)]
    endpoint: String,
    /// The iPhone app's, in place of an endpoint.
    #[serde(default)]
    apple: Option<AskedApple>,
    #[serde(default)]
    codes: bool,
    #[serde(default)]
    show: tell::Show,
    #[serde(default)]
    badge: bool,
    #[serde(default)]
    muted: Vec<String>,
    #[serde(default)]
    what: What,
    #[serde(default)]
    times: Vec<u16>,
    #[serde(default)]
    offset: i16,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskedApple {
    token: String,
    topic: String,
    sandbox: bool,
    key: seal::PhoneKey,
}

async fn turn_on(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<At>, body: Body) -> Response {
    let device = match device(&served, &method, &headers, &at).await {
        Ok(device) => device,
        Err(response) => return response,
    };
    let bytes = match http::read(body, 16 * 1024, Duration::from_secs(10)).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    let Ok(mut asked) = serde_json::from_slice::<Asked>(&bytes) else { return empty(StatusCode::BAD_REQUEST) };
    asked.times.sort_unstable();
    asked.times.dedup();
    if asked.times.len() > TIMES || asked.times.iter().any(|t| *t >= 24 * 60) || asked.offset.unsigned_abs() > 14 * 60 {
        return error(StatusCode::BAD_REQUEST, "not times of a day");
    }
    let wrong = match &asked.apple {
        Some(a) => !asked.endpoint.is_empty() || !asked.times.is_empty() || !apple::sound(&a.token, &a.topic) || asked.muted.len() > 100,
        None => origin(&asked.endpoint).is_none() || asked.what == What::None,
    };
    if wrong {
        return error(StatusCode::BAD_REQUEST, "not a push service this knows");
    }
    // From now on: what is already here is no news. Ask the engine before taking the lock.
    let Ok(Answer::Arrivals(page)) = ask(&served, Command::NewMail { after: i64::MAX, limit: 1, for_notification: false }).await else { return empty(StatusCode::SERVICE_UNAVAILABLE) };
    match served.push.register(device, asked, page.last) {
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(_) => http::not_saved(),
    }
}

async fn turn_off(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<At>) -> Response {
    let device = match device(&served, &method, &headers, &at).await {
        Ok(device) => device,
        Err(response) => return response,
    };
    match served.push.forget(|p| p.device == device) {
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(_) => http::not_saved(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskedKey {
    p8: zeroize::Zeroizing<String>,
    key_id: String,
    team_id: String,
}

/// The person's push key for Apple, given by a program on this computer: never by a phone.
async fn key_put(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<At>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let bytes = match http::read(body, 8192, Duration::from_secs(10)).await {
        Ok(bytes) => zeroize::Zeroizing::new(bytes.to_vec()),
        Err(response) => return response,
    };
    let Ok(AskedKey { p8, key_id, team_id }) = serde_json::from_slice(&bytes) else { return error(StatusCode::BAD_REQUEST, "not a push key") };
    let named = Named { key_id, team_id };
    if !named.is_one() || key::signer(&p8).is_none() {
        return error(StatusCode::BAD_REQUEST, "not a push key");
    }
    let last = if served.push.has_parked_apple() {
        match ask(&served, Command::NewMail { after: i64::MAX, limit: 1, for_notification: false }).await {
            Ok(Answer::Arrivals(page)) => Some(page.last),
            _ => None,
        }
    } else {
        None
    };
    match served.push.take_key(&p8, named, last).await {
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(_) => http::not_saved(),
    }
}

/// Which key there is, never the key.
async fn key_which(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<At>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    json(StatusCode::OK, &served.push.lock().kept.apple)
}

async fn key_gone(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<At>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    match served.push.drop_key().await {
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(_) => http::not_saved(),
    }
}

/// A phone that was signed out while this service couldn't be reached says so later. It has no session
/// any more, only a word that ends its notifications. Nobody learns whether the word was one.
async fn stop(State(served): State<Arc<Served>>, headers: HeaderMap, body: Body) -> Response {
    // An iPhone sends no Origin; refuse any browser page at every entrance.
    if headers.contains_key(axum::http::header::ORIGIN) {
        return error(StatusCode::FORBIDDEN, "origin");
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Word {
        stop: String,
    }
    let bytes = match http::read(body, 256, Duration::from_secs(10)).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    let Ok(Word { stop }) = serde_json::from_slice(&bytes) else { return empty(StatusCode::BAD_REQUEST) };
    let mut matched = false;
    let saved = served.push.forget(|p| {
        let hit = p.apple.as_ref().is_some_and(|a| a.key.stops(&stop));
        matched |= hit;
        hit
    });
    if !matched {
        served.guard.serve_wait().await;
    }
    match saved {
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(_) => http::not_saved(),
    }
}

#[derive(Serialize)]
struct Told {
    items: Vec<Item>,
    /// How many there are in all; `items` are the newest.
    total: usize,
}
#[derive(Serialize)]
struct Item {
    account: String,
    id: String,
    from: String,
    subject: String,
}

/// What came since this phone last asked: what its notification says.
async fn told(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<At>) -> Response {
    let device = match device(&served, &method, &headers, &at).await {
        Ok(device) => device,
        Err(response) => return response,
    };
    let Some(phone) = served.push.phone(&device) else { return empty(StatusCode::NOT_FOUND) };
    let Some(News { items, unsure, last, .. }) = news(&served, &phone, phone.told).await else { return empty(StatusCode::SERVICE_UNAVAILABLE) };
    // What waited to be said may have been read or put away since, on the Mac say.
    let waited: Vec<Arrival> = served.push.lock().late.get(&device).map(|l| l.said_next.iter().map(|(a, _)| a.clone()).collect()).unwrap_or_default();
    let here: Vec<Key> = if waited.is_empty() {
        Vec::new()
    } else {
        let Some(rows) = rows_of(&served, &waited).await else { return empty(StatusCode::SERVICE_UNAVAILABLE) };
        rows.all.into_iter().filter(|r| r.facts.unread).map(|r| r.key).collect()
    };
    let news = {
        let mut inner = served.push.lock();
        let late = inner.late.entry(device.clone()).or_default();
        late.said_next.retain(|(a, _)| here.contains(&a.key) || !waited.iter().any(|w| w.seq == a.seq));
        // Its place goes past those that may yet be sorted: they wait here, and wake it then.
        late.wait_for(unsure, now_ms());
        late.tell(items)
    };
    // What it is told of now doesn't wake it once more, to say nothing.
    served.push.change(&device, |p| (p.woken, p.told) = (p.woken.max(last), last));
    served.push.keep_waiting(&device);
    let total = news.len();
    let items = news.into_iter().rev().take(NEWS).map(|a| Item { account: a.key.account, id: a.key.id, from: a.from, subject: a.subject }).collect();
    json(StatusCode::OK, &Told { items, total })
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Folder {
            let dir = std::env::temp_dir().join(format!("aplos-push-{name}-{}", std::process::id()));
            let _left = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }
    fn phone(device: &str, endpoint: &str) -> Phone {
        Phone { device: device.into(), endpoint: endpoint.into(), what: What::NeedsYou, woken: 3, told: 2, times: Vec::new(), offset: 0, kept_time: 0, codes: false, muted: Vec::new(), waiting: Vec::new(), early: Vec::new(), apple: None }
    }

    /// Thursday 24 December 2026, at this hour and minute UTC.
    fn at(hour: i64, minute: i64) -> i64 {
        1_798_070_400 + hour * 3600 + minute * 60
    }

    #[test]
    fn a_phone_with_set_times_is_woken_at_them_and_at_no_other() {
        let mut p = Phone { times: vec![9 * 60, 13 * 60, 18 * 60], kept_time: at(8, 0), ..phone("a", "https://web.push.apple.com/a") };
        assert_eq!(p.turn(at(8, 59)), Turn::NotYet);
        assert_eq!(p.turn(at(9, 0)), Turn::At(at(9, 0)));
        // Not reached just then: still its turn, for a while.
        assert_eq!(p.turn(at(10, 30)), Turn::At(at(9, 0)));
        p.kept_time = at(9, 0);
        assert_eq!(p.turn(at(9, 1)), Turn::NotYet);
        assert_eq!(p.turn(at(12, 59)), Turn::NotYet);
        assert_eq!(p.turn(at(13, 0)), Turn::At(at(13, 0)));
        // This computer slept from noon to nine: the evening's is over, and nobody is woken at nine.
        assert_eq!(p.turn(at(21, 0)), Turn::Missed(at(18, 0)));
        p.kept_time = at(18, 0);
        assert_eq!(p.turn(at(23, 59)), Turn::NotYet);
        assert_eq!(p.turn(at(24 + 9, 0)), Turn::At(at(24 + 9, 0)));
        // Without times, always.
        p.times.clear();
        assert_eq!(p.turn(at(3, 0)), Turn::Always);
    }

    #[test]
    fn an_app_has_shown_what_came_before_it_was_surely_in_use() {
        let sight = |open, heard| Sight { open, heard, now: NOW };
        // Heard from well after it came; a moment after it, when it may have been leaving; before it.
        assert!(sight(true, Some(NOW)).had(NOW - 4_000) && sight(false, Some(NOW - 1_000)).had(NOW - 5_000));
        assert!(!sight(true, Some(NOW)).had(NOW - 3_000) && !sight(true, Some(NOW - 9_000)).had(NOW - 8_000) && !sight(true, None).had(NOW - 8_000));
        // What it has shown isn't told of again beside something newer.
        let at = |seq, arrived_ms| Arrival { arrived_ms, ..came(seq) };
        let items = [at(5, NOW - 9_000), at(6, NOW - 5_000), at(7, NOW - 1_000)];
        let came_at = |a: &Arrival| a.arrived_ms;
        assert_eq!((sight(false, Some(NOW)).had_to(&items, came_at), sight(false, Some(NOW)).had_to(&items[2..], came_at), sight(true, None).had_to(&items, came_at)), (Some(6), None, None));
        assert_eq!(sight(true, None).asks(&[NOW - 9_000, NOW - 8_000, NOW - 2_000, NOW]), BTreeSet::from([0, 2_500, 4_500]));
        // A code waits seven seconds. One found to be one only now goes at once, unless the app was there in between.
        assert!(!sight(true, None).code_is_due(NOW - 6_000, NOW - 6_000) && sight(true, None).code_is_due(NOW - 7_000, NOW - 7_000));
        assert!(sight(true, Some(NOW - 13_000)).code_is_due(NOW - 15_000, NOW) && !sight(true, Some(NOW - 9_000)).code_is_due(NOW - 15_000, NOW));
        // From before the clock was set back.
        assert!(!sight(true, Some(NOW + 60_000)).had(NOW - 8_000));
        // Only an open connection is waited for, and not for ever.
        assert!(sight(true, None).may_have(NOW - 60_000) && !sight(true, None).may_have(NOW - 75_000) && !sight(false, None).may_have(NOW));
        assert!(!sight(true, None).may_have(NOW + 60_000));
    }

    #[test]
    fn quiet_hours_an_agent_set_before_the_app_ever_did_count() {
        let folder = Folder::new("quiet");
        std::fs::write(folder.0.join("desktop-preferences.json"), r#"{"revision":1,"values":{"quiet_hours":{"enabled":true,"start_min":0,"end_min":1439,"days":"every_day"}}}"#).unwrap();
        let quiet = |app: Option<Quiet>| Push::open(&folder.0, true, app).quiet_now(NOW);
        assert!(quiet(None) && quiet(Some(Arc::new(|| None))));
        // The app's own choice goes first.
        assert!(!quiet(Some(Arc::new(|| Some(inbox_core::QuietHours::default())))));
    }

    #[test]
    fn an_hour_asleep_is_no_hour_of_waiting() {
        let mut late = Late::default();
        late.wait_for(vec![came(4)], NOW);
        late.slept(2 * SORTED_WITHIN);
        assert!(late.look(|_| Place::Unsure, NOW + 2 * SORTED_WITHIN + 5_000).is_empty() && late.waiting().len() == 1);
        assert!(late.look(|_| Place::Unsure, NOW + 3 * SORTED_WITHIN + 5_000).is_empty() && late.waiting().is_empty());
    }

    #[test]
    fn mail_sorted_late_is_news_from_the_moment_it_was_found() {
        let mut late = Late::default();
        late.wait_for(vec![came(4)], NOW);
        assert!(late.look(|_| Place::Unsure, NOW + 5_000).is_empty() && late.wanted.is_empty());
        for later in [600_000, 605_000] {
            assert_eq!(seqs(&late.look(|_| Place::Wanted, NOW + later)), [4]);
        }
        assert_eq!(late.wanted.get(&4), Some(&(NOW + 600_000)));
        let _these = late.woke_for(vec![came(4)], true, NOW + 605_000);
        late.done(&[4], 4);
        assert!(late.wanted.is_empty() && late.waiting().is_empty());
    }

    #[test]
    fn a_set_time_is_over_also_when_nothing_came() {
        let mut p = Phone { times: vec![9 * 60], kept_time: at(8, 0), ..phone("a", "https://web.push.apple.com/a") };
        let turn = p.turn(at(9, 0));
        p.looked((3, 2), 3, false, turn);
        assert_eq!((p.woken, p.told, p.kept_time), (3, 2, at(9, 0)));
        assert_eq!(p.turn(at(9, 1)), Turn::NotYet);
        // Pushed for, but not yet read by the phone; seen in the open app; and a store made anew.
        p.looked((3, 2), 9, false, Turn::Always);
        assert_eq!((p.woken, p.told), (9, 2));
        p.early = vec![7];
        p.looked((9, 2), 9, true, Turn::Always);
        assert!(p.early.is_empty());
        assert_eq!((p.woken, p.told), (9, 9));
        p.looked((9, 9), 1, true, Turn::Always);
        assert_eq!((p.woken, p.told, p.kept_time), (1, 1, at(9, 0)));
        // It asked while it was being woken, and is further by now.
        (p.woken, p.told) = (12, 12);
        p.looked((1, 1), 9, true, Turn::Always);
        assert_eq!((p.woken, p.told), (12, 12));
    }

    /// Between nine and one nobody looks: what was sorted meanwhile isn't too old by then.
    #[test]
    fn mail_sorted_between_two_set_times_is_told_at_the_next() {
        let mut late = Late::default();
        late.wait_for(vec![came(4), came(5)], NOW);
        let found = late.look(|a| if a.seq == 4 { Place::Wanted } else { Place::Unsure }, NOW + 4 * 3_600_000);
        assert_eq!((seqs(&found), late.waiting().iter().map(|w| w.seq).collect::<Vec<_>>()), (vec![4], vec![4]));
    }

    #[test]
    fn set_times_are_the_phones_own_wherever_it_is() {
        // Nine in the morning in Los Angeles is five in the afternoon UTC.
        let mut p = Phone { times: vec![9 * 60], offset: -8 * 60, kept_time: at(12, 0), ..phone("a", "https://web.push.apple.com/a") };
        assert_eq!(p.turn(at(16, 59)), Turn::NotYet);
        assert_eq!(p.turn(at(17, 0)), Turn::At(at(17, 0)));
        p.kept_time = at(17, 0);
        // Flown to Tokyo: the next nine o'clock there is midnight UTC.
        p.offset = 9 * 60;
        assert_eq!(p.turn(at(23, 59)), Turn::NotYet);
        assert_eq!(p.turn(at(24, 0)), Turn::At(at(24, 0)));
        // Half an hour off the hour, and a time just after midnight.
        let p = Phone { times: vec![5], offset: 5 * 60 + 30, kept_time: at(12, 0), ..phone("b", "https://web.push.apple.com/b") };
        assert_eq!(p.turn(at(18, 34)), Turn::NotYet);
        assert_eq!(p.turn(at(18, 35)), Turn::At(at(18, 35)));
    }

    #[test]
    fn a_phone_kept_before_there_were_times_is_as_it_was() {
        let old: Phone = serde_json::from_str(r#"{"device":"a","endpoint":"https://web.push.apple.com/a","what":"all","woken":3,"told":2}"#).unwrap();
        assert_eq!(old.turn(at(3, 0)), Turn::Always);
        assert!(!serde_json::to_string(&old).unwrap().contains("times"));
    }

    fn came(seq: i64) -> Arrival {
        Arrival { seq, key: Key::new("a", format!("t{seq}")), message: format!("m{seq}"), from: "Ben".into(), address: None, subject: String::new(), preview: String::new(), arrived_ms: 0, date_ms: 0, watched: false, code_to_copy: None, code_verified: false, security_alert: false, body_incomplete: false, held_back: false }
    }
    /// The row of `came(1)`: unread, sorted for good, and not in Needs you.
    fn row() -> Summary {
        let mut row: Summary = serde_json::from_value(serde_json::json!({
            "key": Key::new("a", "t1"), "participants": "Ben", "people": [], "lead": "Ben", "mailboxes": [], "fresh": false,
            "facts": { "account": "a", "id": "t1", "subject": "", "date": 0, "category": "", "team": false, "unread": true, "starred": false, "attachment": false, "invite": false, "messages": 1, "sender": "Ben", "preview": "", "sender_address": null, "unread_count": 1, "draft": false, "basis": "", "arrived_at": null },
        }))
        .unwrap();
        row.triage = Some(inbox_api::triage::ThreadTriageRow { state: TriageState::Ready, section: Some(HomeSection::Updates), ..Default::default() });
        row
    }
    fn needs_you(mut r: Summary) -> Summary {
        r.triage.as_mut().unwrap().section = Some(HomeSection::NeedsYou);
        r
    }
    const NOW: i64 = 1_798_140_000_000;

    #[test]
    fn what_notifies_is_decided_here_for_every_phone() {
        let (needs, all) = (phone("a", ""), Phone { what: What::All, ..phone("a", "") });
        let at = |p: &Phone, a: &Arrival, r: Summary| place(p, a, Some(&r), NOW);
        let a = came(1);
        assert_eq!((at(&needs, &a, row()), at(&all, &a, row())), (Place::Elsewhere, Place::Wanted));
        assert_eq!(at(&needs, &a, needs_you(row())), Place::Wanted);
        // One the person follows counts wherever it is sorted.
        assert_eq!(at(&needs, &Arrival { watched: true, ..came(1) }, row()), Place::Wanted);
        // Not sorted for good yet, or not at all.
        let mut waiting = row();
        waiting.triage.as_mut().unwrap().state = TriageState::Seeded;
        assert_eq!(at(&needs, &a, waiting.clone()), Place::Unsure);
        // Followed only while it waits: no news for that. Sorted into Needs you it is.
        let followed = Arrival { watched: true, ..came(1) };
        assert_eq!(at(&needs, &followed, waiting.clone()), Place::Wanted);
        assert_eq!((place_of_waiting(&needs, &followed, Some(&waiting), NOW), place_of_waiting(&needs, &followed, Some(&needs_you(waiting.clone())), NOW)), (Place::Unsure, Place::Wanted));
        assert_eq!(at(&needs, &a, Summary { triage: None, ..row() }), Place::Unsure);
        for p in [&needs, &all] {
            // Read, put away, warned of, or of an account that is muted.
            let mut read = needs_you(row());
            read.facts.unread = false;
            assert_eq!(at(p, &a, read), Place::Elsewhere);
            assert_eq!(place(p, &a, None, NOW), Place::Elsewhere);
            assert_eq!(at(p, &a, Summary { warning: Some("Not Ana's usual address".into()), ..needs_you(row()) }), Place::Elsewhere);
            assert_eq!(at(&Phone { muted: vec!["a".into()], ..(*p).clone() }, &a, needs_you(row())), Place::Elsewhere);
        }
    }

    #[test]
    fn a_name_that_may_be_borrowed_is_not_shown() {
        let a = Arrival { from: "Ana Reyes".into(), address: Some("ana@else.example".into()), ..came(1) };
        let mut odd = row();
        assert_eq!(as_it_may_be_named(a.clone(), Some(&odd)).from, "Ana Reyes");
        odd.impostor = Some(inbox_api::Impostor::Name { usual: "ana@work.example".into(), asks: None });
        assert_eq!(as_it_may_be_named(a.clone(), Some(&odd)).from, "ana@else.example");
        assert_eq!(as_it_may_be_named(Arrival { address: None, ..a }, Some(&odd)).from, "");
    }

    #[test]
    fn a_login_code_is_the_new_mails_own_and_counts_by_the_macs_rule() {
        let codes = Phone { what: What::None, codes: true, ..phone("a", "") };
        let mail = |subject: &str, preview: &str, code: Option<&str>| Arrival { subject: subject.into(), preview: preview.into(), arrived_ms: NOW, date_ms: NOW, code_to_copy: code.map(Into::into), ..came(1) };
        let listed = |a: &Arrival| {
            let mut r = row();
            (r.facts.subject, r.facts.preview, r.facts.date) = (a.subject.clone(), a.preview.clone(), a.date_ms);
            r
        };
        let a = mail("Your login code", "Your login code is 482913. It expires in 10 minutes.", Some("482913"));
        let said = |a: &Arrival, r: &Summary, now| signin(a, r, now).map(|s| s.code);
        assert_eq!(signin(&a, &listed(&a), NOW), Some(tell::SignIn { link: false, code: Some("482913".into()), ends: NOW + 600_000 }));
        assert_eq!(place(&codes, &a, Some(&listed(&a)), NOW), Place::Wanted);
        // The preview ends inside it, and the row still has the conversation's last one: told of, without a code.
        let half = mail("Your login code", "Your login code is 4829", None);
        let mut before = listed(&half);
        before.signin = Some(inbox_api::SignInFacts { code_to_copy: Some("111111".into()), ..Default::default() });
        assert_eq!((said(&half, &before, NOW), place(&codes, &half, Some(&before), NOW)), (Some(None), Place::Wanted));
        // Something newer came in its conversation: what the row says is that one's.
        let mut newer = listed(&a);
        newer.facts.date = NOW + 1;
        assert_eq!(said(&a, &newer, NOW), None);
        // A link, on the sender's own site and nowhere else.
        let link = |url: &str| Arrival { address: Some("login@harbor.example".into()), ..mail("Sign in to Harbor", &format!("Sign in: {url}"), None) };
        let (own, other) = (link("https://harbor.example/s/abc"), link("https://quietpost.example/s/abc"));
        assert!(signin(&own, &listed(&own), NOW).is_some_and(|s| s.link && s.code.is_none()));
        assert_eq!((place(&codes, &own, Some(&listed(&own)), NOW), place(&codes, &other, Some(&listed(&other)), NOW)), (Place::Wanted, Place::Elsewhere));
        // Run out; a device's; an alert; or from somebody who may not be who they say.
        assert_eq!(said(&a, &listed(&a), NOW + 600_000), None);
        let mut device = listed(&a);
        device.signin = Some(inbox_api::SignInFacts { device_code: true, ..Default::default() });
        assert_eq!(said(&a, &device, NOW), None);
        for (subject, preview) in [("New sign-in to your account", "We noticed a new sign-in. If this wasn't you, change your password."), ("Lunch", "Friday at one?")] {
            let other = mail(subject, preview, None);
            assert_eq!((said(&other, &listed(&other), NOW), place(&codes, &other, Some(&listed(&other)), NOW)), (None, Place::Elsewhere), "{subject}");
        }
        assert_eq!(said(&a, &Summary { warning: Some("Not Harbor's address".into()), ..listed(&a) }, NOW), None);
        assert_eq!(said(&a, &Summary { impostor: Some(inbox_api::Impostor::Name { usual: "ana@work.example".into(), asks: None }), ..listed(&a) }, NOW), None);
        // Somebody who wants no codes, and a browser's phone, hears of none.
        assert_eq!(place(&phone("a", ""), &a, Some(&listed(&a)), NOW), Place::Elsewhere);

        // Unverified heuristic codes on non-sign-in / non-English mail never announce on iPhone,
        // while a verified arrival code announces with its exact verified code.
        for (subject, preview, unverified_code) in [
            ("Release notes v4.2", "Improved authentication code reliability on TLS13 connections in 2026.", "TLS13"),
            ("Ihr Bestätigungscode für Birkenwald Cloud", "Bestätigungscode: 482916. Dieser Code ist bereits abgelaufen und wurde ungültig gemacht.", "482916"),
            ("Bestätigungscode: 5920481", "Dein Bestätigungscode lautet 5920481. Er läuft in 10 Minuten ab.", "5920481"),
        ] {
            let bad = mail(subject, preview, Some(unverified_code));
            assert_eq!(signin(&bad, &listed(&bad), NOW), None, "{subject}");
            assert_eq!(place(&codes, &bad, Some(&listed(&bad)), NOW), Place::Elsewhere, "{subject}");
        }
        let verified_de = Arrival {
            code_verified: true,
            ..mail(
                "Ihr Einmalcode für Nordlicht Cloud",
                "Bitte geben Sie folgenden Bestätigungscode ein, um sich bei Nordlicht Cloud anzumelden: 529-408. 10117 Berlin",
                Some("529408"),
            )
        };
        assert_eq!(said(&verified_de, &listed(&verified_de), NOW), Some(Some("529408".into())));
        assert_eq!(place(&codes, &verified_de, Some(&listed(&verified_de)), NOW), Place::Wanted);
        // Even if an unverified heuristic code is present alongside a verified row code, the verified code wins.
        let unverified_distractor = mail("Ihr Einmalcode für Nordlicht Cloud", "Bestätigungscode: 529-408. 10117 Berlin", Some("10117"));
        let mut with_verified_row = listed(&unverified_distractor);
        with_verified_row.signin = Some(inbox_api::SignInFacts { code: Some("529408".into()), ..Default::default() });
        assert_eq!(said(&unverified_distractor, &with_verified_row, NOW), Some(Some("529408".into())));
    }

    #[test]
    fn a_store_made_anew_does_not_silence_a_phone() {
        let page = |items: Vec<Arrival>, last| inbox_api::ArrivalPage { items, last };
        // Our place was 900; the new store has got to 12.
        assert_eq!(read_on(&page(vec![], 12)), (12, false));
        assert_eq!(read_on(&page(vec![came(4), came(7)], 9)), (7, true));
        assert_eq!(read_on(&page(vec![came(4), came(9)], 9)), (9, false));
    }

    #[test]
    fn phones_kept_before_there_were_iphones_are_still_there_and_an_iphone_needs_no_web_key() {
        let folder = Folder::new("older");
        let push = Push::open(&folder.0, true, None);
        let key = push.key().unwrap();
        let web: serde_json::Value = serde_json::from_slice(&std::fs::read(folder.0.join(FILE)).unwrap()).unwrap();
        std::fs::write(folder.0.join(FILE), serde_json::json!({ "key": web["key"], "phones": [{ "device": "a", "endpoint": "https://web.push.apple.com/a", "what": "all", "woken": 3, "told": 2 }] }).to_string()).unwrap();
        let push = Push::open(&folder.0, true, None);
        assert_eq!((push.key().unwrap(), push.phone("a").unwrap().what), (key, What::All));
        let apple = serde_json::json!({ "token": "0a", "topic": "a.b.c", "sandbox": true, "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8", "badge": false });
        std::fs::write(folder.0.join(FILE), serde_json::json!({ "key": "bm90IGEga2V5", "phones": [{ "device": "i", "endpoint": "", "what": "none", "woken": 3, "told": 2, "codes": true, "apple": apple }] }).to_string()).unwrap();
        assert!(Push::open(&folder.0, true, None).phone("i").unwrap().apple.is_some());
    }

    fn seqs(items: &[Arrival]) -> Vec<i64> {
        items.iter().map(|a| a.seq).collect()
    }

    /// The model needs its minutes: mail it puts into Needs you after the first look wakes the phone
    /// then, once, and is said although the phone has read past it.
    #[test]
    fn mail_that_is_sorted_late_still_wakes_the_phone() {
        let mut late = Late::default();
        late.wait_for(vec![came(4), came(5), came(6)], NOW);
        assert!(late.look(|_| Place::Unsure, NOW + 5_000).is_empty());
        let sorted = |a: &Arrival| match a.seq {
            5 => Place::Wanted,
            6 => Place::Elsewhere,
            _ => Place::Unsure,
        };
        assert_eq!(seqs(&late.look(sorted, NOW + 60_000)), [5]);
        // The push didn't go through: found again at the next try, and news since it was found first.
        let found = late.look(sorted, NOW + 70_000);
        assert_eq!(seqs(&found), [5]);
        let these = late.woke_for(found, false, NOW + 70_000);
        late.not_woken(these);
        assert_eq!((seqs(&late.look(sorted, NOW + 72_000)), late.wanted.get(&5), late.said_next.len()), (vec![5], Some(&(NOW + 60_000)), 0));
        let found = late.look(sorted, NOW + 73_000);
        let these = late.woke_for(found, false, NOW + 73_000);
        assert!(late.look(sorted, NOW + 75_000).is_empty());
        // Since when, is known until it has asked: opened before that, the app has shown it.
        late.done(&[5], 4);
        assert_eq!(late.wanted.get(&5), Some(&(NOW + 60_000)));
        // Asked, it says that one beside what came after, each once.
        assert_eq!(seqs(&late.tell(vec![came(5), came(9)])), [5, 9]);
        assert!(late.tell(Vec::new()).is_empty());
        // Asked before the push service had answered, and that was a no: told is told.
        late.not_woken(these);
        assert!(late.look(sorted, NOW + 77_000).is_empty());
        // One that nobody sorts isn't looked at for ever.
        assert!(late.look(sorted, NOW + SORTED_WITHIN).is_empty());
        assert!(late.unsure.is_empty());
    }

    /// An iPhone's push says it all; but one that didn't go through has said nothing.
    #[test]
    fn what_an_iphone_was_told_of_is_not_kept_for_later() {
        let mut late = Late::default();
        late.wait_for(vec![came(4), came(5)], NOW);
        let found = late.look(|_| Place::Wanted, NOW + 1_000);
        let these = late.woke_for(found, false, NOW + 1_000);
        late.not_woken(these);
        let found = late.look(|_| Place::Wanted, NOW + 9_000);
        assert_eq!((seqs(&found), late.said_next.len()), (vec![4, 5], 0));
        let these = late.woke_for(found, false, NOW + 9_000);
        late.said(&these);
        assert!(late.said_next.is_empty() && late.unsure.is_empty());
        // A service that starts anew reads the feed again as well: nothing waits twice.
        let waiting = [Waiting { seq: 6, since: NOW }];
        late.wait_for(vec![came(6)], NOW);
        late.again(&waiting, vec![came(6)], NOW);
        assert_eq!(late.waiting().len(), 1);
    }

    #[test]
    fn what_waits_to_be_sorted_outlives_an_update() {
        let folder = Folder::new("waiting");
        let push = Push::open(&folder.0, true, None);
        push.key().unwrap();
        push.put(phone("a", "https://web.push.apple.com/a")).unwrap();
        // Its first look: nothing waited from before.
        push.take_up("a", Vec::new(), Vec::new());
        push.lock().late.entry("a".into()).or_default().wait_for(vec![came(4), came(5)], NOW);
        push.keep_waiting("a");
        // The new service reads the feed again from there; 4 has been read since, 6 is another story.
        let phone = Push::open(&folder.0, true, None).phone("a").unwrap();
        // It asks for its news before the first look: the file isn't emptied by that.
        let again = Push::open(&folder.0, true, None);
        let _news = again.lock().late.entry("a".into()).or_default().tell(Vec::new());
        again.keep_waiting("a");
        assert_eq!(again.phone("a").unwrap().waiting.len(), 2);
        again.take_up("a", phone.waiting.clone(), vec![came(5), came(6)]);
        again.keep_waiting("a");
        // Its hour begins again: nobody sorted anything while the service was off.
        let waits = again.phone("a").unwrap().waiting;
        assert!(waits.len() == 1 && waits[0].seq == 5 && waits[0].since > NOW - SORTED_WITHIN);
        let mut late = again.lock().late.remove("a").unwrap();
        assert_eq!(seqs(&late.look(|_| Place::Wanted, NOW + 60_000)), [5]);
        // A clock set back by a year doesn't keep it for a year.
        assert!(late.look(|_| Place::Unsure, NOW - 365 * 86_400_000).is_empty() && late.unsure.is_empty());
    }

    /// Between two set times: what counts is when it came into Needs you, not when it came.
    #[test]
    fn mail_is_news_from_when_the_phone_wants_it() {
        let mut late = Late::default();
        late.scan(&[came(4)], vec![came(5)], 5, NOW);
        // Looked at again from the start of the feed, as at a set time: nothing twice, and no time is set anew.
        late.scan(&[came(4)], vec![came(5)], 5, NOW + 5_000);
        assert_eq!((late.unsure.len(), late.wanted.get(&4), late.wanted.get(&5)), (1, Some(&NOW), None));
        // The app was there until now, and closed. Then the other is sorted, too.
        let heard = NOW + 20_000;
        assert_eq!(seqs(&late.look(|_| Place::Wanted, NOW + 30_000)), [5]);
        let sight = Sight { open: false, heard: Some(heard), now: NOW + 3_600_000 };
        assert_eq!((sight.had(late.wanted[&4]), sight.had(late.wanted[&5])), (true, false));
        // Sorted away again: then it isn't.
        assert!(late.look(|_| Place::Unsure, NOW + 40_000).is_empty() && !late.wanted.contains_key(&5));
        late.look(|_| Place::Wanted, NOW + 50_000);
        late.done(&[4, 5], 5);
        assert!(late.unsure.is_empty() && late.wanted.is_empty());
    }

    /// Nothing is known of it: it is from now, and stays from then at every later look. A new time each time would never let
    /// the open app have shown it.
    #[test]
    fn what_nobody_knows_the_time_of_is_from_the_first_look() {
        let folder = Folder::new("since");
        let push = Push::open(&folder.0, true, None);
        let (p, all) = (phone("a", "https://web.push.apple.com/a"), Phone { what: What::All, ..phone("b", "https://web.push.apple.com/b") });
        assert_eq!(push.since(&p, &[&[came(4)]], NOW)(&came(4)), NOW);
        assert_eq!(push.since(&p, &[&[came(4)], &[came(5)]], NOW + 5_000)(&came(4)), NOW);
        assert_eq!(push.since(&p, &[], NOW + 9_000)(&came(5)), NOW + 5_000);
        // All mail counts from when it came, and nothing is kept for it.
        assert_eq!(push.since(&all, &[&[came(4)]], NOW)(&came(4)), 0);
        assert!(!push.lock().late.contains_key("b"));
        // Watched before it is sorted: wanted already, and the look at what isn't sorted leaves its time alone.
        let mut inner = push.lock();
        let late = inner.late.get_mut("a").unwrap();
        late.wait_for(vec![Arrival { watched: true, ..came(4) }, came(5)], NOW);
        assert!(late.look(|_| Place::Unsure, NOW + 10_000).is_empty());
        assert_eq!((late.wanted.get(&4), late.wanted.get(&5)), (Some(&NOW), None));
    }

    /// It leaves Needs you, and comes back: then it is news from when it came back.
    #[test]
    fn mail_that_is_wanted_no_more_loses_its_time() {
        let mut late = Late::default();
        late.scan(&[came(4), came(5)], vec![came(6), came(7), came(8)], 8, NOW);
        assert_eq!(late.look(|_| Place::Wanted, NOW + 1_000).len(), 3);
        // Of those that waited one is read, one is sorted anew, and one stays. The feed has no more of the rest than one.
        late.look(|a| [Place::Elsewhere, Place::Unsure, Place::Wanted][usize::try_from(a.seq - 6).unwrap()], NOW + 5_000);
        late.still(&[came(4)], 3, 8);
        let mut left: Vec<(i64, i64)> = late.wanted.iter().map(|(seq, at)| (*seq, *at)).collect();
        left.sort_unstable();
        assert_eq!(left, [(4, NOW), (8, NOW + 1_000)]);
        late.look(|_| Place::Wanted, NOW + 9_000);
        assert_eq!(late.wanted.get(&7), Some(&(NOW + 9_000)));
        // Only what was read of the feed says anything.
        late.still(&[], 4, 5);
        assert!(late.wanted.contains_key(&4) && late.wanted.contains_key(&8));
        // A phone nobody uses: the newest are kept.
        let many: Vec<Arrival> = (10..510).map(came).collect();
        late.scan(&many, Vec::new(), 509, NOW + 10_000);
        assert_eq!((late.wanted.len(), late.wanted.keys().min().copied()), (TIMED, Some(310)));
    }

    /// Two are sorted within a second: the phone, woken for the first, is told of both, and not woken again.
    #[test]
    fn what_is_told_with_the_rest_wakes_the_phone_no_more() {
        let mut late = Late::default();
        late.wait_for(vec![came(4), came(5)], NOW);
        let found = late.look(|a| if a.seq == 4 { Place::Wanted } else { Place::Unsure }, NOW + 1_000);
        let _these = late.woke_for(found, false, NOW + 1_000);
        // It asks: the feed has both in Needs you by now.
        assert_eq!(seqs(&late.tell(vec![came(4), came(5)])), [4, 5]);
        assert!(late.look(|_| Place::Wanted, NOW + 5_000).is_empty() && late.unsure.is_empty() && late.wanted.is_empty());
    }

    #[test]
    fn mail_sorted_late_while_the_app_is_open_is_no_news_later() {
        let mut late = Late::default();
        late.wait_for(vec![came(4)], NOW);
        let found = late.look(|_| Place::Wanted, NOW);
        let _these = late.woke_for(found, true, NOW);
        assert!(late.tell(Vec::new()).is_empty() && late.unsure.is_empty());
        // Woken for two, and opened before it asked. The second was found after the app was last heard from.
        for (seq, found) in [(5, NOW + 1_000), (6, NOW + 30_000)] {
            late.wait_for(vec![came(seq)], NOW);
            let these = late.look(|_| Place::Wanted, found);
            let _these = late.woke_for(these, false, found);
        }
        late.seen(|found| Sight { open: true, heard: Some(NOW + 20_000), now: NOW + 40_000 }.had(found));
        assert_eq!(seqs(&late.tell(Vec::new())), [6]);
        late.wait_for((0..500).map(came).collect(), NOW);
        assert_eq!((late.unsure.len(), late.unsure[0].0.seq), (UNSORTED, 300));
    }

    #[test]
    fn with_no_phone_there_is_no_key_no_file_and_nothing_to_watch() {
        let folder = Folder::new("nobody");
        let push = Push::open(&folder.0, true, None);
        assert!(push.nobody() && push.http.get().is_none() && push.lock().signer.is_none());
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 0);
        push.put(phone("a", "https://web.push.apple.com/a")).unwrap();
        assert!(!push.nobody());
        push.forget(|_| true).unwrap();
        assert!(push.nobody());
    }

    #[test]
    fn only_a_browsers_own_push_service_is_ever_sent_to() {
        for good in ["https://web.push.apple.com/QGx", "https://fcm.googleapis.com/fcm/send/a:b", "https://updates.push.services.mozilla.com/wpush/v2/x", "https://db5p.notify.windows.com/w/?token=x"] {
            assert!(origin(good).is_some(), "{good}");
        }
        for bad in [
            "http://web.push.apple.com/x",
            "https://web.push.apple.com.example.com/x",
            "https://example.com/web.push.apple.com",
            "https://web.push.apple.com@example.com/x",
            "https://example.com#.push.apple.com",
            "https://web.push.apple.com:8443/x",
            "https://.push.apple.com/x",
            "https://127.0.0.1/x",
            "http://127.0.0.1:49731/api/service/stop",
            "https://fcm.googleapis.com.evil.example/x",
            "https://fcm.googleapis.com\\@evil.example/x",
            "https://web.push.apple.com/a b",
            "",
        ] {
            assert!(origin(bad).is_none(), "{bad}");
        }
        assert_eq!(origin("https://web.push.apple.com/QGx").as_deref(), Some("https://web.push.apple.com"));
    }

    #[test]
    fn the_signature_is_for_one_push_service_and_says_nothing_of_the_person() {
        let folder = Folder::new("vapid");
        let push = Push::open(&folder.0, true, None);
        let key = push.key().unwrap();
        let header = push.authorization("https://web.push.apple.com", 1_800_000_000).unwrap();
        let (token, k) = header.strip_prefix("vapid t=").unwrap().split_once(", k=").unwrap();
        assert_eq!(k, key);
        let point = URL_SAFE_NO_PAD.decode(k).unwrap();
        assert_eq!((point.len(), point[0]), (65, 4));
        let (signed, signature) = token.rsplit_once('.').unwrap();
        ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, &point).verify(signed.as_bytes(), &URL_SAFE_NO_PAD.decode(signature).unwrap()).unwrap();
        let claims: serde_json::Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(signed.split_once('.').unwrap().1).unwrap()).unwrap();
        assert_eq!(claims, serde_json::json!({ "aud": "https://web.push.apple.com", "exp": 1_800_043_200_u64, "sub": "https://example.com/" }));
        // The same one for hours, another for another service, a new one after.
        assert_eq!(push.authorization("https://web.push.apple.com", 1_800_010_000).unwrap(), header);
        assert_ne!(push.authorization("https://fcm.googleapis.com", 1_800_010_000).unwrap(), header);
        assert_ne!(push.authorization("https://web.push.apple.com", 1_800_030_000).unwrap(), header);
    }

    #[test]
    fn one_that_did_not_go_through_waits_longer_each_time() {
        let folder = Folder::new("later");
        let push = Push::open(&folder.0, true, None);
        let at = Instant::now();
        let after = |secs: u64| at + Duration::from_secs(secs);
        assert!(!push.waits("a", at));
        push.put_off("a", None, at);
        assert!(push.waits("a", after(9)) && !push.waits("a", after(11)));
        push.put_off("a", None, at);
        assert!(push.waits("a", after(19)) && !push.waits("a", after(21)));
        // As long as it asks for, but never past an hour.
        push.put_off("a", Some(Duration::from_secs(120)), at);
        assert!(push.waits("a", after(119)) && !push.waits("a", after(121)));
        for _ in 0..40 {
            push.put_off("a", Some(Duration::from_secs(1 << 40)), at);
        }
        assert!(push.waits("a", after(3599)) && !push.waits("a", after(3601)));
        assert!(!push.waits("b", at));
    }

    #[test]
    fn what_is_kept_survives_a_restart_and_a_phone_is_kept_once() {
        let folder = Folder::new("kept");
        let push = Push::open(&folder.0, true, None);
        let key = push.key().unwrap();
        push.put(phone("a", "https://web.push.apple.com/1")).unwrap();
        push.put(phone("b", "https://web.push.apple.com/2")).unwrap();
        // The same phone, signed in again; and one that turned it on again.
        push.put(phone("c", "https://web.push.apple.com/1")).unwrap();
        push.put(Phone { what: What::All, ..phone("b", "https://web.push.apple.com/3") }).unwrap();
        let again = Push::open(&folder.0, true, None);
        assert_eq!(again.key().unwrap(), key);
        assert_eq!(again.phone("a"), None);
        assert_eq!(again.phone("c").unwrap().endpoint, "https://web.push.apple.com/1");
        assert_eq!(again.phone("b").unwrap().what, What::All);
        again.forget(|p| p.device == "b").unwrap();
        assert_eq!(Push::open(&folder.0, true, None).phone("b"), None);
        // A key that can't be read takes the phones with it: they were subscribed to that key.
        std::fs::write(folder.0.join(FILE), r#"{"key":"bm90IGEga2V5","phones":[{"device":"c","endpoint":"https://web.push.apple.com/1","what":"all","woken":1,"told":1}]}"#).unwrap();
        assert_eq!(Push::open(&folder.0, true, None).phone("c"), None);
    }

    #[test]
    fn older_row_signin_code_is_not_copied_onto_newer_arrival() {
        let a = Arrival {
            subject: "Your login code".into(),
            preview: "Your login code is 4829".into(),
            arrived_ms: NOW,
            date_ms: NOW,
            code_to_copy: None,
            ..came(1)
        };
        let mut stale = row();
        stale.facts.subject = a.subject.clone();
        stale.facts.preview = a.preview.clone();
        // Row is older than this arrival and still holds an earlier message's code.
        stale.facts.date = NOW - 5_000;
        stale.signin = Some(inbox_api::SignInFacts { code: Some("111111".into()), ..Default::default() });
        let found = signin(&a, &stale, NOW).expect("still recognized as a sign-in");
        assert_eq!(found.code, None, "must not copy an older row's code onto a newer arrival");

        // When the row's date is at least this arrival's, its code does count.
        let mut current = stale;
        current.facts.date = NOW;
        assert_eq!(signin(&a, &current, NOW).and_then(|s| s.code).as_deref(), Some("111111"));
    }

    /// Seeds a minimal fixture profile with `letters` unread inbox messages and no arrivals yet.
    fn seed_profile(profile: &Path, letters: usize) {
        use inbox_source as s;
        let mut store = inbox_store::Store::create(profile, None, true).expect("store");
        store.init_credentials().expect("credentials");
        store.init_google().expect("google");
        store.init_outbox().expect("outbox");
        store.init_submissions().expect("submissions");
        store.init_attachments().expect("attachments");
        store.init_search().expect("search");
        store.init_local_journal().expect("journal");
        store.enable_projection(0).expect("lists");
        let acc = "acc";
        let inbox = || s::Collection { key: format!("{acc}:INBOX"), name: "Inbox".into(), role: s::Role::Inbox };
        store
            .register(&s::Discovery {
                account: acc.into(),
                name: "Work".into(),
                source_kind: "synthetic".into(),
                identity: s::Actor { name: "Bea".into(), endpoint: Some("bea@home.test".into()) },
                mark_hue: 200.0,
                filing: s::Filing::Folders,
                capabilities: vec![],
                stream: "seed".into(),
                collections: vec![inbox()],
                label_colors: vec![],
            })
            .expect("account");
        let ts = now_ms();
        let mut changes = vec![s::Change::Collection(inbox())];
        for n in 0..letters {
            changes.push(s::Change::Conversation(s::Conversation { key: format!("c{n}"), title: format!("Letter {n}"), last_ms: ts, category: "People".into(), team: false }));
            changes.push(s::Change::Entry(s::Entry {
                size_estimate: None,
                key: format!("m{n}"),
                conversation: format!("c{n}"),
                author: s::Actor { name: "Mara".into(), endpoint: Some("mara@friends.test".into()) },
                to: vec![s::Actor { name: "Bea".into(), endpoint: Some("bea@home.test".into()) }],
                cc: vec![],
                date_ms: ts,
                preview: "The beans are up.".into(),
                unread: true,
                starred: false,
                collections: vec![format!("{acc}:INBOX")],
                parts: vec![],
                quoted: None,
                invite: None,
            }));
        }
        store.ingest(acc, "seed", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("ingest");
        for n in 0..letters {
            let text = "The beans are up.";
            let part = s::Part { charset: Some("utf-8".into()), cid: None, key: "p1".into(), media_type: "text/plain".into(), filename: None, bytes: text.len() as u64, size_estimated: false, downloadable: true };
            store.cache_message_parts(acc, &format!("m{n}"), Some(vec![part]), vec![("p1".into(), text.as_bytes().to_vec(), Some(text.to_owned()))], None, false).expect("parts");
        }
    }

    fn note_arrival(profile: &Path, n: usize) {
        let db = rusqlite::Connection::open(profile.join("inbox.sqlite")).expect("db");
        db.busy_timeout(Duration::from_secs(10)).expect("timeout");
        db.execute("INSERT INTO arrival(a,entry,conversation,at_ms) VALUES('acc','m'||?1,'c'||?1,?2)", rusqlite::params![n, now_ms()]).expect("arrival");
    }

    /// Starts a tiny stand-in APNs server whose reply sequence is controlled by `replies`.
    /// When `replies` is empty it repeats `default_reply`. Returns `(base_url, hit_counter, task)`.
    async fn fake_apns(
        replies: Arc<Mutex<std::collections::VecDeque<(u16, String)>>>,
        default_reply: Arc<Mutex<(u16, String)>>,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().unwrap().port();
        let app = Router::new().fallback(move || {
            let hits = hits_clone.clone();
            let replies = replies.clone();
            let default_reply = default_reply.clone();
            async move {
                hits.fetch_add(1, Ordering::Relaxed);
                let (code, reason) = replies.lock().unwrap().pop_front().unwrap_or_else(|| default_reply.lock().unwrap().clone());
                let status = StatusCode::from_u16(code).unwrap_or(StatusCode::OK);
                let body = if reason.is_empty() { String::new() } else { serde_json::json!({ "reason": reason }).to_string() };
                Response::builder().status(status).body(Body::from(body)).unwrap()
            }
        });
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://127.0.0.1:{port}"), hits, task)
    }

    async fn call_main(served: &Arc<Served>, method: Method, path: &str, bearer: &str, body: Option<serde_json::Value>) -> (StatusCode, serde_json::Value) {
        use std::net::{IpAddr, Ipv4Addr};
        use tower_service::Service as _;

        let mut app = crate::http::router(served.clone());
        let places = Arc::new(crate::connections::Places::new(64, served.guard.clone()));
        let place = places.admit_from(crate::guard::Via::Loopback, IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("admit");
        let mut builder = axum::extract::Request::builder()
            .method(method)
            .uri(path)
            .header(axum::http::header::HOST, format!("127.0.0.1:{}", served.port))
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {bearer}"));
        let body = match body {
            Some(v) => {
                builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let mut req = builder.body(body).unwrap();
        req.extensions_mut().insert(place);
        let resp = app.call(req).await.unwrap();
        let status = resp.status();
        let bytes = http::read(resp.into_body(), 64 * 1024, Duration::from_secs(5)).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
    }

    #[tokio::test]
    async fn linked_mac_out_of_touch_pauses_push_and_reports_apart_until_back_in_touch() {
        let dir = std::env::temp_dir().join(format!("aplos-push-linked-apart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        seed_profile(&dir, 4);
        let served = crate::mesh::routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        served.push.set_test_apple_key().await;

        let (base, hits, server) = fake_apns(Arc::new(Mutex::new(Default::default())), Arc::new(Mutex::new((200, String::new())))).await;
        *served.push.apns_base.lock().unwrap() = Some(base);

        // Pair a phone that signs in by its key, and register it for Apple push.
        let (id_key, _) = inbox_mesh::Identity::generate().unwrap();
        let device = inbox_mesh::device_id(&id_key.public());
        served.mesh.add_device("iPhone", id_key.public()).unwrap();
        let until = served.mesh.vouches_until().unwrap();
        let session = served.auth.issue_for_key(&device, "iPhone", &id_key.public().text(), until).unwrap().unwrap();
        let reg = serde_json::json!({
            "apple": {
                "token": "aa".repeat(32),
                "topic": "me.kainoa.aplos.ios",
                "sandbox": true,
                "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            },
            "what": "all",
            "show": "words",
        });
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &session.token, Some(reg)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        // A lone Mac is never affected: an arrival is delivered normally.
        note_arrival(&dir, 0);
        look(&served).await;
        assert_eq!(hits.load(Ordering::Relaxed), 1, "lone Mac must notify normally");
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!((st, about["apple"]["trouble"].clone()), (StatusCode::OK, serde_json::Value::Null));

        // Link a second Mac that has been out of touch (compared_ms = None -> vouches_until() == None).
        served.mesh.link_peer_for_test(None);
        assert!(served.mesh.vouches_until().is_none());

        // GET /api/push reports trouble = "apart", while on & ready stay true and push.json never stores "apart".
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(about["on"], serde_json::json!(true));
        assert_eq!(about["apple"]["on"], serde_json::json!(true));
        assert_eq!(about["apple"]["ready"], serde_json::json!(true));
        assert_eq!(about["apple"]["trouble"], serde_json::json!("apart"));
        let disk = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(!disk.contains("apart"), "apart must never be written into push.json");

        // A key or topic trouble takes precedence over "apart".
        served.push.change_apple(&device, |a| a.trouble = Some(Trouble::Key));
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!((st, about["apple"]["trouble"].clone()), (StatusCode::OK, serde_json::json!("key")));
        served.push.change_apple(&device, |a| a.trouble = None);

        // While out of touch, new mail arrives: nothing is sent and woken does not advance.
        let woken_before = served.push.phone(&device).unwrap().woken;
        note_arrival(&dir, 1);
        look(&served).await;
        assert_eq!(hits.load(Ordering::Relaxed), 1, "nothing sent while linked Mac is out of touch");
        assert_eq!(served.push.phone(&device).unwrap().woken, woken_before, "woken must not advance while paused");

        // Also check carry::iphone directly refuses to send while out of touch.
        let phone = served.push.phone(&device).unwrap();
        let res = carry::iphone(&served, &phone, &[came(99)], &[]).await;
        assert_eq!(res, Woke::Paused);
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        // Back in touch: trouble clears and the waiting mail is sent.
        served.mesh.set_compared_for_test(Some(now_ms()));
        assert!(served.mesh.vouches_until().is_some());
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!((st, about["apple"]["trouble"].clone()), (StatusCode::OK, serde_json::Value::Null));
        look(&served).await;
        assert_eq!(hits.load(Ordering::Relaxed), 2, "resumes sending once linked Mac is back in touch");
        assert!(served.push.phone(&device).unwrap().woken > woken_before);

        server.abort();
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn quiet_when_no_apple_key_or_apple_refused_key_or_topic() {
        let dir = std::env::temp_dir().join(format!("aplos-push-quiet-trouble-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        seed_profile(&dir, 12);
        let served = crate::mesh::routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);

        let replies = Arc::new(Mutex::new(std::collections::VecDeque::<(u16, String)>::new()));
        let default_reply = Arc::new(Mutex::new((200u16, String::new())));
        let (base, apns_hits, server) = fake_apns(replies.clone(), default_reply.clone()).await;
        *served.push.apns_base.lock().unwrap() = Some(base);

        // Register an iPhone while there is NO Apple key yet.
        let session = served.auth.issue("iPhone", crate::auth::SessionKind::Token, &served.auth.basis(), false).unwrap().unwrap();
        let reg = |token: &str, topic: &str| {
            serde_json::json!({
                "apple": {
                    "token": token,
                    "topic": topic,
                    "sandbox": true,
                    "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
                },
                "what": "all",
                "show": "words",
            })
        };
        let tok1 = "ab".repeat(32);
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &session.token, Some(reg(&tok1, "me.kainoa.aplos.ios"))).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        // 1. No Apple key: counts as nobody, 0 engine asks and 0 APNs hits across several rounds.
        assert!(served.push.nobody(), "no Apple key means iPhone counts as nobody");
        note_arrival(&dir, 0);
        note_arrival(&dir, 1);
        served.push.engine_asks.store(0, Ordering::Relaxed);
        apns_hits.store(0, Ordering::Relaxed);
        for _ in 0..3 {
            look(&served).await;
        }
        assert_eq!(served.push.engine_asks.load(Ordering::Relaxed), 0, "no engine asks without Apple key");
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0, "no Apple requests without Apple key");

        // Add Apple key via PUT /api/push/key: mails 0 and 1 that came while parked must NOT be sent one by one!
        let put_key = |pem: String| {
            let served = served.clone();
            async move {
                let body = serde_json::json!({ "p8": pem, "key_id": "ABC123DEFG", "team_id": "TEAM123456" });
                let (st, _) = call_main(&served, Method::PUT, "/api/push/key", "secret", Some(body)).await;
                assert_eq!(st, StatusCode::NO_CONTENT);
            }
        };
        put_key(key::made_up()).await;
        assert!(!served.push.nobody());
        look(&served).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0, "mail that arrived before the key was added must not be told one by one");

        // 2. Apple refuses the key (403 InvalidProviderToken -> Trouble::Key): phone is parked and quiet.
        *default_reply.lock().unwrap() = (403, "InvalidProviderToken".into());
        note_arrival(&dir, 2);
        look(&served).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 1);
        assert!(served.push.nobody(), "Trouble::Key parks the iPhone");
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!((st, about["apple"]["trouble"].clone()), (StatusCode::OK, serde_json::json!("key")));

        // Several rounds later: 0 questions to the engine and 0 to Apple.
        served.push.engine_asks.store(0, Ordering::Relaxed);
        apns_hits.store(0, Ordering::Relaxed);
        for _ in 0..3 {
            look(&served).await;
        }
        assert_eq!(served.push.engine_asks.load(Ordering::Relaxed), 0);
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0);

        // An app start sending the exact same token & topic changes nothing: trouble stays, still quiet.
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &session.token, Some(reg(&tok1, "me.kainoa.aplos.ios"))).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert!(served.push.nobody(), "app restart with same token/topic stays parked");
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!((st, about["apple"]["trouble"].clone()), (StatusCode::OK, serde_json::json!("key")));
        served.push.engine_asks.store(0, Ordering::Relaxed);
        apns_hits.store(0, Ordering::Relaxed);
        for _ in 0..3 {
            look(&served).await;
        }
        assert_eq!(served.push.engine_asks.load(Ordering::Relaxed), 0);
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0);

        // 3. Wrong-environment key (403 BadEnvironmentKeyInToken + 400 BadDeviceToken -> Trouble::Key): quiet too.
        put_key(key::made_up()).await;
        replies.lock().unwrap().extend([(403, "BadEnvironmentKeyInToken".into()), (400, "BadDeviceToken".into())]);
        note_arrival(&dir, 3);
        look(&served).await;
        assert!(served.push.nobody(), "wrong-environment key settles as Trouble::Key and parks");
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!((st, about["apple"]["trouble"].clone()), (StatusCode::OK, serde_json::json!("key")));
        served.push.engine_asks.store(0, Ordering::Relaxed);
        apns_hits.store(0, Ordering::Relaxed);
        for _ in 0..3 {
            look(&served).await;
        }
        assert_eq!(served.push.engine_asks.load(Ordering::Relaxed), 0);
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0);

        // 4. Apple refuses the topic (400 TopicDisallowed -> Trouble::App): quiet until topic or token changes.
        put_key(key::made_up()).await;
        *default_reply.lock().unwrap() = (400, "TopicDisallowed".into());
        note_arrival(&dir, 4);
        look(&served).await;
        assert!(served.push.nobody(), "Trouble::App parks the iPhone");
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!((st, about["apple"]["trouble"].clone()), (StatusCode::OK, serde_json::json!("app")));
        served.push.engine_asks.store(0, Ordering::Relaxed);
        apns_hits.store(0, Ordering::Relaxed);
        for _ in 0..3 {
            look(&served).await;
        }
        assert_eq!(served.push.engine_asks.load(Ordering::Relaxed), 0);
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0);

        // Mail arrives while parked with Trouble::App; changing topic clears trouble and does not send the parked mail one by one.
        note_arrival(&dir, 5);
        *default_reply.lock().unwrap() = (200, String::new());
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &session.token, Some(reg(&tok1, "me.kainoa.aplos.fixed"))).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert!(!served.push.nobody());
        apns_hits.store(0, Ordering::Relaxed);
        look(&served).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0, "mail from while parked is not sent one by one after topic change");
        note_arrival(&dir, 6);
        look(&served).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 1, "new mail after topic change is delivered");

        // 5. Passing failure (503 ServiceUnavailable): NOT parked, tried again as today.
        *default_reply.lock().unwrap() = (503, "ServiceUnavailable".into());
        note_arrival(&dir, 7);
        look(&served).await;
        assert!(!served.push.nobody(), "passing 503 failure must not park the phone");
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!((st, about["apple"]["trouble"].clone()), (StatusCode::OK, serde_json::Value::Null));

        // 6. A web phone in the same list goes on as before while the iPhone has no Apple key.
        let (st, _) = call_main(&served, Method::DELETE, "/api/push/key", "secret", None).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert!(served.push.nobody());
        let web_session = served.auth.issue("Safari", crate::auth::SessionKind::Token, &served.auth.basis(), false).unwrap().unwrap();
        let web_reg = serde_json::json!({ "endpoint": "https://web.push.apple.com/test-web-phone", "what": "all" });
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &web_session.token, Some(web_reg)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert!(!served.push.nobody(), "web phone keeps the loop active while iPhone is parked");
        apns_hits.store(0, Ordering::Relaxed);
        served.push.engine_asks.store(0, Ordering::Relaxed);
        look(&served).await;
        assert!(served.push.engine_asks.load(Ordering::Relaxed) > 0, "web phone is still looked after");
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0, "parked iPhone still sends nothing to Apple");

        server.abort();
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unreadable_keychain_reports_key_trouble_and_waits_quietly_until_readable() {
        #[derive(Default, Clone)]
        struct ToggleDrawer(Arc<Mutex<Option<String>>>);
        impl KeyPlace for ToggleDrawer {
            fn read(&self) -> Option<zeroize::Zeroizing<String>> {
                self.0.lock().unwrap().clone().map(zeroize::Zeroizing::new)
            }
            fn write(&self, pem: &str) -> bool {
                *self.0.lock().unwrap() = Some(pem.to_owned());
                true
            }
            fn remove(&self) {
                *self.0.lock().unwrap() = None;
            }
        }

        let dir = std::env::temp_dir().join(format!("aplos-push-keychain-miss-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        seed_profile(&dir, 4);
        let served = crate::mesh::routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        let drawer = ToggleDrawer::default();
        served.push.set_place_for_test(Arc::new(drawer.clone()));

        let (base, apns_hits, server) = fake_apns(Arc::new(Mutex::new(Default::default())), Arc::new(Mutex::new((200, String::new())))).await;
        *served.push.apns_base.lock().unwrap() = Some(base);

        // Add Apple key and register a keyed iPhone (what: "all") and a second iPhone (what: "needs_you").
        let pem = key::made_up();
        let body = serde_json::json!({ "p8": pem, "key_id": "ABC123DEFG", "team_id": "TEAM123456" });
        let (st, _) = call_main(&served, Method::PUT, "/api/push/key", "secret", Some(body)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        let (id_key, _) = inbox_mesh::Identity::generate().unwrap();
        let device = inbox_mesh::device_id(&id_key.public());
        served.mesh.add_device("iPhone", id_key.public()).unwrap();
        let until = served.mesh.vouches_until().unwrap();
        let session = served.auth.issue_for_key(&device, "iPhone", &id_key.public().text(), until).unwrap().unwrap();
        let reg = serde_json::json!({
            "apple": {
                "token": "cc".repeat(32),
                "topic": "me.kainoa.aplos.ios",
                "sandbox": true,
                "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            },
            "what": "all",
            "show": "words",
        });
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &session.token, Some(reg)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        let picky_session = served.auth.issue("iPhone 2", crate::auth::SessionKind::Token, &served.auth.basis(), false).unwrap().unwrap();
        let picky_reg = serde_json::json!({
            "apple": {
                "token": "cd".repeat(32),
                "topic": "me.kainoa.aplos.ios",
                "sandbox": true,
                "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            },
            "what": "needs_you",
            "show": "words",
        });
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &picky_session.token, Some(picky_reg)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        // Keychain gives nothing: first attempt fails to read the key.
        let saved_pem = drawer.0.lock().unwrap().take().unwrap();
        note_arrival(&dir, 0);
        look(&served).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0);

        // GET /api/push reports trouble = "key", never written to push.json.
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!((st, about["apple"]["trouble"].clone()), (StatusCode::OK, serde_json::json!("key")));
        let disk = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(!disk.contains("\"trouble\""), "keychain miss must never be written to push.json");

        // Precedence: stored trouble ("app") goes before keychain miss ("key"), and keychain miss goes before "apart".
        served.push.change_apple(&device, |a| a.trouble = Some(Trouble::App));
        let (_, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(about["apple"]["trouble"], serde_json::json!("app"));
        served.push.change_apple(&device, |a| a.trouble = None);
        served.mesh.link_peer_for_test(None);
        let (_, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(about["apple"]["trouble"], serde_json::json!("key"), "keychain miss must go before apart");
        served.mesh.set_compared_for_test(Some(now_ms()));

        // Between tries (including past FIRST_TRY 10s while still under KEY_AGAIN 60s): 0 questions to the engine.
        for step in [5, 15, 25] {
            served.push.advance_clock(Duration::from_secs(step));
            served.push.engine_asks.store(0, Ordering::Relaxed);
            look(&served).await;
            assert_eq!(served.push.engine_asks.load(Ordering::Relaxed), 0, "must not ask engine between keychain tries (after +{step}s)");
        }

        // Keychain gives the key again; once KEY_AGAIN elapses, mail comes and trouble is null.
        *drawer.0.lock().unwrap() = Some(saved_pem);
        served.push.advance_clock(Duration::from_secs(30));
        look(&served).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 1, "mail must come once keychain is readable again");
        let (st, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!((st, about["apple"]["trouble"].clone()), (StatusCode::OK, serde_json::Value::Null));

        server.abort();
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn replacing_key_while_push_is_in_flight_keeps_new_key_and_phone() {
        let dir = std::env::temp_dir().join(format!("aplos-push-inflight-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        seed_profile(&dir, 4);
        let served = crate::mesh::routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        served.push.set_test_apple_key().await;

        let entered: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = Arc::new(Mutex::new(None));
        let release: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<(u16, String)>>>> = Arc::new(Mutex::new(None));
        let hits = Arc::new(AtomicUsize::new(0));
        let (entered_c, release_c, hits_c) = (entered.clone(), release.clone(), hits.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new().fallback(move || {
            let entered = entered_c.clone();
            let release = release_c.clone();
            let hits = hits_c.clone();
            async move {
                hits.fetch_add(1, Ordering::Relaxed);
                if let Some(tx) = entered.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let rx = release.lock().unwrap().take();
                let (code, reason) = match rx {
                    Some(rx) => rx.await.unwrap_or((200, String::new())),
                    None => (200, String::new()),
                };
                let status = StatusCode::from_u16(code).unwrap_or(StatusCode::OK);
                let body = if reason.is_empty() { String::new() } else { serde_json::json!({ "reason": reason }).to_string() };
                Response::builder().status(status).body(Body::from(body)).unwrap()
            }
        });
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        *served.push.apns_base.lock().unwrap() = Some(format!("http://127.0.0.1:{port}"));

        let session = served.auth.issue("iPhone", crate::auth::SessionKind::Token, &served.auth.basis(), false).unwrap().unwrap();
        let device = session.device.id.clone();
        let reg = serde_json::json!({
            "apple": {
                "token": "dd".repeat(32),
                "topic": "me.kainoa.aplos.ios",
                "sandbox": true,
                "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            },
            "what": "all",
            "show": "words",
        });
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &session.token, Some(reg)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        // Case 1: old push gets 403 InvalidProviderToken after a new key was installed in flight.
        let (e_tx, e_rx) = tokio::sync::oneshot::channel();
        let (r_tx, r_rx) = tokio::sync::oneshot::channel();
        *entered.lock().unwrap() = Some(e_tx);
        *release.lock().unwrap() = Some(r_rx);
        note_arrival(&dir, 0);
        let s1 = served.clone();
        let look_task = tokio::spawn(async move { look(&s1).await });
        e_rx.await.unwrap();

        let body = serde_json::json!({ "p8": key::made_up(), "key_id": "NEWKEY1111", "team_id": "TEAM123456" });
        let (st, _) = call_main(&served, Method::PUT, "/api/push/key", "secret", Some(body)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        r_tx.send((403, "InvalidProviderToken".into())).unwrap();
        look_task.await.unwrap();

        assert!(!served.push.nobody(), "old-key 403 must not park phone after new key");
        let (_, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(about["apple"]["trouble"], serde_json::Value::Null, "old-key 403 must not set trouble on new key");

        // Case 2: old push gets 410 Unregistered (gone because of old key) after another new key is installed in flight.
        let (e_tx2, e_rx2) = tokio::sync::oneshot::channel();
        let (r_tx2, r_rx2) = tokio::sync::oneshot::channel();
        *entered.lock().unwrap() = Some(e_tx2);
        *release.lock().unwrap() = Some(r_rx2);
        note_arrival(&dir, 1);
        let s2 = served.clone();
        let look_task2 = tokio::spawn(async move { look(&s2).await });
        e_rx2.await.unwrap();

        let body2 = serde_json::json!({ "p8": key::made_up(), "key_id": "NEWKEY2222", "team_id": "TEAM123456" });
        let (st, _) = call_main(&served, Method::PUT, "/api/push/key", "secret", Some(body2)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        r_tx2.send((410, "Unregistered".into())).unwrap();
        look_task2.await.unwrap();

        assert!(served.push.has_phone(&device), "old-key Gone must not forget the phone after new key");
        assert!(!served.push.nobody());

        // New key delivers all waiting mails (0, 1, 2) right away without being parked.
        let before_hits = hits.load(Ordering::Relaxed);
        note_arrival(&dir, 2);
        look(&served).await;
        assert_eq!(hits.load(Ordering::Relaxed), before_hits + 3, "new key must deliver waiting mails normally");
        look(&served).await;
        assert_eq!(hits.load(Ordering::Relaxed), before_hits + 3, "woken advanced after delivery");

        server.abort();
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn new_key_while_phone_registers_is_not_lost() {
        let dir = std::env::temp_dir().join(format!("aplos-push-turnon-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        seed_profile(&dir, 2);
        let served = crate::mesh::routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        served.push.set_test_apple_key().await;

        let session = served.auth.issue("iPhone", crate::auth::SessionKind::Token, &served.auth.basis(), false).unwrap().unwrap();
        let device = session.device.id.clone();
        let reg = serde_json::json!({
            "apple": {
                "token": "ee".repeat(32),
                "topic": "me.kainoa.aplos.ios",
                "sandbox": true,
                "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            },
            "what": "all",
            "show": "words",
        });
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &session.token, Some(reg.clone())).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        // Give the phone a full shown/held history so cloning `before` between locks is non-trivial.
        let shown: Vec<tell::Shown> = (0..200).map(|i| tell::Shown { key: Key::new("a", format!("s{i}")), message: format!("m{i}"), seq: i, at: 1, outside: false }).collect();
        let held: Vec<tell::Shown> = (0..2000).map(|i| tell::Shown { key: Key::new("a", format!("h{i}")), message: format!("mh{i}"), seq: i, at: 1, outside: false }).collect();
        served.push.change_apple(&device, |a| {
            a.shown = shown;
            a.held = held;
        });

        let pem = key::made_up();
        // Repeat concurrent PUT /api/push (same token/topic) + new_key; under one lock,
        // trouble must ALWAYS end as None regardless of ordering.
        for round in 0..40u32 {
            served.push.change_apple(&device, |a| a.trouble = Some(Trouble::Key));
            served.push.engine_asks.store(0, Ordering::Relaxed);
            let s1 = served.clone();
            let tok = session.token.clone();
            let body = reg.clone();
            let t_reg = tokio::spawn(async move {
                let (st, _) = call_main(&s1, Method::PUT, "/api/push", &tok, Some(body)).await;
                assert_eq!(st, StatusCode::NO_CONTENT);
            });
            let s2 = served.clone();
            let t_key = tokio::task::spawn_blocking(move || {
                // Wait until turn_on has just called ask(NewMail), right before reading `before`.
                while s2.push.engine_asks.load(Ordering::Relaxed) == 0 {
                    std::hint::spin_loop();
                }
                std::thread::sleep(Duration::from_micros(u64::from(round) * 100));
                let named = Named { key_id: format!("KEY{round:07}"), team_id: "TEAM123456".into() };
                s2.push.new_key(Some(named), None).unwrap();
            });
            let (r1, r2) = tokio::join!(t_reg, t_key);
            r1.unwrap();
            r2.unwrap();
            let trouble = served.push.phone(&device).and_then(|p| p.apple).and_then(|a| a.trouble);
            assert_eq!(trouble, None, "new_key cleared trouble during registration (round {round}), must not be overwritten");
        }
        let _ = pem;

        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn apart_only_when_linked_not_when_removed_or_alone() {
        let dir = std::env::temp_dir().join(format!("aplos-push-apart-removed-alone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        seed_profile(&dir, 4);
        let served = crate::mesh::routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        served.push.set_test_apple_key().await;

        let (base, hits, server) = fake_apns(Arc::new(Mutex::new(Default::default())), Arc::new(Mutex::new((200, String::new())))).await;
        *served.push.apns_base.lock().unwrap() = Some(base);

        // Locally-paired device with a key (`!d.by_key`, `d.key.is_some()`): stays signed in if this Mac is removed.
        let (id_key, _) = inbox_mesh::Identity::generate().unwrap();
        let device = inbox_mesh::device_id(&id_key.public());
        served.mesh.add_device("iPhone", id_key.public()).unwrap();
        let basis = served.auth.basis();
        let session = served.auth.issue_keyed(&device, &id_key.public().text(), "iPhone", crate::auth::SessionKind::Token, &basis, false).unwrap().unwrap();
        let reg = serde_json::json!({
            "apple": {
                "token": "ef".repeat(32),
                "topic": "me.kainoa.aplos.ios",
                "sandbox": true,
                "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            },
            "what": "all",
            "show": "words",
        });
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &session.token, Some(reg)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        // 1. Alone: never apart, notifies normally.
        assert!(!served.mesh.apart(), "alone Mac must never be apart");
        assert!(!apart(&served, &device), "alone Mac must never be apart");
        let (_, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(about["apple"]["trouble"], serde_json::Value::Null);
        note_arrival(&dir, 0);
        look(&served).await;
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        // 2. Linked and out of touch: apart, pauses.
        served.mesh.link_peer_for_test(None);
        assert!(served.mesh.apart(), "linked out-of-touch Mac must be apart");
        assert!(apart(&served, &device), "linked out-of-touch Mac must be apart");
        let (_, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(about["apple"]["trouble"], serde_json::json!("apart"));

        // 3. Removed from the group: locally-paired phone stays signed in and must NOT be apart.
        served.mesh.set_removed_for_test();
        assert!(!served.mesh.apart(), "removed Mac must never be apart");
        assert!(!apart(&served, &device), "removed Mac must never be apart");
        let (_, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(about["apple"]["trouble"], serde_json::Value::Null, "removed Mac must not report trouble: apart");
        note_arrival(&dir, 1);
        look(&served).await;
        assert_eq!(hits.load(Ordering::Relaxed), 2, "removed Mac must keep notifying locally-paired phone");

        server.abort();
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unsure_arrival_in_last_check_is_deferred_not_dropped() {
        let dir = std::env::temp_dir().join(format!("aplos-push-unsure-last-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        seed_profile(&dir, 4);
        // Add a sign-in link conversation (c_link) with NO triage (Unsure once link expires) whose link expires in ~300ms.
        {
            let db = rusqlite::Connection::open(dir.join("inbox.sqlite")).unwrap();
            db.busy_timeout(Duration::from_secs(10)).unwrap();
            let link_date = now_ms() - 59_700;
            db.execute("INSERT INTO conversations(a,id,title,last_ms,category,team) VALUES('acc','c_link','Sign in to Harbor',?1,'People',0)", rusqlite::params![link_date]).unwrap();
            db.execute(
                "INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES('acc','m_link','c_link','Harbor','login@harbor.example',?1,'Sign in: https://harbor.example/s/abc. It expires in 1 minute.',1,0)",
                rusqlite::params![link_date],
            )
            .unwrap();
            db.execute("INSERT INTO memberships(a,entry,box) VALUES('acc','m_link','acc:INBOX')", []).unwrap();
        }
        let served = crate::mesh::routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        served.push.set_test_apple_key().await;

        let delay_ms = Arc::new(AtomicUsize::new(0));
        let hits = Arc::new(AtomicUsize::new(0));
        let (delay_c, hits_c) = (delay_ms.clone(), hits.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new().fallback(move || {
            let delay = delay_c.clone();
            let hits = hits_c.clone();
            async move {
                let ms = delay.load(Ordering::Relaxed) as u64;
                if ms > 0 {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                hits.fetch_add(1, Ordering::Relaxed);
                Response::builder().status(StatusCode::OK).body(Body::empty()).unwrap()
            }
        });
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        *served.push.apns_base.lock().unwrap() = Some(format!("http://127.0.0.1:{port}"));

        let session = served.auth.issue("iPhone", crate::auth::SessionKind::Token, &served.auth.basis(), false).unwrap().unwrap();
        let device = session.device.id.clone();
        let reg = serde_json::json!({
            "apple": {
                "token": "f0".repeat(32),
                "topic": "me.kainoa.aplos.ios",
                "sandbox": true,
                "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            },
            "what": "needs_you",
            "codes": true,
            "show": "words",
        });
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &session.token, Some(reg)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let phone = served.push.phone(&device).unwrap();

        // 1. In `prepare`: an arrival whose conversation has triage=None is Place::Unsure -> must NOT return Woke::Sent (must defer as Later).
        let unsure_mail = Arrival {
            seq: 1,
            key: Key::new("acc", "c0"),
            message: "m0".into(),
            from: "Mara".into(),
            address: Some("mara@friends.test".into()),
            subject: "Letter 0".into(),
            preview: "The beans are up.".into(),
            arrived_ms: now_ms(),
            date_ms: now_ms(),
            watched: false,
            code_to_copy: None,
            code_verified: false,
            security_alert: false,
            body_incomplete: false,
            held_back: false,
        };
        let res = carry::iphone(&served, &phone, &[unsure_mail], &[]).await;
        assert_eq!(res, Woke::Later(None), "Unsure in prepare must defer as Later, never Sent");
        assert_eq!(hits.load(Ordering::Relaxed), 0);

        // 2. Place::Elsewhere (missing/archived row) is still dropped cleanly as Woke::Sent.
        let elsewhere_mail = Arrival { key: Key::new("acc", "no-such-conv"), seq: 2, ..came(2) };
        let res = carry::iphone(&served, &phone, &[elsewhere_mail], &[]).await;
        assert_eq!(res, Woke::Sent, "Elsewhere must still be dropped");

        // 3. In round's second look: a sign-in link expires while an earlier push is in flight, leaving Place::Unsure.
        delay_ms.store(450, Ordering::Relaxed);
        let watched_first = Arrival {
            seq: 3,
            key: Key::new("acc", "c1"),
            message: "m1".into(),
            from: "Mara".into(),
            address: Some("mara@friends.test".into()),
            subject: "Letter 1".into(),
            preview: "The beans are up.".into(),
            arrived_ms: now_ms(),
            date_ms: now_ms(),
            watched: true,
            code_to_copy: None,
            code_verified: false,
            security_alert: false,
            body_incomplete: false,
            held_back: false,
        };
        let link_date = now_ms() - 59_700;
        let expiring_link = Arrival {
            seq: 4,
            key: Key::new("acc", "c_link"),
            message: "m_link".into(),
            from: "Harbor".into(),
            address: Some("login@harbor.example".into()),
            subject: "Sign in to Harbor".into(),
            preview: "Sign in: https://harbor.example/s/abc. It expires in 1 minute.".into(),
            arrived_ms: link_date,
            date_ms: link_date,
            watched: false,
            code_to_copy: None,
            code_verified: false,
            security_alert: false,
            body_incomplete: false,
            held_back: false,
        };
        let res = carry::iphone(&served, &phone, &[watched_first, expiring_link], &[]).await;
        assert_eq!(hits.load(Ordering::Relaxed), 1, "watched_first is sent, expiring unsure link is not sent");
        assert_eq!(res, Woke::Later(None), "Unsure in round's second look must defer as Later, never Sent");

        server.abort();
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn refused_key_rests_and_tries_once_a_day_and_once_after_restart() {
        let dir = std::env::temp_dir().join(format!("aplos-push-daily-rest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        seed_profile(&dir, 10);

        let replies = Arc::new(Mutex::new(std::collections::VecDeque::<(u16, String)>::new()));
        let default_reply = Arc::new(Mutex::new((403u16, "InvalidProviderToken".to_owned())));
        let (base, apns_hits, server) = fake_apns(replies.clone(), default_reply.clone()).await;

        let served = crate::mesh::routes::tests::test_served(&dir).await;
        served.mesh.set_served_for_test(&served);
        served.push.set_test_apple_key().await;
        *served.push.apns_base.lock().unwrap() = Some(base.clone());

        let session = served.auth.issue("iPhone", crate::auth::SessionKind::Token, &served.auth.basis(), false).unwrap().unwrap();
        let reg = serde_json::json!({
            "apple": {
                "token": "f1".repeat(32),
                "topic": "me.kainoa.aplos.ios",
                "sandbox": true,
                "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            },
            "what": "all",
            "show": "words",
        });
        let (st, _) = call_main(&served, Method::PUT, "/api/push", &session.token, Some(reg)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        // 1. Apple refuses key -> sets trouble and rests for a day.
        note_arrival(&dir, 0);
        look(&served).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 1);
        assert!(served.push.nobody());
        assert!(served.push.next_wake().is_some_and(|w| w > Duration::from_secs(23 * 3600) && w <= REST));
        let (_, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(about["apple"]["trouble"], serde_json::json!("key"));

        // 2. None in between (at 12h and 23h59m): 0 engine asks, 0 APNs hits.
        note_arrival(&dir, 1);
        note_arrival(&dir, 2);
        for hours in [12 * 3600, 11 * 3600 + 59 * 60] {
            served.push.advance_clock(Duration::from_secs(hours));
            assert!(served.push.nobody(), "must still rest before 24h");
            served.push.engine_asks.store(0, Ordering::Relaxed);
            apns_hits.store(0, Ordering::Relaxed);
            look(&served).await;
            assert_eq!(served.push.engine_asks.load(Ordering::Relaxed), 0);
            assert_eq!(apns_hits.load(Ordering::Relaxed), 0);
        }

        // 3. After a full day (24h01m): one try using newest mail, still 403 -> rests another day.
        served.push.advance_clock(Duration::from_secs(120));
        assert!(!served.push.nobody(), "rest must be over after 24h");
        apns_hits.store(0, Ordering::Relaxed);
        look(&served).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 1, "exactly one daily try");
        assert!(served.push.nobody(), "still refused -> rests another day");
        let (_, about) = call_main(&served, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(about["apple"]["trouble"], serde_json::json!("key"));

        // 4. None in between after daily retry (12h later).
        served.push.advance_clock(Duration::from_secs(12 * 3600));
        assert!(served.push.nobody());
        served.push.engine_asks.store(0, Ordering::Relaxed);
        apns_hits.store(0, Ordering::Relaxed);
        look(&served).await;
        assert_eq!(served.push.engine_asks.load(Ordering::Relaxed), 0);
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0);

        // 5. After a restart: `trouble` is still read as "key", and it gets ONE try.
        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let restarted = crate::mesh::routes::tests::test_served(&dir).await;
        restarted.mesh.set_served_for_test(&restarted);
        *restarted.push.apns_base.lock().unwrap() = Some(base.clone());

        let (_, about) = call_main(&restarted, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(about["apple"]["trouble"], serde_json::json!("key"), "trouble persists over restart until a push succeeds");
        assert!(!restarted.push.nobody(), "after restart it tries once");
        note_arrival(&dir, 3);
        note_arrival(&dir, 4);
        apns_hits.store(0, Ordering::Relaxed);
        look(&restarted).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 1, "one try after restart");
        assert!(restarted.push.nobody(), "refused after restart -> rests again");

        // 6. Next day, Apple accepts (200 OK): newest mail goes through once, trouble clears,
        // rested mails are NOT sent one by one, and subsequent new mail is delivered.
        *default_reply.lock().unwrap() = (200, String::new());
        note_arrival(&dir, 5);
        note_arrival(&dir, 6);
        restarted.push.advance_clock(Duration::from_secs(24 * 3600 + 60));
        apns_hits.store(0, Ordering::Relaxed);
        look(&restarted).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 1, "daily try sends only the newest mail, not rested mail one by one");
        let (_, about) = call_main(&restarted, Method::GET, "/api/push", &session.token, None).await;
        assert_eq!(about["apple"]["trouble"], serde_json::Value::Null, "trouble clears on success");
        look(&restarted).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 1, "rested mail must not be sent on subsequent looks");
        note_arrival(&dir, 7);
        look(&restarted).await;
        assert_eq!(apns_hits.load(Ordering::Relaxed), 2, "mail arriving after recovery must not be lost");

        // 7. Without any key, there is no daily try.
        let (st, _) = call_main(&restarted, Method::DELETE, "/api/push/key", "secret", None).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        restarted.push.advance_clock(Duration::from_secs(25 * 3600));
        assert!(restarted.push.nobody(), "without any key there is no daily try");
        assert_eq!(restarted.push.next_wake(), None, "without any key there is no scheduled daily wake");
        restarted.push.engine_asks.store(0, Ordering::Relaxed);
        apns_hits.store(0, Ordering::Relaxed);
        look(&restarted).await;
        assert_eq!(restarted.push.engine_asks.load(Ordering::Relaxed), 0);
        assert_eq!(apns_hits.load(Ordering::Relaxed), 0);

        server.abort();
        assert!(restarted.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watch_wait_at_deadline_boundaries_never_sleeps_forever() {
        let folder = Folder::new("watch-wait-boundary");
        let push = Push::open(&folder.0, true, None);
        let base = Instant::now();
        let phone_key: seal::PhoneKey = serde_json::from_str(r#""AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8""#).unwrap();
        {
            let mut inner = push.lock();
            inner.kept.apple = Some(Named { key_id: "KEY1234567".into(), team_id: "TEAM123456".into() });
            inner.kept.phones.push(Phone {
                device: "iphone-1".into(),
                endpoint: String::new(),
                what: What::All,
                woken: 0,
                told: 0,
                times: Vec::new(),
                offset: 0,
                kept_time: 0,
                codes: true,
                muted: Vec::new(),
                waiting: Vec::new(),
                early: Vec::new(),
                apple: Some(Apple {
                    token: "a".repeat(64),
                    topic: "com.example.aplos.ios".into(),
                    sandbox: true,
                    key: phone_key,
                    show: tell::Show::Words,
                    badge: true,
                    shown: Vec::new(),
                    held: Vec::new(),
                    owed: false,
                    summed: 0,
                    summed_at: 0,
                    gone: Vec::new(),
                    trouble: None,
                }),
            });
            // Resting phone across the exact REST boundary.
            inner.rests.insert("iphone-1".into(), base);
            assert_eq!(Push::watch_wait_at(&inner, base + REST - Duration::from_millis(1)), WatchWait::Until(Duration::from_millis(1)));
            assert_eq!(Push::watch_wait_at(&inner, base + REST), WatchWait::Work);
            assert_eq!(Push::watch_wait_at(&inner, base + REST + Duration::from_millis(1)), WatchWait::Work);
            inner.rests.clear();

            // Keychain backoff across the exact KEY_AGAIN boundary.
            inner.apple_missed = Some(base);
            assert_eq!(Push::watch_wait_at(&inner, base + KEY_AGAIN - Duration::from_millis(1)), WatchWait::Until(Duration::from_millis(1)));
            assert_eq!(Push::watch_wait_at(&inner, base + KEY_AGAIN), WatchWait::Work);
            assert_eq!(Push::watch_wait_at(&inner, base + KEY_AGAIN + Duration::from_millis(1)), WatchWait::Work);
            inner.apple_missed = None;

            // Without any Apple key, an iPhone alone sleeps until notified.
            inner.kept.apple = None;
            assert_eq!(Push::watch_wait_at(&inner, base), WatchWait::Forever);
        }
    }
}
