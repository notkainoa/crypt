//! Pre-send checks run once when the person presses Send:
//! 1. The message speaks of an attachment and has none.
//! 2. A snippet fill-in or template placeholder was left unfilled in the person's own text.
//! 3. The opening greeting names someone who is not a recipient.
//! 4. A recipient's domain looks like a typo of a common mail provider or a known correspondent's
//!    domain.
//! 5. A new message or forward has no subject.
//! 6. A recipient's mail was somebody pretending: a known name on another address, or a look-alike
//!    domain (`Composer::doubts`). First of all, since it's where the harm is done.
//! 7. A reply says nothing: no words of the person's own, and no file. Or a new message does, without
//!    a subject either.
//!
//! Every check errs on the side of staying silent when unsure: a false alarm on every send is
//! worse than a miss.

/// Whether Send asks about unfilled gaps, greetings and look-alike addresses (2 to 4) too, and not
/// only a missing file or subject. All five together asked for no reason in 2 of 400 ordinary
/// messages they hadn't been tuned on; past 1 in 100, this goes off.
pub const EXTRA_CHECKS: bool = true;

use crate::compose::{FORWARD_MARK, address_of, display_name};

/// One thing noticed before sending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Issue {
    /// Sent or possibly sent from another device while open here: ask once before sending again.
    MayHaveBeenSent,
    /// It goes to somebody who isn't who the mail said (the impostor guard's sign), in a sentence that
    /// has the address in it.
    NotTheirAddress { address: String, said: String },
    /// A reply without a word or a file: they'd get only their own text back.
    EmptyReply,
    /// A new message with no subject, no word and no file.
    EmptyMessage,
    /// Body speaks of a file and none is attached.
    MissingAttachment,
    /// Unfilled snippet fields or template placeholders left in the person's own text.
    UnfilledPlaceholder(Vec<String>),
    /// Opening greeting names someone who does not plausibly match any recipient.
    GreetingMismatch { greeted: String },
    /// A recipient's domain looks like a near miss of a known provider or correspondent domain.
    NearMissDomain { address: String, domain: String, suggestion: String },
    /// New message or forward has no subject.
    NoSubject,
}

/// Everything the pure pre-send checks need from a draft.
pub struct Input<'a> {
    pub to: &'a [String],
    pub cc: &'a [String],
    pub bcc: &'a [String],
    pub subject: &'a str,
    pub body: &'a str,
    pub signature: &'a str,
    pub has_attachments: bool,
    /// A new message or a forward: the person chose whom it's to, and it has a subject of its own.
    pub fresh: bool,
    /// A forward: what it brings stands below, so it's never empty.
    pub forward: bool,
    pub known_domains: &'a [String],
    /// Every check, not only the missing file and subject (`EXTRA_CHECKS`).
    pub extra: bool,
}

/// Runs all pre-send checks and returns the issues found, in display order.
pub fn check(input: &Input<'_>) -> Vec<Issue> {
    let mut out = Vec::new();
    let own = strip_signature(input.body, input.signature);

    // (A forward without a word is normal, and a new message can say it all in its subject.)
    let silent = !input.has_attachments && own_lines(own).iter().all(|l| l.trim().is_empty());
    if silent && !input.fresh {
        out.push(Issue::EmptyReply);
    }
    let blank = silent && input.fresh && !input.forward && input.subject.trim().is_empty();
    if blank {
        out.push(Issue::EmptyMessage);
    }

    if !input.has_attachments && mentions_attachment(own) {
        out.push(Issue::MissingAttachment);
    }

    let placeholders = if input.extra { find_placeholders(own, input.subject) } else { Vec::new() };
    if !placeholders.is_empty() {
        out.push(Issue::UnfilledPlaceholder(placeholders));
    }

    // Never in a reply: whom it goes to came with the mail it answers, and what the person calls
    // them there is theirs to know (a middle name, a nickname no list has).
    if input.extra
        && input.fresh
        && let Some(greeted) = check_greeting(own, input.to, input.cc, input.bcc)
    {
        out.push(Issue::GreetingMismatch { greeted });
    }

    let near = if input.extra { check_domains(input.to, input.cc, input.bcc, input.known_domains) } else { Vec::new() };
    for (address, domain, suggestion) in near {
        out.push(Issue::NearMissDomain { address, domain, suggestion });
    }

    // "Fwd:" alone is what a forward of a mail without a subject begins with.
    let bare = input.subject.trim();
    if input.fresh && !blank && (bare.is_empty() || input.forward && bare.eq_ignore_ascii_case("fwd:")) {
        out.push(Issue::NoSubject);
    }

    out
}

/// Removes an untouched trailing signature block from `body`.
fn strip_signature<'a>(body: &'a str, signature: &str) -> &'a str {
    if !signature.is_empty()
        && let Some(stripped) = body.strip_suffix(signature)
    {
        return stripped;
    }
    body
}

/// Extracts only the person's own non-quoted lines from `body`, stopping at an inline forwarded
/// message header or standard `-- ` signature delimiter.
fn own_lines(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed == FORWARD_MARK || trimmed.eq_ignore_ascii_case("-----original message-----") || line == "-- " {
            break;
        }
        if trimmed.starts_with('>') {
            continue;
        }
        out.push(line);
    }
    out
}

// ---------------------------------------------------------------------------
// 1. Attachment mention check
// ---------------------------------------------------------------------------

/// Words that mean a file is meant to go with the message, in the languages the app meets:
/// English, French, German, Spanish, Italian, Portuguese, Dutch, the Nordic languages, Polish,
/// Russian, Japanese, Chinese and Korean.
const ATTACH_WORDS: [&str; 31] = [
    "attach", "enclosed", "pièce jointe", "pièces jointes", "ci-joint", "en pièce", "anhang", "angehängt", "anbei", "im anhang", "adjunto", "adjunta", "adjuntos", "allegato", "allegati",
    "in allegato", "anexo", "anexado", "em anexo", "bijlage", "bijgevoegd", "bilaga", "bifogad", "vedlagt", "vedlegg", "załącznik", "вложени", "приложени", "添付", "附件", "첨부",
];

/// What people write that has one of those words and brings no file: someone else's attachment, or
/// another sense of the word.
const NO_FILE: &[&str] = &[
    "no strings attached", "your attachment", "you attached", "you've attached", "you had attached", "the attachment you", "the attachments you", "thanks for the attachment", "thank you for the attachment", "got the attachment",
    "received the attachment", "open the attachment", "opened the attachment", "opening the attachment", "read the attachment", "without the attachment", "without an attachment", "didn't attach", "did not attach", "can't attach",
    "cannot attach", "couldn't attach", "emotionally attached", "very attached", "so attached", "quite attached", "too attached", "get attached", "grown attached", "attachment theory", "attachment style", "attached garage", "garage attached",
    "enclosed garden", "enclosed space", "enclosed patio", "enclosed porch", "enclosed area", "fully enclosed",
];

/// Whether what the person wrote (not a quoted line or forwarded block) speaks of a file.
pub fn mentions_attachment(body: &str) -> bool {
    let mut own = own_lines(body).join("\n").to_lowercase().replace('\u{2019}', "'");
    for p in NO_FILE {
        own = own.replace(p, " ");
    }
    // "The shed attached to the house": only one attached to this very message is a file.
    let mut kept = String::with_capacity(own.len());
    let mut rest = own.as_str();
    while let Some(at) = rest.find("attached to ") {
        let after = &rest[at + "attached to ".len()..];
        kept.push_str(&rest[..at]);
        if ["this", "the email", "the message", "the mail"].iter().any(|w| after.starts_with(w)) {
            kept.push_str("attached ");
        }
        rest = after;
    }
    kept.push_str(rest);
    ATTACH_WORDS.iter().any(|w| kept.match_indices(w).any(|(at, _)| !is_denied(&kept[..at], w, &kept[at + w.len()..])))
}

/// Words that say there's no file, just before the word for one: "there wasn't a stub attached",
/// "I haven't attached it yet", "niet opnieuw bijgevoegd".
const NOT_WORDS: &[&str] = &[
    "not", "no", "never", "without", "cannot", "nothing", "pas", "sans", "aucune", "aucun", "nicht", "kein", "keine", "keinen", "ohne", "sin", "ningún", "non", "senza", "nessun", "não", "sem", "niet", "geen", "zonder", "inte", "ingen",
    "ikke", "uten", "uden", "nie", "bez", "не", "нет", "без",
];

/// Whether what stands right by a word for a file, in its own sentence, says there is none. Japanese
/// and Korean say it after the word, the others before.
fn is_denied(before: &str, word: &str, after: &str) -> bool {
    let end = after.find(['.', '!', '?', '\n', '。', '、', ',']).unwrap_or(after.len());
    let follows: String = after[..end].chars().take(10).collect();
    if (word == "添付" && ["ませ", "ない", "なし"].iter().any(|n| follows.contains(n))) || (word == "첨부" && ["않", "못", "없"].iter().any(|n| follows.contains(n))) {
        return true;
    }
    let clause = before.rsplit(['.', '!', '?', ';', ':', ',', '\n', '。', '，', '！', '？', '、']).next().unwrap_or_default();
    // Chinese puts it right on the word, or a word or two away.
    let near: String = clause.chars().rev().take(3).collect();
    if near.contains(['不', '没', '沒', '未', '無', '无']) {
        return true;
    }
    clause.split_whitespace().rev().take(4).any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'');
        // "No anexo" is Portuguese for "in the attachment".
        w.ends_with("n't") || (NOT_WORDS.contains(&w) && !(w == "no" && word.starts_with("anex")))
    })
}

// ---------------------------------------------------------------------------
// 2. Unfilled snippet field / placeholder check
// ---------------------------------------------------------------------------

/// Finds distinct unfilled snippet fill-ins or template placeholders in the person's own body
/// (excluding code and quoted lines), plus explicit snippet/double-brace fill-ins in the subject.
pub fn find_placeholders(body: &str, subject: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut push_unique = |tok: String| {
        if !found.iter().any(|x: &String| x.eq_ignore_ascii_case(&tok)) {
            found.push(tok);
        }
    };

    // In the subject, only check `{first name}`/`{name}` and `{{...}}` (never `[...]` because
    // subject tags like `[Project]` or `[Team]` are ordinary mail).
    if !subject.trim().is_empty() && !looks_like_code_line(subject) {
        let stripped = strip_inline_code(subject);
        for tok in scan_braces(&stripped, true) {
            push_unique(tok);
        }
    }

    let lines = own_lines(body);
    let mut fence: Option<(char, usize)> = None;
    let mut prev_blank_or_indented = true;

    for (at, line) in lines.iter().copied().enumerate() {
        let trimmed = line.trim_start();
        // Track fenced code blocks (``` or ~~~).
        if let Some((fch, flen)) = fence {
            let count = trimmed.chars().take_while(|&c| c == fch).count();
            if count >= flen && trimmed[count..].trim().is_empty() {
                fence = None;
            }
            prev_blank_or_indented = false;
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let fch = trimmed.chars().next().unwrap();
            let flen = trimmed.chars().take_while(|&c| c == fch).count();
            // Single-line fenced snippet like ```{name}``` doesn't open a multi-line fence.
            let rest = &trimmed[flen..];
            if !rest.contains(&std::iter::repeat_n(fch, flen).collect::<String>()) {
                fence = Some((fch, flen));
            }
            prev_blank_or_indented = false;
            continue;
        }

        // Skip indented code blocks (4+ spaces or leading tab following a blank/indented line).
        let indented = line.starts_with("    ") || line.starts_with('\t');
        if indented && prev_blank_or_indented {
            continue;
        }
        if line.trim().is_empty() {
            prev_blank_or_indented = true;
            continue;
        }
        prev_blank_or_indented = false;

        if looks_like_code_line(line) {
            continue;
        }

        let clean = strip_inline_code(line);
        for tok in scan_braces(&clean, false) {
            push_unique(tok);
        }
        // Brackets alone on a line with words right under them are a heading ("[Summary]").
        let next = lines.get(at + 1).map_or("", |l| l.trim());
        if is_heading(clean.trim(), next) {
            continue;
        }
        for tok in scan_brackets(&clean) {
            push_unique(tok);
        }
    }

    found
}

/// Removes `` `...` `` inline code spans from a single line, replacing them with spaces so
/// surrounding word boundaries stay intact.
fn strip_inline_code(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let start = i + ticks;
            // Find matching closing run of exact length `ticks`.
            let mut j = start;
            let mut closed = None;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let run = bytes[j..].iter().take_while(|&&b| b == b'`').count();
                    if run == ticks {
                        closed = Some(j + run);
                        break;
                    }
                    j += run;
                } else {
                    j += 1;
                }
            }
            if let Some(end) = closed {
                out.push(' ');
                i = end;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Whether a single line looks like source code, shell commands, JSON, or format calls.
fn looks_like_code_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    const CODE_PREFIXES: &[&str] = &[
        "const ", "let ", "var ", "fn ", "pub fn ", "pub ", "func ", "function ", "def ", "class ", "struct ", "enum ", "impl ", "trait ", "import ", "export ", "return ", "if (",
        "for (", "while (", "switch (", "match ", "SELECT ", "INSERT ", "UPDATE ", "DELETE ", "curl ", "$ ", "//", "/*", "#include", "#define",
    ];
    if CODE_PREFIXES.iter().any(|p| t.starts_with(p)) {
        return true;
    }
    // JSON key-value or code operators.
    const CODE_MARKERS: &[&str] = &[
        "\":", "=>", "->", "::", "==", "!=", "<=", ">=", "&&", "||", "format!(", "println!(", "eprintln!(", "printf(", "sprintf(", "console.log", "fmt.Print", "f\"", "f'", "${",
        "#{", "%{", "={", "= {", "({", "})", "[{", "}]",
    ];
    if CODE_MARKERS.iter().any(|m| t.contains(m)) {
        return true;
    }
    // Line ending with a semicolon and containing assignment/parens/braces looks like code.
    if t.ends_with(';') && (t.contains('=') || t.contains('(')) {
        return true;
    }
    false
}

/// Known single-brace placeholder keys (normalized: lowercase, `_`/`-`/spaces collapsed to single space).
const BRACE_KEYS: &[&str] = &[
    "name", "first name", "firstname", "last name", "lastname", "full name", "fullname", "your name", "my name", "recipient", "recipient name", "sender", "sender name", "contact",
    "contact name", "client", "client name", "customer", "customer name", "person", "someone", "team", "team name", "colleague", "company", "company name", "org", "organization",
    "organisation", "title", "job title", "role", "position", "department", "product", "project", "project name", "brand", "date", "time", "day", "month", "year", "deadline",
    "due date", "start date", "end date", "location", "address", "city", "venue", "room", "subject", "topic", "reason", "link", "url", "phone", "phone number", "email",
    "email address", "number", "amount", "price", "total", "cost", "rate", "fee", "invoice", "invoice number", "order", "order number", "account", "signature", "note", "notes",
    "details", "summary", "description", "message", "text", "placeholder", "tbd", "todo", "xxx", "blank", "here",
];

/// Imperative/possessive prefixes that unmistakably mark an unfilled placeholder.
const PLACEHOLDER_PREFIXES: &[&str] = &["insert ", "add ", "enter ", "fill in ", "fill ", "replace ", "put ", "type ", "your ", "my "];

/// Normalizes inner placeholder text: lowercase, `_` and `-` treated as spaces, whitespace collapsed.
fn normalize_key(inner: &str) -> String {
    inner.replace(['_', '-'], " ").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Scans a single non-code line for `{{...}}` and `{...}` placeholders.
/// When `strict_only` is true (used for Subject), only `{first name}`, `{name}`, and `{{...}}`
/// are reported.
fn scan_braces(line: &str, strict_only: bool) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        // Ignore shell/template sigils like `${var}`, `#{var}`, `%{var}`, `\{var}`.
        let prev = line[..i].chars().next_back();
        if matches!(prev, Some('$' | '#' | '%' | '@' | '\\')) {
            i += 1;
            continue;
        }

        // Double braces `{{...}}`.
        if bytes.get(i + 1) == Some(&b'{') {
            if let Some(rel_end) = line[i + 2..].find("}}") {
                let inner = line[i + 2..i + 2 + rel_end].trim();
                let whole = &line[i..i + 2 + rel_end + 2];
                if is_double_brace_placeholder(inner) {
                    out.push(whole.to_owned());
                }
                i = i + 2 + rel_end + 2;
                continue;
            }
            i += 2;
            continue;
        }

        // Single braces `{...}`.
        if let Some(rel_end) = line[i + 1..].find('}') {
            let inner_raw = &line[i + 1..i + 1 + rel_end];
            if !inner_raw.contains('{') {
                let whole = &line[i..i + 1 + rel_end + 1];
                if is_single_brace_placeholder(inner_raw.trim(), strict_only) {
                    out.push(whole.to_owned());
                }
                i = i + 1 + rel_end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn is_double_brace_placeholder(inner: &str) -> bool {
    let len = inner.chars().count();
    if len == 0 || len > 40 {
        return false;
    }
    let first = inner.chars().next().unwrap();
    if !first.is_alphabetic() {
        return false;
    }
    inner.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.'))
}

fn is_single_brace_placeholder(inner: &str, strict_only: bool) -> bool {
    let len = inner.chars().count();
    if len < 2 || len > 32 {
        return false;
    }
    // Reject code/punctuation characters and bare numbers.
    if !inner.chars().all(|c| c.is_alphabetic() || matches!(c, ' ' | '_' | '-' | '/')) {
        return false;
    }
    let words: Vec<&str> = inner.split_whitespace().collect();
    if words.is_empty() || words.len() > 4 {
        return false;
    }
    let key = normalize_key(inner);
    // Exact Aplos snippet fill-ins (`snippets.rs`: `{first name}` and `{name}`).
    if matches!(key.as_str(), "first name" | "name") {
        return true;
    }
    if strict_only {
        return false;
    }
    if BRACE_KEYS.contains(&key.as_str()) {
        return true;
    }
    if PLACEHOLDER_PREFIXES.iter().any(|p| key.starts_with(p) && key.len() > p.len()) {
        return true;
    }
    // ALL-CAPS identifier of at least 3 letters (e.g. `{DATE}`, `{CLIENT_NAME}`).
    let alpha_count = inner.chars().filter(|c| c.is_alphabetic()).count();
    alpha_count >= 3 && inner.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_uppercase())
}

/// Ordinary editorial/prose bracket tokens that must NEVER trigger.
const ORDINARY_BRACKETS: &[&str] = &[
    "sic", "sic.", "link", "url", "image", "img", "photo", "picture", "video", "audio", "file", "attachment", "attached", "redacted", "omitted", "edited", "updated", "note", "ed",
    "eds", "nd", "n.d.", "ref", "citation needed", "emphasis added", "emphasis mine", "my emphasis", "spoiler", "cw", "tw", "nsfw", "fyi", "optional", "required", "done", "wip",
    "draft", "tbd", "tba", "tbc", "todo", "xxx", "internal", "external", "confidential", "private", "public", "yes", "no", "ok", "na", "n/a", "x", "re", "fwd", "urgent", "action required", "announcement",
];

/// Multi-word or unmistakable square-bracket placeholders (any casing).
const BRACKET_ANY_CASE: &[&str] = &[
    "name", "first name", "firstname", "last name", "lastname", "full name", "fullname", "your name", "my name", "recipient", "recipient name", "sender name", "client name",
    "customer name", "company", "company name", "project name", "team name", "job title", "date", "due date", "start date", "end date", "time", "phone number", "email address",
    "order number", "invoice number", "account number", "amount", "placeholder", "mm/dd/yyyy", "dd/mm/yyyy", "yyyy mm dd", "hh:mm",
];

/// Single-word square-bracket nouns that fire only when Title Case or ALL CAPS (e.g. `[Topic]`,
/// `[COMPANY]`, `[DEADLINE]`), avoiding lowercase prose brackets like `[the manager]`.
const BRACKET_CAPPED: &[&str] = &[
    "topic", "title", "role", "position", "project", "client", "customer", "location", "address", "phone", "email", "number", "price", "total", "team", "product", "signature",
    "deadline", "month", "day", "year", "city", "venue", "department", "organization", "organisation", "reason", "details", "summary", "sender",
];

/// Scans a single non-code line for `[...]` placeholders.
fn scan_brackets(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'[' {
            i += 1;
            continue;
        }
        // Reject array indexing like `arr[name]` or `foo[0]`.
        let prev = line[..i].chars().next_back();
        if prev.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | ']' | ')')) {
            i += 1;
            continue;
        }
        if let Some(rel_end) = line[i + 1..].find(']') {
            let end = i + 1 + rel_end;
            let inner_raw = &line[i + 1..end];
            // Reject Markdown links `[text](url)` and reference links `[text][id]`.
            let next = bytes.get(end + 1).copied();
            if !inner_raw.contains('[') && !matches!(next, Some(b'(' | b'[')) {
                let inner = inner_raw.trim();
                if is_bracket_placeholder(inner) && !is_line_tag(&line[..i], inner, &line[end + 1..]) {
                    out.push(line[i..=end].to_owned());
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Whether brackets that open a line are its tag, as in notes and agendas ("[Client] Call moved to
/// 3"), rather than a gap to fill. One that names a name, or says what to put, never is.
fn is_line_tag(before: &str, inner: &str, after: &str) -> bool {
    !is_surely_a_gap(inner) && before.trim().trim_start_matches(['-', '*', '•', '#']).trim().is_empty() && after.trim_start().chars().next().is_some_and(char::is_alphanumeric)
}

/// It names a name, or says what to put.
fn is_surely_a_gap(inner: &str) -> bool {
    let key = normalize_key(inner);
    key.contains("name") || PLACEHOLDER_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// Whether a line is nothing but brackets over the words they head. Gaps stacked one on another,
/// as an address or a signature is, aren't.
fn is_heading(line: &str, next: &str) -> bool {
    let Some(inner) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) else { return false };
    if inner.contains(['[', ']']) || next.is_empty() || next.starts_with('[') {
        return false;
    }
    // Over a list, one that says whose it is heads it too ("[Your car]", then what goes in it).
    let key = normalize_key(inner);
    let whose = next.starts_with(['-', '*', '•']) && !key.contains("name") && (key.starts_with("your ") || key.starts_with("my "));
    whose || !is_surely_a_gap(inner)
}

fn is_bracket_placeholder(inner: &str) -> bool {
    let len = inner.chars().count();
    if len < 2 || len > 36 {
        return false;
    }
    if !inner.chars().all(|c| c.is_alphabetic() || matches!(c, ' ' | '_' | '-' | '/' | ':')) {
        return false;
    }
    let lower = inner.to_lowercase();
    if ORDINARY_BRACKETS.contains(&lower.as_str()) {
        return false;
    }
    let words: Vec<&str> = inner.split_whitespace().collect();
    if words.is_empty() || words.len() > 4 {
        return false;
    }
    let key = normalize_key(inner);
    if ORDINARY_BRACKETS.contains(&key.as_str()) {
        return false;
    }
    if BRACKET_ANY_CASE.contains(&key.as_str()) {
        return true;
    }
    if PLACEHOLDER_PREFIXES.iter().any(|p| key.starts_with(p) && key.len() > p.len()) {
        return true;
    }
    let first_upper = inner.chars().next().is_some_and(|c| c.is_uppercase());
    if first_upper && BRACKET_CAPPED.contains(&key.as_str()) {
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// 3. Greeting mismatch check
// ---------------------------------------------------------------------------

/// Single-word salutations that open a message.
const SALUTATIONS_1: &[&str] = &["hi", "hey", "hello", "dear", "hiya", "howdy", "greetings", "bonjour", "salut", "hola", "hallo", "ciao", "hei", "hej"];

/// Two-word salutations that open a message.
const SALUTATIONS_2: &[&str] = &["good morning", "good afternoon", "good evening", "hi there", "hey there", "hello there"];

/// Honorific titles stripped before matching a person's name.
const HONORIFICS: &[&str] = &["mr", "mrs", "ms", "miss", "mx", "dr", "prof", "professor", "rev", "reverend", "hon", "capt", "captain", "lt", "col", "gen", "sgt", "fr", "sr", "br", "herr", "frau", "monsieur", "madame", "mme", "mlle", "senor", "senora", "sra", "srta", "signor", "signora", "sig", "dott", "sir", "dame", "lord", "lady"];

/// What people put before a name they know well ("Auntie Jo", "Dearest Mira"): not part of it.
const BEFORE_A_NAME: &[&str] = &["aunt", "auntie", "aunty", "uncle", "grandma", "grandpa", "gran", "granny", "grandad", "nana", "nan", "cousin", "coach", "sister", "brother", "dear", "dearest", "darling", "sweet", "lovely", "little", "big", "my"];

/// Group, generic, formal, or relationship addressees that must always stay silent.
const GROUP_OR_GENERIC: &[&str] = &[
    "all", "everyone", "everybody", "folks", "gang", "y'all", "yall", "you all", "you guys", "guys", "people", "friends", "friend", "team", "crew", "staff", "group", "family", "fam",
    "both", "you both", "all of you", "both of you", "there", "again", "everyone there", "world", "neighbor", "neighbors", "neighbour", "neighbours", "colleagues", "colleague",
    "partners", "partner", "members", "member", "subscribers", "subscriber", "readers", "reader", "customers", "customer", "clients", "client", "guests", "guest", "students",
    "student", "parents", "parent", "teachers", "teacher", "residents", "resident", "tenants", "tenant", "owners", "owner", "volunteers", "volunteer", "players", "player", "coaches", "carers", "governors", "trustees", "applicants", "applicant", "candidates", "attendees", "participants", "contributors", "maintainers", "developers", "users", "user", "listeners", "patients", "patrons", "supporters", "donors", "drivers", "alumni", "classmates", "housemates", "flatmates", "roommates", "landlord", "landlady", "chaps", "mates", "mate", "buddy", "buddies", "pal", "pals", "boss", "chief", "captain", "doc", "coach", "professor",
    "prof", "sir", "madam", "ma'am", "maam", "sirs", "madams", "sir/madam", "sir or madam", "ladies", "gentlemen", "ladies and gentlemen", "whom it may concern",
    "to whom it may concern", "support", "help", "sales", "billing", "admin", "info", "hello", "contact", "office", "hr", "it", "ops", "engineering", "design", "product", "marketing",
    "finance", "legal", "recruiting", "hiring", "hiring team", "hiring manager", "recruiter", "editors", "editor", "editorial", "editorial team", "committee", "board", "council",
    "reviewers", "reviewer", "hosts", "host", "organizer", "organizers", "organiser", "organisers", "community", "humans", "human", "stranger", "dear", "love", "honey", "sweetheart",
    "babe", "mom", "mum", "mama", "dad", "papa", "grandma", "grandpa", "nana", "aunt", "uncle", "sis", "bro", "brother", "sister", "cousin", "husband", "wife", "son", "daughter",
    "kids", "auntie", "aunty", "gran", "granny", "grandad", "nan", "mommy", "mummy", "daddy", "ma", "pa", "pops", "darling", "gorgeous", "lovely", "beautiful", "bella", "bello", "guapa", "guapo", "cheri", "cherie", "schatz", "monsieur", "madame", "herr", "frau", "santa", "tous", "toutes", "tout le monde", "alle", "zusammen", "todos", "todas", "equipo", "equipe", "ragazzi", "tutti",
];

/// Suffix words that turn an addressee into a group greeting ("Hi Design team,").
const GROUP_SUFFIXES: &[&str] = &["team", "group", "crew", "family", "support", "folks", "staff", "dept", "department", "committee", "board", "club", "office", "desk"];

/// Common non-name words that frequently start a sentence right after "Hi, ..." or "Hey ...".
const NON_NAME_WORDS: &[&str] = &[
    "thanks", "thank", "thank you", "sorry", "apologies", "quick", "just", "hope", "happy", "good", "great", "nice", "please", "welcome", "congrats", "congratulations", "following",
    "checking", "fyi", "ps", "re", "fwd", "update", "reminder", "question", "attached", "here", "see", "per", "yes", "no", "sure", "ok", "okay", "sounds", "looks", "got", "received",
    "noted", "done", "sent", "ping", "bump", "test", "testing", "morning", "afternoon", "evening", "today", "tomorrow", "monday", "tuesday", "wednesday", "thursday", "friday",
    "saturday", "sunday", "wanted", "wondering", "reaching", "writing", "sending", "sharing", "circling", "touching", "checking in", "quick question", "quick note", "quick update", "merry", "guess", "long", "so", "what", "how", "where", "when", "why", "who", "can", "could", "would", "will", "do", "did", "does", "are", "is", "any", "i", "im",
    "we", "its", "it", "if", "as", "new", "running", "still", "back", "from", "greetings", "hi", "hello", "hey", "big", "one", "two", "maybe", "let", "lets", "about",
];

/// Generic/role words in email local parts or display names that do NOT identify a single person.
const ROLE_WORDS: &[&str] = &[
    "info", "hello", "hi", "hey", "yo", "support", "sales", "admin", "administrator", "team", "contact", "billing", "office", "mail", "email", "news", "newsletter", "noreply",
    "no-reply", "donotreply", "hr", "jobs", "careers", "press", "media", "legal", "security", "privacy", "feedback", "help", "helpdesk", "desk", "service", "services", "orders",
    "order", "account", "accounts", "inbox", "post", "postmaster", "webmaster", "hostmaster", "root", "ops", "dev", "tech", "it", "finance", "payroll", "marketing", "design",
    "product", "eng", "engineering", "founders", "founder", "partner", "partners", "studio", "shop", "store", "booking", "bookings", "events", "rsvp", "membership", "committee",
    "board", "editor", "editorial", "notifications", "notification", "alerts", "alert", "bot", "automated", "test", "demo", "user", "guest", "member", "client", "customer", "home",
    "work", "personal", "private", "public", "general", "enquiries", "inquiries", "questions", "ask", "welcome", "ceo", "cto", "cfo", "coo", "vp", "inc", "llc", "ltd", "corp",
    "company", "group", "staff", "crew", "club", "org", "dept", "department", "clinic", "hospital", "school", "university", "bank", "agency", "bakery", "bakehouse", "cafe", "restaurant", "hotel", "garage", "church", "parish", "society", "association", "foundation", "council", "community", "neighbours", "neighbors", "family", "parents", "list",
    "market", "gallery", "museum", "library", "practice", "surgery", "dental", "clinics", "lettings", "properties", "residents", "volunteers", "alumni", "class", "choir", "band", "league", "fc",
    "manager", "management", "hiring", "recruitment", "recruiting", "talent", "super", "superintendent", "caretaker", "concierge", "reception", "receptionist", "frontdesk", "landlord", "tenant", "tenants", "owners", "building", "property",
    "maintenance", "maintainers", "facilities", "repairs", "dispatch", "delivery", "deliveries", "warehouse", "shipping", "returns", "refunds", "claims", "purchasing", "procurement", "payable", "receivable", "invoices", "accounting", "treasurer",
    "secretary", "chair", "president", "principal", "head", "headteacher", "registrar", "admissions", "enrollment", "enrolment", "bursar", "teacher", "teachers", "coach", "coaches", "captain", "players", "organisers", "organizers", "organiser",
    "organizer", "coordinator", "director", "assistant", "nurse", "doctor", "appointments", "pharmacy", "vet", "vets", "garden", "gardens", "kitchen", "catering", "tickets", "ticketing", "bookshop", "letters", "submissions", "reviews",
    "subscriptions", "customers", "clients", "guests", "guestservices", "hospitality", "travel", "tours", "insurance", "legalteam", "compliance", "audit", "data", "research", "lab", "labs", "project", "projects", "production", "operations",
    "neighbour", "neighbor", "carpool", "pta", "pto", "hoa", "council", "ward", "constituency", "chapter", "committee", "trustees", "governors", "everyone", "all", "announce", "announcements", "discuss", "users", "devs", "developers", "team",
];

/// Equivalence groups of common nicknames and spelling variants (folded lowercase ASCII).
const NICKNAME_GROUPS: &[&[&str]] = &[
    &["alexander", "alex", "alec", "sasha", "sandy", "xander", "lex", "alejandro", "alessandro", "alexandre"],
    &["alexandra", "alex", "alexa", "lexi", "lexie", "sasha", "sandy", "ali", "allie", "ally", "alejandra"],
    &["andrew", "andy", "drew", "andre", "andres", "andreas"],
    &["anthony", "tony", "ant", "anton", "antonio"],
    &["arthur", "art", "artie"],
    &["benjamin", "ben", "benny", "bennie", "benji"],
    &["brian", "bryan"],
    &["catherine", "katherine", "kathryn", "katharine", "katerina", "kate", "katie", "kathy", "cathy", "cat", "kat", "kit", "kitty", "trina", "kay", "karen"],
    &["charles", "charlie", "chuck", "chas", "carlos"],
    &["charlotte", "charlie", "lottie", "char"],
    &["christopher", "chris", "topher", "kit", "kris", "kristopher", "cristobal"],
    &["christina", "christine", "kristina", "kristine", "chris", "chrissy", "tina", "kris", "kristy", "christy", "kristen", "kirsten"],
    &["claire", "clare"],
    &["daniel", "dan", "danny", "dannie"],
    &["danielle", "dani", "danni", "danny", "elle", "ellie"],
    &["david", "dave", "davy", "davey"],
    &["deborah", "debra", "deb", "debbie", "debby"],
    &["donald", "don", "donny", "donnie"],
    &["dorothy", "dot", "dottie", "dolly"],
    &["douglas", "doug"],
    &["edward", "ed", "eddie", "eddy", "ted", "teddy", "ned", "eduardo"],
    &["eleanor", "ellie", "ella", "nora", "nell", "nellie", "lenore"],
    &["elizabeth", "elisabeth", "liz", "lizzy", "lizzie", "beth", "betty", "betsy", "eliza", "lisa", "libby", "ellie", "ella", "bess", "lizz", "liza", "elisa"],
    &["emily", "em", "emmy", "emma", "emilia"],
    &["eric", "erik"],
    &["eugene", "gene"],
    &["frances", "fran", "frannie", "frankie"],
    &["francis", "frank", "frankie", "fran", "francois", "francisco", "paco", "pancho"],
    &["frederick", "fred", "freddy", "freddie", "fritz"],
    &["gabriel", "gabe", "gaby", "gabby"],
    &["gabrielle", "gabriella", "gaby", "gabby", "elle", "bri"],
    &["geoffrey", "jeffrey", "jeff", "geoff"],
    &["george", "georgie", "jorge"],
    &["gregory", "greg", "gregg"],
    &["hannah", "hana", "hanna", "ann", "anne", "anna", "annie", "ana"],
    &["harold", "hal", "harry"],
    &["henry", "hank", "harry", "hal", "henri", "enrique"],
    &["isabella", "isabelle", "isabel", "izzy", "bella", "belle", "isa"],
    &["jacob", "jake", "jack", "kobe"],
    &["jacqueline", "jackie", "jacqui"],
    &["james", "jim", "jimmy", "jimmie", "jamie", "jaime", "diego"],
    &["jennifer", "jen", "jenny", "jenn", "jennie"],
    &["jessica", "jess", "jessie", "jessi"],
    &["john", "jon", "johnny", "jonny", "jack", "juan", "jean", "jan", "ivan", "sean", "shawn", "shaun"],
    &["jonathan", "jon", "john", "jonny", "johnny", "nathan", "nate"],
    &["joseph", "joe", "joey", "jo", "jose", "pepe", "josef"],
    &["josephine", "jo", "josie", "joey"],
    &["joshua", "josh"],
    &["judith", "judy", "jude", "judi"],
    &["julia", "julie", "juliet", "juliette", "jules"],
    &["katelyn", "kaitlyn", "caitlin", "caitlyn", "kate", "katie", "kat"],
    &["kenneth", "ken", "kenny"],
    &["kimberly", "kim", "kimmy"],
    &["laurence", "lawrence", "larry", "laurie", "lorenzo", "laurent"],
    &["leonard", "leo", "len", "lenny"],
    &["lillian", "lily", "lilly", "lil"],
    &["lucas", "lukas", "luke", "luca"],
    &["madeline", "madeleine", "madison", "maddy", "maddie", "madi"],
    &["marc", "mark", "marcus", "markus"],
    &["margaret", "maggie", "meg", "megan", "meghan", "peggy", "marge", "margie", "greta", "margo", "margot", "rita", "daisy", "peggie"],
    &["maria", "marie", "mary", "molly", "polly", "mia", "masha"],
    &["martin", "marty"],
    &["matthew", "matt", "matty", "matteo", "mateo"],
    &["maxwell", "maximilian", "max"],
    &["megan", "meghan", "meg"],
    &["melissa", "mel", "missy", "lissa"],
    &["michael", "mike", "mikey", "mick", "mickey", "misha", "miguel", "michel", "mikhail"],
    &["michelle", "shelly", "chelly", "mich", "elle", "miki"],
    &["mitchell", "mitch"],
    &["nathaniel", "nathan", "nate", "nat"],
    &["nicholas", "nicolas", "nick", "nicky", "nico", "nik", "nikolas", "nikolai", "kolya"],
    &["nicole", "nikki", "nicky", "nico", "cole"],
    &["oliver", "ollie", "oli"],
    &["olivia", "liv", "livvy", "ollie"],
    &["patricia", "pat", "patty", "patti", "trish", "trisha", "trixie"],
    &["patrick", "pat", "paddy", "rick"],
    &["paul", "paulo", "pablo", "paolo"],
    &["penelope", "penny"],
    &["peter", "pete", "petey", "pedro", "pierre", "piotr"],
    &["philip", "phillip", "phil", "pip", "felipe", "philippe"],
    &["rachel", "rachael", "rach", "rae"],
    &["raymond", "ray"],
    &["rebecca", "rebekah", "becca", "becky", "bec", "bex"],
    &["richard", "rick", "ricky", "rich", "richie", "dick", "ricardo"],
    &["robert", "rob", "robbie", "robby", "bob", "bobby", "bobbie", "bert", "roberto"],
    &["ronald", "ron", "ronny", "ronnie"],
    &["samantha", "sam", "sammy", "sammie"],
    &["samuel", "sam", "sammy", "sammie"],
    &["sarah", "sara", "sadie", "sally"],
    &["sean", "shawn", "shaun"],
    &["sebastian", "seb", "bastian", "bash"],
    &["sophia", "sofia", "sophie", "sofie", "soph"],
    &["stephanie", "stefanie", "steph", "stef", "stevie"],
    &["stephen", "steven", "steve", "stevie", "stefan", "esteban"],
    &["susan", "susannah", "suzanne", "sue", "suzy", "suzie", "susie"],
    &["theodore", "theo", "ted", "teddy"],
    &["theresa", "teresa", "terry", "teri", "tess", "tessa", "tracy"],
    &["thomas", "tom", "tommy", "tomas"],
    &["timothy", "tim", "timmy"],
    &["valerie", "val"],
    &["victoria", "vicky", "vicki", "vic", "tori"],
    &["vincent", "vince", "vinny", "vinnie"],
    &["virginia", "ginny", "ginger"],
    &["walter", "walt", "wally"],
    &["william", "will", "willy", "willie", "bill", "billy", "billie", "liam", "guillermo", "wilhelm"],
    &["zachary", "zack", "zach", "zac"],
];

/// Parsed recipient identity used by the greeting check.
struct RecipientId {
    /// Folded lowercase name words from display name or structured `first.last` address.
    name_parts: Vec<String>,
    /// Folded lowercase alphabetic-only local part (before `+`), for substring matching.
    local_alpha: String,
    /// Folded lowercase segments of the local part split on `.`, `_`, `-`, `+`.
    local_parts: Vec<String>,
    /// True if this recipient clearly identifies who they are (usable display name or
    /// structured `first.last` address). When false, we cannot rule out that this recipient
    /// is the greeted person.
    identifiable: bool,
}

/// Checks whether the opening greeting names someone who is not among `to`, `cc`, or `bcc`.
/// Returns the first unmatched greeted name, or `None` when silent.
pub fn check_greeting(body: &str, to: &[String], cc: &[String], bcc: &[String]) -> Option<String> {
    let all: Vec<&String> = to.iter().chain(cc).chain(bcc).collect();
    if all.is_empty() {
        return None;
    }

    let greeted_names = extract_greeted_names(body);
    if greeted_names.is_empty() {
        return None;
    }

    let recipients: Vec<RecipientId> = all.iter().map(|t| parse_recipient(t)).collect();
    // If any recipient has no usable name and an opaque/role address, we can't be sure the
    // greeted person isn't that recipient — stay silent!
    let has_unknown_recipient = recipients.iter().any(|r| !r.identifiable);

    // One of them is here: the rest may read it over their shoulder, as a couple or a household
    // with one address does.
    if has_unknown_recipient || greeted_names.iter().any(|g| recipients.iter().any(|r| matches_recipient(g, r))) {
        return None;
    }
    greeted_names.into_iter().next().map(|g| g.display)
}

struct GreetedName {
    /// Text as written (cleaned of trailing punctuation), for display in the ask.
    display: String,
    /// Folded lowercase words after stripping any honorific.
    words: Vec<String>,
}

/// Extracts personal names from the opening greeting line of `body` (the first non-empty own line).
fn extract_greeted_names(body: &str) -> Vec<GreetedName> {
    let mut first_line = None;
    let mut in_fence = false;
    for line in own_lines(body) {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || t.is_empty() {
            continue;
        }
        first_line = Some(t);
        break;
    }
    let Some(line) = first_line else { return Vec::new() };
    if looks_like_code_line(line) {
        return Vec::new();
    }

    let (after_salutation, comma_after_salutation) = match strip_salutation(line) {
        Some(v) => v,
        None => return Vec::new(),
    };
    let rest = after_salutation.trim_start();
    if rest.is_empty() {
        return Vec::new();
    }

    // Extract the addressee clause up to its terminating delimiter.
    let Some(clause) = extract_addressee_clause(rest, comma_after_salutation) else { return Vec::new() };
    let clause = clause.trim();
    if clause.is_empty() || clause.contains('{') || clause.contains('[') || clause.contains('}') || clause.contains(']') {
        return Vec::new();
    }

    let folded_whole = fold_diacritics(clause);
    if is_group_or_generic(&folded_whole) {
        return Vec::new();
    }

    // Split multiple addressees: "Dan and Priya", "Dan & Priya", "Dan, Priya, and Sam".
    let raw_parts = split_addressees(clause);
    let mut out = Vec::new();
    for raw in raw_parts {
        let cleaned = raw.trim().trim_matches(|c: char| matches!(c, ',' | '!' | ':' | ';' | '—' | '–' | '-' | '"' | '\''));
        if cleaned.is_empty() {
            continue;
        }
        let folded = fold_diacritics(cleaned);
        if is_group_or_generic(&folded) || NON_NAME_WORDS.contains(&folded.as_str()) {
            continue;
        }
        // A name is written as one: "hey running late" greets no one. And it's in letters the
        // recipient's can be compared with ("Hi 王伟" may well be Wei Wang).
        if !cleaned.chars().next().is_some_and(char::is_uppercase) || folded.chars().any(|c| c.is_alphabetic() && !c.is_ascii()) {
            continue;
        }
        // "Daniel's mum", "Quick one", "Everyone at Castell", "Valued customer".
        let first = folded.split_whitespace().next().unwrap_or_default();
        let last = folded.split_whitespace().last().unwrap_or_default();
        let several = first != last;
        if folded.split_whitespace().any(|w| w.ends_with("'s") || w.ends_with("\u{2019}s")) || NON_NAME_WORDS.contains(&first) || (several && GROUP_OR_GENERIC.contains(&last)) || (several && GROUP_OR_GENERIC.contains(&first) && !BEFORE_A_NAME.contains(&first) && !HONORIFICS.contains(&first)) {
            continue;
        }
        // Reject phrases starting with determiners ("my friend", "the team").
        if matches!(folded.split_whitespace().next(), Some("my" | "our" | "the" | "a" | "an" | "this" | "that" | "any" | "some" | "to" | "for" | "from" | "with" | "at" | "on" | "in")) {
            continue;
        }
        // Strip honorific prefix ("Dr. Shah" -> words = ["shah"]).
        let raw_words: Vec<&str> = cleaned.split_whitespace().collect();
        if raw_words.is_empty() || raw_words.len() > 3 {
            continue;
        }
        let mut word_slice = &raw_words[..];
        let mut had_honorific = false;
        if let Some(first) = word_slice.first() {
            let f = fold_diacritics(first.trim_end_matches('.'));
            if HONORIFICS.contains(&f.as_str()) || (raw_words.len() > 1 && BEFORE_A_NAME.contains(&f.as_str())) {
                word_slice = &word_slice[1..];
                had_honorific = true;
            }
        }
        if word_slice.is_empty() || word_slice.len() > 2 {
            continue;
        }
        // Each word must look like a name or initial (letters, apostrophe, hyphen, or dotted initial).
        if !word_slice.iter().all(|w| is_name_token(w)) {
            continue;
        }
        let words: Vec<String> = word_slice.iter().map(|w| fold_name_token(w)).filter(|w| !w.is_empty()).collect();
        if words.is_empty() {
            continue;
        }
        let joined = words.join(" ");
        if is_group_or_generic(&joined) || NON_NAME_WORDS.contains(&joined.as_str()) {
            continue;
        }
        // Check individual words for group suffix ("Design team").
        if words.len() >= 2 && GROUP_SUFFIXES.contains(&words.last().unwrap().as_str()) {
            continue;
        }
        // When the salutation itself was followed by a comma ("Hi, Thanks!"), require the token
        // to be clean and not a single generic verb/word (already filtered above), and if there
        // were extra sentence words after it, only accept capitalized names.
        if comma_after_salutation && !had_honorific && !cleaned.chars().next().is_some_and(|c| c.is_uppercase()) {
            continue;
        }
        out.push(GreetedName { display: cleaned.to_owned(), words });
    }
    out
}

/// Strips a leading greeting salutation, returning `(remainder, had_comma_right_after_salutation)`.
fn strip_salutation(line: &str) -> Option<(&str, bool)> {
    // Try two-word salutations first ("Good morning", "Hi there").
    for &sal in SALUTATIONS_2 {
        if let Some(after) = strip_prefix_word(line, sal) {
            return Some(after);
        }
    }
    for &sal in SALUTATIONS_1 {
        if let Some(after) = strip_prefix_word(line, sal) {
            return Some(after);
        }
    }
    None
}

/// Matches `sal` (ASCII lowercase) as a leading word in `line`, followed by whitespace or `, `.
fn strip_prefix_word<'a>(line: &'a str, sal: &str) -> Option<(&'a str, bool)> {
    // Only ASCII salutations: byte-length matches char-length.
    if line.len() < sal.len() || !line.is_char_boundary(sal.len()) {
        return None;
    }
    if !line[..sal.len()].eq_ignore_ascii_case(sal) {
        return None;
    }
    let rest = &line[sal.len()..];
    if rest.is_empty() {
        return None;
    }
    if let Some(after_comma) = rest.strip_prefix(',') {
        let trimmed = after_comma.trim_start();
        return (!trimmed.is_empty()).then_some((trimmed, true));
    }
    if rest.starts_with(char::is_whitespace) {
        return Some((rest.trim_start(), false));
    }
    None
}

/// Extracts the addressee clause from the text right after the salutation.
/// Requires a clear delimiter (end-of-line, `,`, `!`, `:`, `—`, `–`, or ` - `) so sentence
/// continuations like `"Hello world is my first program"` don't get misparsed.
fn extract_addressee_clause(rest: &str, comma_after_salutation: bool) -> Option<&str> {
    // If the entire line ends with `,`, `!`, or `:` (and has no sentence-ending period inside
    // outside honorifics/initials), it is a standalone greeting line like
    // `"Dan, Priya, and Sam,"` or `"Dr. Priya Shah,"`.
    let trimmed = rest.trim_end();
    if trimmed.ends_with([',', '!', ':']) {
        let without_end = trimmed.trim_end_matches([',', '!', ':']).trim_end();
        // Make sure it's short enough to be an addressee list, not a full sentence ("Hi, thanks for sending this!").
        if without_end.split_whitespace().count() <= 6 && !without_end.contains('?') {
            return Some(without_end);
        }
    }

    // Standalone short line with no punctuation at all: `"Hi Daniel"` or `"Hi Dan and Priya"`.
    if !trimmed.contains([',', '!', ':', ';', '?', '—', '–']) {
        let wc = trimmed.split_whitespace().count();
        if !comma_after_salutation && wc <= 3 && !trimmed.ends_with('.') {
            return Some(trimmed);
        }
        return None;
    }

    // Otherwise, take the prefix up to the first greeting delimiter (`,`, `!`, `:`, `—`, `–`, ` - `).
    // If there is a comma followed by `and <Name>,` / `& <Name>!`, handle `"Dan, Priya, and Sam, hope..."`
    // by scanning short name-like comma segments only when followed by `and`/`&`.
    let mut end = None;
    let chars: Vec<(usize, char)> = trimmed.char_indices().collect();
    for (idx, &(byte_pos, ch)) in chars.iter().enumerate() {
        if matches!(ch, ',' | '!' | ':' | '—' | '–') {
            end = Some(byte_pos);
            break;
        }
        if ch == '-' && idx > 0 && chars[idx - 1].1.is_whitespace() && chars.get(idx + 1).is_some_and(|(_, n)| n.is_whitespace()) {
            end = Some(byte_pos);
            break;
        }
    }
    let pos = end?;
    let head = trimmed[..pos].trim();
    if head.is_empty() || head.split_whitespace().count() > 4 {
        return None;
    }
    Some(head)
}

/// Splits an addressee clause like `"Dan, Priya, and Sam"` or `"Dan & Priya"` into parts.
fn split_addressees(clause: &str) -> Vec<String> {
    let mut parts = Vec::new();
    for comma_seg in clause.split(',') {
        let seg = comma_seg.trim();
        if seg.is_empty() {
            continue;
        }
        // Strip leading "and " / "& " from Oxford-comma segments (", and Sam").
        let seg = strip_leading_conjunction(seg);
        // Split on " and ", " & ", " + ", " / ".
        for sub in split_conjunctions(seg) {
            let s = sub.trim();
            if !s.is_empty() {
                parts.push(s.to_owned());
            }
        }
    }
    parts
}

fn strip_leading_conjunction(s: &str) -> &str {
    let t = s.trim_start();
    if let Some(r) = t.strip_prefix('&') {
        return r.trim_start();
    }
    // get, not a slice: a name may begin in the middle of these bytes ("né…", "王伟").
    if t.get(..3).is_some_and(|a| a.eq_ignore_ascii_case("and")) && t.as_bytes().get(3).is_some_and(u8::is_ascii_whitespace) {
        return t[4..].trim_start();
    }
    t
}

fn split_conjunctions(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let sep_len = if s[i..].starts_with(" & ") || s[i..].starts_with(" + ") || s[i..].starts_with(" / ") {
            Some(3)
        } else if s.get(i..i + 5).is_some_and(|a| a.eq_ignore_ascii_case(" and ")) {
            Some(5)
        } else {
            None
        };
        if let Some(len) = sep_len {
            out.push(&s[start..i]);
            i += len;
            start = i;
        } else {
            i += s[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out.push(&s[start..]);
    out
}

fn is_group_or_generic(folded: &str) -> bool {
    let s = folded.trim();
    if GROUP_OR_GENERIC.contains(&s) {
        return true;
    }
    if let Some(last) = s.split_whitespace().last()
        && s.split_whitespace().count() >= 2
        && GROUP_SUFFIXES.contains(&last)
    {
        return true;
    }
    false
}

/// Whether a word token looks like a person's name or initials (letters, apostrophe, hyphen, or
/// dots for initials like `J.R.`).
fn is_name_token(w: &str) -> bool {
    let alpha = w.chars().filter(|c| c.is_alphabetic()).count();
    alpha >= 1 && w.chars().all(|c| c.is_alphabetic() || matches!(c, '\'' | '’' | '-' | '.'))
}

/// Folds a name token to lowercase ASCII letters (stripping dots/apostrophes/hyphens for matching).
fn fold_name_token(w: &str) -> String {
    fold_diacritics(w).chars().filter(|c| c.is_ascii_alphabetic()).collect()
}

/// Parses a recipient token (`"Name <addr>"` or `"addr"`) into matching parts and whether it
/// clearly identifies a person.
fn parse_recipient(token: &str) -> RecipientId {
    let addr = address_of(token).trim();
    let local_raw = addr.split('@').next().unwrap_or("");
    let local_base = local_raw.split('+').next().unwrap_or(local_raw);
    let local_folded = fold_diacritics(local_base);
    let local_alpha: String = local_folded.chars().filter(|c| c.is_ascii_alphabetic()).collect();
    let local_parts: Vec<String> = local_folded
        .split(['.', '_', '-'])
        .map(|p| p.chars().filter(|c| c.is_ascii_alphabetic()).collect::<String>())
        .filter(|p| !p.is_empty())
        .collect();

    if let Some(dn) = display_name(token)
        && !dn.eq_ignore_ascii_case(addr)
        && !dn.contains('@')
    {
        let words: Vec<String> = dn
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | '/'))
            .map(fold_name_token)
            .filter(|w| !w.is_empty() && !HONORIFICS.contains(&w.as_str()))
            .collect();
        let all_role = words.is_empty() || words.iter().all(|w| ROLE_WORDS.contains(&w.as_str()));
        // A shop, a list or a team, by its name or its address ("Castell <hello@…>"): anyone may
        // read it.
        let shared = words.iter().chain(&local_parts).any(|w| ROLE_WORDS.contains(&w.as_str()));
        // A name in other letters can't be compared with how it's greeted.
        let foreign = fold_diacritics(&dn).chars().any(|c| c.is_alphabetic() && !c.is_ascii());
        // The name and the address agree on who it is ("Priya Shah <pshah@…>"); where they don't,
        // one of them may be someone else's, or a business's.
        let agrees = words.iter().filter(|w| w.len() >= 3).any(|w| local_alpha.contains(w.as_str()) || NICKNAME_GROUPS.iter().any(|g| g.contains(&w.as_str()) && g.iter().any(|v| v.len() >= 3 && local_alpha.contains(v))));
        let identifiable = !all_role && !shared && !foreign && agrees;
        return RecipientId { name_parts: words, local_alpha, local_parts, identifiable };
    }

    // A bare address never says for certain whose it is ("the.wilsons@", "blue.bird@"): its parts
    // are kept only to match a greeting.
    let raw_segs: Vec<&str> = local_base.split(['.', '_', '-']).filter(|s| !s.is_empty()).collect();
    let structured_name = raw_segs.len() >= 2
        && raw_segs.len() <= 3
        && raw_segs.iter().all(|s| s.chars().count() >= 2 && s.chars().all(|c| c.is_alphabetic()))
        && !local_parts.iter().any(|p| ROLE_WORDS.contains(&p.as_str()));

    RecipientId { name_parts: if structured_name { local_parts.clone() } else { Vec::new() }, local_alpha, local_parts, identifiable: false }
}

/// Whether a greeted name plausibly matches recipient `r`.
fn matches_recipient(greeted: &GreetedName, r: &RecipientId) -> bool {
    if greeted.words.len() == 1 {
        let g = &greeted.words[0];
        return matches_single_word(g, r);
    }
    // Several words: any of them is enough. People marry, and go by a name their mail doesn't.
    greeted.words.iter().any(|w| matches_single_word(w, r))
}

fn matches_single_word(g: &str, r: &RecipientId) -> bool {
    if g.is_empty() {
        return true;
    }

    // 1. Initials match:
    // - Single-letter greeting ("Hi D,") matches any name part or local part starting with 'd'.
    if g.len() == 1 {
        let ch = g.as_bytes()[0];
        if r.name_parts.iter().any(|p| p.as_bytes().first() == Some(&ch)) || r.local_parts.iter().any(|p| p.as_bytes().first() == Some(&ch)) {
            return true;
        }
        return false;
    }

    // - Multi-letter initials greeting ("Hi JR," / "Hi J.R.,") matches recipient's initials
    //   ("John Roberts" -> "jr") or start of local part.
    if g.len() == 2 && r.name_parts.len() >= 2 {
        let initials: String = r.name_parts.iter().filter_map(|p| p.chars().next()).collect();
        if initials.starts_with(g) || initials == g {
            return true;
        }
    }

    // 2. Match against recipient's name parts (and structured local segments).
    for part in r.name_parts.iter().chain(r.local_parts.iter()) {
        if word_matches_name_part(g, part) {
            return true;
        }
    }

    // 3. First name (or any of its nicknames) embedded inside the address local part
    //    (e.g. "Hi Daniel," -> `jdaniel99@example.com` or `dankim@example.com`).
    if g.len() >= 3 && r.local_alpha.contains(g) {
        return true;
    }
    for group in NICKNAME_GROUPS {
        if group.contains(&g) {
            for &variant in *group {
                if variant.len() >= 3 && r.local_alpha.contains(variant) {
                    return true;
                }
            }
        }
    }

    false
}

fn word_matches_name_part(g: &str, part: &str) -> bool {
    if part.is_empty() {
        return false;
    }
    // Exact match.
    if g == part {
        return true;
    }
    // Recipient uses a single-letter initial ("D. Kim" or "d.kim@acme.com") matching "Daniel".
    if part.len() == 1 && g.as_bytes().first() == part.as_bytes().first() {
        return true;
    }
    // Recipient uses a 2-letter monogram display name ("DK") matching "Daniel".
    if part.len() == 2 && g.as_bytes().first() == part.as_bytes().first() && part.chars().all(|c| c.is_ascii_alphabetic()) {
        // Only if the greeting isn't a different 2-letter name; single-initial match on first char.
        // Wait: avoid matching "Hi Daniel" to "Do" (real short surname like "Do" / "Li" / "Ng" / "Wu" / "Ma")!
        // Only treat 2-letter part as monogram if it has no vowels (e.g. "dk", "jr", "js", "pk").
        if !part.chars().any(|c| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y')) {
            return true;
        }
    }
    // Nickname / variant equivalence group.
    if same_nickname_group(g, part) {
        return true;
    }
    // Prefix match (min length 3, e.g. "Pri"/"Priya", "Alex"/"Aleksei", "Seb"/"Sebastien").
    let (short, long) = if g.len() <= part.len() { (g, part) } else { (part, g) };
    if short.len() >= 3 && long.starts_with(short) {
        return true;
    }
    // 1-edit spelling variant on longer names sharing the first letter (e.g. "Sara"/"Sarah",
    // "Eric"/"Erik", "Micheal"/"Michael"). Never matches 3-letter names like Tim/Tom or Dan/Don.
    if g.len() >= 4 && part.len() >= 4 && g.as_bytes()[0] == part.as_bytes()[0] && damerau_levenshtein(g, part) == 1 {
        return true;
    }
    false
}

fn same_nickname_group(a: &str, b: &str) -> bool {
    NICKNAME_GROUPS.iter().any(|group| group.contains(&a) && group.contains(&b))
}

/// Folds common Latin diacritics (both NFC precomposed and NFD combining marks) to lowercase ASCII.
pub fn fold_diacritics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        // Skip Unicode combining diacritical marks (NFD accents like `e\u{0301}`).
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        for lc in ch.to_lowercase() {
            match lc {
                'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' | 'ă' | 'ą' => out.push('a'),
                'æ' => out.push_str("ae"),
                'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => out.push('c'),
                'ð' | 'ď' | 'đ' => out.push('d'),
                'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => out.push('e'),
                'ĝ' | 'ğ' | 'ġ' | 'ģ' => out.push('g'),
                'ĥ' | 'ħ' => out.push('h'),
                'í' | 'ì' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => out.push('i'),
                'ĵ' => out.push('j'),
                'ķ' => out.push('k'),
                'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => out.push('l'),
                'ñ' | 'ń' | 'ņ' | 'ň' => out.push('n'),
                'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' | 'ŏ' | 'ő' => out.push('o'),
                'œ' => out.push_str("oe"),
                'ŕ' | 'ŗ' | 'ř' => out.push('r'),
                'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => out.push('s'),
                'ß' => out.push_str("ss"),
                'ţ' | 'ť' | 'ŧ' | 'ț' | 'þ' => out.push('t'),
                'ú' | 'ù' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => out.push('u'),
                'ŵ' => out.push('w'),
                'ý' | 'ÿ' | 'ŷ' => out.push('y'),
                'ź' | 'ż' | 'ž' => out.push('z'),
                other => out.push(other),
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 4. Near-miss recipient domain check
// ---------------------------------------------------------------------------

/// Major consumer mail provider domains whose label is distinctive enough for 1-edit typo
/// matching without false alarms on real words (e.g. we exclude short English words like
/// `live.com`, `mail.com`, `aol.com`, `hey.com`, `me.com` from fuzzy label matching, and only
/// check TLD typos for them).
const MAJOR_PROVIDERS: &[&str] = &[
    "gmail.com", "googlemail.com", "hotmail.com", "outlook.com", "icloud.com", "yahoo.com", "protonmail.com", "proton.me", "fastmail.com", "comcast.net", "verizon.net",
    "sbcglobal.net", "bellsouth.net", "earthlink.net",
];

/// Short/English-word provider domains where only TLD typos (`.con`, `.cmo`, etc.) are flagged.
const SHORT_PROVIDERS: &[&str] = &["aol.com", "live.com", "mail.com", "me.com", "mac.com", "msn.com", "hey.com", "gmx.com", "zoho.com", "ymail.com"];

/// Checks every recipient in `to`, `cc`, `bcc` for near-miss domains against common mail
/// providers and `known_domains` already present on the desktop side.
/// Returns `(address, typed_domain, suggested_domain)`.
pub fn check_domains(to: &[String], cc: &[String], bcc: &[String], known_domains: &[String]) -> Vec<(String, String, String)> {
    let known_reg: Vec<String> = known_domains.iter().map(|d| registrable(d)).filter(|d| !d.is_empty()).collect();
    let mut out = Vec::new();
    let mut seen_addr = Vec::new();

    for token in to.iter().chain(cc).chain(bcc) {
        let addr = address_of(token).trim();
        let lower_addr = addr.to_ascii_lowercase();
        if seen_addr.contains(&lower_addr) {
            continue;
        }
        seen_addr.push(lower_addr.clone());

        let Some((_, raw_domain)) = lower_addr.rsplit_once('@') else { continue };
        let domain = raw_domain.trim_end_matches('.');
        if domain.len() < 4 || !domain.contains('.') {
            continue;
        }
        let reg = registrable(domain);
        // Never flag an exact known provider domain or an exact known correspondent domain.
        if inbox_api::providers::by_domain(domain).is_some() || inbox_api::providers::by_domain(&reg).is_some() {
            continue;
        }
        if known_reg.iter().any(|k| k == &reg || k == domain) {
            continue;
        }

        if let Some(suggestion) = suggest_provider_domain(&reg).or_else(|| suggest_known_domain(&reg, &known_reg)) {
            out.push((addr.to_owned(), domain.to_owned(), suggestion));
        }
    }

    out
}

/// Checks if `reg` is a common typo of a major mail provider domain.
fn suggest_provider_domain(reg: &str) -> Option<String> {
    let (label, suffix) = split_domain(reg);
    if label.is_empty() || suffix.is_empty() {
        return None;
    }

    // 1. TLD typo on any major or short provider (e.g. `gmail.con`, `gmail.co`, `gmail.cm`,
    //    `aol.con`, `outlook.co`, `proton.em`).
    for &prov in MAJOR_PROVIDERS.iter().chain(SHORT_PROVIDERS) {
        let (pl, ps) = split_domain(prov);
        if label == pl && is_tld_typo(suffix, ps, true) {
            return Some(prov.to_owned());
        }
    }

    // 2. 1-edit label typo or look-alike skeleton on distinctive major providers
    //    (e.g. `gmial.com`, `gamil.com`, `hotmial.com`, `outlok.com`, `iclod.com`, `gmai1.com`).
    for &prov in MAJOR_PROVIDERS {
        let (pl, ps) = split_domain(prov);
        if suffix == ps && label != pl && (damerau_levenshtein(label, pl) == 1 || (pl.len() >= 5 && skeleton(label) == skeleton(pl))) {
            return Some(prov.to_owned());
        }
    }

    None
}

/// Checks if `reg` is one edit or look-alike skeleton away from a known correspondent's domain,
/// using the same conservative guardrails as `crates/inbox-engine/src/impostor.rs`.
fn suggest_known_domain(reg: &str, known_reg: &[String]) -> Option<String> {
    let (label, suffix) = split_domain(reg);
    if label.is_empty() || suffix.is_empty() {
        return None;
    }

    for k in known_reg {
        if k == reg {
            continue;
        }
        let (kl, ks) = split_domain(k);
        if kl.is_empty() || ks.is_empty() {
            continue;
        }
        // Never suggest a domain that itself looks like an imitation of the typed domain
        // (e.g. `paypa1.com` or `rnicrosoft.com` must never be suggested for `paypal.com` or
        // `microsoft.com`).
        if looks_imitation_of(kl, label) {
            continue;
        }
        // Invalid TLD typo of a known correspondent domain (`northstar.con` -> `northstar.com`).
        if label == kl && is_tld_typo(suffix, ks, false) {
            return Some(k.clone());
        }
        // Same suffix + distinctive label (>= 6 chars) + 1 Damerau-Levenshtein edit
        // (matches `inbox-engine/src/impostor.rs`), or look-alike skeleton (>= 5 chars).
        if suffix == ks && label != kl {
            if kl.chars().count() >= 6 && damerau_levenshtein(label, kl) == 1 {
                return Some(k.clone());
            }
            if kl.chars().count() >= 5 && skeleton(label) == skeleton(kl) {
                return Some(k.clone());
            }
        }
    }

    None
}

/// Whether `candidate` looks like an imitation/spoof compared to `typed` (contains a digit or
/// skeleton-mapped character/digraph that `typed` does not), so it must never be suggested as a
/// correction for `typed`.
fn looks_imitation_of(candidate: &str, typed: &str) -> bool {
    let has_digit = |s: &str| s.chars().any(|c| c.is_ascii_digit());
    let has_leet_punct = |s: &str| s.chars().any(|c| matches!(c, '|' | '@'));
    let has_non_ascii = |s: &str| !s.is_ascii();
    if has_digit(candidate) && !has_digit(typed) {
        return true;
    }
    if has_leet_punct(candidate) && !has_leet_punct(typed) {
        return true;
    }
    if has_non_ascii(candidate) && !has_non_ascii(typed) {
        return true;
    }
    if skeleton(candidate) == skeleton(typed) {
        for digraph in ["rn", "vv", "cl"] {
            if candidate.contains(digraph) && !typed.contains(digraph) {
                return true;
            }
        }
    }
    false
}

/// Whether `typed` is an unmistakable TLD typo of `expected`.
/// `allow_co`: `.co` is flagged for major `.com` webmail providers (`gmail.co`, `hotmail.co`),
/// never for arbitrary company domains where `.co` is a real TLD.
fn is_tld_typo(typed: &str, expected: &str, allow_co: bool) -> bool {
    if typed == expected {
        return false;
    }
    match expected {
        "com" => matches!(typed, "con" | "cmo" | "ocm" | "cm" | "om" | "cim" | "xom" | "vom" | "cpm" | "comm" | "coom") || (allow_co && typed == "co"),
        "net" => matches!(typed, "nte" | "ent" | "ner" | "met" | "ne" | "nett"),
        "org" => matches!(typed, "ogr" | "rog" | "orgg" | "or"),
        "me" => matches!(typed, "em" | "m" | "mee"),
        "edu" => matches!(typed, "eud" | "deu" | "ed"),
        _ => false,
    }
}

/// The domain's registrable part: `"a.b.example.co.uk"` -> `"example.co.uk"`, lower case.
/// Mirrors `crates/inbox-engine/src/impostor.rs::registrable`.
fn registrable(domain: &str) -> String {
    let labels: Vec<&str> = domain.trim().trim_end_matches('.').split('.').filter(|l| !l.is_empty()).collect();
    let n = labels.len();
    let two_level = n >= 3 && matches!(labels[n - 2], "co" | "com" | "org" | "net" | "ac" | "gov" | "ne" | "or") && labels[n - 1].len() == 2;
    let keep = if two_level { 3 } else { 2 };
    labels[n.saturating_sub(keep)..].join(".").to_ascii_lowercase()
}

fn split_domain(domain: &str) -> (&str, &str) {
    domain.split_once('.').unwrap_or((domain, ""))
}

/// Look-alike skeleton mirroring `crates/inbox-engine/src/impostor.rs::skeleton`.
fn skeleton(s: &str) -> String {
    s.to_ascii_lowercase()
        .chars()
        .map(|c| match c {
            '0' => 'o',
            '1' | '|' => 'l',
            '5' => 's',
            '3' => 'e',
            '@' => 'a',
            c => c,
        })
        .collect::<String>()
        .replace("rn", "m")
        .replace("vv", "w")
        .replace("cl", "d")
        .replace(['-', '_'], "")
}

/// Optimal string alignment Damerau-Levenshtein distance (adjacent swap counts as 1),
/// mirroring `crates/inbox-engine/src/impostor.rs::distance`.
fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = best;
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    // -----------------------------------------------------------------------
    // Placeholder tests
    // -----------------------------------------------------------------------

    #[test]
    fn placeholder_catches_snippet_fill_ins_and_common_leftovers() {
        assert_eq!(find_placeholders("Hi {first name},\n\nThanks!", ""), vec!["{first name}"]);
        assert_eq!(find_placeholders("Hi { first  name },", ""), vec!["{ first  name }"]);
        assert_eq!(find_placeholders("Hello {name},", ""), vec!["{name}"]);
        assert_eq!(find_placeholders("Hello { Name },", ""), vec!["{ Name }"]);
        assert_eq!(find_placeholders("Hi {{first_name}},", ""), vec!["{{first_name}}"]);
        assert_eq!(find_placeholders("Welcome to {{company.name}}!", ""), vec!["{{company.name}}"]);
        assert_eq!(find_placeholders("Dear [Name],\n\nPlease reply by [DATE].", ""), vec!["[Name]", "[DATE]"]);
        assert_eq!(find_placeholders("See [Insert link] for details.", ""), vec!["[Insert link]"]);
        assert_eq!(find_placeholders("Let's meet on {date} at {time}.", ""), vec!["{date}", "{time}"]);
        assert_eq!(find_placeholders("Total due: {amount}", ""), vec!["{amount}"]);
        assert_eq!(find_placeholders("Best,\n[Your Name]", ""), vec!["[Your Name]"]);
        assert_eq!(find_placeholders("[Your name] will meet you there.", ""), vec!["[Your name]"]);
        assert_eq!(find_placeholders("Hi there,", "Proposal for {{company}}"), vec!["{{company}}"]);
        assert_eq!(find_placeholders("Hi there,", "Note for {first name}"), vec!["{first name}"]);
    }

    #[test]
    fn placeholder_stays_silent_on_code_ordinary_brackets_and_quotes() {
        // Ordinary brackets
        assert!(find_placeholders("See [1] and [2] for references.", "").is_empty());
        assert!(find_placeholders("She wrote \"recieve [sic]\" in the note.", "").is_empty());
        assert!(find_placeholders("Here is the report [link] we discussed.", "").is_empty());
        assert!(find_placeholders("Details [redacted] for privacy [optional].", "").is_empty());
        assert!(find_placeholders("- [x] Done\n- [ ] Still open", "").is_empty());
        assert!(find_placeholders("See [Name](https://example.com) for bio.", "").is_empty());
        assert!(find_placeholders("See [DATE][1] in the table.", "").is_empty());
        assert!(find_placeholders("Subject tags should stay silent.", "[Project] Weekly update").is_empty());
        assert!(find_placeholders("He told [the manager] about it.", "").is_empty());

        // Inline and fenced code
        assert!(find_placeholders("Use `{first name}` in Aplos snippets.", "").is_empty());
        assert!(find_placeholders("Replace `[DATE]` and `{{first_name}}` before running.", "").is_empty());
        assert!(find_placeholders("Example:\n```rust\nlet s = format!(\"Hi {name}\");\nlet t = \"{{first_name}}\";\nlet d = \"[DATE]\";\n```\nThanks!", "").is_empty());
        assert!(find_placeholders("Example:\n~~~\nHi {first name}, due [DATE]\n~~~", "").is_empty());
        assert!(find_placeholders("Try running:\n\n    echo {name} [DATE] {{first_name}}\n\nLet me know.", "").is_empty());

        // Code-like lines without fences
        assert!(find_placeholders("let msg = format!(\"Hi {name}\");", "").is_empty());
        assert!(find_placeholders("{\"name\": \"Priya\"}", "").is_empty());
        assert!(find_placeholders("echo ${NAME} && echo ${DATE}", "").is_empty());
        assert!(find_placeholders("value = map[name]", "").is_empty());
        assert!(find_placeholders("Format string {0} and {1}.", "").is_empty());

        // Quoted text and forwarded blocks
        assert!(find_placeholders("Sounds good!\n\n> Hi {first name},\n> Due [DATE] for {{company}}.", "").is_empty());
        assert!(find_placeholders("Passing this along.\n\n---------- Forwarded message ----------\nHi {first name},\nDue [DATE].", "").is_empty());
    }

    // -----------------------------------------------------------------------
    // Greeting tests: 65+ cases, more than half must stay silent
    // -----------------------------------------------------------------------

    #[test]
    fn greeting_fires_on_clear_mismatches() {
        let priya = to(&["Priya Shah <priya.shah@example.com>"]);
        let cases: &[(&str, Vec<String>, &str)] = &[
            ("Hi Daniel,\n\nQuick update.", priya.clone(), "Daniel"),
            ("Hello Sarah,\n\nThanks for reaching out.", to(&["David Chen <david.chen@example.com>"]), "Sarah"),
            ("Hey Mike!\n\nCan we chat?", to(&["Elena Vance <elena@studio.example>"]), "Mike"),
            ("Dear Thomas,\n\nPlease review.", to(&["Maya Patel <maya.patel@example.com>"]), "Thomas"),
            ("Good morning Lucas,\n\nReady for 10?", to(&["Hannah Brooks <hannah@example.com>"]), "Lucas"),
            ("Good afternoon, Claire,\n\nFollowing up.", to(&["Owen Park <owen.park@example.com>"]), "Claire"),
            ("Good evening Marcus:\n\nNotes below.", to(&["Nadia Silva <nadia@example.com>"]), "Marcus"),
            ("Hi Daniel\n\nSounds good.", priya.clone(), "Daniel"),
            ("Hi Daniel, hope you're doing well.", priya.clone(), "Daniel"),
            ("Hi Dan and Elena,\n\nLet's sync.", priya.clone(), "Dan"),
            ("Dear Dr. Chen,\n\nSee below.", priya.clone(), "Dr. Chen"),
            ("Bonjour Sophie,\n\nMerci.", to(&["Liam Carter <liam.carter@example.com>"]), "Sophie"),
            ("Hola Mateo,\n\nTodo bien?", to(&["Claire Martin <claire@example.com>"]), "Mateo"),
            ("Hi Daniel — quick question.", priya.clone(), "Daniel"),
            ("Hi Elena Kim,\n\nNice to meet you.", priya.clone(), "Elena Kim"),
            ("Dear Auntie Rosa,\n\nHappy birthday!", priya.clone(), "Auntie Rosa"),
            ("Hi Tim,\n\nSee you Monday.", to(&["Tom Miller <tom.miller@example.com>"]), "Tim"),
            ("Hi Dan,\n\nThanks!", to(&["Don Reed <don.reed@example.com>"]), "Dan"),
            ("Hey Ben,\n\nGot it.", to(&["Ken Sato <ken.sato@example.com>"]), "Ben"),
            ("Hiya Rachel,\n\nFollowing up.", to(&["Victor Hugo <victor@example.com>"]), "Rachel"),
            ("Hallo Lukas,\n\nDanke!", to(&["Anna Weber <anna.weber@example.com>"]), "Lukas"),
        ];

        assert!(cases.len() >= 19, "expected at least 20 mismatch cases");
        for (body, recipients, expected) in cases {
            assert_eq!(check_greeting(body, recipients, &[], &[]), Some((*expected).to_owned()), "expected mismatch for body={body:?} to={recipients:?}");
        }
    }

    #[test]
    fn greeting_stays_silent_on_matches_nicknames_groups_and_uncertain_recipients() {
        let priya = to(&["Priya Shah <priya.shah@example.com>"]);
        // (body, to, cc)
        let silent_cases: &[(&str, Vec<String>, Vec<String>)] = &[
            // Exact and case-insensitive matches
            ("Hi Priya,\n\nSounds good.", priya.clone(), vec![]),
            ("hi priya,\n\nsounds good.", priya.clone(), vec![]),
            ("Dear Dr. Shah,\n\nThank you.", priya.clone(), vec![]),
            ("Hi Priya Shah,\n\nWelcome!", priya.clone(), vec![]),
            ("Hi Priya,\n\nSee below.", to(&["\"Shah, Priya\" <priya@example.com>"]), vec![]),
            // Nicknames (both directions)
            ("Hi Dan,\n\nChecking in.", to(&["Daniel Kim <daniel.kim@example.com>"]), vec![]),
            ("Hi Daniel,\n\nChecking in.", to(&["Dan Kim <dan@example.com>"]), vec![]),
            ("Hi Liz,\n\nHow are you?", to(&["Elizabeth Morgan <elizabeth@example.com>"]), vec![]),
            ("Hey Beth!\n\nThanks.", to(&["Elizabeth Morgan <elizabeth@example.com>"]), vec![]),
            ("Hi Bill,\n\nSee you soon.", to(&["William Grant <william.grant@example.com>"]), vec![]),
            ("Dear Bob,\n\nNotes attached.", to(&["Robert Cole <robert@example.com>"]), vec![]),
            ("Hi Peggy,\n\nThank you.", to(&["Margaret Stone <margaret@example.com>"]), vec![]),
            ("Hey Sasha,\n\nGood to catch up.", to(&["Alexander Petrov <alex@example.com>"]), vec![]),
            ("Hi Jack,\n\nQuick question.", to(&["John Miller <john.miller@example.com>"]), vec![]),
            ("Hi Ted,\n\nLooks great.", to(&["Edward Hayes <edward@example.com>"]), vec![]),
            ("Hi Kate,\n\nSee you at 3.", to(&["Katherine Wells <katherine@example.com>"]), vec![]),
            ("Hi Sara,\n\nAll set.", to(&["Sarah Lin <sarah.lin@example.com>"]), vec![]),
            ("Hi Steven,\n\nConfirmed.", to(&["Stephen Ross <stephen@example.com>"]), vec![]),
            ("Hi Pri,\n\nOn my way.", priya.clone(), vec![]),
            // Accents (NFC and NFD)
            ("Hi José,\n\nThanks!", to(&["Jose Alvarez <jose@example.com>"]), vec![]),
            ("Hi Renee,\n\nLooks good.", to(&["Renée Laurent <renee@example.com>"]), vec![]),
            ("Hi Soren,\n\nSee you then.", to(&["Søren Lind <soren@example.com>"]), vec![]),
            ("Hi Rene\u{0301}e,\n\nLooks good.", to(&["Renee Laurent <renee@example.com>"]), vec![]),
            ("Hi Francois,\n\nMerci.", to(&["François Moreau <francois@example.com>"]), vec![]),
            // Initials
            ("Hi JR,\n\nQuick note.", to(&["John Roberts <john.roberts@example.com>"]), vec![]),
            ("Hi J.R.,\n\nQuick note.", to(&["John Roberts <john.roberts@example.com>"]), vec![]),
            ("Hi D,\n\nGot it.", to(&["Daniel Kim <daniel@example.com>"]), vec![]),
            ("Hi Daniel,\n\nGot it.", to(&["D. Kim <d.kim@example.com>"]), vec![]),
            // First name or nickname inside the address
            ("Hi Daniel,\n\nQuick question.", to(&["daniel@example.com"]), vec![]),
            ("Hi Daniel,\n\nQuick question.", to(&["jdaniel99@example.com"]), vec![]),
            ("Hi Daniel,\n\nQuick question.", to(&["dankim@example.com"]), vec![]),
            // Cc recipient and multi-recipient matches
            ("Hi Daniel,\n\nLooping you in.", priya.clone(), to(&["Daniel Kim <daniel@example.com>"])),
            ("Hi Dan and Priya,\n\nLet's meet.", to(&["Daniel Kim <daniel@example.com>", "Priya Shah <priya@example.com>"]), vec![]),
            ("Hi Priya and team,\n\nUpdate below.", priya.clone(), vec![]),
            // Group & generic greetings
            ("Hi all,\n\nWeekly update.", priya.clone(), vec![]),
            ("Hi team,\n\nGreat work.", priya.clone(), vec![]),
            ("Hi both,\n\nDoes 2pm work?", priya.clone(), vec![]),
            ("Hello there,\n\nQuick question.", priya.clone(), vec![]),
            ("Dear Sir,\n\nPlease advise.", priya.clone(), vec![]),
            ("Dear Sir or Madam,\n\nTo whom it may concern.", priya.clone(), vec![]),
            ("Hi everyone,\n\nNotes below.", priya.clone(), vec![]),
            ("Hi folks,\n\nHappy Friday.", priya.clone(), vec![]),
            ("Hi Design team,\n\nFeedback below.", priya.clone(), vec![]),
            ("Hi Mom,\n\nCalling tonight.", priya.clone(), vec![]),
            // Non-name continuations, no greeting, or quoted greeting
            ("Hi, thanks for sending this over!", priya.clone(), vec![]),
            ("Hello!\n\nJust following up.", priya.clone(), vec![]),
            ("Sounds good, let's do Thursday.", priya.clone(), vec![]),
            ("Sounds good!\n\n> Hi Daniel,\n> Let me know.", priya.clone(), vec![]),
            // Recipients with no usable name and opaque/role addresses
            ("Hi Daniel,\n\nQuick update.", to(&["x99@example.com"]), vec![]),
            ("Hi Daniel,\n\nQuick update.", to(&["support@acme.example"]), vec![]),
            ("Hi Daniel,\n\nQuick update.", to(&["bluebird@gmail.com"]), vec![]),
            ("Hi Daniel,\n\nQuick update.", to(&["Acme Support <help@acme.example>"]), vec![]),
            ("Hi Daniel,\n\nQuick update.", to(&["Priya Shah <priya@example.com>", "k7x9@example.com"]), vec![]),
            // Placeholder in greeting (handled by placeholder check, not greeting mismatch)
            ("Hi {first name},\n\nWelcome!", priya.clone(), vec![]),
        ];

        assert!(silent_cases.len() >= 45, "expected well over half of greeting cases to stay silent");
        for (body, recipients, cc) in silent_cases {
            assert_eq!(check_greeting(body, recipients, cc, &[]), None, "expected silence for body={body:?} to={recipients:?} cc={cc:?}");
        }
    }

    // -----------------------------------------------------------------------
    // Near-miss domain tests
    // -----------------------------------------------------------------------

    #[test]
    fn domain_catches_common_provider_typos_and_known_correspondent_typos() {
        let known = to(&["fieldnote.example", "postbox.example", "northstar.com", "chase.com"]);

        let typos = [
            ("priya@gmial.com", "gmail.com"),
            ("priya@gamil.com", "gmail.com"),
            ("priya@gmal.com", "gmail.com"),
            ("priya@gmaill.com", "gmail.com"),
            ("priya@gmail.con", "gmail.com"),
            ("priya@gmail.co", "gmail.com"),
            ("priya@gmai1.com", "gmail.com"),
            ("priya@hotmial.com", "hotmail.com"),
            ("priya@outlok.com", "outlook.com"),
            ("priya@iclod.com", "icloud.com"),
            ("priya@yaho.com", "yahoo.com"),
            ("priya@protonmial.com", "protonmail.com"),
            ("priya@fastmial.com", "fastmail.com"),
            ("priya@aol.con", "aol.com"),
            ("priya@feildnote.example", "fieldnote.example"),
            ("priya@p0stbox.example", "postbox.example"),
            ("priya@northstr.com", "northstar.com"),
            ("priya@northstar.con", "northstar.com"),
        ];

        for (addr, expected) in typos {
            let hits = check_domains(&[addr.to_owned()], &[], &[], &known);
            assert_eq!(hits.len(), 1, "expected 1 typo for {addr}");
            assert_eq!(hits[0].2, expected, "wrong suggestion for {addr}");
        }
    }

    #[test]
    fn domain_stays_silent_on_valid_and_unrelated_domains() {
        let known = to(&["fieldnote.example", "northstar.com", "chase.com", "acme.com"]);
        let clean = [
            "priya@gmail.com",
            "priya@outlook.com",
            "priya@icloud.com",
            "priya@yahoo.com",
            "priya@yahoo.co.uk",
            "priya@fastmail.com",
            "priya@proton.me",
            "priya@live.com",
            "priya@love.com", // 1 edit from live.com — real word, must stay silent
            "priya@main.com", // 1 edit from mail.com — real word, must stay silent
            "priya@all.com",  // 1 edit from aol.com — real word, must stay silent
            "priya@key.com",  // 1 edit from hey.com — real word, must stay silent
            "priya@fieldnote.example",
            "priya@mail.fieldnote.example",
            "priya@chose.com", // short known label chase.com (< 6 chars), must stay silent
            "priya@acme.co",   // real .co TLD for company domain, must stay silent
            "priya@acme.org",
        ];

        for addr in clean {
            let hits = check_domains(&[addr.to_owned()], &[], &[], &known);
            assert!(hits.is_empty(), "expected no warning for {addr}, got {hits:?}");
        }
    }

    #[test]
    fn domain_real_providers_one_edit_from_major_stay_silent() {
        let providers = [
            "mail.com",
            "ymail.com",
            "email.com",
            "gmx.com",
            "me.com",
            "live.com",
            "hotmail.co.uk",
            "hotmail.fr",
            "outlook.fr",
            "yahoo.co.uk",
            "proton.me",
            "pm.me",
            "aol.com",
            "hey.com",
            "fastmail.fm",
        ];
        for domain in providers {
            let addr = format!("alex@{domain}");
            let hits = check_domains(&[addr.clone()], &[], &[], &[]);
            assert!(hits.is_empty(), "real provider {addr} must stay silent, got {hits:?}");
        }
    }

    #[test]
    fn domain_never_suggests_imitation_domain_paypal_both_directions() {
        // Direction 1: even if `paypa1.com` somehow appeared in known_domains, typing `paypal.com`
        // must NEVER suggest `paypa1.com` (never steer the user to an imitation).
        let hits = check_domains(&["bob@paypal.com".to_owned()], &[], &[], &to(&["paypa1.com"]));
        assert!(hits.is_empty(), "must never suggest paypa1.com for paypal.com, got {hits:?}");

        // Same for confusable digraph imitations like `rnicrosoft.com`.
        let hits = check_domains(&["bob@microsoft.com".to_owned()], &[], &[], &to(&["rnicrosoft.com"]));
        assert!(hits.is_empty(), "must never suggest rnicrosoft.com for microsoft.com, got {hits:?}");

        // Direction 2: when `paypal.com` is a real known domain the user writes to, typing
        // `bob@paypa1.com` DOES warn and suggest `paypal.com`.
        let hits = check_domains(&["bob@paypa1.com".to_owned()], &[], &[], &to(&["paypal.com"]));
        assert_eq!(hits, vec![("bob@paypa1.com".to_owned(), "paypa1.com".to_owned(), "paypal.com".to_owned())]);
    }

    #[test]
    fn a_file_said_to_be_missing_isnt_asked_about() {
        for body in [
            "Two invoices came, but there wasn't a stub attached.",
            "I haven't attached it yet, tell me which form you need.",
            "There's no attachment this time, everything is below.",
            "Ich habe die Datei nicht noch einmal angehängt.",
            "Ik heb de factuur hier niet opnieuw bijgevoegd.",
            "Je n'ai pas mis la pièce jointe.",
            "Esta vez no adjunto nada.",
            "文件放在共享盘里，就不发附件了。",
            "今回はファイルを添付していません。",
            "이번에는 파일을 첨부하지 않았어요.",
        ] {
            assert!(!mentions_attachment(body), "{body}");
        }
        for body in [
            "I haven't heard back. Attached is the invoice again.",
            "Sorry, I forgot to attach the invoice. Here it is.",
            "Not a rush, but the report is attached.",
            "Não esqueça: o contrato está no anexo.",
            "No anexo segue o contrato.",
            "不好意思，附件是合同。",
            "資料を添付しましたのでご確認ください。",
            "파일을 첨부합니다.",
            "There was no stub attached to the last one, so I have attached the list.",
        ] {
            assert!(mentions_attachment(body), "{body}");
        }
    }

    #[test]
    fn brackets_over_words_are_a_heading_and_stacked_ones_are_gaps() {
        assert!(find_placeholders("Hi all,\n\n[Summary]\nThe site was slow for ten minutes.\n\n[Your car]\n- Firewood\n- Eggs", "").is_empty());
        assert_eq!(find_placeholders("Thanks,\n[Your Name]\nHarbor Ltd", ""), vec!["[Your Name]"]);
        assert_eq!(find_placeholders("Send it to:\n[Company]\n[Address]\n", "").len(), 2);
        assert_eq!(find_placeholders("Dear Ana,\n\n[Insert details]\nBest,\nTom", "").len(), 1);
        assert_eq!(find_placeholders("Kind regards,\n[Your title]\nHarbor Ltd", "").len(), 1);
    }

    /// Ordinary mail, whole, as someone would send it: none of it asks anything. A check that nags
    /// on good mail is switched off within a week, and then catches nothing.
    #[test]
    fn ordinary_mail_is_never_questioned() {
        let mira = "Mira Castell <mira.castell@example.com>";
        let cases: &[(&str, &str)] = &[
            // Whom it greets.
            (mira, "Dear all,\n\nThe minutes are below."),
            (mira, "Dear All,\n\nThe minutes are below."),
            ("Karen Wilson <karen.wilson@example.com>", "Hi Mum,\n\nHome by six."),
            ("Karen Wilson <karen.wilson@example.com>", "Hi Daniel's mum,\n\nIs he coming to the party?"),
            (mira, "Hi Tom and Mira,\n\nLovely to see you both."),
            ("Castell Bakehouse <hello@castell.example>", "Hi Mira,\n\nTwo loaves for Saturday, please."),
            ("Castell Bakehouse <orders@castell.example>", "Hi Tom,\n\nTwo loaves for Saturday, please."),
            ("Building Manager <manager@tower.example>", "Hi Rosa,\n\nThe lift is stuck again."),
            ("Front Reception <reception@clinic.example>", "Dear Sophie,\n\nThank you for your help."),
            ("All Owners <owners@tower.example>", "Dear Owners,\n\nThe meeting is on Monday."),
            ("Maple Street Neighbours <maple-street@lists.example>", "Hi Ana,\n\nThe skip has gone."),
            ("the.wilsons@example.com", "Hi Karen,\n\nSee you at seven."),
            ("blue.bird@example.com", "Hi Sam,\n\nSee you at seven."),
            ("Wei Wang <wei.wang@example.com>", "Hi 王伟,\n\nSee you at seven."),
            ("王伟 <w.wang@example.com>", "Hi David,\n\nSee you at seven."),
            ("Анна Петрова <anna.petrova@example.com>", "Hi Anya,\n\nSee you at seven."),
            ("Anna Nowak <anna.nowak@example.com>", "Cześć Aniu,\n\nDo zobaczenia."),
            ("Thomas Weber <thomas.weber@example.com>", "Hallo Herr Weber,\n\nvielen Dank für Ihre Nachricht."),
            ("Claire Moreau <claire.moreau@example.com>", "Bonjour Madame,\n\nMerci pour votre réponse."),
            (mira, "Hola a todos,\n\nNos vemos el lunes."),
            (mira, "Buongiorno a tutti,\n\nci vediamo lunedì."),
            (mira, "hey running late"),
            (mira, "Hey, Quick one: are we still on?"),
            (mira, "Hey Happy birthday!"),
            (mira, "Hi Merry Christmas!"),
            (mira, "Hello from Lisbon!"),
            ("Jo Castell <jo.castell@example.com>", "Dear Auntie Jo,\n\nThank you for the scarf."),
            ("Mira Kim <mira.kim@example.com>", "Hi Mira Castell,\n\nCongratulations on the wedding!"),
            (mira, "Dear Valued Customer,\n\nWe're closed on Friday."),
            (mira, "Hi Everyone at Castell,\n\nThank you."),
            // Files.
            (mira, "Hi Mira,\n\nThanks for the attachment! Looks great."),
            (mira, "I can't open the attachment, could you send it again?"),
            (mira, "The invoice you attached is for the wrong month."),
            (mira, "Free trial, no strings attached."),
            (mira, "The shed attached to the house needs a new roof, and I've grown attached to it."),
            (mira, "The flat has a fully enclosed garden."),
            // Brackets.
            (mira, "[1] see below\n\nThe rest is as we said.\n\n[1] https://x.example/a"),
            (mira, "Agenda\n[Client] Call moved to 3\n- [Design] New logo\n[Venue] Still open"),
            (mira, "Room: [TBD]\nSpeaker: [TBC]"),
            (mira, "She wrote \"their [sic] coming\" [emphasis mine]."),
            (mira, "- [ ] Milk\n- [x] Eggs"),
            // Addresses.
            ("Sam Lee <sam.lee@mail.com>", "Hi Sam,\n\nSee you at seven."),
            ("Sam Lee <sam.lee@northstar.co>", "Hi Sam,\n\nSee you at seven."),
        ];
        assert!(cases.len() >= 40);
        let known = to(&["northstar.com", "castell.example"]);
        let mut asked = Vec::new();
        for (recipient, body) in cases {
            let issues = check(&Input { to: &to(&[recipient]), cc: &[], bcc: &[], subject: "Saturday", body, signature: "", has_attachments: false, fresh: true, forward: false, known_domains: &known, extra: true });
            if !issues.is_empty() {
                asked.push(format!("{recipient} | {body:?} -> {issues:?}"));
            }
        }
        assert!(asked.is_empty(), "{} ordinary messages were questioned:\n{}", asked.len(), asked.join("\n"));
    }

    /// Send must never stop on the words themselves, whatever letters they're in.
    #[test]
    fn no_text_stops_send() {
        let names = ["王伟", "Rene\u{301}e", "Renée", "Анна", "أحمد", "नेहा", "김민준", "Þór", "İpek", "👩‍👩‍👧", "é", "\u{301}", "a\u{301}nd", "José & 王伟", "Anna and Þór", "and王", "{王}", "[伟]", "{{é", "`é", "ﬁona"];
        let bodies = ["Hi N,\n\nSee you.", "Hi N", "hi N and N,", "Dear N, N & N — hello", "N", "Good morning N!", "Hi, N: attached to N", "- [N] N {N} {{N}}", "```\nN\n```\nHi N", "    N\n> N\n-- \nN"];
        for n in names {
            for b in bodies {
                let body = b.replace('N', n);
                for at in (0..=body.len()).filter(|&i| body.is_char_boundary(i)) {
                    let _ = check(&Input { to: &to(&["Priya Shah <priya.shah@gmial.com>", n, "王伟 <é@伟.example>", "@", "é@"]), cc: &[], bcc: &[], subject: n, body: &body[..at], signature: "", has_attachments: false, fresh: true, forward: false, known_domains: &to(&["é.example", "伟"]), extra: true });
                }
            }
        }
    }

    #[test]
    fn a_reply_is_never_asked_about_its_greeting() {
        let recipients = to(&["Lawrence Chen <lawrence.chen@example.com>"]);
        let mail = |fresh| check(&Input { to: &recipients, cc: &[], bcc: &[], subject: "Re: Saturday", body: "Hi Kit,\n\nSee you at seven.", signature: "", has_attachments: false, fresh, forward: false, known_domains: &[], extra: true });
        assert!(mail(false).is_empty());
        assert_eq!(mail(true), vec![Issue::GreetingMismatch { greeted: "Kit".to_owned() }], "a new message is, once");
    }

    #[test]
    fn a_file_really_promised_is_still_asked_about() {
        for body in ["The deck is attached.", "I've attached the deck.", "It's attached to this email.", "Please find enclosed the form.", "Thanks for the attachment. Mine is attached too.", "Sorry, forgot to attach it. Here it is."] {
            assert!(mentions_attachment(body), "{body}");
        }
    }

    #[test]
    fn a_reply_that_says_nothing_is_asked_about_and_a_forward_isnt() {
        let sig = "\n\n-- \nJordan Ellis\nFieldnote";
        let mail = |body: &str, has_attachments, fresh| check(&Input { to: &to(&["Priya Shah <priya@example.com>"]), cc: &[], bcc: &[], subject: "Re: Lunch", body, signature: sig, has_attachments, fresh, forward: false, known_domains: &[], extra: true });
        for body in ["", "  \n\n", sig, "\n\n> Are you coming on Friday?\n> Priya"] {
            assert_eq!(mail(body, false, false), vec![Issue::EmptyReply], "{body:?}");
            assert!(mail(body, true, false).is_empty(), "a file says something: {body:?}");
            assert!(mail(body, false, true).is_empty(), "a new message or a forward: {body:?}");
        }
        for body in ["Yes", "👍", "ok\n\n-- \nJordan Ellis\nFieldnote", "> Friday?\nYes!"] {
            assert!(mail(body, false, false).is_empty(), "{body:?}");
        }
    }

    #[test]
    fn a_blank_message_is_asked_about_once_and_as_what_it_is() {
        let mail = |subject: &str, body: &str, has_attachments, forward| check(&Input { to: &to(&["Priya Shah <priya@example.com>"]), cc: &[], bcc: &[], subject, body, signature: "\n\n-- \nJordan", has_attachments, fresh: true, forward, known_domains: &[], extra: true });
        assert_eq!(mail(" ", "\n\n-- \nJordan", false, false), vec![Issue::EmptyMessage]);
        // A file, or what is forwarded, says something: then only the subject is missing.
        assert_eq!(mail("", "", true, false), vec![Issue::NoSubject]);
        assert_eq!(mail("", "", false, true), vec![Issue::NoSubject]);
        assert_eq!(mail("Fwd: ", "", false, true), vec![Issue::NoSubject]);
        assert!(mail("Fwd: Lunch", "", false, true).is_empty());
        assert_eq!(mail("", "See you at seven.", false, false), vec![Issue::NoSubject]);
        assert!(mail("Running late, sorry", "", false, false).is_empty(), "the subject says it all");
    }

    #[test]
    fn with_the_extra_checks_off_only_a_file_or_a_subject_is_asked_about() {
        let mail = |subject, body| check(&Input { to: &to(&["Priya Shah <priya@gmial.com>"]), cc: &[], bcc: &[], subject, body, signature: "", has_attachments: false, fresh: true, forward: false, known_domains: &[], extra: false });
        assert!(mail("Hello", "Hi Daniel,\n\nNotes for {company} and [Client].").is_empty());
        assert_eq!(mail("", "Hi Daniel,\n\nThe deck for {company} is attached."), vec![Issue::MissingAttachment, Issue::NoSubject]);
    }

    #[test]
    fn combined_check_reports_multiple_issues_together() {
        let recipients = to(&["Priya Shah <priya@gmial.com>"]);
        let issues = check(&Input {
            to: &recipients,
            cc: &[],
            bcc: &[],
            subject: "",
            body: "Hi Daniel,\n\nPlease see the attached deck for {company}.",
            signature: "",
            has_attachments: false,
            fresh: true, forward: false,
            known_domains: &[],
            extra: true,
        });

        assert_eq!(
            issues,
            vec![
                Issue::MissingAttachment,
                Issue::UnfilledPlaceholder(vec!["{company}".to_owned()]),
                Issue::GreetingMismatch { greeted: "Daniel".to_owned() },
                Issue::NearMissDomain { address: "priya@gmial.com".to_owned(), domain: "gmial.com".to_owned(), suggestion: "gmail.com".to_owned() },
                Issue::NoSubject,
            ]
        );
    }

    #[test]
    fn signature_is_excluded_from_checks() {
        let recipients = to(&["Priya Shah <priya.shah@example.com>"]);
        let issues = check(&Input {
            to: &recipients,
            cc: &[],
            bcc: &[],
            subject: "Hello",
            body: "Hi Priya,\n\nLooks good.\n\n-- \nSent with {template}",
            signature: "\n\n-- \nSent with {template}",
            has_attachments: false,
            fresh: true, forward: false,
            known_domains: &[],
            extra: true,
        });
        assert!(issues.is_empty(), "expected untouched signature to be ignored, got {issues:?}");
    }

    #[test]
    fn words_formats_single_and_combined_asks_plainly() {
        let (shown, spoken) = crate::words::send_check(&[Issue::UnfilledPlaceholder(vec!["{first name}".to_owned()])]);
        assert!(shown.starts_with("“{first name}” looks unfilled."));
        assert!(spoken.starts_with("“{first name}” looks unfilled."));

        let (shown, _) = crate::words::send_check(&[Issue::UnfilledPlaceholder(vec!["{first name}".to_owned(), "[DATE]".to_owned()])]);
        assert!(shown.starts_with("“{first name}” and “[DATE]” look unfilled."));

        let (shown, _) = crate::words::send_check(&[Issue::GreetingMismatch { greeted: "Daniel".to_owned() }]);
        assert!(shown.starts_with("Your greeting says “Daniel”, who isn't a recipient."));

        let (shown, _) = crate::words::send_check(&[Issue::NearMissDomain { address: "priya@gmial.com".to_owned(), domain: "gmial.com".to_owned(), suggestion: "gmail.com".to_owned() }]);
        assert!(shown.starts_with("“priya@gmial.com” looks like a typo for gmail.com."));

        let (shown, _) = crate::words::send_check(&[
            Issue::MissingAttachment,
            Issue::UnfilledPlaceholder(vec!["{company}".to_owned()]),
            Issue::GreetingMismatch { greeted: "Daniel".to_owned() },
        ]);
        assert!(shown.contains("You mention an attachment, but nothing is attached."));
        assert!(shown.contains("“{company}” looks unfilled."));
        assert!(shown.contains("Your greeting says “Daniel”, who isn't a recipient."));
        assert!(shown.contains("attaches a file;"));
    }

    #[test]
    fn editing_away_problems_clears_ask_on_composer() {
        let mut c = crate::compose::Composer::new(None);
        c.extra_checks = true;
        c.load(crate::compose::Draft {
            went: false,
            id: "d1".into(),
            account: "work".into(),
            server: inbox_api::DraftServer::Local,
            other: None,
            account_words: None,
            mode: crate::compose::Mode::New,
            thread: None,
            revision: 1,
            fields: crate::compose::Fields {
                to: vec!["Priya Shah <priya@gmial.com>".into()],
                subject: "Hello".into(),
                body: "Hi Daniel,\n\nNotes for {company}.".into(),
                ..crate::compose::Fields::default()
            },
            engine: false,
            parent: None,
            begun_in: None,
            answers: None,
        });

        let issues = c.check_send(&[]);
        assert_eq!(issues.len(), 3);
        let (visual, _) = crate::words::send_check(&issues);
        c.asked_checks = issues;
        c.showing_send_check = true;
        c.line = Some((visual, false));

        // Fixing only the placeholder updates the ask to the remaining two issues.
        c.body.replace_text("Hi Daniel,\n\nNotes for Acme.");
        c.edited(crate::compose::Field::Body);
        assert!(c.showing_send_check);
        assert_eq!(c.asked_checks.len(), 2);
        assert!(!c.line.as_ref().unwrap().0.contains("{company}"));
        assert!(c.line.as_ref().unwrap().0.contains("Daniel"));

        // Fixing the greeting updates the ask to just the typo.
        c.body.replace_text("Hi Priya,\n\nNotes for Acme.");
        c.edited(crate::compose::Field::Body);
        assert!(c.showing_send_check);
        assert_eq!(c.asked_checks.len(), 1);
        assert!(c.line.as_ref().unwrap().0.contains("gmial.com"));

        // Removing the typo recipient and picking the right address clears the ask completely.
        c.remove_token(crate::compose::Field::To, 0);
        c.pick(crate::compose::Field::To, "Priya Shah <priya@gmail.com>".into());
        assert!(!c.showing_send_check);
        assert!(c.asked_checks.is_empty());
        assert!(c.line.is_none());
    }
}
