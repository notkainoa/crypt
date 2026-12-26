//! The parts every onboarding page is made of, in Crypt's own type, colours and controls (the
//! add account form's: `parts::accounts`): the page and its column, the provider's card, the
//! address line, a title, a lead sentence, a muted paragraph, numbered steps, a field, a status
//! line with its glyph, a progress bar, the one solid button and the links under it. Flat: no
//! gradient, shadow, glow, badge or pill; the accent only for links, focus and a done check.

use rune::{El, Spring, SpringPair, TextEdit, TextStyle, Transition, Tx, col, el, icon, row, text};
use rune_kit::{Kit, TextInput, glyphs};

use super::{Act, Intro, View};
use crate::app::App;
use crate::shell::Chrome;
use crate::theme::{self, BAND, ty, weight};
use crate::theme::Craft as _;

/// The column's width at most (a narrower window takes what it has, 300 at least).
pub const COLUMN: f32 = 456.0;
/// Every line's inset from the card's edge.
pub const PAD: f32 = 28.0;
/// The welcome's name: the app's one large word.
pub const DISPLAY: TextStyle = TextStyle::new(30.0, 680.0).lh(36.0).tracking(-0.6);
/// A step's lead sentence: a step up from a paragraph.
pub const LEAD: TextStyle = TextStyle::new(15.0, 450.0).lh(22.0);

/// The pages' fields: the add account form's own (the address, the password, the address a
/// browser ended on), edited in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Address,
    /// The app password: the form's password field (secure).
    Code,
    Redirect,
}

fn edit_of(s: &mut App, f: Field) -> &mut TextEdit {
    let form = &mut s.accounts.form;
    match f {
        Field::Address => &mut form.address,
        Field::Code => &mut form.password,
        Field::Redirect => &mut form.redirect,
    }
}

/// A window with no height to spare: the smallest one with large text.
const SHORT: f32 = 480.0;

/// The room under the column.
fn page_foot(chrome: Chrome) -> f32 {
    if chrome.height < SHORT { 8.0 } else { 24.0 }
}

/// Where the column starts: at one height in every size the first run's own window takes
/// (`Stage::window`), and lower down in one the person made taller.
pub fn page_top(chrome: Chrome) -> f32 {
    // A window this short (the smallest one with large text) keeps its room for the field.
    let least = if chrome.height < SHORT { 32.0 } else { 72.0 };
    (72.0 + (chrome.height - super::TALL.1) * 0.3).round().clamp(least, 190.0)
}

/// The height the other providers' form (`parts::accounts::form_on_page`) may take on the page.
pub fn room(chrome: Chrome) -> f32 {
    (chrome.height - page_top(chrome) - 24.0 - 120.0).max(200.0)
}

/// The column's width in this window.
pub fn column_width(chrome: Chrome) -> f32 {
    (chrome.width - 48.0).clamp(300.0, COLUMN)
}

/// The whole window, which is this page's alone (its own small size: `native::first_run`): one
/// plain surface with the column on it and the mail streaming by at its sides, no sidebar, tray or
/// controls beside it. The band is only
/// for dragging the window (Settings stays in the menu, ⌘,). Every step starts at one height, so
/// the address line at their top stays put from step to step.
pub fn page(k: &Kit, chrome: Chrome, v: &View, card: El) -> El {
    let i = theme::ink(k.dark);
    let band = row().key("onboard-band").w_full().h(BAND).window_drag().a11y_hidden();
    let top = page_top(chrome);
    let width = column_width(chrome);
    col()
        .key("onboard-page")
        .w_full()
        .h_full()
        .fill(i.page)
        // Leaving for the inbox: the page lifts away as the window grows and the inbox rises in
        // under it, gone before the sidebar has room to come in.
        .transition(Transition::asymmetric(Transition::none(), Transition::offset(0.0, -18.0).combined(Transition::opacity())).springs(SpringPair::new(Spring::NONE, Spring::new(0.15, 0.0))))
        .children(if v.o.intro == Intro::Bare { Vec::new() } else { drift(k, chrome, width) })
        .children((v.o.intro != Intro::Bare).then(|| col().key("onboard-room").w_full().grow(1.0).min_h(0.0).items_center().pt(top).pb(page_foot(chrome)).transition(Transition::none()).child(card.w(width).max_h((chrome.height - top - page_foot(chrome)).max(200.0)))))
        .child(band.absolute(0.0, 0.0).transition(Transition::none()))
}

/// The column: a card in the provider's tint once Crypt knows whose mail it is (a tenth of its
/// colour, a third in the edge, as the add account sheet has it), else the bare page. Its
/// contents scroll in a short window; `foot` (the button and links) stays in sight under them.
pub fn card(k: &Kit, v: &View, key: &str, body: Vec<El>, foot: Vec<El>) -> El {
    let o = v.o;
    // Round 3 (Ryan): no card, no tint: the page's words float on the page. A new step takes the
    // last one's place at once (its parts rise in, `rise`); the old one goes in a blink.
    let _ = k;
    // The intro's name beat: the name alone (the first part of the welcome); the rest comes in
    // the next beat, rising in under it.
    let (body, foot) = if o.intro == Intro::Name { (body.into_iter().take(1).collect(), Vec::new()) } else { (body, foot) };
    col()
        .key(format!("onboard-{key}"))
        .role("main")
        .w_full()
        .pt(20.0)
        .pb(16.0)
        .transition(Transition::asymmetric(Transition::none(), Transition::opacity()).springs(SpringPair::new(Spring::NONE, Spring::new(0.08, 0.0))))
        .child(col().key("onboard-scroll").w_full().shrink().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).scroll_edge_fade(16.0).children(body))
        .child(col().key("onboard-foot").w_full().pt(6.0).children(foot))
}

/// The address being added, its provider's logo before it, and Change (back to the address).
pub fn address_line(k: &Kit, v: &View, change: bool) -> El {
    let i = theme::ink(k.dark);
    let look = v.look;
    row()
        .key("onboard-address-line")
        .w_full()
        .h(40.0)
        .px(PAD)
        .mb(10.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(10.0)
                .center_y()
                .shrink()
                .min_w(0.0)
                .child(crate::parts::mark::look_mark(k, look, 24.0).key("onboard-logo").matched("onboard-logo".to_owned()))
                .child(text(v.address.trim().to_owned()).key("onboard-address").font(weight(ty::CONTROL, 560.0)).color(i.text).truncate().shrink().min_w(0.0)),
        )
        .children(change.then(|| quiet(k, "onboard-change", super::words::CHANGE, Act::Change)))
        .transition(rise(0)).enter_delay(stagger(0))
}

/// The welcome's name.
pub fn name(k: &Kit, words: &str) -> El {
    let i = theme::ink(k.dark);
    // Its letters arrive one after another (the intro's first beat), as one heading to VoiceOver.
    let letters = words.chars().enumerate().map(|(n, c)| text(c.to_string()).key(format!("onboard-name-{n}")).font(DISPLAY).color(i.text).a11y_hidden().transition(Transition::offset(0.0, 10.0).combined(Transition::opacity()).springs(SpringPair::new(Spring::new(0.5, 0.0), Spring::NONE))).enter_delay(wait(0.06 * n as f32)));
    row().key("onboard-name").w_full().px(PAD).pb(10.0).role("heading").label(words.to_owned()).children(letters)
}

/// A step's title.
pub fn title(k: &Kit, key: &str, words: &str) -> El {
    let i = theme::ink(k.dark);
    row().key(key.to_owned()).w_full().px(PAD).pb(10.0).child(text(words.to_owned()).font(ty::TITLE).color(i.text).wrap().w_full().role("heading")).transition(rise(1)).enter_delay(stagger(1))
}

/// The sentence a step leads with, in full ink.
pub fn lead(k: &Kit, key: &str, words: &str) -> El {
    let i = theme::ink(k.dark);
    row().key(key.to_owned()).w_full().px(PAD).pb(12.0).child(text(words.to_owned()).font(LEAD).color(i.text).wrap().w_full()).transition(rise(2)).enter_delay(stagger(2))
}

/// A quieter paragraph.
pub fn para(k: &Kit, key: &str, words: &str) -> El {
    let i = theme::ink(k.dark);
    row().key(key.to_owned()).w_full().px(PAD).pb(12.0).child(text(words.to_owned()).font(ty::UI).color(i.muted).wrap().w_full()).transition(rise(3)).enter_delay(stagger(3))
}


/// Numbered steps: the number in quiet even-width figures, the step in full ink. No circles.
pub fn steps(k: &Kit, key: &str, items: &[&str]) -> El {
    let i = theme::ink(k.dark);
    let mut list = col().key(key.to_owned()).w_full().px(PAD).pb(14.0).gap(8.0).transition(rise(3)).enter_delay(stagger(3));
    for (n, words) in items.iter().enumerate() {
        list = list.child(
            row()
                .key(format!("{key}-{n}"))
                .w_full()
                .gap(10.0)
                .child(text(format!("{}", n + 1)).font(TextStyle { features: "'tnum' 1", ..weight(ty::CONTROL, 560.0) }).color(i.muted).w(14.0).min_w(14.0).self_start())
                .child(text((*words).to_owned()).font(ty::CONTROL).color(i.text).wrap().grow(1.0).min_w(0.0)),
        );
    }
    list
}

/// One of a page's fields, the column's width, its name as its placeholder; under it a hint
/// (muted) or what's wrong (red), and `trailing` at its end (a count, a logo).
#[allow(clippy::too_many_arguments)]
pub fn field(k: &Kit, which: Field, edit: &TextEdit, placeholder: &str, secure: bool, trailing: Option<El>, under: Option<(String, bool)>, disabled: bool, submit: Act) -> El {
    let i = theme::ink(k.dark);
    let invalid = under.as_ref().is_some_and(|(_, problem)| *problem);
    let mut input = TextInput::new(edit)
        .placeholder(placeholder)
        .label(placeholder)
        .width(None)
        .height(36.0)
        .text_style(ty::CONTROL)
        .invalid(invalid)
        .disabled(disabled)
        .on_edit(move |s: &mut App| edit_of(s, which))
        .on_change(move |s: &mut App, tx: &mut Tx| s.onboard_edited(which, tx))
        .on_submit(move |s: &mut App, tx: &mut Tx| s.onboard_act(submit.clone(), tx));
    if secure {
        input = input.secure();
    }
    if let Some(t) = trailing {
        input = input.trailing(t);
    }
    let key = match which {
        Field::Address => "address",
        Field::Code => "code",
        Field::Redirect => "redirect",
    };
    col()
        .key(format!("onboard-{key}-stack"))
        .w_full()
        .px(PAD)
        .pb(10.0)
        .gap(6.0)
        .transition(rise(4)).enter_delay(stagger(4))
        .child(input.build(k).key(format!("onboard-field-{key}")).w_full())
        .children(under.map(|(words, problem)| text(words).key(format!("onboard-{key}-under")).font(ty::UI).color(if problem { k.c.danger.fg } else { i.muted }).wrap().w_full().role("status")))
}

/// Quiet words at a field's end (a count: "12 of 16").
pub fn field_end(k: &Kit, key: &str, words: &str) -> El {
    let i = theme::ink(k.dark);
    text(words.to_owned()).key(key.to_owned()).font(ty::META).color(i.muted).pr(4.0).a11y_hidden()
}

/// How a status line stands (round 2 has only what's still to do; the button shows the rest).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Not done yet: a hollow ring, the words muted.
    Waiting,
}

/// A status line: its glyph, its words, and quiet figures at its end.
pub fn status(k: &Kit, key: &str, tone: Tone, words: &str, end: Option<String>) -> El {
    let i = theme::ink(k.dark);
    let glyph = match tone {
        Tone::Waiting => el().size(8.0, 8.0).radius(4.0).border(1.5, i.faint).a11y_hidden(),
    };
    // The glyph centres on the first line; the words wrap under themselves.
    row()
        .key(key.to_owned())
        .w_full()
        .min_h(30.0)
        .px(PAD)
        .py(5.0)
        .gap(12.0)
        .role("status")
        .label(words.to_owned())
        // The glyph on the column's edge, centred on the first line.
        .child(row().key(format!("{key}-glyph")).size(16.0, 16.0).mt(2.0).self_start().center_y().child(glyph))
        .child(text(words.to_owned()).font(ty::CONTROL).color(if tone == Tone::Waiting { i.muted } else { i.text }).wrap().grow(1.0).min_w(0.0).a11y_hidden())
        .children(end.map(|e| text(e).font(ty::META).color(i.muted).mt(2.0).self_start().a11y_hidden()))
}


/// Numbered steps whose first is a link: step 1 opens the page the others happen on (its words
/// in the accent, pressed like a link), the rest in full ink.
pub fn steps_from_link(k: &Kit, key: &str, link_words: &str, act: Act, rest: &[&str]) -> El {
    let i = theme::ink(k.dark);
    let number = |n: usize| text(format!("{n}")).font(TextStyle { features: "'tnum' 1", ..weight(ty::CONTROL, 560.0) }).color(i.muted).w(14.0).min_w(14.0).self_start();
    let link = row()
        .key(format!("{key}-link"))
        .role("link")
        .label(link_words.to_owned())
        .radius(4.0)
        .focusable(true)
        .focus_ring(2.0, 2.0, i.accent)
        .cursor(rune::Cursor::Pointer)
        .child(text(link_words.to_owned()).font(weight(ty::CONTROL, 560.0)).color(i.accent).a11y_hidden())
        .on_press_tx(move |s: &mut App, tx: &mut Tx| s.onboard_act(act.clone(), tx));
    let mut list = col().key(key.to_owned()).w_full().px(PAD).pb(14.0).gap(8.0).transition(rise(3)).enter_delay(stagger(3)).child(row().key(format!("{key}-0")).w_full().gap(10.0).child(number(1)).child(link));
    for (n, words) in rest.iter().enumerate() {
        list = list.child(row().key(format!("{key}-{}", n + 1)).w_full().gap(10.0).child(number(n + 2)).child(text((*words).to_owned()).font(ty::CONTROL).color(i.text).wrap().grow(1.0).min_w(0.0)));
    }
    list
}

/// Where the page's one button stands: ready (and whether it can be pressed), busy (a fraction
/// done, or None while it can't be told: a moving segment), or done (a check before its words).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Press {
    Ready(bool),
    Busy(Option<f32>),
    Done,
}

/// The page's one button, which shows its own progress: its words change in place and a thin bar
/// runs along its foot, inside it, so nothing under or over it moves.
pub fn progress_button(k: &Kit, key: &str, words: &str, press: Press, act: Act) -> El {
    let i = theme::ink(k.dark);
    // Round 3 (Ryan): pressed, it greys, and the whole button fills from the left as it connects;
    // full, it turns solid again with a check: Connected. Nothing beside it moves.
    let busy = matches!(press, Press::Busy(_));
    let lead = (press == Press::Done).then(|| icon(&glyphs::CHECK, 14.0).key(format!("{key}-check")).color(i.on_primary).a11y_hidden().transition(Transition::scale(0.6).allow_small_scale().springs(SpringPair::new(crate::parts::reveal::REVEAL, Spring::NONE))));
    let (fill, edge, ink) = if busy { (i.chip, i.edge, i.text) } else { (i.primary, i.primary_edge, i.on_primary) };
    let mut b = row()
        .key(key.to_owned())
        .role(if busy { "progressbar" } else { "button" })
        .label(words.to_owned())
        .w_full()
        .h(36.0)
        .px(12.0)
        .center()
        .radius(theme::craft::KEY)
        .clip_rounded(theme::craft::KEY)
        .gap(8.0);
    // Working, it's flat and grey (the fill runs along it); ready or done, it's the page's one
    // solid key (theme::craft).
    b = if busy { b.fill(fill).border(1.0, edge) } else { b.craft_primary(k.dark) };
    if let Press::Busy(done) = press {
        // The fill, under the words: a fraction from the left (or a third, where it can't be told).
        let f = done.unwrap_or(0.33).clamp(0.0, 1.0);
        b = b.child(
            row()
                .key(format!("{key}-fill"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .a11y_hidden()
                .child(el().grow(f.max(0.001)).h_full().fill(i.text.alpha(0.13)))
                .children((f < 1.0).then(|| el().grow(1.0 - f).h_full())),
        );
    }
    b = b.children(lead).child(text(words.to_owned()).font(weight(ty::CONTROL, 600.0)).color(ink).truncate().a11y_hidden());
    let b = match press {
        Press::Ready(true) => k.interactive(b.focusable(true).focus_ring(2.0, 2.0, i.accent).hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)).on_press_tx(move |s: &mut App, tx: &mut Tx| s.onboard_act(act.clone(), tx)),
        Press::Ready(false) => b.disabled(true).layer_opacity(0.5),
        // Busy and done: not pressable, at full strength (it's working, not unavailable).
        Press::Busy(_) | Press::Done => b.disabled(true),
    };
    row().key(format!("{key}-row")).w_full().px(PAD).pb(6.0).child(b).transition(rise(5)).enter_delay(stagger(5))
}

/// Help under a page's button: a quiet word that, pressed, opens its options in its own row (the
/// row's height never changes, so nothing moves); pressed again, it closes them.
pub fn help_row(k: &Kit, key: &str, open: bool, options: Vec<El>) -> El {
    let i = theme::ink(k.dark);
    let help = text_button(k, &format!("{key}-help"), super::words::HELP, ty::UI, if open { i.text } else { i.muted }, None, Act::Help).expanded(open);
    // On the column's edges like the links: Help first, its options after it, wrapping inside.
    row()
        .key(key.to_owned())
        .w_full()
        .min_h(30.0)
        .px(PAD)
        .gap(16.0)
        .flex_wrap()
        .center_y()
        .transition(rise(6)).enter_delay(stagger(6))
        .child(help)
        .children(if open { options.into_iter().map(|o| o.transition(rune::Transition::opacity())).collect() } else { Vec::new() })
}

/// The first download in the inbox's band, at its end: "Downloading · 1,240 of about 18,300" in
/// quiet figures over a thin line of how much is here (none where the size isn't known yet). Its
/// time left is its tooltip. It fades away when the download is done (the band stops drawing it).
/// The tabs come first: with less than its `room` it says only how far it is ("7%"), with a
/// download's arrow before it, since a figure alone doesn't say of what.
/// Returns the element and its measured width (including trailing margin).
pub fn backfill(k: &Kit, b: super::Sync, room: f32) -> (El, f32) {
    let i = theme::ink(k.dark);
    let grouped = crate::mail::dir::grouped;
    let all = b.of_about.map(grouped);
    let words = super::words::downloading(&grouped(b.messages), all.as_deref());
    let whole = rune::text::measure(&words, &[], ty::META, None).0 + 10.0 <= room;
    let shown = match b.of_about.filter(|a| *a > 0) {
        _ if whole => words.clone(),
        Some(all) => format!("{}%", (b.messages * 100 / all).min(99)),
        None => "Downloading…".to_owned(),
    };
    let width = (if whole { 0.0 } else { 12.0 + 4.0 })
        + rune::text::measure(&shown, &[], ty::META, None).0.ceil()
        + 10.0;
    // The line hangs 5 points under the words; the same room over them keeps the words centred on
    // the band's line, with the count and the pills.
    let hang = if b.of_about.is_some_and(|a| a > 0) { 7.0 } else { 0.0 };
    let mut line = col()
        .key("onboard-backfill")
        .gap(5.0)
        .mt(hang)
        .mr(10.0)
        .role("status")
        .label(words.clone())
        // After the inbox has landed, when it comes with it.
        .transition(rune::Transition::opacity().springs(SpringPair::new(Spring::new(0.4, 0.0), Spring::new(0.3, 0.0))))
        .enter_delay(wait(0.55))
        .child(
            row()
                .gap(4.0)
                .center_y()
                .a11y_hidden()
                .children((!whole).then(|| icon(&crate::mail::receipts_view::EXPORT_CSV_ICON, 12.0).color(i.muted)))
                .child(text(shown).font(ty::META).color(i.muted)),
        );
    if let Some(all) = b.of_about.filter(|a| *a > 0) {
        let f = (b.messages as f32 / all as f32).clamp(0.0, 1.0);
        line = line.child(
            row()
                .key("onboard-backfill-bar")
                .w_full()
                .h(2.0)
                .radius(1.0)
                .fill(i.track)
                .a11y_hidden()
                .child(el().grow(f.max(0.01)).h(2.0).radius(1.0).fill(i.muted))
                .child(el().grow((1.0 - f).max(0.0)).h(2.0)),
        );
    }
    let left = b.eta_secs.map(|secs| super::words::left(&crate::mail::dir::eta_short(secs)));
    let el = match (left, whole) {
        (Some(left), true) => line.help(left),
        (Some(left), false) => line.help(crate::parts::tooltip::rows([words, left])),
        (None, false) => line.help(words),
        (None, true) => line,
    };
    (el, width)
}

/// A gap of `h` points.
pub fn gap(h: f32) -> El {
    el().h(h).a11y_hidden()
}

/// The page's one solid button, the column's width: Return in a field presses it too. `lead`: a
/// sign-in button's logo (`parts::mark::sign_in_mark`).
pub fn primary(k: &Kit, key: &str, label: &str, lead: Option<El>, enabled: bool, act: Act) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .w_full()
        .h(36.0)
        .px(12.0)
        .center()
        .radius(theme::craft::KEY)
        .craft_primary(k.dark)
        .focusable(enabled)
        .focus_ring(2.0, 2.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .gap(10.0)
        .children(lead)
        .child(text(label.to_owned()).font(weight(ty::CONTROL, 600.0)).color(i.on_primary).truncate().a11y_hidden());
    let b = if enabled { k.interactive(b.cursor(rune::Cursor::Pointer)).on_press_tx(move |s: &mut App, tx: &mut Tx| s.onboard_act(act.clone(), tx)) } else { b.disabled(true).layer_opacity(0.5) };
    row().key(format!("{key}-row")).w_full().px(PAD).pb(6.0).child(b).transition(rise(5)).enter_delay(stagger(5))
}

/// Links and quiet buttons under the button: words alone, the first on the column's left edge,
/// 16 points apart, wrapping inside the column's right edge.
pub fn links(key: &str, list: Vec<El>) -> El {
    row().key(key.to_owned()).w_full().px(PAD).gap(16.0).flex_wrap().children(list).transition(rise(6)).enter_delay(stagger(6))
}

/// A link to a page in the browser, or on to another step: the accent's words.
pub fn link(k: &Kit, key: &str, label: &str, act: Act) -> El {
    text_button(k, key, label, ty::UI_MEDIUM, theme::ink(k.dark).accent, None, act).role("link")
}

/// A quiet text button (Back, Cancel, Change).
pub fn quiet(k: &Kit, key: &str, label: &str, act: Act) -> El {
    text_button(k, key, label, ty::UI, theme::ink(k.dark).muted, None, act)
}

/// A strong second action (Add your mail, Copy consent link): the chip's fill.
pub fn chip(k: &Kit, key: &str, label: &str, act: Act) -> El {
    let i = theme::ink(k.dark);
    text_button(k, key, label, ty::UI_MEDIUM, i.text, Some(i.chip), act)
}

/// A control that is words alone (a link, Back, Help): no fill and no inset, so its words sit
/// on the column's edge like every other line; the pointer and the focus ring say it presses.
/// With a fill (the chip), the words get their inset inside it and the hover takes the kit's.
fn text_button(k: &Kit, key: &str, label: &str, font: TextStyle, ink: rune::Color, fill: Option<rune::Color>, act: Act) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(30.0)
        .center_y()
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .child(text(label.to_owned()).font(font).color(ink).a11y_hidden());
    let press = move |s: &mut App, tx: &mut Tx| s.onboard_act(act.clone(), tx);
    match fill {
        None => b.radius(4.0).focus_ring(2.0, 2.0, i.accent).on_press_tx(press),
        Some(_) => k.interactive(b.px(12.0).justify_center().radius(theme::craft::KEY).craft_key(k.dark).focus_ring(2.0, 1.0, i.accent).hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)).on_press_tx(press),
    }
}

/// The provider's logo at the address field's end, growing in as it's recognised.
pub fn field_logo(k: &Kit, v: &View) -> El {
    let slot = row().key("onboard-brand-slot").size(26.0, 26.0).center().animated_changes().transition(rune::Transition::none());
    match v.look {
        Some(l) => slot.child(crate::parts::reveal::logo_in(crate::parts::mark::look_mark(k, Some(l), 22.0).key(format!("onboard-brand-{}", l.id)).motion(crate::parts::reveal::STEP))),
        None => slot,
    }
}

/// The help line under the address field (its room kept), rolling to the provider's sentence;
/// a problem (Continue's failure) in the danger colour.
pub fn help_line(k: &Kit, words: Option<String>, problem: bool) -> El {
    let i = theme::ink(k.dark);
    // What went wrong is read whole, on as many lines as it takes.
    if problem && let Some(words) = &words {
        return row().key("onboard-help").w_full().min_h(19.0).px(PAD).child(text(words.clone()).font(ty::UI).color(k.c.danger.fg).wrap().w_full()).role("alert").mt(-4.0).mb(8.0);
    }
    crate::parts::reveal::line("onboard-help", words, ty::UI, if problem { k.c.danger.fg } else { i.muted }, 19.0, PAD).role(if problem { "alert" } else { "status" }).mt(-4.0).mb(8.0)
}

/// The demo mail's words for the band's end: "Demo mail" and Add your mail.
pub fn demo_band(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    row()
        .key("onboard-demo")
        .gap(8.0)
        .center_y()
        .mr(6.0)
        .child(text(super::words::DEMO_MAIL).font(ty::META).color(i.muted).role("status"))
        .child(chip(k, "onboard-add-yours", super::words::ADD_YOURS, Act::Change))
}
/// How the parts of a page arrive with it: a little rise and a fade, one after another by their
/// place on the page (`order`, 0 at the top), so a new step reads in from the top down.
pub fn rise(order: u8) -> Transition {
    let _ = order;
    Transition::offset(0.0, 8.0).combined(Transition::opacity()).springs(SpringPair::new(Spring::new(0.42, 0.0), Spring::NONE))
}

/// When a part arrives (`rise`): after the welcome's name has begun, top to bottom.
pub fn stagger(order: u8) -> f32 {
    wait(0.12 + 0.06 * f32::from(order))
}

/// A part's wait before it comes in: none with Reduce Motion, where nothing travels and a wait
/// would only hold the words back (Rune drops the travel, not the wait).
fn wait(seconds: f32) -> f32 {
    if crate::shell::turn::reduced() { 0.0 } else { seconds }
}

/// A page's second choice, under its button: as wide, in the chip's quiet fill (round 3: "Advanced:
/// use your own Google client" under "Make an app password").
pub fn secondary(k: &Kit, key: &str, label: &str, act: Act) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .w_full()
        .h(36.0)
        .px(12.0)
        .center()
        .radius(theme::craft::KEY)
        .craft_key(k.dark)
        .focusable(true)
        .focus_ring(2.0, 2.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(label.to_owned()).font(weight(ty::CONTROL, 560.0)).color(i.text).truncate().a11y_hidden());
    let b = k.interactive(b).on_press_tx(move |s: &mut App, tx: &mut Tx| s.onboard_act(act.clone(), tx));
    row().key(format!("{key}-row")).w_full().px(PAD).pb(6.0).child(b).transition(rise(6)).enter_delay(stagger(6))
}

/// Numbered steps that are links (each opens its page in Google Cloud), with a quiet line under
/// the ones that need one, and a last step in words alone.
pub fn link_steps(k: &Kit, key: &str, steps: &[(&str, &'static str, Option<&str>)], last: &str) -> El {
    let i = theme::ink(k.dark);
    let number = |n: usize| text(format!("{n}")).font(TextStyle { features: "'tnum' 1", ..weight(ty::CONTROL, 560.0) }).color(i.muted).w(14.0).min_w(14.0).self_start();
    let mut list = col().key(key.to_owned()).w_full().px(PAD).pb(14.0).gap(9.0).transition(rise(3)).enter_delay(stagger(3));
    for (n, &(words, url, detail)) in steps.iter().enumerate() {
        let link = row()
            .key(format!("{key}-{n}-link"))
            .role("link")
            .label(words.to_owned())
            .radius(4.0)
            .focusable(true)
            .focus_ring(2.0, 2.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(text(words.to_owned()).font(weight(ty::CONTROL, 560.0)).color(i.accent).a11y_hidden())
            .on_press_tx(move |s: &mut App, tx: &mut Tx| s.onboard_act(Act::Open(url), tx));
        let body = col().gap(3.0).grow(1.0).min_w(0.0).child(link).children(detail.map(|d| text(d.to_owned()).font(ty::UI).color(i.muted).wrap().w_full()));
        list = list.child(row().key(format!("{key}-{n}")).w_full().gap(10.0).child(number(n + 1)).child(body));
    }
    list.child(row().key(format!("{key}-last")).w_full().gap(10.0).child(number(steps.len() + 1)).child(text(last.to_owned()).font(ty::CONTROL).color(i.text).wrap().grow(1.0).min_w(0.0)))
}

/// Where the client's file goes: a quiet well the column's width that takes a drop anywhere on
/// the window (the app routes it here), with Choose file…; once it has one, the client's ID with a
/// check.
pub fn drop_zone(k: &Kit, key: &str, client: Option<&str>) -> El {
    let i = theme::ink(k.dark);
    let words = super::words::DROP_HERE;
    let inside = match client {
        None => col()
            .key(format!("{key}-empty"))
            .gap(2.0)
            .items_center()
            .child(text(words.to_owned()).font(ty::UI).color(i.muted))
            .child(text_button(k, &format!("{key}-choose"), super::words::CHOOSE_FILE, ty::UI_MEDIUM, i.accent, None, Act::ChooseClientFile).role("link")),
        Some(id) => col()
            .key(format!("{key}-added"))
            .role("status")
            .gap(4.0)
            .items_center()
            .transition(Transition::opacity().springs(SpringPair::new(crate::parts::reveal::REVEAL, Spring::NONE)))
            .child(row().gap(6.0).center_y().child(icon(&glyphs::CHECK, 14.0).color(i.accent).a11y_hidden()).child(text(super::words::CLIENT_ADDED).font(ty::UI_MEDIUM).color(i.text)))
            .child(text(id.to_owned()).font(ty::META).color(i.muted).truncate().max_w(360.0)),
    };
    row()
        .key(key.to_owned())
        .w_full()
        .px(PAD)
        .pb(12.0)
        .transition(rise(4)).enter_delay(stagger(4))
        .child(row().key(format!("{key}-well")).w_full().h(84.0).center().radius(10.0).border(1.0, i.edge).child(inside))
}

/// The page's background (round 3, Ryan: "some cool animations going on in the background"):
/// mail streaming up past the column on both sides, as rows of the list do, in the hairline's
/// colour, flat and slow; the nearer streams a little faster and stronger. Each stream is one
/// looping slide of two copies of its rows, so it never jumps. Reduce Motion holds it still.
pub(super) fn drift(k: &Kit, chrome: Chrome, column: f32) -> Vec<El> {
    let i = theme::ink(k.dark);
    let side = ((chrome.width - column) / 2.0 - 48.0).max(0.0);
    if side < 120.0 {
        return Vec::new();
    }
    const ROW: f32 = 48.0;
    const W: f32 = 236.0;
    // As many in every size the first run's window takes, so a step that makes it taller never
    // makes the streams jump.
    let rows = (chrome.height.max(super::TALL.1) / ROW).ceil() as usize + 2;
    // Widths from a small fixed sequence, so every run draws the same streams.
    let widths = |seed: usize, n: usize| -> (f32, f32) {
        let a = [58.0, 84.0, 66.0, 96.0, 72.0, 52.0, 88.0, 61.0, 77.0];
        let b = [132.0, 104.0, 150.0, 118.0, 92.0, 140.0, 124.0, 108.0, 146.0, 98.0, 136.0];
        (a[(seed * 3 + n) % a.len()], b[(seed * 5 + n * 2) % b.len()])
    };
    let stream = |key: String, x: f32, seed: usize, period: f64, strength: f32| {
        let colour = i.rule;
        let row_ = |n: usize| {
            let (a, b) = widths(seed, n % rows);
            row()
                .h(ROW)
                .gap(10.0)
                .center_y()
                .child(el().size(7.0, 7.0).radius(3.5).fill(colour))
                .child(el().w(a).h(6.0).radius(3.0).fill(colour))
                .child(el().w(b).h(6.0).radius(3.0).fill(colour))
        };
        col()
            .key(key)
            .absolute(x, 0.0)
            .w(W)
            .layer_opacity(strength)
            .a11y_hidden()
            // A slide's travel is in the element's own size: half of it is one copy of the rows.
            .looping(rune::LoopSpec::slide(period, [0.0, 0.0], [0.0, -0.5]).easing(rune::Easing::LINEAR))
            .children((0..rows * 2).map(row_))
    };
    let left_inner = side - W + 8.0;
    let right_inner = chrome.width - side - 8.0;
    let mut out = vec![
        stream("onboard-drift-l1".into(), left_inner, 1, 64.0, 1.0),
        stream("onboard-drift-r1".into(), right_inner, 2, 58.0, 1.0),
    ];
    if side > W + 120.0 || left_inner > 40.0 {
        out.push(stream("onboard-drift-l2".into(), left_inner - W - 24.0, 3, 92.0, 0.45));
        out.push(stream("onboard-drift-r2".into(), right_inner + W + 24.0, 4, 86.0, 0.45));
    }
    // Rows are gone before they reach the window's own buttons in the band.
    out.push(el().key("onboard-drift-top").absolute(0.0, 0.0).w_full().h(BAND).fill(i.page).a11y_hidden());
    out.push(el().key("onboard-drift-fade").absolute(0.0, BAND).w_full().h(48.0).gradient(i.page, i.page.alpha(0.0)).a11y_hidden());
    // The whole background fades in at launch, after the name has begun to arrive.
    vec![col().key("onboard-drift").absolute(0.0, 0.0).w_full().h_full().a11y_hidden().transition(Transition::opacity().springs(SpringPair::new(Spring::new(1.2, 0.0), Spring::NONE))).enter_delay(wait(0.3)).children(out)]
}
