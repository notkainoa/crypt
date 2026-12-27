//! The accounts whose mail has stopped coming in, for the line above a list that has mail in it:
//! such a list looks up to date. What only the person can put right counts at once, anything else
//! once it has lasted (`LASTS_MS`), so a short loss of connection shows nothing. Once told it
//! stays told until mail comes in again: an account's trouble is gone for as long as each new try
//! runs, and the line would come and go with every one of them.

use super::*;
use crate::shell::places::{LASTS_MS, Trouble};

/// Waking up later than this past a problem's time means the computer slept: the problem is given
/// a moment to put itself right before anyone hears of it.
const SLEPT_MS: i64 = 10_000;
const AWAKE_MS: i64 = 30_000;
/// Back online, the offline line stays this long for the first syncs to finish, so it goes once,
/// and not by way of a line for each account; nor does it blink through a tunnel.
const BACK_MS: i64 = 10_000;
/// Asked for new mail when its last good sync is longer ago than this (the computer slept, or the app
/// starts in the morning), an account is given this long to answer before the emptied inbox goes by
/// what is known: one read through another Mac doesn't say that there was nothing new.
const LONG_AGO_MS: i64 = 20 * 60_000;
const ANSWER_MS: i64 = 30_000;

/// One account that has stopped, or (no account) this computer being offline.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Stopped {
    account: Option<String>,
    /// Its last good sync when it stopped, else when it first failed.
    since_ms: i64,
    /// The last good sync that says nothing against it: any later one ends it.
    synced_ms: Option<i64>,
    /// When it has lasted long enough to be told.
    due_ms: i64,
    told: bool,
    /// Offline: when the connection came back.
    back_ms: Option<i64>,
    needs: bool,
    /// Its server won't open the inbox: its other folders may well be up to date.
    inbox: bool,
    offline: bool,
    /// What is wrong, where the button alone doesn't say what to do.
    why: Option<String>,
    /// The same as its line in the sidebar says it.
    words: String,
    action: UndoRef,
}

/// The line above the list.
#[derive(Clone, Debug, PartialEq)]
pub struct StoppedLine {
    pub words: String,
    /// More of it, for a tooltip.
    pub more: String,
    /// No connection: nothing is wrong with the mail or its accounts.
    pub offline: bool,
    pub needs: bool,
    pub action: StoppedAction,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StoppedAction {
    /// Nothing to press: it comes back with the connection.
    None,
    /// The one account's Try again or Sign in again.
    PutRight(UndoRef),
    /// Several accounts: each has its own button in Settings.
    Settings,
}

impl Mail {
    /// Follows which accounts have stopped (`troubles`: `places::troubles`). When to look again,
    /// for a problem that hasn't lasted yet.
    pub fn tend_stopped(&mut self, troubles: &[Trouble], now_ms: i64) -> Option<i64> {
        let mut next = Vec::new();
        let own: Vec<&inbox_api::Account> = self.dir.accounts.iter().filter(|a| a.info.kind != "synthetic").collect();
        // (By the computer's own network. An account's path reads offline too while only its server
        // doesn't answer.)
        let offline = !own.is_empty() && self.dir.offline();
        let was = self.stopped.iter().find(|s| s.account.is_none());
        let mut behind = None;
        if !offline && let Some(w) = was.filter(|w| w.told) {
            let back = w.back_ms.unwrap_or(now_ms);
            let synced = |a: &&inbox_api::Account| a.last_synced_ms.max(self.dir.progress(&a.info.id).synced_ms) > w.synced_ms;
            if !own.iter().all(synced) {
                if now_ms < back + BACK_MS {
                    next.push(Stopped { back_ms: Some(back), ..w.clone() });
                } else {
                    // Its place is taken by the accounts that still haven't synced, at once.
                    behind = w.synced_ms;
                }
            }
        }
        if offline {
            let since_ms = own.iter().filter_map(|a| a.trouble).filter(|t| t.kind == inbox_api::TroubleKind::Offline).map(|t| t.since_ms).chain(was.map(|w| w.since_ms)).min().unwrap_or(now_ms);
            // Gone again after a short return: only what syncs from now on counts.
            next.push(was.cloned().map(|w| Stopped { synced_ms: if w.back_ms.is_some() { Some(now_ms) } else { w.synced_ms }, back_ms: None, since_ms, ..w }).unwrap_or_else(|| Stopped {
                account: None,
                since_ms,
                synced_ms: Some(now_ms),
                due_ms: now_ms + LASTS_MS,
                told: false,
                back_ms: None,
                needs: false,
                inbox: false,
                offline: true,
                why: None,
                words: crate::words::OFFLINE_LINE.to_owned(),
                action: UndoRef::None,
            }));
        }
        for a in own {
            let id = &a.info.id;
            let was = self.stopped.iter().find(|s| s.account.as_ref() == Some(id));
            let inbox = self.dir.inbox_of(id).is_some_and(|b| dir::backfill(b) == dir::Backfill::Refused);
            let synced_ms = a.last_synced_ms.max(self.dir.progress(id).synced_ms);
            let trouble = troubles.iter().find(|t| t.account.as_ref() == Some(id));
            let left_behind = behind.is_some() && synced_ms <= behind;
            let first = Stopped {
                account: Some(id.clone()),
                since_ms: synced_ms.unwrap_or(now_ms),
                synced_ms,
                due_ms: now_ms,
                told: true,
                back_ms: None,
                needs: false,
                inbox: false,
                offline: false,
                why: None,
                words: crate::words::NOT_UPDATING_SHORT.to_owned(),
                action: UndoRef::Retry(id.clone()),
            };
            let was = was.or_else(|| left_behind.then_some(&first));
            // A good round since: whatever is wrong now is a new problem. (With the inbox closed
            // the other folders' rounds may go well.)
            let was = was.filter(|w| inbox || synced_ms <= w.synced_ms);
            if trouble.is_none() && !inbox {
                // A new try is under way: not over until it has gone well.
                if let Some(w) = was.filter(|_| matches!(a.sync, SyncState::Syncing { .. })) {
                    next.push(w.clone());
                }
                continue;
            }
            let failing_ms = a.trouble.map(|t| t.since_ms);
            let needs = trouble.is_some_and(|t| t.needs);
            let action = trouble.map_or_else(|| UndoRef::Retry(id.clone()), |t| t.action.clone());
            let why = if inbox && !needs {
                Some(crate::words::INBOX_CLOSED.to_owned())
            } else if needs && !matches!(action, UndoRef::SignIn(_)) {
                crate::parts::accounts::trouble_words(self, a).map(|(words, _)| words)
            } else if a.trouble.is_some_and(|t| t.reason == Some("serverUnreachable")) {
                Some(crate::words::cant_reach(crate::words::server_of(a)))
            } else {
                None
            };
            next.push(Stopped {
                account: Some(id.clone()),
                since_ms: was.map_or_else(|| synced_ms.or(failing_ms).unwrap_or(now_ms), |w| w.since_ms),
                synced_ms: was.map_or(synced_ms, |w| w.synced_ms),
                due_ms: was.map_or_else(|| failing_ms.unwrap_or(now_ms) + LASTS_MS, |w| w.due_ms),
                told: needs || inbox || left_behind || was.is_some_and(|w| w.told),
                back_ms: None,
                needs,
                inbox,
                offline: a.trouble.is_some_and(|t| t.kind == inbox_api::TroubleKind::Offline),
                words: trouble.map(|t| t.words.clone()).or_else(|| was.map(|w| w.words.clone())).or_else(|| why.clone()).unwrap_or_default(),
                why,
                action,
            });
        }
        for s in next.iter_mut().filter(|s| !s.told && now_ms >= s.due_ms) {
            let waiting = self.stopped.iter().any(|w| w.account == s.account);
            if waiting && now_ms - s.due_ms > SLEPT_MS {
                s.due_ms = now_ms + AWAKE_MS;
            } else {
                s.told = true;
            }
        }
        if self.stopped != next {
            self.stopped = next;
            self.revs.dir += 1;
        }
        // The accounts have all answered, or have had their time to.
        if let Some(asked) = self.asked_ms {
            let answered = self.dir.accounts.iter().filter(|a| a.info.kind != "synthetic").all(|a| self.synced_ms(a) >= Some(asked));
            if answered || !(asked..asked + ANSWER_MS).contains(&now_ms) {
                self.asked_ms = None;
                self.revs.dir += 1;
            }
        }
        let due = self.stopped.iter().filter_map(|s| if s.told { s.back_ms.map(|b| b + BACK_MS) } else { Some(s.due_ms) });
        due.chain(self.asked_ms.map(|asked| asked + ANSWER_MS)).min()
    }

    /// Every account was asked for new mail: as the app starts, as the computer wakes, or by the
    /// person.
    pub fn asked_for_mail(&mut self, now_ms: i64) {
        self.asked_ms = Some(now_ms);
    }

    fn synced_ms(&self, a: &inbox_api::Account) -> Option<i64> {
        a.last_synced_ms.max(self.dir.progress(&a.info.id).synced_ms)
    }

    /// What the emptied inbox says in place of "Nothing needs you" while that can't be known: an
    /// account that didn't answer the last time it was asked (from its first failure on, and through
    /// every new try), or that is being asked again after a long time.
    pub fn unheard_note(&self) -> Option<String> {
        if self.dir.demo() {
            return None;
        }
        let one = match self.band_scope() {
            MailScope::Mailbox(id) => self.dir.mailbox(id).map(|b| b.account.clone()),
            _ => None,
        };
        let covered: Vec<&inbox_api::Account> = self.dir.accounts.iter().filter(|a| a.info.kind != "synthetic" && one.as_ref().is_none_or(|id| *id == a.info.id)).collect();
        if self.away() || covered.iter().any(|a| a.trouble.is_some_and(|t| t.kind == inbox_api::TroubleKind::Offline)) {
            return Some(crate::words::OFFLINE_LINE.to_owned());
        }
        let silent = |a: &&&inbox_api::Account| a.trouble.is_some() || matches!(a.sync, SyncState::Retry { .. } | SyncState::SignInNeeded) || self.stopped.iter().any(|s| s.account.as_ref() == Some(&a.info.id));
        if let Some(a) = covered.iter().find(silent) {
            let name = dir::line_name(a);
            return Some(self.synced_ms(a).map_or_else(|| crate::words::isnt_syncing(name), |ms| crate::words::nothing_since(name, &self.clock().list_date(ms))));
        }
        let asked = self.asked_ms?;
        covered.iter().any(|a| self.synced_ms(a).is_some_and(|ms| asked - ms > LONG_AGO_MS)).then(|| crate::words::CHECKING_NEW_MAIL.to_owned())
    }

    /// This account's mail has stopped coming in, also for the moments in which it is being tried
    /// again and has no trouble to show.
    pub fn has_stopped(&self, account: &str) -> bool {
        self.stopped.iter().any(|s| s.told && s.account.as_deref() == Some(account))
    }

    /// The whole computer is offline, or its connection is only just back and the first syncs
    /// are still to finish: nothing anyone needs to put right.
    pub fn away(&self) -> bool {
        self.stopped.iter().any(|s| s.account.is_none())
    }

    /// The sidebar's one line while that is so, in place of one for each account.
    pub fn away_words(&self) -> Option<String> {
        let s = self.stopped.iter().find(|s| s.account.is_none())?;
        Some(crate::words::fill("Offline since {since}", &[("since", &self.clock().list_date(s.since_ms))]))
    }

    /// Whether the line above the list is on screen and says what is wrong with this account, with its
    /// own button. (Not where it speaks of several at once, or only of another.)
    pub fn line_says(&self, account: &str) -> bool {
        self.overlay == Overlay::None
            && (self.split_on() || (self.list_shown() && self.open_key().is_none()))
            && self.browse_place().is_none()
            && !self.sender_overlay()
            && self.stopped_line().is_some_and(|l| matches!(&l.action, StoppedAction::PutRight(UndoRef::Retry(id) | UndoRef::SignIn(id)) if id == account))
    }

    /// What the line above the list says: that its mail isn't up to date, since when, and what
    /// to do. None over an empty list, which says it itself (`stopped_note`), and over search.
    pub fn stopped_line(&self) -> Option<StoppedLine> {
        let own_split = self.split_shown().is_some();
        if (self.finder.is_some() && !own_split) || (self.list.total() == 0 && !own_split) || self.in_drafts() || self.in_scheduled() {
            return None;
        }
        // The one account whose place this is; None: a place over all of them.
        let place = match &self.route.scope {
            MailScope::Mailbox(id) if !own_split => self.dir.mailbox(id).filter(|b| self.dir.account(&b.account).is_some()),
            _ => None,
        };
        let covered = |s: &&Stopped| match (&s.account, place) {
            (Some(id), Some(b)) => *id == b.account && (s.needs || !s.inbox || dir::Role::of(&b.role) == dir::Role::Inbox),
            _ => true,
        };
        let told: Vec<&Stopped> = self.stopped.iter().filter(|s| s.told).filter(covered).collect();
        let accounts: Vec<&Stopped> = told.iter().copied().filter(|s| s.account.is_some()).collect();
        let needs = told.iter().any(|s| s.needs);
        // Offline: one calm line for everything, and nothing to press. It comes first, as nothing
        // else can be put right until the connection is back.
        if accounts.len() < told.len() || (!told.is_empty() && told.iter().all(|s| s.offline)) {
            let here = self.dir.accounts.iter().filter(|a| a.info.kind != "synthetic" && place.is_none_or(|b| b.account == a.info.id));
            // (Just back, the first accounts to sync don't make the rest look up to date.)
            let until = told.iter().find(|s| s.account.is_none()).and_then(|s| s.synced_ms).unwrap_or(i64::MAX);
            let last = here.filter_map(|a| a.last_synced_ms.max(self.dir.progress(&a.info.id).synced_ms)).filter(|ms| *ms <= until).max();
            let words = last.map_or_else(|| crate::words::OFFLINE_LINE.to_owned(), |ms| crate::words::offline_since(ms, self.clock()));
            return Some(StoppedLine { more: crate::words::OFFLINE_LINE.to_owned(), words, offline: true, needs: false, action: StoppedAction::None });
        }
        match accounts.as_slice() {
            [] => {
                // The account is well; the folder on screen is closed.
                let b = place.filter(|b| dir::backfill(b) == dir::Backfill::Refused)?;
                let words = crate::words::NOT_UPDATING.to_owned();
                Some(StoppedLine { more: words.clone(), words, offline: false, needs: false, action: StoppedAction::PutRight(UndoRef::Retry(b.account.clone())) })
            }
            [one] => {
                let several = place.is_none() && self.dir.accounts.iter().filter(|a| a.info.kind != "synthetic").count() > 1;
                let name = one.account.as_deref().filter(|_| several).and_then(|id| self.dir.account(id)).map(dir::line_name);
                let since = crate::words::not_updating_since(name, &self.clock().list_date(one.since_ms));
                let words = one.why.as_ref().map_or_else(|| since.clone(), |why| format!("{since} {why}"));
                Some(StoppedLine { words, more: one.words.clone(), offline: false, needs, action: StoppedAction::PutRight(one.action.clone()) })
            }
            many => Some(StoppedLine {
                words: crate::words::accounts_not_updating(many.len()),
                more: many.iter().map(|s| s.words.as_str()).collect::<Vec<_>>().join("\n"),
                offline: false,
                needs,
                action: StoppedAction::Settings,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parts::sidebar::tests::{full_directory, mail_with};
    use inbox_api::{DirectoryPage, TroubleKind};

    const T: i64 = 1_700_000_000_000;
    const MIN: i64 = 60_000;

    /// `names` accounts of the person's own, last in step at T.
    fn page(names: &[&str]) -> DirectoryPage {
        let mut page = full_directory();
        let one = page.accounts[0].clone();
        page.accounts = names
            .iter()
            .enumerate()
            .map(|(n, name)| {
                let mut a = one.clone();
                a.info.id = format!("acct-{}", n + 1);
                a.info.name = (*name).into();
                a.info.kind = "imap".into();
                a.info.address = None;
                a.sync = SyncState::Idle;
                a.trouble = None;
                a.last_synced_ms = Some(T);
                a
            })
            .collect();
        page
    }
    fn failing(page: &mut DirectoryPage, n: usize, since_ms: i64) {
        page.accounts[n].sync = SyncState::Retry { cause: Fault::Offline, delay: std::time::Duration::from_secs(60) };
        page.accounts[n].trouble = Some(inbox_api::Trouble { kind: TroubleKind::Unavailable, since_ms, attempts: 1, next_attempt_ms: None, reason: None });
    }
    /// The engine's page, then a frame at `now`.
    fn frame(m: &mut Mail, page: &DirectoryPage, now: i64) -> Option<i64> {
        let _ = m.answer(Req::Directory, Ok(Answer::Directory(page.clone())), 0.0);
        let troubles = crate::shell::places::troubles(m);
        m.tend_stopped(&troubles, now)
    }
    fn told(m: &Mail) -> Vec<&str> {
        m.stopped.iter().filter(|s| s.told).map(|s| s.account.as_deref().unwrap_or("offline")).collect()
    }

    /// A short loss of connection shows nothing; one that lasts is told when its time comes, by
    /// itself, and stays told through every new try until one goes well.
    #[test]
    fn it_is_told_once_it_lasts_and_until_mail_comes_in() {
        let mut p = page(&["Personal"]);
        let mut m = mail_with(p.clone());
        assert_eq!(frame(&mut m, &p, T), None);
        failing(&mut p, 0, T + MIN);
        assert_eq!(frame(&mut m, &p, T + MIN), Some(T + 3 * MIN), "looked at again when it has lasted");
        assert!(told(&m).is_empty(), "a moment ago");
        let mut well = page(&["Personal"]);
        well.accounts[0].last_synced_ms = Some(T + 2 * MIN);
        frame(&mut m, &well, T + 2 * MIN);
        assert!(m.stopped.is_empty(), "a short loss of connection");

        p.accounts[0].last_synced_ms = Some(T + 2 * MIN);
        failing(&mut p, 0, T + 3 * MIN);
        frame(&mut m, &p, T + 3 * MIN);
        for minute in 5..12 {
            assert_eq!(frame(&mut m, &p, T + minute * MIN), None);
            assert_eq!(told(&m), ["acct-1"], "after {minute} minutes");
            assert_eq!(m.stopped[0].since_ms, T + 2 * MIN, "since mail last came in");
            // The next try: nothing is wrong while it runs.
            let mut trying = p.clone();
            trying.accounts[0].sync = SyncState::Syncing { pages: 1 };
            trying.accounts[0].trouble = None;
            frame(&mut m, &trying, T + minute * MIN + 1000);
            assert_eq!(told(&m), ["acct-1"], "while it tries again");
        }
        well.accounts[0].last_synced_ms = Some(T + 12 * MIN);
        frame(&mut m, &well, T + 12 * MIN);
        assert!(m.stopped.is_empty(), "mail comes in again");
    }

    /// What only the person can put right is told at once; so is a problem that had lasted
    /// before the app was opened.
    #[test]
    fn what_needs_the_person_is_told_at_once() {
        let mut p = page(&["Personal"]);
        failing(&mut p, 0, T);
        p.accounts[0].sync = SyncState::SignInNeeded;
        p.accounts[0].trouble = p.accounts[0].trouble.map(|t| inbox_api::Trouble { kind: TroubleKind::SignIn, ..t });
        let mut m = mail_with(p.clone());
        frame(&mut m, &p, T);
        assert_eq!(told(&m), ["acct-1"]);
        assert_eq!(m.stopped[0].action, UndoRef::SignIn("acct-1".into()));

        let mut p = page(&["Personal"]);
        failing(&mut p, 0, T - 10 * MIN);
        let mut m = mail_with(p.clone());
        frame(&mut m, &p, T);
        assert_eq!(told(&m), ["acct-1"]);
    }

    /// A password refused again and again: the last refusal comes as the account's state alone, and
    /// what is known of it is still the doubt from before. The accounts are read again at once, not
    /// with the next mail, as none comes.
    #[test]
    fn needing_a_sign_in_is_told_at_once() {
        let mut p = page(&["Personal"]);
        failing(&mut p, 0, T);
        p.accounts[0].trouble = p.accounts[0].trouble.map(|t| inbox_api::Trouble { reason: Some("signInUnsure"), ..t });
        let mut m = mail_with(p.clone());
        // (One request at a time: the next is made once this one's answer, `frame`, is in.)
        let asks = |m: &mut Mail| m.pump().iter().any(|r| matches!(r, Req::Directory));
        let _at_the_start = asks(&mut m);
        frame(&mut m, &p, T + MIN);
        assert!(!asks(&mut m) && told(&m).is_empty(), "it may pass");
        m.sync("acct-1", SyncState::Syncing { pages: 0 }, &Delta::default());
        assert!(!asks(&mut m), "a try is no news");
        m.sync("acct-1", SyncState::SignInNeeded, &Delta::default());
        assert!(asks(&mut m), "the accounts are read again");
        // The refusal came while they were being read, and the answer is from before it.
        frame(&mut m, &p, T + MIN + 500);
        assert!(!asks(&mut m));
        m.want_directory();
        assert!(asks(&mut m), "being read");
        m.sync("acct-1", SyncState::SignInNeeded, &Delta::default());
        assert!(!asks(&mut m), "one at a time");
        frame(&mut m, &p, T + MIN + 600);
        assert!(asks(&mut m), "and again once that is over");
        p.accounts[0].sync = SyncState::SignInNeeded;
        p.accounts[0].trouble = p.accounts[0].trouble.map(|t| inbox_api::Trouble { kind: TroubleKind::SignIn, reason: None, ..t });
        frame(&mut m, &p, T + MIN + 1000);
        assert_eq!(told(&m), ["acct-1"]);
        assert_eq!(m.stopped[0].action, UndoRef::SignIn("acct-1".into()));
        m.sync("acct-1", SyncState::SignInNeeded, &Delta::default());
        assert!(!asks(&mut m), "once is enough");
    }

    /// A computer that slept through the wait has only just woken: its connection gets a moment.
    #[test]
    fn a_computer_that_slept_gets_a_moment_to_connect() {
        let mut p = page(&["Personal"]);
        p.network = inbox_api::NetworkPath::Offline;
        let mut m = mail_with(p.clone());
        assert_eq!(frame(&mut m, &p, T), Some(T + LASTS_MS));
        let woke = T + 480 * MIN;
        assert_eq!(frame(&mut m, &p, woke), Some(woke + AWAKE_MS));
        assert!(told(&m).is_empty());
        frame(&mut m, &p, woke + AWAKE_MS);
        assert_eq!(told(&m), ["offline"]);
        // Back online: one line until its mail has come in, then none.
        let mut back = page(&["Personal"]);
        assert_eq!(frame(&mut m, &back, woke + MIN), Some(woke + MIN + BACK_MS));
        assert_eq!(told(&m), ["offline"]);
        back.accounts[0].last_synced_ms = Some(woke + MIN + 1000);
        assert_eq!(frame(&mut m, &back, woke + MIN + 1000), None);
        assert!(m.stopped.is_empty(), "in step again");
    }

    /// Working offline on purpose, with a connection that comes and goes: one line for every
    /// account, the same through each short return, whatever each account's tries say meanwhile.
    #[test]
    fn working_offline_is_one_line_that_stays() {
        let mut off = page(&["Personal", "Work"]);
        off.network = inbox_api::NetworkPath::Offline;
        for n in 0..2 {
            failing(&mut off, n, T + MIN);
            off.accounts[n].prefetch.path = inbox_api::NetworkPath::Offline;
            off.accounts[n].trouble = off.accounts[n].trouble.map(|t| inbox_api::Trouble { kind: TroubleKind::Offline, reason: Some("networkGone"), ..t });
        }
        let mut on = page(&["Personal", "Work"]);
        failing(&mut on, 0, T + MIN);
        failing(&mut on, 1, T + MIN);
        let mut m = mail_with(off.clone());
        m.clock = LocalClock::new(T + 30 * MIN, 0);
        m.route.scope = MailScope::Inboxes;
        frame(&mut m, &off, T + MIN);
        m.list.total = 3;
        assert_eq!(m.stopped_line(), None, "a moment ago");
        assert_eq!(crate::shell::places::lasting(&m), None, "no dot on the folders' glyph");
        frame(&mut m, &off, T + MIN + LASTS_MS);
        m.list.total = 3;
        let line = m.stopped_line().expect("the line");
        assert_eq!(line.words, format!("You're offline. Mail here was last updated at {}.", m.clock().time(T)));
        assert_eq!((line.offline, line.needs, &line.action), (true, false, &StoppedAction::None));
        let aside = Some(format!("Offline since {}", m.clock().time(T + MIN)));
        assert_eq!(m.away_words(), aside, "since the accounts lost it");
        for minute in 4..10 {
            for (p, after) in [(&on, 0), (&on, 5000), (&off, 8000), (&off, 30_000)] {
                frame(&mut m, p, T + minute * MIN + after);
                m.list.total = 3;
                assert_eq!(m.stopped_line().as_ref(), Some(&line), "{minute} min, {after} ms");
                assert_eq!(crate::shell::places::lasting(&m), None, "no dot, {minute} min, {after} ms");
                assert_eq!(m.away_words(), aside, "{minute} min, {after} ms");
            }
        }
        // Back for good, and the server still doesn't answer: that, then.
        frame(&mut m, &on, T + 20 * MIN);
        frame(&mut m, &on, T + 20 * MIN + BACK_MS);
        m.list.total = 3;
        assert_eq!(m.stopped_line().map(|l| l.words).as_deref(), Some("2 accounts aren't updating."));
        assert_eq!(crate::shell::places::lasting(&m).map(|(_, needs)| needs), Some(false), "and the dot is back");
        assert_eq!(m.away_words(), None, "each account says how it stands");
    }

    /// The server doesn't answer while the computer has its network: the engine calls the account's
    /// own path offline then too, but the person isn't offline, and there is something to press.
    #[test]
    fn a_server_that_doesnt_answer_isnt_a_computer_offline() {
        let mut p = page(&["Personal"]);
        p.network = inbox_api::NetworkPath::Unmetered;
        failing(&mut p, 0, T + MIN);
        p.accounts[0].prefetch.path = inbox_api::NetworkPath::Offline;
        p.accounts[0].trouble = p.accounts[0].trouble.map(|t| inbox_api::Trouble { reason: Some("serverUnreachable"), ..t });
        let mut trying = p.clone();
        trying.accounts[0].sync = SyncState::Syncing { pages: 0 };
        trying.accounts[0].trouble = None;
        let mut m = mail_with(p.clone());
        m.clock = LocalClock::new(T + 30 * MIN, 0);
        for minute in 1..8 {
            for (p, after) in [(&p, 0), (&trying, 5000)] {
                frame(&mut m, p, T + minute * MIN + after);
                m.list.total = 3;
                let line = m.stopped_line().map(|l| (l.words, l.action));
                let told = Some((format!("Not updating since {}. Can't reach the server.", m.clock().time(T)), StoppedAction::PutRight(UndoRef::Retry("acct-1".into()))));
                assert_eq!(line, if minute < 3 { None } else { told }, "{minute} min, {after} ms");
                assert_eq!(m.away_words(), None);
                assert!(crate::shell::places::troubles(&m).iter().all(|t| t.account.is_some()), "nobody is offline");
                // Nor in an opened email.
                assert!(!m.offline("acct-1") && m.server_unreachable("acct-1"));
            }
        }
    }

    /// Back online: the line goes in the moment the last account has synced, also when that is
    /// heard of together with the connection, and it never says the mail is newer than it was.
    #[test]
    fn back_online_the_line_goes_with_the_last_sync() {
        let mut p = page(&["Personal", "Work"]);
        p.network = inbox_api::NetworkPath::Offline;
        let mut m = mail_with(p.clone());
        m.clock = LocalClock::new(T + 30 * MIN, 0);
        frame(&mut m, &p, T + MIN);
        frame(&mut m, &p, T + MIN + LASTS_MS);
        m.list.total = 3;
        let line = m.stopped_line().expect("the line");
        p.network = inbox_api::NetworkPath::Unmetered;
        p.accounts[0].last_synced_ms = Some(T + 10 * MIN);
        frame(&mut m, &p, T + 10 * MIN + 500);
        m.list.total = 3;
        assert_eq!(m.stopped_line(), Some(line), "one of the two");
        p.accounts[1].last_synced_ms = Some(T + 10 * MIN + 400);
        frame(&mut m, &p, T + 10 * MIN + 600);
        m.list.total = 3;
        assert_eq!(m.stopped_line(), None);
    }

    /// Back online with a server that still doesn't answer: that is said in the offline line's
    /// place, not two minutes later, though the account was well when the network went.
    #[test]
    fn a_server_still_gone_takes_the_offline_lines_place() {
        let mut p = page(&["Personal"]);
        p.network = inbox_api::NetworkPath::Offline;
        let mut m = mail_with(p.clone());
        m.clock = LocalClock::new(T + 30 * MIN, 0);
        frame(&mut m, &p, T + MIN);
        frame(&mut m, &p, T + MIN + LASTS_MS);
        let back = T + 6 * MIN;
        p.network = inbox_api::NetworkPath::Unmetered;
        p.accounts[0].sync = SyncState::Syncing { pages: 0 };
        let mut tried = p.clone();
        failing(&mut tried, 0, back + 5000);
        for (p, after) in [(&p, 0), (&p, 4000), (&p, BACK_MS), (&p, BACK_MS + 1000), (&tried, BACK_MS + 5000), (&tried, BACK_MS + 60_000)] {
            frame(&mut m, p, back + after);
            m.list.total = 3;
            let words = m.stopped_line().map(|l| l.words);
            let since = m.clock().time(T);
            let told = if after < BACK_MS { format!("You're offline. Mail here was last updated at {since}.") } else { format!("Not updating since {since}.") };
            assert_eq!(words, Some(told), "{after} ms after it was back");
        }
        tried.accounts[0].last_synced_ms = Some(back + 90_000);
        tried.accounts[0].sync = SyncState::Idle;
        tried.accounts[0].trouble = None;
        frame(&mut m, &tried, back + 90_000);
        assert_eq!(m.stopped_line(), None);
    }

    /// A service newer than the app: that is said, for as long as its answers can't be read, not
    /// an empty place.
    #[test]
    fn mail_a_newer_service_keeps_is_not_an_empty_place() {
        let p = page(&["Personal"]);
        let mut m = mail_with(p.clone());
        let unread = || Err(Fault::Provider(inbox_api::ProviderFailure::local(inbox_api::FailureKind::InvalidResponse, "unreadableAnswer")));
        assert!(!m.too_old());
        let _ = m.answer(Req::Directory, unread(), 0.0);
        assert!(m.too_old());
        let _ = m.answer(Req::Directory, Ok(Answer::Directory(p.clone())), 0.0);
        assert!(!m.too_old());
        let (round, query) = (m.round, m.query(None, None, 40));
        let _ = m.answer(Req::View { round, query }, unread(), 0.0);
        assert!(m.too_old());
        // Another fault says nothing of versions.
        let _ = m.answer(Req::Directory, Err(Fault::Offline), 0.0);
        let query = m.query(None, None, 40);
        let _ = m.answer(Req::View { round, query }, Err(Fault::Offline), 0.0);
        assert!(!m.too_old());
    }

    /// A closed inbox is told at once and for as long as it's closed, though the other folders'
    /// rounds go well.
    #[test]
    fn a_closed_inbox_is_told_whatever_the_other_folders_do() {
        let mut p = page(&["Personal"]);
        for b in p.boxes.iter_mut().filter(|b| b.role == "inbox") {
            b.refused = true;
        }
        let mut m = mail_with(p.clone());
        for minute in 0..4 {
            p.accounts[0].last_synced_ms = Some(T + minute * MIN);
            frame(&mut m, &p, T + minute * MIN);
            assert_eq!(told(&m), ["acct-1"]);
            assert_eq!((m.stopped[0].since_ms, m.stopped[0].why.as_deref()), (T, Some(crate::words::INBOX_CLOSED)));
        }
    }

    /// What the line says, and where: over a list with mail in it, of the place's own accounts,
    /// named where there are several.
    #[test]
    fn the_line_says_which_account_since_when_and_what_to_do() {
        let mut p = page(&["Personal", "Work"]);
        p.accounts[0].last_synced_ms = Some(T + 20 * MIN);
        failing(&mut p, 1, T);
        p.accounts[1].trouble = p.accounts[1].trouble.map(|t| inbox_api::Trouble { reason: Some("serverUnreachable"), ..t });
        let mut m = mail_with(p.clone());
        m.clock = LocalClock::new(T + 30 * MIN, 0);
        frame(&mut m, &p, T + 30 * MIN);
        let since = m.clock().list_date(T);
        m.route.scope = MailScope::Inboxes;
        m.list.total = 0;
        assert_eq!(m.stopped_line(), None, "an empty list says it itself");
        m.list.total = 3;
        let line = m.stopped_line().expect("the line");
        assert_eq!(line.words, format!("Work hasn't updated since {since}. Can't reach the server."));
        assert_eq!((line.needs, line.action), (false, StoppedAction::PutRight(UndoRef::Retry("acct-2".into()))));
        // Personal's own inbox is up to date.
        m.route.scope = MailScope::Mailbox(m::MailboxId::new("b-inbox"));
        assert_eq!(m.stopped_line(), None);
        m.route.scope = MailScope::Inboxes;

        failing(&mut p, 0, T + 21 * MIN);
        frame(&mut m, &p, T + 30 * MIN);
        let line = m.stopped_line().expect("the line");
        assert_eq!((line.words.as_str(), line.action), ("2 accounts aren't updating.", StoppedAction::Settings));

        // One account needs no name, and its own places say it too.
        p.accounts.truncate(1);
        frame(&mut m, &p, T + 30 * MIN);
        for scope in [MailScope::Inboxes, MailScope::Mailbox(m::MailboxId::new("b-inbox"))] {
            m.route.scope = scope;
            assert_eq!(m.stopped_line().map(|l| l.words), Some(format!("Not updating since {}.", m.clock().list_date(T + 20 * MIN))));
        }
        for a in &mut p.accounts {
            a.trouble = a.trouble.map(|t| inbox_api::Trouble { kind: TroubleKind::Offline, ..t });
        }
        frame(&mut m, &p, T + 30 * MIN);
        assert_eq!(m.stopped_line().map(|l| (l.words, l.action)), Some((crate::words::offline_since(T + 20 * MIN, m.clock()), StoppedAction::None)));
    }

    /// An emptied inbox promises nothing it can't know: from an account's first failure on, through
    /// every new try, until it has synced again, and while it's asked again after a night asleep.
    #[test]
    fn nothing_needs_you_waits_for_every_account() {
        let well = page(&["Home", "Work"]);
        let mut m = mail_with(well.clone());
        frame(&mut m, &well, T + MIN);
        assert_eq!(m.unheard_note(), None, "both answered a minute ago");

        // Work fails: said at once, not after the minutes the line above a list waits.
        let mut bad = well.clone();
        failing(&mut bad, 1, T + MIN);
        frame(&mut m, &bad, T + MIN);
        let said = m.unheard_note().expect("Work didn't answer");
        assert!(said.starts_with("Nothing here as of ") && said.ends_with("Work hasn't synced since then."), "{said}");

        // Tried again: not over until it has gone well.
        let mut trying = well.clone();
        trying.accounts[1].sync = SyncState::Syncing { pages: 0 };
        frame(&mut m, &trying, T + 2 * MIN);
        assert_eq!(m.unheard_note(), Some(said));
        let mut again = well.clone();
        again.accounts[1].last_synced_ms = Some(T + 3 * MIN);
        frame(&mut m, &again, T + 3 * MIN);
        assert_eq!(m.unheard_note(), None, "it answered");
    }

    /// Asked after a long time, every account has to answer; one that says nothing (read through
    /// another Mac, with nothing new) holds the screen back only for a moment. Asked again soon
    /// after, nothing blinks.
    #[test]
    fn after_a_night_asleep_the_accounts_are_heard_first() {
        let well = page(&["Home", "Work"]);
        let mut m = mail_with(well.clone());
        m.asked_for_mail(T + MIN);
        frame(&mut m, &well, T + MIN);
        assert_eq!(m.unheard_note(), None, "asked a minute after they answered");

        let woke = T + 8 * 60 * MIN;
        m.asked_for_mail(woke);
        assert_eq!(frame(&mut m, &well, woke), Some(woke + ANSWER_MS), "looked at again when their time is up");
        let checking = Some(crate::words::CHECKING_NEW_MAIL.to_owned());
        assert_eq!(m.unheard_note(), checking);
        let mut one = well.clone();
        one.accounts[0].last_synced_ms = Some(woke + 1000);
        frame(&mut m, &one, woke + 1000);
        assert_eq!(m.unheard_note(), checking, "Work hasn't answered yet");
        let mut both = one.clone();
        both.accounts[1].last_synced_ms = Some(woke + 2000);
        frame(&mut m, &both, woke + 2000);
        assert_eq!(m.unheard_note(), None);

        let mut m = mail_with(well.clone());
        m.asked_for_mail(woke);
        frame(&mut m, &well, woke);
        assert_eq!(m.unheard_note(), checking);
        frame(&mut m, &well, woke + ANSWER_MS);
        assert_eq!(m.unheard_note(), None, "their time is up, and nothing is wrong");
    }

    /// While a stopped account is being tried again it shows no trouble for a moment. It has stopped
    /// all the same: the first download isn't said to go on ("Downloading…" at the window's top).
    #[test]
    fn a_stopped_account_stays_stopped_while_it_is_tried_again() {
        let (well, mut bad) = (page(&["Personal"]), page(&["Personal"]));
        failing(&mut bad, 0, T + MIN);
        let mut m = mail_with(well.clone());
        frame(&mut m, &well, T);
        assert!(!m.has_stopped("acct-1"));
        frame(&mut m, &bad, T + MIN);
        assert!(!m.has_stopped("acct-1"), "a moment ago");
        frame(&mut m, &bad, T + MIN + LASTS_MS);
        assert!(m.has_stopped("acct-1"));
        let mut trying = bad.clone();
        (trying.accounts[0].trouble, trying.accounts[0].sync) = (None, SyncState::Syncing { pages: 0 });
        frame(&mut m, &trying, T + 2 * MIN + LASTS_MS);
        assert!(m.has_stopped("acct-1"), "being tried again");
    }

    /// A folder the server won't open says so over its own mail, and nowhere else.
    #[test]
    fn a_closed_folder_says_it_over_its_own_mail() {
        let mut p = page(&["Personal"]);
        for b in p.boxes.iter_mut().filter(|b| b.id == "b-archive") {
            b.refused = true;
        }
        let mut m = mail_with(p.clone());
        frame(&mut m, &p, T);
        m.list.total = 3;
        m.route.scope = MailScope::Mailbox(m::MailboxId::new("b-archive"));
        assert_eq!(m.stopped_line().map(|l| (l.words, l.action)), Some((crate::words::NOT_UPDATING.to_owned(), StoppedAction::PutRight(UndoRef::Retry("acct-1".into())))));
        m.route.scope = MailScope::Inboxes;
        assert_eq!(m.stopped_line(), None);
    }
}
