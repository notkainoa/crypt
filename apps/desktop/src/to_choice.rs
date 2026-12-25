//! Who a reply goes to: Everyone, or one person who is on the email it answers. What each choice
//! fills in is what the engine fills in for Reply all and for Reply (`inbox_mail::make_draft`, called
//! here on what the page knows of the message), so choosing never makes a rule of its own.
//!
//! The draft carries no choice. It's read from who is in To and Cc, so a draft begun on the phone, or
//! before there was a choice, shows as what it is; one with somebody in To who isn't on the email has
//! none, and keeps the ordinary To field.

use std::collections::HashSet;

use inbox_mail::{Mode as Kind, Origin, make_draft};

use crate::compose::{Draft, Fields, Mode, address_of};
use crate::mail::Mail;

/// One line of the choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Whom Reply all writes to.
    Everyone,
    /// Whom Reply writes to: the sender (their Reply-To, if they have one), or the people one's own
    /// mail went to.
    Reply,
    /// Somebody else on the email, by address.
    One(String),
}

/// What the choices of a message fill in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct People {
    /// Reply all's To and Cc.
    pub everyone: (Vec<String>, Vec<String>),
    /// Reply's To.
    pub reply: Vec<String>,
    /// The sender, unless it's the person: who the Reply line names.
    pub sender: Option<String>,
    /// Everybody else on it who isn't the person, in the order they stand there.
    pub others: Vec<String>,
}

/// What this composer did to a reply's people, for as long as the draft is open: people the app put
/// in Cc leave it with a choice, people the person typed don't.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picked {
    last: Option<Choice>,
    /// Addresses in Cc that the person didn't type.
    given: Vec<String>,
    /// Those of Everyone's Cc the person took out.
    out: Vec<String>,
    /// Typed in Cc or Bcc, and out of there while they are chosen in To.
    held: [Vec<String>; 2],
}

fn at(token: &str) -> String {
    address_of(token).trim().to_lowercase()
}

fn set<'a>(tokens: impl IntoIterator<Item = &'a String>) -> HashSet<String> {
    tokens.into_iter().map(|t| at(t)).collect()
}

fn token(name: &str, address: &str) -> String {
    // As the engine writes a name (`Store::origin`): one like an address couldn't be sent.
    let name = name.replace(['"', '<', '>'], "");
    let name = name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case(address) { address.to_owned() } else { format!("{name} <{address}>") }
}

impl People {
    /// `own`: every address that is the person's on the account it's answered from. `mine`: whether an
    /// address is theirs on any account.
    pub fn new(from: &str, reply_to: &[String], to: &[String], cc: &[String], own: &[String], mine: impl Fn(&str) -> bool) -> People {
        let made = |kind| {
            let o = Origin { date_ms: None, delivery_addresses: vec![], thread: String::new(), mid: String::new(), refs: vec![], reply_to: reply_to.to_vec(), from: from.to_owned(), to: to.to_vec(), cc: cc.to_vec(), subject: String::new(), text: String::new() };
            make_draft("", own, kind, Some(o)).map(|d| (d.fields.to, d.fields.cc)).unwrap_or_default()
        };
        let (everyone, (reply, _)) = (made(Kind::ReplyAll), made(Kind::Reply));
        let sender = Some(from.to_owned()).filter(|f| f.contains('@') && !mine(&at(f)) && !own.iter().any(|o| o.eq_ignore_ascii_case(address_of(f))));
        let mut seen: HashSet<String> = sender.iter().map(|s| at(s)).collect();
        let others = everyone.0.iter().chain(&everyone.1).filter(|t| !mine(&at(t)) && seen.insert(at(t))).cloned().collect();
        People { everyone, reply, sender, others }
    }

    /// Of the message `d` answers. None while it isn't on screen, and where `d` is no reply.
    pub fn of(mail: &Mail, d: &Draft) -> Option<People> {
        let key = d.thread_key().filter(|_| matches!(d.mode, Mode::Reply | Mode::ReplyAll))?;
        let page = mail.page_for(&key)?;
        let bare = |id: &str| id.trim().trim_start_matches('<').trim_end_matches('>').to_owned();
        let m = match (&d.parent, &d.answers) {
            (Some(id), _) => page.messages.iter().find(|m| m.header.id == *id)?,
            // An older draft, or one from another device, names it by its Message-ID.
            (None, Some(mid)) => page.messages.iter().find(|m| m.headers.message_id_header.as_deref().is_some_and(|x| bare(x) == bare(mid)))?,
            (None, None) => mail.to_answer(&page.messages, mail.reply_parent())?,
        };
        Some(Self::of_message(mail, &d.account, m))
    }

    /// Of a message about to be answered from `account`.
    pub fn of_message(mail: &Mail, account: &str, m: &inbox_api::ReaderMessage) -> People {
        let own = crate::compose::own_addresses_of(mail.directory(), account);
        let to: Vec<String> = m.header.to.iter().filter_map(|p| p.address.as_deref().map(|a| token(&p.name, a))).collect();
        let cc: Vec<String> = m.header.cc.iter().filter_map(|p| p.address.as_deref().map(|a| token(&p.name, a))).collect();
        let from = m.header.from.address.as_deref().map(|a| token(&m.header.from.name, a)).unwrap_or_default();
        Self::new(&from, &m.headers.reply_to, &to, &cc, &own, |a| mail.is_mine(a) || mail.own_account(a).is_some())
    }

    /// Whom `c` writes to: To and Cc.
    pub fn fills(&self, c: &Choice) -> (Vec<String>, Vec<String>) {
        match c {
            Choice::Everyone => self.everyone.clone(),
            Choice::Reply => (self.reply.clone(), Vec::new()),
            Choice::One(a) => (self.others.iter().filter(|t| at(t) == *a).cloned().collect(), Vec::new()),
        }
    }

    /// The lines, in order. Two that would reach the same people are one, and one alone is nothing to
    /// choose.
    pub fn choices(&self) -> Vec<Choice> {
        let mut seen: Vec<HashSet<String>> = Vec::new();
        [Choice::Everyone, Choice::Reply]
            .into_iter()
            .chain(self.others.iter().map(|t| Choice::One(at(t))))
            .filter(|c| {
                let (to, cc) = self.fills(c);
                let who = set(to.iter().chain(&cc));
                let new = !who.is_empty() && !seen.contains(&who);
                seen.push(who);
                new
            })
            .collect()
    }

    fn matches(&self, c: &Choice, f: &Fields) -> bool {
        let (to, cc) = self.fills(c);
        let (now, copied, hidden) = (set(&f.to), set(&f.cc), set(&f.bcc));
        match c {
            // Everyone only while everyone gets it. One of them the person put in Bcc still does.
            Choice::Everyone => {
                let want = set(&to);
                !now.is_empty() && !now.is_subset(&hidden) && now.is_subset(&want) && want.iter().all(|a| now.contains(a) || hidden.contains(a)) && set(&cc).iter().all(|a| copied.contains(a) || hidden.contains(a))
            }
            Choice::Reply if to.len() > 1 => !now.is_empty() && now.is_subset(&set(&to)) && set(&to).iter().all(|a| now.contains(a) || hidden.contains(a)),
            _ => !now.is_empty() && now == set(&to),
        }
    }

    /// Which line `f` is: the one last chosen while it's still true, else the first that is. None where
    /// it's none of them (one of Everyone taken out, or somebody else in To).
    pub fn now(&self, f: &Fields, picked: &Picked) -> Option<Choice> {
        let all = self.choices();
        picked.last.iter().filter(|c| all.contains(c)).chain(&all).find(|c| self.matches(c, f)).cloned()
    }

    /// Whether everybody in To is on the email, so the choice can stand in To's place.
    pub fn holds(&self, f: &Fields) -> bool {
        let on = set(self.everyone.0.iter().chain(&self.everyone.1).chain(&self.reply).chain(&self.others));
        !f.to.is_empty() && f.to.iter().all(|t| on.contains(&at(t)))
    }

    /// The kind of answer `d` is by who it goes to, whatever it was begun as: Reply never carries on
    /// one that goes to everyone.
    pub fn kind(&self, d: &Draft) -> Mode {
        if set(self.everyone.0.iter().chain(&self.everyone.1)) == set(&self.reply) {
            return d.mode;
        }
        match self.now(&d.fields, &Picked::default()) {
            Some(Choice::Everyone) => Mode::ReplyAll,
            Some(_) => Mode::Reply,
            None if set(d.fields.to.iter().chain(&d.fields.cc)).is_subset(&set(&self.reply)) => Mode::Reply,
            None => kind_alone(d),
        }
    }

    /// Everyone's people who stand in sight: whoever was put in Bcc isn't one of those it names.
    pub fn seen(&self, f: &Fields) -> Vec<String> {
        // (In To or Cc as well, they get the one everybody sees.)
        let shown = set(f.to.iter().chain(&f.cc));
        let hidden = set(&f.bcc);
        self.everyone.0.iter().chain(&self.everyone.1).filter(|t| shown.contains(&at(t)) || !hidden.contains(&at(t))).cloned().collect()
    }

    /// Whether everybody in Cc is there as part of Everyone, so "Everyone (3)" says it all.
    pub fn covers_cc(&self, f: &Fields, now: Option<&Choice>) -> bool {
        f.cc.is_empty() || now == Some(&Choice::Everyone) && set(&f.cc).is_subset(&set(&self.everyone.1))
    }

    /// Whom Everyone would write to now, where somebody was taken out of Cc for good: the line then
    /// names them instead.
    pub fn rest(&self, f: &Fields, picked: &Picked) -> Option<Vec<String>> {
        let (mut f, mut picked) = (f.clone(), picked.clone());
        self.choose(&Choice::Everyone, &mut f, &mut picked);
        let gets = set(f.to.iter().chain(&f.cc).chain(&f.bcc));
        let all = || self.everyone.0.iter().chain(&self.everyone.1);
        all().any(|t| !gets.contains(&at(t))).then(|| all().filter(|t| gets.contains(&at(t))).cloned().collect())
    }

    /// Chooses `c`: To is what it fills in, the app's own people in Cc go or come with it, and those
    /// the person typed in Cc and Bcc stay.
    pub fn choose(&self, c: &Choice, f: &mut Fields, picked: &mut Picked) {
        let (mut to, mut cc) = self.fills(c);
        if *c == Choice::Everyone || to.len() > 1 {
            // A choice of several never brings anybody out of Bcc. With all of its To there, the first in
            // sight stands in To; with nobody in sight there is nothing to choose.
            let hidden = set(f.bcc.iter().chain(&picked.held[1]));
            let seen = |l: &mut Vec<String>| l.retain(|t| !hidden.contains(&at(t)));
            seen(&mut to);
            seen(&mut cc);
            if to.is_empty() {
                cc.retain(|t| !picked.out.contains(&at(t)));
                if cc.is_empty() {
                    return;
                }
                to.push(cc.remove(0));
            }
        }
        let app = set(&self.everyone.1);
        // A draft opened on one person: the app puts nobody in Cc beside one, so who is there was typed.
        // (Where Everyone's To is that same person it can't be told.)
        let typed = picked.last.is_none() && self.now(f, picked).is_some_and(|c| c != Choice::Everyone) && set(&f.to) != set(&self.everyone.0);
        let was_given: HashSet<String> = picked.given.iter().filter(|a| !typed && app.contains(*a)).cloned().collect();
        let still = set(f.cc.iter().chain(&f.to));
        picked.out.extend(was_given.iter().filter(|a| !still.contains(*a)).cloned());
        let mut typed_cc: Vec<String> = f.cc.iter().filter(|t| !was_given.contains(&at(t))).cloned().collect();
        let mut typed_bcc = f.bcc.clone();
        let [held_cc, held_bcc] = std::mem::take(&mut picked.held);
        // Typed again meanwhile: that is where they are now.
        let again = set(f.cc.iter().chain(&f.bcc));
        typed_cc.extend(held_cc.into_iter().filter(|t| !again.contains(&at(t))));
        typed_bcc.extend(held_bcc.into_iter().filter(|t| !again.contains(&at(t))));
        let hidden = set(&typed_bcc);
        typed_cc.retain(|t| !hidden.contains(&at(t)));
        let chosen = set(&to);
        let split = |l: Vec<String>| l.into_iter().partition::<Vec<String>, _>(|t| !chosen.contains(&at(t)));
        let (stay_cc, held_cc) = split(typed_cc);
        let (stay_bcc, held_bcc) = split(typed_bcc);
        let taken = set(stay_cc.iter().chain(&stay_bcc).chain(&to));
        let come: Vec<String> = cc.into_iter().filter(|t| !taken.contains(&at(t)) && !picked.out.contains(&at(t))).collect();
        picked.given = come.iter().map(|t| at(t)).collect();
        picked.held = [held_cc, held_bcc];
        picked.last = Some(c.clone());
        f.to = to;
        f.cc = come.into_iter().chain(stay_cc).collect();
        f.bcc = stay_bcc;
        f.show_cc |= !f.cc.is_empty() || !f.bcc.is_empty();
        f.show_bcc |= !f.bcc.is_empty();
    }
}

/// The same where its email isn't on screen: more than one person is no reply to one.
pub fn kind_alone(d: &Draft) -> Mode {
    match d.mode {
        Mode::Reply | Mode::ReplyAll if set(d.fields.to.iter().chain(&d.fields.cc)).len() > 1 => Mode::ReplyAll,
        Mode::Reply | Mode::ReplyAll => Mode::Reply,
        other => other,
    }
}

impl Picked {
    /// Whether the person chose who gets it: from then on only they change it.
    pub fn chosen(&self) -> bool {
        self.last.is_some()
    }
    /// A draft just opened: who is in Cc wasn't typed now.
    pub fn opened(f: &Fields) -> Picked {
        Picked { given: f.cc.iter().map(|t| at(t)).collect(), ..Picked::default() }
    }
    /// The engine's Cc came for a draft begun a moment ago.
    pub fn given(&mut self, cc: &[String]) {
        if self.last.is_none() {
            self.given.extend(cc.iter().map(|t| at(t)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "me@home.example";

    fn list(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| (*s).to_owned()).collect()
    }
    fn people(from: &str, reply_to: &[&str], to: &[&str], cc: &[&str]) -> People {
        People::new(from, &list(reply_to), &list(to), &list(cc), &[ME.to_owned()], |a| a == ME || a == "me@work.example")
    }
    /// Hannah to me and Devon, Priya in Cc.
    fn group() -> People {
        people("Hannah Okafor <hannah@x.example>", &[], &[ME, "Devon <devon@x.example>"], &["Priya <priya@x.example>"])
    }
    fn start(p: &People, c: &Choice) -> (Fields, Picked) {
        let (to, cc) = p.fills(c);
        let f = Fields { to, cc, ..Fields::default() };
        let picked = Picked::opened(&f);
        (f, picked)
    }
    fn who(f: &Fields) -> [Vec<String>; 3] {
        [&f.to, &f.cc, &f.bcc].map(|l| l.iter().map(|t| at(t).split('@').next().unwrap_or_default().to_owned()).collect())
    }
    fn is(f: &Fields, to: &[&str], cc: &[&str], bcc: &[&str]) {
        assert_eq!(who(f), [list(to), list(cc), list(bcc)]);
    }

    #[test]
    fn the_lines_are_everyone_the_sender_and_each_other_person() {
        let p = group();
        assert_eq!(p.choices(), [Choice::Everyone, Choice::Reply, Choice::One("devon@x.example".into()), Choice::One("priya@x.example".into())]);
        is(&start(&p, &Choice::Everyone).0, &["hannah", "devon"], &["priya"], &[]);
        is(&start(&p, &Choice::Reply).0, &["hannah"], &[], &[]);
        for c in p.choices() {
            let (f, picked) = start(&p, &c);
            assert_eq!(p.now(&f, &picked), Some(c.clone()), "read back from who is in it");
            assert_eq!(p.now(&f, &Picked::default()), Some(c), "after a restart too");
        }
    }

    #[test]
    fn one_on_one_there_is_nothing_to_choose() {
        assert_eq!(people("Ben <ben@x.example>", &[], &[ME], &[]).choices().len(), 1);
        // A note to oneself, and a contact form of one's own.
        assert_eq!(people(ME, &[], &[ME], &[]).choices().len(), 1);
        let form = people(ME, &["Customer <c@y.example>"], &[ME], &[]);
        assert_eq!((form.choices().len(), form.reply.clone()), (1, list(&["Customer <c@y.example>"])));
    }

    #[test]
    fn a_reply_to_is_whom_the_sender_line_reaches() {
        let p = people("Cat <cat@x.example>", &["design@list.example"], &["design@list.example"], &["Dan <dan@x.example>"]);
        assert_eq!(p.reply, ["design@list.example"]);
        assert_eq!(p.sender.as_deref(), Some("Cat <cat@x.example>"));
        // The list's own line would reach the same as Cat's.
        assert_eq!(p.choices(), [Choice::Everyone, Choice::Reply, Choice::One("dan@x.example".into())]);
        // Only the list: nothing to choose.
        assert_eq!(people("Cat <cat@x.example>", &["design@list.example"], &["design@list.example"], &[]).choices().len(), 1);
    }

    #[test]
    fn ones_own_mail_to_several_has_a_line_for_them() {
        let p = people(ME, &[], &["Ben <ben@x.example>", "Cat <cat@x.example>"], &["Dan <dan@x.example>"]);
        assert_eq!(p.sender, None);
        assert_eq!(p.choices().len(), 5);
        is(&start(&p, &Choice::Reply).0, &["ben", "cat"], &[], &[]);
        // Nobody in Cc: Reply and Reply all are the same people.
        assert_eq!(people(ME, &[], &["ben@x.example", "cat@x.example"], &[]).choices().len(), 3);
        // One of them hidden in Bcc stays hidden from the other.
        let (mut f, mut picked) = start(&p, &Choice::One("dan@x.example".into()));
        f.bcc.push("cat@x.example".into());
        p.choose(&Choice::Reply, &mut f, &mut picked);
        is(&f, &["ben"], &[], &["cat"]);
        assert_eq!(p.now(&f, &picked), Some(Choice::Reply));
    }

    #[test]
    fn ones_own_addresses_are_never_a_line() {
        // One of another account of theirs stays among everyone, as Reply all has it.
        let p = people("Ben <ben@x.example>", &[], &[ME, "me+shop@home.example", "Me <me@work.example>"], &[]);
        assert_eq!(p.choices(), [Choice::Everyone, Choice::Reply]);
        assert_eq!(p.everyone.0.len(), 2);
    }

    #[test]
    fn there_and_back_twice_is_the_same_people() {
        let p = group();
        let (mut f, mut picked) = start(&p, &Choice::Everyone);
        for _ in 0..2 {
            for c in p.choices().into_iter().rev() {
                p.choose(&c, &mut f, &mut picked);
                assert_eq!(p.now(&f, &picked).as_ref(), Some(&c));
                assert_eq!(who(&f), who(&start(&p, &c).0), "{c:?}");
            }
        }
    }

    #[test]
    fn typed_people_stay_and_the_apps_own_come_and_go() {
        let p = group();
        let (mut f, mut picked) = start(&p, &Choice::Reply);
        f.cc.push("eve@y.example".into());
        f.bcc.push("boss@y.example".into());
        p.choose(&Choice::Everyone, &mut f, &mut picked);
        is(&f, &["hannah", "devon"], &["priya", "eve"], &["boss"]);
        p.choose(&Choice::One("devon@x.example".into()), &mut f, &mut picked);
        is(&f, &["devon"], &["eve"], &["boss"]);
        // Somebody from the email typed in Cc: theirs, so they stay; chosen in To they leave it, and
        // are back with the next choice.
        f.cc.push("priya@x.example".into());
        p.choose(&Choice::One("priya@x.example".into()), &mut f, &mut picked);
        is(&f, &["priya"], &["eve"], &["boss"]);
        p.choose(&Choice::Reply, &mut f, &mut picked);
        is(&f, &["hannah"], &["eve", "priya"], &["boss"]);
    }

    #[test]
    fn somebody_typed_in_cc_stays_when_the_draft_was_closed_between() {
        let p = group();
        let mut f = start(&p, &Choice::Reply).0;
        f.cc.push("priya@x.example".into());
        let mut picked = Picked::opened(&f);
        p.choose(&Choice::One("devon@x.example".into()), &mut f, &mut picked);
        is(&f, &["devon"], &["priya"], &[]);
        p.choose(&Choice::Everyone, &mut f, &mut picked);
        is(&f, &["hannah", "devon"], &["priya"], &[]);
        p.choose(&Choice::Reply, &mut f, &mut picked);
        is(&f, &["hannah"], &["priya"], &[]);
        // Kept on Everyone, its Cc is the app's.
        let mut f = start(&p, &Choice::Everyone).0;
        let mut picked = Picked::opened(&f);
        p.choose(&Choice::Reply, &mut f, &mut picked);
        is(&f, &["hannah"], &[], &[]);
    }

    #[test]
    fn who_was_taken_out_of_cc_does_not_come_back() {
        let p = group();
        let (mut f, mut picked) = start(&p, &Choice::Everyone);
        f.cc.clear();
        assert_eq!(p.now(&f, &picked), None, "it isn't everyone any more");
        assert!(p.holds(&f));
        p.choose(&Choice::Reply, &mut f, &mut picked);
        p.choose(&Choice::Everyone, &mut f, &mut picked);
        is(&f, &["hannah", "devon"], &[], &[]);
        assert_eq!(p.now(&f, &picked), None);
        assert_eq!(p.rest(&f, &picked).map(|l| l.len()), Some(2), "so its line names the two");
        assert_eq!(p.rest(&start(&p, &Choice::Reply).0, &Picked::default()), None);
    }

    #[test]
    fn nobody_hidden_is_shown_to_everyone() {
        let p = group();
        let (mut f, mut picked) = start(&p, &Choice::Reply);
        f.bcc = list(&["devon@x.example", "priya@x.example"]);
        p.choose(&Choice::Everyone, &mut f, &mut picked);
        is(&f, &["hannah"], &[], &["devon", "priya"]);
        assert_eq!(p.now(&f, &picked), Some(Choice::Everyone));
        // Chosen by themselves they are in To, and hidden again after.
        p.choose(&Choice::One("devon@x.example".into()), &mut f, &mut picked);
        is(&f, &["devon"], &[], &["priya"]);
        p.choose(&Choice::Everyone, &mut f, &mut picked);
        is(&f, &["hannah"], &[], &["priya", "devon"]);
    }

    /// Whoever was put in Bcc stays there, whatever Everyone's To would then be left with.
    #[test]
    fn everyone_never_brings_anybody_out_of_bcc() {
        // Everyone's To is one person, and hidden: somebody seen stands there instead.
        let p = people("Ben <ben@x.example>", &[], &[ME], &["Dan <dan@x.example>", "Eve <eve@x.example>"]);
        let (mut f, mut picked) = start(&p, &Choice::One("dan@x.example".into()));
        f.bcc = list(&["ben@x.example"]);
        p.choose(&Choice::Everyone, &mut f, &mut picked);
        is(&f, &["dan"], &["eve"], &["ben"]);
        assert_eq!(p.seen(&f).len(), 2, "and isn't among those it names");
        // Everyone's To is two, both hidden.
        let p = group();
        let (mut f, mut picked) = start(&p, &Choice::One("priya@x.example".into()));
        f.bcc = list(&["hannah@x.example", "devon@x.example"]);
        p.choose(&Choice::Everyone, &mut f, &mut picked);
        is(&f, &["priya"], &[], &["hannah", "devon"]);
        // All of them hidden: nothing changes.
        let (mut f, mut picked) = start(&p, &Choice::Reply);
        f.to = list(&["hannah@x.example"]);
        f.bcc = list(&["hannah@x.example", "devon@x.example", "priya@x.example"]);
        assert_ne!(p.now(&f, &picked), Some(Choice::Everyone), "nobody else sees it");
        let was = who(&f);
        p.choose(&Choice::Everyone, &mut f, &mut picked);
        assert_eq!(who(&f), was);
        // One's own mail to several, all of them hidden.
        let p = people(ME, &[], &["Ben <ben@x.example>", "Cat <cat@x.example>"], &["Dan <dan@x.example>"]);
        let (mut f, mut picked) = start(&p, &Choice::One("dan@x.example".into()));
        f.bcc = list(&["ben@x.example", "cat@x.example"]);
        p.choose(&Choice::Reply, &mut f, &mut picked);
        is(&f, &["dan"], &[], &["ben", "cat"]);
    }

    /// Typed again in Cc or Bcc while they are chosen in To: once, and hidden where hidden was asked.
    #[test]
    fn typed_twice_is_once_and_bcc_goes_first() {
        let p = group();
        for (again_in_bcc, want) in [(true, [&["hannah"][..], &[], &["devon"]]), (false, [&["hannah"][..], &["devon"], &[]])] {
            let (mut f, mut picked) = start(&p, &Choice::Reply);
            f.cc.push("devon@x.example".into());
            p.choose(&Choice::One("devon@x.example".into()), &mut f, &mut picked);
            is(&f, &["devon"], &[], &[]);
            if again_in_bcc { &mut f.bcc } else { &mut f.cc }.push("Devon <devon@x.example>".into());
            p.choose(&Choice::Reply, &mut f, &mut picked);
            is(&f, want[0], want[1], want[2]);
        }
    }

    /// What a draft goes on as is who it goes to now, not how it was begun.
    #[test]
    fn a_draft_that_goes_to_several_is_never_a_reply_to_one() {
        let p = group();
        let kind = |mode: Mode, to: &[&str], cc: &[&str]| {
            let mut d = crate::compose::tests_draft(mode);
            (d.fields.to, d.fields.cc) = (list(to), list(cc));
            p.kind(&d)
        };
        // Everyone, with somebody taken out of Cc, begun with R.
        assert_eq!(kind(Mode::Reply, &["hannah@x.example", "devon@x.example"], &[]), Mode::ReplyAll);
        assert_eq!(kind(Mode::Reply, &["hannah@x.example", "someone@y.example"], &[]), Mode::ReplyAll);
        assert_eq!(kind(Mode::ReplyAll, &["devon@x.example"], &[]), Mode::Reply);
    }

    /// A name written like an address can't be read as one: said as the engine says it.
    #[test]
    fn a_name_like_an_address_can_be_sent() {
        for name in ["Ops <ops>", "CEO <ceo@co.example>", "\"Q\" Smith"] {
            let t = token(name, "a@x.example");
            assert_eq!(inbox_mail::email_of(&t).as_deref(), Some("a@x.example"), "{t}");
            assert_eq!(address_of(&t), "a@x.example");
            assert!(!t[..t.rfind(" <").expect("a name")].contains(['<', '>', '"']), "{t}");
        }
    }

    #[test]
    fn somebody_else_in_to_has_no_choice() {
        let p = group();
        let f = Fields { to: list(&["hannah@x.example", "someone@y.example"]), ..Fields::default() };
        assert!(!p.holds(&f) && p.now(&f, &Picked::default()).is_none());
    }

    #[test]
    fn two_people_and_one_in_cc() {
        // Reply all's To is Reply's: only Cc tells them apart.
        let p = people("Ben <ben@x.example>", &[], &[ME], &["Dan <dan@x.example>"]);
        let (mut f, mut picked) = start(&p, &Choice::Reply);
        assert_eq!(p.now(&f, &picked), Some(Choice::Reply));
        p.choose(&Choice::Everyone, &mut f, &mut picked);
        is(&f, &["ben"], &["dan"], &[]);
        p.choose(&Choice::Reply, &mut f, &mut picked);
        is(&f, &["ben"], &[], &[]);
        // Typed there while on Ben: chosen again, Ben alone doesn't lose them.
        f.cc.push("dan@x.example".into());
        assert_eq!(p.now(&f, &picked), Some(Choice::Reply), "still what was chosen");
        p.choose(&Choice::Reply, &mut f, &mut picked);
        is(&f, &["ben"], &["dan"], &[]);
    }
}
