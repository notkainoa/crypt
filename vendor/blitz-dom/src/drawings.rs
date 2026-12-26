//! A drawing (SVG) from outside, written out in plain before `usvg` reads it: only the elements and properties
//! below, with style sheets applied and copies made, up to a limit of all that comes to. A drawing that is
//! larger, or that holds pictures, isn't drawn.
//!
//! What `usvg 0.50` knows and we leave out on purpose:
//! - **Filters** (`<filter>`, `<fe*>`, `filter`, `flood-color`, `flood-opacity`, `lighting-color`,
//!   `color-interpolation-filters`): filters are not drawn.
//! - **Embedded pictures** (`<image>`, `image-rendering`): a drawing that holds a picture isn't drawn so its
//!   description shows instead.
//! - **Text references** (`<tref>`): deprecated element that copies text from elsewhere; left out.
//! - **Unread properties and attributes** (`color-rendering`, `glyph-orientation-horizontal`,
//!   `glyph-orientation-vertical`, `text-overflow`, `pathLength`): `usvg 0.50` does not read them.
//! - **Complex CSS selectors** (attribute selectors, sibling combinators, structural pseudo-classes, more than
//!   6 parts or more than 10 classes in a part) and **tree-copying property values** (`inherit`, `context-fill`,
//!   `context-stroke`, `var(...)`): skipped so styles resolve directly; an unread selector refuses the drawing
//!   so it does not appear in the wrong colours.
//! - **Dashes on text, on paths with smooth quadratic curves (`t`/`T`), with units other than `px`, more than
//!   32 numbers, or too many dashes**: drawn through as a solid line.
//! - **Patterns**: the painter keeps one picture for each shape a pattern fills or strokes, so each shape takes
//!   50,000 from the budget beside the pattern's own weight.

use crate::pictures::unpacked;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use usvg::roxmltree::{Document, Node, NodeId, ParsingOptions};

/// The largest drawing's text, unpacked.
const MAX_TEXT: usize = 2 * 1024 * 1024;
/// The most elements in its text.
const MAX_ELEMENTS: u32 = 100_000;
/// The most that a drawing may come to: one for each element and for sixteen bytes of it, each time it's drawn.
pub const MAX_WEIGHT: u64 = 200_000;
/// The most elements within one another, copies too.
const MAX_DEPTH: usize = 100;
/// The most letters, each a drawing by itself.
const MAX_LETTERS: u64 = 5_000;
const LETTER: u64 = 8;
/// The most looks at an element that the style sheets' longer rules may take.
const MAX_LOOKS: u64 = 5_000_000;
/// What is painted apart and put on afterwards.
const LAYER: u64 = 50;
/// What each shape filled or stroked with a pattern takes: the painter keeps one picture for each.
const PATTERN: u64 = 50_000;
/// The most distinct classes on one element.
const MAX_ELEMENT_CLASSES: usize = 50;
/// The most classes in one part of a selector.
const MAX_PART_CLASSES: usize = 10;

/// A drawing in plain: its text, and what it comes to.
pub struct Plain {
    pub text: String,
    pub weight: u64,
}

/// None: no drawing, or one that isn't drawn.
pub fn plain_drawing(bytes: &[u8]) -> Option<Plain> {
    let text = unpacked(bytes, MAX_TEXT)?;
    let text = std::str::from_utf8(&text).ok()?;
    if !easy_to_read(text) {
        return None;
    }
    let options = ParsingOptions { allow_dtd: true, nodes_limit: MAX_ELEMENTS, ..Default::default() };
    let doc = Document::parse_with_options(text, options).ok()?;
    let root = doc.root_element();
    if name(root) != "svg" {
        return None;
    }
    let mut out = Writer { left: MAX_WEIGHT, ..Writer::default() };
    let mut depths = HashMap::new();
    for node in doc.descendants().filter(Node::is_element) {
        let depth = node.parent_element().and_then(|p| depths.get(&p.id()).copied()).unwrap_or(0) + 1;
        if depth > MAX_DEPTH {
            return None;
        }
        depths.insert(node.id(), depth);
        if let Some(id) = own(node, "id") {
            out.named.entry(id).or_insert(node);
        }
        if name(node) == "style" {
            let sheet: String = node.children().filter_map(|t| t.text()).collect();
            out.read_sheet(&sheet)?;
        }
    }
    let (style, given) = out.properties(root, &Given::default())?;
    let mut body = String::new();
    out.children(root, &given, 1, &mut body)?;
    let mut text = String::from("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
    let mut read = 0;
    for attr_name in ["width", "height", "viewBox", "preserveAspectRatio"] {
        if let Some(value) = own(root, attr_name).filter(|v| v.len() <= 200) {
            read += value.len();
            attribute(&mut text, attr_name, value);
        }
    }
    out.take(read as u64 / 16)?;
    // Root's inheritable properties sit on `<g>` after `<defs>`, so `<defs>` never inherits them uncharged.
    // Only non-inheritable root-only properties stay on `<svg>` where `usvg` reads them.
    let (svg_style, body_style): (Style, Style) = style
        .into_iter()
        .partition(|(prop, _)| matches!(*prop, "background-color" | "transform" | "transform-origin" | "display"));
    write_style(&mut text, &svg_style);
    let _written = write!(text, "><defs>{}</defs><g", out.defs);
    write_style(&mut text, &body_style);
    if let Some(space) = xml_space(root) {
        attribute(&mut text, "xml:space", space);
    }
    let _written = write!(text, ">{body}</g></svg>");
    Some(Plain { text, weight: MAX_WEIGHT - out.left })
}

/// Whether the text can be read in one go: names for longer texts (some programs use them for the addresses in
/// a drawing's head) are few and short, no element has any number of attributes, and namespace declarations stay few.
fn easy_to_read(text: &str) -> bool {
    let mut names = 0;
    let mut rest = text;
    while let Some(at) = rest.find("<!ENTITY") {
        rest = &rest[at + 8..];
        names += 1;
        let head = rest.bytes().take(512).collect::<Vec<u8>>();
        let mark = head.iter().position(|b| matches!(b, b'"' | b'\''));
        let value = mark.and_then(|from| {
            let long = head[from + 1..].iter().position(|b| *b == head[from])?;
            Some(&head[from + 1..from + 1 + long])
        });
        if names > 50 || value.is_none_or(|v| v.iter().any(|b| matches!(b, b'&' | b'%' | b'<'))) {
            return false;
        }
    }
    (names == 0 || text.bytes().filter(|b| *b == b'&').count() <= 2_000)
        && text.split('<').all(|one| one.bytes().filter(|b| *b == b'=').take(1_001).count() <= 1_000)
        && text.matches("xmlns").take(1_001).count() <= 1_000
}

/// An element's name, when it is one of a drawing's own.
fn name<'a>(node: Node<'a, '_>) -> &'a str {
    match node.tag_name().namespace() {
        None | Some("http://www.w3.org/2000/svg") => node.tag_name().name(),
        _ => "",
    }
}

fn own<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes().find(|a| a.namespace().is_none() && a.name() == name).map(|a| a.value())
}

fn xml_space<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.namespace() == Some("http://www.w3.org/XML/1998/namespace") && a.name() == "space")
        .map(|a| a.value())
        .and_then(|v| match v {
            "preserve" => Some("preserve"),
            "default" => Some("default"),
            _ => None,
        })
}

/// The name that an element refers to.
fn link<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    let xlink = || node.attributes().find(|a| a.namespace() == Some("http://www.w3.org/1999/xlink") && a.name() == "href").map(|a| a.value());
    own(node, "href").or_else(xlink)?.trim().strip_prefix('#')
}

fn attribute(out: &mut String, name: &str, value: &str) {
    let _written = write!(out, " {name}=\"");
    escaped(out, value);
    out.push('"');
}

fn escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
}

/// Properties that `usvg` only reads from `style="..."` and CSS, not XML attributes.
fn style_only(name: &str) -> bool {
    matches!(name, "mix-blend-mode" | "isolation" | "font-kerning")
}

/// Whether `usvg` inherits this property down the tree (matches `is_non_inheritable` in `usvg`, plus
/// non-inheritable CSS properties that `usvg` only reads on the element itself).
fn is_inheritable(name: &str) -> bool {
    !matches!(
        name,
        "alignment-baseline"
            | "baseline-shift"
            | "background-color"
            | "clip-path"
            | "display"
            | "isolation"
            | "mask"
            | "mask-type"
            | "mix-blend-mode"
            | "opacity"
            | "overflow"
            | "stop-color"
            | "stop-opacity"
            | "text-decoration"
            | "transform"
            | "transform-origin"
    )
}

/// Writes an element's properties: ordinary ones as XML attributes, `style_only` ones inside `style="..."`.
fn write_style(out: &mut String, style: &Style) {
    let mut inline = String::new();
    for (name, value) in style {
        if style_only(name) {
            if !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-') {
                if !inline.is_empty() {
                    inline.push(';');
                }
                let _written = write!(inline, "{name}:{value}");
            }
        } else {
            attribute(out, name, value);
        }
    }
    if !inline.is_empty() {
        attribute(out, "style", &inline);
    }
}

/// Ends any dash list on the opening tag just written, so the line is drawn through.
fn draw_through(out: &mut String) {
    let at = out.rfind('<').unwrap_or(0);
    if let Some(rel) = out[at..].find(" stroke-dasharray=\"") {
        let from = at + rel;
        let end = out[from + 19..].find('"').map_or(out.len(), |end| from + 19 + end + 1);
        out.replace_range(from..end, "");
    }
    out.push_str(" stroke-dasharray=\"none\"");
}

/// What may be said as a property, by an attribute or a style.
const PROPERTIES: &[&str] = &[
    "fill", "stroke", "stroke-width", "stroke-linecap", "stroke-linejoin", "stroke-miterlimit", "stroke-dasharray",
    "stroke-dashoffset", "fill-opacity", "stroke-opacity", "opacity", "fill-rule", "clip-rule", "clip-path", "mask",
    "mask-type", "mix-blend-mode", "isolation", "color", "color-interpolation", "stop-color", "stop-opacity",
    "display", "visibility", "font-family", "font-size", "font-size-adjust", "font-weight", "font-style",
    "font-stretch", "font-variant", "font-kerning", "font-variation-settings", "font-optical-sizing", "kerning",
    "text-anchor", "text-decoration", "text-rendering", "letter-spacing", "word-spacing", "dominant-baseline",
    "alignment-baseline", "baseline-shift", "writing-mode", "direction", "unicode-bidi", "white-space",
    "marker-start", "marker-mid", "marker-end", "paint-order", "shape-rendering", "vector-effect", "overflow",
    "transform", "transform-origin", "background-color",
];

/// The attributes of each element that is written, beside its properties. None: it isn't.
fn attributes_of(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "g" => &[],
        "path" => &["d"],
        "rect" => &["x", "y", "width", "height", "rx", "ry"],
        "circle" => &["cx", "cy", "r"],
        "ellipse" => &["cx", "cy", "rx", "ry"],
        "line" => &["x1", "y1", "x2", "y2"],
        "polyline" | "polygon" => &["points"],
        "text" | "tspan" => &["x", "y", "dx", "dy", "rotate", "textLength", "lengthAdjust"],
        "textPath" => &["startOffset", "path", "rotate", "textLength", "lengthAdjust"],
        "svg" => &["x", "y", "width", "height", "viewBox", "preserveAspectRatio"],
        "stop" => &["offset"],
        "linearGradient" => &["x1", "y1", "x2", "y2", "gradientUnits", "gradientTransform", "spreadMethod"],
        "radialGradient" => &["cx", "cy", "r", "fx", "fy", "fr", "gradientUnits", "gradientTransform", "spreadMethod"],
        "clipPath" => &["clipPathUnits"],
        "mask" => &["x", "y", "width", "height", "maskUnits", "maskContentUnits"],
        "pattern" => &["x", "y", "width", "height", "patternUnits", "patternContentUnits", "patternTransform", "viewBox", "preserveAspectRatio"],
        "marker" => &["viewBox", "preserveAspectRatio", "refX", "refY", "markerWidth", "markerHeight", "markerUnits", "orient"],
        _ => return None,
    })
}

fn is_shape(name: &str) -> bool {
    matches!(name, "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon")
}

/// What an element has from those around it that costs something at each shape.
#[derive(Clone, Default)]
struct Given {
    /// What a shape's fill and line come to when a pattern or a gradient makes them.
    fill: u64,
    stroke: u64,
    /// What the markers of a line's corners come to: at its start, between, at its end.
    markers: [u64; 3],
    /// How long a line's dashes are before they begin again.
    dash: Option<f64>,
}

type Style = Vec<(&'static str, String)>;
type RuleStyle = Vec<(&'static str, String, bool)>;

/// One part of a rule's `svg g > rect.a.b`, the last one first.
#[derive(Default)]
struct Part {
    /// The part after it is for what stands directly inside this one.
    parent: bool,
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
}

/// The parts of a rule's head; None for one that isn't read here.
fn parts(whom: &str) -> Option<Vec<Part>> {
    let mut all: Vec<Part> = Vec::new();
    let spaced = whom.replace('>', " > ");
    for word in spaced.split_whitespace() {
        if word == ">" {
            all.last_mut()?.parent = true;
            continue;
        }
        let mut part = Part::default();
        let mut class_count = 0;
        let mut rest = word;
        while !rest.is_empty() {
            let kind = rest.chars().next().filter(|c| matches!(c, '.' | '#'));
            let from = usize::from(kind.is_some());
            let end = rest[from..].find(['.', '#']).map_or(rest.len(), |end| from + end);
            let one = &rest[from..end];
            if one.is_empty() || one.contains([':', '[', ']', '+', '~', '\\', '(', ')', '"', '\'']) || one.contains('*') && one != "*" {
                return None;
            }
            match kind {
                Some('.') => {
                    class_count += 1;
                    if class_count > MAX_PART_CLASSES {
                        return None;
                    }
                    if !part.classes.iter().any(|c| c == one) {
                        part.classes.push(one.to_owned());
                    }
                }
                Some(_) => part.id = Some(one.to_owned()),
                None if one == "*" => {}
                None => part.tag = Some(one.to_owned()),
            }
            rest = &rest[end..];
        }
        all.push(part);
    }
    if all.is_empty() || all.len() > 6 {
        return None;
    }
    all.reverse();
    Some(all)
}

#[derive(Default)]
struct Writer<'a, 'i> {
    named: HashMap<&'a str, Node<'a, 'i>>,
    /// The style sheets' rules: those for one name, class or id by `name`, `.name` or `#name`, and the others.
    rules: Vec<RuleStyle>,
    by_tag: HashMap<String, Vec<usize>>,
    by_class: HashMap<String, Vec<usize>>,
    by_id: HashMap<String, Vec<usize>>,
    longer: Vec<(Vec<Part>, usize)>,
    /// Deduplicated classes of visited elements (at most `MAX_ELEMENT_CLASSES` each).
    classes: HashMap<NodeId, Vec<&'a str>>,
    looks: u64,
    /// What others refer to, written once each, with what it comes to; None while that is being written.
    defs: String,
    written: HashMap<&'a str, (usize, Option<u64>)>,
    writing: usize,
    copied: HashSet<&'a str>,
    left: u64,
    letters: u64,
}

/// Takes a `font:` shorthand apart into its individual properties, resetting omitted ones as `usvg` does.
fn expand_font(value: &str) -> Option<[(&'static str, &str); 8]> {
    let s = svgtypes::FontShorthand::from_str(value).ok()?;
    Some([
        ("font-style", s.font_style.unwrap_or("normal")),
        ("font-variant", s.font_variant.unwrap_or("normal")),
        ("font-weight", s.font_weight.unwrap_or("normal")),
        ("font-stretch", s.font_stretch.unwrap_or("normal")),
        ("font-size-adjust", "none"),
        ("font-kerning", "auto"),
        ("font-size", s.font_size),
        ("font-family", s.font_family),
    ])
}

/// Visits each `name: value` of a style that belongs to `PROPERTIES`, expanding `marker` and `font` shorthands
/// and noting `!important`.
fn try_declarations<'a>(
    body: &'a str,
    mut f: impl FnMut(&'static str, &'a str, bool) -> Option<()>,
) -> Option<()> {
    for one in body.split(';') {
        let Some((name, value)) = one.split_once(':') else { continue };
        let name = name.trim();
        let value = value.trim();
        let (value, important) = match value.rsplit_once('!') {
            Some((v, tail)) if tail.trim().eq_ignore_ascii_case("important") => (v.trim_end(), true),
            _ => (value, false),
        };
        if name == "marker" {
            for each in ["marker-start", "marker-mid", "marker-end"] {
                f(each, value, important)?;
            }
        } else if name == "font" {
            if let Some(parts) = expand_font(value) {
                for (prop, val) in parts {
                    f(prop, val, important)?;
                }
            }
        } else if let Some(prop) = PROPERTIES.iter().find(|known| **known == name && **known != "kerning") {
            f(*prop, value, important)?;
        }
    }
    Some(())
}

/// The name in `url(#name)`.
fn address(value: &str) -> Option<&str> {
    svgtypes::FuncIRI::from_str(value).ok().map(|iri| iri.0)
}

/// Plain colour fallback after a `url(#...)` paint.
fn fallback_text(fallback: svgtypes::PaintFallback) -> String {
    match fallback {
        svgtypes::PaintFallback::None => String::from("none"),
        svgtypes::PaintFallback::CurrentColor => String::from("currentColor"),
        svgtypes::PaintFallback::Color(c) if c.alpha == 255 => format!("#{:02x}{:02x}{:02x}", c.red, c.green, c.blue),
        svgtypes::PaintFallback::Color(c) => format!("#{:02x}{:02x}{:02x}{:02x}", c.red, c.green, c.blue, c.alpha),
    }
}

/// A plain finite number, optionally followed by `px`.
fn plain_px(token: &str) -> Option<f64> {
    let s = token.trim();
    let s = s.strip_suffix("px").unwrap_or(s);
    let n = s.parse::<f64>().ok()?;
    (n.is_finite() && (n as f32).is_finite()).then_some(n)
}

/// A finite length in plain numbers or absolute units, converted to `px` at 96 DPI.
fn abs_px(value: &str) -> Option<f64> {
    let s = value.trim();
    let (num, factor) = if let Some(n) = s.strip_suffix("px") {
        (n, 1.0)
    } else if let Some(n) = s.strip_suffix("in") {
        (n, 96.0)
    } else if let Some(n) = s.strip_suffix("cm") {
        (n, 96.0 / 2.54)
    } else if let Some(n) = s.strip_suffix("mm") {
        (n, 96.0 / 25.4)
    } else if let Some(n) = s.strip_suffix("pt") {
        (n, 96.0 / 72.0)
    } else if let Some(n) = s.strip_suffix("pc") {
        (n, 96.0 / 6.0)
    } else {
        (s, 1.0)
    };
    let n = num.parse::<f64>().ok()?;
    let px = n * factor;
    (px.is_finite() && (px as f32).is_finite()).then_some(px)
}

/// Reads a `stroke-dasharray` strictly (at most 32 non-negative finite plain/`px` numbers) and writes it back
/// cleanly; anything else returns None (drawn as `none`).
fn parse_dasharray(value: &str) -> Option<(String, f64)> {
    let mut nums = Vec::new();
    let mut sum = 0.0_f64;
    let mut rest = value.trim();
    if rest.is_empty() || rest == "none" {
        return None;
    }
    while !rest.is_empty() {
        let end = rest.find(|c: char| c.is_ascii_whitespace() || c == ',').unwrap_or(rest.len());
        let n = plain_px(&rest[..end])?;
        if n < 0.0 || n.is_sign_negative() || nums.len() >= 32 {
            return None;
        }
        let f = n as f32;
        nums.push(f);
        sum += f64::from(f);
        rest = rest[end..].trim_start_matches(|c: char| c.is_ascii_whitespace());
        if let Some(after_comma) = rest.strip_prefix(',') {
            rest = after_comma.trim_start_matches(|c: char| c.is_ascii_whitespace());
            if rest.is_empty() {
                return None;
            }
        }
    }
    if nums.is_empty() || !(sum as f32).is_finite() || (sum as f32) <= 0.0 {
        return None;
    }
    let mut out = String::new();
    for (i, n) in nums.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let _written = write!(out, "{n}");
    }
    Some((out, sum))
}

/// Reads a `stroke-dashoffset` as one plain/`px` finite number, formatted cleanly.
fn parse_dashoffset(value: &str) -> Option<String> {
    let n = plain_px(value)?;
    Some(format!("{}", n as f32))
}

/// All numbers in a value, without their signs, added up.
fn sum_of(value: &str) -> f64 {
    let mut sum = 0.0;
    let mut rest = value.as_bytes();
    while let Some(at) = rest.iter().position(|b| b.is_ascii_digit() || *b == b'.') {
        rest = &rest[at..];
        let mut point = false;
        let mut end = 0;
        while let Some(b) = rest.get(end) {
            match b {
                b'0'..=b'9' => end += 1,
                b'.' if !point => {
                    point = true;
                    end += 1;
                }
                b'e' | b'E' if rest.get(end + 1).is_some_and(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-')) => end += 2,
                _ => break,
            }
        }
        let end = end.max(1);
        // (What isn't read as a number counts as a very large one.)
        sum += std::str::from_utf8(&rest[..end]).ok().filter(|s| *s != ".").map_or(0.0, |s| s.parse::<f64>().unwrap_or(1e9));
        rest = &rest[end..];
    }
    sum
}

impl<'a, 'i> Writer<'a, 'i> {
    fn take(&mut self, weight: u64) -> Option<()> {
        self.left = self.left.checked_sub(weight)?;
        Some(())
    }

    /// Deduplicates an element's classes (at most `MAX_ELEMENT_CLASSES`), refusing the drawing past the cap.
    fn classes_of(&mut self, node: Node<'a, 'i>) -> Option<usize> {
        if let Some(list) = self.classes.get(&node.id()) {
            return Some(list.len());
        }
        let Some(raw) = own(node, "class") else { return Some(0) };
        self.take(raw.len() as u64 / 16)?;
        let mut list: Vec<&'a str> = Vec::new();
        for class in raw.split_whitespace() {
            if !list.contains(&class) {
                if list.len() >= MAX_ELEMENT_CLASSES {
                    return None;
                }
                list.push(class);
            }
        }
        let len = list.len();
        self.classes.insert(node.id(), list);
        Some(len)
    }

    /// The rules of a style sheet. None past the limit, or for one that isn't read here: what it is for would
    /// show in the wrong colours.
    fn read_sheet(&mut self, sheet: &str) -> Option<()> {
        let mut plain = String::with_capacity(sheet.len());
        let mut rest = sheet;
        while let Some((before, after)) = rest.split_once("/*") {
            plain.push_str(before);
            plain.push(' ');
            rest = after.split_once("*/").map_or("", |(_, after)| after);
        }
        plain.push_str(rest);
        let mut rest = plain.as_str();
        while let Some((whom, after)) = rest.split_once('{') {
            // (`@media` and the like: everything up to its end.)
            if whom.rfind('@').is_some_and(|at| !whom[at..].contains(';')) {
                let mut open = 1_usize;
                let end = after.char_indices().find(|(_, c)| {
                    match c {
                        '{' => open += 1,
                        '}' => open -= 1,
                        _ => {}
                    }
                    open == 0
                });
                rest = end.map_or("", |(at, _)| &after[at + 1..]);
                continue;
            }
            let (body, after) = after.split_once('}').unwrap_or((after, ""));
            rest = after;
            let mut style: RuleStyle = Vec::new();
            let mut long = 0_usize;
            try_declarations(body, |name, value, important| {
                if value.len() > 1_000 {
                    return Some(());
                }
                let add = name.len() + value.len();
                let cost = ((long + add) / 16 - long / 16) as u64;
                self.take(cost)?;
                long += add;
                style.push((name, value.to_owned(), important));
                Some(())
            })?;
            if style.is_empty() {
                continue;
            }
            let rule = self.rules.len();
            self.rules.push(style);
            for one in whom.rsplit(';').next().unwrap_or(whom).split(',').map(str::trim) {
                self.take(1 + (one.len() + long) as u64 / 16)?;
                // (What a pointer does.)
                if [":hover", ":focus", ":active"].iter().any(|state| one.contains(state)) {
                    continue;
                }
                let parts = parts(one)?;
                let word = one.trim_start_matches(['.', '#']);
                if one != "*" && parts.len() == 1 && one.len() - word.len() <= 1 && !word.contains(['.', '#']) {
                    let map = match one.as_bytes().first() {
                        Some(b'.') => &mut self.by_class,
                        Some(b'#') => &mut self.by_id,
                        _ => &mut self.by_tag,
                    };
                    map.entry(word.to_owned()).or_default().push(rule);
                } else {
                    self.longer.push((parts, rule));
                }
            }
        }
        Some(())
    }

    /// Whether a rule's parts are for this element. None past the limit of looks.
    fn is_for(&mut self, parts: &[Part], node: Node<'a, 'i>) -> Option<bool> {
        self.looks += 1;
        if self.looks > MAX_LOOKS {
            return None;
        }
        let Some((last, before)) = parts.split_first() else { return Some(true) };
        if last.tag.as_deref().is_some_and(|tag| tag != name(node))
            || last.id.as_deref().is_some_and(|id| own(node, "id") != Some(id))
        {
            return Some(false);
        }
        if !last.classes.is_empty() {
            if self.classes_of(node)? == 0 {
                return Some(false);
            }
            for want in &last.classes {
                let mut matched = false;
                for have in &self.classes[&node.id()] {
                    self.looks += 1;
                    if self.looks > MAX_LOOKS {
                        return None;
                    }
                    if *have == want {
                        matched = true;
                        break;
                    }
                }
                if !matched {
                    return Some(false);
                }
            }
        }
        let Some(next) = before.first() else { return Some(true) };
        let mut around = node.parent_element();
        while let Some(outer) = around {
            if self.is_for(before, outer)? {
                return Some(true);
            }
            around = if next.parent { None } else { outer.parent_element() };
        }
        Some(false)
    }

    /// The rules for an element, in the order they count: names, then classes, then ids, then as written.
    fn rules_for(&mut self, node: Node<'a, 'i>) -> Option<Vec<usize>> {
        let class_len = self.classes_of(node)?;
        let mut found: Vec<(usize, usize, usize, usize)> = Vec::new();
        let mut add_slice = |left: &mut u64, rules: &[usize], id, class, tag| -> Option<()> {
            let cost = ((found.len() + rules.len()) / 16 - found.len() / 16) as u64;
            *left = left.checked_sub(cost)?;
            found.extend(rules.iter().map(|rule| (id, class, tag, *rule)));
            Some(())
        };
        if let Some(rules) = self.by_tag.get(name(node)) {
            add_slice(&mut self.left, rules, 0, 0, 1)?;
        }
        if class_len > 0 && !self.by_class.is_empty() {
            for class in &self.classes[&node.id()] {
                if let Some(rules) = self.by_class.get(*class) {
                    add_slice(&mut self.left, rules, 0, 1, 0)?;
                }
            }
        }
        if let Some(id) = own(node, "id")
            && let Some(rules) = self.by_id.get(id)
        {
            add_slice(&mut self.left, rules, 1, 0, 0)?;
        }
        if !self.longer.is_empty() {
            let longer = std::mem::take(&mut self.longer);
            let mut result = Some(());
            for (parts, rule) in &longer {
                match self.is_for(parts, node) {
                    Some(true) => {
                        let count = |of: fn(&Part) -> usize| parts.iter().map(of).sum::<usize>();
                        let cost = ((found.len() + 1) / 16 - found.len() / 16) as u64;
                        if self.take(cost).is_none() {
                            result = None;
                            break;
                        }
                        found.push((
                            count(|p| usize::from(p.id.is_some())),
                            count(|p| p.classes.len()),
                            count(|p| usize::from(p.tag.is_some())),
                            *rule,
                        ));
                    }
                    Some(false) => {}
                    None => {
                        result = None;
                        break;
                    }
                }
            }
            self.longer = longer;
            result?;
        }
        found.sort_unstable();
        found.dedup();
        Some(found.into_iter().map(|(.., rule)| rule).collect())
    }

    /// An element's own resolved property values (from attributes, matching rules, and inline `style`), before
    /// resolving `url(...)` references and dash lists.
    fn raw_properties(&mut self, node: Node<'a, 'i>) -> Option<Style> {
        let mut read = own(node, "class").map_or(0, str::len)
            + own(node, "id").map_or(0, str::len)
            + node.attributes().len() * 4;
        self.take(read as u64 / 16)?;
        let rules = self.rules_for(node)?;
        let mut style: RuleStyle = Vec::new();
        let charge = |left: &mut u64, read: &mut usize, add: usize| -> Option<()> {
            let cost = ((*read + add) / 16 - *read / 16) as u64;
            *left = left.checked_sub(cost)?;
            *read += add;
            Some(())
        };
        let mut set = |name: &'static str, value: &str, important: bool| {
            let value = value.trim();
            if value.is_empty() || value == "inherit" || value.contains("context-") || value.contains("var(") {
                return;
            }
            if let Some((_, old, old_imp)) = style.iter_mut().find(|(known, _, _)| *known == name) {
                if *old_imp && !important {
                    return;
                }
                value.clone_into(old);
                *old_imp = important;
            } else {
                style.push((name, value.to_owned(), important));
            }
        };
        for a in node.attributes().filter(|a| a.namespace().is_none()) {
            if a.name() == "font" {
                charge(&mut self.left, &mut read, a.value().len())?;
                if let Some(parts) = expand_font(a.value()) {
                    for (prop, val) in parts {
                        set(prop, val, false);
                    }
                }
            } else if let Some(prop) = PROPERTIES.iter().find(|p| **p == a.name() && !style_only(p)) {
                charge(&mut self.left, &mut read, a.value().len())?;
                set(*prop, a.value(), false);
            }
        }
        for rule in rules {
            for (prop, value, important) in &self.rules[rule] {
                charge(&mut self.left, &mut read, 16 + value.len())?;
                set(*prop, value, *important);
            }
        }
        if let Some(inline) = own(node, "style") {
            charge(&mut self.left, &mut read, inline.len())?;
            try_declarations(inline, |prop, value, important| {
                set(prop, value, important);
                Some(())
            })?;
        }
        Some(style.into_iter().map(|(n, v, _)| (n, v)).collect())
    }

    /// Resolves `url(...)`, dash lists, offsets, and layer costs on a resolved property set.
    fn finish_properties(&mut self, style: Style, given: &Given) -> Option<(Style, Given)> {
        let mut given = given.clone();
        let mut out = Vec::with_capacity(style.len());
        for (prop, mut value) in style {
            if prop == "stroke-dasharray" {
                match parse_dasharray(&value) {
                    Some((clean, sum)) => {
                        given.dash = Some(sum);
                        value = clean;
                    }
                    None => {
                        given.dash = None;
                        value = String::from("none");
                    }
                }
                out.push((prop, value));
                continue;
            }
            if prop == "stroke-dashoffset" {
                if let Some(clean) = parse_dashoffset(&value) {
                    out.push((prop, clean));
                }
                continue;
            }
            let refers = value.contains("url(");
            if refers {
                let (target, fallback) = if matches!(prop, "fill" | "stroke") {
                    match svgtypes::Paint::from_str(&value) {
                        Ok(svgtypes::Paint::FuncIRI(to, fb)) => (Some(to), fb.map(fallback_text)),
                        _ => (None, None),
                    }
                } else {
                    (address(&value), None)
                };
                let to = match target {
                    Some(to) => self.def(to, prop)?,
                    None => None,
                };
                let is_pattern = target.is_some_and(|to| self.named.get(to).is_some_and(|n| name(*n) == "pattern"));
                let missing = target.is_some_and(|to| !self.named.contains_key(to));
                let (resolved, weight) = match to {
                    Some((n, weight)) => {
                        let s = match fallback {
                            Some(fb) => format!("url(#d{n}) {fb}"),
                            None => format!("url(#d{n})"),
                        };
                        let weight = if is_pattern { weight.saturating_add(PATTERN) } else { weight };
                        (s, weight)
                    }
                    None => {
                        let s = if missing { fallback.unwrap_or_else(|| String::from("none")) } else { String::from("none") };
                        (s, 0)
                    }
                };
                match prop {
                    "fill" => given.fill = weight,
                    "stroke" => given.stroke = weight,
                    "marker-start" => given.markers[0] = weight,
                    "marker-mid" => given.markers[1] = weight,
                    "marker-end" => given.markers[2] = weight,
                    "clip-path" | "mask" => self.take(weight.saturating_add(LAYER))?,
                    _ => {}
                }
                value = resolved;
            } else {
                match prop {
                    "fill" => given.fill = 0,
                    "stroke" => given.stroke = 0,
                    "marker-start" => given.markers[0] = 0,
                    "marker-mid" => given.markers[1] = 0,
                    "marker-end" => given.markers[2] = 0,
                    "opacity" | "mix-blend-mode" | "isolation" => self.take(LAYER)?,
                    _ => {}
                }
            }
            out.push((prop, value));
        }
        Some((out, given))
    }

    /// An element's own properties, from its attributes, the style sheets and its style, and what its shapes are
    /// given.
    fn properties(&mut self, node: Node<'a, 'i>, given: &Given) -> Option<(Style, Given)> {
        let style = self.raw_properties(node)?;
        self.finish_properties(style, given)
    }

    /// Writes what `id` names among the definitions, unless it's there already: its number, and what it comes to.
    /// None inside when there's nothing by that name for this property, or when it refers to itself.
    fn def(&mut self, id: &str, by: &str) -> Option<Option<(usize, u64)>> {
        let Some((id, node)) = self.named.get_key_value(id).map(|(id, node)| (*id, *node)) else { return Some(None) };
        let kind = name(node);
        let fits = match by {
            "fill" | "stroke" => matches!(kind, "linearGradient" | "radialGradient" | "pattern"),
            "gradient" => matches!(kind, "linearGradient" | "radialGradient"),
            "pattern" => kind == "pattern",
            "clip-path" => kind == "clipPath",
            "mask" => kind == "mask",
            "textPath" => is_shape(kind),
            _ => kind == "marker" && by.starts_with("marker-"),
        };
        if !fits {
            return Some(None);
        }
        if let Some((number, weight)) = self.written.get(id) {
            return Some(weight.map(|weight| (*number, weight)));
        }
        let number = self.written.len();
        if self.writing >= 16 {
            return None;
        }
        self.written.insert(id, (number, None));
        self.writing += 1;
        let before = self.left;
        self.take(1)?;
        let mut text = format!("<{kind} id=\"d{number}\"");
        let given = self.open_def(node, kind, &mut text)?;
        let link_by = match kind {
            "linearGradient" | "radialGradient" => Some("gradient"),
            "pattern" => Some("pattern"),
            _ => None,
        };
        let other = match (link(node), link_by) {
            (Some(to), Some(by)) => self.def(to, by)?,
            _ => None,
        };
        if let Some((other, weight)) = other {
            self.take(weight)?;
            let _written = write!(text, " href=\"#d{other}\"");
        }
        text.push('>');
        if kind.ends_with("Gradient") {
            for stop in node.children().filter(|n| name(*n) == "stop") {
                self.take(1)?;
                text.push_str("<stop");
                self.open(stop, "stop", &given, None, &mut text)?;
                text.push_str("/>");
            }
        } else if kind == "clipPath" {
            for child in node.children().filter(Node::is_element) {
                if name(child) == "use" { self.copy_in_clip(child, &given, &mut text)? } else { self.element(child, &given, 1, &mut text)? }
            }
        } else if !is_shape(kind) {
            self.children(node, &given, 1, &mut text)?;
        }
        let _written = write!(text, "</{kind}>");
        self.defs.push_str(&text);
        let weight = before - self.left;
        self.written.insert(id, (number, Some(weight)));
        self.writing -= 1;
        Some(Some((number, weight)))
    }

    /// A copy inside a clip: written as the shape itself, moved to its place, as a clip takes no groups.
    fn copy_in_clip(&mut self, node: Node<'a, 'i>, given: &Given, out: &mut String) -> Option<()> {
        self.take(1)?;
        let Some(shape) = link(node).and_then(|id| self.named.get(id)).copied().filter(|to| is_shape(name(*to))) else { return Some(()) };
        let (mut style, _) = self.properties(node, given)?;
        let place = |side: &str| own(node, side).and_then(abs_px).unwrap_or(0.0);
        let mut moved = style.iter().find(|(prop, _)| *prop == "transform").map(|(_, value)| value.clone()).unwrap_or_default();
        let _written = write!(moved, " translate({} {})", place("x"), place("y"));
        for (prop, value) in self.raw_properties(shape)? {
            if prop == "transform" {
                moved.push(' ');
                moved.push_str(&value);
            } else if !value.contains("url(") {
                style.retain(|(known, _)| *known != prop);
                style.push((prop, value));
            }
        }
        // (Only its outline counts.)
        style.retain(|(prop, _)| matches!(*prop, "clip-rule" | "clip-path" | "display" | "visibility"));
        style.push(("transform", moved));
        let kind = name(shape);
        let _written = write!(out, "<{kind}");
        write_style(out, &style);
        let mut read = 0;
        for attr_name in attributes_of(kind)? {
            if let Some(value) = own(shape, attr_name) {
                read += value.len();
                attribute(out, attr_name, value);
            }
        }
        out.push_str("/>");
        self.take(read as u64 / 16)
    }

    /// Writes a definition's attributes, inheriting inheritable properties from its ancestors in the document.
    fn open_def(&mut self, node: Node<'a, 'i>, kind: &str, out: &mut String) -> Option<Given> {
        let mut style = self.raw_properties(node)?;
        let mut space = xml_space(node);
        let mut parent = node.parent_element();
        while let Some(ancestor) = parent {
            self.take(1)?;
            let inherited = self.raw_properties(ancestor)?;
            for (prop, value) in inherited {
                if is_inheritable(prop) && !style.iter().any(|(known, _)| *known == prop) {
                    style.push((prop, value));
                }
            }
            if space.is_none() {
                space = xml_space(ancestor);
            }
            parent = ancestor.parent_element();
        }
        let (style, given) = self.finish_properties(style, &Given::default())?;
        write_style(out, &style);
        if let Some(space) = space {
            attribute(out, "xml:space", space);
        }
        let mut read = 0;
        for attr_name in attributes_of(kind)? {
            if let Some(value) = own(node, attr_name) {
                read += value.len();
                attribute(out, attr_name, value);
            }
        }
        self.take(read as u64 / 16)?;
        Some(given)
    }

    /// Writes an element's attributes. `moved`: what is added to its transform.
    fn open(&mut self, node: Node<'a, 'i>, kind: &str, given: &Given, moved: Option<String>, out: &mut String) -> Option<Given> {
        let (mut style, given) = self.properties(node, given)?;
        if let Some(moved) = moved {
            match style.iter_mut().find(|(name, _)| *name == "transform") {
                Some((_, value)) => value.push_str(&moved),
                None => style.push(("transform", moved)),
            }
        }
        write_style(out, &style);
        if let Some(space) = xml_space(node) {
            attribute(out, "xml:space", space);
        }
        let mut read = 0;
        for attr_name in attributes_of(kind)? {
            if let Some(value) = own(node, attr_name) {
                read += value.len();
                attribute(out, attr_name, value);
            }
        }
        self.take(read as u64 / 16)?;
        Some(given)
    }

    fn children(&mut self, node: Node<'a, 'i>, given: &Given, depth: usize, out: &mut String) -> Option<()> {
        for child in node.children().filter(Node::is_element) {
            self.element(child, given, depth, out)?;
        }
        Some(())
    }

    /// Writes one element with all inside it. None past a limit, or when there's a picture to be drawn.
    fn element(&mut self, node: Node<'a, 'i>, given: &Given, depth: usize, out: &mut String) -> Option<()> {
        self.take(1)?;
        if depth > MAX_DEPTH {
            return None;
        }
        let kind = name(node);
        match kind {
            "image" => return None,
            "g" | "a" | "svg" => {
                let kind = if kind == "a" { "g" } else { kind };
                let _written = write!(out, "<{kind}");
                let given = self.open(node, kind, given, None, out)?;
                out.push('>');
                self.children(node, &given, depth + 1, out)?;
                let _written = write!(out, "</{kind}>");
            }
            "switch" => {
                if let Some(first) = node
                    .children()
                    .find(|n| n.is_element() && name(*n) != "foreignObject" && own(*n, "requiredExtensions").is_none())
                {
                    out.push_str("<g");
                    let given = self.open(node, "g", given, None, out)?;
                    out.push('>');
                    self.element(first, &given, depth + 1, out)?;
                    out.push_str("</g>");
                }
            }
            "use" => {
                let Some((id, to)) = link(node).and_then(|id| self.named.get_key_value(id)).map(|(id, to)| (*id, *to)) else { return Some(()) };
                if !self.copied.insert(id) {
                    return Some(());
                }
                let ux = own(node, "x").filter(|v| v.len() <= 50);
                let uy = own(node, "y").filter(|v| v.len() <= 50);
                let abs_x = ux.map(abs_px);
                let abs_y = uy.map(abs_px);
                let relative = abs_x.is_some_and(|v| v.is_none()) || abs_y.is_some_and(|v| v.is_none());
                let moved = if relative {
                    None
                } else {
                    let x = abs_x.flatten().unwrap_or(0.0);
                    let y = abs_y.flatten().unwrap_or(0.0);
                    (x != 0.0 || y != 0.0).then(|| format!(" translate({x} {y})"))
                };
                out.push_str("<g");
                let given = self.open(node, "g", given, moved, out)?;
                out.push('>');
                if relative {
                    self.take(1)?;
                    out.push_str("<svg overflow=\"visible\"");
                    if let Some(v) = ux {
                        attribute(out, "x", v);
                    }
                    if let Some(v) = uy {
                        attribute(out, "y", v);
                    }
                    out.push('>');
                }
                if matches!(name(to), "symbol" | "svg") {
                    self.take(1)?;
                    out.push_str("<svg");
                    let mut read = 0;
                    if name(to) == "svg" {
                        for pos in ["x", "y"] {
                            if let Some(value) = own(to, pos).filter(|v| v.len() <= 50) {
                                read += value.len();
                                attribute(out, pos, value);
                            }
                        }
                    }
                    for side in ["width", "height"] {
                        let val = own(node, side).or_else(|| own(to, side)).filter(|v| v.len() <= 50).unwrap_or("100%");
                        read += val.len();
                        attribute(out, side, val);
                    }
                    for more in ["viewBox", "preserveAspectRatio"] {
                        if let Some(value) = own(to, more).filter(|v| v.len() <= 200) {
                            read += value.len();
                            attribute(out, more, value);
                        }
                    }
                    self.take(read as u64 / 16)?;
                    let (style, given) = self.properties(to, &given)?;
                    write_style(out, &style);
                    if let Some(space) = xml_space(to) {
                        attribute(out, "xml:space", space);
                    }
                    out.push('>');
                    self.children(to, &given, depth + 1, out)?;
                    out.push_str("</svg>");
                } else {
                    self.element(to, &given, depth + 1, out)?;
                }
                if relative {
                    out.push_str("</svg>");
                }
                out.push_str("</g>");
                self.copied.remove(id);
            }
            "text" => {
                let before_letters = self.letters;
                let mut pieces = 0_u64;
                self.words(node, "text", None, given, depth, &mut false, &mut pieces, out)?;
                let letters = self.letters - before_letters;
                self.take(pieces.saturating_mul(letters) / 20)?;
            }
            _ if is_shape(kind) => {
                let _written = write!(out, "<{kind}");
                let given = self.open(node, kind, given, None, out)?;
                let sizes = || attributes_of(kind).unwrap_or_default().iter().filter_map(move |name| own(node, name));
                let corners = sizes().map(|v| v.len() as u64 / 2).max().unwrap_or(0).max(8);
                let markers = given.markers[1].saturating_mul(corners).saturating_add(given.markers[0]).saturating_add(given.markers[2]);
                self.take(given.fill.saturating_add(given.stroke).saturating_add(markers))?;
                if let Some(dash) = given.dash {
                    // How many dashes there may be, at most, by the largest line these numbers can make.
                    let (known, extent) = if matches!(kind, "path" | "polyline" | "polygon") {
                        let smooth_quad = kind == "path" && own(node, "d").is_some_and(|d| d.contains(['t', 'T']));
                        (!smooth_quad, sizes().map(sum_of).sum::<f64>())
                    } else {
                        let mut ok = true;
                        let mut sum = 0.0;
                        for v in sizes() {
                            match abs_px(v) {
                                Some(px) => sum += px.abs(),
                                None => ok = false,
                            }
                        }
                        (ok, sum)
                    };
                    let dashes = 7.0 * extent / dash;
                    if known && dashes < 20_000.0 {
                        self.take(dashes as u64 / 4)?;
                    } else {
                        draw_through(out);
                    }
                }
                out.push_str("/>");
            }
            // Definitions are written where they're used; anything else isn't drawn.
            _ => {}
        }
        Some(())
    }

    /// Letters, and the elements inside them. `along`: the line they stand on.
    #[allow(clippy::too_many_arguments)]
    fn words(
        &mut self,
        node: Node<'a, 'i>,
        kind: &str,
        along: Option<usize>,
        given: &Given,
        depth: usize,
        was_letter: &mut bool,
        pieces: &mut u64,
        out: &mut String,
    ) -> Option<()> {
        self.take(1)?;
        if depth > MAX_DEPTH {
            return None;
        }
        let _written = write!(out, "<{kind}");
        if let Some(line) = along {
            let _written = write!(out, " href=\"#d{line}\"");
        }
        let mut given = self.open(node, kind, given, None, out)?;
        if given.dash.is_some() {
            draw_through(out);
            given.dash = None;
        }
        out.push('>');
        for child in node.children() {
            if let Some(text) = child.text().filter(|_| child.is_text()) {
                *pieces += 1;
                let mut letters = 0_u64;
                for c in text.chars() {
                    if matches!(c, ' ' | '\t' | '\n' | '\r') {
                        if *was_letter {
                            *was_letter = false;
                            continue;
                        }
                    } else {
                        *was_letter = true;
                    }
                    letters += 1;
                }
                self.letters = self.letters.saturating_add(letters);
                if self.letters > MAX_LETTERS {
                    return None;
                }
                let cost = letters
                    .saturating_mul(LETTER.saturating_add(given.fill).saturating_add(given.stroke))
                    .saturating_add(text.len() as u64 / 16);
                self.take(cost)?;
                escaped(out, text);
            } else if matches!(name(child), "tspan" | "a") {
                self.words(child, "tspan", None, &given, depth + 1, was_letter, pieces, out)?;
            } else if name(child) == "textPath" && kind == "text" {
                let inline_path = own(child, "path").is_some();
                let line = match link(child) {
                    Some(to) => self.def(to, "textPath")?,
                    None => None,
                };
                if let Some((line, weight)) = line {
                    self.take(weight)?;
                    self.words(child, "textPath", Some(line), &given, depth + 1, was_letter, pieces, out)?;
                } else if inline_path {
                    self.words(child, "textPath", None, &given, depth + 1, was_letter, pieces, out)?;
                }
            }
        }
        let _written = write!(out, "</{kind}>");
        Some(())
    }
}
