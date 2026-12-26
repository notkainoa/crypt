//! Row text as a list shows it: names and previews cleaned once in the engine, so every
//! client gets the same plain words.

/// Characters that take no space or exist only to pad a preheader: zero-width spaces and
/// joiners, direction marks, soft hyphens, the combining grapheme joiner, Hangul fillers,
/// the byte-order mark, braille blanks and the like.
fn invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
        | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E007F}')
}
/// Variation selectors and joiners are only invisible padding when they modify nothing.
fn drop_char(prev: Option<char>, c: char) -> bool {
    if matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{200D}') {
        return prev.is_none_or(|p| p.is_whitespace() || p.is_ascii() || invisible(p));
    }
    invisible(c) || (c.is_control() && !c.is_whitespace())
}
fn entity(name: &str) -> Option<char> {
    Some(match name {
        "nbsp" | "ensp" | "emsp" | "thinsp" => ' ',
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "rsquo" | "lsquo" => '\u{2019}',
        "rdquo" | "ldquo" => '\u{201C}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "hellip" => '\u{2026}',
        "zwnj" | "zwj" | "shy" | "lrm" | "rlm" => '\u{200B}',
        "copy" => '\u{A9}',
        "reg" => '\u{AE}',
        "trade" => '\u{2122}',
        "bull" | "middot" => '\u{B7}',
        _ => {
            let n = name.strip_prefix('#')?;
            let v = match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(v)?
        }
    })
}
struct Out {
    text: String,
    space: bool,
    prev: Option<char>,
    n: usize,
}
impl Out {
    fn push(&mut self, c: char) {
        if c.is_whitespace() || c == '\u{00A0}' {
            self.space = true;
            return;
        }
        if drop_char(self.prev, c) {
            return;
        }
        if self.space && !self.text.is_empty() {
            self.text.push(' ');
            self.n += 1;
        }
        self.space = false;
        self.text.push(c);
        self.n += 1;
        self.prev = Some(c);
    }
}
/// A list row's preview: leftover tags and character references removed, invisible padding
/// dropped, whitespace collapsed to single spaces, at most max characters, never cut inside
/// a character. No ellipsis: the client decides how to end a line. Links read as their words:
/// a web address is dropped, unless it is all the message has, and then its host stands for it.
pub fn preview(s: &str, max: usize) -> String {
    if let Some(host) = only_url(s) {
        return host.chars().take(max).collect();
    }
    let mut o = Out { text: String::with_capacity(s.len().min(max * 4)), space: false, prev: None, n: 0 };
    scan(&mut o, s, max);
    o.text
}
fn scan(o: &mut Out, s: &str, max: usize) {
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if o.n >= max {
            break;
        }
        match c {
            '[' => {
                // A link, a reference's definition or an image placeholder: none leaves markup
                // in a row.
                if let Some(end) = placeholder(s, i) {
                    skip(&mut chars, end);
                    o.space = false;
                } else if let Some(end) = definition(s, i) {
                    skip(&mut chars, end);
                    o.space = false;
                } else if let Some((end, text)) = link(s, i) {
                    scan(o, text, max);
                    skip(&mut chars, end);
                } else {
                    // Keep literal brackets in order references and ticket numbers.
                    o.push(c);
                }
            }
            '<' => {
                // A tag: "<" then a letter, "/" or "!", closed within 400 bytes. An
                // angle-bracketed address ("<https://…>", "<mailto:…>") reads as a tag.
                let rest = &s[i + 1..];
                let tagish = rest.chars().next().is_some_and(|f| f.is_ascii_alphabetic() || f == '/' || f == '!');
                if tagish && let Some(end) = rest.find('>').filter(|&e| e < 400 && !rest[..e].contains('<')) {
                    let name = rest[..end].trim_start_matches(['/', '!']).split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
                    if !name.is_empty() || rest.starts_with("!--") {
                        for _ in 0..rest[..=end].chars().count() {
                            chars.next();
                        }
                        o.space = true;
                        continue;
                    }
                }
                o.push(c);
            }
            '&' => {
                let rest = &s[i + 1..];
                if let Some(end) = rest.find(';').filter(|&e| (2..12).contains(&e))
                    && let Some(d) = entity(&rest[..end])
                {
                    for _ in 0..=end {
                        chars.next();
                    }
                    o.push(d);
                    continue;
                }
                o.push(c);
            }
            'h' | 'H' | 'w' | 'W' if web(&s[i..]) && word_start(s, i) => {
                let end = i + url_end(&s[i..]);
                skip(&mut chars, end);
                o.space = false;
            }
            _ => o.push(c),
        }
    }
}
/// Steps over the rest of what was just read, up to `end`.
fn skip(chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>, end: usize) {
    while chars.peek().is_some_and(|(i, _)| *i < end) {
        chars.next();
    }
}
/// Whether `s` starts with a web address's scheme or "www.".
fn web(s: &str) -> bool {
    ["http://", "https://", "www."].iter().any(|p| s.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p)))
}
/// Whether an address at `at` starts a word: "xhttps://…" and "me@www.x" are words, not addresses.
fn word_start(s: &str, at: usize) -> bool {
    s[..at]
        .chars()
        .next_back()
        .is_none_or(|p| !(p.is_alphanumeric() || matches!(p, '_' | '@' | '.' | '-')))
}
/// Where a web address at the start of `s` ends: white space or a quote, without the sentence's
/// punctuation after it.
fn url_end(s: &str) -> usize {
    let mut end = s.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'')).unwrap_or(s.len());
    let (mut open_p, mut close_p, mut open_b, mut close_b) = (0usize, 0usize, 0usize, 0usize);
    for b in s[..end].bytes() {
        match b {
            b'(' => open_p += 1,
            b')' => close_p += 1,
            b'[' => open_b += 1,
            b']' => close_b += 1,
            _ => {}
        }
    }
    while let Some(c) = s[..end].chars().next_back() {
        if ".,;:!?".contains(c) {
            end -= c.len_utf8();
        } else if c == ')' && open_p < close_p {
            close_p -= 1;
            end -= 1;
        } else if c == ']' && open_b < close_b {
            close_b -= 1;
            end -= 1;
        } else {
            break;
        }
    }
    end
}
/// The host of a message that is only a web address (a shared link, a newsletter's "view
/// online"): the one thing such a row can say.
fn only_url(s: &str) -> Option<&str> {
    let s = s.trim().trim_end_matches(|c: char| c.is_whitespace() || ".,;:!?)]}".contains(c));
    if !web(s) || s.chars().any(char::is_whitespace) {
        return None;
    }
    let rest = s.split_once("://").map_or(s, |(_, r)| r);
    let rest = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    (!host.is_empty()).then_some(host)
}
/// A Markdown link at `at` ("[text](https://…)") or a converter's reference ("[text][1]"), as
/// where it ends and the text a row keeps. Only a web or mail address is a link: brackets
/// around prose stay words.
fn link(s: &str, at: usize) -> Option<(usize, &str)> {
    let open = at + 1;
    let rest = s.get(open..)?;
    let close = rest.find(']').filter(|&n| n < 400 && !rest[..n].contains('\n'))?;
    let text = &rest[..close];
    let after = &rest[close + 1..];
    if let Some(url) = after.strip_prefix('(') {
        let n = url.find(')').filter(|&n| n < 400 && !url[..n].contains('\n'))?;
        let target = &url[..n];
        return (web(target) || target.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("mailto:")))
            .then_some((open + close + n + 3, text));
    }
    let label = after.strip_prefix('[')?;
    let n = label.find(']').filter(|&n| (1..=8).contains(&n) && !label[..n].contains('\n') && label[..n].bytes().all(|b| b.is_ascii_digit()))?;
    Some((open + close + n + 3, text))
}
/// A converter's reference definition at `at` ("[1]: https://…"), where it ends.
fn definition(s: &str, at: usize) -> Option<usize> {
    let rest = &s[at + 1..];
    let close = rest.find(']').filter(|&n| (1..=8).contains(&n) && !rest[..n].contains('\n') && rest[..n].bytes().all(|b| b.is_ascii_digit()))?;
    let colon = rest[close + 1..].strip_prefix(':')?;
    let lead = colon.len() - colon.trim_start().len();
    let url = &colon[lead..];
    if !web(url) {
        return None;
    }
    Some(at + close + lead + url_end(url) + 3)
}
/// An image placeholder at `at` ("[cid:image001.png@…]", "[image: …]"), where it ends.
fn placeholder(s: &str, at: usize) -> Option<usize> {
    let rest = &s[at + 1..];
    if !(rest.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("cid:"))
        || rest.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("image:")))
    {
        return None;
    }
    let n = rest.find(']').filter(|&n| n < 400 && !rest[..n].contains('\n'))?;
    Some(at + n + 2)
}
/// Quotes around a name dropped, however they were nested or left unbalanced: "'Name'",
/// "\"Name\"", “Name”, a stray opening or closing quote alone.
fn unquote(v: &str) -> String {
    const Q: [char; 6] = ['"', '\'', '“', '”', '‘', '’'];
    let mut v = v.trim().to_string();
    loop {
        let before = v.len();
        let first = v.chars().next();
        let last = v.chars().last();
        if let (Some(a), Some(b)) = (first, last)
            && v.chars().count() >= 2
            && Q.contains(&a)
            && Q.contains(&b)
        {
            v = v[a.len_utf8()..v.len() - b.len_utf8()].trim().to_string();
        } else if let Some(a) = first
            && Q.contains(&a)
            && !v[a.len_utf8()..].contains(a)
        {
            v = v[a.len_utf8()..].trim().to_string();
        } else if let Some(b) = last
            && Q.contains(&b)
            && !v[..v.len() - b.len_utf8()].contains(b)
            && b != '\''
        {
            v = v[..v.len() - b.len_utf8()].trim().to_string();
        }
        if v.len() == before {
            return v;
        }
    }
}
/// A clean display name: quotes around the whole name dropped, invisible characters removed,
/// whitespace collapsed. None when nothing readable is left or the "name" is just the address.
pub fn clean_name(name: &str, address: Option<&str>) -> Option<String> {
    let mut v = unquote(&preview(name, 512));
    // "'Name' via List" (Google Groups and other relays): the quotes are around the name only.
    if let Some((who, group)) = v.split_once(" via ") {
        v = format!("{} via {}", unquote(who), unquote(group));
    }
    // "Name <a@b>" stored as the name itself.
    if let Some(open) = v.rfind(" <")
        && v.ends_with('>')
        && v[open..].contains('@')
    {
        v.truncate(open);
        v = v.trim().trim_matches('"').trim().to_string();
    }
    if v.is_empty() || v.chars().all(|c| !c.is_alphanumeric()) {
        return None;
    }
    if address.is_some_and(|a| v.eq_ignore_ascii_case(a.trim())) {
        return None;
    }
    Some(v)
}
/// A From rewritten by a forwarding group or network: "Someone via Group". The address is
/// the group's, so it says nothing about who wrote the message.
pub fn relayed(name: &str) -> bool {
    name.rsplit_once(" via ").is_some_and(|(who, group)| !who.trim().is_empty() && !group.trim().is_empty() && !group.trim().contains(' '))
}
/// The name a row shows for a person: their own clean name, else their whole address (local
/// part and domain, never shortened here), else "Unknown sender".
pub fn best_name(name: &str, address: Option<&str>) -> String {
    clean_name(name, address)
        .or_else(|| address.map(|a| a.trim().to_string()).filter(|a| !a.is_empty()))
        .or_else(|| {
            let v = preview(name, 512);
            (!v.is_empty()).then_some(v)
        })
        .unwrap_or_else(|| "Unknown sender".into())
}

#[cfg(test)]
mod url_end_tests {
    use super::*;

    #[test]
    fn preview_keeps_balanced_brackets_and_trims_outer_punctuation() {
        assert_eq!(preview("See (https://en.wikipedia.org/wiki/Rust_(lang)) done", 512), "See () done");
        assert_eq!(preview("Read [https://example.test/a[1]]. Next.", 512), "Read []. Next.");
    }
}
