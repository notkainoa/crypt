//! Machine mail's code (appearance 90). In mail the app calls machine mail (`BaseStyle::machine`),
//! what's in `pre`, `code`, `tt`, `kbd` and `samp`, and runs of two or more lines the app's
//! rule calls code, take the fixed-width face. The rule is the reader's `machine::code_line`,
//! registered once with `set_code_rule`: one rule for plain text and HTML. Text is unchanged.
//! Such a line is wrapped in a span, and each of its words in a span that doesn't break inside,
//! so an option (`--no-modify-path`) never splits at its hyphen; the sender's runs of spaces
//! between words are kept, so columns line up. A word of 40 letters or more
//! may still break, so the column holds.

use blitz_dom::{BaseDocument, NodeId};
use blitz_html::HtmlDocument;
use markup5ever::{QualName, local_name, ns};
use std::sync::OnceLock;

static RULE: OnceLock<fn(&str) -> bool> = OnceLock::new();
static RUNS: OnceLock<fn(&[&str]) -> Vec<(usize, usize)>> = OnceLock::new();

/// The app's rule for a line that reads as code (the reader's `machine::code_line`), set once at
/// start. Without one, only `pre`, `code`, `tt`, `kbd` and `samp` change face.
pub fn set_code_rule(rule: fn(&str) -> bool) {
    let _ = RULE.set(rule);
}

/// The app's rule for which lines make a run of code (the reader's `machine::code_runs`: from a
/// code line on while the next comes within a few lines, so an option's description wrapping
/// onto a line of its own stays in the run), set once at start. A run of two or more code lines
/// is set fixed-width whole, as the plain text path sets it. Without one, a run is code lines
/// in a row.
pub fn set_code_runs(runs: fn(&[&str]) -> Vec<(usize, usize)>) {
    let _ = RUNS.set(runs);
}

/// The fixed-width face, as the reader sets plain text's code.
pub(crate) const MONO: &str = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace";

const LINE_STYLE: &str = "font-family:ui-monospace, SFMono-Regular, Menlo, Consolas, monospace !important;font-size:0.92em";

fn tag(base: &BaseDocument, id: NodeId) -> Option<String> {
    base.get_node(id).and_then(|n| n.element_data()).map(|e| e.name.local.to_string())
}

fn block_like(base: &BaseDocument, id: NodeId) -> bool {
    let Some(n) = base.get_node(id) else { return false };
    if !n.is_element() || n.primary_styles().is_none() {
        return false;
    }
    let d = base.resolved_style_value(id, "display");
    d != "none" && !d.starts_with("inline") && d != "contents"
}

fn text_of(base: &BaseDocument, id: NodeId, out: &mut String, depth: u32) {
    let Some(n) = base.get_node(id) else { return };
    if let Some(t) = n.text_data() {
        out.push_str(&t.content);
        return;
    }
    if depth > 24 || !n.is_element() {
        return;
    }
    for &c in &n.children {
        text_of(base, c, out, depth + 1);
    }
}

/// A line as drawn: the source's spaces and newlines collapsed, no-break spaces leading it kept
/// as its indent.
fn drawn(raw: &str) -> String {
    let t = raw.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let lead = t.chars().take_while(|&c| c == '\u{a0}').count();
    let rest: Vec<&str> = t.split(|c: char| c.is_ascii_whitespace()).filter(|w| !w.is_empty()).collect();
    format!("{}{}", " ".repeat(lead), rest.join(" ").trim_start_matches('\u{a0}'))
}

/// Whether `id` holds a line break or a block (an inline wrapper around several lines).
fn holds_break(base: &BaseDocument, id: NodeId, depth: u32) -> bool {
    let Some(n) = base.get_node(id) else { return false };
    if !n.is_element() || depth > 24 {
        return false;
    }
    n.children.iter().any(|&c| tag(base, c).as_deref() == Some("br") || block_like(base, c) || holds_break(base, c, depth + 1))
}

/// The most words of code kept from breaking at their hyphens.
const MAX_WORDS: usize = 40_000;

/// Sets machine mail's code in the fixed-width face. Returns how many elements changed; the
/// caller resolves again when any.
pub(crate) fn code_lines(doc: &mut HtmlDocument) -> usize {
    let base: &BaseDocument = doc;
    let rule = RULE.get().copied();
    let style = QualName::new(None, ns!(), local_name!("style"));
    let mut faces: Vec<(NodeId, String)> = Vec::new();
    // Each line to set: the nodes it's made of, in order.
    let mut lines: Vec<Vec<NodeId>> = Vec::new();
    for (id, node) in base.tree().iter() {
        let Some(el) = node.element_data() else { continue };
        if node.primary_styles().is_none() {
            continue;
        }
        if matches!(el.name.local.as_ref(), "pre" | "code" | "tt" | "kbd" | "samp") {
            let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
            faces.push((id, format!("{old};font-family:{MONO} !important").trim_start_matches(';').to_owned()));
            continue;
        }
        let Some(rule) = rule else { continue };
        if !block_like(base, id) {
            continue;
        }
        // Already fixed-width (inside pre or code): nothing to do.
        let mut up = node.parent;
        let mut inside = false;
        while let Some(a) = up {
            if matches!(tag(base, a).as_deref(), Some("pre" | "code" | "tt" | "kbd" | "samp")) {
                inside = true;
                break;
            }
            up = base.get_node(a).and_then(|n| n.parent);
        }
        if inside {
            continue;
        }
        // Its own lines: its children between breaks and blocks.
        let mut segs: Vec<Vec<NodeId>> = vec![Vec::new()];
        let mut whole = true;
        for &c in &node.children {
            let Some(k) = base.get_node(c) else { continue };
            if k.is_element() && (tag(base, c).as_deref() == Some("br") || block_like(base, c)) {
                segs.push(Vec::new());
                continue;
            }
            if k.is_element() && holds_break(base, c, 0) {
                whole = false;
                break;
            }
            if k.is_element() || k.text_data().is_some() {
                segs.last_mut().map(|s| s.push(c));
            }
        }
        if !whole {
            continue;
        }
        let texts: Vec<String> = segs
            .iter()
            .map(|s| {
                let mut t = String::new();
                for &n in s {
                    text_of(base, n, &mut t, 0);
                }
                drawn(&t)
            })
            .collect();
        let code: Vec<bool> = texts.iter().map(|t| rule(t)).collect();
        let blank: Vec<bool> = texts.iter().map(|t| t.trim().is_empty()).collect();
        // By the reader's run rule: every line of a run with two or more code lines, the
        // description lines between them too (a help dump's faces alternated where a
        // description wrapped: 0245).
        if let Some(runs) = RUNS.get() {
            let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
            for (a, b) in runs(&refs) {
                if (a..=b).filter(|&k| code[k]).count() >= 2 {
                    lines.extend((a..=b).filter(|&k| !blank[k]).map(|k| segs[k].clone()));
                }
            }
            continue;
        }
        // Without it: two or more code lines in a row (a blank line between them doesn't end
        // the run).
        let mut i = 0;
        while i < segs.len() {
            if code[i] && let Some(j) = (i + 1..segs.len()).find(|&j| !blank[j]) && code[j] {
                let mut k = i;
                while k < segs.len() && (code[k] || (blank[k] && (k + 1..segs.len()).find(|&j| !blank[j]).is_some_and(|j| code[j]))) {
                    if code[k] {
                        lines.push(segs[k].clone());
                    }
                    k += 1;
                }
                i = k;
                continue;
            }
            i += 1;
        }
    }
    if faces.is_empty() && lines.is_empty() {
        return 0;
    }
    // The words of each line: (text node, its pieces).
    let mut words: Vec<(NodeId, Vec<(String, bool)>)> = Vec::new();
    for line in &lines {
        let mut stack: Vec<NodeId> = line.clone();
        while let Some(n) = stack.pop() {
            let Some(node) = base.get_node(n) else { continue };
            if let Some(t) = node.text_data() {
                let mut pieces: Vec<(String, bool)> = Vec::new();
                let mut cur = String::new();
                let mut in_word = None;
                for ch in t.content.chars() {
                    let w = !ch.is_whitespace();
                    if in_word.is_some_and(|x| x != w) {
                        pieces.push((std::mem::take(&mut cur), in_word == Some(true)));
                    }
                    in_word = Some(w);
                    cur.push(ch);
                }
                if !cur.is_empty() {
                    pieces.push((cur, in_word == Some(true)));
                }
                if pieces.iter().any(|(p, w)| *w && p.chars().count() < 40) {
                    words.push((n, pieces));
                }
            } else if node.is_element() {
                stack.extend(node.children.iter().copied());
            }
        }
    }
    // Each word becomes a box of its own, after the message's boxes were counted (limits.rs): with this
    // many the lines break where they may.
    if words.iter().flat_map(|(_, pieces)| pieces).filter(|(_, word)| *word).count() > MAX_WORDS {
        words.clear();
    }
    let n = faces.len() + lines.len();
    let mut m = doc.mutate();
    for (id, s) in &faces {
        m.set_attribute(*id, style.clone(), s);
    }
    for line in &lines {
        let Some(&first) = line.first() else { continue };
        let span = m.create_element(QualName::new(None, ns!(html), local_name!("span")), vec![blitz_dom::Attribute { name: QualName::new(None, ns!(), "data-inbox-code".into()), value: String::new() }, blitz_dom::Attribute { name: style.clone(), value: LINE_STYLE.to_owned() }]);
        m.insert_nodes_before(first, &[span]);
        m.append_children(span, line);
    }
    for (text, pieces) in &words {
        let mut nodes = Vec::new();
        for (p, word) in pieces {
            // The sender's column spacing kept: a run of spaces within a line stays that many
            // (all but its last unbreakable), so option columns line up as in the text part.
            // Spaces with a line break in them are the source's layout, not the line's.
            let kept;
            let p = if !*word && p.chars().count() >= 2 && !p.contains(['\n', '\r']) {
                kept = format!("{} ", "\u{a0}".repeat(p.chars().count() - 1));
                &kept
            } else {
                p
            };
            let t = m.create_text_node(p);
            if *word && p.chars().count() < 40 {
                let s = m.create_element(QualName::new(None, ns!(html), local_name!("span")), vec![blitz_dom::Attribute { name: style.clone(), value: "white-space:nowrap".to_owned() }]);
                m.append_children(s, &[t]);
                nodes.push(s);
            } else {
                nodes.push(t);
            }
        }
        m.replace_node_with(*text, &nodes);
    }
    drop(m);
    n
}
