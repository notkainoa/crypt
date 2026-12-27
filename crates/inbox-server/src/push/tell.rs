//! What an iPhone is told, when, and only once: the rules, with no clock and no connection of their
//! own. What notifies at all is decided for every kind of phone in one place (`super::place`).

use inbox_api::{Arrival, Key};
use serde::{Deserialize, Serialize};

use super::apple::{GONE, Trouble};
use super::seal::PhoneKey;

/// Mail older than this when it is got to came while this computer was asleep or cut off.
const OLD: i64 = 10 * 60 * 1000;
/// Such mails that are still told one by one, and new ones that are.
const OLD_EACH: usize = 1;
const NEW_EACH: usize = 5;
/// New mail in a conversation told of this short a while ago comes without a sound.
const AGAIN_QUIETLY: i64 = 60 * 1000;
/// A code this fresh was asked for just now: it comes in quiet hours too.
/// Senders' clocks and mail servers are a few minutes late now and then.
const JUST_ASKED: i64 = 5 * 60 * 1000;
/// After a long sleep mail comes in one batch after the other: this long after a summary the next
/// only sets its number right, without a sound.
const ONE_SUMMARY: i64 = 30 * 60 * 1000;
/// Conversations remembered as told of.
const MOST: usize = 200;
/// Conversations a summary can speak of: its number has to be true after a very full night too.
const MOST_HELD: usize = 2000;

/// How much a notification says. A lock screen is read by whoever stands near it.
/// The iPhone sends its choice with every registration (starting with `words`); a registration
/// without `show` keeps `nothing` here so an incomplete caller never gets mail words by accident.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Show {
    /// That there is mail, or a login code.
    #[default]
    Nothing,
    /// Who wrote; and a login code itself, for whoever asked for those.
    Who,
    /// Who, what about, and the first words.
    Words,
}

/// An iPhone's own part of what is kept of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Apple {
    pub(super) token: String,
    pub(super) topic: String,
    pub(super) sandbox: bool,
    pub(super) key: PhoneKey,
    #[serde(default)]
    pub(super) show: Show,
    pub(super) badge: bool,
    /// What it shows, by conversation.
    #[serde(default)]
    pub(super) shown: Vec<Shown>,
    /// What waits to be summed up, whether there is something in it no summary spoke of, and how many
    /// the summary it shows spoke of.
    #[serde(default)]
    pub(super) held: Vec<Shown>,
    #[serde(default)]
    pub(super) owed: bool,
    #[serde(default)]
    pub(super) summed: usize,
    /// When a summary last made a sound (Unix ms).
    #[serde(default)]
    pub(super) summed_at: i64,
    /// Tags of what has been handled since, the newest first.
    #[serde(default)]
    pub(super) gone: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) trouble: Option<Trouble>,
}

/// One mail a phone was told of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Shown {
    pub(super) key: Key,
    pub(super) message: String,
    /// Its number in the feed: what came before it in its conversation is no news any more. 0 when it was
    /// told of by an earlier version, or in a store that was made anew since.
    #[serde(default)]
    pub(super) seq: i64,
    pub(super) at: i64,
    /// It was in no inbox when it was told of: a conversation the person follows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) outside: bool,
}

/// A login code's or a sign-in link's mail, by the rule the Mac's own notification goes by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SignIn {
    /// It brings a link. That stays in the mail: the phone opens the mail, never the link.
    pub(super) link: bool,
    /// The code to copy. None: a link, or all of the mail isn't here, or it leaves a doubt which it is.
    pub(super) code: Option<String>,
    pub(super) ends: i64,
}

/// One arrival a phone wants to hear of.
pub(super) struct Come {
    pub(super) arrival: Arrival,
    pub(super) signin: Option<SignIn>,
    /// It waited to be sorted: its age is no sign that this computer slept.
    pub(super) late: bool,
    /// `Shown::outside`.
    pub(super) outside: bool,
}

pub(super) struct Each {
    pub(super) come: Come,
    pub(super) quiet: bool,
}
#[derive(Default)]
pub(super) struct Plan {
    pub(super) each: Vec<Each>,
    /// Said together instead: now, or when quiet hours end.
    pub(super) hold: Vec<Shown>,
}

/// How what came is told. `quiet`: whether it is quiet hours.
pub(super) fn plan(apple: &Apple, came: Vec<Come>, quiet: bool, now_ms: i64) -> Plan {
    let known = |a: &Arrival| apple.shown.iter().chain(&apple.held).any(|s| s.key == a.key && (s.message == a.message || s.seq >= a.seq));
    let mut newest: Vec<Come> = Vec::new();
    for come in came {
        if known(&come.arrival) || come.signin.as_ref().is_some_and(|s| s.ends <= now_ms) {
            continue;
        }
        // The newest of each conversation speaks for it.
        match newest.iter_mut().find(|c| c.arrival.key == come.arrival.key) {
            Some(before) if before.arrival.seq < come.arrival.seq => *before = come,
            Some(_) => {}
            None => newest.push(come),
        }
    }
    let age = |a: &Arrival| now_ms - a.arrived_ms.min(a.date_ms);
    let (codes, mails): (Vec<Come>, Vec<Come>) = newest.into_iter().partition(|c| c.signin.is_some());
    let mut plan = Plan::default();
    let hold = |c: Come| Shown { key: c.arrival.key, message: c.arrival.message, seq: c.arrival.seq, at: now_ms, outside: c.outside };
    let each = |come: Come| {
        let quiet = apple.shown.iter().any(|s| s.key == come.arrival.key && (0..AGAIN_QUIETLY).contains(&(now_ms - s.at)));
        Each { come, quiet }
    };
    plan.each.extend(codes.into_iter().filter(|c| !quiet || age(&c.arrival) <= JUST_ASKED).map(each));
    if quiet {
        plan.hold.extend(mails.into_iter().map(hold));
        return plan;
    }
    let (old, new): (Vec<Come>, Vec<Come>) = mails.into_iter().partition(|c| !c.late && age(&c.arrival) > OLD);
    for (some, most) in [(old, OLD_EACH), (new, NEW_EACH)] {
        if some.len() > most { plan.hold.extend(some.into_iter().map(hold)) } else { plan.each.extend(some.into_iter().map(each)) }
    }
    plan
}

impl Apple {
    /// It shows this now, in place of what it showed of that conversation.
    pub(super) fn shows(&mut self, shown: Shown) {
        let tag = self.key.tag(&shown.key.account, &shown.key.id);
        self.gone.retain(|t| *t != tag);
        self.shown.retain(|s| s.key != shown.key);
        self.held.retain(|s| s.key != shown.key);
        self.shown.push(shown);
        let over = self.shown.len().saturating_sub(MOST);
        let _oldest = self.shown.drain(..over);
    }
    pub(super) fn holds(&mut self, held: Vec<Shown>) {
        self.owed |= !held.is_empty();
        let new: std::collections::HashSet<&Key> = held.iter().map(|s| &s.key).collect();
        self.held.retain(|s| !new.contains(&s.key));
        for one in held {
            if !self.held.iter().any(|s| s.key == one.key) {
                self.held.push(one);
            }
        }
        let over = self.held.len().saturating_sub(MOST_HELD);
        let _oldest = self.held.drain(..over);
    }
    /// The tag of the one summary there is.
    pub(super) fn summary_tag(&self) -> String {
        self.key.tag("", "summary")
    }
    /// Lets go of what has been read, put away or moved since. `unread`: whether a conversation is
    /// still in an inbox and unread. Whether anything is to be taken off the phone.
    pub(super) fn handled(&mut self, unread: impl Fn(&Key) -> bool) -> bool {
        let waits = |s: &Shown| unread(&s.key);
        let (stay, done): (Vec<Shown>, Vec<Shown>) = std::mem::take(&mut self.shown).into_iter().partition(waits);
        self.shown = stay;
        let mut off: Vec<String> = done.iter().map(|s| self.key.tag(&s.key.account, &s.key.id)).collect();
        self.held.retain(waits);
        if self.held.is_empty() && self.summed > 0 {
            self.summed = 0;
            off.push(self.summary_tag());
        }
        self.owed &= !self.held.is_empty();
        let any = !off.is_empty();
        self.gone.retain(|t| !off.contains(t));
        self.gone.splice(..0, off);
        self.gone.truncate(GONE);
        any
    }
    /// The store was made anew and counts from the start again: the old numbers say nothing.
    pub(super) fn counts_anew(&mut self) {
        for s in self.shown.iter_mut().chain(&mut self.held) {
            s.seq = 0;
        }
    }
    /// When the newest of what a summary speaks of, or will, was held back.
    pub(super) fn last_summed(&self) -> Option<i64> {
        self.held.iter().map(|s| s.at).max().or_else(|| (self.summed > 0).then_some(self.summed_at))
    }
    /// The app has shown new mail itself, and the summary goes.
    pub(super) fn opened(&mut self) {
        self.held.clear();
        (self.owed, self.summed) = (false, 0);
    }
    /// Whether a summary now comes without a sound.
    pub(super) fn sums_quietly(&self, now_ms: i64) -> bool {
        (0..ONE_SUMMARY).contains(&(now_ms - self.summed_at))
    }
    /// A summary of this many went out.
    pub(super) fn summed_up(&mut self, count: usize, now_ms: i64) {
        if !self.sums_quietly(now_ms) {
            self.summed_at = now_ms;
        }
        (self.owed, self.summed) = (false, count);
        let tag = self.summary_tag();
        self.gone.retain(|t| *t != tag);
    }
    /// Whether something waits that no summary has spoken of.
    pub(super) fn owes_summary(&self) -> bool {
        self.owed
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    const NOW: i64 = 1_798_140_000_000;
    const MIN: i64 = 60_000;

    fn apple() -> Apple {
        let key = serde_json::from_str(r#""AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8""#).unwrap();
        Apple { token: "0a".repeat(32), topic: "a.b.c".into(), sandbox: true, key, show: Show::Words, badge: false, shown: vec![], held: vec![], owed: false, summed: 0, summed_at: 0, gone: vec![], trouble: None }
    }
    fn mail(seq: i64, conversation: &str, age: i64) -> Come {
        let arrival = Arrival { seq, key: Key::new("a", conversation), message: format!("m{seq}"), from: "Ben".into(), address: None, subject: String::new(), preview: String::new(), arrived_ms: NOW - age, date_ms: NOW - age, watched: false, code_to_copy: None, code_verified: false, security_alert: false, body_incomplete: false, held_back: false };
        Come { arrival, signin: None, late: false, outside: false }
    }
    fn code(seq: i64, age: i64, ends: i64) -> Come {
        Come { signin: Some(SignIn { link: seq % 3 == 0, code: (seq % 2 == 0).then(|| "482913".into()), ends }), ..mail(seq, &format!("c{seq}"), age) }
    }
    fn each(p: &Plan) -> Vec<(i64, bool)> {
        p.each.iter().map(|e| (e.come.arrival.seq, e.quiet)).collect()
    }
    fn shown(seq: i64, conversation: &str, ago: i64) -> Shown {
        Shown { key: Key::new("a", conversation), message: format!("m{seq}"), seq, at: NOW - ago, outside: false }
    }
    /// Only these are unread in an inbox.
    fn only(unread: &[&str]) -> impl Fn(&Key) -> bool {
        let unread: Vec<Key> = unread.iter().map(|c| Key::new("a", *c)).collect();
        move |key| unread.contains(key)
    }

    #[test]
    fn one_for_each_conversation_and_never_the_same_mail_again() {
        let mut a = apple();
        let p = plan(&a, vec![mail(1, "x", 0), mail(3, "x", 0), mail(2, "x", 0), mail(4, "y", 0)], false, NOW);
        assert_eq!((each(&p), p.hold.len()), (vec![(3, false), (4, false)], 0));
        a.shows(shown(3, "x", 5 * MIN));
        // After a restart the same arrivals may be read again.
        let a: Apple = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert!(each(&plan(&a, vec![mail(3, "x", 0)], false, NOW)).is_empty());
        assert_eq!(each(&plan(&a, vec![mail(9, "x", 0)], false, NOW)), [(9, false)]);
    }

    #[test]
    fn a_second_mail_in_the_same_minute_makes_no_second_sound() {
        let mut a = apple();
        a.shows(shown(1, "x", MIN / 2));
        assert_eq!(each(&plan(&a, vec![mail(2, "x", 0), mail(3, "y", 0)], false, NOW)), [(2, true), (3, false)]);
    }

    #[test]
    fn a_night_asleep_is_one_summary_and_a_live_code_still_comes() {
        let night = || (1..=9).map(|n| mail(n, &format!("t{n}"), 300 * MIN)).chain([mail(20, "now", MIN), code(21, 8 * MIN, NOW + MIN), code(22, 90 * MIN, NOW - MIN)]).collect::<Vec<_>>();
        let p = plan(&apple(), night(), false, NOW);
        assert_eq!((each(&p), p.hold.len()), (vec![(21, false), (20, false)], 9));
        // One alone speaks for itself.
        let p = plan(&apple(), vec![mail(1, "x", 300 * MIN)], false, NOW);
        assert_eq!((each(&p), p.hold.len()), (vec![(1, false)], 0));
        // Many at once are one, too.
        let p = plan(&apple(), (1..=6).map(|n| mail(n, &format!("t{n}"), 0)).collect(), false, NOW);
        assert_eq!((p.each.len(), p.hold.len()), (0, 6));
        // Sorted late isn't slept through.
        let late = |n: i64| Come { late: true, ..mail(n, &format!("t{n}"), 30 * MIN) };
        assert_eq!(plan(&apple(), vec![late(1), late(2)], false, NOW).each.len(), 2);
    }

    #[test]
    fn quiet_hours_hold_all_but_a_code_asked_for_just_now() {
        let mut a = apple();
        let p = plan(&a, vec![mail(1, "x", 0), code(2, MIN, NOW + 9 * MIN), code(3, 8 * MIN, NOW + 9 * MIN)], true, NOW);
        assert_eq!((each(&p), p.hold.len()), (vec![(2, false)], 1));
        a.holds(p.hold);
        assert!(a.owes_summary());
        // Read before they end: nothing left to say, and nothing to take back.
        assert!(!a.handled(only(&[])) && !a.owes_summary());
    }

    #[test]
    fn what_is_handled_is_taken_back_once_and_comes_back_with_new_mail() {
        let mut a = apple();
        a.shows(shown(1, "x", 0));
        a.shows(shown(2, "y", 0));
        assert!(!a.handled(only(&["x", "y"])));
        assert!(a.handled(only(&[])));
        assert_eq!((a.shown.len(), a.gone.len()), (0, 2));
        assert!(!a.handled(only(&[])));
        let tag = a.key.tag("a", "x");
        a.shows(shown(3, "x", 0));
        assert!(!a.gone.contains(&tag) && a.gone.len() == 1);
    }

    #[test]
    fn a_summary_goes_when_all_of_it_is_read_or_the_app_is_opened() {
        let mut a = apple();
        a.holds(vec![shown(1, "x", 0), shown(2, "y", 0), shown(3, "y", 0)]);
        assert_eq!(a.held.len(), 2);
        a.summed_up(2, NOW);
        assert!(!a.owes_summary());
        // New mail in a conversation it spoke of is news, although the number stays.
        a.holds(vec![shown(9, "y", 0)]);
        assert!(a.owes_summary() && a.held.len() == 2);
        a.summed_up(2, NOW);
        assert!(!a.handled(only(&["y"])));
        // One more since: that is news again.
        a.holds(vec![shown(5, "x", 0)]);
        assert!(a.owes_summary());
        assert!(a.handled(only(&[])) && a.gone == [a.summary_tag()]);
        a.holds(vec![shown(4, "z", 0)]);
        a.opened();
        assert!(!a.owes_summary());
    }

    #[test]
    fn what_came_before_the_one_it_shows_is_no_news() {
        let mut a = apple();
        a.shows(shown(5, "x", 0));
        let told = |a: &Apple, seq| plan(a, vec![mail(seq, "x", 0)], false, NOW).each.len();
        assert_eq!((told(&a, 4), told(&a, 5), told(&a, 6)), (0, 0, 1));
        // Held back, it is known as well.
        a.holds(vec![shown(9, "x", 0)]);
        assert_eq!((told(&a, 8), told(&a, 10)), (0, 1));
        // A store made anew begins at one.
        a.counts_anew();
        assert_eq!(told(&a, 1), 1);
    }

    #[test]
    fn a_long_sleep_makes_one_sound_however_many_batches_come() {
        let mut a = apple();
        assert!(!a.sums_quietly(NOW));
        a.holds((0..16).map(|n| shown(n, &format!("t{n}"), 0)).collect());
        a.summed_up(16, NOW);
        a.holds((16..80).map(|n| shown(n, &format!("t{n}"), 0)).collect());
        assert!(a.owes_summary() && a.sums_quietly(NOW + 5 * MIN));
        a.summed_up(80, NOW + 5 * MIN);
        // Half an hour from the sound, not from the last batch. And a clock set back doesn't silence it.
        assert!(!a.sums_quietly(NOW + 31 * MIN) && !a.sums_quietly(NOW - MIN));
    }

    #[test]
    fn nothing_kept_grows_for_ever() {
        let mut a = apple();
        for n in 0..500 {
            a.shows(shown(n, &format!("t{n}"), 0));
        }
        assert_eq!((a.shown.len(), a.shown[0].message.as_str()), (MOST, "m300"));
        assert!(a.handled(only(&[])) && a.gone.len() == GONE);
        // A summary's number is the true one.
        a.holds((0..700).map(|n| shown(n, &format!("t{n}"), 0)).collect());
        assert_eq!(a.held.len(), 700);
    }
}
