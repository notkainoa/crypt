//! What a mail's HTML says to whoever looks at it, for the impostor guard: what it asks for must be
//! found however the sender built it. One reading can be led astray (words hidden inside a word, words
//! that only look hidden, a comment that isn't one), so there are several, each wrong in another way,
//! and whatever any of them finds is there. Text drawn as a picture can't be read.

use crate::ai::preextract::{decode_entities, extract_attr, has_attr_name, style_is_hidden};
use std::collections::HashMap;

/// The text of a mail's HTML, each way it may be read: every word in it, seen or not; then what is
/// seen, with and without the styles only some screens use, and with and without its white words.
pub(crate) fn readings(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut out = vec![every_word(html)];
    for media in [false, true] {
        let sheet = sheet(&lower, media);
        for white in [false, true] {
            let text = seen(html, &lower, &sheet, white);
            if !out.contains(&text) {
                out.push(text);
            }
        }
    }
    out
}

/// A text as the eye takes it: lower case, no accents or letters that show nothing, look-alike letters as
/// the ones they look like, single spaces.
pub(crate) fn as_read(text: &str) -> String {
    let text: String = crate::ai::preextract::fold_confusables(text).chars().map(printed).collect();
    inbox_store::people::fold(&text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The plain letter of a bold, slanted or typewriter one that is a character of its own.
fn printed(c: char) -> char {
    let n = u32::from(c);
    if (0x1D400..=0x1D6A3).contains(&n) {
        let at = u8::try_from((n - 0x1D400) % 52).unwrap_or(0);
        return char::from(if at < 26 { b'A' + at } else { b'a' + at - 26 });
    }
    c
}

/// Elements that don't break a line of text.
const INLINE: &[&str] = &["a", "abbr", "b", "bdi", "bdo", "big", "cite", "code", "del", "dfn", "em", "font", "i", "ins", "kbd", "label", "mark", "q", "s", "samp", "small", "span", "strike", "strong", "sub", "sup", "tt", "u", "var", "wbr"];
/// Elements that hold nothing.
const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

/// Every word between tags, whatever holds it: also in comments, styles and hidden elements.
fn every_word(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    // Whether a tag still ends somewhere: looked for from every "<", it would be looked for forever.
    let last = html.rfind('>').unwrap_or(0);
    while let Some(at) = rest.find('<') {
        out.push_str(&decode_entities(&rest[..at]));
        rest = &rest[at + 1..];
        if let Some(inside) = rest.strip_prefix("!--") {
            rest = inside;
        } else if !rest.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')) {
            out.push('<');
        } else if let Some(end) = (html.len() - rest.len() <= last).then(|| rest.find('>')).flatten() {
            if !INLINE.contains(&name_of(&rest[..end]).to_ascii_lowercase().as_str()) {
                out.push(' ');
            }
            rest = &rest[end + 1..];
        }
    }
    out.push_str(&decode_entities(rest));
    out
}

/// A tag's name, from what follows its "<".
fn name_of(tag: &str) -> &str {
    let tag = tag.trim_start_matches('/');
    &tag[..tag.find(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>')).unwrap_or(tag.len())]
}

/// What a style does to the words under it: not shown, or its colour on a white page is (`Some(true)`)
/// or isn't white.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Look {
    hidden: bool,
    white: Option<bool>,
}

impl Look {
    fn of(style: &str) -> Look {
        let mut look = Look { hidden: style_is_hidden(style), white: None };
        for (name, value) in style.split(';').filter_map(|d| d.split_once(':')) {
            let value = value.to_ascii_lowercase();
            let value = value.trim().trim_end_matches("!important").trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "font-size" => look.hidden |= tiny(value),
                "font" => look.hidden |= value.split([' ', '/']).any(tiny),
                "color" => look.white = Some(white(value)),
                _ => {}
            }
        }
        look
    }
    /// This, and `over` where that says something.
    fn with(self, over: Look) -> Look {
        Look { hidden: self.hidden || over.hidden, white: over.white.or(self.white) }
    }
}

/// Whether a size is too small to read.
fn tiny(size: &str) -> bool {
    let at = size.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))).unwrap_or(size.len());
    let (n, unit) = size.split_at(at);
    n.parse::<f32>().is_ok_and(|n| n <= match unit { "px" | "pt" => 3.0, "em" | "rem" => 0.25, "%" => 25.0, _ => 0.0 })
}

/// Whether a colour can't be told from a white page.
fn white(colour: &str) -> bool {
    let c: String = colour.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    if ["white", "snow", "ivory", "whitesmoke", "ghostwhite", "floralwhite", "mintcream", "azure", "aliceblue", "transparent"].contains(&c.as_str()) {
        return true;
    }
    if let Some(hex) = c.strip_prefix('#') {
        // A letter for each of red, green and blue, or two; what follows is how much shows.
        let each = if hex.len() < 6 { 1 } else { 2 };
        let digits: Vec<char> = hex.chars().step_by(each).take(3).collect();
        return digits.len() == 3 && digits.iter().all(|d| matches!(d, 'e' | 'f'));
    }
    let Some(numbers) = c.strip_prefix("rgba(").or_else(|| c.strip_prefix("rgb(")) else { return false };
    let of = |n: &str| n.strip_suffix('%').map_or_else(|| n.parse::<f32>().ok(), |p| p.parse::<f32>().ok().map(|p| p * 2.55));
    let n: Vec<f32> = numbers.trim_end_matches(')').split(',').filter_map(of).collect();
    n.len() >= 3 && (n[..3].iter().all(|n| *n >= 224.0) || n.get(3).is_some_and(|shows| *shows <= 0.05))
}

/// What the mail's own style sheets do to a class (".x"), an id ("#x") or an element ("x").
fn sheet(lower: &str, media: bool) -> HashMap<String, Look> {
    let mut found = HashMap::new();
    let mut rest = lower;
    while let Some(at) = rest.find("<style") {
        let Some(open) = rest[at..].find('>') else { break };
        rest = &rest[at + open + 1..];
        let end = rest.find("</style").unwrap_or(rest.len());
        let mut css = String::with_capacity(end);
        let mut left = &rest[..end];
        while let Some(from) = left.find("/*") {
            css.push_str(&left[..from]);
            left = left[from + 2..].split_once("*/").map_or("", |(_, after)| after);
        }
        css.push_str(left);
        rules(&css, media, 0, &mut found);
        rest = &rest[end..];
    }
    found
}

/// The rules of a style sheet, those for some screens only (`@media`) where `media`.
fn rules(css: &str, media: bool, depth: usize, found: &mut HashMap<String, Look>) {
    let mut rest = css;
    while let Some(open) = rest.find('{') {
        // (What stands before it ends a line of its own: "@import ...;".)
        let head = rest[..open].rsplit(';').next().unwrap_or("").trim();
        let body = &rest[open + 1..];
        if head.starts_with('@') {
            let mut level = 1usize;
            let end = body.bytes().position(|b| {
                match b {
                    b'{' => level += 1,
                    b'}' => level -= 1,
                    _ => {}
                }
                level == 0
            });
            let end = end.unwrap_or(body.len());
            if media && depth < 4 && (head.starts_with("@media") || head.starts_with("@supports")) {
                rules(&body[..end], media, depth + 1, found);
            }
            rest = body.get(end + 1..).unwrap_or("");
            continue;
        }
        let end = body.find('}').unwrap_or(body.len());
        let look = Look::of(&body[..end]);
        if look != Look::default() {
            for last in head.split(',').filter_map(|s| s.split([' ', '>', '+', '~', '\n', '\t']).rfind(|p| !p.is_empty())) {
                let last = last.split(':').next().unwrap_or("");
                let start = last.find(['.', '#']).unwrap_or(0);
                // "p.x" by its class, "p" by its name.
                for (n, _) in last.match_indices(['.', '#']).chain((start == 0 && !last.starts_with(['.', '#'])).then_some((0, ""))) {
                    let name = &last[n..];
                    let name = &name[..name.char_indices().skip(1).find(|(_, c)| matches!(c, '.' | '#' | '[')).map_or(name.len(), |(i, _)| i)];
                    let kept: &mut Look = found.entry(name.to_owned()).or_default();
                    *kept = kept.with(look);
                }
            }
        }
        rest = body.get(end + 1..).unwrap_or("");
    }
}

/// The words that are seen: without what isn't shown, and without white ones where `white` leaves them out.
fn seen(html: &str, lower: &str, sheet: &HashMap<String, Look>, white: bool) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    // The elements open here, each with what it and those around it do to their words. How many there are
    // of a name, so an end without a beginning looks for none.
    let mut open: Vec<(&str, Look)> = Vec::new();
    let mut count: HashMap<&str, usize> = HashMap::new();
    let close = |open: &mut Vec<(&str, Look)>, count: &mut HashMap<&str, usize>, name: &str| {
        if count.get(name).is_none_or(|n| *n == 0) {
            return;
        }
        while let Some((was, _)) = open.pop() {
            if let Some(n) = count.get_mut(was) {
                *n -= 1;
            }
            if was == name {
                break;
            }
        }
    };
    let mut i = 0;
    while i < html.len() {
        let now = open.last().map_or(Look::default(), |o| o.1);
        let shows = !now.hidden && !(white && now.white == Some(true));
        let next = html[i..].find('<').map_or(html.len(), |at| i + at);
        if shows {
            out.push_str(&decode_entities(&html[i..next]));
        }
        i = next + 1;
        let Some(rest) = html.get(i..) else { break };
        if let Some(comment) = rest.strip_prefix("!--") {
            let Some(end) = comment_end(comment) else { break };
            i += 3 + end;
            continue;
        }
        if !rest.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')) {
            if shows && next < html.len() {
                out.push('<');
            }
            continue;
        }
        let Some(end) = tag_end(rest) else { break };
        let (tag, name) = (&rest[..end], name_of(&lower[i..i + end]));
        i += end + 1;
        if !INLINE.contains(&name) && shows {
            out.push(' ');
        }
        if tag.starts_with(['!', '?']) || VOID.contains(&name) {
            continue;
        }
        if tag.starts_with('/') {
            close(&mut open, &mut count, name);
            continue;
        }
        if matches!(name, "script" | "style" | "title") {
            let Some(end) = lower[i..].find(&format!("</{name}")) else { break };
            i += end;
            continue;
        }
        // One paragraph ends the one before it.
        if name == "p" {
            close(&mut open, &mut count, name);
        }
        let around = open.last().map_or(Look::default(), |o| o.1);
        let look = around.with(look_of(name, &tag[name.len()..], sheet));
        open.push((name, look));
        *count.entry(name).or_default() += 1;
    }
    out
}

/// What an element's own marks and the style sheets do to its words.
fn look_of(name: &str, attrs: &str, sheet: &HashMap<String, Look>) -> Look {
    let mut look = sheet.get(name).copied().unwrap_or_default();
    if name == "template" {
        look.hidden = true;
    }
    if attrs.trim().is_empty() {
        return look;
    }
    let value = |name: &str| extract_attr(attrs, name).map(|v| decode_entities(&v).to_ascii_lowercase());
    for class in value("class").unwrap_or_default().split_whitespace() {
        look = look.with(sheet.get(&format!(".{class}")).copied().unwrap_or_default());
    }
    if let Some(id) = value("id") {
        look = look.with(sheet.get(&format!("#{}", id.trim())).copied().unwrap_or_default());
    }
    if let Some(colour) = value("color") {
        look.white = Some(white(colour.trim()));
    }
    if let Some(style) = value("style") {
        look = look.with(Look::of(&style));
    }
    look.hidden |= has_attr_name(attrs, "hidden");
    look
}

/// Where the words after a comment begin, from what follows its "<!--". "<!-->" is a whole one.
fn comment_end(rest: &str) -> Option<usize> {
    if rest.starts_with('>') {
        return Some(1);
    }
    if rest.starts_with("->") {
        return Some(2);
    }
    let mut from = 0;
    while let Some(at) = rest[from..].find("--") {
        let after = from + at + 2;
        if rest[after..].starts_with('>') {
            return Some(after + 1);
        }
        if rest[after..].starts_with("!>") {
            return Some(after + 2);
        }
        from = after - 1;
    }
    None
}

/// Where a tag ends: at its ">", but not at one inside a value in quotes.
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    let mut value = false;
    for (at, b) in rest.bytes().enumerate() {
        match (quote, b) {
            (Some(q), b) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'>') => return Some(at),
            (None, b'=') => value = true,
            (None, b'"' | b'\'') if value => {
                quote = Some(b);
                value = false;
            }
            (None, b) if b.is_ascii_whitespace() => {}
            (None, _) => value = false,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(html: &str) -> bool {
        readings(html).iter().any(|t| as_read(t).contains("gift card"))
    }

    #[test]
    fn what_is_seen_is_found_however_its_built() {
        let long = format!("<div style=\"display:none\">{}</div><p>a gift card</p>", "word ".repeat(30_000));
        for html in [
            "<p>a gift card</p>",
            "a gift<br>card",
            "a gi<b>ft</b> card",
            "gi<span style=\"display:none\">zz</span>ft card",
            "gi<span style='font-size:1px;color:#fff'>zz</span>ft card",
            "gi<span style='font:1px/1 arial'>zz</span>ft card",
            "gi<font color=white>zz</font>ft card",
            "gi<span style='color: rgb(255, 255, 255)'>zz</span>ft card",
            "gi<i hidden>zz</i>ft card",
            "<style>.q{display:none}</style>gi<i class='a q'>zz</i>ft card",
            "<style>/* x */ p i.q, b { font-size:0 }</style>gi<i class=q>zz</i>ft card",
            "<style>@media screen{.q{display:none}}</style>gi<i class=q>zz</i>ft card",
            "<style>@media print{.y{display:none}} .q{display:none}</style><p class=y>gi<i class=q>zz</i>ft card</p>",
            "<div style='color:#fff'>x<span style='color:#000'>gi<i style='color:#fff'>zz</i>ft card</span></div>",
            "<p hidden>x<p>gi<i hidden>zz</i>ft card",
            "<!--><p>a gift card</p><!-- x -->",
            "<!-- a --!>gi<i hidden>z</i>ft card<!-- x -->",
            "<title>x</title><svg><text>a gift card</text></svg>",
            "<p \">a gift card</p>",
            "<div class=preheader aria-hidden=true>gi<i hidden>zz</i>ft card</div>",
            "gift&nbsp;card",
            "g&#8203;ift card",
            "gi&shy;<span style=\"display:none\">zz</span>ft card",
            "gi&zwnj;<i hidden>zz</i>f&zwj;t&ZeroWidthSpace; ca&NoBreak;rd",
            "g\u{ad}ift\u{a0}card",
            "gіft саrd",
            "𝗴𝗶𝗳𝘁 𝗰𝗮𝗿𝗱",
            "gíft card",
            long.as_str(),
        ] {
            assert!(found(html), "{:.200}: {:?}", html, readings(html).iter().map(|t| as_read(t).chars().take(80).collect::<String>()).collect::<Vec<_>>());
        }
    }

    #[test]
    fn what_isnt_there_isnt_found() {
        for html in ["", "<", "<p>a gift for you</p><p>your card</p>", "<a href=\"https://shop.example/gift card\">Shop</a>", "a < b", "<!--", "<p"] {
            assert!(!found(html), "{html}");
        }
    }

    /// Whatever a sender writes, it takes no more than a moment.
    #[test]
    fn no_mail_keeps_it_busy() {
        for piece in ["<!---->", "<!--", "<b>", "</b>", "<b></i>", "<p hidden>", "<style>a{", "@media{", "&", "<", "<a", "<a \"", "<style>.a,.b{color:red}</style>", "<b class='a b c'>x", "--!", "\""] {
            let html = piece.repeat(400_000 / piece.len());
            let from = std::time::Instant::now();
            let _ = readings(&html);
            assert!(from.elapsed().as_secs() < 5, "{piece}: {:?}", from.elapsed());
        }
        let nested = format!("<style>{}</style>x", "@media{".repeat(50_000));
        let from = std::time::Instant::now();
        let _ = readings(&nested);
        assert!(from.elapsed().as_secs() < 5, "{:?}", from.elapsed());
    }
}
