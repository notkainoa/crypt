//! The stage, drawn: one 1000 by 700 sheet of its own points in the middle of the window, scaled
//! down in a smaller one. What moves is placed by `sim.rs` each frame and lands where it's put;
//! the words, buttons and tiles around it come and go on the app's own springs.

use inbox_api::{AiProviderId, SidebarBucket};
use inbox_core::{KeymapPreset, settings::ViewLayout};
use rune::{Color, El, LineCap, Shadow, Shape, Spring, SpringPair, TextStyle, Transition, Tx, canvas, col, el, icon, row, text};
use rune_kit::{Kit, TextInput, glyphs};

use super::open::{new_only, open, sorter};
use super::play::{DECK, GOES, Game, LETTER, Move};
use super::sim::{Air, Pose, STAGE};
use super::{Act, Brain, CARD, Card, FADE, GATE, Open, Phase, SOCKET, Setup, TRAY, kept, known, may_go_on, ready, tray};
use crate::app::App;
use crate::host::Host as _;
use crate::icons;
use crate::mail::{Event, dir::grouped};
use crate::native::{MacChange, Notify};
use crate::onboard::{kit as page_kit, words};
use crate::parts::settings as set;
use crate::shell::Chrome;
use crate::theme::{self, BAND, Craft as _, Ink, craft, ty, weight};

pub const NO_ANSWER: &str = "It didn't answer. Check your connection and try again.";
pub const NOT_SAVED: &str = "That key couldn't be saved, so nothing was turned on. Check it and try again.";

const TITLE: TextStyle = TextStyle::new(28.0, 680.0).lh(34.0).tracking(-0.5);
const LEAD: TextStyle = TextStyle::new(15.0, 450.0).lh(22.0);
const COUNT: TextStyle = TextStyle::new(52.0, 680.0).lh(56.0).tracking(-1.6).features("'tnum' 1");

/// Where the column of words and the buttons stand.
const TITLE_Y: f32 = 94.0;
const LEAD_Y: f32 = 130.0;
const FOOT_Y: f32 = 606.0;

pub fn page(s: &App, k: &Kit, chrome: Chrome) -> Option<El> {
    let x = s.onboard.setup.as_ref()?;
    let i = theme::ink(k.dark);
    let fit = (chrome.width / STAGE.0).min(chrome.height / STAGE.1).min(1.0);
    let (left, top) = (((chrome.width - STAGE.0) / 2.0).round(), ((chrome.height - STAGE.1) / 2.0).round());
    let mut stage = col()
        .key("setup-stage")
        .absolute(left, top)
        .size(STAGE.0, STAGE.1)
        .scale(fit)
        .role("main")
        .transition(Transition::none())
        .on_pointer_move_local(|s: &mut App, p, _| {
            if let Some(x) = &mut s.onboard.setup {
                x.pointer = Some([p.x, p.y]);
            }
        })
        .on_hover_change(|s: &mut App, inside, _| {
            if let Some(x) = s.onboard.setup.as_mut().filter(|x| !inside && x.hand.is_none()) {
                x.pointer = None;
            }
        })
        .on_drag(|s: &mut App, d, _| {
            let Some(x) = &mut s.onboard.setup else { return };
            match d.phase {
                rune::Phase::Down if matches!(x.act, Act::Pour | Act::Sort) => {
                    x.grab([d.x, d.y]);
                }
                rune::Phase::Down => {}
                rune::Phase::Move => x.pointer = Some([d.x, d.y]),
                rune::Phase::Up => x.let_go(),
            }
        });
    // What moves is read out as well: the practice's message, and what each place holds.
    let mut moving = sheet("setup-moving").children(glow(&i, x));
    let fixed = match x.act {
        Act::Pour => {
            moving = moving.children(cards(k, &i, x));
            pour(s, k, &i, x)
        }
        Act::Sort => {
            if x.brain.on() {
                moving = moving.child(ways(&i, x)).children((0..4).map(|n| place(&i, k.dark, x, n)));
            }
            moving = moving.children(cards(k, &i, x)).child(gate_front(k, &i, x));
            sort(s, k, &i, x)
        }
        Act::Play => {
            moving = moving.children(practice(k, &i, x));
            play(k, &i, x)
        }
        Act::Yours => yours(s, k, &i, x),
    };
    // The confetti falls behind the words.
    let air = layer("setup-air").child(canvas(motes(&i, &x.air)).key("setup-motes").size(STAGE.0, STAGE.1));
    stage = stage.child(moving).child(air).children(fixed);
    if x.act != Act::Pour {
        // Not while an AI is being tried: its answer would come to a page that's gone.
        let trying = matches!(x.brain, Brain::Trying(_, _, _));
        stage = stage.child(coming(s, &i)).child(at(80.0, FOOT_Y, 80.0, 30.0, quiet(k, "setup-back", words::BACK, move |s, tx| {
            if s.onboard.setup.as_ref().is_none_or(|x| matches!(x.brain, Brain::Trying(_, _, _))) {
                return;
            }
            let back = s.onboard.setup.as_ref().map_or(Act::Pour, |x| Act::ALL[x.act.nth().saturating_sub(1)]);
            s.setup_go(back, tx);
        }).disabled(trying).layer_opacity(if trying { 0.45 } else { 1.0 })).key("setup-back-at"));
    }
    stage = stage.child(dots(&i, x.act));
    // The first page keeps the first run's streams of mail; after it they're gone, so what's asked
    // has the page to itself.
    let drift = col().key("setup-drift").absolute(0.0, 0.0).w_full().h_full().a11y_hidden().opacity(match x.act {
        Act::Pour => 0.6,
        Act::Sort | Act::Play | Act::Yours => 0.0,
    }).opacity_motion(Spring::new(0.6, 0.0)).children(page_kit::drift(k, chrome, page_kit::column_width(chrome)));
    Some(
        col()
            .key("onboard-page")
            .w_full()
            .h_full()
            .fill(i.page)
            .transition(Transition::asymmetric(Transition::none(), Transition::offset(0.0, -18.0).combined(Transition::opacity())).springs(SpringPair::new(Spring::NONE, Spring::new(0.15, 0.0))))
            .child(drift)
            .child(stage)
            .child(row().key("onboard-band").absolute(0.0, 0.0).w_full().h(BAND).window_drag().a11y_hidden().transition(Transition::none())),
    )
}

/// A sheet over the whole stage whose things are where they're put, each frame, at once.
fn sheet(key: &str) -> El {
    col().key(key.to_owned()).absolute(0.0, 0.0).size(STAGE.0, STAGE.1).instant_changes().transition(Transition::none())
}

/// One that is only to look at.
fn layer(key: &str) -> El {
    sheet(key).a11y_hidden()
}

/// `child` in the middle of a box `w` by `h` whose middle is at (`x`, `y`).
fn at(x: f32, y: f32, w: f32, h: f32, child: El) -> El {
    row().absolute(x - w / 2.0, y - h / 2.0).size(w, h).center().child(child)
}

/// A thing `w` by `h` as its body has it.
fn placed(e: El, p: Pose, w: f32, h: f32) -> El {
    // Turned a hair, it draws in a layer of its own for nothing.
    let r = if p.r.abs() < 0.004 { 0.0 } else { p.r };
    e.absolute(p.x - w / 2.0, p.y - h / 2.0).size(w, h).rotate(r).scale(p.s.max(0.0)).transition(Transition::none())
}

fn head(i: &Ink, key: &str, title: &str, lead: String) -> [El; 2] {
    [
        at(500.0, TITLE_Y, 760.0, 40.0, text(title.to_owned()).font(TITLE).color(i.text).role("heading")).key(format!("{key}-title")).transition(page_kit::rise(1)).enter_delay(page_kit::stagger(0)),
        // The words can change with what's happening: a new sentence takes the old one's place.
        at(500.0, LEAD_Y + 11.0, 680.0, 48.0, col().w_full().h_full().child(text(lead.clone()).font(LEAD).color(i.muted).align(rune::Align::Center).wrap().max_lines(2).w_full().role("status"))).key(format!("{key}-lead-{lead}")).transition(page_kit::rise(2)).enter_delay(page_kit::stagger(1)),
    ]
}

fn button(k: &Kit, key: &str, label: &str, solid: bool, enabled: bool, w: f32, press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let i = theme::ink(k.dark);
    let b = row().key(key.to_owned()).role("button").label(label.to_owned()).w(w).h(40.0).center().radius(10.0).focusable(enabled).focus_ring(2.0, 2.0, i.accent).hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).child(text(label.to_owned()).font(weight(ty::CONTROL, 600.0)).color(if solid { i.on_primary } else { i.text }).a11y_hidden());
    let b = if solid { b.craft_primary(k.dark) } else { b.craft_key(k.dark) };
    if enabled { k.interactive(b.cursor(rune::Cursor::Pointer)).on_press_tx(press) } else { b.disabled(true).layer_opacity(0.45) }
}

fn quiet(k: &Kit, key: &str, label: &str, press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let i = theme::ink(k.dark);
    row().key(key.to_owned()).role("button").label(label.to_owned()).h(30.0).px(6.0).center_y().radius(6.0).focusable(true).focus_ring(2.0, 0.0, i.accent).cursor(rune::Cursor::Pointer).child(text(label.to_owned()).font(ty::CONTROL).color(i.muted).group_color(i.text).a11y_hidden()).on_press_tx(press)
}

/// The act's buttons, side by side in the middle of its foot.
fn foot(key: &str, list: Vec<El>) -> El {
    at(500.0, FOOT_Y, 640.0, 44.0, row().gap(12.0).center_y().children(list)).key(key.to_owned()).transition(page_kit::rise(5)).enter_delay(page_kit::stagger(4))
}

fn dots(i: &Ink, act: Act) -> El {
    let n = act.nth();
    let list = (0..Act::ALL.len()).map(|d| el().key(format!("dot-{d}")).w(if d == n { 22.0 } else { 6.0 }).h(6.0).radius(3.0).fill(if d == n { i.text } else if d < n { i.muted } else { i.edge }).token_motion(Spring::new(0.3, 0.1)));
    at(500.0, 670.0, 120.0, 12.0, row().gap(6.0).center_y().children(list)).key("setup-dots").role("status").label(format!("Step {} of {}", n + 1, Act::ALL.len())).transition(Transition::none())
}

// The mail that's coming.

/// What's here, of about how many, and whether more is coming.
pub(super) fn download(s: &App) -> (usize, Option<usize>, bool) {
    if let Some((x, since)) = s.onboard.setup.as_ref().and_then(|x| Some((x, x.rehearsal?))) {
        return super::scenes::played(x.now - since);
    }
    match crate::onboard::backfill(s) {
        Some(b) => (b.messages, b.of_about, true),
        None => {
            let dir = s.mail.directory();
            let coming = !dir.ready || dir.accounts.iter().any(|a| matches!(a.backfill, inbox_api::BackfillState::NotStarted | inbox_api::BackfillState::Partial) && a.trouble.is_none());
            (dir.accounts.iter().map(|a| a.inventory.messages).sum(), None, coming)
        }
    }
}

/// Why no mail is coming in right now, if it isn't: the inbox has the details and what to press.
fn held_up(s: &App) -> Option<&'static str> {
    if s.onboard.setup.as_ref().is_some_and(|x| x.rehearsal.is_some()) {
        None
    } else if s.mail.away() {
        Some("You're offline. Your mail comes in once you're back.")
    } else {
        s.mail.directory().accounts.iter().any(|a| a.trouble.is_some() || s.mail.has_stopped(&a.info.id)).then_some("Your mail has stopped coming in. Go on, and your inbox says what to do.")
    }
}

/// How the download is doing, small in the corner: it says it's still going, and asks for nothing.
fn coming(s: &App, i: &Ink) -> El {
    let (here, all, coming) = download(s);
    let f = all.filter(|a| *a > 0).map(|a| (here as f32 / a as f32).clamp(0.0, 1.0));
    let held = held_up(s).is_some();
    let words = match (coming || held, f) {
        _ if held => "Download paused".to_owned(),
        (true, Some(f)) => format!("Downloading mail, {}%", (f * 100.0) as u32),
        (true, None) => "Downloading mail".to_owned(),
        (false, _) => "All your mail is here".to_owned(),
    };
    let mark = if coming || held {
        el().size(12.0, 12.0).shape(Shape::new().stroke_with(arc(6.0, 6.0, 5.0, 0.0, std::f32::consts::TAU), true, 1.75, LineCap::Round, i.page.mix(i.text, 0.18)).stroke(arc(6.0, 6.0, 5.0, -std::f32::consts::FRAC_PI_2, std::f32::consts::TAU * f.unwrap_or(0.08).max(0.04)), 1.75, i.muted))
    } else {
        icon(&glyphs::CHECK, 13.0).color(i.muted)
    };
    row().absolute(700.0, FOOT_Y - 14.0).size(244.0, 28.0).gap(8.0).center_y().justify_end().role("status").label(words.clone()).child(mark.a11y_hidden()).child(text(words).font(TextStyle { features: "'tnum' 1", ..ty::META }).color(i.muted).a11y_hidden()).key("setup-coming").transition(Transition::opacity())
}

fn cards(k: &Kit, i: &Ink, x: &Setup) -> Vec<El> {
    x.cards.iter().map(|c| card(k, i, x, c)).collect()
}

fn card(k: &Kit, i: &Ink, x: &Setup, c: &Card) -> El {
    let (w, h) = CARD;
    let held = c.phase == Phase::Held;
    let seen = match c.phase {
        Phase::Filed(_) | Phase::Under(_) if x.still => 0.0,
        Phase::Filed(at) => 1.0 - ((x.now - at - 0.12) / 0.2).clamp(0.0, 1.0) as f32,
        Phase::Under(at) => 1.0 - ((x.now - at) / (FADE - 0.05)).clamp(0.0, 1.0) as f32,
        Phase::Pile | Phase::Held | Phase::Gate(_) if x.still => 1.0,
        Phase::Pile | Phase::Held | Phase::Gate(_) => ((x.now - c.born) / 0.14).clamp(0.0, 1.0) as f32,
    };
    let reading = matches!(c.phase, Phase::Gate(Some(_)));
    let mut e = row().key(format!("card-{}", c.id)).radius(14.0).px(12.0).gap(11.0).center_y();
    e = craft::key_on(e, k.dark, if k.dark { i.raised } else { i.float });
    if held || reading {
        e = e.box_shadow(Shadow { y: 12.0, blur: 28.0, color: Color::BLACK.alpha(if k.dark { 0.4 } else { 0.14 }), ..Shadow::default() });
    }
    if reading && matches!(x.brain, Brain::On(Some(_), _)) {
        e = e.border(1.5, i.accent);
    }
    e = e.child(face(k, &c.letter.who, 34.0)).child(
        col().grow(1.0).min_w(0.0).gap(1.0).child(text(c.letter.who.clone()).font(weight(ty::UI, 620.0)).color(i.text).truncate()).child(text(c.letter.subject.clone()).font(TextStyle::new(12.5, 400.0).lh(17.0)).color(i.muted).truncate()),
    );
    placed(e, c.body.now, w, h).opacity(seen).a11y_hidden()
}

/// A sender's initials on a colour of their own, the same one each time.
fn face(k: &Kit, who: &str, size: f32) -> El {
    let hue = (who.bytes().fold(11u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b))) % 360) as f32;
    let (l, c, ink) = if k.dark { (0.5, 0.1, Color::WHITE) } else { (0.62, 0.12, Color::WHITE) };
    row().size(size, size).min_w(size).radius(size / 2.0).center().fill(rune::oklcha(l, c, hue, 1.0)).child(text(inbox_core::format::initials(who)).font(TextStyle::new(size * 0.36, 650.0).lh(size * 0.42)).color(ink)).a11y_hidden()
}

/// A little light behind the AI at work: it swells with each message read.
fn glow(i: &Ink, x: &Setup) -> Option<El> {
    if x.act != Act::Sort || !matches!(x.brain, Brain::On(Some(_), _) | Brain::Trying(_, _, _)) {
        return None;
    }
    let (at, r, a) = (x.plug.now, 230.0, 0.09 + x.hum.min(1.0) * 0.05);
    let c = i.accent;
    Some(el().key("setup-glow").absolute(at.x - r, at.y - r).size(r * 2.0, r * 2.0).radial_gradient([0.5, 0.5], r, [(0.0, c.alpha(a)), (0.45, c.alpha(a * 0.42)), (1.0, c.alpha(0.0))]).transition(Transition::opacity()).a11y_hidden())
}

fn pour(s: &App, k: &Kit, i: &Ink, x: &Setup) -> Vec<El> {
    let (here, all, coming) = download(s);
    let shown = x.counted.round() as usize;
    let held = held_up(s);
    // A mailbox with nothing in it: no count of nothing, and nothing to wait for.
    let empty = here == 0 && !coming && held.is_none();
    let words = match (here, all, coming) {
        _ if held.is_some() => held.unwrap_or_default().to_owned(),
        (0, _, true) => "Connecting to your mail…".to_owned(),
        (_, Some(all), true) => format!("of about {} messages", grouped(all)),
        (_, None, true) => "messages so far".to_owned(),
        (1, _, false) => "message, and that's all of it".to_owned(),
        (_, _, false) => "messages, and that's all of them".to_owned(),
    };
    let f = all.filter(|a| *a > 0).map(|a| (shown as f32 / a as f32).clamp(0.0, 1.0));
    if empty || (here == 0 && held.is_some()) {
        let (title, lead) = held.map_or(("You're connected", "There's no mail here yet. It shows up as it arrives."), |held| ("Your mail is on its way", held));
        let mut out = Vec::from(head(i, "setup-pour", title, lead.to_owned()));
        out.push(at(500.0, 300.0, 120.0, 120.0, icon(&icons::TRAY, 64.0).color(i.faint)).key("setup-empty").transition(page_kit::rise(2)).enter_delay(page_kit::stagger(2)));
        out.push(foot("setup-foot-pour", vec![button(k, "setup-next-pour", words::CONTINUE, true, true, 240.0, |s, tx| s.setup_go(Act::Sort, tx))]));
        return out;
    }
    let lead = if held.is_some() { "You can carry on with the setup." } else if x.cards.is_empty() { "This only takes a moment to start." } else if x.thrown { "It keeps coming while you set things up." } else { "Grab one while you wait." };
    let mut out = Vec::from(head(i, "setup-pour", "Here comes your mail", lead.to_owned()));
    if here > 0 {
        out.push(at(500.0, 424.0, 760.0, 60.0, text(grouped(shown)).font(COUNT).color(i.text)).key("setup-count").instant_changes().transition(page_kit::rise(2)).enter_delay(page_kit::stagger(2)));
    }
    out.push(at(500.0, 464.0, 760.0, 24.0, text(words.clone()).font(LEAD).color(i.muted).role("status")).key(format!("setup-pour-of-{words}")).transition(Transition::opacity()).enter_delay(page_kit::stagger(2)));
    if let Some(f) = f {
        let w = 200.0;
        out.push(at(500.0, 494.0, w, 4.0, row().size(w, 4.0).radius(2.0).fill(i.edge).child(el().w((w * f).max(4.0)).h(4.0).radius(2.0).fill(i.accent))).key("setup-pour-bar").instant_changes().a11y_hidden());
    }
    out.push(foot("setup-foot-pour", vec![button(k, "setup-next-pour", words::CONTINUE, true, true, 240.0, |s, tx| s.setup_go(Act::Sort, tx))]));
    out
}

// The sorter.

fn arc(cx: f32, cy: f32, r: f32, from: f32, sweep: f32) -> Vec<[f32; 2]> {
    let n = ((sweep.abs() * r / 4.0).ceil() as usize).clamp(8, 90);
    (0..=n).map(|p| from + sweep * p as f32 / n as f32).map(|a| [cx + a.cos() * r, cy + a.sin() * r]).collect()
}

/// What the sorting is drawn in: the accent once an AI has it, ink for the app's own rules, and
/// grey while nothing does.
fn live(i: &Ink, x: &Setup) -> Color {
    match x.brain {
        Brain::On(Some(_), _) | Brain::Trying(_, _, _) => i.accent,
        Brain::On(None, _) => i.text,
        Brain::Pick(_) | Brain::Refused(_, _) => i.faint,
    }
}

/// Behind the mail: one thin line from the deck, by the place it's read, to each place. The one a
/// message goes down lights up for it.
fn ways(i: &Ink, x: &Setup) -> El {
    let ink = live(i, x);
    let mut sh = Shape::new();
    let rest = i.page.mix(i.text, 0.12);
    let from = if x.shown_all() { GATE.x + 46.0 } else { 296.0 };
    sh = sh.line([from, GATE.y], [GATE.x + 142.0, GATE.y], 1.5, LineCap::Round, rest);
    let mut list: Vec<(f32, usize)> = (0..4).map(|n| (lit(x, n), n)).collect();
    // The lit one is drawn over the others.
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (hot, n) in list {
        let slot = tray(n);
        let (ax, bx) = (GATE.x + 142.0, slot.x - TRAY.0 / 2.0);
        let way: Vec<[f32; 2]> = (0..=28).map(|p| p as f32 / 28.0).map(|u| [ax + (bx - ax) * u, GATE.y + (slot.y - GATE.y) * (u * u * (3.0 - 2.0 * u))]).collect();
        sh = sh.stroke(way, 1.5 + hot * 0.5, rest.mix(ink, hot));
    }
    col().key("setup-ways").absolute(0.0, 0.0).size(STAGE.0, STAGE.1).shape(sh).opacity(come(x, 0)).transition(Transition::none()).a11y_hidden()
}

/// How far in the `n`th place is (0 to 1): they come with the first of the mail, one after another.
fn come(x: &Setup, n: usize) -> f32 {
    match x.brain {
        Brain::On(_, _) if x.still => 1.0,
        Brain::On(_, since) => ((x.now - since - 0.25 - 0.07 * n as f64) / 0.35).clamp(0.0, 1.0) as f32,
        _ => 0.0,
    }
}

/// How lit a place is (0 to 1): as the message being read turns out to be its, and until just after
/// it has landed.
fn lit(x: &Setup, n: usize) -> f32 {
    let aimed = x.aim().filter(|a| a.0 == n).map_or(0.0, |a| a.1);
    let p = x.places[n];
    let landed = if p.landed == 0 { 0.0 } else { (1.0 - (x.now - p.at) as f32 / 0.45).clamp(0.0, 1.0) };
    aimed.max(landed)
}

/// Over the mail: the AI (or the app itself), or the empty socket while none is picked.
fn gate_front(k: &Kit, i: &Ink, x: &Setup) -> El {
    let size = 92.0;
    if x.brain.picked().is_none() && !x.brain.on() {
        let ring = row().center().radius(size / 2.0).fill(i.page).border(1.5, i.faint).border_dash(5.0, 5.0).child(icon(&glyphs::SPARKLE, 26.0).color(i.faint));
        return placed(ring, SOCKET, size, size).key("setup-socket").a11y_hidden();
    }
    let mut socket = row().key("setup-plug").center().radius(size / 2.0);
    socket = craft::key_on(socket, k.dark, if k.dark { i.raised } else { i.float });
    if matches!(x.brain, Brain::Trying(_, _, _) | Brain::On(Some(_), _)) {
        socket = socket.border(1.5, i.accent);
    }
    // It breathes while it's being asked.
    let breath = if matches!(x.brain, Brain::Trying(_, _, _)) && !x.still { 1.0 + 0.025 * (x.now * 5.0).sin() as f32 } else { 1.0 };
    let p = x.plug.now;
    placed(socket.child(x.brain.picked().map_or_else(|| icon(&crate::logos::ENVELOPE_FILLED, 46.0).color(i.text), |p| logo(k, p, 46.0))), p.scaled(p.s * breath), size, size).a11y_hidden()
}

fn place_icon(b: SidebarBucket) -> &'static rune::Icon {
    match b {
        SidebarBucket::Home => &icons::TRAY,
        SidebarBucket::ReceiptsRecords => &icons::RECEIPTS,
        SidebarBucket::Newsletters => &icons::NEWSLETTERS,
        SidebarBucket::EverythingElse => &icons::EVERYTHING_ELSE,
    }
}

/// A well's floor with nothing of what's behind it showing through.
fn sunk(i: &Ink, dark: bool) -> Color {
    if dark { i.page.mix(Color::BLACK, 0.4) } else { i.page.mix(i.text, 0.045) }
}

fn place(i: &Ink, dark: bool, x: &Setup, n: usize) -> El {
    let b = SidebarBucket::ALL[n];
    let p = x.places[n];
    let hot = lit(x, n);
    let ink = live(i, x);
    let e = row()
        .key(format!("setup-place-{n}"))
        .px(16.0)
        .gap(12.0)
        .center_y()
        .radius(16.0)
        .fill(sunk(i, dark))
        .border(1.0, i.well_edge.mix(ink, hot))
        .child(icon(place_icon(b), 20.0).color(if p.landed > 0 { i.text } else { i.muted }).a11y_hidden())
        .child(text(b.label()).font(weight(ty::CONTROL, 560.0)).color(if p.landed > 0 { i.text } else { i.muted }).grow(1.0).min_w(0.0).truncate().a11y_hidden())
        .child(text(grouped(x.count(n))).font(TextStyle { features: "'tnum' 1", ..TextStyle::new(20.0, 650.0).lh(24.0).tracking(-0.3) }).color(if p.landed > 0 { i.text } else { i.faint }).a11y_hidden());
    let come = come(x, n);
    let e = e.role("group").label(format!("{}: {}", b.label(), grouped(x.count(n))));
    let away = 1.0 - come * (2.0 - come);
    let slot = tray(n);
    placed(e, Pose { x: slot.x + away * 24.0, ..slot }, TRAY.0, TRAY.1).opacity(come)
}

pub fn name(p: AiProviderId) -> (&'static str, &'static str) {
    match p {
        AiProviderId::Gemini => ("Gemini", "Google"),
        AiProviderId::Anthropic => ("Claude", "Anthropic"),
        AiProviderId::OpenAi => ("OpenAI", "GPT models"),
        AiProviderId::OpenRouter => ("OpenRouter", "Many models"),
        AiProviderId::Ollama => ("Ollama", concat!("On ", mac!())),
        AiProviderId::OpenCode => ("OpenCode", "Its models"),
        AiProviderId::AppleIntelligence => ("Apple Intelligence", concat!("On ", mac!())),
    }
}

/// The key was tried and turned down.
pub fn refused(p: AiProviderId) -> String {
    format!("{} didn't accept that key. Check it and paste it again.", name(p).0)
}

/// Its logo where the app has the artwork, else what it is: a way to many, or this Mac.
fn logo(k: &Kit, p: AiProviderId, size: f32) -> El {
    let i = theme::ink(k.dark);
    let art = match p {
        AiProviderId::Gemini => &crate::logos::GOOGLE,
        AiProviderId::Anthropic => &crate::logos::CLAUDE,
        AiProviderId::OpenAi => &crate::logos::OPENAI,
        AiProviderId::OpenCode => if k.dark { &crate::logos::OPENCODE_DARK } else { &crate::logos::OPENCODE },
        AiProviderId::OpenRouter => &icons::ROUTES,
        AiProviderId::Ollama | AiProviderId::AppleIntelligence => &icons::LAPTOP,
    };
    icon(art, size).color(i.text).a11y_hidden()
}

const TILE: (f32, f32) = (172.0, 54.0);
const TILE_GAP: f32 = 10.0;
/// The middle of the `n`th provider's tile: rows of three, the last one in the middle.
pub fn tile(n: usize, of: usize) -> Pose {
    let across = (of - n / 3 * 3).min(3);
    Pose::at(500.0 + ((n % 3) as f32 - (across as f32 - 1.0) / 2.0) * (TILE.0 + TILE_GAP), 344.0 + (n / 3) as f32 * (TILE.1 + TILE_GAP))
}

/// Where the quiet line for one without a tile is.
pub const QUIET: Pose = Pose::at(500.0, 566.0);

fn brains(s: &App, k: &Kit, i: &Ink, x: &Setup) -> El {
    let picked = x.brain.picked();
    let busy = matches!(x.brain, Brain::Trying(_, _, _)) || !known(s, x);
    let first = tile(0, x.offered.len());
    let r = col().key("setup-brains").absolute(first.x - TILE.0 / 2.0, first.y - TILE.1 / 2.0).gap(TILE_GAP).items_center().role("radiogroup").label("AI provider").focus_group().transition(page_kit::rise(3)).enter_delay(page_kit::stagger(2));
    let mut rows: [Vec<El>; 2] = [Vec::new(), Vec::new()];
    for (n, p) in x.offered.iter().copied().enumerate() {
        let on = picked == Some(p);
        let (title, by) = name(p);
        let mut c = row()
            .key(format!("setup-ai-{}", p.slug()))
            .role("radio")
            .label(format!("{title}, {by}"))
            .checked(on)
            .position_in_set(n + 1, x.offered.len())
            .size(TILE.0, TILE.1)
            .px(14.0)
            .gap(11.0)
            .center_y()
            .radius(14.0)
            .focusable(!busy)
            .focus_selected(on || (picked.is_none() && n == 0))
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .craft_key(k.dark)
            // Its logo is in the socket while it's picked: the tile keeps the place it left.
            .child(row().size(22.0, 22.0).center().opacity(if on { 0.25 } else { 1.0 }).child(logo(k, p, 22.0)))
            .child(text(title).font(weight(ty::CONTROL, 580.0)).color(i.text).a11y_hidden());
        if on {
            c = c.border(1.5, i.accent);
        }
        let c = if busy { c.disabled(true) } else { k.interactive(c).on_press_tx(move |s: &mut App, tx: &mut Tx| s.setup_pick(p, tx)) };
        rows[n / 3].push(c);
    }
    r.children(rows.map(|c| row().gap(TILE_GAP).children(c)))
}

fn sort(s: &App, k: &Kit, i: &Ink, x: &Setup) -> Vec<El> {
    let mut out = Vec::new();
    let Brain::On(with, _) = x.brain else {
        out.extend(head(i, "setup-pick", "Want AI to sort it?", "It files mail as it lands, sums up long threads and drafts replies.".to_owned()));
        out.push(brains(s, k, i, x));
        let picked = x.brain.picked();
        let busy = matches!(x.brain, Brain::Trying(_, _, _));
        if let Some(p) = picked.filter(|p| p.needs_key()) {
            let turned_down = matches!(&x.brain, Brain::Refused(_, why) if *why == refused(p));
            let hint = if kept(s, p) && !turned_down { "Your saved key".to_owned() } else { format!("Paste your {} API key", name(p).0) };
            let field = TextInput::new(&s.mail.ai_key_input)
                .placeholder(&hint)
                .label("API key")
                .width(None)
                .height(38.0)
                .text_style(ty::CONTROL)
                .secure()
                .invalid(matches!(x.brain, Brain::Refused(_, _)))
                .disabled(busy)
                .on_edit(|s: &mut App| &mut s.mail.ai_key_input)
                .on_change(|s: &mut App, tx: &mut Tx| {
                    if let Some(x) = &mut s.onboard.setup {
                        if let Brain::Refused(p, _) = x.brain {
                            x.brain = Brain::Pick(Some(p));
                        }
                        x.hum = 0.6;
                    }
                    s.accounts.revision += 1;
                    tx.settle();
                })
                .on_submit(|s: &mut App, tx: &mut Tx| {
                    // (With nothing typed it's the key saved before that Return would turn on.)
                    if !s.mail.ai_key_input.text.trim().is_empty() || s.setup_may_press(tx) {
                        s.setup_turn_on(tx);
                    }
                })
                .build(k)
                .key("setup-ai-key")
                .w(364.0);
            out.push(at(500.0, 474.0, 364.0, 40.0, field).key("setup-key-at").transition(page_kit::rise(3)));
        }
        if picked == Some(AiProviderId::OpenCode) {
            out.push(at(500.0, 474.0, 560.0, 40.0, opencode(s, k, i, x)).key("setup-open-at").transition(page_kit::rise(3)));
        } else if !busy && known(s, x) && !x.offered.contains(&AiProviderId::OpenCode) {
            let other = quiet(k, "setup-ai-open_code", "Use OpenCode instead", |s, tx| s.setup_pick(AiProviderId::OpenCode, tx));
            out.push(at(QUIET.x, QUIET.y, 240.0, 24.0, other).key("setup-open-quiet").transition(Transition::opacity()));
        }
        let (words, wrong) = match &x.brain {
            Brain::Refused(_, why) => (why.clone(), true),
            Brain::Trying(p, _, _) => (format!("Asking {}…", name(*p).0), false),
            _ if !known(s, x) => ("Looking up your AI settings…".to_owned(), false),
            _ => match picked {
                // What Settings says of it, before it's turned on.
                Some(AiProviderId::Gemini) => (format!("{} {}", sends(s, x, AiProviderId::Gemini), crate::words::GOOGLE_FREE_KEY), false),
                Some(AiProviderId::OpenCode) => open_note(s, x),
                Some(p) => (sends(s, x, p), false),
                None => (concat!("No AI is on. Without one, ", mac!(), " sorts your mail by simple rules and sends it nowhere.").to_owned(), false),
            },
        };
        // (Wide enough that what goes where, and what Google may do with it, is never cut short.)
        out.push(at(500.0, 530.0, 700.0, 60.0, text(words.clone()).font(ty::UI).color(if wrong { k.c.danger.fg } else { i.muted }).align(rune::Align::Center).wrap().max_lines(3).w_full().role("status")).key(format!("setup-note-{words}")).transition(Transition::opacity()));
        out.push(foot(
            "setup-foot-pick",
            vec![
                button(k, "setup-no-ai", "Not now", false, !busy && may_go_on(s, x), 150.0, |s, tx| s.setup_no_ai(tx)),
                button(k, "setup-turn-on", "Turn on AI", true, !busy && known(s, x) && picked.is_some_and(|p| ready(s, p)), 200.0, |s, tx| {
                    if s.setup_may_press(tx) {
                        s.setup_turn_on(tx);
                    }
                }),
            ],
        ));
        return out;
    };
    let (title, lead) = match with {
        Some(p) => (format!("{} is on it", name(p).0), if p != AiProviderId::OpenCode {
            reading(s)
        } else {
            let what = match (new_only(s, x), x.by_rules == Some(true)) {
                (true, true) => NEW_ONLY.to_owned(),
                // An AI was on before, and has had some of what's here.
                (true, false) => NEW_SOON.to_owned(),
                (false, _) => reading(s),
            };
            if writes(s, x) { format!("{what} {ASKED_TOO}") } else { what }
        }),
        None => match s.mail.ai_in_use() {
            Some(p) => (
                concat!("Sorted on ", mac!(), ", by simple rules").to_owned(),
                format!("{} stays connected for when you ask, and none of your mail is sent for sorting. You can turn on AI sorting any time in Settings.", name(p).0),
            ),
            None => (
                concat!("Sorted on ", mac!(), ", without AI").to_owned(),
                "Simple rules do it, and none of your mail is sent anywhere. You can add AI any time in Settings.".to_owned(),
            ),
        },
    };
    out.extend(head(i, "setup-on", &title, lead));
    out.push(foot("setup-foot-sort", vec![button(k, "setup-next-sort", words::CONTINUE, true, true, 240.0, |s, tx| s.setup_go(Act::Play, tx))]));
    out
}

/// OpenCode's sorting models see only what lands from now on.
const NEW_ONLY: &str = concat!("New mail goes to it as it lands. What's here already is sorted on ", mac!(), ".");

const NEW_SOON: &str = "New mail goes to it as it lands.";

/// And what else goes there, where OpenCode has a model for drafts (as `AiConfigView::sorting_sends` says it).
const ASKED_TOO: &str = "Opening a mail that asks you something sends it there too, to suggest replies.";

fn writes(s: &App, x: &Setup) -> bool {
    x.rehearsal.is_none() && (s.mail.opencode().status.as_ref().is_some_and(|o| o.writes) || s.mail.ai.config.as_ref().is_some_and(|c| c.provider == AiProviderId::OpenCode && !c.chat_model.is_empty()))
}

/// Said before "Turn on AI" is pressed: all that goes where once it is, in the words Settings has for it
/// (`AiConfigView::sorting_sends`).
fn sends(s: &App, x: &Setup, p: AiProviderId) -> String {
    let mut c = s.mail.ai.config.clone().unwrap_or_default();
    if c.provider != p || x.rehearsal.is_some() {
        // (Picked just now: its own address and models come with the engine's answer.)
        (c.provider, c.custom_base_url, c.chat_model) = (p, None, String::new());
    }
    let all = c.sorting_sends(p == AiProviderId::OpenCode && new_only(s, x), mac!());
    let mut rest = all.chars();
    let first = rest.next().map(|f| f.to_lowercase().to_string()).unwrap_or_default();
    format!("Off until you turn it on. Then {first}{}", rest.as_str())
}

/// The same for OpenCode, or what stands in the way.
fn open_note(s: &App, x: &Setup) -> (String, bool) {
    use crate::words as w;
    let problem = s.mail.opencode().status.as_ref().and_then(|o| o.problem.map(|p| w::opencode_problem(p, o.address.is_some())));
    match open(s, x) {
        Open::On { .. } if sorter(s, x).is_none() => ("Pick the model that sorts your mail.".to_owned(), false),
        Open::On { free } => {
            let what = sends(s, x, AiProviderId::OpenCode);
            (if free { format!("{what} Its free models only sort: for Ask and drafts, connect a provider in OpenCode.") } else { what }, false)
        }
        Open::Starting | Open::Connecting | Open::Looking => (w::OPENCODE_SENDS_NOTHING.to_owned(), false),
        _ if x.rehearsal.is_none() && problem.is_some() => (problem.unwrap_or_default().to_owned(), true),
        Open::Missing => (w::OPENCODE_INSTALL.to_owned(), false),
        Open::Old => (w::OPENCODE_UPDATE.to_owned(), false),
        Open::Stopped | Open::Found => (w::OPENCODE_SENDS_NOTHING.to_owned(), false),
    }
}

/// OpenCode's line, where the others have their key: how it stands, and the one next step; once it's
/// connected, the model it sorts with.
fn opencode(s: &App, k: &Kit, i: &Ink, x: &Setup) -> El {
    use crate::words as w;
    let state = open(s, x);
    let on = matches!(state, Open::On { .. });
    let act = |key: &str, label: &str, solid: bool, event: Event| button(k, key, label, solid, true, if solid { 150.0 } else { 120.0 }, move |s: &mut App, tx: &mut Tx| {
        if s.setup_may_press(tx) {
            s.setup_open(event.clone(), tx);
        }
    }).h(34.0);
    let line = row().gap(12.0).center_y().child(
        row()
            .gap(8.0)
            .center_y()
            .child(el().size(6.0, 6.0).radius(3.0).fill(if on { i.accent } else { i.faint }).a11y_hidden())
            .child(text(state.words()).key("setup-open-state").role("status").font(ty::CONTROL).color(if on { i.text } else { i.muted })),
    );
    match state {
        Open::Missing | Open::Old => line.child(act("setup-open-look", w::OPENCODE_LOOK, false, Event::OpenCodeLook)).child(act("setup-open-get", w::OPENCODE_GET, true, Event::OpenCodeGet)),
        Open::Stopped => line.child(act("setup-open-start", w::OPENCODE_START, true, Event::OpenCodeStart)),
        Open::Found => line.child(act("setup-open-connect", "Connect", true, Event::OpenCodeConnect)),
        Open::Looking | Open::Starting | Open::Connecting => line,
        Open::On { .. } => line.child(models(s, k, x)),
    }
}

fn models(s: &App, k: &Kit, x: &Setup) -> El {
    let now = sorter(s, x).unwrap_or_default();
    let (shown, items) = if x.rehearsal.is_some() {
        (now.clone(), vec![set::AiMenuEntry::Item(now.clone(), now, true)])
    } else {
        let list = s.mail.ai.models.get(&AiProviderId::OpenCode).map_or(&[][..], |l| &l.models);
        let (shown, items, _) = set::model_picker_items(AiProviderId::OpenCode, list, &now, false, false);
        (if shown.is_empty() { "None yet".to_owned() } else { shown }, items)
    };
    set::ai_popup_entries_button::<App>(k, "setup-open-model", "Model for sorting", shown, items, |s: &mut App, model, tx| {
        if s.onboard.setup.as_ref().is_some_and(|x| x.rehearsal.is_none()) {
            s.setup_model(model, tx);
        }
    })
}

/// What the AI is doing now, in the engine's own numbers where it has some.
fn reading(s: &App) -> String {
    let (done, all) = s.mail.ai.progress.as_ref().map_or((0, 0), |t| (t.done, t.done + t.pending));
    if all > 0 && done < all {
        format!("It has read {} of your {} recent messages.", grouped(done as usize), grouped(all as usize))
    } else {
        "It's reading your recent mail. New mail is sorted as it lands.".to_owned()
    }
}

// The practice inbox.

fn message(k: &Kit, i: &Ink, n: usize, starred: Option<f64>, now: f64) -> El {
    let m = &DECK[n];
    let mut star = row().size(26.0, 26.0).center();
    if let Some(at) = starred {
        star = star.scale(1.0 + 0.3 * (-(now - at) as f32 * 9.0).exp()).child(icon(&glyphs::STAR_FILLED, 20.0).color(gold()));
    } else {
        star = star.child(icon(&glyphs::STAR, 18.0).color(i.faint));
    }
    craft::key_on(row().radius(20.0).px(24.0).gap(18.0).center_y(), k.dark, if k.dark { i.raised } else { i.float })
        .box_shadow(Shadow { y: 10.0, blur: 24.0, color: Color::BLACK.alpha(if k.dark { 0.26 } else { 0.08 }), ..Shadow::default() })
        .child(face(k, m.who, 48.0))
        .child(col().grow(1.0).min_w(0.0).gap(3.0).a11y_hidden().child(text(m.who).font(weight(ty::UI, 560.0)).color(i.muted)).child(text(m.subject).font(TextStyle::new(17.0, 650.0).lh(23.0).tracking(-0.2)).color(i.text).truncate()).child(text(m.line).font(ty::CONTROL).color(i.muted).wrap().w_full()))
        .child(star.absolute(LETTER.0 - 48.0, 16.0))
}

fn practice(k: &Kit, i: &Ink, x: &Setup) -> Vec<El> {
    let g = &x.game;
    let (w, h) = LETTER;
    let mut out = Vec::new();
    for n in (g.top..DECK.len()).rev() {
        let mail = placed(message(k, i, n, g.starred[n], g.now).key(format!("setup-mail-{n}")), g.bodies[n].now, w, h);
        // The one on top is what the keys are for; the others wait under it.
        let m = &DECK[n];
        out.push(if n == g.top { mail.role("group").label(format!("{}, message {} of {}: {}. {}", m.who, n + 1, DECK.len(), m.subject, m.line)) } else { mail.a11y_hidden() });
    }
    for l in &g.leaving {
        // Whole as it sets off, so the next one's words don't show through it.
        let left = 1.0 - (((g.now - l.at) / GOES - 0.45) / 0.55).clamp(0.0, 1.0) as f32;
        out.push(placed(message(k, i, l.n, g.starred[l.n], g.now).key(format!("setup-going-{}", l.n)), l.body.now, w, h).opacity(left).a11y_hidden());
    }
    if !g.over() {
        out.extend(Move::ALL.map(|m| cap(k, i, g, m)));
    }
    out
}

/// Where the four keys stand, and how big they are.
const CAPS_Y: f32 = 424.0;
const CAP: f32 = 60.0;
fn cap_x(m: Move) -> f32 {
    500.0 + (m.nth() as f32 - 1.5) * 96.0
}

/// The app's key for `m`, as it's written on a keyboard.
fn key_of(m: Move) -> String {
    crate::keybindings::keys_for(m.command()).first().map(|h| crate::keys::keycaps(h).concat()).unwrap_or_default()
}

/// One of the four keys: it goes down with the real one, and the one to try is lit.
fn cap(k: &Kit, i: &Ink, g: &Game, m: Move) -> El {
    let since = (g.now - g.pressed[m.nth()]).max(0.0) as f32;
    let down = if since < 0.09 { 1.0 } else { (-(since - 0.09) * 16.0).exp() };
    let hint = g.hint() == Some(m);
    let mut c = row().center().radius(14.0);
    c = craft::key_on(c, k.dark, if down > 0.3 { i.chosen } else if k.dark { i.raised } else { i.float });
    if hint {
        c = c.border(1.5, i.accent);
    }
    let c = c.child(text(key_of(m)).font(TextStyle::new(21.0, 620.0).lh(26.0)).color(if hint { i.text } else { i.muted }));
    col().key(format!("setup-cap-{}", m.nth())).absolute(cap_x(m) - 48.0, CAPS_Y).size(96.0, 92.0).items_center().gap(9.0).transition(Transition::none()).child(c.size(CAP, CAP).offset(0.0, down * 2.0)).child(text(m.name()).font(ty::UI).color(if hint { i.text } else { i.muted })).a11y_hidden()
}

/// What to do with the top message, and with which key.
fn coach(g: &Game) -> String {
    let Some(m) = g.hint() else { return String::new() };
    let key = key_of(m);
    match m {
        Move::Done if g.starred[g.top].is_some() => format!("Starred. Now press {key} to finish it."),
        Move::Done => format!("Nothing to do here. Press {key} for Done."),
        Move::Later => format!("Not now? Press {key} to bring it back later."),
        Move::Delete => format!("Junk. Press {key} to delete it."),
        Move::Star => format!("Worth keeping close. Press {key} to star it."),
    }
}

fn play(k: &Kit, i: &Ink, x: &Setup) -> Vec<El> {
    let g = &x.game;
    let mut out = Vec::new();
    if g.over() {
        let words = format!("{} messages in {:.1} seconds. The same keys work on your real mail.", DECK.len(), g.secs());
        let pop = Transition::scale(0.9).allow_small_scale().combined(Transition::opacity()).springs(SpringPair::new(Spring::new(0.45, 0.15), Spring::NONE));
        out.push(at(500.0, 290.0, 700.0, 64.0, text("Inbox zero").font(TextStyle::new(52.0, 700.0).lh(58.0).tracking(-1.5)).color(i.text).role("heading")).key("setup-zero").transition(pop).enter_delay(0.16));
        out.push(at(500.0, 340.0, 700.0, 26.0, text(words).font(LEAD).color(i.muted).role("status")).key("setup-zero-time").transition(page_kit::rise(2)).enter_delay(0.3));
        out.push(foot("setup-foot-played", vec![button(k, "setup-next-play", words::CONTINUE, true, true, 240.0, |s, tx| s.setup_go(Act::Yours, tx))]));
        return out;
    }
    out.extend(head(i, "setup-play", "Clear this practice inbox", coach(g)));
    // The keys are drawn with the deck; each presses with the pointer too.
    for m in Move::ALL {
        out.push(row().key(format!("setup-press-{}", m.nth())).role("button").label(format!("{}, {}", m.name(), key_of(m))).absolute(cap_x(m) - CAP / 2.0, CAPS_Y).size(CAP, CAP).radius(14.0).cursor(rune::Cursor::Pointer).transition(Transition::none()).on_press_tx(move |s: &mut App, tx: &mut Tx| s.setup_play(m, tx)));
    }
    let other = if crate::keybindings::current().preset == KeymapPreset::Gmail { "Use Superhuman's keys" } else { "Use Gmail's keys" };
    out.push(foot("setup-foot-play", vec![quiet(k, "setup-keys", other, |s, tx| s.setup_keys(tx)), quiet(k, "setup-skip", "Skip practice", |s, tx| s.setup_go(Act::Yours, tx))]));
    out
}

// The last page: a picture of the app that shows each choice.

const DESK: (f32, f32) = (520.0, 316.0);
const DESK_AT: (f32, f32) = (56.0, 200.0);
/// The notification on it.
const TOAST: (f32, f32) = (222.0, 54.0);

fn desk(s: &App, k: &Kit, i: &Ink, x: &Setup) -> El {
    let layout = s.mail.settings().view_layout;
    let native = 200.0;
    let grow = 2.0;
    let pic = if layout == ViewLayout::Split { super::layouts::split_picture(k, native) } else { super::layouts::zen_picture(k, native) };
    let h = (native * 0.56).round();
    let window = row()
        .key(format!("setup-desk-{}", if layout == ViewLayout::Split { "split" } else { "zen" }))
        .absolute((DESK.0 - native) / 2.0, (DESK.1 - h) / 2.0)
        .size(native, h)
        .scale(grow)
        .radius(8.0)
        .box_shadow(Shadow { y: 5.0, blur: 14.0, color: Color::BLACK.alpha(if k.dark { 0.3 } else { 0.14 }), ..Shadow::default() })
        .transition(Transition::opacity().springs(SpringPair::new(Spring::new(0.3, 0.0), Spring::new(0.15, 0.0))))
        .child(pic);
    let (who, line) = if s.mac().prefs.notify == Notify::All { ("Shoe Barn", "LAST CHANCE: 70% off") } else { ("Mum", "Can you pick us up on the 28th?") };
    let toast = craft::key_on(row().key("setup-toast").radius(14.0).px(11.0).gap(10.0).center_y(), k.dark, if k.dark { i.raised } else { i.float })
        .box_shadow(Shadow { y: 6.0, blur: 18.0, color: Color::BLACK.alpha(if k.dark { 0.35 } else { 0.14 }), ..Shadow::default() })
        .child(row().size(28.0, 28.0).radius(7.0).center().fill(i.accent).child(icon(&crate::logos::ENVELOPE_FILLED, 17.0).color(Color::WHITE)))
        .child(col().grow(1.0).min_w(0.0).child(text(who).font(weight(ty::UI, 620.0)).color(i.text).truncate()).child(text(line).font(TextStyle::new(12.0, 400.0).lh(16.0)).color(i.muted).truncate()));
    col()
        .key("setup-desk")
        .absolute(DESK_AT.0, DESK_AT.1)
        .size(DESK.0, DESK.1)
        .radius(20.0)
        .clip_rounded(20.0)
        .fill(i.page.mix(i.accent, if k.dark { 0.045 } else { 0.09 }))
        .a11y_hidden()
        .transition(page_kit::rise(3))
        .enter_delay(page_kit::stagger(2))
        .child(window)
        .child(row().key("setup-toast-layer").absolute(0.0, 0.0).size(DESK.0, DESK.1).instant_changes().child(placed(toast, x.toast.now, TOAST.0, TOAST.1)))
}

fn yours(s: &App, k: &Kit, i: &Ink, x: &Setup) -> Vec<El> {
    let mut out = Vec::new();
    out.extend(head(i, "setup-yours", "Make it yours", "You can change these any time in Settings.".to_owned()));
    out.push(desk(s, k, i, x));
    let w = 308.0;
    let layouts = [(ViewLayout::Split, "Side by side"), (ViewLayout::Zen, "One at a time")];
    let names = layouts.map(|l| l.1);
    let reading = theme::Segmented::new(&names, layouts.iter().position(|l| l.0 == s.mail.settings().view_layout)).label("Reading").width(Some(w)).on_pick(move |s: &mut App, n: usize, tx: &mut Tx| {
        if let Some((v, _)) = layouts.get(n) {
            s.send(Event::SetViewLayout(*v), tx);
        }
    });
    const KINDS: [Notify; 3] = [Notify::People, Notify::All, Notify::Off];
    let kinds: Vec<&str> = KINDS.into_iter().map(Notify::name).collect();
    let notify = s.mac().prefs.notify;
    let alerts = theme::Segmented::new(&kinds, KINDS.iter().position(|n| *n == notify)).label("Notifications").width(Some(w)).on_pick(|s: &mut App, n: usize, tx: &mut Tx| {
        if let Some(v) = KINDS.get(n) {
            s.set_mac(MacChange::Notify(*v), tx);
            s.setup_toast(*v != Notify::Off, tx);
        }
    });
    let about = match notify {
        Notify::People => "Only when a person writes to you.",
        Notify::All => "Everything that lands in your inbox.",
        Notify::Watched => "Only conversations you watch.",
        Notify::Off => "It stays quiet.",
    };
    let label = |words: &str| text(words.to_owned()).font(weight(ty::CONTROL, 600.0)).color(i.text);
    let small = |words: &str| text(words.to_owned()).font(ty::META).color(i.muted);
    let links = k.interactive(row().key("setup-default").role("button").label("Use Aplos Mail for email links").h(30.0).px(12.0).center_y().radius(8.0).craft_key(k.dark).focusable(true).focus_ring(2.0, 1.0, i.accent).cursor(rune::Cursor::Pointer).child(text("Use Aplos Mail").font(ty::UI_MEDIUM).color(i.text).a11y_hidden())).on_press_tx(|s: &mut App, tx: &mut Tx| {
        // A rehearsal changes nothing about the Mac it's on.
        if s.onboard.setup.as_ref().is_some_and(|x| x.rehearsal.is_none()) {
            s.set_mac(MacChange::UseForMailLinks, tx);
        }
    });
    let line = |title: &str, about: &str, control: El| row().w_full().gap(12.0).center_y().child(col().grow(1.0).min_w(0.0).gap(1.0).child(label(title)).child(small(about))).child(control);
    out.push(
        col()
            .key("setup-choices")
            .absolute(636.0, 214.0)
            .w(w)
            .gap(32.0)
            .transition(page_kit::rise(3))
            .enter_delay(page_kit::stagger(2))
            .child(col().gap(8.0).child(label("Reading")).child(reading.build(k)))
            .child(col().gap(8.0).child(label("Notifications")).child(alerts.build(k)).child(small(about)))
            // Only a Mac asks which app opens them.
            .children(cfg!(target_os = "macos").then(|| line("Email links", "Open them in this app.", links))),
    );
    out.push(foot("setup-foot-yours", vec![button(k, "setup-next-yours", "Open inbox", true, true, 240.0, |s, tx| s.setup_done(tx))]));
    out
}

// The confetti.

fn gold() -> Color {
    rune::oklcha(0.82, 0.16, 82.0, 1.0)
}

fn paper(i: &Ink, n: u8) -> Color {
    match n {
        0 => i.accent,
        1 => gold(),
        2 => rune::oklcha(0.72, 0.17, 350.0, 1.0),
        3 => rune::oklcha(0.76, 0.14, 165.0, 1.0),
        _ => rune::oklcha(0.7, 0.15, 300.0, 1.0),
    }
}

fn motes(i: &Ink, air: &Air) -> Shape {
    let mut sh = Shape::new();
    for m in &air.motes {
        let Some(left) = m.left() else { continue };
        let [x, y] = m.at;
        let (sin, cos) = m.turn.sin_cos();
        let turned = |dx: f32, dy: f32| [x + dx * cos - dy * sin, y + dx * sin + dy * cos];
        let (w, h) = (m.size / 2.0, (m.size * 0.34 * (m.turn * 1.7).cos().abs()).max(0.6));
        sh = sh.fill(vec![turned(-w, -h), turned(w, -h), turned(w, h), turned(-w, h)], paper(i, m.paper).alpha((left * 2.5).min(1.0)));
    }
    sh
}
