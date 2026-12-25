//! Smart cards in the reader and the list (`mail::glance` reads them, `mail::smart` keeps them):
//! one quiet block over a message saying the fact that matters (a sign-in code, a package, a
//! flight, a booking, what a receipt or an invoice comes to), set like the invitation's block:
//! a glyph at the body's first line, the fact in the body's type at 600, a line or two of
//! detail, and at most two quiet buttons. On the list, a row with a fresh sign-in code shows
//! the code among its marks and offers Copy code under the pointer; a row with another card
//! shows its glyph, its fact under the pointer.

use inbox_api::{Key, ReaderMessage, Summary};
use inbox_core::time::LocalClock;
use rune::{El, Icon, Tx, icon, row, text};
use rune_kit::Kit;

use crate::host::Host;
use crate::layout::ReaderLook;
use crate::mail::glance::{BookingKind, Glance, Stage, TotalKind, Wall};
use crate::mail::smart::{self, Act};
use crate::mail::{Event, Mail};
use crate::theme::{self, ty, weight};

macro_rules! glyph {
    ($name:ident, $id:literal, $body:literal) => {
        pub static $name: Icon = Icon { name: $id, view: 16.0, body: $body };
    };
}
glyph!(PACKAGE, "inbox-package", r#"<path d="M2.5 5L8 2.5L13.5 5V11L8 13.5L2.5 11Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M2.5 5L8 7.5L13.5 5M8 7.5V13.5M5.25 3.75L10.75 6.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
glyph!(PLANE, "inbox-plane", r#"<path d="M8 1.75C8.55 1.75 9 2.3 9 3V6.25L14 9.25V10.75L9 9.25V12L10.5 13.25V14.25L8 13.5L5.5 14.25V13.25L7 12V9.25L2 10.75V9.25L7 6.25V3C7 2.3 7.45 1.75 8 1.75Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/>"#);
glyph!(RECEIPT, "inbox-receipt", r#"<path d="M3.5 2H12.5V14L11 13L9.5 14L8 13L6.5 14L5 13L3.5 14Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M6 5.5H10M6 8.25H10" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#);
glyph!(TICKET, "inbox-ticket", r#"<path d="M2 4.5H14V6.5C13.2 6.5 12.5 7.2 12.5 8C12.5 8.8 13.2 9.5 14 9.5V11.5H2V9.5C2.8 9.5 3.5 8.8 3.5 8C3.5 7.2 2.8 6.5 2 6.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M10 6V6.5M10 7.75V8.25M10 9.5V10" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#);
glyph!(KEY, "inbox-key", r#"<circle cx="5.25" cy="10.75" r="2.75" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M7.25 8.75L13.25 2.75M11 5L12.75 6.75M9.25 6.75L10.75 8.25" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
glyph!(COPY, "inbox-copy", r#"<path d="M5.5 5.5H13.5V13.5H5.5Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M10.5 5.5V2.5H2.5V10.5H5.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);

/// Settings › Inbox: the choice's name, and its two answers.
pub const DONE_AFTER_COPY: &str = "Sign-in codes";
pub fn done_after_copy_word(on: bool) -> &'static str {
    if on { "Done once copied" } else { "Keep" }
}
/// The command menu's and the hover action's word.
pub const COPY_CODE: &str = "Copy code";

fn glyph_of(g: &Glance) -> &'static Icon {
    match g {
        Glance::Code(_) => &KEY,
        Glance::Package(_) => &PACKAGE,
        Glance::Flight(_) => &PLANE,
        Glance::Booking(_) => &TICKET,
        Glance::Total(_) => &RECEIPT,
    }
}

/// A clock that reads a `Wall` as written: the wall clock at the place, never moved into the
/// person's zone (a flight leaves at 9:30 at its airport).
fn wall_clock(clock: &LocalClock) -> LocalClock {
    let mut c = LocalClock::new(clock.now_ms + i64::from(clock.offset_s) * 1000, 0);
    c.hour12 = inbox_core::time::hour12();
    c
}

fn when(clock: &LocalClock, w: Wall) -> String {
    let c = wall_clock(clock);
    if w.date_only { c.long_date(w.ms) } else { c.full_date(w.ms) }
}

/// "9:30 AM" for a second time on the first's day, else its date and time.
fn then(clock: &LocalClock, first: Option<Wall>, w: Wall) -> String {
    let c = wall_clock(clock);
    let same_day = first.is_some_and(|f| f.ms.div_euclid(86_400_000) == w.ms.div_euclid(86_400_000));
    if w.date_only {
        c.long_date(w.ms)
    } else if same_day {
        c.time(w.ms)
    } else {
        c.full_date(w.ms)
    }
}

fn stage_words(s: Option<Stage>) -> &'static str {
    match s {
        Some(Stage::Preparing) => "Preparing to ship",
        Some(Stage::Shipped) => "On its way",
        Some(Stage::OutForDelivery) => "Out for delivery",
        Some(Stage::Delivered) => "Delivered",
        Some(Stage::Problem) => "Delivery problem",
        None => "Package",
    }
}

/// A code that has surely stopped working says so.
fn code_words(gone: bool) -> &'static str {
    if gone { "Sign-in code · expired" } else { "Sign-in code" }
}

/// Whether the code message `m` brought has surely stopped working: by the time its mail gives it, in
/// its text or its design (the row's), else an hour, and never while not all of it is here. The
/// summary's own rule, so both cards say the same. It's grey then, and there is nothing to copy.
pub(crate) fn code_over(mail: &Mail, key: &Key, m: &ReaderMessage) -> bool {
    use crate::parts::thread::summary::{code_life, code_status};
    let h = &m.header;
    // The row speaks for the newest mail alone.
    let newest = mail.reader().page.as_ref().and_then(|p| p.messages.last()).is_none_or(|n| n.header.id == h.id);
    let row = mail.summary(key).filter(|_| newest).and_then(|s| s.signin.as_ref()?.expires).map(|at| at - h.date);
    let life = code_life(h.text.as_deref().filter(|_| !h.clipped), &h.preview, row);
    let now = mail.clock().now_ms;
    now >= h.date && !code_status(now, h.date, life).fresh
}

/// What the card says: its fact, what's spoken for it, and its lines of detail.
struct Said {
    title: String,
    label: String,
    lines: Vec<String>,
    quiet: Vec<String>,
    /// Up to two buttons: (key, word, spoken, act).
    buttons: Vec<(&'static str, String, String, Act)>,
}

/// `gone`: its code has stopped working (`code_over`).
fn said(mail: &Mail, key: &Key, sender: &str, g: &Glance, gone: bool) -> Said {
    let clock = mail.clock();
    match g {
        Glance::Code(c) => Said {
            title: c.code.clone(),
            label: format!("{} {}", code_words(gone), spaced(&c.code)),
            lines: vec![],
            quiet: vec![code_words(gone).to_owned()],
            buttons: if gone { vec![] } else { vec![("glance-copy", COPY_CODE.to_owned(), format!("Copy the code {}", spaced(&c.code)), Act::CopyCode(key.clone(), c.code.clone()))] },
        },
        Glance::Package(p) => {
            let stage = stage_words(p.stage);
            let title = match (p.stage, p.arrives) {
                (Some(Stage::Delivered), _) | (_, None) => stage.to_owned(),
                (_, Some(a)) => format!("{stage} · arrives by {}", when(clock, a)),
            };
            let carrier = p.carrier.clone().unwrap_or_else(|| sender.to_owned());
            let quiet = match &p.number {
                Some(n) => format!("{carrier} · {n}"),
                None => carrier,
            };
            let mut buttons = vec![];
            if let Some(link) = &p.link {
                buttons.push(("glance-open", "Track package".to_owned(), "Track package (opens in the browser)".to_owned(), Act::Open(link.clone())));
            }
            if let Some(n) = &p.number {
                buttons.push(("glance-copy", "Copy number".to_owned(), "Copy the tracking number".to_owned(), Act::Copy(n.clone(), "Tracking number")));
            }
            Said { label: format!("Package: {title}"), title, lines: vec![], quiet: vec![quiet], buttons }
        }
        Glance::Flight(f) => {
            let title = match (&f.from, &f.to) {
                (Some(a), Some(b)) => format!("{} · {a} to {b}", f.number),
                _ => format!("Flight {}", f.number),
            };
            let mut lines = vec![];
            match (f.departs, f.arrives) {
                (Some(d), Some(a)) => lines.push(format!("Leaves {} · arrives {}", when(clock, d), then(clock, Some(d), a))),
                (Some(d), None) => lines.push(format!("Leaves {}", when(clock, d))),
                (None, Some(a)) => lines.push(format!("Arrives {}", when(clock, a))),
                (None, None) => {}
            }
            let quiet = match (&f.airline, &f.confirmation) {
                (Some(a), Some(c)) => format!("{a} · confirmation {c}"),
                (None, Some(c)) => format!("Confirmation {c}"),
                (Some(a), None) => a.clone(),
                (None, None) => String::new(),
            };
            let buttons = f.confirmation.iter().map(|c| ("glance-copy", "Copy confirmation".to_owned(), "Copy the confirmation".to_owned(), Act::Copy(c.clone(), "Confirmation"))).collect();
            Said { label: format!("Flight: {title}"), title, lines, quiet: (!quiet.is_empty()).then_some(quiet).into_iter().collect(), buttons }
        }
        Glance::Booking(b) => {
            let kind = match b.kind {
                BookingKind::Event => "Event booking",
                BookingKind::Restaurant => "Table booking",
                BookingKind::Hotel => "Hotel booking",
            };
            let title = b.name.clone().unwrap_or_else(|| kind.to_owned());
            let mut lines = vec![];
            match (b.starts, b.ends) {
                (Some(s), Some(e)) if b.kind == BookingKind::Hotel => lines.push(format!("{} to {}", when(clock, s), then(clock, Some(s), e))),
                (Some(s), Some(e)) => lines.push(format!("{} to {}", when(clock, s), then(clock, Some(s), e))),
                (Some(s), None) => lines.push(when(clock, s)),
                _ => {}
            }
            lines.extend(b.place.clone());
            let quiet = match (&b.name, &b.confirmation) {
                (Some(_), Some(c)) => format!("{kind} · confirmation {c}"),
                (None, Some(c)) => format!("Confirmation {c}"),
                (Some(_), None) => kind.to_owned(),
                (None, None) => String::new(),
            };
            let buttons = b.confirmation.iter().map(|c| ("glance-copy", "Copy confirmation".to_owned(), "Copy the confirmation".to_owned(), Act::Copy(c.clone(), "Confirmation"))).collect();
            Said { label: format!("{kind}: {title}"), title, lines, quiet: (!quiet.is_empty()).then_some(quiet).into_iter().collect(), buttons }
        }
        Glance::Total(t) => {
            let kind = match t.kind {
                TotalKind::Receipt => "Receipt",
                TotalKind::Invoice => "Invoice",
                TotalKind::Refund => "Refund",
            };
            let mut quiet = vec![match (&t.reference, t.kind) {
                (Some(r), TotalKind::Invoice) => format!("Invoice {r}"),
                (Some(r), _) => format!("{kind} · order {r}"),
                (None, _) => kind.to_owned(),
            }];
            if t.kind == TotalKind::Invoice && let Some(d) = t.due {
                quiet[0] = format!("{} · due {}", quiet[0], when(clock, Wall { date_only: true, ..d }));
            }
            Said { label: format!("{kind}: {}", t.amount), title: t.amount.clone(), lines: vec![], quiet, buttons: vec![] }
        }
    }
}

/// "4 8 2 9 1 3": a code spoken one character at a time.
fn spaced(code: &str) -> String {
    code.chars().map(String::from).collect::<Vec<_>>().join(" ")
}

fn button<S: Host>(k: &Kit, key: &str, words: String, label: String, act: Act) -> El {
    let i = theme::ink(k.dark);
    let event = Event::Glance(act);
    k.interactive(
        row()
            .key(key.to_owned())
            .role("button")
            // Its words say what it does: no tooltip.
            .label(label)
            .h(28.0)
            .px(8.0)
            .center_y()
            .radius(7.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(words).font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx)),
    )
}

/// The card over message `m`, above its text, where it has one and no invitation is shown
/// (the invitation's own block says it all then).
pub fn card<S: Host>(k: &Kit, mail: &Mail, key: &Key, m: &ReaderMessage, sender: &str, look: ReaderLook) -> Option<El> {
    // Mail that looks like someone it isn't gets no card: a card would lend it the app's voice.
    if mail.invitation(m).is_some() || m.impostor.is_some() {
        return None;
    }
    let g = smart::of_message(mail, m)?;
    let i = theme::ink(k.dark);
    let s = said(mail, key, sender, &g, matches!(g, Glance::Code(_)) && code_over(mail, key, m));
    let code = matches!(g, Glance::Code(_));
    let gone = code && s.buttons.is_empty();
    let title_font = weight(look.body, 600.0);
    let title_font = if code { title_font.features("'tnum' 1") } else { title_font };
    let buttons = (!s.buttons.is_empty()).then(|| row().key("glance-buttons").gap(4.0).ml(-8.0).pt(4.0).center_y().children(s.buttons.into_iter().map(|(bk, words, label, act)| button::<S>(k, bk, words, label, act))));
    Some(
        row()
            .key("glance")
            .role("group")
            .label(s.label)
            .w_full()
            .gap(12.0)
            .items_start()
            .pt(2.0)
            .child(row().h(look.body.line_height).center_y().child(icon(glyph_of(&g), 15.0).color(i.muted).a11y_hidden()))
            .child(
                rune::col()
                    .gap(3.0)
                    .grow(1.0)
                    .shrink()
                    .child(text(s.title).key("glance-title").font(title_font).color(if gone { i.faint } else { i.text }).wrap().w_full().selectable(true).selection_color(k.selection()))
                    .children(s.lines.into_iter().enumerate().map(|(n, l)| text(l).key(format!("glance-line-{n}")).font(look.body).color(i.body).wrap().w_full()))
                    .children(s.quiet.into_iter().enumerate().map(|(n, l)| text(l).key(format!("glance-quiet-{n}")).font(ty::UI).color(i.muted).wrap().w_full()))
                    .children(buttons),
            ),
    )
}

/// A row's mark: its card's glyph with the fact under the pointer (not a code card's); nothing for
/// a row without one.
pub fn row_mark(k: &Kit, mail: &Mail, t: &Summary) -> Option<El> {
    let i = theme::ink(k.dark);
    // No code on its own in a row: the sign-in strip over the list, on every tab, shows the
    // newest with its key, spaced ("482 916"); with several, each row has its own Copy
    // (signin::row_action), spaced the same. A bare "482916" here said it again, unspaced,
    // beside the preview that already holds it (fresh-install recording, 2026-12-02).
    let g = smart::of_row(t)?;
    if matches!(g, Glance::Code(_)) {
        return None;
    }
    // Nor the receipt's glyph where every row is one: Receipts & Records.
    if matches!(g, Glance::Total(_)) && crate::mail::receipts_view::is_records_scope(mail.band_scope()) {
        return None;
    }
    let s = said(mail, &t.key, &t.facts.sender, &g, false);
    Some(icon(glyph_of(&g), 14.0).key("glance-mark").color(i.faint).help(s.label))
}

/// Copy code, in the time's place under the pointer, on a row with a fresh code: the code and
/// Done are what such mail needs, so it takes Remind me's place.
pub fn copy_quick<S: Host>(k: &Kit, mail: &Mail, t: &Summary) -> Option<El> {
    let code = smart::fresh_code(mail, t)?;
    let i = theme::ink(k.dark);
    let event = Event::Glance(Act::CopyCode(t.key.clone(), code));
    Some(k.interactive(
        row()
            .key("quick-copy")
            .role("button")
            .label(COPY_CODE)
            .help(COPY_CODE)
            .size(28.0, 28.0)
            .center()
            .radius(7.0)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(&COPY, 15.0).color(i.muted).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx)),
    ))
}

/// A message's tracker services: those that serve the pictures the pass named, and those of
/// the links the app opens at their destination, each once.
#[derive(Default)]
struct Found {
    pictures: Vec<String>,
    links: Vec<String>,
}

/// A message's tracker services, read once and shared.
type Trackers = std::rc::Rc<Found>;

thread_local! {
    /// Each message's tracker services, by message, with the HTML they were read from (its
    /// address and length: a message's body is shared, never changed in place).
    static TRACKERS: std::cell::RefCell<std::collections::HashMap<String, (usize, usize, Trackers)>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// The tracker services in message `id`'s HTML, read once from its first mebibyte (`FIRST_MIB`),
/// by the same pass that builds Show's list; its links by the rule it has always counted them
/// with.
fn trackers_of(id: &str, body: &crate::mail::Body) -> Trackers {
    let html = body.whole();
    let at = (html.as_ptr() as usize, html.len());
    TRACKERS.with(|map| {
        if let Some((p, n, found)) = map.borrow().get(id)
            && (*p, *n) == at
        {
            return found.clone();
        }
        let found = crate::mail::shield::quietly("trackers", || inbox_html::trackers(crate::mail::trackers::first_mib(&String::from_utf8_lossy(html)), &crate::mail::trackers::verdict)).unwrap_or_default();
        let found = Found { pictures: found.services, links: crate::mail::trackers::link_services(&found.links) };
        let found = std::rc::Rc::new(found);
        let mut m = map.borrow_mut();
        if m.len() > 512 {
            m.clear();
        }
        m.insert(id.to_owned(), (at.0, at.1, found.clone()));
        found
    })
}

/// "1 tracker blocked" in a message's header, where its HTML carries any. The count reads at most
/// the first mebibyte of its whole HTML (`FIRST_MIB`), by the same pass; `prepared` is the
/// document's picture services, used only where it laid out the whole, unfolded message within
/// that mebibyte. Above it the count is the first mebibyte's at the first frame and at rest, so it
/// can be lower than what is blocked: nothing but the count reads this.
pub fn trackers_mark(k: &Kit, mail: &Mail, id: &str, prepared: Option<Vec<String>>) -> Option<El> {
    let body = mail.html_body(id)?;
    let found = trackers_of(id, body);
    let html = body.whole();
    let whole = !body.trimmed() && body.folded_href().is_none() && html.len() <= crate::mail::trackers::FIRST_MIB;
    let pictures = prepared.filter(|_| whole).unwrap_or_else(|| found.pictures.clone());
    let n = pictures.iter().chain(found.links.iter()).collect::<std::collections::HashSet<_>>().len();
    if n == 0 {
        return None;
    }
    let i = theme::ink(k.dark);
    let said = if n == 1 { "1 tracker blocked".to_owned() } else { format!("{n} trackers blocked") };
    Some(text(said.clone()).key("trackers").font(ty::META).color(i.faint).label(said).help("What tells a sender you opened their mail isn't loaded."))
}

#[cfg(test)]
mod code_tests {
    /// (When it is: `chips::tests::a_code_isnt_over_while_what_its_mail_says_isnt_read`.)
    #[test]
    fn a_code_past_its_time_says_it_expired() {
        assert_eq!((super::code_words(false), super::code_words(true)), ("Sign-in code", "Sign-in code · expired"));
    }
}
