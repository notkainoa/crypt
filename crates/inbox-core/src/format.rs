//! Text a row or the reader shows, derived from the model.

use crate::mailbox::Directory;
use crate::model::{Address, Thread};

/// The person a conversation's row leads with: the first sender who isn't the owner, else the
/// first recipient of the owner's first message. Rows take their initials from this, so they
/// always match the first name `participants` prints.
pub fn lead<'a>(thread: &'a Thread, dir: &Directory) -> Option<&'a Address> {
    thread.messages.iter().map(|m| &m.from).find(|a| !dir.is_mine(&a.email)).or_else(|| thread.messages.first().and_then(|m| m.to.first()))
}

/// Up to two initials for a name: the first alphanumeric character of its first two words
/// ("Harbor Coffee Co." is HC, "\"Sarah\" Lee" is SL, "ßeta Alpha" is capped to two characters).
pub fn initials(name: &str) -> String {
    name.split(|c: char| c.is_whitespace() || c == '-')
        .filter_map(|w| w.chars().find(|c| c.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .take(2)
        .collect()
}

/// "Marcus, Tomás, me" for a conversation; the full name for a single sender.
pub fn participants(thread: &Thread, dir: &Directory) -> String {
    let mut names: Vec<&Address> = Vec::new();
    for m in thread.messages.iter() {
        if !names.iter().any(|a| a.email == m.from.email) {
            names.push(&m.from);
        }
    }
    if let [only] = names.as_slice() {
        return if dir.is_mine(&only.email) { "me".into() } else { only.name.clone() };
    }
    names.iter().map(|a| if dir.is_mine(&a.email) { "me" } else { a.first_name() }).collect::<Vec<_>>().join(", ")
}

/// "Marcus Bell, me".
pub fn names(list: &[Address], dir: &Directory) -> String {
    list.iter().map(|a| if dir.is_mine(&a.email) { "me" } else { a.name.as_str() }).collect::<Vec<_>>().join(", ")
}

/// "180 KB", "2.4 MB".
pub fn file_size(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round().max(1.0))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::initials;

    #[test]
    fn initials_handles_punctuation_and_sharp_s() {
        assert_eq!(initials("Harbor Coffee Co."), "HC");
        assert_eq!(initials("\"Sarah\" Lee"), "SL");
        assert_eq!(initials("(Acme) Support"), "AS");
        assert_eq!(initials("ßeta Alpha"), "SS");
        assert_eq!(initials("🎉"), "");
    }
}
