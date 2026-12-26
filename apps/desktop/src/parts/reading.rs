//! Newsletters by what the person opens (mail/reading.rs), on the list's place. A row says the
//! count in a sentence, and its three choices are always there as quiet words, the one the count
//! suggests a step stronger. What was chosen, and how it went, takes their place.

use inbox_api::{Advice, NewsletterReading};
use rune::{Cursor, El, TextStyle, Tx, col, row, text};
use rune_kit::Kit;

use crate::app::App;
use crate::host::Host;
use crate::mail::reading::{Act, Part, Stands, row_key};
use crate::mail::{Event, Mail};
use crate::parts::rows::column::{ROW_TEXT, SENDER_READ};
use crate::theme::{self, frame as f, ty, weight};

pub const TITLE: &str = "Newsletters you read";
const HEIGHT: f32 = 62.0;

/// "about 4 a month", "about 1 a day".
pub fn often(per_month: f32) -> String {
    let n = per_month.round().max(1.0);
    if per_month >= 45.0 {
        format!("about {} a day", (per_month / 30.0).round().max(1.0))
    } else if per_month >= 25.0 {
        "about 1 a day".to_owned()
    } else {
        format!("about {n} a month")
    }
}

fn word(k: &Kit, key: String, words: &'static str, label: String, strong: bool, act: Act) -> El {
    word_for::<App>(k, key, words, label, strong, Event::Reading(act))
}

fn word_for<S: Host>(k: &Kit, key: String, words: &'static str, label: String, strong: bool, event: Event) -> El {
    let i = theme::ink(k.dark);
    k.interactive(
        row()
            .key(key)
            .role("button")
            .label(label)
            .h(28.0)
            .px(8.0)
            .center()
            .radius(6.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(text(words).font(weight(ty::META, if strong { 620.0 } else { 460.0 })).color(if strong { i.text } else { i.muted }).group_color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx)),
    )
}

/// True when `reading::foot` owns the single Unsubscribe button for `msg_id` on `key`:
/// `reading_open` matches `msg_id`, no inline reply/forward is hiding the sticky bottom bar,
/// the sender is still `Open` or `Failed` (not Kept/Muted), `r.unsubscribe` and
/// `mail.unsubscribe_of(msg_id)` are present, and no unsubscribe is already in flight or
/// finished (`Sending | Mailing | Done`).
pub fn foot_owns_unsubscribe(mail: &Mail, key: &inbox_api::Key, msg_id: &str) -> bool {
    if *mail.reply() != crate::mail::Reply::Closed {
        return false;
    }
    let Some((_, r, message)) = mail.reading_open(key) else {
        return false;
    };
    if message != msg_id || !matches!(mail.reading_stands(r), Stands::Open | Stands::Failed(_)) {
        return false;
    }
    r.unsubscribe.is_some()
        && mail.unsubscribe_of(msg_id).is_some()
        && !matches!(
            mail.unsub_state(msg_id),
            Some(crate::mail::UnsubState::Sending | crate::mail::UnsubState::Mailing(_) | crate::mail::UnsubState::Done)
        )
}

/// True when the open conversation is a one-way newsletter issue whose bottom Reply button should
/// stay tucked into `•••` / `R`. Lists the user answers (`prized`) and threads with prior replies
/// keep their big Reply button.
pub fn hides_newsletter_reply(mail: &Mail, key: &inbox_api::Key) -> bool {
    let Some((_, r, _)) = mail.reading_open(key) else {
        return false;
    };
    if r.prized {
        return false;
    }
    mail.reader().page.as_ref().is_none_or(|p| p.key != *key || p.messages.len() <= 1)
}

/// An open issue's foot: how much of the newsletter the person reads, and the same three choices.
/// Unsubscribe is the message's own (its question, and what really happened, are at its header).
pub fn foot<S: Host>(k: &Kit, mail: &Mail, key: &inbox_api::Key) -> Option<El> {
    let (n, r, message) = mail.reading_open(key)?;
    let i = theme::ink(k.dark);
    let stands = mail.reading_stands(r);
    let because = if stands == Stands::Muted { "New issues are marked read and done.".to_owned() } else { r.because.clone() };
    let mut out = row().key("reading-foot").gap(2.0).h(30.0).center_y().min_w(0.0).shrink().child(text(because.clone()).font(ty::META).color(i.muted).truncate().shrink().min_w(0.0).mr(6.0).role("status").label(because));
    if let Some(words) = said(&stands) {
        out = out.child(text(words).font(weight(ty::META, 520.0)).color(i.text).px(8.0));
    }
    if matches!(stands, Stands::Open | Stands::Failed(_)) {
        out = out.child(word_for::<S>(k, "reading-foot-keep".into(), "Keep", format!("Keep {}", r.name), false, Event::Reading(Act::Keep(n))));
        out = out.child(word_for::<S>(k, "reading-foot-mute".into(), "Mute", format!("Mute {}", r.name), r.advice == Advice::Mute, Event::Reading(Act::Mute(n))));
        // One calm Unsubscribe for an open newsletter issue (not repeated in the header or AI rail);
        // anchored as `unsubscribe-{message}` so ConfirmUnsubscribe opens right at this button.
        let offered = crate::parts::chips::visible_items(mail).is_some_and(|(_, items)| items.iter().any(|i| i.action.kind == inbox_api::ActionKind::Unsubscribe));
        if foot_owns_unsubscribe(mail, key, &message) && !offered {
            let anchor = format!("unsubscribe-{message}");
            out = out.child(word_for::<S>(k, anchor, "Unsubscribe", format!("Unsubscribe from {}", r.name), r.advice == Advice::Unsubscribe, Event::Unsubscribe(message)));
        }
    } else if stands == Stands::Muted {
        out = out.child(word_for::<S>(k, "reading-foot-unmute".into(), "Unmute", format!("Unmute {}", r.name), false, Event::Reading(Act::Mute(n))));
    } else if stands == Stands::Kept {
        out = out.child(word_for::<S>(k, "reading-foot-unkeep".into(), "Undo", format!("Don't keep {}", r.name), false, Event::Reading(Act::Keep(n))));
    }
    Some(out)
}

/// What a decided row says in its choices' place.
pub fn said(stands: &Stands) -> Option<&'static str> {
    match stands {
        Stands::Open | Stands::Failed(_) => None,
        Stands::Kept => Some("Keeping"),
        Stands::Muted => Some("Muted"),
        Stands::Unsubscribing => Some("Unsubscribing…"),
        Stands::Unsubscribed => Some("Unsubscribed"),
        Stands::PageOpened => Some("Finish on their page"),
    }
}

fn line(k: &Kit, mail: &Mail, n: usize, r: &NewsletterReading) -> El {
    let i = theme::ink(k.dark);
    let stands = mail.reading_stands(r);
    let because = match &stands {
        Stands::Failed(why) => why.clone(),
        Stands::Unsubscribed => "Lists can take two days to stop.".to_owned(),
        Stands::Muted => "New issues are marked read and done.".to_owned(),
        Stands::PageOpened => "Aplos Mail can't tell whether it worked.".to_owned(),
        _ => r.because.clone(),
    };
    let ways = r.unsubscribe.is_some();
    let mut end = row().key(format!("reading-acts-{n}")).gap(2.0).mr(-8.0).center_y();
    if let Some(words) = said(&stands) {
        end = end.child(text(words).font(ty::META).color(i.muted).px(8.0).role("status").label(words));
        if stands == Stands::Muted {
            end = end.child(word(k, format!("reading-unmute-{n}"), "Unmute", format!("Unmute {}", r.name), false, Act::Mute(n)));
        } else if stands == Stands::Kept {
            end = end.child(word(k, format!("reading-unkeep-{n}"), "Undo", format!("Don't keep {}", r.name), false, Act::Keep(n)));
        }
    } else {
        // The one the count suggests is the stronger word; none is while it's too soon to say.
        end = end.child(word(k, format!("reading-keep-{n}"), "Keep", format!("Keep {}", r.name), false, Act::Keep(n)));
        end = end.child(word(k, format!("reading-mute-{n}"), "Mute", format!("Mute {}", r.name), r.advice == Advice::Mute, Act::Mute(n)));
        if ways && let Some((message, _, _)) = &r.unsubscribe {
            // The question opens at this word (Effect::ConfirmUnsubscribe's anchor).
            end = end.child(word(k, format!("unsubscribe-{message}"), "Unsubscribe", format!("Unsubscribe from {}", r.name), r.advice == Advice::Unsubscribe, Act::Unsubscribe(n)));
        }
    }
    let which = mail.reading_which(r, false);
    let shown = if f::width() >= 700.0 { which.clone() } else { mail.reading_which(r, true) };
    let label = format!("{}{}, {because} {}", r.name, which.as_ref().map(|w| format!(", {w}")).unwrap_or_default(), often(r.per_month));
    // How often is the first to go where there's little room, or where the words before it count
    // the same days.
    let how_often = f::width() >= 700.0 && !because.contains("in the last 90 days");
    let avatar = crate::parts::rows::avatar_of(k, mail, &r.account, &r.name, Some(&r.sender), false, true, 30.0).mr(12.0);
    let mut body = row()
        .key(row_key(r))
        .role("option")
        .label(label)
        .w_full()
        .h(HEIGHT - 4.0)
        .pl(14.0)
        .pr(f::end() - f::inset())
        .gap(0.0)
        .radius(theme::depth::row())
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut App, tx: &mut Tx| {
            s.send(Event::Reading(Act::At(n)), tx);
            s.send(Event::Reading(Act::Show), tx);
        })
        .child(avatar)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .a11y_hidden()
                .child(
                    row()
                        .gap(8.0)
                        .min_w(0.0)
                        .center_y()
                        .child(text(r.name.clone()).font(weight(ROW_TEXT, SENDER_READ)).color(i.text).truncate().shrink().min_w(0.0))
                        .children(shown.map(|w| text(w).font(ty::META).color(i.faint).truncate().shrink().min_w(0.0))),
                )
                .child(
                    row()
                        .gap(6.0)
                        .min_w(0.0)
                        .child(text(because).font(ty::META).color(if matches!(stands, Stands::Failed(_)) { k.c.danger.fg } else { i.muted }).truncate().shrink().min_w(0.0))
                        .children(how_often.then(|| text(format!("· {}", often(r.per_month))).font(ty::META).color(i.faint))),
                ),
        )
        .child(end.ml(16.0));
    if !f::touch() {
        body = body.on_pointer_move_local(move |s: &mut App, p: rune::PointerEvent, tx: &mut Tx| s.send(Event::Reading(Act::Point(n, [p.window_x, p.window_y])), tx));
    }
    if n == mail.reading_at() {
        body = theme::craft::lift(body, k.dark, i.list_cursor).focus_selected(true);
    }
    col().key(format!("reading-line-{n}")).w_full().px(f::inset()).py(2.0).child(body)
}

pub fn layer(s: &App, k: &Kit) -> El {
    let mail = &s.mail;
    let i = theme::ink(k.dark);
    let base = col().key("reading-layer").transition(rune::Transition::none()).instant_changes().absolute(0.0, 0.0).w_full().h_full().fill(i.page);
    let rows = mail.reading_rows();
    if rows.is_empty() {
        let words = "No newsletters in the last 90 days.";
        return base.center().pb(80.0).child(text(words).font(ty::UI).color(i.faint).role("status").label(words));
    }
    let mut body = col().key("reading-rows").role("listbox").label(TITLE).w_full().pb(64.0);
    let mut last: Option<Part> = None;
    for (n, (part, r)) in rows.iter().enumerate() {
        if last != Some(*part) {
            let name = part.name();
            body = body.child(row().w_full().h(if last.is_none() { 34.0 } else { 50.0 }).pl(f::inset() + 14.0).pb(6.0).items_end().child(text(name).font(TextStyle::new(12.5, 620.0).lh(16.0)).color(i.faint).role("heading").label(name)));
            last = Some(*part);
        }
        body = body.child(line(k, mail, n, r));
    }
    let scroll = col().key("reading-scroll").w_full().h_full().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).items_center().child(body);
    base.child(k.scroll_bar(scroll))
}
