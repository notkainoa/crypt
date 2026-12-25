//! Whether a message in Sent is the very one that went out from here. Some servers give what they send
//! a Message-ID of their own, so it isn't found by its own; then all the rest has to be the same.
use mail_parser::{AddressList, MessagePart, MessageParser, TextList};

/// When a message says it was written, to the second.
pub fn date_of(raw: &[u8]) -> Option<i64> {
    MessageParser::new().parse_headers(raw)?.date().filter(|d| d.is_valid()).map(|d| d.to_timestamp())
}
/// All that a person sees or answers is the same: Date, From, To, Cc, subject, what it replies to, the
/// whole text and every file, byte for byte. Of the sender only the address: Gmail puts the name there
/// that it has for it. How a part was wrapped up for the way, and how its lines
/// end, doesn't count. Bcc does where the copy says it.
pub fn same_mail(ours: &[u8], copy: &[u8]) -> bool {
    let parse = |raw| MessageParser::new().parse(raw);
    let (Some(a), Some(b)) = (parse(ours), parse(copy)) else { return false };
    let date = date_of(ours);
    date.is_some()
        && date == date_of(copy)
        && a.subject().unwrap_or_default().trim() == b.subject().unwrap_or_default().trim()
        && ids(a.in_reply_to()) == ids(b.in_reply_to())
        && ids(a.references()) == ids(b.references())
        && addresses(a.from()) == addresses(b.from())
        && people(a.to()) == people(b.to())
        && people(a.cc()) == people(b.cc())
        && (b.bcc().is_none() || people(a.bcc()) == people(b.bcc()))
        && {
            let (mut ours, mut theirs) = (vec![], vec![]);
            parts(a.root_part(), 0, &mut ours);
            parts(b.root_part(), 0, &mut theirs);
            ours == theirs
        }
}
fn ids(v: Option<TextList<'_>>) -> Vec<String> {
    v.map(|l| l.iter().map(str::to_owned).collect()).unwrap_or_default()
}
fn people(v: Option<AddressList<'_>>) -> Vec<(String, String)> {
    v.map(|a| a.mailboxes().map(|x| (x.name().unwrap_or_default().trim().to_owned(), x.address().unwrap_or_default().to_ascii_lowercase())).collect()).unwrap_or_default()
}
fn addresses(v: Option<AddressList<'_>>) -> Vec<String> {
    people(v).into_iter().map(|p| p.1).collect()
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

    #[test]
    fn a_copy_wrapped_up_otherwise_is_the_same_mail() {
        let copy = SENT
            .replace("<ours@mail.test>", "<theirs@host.example>")
            .replace("Message-ID", "Received: from here\r\nMessage-Id")
            .replace("Bcc: eve@mail.test\r\n", "")
            .replace("12:00:07 -0800", "20:00:07 +0000")
            .replace("=?utf-8?Q?The_l=C3=A9ase?=", "=?utf-8?B?VGhlIGzDqWFzZQ==?=")
            .replace("quoted-printable\r\n\r\nHere it =C3=A9s.", "8bit\r\n\r\nHere it és.")
            .replace("b1", "other");
        assert!(same_mail(SENT.as_bytes(), copy.as_bytes()));
        assert!(same_mail(SENT.as_bytes(), copy.replace("\r\n", "\n").as_bytes()));
        assert!(same_mail(SENT.as_bytes(), copy.replace("Bea <bea@", "\"Bea Fox (work)\" <Bea@").as_bytes()), "the sender's name");
    }

    #[test]
    fn anything_else_is_another_mail() {
        for (was, now) in [
            ("12:00:07", "12:00:08"),
            ("Bea <bea@", "Bea <ben@"),
            ("\"Fox, Cid\" <", "Fox <"),
            ("cid@mail.test", "cat@mail.test"),
            ("Cc: dot@mail.test\r\n", ""),
            ("eve@mail.test", "fay@mail.test"),
            ("The_l", "A_l"),
            ("In-Reply-To: <one@", "In-Reply-To: <two@"),
            ("<zero@mail.test> <one", "<one"),
            ("Here it", "There it"),
            ("Bea\r\n--b1", "Bea\r\nPS: no\r\n--b1"),
            ("JVBERi0xLjQK", "JVBERi0xLjUK"),
            ("filename=\"lease.pdf\"", "filename=\"other.pdf\""),
            ("Date: Thu, 24 Dec 2026 12:00:07 -0800\r\n", ""),
            // Cut short.
            ("JVBERi0xLjQK\r\n--b1--\r\n", "JVBE"),
        ] {
            assert!(SENT.contains(was), "{was}");
            assert!(!same_mail(SENT.as_bytes(), SENT.replace(was, now).as_bytes()), "{was} -> {now}");
        }
    }
}
