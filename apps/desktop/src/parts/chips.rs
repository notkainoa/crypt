//! Contextual bottom AI actions & reply chips under a conversation's reply dock:
//! renders `0..=4` deduplicated `triage.reader_actions` followed by `1..=3` `triage.quick_replies`
//! (falling back to `mail.chips()` when no triage quick replies exist), wrapping cleanly via
//! `.flex_wrap()` outside `rune::memo("messages")` with zero `backdrop_blur`.

use std::cell::RefCell;
use std::collections::HashSet;

use inbox_api::{
    ActionEmphasis, ActionKind, ConfirmationPolicy, Key, MAX_QUICK_REPLIES, MAX_READER_ACTIONS,
    SuggestedAction,
};
use rune::{El, PopupItem, PopupMenu, Transition, Tx, icon, row, text};
use rune_kit::Kit;

use crate::compose::{Field as ComposeField, Mode};
use crate::host::Host;
use crate::icons;
use crate::mail::glance::Glance;
use crate::mail::invite::Partstat;
use crate::mail::links::Act as LinkAct;
use crate::mail::smart::{self, Act as SmartAct};
use crate::mail::{Event, Mail, Reply};
use crate::parts::glance;
use crate::parts::{keycap, tooltip};
use crate::theme::{self, ty, weight};

/// The keys that pick the first three bottom suggestions, in order.
pub const KEYS: [&str; 3] = ["1", "2", "3"];

thread_local! {
    /// Action ids executed or dismissed locally in this session (keeps rail snappy before the
    /// next engine `ReaderPage` arrives).
    static LOCAL_DONE: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Queued `(key, action, anchor)` items for Wave C to dispatch through `app/triage_actions.rs`
    /// when a dedicated `Event::SuggestedAction` is wired.
    static PENDING_TRIAGE_ACTIONS: RefCell<Vec<(Key, SuggestedAction, String)>> = const { RefCell::new(Vec::new()) };
}

/// Drains queued suggested actions that require Wave C engine commands (e.g. `MoveBucket`,
/// `MarkExecuted`).
pub fn take_pending_actions() -> Vec<(Key, SuggestedAction, String)> {
    PENDING_TRIAGE_ACTIONS.with_borrow_mut(std::mem::take)
}

fn mark_local_done(action_id: &str) {
    LOCAL_DONE.with_borrow_mut(|set| {
        if set.len() > 256 {
            set.clear();
        }
        set.insert(action_id.to_owned());
    });
}

fn is_local_done(action_id: &str) -> bool {
    LOCAL_DONE.with_borrow(|set| set.contains(action_id))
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

/// Collects deduplicated bottom rail items (`0..=4` reader actions + `1..=3` quick replies).
///
/// Deduplication rules:
/// - Suppresses all AI actions when `prompt_injection_suspected` or any message has `impostor`.
/// - Deduplicates against permanent `reply-bar-dock` buttons (`Archive`, `ReplyAll`, plain
///   `Snooze` without a specific date/detail).
/// - In Full mode (`!in_summary`), deduplicates `CopyCode` and `TrackPackage` against visible
///   `glance` cards on open messages so the same button never appears twice.
pub fn collect_rail_items(mail: &Mail, key: &Key, in_summary: bool, can_reply: bool) -> Vec<RailItem> {
    let page = mail.reader().page.as_ref().filter(|p| p.key == *key);
    let has_impostor = page.is_some_and(|p| p.messages.iter().any(|m| m.impostor.is_some()));

    let mut out = Vec::new();
    let mut glance_codes: Vec<String> = Vec::new();
    let mut glance_links: Vec<String> = Vec::new();

    if !in_summary && let Some(p) = page {
        for (idx, m) in p.messages.iter().enumerate() {
            if mail.shows_in_full(p, idx) && let Some(g) = smart::of_message(mail, m) {
                match g {
                    Glance::Code(c) => glance_codes.push(c.code),
                    Glance::Package(pkg) => {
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

    if !has_impostor
        && let Some(triage) = page.and_then(|p| p.triage.as_ref())
        && !triage.prompt_injection_suspected
    {
        let reader_actions = filter_reader_actions(
            &triage.reader_actions,
            in_summary,
            &glance_codes,
            &glance_links,
        );
        for a in reader_actions {
            if !is_local_done(&a.id) {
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
                if is_local_done(&a.id) {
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
    let mut out = Vec::new();
    for a in actions {
        if out.len() >= MAX_READER_ACTIONS {
            break;
        }
        if !a.live() || a.confirm == ConfirmationPolicy::Blocked {
            continue;
        }
        // Deduplicate against permanent `reply-bar-dock` controls.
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
                if !in_summary
                    && a.url
                        .as_deref()
                        .is_some_and(|u| glance_links.iter().any(|g| g == u))
                {
                    continue;
                }
            }
            ActionKind::CopyCode => {
                let Some(code) = a.code.as_deref().map(str::trim).filter(|c| !c.is_empty()) else {
                    continue;
                };
                if !in_summary && glance_codes.iter().any(|g| g == code) {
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

fn dispatch_rail_item<S: Host>(
    s: &mut S,
    key: &Key,
    item: &RailItem,
    anchor: String,
    tx: &mut Tx,
) {
    if let Some(idx) = item.legacy_chip_idx {
        s.send(Event::Chip(idx), tx);
        return;
    }
    let a = &item.action;
    match a.kind {
        ActionKind::QuickReply => {
            let body = a
                .draft_body
                .as_deref()
                .filter(|b| !b.trim().is_empty())
                .unwrap_or(&a.label);
            s.send(Event::OpenReply, tx);
            let end = s
                .composer()
                .draft
                .as_ref()
                .map(|_| s.composer().words_end())
                .unwrap_or(0);
            let edit = s.compose_edit(ComposeField::Body);
            if edit.text[..end.min(edit.text.len())].trim().is_empty() {
                edit.undo_group(|e| {
                    e.set_selection(0, end);
                    e.insert(body);
                });
                edit.set_caret(body.len());
                s.compose_edited(ComposeField::Body, tx);
            }
        }
        ActionKind::AiDraftReply => {
            s.send(Event::OpenReply, tx);
            crate::parts::compose::queue_draft_req(key.clone(), a.detail.clone(), None);
        }
        ActionKind::ReplyAll => {
            s.send(Event::Compose(Mode::ReplyAll), tx);
        }
        ActionKind::Archive => {
            s.send(Event::Archive, tx);
        }
        ActionKind::Snooze => {
            s.send(
                Event::CommandsWith(crate::mail::commands::REMIND_VERB.into()),
                tx,
            );
        }
        ActionKind::FollowUp => {
            let own_last = s
                .mail()
                .reader()
                .page
                .as_ref()
                .filter(|p| p.key == *key)
                .and_then(|p| p.messages.last())
                .is_some_and(|m| m.from_me);
            if own_last {
                s.send(Event::OpenReply, tx);
                if let Some(body) = a.draft_body.as_deref().filter(|b| !b.trim().is_empty()) {
                    let end = s
                        .composer()
                        .draft
                        .as_ref()
                        .map(|_| s.composer().words_end())
                        .unwrap_or(0);
                    let edit = s.compose_edit(ComposeField::Body);
                    if edit.text[..end.min(edit.text.len())].trim().is_empty() {
                        edit.undo_group(|e| {
                            e.set_selection(0, end);
                            e.insert(body);
                        });
                        edit.set_caret(body.len());
                        s.compose_edited(ComposeField::Body, tx);
                    }
                }
            } else {
                s.send(
                    Event::CommandsWith(crate::mail::commands::FOLLOW_VERB.into()),
                    tx,
                );
            }
        }
        ActionKind::CopyCode => {
            if let Some(code) = &a.code {
                mark_local_done(&a.id);
                s.send(Event::Glance(SmartAct::CopyCode(key.clone(), code.clone())), tx);
            }
        }
        ActionKind::PayInvoice => {
            if let Some(url) = &a.url
                && is_safe_https_url(url)
            {
                let domain = display_domain_of(url).unwrap_or_else(|| "link".to_owned());
                let title = a
                    .detail
                    .clone()
                    .unwrap_or_else(|| format!("Open {domain} to pay?"));
                let menu = PopupMenu::new()
                    .item(PopupItem::new("about", title).enabled(false))
                    .separator()
                    .item(PopupItem::new("yes", format!("Open {domain}")))
                    .item(PopupItem::new("no", "Cancel"));
                let url = url.clone();
                let action_id = a.id.clone();
                tx.popup_menu(menu, anchor, move |s: &mut S, picked, tx| {
                    if picked == Some("yes") {
                        mark_local_done(&action_id);
                        s.send(Event::Link(LinkAct::Open(url.clone())), tx);
                    }
                });
            }
        }
        ActionKind::OpenLink | ActionKind::TrackPackage | ActionKind::ReviewDoc => {
            if let Some(url) = &a.url
                && is_safe_https_url(url)
            {
                if a.confirm == ConfirmationPolicy::ConfirmPopover {
                    let domain = display_domain_of(url).unwrap_or_else(|| "link".to_owned());
                    let menu = PopupMenu::new()
                        .item(PopupItem::new("about", format!("Open {domain} in browser?")).enabled(false))
                        .separator()
                        .item(PopupItem::new("yes", format!("Open {domain}")))
                        .item(PopupItem::new("no", "Cancel"));
                    let url = url.clone();
                    let action_id = a.id.clone();
                    tx.popup_menu(menu, anchor, move |s: &mut S, picked, tx| {
                        if picked == Some("yes") {
                            mark_local_done(&action_id);
                            s.send(Event::Link(LinkAct::Open(url.clone())), tx);
                        }
                    });
                } else {
                    mark_local_done(&a.id);
                    s.send(Event::Link(LinkAct::Open(url.clone())), tx);
                }
            } else if let Some(code) = &a.code {
                mark_local_done(&a.id);
                s.send(
                    Event::Glance(SmartAct::Copy(code.clone(), "Tracking number")),
                    tx,
                );
            }
        }
        ActionKind::RsvpAccept | ActionKind::RsvpDecline | ActionKind::RsvpMaybe => {
            let answer = match a.kind {
                ActionKind::RsvpAccept => Partstat::Accepted,
                ActionKind::RsvpDecline => Partstat::Declined,
                _ => Partstat::Tentative,
            };
            mark_local_done(&a.id);
            s.send(Event::AnswerInvitationAt(answer), tx);
        }
        ActionKind::Unsubscribe => {
            if let Some(msg_id) = s
                .mail()
                .reader()
                .page
                .as_ref()
                .filter(|p| p.key == *key)
                .and_then(|p| p.messages.iter().rev().find(|m| m.header.unsubscribe.is_some()))
                .map(|m| m.header.id.clone())
            {
                s.send(Event::Unsubscribe(msg_id), tx);
            }
        }
        ActionKind::AllowSender => {
            mark_local_done(&a.id);
            s.send(Event::Block(false), tx);
        }
        ActionKind::BlockSender => {
            mark_local_done(&a.id);
            s.send(Event::Block(true), tx);
        }
        ActionKind::ViewAttachment => {
            s.send(Event::OpenFiles, tx);
        }
        ActionKind::MoveBucket | ActionKind::AddToCalendar | ActionKind::Unknown => {
            PENDING_TRIAGE_ACTIONS.with_borrow_mut(|q| {
                if q.len() < 64 {
                    q.push((key.clone(), a.clone(), anchor));
                }
            });
            mark_local_done(&a.id);
        }
    }
}

/// The contextual AI actions + reply chips line under `reply-bar-dock`, OUTSIDE
/// `rune::memo("messages")`. Returns `None` when nothing is offered or reply is open.
pub fn line<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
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
    let i = theme::ink(k.dark);
    let mut out = row()
        .key("reply-chips")
        .role("group")
        .label(crate::words::CHIPS)
        .w_full()
        .pt(8.0)
        .gap(8.0)
        .flex_wrap()
        .transition(Transition::none());

    for (n, item) in items.into_iter().enumerate() {
        let a = &item.action;
        let btn_key = format!("reply-chip-{n}");
        let tip_text = a.detail.as_deref().unwrap_or(&a.label);
        let hint = KEYS.get(n).copied();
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
            .key(btn_key.clone())
            .role("button")
            .label(spoken)
            .h(32.0)
            .pl(12.0)
            .pr(if hint.is_some() { 8.0 } else { 12.0 })
            .gap(8.0)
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
            .max_w(320.0);

        if let Some(h) = hint {
            b = b
                .shortcut_hint(h)
                .help(tooltip::unless_touch(tooltip::with_keys(tip_text, [h])))
                .help_above();
        } else if tip_text != a.label {
            b = b.help(tooltip::unless_touch(tip_text.to_owned())).help_above();
        }

        if let Some(glyph) = action_icon(a.kind) {
            b = b.child(icon(glyph, 13.5).color(i.muted).a11y_hidden());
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
        let anchor_c = btn_key.clone();
        b = b.on_press_tx(move |s: &mut S, tx: &mut Tx| {
            dispatch_rail_item(s, &key_c, &item_c, anchor_c.clone(), tx);
        });
        out = out.child(k.interactive(b));
    }
    Some(out)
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
}
