//! Telling an iPhone: `tell`'s plan, carried out through Apple, with what it was told of written
//! down after each one. So nothing is said twice, not even after a restart halfway.

use std::collections::HashSet;
use std::io;
use std::time::Instant;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use inbox_api::{Answer, Arrival, Command, Key, Summary};
use ring::rand::{SecureRandom as _, SystemRandom};

use super::apple::{self, Kind, Say, To, Trouble, Went};
use super::key::{self, Named};
use super::tell::{Apple, Come, Each, Show, Shown, plan};
use super::{
    APPLE_SIGNED_AGAIN, APPLE_SIGNED_SOONEST, KEY_AGAIN, Phone, Place, Push, TAKE_BACK, TAKE_BACK_EACH, TIDY, Woke, apart, as_it_may_be_named, ask, client, has_code, now, now_ms, place,
    place_of_waiting, ran_out, rows, rows_of, signin,
};
use crate::http::Served;

impl Push {
    /// Whether the person has given a push key.
    pub(super) fn ready(&self) -> bool {
        self.lock().kept.apple.is_some()
    }

    /// Whether any registered iPhone is currently parked (no key, or Apple refused key/topic).
    pub(super) fn has_parked_apple(&self) -> bool {
        let inner = self.lock();
        let ready = inner.kept.apple.is_some();
        inner.kept.phones.iter().filter_map(|p| p.apple.as_ref()).any(|a| !ready || a.trouble.is_some())
    }

    /// Keeps the person's push key, in place of the one before.
    pub(super) async fn take_key(&self, pem: &str, named: Named, last: Option<i64>) -> io::Result<()> {
        let place = self.key_place();
        let pem = zeroize::Zeroizing::new(pem.to_owned());
        let ok = tokio::task::spawn_blocking(move || place.write(&pem)).await.unwrap_or(false);
        if !ok {
            return Err(io::Error::other("the push key could not be stored"));
        }
        self.new_key(Some(named), last)
    }

    pub(super) async fn drop_key(&self) -> io::Result<()> {
        let place = self.key_place();
        let _done = tokio::task::spawn_blocking(move || place.remove()).await;
        self.new_key(None, None)
    }

    pub(super) fn new_key(&self, named: Option<Named>, last: Option<i64>) -> io::Result<()> {
        let mut inner = self.lock();
        let was_ready = inner.kept.apple.is_some();
        let now_ready = named.is_some();
        inner.key_gen = inner.key_gen.wrapping_add(1);
        inner.kept.apple = named;
        inner.apple_signed = None;
        inner.apple_missed = None;
        inner.rests.clear();
        // Those that waited for a better key are tried at once.
        inner.later.clear();
        let mut wake = false;
        let mut resumed = Vec::new();
        for phone in &mut inner.kept.phones {
            let Some(apple) = phone.apple.as_mut() else { continue };
            let was_parked = !was_ready || apple.trouble.is_some();
            apple.trouble = None;
            if now_ready {
                wake = true;
                if was_parked {
                    if let Some(last) = last {
                        phone.woken = last;
                        phone.told = last;
                        phone.waiting.clear();
                        phone.early.clear();
                    }
                    resumed.push(phone.device.clone());
                }
            }
        }
        for device in resumed {
            inner.late.remove(&device);
            if last.is_some() {
                inner.advance.remove(&device);
            } else {
                inner.advance.insert(device);
            }
        }
        let saved = self.save(&inner);
        drop(inner);
        if wake {
            self.asked.notify_one();
        }
        saved
    }

    pub(super) fn change_apple(&self, device: &str, change: impl FnOnce(&mut Apple)) {
        self.change(device, |p| {
            if let Some(apple) = &mut p.apple {
                change(apple);
            }
        });
    }

    /// The signature Apple knows this sender by, and the key generation it was made with.
    /// None while the key can't be read, or if the key changed while reading.
    async fn apple_token(&self, now: u64) -> Option<(String, u64)> {
        let (named, key_gen) = {
            let inner = self.lock();
            let key_gen = inner.key_gen;
            if let Some((_, token)) = inner.apple_signed.as_ref().filter(|(at, _)| now >= *at && now - *at < APPLE_SIGNED_AGAIN) {
                return Some((token.clone(), key_gen));
            }
            if inner.apple_missed.is_some_and(|at| self.now_inst().saturating_duration_since(at) < KEY_AGAIN) {
                return None;
            }
            (inner.kept.apple.clone()?, key_gen)
        };
        // Not under the lock, and off the service's async threads: where secrets are kept (the
        // macOS Keychain) can block or ask for permission.
        let place = self.key_place();
        let token = tokio::task::spawn_blocking(move || place.read().and_then(|pem| key::signer(&pem)).and_then(|signer| key::token(&signer, &named, now)))
            .await
            .ok()
            .flatten();
        let mut inner = self.lock();
        if inner.key_gen != key_gen {
            return None;
        }
        match &token {
            Some(token) => {
                inner.apple_signed = Some((now, token.clone()));
                inner.apple_missed = None;
            }
            None => inner.apple_missed = Some(self.now_inst()),
        }
        token.map(|t| (t, key_gen))
    }

    /// Lets go of the signature, if it is old enough: Apple refuses new ones that come too often, for
    /// every phone. (A new key starts with one of its own: `new_key`.)
    fn sign_again_locked(inner: &mut super::Inner, now: u64) {
        if inner.apple_signed.as_ref().is_some_and(|(at, _)| now < *at || now - *at >= APPLE_SIGNED_SOONEST) {
            inner.apple_signed = None;
        }
    }

    #[cfg(test)]
    fn sign_again(&self, now: u64, key_gen: u64) {
        let mut inner = self.lock();
        if inner.key_gen == key_gen {
            Self::sign_again_locked(&mut inner, now);
        }
    }

    pub(super) fn quiet_now(&self, now_ms: i64) -> bool {
        self.quiet.as_ref().is_some_and(|quiet| quiet().is_quiet_at(now_ms, &inbox_core::time::zone()))
    }

    /// Whether a phone's notifications are to be looked through now.
    fn tidy_due(&self, device: &str) -> bool {
        let now = self.now_inst();
        let mut inner = self.lock();
        let due = inner.tidied.get(device).is_none_or(|at| now.saturating_duration_since(*at) >= TIDY);
        if due {
            inner.tidied.insert(device.to_owned(), now);
        }
        due
    }

    /// Notes that something is to be taken off a phone.
    fn owe(&self, device: &str) {
        let now = self.now_inst();
        self.lock().take_back.entry(device.to_owned()).or_insert((TAKE_BACK, now, false)).2 = true;
    }

    /// Whether a silent push may go to a phone now; it is counted.
    fn may_take_back(&self, device: &str, now: Instant) -> bool {
        let mut inner = self.lock();
        let Some((left, since, owed)) = inner.take_back.get_mut(device) else { return false };
        while *left < TAKE_BACK && now.saturating_duration_since(*since) >= TAKE_BACK_EACH {
            *left += 1;
            *since += TAKE_BACK_EACH;
        }
        if !*owed || *left == 0 {
            return false;
        }
        if *left == TAKE_BACK {
            *since = now;
        }
        *left -= 1;
        *owed = false;
        true
    }

    /// Sends one to a phone, and settles what its answer means for the phone.
    async fn send(&self, device: &str, say: Say, tag: Option<&str>) -> Result<(), Woke> {
        // As it is now: an earlier push of this round may have changed it.
        let Some(phone) = self.phone(device).and_then(|p| p.apple) else { return Err(Woke::Gone) };
        // The phone can give a new address or topic while Apple answers for the old one: that says nothing of the new.
        let same = |a: &Apple| a.token == phone.token && a.topic == phone.topic;
        #[cfg(test)]
        let test_base = self.apns_base.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let http = {
            #[cfg(test)]
            {
                if test_base.is_some() {
                    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().ok()
                } else {
                    self.http.get_or_init(client).clone()
                }
            }
            #[cfg(not(test))]
            {
                self.http.get_or_init(client).clone()
            }
        };
        let Some(http) = http else { return Err(Woke::Later(None)) };
        let at = now();
        let start_gen = self.lock().key_gen;
        let Some((token, key_gen)) = self.apple_token(at).await else {
            if self.lock().key_gen != start_gen {
                return Err(Woke::KeyChanged);
            }
            // Passing failure (e.g. Keychain locked/unreadable just now): retried with backoff,
            // surfaced as `trouble: "key"` while failing, without parking the phone.
            return Err(Woke::Later(None));
        };
        let say = Say { v: 1, id: id(), sent: now_ms(), gone: phone.gone.iter().filter(|t| Some(t.as_str()) != tag).cloned().collect(), ..say };
        let carries = !say.gone.is_empty();
        // Nothing a sender writes can make it too long; one that is so all the same is let go of.
        let Some(body) = say.body(&phone.key) else { return Ok(()) };
        let mut to = To {
            token: &phone.token,
            topic: &phone.topic,
            sandbox: phone.sandbox,
            #[cfg(test)]
            base: test_base.as_deref(),
        };
        let mut went = apple::send(&http, &token, &to, tag, body.clone(), at).await;
        let mut flipped_sandbox = None;
        if matches!(went, Went::Elsewhere | Went::OtherKey) {
            // An app put on by Xcode and one from the App Store have different services at Apple.
            to.sandbox = !to.sandbox;
            went = apple::both(went, apple::send(&http, &token, &to, tag, body, at).await);
            if went == Went::Sent {
                flipped_sandbox = Some(to.sandbox);
            }
        }
        match went {
            Went::Sent => {
                let mut inner = self.lock();
                let mut changed = false;
                if let Some(p) = inner.kept.phones.iter_mut().find(|p| p.device == device)
                    && let Some(a) = p.apple.as_mut().filter(|a| same(a))
                {
                    if let Some(sb) = flipped_sandbox
                        && a.sandbox != sb
                    {
                        a.sandbox = sb;
                        changed = true;
                    }
                    if a.trouble.is_some() {
                        a.trouble = None;
                        changed = true;
                    }
                }
                if changed {
                    let _kept = self.save(&inner);
                }
                inner.rests.remove(device);
                if carries && let Some(owed) = inner.take_back.get_mut(device) {
                    owed.2 = false;
                }
                Ok(())
            }
            Went::Never => Ok(()),
            Went::Gone => {
                if !self.forget_if_gen(key_gen, |p| p.device == device && p.apple.as_ref().is_some_and(same)) {
                    return Err(Woke::KeyChanged);
                }
                Err(Woke::Gone)
            }
            Went::Later(asked) => {
                if self.lock().key_gen != key_gen {
                    return Err(Woke::KeyChanged);
                }
                Err(Woke::Later(asked))
            }
            Went::Expired => {
                let mut inner = self.lock();
                if inner.key_gen != key_gen {
                    return Err(Woke::KeyChanged);
                }
                Self::sign_again_locked(&mut inner, now());
                Err(Woke::Later(None))
            }
            // `both` has settled these two.
            Went::Elsewhere | Went::OtherKey => {
                if self.lock().key_gen != key_gen {
                    return Err(Woke::KeyChanged);
                }
                Err(Woke::Later(None))
            }
            Went::Trouble(trouble) => {
                let mut inner = self.lock();
                if inner.key_gen != key_gen {
                    return Err(Woke::KeyChanged);
                }
                // With the wrong app's name the signature is as good as before.
                if trouble == Trouble::Key {
                    Self::sign_again_locked(&mut inner, now());
                }
                let matched = inner
                    .kept
                    .phones
                    .iter_mut()
                    .find(|p| p.device == device)
                    .and_then(|p| p.apple.as_mut())
                    .filter(|a| same(a));
                if let Some(a) = matched {
                    let changed = a.trouble != Some(trouble);
                    a.trouble = Some(trouble);
                    inner.rests.insert(device.to_owned(), self.now_inst());
                    if changed {
                        let _kept = self.save(&inner);
                    }
                }
                Err(Woke::Trouble)
            }
            Went::Unsure => {
                if self.lock().key_gen != key_gen {
                    return Err(Woke::KeyChanged);
                }
                Err(Woke::Unsure)
            }
        }
    }
}

/// A phone that was signed out here, for one last silent push. Its key and address are only in memory,
/// and gone with that.
pub(super) struct Leaving {
    token: String,
    topic: String,
    sandbox: bool,
    key: super::seal::PhoneKey,
}

impl Push {
    /// These devices were signed out, and hear nothing more: not even the rest of what is being sent
    /// to them just now. `itself`: the one that signed itself out, and knows.
    pub(crate) fn signed_out(&self, gone: &[String], itself: Option<&str>) {
        {
            let mut inner = self.lock();
            if inner.kept.apple.is_some() {
                let last: Vec<Leaving> = inner
                    .kept
                    .phones
                    .iter()
                    .filter(|p| gone.contains(&p.device) && Some(p.device.as_str()) != itself)
                    .filter_map(|p| p.apple.as_ref().filter(|a| a.trouble.is_none()))
                    .map(|a| Leaving { token: a.token.clone(), topic: a.topic.clone(), sandbox: a.sandbox, key: a.key.clone() })
                    .collect();
                inner.leaving.extend(last);
            }
        }
        let _kept = self.forget(|p| gone.contains(&p.device));
        self.asked.notify_one();
    }

    /// The last silent push to phones that were signed out here. An extra that nobody promises: iOS
    /// may drop it. Tried once, whatever comes of it.
    pub(super) async fn goodbyes(&self) {
        let last = std::mem::take(&mut self.lock().leaving);
        #[cfg(test)]
        let test_base = self.apns_base.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for to in last {
            let at = now();
            let http = {
                #[cfg(test)]
                {
                    if test_base.is_some() {
                        reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().ok()
                    } else {
                        self.http.get_or_init(client).clone()
                    }
                }
                #[cfg(not(test))]
                {
                    self.http.get_or_init(client).clone()
                }
            };
            let (Some(http), Some((token, _))) = (http, self.apple_token(at).await) else { continue };
            let say = Say { v: 1, id: id(), kind: Kind::SignedOut, sent: now_ms(), ..Say::default() };
            let Some(body) = say.body(&to.key) else { continue };
            let mut address = To {
                token: &to.token,
                topic: &to.topic,
                sandbox: to.sandbox,
                #[cfg(test)]
                base: test_base.as_deref(),
            };
            if matches!(apple::send(&http, &token, &address, None, body.clone(), at).await, Went::Elsewhere | Went::OtherKey) {
                // The other of Apple's two services has this phone.
                address.sandbox = !address.sandbox;
                let _went = apple::send(&http, &token, &address, None, body, at).await;
            }
        }
    }
}

fn id() -> String {
    let mut bytes = [0; 9];
    let _filled = SystemRandom::new().fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// What every notification of one round says of the accounts.
#[derive(Default)]
struct Around {
    /// Their names, where there are two or more.
    names: Vec<(String, String)>,
    /// How many are in Needs you.
    needs_you: usize,
}
async fn around(served: &Served) -> Option<Around> {
    let Ok(Answer::Directory(directory)) = ask(served, Command::Directory).await else { return None };
    let own: Vec<(String, String)> = directory.accounts.iter().filter(|a| a.info.kind != "synthetic").map(|a| (a.info.id.clone(), a.info.name.clone())).collect();
    let needs_you = directory.needs_you.iter().find(|(scope, _)| scope == "@inboxes").map_or(0, |(_, count)| count.total);
    Some(Around { names: if own.len() > 1 { own } else { Vec::new() }, needs_you })
}

/// Builds the sealed `Say` payload for one notification, capping at `Show::Who` whenever the
/// conversation is tender or login codes are off and the mail carries a code or sign-in.
fn say_for(phone: &Phone, apple: &Apple, each: &Each, row: Option<&Summary>, around: &Around, tender: bool, now_ms: i64) -> Say {
    let arrival = &each.come.arrival;
    let hush = tender || (!phone.codes && has_code(arrival, row, now_ms)) || row.is_some_and(|r| ran_out(arrival, r, now_ms).is_some());
    words(apple, each, row, around, hush)
}

/// The words for one mail or code. `tender`: it is about something hard (or a code mail with codes
/// off). Then nobody reads on a table what it is about, whatever the setting.
fn words(apple: &Apple, each: &Each, row: Option<&Summary>, around: &Around, tender: bool) -> Say {
    let a = &each.come.arrival;
    let mut say = Say {
        kind: each.come.signin.as_ref().map_or(Kind::Mail, |s| if s.link { Kind::Link } else { Kind::Code }),
        account: Some(a.key.account.clone()),
        conversation: Some(a.key.id.clone()),
        message: Some(a.message.clone()),
        date: Some(row.map_or(a.date_ms, |r| r.facts.date)),
        ends: each.come.signin.as_ref().map(|s| s.ends),
        badge: apple.badge.then_some(around.needs_you),
        quiet: each.quiet,
        ..Say::default()
    };
    let show = if tender { apple.show.min(Show::Who) } else { apple.show };
    if show >= Show::Who {
        say.from = Some(if a.from.trim().is_empty() { a.address.clone().unwrap_or_default() } else { a.from.clone() });
        // Without `domain`: that would say it is proven, and the rule the Mac goes by doesn't ask for that.
        say.code = each.come.signin.as_ref().and_then(|s| s.code.clone());
        say.account_name = around.names.iter().find(|(id, _)| *id == a.key.account).map(|(_, name)| name.clone());
    }
    if show == Show::Words {
        say.subject = Some(a.subject.clone());
        say.preview = each.come.signin.is_none().then(|| a.preview.clone());
    }
    say
}

/// Which of these are about something hard, by the app's one rule for that.
async fn tender(served: &Served, keys: Vec<Key>) -> Option<Vec<Key>> {
    if keys.is_empty() {
        return Some(keys);
    }
    match ask(served, Command::Know(inbox_api::know::Know::Tender { keys })).await {
        Ok(Answer::Know(inbox_api::know::KnowAnswer::Tender(tender))) => Some(tender),
        _ => None,
    }
}

struct Prepared {
    come: Vec<Come>,
    /// At least one arrival was `Place::Unsure` at this last check and must neither be sent nor dropped.
    unsure: bool,
}

/// Re-evaluates each arrival against `place` with the row as it stands right before sending.
/// Only `Place::Elsewhere` (a code that ran out, a warning that arrived late, or read/archived
/// mail) is dropped; `Place::Unsure` is noted so the round ends as `Later` without moving past it.
fn prepare(phone: &Phone, items: &[Arrival], late: &[Arrival], rows: &[Summary], outside: &HashSet<Key>, now: i64) -> Prepared {
    let row = |key: &Key| rows.iter().find(|r| r.key == *key);
    let mut come = Vec::new();
    let mut unsure = false;
    for (a, is_late) in items.iter().map(|a| (a, false)).chain(late.iter().map(|a| (a, true))) {
        let r = row(&a.key);
        let kept = if is_late { place_of_waiting(phone, a, r, now) } else { place(phone, a, r, now) };
        match kept {
            Place::Wanted => {
                let signin = r.filter(|_| phone.codes).and_then(|r| signin(a, r, now));
                come.push(Come { signin, arrival: as_it_may_be_named(a.clone(), r), late: is_late, outside: outside.contains(&a.key) });
            }
            Place::Unsure => unsure = true,
            Place::Elsewhere => {}
        }
    }
    Prepared { come, unsure }
}

/// One look for an iPhone: takes back what is handled, tells of what came, and sums up what waited.
pub(super) async fn iphone(served: &Served, phone: &Phone, items: &[Arrival], late: &[Arrival]) -> Woke {
    if !served.push.active(phone) {
        return if served.push.key_waiting(&phone.device) { Woke::Later(None) } else { Woke::Trouble };
    }
    if apart(served, &phone.device) {
        return Woke::Paused;
    }
    match round(served, phone, items, late).await {
        Ok(()) => Woke::Sent,
        Err(woke) => woke,
    }
}

async fn tidy(served: &Served, device: &str) {
    let push = &served.push;
    let Some(mut apple) = push.phone(device).and_then(|p| p.apple) else { return };
    // One in an inbox is handled once it has left it. One that never was in an inbox, once it's read.
    let (outside, inside): (Vec<&Shown>, Vec<&Shown>) = apple.shown.iter().chain(&apple.held).partition(|s| s.outside);
    let of = |some: Vec<&Shown>| some.into_iter().map(|s| s.key.clone()).collect::<Vec<Key>>();
    let (Some(mut rows), Some(more)) = (rows(served, "@inboxes", of(inside)).await, rows(served, "@live", of(outside)).await) else { return };
    rows.extend(more);
    let unread: HashSet<&Key> = rows.iter().filter(|r| r.facts.unread).map(|r| &r.key).collect();
    let before = apple.clone();
    let taken = apple.handled(|key| unread.contains(key));
    if apple != before {
        push.change_apple(device, |a| {
            let _taken = a.handled(|key| unread.contains(key));
        });
    }
    if taken {
        push.owe(device);
    }
}

async fn round(served: &Served, phone: &Phone, items: &[Arrival], late: &[Arrival]) -> Result<(), Woke> {
    let (push, device) = (&served.push, phone.device.as_str());
    // Asked before each push: whoever was signed out in the meantime, in whatever way, gets no more.
    // While linked Macs are out of touch for over a day, key-signed-in devices wait without moving anything.
    let state = || {
        if apart(served, device) {
            return Err(Woke::Paused);
        }
        push.phone(device).filter(|_| served.auth.devices().iter().any(|d| d.id == device)).and_then(|p| p.apple).ok_or(Woke::Gone)
    };
    let _live = state()?;
    if phone.apple.as_ref().is_some_and(|a| !a.shown.is_empty() || !a.held.is_empty()) && push.tidy_due(device) {
        tidy(served, device).await;
    }
    let news = !items.is_empty() || !late.is_empty();
    let quiet = (news || state()?.owes_summary()) && push.quiet_now(now_ms());
    let retrying = state()?.trouble.is_some();
    let mut unsure = false;
    if news {
        let all: Vec<Arrival> = items.iter().chain(late).cloned().collect();
        let Some(super::Rows { all: rows, outside }) = rows_of(served, &all).await else { return Err(Woke::Later(None)) };
        let row = |key: &Key| rows.iter().find(|r| r.key == *key);
        let at = now_ms();
        let prepared = prepare(phone, items, late, &rows, &outside, at);
        unsure |= prepared.unsure;
        let apple_now = state()?;
        let come = if retrying {
            // Daily or post-restart retry after Apple refused the key or topic: try at most one
            // push using the newest mail that came, so what arrived while resting isn't sent one
            // by one or stuffed into a summary if the key is still bad.
            let known = |a: &Arrival| apple_now.shown.iter().chain(&apple_now.held).any(|s| s.key == a.key && (s.message == a.message || s.seq >= a.seq));
            prepared
                .come
                .into_iter()
                .filter(|c| !known(&c.arrival) && !c.signin.as_ref().is_some_and(|s| s.ends <= at))
                .max_by_key(|c| c.arrival.seq)
                .into_iter()
                .collect()
        } else {
            prepared.come
        };
        let mut plan = plan(&apple_now, come, quiet, at);
        if !plan.hold.is_empty() {
            push.change_apple(device, |a| a.holds(std::mem::take(&mut plan.hold)));
        }
        // The newest last, so that it is on top.
        plan.each.sort_by_key(|e| e.come.arrival.seq);
        let around = if plan.each.is_empty() { Around::default() } else { around(served).await.ok_or(Woke::Later(None))? };
        // A code somebody just asked for is no such thing, as over the mail itself (the engine's glance). A link's mail
        // can be: "Your results are here: sign in".
        let mails: Vec<Key> = plan.each.iter().filter(|e| e.come.signin.as_ref().is_none_or(|s| s.link)).map(|e| e.come.arrival.key.clone()).collect();
        let tender = tender(served, mails).await.ok_or(Woke::Later(None))?;
        for mut each in plan.each {
            let apple = state()?;
            // Its sign-in ran out while an earlier push waited: then it is what `place` says of it now.
            let at = now_ms();
            if each.come.signin.take_if(|s| s.ends <= at).is_some() {
                let (a, r) = (&each.come.arrival, row(&each.come.arrival.key));
                match if each.come.late { place_of_waiting(phone, a, r, at) } else { place(phone, a, r, at) } {
                    Place::Wanted => {}
                    Place::Unsure => {
                        unsure = true;
                        continue;
                    }
                    Place::Elsewhere => continue,
                }
            }
            let shown = Shown { key: each.come.arrival.key.clone(), message: each.come.arrival.message.clone(), seq: each.come.arrival.seq, at: now_ms(), outside: each.come.outside };
            let maybe = (device.to_owned(), shown.message.clone());
            // It may have arrived although no answer came: again, but without a second sound.
            each.quiet |= push.lock().unsure.contains(&maybe);
            let tag = apple.key.tag(&shown.key.account, &shown.key.id);
            let r = row(&each.come.arrival.key);
            match push.send(device, say_for(phone, &apple, &each, r, &around, tender.contains(&each.come.arrival.key), at), Some(&tag)).await {
                Ok(()) => {
                    push.lock().unsure.remove(&maybe);
                    push.change_apple(device, |a| a.shows(shown));
                }
                Err(Woke::Unsure) => {
                    push.lock().unsure.insert(maybe);
                    return Err(Woke::Later(None));
                }
                Err(woke) => return Err(woke),
            }
        }
    }
    if !quiet && state()?.owes_summary() {
        // Only what is still unread is news.
        tidy(served, device).await;
        let apple = state()?;
        if apple.owes_summary() {
            let count = apple.held.len();
            let badge = if apple.badge { Some(around(served).await.ok_or(Woke::Later(None))?.needs_you) } else { None };
            let tag = apple.summary_tag();
            match push.send(device, Say { kind: Kind::Summary, count: Some(count), badge, quiet: apple.sums_quietly(now_ms()), ..Say::default() }, Some(&tag)).await {
                // It takes the place of itself: once more at worst makes a second sound.
                Ok(()) => push.change_apple(device, |a| a.summed_up(count, now_ms())),
                Err(Woke::Unsure) => return Err(Woke::Later(None)),
                Err(woke) => return Err(woke),
            }
        }
    }
    if push.may_take_back(device, push.now_inst()) {
        let badge = if state()?.badge { around(served).await.map(|a| a.needs_you) } else { None };
        match push.send(device, Say { kind: Kind::Gone, badge, ..Say::default() }, None).await {
            Err(Woke::Gone) => return Err(Woke::Gone),
            Err(Woke::Trouble) => return Err(Woke::Trouble),
            Err(Woke::KeyChanged) => return Err(Woke::KeyChanged),
            // It goes with the next one.
            Err(_) | Ok(()) => {}
        }
    }
    if unsure && !(retrying && state()?.trouble.is_none()) {
        return Err(Woke::Later(None));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::super::key::{KeyPlace, made_up};
    use super::super::tell::SignIn;
    use super::*;
    use std::sync::{Arc, Mutex};
    use zeroize::Zeroizing;

    #[derive(Default, Clone)]
    struct Drawer(Arc<Mutex<Option<String>>>);
    impl KeyPlace for Drawer {
        fn read(&self) -> Option<Zeroizing<String>> {
            self.0.lock().unwrap().clone().map(Zeroizing::new)
        }
        fn write(&self, pem: &str) -> bool {
            *self.0.lock().unwrap() = Some(pem.to_owned());
            true
        }
        fn remove(&self) {
            *self.0.lock().unwrap() = None;
        }
    }
    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("aplos-carry-{name}-{}", std::process::id()));
        let _left = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn the_push_key_is_kept_in_its_place_and_nowhere_else() {
        let (dir, drawer) = (folder("key"), Drawer::default());
        let push = Push::with(&dir, Arc::new(drawer.clone()), None);
        assert!(!push.ready() && push.apple_token(1_000_000).await.is_none());
        let pem = made_up();
        push.take_key(&pem, Named { key_id: "ABC123DEFG".into(), team_id: "TEAM123456".into() }, None).await.unwrap();
        let (token, key_gen) = push.apple_token(1_000_000).await.unwrap();
        // The same one for most of an hour, as Apple wants it.
        assert_eq!(push.apple_token(1_002_000).await.unwrap().0, token);
        // One phone's trouble brings no new one within twenty minutes, for all the phones there are.
        push.sign_again(1_001_100, key_gen);
        assert_eq!(push.apple_token(1_001_100).await.unwrap().0, token);
        push.sign_again(1_001_300, key_gen);
        let second = push.apple_token(1_001_300).await.unwrap().0;
        assert_ne!(second, token);
        assert_ne!(push.apple_token(1_004_100).await.unwrap().0, second);
        let kept = std::fs::read_to_string(dir.join("push.json")).unwrap();
        assert!(kept.contains("ABC123DEFG") && !kept.contains(pem.lines().nth(1).unwrap()));
        // After a restart it is still there.
        let again = Push::with(&dir, Arc::new(drawer.clone()), None);
        assert!(again.ready() && again.apple_token(1_000_000).await.is_some());
        again.drop_key().await.unwrap();
        assert!(!again.ready() && again.apple_token(2_000_000).await.is_none() && drawer.0.lock().unwrap().is_none());
        let _gone = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn it_says_as_much_as_the_person_chose_and_less_of_painful_mail() {
        let arrival = Arrival { seq: 1, key: Key::new("a", "t"), message: "m".into(), from: "Dr. Imani Osei".into(), address: None, subject: "Your biopsy".into(), preview: "The result is".into(), arrived_ms: 1, date_ms: 1, watched: false, code_to_copy: None, code_verified: false, security_alert: false, body_incomplete: false, held_back: false };
        let mut apple: Apple = serde_json::from_value(serde_json::json!({ "token": "", "topic": "", "sandbox": true, "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8", "badge": false })).unwrap();
        // A phone that never said shows nothing.
        assert_eq!(apple.show, Show::Nothing);
        let mut said = |show: Show, code: bool, tender: bool| {
            apple.show = show;
            let come = Come { arrival: arrival.clone(), signin: code.then(|| SignIn { link: false, code: Some("482913".into()), ends: 9 }), late: false, outside: false };
            let say = words(&apple, &Each { come, quiet: false }, None, &Around::default(), tender);
            (say.from.is_some(), say.subject.is_some(), say.preview.is_some(), say.code.is_some())
        };
        assert_eq!(said(Show::Words, false, false), (true, true, true, false));
        assert_eq!(said(Show::Who, false, false), (true, false, false, false));
        assert_eq!(said(Show::Nothing, false, false), (false, false, false, false));
        assert_eq!(said(Show::Words, false, true), (true, false, false, false));
        assert_eq!(said(Show::Nothing, false, true), (false, false, false, false));
        assert_eq!(said(Show::Who, true, false), (true, false, false, true));
        assert_eq!(said(Show::Nothing, true, false), (false, false, false, false));
        // A link's mail: as a mail without its first words, and never the link.
        let mut linked = |show: Show, tender: bool| {
            apple.show = show;
            let come = Come { arrival: arrival.clone(), signin: Some(SignIn { link: true, code: None, ends: 9 }), late: false, outside: false };
            words(&apple, &Each { come, quiet: false }, None, &Around::default(), tender)
        };
        let say = linked(Show::Words, false);
        assert_eq!((say.kind, say.subject.as_deref(), say.preview, say.code, say.ends), (Kind::Link, Some("Your biopsy"), None, None, Some(9)));
        assert_eq!(linked(Show::Words, true).subject, None);
    }

    #[test]
    fn silent_pushes_are_few_and_far_between() {
        let dir = folder("few");
        let push = Push::with(&dir, Arc::new(Drawer::default()), None);
        let start = Instant::now();
        assert!(!push.may_take_back("a", start));
        let mut sent = 0;
        for minute in 0..60 {
            push.owe("a");
            sent += u32::from(push.may_take_back("a", start + std::time::Duration::from_secs(minute * 60)));
        }
        assert_eq!(sent, TAKE_BACK + 2);
        // Nothing owed, nothing sent.
        let _last = push.may_take_back("a", start + TAKE_BACK_EACH * 9);
        assert!(!push.may_take_back("a", start + TAKE_BACK_EACH * 9));
        let _gone = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codes_off_caps_any_code_or_signin_mail_at_who() {
        const NOW: i64 = 1_798_140_000_000;
        let apple: Apple = serde_json::from_value(serde_json::json!({
            "token": "", "topic": "", "sandbox": true,
            "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            "show": "words", "badge": false
        }))
        .unwrap();
        let make_row = |a: &Arrival| -> Summary {
            let mut row: Summary = serde_json::from_value(serde_json::json!({
                "key": a.key, "participants": "Harbor", "people": [], "lead": "Harbor", "mailboxes": [], "fresh": false,
                "facts": { "account": a.key.account, "id": a.key.id, "subject": a.subject, "date": a.date_ms, "category": "", "team": false, "unread": true, "starred": false, "attachment": false, "invite": false, "messages": 1, "sender": "Harbor", "preview": a.preview, "sender_address": null, "unread_count": 1, "draft": false, "basis": "", "arrived_at": null },
            }))
            .unwrap();
            row.triage = Some(inbox_api::triage::ThreadTriageRow { state: inbox_api::triage::TriageState::Ready, section: Some(inbox_api::triage::HomeSection::Updates), ..Default::default() });
            row
        };
        let arrival = |subject: &str, preview: &str, code_to_copy: Option<&str>| Arrival {
            seq: 1,
            key: Key::new("a", "t"),
            message: "m".into(),
            from: "Harbor".into(),
            address: Some("login@harbor.example".into()),
            subject: subject.into(),
            preview: preview.into(),
            arrived_ms: NOW,
            date_ms: NOW,
            watched: false,
            code_to_copy: code_to_copy.map(Into::into),
            code_verified: false,
            security_alert: false,
            body_incomplete: false,
            held_back: false,
        };
        let phone_codes_off = Phone {
            device: "d".into(),
            endpoint: String::new(),
            what: super::super::What::All,
            woken: 0,
            told: 0,
            times: Vec::new(),
            offset: 0,
            kept_time: 0,
            codes: false,
            muted: Vec::new(),
            waiting: Vec::new(),
            early: Vec::new(),
            apple: Some(apple.clone()),
        };
        let render = |a: Arrival, r: Summary| {
            let come = Come { arrival: a, signin: None, late: false, outside: false };
            let say = say_for(&phone_codes_off, &apple, &Each { come, quiet: false }, Some(&r), &Around::default(), false, NOW);
            (say.from.is_some(), say.subject.is_some(), say.preview.is_some(), say.code.is_some())
        };

        // 1. Sign-in code mail (signin finding + glance::code).
        let a1 = arrival("Your login code", "Your login code is 482913. It expires in 10 minutes.", Some("482913"));
        assert_eq!(render(a1.clone(), make_row(&a1)), (true, false, false, false));

        // 2. Sign-in link mail (signin finding).
        let a2 = arrival("Sign in to Harbor", "Sign in: https://harbor.example/s/abc", None);
        assert_eq!(render(a2.clone(), make_row(&a2)), (true, false, false, false));

        // 3. Mail with `code_to_copy` set even though subject/preview look ordinary.
        let a3 = arrival("Harbor", "Hello Jordan", Some("991122"));
        assert_eq!(render(a3.clone(), make_row(&a3)), (true, false, false, false));

        // 4. Mail with `SignInFacts::code` set on the row even though subject/preview look ordinary.
        let a4 = arrival("Harbor", "Hello Jordan", None);
        let mut r4 = make_row(&a4);
        r4.signin = Some(inbox_api::SignInFacts { code: Some("654321".into()), ..Default::default() });
        assert_eq!(render(a4, r4), (true, false, false, false));

        // 5. Mail whose subject/preview has a code matched by `glance::code` (even when expired so `signin` is None).
        let a5 = Arrival { date_ms: NOW - 3_600_000, arrived_ms: NOW - 3_600_000, ..arrival("Verification code", "Your verification code is 884422.", None) };
        assert_eq!(render(a5.clone(), make_row(&a5)), (true, false, false, false));

        // 6. Ordinary mail still gets full words.
        let a6 = arrival("Lunch", "Friday at one?", None);
        assert_eq!(render(a6.clone(), make_row(&a6)), (true, true, true, false));
    }

    #[test]
    fn a_link_that_ran_out_still_brings_its_mail_without_the_words() {
        const NOW: i64 = 1_798_140_000_000;
        let apple: Apple = serde_json::from_value(serde_json::json!({ "token": "", "topic": "", "sandbox": true, "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8", "show": "words", "badge": false })).expect("apple");
        let phone = |what: super::super::What| Phone {
            device: "d".into(), endpoint: String::new(), what, woken: 0, told: 0, times: Vec::new(), offset: 0, kept_time: 0, codes: true, muted: Vec::new(), waiting: Vec::new(), early: Vec::new(), apple: None,
        };
        let mail = Arrival {
            seq: 1, key: Key::new("a", "t"), message: "m".into(), from: "Harbor Clinic".into(), address: Some("post@harbor.example".into()), subject: "Your results are here: sign in".into(), preview: "Sign in: https://harbor.example/s/abc".into(),
            arrived_ms: NOW, date_ms: NOW, watched: false, code_to_copy: None, code_verified: false, security_alert: false, body_incomplete: false, held_back: false,
        };
        let row: Summary = serde_json::from_value(serde_json::json!({
            "key": mail.key, "participants": "Harbor", "people": [], "lead": "Harbor", "mailboxes": [], "fresh": false,
            "facts": { "account": "a", "id": "t", "subject": mail.subject, "date": NOW, "category": "", "team": false, "unread": true, "starred": false, "attachment": false, "invite": false, "messages": 1, "sender": "Harbor", "preview": mail.preview, "sender_address": null, "unread_count": 1, "draft": false, "basis": "", "arrived_at": null },
        }))
        .expect("row");
        let rows = vec![row];
        let (all, codes_only) = (phone(super::super::What::All), phone(super::super::What::None));
        let come = |phone: &Phone, now: i64| prepare(phone, std::slice::from_ref(&mail), &[], &rows, &HashSet::new(), now).come;
        assert!(come(&all, NOW).first().is_some_and(|c| c.signin.as_ref().is_some_and(|s| s.link)), "it works still");
        let later = NOW + 86_400_000;
        let mut over = come(&all, later);
        assert_eq!((over.len(), over[0].signin.is_none()), (1, true), "the mail itself is still news");
        assert!(come(&codes_only, later).is_empty(), "but not to somebody who wants login codes alone");
        let say = say_for(&all, &apple, &Each { come: over.remove(0), quiet: false }, rows.first(), &Around::default(), false, later);
        assert_eq!((say.subject.is_none(), say.preview.is_none()), (true, true));
    }

    #[test]
    fn prepare_rechecks_place_and_drops_expired_codes_and_late_warnings() {
        const NOW: i64 = 1_798_140_000_000;
        let phone = |what: super::super::What, codes: bool| Phone {
            device: "d".into(),
            endpoint: String::new(),
            what,
            woken: 0,
            told: 0,
            times: Vec::new(),
            offset: 0,
            kept_time: 0,
            codes,
            muted: Vec::new(),
            waiting: Vec::new(),
            early: Vec::new(),
            apple: None,
        };
        let make_row = |a: &Arrival| -> Summary {
            let mut row: Summary = serde_json::from_value(serde_json::json!({
                "key": a.key, "participants": "Harbor", "people": [], "lead": "Harbor", "mailboxes": [], "fresh": false,
                "facts": { "account": a.key.account, "id": a.key.id, "subject": a.subject, "date": a.date_ms, "category": "", "team": false, "unread": true, "starred": false, "attachment": false, "invite": false, "messages": 1, "sender": "Harbor", "preview": a.preview, "sender_address": null, "unread_count": 1, "draft": false, "basis": "", "arrived_at": null },
            }))
            .unwrap();
            row.triage = Some(inbox_api::triage::ThreadTriageRow { state: inbox_api::triage::TriageState::Ready, section: Some(inbox_api::triage::HomeSection::Updates), ..Default::default() });
            row
        };
        let code_mail = Arrival {
            seq: 1,
            key: Key::new("a", "t-code"),
            message: "m1".into(),
            from: "Harbor".into(),
            address: Some("login@harbor.example".into()),
            subject: "Your login code".into(),
            preview: "Your login code is 482913. It expires in 10 minutes.".into(),
            arrived_ms: NOW,
            date_ms: NOW,
            watched: false,
            code_to_copy: Some("482913".into()),
            code_verified: false,
            security_alert: false,
            body_incomplete: false,
            held_back: false,
        };
        let ordinary = Arrival {
            seq: 2,
            key: Key::new("a", "t-mail"),
            message: "m2".into(),
            from: "Ana".into(),
            address: Some("ana@work.example".into()),
            subject: "Dinner".into(),
            preview: "Seven at the corner?".into(),
            arrived_ms: NOW,
            date_ms: NOW,
            watched: false,
            code_to_copy: None,
            code_verified: false,
            security_alert: false,
            body_incomplete: false,
            held_back: false,
        };
        let code_row = make_row(&code_mail);
        let mut warned_row = make_row(&ordinary);
        warned_row.triage.as_mut().unwrap().section = Some(inbox_api::triage::HomeSection::NeedsYou);
        warned_row.warning = Some("Not Ana's usual address".into());
        let rows = vec![code_row, warned_row];
        let outside = HashSet::new();

        // While fresh, the code is wanted.
        let fresh = prepare(&phone(super::super::What::None, true), &[code_mail.clone()], &[], &rows, &outside, NOW + 60_000);
        assert_eq!(fresh.come.len(), 1);
        assert!(fresh.come[0].signin.is_some());
        assert!(!fresh.unsure);

        // Once the code has expired (after 10 min), it is dropped for every `what` setting — never sent as ordinary mail.
        for what in [super::super::What::None, super::super::What::NeedsYou, super::super::What::All] {
            let expired = prepare(&phone(what, true), &[code_mail.clone()], &[], &rows, &outside, NOW + 600_001);
            assert!(expired.come.is_empty() && !expired.unsure, "expired code must be dropped for {what:?}");
        }

        // A mail whose warning arrived late is dropped too, for every `what` setting.
        for what in [super::super::What::NeedsYou, super::super::What::All] {
            let warned = prepare(&phone(what, false), &[ordinary.clone()], &[], &rows, &outside, NOW + 1_000);
            assert!(warned.come.is_empty() && !warned.unsure, "late-warned mail must be dropped for {what:?}");
        }
    }

    #[test]
    fn codes_off_caps_device_codes_and_fact_links_at_who() {
        const NOW: i64 = 1_798_140_000_000;
        let apple: Apple = serde_json::from_value(serde_json::json!({
            "token": "", "topic": "", "sandbox": true,
            "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            "show": "words", "badge": false
        }))
        .unwrap();
        let make_row = |a: &Arrival, subject: &str, preview: &str| -> Summary {
            let mut row: Summary = serde_json::from_value(serde_json::json!({
                "key": a.key, "participants": "Harbor", "people": [], "lead": "Harbor", "mailboxes": [], "fresh": false,
                "facts": { "account": a.key.account, "id": a.key.id, "subject": subject, "date": a.date_ms, "category": "", "team": false, "unread": true, "starred": false, "attachment": false, "invite": false, "messages": 1, "sender": "Harbor", "preview": preview, "sender_address": null, "unread_count": 1, "draft": false, "basis": "", "arrived_at": null },
            }))
            .unwrap();
            row.triage = Some(inbox_api::triage::ThreadTriageRow { state: inbox_api::triage::TriageState::Ready, section: Some(inbox_api::triage::HomeSection::Updates), ..Default::default() });
            row
        };
        let arrival = |subject: &str, preview: &str| Arrival {
            seq: 1,
            key: Key::new("a", "t"),
            message: "m".into(),
            from: "Harbor".into(),
            address: Some("login@harbor.example".into()),
            subject: subject.into(),
            preview: preview.into(),
            arrived_ms: NOW,
            date_ms: NOW,
            watched: false,
            code_to_copy: None,
            code_verified: false,
            security_alert: false,
            body_incomplete: false,
            held_back: false,
        };
        let phone_codes_off = Phone {
            device: "d".into(),
            endpoint: String::new(),
            what: super::super::What::All,
            woken: 0,
            told: 0,
            times: Vec::new(),
            offset: 0,
            kept_time: 0,
            codes: false,
            muted: Vec::new(),
            waiting: Vec::new(),
            early: Vec::new(),
            apple: Some(apple.clone()),
        };
        let render = |a: Arrival, r: Option<Summary>| {
            let come = Come { arrival: a, signin: None, late: false, outside: false };
            let say = say_for(&phone_codes_off, &apple, &Each { come, quiet: false }, r.as_ref(), &Around::default(), false, NOW);
            (say.from.is_some(), say.subject.is_some(), say.preview.is_some(), say.code.is_some())
        };

        // 1. Row carries `SignInFacts::device_code` with ordinary subject/preview.
        let a1 = arrival("Harbor", "Hello Jordan");
        let mut r1 = make_row(&a1, "Harbor", "Hello Jordan");
        r1.signin = Some(inbox_api::SignInFacts { device_code: true, ..Default::default() });
        assert_eq!(render(a1, Some(r1)), (true, false, false, false), "SignInFacts::device_code must hush");

        // 2. Arrival subject/preview asks for a device code (even with no row facts).
        let a2 = arrival("Sign in to Harbor", "On your device, enter W3K9-QT2F.");
        let r2 = make_row(&a2, "Harbor", "Hello Jordan");
        assert_eq!(render(a2, Some(r2)), (true, false, false, false), "arrival asks_for_device_code must hush");

        // 3. Row subject/preview asks for a device code (even if arrival text looks ordinary).
        let a3 = arrival("Harbor", "Hello Jordan");
        let r3 = make_row(&a3, "Sign in to Harbor", "On your device, enter W3K9-QT2F.");
        assert_eq!(render(a3, Some(r3)), (true, false, false, false), "row asks_for_device_code must hush");

        // 4. Row carries `SignInFacts::link` with ordinary subject/preview (where `signin()` is None).
        let a4 = arrival("Harbor", "Hello Jordan");
        let mut r4 = make_row(&a4, "Harbor", "Hello Jordan");
        r4.signin = Some(inbox_api::SignInFacts { link: Some("https://harbor.example/s/abc".into()), ..Default::default() });
        assert_eq!(render(a4, Some(r4)), (true, false, false, false), "SignInFacts::link must hush");

        // 5. Ordinary mail still shows full words.
        let a5 = arrival("Lunch", "Friday at one?");
        let r5 = make_row(&a5, "Lunch", "Friday at one?");
        assert_eq!(render(a5, Some(r5)), (true, true, true, false));
    }

    #[tokio::test]
    async fn replacing_key_while_old_key_is_being_read_does_not_cache_old_signature() {
        struct GatedDrawer {
            pem: Mutex<Option<String>>,
            gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
        }
        impl KeyPlace for GatedDrawer {
            fn read(&self) -> Option<Zeroizing<String>> {
                let val = self.pem.lock().unwrap().clone().map(Zeroizing::new);
                let gate = self.gate.lock().unwrap().take();
                if let Some((entered, release)) = gate {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
                val
            }
            fn write(&self, pem: &str) -> bool {
                *self.pem.lock().unwrap() = Some(pem.to_owned());
                true
            }
            fn remove(&self) {
                *self.pem.lock().unwrap() = None;
            }
        }

        let dir = folder("key-gen-read");
        let old_pem = made_up();
        let new_pem = made_up();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let drawer = Arc::new(GatedDrawer { pem: Mutex::new(None), gate: Mutex::new(None) });
        let push = Arc::new(Push::with(&dir, drawer.clone(), None));
        push.take_key(&old_pem, Named { key_id: "OLDKEY1234".into(), team_id: "TEAM123456".into() }, None).await.unwrap();

        // Arm the gate so `apple_token`'s read pauses after reading the old PEM.
        *drawer.gate.lock().unwrap() = Some((entered_tx, release_rx));
        let p = push.clone();
        let read_task = tokio::spawn(async move { p.apple_token(1_000_000).await });
        tokio::task::spawn_blocking(move || entered_rx.recv().unwrap()).await.unwrap();

        // Replace the key while the old read is still in flight.
        push.take_key(&new_pem, Named { key_id: "NEWKEY5678".into(), team_id: "TEAM123456".into() }, None).await.unwrap();
        release_tx.send(()).unwrap();
        let _old = read_task.await.unwrap();

        // The next token must be signed with the NEW key, not the cached old signature.
        let (jwt, _) = push.apple_token(1_000_001).await.expect("new key token");
        let header: serde_json::Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(jwt.split('.').next().unwrap()).unwrap()).unwrap();
        assert_eq!(header["kid"], serde_json::json!("NEWKEY5678"), "stale old-key signature must not overwrite new key");

        // Also when an old read fails (returns None) after a new key is installed, it must not set apple_missed on the new key.
        let (entered_tx2, entered_rx2) = std::sync::mpsc::channel();
        let (release_tx2, release_rx2) = std::sync::mpsc::channel();
        *drawer.pem.lock().unwrap() = None;
        push.lock().apple_signed = None;
        *drawer.gate.lock().unwrap() = Some((entered_tx2, release_rx2));
        let p2 = push.clone();
        let miss_task = tokio::spawn(async move { p2.apple_token(1_000_002).await });
        tokio::task::spawn_blocking(move || entered_rx2.recv().unwrap()).await.unwrap();
        push.take_key(&new_pem, Named { key_id: "NEWKEY9999".into(), team_id: "TEAM123456".into() }, None).await.unwrap();
        release_tx2.send(()).unwrap();
        let _miss = miss_task.await.unwrap();
        let (jwt2, _) = push.apple_token(1_000_003).await.expect("new key must not be marked missed by stale read");
        let header2: serde_json::Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(jwt2.split('.').next().unwrap()).unwrap()).unwrap();
        assert_eq!(header2["kid"], serde_json::json!("NEWKEY9999"));

        let _gone = std::fs::remove_dir_all(&dir);
    }
}
