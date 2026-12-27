//! What somebody means by the words they type in Settings' search: at once, on this computer, with
//! no AI and nothing sent anywhere.
//!
//! Every setting comes with the words for it (`words.rs`) and with ways people ask for it. A
//! query is matched against both: a word counts for as much as it tells settings apart (one that
//! only one setting has says more than "mail"), and also when it is half typed, mistyped, in
//! another form, or another word for the same thing. Things people look for that Aplos has no
//! setting for are listed the same way, so the search can say so instead of guessing.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use super::words::{ALIKE, MISSING, SETTINGS};

/// What a query comes to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// The settings meant, best first (at most [`MOST`]).
    pub ids: Vec<&'static str>,
    /// Aplos has no such setting: what it is, in words that follow "Aplos has no setting for".
    /// `ids` are the nearest then.
    pub missing: Option<&'static str>,
}

/// Never more results than fit in a glance.
pub const MOST: usize = 4;

/// Words that hold a sentence together and say nothing about which setting is meant.
const EMPTY: &str = "a an the i im ive id me my mine myself we our us you your it its this that these those is are am be been being was were \
    to of in at by for from with and or but so if as into onto than then there here how what whats when where which who why whom does do did done doesnt \
    dont didnt can cant cannot could couldnt should shouldnt would wouldnt will wont may might must need needs want wants wanted wish let lets please pls plz thanks \
    thank hey hi hello ok okay just really very too much many some any all each ever still again also only even \
    have has had having got get gets getting give given gives aplos app application setting settings option options preference preferences config \
    configure thing things something anything stuff way ways like mean trying try tried keep keeps go goes going possible able somehow";
/// Words that only say that something is to be changed: they count a little.
const FAINT: &str = "turn turned turning off on stop stops change changed changing set make makes put use using show shows showing enable disable activate \
    deactivate switch switching adjust edit manage choose pick select remove add new more less see find open opens mail mails email emails message messages \
    not no without instead back up down out over always never every about";

struct Doc {
    id: &'static str,
    /// Its name, as terms.
    name: HashSet<String>,
    /// Its own words, and what each counts for.
    terms: HashMap<String, f32>,
    /// Ways to ask for it, as terms.
    asks: Vec<Vec<String>>,
    missing: Option<&'static str>,
}

struct Index {
    docs: Vec<Doc>,
    /// How much a term tells settings apart.
    rare: HashMap<String, f32>,
    /// Every known word as it is written, with its term: slips and half words are looked for in these.
    vocabulary: Vec<(Vec<char>, String)>,
    /// The groups of [`ALIKE`] a term is in.
    alike: HashMap<String, Vec<u16>>,
    groups: Vec<Vec<String>>,
}

fn set(words: &'static str) -> HashSet<&'static str> {
    words.split_whitespace().collect()
}

fn empty_words() -> &'static HashSet<&'static str> {
    static S: OnceLock<HashSet<&'static str>> = OnceLock::new();
    S.get_or_init(|| set(EMPTY))
}

fn faint_words() -> &'static HashSet<&'static str> {
    static S: OnceLock<HashSet<&'static str>> = OnceLock::new();
    S.get_or_init(|| set(FAINT))
}

/// Lowercase words; "don't" and "e-mail" are one word each.
fn split(s: &str) -> Vec<String> {
    let s = s.to_lowercase().replace(['\'', '’', '`'], "").replace("e-mail", "email").replace("sign-in", "signin").replace("log-in", "login").replace("pop-up", "popup").replace("wi-fi", "wifi");
    // The slip everybody makes, which is a word too.
    let s = s.replace("quite ", "quiet ").replace("about me", "aboutme").replace("about myself", "aboutme").replace("send/receive", "sendreceive");
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// A word without its ending, so that "notifications", "notified" and "notifying" meet.
fn stem(w: &str) -> String {
    let n = w.chars().count();
    if n <= 3 || !w.is_ascii() {
        return w.to_owned();
    }
    let undouble = |s: &str| -> String {
        let b = s.as_bytes();
        let twice = b.len() > 3 && b[b.len() - 1] == b[b.len() - 2] && !matches!(b[b.len() - 1], b's' | b'l' | b'e' | b'o');
        s[..s.len() - usize::from(twice)].to_owned()
    };
    for (end, least, with) in [("ifications", 3, "ify"), ("ification", 3, "ify"), ("ations", 4, ""), ("ation", 4, ""), ("ingly", 4, ""), ("ments", 4, ""), ("ment", 4, ""), ("ness", 4, ""), ("ies", 3, "y"), ("ied", 3, "y"), ("ying", 3, "y"), ("ings", 3, ""), ("ing", 3, ""), ("ers", 4, ""), ("er", 4, ""), ("ed", 3, ""), ("ly", 4, ""), ("es", 4, ""), ("s", 3, "")] {
        if let Some(root) = w.strip_suffix(end)
            && root.len() >= least
            && !(end == "s" && root.ends_with('s'))
        {
            let root = if with.is_empty() { undouble(root) } else { root.to_owned() };
            return format!("{}{with}", root.strip_suffix('e').filter(|r| r.len() >= 3 && with.is_empty()).unwrap_or(&root));
        }
    }
    w.strip_suffix('e').filter(|r| r.len() >= 3).unwrap_or(w).to_owned()
}

/// The words of `s` that say something, without their endings.
fn terms(s: &str) -> Vec<String> {
    split(s).iter().filter(|w| !empty_words().contains(w.as_str())).map(|w| stem(w)).collect()
}

fn faint(term: &str) -> bool {
    static S: OnceLock<HashSet<String>> = OnceLock::new();
    S.get_or_init(|| faint_words().iter().map(|w| stem(w)).collect()).contains(term)
}

fn index() -> &'static Index {
    static I: OnceLock<Index> = OnceLock::new();
    I.get_or_init(|| {
        let mut docs = Vec::new();
        let settings = SETTINGS.iter().map(|&(id, title, words, asks)| (id, title, words, asks, None));
        let missing = MISSING.iter().map(|&(what, words, asks, near)| (near, "", words, asks, Some(what)));
        for (id, title, words, asks, missing) in settings.chain(missing) {
            let mut own: HashMap<String, f32> = HashMap::new();
            for (s, counts) in [(title, 1.0_f32), (words, 0.9)] {
                for t in terms(s) {
                    let c = own.entry(t).or_insert(0.0);
                    *c = c.max(counts);
                }
            }
            let asks: Vec<Vec<String>> = asks.split('|').map(terms).filter(|a| !a.is_empty()).collect();
            // A word many of its askers use is one of its own words too.
            let mut times: HashMap<&str, u32> = HashMap::new();
            for t in asks.iter().flat_map(|a| a.iter().collect::<HashSet<_>>()) {
                *times.entry(t).or_default() += 1;
            }
            for (t, n) in times {
                let c = own.entry(t.to_owned()).or_insert(0.0);
                *c = c.max((0.35 + 0.12 * n as f32).min(0.8));
            }
            docs.push(Doc { id, name: terms(title).into_iter().collect(), terms: own, asks, missing });
        }
        let n = docs.len() as f32;
        let mut seen: HashMap<String, f32> = HashMap::new();
        for d in &docs {
            for (t, c) in &d.terms {
                *seen.entry(t.clone()).or_default() += c.min(1.0);
            }
        }
        let rare = seen.iter().map(|(t, df)| (t.clone(), (1.0 + n / (0.6 + df)).ln() * if faint(t) { 0.22 } else { 1.0 })).collect();
        let groups: Vec<Vec<String>> = ALIKE.iter().map(|g| g.split_whitespace().map(stem).collect()).collect();
        let mut alike: HashMap<String, Vec<u16>> = HashMap::new();
        for (n, g) in groups.iter().enumerate() {
            for t in g {
                alike.entry(t.clone()).or_default().push(n as u16);
            }
        }
        let everything = SETTINGS.iter().chain(MISSING).flat_map(|d| [d.1, d.2, d.3]).chain(ALIKE.iter().copied());
        let written: HashSet<String> = everything.flat_map(split).filter(|w| !empty_words().contains(w.as_str())).collect();
        let vocabulary = written.into_iter().map(|w| (w.chars().collect(), stem(&w))).filter(|(_, t)| seen.contains_key(t) || alike.contains_key(t)).collect();
        Index { docs, rare, vocabulary, alike, groups }
    })
}

/// How many slips of the finger lie between two words, up to `most` (two swapped letters are one).
fn slips(a: &[char], b: &[char], most: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > most {
        return None;
    }
    let mut before: Vec<usize> = Vec::new();
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut now = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            now[j] = (last[j] + 1).min(now[j - 1] + 1).min(last[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                now[j] = now[j].min(before[j - 2] + 1);
            }
        }
        before = std::mem::replace(&mut last, now);
    }
    last.last().copied().filter(|&d| d <= most)
}

/// The known terms a typed word may stand for, and how sure that is.
fn stands_for(ix: &Index, word: &str, last: bool) -> HashMap<String, f32> {
    let mut out: HashMap<String, f32> = HashMap::new();
    let term = stem(word);
    let known = ix.rare.contains_key(&term) || ix.alike.contains_key(&term);
    if known {
        out.insert(term.clone(), 1.0);
    }
    let letters: Vec<char> = word.chars().collect();
    let long = letters.len();
    let mut near: Vec<(f32, &String)> = Vec::new();
    for (known_word, v) in &ix.vocabulary {
        if *v == term {
            continue;
        }
        let theirs = known_word.len();
        // Half typed: the last word most of all.
        if theirs > long && long >= 2 && (long >= 3 || last) && known_word.starts_with(&letters) {
            let share = long as f32 / theirs as f32;
            near.push((if last { 0.62 + 0.33 * share } else { 0.4 + 0.45 * share }, v));
        }
        if known || long < 4 || theirs < 4 {
            continue;
        }
        // Two words run together.
        if long >= theirs + 3 && theirs >= 5 && letters.starts_with(known_word) {
            near.push((0.6, v));
        }
        // One slip in a short word is another word as often as not ("test" isn't "text").
        let first = if letters[0] == known_word[0] { 0.0 } else { 0.2 };
        if let Some(d) = slips(&letters, known_word, if long >= 7 { 2 } else { 1 }) {
            near.push((0.98 - SLIP * d as f32 / long as f32 - first - if long == 4 { 0.12 } else { 0.0 }, v));
        } else if last && long >= 5 && theirs > long && slips(&letters, &known_word[..long], 1).is_some() {
            near.push((0.5 - first, v));
        }
    }
    for (sure, v) in near {
        let c = out.entry(v.clone()).or_insert(0.0);
        *c = c.max(sure);
    }
    // Other words for the same thing.
    let direct: Vec<(String, f32)> = out.iter().map(|(t, s)| (t.clone(), *s)).collect();
    for (t, sure) in direct {
        for g in ix.alike.get(&t).into_iter().flatten() {
            for other in &ix.groups[*g as usize] {
                let c = out.entry(other.clone()).or_insert(0.0);
                *c = c.max(sure * 0.78);
            }
        }
    }
    out
}

/// Every setting with how well it answers `query` (0 to about 1), best first; what Aplos doesn't
/// have among them.
fn ranked(query: &str) -> Vec<(f32, &'static Doc)> {
    let ix = index();
    let words: Vec<String> = split(query);
    let kept: Vec<&String> = words.iter().filter(|w| !empty_words().contains(w.as_str())).collect();
    // Nothing but small words ("about", "all"): they are all there is to go by.
    let kept: Vec<&String> = if kept.is_empty() { words.iter().filter(|w| w.len() > 1).collect() } else { kept };
    if kept.is_empty() {
        return Vec::new();
    }
    let n = kept.len();
    let whole_name: HashSet<String> = terms(query).into_iter().collect();
    let typed_on = !query.ends_with(char::is_whitespace);
    let common = (1.0 + ix.docs.len() as f32).ln() * 0.8;
    let asked: Vec<(HashMap<String, f32>, f32)> = kept
        .iter()
        .enumerate()
        .map(|(at, w)| {
            let means = stands_for(ix, w, at + 1 == n && typed_on);
            // What the word is worth: as its best meaning; an unknown one still counts against.
            let worth = means.iter().map(|(t, sure)| sure * ix.rare.get(t).copied().unwrap_or(0.0)).fold(0.0_f32, f32::max);
            let worth = if faint(&stem(w)) { 0.5 } else if worth == 0.0 { common * UNKNOWN } else { worth.max(common * 0.5) };
            (means, worth)
        })
        .collect();
    // A long sentence is not meant less: what its few telling words say is what counts.
    let mut worths: Vec<f32> = asked.iter().map(|a| a.1).collect();
    worths.sort_by(|a, b| b.total_cmp(a));
    let whole: f32 = worths.iter().take(TELLING).sum::<f32>() + REST * worths.iter().skip(TELLING).sum::<f32>();
    let mut out: Vec<(f32, &Doc)> = ix
        .docs
        .iter()
        .map(|d| {
            let part = |means: &HashMap<String, f32>, has: &dyn Fn(&str) -> f32| means.iter().map(|(t, sure)| sure * has(t)).fold(0.0_f32, f32::max);
            let own: f32 = asked.iter().map(|(means, worth)| worth * part(means, &|t| d.terms.get(t).copied().unwrap_or(0.0))).sum::<f32>() / whole;
            // The way to ask that is most like this one: what they share of both.
            let asks = d
                .asks
                .iter()
                .map(|a| {
                    let of_query: f32 = asked.iter().map(|(means, worth)| worth * part(means, &|t| f32::from(u8::from(a.iter().any(|x| x == t))))).sum::<f32>() / whole;
                    let (mut hit, mut all) = (0.0, 0.0);
                    for t in a {
                        let worth = ix.rare.get(t).copied().unwrap_or(common);
                        all += worth;
                        hit += worth * asked.iter().map(|(means, _)| means.get(t).copied().unwrap_or(0.0)).fold(0.0_f32, f32::max);
                    }
                    let of_ask = if all > 0.0 { hit / all } else { 0.0 };
                    if of_query + of_ask == 0.0 { 0.0 } else { 0.62 * of_query + 0.38 * of_ask }
                })
                .fold(0.0_f32, f32::max);
            // Its very name, whole.
            let named = if !d.name.is_empty() && d.name == whole_name { 0.4 } else { 0.0 };
            (named + 0.55 * own.max(asks * 0.9) + 0.45 * asks.max(own * 0.75), d)
        })
        .collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out
}

/// Under this nothing is meant that Settings knows.
const SURE: f32 = 0.44;
/// How likely a second result must be beside the first, and any after it.
const SECOND: f32 = 0.78;
const MORE: f32 = 0.86;
/// How much a slip takes from a word's worth, for its length.
const SLIP: f32 = 1.7;
/// How many of a query's words are weighed in full, and the rest's share.
const TELLING: usize = 3;
const REST: f32 = 0.35;
/// What a word nobody knows counts against, beside a common one.
const UNKNOWN: f32 = 0.8;

/// What `query` means.
pub fn find(query: &str) -> Found {
    let all = ranked(query);
    let Some(&(best, first)) = all.first() else { return Found::default() };
    if best < SURE {
        return Found::default();
    }
    // One right answer among guesses looks like a guess: a second only where it is nearly as likely,
    // more only where nothing tells them apart ("text").
    let near = all.iter().filter(|(_, d)| d.missing.is_none()).enumerate().take_while(|(n, (s, _))| *s >= best * if *n < 2 { SECOND } else { MORE }).map(|(_, (_, d))| d.id);
    if let Some(what) = first.missing {
        let mut ids: Vec<&'static str> = first.id.split_whitespace().collect();
        ids.extend(near.filter(|id| !first.id.split_whitespace().any(|x| x == *id)));
        ids.truncate(3);
        return Found { ids, missing: Some(what) };
    }
    Found { ids: near.take(MOST).collect(), missing: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_is_meant() {
        for (q, id) in [
            ("stop buzzing me at night", "quiet-hours"),
            ("text too small", "text-size"),
            ("why is my mail disappearing", "expired-codes"),
            ("use claude", "ai"),
            ("emails going out from wrong address", "addresses"),
            ("dark theme", "mode"),
            ("notificatons", "notify"),
            ("signture", "signatures"),
            ("claude thinking", "ai-thinking"),
            ("flag", "shortcuts"),
            ("flagged", "shortcuts"),
            ("dividers", "list-dividers"),
            ("separators", "list-dividers"),
        ] {
            assert_eq!(find(q).ids.first(), Some(&id), "{q}: {:?}", find(q));
        }
        assert!(find("lines").ids.contains(&"list-dividers"), "lines: {:?}", find("lines"));
    }

    #[test]
    fn says_what_it_does_not_have_and_what_it_does_not_know() {
        let away = find("vacation responder");
        assert!(away.missing.is_some() && !away.ids.is_empty(), "{away:?}");
        for q in ["", "   ", "qwxzv", "banana bread recipe"] {
            assert_eq!(find(q), Found::default(), "{q}");
        }
    }

    /// Half a word, whole words in another order, and one slip all lead to the same place.
    #[test]
    fn is_forgiving() {
        for q in ["quiet hours", "hours quiet", "quiet hou", "quite hours", "QUIET  HOURS!"] {
            assert_eq!(find(q).ids.first(), Some(&"quiet-hours"), "{q}: {:?}", find(q));
        }
    }

    #[test]
    fn every_name_finds_its_own_setting_first() {
        for (id, title, ..) in SETTINGS {
            assert_eq!(find(title).ids.first(), Some(id), "{title}: {:?}", find(title));
        }
    }
}
