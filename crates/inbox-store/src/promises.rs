//! "You said you would": what the person promised in mail they sent and hasn't seen to yet. Read
//! from the sent mail here each time it's asked (inbox_core::promise reads the words); only what
//! the person says of one, that it's done or isn't one, is kept (`Store::promise_done`).
//!
//! A promise stands until the conversation, read to its end, shows it was kept or isn't needed
//! (`settled`): the thing itself sent there, or to the same person elsewhere; the person saying they
//! did it; the other side having it, or calling it off. Only what's about the thing promised
//! counts, and "nothing was attached" opens it again. One wrongly let go is a reminder missed; one
//! wrongly kept is a person nagged.
use crate::{Result, Store};
use inbox_api::LocalClock;
use inbox_api::know::{days_from_civil, promise, tender, text as know_text};
use rusqlite::{OptionalExtension as _, params};
use std::collections::{BTreeSet, HashMap};

/// A promise still standing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    pub account: String,
    pub conversation: String,
    /// The message it was made in.
    pub entry: String,
    /// Whom that message was to: the first of its To who isn't the person, as stored.
    pub name: String,
    pub address: Option<String>,
    /// Everyone it was sent to, by address, less the person themself.
    pub to: Vec<String>,
    pub subject: String,
    /// The person's own words.
    pub quote: String,
    pub sent_ms: i64,
    /// The day it names, as days since 1970-01-01: a day of the calendar, the same in any zone.
    pub due_day: Option<i64>,
    /// Its conversation is about something hard (`inbox_core::tender`): it's never brought up
    /// unasked.
    pub tender: bool,
}

const DAY: i64 = 86_400_000;
const HOUR: i64 = DAY / 24;
/// Sent mail looked at: this far back.
const BACK: i64 = 60 * DAY;
/// One that names a day is let go this many days after it; one that names none, this long after it
/// was made. Short on purpose: someone who promises ten things a week has about nine standing at a
/// time, where three weeks and a month would have them keep a second inbox of eighteen.
const LATE: i64 = 7;
const UNDATED: i64 = 14 * DAY;
/// Conversations looked at, newest first.
const LOOKED_AT: usize = 1500;
/// Of a message's text, the bytes read.
const TEXT: usize = 16_384;

/// What the person writes when what they promised comes with it.
const HERE_IT_IS: &[&str] = &["attached", "as promised", "here you go", "here it is", "here is the", "here's the", "here’s the", "here are the", "here they are", "please find", "all done", "that's done", "that’s done", "i've sent", "i’ve sent", "i've done", "i’ve done", "just sent", "see below", "sorted now", "now sorted"];
/// What the other side writes once it isn't needed, or they have it.
const NOT_NEEDED: &[&str] = &["no need to send", "no need to bring", "no need to do", "no need to go", "no need to call", "no need to book", "no need anymore", "no need any more", "no need now", "there's no need", "there’s no need", "never mind", "nevermind", "no longer need", "don't need", "don’t need", "not needed", "don't worry about", "don’t worry about", "don't bother", "don’t bother", "already sorted", "all sorted", "hold off", "hold everything", "off the hook", "called off", "call it off", "is cancelled", "is canceled", "been cancelled", "been canceled", "cancelled the", "canceled the", "scratch that", "scrap the", "let's scrap", "let’s scrap", "skip the", "save yourself the trouble", "indefinitely", "we're cancelling", "we’re cancelling", "we're canceling", "we’re canceling", "have to pause", "pause on the", "please don't bake", "please don't spend", "please don't put time", "please don’t spend", "please don’t put time", "all square", "thanks anyway", "all set on", "we're all set", "we’re all set", "actually found it"];
/// Said with one of those, it's needed after all, only later: "I don't need it until Friday".
const LATER_ON: &[&str] = &["until", "till", "before", "right away", "today", "yet", "just now"];
/// How they say something came, where it's the thing that was promised.
const CAME: &[&str] = &["got ", "received", "arrived", "in hand", "came through", "hit my", "landed", "just saw", "saw the", "have the ", "have it", "brought ", "cleared", "countersigned", "read through", "just read", "read your", "love the", "loved the", "thanks for the", "thank you for the", "filed your", "using your", "watching the"];
/// Things people are thanked for that aren't the thing done: "thanks for offering".
const NOT_DONE: &[&str] = &["offering", "taking", "asking", "letting", "agreeing", "being", "understanding", "waiting", "reaching", "volunteering", "helping", "looking", "checking", "thinking", "coming", "following", "writing", "replying", "having", "considering", "planning", "going", "promising", "working", "meeting", "joining", "nothing", "everything", "anything", "something", "jumping"];
/// What they write when it didn't come, or the wrong thing did.
const NOT_HERE: &[&str] = &["forgot to attach", "no attachment", "an attachment", "no file", "not attached", "isn't attached", "nothing attached", "nothing came through", "didn't come through", "didn’t come through", "wrong file", "wrong version", "wrong one", "resend", "send it again", "hasn't arrived", "hasn’t arrived", "haven't received", "haven’t received", "haven't got", "haven’t got", "still waiting", "did you get a chance", "any update", "any news", "could you send", "can you send", "do you have the", "permission", "404", "not found", "is blank", "are blank", "won't open", "won’t open", "can't open", "can’t open", "nothing yet", "any chance it went", "where is", "where's the", "where’s the"];
/// What the person writes of what's still ahead.
const AHEAD: &[&str] = &["i'll", "i’ll", "i will", "going to", "won't", "won’t", "as soon as", "let me "];
/// What the person writes when it isn't done yet.
const NOT_YET: &[&str] = &["still planning", "still waiting", "still need", "still working", "still have to", "haven't", "haven’t", "hasn't", "hasn’t", "not yet", "not done", "not finished", "running behind", "running late", "shooting for", "delayed", "will be late", "bear with me", "need more time", "almost done", "nearly done", "nearly there", "not ready", "so far", "going to have to", "got away from me"];

/// A message the person sent.
struct Sent {
    account: String,
    conversation: String,
    entry: String,
    date_ms: i64,
    subject: String,
    text: String,
    /// Its own words, without what it quotes, and whether they (or a file) bring something.
    own: String,
    brings: bool,
    /// To and Cc, lowercased, less the person's own.
    to: Vec<(String, Option<String>)>,
    files: String,
}

/// The kind of a promise said done, among what else the person dismissed.
const DONE: &str = "promise";
/// Which promise: its conversation and its words, joined by U+001F, which neither holds.
fn done_key(conversation: &str, quote: &str) -> String {
    format!("{conversation}\u{1f}{quote}")
}

fn says(text: &str, phrases: &[&str]) -> bool {
    let t = text.to_lowercase();
    phrases.iter().any(|p| t.contains(p))
}

/// A message that came after a promise in its conversation.
struct After {
    mine: bool,
    day: i64,
    /// Its own words, without what it quotes, and its files' names.
    own: String,
    files: String,
}

/// What a promise is about, for telling whether a message is about it too.
struct Thing {
    about: Vec<String>,
    /// How doing it is told once it's done: "called", "measured", "sent".
    done: Vec<String>,
}

/// Doing words that say nothing of what was done: "I sent it" needs the thing beside it.
const PLAIN: &[&str] = &["sent", "shared", "forwarded", "emailed", "mailed", "gave", "got", "brought", "dropped", "put", "posted", "uploaded", "did", "made", "took", "added", "picked", "left", "passed"];
/// Paying is told in many words, and seldom in the promise's own.
const MONEY: &[&str] = &["pay", "transfer", "wire", "refund", "reimburse", "zelle", "venmo", "paypal", "deposit", "check", "cheque", "payment"];

/// The past of a doing word.
fn past(verb: &str) -> String {
    const ODD: &[(&str, &str)] = &[
        ("send", "sent"), ("resend", "resent"), ("bring", "brought"), ("write", "wrote"), ("ring", "rang"), ("speak", "spoke"), ("find", "found"), ("get", "got"), ("give", "gave"), ("make", "made"), ("take", "took"), ("pay", "paid"), ("put", "put"),
        ("do", "did"), ("go", "went"), ("buy", "bought"), ("tell", "told"), ("leave", "left"), ("read", "read"), ("set", "set"), ("draw", "drew"), ("build", "built"), ("dig", "dug"), ("run", "ran"), ("see", "saw"), ("hand", "handed"), ("cut", "cut"),
    ];
    if let Some((_, p)) = ODD.iter().find(|(v, _)| *v == verb) {
        return (*p).to_owned();
    }
    let last = verb.chars().next_back().unwrap_or(' ');
    let mut two = verb.chars().rev().skip(1);
    let (b, c) = (two.next().unwrap_or(' '), two.next().unwrap_or('a'));
    let vowel = |c: char| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u');
    if last == 'e' {
        format!("{verb}d")
    } else if last == 'y' && !vowel(b) {
        format!("{}ied", &verb[..verb.len() - 1])
    } else if verb.len() <= 4 && vowel(b) && !vowel(c) && !vowel(last) && !matches!(last, 'w' | 'x' | 'y' | 'l' | 'n' | 'k') {
        format!("{verb}{last}ed")
    } else {
        format!("{verb}ed")
    }
}

impl Thing {
    fn of(quote: &str) -> Thing {
        let words: Vec<String> = quote.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(str::to_owned).collect();
        let mut about = about(quote);
        if !about.is_empty() && words.iter().any(|w| MONEY.contains(&w.as_str())) {
            about.extend(["payment", "transfer", "money", "zelle", "venmo", "paypal", "check", "deposit", "refund"].map(str::to_owned));
        }
        Thing { about, done: words.iter().filter(|w| w.is_ascii()).map(|w| past(w)).collect() }
    }

    /// Whether a sentence says it's done: "I called them", "Just measured it", "All rotated",
    /// "Done". With a plain word ("sent"), the thing has to be named too.
    fn told(&self, sentence: &str, begins: &[&str]) -> bool {
        let t = sentence.to_lowercase();
        let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        (0..words.len()).any(|i| {
            let before = if i == 0 { "" } else { words[i - 1] };
            begins.contains(&before) && self.done.iter().any(|d| d == words[i]) && (!PLAIN.contains(&words[i]) || know_text::hits(sentence, &self.about) > 0)
        })
    }
}

/// "Thanks for dropping off the chairs", "appreciate you bringing it over": thanked for doing it.
/// What they thank for is the thing promised, or only "it".
fn thanked(sentence: &str, about: &[String]) -> bool {
    let t = sentence.to_lowercase();
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let at = |i: usize| words.get(i).copied().unwrap_or_default();
    (0..words.len()).filter(|&i| matches!(words[i], "thanks" | "thank" | "appreciate")).any(|i| {
        (i + 2..words.len().min(i + 8)).any(|j| {
            let does = words[j].ends_with("ing") && words[j].len() > 4 && matches!(words[j - 1], "for" | "you") && !NOT_DONE.contains(&words[j]);
            let only_it = matches!(at(j + 1), "it" | "that" | "this" | "them" | "those") && matches!(at(j + 2), "" | "over" | "up" | "off" | "so" | "back" | "in" | "out" | "for" | "early" | "round" | "around" | "today" | "yesterday" | "this");
            does && (only_it || at(j + 1).is_empty() || know_text::hits(sentence, about) > 0)
        })
    })
}

/// Whether what the person wrote keeps the promise: the thing itself, or the news that it's done,
/// and nothing in the message about it being still to do. A file sent with words about something
/// else is that something else; one sent with hardly a word is what was promised.
fn kept_by_me(m: &After, thing: &Thing) -> bool {
    let about = &thing.about;
    let over: Vec<&str> = know_text::sentences(&m.own).into_iter().map(|r| &m.own[r]).filter(|s| !says(s, NOT_YET)).collect();
    let rest = over.join(" ");
    let speaks_of_it = know_text::hits(&format!("{} {rest}", m.files), about) > 0;
    let bare = know_text::content_words(&rest).iter().filter(|w| !ANY.contains(&w.as_str())).count() <= 2;
    let brings = !m.files.is_empty() || says(&rest, HERE_IT_IS) || rest.contains("https://");
    // Said to be done; or what was asked for is there in the words: "Gate code is 4829".
    let told = over.iter().filter(|s| !says(s, AHEAD)).any(|s| {
        let t = s.trim_start().to_lowercase();
        ["done", "all done", "all set"].iter().any(|d| t.strip_prefix(d).is_some_and(|r| !r.starts_with(char::is_alphanumeric))) || thing.told(s, &["", "i", "just", "all", "already", "we", "actually", "also", "have", "ve"]) || (know_text::hits(s, about) >= 2 && s.contains(|c: char| c.is_ascii_digit()))
    });
    told || (brings && (speaks_of_it || bare || about.is_empty()))
}

/// Thanks with nothing amiss: no "but", no question back.
fn plain_thanks(text: &str) -> bool {
    let t = text.to_lowercase();
    ["thank", "lifesaver", "you're the best", "you’re the best", "you are a saint"].iter().any(|p| t.contains(p)) && !["though", " but ", "however", "could you", "can you", "until ", "still "].iter().any(|p| t.contains(p))
}

/// Whether a conversation shows a promise kept, or not needed, once read to its end: what one
/// message settles, "nothing was attached" opens again.
fn settled(after: &[After], due: Option<i64>, thing: &Thing) -> bool {
    let about = &thing.about;
    let mut kept = false;
    // The person has written back on it, in whatever words, without putting it off or asking.
    let mut told = false;
    for m in after {
        if m.mine {
            told = know_text::hits(&m.own, about) > 0 && !says(&m.own, NOT_YET) && !says(&m.own, AHEAD) && !m.own.contains('?');
            // One that names nothing to look for ("I'll call you on Monday") is taken as kept when
            // they write again once its day has come.
            kept |= kept_by_me(m, thing) || (about.is_empty() && due.is_some_and(|d| m.day >= d) && !says(&m.own, NOT_YET));
            continue;
        }
        if says(&m.own, NOT_HERE) {
            kept = false;
            continue;
        }
        // Told, and thanked for it.
        kept |= told && plain_thanks(&m.own);
        told = false;
        kept |= know_text::sentences(&m.own).into_iter().map(|r| &m.own[r]).any(|s| (says(s, NOT_NEEDED) && !says(s, LATER_ON)) || thanked(s, about) || (says(s, CAME) && know_text::hits(s, about) > 0) || thing.told(s, &["already"]));
    }
    kept
}

thread_local! {
    /// The last answer on this thread's connection, by (file, the database's version as this
    /// connection sees it, the changes it made itself, the person's day and the hour): the list and
    /// the reader ask for the same one.
    #[allow(clippy::type_complexity, reason = "one cache entry")]
    static STANDING: std::cell::RefCell<Option<((String, i64, u64, (i64, i64)), Vec<Standing>)>> = const { std::cell::RefCell::new(None) };
}

impl Store {
    /// The person says a promise is done or isn't one (`done`), or takes that back.
    ///
    /// Kept among what else they've waved away (`adaptive_dismissal`), as a kind of its own: that
    /// table is only ever read by its whole key, so an older build never meets these, and the
    /// profile's shape stays as it was. By the words, not the message's id: a re-keyed message
    /// says the same thing.
    pub fn promise_done(&mut self, a: &str, conversation: &str, quote: &str, done: bool, now_ms: i64) -> Result<()> {
        let what = done_key(conversation, quote);
        if done {
            self.db.execute(
                "INSERT INTO adaptive_dismissal(a,sender,kind,dismissed_ms,until_ms) VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(a,sender,kind) DO UPDATE SET dismissed_ms=excluded.dismissed_ms,until_ms=excluded.until_ms",
                params![a, what, DONE, now_ms, now_ms + 400 * DAY],
            )?;
            // Marks past any promise still shown: their mail is long out of reach.
            self.db.execute("DELETE FROM adaptive_dismissal WHERE kind=?1 AND until_ms<?2", params![DONE, now_ms])?;
        } else {
            self.db.execute("DELETE FROM adaptive_dismissal WHERE a=?1 AND sender=?2 AND kind=?3", params![a, what, DONE])?;
        }
        // Other windows and Macs read theirs again when the mailbox's revision moves (as a pin).
        if self.has_table("projection_rev")? {
            self.db.execute("UPDATE projection_rev SET value=value+1", [])?;
        }
        Ok(())
    }

    /// The promises still standing: those with a day first, soonest first, then the rest, newest
    /// first. Outside Spam, Trash and drafts; the demo's mail only while there's no other.
    pub fn promises(&self, clock: &LocalClock) -> Result<Vec<Standing>> {
        // An older profile opened read-only has no such table yet: then nothing was said done.
        let kept = self.has_table("adaptive_dismissal")?;
        let version: i64 = self.db.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        // The person's own day is in the key: their midnight needn't fall on an hour of UTC's.
        let key = (self.db.path().unwrap_or_default().to_owned(), version, self.db.total_changes(), (clock.start_of_day(clock.now_ms), clock.now_ms.div_euclid(HOUR)));
        if let Some(hit) = STANDING.with(|c| c.borrow().as_ref().filter(|(k, _)| *k == key).map(|(_, v)| v.clone())) {
            return Ok(hit);
        }
        let own = self.every_own_address()?;
        let day = |t: i64| {
            let c = clock.civil(t);
            days_from_civil(c.year, c.month, c.day)
        };
        let today = day(clock.now_ms);
        let sent = self.sent_since(clock.now_ms - BACK, &own)?;
        let mut done: BTreeSet<(String, String)> = BTreeSet::new();
        if kept {
            let mut q = self.db.prepare("SELECT a,sender FROM adaptive_dismissal WHERE kind=?1")?;
            for r in q.query_map([DONE], |r| Ok((r.get(0)?, r.get(1)?)))? {
                done.insert(r?);
            }
        }
        // Each address's messages, for what was sent to them elsewhere after a promise.
        let mut to_them: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, m) in sent.iter().enumerate() {
            for a in m.to.iter().filter_map(|(_, a)| a.as_deref()) {
                to_them.entry(a).or_default().push(i);
            }
        }
        let mut later = self.db.prepare_cached(&format!(
            "SELECT e.endpoint,e.date_ms,e.preview,(SELECT substr(readable,1,{TEXT}) FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL ORDER BY p.mime='text/plain' DESC,p.id LIMIT 1),
               coalesce((SELECT group_concat(p.filename,' ') FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NOT NULL AND p.filename!=''),'')
             FROM entries e WHERE e.a=?1 AND e.conversation=?2 AND e.date_ms>?3
               AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role IN ('drafts','junk','trash'))
             ORDER BY e.date_ms LIMIT 40"
        ))?;
        let mut out: Vec<Standing> = vec![];
        for m in &sent {
            // Whom it was promised to: a message to no one else promises nothing.
            let Some((name, address)) = m.to.first() else { continue };
            // What came after it there, read once a message, when it matters.
            let mut after: Option<Vec<After>> = None;
            let read = inbox_domain::caught::once(|| ("promise", &m.account, &m.entry, m.text.len()), || promise::promises(&m.text, day(m.date_ms)));
            for p in read.unwrap_or_default() {
                let stale = match p.due {
                    Some(d) => today > d + LATE,
                    None => clock.now_ms - m.date_ms > UNDATED,
                };
                if stale || done.contains(&(m.account.clone(), done_key(&m.conversation, &p.quote))) {
                    continue;
                }
                let thing = Thing::of(&p.quote);
                let about = &thing.about;
                // Sent to any of them somewhere else, about the same thing.
                let elsewhere = || {
                    m.to.iter()
                        .filter_map(|(_, a)| to_them.get(a.as_deref()?))
                        .flatten()
                        .map(|&i| &sent[i])
                        .any(|n| n.date_ms > m.date_ms && n.brings && (n.account != m.account || n.conversation != m.conversation) && know_text::hits(&format!("{} {} {}", n.subject, n.files, n.own), about) > 0)
                };
                if !about.is_empty() && elsewhere() {
                    continue;
                }
                if after.is_none() {
                    type Row = (Option<String>, i64, String, Option<String>, String);
                    let rows: Vec<Row> = later.query_map(params![m.account, m.conversation, m.date_ms], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<rusqlite::Result<_>>()?;
                    let read = || rows.into_iter().map(|(from, at, preview, text, files)| After { mine: from.is_some_and(|f| own.contains(&f.trim().to_lowercase())), day: day(at), own: know_text::own_text(text.as_deref().unwrap_or(&preview)), files }).collect();
                    // What came after can't be read: it may have settled it, and nothing is claimed.
                    let Some(read) = inbox_domain::caught::caught(read) else { break };
                    after = Some(read);
                }
                if inbox_domain::caught::caught(|| settled(after.as_deref().unwrap_or_default(), p.due, &thing)).unwrap_or(true) {
                    continue;
                }
                out.push(Standing {
                    account: m.account.clone(),
                    conversation: m.conversation.clone(),
                    entry: m.entry.clone(),
                    name: name.clone(),
                    address: address.clone(),
                    to: m.to.iter().filter_map(|(_, a)| a.clone()).collect(),
                    subject: m.subject.clone(),
                    quote: p.quote,
                    sent_ms: m.date_ms,
                    due_day: p.due,
                    tender: false,
                });
            }
        }
        // Said twice in one conversation: the newest saying of it is the one that stands.
        out.sort_by_key(|p| std::cmp::Reverse(p.sent_ms));
        let mut seen = BTreeSet::new();
        out.retain(|p| seen.insert((p.account.clone(), p.conversation.clone(), p.quote.to_lowercase())));
        out.sort_by_key(|p| (p.due_day.is_none(), p.due_day.unwrap_or(0), std::cmp::Reverse(p.sent_ms)));
        for p in &mut out {
            p.tender = inbox_domain::caught::caught(|| self.is_tender(&p.account, &p.conversation, &p.subject)).unwrap_or(Ok(true))?;
        }
        STANDING.with(|c| *c.borrow_mut() = Some((key, out.clone())));
        Ok(out)
    }

    /// Whether any words of a conversation's newest message are here, its plain part's or its HTML's.
    pub fn newest_has_words(&self, a: &str, conversation: &str) -> Result<bool> {
        let Some(newest) = self.newest_message(a, conversation)? else { return Ok(false) };
        Ok(self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM parts WHERE (a,entry)=(?1,?2) AND filename IS NULL AND trim(coalesce(readable,''),' '||char(9,10,13,160))<>'')")?.query_row(params![a, newest.id], |r| r.get(0))?)
    }

    /// The same of any conversation, by its key. One that isn't here is taken for one that is.
    pub fn conversation_is_tender(&self, a: &str, conversation: &str) -> Result<bool> {
        let title: Option<String> = self.db.prepare_cached("SELECT title FROM conversations WHERE (a,id)=(?1,?2)")?.query_row(params![a, conversation], |r| r.get(0)).optional()?;
        title.map_or(Ok(true), |title| self.is_tender(a, conversation, &title))
    }

    /// Whether a conversation is about something hard, by its subject and its newest messages' own
    /// words, whoever wrote them.
    fn is_tender(&self, a: &str, conversation: &str, subject: &str) -> Result<bool> {
        let mut q = self.db.prepare_cached(&format!(
            "SELECT e.preview,(SELECT group_concat(substr(readable,1,{TEXT}),char(31)) FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL)
             FROM entries e WHERE e.a=?1 AND e.conversation=?2 ORDER BY e.date_ms DESC LIMIT 20"
        ))?;
        let said = q
            .query_map(params![a, conversation], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?
            // Its plain words can be empty, or say less than its HTML: all there is counts. Each part by
            // itself, as a signature or a quote ends one of them and not the other.
            .map(|r| r.map(|(preview, text)| text.unwrap_or_default().split('\u{1f}').chain([preview.as_str()]).map(know_text::own_text).collect::<Vec<_>>()))
            .collect::<rusqlite::Result<Vec<_>>>()?
            .concat();
        Ok(tender::tender(std::iter::once(subject).chain(said.iter().map(String::as_str))))
    }

    /// The messages the person sent since a time, newest conversations first.
    fn sent_since(&self, since: i64, own: &BTreeSet<String>) -> Result<Vec<Sent>> {
        let own_json = serde_json::to_string(own).unwrap_or_else(|_| "[]".into());
        let visible = "SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')";
        let mine = "lower(trim(coalesce(endpoint,''))) IN (SELECT value FROM json_each(?2))";
        // Only conversations the person wrote in count towards the limit: newsletters and spam
        // would push a promise out of it in days.
        let sql = format!(
            "SELECT e.a,e.conversation,e.id,e.date_ms,c.title,e.preview,
               (SELECT substr(readable,1,{TEXT}) FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL ORDER BY p.mime='text/plain' DESC,p.id LIMIT 1),
               coalesce((SELECT group_concat(p.filename,' ') FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NOT NULL AND p.filename!=''),'')
             FROM (SELECT v.a,v.id,v.title FROM conversations v INDEXED BY by_date WHERE v.last_ms>=?1 AND v.a IN({visible})
                 AND EXISTS(SELECT 1 FROM entries WHERE a=v.a AND conversation=v.id AND date_ms>=?1 AND {mine})
                 AND EXISTS(SELECT 1 FROM scope_slot x WHERE (x.scope,x.a,x.id)=('@live',v.a,v.id))
               ORDER BY v.last_ms DESC,v.a,v.id LIMIT {LOOKED_AT}) c
             CROSS JOIN entries e ON (e.a,e.conversation)=(c.a,c.id)
             WHERE e.date_ms>=?1 AND lower(trim(coalesce(e.endpoint,''))) IN (SELECT value FROM json_each(?2))
               AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role IN ('drafts','junk','trash'))"
        );
        type Row = (String, String, String, i64, String, String, Option<String>, String);
        let rows: Vec<Row> = self.db.prepare(&sql)?.query_map(params![since, own_json], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?.collect::<rusqlite::Result<_>>()?;
        let mut recipients = self.db.prepare_cached("SELECT name,lower(trim(endpoint)) FROM recipients WHERE a=?1 AND entry=?2 AND role IN ('to','cc') ORDER BY role='to' DESC,ordinal")?;
        let mut out = Vec::with_capacity(rows.len());
        for (account, conversation, entry, date_ms, subject, preview, readable, files) in rows {
            let to = recipients
                .query_map([&account, &entry], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .filter(|(_, a)| a.as_deref().is_none_or(|a| !own.contains(a)))
                .collect();
            let text = readable.unwrap_or(preview);
            let Some(own_words) = inbox_domain::caught::once(|| ("sent", &account, &entry, text.len()), || know_text::own_text(&text)) else { continue };
            let brings = !files.is_empty() || says(&own_words, HERE_IT_IS);
            out.push(Sent { account, conversation, entry, date_ms, subject, text, own: own_words, brings, to, files });
        }
        Ok(out)
    }
}

/// What a promise is about: its words less those any message has ("I'll", "send", "Friday"). None
/// left, and nothing sent elsewhere can be told to be it.
fn about(quote: &str) -> Vec<String> {
    know_text::content_words(quote).into_iter().filter(|w| (w.chars().count() > 2 || w.chars().all(|c| c.is_ascii_digit())) && !ANY.contains(&w.as_str())).collect()
}
/// Words that say nothing of what was promised.
const ANY: &[&str] = &[
    "send", "sent", "share", "forward", "call", "ring", "text", "ping", "reply", "respond", "write", "check", "confirm", "ask", "find", "look", "review", "read", "sign", "bring", "drop", "pick", "follow", "circle", "come",
    "back", "make", "sure", "take", "give", "put", "out", "need", "going", "owe", "promise", "able", "try",
    "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "mon", "tue", "tues", "wed", "thu", "thur", "thurs", "fri", "sat", "sun",
    "january", "february", "march", "april", "june", "july", "august", "september", "october", "november", "december", "jan", "feb", "mar", "apr", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec",
    "today", "tonight", "tomorrow", "yesterday", "morning", "afternoon", "evening", "noon", "week", "weekend", "month", "end", "next", "later", "soon", "shortly", "first", "thing", "things", "once", "early", "late",
    "hour", "hours", "days", "minute", "minutes", "new", "one", "two", "off", "everything", "something", "anything",
];

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "me@x.test";
    static PROFILES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    struct Box {
        dir: std::path::PathBuf,
        st: Store,
        n: i64,
        clock: LocalClock,
    }
    impl Drop for Box {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Wednesday 9 December 2026, noon.
    fn now() -> i64 {
        days_from_civil(2026, 12, 9) * DAY + DAY / 2
    }
    /// Noon on a day of that December.
    fn on(day: u32) -> i64 {
        days_from_civil(2026, 12, day) * DAY + DAY / 2
    }

    impl Box {
        fn new() -> Result<Box> {
            let n = PROFILES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("inbox-promises-{}-{n}", std::process::id()));
            let _gone = std::fs::remove_dir_all(&dir);
            let mut st = Store::create(&dir, None, true)?;
            // As the engine opens one: the lists' tables are made then.
            st.init_credentials()?;
            st.init_google()?;
            st.init_outbox()?;
            st.init_submissions()?;
            st.init_attachments()?;
            st.init_search()?;
            st.enable_projection(0)?;
            st.db.execute("INSERT INTO accounts VALUES(?1,?1,'imap',?1,?1,0,'labels',0)", [A])?;
            Ok(Box { dir, st, n: 0, clock: LocalClock::new(now(), 0) })
        }
        /// A message in conversation `c`: the person's own to `other`, or `other`'s to them.
        fn mail(&mut self, c: &str, mine: bool, other: &str, day: u32, text: &str) -> Result<String> {
            self.mail_at(c, mine, other, on(day), text)
        }
        fn mail_at(&mut self, c: &str, mine: bool, other: &str, at: i64, text: &str) -> Result<String> {
            self.n += 1;
            let (id, at) = (format!("m{}", self.n), at + self.n);
            let (from, to) = if mine { (A, other) } else { (other, A) };
            let db = &self.st.db;
            db.execute("INSERT INTO conversations VALUES(?1,?2,?2,?3,'People',0) ON CONFLICT DO UPDATE SET last_ms=max(last_ms,?3)", params![A, c, at])?;
            db.execute("INSERT INTO entries(row_id,a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES(?1,?2,?3,?4,?5,?5,?6,'',0,0)", params![self.n, A, id, c, from, at])?;
            db.execute("INSERT INTO recipients(a,entry,role,ordinal,name,endpoint) VALUES(?1,?2,'to',0,?3,?3)", params![A, id, to])?;
            db.execute("INSERT INTO parts(a,entry,id,mime,filename,size,downloadable,readable) VALUES(?1,?2,'1','text/plain',NULL,1,1,?3)", params![A, id, text])?;
            db.execute("INSERT OR IGNORE INTO scope_slot(scope,a,id,date) VALUES('@live',?1,?2,?3)", params![A, c, at])?;
            Ok(id)
        }
        fn file(&mut self, entry: &str, name: &str) -> Result<()> {
            self.st.db.execute("INSERT INTO parts(a,entry,id,mime,filename,size,downloadable) VALUES(?1,?2,'2','application/pdf',?3,1,1)", params![A, entry, name])?;
            Ok(())
        }
        fn quotes(&self) -> Result<Vec<String>> {
            Ok(self.st.promises(&self.clock)?.into_iter().map(|p| p.quote).collect())
        }
    }

    #[test]
    fn standing_ones_come_soonest_first_with_their_sentence_and_day() -> Result<()> {
        let mut b = Box::new()?;
        b.mail("plain", true, "ana@x.test", 8, "I'll look into it.")?;
        b.mail("later", true, "bo@x.test", 8, "Thanks. I'll send the photos on Friday.")?;
        b.mail("late", true, "cy@x.test", 3, "I'll send the invoice tomorrow.")?;
        b.mail("theirs", false, "di@x.test", 8, "I'll send you the plan tomorrow.")?;
        let all = b.st.promises(&b.clock)?;
        assert_eq!(all.iter().map(|p| p.conversation.as_str()).collect::<Vec<_>>(), ["late", "later", "plain"]);
        assert_eq!(all[0].due_day, Some(days_from_civil(2026, 12, 4)));
        assert_eq!(all[0].address.as_deref(), Some("cy@x.test"));
        assert_eq!(all[1].quote, "I'll send the photos on Friday.");
        assert_eq!(all[2].due_day, None);
        Ok(())
    }

    #[test]
    fn it_goes_once_the_mail_says_it_was_kept() -> Result<()> {
        let mut b = Box::new()?;
        // A file sent in the conversation before the day.
        b.mail("file", true, "ana@x.test", 7, "I'll send the photos on Friday.")?;
        let m = b.mail("file", true, "ana@x.test", 8, "These came out well.")?;
        b.file(&m, "photos.pdf")?;
        // "Here you go", in words.
        b.mail("words", true, "bo@x.test", 7, "I'll send the link on Friday.")?;
        b.mail("words", true, "bo@x.test", 8, "Here you go: x.test/a")?;
        // Sent to them in a conversation of its own, about the same thing.
        b.mail("asked", true, "cy@x.test", 7, "I'll send the contract on Friday.")?;
        b.mail("apart", true, "cy@x.test", 8, "The contract is attached.")?;
        // They have it.
        b.mail("thanks", true, "di@x.test", 7, "I'll send the list on Friday.")?;
        b.mail("thanks", false, "di@x.test", 8, "Never mind, I found it.")?;
        // Written again on the day.
        b.mail("day", true, "ed@x.test", 1, "I'll call you on Monday.")?;
        b.mail("day", true, "ed@x.test", 7, "Good to talk.")?;
        assert_eq!(b.quotes()?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn other_mail_in_between_leaves_it_standing() -> Result<()> {
        let mut b = Box::new()?;
        b.mail("c", true, "ana@x.test", 7, "I'll send the contract on Friday.")?;
        // About something else before the day; their own reply; a file for them about another thing.
        b.mail("c", false, "ana@x.test", 7, "Great, thank you!")?;
        b.mail("c", true, "ana@x.test", 8, "Lunch at noon works.")?;
        let m = b.mail("other", true, "ana@x.test", 8, "The holiday pictures.")?;
        b.file(&m, "beach.pdf")?;
        assert_eq!(b.quotes()?, ["I'll send the contract on Friday."]);
        Ok(())
    }

    #[test]
    fn a_file_about_something_else_keeps_nothing() -> Result<()> {
        let mut b = Box::new()?;
        b.mail("lease", true, "ana@x.test", 7, "I'll send the signed lease on Friday.")?;
        let m = b.mail("lunch", true, "ana@x.test", 8, "Here are the lunch photos. I'll see you Friday, send my love to Bo!")?;
        b.file(&m, "lunch.jpg")?;
        assert_eq!(b.quotes()?, ["I'll send the signed lease on Friday."]);
        Ok(())
    }

    #[test]
    fn a_promise_to_two_people_is_kept_by_sending_it_to_either() -> Result<()> {
        let mut b = Box::new()?;
        let id = b.mail("deck", true, "ana@x.test", 7, "I'll send the budget deck on Friday.")?;
        b.st.db.execute("INSERT INTO recipients(a,entry,role,ordinal,name,endpoint) VALUES(?1,?2,'to',1,'Bo','bo@x.test')", params![A, id])?;
        assert_eq!(b.st.promises(&b.clock)?[0].to, ["ana@x.test", "bo@x.test"]);
        assert_eq!(b.st.wrote_to("bo@x.test", &b.clock)?.len(), 1, "it's on both their pages");
        let m = b.mail("apart", true, "bo@x.test", 8, "The budget, for you both.")?;
        b.file(&m, "budget.pdf")?;
        assert_eq!(b.quotes()?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn mail_the_person_never_wrote_in_does_not_push_a_promise_out() -> Result<()> {
        let mut b = Box::new()?;
        b.mail("old", true, "ana@x.test", 1, "I'll send the tax forms on the 25th.")?;
        b.st.db.execute_batch("BEGIN")?;
        for i in 0..LOOKED_AT + 5 {
            b.mail(&format!("news{i}"), false, "news@x.test", 8, "This week's offers.")?;
        }
        b.st.db.execute_batch("COMMIT")?;
        assert_eq!(b.quotes()?, ["I'll send the tax forms on the 25th."]);
        Ok(())
    }

    /// The hard sets (made up and labelled by someone who hadn't seen the rules): of the promises the
    /// rules read, those the rest of the conversation shows kept are gone the day after its last
    /// message, and those it doesn't still stand.
    #[test]
    fn what_a_conversation_shows_kept_is_let_go() -> Result<()> {
        #[derive(serde::Deserialize)]
        struct Later {
            from: String,
            day: String,
            file: bool,
            body: String,
        }
        #[derive(serde::Deserialize)]
        struct Labelled {
            quote: String,
            still_open: bool,
        }
        #[derive(serde::Deserialize)]
        struct Item {
            id: String,
            sent: String,
            body: String,
            later: Vec<Later>,
            promises: Vec<Labelled>,
        }
        let noon = |d: &str| {
            let n: Vec<i64> = d.split('-').map(|p| p.parse().expect("a date")).collect();
            days_from_civil(n[0], n[1] as u32, n[2] as u32) * DAY + DAY / 2
        };
        let letters = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
        let (mut let_go, mut nags, mut stand, mut lost) = (0, vec![], 0, vec![]);
        let sets = [include_str!("../../inbox-core/tests/data/promises-hard.jsonl"), include_str!("../../inbox-core/tests/data/promises-hard-2.jsonl"), include_str!("../../inbox-core/tests/data/promises-kept.jsonl"), include_str!("../../inbox-core/tests/data/promises-kept-2.jsonl")];
        // One store for them all, as it was again after each: making one took half a second.
        let mut b = Box::new()?;
        for line in sets.iter().flat_map(|s| s.lines()) {
            let it: Item = serde_json::from_str(line).expect("a line of the set");
            if it.promises.is_empty() {
                continue;
            }
            b.st.db.execute_batch("BEGIN")?;
            b.n = 0;
            b.mail_at("c", true, "ana@x.test", noon(&it.sent), &it.body)?;
            for l in &it.later {
                let m = b.mail_at("c", l.from == "me", "ana@x.test", noon(&l.day), &l.body)?;
                if l.file {
                    b.file(&m, "file.pdf")?;
                }
            }
            let last = it.later.iter().map(|l| noon(&l.day)).max().unwrap_or(noon(&it.sent));
            b.clock = LocalClock::new(last + DAY, 0);
            let shown: Vec<String> = b.quotes()?.iter().map(|q| letters(q)).collect();
            b.st.db.execute_batch("ROLLBACK")?;
            let read = promise::promises(&it.body, noon(&it.sent).div_euclid(DAY));
            for p in &it.promises {
                let same = |q: &str| letters(&p.quote).contains(q) || q.contains(&letters(&p.quote));
                if !read.iter().any(|r| same(&letters(&r.quote))) {
                    continue;
                }
                match (p.still_open, shown.iter().any(|q| same(q))) {
                    (false, false) => let_go += 1,
                    (false, true) => nags.push(it.id.clone()),
                    (true, true) => stand += 1,
                    (true, false) => lost.push(it.id.clone()),
                }
            }
        }
        println!("kept: {let_go} let go, {} still nag {nags:?}; open: {stand} stand, {} lost {lost:?}", nags.len(), lost.len());
        // On conversations not seen before: 23 of 43 let go and 38 of 47 standing, before the last rule.
        assert!(let_go >= 8 * (let_go + nags.len()) / 10, "nags about what was done: {nags:?}");
        assert!(stand >= 9 * (stand + lost.len()) / 10, "forgets what wasn't: {lost:?}");
        Ok(())
    }

    #[test]
    fn a_conversation_is_read_to_its_end() {
        let keys = Thing::of("I'll drop off the spare keys tomorrow.");
        let one = |mine: bool, own: &str, file: &str| After { mine, day: 10, own: own.into(), files: file.into() };
        let gone = |m: &[After]| settled(m, Some(9), &keys);
        assert!(gone(&[one(false, "Thank you so much for dropping off the keys!", "")]));
        assert!(gone(&[one(false, "Appreciate you bringing them over.", "")]));
        assert!(gone(&[one(false, "I've got the keys in hand!", "")]) && gone(&[one(false, "You're off the hook, Ray is going.", "")]));
        assert!(gone(&[one(true, "Here are the keys' numbers as promised.", "")]));
        // Thanked for something else, or for the offer; needed only later; nothing about it.
        for m in ["Thanks for offering!", "Great, thank you!", "Thanks for grabbing our packages.", "I don't need them until Friday.", "Got the parcel. Where are you?", "Did you see the match?"] {
            assert!(!gone(&[one(false, m, "")]), "{m}");
        }
        // Written again after the day, about being late or something else; another thing's file.
        assert!(!gone(&[one(true, "Sorry, it'll have to be Saturday.", "")]));
        assert!(!gone(&[one(true, "Here's the tile specification while I think of it.", "tiles.pdf")]));
        // Sent, but nothing came.
        assert!(!gone(&[one(true, "Attached!", "a.pdf"), one(false, "I think that's the wrong file?", "")]));
        assert!(gone(&[one(true, "Attached!", "a.pdf")]));
        // Told in words of its own, and thanked; not where there's a "but".
        let went = one(true, "The bibliography is standardized, looks ready to submit!", "");
        let paper = Thing::of("I'll check the bibliography formatting over the weekend.");
        assert!(settled(&[went, one(false, "Lifesaver, thank you!", "")], None, &paper));
        assert!(!settled(&[one(true, "The bibliography looks odd to me.", ""), one(false, "Thanks, but could you check the dates too?", "")], None, &paper));
        assert!(!gone(&[one(true, "Here are the keys: https://a.test/k", ""), one(false, "That link gives me a 404.", "")]));
        // Nothing to look for: writing again once the day has come will do.
        assert!(settled(&[one(true, "Good to talk.", "")], Some(9), &Thing::of("I'll call you on Monday.")));
        // Told as done, in the past of what was promised.
        for (promise, said) in [("I'll measure the bay window tonight.", "Just measured it: 58 by 64."), ("I'll call the dentist tomorrow.", "I called them this morning, we're moved to January."), ("I'll rotate the staging keys today.", "All rotated and in the vault."), ("I'll add her to the channel today.", "Done, the invite is out.")] {
            assert!(settled(&[one(true, said, "")], Some(99), &Thing::of(promise)), "{said}");
        }
        assert!(!settled(&[one(true, "I sent the tile samples.", "")], Some(99), &Thing::of("I'll send the wiring diagram on Friday.")));
        assert!(!settled(&[one(true, "I'll get the churn notes written up first thing Monday.", "")], Some(9), &Thing::of("I'll write up the churn notes and email them on Friday.")));
    }

    #[test]
    fn one_made_in_a_hard_conversation_is_marked() -> Result<()> {
        let mut b = Box::new()?;
        b.mail("plain", true, "ana@x.test", 8, "I'll send the photos on Friday.")?;
        // The word is theirs, after the promise.
        b.mail("hard", true, "bo@x.test", 8, "I'll bring the chairs on Friday.")?;
        b.mail("hard", false, "bo@x.test", 8, "Thank you. The chemotherapy starts on Monday.")?;
        let all: Vec<(String, bool)> = b.st.promises(&b.clock)?.into_iter().map(|p| (p.conversation, p.tender)).collect();
        assert_eq!(all.len(), 2, "both still stand, for whoever asks");
        assert!(all.contains(&("plain".into(), false)) && all.contains(&("hard".into(), true)));
        assert_eq!((b.st.wrote_to("ana@x.test", &b.clock)?.len(), b.st.wrote_to("bo@x.test", &b.clock)?.len()), (1, 0), "nor is it on their page");
        Ok(())
    }

    #[test]
    fn done_is_kept_and_can_be_taken_back() -> Result<()> {
        let mut b = Box::new()?;
        b.mail("c", true, "ana@x.test", 8, "I'll send the contract on Friday. I'll also ask Bo.")?;
        assert_eq!(b.quotes()?.len(), 2);
        b.st.promise_done(A, "c", "I'll also ask Bo.", true, now())?;
        assert_eq!(b.quotes()?, ["I'll send the contract on Friday."]);
        b.st.promise_done(A, "c", "I'll also ask Bo.", false, now())?;
        assert_eq!(b.quotes()?.len(), 2);
        Ok(())
    }

    #[test]
    fn done_lasts_and_leaves_the_profile_as_other_builds_know_it() -> Result<()> {
        let mut b = Box::new()?;
        b.mail("c", true, "ana@x.test", 8, "I'll send the contract on Friday.")?;
        b.st.promise_done(A, "c", "I'll send the contract on Friday.", true, now())?;
        // Said twice is said once.
        b.st.promise_done(A, "c", "I'll send the contract on Friday.", true, now())?;
        assert_eq!(b.st.db.query_row("SELECT count(*) FROM adaptive_dismissal", [], |r| r.get::<_, i64>(0))?, 1);
        assert_eq!(b.quotes()?, Vec::<String>::new());
        // No table of its own: every one here is one this shape already had.
        let own: i64 = b.st.db.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name LIKE '%promise%'", [], |r| r.get(0))?;
        assert_eq!(own, 0);
        Ok(())
    }

    #[test]
    fn old_ones_are_let_go() -> Result<()> {
        let mut b = Box::new()?;
        b.mail("c", true, "ana@x.test", 1, "I'll send the contract tomorrow.")?;
        b.mail("d", true, "bo@x.test", 1, "I'll look into it.")?;
        assert_eq!(b.quotes()?.len(), 2, "a week late is still said");
        b.clock = LocalClock::new(days_from_civil(2026, 12, 10) * DAY, 0);
        assert_eq!(b.quotes()?, ["I'll look into it."], "then it's let go");
        b.clock = LocalClock::new(days_from_civil(2026, 12, 17) * DAY, 0);
        assert_eq!(b.quotes()?, Vec::<String>::new(), "and one with no day, two weeks on");
        Ok(())
    }

    #[test]
    fn spam_trash_drafts_and_notes_to_self_promise_nothing() -> Result<()> {
        let mut b = Box::new()?;
        b.mail("gone", true, "ana@x.test", 8, "I'll send it on Friday.")?;
        b.st.db.execute("DELETE FROM scope_slot WHERE id='gone'", [])?;
        b.mail("self", true, A, 8, "I'll send it on Friday.")?;
        let m = b.mail("draft", true, "bo@x.test", 8, "I'll send it on Friday.")?;
        b.st.db.execute("INSERT INTO collections(a,id,name,role) VALUES(?1,'d','Drafts','drafts')", [A])?;
        b.st.db.execute("INSERT INTO memberships(a,entry,box) VALUES(?1,?2,'d')", [A, m.as_str()])?;
        assert_eq!(b.quotes()?, Vec::<String>::new());
        Ok(())
    }
}
