//! The login code cards on screen, as one state machine with no drawing and no clock of its own:
//! the app's window (`parts::signin`) and the window over other apps (`native::code_card`) each step
//! one, and hand it to the other when Aplos comes to the front.
//!
//! What a person can count on:
//! - **Copy** puts the code on the clipboard at the press, as often as they like. The button says
//!   "Copied" for a moment each time; the digits turn green once and stay so.
//! - **The X** closes the card and touches no email. **Done**, there once the code has been copied,
//!   closes it and marks its email Done.
//! - **Left alone** it goes by itself. The clock stands still while the pointer is on the card or its
//!   menu is open, and while the setup covers it. Once its code has stopped working it goes whatever happens there.
//! - **A sender's newer code** takes its older one's place: that one has stopped working.
//! - **Nothing moves under the pointer:** a code that comes while the pointer is on the card, or while
//!   another is turning green, waits its turn. Of two on screen the older keeps the top, so its Copy
//!   stays where someone may be about to press it.

use std::time::Duration;

use inbox_api::Key;
use rune::time::Instant;

/// An untouched card stays this long.
pub const STAYS: Duration = Duration::from_secs(30);
/// After a copy: long enough to paste, be refused and copy again.
pub const STAYS_COPIED: Duration = Duration::from_secs(45);
/// It stays at least this long once the pointer has left it.
const STAYS_LEFT: Duration = Duration::from_secs(4);
/// How long the button says "Copied" after each press.
pub const SAYS_COPIED: Duration = Duration::from_millis(2000);
/// From the first digit turning green to the last, however many there are.
pub const GREENING: Duration = Duration::from_millis(175);
/// More codes than this from one sender, uncopied, in `BURST` means somebody else is asking for them:
/// they stop coming up on a card.
///
/// "Send again" pressed a few times isn't that.
const BURST_MAX: usize = 4;
const BURST: Duration = Duration::from_secs(5 * 60);
/// Cards kept behind the two on screen.
const KEPT: usize = 6;

/// One login code.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    /// Its conversation; none where no app stands behind the card.
    pub key: Option<Key>,
    /// Whose it is, by the sender's own name ("GitHub").
    pub service: String,
    /// The domain the email came from, proven to be the sender's.
    pub domain: Option<String>,
    /// The sender's address.
    pub address: Option<String>,
    /// As it's copied.
    pub code: String,
    /// Dots for its digits, till they're asked for.
    pub hidden: bool,
    /// When it stops working, ms since the Unix epoch.
    pub ends: i64,
    /// Its email's date: a conversation can bring several.
    pub date_ms: i64,
    copied: Option<Instant>,
    again: Option<Instant>,
}

impl Card {
    pub fn new(key: Option<Key>, service: String, domain: Option<String>, address: Option<String>, code: String, ends: i64) -> Card {
        Card { key, service, domain, address, code, hidden: false, ends, date_ms: 0, copied: None, again: None }
    }

    pub fn dated(self, date_ms: i64) -> Card {
        Card { date_ms, ..self }
    }

    /// Its code has been copied at least once.
    pub fn copied(&self) -> bool {
        self.copied.is_some()
    }

    /// The button says "Copied".
    pub fn says_copied(&self, now: Instant) -> bool {
        self.again.is_some_and(|at| now.saturating_duration_since(at) < SAYS_COPIED)
    }

    /// How many of its characters are green. `calm` (Reduce Motion): all at once.
    pub fn green(&self, now: Instant, calm: bool) -> usize {
        let of = self.code.chars().count();
        let Some(at) = self.copied else { return 0 };
        let since = now.saturating_duration_since(at);
        if calm || since >= GREENING {
            return of;
        }
        (0..of).filter(|k| since >= turns(*k, of)).count()
    }

    /// When it next looks different by itself.
    fn next(&self, now: Instant, calm: bool) -> Option<Duration> {
        let of = self.code.chars().count();
        let digit = self.copied.filter(|_| self.green(now, calm) < of).map(|at| (at + turns(self.green(now, calm), of)).saturating_duration_since(now));
        let button = self.again.filter(|_| self.says_copied(now)).map(|at| (at + SAYS_COPIED).saturating_duration_since(now));
        digit.into_iter().chain(button).min()
    }

    fn same(&self, other: &Card) -> bool {
        self.key == other.key && self.code == other.code
    }
}

/// When character `k` of `of` turns green.
fn turns(k: usize, of: usize) -> Duration {
    GREENING * k as u32 / (of.max(2) - 1) as u32
}

/// What a press on a card does. The number is the card's place on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Copy(usize),
    Done(usize),
    Close,
    /// The pointer came onto the card, or left it.
    Pointer(bool),
    /// Its digits, where they're dots.
    Show(usize),
    Menu,
    DidntAsk,
    OpenEmail,
    NotACode,
    Stop,
}

/// What the app has to do about it.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Copy(Card),
    /// Mark its email Done.
    Done(Card),
    /// Closed: its email stays as it is.
    Closed(Card),
    Open(Card),
    NotACode(Card),
    /// No more cards.
    Stop,
    /// Nobody touched it.
    LeftAlone(Card),
    /// It went by itself with nothing more to say: copied before, or its code has stopped working.
    Gone(Card),
}

/// The cards, newest first, and those waiting.
#[derive(Clone, Debug, Default)]
pub struct Deck {
    cards: Vec<Card>,
    /// Came while the pointer was on the card or another was turning green.
    waiting: Vec<Card>,
    pub menu: bool,
    /// "I didn't ask for this": the warning in the code's place.
    pub warned: bool,
    /// Reduce Motion.
    pub calm: bool,
    over: bool,
    /// Something keeps it out of sight in its window (the setup).
    covered: bool,
    until: Option<Instant>,
    /// Which senders' codes came lately, uncopied.
    lately: Vec<(String, Instant)>,
    /// Codes a newer one took the place of, for the app to hear of.
    replaced: Vec<Card>,
    /// What was last drawn, to tell when it looks different.
    drawn: Vec<(usize, bool)>,
}

impl Deck {
    pub fn cards(&self) -> &[Card] {
        &self.cards
    }

    /// The two on screen as they stand, with their places in `cards`: the older on top.
    pub fn on_screen(&self) -> impl Iterator<Item = (usize, &Card)> {
        self.cards.iter().enumerate().take(2).rev()
    }

    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }

    pub fn has(&self, key: &Key) -> bool {
        self.cards.iter().chain(&self.waiting).any(|c| c.key.as_ref() == Some(key))
    }

    /// Whether this very code is on a card, or waits for one.
    pub fn shows(&self, card: &Card) -> bool {
        self.cards.iter().chain(&self.waiting).any(|c| c.same(card))
    }

    /// Brings cards from over other apps into this window without discarding cards already shown here.
    pub fn merge(&mut self, incoming: Deck, now: Instant) {
        if self.is_empty() && self.waiting.is_empty() {
            *self = incoming;
            return;
        }
        for card in incoming.cards.into_iter().rev().chain(incoming.waiting) {
            let _ = self.arrive(card, now);
        }
    }

    /// A code came. False where it goes on no card: it's there already, or its sender's keep coming.
    pub fn arrive(&mut self, card: Card, now: Instant) -> bool {
        if self.shows(&card) {
            return false;
        }
        self.lately.retain(|(_, at)| now.saturating_duration_since(*at) < BURST);
        if let Some(domain) = &card.domain {
            if self.lately.iter().filter(|(d, _)| d == domain).count() >= BURST_MAX {
                return false;
            }
            self.lately.push((domain.clone(), now));
        }
        self.waiting.push(card);
        self.admit(now);
        true
    }

    /// Whose newer code takes a card's place: the same sender's, to the same account. (To another account it's
    /// another sign-in, and both codes work.)
    fn older(&self, card: &Card) -> Option<usize> {
        let account = |c: &Card| c.key.as_ref().map(|k| k.account.clone());
        self.cards.iter().position(|c| c.domain.is_some() && c.domain == card.domain && account(c) == account(card))
    }

    /// Those waiting come up, once that moves nothing under the pointer. A sender's newer code comes
    /// up under it too: it moves nothing, and the older one no longer works.
    fn admit(&mut self, now: Instant) -> bool {
        let mut came = false;
        let mut n = 0;
        while !self.menu && !self.warned && n < self.waiting.len() {
            match self.older(&self.waiting[n]).filter(|at| !self.cards[*at].says_copied(now)) {
                Some(at) => {
                    let new = self.waiting.remove(n);
                    self.replaced.push(std::mem::replace(&mut self.cards[at], new));
                    came = true;
                }
                None => n += 1,
            }
        }
        if came {
            self.until = Some(now + STAYS);
        }
        let busy = !self.cards.is_empty() && (self.over || self.menu || self.warned || self.cards.iter().any(|c| c.says_copied(now)));
        if busy || self.waiting.is_empty() {
            return came;
        }
        for card in std::mem::take(&mut self.waiting) {
            match self.older(&card) {
                Some(at) => self.replaced.push(std::mem::replace(&mut self.cards[at], card)),
                None => self.cards.insert(0, card),
            }
        }
        self.cards.truncate(KEPT);
        self.stay(STAYS, now);
        true
    }

    fn stay(&mut self, long: Duration, now: Instant) {
        self.until = Some(self.until.map_or(now + long, |u| u.max(now + long)));
    }

    pub fn pointer(&mut self, over: bool, now: Instant) {
        if std::mem::replace(&mut self.over, over) && !over {
            self.stay(STAYS_LEFT, now);
        }
    }

    /// Only cards of accounts that are still there (`here`) stay. Whether any went.
    pub fn leave_only(&mut self, here: impl Fn(&str) -> bool) -> bool {
        let stays = |c: &Card| c.key.as_ref().is_none_or(|k| here(&k.account));
        self.waiting.retain(stays);
        let mut went = false;
        while let Some(at) = self.cards.iter().position(|c| !stays(c)) {
            went |= self.drop_card(at).is_some();
        }
        went
    }

    #[cfg(test)]
    pub fn is_covered(&self) -> bool {
        self.covered
    }

    /// Out of sight its time stands still, and once it can be seen it has all of it. Whether it was covered
    /// till now, or is.
    pub fn cover(&mut self, covered: bool, now: Instant) -> bool {
        let was = std::mem::replace(&mut self.covered, covered);
        if was && !covered && !self.cards.is_empty() {
            self.stay(STAYS, now);
        }
        was || covered
    }

    fn drop_card(&mut self, at: usize) -> Option<Card> {
        let card = (at < self.cards.len()).then(|| self.cards.remove(at));
        self.menu = false;
        self.warned = false;
        if self.cards.is_empty() {
            self.over = false;
            self.until = None;
        }
        card
    }

    /// The one whose email is the newest: what a key copies.
    pub fn newest(&self) -> usize {
        let newest = self.cards.iter().map(|c| c.date_ms).max();
        self.cards.iter().position(|c| Some(c.date_ms) == newest).unwrap_or_default()
    }

    /// A press, and what the app does about it.
    pub fn press(&mut self, press: Press, now: Instant) -> Vec<Do> {
        match press {
            // The warning stands in the codes' place, and the key in other apps copies none it hides.
            Press::Copy(_) if self.warned => Vec::new(),
            Press::Copy(at) => {
                let Some(card) = self.cards.get_mut(at) else { return Vec::new() };
                card.copied.get_or_insert(now);
                card.again = Some(now);
                let card = card.clone();
                self.menu = false;
                self.lately.retain(|(d, _)| card.domain.as_ref() != Some(d));
                self.until = Some(now + STAYS_COPIED);
                vec![Do::Copy(card)]
            }
            Press::Done(at) => self.drop_card(at).map(Do::Done).into_iter().collect(),
            Press::Close => {
                // Both on screen go; one that waits comes up next.
                let mut gone = Vec::new();
                while let Some(card) = self.drop_card(0) {
                    gone.push(Do::Closed(card));
                }
                self.admit(now);
                gone
            }
            Press::Pointer(over) => {
                self.pointer(over, now);
                Vec::new()
            }
            Press::Show(at) => {
                if let Some(card) = self.cards.get_mut(at) {
                    card.hidden = false;
                }
                Vec::new()
            }
            Press::Menu => {
                self.menu = !self.menu;
                Vec::new()
            }
            Press::DidntAsk => {
                (self.menu, self.warned) = (false, true);
                Vec::new()
            }
            Press::OpenEmail => self.drop_card(0).map(Do::Open).into_iter().collect(),
            Press::NotACode => self.drop_card(0).map(Do::NotACode).into_iter().collect(),
            Press::Stop => {
                // (What was drawn is kept: the next look sees by it that the cards are gone.)
                *self = Deck { calm: self.calm, drawn: std::mem::take(&mut self.drawn), ..Deck::default() };
                vec![Do::Stop]
            }
        }
    }

    /// Time moved on. What to do about cards that went by themselves, whether it looks different, and
    /// when to come back.
    pub fn tick(&mut self, now: Instant, wall_ms: i64) -> Ticked {
        let mut done: Vec<Do> = std::mem::take(&mut self.replaced).into_iter().map(Do::Gone).collect();
        // One that stopped working is no use any more, also under the pointer or with its menu open: the
        // computer may have slept past its end.
        let mut at = 0;
        while at < self.cards.len() {
            if self.cards[at].ends <= wall_ms { done.extend(self.drop_card(at).map(Do::Gone)); } else { at += 1; }
        }
        let held = self.over || self.menu || self.warned || self.covered;
        if !held {
            if self.until.is_some_and(|u| now >= u) {
                // The clock starts again from here for any that wait.
                self.until = None;
                while let Some(card) = self.drop_card(0) {
                    done.push(if card.copied() { Do::Gone(card) } else { Do::LeftAlone(card) });
                }
            }
        }
        let came = self.admit(now);
        done.extend(std::mem::take(&mut self.replaced).into_iter().map(Do::Gone));
        let looks: Vec<_> = self.cards.iter().map(|c| (c.green(now, self.calm), c.says_copied(now))).collect();
        let changed = came || looks != self.drawn;
        self.drawn = looks;
        let own = self.cards.iter().filter_map(|c| c.next(now, self.calm)).min();
        let left = self.until.filter(|_| !held).map(|u| u.saturating_duration_since(now));
        let ends = self.cards.iter().map(|c| Duration::from_millis(u64::try_from(c.ends - wall_ms).unwrap_or(0))).min();
        Ticked { done, changed, next: own.into_iter().chain(left).chain(ends).min() }
    }
}

#[derive(Debug, Default)]
pub struct Ticked {
    pub done: Vec<Do>,
    pub changed: bool,
    pub next: Option<Duration>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, code: &str) -> Card {
        Card::new(Some(Key::new("acct", id)), id.to_owned(), Some(format!("{id}.example")), None, code.to_owned(), 1_000_000)
    }

    fn names(d: &Deck) -> Vec<&str> {
        d.cards().iter().map(|c| c.service.as_str()).collect()
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn stopping_is_seen_at_the_next_look() {
        let (mut d, now) = (Deck::default(), Instant::now());
        assert!(d.arrive(card("a", "482913"), now) && d.shows(&card("a", "482913")));
        assert!(d.tick(now, 0).changed && !d.tick(now, 0).changed);
        assert_eq!(d.press(Press::Stop, now), [Do::Stop]);
        assert!(d.is_empty() && d.tick(now, 0).changed, "whoever holds its window hears of it");
        assert!(!d.tick(now, 0).changed);
    }

    #[test]
    fn copy_works_again_and_again_and_the_card_stays() {
        let (mut d, t) = (Deck::default(), Instant::now());
        assert!(d.arrive(card("github", "482913"), t));
        for n in 0..5 {
            let at = t + Duration::from_secs(n * 3);
            assert!(matches!(d.press(Press::Copy(0), at).as_slice(), [Do::Copy(c)] if c.code == "482913"));
            assert!(d.cards()[0].says_copied(at));
            assert!(!d.cards()[0].says_copied(at + SAYS_COPIED));
            assert!(d.cards()[0].copied());
        }
        // The digits turned green the first time and never start over.
        assert_eq!(d.cards()[0].green(t + Duration::from_secs(12), false), 6);
        // Copied, it goes by itself in the end, and nothing is done to its email.
        let gone = d.tick(t + Duration::from_secs(12) + STAYS_COPIED, 0);
        assert!(d.is_empty() && matches!(gone.done.as_slice(), [Do::Gone(_)]));
    }

    #[test]
    fn digits_turn_green_in_the_same_time_whatever_the_length() {
        for code in ["4829", "482913", "48291357"] {
            let (mut d, t) = (Deck::default(), Instant::now());
            d.arrive(card("a", code), t);
            assert_eq!(d.cards()[0].green(t, false), 0);
            let _ = d.press(Press::Copy(0), t);
            assert_eq!(d.cards()[0].green(t, false), 1, "the first at the press");
            assert!(d.cards()[0].green(t + ms(174), false) < code.len());
            assert_eq!(d.cards()[0].green(t + GREENING, false), code.len());
            assert_eq!(d.cards()[0].green(t, true), code.len(), "Reduce Motion: all at once");
        }
    }

    #[test]
    fn the_x_closes_and_done_marks_done() {
        let t = Instant::now();
        let mut d = Deck::default();
        d.arrive(card("a", "1111"), t);
        assert!(matches!(d.press(Press::Close, t).as_slice(), [Do::Closed(_)]) && d.is_empty());
        d.arrive(card("b", "2222"), t);
        let _ = d.press(Press::Copy(0), t);
        assert!(matches!(d.press(Press::Done(0), t + ms(30)).as_slice(), [Do::Done(_)]) && d.is_empty(), "also while it turns green");
        assert!(d.press(Press::Done(0), t).is_empty(), "a second click does nothing more");
    }

    #[test]
    fn nothing_comes_up_under_the_pointer_or_while_one_turns_green() {
        let (mut d, t) = (Deck::default(), Instant::now());
        d.arrive(card("a", "1111"), t);
        let _ = d.press(Press::Copy(0), t);
        assert!(d.arrive(card("b", "2222"), t + ms(50)));
        assert_eq!(names(&d), ["a"]);
        assert!(d.tick(t + SAYS_COPIED, 0).changed);
        assert_eq!(names(&d), ["b", "a"], "then the newest is on top");
        d.pointer(true, t + ms(2100));
        d.arrive(card("c", "3333"), t + ms(2200));
        assert_eq!(names(&d), ["b", "a"]);
        d.pointer(false, t + ms(2500));
        let _ = d.tick(t + ms(2500), 0);
        assert_eq!(names(&d), ["c", "b", "a"]);
    }

    #[test]
    fn left_alone_it_goes_but_not_under_the_pointer() {
        let (mut d, t) = (Deck::default(), Instant::now());
        d.arrive(card("a", "1111"), t);
        d.pointer(true, t);
        assert!(d.tick(t + STAYS * 3, 0).done.is_empty() && !d.is_empty());
        d.pointer(false, t + STAYS * 3);
        assert!(!d.is_empty());
        let gone = d.tick(t + STAYS * 3 + STAYS_LEFT, 0);
        assert!(matches!(gone.done.as_slice(), [Do::LeftAlone(_)]) && d.is_empty());
    }

    #[test]
    fn one_that_stops_working_goes() {
        let (mut d, t) = (Deck::default(), Instant::now());
        d.arrive(card("a", "1111"), t);
        assert!(d.tick(t, 999_999).next.is_some_and(|n| n <= ms(1)));
        assert!(matches!(d.tick(t, 1_000_000).done.as_slice(), [Do::Gone(_)]) && d.is_empty(), "and isn't offered as a notification either");
        for held in [Press::Pointer(true), Press::Menu, Press::DidntAsk] {
            d.arrive(card("a", "1111"), t);
            let _ = d.press(held, t);
            assert!(d.tick(t, 999_999).next.is_some_and(|n| n <= ms(1)), "{held:?}: looked at then, too");
            assert!(matches!(d.tick(t, 1_000_000).done.as_slice(), [Do::Gone(_)]) && d.is_empty(), "{held:?}");
        }
    }

    #[test]
    fn a_sender_whose_codes_keep_coming_stops_coming_up() {
        let (mut d, t) = (Deck::default(), Instant::now());
        assert!(d.arrive(card("a", "1111"), t) && d.arrive(card("a", "2222"), t));
        // The newer took the older's place.
        assert_eq!(d.cards().iter().map(|c| c.code.as_str()).collect::<Vec<_>>(), ["2222"]);
        assert!(matches!(d.tick(t, 0).done.as_slice(), [Do::Gone(c)] if c.code == "1111"));
        assert!(d.arrive(card("a", "3333"), t) && d.arrive(card("a", "3334"), t), "\"Send again\" a few times is fine");
        assert!(!d.arrive(card("a", "3335"), t));
        assert!(d.arrive(card("b", "4444"), t), "others do");
        assert_eq!(d.on_screen().map(|(at, c)| (at, c.service.as_str())).collect::<Vec<_>>(), [(1, "a"), (0, "b")], "the first that came keeps the top");
        let _ = d.press(Press::Copy(1), t);
        assert!(d.arrive(card("a", "5555"), t + SAYS_COPIED), "nor once one of them was wanted");
    }

    #[test]
    fn send_again_brings_the_new_code_under_the_pointer_too() {
        let (mut d, t) = (Deck::default(), Instant::now());
        d.arrive(card("a", "1111").dated(1), t);
        d.pointer(true, t);
        let _ = d.press(Press::Copy(0), t);
        d.arrive(card("a", "2222").dated(2), t + ms(500));
        assert_eq!(d.cards()[0].code, "1111", "not while it still says Copied");
        let seen = d.tick(t + SAYS_COPIED, 0);
        assert!(seen.changed && matches!(seen.done.as_slice(), [Do::Gone(c)] if c.code == "1111"));
        assert!(d.cards().len() == 1 && d.cards()[0].code == "2222" && !d.cards()[0].copied());
        // Beside another sender's it stays in its place.
        d.pointer(false, t + SAYS_COPIED);
        d.arrive(card("b", "9999").dated(3), t + SAYS_COPIED);
        let _ = d.tick(t + SAYS_COPIED, 0);
        d.arrive(card("a", "3333").dated(4), t + SAYS_COPIED);
        assert_eq!(d.on_screen().map(|(_, c)| c.code.as_str()).collect::<Vec<_>>(), ["3333", "9999"]);
        assert_eq!(d.cards()[d.newest()].code, "3333");
    }

    /// An account is taken away while its code is up and another waits.
    #[test]
    fn an_account_that_goes_takes_its_cards_along() {
        let (mut d, t) = (Deck::default(), Instant::now());
        let to = |account: &str, id: &str| Card { key: Some(Key::new(account, id)), ..card(id, "1111") };
        d.arrive(to("work", "a"), t);
        d.arrive(to("home", "b"), t);
        d.pointer(true, t);
        d.arrive(to("work", "c"), t);
        let _ = d.press(Press::Menu, t);
        assert!(!d.leave_only(|_| true) && d.menu);
        assert!(d.leave_only(|a| a != "work") && !d.menu);
        d.pointer(false, t);
        let _ = d.tick(t, 0);
        assert_eq!(names(&d), ["b"], "nor does the one that waited come up");
        assert!(d.leave_only(|_| false) && d.is_empty() && d.tick(t, 0).changed);
    }

    /// The setup has the window to itself, for longer than a card stays.
    #[test]
    fn a_card_that_is_covered_waits_until_it_can_be_seen() {
        let (mut d, t) = (Deck::default(), Instant::now());
        d.arrive(card("a", "1111"), t);
        d.cover(true, t);
        let later = t + STAYS * 10;
        assert!(d.tick(later, 0).done.is_empty() && !d.is_empty());
        d.cover(false, later);
        assert!(d.tick(later + STAYS - ms(1), 0).done.is_empty(), "all of its time, from here on");
        d.cover(false, later + STAYS);
        assert!(matches!(d.tick(later + STAYS, 0).done.as_slice(), [Do::LeftAlone(_)]) && d.is_empty(), "once");
        // A code that stopped working meanwhile has nothing to come back for.
        d.arrive(card("a", "2222"), t);
        d.cover(true, t);
        assert!(matches!(d.tick(t, 1_000_000).done.as_slice(), [Do::Gone(_)]) && d.is_empty());
    }

    /// Somebody signs in with two accounts at once: both codes work.
    #[test]
    fn two_accounts_with_a_code_from_the_same_sender_have_a_card_each() {
        let (mut d, t) = (Deck::default(), Instant::now());
        let to = |account: &str, code: &str| Card { key: Some(Key::new(account, "c")), ..card("a", code) };
        assert!(d.arrive(to("work", "1111"), t) && d.arrive(to("home", "2222"), t));
        assert_eq!(d.cards().iter().map(|c| c.code.as_str()).collect::<Vec<_>>(), ["2222", "1111"]);
        assert!(d.arrive(to("work", "3333"), t));
        assert_eq!(d.cards().iter().map(|c| c.code.as_str()).collect::<Vec<_>>(), ["2222", "3333"], "a newer one takes its own account's place");
    }

    #[test]
    fn the_warning_takes_the_codes_place_and_never_copies() {
        let (mut d, t) = (Deck::default(), Instant::now());
        d.arrive(card("a", "1111"), t);
        assert!(d.press(Press::Menu, t).is_empty());
        assert!(d.menu);
        assert!(d.press(Press::DidntAsk, t).is_empty());
        assert!(d.warned && !d.menu && !d.cards()[0].copied());
        assert!(d.press(Press::Copy(d.newest()), t).is_empty() && !d.cards()[0].copied(), "nor by its key");
        assert!(matches!(d.press(Press::Close, t).as_slice(), [Do::Closed(_)]) && !d.warned);
    }

    #[test]
    fn merging_incoming_cards_keeps_existing_window_cards() {
        let (mut existing, mut incoming, t) = (Deck::default(), Deck::default(), Instant::now());
        existing.arrive(card("a", "1111"), t);
        incoming.arrive(card("b", "2222"), t);
        existing.merge(incoming, t);
        assert_eq!(names(&existing), ["b", "a"], "both existing and incoming cards stay");
        let (mut empty, mut one) = (Deck::default(), Deck::default());
        one.arrive(card("c", "3333"), t);
        empty.merge(one, t);
        assert_eq!(names(&empty), ["c"]);
    }
}
