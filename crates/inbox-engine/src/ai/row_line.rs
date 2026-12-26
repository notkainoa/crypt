//! The words of a list's row: the one line in its subject's place, and when there is none, and the mail's first words
//! without what isn't its own. One rule for the Mac's rows and for whoever is sent the finished words.
use super::glance::{self, Glance, Source};
use inbox_api::{Summary, TriageState};

/// The line, or none: then the subject leads. The engine decided it (or keeps it while AI is about to decide again), the
/// person has them on (`on`; never in Sent), and nothing doubts it: not a message that looks like someone it isn't.
/// `sorts`: whether AI sorts new mail. `card`: the row's own card (`card`), asked for only where it matters.
pub fn line(s: &Summary, on: bool, sorts: bool, card: impl FnOnce(&Summary) -> Option<Glance>) -> Option<&str> {
    if s.impostor.is_some() || !on || !says(s) {
        return None;
    }
    let row = s.triage.as_ref()?;
    // Newer mail came. Without AI sorting nothing may ever write a new line, and the old one would hide what
    // has come: the subject and the new mail's first words lead.
    if row.state == TriageState::Stale && !sorts {
        return None;
    }
    let words = row.short_summary.as_deref().map(str::trim).filter(|w| !w.is_empty())?;
    // The message's own first words, cut short, aren't a summary of it: the subject leads instead,
    // with more of the message after it.
    if copies(without_sender(words, &s.facts.sender), &s.facts.preview) {
        return None;
    }
    // With AI off the only lines are this computer's guesses: it says a fact it read, or nothing.
    if !sorts && guessed_here(row) && !states_a_fact(words, card(s)) {
        return None;
    }
    // Nothing but the name in it, or the name and an ellipsis: the subject says more.
    Some(without_masthead(without_sender(words, &s.facts.sender), &s.facts.sender)).filter(|w| w.chars().any(char::is_alphanumeric))
}

/// Whether the engine's triage of a row is one the list says (decided, seeded, or kept stale
/// until decided again).
pub fn says(t: &Summary) -> bool {
    t.triage
        .as_ref()
        .is_some_and(|r| matches!(r.state, TriageState::Ready | TriageState::Seeded | TriageState::Stale))
}

/// A row's card, read from its subject and the start of its newest message; its code from all of that. `read`: what those
/// two say (`read`), which a caller may keep.
pub fn card(t: &Summary, read: impl FnOnce(&Source<'_>) -> Option<Glance>) -> Option<Glance> {
    // Under a warning a mark would lend it the app's voice.
    if t.impostor.is_some() || t.warning.is_some() {
        return None;
    }
    let f = &t.facts;
    let read = read(&Source { subject: &f.subject, from: f.sender_address.as_deref(), text: &f.preview, html: None, authenticated: None, date_ms: f.date })
        // A code is the engine's to say, which has read all of the message: its start can end inside a number.
        .filter(|g| !matches!(g, Glance::Code(_)));
    t.signin
        .as_ref()
        .and_then(|s| s.code_to_copy.clone())
        .map(|code| Glance::Code(glance::Code { code }))
        .or(read)
        // An amount only where the engine says that one.
        .filter(|g| match (g, t.triage.as_ref().and_then(|r| r.short_summary.as_deref())) {
            (Glance::Total(total), Some(said)) => said.contains(total.amount.as_str()),
            _ => true,
        })
}
/// What a row's words say as a fact.
pub fn read(source: &Source<'_>) -> Option<Glance> {
    glance::read(source).filter(|g| glance::may_say(source, g, true))
}

/// Whether no model had a part in a row's line: this computer wrote it from the message.
pub fn guessed_here(row: &inbox_api::ThreadTriageRow) -> bool {
    use inbox_api::DecidedBy;
    matches!(row.decided_by, DecidedBy::Facts | DecidedBy::Heuristic | DecidedBy::KindMemory)
}

/// Whether a line this computer wrote says something it read as a fact: a code, a parcel, a trip or
/// a booking, what a receipt was paid, or an invoice with its date. Any other is a sentence lifted
/// from the message ("Perfect") or an amount that may mean something else ("$2,820 payment due" on a
/// budget being discussed), and the subject says more.
fn states_a_fact(words: &str, card: Option<Glance>) -> bool {
    match card {
        Some(Glance::Code(_)) => words.starts_with("Code "),
        Some(Glance::Package(_) | Glance::Flight(_) | Glance::Booking(_)) => true,
        Some(Glance::Total(_)) => words.contains(" paid") || words.contains("invoice due "),
        None => false,
    }
}

/// Whether `words` are only the start of the message (`preview`), word for word, whether or not they
/// were cut short.
pub fn copies(words: &str, preview: &str) -> bool {
    let words: Vec<&str> = words.trim_end_matches(['…', '.', ' ']).split_whitespace().collect();
    let mut from = preview.split_whitespace();
    // The last word may have lost its end or its comma.
    !words.is_empty() && words.iter().enumerate().all(|(n, w)| from.next().is_some_and(|p| p == *w || n + 1 == words.len() && p.starts_with(w.trim_end_matches([',', ';', ':']))))
}

/// A summary without the sender's name and colon at its start ("Pagewell: Your site…"): the row
/// says who it's from right above. Whole when the name isn't the sender's, or no colon follows it.
pub fn without_sender<'a>(words: &'a str, sender: &str) -> &'a str {
    let sender = without_relay(sender).trim();
    let n = sender.len();
    if n == 0 || !words.get(..n).is_some_and(|w| w.eq_ignore_ascii_case(sender)) {
        return words;
    }
    let rest = &words[n..];
    match rest.strip_prefix(':') {
        Some(rest) => rest.trim_start(),
        // The name alone says nothing; the name in a sentence is the sentence's.
        None if rest.trim().is_empty() => "",
        None => words,
    }
}

/// A newsletter's summary without its masthead ("Morning Tide Issue 140 · November 24, 2026 Good
/// morning…"): the row has the name above and the date at its end, so it starts with what the issue
/// is about. Whole unless the sender's name, an issue's number and a mark or a date all stand there,
/// so a sentence about an issue ("Fieldnotes Issue 48 covers…") stays one. Empty when it's all there is.
pub fn without_masthead<'a>(words: &'a str, sender: &str) -> &'a str {
    const MARKS: [char; 6] = ['·', '|', ':', '-', '–', '—'];
    let sender = without_relay(sender).trim();
    let Some(rest) = words.get(..sender.len()).filter(|w| !sender.is_empty() && w.eq_ignore_ascii_case(sender)).map(|_| &words[sender.len()..]) else { return words };
    let after_marks = |s: &'a str| s.trim_start_matches(|c: char| c.is_whitespace() || MARKS.contains(&c));
    // The next word, and what follows it.
    let word = |s: &'a str| {
        let s = s.trim_start();
        s.split_at(s.find(char::is_whitespace).unwrap_or(s.len()))
    };
    let number = |w: &str, most: usize| {
        let w = w.trim_start_matches('#').trim_end_matches([',', '.', ':']);
        !w.is_empty() && w.len() <= most && w.bytes().all(|b| b.is_ascii_digit())
    };
    let (first, tail) = word(after_marks(rest));
    let tail = match first.trim_end_matches('.').to_ascii_lowercase().as_str() {
        "issue" | "no" | "vol" | "edition" => {
            let (n, tail) = word(tail);
            // The mark may stand against the number: "Issue 140: …".
            if !number(n, 5) {
                return words;
            }
            if n.ends_with(':') { &words[words.len() - tail.len() - 1..] } else { tail }
        }
        _ if first.starts_with('#') && number(first, 6) => tail,
        _ => return words,
    };
    let marked = tail.trim_start().starts_with(MARKS);
    let tail = after_marks(tail);
    // Its date, in either order: "November 24, 2026", "24 November 2026".
    let month = |w: &str| w.len() >= 3 && w.get(..3).is_some_and(|m| ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].contains(&m.to_ascii_lowercase().as_str()));
    let (a, after_a) = word(tail);
    let (b, after_b) = word(after_a);
    let dated = (month(a) && number(b, 2)) || (number(a, 2) && month(b));
    let tail = if dated {
        let (year, after) = word(after_b);
        if year.len() >= 4 && number(year, 4) { after } else { after_b }
    } else {
        tail
    };
    let left = after_marks(tail);
    if marked || dated { left } else { words }
}

/// The sender's own name, not a relay's rewrite of it ("Ana Ruiz via Team Forum" → "Ana Ruiz";
/// "via TeslaNav" → "TeslaNav"): the relay stays in the message's details (appearance 84).
pub fn without_relay(name: &str) -> &str {
    let name = name.trim();
    match name.find(" via ") {
        Some(i) if i > 0 => name[..i].trim(),
        _ => name.strip_prefix("via ").map(str::trim).unwrap_or(name),
    }
}

/// The text a row shows after the subject: what the newest message's start adds to it (`own_words`),
/// or nothing while the engine hasn't read it (an IMAP message before its text arrives).
pub fn snippet(s: &Summary) -> &str {
    own_words(&s.facts.preview, &s.facts.sender, &s.facts.subject)
}

/// What a message's first words (`preview`) add to a row that shows its sender and subject already:
/// the words without a newsletter's masthead, and without the sender's name and the subject where the
/// message's own heading says them again. Nothing, when that's all they are.
pub fn own_words<'a>(preview: &'a str, sender: &str, subject: &str) -> &'a str {
    let words = without_masthead(without_letterhead(without_tail(preview.trim(), sender), sender), sender);
    let told = without_subject(words, subject);
    if told.len() < words.len() {
        return told;
    }
    // A shop's mail starts with its name over the subject: "Kiln Hardware New in: hand tools…".
    let sender = without_relay(sender).trim();
    let after = words.get(..sender.len()).filter(|w| !sender.is_empty() && w.eq_ignore_ascii_case(sender)).map(|_| words[sender.len()..].trim_start());
    after.map(|a| (a, without_subject(a, subject))).filter(|(a, told)| told.len() < a.len()).map_or(words, |(_, told)| told)
}

/// A preview without the subject at its start, which the row has just said ("On leaving things
/// unfinished  On leaving things unfinished There is a drawer…"); empty when it says no more. Whole
/// where the subject only begins a sentence ("Lunch on Friday" under "Lunch").
pub fn without_subject<'a>(words: &'a str, subject: &str) -> &'a str {
    let subject = subject.trim();
    if subject.is_empty() || !words.get(..subject.len()).is_some_and(|w| w.eq_ignore_ascii_case(subject)) {
        return words;
    }
    let rest = &words[subject.len()..];
    let left = rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '!' | '?' | ':' | '·' | '|' | '-' | '–' | '—'));
    let marked = subject.ends_with(['.', '!', '?', ':', '…']);
    let goes_on = rest.starts_with(char::is_alphanumeric) || left.starts_with(char::is_lowercase) || (!marked && !left.is_empty() && !subject.contains(char::is_whitespace));
    if goes_on { words } else { left }
}

/// A mail's first words without what isn't its own: from a signature on, a quoted answer or a mail
/// passed on, and a line drawn or "View in browser" before it all begins.
fn without_tail<'a>(words: &'a str, sender: &str) -> &'a str {
    // Where the mail's own words end. (Each a mark of its own, never one inside a word.)
    const ENDS: [&str; 7] = ["Sent from my ", "Get Outlook for ", "Begin forwarded message", "---------- Forwarded message", "-----Original Message-----", "Forwarded message From:", "________________"];
    let starts = |at: usize| at == 0 || words[..at].ends_with(char::is_whitespace);
    // "-- " and "> " are also written in a sentence: a signature's or a quote's when one has ended
    // before it, or the sender's own name follows.
    let over = |at: usize| words[..at].trim_end().is_empty() || words[..at].trim_end().ends_with(['.', '!', '?', ':', '>']);
    let name = sender.split_whitespace().next().unwrap_or_default();
    let signed = |at: usize| over(at) || !name.is_empty() && words[at + 2..].trim_start().starts_with(name);
    let marks = ENDS.iter().flat_map(|e| words.match_indices(e)).map(|(at, _)| at).filter(|at| *at > 0 || !words.starts_with('_'));
    let quotes = words.match_indices("> ").map(|(at, _)| at).filter(|at| over(*at));
    let signatures = words.match_indices("-- ").map(|(at, _)| at).filter(|at| signed(*at));
    let mut end = marks.chain(quotes).chain(signatures).filter(|at| starts(*at)).min().unwrap_or(words.len());
    // "On Wed, Dec 9, 2026 at 5:02 PM Ana Ruiz <ana@…> wrote:"
    if let Some(wrote) = words[..end].find(" wrote:") {
        let on = words[..wrote].rfind("On ").filter(|at| starts(*at) && wrote - at < 160 && words[*at..wrote].contains(|c: char| c.is_ascii_digit()));
        end = on.unwrap_or(end);
    }
    let drawn = |c: char| c.is_whitespace() || matches!(c, '=' | '_' | '-' | '*' | '~' | '#' | '|' | '\u{2014}' | '\u{2013}' | '\u{2500}'..='\u{257f}');
    let mut own = words[..end].trim();
    loop {
        // A line of them, not the dash or the number sign before a word.
        let ruled = own.chars().take_while(|c| drawn(*c)).filter(|c| !c.is_whitespace()).count() >= 3;
        let mut rest = if ruled { own.trim_start_matches(drawn) } else { own };
        for say in ["View this email in your browser", "View in your browser", "View in browser", "View online"] {
            if rest.get(..say.len()).is_some_and(|w| w.eq_ignore_ascii_case(say)) {
                rest = rest[say.len()..].trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '|' | '.' | '\u{b7}'));
            }
        }
        if rest.len() == own.len() {
            return own;
        }
        own = rest;
    }
}

/// Without a letterhead in capitals over the mail ("HARBOR TRUST CARD SERVICES \u{2014} PAYMENT CONFIRMATION
/// Thank you\u{2026}"): only one that begins as the sender's name does, so a notice that shouts keeps its
/// words. Whole where nothing else follows.
fn without_letterhead<'a>(words: &'a str, sender: &str) -> &'a str {
    let letters = |w: &str| w.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let name = without_relay(sender).split_whitespace().next().map(letters).unwrap_or_default();
    if name.chars().count() < 4 || !words.split_whitespace().next().is_some_and(|w| letters(w) == name) {
        return words;
    }
    let shouts = |w: &str| !w.chars().any(char::is_lowercase);
    let said: Vec<&str> = words.split_whitespace().take_while(|w| shouts(w)).collect();
    // The first word of what follows can be one letter ("A payment\u{2026}"), or a number.
    let head = said.iter().rposition(|w| w.chars().filter(|c| c.is_alphabetic()).count() > 1).map_or(0, |at| at + 1);
    if head < 2 {
        return words;
    }
    let last = said[head - 1];
    let end = last.as_ptr() as usize - words.as_ptr() as usize + last.len();
    let rest = words[end..].trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '|' | ':' | '\u{b7}' | '\u{2014}' | '\u{2013}'));
    if rest.is_empty() { words } else { rest }
}

/// Strips invisible email preheader padding characters (e.g. `&#847;&zwnj;&nbsp;`) that marketing
/// mail inserts into preview text and that trigger costly CoreText fallback font scans.
pub fn clean_preview(s: &str) -> std::borrow::Cow<'_, str> {
    let is_pad = |c: char| matches!(c, '\u{00AD}' | '\u{034F}' | '\u{200B}' | '\u{200C}' | '\u{FEFF}');
    if !s.chars().any(is_pad) {
        return std::borrow::Cow::Borrowed(s);
    }
    let cleaned: String = s.chars().filter(|&c| !is_pad(c)).collect();
    std::borrow::Cow::Owned(cleaned.trim().to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use inbox_api::{Card, DecidedBy, Key, ThreadTriageRow};

    fn row(sender: &str, subject: &str, preview: &str, says: &str, decided_by: DecidedBy) -> Summary {
        let facts = Card { account: "a".into(), id: "c".into(), subject: subject.into(), sender: sender.into(), preview: preview.into(), date: 1_798_124_700_000, unread: true, unread_count: 1, starred: false, attachment: false, draft: false, invite: false, messages: 1, category: "People".into(), team: false, basis: String::new(), arrived_at: None, sender_address: Some("x@shop.example".into()) };
        let triage = ThreadTriageRow { state: TriageState::Ready, short_summary: Some(says.into()), decided_by, ..Default::default() };
        Summary { key: Key::new("a", "c"), facts, participants: sender.into(), people: vec![], lead: sender.into(), mailboxes: vec![], fresh: false, impostor: None, warning: None, signin: None, pinned: false, watched: false, reply_all: false, triage: Some(triage) }
    }
    fn says(s: &Summary, on: bool, sorts: bool) -> Option<&str> {
        line(s, on, sorts, |s| card(s, read))
    }

    #[test]
    fn a_models_line_is_said_and_a_guess_only_where_it_states_a_fact() {
        let model = row("Ben", "Friday", "Hello there, I wondered about Friday and the van.", "Ben: Asks whether you take the van on Friday", DecidedBy::Decisions);
        assert_eq!((says(&model, true, true), says(&model, true, false)), (Some("Asks whether you take the van on Friday"), Some("Asks whether you take the van on Friday")));
        // Switched off, or in Sent.
        assert_eq!(says(&model, false, true), None);
        let guess = row("Ben", "Friday", "Hello there. Perfect, let us do that then.", "Perfect, let us do that then", DecidedBy::Heuristic);
        assert_eq!((says(&guess, true, true), says(&guess, true, false)), (Some("Perfect, let us do that then"), None));
        let mut code = row("Shop", "Your sign-in code", "Your sign-in code is 481 920. It expires in 10 minutes.", "Code 481 920", DecidedBy::Facts);
        // Only one the engine has read in the whole of it: what a row has of it can end inside a number.
        assert_eq!(says(&code, true, false), None);
        code.signin = Some(inbox_api::SignInFacts { code_to_copy: Some("481920".into()), ..Default::default() });
        assert_eq!(says(&code, true, false), Some("Code 481 920"));
        // Its own first words, nothing decided yet, and nothing under a warning's sender.
        assert_eq!(says(&row("Ben", "Friday", "Hello there. Perfect", "Hello there.", DecidedBy::Decisions), true, true), None);
        let mut waiting = model.clone();
        waiting.triage.as_mut().unwrap().state = TriageState::Pending;
        assert_eq!(says(&waiting, true, true), None);
        // Newer mail came: said only while AI will read that too.
        let mut stale = model.clone();
        stale.triage.as_mut().unwrap().state = TriageState::Stale;
        assert_eq!((says(&stale, true, true).is_some(), says(&stale, true, false)), (true, None));
        let mut posing = model;
        posing.impostor = Some(inbox_api::Impostor::Lookalike { domain: "evil.test".into(), like: "shop.example".into() });
        assert_eq!(says(&posing, true, true), None);
    }

    #[test]
    fn the_first_words_are_the_mails_own_and_none_where_they_say_the_subject() {
        let words = |preview: &str| { let s = row("Ben Hart", "The van", preview, "", DecidedBy::Decisions); clean_preview(snippet(&s)).trim().to_owned() };
        assert_eq!(words("View in browser | The van \u{200c}\u{34f} It is ours on Friday. -- Ben Hart Hart & Co"), "It is ours on Friday.");
        assert_eq!((words("The van"), words("")), (String::new(), String::new()));
    }
}
