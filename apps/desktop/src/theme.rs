//! The app's tokens: one set of colours for every layout (greys on one page, one accent),
//! rune-kit's palette kit derived from them, the shared type roles and the geometry the layouts
//! share. Each layout's own row type lives with its rows (`parts::rows`); `docs/style.md` has
//! the reasoning behind each number.
//!
//! The design system is two modules ("Detent × Strata" in docs/style.md). `depth` is the window's
//! four tonal tiers (canvas, tray, float, sheet), their edges, shadows and concentric corners.
//! `craft` is what a control is made of on any tier: a well cut into its ground for what's typed
//! or what slides, a key standing a step off it for what's pressed, and the 4% give of a press.
//!
//! The person's appearance (theme, mode, accent, and the system's Increase Contrast) is a
//! [`Look`]. The view sets it once per run with [`begin`], and every part reads its colours from
//! [`ink`]; memos that cache drawn parts key on [`look`] so a change redraws them (the look also
//! carries the day and the clock's settings, so a list's dates redraw at midnight).
//!
//! A built-in theme ([`Theme`]: OpenCode, the default, Soft, Avec, and T3 Code) sets the
//! surfaces, the greys and its own accent's tuning for light and dark ([`tones`]); everything else
//! is derived the same way for each. A person's theme file (`crate::themes`, docs/themes.md)
//! extends one and sets any of the [`Ink`] tokens by name: page, sidebar and raised feed the
//! derivation, the rest replace the derived colour.
//!
//! Contrast targets, in both built-ins, on the page in light and dark and on every fill text sits on (rows
//! under the cursor, the sidebar, raised sheets, chips): text and body at least 7:1, muted and
//! faint 4.5:1 (faint never the only way to read something a person must act on), the accent 4.5:1 as
//! text and 3:1 as a dot on any row fill. Row fills step clearly by lightness: hover, the open
//! conversation's row, the cursor's. Increase Contrast darkens text and greys a step further,
//! doubles hairlines and deepens the fills.

use std::cell::Cell;

use inbox_core::themes::Token;
use inbox_core::{Accent, LocalClock, Theme, ThemeId};
use rune::{Color, Cx, El, TextStyle, el, oklch, oklcha, row, text};
use rune_kit::{Kit, PaletteFocus, PaletteSeed};

/// The theme a look draws in: a built-in, or a person's theme over the built-in it extends (its
/// place among the loaded files and that load's generation, so a changed file redraws).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ThemeRef {
    pub base: Theme,
    pub user: Option<(u32, u32)>,
}

impl ThemeRef {
    pub const fn built_in(base: Theme) -> ThemeRef {
        ThemeRef { base, user: None }
    }
}

/// How the app looks right now: light or dark, its theme and accent, whether the system
/// asks for more contrast, and the dates' day and settings (`dates`) so memos of drawn dates
/// redraw when they read differently.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Look {
    pub dark: bool,
    pub theme: ThemeRef,
    pub accent: Accent,
    /// The system's Increase Contrast (macOS Accessibility › Display).
    pub contrast: bool,
    /// The clock's local day and the zone and hour settings' generation.
    pub dates: (i64, u64),
}

thread_local! {
    static LOOK: Cell<Look> = const { Cell::new(Look { dark: false, theme: ThemeRef::built_in(Theme::OpenCode), accent: Accent::Blue, contrast: false, dates: (0, 0) }) };
}

/// Sets the look the parts draw in; the view calls it before building anything.
pub fn set(look: Look) {
    LOOK.with(|l| l.set(look));
}

/// The look for this run of the view, set for the parts: the person's mode, theme and accent,
/// the system's Increase Contrast, and the day the list's dates are read on (`clock`). Headless
/// runs reduce motion with `INBOX_REDUCE_MOTION=1` (Rune reads the system's Reduce Motion in a
/// window, and has no switch for it in captures).
pub fn begin<S>(cx: &mut Cx<S>, dark: bool, theme: &ThemeId, accent: Accent, clock: &LocalClock) -> Look {
    if reduce_motion_switch() {
        cx.reduced_motion(true);
    }
    let look = Look { dark, theme: crate::themes::resolve(theme), accent, contrast: cx.system_increased_contrast(), dates: (clock.today(), inbox_core::time::generation()) };
    set(look);
    // Whether the window is short for the composer (73), read in every view so key handlers and
    // the first reveal of a reply know it before any composer has been drawn (96).
    let _ = crate::parts::compose::short();
    look
}

/// Applies the combined Reduce Motion preference (`setting` OR OS accessibility Reduce Motion
/// OR headless `INBOX_REDUCE_MOTION=1`) to Rune's commit context and returns the resolved state.
pub fn apply_reduce_motion<S>(cx: &mut Cx<S>, setting: bool) -> bool {
    let reduced = setting || cx.system_reduced_motion() || reduce_motion_switch();
    cx.reduced_motion(reduced);
    reduced
}

fn reduce_motion_switch() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| rune::tooling::headless_run().is_some() && std::env::var_os("INBOX_REDUCE_MOTION").is_some_and(|v| v == "1"))
}

/// The current look, for memo keys.
pub fn look() -> Look {
    LOOK.with(Cell::get)
}

/// The colours for one appearance. Greys carry the hierarchy; the accent marks only unread,
/// keyboard focus and text selection.
#[derive(Clone, Copy, Debug)]
pub struct Ink {
    /// Tier 0, the window's own ground: the frame the tray is set into, with the band on it.
    pub canvas: Color,
    /// Tier 1, the tray: the page every list and conversation sits on, inset in the canvas.
    pub page: Color,
    /// Tier 2, what floats over the tray and takes no keys: the bar at the foot, a notice.
    pub float: Color,
    /// The tray's own hairline against the canvas.
    pub tray_edge: Color,
    /// The light a raised surface's top edge catches: one inner hairline, never a glow.
    pub specular: Color,
    /// A well's floor: laid over whatever ground it's cut into (canvas, tray or sheet), so one
    /// token is a step under each (`craft::well`).
    pub well: Color,
    /// A well's rim.
    pub well_edge: Color,
    /// The right column's ground: a step off the page.
    pub sidebar: Color,
    /// Overlays (menus, settings, the notice): lighter than the page in dark mode too.
    pub raised: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    /// Message text, a touch softer than `text` in dark mode.
    pub body: Color,
    pub rule: Color,
    /// A raised surface's hairline edge.
    pub edge: Color,
    pub hover: Color,
    /// The cursor's row while keys act elsewhere.
    pub selected: Color,
    /// The mail list's cursor row while keys act on the list: its one sign (no bar), so a clear
    /// step past `selected`.
    pub list_cursor: Color,
    /// The cursor's row while keys act on the list.
    pub cursor: Color,
    /// The conversation shown in the reader, in the list beside it: a clear step past hover.
    pub selection: Color,
    pub pressed: Color,
    /// Keycaps and account chips.
    pub chip: Color,
    /// An open bundle's tray.
    pub tray: Color,
    /// Initials avatars and bundle marks.
    pub avatar: Color,
    pub avatar_text: Color,
    pub accent: Color,
    /// A theme file's `track`: it sets the wells' floor (`well`) where a file names it.
    pub track: Color,
    /// A key's face (`craft::key`): the chosen split, a segmented control's chosen cell, a strong
    /// button. A step over every tier it stands on, with `chosen_edge` round it.
    pub chosen: Color,
    pub chosen_edge: Color,
    /// The one solid action of a surface (Send, Add your mail): ink with the page's colour on it
    /// in light; in dark a raised surface with full-ink label, never a white slab (100).
    pub primary: Color,
    pub on_primary: Color,
    pub primary_edge: Color,
}

/// One mode of a built-in: its surfaces and greys as oklch (lightness, chroma, hue), and its accent.
#[derive(Clone, Copy, Debug)]
struct Tones {
    /// Tier 0: the window's ground round the tray.
    canvas: (f32, f32, f32),
    /// Tier 2: what floats over the tray.
    float: (f32, f32, f32),
    page: (f32, f32, f32),
    /// The right column's ground (and the drawer's).
    sidebar: (f32, f32, f32),
    /// Overlays: menus, Settings, the notice.
    raised: (f32, f32, f32),
    /// The greys' chroma and hue, so they sit on the page.
    grey: (f32, f32),
    text: f32,
    body: f32,
    muted: f32,
    faint: f32,
    /// What row fills, hairlines and chips are made of, laid over their ground at the alphas in
    /// [`palette`]: ink in light, white in dark.
    over: (f32, f32, f32),
    /// The tuning of the accent the theme comes with.
    own: (f32, f32, f32),
    /// How far any other accent's lightness moves on these grounds to hold its contrast.
    shift: f32,
    /// Optional theme-specific solid CTA (`primary`, `on_primary`) in oklch. Themes that leave
    /// this `None` keep neutral derived CTAs.
    primary: Option<((f32, f32, f32), (f32, f32, f32))>,
    /// When true (in normal contrast), adopts Avec's quiet borderless dark chrome: seamless outer
    /// shell with no tray hairline, whisper-thin row dividers, softer `#222120`-range pills/buttons
    /// without specular glare, and restrained hover/cursor steps. Increase Contrast restores full
    /// edges and contrast automatically.
    quiet_chrome: bool,
    /// When true, renders the main mail pane flush to the top, right, and bottom window edges
    /// (zero outer floating-tray gutter) with square corners (`[0.0; 4]`) forming a crisp 90°
    /// vertical seam where it meets the elevated left sidebar (`Theme::T3Code`). Existing themes
    /// keep `false` and stay pixel-identical.
    flush_canvas: bool,
}

/// Whether `theme` uses flush-canvas chrome (zero outer gutter on top/right/bottom + crisp square
/// vertical seam against the elevated left sidebar).
pub fn flush_canvas_of(theme: Theme) -> bool {
    tones(theme, false).flush_canvas
}

/// A built-in's tones in a mode. Each meets the module's contrast targets on every ground (the
/// themes kit's design.py models these numbers; the app's own trees confirm them).
fn tones(theme: Theme, dark: bool) -> Tones {
    let t = |[canvas, float]: [(f32, f32, f32); 2], page, sidebar, raised, grey, [text, body, muted, faint]: [f32; 4], over, own, shift, primary, quiet_chrome, flush_canvas| Tones {
        canvas,
        float,
        page,
        sidebar,
        raised,
        grey,
        text,
        body,
        muted,
        faint,
        over,
        own,
        shift,
        primary,
        quiet_chrome,
        flush_canvas,
    };
    match (theme, dark) {
        // OpenCode's desktop theme (oc-2), in four tiers: a #eeeeee canvas, the page a hair under
        // white, floats and sheets white, #161616 ink, its blue-600 (#2f5ae8); in dark the #161616
        // page in a deeper #0a0a0a canvas, floats and sheets a step up each, #a2bcff. Its faint
        // grey (#808080) is raised to 4.5:1 on every fill words sit on.
        (Theme::OpenCode, false) => t([(0.951, 0.0, 0.0), (1.0, 0.0, 0.0)], (0.992, 0.0, 0.0), (0.985, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 0.0), [0.2, 0.2, 0.47, 0.495], (0.16, 0.0, 0.0), (0.53, 0.22, 266.0), -0.015, None, false, false),
        (Theme::OpenCode, true) => t([(0.138, 0.0, 0.0), (0.245, 0.0, 0.0)], (0.2, 0.0, 0.0), (0.145, 0.0, 0.0), (0.265, 0.0, 0.0), (0.0, 0.0), [0.965, 0.93, 0.78, 0.72], (1.0, 0.0, 0.0), (0.80, 0.10, 268.0), 0.02, None, false, false),
        // T3 Soft (https://t3themes.com/themes/t3-soft/): soft neutral surfaces — light canvas
        // oklch(0.973 0 0), page oklch(0.988 0 0), sidebar oklch(0.952 0 0), soft slate-zinc ink
        // oklch(0.274 0.0055 286) and royal cobalt accent/CTA oklch(0.488 0.218 264.1); dark soft
        // matte canvas oklch(0.191 0 0), page oklch(0.222 0 0), sidebar oklch(0.226 0 0), crisp
        // oklch(0.970 0 0) text, readable blue accent oklch(0.704 0.158 253.6) and cobalt CTA.
        (Theme::Soft, false) => t(
            [(0.973, 0.0, 0.0), (0.996, 0.0, 0.0)],
            (0.988, 0.0, 0.0),
            (0.952, 0.0, 0.0),
            (1.0, 0.0, 0.0),
            (0.0055, 286.0),
            [0.274, 0.274, 0.465, 0.488],
            (0.274, 0.006, 286.0),
            (0.488, 0.218, 264.1),
            -0.015,
            Some(((0.488, 0.218, 264.1), (1.0, 0.0, 0.0))),
            false,
            false,
        ),
        (Theme::Soft, true) => t(
            [(0.191, 0.0, 0.0), (0.260, 0.0, 0.0)],
            (0.222, 0.0, 0.0),
            (0.226, 0.0, 0.0),
            (0.285, 0.0, 0.0),
            (0.0, 0.0),
            [0.970, 0.935, 0.790, 0.750],
            (1.0, 0.0, 0.0),
            (0.704, 0.158, 253.6),
            0.03,
            Some(((0.531, 0.192, 264.1), (1.0, 0.0, 0.0))),
            false,
            false,
        ),
        // Avec (measured in Display P3 -> sRGB from BetterShot + /Applications/Avec.app):
        // seamless #0A0A0A shell + borderless #181716 warm obsidian tray + quiet #222120 pills &
        // buttons + whisper #262523 hairlines + #E6E4D9 bone ink + deep cobalt accent (hue 252.3°),
        // paired with crisp #F3F3F1 / #FFFFFF warm stone light mode and #1263B8 cobalt.
        (Theme::Avec, false) => t(
            [(0.964, 0.003, 106.4), (1.0, 0.0, 0.0)],
            (1.0, 0.0, 0.0),
            (0.964, 0.003, 106.4),
            (1.0, 0.0, 0.0),
            (0.004, 95.0),
            [0.191, 0.285, 0.475, 0.495],
            (0.18, 0.003, 95.0),
            (0.503, 0.153, 254.5),
            -0.015,
            None,
            true,
            false,
        ),
        (Theme::Avec, true) => t(
            [(0.145, 0.0, 0.0), (0.232, 0.002, 67.7)],
            (0.205, 0.0025, 67.7),
            (0.145, 0.0, 0.0),
            (0.249, 0.0024, 67.7),
            (0.013, 98.3),
            [0.917, 0.862, 0.750, 0.710],
            (1.0, 0.0, 0.0),
            (0.615, 0.158, 252.3),
            0.02,
            None,
            true,
            false,
        ),
        // T3 Code (sampled directly from the Aplos flush-canvas mockup):
        // Dark mode inverts sidebar-vs-canvas depth — elevated #303030 neutral sidebar meeting a
        // flush #161616 deep mail canvas along a crisp 90° vertical seam, #303030 active tab/row
        // fills, crisp #F3F3F3/#B7B7B7/#A4A4A4 ink hierarchy, and cool slate-blue accent.
        // Light mode pairs an elevated #EBEBED macOS-neutral sidebar with a flush #FFFFFF paper
        // canvas using the same square vertical seam and zero outer gutter.
        (Theme::T3Code, false) => t(
            [(0.940, 0.002, 265.0), (1.0, 0.0, 0.0)],
            (1.0, 0.0, 0.0),
            (0.940, 0.002, 265.0),
            (1.0, 0.0, 0.0),
            (0.003, 265.0),
            [0.195, 0.215, 0.455, 0.475],
            (0.16, 0.003, 265.0),
            (0.51, 0.18, 258.0),
            -0.015,
            None,
            false,
            true,
        ),
        (Theme::T3Code, true) => t(
            [(0.309, 0.0, 0.0), (0.255, 0.0, 0.0)],
            (0.200, 0.0, 0.0),
            (0.309, 0.0, 0.0),
            (0.275, 0.0, 0.0),
            (0.0, 0.0),
            [0.965, 0.930, 0.840, 0.775],
            (1.0, 0.0, 0.0),
            (0.78, 0.12, 258.0),
            0.02,
            None,
            false,
            true,
        ),
    }
}

/// An accent, tuned for each mode: deep enough to read as text (links, "2 unread") at 4.5:1 on
/// the light page and to hold 3:1 as the unread dot on any row fill; light enough to
/// glow a little on a dark one; at about the same visual weight across hues. In the current
/// look's theme, which tunes its own accent (a theme file may set it) and moves the others to
/// suit its grounds.
pub fn accent(accent: Accent, dark: bool) -> Color {
    accent_in(look().theme, accent, dark)
}

/// [`accent`] in a given theme.
pub fn accent_in(theme: ThemeRef, accent: Accent, dark: bool) -> Color {
    if let Some(c) = crate::themes::with_user(theme, |u| if accent == u.accent { u.tokens(dark).get(&Token::Accent).copied() } else { None }).flatten() {
        return c;
    }
    let (l, c, h) = accent_lch(theme.base, accent, dark);
    oklch(l, c, h)
}

fn accent_lch(theme: Theme, accent: Accent, dark: bool) -> (f32, f32, f32) {
    let t = tones(theme, dark);
    if accent == theme.accent() {
        return t.own;
    }
    let (l, c, h) = base_accent(accent, dark);
    ((l + t.shift).clamp(0.2, 0.92), c, h)
}

fn base_accent(accent: Accent, dark: bool) -> (f32, f32, f32) {
    match (accent, dark) {
        (Accent::Indigo, false) => (0.515, 0.15, 268.0),
        (Accent::Indigo, true) => (0.72, 0.12, 268.0),
        (Accent::Blue, false) => (0.51, 0.134, 247.0),
        (Accent::Blue, true) => (0.73, 0.13, 245.0),
        (Accent::Teal, false) => (0.50, 0.085, 196.0),
        (Accent::Teal, true) => (0.75, 0.10, 192.0),
        (Accent::Green, false) => (0.495, 0.125, 150.0),
        (Accent::Green, true) => (0.75, 0.14, 150.0),
        (Accent::Amber, false) => (0.515, 0.115, 62.0),
        (Accent::Amber, true) => (0.80, 0.135, 74.0),
        // Detent's signal vermilion: #bf3b0a and #fb864d on the OpenCode theme's grounds.
        (Accent::Vermilion, false) => (0.545, 0.175, 38.0),
        (Accent::Vermilion, true) => (0.72, 0.16, 45.0),
        (Accent::Rose, false) => (0.53, 0.178, 8.0),
        (Accent::Rose, true) => (0.73, 0.14, 5.0),
        (Accent::Violet, false) => (0.525, 0.17, 302.0),
        (Accent::Violet, true) => (0.73, 0.14, 302.0),
        (Accent::Ink, false) => (0.30, 0.005, 285.0),
        (Accent::Ink, true) => (0.88, 0.004, 285.0),
    }
}

/// The page colour in a mode, in the current look's theme.
pub fn page(dark: bool) -> Color {
    palette(Look { dark, ..look() }).page
}

/// A colour as oklch (lightness, chroma, hue), for a theme file's page to feed the derivation.
fn lch_of(c: Color) -> (f32, f32, f32) {
    let [l, a, b, _] = c.to_oklab();
    let chroma = (a * a + b * b).sqrt();
    (l, chroma, if chroma < 1e-4 { 0.0 } else { b.atan2(a).to_degrees().rem_euclid(360.0) })
}

/// The colours for a look. The numbers meet the targets in the module's notes;
/// `docs/style.md` has the table, and the ratios were measured from the app's own trees.
pub fn palette(look: Look) -> Ink {
    crate::themes::with_user(look.theme, |u| derive(look, Some(u.tokens(look.dark)), u.accent)).unwrap_or_else(|| derive(look, None, look.theme.base.accent()))
}

/// A theme file's palette in a mode, as drawn (for its contrast check).
pub(crate) fn file_ink(base: Theme, tokens: &std::collections::BTreeMap<Token, Color>, own: Accent, dark: bool) -> Ink {
    derive(Look { dark, theme: ThemeRef::built_in(base), accent: own, contrast: false, dates: (0, 0) }, Some(tokens), own)
}

/// The palette of `look`'s built-in, with a theme file's tokens (`file`, for the look's mode) over
/// it: page, sidebar and raised before the derivation; text also carries body, primary and dark's
/// on_primary unless they're set; every other token replaces its derived colour. `own` is the
/// accent the theme comes with: the file's accent token stands for it. Increase Contrast moves the
/// built-in's numbers only; a file's colours are drawn as written.
fn derive(look: Look, file: Option<&std::collections::BTreeMap<Token, Color>>, own: Accent) -> Ink {
    let mut m = tones(look.theme.base, look.dark);
    let set = |t: Token| file.and_then(|f| f.get(&t).copied());
    if let Some(c) = set(Token::Page) {
        // A file's page is the tray: the canvas and what floats keep their steps from it.
        let (l, ch, h) = lch_of(c);
        let (dc, df) = (m.canvas.0 - m.page.0, m.float.0 - m.page.0);
        m.page = (l, ch, h);
        m.canvas = ((l + dc).clamp(0.0, 1.0), ch, h);
        m.float = ((l + df).clamp(0.0, 1.0), ch, h);
    }
    let (gc, gh) = m.grey;
    let grey = |l: f32| oklch(l.clamp(0.0, 1.0), gc, gh);
    let (pl, pc, ph) = m.page;
    let tinted = |l: f32| oklch(l.clamp(0.0, 1.0), pc, ph);
    let lch = |(l, c, h): (f32, f32, f32)| oklch(l, c, h);
    // Increase Contrast: the second of each pair.
    let v = |base: f32, more: f32| if look.contrast { more } else { base };
    let (ol, oc, oh) = m.over;
    let fill = |a: f32| oklcha(ol, oc, oh, a);
    let (al, ac, ah) = accent_lch(look.theme.base, look.accent, look.dark);
    let accent = if look.contrast {
        // A step further from the page, chroma kept inside sRGB by the lightness move.
        if look.dark { oklch((al + 0.06).min(0.92), ac * 0.9, ah) } else { oklch((al - 0.06).max(0.2), ac, ah) }
    } else {
        oklch(al, ac, ah)
    };
    let custom_primary = m.primary.map(|((prl, prc, prh), (opl, opc, oph))| {
        (
            oklch(v(prl, (prl - 0.05).max(0.2)), prc, prh),
            oklch(v(opl, (opl + 0.015).min(0.995)), opc, oph),
        )
    });
    let quiet = m.quiet_chrome && !look.contrast;
    let flush = m.flush_canvas && !look.contrast;
    let mut ink = if look.dark {
        let (primary, on_primary) = custom_primary.unwrap_or_else(|| {
            (
                // Capped, so its 72% keycaps hold 4.5:1 on a lighter dark page; quiet chrome
                // (Avec) keeps primary buttons calm (#2E2D2C) like its Swipe/action buttons.
                tinted((pl + if quiet { 0.145 } else { v(0.232, 0.262) }).min(v(0.43, 0.47))),
                grey(v(m.text, (m.text + 0.045).min(0.985))),
            )
        });
        Ink {
            canvas: lch(m.canvas),
            float: lch(m.float),
            tray_edge: if quiet { rune::Color::TRANSPARENT } else { fill(v(0.07, 0.16)) },
            specular: fill(if quiet { 0.035 } else if flush { 0.065 } else { v(0.10, 0.16) }),
            // A dark ground's well goes darker still: black over it, a light rim round it.
            well: oklcha(0.0, 0.0, 0.0, if quiet { 0.22 } else if flush { 0.30 } else { v(0.36, 0.5) }),
            well_edge: fill(if quiet { 0.06 } else { v(0.075, 0.2) }),
            page: tinted(pl),
            sidebar: lch(m.sidebar),
            // Overlays a clear step up from the scrimmed page, with an edge to match (D5).
            raised: lch(m.raised),
            text: grey(v(m.text, (m.text + 0.045).min(0.985))),
            // Muted holds 4.5:1 for a keycap's letters on the command menu's chosen row.
            muted: grey(v(m.muted, m.muted + 0.06)),
            // Superhuman's quiet text is white at 50%; each theme's faint is the least lightness that
            // holds 4.5:1 on the cursor's row (white at 11%). With Increase Contrast 4.5:1 even on a
            // pressed row over a raised panel (the switcher's count, 70).
            faint: grey(v(m.faint, m.faint + 0.12)),
            body: grey(v(m.body, (m.body + 0.06).min(0.97))),
            rule: fill(if quiet { 0.055 } else { v(0.08, 0.17) }),
            edge: fill(if quiet { 0.085 } else { v(0.13, 0.24) }),
            hover: fill(if quiet { 0.035 } else if flush { 0.05 } else { v(0.045, 0.06) }),
            selected: fill(if quiet { 0.058 } else if flush { 0.11 } else if m.flush_canvas { 0.14 } else { v(0.075, 0.105) }),
            list_cursor: fill(if quiet { 0.085 } else { v(0.11, 0.145) }),
            // A sheet's row under the keys: faint words hold 4.5:1 on it over the sheet's tone.
            cursor: fill(if quiet { 0.07 } else { v(0.085, 0.13) }),
            selection: fill(if quiet { 0.10 } else if flush { 0.135 } else { v(0.125, 0.17) }),
            // What's pressed sinks: a shade of black over its hover, so words on it only gain
            // contrast (a lighter press took faint words on a key under 4.5:1).
            pressed: oklcha(0.0, 0.0, 0.0, v(0.20, 0.30)),
            chip: fill(if quiet { 0.055 } else { v(0.07, 0.09) }),
            tray: fill(if quiet { 0.025 } else { v(0.035, 0.06) }),
            avatar: tinted(pl + if quiet { 0.08 } else { v(0.112, 0.16) }),
            avatar_text: grey(v(0.82, 0.92)),
            accent,
            track: tinted(pl - v(0.033, 0.038)),
            // Avec keeps active sidebar/tab pills subtle (#222221, borderless feel) instead of
            // bright grey slabs; T3 Code matches its #303030 elevated surface.
            chosen: tinted((pl + if quiet { 0.052 } else if flush { 0.109 } else { v(0.105, 0.13) }).min(v(0.37, 0.40))),
            chosen_edge: fill(if quiet { 0.045 } else { v(0.10, 0.40) }),
            primary,
            on_primary,
            primary_edge: fill(if quiet { 0.08 } else { v(0.10, 0.22) }),
        }
    } else {
        let (primary, on_primary) = custom_primary.unwrap_or_else(|| (grey(v(m.text, m.text - 0.065)), tinted(pl)));
        Ink {
            canvas: lch(m.canvas),
            float: lch(m.float),
            tray_edge: fill(if quiet { 0.045 } else { v(0.075, 0.18) }),
            // On a light surface the top edge's light is white: it shows on a tinted fill only.
            specular: rune::Color::WHITE.alpha(v(0.9, 1.0)),
            well: fill(v(0.05, 0.075)),
            well_edge: fill(v(0.08, 0.24)),
            page: tinted(pl),
            sidebar: lch(m.sidebar),
            raised: lch(m.raised),
            text: grey(v(m.text, m.text - 0.065)),
            muted: grey(v(m.muted, m.muted - 0.055)),
            // 4.5:1 on the cursor's row (ink at 11%).
            faint: grey(v(m.faint, m.faint - 0.035)),
            body: grey(v(m.body, m.body - 0.065)),
            rule: fill(v(0.085, 0.17)),
            edge: fill(v(0.09, 0.22)),
            hover: fill(if flush { 0.045 } else { v(0.04, 0.055) }),
            selected: fill(if flush { 0.08 } else { v(0.075, 0.10) }),
            list_cursor: fill(if flush { 0.105 } else { v(0.11, 0.14) }),
            cursor: fill(v(0.09, 0.125)),
            // The deepest fills words sit on: faint holds 4.5:1 on both.
            selection: fill(v(0.12, 0.16)),
            pressed: fill(v(0.085, 0.13)),
            chip: fill(v(0.05, 0.08)),
            tray: fill(v(0.03, 0.05)),
            avatar: tinted(pl - v(0.048, 0.08)),
            avatar_text: grey(v(0.47, 0.36)),
            accent,
            track: fill(v(0.07, 0.08)),
            chosen: lch(m.raised),
            chosen_edge: fill(v(0.13, 0.62)),
            primary,
            on_primary,
            primary_edge: rune::Color::TRANSPARENT,
        }
    };
    let Some(file) = file else { return ink };
    // A file's text carries the words that follow it, unless the file sets them too.
    if let Some(c) = set(Token::Text) {
        for (t, slot) in [(Token::Body, &mut ink.body), (Token::Primary, &mut ink.primary)] {
            if !file.contains_key(&t) && (t != Token::Primary || !look.dark) {
                *slot = c;
            }
        }
        if look.dark && !file.contains_key(&Token::OnPrimary) {
            ink.on_primary = c;
        }
    }
    if let Some(c) = set(Token::Raised)
        && !look.dark
        && !file.contains_key(&Token::Chosen)
    {
        ink.chosen = c;
    }
    for (&t, &c) in file {
        let slot = match t {
            Token::Page => &mut ink.page,
            Token::Sidebar => &mut ink.sidebar,
            Token::Raised => &mut ink.raised,
            Token::Text => &mut ink.text,
            Token::Body => &mut ink.body,
            Token::Muted => &mut ink.muted,
            Token::Faint => &mut ink.faint,
            // The file's accent stands for the theme's own; another chosen accent keeps its tuning.
            Token::Accent if look.accent == own => &mut ink.accent,
            Token::Accent => continue,
            Token::Rule => &mut ink.rule,
            Token::Edge => &mut ink.edge,
            Token::Hover => &mut ink.hover,
            Token::Selected => &mut ink.selected,
            Token::ListCursor => &mut ink.list_cursor,
            Token::Cursor => &mut ink.cursor,
            Token::Selection => &mut ink.selection,
            Token::Pressed => &mut ink.pressed,
            Token::Chip => &mut ink.chip,
            Token::Tray => &mut ink.tray,
            Token::Avatar => &mut ink.avatar,
            Token::AvatarText => &mut ink.avatar_text,
            Token::TurnTint => continue, // Resolved per person in turn_tint.
            Token::Track => {
                // A file's track is its wells' floor.
                ink.well = c;
                &mut ink.track
            }
            Token::Chosen => &mut ink.chosen,
            Token::ChosenEdge => &mut ink.chosen_edge,
            Token::Primary => &mut ink.primary,
            Token::OnPrimary => &mut ink.on_primary,
            Token::PrimaryEdge => &mut ink.primary_edge,
        };
        *slot = c;
    }
    ink
}

/// The colours for the current look in light or dark (`dark` is the kit's, which always
/// matches the look the view set).
pub fn ink(dark: bool) -> Ink {
    palette(Look { dark, ..look() })
}

/// A person's face in a conversation's turns (their initials when there's no picture): a flat
/// fill and letters in the person's own hue, the letters at well over WCAG AA on the fill in
/// either look (Turns; mail/faces.rs gives the hue).
pub fn face(dark: bool, hue: f32) -> (Color, Color) {
    let (fill, letters) = if dark { (oklch(0.42, 0.07, hue), oklch(0.94, 0.03, hue)) } else { (oklch(0.88, 0.06, hue), oklch(0.36, 0.09, hue)) };
    crate::themes::with_user(look().theme, |theme| {
        let tokens = theme.tokens(dark);
        (tokens.get(&Token::Avatar).copied().unwrap_or(fill), tokens.get(&Token::AvatarText).copied().unwrap_or(letters))
    })
    .unwrap_or((fill, letters))
}

/// The light fill under the person's own turns, in their hue: a few percent over the page, so
/// text keeps the page's contrast (Turns).
pub fn turn_tint(dark: bool, hue: f32) -> Color {
    crate::themes::with_user(look().theme, |theme| theme.tokens(dark).get(&Token::TurnTint).copied())
        .flatten()
        .unwrap_or_else(|| if dark { oklcha(0.82, 0.045, hue, 0.075) } else { oklcha(0.58, 0.08, hue, 0.07) })
}

/// Layered depth (Strata): the window is four tiers, each a flat tone and a hairline, never a
/// glow, a gradient or a bar down a side.
///
/// 0. **Canvas**: the window's own ground (`Ink::canvas`). The band's one row sits on it.
/// 1. **Tray**: the mail's page (`Ink::page`), inset in the canvas by `GUTTER` with one even
///    hairline (`Ink::tray_edge`) and `TRAY` corners. The list and a conversation both live in
///    it, so it never moves.
/// 2. **Float**: what stands over the tray and takes no keys (`Ink::float`): the bar at the foot,
///    a notice. An edge, the top edge's light, a close shadow.
/// 3. **Sheet**: what takes the keys (`Ink::raised`): the command menu, the folders, Settings,
///    menus. The same edge and light, a deeper shadow, and the tiers under it dimmed a step.
///
/// Corners are concentric: a shape set `d` inside another takes its radius less `d` (`inner`),
/// so the tray's rows, a sheet's rows and a well's keys all turn about the same centres as what
/// holds them. What a control on a tier is made of is `craft`'s.
pub mod depth {
    use rune::{Color, El, Shadow, oklcha};

    /// The frame's one measure of air: between the window's edge and the tray, and over and
    /// under the band's controls (`super::BAND` is a control and a gutter either side of it).
    pub const GUTTER: f32 = 8.0;
    /// The tray's corners.
    pub const TRAY: f32 = 12.0;
    /// A sheet's corners (the command menu, Settings, the folders).
    pub const SHEET: f32 = 16.0;
    /// Between a sheet's edge and its rows.
    pub const SHEET_INSET: f32 = 6.0;
    /// A float's corners: a key's corner and the float's inset round its keys.
    pub const FLOAT: f32 = super::craft::KEY + FLOAT_INSET;
    /// Between a float's edge and what it holds.
    pub const FLOAT_INSET: f32 = 6.0;

    /// The gutter at this frame's width: a phone's page keeps a sliver of canvas.
    pub fn gutter() -> f32 {
        if super::frame::phone() { 4.0 } else { GUTTER }
    }

    /// Whether the active theme uses flush-canvas chrome (zero outer gutter around the main mail
    /// pane + crisp 90° vertical seam meeting the elevated left sidebar).
    pub fn flush_canvas() -> bool {
        super::flush_canvas_of(super::look().theme.base)
    }

    /// Corner radii for flush-canvas trays (`Theme::T3Code`): square on all four corners so the
    /// mail canvas meets the docked sidebar along a straight 90° vertical edge from `y = 0` to
    /// the bottom edge with zero top-left rounding or canvas bleed.
    pub const FLUSH_TRAY_CORNERS: [f32; 4] = [0.0; 4];

    /// Outer gutter around the main mail tray: `0.0` for flush-canvas themes (`T3 Code`), `gutter()`
    /// for floating-tray themes (`OpenCode`, `Soft`, `Avec`).
    pub fn outer_gutter() -> f32 {
        if flush_canvas() { 0.0 } else { gutter() }
    }

    /// The radius of a shape set `inset` inside one of radius `outer`.
    pub fn inner(outer: f32, inset: f32) -> f32 {
        (outer - inset).max(2.0)
    }

    /// A row's corners in the tray: concentric with the tray's.
    pub fn row() -> f32 {
        inner(TRAY, super::frame::inset())
    }

    /// A row's corners in a sheet.
    pub fn sheet_row() -> f32 {
        inner(SHEET, SHEET_INSET)
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Tier {
        Float,
        Sheet,
    }

    /// A tier's shadows, painted in order: ambient, contact, then the light its top edge catches
    /// (an inner hairline; its blur is a hair over zero so the kit doesn't take it for a ring).
    pub fn shadows(dark: bool, tier: Tier, specular: Color) -> Vec<Shadow> {
        let shade = |a: f32| if dark { oklcha(0.0, 0.0, 0.0, a) } else { oklcha(0.2, 0.01, 265.0, a) };
        let drop = |y: f32, blur: f32, a: f32| Shadow { y, blur, color: shade(a), ..Shadow::default() };
        let light = Shadow { y: 1.0, blur: 0.01, color: specular, inset: true, ..Shadow::default() };
        match (tier, dark) {
            (Tier::Float, true) => vec![drop(10.0, 28.0, 0.42), drop(2.0, 5.0, 0.36), light],
            (Tier::Float, false) => vec![drop(8.0, 24.0, 0.10), drop(1.0, 3.0, 0.09), light],
            (Tier::Sheet, true) => vec![drop(28.0, 72.0, 0.56), drop(4.0, 12.0, 0.40), light],
            (Tier::Sheet, false) => vec![drop(24.0, 64.0, 0.17), drop(3.0, 10.0, 0.08), light],
        }
    }

    /// Tier 1: the tray's ground, for the element that sits behind what it holds. One even
    /// hairline all the way round: a light along its top edge alone thins out through the
    /// corners and reads as the rounding going wrong, so the tray takes none. On a light canvas
    /// it rests on a hair of contact shadow.
    pub fn tray(e: El, dark: bool) -> El {
        let i = super::ink(dark);
        let e = e.radius(TRAY).fill(i.page).border(1.0, i.tray_edge);
        if dark { e } else { e.box_shadow(Shadow { y: 1.0, blur: 2.0, color: oklcha(0.2, 0.01, 265.0, 0.05), ..Shadow::default() }) }
    }

    /// Tier 1 (flush-canvas variant for `Theme::T3Code`): fills the pane flush to top, right, and
    /// bottom edges with square `[0.0; 4]` corners and zero floating-tray border or outer gutter.
    /// Meets the docked left sidebar along a straight 90° vertical seam from `y = 0` to the bottom
    /// edge (no top-left rounding). Under light mode or Increase Contrast with the sidebar open,
    /// adds a subtle leading seam hairline without boxing the flush edges.
    pub fn flush_tray(e: El, dark: bool, side_open: bool) -> El {
        let look = super::look();
        let i = super::ink(dark);
        let e = e.corners(FLUSH_TRAY_CORNERS).fill(i.page);
        if side_open && (!dark || look.contrast) {
            e.border_sides([0.0, 0.0, 0.0, 1.0], i.tray_edge)
        } else {
            e
        }
    }

    /// Tier 2: a floating surface (`radius` its corners).
    pub fn float(e: El, dark: bool, radius: f32) -> El {
        let i = super::ink(dark);
        let mut e = e.radius(radius).fill(i.float).border(1.0, i.edge);
        for s in shadows(dark, Tier::Float, i.specular) {
            e = e.box_shadow(s);
        }
        e
    }

    /// What dims the tiers under a sheet: one clear step, in either look.
    pub fn scrim(dark: bool) -> Color {
        if dark { oklcha(0.0, 0.0, 0.0, 0.36) } else { oklcha(0.2, 0.01, 265.0, 0.12) }
    }
}

/// Machined craft (Detent): what a control is made of, on any tier. Three things, and what a
/// control does says which.
///
/// - A **well** is cut into its ground and holds what slides or what's typed: the splits' track,
///   a segmented control, search's field, the command bar's field, the closed reply, a form's
///   fields. Its floor a step under the ground, a hairline rim, a soft shade under its top lip,
///   and on a light ground the light its lower lip catches.
/// - A **key** stands a step off its ground and is what's pressed: the chosen split, a band's
///   buttons at rest under the pointer, a strong button, a keycap. Its face, a hairline edge, one
///   point of light along its top edge on a dark ground, and two soft shadows (one tight under
///   the edge, one wide under the body). In a well it's a `cell`: the tight shadow alone, so
///   nothing spills over the well's rim.
/// - A **press** gives 4% (`TRAVEL`) and comes back on Rune's press spring; a key slides to its
///   place in a well on one quick spring that never passes it (`DETENT`). Reduce Motion turns
///   both into cuts.
///
/// Flat fills only: no gradient, no glow, no bar down an edge.
pub mod craft {
    use rune::{Color, El, Shadow, Spring, oklcha};

    use super::ink;

    /// A key sliding to its place in a well: 180 ms and no bounce. It stops dead where it lands,
    /// which is the detent; any overshoot fails the polish gate's motion check (a 0.16 bounce
    /// passed its final value by 0.7 pt).
    pub const DETENT: Spring = Spring::new(0.18, 0.0);
    /// How far a key gives under a press.
    pub const TRAVEL: f32 = 0.96;
    /// A key's corners, and a field's.
    pub const KEY: f32 = 8.0;
    /// Between a well's rim and the keys in it.
    pub const WELL_INSET: f32 = 3.0;
    /// A key's corners in a well.
    pub const CELL: f32 = KEY - 1.0;
    /// The corners of a well that holds keys: concentric with them.
    pub const WELL: f32 = CELL + WELL_INSET;
    /// A keycap's corners.
    pub const KEYCAP: f32 = 5.0;

    fn black(a: f32) -> Color {
        oklcha(0.0, 0.0, 0.0, a)
    }
    fn inset(y: f32, blur: f32, color: Color) -> Shadow {
        Shadow { y, blur, color, inset: true, ..Shadow::default() }
    }
    fn drop(y: f32, blur: f32, color: Color) -> Shadow {
        Shadow { y, blur, color, ..Shadow::default() }
    }

    /// Cut into its ground: the floor, the rim, the shade under the top lip, and on a light
    /// ground the light on the lower lip.
    pub fn well(e: El, dark: bool) -> El {
        let i = ink(dark);
        let e = e.fill(i.well).border(1.0, i.well_edge).box_shadow(inset(1.0, if dark { 3.0 } else { 2.0 }, black(if dark { 0.5 } else { 0.08 })));
        if dark { e } else { e.box_shadow(drop(1.0, 0.0, Color::WHITE.alpha(0.85))) }
    }

    /// A well's rim and shade as shadow layers, for the kit's own fields (`Kit::elevation`): the
    /// same recess `well` cuts, drawn by the kit round its fill.
    pub fn field_layers(dark: bool, rim: Color) -> Vec<Shadow> {
        let ring = Shadow { spread: 1.0, color: rim, inset: true, ..Shadow::default() };
        let shade = inset(1.0, if dark { 3.0 } else { 2.0 }, black(if dark { 0.5 } else { 0.08 }));
        if dark { vec![ring, shade] } else { vec![ring, shade, drop(1.0, 0.0, Color::WHITE.alpha(0.85))] }
    }

    /// A step off its ground, on `face`: the edge, the top light, a tight shadow and a wide one.
    pub fn key_on(e: El, dark: bool, face: Color) -> El {
        let i = ink(dark);
        let e = e.fill(face).border(1.0, i.chosen_edge);
        let e = if dark { e.box_shadow(inset(1.0, 0.0, i.specular)) } else { e };
        e.box_shadow(drop(1.0, 1.5, black(if dark { 0.5 } else { 0.11 }))).box_shadow(drop(3.0, 8.0, black(if dark { 0.26 } else { 0.06 })))
    }

    /// A key on the theme's own face.
    pub fn key(e: El, dark: bool) -> El {
        key_on(e, dark, ink(dark).chosen)
    }

    /// A key in a well (the chosen split, a segmented control's chosen cell): the same face, edge
    /// and light, its shadow no bigger than the well it's in.
    pub fn cell(e: El, dark: bool) -> El {
        let i = ink(dark);
        let e = e.fill(i.chosen).border(1.0, i.chosen_edge);
        let e = if dark { e.box_shadow(inset(1.0, 0.0, i.specular)) } else { e };
        e.box_shadow(drop(1.0, 2.5, black(if dark { 0.5 } else { 0.12 })))
    }

    /// A keycap: a key at a letter's size, its shadow one hard point.
    pub fn keycap(e: El, dark: bool) -> El {
        let i = ink(dark);
        let e = e.fill(i.chosen).border(1.0, i.chosen_edge);
        let e = if dark { e.box_shadow(inset(1.0, 0.0, i.specular)) } else { e };
        e.box_shadow(drop(1.0, 0.0, black(if dark { 0.45 } else { 0.14 })))
    }

    /// A surface's one solid action (Send, Continue) as a key: `Ink::primary`, the same shadows.
    pub fn primary(e: El, dark: bool) -> El {
        let i = ink(dark);
        let e = e.fill(i.primary).border(1.0, i.primary_edge);
        let e = if dark { e.box_shadow(inset(1.0, 0.0, i.specular)) } else { e.box_shadow(inset(1.0, 0.0, Color::WHITE.alpha(0.14))) };
        e.box_shadow(drop(1.0, 1.5, black(if dark { 0.5 } else { 0.22 }))).box_shadow(drop(3.0, 8.0, black(if dark { 0.26 } else { 0.10 })))
    }

    /// The row under the hand (the list's cursor, a menu's): its fill and, on a dark ground, the
    /// top edge's light at half strength. Lifted a hair off its tier, never outlined.
    pub fn lift(e: El, dark: bool, fill: Color) -> El {
        let e = e.fill(fill);
        if dark {
            let light = ink(dark).specular;
            e.box_shadow(inset(1.0, 0.0, light.alpha(light.a * 0.5)))
        } else {
            e
        }
    }

    /// The give of a press.
    pub fn press(e: El) -> El {
        e.press_scale(TRAVEL)
    }
}

/// `craft`'s surfaces in a builder chain, for the many small buttons that are built in one.
pub trait Craft: Sized {
    /// A strong button: a key that gives under a press (`craft::key`).
    fn craft_key(self, dark: bool) -> Self;
    /// The surface's one solid action, as a key that gives (`craft::primary`).
    fn craft_primary(self, dark: bool) -> Self;
    /// A field or a track (`craft::well`).
    fn craft_well(self, dark: bool) -> Self;
}

impl Craft for El {
    fn craft_key(self, dark: bool) -> Self {
        craft::press(craft::key(self, dark))
    }
    fn craft_primary(self, dark: bool) -> Self {
        craft::press(craft::primary(self, dark))
    }
    fn craft_well(self, dark: bool) -> Self {
        craft::well(self, dark)
    }
}
/// One set of curves and durations for every motion in the app (80–200 ms, bounce 0 everywhere;
/// interruptible from the current value, so each runs at the display's own rate, 60 or 120 Hz;
/// Rune reduces travel to snaps and keeps short fades under Reduce Motion).
pub mod motion {
    use rune::{Anim, Curve, Easing, Spring};

    /// Hover highlight arrives on the pointer's frame, and leaves over 100 ms ease-out.
    pub const HOVER_IN: Anim = Anim::INSTANT;
    pub const HOVER_OUT: Anim = Anim::new(Curve::tween(0.10, Easing::EASE_OUT));
    /// Small control state changes (segmented control thumb, toggles): 100 ms, no bounce.
    pub const FAST: Spring = Spring::new(0.10, 0.0);
    /// Scrim fades and overlay opacity: 120 ms, no bounce.
    pub const OVERLAY: Spring = Spring::new(0.12, 0.0);
    /// Continuity growth (inline Remove confirm, sheet height between Settings and Add account):
    /// 150 ms, no bounce.
    pub const STANDARD: Spring = Spring::new(0.15, 0.0);
    /// Cuts (place swaps, key-repeat actions).
    pub const INSTANT: Spring = Spring::NONE;
}

/// The kit for a check box: an empty one's edge is an ink that shows, not a hairline, or nothing
/// says there is a box to check; and a checked one's is stronger still, or it reads as switched off.
pub fn box_kit(k: &Kit) -> Kit {
    let mut k = k.clone();
    let i = ink(k.dark);
    k.c.border_weak = i.faint;
    k.c.std_border = i.muted;
    k.c.std_icon = i.text;
    k
}

/// rune-kit's palette kit for a look, retinted with these colours so the kit's own controls
/// (segmented controls, text fields, scroll bars) sit on the same page.
pub fn kit(look: Look) -> Kit {
    let i = palette(look);
    let mut k = Kit::from_palette_focus(PaletteSeed { bg: i.page, fg: i.text, accent: i.accent }, PaletteFocus::Accent);
    let c = &mut k.c;
    c.page = i.page;
    // The kit's fields and selects are wells: the floor laid over whatever they're cut into,
    // the rim and the shade under the top lip as their rest shadow (`craft::field_layers`).
    c.bg_base = i.well;
    c.bg_deep = i.sidebar;
    c.layer_01 = i.raised;
    c.layer_02 = i.chip;
    c.surface_raised = i.raised;
    c.surface_raised_base = i.raised;
    c.bg_button_neutral = i.raised;
    c.text_base = i.text;
    c.text_strong = i.text;
    c.text_muted = i.muted;
    c.text_weak = i.muted;
    c.text_faint = i.faint;
    c.icon_base = i.text;
    c.icon_muted = i.muted;
    c.icon_faint = i.faint;
    c.icon_weaker = i.faint;
    c.border_muted = i.rule;
    c.border_weak = i.rule;
    c.border_strong = i.rule;
    c.hover = i.hover;
    c.surface_hover = i.hover;
    c.pressed = i.pressed;
    c.bg_accent = i.accent;
    c.text_accent = i.accent;
    c.icon_accent = i.accent;
    c.border_focus = i.accent;
    c.border_active = i.accent;
    // An overlay's scrim is one clear step over the page in either mode.
    c.scrim = depth::scrim(look.dark);
    // Tiers 2 and 3 for everything the kit raises (the bar at the foot, the notice, menus, sheets,
    // the command menu): a contact shadow, an ambient one, and the top edge's light.
    k.elevation.floating = depth::shadows(look.dark, depth::Tier::Float, i.specular);
    k.elevation.overlay = depth::shadows(look.dark, depth::Tier::Sheet, i.specular);
    k.elevation.md = depth::shadows(look.dark, depth::Tier::Float, i.specular);
    k.elevation = k.elevation.clone().with_input(craft::field_layers(look.dark, i.well_edge));
    k.radius.md = craft::KEY;
    k.radius.lg = depth::TRAY;
    k.motion.control = motion::FAST;
    k.motion.overlay = motion::OVERLAY;
    k.motion.disclosure = motion::STANDARD;
    k
}

/// One idea of "chosen" for every segmented control, in both themes (92): equal segments in a
/// well (`craft::well`); the chosen one a key in it (`craft::cell`: `Ink::chosen`, edged with
/// `chosen_edge`, 3:1 or more against the well with Increase Contrast), its label in full ink
/// at 600, the others in the secondary tone. The chosen cell slides between segments on
/// `craft::DETENT`. One Tab stop; the arrows move and pick. Settings' choices and the add-account form's Security use it;
/// search's scope draws its two words with the same colours (`chosen_style`).
pub struct Segmented {
    labels: Vec<String>,
    selected: Option<usize>,
    width: Option<f32>,
    label: Option<String>,
    pick: Option<SegmentPick>,
    /// The arrows only move; Space or a click picks.
    pressed: bool,
}

type SegmentPick = Box<dyn Fn(usize) -> Box<dyn FnOnce(El) -> El>>;

/// The track's inset round the segments.
const SEG_INSET: f32 = craft::WELL_INSET;
const SEG_H: f32 = 32.0;

/// The room a segment keeps at each end of its words.
const SEG_PAD: f32 = 10.0;

/// How wide each segment is in `room`: all alike; where that would cut the longest word and there's
/// room for every word, by its own ("Everything" beside "Off").
fn seg_widths(labels: &[String], room: f32) -> Vec<f32> {
    let n = labels.len().max(1) as f32;
    let font = weight(ty::UI, 600.0);
    let own: Vec<f32> = labels.iter().map(|l| rune::text::measure(l, &[], font, None).0.ceil() + 1.0).collect();
    let words: f32 = own.iter().sum();
    let widest = own.iter().copied().fold(0.0, f32::max);
    if widest + 2.0 * SEG_PAD <= room / n {
        return vec![room / n; labels.len()];
    }
    let spare = room - words;
    if spare >= 0.0 { own.iter().map(|w| w + spare / n).collect() } else { own.iter().map(|w| w * room / words).collect() }
}

impl Segmented {
    pub fn new<S: AsRef<str>>(labels: &[S], selected: Option<usize>) -> Segmented {
        Segmented { labels: labels.iter().map(|l| l.as_ref().to_owned()).collect(), selected, width: Some(232.0), label: None, pick: None, pressed: false }
    }
    /// For a choice an arrow key shouldn't make (one that opens the mail to other devices): the
    /// arrows only move, Space or a click picks.
    pub fn picked_by_pressing(mut self) -> Self {
        self.pressed = true;
        self
    }
    /// The choice's accessible name ("Mode").
    pub fn label(mut self, l: impl Into<String>) -> Self {
        self.label = Some(l.into());
        self
    }
    /// Width in points; `None` fills the parent.
    pub fn width(mut self, w: Option<f32>) -> Self {
        self.width = w;
        self
    }
    pub fn on_pick<S: 'static>(mut self, f: impl Fn(&mut S, usize, &mut rune::Tx) + Clone + 'static) -> Self {
        self.pick = Some(Box::new(move |i| {
            let f = f.clone();
            Box::new(move |e: El| e.on_press_tx(move |s: &mut S, tx: &mut rune::Tx| f(s, i, tx)))
        }));
        self
    }
    pub fn build(self, k: &Kit) -> El {
        let i = ink(k.dark);
        let n = self.labels.len().max(1);
        let mut root = row().role(if self.pressed { "group" } else { "radiogroup" }).focus_group().h(SEG_H).padding(SEG_INSET).center_y().radius(craft::WELL);
        root = craft::well(root, k.dark);
        if let Some(l) = self.label {
            root = root.label(l);
        }
        root = match self.width {
            Some(w) => root.w(w),
            None => root.w_full(),
        };
        let cell = SEG_H - 2.0 * SEG_INSET;
        // Each segment's width: alike, or by its own words where alike would cut the longest.
        let widths = self.width.map(|w| seg_widths(&self.labels, w - 2.0 * SEG_INSET));
        // The chosen cell slides between segments where the width is known; else each chosen
        // segment carries it.
        let sliding = widths.as_ref().zip(self.selected).map(|(w, sel)| {
            let left: f32 = w[..sel.min(w.len())].iter().sum();
            craft::cell(el().key("indicator").w(w.get(sel).copied().unwrap_or(0.0)).h(cell).absolute(SEG_INSET + left, SEG_INSET).radius(craft::CELL), k.dark).token_motion(craft::DETENT).a11y_hidden()
        });
        root = root.children(sliding);
        let slides = self.width.is_some();
        for (n_at, l) in self.labels.into_iter().enumerate() {
            let on = self.selected == Some(n_at);
            let (font, color) = chosen_style(on);
            let mut label = text(l.clone()).key("label").font(font).color(color).truncate().a11y_hidden();
            if !on {
                label = label.group_color(i.text);
            }
            let mut seg = row()
                .key(format!("segment{n_at}"))
                .role(if self.pressed { "button" } else { "radio" })
                .label(l)
                .checked(on)
                .position_in_set(n_at + 1, n)
                .focusable(true)
                .focus_selected(on)
                .focus_ring(2.0, 1.0, i.accent)
                .shrink()
                .min_w(0.0)
                .h(cell)
                .center()
                .radius(craft::CELL)
                .cursor(rune::Cursor::Pointer)
                .child(label);
            seg = match &widths {
                Some(w) => seg.w(w[n_at]).px(SEG_PAD.min((w[n_at] / 8.0).max(4.0))),
                None => seg.grow(1.0).px(SEG_PAD),
            };
            if on && !slides {
                seg = craft::cell(seg, k.dark);
            }
            if !on {
                seg = seg.hover(i.hover).press(i.pressed);
            }
            if let Some(p) = &self.pick {
                seg = p(n_at)(seg);
            }
            root = root.child(seg);
        }
        root
    }
}

/// A choice's words, chosen or not: full ink at 600, or the secondary tone at 400 (92).
pub fn chosen_style(on: bool) -> (TextStyle, Color) {
    let i = ink(look().dark);
    if on { (weight(ty::UI, 600.0), i.text) } else { (ty::UI, i.muted) }
}

/// The type roles every layout shares, in the system font (SF on macOS, Segoe UI on Windows,
/// Inter where there's none).
pub mod ty {
    use rune::TextStyle;

    /// Controls and secondary lines.
    pub const UI: TextStyle = TextStyle::new(13.5, 400.0).lh(19.0);
    pub const UI_MEDIUM: TextStyle = TextStyle::new(13.5, 520.0).lh(19.0);
    /// Words in a bar or menu: a step up from UI.
    pub const CONTROL: TextStyle = TextStyle::new(14.0, 450.0).lh(20.0);
    /// Section headings (a list's days).
    pub const HEADING: TextStyle = TextStyle::new(13.0, 600.0).lh(18.0);
    /// Dates, counts and quiet labels.
    pub const META: TextStyle = TextStyle::new(13.0, 400.0).lh(17.0).features("'tnum' 1");
    /// The navigation's rows, and the current one.
    pub const NAV: TextStyle = TextStyle::new(14.0, 450.0).lh(20.0);
    pub const NAV_CURRENT: TextStyle = TextStyle::new(14.0, 600.0).lh(20.0);
    /// The list's name over it ("Inbox").
    pub const TITLE: TextStyle = TextStyle::new(19.0, 680.0).lh(24.0).tracking(-0.2);
    /// The start of a conversation's newest message under its subject.
    pub const PREVIEW: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
    /// Keycaps.
    pub const KEY: TextStyle = TextStyle::new(11.0, 520.0).lh(12.0);
    /// The command menu's search line.
    pub const SEARCH: TextStyle = TextStyle::new(16.0, 400.0).lh(22.0);
    /// A conversation row's sender and subject.
    pub const ROW: TextStyle = TextStyle::new(14.5, 400.0).lh(20.0);
    /// The inbox's splits in the band, and the one on screen (or a place's name).
    pub const TAB: TextStyle = TextStyle::new(15.0, 450.0).lh(20.0);
    pub const TAB_ON: TextStyle = TextStyle::new(15.0, 620.0).lh(20.0);
}

pub fn weight(style: TextStyle, weight: f32) -> TextStyle {
    TextStyle { weight, ..style }
}

/// The top band: one row on the canvas, a control (34 pt at its tallest: the splits' well) with
/// the frame's gutter over and under it. The macOS traffic lights centre in it, 18 pt from the
/// window's top and its side alike (native/mod.rs).
pub const BAND: f32 = 34.0 + 2.0 * depth::GUTTER;
/// The frame's band: the traffic lights' strip, then its row of controls.
pub const HEAD: f32 = 84.0;
/// The traffic lights' strip over it.
pub const LIGHTS: f32 = 40.0;

/// The frame's measures, in zoomed points: the list's edges and columns at this frame's width
/// (set by the view before anything is built), and the right column's.
pub mod frame {

    /// The right column comes in at this window width, at least this wide.
    pub const SIDE_FROM: f32 = 1080.0;
    pub const SIDE: f32 = 280.0;
    /// Its share of the window past that, as Superhuman's context pane keeps about a quarter, up to
    /// a width its lines still fill.
    pub const SIDE_SHARE: f32 = 0.25;
    pub const SIDE_MAX: f32 = 400.0;
    /// The right column's width in a window this wide (where it shows).
    pub fn side(window: f32) -> f32 {
        (window * SIDE_SHARE).floor().clamp(SIDE, SIDE_MAX)
    }
    pub const SIDE_PAD: f32 = 20.0;
    /// Below this width rows take two lines (a phone's browser).
    pub const PHONE: f32 = 520.0;

    thread_local! {
        static WIDTH: std::cell::Cell<f32> = const { std::cell::Cell::new(1000.0) };
        /// Full window viewport width (excluding docked sidebars), so narrowing the mail tray
        /// beside docked sidebars on desktop (`>= MIN_SIZE`) never triggers phone/touch mode.
        static WINDOW_WIDTH: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
    }
    /// The list's width this frame; the view sets it before building anything.
    pub fn set_width(w: f32) {
        WIDTH.set(w);
    }
    pub fn width() -> f32 {
        WIDTH.get()
    }
    /// The full window viewport width (before subtracting docked sidebars).
    pub fn set_window_width(w: f32) {
        WINDOW_WIDTH.set(Some(w));
    }
    pub fn window_width() -> f32 {
        WINDOW_WIDTH.get().unwrap_or_else(width)
    }
    pub fn phone() -> bool {
        window_width() < PHONE
    }
    thread_local! {
        static TOUCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    /// The pointer is a finger (a page on a phone or a tablet): nothing can be hovered.
    pub fn set_touch(on: bool) {
        TOUCH.set(on);
    }
    /// No pointer to hover with, and no keys to show.
    pub fn touch() -> bool {
        phone() || TOUCH.get()
    }
    /// The pointer is a finger, whatever the width: a narrow window on a computer still has keys.
    pub fn finger() -> bool {
        TOUCH.get()
    }
    thread_local! {
        static SAFE: std::cell::Cell<[f32; 4]> = const { std::cell::Cell::new([0.0; 4]) };
    }
    /// What a phone's status bar, home indicator and corners take of the window: top, right,
    /// bottom, left (zero on a Mac).
    pub fn set_safe(insets: [f32; 4]) {
        SAFE.set(insets);
    }
    pub fn safe() -> [f32; 4] {
        SAFE.get()
    }
    thread_local! {
        static CARET: std::cell::Cell<Option<[f32; 4]>> = const { std::cell::Cell::new(None) };
    }
    /// The composer's caret in the window, as last drawn, on a page with a keyboard that comes up
    /// over it.
    pub fn set_caret(at: Option<[f32; 4]>) {
        CARET.set(at);
    }
    pub fn caret() -> Option<[f32; 4]> {
        CARET.get()
    }
    /// A control's square, and the band's row: a finger's on a phone's width or a touch screen.
    pub fn target() -> f32 {
        if touch() { 40.0 } else { 32.0 }
    }
    thread_local! {
        static LIGHTS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    }
    /// Whether the macOS traffic lights sit over the content this frame (not in full screen,
    /// where the band needs no strip of their own over its controls).
    pub fn set_lights(on: bool) {
        LIGHTS.set(on);
    }
    pub fn lights() -> bool {
        LIGHTS.get()
    }
    thread_local! {
        static BODY: std::cell::Cell<f32> = const { std::cell::Cell::new(800.0) };
    }
    /// The height under the band this frame.
    pub fn set_body(h: f32) {
        BODY.set(h);
    }
    pub fn body() -> f32 {
        BODY.get()
    }
    thread_local! {
        static SPLIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    /// Split view is what the window shows this frame (shell/split.rs): the list is a column
    /// of the tray beside the conversation. Its rows keep the tray's own measures (below), so the
    /// band's first words and the days' headings stand on them as they do on the full-width
    /// list's; what's laid out for the list's whole width asks this to fit the column instead.
    pub fn set_split(on: bool) {
        SPLIT.set(on);
    }
    pub fn split() -> bool {
        SPLIT.get()
    }
    /// Between a row's fill and the list's edges.
    pub fn inset() -> f32 {
        // The tray's rows stand 6 pt in from its edge, so their corners (the tray's 12 less 6)
        // turn about the tray's own centres (theme::depth).
        if phone() { 4.0 } else { 6.0 }
    }
    /// A row's own padding, inside its fill: before the unread dot's column, and at its end.
    pub fn pad() -> f32 {
        if phone() { 6.0 } else { 8.0 }
    }
    /// The unread dot's column. With the fill's inset and the row's padding it puts the band's
    /// first control (a 32 pt square centred over the dots) 14 pt in from the tray's leading
    /// edge, 12 in a narrow window. The band's last control ends on the tray's trailing edge
    /// itself, a gutter from the window's side as the band's controls are from its top.
    pub fn dot() -> f32 {
        if phone() { 20.0 } else if width() < 760.0 { 28.0 } else { 32.0 }
    }
    /// The dot's centre from the list's edge: the band's first glyph stands over it.
    pub fn dot_x() -> f32 {
        inset() + pad() + dot() / 2.0
    }
    /// Where a row's text starts, from the list's edge: headings and the band's words too.
    pub fn text_x() -> f32 {
        inset() + pad() + dot()
    }
    /// From a row's last character to the list's edge.
    pub fn end() -> f32 {
        if phone() { 14.0 } else if width() < 760.0 { 20.0 } else { 22.0 }
    }
    /// The sender's column: about a fifth of the list, as Superhuman's (188 px of a 918 px list,
    /// 402 of 1,890), held between 132 and 320.
    pub fn sender() -> f32 {
        (width() * 0.21).clamp(132.0, 320.0).floor()
    }

    thread_local! {
        static PIXEL_SCALE: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
    }

    /// Records the window's effective device-pixel scale (`cx.env().scale * zoom`) so 1-real-pixel
    /// hairlines stay crisp and unblurred at 1x, 2x, and any text zoom.
    pub fn set_pixel_scale(scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            PIXEL_SCALE.with(|s| s.set(scale));
        }
    }

    pub fn pixel_scale() -> f32 {
        PIXEL_SCALE.with(std::cell::Cell::get)
    }

    /// Logical height (in points) of exactly one physical display pixel.
    pub fn one_px() -> f32 {
        (1.0 / pixel_scale()).clamp(0.25, 1.0)
    }
}

pub fn measured(inner: El, measure: f32, side: f32) -> El {
    row()
        .w_full()
        .px(side)
        .child(el().grow(1.0).a11y_hidden())
        .child(inner.w_full().max_w(measure + 24.0))
        .child(el().grow(1.0).a11y_hidden())
}

// ---------------------------------------------------------------------------------------------
// Reading (ui/reader-craft): the conversation reader's own sizes. Every layout's reader takes its
// body type and measure from here, by the width of the pane it's given; the layouts keep their
// own titles and sender type (`layout::ReaderLook`).

/// The reader's sizes.
pub mod reading {
    use rune::TextStyle;

    /// Message text where the pane has room: 15/24, about 80 characters to a line at `MEASURE`
    /// (Text size zooms it: 13.5, 15, 17 and 18.75 points; Larger is 17/28, the old default,
    /// through `BODY_LARGER`).
    pub const BODY: TextStyle = TextStyle::new(15.0, 400.0).lh(24.0);
    /// The body at Text size Larger, so the 1.1 zoom gives exactly 17/28.
    pub const BODY_LARGER: TextStyle = TextStyle::new(15.5, 400.0).lh(25.5);
    /// An issue read from Newsletters, where the pane has room: a size up on a little more width,
    /// for reading rather than answering.
    pub const BODY_CALM: TextStyle = TextStyle::new(17.0, 400.0).lh(28.0);
    pub const MEASURE_CALM: f32 = 680.0;
    /// Message text in a narrow pane (under `NARROW` points of text).
    pub const BODY_NARROW: TextStyle = TextStyle::new(14.5, 400.0).lh(23.0);
    /// Quoted history, once unfolded: a step down and back.
    pub const QUOTE: TextStyle = TextStyle::new(14.0, 400.0).lh(22.0);
    pub const QUOTE_NARROW: TextStyle = TextStyle::new(13.5, 400.0).lh(21.0);
    /// The text measure where the pane has room, at every width past that: Superhuman's own
    /// (its thread is 640 px + 8rem, a card 640 px + 4rem with 2rem of padding: part 1's
    /// superhuman.md), so a 600 point newsletter sits in it with air either side and prose runs
    /// about 85 characters.
    pub const MEASURE: f32 = 640.0;
    /// The least margin either side of the reading column, which is centred in the reader pane:
    /// 48, 32 under 760 points of pane, 20 under 560. The list's text edge and the band take
    /// the same (docs/style.md, "Gutter").
    pub const GUTTER: f32 = 48.0;
    pub const GUTTER_MID: f32 = 32.0;
    /// Text narrower than this takes the narrow body.
    pub const NARROW: f32 = 560.0;
    /// The title in a narrow pane.
    pub const TITLE_NARROW: TextStyle = TextStyle::new(19.0, 680.0).lh(28.0).tracking(-0.2);
    /// A message's sender.
    pub const SENDER: TextStyle = TextStyle::new(14.5, 600.0).lh(21.0);
    /// A folded message's line.
    pub const FOLDED: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
    /// The space between paragraphs, as a share of the body's line height.
    pub const PARAGRAPH: f32 = 0.5;
    /// The page's margins either side of the text column, at least and at most.
    pub const MARGIN_MIN: f32 = 20.0;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blend(top: Color, bottom: Color) -> Color {
        use rune::color::{srgb_decode as dec, srgb_encode as enc};
        let a = top.a.clamp(0.0, 1.0);
        let mix = |t: f32, b: f32| dec(enc(t) * a + enc(b) * (1.0 - a));
        Color { r: mix(top.r, bottom.r), g: mix(top.g, bottom.g), b: mix(top.b, bottom.b), a: 1.0 }
    }

    fn ratio(a: Color, b: Color) -> f32 {
        let (x, y) = (a.luminance(), b.luminance());
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn built_in_themes_meet_wcag_aa_contrast() {
        assert_eq!(Theme::ALL.len(), 4);
        let mut failures = Vec::new();
        for theme in Theme::ALL {
            for dark in [false, true] {
                for contrast in [false, true] {
                    let i = palette(Look {
                        dark,
                        theme: ThemeRef::built_in(theme),
                        accent: theme.accent(),
                        contrast,
                        dates: (0, 0),
                    });
                    let mode = if dark { "dark" } else { "light" };
                    let hc = if contrast { "+hc" } else { "" };
                    let cursor = blend(i.list_cursor, i.page);
                    let grounds = [
                        ("canvas", i.canvas),
                        ("page", i.page),
                        ("sidebar", i.sidebar),
                        ("float", i.float),
                        ("raised", i.raised),
                        ("key", blend(i.chosen, i.page)),
                        ("well", blend(i.well, i.page)),
                        ("list_cursor", cursor),
                    ];
                    let mut check = |what: &str, fg: Color, on: &str, bg: Color, need: f32| {
                        let r = ratio(blend(fg, bg), bg);
                        if r < need {
                            failures.push(format!("{} ({mode}{hc}): {what} on {on} = {r:.2}:1 < {need:.1}:1", theme.name()));
                        }
                    };
                    for (name, c) in [("text", i.text), ("body", i.body), ("muted", i.muted), ("faint", i.faint)] {
                        for (on, g) in grounds {
                            check(name, c, on, g, 4.5);
                        }
                    }
                    check("text", i.text, "page", i.page, 7.0);
                    check("body", i.body, "page", i.page, 7.0);
                    check("accent", i.accent, "page", i.page, 4.5);
                    check("accent", i.accent, "list_cursor", cursor, 3.0);
                    check("on_primary", i.on_primary, "primary", blend(i.primary, i.page), 4.5);

                    // Every selectable accent also holds AA on page and 3:1 as unread dot on list_cursor.
                    for acc in Accent::ALL {
                        let ia = palette(Look {
                            dark,
                            theme: ThemeRef::built_in(theme),
                            accent: acc,
                            contrast,
                            dates: (0, 0),
                        });
                        let ra_page = ratio(blend(ia.accent, ia.page), ia.page);
                        if ra_page < 4.5 {
                            failures.push(format!("{} ({mode}{hc}): accent {} on page = {ra_page:.2}:1 < 4.5:1", theme.name(), acc.name()));
                        }
                        let ra_cur = ratio(blend(ia.accent, cursor), cursor);
                        if ra_cur < 3.0 {
                            failures.push(format!("{} ({mode}{hc}): accent {} on list_cursor = {ra_cur:.2}:1 < 3.0:1", theme.name(), acc.name()));
                        }
                    }
                }
            }
        }
        assert!(failures.is_empty(), "WCAG AA contrast failures:\n{}", failures.join("\n"));
    }

    #[test]
    fn soft_uses_cobalt_primary_cta_and_avec_uses_quiet_borderless_dark_chrome() {
        for dark in [false, true] {
            let soft = palette(Look { dark, theme: ThemeRef::built_in(Theme::Soft), accent: Theme::Soft.accent(), contrast: false, dates: (0, 0) });
            let (_, soft_chroma, _) = lch_of(soft.primary);
            assert!(soft_chroma > 0.15, "Soft primary CTA should be cobalt blue (chroma={soft_chroma:.3}, dark={dark})");
            assert!(ratio(soft.on_primary, soft.primary) >= 4.5);

            for neutral in [Theme::OpenCode, Theme::Avec, Theme::T3Code] {
                let p = palette(Look { dark, theme: ThemeRef::built_in(neutral), accent: neutral.accent(), contrast: false, dates: (0, 0) });
                let (_, ch, _) = lch_of(p.primary);
                assert!(ch < 0.03, "{} primary CTA should remain neutral (chroma={ch:.3}, dark={dark})", neutral.name());
            }
        }
        let avec_dark = palette(Look { dark: true, theme: ThemeRef::built_in(Theme::Avec), accent: Theme::Avec.accent(), contrast: false, dates: (0, 0) });
        let oc_dark = palette(Look { dark: true, theme: ThemeRef::built_in(Theme::OpenCode), accent: Theme::OpenCode.accent(), contrast: false, dates: (0, 0) });
        assert_eq!(avec_dark.tray_edge.a, 0.0, "Avec dark tray should be borderless in normal contrast");
        assert!(lch_of(avec_dark.chosen).0 < lch_of(oc_dark.chosen).0, "Avec dark chosen pills should stay calmer than OpenCode");
        assert!(avec_dark.specular.a < oc_dark.specular.a, "Avec dark should reduce specular edge glare");
        let avec_dark_hc = palette(Look { dark: true, theme: ThemeRef::built_in(Theme::Avec), accent: Theme::Avec.accent(), contrast: true, dates: (0, 0) });
        assert!(avec_dark_hc.tray_edge.a > 0.0, "Avec dark tray restores hairline under Increase Contrast");
    }

    #[test]
    fn t3code_inverts_dark_sidebar_depth_gates_flush_canvas_and_keeps_existing_themes_unchanged() {
        fn srgb_hex(c: Color) -> String {
            use rune::color::srgb_encode as enc;
            format!("#{:02x}{:02x}{:02x}", (enc(c.r) * 255.0).round() as u8, (enc(c.g) * 255.0).round() as u8, (enc(c.b) * 255.0).round() as u8)
        }

        // Flush-canvas capability flag is strictly scoped to T3 Code.
        assert!(flush_canvas_of(Theme::T3Code));
        for existing in [Theme::OpenCode, Theme::Soft, Theme::Avec] {
            assert!(!flush_canvas_of(existing), "{} must keep floating tray chrome", existing.name());
            set(Look { dark: true, theme: ThemeRef::built_in(existing), accent: existing.accent(), contrast: false, dates: (0, 0) });
            assert!(!depth::flush_canvas());
            assert_eq!(depth::outer_gutter(), depth::gutter());
        }

        // T3 Code Dark: elevated #303030 sidebar over deeper #161616 flush mail canvas, matching mockup.
        set(Look { dark: true, theme: ThemeRef::built_in(Theme::T3Code), accent: Theme::T3Code.accent(), contrast: false, dates: (0, 0) });
        assert!(depth::flush_canvas());
        assert_eq!(depth::outer_gutter(), 0.0);
        assert_eq!(depth::FLUSH_TRAY_CORNERS, [0.0; 4], "T3 Code flush canvas must keep square [0.0; 4] corners");
        let t3_dark = ink(true);
        assert_eq!(srgb_hex(t3_dark.canvas), "#303030");
        assert_eq!(srgb_hex(t3_dark.sidebar), "#303030");
        assert_eq!(srgb_hex(t3_dark.page), "#161616");
        assert!(lch_of(t3_dark.canvas).0 > lch_of(t3_dark.page).0, "T3 Code dark sidebar must be lighter than mail canvas");
        assert_eq!(srgb_hex(blend(t3_dark.selected, t3_dark.page)), "#303030");
        assert_eq!(srgb_hex(blend(t3_dark.list_cursor, t3_dark.page)), "#303030");
        // Active sidebar row on #303030 keeps strong contrast for labels and icons.
        let active_side_dark = blend(t3_dark.selected, t3_dark.sidebar);
        assert!(ratio(t3_dark.text, active_side_dark) >= 7.0);
        assert!(ratio(t3_dark.muted, active_side_dark) >= 4.5);
        assert!(ratio(t3_dark.faint, active_side_dark) >= 4.5);

        // T3 Code Light: elevated neutral macOS-style sidebar + flush pure light paper canvas.
        set(Look { dark: false, theme: ThemeRef::built_in(Theme::T3Code), accent: Theme::T3Code.accent(), contrast: false, dates: (0, 0) });
        assert!(depth::flush_canvas());
        assert_eq!(depth::outer_gutter(), 0.0);
        let t3_light = ink(false);
        assert_eq!(srgb_hex(t3_light.page), "#ffffff");
        assert!(lch_of(t3_light.canvas).0 < lch_of(t3_light.page).0, "T3 Code light sidebar must sit cleanly under pure white paper");
        let active_side_light = blend(t3_light.selected, t3_light.sidebar);
        assert!(ratio(t3_light.text, active_side_light) >= 7.0);
        assert!(ratio(t3_light.faint, active_side_light) >= 4.5);

        set(Look::default());
    }

    #[test]
    fn t3code_flush_tray_mounts_square_from_origin_with_no_top_left_rounding() {
        use rune::{Cx, Env, Runtime};

        struct TrayState {
            dark: bool,
            side_open: bool,
        }
        fn tray_view(s: &TrayState, _cx: &mut Cx<TrayState>) -> El {
            set(Look { dark: s.dark, theme: ThemeRef::built_in(Theme::T3Code), accent: Theme::T3Code.accent(), contrast: false, dates: (0, 0) });
            depth::flush_tray(
                el().key("tray").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)),
                s.dark,
                s.side_open,
            )
        }

        for dark in [true, false] {
            for side_open in [true, false] {
                let mut rt = Runtime::new(
                    TrayState { dark, side_open },
                    tray_view,
                    (1020.0, 820.0),
                    Env { scale: 2.0, system_dark: dark },
                );
                rt.frame(0.0);
                let tray = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some("tray"))
                    .expect("flush tray must mount");
                assert_eq!(tray.rect, [0.0, 0.0, 1020.0, 820.0], "flush tray must cover y=0..bottom flush");
                assert_eq!(depth::FLUSH_TRAY_CORNERS, [0.0; 4]);
            }
        }
        set(Look::default());
    }
}
