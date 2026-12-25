//! Search's words, read the way the engine reads them (inbox_store::search::parse), so the
//! field can help while the person types: what an operator expects next, which tokens the
//! engine would quietly ignore and why, and the quiet filter chips under the field.
//!
//! The engine accepts every query: a value it can't use (before:soon, is:urgent, a label that
//! isn't there) is dropped without a word. These checks say so in place instead.

use std::cell::RefCell;
use std::ops::Range;

thread_local! {
    /// The person's own addresses, for from:me and to:me (`set_me`).
    static ME: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// The person's own addresses, as the directory has them: from:me and to:me search for them.
pub fn set_me(addresses: Vec<String>) {
    let mut out: Vec<String> = Vec::new();
    for a in addresses.into_iter().map(|a| a.trim().to_lowercase()).filter(|a| a.contains('@')) {
        if !out.contains(&a) {
            out.push(a);
        }
    }
    ME.with_borrow_mut(|me| *me = out);
}

/// Tokens the engine would ignore: their bytes and why.
pub type Problems = Vec<(Range<usize>, String)>;
/// What the token being typed could become: its bytes, and choices as (shown, inserted).
pub type Suggestions = (Range<usize>, Vec<(String, String)>);

pub use inbox_core::search_text::{Token, tokens, HAS_VALUES, IS_VALUES, left_out};

/// The filters ⇧U and ⇧S put in the words (`Event::Filter`), as the chips do.
pub const UNREAD: &str = "is:unread";
pub const STARRED: &str = "is:starred";

/// The role words in: takes besides a label's name.
pub const ROLE_WORDS: &[&str] = &["inbox", "sent", "drafts", "starred", "trash", "spam", "archive", "all"];

/// A date filter the engine takes (before:, after:, older_than:, newer_than: with a value it
/// reads): only these count as a filter that's on.
pub fn date_filter_ok(t: &Token) -> bool {
    match t.op.as_deref() {
        Some("before" | "after") => date_ok(&t.value),
        Some("older_than" | "newer_than") => age_ok(&t.value),
        _ => false,
    }
}

fn date_ok(v: &str) -> bool {
    let parts: Vec<&str> = v.split(['-', '/']).collect();
    let [y, m, d] = parts.as_slice() else { return false };
    matches!((y.parse::<i64>(), m.parse::<i64>(), d.parse::<i64>()), (Ok(y), Ok(m), Ok(d)) if (1900..=9999).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d))
}

fn age_ok(v: &str) -> bool {
    let Some(at) = v.find(|c: char| !c.is_ascii_digit()) else { return false };
    at > 0 && matches!(&v[at..], "d" | "w" | "m" | "y" | "h")
}

/// What's wrong with each token the engine would ignore, as the field says it. labels are the
/// names in: can take (lowercased). The token being typed (no space after it yet) isn't judged
/// until the person moves on.
pub fn problems(q: &str, labels: &[String]) -> Problems {
    let toks = tokens(q);
    let typing = !q.ends_with(char::is_whitespace);
    let mut out = Vec::new();
    for (n, t) in toks.iter().enumerate() {
        // OR joins words, phrases, from:, to: and subject: (the engine's round 4); beside any
        // other filter it's refused (orNeedsText).
        if t.op.is_none() && &q[t.range.clone()] == "OR" {
            let joins = |x: Option<&Token>| x.is_none_or(|x| x.op.as_deref().is_none_or(|o| matches!(o, "from" | "to" | "cc" | "with" | "subject")));
            if !joins(n.checked_sub(1).and_then(|p| toks.get(p))) || !joins(toks.get(n + 1)) {
                out.push((t.range.clone(), "OR joins words, names and subjects, not other filters.".to_owned()));
            }
            continue;
        }
        if left_out(&q[t.range.clone()]) {
            out.push((t.range.clone(), format!("Aplos Mail can't leave words out yet: “{}” isn't searched.", &q[t.range.clone()])));
            continue;
        }
        let Some(op) = &t.op else { continue };
        let v = t.value.to_lowercase();
        // The word being typed is let be while it can still become something valid; one that
        // can't (is:nonsense) is marked at once (3R1).
        if typing && n + 1 == toks.len() && could_become(op, &v, labels) {
            continue;
        }
        let why = match op.as_str() {
            "from" | "to" | "cc" | "with" if v == "me" && ME.with_borrow(Vec::is_empty) => Some(format!("{op}:me needs an account of your own.")),
            "from" | "to" | "cc" | "with" | "subject" | "filename" => None,
            "is" if !IS_VALUES.contains(&v.as_str()) => Some(format!("is: takes {}.", IS_VALUES.join(", "))),
            "has" if !HAS_VALUES.contains(&v.as_str()) => Some("has: takes attachment.".to_owned()),
            "before" | "after" if !date_ok(&v) => Some(format!("{op}: takes a date like 2026-11-01.")),
            "older_than" | "newer_than" if !age_ok(&v) => Some(format!("{op}: takes an age like 7d, 2w, 3m or 1y.")),
            "in" | "label" if !ROLE_WORDS.contains(&v.as_str()) && !labels.contains(&v) => Some(format!("There's no label called “{}”.", t.value)),
            "is" | "has" | "before" | "after" | "older_than" | "newer_than" | "in" | "label" => None,
            _ => Some(format!("{op}: isn't a filter; it's searched as words.")),
        };
        if let Some(why) = why {
            out.push((t.range.clone(), why));
        }
    }
    out
}

/// What the token being typed could become: the bytes it covers, and choices as (shown,
/// inserted). After from: or to:, people; after in:, labels; after is: and has:, their values.
pub fn suggestions(q: &str, people: &[(String, String)], labels: &[String]) -> Option<Suggestions> {
    if q.ends_with(char::is_whitespace) {
        return None;
    }
    let t = tokens(q).pop()?;
    let op = t.op.clone()?;
    let typed = t.value.to_lowercase();
    let pick = |all: Vec<(String, String)>| -> Vec<(String, String)> { all.into_iter().filter(|(shown, ins)| typed.is_empty() || shown.to_lowercase().contains(&typed) || ins.to_lowercase().contains(&typed)).take(6).collect() };
    let quote = |v: &str| if v.contains(char::is_whitespace) { format!("\"{v}\"") } else { v.to_owned() };
    let choices = match op.as_str() {
        "from" | "to" | "with" => pick(
            ME.with_borrow(|me| (!me.is_empty()).then(|| ("me".to_owned(), format!("{op}:me "))))
                .into_iter()
                .chain(people.iter().map(|(name, address)| {
                    let shown = if name.is_empty() || name == address { address.clone() } else { format!("{name} · {address}") };
                    (shown, format!("{op}:{} ", quote(address)))
                }))
                .collect(),
        ),
        "in" | "label" => pick(ROLE_WORDS.iter().map(|w| (w.to_string(), format!("in:{w} "))).chain(labels.iter().map(|l| (l.clone(), format!("in:{} ", quote(l))))).collect()),
        "is" => pick(IS_VALUES.iter().map(|v| (v.to_string(), format!("is:{v} "))).collect()),
        "has" => pick(HAS_VALUES.iter().map(|v| (v.to_string(), format!("has:{v} "))).collect()),
        _ => return None,
    };
    // Nothing to offer once the value is exactly the one choice.
    let typed_tok = &q[t.range.clone()];
    if choices.is_empty() || (choices.len() == 1 && choices[0].1.trim().eq_ignore_ascii_case(typed_tok)) {
        return None;
    }
    Some((t.range, choices))
}

/// The words with an entity chosen (Enter or Tab on it, or a click): its plain words give way
/// to `from:VALUE`, put first, and every operator stays as typed ("cyber is:unread" with
/// "example.org" → "from:example.org is:unread "). Ends with a space, so the next word typed
/// is a word of its own.
pub fn scope_to(q: &str, value: &str) -> String {
    let mut out = format!("from:{}", if value.contains(char::is_whitespace) { format!("\"{value}\"") } else { value.to_owned() });
    for t in tokens(q) {
        if t.op.is_some() {
            out.push(' ');
            out.push_str(&q[t.range.clone()]);
        }
    }
    out.push(' ');
    out
}

/// The query with choice in place of the bytes range.
pub fn replace(q: &str, range: Range<usize>, choice: &str) -> String {
    format!("{}{}{}", &q[..range.start], choice, q[range.end..].trim_start())
}

/// Whether the query holds this filter (its chip is on).
pub fn has(q: &str, filter: &str) -> bool {
    tokens(q).iter().any(|t| q[t.range.clone()].eq_ignore_ascii_case(filter))
}

/// A chip pressed: its filter added at the end, or taken out if it was there.
pub fn toggle(q: &str, filter: &str) -> String {
    if has(q, filter) {
        let kept: Vec<&str> = tokens(q).iter().map(|t| &q[t.range.clone()]).filter(|t| !t.eq_ignore_ascii_case(filter)).collect();
        let mut s = kept.join(" ");
        if !s.is_empty() {
            s.push(' ');
        }
        s
    } else {
        let mut s = q.trim_end().to_owned();
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(filter);
        if !filter.ends_with(':') {
            s.push(' ');
        }
        s
    }
}

/// The plain words, for marking matches where the engine gave no ranges.
pub fn words(q: &str) -> Vec<String> {
    tokens(q).into_iter().filter(|t| t.op.is_none() || t.op.as_deref() == Some("subject")).map(|t| t.value.to_lowercase()).filter(|w| !w.is_empty()).collect()
}

pub fn engine_text(q: &str) -> String {
    ME.with_borrow(|me| inbox_core::search_text::engine_text(q, me))
}

/// Whether the operator being typed could still become valid as it's finished.
fn could_become(op: &str, v: &str, labels: &[String]) -> bool {
    match op {
        "is" => IS_VALUES.iter().any(|x| x.starts_with(v)),
        "has" => HAS_VALUES.iter().any(|x| x.starts_with(v)),
        "in" | "label" => ROLE_WORDS.iter().any(|x| x.starts_with(v)) || labels.iter().any(|l| l.starts_with(v)),
        "before" | "after" | "older_than" | "newer_than" | "from" | "to" | "cc" | "with" | "subject" | "filename" => true,
        _ => false,
    }
}
