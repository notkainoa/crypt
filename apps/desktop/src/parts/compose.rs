//! The composer's view: one writing area for a reply, reply all, forward or new message. At the
//! foot of a conversation the reply box grows into it; a new message gets a page of its own
//! where the layout shows a conversation. Recipients are quiet tokens (an incomplete address in
//! the danger red), completed from people seen in conversations; Cc and Bcc wait until asked
//! for; the subject is a field for new messages and forwards and a quiet line for replies; the
//! quoted original folds behind one control. Messages on their way show at the conversation's
//! end as the person's own: held, sent, or not sure, with what to do.

use rune::{El, Key as RKey, KeyEvent, LiveRegion, Tx, col, el, icon, row, text};
use rune_kit::Kit;

use crate::to_choice::{Choice, People};
use crate::compose::{Composer, Field, Mode, Outgoing, SendState, address_of, valid};

use crate::host::Host;
use crate::layout::ReaderLook;
use crate::mail::{Event, Mail};
use crate::icons;
use crate::parts::{keycap, tooltip};
use crate::theme::{self, measured, ty, weight};
use crate::theme::Craft as _;

/// The body's field key, which takes focus when the composer opens.
pub const BODY_KEY: &str = "compose-body";
/// The writing area with its buttons, scrolled into sight as it opens.
pub const AREA_KEY: &str = "composer";
/// The new message's page scroll.
pub const SCROLL_KEY: &str = "compose-scroll";
/// An empty mark at the composer's very end (under Send).
pub const END_KEY: &str = "compose-end";
/// The caret's place (`theme::frame::caret`).
pub const CARET_KEY: &str = "compose-caret";
/// The fields' labels' column, and a field row's height.
const LABEL_W: f32 = 48.0;
const ROW: f32 = 36.0;
/// A header row's height in a short window.
const ROW_SHORT: f32 = 34.0;
/// Below this height (the pane's, in the view's points, so a larger text size counts) the
/// composer is short (73): its header rows are tighter, From sits on To's line, its files
/// are one line beside Send, so at least four lines of the message show above the foot.
const SHORT_H: f32 = 500.0;

/// Whether the window is too short for the composer's full header (73), as last laid out. The
/// view reads the layout; key handlers (outside the view) read what the view last saw.
pub fn short() -> bool {
    use std::sync::atomic::Ordering;
    match rune::memo::layout_size("reader-pane") {
        Some([_, h]) if h > 0.0 => {
            let short = h < SHORT_H;
            SHORT_SEEN.store(short, Ordering::Relaxed);
            short
        }
        _ => SHORT_SEEN.load(Ordering::Relaxed),
    }
}

static SHORT_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn row_h() -> f32 {
    if short() { ROW_SHORT } else { ROW }
}

/// Under a full page's Send.
const FOOT: f32 = 12.0;
/// [`FOOT`], clear of a phone's home indicator.
fn foot() -> f32 {
    FOOT + theme::frame::safe()[2]
}

/// The height a full page's message has, from the band to the page's foot.
/// Transient notices float over the page without resizing the compose card or shifting Send.
fn page_room(_mail: &Mail) -> f32 {
    (theme::frame::body() - crate::layout::Layout::Column.reader().top - foot()).max(0.0)
}

/// The subject heads the message, as it heads the conversation once it's sent.
const SUBJECT: rune::TextStyle = rune::TextStyle::new(20.0, 600.0).lh(27.0);

/// Every field the composer has, for moving the keyboard among them.
const FIELDS: [Field; 6] = [Field::To, Field::Cc, Field::Bcc, Field::Subject, Field::Body, Field::Quote];

/// A recipient field's name, as its row and keys use it.
fn field_name(f: Field) -> &'static str {
    match f {
        Field::To => "To",
        Field::Cc => "Cc",
        Field::Bcc => "Bcc",
        Field::Subject => "subject",
        Field::Body | Field::Quote => "body",
    }
}

/// The key path that scrolls a field's row into sight.
pub fn field_key(f: Field) -> String {
    match f {
        Field::To | Field::Cc | Field::Bcc => {
            let name = field_name(f);
            format!("compose-fields/compose-{name}-slot/compose-{name}")
        }
        Field::Body | Field::Quote => AREA_KEY.to_owned(),
        f => format!("compose-fields/compose-{}", field_name(f)),
    }
}

/// The keyboard to `f` alone; a recipient field brings a reply's rows out of its summary.
fn focus_field<S: Host>(s: &mut S, f: Field) {
    for g in FIELDS {
        s.compose_edit(g).focused = g == f;
    }
    let is_fwd = s.composer().draft.as_ref().is_some_and(|d| d.mode == Mode::Forward);
    if (is_fwd && matches!(f, Field::Cc | Field::Bcc | Field::Subject)) || (!is_fwd && Field::RECIPIENTS.contains(&f)) {
        open_recipients(s);
    }
}

/// A reply's To, Cc and Bcc as their rows from now on, for this draft.
fn open_recipients<S: Host>(s: &mut S) {
    let c = s.compose_mut();
    if !c.recipients_open {
        c.recipients_open = true;
        c.revision += 1;
    }
}

/// For Forward: which optional header rows `(cc, bcc, subject)` are visible right now.
/// Clicking the down chevron opens Cc (if neither Cc nor Bcc has recipients) and Subject;
/// clicking the up chevron hides empty Cc/Bcc rows and any unedited Subject, while keeping
/// populated Cc/Bcc or an edited Subject visible.
fn forward_rows(c: &Composer, d: &crate::compose::Draft) -> (bool, bool, bool) {
    let has_cc = !d.fields.cc.is_empty()
        || !c.cc.text.trim().is_empty()
        || c.cc.focused
        || c.note.as_ref().is_some_and(|(f, _)| *f == Field::Cc);
    let has_bcc = !d.fields.bcc.is_empty()
        || !c.bcc.text.trim().is_empty()
        || c.bcc.focused
        || c.note.as_ref().is_some_and(|(f, _)| *f == Field::Bcc);
    let subj_edited = (!d.fields.given_subject.is_empty() && c.subject.text != d.fields.given_subject)
        || c.subject.focused
        || c.note.as_ref().is_some_and(|(f, _)| *f == Field::Subject);
    let show_cc = has_cc || (c.recipients_open && d.fields.show_cc);
    let show_bcc = has_bcc || (c.recipients_open && bcc_shown(d));
    let show_subject = c.recipients_open || subj_edited;
    (show_cc, show_bcc, show_subject)
}

/// Whether the recipients show as one line: a reply (or reply all) going to someone, nothing
/// typed or wrong in its fields, none of them with the keys, and not opened (a press, ⇧⌘O).
fn recipients_folded(c: &Composer) -> bool {
    let Some(d) = &c.draft else { return false };
    matches!(d.mode, Mode::Reply | Mode::ReplyAll)
        && d.thread.is_some()
        && !c.recipients_open
        && !d.fields.to.is_empty()
        && c.note.as_ref().is_none_or(|(f, _)| !Field::RECIPIENTS.contains(f))
        && Field::RECIPIENTS.iter().all(|f| {
            let e = c.edit_ref(*f);
            !e.focused && e.text.trim().is_empty() && c.incomplete(*f).is_empty()
        })
}

/// A reply's To as a choice: the people on the email it answers, its lines, and the one it's on. None
/// where To is the ordinary field: no reply, its email not on screen, or somebody in To who isn't on it.
struct ToLine {
    people: People,
    lines: Vec<Choice>,
    now: Option<Choice>,
}

fn to_line(mail: &Mail, c: &Composer) -> Option<ToLine> {
    let d = c.draft.as_ref()?;
    if !c.to.text.trim().is_empty() || !c.incomplete(Field::To).is_empty() || c.note.as_ref().is_some_and(|(f, _)| *f == Field::To) {
        return None;
    }
    let people = People::of(mail, d).filter(|p| p.holds(&d.fields))?;
    Some(ToLine { lines: people.choices(), now: people.now(&d.fields, &c.picked), people })
}

/// Whether Cc and Bcc have their rows under a reply's choice: asked for, or somebody in them that the
/// choice doesn't name.
fn copy_rows(c: &Composer, line: &ToLine) -> (bool, bool) {
    let Some(d) = &c.draft else { return (false, false) };
    let busy = |f: Field| {
        let e = c.edit_ref(f);
        e.focused || !e.text.trim().is_empty() || !c.incomplete(f).is_empty() || c.note.as_ref().is_some_and(|(at, _)| *at == f)
    };
    (c.recipients_open || !line.people.covers_cc(&d.fields, line.now.as_ref()) || busy(Field::Cc), !d.fields.bcc.is_empty() || c.recipients_open && d.fields.show_bcc || busy(Field::Bcc))
}

/// Opens or closes a reply's lines; open, the keys go to the one it's on.
fn toggle_to<S: Host>(s: &mut S, tx: &mut Tx) {
    let Some(line) = to_line(s.mail(), s.composer()) else { return };
    let c = s.compose_mut();
    c.to_open = !c.to_open;
    c.from_open = false;
    c.revision += 1;
    if c.to_open {
        let at = line.now.as_ref().and_then(|n| line.lines.iter().position(|c| c == n)).unwrap_or(0);
        for f in FIELDS {
            s.compose_edit(f).focused = false;
        }
        move_keys(s, tx, format!("compose-to-{at}"));
        tx.scroll_into_view(AREA_KEY);
    }
}

/// Where the round of Tab begins under a reply's choice: the choice, else Cc or Bcc where they show, else
/// the message.
fn first_stop(c: &Composer, line: &ToLine) -> (String, Option<Field>) {
    if line.lines.len() > 1 {
        (TO_PICK.to_owned(), None)
    } else if copy_rows(c, line).0 {
        ("compose-field-Cc".to_owned(), Some(Field::Cc))
    } else if copy_rows(c, line).1 {
        ("compose-field-Bcc".to_owned(), Some(Field::Bcc))
    } else {
        (BODY_KEY.to_owned(), Some(Field::Body))
    }
}

/// Superhuman's composer keys, where Crypt had none (Crypt's own stay: ⌥⌘C, ⌥⌘B, ⌥⌘F, ⌥⌘↩):
/// ⇧⌘O To, ⇧⌘F From, ⇧⌘L Send later, ⇧⌘M the message, ⇧⌘S the subject, ⇧⌘, Discard,
/// ⇧⌘I the introducer to Bcc, ⇧⌘H Remind me if no reply, ⌘; a snippet.
fn superhuman_keys<S: Host>(s: &mut S, k: &KeyEvent, tx: &mut Tx) -> bool {
    // Off a Mac, Ctrl is the command key and sets both.
    if s.composer().draft.is_none() || k.mods.alt || (cfg!(target_os = "macos") && k.mods.ctrl) || !k.mods.cmd {
        return false;
    }
    // ⌘J: AI "Write from notes" (expands rough shorthand/bullet notes in Reply & New Compose).
    if !k.mods.shift && k.is_command('j') {
        let tone = s.composer().ai_notes_tone;
        s.send(Event::ComposeFromNotes { tone }, tx);
        return true;
    }
    // ⌘;: the snippets, in the command menu (";" typed in the message calls one up inline).
    if !k.mods.shift && matches!(k.key, RKey::Command(';')) {
        s.send(Event::CommandsWith("Insert snippet".into()), tx);
        return true;
    }
    if !k.mods.shift {
        return false;
    }
    if k.is_command('i') {
        if s.compose_mut().move_to_bcc() {
            tx.announce("Moved to Bcc", LiveRegion::Polite);
        }
        return true;
    }
    if k.is_command('h') {
        // As the command menu offers it while writing: a Gmail account's reminder.
        if s.mail().directory().accounts.iter().any(|a| a.info.kind == "google") {
            s.send(Event::CommandsWith(crate::mail::commands::FOLLOW_VERB.into()), tx);
        }
        return true;
    }
    if k.is_command('o') {
        if s.composer().draft.as_ref().is_some_and(|d| d.mode == Mode::Forward) {
            open_forward_fields(s, tx);
            focus_field(s, Field::Cc);
        } else if let Some(line) = to_line(s.mail(), s.composer()) {
            // A choice of people opens; with nobody to choose between, more come in Cc.
            if line.lines.len() < 2 {
                show_cc(s, Field::Cc, tx);
            } else if !s.composer().to_open {
                toggle_to(s, tx);
            }
            return true;
        } else {
            focus_field(s, Field::To);
        }
        tx.scroll_into_view(AREA_KEY);
        return true;
    }
    if k.is_command('m') {
        focus_field(s, Field::Body);
        return true;
    }
    if k.is_command('s') {
        if s.composer().draft.as_ref().is_some_and(|d| matches!(d.mode, Mode::New | Mode::Forward)) {
            focus_field(s, Field::Subject);
        }
        return true;
    }
    if k.is_command('l') {
        open_later(s, tx);
        return true;
    }
    if k.is_command('f') {
        if s.composer().draft.as_ref().is_some_and(|d| crate::compose::senders(s.mail().directory(), d, None).len() > 1) && !s.composer().from_open {
            toggle_from(s, tx);
        }
        return true;
    }
    if matches!(k.key, RKey::Command(',') | RKey::Command('<')) {
        s.send(Event::DiscardDraft, tx);
        return true;
    }
    false
}

/// Cc and Bcc shown (as on their own when a reply has them), and the keyboard in one of them.
pub fn show_cc<S: Host>(s: &mut S, f: Field, tx: &mut Tx) {
    let is_fwd = s.composer().draft.as_ref().is_some_and(|d| d.mode == Mode::Forward);
    if (!is_fwd || f == Field::Cc) && !s.composer().draft.as_ref().is_some_and(|d| d.fields.show_cc) {
        s.compose_toggle(true);
    }
    // Under a reply's choice "Cc Bcc" opens both, whether Everyone brought a Cc or not.
    let both = f == Field::Bcc || to_line(s.mail(), s.composer()).is_some();
    if both && !s.composer().draft.as_ref().is_some_and(bcc_shown) {
        s.compose_show_bcc();
    }
    focus_field(s, f);
    tx.scroll_into_view(AREA_KEY);
}

fn keys<S: Host>(f: Field) -> impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static {
    move |s: &mut S, k: &KeyEvent, tx: &mut Tx| {
        // A composition open (Japanese, Chinese, Korean, a dead key): every key is the input
        // method's (Space converts, digits pick a candidate, arrows walk them). None commits a
        // token, takes a suggestion, sends, closes, moves on or types beside it; the input method's
        // own events change the composition.
        if s.compose_edit(f).is_composing() {
            return true;
        }
        // C, R, A or F held, or pressed twice, opened this: its letter doesn't land here. A held
        // ⌘↩ sends once and a held Escape closes once (4B2).
        if s.opener_blocks(k, tx) || (tx.key_repeat() && (k.key == RKey::Escape || (k.key == RKey::Enter && k.mods.cmd))) {
            return true;
        }
        // A key in To, Cc or Bcc keeps a reply's rows out of their one-line summary (a forward's
        // To stays visible without popping open Cc/Bcc/Subject until asked).
        let is_fwd = s.composer().draft.as_ref().is_some_and(|d| d.mode == Mode::Forward);
        if !is_fwd && Field::RECIPIENTS.contains(&f) && !s.composer().recipients_open {
            open_recipients(s);
        }
        if is_attach(k) {
            attach_dialog(s, tx);
            return true;
        }
        if superhuman_keys(s, k, tx) {
            return true;
        }
        // A snippet being called up (";" and its name): Tab, the arrows and Escape are its.
        if f == Field::Body && crate::parts::snippets::keys(s, k, tx) {
            return true;
        }
        // ⌥⌘F: From's list, the keys on the address it goes from (letters then find another).
        if k.is_command('f') && k.mods.alt && !k.mods.shift {
            if s.composer().draft.as_ref().is_some_and(|d| crate::compose::senders(s.mail().directory(), d, None).len() > 1) {
                if s.composer().from_open {
                    let at = s.composer().draft.as_ref().map(|d| d.fields.from.clone()).unwrap_or_default();
                    move_keys(s, tx, format!("compose-from-{at}"));
                } else {
                    toggle_from(s, tx);
                }
            }
            return true;
        }
        // ⌥⌘↩: Send later's choices, the keys in its time field.
        if k.key == RKey::Enter && k.mods.cmd && k.mods.alt {
            open_later(s, tx);
            return true;
        }
        if k.key == RKey::Enter && k.mods.cmd {
            let done = k.mods.shift && matches!(s.mail().reply(), crate::mail::Reply::Open { .. });
            s.send(if done { Event::SendAndDone } else { Event::SendMessage }, tx);
            return true;
        }
        // Shift-Tab from To, the first stop, goes round to the last (`cycle`).
        if f == Field::To && k.key == RKey::Tab && k.mods.shift && !k.mods.cmd && !k.mods.alt {
            s.compose_edit(Field::To).focused = false;
            move_keys(s, tx, LAST_STOP.to_owned());
            return true;
        }
        // Mail's keys for the copy fields: ⌥⌘C (or ⇧⌘C) for Cc, ⌥⌘B (or ⇧⌘B) for Bcc.
        if (k.mods.alt || k.mods.shift) && (k.is_command('c') || k.is_command('b')) {
            show_cc(s, if k.is_command('c') { Field::Cc } else { Field::Bcc }, tx);
            return true;
        }
        if Field::RECIPIENTS.contains(&f) {
            let edit = s.composer().edit_ref(f);
            let at_start = edit.anchor == 0 && edit.focus == 0;
            let n = s.composer().tokens(f).len();
            // Into the tokens: Left at the start, or Backspace with nothing typed, selects the
            // last one (a second Backspace removes it, as in Mail).
            if n > 0 && at_start && !k.mods.cmd && !k.mods.alt && !k.mods.shift && matches!(k.key, RKey::Left | RKey::Backspace) {
                s.compose_edit(f).focused = false;
                move_keys(s, tx, token_key(f, n - 1));
                return true;
            }
        }
        if Field::RECIPIENTS.contains(&f) {
            // Through the suggestions: up and down, Tab or Enter takes one, Escape puts them away.
            match k.key {
                RKey::Down | RKey::Up if s.compose_suggest(f, if k.key == RKey::Down { 1 } else { -1 }) => return true,
                RKey::Tab if !k.mods.shift && s.compose_accept(f) => return true,
                // Nothing suggested: what's typed becomes a token (red when it isn't an
                // address) as Tab moves on, rather than staying plain text until Send.
                RKey::Tab if !k.mods.shift => s.compose_enter(f),
                RKey::Escape if s.compose_suggest(f, 0) => {
                    s.compose_hide_people();
                    return true;
                }
                _ => {}
            }
            if k.key == RKey::Enter {
                s.compose_enter(f);
                return true;
            }
        }
        // Into the message from the header's last field in a short window (73, as in `cycle`).
        if k.key == RKey::Tab && !k.mods.shift && !k.mods.cmd && !k.mods.alt && short() && last_header_stop(s).is_some_and(|last| last == format!("compose-field-{}", field_name(f))) {
            into_message(s, tx);
            return true;
        }
        if k.key == RKey::Escape {
            // The innermost thing first: an open From list closes alone.
            if s.composer().from_open {
                s.compose_from_open();
                return true;
            }
            if std::mem::take(&mut s.compose_mut().to_open) {
                s.compose_mut().revision += 1;
                // Only its own lines take the key; To can have become an ordinary field meanwhile.
                if to_line(s.mail(), s.composer()).is_some_and(|l| l.lines.len() > 1) {
                    return true;
                }
            }
            s.send(Event::CloseReply, tx);
            return true;
        }
        false
    }
}

/// Tab and Shift-Tab go round the composer while it's open (To … Discard and round again), so
/// the keys never slip out of it unnoticed onto the list or the reader: they leave by Escape, a
/// click elsewhere, or a command that says so. On the composer's container, so it sees Tab
/// before focus navigation wherever the keys are inside it.
fn cycle<S: Host>(s: &mut S, k: &KeyEvent, tx: &mut Tx) -> bool {
    if is_attach(k) {
        attach_dialog(s, tx);
        return true;
    }
    if superhuman_keys(s, k, tx) {
        return true;
    }
    // Space or Return in the moment letters typed on a control are moving the keys to the
    // message (focus lands next frame): part of the typing, never a press of the button.
    let space = matches!(&k.key, RKey::Text(t) if t == " ");
    if (space || k.key == RKey::Enter) && !k.mods.cmd && !k.mods.ctrl && !k.mods.alt && s.composer().typed && s.composer().moving.is_some() {
        let end = s.composer().words_end();
        let e = s.compose_edit(Field::Body);
        e.focused = true;
        e.set_selection(end, end);
        e.insert(if k.key == RKey::Enter { "\n" } else { " " });
        s.compose_edited(Field::Body, tx);
        return true;
    }
    if k.key != RKey::Tab || k.mods.cmd || k.mods.ctrl || k.mods.alt {
        return false;
    }
    if let Some(line) = to_line(s.mail(), s.composer()) {
        let (first, field) = first_stop(s.composer(), &line);
        match (tx.focused(), k.mods.shift) {
            (Some(LAST_STOP), false) => {
                match field {
                    Some(f) => focus_field(s, f),
                    None => move_keys(s, tx, first),
                }
                tx.scroll_into_view(AREA_KEY);
                return true;
            }
            (Some(key), true) if key == first || field.is_some_and(|f| Field::RECIPIENTS.contains(&f) && key.starts_with(&format!("compose-{}-token-", field_name(f)))) => {
                if let Some(f) = field {
                    s.compose_edit(f).focused = false;
                }
                move_keys(s, tx, LAST_STOP.to_owned());
                return true;
            }
            _ => {}
        }
    }
    match (tx.focused(), k.mods.shift) {
        // Round to the first stop: a reply's one-line recipients, else To.
        (Some(LAST_STOP), false) if recipients_folded(s.composer()) => {
            move_keys(s, tx, RECIPIENTS_KEY.to_owned());
            tx.scroll_into_view(AREA_KEY);
            true
        }
        (Some(LAST_STOP), false) => {
            focus_field(s, Field::To);
            tx.scroll_into_view(AREA_KEY);
            true
        }
        // To, or one of its recipients (they come before it): the first stops.
        (Some(key), true) if key == "compose-field-To" || key.starts_with("compose-To-token-") || key == RECIPIENTS_KEY => {
            s.compose_edit(Field::To).focused = false;
            move_keys(s, tx, LAST_STOP.to_owned());
            true
        }
        // Into the message from the last header stop in a short window: the composer's end comes
        // into view, so the message shows its first lines above the foot, the header rows
        // scrolled above (73). Focus moves on as usual.
        (Some(key), false) if short() && last_header_stop(s).is_some_and(|last| key == last) => {
            into_message(s, tx);
            true
        }
        _ => false,
    }
}

/// The untouched signature at the message's end, in `tone`.
fn signature_tone(body: &str, signature: &str, tone: rune::Color) -> Vec<rune::Span> {
    if signature.trim().is_empty() || !body.ends_with(signature) {
        return Vec::new();
    }
    vec![rune::Span::new(body.len() - signature.len(), body.len()).color(tone)]
}

/// The keys into the message, its first lines in view above the foot (a handler's scroll only
/// counts when it takes the key, so Tab is taken here rather than left to focus navigation).
fn into_message<S: Host>(s: &mut S, tx: &mut Tx) {
    focus_field(s, Field::Body);
    tx.scroll_into_view(END_KEY);
}

/// Bcc has a row: asked for, or someone in it.
fn bcc_shown(d: &crate::compose::Draft) -> bool {
    d.fields.show_bcc || !d.fields.bcc.is_empty()
}

/// The header's last Tab stop, the one before the message: Subject, else the last address field
/// shown (From is out of the Tab order).
fn last_header_stop<S: Host>(s: &S) -> Option<&'static str> {
    let d = s.composer().draft.as_ref()?;
    if let Some(line) = to_line(s.mail(), s.composer()) {
        return match copy_rows(s.composer(), &line) {
            (_, true) => Some("compose-field-Bcc"),
            (true, false) => Some("compose-field-Cc"),
            _ => (line.lines.len() > 1).then_some(TO_PICK),
        };
    }
    Some(if d.mode == Mode::Forward {
        let (cc, bcc, subj) = forward_rows(s.composer(), d);
        if subj {
            "compose-field-subject"
        } else if bcc {
            "compose-field-Bcc"
        } else if cc {
            "compose-field-Cc"
        } else {
            "compose-field-To"
        }
    } else if d.mode == Mode::New {
        "compose-field-subject"
    } else if recipients_folded(s.composer()) {
        RECIPIENTS_KEY
    } else if d.fields.show_cc {
        if bcc_shown(d) { "compose-field-Bcc" } else { "compose-field-Cc" }
    } else {
        "compose-field-To"
    })
}

/// The composer's last Tab stop (Discard, at the foot's end): Tab there goes round to To.
const LAST_STOP: &str = "compose-discard";

/// Opens or closes the From list; open, the keys go to the chosen address in it.
fn toggle_from<S: Host>(s: &mut S, tx: &mut Tx) {
    s.compose_from_open();
    if s.composer().from_open {
        let at = s.composer().draft.as_ref().map(|d| d.fields.from.clone()).unwrap_or_default();
        move_keys(s, tx, format!("compose-from-{at}"));
    }
}

/// The button that says who a reply goes to.
pub const TO_PICK: &str = "compose-to-pick";

/// Moves the keys to a composer control, keeping them the composer's until focus lands there.
fn move_keys<S: Host>(s: &mut S, tx: &mut Tx, key: String) {
    s.compose_moving(tx.clock());
    tx.focus(key, true);
}

fn token_key(f: Field, n: usize) -> String {
    format!("compose-{}-token-{n}", field_name(f))
}

/// Whether the element keyed `key` is inside the composer: every control the composer draws is
/// keyed "compose-…", so the app's key dispatch (`app::holder`) can tell from the focused key
/// alone that the keys are the composer's, never the list's or the reader's.
pub fn holds(key: &str) -> bool {
    key.starts_with("compose-")
}

/// Whether `key` is one of the composer's text fields (they type their own keys).
pub fn is_field(key: &str) -> bool {
    key.starts_with("compose-field-") || key == BODY_KEY || key == "compose-quote" || key == LATER_FIELD || key == crate::write::FIELD_KEY
}

/// The field a letter typed on a composer control belongs in: a token's own field, Cc after
/// "Cc Bcc", the field a suggestion is for; none for Send, Discard, the quote control and the
/// From menu (there it's dropped, never taken as a command).
pub fn field_near(key: &str) -> Option<Field> {
    if key == "compose-show-cc" {
        return Some(Field::Cc);
    }
    if key == RECIPIENTS_KEY {
        return Some(Field::To);
    }
    // The From button, closed: what's typed is the subject (the message in a reply).
    if key == "compose-from-pick" {
        return Some(Field::Subject);
    }
    // To's lines take letters as their own.
    if key.strip_prefix("compose-to-").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    for f in Field::RECIPIENTS {
        let n = field_name(f);
        if key.starts_with(&format!("compose-{n}-token-")) || key.starts_with(&format!("compose-{n}-person-")) {
            return Some(f);
        }
    }
    // Any other control (Send, Discard, Attach, the quote control, a file's ×): the message. A
    // person typing there meant to be writing; their letters, and the space after them, never
    // press a button. (The From list's choices take their letters as type-ahead first.)
    if holds(key) && !is_field(key) && !key.starts_with("compose-from-") {
        return Some(Field::Body);
    }
    None
}

/// Keys on a selected token: Left and Right move among them (Right past the last, or Escape,
/// back to typing), Backspace and Delete remove it, and typing goes on in the field.
fn token_keys<S: Host>(f: Field, n: usize) -> impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static {
    move |s: &mut S, k: &KeyEvent, tx: &mut Tx| {
        let count = s.composer().tokens(f).len();
        let to_field = |s: &mut S| focus_field(s, f);
        match &k.key {
            RKey::Left if n > 0 => move_keys(s, tx, token_key(f, n - 1)),
            RKey::Left => {}
            RKey::Right if n + 1 < count => move_keys(s, tx, token_key(f, n + 1)),
            RKey::Right | RKey::Escape | RKey::Enter => to_field(s),
            RKey::Backspace | RKey::Delete => {
                s.compose_remove(f, n);
                let left = count - 1;
                let next = if k.key == RKey::Backspace { n.checked_sub(1) } else { (n < left).then_some(n) }.or((left > 0).then_some(0));
                match next {
                    Some(at) => move_keys(s, tx, token_key(f, at.min(left - 1))),
                    None => to_field(s),
                }
                let who = s.composer().tokens(f).len();
                tx.announce(format!("Removed. {who} left in {}", field_name(f)), LiveRegion::Polite);
            }
            RKey::Tab => return false,
            RKey::Text(t) if !k.mods.cmd && !k.mods.ctrl => {
                // Typing on a token goes on in the field, never to the list's letter keys.
                let e = s.compose_edit(f);
                let text = format!("{}{t}", e.text);
                let end = text.len();
                e.replace_text(text);
                e.set_selection(end, end);
                to_field(s);
                s.compose_edited(f, tx);
            }
            _ if k.mods.cmd || k.mods.ctrl => return false,
            // Nothing else reaches the window's single-letter keys from here.
            _ => {}
        }
        true
    }
}

fn button<S: Host>(k: &Kit, key: &str, label: &str, strong: bool, hint: Option<&str>, event: Event) -> El {
    button_that::<S>(k, key, label, strong, hint, move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx))
}

fn button_that<S: Host>(k: &Kit, key: &str, label: &str, strong: bool, hint: Option<&str>, press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    let i = theme::ink(k.dark);
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(if theme::frame::touch() { theme::frame::target() } else { 34.0 })
        .px(12.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
        .child(text(label.to_owned()).font(if strong { ty::UI_MEDIUM } else { ty::UI }).color(if strong { i.text } else { i.muted }).a11y_hidden());
    if strong {
        b = b.craft_key(k.dark);
    }
    if let Some(h) = hint.filter(|_| !theme::frame::touch()) {
        b = b.child(keycap::chip(k, h));
    }
    k.interactive(b).on_press_tx(press)
}

/// Where a press of Send stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Press {
    /// It asked something of the message, and waits for the answer.
    asked: bool,
    /// It was to go at a time of its own when Send asked, and still is.
    later: bool,
}

impl Press {
    fn of(c: &Composer, clock: &inbox_core::LocalClock) -> Press {
        // A time typed over it is when it goes.
        let typed = c.later_open && clock.parse_when(&c.later.text).is_some();
        Press { asked: c.showing_send_check && !c.asked_checks.is_empty(), later: typed || c.goes_at(crate::compose::now_ms()).is_some() }
    }

    /// Send's word: what pressing it does now.
    fn word(self, mode: Mode) -> &'static str {
        match (self.later, self.asked, mode == Mode::Forward) {
            (true, true, _) => "Schedule anyway",
            (true, false, _) => "Schedule",
            (false, true, true) => "Forward anyway",
            (false, true, false) => "Send anyway",
            (false, false, true) => "Forward",
            (false, false, false) => "Send",
        }
    }
}

/// Why it wasn't sent, right under Send: that it wasn't, then each thing noticed on a line of its
/// own. The button says how to send it anyway. Said aloud once, as Send is pressed
/// (`Tx::announce`), so it isn't a live region of its own.
fn question(k: &Kit, later: bool, issues: &[crate::send_check::Issue]) -> El {
    let i = theme::ink(k.dark);
    let head = crate::words::not_yet(later);
    let mut block = col().key("compose-question").role("group").label(head).w_full().gap(3.0).child(text(head).font(weight(ty::UI, 600.0)).color(i.text));
    for line in issues.iter().map(crate::words::send_check_line).chain(later.then(|| crate::words::STILL_LATER.to_owned())) {
        block = block.child(text(line).font(ty::UI).color(i.text).wrap().w_full());
    }
    block
}

/// Send (or Forward): the one solid control, in the ink on the page (the page's colour on it),
/// with its keys.
fn send_button<S: Host>(k: &Kit, mode: Mode, press: Press) -> El {
    let i = theme::ink(k.dark);
    let forward = mode == Mode::Forward;
    let word = press.word(mode);
    let b = row()
        .key("compose-send")
        .role("button")
        // It shows its word and its keys: no tooltip.
        .label(word)
        .shortcut_hint(crate::words::send_key_hint())
        .h(if theme::frame::touch() { theme::frame::target() } else { 36.0 })
        .pl(if forward { 14.0 } else { 18.0 })
        .pr(if theme::frame::touch() { 18.0 } else { 14.0 })
        .gap(if forward { 8.0 } else { 10.0 })
        .center_y()
        .radius(theme::craft::KEY)
        // The surface's one solid action, the same design in both themes (100): ink in light,
        // a raised surface with full-ink words in dark (`Ink::primary`), a key that gives
        // under a press (theme::craft).
        .craft_primary(k.dark)
        .focusable(true)
        .focus_ring(2.0, 2.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
        .children(forward.then(|| icon(&crate::parts::thread::FORWARD, 14.0).color(i.on_primary).a11y_hidden()))
        .child(text(word).font(weight(ty::CONTROL, 600.0)).color(i.on_primary).a11y_hidden())
        .children((!theme::frame::touch()).then(|| text(crate::words::send_key_hint()).font(ty::META).color(k.alpha(i.on_primary, 0.88)).a11y_hidden()))
        .on_press_tx(|s: &mut S, tx: &mut Tx| {
            s.send(Event::SendMessage, tx)
        });
    k.interactive(b)
}

/// Send later's control beside Send: quiet, a word, ⌥⌘↩ too (round 15). Only for the
/// account's drafts: the engine keeps a scheduled message; the demo has nowhere to.
fn later_button<S: Host>(k: &Kit, open: bool) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(LATER_KEY)
        .role("button")
        .label("Send later")
        .help(tooltip::unless_touch(tooltip::with_keys("Send later", crate::keys::chord(true, false, true, crate::keys::enter()))))
        .help_above()
        .shortcut_hint(crate::words::send_later_key_hint())
        .expanded(open)
        .size(if theme::frame::touch() { theme::frame::target() } else { 32.0 }, if theme::frame::touch() { theme::frame::target() } else { 32.0 })
        .center()
        .radius(8.0)
        .fill(if open { i.hover } else { rune::Color::TRANSPARENT })
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
        .child(icon(&icons::CLOCK, 15.0).color(if open { i.text } else { i.muted }).a11y_hidden())
        .on_press_tx(|s: &mut S, tx: &mut Tx| {
            if s.composer().later_open {
                s.compose_later_open(false);
            } else {
                open_later(s, tx);
            }
        });
    k.interactive(b)
}

const LATER_KEY: &str = "compose-later";
const LATER_FIELD: &str = "compose-later-time";

/// Send later's choices shown, the keys in its time field.
fn open_later<S: Host>(s: &mut S, tx: &mut Tx) {
    if !s.composer().draft.as_ref().is_some_and(|d| d.engine) {
        return;
    }
    s.compose_later_open(true);
    s.compose_moving(tx.clock());
    tx.focus(LATER_FIELD.to_owned(), true);
}

/// Send later's choices, a short list over Send: the two mornings with their times, and a time
/// typed in words ("friday 3pm", "dec 3"), which says when it read before Return sends it.
/// One per line, so it fits a 640 pt window as it fits a wide one.
fn later_row<S: Host>(k: &Kit, mail: &Mail, c: &Composer) -> El {
    let i = theme::ink(k.dark);
    let clock = mail.clock();
    let mut line = col().key("compose-later-choices").role("group").label("Send later").w_full().gap(2.0).ml(-10.0);
    for (n, (label, at)) in crate::compose::later_choices(clock).into_iter().enumerate() {
        let when = clock.when(at);
        let b = row()
            .key(format!("compose-later-{n}"))
            .role("button")
            .label(format!("{label}, {when}"))
            .h(32.0)
            .px(10.0)
            .gap(12.0)
            .max_w(360.0)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
            .child(text(label).font(ty::UI).color(i.text).w(140.0).a11y_hidden())
            .child(text(when).font(ty::UI).color(i.faint).truncate().shrink().a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::SendLater(at), tx));
        line = line.child(k.interactive(b));
    }
    let typed = clock.parse_when(&c.later.text);
    let field = rune::text_input(&c.later, ty::ROW)
        .key(LATER_FIELD)
        .single_line()
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .color(i.text)
        .placeholder("Another time", i.faint)
        .caret(i.text, k.selection())
        .label("Send at")
        .on_edit(|s: &mut S| s.compose_later())
        .on_input_key(move |s: &mut S, k: &KeyEvent, tx: &mut Tx| {
            match k.key {
                RKey::Enter => {
                    let at = s.mail().clock().parse_when(&s.composer().later.text);
                    if let Some(at) = at {
                        s.send(Event::SendLater(at), tx);
                    } else if !s.composer().later.text.trim().is_empty() {
                        s.compose_later_unread();
                    }
                    true
                }
                RKey::Escape => {
                    s.compose_later_open(false);
                    tx.focus(LATER_KEY.to_owned(), true);
                    true
                }
                _ => false,
            }
        });
    // What it read beside it, so Return is never a guess; nothing while it reads nothing.
    let words = typed.map(|at| clock.when(at)).or_else(|| (c.later_unread.as_deref() == Some(c.later.text.as_str())).then(|| crate::words::not_a_time(c.later.text.trim())));
    let read = words.map(|w| text(w.clone()).key("compose-later-read").font(ty::UI).color(i.faint).truncate().shrink().help_when_truncated(w.clone()).role("status").label(w));
    line.child(row().h(32.0).px(10.0).gap(12.0).center_y().child(el().w(146.0).h(28.0).ml(-6.0).radius(7.0).border(1.0, i.rule).center_y().child(field)).children(read))
}

/// A recipient row: its label in the margin, then its tokens, but the label and what trails (From, Cc Bcc) sit on the
/// first line of tokens, so a list that wraps (a long address beside From at 640 wide, 6R6)
/// reads from its label, not from between its lines. A line of tokens is 28 pt with its padding
/// (`recipients`), 2 pt short of the row: one line sits exactly where a centred one did.
fn recipient_row<S: Host>(k: &Kit, key: String, label: &str, f: Field, content: El, trailing: Option<El>) -> El {
    let i = theme::ink(k.dark);
    let h = row_h();
    let mut r = row()
        .key(key)
        .role("presentation")
        .w_full()
        .min_h(h)
        .gap(8.0)
        .items_start()
        .child(row().h(h).w(LABEL_W).min_w(LABEL_W).center_y().child(text(label.to_owned()).font(ty::UI).color(i.muted)).a11y_hidden())
        .child(content.mt(2.0))
        .children(trailing.map(|t| row().h(h).min_w(0.0).shrink().center_y().child(t)));
    r = r.cursor(rune::Cursor::Text).on_press_tx(move |s: &mut S, _tx: &mut Tx| {
        s.compose_edit(f).focused = true;
        s.compose_hide_people();
    });
    r
}

/// A reply's recipients folded to one line (`recipients_folded`).
pub const RECIPIENTS_KEY: &str = "compose-recipients";

/// The most recipients the folded line names without counting them.
const NAMED: usize = 3;

/// Who a reply goes to, on one line: "To Sasha Ellis, Tomás Ruiz  Cc Ana". Names where known
/// (the person's own addresses as the reader says them), the address otherwise. A press, Return
/// or Space on it, or ⇧⌘O, opens the rows with the keys at To's end; letters typed on it go to
/// To (`field_near`).
fn recipients_line<S: Host>(k: &Kit, mail: &Mail, d: &crate::compose::Draft, trailing: Option<El>) -> El {
    let i = theme::ink(k.dark);
    let f = &d.fields;
    // A name isn't enough where it's borrowed: the address it really goes to stands beside it.
    let pretends = |t: &String| mail.pretenders().iter().any(|(a, _)| a.eq_ignore_ascii_case(address_of(t)));
    let warned = f.to.iter().chain(&f.cc).chain(&f.bcc).any(pretends);
    let names = |list: &[String]| list.iter().map(|t| if pretends(t) { t.clone() } else { crate::compose::own_name(mail.directory(), address_of(t), &d.account).or_else(|| crate::compose::display_name(t)).unwrap_or_else(|| address_of(t).to_owned()) }).collect::<Vec<_>>().join(", ");
    // How many first where there are many, then as many names as fit: a long list cut at the
    // line's end hid that a reply goes to fifty people.
    let many = |list: &[String]| (list.len() > NAMED).then(|| text(crate::words::people(list.len())).font(ty::ROW).color(i.text).a11y_hidden());
    let tone = |list: &[String]| if list.len() > NAMED { i.muted } else { i.text };
    let to = names(&f.to);
    let mut spoken = format!("Reply to {to}");
    let mut words = row().shrink().min_w(0.0).gap(6.0).center_y().children(warned.then(|| icon(&crate::parts::impostor::ALERT, 13.0).color(k.c.danger.fg).a11y_hidden())).child(text("Reply to").font(ty::ROW).color(i.muted).a11y_hidden()).children(many(&f.to)).child(text(to).font(ty::ROW).color(tone(&f.to)).truncate().shrink().min_w(0.0).a11y_hidden());
    for (word, list) in [("Cc", &f.cc), ("Bcc", &f.bcc)] {
        if !list.is_empty() {
            let who = names(list);
            spoken = format!("{spoken}, {word} {who}");
            words = words.child(text(word).font(ty::UI).color(i.muted).ml(8.0).a11y_hidden()).children(many(list)).child(text(who).font(ty::ROW).color(tone(list)).truncate().shrink().min_w(0.0).a11y_hidden());
        }
    }
    // Opened, every row shows (To, Cc, Bcc), as the collapsed line stood for them all.
    let open = |s: &mut S, tx: &mut Tx| {
        if !s.composer().draft.as_ref().is_some_and(|d| d.fields.show_cc) {
            s.compose_toggle(true);
        }
        if !s.composer().draft.as_ref().is_some_and(bcc_shown) {
            s.compose_show_bcc();
        }
        focus_field(s, Field::To);
        let end = s.composer().edit_ref(Field::To).text.len();
        s.compose_edit(Field::To).set_selection(end, end);
        tx.scroll_into_view(AREA_KEY);
    };
    let h = row_h();
    let line = row()
        .key(RECIPIENTS_KEY)
        .role("button")
        .label(spoken)
        .description("Change recipients")
        .help(tooltip::unless_touch(tooltip::with_keys("Change recipients", crate::keys::chord(true, true, false, "O"))))
        .h(h)
        .shrink()
        .min_w(0.0)
        .pr(10.0)
        .ml(-10.0)
        .pl(10.0)
        .gap(8.0)
        .center_y()
        .radius(theme::craft::CELL)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        // A quiet pill under the pointer says it opens.
        .hover(i.hover)
        .press(i.pressed)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(words)
        .on_press_tx(open)
        .on_key(move |s: &mut S, k: &KeyEvent, tx: &mut Tx| {
            let space = matches!(&k.key, RKey::Text(t) if t == " ");
            if (space || k.key == RKey::Enter) && !k.mods.cmd && !k.mods.ctrl && !k.mods.alt {
                open(s, tx);
                return true;
            }
            false
        });
    row().key("compose-recipients-row").role("presentation").w_full().min_h(h).gap(4.0).center_y().child(k.interactive(line)).child(el().grow(1.0).a11y_hidden()).children(trailing.map(|t| row().h(h).center_y().child(t)))
}

/// Somebody a reply goes to, by name: "me" for the person, the address where there's no name, and both
/// where the name is borrowed or two on the email share it.
fn called(mail: &Mail, d: &crate::compose::Draft, people: &People, t: &String) -> String {
    let name = |t: &String| crate::compose::own_name(mail.directory(), address_of(t), &d.account).or_else(|| crate::compose::display_name(t)).unwrap_or_else(|| address_of(t).to_owned());
    let is = |x: &String| address_of(x).eq_ignore_ascii_case(address_of(t));
    let one = name(t);
    let shared = people.sender.iter().chain(&people.reply).chain(&people.others).any(|x| !is(x) && name(x).eq_ignore_ascii_case(&one));
    if (shared || pretends(mail, t)) && one != address_of(t) { format!("{one} <{}>", address_of(t)) } else { one }
}

/// Whether the impostor guard says this address borrows its name.
fn pretends(mail: &Mail, t: &str) -> bool {
    mail.pretenders().iter().any(|(a, _)| a.eq_ignore_ascii_case(address_of(t)))
}

/// What stands in To: "Everyone (3)" while everyone gets it, else who does.
fn to_words(mail: &Mail, d: &crate::compose::Draft, line: &ToLine) -> String {
    // Whoever is hidden in Bcc isn't among them: their row says it.
    let seen = line.people.seen(&d.fields).len();
    if line.now == Some(Choice::Everyone) && line.lines.len() > 1 && seen > 1 {
        return crate::words::everyone(seen);
    }
    crate::words::listed(&d.fields.to.iter().map(|t| called(mail, d, &line.people, t)).collect::<Vec<_>>())
}

/// "Hannah" of "Hannah Okafor"; a name written otherwise ("Okafor, Hannah", "Billing Team 2",
/// an address) stays whole.
fn first_name(name: &str) -> &str {
    let words: Vec<&str> = name.split_whitespace().collect();
    let plain = (2..=3).contains(&words.len()) && words.iter().all(|w| w.chars().next().is_some_and(char::is_uppercase) && w.chars().all(|c| c.is_alphabetic() || matches!(c, '-' | '\'' | '’' | '.')));
    if plain { words[0] } else { name }
}

/// A reply's To: who it goes to, as a button where there's a choice.
fn to_row<S: Host>(k: &Kit, mail: &Mail, c: &Composer, d: &crate::compose::Draft, line: &ToLine, trailing: Option<El>) -> El {
    let i = theme::ink(k.dark);
    let h = row_h();
    let words = to_words(mail, d, line);
    let doubt = d.fields.to.iter().chain(&d.fields.cc).any(|t| pretends(mail, t)).then(|| icon(&crate::parts::impostor::ALERT, 13.0).color(k.c.danger.fg).a11y_hidden());
    let name = text(words.clone()).font(ty::ROW).color(i.text).truncate().shrink().min_w(0.0).a11y_hidden();
    let who = if line.lines.len() > 1 {
        let all = line.people.seen(&d.fields).iter().map(|t| called(mail, d, &line.people, t)).collect::<Vec<_>>();
        let spoken = if line.now == Some(Choice::Everyone) { format!("To {words}: {}", all.join(", ")) } else { format!("To {words}") };
        let b = row()
            .key(TO_PICK)
            .role("button")
            .label(spoken)
            .description("Choose who gets it")
            // Not over its own lines.
            .help(if c.to_open { String::new() } else { tooltip::unless_touch(tooltip::with_keys("Choose who gets it", crate::keys::chord(true, true, false, "O"))) })
            .expanded(c.to_open)
            .h(28.0)
            .pl(10.0)
            .pr(8.0)
            .gap(6.0)
            .center_y()
            .min_w(0.0)
            .shrink()
            .radius(8.0)
            .fill(i.hover)
            .hover(i.pressed)
            .press(i.pressed)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .children(doubt)
            .child(name)
            .child(icon(&icons::CHEVRON_DOWN, 12.0).color(i.muted).a11y_hidden())
            .on_press_tx(|s: &mut S, tx: &mut Tx| toggle_to(s, tx))
            // Down or Up opens it too, as on From.
            .on_key(|s: &mut S, k: &KeyEvent, tx: &mut Tx| {
                let space = matches!(&k.key, RKey::Text(t) if t == " ");
                if (space || matches!(k.key, RKey::Down | RKey::Up | RKey::Enter)) && !k.mods.cmd && !k.mods.alt && !k.mods.ctrl && !s.composer().to_open {
                    toggle_to(s, tx);
                    return true;
                }
                false
            });
        k.interactive(b)
    } else {
        row().key("compose-to-one").role("status").label(format!("To {words}")).gap(6.0).center_y().min_w(0.0).shrink().children(doubt).child(name)
    };
    row()
        .key("compose-to-row")
        .role("presentation")
        .w_full()
        .min_h(h)
        .gap(8.0)
        .center_y()
        .child(row().h(h).w(LABEL_W).min_w(LABEL_W).center_y().child(text("To").font(ty::UI).color(i.muted)).a11y_hidden())
        .child(row().grow(1.0).min_w(0.0).center_y().child(who))
        .children(trailing.map(|t| row().h(h).center_y().child(t)))
}

/// Its lines: the arrows and letters move among them, Return or Space takes one, Escape leaves it as it
/// was and gives the keys back.
fn to_list<S: Host>(k: &Kit, mail: &Mail, c: &Composer, d: &crate::compose::Draft, line: &ToLine) -> El {
    let i = theme::ink(k.dark);
    let p = &line.people;
    let name = |t: &String| called(mail, d, p, t);
    let rest = p.rest(&d.fields, &c.picked);
    // What leads each line, what stands behind it, and what it says at its end.
    let said: Vec<(String, String, String)> = line
        .lines
        .iter()
        .map(|c| {
            let (to, cc) = p.fills(c);
            match c {
                Choice::Everyone if rest.is_some() => (crate::words::listed(&rest.iter().flatten().map(&name).collect::<Vec<_>>()), String::new(), String::new()),
                Choice::Everyone => {
                    let names: Vec<String> = p.seen(&d.fields).iter().map(&name).collect();
                    let short: Vec<String> = names.iter().map(|n| first_name(n).to_owned()).collect();
                    let twice = short.iter().enumerate().any(|(n, x)| short[..n].contains(x));
                    (crate::words::EVERYONE.to_owned(), crate::words::listed(if twice { &names } else { &short }), String::new())
                }
                Choice::Reply => match &p.sender {
                    Some(s) if to.len() == 1 && address_of(&to[0]).eq_ignore_ascii_case(address_of(s)) => (name(s), address_of(s).to_owned(), crate::words::WROTE_THIS.to_owned()),
                    Some(s) => (name(s), crate::words::answers_go_to(&crate::words::listed(&to.iter().map(&name).collect::<Vec<_>>())), String::new()),
                    None if to.len() > 1 => (crate::words::listed(&to.iter().map(&name).collect::<Vec<_>>()), String::new(), crate::words::YOU_WROTE_TO.to_owned()),
                    None => to.first().map(|t| (name(t), address_of(t).to_owned(), String::new())).unwrap_or_default(),
                },
                Choice::One(_) => to.first().map(|t| (name(t), address_of(t).to_owned(), String::new())).unwrap_or_default(),
            }
        })
        .collect();
    let leads: Vec<String> = said.iter().map(|(l, _, _)| l.to_lowercase()).collect();
    let mut list = col().key("to-choices").role("listbox").label("To").focus_group().pl(LABEL_W + 8.0).pb(8.0).gap(2.0).on_key(move |s: &mut S, k: &KeyEvent, tx: &mut Tx| {
        if k.key == RKey::Escape {
            toggle_to(s, tx);
            move_keys(s, tx, TO_PICK.to_owned());
            return true;
        }
        if let RKey::Text(t) = &k.key
            && !k.mods.cmd && !k.mods.ctrl && !k.mods.alt
            && t.chars().all(|ch| !ch.is_whitespace())
        {
            let typed = s.compose_from_typed(t);
            if let Some(n) = leads.iter().position(|l| l.starts_with(&typed)) {
                tx.focus(format!("compose-to-{n}"), true);
            }
            return true;
        }
        false
    });
    for (n, (c, (lead, behind, end))) in line.lines.iter().zip(said).enumerate() {
        let on = line.now.as_ref() == Some(c);
        let behind = if behind == lead || lead.ends_with(&format!("<{behind}>")) { String::new() } else { behind };
        let spoken = [&lead, &behind, &end].iter().filter(|w| !w.is_empty()).map(|w| w.as_str()).collect::<Vec<_>>().join(", ");
        let (people, choice) = (p.clone(), c.clone());
        let option = row()
            .key(format!("compose-to-{n}"))
            .role("option")
            .label(spoken)
            .checked(on)
            .position_in_set(n + 1, line.lines.len())
            .focusable(true)
            .focus_selected(on)
            .focus_ring(2.0, 0.0, i.accent)
            .h(32.0)
            .px(10.0)
            .gap(12.0)
            .center_y()
            .radius(8.0)
            .fill(if on { i.selection } else { rune::Color::TRANSPARENT })
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            // A name is whole, and what stands behind it gives way; only a very long one is cut.
            .child({
                let long = lead.chars().count() > 32;
                let name = text(lead).font(ty::UI).color(i.text).a11y_hidden();
                if long { name.truncate().shrink().min_w(0.0) } else { name }
            })
            .children((!behind.is_empty()).then(|| text(behind).font(ty::UI).color(i.muted).truncate().shrink().min_w(0.0).a11y_hidden()))
            .child(el().grow(1.0).a11y_hidden())
            .children((!end.is_empty()).then(|| text(end).font(ty::UI).color(i.faint).a11y_hidden()))
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                s.compose_mut().choose_to(&people, &choice);
                move_keys(s, tx, TO_PICK.to_owned());
            });
        list = list.child(k.interactive(option));
    }
    list
}

/// Who is on the message a reply answers and isn't among those it goes to, as they stood there (To,
/// then Cc): Reply writes to one of them, and nothing else says so. Never the person's own addresses,
/// and nothing for Reply all, whose people were taken off on purpose.
fn left_out(mail: &Mail, d: &crate::compose::Draft) -> [Vec<String>; 2] {
    let mut out = [Vec::new(), Vec::new()];
    let Some(key) = d.thread_key().filter(|_| d.mode == Mode::Reply) else { return out };
    let Some(page) = mail.reader().page.as_ref().filter(|p| p.key == key) else { return out };
    let named = d.parent.as_deref().or(mail.reply_parent());
    let Some(m) = named.and_then(|id| page.messages.iter().find(|m| m.header.id == id)).or(page.messages.last()) else { return out };
    let from = m.header.from.address.as_deref().unwrap_or_default();
    let f = &d.fields;
    let mut seen: Vec<String> = f.to.iter().chain(&f.cc).chain(&f.bcc).map(|t| address_of(t).to_lowercase()).chain([from.to_lowercase()]).collect();
    for (to, list) in out.iter_mut().zip([&m.header.to, &m.header.cc]) {
        for p in list {
            let Some(a) = p.address.as_deref().map(str::trim).filter(|a| !a.is_empty()) else { continue };
            if seen.contains(&a.to_lowercase()) || mail.is_mine(a) || mail.own_account(a).is_some() {
                continue;
            }
            seen.push(a.to_lowercase());
            to.push(if p.name.trim().is_empty() || p.name == a { a.to_owned() } else { format!("{} <{a}>", p.name) });
        }
    }
    out
}

/// "David Park won't get this. Reply all": under who a reply goes to, only while someone is left out.
/// The press adds them where they stood.
fn left_out_line<S: Host>(k: &Kit, out: [Vec<String>; 2]) -> El {
    let i = theme::ink(k.dark);
    let names: Vec<String> = out.iter().flatten().map(|t| crate::compose::display_name(t).unwrap_or_else(|| address_of(t).to_owned())).collect();
    let all = row()
        .key("compose-reply-all")
        .role("button")
        .label("Reply all")
        .h(24.0)
        .px(8.0)
        .center_y()
        .radius(theme::craft::KEYCAP)
        .fill(i.hover)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.pressed)
        .press(i.pressed)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text("Reply all").font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
        .on_press_tx(move |s: &mut S, _: &mut Tx| {
            let [to, cc] = out.clone();
            if !cc.is_empty() && !s.composer().draft.as_ref().is_some_and(|d| d.fields.show_cc) {
                s.compose_toggle(true);
            }
            for (f, list) in [(Field::To, to), (Field::Cc, cc)] {
                for t in list {
                    s.compose_pick(f, t);
                }
            }
            focus_field(s, Field::Body);
        });
    row()
        .key("compose-left-out")
        .w_full()
        .min_h(28.0)
        .gap(8.0)
        .center_y()
        .child(text(crate::words::left_out(&names)).font(ty::UI).color(i.muted).role("status").wrap().shrink().min_w(0.0))
        .child(k.interactive(all))
}

/// A recipient field: its tokens, then what's being typed, and (for full-page compose) floating
/// matches attached to its slot. Inline reply/forward cards mount the popup outside
/// `compose-fields-scroll` so 40+ recipients stay capped while matches open upwards unclipped.
fn recipients<S: Host>(k: &Kit, mail: &Mail, c: &Composer, f: Field, label: &str, trailing: Option<El>, attach_popup: bool) -> El {
    let i = theme::ink(k.dark);
    let mut line = row().key(format!("compose-{label}-line")).grow(1.0).min_w(0.0).py(2.0).gap(6.0).center_y().flex_wrap();
    let count = c.tokens(f).len();
    // A name and the caret after it fit one line, as last laid out.
    let room = rune::memo::layout_size(&format!("compose-{label}-line")).map_or(TOKEN_MOST, |[w, _]| (w - 20.0).clamp(120.0, TOKEN_MOST));
    for (n, t) in c.tokens(f).iter().enumerate() {
        let ok = valid(address_of(t));
        // A person by name, the address in the tooltip; an incomplete address in the danger red,
        // marked as soon as it's a token and said why, never stopping the typing.
        let pretends = mail.pretenders().iter().any(|(a, _)| a.eq_ignore_ascii_case(address_of(t)));
        let shown = match crate::compose::display_name(t) {
            Some(name) if ok && !pretends => name,
            _ if ok => address_of(t).to_owned(),
            _ => t.clone(),
        };
        let spoken = if shown == address_of(t) { shown.clone() } else { format!("{shown}, {}", address_of(t)) };
        let tok = row()
            .key(token_key(f, n))
            .role("button")
            .label(spoken)
            .description(if ok { "Delete removes it".to_owned() } else { "Not a complete address. Delete removes it".to_owned() })
            .invalid(!ok)
            .position_in_set(n + 1, count)
            .focusable(true)
            .tab_index(-1)
            .focus_ring(2.0, 1.0, i.accent)
            .on_key(token_keys::<S>(f, n))
            // The address behind a name; an address shown as itself needs none.
            .help(if shown == address_of(t) { String::new() } else { address_of(t).to_owned() })
            // A name on a chip, its × beside it; the × brightens under the pointer.
            .h(28.0)
            .pl(10.0)
            .pr(2.0)
            .gap(2.0)
            .center_y()
            .radius(theme::craft::CELL)
            .fill(if ok { i.chip } else { k.alpha(k.c.danger.icon, 0.12) })
            .hover(if ok { i.hover } else { k.alpha(k.c.danger.icon, 0.18) })
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
            // However long (a 10,000-character paste), a token stays inside the composer (4N6).
            .max_w(room)
            // And inside its line: a long one beside From at 640 wide shrinks, its words cut short
            // (whole in the tooltip and to VoiceOver), never running under "from".
            .min_w(0.0)
            .shrink()
            .child(text(shown).font(ty::ROW).color(if ok { i.text } else { k.c.danger.fg }).truncate().shrink().min_w(0.0).a11y_hidden())
            .child(row().size(20.0, 20.0).center().child(icon(&icons::CLOSE, 11.0).color(i.faint).group_color(i.text)).a11y_hidden())
            .on_press_tx(move |s: &mut S, _tx: &mut Tx| s.compose_remove(f, n));
        line = line.child(k.interactive(tok));
    }
    // Why the field can't be sent as it is: Send's reason when it named this field, else the
    // first token that isn't an address.
    let note = match &c.note {
        Some((nf, why)) if *nf == f => Some(why.clone()),
        _ => c.loose(f).map(|t| crate::words::not_an_address(&crate::compose::shortened(&t))).or_else(|| c.incomplete(f).first().map(|t| crate::words::not_an_address(&crate::compose::shortened(address_of(t))))),
    };
    // None while an overlay (⌘K, Settings, a drawer) is open over the composer: the list paints
    // above the whole window, so it would sit over the overlay.
    let found = if *mail.overlay() == crate::mail::Overlay::None { c.suggestions(f, mail.people(), mail.doubtful()) } else { Vec::new() };
    let at = c.pick_at.min(found.len().saturating_sub(1));
    let edit = c.edit_ref(f);
    let mut input = rune::text_input(edit, ty::ROW)
        .key(format!("compose-field-{label}"))
        .single_line()
        .py(5.5)
        .grow(1.0)
        // Short (6R6): room for a token, From and Cc Bcc on one line at 640 wide, so the line
        // doesn't wrap the token onto a line of its own above the field.
        // With nothing typed after a recipient it needs only its caret, so an empty field never
        // takes a line of its own.
        .min_w(if edit.text.is_empty() && count > 0 { 8.0 } else if short() || theme::frame::phone() { 40.0 } else { 140.0 })
        .color(i.text)
        .caret(i.text, k.selection())
        .label(label.to_owned())
        .invalid(note.is_some())
        .on_edit(move |s: &mut S| s.compose_edit(f))
        .on_input_change(move |s: &mut S, tx: &mut Tx| s.compose_edited(f, tx))
        .on_input_key(keys::<S>(f))
        // A list pasted in any form becomes tokens at once.
        .on_input_paste(move |s: &mut S, content: &rune::ClipboardContent, tx: &mut Tx| {
            let text = content.text();
            if text.trim().is_empty() {
                return attachment_paste(s, content, tx);
            }
            s.compose_paste(f, text);
            let n = s.composer().tokens(f).len();
            tx.announce(format!("{n} in {}", field_name(f)), LiveRegion::Polite);
            true
        })
        // A name typed in Arabic or Hebrew reads right to left as it's typed.
        .dir_by_paragraph();
    if note.is_some() {
        input = input.described_by(format!("compose-note-{label}"));
    }
    // The active row's key names who it is, as the row's own key does: as a filter moves people
    // between places, the field still points at the same person's row.
    if let Some((_, addr)) = found.get(at) {
        input = input.active_descendant(format!("compose-{label}-person-{addr}")).expanded(true);
    }
    line = line.child(input);
    let row_ = recipient_row::<S>(k, format!("compose-{label}"), label, f, line, trailing);
    let note = note.map(|why| row().key(format!("compose-note-{label}")).w_full().pl(LABEL_W + 8.0).pr(8.0).pb(8.0).child(text(why).font(ty::UI).color(k.c.danger.fg).wrap().w_full().min_w(0.0)));
    // The row and its note in a slot keyed by the field, so the row keeps one path in the tree
    // (`field_key`) whether a note or the people show under it: it never unmounts under the caret.
    let slot_key = format!("compose-{label}-slot");
    let slot = col().key(slot_key.clone()).w_full().child(row_).children(note);
    if !attach_popup || found.is_empty() {
        return slot;
    }
    let open_above = suggestions_open_above(
        false,
        FIELDS_RECT.with(rune::Live::get),
        found.len(),
        found.iter().filter(|(_, addr)| c.doubt(addr, mail.doubtful()).is_some()).count(),
        theme::frame::body() + 48.0,
        theme::frame::safe()[2],
    );
    match people_popup::<S>(k, mail, c, f, label, &slot_key, open_above) {
        Some(list) => slot.child(list),
        None => slot,
    }
}

thread_local! {
    /// Last drawn window rect (`[x, y, w, h]`) of `compose-fields-wrap`, used to decide whether
    /// recipient suggestions have room below or should open upwards above the fields.
    static FIELDS_RECT: rune::Live<[f32; 4]> = rune::Live::new([0.0; 4]);
}

/// Whether the recipient suggestion popup should open upwards above the fields rather than below.
/// Opens upwards when room below the fields is smaller than the popup's estimated height and there
/// is more room above; on frame 0 (before layout rect is known), inline reply/forward cards open
/// upwards because they dock at the bottom of the conversation viewport.
fn suggestions_open_above(
    card: bool,
    fields_rect: [f32; 4],
    count: usize,
    doubt_count: usize,
    window_h: f32,
    safe_bottom: f32,
) -> bool {
    let popup_h = 8.0 + count as f32 * 38.0 + doubt_count as f32 * 22.0;
    if fields_rect[3] > 0.0 {
        let room_below = (window_h - safe_bottom - (fields_rect[1] + fields_rect[3])).max(0.0);
        let room_above = (fields_rect[1] - 48.0).max(0.0);
        room_below < popup_h && room_above > room_below
    } else {
        card
    }
}

/// Floating listbox of recipient matches for `f`, anchored to `anchor_key` either below or above
/// it. Doubtful / look-alike warnings sit on their own wrapping second line so they are never cut
/// short at narrow widths.
fn people_popup<S: Host>(
    k: &Kit,
    mail: &Mail,
    c: &Composer,
    f: Field,
    label: &str,
    anchor_key: &str,
    open_above: bool,
) -> Option<El> {
    let found = if *mail.overlay() == crate::mail::Overlay::None {
        c.suggestions(f, mail.people(), mail.doubtful())
    } else {
        Vec::new()
    };
    if found.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let at = c.pick_at.min(found.len().saturating_sub(1));
    let anchor_h = rune::memo::layout_size(anchor_key).map_or(row_h(), |[_, h]| h);
    let list = col()
        .key(format!("people-{label}"))
        .role("listbox")
        .label(crate::words::plural(found.len(), "{n} suggestion", "{n} suggestions"))
        .padding(4.0)
        .gap(2.0)
        .radius(10.0)
        .fill(i.raised)
        .border(1.0, i.edge)
        .preserve_focus_on_press(true)
        .transition(rune::Transition::none())
        .instant_changes()
        .raise();
    let list = if open_above {
        list.pin(Some(LABEL_W + 8.0), None, Some(0.0), Some(anchor_h + 4.0))
    } else {
        list.pin(Some(LABEL_W + 8.0), Some(anchor_h), Some(0.0), None)
    };
    let mut list = k.elevate(list, &k.elevation.overlay);
    list = list.child(el().key(format!("people-{label}-count")).w(0.0).h(0.0).role("status").label(crate::words::plural(found.len(), "{n} suggestion. Up and Down choose, Tab adds", "{n} suggestions. Up and Down choose, Tab adds")).live_region(LiveRegion::Polite));
    for (n, p) in found.iter().enumerate() {
        let token = Composer::token_of(p);
        let on = n == at;
        let (name, addr) = p;
        let named = !name.trim().is_empty() && name != addr;
        // One the impostor guard doubts says so on a wrapping second line so it is never cut off
        // at narrow widths, its glyph in the warning's colour (W7).
        let doubt = c.doubt(addr, mail.doubtful());
        let said = if named { format!("{name}, {addr}") } else { addr.clone() };
        let head = row()
            .w_full()
            .gap(12.0)
            .center_y()
            .min_w(0.0)
            .a11y_hidden()
            .children(named.then(|| text(name.clone()).font(weight(ty::ROW, 520.0)).color(i.text).truncate().shrink().min_w(0.0)))
            .child(text(addr.clone()).font(ty::UI).color(i.muted).truncate().shrink().min_w(0.0));
        let pick = col()
            .key(format!("compose-{label}-person-{addr}"))
            .role("option")
            .label(doubt.as_ref().map_or_else(|| said.clone(), |why| format!("{said}, {why}")))
            .position_in_set(n + 1, found.len())
            .checked(on)
            .w_full()
            .min_h(36.0)
            .px(10.0)
            .py(6.0)
            .gap(3.0)
            .justify_center()
            .radius(8.0)
            .fill(if on { i.selection } else { rune::Color::TRANSPARENT })
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(head)
            .children(doubt.map(|why| {
                row()
                    .key(format!("compose-{label}-doubt-{addr}"))
                    .w_full()
                    .gap(5.0)
                    .items_start()
                    .a11y_hidden()
                    .child(el().pt(2.0).child(icon(&crate::parts::impostor::ALERT, 12.0).color(k.c.danger.fg)))
                    .child(text(why).font(ty::META).color(i.muted).wrap().grow(1.0).min_w(0.0))
            }))
            .on_press_tx(move |s: &mut S, _tx: &mut Tx| s.compose_pick(f, token.clone()));
        list = list.child(k.interactive(pick));
    }
    Some(list)
}

/// The writing area: the fields in quiet rows, then the message in the reading type at the
/// reading measure, growing with the text from \`min_lines\`, then Send.
pub fn area<S: Host>(k: &Kit, mail: &Mail, c: &Composer, look: ReaderLook) -> El {
    // A reply starts a few lines tall and grows with its words, as a message in the thread.
    area_sized::<S>(k, mail, c, look, 3)
}

/// The most a From on To's line takes.
const FROM_MOST: f32 = 340.0;
/// The room the people a message goes to have on their line before anything else has any: a name, or
/// an address being typed.
const PEOPLE_LEAST: f32 = 200.0;
/// The most one recipient takes (`recipients`), however long the address.
const TOKEN_MOST: f32 = 320.0;

/// How wide the From button is on To's line: "from", the address, its chevron and its padding.
fn from_width(address: &str) -> f32 {
    let wide = |s: &str| rune::text::measure(s, &[], ty::UI, None).0;
    (wide("from") + wide(address) + 2.0 * 6.0 + 12.0 + 16.0).min(FROM_MOST)
}

/// The room To's line keeps for the people on it, its label with them: the widest of them whole, so
/// it's always clear who the message goes to. What's being typed doesn't count, or From would move as
/// the letters come.
fn people_room(mail: &Mail, c: &Composer, d: &crate::compose::Draft) -> f32 {
    let wide = |s: &str| rune::text::measure(s, &[], ty::ROW, None).0;
    let name = |t: &String| crate::compose::display_name(t).unwrap_or_else(|| address_of(t).to_owned());
    if let Some(line) = to_line(mail, c) {
        // The button's words, its padding and its arrow.
        return LABEL_W + 8.0 + (wide(&to_words(mail, d, &line)) + 44.0).clamp(PEOPLE_LEAST, TOKEN_MOST);
    }
    if recipients_folded(c) {
        let name = |t: &String| crate::compose::own_name(mail.directory(), address_of(t), &d.account).unwrap_or_else(|| name(t));
        // "Reply to Ana Ruiz": its words, the gaps in it and its padding.
        let names: f32 = d.fields.to.iter().chain(&d.fields.cc).take(NAMED).map(|t| wide(&name(t)) + 8.0).sum();
        return wide("Reply to") + 24.0 + names.min(TOKEN_MOST).max(PEOPLE_LEAST / 2.0);
    }
    // A recipient's chip: the name, its padding and its ×; then the caret after it.
    let widest = c.tokens(Field::To).iter().map(|t| (wide(&name(t)) + 34.0).min(TOKEN_MOST) + 20.0).fold(PEOPLE_LEAST, f32::max);
    LABEL_W + 8.0 + widest
}

/// Whether From stands on To's line: only where that leaves the people it goes to `people` wide, in
/// a card `room` wide. `more`: "Cc Bcc" is there too.
fn from_beside(room: f32, people: f32, from: f32, more: bool) -> bool {
    let more = if more { rune::text::measure("Cc Bcc", &[], ty::UI, None).0 + 16.0 + 4.0 } else { 0.0 };
    // The gap before them, and the chevron that folds the rows, with its own.
    room - people - from - more - 8.0 - 36.0 >= 0.0
}

fn area_sized<S: Host>(k: &Kit, mail: &Mail, c: &Composer, look: ReaderLook, min_lines: usize) -> El {
    let i = theme::ink(k.dark);
    let Some(d) = &c.draft else { return el() };
    let f = &d.fields;
    // Label-indented 1px hairline between recipient rows (To / Cc / Bcc) and above the subject;
    // no line under the subject so title and body flow together cleanly.
    let rule = || el().h(0.0).a11y_hidden();
    let inset_rule = || {
        let line = if k.dark { rune::oklcha(1.0, 0.0, 0.0, 0.065) } else { rune::oklcha(0.16, 0.0, 0.0, 0.07) };
        row().w_full().pl(LABEL_W + 8.0).child(el().w_full().h(1.0).fill(line)).a11y_hidden()
    };
    let fwd = d.mode == Mode::Forward;
    let (fwd_cc, fwd_bcc, fwd_subj) = if fwd { forward_rows(c, d) } else { (false, false, false) };
    // A reply chooses among the people on the email; Cc and Bcc are under it once they say more.
    let line = to_line(mail, c);
    let (to_cc, to_bcc) = line.as_ref().map_or((false, false), |l| copy_rows(c, l));
    let quiet_add = |key: &'static str, word: &'static str, label: &'static str, hint: &'static str, target: Field| -> El {
        // Its word says what it adds; the tooltip adds only its keys.
        let caps = crate::keys::chord(true, false, true, if target == Field::Bcc { "B" } else { "C" });
        let b = row()
            .key(key)
            .role("button")
            .label(label)
            .help(tooltip::unless_touch(tooltip::keys(caps)))
            .shortcut_hint(hint)
            .h(28.0)
            .px(8.0)
            .center()
            .radius(7.0)
            .tab_index(-1)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(word).font(ty::UI).color(i.muted).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| show_cc(s, target, tx));
        k.interactive(b)
    };
    let more = if fwd {
        // Forward: when collapsed with only To, hide Cc/Bcc under the down chevron; once title is
        // edited (with Cc/Bcc empty) show "Cc Bcc", and if only Bcc is populated show a separate "Cc".
        if !fwd_cc && !fwd_bcc && fwd_subj {
            Some(quiet_add("compose-show-cc", "Cc Bcc", "Add Cc and Bcc", crate::words::cc_key_hint(), Field::Cc))
        } else if !fwd_cc && fwd_bcc {
            Some(quiet_add("compose-show-cc", "Cc", "Add Cc", crate::words::cc_key_hint(), Field::Cc))
        } else {
            None
        }
    } else {
        (if line.is_some() { !to_cc } else { !f.show_cc }).then(|| quiet_add("compose-show-cc", "Cc Bcc", "Add Cc and Bcc", crate::words::cc_key_hint(), Field::Cc).mr(-8.0))
    };
    let short = short();
    // From only when there's a choice: another send-as address, or another account.
    // The account in view first in From's list (113).
    let in_view = mail.directory().account_of(&mail.route().scope).map(|a| a.info.id.clone());
    let senders = crate::compose::senders(mail.directory(), d, in_view.as_deref());
    let mut pick = None;
    let mut beside = true;
    if senders.len() > 1 {
        // Before the engine names the From (a draft just begun), the account's default: the
        // address is there in the first frame, not a frame later moving To's line (O17).
        let from = if f.from.is_empty() { crate::compose::default_sender(mail.directory(), &d.account).unwrap_or_default() } else { f.from.clone() };
        let current = senders.iter().find(|(a, addr, _)| *a == d.account && addr.eq_ignore_ascii_case(&from)).map_or_else(|| from.clone(), |(_, _, l)| l.clone());
        // At the end of To's line, quietly, where the people it goes to leave room for it, else on
        // a line of its own: the whole address, cut at its end where the line is full, never a name
        // cut short ("from Ryan…" can't say which, 108) nor a part of it (O17: "jordan.ellis",
        // "@home.example" read as fragments).
        let shown = from;
        let room = crate::parts::thread::card_inner_width(look, crate::parts::thread::pane());
        beside = from_beside(room, people_room(mail, c, d), from_width(&shown), more.is_some());
        let button = row()
            .key("compose-from-pick")
            .role("button")
            .label(format!("From {current}"))
            // Out of the Tab order, so its key is said: ⌥⌘F (the shortcuts sheet's From).
            .shortcut_hint(if crate::keys::mac() { "⌥⌘F" } else { "Ctrl+Alt+F" })
            .expanded(c.from_open)
            .h(30.0)
            .px(8.0)
            .ml(-8.0)
            .gap(6.0)
            .center_y()
            .radius(7.0)
            // Out of the Tab order, as Cc Bcc is (W6: Tab from To landed here, not on Subject, as
            // Superhuman's To, Subject, message); its keys and a press reach it, and a screen
            // reader finds it.
            .tab_index(-1)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
            // On To's line: "from" before it. On its own, its label says that.
            .children(beside.then(|| text("from").font(ty::UI).color(i.faint).a11y_hidden()))
            .child(text(shown).font(ty::UI).color(i.muted).truncate().shrink().a11y_hidden())
            .child(icon(&icons::CHEVRON_DOWN, 12.0).color(i.faint).a11y_hidden())
            .on_press_tx(|s: &mut S, tx: &mut Tx| toggle_from(s, tx))
            // Down or Up opens it too, as on a Mac pop-up button.
            .on_key(|s: &mut S, k: &KeyEvent, tx: &mut Tx| {
                if matches!(k.key, RKey::Down | RKey::Up) && !k.mods.cmd && !k.mods.alt && !k.mods.ctrl && !s.composer().from_open {
                    toggle_from(s, tx);
                    return true;
                }
                false
            });
        // Room for an address whole (108, O17). On its own line its words stand under To's.
        let button = if beside { button.ml(0.0).max_w(FROM_MOST) } else { button };
        pick = Some(k.interactive(button.min_w(0.0).shrink()));
    }
    // From only when there's a choice (Superhuman's way; round 12's fixed "From" line said
    // what couldn't be changed), always at the end of To's line: on an empty Bcc row it read as
    // a Bcc (95).
    let (pick_inline, pick_below) = if beside { (pick, None) } else { (None, pick) };
    let trailing = |more: Option<El>, from: Option<El>| -> Option<El> {
        match (more, from) {
            (None, None) => None,
            (more, from) => Some(row().gap(4.0).center_y().min_w(0.0).shrink().children(from).children(more)),
        }
    };
    let card = d.thread.is_some() && !mail.composing_new();
    let mut fields = col().key("compose-fields").w_full();
    // A reply's rows, opened from its "Reply to" line: a chevron at To's end folds them back.
    // A forward's To row carries a right-aligned chevron: down when title is hidden, up when open
    // or when an edited title stays visible.
    let reply = matches!(d.mode, Mode::Reply | Mode::ReplyAll) && d.thread.is_some() && !f.to.is_empty();
    let fold = if reply && c.recipients_open {
        Some(collapse_button::<S>(k))
    } else if fwd {
        if c.recipients_open || fwd_subj {
            Some(forward_collapse_button::<S>(k))
        } else {
            Some(forward_expand_button::<S>(k))
        }
    } else {
        None
    };
    let trailing = |more: Option<El>, from: Option<El>| -> Option<El> {
        match (trailing(more, from), fold.clone()) {
            (None, None) => None,
            (t, f) => Some(row().gap(4.0).center_y().min_w(0.0).shrink().children(t).children(f)),
        }
    };
    if let Some(line) = &line {
        fields = fields.child(to_row::<S>(k, mail, c, d, line, trailing(more, pick_inline)));
        if c.to_open && line.lines.len() > 1 {
            fields = fields.child(to_list::<S>(k, mail, c, d, line));
        }
        if to_cc {
            let ask_bcc = (!to_bcc).then(|| quiet_add("compose-show-bcc", "Bcc", "Add Bcc", crate::words::bcc_key_hint(), Field::Bcc));
            fields = fields.child(inset_rule()).child(recipients::<S>(k, mail, c, Field::Cc, "Cc", ask_bcc, !card));
        }
        if to_bcc {
            fields = fields.child(inset_rule()).child(recipients::<S>(k, mail, c, Field::Bcc, "Bcc", None, !card));
        }
    } else if recipients_folded(c) {
        // A reply: "Reply to …" on one line, a press (or ⇧⌘O, or Tab to it and Return) opens
        // the rows. From stays at its end; Cc and Bcc come with the rows.
        fields = fields.child(recipients_line::<S>(k, mail, d, pick_inline));
        let out = left_out(mail, d);
        if out.iter().any(|l| !l.is_empty()) {
            fields = fields.child(left_out_line::<S>(k, out));
        }
    } else if fwd {
        // Forward: render only active recipient rows, with Option A label-indented hairlines
        // between consecutive rows and none beneath To when it stands alone.
        fields = fields.child(recipients::<S>(k, mail, c, Field::To, "To", trailing(more, pick_inline), !card));
        if fwd_cc {
            let ask_bcc = (!fwd_bcc).then(|| quiet_add("compose-show-bcc", "Bcc", "Add Bcc", crate::words::bcc_key_hint(), Field::Bcc));
            fields = fields.child(inset_rule()).child(recipients::<S>(k, mail, c, Field::Cc, "Cc", ask_bcc, !card));
        }
        if fwd_bcc {
            fields = fields.child(inset_rule()).child(recipients::<S>(k, mail, c, Field::Bcc, "Bcc", None, !card));
        }
    } else if f.show_cc {
        // Bcc on its own row once asked for (or holding someone); beside a Cc a reply all
        // brought, a quiet "Bcc" at the end of Cc's row asks for it (out of the Tab order, as
        // Cc Bcc is; ⌥⌘B too).
        let bcc = bcc_shown(d);
        let ask_bcc = (!bcc).then(|| quiet_add("compose-show-bcc", "Bcc", "Add Bcc", crate::words::bcc_key_hint(), Field::Bcc));
        fields = fields
            .child(recipients::<S>(k, mail, c, Field::To, "To", trailing(more, pick_inline), !card))
            .child(inset_rule())
            .child(recipients::<S>(k, mail, c, Field::Cc, "Cc", ask_bcc, !card));
        if bcc {
            fields = fields.child(inset_rule()).child(recipients::<S>(k, mail, c, Field::Bcc, "Bcc", None, !card));
        }
    } else {
        fields = fields.child(recipients::<S>(k, mail, c, Field::To, "To", trailing(more, pick_inline), !card));
    }
    if let Some(b) = pick_below {
        let h = row_h();
        fields = fields.children((!recipients_folded(c)).then(inset_rule)).child(
            row()
                .key("compose-from-row")
                .role("presentation")
                .w_full()
                .min_h(h)
                .gap(8.0)
                .center_y()
                .child(row().h(h).w(LABEL_W).min_w(LABEL_W).center_y().child(text("From").font(ty::UI).color(i.muted)).a11y_hidden())
                .child(row().grow(1.0).min_w(0.0).child(b)),
        );
    }
    // From an address it can't send from (not verified, or gone from the account): said here,
    // with the address as it is; never swapped for another without a word (round 16).
    if let Some(why) = crate::compose::unusable(mail.directory(), &d.account, &f.from) {
        fields = fields.child(row().key("compose-from-unusable").role("status").label(crate::words::unusable_line(&f.from, why)).w_full().pl(LABEL_W).pb(8.0).child(text(crate::words::unusable_line(&f.from, why)).font(ty::UI).color(k.c.danger.fg).wrap().w_full()));
    }
    if crate::compose::rewritten(mail.directory()).iter().any(|(a, v, _)| *a == d.account && v.eq_ignore_ascii_case(&f.from)) {
        let line = crate::words::FROM_REWRITTEN_BEFORE;
        fields = fields.child(row().key("compose-from-rewritten").role("status").label(line).w_full().pl(LABEL_W).pb(8.0).child(text(line).font(ty::UI).color(i.muted).wrap().w_full().a11y_hidden()));
    }
    if crate::compose::refused_before(mail.directory(), &d.account, &f.from) {
        let line = crate::words::FROM_REFUSED_BEFORE;
        fields = fields.child(row().key("compose-from-refused").role("status").label(line).w_full().pl(LABEL_W).pb(8.0).child(text(line).font(ty::UI).color(i.muted).wrap().w_full().a11y_hidden()));
    }
    if senders.len() > 1 {
        if c.from_open {
            // A list the arrows and type-ahead move through; Return or Space picks; Escape closes
            // it alone and gives the keys back to the From button.
            // Letters typed move to the address whose leading part (its domain when the part before
            // the @ is shared) starts so: "post" finds postbox.example among six jordan@ addresses.
            let choices: Vec<(String, String)> = senders.iter().map(|(account, address, label)| (crate::compose::list_label(mail.directory(), account, address, label).0.to_lowercase(), address.clone())).collect();
            let mut list = col().key("from-choices").role("listbox").label("From").focus_group().pl(LABEL_W).pb(8.0).gap(2.0).on_key(move |s: &mut S, k: &KeyEvent, tx: &mut Tx| {
                if k.key == RKey::Escape {
                    s.compose_from_open();
                    move_keys(s, tx, "compose-from-pick".to_owned());
                    return true;
                }
                if let RKey::Text(t) = &k.key
                    && !k.mods.cmd && !k.mods.ctrl && !k.mods.alt
                    && t.chars().all(|ch| !ch.is_whitespace())
                {
                    let typed = s.compose_from_typed(t);
                    let hit = choices.iter().find(|(lead, _)| lead.starts_with(&typed)).or_else(|| choices.iter().find(|(_, a)| a.to_lowercase().starts_with(&typed)));
                    if let Some((_, address)) = hit {
                        tx.focus(format!("compose-from-{address}"), true);
                    }
                    return true;
                }
                false
            });
            // Each account's addresses together under its name, when there's more than one (113).
            let grouped = senders.iter().any(|(a, _, _)| *a != senders[0].0);
            let unusable = crate::compose::unusable_senders(mail.directory(), d);
            // Addresses it can't send from yet: shown in their account's group, with why, never
            // chosen (round 16).
            let unusable_rows = |account: &str| -> Vec<El> {
                unusable.iter().filter(|(a, _, _)| a == account).map(|(_, address, why)| {
                    let reason = crate::words::unusable_short(why);
                    row().key(format!("compose-from-unusable-{address}")).role("option").label(format!("{address}, {reason}")).disabled(true).h(32.0).px(10.0).gap(12.0).center_y().child(text(address.clone()).font(ty::UI).color(i.faint).truncate().shrink().a11y_hidden()).child(text(reason).font(ty::META).color(i.faint).a11y_hidden())
                }).collect()
            };
            let mut last: Option<String> = None;
            for (account, address, label) in senders {
                if last.as_deref().is_some_and(|l| l != account) {
                    list = list.children(unusable_rows(last.as_deref().unwrap_or_default()));
                }
                if grouped && last.as_deref() != Some(account.as_str()) {
                    let name = crate::compose::account_name(mail.directory(), &account);
                    list = list.child(row().key(format!("from-group-{account}")).role("heading").label(name.clone()).h(24.0).px(10.0).pt(if last.is_some() { 6.0 } else { 0.0 }).center_y().child(text(name).font(ty::META).color(i.faint).truncate().a11y_hidden()));
                }
                last = Some(account.clone());
                let on = account == d.account && address.eq_ignore_ascii_case(&f.from);
                let (lead, whole) = crate::compose::list_label(mail.directory(), &account, &address, &label);
                let refused = crate::compose::refused_before(mail.directory(), &account, &address).then_some(crate::words::FROM_REFUSED_SHORT);
                let choice = row()
                    .key(format!("compose-from-{address}"))
                    .role("option")
                    .label([Some(lead.as_str()), whole.as_deref(), refused].into_iter().flatten().collect::<Vec<_>>().join(", "))
                    .checked(on)
                    .focusable(true)
                    .focus_selected(on)
                    .focus_ring(2.0, 0.0, i.accent)
                    .h(32.0)
                    .px(10.0)
                    .center_y()
                    .radius(8.0)
                    .fill(if on { i.selection } else { rune::Color::TRANSPARENT })
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
                    .gap(12.0)
                    .child(text(lead).font(ty::UI).color(if on { i.text } else { i.muted }).a11y_hidden())
                    .children(whole.map(|w| text(w).font(ty::UI).color(i.faint).truncate().shrink().a11y_hidden()))
                    .children(refused.map(|w| text(w).font(ty::UI).color(i.faint).a11y_hidden()))
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                        s.compose_from(account.clone(), address.clone());
                        // The keys go back to the From button, as on a pop-up button, even when
                        // the draft moved to another account and opened again.
                        for f in FIELDS {
                            s.compose_edit(f).focused = false;
                        }
                        move_keys(s, tx, "compose-from-pick".to_owned());
                    });
                list = list.child(k.interactive(choice));
            }
            if let Some(l) = last.as_deref() {
                list = list.children(unusable_rows(l));
            }
            fields = fields.child(list);
        }
    }
    // Spelling is marked in what the person writes (71): the message, and a subject once it isn't
    // what was filled in ("Fwd: …"); never in addresses or the quoted original. The fields' menu
    // turns it off and on.
    let spell = mail.settings().spellcheck;
    // An opened reply says the subject it goes with ("Re: …"): it keeps its conversation's.
    if reply && (if line.is_some() { c.recipients_open } else { !recipients_folded(c) }) && !f.subject.trim().is_empty() {
        fields = fields
            .child(inset_rule())
            .child(row().key("compose-reply-subject").w_full().pt(if short { 4.0 } else { 8.0 }).child(text(f.subject.clone()).font(weight(ty::ROW, 600.0)).color(i.text).truncate().role("heading").label(format!("Subject: {}", f.subject))));
    }
    // A new message and an expanded (or edited-title) forward name their subject; a reply keeps its conversation's.
    if d.mode == Mode::New || (fwd && fwd_subj) {
        // As tall as its row, so the field's bounds are the row's.
        let subject = rune::text_input(&c.subject, SUBJECT)
            .key("compose-field-subject")
            .single_line()
            .py(if short { 4.0 } else { 9.0 })
            .grow(1.0)
            // A long subject scrolls inside the field rather than pushing past the composer.
            .min_w(0.0)
            .shrink()
            .color(i.text)
            .placeholder("Subject", i.faint)
            .caret(i.text, k.selection())
            .label("Subject")
            .spellcheck(spell && c.subject.text != f.given_subject)
            .on_edit(|s: &mut S| s.compose_edit(Field::Subject))
            .on_input_change(|s: &mut S, tx: &mut Tx| s.compose_edited(Field::Subject, tx))
            .on_input_key(keys::<S>(Field::Subject))
            .on_input_paste(subject_paste::<S>)
            .invalid(c.note.as_ref().is_some_and(|(at, _)| *at == Field::Subject))
            // An Arabic or Hebrew subject reads right to left (one line: its first strong letter).
            .dir_by_paragraph();
        fields = fields
            .child(inset_rule())
            .child(row().key("compose-subject").role("presentation").w_full().pt(if short { 2.0 } else { 4.0 }).child(subject))
            // Why it can't go as it is, under it, as under To.
            .children(c.note.as_ref().filter(|(at, _)| *at == Field::Subject).map(|(_, why)| {
                row().key("compose-note-Subject").w_full().pb(8.0).child(text(why.clone()).font(ty::UI).color(k.c.danger.fg).wrap().w_full().min_w(0.0))
            }));
    }
    let body = rune::text_input(&c.body, look.body)
        .key(BODY_KEY)
        .w_full()
        .color(i.body)
        .placeholder(match d.mode { Mode::New => "Write your message", Mode::Forward => "Add note…", Mode::Reply | Mode::ReplyAll => "Write your reply" }, i.faint)
        // The signature put there for them reads as the app's, in the secondary tone, until
        // they change it; then it's their words like the rest (86). It stays plain text in the
        // field, edited as any other line.
        .spans(signature_tone(&c.body.text, &f.signature, i.muted))
        .caret(i.text, k.selection())
        .label("Message")
        // Nothing typed yet, only the signature put there for them: nothing of theirs to mark.
        .spellcheck(spell && !c.body.text.strip_suffix(f.signature.as_str()).filter(|_| !f.signature.is_empty()).unwrap_or(&c.body.text).trim().is_empty())
        .on_edit(|s: &mut S| s.compose_edit(Field::Body))
        .on_input_change(|s: &mut S, tx: &mut Tx| s.compose_edited(Field::Body, tx))
        .on_input_key(keys::<S>(Field::Body))
        // Return breaks the line, as in any mail composer (Rune's multi-line field submits on it).
        .on_submit(new_line::<S>(Field::Body))
        // Formatted text pastes as its words (the field keeps none of the formatting); a file or
        // an image says, in one line, what can't be done yet.
        .on_input_paste(|s: &mut S, content: &rune::ClipboardContent, tx: &mut Tx| {
            attachment_paste(s, content, tx)
        })
        // Each paragraph in its own direction, as the system's text fields do: a reply written
        // in Arabic or Hebrew lines up on the right, a Latin line under it on the left.
        .dir_by_paragraph();
    // The message grows with its text, with no viewport of its own: the reader (or the new
    // message's page) scrolls to follow the caret, as a browser does for a growing textarea.
    // An inline reply starts compact (~1.5 lines) so there isn't excess void above the quote
    // toggle; a new message keeps its taller page room.
    let body_min_h = if card {
        (if short { 2.0 } else { 1.5 }) * look.body.line_px()
    } else {
        (if short { 5 } else { min_lines.max(3) }) as f32 * look.body.line_px()
    };
    let mut writing = col()
        .key("compose-writing")
        .w_full()
        .gap(if card { 8.0 } else { 14.0 })
        .pt(if short { 6.0 } else if card { 10.0 } else { 14.0 })
        .child(body.min_h(body_min_h).animate_edit_layout());
    // In a short window the files are one line beside Send ("3 files") until it's pressed (73).
    let files_folded = short && !f.attachments.is_empty() && !c.files_all;
    if !f.attachments.is_empty() && !files_folded {
        writing = writing.child(files_list::<S>(k, mail, c, d));
    }
    // A forward begun before its message's parts were known: its files are on their way (4W4).
    if c.files_wait.is_some() {
        writing = writing.child(row().key("compose-files-wait").w_full().h(36.0).center_y().child(text("Getting the files from the forwarded message…").font(ty::UI).color(i.muted).role("status")));
    }
    // Forwards show an embedded preview card; Replies show a persistent `[•••]` / `[••• ⌃]` toggle
    // with an editable quoted block and a quiet Reset button whenever modified (with full ⌘Z undo).
    if !c.quote.text.is_empty() || !f.given_quote.is_empty() {
        let open = f.show_quote;
        let live_quote = &c.quote.text;
        let orig_quote = if !f.given_quote.is_empty() { &f.given_quote } else { &f.quote };
        let edited = !orig_quote.is_empty() && live_quote != orig_quote;
        // Said to whoever sends it too, not only at the foot of what they send.
        if fwd && live_quote.trim_end().ends_with(inbox_api::TOO_LONG) {
            writing = writing.child(text(crate::words::FORWARD_TOO_LONG).key("compose-too-long").font(ty::META).color(i.muted).role("status").wrap().w_full().py(6.0));
        }
        if fwd {
            let (who, snippet) = {
                let (w, sn) = forwarded_summary(live_quote);
                if w == "Forwarded message" && !orig_quote.is_empty() {
                    let (ow, _) = forwarded_summary(orig_quote);
                    (ow, sn)
                } else {
                    (w, sn)
                }
            };
            let words = if open { "Hide forwarded message" } else { "Show forwarded message" };
            let (card_fill, card_edge, card_hov) = if k.dark {
                (rune::oklcha(1.0, 0.0, 0.0, 0.038), rune::oklcha(1.0, 0.0, 0.0, 0.065), rune::oklcha(1.0, 0.0, 0.0, 0.065))
            } else {
                (rune::Color::WHITE.alpha(0.65), i.rule, rune::Color::WHITE.alpha(0.85))
            };
            let chev = if open { &rune_kit::glyphs::CHEVRON_UP } else { &icons::CHEVRON_DOWN };
            if open {
                let quote = rune::text_input(&c.quote, look.body)
                    .key("compose-quote")
                    .w_full()
                    .color(i.muted)
                    .caret(i.text, k.selection())
                    .label("Forwarded message")
                    .spellcheck(false)
                    .on_edit(|s: &mut S| s.compose_edit(Field::Quote))
                    .on_input_change(|s: &mut S, tx: &mut Tx| s.compose_edited(Field::Quote, tx))
                    .on_input_key(keys::<S>(Field::Quote))
                    .on_submit(new_line::<S>(Field::Quote))
                    .on_input_paste(attachment_paste::<S>)
                    .dir_by_paragraph();
                let toggle_lead = row()
                    .key("compose-quote-toggle")
                    .role("button")
                    .label(words)
                    .expanded(true)
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .px(14.0)
                    .py(14.0)
                    .radius(8.0)
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .cursor(rune::Cursor::Pointer)
                    .child(icon(&crate::parts::thread::FORWARD, 15.0).color(i.faint).a11y_hidden())
                    .child(text(who).font(weight(ty::UI, 600.0)).color(i.muted).truncate().shrink().min_w(0.0).a11y_hidden())
                    .on_press_tx(|s: &mut S, tx: &mut Tx| {
                        s.compose_toggle(false);
                        tx.scroll_into_view(AREA_KEY);
                    });
                let reset_btn = edited.then(|| {
                    let original = orig_quote.clone();
                    k.interactive(
                        row()
                            .key("compose-quote-reset")
                            .role("button")
                            .label("Reset forwarded message")
                            .h(28.0)
                            .px(8.0)
                            .gap(5.0)
                            .center_y()
                            .radius(7.0)
                            .focusable(true)
                            .focus_ring(2.0, 1.0, i.accent)
                            .hover(i.hover)
                            .press(i.pressed)
                            .hover_group()
                            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                            .cursor(rune::Cursor::Pointer)
                            .child(icon(&icons::RETRY, 14.0).color(i.muted).group_color(i.text).a11y_hidden())
                            .child(text("Reset").font(ty::UI).color(i.muted).group_color(i.text).a11y_hidden())
                            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                                // Select-all + insert pushes onto TextEdit's undo stack so ⌘Z can
                                // undo even a Reset if clicked by accident.
                                let edit = s.compose_edit(Field::Quote);
                                let len = edit.text.len();
                                edit.set_selection(0, len);
                                edit.insert(&original);
                                edit.set_selection(0, 0);
                                s.compose_edited(Field::Quote, tx);
                                focus_field(s, Field::Quote);
                                tx.focus("compose-quote".to_owned(), true);
                            }),
                    )
                });
                let collapse_chev = row()
                    .key("compose-quote-chev")
                    .role("button")
                    .label(words)
                    .help(words)
                    .expanded(true)
                    .size(28.0, 28.0)
                    .mr(8.0)
                    .center()
                    .radius(7.0)
                    .tab_index(-1)
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .hover_group()
                    .cursor(rune::Cursor::Pointer)
                    .child(icon(chev, 15.0).color(i.faint).group_color(i.text).a11y_hidden())
                    .on_press_tx(|s: &mut S, tx: &mut Tx| {
                        s.compose_toggle(false);
                        tx.scroll_into_view(AREA_KEY);
                    });
                let header_bar = row()
                    .w_full()
                    .gap(4.0)
                    .center_y()
                    .child(toggle_lead)
                    .children(reset_btn)
                    .child(collapse_chev);
                let embed = col()
                    .key("compose-quote-card")
                    .w_full()
                    .radius(8.0)
                    .fill(card_fill)
                    .border(1.0, card_edge)
                    .child(header_bar)
                    .child(el().w_full().h(1.0).fill(card_edge).a11y_hidden())
                    .child(col().w_full().px(14.0).py(14.0).child(quote.min_h(3.0 * look.body.line_px()).animate_edit_layout()));
                writing = writing.child(embed);
            } else {
                let head = row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&crate::parts::thread::FORWARD, 15.0).color(i.faint).a11y_hidden())
                    .child(text(who).font(weight(ty::UI, 600.0)).color(i.muted).truncate().shrink().min_w(0.0).a11y_hidden())
                    .child(el().grow(1.0).min_w(6.0).a11y_hidden())
                    .child(icon(chev, 15.0).color(i.faint).a11y_hidden());
                let preview_line = if !snippet.is_empty() {
                    Some(text(snippet).font(look.body).color(i.faint).wrap().w_full().a11y_hidden())
                } else if edited {
                    Some(text("Cleared — click to restore").font(look.body).color(i.faint).a11y_hidden())
                } else {
                    None
                };
                let embed = k.interactive(
                    col()
                        .key("compose-quote-toggle")
                        .role("button")
                        .label(words)
                        .expanded(false)
                        .w_full()
                        .px(14.0)
                        .py(14.0)
                        .gap(5.0)
                        .radius(8.0)
                        .fill(card_fill)
                        .border(1.0, card_edge)
                        .hover(card_hov)
                        .focusable(true)
                        .focus_ring(2.0, 1.0, i.accent)
                        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                        .cursor(rune::Cursor::Pointer)
                        .child(head)
                        .children(preview_line)
                        .on_press_tx(|s: &mut S, tx: &mut Tx| {
                            s.compose_toggle(false);
                            tx.scroll_into_view(AREA_KEY);
                        }),
                );
                writing = writing.child(embed);
            }
        } else {
            // Reply: quiet `•••` when closed (no background or chevron), expanding in place to
            // `[••• ⌃]` at the exact same position and height so clicking again always closes it.
            // When open and modified, a quiet `↺ Reset` button appears beside it.
            let words = if open { "Hide quoted text" } else { "Show quoted text" };
            let toggle_el = row()
                .key("compose-quote-toggle")
                .role("button")
                .label(words)
                .help(words)
                .expanded(open)
                .h(24.0)
                .px(8.0)
                .gap(4.0)
                .center_y()
                .radius(6.0)
                .press(i.pressed)
                .hover_group()
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(icon(&crate::parts::thread::MORE, 14.0).color(if open { i.text } else { i.faint }).group_color(i.text).a11y_hidden())
                .children(open.then(|| icon(&rune_kit::glyphs::CHEVRON_UP, 10.5).color(i.muted).group_color(i.text).a11y_hidden()))
                .on_press_tx(|s: &mut S, tx: &mut Tx| {
                    s.compose_toggle(false);
                    tx.scroll_into_view(AREA_KEY);
                });
            let toggle_el = if open { toggle_el.fill(i.selected).hover(i.list_cursor) } else { toggle_el.hover(i.chip) };
            let toggle = k.interactive(toggle_el);
            let reset_btn = (open && edited).then(|| {
                let original = orig_quote.clone();
                k.interactive(
                    row()
                        .key("compose-quote-reset")
                        .role("button")
                        .label("Reset quoted text")
                        .h(24.0)
                        .px(7.0)
                        .gap(4.0)
                        .center_y()
                        .radius(6.0)
                        .focusable(true)
                        .focus_ring(2.0, 1.0, i.accent)
                        .hover(i.hover)
                        .press(i.pressed)
                        .hover_group()
                        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                        .cursor(rune::Cursor::Pointer)
                        .child(icon(&icons::RETRY, 12.0).color(i.muted).group_color(i.text).a11y_hidden())
                        .child(text("Reset").font(ty::META).color(i.muted).group_color(i.text).a11y_hidden())
                        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                            let edit = s.compose_edit(Field::Quote);
                            let len = edit.text.len();
                            edit.set_selection(0, len);
                            edit.insert(&original);
                            edit.set_selection(0, 0);
                            s.compose_edited(Field::Quote, tx);
                            if open {
                                focus_field(s, Field::Quote);
                                tx.focus("compose-quote".to_owned(), true);
                            }
                        }),
                )
            });
            let bar = row()
                .w_full()
                // Its dots on the words' own edge.
                .ml(-8.0)
                .gap(6.0)
                .center_y()
                .child(toggle)
                .children(reset_btn);
            writing = writing.child(bar);
            if open {
                let quote_font = if look.body.size < theme::reading::BODY.size { theme::reading::QUOTE_NARROW } else { theme::reading::QUOTE };
                let quote = rune::text_input(&c.quote, quote_font)
                    .key("compose-quote")
                    .w_full()
                    .color(i.muted)
                    .caret(i.text, k.selection())
                    .label("Quoted text")
                    .spellcheck(false)
                    .on_edit(|s: &mut S| s.compose_edit(Field::Quote))
                    .on_input_change(|s: &mut S, tx: &mut Tx| s.compose_edited(Field::Quote, tx))
                    .on_input_key(keys::<S>(Field::Quote))
                    .on_submit(new_line::<S>(Field::Quote))
                    .on_input_paste(attachment_paste::<S>)
                    .dir_by_paragraph();
                writing = writing.child(
                    row()
                        .w_full()
                        .child(el().w(2.0).h_full().fill(i.rule).mr(12.0).a11y_hidden())
                        .child(col().grow(1.0).min_w(0.0).child(quote.min_h(3.0 * quote_font.line_px()).animate_edit_layout())),
                );
            }
        }
    }
    // A reply is a card in the conversation's column, under the message it answers: a hairline
    // round it (flat: no shadow, no fill of its own), its words on the messages' text edge, Send
    // at its foot. It is there in the frame it's asked for, as Superhuman's inline reply (no
    // expand), the conversation gliding to show it (`App::glide_to_reply`). A new message has a
    // page of its own and no card.
    let doc = col().key("compose").role("group").label(d.mode.name()).w_full();
    // What the person should know before sending that isn't a problem ("…will go as a new
    // message"): in a short window, once above the fields, not as a second foot under Send.
    // The question before Send is never one of those: it answers the press, so it's by the button.
    let press = Press::of(c, mail.clock());
    let (line_top, line_foot) = match c.line.as_ref() {
        Some(_) if press.asked => (None, None),
        Some((_, false)) if short && c.asked_at.is_none() => (c.line.as_ref(), None),
        other => (None, other),
    };
    // Cap the inline reply/forward writing area so a long draft or expanded quote scrolls inside
    // the sticky compose card instead of covering the conversation above it.
    let writing = if card {
        let cap = (theme::frame::body() * 0.42).max(150.0);
        col()
            .key("compose-writing-scroll")
            .w_full()
            .max_h(cap)
            .scroll(rune::ScrollSpec { stick_bottom: false })
            .child(writing)
    } else {
        writing
    };
    // Cap wrapped recipient/header rows inside an inline reply/forward card so 40+ recipients
    // scroll cleanly without pushing the card off-screen. Mount the suggestion popup on the outer
    // `compose-fields-wrap` (outside `compose-fields-scroll`) and flip it upwards above the fields
    // when room below is short so matches and look-alike warnings are never clipped.
    let card_popup = if card && *mail.overlay() == crate::mail::Overlay::None {
        [(Field::To, "To"), (Field::Cc, "Cc"), (Field::Bcc, "Bcc")]
            .into_iter()
            .find_map(|(fld, lbl)| {
                let found = c.suggestions(fld, mail.people(), mail.doubtful());
                if found.is_empty() {
                    return None;
                }
                let doubt_count = found.iter().filter(|(_, addr)| c.doubt(addr, mail.doubtful()).is_some()).count();
                let open_above = suggestions_open_above(
                    true,
                    FIELDS_RECT.with(rune::Live::get),
                    found.len(),
                    doubt_count,
                    theme::frame::body() + 48.0,
                    theme::frame::safe()[2],
                );
                people_popup::<S>(k, mail, c, fld, lbl, "compose-fields-wrap", open_above)
            })
    } else {
        None
    };
    let fields = if card {
        col()
            .key("compose-fields-scroll")
            .w_full()
            .max_h(116.0)
            .scroll(rune::ScrollSpec { stick_bottom: false })
            .child(fields)
    } else {
        fields
    };
    let fields = FIELDS_RECT.with(|r| {
        col()
            .key("compose-fields-wrap")
            .w_full()
            .child(fields)
            .children(card_popup)
            .drawn_rect_into(r)
    });
    let doc = doc.children(server_bar::<S>(k, mail, c, d)).children(line_top.map(|(line, _)| text(line.clone()).key("compose-line").role("status").font(ty::META).color(i.muted).wrap().w_full().pb(6.0))).child(fields).child(rule()).child(writing);
    // Send stays with the writing, just under it as it grows, and holds to the pane's foot once
    // the message reaches it.
    // Why it didn't send, in full, with Send where the eye already is: the foot holds to the
    // pane's bottom edge, so the line is never below the window. It wraps under the buttons
    // rather than being cut short.
    let line = line_foot.map(|(line, problem)| text(line.clone()).key("compose-line").role(if *problem { "alert" } else { "status" }).font(ty::UI).color(if *problem { k.c.danger.fg } else { i.muted }).wrap().w_full());
    let line = if press.asked { Some(question(k, press.later, &c.asked_checks)) } else { line };
    // Where the words are kept, quietly, once they've been saved (6W9): "Saved on this Mac"
    // until the account's server has them. Not in a short window, where the foot is full.
    // Files dragged over it: what letting go does, in its place.
    let saved_word = if c.drop_over {
        Some(text("Drop to attach").key("compose-drop").font(ty::META).color(i.text).mr(8.0))
    } else {
        (d.engine && !short && d.revision > 0 && !d.is_empty()).then(|| text(crate::words::draft_saved(crate::compose::on_server(d), c.saved_on.as_deref())).key("compose-saved").font(ty::META).color(i.faint).mr(8.0))
    };
    // On a phone the buttons fill their line: it goes over them.
    let (saved_over, saved_word) = if theme::frame::phone() { (saved_word, None) } else { (None, saved_word) };
    // A reply stands in the thread's well (thread.rs): its parts show the well through them; a new
    // message keeps the page's ground.
    // A new message's card: the same quiet tone as a conversation's message cards.
    let ground = if mail.composing_new() { crate::parts::thread::card_ink(k.dark) } else { rune::Color::TRANSPARENT };
    let others = {
        let saying = if c.drop_over { "Drop to attach".to_owned() } else { crate::words::draft_saved(crate::compose::on_server(d), c.saved_on.as_deref()) };
        let saved = saved_word.as_ref().map_or(0.0, |_| rune::text::measure(&saying, &[], ty::META, None).0 + 14.0);
        // Send later's button, and the folded files' count ("12 files").
        saved + if d.engine { 38.0 } else { 0.0 } + if files_folded { 90.0 } else { 0.0 }
    };
    let foot_room = crate::parts::thread::card_inner_width(look, crate::parts::thread::pane());
    let fit = foot_fit(foot_room, d.mode, press, others);
    let whole_alone = foot_fit_whole_alone(foot_room, d.mode, press, others);
    let foot = col()
        .key("compose-foot")
        .w_full()
        .pt(if short { 6.0 } else if card { 8.0 } else { 12.0 })
        // 16 under the buttons in a card (with the well's 4, 20: the sides' inset).
        .pb(if short { 6.0 } else if card { 16.0 } else { 12.0 })
        .gap(8.0)
        .fill(ground)
        .children((d.engine && c.later_open).then(|| later_row::<S>(k, mail, c)))
        .children(crate::parts::write::line::<S>(k, mail, c))
        .children(mail.writes_with_ai().then(|| ai_draft_line::<S>(k, mail, c)).flatten())
        .children(crate::parts::snippets::offer::<S>(k, mail, c))
        .children(saved_over)
        // The tools quiet on the left (Attach, Send later where the account can hold one, the
        // quoted text's toggle, a follow-up), then Discard as words and Send, the one solid
        // control, with its keys, at the right.
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(attach_button::<S>(k).ml(-8.0))
                .children(d.engine.then(|| later_button::<S>(k, c.later_open)))
                // Only with an AI to write them: without one the button leads nowhere (⌘J says how to
                // set one up).
                .children(mail.writes_with_ai().then(|| write_from_notes_controls::<S>(k, mail, c, fit, whole_alone)))
                .children(crate::parts::followup::compose_word::<S>(k, mail, c))
                // One group at the line's end, so Send keeps its place at the right at every width,
                // even where something here (a follow-up's words) still wraps.
                .child(
                    row()
                        .key("compose-foot-end")
                        .grow(1.0)
                        .gap(6.0)
                        .center_y()
                        .justify_end()
                        .children(saved_word)
                        .children(files_folded.then(|| files_line::<S>(k, f.attachments.len())))
                        .child(discard_button::<S>(k))
                        .child(send_button::<S>(k, d.mode, press).ml(6.0)),
                ),
        )
        .children(line);
    // Held to the pane's foot on a new-message page once the message reaches it. For an inline
    // reply/forward card, the whole card itself sticks to the viewport's bottom (`thread.rs`) with
    // `writing` capped above `foot`, so `foot` stays visible without nested sticky.
    let foot = if mail.composing_new() {
        let foot = col().key("compose-foot-ground").w_full().fill(i.page).child(foot);
        if c.gliding() { foot } else { foot.sticky_bottom(0.0) }
    } else if card || c.gliding() {
        foot
    } else {
        foot.sticky_bottom(0.0)
    };
    // The composer's end, below the foot: brought into view while writing at the message's end,
    // so the last line shows above the foot held at the pane's edge.
    let end = el().key(END_KEY).w_full().h(0.0).a11y_hidden();
    // A new message's card is a little over half the window to start, Send at its foot inside it
    // (O16: Send sat at the window's foot, far under the message's first lines), growing with the
    // words; a reply is as tall as its words, a short window's too (B1), under the message it
    // answers.
    let room = if d.thread.is_none() || mail.composing_new() { (theme::frame::body() * NEW_TALL).min(page_room(mail) - if short { 0.0 } else { NEW_TITLE }).max(0.0) } else { 0.0 };
    // Where the caret is, with the foot's height under it: what a phone's keyboard coming up
    // brings into view.
    let area = c.drawn.get();
    let caret = theme::frame::caret().map(|at| el().key(CARET_KEY).absolute(0.0, at[1] - area[1]).w(1.0).h(at[3] + 104.0).a11y_hidden());
    // Filling a page (a new message): the room between the message and
    // Send puts the caret in the message.
    let filler = (room > 0.0).then(|| el().grow(1.0).cursor(rune::Cursor::Text).on_press_tx(|s: &mut S, _tx: &mut Tx| s.compose_edit(Field::Body).focused = true).a11y_hidden());
    let mut writing_area = col()
        .key(CARD_KEY)
        .gap(if card { 6.0 } else { 10.0 })
        .grow(if room > 0.0 { 1.0 } else { 0.0 })
        .child(doc)
        .children(filler)
        .child(foot)
        // Files dragged from Finder anywhere over it are attached; while they're over it, its
        // edge and its foot say so.
        .on_drop_hover(|s: &mut S, over: bool, _tx: &mut Tx| {
            let c = s.compose_mut();
            if c.drop_over != over {
                c.drop_over = over;
                c.revision += 1;
            }
        })
        .on_drop_files(|s: &mut S, files: &[std::path::PathBuf], tx: &mut Tx| {
            s.compose_mut().drop_over = false;
            s.compose_attach(files, tx)
        });
    if card || mail.composing_new() {
        // Its slot is a message's (`thread::card_slot`): the same width as the messages above it,
        // on the page as they are (no card, edge or corners), its words on their text edge (O15).
        // A new message's too, under its title (O16). Files dragged over it outline it.
        writing_area = writing_area
            .w_full()
            .px(crate::parts::thread::card_slot(look).1)
            .pt(if short || card { 6.0 } else { 8.0 })
            .pb(if card { 0.0 } else { 4.0 })
            .mt(if card { 0.0 } else { 4.0 })
            .fill(ground);
        // A new message on a card, as a conversation's messages are (Cards); a reply in its well.
        if mail.composing_new() {
            writing_area = writing_area.radius(12.0).pt(14.0).pb(6.0);
        }
        if c.drop_over {
            writing_area = writing_area.radius(12.0).border(1.5, i.accent);
        }
    } else {
        writing_area = writing_area.w_full();
    }
    col().key(AREA_KEY).w_full().min_h(room).child(writing_area).child(end).children(caret).drawn_rect_into(&c.drawn).on_key(cycle::<S>).on_spellcheck(spell, |s: &mut S, on: bool, tx: &mut Tx| s.send(Event::SetSpellcheck(on), tx))
}

/// The reply's card.
pub const CARD_KEY: &str = "compose-card";

/// How fast a sent reply's words travel from the card to their place in the conversation
/// (`Tx::launch`): Superhuman's draft becomes its sent card in about 125 ms; everything else
/// about opening, closing and sending a reply lands in the first frame.
pub const LAUNCH: rune::Spring = rune::Spring::new(0.15, 0.0);

/// Where the account has this draft, when something happened to it elsewhere (round 8's draft
/// sync): changed on another device (both kept; neither choice loses a word), deleted there, or
/// sent from there while it was open here (it can't be sent again). One line, above the fields.
fn server_bar<S: Host>(k: &Kit, mail: &Mail, c: &crate::compose::Composer, d: &crate::compose::Draft) -> Option<El> {
    use inbox_api::DraftServer as Ds;
    let i = theme::ink(k.dark);
    let (words, buttons): (String, Vec<El>) = if let Some(sending) = c.outbox.sending_elsewhere(&d.id) {
        let line = match sending {
            crate::compose::ElsewhereSend::Sending => crate::words::DRAFT_SENDING_ELSEWHERE.to_owned(),
            crate::compose::ElsewhereSend::Scheduled { due_ms } => crate::words::draft_scheduled_elsewhere(&mail.clock().when(*due_ms)),
            crate::compose::ElsewhereSend::Maybe => crate::words::MAY_HAVE_GONE.to_owned(),
            crate::compose::ElsewhereSend::Gone => crate::words::DRAFT_ALREADY_SENT_ELSEWHERE.to_owned(),
        };
        (line, vec![])
    } else {
        match &d.server {
            Ds::Conflict { .. } => (
                crate::words::DRAFT_CHANGED_ELSEWHERE.to_owned(),
                vec![
                    small_button::<S>(k, "draft-keep-this", "Keep this one", |s: &mut S, _| s.compose_keep_this()),
                    small_button::<S>(k, "draft-open-other", "Open the other", |s: &mut S, tx| s.compose_open_other(tx)),
                ],
            ),
            Ds::DeletedElsewhere => ((if d.went { crate::words::MAY_HAVE_GONE } else { crate::words::DRAFT_DELETED_ELSEWHERE }).to_owned(), vec![small_button::<S>(k, "draft-keep-it", "Keep it", |s: &mut S, _| s.compose_keep_this())]),
            Ds::SentElsewhere => (crate::words::DRAFT_SENT_ELSEWHERE.to_owned(), vec![]),
            _ if d.went => (crate::words::MAY_HAVE_GONE.to_owned(), vec![]),
            _ => return None,
        }
    };
    Some(
        row()
            .key("compose-server")
            .role("status")
            .label(words.clone())
            .w_full()
            .min_h(40.0)
            .py(6.0)
            .gap(10.0)
            .center_y()
            .flex_wrap()
            .child(text(words).font(weight(ty::UI, 560.0)).color(i.text).wrap().shrink().min_w(0.0).a11y_hidden())
            .children(buttons),
    )
}

fn small_button<S: Host>(k: &Kit, key: &str, label: &str, act: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    let i = theme::ink(k.dark);
    k.interactive(
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .h(28.0)
            .px(10.0)
            .center()
            .radius(7.0)
            .craft_key(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(label.to_owned()).font(ty::UI).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| act(s, tx)),
    )
}

/// The files as one line beside Send in a short window ("3 files"); a press shows their rows.
fn files_line<S: Host>(k: &Kit, n: usize) -> El {
    let i = theme::ink(k.dark);
    let words = crate::words::plural(n, "{n} file", "{n} files");
    let b = row()
        .key("compose-files-line")
        .role("button")
        .label(format!("{words} attached, show them"))
        .h(32.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(7.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
        .child(icon(&icons::PAPERCLIP, 14.0).color(i.muted).a11y_hidden())
        .child(text(words).font(ty::UI).color(i.muted).a11y_hidden())
        .on_press_tx(|s: &mut S, tx: &mut Tx| {
            s.compose_all_files();
            tx.scroll_into_view(FILES_KEY);
        });
    k.interactive(b)
}

const FILES_KEY: &str = "compose-files";

/// Up to this many files show their rows at once; past it the first few and "Show all".
const FILES_MANY: usize = 8;
const FILES_FEW: usize = 6;
const THUMB: f32 = 28.0;

/// The files going with the draft, under the message: a picture's thumbnail or the file's
/// kind, its name, its size (or that it moved, changed or is empty), and a way to take it off;
/// then, when it matters, their size together against what the provider takes.
fn files_list<S: Host>(k: &Kit, mail: &Mail, c: &Composer, d: &crate::compose::Draft) -> El {
    use crate::compose::{FileNow, Source};
    use crate::parts::thread::{file_size, kind};
    let i = theme::ink(k.dark);
    let all = &d.fields.attachments;
    let shown = if all.len() <= FILES_MANY || c.files_all { all.len() } else { FILES_FEW };
    let mut list = col().key(FILES_KEY).w_full().gap(2.0).role("list").label(crate::words::plural(all.len(), "{n} attachment", "{n} attachments"));
    for (n, a) in all.iter().enumerate().take(shown) {
        let now = c.files_now.get(n).copied().unwrap_or(FileNow::Here);
        let (what, glyph) = kind(&a.mime, &a.name);
        let size = if a.bytes == 0 { "Empty file".to_owned() } else { file_size(a.bytes) };
        let (meta, bad) = match now {
            FileNow::Gone => ("Moved or deleted since it was attached".to_owned(), true),
            FileNow::Changed(b) => (format!("Changed since it was attached · now {}", if b == 0 { "empty".to_owned() } else { file_size(b) }), false),
            FileNow::Here => (format!("{what} · {size}"), false),
        };
        // An account's file: the engine's copy being taken, fetched from the original, or failed.
        let (meta, bad) = match (&a.engine, a.token) {
            (None, Some(_)) => ("Attaching…".to_owned(), false),
            (Some(e), _) => match &e.state {
                inbox_api::AttachState::Fetching { received, total: Some(t) } if *t > 0 => (crate::words::fill("Getting it from the original… {pct}%", &[("pct", &(received * 100 / t).to_string())]), false),
                inbox_api::AttachState::Fetching { .. } => ("Getting it from the original…".to_owned(), false),
                inbox_api::AttachState::Failed { .. } => ("Couldn't be fetched from the original".to_owned(), true),
                inbox_api::AttachState::Ready => (meta, bad),
            },
            _ => (meta, bad),
        };
        // A forward's files are the original's; a continued draft's (its parts, too) the saved draft's.
        let meta = match (&a.source, d.mode) {
            (Source::Forwarded { .. }, crate::compose::Mode::Forward) => format!("From the forwarded message · {meta}"),
            (Source::Forwarded { .. }, _) => format!("From the saved draft · {meta}"),
            _ => meta,
        };
        let thumb = (a.is_picture() && now != FileNow::Gone).then(|| a.path()).flatten().and_then(|p| mail.files().photo(p, &a.mime, a.bytes, [THUMB, THUMB]));
        let mark = match thumb {
            Some((px, [w, h])) => {
                let s = (THUMB / w).max(THUMB / h);
                el().size(THUMB, THUMB).radius(5.0).clip_rounded(5.0).center().child(el().size((w * s).round(), (h * s).round()).pixels(&px)).a11y_hidden()
            }
            None => row().size(THUMB, THUMB).radius(6.0).fill(i.chip).center().child(icon(glyph, 14.0).color(i.muted)).a11y_hidden(),
        };
        let name = a.name.clone();
        let remove = row()
            .key(format!("compose-file-{n}-remove"))
            .role("button")
            .label(format!("Remove {name}"))
            .help(tooltip::unless_touch("Remove".to_owned()))
            .size(26.0, 26.0)
            .center()
            .radius(6.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(&icons::CLOSE, 12.0).color(i.muted).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.compose_unattach(n, tx));
        let words = col().gap(1.0).grow(1.0).shrink().min_w(0.0)
            .child(text(a.name.clone()).font(ty::UI_MEDIUM).color(if bad { i.muted } else { i.text }).truncate().a11y_hidden())
            .child(text(meta.clone()).font(ty::META).color(if bad { k.c.danger.fg } else { i.faint }).truncate().a11y_hidden());
        list = list.child(
            row()
                .key(format!("compose-file-{n}"))
                .role("listitem")
                .label(format!("{}, {meta}", a.name))
                .w_full()
                .h(40.0)
                .gap(10.0)
                .center_y()
                .child(mark)
                .child(words)
                .child(k.interactive(remove)),
        );
    }
    if shown < all.len() {
        let words = crate::words::plural(all.len(), "Show all {n} file", "Show all {n} files");
        let more = row()
            .key("compose-files-all")
            .role("button")
            .label(words.clone())
            .h(28.0)
            .px(10.0)
            .ml(-10.0)
            .center()
            .radius(7.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(words).font(ty::UI).color(i.muted).a11y_hidden())
            .on_press_tx(|s: &mut S, _tx: &mut Tx| s.compose_all_files());
        list = list.child(row().child(k.interactive(more)));
    }
    if let Some((line, over)) = files_total(mail, c, d) {
        list = list.child(text(line).key("compose-files-total").role(if over { "alert" } else { "status" }).font(ty::UI).color(if over { k.c.danger.fg } else { i.muted }).wrap().w_full().pt(4.0));
    }
    list
}

/// The message's size when it matters: two or more files past 5 MB, or near or over what one
/// message can carry at the account's provider. The size is what is sent (files grow by a third
/// in base64), against the provider's limit on the whole message (7R6: the meter counted the
/// file, 20.0 MB "of 25.0 MB", while 28.7 MB went).
fn files_total(mail: &Mail, c: &Composer, d: &crate::compose::Draft) -> Option<(String, bool)> {
    use crate::compose::MB;
    let total = c.files_bytes();
    let account = mail.directory().account(&d.account);
    let files_limit = account.and_then(|a| a.send_limit);
    let limit = account.and_then(crate::compose::sent_limit);
    let sent = crate::compose::sent_size(total, c.body.text.len() + d.fields.quote.len());
    let size = crate::parts::thread::file_size(sent);
    // Whole sentences, one per case, with sizes as values (translatable; no glued parts).
    let Some(limit) = limit else {
        return (d.fields.attachments.len() > 1 && total >= 5 * MB).then(|| (crate::words::fill("{size} in all.", &[("size", &crate::parts::thread::file_size(total))]), false));
    };
    let max = crate::parts::thread::file_size(limit);
    // Over either of the provider's limits (the files' own, or the whole message as sent).
    if sent > limit || files_limit.is_some_and(|f| total > f) {
        return Some((crate::words::fill("{size} as sent: over the {max} this account can send in one message, so the server won't take it. Remove some files, or send them in two messages.", &[("size", &size), ("max", &max)]), true));
    }
    // Past half of it a message is big enough to say its size.
    let near = sent * 2 >= limit;
    let several = d.fields.attachments.len() > 1 && total >= 5 * MB;
    (near || several).then(|| (crate::words::fill("{size} as sent, of the {max} this account can send in one message.", &[("size", &size), ("max", &max)]), false))
}

/// Opens the Attach dialog (the Attach button, ⇧⌘A); the file picked joins the draft.
pub fn attach_dialog<S: Host>(_s: &mut S, tx: &mut Tx) {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = tx;
        return crate::web::pick();
    }
    #[cfg(not(target_arch = "wasm32"))]
    attach_panel::<S>(tx);
}

#[cfg(not(target_arch = "wasm32"))]
fn attach_panel<S: Host>(tx: &mut Tx) {
    let options = rune::FileDialogOptions { title: "Attach File".to_owned(), directory: None, file_name: None, filters: Vec::new() };
    tx.open_file(options, |s: &mut S, result: rune::FileDialogResult, tx: &mut Tx| match result {
        Ok(Some(path)) => s.compose_attach(&[path], tx),
        Ok(None) => {}
        // The system's reason stays out of it (it reads as code); what to do is the same.
        Err(_) => s.compose_line("The Attach window couldn't open. Try again in a moment."),
    });
}

/// ⇧⌘A, wherever the keys are in the composer.
fn is_attach(k: &KeyEvent) -> bool {
    k.mods.shift && k.is_command('a')
}

/// A quiet square control at the foot's end, its name and keys in the tooltip.
fn foot_icon<S: Host>(k: &Kit, key: &str, label: &str, help: String, glyph: &'static rune::Icon, act: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    let i = theme::ink(k.dark);
    let side = if theme::frame::touch() { theme::frame::target() } else { 32.0 };
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(tooltip::unless_touch(help))
        .size(side, side)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(glyph, 15.0).color(i.muted).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| act(s, tx));
    k.interactive(b)
}

fn attach_button<S: Host>(k: &Kit) -> El {
    foot_icon::<S>(k, "compose-attach", "Attach a file", tooltip::with_keys("Attach a file", crate::keys::chord(true, true, false, "A")), &icons::PAPERCLIP, |s: &mut S, tx: &mut Tx| attach_dialog(s, tx)).help_above()
}

/// Discard, as a quiet word before Send: the draft goes (Undo in the notice brings it back).
fn discard_button<S: Host>(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key("compose-discard")
        .role("button")
        .label("Discard")
        // Its word says what it does; the tooltip adds only its keys.
        .help(tooltip::unless_touch(tooltip::keys(crate::keys::chord(true, true, false, ","))))
        .help_above()
        .h(if theme::frame::touch() { theme::frame::target() } else { 32.0 })
        .px(12.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text("Discard").font(ty::UI).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::DiscardDraft, tx));
    k.interactive(b)
}

/// At the end of an opened reply's To row: fold the rows back to "Reply to …", the keys going
/// to the message.
fn collapse_button<S: Host>(k: &Kit) -> El {
    foot_icon::<S>(k, "compose-fold", "Hide recipients", "Hide recipients".to_owned(), &rune_kit::glyphs::CHEVRON_UP, |s: &mut S, tx: &mut Tx| {
        let c = s.compose_mut();
        c.recipients_open = false;
        c.revision += 1;
        focus_field(s, Field::Body);
        tx.focus(BODY_KEY.to_owned(), true);
    })
    // Tab goes from To to Cc: what was typed for Cc after it went into the message.
    .tab_index(-1)
}

/// Reveals Cc, Bcc and editable Subject on a Forward card.
fn open_forward_fields<S: Host>(s: &mut S, tx: &mut Tx) {
    let open_cc = s.composer().draft.as_ref().is_some_and(|d| !d.fields.show_cc && d.fields.bcc.is_empty());
    if open_cc {
        s.compose_toggle(true);
    }
    open_recipients(s);
    tx.scroll_into_view(AREA_KEY);
}

/// Right-aligned down chevron on a collapsed Forward To row: opens Cc, Bcc and Subject.
fn forward_expand_button<S: Host>(k: &Kit) -> El {
    foot_icon::<S>(k, "compose-fwd-expand", "Show Cc, Bcc and subject", tooltip::with_keys("Show Cc, Bcc and subject", crate::keys::chord(true, true, false, "O")), &icons::CHEVRON_DOWN, |s: &mut S, tx: &mut Tx| {
        open_forward_fields(s, tx);
    })
    .tab_index(-1)
    .expanded(false)
}

/// Right-aligned up chevron on an expanded Forward To row: hides empty Cc, Bcc and any unedited
/// subject (keeping populated Cc/Bcc or an edited subject visible).
fn forward_collapse_button<S: Host>(k: &Kit) -> El {
    foot_icon::<S>(k, "compose-fwd-fold", "Hide Cc, Bcc and subject", "Hide Cc, Bcc and subject".to_owned(), &rune_kit::glyphs::CHEVRON_UP, |s: &mut S, tx: &mut Tx| {
        let c = s.compose_mut();
        c.recipients_open = false;
        let cc_empty = c.cc.text.trim().is_empty();
        let bcc_empty = c.bcc.text.trim().is_empty();
        if let Some(d) = c.draft.as_mut() {
            if d.fields.cc.is_empty() && cc_empty {
                d.fields.show_cc = false;
            }
            if d.fields.bcc.is_empty() && bcc_empty {
                d.fields.show_bcc = false;
            }
        }
        c.revision += 1;
        let to_empty = s.composer().draft.as_ref().is_some_and(|d| d.fields.to.is_empty());
        if to_empty {
            focus_field(s, Field::To);
            tx.focus("compose-field-To".to_owned(), true);
        } else {
            focus_field(s, Field::Body);
            tx.focus(BODY_KEY.to_owned(), true);
        }
    })
    .tab_index(-1)
    .expanded(true)
}

/// Extracts `(sender, snippet)` from a forwarded-message quote block for the inline
/// embedded preview card.
fn forwarded_summary(quote: &str) -> (String, String) {
    let mut from: Option<String> = None;
    let body = if quote.starts_with(crate::compose::FORWARD_MARK) {
        let mut lines = quote.lines().skip(1);
        for line in lines.by_ref() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix("From:") {
                let raw = rest.trim();
                let name = crate::compose::display_name(raw).unwrap_or_else(|| address_of(raw).to_owned());
                if !name.trim().is_empty() {
                    from = Some(name);
                }
            }
        }
        lines.take(200).collect::<Vec<_>>().join(" ")
    } else {
        // Its first words are all that's shown: a message can run to megabytes, and this is read
        // at every frame.
        quote.lines().take(200).collect::<Vec<_>>().join(" ")
    };
    let collapsed: String = body.split_whitespace().take(161).collect::<Vec<_>>().join(" ");
    let snippet = if collapsed.chars().count() > 160 {
        format!("{}…", collapsed.chars().take(160).collect::<String>().trim_end())
    } else {
        collapsed
    };
    (from.unwrap_or_else(|| "Forwarded message".to_owned()), snippet)
}

/// Return in the message or the quoted text: a line break where the caret is.
fn new_line<S: Host>(f: Field) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        s.compose_edit(f).insert("\n");
        s.compose_edited(f, tx);
    }
}

/// Files or a picture pasted into any of the composer's fields (Finder's copied files come
/// with their names as text too): they're attached. False for anything else, which the field
/// pastes as it does.
fn attachment_paste<S: Host>(s: &mut S, content: &rune::ClipboardContent, tx: &mut Tx) -> bool {
    if !content.files().is_empty() {
        s.compose_attach(content.files(), tx);
        return true;
    }
    if content.text().trim().is_empty()
        && let Some(picture) = content.image()
    {
        s.compose_attach_picture(picture.png(), tx);
        return true;
    }
    false
}

/// Several lines pasted into a subject are one: a space where a line ended, or two words ran into
/// one another.
fn subject_paste<S: Host>(s: &mut S, content: &rune::ClipboardContent, tx: &mut Tx) -> bool {
    if attachment_paste(s, content, tx) {
        return true;
    }
    let text = content.text();
    if !text.trim().contains(['\r', '\n']) {
        return false;
    }
    let line = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    s.compose_edit(Field::Subject).insert(&line);
    s.compose_edited(Field::Subject, tx);
    true
}

/// The new message's room, as last laid out.
const ROOM_KEY: &str = "compose-room";

/// How tall a new message's card is to start, of the pane: Superhuman's is 55 to 66% of the
/// window (O16).
const NEW_TALL: f32 = 0.6;
/// The room its title takes above it.
const NEW_TITLE: f32 = 52.0;

/// A new message where the layout shows a conversation: "New message" as the title, then the
/// writing area in a card as wide as a message's, at the reading measure and type, a little over
/// half the pane tall to start, Send at its foot.
pub fn new_page<S: Host>(k: &Kit, mail: &Mail, c: &Composer, look: ReaderLook) -> El {
    let i = theme::ink(k.dark);
    // This frame's pane, and the reading column's own edges in it.
    let pane = crate::parts::thread::pane();
    let (at, width) = crate::parts::thread::column_edges(look, pane);
    let (look, margin) = crate::parts::thread::fitted(look, pane);
    let title = c.draft.as_ref().map_or("New message", |d| d.mode.name());
    // A comfortable start; it grows with the text, Send just under it.
    let lines = 8;
    // Its title where a conversation's subject heads the page (a short window keeps the room for
    // the message, the title only named).
    let heading = if short() {
        el().h(0.0).role("heading").label(title)
    } else {
        col().key("new-title").w_full().px(crate::parts::thread::card_text_x(look)).h(NEW_TITLE - 4.0).child(text(title).font(look.title).color(i.text).role("heading").level(1).label(title))
    };
    let doc = col()
        .key("new-message")
        .w_full()
        // Short (73): the title closer to the band and to the header rows.
        .pt(if short() { 12.0 } else { look.top })
        .pb(if short() { 16.0 } else { foot() })
        .gap(0.0)
        .child(heading)
        .child(crate::parts::thread::card_slot(look).0.child(area_sized::<S>(k, mail, c, look, lines)));
    // Room at the foot for a notice, as the reader keeps (`notice::room`): one never covers the
    // new message's words or Send (6R6).
    col().key(ROOM_KEY).w_full().h_full().min_h(0.0).pb(crate::parts::notice::room(mail)).child(k.scroll_bar(col().key("compose-scroll").w_full().h_full().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(row().w_full().pl(at).pr(margin).child(doc.w_full().max_w(width)).child(el().grow(1.0).a11y_hidden()))))
}

/// A scheduled message opened from Scheduled: its subject, then the block its conversation
/// shows (who it's to, when it goes, its words, Edit, Send now and Cancel). The keys land on the
/// page (`thread::KEY`); Tab reaches the buttons, Escape goes back to the list.
pub fn scheduled_page<S: Host>(k: &Kit, mail: &Mail, o: &Outgoing, look: ReaderLook) -> El {
    let i = theme::ink(k.dark);
    let [w, _] = rune::memo::layout_size(SCHEDULED_ROOM).unwrap_or([1000.0, 800.0]);
    let (look, margin) = crate::parts::thread::fitted(look, w);
    let subject = o.draft.fields.subject.trim();
    let title = if subject.is_empty() { "(No subject)".to_owned() } else { subject.to_owned() };
    let doc = col()
        .key(format!("scheduled-{}", o.id))
        .w_full()
        .pt(if short() { 12.0 } else { look.top })
        .pb(if short() { 16.0 } else { foot() })
        .gap(if short() { 10.0 } else { 28.0 })
        .child(col().w_full().px(12.0).child(text(title).font(look.title).color(i.text).wrap().role("heading")))
        .children(outgoing::<S>(k, mail, vec![o], look, None));
    col()
        .key(crate::parts::thread::KEY)
        .label(crate::words::SCHEDULED)
        .focusable(true)
        .no_focus_ring()
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(col().key(SCHEDULED_ROOM).w_full().h_full().min_h(0.0).pb(crate::parts::notice::room(mail)).child(k.scroll_bar(col().key("scheduled-scroll").w_full().h_full().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(measured(doc, look.measure, margin)))))
}
const SCHEDULED_ROOM: &str = "scheduled-room";

/// The words of the message on its way `id`, where a sent reply's words land (`Tx::launch`).
pub fn out_body_key(id: u64) -> String {
    format!("out-{id}/out-body")
}

/// "Sending…", with how far a large message has gone up ("Sending… 47%").
pub fn sending_words(progress: Option<(u64, u64)>) -> String {
    match progress {
        Some((s, t)) if t > 0 && s < t => crate::words::fill("Sending… {pct}%", &[("pct", &(s * 100 / t).to_string())]),
        _ => "Sending…".to_owned(),
    }
}

/// A message in its hold, its date slot's words (N1): what its notice says while the notice counts
/// it down ("Sends in 8 s"), so the two step together, else the seconds it has left, or
/// "Undoing…" once Undo has asked for it back; None once the hold is over (then it's going:
/// "Sending…").
pub fn hold_words(mail: &Mail, o: &Outgoing, now_ms: i64) -> Option<String> {
    let SendState::Held { due_ms } = o.state else { return None };
    if o.progress.is_some() {
        return None;
    }
    // Taken back (Z): it says so as its notice does, until its draft is back.
    if o.undoing() {
        return Some(crate::words::UNDOING.to_owned());
    }
    if let crate::mail::Notice::Shown { kind: crate::mail::NoticeKind::Sent, undo: crate::mail::UndoRef::Send(out), text, .. } = mail.notice()
        && *out == o.id
        && crate::words::is_sends_in(text)
    {
        return Some(text.clone());
    }
    // Its notice has stopped counting and says it's going: so does the card, whatever this
    // Mac's clock says of the hold's last moment.
    if matches!(mail.notice(), crate::mail::Notice::Shown { kind: crate::mail::NoticeKind::Sent, text, .. } if text == crate::words::SENDING) && due_ms - now_ms < 1000 {
        return None;
    }
    (due_ms > now_ms).then(|| crate::words::sends_in(((due_ms - now_ms) as u64).div_ceil(1000).max(1)))
}

/// The person's messages on their way in this conversation, after its messages: each drawn as
/// the message its sent copy will be (`thread::outgoing_card`), so the copy takes its place
/// with nothing moving (W5).
pub fn outgoing<S: Host>(k: &Kit, mail: &Mail, list: Vec<&Outgoing>, look: ReaderLook, mut foot: Option<El>) -> Vec<El> {
    let last = list.len().saturating_sub(1);
    list.into_iter()
        .enumerate()
        .map(|(idx, o)| {
            let f = &o.draft.fields;
            // Who it goes to as the person chose them, as the copy's header will name them.
            let people = |list: &[String]| list.iter().map(|t| inbox_api::mail::Person { name: crate::compose::display_name(t).unwrap_or_default(), address: Some(address_of(t).to_owned()) }).collect::<Vec<_>>();
            let (state, problem) = match &o.state {
                SendState::Held { .. } => (hold_words(mail, o, crate::compose::now_ms()).unwrap_or_else(|| sending_words(o.progress)), false),
                SendState::Waiting => (o.waits_for(mail), o.why.as_ref().is_some_and(|(r, _)| crate::words::waiting_acts(r))),
                SendState::Sent => (mail.clock().time(o.at_ms), false),
                SendState::Unclear => ("Not sure it was sent.".to_owned(), true),
                SendState::NotFound => ("Not sure it was sent: it isn't in Sent.".to_owned(), true),
                SendState::Failed(why) => (why.clone(), true),
                SendState::Scheduled { at_ms } => (o.away.as_ref().map_or_else(|| crate::words::scheduled_line(&mail.clock().when(*at_ms)), |a| crate::words::scheduled_from(&a.mac, &mail.clock().when(*at_ms))), false),
                SendState::Maybe => (crate::compose::may_have_gone(&o.draft).to_owned(), true),
                SendState::Relayed { mac } => (crate::words::sending_from(mac), false),
            };
            // Its words in the reading tone, as the copy's will be, once it's going; quieter while
            // it waits for its time or a way to go.
            let muted = matches!(o.state, SendState::Waiting | SendState::Scheduled { .. } | SendState::Relayed { .. });
            let mut under = Vec::new();
            // Going up in chunks: Stop sending brings it back as the draft.
            if o.progress.is_some_and(|(s, t)| s < t) {
                under.push(row().gap(4.0).ml(-10.0).child(button::<S>(k, "stop-sending", "Stop sending", false, None, Event::UndoSend(o.id))));
            }
            // Waiting: it goes by itself when it can; until then it can be taken back to edit
            // (and discarded there).
            // Send later: it waits for its time; it can still be changed, sent now or not sent.
            if matches!(o.state, SendState::Scheduled { .. }) {
                under.push(row().gap(4.0).ml(-10.0).child(button::<S>(k, "edit-scheduled", "Edit", false, None, Event::UndoSend(o.id))).child(button::<S>(k, "send-now", "Send now", false, None, Event::SendNow(o.id))).child(button::<S>(k, "unschedule", "Cancel", false, None, Event::Unschedule(o.id))));
            }
            // Maybe sent already: the person decides (round 17).
            if o.state == SendState::Maybe {
                under.push(row().gap(4.0).ml(-10.0).child(button::<S>(k, "send-anyway", "Send anyway", false, None, Event::SendAgain(o.id))).child(button::<S>(k, "edit-maybe", "Edit", false, None, Event::UndoSend(o.id))));
            }
            if o.state == SendState::Waiting {
                // Try now when the engine is waiting for something that may be back (4W5: offline,
                // a server's backoff); the demo's goes by itself.
                let sign_in = o.sign_in(mail);
                let try_now = (o.draft.engine && sign_in.is_none()).then(|| button::<S>(k, "try-waiting", "Try now", false, None, Event::TrySend(o.id)));
                let try_now = sign_in.map(|a| button_that::<S>(k, "sign-in-waiting", "Sign in again", false, None, move |s: &mut S, tx: &mut Tx| s.account(crate::accounts::Action::SignInAgain(a.clone()), tx))).or(try_now);
                under.push(row().gap(4.0).ml(-10.0).children(try_now).child(button::<S>(k, "edit-waiting", "Edit", false, None, Event::UndoSend(o.id))));
            }
            // The engine's "not sure" first looks in Sent; Send again only once it isn't there
            // (it may then arrive twice).
            let again = o.state == SendState::NotFound || (o.state == SendState::Unclear && !o.draft.engine);
            if matches!(o.state, SendState::Unclear | SendState::NotFound) {
                under.push(row().gap(4.0).ml(-10.0).child(button::<S>(k, "check-again", "Check again", false, None, Event::CheckAgain(o.id))).children(again.then(|| button::<S>(k, "send-again", "Send again", false, None, Event::SendAgain(o.id)))));
            }
            let card_foot = (idx == last).then(|| foot.take()).flatten();
            crate::parts::thread::outgoing_card::<S>(k, mail, &o.draft.account, look, o.id, &f.from, &people(&f.to), &people(&f.cc), &f.body, &f.quote, state, problem, muted, under, card_foot)
        })
        .collect()
}

/// "Draft", in the muted ink: a mark, not an alarm.
pub fn draft_word(k: &Kit) -> El {
    text("Draft").key("draft-mark").font(weight(ty::META, 560.0)).color(theme::ink(k.dark).muted)
}

const AI_DRAFT_TONES: [(&str, &str); 3] = [
    ("Concise", "concise"),
    ("Warm", "warm"),
    ("Direct", "direct"),
];

const NOTES_TONES: [(&str, inbox_api::DraftTone); 3] = [
    ("Concise", inbox_api::DraftTone::Concise),
    ("Warm", inbox_api::DraftTone::Warm),
    ("Direct", inbox_api::DraftTone::Direct),
];

/// What the foot's one line has room for beside Discard and Send, which never leave its end: the
/// "Write from notes" says only "Write" first, then the tones go (⌘J writes in the last one chosen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FootFit {
    tones: bool,
    whole: bool,
}

/// `room`: the foot's width. `others`: what stands in it besides Attach, the writing tools,
/// Discard and Send (Send later, a file count, where the draft is saved), with their gaps.
fn foot_fit(room: f32, mode: Mode, press: Press, others: f32) -> FootFit {
    const GAP: f32 = 6.0;
    let wide = |words: &str, font: rune::TextStyle| rune::text::measure(words, &[], font, None).0.ceil();
    let send = 32.0 + 10.0 + wide(press.word(mode), weight(ty::CONTROL, 600.0)) + wide(crate::words::send_key_hint(), ty::META) + if mode == Mode::Forward { 22.0 } else { 0.0 };
    // Attach stands 8 points out to the left; Send has 6 more before it.
    let fixed = 24.0 + GAP + GAP + wide("Discard", ty::UI) + 24.0 + GAP + 6.0 + send + others;
    // Its padding (`px(10)`*2), glyph (`13`), gap (`6`), and border (`2`) = `41.0`.
    let tool = |words: &str| 41.0 + wide(words, ty::UI_MEDIUM);
    let whole = tool("Write from notes") + 6.0 + wide(if crate::keys::mac() { "⌘J" } else { "Ctrl+J" }, ty::META);
    // Tone group chrome (`8.0` padding + border) + `px(8)`*2 (`16.0`) per pill + `2.0` active border.
    let tones = GAP
        + 8.0
        + NOTES_TONES.iter().map(|(l, _)| wide(l, weight(ty::META, 560.0)) + 16.0).sum::<f32>()
        + 2.0
        + 2.0 * (NOTES_TONES.len() - 1) as f32;
    FootFit { tones: fixed + tool("Write") + tones <= room, whole: fixed + whole + tones <= room }
}

/// Whether full `"Write from notes ⌘J"` fits on one line beside Attach, Discard and Send when the
/// tone pills are hidden.
fn foot_fit_whole_alone(room: f32, mode: Mode, press: Press, others: f32) -> bool {
    const GAP: f32 = 6.0;
    let wide = |words: &str, font: rune::TextStyle| rune::text::measure(words, &[], font, None).0.ceil();
    let send = 32.0 + 10.0 + wide(press.word(mode), weight(ty::CONTROL, 600.0)) + wide(crate::words::send_key_hint(), ty::META) + if mode == Mode::Forward { 22.0 } else { 0.0 };
    let fixed = 24.0 + GAP + GAP + wide("Discard", ty::UI) + 24.0 + GAP + 6.0 + send + others;
    let whole = 41.0 + wide("Write from notes", ty::UI_MEDIUM) + 6.0 + wide(if crate::keys::mac() { "⌘J" } else { "Ctrl+J" }, ty::META);
    fixed + whole <= room
}

/// Writes in this tone from now on, and writes again in it at once if there are notes to write from.
/// Only a press comes here (a click, Space or Return), since that sends the notes to the AI provider.
fn pick_notes_tone<S: Host>(s: &mut S, tone: inbox_api::DraftTone, tx: &mut Tx) {
    let has_source = s.composer().has_words()
        || s.composer()
            .draft
            .as_ref()
            .zip(s.composer().last_rough_notes.as_ref())
            .is_some_and(|(d, (id, n))| d.id == *id && !n.trim().is_empty());
    let c = s.compose_mut();
    c.ai_notes_tone = tone;
    c.revision += 1;
    if has_source {
        s.send(Event::ComposeFromNotes { tone }, tx);
    }
}

/// Whether an AI "Write from notes" request is currently in flight for *this* draft (never
/// leaking across drafts if the person switches drafts while a rewrite is running).
fn notes_in_flight_for(mail: &Mail, c: &Composer) -> bool {
    mail.ai.compose_notes_in_flight
        && c.draft
            .as_ref()
            .zip(c.compose_notes_req.as_ref())
            .is_some_and(|(d, (req_id, _))| d.id == *req_id)
}

/// Whether AI "Write from notes" has been invoked on the current draft (either in flight now for
/// this draft or already expanded for this draft). The tone selector stays tucked away until then.
fn notes_used_for(mail: &Mail, c: &Composer) -> bool {
    notes_in_flight_for(mail, c)
        || c.draft
            .as_ref()
            .zip(c.last_rough_notes.as_ref())
            .is_some_and(|(d, (id, n))| d.id == *id && !n.trim().is_empty())
}

/// Inline AI "Write from notes" (`⌘J`) toolbar button with sparkle glyph + progressive tone
/// selector (`Concise` / `Warm` / `Direct`) revealed only once `Write from notes` is used,
/// aligned to the 32 pt secondary footer rhythm beside Send.
fn write_from_notes_controls<S: Host>(k: &Kit, mail: &Mail, c: &Composer, fit: FootFit, whole_alone: bool) -> El {
    let i = theme::ink(k.dark);
    let in_flight = notes_in_flight_for(mail, c);
    let show_tones = fit.tones && notes_used_for(mail, c);
    let active_tone = c.ai_notes_tone;
    let sc = if crate::keys::mac() { "⌘J" } else { "Ctrl+J" };
    let show_whole = !theme::frame::phone() && if show_tones { fit.whole } else { whole_alone };
    let btn_label = if in_flight {
        "Writing…"
    } else if !show_whole {
        "Write"
    } else {
        "Write from notes"
    };
    let rest_label = if !show_whole { "Write" } else { "Write from notes" };
    let rest_w = {
        let mut w = 20.0 + 13.0 + 6.0 + rune::text::measure(rest_label, &[], ty::UI_MEDIUM, None).0.ceil();
        if !theme::frame::touch() && show_whole {
            w += 6.0 + rune::text::measure(sc, &[], ty::META, None).0.ceil();
        }
        w
    };
    let trigger = if in_flight {
        row()
            .key("compose-ai-notes")
            .role("button")
            .label("Writing from notes")
            .disabled(true)
            .focusable(false)
            .h(32.0)
            .min_w(rest_w)
            .px(10.0)
            .gap(6.0)
            .center()
            .radius(8.0)
            .fill(i.chip)
            .border(1.0, i.rule)
            .cursor(rune::Cursor::Default)
            .child(icon(&icons::SPARKLE, 13.0).color(i.faint).a11y_hidden())
            .child(text(btn_label).font(ty::UI).color(i.faint).a11y_hidden())
    } else {
        let mut b = row()
            .key("compose-ai-notes")
            .role("button")
            .label("Write from notes")
            .help(tooltip::unless_touch("Write from notes".to_owned()))
            .help_above()
            .shortcut_hint(sc)
            .h(32.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .radius(8.0)
            .craft_key(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(&icons::SPARKLE, 13.0).color(i.accent).a11y_hidden())
            .child(text(btn_label).font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
            .on_press_tx(|s: &mut S, tx: &mut Tx| {
                let tone = s.composer().ai_notes_tone;
                s.send(Event::ComposeFromNotes { tone }, tx);
            });
        if !theme::frame::touch() && show_whole {
            b = b.child(text(sc).font(ty::META).color(i.faint).a11y_hidden());
        }
        k.interactive(b)
    };

    if !show_tones {
        return trigger;
    }
    let mut tones = row()
        .key("compose-ai-notes-tones")
        // One Tab stop, the arrows moving inside it. Not radios: an arrow presses those as it
        // passes, and a tone with notes written asks for a rewrite at once.
        .role("group")
        .label("Writing tone")
        .focus_group()
        .h(32.0)
        .px(3.0)
        .gap(2.0)
        .center_y()
        .radius(8.0)
        .fill(i.well)
        .border(1.0, i.rule);
    for (idx, (label, tone)) in NOTES_TONES.into_iter().enumerate() {
        let on = active_tone == tone;
        let slug = tone.slug();
        let pill = if in_flight {
            row()
                .key(format!("compose-ai-notes-tone-{slug}"))
                .role("button")
                .label(format!("{label} tone"))
                .checked(on)
                .position_in_set(idx + 1, NOTES_TONES.len())
                .disabled(true)
                .focusable(false)
                .h(26.0)
                .px(8.0)
                .center()
                .radius(6.0)
                .fill(if on { i.chip } else { rune::Color::TRANSPARENT })
                .cursor(rune::Cursor::Default)
                .child(text(label).font(ty::META).color(i.faint).a11y_hidden())
        } else {
            let p = row()
                .key(format!("compose-ai-notes-tone-{slug}"))
                .role("button")
                .label(format!("{label} tone"))
                .help(tooltip::unless_touch(format!("Write in a {slug} tone")))
                .help_above()
                .checked(on)
                .position_in_set(idx + 1, NOTES_TONES.len())
                .h(26.0)
                .px(8.0)
                .center()
                .radius(6.0)
                .focusable(true)
                .focus_selected(on)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(
                    text(label)
                        .font(if on { weight(ty::META, 560.0) } else { ty::META })
                        .color(if on { i.text } else { i.muted })
                        .a11y_hidden(),
                )
                .on_press_tx(move |s: &mut S, tx: &mut Tx| pick_notes_tone(s, tone, tx))
                // Return presses it too. Its own keys also make it a Tab stop on a Mac with Keyboard
                // navigation off, where Tab skips plain buttons and a tone has no shortcut.
                .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                    if ev.key != rune::Key::Enter || ev.mods != rune::Mods::default() {
                        return false;
                    }
                    if !tx.key_repeat() {
                        pick_notes_tone(s, tone, tx);
                    }
                    true
                });
            if on {
                k.interactive_with(p.fill(i.chosen).border(1.0, i.chosen_edge), rune::Color::TRANSPARENT, i.pressed)
            } else {
                k.interactive(p.hover(i.hover))
            }
        };
        tones = tones.child(pill);
    }

    row()
        .key("compose-ai-notes-group")
        .gap(6.0)
        .center_y()
        .child(trigger)
        .child(tones)
}

thread_local! {
    /// Queued `(thread_key, instruction, tone)` AI draft request for Wave C to submit as
    /// `AiReq::DraftReply`.
    static PENDING_AI_DRAFT: std::cell::RefCell<Option<(inbox_api::Key, Option<String>, Option<String>)>> = const { std::cell::RefCell::new(None) };
    /// Active tone selection for the currently displayed AI draft (`(thread_key, tone_slug)`).
    static ACTIVE_AI_TONE: std::cell::RefCell<Option<(inbox_api::Key, String)>> = const { std::cell::RefCell::new(None) };
}

/// Queues an `AiReq::DraftReply` request for Wave C's `App` loop (or tone shift).
pub fn queue_draft_req(key: inbox_api::Key, instruction: Option<String>, tone: Option<String>) {
    if let Some(t) = &tone {
        ACTIVE_AI_TONE.with_borrow_mut(|slot| {
            *slot = Some((key.clone(), t.clone()));
        });
    }
    PENDING_AI_DRAFT.with_borrow_mut(|slot| {
        *slot = Some((key, instruction, tone));
    });
}

/// Drains a pending AI draft request queued from the composer or bottom action rail.
pub fn take_pending_draft_req() -> Option<(inbox_api::Key, Option<String>, Option<String>)> {
    PENDING_AI_DRAFT.with_borrow_mut(std::mem::take)
}

/// Inserts `draft_text` cleanly above an untouched signature in a single `TextEdit::undo_group`
/// step so `⌘Z` reverts the entire AI insertion at once.
///
/// Respects the Existing-Draft Collision Guard: when `force_replace` is `false` and the user has
/// already typed words above the signature, leaves the body untouched and returns `false`.
pub fn insert_ai_draft(c: &mut Composer, draft_text: &str, force_replace: bool) -> bool {
    if c.draft.is_none() {
        return false;
    }
    let clean = draft_text.trim_end_matches(['\r', '\n']);
    if clean.trim().is_empty() {
        return false;
    }
    let end = c.words_end();
    if !force_replace && !c.body.text[..end].trim().is_empty() {
        return false;
    }
    c.body.undo_group(|e| {
        e.set_selection(0, end);
        e.insert(clean);
    });
    c.body.set_caret(clean.len());
    c.focus(Field::Body);
    c.edited(Field::Body);
    true
}

/// Subtle inline `"AI draft"` indicator and 1-click tone buttons (`Concise`, `Warm`, `Direct`)
/// shown in `compose-foot` when `mail.ai.draft` arrives for the active reply thread (or while a
/// tone shift was requested).
fn ai_draft_line<S: Host>(k: &Kit, mail: &Mail, c: &Composer) -> Option<El> {
    let d = c.draft.as_ref()?;
    let thread_key = d.thread_key()?;
    let arrived = mail.ai.draft.as_ref().filter(|(dk, _)| *dk == thread_key).map(|(_, ad)| ad);
    let in_flight = mail.ai.draft_in_flight.as_ref() == Some(&thread_key);
    let pending = PENDING_AI_DRAFT.with_borrow(|p| p.as_ref().is_some_and(|(pk, _, _)| *pk == thread_key));
    let drafting = in_flight || pending;
    let active_tone = ACTIVE_AI_TONE.with_borrow(|t| t.as_ref().filter(|(tk, _)| *tk == thread_key).map(|(_, s)| s.clone()));

    let draft = match arrived {
        Some(ad) => Some(ad),
        None if drafting => None,
        None => return None,
    };

    let i = theme::ink(k.dark);
    if !drafting
        && let Some(ad) = draft
        && ad.text.trim().is_empty()
        && let Some(problem) = ad.problem.as_deref()
    {
        let words = crate::words::draft_problem(problem, mail.directory().offline());
        return Some(
            row()
                .key("compose-ai-draft-problem")
                .role("status")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(words).font(ty::META).color(i.muted).wrap().shrink()),
        );
    }

    let end = c.words_end().min(c.body.text.len());
    let existing = c.body.text[..end].trim();
    let draft_text = draft.map(|ad| ad.text.trim()).unwrap_or("");
    let needs_insert = !draft_text.is_empty() && existing != draft_text;
    let has_human_words = !existing.is_empty() && needs_insert;

    let mut row_el = row()
        .key("compose-ai-draft")
        .role("group")
        .label("AI draft")
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap();

    if has_human_words {
        let words = draft_text.to_owned();
        let insert_btn = k.interactive(
            row()
                .key("compose-ai-insert")
                .role("button")
                .label("Insert AI draft")
                .h(24.0)
                .px(8.0)
                .center()
                .radius(6.0)
                .fill(i.chosen)
                .border(1.0, i.chosen_edge)
                .hover(i.hover)
                .press(i.pressed)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(text("Insert AI draft").font(ty::META).color(i.text).a11y_hidden())
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    let end = s
                        .composer()
                        .draft
                        .as_ref()
                        .map(|_| s.composer().words_end())
                        .unwrap_or(0);
                    let edit = s.compose_edit(Field::Body);
                    edit.undo_group(|e| {
                        e.set_selection(0, end);
                        e.insert(&words);
                    });
                    edit.set_caret(words.len());
                    s.compose_edited(Field::Body, tx);
                    focus_field(s, Field::Body);
                    tx.focus(BODY_KEY.to_owned(), true);
                }),
        );
        row_el = row_el.child(insert_btn);
    } else if !draft_text.is_empty() {
        let mut badge = row()
            .key("compose-ai-badge")
            .h(22.0)
            .px(7.0)
            .gap(5.0)
            .center_y()
            .radius(theme::craft::KEYCAP)
            .fill(i.well)
            .border(1.0, i.rule)
            .child(text("AI draft").font(ty::META).color(i.muted));
        if let Some(model) = draft.and_then(|ad| ad.model.as_deref()).filter(|m| !m.is_empty()) {
            badge = badge.child(text(model.to_owned()).font(ty::META).color(i.faint));
        }
        row_el = row_el.child(badge);
    }

    if drafting {
        row_el = row_el.child(
            text("Drafting…")
                .key("compose-ai-drafting")
                .font(ty::META)
                .color(i.muted)
                .role("status"),
        );
    }

    for (label, slug) in AI_DRAFT_TONES {
        let chosen = active_tone.as_deref() == Some(slug);
        let key_c = thread_key.clone();
        let tone_slug = slug.to_owned();
        let btn = if drafting {
            row()
                .key(format!("compose-ai-tone-{slug}"))
                .role("button")
                .label(format!("Rewrite {label}"))
                .checked(chosen)
                .disabled(true)
                .focusable(false)
                .h(24.0)
                .px(8.0)
                .center()
                .radius(6.0)
                .fill(if chosen { i.chip } else { rune::Color::TRANSPARENT })
                .border(1.0, i.rule)
                .cursor(rune::Cursor::Default)
                .child(text(label).font(ty::META).color(i.faint).a11y_hidden())
        } else {
            let tone_btn = row()
                .key(format!("compose-ai-tone-{slug}"))
                .role("button")
                .label(format!("Rewrite {label}"))
                .checked(chosen)
                .help(tooltip::unless_touch(format!("Draft in a {slug} tone")))
                .help_above()
                .h(24.0)
                .px(8.0)
                .center()
                .radius(6.0)
                .fill(if chosen { i.chosen } else { rune::Color::TRANSPARENT })
                .border(1.0, if chosen { i.chosen_edge } else { i.rule })
                .press(i.pressed)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(
                    text(label)
                        .font(ty::META)
                        .color(if chosen { i.text } else { i.muted })
                        .a11y_hidden(),
                )
                .on_press_tx(move |s: &mut S, _tx: &mut Tx| {
                    if s.mail().ai.draft_in_flight.as_ref() == Some(&key_c) {
                        return;
                    }
                    queue_draft_req(key_c.clone(), None, Some(tone_slug.clone()));
                });
            if chosen {
                k.interactive_with(tone_btn, rune::Color::TRANSPARENT, i.pressed)
            } else {
                k.interactive(tone_btn.hover(i.hover))
            }
        };
        row_el = row_el.child(btn);
    }

    Some(row_el)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::{Draft, Fields};

    fn test_composer_with_sig(sig: &str) -> Composer {
        let mut c = Composer::new(None);
        let body = sig.to_owned();
        c.draft = Some(Draft {
            went: false,
            id: "d1".into(),
            account: "a1".into(),
            server: inbox_api::DraftServer::Local,
            other: None,
            account_words: None,
            mode: Mode::Reply,
            thread: Some(("a1".into(), "c1".into())),
            revision: 0,
            fields: Fields {
                signature: sig.to_owned(),
                body: body.clone(),
                ..Fields::default()
            },
            engine: false,
            parent: None,
            begun_in: None,
            answers: None,
        });
        c.body.replace_text(body);
        c
    }

    #[test]
    fn only_a_press_on_a_tone_asks_for_a_rewrite() {
        use crate::parts::thread::summary::tests::ReaderTestHost;
        // Notes are written, so a pressed tone sends them to the person's AI provider. Reaching a
        // tone, by Tab, the arrows, Home, End or a letter, must never do that.
        fn view(s: &ReaderTestHost, cx: &mut rune::Cx<ReaderTestHost>) -> El {
            let settings = s.mail.settings();
            let look = theme::begin(cx, false, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(look);
            let fit = FootFit { tones: true, whole: true };
            rune_kit::root(col().key("window").w_full().h_full().child(write_from_notes_controls::<ReaderTestHost>(&k, &s.mail, &s.composer, fit, true)), Vec::new())
        }
        // As on Windows, or a Mac with Keyboard navigation on, then as a Mac comes: Tab skips plain
        // buttons there, and must still reach the tones.
        for every_control in [true, false] {
            let mut composer = test_composer_with_sig("");
            composer.body.replace_text("tell them thursday works, bring the plans".to_owned());
            let draft_id = composer.draft.as_ref().expect("draft").id.clone();
            composer.last_rough_notes = Some((draft_id, "tell them thursday works, bring the plans".to_owned()));
            assert!(composer.has_words());
            let mut rt = rune::Runtime::new(ReaderTestHost::writing(composer), view, (840.0, 200.0), rune::Env::new(true, 1.0));
            rt.set_full_keyboard_access(every_control);
            rt.frame(0.0);
            let on = |rt: &rune::Runtime<ReaderTestHost>| rt.elements().iter().find(|e| e.focused).and_then(|e| e.key.clone()).unwrap_or_default();
            let press = |rt: &mut rune::Runtime<ReaderTestHost>, key: RKey| {
                rt.key(KeyEvent { key, mods: rune::Mods::default() });
                rt.frame(0.1);
            };
            for _ in 0..4 {
                if on(&rt).starts_with("compose-ai-notes-tone-") {
                    break;
                }
                press(&mut rt, RKey::Tab);
            }
            assert!(on(&rt).starts_with("compose-ai-notes-tone-"), "Tab reaches the tones, was on {:?}", on(&rt));
            let mut reached = std::collections::BTreeSet::from([on(&rt)]);
            for key in [RKey::Right, RKey::Right, RKey::Left, RKey::Down, RKey::Up, RKey::Home, RKey::End, RKey::Text("w".into())] {
                press(&mut rt, key);
                reached.insert(on(&rt));
            }
            assert_eq!(reached.iter().filter(|k| k.starts_with("compose-ai-notes-tone-")).count(), NOTES_TONES.len(), "the arrows reach every tone: {reached:?}");
            assert_eq!(rt.state.rewrites, 0, "moving onto a tone asked for a rewrite");

            // Each way of pressing one asks once.
            press(&mut rt, RKey::Enter);
            assert_eq!(rt.state.rewrites, 1, "Return");
            press(&mut rt, RKey::Text(" ".into()));
            assert_eq!(rt.state.rewrites, 2, "Space");
            let at = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("compose-ai-notes-tone-warm")).expect("the tones are drawn").rect;
            rt.pointer_down(at[0] + at[2] / 2.0, at[1] + at[3] / 2.0);
            rt.pointer_up(at[0] + at[2] / 2.0, at[1] + at[3] / 2.0);
            rt.frame(0.1);
            assert_eq!(rt.state.rewrites, 3, "a click");
        }
    }

    #[test]
    fn who_it_goes_to_is_never_squeezed_by_who_its_from() {
        use crate::parts::thread::{card_inner_width, summary::tests::ReaderTestHost};
        fn look() -> ReaderLook {
            ReaderLook { title: theme::reading::TITLE_NARROW, body: theme::reading::BODY, sender: theme::reading::SENDER, measure: theme::reading::MEASURE, top: 26.0, title_in_band: false }
        }
        fn view(s: &ReaderTestHost, cx: &mut rune::Cx<ReaderTestHost>) -> El {
            let settings = s.mail.settings();
            let l = theme::begin(cx, false, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(l);
            crate::parts::thread::set_pane_now(Some(s.pane_w));
            // A reply or a forward pads its own sides, standing in a card as wide as the messages'
            // (thread.rs); a new message here doesn't.
            let sides = if s.composer.draft.as_ref().is_some_and(|d| d.thread.is_some()) { 2.0 * crate::parts::thread::card_slot(look()).1 } else { 0.0 };
            let w = card_inner_width(look(), s.pane_w) + sides;
            rune_kit::root(col().key("window").w_full().h_full().child(col().key("card").w(w).child(area::<ReaderTestHost>(&k, &s.mail, &s.composer, look()))), Vec::new())
        }
        let one = vec!["Priya Shah <priya.shah@fieldnote.example>".to_owned()];
        let five: Vec<String> = ["Priya Shah", "Aleksandra Wiśniewska-Kowalczyk", "Jo", "Tomás Ortega", "Hana Sato"].iter().enumerate().map(|(n, w)| format!("{w} <p{n}@fieldnote.example>")).collect();
        let long = vec!["the.whole.accounts.receivable.team.for.northern.europe@subsidiaries.fieldnote.example".to_owned()];
        // The reader's pane in a window 520 wide, one 700 wide with the sidebar, and one 1180 wide.
        for pane in [488.0, 424.0, 904.0] {
            for mode in [Mode::New, Mode::Reply, Mode::Forward] {
                for (which, to) in [("one", &one), ("five", &five), ("a long address", &long)] {
                    let at = format!("{which} in {mode:?}, pane {pane}");
                    let mut c = test_composer_with_sig("");
                    let d = c.draft.as_mut().expect("a draft");
                    d.mode = mode;
                    d.account = "acct-1".into();
                    d.thread = (mode != Mode::New).then(|| ("acct-1".into(), "c1".into()));
                    d.fields.to = to.clone();
                    d.fields.from = "jordan.ellis@postbox.example".into();
                    let mut host = ReaderTestHost::writing(c);
                    host.mail = crate::parts::sidebar::tests::mail_with_two_senders();
                    host.pane_w = pane;
                    let mut rt = rune::Runtime::new(host, view, (960.0, 700.0), rune::Env::new(true, 1.0));
                    // The second frame knows how wide the first came out.
                    for _ in 0..3 {
                        rt.frame(0.1);
                    }
                    let els = rt.elements();
                    let rect = |key: &str| els.iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect);
                    let from = rect("compose-from-pick").unwrap_or_else(|| panic!("two addresses to send from, and no From: {at}"));
                    let apart = |r: [f32; 4]| r[0] + r[2] <= from[0] + 0.5 || r[1] + r[3] <= from[1] + 0.5 || from[1] + from[3] <= r[1] + 0.5;
                    if mode == Mode::Reply {
                        // "Reply to" and the names, whole where they're short.
                        let names: Vec<String> = to.iter().map(|t| crate::compose::display_name(t).unwrap_or_else(|| t.clone())).collect();
                        let wide = |s: &str| rune::text::measure(s, &[], ty::ROW, None).0;
                        let least = (wide("Reply to") + 6.0 + wide(&names.join(", ")) + 20.0).min(150.0);
                        let r = rect(RECIPIENTS_KEY).unwrap_or_else(|| panic!("no line of recipients: {at}"));
                        assert!(r[2] + 1.0 >= least && apart(r), "{r:?}, at least {least} wide, beside From {from:?}: {at}");
                        continue;
                    }
                    // What the line has with no From on it: up to Cc Bcc (or a forward's chevron), less
                    // the gap before that and the caret's room after a chip.
                    let start = rect("compose-To-line").unwrap_or_else(|| panic!("no To line: {at}"))[0];
                    let end = ["compose-show-cc", "compose-fwd-expand"].iter().find_map(|k| rect(k)).unwrap_or_else(|| panic!("nothing ends the To line: {at}"))[0];
                    let line = end - 8.0 - start - 20.0;
                    assert!(line >= 180.0, "To's line has only {line}: {at}");
                    for (n, t) in to.iter().enumerate() {
                        let r = rect(&token_key(Field::To, n)).unwrap_or_else(|| panic!("no chip {n}: {at}"));
                        let name = crate::compose::display_name(t).unwrap_or_else(|| t.clone());
                        let whole = (rune::text::measure(&name, &[], ty::ROW, None).0 + 34.0).min(TOKEN_MOST).min(line);
                        assert!(r[2] + 1.0 >= whole, "chip {n} is {} of {whole} wide: {at}", r[2]);
                        assert!(apart(r), "chip {n} {r:?} runs under From {from:?}: {at}");
                    }
                }
            }
        }
    }

    const PLAIN: Press = Press { asked: false, later: false };

    #[test]
    fn sends_word_is_what_pressing_it_does() {
        let word = |asked, later, mode| Press { asked, later }.word(mode);
        assert_eq!((word(false, false, Mode::Reply), word(true, false, Mode::Reply)), ("Send", "Send anyway"));
        assert_eq!((word(false, false, Mode::Forward), word(true, false, Mode::Forward)), ("Forward", "Forward anyway"));
        // A time was chosen before Send asked: it goes then, whether the question was answered or
        // what it was about was fixed.
        assert_eq!((word(false, true, Mode::New), word(true, true, Mode::New)), ("Schedule", "Schedule anyway"));
    }

    #[test]
    fn the_writing_tools_give_way_to_send() {
        // Everything on a wide reply's line; the long words gone first as it narrows, then the
        // tones, so Discard and Send always have theirs.
        assert_eq!(foot_fit(760.0, Mode::Reply, PLAIN, 0.0), FootFit { tones: true, whole: true });
        let mut last = (true, true);
        for room in (260..=760).rev() {
            let fit = foot_fit(room as f32, Mode::Reply, PLAIN, 0.0);
            assert!(fit.tones || !fit.whole, "the long words never outlast the tones ({room})");
            assert!((last.0 || !fit.tones) && (last.1 || !fit.whole), "nothing comes back as it narrows ({room})");
            last = (fit.tones, fit.whole);
        }
        assert_eq!(last, (false, false));
        // An account's reply at the widest a card gets keeps its tones beside Send later.
        assert!(foot_fit(664.0, Mode::Reply, PLAIN, 38.0).tones);
        // What else stands in the line counts.
        assert!(!foot_fit(700.0, Mode::Reply, PLAIN, 300.0).tones);
    }

    #[test]
    fn insert_ai_draft_preserves_signature_and_supports_one_step_undo() {
        let sig = "\n\n-- \nAlex";
        let mut c = test_composer_with_sig(sig);
        assert!(insert_ai_draft(&mut c, "Thanks, Thursday works for me.", false));
        assert_eq!(c.body.text, "Thanks, Thursday works for me.\n\n-- \nAlex");

        // Collision guard refuses to overwrite existing human words when force_replace is false.
        assert!(!insert_ai_draft(&mut c, "Different reply", false));
        assert_eq!(c.body.text, "Thanks, Thursday works for me.\n\n-- \nAlex");

        // Explicit replace works and reverts in one undo step.
        assert!(insert_ai_draft(&mut c, "Sounds great!", true));
        assert_eq!(c.body.text, "Sounds great!\n\n-- \nAlex");
        c.body.undo();
        assert_eq!(c.body.text, "Thanks, Thursday works for me.\n\n-- \nAlex");

        // A model that failed has no words: what the person wrote stays, even where it would be replaced.
        assert!(!insert_ai_draft(&mut c, "", true));
        assert_eq!(c.body.text, "Thanks, Thursday works for me.\n\n-- \nAlex");
    }

    #[test]
    fn tones_stay_hidden_until_write_from_notes_is_used() {
        use crate::parts::thread::summary::tests::ReaderTestHost;
        fn view(s: &ReaderTestHost, cx: &mut rune::Cx<ReaderTestHost>) -> El {
            let settings = s.mail.settings();
            let look = theme::begin(cx, false, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(look);
            let fit = FootFit { tones: true, whole: true };
            rune_kit::root(col().key("window").w_full().h_full().child(write_from_notes_controls::<ReaderTestHost>(&k, &s.mail, &s.composer, fit, true)), Vec::new())
        }
        let mut composer = test_composer_with_sig("");
        composer.body.replace_text("thursday 3pm works".to_owned());
        let draft_id = composer.draft.as_ref().expect("draft").id.clone();
        let mut rt = rune::Runtime::new(ReaderTestHost::writing(composer), view, (840.0, 200.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("compose-ai-notes")));
        assert!(rt.elements().iter().all(|e| e.key.as_deref() != Some("compose-ai-notes-tones")));

        // An in-flight AI rewrite for a different draft must NOT leak tones into this draft.
        rt.state.mail.ai.compose_notes_in_flight = true;
        rt.state.composer.compose_notes_req = Some(("other-draft".into(), "other notes".into()));
        rt.invalidate();
        rt.frame(0.05);
        assert!(rt.elements().iter().all(|e| e.key.as_deref() != Some("compose-ai-notes-tones")));

        // In flight for *this* draft reveals the tones.
        rt.state.composer.compose_notes_req = Some((draft_id.clone(), "thursday 3pm works".into()));
        rt.invalidate();
        rt.frame(0.08);
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("compose-ai-notes-tones")));

        rt.state.mail.ai.compose_notes_in_flight = false;
        rt.state.composer.compose_notes_req = None;
        rt.state.composer.last_rough_notes = Some((draft_id, "thursday 3pm works".to_owned()));
        rt.invalidate();
        rt.frame(0.1);
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("compose-ai-notes-tones")));
    }

    #[test]
    fn suggestions_flip_upwards_when_room_below_is_short_and_keep_doubt_unclipped() {
        // Inline reply/forward card opens upwards on frame 0 (before drawn rect exists), and also
        // when the fields sit near the bottom of the viewport with more room above than below.
        assert!(suggestions_open_above(true, [0.0; 4], 5, 1, 760.0, 0.0));
        assert!(!suggestions_open_above(false, [0.0; 4], 5, 1, 760.0, 0.0));
        // Sticky inline dock near bottom (y=580, h=40 -> 140pt below, 532pt above) -> opens above.
        assert!(suggestions_open_above(true, [24.0, 580.0, 620.0, 40.0], 5, 1, 760.0, 0.0));
        // Near top of viewport (y=80, h=40 -> 640pt below, 32pt above) -> opens below.
        assert!(!suggestions_open_above(true, [24.0, 80.0, 620.0, 40.0], 5, 1, 760.0, 0.0));

        // Render a narrow 340pt suggestion popup containing a look-alike address warning: the
        // warning sits on its own wrapping line so it is never truncated.
        use crate::parts::thread::summary::tests::ReaderTestHost;
        fn popup_view(s: &ReaderTestHost, cx: &mut rune::Cx<ReaderTestHost>) -> El {
            let settings = s.mail.settings();
            let look = theme::begin(cx, false, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(look);
            let inner = people_popup::<ReaderTestHost>(&k, &s.mail, &s.composer, Field::To, "To", "anchor", false)
                .unwrap_or_else(rune::el);
            rune_kit::root(col().key("window").w_full().h_full().child(col().key("anchor").w_full().h(40.0).child(inner)), Vec::new())
        }
        let mut composer = test_composer_with_sig("");
        composer.to.focused = true;
        composer.to.replace_text("alex".to_owned());
        let mut host = ReaderTestHost::writing(composer);
        let people = vec![
            ("Alex Rivera".to_owned(), "alex@northwind.example".to_owned()),
            ("Alex Rivera".to_owned(), "alex@northvvind.example".to_owned()),
        ];
        let doubtful = vec![("alex@northvvind.example".to_owned(), "Not their usual address".to_owned())];
        host.mail.set_people_for_test(people, doubtful);
        let mut rt = rune::Runtime::new(host, popup_view, (340.0, 320.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let els = rt.elements();
        let rect = |key: &str| els.iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect);
        let normal_rect = rect("compose-To-person-alex@northwind.example").expect("normal suggestion");
        let doubt_rect = rect("compose-To-person-alex@northvvind.example").expect("doubtful suggestion");
        let doubt_row = rect("compose-To-doubt-alex@northvvind.example").expect("doubt warning line");
        assert!(doubt_rect[3] > normal_rect[3] + 10.0, "doubt warning must sit on its own line: normal={normal_rect:?} doubt={doubt_rect:?}");
        assert!(doubt_row[3] >= 14.0, "doubt warning line should have full text height: {doubt_row:?}");
    }
}

