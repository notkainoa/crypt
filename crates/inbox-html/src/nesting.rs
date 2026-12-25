//! A cap on how many boxes a message has open at once, before `html5ever` parses it. The parser looks
//! through every open one for each new `<div>` (is a `<p>` to be closed?), so tens of thousands never
//! closed take it minutes, long before `sanitize::clean` can flatten them. What's open is counted as
//! the parser counts it: a guard that read a tag differently was a guard to walk past (a `/` that
//! closes nothing, a made-up name, a stray quote, an end tag the parser ignores).

use std::borrow::Cow;
use std::collections::HashMap;

/// Ordinary mail stays far below; past it, new boxes are left out and their words kept.
const MAX_OPEN: usize = 512;
/// How many the parser may open again by itself (an unclosed `<b>` in every paragraph after it)
/// before the rest of the message is kept as words alone.
const MAX_AGAIN: usize = 50_000;

/// Never open: nothing goes in them.
const VOID: &[&str] = &["area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "image", "img", "input", "keygen", "link", "meta", "param", "source", "track", "wbr"];
/// The page's own, and what a table only takes in its place: the parser opens none of these twice.
const PAGE: &[&str] = &["html", "head", "body", "colgroup"];
/// The parts of a table: opening one closes all that was open in the last, and so does its end tag,
/// if it's open at all.
const CELLS: &[&str] = &["td", "th", "tr", "tbody", "thead", "tfoot", "caption"];
/// Their contents are words up to their end tag, whatever they look like.
const RAW: &[&str] = &["style", "script", "textarea", "title", "xmp", "iframe", "noembed", "noframes"];
/// An end tag looks no further out than these for its box.
const WALLS: &[&str] = &["table", "object", "marquee", "applet", "template"];
/// Closed by their end tag however crossed, moved rather than closed where a block is open in them.
const FORMATTING: &[&str] = &["a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u"];
/// Blocks: an end tag of a name the parser doesn't know stops at one; opening one closes a `<p>`.
const BLOCKS: &[&str] = &[
    "address", "article", "aside", "blockquote", "center", "details", "dialog", "dir", "div", "dl", "fieldset", "figcaption", "figure", "footer", "form", "h1", "header", "hgroup", "listing", "main", "menu", "nav", "ol", "p", "pre", "search", "section", "summary", "ul", "table", "li", "dd", "dt", "button", "select",
];
/// In a drawing, these start the page's own markup again (and so do `</p>` and `</br>`).
const BREAKOUT: &[&str] = &[
    "b", "big", "blockquote", "body", "br", "center", "code", "dd", "div", "dl", "dt", "em", "embed", "h1", "h2", "h3", "h4", "h5", "h6", "head", "hr", "i", "img", "li", "listing", "menu", "meta", "nobr", "ol", "p", "pre", "ruby", "s", "small", "span", "strong", "strike", "sub", "sup", "table", "tt", "u", "ul", "var",
];
/// The parts of a drawing, and of a formula, that hold ordinary markup.
const IN_DRAWING: &[&str] = &["foreignobject", "desc", "title"];
const IN_FORMULA: &[&str] = &["mi", "mo", "mn", "ms", "mtext"];

/// What the boxes directly in an open one are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Inside {
    #[default]
    Page,
    Drawing,
    Formula,
}

/// One open box.
#[derive(Clone, Copy)]
struct Open {
    name: usize,
    /// Whether what's directly in it is a drawing's or a formula's, where a `/` does close a tag.
    inside: Inside,
    /// An end tag of the page looks no further out: a table, or a drawing's part that holds a page.
    wall: bool,
    /// Which of `Stack::styles` it is, for type (`<b>`), and how many of those there were before it.
    style: Option<usize>,
    styles: usize,
    /// Of a table, what's open in it: its caption or rows' group, its row, its cell.
    parts: [&'static str; 3],
}

impl Open {
    /// Type opened before this doesn't open again in it: a cell, a caption, any other wall.
    fn holds_type(&self, table: usize) -> bool {
        self.wall && (self.name != table || !self.parts[2].is_empty() || self.parts[0] == "caption")
    }
}

#[derive(Default)]
struct Stack {
    open: Vec<Open>,
    names: HashMap<String, usize>,
    kinds: Vec<Kind>,
    /// How many of each name were left out and have yet to be closed.
    left_out: HashMap<usize, usize>,
    out: usize,
    /// Type that was opened and not closed by its own end tag, whether its box is still open or not:
    /// (its number, its name, its attributes). The parser opens it again in the next words.
    styles: Vec<(usize, usize, u64)>,
    numbered: usize,
    again: usize,
}

#[derive(Clone, Copy, Default)]
struct Kind {
    formatting: bool,
    block: bool,
}

impl Stack {
    fn id(&mut self, name: &str) -> usize {
        if let Some(&id) = self.names.get(name) {
            return id;
        }
        let id = self.kinds.len();
        self.kinds.push(Kind { formatting: FORMATTING.contains(&name), block: BLOCKS.contains(&name) || name == "noscript" || WALLS.contains(&name) });
        self.names.insert(name.to_owned(), id);
        id
    }
    fn inside(&self) -> Inside {
        self.open.last().map_or(Inside::Page, |o| o.inside)
    }
    fn foreign(&self) -> bool {
        self.inside() != Inside::Page
    }
    fn cut(&mut self, to: usize) {
        self.open.truncate(to);
        // What was left out inside it has gone with it.
        self.left_out.clear();
        self.out = 0;
    }
    /// The nearest open `id`, no further out than a wall.
    fn near(&self, id: usize) -> Option<usize> {
        for (at, o) in self.open.iter().enumerate().rev() {
            if o.name == id {
                return Some(at);
            }
            if o.wall {
                return None;
            }
        }
        None
    }
    /// A part of a table opens or closes: everything open in the last one goes.
    fn cell(&mut self, name: &str, closing: bool) {
        let table = self.id("table");
        let (Some(at), Some(&part)) = (self.near(table), CELLS.iter().find(|c| **c == name)) else {
            return;
        };
        let [group, row, cell] = self.open[at].parts;
        let rows = if matches!(group, "" | "caption") { "tbody" } else { group };
        let now = match (part, closing) {
            ("td" | "th", false) => [rows, "tr", part],
            ("tr", false) => [rows, "tr", ""],
            (_, false) => [part, "", ""],
            // The end of one that isn't open is ignored.
            ("td" | "th", true) if cell == part => [group, row, ""],
            ("tr", true) if row == part => [group, "", ""],
            (_, true) if group == part => ["", "", ""],
            _ => return,
        };
        // Type left open in a cell ends with it.
        if self.open[at].holds_type(table) {
            self.styles.truncate(self.open[at].styles);
        }
        self.open[at].parts = now;
        self.open[at].styles = self.styles.len();
        if at + 1 < self.open.len() {
            self.cut(at + 1);
        }
    }
    /// Where the type of the innermost cell (or other wall) starts in `styles`: nothing in it reaches
    /// the type opened before.
    fn floor(&self) -> usize {
        let table = self.names.get("table").copied().unwrap_or(usize::MAX);
        self.open.iter().rev().find(|o| o.holds_type(table)).map_or(0, |o| o.styles.min(self.styles.len()))
    }
    /// Words, or a box that stands among them: type closed by the way, and not by its end tag, is
    /// opened again first.
    fn again(&mut self) {
        let open = |n: usize| self.open.iter().rev().any(|o| o.style == Some(n));
        let from = self.styles.iter().rposition(|s| open(s.0)).map_or(0, |at| at + 1).max(self.floor());
        if self.open.len() > 2 * MAX_OPEN {
            self.again = MAX_AGAIN + 1;
            return;
        }
        for at in from..self.styles.len() {
            let (n, name, _) = self.styles[at];
            self.open.push(Open { name, inside: Inside::Page, wall: false, style: Some(n), styles: at, parts: [""; 3] });
            self.again += 1;
        }
    }
    /// Type opens: of more than three alike, the parser forgets the first.
    fn style(&mut self, name: usize, attrs: u64) -> usize {
        let alike = |s: &(usize, usize, u64)| s.1 == name && s.2 == attrs;
        let floor = self.floor();
        if self.styles[floor..].iter().filter(|s| alike(s)).count() >= 3
            && let Some(at) = self.styles[floor..].iter().position(alike)
        {
            self.styles.remove(floor + at);
        }
        self.numbered += 1;
        self.styles.push((self.numbered, name, attrs));
        self.numbered
    }
    /// What the parser closes by itself as `name` opens.
    fn make_way(&mut self, name: &str) {
        match name {
            "li" | "dd" | "dt" => {
                let (own, also) = match name {
                    "li" => (self.id("li"), self.id("li")),
                    _ => (self.id("dd"), self.id("dt")),
                };
                let passed = [self.id("address"), self.id("div"), self.id("p")];
                for at in (0..self.open.len()).rev() {
                    let n = self.open[at].name;
                    if n == own || n == also {
                        self.cut(at);
                        break;
                    }
                    if (self.kinds[n].block || self.open[at].wall) && !passed.contains(&n) {
                        break;
                    }
                }
            }
            // A link in a link, a button in a button: the first ends.
            "a" | "nobr" => {
                let id = self.id(name);
                if let Some(at) = self.near(id) {
                    self.open.remove(at);
                }
                let mut at = self.floor();
                while at < self.styles.len() {
                    if self.styles[at].1 == id {
                        self.styles.remove(at);
                    } else {
                        at += 1;
                    }
                }
            }
            "button" => {
                let id = self.id(name);
                if let Some(at) = self.near(id) {
                    self.cut(at);
                }
            }
            "h1" | "option" | "optgroup" => {
                let id = self.id(if name == "h1" { "h1" } else { "option" });
                if self.open.last().is_some_and(|o| o.name == id) {
                    let at = self.open.len() - 1;
                    self.cut(at);
                }
            }
            _ => {}
        }
        if name == "hr" || BLOCKS.contains(&name) && !matches!(name, "button" | "select") {
            let (p, button) = (self.id("p"), self.id("button"));
            for at in (0..self.open.len()).rev() {
                let n = self.open[at].name;
                if n == p {
                    self.cut(at);
                    break;
                }
                if n == button || self.open[at].wall {
                    break;
                }
            }
        }
    }
    /// An end tag. Whether it stays in the message (one of a box left out goes with it).
    fn close(&mut self, name: &str) -> bool {
        let id = self.id(name);
        if let Some(n) = self.left_out.get_mut(&id).filter(|n| **n > 0) {
            *n -= 1;
            self.out -= 1;
            return false;
        }
        let kind = self.kinds[id];
        if kind.formatting && !self.foreign() {
            // The last one of its name ends, wherever its box is.
            let floor = self.floor();
            let last = self.styles[floor..].iter().rposition(|s| s.1 == id).map(|at| self.styles.remove(floor + at).0);
            if last.is_some_and(|n| !self.open.iter().any(|o| o.style == Some(n))) {
                return true;
            }
        }
        for at in (0..self.open.len()).rev() {
            let o = self.open[at];
            let k = self.kinds[o.name];
            if o.name == id {
                // Crossed with a block, it's taken out from around it and the block stays open.
                if kind.formatting && self.open[at + 1..].iter().any(|x| self.kinds[x.name].block || x.wall) {
                    self.open.remove(at);
                } else {
                    let table = self.names.get("table").copied().unwrap_or(usize::MAX);
                    if o.holds_type(table) {
                        self.styles.truncate(o.styles);
                    }
                    self.cut(at);
                }
                break;
            }
            // Ignored: the box isn't in reach.
            if o.wall && !(name == "table" && o.inside == Inside::Page && self.names.get("table") == Some(&o.name)) || k.block && !kind.block && !kind.formatting && !self.foreign() {
                break;
            }
        }
        true
    }
}

/// A tag as the parser reads it.
struct Tag {
    end: usize,
    closing: bool,
    slash: bool,
    name: String,
    /// Its attributes, told from others' (`Stack::style`).
    attrs: u64,
    /// They say it holds a page (a formula's `<annotation-xml encoding="text/html">`).
    page: bool,
}

/// The tag that starts at `at` (a `<`), or where to go on when it's no tag; None at the message's end.
fn tag(b: &[u8], at: usize, foreign: bool) -> Option<Result<Tag, usize>> {
    let find = |from: usize, what: &[u8]| b.get(from..).and_then(|r| r.windows(what.len()).position(|w| w == what)).map(|n| from + n);
    let next = *b.get(at + 1)?;
    if next == b'!' {
        let rest = &b[at + 2..];
        if rest.starts_with(b"--") {
            return crate::preprocess::comment_end(b, at).map(Err);
        }
        if foreign && rest.starts_with(b"[CDATA[") {
            return find(at + 9, b"]]>").map(|n| Err(n + 3));
        }
        return find(at + 2, b">").map(|n| Err(n + 1));
    }
    if next == b'?' {
        return find(at + 1, b">").map(|n| Err(n + 1));
    }
    let closing = next == b'/';
    let mut i = at + 1 + usize::from(closing);
    match b.get(i)? {
        c if c.is_ascii_alphabetic() => {}
        b'>' if closing => return Some(Err(i + 1)),
        _ if closing => return find(i, b">").map(|n| Err(n + 1)),
        _ => return Some(Err(at + 1)),
    }
    let space = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0c);
    let start = i;
    while !matches!(*b.get(i)?, b'/' | b'>') && !space(b[i]) {
        i += 1;
    }
    let name = String::from_utf8_lossy(&b[start..i]).to_ascii_lowercase();
    // Its attributes: a quote starts a value only after `=`.
    let mut slash = false;
    loop {
        let c = *b.get(i)?;
        if c == b'>' {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            b[start..i].hash(&mut h);
            let page = name == "annotation-xml" && String::from_utf8_lossy(&b[start..i]).to_ascii_lowercase().contains("html");
            return Some(Ok(Tag { end: i + 1, closing, slash, name, attrs: h.finish(), page }));
        }
        if c == b'/' || space(c) {
            slash = c == b'/';
            i += 1;
            continue;
        }
        slash = false;
        // The name (an `=` it starts with is part of it).
        i += 1;
        while !matches!(*b.get(i)?, b'/' | b'>' | b'=') && !space(b[i]) {
            i += 1;
        }
        let mut j = i;
        while space(*b.get(j)?) {
            j += 1;
        }
        if b[j] != b'=' {
            continue;
        }
        j += 1;
        while space(*b.get(j)?) {
            j += 1;
        }
        i = j;
        match b[i] {
            q @ (b'"' | b'\'') => {
                i += 1 + b[i + 1..].iter().position(|&c| c == q)? + 1;
            }
            b'>' => {}
            _ => {
                while *b.get(i)? != b'>' && !space(b[i]) {
                    i += 1;
                }
            }
        }
    }
}

/// `html` with no more than `MAX_OPEN` boxes open at once; ordinary mail as it came.
pub(crate) fn cap_deep_nesting(html: &str) -> Cow<'_, str> {
    let b = html.as_bytes();
    if b.iter().filter(|c| **c == b'<').count() <= MAX_OPEN {
        return Cow::Borrowed(html);
    }
    let mut stack = Stack::default();
    let mut out: Option<String> = None;
    let (mut copied, mut i) = (0, 0);
    while let Some(rel) = b[i..].iter().position(|&c| c == b'<') {
        let start = i + rel;
        let tag = match tag(b, start, stack.foreign()) {
            None => break,
            Some(Err(on)) => {
                i = on;
                continue;
            }
            Some(Ok(tag)) => tag,
        };
        let words = b[i..start].iter().any(|c| !c.is_ascii_whitespace());
        i = tag.end;
        if stack.again > MAX_AGAIN {
            // Its words alone from here on. (A style's or a script's aren't words: the rest ends there.)
            let s = out.get_or_insert_with(|| String::with_capacity(html.len()));
            s.push_str(&html[copied..start]);
            if RAW.contains(&tag.name.as_str()) || tag.name == "plaintext" {
                return Cow::Owned(std::mem::take(s));
            }
            copied = tag.end;
            continue;
        }
        if words && !stack.foreign() {
            stack.again();
        }
        // Headings close one another.
        let name = if matches!(tag.name.as_str(), "h2" | "h3" | "h4" | "h5" | "h6") { "h1" } else { tag.name.as_str() };
        let breaks_out = if tag.closing { matches!(name, "p" | "br") } else { BREAKOUT.contains(&tag.name.as_str()) };
        if stack.foreign() && breaks_out {
            let html = stack.open.iter().rposition(|o| o.inside == Inside::Page).map_or(0, |at| at + 1);
            stack.cut(html);
        }
        let foreign = stack.foreign();
        if !foreign {
            if !tag.closing && name == "plaintext" {
                break;
            }
            if !tag.closing && RAW.contains(&name) {
                let end = format!("</{name}");
                match b[i..].windows(end.len() + 1).position(|w| w[..end.len()].eq_ignore_ascii_case(end.as_bytes()) && matches!(w[end.len()], b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | 0x0c)) {
                    // On to its end tag, which is none of the boxes counted.
                    Some(n) => i += n + 2,
                    None => break,
                }
                continue;
            }
            if CELLS.contains(&name) {
                stack.cell(name, tag.closing);
                continue;
            }
            if VOID.contains(&name) || PAGE.contains(&name) {
                if !tag.closing {
                    stack.make_way(name);
                    if name != "hr" {
                        stack.again();
                    }
                }
                continue;
            }
            // Frames aren't shown, and inside them the parser reads every tag by other rules.
            if name == "frameset" {
                let s = out.get_or_insert_with(|| String::with_capacity(html.len()));
                s.push_str(&html[copied..start]);
                copied = tag.end;
                continue;
            }
        }
        let stays = if tag.closing {
            stack.close(name)
        } else if foreign && tag.slash {
            true
        } else {
            if !foreign {
                stack.make_way(name);
                if !BLOCKS.contains(&name) || matches!(name, "button" | "select") {
                    stack.again();
                }
            }
            let id = stack.id(name);
            if stack.out == 0 && stack.open.len() < MAX_OPEN {
                let (inside, page) = match (stack.inside(), name) {
                    (Inside::Page, "svg") => (Inside::Drawing, false),
                    (Inside::Page, "math") => (Inside::Formula, false),
                    (Inside::Page, _) => (Inside::Page, false),
                    (Inside::Drawing, n) if IN_DRAWING.contains(&n) => (Inside::Page, true),
                    (Inside::Formula, n) if IN_FORMULA.contains(&n) || n == "annotation-xml" && tag.page => (Inside::Page, true),
                    (on, _) => (on, false),
                };
                let wall = page || !foreign && WALLS.contains(&name);
                let styles = stack.styles.len();
                let style = (stack.kinds[id].formatting && !foreign).then(|| stack.style(id, tag.attrs));
                stack.open.push(Open { name: id, inside, wall, style, styles, parts: [""; 3] });
                true
            } else {
                *stack.left_out.entry(id).or_default() += 1;
                stack.out += 1;
                false
            }
        };
        if !stays {
            let s = out.get_or_insert_with(|| String::with_capacity(html.len()));
            s.push_str(&html[copied..start]);
            copied = tag.end;
        }
    }
    match out {
        Some(mut s) => {
            s.push_str(&html[copied..]);
            Cow::Owned(s)
        }
        None => Cow::Borrowed(html),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nesting_is_capped_only_past_what_any_mail_has() {
        let mail = format!("{}hi{}", "<div><span>".repeat(200), "</span></div>".repeat(200));
        assert!(matches!(cap_deep_nesting(&mail), Cow::Borrowed(_)), "ordinary mail is left as it is");
        // Every word stays, in order; only boxes past the limit go, with their own closing tags.
        let deep = format!("{}deep{}<p>after</p>", "<div>a".repeat(2_000), "b</div>".repeat(2_000));
        let capped = cap_deep_nesting(&deep);
        assert_eq!((capped.matches("<div>").count(), capped.matches("</div>").count()), (512, 512));
        assert_eq!((capped.matches('a').count(), capped.matches('b').count()), (2_001, 2_000));
        assert!(capped.ends_with("<p>after</p>"));
        // Tags in a style, a comment or an attribute aren't boxes.
        let quoted = format!("<style>{0}</style><!--{0}--><a title=\"{0}\">x</a>", "<div>".repeat(1_000));
        assert_eq!(cap_deep_nesting(&quoted), quoted);
    }

    /// How deep the parser's own tree of a page is.
    fn depth(html: &str) -> usize {
        let doc = blitz_html::HtmlDocument::from_html(html, blitz_dom::DocumentConfig::default());
        let base: &blitz_dom::BaseDocument = &doc;
        let mut stack: Vec<(blitz_dom::NodeId, usize)> = base.try_root_element().map(|r| (r.id, 1)).into_iter().collect();
        let mut most = 0;
        while let Some((id, d)) = stack.pop() {
            most = most.max(d);
            if let Some(n) = base.get_node(id) {
                stack.extend(n.children.iter().map(|&c| (c, d + 1)));
            }
        }
        most
    }

    #[test]
    fn the_parser_never_opens_more_than_the_guard_counted() {
        // Pieces a mail can be made of, honest and not, in an order of chance (the same each time).
        const PIECES: &[&str] = &[
            "<div>", "<div/>", "</div>", "<x>", "</x>", "<my-box>", "<span>", "</span>", "<b>", "</b>", "<font color='x>'>", "</font>", "<table>", "<tr>", "<td>", "</td>", "</table>", "<ul>", "<li>", "</ul>", "<p>", "</p>", "<a href=x/>", "</a>", "<button>", "</button>", "<h1>", "<h3>", "</h2>", "<svg>", "<path/>", "<g>",
            "</svg>", "<foreignObject>", "<math>", "<mi>", "<i c=y'>", "<!-->", "<!-- > -->", "<?a>", "</ >", "< ", "<style>", "</style>", "<title/>", "</title>", "<select>", "<option>", "</select>", "<dd>", "<dl>", "<rt>", "<ruby>", "<optgroup>", "<object>", "</object>", "<form>", "<br>", "<img src=x>", "words ", "<em =\">", "<section a = 'b' c>",
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % n as u64).unwrap_or(0)
        };
        for _ in 0..300 {
            // A few pieces over and over, as somebody would who looks for a way past.
            let part: String = (0..1 + next(5)).map(|_| PIECES[next(PIECES.len())]).collect();
            let html = part.repeat(3_000);
            let capped = cap_deep_nesting(&html);
            let deep = depth(&capped);
            // Each box counted may bring the parser one or two of its own (a cell its row and body).
            assert!(deep <= 4 * MAX_OPEN, "{part:?} is {deep} deep");
        }
    }

    #[test]
    fn a_page_of_things_that_close_one_another_is_left_alone() {
        for part in ["<p>x", "<p><font>x", "<a name=x>x", "<h2>x", "<!-- <div> -->", "<div title='<div>'>x</div>", "<svg><path d='x'/></svg>"] {
            let html = part.repeat(2_000);
            assert_eq!(cap_deep_nesting(&html), html, "{part}");
        }
        for (a, part, b) in [("<ul>", "<li><b>x", "</ul>"), ("<table>", "<tr><td><span>x", "</table>"), ("<svg>", "<path d='x'/>", "</svg>"), ("<dl>", "<dt>x<dd>y", "</dl>")] {
            let html = format!("{a}{}{b}", part.repeat(2_000));
            assert_eq!(cap_deep_nesting(&html), html, "{part}");
        }
    }
}
