//! Machine mail: what reads as sent by a program (a code host, a monitor, a shop's robot), and
//! plain text that is plainly Markdown, so the reader can set it a step smaller with its code in
//! the fixed-width face and its lists and headings as structure. Nothing here changes the text:
//! every character is drawn as the sender wrote it, in order; structure only ever sets a face,
//! a weight or a block, and only for what can't change the meaning if it's misread (fences alone
//! on their lines, code-like runs, list markers and headings at line starts). Never emphasis,
//! strikethrough, tables or anything paired across lines. "Show plain text" gives it raw.

use super::quote::{Block, Kind};

/// Address local parts a program sends from.
const ROBOTS: &[&str] = &["noreply", "no-reply", "no_reply", "donotreply", "do-not-reply", "notifications", "notification", "notify", "alerts", "alert", "mailer-daemon", "mailer", "bounce", "bounces", "automated", "robot", "bot"];

/// From a program: the engine filed its conversation as other than a person's (its category
/// comes from List-Id, Precedence, List-Unsubscribe and the like), or it comes from a no-reply or
/// notifications address.
pub fn automated(category: &str, address: Option<&str>) -> bool {
    let filed = !category.is_empty() && !category.eq_ignore_ascii_case("people");
    let robot = address.and_then(|a| a.split('@').next()).map(|l| l.to_ascii_lowercase()).is_some_and(|l| ROBOTS.iter().any(|r| l == *r || l.starts_with(&format!("{r}+")) || l.starts_with(&format!("{r}-")) || l.ends_with(&format!("-{r}")) || l.ends_with(&format!(".{r}"))));
    filed || robot
}

/// An address whose mail nobody reads, by its own name (no-reply@, do-not-reply@, mailer-daemon@). Not
/// every robot's: a shop's orders@ or billing@ may well be read by someone.
pub fn unread_address(address: &str) -> bool {
    let local: String = address.trim().split(['@', '+']).next().unwrap_or("").chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    ["noreply", "donotreply", "mailerdaemon"].iter().any(|w| local.contains(w)) || matches!(local.as_str(), "postmaster" | "bounce" | "bounces" | "nobody")
}

/// A line that reads as code or a program's output: indented four spaces or a tab, a command's
/// option at its start, a long unbroken token, or dense with symbols.
pub fn code_line(l: &str) -> bool {
    let t = l.trim_end();
    if t.trim().is_empty() {
        return false;
    }
    if t.starts_with("    ") || t.starts_with('\t') {
        return true;
    }
    let s = t.trim();
    // A command's option, at the line's start ("-a, --agent <name>  …", "--no-wait  …"): a help
    // dump whose HTML dropped the indent that marked it (a code host's notification). A dash and
    // a space is a list item, "-- " a signature's mark: neither.
    if option(s) {
        return true;
    }
    if s.split_whitespace().any(|w| w.chars().count() >= 40 && !w.contains("://")) {
        return true;
    }
    let chars: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    let symbols = chars.iter().filter(|c| !c.is_alphanumeric() && !matches!(c, '.' | ',' | '\'' | '"' | '!' | '?' | ':' | ';' | '(' | ')' | '-')).count();
    chars.len() >= 8 && symbols as f32 / chars.len() as f32 > 0.25
}

/// A command's option opening a line: "-x" (one lowercase letter, then a comma, a space or the
/// end) or "--word" (lowercase letters, digits and dashes, then a space, "=" or the end). A
/// person's sign-off ("-Ryan", "--Ryan", "-milk") isn't one.
fn option(s: &str) -> bool {
    if let Some(r) = s.strip_prefix("--") {
        let word: String = r.chars().take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-').collect();
        let next = r[word.len()..].chars().next();
        return word.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && word.len() >= 2 && next.is_none_or(|c| c.is_whitespace() || c == '=' || c == '[' || c == '<');
    }
    let Some(r) = s.strip_prefix('-') else { return false };
    let mut cs = r.chars();
    cs.next().is_some_and(|c| c.is_ascii_lowercase()) && cs.next().is_none_or(|c| c == ',' || c.is_whitespace())
}

/// How much of a text's lines read as code.
pub fn code_share(text: &str) -> f32 {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('>')).collect();
    if lines.is_empty() {
        return 0.0;
    }
    // An option line counts only beside another code line: one alone is more likely a person's
    // own words than a program's.
    let code: Vec<bool> = lines.iter().map(|l| code_line(l)).collect();
    let alone = |i: usize| option(lines[i].trim()) && !(i > 0 && code[i - 1]) && !(i + 1 < lines.len() && code[i + 1]);
    (0..lines.len()).filter(|&i| code[i] && !alone(i)).count() as f32 / lines.len() as f32
}

/// A fence: three or more backticks or tildes alone on their line (a language name may follow).
fn fence(l: &str) -> bool {
    let t = l.trim();
    let mark = t.chars().next().filter(|c| matches!(c, '`' | '~'));
    let Some(mark) = mark else { return false };
    let n = t.chars().take_while(|c| *c == mark).count();
    let info = &t[n..];
    n >= 3 && info.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '.'))
}

/// A list item at the line's start: its marker as written ("-", "*", "+", "1.", "1)") and the
/// rest.
fn item(l: &str) -> Option<(&str, &str)> {
    let t = l.trim_start();
    for m in ['-', '*', '+'] {
        if t.starts_with(m) && t[1..].starts_with(' ') && !t[1..].trim().is_empty() {
            return Some((&t[..1], &t[2..]));
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if (1..=3).contains(&digits) {
        let rest = &t[digits..];
        if (rest.starts_with(". ") || rest.starts_with(") ")) && !rest[2..].trim().is_empty() {
            return Some((&t[..digits + 1], &t[digits + 2..]));
        }
    }
    None
}

/// A heading: one to six hashes and a space at the line's start; drawn whole, hashes and all.
fn heading(l: &str) -> Option<&str> {
    let t = l.trim();
    let n = t.chars().take_while(|c| *c == '#').count();
    ((1..=6).contains(&n) && t[n..].starts_with(' ') && !t[n..].trim().is_empty()).then_some(t)
}

/// Inline code: a pair of single backticks on one line with something between.
fn inline_code(l: &str) -> bool {
    code_spans(l).next().is_some()
}

/// Byte ranges of `inline code` in one line of text, backticks included: single backticks
/// paired left to right within the line; a doubled backtick is never a marker.
pub fn code_spans(line: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    let b = line.as_bytes();
    let single = move |i: usize| b[i] == b'`' && (i == 0 || b[i - 1] != b'`') && b.get(i + 1) != Some(&b'`');
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < b.len() {
            let a = (at..b.len()).find(|&i| single(i))?;
            let Some(c) = (a + 1..b.len()).find(|&i| single(i)) else {
                at = b.len();
                return None;
            };
            at = c + 1;
            if c > a + 1 && !line[a + 1..c].trim().is_empty() && c - a < 120 {
                return Some(a..c + 1);
            }
        }
        None
    })
}

/// Plain text that is plainly Markdown (what code hosts and issue trackers send): a fence, or at
/// least two kinds of its marks (list items, headings, inline code, [text](link)).
pub fn markdown(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().collect();
    if lines.iter().filter(|l| fence(l)).count() >= 2 {
        return true;
    }
    let kinds = [
        lines.iter().filter(|l| item(l).is_some()).count() >= 2,
        lines.iter().any(|l| heading(l).is_some()),
        lines.iter().filter(|l| inline_code(l)).count() >= 1,
        text.contains("](http"),
    ];
    kinds.iter().filter(|k| **k).count() >= 2
}

/// The reader's blocks with Markdown's structure: fenced code as fixed-width blocks (fences drawn
/// as written, and only when the block closes), runs of code-like lines in machine mail the
/// same, headings and list items as blocks of their own, their marks kept. Quoted and other
/// blocks pass through.
pub fn structure(blocks: Vec<Block>, md: bool, machine: bool) -> Vec<Block> {
    if !md && !machine {
        return blocks;
    }
    let mut out: Vec<Block> = Vec::new();
    for b in blocks {
        if b.kind != Kind::Text || b.level > 0 {
            out.push(b);
            continue;
        }
        let mut text = String::new();
        let flush = |text: &mut String, out: &mut Vec<Block>| {
            let t = std::mem::take(text);
            let t = t.trim_matches('\n');
            if !t.trim().is_empty() {
                out.push(Block { level: b.level, kind: Kind::Text, text: t.to_owned() });
            }
        };
        let lines: Vec<&str> = b.text.split('\n').collect();
        let mut i = 0;
        while i < lines.len() {
            let l = lines[i];
            if md && fence(l) && let Some(end) = (i + 1..lines.len()).find(|&j| fence(lines[j])) {
                flush(&mut text, &mut out);
                out.push(Block { level: b.level, kind: Kind::Code, text: lines[i..=end].join("\n") });
                i = end + 1;
                continue;
            }
            if machine && code_line(l) && i + 1 < lines.len() && code_line(lines[i + 1]) {
                flush(&mut text, &mut out);
                let mut code = Vec::new();
                while i < lines.len() && (code_line(lines[i]) || (lines[i].trim().is_empty() && i + 1 < lines.len() && code_line(lines[i + 1]))) {
                    code.push(lines[i]);
                    i += 1;
                }
                out.push(Block { level: b.level, kind: Kind::Code, text: code.join("\n") });
                continue;
            }
            if md && let Some(h) = heading(l) {
                flush(&mut text, &mut out);
                out.push(Block { level: b.level, kind: Kind::Heading, text: h.to_owned() });
                i += 1;
                continue;
            }
            if md && let Some((marker, rest)) = item(l) {
                flush(&mut text, &mut out);
                // A continuation line indented under the item joins it.
                let mut t = format!("{marker}\u{0}{rest}");
                i += 1;
                while i < lines.len() && lines[i].starts_with("  ") && item(lines[i]).is_none() && !lines[i].trim().is_empty() {
                    t.push(' ');
                    t.push_str(lines[i].trim());
                    i += 1;
                }
                out.push(Block { level: b.level, kind: Kind::Item, text: t });
                continue;
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(l);
            i += 1;
        }
        flush(&mut text, &mut out);
    }
    out
}

/// The prefix of the reader's own links in formatted mail: its own scheme
/// (`inbox_html::READER_SCHEME`) and a token made at each launch, so no sender can write one. The
/// HTML layer keeps only links with it (`inbox_html::set_reader_link_prefix`) and never opens
/// them (`LinkOpen::Reader`); it was a web address at `inbox.invalid` before, which a sender could
/// write and a hover named as a host.
pub fn reader_links() -> &'static str {
    static PREFIX: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PREFIX.get_or_init(|| {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(inbox_core::time::since_epoch().as_nanos());
        // A browser's hash keys are the same on every page: the prefix is the page's own random.
        #[cfg(target_arch = "wasm32")]
        h.write_u64(crate::web::random());
        format!("{}{:016x}/", inbox_html::READER_SCHEME, h.finish())
    })
}

/// The address of the reader's own "Show all N lines" link (`reader_links`, then `show-code/`).
pub fn show_code() -> &'static str {
    static SHOW: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SHOW.get_or_init(|| format!("{}show-code/", reader_links()))
}

/// An address on the stand-in host inbox.invalid (the reader's own link address before this launch's `show_code`), in any case: never opened,
/// copied or spoken as an address, whoever wrote it (a sender can write one too).
pub fn reader_own(url: &str) -> bool {
    inbox_html_rune::reader_own(url)
}

/// A run of code this long or longer folds (a help dump of forty options reads as noise).
pub const CODE_FOLD_MIN: usize = 16;
/// How much of a folded run shows above its "Show all N lines".
pub const CODE_FOLD_KEEP: usize = 12;

/// How a run of code lines is found: from a code line, on while the next one comes within this
/// many lines (an option's description wrapping onto a line of its own doesn't end it).
const CODE_RUN_GAP: usize = 3;

/// The lines of a run of code to show folded: (lines kept, lines in all), for a block's lines
/// as drawn. The run is the longest from `start`.
pub fn code_runs(lines: &[&str]) -> Vec<(usize, usize)> {
    let code: Vec<bool> = lines.iter().map(|l| code_line(l)).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !code[i] {
            i += 1;
            continue;
        }
        let mut last = i;
        let mut j = i + 1;
        while j < lines.len() && j <= last + CODE_RUN_GAP {
            if code[j] {
                last = j;
            }
            j += 1;
        }
        out.push((i, last));
        i = last + 1;
    }
    out
}

/// A formatted message's long runs of code folded after `CODE_FOLD_KEEP` lines, a link of the
/// reader's own in their place ("Show all 40 lines", its address `show_code()…`, which the reader
/// takes for itself and never opens). Lines are the text between line breaks and
/// blocks; a run never crosses a block, so what's cut is whole lines inside one element. None
/// when nothing folds. The text of what shows is unchanged.
pub fn fold_html(html: &[u8]) -> Option<(Vec<u8>, String)> {
    let s = std::str::from_utf8(html).ok()?;
    let lower = s.to_ascii_lowercase();
    // (start, end, visible text) of each line; a block boundary ends a group of lines.
    let mut groups: Vec<Vec<(usize, usize, String)>> = vec![Vec::new()];
    let mut line_start = 0usize;
    let mut text = String::new();
    let mut at = 0usize;
    let mut skip_until: Option<&str> = None;
    let bytes = lower.as_bytes();
    let end_line = |groups: &mut Vec<Vec<(usize, usize, String)>>, start: usize, end: usize, text: &mut String| {
        let t = entities(&std::mem::take(text));
        groups.last_mut().map(|g| g.push((start, end, drawn_line(&t))));
    };
    while at < s.len() {
        // A tag starts at "<" before a letter, "/" or "!"; any other "<" is text ("I <3 you").
        let starts_tag = bytes[at] == b'<' && bytes.get(at + 1).is_some_and(|b| b.is_ascii_alphabetic() || *b == b'/' || *b == b'!');
        if starts_tag && lower[at..].starts_with("<!--") {
            // A comment (Outlook's conditional ones too) is one unit: nothing inside it is a line.
            at = lower[at..].find("-->").map_or(s.len(), |i| at + i + 3);
            continue;
        }
        if starts_tag {
            let close = tag_end(&lower, at);
            // Its inside, without the ">" (a tag that never closes runs to the end).
            let inner = if close > at + 1 && bytes[close - 1] == b'>' { close - 1 } else { close };
            let tag = &lower[at + 1..inner];
            let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            if let Some(stop) = skip_until {
                if tag.starts_with('/') && name == stop {
                    skip_until = None;
                }
                at = close;
                line_start = at;
                continue;
            }
            match name.as_str() {
                "style" | "script" | "title" | "head" | "pre" | "textarea" | "noscript" | "xmp" | "template" | "iframe" if !tag.starts_with('/') => {
                    end_line(&mut groups, line_start, at, &mut text);
                    groups.push(Vec::new());
                    skip_until = Some(match name.as_str() {
                        "style" => "style",
                        "script" => "script",
                        "title" => "title",
                        "head" => "head",
                        "textarea" => "textarea",
                        "noscript" => "noscript",
                        "xmp" => "xmp",
                        "template" => "template",
                        "iframe" => "iframe",
                        _ => "pre",
                    });
                }
                "br" => {
                    end_line(&mut groups, line_start, at, &mut text);
                    line_start = close;
                }
                "p" | "div" | "li" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table" | "tr" | "td" | "th" | "blockquote" | "section" | "article" | "header" | "footer" | "hr" | "body" | "html" | "dl" | "dt" | "dd" | "tbody" | "thead" => {
                    end_line(&mut groups, line_start, at, &mut text);
                    groups.push(Vec::new());
                    line_start = close;
                }
                _ => {}
            }
            at = close;
            continue;
        }
        let ch = s[at..].chars().next()?;
        if skip_until.is_none() {
            text.push(ch);
        }
        at += ch.len_utf8();
    }
    end_line(&mut groups, line_start, s.len(), &mut text);
    // The cuts, last first so earlier offsets hold.
    let href = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        html.hash(&mut h);
        format!("{}{:x}", show_code(), h.finish())
    };
    let mut cuts: Vec<(usize, usize, usize)> = Vec::new();
    for g in &groups {
        let lines: Vec<&str> = g.iter().map(|(_, _, t)| t.as_str()).collect();
        for (a, b) in code_runs(&lines) {
            let shown: Vec<usize> = (a..=b).filter(|&i| !lines[i].trim().is_empty()).collect();
            if shown.len() < CODE_FOLD_MIN {
                continue;
            }
            let from = shown[CODE_FOLD_KEEP];
            cuts.push((g[from].0, g[b].1, shown.len()));
        }
    }
    if cuts.is_empty() {
        return None;
    }
    let mut out = s.to_owned();
    for (from, to, n) in cuts.into_iter().rev() {
        out.replace_range(from..to, &format!("<a href=\"{href}\">Show all {n} lines</a>"));
    }
    Some((out.into_bytes(), href))
}

/// Where the tag starting at `at` ends (after its ">"), past ">" inside quoted attribute values;
/// the end of the text when it never closes.
fn tag_end(lower: &str, at: usize) -> usize {
    let mut quote: Option<u8> = None;
    for (i, &b) in lower.as_bytes()[at..].iter().enumerate() {
        match (quote, b) {
            (Some(q), b) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'>') => return at + i + 1,
            _ => {}
        }
    }
    lower.len()
}

/// The entities a line's text needs to be read as drawn, numeric ones too.
fn entities(t: &str) -> String {
    let named = t.replace("&nbsp;", "\u{a0}").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
    let mut out = String::with_capacity(named.len());
    let mut rest = named.as_str();
    while let Some(i) = rest.find("&#") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let (hex, digits) = match after.strip_prefix(['x', 'X']) {
            Some(h) => (true, h),
            None => (false, after),
        };
        let n: String = digits.chars().take_while(|c| if hex { c.is_ascii_hexdigit() } else { c.is_ascii_digit() }).collect();
        let code = u32::from_str_radix(&n, if hex { 16 } else { 10 }).ok().and_then(char::from_u32);
        match (code, digits[n.len()..].strip_prefix(';')) {
            (Some(c), Some(tail)) if !n.is_empty() => {
                out.push(c);
                rest = tail;
            }
            _ => {
                out.push_str("&#");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.replace("&amp;", "&")
}

/// A line as drawn: spaces and newlines collapsed, no-break spaces leading it kept as its indent
/// (as `inbox_html`'s code pass reads it).
fn drawn_line(raw: &str) -> String {
    let t = raw.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let lead = t.chars().take_while(|&c| c == '\u{a0}').count();
    let rest: Vec<&str> = t.split(|c: char| c.is_ascii_whitespace()).filter(|w| !w.is_empty()).collect();
    format!("{}{}", " ".repeat(lead), rest.join(" ").trim_start_matches('\u{a0}'))
}
