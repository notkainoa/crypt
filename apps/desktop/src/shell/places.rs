//! What the list's place can hold besides the mailbox: search and its results, the drafts, the
//! scheduled messages, what's on its way; and the lines over it (trouble, the selection). The
//! window before any account exists is the first run's (onboard/).

use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::app::App;
use crate::host::Host;
use crate::mail::{Event, Item, Mail};
use crate::parts::{bar, list, tooltip};
use crate::theme::{self, frame as f, ty, weight};
use crate::icons;

/// The list pane's search field.
pub const FIND_KEY: &str = "find-input";

/// The filters' last control: where Shift-Tab from the search field lands, and where Tab leaves
/// it for the field again (`app::search_cycle`).
pub fn last_filter() -> &'static str {
    "chip-filters"
}
/// The query inside the rounded in-card search pill.
const QUERY: rune::TextStyle = ty::CONTROL;
/// The conversation band's menu button.
const MORE_KEY: &str = "conversation-more";

/// A 32 point glyph button for a band or the bar at the foot, with its name and keycaps (`caps`,
/// "⌘", ",") in the tooltip: a key (theme::craft) that gives under a press; the one that's on is
/// latched into a well.
pub fn glyph_button(k: &Kit, key: &str, glyph: &'static rune::Icon, label: &str, caps: &[impl AsRef<str>], on: bool, event: Event) -> El {
    let i = theme::ink(k.dark);
    let content = row().w(f::target()).h(f::target()).center().child(icon(glyph, 16.0).color(if on { i.text } else { i.muted }).a11y_hidden());
    let b = bar::button::<App>(k, key, label, false, content, event).h(f::target()).help(tooltip::unless_touch(tooltip::with_keys(label, caps)));
    let b = if on { theme::craft::well(b, k.dark) } else { theme::craft::press(theme::craft::key(b, k.dark)) };
    if caps.is_empty() { b } else { b.shortcut_hint(crate::keys::join(caps)) }
}

/// Search's field: what it would quietly ignore is marked where it's typed.
pub fn find_field(s: &App, k: &Kit) -> El {
    let mail = &s.mail;
    let i = theme::ink(k.dark);
    // With suggestions under the field, the arrows move through them and Tab or Enter takes
    // one; otherwise Down, Tab, and Enter move straight to the matching email results.
    let keys = |s: &mut App, ev: &rune::KeyEvent, tx: &mut Tx| -> bool {
        use rune::Key as K;
        if crate::app::search_cycle(s, ev, tx) {
            return true;
        }
        let suggesting = s.mail.find_suggestions().is_some();
        let pick = s.mail.finder().map_or(0, |f| f.pick);
        let e = match ev.key {
            // One level at a time: the suggestions, then search itself.
            K::Escape if suggesting => Event::FindHush,
            K::Escape => Event::FindClose,
            K::Down if suggesting => Event::FindSuggest(1),
            K::Up if suggesting => Event::FindSuggest(-1),
            K::Tab | K::Enter if suggesting => Event::FindPick(pick),
            // Down or Tab: the keys go directly into the email results, where J/K, Up/Down,
            // Enter, E, S, # and the rest act (with no results they stay in the field; nothing
            // reaches the mailbox behind the search).
            K::Down | K::Tab => Event::FindToResults,
            // Nothing found: the model may read the words as filters (know.rs).
            K::Enter if s.mail.finder().is_some_and(|f| f.hits.is_empty()) => Event::Know(crate::mail::know::KnowEvent::Interpret),
            // Enter moves the keys straight to the first email result, and Enter there opens it
            // (J J Enter never replies to all).
            K::Enter => Event::FindToResults,
            _ => return false,
        };
        s.send(e, tx);
        true
    };
    // What the engine would quietly ignore is marked where it's typed.
    let danger = k.alpha(k.c.danger.fg, if k.dark { 0.32 } else { 0.18 });
    let problems: Vec<rune::TextHighlight> = mail.find_problems().into_iter().map(|(r, _)| rune::TextHighlight::new(r, danger)).collect();
    let active = mail
        .find_suggestions()
        .filter(|(_, choices)| !choices.is_empty())
        .zip(mail.finder())
        .map(|((_, choices), f)| format!("suggest-{}", f.pick.min(choices.len() - 1)))
        .unwrap_or_default();
    rune::text_input(&s.find, QUERY)
        .key(FIND_KEY)
        .single_line()
        .grow(1.0)
        .min_w(80.0)
        .py(2.5)
        .color(i.text)
        .placeholder("Search", i.faint)
        .caret(i.text, k.selection())
        .label("Search mail")
        .active_descendant(active)
        .on_edit(|s: &mut App| &mut s.find)
        .on_input_change(|s: &mut App, tx: &mut Tx| {
            let text = s.find.text.clone();
            s.send(Event::FindQuery(text), tx);
        })
        .on_input_key(keys)
        // Lines pasted are words: each break is a space.
        .on_input_paste(|s: &mut App, content: &rune::ClipboardContent, tx: &mut Tx| {
            let text = content.text();
            if !text.contains(['\n', '\r', '\t']) {
                return false;
            }
            s.find.insert(&text.split_whitespace().collect::<Vec<_>>().join(" "));
            let text = s.find.text.clone();
            s.send(Event::FindQuery(text), tx);
            true
        })
        .text_highlights(problems)
        .dir_by_paragraph()
}

/// The store couldn't be read: said where the mail would be.
pub fn unreadable(k: &Kit, mail: &Mail) -> El {
    let i = theme::ink(k.dark);
    col()
        .key("store-unreadable")
        .w_full()
        .h_full()
        .center()
        .pb(80.0)
        .px(32.0)
        .child(text(if mail.repair_now() == crate::mail::RepairNow::Repairing { crate::words::STORE_REPAIRING } else if mail.too_old() { crate::words::TOO_OLD } else { crate::words::STORE_UNREADABLE }).font(ty::CONTROL).color(i.muted).wrap().max_w(360.0).role("status"))
}

/// Over a list whose mail has stopped coming in: that it isn't up to date, since when, and the
/// one thing to do (`Mail::stopped_line`). In every window and layout, as the sidebar, which says
/// it too, may be hidden. It wraps in a narrow one rather than cut what to do short.
pub fn stopped_strip(s: &App, k: &Kit) -> Option<El> {
    use crate::mail::{UndoRef, stopped::StoppedAction};
    let line = s.mail.stopped_line()?;
    let i = theme::ink(k.dark);
    let trying = matches!(&line.action, StoppedAction::PutRight(UndoRef::Retry(id)) if s.accounts.busy.contains(id));
    let button = match line.action {
        StoppedAction::None => None,
        _ if trying => Some(row().key("stopped-trying").h(30.0).px(12.0).center().child(text("Trying…").font(ty::UI).color(i.faint))),
        StoppedAction::PutRight(act) => crate::parts::accounts::put_right::<App>(k, act),
        StoppedAction::Settings => Some(crate::parts::accounts::quiet::<App>(k, "stopped-settings", "Open Settings", |s, tx| s.send(Event::OpenSettingsAt("accounts-heading"), tx))),
    };
    let dot = el().size(6.0, 6.0).radius(3.0).fill(if line.offline { i.faint } else if line.needs { k.c.danger.icon } else { k.c.warning.icon }).a11y_hidden();
    let words = text(line.words.clone()).key("stopped-words").font(ty::UI).color(if line.offline { i.muted } else { i.text }).wrap().shrink().min_w(0.0).py(4.0).role("status").label(line.words).help(tooltip::unless_touch(line.more));
    Some(
        row()
            .key("stopped-strip")
            .w_full()
            .min_h(38.0)
            .pt(6.0)
            .pb(4.0)
            .pl(crate::parts::rows::heading_x(true))
            .pr(f::end())
            .gap(8.0)
            .center_y()
            .transition(rune::Transition::none())
            .instant_changes()
            .child(dot)
            .child(words)
            .children(button),
    )
}

/// Over the inbox's tabs, once, when mail moved because the sorting changed
/// (`Mail::sorted_again_line`).
pub fn sorted_again_strip(s: &App, k: &Kit) -> Option<El> {
    let words = s.mail.sorted_again_line()?;
    Some(told_strip(k, "sorted-again", words, None, Event::SortedAgainRead))
}

/// Over the inbox's tabs, until it's read, while mail is sorted without AI
/// (`Mail::sorted_here_line`): who does it, and the way to add an AI. Not over the demo's mail,
/// unless the first run just ended there.
pub fn sorted_here_strip(s: &App, k: &Kit) -> Option<El> {
    if !s.mail.directory().own() && s.onboard.arrived_at.is_none() {
        return None;
    }
    let words = s.mail.sorted_here_line()?.to_owned();
    let add = crate::parts::accounts::quiet::<App>(k, "sorted-here-add", if s.mail.ai.can_be_asked() { crate::words::AI_SETTINGS } else { crate::words::ADD_AI }, |s, tx| s.send(Event::OpenSettingsAt("ai-heading"), tx));
    Some(told_strip(k, "sorted-here", words, Some(add), Event::SortedHereRead))
}

/// A line over the inbox's tabs about how its mail is sorted, until "Got it" (`read`). It wraps in
/// a narrow window.
fn told_strip(k: &Kit, key: &str, words: String, act: Option<El>, read: Event) -> El {
    let i = theme::ink(k.dark);
    row()
        .key(format!("{key}-strip"))
        .w_full()
        .min_h(38.0)
        .pt(6.0)
        .pb(4.0)
        .pl(crate::parts::rows::heading_x(true))
        .pr(f::end())
        .gap(12.0)
        .center_y()
        .transition(rune::Transition::none())
        .instant_changes()
        .child(text(words.clone()).key(format!("{key}-words")).font(ty::UI).color(i.text).wrap().shrink().min_w(0.0).py(4.0).role("status").label(words))
        .child(el().grow(1.0))
        .child(row().gap(2.0).children(act).child(crate::parts::accounts::quiet::<App>(k, &format!("{key}-read"), "Got it", move |s, tx| s.send(read.clone(), tx))))
}

/// What's on its way, at the top of Sent.
pub fn sending_strip(s: &App, k: &Kit) -> Option<El> {
    let holding = sending_rows(s, k, true);
    if holding.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    Some(col().key("sending-strip").w_full().child(row().h(34.0).pl(f::text_x()).items_end().pb(6.0).child(text("On its way").font(ty::HEADING).color(i.muted)).role("heading").label("On its way")).children(holding).child(el().h(16.0).w_full().a11y_hidden()))
}

/// Clean icon-only Filter button on the in-card search bar row: opens the search filters menu
/// with a subtle accent dot when any filter is active.
fn filter_icon_button<S: Host>(k: &Kit, q: &str, on_key: Option<fn(&mut S, &rune::KeyEvent, &mut Tx) -> bool>) -> El {
    let i = theme::ink(k.dark);
    let has = |t: &str| crate::mail::find::has(q, t);
    let toks = crate::mail::find::tokens(q);
    let from = toks.iter().any(|t| t.op.as_deref() == Some("from"));
    let date = toks.iter().any(crate::mail::find::date_filter_ok);
    let (unread, starred, attachment) = (has("is:unread"), has("is:starred"), has("has:attachment"));
    let on = [unread, starred, attachment, from, date].iter().filter(|x| **x).count();
    let tip = if on > 0 { format!("Filter ({on} active)") } else { "Filter".to_owned() };

    let mut btn = row()
        .key("chip-filters")
        .role("button")
        .label(tip.clone())
        .help(tooltip::unless_touch(tip))
        .size(f::target(), f::target())
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&icons::SLIDERS, 16.0).color(if on > 0 { i.accent } else { i.muted }).group_color(i.text).a11y_hidden())
        .children((on > 0).then(|| {
            el()
                .size(5.0, 5.0)
                .radius(2.5)
                .fill(i.accent)
                .pin(None, Some(4.0), Some(4.0), None)
                .a11y_hidden()
        }))
        .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
            use rune::{PopupItem, PopupMenu};
            let menu = PopupMenu::new()
                .item(PopupItem::new("is:unread", "Unread").checked(unread))
                .item(PopupItem::new("is:starred", "Starred").checked(starred))
                .item(PopupItem::new("has:attachment", "Has Attachment").checked(attachment))
                .item(PopupItem::new("from:", "From…").checked(from))
                .separator()
                .item(PopupItem::new("newer_than:7d", "In the Last Week"))
                .item(PopupItem::new("newer_than:1m", "In the Last Month"))
                .item(PopupItem::new("newer_than:1y", "In the Last Year"))
                .item(PopupItem::new("older_than:1y", "Older Than a Year"))
                .separator()
                .item(PopupItem::new("browse:files", "Browse Files"));
            tx.popup_menu(menu, "chip-filters", |s: &mut S, picked, tx| {
                let Some(f) = picked else { return };
                if f == "browse:files" {
                    s.send(Event::Files(crate::mail::browse::Act::InSearch), tx);
                } else {
                    s.send(Event::FindToggle(f.to_string()), tx);
                }
            });
        });
    if let Some(handler) = on_key {
        btn = btn.on_key(handler);
    }
    k.interactive(btn)
}

/// The element that has the keys while they're in search's results.
pub const RESULTS_KEY: &str = "search-results";

/// Search's results, laid over the list (which keeps its place and scroll underneath). Under
/// the compact in-card search bar: suggestions for the operator being typed, any engine warnings,
/// and then matching emails directly as one clean, flat list using the exact same row hover and
/// visual behavior as the main Inbox. Recent searches show while the query is empty.
pub fn find_results(s: &App, k: &Kit) -> El {
    find_results_with(s, k, find_field(s, k), Some(crate::app::search_cycle), Some(super::splits::tab_keys))
}

fn find_results_with<S: Host>(
    s: &S,
    k: &Kit,
    field: El,
    on_filter_key: Option<fn(&mut S, &rune::KeyEvent, &mut Tx) -> bool>,
    on_list_key: Option<fn(&mut S, &rune::KeyEvent, &mut Tx) -> bool>,
) -> El {
    let mail = s.mail();
    let i = theme::ink(k.dark);
    let Some(f) = mail.finder() else { return el() };
    // One of the person's own splits: its rows alone, as the inbox's are, the list showing until
    // they land (mail/splits.rs).
    let split = f.split.is_some();
    // A search the engine can't read (nothing after "from:", over 1,024 bytes) has nothing in
    // it, whatever the split before it answered: the one line a split that matched nothing
    // shows, on the results' centre.
    if split && !crate::mail::splits::readable(&f.query) {
        return col()
            .key("find-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(i.page)
            .transition(rune::Transition::none())
            .instant_changes()
            .child(col().key("find-empty-room").w_full().grow(1.0).min_h(0.0).child(super::splits::nothing_here(k, &mail.list_name())));
    }
    if split && f.answered.is_empty() {
        return el();
    }
    let mut look = list::look(mail);
    look.narrow |= mail.two_line_results();
    let q = f.query.trim();
    // Completely symmetric top / left / right inset for the in-card search header row so the
    // right-aligned Filter icon mirrors the search pill's left edge and aligns crisply with row
    // timestamps below.
    let card_pad = 16.0;
    let left_pad = card_pad;
    let right_pad = card_pad;
    let line = |key: &str, words: String, color: rune::Color| row().key(key.to_owned()).w_full().min_h(28.0).pl(left_pad).pr(right_pad).center_y().child(text(words).font(ty::UI).color(color).wrap()).role("status");
    let mut head = col().key("find-head").w_full().pb(2.0).gap(2.0);
    let mut empty: Option<El> = None;

    // Compact in-card search input matching the sleek `Ask` bar look, with the Filter button
    // right-aligned on the same horizontal row.
    let close_btn = k.interactive(
        row()
            .key("find-close")
            .role("button")
            .label("Close search")
            .help(tooltip::unless_touch(tooltip::with_keys("Close search", ["Esc"])))
            .shortcut_hint("Esc".to_owned())
            .size(24.0, 24.0)
            .center()
            .radius(6.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover(i.hover)
            .press(i.pressed)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(&icons::CLOSE, 13.0).color(i.faint).group_color(i.text).a11y_hidden())
            .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::FindClose, tx)),
    );
    let search_well = theme::craft::well(
        row()
            .key("search-well")
            .w_full()
            .max_w(340.0)
            .min_w(140.0)
            .shrink()
            .h(f::target())
            .pl(10.0)
            .pr(4.0)
            .gap(6.0)
            .center_y()
            .radius(theme::craft::WELL)
            .child(icon(&glyphs::SEARCH, 14.0).color(i.muted).a11y_hidden())
            .child(field)
            .child(close_btn),
        k.dark,
    );
    head = head.child(
        row()
            .key("find-card-bar")
            .w_full()
            .pt(card_pad)
            .pb(6.0)
            .px(card_pad)
            .gap(10.0)
            .center_y()
            .justify_between()
            .child(search_well)
            .child(filter_icon_button(k, &f.query, on_filter_key)),
    );
    // Everything with someone is headed by who they are and what the person wrote to them.
    head = head.children(crate::parts::between::head::<S>(k, mail));
    // The model reading a search that found nothing (know.rs).
    head = head.children(crate::parts::answer::reading_search(k, mail));
    // What the operator being typed can take.
    if let Some((_, choices)) = mail.find_suggestions() {
        let mut list = col().key("find-suggestions").role("listbox").label("Suggestions").w_full().px(f::inset()).pt(4.0);
        for (n, (shown, _)) in choices.iter().enumerate() {
            let here = n == f.pick.min(choices.len() - 1);
            let mut r = row()
                .key(format!("suggest-{n}"))
                .role("option")
                .label(shown.clone())
                .focus_selected(here)
                .w_full()
                .h(32.0)
                .pl(f::text_x() - f::inset())
                .center_y()
                .radius(theme::depth::row())
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(text(shown.clone()).font(ty::ROW).color(i.text).truncate().a11y_hidden())
                .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::FindPick(n), tx));
            r = k.interactive(r);
            if here {
                r = r.fill(i.selection);
            }
            list = list.child(r);
        }
        head = head.child(list);
    }
    for (n, (_, why)) in mail.find_problems().into_iter().enumerate() {
        head = head.child(line(&format!("find-problem-{n}"), why, k.c.danger.fg));
    }
    let answered = !f.answered.is_empty() && f.answered == crate::mail::find::engine_text(q);
    if q.is_empty() {
        if !mail.recent().is_empty() {
            head = head.child(
                row()
                    .key("find-recent-heading")
                    .w_full()
                    .min_h(28.0)
                    .pl(left_pad)
                    .pr(right_pad)
                    .center_y()
                    .child(text("Recent searches").font(ty::HEADING).color(i.muted).role("heading").label("Recent searches")),
            );
            for (n, r) in mail.recent().iter().enumerate() {
                let words = r.clone();
                let b = row()
                    .key(format!("recent-{n}"))
                    .role("button")
                    .label(format!("Search for {r}"))
                    .w_full()
                    .h(36.0)
                    .pl(f::text_x() - 26.0)
                    .gap(10.0)
                    .center_y()
                    .radius(theme::depth::row())
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(rune::Cursor::Pointer)
                    .child(icon(&glyphs::SEARCH, 14.0).color(i.faint).a11y_hidden())
                    .child(text(r.clone()).font(ty::ROW).color(i.text).truncate().a11y_hidden())
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::FindRecent(words.clone()), tx));
                head = head.child(col().w_full().px(f::inset()).child(k.interactive(b)));
            }
        }
    } else if answered || (!f.answered.is_empty() && (f.total > 0 || f.stale)) {
        let shown = if answered { q } else { f.answered.as_str() };
        let empty_msg = format!("Nothing matches “{shown}”.");
        let missing = |a: &&inbox_api::Account| a.info.kind != "synthetic" && matches!(a.backfill, inbox_api::BackfillState::NotStarted | inbox_api::BackfillState::Partial) && a.trouble.is_none();
        let accounts = &mail.directory().accounts;
        let partial = accounts.iter().filter(missing).any(|a| a.inventory.paused.is_none() && (a.inventory.eta.is_some() || matches!(a.sync, inbox_api::SyncState::Syncing { .. })));
        let paused = !partial && accounts.iter().filter(missing).any(|a| a.inventory.paused.is_some());
        let suffix = if partial {
            Some("Older mail still downloading")
        } else if paused {
            Some("Older mail paused")
        } else {
            None
        };
        if suffix.is_some() || f.stale {
            let mut note_row = row()
                .key("find-status-note")
                .w_full()
                .min_h(26.0)
                .pl(left_pad)
                .pr(right_pad)
                .gap(8.0)
                .center_y();
            if let Some(hint) = suffix {
                note_row = note_row.child(text(hint).font(ty::META).color(i.muted));
            }
            if f.stale {
                if suffix.is_some() {
                    note_row = note_row.child(text("·").font(ty::META).color(i.faint).a11y_hidden());
                }
                note_row = note_row.child(small_button_for::<S>(k, "find-refresh".into(), "Refresh", Event::FindRefresh));
            }
            head = head.child(note_row);
        }

        if answered && f.total == 0 && !f.stale {
            let note = match (partial, paused) {
                (true, _) => format!("{empty_msg} Older mail is still downloading."),
                (false, true) => format!("{empty_msg} Older mail is paused."),
                _ => empty_msg,
            };
            empty = Some(
                col()
                    .key("find-empty")
                    .w_full()
                    .h_full()
                    .center()
                    .pb(80.0)
                    .px(24.0)
                    .gap(12.0)
                    .child(text(note).font(ty::UI).color(i.muted).wrap().max_w(520.0).role("status")),
            );
        }
    }
    if !q.is_empty() && empty.is_none() && f.indexing > 0 {
        head = head.child(line("find-indexing", crate::words::plural_grouped(f.indexing, "Still indexing {n} message, so some may be missing.", "Still indexing {n} messages, so some may be missing."), i.faint));
    }
    // The matches, as a virtual list: rows build as they scroll in, and the next page is asked
    // for before the person reaches the end.
    let kit = k.clone();
    // Normal Search is a flat list of matching emails (no section headings); custom splits keep
    // day headings to match the Inbox list.
    let found = std::rc::Rc::new(mail.found_rows());
    let n = found.len();
    let (keys_of, rows_of, seen_of) = (found.clone(), found.clone(), found.clone());
    // A fresh set of results is a list of its own: the virtual rows keep their scroll anchor by
    // row, and the last set's top row would hold this one scrolled down past its first results.
    let rows = col()
        .key(mail.found_key())
        .w_full()
        .growth(rune::GrowthSpec::default())
        .virtual_rows(
            n,
            list::estimate(look),
            move |s: &S, i| {
                std::borrow::Cow::Owned(match keys_of.get(i) {
                    Some(crate::mail::FoundRow::Hit(h)) => s.mail().found_hits().get(*h).map_or_else(|| format!("find-gone-{i}"), |hit| crate::mail::key_str(&hit.row.key)),
                    Some(crate::mail::FoundRow::Heading(w)) => format!("find-heading-{w}"),
                    None => format!("find-gone-{i}"),
                })
            },
            move |s: &S, n| {
                let mail = s.mail();
                let hit_at = match rows_of.get(n) {
                    Some(crate::mail::FoundRow::Hit(h)) => *h,
                    // A split's days as the inbox's list has them.
                    Some(crate::mail::FoundRow::Heading(words)) if split => {
                        let heading = crate::parts::rows::column::header_row(&kit, words, n == 0, look.density);
                        if inbox_html_rune::touch() {
                            return heading;
                        }
                        return heading.on_pointer_move_local(|s: &mut S, _p: rune::PointerEvent, tx: &mut Tx| {
                            if s.mail().pointed() && !s.mail().keys_driving() {
                                s.send(Event::Unhover, tx);
                            } else {
                                tx.live_only();
                            }
                        });
                    }
                    Some(crate::mail::FoundRow::Heading(_)) | None => return el(),
                };
                let Some(hit) = mail.found_hits().get(hit_at) else { return el() };
                let t = &hit.row;
                let item = Item::Thread(t.key.clone());
                let state = list::state_of(mail, Some(&item));
                let key = t.key.clone();
                let open = item.clone();
                let marks = crate::parts::rows::column::Marks { matches: (!split).then_some(&hit.matches) };
                let selected = mail.is_picked(&t.key) || (mail.cursor().as_ref() == Some(&item) && !mail.picking());
                crate::parts::rows::column::set_keys_driving(mail.keys_driving());
                let row_key = crate::mail::key_str(&t.key);
                let dividers_on = mail.settings().list_dividers;
                crate::parts::rows::set_list_dividers(dividers_on);
                let div_px = f::pixel_scale().to_bits();
                let next_hit_at_rest = rows_of
                    .get(n + 1)
                    .is_some_and(|next| match *next {
                        crate::mail::FoundRow::Hit(nh) => mail
                            .found_hits()
                            .get(nh)
                            .is_some_and(|h| list::state_of(mail, Some(&Item::Thread(h.row.key.clone()))) == crate::parts::rows::RowState::Rest),
                        crate::mail::FoundRow::Heading(_) => false,
                    });
                let bottom_divider = dividers_on && state == crate::parts::rows::RowState::Rest && next_hit_at_rest;
                let style = (theme::look(), mail.keys_driving(), mail.in_sent(), f::text_x().to_bits(), f::sender().to_bits(), dividers_on, div_px);
                let facts = (
                    t.facts.unread, t.facts.starred, t.facts.messages, t.facts.date, t.fresh,
                    t.facts.preview.len(), mail.has_draft(&t.key),
                    (t.facts.draft, t.facts.unread_count, t.facts.attachment, mail.is_picked(&t.key)),
                    (mail.sending_in(&t.key), crate::parts::rows::column::hold_words(mail, &t.key)),
                );
                let room = (crate::parts::rows::column::one_line_room() / 24.0).round() as i32;
                let match_sig = if split {
                    0usize
                } else {
                    hit.matches.subject.len()
                        ^ (hit.matches.preview.len() << 4)
                        ^ (hit.matches.sender.len() << 8)
                        ^ (hit.matches.addresses.len() << 12)
                        ^ (usize::from(hit.matches.body.is_some()) << 16)
                        ^ (hit.matches.subject.first().map_or(0, |r| r.0 ^ (r.1 << 8)) << 20)
                        ^ (hit.matches.preview.first().map_or(0, |r| r.0 ^ (r.1 << 8)) << 24)
                };
                let answered = mail.finder().map_or("", |f| f.answered.as_str());
                let signin = mail.signin_row_state(&t.key);
                let triage = (
                    crate::parts::rows::action_pill::stamp(t),
                    crate::parts::rows::action_pill::gate(mail, t),
                    crate::parts::rows::action_pill::tier(look),
                );
                let mut row_el = rune::memo(
                    row_key,
                    (facts, state, look, style, mail.picking(), mail.directory().row_meta_rev, room, match_sig, answered, signin, triage, bottom_divider),
                    || {
                        crate::parts::rows::set_bottom_divider(bottom_divider);
                        let built = crate::parts::rows::column::thread_row_marked::<S>(&kit, mail, t, look, state, marks);
                        crate::parts::rows::set_bottom_divider(false);
                        built
                    },
                )
                    .focus_selected(selected);
                if !inbox_html_rune::touch() {
                    let under = item.clone();
                    row_el = row_el.on_pointer_move_local(move |s: &mut S, p: rune::PointerEvent, tx: &mut Tx| {
                        let at = [p.window_x, p.window_y];
                        if s.mail().hover_at() == Some(at) {
                            tx.live_only();
                            return;
                        }
                        let before = {
                            let m = s.mail();
                            (m.cursor(), m.cursor_shown(), m.keys_driving(), m.pointed(), m.revisions().list)
                        };
                        s.send(Event::Hover(under.clone(), at), tx);
                        let after = {
                            let m = s.mail();
                            (m.cursor(), m.cursor_shown(), m.keys_driving(), m.pointed(), m.revisions().list)
                        };
                        if before == after {
                            tx.live_only();
                        }
                    });
                }
                row_el
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                        let m = tx.mods();
                        let event = match &open {
                            Item::Thread(k) if m.shift => Event::PickTo(k.clone()),
                            Item::Thread(k) if m.cmd => Event::TogglePickOf(k.clone()),
                            _ => Event::Activate(open.clone()),
                        };
                        s.send(event, tx);
                    })
                    .on_secondary_press(move |s: &mut S, p, tx: &mut Tx| {
                        s.send(Event::Point(Item::Thread(key.clone())), tx);
                        list::open_menu::<S>(s.mail(), &key, p.into(), tx);
                    })
            },
        )
        .virtual_rows_version((
            f.answered.clone(),
            n,
            mail.revisions().list,
            theme::look(),
            look,
            format!("{:?}{}", mail.cursor(), mail.typing_search()),
            (mail.list_focused(), mail.cursor_shown(), mail.keys_driving(), mail.pointed()),
            (mail.pick_rev(), mail.directory().row_meta_rev, mail.signins_rev()),
            (mail.ai.triage_rev, mail.ai.actions_rev, mail.settings().ai_row_summaries, mail.settings().ai_row_actions),
        ))
        .on_visible_rows(move |s: &mut S, r: std::ops::Range<usize>| {
            s.send_quiet(Event::FindSeen(r.start, r.end));
            if r.end + 20 >= seen_of.len() {
                s.send_quiet(Event::FindMore);
            }
            false
        });
    // Track hover on the tight `find-rows` box (height = exact sum of rows), NOT on the
    // full-viewport `find-scroll` container: moving below the last row into empty space, above
    // the first row, or outside the list immediately fires `Event::Unhover`.
    let rows_box = col()
        .key("find-rows")
        .w_full()
        .on_hover_change(|s: &mut S, inside: bool, tx: &mut Tx| {
            if !inside && s.mail().cursor_shown() && !s.mail().keys_driving() {
                s.send(Event::Unhover, tx);
            } else {
                tx.live_only();
            }
        })
        .child(rows);
    // The results take the keys (Down from the field) here: the inbox under them is inert and
    // can't. Not a "find-" key, which holder() reads as the search field's own controls.
    let mut results_box = col()
        .key(RESULTS_KEY)
        .role("listbox")
        .label("Search results")
        .active_descendant(mail.cursor().map(|c| crate::mail::item_key(&c)).unwrap_or_default())
        .focusable(true)
        .no_focus_ring()
        .w_full()
        .child(rows_box);
    if let Some(handler) = on_list_key {
        results_box = results_box.on_key(handler);
    }
    let body = col().key("find-list").w_full().pt(4.0).pb(64.0).child(results_box);
    let scroll = col()
        .key("find-scroll")
        .label("Results")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .scroll_margin(list::margin(look, "find-scroll"))
        .items_center()
        .child(body);
    // Whole the frame it opens, its results landing at once as they're typed for, and gone the
    // frame it closes, onto the list as it was (nothing of it fading over the list).
    let layer = col().key("find-layer").absolute(0.0, 0.0).w_full().h_full().fill(i.page).transition(rune::Transition::none()).instant_changes().children((!split).then(|| col().w_full().items_center().child(head)));
    if split && empty.is_some() {
        empty = Some(super::splits::nothing_here(k, &mail.list_name()));
    }
    // The keys were in the results when the last of them went (deleted, say): they stay there, so Z
    // brings it back instead of being typed into the field. With them in the field, it's the field's.
    if let Some(center) = empty.take() {
        empty = Some(if split || f.in_field {
            center
        } else {
            let mut room = col().key(RESULTS_KEY).role("listbox").label("Search results").focusable(true).no_focus_ring().w_full().h_full().child(center);
            if let Some(handler) = on_list_key {
                room = room.on_key(handler);
            }
            room
        });
    }
    match empty {
        Some(center) => layer.child(col().key("find-empty-room").w_full().grow(1.0).min_h(0.0).child(center)),
        None => layer.child(k.scroll_bar(scroll)),
    }
}


/// A quiet text button in a list (Check again, Undo).
fn small_button(k: &Kit, key: String, words: &str, event: Event) -> El {
    small_button_for::<App>(k, key, words, event)
}

fn small_button_for<S: Host>(k: &Kit, key: String, words: &str, event: Event) -> El {
    small_button_that(k, key, words, move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx))
}

/// An email that waits for its account to be signed in again: the way to do that.
fn sign_in_button(k: &Kit, key: String, account: String) -> El {
    small_button_that(k, key, "Sign in again", move |s: &mut App, tx: &mut Tx| s.account(crate::accounts::Action::SignInAgain(account.clone()), tx))
}

fn small_button_that<S: Host>(k: &Kit, key: String, words: &str, press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key)
        .role("button")
        .label(words.to_owned())
        .h(f::target())
        .px(12.0)
        .center_y()
        .radius(theme::craft::KEY)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(words.to_owned()).font(weight(ty::UI, 520.0)).color(i.text).a11y_hidden())
        .on_press_tx(press);
    k.interactive(theme::craft::press(theme::craft::key(b, k.dark)))
}

/// Messages on their way or of unknown fate, as rows: to whom, the subject, where it stands
/// and what can be done (Undo in the hold, Check again and Send again when unsure).
fn sending_rows(s: &App, k: &Kit, holding: bool) -> Vec<El> {
    use crate::mail::SendingState as St;
    let mail = &s.mail;
    let i = theme::ink(k.dark);
    mail.sending()
        .iter()
        // On its way (in its hold, or waiting to go) leads Sent; one that may not have gone leads
        // Drafts. A scheduled one isn't on its way yet: it's in Scheduled.
        .filter(|o| o.state != St::Scheduled && matches!(o.state, St::Holding | St::Waiting) == holding)
        .map(|o| {
            let (state, problem) = match o.state {
                St::Holding => (o.waiting.as_deref().unwrap_or("Sending…"), false),
                St::Waiting => (o.waiting.as_deref().unwrap_or("Waiting to send"), o.sign_in.is_some()),
                St::Unsure => ("Not sure it was sent", true),
                St::NotFound => ("Not sure it was sent: it isn't in Sent", true),
                St::Scheduled => ("", false),
                St::MaybeSent => (o.waiting.as_deref().unwrap_or(crate::words::MAYBE_SENT), true),
            };
            let to = if o.to.is_empty() { "No recipients".to_owned() } else { format!("To {}", o.to) };
            let subject = crate::words::subject(&o.subject);
            let mut acts = row().gap(6.0).center_y();
            match o.state {
                St::Holding => acts = acts.child(small_button(k, format!("undo-send-{}", o.id), "Undo", Event::UndoSend(o.id))),
                // Not sent yet, but its hold is over: it can still come back to be edited.
                St::Waiting => acts = acts.children(o.sign_in.clone().map(|a| sign_in_button(k, format!("sign-in-send-{}", o.id), a))).children((o.waiting.is_some() && o.sign_in.is_none()).then(|| small_button(k, format!("try-send-{}", o.id), "Try now", Event::TrySend(o.id)))).child(small_button(k, format!("edit-send-{}", o.id), "Edit", Event::UndoSend(o.id))),
                St::Unsure => acts = acts.child(small_button(k, format!("check-{}", o.id), "Check again", Event::CheckAgain(o.id))),
                St::NotFound => acts = acts.child(small_button(k, format!("check-{}", o.id), "Check again", Event::CheckAgain(o.id))).child(small_button(k, format!("again-{}", o.id), "Send again", Event::SendAgain(o.id))),
                St::Scheduled => {}
                St::MaybeSent => acts = acts.child(small_button(k, format!("again-{}", o.id), "Send anyway", Event::SendAgain(o.id))).child(small_button(k, format!("edit-send-{}", o.id), "Edit", Event::UndoSend(o.id))),
            }
            let words = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(to).font(weight(ty::ROW, 560.0)).color(i.text).truncate())
                .child(text(subject).font(ty::ROW).color(i.text).truncate())
                .child(text(state.to_owned()).font(ty::META).color(if problem { k.c.danger.fg } else { i.muted }));
            col().key(format!("out-row-{}", o.id)).w_full().px(f::inset()).child(row().w_full().py(12.0).pl(f::text_x() - f::inset()).pr(12.0).gap(12.0).center_y().child(words).child(acts))
        })
        .collect()
}

/// A row's height here, as the list's.
fn line_height() -> f32 {
    crate::parts::rows::column::row_height(inbox_core::Density::Roomy, f::phone())
}

/// A row set as the list's are: who, then the subject and how it starts, and what it ends with;
/// on a phone's width two lines.
fn line_row(r: El, who: El, subject: String, preview: String, preview_color: rune::Color, ink: rune::Color, end: El) -> El {
    let row_text = crate::parts::rows::column::ROW_TEXT;
    let subject = text(subject).font(row_text).color(ink).truncate().shrink();
    let preview = text(preview).font(row_text).color(preview_color).truncate().grow(1.0).shrink().min_w(0.0);
    let r = r
        .w_full()
        .h(line_height())
        .pl(f::text_x() - f::inset())
        .pr(f::end() - f::inset())
        .radius(8.0)
        .center_y()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer);
    if f::phone() {
        let top = row().w_full().gap(10.0).center_y().child(who.truncate().grow(1.0).shrink().min_w(0.0)).child(end);
        return r.child(col().grow(1.0).min_w(0.0).gap(1.0).child(top).child(row().w_full().gap(8.0).child(subject).child(preview)).a11y_hidden());
    }
    r.child(row().w(f::sender()).min_w(f::sender()).child(who.truncate().shrink().min_w(0.0)).a11y_hidden())
        .child(el().w(24.0))
        .child(row().grow(1.0).min_w(0.0).gap(14.0).clip_rounded(0.0).child(subject).child(preview).a11y_hidden())
        .child(el().w(16.0))
        .child(end.a11y_hidden())
}

/// The Drafts mailbox: every draft, the app's own and the server's (DraftRows), newest first,
/// each saying to whom, its subject and how it starts; a press opens it where it belongs, and
/// the app's own can be deleted (Undo brings it back). Messages that may not have gone lead.
pub fn drafts_list(s: &App, k: &Kit) -> El {
    let mail = &s.mail;
    let i = theme::ink(k.dark);
    let mut body = col().key("draft-rows").role("listbox").label("Drafts").w_full().pt(4.0).pb(64.0);
    let unsure = sending_rows(s, k, false);
    let rows_shown = unsure.len();
    if !unsure.is_empty() {
        body = body.child(row().key("unsure-heading").h(34.0).pl(f::text_x()).items_end().pb(6.0).child(text("Not sure these were sent").font(ty::HEADING).color(i.muted))).children(unsure).child(el().h(12.0));
    }
    let rows = mail.draft_rows();
    if rows.is_empty() && mail.sending().iter().all(|o| matches!(o.state, crate::mail::SendingState::Holding | crate::mail::SendingState::Waiting | crate::mail::SendingState::Scheduled)) {
        // Said once, where every empty mailbox says it.
        if rows_shown == 0 {
            let line = text("No drafts.").font(ty::UI).color(i.faint).role("status").label("No drafts.");
            return col().key("drafts-layer").transition(rune::Transition::none()).instant_changes().absolute(0.0, 0.0).w_full().h_full().fill(i.page).center().pb(80.0).child(line);
        }
    }
    for (n, d) in rows.iter().enumerate() {
        let to = if d.to.is_empty() { "No recipients yet".to_owned() } else { format!("To {}", d.to.join(", ")) };
        let subject = crate::words::subject(&d.subject);
        let failure = mail.draft_failure(&d.id).map(str::to_owned);
        let twin = s.composer.outbox.twin_mark(&d.id);
        let mark = match &failure {
            Some(_) => text("Not sent").font(weight(ty::META, 560.0)).color(k.c.danger.fg),
            None if d.went => text(crate::words::DRAFT_ROW_WENT).font(weight(ty::META, 560.0)).color(k.c.danger.fg),
            None if let Some(label) = twin => text(label).font(weight(ty::META, 560.0)).color(i.muted),
            None if !d.local => text("On the server").font(ty::META).color(i.faint),
            None => text(crate::words::draft_row_mark(d.local && !d.on_server, &mail.clock().list_date(d.date))).font(ty::META).color(i.muted),
        };
        let (preview, preview_color) = match &failure {
            Some(why) => (why.clone(), k.c.danger.fg),
            None => (d.preview.clone(), i.faint),
        };
        let spoken = {
            let mut parts = vec![format!("Draft, {to}"), subject.clone()];
            if let Some(why) = &failure {
                parts.push(format!("Not sent: {why}"));
            } else if d.went {
                parts.push(crate::words::DRAFT_ROW_WENT.to_owned());
            } else if let Some(label) = twin {
                parts.push(label.to_owned());
            } else if d.local && !d.on_server && !cfg!(target_arch = "wasm32") {
                parts.push(concat!("on ", mac!()).to_owned());
            }
            parts.join(", ")
        };
        let who = text(to).font(weight(crate::parts::rows::column::ROW_TEXT, crate::parts::rows::column::SENDER_READ)).color(if d.to.is_empty() { i.muted } else { i.text });
        let here = n == mail.draft_at();
        let mut r = row()
            .key(format!("draft-{}", d.id))
            .role("option")
            .label(spoken)
            .hover_group()
            .on_press_tx(move |s: &mut App, tx: &mut Tx| s.send(Event::OpenDraftRow(n), tx));
        // Under a finger there's no hover to see it by: Discard is in the draft.
        let delete = d.local && !f::touch();
        let end = if delete { mark.group_opacity(1.0, 0.0) } else { mark };
        r = line_row(r, who, subject, preview, preview_color, i.text, end);
        if delete {
            let del = row()
                .key(format!("delete-draft-{n}"))
                .role("button")
                .label("Delete draft")
                .help(tooltip::unless_touch("Delete draft".to_owned()))
                .size(28.0, 28.0)
                .center()
                .radius(7.0)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(icon(&icons::TRASH, 15.0).color(i.muted).a11y_hidden())
                .on_press_tx(move |s: &mut App, tx: &mut Tx| s.send(Event::DeleteDraftRow(n), tx))
                .pin(None, Some((line_height() - 28.0) / 2.0), Some(f::end() - f::inset() - 6.0), None)
                .group_opacity(0.0, 1.0);
            r = r.child(k.interactive(del));
        }
        if here {
            r = r.fill(i.selected).focus_selected(true);
        }
        body = body.child(col().key(format!("draft-row-{n}")).w_full().px(f::inset()).child(k.interactive(r)).on_visible(move |s: &mut App, on, tx: &mut Tx| {
            s.mail.line_seen(n, on);
            tx.live_only();
        }));
    }
    let scroll = col().key("drafts-scroll").w_full().h_full().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).items_center().child(body);
    col().key("drafts-layer").transition(rune::Transition::none()).instant_changes().absolute(0.0, 0.0).w_full().h_full().fill(i.page).child(k.scroll_bar(scroll))
}

/// The Scheduled place: each message waiting for its time, soonest first, saying to whom, when it
/// goes, its subject and how it starts. Return or a press opens it (Edit, Send now, Cancel).
pub fn scheduled_list(s: &App, k: &Kit) -> El {
    let mail = &s.mail;
    let i = theme::ink(k.dark);
    let mut body = col().key("sched-rows").role("listbox").label(crate::words::SCHEDULED).w_full().pt(4.0).pb(64.0);
    let at = mail.sched_at();
    for (n, o) in mail.scheduled().into_iter().enumerate() {
        let to = if o.to.is_empty() { "No recipients".to_owned() } else { format!("To {}", o.to) };
        let subject = crate::words::subject(&o.subject);
        let when = o.at_ms.map(|t| crate::words::goes_at(mail.clock(), t)).unwrap_or_default();
        let preview = s.composer.outbox.outgoing.iter().find(|x| x.id == o.id).map(|x| x.draft.fields.body.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        let mut r = row()
            .key(format!("sched-{}", o.id))
            .role("option")
            .label(format!("{subject}, {when}"))
            .on_press_tx(move |s: &mut App, tx: &mut Tx| s.send(Event::OpenScheduled(n), tx));
        r = line_row(r, text(to).font(weight(crate::parts::rows::column::ROW_TEXT, crate::parts::rows::column::SENDER_READ)).color(i.text), subject.clone(), preview, i.faint, i.text, text(when.clone()).key("goes").font(ty::META).color(i.muted));
        if n == at {
            r = r.fill(i.selected).focus_selected(true);
        }
        body = body.child(col().key(format!("sched-row-{n}")).w_full().px(f::inset()).child(k.interactive(r)).on_visible(move |s: &mut App, on, tx: &mut Tx| {
            s.mail.line_seen(n, on);
            tx.live_only();
        }));
    }
    let scroll = col().key("sched-scroll").w_full().h_full().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).items_center().child(body);
    col().key("sched-layer").transition(rune::Transition::none()).instant_changes().absolute(0.0, 0.0).w_full().h_full().fill(i.page).child(k.scroll_bar(scroll))
}

/// The scheduled message under the Scheduled place's cursor.
pub fn sched_cursor(s: &App) -> Option<&crate::compose::Outgoing> {
    let id = s.mail.scheduled().get(s.mail.sched_at())?.id;
    s.composer.outbox.outgoing.iter().find(|o| o.id == id)
}

/// "More": every action on the conversation in a menu, Reply all, Forward, Label and Move
/// included, as a right-click on its row offers them.
pub fn more_button(k: &Kit, key: inbox_api::Key) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(MORE_KEY)
        .role("button")
        .label("More actions")
        .help(tooltip::unless_touch("More".to_owned()))
        .size(f::target(), f::target())
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
        .child(icon(&icons::MORE, 16.0).color(i.muted).a11y_hidden())
        .on_press_tx(move |s: &mut App, tx: &mut Tx| {
            list::open_menu::<App>(&s.mail, &key, MORE_KEY.into(), tx);
        });
    k.interactive(theme::craft::press(theme::craft::key(b, k.dark)))
}

/// A problem with the mail coming in that lasts: an account's, or the Mac being offline.
#[derive(Clone, Debug, PartialEq)]
pub struct Trouble {
    /// The account's id; None: the Mac is offline (every account).
    pub account: Option<String>,
    /// In its line's words (`parts::accounts::trouble_words`), the account named where there
    /// are several: what's wrong, since when.
    pub words: String,
    /// Only the person can fix it (signing in again, a certificate): the stronger tone.
    pub needs: bool,
    /// What its notice's button does: Try again, or Sign in again (none offline).
    pub action: crate::mail::UndoRef,
    /// Which problem it is, so a different one of the same account (not syncing, then signing
    /// in) is said again while the same one going on isn't.
    pub what: String,
}

/// Every lasting problem with the mail coming in, each said once as a notice as it starts
/// (`app::tend_troubles`) and on its account's own line while it lasts: the drawer's foot, the
/// right column's foot (`aside`), Settings; over a list with mail in it, once it has lasted
/// (`stopped_strip`). Plainly offline, nothing failing yet, is one, without an
/// account.
pub fn troubles(mail: &crate::mail::Mail) -> Vec<Trouble> {
    let dir = mail.directory();
    let own: Vec<&inbox_api::Account> = dir.accounts.iter().filter(|a| a.info.kind != "synthetic").collect();
    let mut out = Vec::new();
    for a in own.iter().filter(|a| !crate::words::only_sending(a.trouble.as_ref())) {
        let Some((words, needs)) = crate::parts::accounts::trouble_words(mail, a) else { continue };
        // What only the person can fix names its account even where there is one: a notice says it
        // far from any name ("Needs to be signed in again." of what?).
        let words = match words.as_str() {
            "Needs to be signed in again." => crate::words::cant_sign_in(&a.info.name),
            _ if own.len() > 1 || needs => format!("{}: {words}", a.info.name),
            _ => words,
        };
        let sign_in = needs && crate::parts::accounts::sign_in_refused(a) || a.trouble.is_some_and(|t| t.kind == inbox_api::TroubleKind::SignIn);
        let id = a.info.id.clone();
        let action = if sign_in && !crate::words::password_is_fine(a.trouble.as_ref()) { crate::mail::UndoRef::SignIn(id.clone()) } else { crate::mail::UndoRef::Retry(id.clone()) };
        let what = format!("{:?} {needs} {sign_in}", a.trouble.map(|t| t.kind));
        out.push(Trouble { account: Some(id), words, needs, action, what });
    }
    // (The computer's own network: an account's path reads offline too while only its server
    // doesn't answer.)
    if out.is_empty() && !own.is_empty() && dir.offline() {
        out.push(Trouble { account: None, words: crate::words::OFFLINE_LINE.to_owned(), needs: false, action: crate::mail::UndoRef::None, what: "offline".to_owned() });
    }
    out
}

/// How long a problem that may put itself right lasts before the folders' glyph shows it.
pub const LASTS_MS: i64 = 2 * 60_000;

/// The one problem the folders' glyph points to while the sidebar isn't on screen: what only the
/// person can put right at once, any other once it has lasted. Its words, and whether it needs them.
/// None while the whole computer is offline: the dot asks for something to be done.
pub fn lasting(mail: &crate::mail::Mail) -> Option<(String, bool)> {
    if mail.away() {
        return None;
    }
    let now = mail.clock().now_ms;
    let lasts = |t: &Trouble| {
        let since = t.account.as_deref().and_then(|id| mail.directory().account(id)).and_then(|a| a.trouble).map(|t| t.since_ms);
        since.is_none_or(|ms| now - ms >= LASTS_MS)
    };
    let all = troubles(mail);
    all.iter().find(|t| t.needs).or_else(|| all.iter().find(|t| lasts(t))).map(|t| (t.words.clone(), t.needs))
}

/// The dot on the folders' glyph for a lasting problem, at its top right: red where only the
/// person can fix it, amber otherwise. `target` is the button's side, `glyph` the glyph's.
pub fn trouble_dot(k: &Kit, needs: bool, target: f32, glyph: f32) -> El {
    let at = (target + glyph) / 2.0;
    el().key("folders-trouble").absolute(at - 3.0, target - at - 3.0).size(6.0, 6.0).radius(3.0).fill(if needs { k.c.danger.icon } else { k.c.warning.icon }).a11y_hidden()
}

/// The selection's filing button: "Label…" (L) while every pick is a Gmail conversation,
/// else "Move to…" (V), the word both kinds share (round 18: a folder is never "labeled"; picks
/// in several accounts are declined in the menu, 7W1).
fn file_button(mail: &crate::mail::Mail, k: &Kit) -> El {
    let dir = mail.directory();
    let folders = if mail.picking_everything() {
        match dir.account_of(&mail.route().scope) {
            Some(a) => crate::mail::dir::folders(a),
            None => dir.accounts.iter().any(crate::mail::dir::folders),
        }
    } else {
        mail.picked().iter().any(|p| dir.folders(&p.account))
    };
    if folders {
        glyph_button(k, "pick-move", &glyphs::FOLDER, &format!("{}…", crate::words::MOVE_TO), &["V"], false, Event::CommandsWith("Move to ".into())).help_above()
    } else {
        glyph_button(k, "pick-label", &icons::TAG, &format!("{}…", crate::words::LABEL), &["L"], false, Event::CommandsWith("Label as ".into())).help_above()
    }
}

/// With conversations picked: how many, what to do with all of them, the rest of the mailbox
/// when more than are loaded, and Clear, in one line for the floating bar at the list's foot
/// (dock.rs). It stood under the band, the list's width, pushing the rows down (Ryan,
/// 2026-12-02: "move this down to our floating bar on the bottom").
pub fn selection_bar(s: &App, k: &Kit) -> Option<El> {
    let mail = &s.mail;
    // The attachment browser takes the list's place: its picks are not the person's there.
    if !mail.picking() || mail.browsing() {
        return None;
    }
    let i = theme::ink(k.dark);
    let n = mail.picked_count();
    let count = if mail.picking_everything() { format!("All {} selected", crate::mail::dir::grouped(n)) } else { format!("{} selected", crate::mail::dir::grouped(n)) };
    let any = |f: fn(&inbox_api::Summary) -> bool| mail.picked().iter().filter_map(|k| mail.summary(k)).any(f);
    let all_starred = !any(|s| !s.facts.starred);
    let all_read = !mail.picks_unread();
    // In Trash and Spam, what's done there.
    let held = |key: &inbox_api::Key| mail.in_trash(key) || mail.in_spam(key);
    let can = |f: fn(&crate::mail::dir::Rights) -> bool| mail.picked().iter().any(|key| !held(key) || f(&mail.rights(key)));
    let can_remind = mail.picked().iter().any(|key| !held(key) && mail.can_remind(key));
    let n_str = crate::mail::dir::grouped(n);
    let actions = row()
        .key("pick-actions")
        .gap(6.0)
        .center_y()
        .children(can(|r| r.archive).then(|| glyph_button(k, "pick-archive", &icons::ARCHIVE, &format!("{}: {n_str}", crate::words::ARCHIVE), &["E"], false, Event::Archive).help_above().transition(super::dock::fade())))
        .children(can_remind.then(|| glyph_button(k, "pick-remind", &icons::CLOCK, &format!("{}…", crate::words::REMIND), &["H"], false, Event::CommandsWith(crate::mail::commands::REMIND_VERB.into())).help_above().transition(super::dock::fade())))
        .children(can(|r| r.trash).then(|| glyph_button(k, "pick-delete", &icons::TRASH, &format!("Delete {n_str}"), &["#"], false, Event::Delete).help_above().transition(super::dock::fade())))
        .child(glyph_button(k, "pick-star", if all_starred { &glyphs::STAR_FILLED } else { &glyphs::STAR }, if all_starred { "Remove star" } else { "Star" }, &["S"], false, Event::ToggleStar).help_above())
        .child(glyph_button(k, "pick-read", if all_read { &icons::ENVELOPE } else { &icons::ENVELOPE_OPEN }, if all_read { "Mark as unread" } else { "Mark as read" }, &["U"], false, Event::ToggleRead).help_above())
        .child(file_button(mail, k));
    let mut line = row()
        .key("selection-line")
        .role("toolbar")
        // Named for what it is; the count inside it is its status, said once (80).
        .label("Selection")
        .gap(8.0)
        .center_y()
        .transition(super::dock::fade())
        .child(text(count).key("pick-count").font(rune::TextStyle { features: "'tnum' 1", ..weight(ty::UI, 560.0) }).color(i.text).pl(10.0).pr(4.0).role("status"))
        .child(actions);
    if let Some(words) = mail.more_to_pick_words() {
        line = line.child(small_button(k, "pick-everything".into(), &words, Event::PickEverything).transition(super::dock::fade()));
    }
    Some(line.child(small_button(k, "pick-clear".into(), "Clear", Event::ClearPicks)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::{FoundRow, Req};
    use crate::parts::rows::RowState;

    struct TestHost {
        mail: Mail,
    }

    impl TestHost {
        fn with_search(hits: Vec<inbox_api::SearchHit>, entities: Vec<inbox_api::EntityHit>, ranked: bool, top: usize) -> Self {
            let mut mail = Mail::new(
                inbox_core::Settings::default(),
                inbox_core::LocalClock::new(1_700_000_000_000, 0),
                &std::collections::HashMap::new(),
            );
            let _ = mail.step(Event::FindWith("invoice".to_owned()), 1.0);
            let total = hits.len();
            let page = inbox_api::SearchPage {
                revision: 1,
                top,
                hits,
                total,
                more: false,
                next: None,
                indexing: 0,
                changed: false,
                rejected: Vec::new(),
                entities,
                ranked,
            };
            let _ = mail.answer(
                Req::SearchMail {
                    text: "invoice".to_owned(),
                    scope: "@live".to_owned(),
                    after: None,
                },
                Ok(inbox_api::Answer::SearchPage(page)),
                2.0,
            );
            Self { mail }
        }
    }

    impl Host for TestHost {
        fn mail(&self) -> &Mail { &self.mail }
        fn send(&mut self, event: Event, _tx: &mut Tx) { let _ = self.mail.step(event, 3.0); }
        fn send_quiet(&mut self, event: Event) { let _ = self.mail.step(event, 3.0); }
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

    fn make_hit(id: &str, subject: &str, sender: &str, date: i64) -> inbox_api::SearchHit {
        inbox_api::SearchHit {
            row: inbox_api::Summary {
                key: inbox_api::Key::new("acct", id),
                facts: inbox_api::Card {
                    account: "acct".into(),
                    id: id.to_owned(),
                    subject: subject.to_owned(),
                    sender: sender.to_owned(),
                    sender_address: Some(format!("{}@example.com", sender.to_ascii_lowercase())),
                    preview: format!("Preview for {subject}"),
                    date,
                    messages: 1,
                    unread: false,
                    unread_count: 0,
                    starred: false,
                    attachment: false,
                    draft: false,
                    invite: false,
                    team: false,
                    category: String::new(),
                    basis: String::new(),
                    arrived_at: None,
                },
                participants: sender.to_owned(),
                people: Vec::new(),
                lead: sender.to_owned(),
                mailboxes: vec!["inbox".into()],
                fresh: false,
                impostor: None,
                warning: None,
                signin: None,
                pinned: false,
                watched: false,
                reply_all: false,
                triage: None,
            },
            matches: Default::default(),
            server: false,
        }
    }

    fn search_test_view(s: &TestHost, cx: &mut rune::Cx<TestHost>) -> El {
        let settings = s.mail.settings();
        let look = theme::begin(cx, false, &settings.theme, settings.accent, s.mail.clock());
        let k = theme::kit(look);
        let field = el().key(FIND_KEY).grow(1.0).h(22.0);
        col().key("root").w_full().h_full().child(find_results_with(s, &k, field, None, None))
    }

    #[test]
    fn search_renders_emails_only_with_zero_people_and_zero_best_matches_heading() {
        let hits = vec![
            make_hit("t-0", "Invoice #1042", "Alice", 1_700_000_000_000),
            make_hit("t-1", "Invoice #1043", "Bob", 1_699_900_000_000),
        ];
        let entities = vec![inbox_api::EntityHit {
            kind: inbox_api::EntityKind::Person,
            name: "Alice".to_owned(),
            address: "alice@example.com".to_owned(),
            conversations: 3,
            ranges: vec![(0, 5)],
            written: true,
            last_ms: 1_700_000_000_000,
        }];
        let host = TestHost::with_search(hits, entities, true, 1);

        // Zero People entities and flat Hit-only rows (no "Best matches" or "Top results").
        assert!(host.mail.find_entities().is_empty());
        assert_eq!(host.mail.found_rows(), vec![FoundRow::Hit(0), FoundRow::Hit(1)]);

        let mut rt = rune::Runtime::new(host, search_test_view, (900.0, 700.0), rune::Env::new(true, 1.0));
        rt.frame(0.1);
        rt.frame(0.1);
        let tree = rt.elements();

        assert!(!tree.iter().any(|n| n.path.contains("people-heading") || n.path.contains("find-people") || n.path.contains("entity-")));
        assert!(!tree.iter().any(|n| n.path.contains("find-heading-")));
        assert!(!tree.iter().any(|n| matches!(n.text.as_deref(), Some("People" | "Best matches" | "Top results"))));
        assert!(tree.iter().any(|n| n.path.ends_with("/acct:t-0")));
        assert!(tree.iter().any(|n| n.path.ends_with("/acct:t-1")));

        // Keyboard navigation moves directly over email rows with zero phantom People offset.
        let item0 = Item::Thread(inbox_api::Key::new("acct", "t-0"));
        let item1 = Item::Thread(inbox_api::Key::new("acct", "t-1"));
        let _ = rt.state.mail.step(Event::FindToResults, 4.0);
        assert_eq!(rt.state.mail.cursor(), Some(item0.clone()));
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Focused);

        let _ = rt.state.mail.step(Event::Move(1), 5.0);
        assert_eq!(rt.state.mail.cursor(), Some(item1.clone()));
        assert_eq!(list::state_of(&rt.state.mail, Some(&item1)), RowState::Focused);

        let _ = rt.state.mail.step(Event::Move(-1), 6.0);
        assert_eq!(rt.state.mail.cursor(), Some(item0.clone()));

        // Moving up from the first email returns cleanly to the search field with no stuck row.
        let _ = rt.state.mail.step(Event::Move(-1), 7.0);
        assert!(rt.state.mail.typing_search());
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Rest);
    }

    #[test]
    fn search_hover_clears_when_pointer_moves_below_last_row_above_first_or_outside() {
        let hits = vec![make_hit("t-only", "Solo invoice", "Alice", 1_700_000_000_000)];
        let item0 = Item::Thread(inbox_api::Key::new("acct", "t-only"));
        let host = TestHost::with_search(hits, Vec::new(), true, 0);

        let mut rt = rune::Runtime::new(host, search_test_view, (900.0, 700.0), rune::Env::new(true, 1.0));
        rt.frame(0.1);
        rt.frame(0.1);

        let row_rect = rt
            .elements()
            .into_iter()
            .find(|n| n.path.ends_with("/acct:t-only"))
            .expect("single search result row should be rendered")
            .rect;
        let cx = row_rect[0] + row_rect[2] * 0.5;
        let row_mid_y = row_rect[1] + row_rect[3] * 0.5;
        let row_bottom = row_rect[1] + row_rect[3];

        // Initially nothing is hovered.
        assert!(!rt.state.mail.pointed());
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Rest);

        // Hovering the single email row highlights ONLY that row.
        rt.pointer_move(cx, row_mid_y);
        rt.frame(0.0);
        assert!(rt.state.mail.pointed());
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Focused);

        // Hovering way below the single email row (empty whitespace inside the scroll pane)
        // immediately clears hover so the last row never stays stuck highlighted.
        rt.pointer_move(cx, row_bottom + 180.0);
        rt.frame(0.0);
        assert!(!rt.state.mail.pointed());
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Rest);

        // Hover back on the row, then move just 2pt below its bottom edge -> clears immediately.
        rt.pointer_move(cx, row_mid_y);
        rt.frame(0.0);
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Focused);

        rt.pointer_move(cx, row_bottom + 2.0);
        rt.frame(0.0);
        assert!(!rt.state.mail.pointed());
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Rest);

        // Hover back on the row, then move above the first row (into the search bar) -> clears.
        rt.pointer_move(cx, row_mid_y);
        rt.frame(0.0);
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Focused);

        rt.pointer_move(cx, (row_rect[1] - 12.0).max(4.0));
        rt.frame(0.0);
        assert!(!rt.state.mail.pointed());
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Rest);

        // Hover back on the row, then leave the window -> clears.
        rt.pointer_move(cx, row_mid_y);
        rt.frame(0.0);
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Focused);

        rt.pointer_leave();
        rt.frame(0.0);
        assert!(!rt.state.mail.pointed());
        assert_eq!(list::state_of(&rt.state.mail, Some(&item0)), RowState::Rest);
    }
}

