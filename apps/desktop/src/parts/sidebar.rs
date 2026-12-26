//! The folders' drawer, over the list from the left: every place the person can go (the
//! inbox, starred, the account's drafts, sent, archive, spam and trash, then its labels or
//! folders, nested), with unread counts where they mean something; with several accounts,
//! each account's inbox, the one in view opened to the rest. The account and Settings sit at
//! its foot. Quiet text rows: the current one has a soft fill and heavier type.

use inbox_api::SidebarBucket;
use inbox_core::{Hotkey, Key, MailScope};
use inbox_core::model::MailboxId;
use rune::{El, Icon, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::host::Host;
use crate::mail::dir::{self, Rights, Role};
use crate::mail::{Event, Glyph, Mail, SwitchEntry};
use crate::parts::{keycap, tooltip};
use crate::theme::{self, ty, weight};
use crate::theme::Craft as _;
use crate::{icons, keys};

/// The drawer's width.
pub const WIDTH: f32 = 300.0;

/// Fixed horizontal rhythm for the left sidebar, completely decoupled from the mail tray's width
/// (`theme::frame::width()`) so opening/closing the trailing Ask sidebar or narrowing the mail
/// pane never shifts left-sidebar icons, labels, account picker, or footer rows.
const NAV_INSET: f32 = 6.0;
const NAV_ROW_PL: f32 = 15.0; // Matches desktop `dot_x() - inset() - 9.0` (30 - 6 - 9)
const NAV_ROW_GAP: f32 = 7.0; // Matches desktop `(text_x() - dot_x() - 9.0).max(6.0)` (46 - 30 - 9)
const NAV_TEXT_X: f32 = 40.0; // Matches desktop `text_x() - inset()` (46 - 6)
const NAV_LINE_X: f32 = 23.5; // Matches desktop `dot_x() - inset() - 0.5` (30 - 6 - 0.5)
/// Leading X offset (inside window gutter) for the docked sidebar toggle when no macOS traffic
/// lights sit beside it, invariant across mail-pane width changes.
pub const TOGGLE_LEAD: f32 = 14.0; // Matches desktop `dot_x() - target() / 2.0` (30 - 16)

/// Trailing inset inside the docked sidebar head (`nav-pinned-head`) for the right-aligned
/// sidebar toggle button, matching `account_picker`'s trailing edge in both floating-tray
/// (`NAV_INSET = 6pt`) and flush-canvas (`NAV_INSET + GUTTER = 14pt`) themes.
pub fn pinned_toggle_inset() -> f32 {
    NAV_INSET + if theme::depth::flush_canvas() { theme::depth::GUTTER } else { 0.0 }
}

/// Sidebar control row height: touch-sized only on genuine touch devices (`finger()`), never
/// shifting when a desktop mail tray temporarily narrows beside the Ask sidebar.
fn nav_target() -> f32 {
    if theme::frame::finger() { 40.0 } else { 32.0 }
}

thread_local! {
    /// Where each entry's row is in the window (by its index in switcher_entries), as layout
    /// last put it: rows dragged from the list find their target here (a handler can't read
    /// layout).
    static NAV_RECTS: std::cell::RefCell<std::collections::HashMap<usize, [f32; 4]>> = Default::default();
    /// Screen bounds of Aplos sidebar bucket rows (`Receipts & Records`, `Newsletters`, `Other`)
    /// so dragged conversation rows can drop directly onto a bucket and trigger `Event::MoveTriage`.
    static BUCKET_RECTS: std::cell::RefCell<std::collections::HashMap<SidebarBucket, [f32; 4]>> = Default::default();
    /// The sidebar is open in this frame (set where a layout draws it): with it closed, clipped
    /// to nothing or another layout's, its rows' last places are no targets.
    static SIDEBAR_SHOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Hover dwell timer state for delayed `[⌘] [1]` shortcut pills beside sidebar row labels.
    static HOVER_DWELL: std::cell::RefCell<HoverDwell> = Default::default();
    /// Whether the primary modifier (`⌘` on macOS, `Ctrl` elsewhere) is currently held down to
    /// replace numbered sidebar icons with `[1]..[0]`.
    static PRIMARY_MOD_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Digits assigned top-to-bottom to the first 10 visible sidebar navigation rows (`⌘1`..`⌘0` on
/// macOS, `Ctrl+1`..`Ctrl+0` elsewhere).
pub const SIDEBAR_SHORTCUT_DIGITS: [char; 10] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'];

/// Hover dwell delay (seconds) before revealing `[⌘] [1]` shortcut keycaps beside a sidebar label.
pub const HOVER_DWELL_SECS: f64 = 0.40;

/// Maps a digit key (`'1'..='9'`, `'0'`) to its 0-based sidebar slot (`0..=9`).
pub fn digit_to_slot(digit: char) -> Option<usize> {
    match digit {
        '1'..='9' => Some((digit as usize) - ('1' as usize)),
        '0' => Some(9),
        _ => None,
    }
}

/// Maps a 0-based sidebar slot (`0..=9`) to its display digit (`'1'..='9'`, `'0'`).
pub fn slot_to_digit(slot: usize) -> Option<char> {
    SIDEBAR_SHORTCUT_DIGITS.get(slot).copied()
}

/// Compact platform shortcut hint for a numbered sidebar row (`"⌘1"` on macOS, `"Ctrl+1"` elsewhere).
pub fn shortcut_label(digit: char) -> String {
    if keys::mac() {
        format!("⌘{digit}")
    } else {
        format!("Ctrl+{digit}")
    }
}

/// Individual keycap tokens for a numbered sidebar row (`["⌘", "1"]` on macOS, `["Ctrl", "1"]` elsewhere).
pub fn shortcut_caps(digit: char) -> Vec<String> {
    vec![if keys::mac() { "⌘" } else { "Ctrl" }.to_owned(), digit.to_string()]
}

/// Whether `mods` represents a clean hold of the primary modifier (`⌘` on macOS, `Ctrl` elsewhere)
/// that should reveal the `[1]..[0]` icon overlay.
pub fn primary_overlay_mods(mods: rune::Mods) -> bool {
    #[cfg(target_os = "macos")]
    {
        mods.cmd && !mods.ctrl && !mods.alt && !mods.shift
    }
    #[cfg(not(target_os = "macos"))]
    {
        mods.cmd && !mods.alt && !mods.shift && !mods.logo
    }
}

/// Updates the hold-modifier overlay state from Rune's modifier stream. Returns `true` when the
/// visible overlay state changed (so the caller skips `tx.live_only()` and redraws immediately).
pub fn update_modifiers(mods: rune::Mods) -> bool {
    set_primary_mod_held(primary_overlay_mods(mods))
}

/// Explicitly sets whether the hold-`⌘`/`Ctrl` number badge overlay is active. Returns `true` if changed.
pub fn set_primary_mod_held(held: bool) -> bool {
    PRIMARY_MOD_HELD.with(|c| {
        let prev = c.get();
        if prev != held {
            c.set(held);
            true
        } else {
            false
        }
    })
}

/// Whether the primary modifier (`⌘` on macOS, `Ctrl` elsewhere) is currently held for the
/// sidebar number badge overlay.
pub fn primary_mod_held() -> bool {
    PRIMARY_MOD_HELD.with(std::cell::Cell::get)
}

/// Clears modifier and hover-dwell state on window focus loss so neither can ever get stuck.
pub fn on_window_blur() -> bool {
    let mod_changed = set_primary_mod_held(false);
    let hover_changed = HOVER_DWELL.with_borrow_mut(HoverDwell::clear);
    mod_changed || hover_changed
}

/// Hover dwell state machine for delayed sidebar shortcut keycaps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HoverDwell {
    /// Row key currently hovered (e.g. `"nav-0"`, `"nav-later"`, `"nav-bucket-records"`).
    pub row_key: Option<String>,
    /// Window clock timestamp (`tx.clock()`) when the pointer entered `row_key`.
    pub entered_at: f64,
    /// True once the pointer has dwelled on `row_key` for at least [`HOVER_DWELL_SECS`].
    pub revealed: bool,
}

impl HoverDwell {
    /// Handles a pointer enter/leave transition on `row_key` at `now`.
    /// Returns `(view_changed, wake_at)`: `view_changed` is true when a visible badge appeared or
    /// disappeared immediately; `wake_at` is the deadline to schedule via `tx.wake_at(...)`.
    pub fn on_hover(&mut self, row_key: &str, inside: bool, now: f64) -> (bool, Option<f64>) {
        if inside {
            if self.row_key.as_deref() == Some(row_key) {
                let wake = (!self.revealed).then_some(self.entered_at + HOVER_DWELL_SECS);
                return (false, wake);
            }
            let was_revealed = self.revealed;
            self.row_key = Some(row_key.to_owned());
            self.entered_at = now;
            self.revealed = false;
            (was_revealed, Some(now + HOVER_DWELL_SECS))
        } else {
            if self.row_key.as_deref() != Some(row_key) {
                return (false, None);
            }
            let was_revealed = self.revealed;
            self.row_key = None;
            self.revealed = false;
            (was_revealed, None)
        }
    }

    /// Advances the hover dwell clock at `now`. Returns `(view_changed, next_wake)`.
    pub fn tick(&mut self, now: f64) -> (bool, Option<f64>) {
        if self.row_key.is_none() || self.revealed {
            return (false, None);
        }
        let due = self.entered_at + HOVER_DWELL_SECS;
        if now >= due {
            self.revealed = true;
            (true, None)
        } else {
            (false, Some(due))
        }
    }

    /// Clears hover state immediately. Returns `true` if a badge was visible.
    pub fn clear(&mut self) -> bool {
        let was_revealed = self.revealed;
        self.row_key = None;
        self.revealed = false;
        was_revealed
    }

    /// Whether `row_key` should currently display its delayed hover shortcut keycaps.
    pub fn is_revealed(&self, row_key: &str) -> bool {
        self.revealed && self.row_key.as_deref() == Some(row_key)
    }
}

fn on_row_hover_change(row_key: &str, inside: bool, tx: &mut Tx) {
    let now = tx.clock();
    let (view_changed, wake_at) = HOVER_DWELL.with_borrow_mut(|d| d.on_hover(row_key, inside, now));
    if let Some(due) = wake_at {
        tx.wake_at(due);
    }
    if !view_changed {
        tx.live_only();
    }
}

fn is_hover_revealed(row_key: &str) -> bool {
    HOVER_DWELL.with_borrow(|d| d.is_revealed(row_key))
}

fn step_hover(now: f64, tx: &mut Tx) -> bool {
    HOVER_DWELL.with_borrow_mut(|d| {
        let (changed, wake_at) = d.tick(now);
        if let Some(due) = wake_at {
            tx.wake_at(due);
        }
        changed
    })
}

/// One numbered navigation destination in the left sidebar (`⌘1`..`⌘0` on macOS, `Ctrl+1`..`Ctrl+0`
/// elsewhere), in exact top-to-bottom visual order.
#[derive(Clone, Debug, PartialEq)]
pub struct SidebarShortcut {
    /// 0-based slot index (`0..=9`).
    pub slot: usize,
    /// Assigned digit character (`'1'..='9'`, then `'0'`).
    pub digit: char,
    /// Display label shown in the sidebar ("Inbox", "Later", "Receipts & Records", ...).
    pub label: String,
    /// Stable Rune element key for the row (e.g. `"nav-0"`, `"nav-later"`, `"nav-bucket-records"`).
    pub row_key: String,
    /// Target mail scope if the destination navigates directly to a scope.
    pub scope: Option<MailScope>,
    /// Event dispatched when activated.
    pub event: Event,
}

/// Where All mail goes: everything but Trash and Spam, every account's, whichever is chosen. Not to a
/// chosen Gmail account's own All Mail box: the engine lists there what's out of its inbox, without
/// what was sent, which is that account's Done.
fn all_mail_scope() -> MailScope {
    MailScope::Mailbox(MailboxId::new("@live".to_owned()))
}

fn mail_row_rank_and_label(e: &SwitchEntry) -> (u8, Option<&'static str>) {
    match (e.role, e.glyph) {
        (Some(Role::Archive | Role::All), _) => (1u8, Some("Done")),
        (Some(Role::Drafts), _) => (2u8, None),
        (Some(Role::Sent), _) => (3u8, None),
        (_, Glyph::Scheduled) => (4u8, None),
        (Some(Role::Starred), _) => (5u8, None),
        (Some(Role::Junk), _) => (6u8, None),
        (Some(Role::Trash), _) => (7u8, None),
        _ => (8u8, None),
    }
}

/// Assigns `⌘1`..`⌘9`, `⌘0` (or `Ctrl+1`..`Ctrl+0` off macOS) dynamically in top-to-bottom order
/// to the first 10 visible navigation items in the left sidebar.
pub fn shortcuts(mail: &Mail) -> Vec<SidebarShortcut> {
    let entries = mail.switcher_entries();
    let seen = shown(mail, &entries);
    let reminders_scope = mail.reminders_scope();
    let mut inbox_item: Option<(String, String, Option<MailScope>, Event)> = None;
    let mut mail_items: Vec<(u8, String, String, Option<MailScope>, Event)> = Vec::new();
    let mut label_items: Vec<(String, String, Option<MailScope>, Event)> = Vec::new();
    for show in seen {
        let Shown::Entry(n, _) = show else { continue };
        let e = &entries[n];
        if e.role == Some(Role::Other) && e.id.is_some() {
            if reminders_scope.as_ref() == Some(&e.scope) {
                continue;
            }
            label_items.push((format!("nav-{n}"), e.label.clone(), Some(e.scope.clone()), Event::SwitcherPick(n)));
            continue;
        }
        let inbox = e.scope == MailScope::Inboxes || e.role == Some(Role::Inbox);
        if inbox && inbox_item.is_none() {
            inbox_item = Some((format!("nav-{n}"), "Inbox".to_owned(), Some(e.scope.clone()), Event::SwitcherPick(n)));
            continue;
        }
        let (rank, label_override) = mail_row_rank_and_label(e);
        let label = label_override.unwrap_or(&e.label).to_owned();
        mail_items.push((rank, format!("nav-{n}"), label, Some(e.scope.clone()), Event::SwitcherPick(n)));
    }
    let mut ordered: Vec<(String, String, Option<MailScope>, Event)> = Vec::new();
    if let Some(item) = inbox_item {
        ordered.push(item);
    }
    let has_accounts = !mail.directory().accounts.is_empty();
    if has_accounts {
        let later_ev = reminders_scope
            .clone()
            .map(Event::SetScope)
            .unwrap_or(Event::LaterIsEmpty);
        ordered.push(("nav-later".to_owned(), "Later".to_owned(), reminders_scope.clone(), later_ev));
        for bucket in SidebarBucket::BUCKETS {
            let sc = dir::bucket_scope(bucket);
            ordered.push((
                format!("nav-bucket-{}", bucket.slug()),
                bucket.label().to_owned(),
                Some(sc.clone()),
                Event::SetScope(sc),
            ));
        }
        let all_sc = all_mail_scope();
        ordered.push(("nav-all-mail".to_owned(), "All mail".to_owned(), Some(all_sc.clone()), Event::SetScope(all_sc)));
    }
    mail_items.sort_by_key(|(rank, _, _, _, _)| *rank);
    ordered.extend(mail_items.into_iter().map(|(_, k, l, sc, ev)| (k, l, sc, ev)));
    if mail.labels_section().is_some_and(|(_, open)| open) {
        ordered.extend(label_items);
    }
    ordered
        .into_iter()
        .take(SIDEBAR_SHORTCUT_DIGITS.len())
        .enumerate()
        .map(|(slot, (row_key, label, scope, event))| SidebarShortcut {
            slot,
            digit: SIDEBAR_SHORTCUT_DIGITS[slot],
            label,
            row_key,
            scope,
            event,
        })
        .collect()
}

/// Looks up the sidebar navigation item bound to `digit` (`'1'..='9'`, `'0'`).
pub fn shortcut_for_digit(mail: &Mail, digit: char) -> Option<SidebarShortcut> {
    let slot = digit_to_slot(digit)?;
    shortcuts(mail).into_iter().nth(slot)
}

/// Dispatches the sidebar navigation item bound to `digit` (`⌘1`..`⌘0` on macOS, `Ctrl+1`..`Ctrl+0`
/// elsewhere) using the vertical sidebar slide transition. Returns `true` if a shortcut matched.
pub fn activate_shortcut<S: Host>(s: &mut S, digit: char, tx: &mut Tx) -> bool {
    let Some(item) = shortcut_for_digit(s.mail(), digit) else {
        return false;
    };
    crate::shell::turn::note_nav_source(crate::shell::turn::NavSource::Sidebar);
    if s.mail().going() {
        s.send(Event::Go('\0'), tx);
    }
    let switcher_open = matches!(s.mail().overlay(), crate::mail::Overlay::Switcher { .. });
    match item.event {
        Event::SwitcherPick(n) => {
            s.send(Event::SwitcherPick(n), tx);
        }
        Event::SetScope(sc) => {
            s.send(Event::SetScope(sc), tx);
            if switcher_open {
                s.send(Event::CloseOverlay, tx);
            }
            tx.focus_when_shown(crate::parts::list::KEY, false);
        }
        other => {
            if switcher_open {
                s.send(Event::CloseOverlay, tx);
            }
            s.send(other, tx);
        }
    }
    true
}

/// The start of a frame's view: the sidebar isn't shown until a layout says it is.
pub fn begin_frame() {
    SIDEBAR_SHOWN.with(|s| s.set(false));
}

/// This frame's layout draws the sidebar open.
pub fn shown_this_frame() {
    SIDEBAR_SHOWN.with(|s| s.set(true));
}

/// The sidebar entry whose row is under `at` (window points).
pub fn entry_at(at: [f32; 2]) -> Option<usize> {
    if !SIDEBAR_SHOWN.with(std::cell::Cell::get) {
        return None;
    }
    NAV_RECTS.with_borrow(|m| m.iter().find(|(_, [x, y, w, h])| at[0] >= *x && at[0] < x + w && at[1] >= *y && at[1] < y + h).map(|(n, _)| *n))
}

/// The Aplos sidebar bucket whose row is under `at` (window points), for drag-to-bucket triage moves.
pub fn bucket_at(at: [f32; 2]) -> Option<SidebarBucket> {
    if !SIDEBAR_SHOWN.with(std::cell::Cell::get) {
        return None;
    }
    BUCKET_RECTS.with_borrow(|m| m.iter().find(|(_, [x, y, w, h])| at[0] >= *x && at[0] < x + w && at[1] >= *y && at[1] < y + h).map(|(b, _)| *b))
}

/// A sidebar row's height.
const ROW: f32 = 32.0;
/// The foot's glyph buttons beside Try again: the 28 pt target the app keeps.
const SMALL: f32 = 28.0;
/// How far a nested label steps in.
const NEST: f32 = 16.0;

/// A navigation entry's glyph.
pub fn glyph(g: Glyph) -> &'static Icon {
    match g {
        Glyph::Inbox | Glyph::Account => &icons::TRAY,
        Glyph::Starred => &glyphs::STAR,
        Glyph::Drafts => &icons::DRAFT,
        Glyph::Sent => &icons::SENT,
        Glyph::Archive => &icons::ARCHIVE,
        Glyph::Spam => &icons::SPAM,
        Glyph::Trash => &icons::TRASH,
        Glyph::Label => &icons::TAG,
        Glyph::Folder => &glyphs::FOLDER,
        Glyph::Scheduled => &icons::SEND_CLOCK,
    }
}

/// Glyph for each Aplos sidebar bucket.
fn bucket_glyph(bucket: SidebarBucket) -> &'static Icon {
    match bucket {
        SidebarBucket::Home => &icons::TRAY,
        SidebarBucket::ReceiptsRecords => &icons::RECEIPTS,
        SidebarBucket::Newsletters => &icons::NEWSLETTERS,
        SidebarBucket::EverythingElse => &icons::EVERYTHING_ELSE,
    }
}

fn count(k: &Kit, n: usize, strong: bool, current: bool) -> El {
    let i = theme::ink(k.dark);
    let color = if current {
        i.text
    } else if strong {
        i.muted
    } else {
        i.faint
    };
    text(dir::grouped(n)).key("count").font(if strong || current { weight(ty::META, 560.0) } else { ty::META }).color(color).a11y_hidden()
}

/// Rounded-square number badge (`[1]`..`[0]`) that replaces a numbered sidebar row's left icon
/// while `⌘` (or `Ctrl` on non-Mac) is held. Matches the 18×18 icon slot width so labels never
/// shift horizontally.
fn mod_digit_badge(k: &Kit, digit: char, current: bool) -> El {
    let i = theme::ink(k.dark);
    let bg = if k.dark {
        rune::Color::WHITE.alpha(if current { 0.16 } else { 0.10 })
    } else {
        rune::Color::BLACK.alpha(if current { 0.11 } else { 0.075 })
    };
    let rim = if k.dark {
        rune::Color::WHITE.alpha(if current { 0.12 } else { 0.07 })
    } else {
        rune::Color::BLACK.alpha(if current { 0.10 } else { 0.07 })
    };
    row()
        .key(format!("mod-badge-{digit}"))
        .size(18.0, 18.0)
        .center()
        .radius(theme::craft::KEYCAP)
        .fill(bg)
        .border(1.0, rim)
        .child(text(digit.to_string()).font(weight(ty::KEY, 600.0)).color(if current { i.text } else { i.muted }).a11y_hidden())
        .a11y_hidden()
}

/// Crisp `[⌘] [1]` (or `[Ctrl] [1]`) keycap pills revealed beside a sidebar row's label after hover dwell.
fn hover_shortcut_caps(k: &Kit, digit: char, current: bool) -> El {
    let i = theme::ink(k.dark);
    let bg = if k.dark {
        rune::Color::WHITE.alpha(if current { 0.11 } else { 0.09 })
    } else {
        rune::Color::BLACK.alpha(if current { 0.08 } else { 0.065 })
    };
    let rim = if k.dark {
        rune::Color::WHITE.alpha(0.06)
    } else {
        rune::Color::BLACK.alpha(0.06)
    };
    let mut pills = row()
        .key(format!("hover-shortcut-{digit}"))
        .gap(4.0)
        .center_y()
        .transition(rune::Transition::opacity().springs(rune::SpringPair::new(crate::shell::turn::OPEN_IN, crate::shell::turn::OPEN_OUT)))
        .a11y_hidden();
    for cap in shortcut_caps(digit) {
        let px = if cap.chars().count() > 1 { 4.5 } else { 0.0 };
        pills = pills.child(
            row()
                .min_w(18.0)
                .h(18.0)
                .px(px)
                .center()
                .radius(theme::craft::KEYCAP)
                .fill(bg)
                .border(1.0, rim)
                .child(text(cap).font(weight(ty::KEY, 540.0)).color(i.muted).a11y_hidden()),
        );
    }
    pills
}

/// One pressable row: an 18 point lead (icon or hold-`⌘`/`Ctrl` number badge), label (+ optional
/// delayed hover `[⌘] [1]` keycaps), and far-right trailing count or disclosure.
fn nav_row_with_shortcut(
    k: &Kit,
    key: String,
    lead: El,
    label: &str,
    current: bool,
    trailing: Option<El>,
    shortcut_digit: Option<char>,
    mod_overlay: bool,
) -> El {
    let i = theme::ink(k.dark);
    let show_mod_badge = mod_overlay && !theme::frame::touch() && shortcut_digit.is_some();
    let lead_el = match (show_mod_badge, shortcut_digit) {
        (true, Some(d)) => mod_digit_badge(k, d, current),
        _ => lead,
    };
    let hover_caps = (!theme::frame::touch() && !mod_overlay)
        .then_some(shortcut_digit)
        .flatten()
        .filter(|_| is_hover_revealed(&key))
        .map(|d| hover_shortcut_caps(k, d, current));
    let label_wrap = row()
        .key("label-wrap")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(7.0)
        .center_y()
        .child(text(label.to_owned()).key("label").font(ty::NAV).color(i.text).truncate().shrink().min_w(0.0).a11y_hidden())
        .children(hover_caps);
    let hover_key = key.clone();
    let mut r = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .focus_ring(2.0, -2.0, i.accent)
        .w_full()
        .h(nav_target())
        // Fixed horizontal rhythm independent of the mail tray's width.
        .pl(NAV_ROW_PL)
        .pr(12.0)
        .gap(NAV_ROW_GAP)
        .center_y()
        // Concentric with the sheet it's in (theme::depth).
        .radius(theme::depth::row())
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(row().key("lead").size(18.0, 18.0).center().child(lead_el).a11y_hidden())
        .child(label_wrap)
        .children(trailing);
    if let Some(digit) = shortcut_digit.filter(|_| !theme::frame::touch()) {
        r = r
            .shortcut_hint(shortcut_label(digit))
            .on_hover_change_any(move |inside: bool, tx: &mut Tx| {
                on_row_hover_change(&hover_key, inside, tx);
            });
    }
    if current {
        r = r.checked(true);
    }
    r
}

/// One pressable row without a numbered sidebar shortcut (e.g. Settings, Add account, More labels).
/// Callers apply `k.interactive` or `k.interactive_with` (so selected rows keep `i.selected` on hover).
fn nav_row(k: &Kit, key: String, lead: El, label: &str, current: bool, trailing: Option<El>) -> El {
    nav_row_with_shortcut(k, key, lead, label, current, trailing, None, false)
}

/// Applies selected/hovered/resting interactive fill to a sidebar row without hover ever
/// overwriting `i.selected`.
fn style_nav_row(k: &Kit, r: El, selected: bool, soft_current: bool) -> El {
    let i = theme::ink(k.dark);
    if selected {
        k.interactive_with(r.fill(i.selected), rune::Color::TRANSPARENT, i.pressed)
    } else if soft_current {
        k.interactive(r.fill(i.hover))
    } else {
        k.interactive(r)
    }
}

/// Quiet vertical gap separating the primary triage buckets from the mail archive/utility rows.
const SECTION_GAP: f32 = 12.0;

/// A top-level Aplos bucket or virtual place row (Later, Receipts & Records, Newsletters,
/// Other, All mail).
#[allow(clippy::too_many_arguments)]
fn place_row<S: Host>(
    k: &Kit,
    mail: &Mail,
    key: &str,
    glyph_icon: &'static Icon,
    label: &str,
    scope: Option<MailScope>,
    unread: usize,
    strong: bool,
    shortcut_digit: Option<char>,
    ctrl_overlay: bool,
    fallback: Option<Event>,
) -> El {
    let i = theme::ink(k.dark);
    let current = mail.finder().is_none() && scope.as_ref().is_some_and(|s| *s == mail.route().scope);
    let switcher_open = matches!(mail.overlay(), crate::mail::Overlay::Switcher { .. });
    let lead = icon(glyph_icon, 16.0).color(if current { i.text } else { i.muted });
    let trailing = (unread > 0).then(|| count(k, unread, strong, current));
    let a11y_label = if unread > 0 { format!("{label}, {unread} unread") } else { label.to_owned() };
    let bucket_for_drop = scope.as_ref().and_then(dir::bucket_of);
    let mut r = nav_row_with_shortcut(k, key.to_owned(), lead, label, current, trailing, shortcut_digit, ctrl_overlay).label(a11y_label);
    r = r.on_press_tx(move |s: &mut S, tx: &mut Tx| {
        crate::shell::turn::note_nav_source(crate::shell::turn::NavSource::Sidebar);
        let open = matches!(s.mail().overlay(), crate::mail::Overlay::Switcher { .. });
        if let Some(sc) = scope.clone() {
            s.send(Event::SetScope(sc), tx);
            if open {
                s.send(Event::CloseOverlay, tx);
            }
        } else if let Some(ev) = fallback.clone() {
            if open {
                s.send(Event::CloseOverlay, tx);
            }
            s.send(ev, tx);
        }
    });
    let mut styled = style_nav_row(k, r, current && !switcher_open, current && switcher_open);
    if let Some(bucket) = bucket_for_drop {
        styled = styled.on_layout_tx(move |_s: &mut S, rect, tx: &mut Tx| {
            BUCKET_RECTS.with_borrow_mut(|m| m.insert(bucket, rect));
            tx.live_only();
        });
        if let Some(d) = mail.row_drag()
            && !current
            && bucket_at(d.at) == Some(bucket)
        {
            styled = styled.fill(i.selection);
        }
    }
    styled
}

/// Whether an entry is where the list is: the inbox row also stands for a lone account's inbox.
/// While search is open it is the one current row: the list shows its results, Escape leaves
/// it, and the mailbox it looks in is named in its own band.
fn is_here(mail: &Mail, e: &SwitchEntry) -> bool {
    mail.finder().is_none() && in_scope(mail, e)
}

/// Whether an entry is the mailbox in view (search looks in it while open).
fn in_scope(mail: &Mail, e: &SwitchEntry) -> bool {
    let here = &mail.route().scope;
    if *here == e.scope {
        return true;
    }
    e.scope == MailScope::Inboxes && mail.directory().accounts.len() == 1 && matches!(here, MailScope::Mailbox(id) if mail.directory().inbox_of(&mail.directory().accounts[0].info.id).is_some_and(|b| b.id == id.as_str()))
}

#[allow(clippy::too_many_arguments)]
fn entry_row<S: Host>(
    k: &Kit,
    mail: &Mail,
    n: usize,
    e: &SwitchEntry,
    open: bool,
    shortcut_digit: Option<char>,
    ctrl_overlay: bool,
    label_override: Option<&str>,
    number_override: Option<(usize, bool)>,
) -> El {
    let i = theme::ink(k.dark);
    let active = matches!(mail.overlay(), crate::mail::Overlay::Switcher { active } if *active == n);
    let current = is_here(mail, e);
    let is_inbox = e.scope == MailScope::Inboxes || e.role == Some(Role::Inbox);
    // Labels and folders are words alone: thirty of the same glyph would only be noise.
    let lead = match e.glyph {
        Glyph::Account | Glyph::Label | Glyph::Folder => el(),
        g => icon(glyph(g), 16.0).color(if current { i.text } else { i.muted }),
    };
    let shown_label = label_override.unwrap_or(&e.label);
    let number = number_override.or_else(|| is_inbox.then(|| mail.inbox_number(&e.scope)));
    let (badge_n, badge_strong) = number.map_or((e.unread, e.strong), |(n, _)| (n, true));
    // No "Read-only" badge in normal use: it reads as something wrong. A refused change says
    // so, with Allow changes, where it happens; Settings has the account's state.
    let trailing = (badge_n > 0).then(|| count(k, badge_n, badge_strong, current));
    let label = if badge_n > 0 && badge_strong { if number.is_some_and(|(_, needs)| needs) { format!("{shown_label}, {}", crate::words::need_you(badge_n)) } else { format!("{shown_label}, {badge_n} unread") } } else { shown_label.to_owned() };
    // A folder the server won't open says so in place of its count, which isn't kept up either:
    // a dot alone read as unread mail. Why is in its tooltip and its spoken name.
    let refused = matches!(&e.scope, MailScope::Mailbox(id) if mail.directory().mailbox(id).is_some_and(|b| dir::backfill(b) == dir::Backfill::Refused));
    let label = if refused { format!("{label}. {}", crate::words::NOT_UPDATING) } else { label };
    let trailing = if refused {
        Some(text(crate::words::NOT_UPDATING_SHORT).key("nav-refused").font(ty::META).color(k.c.warning.fg).a11y_hidden())
    } else {
        trailing
    };
    // A label with labels under it: a chevron at the row's far right opens them (closed until
    // opened, and kept as left).
    let disclose = e.kids.then(|| {
        let id = e.id.clone().unwrap_or_default();
        let b = row()
            .key(format!("nav-open-{n}"))
            .role("button")
            .label(crate::words::nested_in(e.glyph == Glyph::Folder, open, shown_label))
            .expanded(open)
            .focusable(true)
            .focus_ring(2.0, -2.0, i.accent)
            .size(22.0, 22.0)
            .center()
            .radius(6.0)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 10.0).color(i.faint).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::ToggleLabel(id.clone()), tx));
        k.interactive(b)
    });
    // Counts sit flush at the far right edge of each row; nested labels place their disclosure
    // chevron right after the count.
    let trailing = match (trailing, disclose) {
        (Some(t), Some(d)) => Some(row().gap(6.0).center_y().child(t).child(d)),
        (t, d) => t.or(d),
    };
    // A right-click: Mark All as Read on any mailbox or label with unread mail; on the
    // person's own Gmail labels, New label…, Rename… and Delete… (the engine's round 5).
    let unread = mail.directory().unread(&e.scope);
    // One engine action where the mailbox allows it; row by row only for the one in view.
    let can_read = unread > 0 && !e.read_only && (mail.one_action_in(&e.scope) || in_scope(mail, e));
    let own = e.role == Some(Role::Other) && !e.read_only;
    // The label's account, id and whole name ("Projects/Inbox app"), on Gmail.
    let gmail_label = match (&e.account, &e.scope) {
        (Some(account), MailScope::Mailbox(id)) if own && mail.directory().account(account).is_some_and(|a| a.info.kind == "google") => mail.directory().mailbox(id).map(|b| (account.clone(), id.as_str().to_owned(), b.name.clone())),
        _ => None,
    };
    let menu_scope = e.scope.clone();
    let pin = match &e.scope {
        MailScope::Mailbox(id) if mail.can_pin(id.as_str()) => Some((id.as_str().to_owned(), mail.is_pinned(id.as_str()))),
        _ => None,
    };
    // A label or folder sits under the Labels row, in from it.
    let under = if e.role == Some(Role::Other) && e.id.is_some() { SECTION_IN } else { 0.0 };
    let r = nav_row_with_shortcut(k, format!("nav-{n}"), lead, shown_label, current, trailing, shortcut_digit, ctrl_overlay)
        .label(label)
        .help(if refused && !theme::frame::touch() { crate::words::NOT_UPDATING.to_owned() } else { String::new() })
        .pl(NAV_ROW_PL + f32::from(e.depth) * NEST + under)
        // As ↩ does: the drawer goes with the chosen place's rows (N8).
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            crate::shell::turn::note_nav_source(crate::shell::turn::NavSource::Sidebar);
            s.send(Event::SwitcherPick(n), tx);
        })
        .on_secondary_press(move |_s: &mut S, p, tx| {
            use rune::{PopupItem, PopupMenu};
            let mut menu = PopupMenu::new().item(PopupItem::new("read-all", crate::words::title(crate::words::MARK_ALL_READ, false)).enabled(can_read));
            if let Some((_, on)) = &pin {
                menu = menu.item(PopupItem::new("pin", crate::words::title(if *on { crate::words::UNPIN } else { crate::words::PIN }, false)));
            }
            if gmail_label.is_some() {
                menu = menu
                    .separator()
                    .item(PopupItem::new("new", crate::words::title(crate::words::NEW_LABEL, true)))
                    .item(PopupItem::new("rename", crate::words::title(crate::words::RENAME, true)))
                    .item(PopupItem::new("delete", crate::words::title(crate::words::DELETE, true)));
            }
            let scope = menu_scope.clone();
            let label = gmail_label.clone();
            let pin = pin.clone();
            tx.popup_menu(menu, p, move |s: &mut S, picked, tx| match (picked, &label) {
                (Some("pin"), _) => {
                    if let Some((id, _)) = &pin {
                        s.send(Event::TogglePin(id.clone()), tx);
                    }
                }
                (Some("read-all"), _) => s.send(Event::MarkAllRead(scope.clone()), tx),
                (Some("new"), Some((account, _, _))) => s.send(Event::LabelNew(account.clone()), tx),
                (Some("rename"), Some((account, id, name))) => s.send(Event::LabelRenameAsk { account: account.clone(), label: id.clone(), name: name.clone() }, tx),
                (Some("delete"), Some((account, id, name))) => s.send(Event::LabelDeleteAsk { account: account.clone(), label: id.clone(), name: name.clone() }, tx),
                _ => {}
            });
        });
    let switcher_open = matches!(mail.overlay(), crate::mail::Overlay::Switcher { .. });
    let r = style_nav_row(k, r, active || (current && !switcher_open), current && switcher_open && !active);
    // A chevron stands in the keys' column like the keys, at the same edge (on a phone, its end).
    let r = if e.kids && theme::frame::touch() { r.pr(4.0) } else { r };
    let r = r.on_layout_tx(move |_s: &mut S, rect, tx: &mut Tx| {
        NAV_RECTS.with_borrow_mut(|m| m.insert(n, rect));
        tx.live_only();
    });
    // Rows dragged over it: marked where a drop does something here, nothing where it doesn't.
    match mail.row_drag() {
        Some(d) if d.over == Some(n) && mail.drop_event(d, n).is_some() => {
            let i = theme::ink(k.dark);
            r.fill(i.selection)
        }
        _ => r,
    }
}

/// What the sidebar shows of its entries: every place, and of each account's labels those in
/// use (unread, gone to lately, or where the list is), at most `SHOWN` of them, the rest behind
/// "More labels"; a label's nested ones only while it's open (or the list is in one of them).
enum Shown {
    /// An entry, and whether its nested labels show (opened, or the list is in one of them).
    Entry(usize, bool),
    /// "More labels (n)", or "Fewer labels" with every one showing ("folders" for a folder
    /// account's).
    More { hidden: usize, all: bool, folders: bool },
}

/// The entries in sight, in order: what the drawer's arrows move over.
pub fn visible(mail: &Mail) -> Vec<usize> {
    shown(mail, &mail.switcher_entries()).into_iter().filter_map(|s| if let Shown::Entry(n, _) = s { Some(n) } else { None }).collect()
}

/// Labels shown before the rest fold behind "More labels".
const SHOWN: usize = 8;

fn shown(mail: &Mail, entries: &[SwitchEntry]) -> Vec<Shown> {
    let fold = mail.labels();
    let here = |e: &SwitchEntry| in_scope(mail, e);
    let mut out = Vec::new();
    let mut n = 0;
    while n < entries.len() {
        if entries[n].role != Some(crate::mail::dir::Role::Other) || entries[n].id.is_none() {
            out.push(Shown::Entry(n, false));
            n += 1;
            continue;
        }
        // One account's labels: entries[n..end].
        let mut end = n;
        while end < entries.len() && entries[end].role == Some(crate::mail::dir::Role::Other) && entries[end].account == entries[n].account && (end == n || entries[end].group.is_none()) {
            end += 1;
        }
        let run = &entries[n..end];
        let index_of = |id: &str| run.iter().position(|e| e.id.as_deref() == Some(id));
        let parent_of = |j: usize| run[j].parent.as_deref().and_then(index_of);
        // In use: unread, gone to lately, or where the list is, itself or below it.
        let mut used = vec![false; run.len()];
        let mut rank = vec![usize::MAX; run.len()];
        for (j, e) in run.iter().enumerate() {
            let visit = e.id.as_ref().and_then(|id| fold.visits.iter().position(|v| v == id));
            let r = if here(e) { 0 } else if e.unread > 0 || e.has_unread { 1 + visit.unwrap_or(16) } else { visit.map_or(usize::MAX, |v| 40 + v) };
            if r == usize::MAX {
                continue;
            }
            let mut at = Some(j);
            while let Some(x) = at {
                used[x] = true;
                rank[x] = rank[x].min(r);
                at = parent_of(x);
            }
        }
        let tops: Vec<usize> = (0..run.len()).filter(|&j| parent_of(j).is_none()).collect();
        let folding = tops.len() > SHOWN + 1;
        let keep: std::collections::HashSet<usize> = if folding && !fold.all {
            let mut by: Vec<usize> = tops.iter().copied().filter(|&j| used[j]).collect();
            by.sort_by_key(|&j| (rank[j], j));
            by.into_iter().take(SHOWN).collect()
        } else {
            tops.iter().copied().collect()
        };
        // Where the list is: its labels' parents open themselves.
        let on_path = |j: usize| run.iter().enumerate().any(|(x, e)| here(e) && {
            let mut at = parent_of(x);
            let mut hit = false;
            while let Some(p) = at {
                if p == j { hit = true; break; }
                at = parent_of(p);
            }
            hit
        });
        let is_open = |j: usize| run[j].id.as_ref().is_some_and(|id| fold.open.contains(id)) || on_path(j);
        let visible = |j: usize| -> bool {
            let mut at = j;
            while let Some(p) = parent_of(at) {
                if !is_open(p) {
                    return false;
                }
                at = p;
            }
            keep.contains(&at)
        };
        let mut hidden = 0;
        for (j, e) in run.iter().enumerate() {
            if visible(j) {
                out.push(Shown::Entry(n + j, e.kids && is_open(j)));
            } else if parent_of(j).is_none() {
                hidden += 1;
            }
        }
        if folding {
            out.push(Shown::More { hidden, all: fold.all, folders: entries[n].glyph == Glyph::Folder });
        }
        n = end;
    }
    out
}

fn more_labels<S: Host>(k: &Kit, n: usize, hidden: usize, all: bool, folders: bool) -> El {
    let words = crate::words::more_mailboxes(folders, hidden, all);
    k.interactive(
        nav_row(k, format!("nav-more-{n}"), el(), &words, false, None)
            .expanded(all)
            .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::ToggleAllLabels, tx)),
    )
}

/// An account's name over its labels, under the Labels row in All accounts.
fn group(k: &Kit, name: &str) -> El {
    let i = theme::ink(k.dark);
    row().h(28.0).pl(NAV_TEXT_X + SECTION_IN).items_end().pb(6.0).child(text(name.to_owned()).font(ty::META).color(i.faint)).role("heading").label(name.to_owned())
}

/// A disclosure's spring: the Labels row's chevron turning and its labels folding open or shut.
const DISCLOSE: rune::Spring = rune::Spring::new(0.18, 0.0);

/// A label coming in under the Labels row as it opens: fading in a few points above its place;
/// gone quicker as it shuts.
fn label_in() -> rune::Transition {
    rune::Transition::offset(0.0, -4.0).combined(rune::Transition::opacity()).springs(rune::SpringPair::new(crate::shell::turn::OPEN_IN, crate::shell::turn::OPEN_OUT))
}

/// How far a label's words sit in from the Labels row's.
const SECTION_IN: f32 = 6.0;

/// The Labels (or Folders) row: a place like the others, its chevron after its name; a press
/// opens its labels under it, or closes them.
fn section_row<S: Host>(k: &Kit, word: &str, open: bool) -> El {
    let i = theme::ink(k.dark);
    let lead = icon(if word == "Folders" { &glyphs::FOLDER } else { &icons::TAG }, 16.0).color(i.muted);
    row()
        .key("nav-labels-row")
        .role("button")
        .label(word.to_owned())
        .expanded(open)
        .focusable(true)
        .focus_ring(2.0, -2.0, i.accent)
        .w_full()
        .h(nav_target())
        .pl(NAV_ROW_PL)
        .pr(12.0)
        .gap(NAV_ROW_GAP)
        .center_y()
        .radius(theme::depth::row())
        .hover(i.hover)
        .press(i.pressed)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(row().key("lead").size(18.0, 18.0).center().child(lead).a11y_hidden())
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(text(word.to_owned()).key("label").font(ty::NAV).color(i.text).truncate().shrink().a11y_hidden())
                // One chevron, turning down as the labels open (`DISCLOSE`).
                .child(icon(&icons::CHEVRON_RIGHT, 10.0).key("nav-labels-chevron").color(i.faint).rotate(if open { std::f32::consts::FRAC_PI_2 } else { 0.0 }).rotate_motion(DISCLOSE).a11y_hidden()),
        )
        .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::ToggleLabelSection, tx))
}

/// The picker's key, which its menu drops from.
const ACCOUNT_PICKER: &str = "nav-account-picker";

/// An account's SF Symbol in the native menu: its initial in a filled circle, as an avatar.
fn initial_symbol(name: &str) -> String {
    let c = name.chars().find(|c| c.is_ascii_alphanumeric()).map_or('a', |c| c.to_ascii_lowercase());
    format!("{c}.circle.fill")
}

/// A name with its number, as the menu says it: "Personal (25)".
fn with_number(name: &str, n: usize) -> String {
    if n > 0 { format!("{name} ({})", crate::mail::dir::grouped(n)) } else { name.to_owned() }
}

/// The sidebar's top: which account it shows, a pop-up button over the native menu. All
/// accounts (the default) shows the cross-account places; an account its own inbox, places and
/// labels. Choosing one goes to its inbox (All accounts: Inbox), the drawer staying open.
fn account_picker<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
    let dir = mail.directory();
    if dir.accounts.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let many = dir.accounts.len() > 1;
    let current = if many { mail.sidebar_account().map(str::to_owned) } else { Some(dir.accounts[0].info.id.clone()) };
    let name = current.as_deref().and_then(|id| dir.account(id)).map_or_else(|| "All accounts".to_owned(), |a| a.info.name.clone());
    // The menu: All accounts, each account (its initial as an avatar, its inbox's number, ⌥⌘1, ⌥⌘2…),
    // then Add Account… and Manage Accounts….
    let mut items: Vec<(String, String, String, Option<char>)> = Vec::new();
    let mut scopes: Vec<(String, MailScope)> = Vec::new();
    for (n, scope, _, _) in crate::mail::commands::account_choices(mail) {
        let digit = char::from_digit(n as u32 + 1, 10).filter(|_| n < 9);
        let (id, title, symbol) = if n == 0 {
            ("@all".to_owned(), with_number("All accounts", mail.inbox_number(&MailScope::Inboxes).0), "person.2.circle.fill".to_owned())
        } else {
            let a = &dir.accounts[n - 1];
            (a.info.id.clone(), with_number(&a.info.name, mail.inbox_number(&scope).0), initial_symbol(&a.info.name))
        };
        scopes.push((id.clone(), scope));
        items.push((id, title, symbol, digit));
    }
    if !many {
        let a = &dir.accounts[0];
        items.push((a.info.id.clone(), with_number(&a.info.name, mail.inbox_number(&MailScope::Inboxes).0), initial_symbol(&a.info.name), None));
    }
    let selected = current.unwrap_or_else(|| "@all".to_owned());
    let b = row()
        .key(ACCOUNT_PICKER)
        .role("button")
        .label(format!("Account: {name}"))
        .focusable(true)
        .focus_ring(2.0, -2.0, i.accent)
        .w_full()
        .h(nav_target())
        .pl(NAV_ROW_PL)
        .pr(10.0)
        .gap(NAV_ROW_GAP)
        .center_y()
        .radius(theme::depth::row())
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(row().size(18.0, 18.0).center().child(icon(if selected == "@all" { &icons::ACCOUNTS } else { &icons::ACCOUNT }, 16.0).color(i.muted)).a11y_hidden())
        .child(text(name).font(ty::NAV_CURRENT).color(i.text).truncate().grow(1.0).shrink().min_w(0.0).a11y_hidden())
        .child(icon(&icons::SELECTOR, 14.0).color(i.faint).group_color(i.muted).a11y_hidden())
        .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
            let mut menu = rune::PopupMenu::new().selected(&selected);
            for (id, title, symbol, digit) in &items {
                let mut item = rune::PopupItem::new(id.clone(), title.clone()).checked(*id == selected).symbol(symbol.clone());
                if let Some(shortcut) = digit.and_then(|d| format!("alt+mod+{d}").parse::<rune::Shortcut>().ok()) {
                    item = item.key_equivalent(shortcut);
                }
                menu = menu.item(item);
            }
            menu = menu.separator().item(rune::PopupItem::new("@add", "Add Account…").symbol("plus")).item(rune::PopupItem::new("@manage", "Manage Accounts…").symbol("gearshape"));
            let scopes = scopes.clone();
            tx.popup_menu(menu, ACCOUNT_PICKER, move |s: &mut S, picked, tx| match picked {
                Some("@add") => s.send(Event::AddAccount, tx),
                Some("@manage") => s.send(Event::OpenSettings, tx),
                Some(id) => {
                    if let Some((_, scope)) = scopes.iter().find(|(a, _)| a == id) {
                        s.send(Event::SetScope(scope.clone()), tx);
                    }
                }
                None => {}
            });
        });
    // A well in the sheet, as search's and the splits' are: it reads as a control, not a place.
    Some(k.interactive(theme::craft::well(b, k.dark)))
}

/// Whether any account can write (a read-only Google account offers it, and asks to allow
/// changes on the first try).
pub fn can_compose(mail: &Mail) -> bool {
    let dir = mail.directory();
    dir.accounts.iter().any(|a| crate::compose::can_account(a) != crate::compose::Can::No)
}

/// The drawer: the places, over the list from the left, as tall as the tray; `top` is where the
/// tray starts under the band. Esc, ← or a press outside closes it.
/// The places, then the labels under their row, in their scroll: the drawer's, and the pinned
/// sidebar's (`keys`: the drawer's, which the arrows move in and which takes the keys as it opens).
fn nav_scroll<S: Host>(k: &Kit, mail: &Mail, keys: bool) -> El {
    let i = theme::ink(k.dark);
    // A growth stack, so the Labels row's labels fold open and shut (`fold_glide`).
    let mut body = col().key("nav-body").w_full().px(NAV_INSET).pb(16.0).growth(rune::GrowthSpec { spring: crate::shell::turn::GAP, edge: rune::edge::NO_MASK });
    let entries = mail.switcher_entries();
    let seen = shown(mail, &entries);
    // Dynamic ⌘1..⌘0 (Ctrl+1..Ctrl+0 off macOS) shortcut map in exact top-to-bottom visible order.
    let shortcut_map: std::collections::HashMap<String, char> = shortcuts(mail).into_iter().map(|s| (s.row_key, s.digit)).collect();
    let ctrl_overlay = primary_mod_held() && matches!(mail.overlay(), crate::mail::Overlay::None | crate::mail::Overlay::Switcher { .. });
    // Rows folded away or gone since aren't targets.
    let seen_now: std::collections::HashSet<usize> = seen.iter().filter_map(|s| if let Shown::Entry(n, _) = s { Some(*n) } else { None }).collect();
    NAV_RECTS.with_borrow_mut(|m| m.retain(|n, _| seen_now.contains(n)));
    // Primary: Inbox (Needs you badge), Later (Snoozed), Receipts & Records, Newsletters,
    // Other (unread badge). Home tabs live exclusively across the top of Inbox.
    // Mail: All mail, Done (Archive), Drafts, Sent, (Scheduled), Starred, Spam, Trash.
    let reminders_scope = mail.reminders_scope();
    let mut mores = 0;
    let mut inbox_row: Option<El> = None;
    let mut mail_rows: Vec<(u8, El)> = Vec::new();
    // The labels and folders, gathered under the Labels row.
    let mut labels = col().key("nav-labels").w_full();
    for show in seen {
        let (n, open) = match show {
            Shown::Entry(n, open) => (n, open),
            Shown::More { hidden, all, folders } => {
                labels = labels.child(more_labels::<S>(k, mores, hidden, all, folders).pl(NAV_ROW_PL + SECTION_IN).transition(label_in()));
                mores += 1;
                continue;
            }
        };
        let e = &entries[n];
        let digit = shortcut_map.get(&format!("nav-{n}")).copied();
        if e.role == Some(Role::Other) && e.id.is_some() {
            // Later (Reminders) is promoted into the Primary section; skip duplicating it in Labels.
            if reminders_scope.as_ref() == Some(&e.scope) {
                continue;
            }
            if let Some(g) = &e.group {
                labels = labels.children((e.group_start && mores + n > 0).then(|| el().key(format!("nav-group-gap-{n}")).h(4.0))).child(group(k, g).key(format!("nav-group-{n}")).transition(label_in()));
            }
            labels = labels.child(entry_row::<S>(k, mail, n, e, open, digit, ctrl_overlay, None, None).transition(label_in()));
            continue;
        }
        let inbox = e.scope == MailScope::Inboxes || e.role == Some(Role::Inbox);
        if inbox && inbox_row.is_none() {
            inbox_row = Some(entry_row::<S>(k, mail, n, e, open, digit, ctrl_overlay, Some("Inbox"), Some(mail.inbox_number(&e.scope))));
            continue;
        }
        let (rank, label_override) = mail_row_rank_and_label(e);
        mail_rows.push((rank, entry_row::<S>(k, mail, n, e, open, digit, ctrl_overlay, label_override, None)));
    }
    if let Some(row_el) = inbox_row {
        body = body.child(row_el);
    }
    let has_accounts = !mail.directory().accounts.is_empty();
    if has_accounts {
        // Later (Snoozed / Reminders).
        body = body.child(place_row::<S>(
            k,
            mail,
            "nav-later",
            &icons::CLOCK,
            "Later",
            reminders_scope.clone(),
            mail.snoozed_count(),
            false,
            shortcut_map.get("nav-later").copied(),
            ctrl_overlay,
            // Not "Remind me", which would set one on whichever email is under the cursor.
            Some(Event::LaterIsEmpty),
        ));
        // Aplos sidebar buckets: Receipts & Records, Newsletters, Other (unread badge).
        for bucket in SidebarBucket::BUCKETS {
            let unread = mail.directory().bucket_unread(bucket);
            let row_key = format!("nav-bucket-{}", bucket.slug());
            body = body.child(place_row::<S>(
                k,
                mail,
                &row_key,
                bucket_glyph(bucket),
                bucket.label(),
                Some(dir::bucket_scope(bucket)),
                unread,
                false,
                shortcut_map.get(&row_key).copied(),
                ctrl_overlay,
                None,
            ));
        }
        // Mail section: All mail, Done (Archive), Drafts, Sent, (Scheduled), Starred, Spam, Trash.
        let all_sc = all_mail_scope();
        body = body.child(el().key("nav-mail-gap").h(SECTION_GAP).a11y_hidden());
        body = body.child(place_row::<S>(
            k,
            mail,
            "nav-all-mail",
            &icons::ALL_MAIL,
            "All mail",
            Some(all_sc),
            0,
            false,
            shortcut_map.get("nav-all-mail").copied(),
            ctrl_overlay,
            None,
        ));
    }
    mail_rows.sort_by_key(|(rank, _)| *rank);
    for (_, row_el) in mail_rows {
        body = body.child(row_el);
    }
    if let Some((word, open)) = mail.labels_section() {
        body = body.child(section_row::<S>(k, word, open));
        // Its labels fold open under it and shut into it: the row's room glides (a disclosure's
        // spring), the labels fade in a few points down from their places as it opens.
        let labels = if open {
            // A hairline down from the row's glyph, along its labels.
            let x = NAV_LINE_X;
            labels.pt(2.0).pb(2.0).child(el().key("nav-labels-line").pin(Some(x), Some(4.0), None, Some(4.0)).w(1.0).fill(i.rule).transition(label_in()).a11y_hidden())
        } else {
            labels
        };
        body = body.child(labels.clip_rounded(0.0).fold_glide(DISCLOSE));
    }
    let scroll = col()
        .key("nav-scroll")
        .role("navigation")
        .label("Folders")
        // The row the arrows are on, for a screen reader: the keys stay here as they move.
        .active_descendant(match mail.overlay() { crate::mail::Overlay::Switcher { active } => format!("nav-{active}"), _ => String::new() })
        .focusable(true)
        .no_focus_ring();
    // Docked, its rows take the keys themselves: the scroll round them isn't a stop of its own.
    let scroll = if keys { scroll.autofocus() } else { scroll.tab_index(-1) };
    let scroll = scroll
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(16.0)
        .scroll_margin(20.0)
        .child(body);
    scroll
}

fn drawer<S: Host>(k: &Kit, mail: &Mail, accounts: &crate::accounts::Accounts, top: f32, update: bool, modal: bool) -> El {
    let i = theme::ink(k.dark);
    let scroll = nav_scroll::<S>(k, mail, true);
    // A sheet (tier 3) floating over the tray it came out across, on the tray's own top edge and
    // a gutter in from the window's side and foot: the tray's corners, so the two register, and
    // the sheet's edge, light and shadow (theme::depth). Its first row keeps a row's inset from
    // its top, as its rows do from its sides.
    let g = theme::depth::gutter();
    let sheet = col()
        .key("nav-sheet")
        .w(WIDTH)
        .h_full()
        .min_h(0.0)
        .radius(theme::depth::TRAY)
        .fill(i.raised)
        .border(1.0, i.edge)
        .child(
            col()
                .key("nav-held")
                .w_full()
                .h_full()
                .min_h(0.0)
                .pt(NAV_INSET)
                .clip_rounded(theme::depth::TRAY)
                // The account picker stands over the places, still as they scroll.
                .children(account_picker::<S>(k, mail).map(|p| row().w_full().px(NAV_INSET).pb(6.0).child(p)))
                .child(k.scroll_bar(scroll))
                .child(foot::<S>(k, mail, accounts, WIDTH, update)),
        );
    // Modal on the visible sheet itself (not the padded outer wrapper), so clicks above the
    // drawer over the band (drawer button, tab pills) or in the outer gutters count as outside
    // and dismiss it.
    let sheet = if modal {
        let close = |s: &mut S| s.send_quiet(Event::CloseOverlay);
        sheet.role("dialog").label("Folders").modal(true, close).modal_click_outside(true)
    } else {
        sheet
    };
    let sheet = k.elevate(sheet, &k.elevation.overlay);
    col()
        .key("nav")
        .w(WIDTH + 2.0 * g + theme::frame::safe()[3])
        .h_full()
        .min_h(0.0)
        .pr(g)
        .pt(top)
        .pl(g + theme::frame::safe()[3])
        .pb(g + theme::frame::safe()[2])
        .child(sheet)
        .transition(rune::Transition::none())
}

/// The drawer in `layer` while it's open: the arrows or J and K move, Return goes, Escape or a
/// press outside closes. Rows being dragged open it too, to drop on (not modal then: the drag
/// keeps the pointer).
pub fn mount<S: Host>(k: &Kit, mail: &Mail, accounts: &crate::accounts::Accounts, top: f32, update: bool, layer: &mut Vec<El>) {
    // Pinned, the sidebar is in the window itself (`pinned`): no drawer over it.
    if pinned_width(mail) > 0.0 {
        return;
    }
    let dragging = mail.row_drag().is_some();
    if !dragging && !matches!(mail.overlay(), crate::mail::Overlay::Switcher { .. }) {
        return;
    }
    shown_this_frame();
    // Out of the window's leading edge, where its glyph is, and back into it; what it holds
    // comes whole with it.
    let panel = drawer::<S>(k, mail, accounts, top, update, !dragging).transition(crate::shell::turn::drawer()).instant_changes();
    if dragging {
        layer.push(panel.absolute(0.0, 0.0));
        return;
    }
    layer.push(el().key("drawer-scrim").absolute(0.0, 0.0).w_full().h_full().fill(theme::depth::scrim(k.dark)).transition(crate::shell::turn::drawer_scrim()).a11y_hidden());
    layer.push(panel.absolute(0.0, 0.0));
}

/// The foot: the account (one of the person's own) and Settings.
/// The foot, with the mail store's state over it: the disk full, damage seen while running,
/// mail downloading again after a repair (quiet lines), or what a repair couldn't keep (a
/// notice that stays until OK).
fn foot<S: Host>(k: &Kit, mail: &Mail, accounts: &crate::accounts::Accounts, width: f32, update: bool) -> El {
    let i = theme::ink(k.dark);
    let body = foot_body::<S>(k, mail, accounts, width);
    let dir = mail.directory();
    // One quiet line each, nothing modal: what still works is the point.
    let quiet = |key: &str, words: &str| row().key(key.to_owned()).w_full().px(20.0).pt(8.0).child(text(words.to_owned()).font(ty::META).color(i.muted).wrap().w_full()).role("status");
    let mut lines = Vec::new();
    if dir.disk_full {
        lines.push(quiet("nav-disk-full", DISK_FULL));
    }
    // (A store that can't be read at all is said once, where the mail would be.)
    if dir.damaged && !dir.unreadable {
        lines.push(quiet("nav-store-damaged", crate::words::STORE_DAMAGED));
    }
    match mail.repair_now() {
        crate::mail::RepairNow::Repairing => lines.push(quiet("nav-store-repairing", crate::words::STORE_REPAIRING)),
        crate::mail::RepairNow::Refused => lines.push(quiet("nav-store-refused", crate::words::STORE_REFUSED)),
        crate::mail::RepairNow::Done => {}
    }
    // Older mail waiting for a better network, said once whole (the account's line says no more).
    // With Download anyway, for this session (6W8).
    let chip = |key: &str, words: &str, on: bool| {
        k.interactive(
            row()
                .key(key.to_owned())
                .role("button")
                .label(words)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .h(26.0)
                .px(10.0)
                .center()
                .radius(7.0)
                .craft_key(k.dark)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(text(words.to_owned()).font(weight(ty::META, 520.0)).color(i.text).a11y_hidden())
                .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::DownloadAnyway(on), tx)),
        )
    };
    if let Some(reason) = paused(mail) {
        lines.push(col().key("nav-paused-wrap").w_full().gap(6.0).child(quiet("nav-paused", crate::words::backfill_paused(reason))).child(row().w_full().px(20.0).child(chip("nav-download-anyway", "Download anyway", true))));
    } else if dir.download_anyway && downloading_on_metered(mail) {
        lines.push(col().key("nav-anyway-wrap").w_full().gap(6.0).child(quiet("nav-anyway", crate::words::DOWNLOADING_ANYWAY)).child(row().w_full().px(20.0).child(chip("nav-download-stop", "Stop", false))));
    }
    match &dir.repair {
        // Not beside "Paused on a metered connection": nothing is downloading then.
        crate::mail::dir::RepairSay::Downloading if !dir.damaged && paused(mail).is_none() => lines.push(quiet("nav-store-repaired", crate::words::STORE_REDOWNLOADING)),
        crate::mail::dir::RepairSay::Lost(words) => {
            let ok = row()
                .key("nav-repair-ok")
                .role("button")
                .label("OK")
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .h(28.0)
                .px(12.0)
                .center()
                .radius(7.0)
                .craft_key(k.dark)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(text("OK").font(weight(ty::NAV, 520.0)).color(i.text).a11y_hidden())
                .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::DismissRepair, tx));
            let note = col()
                .key("nav-store-lost")
                .role("status")
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .radius(10.0)
                .fill(i.raised)
                .border(1.0, i.edge)
                .child(text(words.clone()).font(ty::UI).color(i.text).wrap().w_full())
                .child(row().w_full().justify_end().child(k.interactive(ok)));
            lines.push(row().key("nav-store-lost-wrap").w_full().px(10.0).pt(8.0).child(note));
        }
        _ => {}
    }
    // A new version ready: Restart to update, its dot where the rows' glyphs stand, its words on
    // theirs.
    if update {
        lines.push(row().key("nav-update-wrap").w_full().px(NAV_INSET).pt(8.0).child(crate::parts::bar::update_line::<S>(k, "nav-update", NAV_ROW_PL + 6.0, NAV_ROW_GAP + 6.0)));
    }
    if lines.is_empty() {
        return body;
    }
    col().key("nav-foot-disk").w_full().children(lines).child(body)
}

/// Why older mail waits (metered, Low Data Mode), when it waits for one of the person's accounts
/// whose sync is otherwise well.
fn paused(mail: &Mail) -> Option<&'static str> {
    mail.directory().accounts.iter().filter(|a| a.info.kind != "synthetic").find_map(|a| {
        (a.backfill != inbox_api::BackfillState::Complete && matches!(a.sync, inbox_api::SyncState::Idle | inbox_api::SyncState::Syncing { .. }) && a.trouble.is_none()).then_some(a.inventory.paused).flatten()
    })
}

/// Older mail still coming while Download anyway is on (the path the engine reports is then
/// the one it acts on, not the metered one, so it isn't asked).
fn downloading_on_metered(mail: &Mail) -> bool {
    mail.directory().accounts.iter().filter(|a| a.info.kind != "synthetic").any(|a| a.backfill != inbox_api::BackfillState::Complete)
}

/// Said in the sidebar's foot and Settings while the disk is full.
pub const DISK_FULL: &str = "The disk is full. Mail already here still reads; free some space to keep syncing.";

/// How an account whose mail has stopped stands, in a word that always fits.
fn stopped_word(mail: &Mail) -> &'static str {
    if mail.directory().offline() { "Offline" } else { crate::words::NOT_UPDATING_SHORT }
}

fn foot_body<S: Host>(k: &Kit, mail: &Mail, accounts: &crate::accounts::Accounts, width: f32) -> El {
    let i = theme::ink(k.dark);
    let dir = mail.directory();
    let settings_keys = keys::label(&Hotkey::primary(Key::Char(',')));
    let mut foot = row().key("nav-foot").w_full().px(NAV_INSET).pt(8.0).pb(12.0).gap(4.0).center_y();
    // While the mail is the demo's, what it is and adding one's own sit at the foot, in sight.
    let demo = (dir.ready && dir.demo()).then(|| {
        let add = row()
            .key("nav-add-account")
            .role("button")
            .label("Add account")
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .h(theme::frame::target())
            .px(12.0)
            .center_y()
            .radius(8.0)
            .craft_key(k.dark)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
            .child(text("Add account").font(weight(ty::NAV, 520.0)).color(i.text).a11y_hidden())
            .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::AddAccount, tx));
        col()
            .key("nav-demo")
            .w_full()
            .px(20.0)
            .pt(10.0)
            .pb(4.0)
            .gap(10.0)
            // A fact, not instructions (appearance 60): the button says the rest.
            .child(text("Demo mail").font(ty::UI).color(i.muted).w_full())
            .child(row().child(k.interactive(add)))
    });
    // No account yet: the foot is Settings alone (the one action is in the pane).
    if dir.none() {
        let settings = k.interactive(
            nav_row(k, "nav-settings".into(), icon(&icons::GEAR, 16.0).color(i.muted), "Settings", false, Some(keycap::words_for(k, &Hotkey::primary(Key::Char(',')))))
                .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::OpenSettings, tx)),
        );
        return col().key("nav-foot-all").w_full().child(foot.child(settings));
    }
    // The account the line over the list has a Try again for.
    let offered = mail.stopped_line().and_then(|l| match l.action {
        crate::mail::stopped::StoppedAction::PutRight(crate::mail::UndoRef::Retry(id)) => Some(id),
        _ => None,
    });
    match dir.accounts.as_slice() {
        [a] if !dir.demo() => {
            let read_only = Rights::of(a).read_only();
            // Where its mail stands, only when that's news. A failure that will retry by itself is a
            // quiet fact; only what needs the person (signing in again, a certificate) is
            // emphasised, with the action right there.
            let (state, _) = crate::parts::accounts::state_words(mail, a, accounts);
            let needs = matches!(a.sync, inbox_api::SyncState::SignInNeeded | inbox_api::SyncState::Retry { cause: inbox_api::Fault::AuthRequired | inbox_api::Fault::Credentials | inbox_api::Fault::Certificate, .. });
            // Paused for the network: the line over the foot says it whole.
            let quiet = !needs && (state == "Up to date" || state.starts_with("Up to date at") || (a.inventory.paused.is_some() && state.starts_with("Paused")));
            // The header repair, only when it's long and at work now (never its count).
            let repairing = quiet && crate::mail::dir::repairing(a, &dir.progress(&a.info.id), crate::compose::now_ms());
            let quiet = quiet && !repairing;
            // Can't sync, by itself or when asked: the engine waits longer each time (minutes, not
            // "a moment"), so the line says what's true, since when, with Try again (2N3).
            let trying = accounts.busy.contains(&a.info.id);
            let stuck = !needs && !trying && (state.starts_with("Couldn't sync") || state.starts_with("Offline") || matches!(a.sync, inbox_api::SyncState::Retry { cause, .. } if !matches!(cause, inbox_api::Fault::RateLimited(_))));
            // Offline there is nothing to try: it comes back with the connection.
            // Nor a second Try again beside the one over the list.
            let retry_now = stuck && !mail.away() && offered.as_deref() != Some(a.info.id.as_str());
            // One line in the room the foot has (the account's glyphs beside it), the longest
            // words that fit; the whole state stays in the line's tooltip. A download's count
            // alone may take two lines.
            // Two glyphs beside it either way: Try again or Add account, and Settings.
            let room = width - 20.0 - 16.0 - 18.0 - 10.0 - 2.0 * SMALL + if retry_now { 0.0 } else { 4.0 };
            let fit = |words: &[String]| -> String {
                words.iter().find(|w| rune::text::measure(w, &[], ty::META, None).0 <= room).or(words.last()).cloned().unwrap_or_default()
            };
            let short = if needs {
                let certificate = matches!(a.sync, inbox_api::SyncState::Retry { cause: inbox_api::Fault::Certificate, .. });
                fit(&[state.clone(), if certificate { "Server not trusted" } else { "Needs sign-in" }.to_owned()])
            } else if repairing {
                fit(&["Updating older mail".to_owned(), "Updating…".to_owned()])
            } else if trying && (state.starts_with("Couldn't sync") || state.starts_with("Offline") || matches!(a.sync, inbox_api::SyncState::Retry { .. })) {
                "Trying…".to_owned()
            } else if stuck {
                // One short word, never cut: since when and why is said over the list, and by the
                // line's own tooltip.
                stopped_word(mail).to_owned()
            } else if state.starts_with("Syncing") {
                "Syncing…".to_owned()
            } else if state.contains("downloading older mail") {
                fit(&["Downloading older mail".to_owned(), "Downloading…".to_owned()])
            } else if let Some(eta) = crate::mail::dir::eta_secs(a, &dir.progress(&a.info.id), crate::compose::now_ms()) {
                // Older mail on its way, by time left rather than counts (Settings has those).
                // Two lines at most where it needs them, as the counts had.
                let whole = crate::words::older_mail(a, Some(eta), None);
                let bare = whole.trim_start_matches("Older mail · ").to_owned();
                fit(&[whole, bare])
            } else if state.contains(" downloaded") {
                // How much is here, while it's on its way: the longest form that fits on its line
                // ("Older mail · 43 of about 48 downloaded", then "… · 43 of about 48", then
                // "43 of about 48"), never cut mid-word.
                let whole = state.trim_start_matches("Up to date · ").trim_start_matches("Syncing · ").to_owned();
                let counts = whole.replace(" downloaded so far", " so far").replace(" downloaded", "");
                let bare = counts.trim_start_matches("Older mail · ").to_owned();
                fit(&[whole, counts, bare])
            } else if state.starts_with("Paused") {
                fit(&[state.clone(), "Paused by the server".to_owned(), "Paused".to_owned()])
            } else {
                state.clone()
            };
            let problem = needs;
            let account_label = if quiet || short.is_empty() {
                format!("{}{}, settings", a.info.name, if read_only { ", read-only" } else { "" })
            } else {
                format!("{}{}, {short}, settings", a.info.name, if read_only { ", read-only" } else { "" })
            };
            let who = row()
                .key("nav-account")
                // The line's end gives up the room Add account and Settings take to stand apart.
                .pr(4.0)
                .role("button")
                .label(account_label)
                .focusable(true)
                .focus_ring(2.0, -2.0, i.accent)
                .min_h(ROW)
                .py(5.0)
                .pl(10.0)
                .gap(10.0)
                .grow(1.0)
                .min_w(0.0)
                .center_y()
                .radius(8.0)
                .hover(i.hover)
                .press(i.pressed)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(a.info.name.clone()).font(ty::NAV).color(i.text).truncate().a11y_hidden())
                        .children((!quiet).then(|| {
                            let line = text(short.clone()).font(ty::META).color(if problem { k.c.danger.fg } else { i.muted }).help(match crate::parts::accounts::trouble_words(mail, a) {
                                Some((why, _)) if stuck => why,
                                _ if short == state => String::new(),
                                _ => state.clone(),
                            }).a11y_hidden();
                            // Two lines when even the shortest form doesn't fit one (a narrow
                            // sidebar, big counts): never cut mid-number.
                            if accounts.through.contains_key(&a.info.id) || rune::text::measure(&short, &[], ty::META, None).0 > room { line.wrap().max_lines(2) } else { line.truncate() }
                        })),
                );
            let _ = read_only;
            let gear = row()
                .key("nav-settings")
                .role("button")
                .label("Settings")
                .help(tooltip::unless_touch(tooltip::with_keys("Settings", &keys::primary(','))))
                .help_above()
                .shortcut_hint(settings_keys)
                .focusable(true)
                .focus_ring(2.0, -2.0, i.accent)
                .size(theme::frame::target(), theme::frame::target())
                .center()
                .radius(8.0)
                .hover(i.hover)
                .press(i.pressed)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
                .child(icon(&icons::GEAR, 16.0).color(i.muted).a11y_hidden())
                .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::OpenSettings, tx));
            foot = foot.child(who.on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::OpenSettings, tx)));
            // Can't sync: Try again, quietly, beside Settings (one line, not a row of its own).
            if retry_now {
                let id = a.info.id.clone();
                let retry = row()
                    .key("nav-try-again")
                    .role("button")
                    .label("Try again")
                    .help("Try again")
                    .help_above()
                    .focusable(true)
                    .focus_ring(2.0, -2.0, i.accent)
                    .size(SMALL, ROW)
                    .center()
                    .radius(8.0)
                    .hover(i.hover)
                    .press(i.pressed)
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(rune::Cursor::Pointer)
                    .child(icon(&icons::RETRY, 16.0).color(i.muted).a11y_hidden())
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| s.account(crate::accounts::Action::Sync(id.clone()), tx));
                foot = foot.child(retry);
            }
            // Beside Try again the two glyphs sit closer, so the line keeps its words at the
            // narrowest sidebar.
            // Another account, from here as from Settings: a quiet + where there's room.
            if !retry_now {
                let add = row()
                    .key("nav-add-account")
                    .role("button")
                    .label("Add account")
                    .help("Add account")
                    .help_above()
                    .focusable(true)
                    .focus_ring(2.0, -2.0, i.accent)
                    .size(SMALL, ROW)
                    .center()
                    .radius(8.0)
                    .hover(i.hover)
                    .press(i.pressed)
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(rune::Cursor::Pointer)
                    .child(icon(&icons::PLUS, 16.0).color(i.muted).a11y_hidden())
                    .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::AddAccount, tx));
                // 2 pt from Settings, so the two targets don't touch.
                foot = foot.child(add.mr(2.0)).gap(0.0);
            }
            foot = foot.child(if theme::frame::finger() { gear } else { gear.w(SMALL) });
            if retry_now {
                foot = foot.gap(0.0);
            }
            // What needs the person, with its action right there.
            if needs && !matches!(a.sync, inbox_api::SyncState::Retry { cause: inbox_api::Fault::Certificate, .. }) {
                // Put right on the provider's site: the kept password is tried again.
                let fine = crate::words::password_is_fine(a.trouble.as_ref());
                let said = if fine { "Try again" } else { "Sign in again" };
                let id = a.info.id.clone();
                let act = row()
                    .key("nav-sign-in")
                    .role("button")
                    .label(said)
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .h(30.0)
                    .px(12.0)
                    .center_y()
                    .radius(8.0)
                    .craft_key(k.dark)
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(rune::Cursor::Pointer)
                    .child(text(said).font(weight(ty::UI, 560.0)).color(i.text).a11y_hidden())
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| s.account(if fine { crate::accounts::Action::Sync(id.clone()) } else { crate::accounts::Action::SignInAgain(id.clone()) }, tx));
                return col().key("nav-foot-all").w_full().child(foot).child(row().w_full().px(20.0).pb(12.0).child(k.interactive(act)));
            }
        }
        _ => {
            let settings = k.interactive(
                nav_row(k, "nav-settings".into(), icon(&icons::GEAR, 16.0).color(i.muted), "Settings", false, Some(keycap::words_for(k, &Hotkey::primary(Key::Char(',')))))
                    .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::OpenSettings, tx)),
            );
            // Another account, from the sidebar as from Settings (not for the demo, which has
            // its own Add account above).
            // Nor while the store can't be read: the accounts are there, only unread (6B1).
            let foot_col = if dir.demo() || dir.unreadable {
                col()
            } else {
                col().w_full().child(k.interactive(
                    nav_row(k, "nav-add-account".into(), icon(&icons::PLUS, 16.0).color(i.muted), "Add account", false, None).on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::AddAccount, tx)),
                ))
            };
            foot = foot.child(foot_col.w_full().child(settings));
            // With several accounts, each that needs something says so on a line of its own,
            // with its action: Sign in again, or Try again (3W4).
            let mut lines = col().key("nav-foot-accounts").w_full().px(10.0).gap(2.0);
            let mut any = false;
            // The whole computer offline: one line for all of them, with nothing to press.
            let away = mail.away_words().filter(|_| !dir.demo());
            if let Some(words) = &away {
                any = true;
                lines = lines.child(row().key("nav-state-offline").w_full().min_h(30.0).px(10.0).center_y().role("status").label(words.clone()).child(text(words.clone()).font(ty::META).color(i.muted).truncate().shrink().min_w(0.0).a11y_hidden()));
            }
            for a in dir.accounts.iter().filter(|_| !dir.demo() && away.is_none()) {
                use crate::mail::dir::Reach;
                let reach = dir.reach(&a.info.id);
                // Something to put right that signing in again doesn't: its button is only a sign,
                // so the line says what.
                let acts = a.trouble.as_ref().and_then(crate::words::acts_short);
                let stopped = dir.stopped_folders(&a.info.id);
                let (short_owned, words_owned, problem) = match reach {
                    _ if let Some(what) = acts => {
                        let short = what.to_owned();
                        let words = a.trouble.as_ref().map(|t| crate::words::trouble(t, mail.clock(), crate::words::server_of(a))).unwrap_or_else(|| short.clone());
                        (short, words, true)
                    }
                    Reach::Ok if stopped.is_empty() => continue,
                    Reach::Ok => {
                        let line = crate::words::folders_refused(&stopped);
                        (line.clone(), line, false)
                    }
                    Reach::SignIn => {
                        let short = "Needs to be signed in again".to_owned();
                        let words = a.trouble.as_ref().map(|t| crate::words::trouble(t, mail.clock(), crate::words::server_of(a))).unwrap_or_else(|| short.clone());
                        (short, words, true)
                    }
                    Reach::Paused => {
                        let short = "Paused".to_owned();
                        let words = a.trouble.as_ref().map(|t| crate::words::trouble(t, mail.clock(), crate::words::server_of(a))).unwrap_or_else(|| short.clone());
                        (short, words, false)
                    }
                    Reach::Offline | Reach::CantSync => {
                        let short = stopped_word(mail).to_owned();
                        let words = a.trouble.as_ref().map(|t| crate::words::trouble(t, mail.clock(), crate::words::server_of(a))).unwrap_or_else(|| short.clone());
                        (short, words, false)
                    }
                };
                let short = short_owned.as_str();
                let words = words_owned.as_str();
                any = true;
                let id = a.info.id.clone();
                let name = a.info.name.clone();
                let action: Option<El> = match reach {
                    // The line over the list has it.
                    Reach::Offline | Reach::CantSync | Reach::Paused if offered.as_ref() == Some(&id) => None,
                    Reach::SignIn if !crate::words::password_is_fine(a.trouble.as_ref()) => Some(row()
                        .key(format!("nav-sign-in-{id}"))
                        .role("button")
                        .label(format!("Sign in to {name} again"))
                        .focusable(true)
                        .focus_ring(2.0, 1.0, i.accent)
                        .h(26.0)
                        .px(10.0)
                        .center_y()
                        .radius(7.0)
                        .craft_key(k.dark)
                        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                        .cursor(rune::Cursor::Pointer)
                        .child(text("Sign in again").font(weight(ty::META, 560.0)).color(i.text).a11y_hidden())
                        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.account(crate::accounts::Action::SignInAgain(id.clone()), tx))),
                    _ => Some(row()
                        .key(format!("nav-retry-{id}"))
                        .role("button")
                        .label(format!("Try {name} again"))
                        .help("Try again")
                        .help_above()
                        .focusable(true)
                        .focus_ring(2.0, -2.0, i.accent)
                        .size(SMALL, 26.0)
                        .center()
                        .radius(7.0)
                        .hover(i.hover)
                        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                        .cursor(rune::Cursor::Pointer)
                        .child(icon(&icons::RETRY, 14.0).color(i.muted).a11y_hidden())
                        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.account(crate::accounts::Action::Sync(id.clone()), tx))),
                };
                lines = lines.child(
                    row()
                        .key(format!("nav-state-{}", a.info.id))
                        .w_full()
                        .min_h(30.0)
                        .px(10.0)
                        .gap(8.0)
                        .center_y()
                        // The button says what to do; the line names whose it is (and how it
                        // stands, where the action is a glyph).
                        .child({
                            // Beside Sign in again the line names the account alone. Otherwise a long
                            // name gives way to how it stands, which is never cut. The tooltip says it all.
                            let line = text(a.info.name.clone()).font(ty::META).color(if problem { k.c.danger.fg } else { i.muted }).truncate().shrink().min_w(0.0);
                            let short = (!problem || acts.is_some()).then(|| text(format!(" · {short}")).key("nav-state-word").font(ty::META).color(if problem { k.c.danger.fg } else { i.muted }));
                            row().grow(1.0).min_w(0.0).shrink().center_y().help(words.to_owned()).child(line).children(short)
                        })
                        .children(action.map(|b| k.interactive(b))),
                );
            }
            if any {
                return col().key("nav-foot-all").w_full().child(lines).child(foot);
            }
        }
    }
    match demo {
        Some(d) => col().key("nav-foot-all").w_full().child(d).child(foot),
        None => col().key("nav-foot-all").w_full().child(foot),
    }
}

/// The sidebar docked in the window, a toggle at the band's start opening and closing it, rather
/// than the drawer that slides over the list (Settings › Appearance › Sidebar).
pub fn docked(mail: &Mail) -> bool {
    mail.sidebar_docked()
}

thread_local! {
    /// The sidebar on its way out or away: (where it started, when, how wide it is this frame).
    /// None at rest.
    static SLIDE: std::cell::Cell<Option<(f32, f64, f32)>> = const { std::cell::Cell::new(None) };
}

/// How long the sidebar takes to come or go: the drawer's time.
const SLIDE_SECS: f64 = 0.22;

/// The sidebar starts coming or going from where it is now (`now` on the window's clock).
pub fn begin_slide(mail: &Mail, now: f64) {
    let from = shown_width(mail);
    SLIDE.set(Some((from, now, from)));
}

/// The sidebar comes in from nothing, where it stands open: the first run's page, which had the
/// window to itself, has given way to the inbox.
pub fn slide_in(mail: &Mail, now: f64) {
    if pinned_width(mail) > 0.0 {
        SLIDE.set(Some((0.0, now, 0.0)));
    }
}

/// One frame of the slide: how wide the sidebar is now, eased out as the drawer comes (fast,
/// then settling), the window laid out again around it as if it were being resized, so
/// everything beside it (the band's tabs and search, the rows' times and marks) moves with it
/// and nothing jumps. True while it's moving; it asks for the next frame. Reduce Motion: there.
pub fn step(mail: &Mail, now: f64, tx: &mut Tx) -> bool {
    let hover_changed = step_hover(now, tx);
    let Some((from, start, _)) = SLIDE.get() else { return hover_changed };
    let to = pinned_width(mail);
    let t = if crate::shell::turn::reduced() { 1.0 } else { ((now - start) / SLIDE_SECS).clamp(0.0, 1.0) as f32 };
    if t >= 1.0 {
        SLIDE.set(None);
        return true;
    }
    let eased = 1.0 - (1.0 - t).powi(3);
    SLIDE.set(Some((from, start, from + (to - from) * eased)));
    tx.wake_after(std::time::Duration::ZERO);
    let _ = hover_changed;
    true
}

#[cfg(debug_assertions)]
fn test_sidebar_width() -> Option<f32> {
    static W: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *W.get_or_init(|| {
        inbox_api::lab_var_os!("INBOX_TEST_SIDEBAR_W")
            .and_then(|v| v.to_str().and_then(|s| s.parse::<f32>().ok()))
            .map(|w| w.clamp(0.0, PINNED))
    })
}

/// How wide the sidebar is this frame: on its way, or where it rests.
pub fn shown_width(mail: &Mail) -> f32 {
    #[cfg(debug_assertions)]
    if docked(mail) && let Some(w) = test_sidebar_width() {
        return w;
    }
    SLIDE.get().map_or_else(|| pinned_width(mail), |(_, _, w)| w)
}

/// The pinned sidebar's width.
pub const PINNED: f32 = 260.0;

/// How much of the window the pinned sidebar takes: none while it's put away (collapsed by the
/// user, transiently tucked below `LEFT_SIDEBAR_MIN_W`, or tucked by Ask below `BOTH_SIDEBARS_MIN_W`).
pub fn pinned_width(mail: &Mail) -> f32 {
    if docked(mail) && mail.sidebar_effectively_pinned() { PINNED } else { 0.0 }
}

/// The sidebar's toggle: a window with its sidebar, right-aligned in the docked sidebar's head
/// while it's open and at the band's start (past the traffic lights) while it's collapsed or
/// auto-tucked (opening a transient slide-over drawer below `LEFT_SIDEBAR_MIN_W`).
pub fn toggle<S: Host>(k: &Kit, mail: &Mail) -> El {
    let i = theme::ink(k.dark);
    let on = mail.sidebar_effectively_pinned()
        || (mail.sidebar_docked() && matches!(mail.overlay(), crate::mail::Overlay::Switcher { .. }));
    // A problem that lasts, while the sidebar that says it is hidden (docs/style.md, Notices).
    let trouble = if on { None } else { crate::shell::places::lasting(mail) };
    let words = match &trouble {
        _ if on => "Hide sidebar".to_owned(),
        Some((why, _)) => format!("Show sidebar · {why}"),
        None => "Show sidebar".to_owned(),
    };
    let b = row()
        .key(crate::shell::zen::FOLDERS_KEY)
        .role("button")
        .label(words.clone())
        .help(crate::parts::tooltip::unless_touch(crate::parts::tooltip::with_hotkey(&words, &crate::mail::commands::SIDEBAR[0])))
        .shortcut_hint(crate::keys::label(&crate::mail::commands::SIDEBAR[0]))
        .size(theme::frame::target(), theme::frame::target())
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&icons::SIDEBAR, 17.0).color(i.muted).group_color(i.text).a11y_hidden())
        .children(trouble.map(|(_, needs)| crate::shell::places::trouble_dot(k, needs, theme::frame::target(), 17.0)))
        .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::ToggleSidebar, tx));
    k.interactive(theme::craft::press(b))
}

/// The pinned sidebar: on the window's own ground beside the tray, with the right-aligned
/// sidebar toggle in its head (past the traffic lights spacer), then the account picker, the
/// places and labels, and the foot, as the drawer has them.
#[allow(clippy::too_many_arguments)]
pub fn pinned<S: Host>(k: &Kit, mail: &Mail, accounts: &crate::accounts::Accounts, update: bool, head: f32, lead: f32, extras: Vec<El>) -> El {
    shown_this_frame();
    let g = theme::depth::GUTTER;
    // Flush-canvas themes (`T3 Code`) have 0pt outer gutter beside the sidebar, so add matching
    // trailing inset inside the sidebar so rows, picker, and toggle stay symmetrically framed.
    let trail_g = if theme::depth::flush_canvas() { g } else { 0.0 };
    let scroll = nav_scroll::<S>(k, mail, false);
    col()
        .key("nav-pinned")
        // It rides its slot's end as the slot opens and shuts (`step`): in from the leading edge.
        .transition(rune::Transition::none())
        .instant_changes()
        .w(PINNED)
        .h_full()
        .min_h(0.0)
        .pl(theme::frame::safe()[3])
        .pb(g + theme::frame::safe()[2].min(g))
        // Header strip on the traffic lights' line; the single continuous window-level sidebar
        // toggle (`shell/mod.rs`) aligns right inside this header at rest (`PINNED -
        // pinned_toggle_inset() - target`) so it never clips or teleports during the slide.
        .child(
            row()
                .key("nav-pinned-head")
                .w_full()
                .h(head)
                .pl(lead)
                .pr(pinned_toggle_inset())
                .center_y()
                .window_drag()
                .child(el().key("nav-pinned-head-spacer").grow(1.0).min_w(0.0).a11y_hidden()),
        )
        .child(
            col()
                .key("nav-held")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .pl(g)
                .pr(trail_g)
                // What the band said of the mail (new senders, away, the first download).
                .children(extras.into_iter().map(|e| row().w_full().px(NAV_INSET + 4.0).pb(8.0).min_w(0.0).child(e)))
                .children(account_picker::<S>(k, mail).map(|p| row().w_full().px(NAV_INSET).pb(6.0).child(p)))
                .child(k.scroll_bar(scroll))
                .child(foot::<S>(k, mail, accounts, PINNED - g - trail_g, update)),
        )
}

/// Every sidebar destination's page key (`Mail::page`) in the exact top-to-bottom order shown
/// in the sidebar: Primary (Inbox + Home splits, Later, Receipts & Records, Newsletters,
/// Everything Else), Mail (All mail, Done, Drafts, Sent, Scheduled, Spam, Trash), then Labels
/// and Folders. Used by `shell::turn` for vertical page transitions.
pub fn page_order(mail: &Mail) -> Vec<String> {
    let entries = mail.switcher_entries();
    let mut top = Vec::new();
    let mut mail_places: Vec<(u8, String)> = Vec::new();
    let mut labels = Vec::new();
    let mut inbox_done = false;
    let reminders_scope = mail.reminders_scope();
    let key_for = |scope: &MailScope| match scope {
        MailScope::Mailbox(id) if mail.is_pinned(id.as_str()) => format!("pin-{}", id.as_str()),
        _ => format!("place-{}-", scope.mailbox_id()),
    };
    for e in &entries {
        if e.role == Some(Role::Other) && e.id.is_some() {
            if reminders_scope.as_ref() != Some(&e.scope) {
                labels.push(key_for(&e.scope));
            }
            continue;
        }
        let inbox = e.scope == MailScope::Inboxes || e.role == Some(Role::Inbox);
        if inbox && !inbox_done {
            inbox_done = true;
            top.push(key_for(&e.scope));
            if e.scope == MailScope::Inboxes
                && mail.directory().accounts.len() == 1
                && let Some(b) = mail.directory().inbox_of(&mail.directory().accounts[0].info.id)
            {
                top.push(format!("place-{}-", b.id));
            }
            top.push("split-inbox".to_owned());
            let live: Vec<crate::mail::strip::Tabbed> = mail.tabs().into_iter().filter(|t| t.key.starts_with("split-") || t.key.starts_with("own-")).collect();
            if live.is_empty() {
                for s in inbox_core::views::PresetId::Splits.spec().sections {
                    top.push(format!("split-{}", s.id));
                }
                for s in mail.own_splits() {
                    top.push(format!("own-{}", s.id));
                }
            } else {
                for t in live {
                    top.push(t.key);
                }
            }
            continue;
        }
        let rank = match (e.role, e.glyph) {
            (Some(Role::Archive | Role::All), _) => 1u8,
            (Some(Role::Drafts), _) => 2u8,
            (Some(Role::Sent), _) => 3u8,
            (_, Glyph::Scheduled) => 4u8,
            (Some(Role::Starred), _) => 5u8,
            (Some(Role::Junk), _) => 6u8,
            (Some(Role::Trash), _) => 7u8,
            _ => 8u8,
        };
        mail_places.push((rank, key_for(&e.scope)));
    }
    if let Some(sc) = reminders_scope {
        top.push(key_for(&sc));
    }
    for bucket in SidebarBucket::BUCKETS {
        top.push(format!("place-{}-", bucket.scope_str()));
    }
    top.push("place-@live-".to_owned());
    for b in mail.directory().boxes.iter().filter(|b| Role::of(&b.role) == Role::All) {
        top.push(format!("place-{}-", b.id));
    }
    mail_places.sort_by_key(|(rank, _)| *rank);
    top.extend(mail_places.into_iter().map(|(_, k)| k));
    top.extend(labels);
    top
}

/// A glyph alone, no key round it, a quiet fill under the pointer: the sidebar's toggle, search
/// and New message, and the band's New message.
/// `tip` is its tooltip ([`tooltip`]); `caps` its keys.
pub fn bare_button<S: Host>(k: &Kit, key: &str, glyph: &'static Icon, label: &str, tip: String, caps: &[impl AsRef<str>], event: Event) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(tooltip::unless_touch(tip))
        .shortcut_hint(keys::join(caps))
        .size(theme::frame::target(), theme::frame::target())
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(glyph, 16.0).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx));
    k.interactive(theme::craft::press(b))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    struct TestHost {
        mail: Mail,
        accounts: crate::accounts::Accounts,
        band_clicks: usize,
    }

    impl TestHost {
        fn drawer_open() -> Self {
            let mut mail = Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new());
            mail.set_sidebar_docked(false);
            let _ = mail.step(Event::ToggleSwitcher, 0.0);
            assert!(matches!(mail.overlay(), crate::mail::Overlay::Switcher { .. }));
            Self { mail, accounts: crate::accounts::Accounts::default(), band_clicks: 0 }
        }
    }

    impl Host for TestHost {
        fn mail(&self) -> &Mail { &self.mail }
        fn send(&mut self, event: Event, _tx: &mut Tx) { let _ = self.mail.step(event, 0.0); }
        fn send_quiet(&mut self, event: Event) { let _ = self.mail.step(event, 0.0); }
        fn reply_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn thread_find(&self) -> &rune::TextEdit { unreachable!() }
        fn thread_find_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn query_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn visible_rows(&mut self, _: std::ops::Range<usize>) {}
        fn accounts(&self) -> &crate::accounts::Accounts { &self.accounts }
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

    const TOP: f32 = 52.0;

    fn test_view(s: &TestHost, cx: &mut rune::Cx<TestHost>) -> El {
        let settings = s.mail.settings();
        let look = theme::begin(cx, false, &settings.theme, settings.accent, s.mail.clock());
        let k = theme::kit(look);
        let mut layer = Vec::new();
        mount::<TestHost>(&k, &s.mail, &s.accounts, TOP, false, &mut layer);
        let base = col()
            .key("window")
            .w_full()
            .h_full()
            .child(
                row()
                    .key("band")
                    .w_full()
                    .h(TOP)
                    .child(el().key("drawer-btn").size(32.0, 32.0).on_press(|s: &mut TestHost| s.band_clicks += 1))
                    .child(el().key("tab-btn").size(120.0, 32.0).on_press(|s: &mut TestHost| s.band_clicks += 1)),
            );
        rune_kit::root(base, layer)
    }

    fn click_point(x: f32, y: f32) -> (bool, usize) {
        let mut rt = rune::Runtime::new(TestHost::drawer_open(), test_view, (1000.0, 800.0), rune::Env::new(true, 1.0));
        // Settle the slide-in transition so nav-sheet is at its resting position.
        rt.frame(0.0);
        rt.frame(1.0);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let still_open = matches!(rt.state.mail.overlay(), crate::mail::Overlay::Switcher { .. });
        (still_open, rt.state.band_clicks)
    }

    #[test]
    fn clicking_outside_drawer_sheet_closes_it_including_band_above() {
        let g = theme::depth::gutter();
        // Inside the visible drawer sheet: stays open.
        assert_eq!(click_point(g + 80.0, TOP + 120.0), (true, 0));
        // Above the drawer over the drawer button and tab buttons: closes without activating band controls.
        assert_eq!(click_point(16.0, 16.0), (false, 0));
        assert_eq!(click_point(100.0, 16.0), (false, 0));
        assert_eq!(click_point(250.0, TOP - 4.0), (false, 0));
        // To the right of the drawer sheet (both immediately in the gutter and further right): closes.
        assert_eq!(click_point(g + WIDTH + 2.0, TOP + 120.0), (false, 0));
        assert_eq!(click_point(500.0, 300.0), (false, 0));
        // In the left and bottom gutters outside the sheet: closes.
        if g > 1.0 {
            assert_eq!(click_point(1.0, TOP + 120.0), (false, 0));
            assert_eq!(click_point(g + 80.0, 800.0 - 1.0), (false, 0));
        }
    }

    #[test]
    fn page_order_follows_primary_buckets_then_mail() {
        let mail = Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new());
        let order = page_order(&mail);
        let pos = |k: &str| order.iter().position(|x| x == k);
        assert!(pos("split-needs_you") < pos("split-updates"));
        assert!(pos("split-updates") < pos("split-new_people"));
        assert!(pos("split-new_people") < pos("split-waiting_on"));
        assert!(pos("split-waiting_on") < pos("place-@bucket:records-"));
        assert!(pos("place-@bucket:records-") < pos("place-@bucket:newsletters-"));
        assert!(pos("place-@bucket:newsletters-") < pos("place-@bucket:everything_else-"));
        assert!(pos("place-@bucket:everything_else-") < pos("place-@live-"));
    }

    /// A notice stands far from any account's name: what the person must do names its account,
    /// also where there is only one.
    #[test]
    fn a_sign_in_that_is_needed_names_its_account() {
        let mut page = full_directory();
        page.accounts[0].sync = inbox_api::SyncState::SignInNeeded;
        let said: Vec<String> = crate::shell::places::troubles(&mail_with(page)).into_iter().map(|t| t.words).collect();
        assert_eq!(said, ["Can't sign in to Personal."]);
    }

    /// A folder the server won't open says so: empty, in its account's line, and nowhere else.
    #[test]
    fn a_folder_the_server_wont_open_says_so() {
        let mut page = full_directory();
        let clock = inbox_core::LocalClock::new(0, 0);
        page.accounts[0].info.kind = "imap".into();
        page.accounts[0].last_synced_ms = Some(1);
        page.boxes[3].refused = true;
        let (refused, fine) = (page.boxes[3].id.clone(), page.boxes[5].id.clone());
        let mut never = page.clone();
        never.boxes[3].backfill = inbox_api::BoxBackfill::Unknown;
        let mail = mail_with(page);
        let note = |id: String| mail.directory().empty_note(&inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(id)), &clock);
        assert_eq!(note(refused).as_deref(), Some(crate::words::FOLDER_REFUSED));
        assert_eq!(note(fine), None);
        assert_eq!(mail.directory().refused("acct-1"), ["Archive"]);
        assert_eq!(mail.directory().stopped_folders("acct-1"), ["Archive"]);
        let accounts = crate::accounts::Accounts::default();
        assert_eq!(crate::parts::accounts::state_words(&mail, &mail.directory().accounts[0], &accounts).0, "“Archive” isn't updating");
        let never_mail = mail_with(never);
        assert!(never_mail.directory().stopped_folders("acct-1").is_empty());
        assert_ne!(
            crate::parts::accounts::state_words(&never_mail, &never_mail.directory().accounts[0], &accounts).0,
            "“Archive” isn't updating",
            "1-account sidebar foot must stay quiet for a folder that was never read"
        );
        assert_eq!(crate::words::folders_refused(&["Archive"]), "“Archive” isn't updating");
        assert_eq!(crate::words::folders_refused(&["Archive", "Receipts"]), "2 folders aren't updating");
        assert!(crate::shell::places::troubles(&mail).is_empty(), "the account itself is fine");
    }

    pub(crate) fn mail_with_full_sidebar() -> Mail {
        mail_with(full_directory())
    }

    /// With the sidebar hidden, mail that has stopped is still told: at once where only the person
    /// can fix it, else once it has lasted; a try that failed a moment ago shows nothing.
    #[test]
    fn the_folders_glyph_points_to_a_lasting_problem() {
        use inbox_api::{Trouble, TroubleKind};
        // Two accounts, so that the words must say which.
        let page = || {
            let mut page = full_directory();
            let mut work = page.accounts[0].clone();
            work.info.id = "acct-2".into();
            work.info.name = "Work".into();
            page.accounts.push(work);
            page
        };
        let told = |kind, minutes: i64, reason| {
            let mut mail = mail_with(page());
            let since_ms = mail.clock().now_ms - minutes * 60_000;
            mail.show_trouble(Trouble { kind, since_ms, attempts: 1, next_attempt_ms: None, reason });
            // (A scene's stays when the engine's next page arrives.)
            let _ = mail.answer(crate::mail::Req::Directory, Ok(inbox_api::Answer::Directory(page())), 0.0);
            crate::shell::places::lasting(&mail).map(|(words, needs)| {
                // The tooltip and the spoken name say it: the dot's colour alone tells too little.
                let says = if kind == TroubleKind::SignIn { "Can't sign in to Personal." } else { "Personal: Can't reach " };
                assert!(words.starts_with(says), "{words}");
                needs
            })
        };
        assert_eq!(crate::shell::places::lasting(&mail_with_full_sidebar()), None);
        assert_eq!(told(TroubleKind::SignIn, 0, None), Some(true));
        assert_eq!(told(TroubleKind::Unavailable, 1, Some("serverUnreachable")), None);
        assert_eq!(told(TroubleKind::Unavailable, 10, Some("serverUnreachable")), Some(false));
    }

    /// Someone whose account sends from either of two addresses.
    pub(crate) fn mail_with_two_senders() -> Mail {
        let mut dir = full_directory();
        let a = &mut dir.accounts[0];
        a.info.address = Some("jordan.ellis@postbox.example".into());
        a.identities = serde_json::from_value(serde_json::json!([
            { "address": "jordan.ellis@postbox.example", "name": "Jordan Ellis", "default": true, "verified": true, "signature_html": "", "signature": "" },
            { "address": "jordan@wrenandfox.example", "name": "Jordan Ellis", "default": false, "verified": true, "signature_html": "", "signature": "" },
        ]))
        .expect("two addresses");
        mail_with(dir)
    }

    pub(crate) fn mail_with(dir: inbox_api::DirectoryPage) -> Mail {
        let mut mail = Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new());
        mail.engine_ready();
        let _ = mail.answer(crate::mail::Req::Directory, Ok(inbox_api::Answer::Directory(dir)), 0.0);
        mail
    }

    pub(crate) fn full_directory() -> inbox_api::DirectoryPage {
        let mk_box = |id: &str, name: &str, role: &str| inbox_api::BoxInfo {
            account: "acct-1".into(),
            id: id.into(),
            name: name.into(),
            role: role.into(),
            count: inbox_api::Count { total: 0, unread: 0 },
            parent: None,
            leaf: name.into(),
            depth: 0,
            hidden: false,
            backfill: inbox_api::BoxBackfill::Complete,
            refused: false,
            assigned: false,
            suggested_role: None,
            color: None,
            provider: None,
            provider_unit: None,
        };
        let mk_unified = |id: &str, name: &str, role: &str| inbox_api::BoxInfo {
            account: String::new(),
            id: id.into(),
            name: name.into(),
            role: role.into(),
            count: inbox_api::Count { total: 0, unread: 0 },
            parent: None,
            leaf: name.into(),
            depth: 0,
            hidden: false,
            backfill: inbox_api::BoxBackfill::Complete,
            refused: false,
            assigned: false,
            suggested_role: None,
            color: None,
            provider: None,
            provider_unit: None,
        };
        inbox_api::DirectoryPage {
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
                    id: "acct-1".into(),
                    name: "Personal".into(),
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
            boxes: vec![
                mk_box("b-inbox", "INBOX", "inbox"),
                mk_box("b-reminders", inbox_api::SNOOZE_LABEL, ""),
                mk_box("b-all", "All Mail", "all"),
                mk_box("b-archive", "Archive", "archive"),
                mk_box("b-drafts", "Drafts", "drafts"),
                mk_box("b-sent", "Sent", "sent"),
                mk_box("b-starred", "Starred", "flagged"),
                mk_box("b-spam", "Spam", "junk"),
                mk_box("b-trash", "Trash", "trash"),
            ],
            unified: vec![
                mk_unified("@inboxes", "Inbox", "inbox"),
                mk_unified("@archive", "Archive", "archive"),
                mk_unified("@drafts", "Drafts", "drafts"),
                mk_unified("@sent", "Sent", "sent"),
                mk_unified("@starred", "Starred", "flagged"),
                mk_unified("@junk", "Spam", "junk"),
                mk_unified("@trash", "Trash", "trash"),
            ],
            inbox: inbox_api::Count { total: 5, unread: 2 },
            provider_inbox: None, needs_you: vec![],
            provider_starred: None,
            starred: inbox_api::Count { total: 0, unread: 0 },
        }
    }

    #[test]
    fn a_chosen_gmail_accounts_all_mail_box_is_its_done() {
        // Two rows went to it, All mail and its own, both lit at once. The engine lists there what's
        // out of the inbox, so it's the account's Done; All mail goes to everything.
        let mut dir = full_directory();
        dir.boxes.retain(|b| b.role != "archive");
        let mut other = dir.accounts[0].clone();
        other.info.id = "acct-2".into();
        other.info.name = "Work".into();
        dir.accounts.push(other);
        let mut mail = mail_with(dir);
        let all = MailScope::Mailbox(inbox_core::model::MailboxId::new("b-all".to_owned()));
        let _ = mail.step(Event::SetScope(all.clone()), 1.0);
        assert_ne!(all_mail_scope(), all);
        let entries = mail.switcher_entries();
        let rows: Vec<_> = visible(&mail).into_iter().filter(|&n| entries[n].scope == all).collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(mail_row_rank_and_label(&entries[rows[0]]).1, Some("Done"));
    }

    #[test]
    fn a_place_every_account_shares_keeps_the_chosen_account() {
        // After All mail, Inbox went to every account's, and the one chosen had to be picked again.
        let mut dir = full_directory();
        let mut other = dir.accounts[0].clone();
        other.info.id = "acct-2".into();
        other.info.name = "Work".into();
        dir.accounts.push(other);
        let own = dir.boxes.iter().find(|b| b.role == "inbox").expect("the account has an inbox").id.clone();
        let own = MailScope::Mailbox(inbox_core::model::MailboxId::new(own));
        let mut mail = mail_with(dir);
        let inbox = |mail: &Mail| mail.switcher_entries().into_iter().find(|e| e.scope == MailScope::Inboxes || e.role == Some(Role::Inbox)).expect("Inbox is a row").scope;
        let shared: Vec<MailScope> = std::iter::once(all_mail_scope()).chain(SidebarBucket::BUCKETS.into_iter().map(dir::bucket_scope)).collect();

        let mut now = 0.0;
        let mut go = |mail: &mut Mail, scope: &MailScope| {
            now += 1.0;
            let _ = mail.step(Event::SetScope(scope.clone()), now);
        };
        go(&mut mail, &own);
        for place in &shared {
            go(&mut mail, place);
            assert_eq!(mail.sidebar_account(), Some("acct-1"), "{place:?}");
            assert_eq!(inbox(&mail), own, "Inbox goes back to the chosen account from {place:?}");
            assert!(mail.past_chosen_account(), "and the band says the list is every account's");
        }

        // All accounts, picked in the switcher, lets it go; the same places keep that too.
        go(&mut mail, &MailScope::Inboxes);
        for place in &shared {
            go(&mut mail, place);
            assert_eq!(mail.sidebar_account(), None, "{place:?}");
            assert_eq!(inbox(&mail), MailScope::Inboxes);
            assert!(!mail.past_chosen_account());
        }
    }

    #[test]
    fn drafting_is_offered_as_what_it_does() {
        use crate::mail::commands::Command;
        use inbox_core::Group;
        let draft = Event::Write(crate::write::Act::Start);
        let list = || vec![Command { group: Group::Conversation, label: crate::words::WRITE_DRAFT.to_owned(), event: draft.clone(), keys: vec![Hotkey::primary(Key::Char('j'))], chord: None, checked: None }];
        let offered = |mail: &Mail, typed: bool| {
            let mut c = list();
            mail.offer_drafting(&mut c, typed);
            c
        };
        let mut mail = mail_with_full_sidebar();
        mail.ai.config = Some(inbox_api::AiConfigView::default());
        // No AI: not in the list as it opens, and typed for, it says it sets one up.
        assert!(offered(&mail, false).is_empty());
        let found = offered(&mail, true);
        assert_eq!((found[0].label.as_str(), &found[0].event), (crate::words::SET_UP_DRAFTS, &Event::OpenSettingsAt("ai-heading")));
        assert!(found[0].keys.is_empty(), "its key does something else");
        // OpenCode connected, with no key for any other AI: it drafts, so it's there by its name.
        mail.set_opencode(inbox_api::OpenCode { on: true, model: None, models: Vec::new(), address: None, absent: false, here: Default::default(), problem: None, resumes_at_ms: None, sorting_off: false, writes: false });
        for typed in [false, true] {
            assert_eq!(offered(&mail, typed), list());
        }
    }

    #[test]
    fn an_empty_later_touches_no_email() {
        // It opened "Remind me" for the email under the cursor.
        let mail = mail_with_full_sidebar();
        let later = |mail: &Mail| shortcuts(mail).into_iter().find(|s| s.label == "Later").expect("Later is a row").event;
        let expected = mail.reminders_scope().map_or(Event::LaterIsEmpty, Event::SetScope);
        assert_eq!(later(&mail), expected);
        let mut dir = full_directory();
        dir.boxes.retain(|b| b.name != inbox_api::SNOOZE_LABEL);
        let mut mail = mail_with(dir);
        assert_eq!(later(&mail), Event::LaterIsEmpty);
        let _ = mail.step(Event::LaterIsEmpty, 1.0);
        assert!(*mail.overlay() == crate::mail::Overlay::None);
        assert!(matches!(mail.notice(), crate::mail::Notice::Shown { text, .. } if text == crate::words::LATER_IS_EMPTY));
    }

    #[test]
    fn dynamic_sidebar_shortcuts_assign_1_through_0_in_top_to_bottom_order() {
        let mail = mail_with_full_sidebar();
        let items = shortcuts(&mail);
        assert_eq!(items.len(), 10, "at most 10 items get 1..9, 0");
        let pairs: Vec<(char, &str)> = items.iter().map(|s| (s.digit, s.label.as_str())).collect();
        assert_eq!(
            pairs,
            vec![
                ('1', "Inbox"),
                ('2', "Later"),
                ('3', "Receipts & Records"),
                ('4', "Newsletters"),
                ('5', "Other"),
                ('6', "All mail"),
                ('7', "Done"),
                ('8', "Drafts"),
                ('9', "Sent"),
                ('0', "Starred"),
            ]
        );
        // Spam and Trash sit past slot 0 and receive no number shortcut.
        assert!(!items.iter().any(|s| s.label == "Spam" || s.label == "Trash"));
        assert_eq!(digit_to_slot('1'), Some(0));
        assert_eq!(digit_to_slot('9'), Some(8));
        assert_eq!(digit_to_slot('0'), Some(9));
        assert_eq!(digit_to_slot('a'), None);
        assert_eq!(slot_to_digit(0), Some('1'));
        assert_eq!(slot_to_digit(9), Some('0'));
        assert_eq!(slot_to_digit(10), None);
    }

    #[test]
    fn primary_digit_shortcuts_navigate_to_matching_sidebar_destination() {
        let mail = mail_with_full_sidebar();
        let mut host = TestHost { mail, accounts: crate::accounts::Accounts::default(), band_clicks: 0 };
        let mut tx = rune::Tx::default();

        // Jump to slot 3 (Receipts & Records) via digit '3'.
        assert!(activate_shortcut(&mut host, '3', &mut tx));
        assert_eq!(host.mail.route().scope, dir::bucket_scope(SidebarBucket::ReceiptsRecords));

        // Jump to slot 4 (Newsletters) via digit '4'.
        assert!(activate_shortcut(&mut host, '4', &mut tx));
        assert_eq!(host.mail.route().scope, dir::bucket_scope(SidebarBucket::Newsletters));

        // Jump to slot 10 (Starred) via digit '0'.
        assert!(activate_shortcut(&mut host, '0', &mut tx));
        assert_eq!(host.mail.route().scope, MailScope::Starred);

        // Jump back to slot 1 (Inbox) via digit '1'.
        assert!(activate_shortcut(&mut host, '1', &mut tx));
        assert_eq!(host.mail.route().scope, MailScope::Inboxes);

        // Non-digit does nothing.
        assert!(!activate_shortcut(&mut host, 'x', &mut tx));
    }

    #[test]
    fn key_extractors_separate_sidebar_primary_digits_from_opt_primary_accounts() {
        let cmd_only = rune::Mods { cmd: true, shift: false, alt: false, ctrl: false, logo: cfg!(target_os = "macos") };
        let opt_cmd = rune::Mods { cmd: true, shift: false, alt: true, ctrl: false, logo: cfg!(target_os = "macos") };
        let shift_cmd = rune::Mods { cmd: true, shift: true, alt: false, ctrl: false, logo: cfg!(target_os = "macos") };

        // ⌘1..⌘0 -> sidebar navigation, never account switching.
        let ev_cmd_1 = rune::KeyEvent { key: rune::Key::Command('1'), mods: cmd_only };
        assert_eq!(crate::app::sidebar_shortcut_digit(&ev_cmd_1, Some('1')), Some('1'));
        assert_eq!(crate::app::account_shortcut_digit(&ev_cmd_1, Some('1')), None);

        let ev_cmd_0 = rune::KeyEvent { key: rune::Key::Command('0'), mods: cmd_only };
        assert_eq!(crate::app::sidebar_shortcut_digit(&ev_cmd_0, Some('0')), Some('0'));
        assert_eq!(crate::app::account_shortcut_digit(&ev_cmd_0, Some('0')), None);

        // ⌥⌘1..⌥⌘9 -> account switching (even when macOS Option maps '1' to '¡'), never sidebar navigation.
        let ev_opt_cmd_1 = rune::KeyEvent { key: rune::Key::Command('¡'), mods: opt_cmd };
        assert_eq!(crate::app::sidebar_shortcut_digit(&ev_opt_cmd_1, Some('1')), None);
        assert_eq!(crate::app::account_shortcut_digit(&ev_opt_cmd_1, Some('1')), Some('1'));

        // ⌥⌘0 -> zoom reset, not an account slot.
        let ev_opt_cmd_0 = rune::KeyEvent { key: rune::Key::Command('º'), mods: opt_cmd };
        assert_eq!(crate::app::account_shortcut_digit(&ev_opt_cmd_0, Some('0')), None);

        // ⇧⌘3 -> macOS screenshot chord, never matched by sidebar or accounts.
        let ev_shift_cmd_3 = rune::KeyEvent { key: rune::Key::Command('3'), mods: shift_cmd };
        assert_eq!(crate::app::sidebar_shortcut_digit(&ev_shift_cmd_3, Some('3')), None);
        assert_eq!(crate::app::account_shortcut_digit(&ev_shift_cmd_3, Some('3')), None);
    }

    #[test]
    fn hover_dwell_state_machine_delays_reveal_and_clears_immediately() {
        let mut d = HoverDwell::default();
        assert!(!d.is_revealed("nav-0"));

        // Enter row A at t = 1.0: starts dwelling, NOT yet revealed, schedules wake.
        let (changed, wake) = d.on_hover("nav-0", true, 1.0);
        assert!(!changed);
        assert_eq!(wake, Some(1.0 + HOVER_DWELL_SECS));
        assert!(!d.is_revealed("nav-0"));

        // Brief drive-by mouseover leaves at t = 1.15 (< HOVER_DWELL_SECS): clears cleanly with no flash.
        let (changed, wake) = d.on_hover("nav-0", false, 1.15);
        assert!(!changed);
        assert_eq!(wake, None);
        assert_eq!(d.tick(2.0), (false, None));
        assert!(!d.is_revealed("nav-0"));

        // Re-enter row A at t = 2.0; before deadline still hidden.
        let (changed, wake) = d.on_hover("nav-0", true, 2.0);
        assert!(!changed);
        assert_eq!(wake, Some(2.0 + HOVER_DWELL_SECS));
        let (changed, next_wake) = d.tick(2.0 + HOVER_DWELL_SECS - 0.05);
        assert!(!changed);
        assert_eq!(next_wake, Some(2.0 + HOVER_DWELL_SECS));
        assert!(!d.is_revealed("nav-0"));

        // Once dwell elapses, badge reveals!
        let (changed, next_wake) = d.tick(2.0 + HOVER_DWELL_SECS);
        assert!(changed);
        assert_eq!(next_wake, None);
        assert!(d.is_revealed("nav-0"));

        // Moving to row B hides row A immediately and starts a fresh dwell for row B.
        let (changed, wake) = d.on_hover("nav-later", true, 3.0);
        assert!(changed);
        assert_eq!(wake, Some(3.0 + HOVER_DWELL_SECS));
        assert!(!d.is_revealed("nav-0"));
        assert!(!d.is_revealed("nav-later"));

        // Out-of-order leave from old row A does not clobber row B's dwell.
        let (changed, wake) = d.on_hover("nav-0", false, 3.01);
        assert!(!changed);
        assert_eq!(wake, None);
        assert_eq!(d.row_key.as_deref(), Some("nav-later"));

        // Dwell elapses on row B -> reveals; leaving row B clears immediately.
        assert_eq!(d.tick(3.0 + HOVER_DWELL_SECS), (true, None));
        assert!(d.is_revealed("nav-later"));
        assert_eq!(d.on_hover("nav-later", false, 3.6), (true, None));
        assert!(!d.is_revealed("nav-later"));
    }

    #[test]
    fn hold_primary_modifier_overlay_and_focus_loss_reset() {
        // Start clean.
        let _ = on_window_blur();
        assert!(!primary_mod_held());

        let clean_primary = rune::Mods { cmd: true, shift: false, alt: false, ctrl: false, logo: cfg!(target_os = "macos") };
        let opt_primary = rune::Mods { cmd: true, shift: false, alt: true, ctrl: false, logo: cfg!(target_os = "macos") };
        let empty = rune::Mods::default();

        // Holding clean primary modifier activates overlay.
        assert!(update_modifiers(clean_primary));
        assert!(primary_mod_held());
        // Redundant modifier update reports unchanged so caller can mark live_only().
        assert!(!update_modifiers(clean_primary));

        // Adding Alt (e.g. ⌥⌘ for accounts) disarms the sidebar number overlay.
        assert!(update_modifiers(opt_primary));
        assert!(!primary_mod_held());

        // Re-holding clean primary modifier activates overlay again.
        assert!(update_modifiers(clean_primary));
        assert!(primary_mod_held());

        // Also seed a revealed hover state, then simulate window blur: BOTH reset cleanly.
        HOVER_DWELL.with_borrow_mut(|d| {
            d.on_hover("nav-0", true, 1.0);
            d.tick(1.0 + HOVER_DWELL_SECS);
            assert!(d.is_revealed("nav-0"));
        });
        assert!(on_window_blur());
        assert!(!primary_mod_held());
        assert!(!is_hover_revealed("nav-0"));

        // Release after blur is a clean no-op.
        assert!(!update_modifiers(empty));
    }

    #[test]
    fn pinned_sidebar_geometry_and_rows_stay_invariant_when_ask_narrows_mail_tray() {
        struct PinnedHost {
            host: TestHost,
            mail_tray_w: f32,
        }

        impl Host for PinnedHost {
            fn mail(&self) -> &Mail { self.host.mail() }
            fn send(&mut self, event: Event, tx: &mut Tx) { self.host.send(event, tx); }
            fn send_quiet(&mut self, event: Event) { self.host.send_quiet(event); }
            fn reply_edit(&mut self) -> &mut rune::TextEdit { self.host.reply_edit() }
            fn thread_find(&self) -> &rune::TextEdit { self.host.thread_find() }
            fn thread_find_edit(&mut self) -> &mut rune::TextEdit { self.host.thread_find_edit() }
            fn query_edit(&mut self) -> &mut rune::TextEdit { self.host.query_edit() }
            fn visible_rows(&mut self, r: std::ops::Range<usize>) { self.host.visible_rows(r); }
            fn accounts(&self) -> &crate::accounts::Accounts { self.host.accounts() }
            fn mac(&self) -> crate::native::MacState { self.host.mac() }
            fn send_when_read(&mut self, k: inbox_api::Key, e: Event, tx: &mut Tx) { self.host.send_when_read(k, e, tx); }
            fn set_mac(&mut self, c: crate::native::MacChange, tx: &mut Tx) { self.host.set_mac(c, tx); }
            fn remote_act(&mut self, a: crate::remote::Act, tx: &mut Tx) { self.host.remote_act(a, tx); }
            fn remote_back(&mut self) -> bool { self.host.remote_back() }
            fn servers_act(&mut self, a: crate::servers::Act, tx: &mut Tx) { self.host.servers_act(a, tx); }
            fn invite_edit(&mut self) -> &mut rune::TextEdit { self.host.invite_edit() }
            fn mac_name_edit(&mut self) -> &mut rune::TextEdit { self.host.mac_name_edit() }
            fn form_edit(&mut self, f: crate::accounts::Field) -> &mut rune::TextEdit { self.host.form_edit(f) }
            fn rename_edit(&mut self) -> &mut rune::TextEdit { self.host.rename_edit() }
            fn client_rename_edit(&mut self) -> &mut rune::TextEdit { self.host.client_rename_edit() }
            fn account(&mut self, a: crate::accounts::Action, tx: &mut Tx) { self.host.account(a, tx); }
            fn html(&self) -> &crate::html::Html { self.host.html() }
            fn html_mut(&mut self) -> &mut crate::html::Html { self.host.html_mut() }
            fn html_event(&mut self, e: inbox_html_rune::HtmlViewEvent, tx: &mut Tx) { self.host.html_event(e, tx); }
            fn composer(&self) -> &crate::compose::Composer { self.host.composer() }
            fn compose_mut(&mut self) -> &mut crate::compose::Composer { self.host.compose_mut() }
            fn compose_edit(&mut self, f: crate::compose::Field) -> &mut rune::TextEdit { self.host.compose_edit(f) }
            fn compose_edited(&mut self, f: crate::compose::Field, tx: &mut Tx) { self.host.compose_edited(f, tx); }
            fn compose_enter(&mut self, f: crate::compose::Field) { self.host.compose_enter(f); }
            fn compose_suggest(&mut self, f: crate::compose::Field, d: i32) -> bool { self.host.compose_suggest(f, d) }
            fn compose_accept(&mut self, f: crate::compose::Field) -> bool { self.host.compose_accept(f) }
            fn compose_hide_people(&mut self) { self.host.compose_hide_people(); }
            fn compose_pick(&mut self, f: crate::compose::Field, v: String) { self.host.compose_pick(f, v); }
            fn compose_remove(&mut self, f: crate::compose::Field, i: usize) { self.host.compose_remove(f, i); }
            fn compose_toggle(&mut self, on: bool) { self.host.compose_toggle(on); }
            fn compose_show_bcc(&mut self) { self.host.compose_show_bcc(); }
            fn compose_keep_this(&mut self) { self.host.compose_keep_this(); }
            fn compose_open_other(&mut self, tx: &mut Tx) { self.host.compose_open_other(tx); }
            fn compose_paste(&mut self, f: crate::compose::Field, v: &str) { self.host.compose_paste(f, v); }
            fn compose_line(&mut self, v: &str) { self.host.compose_line(v); }
            fn compose_attach(&mut self, p: &[std::path::PathBuf], tx: &mut Tx) { self.host.compose_attach(p, tx); }
            fn compose_attach_picture(&mut self, b: &[u8], tx: &mut Tx) { self.host.compose_attach_picture(b, tx); }
            fn compose_unattach(&mut self, i: usize, tx: &mut Tx) { self.host.compose_unattach(i, tx); }
            fn compose_all_files(&mut self) { self.host.compose_all_files(); }
            fn opener_blocks(&mut self, k: &rune::KeyEvent, tx: &Tx) -> bool { self.host.opener_blocks(k, tx) }
            fn cancel_remove(&mut self) -> bool { self.host.cancel_remove() }
            fn signature_edit(&mut self, a: &str) -> &mut rune::TextEdit { self.host.signature_edit(a) }
            fn signature_changed(&mut self, a: &str, tx: &mut Tx) { self.host.signature_changed(a, tx); }
            fn signature_open(&mut self, a: Option<String>, tx: &mut Tx) { self.host.signature_open(a, tx); }
            fn set_default_from(&mut self, a: &str, s: &str, tx: &mut Tx) { self.host.set_default_from(a, s, tx); }
            fn opencode_edit(&mut self) -> &mut crate::mail::OpenCodeState { self.host.opencode_edit() }
            fn compose_moving(&mut self, t: f64) { self.host.compose_moving(t); }
            fn compose_from_open(&mut self) { self.host.compose_from_open(); }
            fn compose_from_typed(&mut self, v: &str) -> String { self.host.compose_from_typed(v) }
            fn compose_later_open(&mut self, o: bool) { self.host.compose_later_open(o); }
            fn compose_later(&mut self) -> &mut rune::TextEdit { self.host.compose_later() }
            fn compose_later_unread(&mut self) { self.host.compose_later_unread(); }
            fn compose_from(&mut self, a: String, n: String) { self.host.compose_from(a, n); }
            fn writer_edit(&mut self) -> &mut rune::TextEdit { self.host.writer_edit() }
            fn snippet_edit(&mut self, n: bool) -> &mut rune::TextEdit { self.host.snippet_edit(n) }
            fn rule_edit(&mut self, f: crate::mail::rules::Field) -> &mut rune::TextEdit { self.host.rule_edit(f) }
            fn agents_act(&mut self, a: crate::agents::Act, tx: &mut Tx) { self.host.agents_act(a, tx); }
            fn settings_section(&self) -> crate::parts::settings::Section { self.host.settings_section() }
            fn set_settings_section(&mut self, s: crate::parts::settings::Section) { self.host.set_settings_section(s); }
            fn settings_search(&self) -> &rune::TextEdit { self.host.settings_search() }
            fn settings_search_edit(&mut self) -> &mut rune::TextEdit { self.host.settings_search_edit() }
        }

        fn pinned_view(s: &PinnedHost, cx: &mut rune::Cx<PinnedHost>) -> El {
            theme::frame::set_touch(false);
            theme::frame::set_safe([0.0; 4]);
            theme::frame::set_width(s.mail_tray_w);
            let settings = s.host.mail.settings();
            let look = theme::begin(cx, true, &settings.theme, settings.accent, s.host.mail.clock());
            let k = theme::kit(look);
            let lead = theme::depth::gutter() + TOGGLE_LEAD;
            col()
                .key("sidebar-wrap")
                .w(PINNED)
                .h(760.0)
                .child(pinned::<PinnedHost>(&k, &s.host.mail, &s.host.accounts, false, 48.0, lead, Vec::new()))
        }

        let mut mail = mail_with_full_sidebar();
        mail.set_sidebar_docked(true);
        let state = PinnedHost {
            host: TestHost { mail, accounts: crate::accounts::Accounts::default(), band_clicks: 0 },
            mail_tray_w: 948.0,
        };
        let mut rt = rune::Runtime::new(state, pinned_view, (PINNED, 760.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);

        let snapshot = |rt: &rune::Runtime<PinnedHost>| -> Vec<(String, [f32; 4])> {
            rt.elements()
                .into_iter()
                .filter_map(|e| {
                    let k = e.key?;
                    if matches!(k.as_str(), "nav-pinned" | "nav-account-picker" | "nav-later" | "nav-settings" | "lead" | "label") {
                        Some((k, e.rect))
                    } else {
                        None
                    }
                })
                .collect()
        };

        let wide = snapshot(&rt);
        assert!(wide.iter().any(|(k, _)| k == "nav-pinned"));
        assert!(wide.iter().any(|(k, _)| k == "nav-account-picker"));
        assert!(wide.iter().any(|(k, _)| k == "nav-settings"));

        // Narrow mail tray below 760pt (Ask mid-slide 700pt, Ask open 568pt, even 480pt):
        // EVERY sidebar container, row, icon (`lead`), and text (`label`) must shift 0.0pt.
        for tray_w in [700.0_f32, 568.0, 480.0] {
            rt.state.mail_tray_w = tray_w;
            rt.invalidate();
            rt.frame(1.0 / 60.0);
            let narrowed = snapshot(&rt);
            assert_eq!(wide.len(), narrowed.len(), "sidebar elements changed at tray_w={tray_w}");
            for ((k0, r0), (k1, r1)) in wide.iter().zip(narrowed.iter()) {
                assert_eq!(k0, k1);
                assert!(
                    (r0[0] - r1[0]).abs() < 0.01 && (r0[2] - r1[2]).abs() < 0.01,
                    "sidebar element {k0:?} shifted when mail tray narrowed to {tray_w}pt: wide={r0:?} vs narrow={r1:?}"
                );
            }
        }
    }

    #[test]
    fn ask_narrowing_below_split_from_keeps_two_line_rows_and_rows_key_stable() {
        let mut mail = mail_with_full_sidebar();
        theme::frame::set_touch(false);

        // 1. Default Split view layout, Ask closed (`948pt >= 960pt` split-wide):
        theme::frame::set_width(948.0);
        mail.set_split_wide(true);
        assert!(mail.split_on());
        assert!(mail.two_line_list());
        let wide_look = crate::parts::list::look(&mail);
        let wide_key = crate::parts::list::rows_key(&mail);
        let two_line_h = crate::parts::rows::split_row::row_height(wide_look.density);
        let one_line_h = crate::parts::rows::column::row_height(wide_look.density, false);
        assert!(wide_look.split);
        assert_eq!(crate::parts::list::estimate(wide_look), two_line_h);

        // 2. Ask docks beside the list (`568pt < 960pt`): Split view auto-folds for thread opens
        //    (`split_on() == false`), while inbox rows STAY 2-line with identical `rows_key`!
        theme::frame::set_width(568.0);
        mail.set_split_wide(false);
        assert!(!mail.split_on(), "Ask docking should auto-fold Split reader to Zen");
        assert!(mail.two_line_list(), "inbox rows must stay 2-line when Ask narrows the pane");
        let ask_look = crate::parts::list::look(&mail);
        assert!(ask_look.split);
        assert_eq!(crate::parts::list::estimate(ask_look), two_line_h);
        assert_eq!(crate::parts::list::rows_key(&mail), wide_key, "rows_key must not change when Ask toggles");

        // 3. Explicit `RowLines::OneLine` stays 1-line across Ask open/close too; `RowLines::Auto`
        //    uses 1-line when wide (>= 880pt) and 2-line when Ask narrows the pane (< 880pt).
        let _ = mail.step(Event::SetRowLines(inbox_core::settings::RowLines::OneLine), 1.0);
        theme::frame::set_width(948.0);
        let one_wide = crate::parts::list::look(&mail);
        assert!(!one_wide.split);
        assert_eq!(crate::parts::list::estimate(one_wide), one_line_h);
        theme::frame::set_width(568.0);
        let one_ask = crate::parts::list::look(&mail);
        assert!(!one_ask.split);
        assert_eq!(crate::parts::list::estimate(one_ask), one_line_h);

        let _ = mail.step(Event::SetRowLines(inbox_core::settings::RowLines::Auto), 1.5);
        theme::frame::set_width(948.0);
        let auto_wide = crate::parts::list::look(&mail);
        assert!(!auto_wide.split, "Auto uses 1-line when wide (>= 880pt)");
        assert_eq!(crate::parts::list::estimate(auto_wide), one_line_h);
        theme::frame::set_width(568.0);
        let auto_ask = crate::parts::list::look(&mail);
        assert!(auto_ask.split, "Auto switches to 2-line when Ask narrows pane below 880pt");
        assert_eq!(crate::parts::list::estimate(auto_ask), two_line_h);

        // 4. In-card Search stays outside `two_line_list()`.
        let _ = mail.step(Event::SetRowLines(inbox_core::settings::RowLines::TwoLine), 2.0);
        let _ = mail.step(Event::FindOpen, 2.0);
        assert!(!mail.two_line_list());
    }

    #[test]
    fn pinned_sidebar_header_omits_search_and_compose_and_right_aligns_toggle() {
        fn pinned_head_view(s: &TestHost, cx: &mut rune::Cx<TestHost>) -> El {
            theme::frame::set_touch(false);
            theme::frame::set_safe([0.0; 4]);
            theme::frame::set_width(948.0);
            let settings = s.mail.settings();
            let look = theme::begin(cx, true, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(look);
            let lead = 88.0; // macOS traffic lights + air
            col()
                .key("sidebar-wrap")
                .w(PINNED)
                .h(760.0)
                .child(pinned::<TestHost>(&k, &s.mail, &s.accounts, false, 48.0, lead, Vec::new()))
        }

        let mut mail = mail_with_full_sidebar();
        mail.set_sidebar_docked(true);
        let state = TestHost { mail, accounts: crate::accounts::Accounts::default(), band_clicks: 0 };
        let mut rt = rune::Runtime::new(state, pinned_head_view, (PINNED, 760.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);

        let elems = rt.elements();
        assert!(
            !elems.iter().any(|e| matches!(e.key.as_deref(), Some("nav-search" | "nav-compose"))),
            "docked sidebar header must not render duplicate Search or Compose buttons"
        );

        let find = |key: &str| {
            elems
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing element {key:?}"))
                .rect
        };

        let head_rect = find("nav-pinned-head");
        let picker_rect = find("nav-account-picker");

        // `nav-pinned-head` preserves its full header height without mounting a duplicate toggle
        // (the single continuous window-level toggle lives in `shell/mod.rs` and right-aligns to
        // `PINNED - pinned_toggle_inset()`).
        assert!(
            !elems.iter().any(|e| e.key.as_deref() == Some(crate::shell::zen::FOLDERS_KEY)),
            "nav-pinned-head must not mount a duplicate sidebar toggle"
        );
        assert!((head_rect[3] - 48.0).abs() < 0.5, "nav-pinned-head must preserve full header height");

        let head_mid_x = head_rect[0] + head_rect[2] / 2.0;
        let head_right = head_rect[0] + head_rect[2];
        let picker_right = picker_rect[0] + picker_rect[2];
        let toggle_x = crate::shell::zen::docked_toggle_x(PINNED, 88.0);
        let toggle_right = toggle_x + theme::frame::target();

        assert!(
            toggle_x > head_mid_x,
            "docked sidebar toggle must be right-aligned (x={toggle_x} should be > head midpoint {head_mid_x})"
        );
        assert!(
            (toggle_right - (head_right - pinned_toggle_inset())).abs() < 0.5,
            "docked sidebar toggle right edge ({toggle_right}) must match head right - pinned_toggle_inset ({})",
            head_right - pinned_toggle_inset()
        );
        assert!(
            (toggle_right - picker_right).abs() < 0.5,
            "docked sidebar toggle right edge ({toggle_right}) must align with account picker right edge ({picker_right})"
        );
    }
}
