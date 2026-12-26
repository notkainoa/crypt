//! Single-use pairing codes: a code shown on this computer opens a link that signs another
//! device in, once, within five minutes.
use base64::Engine as _;
use ring::rand::{SecureRandom, SystemRandom};

use crate::auth::{Basis, DeviceId};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a code may be redeemed.
const LIVE: Duration = Duration::from_secs(300);
/// The most live codes kept; issuing another drops the oldest.
const LIMIT: usize = 100;

/// A code just issued: the string the link carries, and the seconds it stays live.
pub struct Code {
    pub code: String,
    pub expires_in: u64,
}

/// The live codes, oldest first, each with what the session it makes rests on.
pub struct Pairing {
    live: Mutex<VecDeque<Live>>,
}

struct Live {
    code: String,
    issued: Instant,
    basis: Basis,
}

impl Default for Pairing {
    fn default() -> Self {
        Self::new()
    }
}

impl Pairing {
    pub fn new() -> Self {
        Self { live: Mutex::new(VecDeque::new()) }
    }

    /// A new code, live for five minutes from `now`; at a hundred live codes the oldest goes.
    /// `basis` is taken before the asker is checked, so a code asked for as its device is signed
    /// out, or as the password changes, makes no session.
    pub fn issue(&self, now: Instant, mut basis: Basis, setup: bool) -> Code {
        let mut bytes = [0u8; 16];
        let code = match SystemRandom::new().fill(&mut bytes) {
            Ok(()) => base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes),
            // The system's random source does not fail in practice; an empty code is refused
            // by `well_formed`, so nothing can redeem one.
            Err(_) => String::new(),
        };
        if setup { basis.setup = Some(setup_digest(&code)); }
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.retain(|l| now.saturating_duration_since(l.issued) < LIVE);
        if !code.is_empty() {
            while live.len() >= LIMIT {
                let _ignored = live.pop_front();
            }
            live.push_back(Live { code: code.clone(), issued: now, basis });
        }
        Code { code, expires_in: LIVE.as_secs() }
    }

    /// Whether `code` is live: known, unspent and unexpired. Does not spend it.
    pub fn known(&self, code: &str, now: Instant) -> bool {
        if !well_formed(code) {
            return false;
        }
        let live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.iter().any(|l| same(&l.code, code) && now.saturating_duration_since(l.issued) < LIVE)
    }

    /// Spend `code`: what its session rests on, the one time a live code is redeemed; None when it
    /// is unknown, already spent or expired.
    pub fn redeem(&self, code: &str, now: Instant) -> Option<Basis> {
        if !well_formed(code) {
            return None;
        }
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        let at = live.iter().position(|l| same(&l.code, code))?;
        let spent = live.remove(at)?;
        (now.saturating_duration_since(spent.issued) < LIVE).then_some(spent.basis)
    }

    /// Forgets every code: the password changed.
    pub fn clear(&self) {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    /// Forgets the codes these devices asked for: they were signed out.
    pub fn forget(&self, devices: &[DeviceId]) {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).retain(|l| l.basis.by().is_none_or(|by| !devices.iter().any(|d| d == by)));
    }
}

pub(crate) fn setup_digest(code: &str) -> String {
    crate::auth::hex(ring::digest::digest(&ring::digest::SHA256, code.as_bytes()).as_ref())
}

/// Whether two secrets are the same, in a time that says nothing of where they differ.
pub(crate) fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |all, (a, b)| std::hint::black_box(all | (a ^ b))) == 0
}

/// Whether `code` looks like one of ours: 22 characters of base64url without padding, which is
/// 16 random bytes. A code taken from a path is checked with this before it is looked up.
pub fn well_formed(code: &str) -> bool {
    code.len() == 22 && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The addresses `code` may be redeemed at: the tunnel's first when remote access is on, then the
/// allowed hosts' (a proxy's, over https, with its port when it has one: "name:8449"); loopback only
/// when there is no other. `tunnel` is a host or the whole https URL the tunnel reports.
pub fn urls(local_port: u16, tunnel: Option<&str>, hosts: &[String], code: &str) -> Vec<String> {
    let mut urls = Vec::with_capacity(1 + hosts.len());
    if let Some(tunnel) = tunnel {
        let host = tunnel.strip_prefix("https://").or_else(|| tunnel.strip_prefix("http://")).unwrap_or(tunnel);
        let host = host.trim_end_matches('/');
        if !host.is_empty() {
            urls.push(format!("https://{host}/auth/connect/{code}"));
        }
    }
    urls.extend(hosts.iter().map(|host| format!("https://{host}/auth/connect/{code}")));
    if urls.is_empty() {
        urls.push(format!("http://127.0.0.1:{local_port}/auth/connect/{code}"));
    }
    urls
}

/// The allowed hosts as a link has to name them. Tailscale's own names are served at ports of the
/// person's choosing, and another program often has the plain address (443): `served` is where
/// Tailscale leads to this service, and a name it doesn't lead here is left out, since its link would
/// open somebody else's page. Any other proxy is taken at its name.
pub fn reachable(hosts: Vec<String>, served: &[(String, u16)]) -> Vec<String> {
    let mut all = Vec::with_capacity(hosts.len());
    for host in hosts {
        if !host.ends_with(".ts.net") {
            all.push(host);
            continue;
        }
        let here = served.iter().filter(|(name, _)| name.eq_ignore_ascii_case(&host));
        all.extend(here.map(|(_, port)| if *port == 443 { host.clone() } else { format!("{host}:{port}") }));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_is_the_same() {
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab") && !same("", "a") && same("", ""));
    }

    #[test]
    fn a_link_leads_to_this_service_or_isnt_there() {
        let hosts = || vec!["mac.example.ts.net".to_owned(), "mail.example.com".to_owned()];
        let served = |port| vec![("mac.example.ts.net".to_owned(), port)];
        let links = |served: &[(String, u16)]| urls(49731, None, &reachable(hosts(), served), "CODE");
        assert_eq!(links(&served(8449)), ["https://mac.example.ts.net:8449/auth/connect/CODE", "https://mail.example.com/auth/connect/CODE"]);
        assert_eq!(links(&served(443))[0], "https://mac.example.ts.net/auth/connect/CODE");
        assert_eq!(links(&[]), ["https://mail.example.com/auth/connect/CODE"], "the plain address is another program's");
        assert_eq!(urls(49731, None, &reachable(vec!["mac.example.ts.net".to_owned()], &[]), "CODE"), ["http://127.0.0.1:49731/auth/connect/CODE"]);
    }
}
