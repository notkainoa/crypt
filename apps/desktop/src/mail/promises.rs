//! What the person wrote that they'd do, on someone's page (mail/between.rs): opening the
//! conversation it was written in, and clearing one away, with Undo. It goes at once and the engine
//! is told; the page is read again after.

use inbox_api::know::{Know as Request, Promise};
use inbox_api::{Answer, Fault, Key};

use super::{Effects, Event, Item, Mail, NoticeKind, Req, UndoRef};

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Open the conversation it was written in.
    Open(Key),
    /// Clear it from the page: done, or not worth a note.
    Clear(Key, String),
}

#[derive(Debug, Default)]
pub struct Promises {
    /// Cleared or taken back here, for the engine, oldest first; and whether it has one now.
    writes: std::collections::VecDeque<Request>,
    writing: bool,
    /// Cleared here: left out until the page's own reading leaves them out.
    gone: Vec<(Key, String)>,
    /// What Undo can bring back.
    undone: Vec<(u64, Key, String)>,
    undos: u64,
}

impl Promises {
    fn hidden(&self, p: &Promise) -> bool {
        self.gone.iter().any(|(k, q)| *k == p.key && *q == p.quote)
    }
}

impl Mail {
    /// What the person wrote to whoever's page is open that they'd do, newest first.
    pub fn wrote_them(&self) -> Vec<&Promise> {
        self.between().into_iter().flat_map(|b| &b.wrote).filter(|p| !self.promises.hidden(p)).collect()
    }

    pub(super) fn promise_event(&mut self, act: Act, now: f64) -> Effects {
        let mut fx = Effects::new();
        match act {
            Act::Open(key) => fx.extend(self.step_inner(Event::Activate(Item::Thread(key)), now)),
            Act::Clear(key, quote) => {
                if !self.wrote_them().iter().any(|p| p.key == key && p.quote == quote) {
                    return fx;
                }
                self.promises.gone.push((key.clone(), quote.clone()));
                self.promises.writes.push_back(Request::PromiseDone { key: key.clone(), quote: quote.clone(), done: true });
                self.promises.undos += 1;
                let undo = self.promises.undos;
                self.promises.undone.push((undo, key, quote.clone()));
                if self.promises.undone.len() > 32 {
                    self.promises.undone.remove(0);
                }
                self.revs.list += 1;
                // (Without the sentence: whoever puts one away needn't read it once more.)
                self.notice_own = true;
                self.show_notice(NoticeKind::Info, crate::words::NOTE_CLEARED.to_owned(), None, UndoRef::Promise(undo), now, &mut fx);
            }
        }
        fx
    }

    /// Undo: it's on the page again.
    pub(super) fn promise_back(&mut self, undo: u64) {
        let Some(i) = self.promises.undone.iter().position(|(u, ..)| *u == undo) else { return };
        let (_, key, quote) = self.promises.undone.remove(i);
        self.promises.gone.retain(|(k, q)| !(*k == key && *q == quote));
        self.promises.writes.push_back(Request::PromiseDone { key, quote, done: false });
        self.revs.list += 1;
    }

    /// What's still to be told the engine, one at a time.
    pub(super) fn promise_request(&mut self) -> Option<Req> {
        if self.promises.writing {
            return None;
        }
        let w = self.promises.writes.pop_front()?;
        self.promises.writing = true;
        Some(Req::Know(w))
    }

    /// One that couldn't go: told in its turn, when it can.
    pub(super) fn promise_unsent(&mut self, r: Request) {
        self.promises.writing = false;
        self.promises.writes.push_front(r);
    }

    /// The page was read again: what it no longer names needn't be left out, but for what the
    /// engine hasn't been told yet.
    pub(super) fn promises_read(&mut self, wrote: &[Promise]) {
        let p = &mut self.promises;
        let telling = p.writing || !p.writes.is_empty();
        p.gone.retain(|(k, q)| telling || wrote.iter().any(|w| w.key == *k && w.quote == *q));
    }

    pub(super) fn promise_answer(&mut self, r: Request, result: Result<Answer, Fault>, now: f64) -> Effects {
        let mut fx = Effects::new();
        self.promises.writing = false;
        let Request::PromiseDone { key, quote, done } = r else { return fx };
        if matches!(result, Ok(Answer::Know(_))) {
            self.between_stale();
            return fx;
        }
        // It wasn't kept: it's as it was before, and that's said.
        self.promises.gone.retain(|(k, q)| !(*k == key && *q == quote));
        if !done {
            self.promises.gone.push((key, quote));
        }
        self.revs.list += 1;
        let words = if done { crate::words::NOTE_NOT_CLEARED } else { crate::words::NOTE_NOT_BACK };
        self.show_notice(NoticeKind::Failed, words.to_owned(), None, UndoRef::None, now, &mut fx);
        fx
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::Notice;
    use super::*;
    use inbox_api::know::{Between, KnowAnswer};
    use inbox_core::LocalClock;

    const SAID: &str = "I'll send the plans on Friday.";

    fn page() -> Mail {
        let mut m = Mail::new(inbox_core::Settings::default(), LocalClock::new(1_000, 0), &std::collections::HashMap::new());
        let _ = m.step(Event::FindWith("with:ana@x.test ".to_owned()), 1.0);
        let note = |id: &str, quote: &str| Promise { key: Key::new("work", id), message: id.to_owned(), who: "Ana".to_owned(), address: Some("ana@x.test".to_owned()), subject: "Plans".to_owned(), quote: quote.to_owned(), sent_ms: 1, due_day: None, tender: false };
        let b = Between { address: "ana@x.test".to_owned(), name: "Ana".to_owned(), wrote: vec![note("one", SAID), note("two", "I'll ask Bo.")], files: 0, files_capped: false };
        m.between_answer(Ok(Answer::Know(KnowAnswer::Between(b))), 1.0);
        m
    }

    fn shown(m: &Mail) -> Vec<&str> {
        m.wrote_them().iter().map(|p| p.quote.as_str()).collect()
    }

    fn clear(m: &mut Mail, now: f64) {
        let _ = m.step(Event::Promise(Act::Clear(Key::new("work", "one"), SAID.to_owned())), now);
    }

    #[test]
    fn a_cleared_note_goes_at_once_and_z_brings_it_back() {
        let mut m = page();
        assert_eq!(shown(&m), [SAID, "I'll ask Bo."]);
        clear(&mut m, 2.0);
        assert_eq!(shown(&m), ["I'll ask Bo."]);
        assert!(matches!(m.notice(), Notice::Shown { text, subject: None, .. } if text == crate::words::NOTE_CLEARED), "it isn't read out once more: {:?}", m.notice());
        clear(&mut m, 2.5);
        let _ = m.step(Event::Undo, 3.0);
        assert_eq!(shown(&m), [SAID, "I'll ask Bo."]);
    }

    #[test]
    fn its_undo_is_the_one_shown_even_right_after_something_else() {
        let mut m = page();
        m.show_notice(NoticeKind::Labeled, "Labeled Work".to_owned(), None, UndoRef::Label(7), 2.0, &mut Effects::new());
        clear(&mut m, 2.5);
        assert!(matches!(m.notice(), Notice::Shown { undo: UndoRef::Promise(_), .. }), "{:?}", m.notice());
    }

    #[test]
    fn one_that_could_not_be_cleared_is_back() {
        let mut m = page();
        clear(&mut m, 2.0);
        let r = Request::PromiseDone { key: Key::new("work", "one"), quote: SAID.to_owned(), done: true };
        let _ = m.promise_answer(r, Err(Fault::Offline), 3.0);
        assert_eq!(shown(&m), [SAID, "I'll ask Bo."]);
        assert!(matches!(m.notice(), Notice::Shown { text, .. } if text == crate::words::NOTE_NOT_CLEARED), "{:?}", m.notice());
    }
}
