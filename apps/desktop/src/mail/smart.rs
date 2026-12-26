//! Smart cards on the mail model's side (`glance` reads them): each message's card read once
//! and kept by message, each row's read from its subject and start, the choice to mark sign-in
//! code mail done once its code is copied (this Mac's, kept in the profile), and what a card's
//! buttons and the command menu's "Copy code" do.
//!
//! Nothing here reaches the engine or another Mac: every Mac reads the same mail the same way.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use inbox_api::{ContentState, Key, ReaderMessage, Summary};
use inbox_engine::ai::row_line;

use super::glance::{self, Glance, Source};
use super::login_card::{Card, Do, Press};
use super::{Effect, Effects, Event, Item, Mail, NoticeKind, Selection, UndoRef};

/// A sign-in code shows on its row this long after it came: codes last minutes, and an hour
/// covers a slow sign-in without leaving old codes on the list.
pub const CODE_FRESH_MS: i64 = 60 * 60 * 1000;

/// The notice once a code is copied.
pub const CODE_COPIED: &str = "Code copied";

/// What a card's buttons, a row's hover action and the command menu ask for.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Put this conversation's sign-in code on the clipboard; mark it done when the person chose
    /// that.
    CopyCode(Key, String),
    /// The same from the sign-in's notice, with the date of the mail that it showed: that one was seen.
    CopyNotice(Key, String, i64),
    /// A press on a login code card in the app's window (login_card.rs).
    Card(Press),
    /// What one over another app came to; its code is on the clipboard already.
    CardDid(Do),
    /// Put a tracking number or a confirmation on the clipboard; the notice names it.
    Copy(String, &'static str),
    /// Open the card's link (https, checked by `glance`) in the browser.
    Open(String),
    /// Settings › Inbox: mark sign-in code mail done once its code is copied.
    DoneAfterCopy(bool),
    /// A sign-in's link (signin.rs): the app asks first, with the site's name, then opens it
    /// (`SignedIn`). Without a link the engine could read, or a window to ask in: its mail, opened here.
    SignIn(Key, Option<String>),
    /// Its page, opened in the browser: asked for and said yes to, or pressed on a notification.
    SignedIn(Key, String),
    /// Put sign-ins away: their strip and row actions go, the mail stays (signin.rs).
    PutAway(Vec<Key>),
    /// Dismiss the bottom floating sign-in toast for the current set of sign-ins (reappears if a
    /// newer fresh code or link arrives; the `Sign-ins` tab stays visible while they remain fresh).
    DismissToast(Vec<Key>),
}

/// Cards kept by what they're of, each with the stamp of what it was read from.
type Kept<K> = RefCell<HashMap<K, (u64, Option<Glance>)>>;

thread_local! {
    /// Each message's card, by message.
    static MESSAGES: Kept<String> = RefCell::new(HashMap::new());
    /// Each row's, by conversation.
    static ROWS: Kept<(String, String)> = RefCell::new(HashMap::new());
}

/// FNV-1a over what a card is read from, so a card is read again only when that changed.
fn stamp(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in (p.len() as u64).to_le_bytes().iter().chain(p.iter()) {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn kept<K: std::hash::Hash + Eq + Clone>(map: &Kept<K>, key: &K, at: u64, read: impl FnOnce() -> Option<Glance>) -> Option<Glance> {
    if let Some((s, g)) = map.borrow().get(key)
        && *s == at
    {
        return g.clone();
    }
    let g = read();
    let mut m = map.borrow_mut();
    if m.len() > 4096 {
        m.clear();
    }
    m.insert(key.clone(), (at, g.clone()));
    g
}

/// The card over message `m`, when it has one: never on the person's own mail or a draft. Read
/// from the conversation's subject, the message's text (its start while the text is on its
/// way) and its HTML once that's here.
pub fn of_message(mail: &Mail, m: &ReaderMessage) -> Option<Glance> {
    if m.from_me || crate::parts::thread::is_draft(mail, m) {
        return None;
    }
    let subject = mail.reader().page.as_ref().map_or("", |p| p.title.as_str());
    let text = match (&m.content, m.header.text.as_deref()) {
        (ContentState::Loaded, Some(t)) => t,
        _ => m.header.preview.as_str(),
    };
    // The demo's senders are who they say: nothing in it came over a wire to be shown.
    let demo = mail.reader().page.as_ref().is_some_and(|p| mail.is_demo(&p.key.account));
    let body = mail.html_body(&m.header.id);
    let html: Option<&[u8]> = body.map(|b| b.full.as_deref().unwrap_or(&b.html));
    let from = m.header.from.address.as_deref();
    // `Arc<Body>` is immutable once constructed: its pointer and byte length uniquely identify its
    // HTML without hashing hundreds of kilobytes byte-by-byte on every call.
    let body_sig: [u8; 16] = match body {
        Some(b) => {
            let mut buf = [0u8; 16];
            buf[..8].copy_from_slice(&(std::sync::Arc::as_ptr(b) as u64).to_le_bytes());
            buf[8..].copy_from_slice(&(html.map_or(0, <[u8]>::len) as u64).to_le_bytes());
            buf
        }
        None => [0u8; 16],
    };
    let at = stamp(&[subject.as_bytes(), text.as_bytes(), &body_sig, from.unwrap_or("").as_bytes(), m.authenticated_domain.as_deref().unwrap_or("").as_bytes()]);
    let read = MESSAGES.with(|map| {
        kept(map, &m.header.id, at, || {
            let html = html.map(String::from_utf8_lossy);
            crate::mail::shield::quietly("glance", || {
                // Only what may be said over it unasked, as the engine's card does (`glance::may_say`).
                let source = Source { subject, from, text, html: html.as_deref(), authenticated: m.authenticated_domain.as_deref(), date_ms: m.header.date };
                let read = if demo { glance::read(&source) } else { glance::read_for_triage(&source).map(|(g, _)| g) };
                read.filter(|g| glance::may_say(&source, g, demo))
            })
            .flatten()
        })
    })
;
    // A code is the engine's to say, which knows whether all of the message is here: its start can end
    // inside a number, and its HTML can say that it's a device's.
    match read {
        Some(Glance::Flight(_) | Glance::Booking(_)) => read,
        // Its plain part can be empty: then only the engine has read the HTML's words.
        read => m.code_to_copy.clone().map(|code| Glance::Code(glance::Code { code })).or(read.filter(|g| !matches!(g, Glance::Code(_)))),
    }
    .filter(|g| !(matches!(g, Glance::Code(_)) && mail.reader().page.as_ref().and_then(|p| mail.summary(&p.key)).and_then(|t| t.signin.as_ref()).is_some_and(inbox_api::SignInFacts::offers_none)))
}

/// A row's card, read from its subject and the start of its newest message alone (`row_line::card`), once for as long as
/// those stay as they are.
pub fn of_row(t: &Summary) -> Option<Glance> {
    row_line::card(t, |source| {
        let at = stamp(&[source.subject.as_bytes(), source.text.as_bytes(), source.from.unwrap_or("").as_bytes()]);
        ROWS.with(|map| kept(map, &(t.key.account.clone(), t.key.id.clone()), at, || crate::mail::shield::quietly("glance", || row_line::read(source)).flatten()))
    })
}

/// The sign-in code a row shows: its newest message's, while that's under an hour old. None on
/// mail the impostor guard flags: such mail gets no card, so no code of it either.
pub fn fresh_code(mail: &Mail, t: &Summary) -> Option<String> {
    if t.impostor.is_some() {
        return None;
    }
    let age = mail.clock().now_ms - t.facts.date;
    if !(-5 * 60 * 1000..CODE_FRESH_MS).contains(&age) {
        return None;
    }
    // Past the time the mail itself gives ("expires in 10 minutes"): no longer shown as fresh.
    if let Some(s) = mail.classify_signin(t)
        && s.stated
        && mail.clock().now_ms >= s.ends
    {
        return None;
    }
    match of_row(t) {
        Some(Glance::Code(c)) => Some(c.code),
        _ => None,
    }
}

static DONE_AFTER_COPY: AtomicBool = AtomicBool::new(false);
static FILE: Mutex<Option<PathBuf>> = Mutex::new(None);
const FILE_NAME: &str = "smart-cards.json";

/// Reads this Mac's choice from the profile, once at launch.
pub fn load(profile: &Path) {
    let path = profile.join(FILE_NAME);
    let on = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).and_then(|v| v.get("doneAfterCopy").and_then(serde_json::Value::as_bool)).unwrap_or(false);
    DONE_AFTER_COPY.store(on, Ordering::Relaxed);
    *FILE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
}

/// Whether sign-in code mail is marked done once its code is copied.
pub fn done_after_copy() -> bool {
    DONE_AFTER_COPY.load(Ordering::Relaxed)
}

fn set_done_after_copy(on: bool) {
    DONE_AFTER_COPY.store(on, Ordering::Relaxed);
    let path = FILE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    if let Some(path) = path {
        let body = serde_json::json!({ "doneAfterCopy": on }).to_string();
        if let Err(e) = std::fs::write(&path, body) {
            eprintln!("inbox: couldn't keep the sign-in code choice: {e}");
        }
    }
}

impl Mail {
    /// A card's button, a row's hover action or the command menu's (`Event::Glance`).
    pub(crate) fn glance_step(&mut self, act: Act, now: f64) -> Effects {
        let mut fx = Effects::new();
        match act {
            Act::Card(press) => {
                for did in self.login_card_press(press, std::time::Instant::now()) {
                    if let Do::Copy(card) = &did {
                        fx.push(Effect::Copy(card.code.clone()));
                    }
                    self.card_did(did, now, &mut fx);
                }
            }
            Act::CardDid(did) => self.card_did(did, now, &mut fx),
            // On a card already: it says so itself.
            Act::CopyCode(key, code) if self.login_cards().cards().iter().any(|c| c.key.as_ref() == Some(&key) && c.code == code) => {
                let at = self.login_cards().cards().iter().position(|c| c.key.as_ref() == Some(&key)).unwrap_or_default();
                fx.extend(self.glance_step(Act::Card(Press::Copy(at)), now));
            }
            Act::CopyCode(key, code) => {
                fx.push(Effect::Copy(code));
                self.use_signins([key.clone()]);
                if done_after_copy() && self.rights(&key).archive {
                    // Its Done notice says what happened, with Undo.
                    fx.extend(self.step_inner(Event::ArchiveItem(Item::Thread(key)), now));
                } else {
                    self.show_notice(NoticeKind::Info, CODE_COPIED.to_owned(), None, UndoRef::None, now, &mut fx);
                }
                self.sync_signins_view(&mut fx);
            }
            Act::CopyNotice(key, code, date_ms) => {
                self.saw_notification(Some((key.clone(), date_ms)));
                fx = self.glance_step(Act::CopyCode(key, code), now);
                self.saw_notification(None);
            }
            Act::Copy(text, what) => {
                fx.push(Effect::Copy(text));
                self.show_notice(NoticeKind::Info, format!("{what} copied"), None, UndoRef::None, now, &mut fx);
            }
            Act::Open(url) => fx.push(Effect::OpenUrl(url)),
            Act::DoneAfterCopy(on) => set_done_after_copy(on),
            Act::SignIn(key, _) => {
                self.use_signins([key.clone()]);
                fx.extend(self.step_inner(Event::Activate(Item::Thread(key)), now));
            }
            Act::SignedIn(key, url) => {
                self.use_signins([key]);
                fx.push(Effect::OpenUrl(url));
                self.sync_signins_view(&mut fx);
            }
            Act::PutAway(keys) => {
                self.use_signins(keys);
                self.sync_signins_view(&mut fx);
            }
            Act::DismissToast(keys) => self.dismiss_signin_toast(keys),
        }
        fx
    }

    /// What a login code card came to. Closing one leaves its email as it is.
    fn card_did(&mut self, did: Do, now: f64, fx: &mut Effects) {
        // They saw this email on the card, and nothing that came in its conversation since.
        if let Do::Copy(c) | Do::Done(c) = &did
            && let Some(key) = &c.key
        {
            self.saw_notification(Some((key.clone(), c.date_ms)));
        }
        match did {
            Do::Copy(Card { key: Some(key), date_ms, .. }) => {
                // The first time only: after that it's in the archive, or stays by the person's choice.
                let first = self.signin_fresh(&key).is_some_and(|f| f.date_ms <= date_ms);
                self.use_signins_of([(key.clone(), date_ms)]);
                if first && done_after_copy() && self.rights(&key).archive {
                    fx.extend(self.step_inner(Event::ArchiveItem(Item::Thread(key)), now));
                }
            }
            Do::Done(Card { key: Some(key), date_ms, .. }) => {
                self.use_signins_of([(key.clone(), date_ms)]);
                if !(done_after_copy() && self.rights(&key).archive) {
                    fx.extend(self.step_inner(Event::ArchiveItem(Item::Thread(key)), now));
                }
            }
            Do::Open(Card { key: Some(key), .. }) => fx.extend(self.step_inner(Event::ActivateNewest(key), now)),
            Do::NotACode(Card { key: Some(key), date_ms, .. }) => self.use_signins_of([(key, date_ms)]),
            Do::Closed(Card { key: Some(key), .. }) => self.dismiss_signin_toast([key]),
            Do::Copy(_) | Do::Done(_) | Do::Open(_) | Do::NotACode(_) | Do::Closed(_) | Do::Stop | Do::LeftAlone(_) | Do::Gone(_) => {}
        }
        self.saw_notification(None);
        self.sync_signins_view(fx);
    }

    /// The sign-in code the command menu's "Copy code" copies: in a conversation, its newest
    /// message's that has one; on the list, the cursor's row's while it's fresh. Neither on mail
    /// the impostor guard flags.
    pub fn code_target(&self) -> Option<(Key, String)> {
        match &self.selection {
            Selection::Reading { thread, .. } => {
                let page = self.reader.page.as_ref()?;
                for m in page.messages.iter().rev().filter(|m| m.impostor.is_none() && !m.from_me) {
                    if let Some(Glance::Code(c)) = of_message(self, m) {
                        return Some((thread.clone(), c.code));
                    }
                    // It can have a newer code: an earlier mail's would be the wrong one.
                    if !matches!(m.content, ContentState::Loaded) {
                        return None;
                    }
                }
                None
            }
            Selection::Cursor(Item::Thread(key)) => {
                let t = self.summary(key)?;
                fresh_code(self, t).map(|c| (key.clone(), c))
            }
            _ => None,
        }
    }
}
