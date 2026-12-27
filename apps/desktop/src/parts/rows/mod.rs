//! List rows: the rows' states, unread/read typography & fade hierarchy, hover actions, and how
//! the list builds them; the template is `column`'s.

pub mod action_pill;
pub mod column;
pub mod needs_row;
pub mod sender_row;
pub mod split_row;

use inbox_core::{Density, RowTemplate};
use inbox_api::Summary;
use inbox_engine::ai::row_line;
pub use inbox_engine::ai::row_line::{snippet, without_relay};
pub(super) use inbox_engine::ai::row_line::own_words;
pub(crate) use inbox_engine::ai::row_line::guessed_here;
use rune::{El, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::layout::Layout;
use crate::theme;

thread_local! {
    /// Active value of `Settings::list_dividers` for the current frame ("Lines between emails" in
    /// Settings › Look; on by default). Synced at frame start in `shell/mod.rs` and by list views.
    static LIST_DIVIDERS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// Whether the row currently being built should paint a bottom hairline separator between
    /// itself and the following sibling row in the same group. Set per-row by `parts/list.rs` and
    /// `shell/places.rs`, always cleared immediately after building the row. Keeping the hairline
    /// at the bottom *inside* the row's own root element guarantees it glides and feathers in
    /// lockstep with incoming-mail arrival motion and never pops in on row 1 when row 0 arrives.
    static BOTTOM_DIVIDER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn list_dividers_enabled() -> bool {
    LIST_DIVIDERS.with(std::cell::Cell::get)
}

pub fn set_list_dividers(on: bool) {
    LIST_DIVIDERS.with(|c| c.set(on));
}

pub fn set_bottom_divider(on: bool) {
    BOTTOM_DIVIDER.with(|c| c.set(on));
}

pub fn bottom_divider_active() -> bool {
    BOTTOM_DIVIDER.with(std::cell::Cell::get)
}

/// Color of the 1-real-pixel email row hairline, strictly derived from `theme::ink(dark).rule`
/// and automatically respecting Increase Contrast.
pub fn divider_color(k: &Kit) -> rune::Color {
    let i = theme::ink(k.dark);
    if theme::look().contrast || !k.dark {
        i.rule
    } else {
        i.rule.alpha(i.rule.a * 0.90)
    }
}

/// Builds the 1-physical-pixel bottom hairline element pinned inside a row's root container when
/// `LIST_DIVIDERS` and `BOTTOM_DIVIDER` are both armed for the row currently being built. Starts
/// strictly at the sender text column (`row_text_x`, never under the circular avatar) and runs to
/// the right edge (`0.0`). Because it lives inside the row root `El`, incoming-mail arrival motion
/// (`fold_glide` + `fold_feather`) glides and fades it with the row and row 1 never pops a
/// hairline when a new email arrives above it.
pub(super) fn bottom_divider_el(k: &Kit, density: Density, two_line: bool, avatars: bool) -> Option<El> {
    if !list_dividers_enabled() || !bottom_divider_active() {
        return None;
    }
    let start_x = row_text_x(density, two_line, avatars);
    let h = theme::frame::one_px();
    Some(
        el()
            .key("row-divider")
            .pin(Some(start_x), None, Some(0.0), Some(0.0))
            .h(h)
            .fill(divider_color(k))
            .inert()
            .a11y_hidden(),
    )
}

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

/// Tabular numeral font for right-aligned receipt amounts (uses theme ink tokens only).
pub(super) fn receipt_amount_font(unread: bool) -> rune::TextStyle {
    rune::TextStyle::new(13.5, if unread { 600.0 } else { 520.0 })
        .lh(18.0)
        .features("'tnum' 1")
}

/// Horizontal room reserved for a right-aligned receipt amount plus its leading gap.
pub(super) fn receipt_amount_reserve(amount: Option<&str>, unread: bool, min_col: f32) -> f32 {
    let Some(s) = amount else { return 0.0 };
    let w = rune::text::measure(s, &[], receipt_amount_font(unread), None).0.ceil();
    w.max(min_col) + 12.0
}

/// Right-aligned tabular monetary amount cell for Receipts & Records rows. Returns `None` when
/// Aplos is not sure of an amount (`amount == None`), never guessing or showing a placeholder.
pub(super) fn receipt_amount_cell(amount: Option<&str>, unread: bool, tone: RowTone, min_col: f32) -> Option<El> {
    let s = amount?;
    let font = receipt_amount_font(unread);
    let w = rune::text::measure(s, &[], font, None).0.ceil().max(min_col);
    Some(
        row()
            .key("receipt-amount")
            .w(w)
            .min_w(w)
            .justify_end()
            .center_y()
            .a11y_hidden()
            .child(text(s.to_owned()).font(font).color(tone.sender_color)),
    )
}

/// Appends a receipt's formatted amount to a row's spoken label only when not already spoken
/// (deduped by parsed currency + magnitude so reformatted amounts like `"1.234,56 €"` vs
/// `"€1,234.56"`, `"$40"` vs `"$40.00"`, or `"£18.50"` vs `"-£18.50"` are never spoken twice).
pub(super) fn with_spoken_amount(mut label: String, amount: Option<&str>) -> String {
    let Some(amt) = amount.filter(|a| !a.is_empty()) else {
        return label;
    };
    let already_spoken = if let Some(target) = crate::mail::receipts_view::parse_amount(amt) {
        crate::mail::receipts_view::parse_amounts_in_text(&label).into_iter().any(|(m, _)| {
            m.currency == target.currency && m.minor_units.abs() == target.minor_units.abs()
        }) || label.contains(amt)
    } else {
        label.contains(amt)
    };
    if !already_spoken {
        label.push_str(", ");
        label.push_str(amt);
    }
    label
}

/// Removes a redundant repetition of `amount_display` (including reformatted equivalents of the
/// same currency + magnitude) from a receipt row's displayed sentence once that amount stands in
/// the right-aligned spend column, cleaning up orphaned punctuation like `": ."` -> `"."`.
/// Falls back to the original `text` if stripping would leave nothing meaningful.
pub(super) fn strip_repeated_receipt_amount(text: &str, amount_display: Option<&str>) -> String {
    let Some(amt) = amount_display.filter(|a| !a.is_empty()) else {
        return text.to_owned();
    };
    let target = crate::mail::receipts_view::parse_amount(amt);
    let mut s = text.to_owned();
    let mut changed = false;

    if s.contains(amt) {
        for pat in [
            format!(": {amt} paid."),
            format!(": {amt} paid"),
            format!(" ({amt} paid)"),
            format!(" ({amt})"),
            format!("Paid {amt} to "),
            format!("paid {amt} to "),
            format!(" for {amt}"),
            format!(" of {amt}"),
        ] {
            if s.contains(&pat) {
                s = s.replace(&pat, "");
                changed = true;
            }
        }
        let colon_space = format!(": {amt} ");
        if s.contains(&colon_space) {
            s = s.replace(&colon_space, ": ");
            changed = true;
        }
        if s.contains(amt) {
            s = s.replace(amt, "");
            changed = true;
        }
    }

    // Also strip any differently formatted mention of the exact same `(currency, magnitude)`
    // (e.g. `"$40"` when `amt` is `"$40.00"`, or `"1.234,56 €"` when `amt` is `"€1,234.56"`).
    if let Some(ref want) = target {
        let spans: Vec<(usize, usize)> = crate::mail::receipts_view::scan_amount_spans(&s)
            .into_iter()
            .filter(|&(start, end)| {
                crate::mail::receipts_view::parse_amount(s[start..end].trim()).is_some_and(|m| {
                    m.currency == want.currency && m.minor_units.abs() == want.minor_units.abs()
                })
            })
            .collect();
        if !spans.is_empty() {
            for (start, end) in spans.into_iter().rev() {
                s.replace_range(start..end, "");
            }
            changed = true;
        }
    }

    if !changed {
        return text.to_owned();
    }

    let mut cleaned = s.split_whitespace().collect::<Vec<_>>().join(" ");
    loop {
        let next = cleaned
            .replace(": .", ".")
            .replace(":.", ".")
            .replace(": ,", ",")
            .replace(":,", ",")
            .replace("- .", ".")
            .replace("— .", ".")
            .replace("· .", ".")
            .replace(" .", ".")
            .replace(" ,", ",")
            .replace(" ;", ";")
            .replace(" ()", "")
            .replace("()", "");
        if next == cleaned {
            break;
        }
        cleaned = next;
    }
    let trimmed = cleaned
        .trim_end_matches(|c: char| matches!(c, ':' | '-' | '—' | '·' | ','))
        .trim();
    if !trimmed.chars().any(char::is_alphanumeric) {
        text.to_owned()
    } else {
        trimmed.to_owned()
    }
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
/// - Otherwise uses Contacts / Gravatar pictures and built-in brand logos (`mail::faces`),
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
    row_line::line(s, mail.settings().ai_row_summaries && !mail.in_sent(), mail.ai.sorts_new_mail(), crate::mail::smart::of_row)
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
pub(crate) mod tests {
    use super::*;
    use inbox_engine::ai::row_line::{copies, without_masthead, without_sender, without_subject};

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
        // Lines between emails on (default, tuned rhythm).
        set_list_dividers(true);
        assert_eq!(column::row_height(Density::Compact, false), 32.0);
        assert_eq!(column::row_height(Density::Default, false), 36.0);
        assert_eq!(column::row_height(Density::Roomy, false), 40.0);
        assert_eq!(column::row_height(Density::Compact, true), 47.0);
        assert_eq!(column::row_height(Density::Default, true), 51.0);
        assert_eq!(column::row_height(Density::Roomy, true), 57.0);
        assert_eq!(split_row::row_height(Density::Default), 51.0);
        assert_eq!(needs_row::row_height(Density::Default), 76.0);

        // Lines between emails off (exact original distances).
        set_list_dividers(false);
        assert_eq!(column::row_height(Density::Compact, false), 34.0);
        assert_eq!(column::row_height(Density::Default, false), 38.0);
        assert_eq!(column::row_height(Density::Roomy, false), 42.0);
        assert_eq!(column::row_height(Density::Compact, true), 52.0);
        assert_eq!(column::row_height(Density::Default, true), 56.0);
        assert_eq!(column::row_height(Density::Roomy, true), 62.0);
        assert_eq!(split_row::row_height(Density::Default), 56.0);
        assert_eq!(needs_row::row_height(Density::Default), 82.0);

        set_list_dividers(true);
    }

    pub(crate) fn summary_with_treatment(treatment: inbox_api::Treatment, short_summary: Option<&str>) -> Summary {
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

    #[test]
    fn receipts_rows_never_contradict_and_dedupe_repeated_amounts() {
        use crate::mail::receipts_view::{AmountContext, MoneyAmount, reconcile_visible_amount};
        let ctx = AmountContext { ai_row_summaries: true, sorts_new_mail: true, ..AmountContext::default() };

        // Contradiction guard: visible row text says £9.50 while candidate total is £12.60 -> None!
        let conflict = summary_with_treatment(
            inbox_api::Treatment::Hidden,
            Some("Harbor Coffee Co. receipt (Order 75707): £9.50 paid."),
        );
        let gbp_1260 = MoneyAmount::new("GBP", 1260, false);
        assert_eq!(reconcile_visible_amount(&conflict, gbp_1260.clone(), &ctx), None);

        // Subject tail contradiction on Lead::Summary row: short_summary has no amount, visible
        // subject tail names £9.50 while candidate is £12.60 -> None!
        let mut tail_conflict = summary_with_treatment(
            inbox_api::Treatment::Hidden,
            Some("Harbor Coffee order #75707 confirmed"),
        );
        tail_conflict.facts.subject = "Your receipt for £9.50".into();
        assert_eq!(reconcile_visible_amount(&tail_conflict, gbp_1260, &ctx), None);

        // Matching amount: keep amount AND strip redundant price cleanly (no orphaned `: .`).
        let tandem = summary_with_treatment(
            inbox_api::Treatment::Hidden,
            Some("Tandem Rides receipt (Order 93185): £1.50 paid."),
        );
        let gbp_150 = MoneyAmount::new("GBP", 150, false);
        assert_eq!(
            reconcile_visible_amount(&tandem, gbp_150, &ctx).map(|a| a.format_display()).as_deref(),
            Some("£1.50")
        );
        assert_eq!(
            strip_repeated_receipt_amount("Tandem Rides receipt (Order 93185): £1.50 paid.", Some("£1.50")),
            "Tandem Rides receipt (Order 93185)"
        );
        assert_eq!(
            strip_repeated_receipt_amount("Order total: $42.50.", Some("$42.50")),
            "Order total."
        );
        assert_eq!(
            strip_repeated_receipt_amount("Your receipt for £9.50", Some("£9.50")),
            "Your receipt"
        );
        assert_eq!(
            strip_repeated_receipt_amount("Lumen Energy statement: £96.21 collected by direct debit.", Some("£96.21")),
            "Lumen Energy statement: collected by direct debit."
        );
        assert_eq!(
            strip_repeated_receipt_amount("Paid $219.00 to Harbor Coffee & Gear (#HC-40918) — kettle & beans.", Some("$219.00")),
            "Harbor Coffee & Gear (#HC-40918) — kettle & beans."
        );

        // Foreign formats, punctuation, and sign mismatches via shared scan_amount_spans parser.
        let eur_space = summary_with_treatment(inbox_api::Treatment::Hidden, Some("Total: 1 234,56 €"));
        assert_eq!(
            reconcile_visible_amount(&eur_space, MoneyAmount::new("EUR", 123_456, false), &ctx)
                .map(|a| a.format_display())
                .as_deref(),
            Some("€1,234.56")
        );
        assert_eq!(reconcile_visible_amount(&eur_space, MoneyAmount::new("EUR", 23_456, false), &ctx), None);

        let chf_space = summary_with_treatment(inbox_api::Treatment::Hidden, Some("CHF 1 250.00 paid"));
        assert_eq!(reconcile_visible_amount(&chf_space, MoneyAmount::new("CHF", 100, false), &ctx), None);
        let fr_row = summary_with_treatment(inbox_api::Treatment::Hidden, Some("Fr. 12.00 paid"));
        assert_eq!(reconcile_visible_amount(&fr_row, MoneyAmount::new("CHF", 4_800, false), &ctx), None);
        let emdash = summary_with_treatment(inbox_api::Treatment::Hidden, Some("£9.50—paid"));
        assert_eq!(reconcile_visible_amount(&emdash, MoneyAmount::new("GBP", 1_260, false), &ctx), None);
        let per_mo = summary_with_treatment(inbox_api::Treatment::Hidden, Some("Plan $9.50/mo"));
        assert_eq!(reconcile_visible_amount(&per_mo, MoneyAmount::new("USD", 1_900, false), &ctx), None);

        // Opposite sign / charge-vs-refund polarity mismatches.
        let store_credit = summary_with_treatment(inbox_api::Treatment::Hidden, Some("Store credit: -$18.50"));
        assert_eq!(reconcile_visible_amount(&store_credit, MoneyAmount::new("USD", 1_850, false), &ctx), None);
        let invoice_due = summary_with_treatment(inbox_api::Treatment::Hidden, Some("Invoice #44: $18.50 due"));
        assert_eq!(reconcile_visible_amount(&invoice_due, MoneyAmount::new("USD", 1_850, true), &ctx), None);
        let no_refund = summary_with_treatment(inbox_api::Treatment::Hidden, Some("No refund. Total charged $40.00"));
        assert_eq!(
            reconcile_visible_amount(&no_refund, MoneyAmount::new("USD", 4_000, false), &ctx)
                .map(|a| a.format_display())
                .as_deref(),
            Some("$40.00")
        );

        // VoiceOver dedupe: reformatted mentions of the same currency + magnitude are spoken once.
        assert_eq!(with_spoken_amount("Order 1.234,56 €".into(), Some("€1,234.56")), "Order 1.234,56 €");
        assert_eq!(with_spoken_amount("Receipt $40".into(), Some("$40.00")), "Receipt $40");
        assert_eq!(with_spoken_amount("Receipt ¥12800".into(), Some("¥12,800")), "Receipt ¥12800");
        assert_eq!(with_spoken_amount("Refund £18.50".into(), Some("-£18.50")), "Refund £18.50");
        assert_eq!(with_spoken_amount("Kiln Hardware order #4019".into(), Some("$42.50")), "Kiln Hardware order #4019, $42.50");
    }

    #[test]
    fn receipts_rows_show_sure_amounts_right_aligned_and_hide_unsure_ones() {
        use rune::{Cx, Env, Runtime};

        struct Case {
            width: f32,
            narrow: bool,
            split: bool,
            amount: Option<&'static str>,
        }

        fn view(c: &Case, _: &mut Cx<Case>) -> El {
            theme::frame::set_width(c.width);
            split_row::set_pane_width(c.width);
            let k = Kit::neutral(true);
            let mail = crate::mail::Mail::new(
                inbox_core::Settings::default(),
                inbox_core::LocalClock::new(1_700_000_060_000, 0),
                &std::collections::HashMap::new(),
            );
            let mut s = summary_with_treatment(inbox_api::Treatment::Full, None);
            s.facts.sender = "Wolfeschlegelsteinhausenbergerdorff Hardware & Supplies Co.".into();
            s.participants = s.facts.sender.clone();
            s.people[0].name = s.facts.sender.clone();
            s.facts.subject = "Order confirmation and itemized invoice for winter workshop materials".into();
            s.facts.preview = "Thank you for your order.".into();
            let look = RowLook {
                layout: crate::layout::Layout::Column,
                density: Density::Default,
                template: RowTemplate::OneLine,
                marks: false,
                headings: true,
                narrow: c.narrow,
                needs: false,
                split: c.split,
                avatars: false,
            };
            let row_el = if c.split {
                split_row::thread_row_with_amount::<crate::app::App>(&k, &mail, &s, look, RowState::Rest, false, c.amount)
            } else {
                column::thread_row_with_amount::<crate::app::App>(&k, &mail, &s, look, RowState::Rest, c.amount)
            };
            rune::col().w_full().child(row_el.key("rec-row"))
        }

        for (width, narrow, split) in [(1180.0, false, false), (1180.0, true, false), (520.0, true, false), (340.0, true, true)] {
            for amt in ["£9.50", "$412.50", "CHF 1,240.00"] {
                let mut rt = Runtime::new(Case { width, narrow, split, amount: Some(amt) }, view, (width, 80.0), Env::new(true, 1.0));
                rt.frame(0.0);
                let els = rt.elements();
                let cell = els.iter().find(|e| e.key.as_deref() == Some("receipt-amount")).expect("sure amount must render");
                let expected_w = rune::text::measure(amt, &[], receipt_amount_font(true), None).0.ceil();
                assert!(cell.rect[2] + 0.5 >= expected_w, "amount {amt} must not truncate at width {width}: rect={:?}", cell.rect);
                assert!(cell.rect[0] + cell.rect[2] <= width + 0.5, "amount {amt} must stay inside viewport {width}: rect={:?}", cell.rect);
                let row_el = els.iter().find(|e| e.key.as_deref() == Some("rec-row")).expect("rec-row");
                assert!(row_el.label.as_deref().is_some_and(|l| l.contains(amt)), "VoiceOver label should announce amount {amt}: {:?}", row_el.label);
            }

            let mut rt = Runtime::new(Case { width, narrow, split, amount: None }, view, (width, 80.0), Env::new(true, 1.0));
            rt.frame(0.0);
            assert!(
                rt.elements().iter().all(|e| e.key.as_deref() != Some("receipt-amount")),
                "uncertain amount (None) must render zero receipt-amount cell at width {width}"
            );
        }
    }

    #[test]
    fn list_dividers_toggle_on_and_off_with_one_real_pixel_and_exact_heights() {
        use rune::{Cx, Env, Runtime};

        // 1 physical pixel at 1x, 2x, and 2x@125% zoom.
        theme::frame::set_pixel_scale(1.0);
        assert!((theme::frame::one_px() - 1.0).abs() < 1e-4);
        theme::frame::set_pixel_scale(2.0);
        assert!((theme::frame::one_px() - 0.5).abs() < 1e-4);
        theme::frame::set_pixel_scale(2.5);
        assert!((theme::frame::one_px() - 0.4).abs() < 1e-4);

        // Exact distances when off vs tuned distances when on.
        set_list_dividers(false);
        assert_eq!(column::row_height(Density::Default, false), 38.0);
        assert_eq!(column::row_height(Density::Default, true), 56.0);
        assert_eq!(split_row::row_height(Density::Default), 56.0);
        assert_eq!(needs_row::row_height(Density::Default), 82.0);

        set_list_dividers(true);
        assert_eq!(column::row_height(Density::Default, false), 36.0);
        assert_eq!(column::row_height(Density::Default, true), 51.0);
        assert_eq!(split_row::row_height(Density::Default), 51.0);
        assert_eq!(needs_row::row_height(Density::Default), 76.0);

        struct Case {
            on: bool,
            avatars: bool,
            needs: bool,
            scale: f32,
        }
        fn view(c: &Case, cx: &mut Cx<Case>) -> El {
            theme::frame::set_touch(false);
            theme::frame::set_width(900.0);
            theme::frame::set_pixel_scale(c.scale);
            split_row::set_pane_width(900.0);
            let mut settings = inbox_core::Settings::default();
            settings.list_dividers = c.on;
            set_list_dividers(c.on);
            let look = theme::begin(cx, true, &settings.theme, settings.accent, &inbox_core::LocalClock::new(0, 0));
            let k = theme::kit(look);
            let mail = crate::mail::Mail::new(settings, inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new());
            let s = summary_with_treatment(inbox_api::Treatment::Full, Some("Summary line"));
            let rlook = RowLook {
                layout: Layout::Column,
                density: Density::Default,
                template: RowTemplate::OneLine,
                marks: false,
                headings: true,
                narrow: false,
                split: true,
                needs: c.needs,
                avatars: c.avatars,
            };
            set_bottom_divider(c.on);
            let row_el = if c.needs {
                needs_row::thread_row::<crate::app::App>(&k, &mail, &s, rlook, RowState::Rest)
            } else {
                split_row::thread_row::<crate::app::App>(&k, &mail, &s, rlook, RowState::Rest, false)
            };
            set_bottom_divider(false);
            rune::col().w_full().child(row_el)
        }

        // On: 1-real-pixel bottom hairline in both scanning lists AND Needs you, text edge to 900.
        for (needs, avatars, scale) in [(false, true, 1.0), (false, true, 2.0), (false, false, 2.0), (true, true, 2.0)] {
            let mut rt = Runtime::new(Case { on: true, avatars, needs, scale }, view, (900.0, 100.0), Env::new(true, scale));
            rt.frame(0.0);
            let els = rt.elements();
            let div = els.iter().find(|e| e.key.as_deref() == Some("row-divider")).expect("divider must render when on");
            let expected_x = row_text_x(Density::Default, true, avatars);
            assert!((div.rect[0] - expected_x).abs() < 0.5, "needs={needs} avatars={avatars}: left {} != {expected_x}", div.rect[0]);
            assert!((div.rect[0] + div.rect[2] - 900.0).abs() < 0.5, "right edge must reach 900, got {}", div.rect[0] + div.rect[2]);
            assert!((div.rect[3] - (1.0 / scale)).abs() < 0.02, "scale={scale}: height {} != {}", div.rect[3], 1.0 / scale);
            if avatars {
                assert!(div.rect[0] > avatar_x() + avatar_size(Density::Default, true), "divider must start past avatar");
            }
        }

        // Off: zero hairline in both scanning lists and Needs you.
        for needs in [false, true] {
            let mut rt = Runtime::new(Case { on: false, avatars: true, needs, scale: 2.0 }, view, (900.0, 100.0), Env::new(true, 2.0));
            rt.frame(0.0);
            assert!(
                rt.elements().iter().all(|e| e.key.as_deref() != Some("row-divider")),
                "divider must not render when list_dividers is off (needs={needs})"
            );
        }

        // ⌘K exposes "Lines between emails" with live toggle & rows_key cache invalidation.
        let mut mail = crate::mail::Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new());
        assert!(mail.settings().list_dividers);
        let key_on = crate::parts::list::rows_key(&mail);
        assert!(
            mail.commands().iter().any(|c| c.label == "Lines between emails" && c.event == crate::mail::Event::SetListDividers(false) && c.checked == Some(true)),
            "⌘K must expose Lines between emails as checked when on"
        );
        let _ = mail.step(crate::mail::Event::SetListDividers(false), 1.0);
        assert!(!mail.settings().list_dividers);
        assert_ne!(crate::parts::list::rows_key(&mail), key_on, "toggling list_dividers must bust Rune row height cache");
        assert!(
            mail.commands().iter().any(|c| c.label == "Lines between emails" && c.event == crate::mail::Event::SetListDividers(true) && c.checked == Some(false)),
            "⌘K must update Lines between emails immediately when turned off"
        );

        set_list_dividers(true);
        theme::frame::set_pixel_scale(1.0);
    }
}
