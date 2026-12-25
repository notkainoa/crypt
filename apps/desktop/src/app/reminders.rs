//! Reminders between the app and the engine: when each conversation waiting in Reminders comes
//! back, asked again whenever the mail changes, so its row can say it.
use super::*;

impl App {
    /// The engine's waiting reminders (one ask at a time).
    pub(super) fn ask_snoozes(&mut self) {
        if self.pending.values().any(|p| matches!(p, Pending::Snoozes)) {
            return;
        }
        let _asked = self.submit(Command::Snoozes(None), Pending::Snoozes);
    }

    pub(super) fn snoozes_answer(&mut self, result: Result<Answer, Fault>) {
        if let Ok(Answer::Snoozes(all)) = result {
            self.mail.set_snoozes(all);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::questions::Ran;
    use super::*;
    use crate::mail::Item;

    const CANT: &str = "A reminder can't be set on this conversation from here.";

    /// The window's keys, and the first mail of the inbox under them.
    fn on_a_mail(name: &str) -> (Ran, Item) {
        let mut ran = Ran::new(name);
        ran.rt.on_key = Some(on_key);
        let mail = rows(&ran).into_iter().find(|i| matches!(i, Item::Thread(_))).expect("mail");
        ran.send(Event::Point(mail.clone()));
        (ran, mail)
    }

    /// One letter and the frame that hears it, a tenth of a second after the last.
    fn letter(ran: &mut Ran, c: char) {
        ran.rt.key(KeyEvent { key: rune::Key::Text(c.to_string()), mods: rune::Mods::default() });
        ran.beat();
    }

    fn rows(ran: &Ran) -> Vec<Item> {
        ran.rt.state.mail.list().items()
    }

    fn said(ran: &Ran) -> &str {
        match ran.rt.state.mail.notice() {
            crate::mail::Notice::Shown { text, .. } => text,
            crate::mail::Notice::None => "",
        }
    }

    /// B was a second key for a reminder until the Crypt shortcuts went. Pressed from habit, it says
    /// which key it is now, and "evening" typed after it doesn't mark the mail done with its E.
    #[test]
    fn b_names_the_key_for_a_reminder_and_the_word_after_it_goes_nowhere() {
        let (mut ran, mail) = on_a_mail("remind-by");
        ran.rt.state.mail.as_if_filing(true);
        let before = rows(&ran);
        letter(&mut ran, 'b');
        assert_eq!(said(&ran), "Press H to set a reminder.");
        for c in "evening".chars() {
            letter(&mut ran, c);
        }
        assert_eq!(rows(&ran), before, "nothing done");
        assert_eq!(said(&ran), "Press H to set a reminder.", "nor anything else said");
        // A second later E is E again.
        for _ in 0..10 {
            ran.beat();
        }
        letter(&mut ran, 'e');
        assert!(!rows(&ran).contains(&mail), "marked done");
    }

    /// H isn't named where it couldn't set one either.
    #[test]
    fn b_says_so_where_no_reminder_can_be_set() {
        let (mut ran, _) = on_a_mail("remind-by-cant");
        ran.rt.state.mail.as_if_filing(false);
        letter(&mut ran, 'b');
        assert_eq!(said(&ran), CANT);
    }

    /// The same for picked mail, which the command menu offers a reminder wherever it is.
    #[test]
    fn b_with_mail_picked_names_the_key_only_if_some_of_it_can_have_one() {
        for (can, says) in [(true, "Press H to set a reminder."), (false, CANT)] {
            let (mut ran, _) = on_a_mail("remind-by-picked");
            ran.send(Event::TogglePick);
            assert!(ran.rt.state.mail.picking());
            ran.rt.state.mail.as_if_filing(can);
            letter(&mut ran, 'b');
            assert_eq!(said(&ran), says, "can: {can}");
        }
    }

    /// Made-up mail can't have one by either key.
    #[test]
    fn b_on_made_up_mail_says_that_it_is_made_up() {
        let (mut ran, _) = on_a_mail("remind-by-demo");
        letter(&mut ran, 'b');
        assert_eq!(said(&ran), crate::words::DEMO_REMINDER);
    }
}
