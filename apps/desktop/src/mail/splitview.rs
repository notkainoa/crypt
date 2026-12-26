//! Split view's part of the mail's state: the list keeps a column and the conversation reads
//! beside it (shell/split.rs draws it; Settings › Appearance › View chooses it).
//!
//! The list keeps the keys. J, K and the arrows move its cursor and the conversation under it
//! shows beside the list at once, as a conversation the keys step onto does (`open_stepped`):
//! its text is fetched, and it's read once the keys have rested on it. A click shows a row's
//! conversation and reads it now. The pointer moves the cursor as it does in Zen (E, X and the
//! rest act on the row under it) and never changes what's beside the list. Return takes the keys
//! into the conversation; Escape brings them back, and Escape again puts the conversation away:
//! nothing is shown until a row is chosen.
//!
//! All of it is here and in three small calls from `Mail::step`, so Zen's state is untouched
//! while Split is off.

use std::cell::Cell;


use super::{Effect, Effects, Event, Item, Key, LAND_SECS, Mail, Overlay, Reply, Selection};

/// What Split view keeps.
#[derive(Clone, Debug, Default)]
pub struct State {
    /// The window has Split's room this frame (the shell says so before it builds anything).
    wide: Cell<bool>,
    /// The actual list pane width in points this frame (`None` until the shell sets it, falling
    /// back to `theme::frame::width()` so headless unit tests work seamlessly).
    list_width: Cell<Option<f32>>,
    /// A conversation is shown beside the list: a row was chosen, by the keys or a click.
    shown: bool,
    /// The app is putting the cursor on a list's first row, not the person.
    resting: bool,
    /// Another place was chosen while a conversation was beside the list and its rows are still
    /// on their way: the conversation stays until they land (`Mail::place_arrived`), so the old
    /// list never shows full width between them.
    pub(super) held_for_place: bool,
    /// One of the person's own splits was chosen while a conversation was beside the list: Split
    /// view stays as it was until the split's results answer (`split_on`).
    pub(super) wait_own: bool,
}

/// What an event means for the conversation beside the list, read before it's applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hint {
    None,
    /// The keys chose a row, or a click did.
    Choose,
    /// Escape with nothing else to go back from.
    PutAway,
}

/// How things stood before an event, for `Mail::split_after`.
pub(super) struct Before {
    hint: Hint,
    /// The place on screen (`Mail::navigate` starts another).
    epoch: u64,
    /// The conversation beside the list, where the pointer had the cursor on another row.
    apart: Option<Key>,
}

impl Mail {
    /// The window is wide enough for Split view (shell/mod.rs, each frame).
    pub fn set_split_wide(&self, wide: bool) {
        self.split.wide.set(wide);
    }

    /// Sets the list pane's actual width in points for this frame (the tray width when the list
    /// spans full width, or Split view's list column width when a conversation is open beside it).
    pub fn set_list_pane_width(&self, width: f32) {
        if width.is_finite() && width > 0.0 {
            self.split.list_width.set(Some(width));
        }
    }

    /// The list pane's actual width in points this frame (falls back to `theme::frame::width()`
    /// before a frame has set it explicitly).
    pub fn list_pane_width(&self) -> f32 {
        self.split.list_width.get().unwrap_or_else(crate::theme::frame::width)
    }

    /// Whether the current view is a normal mailbox list eligible for Split view and `RowLines`
    /// resolution. Search, the attachment browser, cleanup, the screener, Drafts, and Scheduled
    /// keep their standard full-width list layout.
    fn splittable_list(&self) -> bool {
        self.finder.as_ref().is_none_or(|f| self.split.wait_own && f.split.is_some())
            && self.browse.place.is_none()
            && !self.cleaning()
            && !self.screening()
            && !self.reading_places()
            && !self.in_drafts()
            && !self.in_scheduled()
            && !self.dir.none()
    }

    /// True whenever the current view should render 2-line (`split_row`) rows according to
    /// `settings.row_lines` and the actual list pane width:
    /// - `RowLines::TwoLine` (default): always 2-line (zero jump when toggling Ask)
    /// - `RowLines::OneLine`: always 1-line at every desktop width
    /// - `RowLines::Auto`: 1-line when wide (`>= 880pt`) and 2-line when narrower (e.g. Split
    ///   list column, narrow window, or docked Ask sidebar)
    pub fn two_line_list(&self) -> bool {
        self.splittable_list() && self.settings.row_lines.is_two_line(self.list_pane_width())
    }

    /// Whether search's results take two lines a row: as the inbox's rows do at this width, by the
    /// same setting (search isn't split view's list, so it has no `two_line_list` of its own).
    pub fn two_line_results(&self) -> bool {
        self.settings.row_lines.is_two_line(self.list_pane_width())
    }

    /// Split view is what the window shows: chosen, in a window with room, over a mailbox's own
    /// list. Search, the attachment browser, cleanup, the screener, Drafts and Scheduled take the
    /// whole window as they do in Zen.
    pub fn split_on(&self) -> bool {
        // Split is how a conversation reads when Split view is selected and the window has room:
        // the list is Zen's, full width, until a conversation is open (shell/split.rs `active`).
        // Always Zen keeps conversations full-width even on wide windows.
        self.settings.view_layout == inbox_core::settings::ViewLayout::Split
            && self.split.wide.get()
            && self.splittable_list()
    }

    /// The conversation Split view shows beside the list: the open one, else the one a row's
    /// choice put there.
    pub fn split_key(&self) -> Option<&Key> {
        if !self.split_on() {
            return None;
        }
        match &self.selection {
            Selection::Reading { thread, .. } => Some(thread),
            _ if self.split.shown => self.reader.key.as_ref(),
            _ => None,
        }
    }

    /// The conversation on screen in the reader: the open one, or Split view's.
    pub fn shown_key(&self) -> Option<&Key> {
        self.open_key().or_else(|| self.split_key())
    }

    /// The conversation beside the list while the keys are on the list (not an open one).
    pub(super) fn split_beside(&self) -> Option<&Key> {
        if matches!(self.selection, Selection::Reading { .. }) { None } else { self.split_key() }
    }

    /// The app puts the cursor on a list's first row, unseen, so the first key has a place to
    /// act from: nothing is chosen by it. When scrolled down, rests on the first selectable row in
    /// sight (or waits while what's in sight isn't loaded yet) instead of jumping back to row 0.
    pub fn rest_cursor(&mut self) -> Effects {
        let retry_blocked = self.list_retry_blocked();
        if self.visible_in_sight_unloaded(1) {
            if !retry_blocked {
                self.want_more = true;
            }
            return Vec::new();
        }
        let scrolled_down = if self.receipts_drawn().is_some() {
            !self.receipts_visible.is_empty()
        } else {
            self.visible.start > 0
        };
        if scrolled_down {
            if let Some(item) = self.item_in_sight(1) {
                self.gap = None;
                self.selection = Selection::Cursor(item);
                self.cursor_unshown();
                return Vec::new();
            }
            if self.missing().is_some() && !retry_blocked {
                self.want_more = true;
            }
            return Vec::new();
        }
        self.split.resting = true;
        let fx = self.step(Event::Move(1), 0.0);
        self.split.resting = false;
        self.cursor_unshown();
        fx
    }

    pub(super) fn split_before(&self, event: &Event) -> Before {
        let mut before = Before { hint: Hint::None, epoch: self.epoch, apart: None };
        if !self.split_on() {
            return before;
        }
        before.hint = match event {
            // The keys step the conversation beside the list only while one is shown; on Zen's
            // full-width list they move the cursor and nothing opens.
            Event::Move(_) if !self.split.resting && self.overlay == Overlay::None && self.split.shown => Hint::Choose,
            Event::SplitShow(_) | Event::Activate(_) | Event::OpenCursor => Hint::Choose,
            // Back from a conversation goes back to Zen's list, whether the keys were in it or not.
            Event::Back if self.overlay == Overlay::None && self.reply == Reply::Closed && !self.picking() && !self.in_open_sender() => Hint::PutAway,
            // The tab already in view, pressed while a conversation is beside its list: back to
            // that tab's list, as Back does (another tab goes to its own list anyway).
            Event::SetTab(t) if self.split.shown && self.overlay == Overlay::None && self.reply == Reply::Closed && !self.picking() && self.splits_here() && self.page() == format!("split-{t}") => Hint::PutAway,
            _ => Hint::None,
        };
        before.apart = self.split_beside().filter(|k| !matches!(&self.selection, Selection::Cursor(Item::Thread(c)) if c == *k)).cloned();
        before
    }

    pub(super) fn split_after(&mut self, before: Before, now: f64, fx: &mut Effects) {
        // Another place (a split's tab, a label, a mailbox): its list comes up with nothing
        // chosen, as it comes up with no row filled. While a place not read yet is still on its
        // way from the engine, Split view holds as it is until its rows land (`place_arrived`),
        // so the old list never shows full width for a frame before the new page slides in.
        if self.epoch != before.epoch && !matches!(self.selection, Selection::Reading { .. }) {
            if self.arriving() && self.split.shown && self.split_on() && self.reader.key.is_some() {
                self.split.held_for_place = true;
                return;
            }
            self.split.shown = false;
        }
        if !self.split_on() {
            return;
        }
        let hint = before.hint;
        let was = self.split.shown;
        match hint {
            Hint::Choose => self.split.shown = true,
            Hint::PutAway => self.split.shown = false,
            Hint::None => {}
        }
        // The pointer had the cursor on another row and what was done there moved it on (Done,
        // Delete, Undo): the conversation being read stays beside the list.
        if let Some(read) = before.apart
            && hint == Hint::None
            && self.split.shown
            && matches!(self.selection, Selection::Cursor(_))
            && self.reader.key.as_ref() != Some(&read)
            && self.list.position(&Item::Thread(read.clone())).is_some()
        {
            self.open_reader(read, false);
            self.reader.was_open = true;
            return;
        }
        let cursor = match &self.selection {
            Selection::Reading { .. } => {
                self.split.shown = true;
                None
            }
            Selection::Cursor(Item::Thread(k)) => Some(k.clone()),
            // A sender's row (mail/fold.rs) has nothing of its own to show: what's beside the list
            // stays while the keys step over it, until that conversation leaves.
            Selection::Cursor(Item::Sender(_)) => {
                self.split.shown = was && self.reader.key.as_ref().is_some_and(|k| self.list.holds(k));
                None
            }
            // A bundle's row, or no row at all: nothing to show.
            Selection::Cursor(_) if hint == Hint::Choose => {
                self.split.shown = false;
                None
            }
            Selection::Cursor(_) => None,
            Selection::Empty if self.split.held_for_place && self.split.shown && self.reader.key.is_some() => None,
            Selection::Empty if self.split.wait_own && self.finder.is_some() && self.split.shown && self.reader.key.is_some() => None,
            Selection::Empty => {
                self.split.shown = false;
                None
            }
        };
        if self.split.shown != was {
            self.revs.reader += 1;
            self.revs.list += 1;
            self.list.version = self.list.version.wrapping_add(1);
        }
        let Some(key) = cursor.filter(|_| self.split.shown) else { return };
        // The keys chose the row the pointer had put the cursor on: the reader follows.
        if hint == Hint::Choose && self.reader.key.as_ref() != Some(&key) {
            self.open_reader(key.clone(), false);
        }
        // Beside the list it's on screen as an open conversation is: fetched now, read once the
        // keys rest on it (Mail::step's Tick), never as a held key passes.
        if self.reader.key.as_ref() == Some(&key) && !self.reader.was_open {
            self.split_step(key, now, fx);
        }
    }

    fn split_step(&mut self, key: Key, now: f64, fx: &mut Effects) {
        let demo = self.is_demo(&key.account);
        self.reader.held_open = true;
        self.stepped_at = now;
        self.stepping = true;
        self.open_reader(key, !demo);
        self.stepping = false;
        self.reader.was_open = true;
        fx.push(Effect::WakeAt(now + LAND_SECS + 0.02));
    }

    /// A click on a row in Split view: its conversation beside the list, read now, the keys
    /// still the list's.
    pub(super) fn split_show(&mut self, key: Key, fx: &mut Effects) {
        if !self.split_on() {
            self.activate(Item::Thread(key), super::Focus::Reader, fx);
            return;
        }
        self.opened_from = None;
        self.set_selection(Selection::Cursor(Item::Thread(key.clone())));
        if self.reader.key.as_ref() != Some(&key) {
            self.open_reader(key.clone(), false);
        }
        if !self.split.shown {
            self.split.shown = true;
            self.revs.reader += 1;
        }
        self.revs.list += 1;
        self.list.version = self.list.version.wrapping_add(1);
        self.reader.held_open = false;
        self.open_reader(key, true);
        fx.push(Effect::Focus(super::FocusTarget::List));
    }

    /// Split view was just chosen: the row the keys are on is the one beside the list, so
    /// switching from Zen keeps the person's place.
    pub(super) fn split_enter(&mut self) {
        if self.keys_driving && matches!(self.selection, Selection::Cursor(Item::Thread(_))) {
            self.split.shown = true;
        }
    }

    /// Whether Split view is beside the list now (for `open_split`, before its finder is set).
    pub(super) fn split_showing(&self) -> bool {
        self.split_on() && self.split_key().is_some()
    }

    /// Nothing is shown beside the list (the app's own cursor moves).
    pub(super) fn split_put_away(&mut self) {
        if self.split.shown {
            self.split.shown = false;
            self.revs.reader += 1;
            self.revs.list += 1;
            self.list.version = self.list.version.wrapping_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    fn mail() -> Mail {
        Mail::new(Settings::default(), LocalClock::new(1_700_000_000_000, 0), &std::collections::HashMap::new())
    }

    fn key(id: &str) -> Key {
        Key { account: "a".into(), id: id.into() }
    }

    /// Split view, a conversation beside the list (a row clicked).
    fn beside(m: &mut Mail, id: &str) {
        m.split.shown = true;
        m.reader.key = Some(key(id));
        m.selection = Selection::Cursor(Item::Thread(key(id)));
    }

    #[test]
    fn a_list_read_again_in_place_keeps_split_view() {
        // Pinning a conversation reads the list again (a Replace load), which lands as a new
        // list: the conversation beside it stays.
        let mut m = mail();
        beside(&mut m, "t1");
        m.land(List::default(), false, &mut Effects::new());
        assert!(m.split.shown, "a reload must not put Split view away");
    }

    #[test]
    fn split_view_held_for_another_place_goes_when_it_lands() {
        let mut m = mail();
        beside(&mut m, "t1");
        m.split.held_for_place = true;
        m.land(List::default(), false, &mut Effects::new());
        assert!(!m.split.shown);
        assert!(!m.split.held_for_place);
    }

    #[test]
    fn a_conversation_over_the_list_stays_until_a_cold_place_lands() {
        let mut m = mail();
        m.selection = Selection::Reading { thread: key("t1"), focus: Focus::Reader };
        let target = Route { scope: MailScope::Starred, stack: None, tab: None, more: false, ..m.route.clone() };
        m.go_to(target, &mut Effects::new());
        assert!(m.arriving(), "Starred is read from the engine");
        assert_eq!(m.open_key(), Some(&key("t1")), "the conversation stays while Starred is on its way");
        m.land(List::default(), false, &mut Effects::new());
        assert_eq!(m.open_key(), None, "the conversation goes as Starred lands");
        assert!(m.leave_on_land.is_none());
    }

    #[test]
    fn a_conversation_opened_while_a_place_arrives_stays() {
        let mut m = mail();
        m.selection = Selection::Reading { thread: key("t1"), focus: Focus::Reader };
        let target = Route { scope: MailScope::Starred, stack: None, tab: None, more: false, ..m.route.clone() };
        m.go_to(target, &mut Effects::new());
        m.selection = Selection::Reading { thread: key("t2"), focus: Focus::Reader };
        m.land(List::default(), false, &mut Effects::new());
        assert_eq!(m.open_key(), Some(&key("t2")), "only what was open when Starred was chosen goes");
    }

    #[test]
    fn a_place_that_lands_through_a_buffer_read_still_ends_the_wait() {
        let mut m = mail();
        m.selection = Selection::Reading { thread: key("t1"), focus: Focus::Reader };
        let target = Route { scope: MailScope::Starred, stack: None, tab: None, more: false, ..m.route.clone() };
        m.go_to(target, &mut Effects::new());
        m.land(List::default(), true, &mut Effects::new());
        assert_eq!(m.open_key(), None);
        assert!(!m.place_pending());
    }

    #[test]
    fn a_new_message_stays_until_a_cold_place_lands() {
        let mut m = mail();
        m.set_reply(Reply::New);
        let target = Route { scope: MailScope::Starred, stack: None, tab: None, more: false, ..m.route.clone() };
        m.go_to(target, &mut Effects::new());
        assert!(m.composing_new());
        m.land(List::default(), false, &mut Effects::new());
        assert!(!m.composing_new());
    }

    #[test]
    fn view_layout_split_auto_falls_back_to_zen_when_narrow_and_always_zen_never_splits() {
        use inbox_core::settings::ViewLayout;
        let mut m = mail();
        // Default is Split: splits when wide, auto-Zen when narrow.
        assert_eq!(m.settings().view_layout, ViewLayout::Split);
        m.set_split_wide(true);
        assert!(m.split_on(), "Split view should split on wide windows");
        m.set_split_wide(false);
        assert!(!m.split_on(), "Split view should auto-fall back to Zen on narrow windows");

        // Switching to Always Zen stays in Zen even on wide windows.
        m.set_split_wide(true);
        m.step(Event::SetViewLayout(ViewLayout::Zen), 1.0);
        assert_eq!(m.settings().view_layout, ViewLayout::Zen);
        assert!(!m.split_on(), "Always Zen must stay in Zen even on wide windows");

        // Switching back to Split restores split view on wide windows.
        m.step(Event::SetViewLayout(ViewLayout::Split), 2.0);
        assert_eq!(m.settings().view_layout, ViewLayout::Split);
        assert!(m.split_on(), "Switching back to Split should re-enable split view when wide");
    }

    #[test]
    fn two_line_list_honors_row_lines_setting_across_widths_and_layouts() {
        use inbox_core::settings::{AUTO_ONE_LINE_MIN, RowLines, ViewLayout};
        let mut m = mail();
        m.set_split_wide(true);

        // 1. Default (`RowLines::TwoLine`): always 2-line at wide and narrow widths, in Split and Zen.
        assert_eq!(m.settings().row_lines, RowLines::TwoLine);
        m.set_list_pane_width(1200.0);
        assert!(m.two_line_list(), "TwoLine must be 2-line when wide");
        m.set_list_pane_width(360.0);
        assert!(m.two_line_list(), "TwoLine must be 2-line when narrow");
        m.step(Event::SetViewLayout(ViewLayout::Zen), 1.0);
        m.set_list_pane_width(1200.0);
        assert!(m.two_line_list(), "TwoLine must stay 2-line in Always Zen");

        // 2. `RowLines::OneLine`: always 1-line at wide and narrow widths (while Split view stays enabled).
        m.step(Event::SetViewLayout(ViewLayout::Split), 2.0);
        m.step(Event::SetRowLines(RowLines::OneLine), 3.0);
        assert_eq!(m.settings().row_lines, RowLines::OneLine);
        assert!(m.split_on(), "OneLine must not disable Split view");
        m.set_list_pane_width(1200.0);
        assert!(!m.two_line_list(), "OneLine must be 1-line when wide");
        m.set_list_pane_width(360.0);
        assert!(!m.two_line_list(), "OneLine must be 1-line when narrow");

        // 3. `RowLines::Auto`: 1-line when >= AUTO_ONE_LINE_MIN (880pt), 2-line when narrower.
        m.step(Event::SetRowLines(RowLines::Auto), 4.0);
        assert_eq!(m.settings().row_lines, RowLines::Auto);
        m.set_list_pane_width(AUTO_ONE_LINE_MIN);
        assert!(!m.two_line_list(), "Auto must use 1-line at >= 880pt");
        m.set_list_pane_width(1100.0);
        assert!(!m.two_line_list(), "Auto must use 1-line on wide full-width lists");
        m.set_list_pane_width(AUTO_ONE_LINE_MIN - 1.0);
        assert!(m.two_line_list(), "Auto must switch to 2-line below 880pt");
        m.set_list_pane_width(360.0);
        assert!(m.two_line_list(), "Auto must use 2-line in Split view's narrow list column");
        m.step(Event::SetViewLayout(ViewLayout::Zen), 5.0);
        m.set_list_pane_width(1100.0);
        assert!(!m.two_line_list(), "Auto must use 1-line when wide in Always Zen");
        m.set_list_pane_width(640.0);
        assert!(m.two_line_list(), "Auto must use 2-line when Ask narrows Always Zen");
    }
}
