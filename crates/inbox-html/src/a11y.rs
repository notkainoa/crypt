//! What a screen reader reads of a laid-out message: its text in reading order, headings with
//! their level, links with their destinations, pictures by their descriptions (blocked ones
//! too), list items as such, each with the rectangle it occupies. A data table (an order's
//! items under their column headings) is a table of rows of cells, the pieces inside a cell
//! under it (`A11yNode::parent`); a table that only lays the mail out is announced as nothing.
//! Rune can't take a document's accessibility tree as a subtree yet, so the host lays
//! invisible labelled elements over the painted tiles at these rectangles
//! (`inbox_html_rune::html_body_view`), a cell's inside its row's inside its table's.

use blitz_dom::{BaseDocument, NodeId};
use blitz_html::HtmlDocument;
use std::collections::HashMap;

/// What an accessible piece of a message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum A11yRole {
    /// A run of text.
    Text,
    /// A heading, level 1 to 6.
    Heading(u8),
    /// A link; its destination is `A11yNode::url`.
    Link,
    /// A picture, named by its description (shown or blocked).
    Image,
    /// The text of a list item.
    ListItem,
    /// A data table, `rows` by `cols`; its text is its caption. Its rows follow it.
    Table { rows: u16, cols: u16 },
    /// A row of a data table; its cells follow it.
    Row,
    /// A cell of a data table, a heading for its column or row when `header`.
    Cell { header: bool },
}

/// One piece of a message for assistive technology.
#[derive(Clone, Debug, PartialEq)]
pub struct A11yNode {
    pub role: A11yRole,
    pub text: String,
    /// A link's destination (safe schemes only).
    pub url: Option<String>,
    /// Left, top, width, height in points, in the document's own coordinates.
    pub rect: [f32; 4],
    /// The table, row or cell it's in (its index in the list): set only inside data tables.
    pub parent: Option<usize>,
}

/// At most this many pieces per message, each at most this many characters.
const MAX_NODES: usize = 4000;
const MAX_TEXT: usize = 4000;

#[derive(Clone, Copy, Default)]
struct Ctx {
    heading: Option<u8>,
    list: bool,
}

struct Out<'a> {
    base: &'a BaseDocument,
    rects: crate::Rects<'a>,
    zoom: f32,
    nodes: Vec<A11yNode>,
    /// The data table's row or cell the walk is in.
    parent: Option<usize>,
    /// An ordered list item's number, said before the item's first words.
    marker: Option<String>,
    /// Cached item numbers per `<ol>` so long ordered lists stay O(N).
    ol_cache: HashMap<NodeId, HashMap<NodeId, i64>>,
}

impl Out<'_> {
    fn rect(&self, id: NodeId) -> Option<[f32; 4]> {
        let z = f64::from(self.zoom);
        let drawn = |id| self.rects.get(id).filter(|[_, _, w, h]| *w > 0.5 && *h > 0.5).map(|[x, y, w, h]| [x, y, x + w, y + h]);
        let own = drawn(id);
        // An inline box holding blocks (a link around a table or a picture's stand-in) has no
        // rectangle of its own in Blitz: it covers what it holds. Without one its piece was dropped,
        // drawn and silent.
        let r = own.or_else(|| {
            let mut acc: Option<[f64; 4]> = None;
            let mut stack: Vec<NodeId> = self.base.get_node(id)?.children.to_vec();
            let mut seen = 0;
            while let Some(n) = stack.pop() {
                seen += 1;
                if seen > 500 {
                    break;
                }
                let Some(node) = self.base.get_node(n) else { continue };
                if !node.is_element() {
                    continue;
                }
                match drawn(n) {
                    Some(b) => {
                        acc = Some(acc.map_or(b, |a| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]));
                    }
                    None => stack.extend(node.children.iter().copied()),
                }
            }
            acc
        })?;
        Some([(r[0] * z) as f32, (r[1] * z) as f32, ((r[2] - r[0]) * z) as f32, ((r[3] - r[1]) * z) as f32])
    }
    fn push(&mut self, role: A11yRole, text: &str, url: Option<String>, rect: Option<[f32; 4]>) {
        let mut text = collapse(text);
        let Some(rect) = rect else { return };
        if (text.is_empty() && role != A11yRole::Link) || self.nodes.len() >= MAX_NODES {
            return;
        }
        if let Some(m) = self.marker.take() {
            text = format!("{m}{text}");
        }
        // Text cut on a character boundary.
        let text = match text.char_indices().nth(MAX_TEXT) {
            Some((at, _)) => text[..at].to_owned(),
            None => text,
        };
        self.nodes.push(A11yNode { role, text, url, rect, parent: self.parent });
    }
    /// A table, row or cell: pushed even without words. Its index, if it was.
    fn open(&mut self, role: A11yRole, text: &str, id: NodeId) -> Option<usize> {
        let rect = self.rect(id)?;
        self.open_at(role, text, rect)
    }
    fn open_at(&mut self, role: A11yRole, text: &str, rect: [f32; 4]) -> Option<usize> {
        if self.nodes.len() >= MAX_NODES {
            return None;
        }
        let text: String = collapse(text).chars().take(MAX_TEXT).collect();
        self.nodes.push(A11yNode { role, text, url: None, rect, parent: self.parent });
        Some(self.nodes.len() - 1)
    }
}

/// Whitespace collapsed, invisible characters (zero-width spaces and joiners, soft hyphens,
/// the padding characters preview text uses) gone.
fn collapse(s: &str) -> String {
    let cleaned: String = s.chars().filter(|c| !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}' | '\u{ad}' | '\u{34f}' | '\u{847}')).map(|c| if c == '\u{a0}' { ' ' } else { c }).collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The pieces of the document as laid out (`zoom`: points per CSS pixel), in reading order.
pub(crate) fn collect(doc: &HtmlDocument, zoom: f32) -> Vec<A11yNode> {
    let base: &BaseDocument = doc;
    let Some(root) = base.try_root_element() else { return Vec::new() };
    let mut out = Out { base, rects: crate::Rects::of(base), zoom, nodes: Vec::new(), parent: None, marker: None, ol_cache: HashMap::new() };
    block(&mut out, root.id, Ctx::default());
    // The message as the reader paints it: as wide as its root, as tall as it measures.
    within_message(out.nodes, root.final_layout().size.width * zoom, crate::measure_content_height(doc) * zoom)
}

/// Every piece inside the message's own rectangle (`width` by `height` points): one that sits
/// wholly outside it (a link parked a thousand points above the message) isn't drawn there, so
/// it isn't published there either; one that crosses an edge is cut at it. Published, such a
/// piece lay over the app's header, another message or the composer for a screen reader's
/// pointer (round 8's attacker).
fn within_message(nodes: Vec<A11yNode>, width: f32, height: f32) -> Vec<A11yNode> {
    let mut map: Vec<Option<usize>> = Vec::with_capacity(nodes.len());
    let mut out = Vec::with_capacity(nodes.len());
    for mut n in nodes {
        let [x, y, w, h] = n.rect;
        let (x0, y0, x1, y1) = (x.max(0.0), y.max(0.0), (x + w).min(width), (y + h).min(height));
        // A piece with no rectangle at all (laid out nowhere) keeps it as it is.
        let placed = w > 0.0 || h > 0.0;
        if placed && (x1 <= x0 || y1 <= y0) {
            map.push(None);
            continue;
        }
        if placed {
            n.rect = [x0, y0, x1 - x0, y1 - y0];
        }
        n.parent = n.parent.and_then(|p| map.get(p).copied().flatten());
        map.push(Some(out.len()));
        out.push(n);
    }
    out
}

fn tag(base: &BaseDocument, id: NodeId) -> Option<&str> {
    base.get_node(id)?.element_data().map(|e| -> &str { &e.name.local })
}

fn hidden(out: &Out<'_>, id: NodeId) -> bool {
    let Some(node) = out.base.get_node(id) else { return true };
    if node.is_element() && node.primary_styles().is_none() {
        return true;
    }
    matches!(tag(out.base, id), Some("head" | "style" | "script" | "title" | "template" | "noscript"))
        || out.base.resolved_style_value(id, "visibility") == "hidden"
        // Not displayed (a phone layout's other half, a pointer-only swap): nothing is drawn, so
        // nothing is spoken.
        || (node.is_element() && out.base.resolved_style_value(id, "display") == "none")
        // A preheader squeezed to nothing.
        || (node.is_element() && out.base.resolved_style_value(id, "overflow-y") == "hidden" && node.final_layout().size.height < 1.0)
}

/// Drawn number of every `<li>` child of an `<ol>` in a single O(N) pass (`start`, `value`,
/// `reversed`). Only items shown as `list-item` with a visible marker are included.
pub(crate) fn ol_numbers(base: &BaseDocument, list: NodeId) -> HashMap<NodeId, i64> {
    let mut out = HashMap::new();
    let Some(el) = base.get_node(list).and_then(|n| n.element_data()) else { return out };
    if &*el.name.local != "ol" {
        return out;
    }
    let num = |e: &blitz_dom::node::ElementData, k: &str| e.attr(markup5ever::LocalName::from(k)).and_then(|v| v.trim().parse::<i64>().ok());
    let Some(list_node) = base.get_node(list) else { return out };
    let items: Vec<NodeId> = list_node.children.iter().copied().filter(|&c| tag(base, c) == Some("li")).collect();
    let reversed = el.attr(markup5ever::LocalName::from("reversed")).is_some();
    let step = if reversed { -1 } else { 1 };
    let mut n = num(el, "start").unwrap_or(if reversed { items.len() as i64 } else { 1 });
    out.reserve(items.len());
    for c in items {
        if let Some(v) = base.get_node(c).and_then(|x| x.element_data()).and_then(|e| num(e, "value")) {
            n = v;
        }
        if base.resolved_style_value(c, "display") == "list-item" && base.resolved_style_value(c, "list-style-type") != "none" {
            out.insert(c, n);
        }
        n = n.saturating_add(step);
    }
    out
}

/// Widest drawn number (in decimal digits, including `-`) among an `<ol>`'s `<li>` children, in
/// one linear pass.
pub(crate) fn ol_max_digits(base: &BaseDocument, list: NodeId) -> usize {
    let Some(el) = base.get_node(list).and_then(|n| n.element_data()) else { return 0 };
    if &*el.name.local != "ol" {
        return 0;
    }
    let num = |e: &blitz_dom::node::ElementData, k: &str| e.attr(markup5ever::LocalName::from(k)).and_then(|v| v.trim().parse::<i64>().ok());
    let Some(list_node) = base.get_node(list) else { return 0 };
    let items: Vec<NodeId> = list_node.children.iter().copied().filter(|&c| tag(base, c) == Some("li")).collect();
    let reversed = el.attr(markup5ever::LocalName::from("reversed")).is_some();
    let step = if reversed { -1 } else { 1 };
    let mut n = num(el, "start").unwrap_or(if reversed { items.len() as i64 } else { 1 });
    let mut max_digits = 0usize;
    for c in items {
        if let Some(v) = base.get_node(c).and_then(|x| x.element_data()).and_then(|e| num(e, "value")) {
            n = v;
        }
        if base.resolved_style_value(c, "display") == "list-item" && base.resolved_style_value(c, "list-style-type") != "none" {
            max_digits = max_digits.max(n.to_string().len());
        }
        n = n.saturating_add(step);
    }
    max_digits
}

fn cached_list_number(out: &mut Out<'_>, li: NodeId) -> Option<i64> {
    let list = out.base.get_node(li)?.parent?;
    if tag(out.base, list) != Some("ol") {
        return None;
    }
    let map = out.ol_cache.entry(list).or_insert_with(|| ol_numbers(out.base, list));
    map.get(&li).copied()
}

/// The first title attribute on the link or inside it.
fn title_text(base: &BaseDocument, id: NodeId) -> String {
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        let Some(node) = base.get_node(n) else { continue };
        if let Some(e) = node.element_data()
            && let Some(t) = e.attr(markup5ever::local_name!("title")).filter(|t| !t.trim().is_empty())
        {
            return t.to_owned();
        }
        stack.extend(node.children.iter().rev().copied());
    }
    String::new()
}

fn blocked_picture(out: &Out<'_>, id: NodeId) -> bool {
    out.base.get_node(id).and_then(|n| n.element_data()).is_some_and(|e| e.attr(markup5ever::LocalName::from("data-inbox-blocked-img")).is_some())
}

fn ctx_for(out: &Out<'_>, id: NodeId, mut ctx: Ctx) -> Ctx {
    match tag(out.base, id) {
        Some(t @ ("h1" | "h2" | "h3" | "h4" | "h5" | "h6")) => ctx.heading = t[1..].parse().ok(),
        Some("li") => ctx.list = true,
        _ => {}
    }
    ctx
}

fn text_role(ctx: Ctx) -> A11yRole {
    match (ctx.heading, ctx.list) {
        // The mail's own headings sit under the reader's: the subject is level 1, each message's
        // heading level 2, so the mail's h1 is level 3 (h5 and h6 stay at 6).
        (Some(l), _) => A11yRole::Heading((l + 2).min(6)),
        (None, true) => A11yRole::ListItem,
        _ => A11yRole::Text,
    }
}

/// A block-level element: its own text when it lays out inline content, else its children.
fn block(out: &mut Out<'_>, id: NodeId, ctx: Ctx) {
    block_inner(out, id, ctx);
    // A list item that said nothing leaves no number for what follows.
    if tag(out.base, id) == Some("li") {
        out.marker = None;
    }
}

fn block_inner(out: &mut Out<'_>, id: NodeId, ctx: Ctx) {
    if out.nodes.len() >= MAX_NODES || hidden(out, id) {
        return;
    }
    let ctx = ctx_for(out, id, ctx);
    if leaf(out, id) {
        return;
    }
    if tag(out.base, id) == Some("table") && data_table(out, id) {
        table(out, id, ctx);
        return;
    }
    // An ordered list's item says its number, as drawn (`start`, `value`, `reversed`): a
    // sender's `<ol start="4471009">` drew a number nothing read (round 8's attacker).
    if tag(out.base, id) == Some("li")
        && let Some(n) = cached_list_number(out, id)
    {
        out.marker = Some(format!("{n}. "));
    }
    let Some(node) = out.base.get_node(id) else { return };
    if node.flags.is_inline_root() {
        let rect = out.rect(id);
        let mut buf = String::new();
        inline(out, id, ctx, &mut buf, rect);
        out.push(text_role(ctx), &buf, None, rect);
        return;
    }
    let children: Vec<NodeId> = node.children.to_vec();
    // Words of its own beside its elements, though it isn't laid out as one run of text (a `<b>`
    // that holds a block, a link with no address): read in runs, the words and inline elements
    // gathered, split at the blocks. Reading only its elements left those words drawn and silent
    // (appearance 88: a reply's `We assist with:<b><br><br>• Bookkeeping…</b>`).
    let words = children.iter().any(|&c| out.base.get_node(c).and_then(|n| n.text_data()).is_some_and(|t| !t.content.trim().is_empty()));
    if words {
        let rect = out.rect(id);
        let mut buf = String::new();
        for c in children {
            let Some(child) = out.base.get_node(c) else { continue };
            if let Some(t) = child.text_data() {
                buf.push_str(&t.content);
                continue;
            }
            if !child.is_element() || hidden(out, c) {
                continue;
            }
            let display = out.base.resolved_style_value(c, "display");
            let blockish = !display.starts_with("inline") && display != "contents" && tag(out.base, c) != Some("br");
            if blockish {
                out.push(text_role(ctx), &buf, None, rect);
                buf.clear();
                block(out, c, ctx);
            } else {
                inline_child(out, c, ctx, &mut buf, rect);
            }
        }
        out.push(text_role(ctx), &buf, None, rect);
        return;
    }
    for c in children {
        if out.base.get_node(c).is_some_and(|n| n.is_element()) {
            block(out, c, ctx);
        }
    }
}

/// A table's rows (through its row groups) that are drawn, each with its drawn cells.
fn rows_of(out: &Out<'_>, id: NodeId) -> Vec<(NodeId, Vec<NodeId>)> {
    let base = out.base;
    let kids = |n: NodeId| base.get_node(n).map(|x| x.children.to_vec()).unwrap_or_default();
    let mut rows = Vec::new();
    for c in kids(id) {
        match tag(base, c) {
            Some("tr") => rows.push(c),
            Some("thead" | "tbody" | "tfoot") if !hidden(out, c) => rows.extend(kids(c).into_iter().filter(|&r| tag(base, r) == Some("tr"))),
            _ => {}
        }
    }
    rows.into_iter()
        .filter(|&r| !hidden(out, r))
        .map(|r| (r, kids(r).into_iter().filter(|&c| matches!(tag(base, c), Some("td" | "th")) && !hidden(out, c)).collect::<Vec<_>>()))
        .filter(|(_, cells)| !cells.is_empty())
        // A spacer row (nothing to say in any cell) isn't a row of the table's.
        .filter(|(r, _)| !collapse(&all_text(base, *r)).is_empty() || has_picture(base, *r))
        .collect()
}

fn has_picture(base: &BaseDocument, id: NodeId) -> bool {
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        let Some(node) = base.get_node(n) else { continue };
        if node.element_data().is_some_and(|e| &*e.name.local == "img" || e.attr(markup5ever::LocalName::from("data-inbox-blocked-img")).is_some()) {
            return true;
        }
        stack.extend(node.children.iter().copied());
    }
    false
}

fn attr<'a>(base: &'a BaseDocument, id: NodeId, name: &str) -> Option<&'a str> {
    base.get_node(id)?.element_data()?.attr(markup5ever::LocalName::from(name))
}

/// Whether a table holds data rather than laying the mail out. As browsers judge it, more
/// strictly: never with a table inside it, nor under two rows or two columns. Then any of what
/// only data tables carry (a heading cell, a caption, a header group, `scope` or `headers`,
/// `role="table"`); or, failing that, a grid of short words: three or more rows of the same
/// two or more cells, holding no pictures, lists or headings, most of them with short words (an
/// order's items and prices, its totals), and not a list's markers beside its items. Spacer
/// rows don't count.
fn data_table(out: &Out<'_>, id: NodeId) -> bool {
    let base = out.base;
    match attr(base, id, "role").map(str::trim) {
        Some("presentation" | "none") => return false,
        Some("table" | "grid") => return true,
        _ => {}
    }
    let mut inner = Vec::new();
    let mut stack: Vec<NodeId> = base.get_node(id).map(|n| n.children.to_vec()).unwrap_or_default();
    while let Some(n) = stack.pop() {
        match tag(base, n) {
            Some("table") => return false,
            Some(t) => {
                inner.push((n, t));
                stack.extend(base.get_node(n).map(|x| x.children.to_vec()).unwrap_or_default());
            }
            None => {}
        }
    }
    let rows = rows_of(out, id);
    let cols = rows.iter().map(|(_, c)| c.len()).max().unwrap_or(0);
    if rows.len() < 2 || cols < 2 {
        return false;
    }
    let marked = inner.iter().any(|&(n, t)| matches!(t, "th" | "caption" | "thead") || (matches!(t, "td") && (attr(base, n, "scope").is_some() || attr(base, n, "headers").is_some())));
    if marked {
        return true;
    }
    let full: Vec<&Vec<NodeId>> = rows.iter().map(|(_, c)| c).filter(|c| c.len() == cols).collect();
    let blocks = inner.iter().filter(|&&(_, t)| matches!(t, "img" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote")).map(|&(_, t)| t).collect::<Vec<_>>();
    let cells: Vec<String> = full.iter().flat_map(|c| c.iter().map(|&x| collapse(&all_text(base, x)))).collect();
    let worded = cells.iter().filter(|t| !t.is_empty()).count();
    // INBOX_HTML_DEBUG_TABLES: why each grid isn't data (a debugging aid).
    if std::env::var_os("INBOX_HTML_DEBUG_TABLES").is_some() {
        eprintln!("table {id:?}: {} rows ({} full) x {cols}, blocks {:?}, worded {worded}/{}, longest {}, first {:?}", rows.len(), full.len(), blocks.iter().take(4).collect::<Vec<_>>(), cells.len(), cells.iter().map(|t| t.chars().count()).max().unwrap_or(0), cells.first().map(|t| t.chars().take(30).collect::<String>()));
    }
    if full.len() < 3 || !blocks.is_empty() || inner.iter().any(|&(n, _)| blocked_picture(out, n)) {
        return false;
    }
    // A list laid out as a table (a column of "1." or "•" beside the items) is a list.
    let marker = |t: &str| t.chars().count() <= 3 && t.chars().all(|c| !c.is_alphabetic());
    if cols == 2 && full.iter().all(|c| marker(&collapse(&all_text(base, c[0])))) {
        return false;
    }
    worded * 3 >= cells.len() * 2 && cells.iter().all(|t| t.chars().count() <= 60)
}

/// A data table: the table, its rows, its cells, and what each cell holds under it.
fn table(out: &mut Out<'_>, id: NodeId, ctx: Ctx) {
    let base = out.base;
    let rows = rows_of(out, id);
    let cols = rows.iter().map(|(_, c)| c.len()).max().unwrap_or(0);
    let caption = base.get_node(id).and_then(|n| n.children.iter().copied().find(|&c| tag(base, c) == Some("caption"))).map(|c| all_text(base, c)).unwrap_or_default();
    let around = out.parent;
    let Some(t) = out.open(A11yRole::Table { rows: rows.len().min(usize::from(u16::MAX)) as u16, cols: cols.min(usize::from(u16::MAX)) as u16 }, &caption, id) else {
        // No room for it: its words as they come.
        for (_, cells) in rows {
            for c in cells {
                block(out, c, ctx);
            }
        }
        return;
    };
    let in_head = |r: NodeId| base.get_node(r).and_then(|n| n.parent).is_some_and(|p| tag(base, p) == Some("thead"));
    for (r, cells) in rows {
        out.parent = Some(t);
        // A row has no box of its own in Blitz: it covers its cells.
        let union = cells.iter().filter_map(|&c| out.rect(c)).reduce(|a, b| {
            let (l, t) = (a[0].min(b[0]), a[1].min(b[1]));
            [l, t, (a[0] + a[2]).max(b[0] + b[2]) - l, (a[1] + a[3]).max(b[1] + b[3]) - t]
        });
        let row = out.rect(r).or(union).and_then(|rect| out.open_at(A11yRole::Row, "", rect));
        for c in cells {
            out.parent = row.or(Some(t));
            let header = tag(base, c) == Some("th") || in_head(r) || attr(base, c, "scope").is_some();
            let cell = out.open(A11yRole::Cell { header }, "", c);
            out.parent = cell.or(out.parent);
            block(out, c, ctx);
        }
    }
    out.parent = around;
}

/// Pictures, placeholders and links, which stand on their own. Returns whether `id` was one.
fn leaf(out: &mut Out<'_>, id: NodeId) -> bool {
    let base = out.base;
    if blocked_picture(out, id) {
        let text = all_text(base, id);
        out.push(A11yRole::Image, &text, None, out.rect(id));
        return true;
    }
    match tag(base, id) {
        Some("img") => {
            let alt = base.get_node(id).and_then(|n| n.element_data()).and_then(|e| e.attr(markup5ever::local_name!("alt"))).filter(|a| !file_name(a)).unwrap_or("").to_owned();
            out.push(A11yRole::Image, &alt, None, out.rect(id));
            true
        }
        Some("a") => {
            let href = base.get_node(id).and_then(|n| n.element_data()).and_then(|e| e.attr(markup5ever::local_name!("href"))).map(str::trim).filter(|h| crate::preprocess::is_safe_link_url(h)).map(str::to_owned);
            let Some(href) = href else { return false };
            let mut text = all_text(base, id);
            if collapse(&text).is_empty() || file_name(&collapse(&text)) {
                // A picture that links: its description names the link, else the link's title
                // (entry 81: it describes the picture drawn), else where it goes; never a file
                // name (VoiceOver read the picture's). A link with nothing drawn is named by where
                // it goes only: its title spoke words the page never showed (round 8's attacker).
                let titled = if has_picture(base, id) { title_text(base, id) } else { String::new() };
                text = [alt_text(base, id), titled].into_iter().find(|t| !collapse(t).is_empty() && !file_name(&collapse(t))).unwrap_or_else(|| link_to(&href));
            }
            out.push(A11yRole::Link, &text, Some(href), out.rect(id));
            true
        }
        _ => false,
    }
}

/// An inline root's content into `buf`; links, pictures and nested blocks stand apart, the
/// text gathered so far going first.
fn inline(out: &mut Out<'_>, id: NodeId, ctx: Ctx, buf: &mut String, rect: Option<[f32; 4]>) {
    let Some(node) = out.base.get_node(id) else { return };
    let children: Vec<NodeId> = node.children.to_vec();
    for c in children {
        let Some(child) = out.base.get_node(c) else { continue };
        if let Some(t) = child.text_data() {
            buf.push_str(&t.content);
            continue;
        }
        inline_child(out, c, ctx, buf, rect);
    }
}

/// One element inside a run of text: a break is a space, links, pictures and nested runs stand
/// apart (the words gathered so far going first), anything else adds its words.
fn inline_child(out: &mut Out<'_>, c: NodeId, ctx: Ctx, buf: &mut String, rect: Option<[f32; 4]>) {
    let Some(child) = out.base.get_node(c) else { return };
    if !child.is_element() || hidden(out, c) {
        return;
    }
    if tag(out.base, c) == Some("br") {
        buf.push(' ');
        return;
    }
    // A box inside the run (a paragraph gap) separates words as a break does.
    if !out.base.resolved_style_value(c, "display").starts_with("inline") {
        buf.push(' ');
    }
    let stands_apart = blocked_picture(out, c) || matches!(tag(out.base, c), Some("img" | "a")) || child.flags.is_inline_root();
    if stands_apart {
        out.push(text_role(ctx), buf, None, rect);
        buf.clear();
        let inner = ctx_for(out, c, ctx);
        if !leaf(out, c) {
            block(out, c, inner);
        }
        return;
    }
    // An SVG text is a line of its own, as it's drawn: its words never run into the next one's.
    let svg_text = child.element_data().is_some_and(|e| e.name.ns == markup5ever::ns!(svg) && &*e.name.local == "text");
    if svg_text {
        buf.push(' ');
    }
    inline(out, c, ctx_for(out, c, ctx), buf, rect);
    if svg_text {
        buf.push(' ');
    }
}

fn all_text(base: &BaseDocument, id: NodeId) -> String {
    let mut s = String::new();
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        let Some(node) = base.get_node(n) else { continue };
        if let Some(t) = node.text_data() {
            s.push_str(&t.content);
            s.push(' ');
        }
        // What isn't drawn isn't said (one rule with copy and find: a link's hidden other words).
        if node.is_element() && (node.primary_styles().is_none() || base.resolved_style_value(n, "display") == "none" || base.resolved_style_value(n, "visibility") == "hidden") {
            continue;
        }
        stack.extend(node.children.iter().rev().copied());
    }
    s
}

fn alt_text(base: &BaseDocument, id: NodeId) -> String {
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        let Some(node) = base.get_node(n) else { continue };
        if let Some(e) = node.element_data()
            && let Some(alt) = e.attr(markup5ever::local_name!("alt")).filter(|a| !a.trim().is_empty())
        {
            return alt.to_owned();
        }
        stack.extend(node.children.iter().rev().copied());
    }
    String::new()
}

/// Text that is only a file's name ("hero_banner-2x.png", "logo.svg"), which reads as noise.
fn file_name(text: &str) -> bool {
    let t = text.trim();
    let Some((stem, ext)) = t.rsplit_once('.') else { return false };
    !t.contains(' ') && !stem.is_empty() && matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif" | "heic" | "tif" | "tiff")
}

/// "Link to example.com" for a link with nothing else to name it, or "Image link".
fn link_to(href: &str) -> String {
    let host = href.split_once("://").map(|(_, rest)| rest).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host).split(':').next().unwrap_or("").trim_start_matches("www.");
    if host.is_empty() { "Image link".to_owned() } else { format!("Link to {host}") }
}
