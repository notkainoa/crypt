//! The default layout's rows. A list with room sets each conversation on one line: who it's from
//! (and how many messages), the subject and the start of the newest message, its marks and its
//! time. A list beside a conversation sets two: who and when, then the summary or the subject and
//! preview. Unread rows render crisp and full-brightness while read rows gently fade to calmer
//! secondary ink and regular weight (no leading unread dot). Days part the list under quiet headings.

pub(super) use inbox_engine::ai::row_line::clean_preview;
use inbox_core::Density;
use inbox_api::{Summary, TriageState};
use rune::{El, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use super::action_pill;
use super::{Lead, RowLook, RowState, RowTone, snippet, thread_label};
use crate::host::Host;
use crate::icons;
use crate::mail::Mail;
use crate::theme::{self, frame as f, ty, weight};

/// The time's column on every row, so nothing before it moves with the time's width ("9:48 AM"
/// against "10:06 PM").
pub(super) const TIME: f32 = 82.0;
/// A row's words (sender, subject, the message's start): Superhuman's proportions in Crypt's
/// type, 13.5 on 18 in a 36 point row (its 12 or 13 on 16 in 36 px).
pub const ROW_TEXT: rune::TextStyle = rune::TextStyle::new(13.5, 400.0).lh(18.0);
/// The sender's weight: regular while read so read rows calm down beside crisp semibold unread rows.
pub const SENDER_READ: f32 = 400.0;
pub const SENDER_UNREAD: f32 = 650.0;
/// A day's heading: small, heavy and quiet, as Superhuman's (12 on 16 at 700, its faintest ink).
const HEADING_TEXT: rune::TextStyle = rune::TextStyle::new(12.5, 620.0).lh(16.0);
/// Between a one-line row's sender and its subject.
const GAP: f32 = 24.0;
/// Between the subject and the message's start (Superhuman's 15 to 20).
const SNIPPET_GAP: f32 = 14.0;

/// How far density moves a measure: `by` less when compact, more when roomy.
fn step(d: Density, by: f32) -> f32 {
    match d {
        Density::Compact => -by,
        Density::Default => 0.0,
        Density::Roomy => by,
    }
}

/// A conversation's row, and every row of its list, the same height in every state: one line in
/// 38 points (34 compact, 42 roomy), its surface 34 inside the lozenge's 2 pt inset so a 24 pt
/// action pill has 5 pt of air above and below it; on a phone's width or in Split view's column
/// two (who and when, then the summary or the subject and the message's start) in 56 (52, 62).
/// The cursor, a pick, hover and the row's own actions never change it: the list's rows are
/// estimated at this height (`parts/list.rs` `estimate`), held headings read it, and a row that
/// grew would move the scroll under the hand.
pub fn row_height(d: Density, two: bool) -> f32 {
    let by = match d {
        Density::Compact => -4.0,
        Density::Default => 0.0,
        Density::Roomy => if two { 6.0 } else { 4.0 },
    };
    let tuned = super::list_dividers_enabled();
    if two {
        (if tuned { 51.0 } else { 56.0 }) + by
    } else {
        (if tuned { 36.0 } else { 38.0 }) + by
    }
}

/// How far a lone filled row's fill (the cursor's, a pick's) stands in from the row's top and
/// bottom, so it reads as a quiet lozenge on the line rather than a slab across the row's pitch.
fn fill_inset() -> f32 {
    if super::list_dividers_enabled() { 1.5 } else { 2.0 }
}

thread_local! {
    static KEYS_DRIVING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The keys are moving the cursor (set by the list as it builds rows; unread here since the row
/// under the pointer is the cursor itself: list.rs state_of).
pub fn set_keys_driving(on: bool) {
    KEYS_DRIVING.with(|k| k.set(on));
}

thread_local! {
    static JOINED: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
}

/// The row being built is picked and so is the row above it, or below it: their fills meet as one
/// band (square corners where they touch), not a stack of separate pills. The list sets it for
/// each row it builds and puts it back after.
pub fn set_joined(above: bool, below: bool) {
    JOINED.with(|j| j.set((above, below)));
}

/// The row's surface: inset from the pane's edges, a faint fill on the cursor's row (once the
/// keys have put it there: list.rs `state_of`), a step quieter while the keys are in the
/// conversation beside it. Nothing under the pointer: no fill and no quick actions (Ryan,
/// 2026-12-02: "I hate this hover activity"); a press opens the row, the keys, its menu and the
/// floating bar (shell/dock.rs) act on it.
///
/// `after` mounts right-aligned interactive siblings (such as always-visible action pills and the
/// fixed time column) directly in `inner` **after** `content.a11y_hidden()`, outside any clipped
/// text container so screen readers, hit testing, and pill keycap shadows stay clean.
fn frame(k: &Kit, height: f32, state: RowState, content: El, after: Vec<El>, divider: Option<El>) -> El {
    let i = theme::ink(k.dark);
    let inset_y = fill_inset();
    // The row's words are its label (thread_label); its parts aren't read again one by one
    // (appearance 42). The keys and the menu do what they do.
    let (above, below) = JOINED.with(std::cell::Cell::get);
    // A lone fill stands in from the row's pitch; picked rows that meet keep one band. The fill's
    // box is the same in every state, joined or not, so nothing in the row moves as a neighbour is
    // picked or the cursor comes beside a pick (polish gate `layout_shift` select: it resized by
    // FILL_INSET and its words moved with it). A joined side paints its inset with the fill's
    // colour instead.
    let fill = match state {
        RowState::Rest => None,
        // Picked: latched flat into the tray, a clear step of ink.
        RowState::Selected => Some(i.selected),
        RowState::Focused => Some(i.list_cursor),
    };
    let mut inner = row()
        .key("row")
        .w_full()
        .h(height - 2.0 * inset_y)
        .pl(super::row_left_pad())
        .pr(f::end() - f::inset())
        .center_y()
        .radius(theme::depth::row())
        .cursor(rune::Cursor::Pointer)
        .child(content.a11y_hidden())
        .children(after);
    let mut joins = Vec::new();
    if let Some(color) = fill {
        // The cursor's row is lifted a hair off the tray (theme::craft::lift) where it stands
        // alone; one that meets picked rows keeps their band's flat fill.
        inner = if state == RowState::Focused && !above { theme::craft::lift(inner, k.dark, color) } else { inner.fill(color) };
        if above || below {
            let r = theme::depth::row();
            let (top, bottom) = (if above { 0.0 } else { r }, if below { 0.0 } else { r });
            inner = inner.corners([top, top, bottom, bottom]);
        }
        let join = |top: bool| el().pin(Some(f::inset()), top.then_some(0.0), Some(f::inset()), (!top).then_some(0.0)).h(inset_y).fill(color).a11y_hidden();
        joins.extend(above.then(|| join(true)));
        joins.extend(below.then(|| join(false)));
    }
    // Slide the removed row before its space closes; joined selection corners stay on the inner row.
    // Whole rows: their room opens and closes on the list's own quick spring, not paced as
    // streaming text is (acceptance S4).
    col().w_full().px(f::inset()).py(inset_y).child(inner).children(joins).children(divider).arrives_whole().transition(crate::shell::turn::row())
}

/// Same visual frame as [`frame`], without wrapping `body` in `a11y_hidden()` so a 2-line row can
/// mark its own text lines `a11y_hidden()` while leaving its right-side action pill sibling live.
pub(super) fn frame_split_a11y(k: &Kit, height: f32, state: RowState, body: El, divider: Option<El>) -> El {
    let i = theme::ink(k.dark);
    let inset_y = fill_inset();
    let (above, below) = JOINED.with(std::cell::Cell::get);
    let fill = match state {
        RowState::Rest => None,
        RowState::Selected => Some(i.selected),
        RowState::Focused => Some(i.list_cursor),
    };
    let mut inner = row()
        .key("row")
        .w_full()
        .h(height - 2.0 * inset_y)
        .pl(super::row_left_pad())
        .pr(f::end() - f::inset())
        .radius(theme::depth::row())
        .cursor(rune::Cursor::Pointer)
        .child(body);
    let mut joins = Vec::new();
    if let Some(color) = fill {
        inner = if state == RowState::Focused && !above { theme::craft::lift(inner, k.dark, color) } else { inner.fill(color) };
        if above || below {
            let r = theme::depth::row();
            let (top, bottom) = (if above { 0.0 } else { r }, if below { 0.0 } else { r });
            inner = inner.corners([top, top, bottom, bottom]);
        }
        let join = |top: bool| el().pin(Some(f::inset()), top.then_some(0.0), Some(f::inset()), (!top).then_some(0.0)).h(inset_y).fill(color).a11y_hidden();
        joins.extend(above.then(|| join(true)));
        joins.extend(below.then(|| join(false)));
    }
    col().w_full().px(f::inset()).py(inset_y).child(inner).children(joins).children(divider).arrives_whole().transition(crate::shell::turn::row())
}

/// A conversation's message in its hold: the seconds it has left, as its notice and its card
/// count them, or "Undoing…" (N1); None once it's going ("Sending…").
pub fn hold_words<'a>(mail: &'a Mail, key: &inbox_api::Key) -> Option<&'a str> {
    mail.sending().iter().find(|s| s.thread.as_ref() == Some(key) && s.state == crate::mail::SendingState::Holding).and_then(|s| s.waiting.as_deref()).filter(|w| crate::words::is_sends_in(w) || *w == crate::words::UNDOING)
}

/// Quiet indicator for inbox rows that haven't been triaged by AI yet (or are pending/stale/failed).
/// Strictly `<= 17 pt` tall so row height never changes. With AI off only a failure is said: the
/// person asked for that one, and nothing else is waiting for AI.
pub(super) fn untriaged_mark(k: &Kit, mail: &Mail, t: &Summary, compact: bool) -> Option<El> {
    if mail.in_sent() || mail.in_drafts() || mail.in_spam(&t.key) || mail.in_trash(&t.key) {
        return None;
    }
    let state = t.triage.as_ref().map(|r| r.state);
    if !mail.ai.sorts_new_mail() && state != Some(TriageState::Failed) {
        return None;
    }
    let (label, tip) = match state {
        None => ("Not sorted", "The AI hasn't sorted this yet. Sort older mail again in Settings › Sorting and AI does it now."),
        Some(TriageState::Pending) => ("Waiting for AI", "The AI sorts this soon."),
        Some(TriageState::Stale) => ("Waiting for AI", "New mail came. The AI looks at it again soon."),
        Some(TriageState::Failed) => ("Not sorted", "The AI couldn't sort this. Press Sort older mail again in Settings › Sorting and AI to try again."),
        Some(TriageState::Ready | TriageState::Seeded) => return None,
    };
    let i = theme::ink(k.dark);
    if compact {
        Some(
            row()
                .key("triage-pending-dot")
                .h(16.0)
                .px(3.0)
                .center()
                .help(crate::parts::tooltip::unless_touch(tip.to_owned()))
                .a11y_hidden()
                .child(el().size(5.0, 5.0).radius(2.5).border(1.0, i.faint)),
        )
    } else {
        Some(
            row()
                .key("triage-pending-pill")
                .h(17.0)
                .px(5.0)
                .gap(4.0)
                .center_y()
                .radius(4.0)
                .border(1.0, i.rule)
                .help(crate::parts::tooltip::unless_touch(tip.to_owned()))
                .a11y_hidden()
                .child(el().size(4.0, 4.0).radius(2.0).fill(i.faint))
                .child(text(label).font(ty::KEY).color(i.faint)),
        )
    }
}

/// A conversation's quiet marks: a draft waiting, an attachment, starred, and any untriaged/pending
/// AI indicator. Which account it's in isn't one of them: the row says that as account_mark says
/// (beside the sender's tooltip, the row's label and the reader: acceptance O2). Returns None when
/// empty so ~85% of rows avoid an empty flexbox node.
///
/// `skip_signin`: true when the fresh sign-in OTP action was already unified into the row's
/// rightmost Primary pill (`action_pill::Plan::has_sign_in`), so it never draws twice.
pub(super) fn marks_with_triage<S: Host>(k: &Kit, mail: &Mail, t: &Summary, skip_signin: bool, compact_triage: bool) -> Option<El> {
    let sending = mail.sending_in(&t.key);
    let draft = sending.is_none() && (t.facts.draft || mail.has_draft(&t.key));
    // A fresh sign-in's own action while several are (parts/signin.rs), unless promoted to a row pill.
    let glance = if skip_signin {
        crate::parts::glance::row_mark(k, mail, t)
    } else {
        crate::parts::signin::row_action::<S>(k, mail, t).or_else(|| crate::parts::glance::row_mark(k, mail, t))
    };
    let back_at = mail.back_at(&t.key);
    let untriaged = untriaged_mark(k, mail, t, compact_triage);
    if sending.is_none() && !draft && back_at.is_none() && glance.is_none() && untriaged.is_none() && !t.facts.attachment && !t.facts.starred && !t.pinned {
        return None;
    }
    let i = theme::ink(k.dark);
    let mut r = row().key("marks").gap(8.0).center_y().a11y_hidden();
    match sending {
        Some(crate::mail::SendingState::Holding) => r = r.child(text(hold_words(mail, &t.key).unwrap_or("Sending…").to_owned()).key("sending").font(weight(ty::META, 520.0)).color(i.muted)),
        Some(crate::mail::SendingState::Waiting) => r = r.child(text("Waiting to send").key("sending").font(weight(ty::META, 520.0)).color(i.muted).help("It goes when the account can be reached. Open Sent to edit it.")),
        Some(crate::mail::SendingState::Scheduled) => r = r.child(text(crate::words::SCHEDULED).key("sending").font(weight(ty::META, 520.0)).color(i.muted).help(crate::words::SCHEDULED_MARK_HELP)),
        Some(_) => r = r.child(text("Not sure it was sent").key("sending").font(weight(ty::META, 560.0)).color(k.c.danger.fg).help("Check again from Drafts.")),
        None if draft => r = r.child(crate::parts::compose::draft_word(k)),
        None => {}
    }
    // Waiting in Reminders: when it comes back, as short as a date, the whole time on hover.
    if let Some(at) = back_at {
        let clock = mail.clock();
        r = r.child(row().key("back-at").gap(4.0).center_y().help(crate::words::comes_back(&clock.when(at))).child(icon(&icons::CLOCK, 13.0).color(i.faint)).child(text(back_date(clock, at)).font(ty::META).color(i.muted)));
    }
    // Quiet untriaged / pending AI indicator when a row has not been triaged yet.
    r = r.children(untriaged);
    // A fresh sign-in code, or a smart card's glyph (parts/glance.rs).
    r = r.children(glance);
    if t.facts.attachment {
        r = r.child(icon(&icons::PAPERCLIP, 14.0).color(i.faint));
    }
    if t.pinned {
        r = r.child(icon(&icons::PIN, 12.0).color(i.muted));
    }
    if t.facts.starred {
        r = r.child(icon(&glyphs::STAR_FILLED, 13.0).color(i.muted));
    }
    Some(r)
}

/// When a waiting reminder comes back, as short as a row's date: the time today, "Tomorrow", the
/// weekday within the week, the date after that.
pub fn back_date(clock: &inbox_core::time::LocalClock, at: i64) -> String {
    // Whole days apart, rounded across a clock change (a 23 or 25 hour day).
    match (clock.day_start(at, 0) - clock.day_start(clock.now_ms, 0) + 43_200_000).div_euclid(86_400_000) {
        ..=0 => clock.time(at),
        1 => crate::words::TOMORROW.to_owned(),
        2..=6 => clock.render("EEE", at),
        _ => clock.list_date(at),
    }
}

/// Its time: the clock today, the weekday this week, the date before that. Never bold: unread
/// shows through crisp primary ink vs gently faded read rows.
/// `headed`: the row sits under a day heading (a mailbox's list, not search's results).
fn time(mail: &Mail, t: &Summary, headed: bool, tone: RowTone) -> El {
    let words = if headed { headed_date(mail, &t.key, t.facts.date) } else { mail.clock().list_date(t.facts.date) };
    text(words).key("time").font(ty::META).color(tone.time_color).a11y_hidden()
}

/// The subject after what the row leads with: a dot between them, but none after a full stop.
fn after(lead: &str, subject: &str) -> String {
    if lead.trim_end().ends_with(['.', '!', '?', '…']) { subject.to_owned() } else { format!("· {subject}") }
}

/// A row's date in the list on screen. Receipts & Records heads its rows by month, which names no
/// day, so yesterday's receipt says "Tue" there: "10:08 PM" would read as today's. So does `Do now`.
pub(crate) fn headed_date(mail: &Mail, key: &inbox_api::Key, date: i64) -> String {
    if crate::mail::receipts_view::is_records_scope(mail.band_scope()) || crate::mail::do_now::holds(mail.list(), key) { mail.clock().list_date(date) } else { row_date(mail.clock(), date) }
}

/// A row's date under its day heading: the time under a heading that names one day (Today,
/// Yesterday), a weekday or a date only under one that spans several ("Earlier this week", a
/// month): never a column of the same "Wed" (appearance 83). The same calendar days as the
/// headings (day_start), so it holds across midnight and a clock change.
pub fn row_date(clock: &inbox_core::time::LocalClock, date: i64) -> String {
    thread_local! {
        static BOUNDS: std::cell::Cell<(i64, i32, inbox_core::time::Zone, u64, i64, i64)> =
            const { std::cell::Cell::new((i64::MIN, 0, inbox_core::time::Zone::System, u64::MAX, 0, 0)) };
    }
    let epoch = inbox_core::time::generation();
    let (yesterday, today) = BOUNDS.with(|c| {
        let (now, off, zone, g, y, t) = c.get();
        if now == clock.now_ms && off == clock.offset_s && zone == clock.zone && g == epoch {
            (y, t)
        } else {
            let y = clock.day_start(clock.now_ms, -1);
            let t = clock.day_start(clock.now_ms, 0);
            c.set((clock.now_ms, clock.offset_s, clock.zone, epoch, y, t));
            (y, t)
        }
    });
    if date >= yesterday && date < today { clock.time(date) } else { clock.list_date(date) }
}

/// Who it's from (the whole address on hover, and the account it's in where several are in
/// view), with how many messages it holds, or how many of them are new where more than one is.
fn sender(k: &Kit, t: &Summary, marks: Marks, sent: bool, account: Option<&str>, initial: Option<&str>, tone: RowTone) -> El {
    let i = theme::ink(k.dark);
    let n = t.facts.messages;
    // The name always: a search that matched only an address says it where the preview is.
    let (words, address) = if sent { super::sent_to(t) } else { super::who(t) };
    // Only the engine's ranges, where the row shows the string they're into: from: marks the
    // sender and nothing else, and an operator still being typed marks nothing (appearance 54).
    let spans = match marks.matches {
        Some(m) if words == t.facts.sender => ranged(k, &words, &m.sender, 0),
        Some(m) if words == t.participants => ranged(k, &words, &m.participants, 0),
        _ => Vec::new(),
    };
    let mut name = text(words).spans(spans).font(weight(ROW_TEXT, tone.sender_weight)).color(tone.sender_color).truncate().shrink().min_w(0.0);
    let tip = match (address, account) {
        (Some(a), Some(acct)) => Some(crate::parts::tooltip::rows([a, crate::words::in_account(acct)])),
        (a, None) => a,
        (None, Some(acct)) => Some(crate::words::in_account(acct)),
    };
    if let Some(tip) = tip {
        name = name.help(tip);
    }
    let count = if t.facts.unread_count > 1 && !sent {
        Some(text(format!("{} new", t.facts.unread_count)).font(weight(ty::META, 520.0)).color(tone.meta_color))
    } else {
        (n > 1).then(|| text(n.to_string()).font(ty::META).color(i.faint))
    };
    // The account's initial (AccountMark::Initial) in a slot of its own before the name: the same
    // slot on every row where it shows, so names line up.
    let initial = initial.map(|c| row().key("account-initial").w(INITIAL).min_w(INITIAL).child(text(c.to_owned()).font(ROW_TEXT).color(tone.meta_color)).a11y_hidden());
    match (count, initial) {
        (None, None) => name.key("sender").min_w(0.0),
        (count, initial) => row().key("sender").gap(6.0).center_y().min_w(0.0).children(initial).child(name).children(count),
    }
}

/// The slot an account's initial takes before the sender's name (AccountMark::Initial).
const INITIAL: f32 = 18.0;

/// How a row says which account a conversation is in, where several accounts are in view (All
/// inboxes). Ryan (2026-12-02), on the bare domains the rows showed in a column of their own: "I
/// don't know what these domains are … we need a better way to represent this". No dots,
/// badges or colour: words in the row's own type and muted ink. The account is said in full in
/// the row's tooltip and label, and under the open conversation's title, whichever this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountMark {
    /// (a) The account's initial before the sender's name, on every row.
    Initial,
    /// (b) The account's name, one quiet word after the preview, before the time, on every row.
    Word,
    /// (c) Nothing for the first account (the drawer's first, the person's main one); the
    /// others' rows end with their account's name as (b) does. The default.
    Exceptions,
}

/// The row's account mark: (c) unless a development build asks for another with
/// INBOX_ROW_ACCOUNT=initial or word, to compare them on the same mail.
pub fn account_mark() -> AccountMark {
    #[cfg(debug_assertions)]
    {
        static MARK: std::sync::OnceLock<AccountMark> = std::sync::OnceLock::new();
        *MARK.get_or_init(|| match inbox_api::lab_var!("INBOX_ROW_ACCOUNT").unwrap_or_default().as_str() {
            "initial" => AccountMark::Initial,
            "word" => AccountMark::Word,
            _ => AccountMark::Exceptions,
        })
    }
    #[cfg(not(debug_assertions))]
    AccountMark::Exceptions
}

/// The account's initial for its row: its name's first letter, or its first two where another
/// account in view starts with the same letter.
fn account_initial(mail: &Mail, name: &str) -> String {
    let first = |n: &str| n.trim().chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    let mine = first(name);
    let clash = mail.directory().accounts.iter().filter(|a| first(&super::short_name(mail, a)) == mine).count() > 1;
    if clash { name.trim().chars().take(2).collect::<String>() } else { mine }
}

/// The account's word at the row's end (AccountMark::Word, and Exceptions for all but the first
/// account), or None.
pub(super) fn account_word(mail: &Mail, t: &Summary, marks: bool) -> Option<String> {
    if !marks {
        return None;
    }
    match account_mark() {
        AccountMark::Initial => None,
        AccountMark::Word => super::account_named(mail, t),
        AccountMark::Exceptions => {
            let first = mail.directory().accounts.first().map(|a| a.info.id.as_str());
            (first != Some(t.key.account.as_str())).then(|| super::account_named(mail, t)).flatten()
        }
    }
}

/// The time's column: the time, always. Done, Remind me, a sign-in's Copy code and the
/// agents' commands (OpenCode) aren't laid over it under the pointer any more: they're keys,
/// the row's menu, and the floating bar (shell/dock.rs).
fn time_column(mail: &Mail, t: &Summary, headed: bool, tone: RowTone) -> El {
    row().key("meta").w(TIME).h_full().center_y().justify_end().child(time(mail, t, headed, tone))
}

/// The room a one-line row's subject and preview share at most, from the list's width as last
/// laid out (0: not known yet): the dot, sender, gaps and time take the rest. Nothing else is
/// kept on every row: the row's own marks and account word take their room from the preview
/// only where it has them.
/// Effective sender column width for 1-line rows: uses a compact proportional share inside
/// Split view's narrow list column so sender + subject + time stay crisp without overflowing.
pub fn sender_width() -> f32 {
    if f::split() {
        (super::split_row::pane_width() * 0.30).clamp(84.0, 140.0).floor()
    } else {
        f::sender()
    }
}

pub(super) fn sender_gap() -> f32 {
    if f::split() { 10.0 } else { GAP }
}

pub fn one_line_room_for(avatars: bool) -> f32 {
    let pane_w = if f::split() { super::split_row::pane_width() } else { f::width() };
    pane_w - super::row_text_x(Density::Default, false, avatars) - sender_width() - sender_gap() - 16.0 - TIME - f::end()
}

pub fn one_line_room() -> f32 {
    one_line_room_for(true)
}

/// Returns `true` only when `subject` is strictly bounded to be narrower than `need_room` pt
/// across platform UI fonts (SF Pro, Segoe UI, Inter); returns `false` to fall back to exact
/// `rune::text::measure` for subjects near the threshold or outside the bounded set.
fn subject_clearly_fits(subject: &str, sz: f32, need_room: f32) -> bool {
    let mut upper = 0.0f32;
    for ch in subject.chars() {
        let w = match ch {
            c if matches!(c as u32, 0x00AD | 0x034F | 0x200B..=0x200F | 0xFE00..=0xFE0F | 0xFEFF | 0xE0100..=0xE01EF) => 0.0,
            ' ' | 'i' | 'l' | 'j' | 't' | 'f' | 'r' | 'I' | '.' | ',' | ':' | ';' | '!' | '\'' | '|' => sz * 0.55,
            'a'..='z' if !matches!(ch, 'm' | 'w') => sz * 0.78,
            c if c.is_ascii() => sz * 1.10,
            c if matches!(c as u32, 0x00A0..=0x024F | 0x2000..=0x2BFF | 0x3000..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x1D400..=0x1D7FF | 0x1F000..=0x1FBFF) => sz * 1.45,
            _ => return false,
        };
        upper += w;
        if upper > need_room {
            return false;
        }
    }
    true
}

/// Returns `true` only when `subject` is strictly bounded to be wider than `need_room` pt
/// across platform UI fonts, avoiding `rune::text::measure` on long subjects during scroll.
fn subject_clearly_overflows(subject: &str, sz: f32, need_room: f32) -> bool {
    let mut lower = 0.0f32;
    for ch in subject.chars() {
        let w = match ch {
            c if matches!(c as u32, 0x00AD | 0x034F | 0x200B..=0x200F | 0xFE00..=0xFE0F | 0xFEFF | 0xE0100..=0xE01EF) => 0.0,
            ' ' | 'i' | 'l' | 'j' | 't' | 'f' | 'r' | 'I' | '.' | ',' | ':' | ';' | '!' | '\'' | '|' => sz * 0.22,
            c if c.is_ascii() => sz * 0.44,
            _ => sz * 0.55,
        };
        lower += w;
        if lower > need_room {
            return true;
        }
    }
    false
}

pub fn thread_row<S: Host>(k: &Kit, mail: &Mail, t: &Summary, look: RowLook, state: RowState) -> El {
    thread_row_marked_amount::<S>(k, mail, t, look, state, Marks::default(), None)
}

/// A conversation's row with an optional right-aligned tabular receipt amount (Receipts & Records).
pub fn thread_row_with_amount<S: Host>(
    k: &Kit,
    mail: &Mail,
    t: &Summary,
    look: RowLook,
    state: RowState,
    receipt_amount: Option<&str>,
) -> El {
    thread_row_marked_amount::<S>(k, mail, t, look, state, Marks::default(), receipt_amount)
}

/// Where a search result is marked: the engine's match ranges, per field.
#[derive(Clone, Copy, Default)]
pub struct Marks<'a> {
    pub matches: Option<&'a inbox_api::Matches>,
}

/// The engine's byte ranges into `text` (less `shift` bytes trimmed off its start) as quiet
/// tinted spans, any that don't fall on characters left out.
pub fn ranged(k: &Kit, text: &str, ranges: &[(usize, usize)], shift: usize) -> Vec<rune::Span> {
    let tint = k.alpha(theme::ink(k.dark).accent, if k.dark { 0.28 } else { 0.18 });
    ranges
        .iter()
        .filter_map(|&(s, e)| {
            let (s, e) = (s.checked_sub(shift)?, e.checked_sub(shift)?.min(text.len()));
            (s < e && text.is_char_boundary(s) && text.is_char_boundary(e)).then(|| rune::Span { bg: Some(tint), bg_pad: 1.0, ..rune::Span::new(s, e) })
        })
        .collect()
}


/// Why a search result matched when nothing its row shows says so.
pub enum Unseen {
    /// Only in this address of someone who wrote in it: said where the preview is, the sender's
    /// name kept in its place (it flipped to the address and back as a search was typed).
    Address(String, Vec<(usize, usize)>),
    /// Only in the address of someone it went to: said where the preview is, the sender in place.
    To(String, Vec<(usize, usize)>),
    /// Only further in the message's text: the preview says so.
    Text,
}

/// A result whose engine ranges mark nothing the row shows, and whose words aren't in it
/// either: the address a word is in, else the message's text. When the engine gives address
/// and body ranges, they replace this guess here and only here.
fn unseen(t: &Summary, found: &Marks, sent: bool) -> Option<Unseen> {
    let _ = t;
    let m = found.matches?;
    if !(m.subject.is_empty() && m.sender.is_empty() && m.participants.is_empty() && m.preview.is_empty()) {
        return None;
    }
    // Why it matched, as the engine says (Matches.addresses and .body), not the app's guess.
    if let Some(a) = m.addresses.first() {
        return Some(if a.sender || sent { Unseen::Address(a.address.clone(), a.ranges.clone()) } else { Unseen::To(a.address.clone(), a.ranges.clone()) });
    }
    m.body.as_ref().map(|_| Unseen::Text)
}

/// A conversation's row with search's matched words marked.
pub fn thread_row_marked<S: Host>(k: &Kit, mail: &Mail, t: &Summary, look: RowLook, state: RowState, found: Marks) -> El {
    thread_row_marked_amount::<S>(k, mail, t, look, state, found, None)
}

fn thread_row_marked_amount<S: Host>(
    k: &Kit,
    mail: &Mail,
    t: &Summary,
    look: RowLook,
    state: RowState,
    found: Marks,
    receipt_amount: Option<&str>,
) -> El {
    // Sent counts nothing as unread (W6).
    let unread = t.facts.unread && !mail.in_sent();
    let tone = super::row_tone(k, unread);
    let subject_font = ROW_TEXT;
    let subject = crate::words::subject(&t.facts.subject);
    let why = unseen(t, &found, mail.in_sent());
    // Matched further in the message: the engine's excerpt of it, with its words marked.
    let excerpt = match (&why, found.matches.and_then(|m| m.body.as_ref())) {
        (Some(Unseen::Text), Some(e)) => Some(e),
        _ => None,
    };
    let preview = match (excerpt, &why) {
        (Some(e), _) => e.text.clone(),
        (None, Some(Unseen::To(a, _))) => format!("To {a}"),
        (None, Some(Unseen::Address(a, _))) => a.clone(),
        _ => {
            // Searching, the whole of it: what matched may be in the part left out below.
            let s = if found.matches.is_some() { t.facts.preview.trim() } else { snippet(t) };
            // A single truncated row line never displays more than ~140 chars even on wide screens;
            // capping unmarked previews avoids shaping hundreds of clipped glyphs per row.
            if found.matches.is_none() && s.len() > 140 {
                let mut end = 140;
                while end > 0 && !s.is_char_boundary(end) {
                    end -= 1;
                }
                s[..end].to_owned()
            } else {
                s.to_owned()
            }
        }
    };
    let (subject_marks, preview_marks) = match found.matches {
        Some(_) if matches!(why, Some(Unseen::To(..))) => {
            let Some(Unseen::To(_, ranges)) = &why else { unreachable!() };
            let after: Vec<(usize, usize)> = ranges.iter().map(|(s, e)| (s + 3, e + 3)).collect();
            (Vec::new(), ranged(k, &preview, &after, 0))
        }
        Some(_) if matches!(why, Some(Unseen::Address(..))) => {
            let Some(Unseen::Address(_, ranges)) = &why else { unreachable!() };
            (Vec::new(), ranged(k, &preview, ranges, 0))
        }
        Some(_) if excerpt.is_some() => (Vec::new(), excerpt.map(|e| ranged(k, &preview, &e.ranges, 0)).unwrap_or_default()),
        Some(m) => {
            // The row shows the preview trimmed; the ranges count from its untrimmed start.
            let shift = t.facts.preview.len() - t.facts.preview.trim_start().len();
            // The engine marks each field by the words that searched it (round 5): plain words
            // everywhere, from: only the sender, subject: only the subject. The app's own
            // filter by the plain words is gone.
            (ranged(k, &subject, &m.subject, 0), ranged(k, &preview, &m.preview, shift))
        }
        None => (Vec::new(), Vec::new()),
    };
    let (subject, preview) = if found.matches.is_none() {
        (clean_preview(&subject).into_owned(), clean_preview(&preview).into_owned())
    } else {
        (subject, preview)
    };
    let searching = found.matches.is_some();
    let lead = super::lead_of(mail, t, searching);
    let height = row_height(look.density, look.narrow);
    let account = if look.marks { super::account_named(mail, t) } else { None };
    let initial = account.as_deref().filter(|_| account_mark() == AccountMark::Initial).map(|n| account_initial(mail, n));
    let word = account_word(mail, t, look.marks);
    let base_plan = action_pill::plan(mail, t, look, searching).for_state(state);

    let (el_out, final_plan) = if look.narrow {
        let amount_reserve = super::receipt_amount_reserve(receipt_amount, unread, 64.0);
        let narrow_room = (f::width() - super::row_text_x(look.density, true, look.avatars) - f::end()).max(0.0);
        let plan = base_plan.fit(look, (narrow_room - amount_reserve).max(0.0));
        let m_el = marks_with_triage::<S>(k, mail, t, plan.has_sign_in(), true);
        let top = row()
            .key("top")
            .w_full()
            .h(19.0)
            .gap(10.0)
            .center_y()
            .a11y_hidden()
            .child(sender(k, t, found, mail.in_sent(), account.as_deref(), initial.as_deref(), tone).grow(1.0).shrink())
            .child(row().gap(10.0).center_y().children(word.clone().map(|w| text(w).key("account-word").font(ty::META).color(tone.meta_color).a11y_hidden())).children(m_el).child(row().key("meta").w(TIME).justify_end().child(time(mail, t, !searching, tone))));
        let words_room = narrow_room - plan.reserve(look) - amount_reserve - super::split_row::warning_room(t);
        let line = match lead {
            Lead::Summary(ai_raw) => {
                let shown = super::strip_repeated_receipt_amount(&clean_preview(super::cap_chars(ai_raw, 320)), receipt_amount);
                let tail_src = super::strip_repeated_receipt_amount(&subject, receipt_amount);
                let tail_subj = (!tail_src.is_empty() && super::subject_adds_context(&tail_src, &shown)).then(|| after(&shown, &tail_src));
                let mut lead_t = text(shown).key("subject").font(subject_font).color(tone.lead_color).help_when_truncated(ai_raw.to_owned());
                lead_t = if tail_subj.is_some() { lead_t.truncate().shrink().min_w(0.0) } else { lead_t.truncate().grow(1.0).shrink().min_w(0.0) };
                row()
                    .key("line")
                    .grow(1.0)
                    .min_w(0.0)
                    .clip_rounded(0.0)
                    .gap(8.0)
                    .center_y()
                    .a11y_hidden()
                    .child(lead_t)
                    .children(tail_subj.map(|s| text(s).key("snippet").font(subject_font).color(tone.tail_color).truncate().grow(1.0).shrink().min_w(0.0)))
            }
            Lead::Subject { summary: Some(ai_raw) } => {
                let shown = super::strip_repeated_receipt_amount(&clean_preview(super::cap_chars(ai_raw, 320)), receipt_amount);
                let subj = super::strip_repeated_receipt_amount(&subject, receipt_amount);
                let line = row().key("line").grow(1.0).min_w(0.0).clip_rounded(0.0).gap(SNIPPET_GAP).center_y().a11y_hidden();
                let said = (!shown.is_empty()).then(|| text(shown).key("snippet").font(subject_font).color(tone.tail_color).help_when_truncated(ai_raw.to_owned()).truncate().shrink().min_w(0.0));
                super::split_row::subject_first(line, &subj, text(subj.clone()).key("subject").font(subject_font).color(tone.lead_color).truncate().shrink().min_w(0.0), said, words_room)
            }
            Lead::Subject { summary: None } => {
                let subj = super::strip_repeated_receipt_amount(&subject, receipt_amount);
                let prev = super::strip_repeated_receipt_amount(&preview, receipt_amount);
                let line = row().key("line").grow(1.0).min_w(0.0).clip_rounded(0.0).gap(SNIPPET_GAP).center_y().a11y_hidden();
                let said = (!prev.is_empty()).then(|| text(prev).key("snippet").font(subject_font).color(tone.tail_color).spans(preview_marks).truncate().shrink().min_w(0.0));
                super::split_row::subject_first(line, &subj, text(subj.clone()).key("subject").font(subject_font).color(tone.lead_color).spans(subject_marks).truncate().shrink().min_w(0.0), said, words_room)
            }
        };
        let line = super::split_row::with_warning(k, t, line);
        let pills = action_pill::cluster::<S>(k, t, look, state, &plan);
        let amount_el = super::receipt_amount_cell(receipt_amount, unread, tone, 64.0).map(|a| a.ml(4.0));
        let bottom = row().key("bottom").w_full().h(22.0).gap(8.0).center_y().child(line).children(pills).children(amount_el);
        let text_col = col().key("text").grow(1.0).min_w(0.0).gap(2.0).child(top).child(bottom);
        let picked = mail.is_picked(&t.key);
        let picking = mail.picking() || picked;
        let body = if look.avatars {
            let avatar = super::row_avatar(k, mail, t, mail.in_sent(), picked, unread, super::avatar_size(look.density, true)).mr(super::avatar_gap(true));
            row().key("body").w_full().h_full().center_y().child(avatar).child(text_col)
        } else {
            let inner_h = height - 2.0 * fill_inset();
            row()
                .key("body")
                .w_full()
                .h_full()
                .pt(((inner_h - 19.0 - 22.0 - 2.0) / 2.0).max(0.0).floor())
                .items_start()
                .children(picking.then(|| super::pick_slot(k, picked, 19.0)))
                .child(text_col)
        };
        let divider = super::bottom_divider_el(k, look.density, true, look.avatars);
        (frame_split_a11y(k, height, state, body, divider), plan)
    } else {
        // The preview/tail shows only when >= 120 pt remain beside the lead words, subtracting
        // account word, marks, and right-aligned action pills from `one_line_room()`.
        let word_w = word.as_deref().map_or(0.0, |w| rune::text::measure(w, &[], ty::META, None).0 + 12.0);
        let word_el = word.map(|w| text(w).key("account-word").font(ty::META).color(tone.meta_color).a11y_hidden());
        let m_el = marks_with_triage::<S>(k, mail, t, base_plan.has_sign_in(), false);
        let amount_reserve = super::receipt_amount_reserve(receipt_amount, unread, 76.0);
        let room_before_pills = one_line_room_for(look.avatars) - word_w - amount_reserve - if m_el.is_some() { 76.0 } else { 0.0 };
        let plan = base_plan.fit(look, room_before_pills);
        let pills_w = plan.reserve(look);
        let room = room_before_pills - pills_w - super::split_row::warning_room(t);
        let tail_fits = |lead_words: &str, gap: f32| -> bool {
            let need_room = room - gap - 120.0;
            if room <= 0.0 || lead_words.is_empty() {
                true
            } else if need_room <= 0.0 {
                false
            } else if subject_clearly_fits(lead_words, subject_font.size, need_room) {
                true
            } else if subject_clearly_overflows(lead_words, subject_font.size, need_room) {
                false
            } else {
                let lead_w = rune::text::measure(lead_words, &[], subject_font, None).0;
                room - lead_w - gap >= 120.0
            }
        };
        let line = match lead {
            Lead::Summary(ai_raw) => {
                let shown = super::strip_repeated_receipt_amount(&clean_preview(super::cap_chars(ai_raw, 320)), receipt_amount);
                let tail_src = super::strip_repeated_receipt_amount(&subject, receipt_amount);
                let show_tail = !tail_src.is_empty() && super::subject_adds_context(&tail_src, &shown) && tail_fits(&shown, 8.0);
                let tail = after(&shown, &tail_src);
                let mut lead_t = text(shown).key("subject").font(subject_font).color(tone.lead_color).help_when_truncated(ai_raw.to_owned()).truncate().shrink().min_w(0.0);
                if !show_tail {
                    lead_t = lead_t.grow(1.0);
                }
                row()
                    .key("line")
                    .grow(1.0)
                    .min_w(0.0)
                    .clip_rounded(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(lead_t)
                    .children(show_tail.then(|| text(tail.clone()).key("snippet").font(subject_font).color(tone.tail_color).truncate().grow(1.0).shrink().min_w(0.0)))
            }
            Lead::Subject { summary: Some(ai_raw) } => {
                let shown = super::strip_repeated_receipt_amount(&clean_preview(super::cap_chars(ai_raw, 320)), receipt_amount);
                let subj = super::strip_repeated_receipt_amount(&subject, receipt_amount);
                let show_tail = tail_fits(&subj, SNIPPET_GAP);
                row()
                    .key("line")
                    .grow(1.0)
                    .min_w(0.0)
                    .clip_rounded(0.0)
                    .gap(SNIPPET_GAP)
                    .center_y()
                    .child(text(subj).key("subject").font(subject_font).color(tone.lead_color).truncate().shrink().min_w(0.0))
                    .children(show_tail.then(|| text(shown).key("snippet").font(subject_font).color(tone.tail_color).help_when_truncated(ai_raw.to_owned()).truncate().grow(1.0).shrink().min_w(0.0)))
            }
            Lead::Subject { summary: None } => {
                let subj = super::strip_repeated_receipt_amount(&subject, receipt_amount);
                let prev = super::strip_repeated_receipt_amount(&preview, receipt_amount);
                let show_tail = tail_fits(&subj, SNIPPET_GAP);
                row()
                    .key("line")
                    .grow(1.0)
                    .min_w(0.0)
                    .clip_rounded(0.0)
                    .gap(SNIPPET_GAP)
                    .center_y()
                    .child(text(subj).key("subject").font(subject_font).color(tone.lead_color).spans(subject_marks).truncate().shrink().min_w(0.0))
                    .children(show_tail.then(|| text(prev).key("snippet").font(subject_font).color(tone.tail_color).spans(preview_marks).truncate().grow(1.0).shrink().min_w(0.0)))
            }
        };
        let line = super::split_row::with_warning(k, t, line);
        let picked = mail.is_picked(&t.key);
        let picking = mail.picking() || picked;
        let mut content = row().key("body").grow(1.0).min_w(0.0).h_full().center_y();
        if look.avatars {
            let avatar = super::row_avatar(k, mail, t, mail.in_sent(), picked, unread, super::avatar_size(look.density, false)).mr(super::avatar_gap(false));
            content = content.child(avatar);
        } else if picking {
            content = content.child(super::pick_slot(k, picked, 20.0));
        }
        let sw = sender_width();
        content = content
            .child(sender(k, t, found, mail.in_sent(), account.as_deref(), initial.as_deref(), tone).w(sw).min_w(sw).mr(sender_gap()))
            .child(line);
        if word_el.is_some() || m_el.is_some() {
            content = content.child(row().gap(12.0).ml(12.0).h_full().center_y().children(word_el).children(m_el));
        }
        // Mount visible 0/1/2 pills (always-visible fresh codes/magic links, or hover/selection-
        // revealed suggested pills) and fixed time column as siblings AFTER `content.a11y_hidden()`,
        // outside `line`'s `clip_rounded(0.0)` so pill keycap shadows and hit areas stay clean.
        let pills_el = action_pill::cluster::<S>(k, t, look, state, &plan);
        let amount_el = super::receipt_amount_cell(receipt_amount, unread, tone, 76.0);
        let time_gap = if pills_el.is_some() || amount_el.is_some() { action_pill::CLUSTER_GAP } else { 16.0 };
        let mut after: Vec<El> = Vec::with_capacity(3);
        if let Some(p) = pills_el {
            after.push(p.ml(action_pill::CLUSTER_GAP));
        }
        if let Some(a) = amount_el {
            after.push(a.ml(12.0));
        }
        after.push(time_column(mail, t, !searching, tone).ml(time_gap).a11y_hidden());
        let divider = super::bottom_divider_el(k, look.density, false, look.avatars);
        (frame(k, height, state, content, after, divider), plan)
    };
    el_out
        .role("option")
        .label(action_pill::spoken_label(super::with_spoken_amount(thread_label(mail, t, look.marks), receipt_amount), &final_plan))
        .description(super::description_of(mail, t, searching))
}

/// A stack (bundles are off in the default layout; kept for an older route): its name, how many
/// conversations it holds and who they're from.
pub fn stack_row(k: &Kit, s: &inbox_api::Stack, density: Density, state: RowState) -> El {
    let i = theme::ink(k.dark);
    let (name, unread, total) = (s.name, s.count.unread, s.count.total);
    let tone = super::row_tone(k, unread > 0);
    let label = format!("{name}, {}, {unread} unread", crate::words::plural(total, "{n} conversation", "{n} conversations"));
    let content = row()
        .key("body")
        .w_full()
        .h_full()
        .center_y()
        .child(
            row()
                .key("name")
                .w(f::sender())
                .min_w(f::sender())
                .gap(6.0)
                .center_y()
                .child(text(name.to_owned()).font(weight(ROW_TEXT, tone.sender_weight)).color(tone.sender_color).truncate().shrink())
                .child(text(total.to_string()).font(ty::META).color(i.faint)),
        )
        .child(el().w(GAP))
        .child(text(s.senders.join(", ")).key("senders").font(ROW_TEXT).color(tone.tail_color).truncate().grow(1.0).shrink());
    frame(k, row_height(density, false), state, content, Vec::new(), super::bottom_divider_el(k, density, false, false)).role("option").label(label)
}

/// The row that holds back the rest of a section ("21 more"), for an older route.
pub fn more_row(k: &Kit, hidden: usize, unread: usize, density: Density, state: RowState) -> El {
    let i = theme::ink(k.dark);
    let label = format!("{hidden} more {}, {unread} unread", if hidden == 1 { "conversation" } else { "conversations" });
    let content = row()
        .key("body")
        .w_full()
        .h_full()
        .gap(10.0)
        .center_y()
        .child(text(format!("{hidden} more")).font(weight(ROW_TEXT, 520.0)).color(i.muted))
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(i.faint));
    frame(k, row_height(density, false), state, content, Vec::new(), super::bottom_divider_el(k, density, false, false)).role("option").label(label)
}

/// A day's heading ("Today", "Earlier this week", "October"): quiet, on the rows' text edge,
/// with more air above than below so it belongs to what follows.
pub fn header_row(k: &Kit, label: &str, first: bool, density: Density) -> El {
    header_row_aligned(k, label, first, density, true)
}

/// A day's heading aligned to either the circular avatar edge (`avatars = true`) or the text-only
/// ledger edge (`avatars = false`, e.g. Receipts & Records).
pub fn header_row_aligned(k: &Kit, label: &str, first: bool, density: Density, avatars: bool) -> El {
    let i = theme::ink(k.dark);
    let gap = if super::list_dividers_enabled() { 18.0 } else { 22.0 };
    let top = if first { 2.0 } else { gap + step(density, 4.0) };
    let heading = heading_strip(avatars).role("heading").label(label.to_owned()).child(text(label.to_owned()).font(HEADING_TEXT).color(i.faint).a11y_hidden());
    // Its key names the row under it, so mail landing above that row makes a new heading: gone the
    // frame it's replaced, never fading beside its replacement (a second "Today" for two frames).
    // One whose first row the person took out keeps its key (mail::List::kept_headings).
    col().w_full().h(top + 28.0).pt(top).child(heading).arrives_whole().transition(rune::Transition::none())
}

/// A day heading's strip: the bottom `HEADING_STRIP` points of its row, the label on its foot.
fn heading_strip(avatars: bool) -> El {
    row().h(HEADING_STRIP).pl(super::heading_x(avatars)).items_end().pb(6.0)
}

/// How tall a day heading's strip is: the part of its row that holds at the list's top.
pub const HEADING_STRIP: f32 = 28.0;

/// The copy of a day's heading strip held at the list's top while its day scrolls under it
/// (parts/list.rs `held_days`): the same strip on the page's own colour, so rows pass under it
/// and it covers its own row's strip exactly where that one stands. Not read out: the row's
/// heading is.
pub fn held_heading(k: &Kit, label: &str) -> El {
    held_heading_aligned(k, label, true)
}

/// Held day heading aligned to match [`header_row_aligned`].
pub fn held_heading_aligned(k: &Kit, label: &str, avatars: bool) -> El {
    let i = theme::ink(k.dark);
    heading_strip(avatars).w_full().fill(i.page).a11y_hidden().child(text(label.to_owned()).font(HEADING_TEXT).color(i.faint))
}

/// What an emptied list shows: that it's empty, or where its first sync stands.
pub fn empty_row(k: &Kit, note: Option<&str>) -> El {
    empty_row_aligned(k, note, true)
}

/// Emptied list row aligned to either the avatar edge (`avatars = true`) or text edge (`avatars = false`).
pub fn empty_row_aligned(k: &Kit, note: Option<&str>, avatars: bool) -> El {
    let i = theme::ink(k.dark);
    let line = row().h(46.0).pl(super::heading_x(avatars)).center_y().child(text(note.unwrap_or("No conversations").to_owned()).font(ROW_TEXT).color(i.muted).role("status"));
    col().w_full().pt(16.0).child(line)
}
