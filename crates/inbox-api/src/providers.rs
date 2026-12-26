//! The mail providers Crypt knows by name: who an address's mail is with, how it signs in, its
//! servers, and how the add-your-mail steps look for it. Discovery (source-gmail's `discover`)
//! answers from here first: a provider's own address domain by `by_domain`, a domain of one's own
//! by its MX host (`by_mx`); it names the provider by its `id` (`Discovery::provider_id`), and
//! the app takes the name, colour, logo and words from here by that id, and knows a provider's
//! own domains as they're typed (`of_address`, no lookup, no allocation).
//!
//! The table is generated at build time (build.rs) from `providers/catalog.json`, the researched
//! catalog kept as it was written, and `providers/overrides.json`, the loader's decisions on top
//! of it, each with its reason. build.rs refuses bad data (it says which record and why) and
//! writes the result to `OUT_DIR/providers.rs`; nothing is read or fetched at run time.
//!
//! The rules it applies:
//! - **Domains**: lower case, valid host names, each in one record only.
//! - **Trust**: a record is `Checked` when its confidence is high or medium and each of its
//!   servers accepted a connection when the catalog was checked (or the override says so, for
//!   servers taken from the table before the catalog). Otherwise `Unchecked`: its name, colour and
//!   words are used, but discovery looks the servers up first (autoconfig, Thunderbird's database,
//!   SRV) and falls back to the record's own.
//! - **MX**: a host is matched by its longest suffix that a record claims. A suffix claimed by one
//!   record names it; claimed by several, it names the one with no address domains of its own
//!   (the hosted or business record), if exactly one; else, when all of them have the same
//!   servers, sign-in and kind, those servers with no name; else nothing (`Mx::Unclear`, and the
//!   lookup goes on as for an unknown domain). A no-IMAP record with no address domains (a
//!   filtering gateway or a forwarder) claims no MX: the mailbox is elsewhere.
//! - **Not loaded**: a record with no address domain and no MX that names it (a control panel's
//!   defaults, such as cPanel's `mail.<domain>`) can't be recognised; the guesses cover it.
//! - **Colours**: the catalog's only where a machine found it on the cited page, or where an
//!   override gives a sourced one.
//! - **Hosts**: a fixed name; a pattern on the person's own domain (`mail.<domain>`, filled in by
//!   discovery with the address's domain); or the account's own (`<login>.kasserver.com`,
//!   `***.sakura.ne.jp`), which is never filled in, guessed or shown.

use crate::provider::Security;

/// How a provider's mail is added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Google's sign-in (Gmail, Google Workspace).
    Google,
    /// Microsoft's sign-in (Outlook.com, Microsoft 365).
    Microsoft,
    /// IMAP and SMTP with a password.
    Imap,
    /// Only through the provider's own bridge app on the computer (Proton Mail Bridge).
    Bridge,
    /// No IMAP at all.
    Unsupported,
}

/// Which secret its IMAP and SMTP take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Password {
    Account,
    AppPassword,
    AppPasswordIf2fa,
    OauthOnly,
}

/// What its servers take as the user name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Username {
    Address,
    LocalPart,
    /// One the provider issues per account (an account ID, a line's user name): the person types it.
    Other,
}

/// Whether its servers can be answered as they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// They accepted a connection when the catalog was checked, from a high or medium source.
    Checked,
    /// Not reached, from a low source, or a pattern: looked up live first, these as the fallback.
    Unchecked,
}

/// A server's host name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    Fixed(&'static str),
    /// `before`, the address's domain, `after` (`mail.<domain>` is before "mail.", after "").
    OnDomain { before: &'static str, after: &'static str },
    /// The account's own, from its control panel: never filled in, guessed or shown.
    PerAccount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Server {
    pub host: Host,
    pub port: u16,
    pub security: Security,
}

#[derive(Debug)]
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    /// The address domains it gives out, lower case; each domain is in one record only.
    pub domains: &'static [&'static str],
    /// The MX host suffixes it claims (see the MX rule above for which record a host names).
    pub mx_suffixes: &'static [&'static str],
    pub imap: Option<Server>,
    pub smtp: Option<Server>,
    pub username: Username,
    pub password: Password,
    pub app_password_url: Option<&'static str>,
    /// IMAP is off until the person turns it on, in the provider's settings at this page.
    pub enable_imap: Option<Option<&'static str>>,
    /// The one thing a person must know that the rest doesn't say (100 characters at most; a
    /// bridge provider's, shown on one line, 70). Plain text.
    pub note: Option<&'static str>,
    /// "#RRGGBB".
    pub brand_color: Option<&'static str>,
    pub trust: Trust,
}

/// What an MX suffix names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mx {
    /// This record (an index into `PROVIDERS`).
    Provider(u16),
    /// This record's servers, with no name: several claim the suffix and agree on them.
    Servers(u16),
    /// Several claim it and disagree: as if unknown.
    Unclear,
}

/// What an MX host names, by `by_mx`.
#[derive(Clone, Copy, Debug)]
pub enum MxPick {
    Provider(&'static Provider),
    /// Its servers only, under no name.
    Servers(&'static Provider),
}

// PROVIDERS (sorted by id), DOMAINS (sorted by domain, each with its index into PROVIDERS) and MX
// (sorted by suffix).
include!(concat!(env!("OUT_DIR"), "/providers.rs"));

/// The provider with this id.
pub fn by_id(id: &str) -> Option<&'static Provider> {
    PROVIDERS.binary_search_by(|p| p.id.cmp(id)).ok().and_then(|i| PROVIDERS.get(i))
}

/// The provider that gives out addresses at this domain (no lookup: its own domains only). Any
/// case, a trailing dot allowed; nothing is allocated.
pub fn by_domain(domain: &str) -> Option<&'static Provider> {
    let d = domain.trim().trim_end_matches('.');
    let i = DOMAINS.binary_search_by(|(k, _)| k.bytes().cmp(d.bytes().map(|b| b.to_ascii_lowercase()))).ok()?;
    DOMAINS.get(i).and_then(|(_, n)| PROVIDERS.get(usize::from(*n)))
}

/// A provider's own domain the address's domain is one edit away from ("outlok.com" for
/// "outlook.com", "gmial.com" for "gmail.com"): a typo, and the domain to offer instead. Only an
/// address with one "@" and a domain with a dot in it, five letters or more, that is no
/// provider's own; and only a provider's domain of seven letters or more, so short ones never
/// match by accident.
pub fn near_miss(address: &str) -> Option<&'static str> {
    let (_, domain) = address.split_once('@')?;
    if address.matches('@').count() != 1 || domain.len() < 5 || !domain.contains('.') {
        return None;
    }
    let domain = domain.to_ascii_lowercase();
    if by_domain(&domain).is_some() {
        return None;
    }
    PROVIDERS.iter().find_map(|p| p.domains.iter().copied().find(|&d| d.len() >= 7 && one_edit_away(&domain, d)))
}
/// Two domains one edit apart: a letter added, taken out or changed, or two side by side
/// swapped. A domain is ASCII, so a byte is a letter.
fn one_edit_away(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    match a.len().abs_diff(b.len()) {
        0 => {
            let mut off = (0..a.len()).filter(|&i| a[i] != b[i]);
            match (off.next(), off.next(), off.next()) {
                (Some(_), None, _) => true,
                (Some(i), Some(j), None) if j == i + 1 => a[i] == b[j] && a[j] == b[i],
                _ => false,
            }
        }
        1 => {
            let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
            let skip = (0..short.len()).find(|&i| short[i] != long[i]).unwrap_or(short.len());
            short[skip..] == long[skip + 1..]
        }
        _ => false,
    }
}

/// The provider of an address's own domain, as it's typed.
pub fn of_address(address: &str) -> Option<&'static Provider> {
    by_domain(address.trim().rsplit_once('@')?.1)
}

/// What an MX host names: its longest suffix in `MX` (the host itself first, then without its
/// first label, and so on).
pub fn by_mx(host: &str) -> Option<MxPick> {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let mut at = h.as_str();
    loop {
        if let Ok(i) = MX.binary_search_by(|(k, _)| (*k).cmp(at)) {
            return match MX.get(i)?.1 {
                Mx::Provider(n) => PROVIDERS.get(usize::from(n)).map(MxPick::Provider),
                Mx::Servers(n) => PROVIDERS.get(usize::from(n)).map(MxPick::Servers),
                Mx::Unclear => None,
            };
        }
        at = at.split_once('.')?.1;
    }
}
