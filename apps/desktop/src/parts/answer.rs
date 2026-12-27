//! The command menu's answer to a question asked of the mail: a sentence or two under "Answer",
//! over the conversations it comes from (the menu's own rows): the model's words, or what Aplos has
//! recognised in them. With neither, the rows are the emails that may have it. While the model writes, quiet lines
//! hold the sentence's place, so the rows under it barely move when it lands.

use rune::{El, col, el, row, text};
use inbox_api::know::Asked;
use rune_kit::Kit;

use crate::mail::Mail;
use crate::mail::know::Shown;
use crate::theme::{self, ty};

/// Nothing is found for the question.
const NOTHING: &str = "Nothing in your mail answers that.";
/// Emails are found, and nothing of them is known to answer it.
const MAYBE: &str = "These emails may have it.";
/// The answer's line height (the rows' type, 14.5/20): the quiet lines are two of them.
const LINE: f32 = 20.0;
/// The mail couldn't be read for it.
const FAILED: &str = "Aplos Mail couldn't look through your mail just now. Try again in a moment.";

/// The answer to the menu's words, when they were asked.
pub fn block(k: &Kit, mail: &Mail) -> Option<El> {
    let shown = mail.answer_shown()?;
    let i = theme::ink(k.dark);
    let words = |s: String, color| text(s).key("answer-text").font(ty::ROW).color(color).w_full().min_w(0.0).wrap().max_lines(8);
    let (body, label) = match shown {
        Shown::Failed => (words(FAILED.to_owned(), i.muted), FAILED.to_owned()),
        Shown::Answer(_, true) => {
            let bar = |w: f32| row().w_full().h(LINE).center_y().child(el().w_frac(w).h((LINE * 0.36_f32).round()).radius(4.0).fill(i.tray));
            (col().key("answer-writing").w_full().child(bar(1.0)).child(bar(0.62)), "Writing the answer".to_owned())
        }
        Shown::Answer(a, false) => {
            let (said, quiet) = said(a);
            let body = words(said.clone(), if quiet { i.muted } else { i.text });
            // Where quiet lines held its place, it keeps at least their room: the rows under it
            // don't move up when a short sentence lands.
            (if a.can_write { body.min_h(2.0 * LINE) } else { body }, said)
        }
    };
    Some(col().key("answer").role("status").label(label).w_full().px(16.0).pt(2.0).pb(10.0).child(body.a11y_hidden()))
}

/// The words over the emails, and whether they are quiet: no answer.
fn said(a: &Asked) -> (String, bool) {
    match &a.answer {
        Some(t) if a.written || a.known => (t.clone(), false),
        // An older service's: a sentence of the mail.
        Some(t) => (format!("“{t}”"), false),
        None if a.sources.is_empty() => (NOTHING.to_owned(), true),
        None => ([Some(MAYBE), a.no_ai.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" "), true),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(json: serde_json::Value) -> (String, bool) {
        let mut a = serde_json::json!({"question": "When is lunch?", "sources": [], "answer": null, "cites": [], "written": false, "can_write": false});
        a.as_object_mut().expect("an answer").extend(json.as_object().expect("fields").clone());
        said(&serde_json::from_value(a).expect("read"))
    }

    #[test]
    fn a_fact_is_said_and_emails_are_only_offered() {
        let source = serde_json::to_value(inbox_api::know::Source { row: crate::parts::signin::tests::code_summary("b", "Kestrel", "705218", 0, true), message: "m".into(), from: "Robin".into(), date_ms: 0, passage: "Lunch.".into() }).expect("written");
        assert_eq!(asked(serde_json::json!({"answer": "Harbor Electric: a bill for $84.20.", "known": true})), ("Harbor Electric: a bill for $84.20.".into(), false));
        assert_eq!(asked(serde_json::json!({"sources": [source], "no_ai": "No AI is on to read them."})), ("These emails may have it. No AI is on to read them.".into(), true));
        assert_eq!(asked(serde_json::json!({"sources": [source]})), (MAYBE.into(), true), "an AI could be asked");
        assert_eq!(asked(serde_json::json!({})), (NOTHING.into(), true));
        // A service from before says neither: its answer is the mail's own sentence.
        assert_eq!(asked(serde_json::json!({"answer": "Lunch is at noon."})), ("“Lunch is at noon.”".into(), false));
    }
}
