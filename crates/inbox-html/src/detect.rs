//! Cheap post-layout anomaly detector that flags broken renders so the host can fall back
//! automatically to the plain-text reader.

use blitz_dom::{BaseDocument, CopyStyleGetters, NodeId};
use markup5ever::ns;
use parley::PositionedLayoutItem;
use web_time::Instant;

/// Specific anomaly signal detected after layout and first-viewport probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FallbackReason {
    /// Structural HTML elements resolved outside the HTML namespace (XML parser mis-sniff).
    NonHtmlNamespace,
    /// A style element laid out with non-zero visual bounds.
    VisibleStyleElement,
    /// Raw CSS rule syntax leaked into visible non-code text.
    CssTextLeak,
    /// Block-level tags collapsed onto display: inline or an impossibly flat height.
    CollapsedBlocks,
    /// Document had substantial text/alt content, yet the first viewport painted virtually blank.
    BlankRender,
    /// A high fraction of shaped glyphs resolved to .notdef boxes.
    SevereMissingGlyphs,
    /// Layout or paint panicked and was caught safely.
    RenderPanic,
}

/// Detector outcome returned alongside every PreparedHtml.
#[derive(Clone, Debug, Default)]
pub struct FallbackVerdict {
    /// True when the host should show the plain-text fallback instead of HTML.
    pub should_fallback: bool,
    /// Reasons that triggered should_fallback.
    pub reasons: Vec<FallbackReason>,
    /// Total shaped glyphs in visible inline layouts.
    pub total_glyphs: usize,
    /// Count of .notdef (glyph.id == 0) glyphs (telemetry even when below fallback threshold).
    pub missing_glyphs: usize,
    /// Fraction of sampled first-viewport pixels differing from the corner backdrop.
    pub non_bg_pixel_ratio: f64,
    /// Time spent running the detector in milliseconds.
    pub detector_ms: f64,
}

fn looks_like_css_leak(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    for at_rule in ["@media", "@font-face"] {
        let mut start = 0;
        while let Some(rel) = lower[start..].find(at_rule) {
            let pos = start + rel;
            let tail = &lower[pos..];
            if let Some(open) = tail.find('{')
                && open <= 90
                && let Some(close) = tail[open + 1..].find('}')
                && tail[open + 1..open + 1 + close].contains(':')
            {
                return true;
            }
            start = pos + at_rule.len();
        }
    }
    let bytes = text.as_bytes();
    let mut blocks = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && let Some(rel_close) = text[i + 1..].find('}')
        {
            let inner = &text[i + 1..i + 1 + rel_close];
            if inner.len() >= 5
                && inner.len() <= 400
                && inner.contains(':')
                && (inner.contains(';') || inner.contains("px") || inner.contains("!important"))
            {
                blocks += 1;
                if blocks >= 3 {
                    return true;
                }
            }
            i += rel_close + 2;
            continue;
        }
        i += 1;
    }
    false
}

pub(crate) fn measure_non_bg_pixel_ratio(rgba: &[u8], width: u32, height: u32) -> f64 {
    if rgba.len() < 4 || width == 0 || height == 0 {
        return 0.0;
    }
    let r0 = rgba[0] as i32;
    let g0 = rgba[1] as i32;
    let b0 = rgba[2] as i32;
    let a0 = rgba[3] as i32;
    let mut non_bg = 0usize;
    let mut sampled = 0usize;
    let step = 4usize;
    for y in (0..height as usize).step_by(step) {
        let row = y * width as usize * 4;
        for x in (0..width as usize).step_by(step) {
            let idx = row + x * 4;
            if idx + 3 >= rgba.len() {
                break;
            }
            let diff = (rgba[idx] as i32 - r0).abs()
                + (rgba[idx + 1] as i32 - g0).abs()
                + (rgba[idx + 2] as i32 - b0).abs()
                + (rgba[idx + 3] as i32 - a0).abs();
            if diff > 18 {
                non_bg += 1;
            }
            sampled += 1;
        }
    }
    if sampled == 0 {
        0.0
    } else {
        non_bg as f64 / sampled as f64
    }
}

const BLANK_RATIO: f64 = 0.0005;

pub(crate) fn blank_tile(tile: &crate::PaintedTile) -> bool {
    measure_non_bg_pixel_ratio(&tile.rgba, tile.width_px, tile.height_px) < BLANK_RATIO
}

/// A bounded paint probe may skip a long spacer, but box geometry alone never proves ink.
pub(super) fn next_content_y(doc: &crate::StoredDoc, below: f32) -> Option<f32> {
    let base: &BaseDocument = doc.doc.as_ref();
    base.tree().iter().filter_map(|(id, node)| {
        let el = node.element_data()?;
        if !el.inline_layout_data.as_ref().is_some_and(|l| !l.text.trim().is_empty())
            && el.raster_image_data().is_none() && el.svg_data().is_none() {
            return None;
        }
        let rect = base.get_client_bounding_rect(id)?;
        let y = rect.y as f32 * doc.zoom;
        (rect.width > 0.0 && rect.height > 0.0 && rect.x + rect.width > 0.0
            && (rect.x as f32 * doc.zoom) < doc.width_pt && y >= below && y < doc.height_pt)
            .then_some(y)
    }).min_by(f32::total_cmp)
}

pub(crate) fn detect_anomalies(
    doc: &BaseDocument,
    probe_rgba: &[u8],
    probe_w: u32,
    probe_h: u32,
    content_height: f32,
    expects_content: bool,
) -> FallbackVerdict {
    let t0 = Instant::now();
    let mut verdict = FallbackVerdict::default();

    let mut non_html_ns = false;
    let mut visible_style = false;
    let mut block_tags_total = 0usize;
    let mut block_tags_inline = 0usize;
    let mut visible_text_chars = 0usize;
    let mut visible_non_code_text = String::new();

    let mut stack: Vec<(NodeId, bool)> = Vec::new();
    if let Some(root) = doc.try_root_element() {
        stack.push((root.id, false));
    }

    while let Some((nid, in_code)) = stack.pop() {
        let Some(node) = doc.get_node(nid) else {
            continue;
        };
        let mut next_in_code = in_code;
        if let Some(el) = node.element_data() {
            let tag = el.name.local.as_ref();
            if matches!(tag, "pre" | "code") {
                next_in_code = true;
            }
            if matches!(tag, "html" | "head" | "body" | "style" | "div" | "p" | "table")
                && el.name.ns != ns!(html)
            {
                non_html_ns = true;
            }
            let fl = node.final_layout();
            if tag == "style" && fl.size.width > 1.0 && fl.size.height > 1.0 {
                visible_style = true;
            }
            if matches!(tag, "p" | "div" | "h1" | "h2" | "h3" | "h4" | "tr" | "li" | "table")
                && let Some(styles) = node.primary_styles()
                && !styles.clone_display().is_none()
            {
                block_tags_total += 1;
                if node.is_non_atomic_inline() {
                    block_tags_inline += 1;
                }
            }
            if let Some(tl) = &el.inline_layout_data
                && fl.size.width > 0.5
                && fl.size.height > 0.5
            {
                let t = tl.text.trim();
                if !t.is_empty() {
                    visible_text_chars += t.chars().filter(|c| !c.is_whitespace()).count();
                    if !next_in_code && visible_non_code_text.len() < 4000 {
                        visible_non_code_text.push_str(t);
                        visible_non_code_text.push('\n');
                    }
                }
                for line in tl.layout.lines() {
                    for item in line.items() {
                        if let PositionedLayoutItem::GlyphRun(gr) = item {
                            let run = gr.run();
                            let slice = tl.text.get(run.text_range()).unwrap_or("");
                            let has_non_ws =
                                slice.chars().any(|c| !c.is_whitespace() && !c.is_control());
                            for g in gr.glyphs() {
                                verdict.total_glyphs += 1;
                                if g.id == 0 && has_non_ws {
                                    verdict.missing_glyphs += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        for &child in node.children.iter().rev() {
            stack.push((child, next_in_code));
        }
    }

    if non_html_ns {
        verdict.reasons.push(FallbackReason::NonHtmlNamespace);
    }
    if visible_style {
        verdict.reasons.push(FallbackReason::VisibleStyleElement);
    }
    if looks_like_css_leak(&visible_non_code_text) {
        verdict.reasons.push(FallbackReason::CssTextLeak);
    }
    if (block_tags_total >= 6
        && visible_text_chars >= 80
        && (block_tags_inline as f64 / block_tags_total as f64) >= 0.80)
        || (visible_text_chars >= 250 && content_height < 48.0)
    {
        verdict.reasons.push(FallbackReason::CollapsedBlocks);
    }

    let ratio = measure_non_bg_pixel_ratio(probe_rgba, probe_w, probe_h);
    verdict.non_bg_pixel_ratio = (ratio * 10_000.0).round() / 10_000.0;
    if expects_content && ratio < BLANK_RATIO {
        verdict.reasons.push(FallbackReason::BlankRender);
    }

    if verdict.total_glyphs > 0
        && verdict.missing_glyphs >= 5
        && (verdict.missing_glyphs as f64 / verdict.total_glyphs as f64) >= 0.15
    {
        verdict.reasons.push(FallbackReason::SevereMissingGlyphs);
    }

    verdict.should_fallback = !verdict.reasons.is_empty();
    verdict.detector_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
    verdict
}
