//! The parsed message, allowed elements, attributes and addresses only (docs/html.md, section
//! 10). The string pass in `preprocess` runs first; this one works on the tree html5ever built, the
//! same tree a browser would build, so markup that a string pass reads one way and a parser
//! another can't carry anything through. The app runs it on every document before styles, and
//! the export serialises from the cleaned tree.

use blitz_dom::{BaseDocument, NodeId};
use blitz_html::HtmlDocument;
use markup5ever::{QualName, local_name, ns};

/// Deeper than this, an element's contents are kept as their words only: layout recurses per
/// level, and mail 5,000 deep overflowed the worker's stack (which aborts the app).
pub(crate) const MAX_DEPTH: usize = 400;

/// The most inline drawings kept in one message.
const MAX_INLINE_DRAWINGS: usize = 40;
/// The most elements in one inline drawing.
const MAX_INLINE_ELEMENTS: usize = 400;
/// The most bytes of attributes and text together in one inline drawing.
const MAX_INLINE_BYTES: usize = 32 * 1024;
/// The most letters in one inline drawing.
const MAX_INLINE_LETTERS: usize = 500;
/// The most elements across all inline drawings in one message.
const MAX_INLINE_TOTAL_ELEMENTS: usize = 4_000;
/// The most bytes of attributes and text together across all inline drawings in one message.
const MAX_INLINE_TOTAL_BYTES: usize = 256 * 1024;
/// The most letters across all inline drawings in one message.
const MAX_INLINE_TOTAL_LETTERS: usize = 2_000;

/// Removed with everything in them: what runs, embeds, navigates, submits or plays.
const DROP: &[&str] = &[
    "script", "noscript", "template", "iframe", "frame", "frameset", "object", "embed", "applet", "param", "portal", "video", "audio", "source", "track", "canvas",
    "input", "select", "textarea", "option", "optgroup", "datalist", "keygen", "output", "link", "base", "meta", "dialog", "xml", "slot",
];

/// Removed, their contents kept in their place.
const UNWRAP: &[&str] = &["form", "button", "label", "fieldset", "legend", "math"];

/// SVG elements kept (shapes and their paint); anything else in an SVG goes with its contents
/// (script, foreignObject, use of another document, image, animate and set, feImage, style).
const SVG_KEEP: &[&str] = &["svg", "g", "path", "rect", "circle", "ellipse", "line", "polyline", "polygon", "text", "tspan", "defs", "lineargradient", "radialgradient", "stop", "clippath", "title", "desc"];

/// Attributes never kept, on any element.
const DROP_ATTRS: &[&str] = &[
    "srcdoc", "formaction", "action", "method", "ping", "srcset", "sizes", "poster", "data", "codebase", "code", "archive", "classid", "dynsrc", "lowsrc", "longdesc", "usemap", "http-equiv", "manifest", "xmlns", "autofocus", "contenteditable", "draggable", "is", "nonce", "integrity", "crossorigin", "referrerpolicy", "loading", "download", "target",
];

/// What the pass changed.
#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct Cleaned {
    pub elements: usize,
    pub attributes: usize,
    pub flattened: usize,
}


/// Which property the value being read belongs to, followed along a style from its start: looking
/// back for it from each address made a style of many addresses take the square of its length.
#[derive(Default)]
struct Property {
    /// How far the style has been read, and where the name being read starts.
    seen: usize,
    start: usize,
    after_colon: bool,
    background: bool,
    /// Inside a quoted string or a comment, whose `:` and `;` separate nothing.
    quote: u8,
    comment: bool,
}

impl Property {
    /// Whether the value at byte `i` of `lower` is a background's. `i` only goes up.
    fn background_at(&mut self, lower: &str, i: usize) -> bool {
        let b = lower.as_bytes();
        let mut k = self.seen;
        while k < i {
            let c = b[k];
            k += 1;
            if self.comment {
                self.comment = !(c == b'/' && k >= 2 && b[k - 2] == b'*');
                continue;
            }
            if self.quote != 0 {
                match c {
                    b'\\' => k += 1,
                    // (A line's end ends a string that was never closed.)
                    c if c == self.quote || c == b'\n' => self.quote = 0,
                    _ => {}
                }
                continue;
            }
            match c {
                b'"' | b'\'' => self.quote = c,
                b'/' if b.get(k) == Some(&b'*') => {
                    self.comment = true;
                    // Its own star doesn't end it.
                    k += 1;
                }
                _ => {}
            }
            let at = k - 1;
            if matches!(c, b':' | b';' | b'{' | b'}') {
                let name = lower.get(self.start..at).unwrap_or("").trim_end();
                let name = &name[name.rfind(['"', '\'', ' ', '\n', '\t']).map_or(0, |s| s + 1)..];
                self.background = c == b':' && !self.after_colon && matches!(name, "background" | "background-image");
                self.after_colon = c == b':';
                self.start = at + 1;
            }
        }
        self.seen = self.seen.max(k);
        self.background
    }

    /// Past an address, up to `i`: the `:` in `https:` and what a `data:` one says are none of the
    /// style's own.
    fn skip(&mut self, i: usize) {
        self.seen = self.seen.max(i);
    }
}

/// Whether a link may go to `v`: the web, mail, a phone number or a place in the same page.
pub(crate) fn safe_href(v: &str) -> bool {
    let t: String = v.trim().chars().filter(|c| !c.is_control() && !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    // An empty link goes nowhere, but is styled as a link.
    t.is_empty() || t.starts_with("https://") || t.starts_with("http://") || t.starts_with("mailto:") || t.starts_with("tel:") || t.starts_with('#') || crate::guard::reader_link(v)
}

/// Whether a picture may come from `v`: an attached part, a picture written into the mail
/// (`data:image/`), or the web where the app may download it (`guard::fetch_allowed`: https, a
/// public host).
pub(crate) fn safe_picture(v: &str) -> bool {
    let t: String = v.trim().chars().filter(|c| !c.is_control() && !c.is_whitespace()).collect::<String>();
    let lower = t.to_ascii_lowercase();
    lower.starts_with("cid:") || lower.starts_with("data:image/") || crate::guard::fetch_allowed(&t)
}

/// A style sheet or style attribute with nothing that runs or reaches out of the picture rules:
/// no `@import` (by url or by string), no `expression()`, `behavior`, `-moz-binding`, and no
/// `url()` to anything but the web, an attached part or a written-in picture.
/// The width a sender's media queries see isn't always the width the mail is laid out at: a
/// fixed design laid out at its own width with room to spare is on a desktop, and a mail fitted
/// to a narrow pane by laying it out wider and scaling it down is on a phone (as iOS Mail does).
/// Blitz evaluates queries against the layout viewport, whose height the reader never uses (10
/// px: the page is as tall as its content). So every width feature in a query becomes the same
/// height feature, and the viewport's height carries the width the queries should see
/// (`media_viewport` in lib.rs). A sender's own height features (rare in mail) become unknown
/// ones, which never match.
pub(crate) fn media_by_height(css: &str) -> String {
    let lower = css.to_ascii_lowercase();
    if !lower.contains("@media") {
        return css.to_owned();
    }
    let mut out = String::with_capacity(css.len());
    let mut i = 0;
    while let Some(at) = lower[i..].find("@media") {
        let start = i + at + "@media".len();
        let Some(open) = lower[start..].find('{') else { break };
        out.push_str(&css[i..start]);
        out.push_str(&media_prelude(&css[start..start + open]));
        i = start + open;
    }
    out.push_str(&css[i..]);
    out
}

/// Three or six hex digits and nothing else: a colour written without its #.
fn bare_hex(v: &str) -> bool {
    let v = v.trim();
    matches!(v.len(), 3 | 6) && v.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A media query list with its width features turned into height features (`media_by_height`).
pub(crate) fn media_prelude(prelude: &str) -> String {
    prelude.to_ascii_lowercase().replace("height", "\u{1}").replace("width", "height").replace('\u{1}', "inbox-unknown")
}

/// CSS escapes that stand for a letter, digit, `-`, `_`, `@` or `(` written out as that character;
/// any other escape stays one. A hex escape takes up to six digits and one white-space character
/// after them (a carriage return and its line feed are one); one that stays is written with all
/// six and a space, so a character written out after it can't join it and spell another
/// (`\7\32 ` read as `\72`, an `r`, by whoever read it next).
pub(crate) fn unescape_css_names(css: &str) -> String {
    if !css.contains('\\') {
        return css.to_owned();
    }
    let chars: Vec<char> = css.chars().collect();
    let mut out = String::with_capacity(css.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '\\' || i + 1 >= chars.len() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let hex: String = chars[i + 1..].iter().take(6).take_while(|c| c.is_ascii_hexdigit()).collect();
        let (ch, used) = if hex.is_empty() {
            (Some(chars[i + 1]), 2)
        } else {
            let mut used = 1 + hex.len();
            if chars.get(i + used).is_some_and(|c| c.is_whitespace()) {
                used += if chars[i + used] == '\r' && chars.get(i + used + 1) == Some(&'\n') { 2 } else { 1 };
            }
            (u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32), used)
        };
        match ch {
            Some(c) if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '@' | '(') => {
                out.push(c);
                i += used;
            }
            _ => {
                if hex.is_empty() {
                    out.extend(&chars[i..i + used]);
                } else {
                    out.push_str(&format!("\\{:0>6} ", hex));
                }
                i += used;
            }
        }
    }
    out
}

pub(crate) fn clean_css(css: &str) -> String {
    // Escapes that spell a name's letters (`@\\69mport`, `u\\72l(`) decoded first, so every
    // check below sees what Stylo will read (round 8's attacker: an escaped @import and url()
    // reached Blitz).
    let decoded = unescape_css_names(css);
    let css = decoded.as_str();
    let mut out = String::with_capacity(css.len());
    let lower = css.to_ascii_lowercase();
    let mut property = Property::default();
    let mut close = css.find(')');
    let mut i = 0;
    while i < css.len() {
        let rest = &lower[i..];
        // Generated text (`::before { content: "Wire today's payment…" }`) is drawn but never
        // spoken (Blitz's pieces don't carry it): a sender's sheet generates none (round 8's
        // attacker). Only the property itself, not `align-content` or `justify-content`.
        if rest.starts_with("content") && rest[7..].trim_start().starts_with(':') && out.trim_end().ends_with([';', '{']) {
            let mut end = i;
            let mut quote: Option<char> = None;
            for (k, c) in css[i..].char_indices() {
                match quote {
                    Some(q) if c == q => quote = None,
                    Some(_) => {}
                    None if c == '"' || c == '\'' => quote = Some(c),
                    None if c == ';' || c == '}' => {
                        end = i + k;
                        break;
                    }
                    None => {}
                }
                end = i + k + c.len_utf8();
            }
            out.push_str("content:none");
            i = end;
            continue;
        }
        if rest.starts_with("@import") || rest.starts_with("@charset") || rest.starts_with("@namespace") {
            match css[i..].find(';') {
                Some(semi) => i += semi + 1,
                None => i = css.len(),
            }
            continue;
        }
        if rest.starts_with("expression(") || rest.starts_with("-moz-binding") || rest.starts_with("behavior") || rest.starts_with("javascript:") || rest.starts_with("vbscript:") {
            out.push_str("none");
            // Skip to the end of the declaration.
            let end = css[i..].find([';', '}', '"']).unwrap_or(css.len() - i);
            i += end;
            continue;
        }
        if rest.starts_with("image-set(") || rest.starts_with("-webkit-image-set(") {
            // To its matching parenthesis; kept only when every picture in it is written in.
            let mut depth = 0;
            let mut end = css.len();
            for (k, c) in css[i..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = i + k + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let body = &lower[i..end];
            if body.contains("http") || body.contains("//") {
                out.push_str("none");
            } else {
                out.push_str(&css[i..end]);
            }
            i = end;
            continue;
        }
        if rest.starts_with("url(") {
            // (Looked for once, not again from each of many that are never closed.)
            if close.is_some_and(|c| c < i + 4) {
                close = css[i + 4..].find(')').map(|n| i + 4 + n);
            }
            let Some(end) = close else {
                // Never closed: a browser closes it at the text's end, so it's judged as one that is.
                let inner = css[i + 4..].trim().trim_matches(['"', '\'']).trim();
                let kept = property.background_at(&lower, i) && !inner.contains(['"', '\'', '(', '\\']) && safe_picture(inner);
                out.push_str(&if kept { format!("url(\"{inner}\")") } else { "none".to_owned() });
                break;
            };
            {
                let close = end - (i + 4);
                let inner = css[i + 4..i + 4 + close].trim().trim_matches(['"', '\'']).trim();
                let inner_lower = inner.to_ascii_lowercase();
                // A picture from the web only as a background; anything else (a cursor, a mask, a
                // list's bullet, generated content) only when it's written in or attached. No fonts.
                let background = property.background_at(&lower, i);
                let local = inner_lower.starts_with("data:image/") || inner_lower.starts_with("cid:");
                if local || (background && safe_picture(inner)) {
                    out.push_str(&css[i..i + 4 + close + 1]);
                } else {
                    out.push_str("none");
                }
                i += 4 + close + 1;
                property.skip(i);
                continue;
            }
        }
        let ch = css[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn local(base: &BaseDocument, id: NodeId) -> Option<(String, bool)> {
    let el = base.get_node(id)?.element_data()?;
    Some((el.name.local.to_string().to_ascii_lowercase(), el.name.ns == ns!(svg)))
}

/// Cleans `doc` in place.
/// An element's attributes to drop, its cleaned style, and attributes to set again rewritten.
type AttrChange = (NodeId, Vec<String>, Option<String>, Vec<(String, String)>);

pub(crate) fn clean(doc: &mut HtmlDocument, media: Media) -> Cleaned {
    let mut cleaned = Cleaned::default();
    let mut dropped_ids: Vec<NodeId> = Vec::new();
    let mut unwrap: Vec<NodeId> = Vec::new();
    let mut flatten: Vec<(NodeId, String)> = Vec::new();
    let mut attr_changes: Vec<AttrChange> = Vec::new();
    {
        let base: &BaseDocument = doc;
        let Some(root) = base.try_root_element() else { return cleaned };
        let mut stack = vec![(root.id, 1usize)];
        while let Some((id, depth)) = stack.pop() {
            let Some(node) = base.get_node(id) else { continue };
            let Some((name, svg)) = local(base, id) else { continue };
            let dropped = if svg { !SVG_KEEP.contains(&name.as_str()) } else { DROP.contains(&name.as_str()) || (name == "a" && is_svg_parent(base, id)) };
            if dropped {
                dropped_ids.push(id);
                continue;
            }
            if UNWRAP.contains(&name.as_str()) || base.get_node(id).and_then(|n| n.element_data()).is_some_and(|e| e.name.ns == ns!(mathml)) {
                unwrap.push(id);
            }
            if depth >= MAX_DEPTH {
                flatten.push((id, text_of(base, id)));
                continue;
            }
            // Attributes.
            if let Some(el) = node.element_data() {
                let mut remove = Vec::new();
                let mut style = None;
                let mut set: Vec<(String, String)> = Vec::new();
                for a in el.attrs() {
                    let k = a.name.local.to_string().to_ascii_lowercase();
                    let v = a.value.as_str();
                    let bad = k.starts_with("on")
                        || DROP_ATTRS.contains(&k.as_str())
                        || (k == "href" && !(matches!(name.as_str(), "a" | "area") && safe_href(v)) && !(svg && v.trim_start().starts_with('#')))
                        // The reader's own links mean nothing in a browser or on paper.
                        || (k == "href" && matches!(media, Media::Export { .. }) && crate::guard::reader_link(v))
                        || (matches!(k.as_str(), "src") && !(name == "img" && media.picture(v)))
                        || (k == "background" && !media.picture(v))
                        || (k.ends_with(":href") || k == "xlink")
                        // SVG's own attributes are CSS as well (`fill="url(https://…)"`).
                        || (svg && k != "style" && media.blocked() && v.contains(['(', '\\']) && media.styles(v.to_owned()) != v)
                        || (svg && matches!(k.as_str(), "attributename" | "to" | "from" | "values" | "by"));
                    if bad {
                        remove.push(a.name.local.to_string());
                    } else if k == "media" && matches!(name.as_str(), "style" | "source") {
                        // Rewritten like the queries in a sheet (`media_by_height`): dropped and
                        // set again.
                        remove.push(a.name.local.to_string());
                        set.push((k.clone(), match media {
                            Media::Render => media_prelude(v),
                            Media::Export { width, .. } => freeze_prelude(v, width),
                        }));
                    } else if k == "align" {
                        // Blitz's presentational hints match `align` case-sensitively ("center",
                        // "left", "right"); email builders often emit `align="CENTER"`.
                        let lower = v.trim().to_ascii_lowercase();
                        if matches!(lower.as_str(), "center" | "left" | "right" | "justify") && lower != v {
                            set.push((k.clone(), lower));
                        }
                    } else if matches!(k.as_str(), "bgcolor" | "color" | "bordercolor") && bare_hex(v) {
                        // A colour written without its # (`bgcolor=\"5caad2\"`): browsers read it
                        // as hex (the legacy colour rules), Blitz ignored it.
                        set.push((k.clone(), format!("#{}", v.trim())));
                    } else if k == "style" {
                        let c = media.styles(static_declarations(&clean_css(v)));
                        if c != v {
                            style = Some(c);
                        }
                    }
                }
                if !remove.is_empty() || style.is_some() || !set.is_empty() {
                    attr_changes.push((id, remove, style, set));
                }
            }
            for &c in node.children.iter().rev() {
                stack.push((c, depth + 1));
            }
        }
    }
    // Style sheets: their text cleaned.
    // (Each sheet's text goes into its first text node, the others emptied: Blitz sets text on a
    // text node, not on an element.)
    // Not one that's about to go (a `<style>` inside inline SVG, or inside any dropped element):
    // rewriting its text queues it for Blitz, and once dropped the queue pointed at nothing (a
    // panic: round 8's attacker).
    let going: std::collections::HashSet<NodeId> = dropped_ids.iter().copied().collect();
    let sheets: Vec<(Vec<NodeId>, String)> = {
        let base: &BaseDocument = doc;
        base.tree()
            .iter()
            .filter(|(_, n)| n.element_data().is_some_and(|e| &*e.name.local == "style"))
            .filter(|(id, _)| !std::iter::successors(Some(*id), |&p| base.get_node(p).and_then(|n| n.parent)).any(|p| going.contains(&p)))
            .filter_map(|(_, n)| {
                let parts: Vec<NodeId> = n.children.iter().copied().filter(|&c| base.get_node(c).is_some_and(|t| t.text_data().is_some())).collect();
                let text: String = parts.iter().filter_map(|&c| base.get_node(c)?.text_data().map(|t| t.content.clone())).collect();
                let c = static_rules(&clean_css(&text));
                let c = match media {
                    Media::Render => media_by_height(&c),
                    Media::Export { width, .. } => media.styles(freeze_media(&c, width)),
                };
                (c != text && !parts.is_empty()).then_some((parts, c))
            })
            .collect()
    };
    // Direction controls (U+202A–U+202E, U+2066–U+2069) out of the words: Blitz drew `4471 0099` between U+202E and U+202C
    // in one order while speech and copy, reading the characters, said another (round 8's
    // attacker). Without them every reader of the text sees it in the order it's written.
    let bidi = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let unbidi: Vec<(NodeId, String)> = {
        let base: &BaseDocument = doc;
        base.tree().iter().filter_map(|(id, n)| n.text_data().filter(|t| t.content.contains(bidi)).map(|t| (id, t.content.replace(bidi, "")))).collect()
    };
    let mut m = doc.mutate();
    for (id, text) in &unbidi {
        m.set_node_text(*id, text);
        cleaned.attributes += 1;
    }
    for (parts, css) in &sheets {
        for (k, &id) in parts.iter().enumerate() {
            m.set_node_text(id, if k == 0 { css } else { "" });
        }
        cleaned.attributes += 1;
    }
    for (id, remove, style, set) in attr_changes {
        for k in &remove {
            m.clear_attribute(id, QualName::new(None, ns!(), markup5ever::LocalName::from(k.as_str())));
            cleaned.attributes += 1;
        }
        if let Some(s) = style {
            m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &s);
            cleaned.attributes += 1;
        }
        for (k, v) in set {
            m.set_attribute(id, QualName::new(None, ns!(), markup5ever::LocalName::from(k.as_str())), &v);
            cleaned.attributes += 1;
        }
    }
    for (id, text) in flatten {
        if m.doc.get_node(id).is_some() {
            drop_children_bottom_up(&mut m, id, true);
            let t = m.create_text_node(&text);
            m.append_children(id, &[t]);
            cleaned.flattened += 1;
        }
    }
    for id in unwrap {
        if m.doc.get_node(id).is_some() && m.node_has_parent(id) {
            let kids = m.child_ids(id);
            m.insert_nodes_before(id, &kids);
            m.remove_and_drop_node(id);
            cleaned.elements += 1;
        }
    }
    for id in dropped_ids {
        if m.doc.get_node(id).is_some() && m.node_has_parent(id) {
            drop_children_bottom_up(&mut m, id, false);
            m.remove_and_drop_node(id);
            cleaned.elements += 1;
        }
    }
    drop(m);
    cleaned.elements += limit_inline_drawings(doc);
    cleaned
}

/// An inline drawing's description when it isn't kept: `aria-label`, else its own `<title>`, else none. Not more
/// of it than a line or two.
fn drawing_description(base: &BaseDocument, id: NodeId) -> Option<String> {
    let short = |s: &str| if s.chars().count() > 200 { s.chars().take(199).chain(['…']).collect() } else { s.to_owned() };
    let node = base.get_node(id)?;
    let bidi = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    if let Some(label) = node
        .element_data()
        .and_then(|el| el.attr(markup5ever::LocalName::from("aria-label")))
        .map(|s| s.replace(bidi, ""))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        return Some(short(&label));
    }
    for &child in &node.children {
        if base
            .get_node(child)
            .and_then(|n| n.element_data())
            .is_some_and(|el| el.name.local == local_name!("title"))
        {
            let title = text_of(base, child).trim().to_owned();
            if !title.is_empty() {
                return Some(short(&title));
            }
        }
    }
    None
}

/// Counts one inline drawing's elements, attribute and text bytes, and letters, ending early past
/// its limits. Nested drawings count with the outer one.
fn measure_inline_drawing(
    base: &BaseDocument,
    svg_id: NodeId,
    max_elements: usize,
    max_bytes: usize,
    max_letters: usize,
) -> Option<(usize, usize, usize)> {
    let (mut elements, mut bytes, mut letters) = (0usize, 0usize, 0usize);
    let mut was_letter = false;
    let mut stack = vec![(svg_id, false)];
    while let Some((id, in_text)) = stack.pop() {
        let Some(node) = base.get_node(id) else { continue };
        if let Some(el) = node.element_data() {
            elements += 1;
            if elements > max_elements {
                return None;
            }
            for a in el.attrs() {
                bytes = bytes.saturating_add(a.name.local.len()).saturating_add(a.value.len());
                if bytes > max_bytes {
                    return None;
                }
            }
            if el.name.local == local_name!("text") {
                was_letter = false;
            }
            let child_in_text = in_text || matches!(el.name.local, local_name!("text") | local_name!("tspan"));
            for &c in node.children.iter().rev() {
                stack.push((c, child_in_text));
            }
        } else if let Some(t) = node.text_data() {
            bytes = bytes.saturating_add(t.content.len());
            if bytes > max_bytes {
                return None;
            }
            if in_text {
                for c in t.content.chars() {
                    if matches!(c, ' ' | '\t' | '\n' | '\r') {
                        if was_letter {
                            was_letter = false;
                            continue;
                        }
                    } else {
                        was_letter = true;
                    }
                    letters += 1;
                    if letters > max_letters {
                        return None;
                    }
                }
            }
        }
    }
    Some((elements, bytes, letters))
}

/// Keeps inline drawings within per-drawing and whole-message limits in document order. Any past a
/// limit is removed, leaving its description as text if it has one.
fn limit_inline_drawings(doc: &mut HtmlDocument) -> usize {
    let mut over: Vec<(NodeId, Option<String>)> = Vec::new();
    {
        let base: &BaseDocument = doc;
        let Some(root) = base.try_root_element() else { return 0 };
        let (mut drawings, mut elements, mut bytes, mut letters) = (0usize, 0usize, 0usize, 0usize);
        let mut stack = vec![root.id];
        while let Some(id) = stack.pop() {
            let Some(node) = base.get_node(id) else { continue };
            if node.element_data().is_some_and(|el| el.name.local == local_name!("svg")) {
                let measured = (drawings < MAX_INLINE_DRAWINGS).then(|| {
                    measure_inline_drawing(
                        base,
                        id,
                        MAX_INLINE_ELEMENTS.min(MAX_INLINE_TOTAL_ELEMENTS - elements),
                        MAX_INLINE_BYTES.min(MAX_INLINE_TOTAL_BYTES - bytes),
                        MAX_INLINE_LETTERS.min(MAX_INLINE_TOTAL_LETTERS - letters),
                    )
                }).flatten();
                if let Some((e, b, l)) = measured {
                    drawings += 1;
                    elements += e;
                    bytes += b;
                    letters += l;
                } else {
                    over.push((id, drawing_description(base, id)));
                }
                continue;
            }
            for &c in node.children.iter().rev() {
                stack.push(c);
            }
        }
    }
    if over.is_empty() {
        return 0;
    }
    let mut removed = 0;
    let mut m = doc.mutate();
    for (id, desc) in over {
        if m.doc.get_node(id).is_some() && m.node_has_parent(id) {
            if let Some(text) = desc {
                let t = m.create_text_node(&text);
                m.insert_nodes_before(id, &[t]);
            }
            drop_children_bottom_up(&mut m, id, false);
            m.remove_and_drop_node(id);
            removed += 1;
        }
    }
    removed
}

/// Drop deep descendants of `root` in bottom-up chunks of at most 64 levels so Blitz's recursive
/// node teardown never overflows the stack, while leaving ordinary subtrees untouched and never
/// touching `<style>`/`<title>` nodes that Blitz queues for deferred flush on drop.
fn drop_children_bottom_up(m: &mut blitz_dom::DocumentMutator<'_>, root: NodeId, drop_root_children: bool) {
    const CHUNK: usize = 64;
    let mut cuts = Vec::new();
    let mut stack = vec![(root, 0usize)];
    while let Some((id, since_cut)) = stack.pop() {
        let kids = m.child_ids(id);
        if kids.is_empty() {
            continue;
        }
        let is_tracked = m
            .doc
            .get_node(id)
            .and_then(|n| n.element_data())
            .is_some_and(|e| matches!(&*e.name.local, "style" | "title"));
        let next_since = if since_cut >= CHUNK && !is_tracked {
            cuts.push(id);
            0
        } else {
            since_cut + 1
        };
        for c in kids {
            stack.push((c, next_since));
        }
    }
    for id in cuts.into_iter().rev() {
        if m.doc.get_node(id).is_some() {
            m.remove_and_drop_all_children(id);
        }
    }
    if drop_root_children && m.doc.get_node(root).is_some() {
        m.remove_and_drop_all_children(root);
    }
}

fn is_svg_parent(base: &BaseDocument, id: NodeId) -> bool {
    base.get_node(id).and_then(|n| n.parent).and_then(|p| local(base, p)).is_some_and(|(_, svg)| svg)
}

/// The words under `id`, in order, each text node's followed by a space.
fn text_of(base: &BaseDocument, id: NodeId) -> String {
    let mut s = String::new();
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        let Some(node) = base.get_node(n) else { continue };
        if let Some(t) = node.text_data() {
            s.push_str(&t.content);
            s.push(' ');
        }
        stack.extend(node.children.iter().rev().copied());
    }
    s
}

/// A page for a browser or a printer: ` + "`page`" + ` parsed, cleaned, and written out again from the tree with
/// ` + "`head_first`" + ` (the export's charset and policy) first in its head.
pub(crate) fn harden(page: &str, head_first: &str, width: Option<f32>, web: bool) -> String {
    let capped = crate::nesting::cap_deep_nesting(page);
    let mut doc = HtmlDocument::from_html(&capped, blitz_dom::DocumentConfig::default());
    clean(&mut doc, Media::Export { width, web });
    serialize(&doc, head_first, "")
}

/// The cleaned document as HTML: `head_first` goes first in its head, `body_first` first in its body.
pub(crate) fn serialize(doc: &BaseDocument, head_first: &str, body_first: &str) -> String {
    let mut out = String::from("<!DOCTYPE html>\n");
    let Some(root) = doc.try_root_element() else { return out };
    write_node(doc, root.id, head_first, body_first, &mut out);
    out
}

const VOID: &[&str] = &["area", "br", "col", "hr", "img", "wbr"];

fn escape_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            _ => out.push(c),
        }
    }
}

fn write_node(doc: &BaseDocument, root: NodeId, head_first: &str, body_first: &str, out: &mut String) {
    enum Step {
        Visit(NodeId),
        Close(String),
    }
    let mut stack = vec![Step::Visit(root)];
    while let Some(step) = stack.pop() {
        let id = match step {
            Step::Close(name) => {
                out.push_str("</");
                out.push_str(&name);
                out.push('>');
                continue;
            }
            Step::Visit(id) => id,
        };
        let Some(node) = doc.get_node(id) else { continue };
        if let Some(t) = node.text_data() {
            let in_style = node.parent.and_then(|p| doc.get_node(p)).and_then(|p| p.element_data()).is_some_and(|e| &*e.name.local == "style");
            if in_style {
                out.push_str(&t.content.replace("</", "<\\/"));
            } else {
                escape_text(&t.content, out);
            }
            continue;
        }
        let Some(el) = node.element_data() else {
            for &c in node.children.iter().rev() {
                stack.push(Step::Visit(c));
            }
            continue;
        };
        let name = el.name.local.to_string().to_ascii_lowercase();
        out.push('<');
        out.push_str(&name);
        for a in el.attrs() {
            let k = a.name.local.to_string().to_ascii_lowercase();
            if !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':') {
                continue;
            }
            out.push(' ');
            out.push_str(&k);
            out.push_str("=\"");
            for c in a.value.chars() {
                match c {
                    '&' => out.push_str("&amp;"),
                    '"' => out.push_str("&quot;"),
                    '<' => out.push_str("&lt;"),
                    _ => out.push(c),
                }
            }
            out.push('"');
        }
        out.push('>');
        if VOID.contains(&name.as_str()) {
            continue;
        }
        if name == "head" {
            out.push_str(head_first);
        }
        if name == "body" {
            out.push_str(body_first);
        }
        stack.push(Step::Close(name));
        for &c in node.children.iter().rev() {
            stack.push(Step::Visit(c));
        }
    }
}

/// After styles: text nobody can see loses its words (a size under 1 px, hidden, fully
/// transparent, ink the colour of its ground with no picture behind it, placed far off the page,
/// or inside a box clipped to nothing), so copying and finding agree with what's on the screen;
/// and nothing stays fixed or sticky (drawn over the rest of the message as it scrolls).
/// Returns how many changed; the caller resolves again when any did.
/// `page`: the reader's page ground under the message, when the sender's ink and grounds are drawn
/// as written (None when the reader adapts them afterwards, as in dark mode: no ink is judged
/// against its ground then).
/// `id` is past the page's right edge only because the table row it's in runs past it: its
/// nearest cell starts there, every cell of its row has a width the sender gave, nothing from the
/// cell's table down to `id` is positioned, and the table itself starts inside the page.
fn pushed_by_row(base: &blitz_dom::BaseDocument, id: blitz_dom::NodeId, page_width: f32) -> bool {
    let mut up = Some(id);
    while let Some(a) = up {
        let Some(n) = base.get_node(a) else { return false };
        if n.is_element() && base.resolved_style_value(a, "position") != "static" {
            return false;
        }
        if n.element_data().is_some_and(|e| matches!(&*e.name.local, "td" | "th")) {
            let mut t = n.parent;
            while let Some(p) = t {
                let Some(pn) = base.get_node(p) else { return false };
                if base.resolved_style_value(p, "position") != "static" {
                    return false;
                }
                if pn.element_data().is_some_and(|e| &*e.name.local == "table") {
                    // Any in-flow table starting inside the page may still be narrowed by table
                    // fitting or scaled by fit_width; never delete its right-hand cell text early.
                    let tx = pn.absolute_position(0.0, 0.0).x;
                    return n.absolute_position(0.0, 0.0).x >= page_width && tx >= -1.0 && tx < page_width;
                }
                t = pn.parent;
            }
            return false;
        }
        up = n.parent;
    }
    false
}

/// `page`: what's under the message when its colours are drawn as written; `written_on`: what they
/// were written for when the reader adapts them after this (dark mode).
pub(crate) fn unseen_and_fixed(doc: &mut HtmlDocument, page: Option<[u8; 3]>, written_on: Option<[u8; 3]>, reader: [u8; 3]) -> usize {
    let mut blank: Vec<NodeId> = Vec::new();
    let mut unfix: Vec<(NodeId, String)> = Vec::new();
    // Words in the reader's own ink on a ground the sender painted that it can't be read on: the
    // sender never coloured them (a dark design's date line, left to the default), so they're
    // given ink that reads there rather than taken for words hidden on purpose.
    let mut reink: Vec<(NodeId, [u8; 3])> = Vec::new();
    {
        let base: &BaseDocument = doc;
        let px = |id: NodeId, prop: &str| base.resolved_style_value(id, prop).trim_end_matches("px").trim().parse::<f32>().ok();
        let page_width = base.try_root_element().map_or(f32::MAX, |r| r.final_layout().size.width.max(1.0));
        for (id, node) in base.tree().iter() {
            if node.is_element() && node.primary_styles().is_some() {
                let pos = base.resolved_style_value(id, "position");
                // Absolute too: a box laid over the message (a fake sender line over the real one, a
                // white sheet with other words over the body) shows what find and copy don't. Gmail
                // drops positioning for the same reason.
                // (An absolute box parked off the page, a hidden preheader, stays: its words are
                // blanked below and it draws nothing.)
                let parked = pos == "absolute" && (px(id, "left").is_some_and(|v| v < -1000.0) || px(id, "top").is_some_and(|v| v < -1000.0));
                if pos == "fixed" || pos == "sticky" || (pos == "absolute" && !parked) {
                    let old = node.element_data().and_then(|e| e.attr(local_name!("style"))).unwrap_or("").trim().trim_end_matches(';').to_owned();
                    let sep = if old.is_empty() { "" } else { ";" };
                    unfix.push((id, format!("{old}{sep}position:static !important")));
                } else if numbers_cut(base, id) {
                    // An ordered list whose numbers would be drawn past the message's left edge
                    // (`<ol start="4471009" style="padding-left:0">`): numbered inside its items, so
                    // the number read is the number seen.
                    let old = node.element_data().and_then(|e| e.attr(local_name!("style"))).unwrap_or("").trim().trim_end_matches(';').to_owned();
                    let sep = if old.is_empty() { "" } else { ";" };
                    unfix.push((id, format!("{old}{sep}list-style-position:inside !important")));
                }
                continue;
            }
            let Some(t) = node.text_data() else { continue };
            if t.content.trim().is_empty() {
                continue;
            }
            let Some(parent) = node.parent.filter(|&p| base.get_node(p).is_some_and(|n| n.is_element() && n.primary_styles().is_some())) else { continue };
            // A style sheet's or a title's text isn't words on the page; a blocked picture's
            // caption is the reader's own.
            if up(base, parent).any(|a| {
                matches!(local(base, a).map(|(n, _)| n).as_deref(), Some("style" | "script" | "title" | "head"))
                    || base.get_node(a).and_then(|n| n.element_data()).is_some_and(|e| e.attr(markup5ever::LocalName::from("data-inbox-blocked-img")).is_some())
            }) {
                continue;
            }
            // Type of a pixel or so, or ink with no colour at all (a preheader's
            // `font-size:1px; color:transparent`), draws nothing anyone reads.
            let clear_ink = {
                let c = base.resolved_style_value(parent, "color");
                c.strip_prefix("rgba(").and_then(|v| v.trim_end_matches(')').rsplit(',').next().map(str::trim).and_then(|a| a.parse::<f32>().ok())).is_some_and(|a| a < 0.05)
            };
            let font = px(parent, "font-size").unwrap_or(16.0);
            let hidden = px(parent, "font-size").is_some_and(|s| s <= 1.5)
                || clear_ink
                || matches!(base.resolved_style_value(parent, "visibility").as_str(), "hidden" | "collapse")
                // Pushed out to the left by an indent (`text-indent:-999px`, `-99%`): 200 px or
                // more, or half the box once that's 60 px (a hanging indent is a few ems).
                || {
                    // (A percentage stays one when resolved: of the box's width.)
                    let w = base.get_node(parent).map_or(0.0, |n| n.final_layout().size.width);
                    let indent = base.resolved_style_value(parent, "text-indent");
                    let v = match indent.trim().strip_suffix('%') {
                        Some(pct) => pct.trim().parse::<f32>().ok().map(|p| p / 100.0 * w),
                        None => px(parent, "text-indent"),
                    };
                    v.is_some_and(|v| v <= -200.0 || (v < 0.0 && -v >= (w * 0.5).max(60.0)))
                }
                // Starting at or past the message's right edge (`position:relative;left:5000px`):
                // cut off by its box. Not a cell pushed there by its row: a row of cells given more
                // width than the reader has (public 0211's four 150 px cells at 480) is fitted to
                // its table after this (`oversized_cells`), where its words are seen.
                || (base.get_node(parent).is_some_and(|n| n.absolute_position(0.0, 0.0).x >= page_width) && !pushed_by_row(base, parent, page_width))
                // Letters piled on one another (`letter-spacing:-0.7em`).
                || px(parent, "letter-spacing").is_some_and(|v| v <= -0.3 * font)
                || up(base, parent).any(|a| {
                    base.resolved_style_value(a, "opacity").trim().parse::<f32>().is_ok_and(|o| o < 0.01)
                        // Zoomed to a speck (`zoom:0.02`).
                        || base.resolved_style_value(a, "zoom").trim().parse::<f32>().is_ok_and(|z| z < 0.2)
                        // A box that clips, laid out too short or narrow to show a line of its
                        // words in (round 8's attacker: `height:1px`, `2px` for 40 px type).
                        || base.get_node(a).is_some_and(|n| {
                            let size = n.final_layout().size;
                            let short = (font * 0.5).max(2.0);
                            (base.resolved_style_value(a, "overflow-y") != "visible" && (size.height < short || px(a, "max-height").is_some_and(|v| v < short)))
                                || (base.resolved_style_value(a, "overflow-x") != "visible" && size.width < 2.0)
                        })
                        || (matches!(base.resolved_style_value(a, "position").as_str(), "absolute" | "fixed") && (px(a, "left").is_some_and(|v| v < -1000.0) || px(a, "top").is_some_and(|v| v < -1000.0)))
                        // Clipped to nothing: a computed zero maximum (after the sender's media
                        // queries), or a zero they wrote that the layout keeps.
                        || (base.resolved_style_value(a, "overflow-x") == "hidden" && base.get_node(a).is_some_and(|n| {
                            let size = n.final_layout().size;
                            ["max-height", "max-width"].iter().any(|p| base.resolved_style_value(a, p) == "0px")
                                || (written_zero(n, "height") && size.height < 1.0)
                                || (written_zero(n, "width") && size.width < 1.0)
                        }))
                });
            if hidden {
                blank.push(id);
            } else if let Some(ground) = page.and_then(|_| uncoloured_on(base, parent, reader)) {
                if !reink.iter().any(|&(p, _)| p == parent) {
                    // The reader's ink for whichever side of the middle the ground is on.
                    let ink = if luminance(ground) < 0.18 { [0xe4, 0xe6, 0xeb] } else { [0x1c, 0x1e, 0x24] };
                    reink.push((parent, ink));
                }
            } else if ink_on_ground(base, parent, page)
                // (The reader's own ink isn't the sender's: words left uncoloured are given one
                // that reads as the mail is darkened.)
                || (!reader_inked(base, parent, reader) && ink_on_ground(base, parent, written_on))
            {
                blank.push(id);
            }
        }
    }
    for (id, [r, g, b]) in reink {
        let ink = format!("color:#{r:02x}{g:02x}{b:02x} !important");
        if let Some((_, style)) = unfix.iter_mut().find(|(u, _)| *u == id) {
            style.push(';');
            style.push_str(&ink);
        } else {
            let old = doc.get_node(id).and_then(|n| n.element_data()).and_then(|e| e.attr(local_name!("style"))).unwrap_or("").trim().trim_end_matches(';').to_owned();
            let sep = if old.is_empty() { "" } else { ";" };
            unfix.push((id, format!("{old}{sep}{ink}")));
        }
    }
    let changed = blank.len() + unfix.len();
    if changed == 0 {
        return 0;
    }
    let mut m = doc.mutate();
    for id in blank {
        m.set_node_text(id, "");
    }
    for (id, style) in unfix {
        m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
    }
    drop(m);
    changed
}

/// An `ol` whose widest number, drawn outside its items, wouldn't fit left of them within the
/// message (about 0.6 em a character, with its `. `).
fn numbers_cut(base: &BaseDocument, id: NodeId) -> bool {
    if local(base, id).map(|(n, _)| n).as_deref() != Some("ol") || base.resolved_style_value(id, "list-style-position") == "inside" {
        return false;
    }
    let Some(node) = base.get_node(id) else { return false };
    let Some(first) = node.children.iter().copied().find(|&c| local(base, c).map(|(n, _)| n).as_deref() == Some("li")) else { return false };
    let digits = crate::a11y::ol_max_digits(base, id);
    if digits == 0 {
        return false;
    }
    let font = base.resolved_style_value(first, "font-size").trim_end_matches("px").trim().parse::<f32>().unwrap_or(16.0);
    let x = base.get_node(first).map_or(0.0, |n| n.absolute_position(0.0, 0.0).x);
    x < (digits as f32 + 2.0) * 0.6 * font
}

/// The element's own style gives `prop` a zero ("0", "0px", "0 !important").
fn written_zero(node: &blitz_dom::Node, prop: &str) -> bool {
    let Some(style) = node.element_data().and_then(|e| e.attr(local_name!("style"))) else { return false };
    style.split(';').filter_map(|d| d.split_once(':')).filter(|(k, _)| k.trim().eq_ignore_ascii_case(prop)).any(|(_, v)| {
        let v = v.to_ascii_lowercase().replace("!important", "");
        matches!(v.trim(), "0" | "0px" | "0pt" | "0em" | "0%")
    })
}

/// `id` and its element ancestors.
fn up(base: &BaseDocument, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::successors(Some(id), move |&n| base.get_node(n).and_then(|n| n.parent)).filter(move |&n| base.get_node(n).is_some_and(|n| n.is_element() && n.primary_styles().is_some()))
}

/// Whether `id`'s words are in the reader's own ink: the sender never coloured them.
fn reader_inked(base: &BaseDocument, id: NodeId, reader: [u8; 3]) -> bool {
    solid(&base.resolved_style_value(id, "color")).is_some_and(|ink| ink.iter().zip(reader).all(|(a, b)| a.abs_diff(b) <= 2))
}

/// Ink the colour of the ground it's drawn on: the nearest one painted around it (its own, a cell's,
/// a wrapper's), else the reader's page (`page`; None when the reader adapts ink and grounds). White on white set on one span is the usual way
/// to hide words; round 8's attacker set the white two boxes up. A picture on the way may show
/// through, so none is assumed then.
fn ink_on_ground(base: &BaseDocument, id: NodeId, page: Option<[u8; 3]>) -> bool {
    // Ink and grounds that the reader adapts afterwards (dark mode) can't be judged here.
    let Some(page) = page else { return false };
    let Some(ink) = solid(&base.resolved_style_value(id, "color")) else { return false };
    // The ground it's drawn on: its own, else the nearest painted one around it (a picture on the
    // way may show through, so none is assumed then).
    let mut at = Some(id);
    while let Some(a) = at {
        let image = base.resolved_style_value(a, "background-image");
        // A picture (blocked or not, in CSS or a cell's old `background` attribute) may show
        // through: the words may be on it.
        let attr_picture = base.get_node(a).and_then(|n| n.element_data()).is_some_and(|e| e.attr(local_name!("background")).is_some_and(|v| !v.trim().is_empty()));
        if image.contains("url(") || attr_picture {
            return false;
        }
        // A gradient ground: hidden only when every colour in it is the ink's.
        if image.contains("gradient(") {
            let stops = colours_in(&image);
            return !stops.is_empty() && stops.iter().all(|&c| alike(ink, c));
        }
        if let Some(bg) = solid(&base.resolved_style_value(a, "background-color")) {
            return alike(ink, bg);
        }
        at = base.get_node(a).and_then(|n| n.parent).filter(|&p| base.get_node(p).is_some_and(|n| n.is_element() && n.primary_styles().is_some()));
    }
    // Nothing painted on the way: it's drawn on the reader's own page (a sender's white ground
    // the reader dropped because it matched, round 8's attacker's white-on-white).
    alike(ink, page)
}

/// The ground `id`'s words are drawn on when they're in the reader's own ink (`reader`, the ink the
/// sender never set) and that ground is one the sender painted that they don't read on (a contrast
/// under 3): the nearest solid background around them. None where they read, where the ink is the
/// sender's own, or where a picture or gradient may be behind them.
fn uncoloured_on(base: &BaseDocument, id: NodeId, reader: [u8; 3]) -> Option<[u8; 3]> {
    let ink = solid(&base.resolved_style_value(id, "color"))?;
    if ink.iter().zip(reader).any(|(a, b)| a.abs_diff(b) > 2) {
        return None;
    }
    let mut at = Some(id);
    while let Some(a) = at {
        let image = base.resolved_style_value(a, "background-image");
        let attr_picture = base.get_node(a).and_then(|n| n.element_data()).is_some_and(|e| e.attr(local_name!("background")).is_some_and(|v| !v.trim().is_empty()));
        if image.contains("url(") || image.contains("gradient(") || attr_picture {
            return None;
        }
        if let Some(bg) = solid(&base.resolved_style_value(a, "background-color")) {
            let (x, y) = (luminance(ink), luminance(bg));
            return ((x.max(y) + 0.05) / (x.min(y) + 0.05) < 3.0).then_some(bg);
        }
        at = base.get_node(a).and_then(|n| n.parent).filter(|&p| base.get_node(p).is_some_and(|n| n.is_element() && n.primary_styles().is_some()));
    }
    None
}

/// A colour's relative luminance (WCAG), 0 to 1.
fn luminance(c: [u8; 3]) -> f32 {
    let ch = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
}

/// Two colours too close to read one on the other: a contrast ratio under 1.12 (`#f20000` on
/// `#ff0000` is 1.10; the lightest grey footers mail uses, `#cccccc` on white, 1.6) and no
/// channel more than 48 apart (grey on orange of the same lightness reads by its hue).
fn alike(a: [u8; 3], b: [u8; 3]) -> bool {
    if a.iter().zip(b).any(|(x, y)| x.abs_diff(y) > 48) {
        return false;
    }
    let lum = |c: [u8; 3]| {
        let ch = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05) < 1.12
}

/// The colours written in a computed gradient (`rgb(…)`/`rgba(…)`); none at all when one is
/// see-through (the ground beneath shows there).
fn colours_in(image: &str) -> Vec<[u8; 3]> {
    let mut out = Vec::new();
    let mut rest = image;
    while let Some(at) = rest.find("rgb") {
        let Some(end) = rest[at..].find(')') else { break };
        let part = &rest[at..at + end + 1];
        let Some(c) = solid(part) else { return Vec::new() };
        out.push(c);
        rest = &rest[at + end + 1..];
    }
    out
}

/// "rgb(1, 2, 3)" / "rgba(…, a)" with a at least 0.9.
fn solid(css: &str) -> Option<[u8; 3]> {
    let inner = css.trim().strip_prefix("rgba(").or_else(|| css.trim().strip_prefix("rgb("))?.strip_suffix(')')?;
    let v: Vec<f32> = inner.split([',', ' ', '/']).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    match v.as_slice() {
        [r, g, b] => Some([*r as u8, *g as u8, *b as u8]),
        [r, g, b, a] if *a >= 0.9 => Some([*r as u8, *g as u8, *b as u8]),
        _ => None,
    }
}

/// Which document a cleaned sheet is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Media {
    /// The reader's: width queries become height queries (`media_by_height`).
    Render,
    /// An export for a browser or a printer, frozen to what the reader showed: queries are
    /// decided now for a screen this wide (CSS px; None leaves width queries as written), so a
    /// printout holds what the person read. `web`: the person showed its pictures, so it may name
    /// ones on the web.
    Export { width: Option<f32>, web: bool },
}

impl Media {
    /// Whether a picture may come from `v` (`safe_picture`), in a page that names none on the web
    /// unless they were shown.
    fn picture(self, v: &str) -> bool {
        let written_in = || v.trim().get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:")) || v.trim().get(..4).is_some_and(|s| s.eq_ignore_ascii_case("cid:"));
        safe_picture(v) && (!self.blocked() || written_in())
    }

    fn blocked(self) -> bool {
        matches!(self, Media::Export { web: false, .. })
    }

    /// Cleaned CSS with no address on the web in it, for a page that may name none. Here, on the
    /// parsed page, since `preprocess` reads the page before it is parsed and can take a style for
    /// something else.
    fn styles(self, css: String) -> String {
        if self.blocked() { crate::preprocess::strip_remote_css_urls(&css) } else { css }
    }
}

/// Maximum nesting depth for conditional CSS at-rules (`@media`, `@supports`, etc.).
/// Deeper nested rule blocks are dropped in a single linear scan so hostile stylesheets cannot
/// overflow the stack here or in Stylo.
const MAX_CSS_NESTING: usize = 64;

/// The CSS rules a sheet may keep: no motion (animations and transitions, which could show and
/// hide words after the first paint while find and copy see one state), and no rules keyed on the
/// pointer or focus (`:hover`, `:focus`, `:active` ...: what a link says must not change when
/// it's pointed at). Media blocks are kept, with these rules taken out of them.
pub(crate) fn static_rules(css: &str) -> String {
    let b = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut open_groups = 0usize;
    let mut i = 0;
    while i < b.len() {
        // White space and comments pass through untouched.
        if b[i].is_ascii_whitespace() {
            out.push(b[i] as char);
            i += 1;
            continue;
        }
        if css[i..].starts_with("/*") {
            let end = css[i + 2..].find("*/").map_or(css.len(), |e| i + 2 + e + 2);
            out.push_str(&css[i..end]);
            i = end;
            continue;
        }
        // The next rule's prelude, to its block or its end (an at-rule with no block).
        let Some(rel) = css[i..].find(['{', ';', '}']) else {
            out.push_str(&css[i..]);
            break;
        };
        let at = i + rel;
        match b[at] {
            b';' => {
                out.push_str(&css[i..=at]);
                i = at + 1;
            }
            b'}' => {
                open_groups = open_groups.saturating_sub(1);
                out.push_str(&css[i..=at]);
                i = at + 1;
            }
            _ => {
                let prelude = &css[i..at];
                let p = without_comments(prelude).trim().to_ascii_lowercase();
                if p.starts_with("@media") || p.starts_with("@supports") || p.starts_with("@document") || p.starts_with("@layer") || p.starts_with("@container") {
                    if open_groups < MAX_CSS_NESTING {
                        out.push_str(prelude);
                        out.push('{');
                        open_groups += 1;
                        i = at + 1;
                    } else {
                        // Past the nesting limit: drop the whole nested block in one linear scan.
                        i = block_end(css, at);
                    }
                    continue;
                }
                let close = block_end(css, at);
                // Its closing brace off, when it has one: a block left open runs to the end, whose
                // last byte can be inside a character (the reader's fuzz, round 16).
                let shut = close > at + 1 && css.as_bytes()[close - 1] == b'}';
                let inner = &css[at + 1..if shut { close - 1 } else { close }];
                if p.starts_with('@') && p.contains("keyframes") {
                    // Dropped with its frames.
                } else if !p.starts_with('@') && STATE_PSEUDOS.iter().any(|s| p.contains(s)) {
                    // Selectors that apply only while pointed at or focused go; the rest of the
                    // list (a:link beside a:hover) keeps the rule.
                    let kept: Vec<&str> = prelude.split(',').filter(|sel| {
                        let l = sel.to_ascii_lowercase();
                        !STATE_PSEUDOS.iter().any(|s| l.contains(s))
                    }).collect();
                    if !kept.is_empty() {
                        out.push_str(&kept.join(","));
                        out.push('{');
                        out.push_str(&static_declarations(inner));
                        out.push('}');
                    }
                } else {
                    out.push_str(prelude);
                    out.push('{');
                    out.push_str(&static_declarations(inner));
                    out.push('}');
                }
                i = close;
            }
        }
    }
    for _ in 0..open_groups {
        out.push('}');
    }
    out
}

/// `css` with its comments taken out.
fn without_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(a) = rest.find("/*") {
        out.push_str(&rest[..a]);
        rest = rest[a + 2..].find("*/").map_or("", |e| &rest[a + 2 + e + 2..]);
    }
    out.push_str(rest);
    out
}

/// Pseudo-classes that apply only while the pointer or focus is on something, or that a click
/// toggles.
const STATE_PSEUDOS: &[&str] = &[":hover", ":focus", ":active", ":target", ":checked", ":visited", ":focus-within", ":focus-visible", ":open"];

/// The index just past the block that opens at `open` (braces counted, strings and comments
/// skipped).
fn block_end(css: &str, open: usize) -> usize {
    let b = css.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        if let Some(q) = quote {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
        } else if c == b'"' || c == b'\'' {
            quote = Some(c);
        // Bytes: the escape's two-byte step can stop inside a character (a sender's
        // `\\\u{200d}` in a string), where a str slice panicked (the reader's fuzz, round 16).
        } else if b[i..].starts_with(b"/*") {
            i = b[i + 2..].windows(2).position(|w| w == b"*/").map_or(b.len(), |e| i + 2 + e + 2);
            continue;
        } else if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    b.len()
}

/// Declarations without animations and transitions, transforms, clip paths, masks and a text
/// fill colour (prefixed ones too), and with a string list marker made a bullet.
pub(crate) fn static_declarations(decls: &str) -> String {
    let lower = decls.to_ascii_lowercase();
    if !["animation", "transition", "transform", "translate", "scale", "rotate", "clip-path", "mask", "fill-color", "list-style"].iter().any(|k| lower.contains(k)) {
        return decls.to_owned();
    }
    let mut out = String::with_capacity(decls.len());
    let mut depth = 0i32;
    let mut start = 0;
    let flush = |part: &str, out: &mut String| {
        let name = part.split(':').next().unwrap_or("").trim().to_ascii_lowercase();
        let name = name.trim_start_matches("-webkit-").trim_start_matches("-moz-").trim_start_matches("-o-").trim_start_matches("-ms-");
        // Moved, scaled, cut or masked out of sight while still read and copied, or drawn in
        // no ink (round 8's attacker): what a sender's styles can't do here, as in Gmail.
        let unseen = matches!(name, "transform" | "transform-origin" | "transform-box" | "transform-style" | "translate" | "scale" | "rotate" | "clip-path" | "text-fill-color") || name.starts_with("mask");
        // A marker that is a string (`list-style-type: 'Wire to 4471…'`) is drawn and never
        // read: the list keeps a plain bullet.
        let string_marker = matches!(name, "list-style" | "list-style-type") && part.contains(['"', '\'']);
        if string_marker {
            out.push_str(if part.trim_end().ends_with(';') { "list-style-type:disc;" } else { "list-style-type:disc" });
        } else if !(name.starts_with("animation") || name.starts_with("transition") || unseen) {
            out.push_str(part);
        }
    };
    for (k, c) in decls.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ';' if depth <= 0 => {
                flush(&decls[start..=k], &mut out);
                start = k + 1;
            }
            _ => {}
        }
    }
    flush(&decls[start..], &mut out);
    out
}

/// A sheet's media queries decided for an export (`Media::Export`): each prelude that can be
/// decided becomes `all` or `not all`; the others stay as written.
pub(crate) fn freeze_media(css: &str, width: Option<f32>) -> String {
    let lower = css.to_ascii_lowercase();
    if !lower.contains("@media") {
        return css.to_owned();
    }
    let mut out = String::with_capacity(css.len());
    let mut i = 0;
    while let Some(at) = lower[i..].find("@media") {
        let start = i + at + "@media".len();
        let Some(open) = lower[start..].find('{') else { break };
        out.push_str(&css[i..start]);
        out.push(' ');
        out.push_str(&freeze_prelude(&css[start..start + open], width));
        i = start + open;
    }
    out.push_str(&css[i..]);
    out
}

/// One media query list decided for a screen `width` CSS px wide in the light scheme, or kept as
/// written when it can't be.
pub(crate) fn freeze_prelude(prelude: &str, width: Option<f32>) -> String {
    match media_matches(prelude, width) {
        Some(true) => "all".to_owned(),
        Some(false) => "not all".to_owned(),
        None => prelude.to_owned(),
    }
}

/// Whether a media query list matches a screen `width` wide in the light scheme; None when it
/// asks something this can't decide.
fn media_matches(list: &str, width: Option<f32>) -> Option<bool> {
    let mut any_unknown = false;
    for q in list.split(',') {
        match query_matches(q, width) {
            Some(true) => return Some(true),
            Some(false) => {}
            None => any_unknown = true,
        }
    }
    if any_unknown { None } else { Some(false) }
}

fn query_matches(q: &str, width: Option<f32>) -> Option<bool> {
    let q = q.trim().to_ascii_lowercase();
    let (negate, q) = match q.strip_prefix("not ") {
        Some(rest) => (true, rest.trim().to_owned()),
        None => (false, q),
    };
    let q = q.strip_prefix("only ").map_or(q.clone(), |r| r.trim().to_owned());
    let mut result = true;
    for part in q.split(" and ") {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let ok = if let Some(f) = part.strip_prefix('(').and_then(|p| p.strip_suffix(')')) {
            feature_matches(f.trim(), width)?
        } else {
            match part {
                "screen" | "all" => true,
                "print" | "speech" | "tv" | "handheld" | "projection" | "aural" | "braille" | "embossed" | "tty" => false,
                _ => return None,
            }
        };
        result &= ok;
    }
    Some(result != negate)
}

fn feature_matches(f: &str, width: Option<f32>) -> Option<bool> {
    let px = |v: &str| -> Option<f32> {
        let v = v.trim();
        if let Some(n) = v.strip_suffix("px") {
            n.trim().parse().ok()
        } else if let Some(n) = v.strip_suffix("em").or_else(|| v.strip_suffix("rem")) {
            n.trim().parse::<f32>().ok().map(|e| e * 16.0)
        } else {
            v.parse().ok().filter(|n: &f32| *n == 0.0)
        }
    };
    if let Some((name, value)) = f.split_once(':') {
        let (name, value) = (name.trim(), value.trim());
        return match name {
            "max-width" | "max-device-width" => Some(width? <= px(value)?),
            "min-width" | "min-device-width" => Some(width? >= px(value)?),
            "width" | "device-width" => Some((width? - px(value)?).abs() < 0.5),
            "prefers-color-scheme" => Some(value == "light"),
            "orientation" => Some(value == "portrait"),
            _ => None,
        };
    }
    // Range syntax: (width <= 600px), (600px >= width).
    for (op, flip) in [("<=", false), (">=", false), ("<", false), (">", false)] {
        let _ = flip;
        if let Some((a, b)) = f.split_once(op) {
            let (a, b) = (a.trim(), b.trim());
            let w = width?;
            let (lhs_is_width, other) = if matches!(a, "width" | "device-width") { (true, b) } else if matches!(b, "width" | "device-width") { (false, a) } else { return None };
            let v = px(other)?;
            let (l, r) = if lhs_is_width { (w, v) } else { (v, w) };
            return Some(match op {
                "<=" => l <= r,
                ">=" => l >= r,
                "<" => l < r,
                _ => l > r,
            });
        }
    }
    None
}


/// After the last layout, nothing of the mail's may sit above the message's top (where the reader
/// draws its header) or left of it. A block pulled up by its own negative top margin, or a
/// relatively positioned box moved up or left, is put back (margin 0, offset 0): what it says
/// shows where it can be read (`pull_back`). Words still above or left after the next layout are
/// blanked (`above_the_page`): nothing there is painted, so nothing there is found, copied or
/// spoken. Each returns how many it changed; the caller lays the document out again after either.
pub(crate) fn pull_back(doc: &mut HtmlDocument) -> usize {
    let mut changes: Vec<(NodeId, String)> = Vec::new();
    {
        let base: &BaseDocument = doc;
        let scroll = base.viewport_scroll();
        let rects = crate::Rects::of(base);
        for (id, node) in base.tree().iter() {
            let Some(el) = node.element_data() else { continue };
            if node.primary_styles().is_none() || matches!(el.name.local.as_ref(), "html" | "body" | "head" | "style" | "script" | "title") {
                continue;
            }
            let Some([x, y, ..]) = rects.get(id) else { continue };
            let (x, y) = (x + scroll.x, y + scroll.y);
            if y >= 0.0 && x >= 0.0 {
                continue;
            }
            let num = |p: &str| base.resolved_style_value(id, p).trim_end_matches("px").trim().parse::<f64>().unwrap_or(0.0);
            let mut add = String::new();
            if y < 0.0 && num("margin-top") < 0.0 {
                add.push_str("margin-top:0 !important;");
            }
            if base.resolved_style_value(id, "position") == "relative" {
                if y < 0.0 && num("top") < 0.0 {
                    add.push_str("top:0 !important;");
                }
                if x < 0.0 && num("left") < 0.0 {
                    add.push_str("left:0 !important;");
                }
            }
            if x < 0.0 && num("margin-left") < 0.0 {
                add.push_str("margin-left:0 !important;");
            }
            if !add.is_empty() {
                let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
                let sep = if old.is_empty() { "" } else { ";" };
                changes.push((id, format!("{old}{sep}{add}")));
            }
        }
    }
    let n = changes.len();
    if n > 0 {
        let mut m = doc.mutate();
        for (id, style) in changes {
            m.set_attribute(id, QualName::new(None, ns!(), local_name!("style")), &style);
        }
    }
    n
}

/// See `pull_back`.
pub(crate) fn above_the_page(doc: &mut HtmlDocument) -> usize {
    let mut blank: Vec<NodeId> = Vec::new();
    {
        let base: &BaseDocument = doc;
        for (id, node) in base.tree().iter() {
            let Some(t) = node.text_data() else { continue };
            if t.content.trim().is_empty() {
                continue;
            }
            let Some(parent) = node.parent else { continue };
            // A block's own box (an inline's rectangle is its line fragments', not the page's).
            if matches!(base.resolved_style_value(parent, "display").as_str(), "inline" | "contents" | "none") {
                continue;
            }
            // The rectangle is the viewport's, which may be scrolled: back to the page's.
            let scroll = base.viewport_scroll();
            if base.get_client_bounding_rect(parent).is_some_and(|r| r.width > 0.0 && r.height > 0.0 && (r.y + scroll.y + r.height <= 0.0 || r.x + scroll.x + r.width <= 0.0)) {
                blank.push(id);
            }
        }
    }
    let n = blank.len();
    if n > 0 {
        let mut m = doc.mutate();
        for id in blank {
            m.set_node_text(id, "");
        }
    }
    n
}
