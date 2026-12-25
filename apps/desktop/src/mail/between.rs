//! Everything with someone: search's `with:` one address, headed by who they are, what the person
//! wrote to them that they'd do, and their files (`Know::Between`). The results under it are the
//! search's own, so its keys, paging and Escape are too.

use inbox_api::know::{Between, Know as Request, KnowAnswer};
use inbox_api::{Answer, Fault};
use inbox_core::Group;

use super::{Event, Mail, Req, commands, find};

/// A reading that failed is asked again this many seconds later.
const AGAIN: f64 = 30.0;

#[derive(Debug, Default)]
pub struct Someone {
    /// Whom it was read for, and the mailbox's revision then.
    at: Option<(String, u64)>,
    busy: bool,
    /// A reading that failed is asked again from this time.
    again: Option<f64>,
    known: Option<Between>,
}

/// The address a search is of everything with: `with:` it, and nothing else. A whole one, so
/// one being typed isn't read for at every letter.
pub fn address_of(query: &str) -> Option<String> {
    match find::tokens(query).as_slice() {
        [t] if t.op.as_deref() == Some("with") && whole(&t.value) => Some(t.value.to_lowercase()),
        _ => None,
    }
}

fn whole(address: &str) -> bool {
    address.split_once('@').is_some_and(|(name, domain)| !name.is_empty() && domain.rsplit_once('.').is_some_and(|(d, end)| !d.is_empty() && end.chars().count() >= 2))
}

impl Mail {
    /// The head over a search's results, once it's read: None for any other search.
    pub fn between(&self) -> Option<&Between> {
        let address = address_of(&self.finder()?.query)?;
        self.someone.known.as_ref().filter(|b| b.address == address)
    }

    pub(super) fn between_request(&mut self) -> Option<Req> {
        if self.someone.busy || self.someone.again.is_some_and(|t| self.last_now < t) {
            return None;
        }
        let address = address_of(&self.finder()?.query)?;
        let at = (address.clone(), self.latest);
        if self.someone.at.as_ref() == Some(&at) {
            return None;
        }
        self.someone.at = Some(at);
        self.someone.again = None;
        self.someone.busy = true;
        Some(Req::Know(Request::Between { address }))
    }

    pub(super) fn between_unsent(&mut self) {
        self.someone.busy = false;
        self.someone.at = None;
    }

    /// One that couldn't be read leaves the results as any search's.
    pub(super) fn between_answer(&mut self, result: Result<Answer, Fault>, now: f64) {
        self.someone.busy = false;
        match result {
            Ok(Answer::Know(KnowAnswer::Between(b))) => {
                self.promises_read(&b.wrote);
                if self.someone.known.as_ref() != Some(&b) {
                    self.someone.known = Some(b);
                    self.revs.list += 1;
                }
            }
            _ => {
                self.someone.at = None;
                self.someone.again = Some(now + AGAIN);
            }
        }
    }

    /// What heads it may have changed though the mail hasn't: read again when next shown.
    pub(super) fn between_stale(&mut self) {
        self.someone.at = None;
        self.someone.again = None;
    }

    /// The command menu's way there: everything with whoever the conversation open or under the
    /// cursor is with.
    pub(super) fn between_command(&self) -> Option<commands::Command> {
        if self.composing_new() {
            return None;
        }
        let (name, address) = self.person()?;
        let address = address.filter(|a| a.contains('@') && !a.contains(char::is_whitespace))?;
        Some(commands::Command { group: Group::GoTo, label: crate::words::everything_with(&name), event: Event::FindWith(format!("with:{address} ")), keys: Vec::new(), chord: None, checked: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_whole_address_is_a_person() {
        assert_eq!(address_of("with:Ana@x.test "), Some("ana@x.test".to_owned()));
        for q in ["", "with:", "with:ana", "with:ana@", "with:ana@x", "with:ana@x.t", "with:@x.test", "from:ana@x.test", "with:ana@x.test invoice", "with:ana@x.test with:bo@x.test"] {
            assert_eq!(address_of(q), None, "{q}");
        }
    }
}
