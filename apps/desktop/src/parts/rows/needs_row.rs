//! Needs you's rows. One to three conversations is a usual day there, so each has room to say
//! what it wants, why it was picked and by when, with the thing to do about it always in sight
//! (every other list keeps its actions under the hand: `action_pill`).

use inbox_api::Summary;
use inbox_core::Density;
use rune::{El, col, row, text};
use rune_kit::Kit;

use super::column::{self, ROW_TEXT};
use super::{Lead, RowLook, RowState, action_pill, snippet, thread_label};
use crate::host::Host;
use crate::mail::Mail;
use crate::parts::{impostor, why};
use crate::theme::{self, frame as f, ty, weight};

const LINE: f32 = 19.0;
/// What is wanted: a size up from other lists' rows, and like theirs in regular weight, so the
/// sender is the one bold thing in a row and "Due today" the only other.
const WHAT_LINE: f32 = 21.0;
const WHAT: rune::TextStyle = rune::TextStyle::new(14.5, 400.0).lh(20.0);
/// The last line, as tall as the action on it.
const PILL_LINE: f32 = 24.0;
fn fill_inset() -> f32 {
    if super::list_dividers_enabled() { 1.5 } else { 2.0 }
}
/// The least room for the words that still leaves them enough with the action on their line.
const BESIDE: f32 = 560.0;

pub fn row_height(d: Density) -> f32 {
    let by = match d {
        Density::Compact => -6.0,
        Density::Default => 0.0,
        Density::Roomy => 8.0,
    };
    let base = if super::list_dividers_enabled() { 76.0 } else { 82.0 };
    by + base
}

/// How far a row's width moves before it's built again (the list's cache steps, parts/list.rs): what
/// is decided by width holds that much narrower too.
const STEP: f32 = 24.0;

/// What of `said` can be read where only as much of it shows as `fits`: the sentences that are there
/// whole. One that's cut off hasn't been read.
fn readable(said: &str, fits: impl Fn(&str) -> bool) -> String {
    let said = said.trim();
    if fits(said) {
        return said.to_owned();
    }
    let ends = |&(at, c): &(usize, char)| matches!(c, '.' | '!' | '?') && said[at + 1..].starts_with(char::is_whitespace);
    let whole = said.char_indices().filter(ends).map(|(at, _)| &said[..=at]).take_while(|s| fits(s)).last().unwrap_or("");
    format!("{whole} \u{2026}").trim_start().to_owned()
}

/// The last line as one run of words, "Due today · Bill to pay", and where its due date ends.
fn run(due: Option<&why::Due>, words: Option<&str>) -> (String, usize) {
    let said = [due.map(|d| d.words.as_str()), words].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
    (said, due.map_or(0, |d| d.words.len()))
}

/// That line's width, shown whole.
fn wide_of(due: Option<&why::Due>, words: Option<&str>) -> f32 {
    let (said, end) = run(due, words);
    let spans = if due.is_some_and(|d| d.now) { vec![rune::Span::new(0, end).weight(600.0)] } else { Vec::new() };
    rune::text::measure(&said, &spans, ty::META, None).0
}

/// The words a row leads with, and how much of its preview can be read on the last line, after its
/// due date, in `wide` points.
fn shown(mail: &Mail, t: &Summary, wide: f32) -> String {
    match super::lead_of(mail, t, false) {
        Lead::Summary(words) => words.to_owned(),
        Lead::Subject { .. } => {
            let subject = crate::words::subject(&t.facts.subject);
            let due = why::of_row(t, &subject, mail.clock()).and_then(|w| w.due);
            // Clear of the fade at its end.
            format!("{subject} {}", readable(snippet(t), |s| wide_of(due.as_ref(), Some(s)) <= wide - 20.0))
        }
    }
}

/// Why it's here, where the last line has `wide` points beside the action. The row's height is the
/// list's, the same for every row, so a question is quoted only where it's whole on that one line.
/// Quote marks are for a sentence from further into the mail: one it starts with is its preview.
fn why_of(mail: &Mail, t: &Summary, wide: f32) -> Option<why::Why> {
    let mut why = why::of_row(t, &shown(mail, t, wide), mail.clock())?;
    if let Some(asks) = why.words.as_deref().and_then(unquoted) {
        let starts = matches!(super::lead_of(mail, t, false), Lead::Subject { .. }) && snippet(t).trim_start().starts_with(asks);
        if starts || wide_of(why.due.as_ref(), why.words.as_deref()) > wide {
            why.words = None;
        }
    }
    (why.words.is_some() || why.due.is_some()).then_some(why)
}

/// The sentence between a reason's quote marks, when it is one.
fn unquoted(words: &str) -> Option<&str> {
    words.strip_prefix('\u{201c}')?.strip_suffix('\u{201d}')
}

/// What a row says under the sender's line, before any of it is drawn: no sentence twice.
struct Says {
    line: String,
    /// The preview after the subject, on the same line.
    beside: Option<String>,
    /// The last line: when it's due and why it's here, or without a why `instead`.
    why: Option<why::Why>,
    instead: Option<String>,
}

/// `warned`: a warning has the last line. `wide`: that line's room, beside the action.
fn says(mail: &Mail, t: &Summary, warned: bool, wide: f32) -> Says {
    let why = if warned { None } else { why_of(mail, t, wide) };
    let lead = super::lead_of(mail, t, false);
    let summed = matches!(lead, Lead::Summary(_));
    // Under a summary a due date says enough alone.
    let instead = if warned || why.as_ref().is_some_and(|w| w.words.is_some() || summed) { None } else { instead(mail, t) };
    // What the mail says has the last line to itself: its start, or the sentence that asks.
    let quotes = why.as_ref().and_then(|w| w.words.as_deref()).is_some_and(|w| unquoted(w).is_some());
    let (line, beside) = match lead {
        Lead::Summary(words) => (column::clean_preview(super::cap_chars(words, 220)).into_owned(), None),
        Lead::Subject { .. } => {
            let rest = (!quotes && instead.is_none()).then(|| column::clean_preview(super::cap_chars(snippet(t), 140)).into_owned());
            (column::clean_preview(&crate::words::subject(&t.facts.subject)).into_owned(), rest)
        }
    };
    Says { line, beside, why, instead }
}

/// The row's last line: when it's due, then the reason, or `instead`, which fades at its end as any
/// preview does.
fn last_line(k: &Kit, why: Option<&why::Why>, instead: Option<&str>, tail: rune::Color) -> Option<El> {
    let i = theme::ink(k.dark);
    let due = why.and_then(|w| w.due.as_ref());
    let words = why.and_then(|w| w.words.as_deref());
    let (said, end) = run(due, words.or(instead));
    if said.is_empty() {
        return None;
    }
    let mut spans = Vec::new();
    if let Some(d) = due {
        spans.push(if d.now { rune::Span::new(0, end).weight(600.0).color(i.text) } else { rune::Span::new(0, end).color(i.muted) });
        if said.len() > end {
            spans.push(rune::Span::new(end + 1, end + 1 + '\u{b7}'.len_utf8()).color(i.faint));
        }
    }
    let line = text(said).key("last").spans(spans).font(ty::META).color(if words.is_some() { i.muted } else { tail });
    Some(if words.is_none() && instead.is_some() { line.truncate().grow(1.0).shrink().min_w(0.0) } else { line.truncate().shrink().min_w(0.0) })
}

/// The last line of a row with no reason to give, so every row has its three and the list keeps one
/// beat: the subject under a summary that doesn't already say it, and otherwise how the newest
/// message starts.
fn instead(mail: &Mail, t: &Summary) -> Option<String> {
    let subject = crate::words::subject(&t.facts.subject);
    let said = match super::lead_of(mail, t, false) {
        Lead::Summary(words) if super::subject_adds_context(&subject, words) => column::clean_preview(&subject).into_owned(),
        _ => column::clean_preview(super::cap_chars(snippet(t), 220)).into_owned(),
    };
    Some(said).filter(|s| !s.trim().is_empty())
}

pub fn thread_row<S: Host>(k: &Kit, mail: &Mail, t: &Summary, look: RowLook, state: RowState) -> El {
    let i = theme::ink(k.dark);
    let unread = t.facts.unread;
    let tone = super::row_tone(k, unread);
    let height = row_height(look.density);
    let picked = mail.is_picked(&t.key);
    let pane = if f::split() { super::split_row::pane_width() } else { f::width() };
    let room = (pane - super::row_text_x(look.density, true, true) - f::end()).max(0.0);
    // The words are chosen beside the action the row has at rest. Under the pointer a second one
    // joins it only where that cuts no question short.
    let planned = action_pill::plan(mail, t, look, false);
    let calm = planned.clone().in_sight(RowState::Rest).fit(look, room);
    let wide = room - calm.reserve(look) - STEP;
    let warning = impostor::on_row(k, t);
    let Says { line: said, beside: preview, why, instead } = says(mail, t, warning.is_some(), wide);
    let full = planned.in_sight(state).fit(look, room);
    let asks = why.as_ref().filter(|w| w.words.as_deref().and_then(unquoted).is_some());
    let plan = if asks.is_some_and(|w| wide_of(w.due.as_ref(), w.words.as_deref()) > room - full.reserve(look)) { calm } else { full };
    let preview = preview.filter(|_| {
        let said_w = rune::text::measure(&said, &[], WHAT, None).0;
        wide - said_w - 8.0 >= 60.0
    });
    let what = match preview {
        Some(rest) => row()
            .key("line")
            .grow(1.0)
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(text(said.clone()).key("subject").font(WHAT).color(tone.lead_color).help_when_truncated(said).truncate().shrink().min_w(0.0))
            .child(text(rest).key("snippet").font(ROW_TEXT).color(tone.tail_color).truncate().grow(1.0).shrink().min_w(0.0)),
        None => text(said.clone()).key("line").font(WHAT).color(tone.lead_color).help_when_truncated(said).truncate().grow(1.0).shrink().min_w(0.0),
    };
    let word = column::account_word(mail, t, look.marks).map(|w| text(w).key("account-word").font(ty::META).color(tone.meta_color));
    let when = text(column::headed_date(mail, &t.key, t.facts.date)).key("time").font(ty::META).color(tone.time_color);
    let came = mail.came_when_sorted(&t.key);
    let meta = row().key("meta").gap(8.0).center_y().children(word).children(column::marks_with_triage::<S>(k, mail, t, plan.has_sign_in(), true)).children(came.then(|| text(crate::words::MOVED_HERE).key("came").font(ty::META).color(tone.meta_color))).child(when);
    let from = super::split_row::sender(k, t, false, tone);
    let avatar = super::row_avatar(k, mail, t, false, picked, unread, super::avatar_size(look.density, true)).mr(super::avatar_gap(true));
    let pills = action_pill::cluster::<S>(k, t, look, state, &plan);
    let reason = warning.or_else(|| last_line(k, why.as_ref(), instead.as_deref(), tone.tail_color));

    let top = row().key("top").w_full().h(LINE).gap(10.0).center_y().a11y_hidden().child(from).child(meta);
    // What it says has the whole width, and the line under it makes room for the action. With
    // nothing to put there, the action stands beside the words and the row's two lines in its
    // middle: alone on a line of its own it would look like the next row's. In a narrow window the
    // words need the whole line more.
    let (beside, under) = if reason.is_some() || room < BESIDE { (None, pills) } else { (pills, None) };
    let line = row().key("words").w_full().h(if beside.is_some() { PILL_LINE } else { WHAT_LINE }).gap(12.0).center_y().child(row().grow(1.0).min_w(0.0).center_y().a11y_hidden().child(what)).children(beside);
    let bottom = (reason.is_some() || under.is_some()).then(|| {
        row()
            .key("bottom")
            .w_full()
            .h(PILL_LINE)
            .gap(12.0)
            .center_y()
            .child(row().grow(1.0).min_w(0.0).center_y().a11y_hidden().children(reason))
            .children(under)
    });
    let content = row()
        .key("body")
        .w_full()
        .h_full()
        .center_y()
        .child(avatar)
        .child(col().key("text").grow(1.0).min_w(0.0).gap(1.0).child(top).child(line).children(bottom));
    let inset_y = fill_inset();
    let inner = row()
        .key("row")
        .w_full()
        .h(height - 2.0 * inset_y)
        .pl(super::row_left_pad())
        .pr(f::end() - f::inset())
        .radius(theme::depth::row())
        .cursor(rune::Cursor::Pointer)
        .child(content);
    let inner = match state {
        RowState::Rest => inner,
        RowState::Selected => inner.fill(i.selected),
        RowState::Focused => theme::craft::lift(inner, k.dark, i.list_cursor),
    };
    let divider = super::bottom_divider_el(k, look.density, true, true);
    let mut label = thread_label(mail, t, look.marks);
    if t.warning.is_none()
        && let Some(w) = why_of(mail, t, wide)
    {
        label = format!("{label}, {}", why::sentence(&w));
    }
    if came {
        label = format!("{label}, {}", crate::words::MOVED_HERE);
    }
    col()
        .w_full()
        .px(f::inset())
        .py(inset_y)
        .child(inner)
        .children(divider)
        .arrives_whole()
        .transition(crate::shell::turn::row())
        .role("option")
        .label(action_pill::spoken_label(label, &plan))
        .description(super::description_of(mail, t, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_with_no_reason_still_has_its_third_line() {
        let mut settings = inbox_core::Settings::default();
        settings.ai_row_summaries = true;
        let mail = Mail::new(settings, inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new());
        // Under its subject, how the message starts; under a summary, the subject.
        let mut t = super::super::tests::summary_with_treatment(inbox_api::Treatment::Full, None);
        assert_eq!(instead(&mail, &t).as_deref(), Some("Original preview"));
        let told = super::super::tests::summary_with_treatment(inbox_api::Treatment::Full, Some("Alex can take Pip on Sunday"));
        assert_eq!(instead(&mail, &told).as_deref(), Some("Original subject"));
        let same = super::super::tests::summary_with_treatment(inbox_api::Treatment::Full, Some("Alex wrote about the original subject"));
        assert_eq!(instead(&mail, &same).as_deref(), Some("Original preview"), "the subject isn't said twice");
        // An empty mail has none, and nothing is made up for it.
        t.facts.preview = String::new();
        assert_eq!(instead(&mail, &t), None);
    }

    /// Made-up mails that ask something: subject, how it starts, the sentence that asks, and whether
    /// it's due today.
    const ASKING: [(&str, &str, &str, bool); 4] = [
        ("Sunday afternoon", "Mum says she can take Pip on Sunday if we want to go to the cinema. Anything you want to see? If not, we could book lunch.", "Anything you want to see?", false),
        ("Saturday?", "Actually the forecast says rain until ten, so maybe ten instead? I'll text you on Saturday morning either way.", "Actually the forecast says rain until ten, so maybe ten instead?", false),
        ("Q1 planning doc, your section", "Hi Jordan, I've started the doc. Could you fill in the goals and rough sizing by Thursday?", "Could you fill in the goals and rough sizing by Thursday?", true),
        ("Option B sign-off needed by 5 PM", "Agreed. I attached the budget with the quote.", "can you give final sign-off on Option B by 5:00 PM today before we lock tomorrow's board deck?", true),
    ];
    const NOW: i64 = 1_700_000_060_000;

    fn no_ai() -> Mail {
        Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(NOW, 0), &std::collections::HashMap::new())
    }

    fn asking((subject, preview, asks, today): (&str, &str, &str, bool)) -> Summary {
        let mut t = super::super::tests::summary_with_treatment(inbox_api::Treatment::Full, None);
        t.facts.subject = subject.into();
        t.facts.preview = preview.into();
        t.triage = Some(inbox_api::ThreadTriageRow {
            job: inbox_api::AplosJob::Ask,
            section: Some(inbox_api::HomeSection::NeedsYou),
            state: inbox_api::TriageState::Ready,
            decided_by: inbox_api::DecidedBy::Heuristic,
            why: Some("Direct message asking for your input".into()),
            quote: Some(asks.into()),
            due_date_ms: today.then_some(NOW),
            due_date_only: today,
            row_actions: vec![inbox_api::SuggestedAction::new("reply", inbox_api::ActionKind::AiDraftReply, inbox_api::ActionSlot::RowPrimary, "Reply")],
            ..Default::default()
        });
        t
    }

    /// With no summaries, as with AI off: whatever the row's width, no sentence of the mail is in it
    /// twice, and a question that isn't quoted can be read in place or was too long to quote whole.
    #[test]
    fn no_row_says_a_sentence_twice() {
        let mail = no_ai();
        for m in ASKING {
            let (subject, preview, asks, _) = m;
            let t = asking(m);
            let starts = preview.starts_with(asks);
            let mut quoted = 0;
            for wide in (120..=1400).step_by(20) {
                let s = says(&mail, &t, false, wide as f32);
                let due = s.why.as_ref().and_then(|w| w.due.clone());
                let words = s.why.and_then(|w| w.words);
                if words.is_some() {
                    quoted += 1;
                    assert!(!starts, "marks are for a sentence from further in: {words:?}");
                } else if !starts {
                    let read = preview.find(asks).is_some_and(|at| wide_of(due.as_ref(), Some(&preview[..at + asks.len()])) <= wide as f32);
                    let quote = format!("\u{201c}{asks}\u{201d}");
                    assert!(read || wide_of(due.as_ref(), Some(&quote)) > wide as f32, "{wide} pt left out a question that fits: {subject}");
                }
                let all = [Some(s.line), s.beside, words, s.instead].into_iter().flatten().collect::<Vec<_>>().join(" | ");
                for sentence in preview.split_inclusive(['.', '?']).map(str::trim).filter(|s| !s.is_empty()) {
                    assert!(all.matches(sentence).count() <= 1, "{wide} pt says it twice: {all}");
                }
            }
            assert_eq!(quoted > 0, !starts, "{subject}: quoted at {quoted} widths");
        }
    }

    /// As drawn, in every density, at rest and under the pointer: a quoted question is whole on its
    /// one line, and the row is exactly as tall as the list takes every row to be.
    #[test]
    fn a_quoted_question_is_whole_on_its_line_and_every_row_is_as_tall_as_the_list_says() {
        use rune::{Cx, Env, Runtime};
        struct Drawn {
            t: Summary,
            look: RowLook,
            state: RowState,
            width: f32,
        }
        fn view(d: &Drawn, _: &mut Cx<Drawn>) -> El {
            theme::frame::set_split(false);
            theme::frame::set_width(d.width);
            super::super::split_row::set_pane_width(d.width);
            let row = thread_row::<crate::app::App>(&Kit::neutral(false), &no_ai(), &d.t, d.look, d.state);
            col().w_full().child(col().key("whole").w_full().child(row)).child(col().key("after").w_full().h(1.0))
        }
        let mut quotes = 0;
        for density in [Density::Compact, Density::Default, Density::Roomy] {
            let look = RowLook { layout: crate::layout::Layout::Column, density, template: inbox_core::RowTemplate::OneLine, marks: false, headings: true, narrow: false, split: true, needs: true, avatars: true };
            for state in [RowState::Rest, RowState::Focused] {
                for m in ASKING {
                    for width in (320..=1280).step_by(80) {
                        let width = width as f32;
                        let at = format!("{} at {width}, {density:?}, {}", m.0, state == RowState::Rest);
                        let mut rt = Runtime::new(Drawn { t: asking(m), look, state, width }, view, (width, 160.0), Env::new(true, 1.0));
                        rt.frame(0.0);
                        let els = rt.elements();
                        let find = |key: &str| els.iter().find(|e| e.key.as_deref() == Some(key));
                        let tall = find("whole").expect("the row").rect[3];
                        assert!((tall - row_height(density)).abs() < 0.01, "{tall} tall, not {}: {at}", row_height(density));
                        let (row, bottom) = (find("row").expect("its fill").rect, find("bottom").expect("its last line").rect);
                        assert!(bottom[1] + bottom[3] <= row[1] + row[3] + 0.01, "the last line hangs out: {at}");
                        let last = find("last").expect("the last line's words");
                        let said = last.text.clone().unwrap_or_default();
                        if let Some(open) = said.find('\u{201c}') {
                            quotes += 1;
                            assert!(said.ends_with('\u{201d}'), "{said}: {at}");
                            let bold = if said.starts_with("Due today") { vec![rune::Span::new(0, "Due today".len()).weight(600.0)] } else { Vec::new() };
                            let whole = rune::text::measure(&said, &bold, ty::META, None).0;
                            assert!(open == 0 || !bold.is_empty());
                            assert!(last.rect[2] + 0.5 >= whole, "{} of {whole} wide, so {said} is cut: {at}", last.rect[2]);
                        }
                    }
                }
            }
        }
        assert!(quotes > 0, "some were quoted");
    }

    #[test]
    fn a_question_cut_off_on_the_last_line_hasnt_been_read() {
        let said = "Mum can take Pip on Sunday. Anything you want to see?";
        assert_eq!(readable(said, |s| s.chars().count() <= 200), said);
        assert_eq!(readable(said, |s| s.chars().count() <= 40), "Mum can take Pip on Sunday. \u{2026}");
        assert_eq!(readable(said, |s| s.chars().count() <= 10), "\u{2026}");
        assert_eq!(readable("Caf\u{e9} at 9? \u{c7}a va? Tell me", |s| s.chars().count() <= 12), "Caf\u{e9} at 9? \u{2026}");
        assert_eq!(readable("", |s| s.chars().count() <= 10), "");
    }
}
