//! The login code card, drawn: whose code it is, the code in digits big enough to read across a desk,
//! and Copy. The same card stands in the app's window (`parts::signin`) and over other apps
//! (`native::code_card`); what a press does is `mail::login_card`'s to say. Layout dimensions,
//! timings, and colors are defined in the constants below.
//!
//! The header has three places that never move: the name's, a slot, and Copy's. The slot holds the
//! three dots, and Done in their stead once the code has been copied, so nothing makes room for it.
//! Nothing shrinks under a press, as buttons do elsewhere in the app: Rune draws text a hair smaller
//! with a piece of another letter in it now and then, and these are characters somebody types off.
//!
//! The X sits on the corner, always to be seen and well away from Copy.

use rune::time::Instant;
use rune::{Color, El, Phase, Spring, SpringPair, TextStyle, Transition, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use inbox_core::settings::Accent;

use crate::mail::login_card::{Card, Deck, Press};
use crate::parts::tooltip;
use crate::theme::{self, ty, weight};

pub const WIDTH: f32 = 340.0;
const PAD: f32 = 12.0;
const INNER: f32 = WIDTH - 2.0 * PAD;
const RADIUS: f32 = 20.0;
/// The name and the buttons; and under them the domain, on a line of its own.
const HEAD: f32 = 32.0;
const DOMAIN: f32 = 18.0;
const AIR: f32 = 10.0;
const CELL: f32 = 48.0;
/// A row of one of two codes (name and code, the domain under them), and what's between them.
const ROW: f32 = 42.0 + DOMAIN;
const BETWEEN_ROWS: f32 = 13.0;
/// The line for those that don't fit.
const REST: f32 = 24.0;
const ONE: f32 = 2.0 * PAD + HEAD + DOMAIN + AIR + CELL;
const WARNING: f32 = 154.0;
/// The buttons, the slot beside them (Done's width, planned from the start) and what's left for the
/// name. The domain has the whole width beside the tile: nothing stands on its line, so it never moves,
/// shrinks or meets a button.
const BUTTON: (f32, f32) = (84.0, 32.0);
const SLOT: f32 = 62.0;
const GAP: f32 = 6.0;
const TILE: f32 = 32.0;
const NAME: f32 = INNER - TILE - AIR - GAP - SLOT - APART - BUTTON.0;
const WIDE: f32 = INNER - TILE - AIR;
/// The three dots' button, at the slot's end.
const DOTS: f32 = 28.0;
/// Between Done and Copy: far enough that one isn't pressed for the other.
const APART: f32 = 10.0;
const MENU: f32 = 256.0;
/// Room over the card for its menu.
const MENU_ROOM: f32 = 200.0;
/// The tallest the card gets.
const TALLEST: f32 = 2.0 * PAD + 2.0 * ROW + BETWEEN_ROWS + REST;

/// Colours: a digit, a button. The springs here have no bounce and land in about their duration.
const TURN: Spring = Spring::new(0.12, 0.0);
const COMES: Spring = Spring::new(0.20, 0.0);
pub const GOES: Spring = Spring::new(0.12, 0.0);
/// The card changing height, its foot staying put.
const RESIZE: Spring = Spring::new(0.15, 0.0);

const DIGIT: TextStyle = TextStyle::new(28.0, 600.0).lh(34.0).features("'tnum' 1");

/// How tall the card is with what it shows.
pub fn height(d: &Deck) -> f32 {
    match d.cards().len() {
        _ if d.warned => WARNING,
        0 | 1 => ONE,
        2 => 2.0 * PAD + 2.0 * ROW + BETWEEN_ROWS,
        _ => TALLEST,
    }
}

fn green(dark: bool) -> (Color, Color) {
    let ink = theme::accent(Accent::Green, dark);
    (ink, ink.alpha(if dark { 0.18 } else { 0.12 }))
}

/// A code in the groups it's read in: by its own hyphens, else halves from six characters up.
fn groups(code: &str) -> (Vec<String>, bool) {
    if code.contains('-') {
        return (code.split('-').filter(|g| !g.is_empty()).map(str::to_owned).collect(), true);
    }
    let n = code.chars().count();
    if !(6..=8).contains(&n) {
        return (vec![code.to_owned()], false);
    }
    // Seven is 3 and 4.
    (vec![code.chars().take(n / 2).collect(), code.chars().skip(n / 2).collect()], false)
}

/// "4 8 2 9 1 3".
fn spelled(code: &str) -> String {
    code.chars().filter(|c| *c != '-').map(String::from).collect::<Vec<_>>().join(" ")
}

/// What a screen reader says as it comes: the code too, unless it's dots.
pub fn spoken(c: &Card) -> String {
    let from = c.domain.as_ref().map(|d| format!(", from {d}")).unwrap_or_default();
    if c.hidden { format!("{} login code{from}", c.service) } else { format!("{} login code {}{from}", c.service, spelled(&c.code)) }
}

/// Whose code it is, as anybody can write it: whole on hover.
fn name(k: &Kit, c: &Card) -> El {
    let i = theme::ink(k.dark);
    text(c.service.clone()).key("login-card-who").font(weight(ty::CONTROL, 600.0).lh(18.0)).color(i.text).w(NAME).truncate().help(c.service.clone()).a11y_hidden()
}

/// And always the domain it was proven to come from, which nobody else can write. It stands out where
/// the name doesn't say it.
fn domain(k: &Kit, c: &Card) -> El {
    let i = theme::ink(k.dark);
    let line = row().h(DOMAIN).items_end().a11y_hidden().child(el().w(TILE + AIR));
    match &c.domain {
        Some(d) => {
            let (font, color) = if says_domain(&c.service, d) { (ty::META, i.muted) } else { (weight(ty::META, 560.0), i.text) };
            line.help(d.clone()).child(text(ending(d, font, WIDE)).font(font).color(color))
        }
        None => line.child(text("Login code").font(ty::META).color(i.muted)),
    }
}

/// "The Harbor Team" says harbor.example. "Harbor" doesn't say harbor-login.example.
fn says_domain(name: &str, domain: &str) -> bool {
    let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let label = plain(domain.split('.').next().unwrap_or_default());
    !label.is_empty() && plain(name).contains(&label)
}

/// `s` as wide as `room` at most, cut at its front: a domain's end is whose it really is.
fn ending(s: &str, font: TextStyle, room: f32) -> String {
    let fits = |s: &str| rune::text::measure(s, &[], font, None).0 <= room;
    if fits(s) {
        return s.to_owned();
    }
    s.char_indices().skip(1).map(|(at, _)| format!("…{}", &s[at..])).find(|s| fits(s)).unwrap_or_default()
}

/// Runs `press` as the button goes down, not as it comes up. A keyboard's or a screen reader's press
/// has no "down", and comes by `on_press`; the one that follows a pointer's own is let go.
fn at_once<S: 'static>(e: El, act: impl Fn(&mut S, &mut Tx) + Clone + 'static) -> El {
    thread_local! {
        static DOWN: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    }
    let down = act.clone();
    e.on_drag(move |s: &mut S, d, tx| match d.phase {
        Phase::Down => {
            DOWN.set(Some(Instant::now()));
            down(s, tx);
        }
        // Not a change of ours: one here would land the running colours at once.
        Phase::Move | Phase::Up => tx.live_only(),
    })
    .on_press_tx(move |s: &mut S, tx| {
        if DOWN.take().is_none_or(|at| at.elapsed().as_secs() >= 10) {
            act(s, tx);
        }
    })
}

/// How tall the place is that the card and its menu stand in, at its foot. One size with or without
/// them: a place that grew would carry the card along as it comes.
pub const PLACE: f32 = MENU_ROOM + TALLEST;

/// The card with its menu, at the foot of their place. `on` is every press on it.
pub fn view<S: 'static>(k: &Kit, d: &Deck, now: Instant, on: impl Fn(&mut S, Press, &mut Tx) + Clone + 'static) -> El {
    let place = col().key("login-card-place").w(WIDTH).h(PLACE).justify_end().items_end().gap(8.0);
    let Some(first) = d.cards().first() else { return place };
    let i = theme::ink(k.dark);
    let (inside, label) = if d.warned {
        (warning(k, first, &on), format!("{} login code: don't give it to anyone", first.service))
    } else if d.cards().len() == 1 {
        (one(k, d, first, now, &on), spoken(first))
    } else {
        (several(k, d, now, &on), d.on_screen().map(|(_, c)| spoken(c)).collect::<Vec<_>>().join(", "))
    };
    let close = {
        let on = on.clone();
        row()
            .key("login-card-close")
            .role("button")
            .label("Close and keep the email")
            .help(tooltip::unless_touch("Close".to_owned()))
            // Thirty points to press, all the more of them outside the card, where nothing else is.
            .absolute(-14.0, -14.0)
            .size(30.0, 30.0)
            .justify_end()
            .items_end()
            .hit()
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .radius(15.0)
            .cursor(rune::Cursor::Pointer)
            .child(
                row()
                    .size(24.0, 24.0)
                    .center()
                    .radius(12.0)
                    .fill(i.float)
                    .border(1.0, i.edge)
                    .shadow(1.0, 4.0, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.18 })
                    .child(icon(&glyphs::CLOSE, 12.0).color(i.muted).group_color(i.text).a11y_hidden()),
            )
            .on_press_tx(move |s: &mut S, tx| on(s, Press::Close, tx))
    };
    let pointer = on.clone();
    let card = el()
        .key("login-card")
        .on_hover_change(move |s: &mut S, over, tx| pointer(s, Press::Pointer(over), tx))
        .role("status")
        .label(label)
        .w(WIDTH)
        .h(height(d))
        .hit()
        .motion(RESIZE)
        .transition(Transition::offset(0.0, 12.0).combined(Transition::opacity()).springs(SpringPair::new(COMES, GOES)))
        .child(inside)
        .child(close);
    place.children((d.menu && !d.warned).then(|| menu(k, first, &on))).child(sheet(card, k.dark, RADIUS))
}

/// Raised over other apps: a sheet's shadow, since a float's is made for the app's own ground.
fn sheet(e: El, dark: bool, radius: f32) -> El {
    let i = theme::ink(dark);
    theme::depth::shadows(dark, theme::depth::Tier::Sheet, i.specular).into_iter().fold(e.radius(radius).fill(i.float).border(1.0, i.edge), El::box_shadow)
}

/// What's in the card. When it becomes something else, what was there goes at once and the new comes up
/// from partly there: faded over each other, two codes can't be read, and from nothing the card would
/// blink empty.
fn content(key: String) -> El {
    col().key(key).absolute(PAD, PAD).w(INNER).transition(swapped())
}

fn swapped() -> Transition {
    let mut comes = Transition::opacity().springs(SpringPair::new(TURN, Spring::NONE));
    comes.insertion.opacity = 0.7;
    comes
}

fn tile(k: &Kit, name: &str) -> El {
    let i = theme::ink(k.dark);
    let letter: String = name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default();
    row().size(TILE, TILE).center().radius(8.0).fill(i.avatar).a11y_hidden().child(text(letter).font(weight(ty::CONTROL, 600.0)).color(i.avatar_text))
}

/// Whose it is. Pressing it opens the menu too, which the three dots make way for once it's copied.
fn who<S: 'static>(k: &Kit, c: &Card, on: &(impl Fn(&mut S, Press, &mut Tx) + Clone + 'static)) -> El {
    let i = theme::ink(k.dark);
    let on = on.clone();
    row()
        .key("login-card-from")
        .role("button")
        .label(format!("{}, more", c.service))
        .h(HEAD)
        .center_y()
        .gap(AIR)
        .radius(theme::craft::KEY)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .cursor(rune::Cursor::Pointer)
        .child(tile(k, &c.service))
        .child(name(k, c))
        .on_press_tx(move |s: &mut S, tx| on(s, Press::Menu, tx))
}

fn copy<S: 'static>(k: &Kit, c: &Card, at: usize, now: Instant, on: &(impl Fn(&mut S, Press, &mut Tx) + Clone + 'static)) -> El {
    let i = theme::ink(k.dark);
    let (ink, fill) = green(k.dark);
    let said = c.says_copied(now);
    let on = on.clone();
    let font = weight(ty::CONTROL, 560.0);
    // Rune fades in every new element that doesn't say otherwise, each on its own.
    let whole = |e: El| e.transition(Transition::none());
    let face = |key: &'static str| row().key(key).absolute(0.0, 0.0).size(BUTTON.0, BUTTON.1).center().radius(theme::craft::KEY).a11y_hidden();
    // The words change in one picture, both ways: laid over each other, neither can be read. Copy comes
    // back from partly there, since nobody pressed anything then. Once the code has been copied it's
    // no longer the one thing to do, so it comes back quiet.
    let mut back = Transition::opacity().springs(SpringPair::new(Spring::new(0.15, 0.0), Spring::NONE));
    back.insertion.opacity = 0.4;
    let inside = if said {
        whole(face("copied").gap(5.0).fill(fill).child(whole(icon(&glyphs::CHECK, 13.0).color(ink))).child(whole(text("Copied").font(font).color(ink))))
    } else if c.copied() {
        face("again").transition(back).fill(i.chip).hover(i.hover).child(whole(text("Copy").font(font).color(i.text)))
    } else {
        // Its hover lightens: the app's own is a shade for light grounds.
        whole(face("copy").fill(i.primary).border(1.0, i.primary_edge).hover(Color::WHITE.alpha(0.12)).child(text("Copy").font(font).color(i.on_primary)))
    };
    let button = row()
        .key(format!("login-card-copy-{at}"))
        .role("button")
        .label(if said { format!("Copied {}'s code", c.service) } else if c.copied() { format!("Copy {}'s code again", c.service) } else { format!("Copy {}'s code", c.service) })
        .size(BUTTON.0, BUTTON.1)
        .radius(theme::craft::KEY)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .cursor(rune::Cursor::Pointer)
        .child(inside);
    at_once(button, move |s: &mut S, tx| on(s, Press::Copy(at), tx))
}

/// The slot beside Copy: the three dots, or Done once the code has been copied.
fn slot<S: 'static>(k: &Kit, d: &Deck, c: &Card, at: usize, on: &(impl Fn(&mut S, Press, &mut Tx) + Clone + 'static)) -> El {
    let i = theme::ink(k.dark);
    let on = on.clone();
    // What leaves goes at once: the two would show through each other.
    let fade = Transition::opacity().springs(SpringPair::new(TURN, Spring::NONE));
    let place = row().w(SLOT).h(BUTTON.1).justify_end().center_y();
    if c.copied() {
        return place.child(
            row()
                .key(format!("login-card-done-{at}"))
                .role("button")
                .label("Done, and mark the email done")
                .help(tooltip::unless_touch("Mark the email done".to_owned()))
                .size(SLOT, BUTTON.1)
                .center()
                .radius(theme::craft::KEY)
                .fill(i.chip)
                .hover(i.hover)
                .press(i.pressed)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .cursor(rune::Cursor::Pointer)
                .transition(fade)
                .child(text("Done").font(weight(ty::CONTROL, 560.0)).color(i.text).a11y_hidden())
                .on_press_tx(move |s: &mut S, tx| on(s, Press::Done(at), tx)),
        );
    }
    if d.cards().len() > 1 {
        return place;
    }
    place.child(
        row()
            .key("login-card-more")
            .role("button")
            .label("More")
            .help(tooltip::unless_touch("More".to_owned()))
            .size(DOTS, DOTS)
            .center()
            .radius(theme::craft::KEY)
            .hover(i.hover)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .transition(fade)
            .child(icon(&crate::icons::MORE, 16.0).color(if d.menu { i.text } else { i.faint }).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx| on(s, Press::Menu, tx)),
    )
}

fn head<S: 'static>(k: &Kit, d: &Deck, c: &Card, now: Instant, on: &(impl Fn(&mut S, Press, &mut Tx) + Clone + 'static)) -> El {
    let buttons = row().w(INNER).h(HEAD).center_y().child(who(k, c, on)).child(el().w(GAP)).child(slot(k, d, c, 0, on)).child(el().w(APART)).child(copy(k, c, 0, now, on));
    col().w(INNER).child(buttons).child(domain(k, c))
}

fn one<S: 'static>(k: &Kit, d: &Deck, c: &Card, now: Instant, on: &(impl Fn(&mut S, Press, &mut Tx) + Clone + 'static)) -> El {
    content(format!("one-{}", c.code)).gap(AIR).child(head(k, d, c, now, on)).child(digits(k, d, c, now, on))
}

/// The code itself: a tile a character, filling with green one after another. Pressing it copies too,
/// or shows it where it's dots.
fn digits<S: 'static>(k: &Kit, d: &Deck, c: &Card, now: Instant, on: &(impl Fn(&mut S, Press, &mut Tx) + Clone + 'static)) -> El {
    let i = theme::ink(k.dark);
    let (ink, fill) = green(k.dark);
    let n = c.code.chars().filter(|x| *x != '-').count();
    let lit = c.green(now, d.calm);
    let letters = c.code.chars().any(char::is_alphabetic);
    let font = TextStyle { size: if n >= 7 { 24.0 } else { DIGIT.size }, ..DIGIT };
    let font = if letters { font.mono() } else { font };
    let (groups, hyphen) = groups(&c.code);
    // Four between tiles, twelve between groups; a hyphen has its own ten.
    let part = if hyphen { 10.0 } else { 4.0 };
    let gaps = 4.0 * (n + groups.len() - 1).saturating_sub(1) as f32 + part * (groups.len() - 1) as f32;
    let wide = ((INNER - gaps) / n.max(1) as f32).floor();
    let mut at = 0;
    let mut cells = Vec::new();
    for (g, group) in groups.iter().enumerate() {
        if g > 0 {
            // The hyphen counts among the code's characters, and turns with its neighbour.
            at += usize::from(hyphen);
            cells.push(row().key(format!("login-card-part-{g}")).w(part).h(CELL).center().children(hyphen.then(|| text("-").font(font).color(i.faint))));
        }
        for ch in group.chars() {
            let on_now = at < lit;
            let mark = if c.hidden { el().size(8.0, 8.0).radius(4.0).fill(if on_now { ink } else { i.text }).motion(TURN) } else { text(ch.to_string()).font(font).color(if on_now { ink } else { i.text }) };
            cells.push(row().key(format!("login-digit-{at}")).w(wide).h(CELL).center().radius(theme::craft::KEY).fill(if on_now { fill } else { fill.alpha(0.0) }).motion(TURN).child(mark));
            at += 1;
        }
    }
    let (on, hidden) = (on.clone(), c.hidden);
    let all = row()
        .key("login-card-code")
        .role("button")
        .label(if hidden { "Show the code".to_owned() } else { format!("Copy {}", spelled(&c.code)) })
        .w(INNER)
        .h(CELL)
        .gap(4.0)
        .justify_center()
        .radius(theme::craft::KEY)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .cursor(rune::Cursor::Pointer)
        .children(cells);
    // Under the green a hover's grey would only muddy it.
    let all = if lit == 0 { all.hover(i.hover) } else { all };
    at_once(all, move |s: &mut S, tx| on(s, if hidden { Press::Show(0) } else { Press::Copy(0) }, tx))
}

/// Two codes, each with its own Copy; and how many more there are.
fn several<S: 'static>(k: &Kit, d: &Deck, now: Instant, on: &(impl Fn(&mut S, Press, &mut Tx) + Clone + 'static)) -> El {
    let i = theme::ink(k.dark);
    let (ink, _) = green(k.dark);
    let mut out = content("several".to_owned());
    for (row_n, (at, c)) in d.on_screen().enumerate() {
        if row_n > 0 {
            out = out.child(el().h(BETWEEN_ROWS).w(INNER).child(el().absolute(0.0, 6.0).w(INNER).h(1.0).fill(i.rule)));
        }
        let shown = if c.hidden { "•".repeat(c.code.chars().filter(|x| *x != '-').count()) } else { groups_shown(&c.code) };
        let font = TextStyle::new(18.0, 600.0).lh(24.0).features("'tnum' 1").tracking(0.4);
        out = out.child(
            col().key(format!("login-row-{}", c.code)).transition(swapped()).w(INNER).h(ROW).child(
                row()
                    .w(INNER)
                    .h(ROW - DOMAIN)
                    .center_y()
                    .child(tile(k, &c.service))
                    .child(el().w(AIR))
                    .child(col().w(NAME).a11y_hidden().child(name(k, c)).child(text(shown).font(font).color(if c.copied() { ink } else { i.text })))
                    .child(el().w(GAP))
                    .child(slot(k, d, c, at, on))
                    .child(el().w(APART))
                    .child(copy(k, c, at, now, on)),
            )
            .child(domain(k, c)),
        );
    }
    let rest = d.cards().len().saturating_sub(2);
    out.children((rest > 0).then(|| row().h(REST).items_end().child(text(format!("{rest} more in Aplos")).font(ty::META).color(i.muted))))
}

fn groups_shown(code: &str) -> String {
    let (groups, hyphen) = groups(code);
    groups.join(if hyphen { "-" } else { " " })
}

/// "I didn't ask for this".
fn warning<S: 'static>(k: &Kit, c: &Card, on: &(impl Fn(&mut S, Press, &mut Tx) + Clone + 'static)) -> El {
    let i = theme::ink(k.dark);
    let button = |key: &'static str, words: &'static str, press: Press| {
        let on = on.clone();
        row()
            .key(key)
            .role("button")
            .label(words)
            .w((INNER - 8.0) / 2.0)
            .h(BUTTON.1)
            .center()
            .radius(theme::craft::KEY)
            .fill(i.chip)
            .hover(i.hover)
            .press(i.pressed)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(text(words).font(weight(ty::CONTROL, 560.0)).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx| on(s, press, tx))
    };
    let said = format!("Don't give this code to anyone. Whoever has it could get into your {} account.", c.service);
    content("warning".to_owned())
        .child(row().h(HEAD).center_y().child(tile(k, &c.service)).child(el().w(AIR)).child(text(c.service.clone()).font(weight(ty::CONTROL, 600.0)).color(i.text).w(INNER - TILE - AIR).truncate()))
        .child(el().h(AIR))
        .child(text(said).font(ty::CONTROL).color(i.text).w_full().wrap().max_lines(2))
        .child(el().h(WARNING - 2.0 * PAD - HEAD - AIR - 40.0 - BUTTON.1))
        .child(row().gap(8.0).child(button("login-card-open", "Open email", Press::OpenEmail)).child(button("login-card-ok", "OK", Press::Close)))
}

fn menu<S: 'static>(k: &Kit, c: &Card, on: &(impl Fn(&mut S, Press, &mut Tx) + Clone + 'static)) -> El {
    let i = theme::ink(k.dark);
    let line = |key: &'static str, words: &'static str, press: Press| {
        let on = on.clone();
        row()
            .key(key)
            .role("menuitem")
            .label(words)
            .w_full()
            .h(32.0)
            .px(10.0)
            .center_y()
            .radius(8.0)
            .hover(i.hover)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(text(words).font(ty::CONTROL).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx| on(s, press, tx))
    };
    let from = c.address.clone().or_else(|| c.domain.clone());
    let menu = col()
        .key("login-card-menu")
        // Over the card's shadow.
        .raise()
        .role("menu")
        .w(MENU)
        .padding(6.0)
        .hit()
        .transition(Transition::opacity().springs(SpringPair::new(Spring::new(0.10, 0.0), Spring::new(0.10, 0.0))))
        .children(from.map(|a| row().h(29.0).px(10.0).center_y().child(text(a).font(ty::META).color(i.muted).w_full().truncate())))
        .child(line("login-menu-not-mine", "I didn't ask for this", Press::DidntAsk))
        .child(line("login-menu-open", "Open email", Press::OpenEmail))
        .child(line("login-menu-not-code", "This isn't a login code", Press::NotACode))
        // The one that lasts stands apart.
        .child(el().w_full().h(9.0).child(el().absolute(10.0, 4.0).w(MENU - 32.0).h(1.0).fill(i.rule)))
        .child(line("login-menu-stop", "Stop showing login codes", Press::Stop));
    sheet(menu, k.dark, 14.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_read_in_their_own_groups() {
        for (code, shown) in [("4829", "4829"), ("48291", "48291"), ("482913", "482 913"), ("4829135", "482 9135"), ("48291357", "4829 1357"), ("W3K9-QT2F", "W3K9-QT2F")] {
            assert_eq!(groups_shown(code), shown);
        }
    }

    #[test]
    fn a_name_that_isnt_its_domains_makes_the_domain_stand_out() {
        for (name, domain) in [("Forgeline", "forgeline.example"), ("Kestrel Bank", "kestrelbank.example"), ("The Harbor Team", "harbor.example")] {
            assert!(says_domain(name, domain), "{name} at {domain}");
        }
        for (name, domain) in [("Forgeline", "mail-login.example"), ("Northwind", "northwind-verify.example"), ("Northwind account team", "evil.example")] {
            assert!(!says_domain(name, domain), "{name} at {domain}");
        }
    }
}
