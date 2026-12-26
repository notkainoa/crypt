//! Snippets' acts (parts/snippets.rs): one put in the message, the offer's highlight and
//! Escape, and Settings › Snippets' open one. A child of app.rs, as app/write.rs is.

use inbox_core::Snippet;
use rune::{TextEdit, Tx};

use super::App;
use crate::parts::snippets::{Act, NAME_KEY};

impl App {
    pub(super) fn snippet(&mut self, act: Act, tx: Option<&mut Tx>) {
        let mut all = self.mail.settings().snippets.clone();
        let offered = crate::snippets::offer(&self.composer, &all, &self.composer.snippet_pick);
        match act {
            Act::Insert(n) => {
                if let Some(s) = all.get(n) {
                    crate::snippets::insert(&mut self.composer, s);
                }
                self.composer.snippet_pick = crate::snippets::Pick::default();
            }
            Act::Highlight(by) => {
                if let Some((_, found)) = offered {
                    let n = found.len() as i32;
                    self.composer.snippet_pick.at = (self.composer.snippet_pick.at as i32 + by).rem_euclid(n) as usize;
                }
            }
            Act::Hide => {
                if let Some((t, _)) = offered {
                    self.composer.snippet_pick.hidden = Some(t.start);
                }
            }
            Act::Open(open) => {
                // The one closing goes when nothing was written in it.
                if let Some(was) = Self::drop_empty(&mut all, &mut self.composer.snippets.open) {
                    self.keep_snippets(all.clone());
                    if open.is_some_and(|n| n > was) {
                        return self.snippet(Act::Open(open.map(|n| n - 1)), tx);
                    }
                }
                if let Some(s) = open.and_then(|n| all.get(n)) {
                    self.composer.snippets.name = TextEdit::new(s.name.clone());
                    self.composer.snippets.text = TextEdit::new(s.text.clone());
                    self.composer.snippets.open = open;
                }
            }
            Act::New => {
                Self::drop_empty(&mut all, &mut self.composer.snippets.open);
                all.push(Snippet::default());
                let n = all.len() - 1;
                self.keep_snippets(all);
                self.composer.snippets.name = TextEdit::new("");
                self.composer.snippets.text = TextEdit::new("");
                self.composer.snippets.open = Some(n);
                if let Some(tx) = tx {
                    tx.focus(NAME_KEY.to_owned(), true);
                }
            }
            Act::Remove(n) => {
                if n < all.len() {
                    all.remove(n);
                    self.keep_snippets(all);
                }
                self.composer.snippets.open = None;
            }
            Act::Edited => {
                if let Some(s) = self.composer.snippets.open.and_then(|n| all.get_mut(n)) {
                    s.name = self.composer.snippets.name.text.clone();
                    s.text = self.composer.snippets.text.text.clone();
                    self.keep_snippets(all);
                }
            }
        }
        self.composer.revision += 1;
    }

    /// The list kept, as every setting is.
    fn keep_snippets(&mut self, all: Vec<Snippet>) {
        let fx = self.mail.set_snippets(all);
        self.run(fx, None);
    }

    /// The snippet open in Settings goes when nothing was written in it (closing it, opening
    /// another, or the sheet closing): its index, when it went.
    fn drop_empty(all: &mut Vec<Snippet>, open: &mut Option<usize>) -> Option<usize> {
        let was = open.take()?;
        if all.get(was).is_some_and(|s| s.name.trim().is_empty() && s.text.trim().is_empty()) {
            all.remove(was);
            Some(was)
        } else {
            None
        }
    }

    /// The page, Settings or the window closed, or the app quitting, with a signature or a snippet open: neither is any more (`control` waits
    /// for that). An empty snippet goes, and the list is saved without it.
    pub(crate) fn lists_closed(&mut self) {
        self.composer.signature_open = None;
        self.composer.revision += 1;
        let mut all = self.mail.settings().snippets.clone();
        if Self::drop_empty(&mut all, &mut self.composer.snippets.open).is_some() {
            self.keep_snippets(all);
        }
    }

    /// Scenes: three snippets of the demo's person, with Theo's "Website quote for Brandt Cycles"
    /// open (`compose`: a script presses R and types ";" and a name), or Settings › Snippets with
    /// the second one open.
    pub(crate) fn snippets_scene(&mut self, compose: bool) {
        let sample = |name: &str, text: &str| Snippet { name: name.to_owned(), text: text.to_owned() };
        self.keep_snippets(vec![
            sample("thanks", "Thanks {first name}, that's really helpful. I'll take a look and get back to you this week."),
            sample("decline", "Thanks for thinking of me, {first name}. I can't take this on right now, but please keep me in mind for the next one."),
            sample("intro", "Hi {first name}, good to meet you. Happy to help: what's the best way to get started?"),
        ]);
        if compose {
            self.write_scene("Website quote for Brandt Cycles", false);
        } else {
            self.step(crate::mail::Event::OpenSettingsAt("snippets-heading"));
            self.snippet(Act::Open(Some(1)), None);
        }
    }
}
