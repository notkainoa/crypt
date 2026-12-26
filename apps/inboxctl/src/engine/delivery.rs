//! inboxctl delivery-check FROM TO --allow-send: four messages each way between two of the
//! person's own accounts (plain, with a file, a reply, non-ASCII names), each followed to the
//! other side and compared with what was sent; the test messages trashed afterwards. Sending is
//! allowed for this run only (Options.send_for_run); nothing about it is kept.
//! FROM and TO the same account (round 9): the same messages to its own address, one way, each
//! found once in Sent and once in Inbox (on Gmail one message may be both).
use super::{Client, Result, e};
use std::time::{Duration, Instant};

struct Sent {
    label: String,
    from: String,
    to: String,
    subject: String,
    body_line: String,
    to_name: Option<String>,
    file: Option<(String, String)>,
    mid: String,
    /// The From address the draft used (an alias when it is the account's default).
    from_addr: String,
    /// Round 12: Gmail's own ID for what it accepted (read back by ID, not waited for by sync).
    remote: Option<String>,
}
fn draft(a: e::Answer) -> Result<e::Draft> {
    match a {
        e::Answer::Draft(d) | e::Answer::Attached { draft: d, .. } => Ok(d),
        _ => Err("invalid draft reply".into()),
    }
}
fn outgoing(a: e::Answer) -> Result<e::Outgoing> {
    match a {
        e::Answer::Submission(s) => Ok(s),
        _ => Err("invalid submission reply".into()),
    }
}
fn bare(m: &str) -> String {
    m.trim().trim_start_matches('<').trim_end_matches('>').to_ascii_lowercase()
}
/// Deterministic bytes for the test file (not random: the run can be compared again).
fn file_bytes(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed | 1;
    (0..n).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x >> 24) as u8 }).collect()
}
#[allow(clippy::too_many_arguments)]
fn send(cl: &mut Client, label: &str, from: &str, to_addr: &str, to_name: Option<&str>, subject: &str, body: &str, file: Option<(&str, &[u8])>, parent: Option<(&str, &str)>, dir: &std::path::Path) -> Result<Sent> {
    let (mode, parent_id) = match parent {
        Some((conversation, message)) => {
            cl.ask(e::Command::Hydrate { key: e::Key::new(from, conversation), message: message.to_owned() })?;
            (e::ComposeMode::Reply, Some(message.to_owned()))
        }
        None => (e::ComposeMode::New, None),
    };
    let mut d = draft(cl.ask(e::Command::BeginDraft { from: None, account: from.to_owned(), mode, parent: parent_id, id: None, went: false })?)?;
    let mut f = d.fields.clone();
    if parent.is_none() {
        f.to = vec![match to_name { Some(n) => format!("\"{n}\" <{to_addr}>"), None => to_addr.to_owned() }];
        f.subject = subject.to_owned();
    }
    f.body = body.to_owned();
    d = draft(cl.ask(e::Command::SaveDraftParts { id: d.id.clone(), revision: d.revision, fields: f, quote: d.quote.clone(), from: None })?)?;
    let mut sha = None;
    if let Some((name, bytes)) = file {
        let p = dir.join(name);
        std::fs::write(&p, bytes)?;
        d = draft(cl.ask(e::Command::AttachFile { draft: d.id.clone(), path: p, name: name.to_owned(), mime: None })?)?;
        sha = Some((name.to_owned(), e::sha256_hex(bytes)));
    }
    let subject = d.fields.subject.clone();
    let from_addr = d.from.clone().unwrap_or_default();
    let mut s = outgoing(cl.ask(e::Command::SendDraft { id: d.id.clone(), revision: d.revision })?)?;
    let end = Instant::now() + Duration::from_secs(180);
    while s.state != "accepted" {
        if Instant::now() > end || matches!(s.state.as_str(), "rejected" | "canceled" | "unconfirmed") {
            return Err(format!("{label}: not sent (state {}, {:?})", s.state, s.failure).into());
        }
        if s.state == "held" {
            std::thread::sleep(Duration::from_millis((s.due_ms - jiff::Timestamp::now().as_millisecond()).clamp(0, 11_000) as u64 + 1));
        }
        s = outgoing(cl.ask(e::Command::DriveOutgoing(s.id))?)?;
    }
    // Round 12: what this run has left in the mailbox, said as it goes (a kill still leaves
    // the line; delivery-check --cleanup removes it).
    println!("sent {label}: account={from} gmail_id={} (a test message; delivery-check --cleanup removes it)", s.remote_entry.as_deref().unwrap_or("-"));
    let mid = stored_mid(cl, from, &s)?;
    Ok(Sent { label: label.to_owned(), from: from.to_owned(), to: String::new(), subject, body_line: body.lines().next().unwrap_or("").to_owned(), to_name: to_name.map(str::to_owned), file: sha, mid, from_addr, remote: s.remote_entry.clone() })
}
/// Round 12: the Message-ID a sent message has at Gmail, read back by the ID messages.send
/// answered (Gmail may replace the one it was sent with: the recipients get Gmail's). The one
/// it was sent with for IMAP (no ID) or when Gmail stored the same. A read-back that fails is
/// the error (it says the call and field path).
pub(super) fn stored_mid(cl: &mut Client, account: &str, s: &inbox_store::submission::Outgoing) -> Result<String> {
    let sent = bare(&s.mid);
    let Some(id) = s.remote_entry.as_ref().filter(|_| gmail(&cl.path, account).unwrap_or(false)) else { return Ok(sent) };
    cl.ask(e::Command::LookUpMessages { account: account.to_owned(), mid: None, entries: vec![id.clone()] }).map_err(|e| format!("couldn't read back the test message {id} ({e})"))?;
    // As stored, case kept (Gmail's search by Message-ID is given it exactly); compared without case.
    let stored = inbox_store::Store::open(&cl.path, false)?.by_entry(account, id)?.map(|(_, m)| m.trim().trim_start_matches('<').trim_end_matches('>').to_owned()).unwrap_or_default();
    if stored.is_empty() {
        println!("  note: the test message {id} is stored without a Message-ID (read back: it couldn't be read); following the one it was sent with");
        return Ok(sent);
    }
    if !stored.eq_ignore_ascii_case(&sent) {
        println!("  note: Gmail gave the test message {id} a Message-ID of its own (sent with <{sent}>, stored with <{stored}>); following Gmail's");
    }
    Ok(stored)
}
/// The accounts a delivery-check names (its arguments that aren't options or their values).
pub(super) fn accounts_named<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut out = vec![];
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if matches!(*a, "--from" | "--to") {
            skip = true;
        } else if !a.starts_with("--") {
            out.push(*a);
        }
    }
    out
}
/// Whether an account is a Gmail one (read back by ID) rather than IMAP (by sync).
pub(super) fn gmail(store: &std::path::Path, a: &str) -> Result<bool> {
    Ok(inbox_store::Store::open(store, false)?.catalog()?.accounts.iter().any(|x| x.id == a && x.kind == "google"))
}
/// Round 12: wait, at most `secs`, for a sent message to be where it should: Gmail read back
/// by Message-ID (and the IDs Gmail gave) every 2 s, IMAP by sync; a line every 5 s says what
/// it waits for. The copies found (by Message-ID), whatever they are.
#[allow(clippy::too_many_arguments)]
pub(super) fn arrive(cl: &mut Client, store: &std::path::Path, to: &str, mid: &str, ids: &[String], want_inbox: bool, what: &str, secs: u64) -> Result<Vec<inbox_store::identity::StoredByMid>> {
    let g = gmail(store, to)?;
    let started = Instant::now();
    let mut say = started + Duration::from_secs(5);
    loop {
        if g {
            let _ = cl.ask(e::Command::LookUpMessages { account: to.to_owned(), mid: Some(mid.to_owned()), entries: ids.to_vec() });
        } else {
            let _ = cl.ask(e::Command::Sync(to.to_owned()));
        }
        let st = inbox_store::Store::open(store, false)?;
        let mut rows = st.by_mid(to, mid)?;
        // The sender's own copy by the ID Gmail answered, whatever its Message-ID.
        for id in ids {
            if !rows.iter().any(|r| &r.entry == id)
                && let Some((r, _)) = st.by_entry(to, id)?
            {
                rows.push(r);
            }
        }
        let inbox = rows.iter().any(|r| r.roles.iter().any(|x| x == "inbox"));
        if (!rows.is_empty() && (!want_inbox || inbox)) || started.elapsed() > Duration::from_secs(secs) {
            return Ok(rows);
        }
        if Instant::now() >= say {
            say += Duration::from_secs(5);
            println!("  t={}s waiting for {what} in {to}: {}", started.elapsed().as_secs(), if rows.is_empty() { "not there yet" } else { "there, not in Inbox yet" });
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}
/// Round 12: move exactly a check's messages (by Message-ID, the subject carrying its token) to
/// Trash in each account; never anything else. (trashed, already in Trash, left).
pub(super) fn trash_check_messages(cl: &mut Client, store: &std::path::Path, accounts: &[String], sent: &[(String, String, Option<String>, String)]) -> Result<(usize, usize, Vec<String>)> {
    let (mut trashed, mut before, mut left) = (0, 0, vec![]);
    // Round 12: each sender's copy read back by the ID Gmail answered first, for the
    // Message-ID Gmail stored (it may be its own): the recipients' copies carry that one.
    let mut sent: Vec<(String, String, Option<String>, String)> = sent.to_vec();
    for i in 0..sent.len() {
        let (from, mid, remote, token) = sent[i].clone();
        let Some(id) = remote.filter(|_| accounts.contains(&from) && gmail(store, &from).unwrap_or(false)) else { continue };
        if cl.ask(e::Command::LookUpMessages { account: from.clone(), mid: None, entries: vec![id.clone()] }).is_err() {
            continue;
        }
        if let Some((_, stored)) = inbox_store::Store::open(store, false)?.by_entry(&from, &id)? {
            let stored = stored.trim().trim_start_matches('<').trim_end_matches('>').to_owned();
            if !stored.is_empty() && !stored.eq_ignore_ascii_case(mid.trim_matches(['<', '>'])) {
                println!("  note: Gmail stored the test message {id} with a Message-ID of its own; its copies are looked for by both");
                sent.push((from, stored, None, token));
            }
        }
    }
    for acct in accounts {
        let g = gmail(store, acct)?;
        if !g {
            let _ = cl.ask(e::Command::Sync(acct.clone()));
        }
        let mut entries = vec![];
        // Each message once, whichever Message-ID found it.
        let mut seen = std::collections::BTreeSet::new();
        for (from, mid, remote, token) in &sent {
            if g {
                let ids: Vec<String> = remote.iter().filter(|_| from == acct).cloned().collect();
                if let Err(err) = cl.ask(e::Command::LookUpMessages { account: acct.clone(), mid: Some(mid.clone()), entries: ids }) {
                    left.push(format!("{acct}: couldn't read back a test message ({err})"));
                    continue;
                }
            }
            let st = inbox_store::Store::open(store, false)?;
            let mut rows = st.by_mid(acct, mid)?;
            // The sender's copy by the ID Gmail answered (its Message-ID may be Gmail's own).
            if from == acct
                && let Some(id) = remote
                && !rows.iter().any(|r| &r.entry == id)
                && let Some((r, _)) = st.by_entry(acct, id)?
            {
                rows.push(r);
            }
            for r in rows {
                if !r.subject.contains(token.as_str()) && !(from == acct && remote.as_ref() == Some(&r.entry)) {
                    continue;
                }
                // A local copy not yet matched to the provider's: it goes when that one is read.
                if r.entry.contains(":out:") || !seen.insert(r.entry.clone()) {
                    continue;
                }
                if r.roles.iter().any(|x| x == "trash") {
                    before += 1;
                } else if !entries.contains(&r.entry) {
                    entries.push(r.entry);
                }
            }
        }
        if entries.is_empty() {
            continue;
        }
        match cl.ask(e::Command::TrashMessages { account: acct.clone(), entries: entries.clone() }) {
            Ok(e::Answer::Count(n)) => {
                trashed += n;
                if n < entries.len() {
                    left.push(format!("{acct}: {} test messages not found here", entries.len() - n));
                }
            }
            Ok(_) => {}
            Err(err) => left.push(format!("{acct}: {} test messages not trashed ({err})", entries.len())),
        }
        // The moves reach Gmail before this process ends (at most a minute).
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let pending = cl.directory()?.accounts.iter().find(|a| a.info.id == *acct).map_or(0, |a| a.pending_changes);
            if pending == 0 {
                break;
            }
            if Instant::now() > end {
                left.push(format!("{acct}: {pending} changes not yet at Gmail (they go at the app's next start)"));
                break;
            }
            // Changes go at the start of a sync round: one page of it (a first pass under way
            // isn't waited for).
            let _ = cl.ask(e::Command::SyncPages { account: acct.clone(), max_pages: 1 });
            let _ = cl.next(Instant::now() + Duration::from_millis(500));
        }
    }
    Ok((trashed, before, left))
}
/// delivery-check ACCOUNT [OTHER] --cleanup: every earlier check's messages sent from these
/// accounts (accepted sends whose subject carries a check's token), and their received copies,
/// moved to Trash; nothing else is touched.
/// (trashed, left: what couldn't be read back, found or moved).
pub(super) fn cleanup(cl: &mut Client, accounts: &[String], quiet: bool) -> Result<(usize, usize)> {
    let store = cl.path.clone();
    let checks = inbox_store::Store::open(&store, false)?.check_sent(accounts)?;
    let sent: Vec<(String, String, Option<String>, String)> = checks.iter().filter_map(|c| Some((c.a.clone(), c.mid.clone(), c.remote_entry.clone(), inbox_store::submission::check_token(&c.subject)?.to_owned()))).collect();
    if sent.is_empty() {
        if !quiet {
            println!("cleanup: no test messages from earlier checks");
        }
        return Ok((0, 0));
    }
    let (trashed, before, left) = trash_check_messages(cl, &store, accounts, &sent)?;
    if !quiet || trashed > 0 || !left.is_empty() {
        println!("cleanup: {} test messages sent by earlier checks; trashed={trashed} already_in_trash={before} (nothing else touched)", sent.len());
        for l in &left {
            println!("cleanup left {l}");
        }
    }
    Ok((trashed, left.len()))
}
/// Wait for a message to arrive: sync the recipient until its subject is there from the
/// sender (alone: until one is in Inbox, not only the Sent copy); then once more after a
/// pause, to count copies.
/// Round 12: by Message-ID, read back from Gmail by ID (not waited for through a sync, which
/// can be hours into a first pass); the copies from the sender's address.
#[allow(clippy::too_many_arguments)]
fn arrived(cl: &mut Client, store: &std::path::Path, to: &str, from_addr: &str, mid: &str, ids: &[String], label: &str) -> Result<Vec<(String, String, Option<String>, Option<String>, Option<String>, String)>> {
    Ok(arrive(cl, store, to, mid, ids, true, label, 180)?
        .into_iter()
        .filter(|r| r.from_address.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(from_addr)))
        .map(|r| (r.entry, r.conversation, r.from_address, Some(mid.to_owned()), Some(r.refs), r.subject))
        .collect())
}
/// The account a check is for, by the mailbox's own rule: its id, or a name no other has. A check sends
/// real mail and clears it away again, so never by a guess.
pub(super) fn account(st: &inbox_store::Store, which: &str) -> Result<Option<e::AccountInfo>> {
    let Some(id) = st.find_account(which)? else { return Ok(None) };
    Ok(st.catalog()?.accounts.into_iter().find(|x| x.id == id))
}
pub(super) fn run(cl: &mut Client, a: &str, b: &str, allow: bool) -> Result<()> {
    if !allow {
        return Err("delivery-check sends real mail between two of your accounts: add --allow-send (sending is allowed for this run only)".into());
    }
    let st = inbox_store::Store::open(&cl.path, false)?;
    let (Some(x), Some(y)) = (account(&st, a)?, account(&st, b)?) else { return Err("both accounts must be in this profile".into()) };
    if !matches!(x.kind.as_str(), "google" | "imap") || !matches!(y.kind.as_str(), "google" | "imap") {
        return Err("mail accounts (Gmail or IMAP) of this profile".into());
    }
    let alone = x.id == y.id;
    let (Some(xa), Some(ya)) = (x.address.clone(), y.address.clone()) else { return Err("an account's own address isn't known yet: sync it first".into()) };
    let token: String = format!("{:08x}", jiff::Timestamp::now().as_millisecond() as u64 & 0xffff_ffff);
    let dir = std::env::temp_dir().join(format!("inbox-delivery-{token}"));
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    println!("delivery-check token={token} from={} to={}", x.id, y.id);
    // Round 12: an earlier check's messages (one cut short) are removed first.
    cleanup(cl, &if alone { vec![x.id.clone()] } else { vec![x.id.clone(), y.id.clone()] }, true)?;
    let mut sent: Vec<Sent> = vec![];
    let mut results: Vec<(String, Vec<String>)> = vec![];
    let ways = [(x.id.clone(), xa.clone(), y.id.clone(), ya.clone()), (y.id.clone(), ya.clone(), x.id.clone(), xa.clone())];
    for (i, (s, sa, r, ra)) in ways.iter().enumerate().take(if alone { 1 } else { 2 }) {
        let dirn = if alone { "self" } else if i == 0 { "a-b" } else { "b-a" };
        let mut one = |label: &str, subject: String, body: &str, to_name: Option<&str>, file: Option<(&str, Vec<u8>)>| -> Result<()> {
            match send(cl, label, s, ra, to_name, &subject, body, file.as_ref().map(|(n, b)| (*n, b.as_slice())), None, &dir) {
                Ok(mut m) => {
                    m.to = r.clone();
                    sent.push(m);
                }
                Err(err) => results.push((format!("{dirn} {label}"), vec![err.to_string()])),
            }
            Ok(())
        };
        one("plain", format!("[delivery check {token}] plain {dirn}"), &format!("Plain text from {sa}.\nSecond line.\n"), None, None)?;
        one("file", format!("[delivery check {token}] file {dirn}"), "A file is attached.\n", None, Some((&format!("delivery-check-{token}-{dirn}.bin"), file_bytes(i as u64 + 7, 200_000))))?;
        one("non-ASCII", format!("[delivery check {token}] Prüfung – 検査 ✓ {dirn}"), "Grüße aus Zürich, 東京から。\n", Some("Zoë Ñúñez-Łódź"), Some((&format!("Résumé – 東京 {dirn}.txt"), "Zoë’s naïve café — 東京\n".as_bytes().to_vec())))?;
    }
    let store = cl.path.clone();
    let mut received: Vec<(usize, String, String)> = vec![]; // (sent index, recipient entry, conversation)
    for (i, m) in sent.iter().enumerate() {
        let from_addr = if m.from_addr.is_empty() { if m.from == x.id { &xa } else { &ya } } else { &m.from_addr };
        let to_addr = if m.to == x.id { &xa } else { &ya };
        let ids: Vec<String> = m.remote.iter().filter(|_| alone).cloned().collect();
        let got = arrived(cl, &store, &m.to, from_addr, &m.mid, &ids, &m.label)?;
        let mut why = vec![];
        if got.is_empty() {
            why.push("did not arrive in 3 minutes".to_owned());
        } else {
            // On Gmail, mail to the account's own address is one message, in Sent and in Inbox.
            if alone && gmail(&store, &m.to)? && got.len() != 1 {
                why.push(format!("{} messages (Gmail keeps one, in Sent and in Inbox)", got.len()));
            }
            if alone {
                let db = inbox_store::Store::open(&store, false)?;
                let mut roles = vec![];
                for g in &got {
                    roles.extend(db.entry_roles(&m.to, &g.0)?);
                }
                let (inbox, sentn) = (roles.iter().filter(|r| *r == "inbox").count(), roles.iter().filter(|r| *r == "sent").count());
                if inbox != 1 || sentn != 1 || got.len() > 2 {
                    why.push(format!("{} copies: {inbox} in Inbox, {sentn} in Sent", got.len()));
                }
            } else if got.len() > 1 {
                why.push(format!("arrived {} times", got.len()));
            }
            // The copy received (alone: the one in Inbox).
            let pick = if alone { got.iter().position(|g| inbox_store::Store::open(&store, false).and_then(|db| db.entry_roles(&m.to, &g.0)).is_ok_and(|r| r.iter().any(|v| v == "inbox"))).unwrap_or(0) } else { 0 };
            let (entry, conversation, _, mid, _, subject) = got[pick].clone();
            if !mid.as_deref().map(bare).is_some_and(|v| v.eq_ignore_ascii_case(&m.mid)) {
                why.push(format!("Message-ID {:?} is not the one sent", mid));
            }
            if subject != m.subject {
                why.push(format!("subject {subject:?} is not {:?}", m.subject));
            }
            let key = e::Key::new(&m.to, &conversation);
            // Round 12: the message's structure is read after Hydrate answers: wait for the file
            // (at most 30 s) before comparing.
            let mut page;
            let until = Instant::now() + Duration::from_secs(30);
            loop {
                let _ = cl.ask(e::Command::Hydrate { key: key.clone(), message: entry.clone() });
                let p = cl.ask(e::Command::Reader { key: key.clone(), after: None })?;
                let ready = match (&p, &m.file) {
                    (e::Answer::Reader(p), Some((name, _))) => p.messages.iter().find(|v| v.header.id == entry).is_some_and(|v| v.header.attachments.iter().any(|f| f.name == *name || f.original_name.as_deref() == Some(name))),
                    _ => true,
                };
                page = Some(p);
                if ready || Instant::now() > until {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            if let Some(e::Answer::Reader(p)) = page {
                if let Some(msg) = p.messages.iter().find(|v| v.header.id == entry) {
                    if !msg.header.text.as_deref().unwrap_or("").contains(&m.body_line) {
                        why.push("body differs".into());
                    }
                    if !msg.header.to.iter().any(|t| t.address.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(to_addr)) && m.to_name.as_ref().is_none_or(|n| t.name == *n)) {
                        why.push(format!("To differs: {:?}", msg.header.to.iter().map(|t| (&t.name, &t.address)).collect::<Vec<_>>()));
                    }
                    if let Some((name, sha)) = &m.file {
                        match msg.header.attachments.iter().find(|f| f.name == *name || f.original_name.as_deref() == Some(name)) {
                            None => why.push(format!("file {name:?} missing: {:?}", msg.header.attachments.iter().map(|f| &f.name).collect::<Vec<_>>())),
                            Some(f) => match cl.ask(e::Command::Attachment { key: key.clone(), message: entry.clone(), part: f.id.clone() })? {
                                e::Answer::Attachment(a) => {
                                    if e::sha256_hex(&std::fs::read(&a.path)?) != *sha {
                                        why.push(format!("file {name:?} bytes differ"));
                                    }
                                }
                                _ => why.push("file not fetched".into()),
                            },
                        }
                    }
                } else {
                    why.push("not in its conversation".into());
                }
            }
            // The sender's own copy: exactly one (read back by Gmail's ID).
            if !alone {
                let ids: Vec<String> = m.remote.iter().cloned().collect();
                let _ = arrive(cl, &store, &m.from, &m.mid, &ids, false, "its Sent copy", 180)?;
            }
            let copies = inbox_store::Store::open(&store, false)?.by_mid(&m.from, &m.mid)?.into_iter().filter(|r| r.from_address.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(from_addr)) && r.roles.iter().any(|x| x == "sent")).count();
            if copies != 1 && !alone {
                why.push(format!("{copies} copies in the sender's mail"));
            }
            received.push((i, entry, conversation));
        }
        results.push((format!("{} {}", if alone { "self" } else if m.from == x.id { "a-b" } else { "b-a" }, m.label), why));
    }
    // A reply each way, to the plain message that came the other way.
    let replies: Vec<(String, String, String, String, String)> = received.iter().filter(|(i, _, _)| sent[*i].label == "plain").map(|(i, entry, conv)| (sent[*i].to.clone(), sent[*i].from.clone(), entry.clone(), conv.clone(), sent[*i].mid.clone())).collect();
    let mut reply_mids: Vec<(String, String, Option<String>)> = vec![];
    for (s, r, entry, conv, parent_mid) in replies {
        let dirn = if alone { "self" } else if s == x.id { "a-b" } else { "b-a" };
        let (ra, sa) = if r == x.id { (&xa, &ya) } else { (&ya, &xa) };
        let mut why = vec![];
        match send(cl, "reply", &s, ra, None, "", &format!("Reply from {sa}.\n"), None, Some((&conv, &entry)), &dir) {
            Err(err) => why.push(err.to_string()),
            Ok(m) => {
                reply_mids.push((m.from.clone(), m.mid.clone(), m.remote.clone()));
                let ids: Vec<String> = m.remote.iter().filter(|_| alone).cloned().collect();
                let got = arrived(cl, &store, &r, if m.from_addr.is_empty() { sa } else { &m.from_addr }, &m.mid, &ids, "the reply")?;
                if got.is_empty() || got.len() > if alone { 2 } else { 1 } {
                    why.push(format!("arrived {} times", got.len()));
                } else {
                    let (_, conversation, _, _, refs, _) = &got[0];
                    if !refs.as_deref().unwrap_or("").to_ascii_lowercase().contains(&parent_mid.to_ascii_lowercase()) {
                        why.push("References don't name the message it answers".into());
                    }
                    let original = inbox_store::Store::open(&store, false)?.find_by_subject(&r, &sent.iter().find(|v| v.mid == parent_mid).map(|v| v.subject.clone()).unwrap_or_default())?;
                    if !original.iter().any(|o| o.1 == *conversation) {
                        why.push("not in the conversation it answers".into());
                    }
                }
            }
        }
        results.push((format!("{dirn} reply"), why));
    }
    // Clean up (round 12): exactly this run's messages, by Message-ID, in each account; never
    // the rest of a conversation.
    let mut mids: Vec<(String, String, Option<String>, String)> = sent.iter().map(|m| (m.from.clone(), m.mid.clone(), m.remote.clone(), format!("[delivery check {token}]"))).collect();
    mids.extend(reply_mids.iter().map(|(from, mid, remote)| (from.clone(), mid.clone(), remote.clone(), format!("[delivery check {token}]"))));
    let accounts: Vec<String> = if alone { vec![x.id.clone()] } else { vec![x.id.clone(), y.id.clone()] };
    let (trashed, _, why_left) = trash_check_messages(cl, &store, &accounts, &mids)?;
    let left = why_left.len();
    let _ = std::fs::remove_dir_all(&dir);
    let mut failed = 0;
    for (name, why) in &results {
        if why.is_empty() {
            println!("pass {name}");
        } else {
            failed += 1;
            println!("fail {name}: {}", why.join("; "));
        }
    }
    for w in &why_left {
        println!("left {w}");
    }
    println!("result={} messages={} failed={failed} test_messages_trashed={trashed} left={left}", if failed == 0 { "pass" } else { "fail" }, results.len());
    if failed > 0 {
        return Err("delivery check failed".into());
    }
    Ok(())
}
