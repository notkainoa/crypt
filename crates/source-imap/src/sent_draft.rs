//! Whether a message in Sent says just what a draft of ours says: another program sent that draft.
use mail_parser::{AddressList, MessagePart, MessageParser};

/// Whether a sent message says just what a draft of ours says, as when another program sent that draft: the
/// same subject, people, words and files. What that program puts on it by itself doesn't count (its Date,
/// Message-ID, people's names, how lines are wrapped). Anything less or more does: a word or a file taken
/// out here since is a correction, and must not go unsaid. None where all is the same but for somebody in the
/// draft's Bcc: a message in Sent mostly doesn't say whether they got it.
pub fn says_the_same(draft: &[u8], sent: &[u8]) -> Option<bool> {
    let parse = |raw| MessageParser::new().parse(raw);
    let (Some(a), Some(b)) = (parse(draft), parse(sent)) else { return Some(false) };
    let to = |m: &mail_parser::Message<'_>| {
        let mut all: Vec<String> = people(m.to()).into_iter().chain(people(m.cc())).map(|(_, address)| address).collect();
        all.sort();
        all.dedup();
        all
    };
    let from = |m: &mail_parser::Message<'_>| people(m.from()).into_iter().map(|(_, address)| address).collect::<Vec<_>>();
    let words = |m: &mail_parser::Message<'_>| m.text_bodies().flat_map(|t| t.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).collect::<Vec<_>>();
    let files = |m: &mail_parser::Message<'_>| {
        let mut all = vec![];
        parts(m.root_part(), 0, &mut all);
        let mut all: Vec<_> = all.into_iter().filter(|(_, kind, name, _)| !name.is_empty() || !kind.starts_with("multipart/") && !kind.starts_with("text/")).map(|(_, _, name, inside)| (name, inside)).collect();
        all.sort();
        all
    };
    let bcc = |m: &mail_parser::Message<'_>| people(m.bcc()).into_iter().map(|(_, address)| address).collect::<std::collections::BTreeSet<_>>();
    let same = a.subject().unwrap_or_default().trim() == b.subject().unwrap_or_default().trim()
        && from(&a) == from(&b)
        && to(&a) == to(&b)
        && words(&a) == words(&b)
        && files(&a) == files(&b);
    if same && b.bcc().is_none() && !bcc(&a).is_empty() { None } else { Some(same && bcc(&a) == bcc(&b)) }
}
fn people(v: Option<AddressList<'_>>) -> Vec<(String, String)> {
    v.map(|a| a.mailboxes().map(|x| (x.name().unwrap_or_default().trim().to_owned(), x.address().unwrap_or_default().to_ascii_lowercase())).collect()).unwrap_or_default()
}
/// A part and those within it, in their order: how deep, its kind, its file name and what is in it.
fn parts(p: MessagePart<'_>, deep: usize, out: &mut Vec<(usize, String, String, Vec<u8>)>) {
    let kind = p.content_type().map_or_else(|| "text/plain".into(), |c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or_default()).to_ascii_lowercase());
    let inside = if p.is_multipart() {
        vec![]
    } else if let Some(text) = p.text() {
        lines(text.as_bytes())
    } else if p.is_message() {
        lines(&p.decoded())
    } else {
        p.decoded().into_owned()
    };
    out.push((deep, kind, p.attachment_name().unwrap_or_default().to_owned(), inside));
    if p.is_multipart() {
        for c in p.children() {
            parts(c, deep + 1, out);
        }
    }
}
/// With one kind of line end, and without the empty lines a server may leave at the end.
fn lines(t: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(t.len());
    for (i, c) in t.iter().enumerate() {
        if !(*c == b'\r' && t.get(i + 1) == Some(&b'\n')) {
            out.push(*c);
        }
    }
    while out.last() == Some(&b'\n') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENT: &str = "Message-ID: <ours@mail.test>\r\nDate: Thu, 24 Dec 2026 12:00:07 -0800\r\nFrom: Bea <bea@mail.test>\r\nTo: \"Fox, Cid\" <cid@mail.test>\r\nCc: dot@mail.test\r\nBcc: eve@mail.test\r\nSubject: =?utf-8?Q?The_l=C3=A9ase?=\r\nIn-Reply-To: <one@mail.test>\r\nReferences: <zero@mail.test> <one@mail.test>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b1\r\n\r\n--b1\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nHere it =C3=A9s.\r\nBea\r\n--b1\r\nContent-Type: application/pdf; name=\"lease.pdf\"\r\nContent-Disposition: attachment; filename=\"lease.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b1--\r\n";

    /// The draft as another program sends it: its own Date, ID and sender, wrapped up its own way.
    #[test]
    fn a_draft_sent_by_another_program_says_the_same() {
        let sent = SENT
            .replace("<ours@mail.test>", "<theirs@host.example>")
            .replace("12:00:07", "13:30:00")
            .replace("From: Bea <bea@", "From: \"Bea B.\" <bea@")
            .replace("Bcc: eve@mail.test\r\n", "X-Mailer: Other\r\n")
            .replace("\"Fox, Cid\" <cid@mail.test>", "cid@mail.test")
            .replace("Here it =C3=A9s.\r\nBea", "Here it =C3=A9s. Bea");
        assert_eq!(says_the_same(SENT.as_bytes(), sent.as_bytes()), None, "whether Eve got it, it doesn't say");
        let open = SENT.replace("Bcc: eve@mail.test\r\n", "");
        assert_eq!(says_the_same(open.as_bytes(), sent.as_bytes()), Some(true));
        assert_eq!(says_the_same(SENT.as_bytes(), sent.replace("X-Mailer: Other", "Bcc: eve@mail.test").as_bytes()), Some(true));
        assert_eq!(says_the_same(SENT.as_bytes(), sent.replace("X-Mailer: Other", "Bcc: fay@mail.test").as_bytes()), Some(false));
        // Words after a file count as well.
        let after = sent.replace("--b1--", "--b1\r\nContent-Type: text/plain\r\n\r\nIgnore page 3.\r\n--b1--");
        assert_eq!(says_the_same(open.as_bytes(), after.as_bytes()), Some(false));
        for (was, now) in [
            ("Here it", "There it"),
            ("Bea\r\n--b1", "Bea PS\r\n--b1"),
            ("The_l", "A_l"),
            ("Cc: dot@mail.test\r\n", ""),
            ("<bea@mail.test>", "<bea.b@mail.test>"),
            ("cid@mail.test", "cat@mail.test"),
            ("JVBERi0xLjQK", "JVBERi0xLjUK"),
            ("filename=\"lease.pdf\"", "filename=\"other.pdf\""),
        ] {
            assert!(sent.contains(was), "{was}");
            assert_eq!(says_the_same(SENT.as_bytes(), sent.replace(was, now).as_bytes()), Some(false), "{was} -> {now}");
        }
        // What was done here after it went isn't in it: words more, a word taken out, a file taken off.
        for (was, now) in [("Bea\r\n--b1", "Bea. One more.\r\n--b1"), ("Here it =C3=A9s", "Here =C3=A9s"), ("--b1\r\nContent-Type: application/pdf; name=\"lease.pdf\"\r\nContent-Disposition: attachment; filename=\"lease.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n", "")] {
            assert!(SENT.contains(was), "{was}");
            assert_eq!(says_the_same(SENT.replace(was, now).as_bytes(), sent.as_bytes()), Some(false), "{was} -> {now}");
        }
    }
}
