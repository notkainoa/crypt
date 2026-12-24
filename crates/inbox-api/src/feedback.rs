//! Feedback to the Crypt team: the message Help › Send Feedback… and ⌘K open, and the text the
//! agents' `feedback_draft` returns; and the same facts as a GitHub issue's prefilled form (Help ›
//! Report an Issue on GitHub…, `issue_url`). What it says of the app and this computer, and the
//! redaction every log line goes through first: no addresses, names, subjects or tokens leave in
//! it. Pure text, the same native and in the browser; reading the log files is the caller's
//! (`inbox_server::feedback`).

use crate::{Account, SyncState, TroubleKind};

/// Where feedback goes.
pub const TO: &str = "crypt@nightmail.dev";
/// A new issue on Crypt's repository: open to everyone with a GitHub account.
pub const ISSUES: &str = "https://github.com/anomalyco/crypt/issues/new";
/// The new issue's title as it opens: the person writes the rest.
pub const ISSUE_TITLE: &str = "[beta] ";
/// The label asked for (GitHub keeps it only for people who may label issues).
pub const ISSUE_LABEL: &str = "beta";
/// The longest the issue's link may be: browsers and GitHub take more, but some systems' link
/// handlers cut at about 8,000 characters. The log's oldest lines go first to fit.
pub const URL_LIMIT: usize = 7_500;
/// How many warning and error lines the message carries at most, the newest.
pub const LOG_LINES: usize = 20;
/// The longest a log line may be once redacted.
const LINE_CHARS: usize = 200;

/// What the message says of the app and this computer.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// The app's whole version: "0.1.0 (1933) · 5973776".
    pub version: String,
    /// "macOS 26.1", "Windows 11 Pro 10.0.26100", "Ubuntu 24.04".
    pub system: String,
    /// "Apple M2 Max", "x86_64".
    pub chip: String,
    /// "Slate, dark".
    pub theme: String,
    /// Each account's kind and how its sync stands (`accounts`); never an address. None where
    /// they can't be known (a crash's report, written as the app closes).
    pub accounts: Option<Vec<(String, String)>>,
    /// The log's lines as written, oldest first: `log_summary` picks and redacts them.
    pub log: Vec<String>,
}

/// The message: to the team, its subject and its body, the person's words still to come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefill {
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// "Crypt feedback · 0.1.0 (1933)": the version and build, without the commit.
pub fn subject(version: &str) -> String {
    let short = version.split(" · ").next().unwrap_or(version).trim();
    if short.is_empty() { "Aplos Mail feedback".to_owned() } else { format!("Aplos Mail feedback · {short}") }
}

/// The whole message. The body is the facts, one to a line, the log's summary, then a blank line
/// and the line the person writes on (the caret goes at its end).
pub fn prefill(facts: &Facts) -> Prefill {
    let log = log_summary(facts.log.iter().map(String::as_str));
    let mut body = block(facts, &log, 0);
    body.push('\n');
    Prefill { to: TO.to_owned(), subject: subject(&facts.version), body }
}

/// The new issue's link: its title ("[beta] ", for the person to finish), the label, and a body
/// with the three questions, a line asking the person to check the facts for anything private,
/// and the facts (`block`) folded away in <details>. At most `URL_LIMIT` long: the
/// log's oldest lines are left out first, and the body says how many.
pub fn issue_url(facts: &Facts) -> String {
    let mut log = log_summary(facts.log.iter().map(String::as_str));
    let mut left_out = 0;
    loop {
        let url = format!("{ISSUES}?title={}&labels={}&body={}", encode(ISSUE_TITLE), encode(ISSUE_LABEL), encode(&issue_body(facts, &log, left_out)));
        if url.len() <= URL_LIMIT || log.is_empty() {
            return url;
        }
        log.remove(0);
        left_out += 1;
    }
}

/// The issue's text, as `issue_url` puts it in the link.
pub fn issue_body(facts: &Facts, log: &[String], left_out: usize) -> String {
    // The facts go in a code block: three backticks of their own would end it.
    let facts = block(facts, log, left_out).replace("```", "'''");
    format!(
        "### What happened\n\n\n### What you expected\n\n\n### Steps to reproduce\n1. \n2. \n\n\
         Before you submit, open **Aplos Mail diagnostics** below and check it for anything private. Aplos Mail hides addresses, names, subjects and tokens, but read it once.\n\n\
         <details>\n<summary>Aplos Mail diagnostics</summary>\n\n```text\n{facts}```\n\n</details>\n"
    )
}

/// The facts, one to a line, then the log's lines (already picked and redacted), each ending in
/// a line break. `left_out`: older lines dropped to fit a link, said after them.
fn block(facts: &Facts, log: &[String], left_out: usize) -> String {
    let mut body = String::new();
    body.push_str(&format!("Aplos Mail {}\n", facts.version));
    let machine = [facts.system.as_str(), facts.chip.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    if !machine.is_empty() {
        body.push_str(&format!("{machine}\n"));
    }
    if !facts.theme.is_empty() {
        body.push_str(&format!("Theme: {}\n", facts.theme));
    }
    if let Some(accounts) = &facts.accounts {
        let (accounts, sync) = account_lines(accounts);
        body.push_str(&format!("Accounts: {accounts}\n"));
        if let Some(sync) = sync {
            body.push_str(&format!("Sync: {sync}\n"));
        }
    }
    if log.is_empty() && left_out == 0 {
        body.push_str("Recent warnings and errors: none\n");
    } else {
        body.push_str("Recent warnings and errors (addresses, names, subjects and tokens hidden):\n");
        for line in log {
            body.push_str(&format!("  {line}\n"));
        }
        if left_out > 0 {
            body.push_str(&format!("  ({left_out} older {} left out to fit the link)\n", if left_out == 1 { "line" } else { "lines" }));
        }
    }
    body
}

/// A URL query's value: everything but letters, digits and -._~ as %XX of its UTF-8 bytes.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Each account as (kind, sync), in the directory's order; removed ones left out.
pub fn accounts(list: &[Account]) -> Vec<(String, String)> {
    list.iter().filter(|a| a.sync != SyncState::Removed).map(|a| (kind_word(&a.info.kind), sync_word(a).to_owned())).collect()
}

/// "Gmail", "Microsoft", "IMAP": never the server, which can name a workplace.
fn kind_word(kind: &str) -> String {
    match kind {
        "gmail" => "Gmail".to_owned(),
        "microsoft" => "Microsoft".to_owned(),
        "imap" => "IMAP".to_owned(),
        "synthetic" => "Demo".to_owned(),
        other if other.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') && !other.is_empty() => other.to_owned(),
        _ => "Other".to_owned(),
    }
}

/// How one account's sync stands, in a few words.
fn sync_word(a: &Account) -> &'static str {
    if let Some(trouble) = &a.trouble {
        if trouble.reason == Some("serverUnreachable") {
            return "can't reach the server";
        }
        return match trouble.kind {
            TroubleKind::Offline => "offline",
            TroubleKind::SignIn => "needs sign-in",
            TroubleKind::Certificate => "certificate not trusted",
            TroubleKind::ServerRefusing => "server refusing",
            TroubleKind::RateLimited => "rate limited",
            TroubleKind::Unavailable => "server unavailable",
            TroubleKind::Storage => "can't save mail",
            TroubleKind::Other => "not syncing",
        };
    }
    match a.sync {
        SyncState::SignInNeeded => "needs sign-in",
        SyncState::Syncing { .. } => "syncing",
        SyncState::Retry { .. } => "retrying",
        SyncState::Idle | SyncState::Removed => "up to date",
    }
}

/// "3 (Gmail 2, IMAP 1)" and "Gmail 2 up to date · IMAP 1 offline": counts by kind, then by sync
/// within each kind, kinds in the order they first appear.
fn account_lines(accounts: &[(String, String)]) -> (String, Option<String>) {
    if accounts.is_empty() {
        return ("none".to_owned(), None);
    }
    let mut kinds: Vec<(&str, Vec<(&str, usize)>)> = Vec::new();
    for (kind, sync) in accounts {
        let at = match kinds.iter().position(|(k, _)| k == kind) {
            Some(at) => at,
            None => {
                kinds.push((kind, Vec::new()));
                kinds.len() - 1
            }
        };
        let states = &mut kinds[at].1;
        match states.iter_mut().find(|(s, _)| s == sync) {
            Some((_, n)) => *n += 1,
            None => states.push((sync, 1)),
        }
    }
    let count = |states: &[(&str, usize)]| states.iter().map(|(_, n)| n).sum::<usize>();
    let by_kind = kinds.iter().map(|(k, states)| format!("{k} {}", count(states))).collect::<Vec<_>>().join(", ");
    let sync = kinds
        .iter()
        .map(|(k, states)| format!("{k} {}", states.iter().map(|(s, n)| format!("{n} {s}")).collect::<Vec<_>>().join(", ")))
        .collect::<Vec<_>>()
        .join(" · ");
    (format!("{} ({by_kind})", accounts.len()), Some(sync))
}

/// The newest warning and error lines, redacted, at most `LOG_LINES`, oldest first. A line
/// repeated back to back is kept once, with how many times it came.
pub fn log_summary<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for line in lines {
        let line = line.trim();
        if line.is_empty() || !warning(line) {
            continue;
        }
        // The service's own lines say "inbox:", the engine's notes "inbox-engine:".
        let line = match line.strip_prefix("inbox-engine: ") {
            Some(rest) => format!("engine: {}", redact(rest)),
            None => redact(line.strip_prefix("inbox: ").unwrap_or(line)),
        };
        match out.last_mut() {
            Some((last, n)) if *last == line => *n += 1,
            _ => out.push((line, 1)),
        }
    }
    let skip = out.len().saturating_sub(LOG_LINES);
    out.into_iter().skip(skip).map(|(line, n)| if n > 1 { format!("{line} (×{n})") } else { line }).collect()
}

/// Whether a log line tells of something going wrong: a warning or an error, a panic, a refusal.
pub fn warning(line: &str) -> bool {
    const WORDS: [&str; 27] = [
        "error", "fail", "couldn't", "could not", "can't", "cannot", "refus", "panic", "caught on thread", "hung", "denied", "invalid", "differs",
        "timed out", "timeout", "unreadable", "damage", "not written", "warn", "lost", "broken", "missing", "unexpected", "unavailable", "rejected",
        "aborted", "too large",
    ];
    let lower = line.to_lowercase();
    WORDS.iter().any(|w| lower.contains(w))
}

/// One log line with what could say who the person is or what their mail says taken out:
/// addresses, the names beside them, quoted text (subjects, file names, snippets), the values of
/// fields such as subject, from, to, name, password and token, URL queries, bearer tokens, long
/// opaque strings (keys, tokens, ids) and the account name in home folder paths.
pub fn redact(line: &str) -> String {
    let mut s = home_paths(line);
    s = url_queries(&s);
    s = bearer(&s);
    s = keyed(&s);
    s = quoted(&s);
    s = addresses(&s);
    s = names(&s);
    s = opaque(&s);
    if s.chars().count() > LINE_CHARS {
        s = s.chars().take(LINE_CHARS - 1).collect::<String>() + "…";
    }
    s
}

/// "/Users/ana/…", "/home/ana/…", "C:\Users\ana\…": the account's name hidden.
fn home_paths(s: &str) -> String {
    let mut out = s.to_owned();
    for (root, sep) in [("/Users/", '/'), ("/home/", '/'), ("\\Users\\", '\\')] {
        let mut at = 0;
        while let Some(found) = out[at..].find(root) {
            let start = at + found + root.len();
            let end = out[start..].find([sep, ' ', '"', '\'', ')', ',', ';']).map_or(out.len(), |e| start + e);
            if end > start && &out[start..end] != "[user]" {
                out.replace_range(start..end, "[user]");
            }
            at = start + "[user]".len().min(out.len() - start);
        }
    }
    out
}

/// A URL's query (it can carry codes, tokens and addresses): "?[hidden]".
fn url_queries(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find("://") {
        let end = rest[at..].find(char::is_whitespace).map_or(rest.len(), |e| at + e);
        let url = &rest[..end];
        match url[at..].find(['?', '#']) {
            Some(q) => {
                out.push_str(&url[..at + q]);
                out.push_str("?[hidden]");
            }
            None => out.push_str(url),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// "Bearer …" and "Basic …": the credential after it.
fn bearer(s: &str) -> String {
    let mut out = s.to_owned();
    for word in ["Bearer ", "bearer ", "Basic "] {
        let mut at = 0;
        while let Some(found) = out[at..].find(word) {
            let start = at + found + word.len();
            let end = out[start..].find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | ')')).map_or(out.len(), |e| start + e);
            if end > start {
                out.replace_range(start..end, "[token]");
            }
            at = start + "[token]".len().min(out.len() - start);
        }
    }
    out
}

/// The fields whose values are the person's or a secret, written "key: value" or "key=value".
const KEYS: [&str; 26] = [
    "subject", "from", "to", "cc", "bcc", "reply-to", "sender", "recipient", "recipients", "name", "display_name", "display name", "address", "email",
    "user", "username", "login", "password", "passwd", "token", "access_token", "refresh_token", "secret", "code", "cookie", "authorization",
];

/// A field's value hidden: from after "key:" or "key=" to the next , ; & ) } or the line's end. A
/// short number stays ("code: 404", "to: 3").
fn keyed(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let bytes = s.as_bytes();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for key in KEYS {
        let mut from = 0;
        while let Some(found) = lower[from..].find(key) {
            let start = from + found;
            from = start + key.len();
            // A whole word: not inside "photo" or "autosubject".
            let before_ok = start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] == b'-');
            let mut v = start + key.len();
            if v < bytes.len() && bytes[v] == b'"' {
                v += 1;
            }
            if !before_ok || v >= bytes.len() || !matches!(bytes[v], b':' | b'=') {
                continue;
            }
            v += 1;
            while v < bytes.len() && bytes[v] == b' ' {
                v += 1;
            }
            let end = s[v..].find([',', ';', '&', ')', '}']).map_or(s.len(), |e| v + e);
            let value = s[v..end].trim();
            if !value.is_empty() && !(value.len() <= 3 && value.bytes().all(|b| b.is_ascii_digit())) {
                spans.push((v, end));
            }
        }
    }
    replace_spans(s, spans, "[hidden]")
}

/// Text in quotes, "…", “…”, «…» or '…' (an apostrophe in a word isn't one), as "[text]".
fn quoted(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let close = match c {
            '"' => Some('"'),
            '“' => Some('”'),
            '«' => Some('»'),
            '‘' => Some('’'),
            '\'' if i == 0 || !chars[i - 1].is_alphanumeric() => Some('\''),
            _ => None,
        };
        if let Some(close) = close
            && let Some(len) = chars[i + 1..].iter().position(|&x| x == close)
            && (close != '\'' || chars.get(i + 1 + len + 1).is_none_or(|n| !n.is_alphanumeric()))
        {
            let inner: String = chars[i + 1..i + 1 + len].iter().collect();
            out.push(c);
            out.push_str(if inner.is_empty() || matches!(inner.as_str(), "[hidden]" | "[address]" | "[token]") { &inner } else { "[text]" });
            out.push(close);
            i += len + 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// "ana@example.com", and "ana%40example.com" as a URL writes it: "[address]".
fn addresses(s: &str) -> String {
    let local = |c: char| c.is_ascii_alphanumeric() || "._%+-".contains(c);
    let domain = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    let mut out = s.replace("%40", "@");
    let mut at = 0;
    while let Some(found) = out[at..].find('@') {
        let sign = at + found;
        let start = out[..sign].char_indices().rev().take_while(|&(_, c)| local(c)).last().map_or(sign, |(i, _)| i);
        let end = out[sign + 1..].char_indices().take_while(|&(_, c)| domain(c)).last().map_or(sign + 1, |(i, c)| sign + 1 + i + c.len_utf8());
        let host = out[sign + 1..end].trim_end_matches('.');
        let end = sign + 1 + host.len();
        let tld = host.rsplit('.').next().unwrap_or("");
        if start < sign && host.contains('.') && tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()) {
            out.replace_range(start..end, "[address]");
            at = start + "[address]".len();
        } else {
            at = sign + 1;
        }
    }
    out
}

/// The name before an address in "Ana Lima <[address]>": "[name]".
fn names(s: &str) -> String {
    let mut out = s.to_owned();
    let mut at = 0;
    while let Some(found) = out[at..].find("<[address]>") {
        let open = at + found;
        let before = &out[..open];
        let trimmed = before.trim_end();
        let start = trimmed.rfind([':', ',', ';', '(', '[', '=', '\t']).map_or(0, |i| i + 1);
        let words = trimmed[start..].trim_start();
        if !words.is_empty() && words != "[name]" && words != "[hidden]" {
            let from = trimmed.len() - words.len();
            out.replace_range(from..trimmed.len(), "[name]");
            at = from + "[name]".len();
        } else {
            at = open + "<[address]>".len();
        }
    }
    out
}

/// Long opaque runs (24 or more letters, digits and _-+/=~, with both a letter and a digit):
/// keys, tokens, message ids. Words, file paths and versions stay.
fn opaque(s: &str) -> String {
    let part = |c: char| c.is_ascii_alphanumeric() || "_-+/=~".contains(c);
    let mut spans = Vec::new();
    let mut start = None;
    for (i, c) in s.char_indices().chain(std::iter::once((s.len(), ' '))) {
        match (part(c), start) {
            (true, None) => start = Some(i),
            (false, Some(st)) => {
                let run = &s[st..i];
                if run.len() >= 24 && run.chars().any(|c| c.is_ascii_digit()) && run.chars().any(|c| c.is_ascii_alphabetic()) {
                    spans.push((st, i));
                }
                start = None;
            }
            _ => {}
        }
    }
    replace_spans(s, spans, "[token]")
}

/// Replaces byte ranges (overlaps merged) with one word.
fn replace_spans(s: &str, mut spans: Vec<(usize, usize)>, with: &str) -> String {
    if spans.is_empty() {
        return s.to_owned();
    }
    spans.sort_unstable();
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    for (start, end) in spans {
        if end <= at {
            continue;
        }
        let start = start.max(at);
        out.push_str(&s[at..start]);
        out.push_str(with);
        at = end;
    }
    out.push_str(&s[at..]);
    out
}
