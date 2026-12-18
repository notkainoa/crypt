//! List rows: the rows' states, the unread dot, the hover actions and how the list builds them;
//! the template is `column`'s.

pub mod action_pill;
pub mod column;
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

/// The unread dot, centred in a slot that keeps its place when there's none.
pub fn dot(k: &Kit, on: bool, slot: [f32; 2], size: f32) -> El {
    let i = theme::ink(k.dark);
    let s = row().key("dot").w(slot[0]).min_w(slot[0]).h(slot[1]).center().a11y_hidden();
    if on { s.child(el().key("unread-dot").size(size, size).radius(size / 2.0).fill(i.accent)) } else { s }
}

/// Leading horizontal padding inside a row's fill before the unread-dot gutter.
pub(super) fn row_pad() -> f32 {
    if theme::frame::phone() { 2.0 } else { 4.0 }
}

/// Leading horizontal padding inside a row's fill: tight before the avatar gutter when avatars
/// are shown, or `theme::frame::pad()` for text-only ledger rows (Receipts & Records).
pub(super) fn row_left_pad(avatars: bool) -> f32 {
    if avatars { row_pad() } else { theme::frame::pad() }
}

/// Fixed width of the leading unread-dot gutter before the circular sender avatar, keeping avatars
/// perfectly vertically aligned across read and unread rows.
pub(super) fn dot_gutter() -> f32 {
    if theme::frame::phone() { 14.0 } else { 18.0 }
}

/// X coordinate (from the list's left edge) where every row's circular avatar sits.
pub(super) fn avatar_x() -> f32 {
    theme::frame::inset() + row_pad() + dot_gutter()
}

/// X coordinate (from the list's left edge) where day headings (`Today`, `Yesterday`, etc.) sit:
/// flush with the circular avatar when avatars are shown, or flush with the row text edge
/// (`theme::frame::text_x()`) on text-only ledger lists (Receipts & Records).
pub(crate) fn heading_x(avatars: bool) -> f32 {
    if avatars { avatar_x() } else { theme::frame::text_x() }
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
        theme::frame::text_x()
    }
}

/// Compact leading gutter holding the 6pt unread indicator to the left of the circular avatar.
pub(super) fn unread_gutter(k: &Kit, unread: bool) -> El {
    let w = dot_gutter();
    if !unread {
        return el().key("dot").w(w).min_w(w).h(16.0).a11y_hidden();
    }
    dot(k, true, [w, 16.0], 6.0)
}

/// Leading unread dot or multi-select checkmark for text-only rows (`!look.avatars`).
pub(super) fn pick_or_dot(k: &Kit, picked: bool, unread: bool, slot_h: f32) -> El {
    let w = theme::frame::dot();
    if picked {
        let i = theme::ink(k.dark);
        return row()
            .key("dot")
            .w(w)
            .min_w(w)
            .h(slot_h)
            .center()
            .a11y_hidden()
            .child(icon(&glyphs::CHECK_SMALL, 14.0).key("pick-check").color(i.accent).transition(rune::Transition::none()));
    }
    if !unread {
        return el().key("dot").w(w).min_w(w).h(slot_h).a11y_hidden();
    }
    dot(k, true, [w, slot_h], 7.0)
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
///   with a crisp white checkmark (zero horizontal shift).
/// - Otherwise uses Contacts / BIMI / Gravatar pictures and built-in brand logos (`mail::faces`),
///   falling back to a crisp deterministic tinted initials circle (`theme::face`).
pub(super) fn row_avatar(k: &Kit, mail: &crate::mail::Mail, s: &Summary, sent: bool, picked: bool, size: f32) -> El {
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
            .child(icon(&glyphs::CHECK_SMALL, check).key("pick-check").color(rune::Color::WHITE).transition(rune::Transition::none()));
    }
    let (sender_name, sender_address) = avatar_target(mail, s, sent);
    let addr = sender_address
        .as_deref()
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

    match crate::mail::faces::face(mail, &s.key.account, addr) {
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
            let letters = sender_initials(&sender_name, sender_address.as_deref());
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
    }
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
    let mut parts: Vec<String> = vec![if n > 1 { format!("{who}, {n} messages") } else { who }, crate::words::subject(&s.facts.subject), clock.list_date(s.facts.date)];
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
    s.triage.as_ref()?.short_summary.as_deref().map(str::trim).filter(|w| !w.is_empty())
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

/// Bounds text to at most `max_bytes` on a UTF-8 character boundary so single-line rows never
/// shape hundreds of clipped characters per frame.
pub fn cap_chars(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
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

fn strip_re_fwd(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_start();
        if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("re:") {
            s = &trimmed[3..];
        } else if trimmed.len() >= 4 && trimmed[..4].eq_ignore_ascii_case("fwd:") {
            s = &trimmed[4..];
        } else if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("fw:") {
            s = &trimmed[3..];
        } else {
            return trimmed;
        }
    }
}

fn is_stop_word(w: &str) -> bool {
    matches!(w, "the" | "and" | "for" | "with" | "from" | "your" | "you" | "this" | "that" | "has" | "have" | "are" | "was" | "will" | "about" | "into")
}

/// The text a row shows after the subject: the newest message's start, or nothing while the
/// engine hasn't read it (an IMAP message before its text arrives).
pub fn snippet(s: &Summary) -> &str {
    s.facts.preview.trim()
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
    fn subject_adds_context_skips_redundant_or_generic_subjects() {
        assert!(!subject_adds_context("Re: Update", "Q4 roadmap moved to Friday"));
        assert!(!subject_adds_context("Fwd: Invoice due Friday", "Invoice due Friday ($42.10)"));
        assert!(!subject_adds_context("No subject", "Quick question on deploy"));
        assert!(subject_adds_context("Q4 Stripe Billing Portal", "Invoice $42.10 due Friday"));
    }

    #[test]
    fn cap_chars_respects_utf8_boundaries() {
        let s = "Hello — world — café";
        let capped = cap_chars(s, 8);
        assert!(capped.len() <= 8);
        assert!(s.starts_with(capped));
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

    fn summary_with_treatment(treatment: inbox_api::Treatment, short_summary: Option<&str>) -> Summary {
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
        assert_eq!(row_text_x(Density::Default, true, false), theme::frame::text_x());
        assert_eq!(heading_x(false), theme::frame::text_x());
        assert_eq!(heading_x(true), avatar_x());
        assert!(row_text_x(Density::Default, false, false) < row_text_x(Density::Default, false, true));
        assert!(row_text_x(Density::Default, true, false) < row_text_x(Density::Default, true, true));
    }
}
