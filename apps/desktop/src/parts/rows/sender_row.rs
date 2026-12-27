//! A sender's row (mail/fold.rs): who, how many conversations it stands for, and the newest one's
//! subject. It's the list's own row, so folded and unfolded mail read as one list: the count in a
//! quiet chip and a chevron are all that say there's more behind it. Open, its second half gives
//! way to what's done to all of them, as words that are always there (nothing comes under the
//! pointer), and its conversations stand a step in under it.

use inbox_api::{Ahead, SenderFold};
use inbox_core::LocalClock;
use rune::{Cursor, El, Tx, col, icon, row, text};
use rune_kit::Kit;

use super::column::{self, ROW_TEXT};
use super::split_row;
use super::{RowLook, RowState};
use crate::host::Host;
use crate::icons;
use crate::mail::fold::Act;
use crate::mail::{Event, Item, Mail, dir};
use crate::theme::{self, ty, weight};

/// The type a day to come is set in.
pub fn day_font() -> rune::TextStyle {
    weight(ty::META, 560.0)
}

/// A day to come in a word or two: "Today", "Friday", "29 Dec", "Due Friday", "Due 5 Dec" (a bill's,
/// passed or not), or "Coming up" where no day is known (a parcel on its way). The day and nothing about it: what it is for can be anything.
pub fn day_words(a: Ahead, clock: &LocalClock) -> String {
    let (day, due) = match a {
        Ahead::Day(day) => (day, false),
        Ahead::Due(day) => (day, true),
        // (Never "To pay": an invoice nobody owes says the same words.)
        Ahead::ToPay => return "Due".to_owned(),
        Ahead::Coming => return "Coming up".to_owned(),
    };
    // (A day's noon, so no change of the clocks moves it to the day beside it.)
    let noon = |n: i64| clock.at(n, 12, 0);
    match (day - clock.today(), due) {
        (0, false) => "Today".to_owned(),
        (1, false) => "Tomorrow".to_owned(),
        (0, true) => "Due today".to_owned(),
        (1, true) => "Due tomorrow".to_owned(),
        (2..=6, false) => crate::parts::why::weekday(day).to_owned(),
        (2..=6, true) => format!("Due {}", crate::parts::why::weekday(day)),
        // Passed: the date itself, never a weekday, which would sound like the next one.
        (n @ i64::MIN..=-1, _) => format!("Due {}", clock.day_month(noon(n))),
        (n, false) => clock.list_date(noon(n)),
        (n, true) => format!("Due {}", clock.list_date(noon(n))),
    }
}

/// A day to come, before what it is about.
pub fn day_text(k: &Kit, words: String) -> El {
    text(words).key("ahead").font(day_font()).color(theme::ink(k.dark).text).a11y_hidden()
}

/// "Lumen, 12 conversations, 3 unread, newest Your March receipt, closed": the row, said once.
pub fn spoken(mail: &Mail, s: &SenderFold) -> String {
    let unread = if s.count.unread > 0 { format!(", {} unread", dir::grouped(s.count.unread)) } else { String::new() };
    // As the row shows it: what is still to come, where there is something, else the newest.
    let said = match s.next_ahead() {
        Some(c) => format!("{}: {}", day_words(c.when, mail.clock()), crate::words::subject(&c.subject)),
        None => format!("newest {}", crate::words::subject(&s.subject)),
    };
    format!("{}, {}{unread}, {said}, {}", s.name, crate::mail::clean::count_words(s.count.total), super::spoken_date(mail.clock(), s.newest))
}

/// How many conversations, and how many of them are unread, after the sender's name. ("3 new" on a
/// conversation's row counts its messages.)
fn count(k: &Kit, s: &SenderFold) -> El {
    let i = theme::ink(k.dark);
    let mut r = row().key("fold-count").gap(6.0).center_y().min_w(0.0).child(
        row().key("fold-total").h(17.0).min_w(17.0).px(5.5).center().radius(8.5).fill(i.chip).child(text(dir::grouped(s.count.total)).font(ty::META).color(i.muted)),
    );
    if s.count.unread > 0 && s.count.unread < s.count.total {
        r = r.child(text(format!("{} unread", dir::grouped(s.count.unread))).font(weight(ty::META, 520.0)).color(i.muted));
    }
    r.child(icon(if s.open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 12.0).color(i.faint))
}

/// A quiet word that acts on all of a sender's mail.
fn act<S: Host>(k: &Kit, s: &SenderFold, words: &'static str, what: Act) -> El {
    let i = theme::ink(k.dark);
    let id = s.id.clone();
    k.interactive(
        row()
            .key(format!("fold-act-{words}"))
            .role("button")
            .label(format!("{words}: {}", s.name))
            .h(28.0)
            .px(8.0)
            .center()
            .radius(6.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(text(words).font(weight(ty::META, 520.0)).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press_tx(move |st: &mut S, tx: &mut Tx| {
                // Another sender's word, slid under the pointer this moment: not what was pressed.
                let here = Item::Sender(id.clone());
                if crate::parts::list::meant(st.mail(), &here, tx.clock()).as_ref() == Some(&here) {
                    st.send(Event::Sender(id.clone(), what), tx);
                }
            })
            .on_drag({
                let down_item = Item::Sender(s.id.clone());
                move |st: &mut S, d: &mut rune::Drag, tx: &mut Tx| match d.phase {
                    rune::Phase::Down => st.send(Event::RowPress(Some(down_item.clone())), tx),
                    rune::Phase::Up => st.send(Event::RowRelease, tx),
                    rune::Phase::Move => tx.live_only(),
                }
            }),
    )
}

fn acts<S: Host>(k: &Kit, s: &SenderFold) -> El {
    // The number on the row is what it takes, or it says it leaves some.
    let rest = s.rest().len();
    let done = (rest > 0).then(|| act::<S>(k, s, if rest == s.count.total { "Mark all done" } else { "Mark the rest done" }, Act::Done));
    let mut r = row().key("fold-acts").gap(4.0).ml(-6.0).center_y().children(done);
    if s.count.unread > 0 {
        r = r.child(act::<S>(k, s, "Mark all read", Act::Read));
    }
    r.child(act::<S>(k, s, "Don't fold", Act::Unfold))
}

/// A sender's row, in whichever of the list's two shapes is on.
pub fn sender_row<S: Host>(k: &Kit, mail: &Mail, s: &SenderFold, look: RowLook, state: RowState) -> El {
    let unread = s.count.unread > 0;
    let tone = super::row_tone(k, unread);
    let picked = mail.sender_picked(&s.id);
    let account = s.members.first().map(|m| m.key.account.as_str()).unwrap_or_default();
    let two_line = look.split || look.narrow;
    let size = super::avatar_size(look.density, two_line);
    let avatar = look.avatars.then(|| super::avatar_of(k, mail, account, &s.name, s.addresses.first().map(String::as_str), picked, unread, size).mr(super::avatar_gap(two_line)));
    let name = text(s.name.clone()).key("sender-name").font(weight(ROW_TEXT, tone.sender_weight)).color(tone.sender_color).help_when_truncated(s.name.clone()).truncate().shrink().min_w(0.0);
    let who = row().key("sender").gap(7.0).center_y().min_w(0.0).a11y_hidden().child(name).child(count(k, s));
    let when = text(column::row_date(mail.clock(), s.newest)).key("time").font(ty::META).color(tone.time_color).a11y_hidden();
    // What the soonest thing still to come in them says, after its day, or the newest one; or, open,
    // what's done to all of them (its conversations say the rest).
    let tail = if s.open {
        acts::<S>(k, s)
    } else {
        let coming = s.next_ahead();
        let (subject, preview) = coming.map_or((&s.subject, &s.preview), |c| (&c.subject, &c.preview));
        let preview = column::clean_preview(super::cap_chars(super::own_words(preview, &s.name, subject), 480)).into_owned();
        let subject = column::clean_preview(&crate::words::subject(subject)).into_owned();
        row()
            .key("line")
            .grow(1.0)
            .min_w(0.0)
            .clip_rounded(0.0)
            .gap(8.0)
            .center_y()
            .a11y_hidden()
            .children(coming.map(|c| day_text(k, day_words(c.when, mail.clock()))))
            .child(text(subject.clone()).key("subject").font(ROW_TEXT).color(tone.lead_color).help_when_truncated(subject).truncate().shrink().min_w(0.0))
            .child(text(preview).key("snippet").font(ROW_TEXT).color(tone.tail_color).truncate().grow(1.0).shrink().min_w(0.0))
    };
    let shown = if two_line {
        let top = row().key("top").w_full().h(split_row::LINE).gap(10.0).center_y().child(who.grow(1.0).shrink()).child(when);
        let bottom = row().key("bottom").w_full().h(split_row::BOTTOM_LINE).center_y().child(tail);
        let words = col().key("text").grow(1.0).min_w(0.0).gap(split_row::LINES_GAP).child(top).child(bottom);
        let body = row().key("body").w_full().h_full().center_y().children(avatar).child(words);
        if look.split {
            split_row::framed(k, body, state, look.density, look.avatars)
        } else {
            let divider = super::bottom_divider_el(k, look.density, true, look.avatars);
            column::frame_split_a11y(k, column::row_height(look.density, true), state, body, divider)
        }
    } else {
        let sw = column::sender_width();
        let body = row()
            .key("body")
            .w_full()
            .h_full()
            .center_y()
            .children(avatar)
            // Its name and count may run past the sender's column: a name cut to fit the count
            // would be the one thing the row is about.
            .child(who.min_w(sw).max_w(sw * 1.5).mr(column::sender_gap()))
            .child(row().key("tail").grow(1.0).min_w(0.0).center_y().child(tail))
            .child(row().key("meta").w(column::TIME).justify_end().ml(16.0).child(when));
        let divider = super::bottom_divider_el(k, look.density, false, look.avatars);
        column::frame_split_a11y(k, column::row_height(look.density, false), state, body, divider)
    };
    shown.role("option").label(spoken(mail, s)).expanded(s.open)
}
