//! Registrable domains by the Public Suffix List (https://publicsuffix.org/list/): a snapshot
//! in this crate (data/public_suffix_list.dat, the list's VERSION and COMMIT lines kept at its
//! top and given by [version]), embedded at build time and parsed once on first use. Both the
//! ICANN and the private sections count (two tenants of a hosting suffix, github.io or
//! pages.dev, are two sites). Hosts are compared in their ASCII form (UTS 46 to punycode,
//! lowercase, one trailing dot dropped). One implementation for the engine (schema.org
//! targets, authenticated domains) and the HTML side's link check.
//!
//! To refresh the snapshot: fetch https://publicsuffix.org/list/public_suffix_list.dat into
//! data/ and check it with the list's own tests (tests/test_psl.txt in publicsuffix/list):
//! inboxctl psl-check FILE.
pub mod pictures;
pub mod caught;
pub mod statics;
use std::collections::HashMap;
use std::sync::OnceLock;

const LIST: &str = include_str!("../data/public_suffix_list.dat");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Icann,
    Private,
}
#[derive(Default)]
struct Rules {
    exact: HashMap<String, Section>,
    wild: HashMap<String, Section>,
    except: HashMap<String, Section>,
}

/// The snapshot's VERSION and COMMIT, as its header says.
pub fn version() -> (&'static str, &'static str) {
    let line = |k: &str| LIST.lines().take(40).find_map(|l| l.strip_prefix(k)).map_or("", str::trim);
    (line("// VERSION:"), line("// COMMIT:"))
}

fn rules() -> &'static Rules {
    static R: OnceLock<Rules> = OnceLock::new();
    R.get_or_init(|| {
        let mut r = Rules::default();
        let mut section = None;
        for line in LIST.lines() {
            let l = line.trim();
            if l.contains("===BEGIN ICANN DOMAINS===") {
                section = Some(Section::Icann);
            } else if l.contains("===BEGIN PRIVATE DOMAINS===") {
                section = Some(Section::Private);
            } else if l.contains("===END") {
                section = None;
            }
            let (Some(s), Some(rule)) = (section, l.split_whitespace().next()) else { continue };
            if rule.starts_with("//") {
                continue;
            }
            let (map, name) = if let Some(n) = rule.strip_prefix('!') {
                (&mut r.except, n)
            } else if let Some(n) = rule.strip_prefix("*.") {
                (&mut r.wild, n)
            } else {
                (&mut r.exact, rule)
            };
            if let Ok(a) = idna::domain_to_ascii(name)
                && !a.is_empty()
            {
                map.insert(a, s);
            }
        }
        r
    })
}

/// A host's ASCII form: UTS 46 (punycode), lowercase, one trailing dot dropped. None for an
/// empty name or label, a leading dot, an address literal or a name UTS 46 refuses.
pub fn ascii_host(host: &str) -> Option<String> {
    let h = host.strip_suffix('.').unwrap_or(host);
    if h.is_empty() || h.starts_with('.') || h.contains("..") || h.starts_with('[') {
        return None;
    }
    let a = idna::domain_to_ascii(h).ok()?;
    (!a.is_empty() && !a.split('.').any(str::is_empty)).then_some(a)
}

/// The public suffix of a host (ASCII) and the section of the rule that gave it (None: no rule,
/// the default "*": the last label). The list's own algorithm: the longest matching rule, an
/// exception rule winning (its suffix is the rule less its first label).
pub fn public_suffix(host: &str) -> Option<(String, Option<Section>)> {
    let host = ascii_host(host)?;
    let r = rules();
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    let (mut best, mut section) = (1, None);
    for i in 1..=n {
        let cand = labels[n - i..].join(".");
        if let Some(s) = r.except.get(&cand) {
            return Some((labels[n - i + 1..].join("."), Some(*s)));
        }
        if let Some(s) = r.exact.get(&cand) {
            (best, section) = (i, Some(*s));
        }
        if i >= 2
            && let Some(s) = r.wild.get(&labels[n - i + 1..].join("."))
        {
            (best, section) = (i, Some(*s));
        }
    }
    Some((labels[n - best..].join("."), section))
}

/// The registrable domain (the public suffix and one label more), ASCII. None for a public
/// suffix itself, a bare name, an IP address or a name that isn't one.
pub fn registrable(host: &str) -> Option<String> {
    let a = ascii_host(host)?;
    let labels: Vec<&str> = a.split('.').collect();
    if labels.last().is_some_and(|t| t.bytes().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let (suffix, _) = public_suffix(&a)?;
    let k = suffix.split('.').count();
    (labels.len() > k).then(|| labels[labels.len() - k - 1..].join("."))
}

/// A web address the app may offer or fetch for a message (round 9: one rule, shared by the
/// store's schema.org targets and the reader's guard, docs/html.md section 10). Parsed as a
/// browser parses it (WHATWG, the url crate), then: https only, no credentials, the standard
/// port, a host name (never an address in any of its forms, which the parser normalises), not a
/// local name, with a registrable domain under the public suffix list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebTarget {
    /// As the parser serialises it (punycode host).
    pub url: String,
    /// The host, ASCII (punycode), without a trailing dot.
    pub host: String,
    pub registrable: String,
}
const LOCAL: &[&str] = &[".localhost", ".local", ".internal", ".lan", ".home.arpa", ".intranet", ".corp"];
pub fn web_target(s: &str) -> Option<WebTarget> {
    let s = s.trim();
    let marks = |c: char| matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}');
    if s.len() > 2048 || s.chars().any(|c| c.is_control() || c.is_whitespace() || marks(c)) {
        return None;
    }
    let u = url::Url::parse(s).ok()?;
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() || u.port().is_some_and(|p| p != 443) {
        return None;
    }
    let host = match u.host()? {
        url::Host::Domain(d) => d.trim_end_matches('.').to_ascii_lowercase(),
        url::Host::Ipv4(_) | url::Host::Ipv6(_) => return None,
    };
    if host == "localhost" || !host.contains('.') || LOCAL.iter().any(|l| host.ends_with(l)) || host.split('.').all(|l| l.bytes().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let registrable = registrable(&host)?;
    Some(WebTarget { url: u.to_string(), host, registrable })
}

/// The one form two addresses are compared in: RFC 3986's syntax-based normalisation (section
/// 6.2.2: the scheme and host in lower case, a percent-escape's hex in upper case with the
/// escapes of unreserved characters decoded, the path's dot segments removed), the scheme's
/// default port gone, the fragment dropped and the host's trailing dots dropped. None for
/// anything but http(s) that parses.
///
/// Left distinct, as RFC 3986 leaves them: a path's letter case, an empty query as against none,
/// "+" as against "%20", a reserved character's escape as against the character itself ("%2F" is
/// not "/"), and a user name or password in the authority.
pub fn url_key(url: &str) -> Option<String> {
    let mut link = url::Url::parse(url).ok()?;
    if !matches!(link.scheme(), "http" | "https") {
        return None;
    }
    link.set_fragment(None);
    if let Some(host) = link.host_str().map(str::to_owned) {
        let bare = host.trim_end_matches('.');
        if bare.len() != host.len() && !bare.is_empty() {
            link.set_host(Some(bare)).ok()?;
        }
    }
    // The parser writes the path's dot segments out and percent-escapes the text as it reads it;
    // an escape naming an unreserved character is decoded here, which can make a dot segment
    // ("/a/%2E%2E/b" is "/b"), so the written form is parsed once more.
    let written = percent_normal(link.as_ref());
    let mut link = url::Url::parse(&written).ok()?;
    link.set_fragment(None);
    Some(percent_normal(link.as_ref()))
}

/// `url` with every percent-escape's hex in upper case and the escapes of unreserved characters
/// decoded (RFC 3986 sections 6.2.2.2 and 2.1).
fn percent_normal(url: &str) -> String {
    let b = url.as_bytes();
    let digit = |at: usize| b.get(at).copied().and_then(|c| (c as char).to_digit(16).map(|v| v as u8));
    let mut out = String::with_capacity(url.len());
    let mut at = 0;
    while at < b.len() {
        if b[at] == b'%' && let (Some(h), Some(l)) = (digit(at + 1), digit(at + 2)) {
            let c = h * 16 + l;
            if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') {
                out.push(c as char);
            } else {
                out.push('%');
                out.push(b[at + 1].to_ascii_uppercase() as char);
                out.push(b[at + 2].to_ascii_uppercase() as char);
            }
            at += 3;
        } else if let Some(c) = url[at..].chars().next() {
            out.push(c);
            at += c.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Where a message may make the app connect (round 10: one rule for the reader's pictures and the
/// engine's one-click unsubscribe; the HTML crate's `fetch_allowed`, moved here so both use it):
/// https only, on the standard port, with no user name or password, to a named public host or a
/// public address. A host written as an address on the person's own network, in any form a
/// resolver accepts (`127.1`, `0x7f000001`, `2130706433`), is refused here; a name is checked
/// again where it resolves (`refused_address` on every address it resolves to).
pub fn public_target(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url.trim()) else { return false };
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() || u.port().is_some_and(|p| p != 443) {
        return false;
    }
    // The parser gives an address host in its one normal form (127.1 and 0x7f000001 come back as
    // 127.0.0.1, IPv6 in brackets).
    match u.host() {
        Some(url::Host::Ipv4(v4)) => !refused_address(std::net::IpAddr::V4(v4)),
        Some(url::Host::Ipv6(v6)) => !refused_address(std::net::IpAddr::V6(v6)),
        Some(url::Host::Domain(h)) => {
            let d = h.trim_end_matches('.').to_ascii_lowercase();
            !(d == "localhost" || d.ends_with(".localhost") || d.ends_with(".local") || d.ends_with(".internal") || d.ends_with(".lan") || d.ends_with(".home.arpa") || !d.contains('.'))
        }
        None => false,
    }
}
/// Whether `ip` is one a message must never make the app reach: loopback, private, link-local,
/// shared (carrier NAT), unique-local, multicast, broadcast, unspecified and documentation-only
/// addresses, NAT64, and IPv4 written inside IPv6.
pub fn refused_address(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => refused_v4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return refused_v4(v4);
            }
            let s = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link-local
                || (s[0] & 0xffc0) == 0xfec0 // site-local (deprecated)
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                || (s[0] == 0x64 && s[1] == 0xff9b) // NAT64 to IPv4
                || s[..6].iter().all(|v| *v == 0) // IPv4-compatible
        }
    }
}
fn refused_v4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..128).contains(&b)) // shared address space
        || (a == 192 && b == 0) // IETF protocol assignments
        || (a == 198 && (18..20).contains(&b)) // benchmarking
        || a >= 240 // reserved
}
