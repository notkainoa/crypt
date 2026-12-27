//! Settings › Your iPhone: the Mac and the iPhone side by side, each showing what the real one
//! shows now. What to do is on the device it's done on, and the drawn iPhone fills with the
//! person's own mail once it's connected. `crate::phone` decides which screen it is
//! ([`Screen`]) and has the state; the words and the drawing are here.
//!
//! A sheet of its own in Settings' place. Where both devices don't fit, the words keep their size
//! and the code, or the one device that matters now, stands under them.

use inbox_api::Row;
use rune::{Color, El, Spring, SpringPair, TextStyle, Transition, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::host::Host;
use crate::icons;
use crate::mail::Mail;
use crate::phone::{Act, Asking, Code, Device, Hint, Phone, Problem, Screen, Tailscale, Trouble};
use crate::theme::{self, Craft as _, ty};

const SHEET: (f32, f32) = (960.0, 700.0);
/// From here on both devices stand side by side.
const BOTH: (f32, f32) = (820.0, 596.0);
const MAC: (f32, f32) = (416.0, 280.0);
/// The closed laptop with its moon: 72, the lid and the base.
const ASLEEP: f32 = 72.0 + 8.0 + 13.0;
const IPHONE: (f32, f32) = (184.0, 376.0);

const HEAD: TextStyle = TextStyle::new(36.0, 660.0).lh(44.0).tracking(-0.85);
const UNDER: TextStyle = TextStyle::new(18.0, 400.0).lh(26.0);
/// Both devices, in a window with less height.
const HEAD_LOWER: TextStyle = TextStyle::new(32.0, 660.0).lh(40.0).tracking(-0.7);
const UNDER_LOWER: TextStyle = TextStyle::new(17.0, 400.0).lh(24.0);
const HEAD_SMALL: TextStyle = TextStyle::new(25.0, 660.0).lh(31.0).tracking(-0.45);
const UNDER_SMALL: TextStyle = TextStyle::new(16.0, 400.0).lh(23.0);
const PRESS: TextStyle = TextStyle::new(16.0, 560.0).lh(22.0);
const LINE: TextStyle = TextStyle::new(15.0, 450.0).lh(21.0);

pub fn sheet<S: Host>(k: &Kit, mail: &Mail, phone: &Phone, width: f32, height: f32, layer: &mut Vec<El>) {
    let i = theme::ink(k.dark);
    let safe = theme::frame::safe();
    // The whole window's: `width` leaves out a docked folder list, which the sheet lies over.
    let w = SHEET.0.min(theme::frame::window_width().max(width) - 40.0).max(300.0);
    let h = SHEET.1.min(height - safe[0] - safe[2] - 40.0).max(300.0);
    let p = Page { k, mail, phone, w, h, both: w >= BOTH.0 && h >= BOTH.1 };
    // The keys rest here, not on Back or the first button.
    let bar = row()
        .key("phone-bar")
        .focusable(true)
        .tab_index(-1)
        .autofocus()
        .no_focus_ring()
        .w_full()
        .h(44.0)
        .px(12.0)
        .center_y()
        .justify_between()
        .child(corner::<S>(k, "settings-back", "Back", &icons::BACK, |s, _tx| {
            let _went = s.remote_back();
        }))
        .child(corner::<S>(k, "sheet-close", "Close", &glyphs::CLOSE, |s, tx| s.phone_act(Act::Close, tx)));
    let inner = col().w_full().h_full().radius(theme::depth::SHEET - 1.0).clip_rounded(theme::depth::SHEET - 1.0).fill(i.page).child(bar).child(p.body::<S>());
    let panel = col()
        .key("settings-phone")
        .role("dialog")
        .label("Your iPhone")
        .w(w)
        .h(h)
        .padding(1.0)
        .radius(theme::depth::SHEET)
        .fill(i.page)
        .border(1.0, i.edge)
        .transition(Transition::none())
        .modal(true, crate::parts::settings::close_all::<S>)
        .modal_click_outside(true)
        .on_key(|s: &mut S, ev: &rune::KeyEvent, _tx: &mut Tx| ev.key == rune::Key::Escape && s.remote_back())
        .child(inner);
    layer.push(el().key("settings-scrim").absolute(0.0, 0.0).w_full().h_full().fill(theme::depth::scrim(k.dark)).backdrop_blur(3.0).token_motion(k.motion.overlay).a11y_hidden());
    layer.push(col().key("phone-layer").absolute(0.0, 0.0).w_full().h_full().pt(safe[0]).pb(safe[2]).center().transition(Transition::none()).child(k.elevate(panel, &k.elevation.overlay)));
}

/// How things are, on Settings' first page; whether it's a problem.
pub fn standing(mail: &Mail, phone: &Phone) -> (String, bool) {
    if !phone.known() {
        return match phone.problem {
            Some(Problem::Unanswered) => ("Can't tell now: Aplos isn't answering".to_owned(), true),
            _ => ("Looking…".to_owned(), false),
        };
    }
    let Some(last) = phone.last() else { return ("Not connected".to_owned(), false) };
    match cut_off(phone) {
        None => (format!("{}, {}", last.called(), lower(&last_here(last, mail))), false),
        Some(_) => (format!("Gets no mail now: {}", without(phone.now.tailscale)), true),
    }
}

/// An iPhone or iPad that can't reach this Mac now, for want of Tailscale here: which of the two it is.
/// One that is here comes another way, and a browser or a program on this Mac needs none of it. Nor
/// does one that came the old way where that never led through Tailscale.
fn cut_off(phone: &Phone) -> Option<&'static str> {
    let through = |d: &&Device| !d.old_way || phone.now.old_way.is_some();
    phone.now.phones.iter().filter(|d| phone.now.tailscale != Tailscale::On && !d.connected).filter(through).find_map(phone_or_pad)
}

fn without(tailscale: Tailscale) -> &'static str {
    match tailscale {
        Tailscale::Missing => "Tailscale isn't on this Mac",
        Tailscale::SignedOut => "Tailscale needs you to sign in",
        Tailscale::Off | Tailscale::On => "Tailscale is off on this Mac",
    }
}

fn lower(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_lowercase().chain(c).collect())
}

/// What a listed device is. The list has everything elsewhere that can read the mail: the person's
/// phones, and browsers ("Safari on iPhone") and other Macs too.
fn phone_or_pad(d: &Device) -> Option<&'static str> {
    // Whatever a program on this Mac calls itself, it is none.
    Some(d).filter(|d| !d.here)?;
    Some(inbox_api::connect::device(d.called())).filter(|kind| *kind != "device")
}

/// "Your iPhones" only where all of them are.
fn list_title(all: &[Device]) -> &'static str {
    let devices = || all.iter().filter(|d| !d.here);
    let every = |kind: &str| devices().all(|d| phone_or_pad(d) == Some(kind));
    match devices().count() {
        0 => "Where your mail is read",
        1 if every("iPhone") => "Your iPhone",
        1 if every("iPad") => "Your iPad",
        _ if every("iPhone") => "Your iPhones",
        _ => "Where your mail is read",
    }
}

/// When a phone was last there: "Here now", "Last here 12 minutes ago", "Last here Wed, Dec 16 at 2:10 PM".
fn last_here(d: &Device, mail: &Mail) -> String {
    let clock = mail.clock();
    let minutes = (clock.now_ms - d.seen_ms) / 60_000;
    match minutes {
        _ if d.connected => "Here now".to_owned(),
        // It may come in by its key (connected at another of the person's Macs), and hasn't.
        _ if d.seen_ms <= 0 => "Hasn't been here yet".to_owned(),
        ..=1 => "Last here a minute ago".to_owned(),
        2..=59 => format!("Last here {minutes} minutes ago"),
        _ => format!("Last here {}", clock.full_date(d.seen_ms)),
    }
}

/// Under a phone's name: when it was last there, and since when it's connected where its name
/// alone doesn't tell it from another.
fn under(d: &Device, mail: &Mail) -> String {
    let here = last_here(d, mail);
    if d.here {
        return format!("A program on this Mac · {here}");
    }
    // (A phone may say no more of its model than "iPhone".)
    let told = d.model.as_deref().is_some_and(|m| m != inbox_api::connect::device(m));
    if told || (d.seen_ms <= 0 && !d.connected) { here } else { format!("{here} · Connected {}", mail.clock().list_date(d.added_ms)) }
}

/// The digits in a sentence: never on two lines.
fn whole(digits: &str) -> String {
    digits.replace(' ', "\u{a0}")
}

/// No code helps then, and nothing can be done about it here: what is disconnected is never forgotten.
const MARKS: &str = "This Mac can't connect any more devices. It has disconnected too many.";
const NO_ROOM: &str = "There's no room for another device in the list your Macs share.";

/// Whether this Mac can still connect another device from the Your iPhone page.
fn may_connect(problem: Option<Problem>) -> bool {
    !matches!(problem, Some(Problem::Marks | Problem::NoRoom))
}

/// A press that came to nothing, and what to do.
fn problem(p: Problem) -> &'static str {
    match p {
        Problem::Unanswered => "Aplos isn't answering at the moment. This goes on by itself once it does.",
        Problem::NotConnected => "Your iPhone couldn't be connected. Scan the code again.",
        Problem::Full => "You have eight devices connected. Disconnect one first.",
        Problem::FullHere => "Eight devices were connected through this Mac. Disconnect one of those first.",
        Problem::Marks => MARKS,
        Problem::NoRoom => NO_ROOM,
        Problem::TooLate => "Your iPhone had stopped waiting. Scan the code again.",
        Problem::NotDisconnected => "It's still connected. Disconnecting it didn't work. Try again.",
        Problem::OldStays => "The old connection is still there. Removing it didn't work. Try again.",
        Problem::EntryLeft => "The old connection is gone. Tailscale still has an entry for it, which leads nowhere.",
        Problem::NotSaved => "That couldn't be saved. Try again.",
        Problem::RanOut => RAN_OUT,
    }
}

// ---------------------------------------------------------------------------------------------
// Buttons

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The screen's one solid button.
    Primary,
    Key,
    /// Words alone, in a list.
    Quiet,
    Danger,
}

/// Return and Space press it too, where it has the keys. (Space here and not by itself: the question's
/// sheet lets no key past, so that none typed on reaches the mail behind.)
fn pressed<S: Host>(k: &Kit, e: El, act: Act) -> El {
    let i = theme::ink(k.dark);
    let enter = act.clone();
    k.interactive(
        e.focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.phone_act(act.clone(), tx))
            .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                let key = ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(t) if t == " ");
                let go = key && !(ev.mods.cmd || ev.mods.alt || ev.mods.ctrl || ev.mods.shift) && !tx.key_repeat();
                if go {
                    s.phone_act(enter.clone(), tx);
                }
                go
            }),
    )
}

fn button<S: Host>(k: &Kit, key: &str, label: &str, kind: Kind, act: Act) -> El {
    let i = theme::ink(k.dark);
    let (color, quiet) = match kind {
        Kind::Primary => (i.on_primary, false),
        Kind::Key => (i.text, false),
        Kind::Quiet => (i.muted, true),
        Kind::Danger => (k.c.danger.fg, false),
    };
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(if quiet { 36.0 } else { 46.0 })
        .px(if quiet { 10.0 } else { 22.0 })
        .center()
        .radius(if quiet { theme::craft::KEY } else { 11.0 })
        .child(text(label.to_owned()).font(if quiet { LINE } else { PRESS }).color(color).a11y_hidden());
    let b = match kind {
        Kind::Primary => b.craft_primary(k.dark),
        Kind::Key | Kind::Danger => b.craft_key(k.dark),
        Kind::Quiet => b.hover(i.hover),
    };
    pressed::<S>(k, b, act)
}

fn corner<S: Host>(k: &Kit, key: &str, label: &str, glyph: &'static rune::Icon, go: fn(&mut S, &mut Tx)) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .size(32.0, 32.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .cursor(rune::Cursor::Pointer)
        .child(icon(glyph, 15.0).color(i.muted).a11y_hidden())
        .on_press_tx(go)
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            let enter = ev.key == rune::Key::Enter && !tx.key_repeat();
            if enter {
                go(s, tx);
            }
            enter
        });
    k.interactive(b)
}

// ---------------------------------------------------------------------------------------------
// A phone that asks

/// The question, what to know for it, and its two answers.
fn question_words<S: Host>(k: &Kit, phone: &Phone, a: &Asking) -> (String, String, Vec<El>) {
    let (head, under, buttons) = asks::<S>(k, a);
    // Answered: nothing to press any more until it's carried out.
    let done = phone.answering().map(|yes| {
        let words = if yes { "Connecting…" } else { "Turning it away…" };
        row().key("phone-answering").role("status").h(46.0).center().child(text(words).font(PRESS).color(theme::ink(k.dark).muted))
    });
    (head, under, done.map_or(buttons, |d| vec![d]))
}

fn asks<S: Host>(k: &Kit, a: &Asking) -> (String, String, Vec<El>) {
    let answer = |key: &str, label: &str, kind: Kind, yes: bool| button::<S>(k, key, label, kind, Act::Answer(yes));
    if a.old_way {
        // Nothing to compare, and its name is only what it says of itself: No is the answer to give
        // unless the person is doing this right now.
        return (
            "Are you connecting a device now?".to_owned(),
            format!("One that calls itself “{}” wants to read your mail. If that isn't you, right now, choose No.", a.called()),
            vec![answer("phone-yes", "Yes, that's me", Kind::Key, true), answer("phone-no", "No", Kind::Primary, false)],
        );
    }
    (
        format!("Does your {} show {}?", inbox_api::connect::device(a.called()), whole(&a.spaced())),
        format!("{} wants to read your mail. If yours shows another number, or none, choose No.", a.called()),
        vec![answer("phone-no", "No", Kind::Key, false), answer("phone-yes", "Yes, connect it", Kind::Primary, true)],
    )
}

/// The same question over whatever else is on screen, when the page isn't open. Only a press on Yes
/// says yes: keys typed on into the sheet do nothing, Escape is a no, and a press beside it is nothing.
/// None of it while the window asks something else (`Phone::make_way`).
pub fn question<S: Host>(k: &Kit, phone: &Phone, layer: &mut Vec<El>) {
    if !phone.over_mail() {
        return;
    }
    if let Some(a) = phone.question() {
        let (head, under, buttons) = question_words::<S>(k, phone, a);
        return over::<S>(k, head, Some(under), buttons, Act::Answer(false), layer);
    }
    if phone.unsure() {
        return over::<S>(k, UNSURE.to_owned(), None, vec![button::<S>(k, "phone-see", SEE, Kind::Primary, Act::See)], Act::Keep, layer);
    }
    // A yes given here that came to nothing.
    let Some(p) = phone.unsaid() else { return };
    let why = match p {
        Problem::Full => "You have eight devices connected. To disconnect one, open Settings, then Your iPhone.",
        Problem::FullHere => "Eight devices were connected through this Mac. To disconnect one of those, open Settings, then Your iPhone.",
        Problem::Marks => MARKS,
        Problem::NoRoom => NO_ROOM,
        Problem::TooLate => "It had stopped waiting for an answer. For a new code, open Settings, then Your iPhone.",
        _ => "Letting it in didn't work. For a new code, open Settings, then Your iPhone.",
    };
    let ok = button::<S>(k, "phone-unsaid-ok", "OK", Kind::Primary, Act::Keep);
    over::<S>(k, "That device isn't connected".to_owned(), Some(why.to_owned()), vec![ok], Act::Keep, layer);
}

fn over<S: Host>(k: &Kit, head: String, under: Option<String>, buttons: Vec<El>, escape: Act, layer: &mut Vec<El>) {
    let i = theme::ink(k.dark);
    let safe = theme::frame::safe();
    let w = 520.0_f32.min(theme::frame::window_width() - 40.0).max(280.0);
    let panel = col()
        .key("phone-question")
        .role("alertdialog")
        .label(head.clone())
        .w(w)
        .padding(32.0)
        .gap(10.0)
        .items_center()
        .radius(theme::depth::SHEET)
        .fill(i.raised)
        .border(1.0, i.edge)
        .modal(false, |_: &mut S| {})
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key == rune::Key::Escape && !tx.key_repeat() {
                s.phone_act(escape.clone(), tx);
            }
            // Tab goes between the answers; nothing else reaches the mail behind.
            ev.key != rune::Key::Tab
        })
        // The keys rest here, not on an answer: a space typed on as it comes up answers nothing.
        .child(row().key("phone-question-rest").focusable(true).tab_index(-1).autofocus().no_focus_ring().size(60.0, 60.0).mb(8.0).center().radius(17.0).fill(i.chip).child(icon(&icons::IPHONE, 28.0).color(i.text).a11y_hidden()))
        .child(text(head).key("phone-question-head").role("heading").font(HEAD_SMALL).color(i.text).align(rune::Align::Center).wrap().w_full())
        .children(under.map(|under| text(under).font(UNDER_SMALL).color(i.muted).align(rune::Align::Center).wrap().w_full()))
        .child(row().w_full().pt(16.0).gap(10.0).justify_center().flex_wrap().children(buttons));
    layer.push(el().key("phone-question-scrim").absolute(0.0, 0.0).w_full().h_full().fill(theme::depth::scrim(k.dark)).token_motion(k.motion.overlay).a11y_hidden());
    layer.push(col().key("phone-question-layer").absolute(0.0, 0.0).w_full().h_full().pt(safe[0]).pb(safe[2]).center().child(k.elevate(panel, &k.elevation.overlay)));
}

/// A yes no answer came to: the sentence, and the way to know.
const UNSURE: &str = "Aplos can't tell whether it's connected";
const SEE: &str = "See what's connected";

/// A question nobody answered: what the phone says of it too.
pub const RAN_OUT: &str = inbox_api::connect::RAN_OUT;
/// What a notification says of a phone that asked, once it's too late.
pub const ASKED: &str = "A phone wanted to read your mail";

/// What a notification says of it while Aplos isn't in front.
pub const ASKS: (&str, &str) = ("A phone wants to read your mail", "Open Aplos to say yes or no. Without an answer it isn't let in.");

// ---------------------------------------------------------------------------------------------
// The page

struct Page<'a> {
    k: &'a Kit,
    mail: &'a Mail,
    phone: &'a Phone,
    w: f32,
    h: f32,
    both: bool,
}

/// What stands on the page: the sentence, the two devices, the buttons.
struct Scene {
    key: &'static str,
    head: String,
    under: String,
    mac: El,
    iphone: El,
    /// How far the two are: nothing yet, asking, joined.
    link: u8,
    /// What a small window shows of them.
    small: Small,
    buttons: Vec<El>,
}

enum Small {
    /// As large as there is room: what the page is for.
    Code,
    /// The list of phones, or this Mac's choice.
    Mac,
    /// Only where it fits whole; the words say it all.
    Iphone,
    Nothing,
}

impl Page<'_> {
    fn body<S: Host>(&self) -> El {
        let (k, i) = (self.k, theme::ink(self.k.dark));
        let screen = self.phone.screen();
        let s = match screen {
            Screen::Looking => self.looking(),
            Screen::Start => self.start::<S>(),
            Screen::Missing(what) => self.missing::<S>(what),
            Screen::Code { code, hint } => self.scan(code, hint),
            Screen::Asking(a) => self.asking::<S>(a),
            Screen::Connected(d) => self.connected::<S>(d),
            Screen::Unsure => self.unsure::<S>(),
            Screen::Sleep => self.sleep::<S>(),
            Screen::Phones { .. } if let Some(leaving) = self.phone.leaving() => self.old_connection::<S>(&leaving),
            Screen::Phones { sure } => self.phones::<S>(sure),
            Screen::Trouble(t) => self.trouble::<S>(t),
        };
        let (head, under) = match self.both {
            true if self.h >= 660.0 => (HEAD, UNDER),
            true => (HEAD_LOWER, UNDER_LOWER),
            false => (HEAD_SMALL, UNDER_SMALL),
        };
        // New words rise in a little as the last ones go: they are never on screen together.
        let words = col()
            .key(format!("phone-words-{}", s.key))
            .role("status")
            .w_full()
            .items_center()
            .gap(8.0)
            .child(text(s.head).key("phone-head").role("heading").font(head).color(i.text).align(rune::Align::Center).wrap().w_full().max_w(740.0))
            .child(text(s.under).key("phone-under").font(under).color(i.muted).align(rune::Align::Center).wrap().w_full().max_w(600.0))
            .transition(Transition::offset(0.0, 6.0).combined(Transition::opacity()).springs(SpringPair::new(Spring::new(0.2, 0.0), Spring::NONE)));
        // Beside "can't tell" nothing else is said.
        let wrong = self.phone.problem.filter(|_| screen != Screen::Unsure).map(|p| match p {
            // The new code is up already.
            Problem::RanOut if matches!(screen, Screen::Code { .. }) => "Nobody answered in time. Scan this code, and keep Aplos open.",
            p => problem(p),
        });
        // That one went well: only something harmless is left.
        let fine = self.phone.problem == Some(Problem::EntryLeft);
        let wrong = wrong.map(|words| text(words).key("phone-problem").role(if fine { "status" } else { "alert" }).font(LINE).color(if fine { i.muted } else { k.c.danger.fg }).align(rune::Align::Center).wrap().w_full().max_w(640.0));
        let buttons = row().key("phone-buttons").w_full().gap(10.0).justify_center().center_y().instant_changes();
        if self.both {
            return col()
                .key("phone-page")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(36.0)
                .pb(26.0)
                // The words have room for two lines and the buttons their place, used or not: the
                // devices stay where they are.
                .child(col().w_full().h(if self.h >= 660.0 { 104.0 } else { 96.0 }).child(words))
                .child(row().key("phone-stage").w_full().grow(1.0).min_h(0.0).center().gap(24.0).child(s.mac).child(link(k, s.link)).child(s.iphone))
                .child(col().w_full().min_h(72.0).gap(8.0).items_center().justify_end().children(wrong).child(buttons.h(46.0).children(s.buttons)));
        }
        let room = self.h - 44.0 - 24.0 - 170.0 - if s.buttons.is_empty() { 0.0 } else { 62.0 };
        let shown = match (s.small, screen) {
            (Small::Code, Screen::Code { code: made, .. }) => {
                let side = room.min(self.w - 48.0).clamp(170.0, 280.0);
                Some(row().key("phone-code-place").size(side, side).center().radius(16.0).fill(Color::WHITE).children(made.map(|c| code(c, side))))
            }
            (Small::Mac, _) => Some(s.mac),
            (Small::Iphone, _) => (room >= IPHONE.1).then_some(s.iphone),
            _ => None,
        };
        // What doesn't fit scrolls, but the buttons stay in sight.
        col()
            .key("phone-page")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(
                col()
                    .key("phone-scroll")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .px(24.0)
                    .pb(12.0)
                    .scroll(rune::ScrollSpec { stick_bottom: false })
                    .scroll_edge_fade(14.0)
                    .child(col().key("phone-small").w_full().min_h(self.h - 44.0 - 24.0 - 74.0).items_center().justify_center().gap(18.0).child(words).children(shown)),
            )
            .child(col().w_full().px(24.0).pb(20.0).gap(8.0).items_center().children(wrong).children((!s.buttons.is_empty()).then(|| buttons.flex_wrap().children(s.buttons))))
    }

    /// For the moment until it's known whether there's a phone: nothing is said of any.
    fn looking(&self) -> Scene {
        Scene {
            key: "looking",
            head: "Your iPhone".into(),
            under: if self.phone.available { "Looking…" } else { "Aplos can't connect phones here." }.into(),
            mac: mac(self.k, "mail", Some(self.mail_on_mac())),
            iphone: iphone(self.k, "nothing", el().w_full().h_full()).opacity(0.45),
            link: 0,
            small: Small::Nothing,
            buttons: vec![],
        }
    }

    /// Neither yes nor no is claimed, in words or in the drawing.
    fn unsure<S: Host>(&self) -> Scene {
        Scene { key: "unsure", head: UNSURE.into(), under: String::new(), buttons: vec![button::<S>(self.k, "phone-see", SEE, Kind::Primary, Act::See)], ..self.looking() }
    }

    fn start<S: Host>(&self) -> Scene {
        Scene {
            key: "start",
            head: "Your mail, on your iPhone too".into(),
            under: "It comes straight from this Mac, at home and away.".into(),
            mac: mac(self.k, "mail", Some(self.mail_on_mac())),
            iphone: iphone(self.k, "first", self.first_screen()),
            link: 0,
            small: Small::Iphone,
            buttons: may_connect(self.phone.problem)
                .then(|| button::<S>(self.k, "phone-connect", "Connect your iPhone", Kind::Primary, Act::Connect))
                .into_iter()
                .collect(),
        }
    }

    fn scan(&self, made: Option<&Code>, hint: Option<Hint>) -> Scene {
        let same = self.phone.now.tailscale_account.as_deref().map_or_else(|| "the same account as here".to_owned(), |a| format!("the account {a}"));
        let (head, under) = match hint {
            None => ("Scan this with Aplos on your iPhone".to_owned(), "Open Aplos there, tap Scan code, and point it at this screen.".to_owned()),
            Some(Hint::Quiet) => ("Nothing yet?".into(), format!("Your iPhone needs Tailscale too, turned on, with {same}.")),
            Some(Hint::NoIphone) => ("Your iPhone needs Tailscale too".into(), format!("Get it from the App Store and sign in with {same}. Then scan the code.")),
            Some(Hint::Offline) => ("Tailscale seems to be off on your iPhone".into(), "Open it there and turn it on. Then scan the code.".into()),
            Some(Hint::Refused) => ("That phone wasn't let in".into(), "Here's a new code for yours. Open Aplos there, tap Scan code, and point it at this screen.".into()),
        };
        let screen = row().size(MAC.0, MAC.1).center().fill(Color::WHITE).children(made.map(|c| code(c, MAC.1 - 4.0)));
        let (shows, there) = match hint {
            Some(Hint::NoIphone) => ("without", self.note("Tailscale", "Not on this iPhone")),
            Some(Hint::Offline) => ("without", self.note("Tailscale", "Off")),
            _ => ("camera", self.camera(made)),
        };
        // Each hint's words rise in by themselves, also one after another.
        let key = match hint {
            None => "scan",
            Some(Hint::Refused) => "refused",
            Some(_) => "hint",
        };
        Scene { key, head, under, mac: mac(self.k, "code", Some(screen)), iphone: iphone(self.k, shows, there), link: 0, small: Small::Code, buttons: vec![] }
    }

    fn asking<S: Host>(&self, a: &Asking) -> Scene {
        let i = theme::ink(self.k.dark);
        let (head, under, buttons) = question_words::<S>(self.k, self.phone, a);
        if a.old_way {
            // It shows no number, so neither is one drawn here.
            return Scene { key: "asking", head, under, mac: mac(self.k, "mail", Some(self.mail_on_mac())), iphone: iphone(self.k, "first", self.first_screen()), link: 1, small: Small::Nothing, buttons };
        }
        let digits = |size: f32| text(a.spaced()).font(TextStyle::new(size, 580.0).lh(size * 1.2).tracking(0.5).features("'tnum' 1")).color(i.text);
        Scene {
            key: "asking",
            head,
            under,
            mac: mac(self.k, "digits", Some(row().size(MAC.0, MAC.1).center().fill(i.page).child(digits(58.0).label(a.digits.chars().map(|c| c.to_string()).collect::<Vec<_>>().join(" "))))),
            iphone: iphone(self.k, "digits", col().w_full().h_full().fill(i.page).center().gap(8.0).child(digits(31.0)).child(text("Say yes on your Mac").font(ty::META).color(i.muted)).a11y_hidden()),
            link: 1,
            small: Small::Nothing,
            buttons,
        }
    }

    fn connected<S: Host>(&self, d: &Device) -> Scene {
        Scene {
            key: "connected",
            // The phone's own sentence, as a heading.
            head: phone_or_pad(d).map_or_else(|| "It's connected".to_owned(), |_| inbox_api::connect::said(inbox_api::connect::CONNECTED, d.called()).trim_end_matches('.').to_owned()),
            // Without its model it has only its kind for a name.
            under: match d.model.as_deref() {
                Some(model) => format!("{model} is connected, and stays connected."),
                None if phone_or_pad(d).is_some() => "It's connected, and stays connected.".to_owned(),
                None => format!("{} can read your mail now.", d.called()),
            },
            mac: mac(self.k, "mail", Some(self.mail_on_mac())),
            iphone: iphone(self.k, "mail", self.arrives()),
            link: 2,
            small: Small::Iphone,
            // For a yes that was a mistake.
            buttons: vec![button::<S>(self.k, "phone-not-mine", "Not yours?", Kind::Quiet, Act::AskDisconnect(d.id.clone())).label(format!("Not yours? Disconnect {}", d.called())), button::<S>(self.k, "phone-done", "Done", Kind::Primary, Act::Done)],
        }
    }

    fn missing<S: Host>(&self, what: Tailscale) -> Scene {
        // Without an app to open, a button would do nothing: the words say it.
        let app = self.phone.tailscale_app || what == Tailscale::Missing;
        let (head, under, act, state) = match what {
            Tailscale::Missing => ("First, Tailscale on this Mac", "A free app from another company that links your own devices. Your iPhone reaches this Mac through it, and nobody else does.", "Get Tailscale", "Not on this Mac"),
            Tailscale::Off => ("Tailscale is off on this Mac", if app { "Your iPhone reaches this Mac through it. Turn it on there, and your code appears here." } else { "Your iPhone reaches this Mac through it. Turn it on the way you set it up, and your code appears here." }, "Open Tailscale", "Off"),
            Tailscale::SignedOut | Tailscale::On => ("Tailscale needs you to sign in", "Your iPhone reaches this Mac through it. Use the same account on both, and your code appears here.", "Open Tailscale", "Signed out"),
        };
        let mut buttons = vec![button::<S>(self.k, "phone-later", "Not now", Kind::Key, Act::Back)];
        if app {
            buttons.push(button::<S>(self.k, "phone-fix", act, Kind::Primary, Act::Fix(what)));
        }
        Scene {
            key: "missing",
            head: head.into(),
            under: under.into(),
            mac: mac(self.k, "without", Some(col().size(MAC.0, MAC.1).fill(theme::ink(self.k.dark).page).child(self.note("Tailscale", state)))),
            iphone: iphone(self.k, "first", self.first_screen()).opacity(0.45),
            link: 0,
            small: Small::Nothing,
            buttons,
        }
    }

    fn sleep<S: Host>(&self) -> Scene {
        Scene {
            key: "sleep",
            head: "When this Mac sleeps, new mail waits".into(),
            under: "Close the lid, and your iPhone gets no new mail until you open it again. The mail it has stays readable.".into(),
            // The choice is this Mac's, so it stands under it; alone where the Mac has no room.
            mac: if self.both { col().key("phone-asleep").h(MAC.1 + 29.0).justify_end().items_center().gap(22.0).child(mac(self.k, "closed", None).h(ASLEEP).min_h(ASLEEP)).child(self.awake::<S>(MAC.0 + 60.0)) } else { self.awake::<S>((self.w - 48.0).min(460.0)) },
            iphone: iphone(self.k, "asleep", self.mail_on_phone(true, false)),
            link: 0,
            small: Small::Mac,
            buttons: vec![button::<S>(self.k, "phone-understood", "Done", Kind::Primary, Act::Back)],
        }
    }

    /// What this Mac can do about it, as its own row with Settings' switch; `w` wide.
    fn awake<S: Host>(&self, w: f32) -> El {
        let (k, i) = (self.k, theme::ink(self.k.dark));
        let name = "Keep this Mac awake while it's plugged in";
        row()
            .key("phone-awake")
            .w(w)
            .min_h(66.0)
            .px(18.0)
            .py(11.0)
            .gap(16.0)
            .center_y()
            .radius(14.0)
            .fill(i.raised)
            .border(1.0, i.rule)
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(name).font(theme::weight(LINE, 560.0)).color(i.text).wrap().w_full().a11y_hidden())
                    .child(text("With the lid closed it may still sleep.").font(ty::PREVIEW).color(i.muted).wrap().w_full()),
            )
            .child(crate::parts::settings::toggle_switch::<S>(k, "phone-awake", name, self.phone.now.mac.keep_awake, |s, on, tx| s.phone_act(Act::KeepAwake(on), tx)))
    }

    fn trouble<S: Host>(&self, t: Trouble) -> Scene {
        let under = match t {
            Trouble::NoWay => "Your iPhone can't reach this Mac at the moment. Check that both are online, then try again.",
            Trouble::NoKey => "Aplos can't connect phones on this Mac right now. Its key for that can't be read.",
        };
        Scene {
            key: "trouble",
            head: "That didn't work".into(),
            under: under.into(),
            mac: mac(self.k, "mail", Some(self.mail_on_mac())),
            iphone: iphone(self.k, "first", self.first_screen()).opacity(0.45),
            link: 0,
            small: Small::Nothing,
            buttons: vec![button::<S>(self.k, "phone-later", "Not now", Kind::Key, Act::Back), button::<S>(self.k, "phone-again", "Try again", Kind::Primary, Act::Connect)],
        }
    }

    /// Devices, each with when it was last there; `end`: what stands at a row's end.
    fn list<'d>(&self, devices: impl Iterator<Item = &'d Device>, end: impl Fn(&Device) -> Option<El>) -> El {
        let i = theme::ink(self.k.dark);
        let rows = devices.enumerate().flat_map(|(n, d)| {
            let rule = (n > 0).then(|| el().w_full().h(1.0).min_h(1.0).fill(i.rule).a11y_hidden());
            let line = row()
                .key(format!("phone-{}", d.id))
                .role("listitem")
                .w_full()
                .min_h(70.0)
                .px(18.0)
                .gap(12.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(d.called().to_owned()).font(theme::weight(PRESS, 580.0)).color(i.text).truncate())
                        .child(text(under(d, self.mail)).font(ty::PREVIEW).color(i.muted).wrap().max_lines(2)),
                )
                .children(end(d));
            rule.into_iter().chain(Some(line))
        });
        // Many scroll in their own card.
        col()
            .key("phone-cards")
            .role("list")
            .w_full()
            .max_h(if self.both { 260.0 } else { 230.0 })
            .radius(14.0)
            .fill(i.raised)
            .border(1.0, i.rule)
            .clip_rounded(14.0)
            .child(col().key("phone-cards-scroll").w_full().shrink().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).children(rows))
    }

    fn side(&self) -> El {
        col().key("phone-side").w(if self.both { MAC.0 + 60.0 } else { (self.w - 48.0).min(460.0) }).gap(10.0).transition(fades_in())
    }

    /// Whether the connection from before may go. Every device that goes with it is named, and what
    /// stays is said: two of them can bear the same name, and nobody can tell which is whose.
    fn old_connection<S: Host>(&self, leaving: &[&Device]) -> Scene {
        let (k, i) = (self.k, theme::ink(self.k.dark));
        let stays = match self.phone.now.phones.iter().filter(|d| !d.old_way).find_map(phone_or_pad) {
            Some(kind) => format!("The {kind} you connected here stays connected."),
            None => "What you connected here stays connected.".to_owned(),
        };
        let under = if leaving.is_empty() { format!("Nobody uses it any more. {stays}") } else { format!("{stays} What still uses the old one is signed out, and mail not sent from it yet may be lost.") };
        let side = self.side().children((!leaving.is_empty()).then(|| text("This signs out:").font(LINE).color(i.muted).px(4.0))).children((!leaving.is_empty()).then(|| self.list(leaving.iter().copied(), |_| None)));
        Scene {
            key: "old",
            head: "Remove the old connection?".into(),
            under,
            mac: if leaving.is_empty() && self.both { mac(k, "mail", Some(self.mail_on_mac())) } else { side },
            iphone: iphone(k, "mail", self.mail_on_phone(false, false)),
            link: 2,
            small: if leaving.is_empty() { Small::Nothing } else { Small::Mac },
            // Keeping it harms nobody, so that is the strong one.
            buttons: vec![button::<S>(k, "phone-old-remove", "Remove", Kind::Danger, Act::RemoveOld), button::<S>(k, "phone-old-keep", "Keep it", Kind::Primary, Act::Keep)],
        }
    }

    fn phones<S: Host>(&self, sure: Option<&Device>) -> Scene {
        let (k, i, off) = (self.k, theme::ink(self.k.dark), self.phone.now.tailscale);
        let cut = cut_off(self.phone);
        let card = self.list(self.phone.now.phones.iter(), |d| {
            let asked = sure.is_some_and(|s| s.id == d.id);
            (!asked).then(|| button::<S>(k, &format!("phone-{}-off", d.id), "Disconnect", Kind::Quiet, Act::AskDisconnect(d.id.clone())).label(format!("Disconnect {}", d.called())))
        });
        let foot = row()
            .w_full()
            .px(4.0)
            .gap(6.0)
            .center_y()
            .justify_between()
            .flex_wrap()
            .child(text("Lost one? Disconnect it here.").font(ty::PREVIEW).color(i.muted))
            .children(self.phone.sleeps().then(|| button::<S>(k, "phone-sleep", "When this Mac sleeps", Kind::Quiet, Act::Sleep)));
        // Once an iPhone comes the new way: the one from before can go. Offered, never done by itself.
        let old = (self.phone.old_may_go() && sure.is_none() && off == Tailscale::On).then(|| {
            row()
                .key("phone-old")
                .w_full()
                .px(4.0)
                .gap(6.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(text("The connection from before is still there.").font(ty::PREVIEW).color(i.muted))
                .child(button::<S>(k, "phone-old-ask", "Remove it", Kind::Quiet, Act::AskRemoveOld))
        });
        let side = self.side().child(card).child(foot).children(old);
        // With none among them the drawn iPhone is still without the mail, and the page offers it.
        let phones = self.phone.now.phones.iter().any(|d| phone_or_pad(d).is_some());
        let (head, under, buttons) = match sure {
            Some(d) => (
                format!("Disconnect {}?", d.called()),
                match phone_or_pad(d) {
                    // Read by somebody whose phone was stolen: only what is sure.
                    Some(_) if d.old_way => "It gets nothing more from now on. Its mail may stay on it, and mail it hasn't sent yet may be lost.",
                    Some(_) => "It gets nothing more from now on. Once it reaches this Mac again, its mail goes, and so does mail it hasn't sent yet.",
                    None if d.here => "It's a program on this Mac, not a phone. It's signed out from this moment, but because it runs here it may sign in again.",
                    None => "It's signed out and gets nothing more from this moment. Nothing changes on this Mac.",
                }
                .to_owned(),
                vec![button::<S>(k, "phone-keep", "Keep", Kind::Key, Act::Keep), button::<S>(k, "phone-disconnect", "Disconnect", Kind::Danger, Act::Disconnect)],
            ),
            None if let Some(kind) = cut => {
                let act = if off == Tailscale::Missing { "Get Tailscale" } else { "Open Tailscale" };
                let app = self.phone.tailscale_app || off == Tailscale::Missing;
                (format!("Your {kind} gets no mail now"), format!("{}. Your {kind} reaches this Mac through it.", without(off)), app.then(|| button::<S>(k, "phone-fix", act, Kind::Primary, Act::Fix(off))).into_iter().collect())
            }
            None => (
                list_title(&self.phone.now.phones).to_owned(),
                self.phone.last().map(|d| format!("{}. {}.", d.called(), last_here(d, self.mail))).unwrap_or_default(),
                may_connect(self.phone.problem)
                    .then(|| if phones { button::<S>(k, "phone-connect", "Connect another", Kind::Key, Act::Connect) } else { button::<S>(k, "phone-connect", "Connect your iPhone", Kind::Primary, Act::Connect) })
                    .into_iter()
                    .collect(),
            ),
        };
        let gone = sure.is_some() || cut.is_some();
        let here = self.phone.now.phones.iter().any(|d| d.connected && phone_or_pad(d).is_some());
        let drawn = if phones { iphone(k, "mail", self.mail_on_phone(false, false)) } else { iphone(k, "first", self.first_screen()) };
        Scene { key: if sure.is_some() { "sure" } else { "phones" }, head, under, mac: side, iphone: drawn.opacity(if gone { 0.45 } else { 1.0 }), link: if gone || !here { 0 } else { 2 }, small: Small::Mac, buttons }
    }

    // -----------------------------------------------------------------------------------------
    // What the two screens show

    /// The Aplos app before it has a Mac, as its first screen is.
    fn first_screen(&self) -> El {
        let i = theme::ink(self.k.dark);
        col()
            .w_full()
            .h_full()
            .fill(i.page)
            .items_center()
            .pt(96.0)
            .px(8.0)
            .child(row().size(46.0, 46.0).center().radius(11.0).fill(i.text).child(icon(&icons::ENVELOPE, 24.0).color(i.page)))
            .child(text("Aplos Mail").font(TextStyle::new(17.0, 680.0).lh(22.0)).color(i.text).pt(12.0))
            .child(text("Your mail stays on your Mac.").font(TextStyle::new(10.5, 400.0).lh(15.0)).color(i.muted).align(rune::Align::Center).wrap().w_full().pt(3.0))
            .child(el().grow(1.0))
            .child(row().w(IPHONE.0 - 40.0).h(38.0).mb(24.0).center().radius(19.0).fill(i.primary).child(text("Scan code").font(TextStyle::new(13.0, 600.0).lh(17.0)).color(i.on_primary)))
            .a11y_hidden()
    }

    /// The app's camera, the code in its frame.
    fn camera(&self, made: Option<&Code>) -> El {
        let bright = Color::WHITE;
        let bracket = |x: f32, y: f32, sides: [f32; 4], corners: [f32; 4]| el().absolute(x, y).size(22.0, 22.0).corners(corners).border_sides(sides, bright);
        let side = 116.0;
        let (left, top, far) = ((IPHONE.0 - 12.0 - side) / 2.0, 112.0, side - 22.0);
        el().w_full()
            .h_full()
            .fill(rune::oklcha(0.24, 0.0, 0.0, 1.0))
            .children(made.map(|c| row().absolute(left + 14.0, top + 14.0).size(side - 28.0, side - 28.0).center().child(code(c, side - 28.0).key("phone-code-seen").radius(4.0))))
            .child(bracket(left, top, [2.5, 0.0, 0.0, 2.5], [8.0, 0.0, 0.0, 0.0]))
            .child(bracket(left + far, top, [2.5, 2.5, 0.0, 0.0], [0.0, 8.0, 0.0, 0.0]))
            .child(bracket(left + far, top + far, [0.0, 2.5, 2.5, 0.0], [0.0, 0.0, 8.0, 0.0]))
            .child(bracket(left, top + far, [0.0, 0.0, 2.5, 2.5], [0.0, 0.0, 0.0, 8.0]))
            .child(row().absolute(0.0, 276.0).w_full().center().child(text("Point at the code").font(TextStyle::new(12.0, 500.0).lh(16.0)).color(bright)))
            .a11y_hidden()
    }

    /// The other app a device needs, and how it is there.
    fn note(&self, name: &str, state: &str) -> El {
        let i = theme::ink(self.k.dark);
        col()
            .w_full()
            .h_full()
            .fill(i.page)
            .center()
            .gap(3.0)
            .child(row().size(52.0, 52.0).mb(9.0).center().radius(13.0).fill(i.chip).child(icon(&icons::JOINED, 24.0).color(i.text)))
            .child(text(name.to_owned()).font(theme::weight(ty::ROW, 600.0)).color(i.text))
            .child(text(state.to_owned()).font(ty::META).color(i.muted))
            .a11y_hidden()
    }

    fn top_mail(&self, n: usize) -> Vec<(String, String, bool)> {
        self.mail.list().held().iter().filter_map(|r| if let Row::Thread(t) = r { Some((crate::parts::rows::who(t).0, t.facts.subject.clone(), t.facts.unread)) } else { None }).take(n).collect()
    }

    fn mail_on_mac(&self) -> El {
        let i = theme::ink(self.k.dark);
        let rows = self.top_mail(7).into_iter().map(|(who, subject, unread)| {
            row()
                .w_full()
                .h(33.0)
                .px(14.0)
                .gap(10.0)
                .center_y()
                .child(el().size(5.0, 5.0).min_w(5.0).radius(2.5).fill(if unread { i.accent } else { Color::TRANSPARENT }))
                .child(text(who).font(TextStyle::new(11.5, if unread { 600.0 } else { 450.0 }).lh(15.0)).color(i.text).truncate().w(96.0).min_w(96.0))
                .child(text(subject).font(TextStyle::new(11.5, 400.0).lh(15.0)).color(i.muted).truncate().grow(1.0).shrink().min_w(0.0))
        });
        col().size(MAC.0, MAC.1).fill(i.page).child(row().w_full().h(30.0).px(14.0).gap(5.0).center_y().children((0..3).map(|_| el().size(7.0, 7.0).radius(3.5).fill(i.chip)))).children(rows).a11y_hidden()
    }

    /// Connected: the phone says so for a moment, as the real one does, then its mail comes in.
    fn arrives(&self) -> El {
        let i = theme::ink(self.k.dark);
        let said = col()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .gap(12.0)
            .child(row().size(52.0, 52.0).center().radius(26.0).fill(i.primary).child(icon(&glyphs::CHECK, 23.0).color(i.on_primary)))
            .child(text("Connected").font(TextStyle::new(17.0, 660.0).lh(22.0)).color(i.text));
        let mail = el().key("phone-arrives").absolute(0.0, 0.0).w_full().h_full().child(self.mail_on_phone(false, true)).transition(Transition::opacity().springs(SpringPair::new(Spring::new(0.12, 0.0), Spring::NONE))).enter_delay(self.moment()).animated_changes();
        el().w_full().h_full().fill(i.page).child(said).child(mail).a11y_hidden()
    }

    /// How long the drawn phone says "Connected"; nothing is held back with Reduce Motion.
    fn moment(&self) -> f32 {
        if crate::shell::turn::reduced() { 0.0 } else { 0.9 }
    }

    /// `asleep`: what the real phone says over the list while the Mac sleeps. `arrive`: the rows
    /// come in one after the other.
    fn mail_on_phone(&self, asleep: bool, arrive: bool) -> El {
        let i = theme::ink(self.k.dark);
        let small = |weight: f32| TextStyle::new(11.0, weight).lh(14.5);
        let rows = self.top_mail(if asleep { 4 } else { 6 }).into_iter().enumerate().map(|(n, (who, subject, unread))| {
            let r = col()
                .key(format!("phone-mail-{n}"))
                .w_full()
                .px(10.0)
                .py(5.5)
                .radius(10.0)
                .fill(i.chip)
                .child(text(who).font(small(if unread { 650.0 } else { 500.0 })).color(i.text).truncate())
                .child(text(subject).font(small(400.0)).color(i.muted).truncate());
            if arrive {
                // Once "Connected" is covered, so no words show through others.
                let wait = if crate::shell::turn::reduced() { 0.0 } else { self.moment() + 0.14 + 0.05 * n as f32 };
                r.transition(Transition::offset(0.0, 10.0).combined(Transition::opacity()).springs(SpringPair::new(Spring::new(0.35, 0.0), Spring::NONE))).enter_delay(wait)
            } else {
                r
            }
        });
        let strip = asleep.then(|| {
            row().w_full().px(9.0).py(8.0).gap(8.0).radius(10.0).border(1.0, i.rule).fill(i.raised).child(icon(&icons::MOON, 14.0).color(i.muted).mt(1.0)).child(
                col().grow(1.0).shrink().min_w(0.0).child(text("Your Mac isn't answering").font(small(600.0)).color(i.text).wrap()).child(text("It may be asleep.").font(small(400.0)).color(i.muted).wrap()),
            )
        });
        col().w_full().h_full().fill(i.page).pt(34.0).px(9.0).gap(5.0).child(text("Today").font(TextStyle::new(19.0, 700.0).lh(24.0).tracking(-0.3)).color(i.text).px(5.0)).children(strip).children(rows).a11y_hidden()
    }
}

// ---------------------------------------------------------------------------------------------
// The two devices

/// The code, `side` points wide at most with its white edge: flat black on white whatever the
/// theme, on whole half points, so a camera reads it.
fn code(c: &Code, side: f32) -> El {
    const QUIET: usize = 3;
    let n = c.side + 2 * QUIET;
    let m = ((side / n as f32) * 2.0).floor().max(2.0) / 2.0;
    let at = |x: usize| (x + QUIET) as f32 * m;
    let whole = n as f32 * m;
    let mut q = el().key("phone-code").role("img").label("A code for Aplos on your iPhone").size(whole, whole).min_w(whole).radius(14.0).fill(Color::WHITE);
    for &(x, y, run) in &c.runs {
        q = q.child(el().absolute(at(x), at(y)).size(run as f32 * m, m).fill(Color::BLACK));
    }
    q
}

/// The devices' frame: black by day; on a dark page a grey that shows.
fn bezel(k: &Kit) -> Color {
    rune::oklcha(if k.dark { 0.40 } else { 0.21 }, 0.0, 0.0, 1.0)
}

/// The next thing fades in as the last one goes at once: no words ever show through others.
fn fades_in() -> Transition {
    Transition::opacity().springs(SpringPair::new(Spring::new(0.2, 0.0), Spring::NONE))
}

/// What a device shows. What changes inside one screen lands at once; nothing slides about in it.
fn shown(key: String, screen: El) -> El {
    el().key(key).absolute(0.0, 0.0).w_full().h_full().child(screen).transition(fades_in()).instant_changes()
}

/// The laptop. No screen: its lid is closed, and it sleeps.
fn mac(k: &Kit, key: &str, screen: Option<El>) -> El {
    let i = theme::ink(k.dark);
    let ((w, h), open) = (MAC, screen.is_some());
    let moon = (!open).then(|| {
        row()
            .key("phone-moon")
            .h(72.0)
            .items_start()
            .child(icon(&icons::MOON, 40.0).color(i.faint))
            .a11y_hidden()
            .transition(Transition::opacity().springs(SpringPair::new(Spring::new(0.2, 0.0), Spring::NONE)))
            .enter_delay(if crate::shell::turn::reduced() { 0.0 } else { 0.35 })
    });
    let glass = el().key("phone-glass").absolute(8.0, 8.0).size(w, h).radius(8.0).clip_rounded(8.0).fill(i.page).children(screen.map(|s| shown(format!("phone-mac-{key}"), s)));
    col()
        .key("phone-mac")
        .transition(fades_in())
        .h(h + 29.0)
        .min_h(h + 29.0)
        .items_center()
        .justify_end()
        .children(moon)
        // Closing it folds the lid down onto the base.
        .child(el().key("phone-lid").size(w + 16.0, if open { h + 16.0 } else { 8.0 }).corners(if open { [16.0, 16.0, 4.0, 4.0] } else { [7.0, 7.0, 0.0, 0.0] }).clip_rounded(if open { 16.0 } else { 7.0 }).fill(bezel(k)).motion(Spring::new(0.4, 0.0)).children(open.then_some(glass)))
        .child(row().size(w + 60.0, 13.0).min_h(13.0).justify_center().corners([3.0, 3.0, 11.0, 11.0]).fill(i.chip).border(1.0, i.edge).child(el().size(78.0, 5.0).corners([0.0, 0.0, 5.0, 5.0]).fill(i.edge)).a11y_hidden())
}

fn iphone(k: &Kit, key: &str, screen: El) -> El {
    let i = theme::ink(k.dark);
    let (w, h) = IPHONE;
    el().key("phone-iphone")
        .size(w, h)
        .min_w(w)
        .min_h(h)
        .padding(6.0)
        .radius(36.0)
        .fill(bezel(k))
        .border(1.0, i.edge)
        .opacity_motion(Spring::new(0.2, 0.0))
        .child(el().size(w - 12.0, h - 12.0).radius(30.0).clip_rounded(30.0).fill(i.page).child(shown(format!("phone-screen-{key}"), screen)).child(el().key("phone-island").absolute((w - 12.0 - 50.0) / 2.0, 9.0).size(50.0, 14.0).radius(7.0).fill(Color::BLACK)))
}

/// Between them: faint dots, fuller while a phone asks, a line once they're joined.
fn link(k: &Kit, how: u8) -> El {
    let i = theme::ink(k.dark);
    let r = row().key("phone-link").w(40.0).min_w(40.0).h(4.0).center().a11y_hidden();
    match how {
        2 => r.child(el().key("phone-line").size(40.0, 2.0).radius(1.0).fill(i.text).transition(Transition::opacity())),
        n => r.gap(6.0).children((0..5).map(|_| el().size(3.5, 3.5).radius(1.75).fill(if n == 1 { i.text } else { i.faint }))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, model: Option<&str>) -> Device {
        Device { id: name.to_owned(), name: name.to_owned(), model: model.map(str::to_owned), connected: false, seen_ms: 0, added_ms: 0, old_way: false, here: false }
    }

    /// Everything that can read the mail is listed, and only an iPhone is called one.
    #[test]
    fn a_browser_is_not_called_an_iphone() {
        let (pro, pad, safari, chrome) = (device("iPhone", Some("iPhone 16")), device("iPad", None), device("Safari on iPhone", None), device("Chrome on Windows", None));
        assert_eq!([&pro, &pad, &safari, &chrome].map(phone_or_pad), [Some("iPhone"), Some("iPad"), None, None]);
        assert_eq!(list_title(&[pro.clone()]), "Your iPhone");
        assert_eq!(list_title(&[pro.clone(), pro.clone()]), "Your iPhones");
        let here = Device { here: true, ..device("iPhone", None) };
        assert_eq!((phone_or_pad(&here), list_title(&[pro.clone(), here.clone()]), list_title(&[here])), (None, "Your iPhone", "Where your mail is read"), "a program on this Mac is no device");
        for mixed in [vec![pro.clone(), safari.clone()], vec![safari], vec![pro, pad], vec![chrome]] {
            assert_eq!(list_title(&mixed), "Where your mail is read");
        }
    }

    #[test]
    fn connect_button_is_hidden_when_no_more_devices_can_connect() {
        let k = Kit::neutral(true);
        let mail = Mail::new(Default::default(), inbox_core::LocalClock::now(), &std::collections::HashMap::new());
        for (sample, problem, expect_button) in [
            ("phones", None, true),
            ("phones", Some(Problem::Full), true),
            ("phones", Some(Problem::Marks), false),
            ("phones", Some(Problem::NoRoom), false),
            ("start", None, true),
            ("start", Some(Problem::Marks), false),
            ("start", Some(Problem::NoRoom), false),
        ] {
            let mut phone = Phone::sample(sample);
            phone.problem = problem;
            let page = Page { k: &k, mail: &mail, phone: &phone, both: true, w: 960.0, h: 720.0 };
            let scene = if sample == "start" { page.start::<crate::app::App>() } else { page.phones::<crate::app::App>(None) };
            assert_eq!(!scene.buttons.is_empty(), expect_button, "{sample} / {problem:?}");
        }
    }
}
