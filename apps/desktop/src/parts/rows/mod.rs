//! List rows: the rows' states, unread/read typography & fade hierarchy, hover actions, and how
//! the list builds them; the template is `column`'s.

pub mod action_pill;
pub mod column;
pub mod needs_row;
pub mod sender_row;
pub mod split_row;

use inbox_core::{Density, RowTemplate};
use inbox_api::Summary;
use rune::{El, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::layout::Layout;
use crate::theme;

/// How rows look in the list that holds them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowLook {
    pub layout: Layout,
    pub density: Density,
    pub template: RowTemplate,
    /// More than one account is in view, so rows' labels and senders' tooltips name the account.
    pub marks: bool,
    /// The list's section and date headings show (Column hides date headings where its days
    /// already hang in the margin).
    pub headings: bool,
    /// The list has less room than the full row wants: three lines a row.
    pub narrow: bool,
    /// The list is Split view's column: its rows are `split_row`'s.
    pub split: bool,
    /// Needs you's own list: its rows are `needs_row`'s.
    pub needs: bool,
    /// Show circular sender avatars on rows (disabled in Receipts & Records for clean ledger rows).
    pub avatars: bool,
}

/// Where the row is with the list's cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowState {
    Rest,
    /// Under the cursor while keys act elsewhere (the reader, an overlay).
    Selected,
    /// Under the cursor, and keys act on the list.
    Focused,
}

/// Subtle opacity softening applied to circular sender avatars on read rows so unread rows pop
/// cleanly while read rows recede gently (Avec-inspired, never applied to picked check circles).
/// No lower than this: at 0.8 the initials on the palest discs drop under 4.5:1 on a light page.
pub const READ_AVATAR_OPACITY: f32 = 0.82;

/// Visual tone for a conversation row's unread vs read hierarchy (Avec-inspired):
/// - **Unread:** crisp full-brightness primary text (`i.text`), semibold sender weight, legible
///   secondary preview/tail (`i.muted`), and full-opacity circular avatar.
/// - **Read:** noticeably calmer, gently faded hierarchy — regular-weight `i.muted` sender,
///   `i.faint` lead/preview/metadata, and softened circular avatar (`READ_AVATAR_OPACITY`),
///   keeping >= 4.5:1 WCAG AA contrast across OpenCode, Soft, and Avec in Dark & Light modes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowTone {
    pub sender_color: rune::Color,
    pub sender_weight: f32,
    pub lead_color: rune::Color,
    pub tail_color: rune::Color,
    pub meta_color: rune::Color,
    pub time_color: rune::Color,
    pub avatar_opacity: f32,
}

/// Computes the unread or read visual hierarchy for a conversation row.
pub fn row_tone(k: &Kit, unread: bool) -> RowTone {
    let i = theme::ink(k.dark);
    if unread {
        RowTone {
            sender_color: i.text,
            sender_weight: column::SENDER_UNREAD,
            lead_color: i.text,
            tail_color: i.muted,
            meta_color: i.muted,
            time_color: i.muted,
            avatar_opacity: 1.0,
        }
    } else {
        RowTone {
            sender_color: i.muted,
            sender_weight: column::SENDER_READ,
            lead_color: i.faint,
            tail_color: i.faint,
            meta_color: i.faint,
            time_color: i.faint,
            avatar_opacity: READ_AVATAR_OPACITY,
        }
    }
}

/// Leading horizontal padding inside a row's fill: balanced against the trailing edge without a
/// dead unread-dot gutter (desktop: 6pt inset + 14pt pad = 20pt; phone: 4pt + 10pt = 14pt).
pub(super) fn row_left_pad() -> f32 {
    if theme::frame::phone() { 10.0 } else { 14.0 }
}

/// X coordinate (from the list's left edge) where every row's leading content starts (circular
/// avatar on avatar lists, or sender text on text-only ledger lists like Receipts & Records).
pub(super) fn lead_x() -> f32 {
    theme::frame::inset() + row_left_pad()
}

/// X coordinate (from the list's left edge) where every row's circular avatar sits.
pub(super) fn avatar_x() -> f32 {
    lead_x()
}

/// X coordinate (from the list's left edge) where sticky section, day, and month headings sit:
/// flush with the row's leading edge (`lead_x()`) across both avatar lists and Receipts & Records.
pub(crate) fn heading_x(_avatars: bool) -> f32 {
    lead_x()
}

/// Circular sender avatar diameter for a row of `density` and 2-line vs 1-line layout.
pub(super) fn avatar_size(density: Density, two_line: bool) -> f32 {
    if two_line {
        match density {
            Density::Compact => 28.0,
            Density::Default | Density::Roomy => 30.0,
        }
    } else {
        match density {
            Density::Compact => 20.0,
            Density::Default => 22.0,
            Density::Roomy => 24.0,
        }
    }
}

/// Horizontal gap between the circular avatar and the sender/text column.
pub(super) fn avatar_gap(two_line: bool) -> f32 {
    if theme::frame::phone() {
        10.0
    } else if two_line {
        12.0
    } else {
        10.0
    }
}

/// X coordinate (from the list's left edge) where the row's sender/text column starts.
pub(super) fn row_text_x(density: Density, two_line: bool, avatars: bool) -> f32 {
    if avatars {
        avatar_x() + avatar_size(density, two_line) + avatar_gap(two_line)
    } else {
        lead_x()
    }
}

/// Compact multi-select checkmark slot shown on text-only ledger rows (`!look.avatars`, e.g.
/// Receipts & Records) ONLY while multi-selection is active (`mail.picking() || picked`), so
/// normal reading keeps a clean left margin with zero dead dot gutter.
pub(super) fn pick_slot(k: &Kit, picked: bool, slot_h: f32) -> El {
    let w = 18.0;
    let mut slot = row().key("pick-slot").w(w).min_w(w).h(slot_h).mr(6.0).center().a11y_hidden();
    if picked {
        let i = theme::ink(k.dark);
        slot = slot.child(icon(&glyphs::CHECK_SMALL, 14.0).key("pick-check").color(i.accent).transition(rune::Transition::none()));
    }
    slot
}

fn sender_hue(seed: &str) -> f32 {
    let h = seed
        .bytes()
        .fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    (h % 360) as f32
}

pub(super) fn sender_initials(name: &str, address: Option<&str>) -> String {
    let from_name = inbox_core::format::initials(name);
    if !from_name.is_empty() {
        return from_name;
    }
    if let Some(addr) = address {
        let from_addr = inbox_core::format::initials(addr);
        if !from_addr.is_empty() {
            return from_addr;
        }
    }
    "?".to_owned()
}

/// Resolves the primary display name and email address to represent a thread row's circular avatar:
/// - In Sent: the first non-`me` recipient.
/// - Elsewhere: the first non-`me` sender, else the first non-`me` participant, else the account's
///   owner (for self-emails, avoiding `"M"` for `"me"`).
pub(super) fn avatar_target(mail: &crate::mail::Mail, s: &Summary, sent: bool) -> (String, Option<String>) {
    let pick = if sent {
        s.people.iter().find(|p| !p.me)
    } else {
        s.people.iter().find(|p| !p.me && p.sender).or_else(|| s.people.iter().find(|p| !p.me))
    };
    if let Some(p) = pick {
        let name = without_relay(&p.name).trim();
        let display = if name.is_empty() {
            without_relay(&s.lead).trim().to_owned()
        } else {
            name.to_owned()
        };
        let addr = p.address.clone().or_else(|| s.facts.sender_address.clone());
        return (display, addr);
    }
    if !s.people.is_empty() && s.people.iter().all(|p| p.me) {
        if let Some(acct) = mail.directory().account(&s.key.account) {
            let owner = acct.info.owner.trim();
            let display = if !owner.is_empty() {
                owner.to_owned()
            } else {
                acct.info.name.trim().to_owned()
            };
            let addr = acct.info.address.clone().or_else(|| s.facts.sender_address.clone());
            if !display.is_empty() {
                return (display, addr);
            }
        }
    }
    let fallback_name = {
        let l = without_relay(&s.lead).trim();
        if !l.is_empty() {
            l.to_owned()
        } else {
            without_relay(&s.facts.sender).trim().to_owned()
        }
    };
    (fallback_name, s.facts.sender_address.clone())
}

/// Circular sender avatar / brand logo for inbox & search rows (Avec-style):
/// - When the row is multi-selected (`picked`), swaps cleanly in place to a filled accent circle
///   with a crisp white checkmark (zero horizontal shift, full opacity).
/// - Otherwise uses Contacts / BIMI / Gravatar pictures and built-in brand logos (`mail::faces`),
///   falling back to a crisp deterministic tinted initials circle (`theme::face`), softened to
///   `READ_AVATAR_OPACITY` on read rows so unread rows stand out at a glance.
pub(super) fn row_avatar(k: &Kit, mail: &crate::mail::Mail, s: &Summary, sent: bool, picked: bool, unread: bool, size: f32) -> El {
    let (name, address) = if picked { (String::new(), None) } else { avatar_target(mail, s, sent) };
    avatar_of(k, mail, &s.key.account, &name, address.as_deref(), picked, unread, size)
}

/// The same circle for a name and address of `account`'s mail (a sender's row has no conversation
/// of its own to take them from).
#[allow(clippy::too_many_arguments)]
pub(crate) fn avatar_of(k: &Kit, mail: &crate::mail::Mail, account: &str, sender_name: &str, sender_address: Option<&str>, picked: bool, unread: bool, size: f32) -> El {
    use crate::mail::faces::Face;
    let i = theme::ink(k.dark);
    let r = size / 2.0;
    if picked {
        let check = if size >= 28.0 { 14.0 } else { 12.0 };
        return row()
            .key("row-avatar")
            .size(size, size)
            .min_w(size)
            .min_h(size)
            .radius(r)
            .center()
            .fill(i.accent)
            .a11y_hidden()
            // The accent is pale on a dark page: the tick takes the page's own dark there.
            .child(icon(&glyphs::CHECK_SMALL, check).key("pick-check").color(if k.dark { i.page } else { rune::Color::WHITE }).transition(rune::Transition::none()));
    }
    let addr = sender_address
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| if sender_name.contains('@') { sender_name.trim() } else { "" });
    let round_clip = |e: El| {
        e.key("row-avatar")
            .size(size, size)
            .min_w(size)
            .min_h(size)
            .radius(r)
            .clip_rounded(r)
            .center()
            .a11y_hidden()
    };

    let avatar = match crate::mail::faces::face(mail, account, addr) {
        Face::Picture(px, [w, h]) if w > 0.0 && h > 0.0 => {
            let scale = (size / w).max(size / h);
            round_clip(el()).child(el().size((w * scale).round(), (h * scale).round()).pixels(&px))
        }
        Face::Brand(provider) => {
            if provider == crate::parts::mark::Provider::Google && !cfg!(target_arch = "wasm32") {
                round_clip(row())
                    .fill(rune::Color::WHITE)
                    .border(1.0, i.rule)
                    .child(icon(&crate::logos::GOOGLE, (size * 0.6).round()).color(rune::Color::BLACK).a11y_hidden())
            } else {
                round_clip(el()).child(crate::parts::mark::provider_mark(k, provider, size))
            }
        }
        _ => {
            let seed = if !addr.is_empty() {
                addr.to_ascii_lowercase()
            } else {
                sender_name.trim().to_ascii_lowercase()
            };
            let (bg, fg) = theme::face(k.dark, sender_hue(&seed));
            let letters = sender_initials(sender_name, sender_address);
            let two_chars = letters.chars().count() > 1;
            let font_size = if size >= 30.0 {
                if two_chars { 11.5 } else { 13.0 }
            } else if size >= 26.0 {
                if two_chars { 11.0 } else { 12.5 }
            } else if size >= 22.0 {
                if two_chars { 9.0 } else { 10.5 }
            } else if two_chars {
                8.5
            } else {
                9.5
            };
            row()
                .key("row-avatar")
                .size(size, size)
                .min_w(size)
                .min_h(size)
                .radius(r)
                .center()
                .fill(bg)
                .a11y_hidden()
                .child(text(letters).font(rune::TextStyle::new(font_size, 620.0).lh(size)).color(fg))
        }
    };
    if unread { avatar } else { avatar.opacity(READ_AVATAR_OPACITY) }
}

/// Which of the person's addresses the conversation's newest message came to, when the row
/// should say it (docs/style.md "Which of your addresses"): an account with more than one
/// address, and not its default. The engine's row fact for it is asked for (round 15); until
/// it lands nothing is said. Wire it here: Summary's arriving address, compared case-insensitively
/// with the account's identities (the one with `default` is never said).
pub fn arrived_at(mail: &crate::mail::Mail, s: &Summary) -> Option<String> {
    let arrived: Option<&str> = s.facts.arrived_at.as_deref();
    let a = mail.directory().account(&s.key.account)?;
    let address = arrived?;
    let several = a.identities.len() > 1;
    let default = a.identities.iter().any(|i| i.default && i.address.eq_ignore_ascii_case(address));
    (several && !default).then(|| address.to_ascii_lowercase())
}

/// A row's date as it's said: the row shows yesterday's by its time, under a heading that names the day.
fn spoken_date(clock: &inbox_core::time::LocalClock, date: i64) -> String {
    let (shown, whole) = (column::row_date(clock, date), clock.list_date(date));
    if shown == whole { whole } else { format!("Yesterday, {shown}") }
}

/// "Unread, starred, Marcus, Q3 plan, 09:14": what a screen reader says for a conversation's row.
/// `marks`: several accounts are in view, so its label names the account too ("…, unread, in beta").
pub fn thread_label(mail: &crate::mail::Mail, s: &Summary, marks: bool) -> String {
    // Short enough to hear row after row: who, the subject, when, then its state (Unread,
    // Starred, a draft, attachments). The preview is the row's description, read after a pause
    // (VoiceOver's hint), not with every row (round 6).
    let clock = mail.clock();
    let n = s.facts.messages;
    // Who, in the row's own words (the sender's name, not a relay's: appearance 84).
    let who = if mail.in_sent() { sent_to(s).0 } else { who(s).0 };
    let mut parts: Vec<String> = vec![if n > 1 { format!("{who}, {n} messages") } else { who }, crate::words::subject(&s.facts.subject), spoken_date(clock, s.facts.date)];
    if s.facts.unread {
        parts.push("unread".into());
    }
    if s.pinned {
        parts.push("pinned".into());
    }
    if s.watched {
        parts.push("watched".into());
    }
    if s.facts.starred {
        parts.push("starred".into());
    }
    // A draft on the server or one kept here (the row shows "Draft" for either; entry 24).
    if s.facts.draft || mail.has_draft(&s.key) {
        parts.push("draft".into());
    }
    if s.facts.attachment {
        parts.push("with attachments".into());
    }
    if let Some(at) = mail.back_at(&s.key) {
        parts.push(crate::words::comes_back(&clock.when(at)));
    }
    // A fresh sign-in: its code, spoken, or that it's a link (mail/signin.rs).
    if let Some(f) = mail.signin_fresh(&s.key) {
        parts.push(crate::parts::signin::spoken_label(mail, &f));
    }
    if let Some(to) = arrived_at(mail, s) {
        parts.push(crate::words::arrived_to(&to));
    }
    if marks && let Some(name) = account_named(mail, s) {
        parts.push(crate::words::in_account(&name));
    }
    // The warning first: it changes how the rest is heard.
    if let Some(warning) = &s.warning {
        parts.insert(0, format!("Warning: {warning}"));
    }
    parts.join(", ")
}

/// The account a conversation is in, as its row's label and tooltip name it: by its address when
/// another account has the same name (two "Gmail"s).
pub fn account_named(mail: &crate::mail::Mail, s: &Summary) -> Option<String> {
    mail.directory().account(&s.key.account).map(|a| short_name(mail, a))
}

/// An account's name as rows say it: its name, or its address where another account has the
/// same name.
pub fn short_name(mail: &crate::mail::Mail, a: &inbox_api::Account) -> String {
    let shared = mail.directory().accounts.iter().filter(|x| x.info.name.trim().eq_ignore_ascii_case(a.info.name.trim())).count() > 1;
    if shared { a.info.address.clone().unwrap_or_else(|| a.info.name.clone()) } else { a.info.name.clone() }
}

/// What a row's preview says, for assistive technology to read on request (its description).
pub fn thread_description(s: &Summary) -> String {
    snippet(s).trim().chars().take(200).collect()
}

/// The row's description with the AI's summary where the row says one (`lead_of`), else its
/// preview: a screen reader reads the same words the row leads with.
pub fn description_of(mail: &crate::mail::Mail, s: &Summary, searching: bool) -> String {
    match lead_of(mail, s, searching) {
        Lead::Summary(words) | Lead::Subject { summary: Some(words) } => words.trim().chars().take(200).collect(),
        Lead::Subject { summary: None } => thread_description(s),
    }
}

/// What a row's words lead with: the AI's one-line summary, or Crypt's subject and preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lead<'a> {
    /// The summary first, in the row's strongest ink; the subject after it where there is room.
    Summary(&'a str),
    /// The subject first as it always was; the summary, where there is one, in the preview's place.
    Subject { summary: Option<&'a str> },
}

/// The summary a row may say: the engine decided it (or kept it as it was while it decides
/// again), the person has row summaries on, and nothing doubts it: not a message that looks like
/// someone it isn't, not Sent. Search results also show 1-line AI summaries when available,
/// falling back to subject/snippet only when no summary exists.
/// Pending, failed, absent or off: nothing, and the row is exactly what it was. Never a
/// placeholder, a shimmer or an error.
pub fn summary_of<'a>(mail: &crate::mail::Mail, s: &'a Summary, _searching: bool) -> Option<&'a str> {
    if s.impostor.is_some() || mail.in_sent() || !mail.settings().ai_row_summaries || !action_pill::says(s) {
        return None;
    }
    let row = s.triage.as_ref()?;
    let words = row.short_summary.as_deref().map(str::trim).filter(|w| !w.is_empty())?;
    // The message's own first words, cut short, aren't a summary of it: the subject leads instead,
    // with more of the message after it.
    if copies(without_sender(words, &s.facts.sender), &s.facts.preview) {
        return None;
    }
    // With AI off the only lines are this computer's guesses: it says a fact it read, or nothing.
    if !mail.ai.sorts_new_mail() && guessed_here(row) && !states_a_fact(words, s) {
        return None;
    }
    // Nothing but the name in it, or the name and an ellipsis: the subject says more.
    Some(without_masthead(without_sender(words, &s.facts.sender), &s.facts.sender)).filter(|w| w.chars().any(char::is_alphanumeric))
}

/// Whether no model had a part in a row's line: this computer wrote it from the message.
pub(crate) fn guessed_here(row: &inbox_api::ThreadTriageRow) -> bool {
    use inbox_api::DecidedBy;
    matches!(row.decided_by, DecidedBy::Facts | DecidedBy::Heuristic | DecidedBy::KindMemory)
}

/// Whether a line this computer wrote says something it read as a fact: a code, a parcel, a trip or
/// a booking, what a receipt was paid, or an invoice with its date. Any other is a sentence lifted
/// from the message ("Perfect") or an amount that may mean something else ("$2,820 payment due" on a
/// budget being discussed), and the subject says more.
fn states_a_fact(words: &str, s: &Summary) -> bool {
    use crate::mail::glance::Glance;
    match crate::mail::smart::of_row(s) {
        Some(Glance::Code(_)) => words.starts_with("Code "),
        Some(Glance::Package(_) | Glance::Flight(_) | Glance::Booking(_)) => true,
        Some(Glance::Total(_)) => words.contains(" paid") || words.contains("invoice due "),
        None => false,
    }
}

/// Whether `words` are only the start of the message (`preview`), word for word, whether or not they
/// were cut short.
fn copies(words: &str, preview: &str) -> bool {
    let words: Vec<&str> = words.trim_end_matches(['…', '.', ' ']).split_whitespace().collect();
    let mut from = preview.split_whitespace();
    // The last word may have lost its end or its comma.
    !words.is_empty() && words.iter().enumerate().all(|(n, w)| from.next().is_some_and(|p| p == *w || n + 1 == words.len() && p.starts_with(w.trim_end_matches([',', ';', ':']))))
}

/// A preview without the subject at its start, which the row has just said ("On leaving things
/// unfinished  On leaving things unfinished There is a drawer…"); empty when it says no more. Whole
/// where the subject only begins a sentence ("Lunch on Friday" under "Lunch").
fn without_subject<'a>(words: &'a str, subject: &str) -> &'a str {
    let subject = subject.trim();
    if subject.is_empty() || !words.get(..subject.len()).is_some_and(|w| w.eq_ignore_ascii_case(subject)) {
        return words;
    }
    let rest = &words[subject.len()..];
    let left = rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '!' | '?' | ':' | '·' | '|' | '-' | '–' | '—'));
    let marked = subject.ends_with(['.', '!', '?', ':', '…']);
    let goes_on = rest.starts_with(char::is_alphanumeric) || left.starts_with(char::is_lowercase) || (!marked && !left.is_empty() && !subject.contains(char::is_whitespace));
    if goes_on { words } else { left }
}

/// What a message's first words (`preview`) add to a row that shows its sender and subject already:
/// the words without a newsletter's masthead, and without the sender's name and the subject where the
/// message's own heading says them again. Nothing, when that's all they are.
pub(super) fn own_words<'a>(preview: &'a str, sender: &str, subject: &str) -> &'a str {
    let words = without_masthead(without_letterhead(without_tail(preview.trim(), sender), sender), sender);
    let told = without_subject(words, subject);
    if told.len() < words.len() {
        return told;
    }
    // A shop's mail starts with its name over the subject: "Kiln Hardware New in: hand tools…".
    let sender = without_relay(sender).trim();
    let after = words.get(..sender.len()).filter(|w| !sender.is_empty() && w.eq_ignore_ascii_case(sender)).map(|_| words[sender.len()..].trim_start());
    after.map(|a| (a, without_subject(a, subject))).filter(|(a, told)| told.len() < a.len()).map_or(words, |(_, told)| told)
}

/// A mail's first words without what isn't its own: from a signature on, a quoted answer or a mail
/// passed on, and a line drawn or "View in browser" before it all begins.
fn without_tail<'a>(words: &'a str, sender: &str) -> &'a str {
    // Where the mail's own words end. (Each a mark of its own, never one inside a word.)
    const ENDS: [&str; 7] = ["Sent from my ", "Get Outlook for ", "Begin forwarded message", "---------- Forwarded message", "-----Original Message-----", "Forwarded message From:", "________________"];
    let starts = |at: usize| at == 0 || words[..at].ends_with(char::is_whitespace);
    // "-- " and "> " are also written in a sentence: a signature's or a quote's when one has ended
    // before it, or the sender's own name follows.
    let over = |at: usize| words[..at].trim_end().is_empty() || words[..at].trim_end().ends_with(['.', '!', '?', ':', '>']);
    let name = sender.split_whitespace().next().unwrap_or_default();
    let signed = |at: usize| over(at) || !name.is_empty() && words[at + 2..].trim_start().starts_with(name);
    let marks = ENDS.iter().flat_map(|e| words.match_indices(e)).map(|(at, _)| at).filter(|at| *at > 0 || !words.starts_with('_'));
    let quotes = words.match_indices("> ").map(|(at, _)| at).filter(|at| over(*at));
    let signatures = words.match_indices("-- ").map(|(at, _)| at).filter(|at| signed(*at));
    let mut end = marks.chain(quotes).chain(signatures).filter(|at| starts(*at)).min().unwrap_or(words.len());
    // "On Wed, Dec 9, 2026 at 5:02 PM Ana Ruiz <ana@…> wrote:"
    if let Some(wrote) = words[..end].find(" wrote:") {
        let on = words[..wrote].rfind("On ").filter(|at| starts(*at) && wrote - at < 160 && words[*at..wrote].contains(|c: char| c.is_ascii_digit()));
        end = on.unwrap_or(end);
    }
    let drawn = |c: char| c.is_whitespace() || matches!(c, '=' | '_' | '-' | '*' | '~' | '#' | '|' | '\u{2014}' | '\u{2013}' | '\u{2500}'..='\u{257f}');
    let mut own = words[..end].trim();
    loop {
        // A line of them, not the dash or the number sign before a word.
        let ruled = own.chars().take_while(|c| drawn(*c)).filter(|c| !c.is_whitespace()).count() >= 3;
        let mut rest = if ruled { own.trim_start_matches(drawn) } else { own };
        for say in ["View this email in your browser", "View in your browser", "View in browser", "View online"] {
            if rest.get(..say.len()).is_some_and(|w| w.eq_ignore_ascii_case(say)) {
                rest = rest[say.len()..].trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '|' | '.' | '\u{b7}'));
            }
        }
        if rest.len() == own.len() {
            return own;
        }
        own = rest;
    }
}

/// Without a letterhead in capitals over the mail ("HARBOR TRUST CARD SERVICES \u{2014} PAYMENT CONFIRMATION
/// Thank you\u{2026}"): only one that begins as the sender's name does, so a notice that shouts keeps its
/// words. Whole where nothing else follows.
fn without_letterhead<'a>(words: &'a str, sender: &str) -> &'a str {
    let letters = |w: &str| w.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let name = without_relay(sender).split_whitespace().next().map(letters).unwrap_or_default();
    if name.chars().count() < 4 || !words.split_whitespace().next().is_some_and(|w| letters(w) == name) {
        return words;
    }
    let shouts = |w: &str| !w.chars().any(char::is_lowercase);
    let said: Vec<&str> = words.split_whitespace().take_while(|w| shouts(w)).collect();
    // The first word of what follows can be one letter ("A payment\u{2026}"), or a number.
    let head = said.iter().rposition(|w| w.chars().filter(|c| c.is_alphabetic()).count() > 1).map_or(0, |at| at + 1);
    if head < 2 {
        return words;
    }
    let last = said[head - 1];
    let end = last.as_ptr() as usize - words.as_ptr() as usize + last.len();
    let rest = words[end..].trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '|' | ':' | '\u{b7}' | '\u{2014}' | '\u{2013}'));
    if rest.is_empty() { words } else { rest }
}

/// A summary without the sender's name and colon at its start ("Pagewell: Your site…"): the row
/// says who it's from right above. Whole when the name isn't the sender's, or no colon follows it.
fn without_sender<'a>(words: &'a str, sender: &str) -> &'a str {
    let sender = without_relay(sender).trim();
    let n = sender.len();
    if n == 0 || !words.get(..n).is_some_and(|w| w.eq_ignore_ascii_case(sender)) {
        return words;
    }
    let rest = &words[n..];
    match rest.strip_prefix(':') {
        Some(rest) => rest.trim_start(),
        // The name alone says nothing; the name in a sentence is the sentence's.
        None if rest.trim().is_empty() => "",
        None => words,
    }
}

/// A newsletter's summary without its masthead ("Morning Tide Issue 140 · November 24, 2026 Good
/// morning…"): the row has the name above and the date at its end, so it starts with what the issue
/// is about. Whole unless the sender's name, an issue's number and a mark or a date all stand there,
/// so a sentence about an issue ("Fieldnotes Issue 48 covers…") stays one. Empty when it's all there is.
fn without_masthead<'a>(words: &'a str, sender: &str) -> &'a str {
    const MARKS: [char; 6] = ['·', '|', ':', '-', '–', '—'];
    let sender = without_relay(sender).trim();
    let Some(rest) = words.get(..sender.len()).filter(|w| !sender.is_empty() && w.eq_ignore_ascii_case(sender)).map(|_| &words[sender.len()..]) else { return words };
    let after_marks = |s: &'a str| s.trim_start_matches(|c: char| c.is_whitespace() || MARKS.contains(&c));
    // The next word, and what follows it.
    let word = |s: &'a str| {
        let s = s.trim_start();
        s.split_at(s.find(char::is_whitespace).unwrap_or(s.len()))
    };
    let number = |w: &str, most: usize| {
        let w = w.trim_start_matches('#').trim_end_matches([',', '.', ':']);
        !w.is_empty() && w.len() <= most && w.bytes().all(|b| b.is_ascii_digit())
    };
    let (first, tail) = word(after_marks(rest));
    let tail = match first.trim_end_matches('.').to_ascii_lowercase().as_str() {
        "issue" | "no" | "vol" | "edition" => {
            let (n, tail) = word(tail);
            // The mark may stand against the number: "Issue 140: …".
            if !number(n, 5) {
                return words;
            }
            if n.ends_with(':') { &words[words.len() - tail.len() - 1..] } else { tail }
        }
        _ if first.starts_with('#') && number(first, 6) => tail,
        _ => return words,
    };
    let marked = tail.trim_start().starts_with(MARKS);
    let tail = after_marks(tail);
    // Its date, in either order: "November 24, 2026", "24 November 2026".
    let month = |w: &str| w.len() >= 3 && w.get(..3).is_some_and(|m| ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].contains(&m.to_ascii_lowercase().as_str()));
    let (a, after_a) = word(tail);
    let (b, after_b) = word(after_a);
    let dated = (month(a) && number(b, 2)) || (number(a, 2) && month(b));
    let tail = if dated {
        let (year, after) = word(after_b);
        if year.len() >= 4 && number(year, 4) { after } else { after_b }
    } else {
        tail
    };
    let left = after_marks(tail);
    if marked || dated { left } else { words }
}

/// A row's lead (`summary_of`): whenever `ai_row_summaries` is enabled and a triaged row has a
/// verified non-empty one-line summary, ALWAYS lead with `Lead::Summary(words)` regardless of
/// `Treatment` (`Full`, `Hidden`, `Brief`, `Line`), including in Search results. Falls back to
/// `Lead::Subject` only for untriaged, sent, or impostor rows, or when `ai_row_summaries` is off.
pub fn lead_of<'a>(mail: &crate::mail::Mail, s: &'a Summary, searching: bool) -> Lead<'a> {
    match summary_of(mail, s, searching) {
        Some(words) => Lead::Summary(words),
        None => Lead::Subject { summary: None },
    }
}

/// Bounds text to at most `max_bytes`, after a whole word where there is one, so single-line rows
/// never shape hundreds of clipped characters per frame, nor stop inside a word with room left.
pub fn cap_chars(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    // (Inside a word: back to the space before it. Text written without spaces is cut where it is.)
    let inside = s[end..].starts_with(char::is_alphanumeric) && s[..end].ends_with(char::is_alphanumeric);
    let word = s[..end].rfind(char::is_whitespace).filter(|at| inside && end - at <= 32);
    s[..word.unwrap_or(end)].trim_end()
}

/// Returns `true` only when `subject` adds non-redundant context after `summary` (for the muted
/// `· Subject` tail on 1-line summary rows). Suppresses generic/empty subjects and subjects whose
/// content words are already covered (>= 70%) by `summary`.
pub fn subject_adds_context(subject: &str, summary: &str) -> bool {
    let stripped = strip_re_fwd(subject).trim();
    if stripped.len() < 4 {
        return false;
    }
    let lower_subj = stripped.to_ascii_lowercase();
    if matches!(
        lower_subj.as_str(),
        "update"
            | "updates"
            | "notification"
            | "reminder"
            | "alert"
            | "message"
            | "hello"
            | "hi"
            | "follow up"
            | "follow-up"
            | "no subject"
            | "(no subject)"
    ) {
        return false;
    }
    let lower_sum = summary.to_ascii_lowercase();
    if lower_sum.contains(&lower_subj) {
        return false;
    }
    let subj_words: Vec<&str> = lower_subj
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3 && !is_stop_word(w))
        .collect();
    if subj_words.is_empty() {
        return false;
    }
    let matched = subj_words.iter().filter(|w| lower_sum.contains(*w)).count();
    matched * 10 < subj_words.len() * 7
}

/// A subject without the "Re:", "Fwd:" and "Fw:" it starts with. A subject can start with any
/// character, so it is only cut where the prefix is known to be.
pub(crate) fn strip_re_fwd(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        let prefix = ["re:", "fwd:", "fw:"].into_iter().find(|p| s.get(..p.len()).is_some_and(|start| start.eq_ignore_ascii_case(p)));
        match prefix {
            Some(p) => s = &s[p.len()..],
            None => return s,
        }
    }
}

fn is_stop_word(w: &str) -> bool {
    matches!(w, "the" | "and" | "for" | "with" | "from" | "your" | "you" | "this" | "that" | "has" | "have" | "are" | "was" | "will" | "about" | "into")
}

/// The text a row shows after the subject: what the newest message's start adds to it (`own_words`),
/// or nothing while the engine hasn't read it (an IMAP message before its text arrives).
pub fn snippet(s: &Summary) -> &str {
    own_words(&s.facts.preview, &s.facts.sender, &s.facts.subject)
}

/// A row that hasn't arrived yet: an empty slot at the row's height, so nothing moves when it
/// lands (pages load well ahead of the scroll, so it's rarely seen).
pub fn placeholder(height: f32) -> El {
    el().w_full().h(height).a11y_hidden()
}

/// The local parts mail from a machine uses, which say nothing about who sent it: for those the
/// row shows the domain's name instead.
const MACHINE: [&str; 18] = ["noreply", "no-reply", "no_reply", "donotreply", "do-not-reply", "notifications", "notification", "notify", "alerts", "alert", "mailer", "mailer-daemon", "bounce", "bounces", "info", "hello", "updates", "news"];

/// A sender known only by an address, shortened the way a person would say it: the local part
/// ("dana" for dana@example.com), or for a machine's mailbox the domain's own name
/// ("Anoma" for no-reply@account.anoma.ly). The full address shows on hover.
pub fn short_address(address: &str) -> String {
    let Some((local, domain)) = address.rsplit_once('@') else { return address.to_owned() };
    let base = local.split('+').next().unwrap_or(local).to_lowercase();
    if !MACHINE.contains(&base.as_str()) && !base.starts_with("noreply") && !base.starts_with("no-reply") {
        return local.to_owned();
    }
    // The registrable name: the label before the public suffix, skipping a short country pair
    // ("example.co.uk" is "example").
    let labels: Vec<&str> = domain.split('.').filter(|l| !l.is_empty()).collect();
    let name = match labels.as_slice() {
        [.., n, sld, tld] if sld.len() <= 3 && tld.len() == 2 && matches!(*sld, "co" | "com" | "org" | "net" | "ac" | "gov") => n,
        [.., n, _] => n,
        [n] => n,
        [] => return address.to_owned(),
    };
    let mut c = name.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// How a person reads in a row: "me", their name, or a short form of an address-only sender.
fn person(p: &inbox_api::Participant) -> String {
    if p.me {
        return "me".to_owned();
    }
    if p.name.contains('@') && !p.name.contains(' ') {
        return short_address(p.address.as_deref().unwrap_or(&p.name));
    }
    without_relay(&p.name).to_owned()
}

/// The sender's own name, not a relay's rewrite of it ("Ana Ruiz via Team Forum" → "Ana Ruiz";
/// "via TeslaNav" → "TeslaNav"): the relay stays in the message's details (appearance 84).
pub fn without_relay(name: &str) -> &str {
    let name = name.trim();
    match name.find(" via ") {
        Some(i) if i > 0 => name[..i].trim(),
        _ => name.strip_prefix("via ").map(str::trim).unwrap_or(name),
    }
}

/// Who a conversation's row names, and the first one's whole address for its tooltip: the
/// sender, or several by first name; "To Ana" where every message is the person's own.
/// In Sent, who the mail went to: "To Israel", "To Ana, Marcus" (W6). The engine's people
/// carry no recipients of their own yet, so it's everyone in the conversation but the person.
pub fn sent_to(s: &Summary) -> (String, Option<String>) {
    let others: Vec<&inbox_api::Participant> = s.people.iter().filter(|p| !p.me).collect();
    if others.is_empty() {
        let words = s.participants.split(", ").filter(|w| *w != "me").collect::<Vec<_>>().join(", ");
        return (if words.is_empty() { "To me".to_owned() } else { format!("To {words}") }, None);
    }
    let words = if let [one] = others.as_slice() {
        person(one)
    } else {
        others.iter().take(3).map(|p| {
            let n = person(p);
            if n.contains('@') { n } else { n.split_whitespace().next().unwrap_or(&n).to_owned() }
        }).collect::<Vec<_>>().join(", ")
    };
    (format!("To {words}"), others.first().and_then(|p| p.address.clone()))
}

pub fn who(s: &Summary) -> (String, Option<String>) {
    let people = &s.people;
    if people.is_empty() {
        return (without_relay(&s.participants).to_owned(), s.facts.sender_address.clone());
    }
    let address = people.iter().find(|p| !p.me).and_then(|p| p.address.clone());
    let to = people.iter().all(|p| !p.sender);
    let words = if let [one] = people.as_slice() {
        person(one)
    } else {
        people.iter().take(3).map(|p| {
            let n = person(p);
            if p.me || n.contains('@') { n } else { n.split_whitespace().next().unwrap_or(&n).to_owned() }
        }).collect::<Vec<_>>().join(", ")
    };
    (if to { format!("To {words}") } else { words }, address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subject_may_start_with_any_character() {
        for subject in ["Café on Friday", "Idées pour Noël", "Très bien", "It’s here", "You’re in", "Für dich", "Año nuevo", "会議 Friday", "회의 일정", "👍 thanks", "r\u{212a}: x"] {
            assert_eq!(strip_re_fwd(subject), subject);
            assert_eq!(strip_re_fwd(&format!("Re: {subject}")), subject);
            assert_eq!(strip_re_fwd(&format!("FWD:fw:  {subject}")), subject);
            // As a row with a one-line summary asks.
            let _shown = subject_adds_context(subject, "Invoice $42.10 due Friday");
        }
        for short in ["", "é", "éé", "日", "Re:", "R", "Regarding lunch"] {
            assert_eq!(strip_re_fwd(short), if short == "Re:" { "" } else { short });
        }
    }

    #[test]
    fn subject_adds_context_skips_redundant_or_generic_subjects() {
        assert!(!subject_adds_context("Re: Update", "Q4 roadmap moved to Friday"));
        assert!(!subject_adds_context("Fwd: Invoice due Friday", "Invoice due Friday ($42.10)"));
        assert!(!subject_adds_context("No subject", "Quick question on deploy"));
        assert!(subject_adds_context("Q4 Stripe Billing Portal", "Invoice $42.10 due Friday"));
    }

    #[test]
    fn first_words_are_the_mails_own() {
        let own = |sender: &str, preview: &str| own_words(preview, sender, "Subject").to_owned();
        for (sender, preview, said) in [
            ("Harbor Trust Card", "HARBOR TRUST CARD SERVICES \u{2014} PAYMENT CONFIRMATION Thank you for your payment.", "Thank you for your payment."),
            ("Harbor Trust Card", "HARBOR TRUST CARD SERVICES A payment came in.", "A payment came in."),
            // One that shouts, and a letterhead that is all there is, stay.
            ("Cascade Power", "FINAL NOTICE BEFORE DISCONNECTION Account 4410", "FINAL NOTICE BEFORE DISCONNECTION Account 4410"),
            ("Harbor Trust Card", "HARBOR TRUST CARD SERVICES", "HARBOR TRUST CARD SERVICES"),
            ("ACME", "ACME is closed on Monday", "ACME is closed on Monday"),
            ("Ben Hart", "See you at eight. -- Ben Hart Hart & Co", "See you at eight."),
            ("Ben Hart", "Yes, that works. On Wed, Dec 9, 2026 at 5:02 PM Ana Ruiz wrote: > Does it?", "Yes, that works."),
            ("Ben Hart", "On Wednesday I wrote: nobody answered.", "On Wednesday I wrote: nobody answered."),
            ("Ben Hart", "Sounds good Sent from my phone On Wed, Dec 9", "Sounds good"),
            ("Ben Hart", "Have a look. ---------- Forwarded message --------- From: Ana Date: Monday", "Have a look."),
            ("Loom", "View in browser | ===== Three new patterns", "Three new patterns"),
            ("Ben Hart", "See you at eight -- maybe nine", "See you at eight -- maybe nine"),
            ("Ben Hart", "#4410 is done - at last, 3 > 2", "#4410 is done - at last, 3 > 2"),
        ] {
            assert_eq!(own(sender, preview), said, "{preview}");
        }
    }

    #[test]
    fn cap_chars_respects_utf8_boundaries() {
        let s = "Hello — world — café";
        let capped = cap_chars(s, 8);
        assert!(capped.len() <= 8);
        assert!(s.starts_with(capped));
        assert_eq!([14, 17, 21].map(|n| cap_chars("Head torch and You're getting this", n)), ["Head torch and", "Head torch and", "Head torch and You're"]);
        assert_eq!(cap_chars(&"あ".repeat(20), 10), "あああ");
    }

    #[test]
    fn row_heights_are_fixed_and_uniform() {
        assert_eq!(column::row_height(Density::Compact, false), 34.0);
        assert_eq!(column::row_height(Density::Default, false), 38.0);
        assert_eq!(column::row_height(Density::Roomy, false), 42.0);
        assert_eq!(column::row_height(Density::Compact, true), 52.0);
        assert_eq!(column::row_height(Density::Default, true), 56.0);
        assert_eq!(column::row_height(Density::Roomy, true), 62.0);
        assert_eq!(split_row::row_height(Density::Default), 56.0);
    }

    pub(super) fn summary_with_treatment(treatment: inbox_api::Treatment, short_summary: Option<&str>) -> Summary {
        Summary {
            key: inbox_api::Key::new("acct", "c1"),
            facts: inbox_api::Card {
                account: "acct".into(),
                id: "c1".into(),
                subject: "Original subject".into(),
                sender: "Alex".into(),
                sender_address: Some("alex@acme.com".into()),
                preview: "Original preview".into(),
                date: 1_700_000_000_000,
                unread: true,
                unread_count: 1,
                messages: 1,
                starred: false,
                attachment: false,
                draft: false,
                invite: false,
                team: false,
                category: String::new(),
                basis: String::new(),
                arrived_at: None,
            },
            participants: "Alex".into(),
            people: vec![inbox_api::Participant {
                name: "Alex".into(),
                address: Some("alex@acme.com".into()),
                me: false,
                sender: true,
            }],
            lead: "Original preview".into(),
            mailboxes: vec!["inbox".into()],
            fresh: false,
            impostor: None,
            warning: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: Some(inbox_api::ThreadTriageRow {
                treatment,
                state: inbox_api::TriageState::Ready,
                short_summary: short_summary.map(str::to_owned),
                triage_rev: 1,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn lead_of_leads_with_summary_for_all_treatments() {
        let mut settings = inbox_core::Settings::default();
        settings.ai_row_summaries = true;
        let mail = crate::mail::Mail::new(settings, inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new());

        for treatment in [
            inbox_api::Treatment::Full,
            inbox_api::Treatment::Hidden,
            inbox_api::Treatment::Brief,
            inbox_api::Treatment::Line,
        ] {
            let s = summary_with_treatment(treatment, Some("Invoice $42.10 due Friday"));
            assert_eq!(
                lead_of(&mail, &s, false),
                Lead::Summary("Invoice $42.10 due Friday"),
                "treatment {treatment:?} should lead with AI 1-line summary"
            );
        }

        // Search results also show the 1-line AI summary when available; impostors fall back to Subject.
        let s = summary_with_treatment(inbox_api::Treatment::Full, Some("Invoice $42.10 due Friday"));
        assert_eq!(lead_of(&mail, &s, true), Lead::Summary("Invoice $42.10 due Friday"));

        let mut impostor = s.clone();
        impostor.impostor = Some(inbox_api::Impostor::Lookalike {
            domain: "evil.test".into(),
            like: "paypal.com".into(),
        });
        assert_eq!(lead_of(&mail, &impostor, false), Lead::Subject { summary: None });

        // Untriaged / empty summaries fall back to Subject.
        let empty = summary_with_treatment(inbox_api::Treatment::Full, Some("   "));
        assert_eq!(lead_of(&mail, &empty, false), Lead::Subject { summary: None });

        // Turning ai_row_summaries off falls back to Subject.
        let mut off_settings = inbox_core::Settings::default();
        off_settings.ai_row_summaries = false;
        let mail_off = crate::mail::Mail::new(off_settings, inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new());
        assert_eq!(lead_of(&mail_off, &s, false), Lead::Subject { summary: None });
    }

    #[test]
    fn a_newsletter_starts_with_what_the_issue_is_about() {
        let row = |words: &'static str, sender: &str| without_masthead(without_sender(words, sender), sender);
        assert_eq!(row("Morning Tide: Morning Tide Issue 140 · November 24, 2026 Good morning. A calmer news day…", "Morning Tide"), "Good morning. A calmer news day…");
        assert_eq!(row("Typeset: Typeset Issue 143 · 23 October 2026 Three typefaces, one question", "Typeset"), "Three typefaces, one question");
        assert_eq!(row("Typeset #143 | Three typefaces, one question", "Typeset"), "Three typefaces, one question");
        assert_eq!(row("Typeset Issue 143: Three typefaces, one question", "Typeset"), "Three typefaces, one question");
        assert_eq!(row("Morning Tide Issue 140 · November 24, 2026", "Morning Tide"), "");
        // Sentences and other names stay as they are.
        for (words, sender) in [
            ("Issue 48 covers decade-long notebooks and card-sized instructions.", "Fieldnotes Weekly"),
            ("Fieldnotes Issue 48 covers decade-long notebooks.", "Fieldnotes"),
            ("Morning Tide wants to know what you think", "Morning Tide"),
            ("Another Letter Issue 9 · May 2, 2026 Hello there", "Morning Tide"),
            ("Örnsköldsvik Nytt", "Ö"),
            ("", "Morning Tide"),
        ] {
            assert_eq!(without_masthead(words, sender), words);
        }
    }

    #[test]
    fn a_row_says_a_message_once() {
        // The message's own start, cut short, is no summary of it; a sentence about it is.
        let preview = "On leaving things unfinished There is a drawer in my kitchen that has been broken for two years.";
        assert!(copies("On leaving things unfinished There is a drawer in my kitchen that has been…", preview));
        assert!(copies("On leaving things unfinished There is a drawer in my kitch…", preview));
        assert!(!copies("Quiet Hours on a drawer broken for two years, and leaving it so.", preview));
        // One word of it says no more than many.
        assert!(copies("Perfect", "Perfect. See you there at six, then."));
        assert!(!copies("", preview));

        assert_eq!(without_subject(preview, "On leaving things unfinished"), "There is a drawer in my kitchen that has been broken for two years.");
        assert_eq!(without_subject("LUNCH? Thai place or ramen", "Lunch?"), "Thai place or ramen");
        assert_eq!(without_subject("Saturday? Yes", "Saturday?"), "Yes");
        // The sender and the subject from the message's own heading, then what it adds, or nothing.
        let shop = "Kiln Hardware New in: hand tools that last Forged steel, lifetime guarantee.";
        assert_eq!(own_words(shop, "Kiln Hardware", "New in: hand tools that last"), "Forged steel, lifetime guarantee.");
        assert_eq!(own_words("Kiln Hardware New in: hand tools that last", "Kiln Hardware", "New in: hand tools that last"), "");
        assert_eq!(own_words("Kiln Hardware is closed on Monday", "Kiln Hardware", "Opening hours"), "Kiln Hardware is closed on Monday");
        for (words, subject) in [("Lunches are on Friday this week", "Lunch"), ("Lunch on Friday", "Lunch"), ("Hi Jordan, are you around?", "Hi"), ("Q1 planning doc is ready", "Q1 planning doc"), ("Thai place or ramen", "Lunch?"), ("Hello there", "")] {
            assert_eq!(without_subject(words, subject), words);
        }
    }

    #[test]
    fn with_ai_off_a_guess_never_replaces_the_subject() {
        let mut mail = crate::mail::Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(1_700_000_060_000, 0), &std::collections::HashMap::new());
        let line = |subject: &str, preview: &str, words: &str, decided_by| {
            let mut s = summary_with_treatment(inbox_api::Treatment::Full, Some(words));
            s.facts.subject = subject.into();
            s.facts.preview = preview.into();
            s.triage.as_mut().expect("sorted").decided_by = decided_by;
            s
        };
        use inbox_api::DecidedBy::{Decisions, Heuristic};
        let budget = |by| line("Q3 budget: Option B sign-off", "Agreed. Attached the budget with the $2,820 credit.", "$2,820 payment due", by);
        let said = line("Re: Pip's party", "I'll be there. Perfect", "Perfect", Heuristic);
        assert_eq!(lead_of(&mail, &budget(Heuristic), false), Lead::Subject { summary: None });
        assert_eq!(lead_of(&mail, &said, false), Lead::Subject { summary: None });
        // A model's line stays, and so does this computer's where the person has AI sort their mail.
        assert_eq!(lead_of(&mail, &budget(Decisions), false), Lead::Summary("$2,820 payment due"));
        mail.ai.config = Some(inbox_api::AiConfigView { auto_triage: true, ..Default::default() });
        assert_eq!(lead_of(&mail, &budget(Heuristic), false), Lead::Summary("$2,820 payment due"));

        // A shop's name and the subject again aren't said a third time.
        let mut shop = line("New in: hand tools that last", "Alex New in: hand tools that last Forged steel, lifetime guarantee.", "", Heuristic);
        assert_eq!(snippet(&shop), "Forged steel, lifetime guarantee.");
        shop.facts.preview = "Alex is away until Monday".into();
        assert_eq!(snippet(&shop), "Alex is away until Monday");
    }

    #[test]
    fn avatar_target_initials_and_sizing_are_consistent() {
        let mail = crate::mail::Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new());
        let mut s = summary_with_treatment(inbox_api::Treatment::Full, None);
        s.people = vec![
            inbox_api::Participant { name: "Jordan Ellis".into(), address: Some("jordan@me.example".into()), me: true, sender: true },
            inbox_api::Participant { name: "Ana Ruiz via Team Forum".into(), address: Some("ana@fieldnote.example".into()), me: false, sender: true },
        ];
        assert_eq!(
            avatar_target(&mail, &s, false),
            ("Ana Ruiz".to_owned(), Some("ana@fieldnote.example".to_owned()))
        );
        assert_eq!(sender_initials("Sasha Ellis", Some("sasha@example.com")), "SE");
        assert_eq!(sender_initials("GitHub", Some("noreply@github.com")), "G");
        assert_eq!(sender_initials("", Some("donotreply@ucsf.edu")), "D");
        assert_eq!(sender_initials("---", None), "?");
        assert_eq!(sender_hue("ana@fieldnote.example"), sender_hue("ana@fieldnote.example"));

        assert_eq!(avatar_size(Density::Compact, true), 28.0);
        assert_eq!(avatar_size(Density::Default, true), 30.0);
        assert_eq!(avatar_size(Density::Default, false), 22.0);
        assert_eq!(avatar_size(Density::Compact, false), 20.0);
        assert!(row_text_x(Density::Default, true, true) > avatar_x());
        assert_eq!(row_text_x(Density::Default, true, false), lead_x());
        assert_eq!(heading_x(false), lead_x());
        assert_eq!(heading_x(true), avatar_x());
        assert_eq!(avatar_x(), lead_x());
        assert!(row_text_x(Density::Default, false, false) < row_text_x(Density::Default, false, true));
        assert!(row_text_x(Density::Default, true, false) < row_text_x(Density::Default, true, true));
    }

    #[test]
    fn unread_and_read_row_tones_have_distinct_hierarchy_across_themes_and_modes() {
        for base in inbox_core::Theme::ALL {
            for dark in [false, true] {
                theme::set(theme::Look {
                    dark,
                    theme: theme::ThemeRef::built_in(base),
                    accent: base.accent(),
                    contrast: false,
                    dates: (0, 0),
                });
                let k = Kit::neutral(dark);
                let i = theme::ink(dark);
                let unread = row_tone(&k, true);
                let read = row_tone(&k, false);

                assert_eq!(unread.sender_color, i.text);
                assert_eq!(unread.lead_color, i.text);
                assert_eq!(unread.tail_color, i.muted);
                assert_eq!(unread.time_color, i.muted);
                assert_eq!(unread.avatar_opacity, 1.0);
                assert!(unread.sender_weight > read.sender_weight, "unread sender must be heavier than read sender");

                assert_eq!(read.sender_color, i.muted);
                assert_eq!(read.sender_weight, 400.0, "read sender must be regular weight, never bold");
                assert_eq!(read.lead_color, i.faint);
                assert_eq!(read.tail_color, i.faint);
                assert_eq!(read.time_color, i.faint);
                assert_eq!(read.avatar_opacity, READ_AVATAR_OPACITY);
                assert!(read.avatar_opacity < unread.avatar_opacity);
                assert_ne!(unread.sender_color, read.sender_color);
                assert_ne!(unread.lead_color, read.lead_color);
            }
        }
    }

    #[test]
    fn a_subject_that_fits_stays_whole_beside_a_long_preview() {
        use rune::{Cx, Env, Runtime};

        struct Row {
            subject: &'static str,
            preview: &'static str,
            warning: Option<&'static str>,
            split: bool,
            width: f32,
        }
        fn view(r: &Row, _: &mut Cx<Row>) -> El {
            theme::frame::set_width(r.width);
            split_row::set_pane_width(r.width);
            let mail = crate::mail::Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(1_700_000_060_000, 0), &std::collections::HashMap::new());
            let mut s = summary_with_treatment(inbox_api::Treatment::Full, None);
            s.facts.subject = r.subject.into();
            s.facts.preview = r.preview.into();
            s.warning = r.warning.map(str::to_owned);
            let look = RowLook { layout: crate::layout::Layout::Column, density: Density::Default, template: RowTemplate::OneLine, marks: false, headings: true, narrow: !r.split, split: r.split, needs: false, avatars: true };
            let k = Kit::neutral(false);
            let row = if r.split { split_row::thread_row::<crate::app::App>(&k, &mail, &s, look, RowState::Rest, false) } else { column::thread_row::<crate::app::App>(&k, &mail, &s, look, RowState::Rest) };
            rune::col().w_full().child(row)
        }
        let long = "Actually the forecast says rain until ten, so maybe ten instead? I'll text you on Saturday morning either way, once I've looked at it again, and bring the good thermos and the map, the one with the short cut past the reservoir on it, in case the path by the farm is under water.";
        let arabic = "صباح الخير، أرفقت لك جدول الرحلة وأسماء المشاركين، أخبرني إن كان الموعد يناسبك";
        // The list in a window 1180 wide with the sidebar, and in one 520 wide.
        for width in [900.0, 488.0] {
            for split in [false, true] {
                for warning in [None, Some("Not Ana's usual address, asks for money")] {
                    for preview in [long, arabic] {
                        let at = format!("width {width}, split {split}, warned {}, {}", warning.is_some(), &preview[..8]);
                        let mut rt = Runtime::new(Row { subject: "Saturday?", preview, warning, split, width }, view, (width, 80.0), Env::new(true, 1.0));
                        rt.frame(0.0);
                        let els = rt.elements();
                        let rect = |key: &str| els.iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect);
                        let subject = rect("subject").unwrap_or_else(|| panic!("no subject at {at}"));
                        let whole = rune::text::measure("Saturday?", &[], column::ROW_TEXT, None).0;
                        assert!(subject[2] + 0.5 >= whole, "the subject is {} of {whole} wide at {at}", subject[2]);
                        // What follows starts right after it, whichever way it reads.
                        if let Some(p) = rect("snippet") {
                            assert!(p[0] >= subject[0] + subject[2] && p[0] <= subject[0] + subject[2] + 16.0, "the preview starts at {} after {:?} at {at}", p[0], subject);
                        }
                    }
                }
            }
        }

        // One too long for the line is cut at two thirds of it, and the message keeps the rest.
        for split in [false, true] {
            let subject = "Minutes, actions and open questions from Tuesday's planning meeting about the winter timetable, the boathouse roof and the new launch, with thanks to everyone who came";
            let mut rt = Runtime::new(Row { subject, preview: long, warning: None, split, width: 900.0 }, view, (900.0, 80.0), Env::new(true, 1.0));
            rt.frame(0.0);
            let els = rt.elements();
            let wide = |key: &str| els.iter().find(|e| e.key.as_deref() == Some(key)).expect("drawn").rect[2];
            assert!(wide("snippet") > 200.0 && wide("subject") > 1.8 * wide("snippet"), "{} then {}", wide("subject"), wide("snippet"));

            // In a narrow list it isn't cut for a word or two of the message: one that just fits
            // stands alone.
            let mut rt = Runtime::new(Row { subject: "Q1 planning doc, your section", preview: long, warning: None, split, width: 310.0 }, view, (310.0, 80.0), Env::new(true, 1.0));
            rt.frame(0.0);
            let els = rt.elements();
            let whole = rune::text::measure("Q1 planning doc, your section", &[], column::ROW_TEXT, None).0;
            let shown = els.iter().find(|e| e.key.as_deref() == Some("subject")).expect("drawn").rect[2];
            assert!(shown + 0.5 >= whole, "{shown} of {whole}");
        }
    }

    #[test]
    fn rows_render_without_unread_dot_and_preserve_a11y_and_pick_check() {
        use rune::{Cx, Env, Runtime};

        #[derive(Clone, Copy)]
        struct Mode {
            avatars: bool,
            split: bool,
            narrow: bool,
        }

        fn view(m: &Mode, _: &mut Cx<Mode>) -> El {
            let k = Kit::neutral(true);
            let mut mail = crate::mail::Mail::new(
                inbox_core::Settings::default(),
                inbox_core::LocalClock::new(1_700_000_060_000, 0),
                &std::collections::HashMap::new(),
            );
            let mut unread_s = summary_with_treatment(inbox_api::Treatment::Full, Some("Unread summary"));
            unread_s.key = inbox_api::Key::new("acct", "unread-1");
            unread_s.facts.unread = true;

            let mut read_s = summary_with_treatment(inbox_api::Treatment::Full, Some("Read summary"));
            read_s.key = inbox_api::Key::new("acct", "read-1");
            read_s.facts.unread = false;

            let look = RowLook {
                layout: crate::layout::Layout::Column,
                density: Density::Default,
                template: RowTemplate::OneLine,
                marks: false,
                headings: true,
                narrow: m.narrow,
                needs: false,
                split: m.split,
                avatars: m.avatars,
            };
            let r_unread = if m.split {
                split_row::thread_row::<crate::app::App>(&k, &mail, &unread_s, look, RowState::Rest, false)
            } else {
                column::thread_row::<crate::app::App>(&k, &mail, &unread_s, look, RowState::Rest)
            };
            let r_read = if m.split {
                split_row::thread_row::<crate::app::App>(&k, &mail, &read_s, look, RowState::Rest, false)
            } else {
                column::thread_row::<crate::app::App>(&k, &mail, &read_s, look, RowState::Rest)
            };

            // Pick the read row and render it too to verify pick-check works on both avatar and ledger rows.
            mail.step(crate::mail::Event::TogglePickOf(read_s.key.clone()), 0.0);
            let r_picked = if m.split {
                split_row::thread_row::<crate::app::App>(&k, &mail, &read_s, look, RowState::Selected, false)
            } else {
                column::thread_row::<crate::app::App>(&k, &mail, &read_s, look, RowState::Selected)
            };

            rune::col()
                .w_full()
                .child(column::header_row_aligned(&k, "Today", true, Density::Default, m.avatars).key("hdr"))
                .child(r_unread.key("row-unread"))
                .child(r_read.key("row-read"))
                .child(r_picked.key("row-picked"))
        }

        // Verify both unread & read rows in column (1-line + 2-line) and split_row render zero
        // `unread-dot` elements while keeping `"unread"` in the a11y label and `pick-check` when picked.
        for (avatars, split, narrow) in [
            (true, false, false),
            (true, false, true),
            (true, true, false),
            (false, false, false),
            (false, true, false),
        ] {
            let mut rt = Runtime::new(Mode { avatars, split, narrow }, view, (900.0, 240.0), Env::new(true, 1.0));
            rt.frame(0.0);
            let elements = rt.elements();

            assert!(
                elements.iter().all(|e| e.key.as_deref() != Some("unread-dot")),
                "mode (avatars={avatars}, split={split}, narrow={narrow}) must never render an unread-dot"
            );
            assert!(
                elements.iter().any(|e| e.key.as_deref() == Some("pick-check")),
                "mode (avatars={avatars}, split={split}, narrow={narrow}) must still render pick-check for picked rows"
            );
            let unread_row = elements.iter().find(|e| e.key.as_deref() == Some("row-unread")).expect("row-unread");
            assert!(
                unread_row.label.as_deref().is_some_and(|l| l.contains("unread")),
                "unread row must retain 'unread' in accessibility label: {:?}",
                unread_row.label
            );
            let read_row = elements.iter().find(|e| e.key.as_deref() == Some("row-read")).expect("row-read");
            assert!(
                read_row.label.as_deref().is_some_and(|l| !l.contains("unread")),
                "read row must not claim 'unread' in accessibility label: {:?}",
                read_row.label
            );
        }
    }
}
