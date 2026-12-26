use super::{Client, Result, e, opt};
use std::io::{self, Read};
fn draft(a: e::Answer) -> Result<e::Draft> {
    match a {
        e::Answer::Draft(d) => Ok(d),
        _ => Err("invalid draft reply".into()),
    }
}
fn print_draft(d: &e::Draft) {
    println!(
        "draft={} revision={} mode={:?} to={} cc={} bcc={} body_bytes={} from={} thread={} server={:?} other={}",
        d.id,
        d.revision,
        d.mode,
        d.fields.to.len(),
        d.fields.cc.len(),
        d.fields.bcc.len(),
        d.fields.body.len(),
        d.from.as_deref().unwrap_or("default"),
        d.thread.as_deref().unwrap_or("-"),
        d.server,
        d.other_version.as_deref().unwrap_or("-")
    );
}
fn outgoing(a: e::Answer) -> Result<e::Outgoing> {
    match a {
        e::Answer::Submission(s) => Ok(s),
        _ => Err("invalid submission reply".into()),
    }
}
fn status(s: &e::Outgoing) {
    println!("action_id={} state={} filing={}", s.id, s.state, s.filing);
    // Round 11: a message sent later says when it was to go and when it went.
    if s.scheduled_ms.is_some() {
        println!("  scheduled_ms={:?} released_ms={:?} late_ms={:?}", s.scheduled_ms, s.released_ms, s.scheduled_ms.zip(s.released_ms).map(|(a, b)| (b - a).max(0)));
    }
}
pub(super) fn dispatch(cl: &mut Client, c: &[&str]) -> Result<()> {
    match c {
        ["send-check", _, _, opts @ ..] if !(opts.is_empty() || *opts == ["--reply"]) => {
            return Err(format!("mail send-check FROM TO [--reply] [--automatic] (--automatic last, fixture only): {} isn't an option. Four messages each way between two real accounts: delivery-check FROM TO --allow-send", opts.join(" ")).into());
        }
        ["send-check", a, b, opts @ ..] if a == b && opts.contains(&"--reply") => {
            return Err(format!("send-check {a} {a} checks the account by itself (a send to its own address); --reply needs two accounts: mail send-check {a} OTHER --reply").into());
        }
        ["send-check", a, b, opts @ ..] if opts.is_empty() || *opts == ["--reply"] => {
            let mut updates = cl.e.subscribe_send_checks();
            let id = cl.e.submit(e::Command::RunSendCheck {
                from: a.to_string(),
                to: b.to_string(),
                reply: !opts.is_empty(),
            })?;
            let end = std::time::Instant::now() + std::time::Duration::from_secs(600);
            let mut op = None;
            loop {
                let ev = cl.e.try_event();
                while let Ok(v) = updates.try_recv() {
                    if v.request == id {
                        if let Some(o) = v.action_id {
                            op = Some(o);
                            println!("action_id={o} state={}", v.state)
                        } else {
                            println!("state={}", v.state)
                        }
                    }
                }
                match ev {
                    Some(e::Event::Reply { id: r, result }) if r == id => {
                        let e::Answer::SendCheck {
                            sent,
                            inbox,
                            threads,
                        } = result?
                        else {
                            return Err("invalid check reply".into());
                        };
                        println!(
                            "action_id={} state=checked sent_match={sent} inbox_match={inbox} conversation_match={threads}",
                            op.ok_or("missing check id")?
                        );
                        return Ok(());
                    }
                    Some(e::Event::Stopped) => return Err("engine stopped".into()),
                    Some(_) => continue,
                    None => {
                        cl.w.recv_timeout(end.saturating_duration_since(std::time::Instant::now()))
                            .map_err(|_| "delivery check timed out")?
                    }
                }
            }
        }
        ["smtp", a, args @ ..] => {
            let mut host = None;
            let mut port = None;
            let mut tls = None;
            let mut user = None;
            let mut password = None;
            let mut sent = None;
            let mut filing = None;
            let mut it = args.iter();
            while let Some(k) = it.next() {
                if *k == "--password-stdin" {
                    password = Some(super::super::imap::password()?);
                    continue;
                }
                let v = *it.next().ok_or("missing SMTP option")?;
                match *k {
                    "--host" => host = Some(v.to_owned()),
                    "--port" => port = Some(v.parse()?),
                    "--tls" => {
                        tls = Some(match v {
                            "implicit" => e::Tls::Implicit,
                            "starttls" => e::Tls::Starttls,
                            _ => return Err("verified TLS is required".into()),
                        })
                    }
                    "--user" => user = Some(v.into()),
                    "--sent" => sent = Some(v.into()),
                    "--filing" => {
                        filing = Some(match v {
                            "server" => false,
                            "append" => true,
                            _ => return Err("filing must be server or append".into()),
                        })
                    }
                    _ => return Err("unknown SMTP option".into()),
                }
            }
            cl.ask(e::Command::TestSmtp {
                account: a.to_string(),
                host: host.ok_or("host required")?,
                port: port.ok_or("port required")?,
                tls: tls.ok_or("TLS required")?,
                user,
                password,
                sent,
                append: filing.ok_or("choose Sent filing")?,
            })?;
            println!("state=smtp-tested");
        }
        ["release", op] if cl.fixture => {
            let op = op.parse()?;
            wait_hold(&outgoing(cl.ask(e::Command::Outgoing(op))?)?);
            status(&outgoing(cl.ask(e::Command::DriveOutgoing(op))?)?);
        }
        ["retry-send", op] if cl.fixture => {
            status(&outgoing(cl.ask(e::Command::RetrySend(op.parse()?))?)?)
        }
        ["identities", a, rest @ ..] if rest.is_empty() || rest == ["--refresh"] => {
            // Round 12: --refresh reads Gmail's send-as list now (a sync does when 15 min old).
            if !rest.is_empty() {
                println!("refresh={:?}", cl.ask(e::Command::RefreshIdentities(a.to_string()))?);
            }
            let ac = cl
                .directory()?
                .accounts
                .into_iter()
                .find(|v| v.info.id == *a || v.info.name == *a)
                .ok_or("unknown account")?;
            println!("send_limit={:?}", ac.send_limit);
            for i in ac.identities {
                println!(
                    "address={} name={:?} default={} verified={} signature={:?}",
                    i.address, i.name, i.default, i.verified, i.signature
                )
            }
            for f in ac.identity_facts {
                println!("fact address={} unusable={:?} checked_ms={:?} passed={:?} why={:?}", f.address, f.unusable, f.checked_ms, f.passed, f.why);
            }
        }
        ["compose", a, rest @ ..] => {
            let (rest, from) = if let [args @ .., "--from", v] = rest {
                (args, Some(v.to_string()))
            } else {
                (rest, None)
            };
            let (mode, parent) = match rest {
                [] | ["new"] => (e::ComposeMode::New, None),
                [v, m] => {
                    let mode = match *v {
                        "reply" => e::ComposeMode::Reply,
                        "reply-all" => e::ComposeMode::ReplyAll,
                        "forward" => e::ComposeMode::Forward,
                        _ => return Err("unknown compose mode".into()),
                    };
                    let k = e::Key::new(
                        *a,
                        inbox_store::Store::open(&cl.path, false)?
                            .conversation_for(a, m)?
                            .ok_or("message not synced")?,
                    );
                    cl.ask(e::Command::Hydrate {
                        key: k,
                        message: m.to_string(),
                    })?;
                    (mode, Some(m.to_string()))
                }
                _ => return Err("invalid compose arguments".into()),
            };
            let d = draft(cl.ask(e::Command::BeginDraft {
                from,
                account: a.to_string(),
                mode,
                parent,
                id: None,
                went: false,
            })?)?;
            print_draft(&d);
        }
        ["draft-save", id, rev, opts @ ..] => {
            let d = draft(cl.ask(e::Command::GetDraft(id.to_string()))?)?;
            let text = d.authored_body().to_owned();
            let mut quote = d.quote;
            let mut f = d.fields;
            f.body = text;
            let mut it = opts.iter();
            let mut from = None;
            let mut cleared = std::collections::BTreeSet::new();
            while let Some(k) = it.next() {
                match *k {
                    "--to" | "--cc" | "--bcc" => {
                        let l = match *k {
                            "--to" => &mut f.to,
                            "--cc" => &mut f.cc,
                            _ => &mut f.bcc,
                        };
                        if cleared.insert(*k) {
                            l.clear();
                        }
                        let v = it.next().ok_or("missing recipient")?;
                        if !v.is_empty() {
                            l.push(v.to_string());
                        }
                    }
                    "--from" => from = Some(it.next().ok_or("missing from")?.to_string()),
                    "--subject" => f.subject = it.next().ok_or("missing subject")?.to_string(),
                    "--quote-stdin" | "--body-stdin" | "--prepend-stdin" => {
                        let mut v = String::new();
                        io::stdin()
                            .lock()
                            .take(1024 * 1024 + 1)
                            .read_to_string(&mut v)?;
                        if *k == "--prepend-stdin" {
                            v.push_str(&f.body)
                        }
                        if *k == "--quote-stdin" {
                            quote = v
                        } else {
                            f.body = v
                        }
                    }
                    _ => return Err("invalid draft option".into()),
                }
            }
            print_draft(&draft(cl.ask(e::Command::SaveDraftParts {
                quote,
                from,
                id: id.to_string(),
                revision: rev.parse()?,
                fields: f,
            })?)?);
        }
        ["draft-undo-discard", id, rev] => {
            print_draft(&draft(cl.ask(e::Command::UndoDiscardDraft {
                id: id.to_string(),
                revision: rev.parse()?,
            })?)?)
        }
        ["draft-show", id, "--recipients"] => {
            // Test mail only: the addresses themselves.
            let d = draft(cl.ask(e::Command::GetDraft(id.to_string()))?)?;
            println!("to={:?} cc={:?} bcc={:?}", d.fields.to, d.fields.cc, d.fields.bcc);
        }
        ["draft-show", id, "--files", rest @ ..] if rest.is_empty() || rest == ["--wait"] => {
            // --wait: keep this engine running until no file is still being fetched.
            let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
            let mut d = draft(cl.ask(e::Command::GetDraft(id.to_string()))?)?;
            while !rest.is_empty() && d.attachments.iter().any(|a| matches!(a.state, e::AttachState::Fetching { .. })) && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(100));
                d = draft(cl.ask(e::Command::GetDraft(id.to_string()))?)?;
            }
            println!("revision={} files={}", d.revision, d.attachments.len());
            for a in &d.attachments {
                println!("file id={} name={:?} mime={} size={} state={:?} blob={} sha256={}", a.id, a.name, a.mime, a.size, a.state, !a.blob.is_empty(), a.sha256);
            }
        }
        ["attach", id, path, opts @ ..] => {
            let p = std::path::PathBuf::from(path);
            let name = opt(opts, "--name").map(str::to_owned).or_else(|| p.file_name().map(|v| v.to_string_lossy().into_owned())).ok_or("name required")?;
            let t = std::time::Instant::now();
            match cl.ask(e::Command::AttachFile { draft: id.to_string(), path: p, name, mime: opt(opts, "--mime").map(str::to_owned) })? {
                e::Answer::Attached { attachment: a, draft: d } => println!("attached id={} name={:?} mime={} size={} state={:?} revision={} ms={} sha256={}", a.id, a.name, a.mime, a.size, a.state, d.revision, t.elapsed().as_millis(), a.sha256),
                _ => return Err("invalid attach reply".into()),
            }
        }
        ["attach-part", id, a, m, part] => {
            let k = e::Key::new(*a, inbox_store::Store::open(&cl.path, false)?.conversation_for(a, m)?.ok_or("message not synced")?);
            match cl.ask(e::Command::AttachPart { draft: id.to_string(), key: k, message: m.to_string(), part: part.to_string() })? {
                e::Answer::Attached { attachment: a, draft: d } => println!("attached id={} name={:?} size={} state={:?} revision={}", a.id, a.name, a.size, a.state, d.revision),
                _ => return Err("invalid attach reply".into()),
            }
        }
        ["detach", id, att] => print_draft(&draft(cl.ask(e::Command::RemoveAttachment { draft: id.to_string(), id: att.to_string() })?)?),
        ["cancel-send", op] => println!("{:?}", cl.ask(e::Command::CancelSend(op.parse()?))?),
        // Release a held send and follow its progress; --cancel-at-percent P sends CancelSend once
        // the provider has P% of it.
        ["send-watch", op, opts @ ..] if cl.fixture => {
            let op: i64 = op.parse()?;
            let cancel_at: Option<u64> = opt(opts, "--cancel-at-percent").map(str::parse).transpose()?;
            let mut sub = cl.e.subscribe_outgoing();
            wait_hold(&outgoing(cl.ask(e::Command::Outgoing(op))?)?);
            let t = std::time::Instant::now();
            let drive = cl.e.submit(e::Command::DriveOutgoing(op))?;
            let mut cancel_id = None;
            let mut shown = 0u64;
            let end = std::time::Instant::now() + std::time::Duration::from_secs(600);
            loop {
                while let Ok(c) = sub.try_recv() {
                    if c.id == op && let Some((s, total)) = c.progress && total > 0 {
                        let pct = s * 100 / total;
                        if pct >= shown {
                            println!("progress t_ms={} sent={s} total={total} pct={pct}", t.elapsed().as_millis());
                            shown = pct + 25;
                        }
                        if cancel_id.is_none() && cancel_at.is_some_and(|p| pct >= p) {
                            cancel_id = Some(cl.e.submit(e::Command::CancelSend(op))?);
                            println!("cancel sent at pct={pct}");
                        }
                    }
                }
                match cl.next(end.min(std::time::Instant::now() + std::time::Duration::from_millis(50)))? {
                    Some(e::Event::Reply { id, result }) if Some(id) == cancel_id => println!("cancel answer={:?}", result.map(|_| "ok")),
                    Some(e::Event::Reply { id, result }) if id == drive => {
                        match result {
                            Ok(e::Answer::Submission(s)) => status(&s),
                            other => println!("drive answer={:?}", other.map(|_| "other")),
                        }
                        break;
                    }
                    _ if std::time::Instant::now() > end => return Err("send-watch timed out".into()),
                    _ => (),
                }
            }
            let s = outgoing(cl.ask(e::Command::Outgoing(op))?)?;
            println!("final state={} t_ms={}", s.state, t.elapsed().as_millis());
        }
        // As the app runs (automatic sync): each change of the send's state, its waiting reason
        // and next try, and the account's trouble, until accepted or --secs.
        ["send-follow", op, opts @ ..] if cl.fixture => {
            let op: i64 = op.parse()?;
            let secs: u64 = opt(opts, "--secs").map(str::parse).transpose()?.unwrap_or(120);
            let t = std::time::Instant::now();
            let end = t + std::time::Duration::from_secs(secs);
            let mut last = String::new();
            while std::time::Instant::now() < end {
                let s = outgoing(cl.ask(e::Command::Outgoing(op))?)?;
                let now = e::LocalClock::now().now_ms;
                let trouble = match cl.ask(e::Command::Directory)? {
                    e::Answer::Directory(d) => d.accounts.iter().find(|x| x.info.id == s.account).and_then(|x| x.trouble).map(|t| format!("{:?}/{}", t.kind, t.reason.unwrap_or("-"))).unwrap_or_else(|| "none".into()),
                    _ => "?".into(),
                };
                let line = format!("state={} reason={} next_try_in_s={} trouble={trouble}", s.state, s.waiting.as_ref().map_or("-", |w| w.reason), s.waiting.as_ref().and_then(|w| w.next_try_ms).map_or("-".into(), |n| ((n - now) / 1000).to_string()));
                let key = line.split(" next_try_in_s=").next().unwrap_or("").to_owned() + &trouble;
                if key != last {
                    println!("t_s={} {line}", t.elapsed().as_secs());
                    last = key;
                }
                if s.state == "accepted" {
                    break;
                }
                let _ = cl.next(std::time::Instant::now() + std::time::Duration::from_millis(500))?;
            }
        }
        // As a person typing: N saves (a word added each) M ms apart, then the drafts' saved
        // state followed for S seconds (0: quit at once, as one second after a keystroke).
        ["draft-type", id, opts @ ..] => {
            let times: usize = opt(opts, "--times").map(str::parse).transpose()?.unwrap_or(1);
            let every: u64 = opt(opts, "--every-ms").map(str::parse).transpose()?.unwrap_or(500);
            let wait: u64 = opt(opts, "--then-wait").map(str::parse).transpose()?.unwrap_or(0);
            let word = opt(opts, "--word").unwrap_or("more");
            let mut sub = cl.e.subscribe_drafts();
            let t = std::time::Instant::now();
            for _ in 0..times {
                let d = draft(cl.ask(e::Command::GetDraft(id.to_string()))?)?;
                let mut f = d.fields.clone();
                f.body = format!("{} {word}", d.authored_body().trim_end());
                let d = draft(cl.ask(e::Command::SaveDraftParts { quote: d.quote.clone(), from: None, id: id.to_string(), revision: d.revision, fields: f })?)?;
                println!("t_ms={} typed revision={}", t.elapsed().as_millis(), d.revision);
                let until = std::time::Instant::now() + std::time::Duration::from_millis(every);
                while std::time::Instant::now() < until {
                    let _ = cl.next(until)?;
                }
            }
            let end = std::time::Instant::now() + std::time::Duration::from_secs(wait);
            loop {
                while let Ok(c) = sub.try_recv() {
                    println!("t_ms={} server={:?}", t.elapsed().as_millis(), c.server);
                }
                if std::time::Instant::now() >= end {
                    break;
                }
                let _ = cl.next(std::time::Instant::now() + std::time::Duration::from_millis(200))?;
            }
        }
        ["draft-flush", id] => println!("{:?}", cl.ask(e::Command::FlushDraft { id: id.to_string() })?),
        ["draft-resolve", id] => println!("{:?}", cl.ask(e::Command::ResolveDraft { id: id.to_string(), keep: e::DraftKeep::Local })?),
        // Each change of drafts' saved state, for --secs (the engine running meanwhile).
        ["draft-follow", secs] => {
            let mut sub = cl.e.subscribe_drafts();
            let t = std::time::Instant::now();
            let end = t + std::time::Duration::from_secs(secs.parse()?);
            while std::time::Instant::now() < end {
                let _ = cl.next(std::time::Instant::now() + std::time::Duration::from_millis(200))?;
                while let Ok(c) = sub.try_recv() {
                    println!("t_ms={} draft={} server={:?}", t.elapsed().as_millis(), c.id, c.server);
                }
            }
        }
        ["draft-show", id, "--parts"] => {
            let d = draft(cl.ask(e::Command::GetDraft(id.to_string()))?)?;
            println!("authored={:?} quote={:?}", d.authored_body(), d.quote);
        }
        ["draft-cleanup", a] => println!("{:?}", cl.ask(e::Command::CleanDrafts(a.to_string()))?),
        ["draft-continue", a, entry] => print_draft(&draft(cl.ask(e::Command::ContinueDraft {
            account: a.to_string(),
            entry: entry.to_string(),
        })?)?),
        ["draft-show", id] => print_draft(&draft(cl.ask(e::Command::GetDraft(id.to_string()))?)?),
        ["draft-discard", id, rev] => {
            cl.ask(e::Command::DiscardDraft {
                id: id.to_string(),
                revision: rev.parse()?,
            })?;
            println!("state=discarded");
        }
        // The Drafts list as the app shows it: local drafts and provider drafts.
        ["draft-rows", a] => {
            if let e::Answer::DraftRows(rows) = cl.ask(e::Command::DraftRows { account: Some(a.to_string()), limit: 100 })? {
                for r in rows {
                    println!("row={} local={} on_server={} revision={} subject={}", r.id, r.local, r.on_server, r.revision, r.subject);
                }
            }
        }
        ["draft-list", a] => {
            if let e::Answer::DraftIds(ids) = cl.ask(e::Command::ListDrafts(a.to_string()))? {
                for id in ids {
                    println!("draft={id}")
                }
            }
        }
        ["submit", id, rev] if cl.fixture => status(&outgoing(cl.ask(e::Command::SendDraft {
            id: id.to_string(),
            revision: rev.parse()?,
        })?)?),
        // Round 11: send later; another time; what is due now (as the app's timer).
        ["send-later", id, rev, at] => status(&outgoing(cl.ask(e::Command::SendLater { id: id.to_string(), revision: rev.parse()?, at_ms: at.parse()? })?)?),
        ["reschedule", op, at] => status(&outgoing(cl.ask(e::Command::Reschedule { op: op.parse()?, at_ms: at.parse()? })?)?),
        ["later-now"] => println!("{:?}", cl.ask(e::Command::LaterNow)?),
        // Round 11: snooze a conversation until a time; back now; the snoozed.
        ["snooze", a, thread, until] => println!("{:?}", cl.ask(e::Command::Snooze { key: e::Key::new(*a, *thread), until_ms: until.parse()?, seen: vec![] })?),
        ["unsnooze", a, thread] => println!("{:?}", cl.ask(e::Command::Unsnooze(e::Key::new(*a, *thread)))?),
        ["snoozed", rest @ ..] => {
            if let e::Answer::Snoozes(v) = cl.ask(e::Command::Snoozes(rest.first().map(|s| s.to_string())))? {
                for z in v {
                    println!("snoozed account={} conversation={} until_ms={} label={}", z.a, z.conversation, z.until_ms, z.label);
                }
            }
        }
        // Round 12: messages that couldn't be read; read them again now.
        // Round 12: read messages back from Gmail by Message-ID (and IDs), without a sync.
        ["look-up", a, mid, ids @ ..] => println!("{:?}", cl.ask(e::Command::LookUpMessages { account: a.to_string(), mid: Some(mid.to_string()), entries: ids.iter().map(|s| s.to_string()).collect() })?),
        ["unreadable", rest @ ..] => {
            if let e::Answer::Unreadable(v) = cl.ask(e::Command::Unreadable(rest.first().map(|s| s.to_string())))? {
                for p in &v {
                    println!("unreadable account={} entry={} reason={} tries={} next_ms={:?}", p.a, p.entry, p.reason, p.tries, p.next_ms);
                }
                println!("unreadable_count={}", v.len());
            }
        }
        ["unreadable-retry", rest @ ..] => println!("{:?}", cl.ask(e::Command::RetryUnreadable(rest.first().map(|s| s.to_string())))?),
        // Round 13: take a held send back, leaving no draft.
        ["discard-send", op] => println!("{:?}", cl.ask(e::Command::DiscardHeldSend(op.parse()?))?),
        // Round 13: the providers' own search (IMAP and Microsoft accounts of the scope).
        ["search-server", scope, text, rest @ ..] => {
            let limit = opt(rest, "--limit").map(str::parse).transpose()?.unwrap_or(50);
            let t = std::time::Instant::now();
            match cl.ask(e::Command::SearchServer { text: text.to_string(), scope: scope.to_string(), limit })? {
                e::Answer::ServerSearch(v) => {
                    println!("hits={} searched={:?} not_searched={:?} ms={}", v.hits.len(), v.searched, v.not_searched, t.elapsed().as_millis());
                    for h in v.hits {
                        println!("  hit id={} server={} subject={:?}", h.row.key.id, h.server, h.row.facts.subject);
                    }
                }
                other => println!("{other:?}"),
            }
        }
        // Round 13: every sign-in client in one list (Google's clients, Microsoft's registrations).
        ["sign-in-clients"] => match cl.ask(e::Command::SignInClients)? {
            e::Answer::SignInClients(v) => {
                for c in v {
                    println!("client={} provider={} name={:?} client_id={:?} tenant={:?} internal={} accounts={:?}", c.id, c.provider, c.name, c.client_id, c.tenant, c.internal, c.accounts);
                }
            }
            other => println!("{other:?}"),
        },
        // Round 13: the account against the provider's own counts, now.
        ["step-check", a] => match cl.ask(e::Command::CheckStep { account: a.to_string() })? {
            e::Answer::StepChecked(c) => {
                println!("in_step={} at_ms={}", c.in_step, c.at_ms);
                for d in c.differences {
                    println!("  differs place={:?} provider={}/{} here={}/{} unit={}", d.place, d.provider.total, d.provider.unread, d.here.total, d.here.unread, d.unit);
                }
            }
            other => println!("{other:?}"),
        },
        // Round 12: the address new mail starts from, chosen in Inbox (--clear: Gmail's own).
        ["default-from", a, v] => println!("{:?}", cl.ask(e::Command::SetDefaultFrom { account: a.to_string(), address: (*v != "--clear").then(|| v.to_string()) })?),
        // An IMAP account's other addresses: those its mail suggests, one confirmed, one taken off.
        ["addresses", a, rest @ ..] if rest.is_empty() || rest == ["--ask-server"] => {
            let account = a.to_string();
            let ask = if rest.is_empty() { e::Command::SuggestedAddresses { account } } else { e::Command::LookForAddresses { account, within_ms: 15_000 } };
            if let e::Answer::SuggestedAddresses(v) = cl.ask(ask)? {
                for s in v {
                    println!("suggested address={} name={:?} sent={} received={}", s.address, s.name, s.sent, s.received);
                }
            }
        }
        ["address-add", a, address, name @ ..] if name.len() < 2 => println!(
            "{:?}",
            cl.ask(e::Command::ChangeAddresses { account: a.to_string(), confirm: vec![e::mail::OwnAddress { address: address.to_string(), name: name.first().map(|n| n.to_string()) }], drop: vec![] })?
        ),
        ["address-remove", a, address] => println!("{:?}", cl.ask(e::Command::ChangeAddresses { account: a.to_string(), confirm: vec![], drop: vec![address.to_string()] })?),
        // Round 12: a message's invitations; answer one (accepted, tentative, declined).
        ["invitation", a, message] => {
            let thread = inbox_store::Store::open(&cl.path, false)?.conversation_for(a, message)?.ok_or("message not synced")?;
            if let e::Answer::Invitations(v) = cl.ask(e::Command::Invitation { key: e::Key::new(*a, &thread), message: message.to_string() })? {
                for f in &v {
                    let i = &f.invitation;
                    println!("invitation uid={} instance={:?} method={:?} kind={:?} sequence={} summary={:?} start={:?} local_start={:?} zone={:?} all_day={} location={:?} organizer={:?} attendees={} repeats={:?} url={:?}",
                        i.uid, f.instance, i.method, i.kind, i.sequence, i.summary, i.start.as_ref().map(|w| &w.wall), f.local_start, i.start.as_ref().and_then(|w| w.zone.as_ref()), i.all_day, i.location,
                        i.organizer.as_ref().map(|o| &o.address), i.attendees.len(), i.recurrence.as_ref().map(|r| r.words.clone().unwrap_or_else(|| "repeats".into())), i.url);
                    // Round 13: the answer kept.
                    if let Some(k) = &f.answer {
                        println!("  answered={:?} at_ms={} sequence={} held={:?} stands={} changed={:?}", k.answer, k.at_ms, k.sequence, k.held, k.stands, k.changed);
                    }
                }
                println!("invitations={}", v.len());
            }
        }
        // INSTANCE as `invitation` prints it: which date, when a series and moved dates share a uid.
        ["invitation-answer", a, message, uid, answer, instance @ ..] if instance.len() < 2 => {
            let thread = inbox_store::Store::open(&cl.path, false)?.conversation_for(a, message)?.ok_or("message not synced")?;
            let answer = match *answer {
                "accepted" => e::InvitationAnswer::Accepted,
                "tentative" => e::InvitationAnswer::Tentative,
                "declined" => e::InvitationAnswer::Declined,
                _ => return Err("accepted, tentative or declined".into()),
            };
            status(&outgoing(cl.ask(e::Command::RespondInvitation { key: e::Key::new(*a, &thread), message: message.to_string(), uid: uid.to_string(), instance: instance.first().map(|v| v.to_string()), answer })?)?);
        }
        // Round 12: refused as maybe sent elsewhere: send it anyway.
        ["send-anyway", op] => status(&outgoing(cl.ask(e::Command::SendAnyway(op.parse()?))?)?),
        ["undo-send", op] => print_draft(&draft(cl.ask(e::Command::UndoSend(op.parse()?))?)?),
        ["outgoing-list", a] => {
            if let e::Answer::OutgoingList(v) = cl.ask(e::Command::ListOutgoing(a.to_string()))? {
                for s in v {
                    println!(
                        "action_id={} conversation={:?} sender={} to={:?} cc={:?} bcc={:?} subject={:?} text={:?} state={} due_ms={}",
                        s.id,
                        s.conversation,
                        s.sender,
                        s.draft.fields.to,
                        s.draft.fields.cc,
                        s.draft.fields.bcc,
                        s.draft.fields.subject,
                        s.draft.fields.body,
                        s.state,
                        s.due_ms
                    )
                }
            }
        }
        ["outgoing", op, rest @ ..] if rest.is_empty() || rest == ["--sync-first"] => {
            if rest == ["--sync-first"] {
                // Test servers: one sync attempt first, so a failing account's trouble is known.
                let s = outgoing(cl.ask(e::Command::Outgoing(op.parse()?))?)?;
                let r = cl.ask(e::Command::Sync(s.account.clone()));
                println!("sync={:?}", r.map(|_| ()));
            }
            let s = outgoing(cl.ask(e::Command::Outgoing(op.parse()?))?)?;
            status(&s);
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
            println!("waiting={:?} next_try_in_ms={:?}", s.waiting.map(|w| w.reason), s.waiting.and_then(|w| w.next_try_ms).map(|t| t - now));
            if let Some(f) = s.failure {
                println!("failure={f:?} draft={}", s.draft.id);
            }
        }
        _ => return Err("unsupported send command or requires fixture profile".into()),
    }
    Ok(())
}

fn wait_hold(s: &e::Outgoing) {
    if s.state == "held" {
        let ms = (s.due_ms - jiff::Timestamp::now().as_millisecond()).max(0) as u64;
        std::thread::sleep(std::time::Duration::from_millis(ms + 1));
    }
}
