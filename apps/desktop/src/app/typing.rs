//! Words typed while no field has the keys: every letter is a command, and "hello sam" files mail.
//! Speed can't tell a typist from someone who works by keys; the order of the keys can. Working by
//! keys, one repeats, or moves and acts; typing, the letters keep changing. Nothing is taken back
//! here: once the keys rest, one notice says what they changed and offers all of it back.
use super::*;

/// Keys this close together are one run.
const RUN: f64 = 0.35;
/// After a mail was sent off, a different key this soon can't be about the next one: nobody has read
/// it yet.
const UNREAD: f64 = 0.25;
/// This many different keys with no move among them.
const KINDS: usize = 4;
/// The keys rest: the run is over.
const REST: f64 = 0.6;

/// What a key is to someone working by keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Key {
    /// On to another row, a place, Undo, the search: between two things done.
    Move,
    /// Sends the mail away: done, deleted, spam, out of Needs you.
    Away,
    /// Any other command.
    Act,
    /// Nothing here has this key.
    Dead,
}

/// The keys pressed one after another, no longer than `RUN` apart.
#[derive(Default)]
pub(super) struct Run {
    at: f64,
    keys: Vec<char>,
    /// The different keys since the last move.
    kinds: Vec<char>,
    last: Option<(char, Key)>,
    /// How many changes there had been when it began.
    made: u64,
    typing: bool,
}

impl Run {
    /// Another key, at `now`, with `made` changes so far. Whether the run reads as typing by now.
    pub(super) fn heard(&mut self, c: char, key: Key, now: f64, made: u64) -> bool {
        let gap = now - self.at;
        if self.keys.is_empty() || gap > RUN {
            *self = Run { made, ..Run::default() };
        }
        let c = c.to_ascii_lowercase();
        let sent_off = matches!(self.last, Some((l, Key::Away)) if l != c) && gap <= UNREAD;
        self.typing |= match key {
            Key::Move => false,
            Key::Dead => self.keys.len() >= 2,
            // (One already in the run belongs to a pattern: star and done, star and done.)
            Key::Act | Key::Away => (sent_off && !self.keys.contains(&c)) || self.kinds.iter().filter(|k| **k != c).count() + 1 >= KINDS,
        };
        if key == Key::Move {
            self.kinds.clear();
        } else if key != Key::Dead && !self.kinds.contains(&c) {
            self.kinds.push(c);
        }
        self.keys.push(c);
        self.last = Some((c, key));
        self.at = now;
        self.typing
    }
}

impl App {
    /// A key that no field had: part of a run, perhaps of words. Whatever it is, it still does what
    /// it does.
    pub(super) fn key_heard(&mut self, ev: &KeyEvent, key: Option<inbox_core::Hotkey>, tx: &mut Tx) {
        let Some(c) = typed(ev).and_then(|t| t.chars().next()).filter(|_| !ev.mods.alt) else { return };
        let event = key.and_then(|k| self.mail.event_for_key(k));
        let kind = if self.mail.going() || matches!(c, 'g' | 'G' | '/' | '?') {
            Key::Move
        } else {
            match event {
                Some(Event::Archive | Event::Delete | Event::Spam(true) | Event::NotNeeded(_) | Event::Sender(_, crate::mail::fold::Act::Done | crate::mail::fold::Act::Delete)) => Key::Away,
                Some(Event::Undo | Event::Redo | Event::Move(_) | Event::MessageStep(_) | Event::StepTab(_)) => Key::Move,
                Some(_) => Key::Act,
                // A command that can't run just here.
                None if key.is_some_and(crate::mail::commands::is_letter_command) => Key::Act,
                None => Key::Dead,
            }
        };
        let now = tx.clock();
        if self.typed_run.heard(c, kind, now, self.mail.changes_made()) {
            tx.wake_at(now + REST);
        }
    }

    /// The keys have rested after a run that read as words: what it changed, said once, with all of it
    /// to take back.
    pub(super) fn tend_typed(&mut self, now: f64) {
        if !self.typed_run.typing || now - self.typed_run.at < REST {
            return;
        }
        let run = std::mem::take(&mut self.typed_run);
        let changes = self.mail.changes_since(run.made);
        if changes.is_empty() {
            return;
        }
        let text = crate::words::typed_words(&changes);
        // Not Info: that kind waits behind what's up, which here is the last "Marked done".
        let fx = self.mail.compose_notice(NoticeKind::Moved, text, None, UndoRef::Run(changes.len()), crate::mail::TYPED_SECS, now);
        self.run(fx, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys as they come from the start (keybindings.rs), for the rule alone.
    fn kind(c: char) -> Key {
        match c {
            'j' | 'k' | 'g' | 'z' | '/' | '?' => Key::Move,
            'e' | '-' | '#' | '!' => Key::Away,
            'u' | 's' | 'p' | 'w' | 'x' | 'c' | 'r' | 'a' | 'f' | 'h' | 'b' | 'l' | 'v' | 'o' => Key::Act,
            _ => Key::Dead,
        }
    }

    /// Whether these keys, `gap` apart, read as words before one of them opens a field (which has the
    /// keys from there on), and whether they had sent a mail away by then.
    fn read(keys: &str, gap: f64) -> (bool, bool) {
        let (mut run, mut now, mut sent) = (Run::default(), 1.0, false);
        for c in keys.chars() {
            now += gap;
            if run.heard(c, kind(c), now, 0) {
                return (true, sent);
            }
            if matches!(c, 'c' | 'r' | 'a' | 'f' | 'h' | 'b' | 'l' | 'v' | '/') {
                break;
            }
            sent |= kind(c) == Key::Away;
        }
        (false, sent)
    }

    #[test]
    fn words_that_send_mail_away_are_told_from_keys() {
        for words in ["see you there", "yes that works for me", "sent it yesterday", "we need more paper", "espresso machine", "eastern standard time", "speak soon", "use the new logo", "super, thank you", "dentist", "weekend plans"] {
            let (typing, sent) = read(words, 0.15);
            assert!(typing || !sent, "{words}: sent a mail away unnoticed");
        }
    }

    #[test]
    fn quick_hands_are_left_alone() {
        for keys in ["eeeee", "jjjje", "jejeje", "jjsje", "sese", "uje", "jxjxjxe", "xjxjxje", "se", "sue", "swe", "spe", "eejse", "ezez", "x-", "#j#", "gijje", "jpjpj", "!j!", "uue"] {
            for gap in [0.09, 0.15, 0.24, 0.32] {
                assert!(!read(keys, gap).0, "{keys} at {gap}");
            }
        }
    }

    fn typed_in(ran: &mut super::super::questions::Ran, words: &str) {
        for c in words.chars() {
            ran.rt.key(KeyEvent { key: rune::Key::Text(c.to_string()), mods: rune::Mods::default() });
            ran.beat();
        }
    }

    /// "see it" over the list: what it did stays done, one notice says it, and one press takes all of
    /// it back. Three quick E's are three decisions: their own notices, and nothing about typing.
    #[test]
    fn typed_words_are_told_and_taken_back_at_once() {
        use crate::mail::Item;
        let first = |ran: &super::super::questions::Ran| ran.rt.state.mail.list().items().iter().filter_map(|i| if let Item::Thread(k) = i { Some(k.clone()) } else { None }).take(2).collect::<Vec<_>>();
        let run = |ran: &super::super::questions::Ran| matches!(ran.rt.state.mail.notice(), Notice::Shown { undo: UndoRef::Run(_), .. });

        let mut ran = super::super::questions::Ran::new("typed-words");
        // The window's own keys, as main gives them to it.
        ran.rt.on_key = Some(on_key);
        let down = |ran: &mut super::super::questions::Ran| {
            ran.rt.key(KeyEvent { key: rune::Key::Down, mods: rune::Mods::default() });
            ran.wait(1.0);
        };
        down(&mut ran);
        let rows = first(&ran);
        typed_in(&mut ran, "see it");
        ran.wait(1.0);
        assert!(rows.iter().all(|k| !first(&ran).contains(k)), "both are done, as the keys say");
        assert!(run(&ran), "{:?}", ran.rt.state.mail.notice());
        // It waits for someone to be there, however long that takes.
        ran.wait(20.0);
        assert!(run(&ran), "{:?}", ran.rt.state.mail.notice());
        ran.press("undo-all");
        ran.frames();
        assert_eq!(first(&ran), rows, "all of it is back");
        assert!(!run(&ran));

        let mut ran = super::super::questions::Ran::new("typed-keys");
        // The window's own keys, as main gives them to it.
        ran.rt.on_key = Some(on_key);
        down(&mut ran);
        typed_in(&mut ran, "eee");
        ran.wait(1.0);
        assert!(!run(&ran), "{:?}", ran.rt.state.mail.notice());
    }

    #[test]
    fn keys_apart_are_no_run() {
        let mut run = Run::default();
        for (n, c) in "send it".chars().enumerate() {
            assert!(!run.heard(c, kind(c), 1.0 + n as f64 * 0.5, 0), "{c}");
        }
    }
}
