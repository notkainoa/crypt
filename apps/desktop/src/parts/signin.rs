//! Sign-in mail where the person is looking (mail/signin.rs finds it). One fresh sign-in is a
//! strip over the list, on every tab, with its one action; several are a strip that counts them
//! and names the newest, while each one's row shows its own action on the tab that holds it.
//! The keys reach them anywhere outside the composer: ⇧⌘C copies the newest code, ⇧⌘O opens the
//! newest link, and ⌘K lists every one. Used, put away or past its time, it goes.
//!
//! Set like the list it sits in: the rows' inset and text column, the app's raised fill and
//! edge, one primary button; no glyphs.

use inbox_api::Summary;
use inbox_core::Hotkey;
use inbox_core::signin as words;
use rune::{El, TextStyle, Tx, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::app::App;
use crate::host::Host;
use crate::mail::signin::{Found, Kind, SignIn, when_words};
use crate::mail::smart::Act;
use crate::mail::{Event, Mail};
use crate::theme::{self, frame as f, ty, weight};

/// A code in a line of UI type: figures of one width, a little apart.
const CODE: TextStyle = TextStyle::new(13.5, 640.0).lh(19.0).features("'tnum' 1").tracking(0.3);
/// A code in a row's meta type.
const CODE_ROW: TextStyle = TextStyle::new(13.0, 640.0).lh(17.0).features("'tnum' 1").tracking(0.3);

/// A key chord as the menu shows it: "⇧⌘C".
fn caps(h: &Hotkey) -> String {
    crate::keys::keycaps(h).join(if crate::keys::mac() { "" } else { " " })
}

/// A code spoken one character at a time: "7 0 5 2 1 8".
fn spoken(code: &str) -> String {
    code.chars().filter(|c| *c != '-').map(String::from).collect::<Vec<_>>().join(" ")
}

/// What the sign-in is called on one line: "Sign in to Harbor", "Kestrel Bank".
fn title(s: &SignIn) -> String {
    match s.kind {
        Kind::Link => format!("Sign in to {}", s.service),
        _ => s.service.clone(),
    }
}

/// Its quiet line: "harbor.example · expires in 14 min", "Device code · expires in 8 min".
fn detail(mail: &Mail, f: &Found) -> String {
    detail_parts(mail, f).join(" · ")
}

/// The quiet line's parts, for the eye (joined by dots) and the ear (by commas).
fn detail_parts(mail: &Mail, f: &Found) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    match f.sign.kind {
        Kind::Device => parts.push("Device code".to_owned()),
        Kind::Link => parts.extend(f.sign.link.as_deref().and_then(words::host).map(str::to_owned)),
        Kind::Code => {}
    }
    parts.push(when_words(&f.sign, f.date_ms, mail.clock().now_ms));
    parts
}

/// What it's called to a screen reader: "Kestrel Bank, sign-in code 7 0 5 2 1 8, expires in 6
/// min".
pub fn spoken_label(mail: &Mail, f: &Found) -> String {
    let what = match (&f.sign.code, f.sign.kind) {
        (Some(c), Kind::Device) => format!("device code {}", spoken(c)),
        (Some(c), _) => format!("sign-in code {}", spoken(c)),
        (None, _) => "sign-in link".to_owned(),
    };
    format!("{}, {what}, {}", title(&f.sign), detail_parts(mail, f).join(", "))
}

/// What a sign-in link's button may say: "Open email" while the engine hasn't read the link from
/// the message's body, then "Open link" once it has (a page later; on launch, the first frame
/// after the strip drew).
const OPEN_WORDS: [&str; 2] = ["Open link", "Open email"];

/// A button's words in the room of the widest it may say (`room`), so it keeps one width as they
/// change: the strip's words beside it never move (polish gate `layout_shift` rest: "Open email"
/// became "Open link" on frame 1 and the strip laid out again). The words that show fill the room,
/// centred in it; the others are there only for their width.
fn words_in(words: &str, room: &[&str], ink: rune::Color) -> El {
    let shown = text(words.to_owned()).font(ty::UI_MEDIUM).color(ink).a11y_hidden();
    if room.is_empty() {
        return shown;
    }
    let sizes = room.iter().filter(|w| **w != words).map(|w| text((*w).to_owned()).font(ty::UI_MEDIUM).opacity(0.0).grid_cell(0).a11y_hidden());
    row().equal_columns(1).a11y_hidden().children(sizes).child(shown.w_full().align(rune::Align::Center).grid_cell(0))
}

/// A flat button: filled with the primary ink, or edged; its key after its word. `say` is its
/// words and the room they keep (`words_in`).
fn button<S: Host>(k: &Kit, key: &str, say: (&str, &[&str]), spoken: String, keys: Option<&Hotkey>, primary: bool, event: Event) -> El {
    let i = theme::ink(k.dark);
    let (ink, hint) = if primary { (i.on_primary, k.alpha(i.on_primary, 0.72)) } else { (i.text, i.faint) };
    // It shows its words, and its keys where there's room: the tooltip has the keys only where
    // they don't show (Split view's column).
    let help = match keys {
        Some(h) if f::split() && !f::touch() => crate::parts::tooltip::keys(crate::keys::keycaps(h)),
        _ => String::new(),
    };
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .label(spoken)
        .help(help)
        .h(28.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(theme::depth::inner(theme::craft::KEY, 2.0))
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(words_in(say.0, say.1, ink));
    // Keys (theme::craft): the newest sign-in's own action the solid one.
    b = theme::craft::press(if primary { theme::craft::primary(b, k.dark) } else { theme::craft::key(b, k.dark) });
    // (Split view's column has room for the words alone.)
    if let Some(h) = keys.filter(|_| !f::touch() && !f::split()) {
        b = b.child(text(caps(h)).font(ty::META).color(hint).a11y_hidden());
    }
    k.interactive(b.on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx)))
}

fn copy_event(f: &Found) -> Option<Event> {
    f.sign.code.clone().map(|c| Event::Glance(Act::CopyCode(f.key.clone(), c)))
}

fn open_event(f: &Found) -> Event {
    Event::Glance(Act::SignIn(f.key.clone(), f.sign.link.clone()))
}

/// The newest sign-in's actions: Copy code, Open link (or its email, where the engine found no
/// link), a device code's page. The first carries the key that reaches it from anywhere: the
/// newest is the newest code and the newest link both.
fn actions<S: Host>(k: &Kit, f: &Found) -> Vec<El> {
    let who = &f.sign.service;
    let mut out = Vec::new();
    if let Some(ev) = copy_event(f) {
        out.push(button::<S>(k, "signin-copy", ("Copy code", &[]), format!("Copy {who}'s code"), Some(&crate::mail::commands::SIGNIN_COPY[0]), true, ev));
    }
    match (f.sign.kind, &f.sign.link) {
        (Kind::Link, Some(_)) => out.push(button::<S>(k, "signin-open", (OPEN_WORDS[0], &OPEN_WORDS), format!("Open {who}'s sign-in link in the browser"), Some(&crate::mail::commands::SIGNIN_OPEN[0]), true, open_event(f))),
        (Kind::Link, None) => out.push(button::<S>(k, "signin-open", (OPEN_WORDS[1], &OPEN_WORDS), format!("Open {who}'s sign-in email"), Some(&crate::mail::commands::SIGNIN_OPEN[0]), true, open_event(f))),
        (Kind::Device, Some(_)) => out.push(button::<S>(k, "signin-page", ("Open page", &[]), format!("Open {who}'s device page in the browser"), None, false, open_event(f))),
        _ => {}
    }
    out
}

/// Over the list, on every tab: the newest fresh sign-in with its action, and how many there are
/// when there's more than one. Not while searching or browsing files. It stays while picking:
/// the picks' bar is the dock's, at the window's foot, and the strip going would move the list
/// under the rows being picked (52 pt, polish gate `layout_shift` select).
pub fn strip(s: &App, k: &Kit) -> Option<El> {
    let mail = &s.mail;
    if mail.finder().is_some() || mail.browse_place().is_some() {
        return None;
    }
    let all = mail.signins();
    let f = all.first()?;
    let i = theme::ink(k.dark);
    let many = all.len() > 1;
    let mut line = row()
        .key("signin-strip-line")
        .w_full()
        .min_h(44.0)
        .py(8.0)
        .pl(f::text_x() - f::inset())
        .pr(8.0)
        .gap(10.0)
        .center_y()
        // One quiet row at the tray's top: a tone of the tray's own ink with the rows' corners
        // (concentric with the tray's), no edge and no light of its own. A second edged card
        // 6 pt inside the tray's corner made two hairlines turn through it a hair apart, and the
        // corner read as pinched.
        .radius(theme::depth::row())
        .fill(i.tray);
    if many {
        line = line.child(
            row()
                .key("signin-count")
                .gap(6.0)
                .center_y()
                .a11y_hidden()
                .child(text(format!("{} sign-ins", all.len())).font(weight(ty::UI, 620.0)).color(i.text))
                // (Not in Split view's column: the newest's own name has what room there is.)
                .children((!f::split()).then(|| text("· newest:").font(ty::UI).color(i.muted))),
        );
    }
    line = line.child(text(title(&f.sign)).key("signin-title").font(weight(ty::UI, if many { 540.0 } else { 620.0 })).color(i.text).truncate().shrink().min_w(0.0).a11y_hidden());
    if let Some(code) = &f.sign.code {
        line = line.child(text(words::shown(code)).key("signin-code").font(CODE).color(i.text).a11y_hidden());
    }
    // (Split view's column keeps the name and its action; where it's from and how long it lasts
    // are in its row.)
    line = line.child(if f::split() { rune::el().key("signin-detail").grow(1.0).min_w(0.0).a11y_hidden() } else { text(detail(mail, f)).key("signin-detail").font(ty::UI).color(i.muted).truncate().grow(1.0).shrink().min_w(0.0).a11y_hidden() });
    line = line.children(actions::<App>(k, f));
    let keys: Vec<inbox_api::Key> = all.iter().map(|f| f.key.clone()).collect();
    let (put_away, label) = if many {
        ("Put these sign-ins away".to_owned(), format!("{} sign-ins. Newest: {}", all.len(), spoken_label(mail, f)))
    } else {
        ("Put this sign-in away".to_owned(), format!("Sign-in: {}", spoken_label(mail, f)))
    };
    line = line.child(close(k, put_away, keys));
    // Inset from the tray's top as from its sides, so its corners turn about the tray's own
    // (it stood flush against the tray's top edge, a row's inset in from its sides only). The
    // list's own air over its first row follows it.
    Some(row().key("signin-strip").role("region").label(label).w_full().px(f::inset()).pt(f::inset()).child(line).transition(rune::Transition::none()))
}

/// Puts the strip's sign-ins away: their mail stays where it is.
fn close(k: &Kit, label: String, keys: Vec<inbox_api::Key>) -> El {
    let i = theme::ink(k.dark);
    let ev = Event::Glance(Act::PutAway(keys));
    k.interactive(
        row()
            .key("signin-close")
            .role("button")
            .label(label)
            .help(crate::parts::tooltip::unless_touch("Put away".to_owned()))
            .size(28.0, 28.0)
            .center()
            .radius(7.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(&glyphs::CLOSE, 12.0).color(i.faint).group_color(i.muted).a11y_hidden())
            .on_press_tx(move |s: &mut App, tx: &mut Tx| s.send(ev.clone(), tx)),
    )
}

/// A row's own action while two or more sign-ins are fresh: "705 218 Copy", "Open link".
pub fn row_action<S: Host>(k: &Kit, mail: &Mail, t: &Summary) -> Option<El> {
    let f = mail.signin_of_row(&t.key)?;
    let i = theme::ink(k.dark);
    let (parts, ev, label): (Vec<El>, Event, String) = match &f.sign.code {
        Some(code) => (vec![text(words::shown(code)).font(CODE_ROW).color(i.text), text("Copy").font(weight(ty::META, 520.0)).color(i.muted)], copy_event(&f)?, format!("Copy {}'s code", f.sign.service)),
        None => {
            let words = if f.sign.link.is_some() { "Open link" } else { "Open email" };
            (vec![text(words).font(weight(ty::META, 560.0)).color(i.text)], open_event(&f), format!("{words}: {}", title(&f.sign)))
        }
    };
    Some(k.interactive(
        row()
            .key("signin-row")
            .role("button")
            .label(label)
            .h(24.0)
            .px(8.0)
            .gap(7.0)
            .center_y()
            .radius(6.0)
            .fill(i.raised)
            .border(1.0, i.edge)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .children(parts)
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(ev.clone(), tx)),
    ))
}

