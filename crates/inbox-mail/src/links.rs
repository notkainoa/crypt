//! Message destinations as data; nothing here opens a link or fetches it.
use std::ops::Range;

/// A run of text with the ranges that are links, and where each goes.
pub struct Linked {
    pub text: String,
    pub links: Vec<(Range<usize>, String)>,
}

fn url_end(s: &str) -> usize {
    let mut end = s.find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"').unwrap_or(s.len());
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
    // Trailing punctuation belongs to the sentence; a closing bracket only when it opened in it.
    loop {
        let Some(c) = s[..end].chars().last() else { break };
        if ".,;:!?'*".contains(c) {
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

/// An email address around the "@" at byte at.
fn email_at(s: &str, at: usize) -> Option<Range<usize>> {
    let b = s.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || b"._%+-".contains(&c);
    let mut a = at;
    while a > 0 && word(b[a - 1]) {
        a -= 1;
    }
    let mut z = at + 1;
    while z < b.len() && (b[z].is_ascii_alphanumeric() || b"-.".contains(&b[z])) {
        z += 1;
    }
    while z > at + 1 && b[z - 1] == b'.' {
        z -= 1;
    }
    let domain = &s[at + 1..z];
    (a < at && domain.contains('.') && !domain.starts_with('.')).then_some(a..z)
}

/// Strips trailing spaces/tabs or a single line break (never a blank line) from the end of `text`,
/// returning the byte index where the label before `<url>` ends, if any.
fn angle_label_range(text: &str, links: &[(Range<usize>, String)]) -> Option<(Range<usize>, usize)> {
    let trimmed_same = text.trim_end_matches([' ', '\t']);
    let sep_start = if let Some(before_nl) = trimmed_same.strip_suffix('\n') {
        let before_nl = before_nl.trim_end_matches([' ', '\t']);
        // Never cross a paragraph break (blank line).
        if before_nl.is_empty() || before_nl.ends_with('\n') {
            return None;
        }
        before_nl.len()
    } else if trimmed_same.len() < text.len() {
        trimmed_same.len()
    } else {
        return None;
    };

    let prev_link_end = links.last().map_or(0, |(r, _)| r.end).min(sep_start);
    let (mut start, after_prev_link) = match text[prev_link_end..sep_start].rfind('\n') {
        Some(p) => (prev_link_end + p + 1, false),
        None => (prev_link_end, prev_link_end > 0 && text.as_bytes()[prev_link_end - 1] != b'\n'),
    };
    let base_start = start;

    // Stop after clause/sentence boundaries within the same line.
    let slice = &text[start..sep_start];
    for delim in [". ", "! ", "? ", ": ", "; ", "• ", "· ", "| ", "— ", "– ", " - ", " (", " ["] {
        if let Some(pos) = slice.rfind(delim) {
            start = start.max(base_start + pos + delim.len());
        }
    }
    // Trim leading spaces and conjunctions left right after a previous link on the same line.
    while start < sep_start && matches!(text.as_bytes()[start], b' ' | b'\t' | b',' | b';' | b'(' | b'[') {
        start += 1;
    }
    if after_prev_link && start >= prev_link_end {
        for conj in ["and ", "or ", "& "] {
            if text[start..sep_start].get(..conj.len()).is_some_and(|p| p.eq_ignore_ascii_case(conj)) {
                start += conj.len();
                while start < sep_start && matches!(text.as_bytes()[start], b' ' | b'\t') {
                    start += 1;
                }
            }
        }
    }

    let cand = text[start..sep_start].trim_end_matches([' ', '\t']);
    let end = start + cand.len();
    if cand.is_empty() || !cand.chars().any(char::is_alphanumeric) {
        return None;
    }
    if cand.chars().count() > 100 || cand.split_whitespace().count() > 14 {
        return None;
    }
    if cand.contains("://") || cand.contains("www.") {
        return None;
    }
    if cand.ends_with([':', '.', '!', '?', ',', ';', '(', '[', '—', '–', '-', '|', '•', '·']) {
        return None;
    }
    let words: Vec<&str> = cand.split_whitespace().collect();
    if words.len() >= 3 {
        let last = words.last().unwrap_or(&"").trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase();
        if matches!(
            last.as_str(),
            "at" | "to" | "on" | "in" | "from" | "via" | "see" | "visit" | "check" | "open" | "is" | "are" | "was" | "of" | "for" | "with" | "or" | "and" | "by"
        ) {
            return None;
        }
    }
    Some((start..end, end))
}

/// A Gmail/Outlook phone echo like `<(202)%20555-0147>` or `<tel:...>` right after a phone number.
fn phone_echo(inside: &str, text: &str) -> bool {
    let tel = inside.starts_with("tel:") && inside.len() > 4;
    let encoded_phone = inside.contains("%20")
        && inside.chars().any(|c| c.is_ascii_digit())
        && inside.chars().all(|c| c.is_ascii_digit() || "()+-%. ".contains(c));
    (tel || encoded_phone) && text.trim_end_matches([' ', '\t']).ends_with(|c: char| c.is_ascii_digit())
}

/// Finds the links in plain text: `Text <https://…>` (shown as its label, URL hidden), bare
/// `<https://…>` (shown without angle brackets), bare web addresses, and email addresses
/// (`addr <mailto:addr>` loses the repeat).
pub fn linkify(s: &str, refs: &[(String, String)]) -> Linked {
    let mut text = String::with_capacity(s.len());
    let mut links = Vec::new();
    let mut i = 0;
    let b = s.as_bytes();
    let _ = refs;
    while i < s.len() {
        let rest = &s[i..];
        if b[i] == b'<'
            && let Some(close) = rest[1..]
                .find(['>', '\n', '\r', '<'])
                .filter(|&p| rest.as_bytes()[1 + p] == b'>')
                .map(|p| p + 1)
        {
            let inside = rest[1..close].trim();
            if (inside.starts_with("https://") || inside.starts_with("http://"))
                && inside.len() > 8
                && !inside.chars().any(char::is_whitespace)
            {
                if let Some((label, trunc_to)) = angle_label_range(&text, &links) {
                    text.truncate(trunc_to);
                    links.push((label, inside.to_owned()));
                } else {
                    let at = text.len();
                    text.push_str(inside);
                    links.push((at..text.len(), inside.to_owned()));
                }
                i += close + 1;
                continue;
            }
            if let Some(addr) = inside.strip_prefix("mailto:")
                && addr.contains('@')
                && !addr.chars().any(char::is_whitespace)
            {
                let trimmed = text.trim_end_matches([' ', '\t', '\n']);
                if trimmed.len() >= addr.len()
                    && trimmed.is_char_boundary(trimmed.len() - addr.len())
                    && trimmed[trimmed.len() - addr.len()..].eq_ignore_ascii_case(addr)
                {
                    // Duplicate `name@x.com <mailto:name@x.com>`: drop the repeat.
                    text.truncate(trimmed.len());
                } else if let Some((label, trunc_to)) = angle_label_range(&text, &links) {
                    text.truncate(trunc_to);
                    links.push((label, inside.to_owned()));
                } else {
                    let at = text.len();
                    text.push_str(addr);
                    links.push((at..text.len(), inside.to_owned()));
                }
                i += close + 1;
                continue;
            }
            if phone_echo(inside, &text) {
                let trunc_to = text.trim_end_matches([' ', '\t']).len();
                text.truncate(trunc_to);
                i += close + 1;
                continue;
            }
        }
        if (rest.starts_with("https://") || rest.starts_with("http://") || rest.starts_with("www.")) && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let end = url_end(rest);
            if end > 8 {
                let url = &rest[..end];
                let at = text.len();
                text.push_str(url);
                let target = if url.starts_with("www.") { format!("https://{url}") } else { url.to_owned() };
                links.push((at..text.len(), target));
                i += end;
                continue;
            }
        }
        if b[i] == b'@'
            && let Some(r) = email_at(s, i)
            && text.ends_with(&s[r.start..i])
            && !links.last().is_some_and(|(l, _): &(Range<usize>, String)| l.end > text.len() - (i - r.start))
        {
            // The address's local part is already in the text: link from there.
            let at = text.len() - (i - r.start);
            text.push_str(&s[i..r.end]);
            let address = s[r.start..r.end].to_owned();
            links.push((at..text.len(), format!("mailto:{address}")));
            i = r.end;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        text.push(c);
        i += c.len_utf8();
    }
    Linked { text, links }
}

/// Read anchor destinations without loading resources or running markup. Keep the same
/// redirector rules for HTML and plain text as Copy Link in the reader.
pub fn destinations(html: Option<&str>, plain: &str) -> (Vec<String>, bool) {
    use html5ever::tokenizer::{BufferQueue, StartTag, Token, TokenSink, TokenSinkResult, Tokenizer, states::RawKind};
    use std::{cell::RefCell, collections::HashSet};

    #[derive(Default)]
    struct Links {
        urls: Vec<String>,
        seen: HashSet<String>,
        truncated: bool,
    }
    impl Links {
        fn add(&mut self, value: &str) {
            let href = value.trim();
            if href.len() > 8192 || href.chars().any(char::is_control) {
                return;
            }
            let Ok(parsed) = url::Url::parse(href) else { return };
            if !matches!(parsed.scheme(), "https" | "http" | "mailto") {
                return;
            }
            let dest = crate::trackers::unwrap(href).unwrap_or_else(|| href.to_owned());
            if self.seen.contains(&dest) {
                return;
            }
            if self.urls.len() == 200 {
                self.truncated = true;
                return;
            }
            self.seen.insert(dest.clone());
            self.urls.push(dest);
        }
    }
    #[derive(Default)]
    struct Anchors(RefCell<Links>);
    impl TokenSink for Anchors {
        type Handle = ();
        fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
            if let Token::TagToken(tag) = token
                && tag.kind == StartTag
            {
                match tag.name.as_ref() {
                    "a" | "area" => {
                        if let Some(a) = tag.attrs.iter().find(|a| &*a.name.local == "href") {
                            self.0.borrow_mut().add(a.value.as_ref());
                        }
                    }
                    "plaintext" => return TokenSinkResult::Plaintext,
                    "script" => return TokenSinkResult::RawData(RawKind::ScriptData),
                    "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => return TokenSinkResult::RawData(RawKind::Rawtext),
                    "textarea" | "title" => return TokenSinkResult::RawData(RawKind::Rcdata),
                    _ => (),
                }
            }
            TokenSinkResult::Continue
        }
    }
    let links = if let Some(html) = html {
        let tokenizer = Tokenizer::new(Anchors::default(), Default::default());
        let input = BufferQueue::default();
        input.push_back(html.into());
        let _done = tokenizer.feed(&input);
        tokenizer.end();
        tokenizer.sink.0.into_inner()
    } else {
        let mut links = Links::default();
        for (_, href) in linkify(plain, &[]).links {
            links.add(&href);
        }
        links
    };
    (links.urls, links.truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn linkify_trailing_parens_does_not_hang() {
        let balanced = linkify("See (https://example.com/a(b)).", &[]);
        assert_eq!(balanced.links.len(), 1);
        assert_eq!(balanced.links[0].1, "https://example.com/a(b)");

        let input = format!("https://example.com/{}", ")".repeat(50_000));
        let t = Instant::now();
        let linked = linkify(&input, &[]);
        assert!(t.elapsed() < Duration::from_secs(1), "took {:?}", t.elapsed());
        assert_eq!(linked.links.len(), 1);
        assert_eq!(linked.links[0].1, "https://example.com/");
    }

    #[test]
    fn linkify_unclosed_angle_brackets_do_not_hang() {
        let input = "<".repeat(400_000);
        let t = Instant::now();
        let linked = linkify(&input, &[]);
        assert!(t.elapsed() < Duration::from_secs(1), "took {:?}", t.elapsed());
        assert!(linked.links.is_empty());
    }

    #[test]
    fn linkify_many_angle_links_on_long_line_do_not_hang() {
        let input = format!("{}{}", "a".repeat(800_000), " <https://x.co>".repeat(60_000));
        let t = Instant::now();
        let linked = linkify(&input, &[]);
        assert!(t.elapsed() < Duration::from_secs(1), "took {:?}", t.elapsed());
        assert_eq!(linked.links.len(), 60_000);
    }
}
