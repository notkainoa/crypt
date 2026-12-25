//! Promises the person made in mail they sent: "I'll send it on Friday", "let me check and get
//! back to you". Read from their own words alone, by rules, on this computer: a sentence counts
//! only where they commit themselves ("I'll", "I will", "let me") to something they'd do for the
//! reader (send, check, call…), and never where it hangs on the reader ("if you like"), asks,
//! refuses or is only politeness. When in doubt it isn't one: being told you owe something you
//! don't is worse than a promise missed. The sentence is always kept, so what's shown can be
//! checked against what was written.
//!
//! Plain text and calendar days, std only: no store, no model, no I/O.

use crate::know_text::{self, Word, cut, words_of, written};
use crate::time::days_from_civil;

/// Something the person said they would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Promise {
    /// Their own words: the sentence, from where the promise begins, at most `QUOTE` characters.
    pub quote: String,
    /// The day it names, as days since 1970-01-01 in the person's zone; None where it names none.
    pub due: Option<i64>,
}

/// The longest quote kept, in characters.
const QUOTE: usize = 160;
/// Promises read from one message, at most: a message that seems to hold more is a plan.
const MOST: usize = 4;

/// What someone does for the person they write to. The first word after "I'll" (and any of
/// `BETWEEN`) is one of these, or it isn't a promise.
const DOES: &[&str] = &[
    "send", "resend", "share", "forward", "email", "mail", "message", "write", "call", "ring", "phone", "text", "ping", "follow", "check", "confirm", "ask", "find", "look", "review", "read", "sign", "pay",
    "transfer", "book", "order", "bring", "drop", "pick", "prepare", "draft", "finish", "finalise", "finalize", "update", "fix", "sort", "arrange", "organise", "organize", "set", "schedule", "add", "put", "post",
    "upload", "print", "return", "reply", "respond", "circle", "introduce", "intro", "connect", "chase", "handle", "submit", "complete", "copy", "speak", "talk", "remind", "collect", "deliver", "test", "revise",
    "correct", "invite", "reach", "raise", "file", "register", "cancel", "renew", "replace", "dig", "track", "pass", "provide", "supply", "ship", "refund", "reimburse", "investigate", "change", "remove", "get",
    "come", "let", "take", "have", "give", "make", "see", "do", "work", "run", "go", "pull", "grab", "hand", "report", "touch", "compile", "gather", "cover", "settle", "square", "mark", "push", "move", "start",
    "circulate", "wire", "process", "place", "reserve", "rotate", "swing",
];

/// Words that may stand between "I'll" and what's promised.
const BETWEEN: &[&str] = &["also", "then", "just", "definitely", "certainly", "gladly", "personally", "quickly", "try", "to", "and", "make", "sure", "be", "aim", "still", "now", "either", "first", "go", "ahead"];

/// Words before "I'll" that make it a guess, a wish or someone else's words.
const HEDGES: &[&str] = &["think", "hope", "maybe", "perhaps", "probably", "might", "unless", "wish", "suppose", "guess", "doubt", "whether", "said", "says", "assume", "promise me", "t promise", "not promise", "cannot promise", "never promise", "not sure"];

/// What comes before "and I'll": it hangs on the reader, whatever follows ("Say the word and I'll
/// send it").
const OFFERS: &[&str] = &[
    "say the word", "just say", "just ask", "feel free", "let me know", "let us know", "tell me", "give me a shout", "give me a call", "give me a ring", "drop me a line", "shout and", "text me", "call me", "ping me", "email me", "message me",
    // An invitation: what follows is how it will go, not something owed ("Come along on Sunday and
    // we'll put you in a boat").
    "come along", "come by", "come over", "come down", "come round", "come up", "come and", "join us", "drop in", "drop by", "pop in", "pop over", "pop round", "stop by", "swing by", "turn up",
    "whenever you", "when you re ready", "when you are ready", "once you re ready", "once you are ready", "anytime you", "any time you", "as long as you",
];

/// Whole phrases that begin as a promise does and aren't one.
const NOT_THESE: &[&str] = &[
    "let you go", "let you get", "let you decide", "let you know if", "let you two", "let you all", "let you both", "let them know if", "let you choose", "let you pick", "let you off", "let it go", "let that", "let you be",
    "get out of", "get used", "get going", "get there", "get home", "get in", "get the train", "get a taxi", "get a cab", "get on with", "get off", "get lunch", "get some rest", "get some sleep", "get to the point", "get up", "get by",
    "come along", "come by", "come over", "come with", "come to the", "come too", "come and", "come straight", "come in", "come down", "come up",
    "take the", "take it from", "take that as", "take your word", "take my", "take you up", "take a taxi", "take a cab", "take a break", "take a day", "take time", "take some time", "take it easy", "take it as", "take it slow",
    "have to", "have been", "have left", "have no", "have had", "have gone", "have finished",
    "give it a miss", "give that a miss", "give you that", "give up", "give way",
    "make it brief", "make it quick", "make it short", "make do", "make my", "make this", "make it to", "make it up",
    "see you", "see how", "see the", "see them", "see her", "see him", "see it", "see everyone", "see your", "see me",
    "do my best", "do the same", "do without", "do well", "do fine", "do so if",
    "go to", "go with", "go for", "go home", "go on", "go by", "go straight", "go there", "go away", "go now", "go and see", "go alone", "go back to",
    "look forward", "look after", "look like", "look out for", "read it on", "work from", "work late", "work on my", "run late", "run out", "start with", "start by", "start at", "start on monday", "start my",
    "move on", "move to", "move in", "talk to you", "talk soon", "speak to you", "speak with you", "speak soon", "catch you", "pass on this", "pass this time", "pass on the", "put it", "put up with", "order the", "ask again if",
    "ask you", "ask that", "call it", "check in at", "check out at", "return to the office", "return to work", "return on", "return from", "touch down", "pick at", "say", "add only", "add that", "change trains", "change my mind",
];

/// The few verbs that promise nothing alone: they need one of these after them.
const ONLY_WITH: &[(&str, &[&str])] = &[
    ("get", &["back to", "you", "it", "that", "those", "them", "this", "onto", "on to", "in touch", "started on", "someone", "a quote", "a copy", "an answer", "the", "addresses", "everything", "hold of", "right on"]),
    ("come", &["back to you", "back with", "back to"]),
    ("let", &["you know", "them know", "him know", "her know", "everyone know", "the team know", "you all know", "you both know"]),
    ("take", &["a look", "care of", "another look", "a pass", "it up with", "this up with", "that up with", "a closer look", "this", "it to", "photos", "some photos", "a photo", "notes"]),
    ("have", &["it to you", "it ready", "it with you", "that to you", "that ready", "them to you", "them ready", "this to you", "something to you", "something for you", "it done", "that done", "it for you", "an answer", "it over to", "that over to", "it back to", "a draft", "everything ready", "the draft", "the numbers", "the figures", "the report", "a version", "it finished", "an update"]),
    ("give", &["you", "them a", "him a", "her a", "it a read", "it a go", "it a look", "it to", "this a", "that a", "the"]),
    ("make", &["sure", "the", "that change", "those changes", "a", "an", "time to"]),
    ("see", &["what", "if", "whether", "to it", "who"]),
    ("do", &["it", "that", "this", "the", "those", "them", "some digging", "a draft", "a write up", "a summary"]),
    ("work", &["on", "out", "through", "with", "up"]),
    ("run", &["it", "this", "that", "the", "them", "a", "through", "some"]),
    ("go", &["through", "over", "back over", "and ask", "and check", "and find"]),
    ("look", &["into", "at", "it", "over", "through", "for", "that", "them", "up", "out"]),
    ("reach", &["out", "back"]),
    ("circle", &["back"]),
    ("follow", &["up"]),
    ("dig", &["out", "up", "into", "it", "them"]),
    ("pull", &["together", "the", "up", "it", "some", "those", "that"]),
    ("pick", &["up", "it", "them", "that", "you"]),
    ("drop", &["it", "off", "by", "them", "the", "you", "a", "those"]),
    ("pass", &["it", "that", "this", "them", "along", "your", "the"]),
    ("hand", &["it", "over", "in", "them"]),
    ("set", &["up", "it", "that", "the", "a", "aside"]),
    ("start", &["on", "the", "it", "a", "pulling", "putting", "looking"]),
    ("move", &["it", "the", "that", "this", "our", "us", "them", "things"]),
    ("push", &["it", "the", "that", "a", "for", "back"]),
    ("touch", &["base"]),
    ("cover", &["it", "the", "that", "your", "for", "this"]),
    ("put", &["together", "you", "something", "the", "a", "that", "this", "them", "those", "in", "it in", "it on", "it together", "it up"]),
    ("read", &["it", "through", "the", "over", "them", "that", "this", "your", "both"]),
    ("write", &["it", "up", "back", "to", "a", "the", "that", "you", "them", "something", "this", "and"]),
    ("speak", &["to", "with"]),
    ("talk", &["to", "it over with", "with"]),
    ("swing", &["by your", "by and"]),
    ("place", &["the", "an", "your", "our"]),
    ("process", &["the", "a", "your", "it", "that", "this"]),
];

/// What brings the thing to the reader, said after "and" or "then": "I'll scan them and email
/// them over". With one of these any verb before it is a promise (`delivers`).
const DELIVERS: &[&str] = &["send", "email", "mail", "share", "forward", "text", "ping", "message", "whatsapp", "post", "push", "ship", "call", "report", "bring", "drop", "return", "circle", "upload"];
/// The reader as who it's for: any verb with one of these after it is a promise.
const FOR_YOU: &[&str] = &["to you", "for you", "back to you", "over to you", "in your inbox", "with you by", "you a", "you an", "you the", "you your", "you my", "you our", "get you", "get back to you", "update you", "let you know", "keep you posted"];
/// Verbs that promise nothing even so: "I'll leave it to you", "I'll see you the day after".
const NOTHING: &[&str] = &[
    "be", "see", "join", "miss", "love", "leave", "need", "want", "know", "keep", "stay", "wait", "arrive", "land", "travel", "head", "meet", "hope", "admit", "assume", "remember", "forget", "enjoy", "say", "tell", "spare", "owe",
    "thank", "trust", "defer", "like", "think", "believe", "forgive", "stop", "skip", "pretend", "bet", "always", "never", "not", "no", "look", "come", "go", "let", "take", "do", "appreciate", "understand", "welcome", "vote", "wish",
];

/// What a sentence says when it speaks of this very message, or of mail already gone.
const ALREADY: &[&str] = &["attach it here", "attached here", "in this email", "right here", "below", "as i said", "i already", "earlier today i"];

/// Mail that says the person is away: what it says they'll do, a machine says.
const AWAY: &[&str] = &["out of office", "out of the office", "automatic reply", "auto reply", "autoreply", "on annual leave", "limited access to email", "limited email access", "will respond to messages", "will respond to your message", "will reply to messages", "on parental leave", "on maternity leave", "on paternity leave"];

/// The words of a text alone, spaced by one: phrases are looked for in it whole ("i ll send it").
struct Said<'a> {
    text: &'a str,
    words: Vec<Word>,
}

impl<'a> Said<'a> {
    fn new(text: &'a str) -> Said<'a> {
        Said { text, words: words_of(text) }
    }
    fn at(&self, i: usize) -> &str {
        self.words.get(i).map_or("", |w| w.text.as_str())
    }
    /// Whether the words from `i` begin with this phrase.
    fn is(&self, i: usize, phrase: &str) -> bool {
        phrase.split(' ').enumerate().all(|(n, p)| self.at(i + n) == p)
    }
    fn is_any(&self, i: usize, phrases: &[&str]) -> bool {
        phrases.iter().any(|p| self.is(i, p))
    }
    fn has(&self, phrase: &str) -> bool {
        (0..self.words.len()).any(|i| self.is(i, phrase))
    }
}

/// Where a promise's "I'll" is, and the word after it: ("I'll" at, what's promised at).
fn commits(s: &Said, i: usize) -> Option<usize> {
    let starts = |phrases: &[&str]| phrases.iter().find(|p| s.is(i, p)).map(|p| i + p.split(' ').count());
    if let Some(next) = starts(&["i ll", "i will", "i shall", "i m going to", "i am going to", "i m also going to", "i am also going to", "i m gonna", "we ll", "we will", "i promise to", "i promise i ll", "i can promise to", "you can count on me to", "count on me to"]) {
        return Some(next);
    }
    // "Going to swing by and drop them off for you."
    if i == 0 && s.is(0, "going to") {
        return Some(2);
    }
    // "I read the first half and will send you my comments."
    if i > 1 && s.at(i) == "will" && s.at(i - 1) == "and" && s.at(0) == "i" {
        return Some(i + 1);
    }
    // "Will send it tonight." and "Ill send it": only as a sentence's first word.
    if i == 0 && matches!(s.at(0), "will" | "ill") && !matches!(s.at(1), "you" | "he" | "she" | "they" | "it" | "this" | "that" | "the" | "we" | "i") {
        return Some(1);
    }
    None
}

/// "Let me check and get back to you": a promise only with the coming back said.
fn lets_me(s: &Said, i: usize) -> bool {
    if !s.is(i, "let me") {
        return false;
    }
    // "Let me dig it out and email it over."
    if !NOTHING.contains(&s.at(i + 2)) && !matches!(s.at(i + 2), "just" | "say" | "explain" | "clarify" | "start") && (i + 3..s.words.len()).any(|j| matches!(s.at(j - 1), "and" | "then") && DELIVERS.contains(&s.at(j))) {
        return true;
    }
    ["check", "ask", "find", "look", "see", "speak", "talk", "confirm", "dig", "double", "have", "get", "look"].contains(&s.at(i + 2))
        && !s.is(i + 2, "see if i understand")
        && (i + 3..s.words.len()).any(|j| s.is_any(j, &["get back to you", "come back to you", "let you know", "get back", "follow up", "report back", "circle back"]))
}

/// "You'll have it from me by Friday."
fn you_will_have(s: &Said, i: usize) -> bool {
    ["you ll have", "you will have", "you ll get", "you will get", "you ll receive", "you will receive"].iter().any(|p| s.is(i, p)) && (i + 3..s.words.len()).any(|j| s.is(j, "from me"))
}

/// Whether the words after `verb` bring something to the reader.
fn delivers(s: &Said, verb: usize) -> bool {
    (verb + 1..s.words.len()).any(|j| s.is_any(j, FOR_YOU) || (matches!(s.at(j - 1), "and" | "then") && DELIVERS.contains(&s.at(j))))
}

/// What of the writer's own someone else waits for: "my comments", "my part".
const MINE_FOR_THEM: &[&str] = &[
    "comments", "notes", "edits", "part", "share", "half", "draft", "feedback", "thoughts", "report", "section", "numbers", "figures", "slides", "review", "changes", "answer", "answers", "bit", "copy", "contribution", "availability", "details",
    "version", "suggestions", "timesheet", "invoice", "written", "final", "revised", "updated",
];
/// What people get for themselves.
const TREATS: &[&str] = &["coffee", "tea", "lunch", "dinner", "breakfast", "supper", "takeout", "takeaway", "bite", "snack", "nap", "shower", "beer", "drink", "drinks", "sandwich", "pizza"];

/// The writer's own day, which nobody waits for: "pick up my glasses", "clearing my inbox",
/// "grab a coffee", unless it's for someone or brought to the reader.
fn own_day(s: &Said, verb: usize) -> bool {
    if delivers(s, verb) || (verb + 1..s.words.len()).any(|j| s.at(j) == "for" && !s.is_any(j + 1, &["the rest", "the evening", "the road", "a while", "myself", "me"])) {
        return false;
    }
    (verb + 1..verb + 4).any(|j| (s.at(j) == "my" && !MINE_FOR_THEM.contains(&s.at(j + 1))) || TREATS.contains(&s.at(j)))
}

/// Politeness with a promise's shape: "I'll reach out once things settle", "I'll give it some
/// serious thought".
fn vague(s: &Said, verb: usize) -> bool {
    // "We'll see if I have the energy."
    (s.at(verb) == "see" && verb > 1 && (s.is(verb - 2, "we ll") || s.is(verb - 2, "we will")))
        || (s.is(verb, "reach out") && matches!(s.at(verb + 2), "once" | "when" | "sometime" | "again" | "soon" | "as" | "")) || (matches!(s.at(verb), "give" | "put") && (verb + 1..s.words.len()).any(|j| s.at(j) == "thought"))
}

/// A thing owed: "I owe you those photos".
fn owes(s: &Said, i: usize) -> bool {
    s.is(i, "i owe you") && !s.is_any(i + 3, &["from", "by", "on", "one", "big", "a drink", "a beer", "a coffee", "a lunch", "lunch", "dinner", "for", "everything", "so much", "an apology", "my", "a lot", "a huge", "a big"]) && s.words.len() > i + 3
}

/// Whether the sentence leaves it to the reader or to luck ("if you like"): any "if" but the one
/// that names what's being found out ("I'll see if", "let you know if" is left to luck).
fn conditional(s: &Said) -> bool {
    (0..s.words.len()).any(|i| match s.at(i) {
        "if" => !(i > 0 && matches!(s.at(i - 1), "see" | "check" | "ask" | "asking" | "confirm" | "out" | "verify" | "him" | "her" | "them")),
        "unless" => true,
        "in" => s.is(i, "in case"),
        // "Should the leak come back, I'll call": no question ends so.
        "should" => i == 0 || s.is(i, "should you"),
        "would" => s.is(i, "would you like"),
        _ => false,
    })
}

/// Whether what comes before "I'll" makes it a habit ("Most weeks I'll bring cake"): nobody waits
/// for one.
fn habit(s: &Said, at: usize) -> bool {
    (0..at).any(|i| match s.at(i) {
        "usually" | "normally" | "typically" | "generally" | "sometimes" | "often" | "occasionally" => true,
        "most" => matches!(s.at(i + 1), "days" | "weeks" | "months" | "years" | "mornings" | "afternoons" | "evenings" | "nights" | "weekends" | "times"),
        _ => false,
    })
}

/// What the words after "I'll" promise, from word `i`: None where they promise nothing. The
/// place of the verb.
fn promised(s: &Said, mut i: usize) -> Option<usize> {
    let from = i;
    if matches!(s.at(i), "not" | "never" | "no" | "hardly") {
        return None;
    }
    while BETWEEN.contains(&s.at(i)) && i < from + 4 && !(s.at(i) == "make" && s.at(i + 1) != "sure") && !(s.at(i) == "go" && s.at(i + 1) != "ahead") {
        i += 1;
    }
    // "I'll make sure the invoice goes out": the making sure is the promise.
    if i >= from + 2 && s.at(i - 1) == "sure" && s.at(i - 2) == "make" && !DOES.contains(&s.at(i)) {
        return Some(i - 2);
    }
    // "I'll be sending", "I'll be in touch": the first is what's done, the second says nothing.
    let verb = s.at(i);
    let stem = match verb.strip_suffix("ing") {
        Some(v) if i > from && s.at(i - 1) == "be" => DOES.iter().find(|d| **d == v || d.strip_suffix('e') == Some(v)).copied()?,
        _ if i > from && s.at(i - 1) == "be" => return None,
        _ => match DOES.iter().find(|d| **d == verb) {
            Some(d) => *d,
            // Any other verb, where what it does is brought to the reader.
            None => return (!verb.is_empty() && !NOTHING.contains(&verb) && delivers(s, i)).then_some(i),
        },
    };
    if s.is_any(i, NOT_THESE) {
        return None;
    }
    if let Some((_, with)) = ONLY_WITH.iter().find(|(v, _)| *v == stem)
        && !with.iter().any(|w| s.is(i + 1, w))
        && (NOTHING.contains(&stem) || !delivers(s, i))
    {
        return None;
    }
    // "I'll let you know if anything changes" is caught above; "let you know" at all is one.
    Some(i)
}

/// The promises in a message the person sent on the day `sent` (days since 1970-01-01, their
/// zone): their own words only, what they quote left out.
pub fn promises(text: &str, sent: i64) -> Vec<Promise> {
    let own = know_text::own_text(before_forwarded(text));
    let whole = Said::new(&own);
    if AWAY.iter().any(|p| whole.has(p)) {
        return Vec::new();
    }
    let mut out: Vec<Promise> = Vec::new();
    for r in know_text::sentences(&own) {
        let sentence = &own[r];
        if sentence.trim_end_matches(['"', '\'', '”', '’', ')', ']']).ends_with('?') {
            continue;
        }
        let s = Said::new(sentence);
        if conditional(&s) || ALREADY.iter().any(|p| s.has(p)) {
            continue;
        }
        let Some((at, verb)) = first(&s) else { continue };
        if habit(&s, at) {
            continue;
        }
        let quote = cut(&written(sentence, s.words[at].start, sentence.len()), QUOTE);
        // The day after what's promised, else one named before it ("On Friday I'll send").
        let due = day(&s, verb, s.words.len(), sent).or_else(|| day(&s, 0, at, sent));
        if !out.iter().any(|p| p.quote.eq_ignore_ascii_case(&quote)) {
            out.push(Promise { quote, due });
        }
        if out.len() == MOST {
            break;
        }
    }
    out
}

/// What the person wrote over a message they forward: what's under "Forwarded message" is
/// someone else's, and so are its promises.
fn before_forwarded(text: &str) -> &str {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let t = line.trim().trim_matches(|c: char| c == '-' || c.is_whitespace()).to_lowercase();
        if t == "forwarded message" || t == "begin forwarded message:" || t == "original message" {
            return &text[..at];
        }
        at += line.len();
    }
    text
}

/// The first promise of a sentence: (where it begins, where what's promised is).
fn first(s: &Said) -> Option<(usize, usize)> {
    for i in 0..s.words.len() {
        // Someone else's words, a guess or a wish before it.
        let doubted = (i.saturating_sub(4)..i).any(|j| s.is_any(j, HEDGES));
        let offered = (0..i).any(|j| s.is_any(j, OFFERS));
        if doubted || offered || opened_quote(s, i) {
            continue;
        }
        if lets_me(s, i) {
            return Some((i, i + 2));
        }
        if owes(s, i) {
            return Some((i, i + 1));
        }
        if you_will_have(s, i) {
            return Some((i, i + 2));
        }
        if let Some(next) = commits(s, i)
            && let Some(verb) = promised(s, next).filter(|&v| !own_day(s, v) && !vague(s, v))
        {
            return Some((i, verb));
        }
    }
    None
}

/// Whether a quotation mark opens right before a word: the words are said by someone in it.
fn opened_quote(s: &Said, i: usize) -> bool {
    s.words.get(i).and_then(|w| s.text.get(..w.start)).and_then(|t| t.chars().next_back()).is_some_and(|c| matches!(c, '"' | '“' | '«'))
}

/// The weekday a word names, 0 for Monday.
fn weekday(t: &str) -> Option<i64> {
    Some(match t {
        "monday" | "mon" => 0,
        "tuesday" | "tue" | "tues" => 1,
        "wednesday" | "wed" | "weds" => 2,
        "thursday" | "thu" | "thur" | "thurs" => 3,
        "friday" | "fri" => 4,
        "saturday" | "sat" => 5,
        "sunday" | "sun" => 6,
        _ => return None,
    })
}

fn month(t: &str) -> Option<u32> {
    const FULL: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    let i = FULL.iter().position(|m| *m == t || (t.len() == 3 && m.starts_with(t)) || (t == "sept" && *m == "september"))?;
    Some(i as u32 + 1)
}

/// A day of the month: "14", "14th".
fn day_of_month(t: &str) -> Option<(u32, bool)> {
    let n = t.chars().take_while(char::is_ascii_digit).count();
    let ordinal = matches!(t.get(n..), Some("st" | "nd" | "rd" | "th"));
    if n == 0 || n > 2 || !(ordinal || t.len() == n) {
        return None;
    }
    t[..n].parse().ok().filter(|d| (1..=31).contains(d)).map(|d| (d, ordinal))
}

/// A time of day: "4pm", "4 pm", "16:30", "noon".
fn clock_time(s: &Said, i: usize) -> bool {
    let t = s.at(i);
    let hour = t.trim_end_matches(char::is_alphabetic);
    t == "noon" || (hour.parse::<u32>().is_ok_and(|h| h <= 24) && (matches!(&t[hour.len()..], "am" | "pm") || (hour == t && (matches!(s.at(i + 1), "am" | "pm") || s.words.get(i).and_then(|w| s.text.get(w.end..)).is_some_and(|r| r.starts_with(':'))))))
}

/// The day's weekday, 0 for Monday.
fn weekday_of(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

/// Whether a calendar has this day.
fn real(y: i64, m: u32, d: u32) -> bool {
    let next = if m == 12 { days_from_civil(y + 1, 1, 1) } else { days_from_civil(y, m + 1, 1) };
    d >= 1 && i64::from(d) <= next - days_from_civil(y, m, 1)
}

fn civil(day: i64) -> (i64, u32, u32) {
    let c = crate::LocalClock::new(day * 86_400_000, 0).civil(day * 86_400_000);
    (c.year, c.month, c.day)
}

/// The first day named among words `from..to`, read from the day it was written.
fn day(s: &Said, from: usize, to: usize, sent: i64) -> Option<i64> {
    let (year, this_month, today) = civil(sent);
    for i in from..to {
        let t = s.at(i);
        let before = if i > 0 { s.at(i - 1) } else { "" };
        let possessive = s.words.get(i).and_then(|w| s.text.get(w.end..)).is_some_and(|r| r.starts_with("'s") || r.starts_with("’s"));
        // What's sent is about a day, not sent on it: "Friday's numbers", "the notes from Monday".
        // Something wanted ahead of that day's meeting is due by it, though.
        let ahead_of = before == "before" || (before == "of" && i > 1 && s.at(i - 2) == "ahead");
        if (possessive && !ahead_of) || matches!(before, "from" | "since" | "last" | "about" | "after" | "for" | "s") {
            continue;
        }
        if s.is(i, "day after tomorrow") {
            return Some(sent + 2);
        }
        // "By end of day Friday" is Friday.
        let names_its_day = matches!(t, "end" | "close" | "eod" | "cob") && (i + 1..i + 6).any(|j| weekday(s.at(j)).is_some() || s.at(j) == "tomorrow");
        if names_its_day && !s.is_any(i, &["end of the week", "end of this week", "end of week", "end of the month", "end of month", "end of this month"]) {
            continue;
        }
        match t {
            // Not a day of its own, and a day after it is another thing's ("next week after our
            // Monday review").
            "week" | "month" | "year" if before == "next" => return None,
            "today" | "tonight" | "eod" | "cob" => return Some(sent),
            "tomorrow" => return Some(sent + 1),
            "this" if s.is_any(i, &["this morning", "this afternoon", "this evening"]) => return Some(sent),
            "end" if s.is_any(i, &["end of the day", "end of day", "end of play", "end of today"]) => return Some(sent),
            "close" if s.is_any(i, &["close of play", "close of business"]) => return Some(sent),
            "end" if s.is_any(i, &["end of the week", "end of this week", "end of week"]) => return Some(sent + (4 - weekday_of(sent)).rem_euclid(7)),
            "eow" => return Some(sent + (4 - weekday_of(sent)).rem_euclid(7)),
            "end" if s.is_any(i, &["end of the month", "end of month", "end of this month"]) => {
                let next = if this_month == 12 { days_from_civil(year + 1, 1, 1) } else { days_from_civil(year, this_month + 1, 1) };
                return Some(next - 1);
            }
            "weekend" if matches!(before, "the" | "this") && !s.is(i.saturating_sub(2), "after the weekend") => return Some(sent + (6 - weekday_of(sent)).rem_euclid(7)),
            "hour" | "hours" | "minutes" | "mins" if i >= 2 && (i.saturating_sub(3)..i).any(|j| matches!(s.at(j), "in" | "within")) => return Some(sent),
            "days" if i >= 2 && matches!(s.at(i - 2), "in" | "within") => {
                let n = match s.at(i - 1) {
                    "two" => 2,
                    "three" => 3,
                    "four" => 4,
                    "five" => 5,
                    n => match n.parse::<i64>() {
                        Ok(n) if (1..=60).contains(&n) => n,
                        _ => continue,
                    },
                };
                return Some(sent + n);
            }
            _ => {}
        }
        // "By 4pm", with no day beside it: the day it was written.
        if matches!(before, "by" | "before") && clock_time(s, i) && !(from..to).any(|j| weekday(s.at(j)).is_some() || month(s.at(j)).is_some() || s.at(j) == "tomorrow") {
            return Some(sent);
        }
        // "11/20" or "20/11": read only where one of the two can't be a month.
        if let (Ok(a), Ok(b)) = (t.parse::<u32>(), s.at(i + 1).parse::<u32>())
            && let (Some(w), Some(next)) = (s.words.get(i), s.words.get(i + 1))
            && s.text.get(w.end..next.start) == Some("/")
            && let Some((m, d)) = match (a, b) {
                (1..=12, 13..=31) => Some((a, b)),
                (13..=31, 1..=12) => Some((b, a)),
                _ => None,
            }
        {
            let y = if (m, d) < (this_month, today) { year + 1 } else { year };
            return real(y, m, d).then(|| days_from_civil(y, m, d));
        }
        // "Dec 9", "9 December", "December 9th, 2026".
        let dated = match (month(t), day_of_month(s.at(i + 1))) {
            (Some(m), Some((d, _))) => Some((m, d, i + 2)),
            _ => match (day_of_month(t), month(s.at(i + 1)), s.at(i + 1), month(s.at(i + 2))) {
                (Some((d, _)), Some(m), _, _) => Some((m, d, i + 2)),
                (Some((d, true)), _, "of", Some(m)) => Some((m, d, i + 3)),
                _ => None,
            },
        };
        if let Some((m, d, after)) = dated {
            let named = s.at(after).parse::<i64>().ok().filter(|y| (2000..=2100).contains(y));
            let y = named.unwrap_or(if (m, d) < (this_month, today) { year + 1 } else { year });
            return real(y, m, d).then(|| days_from_civil(y, m, d)).filter(|at| *at >= sent && *at <= sent + 366);
        }
        if let Some(w) = weekday(t) {
            // A weekday that names a thing ("the Friday meeting") isn't when.
            if matches!(before, "the" | "our" | "your" | "my" | "a" | "every" | "his" | "her" | "their") && !matches!(s.at(i + 1), "" | "after" | "at" | "and" | "so" | "morning" | "afternoon" | "evening") {
                continue;
            }
            // "Friday 11 December": the date says it.
            if day_of_month(s.at(i + 1)).is_some() || month(s.at(i + 1)).is_some() || (s.at(i + 1) == "the" && day_of_month(s.at(i + 2)).is_some()) {
                continue;
            }
            // "sun" and "sat" are words of their own; as days they follow "on", "by"…
            if matches!(t, "sun" | "sat" | "wed" | "mon") && !matches!(before, "on" | "by" | "this" | "next" | "before" | "until") {
                continue;
            }
            let ahead = (w - weekday_of(sent)).rem_euclid(7);
            let ahead = if ahead == 0 { 7 } else { ahead };
            // "Next Friday", said on a Monday, is the week after's; said on a Friday, it's a week on.
            let next = before == "next" && weekday_of(sent) + ahead <= 6;
            return Some(sent + ahead + if next { 7 } else { 0 });
        }
        // "The 14th", "by the 14th".
        if let Some((d, true)) = day_of_month(t)
            && before == "the"
            // "The 2nd draft" is a thing; "on the 2nd", or one that ends there, is a day.
            && (matches!(if i > 1 { s.at(i - 2) } else { "" }, "on" | "by" | "before" | "until" | "for") || i + 1 == s.words.len())
        {
            let (y, m) = if d >= today { (year, this_month) } else if this_month == 12 { (year + 1, 1) } else { (year, this_month + 1) };
            if real(y, m, d) {
                return Some(days_from_civil(y, m, d));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wednesday 2 December 2026.
    fn sent() -> i64 {
        days_from_civil(2026, 12, 2)
    }
    fn dec(d: u32) -> Option<i64> {
        Some(days_from_civil(2026, 12, d))
    }
    fn one(text: &str) -> Promise {
        let all = promises(text, sent());
        assert_eq!(all.len(), 1, "{text:?} -> {all:?}");
        all.into_iter().next().unwrap()
    }
    fn none(text: &str) {
        let all = promises(text, sent());
        assert!(all.is_empty(), "{text:?} -> {all:?}");
    }

    #[test]
    fn a_plain_promise_keeps_its_sentence_and_its_day() {
        let p = one("Hi Dana,\n\nThanks for this. I'll send the signed copy on Friday. Have a good evening.\n\nJordan");
        assert_eq!(p.quote, "I'll send the signed copy on Friday.");
        assert_eq!(p.due, dec(4));
        assert_eq!(one("I’ll send it tomorrow.").due, dec(3), "a curly apostrophe");
        assert_eq!(one("Will do. Will send it tonight.").due, dec(2));
        assert_eq!(one("Let me check with Ana and get back to you by the 14th.").due, dec(14));
        assert_eq!(one("I will get back to you.").due, None);
        assert_eq!(one("I'm also going to send the floor plan on Friday.").due, dec(4));
        assert_eq!(one("Thanks, I'll send it tomorrow. Let me know what you think.").due, dec(3), "asking after it hangs nothing on them");
        assert_eq!(one("I owe you those photos, coming tomorrow.").due, dec(3));
        assert_eq!(one("I'll scan the pages and email them over tomorrow.").due, dec(3), "any verb, once it's brought to them");
        assert_eq!(one("You'll have the redline from me by Friday.").due, dec(4));
        assert_eq!(one("Let me dig out the photo and text it over tonight.").due, dec(2));
        assert_eq!(one("I will return the redlined copy by end of day Friday.").due, dec(4), "the day it names, not today");
        assert_eq!(one("I'll send it by end of day.").due, dec(2));
        assert_eq!(one("I'll send the figures ahead of Thursday's call.").due, dec(3));
        assert_eq!(one("I'll send Thursday's figures.").due, None);
        assert_eq!(one("You can count on me to review the budget before Friday.").due, dec(4));
        assert_eq!(one("I'll send the photos when I return on Monday.").due, dec(7), "not a machine saying they're away");
        assert_eq!(one("I'll finish my part of the deck by Friday.").due, dec(4), "theirs to wait for");
        assert_eq!(one("I'll order lunch for the team tomorrow.").due, dec(3));
        let p = one("I read the first half and will send you my comments by Friday.");
        assert_eq!((p.quote.as_str(), p.due), ("will send you my comments by Friday.", dec(4)));
    }

    #[test]
    fn a_habit_and_a_condition_that_opens_with_should_promise_nothing() {
        for text in [
            "Should the leak come back over the weekend, I'll call the plumber and send you his number.",
            "Should it rain on Saturday, I'll bring the tent.",
            "Most mornings I'll send the kids off and then call my mother.",
            "Usually I'll send you the notes, but this week Ben has them.",
            "On Sundays I'll often bring a cake.",
        ] {
            none(text);
        }
        assert_eq!(one("You should have it by now, but I'll send it again tomorrow.").due, dec(3), "not a condition");
        assert_eq!(one("It's most of the way there and I'll send it on Friday.").due, dec(4));
        assert_eq!(one("I'll send you the numbers every Friday.").quote, "I'll send you the numbers every Friday.", "one they can count on");
    }

    #[test]
    fn days_are_read_from_when_it_was_written() {
        for (text, due) in [
            ("I'll call you on Monday.", dec(7)),
            ("I'll call you next Friday.", dec(11)),
            ("I'll call you Wednesday.", dec(9)),
            ("I'll send it by Dec 9.", dec(9)),
            ("I'll send it on 9 December.", dec(9)),
            ("I'll send it by Friday 11 December.", dec(11)),
            ("I'll send it by the end of the week.", dec(4)),
            ("I'll send it by the end of the month.", dec(31)),
            ("I'll send it in two days.", dec(4)),
            ("I'll reply within 24 hours.", dec(2)),
            ("On Thursday I'll send the rest.", dec(3)),
            ("I'll send it by January 8.", Some(days_from_civil(2027, 1, 8))),
            ("I'll send Friday's numbers over.", None),
            ("I'll send the notes from Monday.", None),
            ("I'll send the slides for the Friday meeting.", None),
            ("I'll send the 2nd draft tomorrow.", dec(3)),
            ("I'll send the 2nd draft.", None),
            ("I'll send it by the 22nd.", dec(22)),
            ("I'll send it soon.", None),
            ("I'll circle back next week after our Monday review.", None),
            ("I'll send it by 4pm.", dec(2)),
            ("I'll send it by 4pm on Thursday.", dec(3)),
            ("I'll send it by 12/9.", None),
            ("I'll send it by 12/20.", dec(20)),
            ("I'll send it before our Friday call.", None),
        ] {
            assert_eq!(one(text).due, due, "{text}");
        }
    }

    #[test]
    fn what_promises_nothing_is_left_alone() {
        for text in [
            "I'll be in Lisbon next week.",
            "I'll see you on Friday.",
            "I'll let you go.",
            "I'll look forward to it.",
            "I'll send it if you want.",
            "If it helps, I'll call them.",
            "I'll let you know if anything changes.",
            "I won't be able to send it.",
            "I'll not send it before then.",
            "Shall I send it on Friday?",
            "I think I'll send it on Friday.",
            "Marcus will send it on Friday.",
            "Say the word and I'll send the photos tomorrow.",
            "Come along on Sunday at 7:30 and we'll put you in a four with others getting back into it.",
            "Drop by on Friday and I'll show you the plans.",
            // The writer's own day.
            "I'll pick up my dry cleaning after work and then head to the pool.",
            "I'll get a coffee at the station and read on the train.",
            "I'll finish sorting my desk first.",
            "I'll reach out once the dust settles.",
            "We'll see if I have the energy to swing by on Thursday night.",
            "I'll give your idea some proper thought over the weekend.",
            "Feel free to ring me and I'll bring the keys down.",
            "Whenever you're free I'll show you the draft and send notes.",
            "I can't promise I'll send it by Friday.",
            "A list of what I owe you by month:",
            "I'll do a short walk before lunch.",
            "You'll get an email on Friday.",
            "He said \"I'll send it on Friday\" and never did.",
            "I'll be back by 1.",
            "I'll be late.",
            "I'll have the soup.",
            "I'll do my best.",
            "Will you send it on Friday?",
            "Happy to send it on Friday.",
            "I'd love to send it.",
            "I sent it on Friday.",
            "Promise me we'll call them on Monday.",
            "I owe you one.",
            "I'll leave the choice to you.",
            "I'll join from Zoom and call it a day.",
            "I'm out of the office. I'll reply when I'm back on Monday.",
            "Sounds good.\n\nOn Tue, 1 Dec 2026, Dana wrote:\n> I'll send it on Friday.",
            "FYI\n\n---------- Forwarded message ---------\nFrom: Dana <dana@x.test>\nDate: Tue, 1 Dec 2026\n\nI'll send it on Friday.",
            "FYI\n\nBegin forwarded message:\n\nFrom: Dana\n\nI'll send it on Friday.",
        ] {
            none(text);
        }
    }

    #[test]
    fn a_message_can_hold_two_and_says_each_once() {
        let all = promises("I'll send the draft tomorrow. I'll also ask Priya about the venue. I'll send the draft tomorrow.", sent());
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[1].quote, "I'll also ask Priya about the venue.");
    }

    #[test]
    fn odd_text_never_panics() {
        for text in ["", "I'll", "I'll ", "will", "let me", "I owe you", "I'll send 31st", "I’ll", "é I'll sénd", "I'll send it the 99th Feb 31", "I'll\u{0}send"] {
            let _ = promises(text, sent());
        }
        let long = "I'll send it on Friday. ".repeat(4000);
        assert_eq!(promises(&long, sent()).len(), 1);
    }
}
