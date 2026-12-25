//! A message's text read for the reader: what the person wrote, set as paragraphs with live
//! links, and what folds behind one quiet control: the quoted history under a reply ("On …
//! wrote:" and what follows, a trailing run of "> " lines, an Outlook "From: / Sent:" block), a
//! signature after "-- ", and a legal notice at the end. Nothing else ever folds: a quote the
//! person answers line by line stays where it is, set as a quote, and when there's any doubt the
//! text shows whole. Forwarded headers ("---------- Forwarded message ---------" and its From,
//! Date, Subject, To lines) become one line naming who it came from.
//!
//! [`trim_html`] cuts the same history from a reply's HTML where the sender's mail program
//! marked it (Gmail's quote, Apple Mail's cited blockquote, Outlook's reply header), and only
//! when the HTML's text ends where the person's own text does.

use std::ops::Range;

/// What a run of lines is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    /// "On Tue, 24 Nov … wrote:" over the quote it introduces.
    Attribution,
    /// A forwarded message's headers, said as one line.
    Forward,
    /// Lines whose spacing is their meaning (a table, a diagram, code, aligned columns): set in
    /// a fixed-width face, never reflowed.
    Pre,
    /// Code, in machine mail or between Markdown fences: fixed-width, a step down, never
    /// reflowed (`machine::structure`).
    Code,
    /// A Markdown heading's words, set as weight.
    Heading,
    /// A list item: its marker ("•", "3."), a NUL, then its words (`machine::structure`).
    Item,
    /// A Google Drive/Docs/Sheets/Slides link on its own line(s): `title\0url\0service`.
    DriveFile,
}

/// Consecutive lines at one quote level, blank lines between them kept as paragraph breaks.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub level: u8,
    pub kind: Kind,
    pub text: String,
}

/// What a message's folded part mostly is, for the control's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fold {
    Quote,
    Signature,
    Notice,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Split {
    /// What the person wrote.
    pub shown: Vec<Block>,
    /// What folds, and what it is (None: nothing does).
    pub fold: Option<Fold>,
    pub folded: Vec<Block>,
    /// Link references a converter left at the end ("[1]: https://…"), by label.
    pub refs: Vec<(String, String)>,
    /// The person's own text as one string of letters and digits, up to where the quoted history
    /// starts (a signature included): how [`trim_html`] checks that a cut loses nothing else.
    pub own: String,
    /// How many of `folded`'s blocks come before the quoted history: the person's signature or
    /// notice over it, which fold with it but are theirs, not the earlier messages'.
    pub history_at: usize,
}

impl Split {
    /// Whether the fold holds quoted history (not only a signature or a notice).
    pub fn history(&self) -> bool {
        self.fold == Some(Fold::Quote)
    }
}

struct Line {
    level: u8,
    text: String,
    /// The line ended in a space: format=flowed's soft break, joined to the next.
    soft: bool,
}

impl Line {
    fn blank(&self) -> bool {
        self.text.trim().is_empty()
    }
    fn t(&self) -> &str {
        self.text.trim()
    }
}

fn lines(text: &str) -> Vec<Line> {
    // CRLF, and a bare CR, end lines too.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    text.split('\n')
        .map(|raw| {
            // format=flowed ends a wrapped line with exactly one space, on a line of some length;
            // a run of trailing spaces is only untidiness.
            let bare = raw.trim_end_matches('\r');
            let soft = bare.ends_with(' ') && !bare.ends_with("  ") && bare.trim() != "--" && bare.trim().chars().count() >= 30;
            let raw = raw.trim_end_matches(['\r', ' ', '\t', '\u{a0}']).trim_start_matches('\u{feff}');
            let mut level = 0u8;
            let mut rest = raw;
            loop {
                let t = rest.trim_start_matches(' ');
                // At most three spaces before the first marker, as Markdown allows.
                if level == 0 && rest.len() - t.len() > 3 {
                    break;
                }
                match t.strip_prefix('>') {
                    Some(r) => {
                        level = level.saturating_add(1);
                        rest = r;
                    }
                    None => break,
                }
            }
            let text = if level > 0 { rest.strip_prefix(' ').unwrap_or(rest) } else { raw };
            let text = text.trim_start_matches('\u{feff}');
            Line { level, text: if text.trim().is_empty() { String::new() } else { text.to_owned() }, soft }
        })
        .collect()
}

const WROTE: [&str; 10] = ["wrote:", "writes:", "a écrit :", "a écrit:", "schrieb:", "escribió:", "ha scritto:", "escreveu:", "schreef:", "skrev:"];

fn has_digit(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_digit())
}

fn wrote(s: &str) -> bool {
    // Thunderbird in German puts the name last: "Am 02.03.26 um 09:14 schrieb Ana Ruiz:".
    WROTE.iter().any(|w| s.ends_with(w)) || (s.starts_with("Am ") && s.contains(" schrieb ") && s.ends_with(':') && has_time(s))
}

/// "On … wrote:" starting at line i (level 0), over one to three lines: how many lines it takes.
fn attribution(ls: &[Line], i: usize) -> Option<usize> {
    let l = &ls[i];
    if l.level != 0 || l.blank() {
        return None;
    }
    let first = l.t();
    let opens = ["On ", "Le ", "Am ", "El ", "Il ", "Em ", "Op ", "Den "].iter().any(|p| first.starts_with(p));
    let mut joined = String::new();
    for n in 0..3 {
        let x = ls.get(i + n)?;
        if x.level != 0 || x.blank() {
            return None;
        }
        if n > 0 {
            joined.push(' ');
        }
        joined.push_str(x.t());
        if joined.chars().count() > 320 {
            return None;
        }
        if wrote(&joined) {
            let evidence = has_digit(&joined) && (opens || joined.contains('@'));
            return evidence.then_some(n + 1);
        }
        // Only a line that opens like an attribution wraps onto the next.
        if !opens {
            return None;
        }
    }
    None
}

fn header_field(s: &str) -> Option<&'static str> {
    // Outlook's header block in the languages it writes it in (Spanish, Italian, Dutch,
    // Portuguese, Swedish, Danish, Polish, Japanese, Chinese, Russian besides these).
    const MORE: [(&str, &str); 38] = [
        ("À:", "to"), ("De :", "from"),
        ("Enviado el:", "date"), ("Enviado:", "date"), ("Para:", "to"), ("Asunto:", "subject"),
        ("Da:", "from"), ("Inviato:", "date"), ("A:", "to"), ("Oggetto:", "subject"),
        ("Verzonden:", "date"), ("Aan:", "to"), ("Onderwerp:", "subject"),
        ("Enviada em:", "date"), ("Assunto:", "subject"),
        ("Från:", "from"), ("Skickat:", "date"), ("Till:", "to"), ("Ämne:", "subject"),
        ("Fra:", "from"), ("Sendt:", "date"), ("Til:", "to"), ("Emne:", "subject"),
        ("Od:", "from"), ("Wysłane:", "date"), ("Do:", "to"), ("Temat:", "subject"),
        ("差出人:", "from"), ("送信日時:", "date"), ("宛先:", "to"), ("件名:", "subject"),
        ("发件人:", "from"), ("发送时间:", "date"), ("收件人:", "to"), ("主题:", "subject"),
        ("От:", "from"), ("Отправлено:", "date"), ("Кому:", "to"),
    ];
    let names: [(&str, &'static str); 19] = [
        ("From:", "from"),
        ("De:", "from"),
        ("Von:", "from"),
        ("Van:", "from"),
        ("Sent:", "date"),
        ("Date:", "date"),
        ("Envoyé :", "date"),
        ("Envoyé:", "date"),
        ("Gesendet:", "date"),
        ("Datum:", "date"),
        ("To:", "to"),
        ("À :", "to"),
        ("An:", "to"),
        ("Cc:", "cc"),
        ("Subject:", "subject"),
        ("Objet :", "subject"),
        ("Objet:", "subject"),
        ("Betreff:", "subject"),
        ("Reply-To:", "subject"),
    ];
    let s = s.trim_start_matches('*');
    let s: std::borrow::Cow<str> = if s.contains('：') { s.replace('：', ":").into() } else { s.into() };
    let found = names.iter().find(|(n, _)| s.starts_with(n) && s.len() > n.len()).map(|(_, k)| *k);
    found.or_else(|| MORE.iter().chain([("Тема:", "subject")].iter()).find(|(n, _)| s.starts_with(n) && s.len() > n.len()).map(|(_, k)| *k))
}

/// "09:14": a time, as an attribution's date has.
fn has_time(s: &str) -> bool {
    let c: Vec<char> = s.chars().collect();
    c.windows(4).any(|w| w[0].is_ascii_digit() && w[1] == ':' && w[2].is_ascii_digit() && w[3].is_ascii_digit())
}

/// A header line's date holds a year ("Monday, March 2, 2026 9:14 AM", "2026年3月2日"): a person's
/// own "Sent: by train at 9:14" isn't a header.
fn has_year(s: &str) -> bool {
    let d: Vec<char> = s.chars().collect();
    d.windows(4).enumerate().any(|(k, w)| {
        w.iter().all(char::is_ascii_digit) && matches!((w[0], w[1]), ('1', '9') | ('2', '0')) && d.get(k + 4).is_none_or(|c| !c.is_ascii_digit()) && (k == 0 || !d[k - 1].is_ascii_digit())
    })
}

fn separator(s: &str) -> bool {
    let s = s.trim();
    (s.len() >= 10 && s.chars().all(|c| c == '_' || c == '-'))
        || s.eq_ignore_ascii_case("-----Original Message-----")
        || s.eq_ignore_ascii_case("----- Original Message -----")
        // Samsung Email's "-------- Original message --------".
        || (s.len() >= 10 && s.starts_with('-') && s.trim_matches(['-', '_', ' ']).eq_ignore_ascii_case("original message"))
}

fn forward_marker(s: &str) -> bool {
    let l = s.trim().to_lowercase();
    (l.contains("forwarded message") && l.starts_with('-')) || l == "begin forwarded message:"
}

/// An Outlook-style header over quoted history at line i: "From: …" with a date and a subject
/// or recipient within the next few lines. Where the history starts (a separator just above).
fn outlook(ls: &[Line], i: usize) -> Option<usize> {
    let l = &ls[i];
    // From first (Outlook), or the date first (GMX and web.de: "Gesendet:", then "Von:").
    let first = header_field(l.t());
    if l.level != 0 || !(first == Some("from") || (first == Some("date") && has_year(l.t()))) {
        return None;
    }
    // A forward's headers are the forwarded message's, not history.
    if (i.saturating_sub(3)..i).any(|j| forward_marker(&ls[j].text)) {
        return None;
    }
    let mut date = first == Some("date");
    let mut from = first == Some("from");
    let mut other = false;
    let mut address = l.t().contains('@');
    for x in ls.iter().skip(i + 1).take(6).filter(|x| !x.blank()) {
        address |= header_field(x.t()).is_some() && x.t().contains('@');
        match header_field(x.t()) {
            Some("date") if has_year(x.t()) => date = true,
            Some("date") => return None,
            Some("from") => from = true,
            Some("to" | "subject" | "cc") => other = true,
            _ => break,
        }
    }
    if !(date && other && from) {
        return None;
    }
    let mut start = i;
    for j in (i.saturating_sub(2)..i).rev() {
        if separator(&ls[j].text) {
            start = j;
            break;
        }
        if !ls[j].blank() {
            break;
        }
    }
    // A block that starts with its date (GMX) is history only with an address in it or a rule
    // above: a letter's own "Datum: / Von: / An: / Betreff:" isn't.
    if first == Some("date") && start == i && !address {
        return None;
    }
    Some(start)
}

const NOTICES: [&str; 14] = [
    "confidential",
    "this email and any",
    "this e-mail and any",
    "this message and any",
    "this email is confidential",
    "this message is confidential",
    "the information contained in this",
    "the information in this",
    "if you are not the intended recipient",
    "disclaimer",
    "important notice",
    "privileged and confidential",
    "this communication",
    "notice: this",
];

/// Lines a mail program writes under a message ("Sent from my iPhone", "Get Outlook for iOS").
const FOOTERS: [&str; 9] = [
    "sent from my ",
    "sent from mail for windows",
    "sent from outlook for ",
    "get outlook for ",
    "sent with proton mail",
    "sent from proton mail",
    "sent from yahoo mail",
    "sent from aol",
    "sent via the samsung email",
];

fn footer(s: &str) -> bool {
    let l = s.trim().to_lowercase();
    FOOTERS.iter().any(|f| l.starts_with(f))
}

/// Lines in range as blocks, a block per quote level, blank runs kept as one paragraph break.
fn blocks(ls: &[Line], range: Range<usize>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut i = range.start;
    while i < range.end {
        let l = &ls[i];
        if l.blank() {
            i += 1;
            continue;
        }
        // A forwarded message's headers, as written: the marker line and each field (From,
        // Date, Subject, To…) on its own line, a quiet block. Nothing condensed or dropped:
        // what was forwarded, from whom, when and to whom is often why it was forwarded.
        if forward_marker(&l.text) {
            let mut j = i + 1;
            let mut lines = vec![l.t().to_owned()];
            let mut from = false;
            while j < range.end && (header_field(ls[j].t()).is_some() || (ls[j].blank() && j == i + 1)) {
                let t = ls[j].t();
                if !t.is_empty() {
                    from |= header_field(t) == Some("from");
                    lines.push(t.to_owned());
                }
                j += 1;
            }
            if from {
                out.push(Block { level: l.level, kind: Kind::Forward, text: lines.join("\n") });
                i = j;
                continue;
            }
        }
        let span = attribution(ls, i).filter(|&s| i + s <= range.end);
        let quoted_attribution = l.level > 0 && wrote(l.t()) && has_digit(l.t());
        let (kind, take) = match span {
            Some(s) => (Kind::Attribution, s),
            None if quoted_attribution => (Kind::Attribution, 1),
            None => (Kind::Text, 1),
        };
        let text = if kind == Kind::Attribution { (i..i + take).map(|j| ls[j].t()).collect::<Vec<_>>().join(" ") } else { ls[i].text.clone() };
        match out.last_mut() {
            Some(b) if b.level == l.level && b.kind == Kind::Text && kind == Kind::Text => {
                // A blank line before this one is a paragraph break; a soft line break
                // (format=flowed) joins the lines.
                let br = if i > range.start && ls[i - 1].blank() {
                    "\n\n"
                } else if i > range.start && ls[i - 1].soft && ls[i - 1].level == l.level {
                    " "
                } else {
                    "\n"
                };
                b.text.push_str(br);
                b.text.push_str(&text);
            }
            _ => out.push(Block { level: l.level, kind, text }),
        }
        i += take;
    }
    out.into_iter().flat_map(refine).collect()
}

/// Which Google Workspace file service a Drive/Docs URL belongs to, if any.
pub fn google_drive_service(url: &str) -> Option<&'static str> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
    let host = host.to_ascii_lowercase();
    let path_lower = path.to_ascii_lowercase();
    if host == "drive.google.com" {
        if path_lower.starts_with("file/")
            || path_lower.starts_with("open?")
            || path_lower.starts_with("uc?")
            || path_lower.starts_with("drive/folders/")
            || (path_lower.starts_with("drive/u/") && path_lower.contains("/folders/"))
        {
            return Some("Google Drive");
        }
    } else if host == "docs.google.com" {
        if path_lower.starts_with("document/") {
            return Some("Google Docs");
        }
        if path_lower.starts_with("spreadsheets/") {
            return Some("Google Sheets");
        }
        if path_lower.starts_with("presentation/") {
            return Some("Google Slides");
        }
        if path_lower.starts_with("file/") {
            return Some("Google Drive");
        }
    }
    None
}

fn unwrap_url_token(tok: &str) -> Option<&str> {
    let t = tok.trim();
    let u = if let Some(inner) = t.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        inner.trim()
    } else {
        t.trim_end_matches(['.', ',', ';', ')', ']'])
    };
    ((u.starts_with("https://") || u.starts_with("http://")) && u.len() > 8 && !u.chars().any(char::is_whitespace)).then_some(u)
}

fn drive_title_ok(title: &str) -> bool {
    let t = title.trim();
    if t.is_empty() || t.chars().count() > 160 || t.contains("://") || t.contains('\n') {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("[image:") || lower.starts_with("[cid:") || t.starts_with('>') {
        return false;
    }
    // Filenames with an extension (e.g. `Hornung-Final-Bleed.pdf`, `file.pdf.pdf`) are always ok.
    let has_ext = t.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && (2..=5).contains(&ext.chars().count())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
            && ext.chars().any(|c| c.is_ascii_alphabetic())
    });
    if has_ext {
        return t.split_whitespace().count() <= 14;
    }
    // Otherwise a concise document title (not a sentence ending with punctuation).
    !t.ends_with(['.', '!', '?', ':', ';']) && t.split_whitespace().count() <= 12
}

/// Recognizes a filename/title followed by a Google Drive/Docs/Sheets/Slides URL, either on one
/// line (`Name.pdf <https://drive.google.com/file/d/...>`) or wrapped across two lines as Gmail's
/// Drive chip text part writes it.
fn extract_drive_file(line: &str, next: Option<&str>) -> Option<(String, String, &'static str, usize)> {
    if let Some(u_line) = next
        && let Some(url) = unwrap_url_token(u_line)
        && let Some(service) = google_drive_service(url)
        && drive_title_ok(line)
    {
        return Some((clean_prose_line(line).trim().to_owned(), url.to_owned(), service, 2));
    }
    let trimmed = line.trim();
    let split_at = trimmed.rfind(|c: char| c.is_whitespace())?;
    let (head, tail) = trimmed.split_at(split_at);
    let url = unwrap_url_token(tail)?;
    let service = google_drive_service(url)?;
    if drive_title_ok(head) {
        return Some((clean_prose_line(head).trim().to_owned(), url.to_owned(), service, 1));
    }
    None
}

/// Normalizes stray plain-text whitespace that a browser collapses in HTML: trims a single stray
/// leading space (preserving intentional 2+ space indentation) and collapses runs of multiple
/// spaces inside a prose line (such as `  •  ` from table-cell conversion) to a single space.
fn clean_prose_line(line: &str) -> String {
    let expanded = line.replace('\t', "    ");
    let lead = expanded.chars().take_while(|&c| c == ' ' || c == '\u{a0}').count();
    let (prefix, rest) = if lead == 1 {
        let first = expanded.chars().next().map_or(0, char::len_utf8);
        ("", &expanded[first..])
    } else {
        let mut idx = 0;
        for c in expanded.chars().take(lead) {
            idx += c.len_utf8();
        }
        (&expanded[..idx], &expanded[idx..])
    };
    let mut out = String::with_capacity(expanded.len());
    out.push_str(prefix);
    let mut prev_space = false;
    for c in rest.chars() {
        if c == ' ' || c == '\u{a0}' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    out
}

/// A Gmail (`[image: alt]`) or Outlook (`[cid:id]`) inline image placeholder in plain text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageRef<'a> {
    Alt(&'a str),
    Cid(&'a str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextSegment<'a> {
    Text(&'a str),
    Image(ImageRef<'a>),
}

/// Fast check for whether plain text contains a Gmail `[image: …]` or Outlook `[cid:…]` marker.
pub fn has_image_placeholder(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let tail = &s[i..];
            let head = &tail[..tail.floor_char_boundary(tail.len().min(8))];
            let low = head.to_ascii_lowercase();
            let window = &tail[1..tail.floor_char_boundary(tail.len().min(222))];
            if (low.starts_with("[image:") || low.starts_with("[image]") || low.starts_with("[cid:"))
                && window.find(']').is_some_and(|c| c <= 220 && !window[..c].contains(['\n', '\r', '[']))
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Splits a line or paragraph into plain text and `[image: …]` / `[cid:…]` placeholders.
pub fn split_image_placeholders(s: &str) -> Vec<TextSegment<'_>> {
    let mut out = Vec::new();
    let mut last = 0;
    let mut i = 0;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let tail = &s[i..];
            let head = &tail[..tail.floor_char_boundary(tail.len().min(8))];
            let low = head.to_ascii_lowercase();
            let window = &tail[1..tail.floor_char_boundary(tail.len().min(222))];
            let matched = if let Some(close) = window.find(']').map(|c| c + 1)
                && close <= 220
                && !tail[1..close].contains(['\n', '\r', '['])
            {
                if low.starts_with("[image:") {
                    Some((ImageRef::Alt(tail[7..close].trim()), close))
                } else if low.starts_with("[image]") && close == 6 {
                    Some((ImageRef::Alt(""), close))
                } else if low.starts_with("[cid:") && !tail[5..close].trim().is_empty() && !tail[5..close].trim().chars().any(char::is_whitespace) {
                    Some((ImageRef::Cid(tail[5..close].trim()), close))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((img, close)) = matched {
                if i > last {
                    out.push(TextSegment::Text(&s[last..i]));
                }
                out.push(TextSegment::Image(img));
                i += close + 1;
                last = i;
                continue;
            }
        }
        i += 1;
    }
    if last < s.len() {
        out.push(TextSegment::Text(&s[last..]));
    }
    out
}

/// Removes `[image: …]` and `[cid:…]` placeholders from preview text (e.g. "So far" digests).
pub fn strip_image_placeholders(s: &str) -> String {
    if !has_image_placeholder(s) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    for seg in split_image_placeholders(s) {
        if let TextSegment::Text(t) = seg {
            out.push_str(t);
        }
    }
    out
}

/// A text block's paragraphs, each as it should be set: a table or diagram as fixed-width
/// lines of its own, Google Drive/Docs file links as file rows, a hard-wrapped paragraph (lines
/// cut at 60 to 80 characters by the sender's program) joined into one, anything else cleaned.
fn refine(b: Block) -> Vec<Block> {
    if b.kind != Kind::Text {
        return vec![b];
    }
    let mut out: Vec<Block> = Vec::new();
    let push_text = |out: &mut Vec<Block>, level: u8, lines: &[&str]| {
        if lines.is_empty() {
            return;
        }
        let text = if hard_wrapped(lines) {
            lines.iter().map(|l| clean_prose_line(l).trim().to_owned()).collect::<Vec<_>>().join(" ")
        } else {
            lines.iter().map(|l| clean_prose_line(l)).collect::<Vec<_>>().join("\n")
        };
        if text.trim().is_empty() {
            return;
        }
        match out.last_mut() {
            Some(last) if last.kind == Kind::Text && last.level == level => {
                last.text.push_str("\n\n");
                last.text.push_str(&text);
            }
            _ => out.push(Block { level, kind: Kind::Text, text }),
        }
    };
    for para in b.text.split("\n\n") {
        let lines: Vec<&str> = para.split('\n').collect();
        if preformatted(&lines) {
            let text = lines.iter().map(|l| expand_tabs(l)).collect::<Vec<_>>().join("\n");
            out.push(Block { level: b.level, kind: Kind::Pre, text });
            continue;
        }
        if b.level == 0 {
            let mut cur: Vec<&str> = Vec::new();
            let mut i = 0;
            while i < lines.len() {
                if let Some((title, url, service, take)) = extract_drive_file(lines[i], lines.get(i + 1).copied()) {
                    push_text(&mut out, b.level, &cur);
                    cur.clear();
                    out.push(Block { level: 0, kind: Kind::DriveFile, text: format!("{title}\u{0}{url}\u{0}{service}") });
                    i += take;
                } else {
                    cur.push(lines[i]);
                    i += 1;
                }
            }
            push_text(&mut out, b.level, &cur);
        } else {
            push_text(&mut out, b.level, &lines);
        }
    }
    out
}

/// Tabs to the next of every eighth column, as a terminal sets them.
fn expand_tabs(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut col = 0;
    for c in line.chars() {
        if c == '\t' {
            let n = 8 - col % 8;
            out.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else {
            out.push(c);
            col += 1;
        }
    }
    out
}

/// Lines whose spacing carries meaning: box-drawing characters, an ASCII table's borders, tabs
/// or runs of spaces lining up columns over several lines, or an indented block of code.
fn preformatted(lines: &[&str]) -> bool {
    if lines.len() < 2 {
        return false;
    }
    let boxy = |c: char| ('\u{2500}'..='\u{259f}').contains(&c);
    if lines.iter().filter(|l| l.chars().any(boxy)).count() >= 2 {
        return true;
    }
    let border = |l: &&&str| {
        let t = l.trim();
        t.len() >= 3 && (t.starts_with('|') || t.starts_with('+')) && (t.ends_with('|') || t.ends_with('+'))
    };
    if lines.iter().filter(border).count() >= 2 {
        return true;
    }
    // Tabs after the start of a line, on two lines or more: columns.
    if lines.iter().filter(|l| l.trim_start().contains('\t')).count() >= 2 {
        return true;
    }
    // Runs of two or more spaces inside lines that end at the same column on two lines or more.
    let mut stops: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for l in lines {
        let e = expand_tabs(l);
        let chars: Vec<char> = e.chars().collect();
        let start = chars.iter().position(|c| !c.is_whitespace()).unwrap_or(chars.len());
        let mut k = start;
        let mut seen = std::collections::HashSet::new();
        while k < chars.len() {
            if chars[k] == ' ' && chars.get(k + 1) == Some(&' ') {
                let mut j = k;
                while j < chars.len() && chars[j] == ' ' {
                    j += 1;
                }
                if j < chars.len() && seen.insert(j) {
                    *stops.entry(j).or_default() += 1;
                }
                k = j;
            } else {
                k += 1;
            }
        }
    }
    if stops.values().any(|&n| n >= 2) && lines.len() >= 2 {
        return true;
    }
    // Three or more lines all indented four spaces or more: code.
    lines.len() >= 3 && lines.iter().all(|l| l.starts_with("    ") || l.starts_with('\t'))
}

/// A paragraph a sender's program cut into lines of 60 to 80 characters: every line but the
/// last that long, none starting like a list item or indented.
fn hard_wrapped(lines: &[&str]) -> bool {
    if lines.len() < 2 {
        return false;
    }
    let listy = |l: &str| {
        let t = l.trim_start();
        l.starts_with([' ', '\t']) || t.starts_with(['-', '*', '•', '>', '|']) || t.split_once(['.', ')']).is_some_and(|(n, _)| !n.is_empty() && n.len() <= 3 && n.chars().all(|c| c.is_ascii_digit()))
    };
    let n = lines.len();
    lines[..n - 1].iter().all(|l| (55..=80).contains(&l.chars().count())) && lines[n - 1].chars().count() <= 80 && !lines.iter().any(|l| listy(l))
}

/// Keeps a code-like token (an address, a URL, a timestamp, a phone number, a path) whole on
/// its line: a word joiner after each hyphen, dot, slash and the like inside it, so a line never
/// ends at "2026-11-" or "name@my-". A token too long for any line instead gets break chances
/// after its slashes, question marks, ampersands and equals signs (and the text wraps anywhere as
/// a last resort). `line` is how many characters fit a line. Link ranges move with the text.
pub fn keep_tokens(text: &str, links: &mut [(Range<usize>, String)], line: usize) -> String {
    const JOIN: char = '\u{2060}';
    const BREAK: char = '\u{200b}';
    let mut out = String::with_capacity(text.len() + 16);
    // New position of every old byte position.
    let mut map = vec![0usize; text.len() + 1];
    let mut i = 0;
    let bytes = text.as_bytes();
    while i < text.len() {
        if bytes[i].is_ascii_whitespace() || text[i..].starts_with(char::is_whitespace) {
            let c = text[i..].chars().next().unwrap_or(' ');
            for k in 0..c.len_utf8() {
                map[i + k] = out.len();
            }
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        let end = text[i..].find(char::is_whitespace).map_or(text.len(), |e| i + e);
        let token = &text[i..end];
        let chars = token.chars().count();
        let code = code_like(token);
        let mut j = i;
        for (n, c) in token.chars().enumerate() {
            for k in 0..c.len_utf8() {
                map[j + k] = out.len();
            }
            out.push(c);
            j += c.len_utf8();
            let inside = n + 1 < chars;
            if !inside || !code {
                continue;
            }
            if chars <= line {
                if matches!(c, '-' | '.' | '/' | ':' | '@' | '?' | '=' | '&' | '_' | '+' | '#' | '~' | ',') {
                    out.push(JOIN);
                }
            } else if matches!(c, '/' | '?' | '&' | '=') {
                out.push(BREAK);
            }
        }
        i = end;
    }
    map[text.len()] = out.len();
    for (r, _) in links.iter_mut() {
        *r = map[r.start.min(text.len())]..map[r.end.min(text.len())];
    }
    out
}

/// A token that isn't a word: it has an @, a scheme, a path, digits joined by punctuation
/// (dates, times, phone numbers, versions), an underscore, or two dots or more (a host name).
fn code_like(t: &str) -> bool {
    let digits = t.chars().any(|c| c.is_ascii_digit());
    let joined = |p: char| t.char_indices().any(|(k, c)| c == p && k > 0 && t[..k].chars().last().is_some_and(char::is_alphanumeric) && t[k + 1..].chars().next().is_some_and(char::is_alphanumeric));
    t.contains('@') || t.contains("://") || t.starts_with("www.") || t.contains('_') || joined('/') || t.matches('.').count() >= 2 || (digits && (joined('-') || joined(':') || joined('.') || joined('/')))
}

fn letters(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Where a short trailer of the person's own after a quoted history starts: a "--" signature
/// or a mail program's footer ("Sent from my iPhone"), over one to fifteen unquoted lines of at
/// most 120 characters. Anything else after the quote is the person's answer, not a trailer.
fn trailer_at(ls: &[Line]) -> Option<usize> {
    let q = ls.iter().rposition(|l| l.level > 0)?;
    let at = (q + 1..ls.len()).find(|&i| !ls[i].blank())?;
    let end = ls[at..].iter().rposition(|l| !l.blank()).map_or(at, |i| at + i + 1);
    let below = &ls[at..end];
    let texts: Vec<&str> = below.iter().filter(|l| !l.blank()).map(Line::t).collect();
    let first = ls[at].t();
    // A footer is the last paragraph: a blank line after it starts something else (an answer).
    let opens = first == "--" || (footer(first) && !below[1..].iter().any(Line::blank));
    (below.iter().all(|l| l.level == 0) && opens && trailer_lines(&texts)).then_some(at)
}

/// Reads a message's text: what shows and what folds.
pub fn split(text: &str) -> Split {
    let mut ls = lines(text);
    // Link references at the end ("[1]: https://…") stay as written: their URLs are links where
    // they stand.
    while ls.last().is_some_and(Line::blank) {
        ls.pop();
    }
    let refs = Vec::new();
    let n = ls.len();
    // A trailer after the history (a "--" signature or a mail program's footer) folds with it
    // and doesn't count as an answer written under the quote.
    let own_end = trailer_at(&ls).unwrap_or(n);
    let authored_before = |at: usize| ls[..at].iter().any(|l| !l.blank() && l.level == 0);

    // Precompute suffix indices over 0..own_end so checking each attribution is O(1) instead of
    // rescanning the remainder of the message.
    let mut first_quoted = vec![own_end; own_end + 1];
    for idx in (0..own_end).rev() {
        first_quoted[idx] = if ls[idx].level > 0 { idx } else { first_quoted[idx + 1] };
    }
    let last_non_blank = (0..own_end).rev().find(|&idx| !ls[idx].blank());
    let last_answer = (1..own_end).rev().find(|&idx| {
        ls[idx].level == 0 && ls[idx].text.chars().any(char::is_alphanumeric) && ls[idx - 1].blank()
    });

    // The quoted history: the earliest of an attribution over the rest, an Outlook header, and
    // a trailing run of quoted lines.
    let mut history: Option<usize> = None;
    let mut i = 0;
    while i < n && history.is_none() {
        if let Some(span) = attribution(&ls, i) {
            let start = i + span;
            let has_content = last_non_blank.is_some_and(|nb| nb >= start);
            // The person's own text set between the quoted lines (an answer under each
            // question) keeps the quote in place.
            // (A rule like "---" between quoted lines isn't anyone's text.)
            let first_q = if start < own_end { first_quoted[start] } else { own_end };
            let interleaved = first_q < own_end && last_answer.is_some_and(|a| a > first_q);
            if has_content && !interleaved {
                history = Some(i);
            }
        } else if let Some(at) = outlook(&ls, i) {
            history = Some(at);
        } else if separator(&ls[i].text) && ls[i].t().to_lowercase().contains("original message") {
            history = Some(i);
        }
        i += 1;
    }
    // A trailing run where every line is quoted, with the attribution just over it.
    let mut tail = own_end;
    while tail > 0 && (ls[tail - 1].blank() || ls[tail - 1].level > 0) {
        tail -= 1;
    }
    while tail < own_end && ls[tail].blank() {
        tail += 1;
    }
    if tail < own_end && ls[tail..own_end].iter().filter(|l| l.level > 0 && !l.blank()).count() >= 2 {
        let mut at = tail;
        let mut j = tail;
        while j > 0 && ls[j - 1].blank() {
            j -= 1;
        }
        for back in 1..=3 {
            if j < back {
                break;
            }
            let k = j - back;
            if attribution(&ls, k).is_some_and(|span| k + span == j) || (back == 1 && ls[k].level == 0 && wrote(ls[k].t())) {
                at = k;
                break;
            }
        }
        history = Some(history.map_or(at, |h| h.min(at)));
    }
    let history = history.filter(|&h| authored_before(h) && ls[h..].iter().filter(|l| !l.blank()).count() >= 2);
    let end = history.unwrap_or(n);

    // A signature after "-- ", short, with the person's text above it.
    let signature = (0..end).rev().find(|&j| ls[j].level == 0 && ls[j].text.trim_end() == "--").filter(|&j| {
        let below = &ls[j + 1..end];
        let lines = below.iter().filter(|l| !l.blank()).count();
        (1..=15).contains(&lines) && below.iter().all(|l| l.text.chars().count() <= 120) && authored_before(j)
    });
    // A legal notice: the last paragraph, long, opening like one.
    let mut p = signature.unwrap_or(end);
    while p > 0 && ls[p - 1].blank() {
        p -= 1;
    }
    let last = p;
    while p > 0 && !ls[p - 1].blank() && ls[p - 1].level == 0 {
        p -= 1;
    }
    let paragraph: String = ls[p..last].iter().map(Line::t).collect::<Vec<_>>().join(" ");
    let opening = paragraph.trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    let notice = (last > p && paragraph.len() >= 140 && NOTICES.iter().any(|x| opening.starts_with(x)) && authored_before(p)).then(|| {
        // A rule just above it goes with it.
        let mut q = p;
        while q > 0 && ls[q - 1].blank() {
            q -= 1;
        }
        if q > 0 && separator(&ls[q - 1].text) { q - 1 } else { p }
    });

    let fold = if history.is_some() {
        Some(Fold::Quote)
    } else if signature.is_some() {
        Some(Fold::Signature)
    } else if notice.is_some() {
        Some(Fold::Notice)
    } else {
        None
    };
    let cut = [history, signature, notice].into_iter().flatten().min().unwrap_or(n);
    let own = letters(&ls[..end].iter().map(Line::t).collect::<Vec<_>>().join(" "));
    let history_at = history.map_or(0, |h| blocks(&ls, cut..h).len());
    Split { shown: blocks(&ls, 0..cut), fold, folded: blocks(&ls, cut..n), refs, own, history_at }
}

pub use inbox_api::links::linkify;

/// Cuts a reply's HTML where its mail program marked the quoted history (docs/html.md section
/// 11: Gmail, Apple Mail, Outlook in its three forms, Thunderbird, Yahoo, Proton, Fastmail,
/// Samsung, Spark, Zoho, GMX, and a bare `<blockquote>` under an attribution), with the
/// attribution line over it ("On …, X wrote:"): the HTML up to there, or None when there's no
/// mark or the cut could lose the person's own words. With the same message's text (`split`)
/// showing quoted history, the HTML before the cut must end with the person's text; without it,
/// nothing but a short trailer (a signature, a "sent from" line) may follow a quote that has an
/// end (an answer under the quote keeps the message whole).
pub fn trim_html(html: &[u8], split: Option<&Split>) -> Option<Vec<u8>> {
    // When the plain text already says there's no quoted history, skip the full HTML lowercase scan.
    if split.is_some_and(|sp| !sp.history() || sp.own.chars().count() < 2) {
        return None;
    }
    let s = std::str::from_utf8(html).ok()?;
    let lower = s.to_ascii_lowercase();
    let (mut cut, to_end) = quote_mark(&lower).or_else(|| bare_quote(s, &lower))?;
    let mark = cut;
    // The wrapper's end (and of the quotes right after it: iPhone Mail sends its attribution and
    // the quote as two), before the attribution moves the cut up.
    let mut end = if to_end { None } else { element_end(&lower, cut) };
    while let Some(e) = end {
        let rest = &lower[e..];
        let gap = rest.len() - rest.trim_start_matches(|c: char| c.is_whitespace()).len();
        let mut at = e + gap;
        // Over closing tags and breaks.
        while lower[at..].starts_with("</") || lower[at..].starts_with("<br") {
            at += lower[at..].find('>').map_or(lower.len() - at, |x| x + 1);
            at += lower[at..].len() - lower[at..].trim_start().len();
        }
        if lower[at..].starts_with("<blockquote") {
            end = element_end(&lower, at);
        } else {
            break;
        }
    }
    cut = climb(&lower, cut);
    cut = attribution_start(s, &lower, &line_tags(&lower), cut);
    // The text says there's no quoted history (a forward is the message itself): nothing goes.
    if split.is_some_and(|sp| !sp.history() || sp.own.chars().count() < 2) {
        return None;
    }
    let head: String = visible_text(&s[cut..s.floor_char_boundary(s.len().min(cut + 600))]).to_lowercase();
    if head.contains("forwarded message") {
        return None;
    }
    // Answers written inside the quote (Gmail's inline replies: the person's lines between the
    // quoted parts, inside its wrapper but outside every blockquote): the message stays whole.
    if let Some(end) = end
        && answers_inside(&lower, s, mark, end)
    {
        return None;
    }
    let kept = trim_end(&s[..cut]);
    let html_own: Vec<char> = letters(&visible_text(kept)).chars().collect();
    if html_own.len() < 2 {
        return None;
    }
    match split {
        // The text agrees: the HTML before the cut holds the person's text and ends with it.
        Some(sp) => {
            let own: Vec<char> = sp.own.chars().collect();
            let tail: String = own[own.len().saturating_sub(24)..].iter().collect();
            let html_tail: String = html_own[html_own.len().saturating_sub(240)..].iter().collect();
            if html_own.len() < own.len() / 2 || !html_tail.contains(&tail) {
                return None;
            }
        }
        // No text to agree with: only a quote with an end, and nothing after it but the
        // person's short trailer (an answer under the quote keeps the message whole). A mark
        // that runs to the end of the message can't show there's no answer inside it: no fold.
        None => {
            let Some(end) = end.filter(|_| !to_end) else { return None };
            let after = &s[end.min(s.len())..];
            let lines = visible_lines(after);
            let texts: Vec<&str> = lines.iter().map(String::as_str).collect();
            if !letters(&visible_text(after)).is_empty() && !tail_trailer(&texts) {
                return None;
            }
        }
    }
    Some(kept.as_bytes().to_vec())
}

/// Whether the quoted region `mark..end` holds words outside its blockquotes after the first of
/// them (before it is the attribution, "On Mon, Sam wrote:").
fn answers_inside(lower: &str, s: &str, mark: usize, end: usize) -> bool {
    let end = end.min(s.len());
    // Yahoo's and GMX's wrappers hold the old message itself, with no blockquote of their own:
    // a blockquote inside is the old message's quote, and words after it are the old message's.
    let opener = &lower[mark..lower[mark..].find('>').map_or(end, |i| mark + i)];
    if opener.contains("yahoo_quoted") || opener.contains("quoted-content") {
        return false;
    }
    let Some(first) = lower[mark..end].find("<blockquote").map(|i| mark + i) else { return false };
    let mut outside = String::new();
    let mut tail = String::new();
    let mut answered = false;
    let mut at = first;
    while at < end {
        match lower[at..end].find("<blockquote").map(|i| at + i) {
            Some(q) => {
                // Words between the quoted parts are the person's own; only the block after the
                // last of them may be a trailer folding with the history.
                let gap = &s[at..q];
                answered |= !letters(&visible_text(gap)).is_empty();
                outside.push_str(gap);
                at = element_end(lower, q).unwrap_or(end).max(q + 1);
            }
            None => {
                tail = s[at..end].to_owned();
                outside.push_str(&tail);
                break;
            }
        }
    }
    let lines = visible_lines(&tail);
    let texts: Vec<&str> = lines.iter().map(String::as_str).collect();
    if !answered && tail_trailer(&texts) {
        return false;
    }
    !letters(&visible_text(&outside)).is_empty()
}

/// The earliest quote mark: where its element starts, and whether the quoted history runs to the
/// end of the message (Outlook's and Samsung's headers have no wrapper) rather than to the end of
/// a wrapping element.
fn quote_mark(lower: &str) -> Option<(usize, bool)> {
    // (pattern, runs to the end)
    const MARKS: [(&str, bool); 16] = [
        ("class=\"gmail_quote", false),
        ("<blockquote type=\"cite\"", false),
        ("class=\"moz-cite-prefix\"", false),
        ("id=\"appendonsend\"", true),
        ("id=\"divrplyfwdmsg\"", true),
        ("id=\"mail-editor-reference-message-container\"", true),
        ("yahoo_quoted", false),
        ("class=\"protonmail_quote", false),
        ("<blockquote id=\"qt\"", false),
        ("<div id=\"qt\"", false),
        ("name=\"messagereplysection\"", false),
        ("class=\"zmail_extra_hr\"", true),
        ("class=\"zmail_extra\"", false),
        ("class=\"outlookmessageheader\"", true),
        ("id=\"stopspelling\"", true),
        ("name=\"quoted-content\"", false),
    ];
    let mut best: Option<(usize, bool)> = None;
    let mut consider = |at: usize, to_end: bool| {
        if best.is_none_or(|(b, _)| at < b) {
            best = Some((at, to_end));
        }
    };
    for (m, to_end) in MARKS {
        if let Some(at) = lower.find(m)
            && let Some(start) = lower[..at + 1].rfind('<')
        {
            // GMX: the left-bordered box around the quote and its Gesendet/Von lines.
            let start = if m == "name=\"quoted-content\"" { bordered_box(lower, start).unwrap_or(start) } else { start };
            consider(start, to_end);
        }
    }
    // Outlook's plain "-----Original Message-----" line, to the end.
    if let Some(at) = lower.find("-----original message-----")
        && let Some(start) = lower[..at].rfind('<')
    {
        consider(start, true);
    }
    // Outlook for Windows and Mac: everything after a box with a top rule in its colours.
    let lb = lower.as_bytes();
    for colour in ["#e1e1e1", "#b5c4df"] {
        let mut from = 0;
        let mut scanned = 0;
        let mut last_lt: Option<usize> = None;
        let mut last_gt: Option<usize> = None;
        let mut checked_div: Option<(usize, usize)> = None;
        while let Some(at) = lower[from..].find(colour).map(|i| from + i) {
            while scanned < at {
                match lb[scanned] {
                    b'<' => last_lt = Some(scanned),
                    b'>' => last_gt = Some(scanned),
                    _ => {}
                }
                scanned += 1;
            }
            if let Some(start) = last_lt
                && last_gt.is_none_or(|g| g < start)
                && lower[start..at].starts_with("<div")
            {
                let scan_from = match checked_div {
                    Some((div_start, prev_at)) if div_start == start => lower.floor_char_boundary(prev_at.saturating_sub(10)).max(start),
                    _ => start,
                };
                if lower[scan_from..at].contains("border-top") {
                    consider(start, true);
                    break;
                }
                checked_div = Some((start, at));
            }
            from = at + colour.len();
        }
    }
    // Samsung Email, and others that write the line: "-------- Original message --------".
    if let Some(at) = lower.find("-------- original message --------")
        && let Some(start) = lower[..at].rfind('<')
    {
        consider(start, true);
    }
    best
}

/// A bare `<blockquote>` under an attribution ("On … wrote:"): the quote a mailer writes with
/// no class or id of its own. A blockquote with no attribution above it is the person's own
/// quotation (or a forward's), not their history.
fn bare_quote(s: &str, lower: &str) -> Option<(usize, bool)> {
    let mut from = 0;
    let mut tags = None;
    let mut tries = 0;
    while let Some(at) = lower[from..].find("<blockquote").map(|i| from + i) {
        // Only a blockquote with an attribution just above it: "wrote" in the few bytes before.
        let near = lower.floor_char_boundary(at.saturating_sub(1000));
        if lower[near..at].contains("wrote") {
            // A message where a thousand of them aren't one has none.
            tries += 1;
            if tries > 1000 {
                return None;
            }
            let above = attribution_start(s, lower, tags.get_or_insert_with(|| line_tags(lower)), at);
            if above < at && wrote(visible_text(&s[above..at]).trim().trim_end_matches(['-', ' ']).trim()) {
                return Some((at, false));
            }
        }
        from = at + 1;
    }
    None
}

/// The nearest box around `at` (up to four boxes up) whose own tag draws a left border.
fn bordered_box(lower: &str, at: usize) -> Option<usize> {
    let mut end = at;
    for _ in 0..4 {
        let d = lower[..end].rfind("<div")?;
        let tag = &lower[d..d + lower[d..].find('>')?];
        if tag.contains("border-left") {
            return Some(d);
        }
        end = d;
    }
    None
}

/// Up over opening tags with nothing between them and the cut (the boxes a quote's wrapper sits
/// in), so nothing empty of the quote's is left at the end of what shows.
fn climb(lower: &str, mut cut: usize) -> usize {
    loop {
        let before = lower[..cut].trim_end();
        if !before.ends_with('>') {
            return cut;
        }
        let Some(open) = before.rfind('<') else { return cut };
        let tag = &before[open..];
        let name: String = tag[1..].chars().take_while(char::is_ascii_alphanumeric).collect();
        if tag.starts_with("</") || !matches!(name.as_str(), "div" | "span" | "font" | "p") {
            return cut;
        }
        cut = open;
    }
}

/// Where each element that begins a line or a piece of one starts, in order: listed once, so
/// looking up from every quote of a long message doesn't read it again from each.
fn line_tags(lower: &str) -> Vec<usize> {
    lower.match_indices('<').map(|(i, _)| i).filter(|&i| ["<div", "<p", "<br", "<span", "<tr"].iter().any(|t| lower[i..].starts_with(t))).collect()
}

/// The attribution just above the cut, if there is one: a line "On Tue, …, Robin wrote:" ("---- On
/// … wrote ---"), or a header block a mail program writes over its quote with no mark ("From:"
/// through "Subject:", perhaps under "Replying to …"): the cut moves up to its start.
fn attribution_start(s: &str, lower: &str, tags: &[usize], cut: usize) -> usize {
    let mut at = cut;
    let mut best = cut;
    let (mut from, mut subject) = (false, false);
    for &b in tags[..tags.partition_point(|&b| b < cut)].iter().rev().take(12) {
        // Longer than any line over a quote, markup and all: it isn't one.
        if at - b > 16 * 1024 {
            break;
        }
        let text = visible_text(&s[b..at]);
        at = b;
        let t = text.trim().trim_end_matches(['-', ' ']).trim();
        if t.is_empty() {
            continue;
        }
        let l = t.to_lowercase();
        if wrote(t) || (l.ends_with("wrote") && has_digit(t)) {
            return climb(lower, at);
        }
        let field = ["from:", "to:", "cc:", "date:", "sent:", "subject:"].iter().find(|f| l.starts_with(**f));
        match field {
            Some(f) => {
                from |= *f == "from:";
                subject |= *f == "subject:";
                if from && subject {
                    best = at;
                }
            }
            None if from && subject && l.starts_with("replying to") => best = at,
            None => break,
        }
    }
    if best < cut { climb(lower, best) } else { cut }
}

/// Where the element starting at `start` ends (after its closing tag), counting nested ones of
/// the same name.
fn element_end(lower: &str, start: usize) -> Option<usize> {
    let name: String = lower[start + 1..].chars().take_while(char::is_ascii_alphanumeric).collect();
    if name.is_empty() {
        return None;
    }
    let open = format!("<{name}");
    let close = format!("</{name}");
    let mut depth = 0i32;
    let mut i = start;
    while i < lower.len() {
        let rest = &lower[i..];
        if rest.starts_with(&close) {
            depth -= 1;
            if depth == 0 {
                return Some(i + rest.find('>').map_or(rest.len(), |e| e + 1));
            }
            i += close.len();
        } else if rest.starts_with(&open) && rest[open.len()..].starts_with([' ', '>', '\t', '\n', '\r', '/']) {
            depth += 1;
            i += open.len();
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    None
}

/// HTML without the empty lines and spaces it ends with (the breaks a mail program leaves
/// before its quote), so nothing blank sits between the text and what folds.
fn trim_end(html: &str) -> &str {
    let lower_full = html.to_ascii_lowercase();
    let mut end = html.len();
    loop {
        let before = end;
        end = html[..end].trim_end().len();
        let lower = &lower_full[..end];
        if lower.ends_with("&nbsp;") {
            end -= 6;
        } else if lower.ends_with('>')
            && let Some(open) = lower.rfind('<')
        {
            let tag = &lower[open..];
            let name: String = tag.trim_start_matches(['<', '/']).chars().take_while(char::is_ascii_alphanumeric).collect();
            let closing = tag.starts_with("</");
            // A break, or an opening tag nothing follows.
            if name == "br" || (!closing && matches!(name.as_str(), "div" | "p" | "span" | "font" | "b" | "i")) {
                end = open;
            } else if closing && matches!(name.as_str(), "div" | "p" | "span" | "font") {
                // An element with nothing in it: its opening tag right before.
                let inner = &lower[..open];
                match inner.rfind('<') {
                    Some(o) if inner[o..].starts_with(&format!("<{name}")) && inner[o..].ends_with('>') => end = o,
                    _ => break,
                }
            } else {
                break;
            }
        }
        if end == before {
            break;
        }
    }
    &html[..end]
}

/// The text of some HTML, roughly: tags, styles, scripts and entities gone.
/// What the conversation's earlier messages said, to check a fold against (`Known::new` once
/// per check): each line as letters and digits, and all of it as one string.
pub struct Known {
    all: String,
    lines: std::collections::HashSet<String>,
}

impl Known {
    /// From the earlier messages' text and visible HTML text.
    pub fn new(earlier: &str) -> Known {
        let lines = earlier.lines().map(|l| norm(l.trim().trim_start_matches(['>', ' ']))).filter(|l| !l.is_empty()).collect();
        Known { all: norm(earlier), lines }
    }

    /// A line of the history: a short one must be a whole earlier line ("OK", "Yes, Friday" are
    /// in any long text) or, joined with the line before or after it, in the earlier text (the
    /// last words of a paragraph wrapped at another place); a longer one anywhere in it.
    fn holds(&self, line: &str, before: Option<&str>, after: Option<&str>) -> bool {
        let own = norm(line);
        if own.is_empty() || self.lines.contains(&own) {
            return true;
        }
        if own.chars().count() >= 20 {
            return self.all.contains(&own);
        }
        let joined = |a: &str, b: &str| {
            let (a, b) = (norm(a), norm(b));
            a.chars().count() + b.chars().count() >= 20 && self.all.contains(&format!("{a}{b}"))
        };
        before.is_some_and(|b| joined(b, line)) || after.is_some_and(|a| joined(line, a))
    }
}

/// A line as letters and digits, any case, without what a mail program adds to the history it
/// quotes: a link's address (`<mailto:…>`, `<https://…>`, `[cid:image001.png@…]`) or a phone
/// link's `<(555)%555-0100>`.
fn norm(line: &str) -> String {
    let mut s = String::with_capacity(line.len());
    let mut rest = line;
    let mut no_gt = false;
    let mut no_rb = false;
    while let Some(i) = rest.find(['<', '[']) {
        s.push_str(&rest[..i]);
        let tail = &rest[i..];
        let lower = tail[..tail.floor_char_boundary(8)].to_ascii_lowercase();
        let is_angle = tail.starts_with('<');
        let close_at = if is_angle {
            if no_gt {
                None
            } else {
                let found = tail.find('>');
                if found.is_none() {
                    no_gt = true;
                }
                found
            }
        } else if no_rb {
            None
        } else {
            let found = tail.find(']');
            if found.is_none() {
                no_rb = true;
            }
            found
        };
        let inside = close_at.map_or("", |e| &tail[1..e]);
        let address = lower.starts_with("<mailto:")
            || lower.starts_with("<http")
            || lower.starts_with("<tel:")
            || lower.starts_with("<sip:")
            || lower.starts_with("[cid:")
            || (is_angle && inside.contains('%'));
        if address && let Some(e) = close_at {
            rest = &tail[e + 1..];
        } else {
            s.push_str(&tail[..1]);
            rest = &tail[1..];
        }
    }
    s.push_str(rest);
    letters(&s).to_lowercase()
}

/// Whether the history a fold would hide is history: every line of it with words is in what the
/// conversation's earlier messages said (`known`), past the header lines at its top. A line
/// that isn't (an answer typed between the quoted lines, the person's own words under a block
/// that looks like a header) keeps the message whole.
pub fn history_in(folded: &[Block], known: &Known) -> bool {
    let lines: Vec<(u8, &str)> = folded
        .iter()
        .filter(|b| matches!(b.kind, Kind::Text | Kind::Pre | Kind::Attribution | Kind::Forward))
        .flat_map(|b| b.text.lines().map(move |l| (b.level, l)))
        .collect();
    let end = history_end(&lines);
    lines_known(lines[..end].iter().map(|(_, l)| *l), known)
}

/// `history_in` for an HTML cut: the visible lines of what `full` loses in `shown`.
pub fn cut_history_in(full: &[u8], shown: &[u8], known: &Known) -> bool {
    let at = full.iter().zip(shown).take_while(|(a, b)| a == b).count();
    let Ok(f) = std::str::from_utf8(full) else { return true };
    let hidden = &f[f.floor_char_boundary(at)..];
    let lower = hidden.to_ascii_lowercase();
    let lines = visible_lines(hidden);
    let texts: Vec<&str> = lines.iter().map(String::as_str).collect();
    // A trailer after the quoted block: the lines after its first blockquote (or its wrapper),
    // one to fifteen short lines that are the person's own.
    let end = match first_quote_end(hidden, &lower) {
        Some(end) => {
            let after_lines = visible_lines(&hidden[end..]);
            let after: Vec<&str> = after_lines.iter().map(String::as_str).collect();
            if tail_trailer(&after) {
                // The trailer's last lines: skip them, and any blank lines after them.
                let mut at = texts.len();
                let mut tail = after.iter().filter(|l| !l.trim().is_empty()).count();
                while at > 0 && tail > 0 {
                    at -= 1;
                    if !texts[at].trim().is_empty() {
                        tail -= 1;
                    }
                }
                at
            } else if after.iter().any(|l| !l.trim().is_empty()) {
                // Substantial text after the quote is the person's answer: check all of it.
                texts.len()
            } else {
                // No text past the wrapper: a trailer inside it, of either kind.
                trailer_start(&texts).unwrap_or(texts.len())
            }
        }
        None => trailer_start(&texts).unwrap_or(texts.len()),
    };
    lines_known(texts[..end].iter().copied(), known)
}

/// The end of the first quoted block in some HTML (its closing tag), or of the quote's wrapper
/// when it has no blockquote of its own.
fn first_quote_end(html: &str, lower: &str) -> Option<usize> {
    if let Some(q) = lower.find("<blockquote") {
        return element_end(lower, q);
    }
    let (mark, to_end) = quote_mark(lower).or_else(|| bare_quote(html, lower))?;
    (!to_end).then(|| element_end(lower, mark)).flatten()
}

/// Whether these non-blank lines are a trailer of the person's own after a quote: a "--" line
/// over one to fifteen lines, or a mail program's footer ("Sent from my iPhone") over that many,
/// each at most 120 characters.
fn trailer_lines(lines: &[&str]) -> bool {
    let Some(first) = lines.first() else { return false };
    let n = lines.len();
    let opens = if first.trim() == "--" { (2..=16).contains(&n) } else { footer(first) && (1..=15).contains(&n) };
    opens && lines.iter().all(|l| l.chars().count() <= 120)
}

/// Where the history a fold would hide ends, before a short trailer of the person's own after it
/// (a "--" signature or a mail program's footer). Levels say which lines are quoted; where there
/// are none (Outlook's header and body), the block is known by its shape.
fn history_end(lines: &[(u8, &str)]) -> usize {
    let Some(q) = lines.iter().rposition(|(level, _)| *level > 0) else {
        let texts: Vec<&str> = lines.iter().map(|(_, t)| *t).collect();
        return trailer_start(&texts).unwrap_or(lines.len());
    };
    let tail = &lines[q + 1..];
    let texts: Vec<&str> = tail.iter().map(|(_, t)| *t).collect();
    if tail_trailer(&texts) { q + 1 } else { lines.len() }
}

/// Where a short trailer of the person's own at the end of these lines starts: a "--" signature
/// or a mail program's footer, over one to fifteen lines of at most 120 characters. A footer is
/// only the last paragraph, so an answer typed under one isn't taken for part of it.
fn trailer_start(lines: &[&str]) -> Option<usize> {
    let end = lines.iter().rposition(|l| !l.trim().is_empty())? + 1;
    let from = end.saturating_sub(20);
    if let Some(at) = (from..end).rev().find(|&at| {
        let below: Vec<&str> = lines[at..end].iter().copied().filter(|l| !l.trim().is_empty()).collect();
        below.first().is_some_and(|l| l.trim() == "--") && trailer_lines(&below)
    }) {
        return Some(at);
    }
    let mut at = end;
    while at > 0 && !lines[at - 1].trim().is_empty() {
        at -= 1;
    }
    let below: Vec<&str> = lines[at..end].iter().copied().filter(|l| !l.trim().is_empty()).collect();
    (below.first().is_some_and(|l| footer(l)) && trailer_lines(&below)).then_some(at)
}

/// Whether these lines are a short trailer of the person's own after a quote: a "--" signature
/// or a mail program's footer, over one to fifteen lines of at most 120 characters.
fn tail_trailer(lines: &[&str]) -> bool {
    let texts: Vec<&str> = lines.iter().copied().filter(|l| !l.trim().is_empty()).collect();
    trailer_lines(&texts)
}

fn lines_known<'a>(lines: impl Iterator<Item = &'a str>, known: &Known) -> bool {
    let ls: Vec<&str> = lines.map(|l| l.trim().trim_start_matches(['>', ' ']).trim()).filter(|t| !t.is_empty()).collect();
    for (k, t) in ls.iter().enumerate() {
        // The block's own header and attribution, at its top: the earlier message never said them.
        let header = k < 8 && (separator(t) || forward_marker(t) || wrote(t) || header_field(t).is_some_and(|f| f != "date" || has_year(t)));
        if !header && !known.holds(t, k.checked_sub(1).map(|j| ls[j]), ls.get(k + 1).copied()) {
            return false;
        }
    }
    true
}

/// An HTML fragment's visible text, a line per block (paragraphs, divisions, breaks, rows).
fn visible_lines(html: &str) -> Vec<String> {
    const SKIP: [(&str, &str); 4] = [("<style", "</style"), ("<script", "</script"), ("<head", "</head"), ("<title", "</title")];
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut missing_close = [false; 4];
    let mut i = 0;
    while i < html.len() {
        let rest = &lower[i..];
        if rest.starts_with('<') {
            for (idx, &(open, close)) in SKIP.iter().enumerate() {
                if rest.starts_with(open) {
                    if !missing_close[idx] {
                        if let Some(e) = rest.find(close) {
                            i += e;
                        } else {
                            missing_close[idx] = true;
                        }
                    }
                    break;
                }
            }
            let block = ["<p", "</p", "<div", "</div", "<br", "<li", "<tr", "</tr", "<blockquote", "</blockquote", "<hr", "<h1", "<h2", "<h3", "</h"].iter().any(|t| lower[i..].starts_with(t));
            match lower[i..].find('>') {
                Some(e) => i += e + 1,
                None => break,
            }
            out.push(if block { '\n' } else { ' ' });
            continue;
        }
        if rest.starts_with('&')
            && let Some(e) = rest[..rest.floor_char_boundary(10)].find(';')
        {
            i += e + 1;
            out.push(' ');
            continue;
        }
        let c = html[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out.lines().map(str::to_owned).collect()
}

/// An HTML page's visible text, a line per block (for comparing what's quoted with what was sent).
pub fn html_text_lines(html: &[u8]) -> String {
    visible_lines(&String::from_utf8_lossy(html)).join("\n")
}

fn visible_text(html: &str) -> String {
    const SKIP: [(&str, &str); 4] = [("<style", "</style"), ("<script", "</script"), ("<head", "</head"), ("<title", "</title")];
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut missing_close = [false; 4];
    let mut i = 0;
    while i < html.len() {
        let rest = &lower[i..];
        if rest.starts_with('<') {
            for (idx, &(open, close)) in SKIP.iter().enumerate() {
                if rest.starts_with(open) {
                    if !missing_close[idx] {
                        if let Some(e) = rest.find(close) {
                            i += e;
                        } else {
                            missing_close[idx] = true;
                        }
                    }
                    break;
                }
            }
            match lower[i..].find('>') {
                Some(e) => i += e + 1,
                None => break,
            }
            out.push(' ');
            continue;
        }
        if rest.starts_with('&')
            && let Some(e) = rest[..rest.floor_char_boundary(10)].find(';')
        {
            i += e + 1;
            out.push(' ');
            continue;
        }
        let c = html[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Strike-through that was never meant: an `<s>`, `<strike>` or `<del>` that never closes, or
/// one whose tag appears as written in the message's own text part (a help dump's "<s>" for
/// seconds, sent unescaped in the HTML; a code host's sanitiser then closes it at the
/// paragraph's end), is the sender's text, not markup: a parser would strike every line after
/// it, and a reader would believe the sender struck them. Such an opener is shown as written and
/// its closer dropped. Every other strike stays markup, however long or wherever its source
/// lines break (Word's HTML breaks lines inside tags).
fn has_strike_tag(html: &[u8]) -> bool {
    let mut i = 0;
    let n = html.len();
    while i + 2 < n {
        if html[i] == b'<' {
            let mut j = i + 1;
            if html[j] == b'/' {
                j += 1;
            }
            if j < n {
                let c = html[j].to_ascii_lowercase();
                if c == b's' {
                    if j + 1 < n && matches!(html[j + 1], b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/') {
                        return true;
                    }
                    if j + 6 < n && html[j..j + 6].eq_ignore_ascii_case(b"strike") && matches!(html[j + 6], b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/') {
                        return true;
                    }
                } else if c == b'd' && j + 3 < n && html[j..j + 3].eq_ignore_ascii_case(b"del") && matches!(html[j + 3], b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/') {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

pub fn literal_strikes<'a>(html: &'a [u8], text: Option<&str>) -> std::borrow::Cow<'a, [u8]> {
    if !has_strike_tag(html) {
        return std::borrow::Cow::Borrowed(html);
    }
    const NAMES: [&str; 3] = ["s", "strike", "del"];
    let lower = html.to_ascii_lowercase();
    let text_lower = text.map(str::to_ascii_lowercase);
    let written = [
        text_lower.as_deref().is_some_and(|t| t.contains("<s>")),
        text_lower.as_deref().is_some_and(|t| t.contains("<strike>")),
        text_lower.as_deref().is_some_and(|t| t.contains("<del>")),
    ];
    // (offset of '<', end of the tag, tag index into NAMES, is opener) for each strike tag, in order.
    let mut tags: Vec<(usize, usize, usize, bool)> = Vec::new();
    for (idx, name) in NAMES.iter().enumerate() {
        for (pat, opener) in [(format!("<{name}"), true), (format!("</{name}"), false)] {
            let mut at = 0;
            let mut no_gt = false;
            while let Some(i) = find(&lower[at..], pat.as_bytes()).map(|i| at + i) {
                let after = lower.get(i + pat.len()).copied();
                if matches!(after, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')) {
                    let end = if no_gt {
                        lower.len()
                    } else if let Some(e) = find(&lower[i..], b">") {
                        i + e + 1
                    } else {
                        no_gt = true;
                        lower.len()
                    };
                    tags.push((i, end, idx, opener));
                }
                at = i + pat.len();
            }
        }
    }
    tags.sort();
    let mut open: [Vec<(usize, usize)>; 3] = Default::default();
    let mut literal: Vec<(usize, usize)> = Vec::new();
    let mut drop: Vec<(usize, usize)> = Vec::new();
    for (i, end, idx, opener) in tags {
        if opener {
            open[idx].push((i, end));
        } else if let Some((oi, oend)) = open[idx].pop() {
            // A bare opener the text part writes out: the sender's text.
            if oend - oi == NAMES[idx].len() + 2 && written[idx] {
                literal.push((oi, oend));
                drop.push((i, end));
            }
        }
    }
    for stack in open {
        literal.extend(stack);
    }
    if literal.is_empty() {
        return std::borrow::Cow::Borrowed(html);
    }
    let mut edits: Vec<(usize, usize, bool)> = literal.into_iter().map(|(a, b)| (a, b, true)).chain(drop.into_iter().map(|(a, b)| (a, b, false))).collect();
    edits.sort();
    let mut out = Vec::with_capacity(html.len() + edits.len() * 8);
    let mut last = 0;
    for (a, b, escape) in edits {
        if a < last {
            continue;
        }
        out.extend_from_slice(&html[last..a]);
        if escape {
            for &c in &html[a..b] {
                match c {
                    b'<' => out.extend_from_slice(b"&lt;"),
                    b'>' => out.extend_from_slice(b"&gt;"),
                    c => out.push(c),
                }
            }
        }
        last = b;
    }
    out.extend_from_slice(&html[last..]);
    std::borrow::Cow::Owned(out)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn run_within<F>(name: &str, limit: Duration, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let t0 = Instant::now();
            f();
            let _ = tx.send(t0.elapsed());
        });
        match rx.recv_timeout(limit) {
            Ok(elapsed) => eprintln!("quote probe {name}: {:.3}s", elapsed.as_secs_f64()),
            Err(_) => panic!("quote probe {name} hung past {:.1}s", limit.as_secs_f64()),
        }
    }

    #[test]
    fn trim_html_many_trailing_br_does_not_hang() {
        run_within("trim_html 50k trailing <br>", Duration::from_secs(4), || {
            let html = format!(
                "<p>Hello friend</p>{}<div class=\"gmail_quote\"><blockquote>Old text here</blockquote></div>",
                "<br>".repeat(50_000)
            );
            let out = trim_html(html.as_bytes(), None);
            assert!(out.is_some());
        });
    }

    #[test]
    fn split_many_blank_paragraphs_before_quote_does_not_hang() {
        run_within("split 25k blank paragraphs before quote", Duration::from_secs(4), || {
            let mut text = String::from("Hi there\n\n");
            for _ in 0..40 {
                text.push_str("On 1 Jan 2026 Alice <a@example.com> wrote:\n");
            }
            for _ in 0..10_000 {
                text.push_str("\nreply line\n");
            }
            text.push_str("> quoted line\n\nfinal answer\n");
            let sp = split(&text);
            assert!(!sp.shown.is_empty());
        });
    }

    #[test]
    fn bare_quote_many_blockquotes_after_wrote_does_not_hang() {
        run_within("bare_quote 20k wrote<blockquote>", Duration::from_secs(4), || {
            let html = format!("<p>Hello world</p>{}", "wrote<blockquote>".repeat(20_000));
            let _ = trim_html(html.as_bytes(), None);
        });
    }

    #[test]
    fn visible_text_many_unclosed_style_tags_does_not_hang() {
        run_within("visible_lines 100k unclosed <style>", Duration::from_secs(4), || {
            let html = "<style>".repeat(100_000);
            let _ = html_text_lines(html.as_bytes());
        });
    }

    #[test]
    fn image_placeholders_many_unclosed_markers_does_not_hang() {
        run_within("image placeholders 200k unclosed [image:", Duration::from_secs(4), || {
            let text = "[image:".repeat(200_000);
            assert!(!has_image_placeholder(&text));
            let segs = split_image_placeholders(&text);
            assert_eq!(segs.len(), 1);
        });
    }

    #[test]
    fn literal_strikes_many_pairs_with_large_text_does_not_hang() {
        run_within("literal_strikes 20k <s></s> with 200KB text", Duration::from_secs(4), || {
            let html = format!("<p>{}</p>", "<s>x</s>".repeat(20_000));
            let text = "hello world ".repeat(20_000);
            let _ = literal_strikes(html.as_bytes(), Some(&text));
        });
    }

    #[test]
    fn literal_strikes_many_unclosed_tags_does_not_hang() {
        run_within("literal_strikes 50k unclosed <s ", Duration::from_secs(4), || {
            let html = "<s ".repeat(50_000);
            let _ = literal_strikes(html.as_bytes(), None);
        });
    }

    #[test]
    fn known_norm_many_unclosed_angle_brackets_does_not_hang() {
        run_within("Known::new 400k '<'", Duration::from_secs(4), || {
            let text = "<".repeat(400_000);
            let _ = Known::new(&text);
        });
    }

    #[test]
    fn quote_mark_many_outlook_colours_does_not_hang() {
        run_within("trim_html 320k #e1e1e1", Duration::from_secs(4), || {
            let html = "#e1e1e1 ".repeat(320_000);
            let _ = trim_html(html.as_bytes(), None);
        });
    }

    #[test]
    fn stress_deep_quotes_odd_dates_unicode_and_large_inputs() {
        // 500 levels of quoting.
        let t0 = Instant::now();
        let mut deep = String::from("Top reply.\n\nOn Tue, 24 Nov 2026 10:00 Alice <a@b.c> wrote:\n");
        for lvl in 1..=500 {
            deep.push_str(&"> ".repeat(lvl));
            deep.push_str("quoted turn\n");
        }
        let sp = split(&deep);
        assert!(sp.history());
        eprintln!("quote 500-level deep reply: {:.3}s", t0.elapsed().as_secs_f64());

        // Odd dates, Kelvin sign, dotted I, NULs, RTL, combining marks.
        let weird_texts = [
            "Hi\n\nOn 99/99/999999999999999999999 at 99:99, \u{0130}stanbul <\u{212a}@ex.com> wrote:\n> old\n> line\n",
            "Hi\n\nAm 0:00 schrieb :::\n> old\n",
            "Hi\n\nFrom: a@b\nSent: 19999999999999\nTo: c@d\nSubject: test\n\nbody\n",
            "Hi\0there\n\n--\0\nsig\n",
            "Check https://\u{0130}stanbul.example/\u{212a}elvin and a\u{0301}\u{0301}\u{202e}rtl.exe",
        ];
        for txt in weird_texts {
            let sp = split(txt);
            let mut linked = linkify(txt, &[]);
            let _ = keep_tokens(&linked.text, &mut linked.links, 72);
            let _ = split_image_placeholders(txt);
            let k = Known::new(txt);
            let _ = history_in(&sp.folded, &k);
        }

        // 5 MB unbroken word.
        let t0 = Instant::now();
        let word = "w".repeat(5_000_000);
        let _ = split(&word);
        let mut links = Vec::new();
        let _ = keep_tokens(&word, &mut links, 72);
        eprintln!("quote 5MB unbroken word: {:.3}s", t0.elapsed().as_secs_f64());
    }

    #[test]
    fn seeded_mutation_fuzz() {
        let plain_seeds = [
            "Thanks!\n\nOn Mon, 1 Jan 2026 at 09:00, Alice <a@b.com> wrote:\n> Hello\n> World\n--\nBob",
            "Looks good.\n\nFrom: Alice <a@b.com>\nSent: Monday, March 2, 2026 9:14 AM\nTo: Bob\nSubject: Re: Hi\n\nEarlier",
            "See file.pdf\nhttps://drive.google.com/file/d/123/view\n[image: Logo] [cid:abc@1]",
        ];
        let html_seeds = [
            "<p>Thanks!</p><div class=\"gmail_quote\"><div>On Mon, 1 Jan 2026 Alice wrote:</div><blockquote>Old</blockquote></div>",
            "<p>Reply</p><blockquote type=\"cite\"><p>Old</p></blockquote>",
            "<p><s>strike</s> <del>del</del></p><div style=\"border-top:solid #e1e1e1 1pt\">From: A</div>",
        ];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let tokens = ["\u{0130}", "\u{212a}", "\u{202e}", "\u{0301}", "\0", "<", ">", "[", "]", "<blockquote>", "</blockquote>", "<br>", "&nbsp;", "<s>", "</s>", "wrote:", "--\n", "\r\n", "  \t "];
        let t0 = Instant::now();
        for i in 0..400 {
            let mut p = plain_seeds[i % plain_seeds.len()].to_owned();
            let mut h = html_seeds[i % html_seeds.len()].to_owned();
            for _ in 0..(next() % 8 + 1) {
                let tok = tokens[(next() as usize) % tokens.len()];
                let pp = p.floor_char_boundary((next() as usize) % (p.len() + 1));
                p.insert_str(pp, tok);
                let hp = h.floor_char_boundary((next() as usize) % (h.len() + 1));
                h.insert_str(hp, tok);
            }
            let sp = split(&p);
            let k = Known::new(&p);
            let _ = history_in(&sp.folded, &k);
            let _ = split_image_placeholders(&p);
            let mut linked = linkify(&p, &[]);
            let _ = keep_tokens(&linked.text, &mut linked.links, 60);
            let fixed = literal_strikes(h.as_bytes(), Some(&p));
            if let Some(cut) = trim_html(&fixed, Some(&sp)) {
                let _ = cut_history_in(&fixed, &cut, &k);
            }
            let _ = trim_html(&fixed, None);
            let _ = html_text_lines(&fixed);
        }
        eprintln!("quote 400 seeded mutations: {:.3}s", t0.elapsed().as_secs_f64());
    }
}
