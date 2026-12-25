//! Why a conversation is in Needs you, in a few plain words: on its row and over it in the
//! reader. The words come from what the engine decided (its action, its rule, its `why`), never
//! from a guess made here, and the deadline from the date it read. A conversation with nothing
//! true to say says nothing.

use inbox_api::{ActionKind, DecidedBy, HomeSection, LocalClock, Summary, ThreadTriageRow};
use inbox_core::time::DAY_MS;

/// The longest reason a row says; a longer one is the engine's sentence, kept for the reader.
const ROW_MAX: usize = 44;

/// A row's reason, and its deadline apart from it so it can stand out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Why {
    pub words: Option<String>,
    pub due: Option<Due>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Due {
    /// "Due today", "Due Friday"; of an invitation, when it is ("Tomorrow, 2:00 PM").
    pub words: String,
    /// Today or behind: the one that's set stronger.
    pub now: bool,
    /// Behind the person's own day, by the date the engine read.
    pub past: bool,
}

/// The engine's stock reasons, as a person would say them.
const PLAIN: &[(&str, &str)] = &[
    ("Calendar invitation awaiting your RSVP", "Invitation to answer"),
    ("Security alert on your account", "Security alert"),
    ("Delivery issue needs action", "Delivery problem"),
    ("Unpaid bill or invoice with amount due", "Bill to pay"),
    ("Review or approval requested", "Asks for your review"),
    ("Direct message asking for your input", "Asks you something"),
    ("Automated message kept visible pending review", "Not sure, so kept here"),
    // True of a bill, a reminder and a letter about one alike.
    ("Says you owe a payment", "About a payment"),
];

/// Reasons that are only the engine's guess at what is asked. Under a funeral's hour, a hearing or a pet's
/// ashes the wrong one hurts, so none of them is ever said; the mail stands where they put it all the same.
/// (An invitation's own buttons say what it is.)
const UNSAID: &[&str] = &["Needs a look", "Asks you to settle a time", "Asks you to pay something", "Asks you to send something in", "Invitation to answer"];

/// What of a reason may be said. A date that has passed is as often misread as missed, so nobody is told they
/// are late.
fn sure(mut why: Why) -> Why {
    why.words = why.words.filter(|w| !UNSAID.contains(&w.as_str()));
    why.due = why.due.filter(|d| !d.past);
    why
}

/// The engine's reason as it may be shown elsewhere.
pub fn may_say(reason: &str) -> Option<&str> {
    Some(PLAIN.iter().find(|(stock, _)| *stock == reason).map_or(reason, |(_, plain)| *plain)).filter(|w| !UNSAID.contains(w))
}

/// Why `s` is here, for its row, which `shown` is the words of. None outside Needs you and before
/// the engine has decided.
pub fn of_row(s: &Summary, shown: &str, clock: &LocalClock) -> Option<Why> {
    if s.impostor.is_some() {
        return None;
    }
    let row = s.triage.as_ref()?;
    let mut why = of(row, &crate::parts::rows::who(s).0, clock)?;
    // What is asked, in the sender's own words, says more than any name for it: that wins wherever
    // the reason is only what kind of thing they ask. (A bill, an alert or a parcel stays one.)
    if let Some(kind) = why.words.as_deref().filter(|w| w.starts_with("Asks ")) {
        // The sentence the engine found in the whole mail; without one, a question near its start.
        let asked = row.quote.as_deref().map(str::trim).filter(|q| !q.is_empty() && !same_words(q, &s.facts.subject)).map(str::to_owned);
        why.words = match asked.or_else(|| question(&s.facts.preview)) {
            // Not beside words that are a question themselves, or where it can be read already.
            Some(q) if shown.trim_end().ends_with('?') || read_already(&q, shown) => None,
            // That something is asked, said on every row, says nothing.
            q => q.and_then(|q| on_its_own(&q)).map(|q| format!("\u{201c}{q}\u{201d}")).or_else(|| Some(kind.to_owned()).filter(|k| !ASKS.contains(&k.as_str()))),
        };
    }
    // Words that already say what kind of thing it is aren't said again.
    if why.words.as_deref().is_some_and(|w| told(w, shown)) {
        why.words = None;
    }
    let why = sure(why);
    (why.words.is_some() || why.due.is_some()).then_some(why)
}

/// Whether a sentence is only the subject again, whatever its case, marks or "Re:".
fn same_words(said: &str, subject: &str) -> bool {
    let words = |t: &str| t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    words(said) == words(crate::parts::rows::strip_re_fwd(subject.trim()))
}

/// `q` as it can stand alone: part of a longer sentence starts with a word that only joins it to the
/// rest ("and let me know what the helpline says"). None where it still wouldn't be a sentence, or
/// asks the reader for nothing: a complaint put as a question ("Why is it always me?"), or something
/// only told ("I just needed someone to tell me"). In doubt there's none: the subject and the mail's
/// first words stand there already.
fn on_its_own(q: &str) -> Option<String> {
    // The engine keeps no more of a sentence than this: one as long was cut, maybe in a word.
    const CUT: usize = 200;
    if q.chars().count() >= CUT {
        return None;
    }
    const JOINS: &[&str] = &["and", "but", "so", "or", "then", "und", "aber", "et", "mais", "y", "pero"];
    const HANGS: &[&str] = &["whether", "that", "which", "because", "ob", "dass"];
    let (mut rest, mut part) = (q.trim(), q.trim().starts_with(char::is_lowercase));
    while let Some((first, after)) = rest.split_once(' ') {
        // "(3)", of a list whose start isn't shown.
        let number = first.starts_with('(') && first.ends_with(')') && first.len() <= 4 && first.contains(|c: char| c.is_ascii_digit());
        if !number && !JOINS.contains(&first.trim_end_matches(',')) {
            break;
        }
        (rest, part) = (after.trim_start(), true);
    }
    let low = rest.to_lowercase();
    let mut words = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let first = words.next()?;
    if part && HANGS.contains(&first) || first == "why" && words.any(|w| matches!(w, "always" | "never" | "ever")) || !asks_reader(rest) {
        return None;
    }
    // (A name such as "iPhone" stays as it's written.)
    let plain = rest.split_whitespace().next().is_some_and(|w| !w.contains(char::is_uppercase));
    let mut letters = rest.chars();
    letters.next().map(|c| if part && plain { c.to_uppercase().chain(letters).collect() } else { rest.to_owned() })
}

/// Whether a sentence asks something of whoever reads it: a question, or it speaks to them, says what
/// the sender needs, or starts with what to do.
fn asks_reader(said: &str) -> bool {
    const TO_YOU: &[&str] = &["you", "your", "yours", "please", "du", "dir", "dich", "dein", "deine", "sie", "ihnen", "ihr", "ihre", "bitte", "vous", "votre", "vos", "tu", "te", "ton", "ta", "usted", "su", "tus", "favor"];
    const DO: &[&str] = &["let", "send", "call", "reply", "bring", "pick", "check", "confirm", "sign", "pay", "get", "tell", "drop", "come", "ring", "text", "fill", "look", "review", "add", "give", "take", "make", "book", "choose", "remember", "write"];
    let low = said.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    said.trim_end().ends_with(['?', '\u{ff1f}']) || words.first().is_some_and(|w| DO.contains(w)) || words.iter().any(|w| TO_YOU.contains(w)) || words.windows(2).any(|w| matches!(w, ["i" | "we", "need"]))
}

/// Whether most of `q` stands at the end of what's `shown`, or all of it anywhere there.
fn read_already(q: &str, shown: &str) -> bool {
    let half = q.chars().count().div_ceil(2);
    let start = |at: usize| Some(q[..at].trim_end()).filter(|p| p.chars().count() >= half);
    shown.contains(q) || q.char_indices().filter_map(|(at, _)| start(at)).any(|p| shown.trim_end().ends_with(p))
}

/// Reasons that only say there is a question.
const ASKS: &[&str] = &["Asks you something", "Asks you to do or answer something"];

/// The first real question at a mail's start, in its own words: not one that's only polite, nor
/// one too long to read at a glance.
fn question(preview: &str) -> Option<String> {
    const POLITE: &[&str] = &["how are you", "how have you been", "how's it going", "how is it going", "how are things", "are you around", "what's up", "are you there"];
    let mut start = 0;
    for (at, c) in preview.char_indices() {
        let end = at + c.len_utf8();
        // A dot in an address or a number ends nothing, nor does a question mark in a link.
        if !matches!(c, '.' | '!' | '?' | '\n' | '\u{2026}') || preview[end..].chars().next().is_some_and(|n| !n.is_whitespace()) {
            continue;
        }
        let said = preview[start..end].trim();
        start = end;
        let low = said.to_lowercase().replace('\u{2019}', "'");
        if c == '?' && (8..=90).contains(&said.chars().count()) && !said.contains("://") && !POLITE.iter().any(|p| low.contains(p)) {
            return Some(said.to_owned());
        }
    }
    None
}

/// What the opened mail says of `why`, under its subject. Not that something is asked, which says
/// nothing over the mail that asks it; nor the bill and its date again when `bill_below`, the mail's
/// own card or summary, gives both. That it's due today the card doesn't say: that stays.
pub fn over_mail(why: Why, bill_below: bool) -> Option<String> {
    const BILL: &[&str] = &["Bill to pay", "About a payment"];
    let mut why = sure(why);
    let is = |why: &Why, of: &[&str]| why.words.as_deref().is_some_and(|w| of.contains(&w));
    if bill_below && (why.words.is_none() || is(&why, BILL)) {
        why = Why { words: None, due: why.due.filter(|d| d.now) };
    }
    if is(&why, ASKS) {
        why.words = None;
    }
    Some(sentence(&why)).filter(|s| !s.is_empty())
}

/// Whether a row's summary already gives the reason.
fn told(words: &str, summary: &str) -> bool {
    let summary = summary.to_lowercase();
    let says: &[&str] = match words {
        "Bill to pay" => &["invoice", "bill", "unpaid", "payment"],
        "Invitation to answer" => &["invited you", "invitation", "invites you"],
        "Asks for your approval" | "Asks for your approval or signature" => &["sign-off", "sign off", "approve", "approval", "to sign", "signature"],
        "About a payment" => &["invoice", "bill", "unpaid", "payment", "owe"],
        "Asks you to settle a time" => &["what time", "which time", "a time", "reschedule"],
        "Asks for your review" => &["review"],
        "Needs your signature" => &["sign"],
        "Asks you something" | "Asks you to do or answer something" => &["asks", "needs", "wants", "?"],
        _ => return false,
    };
    says.iter().any(|w| summary.contains(w))
}

/// Why a conversation from `sender` is in Needs you.
pub fn of(row: &ThreadTriageRow, sender: &str, clock: &LocalClock) -> Option<Why> {
    if row.section != Some(HomeSection::NeedsYou) || !row.state.places() {
        return None;
    }
    // The date was for the reply, and that has gone. The row stands where it did until it's off the
    // screen, so it says what happened to it, whoever put it there.
    if row.replied() {
        return Some(Why { words: Some(inbox_api::REPLIED.to_owned()), due: None });
    }
    let event = row.invite_answered() || row.row_actions.iter().any(|a| a.kind.answered().is_some());
    let due = row.due_date_ms.map(|ms| due(ms, row.due_date_only, event, clock));
    let mut words = words(row, sender, due.is_some());
    // An invitation says when it is: there's no time to settle, only an answer to give.
    if event && !row.invite_answered() && row.decided_by != DecidedBy::User && words.as_deref().is_some_and(|w| w.starts_with("Asks ")) {
        words = Some("Invitation to answer".to_owned());
    }
    // So nobody pays twice, nor takes a bill for paid.
    if let Some(at) = row.row_actions.iter().find_map(|a| a.opened_ms) {
        words = Some(format!("Payment page opened {}", clock.list_date(at)));
    }
    (words.is_some() || due.is_some()).then_some(Why { words, due })
}

/// `dated`: the deadline is said beside it, so a reason that says it again gives way.
fn words(row: &ThreadTriageRow, sender: &str, dated: bool) -> Option<String> {
    let why = row.why.as_deref().map(str::trim).filter(|w| !w.is_empty());
    // Done, wherever it stands and whoever put it there.
    if row.invite_answered() {
        return why.map(str::to_owned);
    }
    if row.decided_by == DecidedBy::User {
        // A rule of theirs says so in the engine's words; anything else is a move of this one.
        let rule = why.is_some_and(|w| w.starts_with("Matched remembered rule"));
        return Some(match (rule, sender.trim()) {
            (true, "") => "You always keep these here".to_owned(),
            (true, who) => format!("You always keep {who} here"),
            (false, _) => "You moved it here".to_owned(),
        });
    }
    if let Some((_, plain)) = why.and_then(|w| PLAIN.iter().find(|(stock, _)| *stock == w)) {
        return Some((*plain).to_owned());
    }
    // A short reason of its own says more than the kind of thing it is.
    let repeats = |w: &str| dated && w.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "due" | "deadline" | "overdue"));
    if let Some(w) = why.filter(|w| w.chars().count() <= ROW_MAX && !repeats(w)) {
        return Some(w.trim_end_matches('.').to_owned());
    }
    row.row_actions.iter().filter(|a| a.live()).find_map(|a| {
        Some(match a.kind {
            ActionKind::PayInvoice => "Bill to pay",
            ActionKind::RsvpAccept | ActionKind::RsvpDecline | ActionKind::RsvpMaybe => "Invitation to answer",
            ActionKind::ReviewDoc if a.label.starts_with("Sign") => "Needs your signature",
            ActionKind::ReviewDoc => "Asks for your review",
            _ => return None,
        }
        .to_owned())
    })
}

/// A deadline against the person's own day. `event`: it's when something happens, not when
/// something is owed.
pub fn due(ms: i64, date_only: bool, event: bool, clock: &LocalClock) -> Due {
    // A date alone is kept at its UTC midnight; a time is an instant, on the day it falls here.
    let day = if date_only { ms.div_euclid(DAY_MS) } else { LocalClock { now_ms: ms, ..*clock }.today() };
    let ahead = day - clock.today();
    let at = (!date_only && (0..=1).contains(&ahead)).then(|| format!(", {}", clock.time(ms))).unwrap_or_default();
    if event {
        let words = match ahead {
            i64::MIN..=-1 => "Already over".to_owned(),
            0 if !date_only && ms < clock.now_ms => "Started today".to_owned() + &at,
            0 => format!("Today{at}"),
            1 => format!("Tomorrow{at}"),
            2..=6 => weekday(day).to_owned(),
            _ => inbox_api::format_date_only_utc(day * DAY_MS),
        };
        return Due { words, now: ahead == 0, past: false };
    }
    let words = match ahead {
        i64::MIN..=-1 => format!("Was due {}", inbox_api::format_date_only_utc(day * DAY_MS)),
        0 if !date_only && ms < clock.now_ms => format!("Was due today{at}"),
        0 => format!("Due today{at}"),
        1 => format!("Due tomorrow{at}"),
        2..=6 => format!("Due {}", weekday(day)),
        7 => format!("Due next {}", weekday(day)),
        _ => format!("Due {}", inbox_api::format_date_only_utc(day * DAY_MS)),
    };
    Due { words, now: ahead <= 0, past: ahead < 0 }
}

pub fn weekday(day: i64) -> &'static str {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    // 1970-01-01 was a Thursday.
    DAYS[(day + 4).rem_euclid(7) as usize]
}

/// The reason in full, for the reader and for a screen reader: "Bill to pay, due Friday".
pub fn sentence(why: &Why) -> String {
    match (&why.words, &why.due) {
        (Some(w), Some(d)) => {
            let mut c = d.words.chars();
            let first = c.next().map(|f| f.to_lowercase().collect::<String>()).unwrap_or_default();
            format!("{w}, {first}{}", c.as_str())
        }
        (Some(w), None) => w.clone(),
        (None, Some(d)) => d.words.clone(),
        (None, None) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_a_sentence_is_said_as_one() {
        for (part, said) in [
            ("and let me know what the legal helpline says.", Some("Let me know what the legal helpline says.")),
            ("so could you reply by Monday with the exact house number?", Some("Could you reply by Monday with the exact house number?")),
            ("could you collect the prescription on your way past tonight?", Some("Could you collect the prescription on your way past tonight?")),
            ("and (3) whether anyone has attempted to contact you directly?", None),
            ("Why is it always me who gets told to swallow it?", None),
            ("Just needed someone to tell me I wasn't crazy for thinking Friday was a stitch-up.", None),
            ("If I do not hear back today, I will report it to the police.", None),
            ("but I need a senior apology and a clean upload immediately.", Some("I need a senior apology and a clean upload immediately.")),
            ("your half is $58", Some("Your half is $58")),
            ("Bring the blue folder on Friday.", Some("Bring the blue folder on Friday.")),
            ("Why did the build fail?", Some("Why did the build fail?")),
            ("So sorry to ask, could you call me?", Some("So sorry to ask, could you call me?")),
            ("iPhone or Android, which do you have?", Some("iPhone or Android, which do you have?")),
        ] {
            assert_eq!(on_its_own(part).as_deref(), said, "{part}");
        }
        assert_eq!(on_its_own(&"could you ".repeat(20)), None, "cut off");
    }
    use inbox_api::{ActionSlot, AplosJob, SidebarBucket, SuggestedAction, TriageState};

    fn row(why: &str) -> ThreadTriageRow {
        ThreadTriageRow {
            job: AplosJob::Ask,
            bucket: SidebarBucket::Home,
            section: Some(HomeSection::NeedsYou),
            state: TriageState::Ready,
            decided_by: DecidedBy::Heuristic,
            why: (!why.is_empty()).then(|| why.to_owned()),
            ..ThreadTriageRow::default()
        }
    }

    /// 8 PM on Wednesday Dec 23, 2026 in California: already Thursday in Greenwich.
    fn evening() -> LocalClock {
        LocalClock::new(1_798_084_800_000, -8 * 3600)
    }

    fn said(r: &ThreadTriageRow) -> Option<String> {
        of(r, "Stratus", &evening()).map(|w| sentence(&w))
    }

    #[test]
    fn stock_reasons_read_as_a_person_would_say_them() {
        assert_eq!(said(&row("Unpaid bill or invoice with amount due")).as_deref(), Some("Bill to pay"));
        assert_eq!(said(&row("Direct message asking for your input")).as_deref(), Some("Asks you something"));
        // A short one of its own is kept; a long one gives way to what the action says.
        assert_eq!(said(&row("Family task for Saturday's party.")).as_deref(), Some("Family task for Saturday's party"));
        let mut long = row("Stratus Cloud sent an unpaid invoice for December that is due in three days");
        assert_eq!(said(&long), None);
        long.row_actions = vec![SuggestedAction::new("a", ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay $5")];
        assert_eq!(said(&long).as_deref(), Some("Bill to pay"));
    }

    #[test]
    fn the_persons_own_choices_say_so() {
        let mut r = row("Matched remembered rule for billing@stratus.example");
        r.decided_by = DecidedBy::User;
        assert_eq!(said(&r).as_deref(), Some("You always keep Stratus here"));
        r.why = Some("You moved this conversation to Inbox".into());
        assert_eq!(said(&r).as_deref(), Some("You moved it here"));
    }

    #[test]
    fn an_invitation_with_its_time_set_isnt_a_time_to_settle() {
        let mut r = row("Asks you to settle a time");
        assert_eq!(said(&r).as_deref(), Some("Asks you to settle a time"));
        r.row_actions = vec![SuggestedAction::new("a", ActionKind::RsvpAccept, ActionSlot::RowPrimary, "Accept")];
        assert_eq!(said(&r).as_deref(), Some("Invitation to answer"));
        r.decided_by = DecidedBy::User;
        assert_eq!(said(&r).as_deref(), Some("You moved it here"));
    }

    #[test]
    fn a_bill_whose_page_was_opened_says_when_and_is_still_due() {
        let mut r = row("Unpaid bill or invoice with amount due");
        let mut pay = SuggestedAction::new("a", ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay $5");
        pay.opened_ms = Some(evening().now_ms - 60_000);
        r.row_actions = vec![pay];
        r.due_date_ms = Some((evening().today() + 1) * DAY_MS);
        r.due_date_only = true;
        let words = said(&r).expect("a reason");
        assert!(words.starts_with("Payment page opened ") && words.ends_with(", due tomorrow"), "{words}");
    }

    #[test]
    fn an_answered_invitation_says_the_answer_and_when_it_is() {
        let mut r = row("Accepted");
        r.job = AplosJob::Update;
        r.due_date_ms = Some((evening().today() + 1) * DAY_MS);
        r.due_date_only = true;
        assert_eq!(said(&r).as_deref(), Some("Accepted, tomorrow"));
        r.decided_by = DecidedBy::User;
        assert_eq!(said(&r).as_deref(), Some("Accepted, tomorrow"));
    }

    #[test]
    fn a_mail_replied_to_says_so_and_nothing_is_due() {
        let mut r = row(inbox_api::REPLIED);
        (r.due_date_ms, r.due_date_only) = (Some((evening().today() + 1) * DAY_MS), true);
        assert_eq!(said(&r).as_deref(), Some("You replied"));
        r.decided_by = DecidedBy::User;
        assert_eq!(said(&r).as_deref(), Some("You replied"));
    }

    #[test]
    fn a_deadline_is_read_on_the_persons_day() {
        let today = evening().today();
        for (ahead, words, now) in [
            (-3, "Was due Dec 20", true),
            (-1, "Was due Dec 22", true),
            (0, "Due today", true),
            (1, "Due tomorrow", false),
            (2, "Due Friday", false),
            (7, "Due next Wednesday", false),
            (9, "Due Jan 1", false),
        ] {
            assert_eq!(due((today + ahead) * DAY_MS, true, false, &evening()), Due { words: words.to_owned(), now, past: ahead < 0 }, "{ahead}");
        }
        // Nobody is told they're late: on the row and over the mail the date is left out once it has passed.
        let mut late = row("Says you owe a payment");
        (late.due_date_ms, late.due_date_only) = (Some((today - 54) * DAY_MS), true);
        let over = |r: &ThreadTriageRow| of(r, "City of Alder Crossing", &evening()).and_then(|w| over_mail(w, false));
        assert_eq!(over(&late).as_deref(), Some("About a payment"));
        late.why = Some("Asks you to settle a time".into());
        assert_eq!(over(&late), None);
        assert_eq!((may_say("Calendar invitation awaiting your RSVP"), may_say("Says you owe a payment")), (None, Some("About a payment")));
        let mut r = row("Unpaid bill or invoice with amount due");
        (r.due_date_ms, r.due_date_only) = (Some((today + 2) * DAY_MS), true);
        assert_eq!(said(&r).as_deref(), Some("Bill to pay, due Friday"));
    }

    #[test]
    fn a_deadline_is_said_once_and_an_invitation_has_none() {
        let today = evening().today();
        let mut r = row("Unpaid vendor invoice due in 3 days");
        assert_eq!(said(&r).as_deref(), Some("Unpaid vendor invoice due in 3 days"));
        (r.due_date_ms, r.due_date_only) = (Some((today + 3) * DAY_MS), true);
        r.row_actions = vec![SuggestedAction::new("a", ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay $5")];
        assert_eq!(said(&r).as_deref(), Some("Bill to pay, due Saturday"));
        let mut r = row("Calendar invitation awaiting your RSVP");
        (r.due_date_ms, r.due_date_only) = (Some((today + 1) * DAY_MS), true);
        r.row_actions = vec![SuggestedAction::new("a", ActionKind::RsvpAccept, ActionSlot::RowPrimary, "Accept")];
        assert_eq!(said(&r).as_deref(), Some("Invitation to answer, tomorrow"));
    }

    #[test]
    fn what_is_asked_is_quoted_and_never_guessed() {
        let q = |s: &str| question(s);
        assert_eq!(q("Perfect. The party starts at 4. Can you also grab candles? We have none.").as_deref(), Some("Can you also grab candles?"));
        assert_eq!(q("Hi Jordan! How are you? Could you send v3.2 today?").as_deref(), Some("Could you send v3.2 today?"));
        assert_eq!(q("I've started the planning doc and left a section for you."), None);
        assert_eq!(q("See https://acme.example/a?b=1 when you can."), None);
        assert_eq!(q("Ok?"), None);
        assert_eq!(q("\u{4f60}\u{597d}\u{3002}"), None);
    }

    #[test]
    fn a_question_is_quoted_only_where_it_cant_be_read_already() {
        let s: Summary = serde_json::from_value(serde_json::json!({
            "key": { "account": "work", "id": "a" },
            "facts": { "account": "work", "id": "a", "subject": "Sunday", "sender": "Sasha", "preview": "Mum can take Pip on Sunday. Anything you want to see? If not, a long walk.", "date": 0, "unread": true, "unread_count": 1, "messages": 1, "starred": false, "attachment": false, "draft": false, "invite": false, "team": false, "category": "People", "basis": "" },
            "participants": "Sasha", "people": [], "lead": "Sasha", "mailboxes": [], "fresh": false,
            "triage": serde_json::to_value(row("Asks you to do or answer something")).expect("a row"),
        }))
        .expect("a summary");
        let said = |shown: &str| of_row(&s, shown, &evening()).map(|w| sentence(&w));
        assert_eq!(said("Sunday Mum can take Pip on Sunday. Anything you").as_deref(), Some("\u{201c}Anything you want to see?\u{201d}"));
        assert_eq!(said("Sunday Mum can take Pip on Sunday. Anything you want to see? If not"), None);
        assert_eq!(said("Sasha asks what you want to see?"), None);
        // Most of it is there, cut off near its end.
        assert_eq!(said("Sunday Mum can take Pip on Sunday. Anything you want to"), None);
    }

    /// The sender's own sentence before any name for what they ask: the best line on the row.
    #[test]
    fn the_senders_own_words_win_over_a_kind_of_request() {
        let mail = |why: &str, preview: &str| -> Summary {
            serde_json::from_value(serde_json::json!({
                "key": { "account": "work", "id": "a" },
                "facts": { "account": "work", "id": "a", "subject": "Q1 planning doc, your section", "sender": "Priya", "preview": preview, "date": 0, "unread": true, "unread_count": 1, "messages": 1, "starred": false, "attachment": false, "draft": false, "invite": false, "team": false, "category": "People", "basis": "" },
                "participants": "Priya", "people": [], "lead": "Priya", "mailboxes": [], "fresh": false,
                "triage": serde_json::to_value(row(why)).expect("a row"),
            }))
            .expect("a summary")
        };
        let said = |why: &str, preview: &str| of_row(&mail(why, preview), "Q1 planning doc, your section Hi Jordan, I've started", &evening()).map(|w| sentence(&w));
        let asks = "Hi Jordan, I've started the Q1 planning doc. Could you fill in the goals and rough sizing by Thursday?";
        for why in ["Asks you to pay something", "Asks you about a delivery", "Asks you to send something in", "Asks for your approval or signature", "Asks you to settle a time", "Asks you to do or answer something", "Review or approval requested"] {
            assert_eq!(said(why, asks).as_deref(), Some("\u{201c}Could you fill in the goals and rough sizing by Thursday?\u{201d}"), "{why}");
        }
        // With no such sentence, the kind, where it says something.
        let none = "Hi Jordan, I've started the Q1 planning doc and left a section for you.";
        assert_eq!(said("Asks for your approval or signature", none).as_deref(), Some("Asks for your approval or signature"));
        for why in ["Asks you to send something in", "Asks you to pay something", "Asks you to settle a time", "Asks you to do or answer something"] {
            assert_eq!(said(why, none), None, "{why}");
        }
        // A company's mail about money, an account or a parcel keeps its name: its own words there are
        // mostly a label ("Payment Due Date: Dec 30") or the subject again.
        assert_eq!(said("Says you owe a payment", asks).as_deref(), Some("About a payment"));
        for why in ["Reports a problem with your account", "Runs out unless you act"] {
            assert_eq!(said(why, asks).as_deref(), Some(why));
        }
        // What waits to be fetched may be anything, a pet's ashes too: the row says nothing about it.
        assert_eq!(said("Needs a look", asks), None);
        assert_eq!(said("Needs a look", "Dear Jordan, Biscuit's ashes have been returned to us and are ready for you to collect."), None);
    }

    /// The engine reads the whole mail; the preview is only its start.
    #[test]
    fn the_sentence_the_engine_found_is_the_one_quoted() {
        let said = |subject: &str, preview: &str, quote: &str| {
            let mut r = row("Asks you to pay something");
            r.quote = Some(quote.to_owned());
            let s: Summary = serde_json::from_value(serde_json::json!({
                "key": { "account": "work", "id": "a" },
                "facts": { "account": "work", "id": "a", "subject": subject, "sender": "Sam", "preview": preview, "date": 0, "unread": true, "unread_count": 1, "messages": 1, "starred": false, "attachment": false, "draft": false, "invite": false, "team": false, "category": "People", "basis": "" },
                "participants": "Sam", "people": [], "lead": "Sam", "mailboxes": [], "fresh": false,
                "triage": serde_json::to_value(r).expect("a row"),
            }))
            .expect("a summary");
            of_row(&s, &format!("{subject} {}", preview.chars().take(30).collect::<String>()), &evening()).map(|w| sentence(&w))
        };
        // No question mark, and further down than the preview goes.
        let start = "Great seeing everyone last night, the photos are up. Did you get home all right?";
        assert_eq!(said("Last night", start, "your half is $58").as_deref(), Some("\u{201c}Your half is $58\u{201d}"));
        // Only the subject again: it says nothing the row doesn't.
        assert_eq!(said("Re: Offene Rechnung", "Guten Tag, anbei die Rechnung.", "OFFENE RECHNUNG"), None);
        assert_eq!(said("Last night", start, "").as_deref(), Some("\u{201c}Did you get home all right?\u{201d}"));
    }

    #[test]
    fn the_opened_mail_says_nothing_twice() {
        let due = || Some(Due { words: "Due Dec 11".into(), now: false, past: false });
        let said = |words: Option<&str>, due: Option<Due>, bill: bool| over_mail(Why { words: words.map(str::to_owned), due }, bill);
        assert_eq!(said(Some("Bill to pay"), due(), true), None, "the card under it has both");
        assert_eq!(said(Some("Bill to pay"), due(), false).as_deref(), Some("Bill to pay, due Dec 11"));
        // The card has the date, not that it has come. Once it has gone by, nobody is told they're late.
        assert_eq!(said(Some("Bill to pay"), Some(Due { words: "Due today".into(), now: true, past: false }), true).as_deref(), Some("Due today"));
        assert_eq!(said(Some("Bill to pay"), Some(Due { words: "Was due Dec 9".into(), now: true, past: true }), true), None);
        // What no card knows stays.
        assert_eq!(said(Some("Payment page opened 5:47 AM"), due(), true).as_deref(), Some("Payment page opened 5:47 AM, due Dec 11"));
        assert_eq!(said(Some("You moved it here"), None, true).as_deref(), Some("You moved it here"));
        for asks in ASKS {
            assert_eq!(said(Some(asks), None, false), None);
            assert_eq!(said(Some(asks), due(), false).as_deref(), Some("Due Dec 11"));
        }
    }

    #[test]
    fn a_summary_that_gives_the_reason_leaves_only_the_deadline() {
        assert!(told("Bill to pay", "Unpaid Stratus Cloud invoice #INV-2026-0941 for $3,420.00 is due in 3 days."));
        assert!(told("Asks for your approval", "Priya needs sign-off on Option B by 5:00 PM today."));
        assert!(!told("Bill to pay", "Your December statement from Stratus Cloud."));
        // A reason of its own always adds something.
        assert!(!told("Family task for Saturday's 4 PM party", "Sasha asks you to pick up the cake."));
        assert!(!told("You always keep Stratus here", "Unpaid Stratus Cloud invoice."));
    }

    #[test]
    fn nothing_is_said_outside_needs_you_or_before_the_engine_decides() {
        let mut r = row("Shipment tracking update");
        r.section = Some(HomeSection::Updates);
        assert_eq!(said(&r), None);
        let mut r = row("Direct message asking for your input");
        r.state = TriageState::Pending;
        assert_eq!(said(&r), None);
    }
}
