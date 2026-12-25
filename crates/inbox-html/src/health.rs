//! The dark-mode health check (`DarkModePolicy::AdaptOrLight`): on the document as the dark pass
//! (`dark.rs`) left it, laid out, whether the mail reads well on the dark page. When it doesn't,
//! the message is prepared again exactly as light mode shows it, on light paper inside the dark
//! window. One small, explainable function: what it measured (`DarkMeasures`), the rules that
//! turn that into a verdict (`judge`), and the verdict with its reasons (`DarkVerdict`).
//!
//! Every length here is in CSS px in the document's own coordinates (as
//! `BaseDocument::get_client_bounding_rect` gives them), every colour an sRGB `Rgb` from `dark.rs`.

use std::collections::HashMap;

use blitz_dom::{BaseDocument, NodeId, node::{ImageData, RasterImageData}};
use blitz_html::HtmlDocument;

use crate::dark::{PLATE, PLATE_PAD, Rgb, contrast, gradient_stops, parse, plate_spread};

/// WCAG AA for body text, and for large text (24 px, or 18.66 px at weight 700 or more).
const AA: f32 = 4.5;
const AA_LARGE: f32 = 3.0;
/// A sender's own dark design: only a run under this contrast counts against it. Their dim fine
/// print at 3.5 to 4.4:1 reads the same on light paper; under 3:1 it doesn't read at all.
const SENDER_DARK_FLOOR: f32 = 3.0;

/// A run with fewer visible characters than this isn't judged (a bullet, a "|" between links).
const MIN_CHARS: usize = 3;
/// Light mail: a run counts against the dark rendering only when it reads this much worse than
/// the sender painted it. What was already under AA as sent (a sender's pale grey on their own
/// button) reads no better on light paper.
const WORSE_BY: f32 = 0.25;
/// The message fails on contrast with this many runs that count (`ContrastMiss` that pass the
/// rules above), not over a picture.
const CONTRAST_RUNS: usize = 1;
/// ...and on text over pictures with this many.
const OVER_IMAGE_RUNS: usize = 1;

/// A background this light (WCAG relative luminance) or lighter is a light block on the dark page.
const LIGHT_LUMINANCE: f32 = 0.4;
/// The message fails when its light blocks cover this share of its area...
const LIGHT_SHARE: f32 = 0.15;
/// ...or one of them is at least this big (CSS px squared: 600 by 100).
const LIGHT_LARGEST: f32 = 60_000.0;
/// Real mail's glare on the dark page often comes from pictures whose light fill reaches the
/// design's edges (a promo built of full-width image panels on a flat #ECECEC): a picture at
/// least this share of the message's width is such a panel...
const LIGHT_PICTURE_WIDTH: f32 = 0.9;
/// ...when at least this share of its left and right edge pixels is light (an illustration
/// inset in the content stays a picture)...
const LIGHT_PICTURE_EDGE: f32 = 0.8;
/// ...and a near-opaque pixel this light (WCAG relative luminance) is a lit one.
const LIGHT_PICTURE_LUMINANCE: f32 = 0.6;

/// Light blocks are measured on a grid of this cell size (CSS px) painted in the walk's order:
/// what a later box or picture covers doesn't count, however light what it covers.
const LIGHT_CELL: f32 = 16.0;
/// ...grown until the grid holds at most this many cells.
const MAX_CELLS: usize = 40_000;
/// A light component is a block only when it holds a cell whose whole neighbourhood within this
/// many px is light (r = ceil(LIGHT_CORE / cell) cells each way; the grid's edge counts as not
/// light): a thin frame, rule or side band counts toward the share only.
const LIGHT_CORE: f32 = 40.0;

/// A picture is "dark ink on transparency" when at least this share of its pixels is clear
/// (alpha under 40)...
const INK_CLEAR: f32 = 0.2;
/// ...what isn't clear (alpha over 200) is this dark or darker on average (WCAG luminance)...
const INK_LUMINANCE: f32 = 0.2;
/// ...and the ground it now sits on is this dark or darker.
const INK_GROUND: f32 = 0.15;

/// At most this many elements are walked (a huge message is judged on its first part).
const MAX_ELEMENTS: usize = 20_000;

/// How the words of each text-holding element read as the sender painted them: taken just before
/// the dark pass recolours the document, on the page the sender designed for.
pub(crate) struct Sent {
    /// Element id -> contrast ratio of its words on their ground as sent.
    ratios: HashMap<NodeId, f32>,
}

/// One run of text under AA on what's behind it now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContrastMiss {
    /// Its contrast now (after the dark pass), against the colour actually beneath it.
    pub ratio: f32,
    /// Its contrast as the sender painted it (`Sent`); `ratio` again when none was taken.
    pub sent: f32,
    /// Its visible characters (whitespace excluded).
    pub chars: usize,
    /// Large text: the 3:1 rule applies.
    pub large: bool,
    /// What's beneath it includes a background picture (sampled).
    pub over_image: bool,
    /// Its element's box: x, y, width, height.
    pub rect: [f32; 4],
}

/// A picture drawn dark on a transparent ground that now sits on a dark ground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DarkInk {
    /// x, y, width, height.
    pub rect: [f32; 4],
    /// The dark pass gave it a plate (`dark::PLATE` behind it).
    pub plated: bool,
    /// Its plate, reaching as far past it as `dark::plate_spread` says, would cover other words or
    /// another picture.
    pub crowded: bool,
}

/// What the check measured.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DarkMeasures {
    /// Text runs judged (`MIN_CHARS` or more), and their characters.
    pub runs: usize,
    pub chars: usize,
    /// Every judged run under AA now, in document order.
    pub misses: Vec<ContrastMiss>,
    /// The share of the message's area (0..1) under light blocks (and light picture panels) left
    /// after the dark pass, and the largest block's area.
    pub light_share: f32,
    pub light_largest: f32,
    /// Pictures of dark ink on transparency on a dark ground, in document order.
    pub inks: Vec<DarkInk>,
}

/// Why a message's dark rendering doesn't read well enough.
#[derive(Clone, Debug, PartialEq)]
pub enum DarkProblem {
    /// Words that read worse than sent and under AA (the sender's own dark design: under
    /// `SENDER_DARK_FLOOR`).
    Contrast { runs: usize, worst: f32 },
    /// Light blocks left on the dark page: their share of the message's area, the largest's area.
    LightBlocks { share: f32, largest: f32 },
    /// Dark pictures on transparency that no plate backs, or whose plate is crowded.
    DarkInk { pictures: usize },
    /// Words over a picture the pass can't recolour that no longer read.
    TextOverImage { runs: usize, worst: f32 },
    /// A designed message (a template's backgrounds, brand colours, fixed layout) with no dark
    /// design of its own: it's shown as designed, not recoloured, which read washed out (Ryan,
    /// 2026-12-03: FedEx's purple band over greyed text). Nothing was measured.
    Designed,
}

/// The dark-mode verdict on one message: shown dark, or on light paper, and why.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DarkVerdict {
    /// Shown on light paper.
    pub light: bool,
    /// The mail's own dark design was used: only contrast was judged.
    pub sender_dark: bool,
    /// Every problem found (empty when `light` is false).
    pub problems: Vec<DarkProblem>,
    /// What was measured.
    pub measures: DarkMeasures,
    /// Milliseconds `measure` and `judge` took.
    pub ms: f64,
}

/// `page`: the ground under the sender's design (white for a light design; the reader's dark
/// page for a sender's own dark design).
pub(crate) fn sent(doc: &HtmlDocument, page: [u8; 4]) -> Sent {
    let walked = walk(doc, Rgb::from_u8(page), None);
    Sent { ratios: walked.runs.into_iter().map(|run| (run.id, run.ratio)).collect() }
}

/// Measures the document as the dark pass left it, on the reader's dark page `page`. `area`: the
/// message's width and height; `designed`: a fixed design, not prose mail.
pub(crate) fn measure(doc: &HtmlDocument, sent: &Sent, page: [u8; 4], area: [f32; 2], designed: bool) -> DarkMeasures {
    let base: &BaseDocument = doc;
    let mut grid = Grid::new(area, designed);
    let walked = walk(doc, Rgb::from_u8(page), Some(&mut grid));
    let mut out = DarkMeasures {
        runs: walked.runs.len(),
        chars: walked.runs.iter().map(|run| run.chars).sum(),
        ..Default::default()
    };
    for run in &walked.runs {
        if run.ratio >= if run.large { AA_LARGE } else { AA } {
            continue;
        }
        out.misses.push(ContrastMiss {
            ratio: run.ratio,
            sent: sent.ratios.get(&run.id).copied().unwrap_or(run.ratio),
            chars: run.chars,
            large: run.large,
            over_image: run.over_image,
            rect: run.rect,
        });
    }
    out.light_share = grid.share();
    out.light_largest = grid.largest();
    for ink in &walked.inks {
        out.inks.push(DarkInk {
            rect: ink.rect,
            plated: ink.plated,
            crowded: crowded(base, ink.id, ink.rect, &walked.runs, &walked.imgs),
        });
    }
    out
}

/// The verdict on a designed message with no dark design of its own: light paper, as designed.
pub(crate) fn designed() -> DarkVerdict {
    DarkVerdict { light: true, problems: vec![DarkProblem::Designed], ..DarkVerdict::default() }
}

/// The rules: `measures` of a message (`sender_dark`: its own dark design was used) as a verdict.
/// `ms` is left 0 for the caller.
pub(crate) fn judge(measures: DarkMeasures, sender_dark: bool) -> DarkVerdict {
    let counted: Vec<&ContrastMiss> = measures
        .misses
        .iter()
        .filter(|miss| if sender_dark { miss.ratio < SENDER_DARK_FLOOR } else { miss.ratio < miss.sent - WORSE_BY })
        .collect();
    let mut problems = Vec::new();
    let contrast: Vec<f32> = counted.iter().filter(|miss| sender_dark || !miss.over_image).map(|miss| miss.ratio).collect();
    if contrast.len() >= CONTRAST_RUNS {
        problems.push(DarkProblem::Contrast { runs: contrast.len(), worst: least(&contrast) });
    }
    // Words over a picture can only be judged where the sender's colours are kept: the pass
    // doesn't recolour what a picture shows.
    if !sender_dark {
        if measures.light_share >= LIGHT_SHARE || measures.light_largest >= LIGHT_LARGEST {
            problems.push(DarkProblem::LightBlocks { share: measures.light_share, largest: measures.light_largest });
        }
        let pictures = measures.inks.iter().filter(|ink| !ink.plated || ink.crowded).count();
        if pictures > 0 {
            problems.push(DarkProblem::DarkInk { pictures });
        }
        let over: Vec<f32> = counted.iter().filter(|miss| miss.over_image).map(|miss| miss.ratio).collect();
        if over.len() >= OVER_IMAGE_RUNS {
            problems.push(DarkProblem::TextOverImage { runs: over.len(), worst: least(&over) });
        }
    }
    DarkVerdict { light: !problems.is_empty(), sender_dark, problems, measures, ms: 0.0 }
}

impl std::fmt::Display for DarkVerdict {
    /// One line: "dark" / "dark (own design)" when it stays, else "light: " and each problem,
    /// separated by "; ": "contrast 2.1:1 (3 runs)", "light blocks 22% (largest 84000 px²)",
    /// "dark ink (1 picture)", "text over picture 1.8:1 (2 runs)".
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.light {
            return f.write_str(if self.sender_dark { "dark (own design)" } else { "dark" });
        }
        f.write_str("light: ")?;
        for (i, problem) in self.problems.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            match problem {
                DarkProblem::Contrast { runs, worst } => write!(f, "contrast {worst:.1}:1 ({runs} run{})", plural(*runs))?,
                DarkProblem::LightBlocks { share, largest } => write!(f, "light blocks {:.0}% (largest {largest:.0} px²)", share * 100.0)?,
                DarkProblem::DarkInk { pictures } => write!(f, "dark ink ({pictures} picture{})", plural(*pictures))?,
                DarkProblem::TextOverImage { runs, worst } => write!(f, "text over picture {worst:.1}:1 ({runs} run{})", plural(*runs))?,
                DarkProblem::Designed => f.write_str("designed")?,
            }
        }
        Ok(())
    }
}

/// "s" for more than one ("1 run", "3 runs").
fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The least of some ratios.
fn least(ratios: &[f32]) -> f32 {
    ratios.iter().copied().fold(f32::INFINITY, f32::min)
}

/// A box in document coordinates: x, y, width, height.
fn rect(rects: &crate::Rects<'_>, id: NodeId) -> Option<[f32; 4]> {
    rects.get(id).map(|r| r.map(|v| v as f32))
}

/// `c` at `alpha` over `under`.
fn over(c: Rgb, alpha: f32, under: Rgb) -> Rgb {
    let a = alpha.clamp(0.0, 1.0);
    Rgb([c.0[0] * a + under.0[0] * (1.0 - a), c.0[1] * a + under.0[1] * (1.0 - a), c.0[2] * a + under.0[2] * (1.0 - a)])
}

/// The mean of some colours; None with none.
fn mean(colours: &[Rgb]) -> Option<Rgb> {
    let n = colours.len() as f32;
    if n == 0.0 {
        return None;
    }
    let mut sum = [0.0; 3];
    for c in colours {
        for (s, v) in sum.iter_mut().zip(c.0) {
            *s += v;
        }
    }
    Some(Rgb(sum.map(|s| s / n)))
}

/// A resolved CSS length ("16px") as a number; `default` when it isn't one.
fn px(css: &str, default: f32) -> f32 {
    css.trim().strip_suffix("px").and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// `dark::PLATE` as a colour (a hex string there; resolved styles read as `rgb()`).
fn plate() -> Rgb {
    let v = u32::from_str_radix(PLATE.trim_start_matches('#'), 16).unwrap_or_default();
    let [_, r, g, b] = v.to_be_bytes();
    Rgb::from_u8([r, g, b, 255])
}

/// One run of text the walk judged.
struct Run {
    id: NodeId,
    ratio: f32,
    chars: usize,
    large: bool,
    over_image: bool,
    rect: [f32; 4],
    /// Where its glyphs are: `rect` less its padding, and half the line's leading above its
    /// first line and below its last (a plate that reaches only those didn't touch a letter).
    glyphs: [f32; 4],
}

/// A picture drawn dark on transparency, before its plate's crowding is known.
struct Ink {
    id: NodeId,
    rect: [f32; 4],
    plated: bool,
}

/// What one walk finds, in document order.
#[derive(Default)]
struct Walked {
    runs: Vec<Run>,
    inks: Vec<Ink>,
    /// Every `<img>` with a box of its own, for the crowding check.
    imgs: Vec<(NodeId, [f32; 4])>,
}

/// The message's area on a coarse grid of light cells, painted in the walk's order (pre-order is
/// paint order here: a box or picture covers what it lies over).
struct Grid {
    /// The message's width and height.
    area: [f32; 2],
    /// The cell's size in CSS px (grown past `LIGHT_CELL` when the grid would be too big).
    cell: f32,
    cols: usize,
    rows: usize,
    /// Light cells, row-major from the top.
    lit: Vec<bool>,
    /// Light picture panels count (a designed message's); in prose, a photo or a screenshot is
    /// the message's content, light or not (real mail: a reply with a full-width photo).
    light_pictures: bool,
}

impl Grid {
    /// A grid over `area` with `LIGHT_CELL` cells, grown until it holds at most `MAX_CELLS`.
    fn new(area: [f32; 2], light_pictures: bool) -> Grid {
        let (w, h) = (area[0].max(0.0), area[1].max(0.0));
        let mut cell = LIGHT_CELL;
        let mut cols = (w / cell).ceil();
        let mut rows = (h / cell).ceil();
        while cols * rows > MAX_CELLS as f32 {
            cell *= 1.1;
            cols = (w / cell).ceil();
            rows = (h / cell).ceil();
        }
        let (cols, rows) = (cols.max(0.0) as usize, rows.max(0.0) as usize);
        Grid { area, cell, cols, rows, lit: vec![false; cols.saturating_mul(rows)], light_pictures }
    }

    /// The share of the grid's cells that are light.
    fn share(&self) -> f32 {
        if self.lit.is_empty() {
            return 0.0;
        }
        self.lit.iter().filter(|lit| **lit).count() as f32 / self.lit.len() as f32
    }

    /// Sets the cells whose centres lie in `rect`.
    fn paint(&mut self, rect: [f32; 4], light: bool) {
        if self.lit.is_empty() || rect[2] <= 0.0 || rect[3] <= 0.0 {
            return;
        }
        let x0 = (((rect[0] / self.cell) - 0.5).ceil().max(0.0) as usize).min(self.cols);
        let x1 = ((((rect[0] + rect[2]) / self.cell) - 0.5).ceil().max(0.0) as usize).min(self.cols);
        let y0 = (((rect[1] / self.cell) - 0.5).ceil().max(0.0) as usize).min(self.rows);
        let y1 = ((((rect[1] + rect[3]) / self.cell) - 0.5).ceil().max(0.0) as usize).min(self.rows);
        for y in y0..y1 {
            for x in x0..x1 {
                self.lit[y * self.cols + x] = light;
            }
        }
    }

    /// The area of the largest light component that holds a core cell: one whose whole
    /// `LIGHT_CORE` neighbourhood is light. Components without one (a thin frame, a rule, a side
    /// band) are glare, not blocks; 0 with none.
    fn largest(&self) -> f32 {
        if self.lit.is_empty() {
            return 0.0;
        }
        let r = (LIGHT_CORE / self.cell).ceil() as isize;
        let mut seen = vec![false; self.lit.len()];
        let mut stack = Vec::new();
        let mut largest = 0usize;
        for (start, &lit) in self.lit.iter().enumerate() {
            if !lit || seen[start] {
                continue;
            }
            let mut size = 0usize;
            let mut core = false;
            seen[start] = true;
            stack.push(start);
            while let Some(at) = stack.pop() {
                size += 1;
                core |= self.core(at, r);
                let (x, y) = (at % self.cols, at / self.cols);
                for (nx, ny) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                    if nx < self.cols && ny < self.rows {
                        let n = ny * self.cols + nx;
                        if self.lit[n] && !seen[n] {
                            seen[n] = true;
                            stack.push(n);
                        }
                    }
                }
            }
            if core {
                largest = largest.max(size);
            }
        }
        largest as f32 * self.cell * self.cell
    }

    /// Whether every cell within `r` of `at` is light (the grid's edge counts as not light).
    fn core(&self, at: usize, r: isize) -> bool {
        let (x, y) = ((at % self.cols) as isize, (at / self.cols) as isize);
        for dy in -r..=r {
            for dx in -r..=r {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= self.cols as isize || ny >= self.rows as isize {
                    return false;
                }
                if !self.lit[ny as usize * self.cols + nx as usize] {
                    return false;
                }
            }
        }
        true
    }
}

/// The nearest background picture in effect, and the ground behind it.
#[derive(Clone, Copy)]
struct Picture<'a> {
    width: u32,
    height: u32,
    data: &'a [u8],
    rect: [f32; 4],
    ground: Rgb,
}

impl Picture<'_> {
    /// The mean of the picture under `run` (at most 32 by 32 pixels), each composited over the
    /// ground behind the picture.
    fn sample(&self, run: [f32; 4]) -> Rgb {
        let [px, py, pw, ph] = self.rect;
        let iw = self.width as usize;
        let ih = (self.height as usize).min(self.data.len() / 4 / iw.max(1));
        if iw == 0 || ih == 0 || pw <= 0.0 || ph <= 0.0 {
            return self.ground;
        }
        let frac = |v: f32, origin: f32, size: f32| ((v - origin) / size).clamp(0.0, 1.0);
        let x0 = frac(run[0], px, pw);
        let x1 = frac(run[0] + run[2], px, pw);
        let y0 = frac(run[1], py, ph);
        let y1 = frac(run[1] + run[3], py, ph);
        let sx0 = ((x0 * iw as f32) as usize).min(iw - 1);
        let sx1 = (((x1 * iw as f32).ceil() as usize).max(sx0 + 1)).min(iw);
        let sy0 = ((y0 * ih as f32) as usize).min(ih - 1);
        let sy1 = (((y1 * ih as f32).ceil() as usize).max(sy0 + 1)).min(ih);
        let (step_x, step_y) = ((sx1 - sx0).div_ceil(32).max(1), (sy1 - sy0).div_ceil(32).max(1));
        let mut sum = [0.0; 3];
        let mut n = 0usize;
        for y in (sy0..sy1).step_by(step_y) {
            for x in (sx0..sx1).step_by(step_x) {
                let at = (y * iw + x) * 4;
                let Some(p) = self.data.get(at..at + 4) else { continue };
                let a = f32::from(p[3]) / 255.0;
                let c = Rgb::from_u8([p[0], p[1], p[2], 255]);
                for ((s, v), g) in sum.iter_mut().zip(c.0).zip(self.ground.0) {
                    *s += v * a + g * (1.0 - a);
                }
                n += 1;
            }
        }
        if n == 0 {
            return self.ground;
        }
        Rgb(sum.map(|s| s / n as f32))
    }
}

/// Walks the laid-out document top-down once from the page's ground, judging its text runs and,
/// with `grid` (measure's), painting the light grid and collecting what the picture checks need.
fn walk(doc: &HtmlDocument, page: Rgb, mut grid: Option<&mut Grid>) -> Walked {
    let base: &BaseDocument = doc;
    let rects = crate::Rects::of(base);
    let mut walked = Walked::default();
    let Some(root) = base.try_root_element() else { return walked };
    // (element, the ground behind it now, the nearest background picture in effect)
    let mut stack: Vec<(NodeId, Rgb, Option<Picture>)> = vec![(root.id, page, None)];
    let mut seen = 0;
    while let Some((id, behind, picture)) = stack.pop() {
        if seen >= MAX_ELEMENTS {
            break;
        }
        seen += 1;
        let Some(node) = base.get_node(id) else { continue };
        let Some(el) = node.element_data() else { continue };
        if node.primary_styles().is_none() {
            continue;
        }
        let tag: &str = &el.name.local;
        if matches!(tag, "head" | "style" | "script" | "title" | "template") {
            continue;
        }
        if base.resolved_style_value(id, "visibility") == "hidden"
            || base.resolved_style_value(id, "opacity").trim().parse::<f32>().is_ok_and(|o| o == 0.0)
        {
            continue;
        }
        let image = base.resolved_style_value(id, "background-image");
        let colour = parse(&base.resolved_style_value(id, "background-color"));
        if tag == "img" {
            if grid.is_some()
                && node.final_layout().size.width > 0.0
                && node.final_layout().size.height > 0.0
                && let Some(r) = rect(&rects, id)
            {
                // A picture that isn't shown (pending or blocked) covers nothing a plate could crowd.
                let shown = el.attr(markup5ever::LocalName::from("data-inbox-pending-img")).is_none()
                    && el.attr(markup5ever::LocalName::from("data-inbox-blocked-img")).is_none();
                if shown {
                    walked.imgs.push((id, r));
                }
                if let Some(grid) = grid.as_deref_mut()
                    && shown
                    && let Some(img) = el.raster_image_data()
                {
                    let light = grid.light_pictures && light_picture(img, r[2], grid.area[0]);
                    grid.paint(r, light);
                }
                if grid.is_some()
                    && let Some(found) = ink(base, id, el, behind, r)
                {
                    walked.inks.push(found);
                }
            }
            continue;
        }
        let (bg, alpha) = colour.unwrap_or((Rgb([0.0; 3]), 0.0));
        let mut ground = if alpha > 0.0 { over(bg, alpha, behind) } else { behind };
        // A gradient with no picture is a flat wash: its average colour is the ground.
        let wash = if image.contains("gradient(") && !image.contains("url(") {
            gradient_stops(&image).and_then(|stops| mean(&stops))
        } else {
            None
        };
        if let Some(wash) = wash {
            ground = wash;
        }
        let box_rect = rect(&rects, id);
        // Its own opaque background (a colour or a gradient wash) is what the area shows there,
        // light or dark; what it covers no longer counts.
        let own = wash.or_else(|| (alpha >= 0.5).then(|| over(bg, alpha, behind)));
        if let Some(own) = own
            && let Some(r) = box_rect
            && let Some(grid) = grid.as_deref_mut()
        {
            grid.paint(r, own.luminance() >= LIGHT_LUMINANCE);
        }
        let mut picture = picture;
        let decoded = el.background_images.iter().flatten().find_map(|r| match &r.image {
            ImageData::Raster(raster) => Some(raster),
            _ => None,
        });
        if image.contains("url(")
            && let Some(raster) = decoded
            && let Some(r) = box_rect.filter(|r| r[2] > 0.0 && r[3] > 0.0)
            && raster.width > 0
            && raster.height > 0
        {
            picture = Some(Picture { width: raster.width, height: raster.height, data: raster.data.as_ref(), rect: r, ground });
        } else if alpha >= 0.5 {
            // Its own opaque colour covers any picture behind it.
            picture = None;
        }
        if let Some(found) = run(base, id, node, ground, picture.as_ref(), box_rect) {
            walked.runs.push(found);
        }
        for &child in node.children.iter().rev() {
            if base.get_node(child).is_some_and(|n| n.element_data().is_some()) {
                stack.push((child, ground, picture));
            }
        }
    }
    walked
}

/// The element's own words, when they are a run worth judging: enough of them, in a box, in ink
/// that can be seen, in type at least 6 px.
fn run(base: &BaseDocument, id: NodeId, node: &blitz_dom::Node, ground: Rgb, picture: Option<&Picture>, rect: Option<[f32; 4]>) -> Option<Run> {
    let chars: usize = node
        .children
        .iter()
        .filter_map(|&c| base.get_node(c).and_then(|n| n.text_data()))
        .map(|t| t.content.chars().filter(|c| !c.is_whitespace()).count())
        .sum();
    if chars < MIN_CHARS {
        return None;
    }
    let r = rect?;
    if r[2] <= 0.0 || r[3] <= 0.0 {
        return None;
    }
    let (ink, alpha) = parse(&base.resolved_style_value(id, "-webkit-text-fill-color")).or_else(|| parse(&base.resolved_style_value(id, "color")))?;
    if alpha < 0.1 {
        return None;
    }
    let size = px(&base.resolved_style_value(id, "font-size"), 16.0);
    if size < 6.0 {
        return None;
    }
    let weight = base.resolved_style_value(id, "font-weight").trim().parse::<f32>().unwrap_or(400.0);
    let line = line_height(&base.resolved_style_value(id, "line-height"), size);
    let half_leading = ((line - size) / 2.0).max(0.0);
    let pad = |side: &str| px(&base.resolved_style_value(id, &format!("padding-{side}")), 0.0).max(0.0);
    let (left, top) = (pad("left"), pad("top") + half_leading);
    let glyphs = [r[0] + left, r[1] + top, (r[2] - left - pad("right")).max(0.0), (r[3] - top - pad("bottom") - half_leading).max(0.0)];
    let (ground, over_image) = picture.map_or((ground, false), |p| (p.sample(r), true));
    Some(Run { id, ratio: contrast(over(ink, alpha, ground), ground), chars, large: size >= 24.0 || (size >= 18.66 && weight >= 700.0), over_image, rect: r, glyphs })
}

/// A picture drawn dark on transparency, as `dark::dark_logo` sees one, on a dark ground.
fn ink(base: &BaseDocument, id: NodeId, el: &blitz_dom::ElementData, ground: Rgb, rect: [f32; 4]) -> Option<Ink> {
    if el.attr(markup5ever::LocalName::from("data-inbox-pending-img")).is_some() || el.attr(markup5ever::LocalName::from("data-inbox-blocked-img")).is_some() {
        return None;
    }
    let img = el.raster_image_data()?;
    let data: &[u8] = img.data.as_ref();
    let pixels = data.len() / 4;
    if pixels == 0 {
        return None;
    }
    let step = (pixels / 20_000).max(1);
    let (mut clear, mut solid, mut lum) = (0usize, 0usize, 0.0f32);
    for p in data.as_chunks::<4>().0.iter().step_by(step) {
        if p[3] < 40 {
            clear += 1;
        } else if p[3] > 200 {
            solid += 1;
            lum += Rgb::from_u8([p[0], p[1], p[2], 255]).luminance();
        }
    }
    let sampled = pixels.div_ceil(step);
    if solid == 0 || solid * 30 < sampled || (clear as f32 / sampled as f32) < INK_CLEAR {
        return None;
    }
    if lum / solid as f32 >= INK_LUMINANCE || ground.luminance() >= INK_GROUND {
        return None;
    }
    let plated = parse(&base.resolved_style_value(id, "background-color")).is_some_and(|(c, a)| a >= 0.5 && c == plate());
    Some(Ink { id, rect, plated })
}

/// Whether the plate behind `img` would reach other words' glyphs or another picture. A run's
/// rect includes half the line's leading above and below, which no letter reaches.
fn crowded(base: &BaseDocument, img: NodeId, rect: [f32; 4], runs: &[Run], imgs: &[(NodeId, [f32; 4])]) -> bool {
    // As far as the dark pass's plate reaches past the picture (`dark::plate_spread`).
    let pad = base.get_node(img).map_or(PLATE_PAD, plate_spread);
    let plate = [rect[0] - pad, rect[1] - pad, rect[2] + 2.0 * pad, rect[3] + 2.0 * pad];
    let hits = |other: &[f32; 4]| {
        (plate[0] + plate[2]).min(other[0] + other[2]) - plate[0].max(other[0]) > 1.0
            && (plate[1] + plate[3]).min(other[1] + other[3]) - plate[1].max(other[1]) > 1.0
    };
    runs.iter().any(|run| hits(&run.glyphs) && !contains(base, run.id, img))
        || imgs.iter().any(|&(id, r)| id != img && hits(&r) && !contains(base, id, img) && !contains(base, img, id))
}

/// Whether `above` is `id` or an ancestor of it.
fn contains(base: &BaseDocument, above: NodeId, id: NodeId) -> bool {
    let mut at = Some(id);
    while let Some(n) = at {
        if n == above {
            return true;
        }
        at = base.get_node(n).and_then(|node| node.parent);
    }
    false
}

/// A resolved `line-height` in px: "normal" and anything unparseable are 1.2 times the font
/// size, a unitless number is a multiple of it.
fn line_height(css: &str, font: f32) -> f32 {
    let css = css.trim();
    if let Some(px) = css.strip_suffix("px") {
        return px.trim().parse().unwrap_or(font * 1.2);
    }
    css.parse::<f32>().map(|n| n * font).unwrap_or(font * 1.2)
}

/// Whether a picture is a light panel: as wide as the design and with light left and right edges
/// (a promo built of full-width image panels on a flat page, not an illustration inset in it).
fn light_picture(img: &RasterImageData, width: f32, area_width: f32) -> bool {
    if width < LIGHT_PICTURE_WIDTH * area_width {
        return false;
    }
    let data: &[u8] = img.data.as_ref();
    let w = img.width as usize;
    let h = (img.height as usize).min(data.len() / 4 / w.max(1));
    if w == 0 || h == 0 {
        return false;
    }
    let step = h.div_ceil(256).max(1);
    let (mut edge, mut light) = (0usize, 0usize);
    for x in [0, w - 1] {
        for y in (0..h).step_by(step) {
            let at = (y * w + x) * 4;
            let Some(p) = data.get(at..at + 4) else { continue };
            edge += 1;
            if light_pixel(p) {
                light += 1;
            }
        }
    }
    edge > 0 && (light as f32 / edge as f32) >= LIGHT_PICTURE_EDGE
}

/// A near-opaque light pixel.
fn light_pixel(p: &[u8]) -> bool {
    p[3] > 200 && Rgb::from_u8([p[0], p[1], p[2], 255]).luminance() >= LIGHT_PICTURE_LUMINANCE
}
