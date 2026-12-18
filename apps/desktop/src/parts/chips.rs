//! Contextual bottom AI actions & reply chips mounted in the reader's unified bottom action row
//! (and exported via `line` for `parts/suggested_actions.rs`): renders `0..=4` deduplicated
//! `triage.reader_actions` followed by `1..=3` `triage.quick_replies` (falling back to
//! `mail.chips()` when no triage quick replies exist), routing all non-legacy AI actions through
//! `Event::RunAiAction` so URL verification, domain mismatch checks, and execution bookkeeping
//! stay unified.

use std::cell::RefCell;
use std::collections::HashSet;

use inbox_api::{
    ActionEmphasis, ActionKind, ConfirmationPolicy, HeroFact, Key, MAX_QUICK_REPLIES,
    MAX_READER_ACTIONS, SuggestedAction,
};
use rune::{El, Transition, Tx, icon, row, text};
use rune_kit::Kit;

use crate::host::Host;
use crate::icons;
use crate::mail::{Event, Mail, Reply, UnsubState, key_str};
use crate::parts::glance;
use crate::parts::{keycap, tooltip};
use crate::theme::{self, ty, weight};

/// The keys that pick the first three bottom suggestions, in order.
pub const KEYS: [&str; 3] = ["1", "2", "3"];

thread_local! {
    /// Action ids executed locally in this session, keyed by `(key_str, action_id)` so actions on
    /// different conversations never collide.
    static LOCAL_DONE: RefCell<HashSet<(String, String)>> = RefCell::new(HashSet::new());
    /// Conversations where an RSVP action was clicked locally, suppressing all sibling RSVP pills
    /// immediately until the engine updates `ReaderPage`.
    static LOCAL_RSVP_DONE: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Kept for compatibility with `app/triage_actions.rs` (all non-legacy actions now dispatch
    /// directly via `Event::RunAiAction`).
    static PENDING_TRIAGE_ACTIONS: RefCell<Vec<(Key, SuggestedAction, String)>> = const { RefCell::new(Vec::new()) };
}

/// Drains queued suggested actions that require Wave C engine commands.
pub fn take_pending_actions() -> Vec<(Key, SuggestedAction, String)> {
    PENDING_TRIAGE_ACTIONS.with_borrow_mut(std::mem::take)
}

fn mark_local_done(key: &Key, action_id: &str) {
    let ks = key_str(key);
    LOCAL_DONE.with_borrow_mut(|set| {
        if set.len() > 256 {
            set.clear();
        }
        set.insert((ks, action_id.to_owned()));
    });
}

fn is_local_done(key: &Key, action_id: &str) -> bool {
    let ks = key_str(key);
    LOCAL_DONE.with_borrow(|set| set.contains(&(ks, action_id.to_owned())))
}

fn mark_local_rsvp_done(key: &Key) {
    let ks = key_str(key);
    LOCAL_RSVP_DONE.with_borrow_mut(|set| {
        if set.len() > 128 {
            set.clear();
        }
        set.insert(ks);
    });
}

fn is_local_rsvp_done(key: &Key) -> bool {
    let ks = key_str(key);
    LOCAL_RSVP_DONE.with_borrow(|set| set.contains(&ks))
}

fn is_rsvp_kind(kind: ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::RsvpAccept | ActionKind::RsvpDecline | ActionKind::RsvpMaybe
    )
}

/// Whether clicking `a` should immediately hide it locally to guard against double-clicks before
/// `Notice::Triage` lands. Actions that open a confirmation popover (`PayInvoice` or
/// `ConfirmPopover`) or a dismissible UI sheet (`Snooze`, `ViewAttachment`) stay visible if
/// cancelled; their execution is marked once confirmed in `app/triage_actions.rs`.
fn should_mark_local_done(a: &SuggestedAction) -> bool {
    if a.confirm == ConfirmationPolicy::ConfirmPopover || a.kind == ActionKind::PayInvoice {
        return false;
    }
    matches!(
        a.kind,
        ActionKind::CopyCode
            | ActionKind::Unsubscribe
            | ActionKind::Archive
            | ActionKind::RsvpAccept
            | ActionKind::RsvpDecline
            | ActionKind::RsvpMaybe
            | ActionKind::AllowSender
            | ActionKind::BlockSender
            | ActionKind::MoveBucket
            | ActionKind::OpenLink
            | ActionKind::TrackPackage
            | ActionKind::ReviewDoc
            | ActionKind::AddToCalendar
    )
}

/// One item in the contextual thread-bottom rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailItem {
    pub action: SuggestedAction,
    /// When `Some(idx)`, this item mirrors `mail.chips()[idx]` and dispatches `Event::Chip(idx)`.
    pub legacy_chip_idx: Option<usize>,
}

/// Validates that `url` is a safe `https://` web target (no credentials, no IP literal, no
/// localhost/local suffix, valid PSL registrable domain).
pub fn is_safe_https_url(url: &str) -> bool {
    let s = url.trim();
    let Ok(u) = url::Url::parse(s) else {
        return false;
    };
    if u.scheme() != "https"
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some_and(|p| p != 443)
    {
        return false;
    }
    inbox_html::check_link("", s).is_some_and(|c| !c.credentials && !c.ip_host && c.port.is_none())
        && inbox_html::fetch_allowed(s)
}

/// Extracts a clean registrable domain label for confirmation popovers.
pub fn display_domain_of(url: &str) -> Option<String> {
    inbox_html::check_link("", url.trim())
        .map(|c| c.domain)
        .filter(|d| !d.is_empty())
}

/// Extracts `(codes, links)` whose buttons are actively rendered by `hero` inside `summary_card`,
/// so the bottom rail suppresses exact duplicate `CopyCode` / `TrackPackage` pills without
/// hiding distinct primary actions like `PayInvoice`.
pub fn hero_dedupe_targets(hero: &HeroFact, code_fresh: bool) -> (Vec<String>, Vec<String>) {
    let mut codes = Vec::new();
    let mut links = Vec::new();
    match hero {
        HeroFact::Code { code, .. } => {
            if code_fresh && !code.trim().is_empty() {
                codes.push(code.trim().to_owned());
            }
        }
        HeroFact::Package { number, link, .. } => {
            if let Some(u) = link.as_deref().map(str::trim).filter(|u| is_safe_https_url(u)) {
                links.push(u.to_owned());
            }
            if let Some(n) = number.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                codes.push(n.to_owned());
            }
        }
        HeroFact::Total { reference, .. } => {
            // `HeroFact::Total` intentionally never renders a Pay button — the bottom rail owns
            // `PayInvoice` (with confirmation popover). Only dedupe a matching reference copy.
            if let Some(r) = reference.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
                codes.push(r.to_owned());
            }
        }
        HeroFact::Flight { confirmation, .. } | HeroFact::Booking { confirmation, .. } => {
            if let Some(c) = confirmation.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                codes.push(c.to_owned());
            }
        }
    }
    (codes, links)
}

fn same_code_token(a: &str, b: &str) -> bool {
    a.trim().trim_start_matches('#').eq_ignore_ascii_case(b.trim().trim_start_matches('#'))
}

/// Collects deduplicated bottom rail items (`0..=4` reader actions + `1..=3` quick replies).
///
/// Deduplication & safety rules:
/// - Suppresses all AI actions when `prompt_injection_suspected` or any message has `impostor`.
/// - Deduplicates against permanent bottom bar controls (`Archive`, `ReplyAll`, plain `Snooze`).
/// - In Summary mode with an eligible Aplos `HeroFact`, deduplicates `CopyCode` and `TrackPackage`
///   against the live hero buttons while preserving distinct primary actions (e.g. `PayInvoice`).
/// - When no eligible Aplos summary exists, deduplicates against the fallback inline `glance::card`
///   rendered on open messages in Full mode.
/// - Suppresses ALL sibling RSVP pills once an RSVP is answered, in-flight (`invite_pending`),
///   or clicked locally.
/// - Suppresses `Unsubscribe` when any message's `unsub_state` is `Sending | Mailing(_) | Done`.
/// - Filters actions already executed locally `(key_str, action_id)` or in `mail.ai.in_flight_ai_actions`.
pub fn collect_rail_items(mail: &Mail, key: &Key, in_summary: bool, can_reply: bool) -> Vec<RailItem> {
    let page = mail.reader().page.as_ref().filter(|p| p.key == *key);
    let has_impostor = page.is_some_and(|p| p.messages.iter().any(|m| m.impostor.is_some()));

    let mut out = Vec::new();
    let eligible = crate::parts::thread::summary::eligible_triage(mail, key);
    let mut glance_codes: Vec<String> = Vec::new();
    let mut glance_links: Vec<String> = Vec::new();
    let mut hero_codes: Vec<String> = Vec::new();
    let mut hero_links: Vec<String> = Vec::new();

    if let (Some(p), Some(triage)) = (page, eligible) {
        if in_summary
            && let Some(hero) = triage.summary.as_ref().and_then(|s| s.hero.as_ref())
        {
            let code_fresh = !matches!(hero, HeroFact::Code { .. })
                || crate::parts::thread::summary::code_status_for_page(mail, key, p, triage).fresh;
            let (hc, hl) = hero_dedupe_targets(hero, code_fresh);
            hero_codes = hc;
            hero_links = hl;
        }
    } else if !in_summary && let Some(p) = page {
        // No eligible Aplos summary: inline `glance::card` renders as fallback on full messages,
        // so dedupe matching rail CopyCode / TrackPackage pills against those visible cards.
        for (idx, m) in p.messages.iter().enumerate() {
            if mail.shows_in_full(p, idx)
                && mail.invitation(m).is_none()
                && m.impostor.is_none()
                && let Some(g) = crate::mail::smart::of_message(mail, m)
            {
                match g {
                    crate::mail::glance::Glance::Code(c) => glance_codes.push(c.code),
                    crate::mail::glance::Glance::Package(pkg) => {
                        if let Some(link) = pkg.link {
                            glance_links.push(link);
                        }
                        if let Some(num) = pkg.number {
                            glance_codes.push(num);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let mine = |addr: &str| mail.is_mine(addr) || mail.own_account(addr).is_some();
    let invite_answered_or_pending = page.is_some_and(|p| {
        p.messages.iter().any(|m| {
            mail.invitation_held(&m.header.id)
                || mail.invitation_answer(&m.header.id).is_some()
                || mail
                    .invitation(m)
                    .is_some_and(|f| mail.my_invitation_answer(m, &f, &mine).is_some())
        })
    });
    let unsub_suppressed = page.is_some_and(|p| {
        p.messages.iter().any(|m| {
            matches!(
                mail.unsub_state(&m.header.id),
                Some(UnsubState::Sending | UnsubState::Mailing(_) | UnsubState::Done)
            )
        })
    });

    if !has_impostor
        && let Some(triage) = page.and_then(|p| p.triage.as_ref())
        && !triage.prompt_injection_suspected
    {
        let rsvp_suppressed = is_local_rsvp_done(key)
            || invite_answered_or_pending
            || triage.reader_actions.iter().any(|a| {
                is_rsvp_kind(a.kind)
                    && (a.executed
                        || is_local_done(key, &a.id)
                        || mail.ai.in_flight_ai_actions.contains(&(key.clone(), a.id.clone())))
            });
        let reader_actions = filter_reader_actions_with_hero(
            &triage.reader_actions,
            in_summary,
            &glance_codes,
            &glance_links,
            &hero_codes,
            &hero_links,
            rsvp_suppressed,
            unsub_suppressed,
        );
        for a in reader_actions {
            if !is_local_done(key, &a.id)
                && !mail.ai.in_flight_ai_actions.contains(&(key.clone(), a.id.clone()))
            {
                out.push(RailItem {
                    action: a,
                    legacy_chip_idx: None,
                });
            }
        }

        if can_reply {
            let mut q_count = 0usize;
            for a in triage.quick_replies.iter().filter(|a| a.live()) {
                if q_count >= MAX_QUICK_REPLIES {
                    break;
                }
                if is_local_done(key, &a.id)
                    || mail.ai.in_flight_ai_actions.contains(&(key.clone(), a.id.clone()))
                {
                    continue;
                }
                out.push(RailItem {
                    action: a.clone(),
                    legacy_chip_idx: None,
                });
                q_count += 1;
            }
        }
    }

    // Fallback to OpenCode `mail.chips()` when triage did not supply quick replies.
    let has_triage_replies = out
        .iter()
        .any(|item| item.action.kind == ActionKind::QuickReply);
    if can_reply && !has_triage_replies {
        for (n, reply) in mail.chips().iter().enumerate().take(MAX_QUICK_REPLIES) {
            let mut action = SuggestedAction::new(
                format!("chip-{n}"),
                ActionKind::QuickReply,
                inbox_api::ActionSlot::QuickReply,
                reply.clone(),
            );
            action.draft_body = Some(reply.clone());
            out.push(RailItem {
                action,
                legacy_chip_idx: Some(n),
            });
        }
    }

    out
}

/// Pure filter/deduplication helper for `reader_actions` (`<= 4`).
pub fn filter_reader_actions(
    actions: &[SuggestedAction],
    in_summary: bool,
    glance_codes: &[String],
    glance_links: &[String],
) -> Vec<SuggestedAction> {
    filter_reader_actions_with_flags(actions, in_summary, glance_codes, glance_links, false, false)
}

/// Pure filter/deduplication helper with explicit RSVP and Unsubscribe suppression flags.
pub fn filter_reader_actions_with_flags(
    actions: &[SuggestedAction],
    in_summary: bool,
    glance_codes: &[String],
    glance_links: &[String],
    rsvp_suppressed: bool,
    unsub_suppressed: bool,
) -> Vec<SuggestedAction> {
    filter_reader_actions_with_hero(
        actions,
        in_summary,
        glance_codes,
        glance_links,
        &[],
        &[],
        rsvp_suppressed,
        unsub_suppressed,
    )
}

/// Pure filter/deduplication helper supporting both fallback inline `glance::card` dedupe (when
/// `!in_summary`) and Summary-card `HeroFact` button dedupe (when `in_summary`).
#[allow(clippy::too_many_arguments)]
pub fn filter_reader_actions_with_hero(
    actions: &[SuggestedAction],
    in_summary: bool,
    glance_codes: &[String],
    glance_links: &[String],
    hero_codes: &[String],
    hero_links: &[String],
    rsvp_suppressed: bool,
    unsub_suppressed: bool,
) -> Vec<SuggestedAction> {
    let suppress_rsvp =
        rsvp_suppressed || actions.iter().any(|a| is_rsvp_kind(a.kind) && a.executed);
    let mut out = Vec::new();
    for a in actions {
        if out.len() >= MAX_READER_ACTIONS {
            break;
        }
        if !a.live() || a.confirm == ConfirmationPolicy::Blocked {
            continue;
        }
        if suppress_rsvp && is_rsvp_kind(a.kind) {
            continue;
        }
        if unsub_suppressed && a.kind == ActionKind::Unsubscribe {
            continue;
        }
        // Deduplicate against permanent bottom bar controls (`Done` and `•••` menu).
        match a.kind {
            ActionKind::Archive | ActionKind::ReplyAll => continue,
            ActionKind::Snooze if a.detail.is_none() => continue,
            ActionKind::QuickReply => continue,
            ActionKind::OpenLink | ActionKind::PayInvoice | ActionKind::ReviewDoc => {
                if a.url.as_deref().is_none_or(|u| !is_safe_https_url(u)) {
                    continue;
                }
            }
            ActionKind::TrackPackage => {
                let has_safe_url = a.url.as_deref().is_some_and(is_safe_https_url);
                let has_code = a.code.as_deref().is_some_and(|c| !c.trim().is_empty());
                if !has_safe_url && !has_code {
                    continue;
                }
                let active_links = if in_summary { hero_links } else { glance_links };
                if a.url
                    .as_deref()
                    .is_some_and(|u| active_links.iter().any(|g| g == u))
                {
                    continue;
                }
            }
            ActionKind::CopyCode => {
                let Some(code) = a.code.as_deref().map(str::trim).filter(|c| !c.is_empty()) else {
                    continue;
                };
                let active_codes = if in_summary { hero_codes } else { glance_codes };
                if active_codes.iter().any(|g| same_code_token(g, code)) {
                    continue;
                }
            }
            _ => {}
        }
        out.push(a.clone());
    }
    out
}

fn action_icon(kind: ActionKind) -> Option<&'static rune::Icon> {
    Some(match kind {
        ActionKind::TrackPackage => &glance::PACKAGE,
        ActionKind::PayInvoice => &glance::RECEIPT,
        ActionKind::CopyCode => &glance::COPY,
        ActionKind::AddToCalendar
        | ActionKind::RsvpAccept
        | ActionKind::RsvpDecline
        | ActionKind::RsvpMaybe => &icons::CALENDAR,
        ActionKind::Snooze | ActionKind::FollowUp => &icons::CLOCK,
        ActionKind::ViewAttachment => &icons::PAPERCLIP,
        ActionKind::AiDraftReply => &icons::COMPOSE,
        ActionKind::ReplyAll => &icons::REPLY,
        _ => return None,
    })
}

fn dispatch_rail_item<S: Host>(s: &mut S, key: &Key, item: &RailItem, tx: &mut Tx) {
    if let Some(idx) = item.legacy_chip_idx {
        s.send(Event::Chip(idx), tx);
        return;
    }
    let a = &item.action;
    // Optimistic double-click guard keyed by `(key_str, action_id)` + engine in-flight set.
    if is_local_done(key, &a.id)
        || s.mail().ai.in_flight_ai_actions.contains(&(key.clone(), a.id.clone()))
    {
        return;
    }
    if is_rsvp_kind(a.kind) {
        if is_local_rsvp_done(key) {
            return;
        }
        mark_local_rsvp_done(key);
        mark_local_done(key, &a.id);
    } else if should_mark_local_done(a) {
        mark_local_done(key, &a.id);
    }
    // Route ALL non-legacy AI actions through `Event::RunAiAction` for unified `verify_action_url`
    // safety checks (shortener blocking on `PayInvoice`, tracker unwrapping, sender-domain
    // mismatch warnings, punycode guards) and `TriageMarkActionExecuted` persistence.
    s.send(
        Event::RunAiAction {
            key: key.clone(),
            action: a.clone(),
        },
        tx,
    );
}

/// Whether plain `1`/`2`/`3` keyboard shortcuts currently belong to the reader's bottom
/// suggestion rail: Zen mode with an open thread (`!split_on()`), or Split view when the reader
/// pane holds focus (`Focus::Reader`).
pub fn reader_shortcuts_active(mail: &Mail) -> bool {
    match mail.selection() {
        crate::mail::Selection::Reading { focus, .. } => {
            !mail.split_on() || *focus == crate::mail::Focus::Reader
        }
        _ => false,
    }
}

/// Resolves the open thread key and currently visible bottom rail items using the exact same
/// `Reply::Closed`, `open_key`, `in_summary`, and `can_reply` rules as `buttons()`.
pub fn visible_items(mail: &Mail) -> Option<(Key, Vec<RailItem>)> {
    if *mail.reply() != Reply::Closed {
        return None;
    }
    let key = mail.open_key()?.clone();
    let in_summary = crate::parts::thread::summary::is_summary(mail, &key, false);
    let can_reply = mail.directory().rights(&key.account).reply;
    let items = collect_rail_items(mail, &key, in_summary, can_reply);
    if items.is_empty() {
        return None;
    }
    Some((key, items))
}

/// Triggers the `idx`-th (`0..KEYS.len()`) visible bottom AI suggestion or quick-reply pill using
/// the exact same `visible_items` order and `dispatch_rail_item` path (optimistic `LOCAL_DONE` /
/// RSVP double-click guards, `Event::Chip` vs `Event::RunAiAction`) as clicking the pill.
/// Returns `true` if a pill existed at `idx`.
pub fn trigger_shortcut<S: Host>(s: &mut S, idx: usize, tx: &mut Tx) -> bool {
    if idx >= KEYS.len() {
        return false;
    }
    let Some((key, items)) = visible_items(s.mail()) else {
        return false;
    };
    let Some(item) = items.get(idx).cloned() else {
        return false;
    };
    dispatch_rail_item(s, &key, &item, tx);
    true
}

/// Builds the contextual AI action & quick-reply pill buttons for the unified bottom action bar.
/// Returns an empty `Vec` when nothing is offered or the inline composer is open.
pub fn buttons<S: Host>(k: &Kit, mail: &Mail) -> Vec<El> {
    let Some((key, items)) = visible_items(mail) else {
        return Vec::new();
    };
    let show_hints = reader_shortcuts_active(mail);
    let i = theme::ink(k.dark);
    let chip_max_w = (crate::parts::thread::pane() - 180.0).clamp(160.0, 260.0);
    let mut out = Vec::with_capacity(items.len());

    for (n, item) in items.into_iter().enumerate() {
        let a = &item.action;
        let btn_key = format!("reply-chip-{n}");
        let tip_text = a.detail.as_deref().unwrap_or(&a.label);
        let hint = show_hints.then(|| KEYS.get(n).copied()).flatten();
        let spoken = if item.legacy_chip_idx.is_some() {
            crate::words::chip_label(&a.label)
        } else {
            a.label.clone()
        };

        let (fill, border, fg) = match a.emphasis {
            ActionEmphasis::Primary => (i.chosen, i.chosen_edge, i.text),
            ActionEmphasis::Danger => (i.well, k.c.danger.fg.alpha(0.35), k.c.danger.fg),
            ActionEmphasis::Quiet => (i.well, i.rule, i.muted),
            ActionEmphasis::Secondary => (rune::Color::TRANSPARENT, i.rule, i.text),
        };

        let mut b = row()
            .key(btn_key)
            .role("button")
            .label(spoken)
            .h(30.0)
            .pl(11.0)
            .pr(if hint.is_some() { 8.0 } else { 11.0 })
            .gap(7.0)
            .center_y()
            .radius(theme::craft::KEY)
            .fill(fill)
            .border(1.0, border)
            .hover(i.hover)
            .press(i.pressed)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .min_w(0.0)
            .shrink()
            .max_w(chip_max_w);

        if let Some(h) = hint {
            b = b
                .shortcut_hint(h)
                .help(tooltip::unless_touch(tooltip::with_keys(tip_text, [h])))
                .help_above();
        } else if tip_text != a.label {
            b = b.help(tooltip::unless_touch(tip_text.to_owned())).help_above();
        }

        if let Some(glyph) = action_icon(a.kind) {
            let icon_color = if a.emphasis == ActionEmphasis::Danger { k.c.danger.fg } else { i.muted };
            b = b.child(icon(glyph, 13.5).color(icon_color).a11y_hidden());
        }

        let font = if a.emphasis == ActionEmphasis::Primary {
            weight(ty::UI, 560.0)
        } else {
            ty::UI_MEDIUM
        };
        b = b.child(
            text(a.label.clone())
                .font(font)
                .color(fg)
                .truncate()
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        );
        if let Some(h) = hint {
            b = b.child(keycap::words(k, h));
        }

        let key_c = key.clone();
        let item_c = item.clone();
        b = b.on_press_tx(move |s: &mut S, tx: &mut Tx| {
            dispatch_rail_item(s, &key_c, &item_c, tx);
        });
        out.push(k.interactive(theme::craft::press(b)));
    }
    out
}

/// Standalone contextual AI actions + reply chips row (re-exported by `parts/suggested_actions.rs`).
pub fn line<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
    let btns = buttons::<S>(k, mail);
    if btns.is_empty() {
        return None;
    }
    Some(
        row()
            .key("reply-chips")
            .role("group")
            .label(crate::words::CHIPS)
            .w_full()
            .pt(8.0)
            .gap(6.0)
            .flex_wrap()
            .transition(Transition::none())
            .children(btns),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::ActionSlot;

    #[test]
    fn safe_https_url_blocks_http_javascript_credentials_and_ips() {
        assert!(is_safe_https_url("https://www.ups.com/track?num=1Z999"));
        assert!(is_safe_https_url("https://pay.stripe.com/invoice/abc"));
        assert!(!is_safe_https_url("http://ups.com/track"));
        assert!(!is_safe_https_url("javascript:alert(1)"));
        assert!(!is_safe_https_url("https://user@stripe.com/pay"));
        assert!(!is_safe_https_url("https://127.0.0.1/pay"));
        assert!(!is_safe_https_url("https://localhost/pay"));
        assert!(!is_safe_https_url("https://evil.com:8443/pay"));
    }

    #[test]
    fn filter_reader_actions_dedups_dock_and_glance_in_full_mode() {
        let mut archive = SuggestedAction::new("a1", ActionKind::Archive, ActionSlot::ReaderAction, "Done");
        archive.emphasis = ActionEmphasis::Secondary;
        let reply_all = SuggestedAction::new("a2", ActionKind::ReplyAll, ActionSlot::ReaderAction, "Reply all");
        let snooze_plain = SuggestedAction::new("a3", ActionKind::Snooze, ActionSlot::ReaderAction, "Later");
        let mut copy_code = SuggestedAction::new("a4", ActionKind::CopyCode, ActionSlot::ReaderAction, "Copy 482910");
        copy_code.code = Some("482910".into());
        let mut track = SuggestedAction::new("a5", ActionKind::TrackPackage, ActionSlot::ReaderAction, "Track UPS");
        track.url = Some("https://www.ups.com/track?loc=en_US".into());
        let mut pay = SuggestedAction::new("a6", ActionKind::PayInvoice, ActionSlot::ReaderAction, "Pay $42.10");
        pay.url = Some("https://checkout.stripe.com/c/pay/cs_123".into());
        let mut blocked = SuggestedAction::new("a7", ActionKind::OpenLink, ActionSlot::ReaderAction, "Blocked");
        blocked.url = Some("https://example.com".into());
        blocked.confirm = ConfirmationPolicy::Blocked;

        let all = vec![archive, reply_all, snooze_plain, copy_code, track, pay, blocked];

        // In Full mode with Glance code + Glance package link: both are deduplicated, leaving only Pay.
        let full = filter_reader_actions(
            &all,
            false,
            &["482910".into()],
            &["https://www.ups.com/track?loc=en_US".into()],
        );
        assert_eq!(full.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["a6"]);

        // In Summary mode (no Glance cards rendered): CopyCode, TrackPackage, and PayInvoice all stay.
        let summ = filter_reader_actions(
            &all,
            true,
            &["482910".into()],
            &["https://www.ups.com/track?loc=en_US".into()],
        );
        assert_eq!(
            summ.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["a4", "a5", "a6"]
        );
    }

    #[test]
    fn filter_reader_actions_caps_at_max_reader_actions() {
        let mut items = Vec::new();
        for idx in 0..6 {
            let mut a = SuggestedAction::new(
                format!("act-{idx}"),
                ActionKind::OpenLink,
                ActionSlot::ReaderAction,
                format!("Open {idx}"),
            );
            a.url = Some(format!("https://example.com/item/{idx}"));
            items.push(a);
        }
        let filtered = filter_reader_actions(&items, true, &[], &[]);
        assert_eq!(filtered.len(), MAX_READER_ACTIONS);
    }

    #[test]
    fn sibling_rsvp_pills_suppressed_when_answered_or_flagged() {
        let mut accept = SuggestedAction::new("r1", ActionKind::RsvpAccept, ActionSlot::ReaderAction, "Accept");
        let decline = SuggestedAction::new("r2", ActionKind::RsvpDecline, ActionSlot::ReaderAction, "Decline");
        let maybe = SuggestedAction::new("r3", ActionKind::RsvpMaybe, ActionSlot::ReaderAction, "Maybe");
        let mut open = SuggestedAction::new("o1", ActionKind::OpenLink, ActionSlot::ReaderAction, "Join link");
        open.url = Some("https://meet.example.com/room".into());

        // When none answered and flag is false, all RSVP pills stay.
        let active = filter_reader_actions_with_flags(
            &[accept.clone(), decline.clone(), maybe.clone(), open.clone()],
            true,
            &[],
            &[],
            false,
            false,
        );
        assert_eq!(active.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["r1", "r2", "r3", "o1"]);

        // Flagged (e.g. invite_pending or local RSVP click) suppresses ALL sibling RSVP pills.
        let flagged = filter_reader_actions_with_flags(
            &[accept.clone(), decline.clone(), maybe.clone(), open.clone()],
            true,
            &[],
            &[],
            true,
            false,
        );
        assert_eq!(flagged.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["o1"]);

        // Once one RSVP is marked executed, all sibling RSVP pills are suppressed too.
        accept.executed = true;
        let answered = filter_reader_actions(
            &[accept, decline, maybe, open],
            true,
            &[],
            &[],
        );
        assert_eq!(answered.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["o1"]);
    }

    #[test]
    fn unsubscribe_suppressed_when_in_flight_or_done() {
        let unsub = SuggestedAction::new("u1", ActionKind::Unsubscribe, ActionSlot::ReaderAction, "Unsubscribe");
        let mut code = SuggestedAction::new("c1", ActionKind::CopyCode, ActionSlot::ReaderAction, "Copy 123456");
        code.code = Some("123456".into());

        let shown = filter_reader_actions_with_flags(&[unsub.clone(), code.clone()], true, &[], &[], false, false);
        assert_eq!(shown.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["u1", "c1"]);

        let hidden = filter_reader_actions_with_flags(&[unsub, code], true, &[], &[], false, true);
        assert_eq!(hidden.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["c1"]);
    }

    #[test]
    fn local_done_is_scoped_per_thread_key() {
        let k1 = Key::new("acct-1", "thread-a");
        let k2 = Key::new("acct-1", "thread-b");
        mark_local_done(&k1, "act-shared-id");
        assert!(is_local_done(&k1, "act-shared-id"));
        assert!(!is_local_done(&k2, "act-shared-id"));

        mark_local_rsvp_done(&k1);
        assert!(is_local_rsvp_done(&k1));
        assert!(!is_local_rsvp_done(&k2));
    }

    #[test]
    fn rail_dedupes_against_hero_fact_in_summary_and_fallback_glance_in_full() {
        let mut copy_code = SuggestedAction::new("c1", ActionKind::CopyCode, ActionSlot::ReaderAction, "Copy 482913");
        copy_code.code = Some("482913".into());
        let mut track = SuggestedAction::new("t1", ActionKind::TrackPackage, ActionSlot::ReaderAction, "Track UPS");
        track.url = Some("https://www.ups.com/track?num=1Z999".into());
        let mut copy_trk = SuggestedAction::new("c2", ActionKind::CopyCode, ActionSlot::ReaderAction, "Copy 1Z999");
        copy_trk.code = Some("1Z999".into());
        let mut pay = SuggestedAction::new("p1", ActionKind::PayInvoice, ActionSlot::ReaderAction, "Pay $3,420");
        pay.url = Some("https://pay.stratuscloud.example/inv/2026-0941".into());
        let mut copy_ref = SuggestedAction::new("c3", ActionKind::CopyCode, ActionSlot::ReaderAction, "Copy #INV-2026-0941");
        copy_ref.code = Some("#INV-2026-0941".into());

        // 1. Live HeroFact::Code in Summary mode suppresses duplicate CopyCode in rail.
        let code_hero = HeroFact::Code { code: "482913".into(), for_what: None, link: None };
        let (hc, hl) = hero_dedupe_targets(&code_hero, true);
        let kept = filter_reader_actions_with_hero(
            &[copy_code.clone(), pay.clone()],
            true,
            &[],
            &[],
            &hc,
            &hl,
            false,
            false,
        );
        assert_eq!(kept.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["p1"]);

        // Expired HeroFact::Code has no live hero button, so hero_dedupe_targets returns empty.
        let (hc_exp, hl_exp) = hero_dedupe_targets(&code_hero, false);
        assert!(hc_exp.is_empty() && hl_exp.is_empty());

        // 2. HeroFact::Package in Summary mode suppresses exact-URL TrackPackage + matching tracking CopyCode.
        let pkg_hero = HeroFact::Package {
            stage: inbox_api::HeroPackageStage::OutForDelivery,
            carrier: Some("UPS".into()),
            item: None,
            number: Some("1Z999".into()),
            arrives: None,
            link: Some("https://www.ups.com/track?num=1Z999".into()),
        };
        let (phc, phl) = hero_dedupe_targets(&pkg_hero, true);
        let kept_pkg = filter_reader_actions_with_hero(
            &[track.clone(), copy_trk.clone(), pay.clone()],
            true,
            &[],
            &[],
            &phc,
            &phl,
            false,
            false,
        );
        assert_eq!(kept_pkg.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["p1"]);

        // 3. HeroFact::Total keeps PayInvoice visible while suppressing duplicate reference CopyCode.
        let inv_hero = HeroFact::Total {
            kind: inbox_api::HeroTotalKind::Invoice,
            amount: "$3,420.00".into(),
            due: None,
            reference: Some("INV-2026-0941".into()),
            link: Some("https://pay.stratuscloud.example/inv/2026-0941".into()),
        };
        let (ihc, ihl) = hero_dedupe_targets(&inv_hero, true);
        assert!(ihl.is_empty(), "Total hero never suppresses PayInvoice URL");
        let kept_inv = filter_reader_actions_with_hero(
            &[pay.clone(), copy_ref],
            true,
            &[],
            &[],
            &ihc,
            &ihl,
            false,
            false,
        );
        assert_eq!(kept_inv.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["p1"]);

        // 4. Fallback inline glance::card in Full mode (when no eligible summary exists) dedupes
        // against glance_codes / glance_links, while keeping PayInvoice visible.
        let fallback_full = filter_reader_actions_with_hero(
            &[copy_code, track, pay],
            false,
            &["482913".into()],
            &["https://www.ups.com/track?num=1Z999".into()],
            &[],
            &[],
            false,
            false,
        );
        assert_eq!(fallback_full.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["p1"]);
    }

    struct ChipTestHost {
        mail: Mail,
        sent: Vec<Event>,
    }

    impl Host for ChipTestHost {
        fn mail(&self) -> &Mail { &self.mail }
        fn send(&mut self, event: Event, _tx: &mut Tx) { self.sent.push(event); }
        fn send_quiet(&mut self, event: Event) { self.sent.push(event); }
        fn reply_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn thread_find(&self) -> &rune::TextEdit { unreachable!() }
        fn thread_find_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn query_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn visible_rows(&mut self, _: std::ops::Range<usize>) {}
        fn accounts(&self) -> &crate::accounts::Accounts { unreachable!() }
        fn mac(&self) -> crate::native::MacState { unreachable!() }
        fn send_when_read(&mut self, _: inbox_api::Key, _: Event, _: &mut Tx) {}
        fn set_mac(&mut self, _: crate::native::MacChange, _: &mut Tx) {}
        fn remote_act(&mut self, _: crate::remote::Act, _: &mut Tx) {}
        fn remote_back(&mut self) -> bool { false }
        fn servers_act(&mut self, _: crate::servers::Act, _: &mut Tx) {}
        fn invite_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn mac_name_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn form_edit(&mut self, _: crate::accounts::Field) -> &mut rune::TextEdit { unreachable!() }
        fn rename_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn client_rename_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn account(&mut self, _: crate::accounts::Action, _: &mut Tx) {}
        fn html(&self) -> &crate::html::Html { unreachable!() }
        fn html_mut(&mut self) -> &mut crate::html::Html { unreachable!() }
        fn html_event(&mut self, _: inbox_html_rune::HtmlViewEvent, _: &mut Tx) {}
        fn composer(&self) -> &crate::compose::Composer { unreachable!() }
        fn compose_mut(&mut self) -> &mut crate::compose::Composer { unreachable!() }
        fn compose_edit(&mut self, _: crate::compose::Field) -> &mut rune::TextEdit { unreachable!() }
        fn compose_edited(&mut self, _: crate::compose::Field, _: &mut Tx) {}
        fn compose_enter(&mut self, _: crate::compose::Field) {}
        fn compose_suggest(&mut self, _: crate::compose::Field, _: i32) -> bool { false }
        fn compose_accept(&mut self, _: crate::compose::Field) -> bool { false }
        fn compose_hide_people(&mut self) {}
        fn compose_pick(&mut self, _: crate::compose::Field, _: String) {}
        fn compose_remove(&mut self, _: crate::compose::Field, _: usize) {}
        fn compose_toggle(&mut self, _: bool) {}
        fn compose_show_bcc(&mut self) {}
        fn compose_keep_this(&mut self) {}
        fn compose_open_other(&mut self, _: &mut Tx) {}
        fn compose_paste(&mut self, _: crate::compose::Field, _: &str) {}
        fn compose_line(&mut self, _: &str) {}
        fn compose_attach(&mut self, _: &[std::path::PathBuf], _: &mut Tx) {}
        fn compose_attach_picture(&mut self, _: &[u8], _: &mut Tx) {}
        fn compose_unattach(&mut self, _: usize, _: &mut Tx) {}
        fn compose_all_files(&mut self) {}
        fn opener_blocks(&mut self, _: &rune::KeyEvent, _: &Tx) -> bool { false }
        fn cancel_remove(&mut self) -> bool { false }
        fn signature_edit(&mut self, _: &str) -> &mut rune::TextEdit { unreachable!() }
        fn signature_changed(&mut self, _: &str, _: &mut Tx) {}
        fn signature_open(&mut self, _: Option<String>, _: &mut Tx) {}
        fn set_default_from(&mut self, _: &str, _: &str, _: &mut Tx) {}
        fn opencode_edit(&mut self) -> &mut crate::mail::OpenCodeState { unreachable!() }
        fn compose_moving(&mut self, _: f64) {}
        fn compose_from_open(&mut self) {}
        fn compose_from_typed(&mut self, _: &str) -> String { String::new() }
        fn compose_later_open(&mut self, _: bool) {}
        fn compose_later(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn compose_later_unread(&mut self) {}
        fn compose_from(&mut self, _: String, _: String) {}
        fn writer_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn snippet_edit(&mut self, _: bool) -> &mut rune::TextEdit { unreachable!() }
        fn rule_edit(&mut self, _: crate::mail::rules::Field) -> &mut rune::TextEdit { unreachable!() }
        fn agents_act(&mut self, _: crate::agents::Act, _: &mut Tx) {}
        fn settings_section(&self) -> crate::parts::settings::Section { unreachable!() }
        fn set_settings_section(&mut self, _: crate::parts::settings::Section) {}
        fn settings_search(&self) -> &rune::TextEdit { unreachable!() }
        fn settings_search_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
    }

    fn make_test_mail(key: &Key, triage: inbox_api::ThreadTriage) -> Mail {
        const NOW_MS: i64 = 1_700_000_000_000;
        let clock = inbox_core::LocalClock::new(NOW_MS, 0);
        let mut mail = Mail::new(
            inbox_core::Settings::default(),
            clock,
            &std::collections::HashMap::new(),
        );
        let dir = inbox_api::DirectoryPage {
            repairing: false,
            network: inbox_api::NetworkPath::default(),
            download_anyway: false,
            disk_full: false,
            damaged: false,
            repaired: None,
            failed_sign_in: None,
            revision: 1,
            accounts: vec![inbox_api::Account {
                step_check: None,
                send_limit: None,
                trouble: None,
                google_client: None,
                google_built_in: false,
                microsoft_registration: None,
                server: None,
                client_adoption: None,
                old_grant: None,
                inventory: inbox_api::Inventory::default(),
                repair: inbox_api::RepairStatus::default(),
                identities: Vec::new(),
                identity_facts: Vec::new(),
                write_rights: inbox_api::WriteRights::default(),
                backfill: inbox_api::BackfillState::Complete,
                last_checked_ms: None,
                info: inbox_api::AccountInfo {
                    id: key.account.clone(),
                    name: "Work".into(),
                    kind: "google".into(),
                    owner: "Me".into(),
                    address: Some("me@example.com".into()),
                    hue: 0.0,
                    filing: "label".into(),
                },
                rights: inbox_api::Capabilities {
                    can_send: true,
                    open: true,
                    mark: inbox_api::Authority::Remote,
                    star: inbox_api::Authority::Remote,
                    archive: inbox_api::Authority::Remote,
                    trash: inbox_api::Authority::Remote,
                    remote_writes: true,
                    server: Vec::new(),
                },
                sync: inbox_api::SyncState::Idle,
                last_synced_ms: None,
                prefetch: inbox_api::PrefetchStatus::default(),
                pending_changes: 0,
            }],
            boxes: Vec::new(),
            unified: Vec::new(),
            inbox: inbox_api::Count { total: 1, unread: 1 },
            provider_inbox: None,
            provider_starred: None,
            starred: inbox_api::Count::default(),
        };
        mail.engine_ready();
        let _ = mail.answer(crate::mail::Req::Directory, Ok(inbox_api::Answer::Directory(dir)), 0.0);

        let summary = inbox_api::Summary {
            key: key.clone(),
            facts: inbox_api::Card {
                account: key.account.clone(),
                id: key.id.clone(),
                subject: "Weekend plans?".into(),
                sender: "Alex".into(),
                sender_address: Some("alex@example.com".into()),
                preview: "Cinema or long lunch?".into(),
                date: NOW_MS - 60_000,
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
            people: Vec::new(),
            lead: "Alex".into(),
            mailboxes: vec!["inbox".into()],
            fresh: true,
            impostor: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: Some(triage.row.clone()),
        };
        if let Some(view_req) = mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, crate::mail::Req::View { .. }))
        {
            let page = inbox_api::ListPage {
                first_ordinal: 0,
                first_conversation: 0,
                revision: 1,
                epoch: 1,
                clock,
                title: "Needs you".into(),
                rows_total: 1,
                count: inbox_api::Count { total: 1, unread: 1 },
                rows: vec![inbox_api::Row::Thread(summary)],
                next: None,
                sections: vec![
                    inbox_api::Section {
                        id: inbox_core::views::HOME_NEEDS_YOU,
                        name: "Needs you",
                        count: inbox_api::Count { total: 1, unread: 1 },
                    },
                    inbox_api::Section {
                        id: inbox_core::views::HOME_UPDATES,
                        name: "Updates",
                        count: inbox_api::Count::default(),
                    },
                ],
                tabs: Vec::new(),
                active_tab: Some(inbox_core::views::HOME_NEEDS_YOU),
            };
            let _ = mail.answer(view_req, Ok(inbox_api::Answer::View(page)), 0.0);
        }

        let header = inbox_api::Header {
            automated: None,
            images_allowed: false,
            unsubscribe: None,
            problem: None,
            arrived_at: None,
            starred: false,
            size_estimate: None,
            unread: true,
            parts: Vec::new(),
            mailboxes: Vec::new(),
            id: "msg-1".into(),
            date: NOW_MS - 60_000,
            from: inbox_api::mail::Person {
                name: "Alex".into(),
                address: Some("alex@example.com".into()),
            },
            to: vec![inbox_api::mail::Person {
                name: "Me".into(),
                address: Some("me@example.com".into()),
            }],
            cc: Vec::new(),
            preview: "Cinema or long lunch?".into(),
            quoted: None,
            invite: None,
            attachments: Vec::new(),
            mime: None,
            fetchable: true,
            text: Some("Cinema or long lunch?".into()),
            clipped: false,
        };
        let reader_page = inbox_api::ReaderPage {
            earlier: None,
            failure: None,
            failed: 0,
            ready: 1,
            start: None,
            focus: None,
            key: key.clone(),
            title: "Weekend plans?".into(),
            revision: 1,
            total: 1,
            messages: vec![inbox_api::ReaderMessage {
                text_cut: None,
                from_raw: "Alex <alex@example.com>".into(),
                headers: inbox_api::MessageHeaders::default(),
                text: inbox_api::TextState::Here,
                from_me: false,
                header,
                content: inbox_api::ContentState::Loaded,
                markup: Vec::new(),
                authenticated_domain: None,
                impostor: None,
            }],
            next: None,
            triage: Some(triage),
        };
        let _ = mail.step(Event::Activate(crate::mail::Item::Thread(key.clone())), 0.5);
        let _ = mail.answer(
            crate::mail::Req::Reader { key: key.clone(), after: None },
            Ok(inbox_api::Answer::Reader(reader_page)),
            1.0,
        );
        mail
    }

    #[test]
    fn trigger_shortcut_dispatches_ai_actions_and_quick_replies_in_visible_order() {
        let key = Key::new("acct-ai-shortcuts", "thread-ai-1");
        let mut triage = inbox_api::ThreadTriage::default();
        // Archive is deduped against the permanent Done button; PayInvoice stays at index 0.
        let archive = SuggestedAction::new("dup-arch", ActionKind::Archive, ActionSlot::ReaderAction, "Done");
        let mut pay = SuggestedAction::new("act-pay", ActionKind::PayInvoice, ActionSlot::ReaderAction, "Pay $42");
        pay.url = Some("https://checkout.stripe.com/c/pay/cs_test_123".into());
        let mut qr1 = SuggestedAction::new("qr-1", ActionKind::QuickReply, ActionSlot::QuickReply, "Cinema sounds great");
        qr1.draft_body = Some("Cinema sounds great, see you there!".into());
        let mut qr2 = SuggestedAction::new("qr-2", ActionKind::QuickReply, ActionSlot::QuickReply, "Long lunch");
        qr2.draft_body = Some("Let's do a long lunch instead.".into());
        triage.reader_actions = vec![archive, pay.clone()];
        triage.quick_replies = vec![qr1.clone(), qr2.clone()];

        let mail = make_test_mail(&key, triage);
        let (vis_key, items) = visible_items(&mail).expect("rail items should be visible");
        assert_eq!(vis_key, key);
        assert_eq!(
            items.iter().map(|i| i.action.id.as_str()).collect::<Vec<_>>(),
            ["act-pay", "qr-1", "qr-2"]
        );

        // Command table stays aligned with visible_items for 1/2/3 shortcuts.
        assert_eq!(
            mail.event_for_key(inbox_core::Hotkey::plain(inbox_core::Key::Char('1'))),
            Some(Event::RunAiAction { key: key.clone(), action: pay.clone() })
        );
        assert_eq!(
            mail.event_for_key(inbox_core::Hotkey::plain(inbox_core::Key::Char('2'))),
            Some(Event::RunAiAction { key: key.clone(), action: qr1.clone() })
        );
        assert_eq!(
            mail.event_for_key(inbox_core::Hotkey::plain(inbox_core::Key::Char('3'))),
            Some(Event::RunAiAction { key: key.clone(), action: qr2.clone() })
        );

        let mut host = ChipTestHost { mail, sent: Vec::new() };
        let mut tx = rune::Tx::default();

        assert!(trigger_shortcut(&mut host, 0, &mut tx));
        assert!(trigger_shortcut(&mut host, 1, &mut tx));
        assert!(trigger_shortcut(&mut host, 2, &mut tx));
        assert!(!trigger_shortcut(&mut host, 3, &mut tx));

        assert_eq!(
            host.sent,
            vec![
                Event::RunAiAction { key: key.clone(), action: pay },
                Event::RunAiAction { key: key.clone(), action: qr1 },
                Event::RunAiAction { key: key.clone(), action: qr2 },
            ]
        );
    }

    #[test]
    fn trigger_shortcut_dispatches_legacy_chips_and_guards_local_done_and_open_reply() {
        let key = Key::new("acct-legacy-shortcuts", "thread-legacy-1");
        let mut triage = inbox_api::ThreadTriage::default();
        let mut open_link = SuggestedAction::new("act-open", ActionKind::OpenLink, ActionSlot::ReaderAction, "Open doc");
        open_link.url = Some("https://docs.example.com/spec".into());
        triage.reader_actions = vec![open_link.clone()];

        let mut mail = make_test_mail(&key, triage);
        // Supply legacy OpenCode reply chips (no triage quick_replies exist, so they follow reader_actions).
        assert_eq!(mail.chips_to_ask(), Some(key.clone()));
        mail.chips_asked(Some(42));
        mail.chips_answer(42, "msg-1", vec!["Sounds good!".into(), "Let's do Friday".into()]);

        let (_, before) = visible_items(&mail).expect("rail items should include OpenLink + legacy chips");
        assert_eq!(before.len(), 3);
        assert_eq!(before[0].legacy_chip_idx, None);
        assert_eq!(before[1].legacy_chip_idx, Some(0));
        assert_eq!(before[2].legacy_chip_idx, Some(1));

        let mut host = ChipTestHost { mail, sent: Vec::new() };
        let mut tx = rune::Tx::default();

        // Triggering pill 0 (`OpenLink`) dispatches `RunAiAction` and marks it locally done.
        assert!(trigger_shortcut(&mut host, 0, &mut tx));
        assert_eq!(
            host.sent,
            vec![Event::RunAiAction { key: key.clone(), action: open_link }]
        );
        host.sent.clear();

        // Now legacy chips shift into slots 0 and 1, and slot 2 is empty.
        assert!(trigger_shortcut(&mut host, 0, &mut tx));
        assert!(trigger_shortcut(&mut host, 1, &mut tx));
        assert!(!trigger_shortcut(&mut host, 2, &mut tx));
        assert_eq!(host.sent, vec![Event::Chip(0), Event::Chip(1)]);

        // Opening inline reply hides all bottom pills and disables shortcuts.
        let _ = host.mail.step(Event::OpenReply, 2.0);
        assert!(visible_items(&host.mail).is_none());
        assert!(!trigger_shortcut(&mut host, 0, &mut tx));
    }

    #[test]
    fn number_key_routing_distinguishes_reader_from_list_and_split_focus() {
        use crate::app::{NumberKeyTarget, route_number_key};

        let key = Key::new("acct-route", "thread-route-1");
        let mut triage = inbox_api::ThreadTriage::default();
        triage.quick_replies = vec![SuggestedAction::new(
            "qr-route",
            ActionKind::QuickReply,
            ActionSlot::QuickReply,
            "Sounds good",
        )];

        let mut mail = make_test_mail(&key, triage);

        // 1. Zen reader (thread open, `!split_on()`): `1`–`5` belong to reader (1..3 trigger pills,
        //    4..5 / missing pills stay quietly in reader without kicking user out to another tab).
        mail.set_split_wide(false);
        assert!(reader_shortcuts_active(&mail));
        for idx in 0..5 {
            assert_eq!(route_number_key(&mail, idx), NumberKeyTarget::ReaderPill(idx));
        }

        // 2. Mid-`G` navigation chord (`G 1..5`): jumps Home tabs even while reading.
        mail.set_key_repeat(false, 1.5);
        let _ = mail.step(Event::GoNext, 1.5);
        assert!(mail.going());
        for idx in 0..5 {
            assert_eq!(route_number_key(&mail, idx), NumberKeyTarget::HomeTab(idx));
        }
        let _ = mail.step(Event::Go('\0'), 1.6);

        // 3. Zen inbox list (`Event::Back` -> `Selection::Cursor`): `1`–`5` switch Home tabs.
        let _ = mail.step(Event::Back, 2.0);
        assert!(!reader_shortcuts_active(&mail));
        for idx in 0..5 {
            assert_eq!(route_number_key(&mail, idx), NumberKeyTarget::HomeTab(idx));
        }

        // 4. Split view (`set_split_wide(true)`):
        //    - Clicking a row (`SplitShow` -> `Selection::Cursor`): list keeps focus -> Home tabs.
        mail.set_split_wide(true);
        let _ = mail.step(Event::SplitShow(key.clone()), 3.0);
        assert!(!reader_shortcuts_active(&mail));
        for idx in 0..5 {
            assert_eq!(route_number_key(&mail, idx), NumberKeyTarget::HomeTab(idx));
        }

        //    - Pressing Enter (`OpenCursor` -> `Selection::Reading { focus: Focus::Reader }`):
        //      reader holds focus -> `1`–`3` trigger reader pills.
        let _ = mail.step(Event::OpenCursor, 3.5);
        assert!(reader_shortcuts_active(&mail));
        for idx in 0..3 {
            assert_eq!(route_number_key(&mail, idx), NumberKeyTarget::ReaderPill(idx));
        }

        //    - Moving focus back to list (`FocusList` -> `Selection::Reading { focus: Focus::List }`):
        //      list owns `1`–`5` Home tabs again, and `commands` drops `1`–`3` bindings from pills.
        let _ = mail.step(Event::FocusList, 4.0);
        assert!(!reader_shortcuts_active(&mail));
        assert_eq!(route_number_key(&mail, 0), NumberKeyTarget::HomeTab(0));
        assert_eq!(
            mail.event_for_key(inbox_core::Hotkey::plain(inbox_core::Key::Char('1'))),
            None
        );
    }
}
