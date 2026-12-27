//! The window's frame. The list takes the whole width, one line a conversation, under a band
//! with the folders' glyph and the inbox's splits, centred as inset pills; an open conversation
//! or a new message takes the list's place, whole, the frame it's asked for, with the list kept
//! as it was underneath. Nothing stands beside them: the window is the list's, or the
//! conversation's (Ryan, 2026-12-02: "get rid of this whole sidebar situation, make this full
//! width"). What's done to the list and ⌘K are in the floating bar at its foot (dock.rs). How
//! they move between each other is turn.rs's.

use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use super::places::{self, glyph_button};
use super::{Chrome, turn};
use crate::app::App;
use crate::host::Host;
use crate::layout::Layout;
use crate::mail::{Event, Mail, Overlay};
use crate::parts::{actions, compose, list, sidebar, thread, tooltip};
use crate::theme::{self, frame as f, ty, weight};
use crate::{icons, keys};

/// The folders' glyph: the mailbox switcher (G) grows from under it.
pub const FOLDERS_KEY: &str = "open-folders";
/// Below this window height the band is one row and takes the conversation's subject.
pub const SHORT: f32 = 520.0;

/// Where the window puts things this frame.
#[derive(Clone, Copy, Debug)]
pub struct Arrangement {
    /// A column beside the list: none any more (the right column went, 2026-12-02). Kept so the
    /// bands' edges read as one rule wherever they're laid out.
    pub side: f32,
    /// The list, or what took its place: the window's whole width.
    pub main: f32,
}

pub fn arrange(_s: &App, width: f32) -> Arrangement {
    // The tray: the window less the canvas's outer gutter either side (0 for flush-canvas themes).
    Arrangement { side: 0.0, main: (width - 2.0 * theme::depth::outer_gutter()).max(0.0) }
}

/// A conversation, a new message or a scheduled one takes the list's place.
pub fn reading(mail: &Mail) -> bool {
    mail.open_key().is_some() || mail.composing_new() || mail.sched_open()
}

/// Whether a tab's press goes Back first: over what's open, on the tab in view (`current`, back
/// to its list), or for a tab that doesn't take it away itself. The band's and the sidebar's.
pub fn backs_first(mail: &Mail, event: &Event, current: bool) -> bool {
    reading(mail) && (current || !takes_what_is_open(mail, event))
}

/// A tab or place pressed over an open conversation (or a new message) that takes it away
/// itself, as its page comes (Mail::go_to, open_split), rather than after a Back first: another
/// tab or place, or one of the person's own splits while nothing is being written.
fn takes_what_is_open(mail: &Mail, event: &Event) -> bool {
    match event {
        Event::SetTab(_) | Event::SetScope(_) => true,
        Event::Split(crate::mail::splits::Act::Open(_)) => *mail.reply() == crate::mail::Reply::Closed && !mail.sched_open(),
        _ => false,
    }
}

/// Whether the reader pane should be visible this frame: holds off mounting over the list during
/// the brief cold-open window while the local page + HTML prepare finish, so a conversation swaps
/// in atomically in one complete frame with zero placeholder or blank-body flash.
pub fn reader_visible(s: &App) -> bool {
    let mail = &s.mail;
    if mail.composing_new() || mail.sched_open() {
        return true;
    }
    let Some(key) = mail.open_key() else { return false };
    let look = if mail.on_feed() { Layout::Column.feed() } else { Layout::Column.reader() };
    thread::ready_to_show(mail, &s.html, key, look)
}

/// Experiment: no band at all. The tray reaches the window's top; the sidebar's button stands
/// at its top left and search at its top right, on the traffic lights' line; the tabs are in the
/// sidebar (or the drawer). Searching and browsing files keep the band (their fields are in it).
/// false puts the band back as it was.
pub const NO_BAND: bool = false;

thread_local! {
    /// How much of the band shows: all of it (1), or none where the docked sidebar is out and
    /// holds what the band had (search, the tabs); between while the sidebar comes or goes.
    static BAND: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
    /// The tray's own top row's height where the band has gone, and how far in from the tray's
    /// edge the window's sidebar button reaches over it (0: it isn't over the tray).
    static TOP_ROW: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((40.0, 0.0)) };
}

/// The top row where the band has gone: centred on the band's line (the traffic lights'), from
/// the tray's top.
pub fn top_row_h(height: f32) -> f32 {
    let (h, top) = head(height);
    (2.0 * (top + (h - top) / 2.0 - theme::depth::outer_gutter())).max(f::target() + 2.0).round()
}

pub fn set_top_row(h: f32, toggle_reach: f32) {
    TOP_ROW.set((h, toggle_reach));
}

/// Keep the 4 horizontal Aplos Home tabs visible over Inbox even when the sidebar is docked
/// (`band_shown() == 0.0`). Rendered in `list-top` outside the list's scroll viewport (opaque,
/// zero `backdrop_blur`) so sidebar buckets and Home tabs never duplicate each other.
pub const TABS_IN_LIST: bool = true;

/// The list's own top row where the band has gone: past the window's sidebar button, the tabs
/// (TABS_IN_LIST) or the place's name; calm sorting status and search at its end. Outside the
/// list's scroll, so it stays still as the rows scroll under it.
fn list_top(s: &App, k: &Kit) -> Option<El> {
    let mail = &s.mail;
    if band_shown() > 0.0 || mail.directory().none() {
        return None;
    }
    let sidebar_out = crate::parts::sidebar::shown_width(mail) > 0.0;
    let (h, reach) = TOP_ROW.get();
    // Past the sidebar's button where it stands over the list; else the first tab's words on the
    // rows' text.
    let start = if reach > 0.0 { reach + 10.0 } else { (f::text_x() - f::inset() - 12.0).max(8.0) };
    let compact = super::split::active(s);
    let search = (!sidebar_out && !mail.unified_chat.open).then(|| if compact { search_glyph(k) } else { super::dock::search_bar(k, false) });
    let search_w = if search.is_some() { if compact { f::target() + 8.0 } else { 220.0 } } else { 0.0 };
    let avail = (f::width() - start - 12.0 - sorting_wide(mail) - search_w).max(0.0);
    let tabs_n = mail.tabs().len();
    TIGHT.set(tight_for(avail - tabs_wide_scaled(mail), tabs_n));
    TAB_AVAIL.set(avail);
    let lead = if TABS_IN_LIST {
        Some(
            list_tabs(k, mail)
                .or_else(|| records_tabs(k, mail))
                .unwrap_or_else(|| place(k, mail).ml(12.0)),
        )
    } else {
        None
    };
    let status = triage_status(k, mail);
    if sidebar_out && lead.is_none() && status.is_none() {
        return None;
    }
    Some(
        row()
            .key("list-top")
            .w_full()
            .h(h)
            .pl(start)
            .pr(12.0)
            .gap(8.0)
            .center_y()
            .fill(theme::ink(k.dark).page)
            .transition(rune::Transition::none())
            .children(lead.map(|l| {
                let wrap = row().key("list-top-lead").grow(1.0).min_w(0.0).shrink();
                if WAS_OVERFLOW.get() {
                    wrap.child(l)
                } else {
                    wrap.scroll_x().scroll_edge_fade(16.0).child(l)
                }
            }))
            .children(status)
            .children(search),
    )
}

/// Help description for each canonical Home tab (and the ephemeral `Sign-ins` tab).
fn home_tab_help(key: &str) -> Option<&'static str> {
    match key {
        "split-needs_you" => Some("Direct replies, questions, or decisions waiting on you"),
        "split-updates" => Some("Status updates, deliveries, and notifications"),
        "split-new_people" => Some("First-time senders and introductions"),
        "split-waiting_on" => Some("Conversations waiting on a reply from someone else"),
        "split-signins" => Some("Active verification codes and magic sign-in links"),
        _ => None,
    }
}

/// The number beside a tab's name: everything in `Needs you`, and quietly what is unread in the others.
fn tab_badge(t: &crate::mail::strip::Tabbed) -> Option<usize> {
    (t.count > 0).then_some(t.count)
}

/// The strip's element for a tab (`Tabbed::key`): what draws it and what scrolls to it
/// (`Effect::RevealTab`) both name it here. They didn't agree once, and a tab chosen past the strip's
/// end stayed there.
pub fn tab_key(tab: &str) -> String {
    format!("list-{tab}")
}

/// Element key for the `More ▾` overflow trigger when some Home tabs fit and the rest overflow.
pub const TABS_MORE_KEY: &str = "tabs-more-trigger";
/// Element key for the single dropdown pill when fewer than two Home tabs fit beside `More ▾`.
pub const TABS_MENU_KEY: &str = "tabs-menu-trigger";
/// Element key for the Receipts & Records category overflow / dropdown trigger.
pub const RECORDS_MENU_KEY: &str = "records-menu-trigger";
/// Element key for the waiting-Sign-ins indicator dot on a Home overflow/menu button.
pub const TABS_SIGNIN_MARK_KEY: &str = "tabs-signin-mark";

/// Hysteresis slack (pt) between entering and leaving tab overflow so live resizing never flickers.
const OVERFLOW_SLACK: f32 = 16.0;

/// Measured rendered width of the `More ▾` overflow button, including its optional waiting-Sign-ins
/// dot (`6 pt` dot + `5 pt` gap) and padding.
fn more_button_wide(has_dot: bool) -> f32 {
    let dot = if has_dot { 6.0 + 5.0 } else { 0.0 };
    9.0 + 8.0 + dot + measure_wide("More", TAB_FONT).ceil() + 5.0 + 11.0 + 2.0
}

/// Number key shown beside a Home tab in the overflow popup: only `1`–`5` on Home sections and
/// Sign-ins (matching `app.rs`), never custom splits or pinned labels.
fn home_tab_shortcut_digit(is_home: bool, orig_idx: usize) -> Option<usize> {
    (is_home && orig_idx < 5).then_some(orig_idx + 1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TabOverflow {
    /// Every tab fits horizontally on one line.
    All,
    /// Tabs in `visible` stay directly visible; only `overflow` sit behind `More ▾`.
    /// `visible` always holds at least 2 tabs (including `active_idx` when present).
    Partial { visible: Vec<usize>, overflow: Vec<usize> },
    /// Fewer than 2 tabs fit beside `More ▾`; fold into a single active-tab dropdown pill.
    Collapsed,
}

/// Rendered horizontal width of `indices` (sorted) including inter-item gaps and the hairline
/// divider before `divider_before` when indices span across it.
fn visible_strip_width(widths: &[f32], indices: &[usize], gap: f32, divider_before: Option<usize>) -> f32 {
    if indices.is_empty() {
        return 0.0;
    }
    let mut total = 0.0f32;
    let mut saw_before = false;
    let mut divider_done = false;
    for (pos, &idx) in indices.iter().enumerate() {
        if pos > 0 {
            total += gap;
        }
        if let Some(div) = divider_before {
            if idx < div {
                saw_before = true;
            } else if saw_before && !divider_done {
                divider_done = true;
                total += 2.0 * DIVIDER_PAD + DIVIDER_W + gap;
            }
        }
        total += widths[idx];
    }
    total
}

/// Decides whether all tabs fit, some stay visible beside `More ▾`, or fewer than two fit and
/// collapse to one dropdown pill. Applies `OVERFLOW_SLACK` hysteresis when leaving overflow, and
/// accounts for both `more_w` (measured `More ▾` width) and `divider_before` (the hairline divider
/// before custom splits / pinned labels) so `More ▾` can never clip off `band-start`.
fn plan_tab_overflow(
    widths: &[f32],
    gap: f32,
    active_idx: usize,
    avail: f32,
    was_overflowing: bool,
    more_w: f32,
    divider_before: Option<usize>,
) -> TabOverflow {
    let n = widths.len();
    if n <= 1 || !avail.is_finite() {
        return TabOverflow::All;
    }
    let all_idx: Vec<usize> = (0..n).collect();
    let total_all = visible_strip_width(widths, &all_idx, gap, divider_before);
    let exit_need = if was_overflowing { total_all + OVERFLOW_SLACK } else { total_all };
    if exit_need <= avail {
        return TabOverflow::All;
    }

    let budget = (avail - more_w - gap).max(0.0);
    let mut visible: Vec<usize> = Vec::new();
    for idx in 0..n {
        let mut candidate = visible.clone();
        candidate.push(idx);
        if visible_strip_width(widths, &candidate, gap, divider_before) <= budget {
            visible = candidate;
        } else {
            break;
        }
    }

    // Keep the active tab directly visible whenever at least one tab fits beside `More ▾`.
    if active_idx < n && !visible.contains(&active_idx) {
        loop {
            let mut candidate = visible.clone();
            candidate.push(active_idx);
            candidate.sort_unstable();
            if visible_strip_width(widths, &candidate, gap, divider_before) <= budget {
                visible = candidate;
                break;
            }
            if visible.pop().is_none() {
                break;
            }
        }
    }

    if visible.len() >= 2 && visible.len() < n {
        let overflow: Vec<usize> = (0..n).filter(|i| !visible.contains(i)).collect();
        TabOverflow::Partial { visible, overflow }
    } else if visible.len() == n {
        TabOverflow::All
    } else {
        TabOverflow::Collapsed
    }
}

/// Compact `6 pt` accent dot shown on `More ▾` (or the collapsed dropdown pill) whenever waiting
/// `Sign-ins` sit inside the menu so incoming codes are never hidden silently.
fn signin_overflow_dot(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    el()
        .key(TABS_SIGNIN_MARK_KEY)
        .size(6.0, 6.0)
        .radius(3.0)
        .fill(i.accent)
        .a11y_hidden()
}

/// Builds a single Home tab button (`role="tab"`).
fn home_tab_pill(k: &Kit, mail: &Mail, t: &crate::mail::strip::Tabbed, pad: f32, tight: u8) -> El {
    let i = theme::ink(k.dark);
    let is_home = t.key.starts_with("split-");
    let in_search = mail.finder().is_some_and(|f| f.split.is_none());
    let active = t.active && !mail.composing_new() && !in_search;
    let event = t.event.clone();
    let badge = tab_badge(t);
    let is_attention = t.key == "split-needs_you" || t.key == "split-signins";
    let section_empty = is_home && t.key != "split-signins" && mail.splits_here() && badge.is_none() && t.key.strip_prefix("split-").is_some_and(|id| mail.home_section_total(id) == 0);
    let label = if t.count > 0 { format!("{}, {}{}", t.name, t.count, if t.all { "" } else { " unread" }) } else { t.name.clone() };
    let text_color = if active {
        i.text
    } else if section_empty {
        i.faint
    } else {
        i.muted
    };
    let count_color = if is_attention && !active {
        i.accent
    } else if active {
        i.muted
    } else {
        i.faint
    };
    let badge = badge.filter(|_| tight < 2 || active || is_attention);
    let mut b = row()
        .key(tab_key(&t.key))
        .role("tab")
        .label(label)
        .focus_selected(active)
        .h(f::target())
        .px(pad)
        .gap(COUNT_GAP)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, -2.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(t.name.clone()).font(TAB_FONT).color(text_color).group_color(i.text).a11y_hidden())
        .children(badge.map(|n| turn::digits_for("tab-count", &t.key, n, COUNT_FONT, count_color)))
        .on_press_tx(move |s: &mut App, tx: &mut Tx| {
            turn::note_nav_source(turn::NavSource::TopTabs);
            if backs_first(&s.mail, &event, active) {
                s.send(Event::Back, tx);
                if active {
                    return;
                }
            }
            s.send(event.clone(), tx);
        });
    if let Some(tip) = home_tab_help(&t.key) {
        b = b.help(tooltip::unless_touch(tip.to_owned()));
    }
    if active {
        k.interactive_with(b.fill(i.selected), rune::Color::TRANSPARENT, i.pressed)
    } else {
        k.interactive(b)
    }
}

/// Opens a native `PopupMenu` for the given Home tab subset (with original `1–9` shortcut numbers).
fn open_home_tabs_popup(
    anchor: &'static str,
    entries: &[(usize, String, String, Option<usize>, bool, bool, Event)],
    tx: &mut Tx,
) {
    use rune::{PopupItem, PopupMenu};
    let mut menu = PopupMenu::new();
    let mut saw_home = false;
    let mut separated = false;
    for (orig_idx, key, title, count, is_active, is_home, _) in entries {
        if *is_home {
            saw_home = true;
        } else if saw_home && !separated {
            separated = true;
            menu = menu.separator();
        }
        let text = match count {
            Some(n) => format!("{title}  {}", crate::mail::dir::grouped(*n)),
            None => title.clone(),
        };
        let mut item = PopupItem::new(key.clone(), text).checked(*is_active);
        if let Some(digit) = home_tab_shortcut_digit(*is_home, *orig_idx)
            && let Ok(sc) = digit.to_string().parse::<rune::Shortcut>()
        {
            item = item.key_equivalent(sc);
        }
        menu = menu.item(item);
    }
    let targets: Vec<(String, bool, Event)> = entries.iter().map(|(_, k, _, _, a, _, e)| (k.clone(), *a, e.clone())).collect();
    tx.popup_menu(menu, anchor, move |s: &mut App, picked, tx| {
        let Some(id) = picked else { return };
        let Some((_, was_active, event)) = targets.iter().find(|(k, _, _)| k == &id) else { return };
        turn::note_nav_source(turn::NavSource::TopTabs);
        if backs_first(&s.mail, event, *was_active) {
            s.send(Event::Back, tx);
            if *was_active {
                return;
            }
        }
        s.send(event.clone(), tx);
    });
}

/// Compact `More ▾` overflow button for the tabs that don't fit horizontally, carrying an accent
/// dot whenever waiting `Sign-ins` sit inside the menu.
fn home_more_button(
    k: &Kit,
    tabs: &[crate::mail::strip::Tabbed],
    overflow: &[usize],
) -> El {
    let i = theme::ink(k.dark);
    let waiting_signins: usize = overflow
        .iter()
        .filter_map(|&idx| tabs.get(idx))
        .filter(|t| t.key == "split-signins" && t.count > 0)
        .map(|t| t.count)
        .sum();
    let spoken = if waiting_signins > 0 {
        format!("More inbox views, {} sign-ins waiting", waiting_signins)
    } else {
        "More inbox views".to_owned()
    };
    let tip = if waiting_signins > 0 {
        format!("More views ({waiting_signins} sign-ins waiting)")
    } else {
        "More views".to_owned()
    };
    let entries: Vec<(usize, String, String, Option<usize>, bool, bool, Event)> = overflow
        .iter()
        .filter_map(|&idx| {
            let t = tabs.get(idx)?;
            Some((idx, t.key.clone(), t.name.clone(), tab_badge(t), t.active, t.key.starts_with("split-"), t.event.clone()))
        })
        .collect();
    let b = row()
        .key(TABS_MORE_KEY)
        .role("button")
        .label(spoken)
        .help(tooltip::unless_touch(tip))
        .h(f::target())
        .pl(9.0)
        .pr(8.0)
        .gap(5.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, -2.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .children((waiting_signins > 0).then(|| signin_overflow_dot(k)))
        .child(text("More").font(TAB_FONT).color(i.muted).group_color(i.text).a11y_hidden())
        .child(icon(&glyphs::CHEVRON_DOWN, 11.0).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(move |_s: &mut App, tx: &mut Tx| open_home_tabs_popup(TABS_MORE_KEY, &entries, tx));
    k.interactive(theme::craft::press(b))
}

/// Single dropdown pill used only when fewer than two Home tabs fit beside `More ▾`.
fn list_tabs_menu(k: &Kit, mail: &Mail, tabs: Vec<crate::mail::strip::Tabbed>) -> El {
    let i = theme::ink(k.dark);
    let in_search = mail.finder().is_some_and(|f| f.split.is_none());
    let chosen = tabs.iter().find(|t| t.active).unwrap_or(&tabs[0]);
    let active_on = chosen.active && !mail.composing_new() && !in_search;
    let badge = tab_badge(chosen);
    let is_attention = chosen.key == "split-needs_you" || chosen.key == "split-signins";
    let count_color = if is_attention && !active_on { i.accent } else { i.muted };
    let waiting_signins: usize = tabs
        .iter()
        .filter(|t| t.key == "split-signins" && !t.active && t.count > 0)
        .map(|t| t.count)
        .sum();
    let mut spoken_parts = vec![chosen.name.clone()];
    if chosen.count > 0 {
        spoken_parts.push(format!("{}{}", chosen.count, if chosen.all { "" } else { " unread" }));
    }
    spoken_parts.push("switch inbox view".to_owned());
    if waiting_signins > 0 {
        spoken_parts.push(format!("{waiting_signins} sign-ins waiting"));
    }
    let spoken = spoken_parts.join(", ");
    let name = chosen.name.clone();
    let chosen_key = chosen.key.clone();
    let entries: Vec<(usize, String, String, Option<usize>, bool, bool, Event)> = tabs
        .into_iter()
        .enumerate()
        .map(|(idx, t)| {
            let is_home = t.key.starts_with("split-");
            let b = tab_badge(&t);
            (idx, t.key, t.name, b, t.active, is_home, t.event)
        })
        .collect();
    let pill = row()
        .key(TABS_MENU_KEY)
        .role("button")
        .label(spoken)
        .help(tooltip::unless_touch(if waiting_signins > 0 {
            format!("Switch inbox view ({waiting_signins} sign-ins waiting)")
        } else {
            "Switch inbox view".to_owned()
        }))
        .h(f::target())
        .pl(10.0)
        .pr(9.0)
        .gap(6.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, -2.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(name).font(TAB_FONT).color(if active_on { i.text } else { i.muted }).group_color(i.text).truncate().shrink().min_w(0.0).a11y_hidden())
        .children(badge.map(|n| turn::digits_for("tab-count", &format!("menu-{chosen_key}"), n, COUNT_FONT, count_color)))
        .children((waiting_signins > 0).then(|| signin_overflow_dot(k)))
        .child(icon(&glyphs::CHEVRON_DOWN, 11.0).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(move |_s: &mut App, tx: &mut Tx| open_home_tabs_popup(TABS_MENU_KEY, &entries, tx));
    let pill = if active_on {
        k.interactive_with(theme::craft::press(pill.fill(i.selected)), rune::Color::TRANSPARENT, i.pressed)
    } else {
        k.interactive(theme::craft::press(pill))
    };
    row().key("list-tabs").center_y().min_w(0.0).shrink().transition(rune::Transition::none()).instant_changes().child(pill)
}

/// Measured rendered width of one Home tab at `pad` and `tight` in the current zoomed coordinate
/// space (`cx.zoom(zoom)` already scales `f::width()` and fonts together).
fn home_tab_rendered_width(mail: &Mail, t: &crate::mail::strip::Tabbed, pad: f32, tight: u8) -> f32 {
    let in_search = mail.finder().is_some_and(|f| f.split.is_none());
    let active = t.active && !mail.composing_new() && !in_search;
    let is_attention = t.key == "split-needs_you" || t.key == "split-signins";
    let badge = tab_badge(t).filter(|_| tight < 2 || active || is_attention);
    let badge_w = badge.map_or(0.0, |n| COUNT_GAP + measure_wide(&crate::mail::dir::grouped(n), COUNT_FONT).ceil());
    2.0 * pad + measure_wide(&t.name, TAB_FONT).ceil() + badge_w
}

/// The inbox's tabs at the list's top (or in the band): keeps every tab that fits cleanly on one
/// line, places only overflowing tabs behind `More ▾` (with an accent dot whenever waiting Sign-ins
/// sit in overflow), and folds to a single dropdown pill only when fewer than two tabs fit.
fn list_tabs(k: &Kit, mail: &Mail) -> Option<El> {
    let tabs = mail.tabs();
    if tabs.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let tight = TIGHT.get();
    let (pad, gap) = if tight > 0 { (TIGHT_PAD, TIGHT_GAP) } else { (TAB_PAD, TAB_GAP) };
    // Keep unread counts on visible tabs when folding (`tight.min(1)`): overflowing tabs already
    // free room, so visible tabs should not drop their counts beside `More ▾`.
    let visible_tight = tight.min(1);
    let widths: Vec<f32> = tabs.iter().map(|t| home_tab_rendered_width(mail, t, pad, visible_tight)).collect();
    let active_idx = tabs.iter().position(|t| t.active).unwrap_or(0);
    let divider_before = tabs.iter().position(|t| !t.key.starts_with("split-")).filter(|&pos| pos > 0);
    let has_waiting_signins = tabs.iter().any(|t| t.key == "split-signins" && !t.active && t.count > 0);
    let plan = plan_tab_overflow(
        &widths,
        gap,
        active_idx,
        TAB_AVAIL.get(),
        WAS_OVERFLOW.get(),
        more_button_wide(has_waiting_signins),
        divider_before,
    );
    WAS_OVERFLOW.set(!matches!(plan, TabOverflow::All));

    match plan {
        TabOverflow::Collapsed => return Some(list_tabs_menu(k, mail, tabs)),
        TabOverflow::Partial { visible, overflow } => {
            let mut r = row().key("list-tabs").role("tablist").focus_group().label("Inbox").gap(gap).center_y().transition(rune::Transition::none()).instant_changes();
            let mut saw_home = false;
            let mut divider_done = false;
            for idx in visible {
                let t = &tabs[idx];
                let is_home = t.key.starts_with("split-");
                if is_home {
                    saw_home = true;
                } else if saw_home && !divider_done {
                    divider_done = true;
                    r = r.child(row().key("tabs-divider").px(DIVIDER_PAD).center().a11y_hidden().child(el().w(DIVIDER_W).h(DIVIDER_H).fill(i.rule)));
                }
                r = r.child(home_tab_pill(k, mail, t, pad, visible_tight));
            }
            r = r.child(home_more_button(k, &tabs, &overflow));
            return Some(r);
        }
        TabOverflow::All => {}
    }

    let mut r = row().key("list-tabs").role("tablist").focus_group().label("Inbox").gap(gap).center_y().transition(rune::Transition::none()).instant_changes();
    let mut saw_home = false;
    let mut divider_done = false;
    for t in &tabs {
        let is_home = t.key.starts_with("split-");
        if is_home {
            saw_home = true;
        } else if saw_home && !divider_done {
            divider_done = true;
            r = r.child(row().key("tabs-divider").px(DIVIDER_PAD).center().a11y_hidden().child(el().w(DIVIDER_W).h(DIVIDER_H).fill(i.rule)));
        }
        r = r.child(home_tab_pill(k, mail, t, pad, tight));
    }
    Some(r)
}

/// Top-bar category tabs for Receipts & Records (`All`, `Invoices`, `Orders`, `Travel`,
/// `Tax/Legal`), matching Home's `list_tabs` anatomy pixel-for-pixel so there is zero nested card
/// inside the email tray.
fn records_tabs(k: &Kit, mail: &Mail) -> Option<El> {
    use crate::mail::receipts_view::is_records_scope;
    // Keyed to `band_scope()` (the list actually on screen) so switching into or out of
    // Receipts & Records never flashes a phantom single-pill title or fights `turn::band_strip`.
    if !is_records_scope(mail.band_scope()) || mail.finder().is_some() {
        return None;
    }
    let snap = mail.receipts_snapshot();
    let view = &snap.view;
    let active_filter = view.effective_filter;
    let i = theme::ink(k.dark);
    let in_search = mail.finder().is_some_and(|f| f.split.is_none());
    let visible = view.category_counts.visible_filters();
    let widths: Vec<f32> = visible
        .iter()
        .map(|&filter| {
            let count = view.category_counts.for_filter(filter);
            let badge_w = if count > 0 { COUNT_GAP + measure_wide(&crate::mail::dir::grouped(count), COUNT_FONT).ceil() } else { 0.0 };
            2.0 * TAB_PAD + measure_wide(filter.label(), TAB_FONT).ceil() + badge_w
        })
        .collect();
    let active_idx = visible.iter().position(|&f| f == active_filter).unwrap_or(0);
    let plan = plan_tab_overflow(&widths, TAB_GAP, active_idx, TAB_AVAIL.get(), WAS_OVERFLOW.get(), more_button_wide(false), None);
    WAS_OVERFLOW.set(!matches!(plan, TabOverflow::All));

    let make_records_popup = |anchor: &'static str, choices: Vec<(usize, crate::mail::receipts_view::ReceiptFilter, usize)>, active_f: crate::mail::receipts_view::ReceiptFilter, tx: &mut Tx| {
        use rune::{PopupItem, PopupMenu};
        let mut menu = PopupMenu::new();
        for (orig_idx, filter, count) in &choices {
            let text = if *count > 0 {
                format!("{}  {}", filter.label(), crate::mail::dir::grouped(*count))
            } else {
                filter.label().to_owned()
            };
            let mut item = PopupItem::new(filter.slug(), text).checked(*filter == active_f);
            if let Ok(sc) = (orig_idx + 1).to_string().parse::<rune::Shortcut>() {
                item = item.key_equivalent(sc);
            }
            menu = menu.item(item);
        }
        tx.popup_menu(menu, anchor, move |s: &mut App, picked, tx| {
            let Some(slug) = picked else { return };
            let Some(&(_, filter, _)) = choices.iter().find(|(_, f, _)| f.slug() == slug) else { return };
            turn::note_nav_source(turn::NavSource::TopTabs);
            tx.color_motion(rune::Spring::NONE);
            if reading(&s.mail) {
                s.send(Event::Back, tx);
            }
            s.mail.receipts_show(|r| r.set_filter(filter));
            turn::tend(&s.mail, tx);
            tx.scroll_to_instant(list::KEY, 0.0, 0.0);
        });
    };

    if matches!(plan, TabOverflow::Collapsed) {
        let active_count = view.category_counts.for_filter(active_filter);
        let active_on = !mail.composing_new() && !in_search;
        let spoken = if active_count > 0 {
            format!("{}, {active_count}, switch category", active_filter.label())
        } else {
            format!("{}, switch category", active_filter.label())
        };
        let choices: Vec<_> = visible.iter().enumerate().map(|(idx, &f)| (idx, f, view.category_counts.for_filter(f))).collect();
        let pill = row()
            .key(RECORDS_MENU_KEY)
            .role("button")
            .label(spoken)
            .help(tooltip::unless_touch("Switch Receipts & Records category".to_owned()))
            .h(f::target())
            .pl(10.0)
            .pr(9.0)
            .gap(6.0)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, -2.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(active_filter.label()).font(TAB_FONT).color(if active_on { i.text } else { i.muted }).group_color(i.text).truncate().shrink().min_w(0.0).a11y_hidden())
            .children((active_count > 0).then(|| text(crate::mail::dir::grouped(active_count)).key("tab-count").font(COUNT_FONT).color(i.muted).a11y_hidden()))
            .child(icon(&glyphs::CHEVRON_DOWN, 11.0).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press_tx(move |_s: &mut App, tx: &mut Tx| make_records_popup(RECORDS_MENU_KEY, choices.clone(), active_filter, tx));
        let pill = if active_on {
            k.interactive_with(theme::craft::press(pill.fill(i.selected)), rune::Color::TRANSPARENT, i.pressed)
        } else {
            k.interactive(theme::craft::press(pill))
        };
        return Some(row().key("records-tabs").center_y().min_w(0.0).shrink().transition(rune::Transition::none()).instant_changes().child(pill));
    }

    let (shown_indices, overflow_indices): (Vec<usize>, Vec<usize>) = match plan {
        TabOverflow::Partial { visible: v, overflow: o } => (v, o),
        _ => ((0..visible.len()).collect(), Vec::new()),
    };
    let mut r = row()
        .key("records-tabs")
        .role("tablist")
        .focus_group()
        .label("Receipts & Records categories")
        .gap(TAB_GAP)
        .center_y()
        .transition(rune::Transition::none())
        .instant_changes();
    for idx in shown_indices {
        let filter = visible[idx];
        let count = view.category_counts.for_filter(filter);
        let active = active_filter == filter && !mail.composing_new() && !in_search;
        let label = if count > 0 {
            format!("{}, {count}", filter.label())
        } else {
            filter.label().to_owned()
        };
        let text_color = if active { i.text } else { i.muted };
        let count_color = if active { i.muted } else { i.faint };
        let b = row()
            .key(format!("records-tab-{}", filter.slug()))
            .role("tab")
            .label(label)
            .focus_selected(active)
            .h(f::target())
            .px(TAB_PAD)
            .gap(COUNT_GAP)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, -2.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(filter.label()).font(TAB_FONT).color(text_color).group_color(i.text).a11y_hidden())
            .children((count > 0).then(|| {
                text(crate::mail::dir::grouped(count))
                    .key("tab-count")
                    .font(COUNT_FONT)
                    .color(count_color)
                    .a11y_hidden()
            }))
            .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                turn::note_nav_source(turn::NavSource::TopTabs);
                tx.color_motion(rune::Spring::NONE);
                if reading(&s.mail) {
                    s.send(Event::Back, tx);
                }
                s.mail.receipts_show(|r| r.set_filter(filter));
                turn::tend(&s.mail, tx);
                tx.scroll_to_instant(list::KEY, 0.0, 0.0);
            });
        let b = if active {
            k.interactive_with(b.fill(i.selected), rune::Color::TRANSPARENT, i.pressed)
        } else {
            k.interactive(b)
        };
        r = r.child(b);
    }
    if !overflow_indices.is_empty() {
        let choices: Vec<_> = overflow_indices.iter().map(|&idx| (idx, visible[idx], view.category_counts.for_filter(visible[idx]))).collect();
        let more = row()
            .key(RECORDS_MENU_KEY)
            .role("button")
            .label("More categories")
            .help(tooltip::unless_touch("More categories".to_owned()))
            .h(f::target())
            .pl(9.0)
            .pr(8.0)
            .gap(5.0)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, -2.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text("More").font(TAB_FONT).color(i.muted).group_color(i.text).a11y_hidden())
            .child(icon(&glyphs::CHEVRON_DOWN, 11.0).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press_tx(move |_s: &mut App, tx: &mut Tx| make_records_popup(RECORDS_MENU_KEY, choices.clone(), active_filter, tx));
        r = r.child(k.interactive(theme::craft::press(more)));
    }
    Some(r)
}

/// Ask as its glyph alone, where the list's column is narrow (Split view).
fn search_glyph(k: &Kit) -> El {
    glyph_button(k, "list-search", &rune_kit::glyphs::SEARCH, "Ask", &keys::primary('k'), false, Event::OpenUnifiedSearch)
}

/// The window's sidebar button where the band has gone: the docked sidebar's toggle, or the
/// three lines that open the drawer.
pub fn sidebar_button(k: &Kit, mail: &Mail) -> El {
    if crate::parts::sidebar::docked(mail) { crate::parts::sidebar::toggle::<App>(k, mail) } else { unread_button(k, mail) }
}

/// How much of the band shows this frame (shell/mod.rs sets it).
pub fn set_band(shown: f32) {
    BAND.set(shown.clamp(0.0, 1.0));
}

pub fn band_shown() -> f32 {
    BAND.get()
}

/// Where the tray starts: under the band, or a gutter from the window's top where the band has
/// gone (the docked sidebar out), on the way between as it comes or goes.
pub fn tray_top(height: f32) -> f32 {
    let (h, _) = head(height);
    let g = theme::depth::outer_gutter();
    (g + (h - g) * BAND.get()).round()
}

/// The band over the tray: as much of it as shows (`band_shown`), fading with it; none once
/// it's gone.
/// The band over the tray, set where it lands: while the docked sidebar comes or goes and the
/// band with it, at the place it has with the sidebar away, its words still as they fade (the
/// tray moving under them), not riding the tray's edge in from the side.
pub fn place_band(band: El, main: f32, mail: &Mail) -> El {
    let side = crate::parts::sidebar::shown_width(mail).round();
    let shown = band_shown();
    if side > 0.0 && shown > 0.0 && shown < 1.0 { band.absolute(-side, 0.0).w(main + side) } else { band.absolute(0.0, 0.0) }
}

pub fn band_over(band: El) -> Option<El> {
    let shown = BAND.get();
    (shown > 0.0).then(|| if shown < 1.0 { band.opacity(shown * shown) } else { band })
}

/// The band's height, and how far down its row of controls sits.
pub fn head(height: f32) -> (f32, f32) {
    // One row on the canvas, in a Mac's window, a browser's tab and full screen alike: a control
    // with the frame's gutter over and under it (theme::BAND). The traffic lights stand in it at
    // its start where the window has them, on the controls' own centre line, and nothing else
    // changes (theme::depth). A phone's page keeps its taller row.
    let (h, top) = if f::phone() && height >= SHORT { (56.0, 4.0) } else { (theme::BAND, 0.0) };
    // Under a phone's status bar.
    let safe = f::safe()[0];
    (h + safe, top + safe)
}

/// The band: its row of controls, set on the list's own edges; all of it drags the window.
fn band(key: &str, chrome: Chrome, last: bool) -> (El, f32) {
    let (h, top) = head(chrome.height);
    // On one row with the traffic lights the controls start past them.
    let lead = if top < 20.0 { lights_lead(chrome) } else { 0.0 };
    let trail = band_trail_pad(chrome, last);
    // The glyph stands over the rows' unread dots, the first word over their senders. Its end is
    // the tray's own edge (before Windows' caption buttons, `trail`), so whatever control ends
    // the bar stands the gutter from the window's side that it stands from the window's top.
    let x = (f::dot_x() - f::target() / 2.0).max(lead);
    let b = row().key(key.to_owned()).transition(rune::Transition::none()).instant_changes().w_full().h(h).pt(top).pl(x).pr(trail).center_y().window_drag();
    // How far the first word starts past the glyph.
    (b, (f::text_x().max(x + f::target()) - x - f::target()).max(0.0))
}

/// Horizontal gap between the `[◧]` sidebar toggle button and the first top-bar tab (`Needs you`)
/// when the docked sidebar is collapsed (`side = 0`) or in Drawer mode.
pub const TOGGLE_TAB_GAP: f32 = 6.0;

/// Window-x where controls clear the macOS traffic lights (0 when no traffic lights sit in the band).
pub(super) fn window_lights_x(lights: f32) -> f32 {
    if lights > 0.0 { lights + LIGHTS_AIR } else { 0.0 }
}

/// Window-x of the `[◧]` toggle button's collapsed resting position beside the macOS traffic lights
/// (or aligned to `sidebar::TOGGLE_LEAD` in fullscreen / non-macOS windows).
pub(crate) fn docked_toggle_lead(chrome: Chrome) -> f32 {
    let (_, top) = head(chrome.height);
    let lights_x = if top < 20.0 { window_lights_x(chrome.lights) } else { 0.0 };
    (theme::depth::outer_gutter() + crate::parts::sidebar::TOGGLE_LEAD).max(lights_x)
}

/// Continuous window-x of the single window-level `[◧]` toggle button at live sidebar width `side`:
/// - At `side = 0.0`: sits cleanly beside the macOS traffic lights (`lead`).
/// - Opening `0 -> 260`: stays planted at `lead` until the sidebar's right edge catches up, then
///   rides 1:1 with the sidebar's right edge out to its right-aligned header resting position
///   (`PINNED - pinned_toggle_inset() - target`).
/// - Closing `260 -> 0`: rides smoothly inward and stops cleanly at `lead`.
pub fn docked_toggle_x(side: f32, lead: f32) -> f32 {
    (side - crate::parts::sidebar::pinned_toggle_inset() - f::target()).max(lead)
}

/// Leading inset (from the mail tray's left edge at window `x = chrome.side + outer_gutter()`) for
/// the top `list-bar`:
/// - **Docked mode (`docked == true`)**: continuously tracks `chrome.side` so the first tab's
///   window-x is `max(closed_tabs_x, chrome.side + outer_gutter() + open_tabs_pl)`. Strictly
///   monotonic across `0 <-> 260`, never dipping beneath the traffic lights or `[◧]` toggle.
/// - **Drawer mode (`docked == false`)**: aligns the inline drawer button (`unread_button`) past
///   the traffic lights / over the unread dot column.
pub(crate) fn tabs_band_pl(chrome: Chrome, docked: bool) -> f32 {
    let (_, top) = head(chrome.height);
    let gutter = theme::depth::outer_gutter();
    if docked {
        let lead = docked_toggle_lead(chrome);
        let closed_tabs_x = lead + f::target() + TOGGLE_TAB_GAP;
        let open_tabs_pl = if theme::depth::flush_canvas() { theme::depth::TRAY } else { 0.0 };
        (closed_tabs_x - (chrome.side + gutter)).max(open_tabs_pl)
    } else {
        let lights = if top < 20.0 { lights_lead(chrome) } else { 0.0 };
        (f::dot_x() - f::target() / 2.0).max(lights)
    }
}

/// Trailing padding for the top bar: `caption_trail` on floating-tray themes, and at least
/// `depth::TRAY` (`12pt`) on flush-canvas themes where the outer right gutter is `0pt`.
fn band_trail_pad(chrome: Chrome, last: bool) -> f32 {
    let (_, top) = head(chrome.height);
    let trail = if top < 20.0 && last { caption_trail(chrome) } else { 0.0 };
    if theme::depth::flush_canvas() { trail.max(theme::depth::TRAY) } else { trail }
}

/// The traffic lights' remaining room at the band's start, from the mail tray's left edge
/// (`chrome.side + outer_gutter()`), shrinking continuously to `0.0` as the docked sidebar covers
/// the traffic lights.
pub(super) fn lights_lead(chrome: Chrome) -> f32 {
    if chrome.lights > 0.0 {
        (chrome.lights + LIGHTS_AIR - chrome.side - theme::depth::outer_gutter()).max(0.0)
    } else {
        0.0
    }
}

/// Between the traffic lights and the band's first control: a hair over the 9 pt the lights keep
/// between themselves, so a well (search's field) stands off them as one more of the group. The
/// first words start a control's 8 pt padding further on, 18 pt from the lights: the same 18 pt
/// the lights keep from the window's top and side.
const LIGHTS_AIR: f32 = 10.0;

/// Whether the band's start is held off by the traffic lights (a Mac's window): its first words
/// then follow the lights, where in a browser's tab or full screen they stand on the rows' text.
fn lit(chrome: Chrome) -> bool {
    let (_, top) = head(chrome.height);
    top < 20.0 && lights_lead(chrome) > f::dot_x() - f::target() / 2.0
}

/// How far the band's first words start past its leading edge: on the rows' text column where
/// nothing holds the band off, at once where the traffic lights do (the old room before them was
/// the folders glyph's, and left the words stranded a glyph's width from the lights).
fn words_lead(chrome: Chrome, gap: f32) -> f32 {
    if lit(chrome) { 0.0 } else { (gap + f::target() - 8.0).max(0.0) }
}

/// The caption buttons' room at the band's end (Windows), from the tray's edge.
fn caption_trail(chrome: Chrome) -> f32 {
    (chrome.trailing - theme::depth::outer_gutter()).max(0.0)
}

/// Where the folders' glyph was at the band's start, in the inbox: how many are unread there, in
/// the band's quiet words ("1,204 unread"), and an account's lasting problem after it in its own
/// words, the stronger tone where only the person can fix it. A press opens the folders drawer
/// as the glyph did (← and G still do), where each account's line has its action (Ryan,
/// 2026-12-02: "get rid of the two dots here… show like how many unread").

/// What starts the band inside `band-start`:
/// - Docked mode (`sidebar::docked(mail) == true`): `None` across the entire `0 <-> 260` slide!
///   The single window-level `[◧]` toggle floats continuously at `docked_toggle_x(side, lead)`
///   (`shell/mod.rs`), and `list-bar`'s continuous `.pl(tabs_band_pl(chrome, true))` reserves its
///   exact space with zero conditional mount/unmount.
/// - Drawer mode (`sidebar::docked(mail) == false`): the three-line drawer button (`unread_button`).
fn lead_button(k: &Kit, mail: &Mail) -> Option<El> {
    if crate::parts::sidebar::docked(mail) {
        None
    } else {
        Some(unread_button(k, mail))
    }
}

fn unread_button(k: &Kit, mail: &Mail) -> El {
    // Three lines, where the unread count was: the folders drawer, as ← and G open it. A bare
    // glyph in the band's muted ink, no key round it; only the pointer gives it a quiet fill.
    let i = theme::ink(k.dark);
    let open = matches!(mail.overlay(), Overlay::Switcher { .. });
    // A problem that lasts, while the drawer that says it is shut (docs/style.md, Notices).
    let trouble = if open { None } else { super::places::lasting(mail) };
    let words = trouble.as_ref().map_or_else(|| "Folders".to_owned(), |(why, _)| format!("Folders · {why}"));
    let b = row()
        .key(FOLDERS_KEY)
        .role("button")
        .label(words.clone())
        .expanded(open)
        .help(if open { String::new() } else { tooltip::unless_touch(tooltip::with_keys(&words, ["←"])) })
        .shortcut_hint(if open { "Esc".to_owned() } else { "←".to_owned() })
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
        .child(icon(&icons::LINES, 16.0).color(if open { i.text } else { i.muted }).group_color(i.text).a11y_hidden())
        .children(trouble.map(|(_, needs)| super::places::trouble_dot(k, needs, f::target(), 16.0)))
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send(Event::ToggleSwitcher, tx));
    k.interactive(theme::craft::press(b))
}

/// Where the folders' sheet starts: under the band, on the tray's own top edge, so it floats over
/// the tray alone and its corners register with the tray's. The band, a Mac's traffic lights in
/// it, stays clear above it. (The sheet used to start a gutter from the window's top with a
/// glyph of its own in the band's row, a point under its top edge and beside the lights.)
pub fn drawer_top(chrome: Chrome) -> f32 {
    head(chrome.height).0
}

/// Display title for a non-Inbox sidebar place (`Receipts & Records`, `Newsletters`,
/// `Everything Else`, `Later`, `All mail`, `Done`, `Starred`, `Drafts`, `Sent`, `Trash`, etc.).
fn place_label(mail: &Mail) -> String {
    let title = mail.title();
    if !title.is_empty() && (title != "Inbox" || mail.at_inbox()) {
        return title;
    }
    mail.directory().scope_title(mail.band_scope())
}

/// Unique key for the top bar strip when viewing a non-Inbox place (or cleanup overlay), locked to
/// `mail.page()` so the strip's vertical crossfade fires on the exact frame the email list turns.
fn place_strip_key(mail: &Mail) -> String {
    if mail.cleaning() {
        return "band-strip-clean".to_owned();
    }
    if mail.screening() {
        return "band-strip-screen".to_owned();
    }
    if mail.suggesting() {
        return "band-strip-suggest".to_owned();
    }
    if mail.reading_places() {
        return "band-strip-reading".to_owned();
    }
    format!("band-strip-{}", mail.page())
}

/// A non-Inbox sidebar place rendered as a single active tab pill in the top bar: exact same
/// height (`f::target()`), horizontal padding (`TAB_PAD`), count gap (`COUNT_GAP`), corner radius
/// (`8.0`), `TAB_FONT` / `COUNT_FONT`, and `i.selected` active surface as `[ Needs you 15 ]`.
fn place(k: &Kit, mail: &Mail) -> El {
    let i = theme::ink(k.dark);
    let name = place_label(mail);
    let unread = mail.band_unread();
    let in_search = mail.finder().is_some_and(|f| f.split.is_none());
    let active = !mail.composing_new() && !in_search;
    let a11y_label = if unread > 0 { format!("{name}, {unread} unread") } else { name.clone() };
    let text_color = if active { i.text } else { i.muted };
    let count_color = if active { i.muted } else { i.faint };
    let pill = row()
        .key("heading")
        .role("tab")
        .label(a11y_label)
        .focus_selected(active)
        .h(f::target())
        .px(TAB_PAD)
        .gap(COUNT_GAP)
        .center_y()
        .min_w(0.0)
        .shrink()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(name.clone()).key("title").font(TAB_FONT).color(text_color).group_color(i.text).truncate().shrink().role("heading").label(name.clone()))
        .children((unread > 0).then(|| text(crate::mail::dir::grouped(unread)).key("unread").font(COUNT_FONT).color(count_color).role("status").label(format!("{unread} unread"))))
        .on_press_tx(move |s: &mut App, tx: &mut Tx| {
            if s.mail.finder().is_some_and(|f| f.split.is_none()) {
                s.send(Event::FindClose, tx);
            } else if reading(&s.mail) {
                s.send(Event::Back, tx);
            }
        });
    let pill = if active {
        k.interactive_with(pill.fill(i.selected), rune::Color::TRANSPARENT, i.pressed)
    } else {
        k.interactive(pill)
    };
    row().key("band-place").role("tablist").label(name).center_y().min_w(0.0).shrink().transition(rune::Transition::none()).instant_changes().child(pill)
}

/// Cached single-line text width measurement for band labels, tabs and counts (avoids repeated
/// HarfRust shaping on every 120 Hz animation and scroll frame).
fn measure_wide(words: &str, font: rune::TextStyle) -> f32 {
    thread_local! {
        static CACHE: std::cell::RefCell<std::collections::HashMap<(String, u32, u32), f32>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    let key = (words.to_owned(), font.size.to_bits(), font.weight.to_bits());
    CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if let Some(&w) = map.get(&key) {
            return w;
        }
        let w = rune::text::measure(words, &[], font, None).0.ceil();
        if map.len() > 256 {
            map.clear();
        }
        map.insert(key, w);
        w
    })
}

/// A tab's side padding, the gap between tabs, count badge metrics, and the divider before custom
/// splits / pinned labels.
const TAB_PAD: f32 = 12.0;
const TAB_GAP: f32 = 6.0;
const COUNT_GAP: f32 = 6.0;
const DIVIDER_W: f32 = 1.0;
const DIVIDER_H: f32 = 14.0;
const DIVIDER_PAD: f32 = 6.0;
/// Every tab's name, the one on screen too: one weight, so only the chosen tab's fill (and the
/// name's ink) says which is chosen (Ryan, 2026-12-02: "the bold stuff is an anti-signal").
const TAB_FONT: rune::TextStyle = ty::UI;
/// Tabular figures for unread badges inside tabs (`ty::META` carries `'tnum' 1`).
const COUNT_FONT: rune::TextStyle = ty::META;

/// How close the tabs stand (`TIGHT`): 1 nearer together, 2 also without the counts of the quiet ones.
const TIGHT_PAD: f32 = 8.0;
const TIGHT_GAP: f32 = 2.0;
thread_local! {
    static TIGHT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    /// Available horizontal width (pt) for the active tab strip this frame (`f32::INFINITY` when
    /// unbounded, e.g. in isolated tab-strip unit tests).
    static TAB_AVAIL: std::cell::Cell<f32> = const { std::cell::Cell::new(f32::INFINITY) };
    /// Previous frame's overflow state, used with `OVERFLOW_SLACK` so live resizing never flickers.
    static WAS_OVERFLOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Measured full-width of the Home tab strip at normal spacing in the active zoomed coordinate space.
fn tabs_wide_scaled(mail: &Mail) -> f32 {
    let tabs = mail.tabs();
    if tabs.is_empty() {
        return 0.0;
    }
    let mut total = 0.0;
    let mut saw_home = false;
    let mut divider_done = false;
    for (idx, t) in tabs.iter().enumerate() {
        if idx > 0 {
            total += TAB_GAP;
        }
        let is_home = t.key.starts_with("split-");
        if is_home {
            saw_home = true;
        } else if saw_home && !divider_done {
            divider_done = true;
            total += 2.0 * DIVIDER_PAD + DIVIDER_W + TAB_GAP;
        }
        total += home_tab_rendered_width(mail, t, TAB_PAD, 0);
    }
    total
}

/// How tight `n` tabs stand when the band has `left` points over with them at their ease: the last ones
/// ran out of sight at 1,000 points wide.
fn tight_for(left: f32, n: usize) -> u8 {
    let nearer = 2.0 * (TAB_PAD - TIGHT_PAD) * n as f32 + (TAB_GAP - TIGHT_GAP) * n.saturating_sub(1) as f32;
    if left >= 0.0 { 0 } else if left + nearer >= 0.0 { 1 } else { 2 }
}

/// A tab's exact width: its name, its padding, and its optional tabular count badge.
pub(crate) fn tab_wide(name: &str, unread: usize) -> f32 {
    let badge = if unread > 0 { COUNT_GAP + measure_wide(&crate::mail::dir::grouped(unread), COUNT_FONT) } else { 0.0 };
    2.0 * TAB_PAD + measure_wide(name, TAB_FONT) + badge
}

/// Total horizontal width of a tab slice, including gaps, count badges, and the optional hairline
/// divider before custom splits / pinned labels.
pub(crate) fn tabs_wide_of(tabs: &[crate::mail::strip::Tabbed]) -> f32 {
    if tabs.is_empty() {
        return 0.0;
    }
    let mut total = 0.0;
    let mut saw_home = false;
    let mut divider_done = false;
    for (idx, t) in tabs.iter().enumerate() {
        if idx > 0 {
            total += TAB_GAP;
        }
        let is_home = t.key.starts_with("split-");
        if is_home {
            saw_home = true;
        } else if saw_home && !divider_done {
            divider_done = true;
            total += 2.0 * DIVIDER_PAD + DIVIDER_W + TAB_GAP;
        }
        total += tab_wide(&t.name, tab_badge(t).unwrap_or(0));
    }
    total
}

fn tabs(k: &Kit, mail: &Mail) -> Option<El> {
    // Their names, the one in view on a quiet pill (no well round them), as the list's own top
    // has them (list_tabs). Crossfade/slide on sidebar place switches is driven by
    // `turn::band_strip` so Home tabs never double-fade or jump on horizontal tab switches.
    let r = list_tabs(k, mail)?;
    if WAS_OVERFLOW.get() {
        return Some(row().key("tabs").min_w(0.0).shrink().transition(rune::Transition::none()).instant_changes().child(r));
    }
    Some(row().key("tabs").min_w(0.0).shrink().scroll_x().scroll_edge_fade(16.0).scroll_margin(16.0).transition(rune::Transition::none()).instant_changes().child(r))
}

/// The band's inner width, between its start (past the traffic lights) and its end (before
/// Windows' caption buttons), and how far its first words start in from that start (`band`).
fn band_inner(chrome: Chrome, last: bool) -> (f32, f32) {
    let (_, top) = head(chrome.height);
    let (lead, trail) = if top < 20.0 { (lights_lead(chrome), if last { caption_trail(chrome) } else { 0.0 }) } else { (0.0, 0.0) };
    let x = (f::dot_x() - f::target() / 2.0).max(lead);
    let gap = (f::text_x().max(x + f::target()) - x - f::target()).max(0.0);
    (f::width() - x - trail, words_lead(chrome, gap))
}

/// What the band over a conversation leaves at its end: past Back and the tabs after it (left
/// aligned, as the list's band has them), and the spacer's 12 pt.
fn side_room(mail: &Mail, chrome: Chrome) -> f32 {
    let (inner, lead) = band_inner(chrome, true);
    (inner - lead - back_wide(&mail.list_name(), lit(chrome)) - 6.0 - tabs_wide(mail) - 12.0).floor().max(0.0)
}

/// The tabs' whole width, as `list_tabs` lays them out.
fn tabs_wide(mail: &Mail) -> f32 {
    tabs_wide_of(&mail.tabs())
}

/// Calm background AI triage status text from `mail.ai`:
/// - Active catch-up / re-triage: `"Catching up 6/14…"` / `"Re-triaging 42/271…"`
/// - Paused with pending/untriaged work: `"AI paused"`
/// - Idle with untriaged threads remaining: `"14 not sorted"`
/// - All caught up & idle: `None`
fn sorting_words(ai: &crate::mail::ai_state::AiState) -> Option<(String, bool, &'static str)> {
    let progress = ai.progress.as_ref();
    let status = ai.status.as_ref();
    let running = ai.is_triage_running();
    let active_mode = ai
        .retriage_in_flight
        .or_else(|| progress.and_then(|p| p.in_flight_mode))
        .or_else(|| status.and_then(|s| s.in_flight_mode));
    let in_flight_done = progress
        .map(|p| p.in_flight_done)
        .or_else(|| status.map(|s| s.in_flight_done))
        .unwrap_or(0);
    let in_flight_total = progress
        .map(|p| p.in_flight_total)
        .or_else(|| status.map(|s| s.in_flight_total))
        .unwrap_or(0);
    let pending = progress
        .map(|p| p.pending)
        .or_else(|| status.map(|s| s.pending_count))
        .unwrap_or(0);
    let untriaged = progress
        .filter(|p| p.total_count > 0 || p.untriaged_count > 0 || p.triaged_count > 0)
        .map(|p| p.untriaged_count)
        .or_else(|| status.map(|s| s.untriaged_count))
        .unwrap_or(0);
    let paused = progress.is_some_and(|p| p.paused) || status.is_some_and(|s| s.paused);
    let reason = progress
        .and_then(|p| p.reason.as_deref())
        .or_else(|| status.and_then(|s| s.reason.as_deref()));

    if running {
        let label = match active_mode {
            Some(inbox_api::TriageRunMode::RetriageAll) if in_flight_total > 0 => format!(
                "Sorting again {}/{}…",
                crate::mail::dir::grouped(in_flight_done as usize),
                crate::mail::dir::grouped(in_flight_total as usize)
            ),
            Some(inbox_api::TriageRunMode::RetriageAll) => "Sorting again…".to_owned(),
            _ if in_flight_total > 0 => format!(
                "Catching up {}/{}…",
                crate::mail::dir::grouped(in_flight_done as usize),
                crate::mail::dir::grouped(in_flight_total as usize)
            ),
            _ if pending > 0 => format!("Catching up {}…", crate::mail::dir::grouped(pending as usize)),
            _ => "Catching up…".to_owned(),
        };
        return Some((label, false, "The AI is sorting. Press for more in Settings › Sorting and AI."));
    }

    // Off is the person's choice (and the default), not something to nag about.
    if reason == Some("off") {
        return None;
    }

    if paused && (pending > 0 || untriaged > 0) {
        let why = match reason {
            Some("budget") => "Today's limit for AI is used up. Press to open Settings › Sorting and AI.",
            Some("auth") => "The AI needs a key. Press to open Settings › Sorting and AI.",
            Some("timeout") => "The AI took too long to answer, so mail is sorted without it for now. Press to open Settings › Sorting and AI.",
            Some("busy") => "macOS is holding Apple Intelligence back, so mail is sorted without it for now. Press to open Settings › Sorting and AI.",
            Some("notReady") => "Apple Intelligence isn't ready, so mail is sorted without it. Press to open Settings › Sorting and AI.",
            Some("offline") => "You're offline, so the AI isn't sorting. Press to open Settings › Sorting and AI.",
            _ => "The AI isn't sorting right now. Press to open Settings › Sorting and AI.",
        };
        return Some(("AI paused".to_owned(), true, why));
    }

    if untriaged > 0 {
        let label = format!("{} not sorted", crate::mail::dir::grouped(untriaged as usize));
        return Some((label, false, "Some mail isn't sorted yet. Press to open Settings › Sorting and AI."));
    }

    None
}

/// Measured width of the calm sorting status indicator in `band-end`, for `line_room`.
fn sorting_wide(mail: &Mail) -> f32 {
    let Some((words, _, _)) = sorting_words(&mail.ai) else {
        return 0.0;
    };
    16.0 + 6.0 + 6.0 + measure_wide(&words, ty::META) + 10.0
}

/// Calm AI triage status pill in `band-end` (and `list-top`): shows active catch-up/re-triage
/// progress, `"N not sorted"`, or `"AI paused"`. Clicking jumps straight to Settings → AI.
/// Solid opaque styling, zero `backdrop_blur`, absent once all threads are triaged and idle.
fn triage_status(k: &Kit, mail: &Mail) -> Option<El> {
    let (words, paused, why) = sorting_words(&mail.ai)?;
    let i = theme::ink(k.dark);
    let running = mail.ai.is_triage_running();
    let dot_color = if running { i.accent } else { i.muted };
    let text_color = if paused { i.muted } else { i.faint };
    let mut pill = row()
        .key("triage-status")
        .role("button")
        .label(words.clone())
        .help(tooltip::unless_touch(why.to_owned()))
        .h(26.0)
        .px(8.0)
        .gap(6.0)
        .mr(10.0)
        .center_y()
        .radius(6.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(el().key("triage-dot").size(6.0, 6.0).radius(3.0).fill(dot_color).a11y_hidden())
        .child(text(words).font(ty::META).color(text_color).a11y_hidden())
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send(Event::OpenSettingsAt("ai-heading"), tx));
    if paused {
        pill = pill.border(1.0, i.rule);
    }
    Some(k.interactive(theme::craft::press(pill)))
}

/// How many conversations have come that aren't in sight: above a list scrolled away from its top,
/// or waiting while the pointer is on a row.
fn news(mail: &Mail) -> usize {
    mail.waiting_new() + if list::scrolled() > 1.0 { mail.arrived() } else { 0 }
}

/// Mail that arrived above while the list is scrolled away from its top, or while the pointer was on
/// a row: the list holds what's on screen, and "3 new" in the band goes there.
fn arrived(k: &Kit, mail: &Mail) -> Option<El> {
    let n = news(mail);
    if n == 0 || mail.finder().is_some() {
        return None;
    }
    let i = theme::ink(k.dark);
    let words = if n == 1 { "1 new conversation".to_owned() } else { format!("{n} new conversations") };
    let b = row()
        .key("new-above")
        .role("button")
        .label(words)
        .h(f::target())
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .cursor(rune::Cursor::Pointer)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .child(icon(&glyphs::CHEVRON_UP, 11.0).color(i.accent).a11y_hidden())
        .child(text(format!("{n} new")).font(weight(ty::META, 520.0)).color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut App, tx: &mut Tx| {
            s.send(Event::SeenTop, tx);
            tx.scroll_to(list::KEY, 0.0, 0.0);
        });
    Some(k.interactive(b))
}

/// The words about the service in the band: what it says, and what is drawn of it.
fn link_words(s: &App) -> Option<(&'static str, &'static str)> {
    let all = s.link_line()?;
    let drawn = if all == crate::words::SERVICE_KEEPS_STOPPING && f::width() < 1100.0 { crate::words::SERVICE_KEEPS_STOPPING_SHORT } else { all };
    Some((all, drawn))
}

/// The service is away (more than 3 s): said in the band, before what ends it.
pub(super) fn away(s: &App, k: &Kit) -> Option<El> {
    let (words, drawn) = link_words(s)?;
    #[cfg(not(target_arch = "wasm32"))]
    if words == crate::words::SERVICE_KEEPS_STOPPING {
        let i = theme::ink(k.dark);
        let line = text(drawn).key("link-line").font(ty::META).color(i.muted).truncate().shrink().min_w(0.0).mr(10.0).role("button").label(words);
        // (In a narrow window the pointer brings the whole sentence.)
        let help = if drawn == words { crate::words::SHOW_REPORTS } else { words };
        return Some(k.interactive(line.help(help).focusable(true).focus_ring(2.0, 1.0, i.accent).cursor(rune::Cursor::Pointer).on_press(|_: &mut App| crate::native::show_reports())));
    }
    Some(text(drawn).key("link-line").font(ty::META).color(theme::ink(k.dark).muted).truncate().shrink().min_w(0.0).mr(10.0).role("status").label(words))
}

/// Horizontal width available inside `list_band` for `band-start`'s tab strip BEFORE subtracting
/// what stands in `band-end` (the right side).
fn band_tab_avail_before_end(s: &App, a: Arrangement, chrome: Chrome) -> f32 {
    let mail = &s.mail;
    let wide = |words: &str, font: rune::TextStyle| measure_wide(words, font);
    let trail = band_trail_pad(chrome, a.side == 0.0);
    let docked = crate::parts::sidebar::docked(mail);
    let inner = f::width() - tabs_band_pl(chrome, docked) - trail;
    let button = if docked { 0.0 } else { f::target() + TOGGLE_TAB_GAP };
    // "3 new" after the tabs or place pill, with the gap before it.
    let n = news(mail);
    let chip = if n > 0 { 14.0 + 16.0 + 11.0 + 5.0 + wide(&format!("{n} new"), weight(ty::META, 520.0)) } else { 0.0 };
    let all_accounts = if mail.past_chosen_account() { 12.0 + wide("All accounts", ty::META).ceil() } else { 0.0 };
    inner - button - chip - all_accounts - 12.0
}

/// Measured width of the static/computed items that sit in `band-end` besides `senders` and
/// `backfill` (whose exact rendered widths are returned alongside their elements).
fn band_end_fixed_wide(s: &App) -> f32 {
    let mail = &s.mail;
    let wide = |words: &str, font: rune::TextStyle| measure_wide(words, font);
    let away = link_words(s).map_or(0.0, |(_, drawn)| wide(drawn, ty::META).ceil() + 10.0);
    let demo = if s.onboard.demo {
        6.0 + 8.0 + wide(crate::onboard::words::DEMO_MAIL, ty::META).ceil() + 24.0 + wide(crate::onboard::words::ADD_YOURS, ty::UI_MEDIUM).ceil()
    } else {
        0.0
    };
    super::split::tail_wide(s) + sorting_wide(mail) + away + demo
}

/// What the list's band has left for the screener's line (parts/clean.rs) once everything else
/// in it has its room: past the sidebar's button and the tabs or active place pill, and before
/// Compose and search's field (split.rs `tail_wide`).
fn line_room(s: &App, a: Arrangement, chrome: Chrome) -> f32 {
    let mail = &s.mail;
    let strip_w = if !mail.sender_overlay() && !mail.tabs().is_empty() {
        tabs_wide_scaled(mail)
    } else {
        tab_wide(&place_label(mail), mail.band_unread())
    };
    band_tab_avail_before_end(s, a, chrome) - band_end_fixed_wide(s) - strip_w
}

thread_local! {
    /// Content signature of `band-end` on the previous render pass, so we can use its exact
    /// laid-out width (`rune::memo::layout_size("band-end")`) whenever the same items stand on the
    /// right, without sticking to a stale wider width on the frame an item leaves or shrinks.
    static LAST_BAND_END_SIG: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Resolve the right-hand width to subtract from `band_tab_avail_before_end`: when `band-end`
/// holds the same items as last frame, take at least its real laid-out width so whatever stands on
/// the right can never push `More ▾` past `band-start`'s clip; on frame 0 or a transition frame,
/// use the exact summed width of the rendered items (`computed_end_w`).
fn resolved_band_end_wide(computed_end_w: f32, measured_end_w: Option<f32>, same_items: bool) -> f32 {
    if same_items {
        measured_end_w.map_or(computed_end_w, |w| w.max(computed_end_w))
    } else {
        computed_end_w
    }
}

/// The list's band: the sidebar's button at its start (when collapsed/drawer), then either the
/// horizontal Home tabs strip or a matching flush-left active tab pill for any non-Inbox sidebar
/// place (Receipts & Records, Newsletters, Everything Else, Later, All mail, Done, Starred,
/// Drafts, Sent, Trash, labels), wrapped in `turn::band_strip` so sidebar place switches crossfade
/// and glide vertically in sync with the email list below.
fn list_band(s: &App, k: &Kit, a: Arrangement, chrome: Chrome) -> El {
    let mail = &s.mail;
    let i = theme::ink(k.dark);
    // The band's row height whether anything's in it or not: a conversation's actions leaving it
    // as one closes stay where they were drawn (an empty end was 0 high, and they dropped 16 pt
    // to its middle on their way out).
    let (senders, senders_w) = match crate::parts::clean::new_senders(s, k, || line_room(s, a, chrome)) {
        Some((el, w)) => (Some(el), w),
        None => (None, 0.0),
    };
    // The screener's line has that room first; the download's then says its least.
    let room = if senders.is_some() || s.onboard.demo { 0.0 } else { line_room(s, a, chrome) };
    let (backfill_el, backfill_w) = match crate::onboard::backfill(s) {
        Some(b) => {
            let (el, w) = crate::onboard::kit::backfill(k, b, room);
            (Some(el), w)
        }
        None => (None, 0.0),
    };
    let triage_el = triage_status(k, mail);
    let away_el = away(s, k);
    let demo_el = s.onboard.demo.then(|| crate::onboard::kit::demo_band(k));
    let tail_el = super::split::band_tail(s, k);

    let computed_end_w = band_end_fixed_wide(s) + senders_w + backfill_w;
    let end_sig = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        triage_el.is_some().hash(&mut h);
        senders.is_some().hash(&mut h);
        senders_w.to_bits().hash(&mut h);
        away_el.is_some().hash(&mut h);
        backfill_el.is_some().hash(&mut h);
        backfill_w.to_bits().hash(&mut h);
        s.onboard.demo.hash(&mut h);
        super::split::tail_wide(s).to_bits().hash(&mut h);
        h.finish()
    };
    let same_items = LAST_BAND_END_SIG.replace(end_sig) == end_sig;
    let measured_end_w = rune::memo::layout_size("band-end").map(|[w, _]| w);
    let end_w = resolved_band_end_wide(computed_end_w, measured_end_w, same_items);

    TIGHT.set(tight_for(line_room(s, a, chrome) - backfill_w, mail.tabs().len()));
    TAB_AVAIL.set((band_tab_avail_before_end(s, a, chrome) - end_w).max(0.0));
    let end = row()
        .key("band-end")
        .h(f::target())
        .center_y()
        .justify_end()
        .transition(rune::Transition::none())
        .instant_changes()
        .children(triage_el)
        .children(senders)
        .children(away_el)
        // The first download, quietly, while the inbox is already in use (onboard::backfill: the
        // engine's numbers).
        .children(backfill_el)
        // A scene's demo mail: what it is, and Add your mail.
        .children(demo_el)
        // Split view's conversation's actions, and the view button (shell/split.rs).
        .children(tail_el);
    let title = crate::parts::clean::title(k, mail);
    let (h, top) = head(chrome.height);
    let trail = band_trail_pad(chrome, a.side == 0.0);
    let docked = crate::parts::sidebar::docked(mail);
    let lead_btn = lead_button(k, mail);
    let has_lead_button = lead_btn.is_some();
    let (strip_key, strip_el) = match tabs(k, mail).filter(|_| title.is_none()) {
        Some(tabs_el) => ("band-strip-home".to_owned(), tabs_el),
        None => match records_tabs(k, mail).filter(|_| title.is_none()) {
            Some(rec_tabs) => {
                let wrap = row().key("tabs").min_w(0.0).shrink().transition(rune::Transition::none()).instant_changes();
                let wrap = if WAS_OVERFLOW.get() { wrap } else { wrap.scroll_x().scroll_edge_fade(16.0).scroll_margin(16.0) };
                ("band-strip-records".to_owned(), wrap.child(rec_tabs))
            }
            None => {
                let pill = match title {
                    Some(clean_title) => {
                        let close_ev = if mail.reading_places() {
                            Event::Reading(crate::mail::reading::Act::Close)
                        } else if mail.cleaning() {
                            Event::Clean(crate::mail::clean::Act::Close)
                        } else if mail.screening() {
                            Event::Screen(crate::mail::screen::Act::Close)
                        } else {
                            Event::Suggest(crate::mail::suggest::Act::Close)
                        };
                        let back = k.interactive(theme::craft::press(
                            row()
                                .key("clean-back")
                                .role("button")
                                .label("Back")
                                .help(tooltip::unless_touch(tooltip::with_keys("Back", ["Esc"])))
                                .shortcut_hint("Esc")
                                .size(f::target(), f::target())
                                .center()
                                .radius(8.0)
                                .focusable(true)
                                .focus_ring(2.0, 1.0, i.accent)
                                .hover_group()
                                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                                .cursor(rune::Cursor::Pointer)
                                .child(icon(&icons::BACK, 14.0).color(i.muted).group_color(i.text).a11y_hidden())
                                .on_press_tx(move |s: &mut App, tx: &mut Tx| s.send(close_ev.clone(), tx)),
                        ));
                        row()
                            .key("band-place-wrap")
                            .gap(4.0)
                            .center_y()
                            .min_w(0.0)
                            .shrink()
                            .transition(rune::Transition::none())
                            .instant_changes()
                            .child(back)
                            .child(
                                row()
                                    .key("band-place")
                                    .h(f::target())
                                    .px(TAB_PAD)
                                    .center_y()
                                    .min_w(0.0)
                                    .shrink()
                                    .radius(8.0)
                                    .fill(i.selected)
                                    .child(clean_title),
                            )
                    }
                    None => place(k, mail),
                };
                (place_strip_key(mail), pill)
            }
        },
    };
    let strip = turn::band_strip(strip_el, &strip_key);
    let strip = if has_lead_button { strip.ml(TOGGLE_TAB_GAP) } else { strip };
    let tabs_bar = row()
        .key("list-bar")
        // A landmark, so F6 stops here between the sidebar and the mail (Rune steps through them).
        .role("banner")
        .label("Top bar")
        .transition(rune::Transition::none())
        .instant_changes()
        .w_full()
        .h(h)
        .pt(top)
        .pl(tabs_band_pl(chrome, docked))
        .pr(trail)
        .center_y()
        .window_drag();
    // Span the full available space up to `band-end` (`grow(1.0)` + `mr(12.0)`) so exiting wide
    // tab strips (`All · Invoices · Orders · Travel · Tax/Legal` or Home tabs) are never sliced
    // horizontally when a narrower single-pill place enters, while `band-end` stays rock-solid.
    let start = row()
        .key("band-start")
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .mr(12.0)
        .shrink()
        .center_y()
        .clip_rounded(0.0)
        .transition(rune::Transition::none())
        .instant_changes()
        .children(lead_btn.map(|b| turn::lead_slot(b).w(f::target()).min_w(f::target()).grow(0.0)))
        .child(strip)
        // The picker names the account that was chosen; this list isn't only its.
        .children(mail.past_chosen_account().then(|| text("All accounts").key("band-every-account").font(ty::META).color(i.muted).ml(12.0).truncate().min_w(0.0).shrink()))
        .children(arrived(k, mail).map(|e| e.ml(14.0).shrink().min_w(0.0)));
    tabs_bar.child(start).child(end)
}

/// The band over the attachment browser: back to where it was opened, its name and how many.
fn files_band(s: &App, k: &Kit, a: Arrangement, chrome: Chrome) -> El {
    let mail = &s.mail;
    let docked = crate::parts::sidebar::docked(mail);
    let (b, is_lit) = if docked {
        let (h, top) = head(chrome.height);
        let trail = band_trail_pad(chrome, a.side == 0.0);
        let bar = row()
            .key("files-bar")
            .role("banner")
            .label("Top bar")
            .transition(rune::Transition::none())
            .instant_changes()
            .w_full()
            .h(h)
            .pt(top)
            .pl(tabs_band_pl(chrome, true))
            .pr(trail)
            .center_y()
            .window_drag();
        (bar, true)
    } else {
        let (bar, _) = band("files-bar", chrome, a.side == 0.0);
        (bar.role("banner").label("Top bar"), lit(chrome))
    };
    // Back as the rest of the app has it ("‹ Inbox", no key round it), then the files' title;
    // at the end Compose and their search, both bare.
    let back = mail.browse_back_name();
    // Back, the title and its count, Compose and the search, with the gaps between them.
    let title = mail.browse_place().map_or(0.0, |p| measure_wide(&p.title, ty::TAB_ON));
    let bare = measure_wide(&back, ty::UI) + title + 180.0 > f::width() - super::dock::caption() - f::target();
    b.child(back_named::<App>(k, back, is_lit, bare))
        .child(crate::parts::browse::title(k, mail).ml(10.0))
        .child(el().key("spacer").grow(1.0).min_w(12.0).a11y_hidden())
        .children(away(s, k))
        .children(sidebar::can_compose(mail).then(|| super::split::compose_button(k).mr(6.0)))
        .child(crate::parts::sidebar::bare_button::<App>(k, "open-find", &glyphs::SEARCH, "Search files", tooltip::with_keys("Search files", ["/"]), &["/"], Event::FindOpen))
}

/// The list's band for what's on screen: the attachment browser's while it's open, else the
/// list's own untouched band (in-card search lives inside the main email tray card).
pub(super) fn list_band_for(s: &App, k: &Kit, a: Arrangement, chrome: Chrome) -> El {
    let mail = &s.mail;
    if mail.browse_place().is_some() {
        files_band(s, k, a, chrome)
    } else {
        list_band(s, k, a, chrome)
    }
}

/// The list, under the band. Under search's results, Cleanup and the screens like it, a
/// conversation or a message being written
/// it stays as it was, out of reach of the keys, the pointer and assistive technology; under a
/// conversation it has faded out, its rows sunk a few points behind it (turn::list_fade, slot),
/// and they slot back up into their places once the conversation has gone.
pub(super) fn list_pane(s: &App, k: &Kit, chrome: Chrome, covered: bool) -> El {
    let mail = &s.mail;
    // A split of the person's own is a page of its own, its results over the whole of it: the
    // mailbox's list isn't built under them (it comes back with its own page).
    let page = mail.page();
    let own = mail.split_shown().is_some() && page.starts_with("own-");
    // Behind the emptied inbox's words, the day's painting (parts/peace.rs): here, not in the list, whose
    // own changes land in one frame.
    let painting = if !own && list::at_zero(mail) { crate::parts::peace::picture(k.dark) } else { None };
    let mut room = col().key("list-room").w_full().h_full().min_h(0.0).children(painting).children((!own).then(|| list::message_list::<App>(k, mail)));
    if mail.finder().is_some() || mail.browse_place().is_some() || mail.sender_overlay() {
        room = room.a11y_hidden().inert();
    }
    // The store couldn't be read: that, where the mail would be, not an empty list (6B1).
    let room = if mail.directory().unreadable || mail.too_old() { places::unreadable(k, mail) } else { room };
    let mut body = col().key("list-body").w_full().grow(1.0).min_h(0.0).child(room);
    // Sent leads with what's on its way; Drafts is the drafts themselves.
    if mail.in_sent() && mail.finder().is_none() && let Some(strip) = places::sending_strip(s, k) {
        body = col().key("list-body-sent").w_full().grow(1.0).min_h(0.0).child(strip).child(body);
    }
    // Left for a place still on its way, their rows stay until its page lands, out of reach.
    if mail.drafts_shown() && mail.finder().is_none() {
        let rows = places::drafts_list(s, k);
        body = body.child(if mail.in_drafts() { rows } else { rows.inert().a11y_hidden() });
    }
    if mail.scheduled_shown() && mail.finder().is_none() {
        let rows = places::scheduled_list(s, k);
        body = body.child(if mail.in_scheduled() { rows } else { rows.inert().a11y_hidden() });
    }
    // Cleanup or the screener over the inbox (parts/clean.rs).
    if mail.sender_overlay() {
        body = body.child(crate::parts::clean::layer(s, k));
    }
    if mail.finder().is_some() {
        body = body.child(places::find_results(s, k));
    }
    // An account whose mail has stopped coming in: said over its list, which looks up to date.
    // One line at a time: what needs putting right goes before what has only changed.
    if mail.browse_place().is_none() && !mail.sender_overlay() && let Some(strip) = places::stopped_strip(s, k).or_else(|| places::sorted_again_strip(s, k)).or_else(|| places::sorted_here_strip(s, k)) {
        body = col().key("list-body-stopped").w_full().grow(1.0).min_h(0.0).child(strip).child(body);
    }
    // The attachment browser takes the list's place, search's too (parts/browse.rs).
    if mail.browse_place().is_some() {
        body = body.child(crate::parts::browse::layer(s, k));
    }
    // An account whose mail isn't coming in is a notice once, then its own line's (Mail::present,
    // app::tend_troubles), and once it has lasted the line over the list (above).
    // The tab's or place's page: what's under the band that belongs to the list on screen, the brief with it.
    let turn_page = turn::page_id(mail);
    let page = turn::page(mail, &turn_page, crate::parts::brief::page(s, k, body));
    // The main landmark: F6 goes from the list to the morning brief and the panes beside it, and
    // comes back to the list it left. The band stands over its top (view), in its own layer.
    let _ = chrome;
    let pane = col().key("list-pane").role("main").label("Mail").w_full().h_full().min_h(0.0).transition(rune::Transition::none()).children(list_top(s, k)).child(turn::pages(page));
    let pane = turn::list_fade(pane, covered);
    if covered { pane.inert().a11y_hidden() } else { pane }
}

/// Between the band's keys, and before the pair of steps at its end.
pub(super) const KEY_GAP: f32 = 6.0;
pub(super) const STEP_GAP: f32 = 14.0;

/// What the conversation's actions take at the band's end, near enough: its agents' commands
/// (OpenCode), Done, Remind me and More, a gap, and Previous and Next.
fn actions_wide(mail: &Mail) -> f32 {
    let t = f::target();
    let agents: f32 = crate::contributed::hovering(mail).iter().map(|e| measure_wide(e.hover.as_deref().unwrap_or(""), ty::META) + 16.0).sum();
    let agents = if agents > 0.0 { agents + 4.0 } else { 0.0 };
    // Keys, 6 pt apart (reader_actions), a wider gap, and the pair of steps; then the view key
    // after another (shell/split.rs).
    agents + t + STEP_GAP + 2.0 * t + KEY_GAP + STEP_GAP + t
}

/// Whether the band over a conversation keeps the tabs, with the conversation's actions after
/// them: the list's band had them, and its end has room for the actions (a narrow window gives
/// the tabs' place up to its actions, as it did before).
fn pills_stay(s: &App, chrome: Chrome) -> bool {
    let mail = &s.mail;
    !mail.tabs().is_empty() && mail.finder().is_none() && !mail.sender_overlay() && side_room(mail, chrome) >= actions_wide(mail)
}

/// Back, where the unread count was and in its words' type: "‹ Important", the list's name,
/// the chevron over the rows' unread dots and the name where the count's first figure stood.
fn back_button<S: Host>(k: &Kit, mail: &Mail, lit: bool) -> El {
    back_named::<S>(k, mail.list_name(), lit, false)
}

/// Back's chevron, the gap after it and its padding before it (`back_named`).
const CHEVRON: f32 = 14.0;
const BACK_GAP: f32 = 4.0;
const BACK_PAD: f32 = 6.0;

/// Back's width, its hang over the rows' dots taken off (`back_named`).
fn back_wide(place: &str, lit: bool) -> f32 {
    let hang = if lit { 0.0 } else { 8.0 - BACK_PAD - CHEVRON - BACK_GAP };
    hang + BACK_PAD + CHEVRON + BACK_GAP + measure_wide(place, ty::UI) + 8.0
}

/// "‹ Place": Back, named for where it goes.
/// `bare`: the chevron alone, where the word would leave the page's own title no room.
fn back_named<S: Host>(k: &Kit, place: String, lit: bool, bare: bool) -> El {
    let i = theme::ink(k.dark);
    const GAP: f32 = BACK_GAP;
    const PAD: f32 = BACK_PAD;
    let b = row()
        .key("band-back")
        .role("button")
        .label(format!("Back to {place}"))
        // It shows where it goes; the tooltip adds only its key.
        .help(if bare { format!("Back to {place}") } else { tooltip::unless_touch(tooltip::keys(["Esc"])) })
        .shortcut_hint("Esc".to_owned())
        .h(f::target())
        .pl(PAD)
        .pr(8.0)
        // The chevron hangs out over the rows' unread dots; past the traffic lights it has no
        // room to, and the button starts where the band does.
        .ml(if lit { 0.0 } else { 8.0 - PAD - CHEVRON - GAP })
        .gap(GAP)
        .min_w(0.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&icons::BACK, CHEVRON).color(i.muted).group_color(i.text).a11y_hidden())
        .children((!bare).then(|| text(place).font(ty::UI).color(i.muted).group_color(i.text).truncate().shrink().min_w(0.0).a11y_hidden()))
        .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::Back, tx));
    k.interactive(b)
}

/// The conversation's actions, at the band's end: the agents' commands (OpenCode), what's dealt
/// with at a glance (Done, Remind me), More, and Previous and Next. Keyed reader-bar, the bar
/// they had of their own before the band stayed (polish gate's opencode check).
fn reader_actions(s: &App, k: &Kit) -> Option<El> {
    let mail = &s.mail;
    let key = mail.open_key().or_else(|| mail.split_key()).filter(|_| !mail.composing_new())?;
    reader_actions_for::<App>(k, mail, key, true)
}

/// The actions of conversation `key`, as the reader header ends with them. `steps`: Previous and
/// Next (`↑` / `↓`) after any agent buttons.
pub(super) fn reader_actions_for<S: Host>(k: &Kit, mail: &Mail, key: &inbox_api::Key, steps: bool) -> Option<El> {
    mail.summary(key)?;
    // The agents' commands for this conversation (OpenCode), where the list's rows laid them
    // over their time under the pointer.
    let agents = crate::parts::agents::hover_buttons::<S>(k, mail, key);
    let step_el = if steps { actions::step_buttons::<S>(k, mail) } else { None };
    if agents.is_none() && step_el.is_none() {
        return None;
    }
    let has_agents = agents.is_some();
    let mut b = row().key("reader-bar").role("toolbar").label("Conversation").gap(KEY_GAP).center_y().transition(turn::reader_actions());
    b = b.children(agents);
    // Later (Clock), Done and More live in the last card's footer (parts/thread.rs `reply_box`);
    // H, E, ⌘K and the keys still do them from anywhere.
    // Previous and next; where it stands ("7 of 30") is in their names, not beside them.
    if let Some(p) = step_el {
        if has_agents {
            b = b.child(el().w(STEP_GAP - 2.0 * KEY_GAP).a11y_hidden());
        }
        b = b.child(p);
    }
    Some(b)
}

/// The band over a conversation (or a new message): the list's band, kept. The pills stay
/// centred on the split it came from, the unread count's place is Back to it, and the
/// conversation's actions are at its end, where the list's passing lines were (Ryan, 2026-12-02:
/// "we lose this up here… no structure carries over"). A window too narrow for the pills and the
/// actions both gives the pills' place up, and a short one puts the subject there, as before.
fn reading_band(s: &App, k: &Kit, a: Arrangement, chrome: Chrome) -> El {
    let mail = &s.mail;
    let i = theme::ink(k.dark);
    let (b, gap) = band("list-bar", chrome, a.side == 0.0);
    let lead = words_lead(chrome, gap);
    let back = back_button::<App>(k, mail, lit(chrome));
    let end = row().key("band-end").center_y().justify_end().animated_changes().children(away(s, k)).children(reader_actions(s, k)).children(super::split::toggle(s, k).map(|b| b.ml(STEP_GAP)));
    match tabs(k, mail).filter(|_| pills_stay(s, chrome)) {
        Some(tabs) => {
            // Back, then the tabs beside it, as the list's band has them after its button.
            let start = row().key("band-start").min_w(0.0).shrink().center_y().clip_rounded(0.0).pl(lead).child(turn::lead_slot(back.min_w(0.0))).child(tabs.ml(6.0));
            b.child(start).child(el().key("spacer").grow(1.0).min_w(12.0).a11y_hidden()).child(end)
        }
        None => {
            let subject = mail.open_key().filter(|_| chrome.height < SHORT && !mail.composing_new()).map(|key| thread::conversation_title(mail, key, mail.summary(key)));
            b.child(row().key("band-start").center_y().min_w(0.0).shrink().pl(lead).child(turn::lead_slot(back)))
                .children(subject.map(|t| text(t.clone()).key("band-subject").font(weight(ty::UI, 600.0)).color(i.text).truncate().shrink().min_w(0.0).ml(6.0).role("heading").level(1).label(t.clone()).help_when_truncated(t)))
                .child(el().key("spacer").grow(1.0).min_w(8.0).a11y_hidden())
                .child(end)
        }
    }
}

/// The conversation, or a new message, in the list's place, under the band: it fades in over
/// the list as it opens, whole and still, and out as it closes (turn::page_fade).
fn reader_pane(s: &App, k: &Kit, chrome: Chrome) -> El {
    let mail = &s.mail;
    // A short window has the subject beside Back, in the page's own top row.
    let short = chrome.height < SHORT && !mail.composing_new();
    let subject = mail.open_key().filter(|_| short).map(|key| thread::conversation_title(mail, key, mail.summary(key)));
    let base = if mail.on_feed() { Layout::Column.feed() } else { Layout::Column.reader() };
    let look = crate::layout::ReaderLook { title_in_band: short, ..base };
    let body = if mail.composing_new() {
        compose::new_page::<App>(k, mail, &s.composer, look)
    } else if mail.sched_open() && !matches!(mail.selection(), crate::mail::Selection::Reading { .. }) {
        match places::sched_cursor(s) {
            Some(o) => compose::scheduled_page::<App>(k, mail, o, look),
            None => el(),
        }
    } else if let Some(key) = mail.open_key() {
        thread::thread_view::<App>(k, mail, &s.html, &s.composer, key, look)
    } else {
        el()
    };
    // It fades in whole as it comes, and out as it goes; inside it, the next conversation and
    // everything else are cuts (shell/turn.rs).
    turn::page_fade(col().key("reader-pane"))
        .instant_changes()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .min_h(0.0)
        .children(reader_top(s, k, false, subject))
        .child(col().key("reader-body").w_full().grow(1.0).min_h(0.0).child(body))
}

/// Icon-only Back (`<`) for Split view's reader pane: no text label beside it, quiet fill under
/// the pointer, closes the open email and returns cleanly to the inbox view (`Event::Back`).
fn back_icon_button<S: Host>(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key("reader-back")
        .role("button")
        .label("Back")
        .help(tooltip::unless_touch(tooltip::with_keys("Back", ["Esc"])))
        .shortcut_hint("Esc".to_owned())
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
        .child(icon(&icons::BACK, 16.0).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::Back, tx));
    k.interactive(theme::craft::press(b))
}

/// The air between the page's top row of controls (Back, the steps) and the tray's edges.
const READER_TOP_IN: f32 = 10.0;
/// The row over a conversation (Back, the steps): the conversation has the rest of the tray.
pub fn reader_top_height() -> f32 {
    f::target() + 2.0 * READER_TOP_IN
}

/// Builds the reader pane's top header row for any `Host`:
/// - Zen mode (`beside == false`): `< <Place>` back button (with label) on top-left and `↑`/`↓`
///   prev/next steppers on top-right.
/// - Split view (`beside == true`): icon-only `<` back button (no text label) on top-left and
///   `↑`/`↓` prev/next steppers on top-right.
///
/// `subject`: the conversation's, where a short window has no room for its title over the messages.
fn reader_top_row<S: Host>(k: &Kit, mail: &Mail, beside: bool, subject: Option<String>) -> El {
    let i = theme::ink(k.dark);
    let lead = if beside { back_icon_button::<S>(k) } else { back_button::<S>(k, mail, true) };
    let key = if beside {
        mail.split_key()
    } else {
        mail.open_key().or_else(|| mail.split_key())
    };
    let actions = key
        .filter(|_| !mail.composing_new())
        .and_then(|key| reader_actions_for::<S>(k, mail, key, true));
    // The same air above, before and after its controls: Back in the page's top left corner and
    // the steps in its top right, each `READER_TOP_IN` from the tray's edges. Where the window's
    // sidebar button stands over the page (the band gone), Back comes after it.
    let (_, reach) = TOP_ROW.get();
    let start = if beside || reach == 0.0 { READER_TOP_IN } else { reach + 8.0 };
    row()
        .key("reader-top")
        .w_full()
        .h(reader_top_height())
        .pl(start)
        .pr(READER_TOP_IN)
        .center_y()
        .transition(rune::Transition::none())
        .child(lead)
        .children(subject.map(|t| text(t.clone()).key("reader-subject").font(weight(ty::UI, 600.0)).color(i.text).truncate().shrink().min_w(0.0).ml(10.0).role("heading").level(1).label(t.clone()).help_when_truncated(t)))
        .child(el().grow(1.0).min_w(12.0).a11y_hidden())
        .children(actions)
}

/// Reader pane header controls (`reader_top_row` bound to `App`).
pub(super) fn reader_top(s: &App, k: &Kit, beside: bool, subject: Option<String>) -> Option<El> {
    Some(reader_top_row::<App>(k, &s.mail, beside, subject))
}

pub fn view(s: &App, k: &Kit, chrome: Chrome) -> El {
    // The first run, until an account of the person's own is here (onboard/: its tick shows it
    // whenever the directory has none).
    if let Some(page) = crate::onboard::view(s, k, chrome) {
        return page;
    }
    // Split view: the list in a column, the conversation beside it (shell/split.rs).
    if super::split::active(s) {
        return super::split::view(s, k, chrome);
    }
    let a = arrange(s, chrome.width);
    // Both 2-line list rows and the reader lay out for the width they have this frame.
    s.mail.set_list_pane_width(a.main);
    crate::parts::rows::split_row::set_pane_width(a.main);
    thread::set_pane_now(Some(a.main));
    let shown = reader_visible(s);
    // One band over the list and the conversation alike, so what's in it stays put as a
    // conversation opens and closes (reading_band). First in the tree, for the keys, and
    // painted over the panes.
    // Reading or writing in the list's place keeps the list's band (the sidebar's button, the
    // tabs, Compose and Search) where it was; Back and the steps are at the page's own top
    // (reader_top).
    let _ = reading_band;
    let band = list_band_for(s, k, a, chrome);
    let head = tray_top(chrome.height);
    let flush = theme::depth::flush_canvas();
    let side_open = chrome.side > 0.0;
    let gutter = theme::depth::outer_gutter();
    // The tray (tier 1): its ground and hairline, then what it holds, clipped a hair inside the
    // hairline so nothing in it (a day's heading held at the top, a designed message's own
    // ground) ever paints over the edge. Flush-canvas themes (`T3 Code`) sit flush to top/right/bottom
    // from `y = 0` (behind the top bar) with square `[0.0; 4]` corners along the vertical seam.
    let ground = if flush {
        theme::depth::flush_tray(el().key("tray").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).transition(rune::Transition::none()).instant_changes(), k.dark, side_open).a11y_hidden()
    } else {
        theme::depth::tray(el().key("tray").pin(Some(0.0), Some(head), Some(0.0), Some(0.0)).transition(rune::Transition::none()).instant_changes(), k.dark).a11y_hidden()
    };
    let mut held = if flush {
        el().key("tray-held").pin(Some(0.0), Some(head), Some(0.0), Some(0.0)).clip_rounded(0.0).transition(rune::Transition::none()).instant_changes().child(list_pane(s, k, chrome, shown).absolute(0.0, 0.0))
    } else {
        el().key("tray-held").pin(Some(1.0), Some(head + 1.0), Some(1.0), Some(1.0)).clip_rounded(theme::depth::TRAY - 1.0).transition(rune::Transition::none()).instant_changes().child(list_pane(s, k, chrome, shown).absolute(0.0, 0.0))
    };
    if turn::reader_cut() {
        held = held.child_exit(rune::Transition::none());
    }
    if shown {
        held = held.child(reader_pane(s, k, chrome));
    }
    let main = el().key("main").w(a.main).h_full().min_w(0.0).transition(rune::Transition::none()).instant_changes().children(band_over(band).map(|b| place_band(b, a.main, &s.mail).paint_order(1))).child(ground).child(held);
    // The canvas (tier 0) is the window's own fill (shell/mod.rs): floating-tray themes inset the
    // tray by `gutter`, while flush-canvas themes sit flush to the window's top, right, and bottom.
    let split = row()
        .key("split")
        .w_full()
        .h_full()
        .px(gutter)
        .pb(if flush { f::safe()[2] } else { gutter + f::safe()[2].min(gutter) })
        .transition(rune::Transition::none())
        .instant_changes()
        .child(main);
    // Arriving from the first run's last step: the inbox rises in as the page lifts away.
    if s.onboard.arriving {
        return split.transition(rune::Transition::offset(0.0, 22.0).combined(rune::Transition::opacity()).springs(rune::SpringPair::new(rune::Spring::new(0.6, 0.0), rune::Spring::NONE))).enter_delay(if turn::reduced() { 0.0 } else { 0.2 });
    }
    split
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::strip::Tabbed;

    fn tab(key: &str, name: &str, count: usize) -> Tabbed {
        Tabbed { key: key.to_owned(), name: name.to_owned(), active: false, count, all: false, event: Event::Back }
    }

    #[test]
    fn tab_wide_includes_count_badge_and_divider() {
        let bare = tab_wide("Needs you", 0);
        let with_count = tab_wide("Needs you", 12);
        assert!(with_count > bare + COUNT_GAP, "expected count badge to expand tab_wide ({with_count} vs {bare})");

        let four_home = vec![
            tab("split-needs_you", "Needs you", 4),
            tab("split-updates", "Updates", 0),
            tab("split-new_people", "New people", 2),
            tab("split-waiting_on", "Waiting on", 0),
        ];
        let w_home = tabs_wide_of(&four_home);
        let mut with_pin = four_home.clone();
        with_pin.push(tab("pin-vip", "VIP", 1));
        let w_pin = tabs_wide_of(&with_pin);
        let expected_extra = TAB_GAP + 2.0 * DIVIDER_PAD + DIVIDER_W + TAB_GAP + tab_wide("VIP", 1);
        assert!((w_pin - w_home - expected_extra).abs() < 0.01);
    }

    #[test]
    fn tabs_band_pl_aligns_flush_when_docked_and_clears_traffic_lights_when_closed() {
        f::set_width(1000.0);
        f::set_safe([0.0; 4]);
        f::set_touch(false);
        theme::set(theme::Look::default());

        // 1. Docked sidebar open (`side == 260`): flush with floating tray left edge (`0.0`).
        let docked_open = Chrome { lights: 78.0, trailing: 0.0, width: 1000.0, height: 820.0, side: sidebar::PINNED };
        assert_eq!(tabs_band_pl(docked_open, true), 0.0);

        // 2. Docked sidebar collapsed on macOS windowed (`lights == 78.0`, `side == 0.0`): clears
        //    traffic lights + `[◧]` toggle + `TOGGLE_TAB_GAP`.
        let mac_closed = Chrome { lights: 78.0, trailing: 0.0, width: 1240.0, height: 820.0, side: 0.0 };
        let expected_lights = lights_lead(mac_closed);
        assert!(expected_lights >= 78.0, "expected lights_lead to clear macOS traffic lights, got {expected_lights}");
        assert_eq!(
            tabs_band_pl(mac_closed, true),
            docked_toggle_lead(mac_closed) + f::target() + TOGGLE_TAB_GAP - theme::depth::outer_gutter()
        );
        // Drawer mode (`docked == false`): aligns inline drawer button past traffic lights.
        assert_eq!(tabs_band_pl(mac_closed, false), expected_lights);

        // 3. Fullscreen (`lights == 0.0`, `side == 0.0`): matches toggle lead + button + gap when
        //    docked, and unread-dot alignment in drawer mode.
        let fullscreen_closed = Chrome { lights: 0.0, trailing: 0.0, width: 1240.0, height: 820.0, side: 0.0 };
        assert_eq!(tabs_band_pl(fullscreen_closed, true), sidebar::TOGGLE_LEAD + f::target() + TOGGLE_TAB_GAP);
        assert_eq!(tabs_band_pl(fullscreen_closed, false), f::dot_x() - f::target() / 2.0);
    }

    #[test]
    fn t3code_flush_canvas_clears_top_left_corner_and_keeps_existing_themes_unchanged() {
        f::set_width(1000.0);
        f::set_safe([0.0; 4]);
        f::set_touch(false);

        let docked_open = Chrome { lights: 78.0, trailing: 0.0, width: 1000.0, height: 820.0, side: sidebar::PINNED };
        let mac_closed = Chrome { lights: 78.0, trailing: 0.0, width: 1240.0, height: 820.0, side: 0.0 };

        // Existing themes keep floating tray gutter (8pt) and 0pt extra band padding when open.
        for base in [inbox_core::Theme::OpenCode, inbox_core::Theme::Soft, inbox_core::Theme::Avec] {
            theme::set(theme::Look { dark: true, theme: theme::ThemeRef::built_in(base), accent: base.accent(), contrast: false, dates: (0, 0) });
            assert_eq!(theme::depth::outer_gutter(), theme::depth::GUTTER);
            assert_eq!(tabs_band_pl(docked_open, true), 0.0);
            assert_eq!(band_trail_pad(docked_open, true), 0.0);
            assert_eq!(lights_lead(mac_closed), 78.0 + LIGHTS_AIR - theme::depth::GUTTER);
            assert_eq!(tabs_band_pl(mac_closed, false), 78.0 + LIGHTS_AIR - theme::depth::GUTTER);
            assert_eq!(tabs_band_pl(mac_closed, true), 78.0 + LIGHTS_AIR + f::target() + TOGGLE_TAB_GAP - theme::depth::GUTTER);
        }

        // T3 Code flush-canvas drops outer gutter to 0pt, insets docked tabs/tail by 12pt, and
        // still clears macOS traffic lights + toggle when collapsed.
        theme::set(theme::Look { dark: true, theme: theme::ThemeRef::built_in(inbox_core::Theme::T3Code), accent: inbox_core::Theme::T3Code.accent(), contrast: false, dates: (0, 0) });
        assert_eq!(theme::depth::outer_gutter(), 0.0);
        assert_eq!(tabs_band_pl(docked_open, true), theme::depth::TRAY);
        assert_eq!(band_trail_pad(docked_open, true), theme::depth::TRAY);
        assert_eq!(lights_lead(mac_closed), 78.0 + LIGHTS_AIR);
        assert_eq!(tabs_band_pl(mac_closed, false), 78.0 + LIGHTS_AIR);
        assert_eq!(tabs_band_pl(mac_closed, true), 78.0 + LIGHTS_AIR + f::target() + TOGGLE_TAB_GAP);

        // Reset global look to default so sibling tests see OpenCode.
        theme::set(theme::Look::default());
    }

    #[test]
    fn non_inbox_place_renders_as_flush_left_active_tab_pill() {
        f::set_width(1000.0);
        f::set_safe([0.0; 4]);
        f::set_touch(false);

        let mut mail = Mail::new(
            inbox_core::Settings::default(),
            inbox_core::LocalClock::new(1_700_000_000_000, 0),
            &std::collections::HashMap::new(),
        );
        let newsletters = inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:newsletters".to_owned()));
        let _ = mail.step(Event::SetScope(newsletters), 0.0);
        assert_eq!(place_label(&mail), "Newsletters");

        for (scope, expected) in [
            (inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:records".to_owned())), "Receipts & Records"),
            (inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:everything_else".to_owned())), "Other"),
            (inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@live".to_owned())), "All mail"),
            (inbox_core::MailScope::Starred, "Starred"),
            (inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:newsletters".to_owned())), "Newsletters"),
        ] {
            let _ = mail.step(Event::SetScope(scope), 1.0);
            assert_eq!(place_label(&mail), expected);
        }

        struct PillState {
            mail: Mail,
        }
        fn pill_view(s: &PillState, cx: &mut rune::Cx<PillState>) -> El {
            let settings = s.mail.settings();
            let look = theme::begin(cx, true, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(look);
            let chrome = Chrome { lights: 0.0, trailing: 0.0, width: 1000.0, height: 820.0, side: sidebar::PINNED };
            let (h, top) = head(chrome.height);
            row()
                .key("list-bar")
                .w(1000.0)
                .h(h)
                .pt(top)
                .pl(tabs_band_pl(chrome, true))
                .center_y()
                .child(turn::band_strip(place(&k, &s.mail), &place_strip_key(&s.mail)))
        }

        let mut rt = rune::Runtime::new(
            PillState { mail },
            pill_view,
            (1000.0, 50.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        rt.frame(0.5);

        let pill = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("heading"))
            .expect("non-Inbox place must render active tab pill");
        assert!(pill.rect[0].abs() < 0.5, "place pill must be flush-left at x=0, got {}", pill.rect[0]);
        assert!((pill.rect[3] - f::target()).abs() < 0.5, "place pill must match tab height ({}), got {}", f::target(), pill.rect[3]);
        let expected_w = tab_wide("Newsletters", 0);
        assert!((pill.rect[2] - expected_w).abs() < 2.0, "place pill width ({}) should match tab_wide ({expected_w})", pill.rect[2]);
    }

    #[test]
    fn sorting_status_reads_triage_progress() {
        let mut ai = crate::mail::ai_state::AiState::default();
        ai.progress = Some(inbox_api::TriageProgress { active: false, pending: 0, untriaged_count: 0, ..Default::default() });
        assert!(sorting_words(&ai).is_none());

        ai.progress = Some(inbox_api::TriageProgress {
            active: true,
            pending: 8,
            in_flight_mode: Some(inbox_api::TriageRunMode::CatchUp),
            in_flight_done: 6,
            in_flight_total: 14,
            ..Default::default()
        });
        assert!(matches!(sorting_words(&ai), Some((ref w, false, _)) if w == "Catching up 6/14…"));

        ai.progress = Some(inbox_api::TriageProgress {
            active: true,
            pending: 229,
            in_flight_mode: Some(inbox_api::TriageRunMode::RetriageAll),
            in_flight_done: 42,
            in_flight_total: 271,
            ..Default::default()
        });
        assert!(matches!(sorting_words(&ai), Some((ref w, false, _)) if w == "Sorting again 42/271…"));

        ai.progress = Some(inbox_api::TriageProgress { active: false, pending: 7, paused: true, reason: Some("budget".into()), ..Default::default() });
        assert!(matches!(sorting_words(&ai), Some((ref w, true, _)) if w == "AI paused"));

        // Off is the default and a choice: no pill about it.
        ai.progress = Some(inbox_api::TriageProgress { active: false, pending: 7, paused: true, reason: Some("off".into()), total_count: 271, untriaged_count: 14, ..Default::default() });
        assert!(sorting_words(&ai).is_none());

        ai.progress = Some(inbox_api::TriageProgress { active: false, pending: 0, paused: false, total_count: 271, triaged_count: 257, untriaged_count: 14, ..Default::default() });
        assert!(matches!(sorting_words(&ai), Some((ref w, false, _)) if w == "14 not sorted"));
    }

    #[test]
    fn search_screen_names_back_button_search_hovers_rows_and_exits_on_home_tab_click() {
        let mut mail = Mail::new(
            inbox_core::Settings::default(),
            inbox_core::LocalClock::new(1_700_000_000_000, 0),
            &std::collections::HashMap::new(),
        );
        let _ = mail.step(Event::SetTab(inbox_core::views::HOME_NEEDS_YOU), 0.0);
        let _ = mail.step(Event::FindWith("invoice".to_owned()), 1.0);
        assert!(mail.finder().is_some());

        // 1. Reader back button label uses `mail.list_name()`, which must be "Search".
        assert_eq!(mail.list_name(), "Search");

        // 2. Hovering a Search result row highlights it with `RowState::Focused` even while the
        //    search field has focus (`typing_search()`).
        let item = crate::mail::Item::Thread(inbox_api::Key::new("acct", "t-1"));
        let _ = mail.step(Event::Hover(item.clone(), [120.0, 220.0]), 2.0);
        assert_eq!(crate::parts::list::state_of(&mail, Some(&item)), crate::parts::rows::RowState::Focused);

        // 3. Opening a thread from Search keeps `list_name() == "Search"`, and `Event::Back`
        //    returns cleanly to Search results.
        let _ = mail.step(Event::Activate(item), 3.0);
        assert!(mail.open_key().is_some());
        assert_eq!(mail.list_name(), "Search");
        let _ = mail.step(Event::Back, 4.0);
        assert!(mail.open_key().is_none());
        assert!(mail.finder().is_some());

        // 4. Clicking even the previously active Home tab exits Search cleanly.
        let _ = mail.step(Event::SetTab(inbox_core::views::HOME_NEEDS_YOU), 5.0);
        assert!(mail.finder().is_none());
    }

    #[test]
    fn split_view_reader_header_shows_icon_only_back_and_steppers_while_zen_keeps_label() {
        struct HeaderHost {
            mail: Mail,
            beside: bool,
        }
        impl Host for HeaderHost {
            fn mail(&self) -> &Mail { &self.mail }
            fn send(&mut self, event: Event, _tx: &mut Tx) { let _ = self.mail.step(event, 1.0); }
            fn send_quiet(&mut self, event: Event) { let _ = self.mail.step(event, 1.0); }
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

        fn make_summary(id: &str, subject: &str, date: i64) -> inbox_api::Summary {
            inbox_api::Summary {
                key: inbox_api::Key::new("acct", id),
                facts: inbox_api::Card {
                    account: "acct".into(),
                    id: id.into(),
                    subject: subject.into(),
                    sender: "Alex".into(),
                    sender_address: Some("alex@example.com".into()),
                    preview: format!("Preview for {subject}"),
                    date,
                    unread: false,
                    unread_count: 0,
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
                fresh: false,
                impostor: None,
                warning: None,
                signin: None,
                pinned: false,
                watched: false,
                reply_all: false,
                triage: None,
            }
        }

        fn header_view(s: &HeaderHost, cx: &mut rune::Cx<HeaderHost>) -> El {
            let settings = s.mail.settings();
            let look = theme::begin(cx, true, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(look);
            col()
                .key("reader-frame")
                .w(640.0)
                .h(200.0)
                .child(reader_top_row::<HeaderHost>(&k, &s.mail, s.beside, None))
        }

        let clock = inbox_core::LocalClock::new(1_700_000_000_000, 0);
        let mut mail = Mail::new(inbox_core::Settings::default(), clock, &std::collections::HashMap::new());
        mail.set_split_wide(true);
        let dir = inbox_api::DirectoryPage {
            repairing: false,
            network: inbox_api::NetworkPath::default(),
            download_anyway: false, leaves_replies: true,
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
                    id: "acct".into(),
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
            inbox: inbox_api::Count { total: 2, unread: 0 },
            provider_inbox: None, needs_you: vec![],
            provider_starred: None,
            starred: inbox_api::Count { total: 0, unread: 0 },
        };
        mail.engine_ready();
        let _ = mail.answer(crate::mail::Req::Directory, Ok(inbox_api::Answer::Directory(dir)), 0.0);
        let k1 = inbox_api::Key::new("acct", "t-1");
        let k2 = inbox_api::Key::new("acct", "t-2");
        let reqs = mail.pump();
        let view_req = reqs
            .into_iter()
            .find(|r| matches!(r, crate::mail::Req::View { .. }))
            .expect("Mail::new should enqueue initial Req::View");
        let page = inbox_api::ListPage {
            first_ordinal: 0,
            first_conversation: 0,
            revision: 1,
            epoch: 1,
            clock,
            title: "Needs you".into(),
            rows_total: 2,
            count: inbox_api::Count { total: 2, unread: 0 },
            rows: vec![
                inbox_api::Row::Thread(make_summary("t-1", "First thread", 1_700_000_000_000)),
                inbox_api::Row::Thread(make_summary("t-2", "Second thread", 1_699_999_000_000)),
            ],
            next: None,
            sections: Vec::new(),
            tabs: Vec::new(),
            active_tab: None,
        };
        let _ = mail.answer(view_req, Ok(inbox_api::Answer::View(page)), 0.0);

        // Open first email in Split view via click (`Event::SplitShow`).
        let _ = mail.step(Event::SplitShow(k1.clone()), 0.5);
        assert_eq!(mail.split_key(), Some(&k1));
        assert!(mail.open_key().is_none());

        // 1. Split view (`beside = true`): icon-only `<` back button (NO text label) + `↑`/`↓` steppers.
        let mut rt = rune::Runtime::new(
            HeaderHost { mail, beside: true },
            header_view,
            (640.0, 200.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);

        let back = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("reader-back"))
            .expect("Split view reader must show icon-only reader-back button");
        assert!(
            (back.rect[2] - f::target()).abs() < 0.5,
            "Split view back button must be icon-only square ({}pt), got width {}",
            f::target(),
            back.rect[2]
        );
        assert!(
            !rt.elements().into_iter().any(|e| e.key.as_deref() == Some("band-back")),
            "Split view must not render labeled band-back button"
        );
        let prev = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("previous"))
            .expect("Split view reader must show previous (up) stepper");
        let next = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("next"))
            .expect("Split view reader must show next (down) stepper");
        assert!(prev.rect[0] > back.rect[0] + back.rect[2], "steppers sit on top-right");
        assert!(next.rect[0] > prev.rect[0], "next stepper sits beside previous stepper");

        // Clicking `↓` (next) steps immediately from t-1 -> t-2 on the very first click.
        let nx = next.rect[0] + next.rect[2] * 0.5;
        let ny = next.rect[1] + next.rect[3] * 0.5;
        rt.pointer_down(nx, ny);
        rt.pointer_up(nx, ny);
        rt.frame(0.0);
        assert_eq!(rt.state.mail.split_key(), Some(&k2));

        // Clicking `↑` (previous) steps immediately back from t-2 -> t-1.
        let px = prev.rect[0] + prev.rect[2] * 0.5;
        let py = prev.rect[1] + prev.rect[3] * 0.5;
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(0.0);
        assert_eq!(rt.state.mail.split_key(), Some(&k1));

        // Clicking icon-only `<` back button closes Split view and returns to inbox list.
        let bx = back.rect[0] + back.rect[2] * 0.5;
        let by = back.rect[1] + back.rect[3] * 0.5;
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert_eq!(rt.state.mail.split_key(), None);

        // 2. Non-Split / Zen mode (`beside = false`): keeps labeled `< Needs you` back button + steppers.
        let _ = rt.state.mail.step(Event::Activate(crate::mail::Item::Thread(k1.clone())), 2.0);
        rt.state.beside = false;
        rt.invalidate();
        rt.frame(0.0);
        let zen_back = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("band-back"))
            .expect("Zen mode reader must keep labeled band-back button");
        assert!(
            zen_back.rect[2] > f::target() + 20.0,
            "Zen mode back button must include place text label, got width {}",
            zen_back.rect[2]
        );
        assert!(
            rt.elements().into_iter().any(|e| e.key.as_deref() == Some("previous"))
                && rt.elements().into_iter().any(|e| e.key.as_deref() == Some("next")),
            "Zen mode reader must keep prev/next steppers"
        );
    }

    #[test]
    fn switching_between_newsletters_and_records_holds_band_and_list_scope_until_page_lands() {
        let clock = inbox_core::LocalClock::new(1_700_000_000_000, 0);
        let mut mail = Mail::new(inbox_core::Settings::default(), clock, &std::collections::HashMap::new());
        mail.engine_ready();
        let make_summary = |id: &str, sender: &str, subject: &str| inbox_api::Summary {
            key: inbox_api::Key::new("acct", id),
            facts: inbox_api::Card {
                account: "acct".into(),
                id: id.into(),
                subject: subject.into(),
                sender: sender.into(),
                sender_address: Some("sender@example.com".into()),
                preview: format!("Preview for {subject}"),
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
            participants: sender.into(),
            people: Vec::new(),
            lead: sender.into(),
            mailboxes: vec!["inbox".into()],
            fresh: false,
            impostor: None,
            warning: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: None,
        };
        let newsletters = inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:newsletters".to_owned()));
        let records = inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:records".to_owned()));

        // Load Newsletters first.
        let _ = mail.step(Event::SetScope(newsletters.clone()), 0.0);
        let nl_req = mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, crate::mail::Req::View { .. }))
            .expect("SetScope(newsletters) should enqueue Req::View");
        let nl_page = inbox_api::ListPage {
            first_ordinal: 0,
            first_conversation: 0,
            revision: 1,
            epoch: 1,
            clock,
            title: "Newsletters".into(),
            rows_total: 1,
            count: inbox_api::Count { total: 1, unread: 1 },
            rows: vec![inbox_api::Row::Thread(make_summary("nl-1", "Fieldnotes Weekly", "Issue 48"))],
            next: None,
            sections: Vec::new(),
            tabs: Vec::new(),
            active_tab: None,
        };
        let _ = mail.answer(nl_req, Ok(inbox_api::Answer::View(nl_page)), 0.1);
        assert_eq!(mail.band_scope(), &newsletters);
        assert!(list::look(&mail).avatars);
        assert_eq!(turn::page_id(&mail), "place-@bucket:newsletters-");

        let k = theme::kit(theme::Look { dark: true, ..Default::default() });

        // 1. Click Receipts & Records (before engine delivers its ListPage):
        //    route().scope flips immediately, while band_scope(), records_tabs, avatars, and
        //    turn::page_id MUST hold Newsletters so stale rows never double-expose or morph.
        let _ = mail.step(Event::SetScope(records.clone()), 1.0);
        assert_eq!(mail.route().scope, records);
        assert_eq!(mail.band_scope(), &newsletters);
        assert!(records_tabs(&k, &mail).is_none(), "must not mount Receipts tabs over outgoing Newsletters rows");
        assert_eq!(place_label(&mail), "Newsletters");
        assert!(list::look(&mail).avatars, "avatars must stay enabled on outgoing Newsletters rows");
        assert_eq!(turn::page_id(&mail), "place-@bucket:newsletters-");

        // Engine delivers Receipts & Records page: everything flips atomically in one frame.
        let rec_req = mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, crate::mail::Req::View { .. }))
            .expect("SetScope(records) should enqueue Req::View");
        let rec_page = inbox_api::ListPage {
            first_ordinal: 0,
            first_conversation: 0,
            revision: 2,
            epoch: 2,
            clock,
            title: "Receipts & Records".into(),
            rows_total: 1,
            count: inbox_api::Count { total: 1, unread: 1 },
            rows: vec![inbox_api::Row::Thread(make_summary("rec-1", "Harbor Coffee Co.", "Receipt £9.50"))],
            next: None,
            sections: Vec::new(),
            tabs: Vec::new(),
            active_tab: None,
        };
        let _ = mail.answer(rec_req, Ok(inbox_api::Answer::View(rec_page)), 1.1);
        assert_eq!(mail.band_scope(), &records);
        assert!(records_tabs(&k, &mail).is_some(), "Receipts tabs must appear once Receipts page lands");
        assert!(!list::look(&mail).avatars, "Receipts rows must hide avatars");
        assert_eq!(turn::page_id(&mail), "records-all");

        // 2. Click Newsletters (before engine delivers its ListPage):
        //    band_scope(), records_tabs, avatars, and turn::page_id MUST hold Receipts & Records
        //    so no phantom single-pill "Receipts & Records" strip or avatars on Receipt rows appear.
        let _ = mail.step(Event::SetScope(newsletters.clone()), 2.0);
        assert_eq!(mail.route().scope, newsletters);
        assert_eq!(mail.band_scope(), &records);
        assert!(records_tabs(&k, &mail).is_some(), "must hold Receipts tabs cleanly instead of flashing phantom single pill");
        assert!(!list::look(&mail).avatars, "must not invent avatars on outgoing Receipt rows");
        assert_eq!(turn::page_id(&mail), "records-all");
    }

    #[test]
    fn tabs_stand_closer_only_where_they_must() {
        assert_eq!(super::tight_for(0.0, 5), 0);
        // Five tabs 8 nearer each, and 4 in each of the four gaps: 56.
        assert_eq!(super::tight_for(-56.0, 5), 1);
        assert_eq!(super::tight_for(-57.0, 5), 2);
    }

    #[test]
    fn overflow_keeps_fitting_tabs_uses_hysteresis_and_marks_waiting_signins() {
        use super::{OVERFLOW_SLACK, TabOverflow, home_tab_shortcut_digit, more_button_wide, plan_tab_overflow, visible_strip_width};
        let w = [110.0, 82.0, 102.0, 92.0, 92.0];
        let gap = 2.0;
        let more_w = more_button_wide(true);
        let total = w.iter().sum::<f32>() + gap * 4.0; // 486.0

        // Wide window (including 125% zoom when all 5 tabs fit): zero folding.
        assert_eq!(plan_tab_overflow(&w, gap, 0, total, false, more_w, None), TabOverflow::All);

        // Hysteresis slack prevents boundary flicker while resizing out of overflow.
        assert_ne!(plan_tab_overflow(&w, gap, 0, total + OVERFLOW_SLACK - 1.0, true, more_w, None), TabOverflow::All);
        assert_eq!(plan_tab_overflow(&w, gap, 0, total + OVERFLOW_SLACK, true, more_w, None), TabOverflow::All);

        // Medium narrow window (~360 pt): first 2–3 tabs stay visible, only the rest go in More.
        assert_eq!(
            plan_tab_overflow(&w, gap, 0, 360.0, false, more_w, None),
            TabOverflow::Partial { visible: vec![0, 1], overflow: vec![2, 3, 4] }
        );
        // Active tab that would overflow swaps into visible so the current view stays named.
        assert_eq!(
            plan_tab_overflow(&w, gap, 4, 360.0, false, more_w, None),
            TabOverflow::Partial { visible: vec![0, 4], overflow: vec![1, 2, 3] }
        );

        // Very narrow window (< 2 tabs fit beside More): collapses to single dropdown pill.
        assert_eq!(plan_tab_overflow(&w, gap, 0, 220.0, false, more_w, None), TabOverflow::Collapsed);

        // Divider before a pinned label is budgeted so visible tabs + divider + More never clip.
        let w_pin = [110.0, 82.0, 102.0, 92.0, 74.0]; // index 4 is a pinned label
        let avail = 360.0;
        if let TabOverflow::Partial { visible, .. } = plan_tab_overflow(&w_pin, gap, 4, avail, false, more_w, Some(4)) {
            let rendered = visible_strip_width(&w_pin, &visible, gap, Some(4)) + gap + more_w;
            assert!(rendered <= avail + 0.01, "More button must never clip: {rendered} > {avail}");
        }

        // Only Home tabs 1..=5 advertise number shortcuts; custom splits & pinned labels get none.
        assert_eq!(home_tab_shortcut_digit(true, 0), Some(1));
        assert_eq!(home_tab_shortcut_digit(true, 4), Some(5));
        assert_eq!(home_tab_shortcut_digit(true, 5), None);
        assert_eq!(home_tab_shortcut_digit(false, 2), None);

        // Rendered `More ▾` carries the waiting-Sign-ins accent mark when Sign-ins is in overflow,
        // and visible tabs keep their unread counts even when TIGHT == 2.
        let mail = crate::parts::signin::tests::test_mail();
        let has_signins = mail.tabs().iter().any(|t| t.key == "split-signins" && t.count > 0);
        fn view(m: &Mail, _cx: &mut rune::Cx<Mail>) -> El {
            let k = theme::kit(theme::Look { dark: true, ..Default::default() });
            list_tabs(&k, m).unwrap_or_else(rune::el)
        }
        TIGHT.set(2);
        TAB_AVAIL.set(340.0);
        WAS_OVERFLOW.set(false);
        let mut rt = rune::Runtime::new(mail, view, (640.0, 64.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let els = rt.elements();
        assert!(els.iter().any(|e| e.key.as_deref() == Some(TABS_MORE_KEY)), "medium narrow renders More button");
        assert!(els.iter().any(|e| e.key.as_deref() == Some("list-split-needs_you")), "leading tabs stay visible");
        if has_signins {
            assert!(
                els.iter().any(|e| e.key.as_deref() == Some(TABS_SIGNIN_MARK_KEY)),
                "waiting Sign-ins in overflow must show accent mark on More"
            );
        }
        // Collapsed dropdown VoiceOver label includes BOTH active count and waiting Sign-ins.
        TAB_AVAIL.set(180.0);
        rt.invalidate();
        rt.frame(0.0);
        let collapsed_els = rt.elements();
        let trigger = collapsed_els.iter().find(|e| e.key.as_deref() == Some(TABS_MENU_KEY)).expect("collapsed menu trigger");
        if has_signins {
            let lbl = trigger.label.as_deref().unwrap_or("");
            assert!(lbl.contains("sign-ins waiting"), "missing waiting sign-ins in label: {lbl}");
            let chosen_count = rt.state.tabs().iter().find(|t| t.active).map_or(0, |t| t.count);
            if chosen_count > 0 {
                assert!(lbl.contains(&chosen_count.to_string()), "missing active count {chosen_count} in label: {lbl}");
            }
        }
        TIGHT.set(0);
        TAB_AVAIL.set(f32::INFINITY);
        WAS_OVERFLOW.set(false);
    }

    #[test]
    fn a_chosen_tab_is_scrolled_to_by_the_name_its_drawn_with() {
        // It was asked for as "split-updates" and drawn as "list-split-updates", so in a narrow
        // window the tab just chosen stayed half past the strip's end.
        // (Its list has landed: the strip has no tabs before that.)
        let mut mail = crate::parts::signin::tests::test_mail();
        let drawn: Vec<String> = mail.live_tabs().iter().map(|t| super::tab_key(&t.key)).collect();
        assert!(drawn.contains(&"list-split-updates".to_owned()), "{drawn:?}");
        let asked: Vec<String> = mail
            .step(Event::SetTab(inbox_core::views::HOME_UPDATES), 1.0)
            .into_iter()
            .filter_map(|e| if let crate::mail::Effect::RevealTab(key) = e { Some(key) } else { None })
            .collect();
        assert_eq!(asked, ["split-updates"]);
        assert!(drawn.contains(&super::tab_key(&asked[0])));

        // Asked for by that name (app.rs), a strip with room for a tab and a half shows it whole.
        fn strip(tabs: &Vec<String>, _: &mut rune::Cx<Vec<String>>) -> El {
            let tabs = row().key("list-tabs").children(tabs.iter().map(|t| el().key(t.clone()).w(100.0).min_w(100.0).h(32.0)));
            col().w_full().h_full().child(row().w(170.0).child(row().key("tabs").w_full().min_w(0.0).scroll_x().child(tabs)))
        }
        let mut rt = rune::Runtime::new(drawn, strip, (400.0, 80.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let at = |rt: &rune::Runtime<Vec<String>>| {
            let r = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("list-split-updates")).expect("the tab is drawn").rect;
            (r[0], r[0] + r[2])
        };
        assert!(at(&rt).1 > 170.0, "half past the end to begin with: {:?}", at(&rt));
        rt.update(move |_, tx: &mut Tx| tx.scroll_into_view_in("tabs", super::tab_key(&asked[0])));
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        let (left, right) = at(&rt);
        assert!(left >= -0.5 && right <= 170.5, "from {left} to {right} of 170");
    }

    #[test]
    fn records_tabs_hide_empty_categories_step_visible_only_and_fallback_to_all() {
        let clock = inbox_core::LocalClock::new(1_765_900_800_000, 0);
        let mut mail = Mail::new(inbox_core::Settings::default(), clock, &std::collections::HashMap::new());
        mail.engine_ready();
        let records = inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(
            inbox_api::triage::BUCKET_RECORDS.to_owned(),
        ));
        let make_row = |id: &str, name: &str, email: &str, subject: &str, preview: &str| {
            inbox_api::Row::Thread(inbox_api::Summary {
                key: inbox_api::Key::new("acct", id),
                facts: inbox_api::Card {
                    account: "acct".into(),
                    id: id.into(),
                    subject: subject.into(),
                    sender: name.into(),
                    sender_address: Some(email.into()),
                    preview: preview.into(),
                    date: clock.now_ms - 60_000,
                    unread: false,
                    unread_count: 0,
                    messages: 1,
                    starred: false,
                    attachment: false,
                    draft: false,
                    invite: false,
                    team: false,
                    category: "Receipts".into(),
                    basis: String::new(),
                    arrived_at: None,
                },
                participants: name.into(),
                people: Vec::new(),
                lead: name.into(),
                mailboxes: vec![inbox_api::triage::BUCKET_RECORDS.into()],
                fresh: false,
                impostor: None,
                warning: None,
                signin: None,
                pinned: false,
                watched: false,
                reply_all: false,
                triage: None,
            })
        };

        // Load Receipts & Records with 2 Invoices + 1 Travel (Orders == 0, Tax/Legal == 0).
        let _ = mail.step(Event::SetScope(records.clone()), 0.0);
        let req = mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, crate::mail::Req::View { .. }))
            .expect("SetScope(records) should enqueue Req::View");
        let page = inbox_api::ListPage {
            first_ordinal: 0,
            first_conversation: 0,
            revision: 1,
            epoch: 1,
            clock,
            title: "Receipts & Records".into(),
            rows_total: 3,
            count: inbox_api::Count { total: 3, unread: 0 },
            rows: vec![
                make_row("inv-1", "Vercel", "billing@vercel.com", "Invoice #INV-101", "Amount paid: $20.00"),
                make_row("inv-2", "Linear", "billing@linear.app", "Invoice #LIN-202", "Amount paid: $16.00"),
                make_row("trv-1", "United Airlines", "receipts@united.com", "Flight receipt confirmation XK94LM", "Total paid: $412.00"),
            ],
            next: None,
            sections: Vec::new(),
            tabs: Vec::new(),
            active_tab: None,
        };
        let _ = mail.answer(req, Ok(inbox_api::Answer::View(page)), 0.1);

        // Render top-bar `records_tabs` and verify empty categories (Orders, Tax/Legal) are omitted
        // while non-empty categories appear in canonical order with counts.
        fn tabs_view(m: &Mail, _cx: &mut rune::Cx<Mail>) -> El {
            let k = theme::kit(theme::Look { dark: true, ..Default::default() });
            records_tabs(&k, m).unwrap_or_else(rune::el)
        }
        let read_tabs = |rt: &mut rune::Runtime<Mail>, t: f64| -> Vec<(String, String)> {
            rt.invalidate();
            rt.frame(t);
            rt.elements()
                .into_iter()
                .filter_map(|e| {
                    let key = e.key?;
                    if key.starts_with("records-tab-") {
                        Some((key, e.label.unwrap_or_default()))
                    } else {
                        None
                    }
                })
                .collect()
        };

        let mut rt = rune::Runtime::new(
            mail,
            tabs_view,
            (640.0, 64.0),
            rune::Env { scale: 1.0, system_dark: true },
        );
        assert_eq!(
            read_tabs(&mut rt, 0.0),
            vec![
                ("records-tab-all".to_owned(), "All, 3".to_owned()),
                ("records-tab-invoices".to_owned(), "Invoices, 2".to_owned()),
                ("records-tab-travel".to_owned(), "Travel, 1".to_owned()),
            ]
        );

        // Horizontal tab stepping visits only visible non-empty tabs and wraps cleanly.
        use crate::mail::receipts_view::ReceiptFilter;
        assert!(rt.state.has_tabs());
        assert_eq!(rt.state.receipts.filter, ReceiptFilter::All);
        let _ = rt.state.step(Event::StepTab(1), 0.2);
        assert_eq!(rt.state.receipts.filter, ReceiptFilter::Invoices);
        let _ = rt.state.step(Event::StepTab(1), 0.3);
        assert_eq!(rt.state.receipts.filter, ReceiptFilter::Travel);
        let _ = rt.state.step(Event::StepTab(1), 0.4);
        assert_eq!(rt.state.receipts.filter, ReceiptFilter::All);
        let _ = rt.state.step(Event::StepTab(-1), 0.5);
        assert_eq!(rt.state.receipts.filter, ReceiptFilter::Travel);
        assert_eq!(turn::page_id(&rt.state), "records-travel");

        // Done keeps a receipt listed (it is filed, not gone), so its category stays too.
        let trv_key = inbox_api::Key::new("acct", "trv-1");
        let _ = rt.state.step(Event::Point(crate::mail::Item::Thread(trv_key)), 0.6);
        let _ = rt.state.step(Event::Archive, 0.65);
        assert_eq!(rt.state.receipts.filter, ReceiptFilter::Travel);
        assert!(read_tabs(&mut rt, 0.65).contains(&("records-tab-travel".to_owned(), "Travel, 1".to_owned())));

        // When the selected category (Travel) drops to 0 records after deleting its last receipt,
        // active filter resets cleanly back to `All` and `Travel` disappears from `records_tabs`.
        let _ = rt.state.step(Event::Delete, 0.7);
        assert_eq!(rt.state.receipts.filter, ReceiptFilter::All);
        assert_eq!(turn::page_id(&rt.state), "records-all");

        assert_eq!(
            read_tabs(&mut rt, 0.8),
            vec![
                ("records-tab-all".to_owned(), "All, 2".to_owned()),
                ("records-tab-invoices".to_owned(), "Invoices, 2".to_owned()),
            ]
        );
    }

    #[test]
    fn band_end_measured_width_prevents_more_clipping_and_drops_stale_width_on_change() {
        // When the same items sit in `band-end`, a wider real laid-out width (e.g. a suggestion
        // chip or unexpected badge on the right) is subtracted instead of trusting an underestimate.
        assert_eq!(resolved_band_end_wide(140.0, Some(265.0), true), 265.0);
        assert_eq!(resolved_band_end_wide(280.0, Some(265.0), true), 280.0);
        // Frame 0 (no measured size yet) uses the exact computed sum of rendered items.
        assert_eq!(resolved_band_end_wide(210.0, None, false), 210.0);
        // When an item leaves `band-end`, the stale wider measurement from the previous frame is
        // not kept.
        assert_eq!(resolved_band_end_wide(120.0, Some(265.0), false), 120.0);
    }
}
