//! The command menu's answer to a question asked of the mail: a sentence or two under "Answer",
//! over the conversations it comes from (the menu's own rows). The model's words show as they are;
//! the mail's own sentence shows in quotes, as the mail's. While the model writes, quiet lines
//! hold the sentence's place, so the rows under it barely move when it lands.

use rune::{El, col, el, row, text};
use rune_kit::Kit;

use crate::mail::Mail;
use crate::mail::know::Shown;
use crate::theme::{self, ty};

/// Nothing found answers the question.
const NOTHING: &str = "Nothing in your mail answers that.";
/// The answer's line height (the rows' type, 14.5/20): the quiet lines are two of them.
const LINE: f32 = 20.0;
/// The mail couldn't be read for it.
const FAILED: &str = "Aplos Mail couldn't look through your mail just now. Try again in a moment.";

/// The answer to the menu's words, when they were asked.
pub fn block(k: &Kit, mail: &Mail) -> Option<El> {
    let shown = mail.answer_shown()?;
    let i = theme::ink(k.dark);
    let words = |s: String, color| text(s).key("answer-text").font(ty::ROW).color(color).w_full().min_w(0.0).wrap().max_lines(5);
    let (body, label) = match shown {
        Shown::Failed => (words(FAILED.to_owned(), i.muted), FAILED.to_owned()),
        Shown::Answer(_, true) => {
            let bar = |w: f32| row().w_full().h(LINE).center_y().child(el().w_frac(w).h((LINE * 0.36_f32).round()).radius(4.0).fill(i.tray));
            (col().key("answer-writing").w_full().child(bar(1.0)).child(bar(0.62)), "Writing the answer".to_owned())
        }
        Shown::Answer(a, false) => {
            let (body, label) = match &a.answer {
                Some(t) if a.written => (words(t.clone(), i.text), t.clone()),
                Some(t) => {
                    let quoted = format!("“{t}”");
                    (words(quoted.clone(), i.text), quoted)
                }
                None => (words(NOTHING.to_owned(), i.muted), NOTHING.to_owned()),
            };
            // Where quiet lines held its place, it keeps at least their room: the rows under it
            // don't move up when a short sentence lands.
            (if a.can_write { body.min_h(2.0 * LINE) } else { body }, label)
        }
    };
    Some(col().key("answer").role("status").label(label).w_full().px(12.0).pt(2.0).pb(10.0).child(body.a11y_hidden()))
}

/// While the model reads a search that found nothing: one quiet line where its reading will be
/// offered, under the field.
pub fn reading_search(k: &Kit, mail: &Mail) -> Option<El> {
    if !mail.interpreting_search() {
        return None;
    }
    let i = theme::ink(k.dark);
    Some(
        row()
            .key("find-reading")
            .role("status")
            .label("Reading the search")
            .w_full()
            .h(32.0)
            .pl(crate::theme::frame::text_x())
            .pr(f32::max(crate::theme::frame::end(), 12.0))
            .center_y()
            .child(el().w_frac(0.42).h(7.0).radius(4.0).fill(i.tray).a11y_hidden()),
    )
}
