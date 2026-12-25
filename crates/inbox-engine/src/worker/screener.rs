//! The screener's engine side (store/screener.rs holds its list): while it's on, mail from a
//! first-time sender to the Important split is taken out of the inbox as it arrives (a normal
//! archive, desired state) and held until the person says yes (back to the inbox, and theirs comes
//! in from then on) or no (it stays out, as what they send later will). Off by default; turning it
//! off puts back everything it holds. Only where this Mac fetches the account, as OpenCode's
//! reading: on another Mac the feed brings the moves.
use super::*;
use inbox_api::SenderChoiceKind;
use inbox_store::screener::{Held, Screening};
use std::collections::HashSet;

/// Arrivals looked at in one read; a turn reads on until it has looked at them all.
const TURN: usize = 500;

/// What this engine knows of who wrote before, by profile: the senders with mail from before the
/// screener's start, kept up to the last entry read (so mail from someone who wrote before costs
/// no pass over the account). Lost with the process: the next one reads them once again.
struct Before {
    since: i64,
    entry: i64,
    senders: HashSet<(String, String)>,
}
static BEFORE: std::sync::Mutex<BTreeMap<PathBuf, Before>> = std::sync::Mutex::new(BTreeMap::new());

impl Worker {
    /// New mail has come, and the person's rules met it first: hold what the screener holds. Its
    /// failure costs only the holding.
    pub(super) fn screen_turn(&mut self) {
        crate::log::ok_or_note("screener: new mail not screened", self.screen_now());
    }
    fn screen_now(&mut self) -> Result<()> {
        let Some(Screening { since, seen }) = self.store.screening()? else { return Ok(()) };
        let started = Instant::now();
        let mut upto = seen;
        let mut found: Vec<Held> = vec![];
        loop {
            let (held, to, more) = self.store.to_screen(since, upto, TURN)?;
            upto = to;
            found.extend(held.into_iter().filter(|h| self.fetches(&h.account)));
            if !more {
                break;
            }
        }
        if !found.is_empty() {
            self.drop_senders_before(since, &mut found)?;
        }
        let now = submission::now();
        let mut keys = vec![];
        for h in found {
            // An account that can't change its mail can't have any held out of its inbox.
            if self.require_mail_writes(&h.account).is_err() {
                continue;
            }
            // What's in the inbox as it's to be: a rule's, the person's own and another Mac's
            // changes count before the provider has them.
            let ids = self.store.scoped_targets("@inboxes", &h.account, &h.conversation)?;
            if !self.store.only_new(&h, &ids, seen)? {
                continue;
            }
            // Listed first: nothing is archived unlisted, wherever this stops.
            let new = self.store.screen(&h, now)?;
            match self.store.queue_mail(&h.account, &h.conversation, &ids, &MailAction::Archive, now) {
                Ok(_) => keys.push(Key::new(&h.account, &h.conversation)),
                // Refused (a folder account with no archive folder): it stays in the inbox, seen.
                Err(inbox_store::Error::Invalid(why)) => {
                    crate::log::note("screener: mail can't be held", why);
                    if new {
                        self.store.unscreen(&h)?;
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        let accounts: Vec<String> = keys.iter().map(|k| k.account.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        for a in &accounts {
            self.schedule_mail(a)?;
        }
        if !keys.is_empty() {
            crate::log::note("screener: held new senders' mail", keys.len());
            self.changed(accounts, keys, true, true, true, false)?;
        }
        self.store.screened_back()?;
        // Kept only once what was found is held: a failure looks at them again next time.
        if upto != seen {
            self.store.screener_seen(upto)?;
        }
        if self.fixture && inbox_source::lab_var_os!("INBOX_TEST_TIMING").is_some() {
            eprintln!("timing screen_ms={:.3} looked={}", started.elapsed().as_secs_f64() * 1000.0, upto - seen);
        }
        Ok(())
    }
    /// Leave out who wrote before the screener began: read once, then only what came down since; a
    /// sender that still looks new is asked exactly (rows are reused and re-dated), so only the
    /// mail of someone apparently new costs a pass over the account.
    fn drop_senders_before(&self, since: i64, found: &mut Vec<Held>) -> Result<()> {
        let mut all = BEFORE.lock().unwrap_or_else(|p| p.into_inner());
        let before = all.entry(self.dir.clone()).or_insert_with(|| Before { since, entry: 0, senders: HashSet::new() });
        if before.since != since {
            *before = Before { since, entry: 0, senders: HashSet::new() };
        }
        let (senders, upto) = self.store.senders_before(since, before.entry)?;
        before.senders.extend(senders);
        before.entry = upto;
        found.retain(|h| !before.senders.contains(&(h.account.clone(), h.sender.clone())));
        let mut new: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for h in found.iter() {
            new.entry(h.account.clone()).or_default().insert(h.sender.clone());
        }
        for (a, senders) in new {
            for s in self.store.wrote_before(&a, &senders.into_iter().collect::<Vec<_>>(), since)? {
                before.senders.insert((a.clone(), s));
            }
        }
        found.retain(|h| !before.senders.contains(&(h.account.clone(), h.sender.clone())));
        Ok(())
    }
    /// The screener: on or off, and the senders it holds now.
    pub(super) fn screener_senders(&mut self) -> Result<Answer> {
        let on = self.store.screening()?.is_some();
        if on {
            self.store.screened_back()?;
        }
        Ok(Answer::Screened { on, senders: self.store.screened()? })
    }
    /// Put a sender's held messages back in their account's inbox (the label or folder the
    /// reminders' return uses).
    fn screen_return(&mut self, held: &[(String, String, String)]) -> Result<()> {
        let now = submission::now();
        let boxes = self.store.catalog()?.boxes;
        let mut keys = vec![];
        for (a, conversation, sender) in held {
            if self.require_mail_writes(a).is_err() {
                continue;
            }
            let Some(inbox) = boxes.iter().find(|b| b.account == *a && b.role == "inbox").map(|b| b.id.clone()) else { continue };
            let ids = self.store.scoped_targets("@live", a, conversation)?;
            let ids = self.store.messages_from(a, ids, sender)?;
            if !ids.is_empty() {
                // A folder account has no labels: there the mail is moved. (Gmail over IMAP has them.)
                let back = match self.store.queue_mail(a, conversation, &ids, &MailAction::Label { collection: inbox.clone(), apply: true }, now) {
                    Err(inbox_store::Error::Invalid("action not available")) => self.store.queue_mail(a, conversation, &ids, &MailAction::Move { collection: inbox }, now),
                    done => done,
                };
                // One that can't go back holds up none of the others, and stays listed: out of the
                // inbox and out of the list, nobody would find it.
                if let Err(e) = back {
                    crate::log::note("screener: mail can't be put back", e.to_string());
                    self.store.screen(&Held { account: a.clone(), conversation: conversation.clone(), entry: String::new(), sender: sender.clone(), no: false }, now)?;
                    continue;
                }
            }
            keys.push(Key::new(a, conversation));
        }
        let accounts: Vec<String> = keys.iter().map(|k| k.account.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        for a in &accounts {
            self.schedule_mail(a)?;
        }
        if !keys.is_empty() {
            self.changed(accounts, keys, true, true, true, false)?;
        }
        Ok(())
    }
    /// Command::Screener: on from now (what came before is never held), or off, with everything
    /// it holds put back.
    pub(super) fn screener_set(&mut self, on: bool) -> Result<Answer> {
        self.store.set_screener(on, submission::now())?;
        if on {
            self.screen_turn();
        } else {
            let held = self.store.release_all_screened()?;
            self.screen_return(&held)?;
        }
        self.changed(vec![], vec![], false, true, false, false)?;
        Ok(Answer::Configured)
    }
    /// A yes or a no about a sender the screener holds: yes puts theirs back in the inbox; no
    /// leaves it out (and the screener keeps their later mail out, unlisted).
    pub(super) fn screener_decided(&mut self, a: &str, sender: &str, choice: Option<SenderChoiceKind>) -> Result<()> {
        if !matches!(choice, Some(SenderChoiceKind::Yes | SenderChoiceKind::No)) {
            return Ok(());
        }
        let sender = sender.trim().to_ascii_lowercase();
        let held = self.store.release_screened(a, &sender)?;
        if choice == Some(SenderChoiceKind::Yes) {
            let held: Vec<(String, String, String)> = held.into_iter().map(|c| (a.to_owned(), c, sender.clone())).collect();
            self.screen_return(&held)?;
        }
        Ok(())
    }
}
