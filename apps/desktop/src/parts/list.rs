//! The message list: the engine's list as virtual rows, so only the rows near the viewport are
//! built, each kept by a `memo` until its conversation or its place under the cursor changes.
//! Rows the engine hasn't sent yet hold their place at the row's height; the list reports the
//! rows on screen so the next page is asked for before they're reached. The viewport spans its
//! pane; the rows centre themselves.

use std::borrow::Cow;

use inbox_core::{MailScope, views::Scope};
use inbox_api::Row;
use crate::words as w;
use rune::{El, GrowthSpec, ScrollSpec, col, memo};
use rune_kit::Kit;

use crate::host::Host;
use crate::layout::Layout;
use crate::mail::{Event, Item, Mail, Overlay, row_item};
use crate::parts::notice;
use crate::parts::rows::{RowLook, RowState, column, needs_row, placeholder, sender_row, split_row};
use crate::theme::{self, frame};

/// The list element's key.
pub const KEY: &str = "message-list";
/// The rows' stack; each row is keyed by its item under it (`message-rows/work:t0042`).
pub const ROWS_KEY: &str = "message-rows";

/// The rows' element key: one per density and text size. Rune keeps a row's measured height by
/// its key until the row is in view again, so rows measured at one density stayed that tall
/// offscreen after going back (Density changed and back left the list 22 pt taller); a new key
/// starts the heights afresh.
pub fn rows_key(mail: &Mail) -> String {
    // Two-line mailbox lists have a distinct row height from single-line lists (e.g. Search), and
    // turning Lines between emails on/off switches between tuned and original row heights.
    let two_line = if needs_you(mail) { "-needs" } else if mail.two_line_list() { "-split" } else { "" };
    let lines = if mail.settings().list_dividers { "-lines" } else { "-plain" };
    format!("{ROWS_KEY}-{:?}-{:?}{two_line}{lines}", mail.view().density, mail.settings().text_size)
}
/// The row that stands in for an emptied list.
const EMPTY_KEY: &str = "empty";

/// The list on screen is Needs you, with the engine sorting Home (without it the tab is only a
/// name, and its rows are any inbox's). A search's results aren't. Left for a place still on its
/// way it still is: its rows keep their height and buttons until the new ones take their place.
pub fn needs_you(mail: &Mail) -> bool {
    mail.settings().ai_home_sorting && mail.splits_on_screen() && mail.finder().is_none() && mail.list().active_tab == Some(inbox_core::views::HOME_NEEDS_YOU)
}

/// How the list's rows look.
pub fn look(mail: &Mail) -> RowLook {
    crate::parts::rows::set_list_dividers(mail.settings().list_dividers);
    let view = mail.view();
    let layout = Layout::of(mail);
    let scope = match view.spec.scope {
        Scope::Inbox => MailScope::Inboxes,
        Scope::Navigator => mail.band_scope().clone(),
    };
    // A single account's mailbox needs no marks.
    let one = mail.directory().account_of(&scope).is_some();
    let marks = !one && mail.directory().accounts.len() > 1;
    // Two lines a row on a phone's width.
    let narrow = frame::phone();
    // Hide circular sender avatars inside Receipts & Records (`@bucket:records`) for clean
    // text-only ledger rows; keep them enabled in Inbox, Newsletters, Everything Else, Search, etc.
    // Read `band_scope()` (the list currently on screen) so switching places never flips avatars
    // onto stale outgoing rows before the incoming place's page lands.
    let avatars = !(crate::mail::receipts_view::is_records_scope(mail.band_scope()) && mail.finder().is_none());
    RowLook { layout, density: view.density, template: view.spec.template, marks, headings: true, narrow, split: mail.two_line_list(), needs: needs_you(mail), avatars }
}

pub fn state_of(mail: &Mail, item: Option<&Item>) -> RowState {
    // The open conversation left the list elsewhere: the row that took its place is the cursor.
    // The cursor shows once the keys have moved it, or while rows are picked: a list just
    // opened, or come back to by the pointer, has no row filled (Ryan, 2026-12-02: "we don't
    // want select by default"), and Escape puts it away again (Mail::back).
    let under = item.is_some() && (mail.cursor().as_ref() == item || mail.gap() == item) && (mail.cursor_shown() || mail.picking());
    // While the search field has the keys, the results' cursor shows where Down will go, not
    // that the keys are on it.
    // A picked row has the calm fill (and a check where its dot was); the cursor's keeps its own.
    let picked = match item {
        Some(Item::Thread(k)) => mail.is_picked(k),
        Some(Item::Sender(id)) => mail.sender_picked(id),
        _ => false,
    };
    match (under, mail.list_focused() && *mail.overlay() == Overlay::None && (!mail.typing_search() || mail.pointed())) {
        (false, _) if picked => RowState::Selected,
        (false, _) => RowState::Rest,
        (true, true) => RowState::Focused,
        (true, false) => RowState::Selected,
    }
}

/// From Newsletters to what the person reads of them, at the end of the list's first heading's line
/// and held there with it.
fn newsletters_read<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
    if mail.finder().is_some() || mail.directory().none() || mail.list().is_empty() {
        return None;
    }
    if !mail.at_newsletters() {
        return None;
    }
    let count = mail.reading_unopened();
    let words = if count > 0 { format!("{} you don't open", crate::mail::dir::grouped(count)) } else { "What you read".to_owned() };
    let i = theme::ink(k.dark);
    let btn = k.interactive(theme::craft::press(
        rune::row()
            .key("newsletters-read")
            .role("button")
            .label(words.clone())
            .h(28.0)
            .px(8.0)
            .mr(-8.0)
            .mb(-3.0)
            .gap(5.0)
            .center_y()
            .radius(6.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(rune::text(words).font(theme::ty::META).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press_tx(|s: &mut S, tx: &mut rune::Tx| s.send(Event::Reading(crate::mail::reading::Act::Open), tx)),
    ));
    // Its last letter over the rows' times.
    let trail_pad = (frame::end() - 10.0).max(6.0);
    Some(
        rune::row()
            .key("newsletters-read-bar")
            .pin(None, Some(0.0), Some(10.0), None)
            .h(HELD_HEIGHT)
            .pt(HELD_CROWN)
            .pb(6.0)
            .pl(12.0)
            .pr(trail_pad)
            .items_end()
            .fill(i.page)
            .transition(rune::Transition::none())
            .child(btn),
    )
}

/// Returns `true` when row `i` is immediately followed within the same group by another visible
/// content row (not a heading, hidden marker, or group end) that is completely at rest (neither
/// hovered, focused, selected, picked, nor open beside the list in Split view).
fn next_content_at_rest(mail: &Mail, i: usize) -> bool {
    let list = mail.list();
    let total = list.published_end().min(list.total());
    let mut j = i + 1;
    while j < total {
        let Some(entry) = list.row(j) else { return false };
        match entry {
            Row::Stack(st) if st.id == "newsletters" => {
                j += 1;
                continue;
            }
            Row::Heading { .. } if list.bare_heading(j) => {
                j += 1;
                continue;
            }
            Row::Heading { .. } => return false,
            other => {
                let next_item = row_item(other);
                if state_of(mail, next_item.as_ref()) != RowState::Rest {
                    return false;
                }
                if let Row::Thread(t) | Row::Member { row: t, .. } = other
                    && mail.split_key() == Some(&t.key)
                {
                    return false;
                }
                return true;
            }
        }
    }
    false
}

fn build_row<S: Host>(k: &Kit, s: &S, i: usize, look: RowLook) -> El {
    let mail = s.mail();
    crate::parts::rows::set_list_dividers(mail.settings().list_dividers);
    let list = mail.list();
    let estimate = estimate(look);
    if i >= list.total() {
        return col();
    }
    // A gap (rows not held or buffered off-screen past published_end) stands at a row's height.
    let Some(entry) = (i < list.published_end()).then(|| list.row(i)).flatten() else { return placeholder(estimate) };
    let item = row_item(entry);
    let state = state_of(mail, item.as_ref());
    let key = list.vkey(i).to_owned();
    let pressed = item.clone();
    column::set_keys_driving(mail.keys_driving());
    // Sent sets its rows differently ("To …", no unread): its rows aren't the inbox's.
    // The frame's own measures change with the width (a narrow window's edges and columns).
    // Two-line `split_row` rows do not depend on 1-line `sender()` or `text_x()`, so omitting
    // those avoids rebuilding every visible row on each frame of a smooth sidebar glide.
    let frame_sig = if look.split {
        (frame::inset().to_bits(), frame::end().to_bits())
    } else {
        (frame::text_x().to_bits(), column::sender_width().to_bits())
    };
    // How rows leave, and what loops in them, follows Reduce Motion: switching it draws them again.
    let dividers_on = mail.settings().list_dividers;
    let div_px = frame::pixel_scale().to_bits();
    let style = (theme::look(), mail.keys_driving(), mail.in_sent(), frame_sig.0, frame_sig.1, crate::shell::turn::reduced(), dividers_on, div_px);
    let current_beside = matches!(entry, Row::Thread(t) | Row::Member { row: t, .. } if mail.split_key() == Some(&t.key));
    let bottom_divider = dividers_on && state == RowState::Rest && !current_beside && next_content_at_rest(mail, i);
    crate::parts::rows::set_bottom_divider(bottom_divider);
    let row = match entry {
        Row::Heading { .. } if list.bare_heading(i) => {
            crate::parts::rows::set_bottom_divider(false);
            return col().h(0.0).a11y_hidden();
        }
        Row::Heading { label, count, .. } => {
            crate::parts::rows::set_bottom_divider(false);
            let first = i == 0 && !list.keeps_air(&key);
            let _ = count;
            // It slots back in with the rows after a conversation closes (shell/turn.rs slot).
            let heading = memo(key, (label, first, look.density, look.avatars, style), || column::header_row_aligned(k, label, first, look.density, look.avatars).transition(heading_out()));
            let heading = crate::shell::turn::slot(heading, None, i, first_in_sight(mail));
            if inbox_html_rune::touch() {
                return heading;
            }
            return heading.on_pointer_move_local(leave_rows::<S>);
        }
        Row::Thread(t) | Row::Member { row: t, .. } => {
            let facts = (t.facts.unread, t.facts.starred, t.facts.messages, t.facts.date, t.fresh, t.facts.preview.len(), mail.has_draft(&t.key), (t.facts.draft, t.facts.unread_count, t.facts.attachment, mail.is_picked(&t.key)), (mail.sending_in(&t.key), mail.back_at(&t.key), column::hold_words(mail, &t.key)));
            // (With the warning: it goes once the person has written back.)
            let draft = (mail.has_draft(&t.key), t.warning.is_some(), mail.came_when_sorted(&t.key));
            // An open bundle's conversations sit a step in under its row (Newsletters isn't
            // bundled: its rows are the list's own).
            let inside = matches!(entry, Row::Member { stack, .. } if *stack != "newsletters");
            // The one-line row's room, in steps (whether its preview fits: appearance 61).
            let room = (column::one_line_room_for(look.avatars) / 24.0).round() as i32;
            // While picking, filled rows beside each other (picked, or the cursor's) are one band
            // (column::set_joined). Not without picks: the cursor's row alone stays a pill.
            let joined = if mail.picking() {
                let cursor = mail.cursor();
                let filled = |k: &inbox_api::Key| mail.is_picked(k) || matches!(&cursor, Some(Item::Thread(c)) if c == k);
                if filled(&t.key) {
                    let joins = |j: Option<usize>| {
                        j.and_then(|j| list.row(j)).is_some_and(|r| matches!(r, Row::Thread(n) | Row::Member { row: n, .. } if filled(&n.key) && (mail.is_picked(&n.key) || mail.is_picked(&t.key))))
                    };
                    (joins(i.checked_sub(1)), joins(Some(i + 1)))
                } else {
                    (false, false)
                }
            } else {
                (false, false)
            };
            column::set_joined(joined.0, joined.1);
            // Under its sender for a day still to come: the row says which.
            let ahead = inside.then(|| mail.list().under_sender(&t.key)).flatten().and_then(|s| s.members.iter().take_while(|m| m.ahead.is_some()).find(|m| m.key == t.key)?.ahead.as_ref()).map(|c| sender_row::day_words(c.when, mail.clock()));
            split_row::set_ahead(ahead.clone());
            // A fresh sign-in's action on the row, and its spoken words (parts/signin.rs).
            let signin = mail.signin_row_state(&t.key);
            // Per-row AI triage fingerprint & pill tier so only updated rows rebuild when triage
            // lands or an ephemeral code/magic link expires; `state` in the memo key below ensures
            // hover/keyboard-selection (`J`/`K`) pill reveal never serves stale hidden/visible UI.
            let triage = (crate::parts::rows::action_pill::stamp(t), crate::parts::rows::action_pill::gate(mail, t), crate::parts::rows::action_pill::tier(look));
            let faces_rev = crate::mail::faces::revision();
            let arriving = crate::shell::turn::is_arriving(&key);
            let r = if look.needs {
                // The day a deadline is read on, and whether its conversation reads beside the list.
                let beside = mail.split_key() == Some(&t.key);
                let state = if beside && state == RowState::Rest { RowState::Selected } else { state };
                let step = (split_row::pane_width() / 24.0).round() as i32;
                memo(key, (facts, state, look, style, draft, mail.directory().row_meta_rev, (room, step), mail.picking(), signin, triage, (faces_rev, mail.clock().today(), arriving, bottom_divider)), || crate::shell::turn::apply_row_arrival(needs_row::thread_row::<S>(k, mail, t, look, state), arriving))
            } else if look.split {
                // Split view's row, and whether its conversation is the one beside the list.
                let beside = mail.split_key() == Some(&t.key);
                let split_step = (split_row::pane_width() / 24.0).round() as i32;
                memo(key, (facts, state, look, style, draft, mail.directory().row_meta_rev, beside, mail.picking(), signin, triage, split_step, (faces_rev, ahead.clone(), arriving, bottom_divider)), || crate::shell::turn::apply_row_arrival(split_row::thread_row::<S>(k, mail, t, look, state, beside), arriving))
            } else {
                memo(key, (facts, state, look, style, draft, mail.directory().row_meta_rev, room, (mail.picking(), joined), signin, triage, (faces_rev, ahead.clone(), arriving, bottom_divider)), || crate::shell::turn::apply_row_arrival(column::thread_row::<S>(k, mail, t, look, state), arriving))
            };
            column::set_joined(false, false);
            split_row::set_ahead(None);
            crate::parts::rows::set_bottom_divider(false);
            // The step in is the row: it is what's pressed and what the cursor is on, so it is what a
            // screen reader hears, and the row inside it is only how it looks.
            if inside {
                use crate::parts::rows::{action_pill, description_of, thread_label};
                let day = ahead.map(|d| format!("{d}: ")).unwrap_or_default();
                let label = day + &action_pill::spoken_label(thread_label(mail, t, look.marks), &action_pill::plan(mail, t, look, false));
                col().w_full().pl(24.0).role("option").label(label).description(description_of(mail, t, false)).child(r.role("presentation"))
            } else {
                r
            }
        }
        // Newsletters isn't bundled in the default layout (see Mail::bundle_route_open): its
        // bundle row stays out and its conversations show as the list's own.
        Row::Stack(st) if st.id == "newsletters" => {
            crate::parts::rows::set_bottom_divider(false);
            return col().h(0.0).a11y_hidden();
        }
        Row::Stack(st) => {
            let open = mail.route().open.contains(&st.id);
            let memo_key = (st.count.total, st.count.unread, st.newest, st.senders.len(), state, look, style, open, bottom_divider);
            let r = memo(key, memo_key, || column::stack_row(k, st, look.density, state));
            crate::parts::rows::set_bottom_divider(false);
            r
        }
        Row::Sender(st) => {
            let split_step = (split_row::pane_width() / 24.0).round() as i32;
            let arriving = crate::shell::turn::is_arriving(&key);
            let memo_key = (st.count.total, st.count.unread, st.newest, st.open, (st.name.clone(), st.subject.clone(), st.preview.len(), st.next_ahead().map(|c| (c.when, c.subject.clone())), st.rest().len(), mail.clock().today()), state, look, style, (mail.sender_picked(&st.id), split_step, crate::mail::faces::revision(), arriving, bottom_divider));
            let r = memo(key, memo_key, || crate::shell::turn::apply_row_arrival(sender_row::sender_row::<S>(k, mail, st, look, state), arriving));
            crate::parts::rows::set_bottom_divider(false);
            r
        }
        Row::More { hidden, .. } => {
            let (n, unread) = (hidden.total, hidden.unread);
            let r = memo(key, (n, unread, state, look.density, style, bottom_divider), || column::more_row(k, n, unread, look.density, state));
            crate::parts::rows::set_bottom_divider(false);
            r
        }
    };
    // Under an open conversation it sinks behind it, and slots back up into its place when the
    // conversation closes, the one just read first (shell/turn.rs slot): by its own offset and
    // opacity, never its layout.
    let thread = match &item {
        Some(Item::Thread(k)) => Some(k),
        _ => None,
    };
    let row = crate::shell::turn::slot(row, thread, i, first_in_sight(mail));
    // For a screen reader: the picked rows are selected; with none picked, the cursor's row is
    // (appearance 49). The list names the cursor's row as its active descendant.
    let picked = matches!(&item, Some(Item::Thread(k)) if mail.is_picked(k));
    let cursor = item.is_some() && mail.cursor().as_ref() == item.as_ref();
    let row = row.focus_selected(picked || (cursor && !mail.picking()));
    // Its place among the conversations and how many the place holds, so a screen reader says
    // "3 of 401" (headings don't count: appearance 67).
    let row = match list.ordinal(i) {
        Some(n) => row.position_in_set(n, list.count.total.max(n)),
        None => row,
    };
    // The pointer moves the cursor as a key does, so the keys act on the row under it (Ryan,
    // 2026-12-03: "when I hover over … Fish Audio and press E it should E whatever I'm hovering
    // over"); its row shows the cursor's quiet fill, nothing more (no quick actions: "I hate this
    // hover activity", 2026-12-02). Only a move's new point counts (Mail::hover), so a row that
    // slides under a still pointer (a wheel scroll, mail arriving, a J that scrolls) doesn't take
    // it. Not under a finger, which has no hover.
    let row = match &item {
        Some(item) if !inbox_html_rune::touch() => {
            let under = item.clone();
            row.on_pointer_move_local(move |s: &mut S, p: rune::PointerEvent, tx: &mut rune::Tx| {
                let at = [p.window_x, p.window_y];
                if s.mail().hover_at() == Some(at) {
                    tx.live_only();
                    return;
                }
                let before = {
                    let m = s.mail();
                    (m.cursor(), m.cursor_shown(), m.keys_driving(), m.list().version)
                };
                s.send(Event::Hover(under.clone(), at), tx);
                HOVERED_AT.set(SCROLL.with(|s| s.get().y));
                let after = {
                    let m = s.mail();
                    (m.cursor(), m.cursor_shown(), m.keys_driving(), m.list().version)
                };
                if before == after {
                    tx.live_only();
                }
            })
        }
        _ => row,
    };
    match pressed {
        Some(Item::Thread(key)) => {
            let item = Item::Thread(key.clone());
            let dragged = key.clone();
            // Shift-click picks a run of rows, Cmd-click one more; a plain click opens. While
            // rows are picked a plain click picks or lets go of its row, so a pick can be undone
            // where it was made (Escape lets them all go).
            let row = row.on_press_tx(move |s: &mut S, tx| {
                let m = tx.mods();
                let Some(item) = meant(s.mail(), &item, tx.clock()) else { return };
                s.send(pressed_event(s.mail(), &item, m.shift, m.cmd), tx);
            })
            .on_secondary_press(move |s: &mut S, p, tx| {
                // The rule (as Finder and Mail): with several picked, a right-click on one of
                // them acts on all of them, and says how many; on a row that isn't picked it
                // acts on that row alone, the picks and the cursor left as they are. With none
                // picked it puts the cursor on its row and offers that row's actions.
                let mail = s.mail();
                if mail.picking() && mail.is_picked(&key) {
                    open_picks_menu::<S>(mail, p.into(), tx);
                } else if mail.picking() {
                    open_alone_menu::<S>(mail, &key, p.into(), tx);
                } else {
                    s.send(Event::Point(Item::Thread(key.clone())), tx);
                    open_menu::<S>(s.mail(), &key, p.into(), tx);
                }
            });
            // A finger on a row scrolls the list.
            if inbox_html_rune::touch() {
                return row;
            }
            // Dragging to the folders' drawer: a label, a mailbox, Archive or Trash. It starts only
            // once the pointer has gone DRAG_START from the press (a click that wobbles stays a
            // click); a picked row carries every pick, another row itself alone; Escape cancels.
            row.on_drag(move |s: &mut S, d: &mut rune::Drag, tx: &mut rune::Tx| match d.phase {
                // A press: a drag left from a row that went mid-drag is forgotten, and this
                // press's release is a click unless it becomes a drag.
                rune::Phase::Down => s.send(Event::RowPress(Some(Item::Thread(dragged.clone()))), tx),
                rune::Phase::Move => {
                    if s.mail().row_drag().is_none() && d.dx.hypot(d.dy) < DRAG_START {
                        tx.live_only();
                        return;
                    }
                    let at = d.window_point();
                    let over = nav_under(s.mail(), at);
                    s.send(Event::DragRows { key: dragged.clone(), at, over }, tx);
                }
                rune::Phase::Up => {
                    if s.mail().row_drag().is_some() {
                        if !d.cancelled()
                            && let Some(bucket) = crate::parts::sidebar::bucket_at(d.window_point())
                            && crate::mail::dir::bucket_scope(bucket) != s.mail().route().scope
                        {
                            s.send(Event::DropRows { cancelled: true }, tx);
                            s.send(
                                Event::MoveTriage {
                                    key: dragged.clone(),
                                    bucket: Some(bucket),
                                    section: None,
                                    label: bucket.label().to_owned(),
                                },
                                tx,
                            );
                        } else {
                            s.send(Event::DropRows { cancelled: d.cancelled() }, tx);
                        }
                    } else {
                        s.send(Event::RowRelease, tx);
                    }
                }
            })
        }
        Some(Item::Sender(id)) => {
            let (here, pressed, down_item) = (Item::Sender(id.clone()), id.clone(), Item::Sender(id.clone()));
            row.on_press_tx(move |s: &mut S, tx| {
                let m = tx.mods();
                let Some(item) = meant(s.mail(), &here, tx.clock()) else { return };
                s.send(pressed_event(s.mail(), &item, m.shift, m.cmd), tx);
            })
            .on_drag(move |s: &mut S, d: &mut rune::Drag, tx: &mut rune::Tx| match d.phase {
                rune::Phase::Down => s.send(Event::RowPress(Some(down_item.clone())), tx),
                rune::Phase::Up => s.send(Event::RowRelease, tx),
                rune::Phase::Move => tx.live_only(),
            })
            .on_secondary_press(move |s: &mut S, p, tx| {
                s.send(Event::Point(Item::Sender(pressed.clone())), tx);
                open_sender_menu::<S>(s.mail(), &pressed, p.into(), tx);
            })
        }
        Some(item) => row.on_press_tx(move |s: &mut S, tx| s.send(Event::Activate(item.clone()), tx)),
        None => row,
    }
}

/// The first row clear of the day's heading held over the list's top: scrolled at all, the
/// first row in sight is (partly) under it.
fn first_in_sight(mail: &Mail) -> usize {
    mail.visible().start + usize::from(scrolled() > 0.5)
}

/// A day's heading in the list leaves by fading in place on the row's time: one whose last row the
/// person took out goes as the row slides out, its room closing with the row's, never before it
/// (acceptance N5). One replaced by mail that lands goes at once (a change no input made cuts).
fn heading_out() -> rune::Transition {
    let out = crate::shell::turn::ROW_OUT;
    rune::Transition::asymmetric(rune::Transition::none(), rune::Transition::opacity()).springs(rune::SpringPair::new(rune::Spring::NONE, out))
}

/// A conversation's actions as a native menu: what the keys and the buttons do, plus reply
/// all, forward, and the account's labels or folders. What the account refuses isn't there.
pub fn conversation_menu(mail: &Mail, key: &inbox_api::Key) -> rune::PopupMenu {
    use rune::{PopupItem, PopupMenu};
    let mut menu = PopupMenu::new();
    let Some(t) = mail.summary(key) else { return menu };
    let rights = mail.rights(key);
    if mail.open_key() != Some(key) {
        menu = menu.item(keyed(PopupItem::new("open", w::title(w::OPEN, false)), "enter")).separator();
    }
    if crate::compose::can_compose(mail.directory(), &key.account) != crate::compose::Can::No {
        menu = menu.item(keyed(PopupItem::new("reply", w::title(w::REPLY, false)), "r"));
        // Reply all only where it reaches someone Reply doesn't: from every message of the open
        // conversation, else from the row (its senders and newest message's To and Cc).
        let group = if mail.open_key() == Some(key) { crate::parts::thread::reaches_others(mail, key) } else { t.reply_all };
        if group {
            menu = menu.item(keyed(PopupItem::new("reply-all", w::title(w::REPLY_ALL, false)), "a"));
        }
        menu = menu.item(keyed(PopupItem::new("forward", w::title(w::FORWARD, false)), "f")).separator();
    }
    if rights.archive {
        menu = menu.item(keyed(PopupItem::new("archive", w::title(w::ARCHIVE, false)), "e"));
    }
    // It acts on the cursor's conversation, which a right-click among picked ones doesn't move.
    if !mail.in_spam(key) && mail.can_unarchive(key) {
        menu = menu.item(keyed(PopupItem::new("unarchive", w::title(w::UNARCHIVE, false)), "shift+e"));
    }
    if !mail.picking() && mail.can_remind(key) {
        menu = menu.item(keyed(PopupItem::new("remind", w::title(w::REMIND, true)), "h"));
    }
    if let Some(spam) = mail.can_spam(key) {
        menu = menu.item(if spam { keyed(PopupItem::new("spam", w::title(w::SPAM, false)), "shift+1") } else { PopupItem::new("not-spam", w::title(w::NOT_SPAM, false)) });
    }
    if rights.trash {
        menu = menu.item(keyed(PopupItem::new("delete", w::title(w::DELETE, false)), "backspace"));
    }
    if rights.star {
        menu = menu.item(keyed(PopupItem::new("star", w::title(if t.facts.starred { w::UNSTAR } else { w::STAR }, false)), "s"));
    }
    if rights.read {
        menu = menu.item(keyed(PopupItem::new("read", w::title(if t.facts.unread { w::MARK_READ } else { w::MARK_UNREAD }, false)), "u"));
    }
    // Label… and Move to… as the menu bar and the command menu have them: one name and one
    // shape, the picker with its labels (typing narrows it), not a submenu here and a picker there.
    let dir = mail.directory();
    if let Some(acct) = dir.account(&key.account) {
        let label = rights.label && !acct.write_rights.labels.is_empty();
        // Move to… as V has it: an IMAP account's folders, or on Gmail its labels (the label
        // added, the one in view taken off), so it's reachable by ear as well as by a drag (103).
        let move_to = (rights.move_to && !acct.write_rights.folders.is_empty()) || (!rights.move_to && label);
        if label || move_to {
            menu = menu.separator();
        }
        if label {
            menu = menu.item(keyed(PopupItem::new("label", w::title(w::LABEL, true)), "l"));
        }
        if move_to {
            menu = menu.item(keyed(PopupItem::new("move", w::title(w::MOVE_TO, true)), "v"));
        }
    }
    // Aplos bucket / section moves (1-click manual move + "Always file [Sender] here" toast).
    {
        use inbox_api::{HomeSection, SidebarBucket};
        let cur_bucket = t.triage.as_ref().map(|tr| tr.bucket);
        let cur_section = t.triage.as_ref().and_then(|tr| tr.section);
        menu = menu.separator();
        if mail.in_needs_you(key) {
            menu = menu.item(keyed(PopupItem::new("triage:not_needed", w::title(w::NOT_NEEDED, false)), "-"));
        }
        if cur_bucket != Some(SidebarBucket::Home) || cur_section != Some(HomeSection::NeedsYou) {
            menu = menu.item(PopupItem::new("triage:needs_you", "Move to Needs you"));
        }
        if cur_bucket != Some(SidebarBucket::Home) || cur_section != Some(HomeSection::Updates) {
            menu = menu.item(PopupItem::new("triage:updates", "Move to Updates"));
        }
        for bucket in SidebarBucket::BUCKETS {
            if cur_bucket != Some(bucket) {
                menu = menu.item(PopupItem::new(
                    format!("triage:bucket:{}", bucket.slug()),
                    format!("Move to {}", bucket.label()),
                ));
            }
        }
    }
    // The open conversation's More: Print… (as ⌘P and the File menu) and Unsubscribe (as ⌘U / ⌘K).
    if mail.open_key() == Some(key) {
        menu = menu.separator().item(keyed(PopupItem::new("print", w::title(w::PRINT, true)), "mod+p"));
        if let Some(msg_id) = open_unsubscribe_id(mail, key) {
            menu = menu.item(keyed(PopupItem::new(format!("unsubscribe:{msg_id}"), w::title(w::UNSUBSCRIBE, true)), "mod+u"));
        }
    }
    // Contributed commands (contributed.rs): a row's, or the open conversation's More's.
    let place: fn(crate::contributed::Shown) -> bool = if mail.open_key() == Some(key) { |at| at.reader } else { |at| at.row };
    contributed_items(menu, crate::contributed::offered(mail, 1, place))
}

/// The newest message in the open conversation `key` that offers `List-Unsubscribe` and hasn't
/// already been unsubscribed (matching `mail/commands.rs` ⌘K and `native/menu.rs` Message › Unsubscribe).
pub(crate) fn open_unsubscribe_id(mail: &Mail, key: &inbox_api::Key) -> Option<String> {
    if mail.open_key() != Some(key) {
        return None;
    }
    mail.reader()
        .page
        .as_ref()
        .and_then(|p| {
            p.messages.iter().rev().find(|m| {
                mail.unsubscribe_of(&m.header.id).is_some()
                    && mail
                        .unsub_state(&m.header.id)
                        .is_none_or(|st| matches!(st, crate::mail::UnsubState::Failed(_)))
            })
        })
        .map(|m| m.header.id.clone())
}

/// A menu item with the key that does the same beside it, as the menu bar shows it: the mouse
/// teaches the keys (Superhuman's "Next time, hit E"). A hint only; the keys stay the list's.
fn keyed(item: rune::PopupItem, key: &str) -> rune::PopupItem {
    match key.parse::<rune::Shortcut>() {
        Ok(shortcut) => item.key_equivalent(shortcut),
        Err(_) => item,
    }
}

/// Contributed commands at a menu's end, after a separator.
fn contributed_items(mut menu: rune::PopupMenu, entries: Vec<crate::contributed::Entry>) -> rune::PopupMenu {
    if !entries.is_empty() {
        menu = menu.separator();
    }
    for e in entries {
        menu = menu.item(rune::PopupItem::new(format!("contributed:{}", e.id), w::title(&e.name, false)));
    }
    menu
}

/// Maps an Aplos triage-move menu item id to `Event::MoveTriage` for `key`.
fn triage_menu_event(id: &str, key: inbox_api::Key) -> Option<Event> {
    use inbox_api::{HomeSection, SidebarBucket};
    match id {
        "triage:not_needed" => Some(Event::NotNeeded(key)),
        "triage:needs_you" => Some(Event::MoveTriage {
            key,
            bucket: Some(SidebarBucket::Home),
            section: Some(HomeSection::NeedsYou),
            label: "Needs you".to_owned(),
        }),
        "triage:updates" => Some(Event::MoveTriage {
            key,
            bucket: Some(SidebarBucket::Home),
            section: Some(HomeSection::Updates),
            label: "Updates".to_owned(),
        }),
        other => {
            let slug = other.strip_prefix("triage:bucket:")?;
            let bucket = SidebarBucket::from_slug(slug)?;
            Some(Event::MoveTriage {
                key,
                bucket: Some(bucket),
                section: None,
                label: bucket.label().to_owned(),
            })
        }
    }
}

/// What a pick from [`conversation_menu`] does, to the cursor's conversation.
pub fn menu_event(id: &str) -> Option<Event> {
    use crate::compose::Mode;
    Some(match id {
        "open" => Event::OpenCursor,
        "reply" => Event::Compose(Mode::Reply),
        "reply-all" => Event::Compose(Mode::ReplyAll),
        "forward" => Event::Compose(Mode::Forward),
        "archive" => Event::Archive,
        "delete" => Event::Delete,
        "remind" => Event::CommandsWith(crate::mail::commands::REMIND_VERB.into()),
        "unarchive" => Event::Unarchive,
        "spam" => Event::Spam(true),
        "not-spam" => Event::Spam(false),
        "star" => Event::ToggleStar,
        "read" => Event::ToggleRead,
        "label" => Event::CommandsWith("Label as ".into()),
        "move" => Event::CommandsWith("Move to ".into()),
        "print" => Event::Print,
        other => {
            if let Some(c) = other.strip_prefix("label+:") {
                Event::Label { collection: c.to_owned(), apply: true }
            } else if let Some(c) = other.strip_prefix("label-:") {
                Event::Label { collection: c.to_owned(), apply: false }
            } else if let Some(id) = other.strip_prefix("contributed:") {
                Event::Contributed(id.to_owned())
            } else if let Some(msg_id) = other.strip_prefix("unsubscribe:") {
                Event::Unsubscribe(msg_id.to_owned())
            } else {
                Event::MoveTo(other.strip_prefix("move:")?.to_owned())
            }
        }
    })
}

/// How far the pointer goes from a row's press before it's a drag, not a click.
const DRAG_START: f32 = 6.0;

/// The sidebar entry under `at` (window points), by its index in switcher_entries: each
/// entry's row is keyed "nav-{n}", where the last layout put it.
fn nav_under(mail: &Mail, at: [f32; 2]) -> Option<usize> {
    // Only where the drawer is on screen (a drag opens it).
    let _ = mail;
    crate::parts::sidebar::entry_at(at)
}

/// The dragged rows' badge, following the pointer: how many, or the one's subject.
pub fn drag_badge(k: &Kit, mail: &Mail) -> Option<El> {
    let d = mail.row_drag()?;
    let i = crate::theme::ink(k.dark);
    let words = if d.count > 1 { format!("{} conversations", crate::mail::dir::grouped(d.count)) } else if d.subject.trim().is_empty() { "1 conversation".to_owned() } else { d.subject.clone() };
    let badge = rune::row()
        .key("drag-badge")
        .h(26.0)
        .px(10.0)
        .center_y()
        .radius(8.0)
        // Raised, in the page's own text, with the overlays' edge.
        .fill(i.raised)
        .border(1.0, i.edge)
        .max_w(260.0)
        .child(rune::text(words).font(crate::theme::weight(crate::theme::ty::META, 600.0)).color(i.text).truncate())
        .a11y_hidden();
    Some(k.elevate(badge, &k.elevation.overlay).absolute(d.at[0] + 14.0, d.at[1] + 8.0))
}

/// The picks' actions as a native menu: "Archive 12", "Delete 12", Star or Remove Star, Mark
/// as Read or Unread, Label…, Move to… (what the accounts allow), all of them on every pick.
pub fn picks_menu(mail: &Mail) -> rune::PopupMenu {
    use rune::{PopupItem, PopupMenu};
    let n = crate::mail::dir::grouped(mail.picked_count());
    let picked = mail.picked();
    let summaries: Vec<_> = picked.iter().filter_map(|k| mail.summary(k)).collect();
    let all_starred = summaries.len() == picked.len() && summaries.iter().all(|s| s.facts.starred);
    let all_read = !mail.picks_unread();
    let can = |f: fn(&crate::mail::dir::Rights) -> bool| picked.iter().any(|k| f(&mail.rights(k)));
    let mut menu = PopupMenu::new();
    if can(|r| r.archive) {
        menu = menu.item(keyed(PopupItem::new("archive", format!("{}: {n}", w::title(w::ARCHIVE, false))), "e"));
    }
    if picked.iter().any(|k| !mail.in_trash(k) && !mail.in_spam(k) && mail.can_remind(k)) {
        menu = menu.item(keyed(PopupItem::new("remind", w::title(w::REMIND, true)), "h"));
    }
    if can(|r| r.trash) {
        menu = menu.item(keyed(PopupItem::new("delete", format!("{} {n}", w::title(w::DELETE, false))), "backspace"));
    }
    // One way for all of them: not where some are in Spam and some aren't.
    if let Some(spam) = picked.first().and_then(|k| mail.can_spam(k)).filter(|s| picked.iter().all(|k| mail.can_spam(k) == Some(*s))) {
        menu = menu.item(if spam { PopupItem::new("spam", format!("{}: {n}", w::title(w::SPAM, false))) } else { PopupItem::new("not-spam", format!("{}: {n}", w::title(w::NOT_SPAM, false))) });
    }
    if can(|r| r.star) {
        menu = menu.item(keyed(PopupItem::new("star", w::title(if all_starred { "Remove star" } else { w::STAR }, false)), "s"));
    }
    if can(|r| r.read) {
        menu = menu.item(keyed(PopupItem::new("read", w::title(if all_read { w::MARK_UNREAD } else { w::MARK_READ }, false)), "u"));
    }
    let dir = mail.directory();
    let labels = picked.iter().any(|k| mail.rights(k).label && dir.account(&k.account).is_some_and(|a| !a.write_rights.labels.is_empty()));
    // Move to… on folders, or on Gmail's labels (as V and a drag do; 103).
    let folders = picked.iter().any(|k| {
        let r = mail.rights(k);
        dir.account(&k.account).is_some_and(|a| (r.move_to && !a.write_rights.folders.is_empty()) || (!r.move_to && r.label && !a.write_rights.labels.is_empty()))
    });
    if labels || folders {
        menu = menu.separator();
    }
    if labels {
        menu = menu.item(keyed(PopupItem::new("label", w::title(w::LABEL, true)), "l"));
    }
    if folders {
        menu = menu.item(keyed(PopupItem::new("move", w::title(w::MOVE_TO, true)), "v"));
    }
    let n = if mail.picking_everything() { 0 } else { mail.picked_count() };
    contributed_items(menu, crate::contributed::offered(mail, n, |at| at.row))
}

/// The picks' menu at `anchor`: its choices act on every pick (the picking events do).
pub fn open_picks_menu<S: Host>(mail: &Mail, anchor: rune::PopupAnchor, tx: &mut rune::Tx) {
    tx.popup_menu(picks_menu(mail), anchor, |s: &mut S, picked, tx| {
        if let Some(e) = picked.and_then(menu_event) {
            s.send(e, tx);
        }
    });
}

/// An unpicked row's menu while others are picked: its choices act on that row alone.
pub fn open_alone_menu<S: Host>(mail: &Mail, key: &inbox_api::Key, anchor: rune::PopupAnchor, tx: &mut rune::Tx) {
    let one = key.clone();
    tx.popup_menu(conversation_menu(mail, key), anchor, move |s: &mut S, picked, tx| {
        if let Some(ev) = picked.and_then(|id| triage_menu_event(id, one.clone())) {
            s.send(ev, tx);
            return;
        }
        if let Some(msg_id) = picked.and_then(|id| id.strip_prefix("unsubscribe:")) {
            s.send(Event::Unsubscribe(msg_id.to_owned()), tx);
            return;
        }
        match picked.and_then(menu_event) {
            // Opening it is opening it (the picks stay).
            Some(Event::OpenCursor) => s.send(Event::Activate(crate::mail::Item::Thread(one.clone())), tx),
            // Reply, Reply All, Forward: writing in a conversation lets the selection go (a reply
            // has one conversation; with picks the pane is theirs), so: clear, open, write.
            Some(e @ Event::Compose(_)) => {
                s.send(Event::ClearPicks, tx);
                s.send(Event::Activate(crate::mail::Item::Thread(one.clone())), tx);
                s.send_when_read(one.clone(), e, tx);
            }
            Some(e) => s.send(Event::Alone(one.clone(), Box::new(e)), tx),
            None => {}
        }
    });
}

/// Opens a conversation's menu at `anchor` (a point, or a control's key).
pub fn open_menu<S: Host>(mail: &Mail, key: &inbox_api::Key, anchor: rune::PopupAnchor, tx: &mut rune::Tx) {
    let menu = conversation_menu(mail, key);
    // On the conversation it was opened on, wherever the cursor is by then.
    let key = key.clone();
    tx.popup_menu(menu, anchor, move |s: &mut S, picked, tx| {
        if let Some(ev) = picked.and_then(|id| triage_menu_event(id, key.clone())) {
            s.send(ev, tx);
            return;
        }
        if let Some(msg_id) = picked.and_then(|id| id.strip_prefix("unsubscribe:")) {
            s.send(Event::Unsubscribe(msg_id.to_owned()), tx);
            return;
        }
        if let Some(e) = picked.and_then(menu_event) {
            s.send(Event::Bound(key.clone(), Box::new(e)), tx);
        }
    });
}

/// What a sender's row's menu offers: what is still to come of theirs stays (mail/fold.rs), so Done
/// and Delete count the rest, and where that is all there is they aren't offered.
fn sender_acts(s: &inbox_api::SenderFold) -> Vec<(String, crate::mail::fold::Act)> {
    use crate::mail::fold::{ASKS_OVER, Act};
    let mut acts = vec![(if s.open { "Close" } else { "Open" }.to_owned(), Act::Toggle)];
    let rest = s.rest().len();
    let which = if rest == s.count.total { format!("All {}", crate::mail::dir::grouped(rest)) } else { "the Rest".to_owned() };
    if rest > 0 {
        acts.push((format!("Mark {which} Done"), Act::Done));
    }
    if s.count.unread > 0 {
        acts.push((format!("Mark {} as Read", crate::mail::dir::grouped(s.count.unread)), Act::Read));
    }
    if rest > 0 {
        acts.push((format!("Delete {which}{}", if rest > ASKS_OVER { "…" } else { "" }), Act::Delete));
    }
    acts.push((format!("Don't Fold {}", s.name), Act::Unfold));
    acts
}

/// A sender's row's actions as a native menu.
fn open_sender_menu<S: Host>(mail: &Mail, id: &str, anchor: rune::PopupAnchor, tx: &mut rune::Tx) {
    use crate::mail::fold::Act;
    let Some(s) = mail.list().sender(id) else { return };
    let acts = sender_acts(s);
    let mut menu = rune::PopupMenu::new();
    for (at, (words, act)) in acts.iter().enumerate() {
        if matches!(act, Act::Done | Act::Unfold) {
            menu = menu.separator();
        }
        menu = menu.item(rune::PopupItem::new(at.to_string(), words.clone()));
    }
    let id = id.to_owned();
    tx.popup_menu(menu, anchor, move |s: &mut S, picked, tx| {
        if let Some((_, act)) = picked.and_then(|p| p.parse::<usize>().ok()).and_then(|at| acts.get(at)) {
            s.send(Event::Sender(id.clone(), *act), tx);
        }
    });
}

/// An emptied list says so, or, while its accounts are still on their first sync, where that
/// stands, so an empty list never looks broken.
fn empty_row(k: &Kit, layout: Layout, note: Option<&str>, avatars: bool) -> El {
    memo(EMPTY_KEY, (layout, note, avatars, theme::look()), || column::empty_row_aligned(k, note, avatars))
}

/// The room kept above and below the cursor's row as the keys move it: a row's height, none
/// where the scroll view `key` (as last laid out) shows fewer than five rows (640x440 at 100% to
/// 125%: with the margin, J scrolled the cursor's own row out of sight).
pub fn margin(look: RowLook, key: &str) -> f32 {
    let row = estimate(look);
    let shown = rune::memo::layout_size(key).map_or(f32::MAX, |[_, h]| h);
    if shown < 5.0 * row { 0.0 } else { row }
}

pub fn estimate(look: RowLook) -> f32 {
    if look.needs { needs_row::row_height(look.density) } else if look.split { split_row::row_height(look.density) } else { column::row_height(look.density, look.narrow) }
}

/// How long the macOS display link stays warm after a trackpad/wheel scroll move so CoreVideo
/// doesn't tear down and restart pacing between consecutive OS scroll and momentum events.
/// Covers AppKit's ~50 ms touch-end to momentum-begin gap plus display refresh jitter.
#[cfg(target_os = "macos")]
const SCROLL_PACE_TAIL: std::time::Duration = std::time::Duration::from_millis(180);

/// Critically-damped glide spring for discrete notched mouse-wheel ticks (`!ev.precise`).
/// Rune snaps this to instant automatically under Reduce Motion or settled commits.
const WHEEL_GLIDE: rune::Spring = rune::Spring::new(0.14, 0.0);

/// Window (seconds on the frame clock) in which consecutive discrete mouse-wheel ticks chain
/// onto the running glide's target.
const WHEEL_CHAIN_SECS: f64 = 0.30;

/// Rune's macOS `LINE_POINTS` multiplier for non-precise `MouseScrollDelta::LineDelta`.
#[cfg(target_os = "macos")]
const RUNE_MAC_LINE_POINTS: f32 = 40.0;

#[derive(Clone, Copy)]
struct WheelGoal {
    target: f32,
    start: f32,
    at: f64,
}

#[derive(Clone, Copy)]
struct ScrollTrack {
    y: f32,
    max: f32,
    last_scroll_at: f64,
    wheel_goal: Option<WheelGoal>,
    #[cfg(target_os = "macos")]
    pace_until: Option<std::time::Instant>,
}

impl Default for ScrollTrack {
    fn default() -> Self {
        Self {
            y: 0.0,
            max: 0.0,
            last_scroll_at: f64::NEG_INFINITY,
            wheel_goal: None,
            #[cfg(target_os = "macos")]
            pace_until: None,
        }
    }
}

thread_local! {
    static SCROLL: std::cell::Cell<ScrollTrack> = const { std::cell::Cell::new(ScrollTrack {
        y: 0.0,
        max: 0.0,
        last_scroll_at: f64::NEG_INFINITY,
        wheel_goal: None,
        #[cfg(target_os = "macos")]
        pace_until: None,
    }) };
}

/// How far the list is scrolled, as last drawn.
pub fn scrolled() -> f32 {
    SCROLL.with(|s| s.get().y)
}

/// Quiet grace window after user scroll before incoming mail may animate into view.
const SCROLL_QUIET_SECS: f64 = 0.45;

/// Whether the list is scrolled away from its top or was scrolled by the user within the last
/// `SCROLL_QUIET_SECS` (used to keep incoming-mail arrival motion off an actively scrolling list).
pub fn recently_scrolled(now: f64) -> bool {
    SCROLL.with(|s| {
        let st = s.get();
        st.y >= 1.0 || (now.is_finite() && (now - st.last_scroll_at) < SCROLL_QUIET_SECS)
    })
}

#[cfg(test)]
pub(crate) fn set_scroll_for_test(y: f32, last_scroll_at: f64) {
    SCROLL.with(|s| {
        let mut st = s.get();
        st.y = y;
        st.last_scroll_at = last_scroll_at;
        s.set(st);
    });
}

/// Whether the macOS display link should stay running for an active list scroll or momentum coast.
#[cfg(target_os = "macos")]
pub fn pacing_scroll() -> bool {
    SCROLL.with(|s| {
        let mut st = s.get();
        let active = st.pace_until.is_some_and(|until| std::time::Instant::now() < until);
        if !active && st.pace_until.is_some() {
            st.pace_until = None;
            s.set(st);
        }
        active
    })
}

thread_local! {
    /// How far the list was scrolled when the pointer last moved onto a row.
    static HOVERED_AT: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

/// What a press on a row does, whichever kind of row the press turned out to be for (`meant`).
fn pressed_event(mail: &Mail, item: &Item, shift: bool, cmd: bool) -> Event {
    use crate::mail::fold::Act;
    match item {
        Item::Thread(k) if shift => Event::PickTo(k.clone()),
        Item::Thread(k) if cmd || mail.picking() => Event::TogglePickOf(k.clone()),
        // Split view: its conversation beside the list, the keys still the list's.
        Item::Thread(k) if mail.split_on() => Event::SplitShow(k.clone()),
        Item::Sender(id) => Event::Sender(id.clone(), if shift || cmd || mail.picking() { Act::Pick } else { Act::Toggle }),
        item => Event::Activate(item.clone()),
    }
}

/// The conversation a press on `row` is for (`Mail::meant`): the row itself once the list has
/// been scrolled under the pointer, which the person sees happen (unless an arrival glide is
/// actively moving rows).
pub fn meant(mail: &Mail, row: &Item, now: f64) -> Option<Item> {
    if !crate::shell::turn::arrivals_active() && (SCROLL.with(|s| s.get().y) - HOVERED_AT.get()).abs() > 0.5 {
        Some(row.clone())
    } else {
        mail.meant(row, now)
    }
}

/// Returns whichever visible list row currently lies under window point `at` (O(visible)), used
/// once an incoming-mail glide stands still so the highlight moves cleanly to what's under a
/// resting pointer without flickering through intermediate rows.
pub fn item_at(mail: &Mail, at: [f32; 2]) -> Option<Item> {
    let list = mail.list();
    let seen = mail.visible();
    let end = seen.end.min(list.total());
    for i in seen.start..end {
        let Some(rect) = rune::memo::layout_with(list.vkey(i), |r| r) else { continue };
        if at[0] >= rect[0] && at[0] < rect[0] + rect[2] && at[1] >= rect[1] && at[1] < rect[1] + rect[3] {
            return match list.row(i)? {
                Row::Thread(t) | Row::Member { row: t, .. } => Some(Item::Thread(t.key.clone())),
                Row::Sender(s) => Some(Item::Sender(s.id.clone())),
                Row::Stack(s) => Some(Item::Stack(s.id)),
                Row::Heading { .. } | Row::More { .. } => None,
            };
        }
    }
    None
}

fn note_scroll_offset(at: rune::ScrollPos) {
    let (scrolled, _instant, now) = rune::scroll_watch_state();
    let mut user_scrolled = false;
    SCROLL.with(|s| {
        let mut st = s.get();
        let prev_y = st.y;
        st.y = at.offset[1];
        st.max = at.max[1];
        if scrolled && (st.y - prev_y).abs() > 0.01 {
            st.last_scroll_at = now;
            user_scrolled = true;
        }
        if let Some(g) = st.wheel_goal {
            let lo = g.start.min(g.target) - 2.0;
            let hi = g.start.max(g.target) + 2.0;
            if (st.y - g.target).abs() < 0.25 || st.y < lo || st.y > hi {
                st.wheel_goal = None;
            }
        }
        #[cfg(target_os = "macos")]
        if scrolled && st.wheel_goal.is_none() && (st.y - prev_y).abs() > 0.01 {
            st.pace_until = Some(std::time::Instant::now() + SCROLL_PACE_TAIL);
        }
        s.set(st);
    });
    if user_scrolled {
        crate::shell::turn::clear_arrivals();
    }
}

/// Keeps macOS display-link pacing warm through trackpad gestures and momentum without altering
/// precise 1:1 OS pixel deltas, and smooth-glides discrete notched mouse-wheel ticks at one row
/// per line unit (matching `NSTableView`'s row-height `verticalLineScroll`).
fn wheel_list<S: Host>(look: RowLook, _s: &mut S, ev: rune::WheelEvent, tx: &mut rune::Tx) -> bool {
    let now = tx.clock();
    if ev.dy.abs() > 0.0 || ev.precise {
        SCROLL.with(|s| {
            let mut st = s.get();
            st.last_scroll_at = now;
            s.set(st);
        });
        crate::shell::turn::clear_arrivals();
    }
    if ev.precise {
        SCROLL.with(|s| {
            let mut st = s.get();
            st.wheel_goal = None;
            #[cfg(target_os = "macos")]
            {
                if ev.phase == rune::GesturePhase::Ended && ev.momentum {
                    st.pace_until = None;
                } else {
                    st.pace_until = Some(std::time::Instant::now() + SCROLL_PACE_TAIL);
                }
            }
            s.set(st);
        });
        #[cfg(target_os = "macos")]
        if !(ev.phase == rune::GesturePhase::Ended && ev.momentum) {
            tx.wake_after(std::time::Duration::ZERO);
        }
        return false;
    }
    if ev.dy == 0.0 || ev.dx.abs() > ev.dy.abs() || ev.mods.ctrl || ev.mods.cmd {
        return false;
    }
    #[cfg(target_os = "macos")]
    let step = -ev.dy * (estimate(look) / RUNE_MAC_LINE_POINTS);
    #[cfg(not(target_os = "macos"))]
    let step = {
        let _ = look;
        -ev.dy
    };
    let now = tx.clock();
    let target = SCROLL.with(|s| {
        let mut st = s.get();
        if st.max <= 0.0 {
            return None;
        }
        let base = match st.wheel_goal {
            Some(g)
                if now - g.at <= WHEEL_CHAIN_SECS
                    && (g.target - st.y) * step >= 0.0
                    && st.y >= g.start.min(g.target) - 2.0
                    && st.y <= g.start.max(g.target) + 2.0 =>
            {
                g.target
            }
            _ => st.y,
        };
        let target = (base + step).clamp(0.0, st.max);
        if (target - st.y).abs() < 0.01 {
            st.wheel_goal = None;
            s.set(st);
            return None;
        }
        st.wheel_goal = Some(WheelGoal { target, start: st.y, at: now });
        s.set(st);
        Some(target)
    });
    let Some(target) = target else { return false };
    tx.live_only();
    tx.scroll_to_with(KEY, 0.0, target, WHEEL_GLIDE);
    true
}

fn step_tabs<S: Host>(s: &mut S, ev: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if crate::parts::notice::reach(s.mail(), ev, tx) || crate::parts::own_addresses::reach(s.accounts(), ev, tx) {
        return true;
    }
    let m = ev.mods;
    if ev.key != rune::Key::Tab || m.cmd || m.alt || m.ctrl || !s.mail().has_tabs() || !s.mail().list_shown() {
        return false;
    }
    // Only let Tab advance through inner controls (e.g. a Receipts month heading or Export, or a
    // folded sender's buttons) when keyboard focus is visibly on that inner control (`focus_visible`).
    // After a pointer click on a heading or button (`!focus_visible`), Tab still steps splits /
    // category tabs, matching every list before this change.
    let inner_focused = tx.focused().is_some_and(|f| f != KEY && !f.ends_with(&format!("/{KEY}")));
    if tx.focus_visible() && inner_focused {
        return false;
    }
    if inner_focused {
        tx.focus(KEY, false);
    }
    if crate::shell::turn::stepping(tx) {
        s.send(Event::HoldTabs, tx);
    }
    s.send(Event::StepTab(if m.shift { -1 } else { 1 }), tx);
    true
}

/// The emptied list is the inbox's first split (Important), or the whole inbox with nothing in
/// any split: Inbox zero. A person's own split, Feed or Other emptied stays a quiet line.
fn inbox_zero(mail: &Mail) -> bool {
    if mail.split_shown().is_some() || !mail.splits_here() {
        return false;
    }
    // The whole inbox (no splits in sight), or its first split on screen: Important, not Feed or
    // Other emptied while Important hides.
    let list = mail.list();
    mail.splits().is_empty() || (list.active_tab.is_some() && list.sections.first().map(|s| s.id) == list.active_tab)
}

/// The list shows Inbox zero now (the frame gives it the right column's room too: shell/zen.rs).
pub fn at_zero(mail: &Mail) -> bool {
    mail.ready() && mail.list().is_empty() && !(mail.in_drafts() && !mail.draft_rows().is_empty()) && inbox_zero(mail) && !mail.list_load_failed() && !mail.list_retrying() && mail.stopped_note().is_none() && emptied_note(mail).is_none()
}

/// What an empty list says in place of "Nothing in …" or Inbox zero: what is on its way, or why
/// nothing comes. Inbox zero is a promise, so there every account has to have answered lately too
/// (`Mail::unheard_note`).
fn emptied_note(mail: &Mail) -> Option<String> {
    let note = mail.first_coming_note().or_else(|| mail.directory().empty_note(mail.band_scope(), &mail.clock()));
    if note.is_none() && inbox_zero(mail) { mail.unheard_note() } else { note }
}

/// "Nothing needs you" (or "Inbox zero" where Home isn't sorted) and the day under it: the empty
/// inbox as a moment, in the app's own type over the day's painted place (parts/peace.rs), read as
/// one status. Under Needs you's, the link to unusual senders (parts/remainder.rs), so an empty
/// list never hides one. Centred on the window: the frame has no right column at zero
/// (shell/zen.rs).
fn zero<S: Host>(k: &Kit, mail: &Mail) -> El {
    use crate::parts::peace;
    let i = theme::ink(k.dark);
    // (Now, as the painting's day is: the list's own clock stands still until its next page.)
    let clock = inbox_core::LocalClock::now();
    let day = clock.render(&inbox_core::time::formats().long_weekday, clock.now_ms);
    let needs = needs_you(mail);
    let said = if needs { w::NOTHING_NEEDS_YOU } else { w::INBOX_ZERO };
    let status = col()
        .key("inbox-zero")
        .items_center()
        .gap(6.0)
        .role("status")
        .label(format!("{said}. {day}"))
        .transition(rune::Transition::none())
        .child(peace::arriving(rune::text(said).font(peace::WORDS).color(i.text).a11y_hidden().key("zero-said"), 0.25))
        .child(peace::arriving(rune::text(day).font(crate::theme::ty::UI).color(i.muted).a11y_hidden().key("zero-day"), 0.6));
    let elsewhere = if needs { crate::parts::remainder::links::<S>(k, mail).map(|l| peace::arriving(l.justify_center().max_w(ELSEWHERE_MAX), 0.6)) } else { None };
    col().key("zero").w_full().px(24.0).items_center().gap(22.0).transition(rune::Transition::none()).child(status).children(elsewhere)
}

/// How long a first inbox's syncing line waits before it shows (seconds).
const FIRST_LINE_WAIT: f32 = 0.12;

/// The widest its links to other places run: all six stand three over three, never five over one.
const ELSEWHERE_MAX: f32 = 430.0;

thread_local! {
    /// The days `held_days` last found, as `(first, last, how many)`.
    static HELD_MARK: std::cell::Cell<(Option<usize>, Option<usize>, usize)> = const { std::cell::Cell::new((None, None, 0)) };
}

/// The day headings whose copies the list holds at its top (`held_copies`): the one over the
/// first row in sight, the one before it, and every one in sight or among the rows mounted
/// past it (Rune mounts two viewports beyond the view). Consecutive, in list order. Headings
/// the list no longer holds (more than `KEEP` rows above) aren't looked for.
fn held_days(mail: &Mail) -> Vec<usize> {
    let list = mail.list();
    let seen = mail.visible();
    let end = list.published_end().min(list.total());
    if seen.start >= end {
        return Vec::new();
    }
    let day = |i: usize| matches!(list.row(i), Some(Row::Heading { .. })) && !list.bare_heading(i);
    let before = |from: usize| (0..=from).rev().take_while(|&i| list.row(i).is_some()).find(|&i| day(i));
    let mut days = Vec::new();
    let current = before(seen.start);
    if let Some(c) = current {
        days.extend(c.checked_sub(1).and_then(before));
        days.push(c);
    }
    let past = seen.end + 3 * seen.len().max(8);
    days.extend((seen.start + 1..past.min(end)).filter(|&i| day(i)));
    days
}

/// The pointer moved onto a day heading: no row is under it. As for a row (`Mail::hover`), only a
/// move's new point counts: a heading that scrolls under a still pointer changes nothing.
fn leave_rows<S: Host>(s: &mut S, p: rune::PointerEvent, tx: &mut rune::Tx) {
    let still = s.mail().hover_at() == Some([p.window_x, p.window_y]);
    if !still && s.mail().pointed() && !s.mail().keys_driving() {
        s.send(Event::Unhover, tx);
    } else {
        tx.live_only();
    }
}

/// Top padding on `list-column`, in points.
const LIST_TOP_PAD: f32 = 4.0;
/// Top inset inside `column::header_row(..., first = true, ...)`, in points.
const FIRST_HEADING_TOP: f32 = 2.0;
/// Opaque crown above `column::HEADING_STRIP` (`28pt`) matching `Today`'s resting offset at
/// `scroll_y = 0` (`LIST_TOP_PAD + FIRST_HEADING_TOP = 6pt`), so the first sticky band rests at
/// `y = 0.0` — identical to `sticky_top(0.0)` with zero vertical micro-jump when scrolling begins,
/// while preserving the 12pt breathing room above the label and never exposing a gap above it.
const HELD_CROWN: f32 = LIST_TOP_PAD + FIRST_HEADING_TOP;
/// Total height of a held sticky day-heading band (`28pt` strip + `6pt` crown = `34pt`).
const HELD_HEIGHT: f32 = column::HEADING_STRIP + HELD_CROWN;
/// Soft gradient skirt hung below a stuck day heading (`i.page` -> transparent) so rows gliding
/// underneath dissolve cleanly instead of slicing harshly at the heading's bottom edge.
/// `stuck_reveal` keeps it completely invisible at rest (`shift == 0`) and while an incoming
/// heading approaches from below.
const HELD_FADE_HEIGHT: f32 = 12.0;
/// Sticky shift (points) over which the bottom gradient skirt reaches full opacity.
const HELD_FADE_REVEAL: f32 = 14.0;
/// Soft top exit veil (points) inside `list-frame`, wholly within the `12pt` empty margin above
/// the label's resting top (`HELD_CROWN + 6pt` inside `HEADING_STRIP`), so a pushed-off heading
/// dissolves cleanly into the tray edge instead of shearing harshly against it.
const HELD_TOP_VEIL: f32 = 10.0;
/// Empty breathing room (points) appended inside an expanded Receipts & Records month section
/// before the next month section starts (`RECEIPTS_SECTION_GAP + HELD_CROWN = 18pt` between the
/// previous month's last row and the next month's `28pt` strip), so the incoming month header
/// kisses the pinned month header at `y = HELD_HEIGHT` and pushes it off 1:1 with zero gap.
const RECEIPTS_SECTION_GAP: f32 = 12.0;

/// Window-space top of a day heading's held band (`HELD_HEIGHT` tall, bottom-aligned with the
/// heading row). Kept as a plain `fn` item so `rune::memo::layout_with` stays zero-sized.
#[inline]
fn held_row_top(row_rect: [f32; 4]) -> f32 {
    row_rect[1] + row_rect[3] - HELD_HEIGHT
}

/// Computes a day heading's held-band top offset relative to `list-column`.
#[cfg(test)]
#[inline]
fn held_strip_top(row_rect: [f32; 4], column_y: f32) -> f32 {
    (held_row_top(row_rect) - column_y).max(0.0)
}

/// The sticky band rendered inside a `held-*` section wrapper: opaque `i.page` backing spanning
/// `HELD_HEIGHT` (`34pt`) so `Today` starts at `y = 0.0` with zero jump on initial scroll,
/// pixel-exact alignment with `column::header_row`'s label (`pt(HELD_CROWN)` + `column::held_heading`),
/// and an inert `HELD_FADE_HEIGHT` bottom fade skirt revealed only while stuck (`stuck_reveal`).
fn held_band<S: Host>(k: &Kit, label: &str, avatars: bool) -> El {
    let i = theme::ink(k.dark);
    // Only the inner heading opts back into animated changes so `turn::slot_lead` crossfade still
    // animates on conversation close, while the outer sticky band stays inside `instant_changes`
    // and never springs its layout rect when virtual rows above mount or measure.
    let heading = crate::shell::turn::slot_lead(
        column::held_heading_aligned(k, label, avatars)
            .transition(rune::Transition::none())
            .animated_changes(),
    );
    let fade_skirt = rune::el()
        .key("fade")
        .pin(Some(0.0), Some(HELD_HEIGHT), Some(0.0), None)
        .h(HELD_FADE_HEIGHT)
        .gradient(i.page, i.page.alpha(0.0))
        .inert()
        .a11y_hidden()
        .transition(rune::Transition::none())
        .stuck_reveal(HELD_FADE_REVEAL);
    col()
        .key("band")
        .w_full()
        .h(HELD_HEIGHT)
        .pt(HELD_CROWN)
        .fill(i.page)
        .a11y_hidden()
        .transition(rune::Transition::none())
        .sticky_top(0.0)
        .child(heading)
        .child(fade_skirt)
        // A held heading takes the pointer as its row's does: a click on it never opens the
        // conversation scrolling under it.
        .on_press(|_: &mut S| {})
        .on_pointer_move_local(leave_rows::<S>)
}

/// Day headings held at the list's top, iOS and macOS style: the day of the first row in sight
/// keeps its heading pinned at `y = 0.0` (matching `Today`'s resting position pixel-for-pixel
/// with zero initial upward jump), and the next day's heading pushes it up and out 1:1 as it
/// arrives. Each held day is a box over its rows in `list-column`, from its band's top to the
/// next day's band top, with `held_band` held by `El::sticky_top(0.0)`: Rune works out the hold
/// and push-off from each frame's scroll offset as it paints, so it never trails the scroll and
/// works identically in reverse when scrolling back up.
fn held_copies<S: Host>(k: &Kit, mail: &Mail, avatars: bool) -> Vec<El> {
    // At scroll_y = 0 during an incoming-mail arrival wave, no heading is stuck to the top edge;
    // omit the static-y overlay copies so day headings below glide down smoothly inside `rows`
    // without a duplicate ghost copy at the target position.
    if crate::shell::turn::arrivals_active() {
        return Vec::new();
    }
    let list = mail.list();
    let days = held_days(mail);
    let (Some(column), Some(rows)) = (rune::memo::layout_with("list-column", |r| r[1]), rune::memo::layout_with(&rows_key(mail), |r| r[1] + r[3])) else { return Vec::new() };
    let strip = |i: usize| rune::memo::layout_with(list.vkey(i), held_row_top).map(|y| (y - column).max(0.0));
    let tops: Vec<Option<f32>> = days.iter().map(|&i| strip(i)).collect();
    let current = days.iter().rposition(|&i| i <= mail.visible().start);
    let mut out = Vec::new();
    for (n, &i) in days.iter().enumerate() {
        let next = tops.get(n + 1).copied();
        let top = match tops[n] {
            Some(y) => y,
            // Far above: the day over the first row in sight still holds, and the one before it
            // matters only while the next heading, laid out, is pushing it.
            None if Some(n) == current || (current.is_some_and(|c| n < c) && next.flatten().is_some()) => 0.0,
            None => continue,
        };
        let bottom = next.flatten().unwrap_or(rows - column);
        let Some(Row::Heading { label, .. }) = list.row(i) else { continue };
        if bottom - top < HELD_HEIGHT {
            continue;
        }
        out.push(
            col()
                .key(format!("held-{}", list.vkey(i)))
                .pin(Some(0.0), Some(top), Some(0.0), None)
                .h(bottom - top)
                .a11y_hidden()
                .transition(rune::Transition::none())
                .instant_changes()
                .child(held_band::<S>(k, label, avatars)),
        );
    }
    out
}

thread_local! {
    /// The receipt month row indices `held_receipt_months` last found, plus the pinned index
    /// `current` and count of accessible overlays, as `(first, last, count, current, accessible)`.
    static RECEIPTS_HELD_MARK: std::cell::Cell<(Option<usize>, Option<usize>, usize, Option<usize>, usize)> =
        const { std::cell::Cell::new((None, None, 0, None, 0)) };
}

/// Whether held sticky month overlay `n` (for `snap.rows[row_i]`) should be focusable and exposed
/// to assistive technology: true for the currently pinned month (`Some(n) == current`) and any
/// subsequent month whose in-flow row intersects the visible viewport (`row_i < seen_end`), false
/// for predecessor months pushed off above the viewport and offscreen overscan months pre-built
/// below the viewport for smooth scrolling.
fn receipts_held_accessible(n: usize, row_i: usize, current: Option<usize>, seen_end: usize) -> bool {
    Some(n) == current || (current.is_none_or(|c| n > c) && row_i < seen_end)
}

fn receipts_held_mark(
    months: &[usize],
    current: Option<usize>,
    seen_end: usize,
) -> (Option<usize>, Option<usize>, usize, Option<usize>, usize) {
    let accessible = months
        .iter()
        .enumerate()
        .filter(|&(n, &row_i)| receipts_held_accessible(n, row_i, current, seen_end))
        .count();
    (months.first().copied(), months.last().copied(), months.len(), current, accessible)
}

/// Lower bound on the document-y top of month header row `row_i` when its in-flow row is unmounted
/// above the viewport. Each prior record row is `row_h` (`estimate(look)`) tall and each prior
/// month row is at least `row_h.min(HELD_HEIGHT + gap)` tall, so the sum stays `<=` Rune's real
/// laid-out top (keeping `sticky_top(0.0)` pinned with zero detachment) while staying on this
/// month itself rather than landing thousands of points earlier if a focus reveal falls back to
/// unstuck layout geometry.
fn receipts_month_top_lower_bound(
    month_rows: &[usize],
    rows: &[crate::mail::receipts_view::VirtualReceiptRow],
    row_i: usize,
    row_h: f32,
) -> f32 {
    use crate::mail::receipts_view::VirtualReceiptRow;
    let mut y = 0.0f32;
    let mut prior_months = 0usize;
    for &m_row in month_rows {
        if m_row >= row_i {
            break;
        }
        prior_months += 1;
        let gap = match rows.get(m_row) {
            Some(VirtualReceiptRow::Month { gap_above: true, .. }) => RECEIPTS_SECTION_GAP,
            _ => 0.0,
        };
        y += row_h.min(HELD_HEIGHT + gap);
    }
    y + (row_i.saturating_sub(prior_months) as f32) * row_h
}

/// The virtualized Receipts & Records stack's element key (one per density, text size, split
/// layout, active category filter, and period so Rune resets measured heights cleanly).
pub fn receipts_rows_key(mail: &Mail) -> String {
    let snap = mail.receipts_snapshot();
    receipts_rows_key_for(&snap, mail)
}

fn receipts_rows_key_for(snap: &crate::mail::receipts_view::ReceiptsSnapshot, mail: &Mail) -> String {
    format!("{}-records-{:?}-{:?}", rows_key(mail), snap.view.effective_filter, mail.receipts.period)
}

/// The month-header row indices in `snap.rows` whose sticky overlays should be held at the top:
/// the month covering the first visible row, the month immediately before it, and every month in
/// sight or in the overscan window past it.
fn held_receipt_months_from(snap: &crate::mail::receipts_view::ReceiptsSnapshot, mail: &Mail) -> Vec<usize> {
    if !mail.receipts.grouped_by_month || snap.month_rows.is_empty() || snap.rows.is_empty() {
        return Vec::new();
    }
    let seen = mail.receipts_visible();
    let total = snap.rows.len();
    let (start, end) = if seen.is_empty() {
        (0, total.min(32))
    } else {
        (seen.start.min(total - 1), seen.end.min(total))
    };
    let past = (end + 3 * end.saturating_sub(start).max(8)).min(total);
    let current_pos = snap.month_rows.partition_point(|&row_i| row_i <= start).checked_sub(1);
    let first_pos = current_pos.map_or(0, |p| p.saturating_sub(1));
    let mut out = Vec::new();
    for &row_i in &snap.month_rows[first_pos..] {
        if row_i >= past {
            break;
        }
        out.push(row_i);
    }
    out
}

/// Sticky `HELD_HEIGHT` (`34pt`) month-heading overlay for a Receipts & Records section:
/// opaque `i.page` backing + `HELD_CROWN` (`6pt`) top pad, clickable month strip (fold toggle +
/// month-0 Export), and `12pt` bottom fade skirt revealed only while stuck.
///
/// When `accessible` is true (the currently pinned month and visible months below it), this
/// overlay owns keyboard Tab focus, visible focus rings (never obscured by opaque backing), and
/// screen-reader semantics, so both nearby and far-down pinned headers stay reachable without
/// duplicates (the in-flow virtual month row stays passive and `a11y_hidden`). When `accessible`
/// is false (a predecessor month already being pushed off above the viewport, or an offscreen
/// overscan month pre-built below the viewport for smooth scrolling), it stays hidden from Tab and
/// screen readers until it enters the viewport.
fn receipts_sticky_month_band_overlay<S: 'static>(
    k: &Kit,
    month: &crate::mail::receipts_view::MonthGroup,
    accessible: bool,
    loading: bool,
    on_toggle: impl Fn(&mut S, crate::mail::receipts_view::YearMonth, &mut rune::Tx) + 'static,
    on_export: Option<impl Fn(&mut S, &mut rune::Tx) + 'static>,
    on_hover_clear: impl Fn(&mut S, rune::PointerEvent, &mut rune::Tx) + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let iso = month.month.iso();
    let strip = crate::mail::receipts_view::month_group_header_strip_overlay::<S>(
        k,
        month,
        accessible,
        loading,
        on_toggle,
        on_export,
    );
    let fade_skirt = rune::el()
        .key(format!("held-rec-fade-{iso}"))
        .pin(Some(0.0), Some(HELD_HEIGHT), Some(0.0), None)
        .h(HELD_FADE_HEIGHT)
        .gradient(i.page, i.page.alpha(0.0))
        .inert()
        .a11y_hidden()
        .transition(rune::Transition::none())
        .stuck_reveal(HELD_FADE_REVEAL);
    let mut band = col()
        .key(format!("held-rec-band-{iso}"))
        .w_full()
        .h(HELD_HEIGHT)
        .pt(HELD_CROWN)
        .fill(i.page)
        .transition(rune::Transition::none())
        .instant_changes()
        .sticky_top(0.0)
        .child(strip)
        .child(fade_skirt)
        // Swallow presses on the 6pt crown or trailing padding so clicks never open a receipt row
        // scrolling underneath the sticky header.
        .on_press(|_: &mut S| {})
        .on_pointer_move_local(on_hover_clear);
    if !accessible {
        band = band.a11y_hidden();
    }
    band
}

/// Sticky calendar-month bands held over the virtualized Receipts & Records list, mirroring
/// `held_copies` for day headings: only the few months spanning or near the viewport are built.
fn held_receipt_copies<S: Host>(
    k: &Kit,
    mail: &Mail,
    snap: &crate::mail::receipts_view::ReceiptsSnapshot,
    rkey: &str,
    look: RowLook,
) -> Vec<El> {
    use crate::mail::receipts_view::VirtualReceiptRow;

    let month_rows = held_receipt_months_from(snap, mail);
    if month_rows.is_empty() {
        RECEIPTS_HELD_MARK.set((None, None, 0, None, 0));
        return Vec::new();
    }
    let (Some(column), Some(rows_bottom)) = (
        rune::memo::layout_with("list-column", |r| r[1]),
        rune::memo::layout_with(rkey, |r| r[1] + r[3]),
    ) else {
        RECEIPTS_HELD_MARK.set((None, None, 0, None, 0));
        return Vec::new();
    };
    let seen = mail.receipts_visible();
    let seen_start = seen.start;
    let seen_end = if seen.is_empty() { snap.rows.len().min(32) } else { seen.end };
    let current = month_rows.iter().rposition(|&row_i| row_i <= seen_start);
    // Record what `view()` actually rendered (including which month is pinned and how many
    // overlays are accessible) so `on_visible_rows` always compares against the real drawn set of
    // held months and accessibility boundaries.
    RECEIPTS_HELD_MARK.set(receipts_held_mark(&month_rows, current, seen_end));
    let strip = |row_i: usize| {
        snap.row_keys
            .get(row_i)
            .and_then(|key| rune::memo::layout_with(key, held_row_top))
            .map(|y| (y - column).max(0.0))
    };
    let tops: Vec<Option<f32>> = month_rows.iter().map(|&row_i| strip(row_i)).collect();
    let row_h = estimate(look);
    let mut out = Vec::new();
    for (n, &row_i) in month_rows.iter().enumerate() {
        let next = tops.get(n + 1).copied();
        let bottom = next.flatten().unwrap_or(rows_bottom - column);
        let top = match tops[n] {
            Some(y) => y,
            // When the currently pinned month's in-flow row is unmounted (>2 viewports above),
            // anchor its sticky container at a tight lower bound of its real top so
            // `sticky_top(0.0)` stays pinned solidly at y = 0.0 without ever pulling focus back
            // into an earlier month.
            None if Some(n) == current => receipts_month_top_lower_bound(&snap.month_rows, &snap.rows, row_i, row_h).min((bottom - HELD_HEIGHT).max(0.0)),
            None if current.is_some_and(|c| n < c) && next.flatten().is_some() => 0.0,
            None => continue,
        };
        if bottom - top < HELD_HEIGHT - 0.5 {
            continue;
        }
        let Some(VirtualReceiptRow::Month { month_index, .. }) = snap.rows.get(row_i) else { continue };
        let Some(month) = snap.view.months.get(*month_index) else { continue };
        let accessible = receipts_held_accessible(n, row_i, current, seen_end);
        let on_export = (*month_index == 0).then_some(|s: &mut S, tx: &mut rune::Tx| {
            s.send(Event::OpenReceiptsExport, tx);
            if !tx.focus_visible() {
                tx.focus(KEY, false);
            }
        });
        let band = receipts_sticky_month_band_overlay::<S>(
            k,
            month,
            accessible,
            mail.receipts_loading(),
            |s: &mut S, ym, tx| {
                s.send(Event::ReceiptsToggleMonth(ym), tx);
                // Pointer click returns focus to the list (so Tab steps categories); keyboard
                // Space/Return keeps focus on the heading.
                if !tx.focus_visible() {
                    tx.focus(KEY, false);
                }
            },
            on_export,
            |s: &mut S, _p: rune::PointerEvent, tx: &mut rune::Tx| {
                if s.mail().pointed() && !s.mail().keys_driving() {
                    s.send(Event::Unhover, tx);
                } else {
                    tx.live_only();
                }
            },
        );
        let mut wrap = col()
            .key(format!("held-rec-{}", month.month.iso()))
            .pin(Some(0.0), Some(top), Some(0.0), None)
            .h(bottom - top)
            .transition(rune::Transition::none())
            .instant_changes()
            .child(band);
        if !accessible {
            wrap = wrap.a11y_hidden();
        }
        out.push(wrap);
    }
    out
}

/// Builds one mounted row of the virtualized Receipts & Records list (either a calendar-month
/// band with optional `RECEIPTS_SECTION_GAP` above it, or a single receipt row), kept by `memo`.
fn build_receipt_row<S: Host>(
    k: &Kit,
    s: &S,
    snap: &crate::mail::receipts_view::ReceiptsSnapshot,
    i: usize,
    look: RowLook,
) -> El {
    use crate::mail::receipts_view::VirtualReceiptRow;

    let mail = s.mail();
    let Some(entry) = snap.rows.get(i) else {
        return col();
    };
    let vkey = snap.row_keys[i].clone();
    column::set_keys_driving(mail.keys_driving());

    match *entry {
        VirtualReceiptRow::Month { month_index, gap_above } => {
            let Some(month) = snap.view.months.get(month_index) else {
                return col();
            };
            let is_first = month_index == 0;
            let loading = s.mail().receipts_loading();
            let frame_w = rune::memo::layout_size("list-frame").map(|[w, _]| w.to_bits());
            let memo_key = (
                snap.stamp_hash,
                month.month,
                month.record_count,
                month.missing_amount_count,
                month.collapsed,
                gap_above,
                is_first,
                loading,
                theme::look(),
                frame::end().to_bits(),
                crate::parts::rows::heading_x(false).to_bits(),
                frame_w,
            );
            memo(vkey, memo_key, || {
                let iso = month.month.iso();
                let on_export = is_first.then_some(|s: &mut S, tx: &mut rune::Tx| {
                    s.send(Event::OpenReceiptsExport, tx);
                });
                let strip = crate::mail::receipts_view::month_group_header_strip_in_flow_spacer::<S>(
                    k,
                    month,
                    loading,
                    |s: &mut S, ym, tx| s.send(Event::ReceiptsToggleMonth(ym), tx),
                    on_export,
                );
                // Transparent backing & `a11y_hidden`: `held_receipt_copies` paints the opaque
                // `i.page` surface on top and owns keyboard focus, focus rings, and screen-reader
                // semantics (matching `column::header_row` + `held_band` and avoiding duplicate
                // buttons or focus rings covered by the sticky overlay).
                let band = col()
                    .key(format!("receipts-month-band-{iso}"))
                    .w_full()
                    .h(HELD_HEIGHT)
                    .pt(HELD_CROWN)
                    .a11y_hidden()
                    .transition(rune::Transition::none())
                    .instant_changes()
                    .child(strip)
                    .on_press(|_: &mut S| {})
                    .on_pointer_move_local(|s: &mut S, _p: rune::PointerEvent, tx: &mut rune::Tx| {
                        if s.mail().pointed() && !s.mail().keys_driving() {
                            s.send(Event::Unhover, tx);
                        } else {
                            tx.live_only();
                        }
                    });
                let gap = if gap_above { RECEIPTS_SECTION_GAP } else { 0.0 };
                col()
                    .w_full()
                    .h(HELD_HEIGHT + gap)
                    .pt(gap)
                    .a11y_hidden()
                    .transition(rune::Transition::none())
                    .instant_changes()
                    .child(band)
            })
        }
        VirtualReceiptRow::Record { summary_index, pos_in_set, .. } => {
            let Some(t) = snap.summaries.get(summary_index) else {
                return col();
            };
            let item = Item::Thread(t.key.clone());
            let cursor_item = mail.cursor();
            let is_cursor = cursor_item.as_ref() == Some(&item);
            let picked = mail.is_picked(&t.key);
            let picking = mail.picking();
            let under = (is_cursor || mail.gap() == Some(&item)) && (mail.cursor_shown() || picking);
            let active_list = mail.list_focused() && *mail.overlay() == Overlay::None && (!mail.typing_search() || mail.pointed());
            let state = match (under, active_list) {
                (false, _) if picked => RowState::Selected,
                (false, _) => RowState::Rest,
                (true, true) => RowState::Focused,
                (true, false) => RowState::Selected,
            };
            let beside = look.split && mail.split_key() == Some(&t.key);
            let visible_count = snap.drawn.keys.len();
            let selected_a11y = picked || (is_cursor && !picking);
            let frame_sig = if look.split {
                (frame::inset().to_bits(), frame::end().to_bits())
            } else {
                (frame::text_x().to_bits(), column::sender_width().to_bits())
            };
            let dividers_on = mail.settings().list_dividers;
            crate::parts::rows::set_list_dividers(dividers_on);
            let div_px = frame::pixel_scale().to_bits();
            let style = (theme::look(), mail.keys_driving(), mail.in_sent(), frame_sig.0, frame_sig.1, crate::shell::turn::reduced(), dividers_on, div_px);
            let next_record_at_rest = snap
                .rows
                .get(i + 1)
                .is_some_and(|next| match *next {
                    VirtualReceiptRow::Record { summary_index: nsi, .. } => {
                        snap.summaries.get(nsi).is_some_and(|nt| {
                            let nitem = Item::Thread(nt.key.clone());
                            let nbeside = look.split && mail.split_key() == Some(&nt.key);
                            !nbeside && state_of(mail, Some(&nitem)) == RowState::Rest
                        })
                    }
                    VirtualReceiptRow::Month { .. } => false,
                });
            let bottom_divider = dividers_on && state == RowState::Rest && !beside && next_record_at_rest;
            let room = (column::one_line_room_for(look.avatars) / 24.0).round() as i32;
            let split_step = (split_row::pane_width() / 24.0).round() as i32;
            let signin = mail.signin_row_state(&t.key);
            let triage = (crate::parts::rows::action_pill::stamp(t), crate::parts::rows::action_pill::gate(mail, t), crate::parts::rows::action_pill::tier(look));
            let faces_rev = crate::mail::faces::revision();
            let live = (
                mail.has_draft(&t.key),
                t.warning.is_some(),
                mail.came_when_sorted(&t.key),
                mail.sending_in(&t.key),
                mail.back_at(&t.key),
                column::hold_words(mail, &t.key),
                mail.ai.sorts_new_mail(),
                mail.clock().hour12,
                bottom_divider,
            );
            let memo_key = (
                snap.stamp_hash,
                state,
                beside,
                look,
                style,
                (room, split_step),
                mail.directory().row_meta_rev,
                (picking, picked),
                signin,
                triage,
                faces_rev,
                live,
            );
            let mut r = memo(vkey, memo_key, || {
                column::set_joined(false, false);
                crate::parts::rows::set_bottom_divider(bottom_divider);
                let built = if look.split {
                    split_row::thread_row::<S>(k, mail, t, look, state, beside)
                } else {
                    column::thread_row::<S>(k, mail, t, look, state)
                };
                crate::parts::rows::set_bottom_divider(false);
                built
            })
            .focus_selected(selected_a11y)
            .position_in_set(pos_in_set, visible_count);
            if !inbox_html_rune::touch() {
                let under_item = item.clone();
                r = r.on_pointer_move_local(move |s: &mut S, p: rune::PointerEvent, tx: &mut rune::Tx| {
                    let at = [p.window_x, p.window_y];
                    if s.mail().hover_at() == Some(at) {
                        tx.live_only();
                        return;
                    }
                    let before = {
                        let m = s.mail();
                        (m.cursor(), m.cursor_shown(), m.keys_driving(), m.list().version)
                    };
                    s.send(Event::Hover(under_item.clone(), at), tx);
                    HOVERED_AT.set(SCROLL.with(|s| s.get().y));
                    let after = {
                        let m = s.mail();
                        (m.cursor(), m.cursor_shown(), m.keys_driving(), m.list().version)
                    };
                    if before == after {
                        tx.live_only();
                    }
                });
            }
            let key = t.key.clone();
            let activate = item;
            r.on_press_tx(move |s: &mut S, tx| {
                let m = tx.mods();
                let Some(item) = meant(s.mail(), &activate, tx.clock()) else { return };
                s.send(pressed_event(s.mail(), &item, m.shift, m.cmd), tx);
            })
            .on_secondary_press(move |s: &mut S, p, tx| {
                let mail = s.mail();
                if mail.picking() && mail.is_picked(&key) {
                    open_picks_menu::<S>(mail, p.into(), tx);
                } else if mail.picking() {
                    open_alone_menu::<S>(mail, &key, p.into(), tx);
                } else {
                    s.send(Event::Point(Item::Thread(key.clone())), tx);
                    open_menu::<S>(s.mail(), &key, p.into(), tx);
                }
            })
        }
    }
}

fn receipts_load_failed_banner<S: Host>(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let retry = k.interactive(theme::craft::press(
        rune::row()
            .key("receipts-load-retry")
            .role("button")
            .label("Try again")
            .h(26.0)
            .px(10.0)
            .center()
            .radius(6.0)
            .border(1.0, i.rule)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(rune::text("Try again").font(crate::theme::ty::META).color(i.text).a11y_hidden())
            .on_press_tx(|s: &mut S, tx| s.send(Event::ReceiptsRetryLoad, tx)),
    ));
    col()
        .key("receipts-load-failed")
        .w_full()
        .child(
            rune::row()
                .w_full()
                .px(crate::parts::rows::heading_x(false))
                .py(8.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .child(
                    rune::text("Some receipts couldn't be loaded.")
                        .font(crate::theme::ty::META)
                        .color(i.muted)
                        .role("status")
                        .label("Some receipts couldn't be loaded.")
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                )
                .child(retry),
        )
        .child(rune::el().h(1.0).w_full().fill(i.rule).a11y_hidden())
}

/// Renders the filtered, month-grouped Receipts & Records list inside the email tray card:
/// virtualized rows (`virtual_rows`) with sticky collapsible calendar-month overlays, quiet
/// right-aligned monthly spend totals, and native text-only receipt rows (`look.avatars == false`).
fn receipts_message_list<S: Host>(k: &Kit, mail: &Mail, look: RowLook) -> El {
    use crate::mail::receipts_view::{PeriodFilter, ReceiptFilter};

    let failed_banner = mail.receipts_load_failed().then(|| receipts_load_failed_banner::<S>(k));
    let snap = mail.receipts_snapshot();
    let view = &snap.view;

    if view.records.is_empty() {
        let i = theme::ink(k.dark);
        let words = if mail.receipts_loading() {
            "Loading…".to_owned()
        } else if mail.receipts_load_failed() {
            String::new()
        } else {
            match (view.effective_filter, mail.receipts.period) {
                (ReceiptFilter::All, PeriodFilter::AllTime) => "No receipts or records yet.".to_owned(),
                (ReceiptFilter::All, period) => format!("No receipts in {}.", period.label(view.current_month)),
                (filter, PeriodFilter::AllTime) => format!("No {} records.", filter.label()),
                (filter, period) => format!("No {} records in {}.", filter.label(), period.label(view.current_month)),
            }
        };
        let mut emptied = col()
            .key(KEY)
            .role("listbox")
            .label(mail.list_name())
            .focusable(true)
            .no_focus_ring()
            .w_full()
            .h_full()
            .center()
            .pb(80.0)
            .transition(rune::Transition::none())
            .on_key(step_tabs::<S>);
        if !words.is_empty() {
            emptied = emptied.child(rune::text(words.clone()).font(crate::theme::ty::UI).color(i.faint).wrap().role("status").label(words));
        }
        return col()
            .key("list-frame")
            .transition(rune::Transition::none())
            .child_exit(rune::Transition::none())
            .w_full()
            .h_full()
            .min_h(0.0)
            .children(failed_banner)
            .child(k.scroll_bar(emptied));
    }

    let rkey = receipts_rows_key_for(&snap, mail);
    let count = snap.rows.len();
    let kit = k.clone();
    let keys_snap = std::rc::Rc::clone(&snap);
    let rows_snap = std::rc::Rc::clone(&snap);
    let view_row_keys_hash = snap.row_keys_hash;
    let frame_w = rune::memo::layout_size("list-frame").map(|[w, _]| w.to_bits());
    let mut rows = col()
        .key(rkey.clone())
        .w_full()
        .transition(rune::Transition::none())
        .child_exit(rune::Transition::none())
        .instant_changes()
        .growth(GrowthSpec { spring: rune::Spring::NONE, ..GrowthSpec::default() })
        .virtual_rows(
            count,
            estimate(look),
            move |_s: &S, i| Cow::Owned(keys_snap.row_keys.get(i).cloned().unwrap_or_default()),
            move |s: &S, i| build_receipt_row(&kit, s, &rows_snap, i, look),
        )
        .virtual_rows_version((
            snap.stamp_hash,
            look,
            (
                theme::look(),
                if look.split { frame::inset().to_bits() } else { frame::text_x().to_bits() },
                if look.split { frame::end().to_bits() } else { column::sender_width().to_bits() },
                crate::parts::rows::action_pill::tier(look),
                (split_row::pane_width() / 24.0).round() as i32,
                frame_w,
            ),
            mail.directory().row_meta_rev,
            mail.pick_rev(),
            mail.snooze_rev(),
            mail.signins_rev(),
            (
                mail.ai.triage_rev,
                mail.ai.actions_rev,
                mail.ai.sorts_new_mail(),
                mail.settings().ai_row_summaries,
                mail.settings().ai_row_actions,
                mail.reading_rev(),
                mail.clock().hour12,
            ),
            crate::mail::faces::revision(),
            crate::shell::turn::rows_version(),
            crate::shell::turn::arrivals_version(),
            (mail.settings().list_dividers, frame::pixel_scale().to_bits()),
        ))
        .on_visible_rows(move |s: &mut S, r: std::ops::Range<usize>| {
            let cur = s.mail().receipts_snapshot();
            // Skip writing only when `row_keys` actually changed in the same frame (in which case
            // Rune's `set_keys` resets `reported_visible` and re-reports the new range). When only
            // metadata changed (star, read, triage, sent files) with identical `row_keys`, Rune
            // will not re-report this range, so we must record it now.
            if cur.row_keys_hash != view_row_keys_hash {
                return true;
            }
            let clamped = r.start.min(cur.rows.len())..r.end.min(cur.rows.len());
            let seen_start = clamped.start;
            let seen_end = if clamped.is_empty() { cur.rows.len().min(32) } else { clamped.end };
            s.receipts_visible_rows(clamped);
            let months = held_receipt_months_from(&cur, s.mail());
            let current = months.iter().rposition(|&row_i| row_i <= seen_start);
            let mark = receipts_held_mark(&months, current, seen_end);
            RECEIPTS_HELD_MARK.replace(mark) != mark
        })
        .on_hover_change(|s: &mut S, inside: bool, tx: &mut rune::Tx| {
            if !inside && s.mail().cursor_shown() && !s.mail().keys_driving() {
                s.send(Event::Unhover, tx);
            } else {
                tx.live_only();
            }
        });
    // When every month is folded there are 0 visible receipts; hide the virtual stack from
    // AccessKit so Rune does not report `setSize = month_count` while the collapsed month
    // buttons stay reachable in the sibling `held` overlays.
    if snap.drawn.keys.is_empty() {
        rows = rows.a11y_hidden();
    }
    let held = held_receipt_copies::<S>(k, mail, &snap, &rkey, look);
    let content = col()
        .key("list-column")
        .w_full()
        // First month's band owns `HELD_CROWN` (6pt) so it rests at `y = 0.0` matching
        // `sticky_top(0.0)` with zero vertical micro-jump when scrolling starts.
        .pb(notice::LIST_ROOM)
        .child_exit(rune::Transition::none())
        .child(rows)
        .children(held);
    let active_desc = mail
        .cursor()
        .map(|c| match c {
            Item::Thread(key) => crate::mail::receipts_view::receipt_row_key(&key),
            other => crate::mail::item_key(&other),
        })
        .unwrap_or_default();
    let viewport = col()
        .key(KEY)
        .transition(rune::Transition::none())
        .role("listbox")
        .label(mail.list_name())
        .active_descendant(active_desc)
        .focusable(true)
        .no_focus_ring()
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(24.0)
        .on_scroll_offset(note_scroll_offset)
        .on_wheel(move |s: &mut S, ev, tx| wheel_list(look, s, ev, tx))
        .scroll_margin(margin(look, KEY))
        .on_key(step_tabs::<S>)
        .child(content)
        .items_center();
    let top_veil = (!view.months.is_empty() && mail.receipts.grouped_by_month).then(|| {
        let i = theme::ink(k.dark);
        rune::el()
            .key("held-top-veil")
            .pin(Some(0.0), Some(0.0), Some(10.0), None)
            .h(HELD_TOP_VEIL)
            .gradient(i.page, i.page.alpha(0.0))
            .inert()
            .a11y_hidden()
            .transition(rune::Transition::none())
    });
    col()
        .key("list-frame")
        .transition(rune::Transition::none())
        .child_exit(rune::Transition::none())
        .w_full()
        .h_full()
        .min_h(0.0)
        .children(failed_banner)
        .child(k.scroll_bar(viewport))
        .children(top_veil)
}

/// The list, filling the height it's given.
pub fn message_list<S: Host>(k: &Kit, mail: &Mail) -> El {
    let look = look(mail);
    let layout = look.layout;
    // Receipts & Records: filtered calendar-month view with quiet monthly spend rollups.
    // Keyed to `band_scope()` (the list actually on screen) so switching into or out of
    // Receipts & Records never morphs stale outgoing rows before the incoming page lands.
    if crate::mail::receipts_view::is_records_scope(mail.band_scope())
        && mail.finder().is_none()
        && (!mail.list().is_empty() || mail.receipts_load_failed() || mail.receipts_loading())
    {
        return receipts_message_list::<S>(k, mail, look);
    }
    // An emptied list says so; one that hasn't arrived yet shows nothing at all.
    // Drafts lists the drafts themselves (shell/column.rs): with one there, Drafts isn't empty
    // to a screen reader either (7N2).
    // The list and its empty line take each other's place in one frame.
    let empty = (mail.ready() || mail.list_load_failed() || mail.list_retrying())
        && mail.list().is_empty()
        && !(mail.in_drafts() && !mail.draft_rows().is_empty());
    let count = mail.list().total() + usize::from(empty);
    let kit = k.clone();
    // A first inbox on its way says so first (its count never steps back between rounds).
    // Or it isn't on its way: what is wrong, and what to do.
    let stopped = if empty { mail.stopped_note() } else { None };
    let first_line = empty && stopped.is_none() && mail.first_coming_note().is_some();
    let note = if let Some((words, _)) = &stopped { Some(words.clone()) } else if empty { emptied_note(mail) } else { None };
    let zeroed = at_zero(mail);
    // An emptied place: one calm line on the pane's optical centre, not a row at its top left
    // (appearance 59).
    if empty {
        let i = theme::ink(k.dark);
        let words = if mail.list_load_failed() {
            format!("Couldn't load {}.", mail.list_name())
        } else if mail.list_retrying() {
            "Loading…".to_owned()
        } else {
            note.clone().unwrap_or_else(|| format!("Nothing in {}.", mail.list_name()))
        };
        // The inbox's first split emptied (or the whole inbox): Inbox zero gets a moment of its
        // own, where every other emptied place keeps its one quiet line.
        let said = if mail.list_load_failed() {
            let line = rune::text(words.clone())
                .font(crate::theme::ty::UI)
                .color(i.muted)
                .wrap()
                .align(rune::Align::Center)
                .max_w(360.0)
                .role("status")
                .label(words)
                .transition(rune::Transition::none());
            let retry = k.interactive(theme::craft::press(
                rune::row()
                    .key("list-load-retry")
                    .role("button")
                    .label("Try again")
                    .h(28.0)
                    .px(12.0)
                    .center()
                    .radius(6.0)
                    .border(1.0, i.rule)
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .hover_group()
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(rune::Cursor::Pointer)
                    .child(rune::text("Try again").font(crate::theme::ty::META).color(i.text).a11y_hidden())
                    .on_press_tx(|s: &mut S, tx| s.send(Event::ReceiptsRetryLoad, tx)),
            ));
            col()
                .key("list-load-failed")
                .items_center()
                .gap(10.0)
                .px(20.0)
                .transition(rune::Transition::none())
                .child(line)
                .child(retry)
        } else if mail.list_retrying() {
            rune::text(words.clone()).font(crate::theme::ty::UI).color(i.faint).wrap().role("status").label(words).transition(rune::Transition::none())
        } else if zeroed {
            zero::<S>(k, mail)
        } else {
            let line = rune::text(words.clone()).font(crate::theme::ty::UI).color(if stopped.is_some() { i.muted } else { i.faint }).wrap().role("status").label(words);
            if let Some((_, act)) = stopped {
                let line = line.align(rune::Align::Center).max_w(360.0).transition(rune::Transition::none());
                col().key("list-stopped").items_center().gap(10.0).px(20.0).transition(rune::Transition::none()).child(line).children(crate::parts::accounts::put_right::<S>(k, act))
            } else if first_line {
                // A first inbox's "Syncing …" line waits a moment before it fades in, so one the
                // rows replace a frame later is never seen (O24); its count changes in place.
                line.animated_changes().transition(rune::Transition::opacity().springs(rune::SpringPair::new(crate::parts::reveal::SWAP, rune::Spring::NONE))).enter_delay(FIRST_LINE_WAIT)
            } else {
                line.transition(rune::Transition::none())
            }
        };
        // In the list's own place, so the keys it had stay with it (Tab to the next split).
        let emptied = col()
            .key(KEY)
            .role("listbox")
            .label(mail.list_name())
            .focusable(true)
            .no_focus_ring()
            .w_full()
            .h_full()
            .center()
            // Over a painting the words keep their place in it, whatever the window's height.
            .pb(if zeroed { theme::frame::body() * (1.0 - 2.0 * crate::parts::peace::WORDS_AT) } else { 80.0 })
            .transition(rune::Transition::none())
            .child(said)
            .on_key(step_tabs::<S>);
        return col().key("list-frame").transition(rune::Transition::none()).child_exit(rune::Transition::none()).w_full().h_full().min_h(0.0).child(k.scroll_bar(emptied));
    }
    let rows = col()
        .key(rows_key(mail))
        .w_full()
        // A row's room closes quickly once it has gone (Done, Delete, Remind me): no floaty glide
        // (acceptance S4).
        .growth(GrowthSpec { spring: crate::shell::turn::GAP, ..GrowthSpec::default() })
        .virtual_rows(
            count,
            estimate(look),
            move |s: &S, i| {
                let list = s.mail().list();
                if list.is_empty() {
                    return Cow::Borrowed(EMPTY_KEY);
                }
                // Kept by the list, a page at a time: borrowed, never made here (scale).
                Cow::Borrowed(list.vkey(i))
            },
            move |s: &S, i| {
                if s.mail().list().is_empty() {
                    return empty_row(&kit, layout, note.as_deref(), look.avatars);
                }
                build_row(&kit, s, i, look)
            },
        )
        .virtual_rows_version((
            mail.list().version,
            look,
            (
                theme::look(),
                if look.split { frame::inset().to_bits() } else { frame::text_x().to_bits() },
                if look.split { frame::end().to_bits() } else { column::sender_width().to_bits() },
                crate::parts::rows::action_pill::tier(look),
                (split_row::pane_width() / 24.0).round() as i32,
            ),
            mail.directory().row_meta_rev,
            mail.pick_rev(),
            mail.snooze_rev(),
            mail.signins_rev(),
            (mail.ai.triage_rev, mail.ai.actions_rev, mail.settings().ai_row_summaries, mail.settings().ai_row_actions, mail.reading_rev()),
            crate::mail::faces::revision(),
            crate::shell::turn::rows_version(),
            crate::shell::turn::arrivals_version(),
            (mail.settings().list_dividers, frame::pixel_scale().to_bits()),
        ))
        .on_visible_rows(move |s: &mut S, r: std::ops::Range<usize>| {
            let before = s.mail().list().version;
            s.visible_rows(r);
            // The view runs again for the held headings only when the days about change.
            let days = held_days(s.mail());
            let mark = (days.first().copied(), days.last().copied(), days.len());
            s.mail().list().version != before || HELD_MARK.replace(mark) != mark
        })
        // The pointer leaving the rows block (including moving into empty whitespace below the
        // last row, above the first row, or outside the list): the hovered row returns to rest
        // immediately while keyboard-driven selection stays intact.
        .on_hover_change(|s: &mut S, inside: bool, tx: &mut rune::Tx| {
            if !inside && s.mail().cursor_shown() && !s.mail().keys_driving() {
                s.send(Event::Unhover, tx);
            } else {
                tx.live_only();
            }
        });
    let held = held_copies::<S>(k, mail, look.avatars);
    let has_held = !held.is_empty();
    // Room for a notice under the last row, always, not on the list's frame and not only while one
    // is up: a notice floats over the list and nothing it does moves or resizes it, and the last
    // row still scrolls clear of it.
    let content = col().key("list-column").w_full().pt(LIST_TOP_PAD).pb(notice::LIST_ROOM).child_exit(rune::Transition::none()).child(rows).children(crate::parts::remainder::line::<S>(k, mail)).children(held);
    let viewport = col()
        .key(KEY)
        .transition(rune::Transition::none())
        .role("listbox")
        .label(mail.list_name())
        .active_descendant(mail.cursor().map(|c| crate::mail::item_key(&c)).unwrap_or_default())
        .focusable(true)
        .no_focus_ring()
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(24.0)
        // Where the list is scrolled to, for the person's place.
        .on_scroll_offset(note_scroll_offset)
        .on_wheel(move |s: &mut S, ev, tx| wheel_list(look, s, ev, tx))
        // Moving down, a row of what comes next stays in view (W15).
        .scroll_margin(margin(look, KEY))
        // Tab and Shift-Tab step the inbox's splits while the list has the keys.
        .on_key(step_tabs::<S>)
        .child(content)
        .items_center();
    // Jumping far through the list (the scroll bar dragged, End): the month it's reached, in a
    // bubble beside the scroll bar at that height.
    let bubble = mail.date_bubble().map(|(words, at)| {
        let i = crate::theme::ink(k.dark);
        let room = rune::memo::layout_size("list-room").map_or(600.0, |[_, h]| h);
        let y = (at * (room - 40.0)).clamp(8.0, (room - 40.0).max(8.0));
        let b = rune::row()
            .key("date-bubble")
            .h(28.0)
            .px(12.0)
            .center_y()
            .radius(14.0)
            .fill(i.raised)
            .border(1.0, i.edge)
            .child(rune::text(words.clone()).font(crate::theme::weight(crate::theme::ty::UI, 600.0)).color(i.text))
            .role("status")
            .label(words);
        k.elevate(b, &k.elevation.overlay).pin(None, Some(y), Some(18.0), None)
    });
    let has_top_heading = matches!(mail.list().row(0), Some(Row::Heading { .. })) && !mail.list().bare_heading(0);
    // Soft top exit veil above the label's 12pt resting top margin: invisible at rest/while stuck,
    // and gently dissolves pushed-off day headings into the tray top edge instead of shearing them.
    let top_veil = (has_held && (has_top_heading || scrolled() > 0.5)).then(|| {
        let i = crate::theme::ink(k.dark);
        rune::el()
            .key("held-top-veil")
            .pin(Some(0.0), Some(0.0), Some(10.0), None)
            .h(HELD_TOP_VEIL)
            .gradient(i.page, i.page.alpha(0.0))
            .inert()
            .a11y_hidden()
            .transition(rune::Transition::none())
    });
    let nl_sticky = newsletters_read::<S>(k, mail);
    col()
        .key("list-frame")
        .transition(rune::Transition::none())
        .child_exit(rune::Transition::none())
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(k.scroll_bar(viewport))
        .children(top_veil)
        .children(nl_sticky)
        .children(bubble)
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_core::Density;
    use rune::{Cx, Env, Runtime};

    fn find(rt: &Runtime<()>, key: &str) -> rune::runtime::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    fn sticky_band_y(section_top: f32, section_bottom: f32, scroll_y: f32) -> f32 {
        let natural_top = section_top - scroll_y;
        let natural_bottom = natural_top + HELD_HEIGHT;
        let box_bottom = section_bottom - scroll_y;
        let shift = (0.0 - natural_top).min(box_bottom - natural_bottom).max(0.0);
        natural_top + shift
    }

    /// The menu counts what would go: a parcel still on its way stays, so it isn't in "All".
    #[test]
    fn a_senders_menu_counts_only_what_goes() {
        use inbox_api::{Ahead, Coming, Count, FoldMember, Key, SenderFold};
        let words = |n: usize, coming: usize| {
            let ahead = |i: usize| (i < coming).then(|| Box::new(Coming { when: Ahead::Coming, subject: "Your parcel has shipped".into(), preview: String::new() }));
            let members = (0..n).map(|i| FoldMember { key: Key::new("a", &i.to_string()), unread: false, ahead: ahead(i) }).collect();
            let mut f = SenderFold { id: "co:p.example".into(), name: "Parcelpath".into(), addresses: vec![], count: Count::default(), newest: 1, subject: String::new(), preview: String::new(), members, open: false };
            f.recount();
            sender_acts(&f).into_iter().map(|a| a.0).collect::<Vec<_>>()
        };
        assert_eq!(words(4, 0), ["Open", "Mark All 4 Done", "Delete All 4", "Don't Fold Parcelpath"]);
        assert_eq!(words(4, 1), ["Open", "Mark the Rest Done", "Delete the Rest", "Don't Fold Parcelpath"]);
        assert_eq!(words(12, 0)[2], "Delete All 12\u{2026}", "it asks first");
        assert_eq!(words(2, 2), ["Open", "Don't Fold Parcelpath"]);
    }

    #[test]
    fn first_day_header_resting_y_matches_sticky_y_with_zero_jump() {
        let column_y = 52.0;
        // First header_row sits at `column_y + LIST_TOP_PAD` with height `FIRST_HEADING_TOP + HEADING_STRIP`.
        let today_row = [0.0, column_y + LIST_TOP_PAD, 800.0, FIRST_HEADING_TOP + column::HEADING_STRIP];
        let today_top = held_strip_top(today_row, column_y);
        assert_eq!(today_top, 0.0, "Today's held band must rest at y = 0.0 (sticky_top(0.0))");

        let yesterday_top = 420.0;
        let y_at_rest = sticky_band_y(today_top, yesterday_top, 0.0);
        assert_eq!(y_at_rest, 0.0);
        // Scrolling from 0 through the old 6pt jump zone keeps Today rock-solid at y = 0.0.
        for scroll_y in [0.0, 0.5, 1.0, 2.0, 4.0, 6.0, 12.0, 48.0, 200.0] {
            let y = sticky_band_y(today_top, yesterday_top, scroll_y);
            assert!((y - y_at_rest).abs() < 1e-4, "scroll_y={scroll_y}: Today moved by {}pt", y - y_at_rest);
        }
    }

    #[test]
    fn next_day_header_pushes_pinned_header_smoothly_both_directions() {
        let today_top = 0.0;
        let yesterday_top = 420.0;
        let earlier_top = 840.0;

        // Before Yesterday reaches [0, HELD_HEIGHT]: Today holds at 0.0, Yesterday tracks scroll.
        let scroll_before = yesterday_top - HELD_HEIGHT - 10.0;
        assert!((sticky_band_y(today_top, yesterday_top, scroll_before) - 0.0).abs() < 1e-4);
        assert!((sticky_band_y(yesterday_top, earlier_top, scroll_before) - (HELD_HEIGHT + 10.0)).abs() < 1e-4);

        // Scroll down across the entire push-off window [0, HELD_HEIGHT] and past the handoff.
        for step in 0..=68 {
            let next_y = HELD_HEIGHT - (step as f32) * 0.5;
            let scroll_y = yesterday_top - next_y;
            let today_y = sticky_band_y(today_top, yesterday_top, scroll_y);
            let yest_y = sticky_band_y(yesterday_top, earlier_top, scroll_y);
            assert!((today_y - (next_y - HELD_HEIGHT)).abs() < 1e-4, "down next_y={next_y}: today_y={today_y}");
            assert!((yest_y - next_y).abs() < 1e-4, "down next_y={next_y}: yest_y={yest_y}");
            assert!(((today_y + HELD_HEIGHT) - yest_y).abs() < 1e-4, "down next_y={next_y}: gap/overlap between headers");
        }

        // Exact handoff boundary (next_y == 0.0): Today exits completely at -HELD_HEIGHT, Yesterday locks at 0.0.
        assert!((sticky_band_y(today_top, yesterday_top, yesterday_top) - (-HELD_HEIGHT)).abs() < 1e-4);
        assert!((sticky_band_y(yesterday_top, earlier_top, yesterday_top) - 0.0).abs() < 1e-4);

        // Past handoff (scroll_y > yesterday_top): Yesterday stays pinned at 0.0.
        for extra in [0.5, 4.0, 20.0, 120.0] {
            let scroll_y = yesterday_top + extra;
            assert!((sticky_band_y(yesterday_top, earlier_top, scroll_y) - 0.0).abs() < 1e-4);
        }

        // Scroll back up across the exact same boundary in reverse: mirror-identical positions.
        for step in 0..=68 {
            let next_y = (step as f32) * 0.5;
            let scroll_y = yesterday_top - next_y;
            let today_y = sticky_band_y(today_top, yesterday_top, scroll_y);
            let yest_y = sticky_band_y(yesterday_top, earlier_top, scroll_y);
            assert!((today_y - (next_y - HELD_HEIGHT)).abs() < 1e-4, "up next_y={next_y}: today_y={today_y}");
            assert!((yest_y - next_y).abs() < 1e-4, "up next_y={next_y}: yest_y={yest_y}");
        }
    }

    #[test]
    fn later_header_held_band_stays_inside_header_row_across_all_densities() {
        for (density, extra_top) in [(Density::Compact, 18.0f32), (Density::Default, 22.0), (Density::Roomy, 26.0)] {
            let row_y = 500.0;
            let row_h = extra_top + column::HEADING_STRIP;
            let band_top = held_strip_top([0.0, row_y, 800.0, row_h], 0.0);
            assert!(
                band_top >= row_y,
                "{density:?}: held band top ({band_top}) must not overlap rows above header_row ({row_y})"
            );
            assert!(
                (band_top + HELD_HEIGHT - (row_y + row_h)).abs() < 1e-4,
                "{density:?}: held band bottom must match header_row bottom pixel-for-pixel"
            );
        }
    }

    #[test]
    fn rune_runtime_sticky_headers_zero_jump_and_smooth_push_off() {
        fn view(_: &(), _: &mut Cx<()>) -> El {
            let k = Kit::neutral(true);
            let i = theme::ink(true);
            let col_y = rune::memo::layout_with("list-column", |r| r[1]);
            let today_top = col_y.and_then(|cy| rune::memo::layout_with("h-today", held_row_top).map(|y| (y - cy).max(0.0)));
            let yest_top = col_y.and_then(|cy| rune::memo::layout_with("h-yesterday", held_row_top).map(|y| (y - cy).max(0.0)));
            let rows_end = col_y.and_then(|cy| rune::memo::layout_with("rows", |r| r[1] + r[3]).map(|y| y - cy));

            let mut held = Vec::new();
            if let (Some(t0), Some(t1), Some(end)) = (today_top, yest_top, rows_end) {
                let make_band = |key: &'static str, label: &str| {
                    let fade = rune::el()
                        .pin(Some(0.0), Some(HELD_HEIGHT), Some(0.0), None)
                        .h(HELD_FADE_HEIGHT)
                        .gradient(i.page, i.page.alpha(0.0))
                        .inert()
                        .stuck_reveal(HELD_FADE_REVEAL);
                    col()
                        .key(key)
                        .w_full()
                        .h(HELD_HEIGHT)
                        .pt(HELD_CROWN)
                        .fill(i.page)
                        .transition(rune::Transition::none())
                        .sticky_top(0.0)
                        .child(column::held_heading(&k, label))
                        .child(fade)
                };
                held.push(
                    col()
                        .key("held-today")
                        .pin(Some(0.0), Some(t0), Some(0.0), None)
                        .h(t1 - t0)
                        .transition(rune::Transition::none())
                        .instant_changes()
                        .child(make_band("band-today", "Today")),
                );
                held.push(
                    col()
                        .key("held-yesterday")
                        .pin(Some(0.0), Some(t1), Some(0.0), None)
                        .h(end - t1)
                        .transition(rune::Transition::none())
                        .instant_changes()
                        .child(make_band("band-yesterday", "Yesterday")),
                );
            }

            let mut rows = col().key("rows").w_full();
            rows = rows.child(column::header_row(&k, "Today", true, Density::Default).key("h-today"));
            for idx in 0..8 {
                rows = rows.child(rune::el().key(format!("t-{idx}")).w_full().h(56.0));
            }
            rows = rows.child(column::header_row(&k, "Yesterday", false, Density::Default).key("h-yesterday"));
            for idx in 0..10 {
                rows = rows.child(rune::el().key(format!("y-{idx}")).w_full().h(56.0));
            }

            let content = col().key("list-column").w_full().pt(LIST_TOP_PAD).child(rows).children(held);
            col()
                .key("scroll")
                .size(400.0, 320.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(content)
        }

        let mut rt = Runtime::new((), view, (400.0, 320.0), Env::new(true, 1.0));
        // Frame 0 measures `list-column` and header rows; frame 1 mounts the held bands.
        rt.frame(0.0);
        rt.frame(1.0 / 120.0);

        let today0 = find(&rt, "band-today");
        let yest0 = find(&rt, "band-yesterday");
        assert!((today0.rect[1] - 0.0).abs() < 1e-3, "Today must rest at y=0.0 at scroll_y=0: {:?}", today0.rect);
        assert!((today0.rect[3] - HELD_HEIGHT).abs() < 1e-3, "fade skirt must not grow band height: {:?}", today0.rect);
        assert_eq!(today0.stuck, 0.0);

        let yest_initial_y = yest0.rect[1];
        // Scroll through the old 6pt micro-jump range: Today must NOT move by even a fraction of a point.
        for delta in [1.0f32, 3.0, 2.0, 14.0] {
            rt.wheel(200.0, 160.0, -delta);
            rt.frame(1.0 / 120.0);
            let today = find(&rt, "band-today");
            assert!((today.rect[1] - 0.0).abs() < 1e-3, "Today jumped during initial scroll: {:?}", today.rect);
        }

        // Scroll right into the middle of the Today -> Yesterday push-off window (next_y = 14.0).
        let target_mid = yest_initial_y - 14.0;
        rt.update(move |_, tx| tx.scroll_to_instant("scroll", 0.0, target_mid));
        rt.frame(1.0 / 120.0);
        let today_mid = find(&rt, "band-today");
        let yest_mid = find(&rt, "band-yesterday");
        assert!((yest_mid.rect[1] - 14.0).abs() < 1e-2, "Yesterday at 14.0: {:?}", yest_mid.rect);
        assert!((today_mid.rect[1] - (14.0 - HELD_HEIGHT)).abs() < 1e-2, "Today pushed smoothly to 14 - 34 = -20: {:?}", today_mid.rect);

        // Scroll to the exact handoff boundary (next_y = 0.0).
        rt.update(move |_, tx| tx.scroll_to_instant("scroll", 0.0, yest_initial_y));
        rt.frame(1.0 / 120.0);
        let today_end = find(&rt, "band-today");
        let yest_end = find(&rt, "band-yesterday");
        assert!((today_end.rect[1] - (-HELD_HEIGHT)).abs() < 1e-2, "Today exits at -HELD_HEIGHT: {:?}", today_end.rect);
        assert!((yest_end.rect[1] - 0.0).abs() < 1e-2, "Yesterday locks seamlessly at 0.0: {:?}", yest_end.rect);

        // Scroll further into Yesterday: Yesterday stays stuck at 0.0.
        rt.update(move |_, tx| tx.scroll_to_instant("scroll", 0.0, yest_initial_y + 80.0));
        rt.frame(1.0 / 120.0);
        assert!((find(&rt, "band-yesterday").rect[1] - 0.0).abs() < 1e-2);

        // Scroll back up into the push-off window (next_y = 18.0): Today returns smoothly in lockstep.
        let target_back = yest_initial_y - 18.0;
        rt.update(move |_, tx| tx.scroll_to_instant("scroll", 0.0, target_back));
        rt.frame(1.0 / 120.0);
        let today_back = find(&rt, "band-today");
        let yest_back = find(&rt, "band-yesterday");
        assert!((yest_back.rect[1] - 18.0).abs() < 1e-2, "reverse Yesterday at 18.0: {:?}", yest_back.rect);
        assert!((today_back.rect[1] - (18.0 - HELD_HEIGHT)).abs() < 1e-2, "reverse Today at 18 - 34 = -16: {:?}", today_back.rect);

        // Scroll all the way back to 0.0: Today stays rock-solid at 0.0 with zero drop.
        rt.update(|_, tx| tx.scroll_to_instant("scroll", 0.0, 0.0));
        rt.frame(1.0 / 120.0);
        let today_top_again = find(&rt, "band-today");
        assert!((today_top_again.rect[1] - 0.0).abs() < 1e-3, "Today stays at 0.0 at scroll_y=0: {:?}", today_top_again.rect);
        assert_eq!(today_top_again.stuck, 0.0);
    }

    #[test]
    fn receipts_and_records_hides_row_avatars_while_other_views_keep_them() {
        use inbox_api::SidebarBucket;
        let mut mail = Mail::new(
            inbox_core::Settings::default(),
            inbox_core::LocalClock::new(0, 0),
            &std::collections::HashMap::new(),
        );

        // Default Inbox keeps circular sender avatars.
        assert!(look(&mail).avatars, "Inbox should show row avatars");

        // Newsletters and Everything Else keep circular sender avatars.
        mail.step(Event::SetScope(crate::mail::dir::bucket_scope(SidebarBucket::Newsletters)), 0.0);
        assert!(look(&mail).avatars, "Newsletters should show row avatars");

        mail.step(Event::SetScope(crate::mail::dir::bucket_scope(SidebarBucket::EverythingElse)), 0.0);
        assert!(look(&mail).avatars, "Everything Else should show row avatars");

        // Receipts & Records hides circular sender avatars for clean text-only ledger rows.
        mail.step(Event::SetScope(crate::mail::dir::bucket_scope(SidebarBucket::ReceiptsRecords)), 0.0);
        assert!(!look(&mail).avatars, "Receipts & Records should hide row avatars");
        assert!(
            column::one_line_room_for(false) > column::one_line_room_for(true),
            "hiding avatars should reclaim horizontal room for row text and action pills"
        );

        // Opening Search while in Receipts & Records keeps avatars enabled on search results.
        mail.step(Event::FindOpen, 0.0);
        assert!(look(&mail).avatars, "Search results should keep row avatars");
        mail.step(Event::FindClose, 0.0);
        assert!(!look(&mail).avatars, "Closing search returns to Receipts & Records without avatars");

        // Returning to Inbox re-enables avatars.
        mail.step(Event::SetScope(MailScope::Inboxes), 0.0);
        assert!(look(&mail).avatars, "Returning to Inbox should restore row avatars");
    }

    #[test]
    fn receipts_sticky_month_headers_zero_jump_smooth_push_off_and_click_toggle() {
        use crate::mail::receipts_view::{CurrencyTotal, MonthGroup, YearMonth};
        use std::collections::BTreeSet;

        #[derive(Default)]
        struct ReceiptsStickState {
            collapsed: BTreeSet<YearMonth>,
            row_clicks: usize,
            export_clicks: usize,
        }

        fn find_s<S: 'static>(rt: &Runtime<S>, key: &str) -> rune::runtime::ElementInfo {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing element {key:?}"))
        }

        fn sample_months(collapsed: &BTreeSet<YearMonth>) -> Vec<MonthGroup> {
            let specs = [
                (YearMonth::new(2026, 12).unwrap(), 8usize, 63_150i64),
                (YearMonth::new(2026, 11).unwrap(), 8usize, 41_200i64),
                (YearMonth::new(2026, 10).unwrap(), 8usize, 19_900i64),
            ];
            specs
                .into_iter()
                .map(|(month, count, cents)| MonthGroup {
                    month,
                    label: month.label(),
                    short_label: month.short_label(),
                    collapsed: collapsed.contains(&month),
                    record_count: count,
                    missing_amount_count: 0,
                    record_indices: (0..count).collect(),
                    totals: vec![CurrencyTotal {
                        currency: "USD".to_owned(),
                        minor_digits: 2,
                        net_minor_units: cents,
                        spend_minor_units: cents,
                        refund_minor_units: 0,
                        count,
                        refund_count: 0,
                    }],
                })
                .collect()
        }

        fn view(s: &ReceiptsStickState, _: &mut Cx<ReceiptsStickState>) -> El {
            let k = Kit::neutral(true);
            let months = sample_months(&s.collapsed);
            let month_count = months.len();
            let mut stack = col()
                .key("receipts-stack")
                .w_full()
                .transition(rune::Transition::none())
                .child_exit(rune::Transition::none())
                .instant_changes();
            for (m_idx, month) in months.iter().enumerate() {
                let on_export = (m_idx == 0).then_some(|st: &mut ReceiptsStickState, _tx: &mut rune::Tx| {
                    st.export_clicks += 1;
                });
                let band = receipts_sticky_month_band_overlay::<ReceiptsStickState>(
                    &k,
                    month,
                    true,
                    false,
                    |st: &mut ReceiptsStickState, ym, _tx| {
                        if !st.collapsed.remove(&ym) {
                            st.collapsed.insert(ym);
                        }
                    },
                    on_export,
                    |_: &mut ReceiptsStickState, _p, tx| tx.live_only(),
                );
                let mut section = col()
                    .key(format!("receipts-month-sec-{}", month.month.iso()))
                    .w_full()
                    .transition(rune::Transition::none())
                    .child_exit(rune::Transition::none())
                    .instant_changes()
                    .child(band);
                if !month.collapsed {
                    for idx in 0..month.record_count {
                        section = section.child(
                            rune::el()
                                .key(format!("rec-{}-{idx}", month.month.iso()))
                                .w_full()
                                .h(56.0)
                                .on_press(|st: &mut ReceiptsStickState| st.row_clicks += 1),
                        );
                    }
                    if m_idx + 1 < month_count {
                        section = section.child(
                            rune::el()
                                .key(format!("receipts-month-gap-{}", month.month.iso()))
                                .w_full()
                                .h(RECEIPTS_SECTION_GAP)
                                .a11y_hidden(),
                        );
                    }
                }
                stack = stack.child(section);
            }
            let content = col().key("list-column").w_full().pb(72.0).child(stack);
            col()
                .key("scroll")
                .size(480.0, 320.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(content)
        }

        let dec = YearMonth::new(2026, 12).unwrap();
        let nov = YearMonth::new(2026, 11).unwrap();
        let mut rt = Runtime::new(ReceiptsStickState::default(), view, (480.0, 320.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 120.0);

        // 1. First month header rests pixel-for-pixel at y = 0.0 (0pt jump on initial scroll).
        let dec0 = find_s(&rt, "held-rec-band-2026-12");
        let nov0 = find_s(&rt, "held-rec-band-2026-11");
        assert!((dec0.rect[1] - 0.0).abs() < 1e-3, "December must rest at y=0.0: {:?}", dec0.rect);
        assert!((dec0.rect[3] - HELD_HEIGHT).abs() < 1e-3, "band height must equal HELD_HEIGHT: {:?}", dec0.rect);
        assert_eq!(dec0.stuck, 0.0);

        let nov_initial_y = nov0.rect[1];
        for delta in [1.0f32, 3.0, 2.0, 14.0] {
            rt.wheel(200.0, 160.0, -delta);
            rt.frame(1.0 / 120.0);
            let dec_band = find_s(&rt, "held-rec-band-2026-12");
            assert!((dec_band.rect[1] - 0.0).abs() < 1e-3, "December jumped during initial scroll: {:?}", dec_band.rect);
        }

        // 2. Smooth 1:1 push-off as November enters [0, HELD_HEIGHT].
        let target_mid = nov_initial_y - 14.0;
        rt.update(move |_, tx| tx.scroll_to_instant("scroll", 0.0, target_mid));
        rt.frame(1.0 / 120.0);
        let dec_mid = find_s(&rt, "held-rec-band-2026-12");
        let nov_mid = find_s(&rt, "held-rec-band-2026-11");
        assert!((nov_mid.rect[1] - 14.0).abs() < 1e-2, "November at 14.0: {:?}", nov_mid.rect);
        assert!((dec_mid.rect[1] - (14.0 - HELD_HEIGHT)).abs() < 1e-2, "December pushed smoothly to 14 - HELD_HEIGHT: {:?}", dec_mid.rect);
        assert!(((dec_mid.rect[1] + HELD_HEIGHT) - nov_mid.rect[1]).abs() < 1e-2, "zero gap/overlap during push-off");

        // Exact handoff boundary (next_y = 0.0).
        rt.update(move |_, tx| tx.scroll_to_instant("scroll", 0.0, nov_initial_y));
        rt.frame(1.0 / 120.0);
        let dec_end = find_s(&rt, "held-rec-band-2026-12");
        let nov_end = find_s(&rt, "held-rec-band-2026-11");
        assert!((dec_end.rect[1] - (-HELD_HEIGHT)).abs() < 1e-2, "December exits at -HELD_HEIGHT: {:?}", dec_end.rect);
        assert!((nov_end.rect[1] - 0.0).abs() < 1e-2, "November locks seamlessly at 0.0: {:?}", nov_end.rect);

        // Reverse scroll back into the push-off window (next_y = 18.0): mirror-identical 1:1 return.
        let target_back = nov_initial_y - 18.0;
        rt.update(move |_, tx| tx.scroll_to_instant("scroll", 0.0, target_back));
        rt.frame(1.0 / 120.0);
        let dec_back = find_s(&rt, "held-rec-band-2026-12");
        let nov_back = find_s(&rt, "held-rec-band-2026-11");
        assert!((nov_back.rect[1] - 18.0).abs() < 1e-2, "reverse November at 18.0: {:?}", nov_back.rect);
        assert!((dec_back.rect[1] - (18.0 - HELD_HEIGHT)).abs() < 1e-2, "reverse December at 18 - HELD_HEIGHT: {:?}", dec_back.rect);

        // 3. Clicking a sticky month header while stuck over its rows toggles collapse without clicking rows underneath.
        rt.update(move |_, tx| tx.scroll_to_instant("scroll", 0.0, nov_initial_y + 80.0));
        rt.frame(1.0 / 120.0);
        let nov_stuck = find_s(&rt, "held-rec-band-2026-11");
        assert!((nov_stuck.rect[1] - 0.0).abs() < 1e-2);
        assert!(nov_stuck.stuck > 50.0, "November should be actively stuck");

        let nov_head = find_s(&rt, "held-rec-head-2026-11");
        let click_x = nov_head.rect[0] + 40.0;
        let click_y = nov_head.rect[1] + nov_head.rect[3] * 0.5;
        rt.pointer_down(click_x, click_y);
        rt.pointer_up(click_x, click_y);
        rt.frame(1.0 / 120.0);
        assert!(rt.state.collapsed.contains(&nov), "clicking sticky November header must collapse it");
        assert_eq!(rt.state.row_clicks, 0, "clicking sticky header must not click through to receipt rows");

        // Scroll back into December while stuck, test inline Export button and toggle collapse/expand.
        rt.update(|_, tx| tx.scroll_to_instant("scroll", 0.0, 90.0));
        rt.frame(1.0 / 120.0);
        let export_btn = find_s(&rt, "held-rec-export-btn");
        rt.pointer_down(export_btn.rect[0] + export_btn.rect[2] * 0.5, export_btn.rect[1] + export_btn.rect[3] * 0.5);
        rt.pointer_up(export_btn.rect[0] + export_btn.rect[2] * 0.5, export_btn.rect[1] + export_btn.rect[3] * 0.5);
        rt.frame(1.0 / 120.0);
        assert_eq!(rt.state.export_clicks, 1, "clicking inline Export on sticky December header must trigger export");
        assert!(!rt.state.collapsed.contains(&dec), "clicking Export must not collapse December");

        let dec_head = find_s(&rt, "held-rec-head-2026-12");
        rt.pointer_down(dec_head.rect[0] + 40.0, dec_head.rect[1] + dec_head.rect[3] * 0.5);
        rt.pointer_up(dec_head.rect[0] + 40.0, dec_head.rect[1] + dec_head.rect[3] * 0.5);
        rt.frame(1.0 / 120.0);
        assert!(rt.state.collapsed.contains(&dec), "clicking sticky December header must collapse it");
        assert_eq!(rt.state.row_clicks, 0, "clicking sticky December header must not click through to rows");

        // 4. Consecutive collapsed months (December + November) stack cleanly with 0pt stray gap and
        //    push off 1:1 before October locks at y = 0.0.
        rt.update(|_, tx| tx.scroll_to_instant("scroll", 0.0, 0.0));
        rt.frame(1.0 / 120.0);
        let dec_c = find_s(&rt, "held-rec-band-2026-12");
        let nov_c = find_s(&rt, "held-rec-band-2026-11");
        let oct_c = find_s(&rt, "held-rec-band-2026-10");
        assert!((dec_c.rect[1] - 0.0).abs() < 1e-3);
        assert!((nov_c.rect[1] - HELD_HEIGHT).abs() < 1e-3, "collapsed November sits flush under collapsed December: {:?}", nov_c.rect);
        assert!((oct_c.rect[1] - 2.0 * HELD_HEIGHT).abs() < 1e-3, "October sits flush under collapsed November: {:?}", oct_c.rect);

        // Scroll mid-way through collapsed December -> collapsed November push-off.
        rt.update(|_, tx| tx.scroll_to_instant("scroll", 0.0, 12.0));
        rt.frame(1.0 / 120.0);
        assert!((find_s(&rt, "held-rec-band-2026-12").rect[1] - (-12.0)).abs() < 1e-2);
        assert!((find_s(&rt, "held-rec-band-2026-11").rect[1] - (HELD_HEIGHT - 12.0)).abs() < 1e-2);
        assert!((find_s(&rt, "held-rec-band-2026-10").rect[1] - (2.0 * HELD_HEIGHT - 12.0)).abs() < 1e-2);

        // Scroll past both collapsed headers into October: October stays pinned at y = 0.0.
        rt.update(|_, tx| tx.scroll_to_instant("scroll", 0.0, 2.0 * HELD_HEIGHT + 60.0));
        rt.frame(1.0 / 120.0);
        let oct_pinned = find_s(&rt, "held-rec-band-2026-10");
        assert!((oct_pinned.rect[1] - 0.0).abs() < 1e-2, "October stays pinned at 0.0 after collapsed months scroll off: {:?}", oct_pinned.rect);
        assert!(oct_pinned.stuck > 50.0);

        // Expand December again via click after scrolling back to top.
        rt.update(|_, tx| tx.scroll_to_instant("scroll", 0.0, 0.0));
        rt.frame(1.0 / 120.0);
        let dec_head_re = find_s(&rt, "held-rec-head-2026-12");
        rt.pointer_down(dec_head_re.rect[0] + 40.0, dec_head_re.rect[1] + dec_head_re.rect[3] * 0.5);
        rt.pointer_up(dec_head_re.rect[0] + 40.0, dec_head_re.rect[1] + dec_head_re.rect[3] * 0.5);
        rt.frame(1.0 / 120.0);
        assert!(!rt.state.collapsed.contains(&dec), "clicking collapsed December header must expand it again");
    }

    #[test]
    fn rune_runtime_sticky_do_now_above_today_zero_jump_and_push_off() {
        fn view(_: &(), _: &mut Cx<()>) -> El {
            let k = Kit::neutral(true);
            let i = theme::ink(true);
            let col_y = rune::memo::layout_with("list-column", |r| r[1]);
            let do_now_top = col_y.and_then(|cy| rune::memo::layout_with("h-do-now", held_row_top).map(|y| (y - cy).max(0.0)));
            let today_top = col_y.and_then(|cy| rune::memo::layout_with("h-today", held_row_top).map(|y| (y - cy).max(0.0)));
            let yest_top = col_y.and_then(|cy| rune::memo::layout_with("h-yesterday", held_row_top).map(|y| (y - cy).max(0.0)));
            let rows_end = col_y.and_then(|cy| rune::memo::layout_with("rows", |r| r[1] + r[3]).map(|y| y - cy));

            let mut held = Vec::new();
            if let (Some(t0), Some(t1), Some(t2), Some(end)) = (do_now_top, today_top, yest_top, rows_end) {
                let make_band = |key: &'static str, label: &str| {
                    let fade = rune::el()
                        .pin(Some(0.0), Some(HELD_HEIGHT), Some(0.0), None)
                        .h(HELD_FADE_HEIGHT)
                        .gradient(i.page, i.page.alpha(0.0))
                        .inert()
                        .stuck_reveal(HELD_FADE_REVEAL);
                    col()
                        .key(key)
                        .w_full()
                        .h(HELD_HEIGHT)
                        .pt(HELD_CROWN)
                        .fill(i.page)
                        .transition(rune::Transition::none())
                        .sticky_top(0.0)
                        .child(column::held_heading(&k, label))
                        .child(fade)
                };
                held.push(
                    col()
                        .key("held-do-now")
                        .pin(Some(0.0), Some(t0), Some(0.0), None)
                        .h(t1 - t0)
                        .transition(rune::Transition::none())
                        .instant_changes()
                        .child(make_band("band-do-now", crate::mail::do_now::HEADING_LABEL)),
                );
                held.push(
                    col()
                        .key("held-today")
                        .pin(Some(0.0), Some(t1), Some(0.0), None)
                        .h(t2 - t1)
                        .transition(rune::Transition::none())
                        .instant_changes()
                        .child(make_band("band-today", "Today")),
                );
                held.push(
                    col()
                        .key("held-yesterday")
                        .pin(Some(0.0), Some(t2), Some(0.0), None)
                        .h(end - t2)
                        .transition(rune::Transition::none())
                        .instant_changes()
                        .child(make_band("band-yesterday", "Yesterday")),
                );
            }

            let mut rows = col().key("rows").w_full();
            rows = rows.child(column::header_row(&k, crate::mail::do_now::HEADING_LABEL, true, Density::Default).key("h-do-now"));
            for idx in 0..3 {
                rows = rows.child(rune::el().key(format!("dn-{idx}")).w_full().h(56.0));
            }
            rows = rows.child(column::header_row(&k, "Today", false, Density::Default).key("h-today"));
            for idx in 0..6 {
                rows = rows.child(rune::el().key(format!("t-{idx}")).w_full().h(56.0));
            }
            rows = rows.child(column::header_row(&k, "Yesterday", false, Density::Default).key("h-yesterday"));
            for idx in 0..8 {
                rows = rows.child(rune::el().key(format!("y-{idx}")).w_full().h(56.0));
            }

            let content = col().key("list-column").w_full().pt(LIST_TOP_PAD).child(rows).children(held);
            col()
                .key("scroll")
                .size(400.0, 320.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(content)
        }

        let mut rt = Runtime::new((), view, (400.0, 320.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 120.0);

        let dn0 = find(&rt, "band-do-now");
        let today0 = find(&rt, "band-today");
        assert!((dn0.rect[1] - 0.0).abs() < 1e-3, "Do now must rest at y=0.0 at scroll_y=0: {:?}", dn0.rect);
        assert!((dn0.rect[3] - HELD_HEIGHT).abs() < 1e-3, "Do now band height must equal HELD_HEIGHT: {:?}", dn0.rect);
        assert_eq!(dn0.stuck, 0.0);

        let today_initial_y = today0.rect[1];
        // Initial scroll through the crown zone: Do now must NOT jump by even 0.001pt.
        for delta in [1.0f32, 2.0, 4.0, 10.0] {
            rt.wheel(200.0, 160.0, -delta);
            rt.frame(1.0 / 120.0);
            let dn = find(&rt, "band-do-now");
            assert!((dn.rect[1] - 0.0).abs() < 1e-3, "Do now jumped during initial scroll: {:?}", dn.rect);
        }

        // Mid push-off (Today at y = 14.0): Do now pushed 1:1 to 14 - HELD_HEIGHT = -20.0.
        let target_mid = today_initial_y - 14.0;
        rt.update(move |_, tx| tx.scroll_to_instant("scroll", 0.0, target_mid));
        rt.frame(1.0 / 120.0);
        let dn_mid = find(&rt, "band-do-now");
        let today_mid = find(&rt, "band-today");
        assert!((today_mid.rect[1] - 14.0).abs() < 1e-2, "Today at 14.0: {:?}", today_mid.rect);
        assert!((dn_mid.rect[1] - (14.0 - HELD_HEIGHT)).abs() < 1e-2, "Do now pushed 1:1: {:?}", dn_mid.rect);
        assert!(((dn_mid.rect[1] + HELD_HEIGHT) - today_mid.rect[1]).abs() < 1e-2, "zero gap/overlap between Do now and Today");

        // Exact handoff boundary: Do now exits at -HELD_HEIGHT, Today locks at 0.0.
        rt.update(move |_, tx| tx.scroll_to_instant("scroll", 0.0, today_initial_y));
        rt.frame(1.0 / 120.0);
        assert!((find(&rt, "band-do-now").rect[1] - (-HELD_HEIGHT)).abs() < 1e-2);
        assert!((find(&rt, "band-today").rect[1] - 0.0).abs() < 1e-2);

        // Reverse back to scroll_y = 0.0: Do now returns cleanly to y = 0.0.
        rt.update(|_, tx| tx.scroll_to_instant("scroll", 0.0, 0.0));
        rt.frame(1.0 / 120.0);
        let dn_back = find(&rt, "band-do-now");
        assert!((dn_back.rect[1] - 0.0).abs() < 1e-3);
        assert_eq!(dn_back.stuck, 0.0);
    }

    #[test]
    fn list_dividers_skip_group_edges_and_hovered_or_picked_rows_and_toggle_live() {
        use inbox_api::{Count, ListPage, Row};
        use inbox_core::LocalClock;

        let mk_summary = |id: &str| {
            let mut s = crate::parts::rows::tests::summary_with_treatment(inbox_api::Treatment::Full, None);
            s.key = inbox_api::Key::new("work", id);
            s.facts.unread = true;
            s
        };
        let rows = vec![
            Row::Heading { key: "h0".into(), label: "Today".into(), count: 3 },
            Row::Thread(mk_summary("t1")),
            Row::Thread(mk_summary("t2")),
            Row::Thread(mk_summary("t3")),
            Row::Heading { key: "h1".into(), label: "Yesterday".into(), count: 1 },
            Row::Thread(mk_summary("t4")),
        ];
        let page = ListPage {
            first_ordinal: 0,
            first_conversation: 0,
            revision: 1,
            epoch: 1,
            clock: LocalClock::new(1_000, 0),
            title: String::new(),
            rows_total: rows.len(),
            count: Count { total: 4, unread: 4 },
            rows,
            next: None,
            sections: vec![],
            tabs: vec![],
            active_tab: None,
        };

        let mut mail = Mail::new(inbox_core::Settings::default(), LocalClock::new(1_000, 0), &std::collections::HashMap::new());
        mail.engine_ready();
        let view_req = mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, crate::mail::Req::View { .. }))
            .expect("pump issues initial Req::View");
        let _ = mail.answer(view_req, Ok(inbox_api::Answer::View(page)), 0.0);
        assert!(mail.settings().list_dividers, "Lines between emails starts on");

        // At rest: t1 (idx 1) -> true (followed by t2), t2 (idx 2) -> true (followed by t3),
        // t3 (idx 3) -> false (last in Today before Yesterday heading),
        // t4 (idx 5) -> false (last in list).
        assert!(next_content_at_rest(&mail, 1));
        assert!(next_content_at_rest(&mail, 2));
        assert!(!next_content_at_rest(&mail, 3));
        assert!(!next_content_at_rest(&mail, 5));

        // Hover t2: t2 itself is not at rest (drops line below t2), AND t1 sees next_content_at_rest == false
        // (drops line above t2) so the soft hover pill stands free.
        let t2_item = Item::Thread(inbox_api::Key::new("work", "t2"));
        let _ = mail.step(Event::Hover(t2_item.clone(), [500.0, 200.0]), 1.0);
        assert_ne!(state_of(&mail, Some(&t2_item)), RowState::Rest);
        assert!(!next_content_at_rest(&mail, 1), "line above hovered row must vanish");
        assert!(next_content_at_rest(&mail, 2), "t2 drops its own bottom line via state != Rest");

        // Unhover restores t1's divider cleanly.
        let _ = mail.step(Event::Unhover, 2.0);
        assert!(next_content_at_rest(&mail, 1));

        // Toggling Lines between emails off and back on updates settings, rows_key, and estimate live.
        let look_on = look(&mail);
        let key_on = rows_key(&mail);
        let est_on = estimate(look_on);
        assert_eq!(est_on, split_row::row_height(look_on.density));

        let _ = mail.step(Event::SetListDividers(false), 3.0);
        let look_off = look(&mail);
        let key_off = rows_key(&mail);
        let est_off = estimate(look_off);
        assert_eq!(est_off, est_on + 5.0, "off must restore exact original row height (+5pt over tuned 2-line)");
        assert_ne!(key_on, key_off);

        let _ = mail.step(Event::SetListDividers(true), 4.0);
        assert_eq!(estimate(look(&mail)), est_on);
        assert_eq!(rows_key(&mail), key_on);
    }

    #[test]
    fn receipts_held_accessibility_skips_offscreen_overscan_and_marks_boundary_crossing() {
        let months = [169, 253, 338];
        let current = Some(1); // row 253 pinned at top of viewport

        // Viewport 317..331: predecessor (169) is above viewport, 253 is pinned, 338 is offscreen below.
        assert!(!receipts_held_accessible(0, 169, current, 331));
        assert!(receipts_held_accessible(1, 253, current, 331));
        assert!(!receipts_held_accessible(2, 338, current, 331));
        let mark_before = receipts_held_mark(&months, current, 331);
        assert_eq!(mark_before.4, 1);

        // Once row 338 enters the visible range (327..340), it becomes accessible and the mark
        // changes so `on_visible_rows` triggers a commit.
        assert!(receipts_held_accessible(2, 338, current, 340));
        let mark_after = receipts_held_mark(&months, current, 340);
        assert_eq!(mark_after.4, 2);
        assert_ne!(mark_before, mark_after);

        // Unmounted pinned-month lower bound tracks actual record heights instead of HELD_HEIGHT.
        use crate::mail::receipts_view::VirtualReceiptRow;
        let mut rows = Vec::new();
        let mut month_rows = Vec::new();
        for m in 0..4 {
            month_rows.push(rows.len());
            rows.push(VirtualReceiptRow::Month { month_index: m, gap_above: m > 0 });
            for r in 0..83 {
                rows.push(VirtualReceiptRow::Record {
                    month_index: m,
                    record_index: m * 83 + r,
                    summary_index: m * 83 + r,
                    pos_in_set: m * 83 + r + 1,
                });
            }
        }
        let m3_row = month_rows[3];
        for row_h in [32.0f32, 36.0, 51.0, 57.0, 62.0] {
            let lb = receipts_month_top_lower_bound(&month_rows, &rows, m3_row, row_h);
            let exact_measured = HELD_HEIGHT + 2.0 * (HELD_HEIGHT + RECEIPTS_SECTION_GAP) + (3 * 83) as f32 * row_h;
            let exact_unmeasured = (m3_row as f32) * row_h;
            assert!(
                lb <= exact_measured + 1e-3 && lb <= exact_unmeasured + 1e-3,
                "row_h={row_h}: lower bound {lb} must not exceed real top ({exact_measured} / {exact_unmeasured})"
            );
            let m2_end = HELD_HEIGHT + (HELD_HEIGHT + RECEIPTS_SECTION_GAP) + (2 * 83) as f32 * row_h;
            assert!(
                lb > m2_end,
                "row_h={row_h}: lower bound {lb} must stay in month 3 (past month 2 end {m2_end})"
            );
        }
    }
}
