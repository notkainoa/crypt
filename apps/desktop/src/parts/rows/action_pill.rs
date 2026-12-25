//! The suggested actions at a row's right: none, one, or two small keys beside its time.
//!
//! Visibility policy ("Calm by Default"):
//! - **Always visible (pinned at rest):** ONLY fresh zero-open / ephemeral utility actions:
//!   - Fresh 2FA / sign-in codes (`SignInCopy` or `ActionKind::CopyCode`, respecting expiry — once
//!     expired, no longer pinned)
//!   - Fresh magic sign-in / login links (`SignInOpen` or `ActionKind::OpenLink` whose label,
//!     detail, URL, or `Summary.signin` fact indicates a sign-in / login / email-verification link,
//!     respecting expiry)
//! - **Hover or keyboard-selection reveal:** ALL other suggested row action pills (`Quick Reply`,
//!   `Pay`, `Track`, `Follow up`, `Accept`/`Decline`, `Review`, etc.) are hidden while the row is
//!   at rest (`RowState::Rest`), giving the 1-line AI summary the full row width, and reveal
//!   cleanly on the right when the row is hovered or focused/selected via keyboard (`J`/`K`).
//!
//! Layout & interaction rules:
//! - Uniform row height: revealing pills never changes a row's height (`38 pt` 1-line / `56 pt`
//!   2-line & Split) and never overlaps timestamps or row marks.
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
//!   the keys are the list's (`dispatch_row_action` connects `Event::RunAiAction`).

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
    let w = if f::split() { super::split_row::pane_width() } else { f::width() };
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

/// When a row action pill is displayed ("Calm by Default" policy).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Visibility {
    /// Pinned even while the row is at rest: ONLY fresh zero-open / ephemeral utility actions
    /// (2FA / sign-in codes and magic sign-in / login links, respecting expiry).
    AlwaysVisible,
    /// Hidden while the row is at rest so the 1-line AI summary gets the full row width;
    /// revealed cleanly when the row is hovered or selected/focused via keyboard (`J`/`K`).
    HoverOrSelected,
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
    pub visibility: Visibility,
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
            && self.visibility == other.visibility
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

/// Whether the list may say anything of the AI on this row: not a message that looks like
/// someone it isn't, not while multi-picking, and not on touch (where rows are scrolled with a
/// finger and acted on in the reader). Enabled in both main Inbox and Search results.
fn eligible(mail: &Mail, t: &Summary, _searching: bool) -> bool {
    t.impostor.is_none() && !mail.picking() && !f::touch()
}

/// Whether a row's ephemeral 2FA code or magic sign-in link is still fresh at `now_ms`.
/// Respects explicit `Summary.signin.expires` or a stated duration in the preview/summary
/// (e.g. "expires in 10 minutes", "valid for 15 minutes"), falling back to
/// `inbox_core::signin::FRESH_MS` (15 min) and capping at `inbox_core::signin::LONGEST_MS` (60 min).
pub fn is_fresh_ephemeral(t: &Summary, now_ms: i64) -> bool {
    let date_ms = t.facts.date;
    let stated_expires = t
        .signin
        .as_ref()
        .and_then(|s| s.expires)
        .or_else(|| {
            inbox_core::signin::lasts(&t.facts.preview)
                .or_else(|| {
                    t.triage
                        .as_ref()
                        .and_then(|r| r.short_summary.as_deref())
                        .and_then(inbox_core::signin::lasts)
                })
                .map(|dur| date_ms.saturating_add(dur))
        });
    inbox_core::signin::fresh(date_ms, stated_expires, now_ms)
}

/// Whether a suggested `OpenLink` represents a magic sign-in, login, or email-verification link.
pub fn is_magic_signin_link(a: &SuggestedAction, t: &Summary) -> bool {
    if a.kind != ActionKind::OpenLink {
        return false;
    }
    // 1. Engine extracted a sign-in link fact on this row.
    if let Some(si) = &t.signin
        && si.link.is_some()
        && (a.url.is_none() || a.url.as_deref() == si.link.as_deref())
    {
        return true;
    }
    // 2. Explicit sign-in / login / verification label.
    let label = a.label.trim().to_ascii_lowercase();
    const AUTH_LABELS: &[&str] = &[
        "sign in",
        "sign-in",
        "signin",
        "log in",
        "log-in",
        "login",
        "magic link",
        "open magic link",
        "verify email",
        "verify account",
        "verify your email",
        "confirm email",
        "confirm account",
        "confirm your email",
        "continue signing in",
        "open login",
        "open sign-in",
        "open sign in",
    ];
    if AUTH_LABELS.iter().any(|p| label == *p || label.starts_with(&format!("{p} "))) {
        return true;
    }
    // 3. Detail explicitly names a magic/sign-in/login/verification link.
    if let Some(detail) = a.detail.as_deref() {
        let d = detail.trim().to_ascii_lowercase();
        const AUTH_DETAILS: &[&str] = &[
            "magic link",
            "sign-in link",
            "sign in link",
            "login link",
            "log in link",
            "sign in to ",
            "log in to ",
            "verify your email",
            "confirm your email",
        ];
        if AUTH_DETAILS.iter().any(|p| d.contains(p)) {
            return true;
        }
    }
    // 4. Auth magic-link / verification URL pattern.
    if let Some(url) = a.url.as_deref() {
        let u = url.to_ascii_lowercase();
        const AUTH_URL_PATTERNS: &[&str] = &[
            "/auth/magic",
            "/magic-link",
            "/magic_link",
            "/magiclink",
            "/login/magic",
            "/signin/magic",
            "/sign-in/magic",
            "/verify-email",
            "/verify_email",
            "/email-verify",
            "/confirm-email",
            "/confirm_email",
        ];
        if AUTH_URL_PATTERNS.iter().any(|p| u.contains(p)) {
            return true;
        }
        let has_auth_path = ["/auth/", "/login", "/signin", "/sign-in", "/verify"].iter().any(|p| u.contains(p));
        let has_token = ["token=", "code=", "nonce=", "magic="].iter().any(|p| u.contains(p));
        if has_auth_path && has_token {
            return true;
        }
    }
    // 5. Generic "Open link" / "Verify" / "Confirm" on a row with sign-in intent.
    if matches!(label.as_str(), "open link" | "verify" | "confirm")
        && (t.signin.is_some() || inbox_core::signin::intent(&t.facts.subject, &t.facts.preview))
    {
        return true;
    }
    false
}

/// Classifies whether `action` stays pinned at rest (`AlwaysVisible`) or reveals only on hover /
/// keyboard selection (`HoverOrSelected`).
pub fn visibility_of(t: &Summary, action: &PillAction, now_ms: i64) -> Visibility {
    match action {
        PillAction::SignInCopy { .. } | PillAction::SignInOpen { .. } => {
            if is_fresh_ephemeral(t, now_ms) {
                Visibility::AlwaysVisible
            } else {
                Visibility::HoverOrSelected
            }
        }
        PillAction::Suggested(a) => match a.kind {
            ActionKind::CopyCode if is_fresh_ephemeral(t, now_ms) => Visibility::AlwaysVisible,
            ActionKind::OpenLink if is_magic_signin_link(a, t) && is_fresh_ephemeral(t, now_ms) => {
                Visibility::AlwaysVisible
            }
            _ => Visibility::HoverOrSelected,
        },
    }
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
            let words = if found.sign.link.is_some() || kind == Kind::Link { "Sign in" } else { "Open email" };
            (words.to_owned(), Some(format!("{words}: {}", found.sign.service)), PillAction::SignInOpen { link: found.sign.link.clone() })
        }
    };
    let visibility = visibility_of(t, &action, mail.clock().now_ms);
    Some(Pill { id: "signin".to_owned(), label, detail, primary: true, visibility, glyph: matches!(action, PillAction::SignInOpen { .. }).then_some(&crate::icons::EXTERNAL), shortcut: None, action })
}

fn suggested_pill(a: &SuggestedAction, primary: bool, visibility: Visibility) -> Pill {
    Pill { id: a.id.clone(), label: clip(&a.label), detail: a.detail.clone(), primary, visibility, glyph: glyph_of(a.kind), shortcut: None, action: PillAction::Suggested(a.clone()) }
}

/// The pills this row has: none, one or two, for the list this wide (`tier`). A fresh sign-in is
/// the Primary; the engine's suggestions follow it in the slots it gave them. Callers filter with
/// [`Plan::for_state`] so non-ephemeral pills stay hidden at rest and reveal on hover/selection.
pub fn plan(mail: &Mail, t: &Summary, look: RowLook, searching: bool) -> Plan {
    if !eligible(mail, t, searching) || mail.in_drafts() || mail.in_spam(&t.key) || mail.in_trash(&t.key) {
        return Plan::default();
    }
    let now_ms = mail.clock().now_ms;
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
    // In Newsletters (`@bucket:newsletters`), ensure every active publication row offers a calm
    // hover/selection-only `Unsubscribe` action pill (`Visibility::HoverOrSelected`).
    if !searching
        && inbox_api::SidebarBucket::from_scope(mail.band_scope().mailbox_id())
            == Some(inbox_api::SidebarBucket::Newsletters)
    {
        let sender_key = crate::mail::newsletters::normalize_sender_key(t);
        let unsub_id = format!("nl-row-unsub-{sender_key}");
        let has_unsub = offered.iter().any(|a| a.kind == ActionKind::Unsubscribe);
        if !has_unsub
            && !mail.newsletters.is_unsubscribed(&sender_key)
            && !mail.ai.is_action_in_flight(&t.key, &unsub_id)
        {
            let mut unsub = SuggestedAction::new(
                unsub_id,
                ActionKind::Unsubscribe,
                ActionSlot::RowPrimary,
                "Unsubscribe",
            );
            unsub.emphasis = ActionEmphasis::Secondary;
            unsub.detail = Some(format!("Unsubscribe from {}", t.facts.sender));
            offered.insert(0, unsub);
        }
    }
    let vis_of_suggested = |a: &SuggestedAction| visibility_of(t, &PillAction::Suggested(a.clone()), now_ms);
    let sign_in = sign_in_pill(mail, t);
    let mut pills: Vec<Pill> = Vec::new();
    // Prefer an AlwaysVisible suggestion (fresh code / magic link) for Primary so narrow tiers
    // never truncate it; otherwise follow the engine's Primary slot / emphasis / first.
    let primary_at = offered
        .iter()
        .position(|a| a.slot == ActionSlot::RowPrimary && vis_of_suggested(a) == Visibility::AlwaysVisible)
        .or_else(|| offered.iter().position(|a| vis_of_suggested(a) == Visibility::AlwaysVisible))
        .or_else(|| offered.iter().position(|a| a.slot == ActionSlot::RowPrimary))
        .or_else(|| offered.iter().position(|a| a.emphasis == ActionEmphasis::Primary))
        .unwrap_or(0);
    if let Some(sign) = sign_in {
        let is_sign_open = matches!(sign.action, PillAction::SignInOpen { .. });
        pills.push(sign);
        if let Some(second) = offered.iter().find(|a| {
            a.kind != ActionKind::CopyCode && !(is_sign_open && is_magic_signin_link(a, t))
        }) {
            pills.insert(0, suggested_pill(second, false, vis_of_suggested(second)));
        }
    } else if !offered.is_empty() {
        let primary = &offered[primary_at];
        if let Some(second) = offered.iter().enumerate().find(|(n, _)| *n != primary_at).map(|(_, a)| a) {
            pills.push(suggested_pill(second, false, vis_of_suggested(second)));
        }
        pills.push(suggested_pill(primary, true, vis_of_suggested(primary)));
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

    /// Applies the "Calm by Default" visibility policy for `state`:
    /// - At `RowState::Rest` (idle/unhovered): keeps ONLY `Visibility::AlwaysVisible` pills
    ///   (fresh 2FA codes & magic sign-in links), leaving all other rows calm so the 1-line AI
    ///   summary gets full width.
    /// - At `RowState::Focused | RowState::Selected` (hovered or keyboard-selected via `J`/`K`):
    ///   reveals all planned pills cleanly on the right.
    pub fn for_state(mut self, state: RowState) -> Plan {
        if state == RowState::Rest {
            self.pills.retain(|p| p.visibility == Visibility::AlwaysVisible);
            if let [only] = self.pills.as_mut_slice() {
                only.primary = true;
            }
        }
        self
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

/// What a row's pills are built for: whether Wave C's settings, a sign-in's freshness, ephemeral
/// code/magic-link freshness, the place, or optimistic in-flight action pills put a pill there or
/// took it away, in a number a row's cache key holds.
pub fn gate(mail: &Mail, t: &Summary) -> u64 {
    let s = mail.settings();
    let in_newsletters = inbox_api::SidebarBucket::from_scope(mail.band_scope().mailbox_id())
        == Some(inbox_api::SidebarBucket::Newsletters);
    let nl_unsubbed = in_newsletters
        && mail
            .newsletters
            .is_unsubscribed(&crate::mail::newsletters::normalize_sender_key(t));
    let bits = [
        s.ai_row_actions,
        s.ai_row_summaries,
        mail.in_drafts(),
        mail.in_spam(&t.key),
        mail.in_trash(&t.key),
        mail.signin_of_row(&t.key).is_some(),
        is_fresh_ephemeral(t, mail.clock().now_ms),
        in_newsletters,
        nl_unsubbed,
    ];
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
    let mut r = row().key("row-actions").gap(PILL_GAP).center_y().transition(rune::Transition::none());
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

    fn default_look() -> RowLook {
        RowLook {
            layout: crate::layout::Layout::Column,
            density: inbox_core::Density::Default,
            template: inbox_core::RowTemplate::OneLine,
            marks: false,
            headings: true,
            narrow: false,
            split: false,
            avatars: true,
        }
    }

    fn split_look() -> RowLook {
        RowLook { split: true, ..default_look() }
    }

    fn mail_at(now_ms: i64) -> Mail {
        let mut settings = inbox_core::Settings::default();
        settings.ai_row_actions = true;
        settings.ai_row_summaries = true;
        Mail::new(settings, inbox_core::LocalClock::new(now_ms, 0), &std::collections::HashMap::new())
    }

    fn summary_with_actions(
        id: &str,
        subject: &str,
        preview: &str,
        date_ms: i64,
        actions: Vec<SuggestedAction>,
    ) -> Summary {
        Summary {
            key: Key::new("acct", id),
            facts: inbox_api::Card {
                account: "acct".into(),
                id: id.into(),
                subject: subject.into(),
                sender: "Sender".into(),
                sender_address: Some("sender@acme.example".into()),
                preview: preview.into(),
                date: date_ms,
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
            participants: "Sender".into(),
            people: vec![],
            lead: preview.into(),
            mailboxes: vec!["inbox".into()],
            fresh: false,
            impostor: None,
            warning: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: Some(inbox_api::ThreadTriageRow {
                state: TriageState::Ready,
                short_summary: Some("One-line AI summary".into()),
                row_actions: actions,
                triage_rev: 1,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn labels_are_cut_to_sixteen() {
        assert_eq!(clip("Pay $42.10"), "Pay $42.10");
        assert_eq!(clip("Review the signed agreement").chars().count(), LABEL_MAX);
        assert!(clip("Review the signed agreement").ends_with('…'));
    }

    #[test]
    fn a_row_never_has_more_than_two() {
        let plan = Plan {
            pills: vec![
                suggested_pill(&action("a", ActionKind::Snooze, ActionSlot::RowSecondary, "Later"), false, Visibility::HoverOrSelected),
                suggested_pill(&action("b", ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay $42.10"), true, Visibility::HoverOrSelected),
            ],
        };
        assert_eq!(plan.pills.len(), inbox_api::MAX_ROW_ACTIONS);
        // Primary last (rightmost); spoken from the Primary.
        assert!(plan.pills[1].primary && !plan.pills[0].primary);
        assert_eq!(plan.spoken(), ["Pay $42.10", "Later"]);
        assert_eq!(spoken_label("Ana, Invoice".to_owned(), &plan), "Ana, Invoice, actions: Pay $42.10, Later");
        assert_eq!(spoken_label("Ana".to_owned(), &Plan::default()), "Ana");
    }

    #[test]
    fn fit_drops_the_secondary_then_the_primary() {
        let look = default_look();
        let two = Plan {
            pills: vec![
                suggested_pill(&action("a", ActionKind::Snooze, ActionSlot::RowSecondary, "Later"), false, Visibility::HoverOrSelected),
                suggested_pill(&action("b", ActionKind::OpenLink, ActionSlot::RowPrimary, "Track"), true, Visibility::HoverOrSelected),
            ],
        };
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

    #[test]
    fn fresh_copy_code_and_magic_signin_links_stay_always_visible() {
        let now = 1_700_000_000_000_i64;
        let mail = mail_at(now);
        let look = default_look();

        // 1. Fresh 2FA CopyCode (4 minutes old, expires in 10 minutes) stays pinned at rest.
        let mut copy = action("otp", ActionKind::CopyCode, ActionSlot::RowPrimary, "Copy 705218");
        copy.code = Some("705218".into());
        let otp_row = summary_with_actions(
            "otp-1",
            "Your Kestrel Bank verification code",
            "Your code is 705218. It expires in 10 minutes.",
            now - 4 * 60_000,
            vec![copy],
        );
        let otp_plan = plan(&mail, &otp_row, look, false);
        assert_eq!(otp_plan.pills.len(), 1);
        assert_eq!(otp_plan.pills[0].visibility, Visibility::AlwaysVisible);
        assert_eq!(otp_plan.clone().for_state(RowState::Rest).pills.len(), 1);
        assert_eq!(otp_plan.clone().for_state(RowState::Focused).pills.len(), 1);
        assert_eq!(otp_plan.for_state(RowState::Selected).pills.len(), 1);

        // 2. Fresh magic sign-in / login / verify email links stay pinned at rest.
        for (id, label, url) in [
            ("magic-1", "Sign in", "https://harbor.example/auth/magic?token=abc123"),
            ("magic-2", "Log in", "https://acme.example/login/one-time"),
            ("magic-3", "Verify email", "https://acme.example/verify-email?token=xyz"),
            ("magic-4", "Continue", "https://harbor.example/auth/magic?token=hb_999"),
        ] {
            let mut open = action(id, ActionKind::OpenLink, ActionSlot::RowPrimary, label);
            open.url = Some(url.into());
            let row = summary_with_actions(
                id,
                "Sign in to Harbor",
                "Use the button below to sign in. This link expires in 15 minutes.",
                now - 2 * 60_000,
                vec![open],
            );
            let p = plan(&mail, &row, look, false);
            assert_eq!(p.pills.len(), 1, "{id} ({label}) should plan 1 pill");
            assert_eq!(p.pills[0].visibility, Visibility::AlwaysVisible, "{id} ({label}) should be AlwaysVisible");
            assert_eq!(p.for_state(RowState::Rest).pills.len(), 1, "{id} ({label}) must stay visible at Rest");
        }

        // 3. OpenLink backed by Summary.signin fact stays pinned at rest.
        let mut fact_open = action("fact-1", ActionKind::OpenLink, ActionSlot::RowPrimary, "Open link");
        fact_open.url = Some("https://harbor.example/s/xyz".into());
        let mut fact_row = summary_with_actions(
            "fact-1",
            "Sign in to Harbor",
            "Click below to continue.",
            now - 3 * 60_000,
            vec![fact_open],
        );
        fact_row.signin = Some(inbox_api::SignInFacts {
            link: Some("https://harbor.example/s/xyz".into()),
            expires: Some(now + 12 * 60_000),
        });
        let fact_plan = plan(&mail, &fact_row, look, false);
        assert_eq!(fact_plan.for_state(RowState::Rest).pills.len(), 1);
    }

    #[test]
    fn ordinary_suggested_pills_hide_at_rest_and_reveal_on_hover_or_selection() {
        let now = 1_700_000_000_000_i64;
        let mail = mail_at(now);

        let cases: Vec<(&str, Vec<SuggestedAction>)> = vec![
            ("quick-reply", vec![action("qr", ActionKind::QuickReply, ActionSlot::RowPrimary, "Quick Reply")]),
            ("pay", vec![action("pay", ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay $42.10")]),
            ("track", vec![action("trk", ActionKind::TrackPackage, ActionSlot::RowPrimary, "Track")]),
            ("follow-up", vec![action("fu", ActionKind::FollowUp, ActionSlot::RowPrimary, "Follow up")]),
            (
                "rsvp",
                vec![
                    action("dec", ActionKind::RsvpDecline, ActionSlot::RowSecondary, "Decline"),
                    action("acc", ActionKind::RsvpAccept, ActionSlot::RowPrimary, "Accept"),
                ],
            ),
            ("review", vec![action("rev", ActionKind::ReviewDoc, ActionSlot::RowPrimary, "Review PR")]),
            ("ordinary-link", vec![{
                let mut a = action("lnk", ActionKind::OpenLink, ActionSlot::RowPrimary, "View build");
                a.url = Some("https://ci.example/builds/42".into());
                a
            }]),
        ];

        for look in [default_look(), split_look()] {
            for (name, acts) in &cases {
                let row = summary_with_actions(
                    name,
                    "Project update",
                    "Let me know what you think.",
                    now - 2 * 60_000,
                    acts.clone(),
                );
                let full = plan(&mail, &row, look, false);
                assert!(!full.is_empty(), "{name} should have planned pills");
                assert!(
                    full.pills.iter().all(|p| p.visibility == Visibility::HoverOrSelected),
                    "{name} must be HoverOrSelected"
                );
                // Calm at rest: hidden and reserves 0 pt so AI summary gets full row width.
                let at_rest = full.clone().for_state(RowState::Rest);
                assert!(at_rest.is_empty(), "{name} must be hidden at RowState::Rest");
                assert_eq!(at_rest.reserve(look), 0.0, "{name} must reserve 0 pt at rest");
                // Revealed on hover / keyboard selection (`J`/`K`).
                let focused = full.clone().for_state(RowState::Focused);
                let selected = full.for_state(RowState::Selected);
                assert!(!focused.is_empty(), "{name} must reveal on RowState::Focused");
                assert!(!selected.is_empty(), "{name} must reveal on RowState::Selected");
            }
        }
    }

    #[test]
    fn expired_codes_and_magic_links_do_not_stay_pinned_always_visible() {
        let now = 1_700_000_000_000_i64;
        let mail = mail_at(now);
        let look = default_look();

        // 1. Expired via stated preview duration ("expires in 10 minutes", 12 min old).
        let mut code_act = action("otp-exp", ActionKind::CopyCode, ActionSlot::RowPrimary, "Copy 482913");
        code_act.code = Some("482913".into());
        let expired_stated = summary_with_actions(
            "otp-exp-1",
            "Your Lumen sign-in code",
            "Your sign-in code is 482913. It expires in 10 minutes.",
            now - 12 * 60_000,
            vec![code_act.clone()],
        );
        let p1 = plan(&mail, &expired_stated, look, false);
        assert_eq!(p1.pills[0].visibility, Visibility::HoverOrSelected);
        assert!(p1.clone().for_state(RowState::Rest).is_empty(), "expired stated-TTL code must not stay pinned at rest");
        assert_eq!(p1.for_state(RowState::Focused).pills.len(), 1);

        // 2. Expired via default 15-minute window (20 min old, no stated expiry).
        let expired_default = summary_with_actions(
            "otp-exp-2",
            "Your security code",
            "Your one-time code is 482913.",
            now - 20 * 60_000,
            vec![code_act.clone()],
        );
        let p2 = plan(&mail, &expired_default, look, false);
        assert!(p2.for_state(RowState::Rest).is_empty(), "expired default-TTL code must not stay pinned at rest");

        // 3. Expired via explicit Summary.signin.expires timestamp.
        let mut expired_fact = summary_with_actions(
            "otp-exp-3",
            "Your security code",
            "Your one-time code is 482913.",
            now - 6 * 60_000,
            vec![code_act.clone()],
        );
        expired_fact.signin = Some(inbox_api::SignInFacts {
            link: None,
            expires: Some(now - 60_000),
        });
        assert!(plan(&mail, &expired_fact, look, false).for_state(RowState::Rest).is_empty());

        // 4. Expired magic sign-in link (30 min old, stated 15 min expiry) must not stay pinned.
        let mut magic = action("magic-exp", ActionKind::OpenLink, ActionSlot::RowPrimary, "Sign in");
        magic.url = Some("https://harbor.example/auth/magic?token=old".into());
        let expired_magic = summary_with_actions(
            "magic-exp",
            "Sign in to Harbor",
            "This link expires in 15 minutes.",
            now - 30 * 60_000,
            vec![magic],
        );
        assert!(plan(&mail, &expired_magic, look, false).for_state(RowState::Rest).is_empty());

        // 5. Row cache gate() flips when clock crosses code expiry so memoized rows rebuild.
        let fresh_mail = mail_at(now - 5 * 60_000);
        let expired_mail = mail_at(now + 5 * 60_000);
        let row = summary_with_actions(
            "otp-tick",
            "Your Kestrel Bank verification code",
            "Code 705218 expires in 10 minutes.",
            now - 10 * 60_000,
            vec![code_act],
        );
        assert_ne!(
            gate(&fresh_mail, &row),
            gate(&expired_mail, &row),
            "gate() must change when ephemeral code expires so row cache invalidates"
        );
    }

    #[test]
    fn mixed_fresh_code_and_secondary_action_pins_only_code_at_rest() {
        let now = 1_700_000_000_000_i64;
        let mail = mail_at(now);
        let look = default_look();

        let mut copy = action("otp", ActionKind::CopyCode, ActionSlot::RowPrimary, "Copy 705218");
        copy.code = Some("705218".into());
        let snooze = action("snz", ActionKind::Snooze, ActionSlot::RowSecondary, "Later");
        let row = summary_with_actions(
            "mixed-1",
            "Your Kestrel Bank verification code",
            "Code 705218 expires in 10 minutes.",
            now - 3 * 60_000,
            vec![copy, snooze],
        );
        let full = plan(&mail, &row, look, false);
        // At rest: ONLY the fresh 2FA code stays pinned.
        let rest = full.clone().for_state(RowState::Rest);
        assert_eq!(rest.pills.len(), 1);
        assert_eq!(rest.pills[0].id, "otp");
        assert!(rest.pills[0].primary);
        // On hover/selection: reveals secondary pill too (subject to tier width).
        let focused = full.for_state(RowState::Focused);
        assert!(focused.pills.iter().any(|p| p.id == "otp"));
    }

    #[test]
    fn search_results_match_inbox_calm_by_default_pills() {
        let now = 1_700_000_000_000_i64;
        let mail = mail_at(now);
        let look = default_look();

        // Fresh 2FA code stays pinned at rest inside Search results (`searching = true`).
        let mut copy = action("otp", ActionKind::CopyCode, ActionSlot::RowPrimary, "Copy 705218");
        copy.code = Some("705218".into());
        let code_row = summary_with_actions(
            "search-otp",
            "Your Kestrel Bank verification code",
            "Code 705218 expires in 10 minutes.",
            now - 3 * 60_000,
            vec![copy],
        );
        let rest_code = plan(&mail, &code_row, look, true).for_state(RowState::Rest);
        assert_eq!(rest_code.pills.len(), 1);
        assert_eq!(rest_code.pills[0].id, "otp");

        // Regular suggested action stays calm at rest and reveals on hover/selection in Search results.
        let rsvp = action("rsvp", ActionKind::RsvpAccept, ActionSlot::RowPrimary, "Accept");
        let rsvp_row = summary_with_actions(
            "search-rsvp",
            "Design review",
            "Invite for Tuesday",
            now - 60_000,
            vec![rsvp],
        );
        let search_plan = plan(&mail, &rsvp_row, look, true);
        assert!(search_plan.clone().for_state(RowState::Rest).is_empty());
        assert_eq!(search_plan.for_state(RowState::Focused).pills.len(), 1);
    }

    #[test]
    fn newsletters_rows_reveal_unsubscribe_on_hover_and_hide_when_unsubscribed() {
        let now = 1_700_000_000_000_i64;
        let mut mail = mail_at(now);
        mail.step(
            Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::Newsletters)),
            0.0,
        );
        let look = default_look();

        let nl_row = summary_with_actions(
            "nl-1",
            "Issue #142: Quiet interfaces",
            "This week in software craft",
            now - 60_000,
            vec![],
        );

        let before_gate = gate(&mail, &nl_row);
        let full = plan(&mail, &nl_row, look, false);
        // Calm at rest: zero always-visible pills on newsletter rows.
        assert!(full.clone().for_state(RowState::Rest).is_empty());
        // On hover / keyboard selection: clean Unsubscribe action reveals.
        let focused = full.for_state(RowState::Focused);
        assert_eq!(focused.pills.len(), 1);
        assert_eq!(focused.pills[0].label, "Unsubscribe");

        // Once unsubscribed, row gate flips and Unsubscribe pill disappears.
        let sender_key = crate::mail::newsletters::normalize_sender_key(&nl_row);
        mail.newsletters.confirm_unsubscribe(&sender_key);
        assert_ne!(before_gate, gate(&mail, &nl_row));
        assert!(plan(&mail, &nl_row, look, false).for_state(RowState::Focused).is_empty());
    }
}
