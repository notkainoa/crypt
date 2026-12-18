//! The suggested actions at a row's right: none, one, or two small keys beside its time, always
//! there (never revealed by the pointer, never a state of the row), so the list reads the same
//! row after row and nothing in a row moves as the cursor does.
//!
//! The rules the row keeps:
//! - Static: decided by the row's data alone (its triage, a fresh sign-in), never by `RowState`,
//!   so a press, a hover or the cursor never changes a row's height or what's in it.
//! - Never more than two. A fresh sign-in's Copy code or Open link takes the Primary slot (the
//!   row's own old sign-in button is gone from its marks while one stands here), so the two are
//!   never three.
//! - Primary is the rightmost, against the time's slot, in one vertical line down the list;
//!   Secondary stands before it. Where the row is narrow or short of room they go in this order:
//!   the Secondary, then the Primary (`Plan::fit`), so the summary keeps at least 120 pt.
//! - Opaque and outside any clip: a `keycap`'s one hard point of shadow for the Primary, a hairline
//!   for the Secondary; never frosted (`backdrop_blur`), never a `craft::key`'s wide shadow.
//! - A press on a pill is the pill's own: it never opens the row, starts its drag, takes the list's
//!   keys or leaves its hover group (`.on_press_tx` + a no-op `.on_drag`, `.focusable(false)`, no
//!   `.hover_alone()`). While rows are picked, or with Shift or Cmd, it picks its row instead, as a
//!   press on the row does. Screen readers hear them in the row's own label (`Plan::spoken`), and
//!   the keys are the list's (`dispatch_row_action` is where Wave C connects `Event::RunAiAction`).

use std::hash::{Hash, Hasher};

use inbox_api::{ActionEmphasis, ActionKind, ActionSlot, ConfirmationPolicy, Key, SuggestedAction, Summary, TriageState};
use rune::{El, Icon, TextStyle, Tx, icon, row, text};
use rune_kit::Kit;

use super::{RowLook, RowState};
use crate::host::Host;
use crate::mail::{Event, Mail};
use crate::theme::{self, frame as f, weight};

/// Between the Secondary and the Primary.
pub const PILL_GAP: f32 = 6.0;
/// Between the pills and what stands after them (the time's slot), kept clear of a near miss.
pub const CLUSTER_GAP: f32 = 12.0;
/// A pill's side padding, and its glyph's size and gap to its label.
const PAD: f32 = 10.0;
const GLYPH: f32 = 12.0;
const GLYPH_GAP: f32 = 4.0;
/// The most characters a row's pill says.
pub const LABEL_MAX: usize = 16;

/// The pills' type: one weight for both, a keycap's size.
const PILL_FONT: TextStyle = TextStyle::new(12.0, 520.0).lh(15.0);

/// How much room the row has: what's said is cut to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tier {
    /// A phone's width or Split view's column: at most one, 108 pt.
    Narrow,
    /// 680 to 860 pt: at most one, 120 pt.
    Medium,
    /// 860 pt and wider: two, 112 and 136 pt.
    Wide,
}

pub fn tier(look: RowLook) -> Tier {
    let w = f::width();
    if look.split || look.narrow || w < 680.0 {
        Tier::Narrow
    } else if w < 860.0 {
        Tier::Medium
    } else {
        Tier::Wide
    }
}

impl Tier {
    fn most(self) -> usize {
        if self == Tier::Wide { 2 } else { 1 }
    }
    /// The widest a (secondary, primary) pill is.
    fn max_w(self) -> (f32, f32) {
        match self {
            Tier::Wide => (112.0, 136.0),
            Tier::Medium => (0.0, 120.0),
            Tier::Narrow => (0.0, 108.0),
        }
    }
}

/// What pressing a pill does.
#[derive(Clone, Debug, PartialEq)]
pub enum PillAction {
    /// One of the engine's suggestions for the row.
    Suggested(SuggestedAction),
    /// A fresh sign-in's code, put on the clipboard.
    SignInCopy { code: String },
    /// A fresh sign-in's link (or its mail where the engine found no link).
    SignInOpen { link: Option<String> },
}

/// One pill, as it's said and what it does.
#[derive(Clone, Debug)]
pub struct Pill {
    /// The suggestion's id, or `signin`: the pill's key under its row.
    pub id: String,
    /// Cut to `LABEL_MAX` characters, verb first.
    pub label: String,
    /// More words: the tooltip and the row's spoken label.
    pub detail: Option<String>,
    pub primary: bool,
    pub glyph: Option<&'static Icon>,
    /// The key that does it, where it has one (the tooltip draws it; never in `detail`).
    pub shortcut: Option<&'static str>,
    pub action: PillAction,
}

impl PartialEq for Pill {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.label == other.label
            && self.detail == other.detail
            && self.primary == other.primary
            && self.glyph.map(|g| g.name) == other.glyph.map(|g| g.name)
            && self.shortcut == other.shortcut
            && self.action == other.action
    }
}

/// A row's pills, secondary first: the last is the Primary, against the time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub pills: Vec<Pill>,
}

/// The glyph a kind of action leads with, where it has one.
fn glyph_of(kind: ActionKind) -> Option<&'static Icon> {
    use crate::icons;
    Some(match kind {
        ActionKind::PayInvoice => &icons::CREDIT_CARD,
        ActionKind::OpenLink | ActionKind::TrackPackage | ActionKind::ReviewDoc | ActionKind::ViewAttachment => &icons::EXTERNAL,
        ActionKind::Snooze | ActionKind::FollowUp => &icons::CLOCK,
        ActionKind::Archive => &icons::ARCHIVE,
        ActionKind::QuickReply | ActionKind::AiDraftReply | ActionKind::ReplyAll => &icons::REPLY,
        ActionKind::RsvpAccept | ActionKind::RsvpDecline | ActionKind::RsvpMaybe | ActionKind::AddToCalendar => &icons::CALENDAR,
        ActionKind::Unsubscribe => &icons::BELL_OFF,
        _ => return None,
    })
}

fn clip(label: &str) -> String {
    let label = label.trim();
    if label.chars().count() <= LABEL_MAX { label.to_owned() } else { label.chars().take(LABEL_MAX - 1).collect::<String>() + "…" }
}

/// Whether the engine's triage of a row is one the list says (decided, seeded, or kept stale
/// until decided again).
pub fn says(t: &Summary) -> bool {
    t.triage
        .as_ref()
        .is_some_and(|r| matches!(r.state, TriageState::Ready | TriageState::Seeded | TriageState::Stale))
}

/// Whether the list may say anything of the AI on this row: not a result of search (its words
/// are marked), not a message that looks like someone it isn't, not while multi-picking, and not
/// on touch (where rows are scrolled with a finger and acted on in the reader).
fn eligible(mail: &Mail, t: &Summary, searching: bool) -> bool {
    !searching && t.impostor.is_none() && !mail.picking() && !f::touch()
}

/// What a fresh sign-in's own pill is (the Primary slot's before any suggestion).
fn sign_in_pill(mail: &Mail, t: &Summary) -> Option<Pill> {
    use crate::mail::signin::Kind;
    let found = mail.signin_of_row(&t.key)?;
    let (label, detail, action) = match (&found.sign.code, found.sign.kind) {
        (Some(code), _) => {
            let shown = inbox_core::signin::shown(code);
            let label = if shown.chars().count() + 5 <= LABEL_MAX { format!("Copy {shown}") } else { "Copy code".to_owned() };
            (label, Some(format!("Copy {}'s code", found.sign.service)), PillAction::SignInCopy { code: code.clone() })
        }
        (None, kind) => {
            let words = if found.sign.link.is_some() || kind == Kind::Link { "Open link" } else { "Open email" };
            (words.to_owned(), Some(format!("{words}: {}", found.sign.service)), PillAction::SignInOpen { link: found.sign.link.clone() })
        }
    };
    Some(Pill { id: "signin".to_owned(), label, detail, primary: true, glyph: matches!(action, PillAction::SignInOpen { .. }).then_some(&crate::icons::EXTERNAL), shortcut: None, action })
}

fn suggested_pill(a: &SuggestedAction, primary: bool) -> Pill {
    Pill { id: a.id.clone(), label: clip(&a.label), detail: a.detail.clone(), primary, glyph: glyph_of(a.kind), shortcut: None, action: PillAction::Suggested(a.clone()) }
}

/// The pills this row has: none, one or two, for the list this wide (`tier`). A fresh sign-in is
/// the Primary; the engine's suggestions follow it in the slots it gave them.
pub fn plan(mail: &Mail, t: &Summary, look: RowLook, searching: bool) -> Plan {
    if !eligible(mail, t, searching) || mail.in_drafts() || mail.in_spam(&t.key) || mail.in_trash(&t.key) {
        return Plan::default();
    }
    let ai = mail.settings().ai_row_actions;
    let mut offered: Vec<SuggestedAction> = Vec::new();
    if ai && says(t) && let Some(r) = &t.triage {
        offered = r
            .row_actions
            .iter()
            .filter(|a| {
                a.live()
                    && !mail.ai.is_action_in_flight(&t.key, &a.id)
                    && a.confirm != ConfirmationPolicy::Blocked
                    && matches!(a.slot, ActionSlot::RowPrimary | ActionSlot::RowSecondary)
            })
            .cloned()
            .collect();
        // Ensure overdue Waiting-on threads always offer a 1-click "Follow up" bump pill.
        let has_followup = offered.iter().any(|a| {
            matches!(a.kind, ActionKind::FollowUp | ActionKind::AiDraftReply)
                || a.label.eq_ignore_ascii_case("Follow up")
        });
        if r.waiting_overdue
            && !has_followup
            && !mail.ai.is_action_in_flight(&t.key, "waiting-followup")
        {
            let mut bump = SuggestedAction::new(
                "waiting-followup",
                ActionKind::AiDraftReply,
                ActionSlot::RowPrimary,
                "Follow up",
            );
            bump.emphasis = ActionEmphasis::Primary;
            bump.detail = Some("Draft a polite, concise follow-up bump".to_owned());
            offered.insert(0, bump);
        }
    }
    let sign_in = sign_in_pill(mail, t);
    let mut pills: Vec<Pill> = Vec::new();
    // The engine's Primary (its slot, else its emphasis, else its first) and one more.
    let primary_at = offered.iter().position(|a| a.slot == ActionSlot::RowPrimary).or_else(|| offered.iter().position(|a| a.emphasis == ActionEmphasis::Primary)).unwrap_or(0);
    if let Some(sign) = sign_in {
        pills.push(sign);
        if let Some(second) = offered.iter().find(|a| a.kind != ActionKind::CopyCode) {
            pills.insert(0, suggested_pill(second, false));
        }
    } else if !offered.is_empty() {
        let primary = &offered[primary_at];
        if let Some(second) = offered.iter().enumerate().find(|(n, _)| *n != primary_at).map(|(_, a)| a) {
            pills.push(suggested_pill(second, false));
        }
        pills.push(suggested_pill(primary, true));
    }
    pills.truncate(inbox_api::MAX_ROW_ACTIONS);
    // The tier's most, the Primary kept.
    let most = tier(look).most();
    while pills.len() > most {
        pills.remove(0);
    }
    Plan { pills }
}

/// A text's width in this type, kept by words: a row builds every frame it scrolls.
fn measure(words: &str) -> f32 {
    thread_local! {
        static CACHE: std::cell::RefCell<std::collections::HashMap<String, f32>> = std::cell::RefCell::new(std::collections::HashMap::new());
    }
    CACHE.with_borrow_mut(|c| {
        if let Some(w) = c.get(words) {
            return *w;
        }
        let w = rune::text::measure(words, &[], weight(PILL_FONT, 520.0), None).0.ceil();
        if c.len() > 512 {
            c.clear();
        }
        c.insert(words.to_owned(), w);
        w
    })
}

impl Pill {
    /// The pill's width: its words and glyph and the padding round them, held to the tier's most.
    fn wide(&self, tier: Tier) -> f32 {
        let (second, first) = tier.max_w();
        let max = if self.primary { first } else { second };
        let glyph = if self.glyph.is_some() { GLYPH + GLYPH_GAP } else { 0.0 };
        (measure(&self.label) + glyph + 2.0 * PAD).min(if max > 0.0 { max } else { f32::MAX })
    }
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.pills.is_empty()
    }

    /// Whether a fresh sign-in's pill is one of them (so the row's marks leave its old button out).
    pub fn has_sign_in(&self) -> bool {
        self.pills.iter().any(|p| p.id == "signin")
    }

    /// The pills' width, and the gap that keeps them off the time: what a one-line row's words
    /// give up to them. Zero for none.
    pub fn reserve(&self, look: RowLook) -> f32 {
        if self.pills.is_empty() {
            return 0.0;
        }
        let tier = tier(look);
        self.pills.iter().map(|p| p.wide(tier)).sum::<f32>() + PILL_GAP * (self.pills.len() - 1) as f32 + CLUSTER_GAP
    }

    /// Drops what the summary can't spare room for: the Secondary below 200 pt, then the Primary
    /// below 120 (`room`: what the row's words have before pills).
    pub fn fit(mut self, look: RowLook, room: f32) -> Plan {
        loop {
            let left = room - self.reserve(look);
            if self.pills.len() >= 2 && left < 200.0 {
                self.pills.remove(0);
            } else if !self.pills.is_empty() && left < 120.0 {
                self.pills.clear();
            } else {
                return self;
            }
        }
    }

    /// What a screen reader says of them, in the row's label: "Pay $42.10, Later".
    pub fn spoken(&self) -> Vec<String> {
        self.pills.iter().rev().map(|p| p.label.clone()).collect()
    }
}

/// The row's label with its actions at its end: "…, actions: Pay $42.10, Later".
pub fn spoken_label(label: String, plan: &Plan) -> String {
    let said = plan.spoken();
    if said.is_empty() { label } else { format!("{label}, actions: {}", said.join(", ")) }
}

/// A fingerprint of everything in a row that triage and its actions say: its revision, state,
/// summary and live actions. A row's cache key (`parts/list.rs`): when the engine re-decides a
/// row only that row is built again.
pub fn stamp(t: &Summary) -> u64 {
    t.triage.as_ref().map_or(0, stamp_row)
}

/// `stamp` of a row's triage itself.
pub fn stamp_row(r: &inbox_api::ThreadTriageRow) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (r.triage_rev, r.state.slug(), r.treatment.slug(), &r.short_summary, r.due_date_ms, r.due_date_only, r.awaiting_reply, r.waiting_overdue).hash(&mut h);
    for a in &r.row_actions {
        (&a.id, &a.label, a.slot as u8, a.executed, a.dismissed).hash(&mut h);
    }
    h.finish() | 1
}

/// What a row's pills are built for: whether Wave C's settings, a sign-in's freshness, the
/// place, or optimistic in-flight action pills put a pill there or took it away, in a number a
/// row's cache key holds.
pub fn gate(mail: &Mail, t: &Summary) -> u64 {
    let s = mail.settings();
    let bits = [s.ai_row_actions, s.ai_row_summaries, mail.in_drafts(), mail.in_spam(&t.key), mail.in_trash(&t.key), mail.signin_of_row(&t.key).is_some()];
    let mut flags = bits.iter().enumerate().fold(0u64, |acc, (n, b)| acc | (u64::from(*b) << n));
    if let Some(r) = &t.triage {
        for (idx, a) in r.row_actions.iter().take(8).enumerate() {
            if mail.ai.is_action_in_flight(&t.key, &a.id) {
                flags |= 1u64 << (16 + idx);
            }
        }
        if r.waiting_overdue && mail.ai.is_action_in_flight(&t.key, "waiting-followup") {
            flags |= 1u64 << 24;
        }
    }
    flags
}

/// Connects a pill to what it does (`Event::RunAiAction` executes through `app::triage_actions`
/// with safe URL checks, confirmation popovers, Never Reply Blind, and Undo).
pub fn dispatch_row_action<S: Host>(s: &mut S, key: &Key, action: &PillAction, tx: &mut Tx) {
    use crate::mail::smart;
    match action {
        PillAction::SignInCopy { code } => s.send(Event::Glance(smart::Act::CopyCode(key.clone(), code.clone())), tx),
        PillAction::SignInOpen { link } => s.send(Event::Glance(smart::Act::SignIn(key.clone(), link.clone())), tx),
        PillAction::Suggested(a) => {
            if !s.mail().ai.is_action_in_flight(key, &a.id) {
                s.send(Event::RunAiAction { key: key.clone(), action: a.clone() }, tx);
            }
        }
    }
}

/// One pill: a keycap for the Primary, a hairline for the Secondary. Both a quiet 520 weight.
fn build<S: Host>(k: &Kit, key: &Key, p: &Pill, tier: Tier, height: f32, state: RowState) -> El {
    let i = theme::ink(k.dark);
    let (second, first) = tier.max_w();
    let max = if p.primary { first } else { second };
    let label = text(p.label.clone()).font(weight(PILL_FONT, 520.0)).color(if p.primary { i.text } else { i.muted }).truncate().shrink().min_w(0.0).a11y_hidden();
    let mut b = row()
        .key(format!("row-act-{}-{}-{}", key.account, key.id, p.id))
        .role("button")
        .label(match &p.detail {
            Some(d) => format!("{}: {d}", p.label),
            None => p.label.clone(),
        })
        // Not a stop of the Tab key and not a taker of the list's keys: a click leaves focus on the list.
        .focusable(false)
        .h(height)
        .px(PAD)
        .gap(GLYPH_GAP)
        .center_y()
        .radius(theme::craft::CELL)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer);
    if max > 0.0 {
        b = b.max_w(max);
    }
    if let Some(g) = p.glyph {
        b = b.child(icon(g, GLYPH).color(if p.primary { i.muted } else { i.faint }).a11y_hidden());
    }
    b = b.child(label);
    // Tooltip via `.help(label)` + `.shortcut_hint(...)` (never repeat the shortcut inside `.help`).
    let tip_words = p.detail.as_deref().unwrap_or(&p.label);
    let help = crate::parts::tooltip::unless_touch(tip_words.to_owned());
    if !help.is_empty() {
        b = b.help(help);
    }
    if let Some(sc) = p.shortcut {
        b = b.shortcut_hint(sc.to_owned());
    }
    let b = if p.primary {
        // A keycap: the one hard point of shadow. In dark mode `i.chosen` already lifts cleanly
        // above `i.selected`; in light mode `i.page` keeps a crisp face on a picked row's fill.
        let b = theme::craft::keycap(b, k.dark);
        if !k.dark && state == RowState::Selected { b.fill(i.page) } else { b }
    } else {
        b.border(1.0, i.rule)
    };
    let (key, action) = (key.clone(), p.action.clone());
    let b = b
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            let m = tx.mods();
            // The row's own rule: with rows picked, or Shift or Cmd, a press picks its row.
            if m.shift {
                s.send(Event::PickTo(key.clone()), tx);
            } else if m.cmd || s.mail().picking() {
                s.send(Event::TogglePickOf(key.clone()), tx);
            } else {
                dispatch_row_action(s, &key, &action, tx);
            }
        })
        // A press that wobbles is still the pill's: it never starts the row's drag to the drawer.
        .on_drag(|_: &mut S, _: &mut rune::Drag, _: &mut Tx| {});
    k.interactive(theme::craft::press(b))
}

/// The pills as the row sets them: `None` for none. Not inside the row's clipped words, and
/// mounted after them in the row (`column::frame`), so a screen reader reads the row's label and
/// the pills stand beside it.
pub fn cluster<S: Host>(k: &Kit, t: &Summary, look: RowLook, state: RowState, plan: &Plan) -> Option<El> {
    if plan.pills.is_empty() {
        return None;
    }
    let tier = tier(look);
    let height = pill_height(look);
    let mut r = row().key("row-actions").gap(PILL_GAP).center_y();
    for p in &plan.pills {
        r = r.child(build::<S>(k, &t.key, p, tier, height, state));
    }
    Some(r)
}

/// A pill's height: 24 on the one-line row (5 pt of air in its 34 pt surface), 22 on the two-line.
pub fn pill_height(look: RowLook) -> f32 {
    if look.split || look.narrow { 22.0 } else { 24.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(id: &str, kind: ActionKind, slot: ActionSlot, label: &str) -> SuggestedAction {
        SuggestedAction::new(id, kind, slot, label)
    }

    #[test]
    fn labels_are_cut_to_sixteen() {
        assert_eq!(clip("Pay $42.10"), "Pay $42.10");
        assert_eq!(clip("Review the signed agreement").chars().count(), LABEL_MAX);
        assert!(clip("Review the signed agreement").ends_with('…'));
    }

    #[test]
    fn a_row_never_has_more_than_two() {
        let plan = Plan { pills: vec![suggested_pill(&action("a", ActionKind::Snooze, ActionSlot::RowSecondary, "Later"), false), suggested_pill(&action("b", ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay $42.10"), true)] };
        assert_eq!(plan.pills.len(), inbox_api::MAX_ROW_ACTIONS);
        // Primary last (rightmost); spoken from the Primary.
        assert!(plan.pills[1].primary && !plan.pills[0].primary);
        assert_eq!(plan.spoken(), ["Pay $42.10", "Later"]);
        assert_eq!(spoken_label("Ana, Invoice".to_owned(), &plan), "Ana, Invoice, actions: Pay $42.10, Later");
        assert_eq!(spoken_label("Ana".to_owned(), &Plan::default()), "Ana");
    }

    #[test]
    fn fit_drops_the_secondary_then_the_primary() {
        let look = crate::parts::rows::RowLook { layout: crate::layout::Layout::Column, density: inbox_core::Density::Default, template: inbox_core::RowTemplate::OneLine, marks: false, headings: true, narrow: false, split: false };
        let two = Plan { pills: vec![suggested_pill(&action("a", ActionKind::Snooze, ActionSlot::RowSecondary, "Later"), false), suggested_pill(&action("b", ActionKind::OpenLink, ActionSlot::RowPrimary, "Track"), true)] };
        let width = two.reserve(look);
        assert!(width > 0.0);
        // Room for both and 200 to spare: both. 199: the Secondary goes. Short of 120: none.
        assert_eq!(two.clone().fit(look, width + 400.0).pills.len(), 2);
        let one = two.clone().fit(look, width + 150.0);
        assert_eq!(one.pills.len(), 1);
        assert!(one.pills[0].primary);
        assert!(two.fit(look, 100.0).pills.is_empty());
    }

    #[test]
    fn a_rows_stamp_follows_what_triage_says() {
        let row = inbox_api::ThreadTriageRow { state: TriageState::Ready, short_summary: Some("Invoice due Friday".into()), triage_rev: 3, ..Default::default() };
        let first = stamp_row(&row);
        assert_ne!(first, 0);
        assert_ne!(stamp_row(&inbox_api::ThreadTriageRow { triage_rev: 4, ..row.clone() }), first);
        let mut with_action = row.clone();
        with_action.row_actions.push(action("a", ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay"));
        assert_ne!(stamp_row(&with_action), first);
        assert_eq!(stamp_row(&row), first);
    }
}
