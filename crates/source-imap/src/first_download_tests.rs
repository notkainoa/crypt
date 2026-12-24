//! Older mail is asked for by the header lines that are read (`mime::HEADERS`), many at a time. The
//! records must be the ones whole headers give, whatever the mail and whatever the server.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use super::*;
use imap_codec::{ResponseCodec, decode::Decoder};
use imap_next::imap_types::response::Response;
use std::{
    collections::BTreeSet,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex as Lock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// A mail's header, as mail arrives: lines nobody reads around those that are, and something awkward.
fn mail(kind: u32) -> Vec<u8> {
    let head = b"Received: from mail.sender.example (mail.sender.example [192.0.2.1])\r\n\tby mx.provider.example; Tue, 1 Dec 2026 10:00:00 +0000\r\nDKIM-Signature: v=1; a=rsa-sha256; d=sender.example;\r\n h=From:To:Subject:Date;\r\n b=AbCdEf\r\nX-Report: To: nobody@trick.example\r\nARC-Seal: i=1; a=rsa-sha256\r\nReply-To: Desk <reply+0123456789abcdef0123@sender.example>\r\n";
    let rest: &[u8] = match kind {
        // Names in small letters, no space after the colon, long lines folded, an answer to others.
        1 => b"from:\"Ana, the second\" <ana@sender.example>\r\nto:one@mail.example,\r\n\ttwo@mail.example\r\ndate:Wed, 2 Dec 2026 11:00:00 +0100\r\nsubject:Re: a long\r\n  subject\r\nmessage-id:<b@sender.example>\r\nin-reply-to:<a@sender.example>\r\nreferences:<first@sender.example>\r\n <a@sender.example>\r\n",
        // A mailing.
        2 => b"From: News <news@sender.example>\r\nDate: Thu, 3 Dec 2026 10:00:00 +0000\r\nSubject: News\r\nList-Id: News <news.sender.example>\r\nList-Unsubscribe: <mailto:off@sender.example>,\r\n <https://sender.example/off?id=1>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\nPrecedence: bulk\r\nAuto-Submitted: auto-generated\r\nX-Auto-Response-Suppress: All\r\nFeedback-ID: 1:2:3:sender\r\nContent-Type: multipart/mixed;\r\n boundary=\"b\"\r\nX-Mailer: made up\r\n",
        // Sent on through other addresses, and vouched for twice: only the first word counts.
        3 => b"Delivered-To: last@mail.example\r\nX-Forwarded-To: last@mail.example\r\nX-Forwarded-For: before@mail.example last@mail.example\r\nDelivered-To: first@mail.example\r\nAuthentication-Results: mx.provider.example; dmarc=pass header.from=sender.example\r\nReceived-SPF: pass\r\nAuthentication-Results: mx.provider.example; dmarc=pass header.from=other.example\r\nX-Original-To: alias@mail.example\r\nFrom: ana@sender.example\r\nTo: list@mail.example\r\nBcc: Hidden <hidden@mail.example>\r\nDate: Fri, 4 Dec 2026 10:00:00 +0000\r\nSubject: Sent on\r\nMessage-ID: <d@sender.example>\r\n",
        // Bytes that aren't UTF-8 (in a line nobody reads too), and a letter split across two words.
        4 => b"X-Place: M\xfcnchen\r\nFrom: J\xf6rg <joerg@sender.example>\r\nTo: =?utf-8?B?w4RubmE=?= <anna@mail.example>\r\nDate: Sat, 5 Dec 2026 10:00:00 +0000\r\nSubject: =?utf-8?B?4o?= =?utf-8?B?KC?= f\xfcr dich\r\nX-Next: =?utf-8?Q?=C3?=\r\nMessage-ID: <e@sender.example>\r\n",
        5 => b"From: ana@sender.example\r\nDate: Sun, 6 Dec 2026 10:00:00 +0000\r\nSubject: ...\r\nContent-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"\r\n",
        // No subject: asked for whole.
        6 => b"From: ana@sender.example\r\nDate: Mon, 7 Dec 2026 10:00:00 +0000\r\nMessage-ID: <g@sender.example>\r\n",
        // Twice what belongs there once.
        7 => b"From: one@sender.example\r\nFrom: two@sender.example\r\nTo: a@mail.example\r\nTo: b@mail.example\r\nCc: c@mail.example\r\nCc: d@mail.example\r\nDate: Tue, 8 Dec 2026 10:00:00 +0000\r\nDate: Tue, 8 Dec 2020 10:00:00 +0000\r\nSubject: One\r\nSubject: Two\r\nMessage-ID: <h1@sender.example>\r\nMessage-ID: <h2@sender.example>\r\n",
        _ => b"From: Ana <ana@sender.example>\r\nTo: Me <me@mail.example>\r\nCc: you@mail.example\r\nDate: Tue, 1 Dec 2026 10:00:00 +0000\r\nSubject: Hello\r\nMessage-ID: <a@sender.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n",
    };
    [head.as_slice(), rest, b"X-Last: 1\r\n\r\n"].concat()
}
const KINDS: u32 = 8;

/// Single lines as a server gives them (RFC 3501 6.4.5): in the mail's order, then an empty line.
fn lines(raw: &[u8], wanted: impl Fn(&str) -> bool) -> Vec<u8> {
    let (mut out, mut take) = (vec![], false);
    for line in raw.split_inclusive(|b| *b == b'\n') {
        if line == b"\r\n" {
            break;
        }
        if !matches!(line.first(), Some(b' ' | b'\t')) {
            let name = line.split(|b| *b == b':').next().unwrap_or_default();
            take = wanted(String::from_utf8_lossy(name).trim());
        }
        if take {
            out.extend_from_slice(line);
        }
    }
    out.extend_from_slice(b"\r\n");
    out
}
fn listed(name: &str) -> bool {
    mime::HEADERS.iter().any(|h| h.eq_ignore_ascii_case(name))
}
fn answer(uid: u32, dated: bool, section: &str, header: &[u8]) -> Vec<u8> {
    let date = if dated { format!("INTERNALDATE \"{:02}-Nov-2026 10:00:00 +0000\" ", uid % 28 + 1) } else { String::new() };
    let start = format!("* {uid} FETCH (UID {uid} FLAGS (\\Seen) {date}RFC822.SIZE 900 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"utf-8\") NIL NIL \"7BIT\" 5 1) BODY[{section}]<0> {{{}}}\r\n", header.len());
    [start.as_bytes(), header, b")\r\n"].concat()
}
/// The record made of a header, by the way every answer takes. The server's date is left out, so that
/// the mail's own is read.
fn record(section: &str, header: &[u8]) -> String {
    let line = answer(7, false, section, header);
    let Ok((rest, Response::Data(Data::Fetch { items, .. }))) = ResponseCodec::new().decode(&line) else {
        panic!("{section} isn't read: {}", String::from_utf8_lossy(header));
    };
    assert!(rest.is_empty());
    format!("{:?}", mime::header(Some("provider.example"), "acc", "acc:box:x", 7, items.as_ref()).expect("a record"))
}

#[test]
fn the_lines_asked_for_give_the_record_whole_headers_give() {
    let section = format!("HEADER.FIELDS ({})", mime::HEADERS.join(" "));
    for kind in 0..KINDS {
        let whole = mail(kind);
        let short = lines(&whole, listed);
        assert!(short.len() < whole.len());
        assert_eq!(record(&section, &short), record("HEADER", &whole), "kind {kind}");
    }
}

/// Every name that could be a header's, in the code that reads them and in the standards, is put into
/// a mail with values of every sort. One that changes the record is read, so it must be asked for.
#[test]
fn every_line_that_is_read_is_asked_for() {
    const STANDARD: &str = "Date From Sender Reply-To To Cc Bcc Subject Message-ID In-Reply-To References Comments Keywords Received Return-Path \
        Resent-Date Resent-From Resent-Sender Resent-To Resent-Cc Resent-Bcc Resent-Message-ID MIME-Version Content-Type Content-ID \
        Content-Transfer-Encoding Content-Description Content-Disposition Content-Language Content-Location Content-Class List-Id List-Help \
        List-Archive List-Owner List-Post List-Subscribe List-Unsubscribe List-Unsubscribe-Post Precedence Priority Importance Sensitivity \
        X-Priority X-MSMail-Priority Auto-Submitted X-Auto-Response-Suppress Feedback-ID X-Feedback-ID Delivered-To Envelope-To X-Envelope-To \
        X-Forwarded-For X-Forwarded-To X-Original-To X-Original-From Apparently-To Errors-To Authentication-Results Received-SPF \
        DKIM-Signature ARC-Seal ARC-Message-Signature ARC-Authentication-Results Thread-Topic Thread-Index Organization User-Agent X-Mailer \
        X-Spam-Status X-Spam-Flag X-Entity-Ref-ID X-Google-Smtp-Source X-Received BIMI-Selector Autocrypt Disposition-Notification-To";
    const VALUES: [&str; 11] = [
        "Probe <probe@sender.example>",
        "<probe@id.example>",
        "bulk",
        "auto-generated",
        "Re: a probe",
        "Tue, 1 Dec 2026 10:00:00 +0000",
        "multipart/mixed; boundary=b",
        "multipart/encrypted; boundary=b",
        "List-Unsubscribe=One-Click",
        "<https://sender.example/off>",
        "mx.provider.example; dmarc=pass header.from=sender.example",
    ];
    let code = [include_str!("mime.rs"), include_str!("../../inbox-source/src/lib.rs"), include_str!("../../inbox-source/src/domain.rs")];
    let named = code.iter().flat_map(|c| c.split('"')).filter(|w| (2..=60).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    let names: BTreeSet<String> = STANDARD.split_whitespace().chain(named).map(str::to_ascii_lowercase).collect();
    let mut read = BTreeSet::new();
    for base in ["X-Nothing: 1\r\n\r\n", "From: a@sender.example\r\n\r\n"] {
        let plain = record("HEADER", base.as_bytes());
        for name in &names {
            if VALUES.iter().any(|v| record("HEADER", format!("{name}: {v}\r\n{base}").as_bytes()) != plain) {
                read.insert(name.clone());
            }
        }
    }
    let asked: BTreeSet<String> = mime::HEADERS.iter().map(|h| h.to_ascii_lowercase()).collect();
    assert_eq!(read, asked, "read by the code, and asked for (mime::HEADERS)");
}

/// How a server answers a request for single lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lines {
    Right,
    Refused,
    /// An empty header for every mail.
    None,
    /// One line is always left out.
    Without(&'static str),
    /// Mail 50 is left out of the answer.
    SkipsOne,
    /// The connection goes in the middle of the second answer.
    CutOff,
}
const MAILS: u32 = 200;

fn fetched(line: &str, lines_as: Lines, times: &AtomicUsize) -> (Vec<u8>, &'static str) {
    let set = line.split(' ').nth(3).unwrap_or_default();
    let uids = set.split(',').flat_map(|p| {
        let mut ends = p.split(':').filter_map(|n| n.parse::<u32>().ok());
        let first = ends.next().unwrap_or(1);
        first..=ends.next().unwrap_or(first)
    });
    let short = line.contains("HEADER.FIELDS");
    if short && lines_as == Lines::Refused {
        return (vec![], "BAD what is that");
    }
    let mut out = vec![];
    for uid in uids {
        // One without a subject, the others of every kind.
        let raw = mail(if uid == 100 { 6 } else { [0, 1, 2, 3, 4, 5, 7][uid as usize % 7] });
        if !line.contains("BODY") {
            out.extend(format!("* {uid} FETCH (UID {uid} INTERNALDATE \"{:02}-Nov-2026 10:00:00 +0000\")\r\n", uid % 28 + 1).into_bytes());
        } else if !short {
            out.extend(answer(uid, true, "HEADER", &raw));
        } else if lines_as != Lines::SkipsOne || uid != 50 {
            let asked = line.split_once("FIELDS (").and_then(|v| v.1.split_once(')')).map_or("", |v| v.0);
            let gives = |name: &str| match lines_as {
                Lines::None => false,
                Lines::Without(left) if name.eq_ignore_ascii_case(left) => false,
                _ => asked.split(' ').any(|a| a.eq_ignore_ascii_case(name)),
            };
            out.extend(answer(uid, true, &format!("HEADER.FIELDS ({asked})"), &lines(&raw, gives)));
        }
    }
    if short && lines_as == Lines::CutOff && times.fetch_add(1, Ordering::Relaxed) == 1 {
        out.truncate(out.len() / 2);
        return (out, "");
    }
    (out, "OK done")
}
/// A made-up server with one folder. Everything it is asked is noted.
async fn serve(listener: tokio::net::TcpListener, tls: tokio_rustls::TlsAcceptor, lines_as: Lines, said: Arc<Lock<Vec<String>>>) {
    let times = Arc::new(AtomicUsize::new(0));
    while let Ok((socket, _)) = listener.accept().await {
        let (tls, said, times) = (tls.clone(), said.clone(), times.clone());
        tokio::spawn(async move {
            let Ok(stream) = tls.accept(socket).await else { return };
            let mut stream = BufReader::new(stream);
            let _hello = stream.get_mut().write_all(b"* OK ready\r\n").await;
            let mut line = String::new();
            while matches!(stream.read_line(&mut line).await, Ok(n) if n > 0) {
                let asked = std::mem::take(&mut line);
                let asked = asked.trim_end();
                let mut words = asked.split(' ');
                let tag = words.next().unwrap_or("*");
                let (data, end) = match (words.next().unwrap_or_default(), words.next().unwrap_or_default()) {
                    ("CAPABILITY", _) => (b"* CAPABILITY IMAP4rev1\r\n".to_vec(), "OK done"),
                    ("LIST", _) => (b"* LIST () \"/\" INBOX\r\n".to_vec(), "OK done"),
                    ("EXAMINE", _) => (format!("* {MAILS} EXISTS\r\n* OK [UIDVALIDITY 7] numbers\r\n").into_bytes(), "OK done"),
                    ("STATUS", _) => (b"* STATUS INBOX (UNSEEN 0)\r\n".to_vec(), "OK done"),
                    ("UID", "SEARCH") => (format!("* SEARCH {}\r\n", (1..=MAILS).map(|n| n.to_string()).collect::<Vec<_>>().join(" ")).into_bytes(), "OK done"),
                    ("UID", "FETCH") => fetched(asked, lines_as, &times),
                    _ => (vec![], "OK done"),
                };
                said.lock().unwrap().push(asked.to_owned());
                let _sent = stream.get_mut().write_all(&data).await;
                if end.is_empty() {
                    let _sent = stream.get_mut().flush().await;
                    return;
                }
                let _sent = stream.get_mut().write_all(format!("{tag} {end}\r\n").as_bytes()).await;
                let _sent = stream.get_mut().flush().await;
            }
        });
    }
}
struct NoLimit;
impl s::download::Download for NoLimit {
    fn wait(&self, _bytes: usize) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
    fn response(&self, _elapsed: Duration) {}
    fn throttled(&self) {}
}
/// A whole folder read in pages of 64, as older mail or as mail somebody waits for: every change in
/// its order, and what the server was asked.
fn download(lines_as: Lines, older: bool) -> (Vec<String>, Vec<String>) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()]).unwrap().self_signed(&key).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap())
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let said = Arc::new(Lock::new(vec![]));
        tokio::spawn(serve(listener, tokio_rustls::TlsAcceptor::from(Arc::new(config)), lines_as, said.clone()));
        let config = Config {
            name: "acc".into(),
            host: "127.0.0.1".into(),
            port,
            tls: Tls::Implicit,
            user: format!("first-download-{port}@mail.test"),
            test_ca: None,
            fixture: false,
            xoauth2: false,
            writes: false,
            at: vec![],
        };
        let source = Imap::connect(&config, "made-up", vec![]).await.expect("signed in");
        let stream = format!("acc:box:{}", b64("INBOX"));
        let mut progress = s::Progress { checkpoint: None, continuation: None };
        let mut changes = vec![];
        loop {
            let meter = older.then(|| Arc::new(NoLimit) as Arc<dyn s::download::Download>);
            let pull = s::Source::pull(&source, s::PullRequest { new_only: false, stream: stream.clone(), progress: progress.clone(), page_size: 64 });
            let page = INVENTORY_READ.scope(meter, pull).await.expect("a page");
            changes.extend(page.changes.iter().map(|c| format!("{c:?}")));
            match page.end {
                s::PageEnd::Window(next) => progress.continuation = Some(next),
                s::PageEnd::Complete(_) => break,
                _ => panic!("the folder wasn't read to its end"),
            }
        }
        let said = said.lock().unwrap().clone();
        (changes, said)
    })
}
fn count(said: &[String], what: &str) -> usize {
    said.iter().filter(|line| line.contains(what)).count()
}

#[test]
fn older_mail_takes_a_question_for_every_window_and_the_folder_is_opened_once() {
    // As it was asked for before, eight at a time (and as what somebody waits for still is).
    let (before, asked) = download(Lines::Right, false);
    assert_eq!(before.iter().filter(|c| c.starts_with("Entry(")).count(), MAILS as usize);
    assert_eq!((count(&asked, "BODY.PEEK[HEADER]"), count(&asked, "HEADER.FIELDS")), (25, 0));
    let (after, asked) = download(Lines::Right, true);
    assert_eq!(after, before);
    // Three windows of 64 and one of 8; whole: the one that proves the server, and the one mail
    // without a subject.
    assert_eq!((count(&asked, "HEADER.FIELDS"), count(&asked, "BODY.PEEK[HEADER]")), (4, 2));
    assert_eq!(count(&asked, " EXAMINE "), 1);
}
#[test]
fn a_server_that_gives_no_single_lines_is_asked_as_before() {
    let (whole, _) = download(Lines::Right, false);
    for (server, tries) in [(Lines::Refused, 1), (Lines::Without("Reply-To"), 1), (Lines::None, usize::from(SHORT_TRIES))] {
        let (changes, asked) = download(server, true);
        assert_eq!(changes, whole, "{server:?}");
        assert_eq!(count(&asked, "HEADER.FIELDS"), tries, "{server:?}");
    }
}
#[test]
fn a_mail_left_out_and_a_connection_lost_cost_no_mail_and_bring_none_twice() {
    let (whole, _) = download(Lines::Right, false);
    for (server, opened) in [(Lines::SkipsOne, 1), (Lines::CutOff, 2)] {
        let (changes, asked) = download(server, true);
        assert_eq!(changes, whole, "{server:?}");
        assert_eq!(count(&asked, " EXAMINE "), opened, "{server:?}");
        // And it goes on with single lines.
        assert_eq!(count(&asked, "HEADER.FIELDS"), 4, "{server:?}");
    }
}
