//! The text rules behind the "know your mail" features: what a question is after, a message's
//! own words (without what it quotes), its sentences, the passage and the sentence that answer
//! a question, whether a message asks something of its reader, and the dates, times and amounts
//! it names. Plain text, std only: no store, no model, no I/O.

use std::ops::Range;

/// What a question is after, read from its first words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    When,
    Where,
    Who,
    HowMuch,
    HowMany,
    YesNo,
    Other,
}

/// The lowercase of a letter (the first of its lowercase forms).
fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}
/// A letter with the accents mail meets folded away (é -> e), as search's ranges() folds them.
fn fold(c: char) -> char {
    match lower(c) {
        'à'..='å' => 'a',
        'ç' => 'c',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ñ' => 'n',
        'ò'..='ö' | 'ø' => 'o',
        'ù'..='ü' => 'u',
        'ý' | 'ÿ' => 'y',
        c => c,
    }
}
/// A word of a text: its byte range and its letters, lowercased.
pub(crate) struct Word {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) text: String,
}
/// The words of a text in order: runs of letters and digits, lowercased, with their place in it.
pub(crate) fn words_of(s: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut it = s.char_indices().peekable();
    while let Some((start, c)) = it.next() {
        if !c.is_alphanumeric() {
            continue;
        }
        let mut word = String::new();
        word.push(lower(c));
        let mut end = start + c.len_utf8();
        while let Some(&(i, d)) = it.peek() {
            if !d.is_alphanumeric() {
                break;
            }
            word.push(lower(d));
            end = i + d.len_utf8();
            it.next();
        }
        out.push(Word { start, end, text: word });
    }
    out
}
/// A span as it was written, its whitespace runs as one space.
pub(crate) fn written(s: &str, a: usize, b: usize) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in s.get(a..b).unwrap_or_default().chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    out
}
/// A span cut to max characters at a word, with "…" where it was cut.
pub(crate) fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let keep: String = s.chars().take(max.saturating_sub(1)).collect();
    let keep = match keep.rfind(char::is_whitespace) {
        Some(i) => keep.get(..i).unwrap_or_default(),
        None => keep.as_str(),
    };
    format!("{}…", keep.trim_end())
}

/// First words that open a question at all.
const ASK_WORDS: &[&str] = &["who", "what", "when", "where", "which", "why", "how", "whose", "whom"];
/// First words a yes or no question begins with.
const YES_NO: &[&str] = &["did", "does", "do", "is", "are", "was", "were", "can", "could", "should", "will", "would", "has", "have", "had"];
/// What a question asks about money with, wherever it appears.
const MONEY: &[&str] = &["cost", "costs", "price", "prices", "pay", "pays", "paid", "paying", "payment", "payments", "payable", "owe", "owes", "owed", "total", "totals", "budget", "budgets"];
/// Words that carry no answer: the grammar of a question, its possessives, and the words mail
/// itself is about.
const STOP: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "of", "to", "in", "on", "at", "for", "from", "with", "about", "by", "as", "into", "over", "after", "before", "than", "then", "so", "if",
    "i", "me", "my", "mine", "we", "us", "our", "you", "your", "yours", "he", "him", "his", "she", "her", "hers", "it", "its", "they", "them", "their", "this", "that", "these", "those", "there", "here",
    "is", "are", "was", "were", "be", "been", "being", "am", "do", "does", "did", "done", "doing", "has", "have", "had", "having", "will", "would", "can", "could", "should", "shall", "may", "might", "must",
    "what", "when", "where", "who", "whom", "whose", "which", "why", "how",
    "any", "some", "all", "every", "each", "no", "not", "dont", "don", "t", "s",
    "get", "got", "tell", "told", "say", "said", "know", "knew", "let", "lets",
    "mail", "email", "emails", "message", "messages", "thread", "conversation", "inbox",
    "ever", "again", "please", "just", "still", "also", "yet", "only", "very", "really", "much", "many", "more", "most",
    "time", "day", "date",
];

/// A question's first words as the kind of answer it is after.
pub fn want(question: &str) -> Want {
    let w = words_of(question);
    let at = |i: usize, v: &str| w.get(i).is_some_and(|x| x.text == v);
    let Some(first) = w.first() else { return Want::Other };
    if at(0, "what") && (at(1, "time") || at(1, "day") || at(1, "date")) {
        return Want::When;
    }
    match first.text.as_str() {
        "when" => return Want::When,
        "where" => return Want::Where,
        "who" | "whom" | "whose" => return Want::Who,
        _ => {}
    }
    if (at(0, "how") && at(1, "much")) || w.iter().any(|x| MONEY.contains(&x.text.as_str())) {
        return Want::HowMuch;
    }
    if at(0, "how") && at(1, "many") {
        return Want::HowMany;
    }
    if YES_NO.contains(&first.text.as_str()) {
        return Want::YesNo;
    }
    Want::Other
}
/// Whether a text reads as a question: it ends in "?", or opens with a question word and has at
/// least three words. A word with a colon in it is an operator, not a question.
pub fn is_question(text: &str) -> bool {
    let t = text.trim();
    if t.split_whitespace().any(|w| w.contains(':')) {
        return false;
    }
    if t.ends_with('?') {
        return true;
    }
    let w = words_of(t);
    w.len() >= 3 && w.first().is_some_and(|f| ASK_WORDS.contains(&f.text.as_str()) || YES_NO.contains(&f.text.as_str()))
}
/// The words of a question that carry its answer: no grammar, no possessive s, no mail words,
/// each once, at most twelve.
pub fn content_words(question: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in words_of(question) {
        let t = w.text;
        if STOP.contains(&t.as_str()) || (t.chars().count() < 2 && !t.chars().all(|c| c.is_ascii_digit())) {
            continue;
        }
        if out.contains(&t) {
            continue;
        }
        out.push(t);
        if out.len() == 12 {
            break;
        }
    }
    out
}
/// A message's own words: its lines without the quoted mail below them (">" lines, a "--"
/// signature, an "On ... wrote:" header or Outlook's From:/Sent: block), as they were written.
pub fn own_text(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<&str> = Vec::new();
    let mut last: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with('>') {
            continue;
        }
        if t == "--"
            || t.starts_with("-----Original Message-----")
            || (t.starts_with("On ") && t.ends_with("wrote:"))
            || (t.starts_with("From: ") && (i == 0 || lines[i - 1].trim().is_empty()) && lines[i + 1..].iter().take(4).any(|l| header(l)))
        {
            break;
        }
        if t.ends_with("wrote:") && i > 0 && lines[i - 1].trim().starts_with("On ") {
            // The two-line form: the "On ..." line before this one is the same quote.
            if last == Some(i - 1) {
                out.pop();
            }
            break;
        }
        out.push(line);
        last = Some(i);
    }
    out.join("\n").trim_end().to_string()
}
/// A line that gives a date or time in a mail header: "Sent: ..." or "Date: ...".
fn header(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("Sent: ") || t.starts_with("Date: ")
}

/// The sentences of a text by byte range, in order, each trimmed: a sentence ends at ".", "!"
/// or "?" (with any quote or bracket closing it), at a blank line, and before a list item.
pub fn sentences(text: &str) -> Vec<Range<usize>> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let byte = |j: usize| chars.get(j).map_or(text.len(), |&(b, _)| b);
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        let mut end: Option<usize> = None;
        match chars[i].1 {
            '\n' if paragraph_break(&chars, i) => end = Some(i),
            '!' | '?' => {
                let mut j = i + 1;
                while chars.get(j).is_some_and(|&(_, c)| CLOSERS.contains(&c)) {
                    j += 1;
                }
                if chars.get(j).is_none_or(|&(_, c)| c.is_whitespace()) {
                    end = Some(j);
                }
            }
            '.' if !abbrev(&chars, i) => {
                let mut j = i + 1;
                while chars.get(j).is_some_and(|&(_, c)| CLOSERS.contains(&c)) {
                    j += 1;
                }
                if chars.get(j).is_none_or(|&(_, c)| c.is_whitespace()) {
                    end = Some(j);
                }
            }
            _ => {}
        }
        match end {
            Some(e) => {
                push_trimmed(text, byte(start), byte(e), &mut out);
                start = e;
                i = e.max(i + 1);
            }
            None => i += 1,
        }
    }
    push_trimmed(text, byte(start), text.len(), &mut out);
    out
}
/// Quotes and brackets that close a sentence's last word.
const CLOSERS: [char; 6] = ['"', '\'', '”', '’', ')', ']'];
/// Push a byte span as a trimmed sentence range, unless nothing is left of it.
fn push_trimmed(text: &str, a: usize, b: usize, out: &mut Vec<Range<usize>>) {
    let Some(s) = text.get(a..b) else { return };
    let lead = s.len() - s.trim_start().len();
    let t = s.trim();
    if !t.is_empty() {
        out.push(a + lead..a + lead + t.len());
    }
}
/// Whether the line after this newline is blank or starts a list item ("- ", "* ", "• ", "1. ",
/// "1) "): either ends the sentence here.
fn paragraph_break(chars: &[(usize, char)], i: usize) -> bool {
    let mut j = i + 1;
    loop {
        match chars.get(j).map(|&(_, c)| c) {
            None | Some('\n') => return true,
            Some(c) if c.is_whitespace() => j += 1,
            Some(_) => break,
        }
    }
    let mut k = j;
    match chars.get(k).map(|&(_, c)| c) {
        Some('-' | '*' | '•') => chars.get(k + 1).is_some_and(|&(_, c)| c == ' '),
        Some(c) if c.is_ascii_digit() => {
            while chars.get(k).is_some_and(|&(_, c)| c.is_ascii_digit()) {
                k += 1;
            }
            matches!(chars.get(k).map(|&(_, c)| c), Some('.' | ')')) && chars.get(k + 1).is_some_and(|&(_, c)| c == ' ')
        }
        _ => false,
    }
}
/// A dot that ends no sentence: between digits ("2.1"), in an abbreviation ("Mr.", "e.g.") or
/// after a single capital letter ("J. Smith").
fn abbrev(chars: &[(usize, char)], i: usize) -> bool {
    let prev = chars.get(i.wrapping_sub(1)).map(|&(_, c)| c);
    let next = chars.get(i + 1).map(|&(_, c)| c);
    if prev.is_some_and(|c| c.is_ascii_digit()) && next.is_some_and(|c| c.is_ascii_digit()) {
        return true;
    }
    let mut j = i;
    while j > 0 && chars[j - 1].1.is_alphanumeric() {
        j -= 1;
    }
    let word: String = chars[j..i].iter().map(|&(_, c)| lower(c)).collect();
    if word.chars().all(|c| c.is_ascii_digit()) && next == Some(' ') {
        // A list marker that starts its line ("1. One"): its dot ends no sentence.
        let mut k = j;
        while k > 0 && matches!(chars[k - 1].1, ' ' | '\t') {
            k -= 1;
        }
        if k == 0 || chars[k - 1].1 == '\n' {
            return true;
        }
    }
    match word.as_str() {
        "mr" | "mrs" | "dr" | "st" => true,
        _ if i == j => false,
        _ if i - j == 1 => {
            let c = chars[j].1;
            c.is_uppercase() || (j >= 2 && chars[j - 1].1 == '.' && matches!(lower(c), 'e' | 'i' | 'g'))
        }
        _ => false,
    }
}

/// How many of the words a text carries, each once: whole words, case and accent folded, a word
/// of four or more letters reaching the longer forms of a word ("flight" and "flights"), digits
/// whole only ("4" is not "14").
pub fn hits(text: &str, words: &[String]) -> usize {
    let hay: Vec<String> = words_of(text).into_iter().map(|w| w.text.chars().map(fold).collect()).collect();
    let mut seen: Vec<String> = Vec::new();
    let mut n = 0;
    for w in words {
        let q: String = w.chars().map(fold).collect();
        if q.is_empty() || seen.contains(&q) {
            continue;
        }
        let found = if q.chars().all(|c| c.is_ascii_digit()) {
            hay.contains(&q)
        } else {
            hay.iter().any(|h| same_word(&q, h))
        };
        if found {
            n += 1;
        }
        seen.push(q);
    }
    n
}
/// Whether a text word is the query word, its longer form, or the query word with a plain ending.
fn same_word(q: &str, h: &str) -> bool {
    if h == q {
        return true;
    }
    if q.chars().count() >= 4 && h.starts_with(q) {
        return true;
    }
    h.strip_prefix(q).is_some_and(|rest| ["s", "es", "ed", "ing"].contains(&rest))
}

/// The passage that best answers a question: the sentence, or run of up to three, with the most
/// distinct hits, then the shape the question asks for, then fewer sentences, then the earlier.
/// At most max characters; a sentence longer than that is cut with "…".
pub fn best_passage(text: &str, words: &[String], want: Want, max: usize) -> Option<(String, f32)> {
    let spans = sentences(text);
    if spans.is_empty() || hits(text, words) == 0 {
        return None;
    }
    let shapes: Vec<bool> = spans.iter().map(|r| shape(&text[r.clone()], want)).collect();
    let mut pick: Option<(usize, usize)> = None; // the first sentence and how many
    let mut top = 0u32; // twice the score, so halves never drift
    for (i, first) in spans.iter().enumerate() {
        for n in 1..=3 {
            let Some(last) = spans.get(i + n - 1) else { break };
            let passage = written(text, first.start, last.end);
            if passage.chars().count() > max {
                continue;
            }
            let halves = 2 * hits(&passage, words) as u32 + if shapes[i..i + n].iter().any(|s| *s) { 1 } else { 0 };
            let better = match pick {
                None => true,
                Some((_, bn)) => halves > top || (halves == top && n < bn),
            };
            if better {
                pick = Some((i, n));
                top = halves;
            }
        }
    }
    // Every sentence is longer than max: the best one alone, cut.
    if pick.is_none() {
        for (i, r) in spans.iter().enumerate() {
            let passage = written(text, r.start, r.end);
            let halves = 2 * hits(&passage, words) as u32 + if shapes[i] { 1 } else { 0 };
            if pick.is_none() || halves > top {
                pick = Some((i, 1));
                top = halves;
            }
        }
    }
    let (i, n) = pick?;
    let passage = written(text, spans[i].start, spans[i + n - 1].end);
    Some((cut(&passage, max), top as f32 / 2.0))
}
/// The one sentence across passages that best answers a question: more hits, then the shape the
/// question asks for, then a sentence right after one with a hit, the earlier of any tie. The
/// sentence comes trimmed, at most 240 characters, cut at a word with "…".
pub fn answer_sentence(passages: &[&str], words: &[String], want: Want) -> Option<(usize, String)> {
    let mut pick: Option<(usize, String)> = None;
    let mut top = 0u32; // twice the score
    for (p, text) in passages.iter().enumerate() {
        let spans = sentences(text);
        let found: Vec<bool> = spans.iter().map(|r| hits(&text[r.clone()], words) > 0).collect();
        for (i, r) in spans.iter().enumerate() {
            let near = i > 0 && found[i - 1];
            if !found[i] && !near {
                continue;
            }
            let s = &text[r.clone()];
            let halves = 2 * hits(s, words) as u32 + if shape(s, want) { 3 } else { 0 } + if near { 1 } else { 0 };
            if pick.is_none() || halves > top {
                top = halves;
                pick = Some((p, cut(&written(text, r.start, r.end), 240)));
            }
        }
    }
    pick
}

/// Every way people ask for something: a question mark, or the words they ask with.
const ASK_PHRASES: &[&str] = &[
    "can you", "could you", "would you", "will you", "can we", "shall we", "should we", "do you",
    "are you", "please", "let me know", "lmk", "any update", "any news", "what do you think",
    "send me", "let us know", "get back to me", "your thoughts",
];
/// Whether a message's own text asks something of its reader: a sentence that ends in "?", or
/// one that says "can you", "please", "let me know" and the like. A sign-off alone asks nothing.
pub fn asks(text: &str) -> bool {
    let own = own_text(text);
    sentences(&own).iter().any(|r| asks_sentence(&own[r.clone()]))
}
/// The last sentence of a message that asks something, trimmed, at most 160 characters, cut at a
/// word with "…".
pub fn last_ask(text: &str) -> Option<String> {
    let own = own_text(text);
    let mut out = None;
    for r in sentences(&own) {
        if asks_sentence(&own[r.clone()]) {
            out = Some(cut(&written(&own, r.start, r.end), 160));
        }
    }
    out
}
/// Whether one sentence asks something of its reader.
fn asks_sentence(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    if t.ends_with('?') {
        return true;
    }
    if sign_off(t) {
        return false;
    }
    let w = words_of(t);
    ASK_PHRASES.iter().any(|p| {
        let q: Vec<&str> = p.split(' ').collect();
        w.windows(q.len()).any(|win| win.iter().zip(&q).all(|(x, y)| x.text == *y))
    })
}
/// A line that is only a goodbye or thanks ("Thanks!", "Cheers", "Love, Mum"): nothing is asked.
fn sign_off(s: &str) -> bool {
    let w = words_of(s);
    w.len() <= 3
        && w.first().is_some_and(|f| {
            matches!(
                f.text.as_str(),
                "thanks" | "thank" | "cheers" | "love" | "best" | "regards" | "kind" | "warm" | "take" | "talk" | "later" | "bye" | "xx"
            )
        })
}

/// The dates, times and amounts a text names, as written, in order, each once, at most four.
pub fn facts(text: &str) -> Vec<String> {
    let w = words_of(text);
    let mut found: Vec<(usize, usize)> = symbols(text);
    for (i, x) in w.iter().enumerate() {
        if matches!(x.text.as_str(), "usd" | "eur" | "gbp")
            && let Some(start) = amount_before(text, x.start)
        {
            found.push((start, x.end));
        }
        if let Some(end) = date_after(text, &w, i) {
            found.push((x.start, end));
        }
        if let Some((start, end)) = time_at(text, &w, i) {
            found.push((start, end));
        }
        if matches!(x.text.as_str(), "today" | "tomorrow" | "tonight") {
            found.push((x.start, x.end));
        }
    }
    // Where they overlap, the earliest and longest reading wins ("Wednesday 10 December" over
    // "10 December", a date with its time over the time).
    found.sort_by_key(|&(a, b)| (a, std::cmp::Reverse(b)));
    let mut out: Vec<String> = Vec::new();
    let mut last = 0;
    for (a, b) in found {
        if a < last {
            continue;
        }
        last = b;
        let fact = written(text, a, b);
        if fact.is_empty() || out.iter().any(|o| o.eq_ignore_ascii_case(&fact)) {
            continue;
        }
        out.push(fact);
        if out.len() == 4 {
            break;
        }
    }
    out
}
/// Amounts with a currency symbol ("$2,400", "£8", "€15.50") and their byte ranges.
fn symbols(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (i, c) in text.char_indices() {
        if !matches!(c, '$' | '£' | '€' | '¥') {
            continue;
        }
        let mut end = i + c.len_utf8();
        let mut seen = false;
        while let Some(d) = text.get(end..).and_then(|r| r.chars().next()) {
            if d.is_ascii_digit() {
                seen = true;
                end += 1;
            } else if seen && matches!(d, ',' | '.') && text.get(end + 1..).and_then(|r| r.chars().next()).is_some_and(|n| n.is_ascii_digit()) {
                end += 1;
            } else {
                break;
            }
        }
        if seen {
            out.push((i, end));
        }
    }
    out
}
/// Where a number just before a currency code starts ("8 EUR": the 8), when there is one.
fn amount_before(text: &str, code: usize) -> Option<usize> {
    let before = text.get(..code)?.trim_end();
    let start = before.trim_end_matches(|c: char| c.is_ascii_digit() || c == ',' || c == '.').len();
    let run = before.get(start..)?.trim_end_matches([',', '.']);
    (!run.is_empty() && run.chars().all(|c| c.is_ascii_digit())).then_some(start)
}
/// A date starting at a word, as its end: weekday day month, weekday month day, day month or
/// month day, with a year and a time ("at 09:40") when they follow. A weekday alone counts when
/// "on", "by", "this", "next", "until" or "before" names it.
fn date_after(text: &str, w: &[Word], i: usize) -> Option<usize> {
    let x = w.get(i)?;
    let t = x.text.as_str();
    if t == "the" && w.get(i + 1).is_some_and(|n| ordinal_day(&n.text).is_some()) {
        return Some(w[i + 1].end);
    }
    if is_weekday(t) {
        let end = if day_and_month(w.get(i + 1), w.get(i + 2)) {
            i + 2
        } else {
            let named = i
                .checked_sub(1)
                .and_then(|p| w.get(p))
                .is_some_and(|p| matches!(p.text.as_str(), "on" | "by" | "this" | "next" | "until" | "before"));
            return named.then_some(x.end);
        };
        return Some(with_at(text, w, year_after(w, end)));
    }
    if !day_and_month(w.get(i), w.get(i + 1)) {
        return None;
    }
    let end = i + 1;
    Some(with_at(text, w, year_after(w, end)))
}
/// Whether two words are a day and a month, in either order ("5 December", "Dec 5").
fn day_and_month(a: Option<&Word>, b: Option<&Word>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    (day_number(&a.text).is_some() && is_month(&b.text)) || (is_month(&a.text) && day_number(&b.text).is_some())
}
/// The index of a year right after a date's last word, else that word.
fn year_after(w: &[Word], k: usize) -> usize {
    if w.get(k + 1).is_some_and(|y| is_year(&y.text)) { k + 1 } else { k }
}
/// A date with its time when " at " joins one ("Tuesday 2 December at 09:40"): the end of both.
fn with_at(text: &str, w: &[Word], k: usize) -> usize {
    let end = w.get(k).map_or(0, |x| x.end);
    if !w.get(k + 1).is_some_and(|a| a.text == "at") {
        return end;
    }
    match time_at(text, w, k + 2) {
        Some((_, to)) => to,
        None => end,
    }
}
/// A time starting at a word: "09:40", "2 PM", "2pm". Its byte range as written.
fn time_at(text: &str, w: &[Word], i: usize) -> Option<(usize, usize)> {
    let x = w.get(i)?;
    if fused_ampm(&x.text) {
        return Some((x.start, x.end));
    }
    if let Some(end) = clock_end(&x.text, text, x.end) {
        return Some((x.start, end));
    }
    let Ok(h) = x.text.parse::<u32>() else { return None };
    if !(1..=12).contains(&h) {
        return None;
    }
    Some((x.start, ampm_end(text, x.end)?))
}
/// The end of a clock time ("H:MM", "HH:MM") whose hour ends a word, if it is one.
fn clock_end(t: &str, text: &str, end: usize) -> Option<usize> {
    if t.is_empty() || t.len() > 2 || !t.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut it = text.get(end..)?.chars();
    if it.next()? != ':' {
        return None;
    }
    let a = it.next()?;
    let b = it.next()?;
    if !a.is_ascii_digit() || !b.is_ascii_digit() || it.next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(end + 1 + a.len_utf8() + b.len_utf8())
}
/// A number and "am" or "pm" written as one word ("2pm").
fn fused_ampm(t: &str) -> bool {
    let n = t.chars().take_while(|c| c.is_ascii_digit()).count();
    (1..=2).contains(&n)
        && t.get(..n).is_some_and(|h| h.parse::<u32>().is_ok_and(|h| (1..=12).contains(&h)))
        && matches!(t.get(n..), Some("am" | "pm"))
}
/// The end of an "am" or "pm" right after a number ("2 PM", "2 p.m."), if one is there.
fn ampm_end(text: &str, from: usize) -> Option<usize> {
    let mut i = from;
    loop {
        let c = text.get(i..)?.chars().next()?;
        if !c.is_whitespace() {
            break;
        }
        i += c.len_utf8();
    }
    let first = text.get(i..)?.chars().next()?;
    if !matches!(first, 'a' | 'A' | 'p' | 'P') {
        return None;
    }
    let mut j = i + first.len_utf8();
    let dotted = text.get(j..).is_some_and(|r| r.starts_with('.'));
    if dotted {
        j += 1;
    }
    let m = text.get(j..)?.chars().next()?;
    if !matches!(m, 'm' | 'M') {
        return None;
    }
    j += m.len_utf8();
    if dotted && !text.get(j..).is_some_and(|r| r.starts_with('.')) {
        return None;
    }
    if dotted {
        j += 1;
    }
    match text.get(j..).and_then(|r| r.chars().next()) {
        Some(c) if c.is_alphanumeric() => None,
        _ => Some(j),
    }
}
/// A day of the month in a date ("2", "14"), when it is one.
fn day_number(t: &str) -> Option<u32> {
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    t.parse().ok().filter(|d| (1..=31).contains(d))
}
/// A day of the month written as an ordinal ("4th", "1st").
fn ordinal_day(t: &str) -> Option<u32> {
    let n = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if !matches!(t.get(n..), Some("st" | "nd" | "rd" | "th")) {
        return None;
    }
    t.get(..n)?.parse().ok().filter(|d| (1..=31).contains(d))
}
/// Whether a word is an ordinal number ("4th", "14th", "1st", "2nd", "3rd").
fn is_ordinal(t: &str) -> bool {
    let n = t.chars().take_while(|c| c.is_ascii_digit()).count();
    n > 0 && matches!(t.get(n..), Some("st" | "nd" | "rd" | "th"))
}
/// A year ("2026"), when the word is one.
fn is_year(t: &str) -> bool {
    t.len() == 4 && t.chars().all(|c| c.is_ascii_digit()) && t.parse().is_ok_and(|y: u32| (1900..=2100).contains(&y))
}

/// Days of the week, full and short, as written in mail.
const WEEKDAY: &[&str] = &["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "mon", "tue", "tues", "wed", "thu", "thur", "thurs", "fri", "sat", "sun"];
/// Months, full and short.
const MONTH: &[&str] = &["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december", "jan", "feb", "mar", "apr", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec"];
/// Words that name a day without a date.
const DAY_WORD: &[&str] = &["today", "tomorrow", "tonight", "yesterday", "morning", "afternoon", "evening", "noon", "midnight"];
/// Words that name a place by themselves.
const PLACE: &[&str] = &[
    "road", "street", "st", "avenue", "ave", "lane", "way", "square", "park", "station", "airport", "room", "office", "café", "cafe", "bakery", "restaurant", "shop", "school", "museum", "hall", "boathouse", "gym",
];

fn is_weekday(t: &str) -> bool {
    WEEKDAY.contains(&t)
}
fn is_month(t: &str) -> bool {
    MONTH.contains(&t)
}
/// Whether a word was written with a capital letter.
fn capital(s: &str, w: &Word) -> bool {
    s.get(w.start..).and_then(|r| r.chars().next()).is_some_and(char::is_uppercase)
}
/// Whether a word is a number (digits only).
fn numeric(t: &str) -> bool {
    !t.is_empty() && t.chars().all(|c| c.is_ascii_digit())
}
/// Whether a number word of the hours (1 to 12) is one.
fn hour(t: &str) -> bool {
    numeric(t) && t.parse().is_ok_and(|h: u32| (1..=12).contains(&h))
}
/// Whether a number stands right next to a word ("May 5", "5 May").
fn near_number(w: &[Word], i: usize) -> bool {
    i.checked_sub(1).and_then(|p| w.get(p)).is_some_and(|x| numeric(&x.text)) || w.get(i + 1).is_some_and(|x| numeric(&x.text))
}

/// Whether a sentence has the shape a question of this kind asks for: a day or a time for When,
/// a place for Where, a name for Who, money for HowMuch, a count for HowMany.
fn shape(s: &str, want: Want) -> bool {
    match want {
        Want::When => when_shape(s),
        Want::Where => where_shape(s),
        Want::Who => who_shape(s),
        Want::HowMuch => money_shape(s),
        Want::HowMany => many_shape(s),
        Want::YesNo | Want::Other => false,
    }
}
fn when_shape(s: &str) -> bool {
    let w = words_of(s);
    for (i, x) in w.iter().enumerate() {
        let t = x.text.as_str();
        if is_weekday(t) || DAY_WORD.contains(&t) || is_ordinal(t) {
            return true;
        }
        if is_month(t) && (t != "may" || near_number(&w, i)) {
            return true;
        }
        if clock(x, s) || ampm(x, s) {
            return true;
        }
        if matches!(t, "at" | "from" | "by") && w.get(i + 1).is_some_and(|n| hour(&n.text)) {
            return true;
        }
    }
    false
}
fn where_shape(s: &str) -> bool {
    let w = words_of(s);
    for (i, x) in w.iter().enumerate() {
        if PLACE.contains(&x.text.as_str()) {
            return true;
        }
        if matches!(x.text.as_str(), "at" | "in" | "on" | "near" | "to")
            && let Some(n) = w.get(i + 1)
            && capital(s, n)
            && !is_weekday(&n.text)
            && !is_month(&n.text)
        {
            return true;
        }
    }
    false
}
fn who_shape(s: &str) -> bool {
    let w = words_of(s);
    w.iter()
        .enumerate()
        .any(|(i, x)| i > 0 && x.text != "i" && capital(s, x) && !is_weekday(&x.text) && !is_month(&x.text))
}
fn money_shape(s: &str) -> bool {
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if matches!(c, '$' | '£' | '€' | '¥') && chars.peek().is_some_and(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    let w = words_of(s);
    for (i, x) in w.iter().enumerate() {
        if numeric(&x.text) {
            if w.get(i + 1).is_some_and(|n| matches!(n.text.as_str(), "usd" | "eur" | "gbp")) {
                return true;
            }
            if s.get(x.end..).is_some_and(|r| r.starts_with('%')) {
                return true;
            }
        }
        if matches!(x.text.as_str(), "costs" | "cost" | "price" | "paid" | "pay" | "payable")
            && w.get(i + 1..).is_some_and(|rest| rest.iter().take(4).any(|n| numeric(&n.text)))
        {
            return true;
        }
    }
    false
}
fn many_shape(s: &str) -> bool {
    words_of(s).iter().any(|x| {
        numeric(&x.text)
            || matches!(
                x.text.as_str(),
                "one" | "two" | "three" | "four" | "five" | "six" | "seven" | "eight" | "nine" | "ten" | "eleven" | "twelve" | "twenty" | "thirty" | "hundred" | "dozen"
            )
    })
}
/// A clock time ("09:40") written at this word.
fn clock(x: &Word, s: &str) -> bool {
    clock_end(&x.text, s, x.end).is_some()
}
/// A number with "am" or "pm" ("2 PM", "2pm").
fn ampm(x: &Word, s: &str) -> bool {
    fused_ampm(&x.text) || (hour(&x.text) && ampm_end(s, x.end).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn want_reads_the_first_words() {
        assert_eq!(want("when is the cake ready?"), Want::When);
        assert_eq!(want("Where do I pick up the cake?"), Want::Where);
        assert_eq!(want("who is driving on Saturday?"), Want::Who);
        assert_eq!(want("how much is the class trip?"), Want::HowMuch);
        assert_eq!(want("how many devices in March?"), Want::HowMany);
        assert_eq!(want("did Hana update the file?"), Want::YesNo);
        assert_eq!(want("cake"), Want::Other);
        assert_eq!(want("did I pay the gym?"), Want::HowMuch);
        assert_eq!(want(""), Want::Other);
    }

    #[test]
    fn questions_and_their_words() {
        assert!(is_question("when is the cake ready?"));
        assert!(is_question("where is the cake"));
        assert!(!is_question("cake bakery"));
        assert!(is_question("lunch?"));
        assert!(is_question("did you send it"));
        assert!(is_question("is the invoice attached"));
        assert!(is_question("can we meet tomorrow"));
        assert!(!is_question("from:dana pdf"));
        assert!(!is_question("what time"));
        assert_eq!(content_words("Where do I pick up the cake?"), ["pick", "up", "cake"]);
        assert_eq!(content_words("When does Dana's flight land?"), ["dana", "flight", "land"]);
        assert_eq!(content_words("what's the boiler service date"), ["boiler", "service"]);
    }

    #[test]
    fn owns_its_words() {
        assert_eq!(
            own_text("Thanks, see you then.\n\nOn Tue, 25 Nov 2026 at 09:12, Ana <ana@example.com> wrote:\n> Are we still on?"),
            "Thanks, see you then."
        );
        assert_eq!(own_text("Yes.\n-- \nJordan\nFieldnote"), "Yes.");
        assert_eq!(
            own_text("Monday works.\nOn Tue, 25 Nov 2026, Ana\nwrote:\nTuesday then?"),
            "Monday works."
        );
        assert_eq!(own_text("See below.\n\nFrom: Ana\nSent: Tuesday\nDate: 2 December\nSubject: cake"), "See below.");
    }

    #[test]
    fn sentences_end_where_they_should() {
        let t = "Median sync time dropped from 2.1 s to 1.4 s. The 95th percentile barely moved.";
        let r = sentences(t);
        assert_eq!(r.len(), 2);
        assert_eq!(&t[r[0].clone()], "Median sync time dropped from 2.1 s to 1.4 s.");
        assert_eq!(&t[r[1].clone()], "The 95th percentile barely moved.");
        let list = "Two things.\n- the cake\n- the candles";
        assert_eq!(sentences(list).len(), 3);
        let numbered = "Steps:\n1. One.\n2) Two.";
        let n = sentences(numbered);
        assert_eq!(n.len(), 3);
        assert_eq!(&numbered[n[1].clone()], "1. One.");
        let plain = "Mr. Ellis asked. He said \"fine.\" Then left.";
        assert_eq!(sentences(plain).len(), 3);
    }

    #[test]
    fn the_best_answers() {
        let text = "Can you pick up the cake on Saturday morning? It's at the bakery on Mill Road, ready from 9. I've paid already, it's under Ellis.";
        assert_eq!(
            answer_sentence(&[text], &content_words("where is the cake?"), Want::Where),
            Some((0, "It's at the bakery on Mill Road, ready from 9.".into()))
        );
        assert!(answer_sentence(&[text], &content_words("when is the cake ready?"), Want::When).is_some());
        let passage = best_passage(text, &content_words("who paid for the cake?"), Want::Who, 300);
        assert!(passage.as_ref().is_some_and(|(s, _)| s.contains("cake")));
        assert!(best_passage("Nothing relevant here.", &["cake".into()], Want::Where, 100).is_none());
    }

    #[test]
    fn asks_and_the_last_ask() {
        assert!(asks("Thai place or the new ramen counter? I can do 12:30."));
        assert!(!asks("Pinned and removed the retry. Twelve green runs in a row."));
        assert!(!asks("Thursday works, someone will be home. Thanks for sorting it."));
        assert!(asks("I'm in. Send me the details whenever."));
        assert!(!asks("Brilliant, see you Sunday."));
        assert_eq!(
            last_ask("Perfect. The party starts at 4 so that's plenty of time. Can you also grab candles? We have none, and seven is the number this year."),
            Some("Can you also grab candles?".into())
        );
        assert_eq!(last_ask("Just the invoice, nothing else."), None);
    }

    #[test]
    fn facts_as_written() {
        assert_eq!(
            facts("Class 3 will visit the Riverside Museum on Wednesday 10 December. Please complete the attached consent form and return it by Friday 5 December. The trip costs £8, payable through the school payments page."),
            ["Wednesday 10 December", "Friday 5 December", "£8"]
        );
        assert_eq!(
            facts("Just a reminder of your check-up on Tuesday 2 December at 09:40."),
            ["Tuesday 2 December at 09:40"]
        );
        assert!(facts("Median sync time dropped from 2.1 s to 1.4 s after the 4.13 release.").is_empty());
        assert_eq!(facts("Flight lands 2pm, 14 Dec, and the taxi is 120 USD."), ["2pm", "14 Dec", "120 USD"]);
    }

    #[test]
    fn nothing_panics() {
        let long = "x".repeat(100_000);
        for text in ["", "?", "🙂🙂🙂", "日本語の文章です。次の文。", long.as_str()] {
            let words = content_words(text);
            let _ = want(text);
            let _ = is_question(text);
            let _ = own_text(text);
            let _ = sentences(text);
            let _ = hits(text, &words);
            let _ = best_passage(text, &words, Want::When, 200);
            let _ = answer_sentence(&[text], &words, Want::Where);
            let _ = asks(text);
            let _ = last_ask(text);
            let _ = facts(text);
        }
    }
}
