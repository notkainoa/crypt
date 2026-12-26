//! What the sender painted that isn't their design: the page colour around a fixed-width design,
//! the white of mail that is white but for a button, and the rows a hidden blocked picture
//! leaves empty. All three are decided on the laid-out document, where sizes are known.

use blitz_dom::{BaseDocument, NodeId};
use blitz_html::HtmlDocument;
use markup5ever::{QualName, local_name, ns};
use std::collections::HashSet;

/// What `drop` found (and, unless `INBOX_HTML_KEEP_GROUNDS` is set, took away).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Grounds {
    /// Page-coloured grounds around the design (the body, full-width wrappers).
    pub around: usize,
    /// White boxes dropped because the only colour left was on small elements.
    pub white: usize,
    /// Whether anything was changed in the document.
    applied: bool,
}

impl Grounds {
    pub(crate) fn changed(&self) -> bool {
        self.applied
    }
}

/// A box with a solid background colour (None: a picture or gradient), and its size in CSS px.
struct Painted {
    id: NodeId,
    colour: Option<[u8; 3]>,
    w: f32,
    h: f32,
    page_element: bool,
}

/// "rgb(1, 2, 3)" / "rgba(1, 2, 3, 0.5)": the colour, if at least half opaque.
pub(crate) fn solid(css: &str) -> Option<[u8; 3]> {
    let inner = css.trim().strip_prefix("rgba(").or_else(|| css.trim().strip_prefix("rgb("))?.strip_suffix(')')?;
    let v: Vec<f32> = inner.split([',', ' ', '/']).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    match v.as_slice() {
        [r, g, b] => Some([*r as u8, *g as u8, *b as u8]),
        [r, g, b, a] if *a >= 0.5 => Some([*r as u8, *g as u8, *b as u8]),
        _ => None,
    }
}

/// A pure/near-white page tone: only blends unframed white mail onto Crypt's light page,
/// preserving explicit dark, tinted, and light-grey email canvases.
fn page_like(c: [u8; 3]) -> bool {
    let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    lo >= 250 && hi - lo <= 6
}

fn picture(base: &BaseDocument, id: NodeId) -> bool {
    let p = base.resolved_style_value(id, "background-image");
    p.contains("url(") || (p.contains("gradient(") && solid_gradient(&p).is_none())
}

/// The one colour of a gradient whose every stop is the same opaque colour
/// (`linear-gradient(#fff, #fff)`, which senders use to keep a white ground in dark mode).
fn solid_gradient(css: &str) -> Option<[u8; 3]> {
    let mut colour = None;
    let mut rest = css;
    while let Some(at) = rest.find("rgb") {
        let tail = &rest[at..];
        let end = tail.find(')')? + 1;
        let c = solid(&tail[..end])?;
        if colour.is_some_and(|k| k != c) {
            return None;
        }
        colour = Some(c);
        rest = &tail[end..];
    }
    colour
}

/// The sender's page goes, the design stays:
/// - around a fixed-width design (`design`: its own boxes), the body and every box the design
///   sits in lose a page-toned background, and any other single colour that is the page around a
///   card rather than the card (no words straight on it, not a colour the design paints too), so the design sits on the reader's page with no band
///   of the sender's around it;
/// - with `white_as_page`, when every background left is page-toned apart from small boxes
///   (under 80 px tall and narrower than the design: buttons, badges; or 2 px or less: rules),
///   the page-toned ones go too, as for mail that's white throughout.
pub(crate) fn drop_grounds(doc: &mut HtmlDocument, design: &[NodeId], white_as_page: bool, apply: bool, reader: ([u8; 4], [u8; 4])) -> Grounds {
    let base: &BaseDocument = doc;
    let Some(root) = base.try_root_element() else { return Grounds::default() };
    let vw = root.final_layout().size.width;
    // The sender's page is what every one of the design's boxes sits in; a band around only
    // some of them (a footer's grey) is part of the design.
    let mut around: Option<HashSet<NodeId>> = None;
    for &b in design {
        let mut mine = HashSet::new();
        let mut up = base.get_node(b).and_then(|n| n.parent);
        while let Some(p) = up {
            mine.insert(p);
            up = base.get_node(p).and_then(|n| n.parent);
        }
        around = Some(match around {
            None => mine,
            Some(all) => all.intersection(&mine).copied().collect(),
        });
    }
    let around = around.unwrap_or_default();
    let inside_design = |id: NodeId| {
        let mut up = Some(id);
        while let Some(p) = up {
            if design.contains(&p) {
                return true;
            }
            up = base.get_node(p).and_then(|n| n.parent);
        }
        false
    };
    let reference = design.first().and_then(|&b| base.get_node(b)).map_or(vw, |n| n.final_layout().size.width);
    let mut painted = Vec::new();
    let mut stack = vec![root.id];
    while let Some(id) = stack.pop() {
        let Some(node) = base.get_node(id) else { continue };
        stack.extend(node.children.iter().copied());
        let Some(el) = node.element_data() else { continue };
        let tag: &str = &el.name.local;
        if matches!(tag, "head" | "style" | "script" | "title") || node.primary_styles().is_none() {
            continue;
        }
        let pic = picture(base, id);
        let gradient = solid_gradient(&base.resolved_style_value(id, "background-image"));
        let colour = gradient.or_else(|| solid(&base.resolved_style_value(id, "background-color")));
        if colour.is_none() && !pic {
            continue;
        }
        let size = node.final_layout().size;
        painted.push(Painted { id, colour: if pic { None } else { colour }, w: size.width, h: size.height, page_element: matches!(tag, "html" | "body") });
    }
    let mut out = Grounds::default();
    let mut gone: Vec<NodeId> = Vec::new();
    let mut card_grounds: HashSet<NodeId> = HashSet::new();
    let mut page_words: Vec<(NodeId, NodeId)> = Vec::new();
    if !design.is_empty() {
        // A ground of any tone around a design is the sender's page and goes (the page belongs to
        // the app), unless it is the card itself: the design's own words sit straight on it (white
        // words in a transparent design on a dark wrapper), or the design paints the same colour
        // inside (a black design of black rows). Words outside the design on a page that goes (a
        // footer) are inked to read on the reader's page below.
        let painted_ids: HashSet<NodeId> = painted.iter().map(|p| p.id).collect();
        for (_, node) in base.tree().iter() {
            if !node.text_data().is_some_and(|t| t.content.chars().any(|c| !c.is_whitespace())) {
                continue;
            }
            let Some(holder) = node.parent else { continue };
            let mut up = Some(holder);
            while let Some(p) = up {
                if painted_ids.contains(&p) {
                    if inside_design(holder) {
                        card_grounds.insert(p);
                    }
                    page_words.push((holder, p));
                    break;
                }
                up = base.get_node(p).and_then(|n| n.parent);
            }
        }
        // Preserve every explicit dark or coloured/tinted email background so the email keeps
        // its own canvas to the edges of its box; only pure-white page wrappers blend into the
        // reader's page when `white_as_page` is enabled.
        let _ = (&card_grounds, reference);
        let page_of_card = |p: &Painted| white_as_page && p.colour.is_some_and(page_like);
        let mut gone_set: std::collections::HashSet<NodeId> = std::collections::HashSet::new();
        for p in &painted {
            if (p.page_element || around.contains(&p.id)) && !design.contains(&p.id) && page_of_card(p) && gone_set.insert(p.id) {
                gone.push(p.id);
            }
        }
        // The same page carried on in boxes of its own beside the design (a full-width row above
        // its header, a strip below its footer): the same colour, as wide as the page, outside
        // the design.
        let page_colours: std::collections::HashSet<[u8; 3]> = painted.iter().filter(|p| gone_set.contains(&p.id)).filter_map(|p| p.colour).collect();
        for p in &painted {
            if !gone_set.contains(&p.id) && p.colour.is_some_and(|c| page_colours.contains(&c)) && !inside_design(p.id) && page_of_card(p) && gone_set.insert(p.id) {
                gone.push(p.id);
            }
        }
        // Inside the design, a box in the page's own tone (white) that sits straight on the page
        // that went, nothing painted between (a white spacer cell beside a button in a design
        // with no card of its own), is that page carried on: left, it shows as a white patch.
        let painted_at: std::collections::HashMap<NodeId, Option<[u8; 3]>> = painted.iter().map(|p| (p.id, p.colour)).collect();
        let mut more = Vec::new();
        let mut more_set: std::collections::HashSet<NodeId> = std::collections::HashSet::new();
        for p in &painted {
            // White only: a grey band on a grey page is the design's when the page goes.
            let Some(c) = p.colour.filter(|c| c.iter().all(|&v| v >= 248)) else { continue };
            if gone_set.contains(&p.id) || more_set.contains(&p.id) || design.contains(&p.id) || !inside_design(p.id) || !page_colours.iter().any(|k| k.iter().zip(c).all(|(x, y)| x.abs_diff(y) <= 2)) {
                continue;
            }
            let mut up = base.get_node(p.id).and_then(|n| n.parent);
            let mut on_gone = false;
            while let Some(a) = up {
                if painted_at.contains_key(&a) {
                    on_gone = gone_set.contains(&a) || more_set.contains(&a);
                    break;
                }
                up = base.get_node(a).and_then(|n| n.parent);
            }
            if on_gone && more_set.insert(p.id) {
                more.push(p.id);
            }
        }
        for id in more {
            if gone_set.insert(id) {
                gone.push(id);
            }
        }
        out.around = gone.len();
    }
    if white_as_page {
        let gone_set: std::collections::HashSet<NodeId> = gone.iter().copied().collect();
        let small = |p: &Painted| p.h <= 2.0 || (p.h < 80.0 && p.w < reference * 0.9);
        let rest: Vec<&Painted> = painted.iter().filter(|p| !gone_set.contains(&p.id)).collect();
        // What the text-level `preprocess::white_only` couldn't see: colour only on small boxes,
        // or only in rules that don't apply at this width or in this appearance.
        let white = rest.iter().all(|p| small(p) || p.colour.is_some_and(page_like));
        // Small boxes don't decide it, but once it's decided every box in the message's own
        // white (the page tone that covers most of it) goes, small ones too (a white row, a
        // white tile), or the white would be left in patches. Other light tones (a grey footer
        // band) are the design's.
        let mut area: Vec<([u8; 3], f32)> = Vec::new();
        for p in rest.iter().filter(|p| !small(p)) {
            if let Some(c) = p.colour.filter(|c| page_like(*c)) {
                match area.iter_mut().find(|(k, _)| *k == c) {
                    Some((_, a)) => *a += p.w * p.h,
                    None => area.push((c, p.w * p.h)),
                }
            }
        }
        let mut main = area.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(|(c, _)| *c);
        // The message's white is its lightest tone: when the page that already went (a white
        // body around the design) is at least as light as what's left, it's the white, and a
        // #F4F4F7 panel left inside stays (it went as if it were the white). A white card left
        // on a light grey page that went is still the white, as before.
        let light = |c: [u8; 3]| u32::from(c[0]) + u32::from(c[1]) + u32::from(c[2]);
        let went = painted.iter().filter(|p| gone_set.contains(&p.id)).filter_map(|p| p.colour).filter(|c| page_like(*c)).max_by_key(|c| light(*c));
        if let (Some(w), Some(m)) = (went, main)
            && light(w) >= light(m)
        {
            main = Some(w);
        }
        if white && let Some(main) = main {
            for p in rest {
                if p.colour.is_some_and(|c| c.iter().zip(main).all(|(x, y)| x.abs_diff(y) <= 2)) {
                    gone.push(p.id);
                    out.white += 1;
                }
            }
        }
    }
    if gone.is_empty() || !apply || std::env::var_os("INBOX_HTML_KEEP_GROUNDS").is_some() {
        return out;
    }
    let mut changes: Vec<(NodeId, String)> = gone
        .iter()
        .filter_map(|&id| {
            let el = base.get_node(id)?.element_data()?;
            let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
            let add = "background-color:transparent !important;background-image:none !important";
            Some((id, if old.is_empty() { add.to_owned() } else { format!("{old};{add}") }))
        })
        .collect();
    // Words that were on a page that went, in a colour that doesn't read on the reader's page
    // (light grey footer words written for a dark page): the reader's ink.
    let (page, ink) = reader;
    let lum = |c: [u8; 3]| {
        let ch = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
    };
    let contrast = |a: [u8; 3], b: [u8; 3]| {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    };
    let page3 = [page[0], page[1], page[2]];
    let painted_colour: std::collections::HashMap<NodeId, Option<[u8; 3]>> = painted.iter().map(|p| (p.id, p.colour)).collect();
    let gone_final: HashSet<NodeId> = gone.iter().copied().collect();
    let mut changed_ids: HashSet<NodeId> = changes.iter().map(|(id, _)| *id).collect();
    let mut inked: HashSet<NodeId> = HashSet::new();
    for &(holder, ground) in &page_words {
        // Only words written for a ground that wasn't a page tone (a page tone's words read on
        // the reader's page as they did).
        let ground_colour = painted_colour.get(&ground).copied().flatten();
        let toned = ground_colour.is_some_and(|c| !page_like(c));
        if !toned || !gone_final.contains(&ground) || !inked.insert(holder) || changed_ids.contains(&holder) {
            continue;
        }
        let Some(c) = solid(&base.resolved_style_value(holder, "color")) else { continue };
        let ink = [ink[0], ink[1], ink[2]];
        if contrast(c, page3) >= 3.0 {
            continue;
        }
        let Some(el) = base.get_node(holder).and_then(|n| n.element_data()) else { continue };
        let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
        // Toward the reader's ink as far as the sender ranked them: the contrast they had on the
        // sender's own ground, at least 4.5:1 (fine print written quiet stays quieter than the
        // line above it; a white nav on a dark page gets the full ink).
        let theirs = ground_colour.map_or(21.0, |g| contrast(c, g));
        let want = theirs.max(4.5);
        let mix = |t: f32| -> [u8; 3] { std::array::from_fn(|k| (f32::from(c[k]) + (f32::from(ink[k]) - f32::from(c[k])) * t).round() as u8) };
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        if contrast(mix(1.0), page3) > want {
            for _ in 0..14 {
                let mid = (lo + hi) / 2.0;
                if contrast(mix(mid), page3) >= want { hi = mid } else { lo = mid }
            }
        }
        let to = mix(hi);
        let add = format!("color:rgb({},{},{}) !important", to[0], to[1], to[2]);
        changed_ids.insert(holder);
        changes.push((holder, if old.is_empty() { add } else { format!("{old};{add}") }));
    }
    set_styles(doc, &changes);
    out.applied = true;
    out
}

/// How close (CSS px) to the message's left or right edge a box must come to count as reaching it.
const EDGE: f32 = 3.0;

/// The colour the message paints to its own edges, top to bottom, under everything else: the
/// sender's page (`bgcolor` or `background-color` on the body or html, or on the outermost
/// wrapper that spans the whole message), as drawn, after the dark pass. The chain of boxes that
/// each cover the whole message is followed from the root down, and its innermost solid colour is
/// the ground. None where there's no such colour (the reader's page shows at the edges), where it's
/// the reader's own (`backdrop`, within a hair), or where it isn't sure: a picture or a gradient
/// on that chain; another colour, a picture or a border reaching the left or right edge (a
/// full-width band or hero would be left inset if the ground carried on past it); or the edges
/// of the painted `tiles` not in that colour.
pub(crate) fn page_ground(doc: &HtmlDocument, tiles: &[&crate::PaintedTile], backdrop: [u8; 4]) -> Option<[u8; 3]> {
    let base: &BaseDocument = doc;
    let root = base.try_root_element()?;
    let page_w = root.final_layout().size.width;
    let page_h = crate::content_height(base);
    if page_w <= 0.0 || page_h <= 0.0 {
        return None;
    }
    let shown = |id: NodeId| base.get_node(id).is_some_and(|n| n.is_element() && n.primary_styles().is_some() && base.resolved_style_value(id, "display") != "none");
    let rect = |id: NodeId| {
        let n = base.get_node(id)?;
        let at = n.absolute_position(0.0, 0.0);
        let size = n.final_layout().size;
        (size.width > 0.0 && size.height > 0.0).then_some((at.x, at.y, size.width, size.height))
    };
    // The root's background is the canvas's, painted under all of the message (content that runs on
    // below its box too, as in a browser); a box inside it covers the message only where its own
    // box does.
    let covers = |id: NodeId| id == root.id || rect(id).is_some_and(|(x, y, w, h)| x <= 0.5 && x + w >= page_w - 0.5 && y <= 0.5 && y + h >= page_h - 0.5);
    let colour_of = |id: NodeId| solid_gradient(&base.resolved_style_value(id, "background-image")).or_else(|| solid(&base.resolved_style_value(id, "background-color")));
    // Down the boxes that each cover the whole message (html, body, a 100% wrapper table, its
    // row and cell), the innermost colour painted over the ones around it.
    let mut ground = None;
    let mut chain = HashSet::new();
    let mut at = Some(root.id);
    while let Some(id) = at.take() {
        if !covers(id) || chain.len() > 64 {
            break;
        }
        chain.insert(id);
        if picture(base, id) {
            return None;
        }
        if let Some(c) = colour_of(id) {
            ground = Some(c);
        }
        let node = base.get_node(id)?;
        at = node.children.iter().copied().rfind(|&c| shown(c) && covers(c));
    }
    let ground = ground?;
    let near = |a: [u8; 3], b: [u8; 3], by: u8| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= by);
    if near(ground, [backdrop[0], backdrop[1], backdrop[2]], 3) {
        return None;
    }
    // Nothing else drawn against the left or right edge: a band, a picture, a rule or a box's
    // border there would show the ground carried on beyond it as a frame.
    for (id, node) in base.tree().iter() {
        if chain.contains(&id) || !node.is_element() || node.primary_styles().is_none() {
            continue;
        }
        let Some((x, _, w, _)) = rect(id) else { continue };
        let (left, right) = (x <= EDGE, x + w >= page_w - EDGE);
        if !(left || right) || !shown(id) {
            continue;
        }
        let tag = node.element_data().map_or("", |e| e.name.local.as_ref());
        if matches!(tag, "img" | "svg" | "video" | "picture" | "canvas" | "iframe") || picture(base, id) {
            return None;
        }
        if colour_of(id).is_some_and(|c| !near(c, ground, 2)) {
            return None;
        }
        let border = node.final_layout().border;
        let side = |s: &str, w: f32| w > 0.0 && solid(&base.resolved_style_value(id, &format!("border-{s}-color"))).is_some_and(|c| !near(c, ground, 2));
        if (left && side("left", border.left)) || (right && side("right", border.right)) {
            return None;
        }
    }
    // And the pixels say so: the painted edges are the ground, but for a stray antialiased one. Within
    // a hair: a card's wide shadow or a faint overlay reaching the edges (#e9edf3 drawn over an
    // #eef2f7 page) would show as a seam where the ground carries on.
    for tile in tiles {
        let (w, h) = (tile.width_px as usize, tile.height_px as usize);
        if w == 0 || h == 0 || tile.rgba.len() < w * h * 4 {
            continue;
        }
        let off = (0..h)
            .flat_map(|y| [y * w, y * w + w - 1])
            .filter(|&p| tile.rgba[p * 4 + 3] < 252 || !near([tile.rgba[p * 4], tile.rgba[p * 4 + 1], tile.rgba[p * 4 + 2]], ground, 2))
            .count();
        if off * 50 > h * 2 {
            return None;
        }
    }
    Some(ground)
}

/// The sheet the message paints of its own, in points as laid out (`[left, top, right, bottom]`):
/// the columns of its largest box with a background (a newsletter's card, a dark design's sheet,
/// the sender's page when it spans the whole width), and from the first to the last thing shown
/// in them. For a host that rounds and clips the message to it, so a design narrower than the
/// reader's column shows its own corners rounded, with nothing of the reader's beside it.
///
/// None where there's no such sheet (prose, a design whose ground was dropped, a band or two of
/// colour over most of the message's height on the page), or where anything shown lies outside
/// its columns: clipping never takes away words, pictures or colour.
pub(crate) fn surface_box(doc: &HtmlDocument, zoom: f32) -> Option<[f32; 4]> {
    const EDGE: f32 = 1.0;
    let base: &BaseDocument = doc;
    let root = base.try_root_element()?;
    let page_w = root.final_layout().size.width;
    let page_h = crate::content_height(base);
    if page_w <= 0.0 || page_h <= 0.0 {
        return None;
    }
    // Shown: styled, visible (inherited, so its own value), and neither it nor a box around it
    // undisplayed (a hidden section's boxes may keep a stale layout).
    let shown = |id: NodeId| {
        let visible = base.get_node(id).is_some_and(|n| n.is_element() && n.primary_styles().is_some()) && base.resolved_style_value(id, "visibility") != "hidden";
        visible && std::iter::successors(Some(id), |&a| base.get_node(a).and_then(|n| n.parent)).all(|a| base.get_node(a).is_some_and(|n| !n.is_element() || n.primary_styles().is_none() || base.resolved_style_value(a, "display") != "none"))
    };
    // Border boxes on the page, cut to it (what's off it is never drawn): None when nothing is.
    let rect = |id: NodeId| {
        let n = base.get_node(id)?;
        if id == root.id {
            // The root's background is the canvas's: all of the message.
            return Some((0.0, 0.0, page_w, page_h));
        }
        let at = n.absolute_position(0.0, 0.0);
        let size = n.final_layout().size;
        let (x0, x1) = (at.x.max(0.0), (at.x + size.width).min(page_w));
        (size.width > 0.0 && size.height > 0.0 && x1 > x0).then_some((x0, at.y, x1 - x0, size.height))
    };
    let painted = |id: NodeId| solid(&base.resolved_style_value(id, "background-color")).is_some() || solid_gradient(&base.resolved_style_value(id, "background-image")).is_some() || picture(base, id);
    let ink = |node: &blitz_dom::Node| {
        node.element_data().is_some_and(|el| el.inline_layout_data.as_ref().is_some_and(|l| !l.text.trim().is_empty()) || el.raster_image_data().is_some() || el.svg_data().is_some())
    };
    let mut boxes = Vec::new();
    let mut inks = Vec::new();
    for (id, node) in base.tree().iter() {
        if !node.is_element() {
            continue;
        }
        let Some(r) = rect(id) else { continue };
        let is_ink = ink(node);
        let is_box = painted(id);
        if (is_ink || is_box) && shown(id) {
            if is_box {
                boxes.push(r);
            }
            if is_ink {
                inks.push(r);
            }
        }
    }
    // The sheet's columns: the largest painted box that's most of the message's width.
    let &(left, _, width, _) = boxes.iter().filter(|b| b.2 >= page_w * 0.4).max_by(|a, b| (a.2 * a.3).total_cmp(&(b.2 * b.3)))?;
    let right = left + width;
    let within = |r: &(f32, f32, f32, f32)| r.0 >= left - EDGE && r.0 + r.2 <= right + EDGE;
    if !boxes.iter().chain(&inks).all(within) {
        return None;
    }
    // And most of its height: the boxes in those very columns (a design's stacked sections) cover
    // at least half of what's shown, top to bottom.
    let full = |r: &&(f32, f32, f32, f32)| (r.0 - left).abs() <= EDGE && (r.0 + r.2 - right).abs() <= EDGE;
    let mut spans: Vec<(f32, f32)> = boxes.iter().filter(full).map(|r| (r.1, r.1 + r.3)).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut covered = 0.0;
    let mut reach = f32::NEG_INFINITY;
    for (a, b) in &spans {
        let a = a.max(reach);
        if *b > a {
            covered += b - a;
            reach = *b;
        }
    }
    let top = boxes.iter().chain(&inks).map(|r| r.1).fold(f32::INFINITY, f32::min).max(0.0);
    let bottom = boxes.iter().chain(&inks).map(|r| r.1 + r.3).fold(f32::NEG_INFINITY, f32::max).min(page_h);
    if !(bottom > top) || covered < (bottom - top) * 0.5 {
        return None;
    }
    Some([left * zoom, top * zoom, right * zoom, bottom * zoom])
}

fn set_styles(doc: &mut HtmlDocument, changes: &[(NodeId, String)]) {
    let qual = QualName::new(None, ns!(), local_name!("style"));
    let mut m = doc.mutate();
    for (id, style) in changes {
        m.set_attribute(*id, qual.clone(), style);
    }
    drop(m);
}

/// Whether `id` shows nothing: whitespace (no-break spaces too), comments, breaks, hidden
/// elements, and elements holding only those (an empty link, a spacer cell).
fn empty(base: &BaseDocument, id: NodeId, depth: u32) -> bool {
    let Some(node) = base.get_node(id) else { return true };
    if let Some(t) = node.text_data() {
        return t.content.chars().all(|c| c.is_whitespace() || c == '\u{a0}' || c == '\u{200b}' || c == '\u{200c}');
    }
    let Some(el) = node.element_data() else { return true };
    if node.primary_styles().is_some() && base.resolved_style_value(id, "display") == "none" {
        return true;
    }
    if depth > 12 || matches!(el.name.local.as_ref(), "img" | "svg" | "video" | "picture" | "input" | "button" | "hr" | "iframe" | "canvas") {
        return false;
    }
    if &*el.name.local == "br" {
        return true;
    }
    // A divider (a cell with a border or a fill) shows something.
    if node.primary_styles().is_some() && paints_anything(base, id) {
        return false;
    }
    node.children.iter().all(|&c| empty(base, c, depth + 1))
}

/// A border, a picture or a solid colour of its own.
fn paints_anything(base: &BaseDocument, id: NodeId) -> bool {
    let Some(node) = base.get_node(id) else { return false };
    let b = node.final_layout().border;
    b.top + b.right + b.bottom + b.left > 0.0 || picture(base, id) || solid(&base.resolved_style_value(id, "background-color")).is_some()
}

/// A box that paints something of its own (a border, a picture, a colour unlike what's behind it)
/// is part of the design and stays, empty or not.
fn paints(base: &BaseDocument, id: NodeId) -> bool {
    let Some(node) = base.get_node(id) else { return false };
    let b = node.final_layout().border;
    if b.top + b.right + b.bottom + b.left > 0.0 || picture(base, id) {
        return true;
    }
    let Some(own) = solid(&base.resolved_style_value(id, "background-color")) else { return false };
    let mut up = node.parent;
    while let Some(p) = up {
        if let Some(c) = solid(&base.resolved_style_value(p, "background-color")) {
            return c != own;
        }
        up = base.get_node(p).and_then(|n| n.parent);
    }
    !page_like(own)
}

/// A box painted with a remote picture that's blocked, holding light text (a hero's white
/// headline over a photo) and no colour of its own to fall back on, gets a neutral dark ground in
/// its place: white on the white page was invisible. Light mode only (the dark page shows such
/// text already). Returns how many.
pub(crate) fn blocked_backgrounds(doc: &mut HtmlDocument) -> usize {
    let base: &BaseDocument = doc;
    let mut changes: Vec<(NodeId, String)> = Vec::new();
    for (id, node) in base.tree().iter() {
        let Some(el) = node.element_data() else { continue };
        if node.primary_styles().is_none() {
            continue;
        }
        let pic = base.resolved_style_value(id, "background-image");
        let is_remote = |u: &str| {
            let u = u.trim().trim_start_matches(['"', '\'']);
            u.starts_with("http://") || u.starts_with("https://") || u.starts_with("//")
        };
        // A CSS picture, or the old `background` attribute of a table cell.
        let remote = pic.split("url(").skip(1).any(is_remote) || el.attr(local_name!("background")).is_some_and(is_remote);
        if !remote {
            continue;
        }
        // The colour behind its text without the picture (its own, else the nearest box's around
        // it): the sender's fallback when it's dark enough for the text.
        let lum = |[r, g, b]: [u8; 3]| 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b);
        let mut behind = None;
        let mut own = false;
        let mut up = Some(id);
        while let Some(n) = up {
            if let Some(c) = solid(&base.resolved_style_value(n, "background-color")) {
                behind = Some(c);
                own = n == id;
                break;
            }
            up = base.get_node(n).and_then(|x| x.parent);
        }
        // Its own colour, when a real colour (a green button's), is the sender's fallback too.
        let chroma = |[r, g, b]: [u8; 3]| r.max(g).max(b) - r.min(g).min(b);
        if behind.is_some_and(|c| lum(c) < 150.0 || (own && chroma(c) >= 48)) {
            continue;
        }
        // The text it holds: its own colour, or the first light-coloured words inside.
        let mut light = false;
        let mut stack = vec![id];
        let mut seen = 0;
        while let Some(n) = stack.pop() {
            seen += 1;
            if seen > 300 || light {
                break;
            }
            let Some(nn) = base.get_node(n) else { continue };
            if nn.text_data().is_some_and(|t| !t.content.trim().is_empty())
                && let Some(p) = nn.parent
                && let Some([r, g, b]) = solid(&base.resolved_style_value(p, "color"))
            {
                light = lum([r, g, b]) > 180.0;
            }
            // Words on a ground of their own (a green button's white label) aren't this box's.
            stack.extend(nn.children.iter().copied().filter(|&c| {
                base.get_node(c).is_none_or(|cn| !cn.is_element() || cn.primary_styles().is_none() || (solid(&base.resolved_style_value(c, "background-color")).is_none() && !base.resolved_style_value(c, "background-image").contains("url(")))
            }));
        }
        if light {
            let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
            changes.push((id, format!("{old};background-color:#3d434b !important")));
        }
    }
    if changes.is_empty() {
        return 0;
    }
    set_styles(doc, &changes);
    changes.len()
}

/// A blocked picture's description chip in a cell narrower than its words (an unsized avatar
/// in a 32 px cell, alt "Someone") wrapped a letter to a line into a tall, thin box that
/// stretched its row: it keeps the width it has and shows its words on one line, cut off.
/// Returns how many.
pub(crate) fn narrow_chips(doc: &mut HtmlDocument) -> usize {
    let base: &BaseDocument = doc;
    let mut changes: Vec<(NodeId, String)> = Vec::new();
    for (id, node) in base.tree().iter() {
        let Some(el) = node.element_data() else { continue };
        if !el.attrs().iter().any(|a| &*a.name.local == "data-inbox-blocked-img") || node.primary_styles().is_none() || node.children.is_empty() {
            continue;
        }
        let size = node.final_layout().size;
        let line = base.resolved_style_value(id, "font-size").trim_end_matches("px").parse::<f32>().unwrap_or(13.0) * 1.6;
        // More than four lines in a box that narrow is a word broken letter by letter; three short
        // lines ("Taco / Bell / logo") still read and stay.
        if size.width <= 0.0 || size.width >= 60.0 || size.height <= line * 4.0 {
            continue;
        }
        let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
        changes.push((id, format!("{old};width:{:.0}px !important;white-space:nowrap !important;overflow:hidden !important;text-overflow:ellipsis !important;padding-left:2px !important;padding-right:2px !important", size.width.max(8.0))));
    }
    if changes.is_empty() {
        return 0;
    }
    set_styles(doc, &changes);
    changes.len()
}

/// A blocked picture's description sits in whatever band the picture was in (a logo in a blue
/// header): on a dark ground it's set in white, as the band's own text would be. Returns how many.
pub(crate) fn description_ink(doc: &mut HtmlDocument) -> usize {
    let base: &BaseDocument = doc;
    let mut changes: Vec<(NodeId, String)> = Vec::new();
    for (id, node) in base.tree().iter() {
        let Some(el) = node.element_data() else { continue };
        if !el.attrs().iter().any(|a| &*a.name.local == "data-inbox-blocked-img") || node.primary_styles().is_none() || node.children.is_empty() {
            continue;
        }
        // A description chip on its own light ground reads already.
        if solid(&base.resolved_style_value(id, "background-color")).is_some_and(|[r, g, b]| (u32::from(r) + u32::from(g) + u32::from(b)) / 3 > 128) {
            continue;
        }
        let mut up = node.parent;
        let behind = loop {
            let Some(p) = up else { break None };
            if let Some(c) = solid(&base.resolved_style_value(p, "background-color")) {
                break Some(c);
            }
            up = base.get_node(p).and_then(|n| n.parent);
        };
        let Some([r, g, b]) = behind else { continue };
        let lum = 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b);
        if lum < 110.0 {
            let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
            changes.push((id, format!("{old};color:#ffffff !important")));
        }
    }
    if changes.is_empty() {
        return 0;
    }
    set_styles(doc, &changes);
    changes.len()
}

/// The rows, cells and wrappers whose only content was a blocked picture that's hidden (a logo
/// with no size and no description) go with it, padding and height and all: a row in a table
/// that holds nothing else is hidden, a cell beside others loses its padding and height.
/// Returns how many boxes changed.
pub(crate) fn collapse_hidden_pictures(doc: &mut HtmlDocument) -> usize {
    let base: &BaseDocument = doc;
    let page = base.try_root_element().map_or(f32::MAX, |r| r.final_layout().size.width);
    let mut changes: Vec<(NodeId, String)> = Vec::new();
    let mut seen: HashSet<NodeId> = HashSet::new();
    for (id, node) in base.tree().iter() {
        let Some(el) = node.element_data() else { continue };
        if !el.attrs().iter().any(|a| &*a.name.local == "data-inbox-blocked-img") || node.primary_styles().is_none() {
            continue;
        }
        let logo = el.attrs().iter().any(|a| &*a.name.local == "data-inbox-logo");
        if base.resolved_style_value(id, "display") != "none" && !logo {
            continue;
        }
        let mut target = None;
        let mut from = id;
        let mut up = node.parent;
        while let Some(c) = up {
            let Some(cn) = base.get_node(c) else { break };
            let Some(cel) = cn.element_data() else { break };
            // A box wider than the page, empty or not, is what makes the mail fit by zooming out:
            // taking it away would lay the mail out at the pane's width instead, another layout.
            if matches!(cel.name.local.as_ref(), "body" | "html") || paints(base, c) || cn.final_layout().size.width > page + 1.0 {
                break;
            }
            if !cn.children.iter().all(|&k| k == from || empty(base, k, 0)) {
                break;
            }
            // Only a box that takes height (a row, a cell, a block) is worth collapsing; an inline
            // wrapper around the picture (its link) is climbed through.
            let display = base.resolved_style_value(c, "display");
            if cn.final_layout().size.height > 0.0 && !display.starts_with("inline") {
                target = Some(c);
            }
            from = c;
            up = cn.parent;
        }
        let Some(t) = target else { continue };
        if !seen.insert(t) {
            continue;
        }
        // A marked logo goes with its row; one beside other content stayed above (no target).
        if logo {
            let old = el.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
            changes.push((id, format!("{old};display:none !important")));
        }
        let Some(tel) = base.get_node(t).and_then(|n| n.element_data()) else { continue };
        let old = tel.attr(local_name!("style")).unwrap_or("").trim().trim_end_matches(';').to_owned();
        let add = if matches!(tel.name.local.as_ref(), "td" | "th") {
            "padding:0 !important;height:auto !important;line-height:0 !important;font-size:0 !important"
        } else {
            "display:none !important"
        };
        changes.push((t, if old.is_empty() { add.to_owned() } else { format!("{old};{add}") }));
    }
    if changes.is_empty() {
        return 0;
    }
    set_styles(doc, &changes);
    changes.len()
}



/// A box sized as a share of a table cell's height (`height:100%` on a div or a table inside
/// it) when the table's height isn't fixed. A browser lays it out as auto then (the cell's height
/// isn't known when its contents are), but Blitz lays tables out as a grid, where a cell's
/// contents take a share of the row's final height: an empty `display:table` at 100% took the
/// whole row and pushed the cell's words out under the next box (a builder's product grid with
/// every button drawn over a picture). Such heights become auto. Returns how many; the caller
/// resolves again when any changed.
pub(crate) fn cell_percent_heights(doc: &mut HtmlDocument) -> usize {
    let base: &BaseDocument = doc;
    let Some(root) = base.try_root_element() else { return 0 };
    let is_cell = |id: NodeId| matches!(base.resolved_style_value(id, "display").as_str(), "table-cell");
    let fixed = |v: &str| v.ends_with("px") || v.ends_with("pt") || v.ends_with("em") || v.ends_with("rem");
    let mut changes: Vec<(NodeId, String)> = Vec::new();
    let mut stack = vec![root.id];
    while let Some(id) = stack.pop() {
        let Some(node) = base.get_node(id) else { continue };
        stack.extend(node.children.iter().copied());
        // The height as the sender wrote it (the resolved value is the used one, in pixels).
        if !node.is_element() || !percent_height(node) || node.primary_styles().is_none() || is_cell(id) {
            continue;
        }
        // Up to the cell whose height it takes a share of, through boxes that take a share too.
        let mut at = node.parent;
        let mut in_cell = None;
        while let Some(p) = at {
            let Some(pn) = base.get_node(p) else { break };
            if !pn.is_element() || pn.primary_styles().is_none() {
                at = pn.parent;
                continue;
            }
            if is_cell(p) {
                in_cell = Some(p);
                break;
            }
            if written_height(pn).is_some_and(|h| fixed(&h)) {
                break;
            }
            at = pn.parent;
        }
        let Some(cell) = in_cell else { continue };
        // The cell's table, and whether its height is fixed.
        let mut t = base.get_node(cell).and_then(|n| n.parent);
        let mut table_fixed = false;
        while let Some(p) = t {
            let Some(pn) = base.get_node(p) else { break };
            if matches!(base.resolved_style_value(p, "display").as_str(), "table" | "inline-table") {
                table_fixed = written_height(pn).is_some_and(|h| fixed(&h));
                break;
            }
            t = pn.parent;
        }
        if table_fixed {
            continue;
        }
        let existing = node.element_data().and_then(|e| e.attr(local_name!("style"))).unwrap_or("").trim().trim_end_matches(';').to_owned();
        let sep = if existing.is_empty() { "" } else { ";" };
        changes.push((id, format!("{existing}{sep}height:auto !important")));
    }
    set_styles(doc, &changes);
    changes.len()
}

/// The height an element's own style or height attribute gives it, lowercased ("100%", "40px").
fn written_height(node: &blitz_dom::Node) -> Option<String> {
    let el = node.element_data()?;
    let from_style = el.attr(local_name!("style")).and_then(|s| {
        s.split(';').filter_map(|d| d.split_once(':')).rfind(|(k, _)| k.trim().eq_ignore_ascii_case("height")).map(|(_, v)| v.trim().to_ascii_lowercase().replace("!important", "").trim().to_owned())
    });
    from_style.or_else(|| {
        el.attr(local_name!("height")).map(|h| {
            let h = h.trim().to_ascii_lowercase();
            if h.chars().all(|c| c.is_ascii_digit()) { format!("{h}px") } else { h }
        })
    })
}

fn percent_height(node: &blitz_dom::Node) -> bool {
    written_height(node).is_some_and(|h| h.ends_with('%'))
}
