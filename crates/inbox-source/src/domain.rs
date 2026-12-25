//! Registrable domains (the Public Suffix List: inbox-domain) and the domain that
//! authenticated a message.

pub use inbox_domain::{ascii_host, public_suffix, version as psl_version};

/// The registrable domain of a host name (ASCII, lowercase), by the Public Suffix List with
/// its private section; None for a public suffix, an address or a bare name.
pub fn registrable(host: &str) -> Option<String> {
    inbox_domain::registrable(host)
}

/// A header's value without its comments, or None for one that could be read two ways. What a sender
/// chooses is repeated in the lines a server writes (the technical sender's address, the name a machine
/// gives itself, a signature's identity), and in quotes it may hold anything, a bracket or a semicolon
/// too. So quotes are only for plain words, nothing is escaped, and every bracket has its other half.
fn plain(v: &str) -> Option<String> {
    let mut plain = String::with_capacity(v.len());
    let (mut depth, mut quoted, mut before) = (0usize, false, ' ');
    for (n, c) in v.chars().enumerate() {
        if n == 8192 || c == '\\' {
            return None;
        }
        if quoted {
            match c {
                '"' => quoted = false,
                _ if c.is_ascii_alphanumeric() || "+/=._-@:*".contains(c) => {}
                _ => return None,
            }
        } else {
            match c {
                // After a closing quote a word ends: "a"@b is an address, not a word in quotes.
                _ if before == '"' && !(c.is_whitespace() || c == ';' || c == ')') => return None,
                '"' if before == '=' || before == '(' || before.is_whitespace() => quoted = true,
                '"' => return None,
                '(' => depth += 1,
                ')' => depth = depth.checked_sub(1)?,
                _ => {}
            }
        }
        if depth == 0 && c != ')' {
            plain.push(if c.is_control() { ' ' } else { c });
        }
        before = c;
    }
    (depth == 0 && !quoted).then_some(plain)
}

/// Authentication-Results (RFC 8601) without its comments, split into the authserv-id and each
/// result's words.
fn parse(v: &str) -> Option<(String, Vec<Vec<String>>)> {
    let plain = plain(v)?;
    let mut parts = plain.split(';');
    let id = parts.next()?.split_whitespace().next()?.to_ascii_lowercase();
    let results = parts.take(32).map(|p| p.split_whitespace().map(|w| w.trim_matches('"').to_owned()).collect::<Vec<_>>()).filter(|w| !w.is_empty()).collect();
    Some((id, results))
}

/// The domain (registrable) that authenticated a message, from the topmost Authentication-Results
/// header, when `trusted` says the receiving server wrote it (anything below the top may be the
/// sender's own writing, so nothing below it is read). DMARC pass names it (header.from); else
/// a DKIM pass whose signing domain (header.d, or header.i's domain) shares the From address's
/// registrable domain; else an SPF pass whose smtp.mailfrom does (relaxed alignment, RFC 7489).
/// None: no such header, not the receiving server's, or nothing aligned passed. Nor where it says two
/// things of DMARC, or that it failed: one of a kind is all a server writes.
pub fn authenticated(results: &[&str], from: &str, trusted: impl Fn(&str) -> bool) -> Option<String> {
    let (id, results) = parse(results.first()?)?;
    if !trusted(&id) {
        return None;
    }
    let from_domain = registrable(from.rsplit_once('@')?.1.trim_end_matches('>'))?;
    let aligned = |d: &str| registrable(d.rsplit('@').next().unwrap_or(d)).filter(|r| *r == from_domain);
    let mut best: [Option<String>; 3] = [None, None, None];
    let mut dmarc = 0;
    for words in &results {
        let Some((method, result)) = words[0].split_once('=') else {
            // "none" alone, where nothing was checked. Anything else isn't a result.
            if results.len() == 1 && words[0].eq_ignore_ascii_case("none") { continue } else { return None }
        };
        if method.split('/').next().is_some_and(|m| m.eq_ignore_ascii_case("dmarc")) {
            dmarc += 1;
            if dmarc > 1 || ["fail", "reject", "quarantine"].iter().any(|r| result.eq_ignore_ascii_case(r)) {
                return None;
            }
        }
        if !result.eq_ignore_ascii_case("pass") {
            continue;
        }
        let prop = |names: &[&str]| words[1..].iter().find_map(|w| w.split_once('=').filter(|(k, _)| names.iter().any(|n| k.eq_ignore_ascii_case(n))).map(|(_, v)| v.to_owned()));
        let method = method.split('/').next().unwrap_or("").to_ascii_lowercase();
        let (slot, found) = match method.as_str() {
            "dmarc" => (0, prop(&["header.from"]).and_then(|d| aligned(&d))),
            "dkim" => (1, prop(&["header.d"]).or_else(|| prop(&["header.i"])).and_then(|d| aligned(&d))),
            "spf" => (2, prop(&["smtp.mailfrom"]).and_then(|d| aligned(&d))),
            _ => continue,
        };
        if best[slot].is_none() {
            best[slot] = found;
        }
    }
    best.into_iter().flatten().next()
}

/// How Google signs what it found of a message.
pub const GOOGLE: &str = "mx.google.com";

/// What Google found of a message it took in, from its headers as Gmail's own server gives them:
/// the copy it seals (ARC-Authentication-Results), which it writes above the Received line of the
/// handover. All that came with the message, whatever it says of itself, is below that line, so
/// nothing a sender writes is ever read. None where the lines above aren't all such as Google writes
/// there, once: mail brought over from another server has that server's first. (One copied in as it
/// came, by a program that adds no line at all, looks no different; every server adds one.)
pub fn google_results(fields: &[(String, String)]) -> Option<&str> {
    let mut sealed = None;
    let mut delivered = false;
    for (name, value) in fields {
        if name.eq_ignore_ascii_case("ARC-Authentication-Results") {
            sealed = sealed.or_else(|| value.split_once(';').filter(|(i, _)| i.trim().starts_with("i=")).map(|(_, results)| results));
        } else if name.eq_ignore_ascii_case("Received") {
            let value = plain(value)?;
            let words: Vec<&str> = value.split([' ', '\t', ';']).filter(|w| !w.is_empty()).collect();
            let mut by = words.windows(2).filter(|w| w[0].eq_ignore_ascii_case("by")).map(|w| w[1]);
            // By SMTP, from whoever sent it. What Gmail fetches from another mailbox itself (POP3) was
            // taken in elsewhere, and Google has checked nothing of its sender.
            let mut with = words.windows(2).filter(|w| w[0].eq_ignore_ascii_case("with")).map(|w| w[1]);
            let sent = with.next().is_some_and(|p| ["SMTP", "SMTPS", "ESMTP", "ESMTPS"].iter().any(|own| p.eq_ignore_ascii_case(own))) && with.next().is_none();
            match (by.next(), by.next()) {
                (Some(host), None) if host.eq_ignore_ascii_case(GOOGLE) => return sealed.filter(|_| sent),
                // On its way inside Google, from one of its machines to another.
                (Some(host), None) if sent && words[0].eq_ignore_ascii_case("by") && host.starts_with("2002:a05:") => {}
                _ => return None,
            }
        } else if name.eq_ignore_ascii_case("Delivered-To") {
            if std::mem::replace(&mut delivered, true) {
                return None;
            }
        } else if !["X-Google-Smtp-Source", "X-Received", "ARC-Seal", "ARC-Message-Signature", "Return-Path", "X-Forwarded-To", "X-Forwarded-For"].iter().any(|own| name.eq_ignore_ascii_case(own)) {
            return None;
        }
    }
    None
}

/// RFC 8058's condition for one-click unsubscribe (round 10): a DKIM signature that the receiving
/// server verified (`dkim=pass` in the topmost Authentication-Results, when `trusted` says that
/// server wrote it) and whose signed headers (`h=`) include both List-Unsubscribe and
/// List-Unsubscribe-Post. The signing domain, or None. When the result names the signature
/// (`header.b`), only that signature counts.
pub fn one_click_signed(signatures: &[&str], results: &[&str], trusted: impl Fn(&str) -> bool) -> Option<String> {
    let (id, results) = parse(results.first()?)?;
    if !trusted(&id) {
        return None;
    }
    let tags = |sig: &str| -> Vec<(String, String)> {
        sig.split(';').filter_map(|t| t.split_once('=')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.chars().filter(|c| !c.is_whitespace()).collect())).collect()
    };
    for words in &results {
        let Some((method, result)) = words[0].split_once('=') else { continue };
        if !method.eq_ignore_ascii_case("dkim") || !result.eq_ignore_ascii_case("pass") {
            continue;
        }
        let prop = |name: &str| words[1..].iter().find_map(|w| w.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.to_owned()));
        let Some(domain) = prop("header.d").or_else(|| prop("header.i").map(|i| i.rsplit('@').next().unwrap_or("").to_owned())).map(|d| d.trim_end_matches('.').to_ascii_lowercase()).filter(|d| !d.is_empty()) else { continue };
        let b = prop("header.b");
        for sig in signatures {
            let t = tags(sig);
            let get = |k: &str| t.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
            if get("d").map(|d| d.trim_end_matches('.').to_ascii_lowercase()) != Some(domain.clone()) {
                continue;
            }
            if let Some(b) = &b
                && !get("b").is_some_and(|v| v.starts_with(b.as_str()))
            {
                continue;
            }
            let signed: Vec<String> = get("h").unwrap_or("").split(':').map(|h| h.trim().to_ascii_lowercase()).collect();
            if signed.iter().any(|h| h == "list-unsubscribe") && signed.iter().any(|h| h == "list-unsubscribe-post") {
                return Some(domain);
            }
        }
    }
    None
}
