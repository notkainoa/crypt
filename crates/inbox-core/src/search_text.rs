//! Search field words shared by the desktop and readers of saved inbox splits.
use std::ops::Range;

/// One token of the query: its bytes, its operator (lowercased) and value when it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub range: Range<usize>,
    pub op: Option<String>,
    pub value: String,
}

/// The query's tokens: whitespace-separated, a quoted run kept whole.
pub fn tokens(q: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = q.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].1.is_whitespace() {
            i += 1;
            continue;
        }
        let start = chars[i].0;
        let mut quoted = false;
        while i < chars.len() && (quoted || !chars[i].1.is_whitespace()) {
            if chars[i].1 == '"' {
                quoted = !quoted;
            }
            i += 1;
        }
        let end = chars.get(i).map_or(q.len(), |c| c.0);
        let text = &q[start..end];
        let (op, value) = match text.split_once(':') {
            Some((k, v)) if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphabetic() || c == '_') && !text.starts_with('"') => (Some(k.to_ascii_lowercase()), v.trim_matches('"').to_owned()),
            _ => (None, text.trim_matches('"').to_owned()),
        };
        out.push(Token { range: start..end, op, value });
    }
    out
}

pub const IS_VALUES: &[&str] = &["unread", "read", "starred", "unstarred", "unanswered", "waiting", "promised"];
pub const HAS_VALUES: &[&str] = &["attachment", "attachments"];
/// A word with a minus before it, which other mail apps leave out of the results: the engine
/// can't, and would look for the word itself.
pub fn left_out(raw: &str) -> bool {
    raw.len() > 1 && raw.starts_with('-')
}

/// The words of a search meant to be left out ("-acme"). What it finds has them all the same, so nothing
/// may be done to all of that.
pub fn left_out_words(q: &str) -> Vec<&str> {
    tokens(q).into_iter().map(|t| &q[t.range]).filter(|raw| left_out(raw)).collect()
}

/// What goes to the engine: the words less any operator still waiting for its value ("from:"
/// as the person picks someone), which the engine would otherwise search for as a word.
pub fn engine_text(q: &str, addresses: &[String]) -> String {
    tokens(q)
        .iter()
        .filter(|t| !(t.op.is_some() && t.value.is_empty()) && !left_out(&q[t.range.clone()]))
        .map(|t| match t.op.as_deref() {
            // from:me and to:me: the person's own addresses, any of them (OR joins them).
            Some(op @ ("from" | "to" | "cc")) if t.value.eq_ignore_ascii_case("me") && !addresses.is_empty() => addresses.iter().map(|a| format!("{op}:{a}")).collect::<Vec<_>>().join(" OR "),
            // with: someone: mail either way, from them or to them.
            Some("with") => {
                let v = &q[t.range.clone()][5..];
                let ways: Vec<String> = if t.value.eq_ignore_ascii_case("me") && !addresses.is_empty() { addresses.iter().flat_map(|a| [format!("from:{a}"), format!("to:{a}")]).collect() } else { vec![format!("from:{v}"), format!("to:{v}")] };
                ways.join(" OR ")
            }
            // A value is: or has: doesn't take would be ignored and match everything; it's
            // looked for as a word instead, as the field's mark says.
            Some("is") if !IS_VALUES.contains(&t.value.to_lowercase().as_str()) => t.value.clone(),
            Some("has") if !HAS_VALUES.contains(&t.value.to_lowercase().as_str()) => t.value.clone(),
            _ => q[t.range.clone()].to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a split's search asks for read mail: the engine keeps one `is:read`/`is:unread`
/// field and the last of the two wins, so a count asked with `is:unread` first would come back
/// as read mail's.
fn read_only(query: &str) -> bool {
    tokens(query)
        .into_iter()
        .rev()
        .find(|t| t.op.as_deref() == Some("is") && (t.value.eq_ignore_ascii_case("read") || t.value.eq_ignore_ascii_case("unread")))
        .is_some_and(|t| t.value.eq_ignore_ascii_case("read"))
}

/// The search command accepts at most 1,024 bytes after field normalization.
pub fn readable(text: &str) -> bool {
    !text.is_empty() && text.len() <= 1024
}

/// The unread tally is a separate saved search, prefixed so its last typed word
/// keeps its prefix match. A read-only or unreadable split has no unread tally.
pub fn unread_split_text(query: &str, text: &str) -> Option<String> {
    if !readable(text) || read_only(query) { return None; }
    let unread = format!("is:unread {text}");
    readable(&unread).then_some(unread)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_to_leave_out_are_told_apart() {
        assert_eq!(left_out_words("invoice -acme"), ["-acme"]);
        assert_eq!(left_out_words("-\"two words\" -from:ana@x.test e-mail"), ["-\"two words\"", "-from:ana@x.test"]);
        assert!(left_out_words("invoice - acme \"-acme\" 2026-12-24").is_empty());
        assert_eq!(engine_text("invoice -acme", &[]), "invoice");
    }
}
