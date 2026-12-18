//! List rows: the rows' states, the unread dot, the hover actions and how the list builds them;
//! the template is `column`'s.

pub mod action_pill;
pub mod column;
pub mod split_row;

use inbox_core::{Density, RowTemplate};
use inbox_api::Summary;
use rune::{El, el, row};
use rune_kit::Kit;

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
}
