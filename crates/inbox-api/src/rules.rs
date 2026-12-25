//! Autopilot rules: a sentence the person typed ("when a receipt arrives, label it Receipts and
//! mark it done") kept as conditions and actions, and matched against new mail by plain comparison
//! on this Mac, with no model per message. A rule only does what can be undone: a label, Done, a
//! star, read, a reminder. The engine keeps the rules and runs them where it fetches the mail; the
//! app reads a sentence with [`read`] as it's typed and shows a rule back with
//! [`describe_when`] and [`describe_action`].
use crate::Key;
use serde::{Deserialize, Serialize};

/// What kind of mail a conversation was filed as (the store's bundle).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MailKind {
    #[default]
    Person,
    Receipt,
    Delivery,
    Newsletter,
    Notification,
    Promotion,
    Social,
}
impl MailKind {
    pub const ALL: [MailKind; 7] = [MailKind::Person, MailKind::Receipt, MailKind::Delivery, MailKind::Newsletter, MailKind::Notification, MailKind::Promotion, MailKind::Social];
    /// The bundle's name as the store keeps it (`filing.bundle`, `scope_slot.kind`).
    pub fn bundle(self) -> &'static str {
        match self {
            MailKind::Person => "People",
            MailKind::Receipt => "Receipts",
            MailKind::Delivery => "Deliveries",
            MailKind::Newsletter => "Newsletters",
            MailKind::Notification => "Notifications",
            MailKind::Promotion => "Promotions",
            MailKind::Social => "Social",
        }
    }
    /// A bundle's name back; anything else is mail from a person.
    pub fn from_bundle(bundle: &str) -> MailKind {
        MailKind::ALL.into_iter().find(|k| k.bundle() == bundle).unwrap_or_default()
    }
    /// How a rule names it after "When": "A receipt", "A newsletter", "Mail from a person".
    pub fn name(self) -> &'static str {
        match self {
            MailKind::Person => "Mail from a person",
            MailKind::Receipt => "A receipt",
            MailKind::Delivery => "A delivery update",
            MailKind::Newsletter => "A newsletter",
            MailKind::Notification => "A notification",
            MailKind::Promotion => "A promotion",
            MailKind::Social => "A social update",
        }
    }
}

/// One thing a message must be for a rule to act on it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "is", content = "value", rename_all = "camelCase")]
pub enum Condition {
    /// The sender's address or name contains this, ignoring case: "github.com", "Stripe".
    From(String),
    /// An address it came to (To or Cc) contains this, ignoring case.
    To(String),
    /// The subject contains this, ignoring case.
    Subject(String),
    /// The subject or the start of the text contains this, ignoring case.
    Words(String),
    /// It was filed as this kind of mail.
    Kind(MailKind),
    /// It came through a mailing list (List-Id) or offers a way to unsubscribe.
    List,
    /// It has a file attached.
    Attachment,
    /// Deterministic cold-sales outreach (first-time external sender with 0 prior replies +
    /// outreach opt-out phrase / tracking pixel / known outbound sales mailer header).
    Outreach,
}

/// One thing a rule does, each of it undoable.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "do", content = "value", rename_all = "camelCase")]
pub enum Action {
    /// Put the label of this name on (a Gmail account); on a folder account, move it to the folder
    /// of this name.
    Label(String),
    /// Mark done: out of the inbox.
    Done,
    Star,
    /// Mark as read.
    Read,
    /// Remind me: out of the inbox until this time, said as a person says it ("tomorrow 9", "in 3
    /// days", "monday"), read when the rule acts (`LocalClock::parse_when`).
    Remind(String),
    /// Quiet to Other split (never Spam or Trash, so nothing is lost).
    Quiet,
}

/// A rule as kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// The client's own uuid: put again with it, the same rule.
    pub id: String,
    /// The sentence as the person typed it; empty when it was built by hand.
    pub said: String,
    /// Every one must hold. A rule with none matches nothing.
    pub when: Vec<Condition>,
    /// Done in this order.
    pub then: Vec<Action>,
    /// Only this account's mail; None: every account's.
    pub account: Option<String>,
    pub on: bool,
    /// The client's count: a put with an older one changes nothing.
    pub revision: i64,
    /// When it was last changed (UTC ms), as the engine kept it.
    pub changed_ms: i64,
}

/// What a rule is matched against: one message, as it arrived.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub from_name: String,
    pub from_address: String,
    /// The addresses it came to (To and Cc).
    pub to: Vec<String>,
    pub subject: String,
    pub kind: MailKind,
    /// It came through a list (List-Id) or offers List-Unsubscribe.
    pub list: bool,
    pub attachment: bool,
    /// The start of its text (up to 2,000 characters), or empty when it isn't here.
    pub text: String,
    /// Deterministic cold-sales outreach heuristic verdict (zero AI).
    pub cold_outreach: bool,
}

/// One time a rule acted, over one conversation or many.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleRun {
    /// The run's own seq: its first conversation's.
    pub seq: i64,
    /// The rule's id.
    pub rule: String,
    pub key: Key,
    pub subject: String,
    /// Who it was from: their name, else their address.
    pub from: String,
    pub at_ms: i64,
    /// What it did, in order (only the actions that changed something).
    pub did: Vec<Action>,
    pub undone: bool,
    /// It can still be undone (not undone, and less than a day old).
    pub undoable: bool,
    /// How many conversations it touched.
    #[serde(default)]
    pub conversations: usize,
}

/// The rules kept here and what they did lately.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Autopilot {
    /// Oldest first.
    pub rules: Vec<Rule>,
    /// Newest first.
    pub runs: Vec<RuleRun>,
}

/// A dry run: what a rule's conditions match in the inboxes now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleMatches {
    /// Newest first, at most [`MATCHES_SHOWN`].
    pub keys: Vec<Key>,
    /// How many conversations match in all of those looked at.
    pub total: usize,
    /// How many conversations were looked at (the inboxes' newest, at most [`DRY_RUN_SCAN`]).
    pub scanned: usize,
}
/// How many matches a dry run names.
pub const MATCHES_SHOWN: usize = 50;
/// How many of the inboxes' newest conversations a dry run looks at.
pub const DRY_RUN_SCAN: usize = 2000;

/// A sentence read as a rule: what was understood, and what wasn't.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub when: Vec<Condition>,
    pub then: Vec<Action>,
    /// Phrases of the sentence that were not understood, as typed ("delete it").
    pub unread: Vec<String>,
}

/// Read a sentence as a rule, by plain rules of English (no model). See the tests for what it reads.
pub fn read(sentence: &str) -> Reading {
    let said = normalise(sentence);
    if said.is_empty() {
        return Reading::default();
    }
    let Some((when, then)) = halves(&said) else {
        return Reading { when: Vec::new(), then: Vec::new(), unread: vec![said] };
    };
    let (when, mut unread) = conditions(&when);
    let then = actions(&then, &mut unread);
    Reading { when, then, unread }
}

/// The sentence as read: curly quotes made straight, any run of whitespace one space.
fn normalise(sentence: &str) -> String {
    let mut said = String::with_capacity(sentence.len());
    let mut space = false;
    for c in sentence.trim().chars() {
        match c {
            '“' | '”' => {
                said.push('"');
                space = false;
            }
            '‘' | '’' => {
                said.push('\'');
                space = false;
            }
            c if c.is_whitespace() => space = true,
            c => {
                if space {
                    said.push(' ');
                }
                space = false;
                said.push(c);
            }
        }
    }
    said
}

/// The words of a sentence.
fn words(said: &str) -> Vec<String> {
    said.split_whitespace().map(ToOwned::to_owned).collect()
}

/// A word as matched: lower case, without the punctuation around it.
fn bare(word: &str) -> String {
    word.trim_matches(|c: char| c.is_ascii_punctuation()).to_lowercase()
}

/// A value as kept: no quotes around it, no punctuation after it.
fn clean(value: &str) -> String {
    let mut value = value.trim().trim_matches(['"', '\'']);
    loop {
        let cut = value.trim_end_matches(['.', ',', ';', ':', '!', '?']).trim_end_matches(['"', '\'']).trim_end();
        if cut.len() == value.len() {
            return cut.to_owned();
        }
        value = cut;
    }
}

/// Where the when-part ends and the then-part begins, or None when the sentence says nothing known.
fn halves(said: &str) -> Option<(String, String)> {
    let ws = words(said);
    let first = ws.first()?;
    let opening = matches!(bare(first).as_str(), "when" | "whenever" | "if" | "for");
    let start = if opening { first.len() } else { 0 };
    if let Some((at, len)) = separator(&said[start..]) {
        let at = start + at;
        return Some((said[start..at].trim().to_owned(), said[at + len..].trim().to_owned()));
    }
    if opening {
        return Some((said[start..].trim().to_owned(), String::new()));
    }
    verb_first(&ws)
}

/// The punctuation that ends the when-part: a comma, semicolon, colon, arrow, or the word "then".
/// A colon after "subject" is the subject's own ("subject: invoice"), not the end of the when-part.
fn separator(said: &str) -> Option<(usize, usize)> {
    let bytes = said.as_bytes();
    for (at, c) in said.char_indices() {
        match c {
            ',' | ';' => return Some((at, 1)),
            ':' if !after_subject(&said[..at]) => return Some((at, 1)),
            '→' => return Some((at, c.len_utf8())),
            '-' if bytes.get(at + 1) == Some(&b'>') => return Some((at, 2)),
            _ => {}
        }
        let then = bytes.get(at..at + 4).is_some_and(|b| b.eq_ignore_ascii_case(b"then"));
        let before = at == 0 || bytes[at - 1].is_ascii_whitespace();
        let after = bytes.get(at + 4).is_none_or(|b| b.is_ascii_whitespace());
        if then && before && after {
            return Some((at, 4));
        }
    }
    None
}

/// Whether the text before a colon is "subject".
fn after_subject(before: &str) -> bool {
    let before = before.trim_end().to_lowercase();
    match before.strip_suffix("subject") {
        Some(rest) => rest.is_empty() || rest.ends_with(char::is_whitespace),
        None => false,
    }
}

/// A sentence that starts with the action ("archive promotions"): the mail it names, and the action.
fn verb_first(ws: &[String]) -> Option<(String, String)> {
    let verb = bare(ws.first()?);
    let rest = &ws[1..];
    match verb.as_str() {
        "archive" | "star" | "quiet" => Some((rest.join(" "), verb)),
        "mark" => {
            let last = bare(rest.last()?);
            if !matches!(last.as_str(), "read" | "done") {
                return None;
            }
            let mut cut = rest.len() - 1;
            if cut > 0 && bare(&rest[cut - 1]) == "as" {
                cut -= 1;
            }
            Some((rest[..cut].join(" "), format!("mark {}", rest[cut..].join(" "))))
        }
        "snooze" => {
            let cue = ws.iter().rposition(|w| matches!(bare(w).as_str(), "until" | "till" | "to" | "for"))?;
            if cue < 2 {
                return None;
            }
            Some((ws[1..cue].join(" "), format!("snooze {}", ws[cue..].join(" "))))
        }
        "remind" => {
            if bare(rest.first()?) != "me" {
                return None;
            }
            let mut at = 2;
            if ws.get(at).is_some_and(|w| bare(w) == "about") {
                at += 1;
            }
            if ws.get(at).is_some_and(|w| is_pronoun(w)) {
                at += 1;
            }
            let left = &ws[at..];
            if left.len() < 2 {
                return None;
            }
            let cut = (1..left.len()).find(|&k| is_time(&left[k])).unwrap_or(left.len() - 1);
            Some((left[..cut].join(" "), format!("remind me {}", left[cut..].join(" "))))
        }
        "label" | "tag" | "file" | "put" | "move" => {
            let connectors: &[&str] = match verb.as_str() {
                "label" | "tag" => &["as", "with"],
                "file" => &["under", "in", "into"],
                "put" => &["in", "into"],
                _ => &["to", "into"],
            };
            match rest.iter().position(|w| connectors.contains(&bare(w).as_str())) {
                Some(cut) if cut > 0 && cut + 1 < rest.len() => Some((rest[..cut].join(" "), format!("{verb} {}", rest[cut..].join(" ")))),
                _ => Some((String::new(), format!("{verb} {}", rest.join(" ")))),
            }
        }
        _ => None,
    }
}

/// Whether a word stands in for the mail itself ("label it Receipts").
fn is_pronoun(word: &str) -> bool {
    matches!(bare(word).as_str(), "it" | "them" | "this" | "these")
}

/// Whether a word starts the reminder's words ("remind me about invoices tomorrow 9").
fn is_time(word: &str) -> bool {
    matches!(
        word,
        "tomorrow" | "today" | "tonight" | "noon" | "midnight" | "monday" | "tuesday" | "wednesday" | "thursday" | "friday" | "saturday" | "sunday" | "in" | "at" | "next" | "this" | "weekend"
    )
}

/// What a when-part says, in the order it says it, and the words it did not understand.
fn conditions(when: &str) -> (Vec<Condition>, Vec<String>) {
    let ws = words(when);
    let mut found: Vec<Condition> = Vec::new();
    let mut unread: Vec<String> = Vec::new();
    let mut gap: Vec<String> = Vec::new();
    let mut at = 0;
    while at < ws.len() {
        if let Some((condition, used)) = condition_at(&ws, at) {
            flush(&mut gap, &mut unread);
            if !found.contains(&condition) {
                found.push(condition);
            }
            at += used;
        } else if let Some(used) = skipped_at(&ws, at) {
            flush(&mut gap, &mut unread);
            at += used;
        } else if filler(&bare(&ws[at])) {
            flush(&mut gap, &mut unread);
            at += 1;
        } else {
            gap.push(ws[at].clone());
            at += 1;
        }
    }
    flush(&mut gap, &mut unread);
    (found, unread)
}

/// End the run of words not understood, if there is one.
fn flush(gap: &mut Vec<String>, unread: &mut Vec<String>) {
    if !gap.is_empty() {
        unread.push(gap.join(" "));
        gap.clear();
    }
}

/// "cold sales outreach", "cold outreach", "cold sales".
const COLD_OUTREACH: [&[&str]; 4] = [
    &["cold", "sales", "outreach"],
    &["cold", "sales", "email"],
    &["cold", "outreach"],
    &["cold", "sales"],
];

/// What condition starts at this word, and how many words it takes.
fn condition_at(words: &[String], at: usize) -> Option<(Condition, usize)> {
    if let Some(used) = said_at(words, at, &COLD_OUTREACH) {
        return Some((Condition::Outreach, used));
    }
    // A list before "from": "from a list" is the list itself, not a sender called "a".
    if let Some(used) = said_at(words, at, &LISTS) {
        return Some((Condition::List, used));
    }
    if let Some((kind, used)) = kind_at(words, at) {
        return Some((Condition::Kind(kind), used));
    }
    if is_word(words, at, "invoice") || is_word(words, at, "invoices") {
        return Some((Condition::Words("invoice".to_owned()), 1));
    }
    if let Some((condition, used)) = from_at(words, at) {
        return Some((condition, used));
    }
    if let Some((condition, used)) = to_at(words, at) {
        return Some((condition, used));
    }
    if let Some((condition, used)) = subject_at(words, at) {
        return Some((condition, used));
    }
    if let Some((condition, used)) = words_at(words, at) {
        return Some((condition, used));
    }
    said_at(words, at, &ATTACHED).map(|used| (Condition::Attachment, used))
}

/// How many words of "arrives", "comes in", "it's" or "i get" sit at this word.
fn skipped_at(words: &[String], at: usize) -> Option<usize> {
    said_at(words, at, &SKIPPED)
}

/// Words that say mail is coming, or that the person gets it: "arrives", "comes in", "i get".
const SKIPPED: [&[&str]; 22] = [
    &["comes", "in"],
    &["come", "in"],
    &["is", "received"],
    &["shows", "up"],
    &["gets", "here"],
    &["i", "receive"],
    &["we", "get"],
    &["i", "get"],
    &["it", "is"],
    &["it's"],
    &["there's"],
    &["arrives"],
    &["arrive"],
    &["comes"],
    &["lands"],
    &["come"],
    &["land"],
    &["shows"],
    &["show"],
    &["gets"],
    &["get"],
    &["received"],
];

/// "with an attachment", "has attachments".
const ATTACHED: [&[&str]; 7] = [
    &["that", "has", "an", "attachment"],
    &["with", "an", "attachment"],
    &["has", "an", "attachment"],
    &["with", "attachments"],
    &["with", "files"],
    &["has", "attachments"],
    &["with", "a", "file"],
];

/// "mailing lists", "a list", "list mail", "sent to a list", "from a list".
const LISTS: [&[&str]; 6] = [&["sent", "to", "a", "list"], &["from", "a", "list"], &["mailing", "lists"], &["mailing", "list"], &["list", "mail"], &["a", "list"]];

/// What each kind of mail is called, with the words that name it.
const KINDS: &[(MailKind, &str)] = &[
    (MailKind::Person, "mail from a person"),
    (MailKind::Person, "mail from people"),
    (MailKind::Person, "from a person"),
    (MailKind::Person, "from people"),
    (MailKind::Person, "personal mail"),
    (MailKind::Delivery, "delivery update"),
    (MailKind::Delivery, "delivery updates"),
    (MailKind::Delivery, "shipping update"),
    (MailKind::Delivery, "shipping updates"),
    (MailKind::Social, "social update"),
    (MailKind::Social, "social updates"),
    (MailKind::Social, "social notification"),
    (MailKind::Social, "social notifications"),
    (MailKind::Social, "social mail"),
    (MailKind::Promotion, "marketing email"),
    (MailKind::Promotion, "marketing emails"),
    (MailKind::Receipt, "order confirmation"),
    (MailKind::Receipt, "order confirmations"),
    (MailKind::Delivery, "delivery"),
    (MailKind::Delivery, "deliveries"),
    (MailKind::Delivery, "package"),
    (MailKind::Delivery, "packages"),
    (MailKind::Delivery, "shipment"),
    (MailKind::Delivery, "shipments"),
    (MailKind::Receipt, "receipt"),
    (MailKind::Receipt, "receipts"),
    (MailKind::Receipt, "bill"),
    (MailKind::Receipt, "bills"),
    (MailKind::Newsletter, "newsletter"),
    (MailKind::Newsletter, "newsletters"),
    (MailKind::Newsletter, "digest"),
    (MailKind::Newsletter, "digests"),
    (MailKind::Notification, "notification"),
    (MailKind::Notification, "notifications"),
    (MailKind::Notification, "alert"),
    (MailKind::Notification, "alerts"),
    (MailKind::Promotion, "promotion"),
    (MailKind::Promotion, "promotions"),
    (MailKind::Promotion, "promo"),
    (MailKind::Promotion, "promos"),
    (MailKind::Promotion, "deal"),
    (MailKind::Promotion, "deals"),
    (MailKind::Promotion, "offer"),
    (MailKind::Promotion, "offers"),
    (MailKind::Promotion, "marketing"),
    (MailKind::Social, "social"),
];

/// The words that may come before a kind's own: "a receipt", "my newsletter".
const DETERMINERS: [&str; 6] = ["a", "an", "any", "my", "the", "new"];

/// The kind of mail named at this word, and how many words it takes.
fn kind_at(words: &[String], at: usize) -> Option<(MailKind, usize)> {
    let determiner = words.get(at).is_some_and(|w| DETERMINERS.contains(&bare(w).as_str()));
    let mut best: Option<(MailKind, usize)> = None;
    for (kind, phrase) in KINDS {
        let want: Vec<&str> = phrase.split(' ').collect();
        let start = at + usize::from(determiner);
        if starts(words, start, &want) && best.is_none_or(|(_, used)| used < want.len() + usize::from(determiner)) {
            best = Some((*kind, want.len() + usize::from(determiner)));
        }
    }
    best
}

/// "from X": who it is from, an address or one to three words.
fn from_at(words: &[String], at: usize) -> Option<(Condition, usize)> {
    if !is_word(words, at, "from") {
        return None;
    }
    let rest = &words[at + 1..];
    let (value, used) = match rest.first() {
        None => return None,
        Some(word) if word.starts_with('"') => {
            let end = quote_end(rest);
            (value_rest(&rest[..end]), end)
        }
        Some(word) if word.contains('@') || word.contains('.') => (clean(word), 1),
        Some(_) => {
            let end = rest.iter().take(3).position(|w| stop(&bare(w))).unwrap_or(rest.len().min(3));
            (clean(&rest[..end].join(" ")), end)
        }
    };
    if value.is_empty() {
        return None;
    }
    Some((Condition::From(value), 1 + used))
}

/// "to X", "sent to X", "addressed to X": an address it came to, and only an address.
fn to_at(words: &[String], at: usize) -> Option<(Condition, usize)> {
    let mut cue = at;
    if matches!(bare(words.get(cue)?).as_str(), "sent" | "addressed") && is_word(words, cue + 1, "to") {
        cue += 1;
    }
    if !is_word(words, cue, "to") {
        return None;
    }
    let value = clean(words.get(cue + 1)?);
    if !value.contains('@') {
        return None;
    }
    Some((Condition::To(value), cue + 2 - at))
}

/// "the subject contains X", "titled X", "with X in the subject".
fn subject_at(words: &[String], at: usize) -> Option<(Condition, usize)> {
    let word = words.get(at)?;
    let cue = bare(word);
    let mut after = at + 1;
    match cue.as_str() {
        "subject" => {
            if !word.ends_with(':') {
                let next = words.get(after);
                if !next.is_some_and(|w| w.starts_with(':') || matches!(bare(w).as_str(), "contains" | "has" | "includes" | "says" | "mentions" | "is")) {
                    return None;
                }
                after += 1;
            }
        }
        // "titled X": the words after it are the subject.
        "titled" => {}
        "with" => {
            let end = find(words, at + 1, &["in", "the", "subject"])?;
            let value = value_rest(&words[at + 1..end]);
            return (!value.is_empty()).then(|| (Condition::Subject(value), end + 3 - at));
        }
        _ => return None,
    }
    let (value, used) = value_to_stop(&words[after..]);
    if value.is_empty() {
        return None;
    }
    Some((Condition::Subject(value), after - at + used))
}

/// "mentions X", "contains X", "about X": the words it says.
fn words_at(words: &[String], at: usize) -> Option<(Condition, usize)> {
    if !matches!(bare(words.get(at)?).as_str(), "mentions" | "mentioning" | "contains" | "containing" | "says" | "saying" | "about") {
        return None;
    }
    let (value, used) = value_to_stop(&words[at + 1..]);
    if value.is_empty() {
        return None;
    }
    Some((Condition::Words(value), 1 + used))
}

/// A value after a cue like "contains": a quoted phrase, else the words up to a stop word.
fn value_to_stop(words: &[String]) -> (String, usize) {
    match words.first() {
        None => (String::new(), 0),
        Some(first) if first.starts_with('"') => {
            let end = quote_end(words);
            (value_rest(&words[..end]), end)
        }
        Some(_) => {
            let end = words.iter().position(|w| stop(&bare(w))).unwrap_or(words.len());
            (clean(&words[..end].join(" ")), end)
        }
    }
}

/// The words as one value: a quoted phrase, or all of them, without the quotes around it.
fn value_rest(words: &[String]) -> String {
    let Some(first) = words.first() else {
        return String::new();
    };
    let Some(open) = first.strip_prefix('"') else {
        return clean(&words.join(" "));
    };
    if let Some(close) = open.strip_suffix('"').filter(|close| !close.is_empty()) {
        return clean(close);
    }
    let mut value = open.to_owned();
    for word in &words[1..] {
        value.push(' ');
        value.push_str(word);
    }
    clean(&value)
}

/// How many words a quoted phrase at the start takes, its quotes included.
fn quote_end(words: &[String]) -> usize {
    let Some(first) = words.first() else {
        return 0;
    };
    if first.starts_with('"') {
        if first.len() > 1 && first.ends_with('"') {
            return 1;
        }
        if let Some(end) = words[1..].iter().position(|w| w.ends_with('"')) {
            return end + 2;
        }
    }
    words.len()
}

/// The words a value stops at, an arrival among them ("from Stripe arrive").
fn stop(word: &str) -> bool {
    matches!(
        word,
        "and" | "or" | "with" | "about" | "to" | "that" | "which" | "who" | "is" | "has" | "mentioning" | "containing" | "saying" | "in" | "on" | "arrive" | "arrives" | "come" | "comes" | "land" | "lands" | "show" | "shows" | "get" | "gets" | "received"
    )
}

/// Words that say nothing about which mail a rule is for.
fn filler(word: &str) -> bool {
    matches!(word, "mail" | "email" | "emails" | "message" | "messages" | "anything" | "something" | "everything" | "any" | "a" | "an" | "the" | "new" | "it" | "one" | "and" | "that" | "which" | "is")
}

/// Whether these words are at this word, ignoring case and the punctuation around them.
fn starts(words: &[String], at: usize, want: &[&str]) -> bool {
    words.len() >= at + want.len() && want.iter().enumerate().all(|(i, w)| bare(&words[at + i]) == *w)
}

/// Whether this word is exactly one word.
fn is_word(words: &[String], at: usize, want: &str) -> bool {
    starts(words, at, &[want])
}

/// Where these words appear at or after this one.
fn find(words: &[String], from: usize, want: &[&str]) -> Option<usize> {
    (from..=words.len().saturating_sub(want.len())).find(|&at| starts(words, at, want))
}

/// The first of these phrases at this word, as how many words it takes.
fn said_at(words: &[String], at: usize, table: &[&[&str]]) -> Option<usize> {
    table.iter().find(|want| starts(words, at, want)).map(|want| want.len())
}

/// What a then-part does, in the order it says it, and the phrases it did not understand.
fn actions(then: &str, unread: &mut Vec<String>) -> Vec<Action> {
    let mut out: Vec<Action> = Vec::new();
    for phrase in phrases(then) {
        let phrase = drop_leading(phrase);
        if phrase.is_empty() {
            continue;
        }
        match action(&phrase) {
            Some(action) => {
                if !out.contains(&action) {
                    out.push(action);
                }
            }
            None => unread.push(phrase.join(" ")),
        }
    }
    out
}

/// The phrases of a then-part: split at a comma, semicolon, "&", "and" and "then".
fn phrases(then: &str) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    for part in then.split([',', ';', '&']) {
        let mut phrase: Vec<String> = Vec::new();
        for word in words(part) {
            if matches!(bare(&word).as_str(), "and" | "then") {
                if !phrase.is_empty() {
                    out.push(std::mem::take(&mut phrase));
                }
            } else {
                phrase.push(word);
            }
        }
        if !phrase.is_empty() {
            out.push(phrase);
        }
    }
    out
}

/// A phrase without the "and", "then" or "also" that joined it to the one before.
fn drop_leading(mut phrase: Vec<String>) -> Vec<String> {
    while phrase.first().is_some_and(|w| matches!(bare(w).as_str(), "and" | "then" | "also")) {
        phrase.remove(0);
    }
    phrase
}

/// What action a phrase is, if it is one.
fn action(phrase: &[String]) -> Option<Action> {
    let verb = bare(phrase.first()?);
    let rest = &phrase[1..];
    match verb.as_str() {
        "label" | "tag" => label(rest, &["as", "with"]),
        "file" => label(rest, &["under", "in", "into"]),
        "put" => label(rest, &["in", "into"]),
        "quiet" if alone(phrase) => Some(Action::Quiet),
        "move" if is_phrase(phrase, "move to other") || is_phrase(phrase, "move it to other") => Some(Action::Quiet),
        "move" => label(rest, &["to", "into"]),
        "archive" if alone(phrase) => Some(Action::Done),
        "star" | "flag" if alone(phrase) => Some(Action::Star),
        "mark" => {
            let mut at = 1;
            if phrase.get(at).is_some_and(|w| is_pronoun(w)) {
                at += 1;
            }
            if phrase.get(at).is_some_and(|w| bare(w) == "as") {
                at += 1;
            }
            if phrase.len() != at + 1 {
                return None;
            }
            match bare(phrase.get(at)?).as_str() {
                "read" => Some(Action::Read),
                "done" => Some(Action::Done),
                _ => None,
            }
        }
        "done" if is_phrase(phrase, "done") => Some(Action::Done),
        "skip" if is_phrase(phrase, "skip the inbox") => Some(Action::Done),
        "get" if is_phrase(phrase, "get it out of my|the inbox") => Some(Action::Done),
        "remind" => {
            let mut at = 1;
            if phrase.get(at).is_none_or(|w| bare(w) != "me") {
                return None;
            }
            at += 1;
            if phrase.get(at).is_some_and(|w| bare(w) == "about") {
                at += 1;
            }
            if phrase.get(at).is_some_and(|w| is_pronoun(w)) {
                at += 1;
            }
            let when = clean(&phrase[at..].join(" "));
            if when.is_empty() {
                None
            } else {
                Some(Action::Remind(when))
            }
        }
        "snooze" => {
            let mut at = 1;
            if phrase.get(at).is_some_and(|w| is_pronoun(w)) {
                at += 1;
            }
            let when = match bare(phrase.get(at)?).as_str() {
                "until" | "till" | "to" => clean(&phrase[at + 1..].join(" ")),
                "for" if is_span(&phrase[at + 1..]) => format!("in {}", clean(&phrase[at + 1..].join(" "))),
                _ => return None,
            };
            if when.is_empty() {
                None
            } else {
                Some(Action::Remind(when))
            }
        }
        _ => None,
    }
}

/// "label it X": the label X, after the verb's optional "it" and "as" or "with".
fn label(rest: &[String], connectors: &[&str]) -> Option<Action> {
    let mut at = 0;
    if rest.first().is_some_and(|w| is_pronoun(w)) {
        at += 1;
    }
    if rest.get(at).is_some_and(|w| connectors.contains(&bare(w).as_str())) {
        at += 1;
    }
    let name = value_rest(&rest[at..]);
    if name.is_empty() {
        None
    } else {
        Some(Action::Label(name))
    }
}

/// Whether a phrase is just its verb, maybe with "it" or "them".
fn alone(phrase: &[String]) -> bool {
    phrase.len() == 1 || (phrase.len() == 2 && is_pronoun(&phrase[1]))
}

/// Whether a phrase is exactly these words, where "a|b" is either.
fn is_phrase(phrase: &[String], want: &str) -> bool {
    let want: Vec<&str> = want.split(' ').collect();
    want.len() == phrase.len() && want.iter().zip(phrase).all(|(one, got)| one.split('|').any(|one| one == bare(got)))
}

/// Whether these words are a span like "3 days" or "2 hours".
fn is_span(words: &[String]) -> bool {
    let (Some(count), Some(unit)) = (words.first().map(|w| bare(w)), words.get(1).map(|w| bare(w))) else {
        return false;
    };
    !count.is_empty() && count.chars().all(|c| c.is_ascii_digit()) && matches!(unit.as_str(), "day" | "days" | "hour" | "hours" | "week" | "weeks")
}

/// Whether `said` names this address and no other: "info@shop.co" is not "info@shop.com", nor
/// "news@x.com" "goodnews@x.com". One said in part ("billing@example") is any that go on from there.
fn is_address(address: &str, said: &str) -> bool {
    let (address, said) = (address.to_lowercase(), said.trim().to_lowercase());
    let whole = said.rsplit_once('@').is_some_and(|(_, domain)| domain.contains('.'));
    address.match_indices(&said).any(|(at, _)| {
        let goes_on = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '+');
        !address[..at].ends_with(goes_on) && !(whole && address[at + said.len()..].starts_with(goes_on))
    })
}

/// Whether a message is one the conditions describe: every one holds, and there is at least one.
pub fn matches(when: &[Condition], f: &Facts) -> bool {
    fn has(hay: &str, needle: &str) -> bool {
        let n = needle.trim().trim_start_matches('@').to_lowercase();
        !n.is_empty() && hay.to_lowercase().contains(&n)
    }
    !when.is_empty()
        && when.iter().all(|c| match c {
            Condition::From(x) if x.trim().find('@').is_some_and(|at| at > 0) => is_address(&f.from_address, x) || has(&f.from_name, x),
            Condition::From(x) => has(&f.from_address, x) || has(&f.from_name, x),
            Condition::To(x) => f.to.iter().any(|t| has(t, x)),
            Condition::Subject(x) => has(&f.subject, x),
            Condition::Words(x) => has(&f.subject, x) || has(&f.text, x),
            Condition::Kind(k) => f.kind == *k,
            Condition::List => f.list,
            Condition::Attachment => f.attachment,
            Condition::Outreach => f.cold_outreach,
        })
}

/// A condition as one line after "When": "From github.com", "A receipt".
pub fn describe_when(c: &Condition) -> String {
    match c {
        Condition::From(x) => format!("From {x}"),
        Condition::To(x) => format!("To {x}"),
        Condition::Subject(x) => format!("The subject has “{x}”"),
        Condition::Words(x) => format!("It mentions “{x}”"),
        Condition::Kind(k) => k.name().to_owned(),
        Condition::List => "Sent to a mailing list".to_owned(),
        Condition::Attachment => "It has a file attached".to_owned(),
        Condition::Outreach => "Cold sales outreach".to_owned(),
    }
}

/// An action as one line after "Then": "Label Receipts", "Mark done".
pub fn describe_action(a: &Action) -> String {
    match a {
        Action::Label(x) => format!("Label {x}"),
        Action::Done => "Mark done".to_owned(),
        Action::Star => "Star".to_owned(),
        Action::Read => "Mark as read".to_owned(),
        Action::Remind(x) => format!("Remind me {x}"),
        Action::Quiet => "Move to Other".to_owned(),
    }
}

/// What an action did, for the list of what rules did lately: "Labeled Receipts", "Marked done".
pub fn describe_did(a: &Action) -> String {
    match a {
        Action::Label(x) => format!("Labeled {x}"),
        Action::Done => "Marked done".to_owned(),
        Action::Star => "Starred".to_owned(),
        Action::Read => "Marked as read".to_owned(),
        Action::Remind(x) => format!("Reminder {x}"),
        Action::Quiet => "Moved to Other".to_owned(),
    }
}

/// A rule in one line for a list of rules: "A receipt → Label Receipts, mark done".
pub fn summary(when: &[Condition], then: &[Action]) -> String {
    let lower_first = |s: String| {
        let mut c = s.chars();
        match c.next() {
            Some(f) => f.to_lowercase().chain(c).collect(),
            None => s,
        }
    };
    let w: Vec<String> = when.iter().enumerate().map(|(i, c)| if i == 0 { describe_when(c) } else { lower_first(describe_when(c)) }).collect();
    let t: Vec<String> = then.iter().enumerate().map(|(i, a)| if i == 0 { describe_action(a) } else { lower_first(describe_action(a)) }).collect();
    format!("{} → {}", w.join(", "), t.join(", "))
}

/// Why a rule can't be turned on, when it can't.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleProblem {
    /// It has no condition, so it would match nothing (never everything).
    NoCondition,
    NoAction,
    /// A condition or action has no words where it needs them ("From" with nothing after it).
    Empty,
    /// A reminder's words aren't a time ahead.
    NotATime,
}

/// Whether a rule may be turned on. `when_ok` reads a reminder's words as a time (the caller's
/// clock: `|w| clock.parse_when(w).is_some()`).
pub fn problem(rule: &Rule, when_ok: impl Fn(&str) -> bool) -> Option<RuleProblem> {
    let blank = |s: &str| s.trim().is_empty();
    if rule.when.is_empty() {
        return Some(RuleProblem::NoCondition);
    }
    if rule.then.is_empty() {
        return Some(RuleProblem::NoAction);
    }
    let empty_when = rule.when.iter().any(|c| matches!(c, Condition::From(x) | Condition::To(x) | Condition::Subject(x) | Condition::Words(x) if blank(x)));
    let empty_then = rule.then.iter().any(|a| matches!(a, Action::Label(x) | Action::Remind(x) if blank(x)));
    if empty_when || empty_then {
        return Some(RuleProblem::Empty);
    }
    if rule.then.iter().any(|a| matches!(a, Action::Remind(x) if !when_ok(x))) {
        return Some(RuleProblem::NotATime);
    }
    None
}

/// Built-in Autopilot template id for the deterministic cold-sales outreach rule.
pub const COLD_SALES_TEMPLATE_ID: &str = "builtin-quiet-cold-sales";

/// Built-in toggleable Autopilot rule template that routes deterministic cold-sales outreach
/// to `Other` (never Spam or Trash).
pub fn cold_sales_template(on: bool) -> Rule {
    Rule {
        id: COLD_SALES_TEMPLATE_ID.to_owned(),
        said: "Quiet cold sales outreach".to_owned(),
        when: vec![Condition::Outreach],
        then: vec![Action::Quiet],
        account: None,
        on,
        revision: 1,
        changed_ms: 0,
    }
}

/// Deterministic signals extracted from headers, body and local history to detect cold sales
/// outreach with zero AI / LLM involvement.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutreachSignals {
    /// True if the user has previously written to this sender or replied in this thread.
    pub prior_reply: bool,
    /// True if the sender is on the same non-freemail domain as the user's own account.
    pub same_org: bool,
    /// Lowercased sender address.
    pub from_address: String,
    /// Raw or concatenated header hints (X-Mailer, Message-ID, List-Unsubscribe, Return-Path, etc.).
    pub headers: String,
    /// Subject line.
    pub subject: String,
    /// Plain-text body or preview (first few KB).
    pub text: String,
    /// Whether the message HTML contains a tracking pixel or known open-tracker.
    pub has_tracking_pixel: bool,
}

/// Known outbound sales sequencing mailers / header signatures.
const SALES_MAILERS: &[&str] = &[
    "apollo.io",
    "apollomail",
    "x-apollo-",
    "outreach.io",
    "x-outreach-",
    "salesloft.com",
    "x-salesloft-",
    "instantly.ai",
    "x-instantly-",
    "smartlead.ai",
    "x-smartlead-",
    "lemlist.com",
    "x-lemlist-",
    "woodpecker.co",
    "reply.io",
    "mailshake.com",
    "mixmax.com",
    "x-mixmax-",
    "yesware.com",
    "x-yesware-",
    "klenty.com",
    "amplemarket.com",
    "snov.io",
    "x-hs-sales",
    "sales.hubspot",
];

/// Explicit cold-outreach opt-out phrases in email bodies.
const OUTREACH_OPT_OUT: &[&str] = &[
    "opt out of future emails",
    "opt-out of future emails",
    "opt out of receiving",
    "stop receiving these emails",
    "stop receiving emails from me",
    "stop receiving",
    "unsubscribe from future emails",
    "let me know if you'd rather not hear",
    "let me know if you prefer not to hear",
    "if you'd rather not hear from me",
    "if you don't want to hear from me",
    "reply stop",
    "reply \"stop\"",
    "reply 'stop'",
    "remove me from your list",
    "no longer want to receive",
    "not the right person",
    "click here to opt out",
    "prefer not to be contacted",
];

/// Cold-outreach pitch phrases (only ever used alongside opt-out or tracking pixel, never alone).
const COLD_PITCH_CUES: &[&str] = &[
    "quick question",
    "15 minutes",
    "15-minute",
    "quick call",
    "quick chat",
    "book a demo",
    "schedule a quick",
    "bumping this",
    "circling back",
    "just following up",
    "reaching out because",
    "worth a quick",
    "open to a brief",
];

/// Pure deterministic cold-sales outreach classifier (zero AI).
///
/// Requires a first-time external sender (0 prior replies, not same org) PLUS either:
/// - a known outbound sales sequencer header/mailer (Apollo, Outreach, Salesloft, Instantly, Smartlead, etc.), OR
/// - an outreach opt-out phrase ("opt out of future emails", "stop receiving", etc.), OR
/// - a tracking pixel combined with a cold-outreach pitch cue.
pub fn is_cold_outreach(s: &OutreachSignals) -> bool {
    if s.prior_reply || s.same_org {
        return false;
    }
    let headers = s.headers.to_ascii_lowercase();
    let from = s.from_address.to_ascii_lowercase();
    let subject = s.subject.to_ascii_lowercase();
    let text = s.text.to_ascii_lowercase();

    let sales_mailer = SALES_MAILERS
        .iter()
        .any(|sig| headers.contains(sig) || from.contains(sig) || text.contains(sig));
    if sales_mailer {
        return true;
    }

    let opt_out = OUTREACH_OPT_OUT.iter().any(|p| text.contains(p));
    if opt_out {
        return true;
    }

    let pitch = COLD_PITCH_CUES
        .iter()
        .any(|p| subject.contains(p) || text.contains(p));
    s.has_tracking_pixel && pitch
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sentence, and what it reads as.
    type Case<'a> = (&'a str, &'a [Condition], &'a [Action], &'a [&'a str]);

    fn reading(when: &[Condition], then: &[Action], unread: &[&str]) -> Reading {
        Reading { when: when.to_vec(), then: then.to_vec(), unread: unread.iter().map(|u| (*u).to_owned()).collect() }
    }

    fn label(name: &str) -> Action {
        Action::Label(name.to_owned())
    }

    fn from(value: &str) -> Condition {
        Condition::From(value.to_owned())
    }

    fn to(value: &str) -> Condition {
        Condition::To(value.to_owned())
    }

    fn subject(value: &str) -> Condition {
        Condition::Subject(value.to_owned())
    }

    fn says(value: &str) -> Condition {
        Condition::Words(value.to_owned())
    }

    fn kind(kind: MailKind) -> Condition {
        Condition::Kind(kind)
    }

    #[test]
    fn reads_a_sentence_as_a_rule() {
        let cases: &[Case] = &[
            ("when a receipt arrives, label it Receipts and archive it", &[kind(MailKind::Receipt)], &[label("Receipts"), Action::Done], &[]),
            ("When a newsletter comes in, mark it read", &[kind(MailKind::Newsletter)], &[Action::Read], &[]),
            ("mail from github.com: label GitHub", &[from("github.com")], &[label("GitHub")], &[]),
            ("if it's from stripe.com and the subject contains invoice, star it and label it Invoices", &[from("stripe.com"), subject("invoice")], &[Action::Star, label("Invoices")], &[]),
            ("anything from noreply@linear.app → mark done", &[from("noreply@linear.app")], &[Action::Done], &[]),
            ("when a delivery update arrives, remind me tomorrow 9", &[kind(MailKind::Delivery)], &[Action::Remind("tomorrow 9".to_owned())], &[]),
            ("archive promotions", &[kind(MailKind::Promotion)], &[Action::Done], &[]),
            ("mark newsletters as read", &[kind(MailKind::Newsletter)], &[Action::Read], &[]),
            ("when mail with an attachment comes from Dana, star it", &[Condition::Attachment, from("Dana")], &[Action::Star], &[]),
            ("when something mentions \"quarterly report\", label it Reports", &[says("quarterly report")], &[label("Reports")], &[]),
            ("when a receipt arrives, delete it", &[kind(MailKind::Receipt)], &[], &["delete it"]),
            ("snooze notifications from sentry until monday", &[kind(MailKind::Notification), from("sentry")], &[Action::Remind("monday".to_owned())], &[]),
            ("when mail to billing@example.com arrives, label it Billing and mark it done", &[to("billing@example.com")], &[label("Billing"), Action::Done], &[]),
            ("when receipts from Stripe arrive, star it", &[kind(MailKind::Receipt), from("Stripe")], &[Action::Star], &[]),
            ("when mail from Ana shows up, star it", &[from("Ana")], &[Action::Star], &[]),
            ("when a package from Amazon lands, star it", &[kind(MailKind::Delivery), from("Amazon")], &[Action::Star], &[]),
            ("when mail from Ana come in, star it", &[from("Ana")], &[Action::Star], &[]),
            ("when mail sent to billing@example.com arrives, label it Billing", &[to("billing@example.com")], &[label("Billing")], &[]),
            ("when mail addressed to billing@example.com arrives, label it Billing", &[to("billing@example.com")], &[label("Billing")], &[]),
            ("sent to billing@example.com: label it Billing", &[to("billing@example.com")], &[label("Billing")], &[]),
            ("when mail sent to a list arrives, star it", &[Condition::List], &[Action::Star], &[]),
            ("mailing lists: mark read and archive", &[Condition::List], &[Action::Read, Action::Done], &[]),
            ("when an invoice arrives, label it \"Money in\"", &[says("invoice")], &[label("Money in")], &[]),
            ("", &[], &[], &[]),
            ("   ", &[], &[], &[]),
            ("hello there", &[], &[], &["hello there"]),
        ];
        for (said, when, then, unread) in cases {
            assert_eq!(read(said), reading(when, then, unread), "{said}");
        }
    }

    #[test]
    fn reads_a_sentence_of_my_own() {
        let cases: &[Case] = &[
            ("when the subject contains \"Q3 numbers\", label it Finance", &[subject("Q3 numbers")], &[label("Finance")], &[]),
            ("star mail from Ana", &[from("Ana")], &[Action::Star], &[]),
            ("when a bill arrives, snooze it for 3 days", &[kind(MailKind::Receipt)], &[Action::Remind("in 3 days".to_owned())], &[]),
            ("when a package arrives, get it out of my inbox", &[kind(MailKind::Delivery)], &[Action::Done], &[]),
            ("When it’s from Ana with a file, star it and label it \"From Ana\"", &[from("Ana"), Condition::Attachment], &[Action::Star, label("From Ana")], &[]),
        ];
        for (said, when, then, unread) in cases {
            assert_eq!(read(said), reading(when, then, unread), "{said}");
        }
    }

    // "when Ana or Ben writes" names no kind of mail and no sender, but the star is still read.
    #[test]
    fn reads_the_star_of_a_sentence_it_cannot_place() {
        assert_eq!(read("when Ana or Ben writes, star it").then, vec![Action::Star]);
    }

    #[test]
    fn read_never_panics() {
        const ODD: [&str; 20] = ["", " ", "\"", "'", "“", "”", "’", "it’s", ",", "...", ":", "→", "->", "then", "when", "if", "for", "archive", "label it", "subject:"];
        let long = "a".repeat(10_000);
        let mut said: Vec<String> = Vec::new();
        for a in ODD {
            for b in ODD {
                said.push(format!("{a} {b}"));
            }
        }
        said.push(format!("when from {long} arrives, star it"));
        said.push(format!("label it {long}"));
        said.push("когда придёт письмо, archive it".to_owned());
        said.push("when 邮件 到, star it".to_owned());
        for sentence in &said {
            let _ = read(sentence);
        }
    }

    #[test]
    fn cold_outreach_heuristic_matches_sales_and_protects_known_senders() {
        assert!(is_cold_outreach(&OutreachSignals {
            prior_reply: false,
            same_org: false,
            from_address: "rep@outbound.example".into(),
            headers: "X-Apollo-Sequence-Id: seq_123".into(),
            subject: "Quick question about Aplos Mail".into(),
            text: "Hello, wanted to reach out.".into(),
            has_tracking_pixel: false,
        }));
        assert!(is_cold_outreach(&OutreachSignals {
            prior_reply: false,
            same_org: false,
            from_address: "sdr@vendor.example".into(),
            headers: String::new(),
            subject: "Scaling your outbound".into(),
            text: "Hi there, if you want to opt out of future emails let me know.".into(),
            has_tracking_pixel: false,
        }));
        assert!(is_cold_outreach(&OutreachSignals {
            prior_reply: false,
            same_org: false,
            from_address: "rep@prospecting.example".into(),
            headers: String::new(),
            subject: "Quick question".into(),
            text: "Do you have 15 minutes this week?".into(),
            has_tracking_pixel: true,
        }));
        assert!(!is_cold_outreach(&OutreachSignals {
            prior_reply: true,
            same_org: false,
            from_address: "rep@outbound.example".into(),
            headers: "X-Outreach-Id: 999".into(),
            subject: "Quick question".into(),
            text: "opt out of future emails".into(),
            has_tracking_pixel: true,
        }));
        assert!(!is_cold_outreach(&OutreachSignals {
            prior_reply: false,
            same_org: true,
            from_address: "teammate@work.example".into(),
            headers: String::new(),
            subject: "Quick question".into(),
            text: "Do you have 15 minutes?".into(),
            has_tracking_pixel: true,
        }));
        assert!(!is_cold_outreach(&OutreachSignals {
            prior_reply: false,
            same_org: false,
            from_address: "friend@example.org".into(),
            headers: String::new(),
            subject: "Loved Aplos Mail!".into(),
            text: "Just tried the beta and wanted to say thanks.".into(),
            has_tracking_pixel: false,
        }));
        let tpl = cold_sales_template(true);
        assert_eq!(tpl.when, vec![Condition::Outreach]);
        assert_eq!(tpl.then, vec![Action::Quiet]);
    }

    /// Muting a newsletter takes that address's list mail, and nobody else's.
    #[test]
    fn an_address_is_that_address() {
        let from = |a: &str, list: bool| Facts { from_address: a.into(), list, ..Facts::default() };
        let when = [Condition::From("info@shop.co".into()), Condition::List];
        assert!(matches(&when, &from("Info@Shop.co", true)));
        assert!(!matches(&when, &from("info@shop.co", false)), "a receipt from it still comes through");
        for other in ["info@shop.com", "info@shop.co.uk", "moreinfo@shop.co", "more.info@shop.co"] {
            assert!(!matches(&when, &from(other, true)), "{other}");
        }
        // Said in part, as before.
        assert!(matches(&[Condition::From("billing@example".into())], &from("billing@example.com", false)));
        assert!(matches(&[Condition::From("@example.com".into())], &from("billing@example.com", false)));
        assert!(matches(&[Condition::From("example".into())], &from("billing@example.com", false)));
        // The rule a mute makes is one its own words say.
        for said in ["When mail sent to a list from the-daily.letter@news.x-ample.co.uk arrives, mark it read and done", "When mail from letter+a@x.example arrives, mark it read and done"] {
            assert_eq!(read(said).unread, Vec::<String>::new(), "{said}");
        }
    }
}
