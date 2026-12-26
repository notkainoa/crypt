//! Settings › Remote access: what the page shows, and the calls it makes to the profile's service.
//! The calls run on a thread of their own, over loopback, as the service's local client
//! (inbox_server::local); nothing here waits for one. Only an app whose mail is the service's has
//! the page. A browser is a device, not the service's own computer: it asks for what a device may
//! (the devices, a pairing link), with its own session.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use rune::time::Instant;

/// How often the page asks again while it's open (a device connecting, remote access starting).
const AGAIN: Duration = Duration::from_secs(2);
/// And while remote access is on its way, or was just asked for.
const SOON: Duration = Duration::from_millis(900);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Off,
    /// Its first time: the tunnel's certificate is issued, which can take minutes.
    SettingUp,
    Connecting,
    On,
    Failed,
}

/// GET /api/remote.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct Access {
    pub enabled: bool,
    #[serde(default)]
    pub state: State,
    #[serde(default)]
    pub url: Option<String>,
    /// Why it failed, or (while it's on its way) what it met and is trying again past.
    #[serde(default)]
    pub reason: Option<String>,
}

impl Access {
    /// How it stands for the page. Off is off from when it's asked for, whatever is still being let
    /// go of; on, before the service has begun, is on its way.
    pub fn standing(&self) -> State {
        match (self.enabled, self.state) {
            (false, _) => State::Off,
            (true, State::Off) => State::Connecting,
            (true, s) => s,
        }
    }
}

/// One of GET /api/devices.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub seen_ms: Option<i64>,
    /// The device asking: this browser.
    #[serde(default)]
    pub current: bool,
}

/// POST /api/pair.
#[derive(Clone, Debug, serde::Deserialize)]
struct Pair {
    path: String,
    #[serde(default)]
    urls: Vec<String>,
    expires_in: u64,
}

/// A pairing link being shown.
#[derive(Clone, Debug)]
pub struct Pairing {
    pub url: String,
    /// The link as a QR code; None for a link only this computer can open.
    pub code: Option<Code>,
    pub until: Instant,
    /// The devices there were when it was made: one more is the one it connected.
    before: Vec<String>,
}

impl Pairing {
    /// Seconds left, 0 once it has expired.
    pub fn left(&self) -> u64 {
        self.until.saturating_duration_since(Instant::now()).as_secs_f64().ceil() as u64
    }
}

/// A QR code: its side in modules, and the dark runs (x, y, length).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code {
    pub side: usize,
    pub runs: Vec<(usize, usize, usize)>,
}

impl Code {
    pub fn of(text: &str) -> Option<Code> {
        let q = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M).ok()?;
        let side = q.width();
        let dark = q.to_colors();
        let mut runs = Vec::new();
        for (y, line) in dark.chunks(side).enumerate() {
            let mut x = 0;
            while x < side {
                let n = line[x..].iter().take_while(|c| **c == qrcode::Color::Dark).count();
                if n > 0 {
                    runs.push((x, y, n));
                }
                x += n.max(1);
            }
        }
        Some(Code { side, runs })
    }
}

/// What a press on the page asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    Open,
    Access(bool),
    Pair,
    CopyLink,
    CopyAddress,
    ShowPassword(bool),
    CopyPassword,
    /// Asks first; then Confirm or Cancel.
    NewPassword,
    ConfirmPassword,
    CancelPassword,
    Remove(String),
    /// This browser's session ends (the app does it: what's written is kept first).
    SignOut,
}

#[derive(Clone, Debug)]
enum Ask {
    Refresh,
    Access(bool),
    Pair,
    Password,
    NewPassword,
    Remove(String),
}

enum Told {
    /// How it stands; the choice it answers, if it was one.
    Access(Result<Access, String>, Option<bool>),
    Devices(Result<Vec<Device>, String>),
    Pair(Result<Pair, String>),
    Password(Result<String, String>),
}

/// What was last copied: its button says so until something else is pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copied {
    Link,
    Address,
    Password,
}

/// Takes what to ask (false: it can't), and where the answers come.
type Worker = (Box<dyn Fn(Ask) -> bool>, mpsc::Receiver<Told>);

#[derive(Default)]
pub struct Remote {
    /// The app's mail is the service's.
    pub available: bool,
    /// The page is in the settings sheet's place.
    pub page: bool,
    /// It may make a link for another device.
    pub pairs: bool,
    /// It may sign other devices out: the Mac's own app (a browser's session is a device's).
    pub signs_out: bool,
    pub access: Option<Access>,
    /// The choice just pressed, until the service has answered it.
    pub wanted: Option<bool>,
    pub devices: Option<Vec<Device>>,
    pub pairing: Option<Pairing>,
    pub making: bool,
    pub password: Option<String>,
    pub shown: bool,
    pub confirming: bool,
    pub copied: Option<Copied>,
    /// Devices being removed.
    pub removing: Vec<String>,
    /// The service couldn't be started: the mail is this process's for the run, and why.
    pub failed: Option<String>,
    /// Since when it has been setting up, for the time it has taken.
    pub setting_up: Option<Instant>,
    /// The problem is that the page couldn't be read again: over once it can.
    unread: bool,
    /// Why the last call didn't do what was asked.
    pub problem: Option<String>,
    copy_password: bool,
    asked: Option<Instant>,
    second: u64,
    worker: Option<Worker>,
    /// A headless capture's: nothing is asked.
    sample: bool,
}

impl Remote {
    /// The page for a profile whose mail is the service's. The thread starts when it's first
    /// opened.
    pub fn new(available: bool) -> Remote {
        #[cfg(target_arch = "wasm32")]
        // A device is added on the Mac itself (POST /api/pair refuses a browser's session).
        let pairs = false;
        #[cfg(not(target_arch = "wasm32"))]
        let pairs = true;
        Remote { available, pairs, signs_out: !cfg!(target_arch = "wasm32"), ..Remote::default() }
    }

    /// The service couldn't be started.
    pub fn failed(&mut self, why: String) {
        self.leave();
        self.failed = Some(why);
    }

    fn ask(&mut self, ask: Ask, profile: &std::path::Path, wake: &Arc<dyn Fn() + Send + Sync>) {
        if self.sample || self.failed.is_some() {
            return;
        }
        if self.worker.is_none() {
            self.worker = worker(profile, wake.clone());
        }
        let sent = self.worker.as_ref().is_some_and(|(send, _)| send(ask));
        if !sent {
            self.problem = Some("Aplos Mail couldn't ask its service.".to_owned());
        }
    }

    /// A press on the page. What to copy, if it copies.
    pub fn act(&mut self, act: Act, profile: &std::path::Path, wake: &Arc<dyn Fn() + Send + Sync>) -> Option<String> {
        self.copied = None;
        self.problem = None;
        self.unread = false;
        match act {
            Act::Open => {
                self.page = true;
                self.asked = Some(Instant::now());
                self.ask(Ask::Refresh, profile, wake);
            }
            Act::Access(on) => {
                // Asked again after it failed, it's tried again.
                if self.access.as_ref().is_some_and(|a| a.enabled == on && a.state != State::Failed) && self.wanted.is_none() {
                    return None;
                }
                self.wanted = Some(on);
                self.ask(Ask::Access(on), profile, wake);
            }
            Act::Pair => {
                self.making = true;
                self.ask(Ask::Pair, profile, wake);
            }
            Act::CopyLink => {
                let url = self.pairing.as_ref()?.url.clone();
                self.copied = Some(Copied::Link);
                return Some(url);
            }
            Act::CopyAddress => {
                let url = self.access.as_ref()?.url.clone()?;
                self.copied = Some(Copied::Address);
                return Some(url);
            }
            Act::ShowPassword(on) => {
                self.shown = on;
                if on && self.password.is_none() {
                    self.ask(Ask::Password, profile, wake);
                }
            }
            Act::CopyPassword => match &self.password {
                Some(p) => {
                    let p = p.clone();
                    self.copied = Some(Copied::Password);
                    return Some(p);
                }
                None => {
                    self.copy_password = true;
                    self.ask(Ask::Password, profile, wake);
                }
            },
            Act::NewPassword => self.confirming = true,
            Act::CancelPassword => self.confirming = false,
            Act::ConfirmPassword => {
                self.confirming = false;
                self.shown = true;
                self.ask(Ask::NewPassword, profile, wake);
            }
            Act::Remove(id) => {
                self.removing.push(id.clone());
                self.ask(Ask::Remove(id), profile, wake);
            }
            Act::SignOut => {}
        }
        None
    }

    /// Escape, a click outside or the back control: the question, then the page. Whether there
    /// was something to leave.
    pub fn back(&mut self) -> bool {
        if std::mem::take(&mut self.confirming) {
            return true;
        }
        let was = self.page;
        self.leave();
        was
    }

    /// The page is put away: the password isn't kept, and a link made isn't shown again.
    pub fn leave(&mut self) {
        self.problem = None;
        if !self.page {
            return;
        }
        self.page = false;
        self.password = None;
        self.shown = false;
        self.confirming = false;
        self.copy_password = false;
        self.pairing = None;
        self.copied = None;
    }

    /// Between frames. Whether the page changed, and what to copy.
    pub fn tick(&mut self, profile: &std::path::Path, wake: &Arc<dyn Fn() + Send + Sync>) -> (bool, Option<String>) {
        let mut changed = false;
        let mut copy = None;
        while let Some(told) = self.worker.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) {
            changed = true;
            match told {
                // Asked before the choice was made: the choice's own answer is on its way.
                Told::Access(_, None) if self.wanted.is_some() => {}
                Told::Access(r, chose) => {
                    if chose.is_some() {
                        self.wanted = None;
                    }
                    match r {
                        Ok(mut a) => {
                            // Answered before the service has begun: how it stood until now.
                            if chose == Some(true) && a.enabled && matches!(a.state, State::Off | State::Failed) {
                                a.state = State::Connecting;
                                a.reason = None;
                            }
                            match a.standing() {
                                State::SettingUp => {
                                    self.setting_up.get_or_insert_with(Instant::now);
                                }
                                _ => self.setting_up = None,
                            }
                            self.access = Some(a);
                            if std::mem::take(&mut self.unread) {
                                self.problem = None;
                            }
                        }
                        Err(e) => {
                            self.unread = chose.is_none();
                            self.problem = Some(e);
                        }
                    }
                }
                Told::Devices(Ok(d)) => {
                    // The link connected one: it's spent, and the device is in the list.
                    if self.pairing.as_ref().is_some_and(|p| d.iter().any(|x| !p.before.contains(&x.id))) {
                        self.pairing = None;
                    }
                    self.removing.retain(|id| d.iter().any(|x| x.id == *id));
                    self.devices = Some(d);
                }
                Told::Devices(Err(e)) => {
                    // With the rest unread it has been said.
                    if !self.unread {
                        self.problem = Some(e);
                    }
                    self.removing.clear();
                }
                Told::Pair(r) => {
                    self.making = false;
                    match r {
                        Ok(p) if self.page => self.pairing = Some(pairing(&p, self.devices.as_deref().unwrap_or_default())),
                        Ok(_) => {}
                        Err(e) => self.problem = Some(e),
                    }
                }
                Told::Password(r) => match r {
                    Ok(p) if self.page => {
                        if std::mem::take(&mut self.copy_password) {
                            copy = Some(p.clone());
                            self.copied = Some(Copied::Password);
                        }
                        self.password = Some(p);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        self.copy_password = false;
                        self.shown = false;
                        self.problem = Some(e);
                    }
                },
            }
        }
        if self.page {
            let left = self.pairing.as_ref().map_or(0, Pairing::left);
            if left != self.second {
                self.second = left;
                changed = true;
            }
            // The time it has taken so far.
            changed |= self.setting_up.is_some();
            let going = self.access.as_ref().is_some_and(|a| matches!(a.standing(), State::SettingUp | State::Connecting));
            if self.asked.is_none_or(|t| t.elapsed() >= if going { SOON } else { AGAIN }) && self.wanted.is_none() {
                self.asked = Some(Instant::now());
                self.ask(Ask::Refresh, profile, wake);
            }
        }
        (changed, copy)
    }

    /// For a capture: remote access on, two devices, and (with `pairing`) a link being shown.
    pub fn sample(paired: bool) -> Remote {
        let device = |id: &str, name: &str, ago: i64| Device { id: id.to_owned(), name: name.to_owned(), seen_ms: Some(inbox_core::time::now_ms() - ago * 60_000), current: false };
        let url = "https://quiet-otter-4182.opentunnel.example".to_owned();
        let devices = vec![device("a", "iPhone", 0), device("b", "Chrome on Windows", 60 * 26)];
        let pair = Pair { path: "/auth/connect/3mTq0n1yVYw5q0Zb2pJk8A".to_owned(), urls: vec![url.clone()], expires_in: 272 };
        Remote {
            available: true,
            pairs: true,
            signs_out: true,
            page: true,
            access: Some(Access { enabled: true, state: State::On, url: Some(url), reason: None }),
            pairing: paired.then(|| pairing(&pair, &devices)),
            devices: Some(devices),
            sample: true,
            ..Remote::default()
        }
    }
}

/// The link to show: the one another device can open first, whole.
fn pairing(p: &Pair, devices: &[Device]) -> Pairing {
    let base = p.urls.iter().find(|u| u.starts_with("https://")).or(p.urls.first()).cloned().unwrap_or_default();
    let url = if base.contains(&p.path) { base } else { format!("{}{}", base.trim_end_matches('/'), p.path) };
    let far = url.starts_with("https://");
    Pairing { code: far.then(|| Code::of(&url)).flatten(), url, until: Instant::now() + Duration::from_secs(p.expires_in), before: devices.iter().map(|d| d.id.clone()).collect() }
}

#[cfg(target_arch = "wasm32")]
fn worker(_: &std::path::Path, wake: Arc<dyn Fn() + Send + Sync>) -> Option<Worker> {
    use crate::web::call;
    use serde_json::Value;
    fn as_<T: serde::de::DeserializeOwned>(r: Result<Value, String>) -> Result<T, String> {
        r.and_then(|v| serde_json::from_value(v).map_err(|_| "Aplos Mail's service gave an answer that couldn't be read.".to_owned()))
    }
    let (told, rx) = mpsc::channel::<Told>();
    let send = move |ask: Ask| {
        let (told, wake) = (told.clone(), wake.clone());
        wasm_bindgen_futures::spawn_local(async move {
            let devices = async || Told::Devices(as_(call("GET", "/api/devices").await));
            let answers = match ask {
                Ask::Refresh => vec![Told::Access(as_(call("GET", "/api/remote").await), None), devices().await],
                Ask::Pair => vec![Told::Pair(as_(call("POST", "/api/pair").await))],
                Ask::Remove(id) => match call("DELETE", &format!("/api/devices/{id}")).await {
                    Ok(_) => vec![devices().await],
                    Err(e) => vec![devices().await, Told::Devices(Err(e))],
                },
                // The service's own computer's to ask (the page offers none of them here).
                Ask::Access(_) | Ask::Password | Ask::NewPassword => vec![],
            };
            for a in answers {
                let _gone = told.send(a);
            }
            wake();
        });
        true
    };
    Some((Box::new(send), rx))
}

#[cfg(not(target_arch = "wasm32"))]
fn worker(profile: &std::path::Path, wake: Arc<dyn Fn() + Send + Sync>) -> Option<Worker> {
    use inbox_server::local::call;
    use serde_json::{Value, json};
    fn as_<T: serde::de::DeserializeOwned>(r: Result<Value, inbox_server::local::CallError>) -> Result<T, String> {
        r.map_err(|e| e.to_string()).and_then(|v| serde_json::from_value(v).map_err(|_| "Aplos Mail's service gave an answer that couldn't be read.".to_owned()))
    }
    fn password(r: Result<Value, inbox_server::local::CallError>) -> Result<String, String> {
        #[derive(serde::Deserialize)]
        struct P {
            password: String,
        }
        as_::<P>(r).map(|p| p.password)
    }
    let (tx, asks) = mpsc::channel::<Ask>();
    let (told, rx) = mpsc::channel::<Told>();
    let profile = profile.to_path_buf();
    let work = move || {
        while let Ok(ask) = asks.recv() {
            let devices = || Told::Devices(as_(call(&profile, "GET", "/api/devices", None)));
            let answers = match ask {
                Ask::Refresh => vec![Told::Access(as_(call(&profile, "GET", "/api/remote", None)), None), devices()],
                Ask::Access(on) => vec![Told::Access(as_(call(&profile, "PUT", "/api/remote", Some(&json!({ "enabled": on })))), Some(on))],
                Ask::Pair => vec![Told::Pair(as_(call(&profile, "POST", "/api/pair", Some(&json!({})))))],
                Ask::Password => vec![Told::Password(password(call(&profile, "GET", "/api/password", None)))],
                Ask::NewPassword => vec![Told::Password(password(call(&profile, "POST", "/api/password", Some(&json!({}))))), devices()],
                Ask::Remove(id) => match call(&profile, "DELETE", &format!("/api/devices/{id}"), None) {
                    Ok(_) => vec![devices()],
                    Err(e) => vec![devices(), Told::Devices(Err(e.to_string()))],
                },
            };
            for a in answers {
                if told.send(a).is_err() {
                    return;
                }
            }
            wake();
        }
    };
    std::thread::Builder::new().name("inbox-remote".into()).spawn(work).ok()?;
    Some((Box::new(move |ask| tx.send(ask).is_ok()), rx))
}
