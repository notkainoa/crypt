//! Public GitHub issue and feedback links for Aplos Mail: Help › Report an Issue on Public
//! GitHub…, Help › Send Feedback on Public GitHub…, ⌘K, Settings, the crash dialog, and the
//! agents' `issue_url` / `feedback_draft`.
//!
//! Because GitHub issues are public, only the app version, operating system / chip, and
//! sanitized crash locations with fixed words are prefilled — never email addresses, names,
//! subjects, folders, server names, user-home paths, or arbitrary log lines that could quote
//! mail. Nothing is sent automatically: the browser only opens a prefilled form for the person
//! to review, edit, or delete before submitting.

use crate::{Account, SyncState, TroubleKind};

/// Private placeholder if a direct feedback address is ever configured later. Unused: feedback
/// opens the public GitHub Issues page instead of drafting an email.
pub const TO: &str = "";
/// New issue form on the user's own repository (`notkainoa/crypt`). Public to anyone on GitHub.
pub const ISSUES: &str = "https://github.com/notkainoa/crypt/issues/new";
/// Default title prefix for a bug report (empty so the person writes their own title).
pub const ISSUE_TITLE: &str = "";
/// Default title prefix for feedback.
pub const FEEDBACK_TITLE: &str = "Feedback: ";
/// Optional label (unused on personal fork).
pub const ISSUE_LABEL: &str = "";
/// Maximum URL length: browsers and OS URL handlers truncate around 8,000 characters. Older
/// crash lines are dropped first; if still too long, diagnostics are omitted with a notice.
pub const URL_LIMIT: usize = 7_500;
/// Maximum number of sanitized crash entries kept, newest first.
pub const LOG_LINES: usize = 20;
/// Maximum characters for a single sanitized line.
const LINE_CHARS: usize = 200;

const PUBLIC_NOTICE: &str =
    "> **Public GitHub issue:** Anything you submit here is visible to everyone. Review the details below and delete anything you don't want public before submitting.";

const TOO_LONG_NOTICE: &str =
    "Details were too long for the link and were left out.";

/// What a report carries about the app and this computer.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// The app's whole version: "0.1.0 (1933) · 5973776".
    pub version: String,
    /// "macOS 26.1", "Windows 11 Pro 10.0.26100", "Ubuntu 24.04".
    pub system: String,
    /// "Apple M2 Max (aarch64)", "x86_64".
    pub chip: String,
    /// Kept on the struct for compatibility; omitted from public GitHub issues.
    pub theme: String,
    /// Kept on the struct for compatibility; omitted from public GitHub issues.
    pub accounts: Option<Vec<(String, String)>>,
    /// Raw crash lines (oldest first). Only structured crash locations with fixed words survive
    /// `crash_summary`; arbitrary log lines are dropped so mail content can never leak.
    pub log: Vec<String>,
}

/// Legacy prefill shape retained for API compatibility; `to` is always empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefill {
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// "Aplos Mail feedback · 0.1.0 (1933)": the version and build, without the commit.
pub fn subject(version: &str) -> String {
    let short = version.split(" · ").next().unwrap_or(version).trim();
    if short.is_empty() { "Aplos Mail feedback".to_owned() } else { format!("Aplos Mail feedback · {short}") }
}

/// Prefilled public feedback text (no recipient address; Send Feedback opens GitHub instead of
/// composing an email).
pub fn prefill(facts: &Facts) -> Prefill {
    let crashes = crash_summary(facts.log.iter().map(String::as_str));
    Prefill { to: String::new(), subject: subject(&facts.version), body: feedback_body(facts, &crashes, 0) }
}

/// Prefilled public GitHub issue link for reporting a bug or crash on `notkainoa/crypt`.
pub fn issue_url(facts: &Facts) -> String {
    build_github_url(ISSUE_TITLE, facts, issue_body, issue_body_without_details)
}

/// Prefilled public GitHub issue link for Send Feedback on `notkainoa/crypt`.
pub fn feedback_url(facts: &Facts) -> String {
    build_github_url(FEEDBACK_TITLE, facts, feedback_body, feedback_body_without_details)
}

fn build_github_url(
    title: &str,
    facts: &Facts,
    with_details: fn(&Facts, &[String], usize) -> String,
    without_details: fn() -> String,
) -> String {
    build_github_url_with_limit(title, facts, with_details, without_details, URL_LIMIT)
}

fn build_github_url_with_limit(
    title: &str,
    facts: &Facts,
    with_details: fn(&Facts, &[String], usize) -> String,
    without_details: fn() -> String,
    limit: usize,
) -> String {
    let mut crashes = crash_summary(facts.log.iter().map(String::as_str));
    let mut left_out = 0;
    loop {
        let body = with_details(facts, &crashes, left_out);
        let url = format_github_url(title, &body);
        if url.len() <= limit {
            return url;
        }
        if crashes.is_empty() {
            let short_url = format_github_url(title, &without_details());
            return if short_url.len() <= limit { short_url } else { ISSUES.to_owned() };
        }
        crashes.remove(0);
        left_out += 1;
    }
}

fn format_github_url(title: &str, body: &str) -> String {
    let mut query = Vec::new();
    if !title.is_empty() {
        query.push(format!("title={}", encode(title)));
    }
    if !ISSUE_LABEL.is_empty() {
        query.push(format!("labels={}", encode(ISSUE_LABEL)));
    }
    if !body.is_empty() {
        query.push(format!("body={}", encode(body)));
    }
    if query.is_empty() { ISSUES.to_owned() } else { format!("{ISSUES}?{}", query.join("&")) }
}

/// The public bug-report issue body placed into `issue_url`.
pub fn issue_body(facts: &Facts, crashes: &[String], left_out: usize) -> String {
    let details = block(facts, crashes, left_out).replace("```", "'''");
    format!(
        "{PUBLIC_NOTICE}\n\n\
         ### What happened\n\n\n\
         ### What you expected\n\n\n\
         ### Steps to reproduce\n1. \n2. \n\n\
         <details>\n<summary>Aplos Mail details (version, system, crash place only)</summary>\n\n```text\n{details}```\n\n</details>\n"
    )
}

fn issue_body_without_details() -> String {
    format!(
        "{PUBLIC_NOTICE}\n\n\
         ### What happened\n\n\n\
         ### What you expected\n\n\n\
         ### Steps to reproduce\n1. \n2. \n\n\
         _{TOO_LONG_NOTICE}_\n"
    )
}

/// The public feedback issue body placed into `feedback_url`.
pub fn feedback_body(facts: &Facts, crashes: &[String], left_out: usize) -> String {
    let details = block(facts, crashes, left_out).replace("```", "'''");
    format!(
        "{PUBLIC_NOTICE}\n\n\
         ### Your feedback\n\n\n\
         <details>\n<summary>Aplos Mail details (version, system, crash place only)</summary>\n\n```text\n{details}```\n\n</details>\n"
    )
}

fn feedback_body_without_details() -> String {
    format!(
        "{PUBLIC_NOTICE}\n\n\
         ### Your feedback\n\n\n\
         _{TOO_LONG_NOTICE}_\n"
    )
}

/// Only the app version, OS/chip, and sanitized crash places with fixed words.
/// Never includes accounts, server names, folders, addresses, names, subjects, or mail logs.
fn block(facts: &Facts, crashes: &[String], left_out: usize) -> String {
    let mut body = String::new();
    let version = sanitize_header_field(&facts.version);
    if !version.is_empty() {
        body.push_str(&format!("Aplos Mail {version}\n"));
    } else {
        body.push_str("Aplos Mail\n");
    }
    let system = sanitize_header_field(&facts.system);
    let chip = sanitize_header_field(&facts.chip);
    let machine = [system.as_str(), chip.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    if !machine.is_empty() {
        body.push_str(&format!("{machine}\n"));
    }
    if crashes.is_empty() && left_out == 0 {
        body.push_str("Recent crashes: none\n");
    } else {
        body.push_str("Recent crashes (place and fixed words only):\n");
        for line in crashes {
            body.push_str(&format!("  {line}\n"));
        }
        if left_out > 0 {
            body.push_str(&format!(
                "  ({left_out} older {} left out to fit the link)\n",
                if left_out == 1 { "crash line" } else { "crash lines" }
            ));
        }
    }
    body
}

fn sanitize_header_field(raw: &str) -> String {
    let clean = redact(raw).replace(['\r', '\n'], " ");
    clean.trim().to_owned()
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

/// Filters and sanitizes crash lines only: keeps fixed words ("panicked" / "caught a panic"),
/// a safe thread identifier, and a relative source place (`file.rs:line`). Drops any non-crash
/// log line so lines that could quote an email, folder, server, or person's name never enter a
/// public issue.
pub fn crash_summary<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for line in lines {
        let Some(clean) = sanitize_crash_line(line) else {
            continue;
        };
        match out.last_mut() {
            Some((last, n)) if *last == clean => *n += 1,
            _ => out.push((clean, 1)),
        }
    }
    let skip = out.len().saturating_sub(LOG_LINES);
    out.into_iter().skip(skip).map(|(line, n)| if n > 1 { format!("{line} (×{n})") } else { line }).collect()
}

/// Backwards-compatible alias that now keeps only sanitized crash places and fixed words.
pub fn log_summary<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    crash_summary(lines)
}

/// Turns one crash-report header line into fixed words + safe thread name + relative source
/// location (`apps/desktop/src/app.rs:42`). Returns `None` for non-crash log lines, and always
/// drops any dynamic panic message payload after the source location.
pub fn sanitize_crash_line(raw: &str) -> Option<String> {
    let line = raw.trim();
    if line.is_empty() {
        return None;
    }
    let on = line.find("on thread ")?;
    let before = &line[..on];
    let lower_before = before.to_ascii_lowercase();
    if !lower_before.contains("panic") && !lower_before.contains("caught") && !lower_before.contains("crash report") {
        return None;
    }
    let fixed = if lower_before.contains("caught") { "caught a panic" } else { "panicked" };

    // Optional timestamp from `crash report YYYY-MM-DD HH:MM: ...` (digits, '-', ':', ' ' only).
    let stamp = before
        .strip_prefix("crash report ")
        .and_then(|rest| rest.split(':').take(2).collect::<Vec<_>>().join(":").into())
        .map(|s: String| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.len() <= 20 && s.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | ' ')));

    let rest = &line[on + "on thread ".len()..];
    let (raw_thread, raw_place) = match rest.find(" at ") {
        Some(at) => (&rest[..at], Some(&rest[at + 4..])),
        None => (rest, None),
    };
    let thread = sanitize_thread_name(raw_thread);
    let place = raw_place.and_then(sanitize_source_place);

    let mut out = String::new();
    if let Some(st) = stamp {
        out.push_str(&format!("crash report {st}: "));
    }
    out.push_str(&format!("{fixed} on thread {thread}"));
    if let Some(p) = place {
        out.push_str(&format!(" at {p}"));
    }
    if out.chars().count() > LINE_CHARS {
        out = out.chars().take(LINE_CHARS - 1).collect::<String>() + "…";
    }
    Some(out)
}

const ALLOWED_THREADS: &[&str] = &[
    "main",
    "unnamed",
    "crypt-sign-in",
    "inbox-agents",
    "open-in-browser",
    "inbox-file",
    "inbox-control",
    "inbox-native-control",
    "html-prepare-ui",
    "html-prepare-bg",
    "html-trim",
    "html-images-pool",
    "html-images-bridge",
    "faces",
    "inbox-pictures",
    "inbox-stop",
    "inbox-away",
    "inbox-instance",
    "inbox-stamp",
    "inbox-login-item",
    "inbox-mail-links",
    "inbox-update",
    "inbox-remote",
    "inbox-servers",
    "inbox-reach",
    "inbox-enrol",
    "settings-writer",
    "themes",
    "inbox-link",
    "inbox-queries-ui",
    "inbox-queries-bg",
    "inbox-ppd-probe",
    "inbox-linux-sleep",
    "inbox-linux-wake",
    "inbox-linux-net",
    "inbox-win-wake",
    "inbox-keeper-clock",
    "tokio-runtime-worker",
];

fn sanitize_thread_name(raw: &str) -> String {
    let first = raw.trim().trim_end_matches([':', ',', ';']);
    if ALLOWED_THREADS.contains(&first) {
        return first.to_owned();
    }
    if let Some(n) = first.strip_prefix("inbox-html-")
        && !n.is_empty()
        && n.bytes().all(|b| b.is_ascii_digit())
    {
        return first.to_owned();
    }
    "unnamed".to_owned()
}

/// Exact workspace crate prefixes permitted in public GitHub crash locations.
/// Matching the rightmost occurrence of `<crate>/src/` or `<crate>/tests/` ensures parent user
/// directories (even ones named `apps` or `crates`) can never leak into a public URL.
const WORKSPACE_CRATES: &[&str] = &[
    "apps/desktop/",
    "apps/inboxctl/",
    "apps/web/",
    "crates/inbox-api/",
    "crates/inbox-client/",
    "crates/inbox-core/",
    "crates/inbox-domain/",
    "crates/inbox-engine/",
    "crates/inbox-html/",
    "crates/inbox-html-rune/",
    "crates/inbox-mac/",
    "crates/inbox-mail/",
    "crates/inbox-mesh/",
    "crates/inbox-platform/",
    "crates/inbox-server/",
    "crates/inbox-source/",
    "crates/inbox-store/",
    "crates/source-gmail/",
    "crates/source-imap/",
    "crates/source-synthetic/",
];

/// Strictly allow-lists only our own workspace source locations (`<crate>/src/...` or
/// `<crate>/tests/...`) ending in `.rs:<line>` (optional `:<col>`), taking the **rightmost**
/// match so parent user folders (including ones named `apps` or `crates`, or with spaces) can
/// never leak into a public URL. Everything else is left out.
fn sanitize_source_place(raw: &str) -> Option<String> {
    // Panic payloads follow ", " or ": " or newline; keep spaces before the workspace crate
    // intact so a user folder with spaces (`C:\Users\j.smith work\aplos\apps\...`) still resolves
    // strictly to `apps/desktop/src/...` without leaking the prefix.
    let head_end = raw
        .find(", ")
        .into_iter()
        .chain(raw.find(": "))
        .chain(raw.find(['\r', '\n']))
        .min()
        .unwrap_or(raw.len());
    let norm = raw[..head_end].trim().replace('\\', "/");

    let mut best: Option<usize> = None;
    for crate_prefix in WORKSPACE_CRATES {
        for sub in ["src/", "tests/"] {
            let needle = format!("{crate_prefix}{sub}");
            let candidate = norm
                .rfind(&format!("/{needle}"))
                .map(|idx| idx + 1)
                .or_else(|| norm.starts_with(&needle).then_some(0));
            if let Some(idx) = candidate {
                best = Some(best.map_or(idx, |prev| prev.max(idx)));
            }
        }
    }
    let start = best?;

    let rel = norm[start..].split_whitespace().next().unwrap_or("").trim_end_matches(':');
    let (path_part, line_suffix) = split_file_line(rel);
    let line_suffix = line_suffix?;
    if !path_part.ends_with(".rs") || !is_safe_source_path(path_part) {
        return None;
    }
    Some(format!("{path_part}{line_suffix}"))
}

fn split_file_line(s: &str) -> (&str, Option<&str>) {
    // Handle `file.rs:123` or `file.rs:123:45`.
    let bytes = s.as_bytes();
    let mut end = bytes.len();
    let mut suffix_start = None;
    for _ in 0..2 {
        if let Some(colon) = s[..end].rfind(':') {
            let tail = &s[colon + 1..end];
            if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
                suffix_start = Some(colon);
                end = colon;
                continue;
            }
        }
        break;
    }
    match suffix_start {
        Some(idx) => (&s[..idx], Some(&s[idx..])),
        None => (s, None),
    }
}

fn is_safe_source_path(p: &str) -> bool {
    WORKSPACE_CRATES.iter().any(|c| {
        p.strip_prefix(c)
            .is_some_and(|rest| rest.starts_with("src/") || rest.starts_with("tests/"))
    }) && !p.contains("..")
        && !p.contains("//")
        && !p.contains('@')
        && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'))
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

/// Redacts addresses, names beside them, quoted text, keyed fields, URL queries, bearer tokens,
/// long opaque tokens, and user-home directory names from a string.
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

/// "/Users/ana/…", "/home/ana/…", "C:\Users\ana\…", "C:/Users/ana/…": the account's name hidden.
fn home_paths(s: &str) -> String {
    let mut out = s.to_owned();
    for (root, sep) in [("/Users/", '/'), ("/home/", '/'), ("\\Users\\", '\\'), ("/users/", '/')] {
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

/// A field's value hidden: from after "key:" or "key=" to the next , ; & ) } or the line's end.
fn keyed(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let bytes = s.as_bytes();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for key in KEYS {
        let mut from = 0;
        while let Some(found) = lower[from..].find(key) {
            let start = from + found;
            from = start + key.len();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(encoded: &str) -> String {
        let mut bytes = Vec::with_capacity(encoded.len());
        let b = encoded.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                if let Ok(v) = u8::from_str_radix(&encoded[i + 1..i + 3], 16) {
                    bytes.push(v);
                    i += 3;
                    continue;
                }
            }
            bytes.push(b[i]);
            i += 1;
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    #[test]
    fn issue_and_feedback_urls_point_only_to_notkainoa_crypt_and_warn_public() {
        assert_eq!(ISSUES, "https://github.com/notkainoa/crypt/issues/new");
        assert!(TO.is_empty());
        assert!(!ISSUES.contains("anomalyco"));
        assert!(!TO.contains("nightmail"));

        let facts = Facts {
            version: "0.1.0 (343) · eb9ef36".into(),
            system: "macOS 26.1".into(),
            chip: "Apple M2 Max (aarch64)".into(),
            theme: "Slate, dark".into(),
            accounts: Some(vec![("Gmail".into(), "up to date".into())]),
            log: vec![],
        };

        for url in [issue_url(&facts), feedback_url(&facts)] {
            assert!(url.starts_with("https://github.com/notkainoa/crypt/issues/new?"), "{url}");
            assert!(!url.contains("anomalyco"));
            assert!(!url.contains("nightmail"));
            let decoded = decode(&url);
            assert!(decoded.contains("Public GitHub issue"), "missing public warning: {decoded}");
            assert!(decoded.contains("Aplos Mail 0.1.0 (343) · eb9ef36"));
            assert!(decoded.contains("macOS 26.1 · Apple M2 Max (aarch64)"));
            // Accounts and theme are not included in public issue details.
            assert!(!decoded.contains("Gmail"));
            assert!(!decoded.contains("Slate"));
        }

        let p = prefill(&facts);
        assert!(p.to.is_empty());
        assert!(!p.body.contains("nightmail"));
        assert!(p.body.contains("Public GitHub issue"));
    }

    #[test]
    fn crash_sanitization_strips_names_addresses_paths_folders_servers_and_mail_logs() {
        let facts = Facts {
            version: "0.1.0 (343) · eb9ef36".into(),
            system: "macOS 26.1".into(),
            chip: "Apple M2 Max".into(),
            theme: "Slate, dark".into(),
            accounts: Some(vec![("IMAP".into(), "offline".into())]),
            log: vec![
                // Arbitrary mail/sync log lines must be dropped completely.
                "inbox-engine: error fetching folder 'Taxes 2026' from imap.harborbank.example for Dana Vance <dana@harborbank.example> subject=\"Wire Transfer\"".into(),
                "inbox: warn failed to parse message from bob@fieldnote.example in folder Confidential".into(),
                // Mac home path + panic payload quoting an email.
                "crash report 2026-12-25 14:30: panicked on thread main at /Users/jordan.ellis/src/aplos/apps/desktop/src/app.rs:42: failed on Alice Vance <alice@acme.example> subject=\"Q4 Payroll\"".into(),
                // Windows home path WITH SPACE in username -> repo path kept cleanly, username never leaks.
                "crash report 2026-12-25 14:31: caught a panic on thread inbox-html-1 at C:\\Users\\j.smith work\\aplos\\apps\\desktop\\src\\parts\\thread.rs:99, the app went on: folder='HR'".into(),
                // Non-repo path with space in username or /src/ -> place left out completely, unknown thread -> unnamed.
                "crash report 2026-12-25 14:32: panicked on thread ProjectApollo at C:\\Users\\j.smith work\\private-folder\\custom_pane.rs:99: acme.corp".into(),
                "crash report 2026-12-25 14:33: panicked on thread main at /Users/alice.doe/src/secret_project/foo.rs:12".into(),
                // Thread name carrying an email address must be replaced with unnamed.
                "Panicked on thread alice@acme.example at /home/secretuser/work/crates/inbox-store/src/lib.rs:17: token=abcd1234efgh5678ijkl9012".into(),
            ],
        };

        let url = issue_url(&facts);
        let decoded = decode(&url);

        // Kept: only allow-listed thread names and apps/... or crates/... `.rs:line` places.
        assert!(decoded.contains("crash report 2026-12-25 14:30: panicked on thread main at apps/desktop/src/app.rs:42"), "{decoded}");
        assert!(decoded.contains("crash report 2026-12-25 14:31: caught a panic on thread inbox-html-1 at apps/desktop/src/parts/thread.rs:99"), "{decoded}");
        assert!(decoded.contains("crash report 2026-12-25 14:32: panicked on thread unnamed\n"), "{decoded}");
        assert!(decoded.contains("crash report 2026-12-25 14:33: panicked on thread main\n"), "{decoded}");
        assert!(decoded.contains("panicked on thread unnamed at crates/inbox-store/src/lib.rs:17"), "{decoded}");

        // Never leaked: names, addresses, subjects, folders, servers, user paths (with spaces), unknown threads, or mail logs.
        for forbidden in [
            "jordan.ellis",
            "j.smith",
            "alice.doe",
            "secret_project",
            "secretuser",
            "private-folder",
            "custom_pane",
            "ProjectApollo",
            "acme.corp",
            "Alice",
            "Vance",
            "alice@acme.example",
            "dana@harborbank.example",
            "bob@fieldnote.example",
            "Q4 Payroll",
            "Wire Transfer",
            "Taxes 2026",
            "Confidential",
            "imap.harborbank.example",
            "abcd1234efgh5678ijkl9012",
        ] {
            assert!(!decoded.contains(forbidden), "leaked {forbidden:?} in {decoded}");
            assert!(!url.contains(forbidden), "leaked {forbidden:?} in url");
        }
    }

    #[test]
    fn crash_sanitization_never_leaks_user_folders_named_apps_or_crates() {
        let facts = Facts {
            version: "0.1.0 (343) · eb9ef36".into(),
            system: "macOS 26.1".into(),
            chip: "Apple M2 Max".into(),
            log: vec![
                // macOS checkout inside a user folder named `apps` -> rightmost workspace crate only.
                "crash report 2026-12-25 14:30: panicked on thread main at /Users/alice/apps/secret-corp/aplos/apps/desktop/src/app.rs:42".into(),
                "crash report 2026-12-25 14:31: panicked on thread main at /Users/alice/apps/secret-corp/aplos/crates/inbox-store/src/lib.rs:17".into(),
                // Windows checkout inside a user folder named `crates` -> rightmost workspace crate only.
                "crash report 2026-12-25 14:32: panicked on thread main at C:\\Users\\bob\\crates\\client-x\\aplos\\crates\\inbox-store\\src\\lib.rs:17".into(),
                "crash report 2026-12-25 14:33: panicked on thread main at C:\\Users\\bob\\crates\\client-x\\aplos\\apps\\desktop\\tests\\smoke.rs:9".into(),
                // Decoy nested path mimicking apps/desktop/src before the real crate -> rightmost wins.
                "crash report 2026-12-25 14:34: panicked on thread main at /Users/alice/apps/desktop/src/decoy-secret/crates/inbox-api/src/feedback.rs:5".into(),
                // Unknown crate under apps/ or crates/ -> no place at all.
                "crash report 2026-12-25 14:35: panicked on thread main at /Users/alice/apps/secret-corp/src/main.rs:10".into(),
                "crash report 2026-12-25 14:36: panicked on thread main at C:\\Users\\bob\\crates\\private-tool\\src\\lib.rs:3".into(),
                // File outside src/ and tests/ -> no place at all.
                "crash report 2026-12-25 14:37: panicked on thread main at /Users/alice/aplos/apps/desktop/build.rs:8".into(),
            ],
            ..Facts::default()
        };

        let url = issue_url(&facts);
        let decoded = decode(&url);

        assert!(decoded.contains("crash report 2026-12-25 14:30: panicked on thread main at apps/desktop/src/app.rs:42\n"), "{decoded}");
        assert!(decoded.contains("crash report 2026-12-25 14:31: panicked on thread main at crates/inbox-store/src/lib.rs:17\n"), "{decoded}");
        assert!(decoded.contains("crash report 2026-12-25 14:32: panicked on thread main at crates/inbox-store/src/lib.rs:17\n"), "{decoded}");
        assert!(decoded.contains("crash report 2026-12-25 14:33: panicked on thread main at apps/desktop/tests/smoke.rs:9\n"), "{decoded}");
        assert!(decoded.contains("crash report 2026-12-25 14:34: panicked on thread main at crates/inbox-api/src/feedback.rs:5\n"), "{decoded}");
        assert!(decoded.contains("crash report 2026-12-25 14:35: panicked on thread main\n"), "{decoded}");
        assert!(decoded.contains("crash report 2026-12-25 14:36: panicked on thread main\n"), "{decoded}");
        assert!(decoded.contains("crash report 2026-12-25 14:37: panicked on thread main\n"), "{decoded}");

        for forbidden in ["alice", "bob", "secret-corp", "client-x", "decoy-secret", "private-tool", "build.rs"] {
            assert!(!decoded.contains(forbidden), "leaked {forbidden:?} in {decoded}");
            assert!(!url.contains(forbidden), "leaked {forbidden:?} in url");
        }
    }

    #[test]
    fn oversized_details_are_trimmed_or_omitted_with_notice() {
        // Case 1: many distinct crash lines -> oldest dropped with notice, stays within limit.
        let many_crashes = (0..20)
            .map(|i| format!("crash report 2026-12-25 14:{:02}: panicked on thread worker-{i} at apps/desktop/src/parts/very_long_module_name_{i}.rs:{i}", i % 60))
            .collect();
        let facts = Facts {
            version: "0.1.0".into(),
            system: "macOS 26.1".into(),
            log: many_crashes,
            ..Facts::default()
        };
        let url = issue_url(&facts);
        assert!(url.len() <= URL_LIMIT, "len {} > {URL_LIMIT}", url.len());
        let trimmed = build_github_url_with_limit(ISSUE_TITLE, &facts, issue_body, issue_body_without_details, 1_400);
        assert!(trimmed.len() <= 1_400, "len {} > 1400", trimmed.len());
        let decoded_trimmed = decode(&trimmed);
        assert!(decoded_trimmed.contains("left out to fit the link"), "expected dropped-lines notice in {decoded_trimmed}");

        // Case 2: even with zero crashes, when the details block still exceeds the link limit,
        // details are omitted with a plain notice.
        let bare = Facts { version: "0.1.0 (343) · eb9ef36".into(), system: "macOS 26.1".into(), ..Facts::default() };
        let full_len = issue_url(&bare).len();
        let omitted_limit = full_len - 10;
        let short = build_github_url_with_limit(ISSUE_TITLE, &bare, issue_body, issue_body_without_details, omitted_limit);
        assert!(short.len() <= omitted_limit, "len {} > {omitted_limit}", short.len());
        let decoded = decode(&short);
        assert!(decoded.contains(TOO_LONG_NOTICE), "expected too-long notice in {decoded}");
    }
}
