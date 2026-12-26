//! Interactive OAuth is the only command that emits an authorization URL. Never echo the callback.
use super::{Client, Result, e, opt};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, IsTerminal, Write},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

fn redirect() -> Result<Zeroizing<String>> {
    let mut s = if io::stdin().is_terminal() {
        Zeroizing::new(rpassword::prompt_password(
            "Paste the full redirected URL (hidden): ",
        )?)
    } else {
        use std::io::Read;
        let mut line = Zeroizing::new(String::new());
        io::stdin().lock().take(8193).read_line(&mut line)?;
        line
    };
    if s.len() > 8192 {
        return Err("callback too long".into());
    }
    let keep = s.trim_end_matches(['\r', '\n']).len();
    s.truncate(keep);
    Ok(s)
}
/// Google's own sign-in is off for new accounts unless `CRYPT_GOOGLE_SIGN_IN=1`
/// (e::google_sign_in_offered): Gmail and Google Workspace are added with IMAP and an app password
/// instead, and this says how. A name that is an account already signed in with Google signs in
/// again either way.
pub(super) fn app_password_instead(cl: &mut Client, args: &[&str]) -> Result<()> {
    // --access modify (allowing changes) and --move (another client) act on an existing account.
    if e::google_sign_in_offered() || args.windows(2).any(|w| w == ["--access", "modify"]) || args.contains(&"--move") {
        return Ok(());
    }
    let name = args.iter().position(|a| *a == "--name").and_then(|i| args.get(i + 1)).copied();
    let e::Answer::Directory(d) = cl.ask(e::Command::Directory)? else { return Err("invalid directory reply".into()) };
    if name.and_then(|n| e::account_called(&d.accounts, n)).is_some_and(|a| a.info.kind == "google") {
        return Ok(());
    }
    Err(format!(
        "Google sign-in is off for new accounts. Add Gmail or Google Workspace with an app password instead: make one at {} (it needs 2-Step Verification; at work or school the admin may have turned app passwords off), then\n  inboxctl account add imap --name NAME --host imap.gmail.com --port 993 --tls implicit --user ADDRESS --address ADDRESS --smtp smtp.gmail.com:465 --read-only\nwith the app password on standard input. {}=1 offers Google sign-in again.",
        e::GOOGLE_APP_PASSWORDS,
        e::GOOGLE_SIGN_IN_VAR
    )
    .into())
}
pub(super) fn auth(cl: &mut Client, add: bool, args: &[&str], cancel: Option<bool>) -> Result<()> {
    let mut values = BTreeMap::new();
    let mut it = args.iter().copied();
    let mut paste = false;
    // A sign-in as another address than the name typed: keep it anyway (KeepSignIn).
    let mut keep_other = false;
    let mut fixture = false;
    // account move-client: the same account, another of the person's clients (a new consent).
    let mut moving = false;
    while let Some(k) = it.next() {
        match k {
            "--fixture" if !fixture => fixture = true,
            "--paste" if !paste => paste = true,
            "--keep-other" if !keep_other => keep_other = true,
            "--move" if !moving => moving = true,
            "--name" | "--oauth-config" | "--api-base" | "--access" | "--client" => {
                let v = it
                    .next()
                    .filter(|v| !v.is_empty() && (k == "--name" || !v.starts_with("--")))
                    .ok_or("missing Google option")?;
                if values.insert(k, v).is_some() {
                    return Err("duplicate Google option".into());
                }
            }
            _ => return Err("unknown Google option".into()),
        }
    }
    let modify = values.get("--access") == Some(&"modify");
    // Round 5: adding asks to read and change mail in one consent; --access read-only|modify
    // are both accepted (the scope is the engine's choice).
    let own = values.get("--client").copied();
    if !modify && own.is_none() && !matches!(values.get("--access"), Some(&"read-only" | &"modify")) {
        return Err("--access read-only|modify".into());
    }
    let name = values.get("--name").ok_or("account name required")?;
    let mut progress = cl.e.subscribe_sign_in();
    let id = cl.e.submit(if let Some(client) = own {
        if moving {
            e::Command::MoveGoogleAccount { account: name.to_string(), client: client.into(), paste }
        } else {
            let input = e::AccountInput::GoogleClient(e::GoogleClientInput { name: (*name).into(), client: client.into(), api_base: values.get("--api-base").map(|s| s.to_string()), paste });
            if add { e::Command::Add(input) } else { e::Command::Test(input) }
        }
    } else if modify {
        if !add {
            return Err("upgrade requires an existing account".into());
        }
        e::Command::AuthorizeGoogleModify {
            account: name.to_string(),
            paste,
        }
    } else {
        let input = e::AccountInput::Google(e::GoogleInput {
            name: (*name).into(),
            oauth_config: values
                .get("--oauth-config")
                .ok_or("OAuth config path required")?
                .into(),
            api_base: values.get("--api-base").map(|s| s.to_string()),
            paste,
        });
        if add {
            e::Command::Add(input)
        } else {
            e::Command::Test(input)
        }
    })?;
    let end = Instant::now() + Duration::from_secs(320);
    if cancel == Some(true) {
        cancel_flow(cl, id, end)?;
        return Ok(());
    }
    loop {
        match cl.next(end)? {
            Some(e::Event::Authorization(a)) if a.request == id => {
                if cancel.is_some() {
                    cancel_flow(cl, id, end)?;
                    // Test hook: keep the engine, and the stopped flow's loopback page, up a while.
                    if let Some(ms) = inbox_source::lab_var!("INBOX_TEST_LINGER_MS").ok().and_then(|v| v.parse().ok()) {
                        println!("loopback={} authorize={}", a.mode == e::CompletionMode::Loopback, a.url);
                        io::stdout().flush()?;
                        std::thread::sleep(Duration::from_millis(ms));
                    }
                    return Ok(());
                }
                println!("Open this URL in your browser:\n{}", a.url);
                io::stdout().flush()?;
                if a.mode == e::CompletionMode::Paste {
                    eprintln!("Paste the complete redirected URL here to finish signing in.");
                    let url = redirect()?;
                    if url.is_empty() {
                        cancel_flow(cl, id, end)?;
                        println!("cancelled=true saved=false");
                        return Ok(());
                    }
                    cl.e.submit(e::Command::GoogleRedirect { request: id, url })?;
                } else {
                    eprintln!("Waiting for the registered loopback callback.");
                }
            }
            Some(e::Event::Reply { id: reply, result }) if reply == id => {
                while let Ok(p) = progress.try_recv() {
                    if p.request == id && p.stage == e::SignInStage::Finishing {
                        eprintln!("Finishing sign-in.");
                    }
                }
                let mut answer = result?;
                if let e::Answer::SignedInAs { request, address, asked } = &answer {
                    println!("signed_in_as={address} asked={asked} kept={keep_other}");
                    if !keep_other {
                        cl.ask(e::Command::CancelGoogle { request: *request })?;
                        // Nothing saved: fail, so a harness never goes on with an empty profile.
                        return Err(format!("signed in as {address}, not {asked}: nothing saved (--keep-other keeps it)").into());
                    }
                    answer = cl.ask(e::Command::KeepSignIn { request: *request })?;
                }
                println!(
                    "account={} read_only={} saved={add}",
                    name.escape_debug(),
                    // Adding asks to read and change mail since round 5; Test only reads; the
                    // change permission unticked on Google's page reads only.
                    !(modify || add) || matches!(answer, e::Answer::ConnectedReadOnly)
                );
                return Ok(());
            }
            Some(e::Event::Stopped) | None => return Err("sign-in did not complete".into()),
            _ => (),
        }
    }
}
/// account add microsoft --name N [--app APPLICATION-ID [--tenant common|organizations|consumers|T]]
/// [--paste]; test profiles: --authority URL --imap HOST:PORT --smtp HOST:PORT --test-ca CA
/// (round 12: the person's own registration, or without --app the one Inbox carries; IMAP and
/// SMTP with XOAUTH2).
pub(super) fn microsoft(cl: &mut Client, args: &[&str]) -> Result<()> {
    let mut values = BTreeMap::new();
    let mut paste = false;
    let mut it = args.iter().copied();
    while let Some(k) = it.next() {
        match k {
            "--paste" => paste = true,
            "--name" | "--app" | "--tenant" | "--authority" | "--imap" | "--smtp" | "--test-ca" => {
                values.insert(k, it.next().ok_or("option value required")?);
            }
            _ => return Err(format!("{k} isn't an option: account add microsoft --name N [--app ID [--tenant T]] [--paste]").into()),
        }
    }
    let hostport = |k: &str| -> Result<Option<(String, u16)>> {
        values.get(k).map(|v| v.rsplit_once(':').ok_or("HOST:PORT").and_then(|(h, p)| Ok((h.to_owned(), p.parse::<u16>().map_err(|_| "HOST:PORT")?)))).transpose().map_err(Into::into)
    };
    let name = values.get("--name").ok_or("account name required")?.to_string();
    let input = e::MicrosoftInput {
        name: name.clone(),
        client: match values.get("--app") {
            Some(app) => e::MicrosoftClient::Own { app: app.to_string(), tenant: values.get("--tenant").copied().unwrap_or("common").to_owned() },
            None if values.contains_key("--tenant") => return Err("--tenant goes with --app".into()),
            None => e::MicrosoftClient::BuiltIn,
        },
        paste,
        authority: values.get("--authority").map(|s| s.to_string()),
        imap: hostport("--imap")?,
        smtp: hostport("--smtp")?,
        test_ca: values.get("--test-ca").map(Into::into),
    };
    let id = cl.e.submit(e::Command::Add(e::AccountInput::Microsoft(input)))?;
    let end = Instant::now() + Duration::from_secs(320);
    loop {
        match cl.next(end)? {
            Some(e::Event::Authorization(a)) if a.request == id => {
                println!("Open this URL in your browser:\n{}", a.url);
                io::stdout().flush()?;
                if a.mode == e::CompletionMode::Paste {
                    eprintln!("Paste the complete redirected URL here to finish signing in.");
                    let url = redirect()?;
                    if url.is_empty() {
                        cancel_flow(cl, id, end)?;
                        println!("cancelled=true saved=false");
                        return Ok(());
                    }
                    cl.e.submit(e::Command::GoogleRedirect { request: id, url })?;
                } else {
                    eprintln!("Waiting for Microsoft to send the browser back.");
                }
            }
            Some(e::Event::Reply { id: reply, result }) if reply == id => {
                let answer = result?;
                println!("account={} saved={} answer={answer:?}", name.escape_debug(), matches!(answer, e::Answer::Connected));
                return Ok(());
            }
            Some(e::Event::Stopped) | None => return Err("sign-in did not complete".into()),
            _ => (),
        }
    }
}
fn cancel_flow(cl: &mut Client, request: u64, end: Instant) -> Result<()> {
    let id = cl.e.submit(e::Command::CancelGoogle { request })?;
    let (mut original, mut ack) = (false, false);
    while !original || !ack {
        match cl.next(end)? {
            Some(e::Event::Reply { id: r, result }) if r == request => {
                if !matches!(result, Err(e::Fault::Stale)) {
                    return Err("unexpected cancelled request reply".into());
                }
                original = true;
            }
            Some(e::Event::Reply { id: r, result }) if r == id => {
                result?;
                ack = true;
            }
            None | Some(e::Event::Stopped) => return Err("cancel did not finish".into()),
            _ => (),
        }
    }
    Ok(())
}
fn key(cl: &mut Client, id: &str) -> Result<e::Key> {
    match cl.ask(e::Command::Locate(id.into()))? {
        e::Answer::Located(k) => Ok(k),
        _ => Err("invalid lookup reply".into()),
    }
}
pub(super) fn show(cl: &mut Client, id: &str, opts: &[&str]) -> Result<()> {
    let mut safe = false;
    let mut limit = usize::MAX;
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match *o {
            "--safe" => safe = true,
            "--limit" => limit = it.next().ok_or("missing limit")?.parse()?,
            _ => return Err("unknown show option".into()),
        }
    }
    let key = key(cl, id)?;
    let mut after = None;
    let mut printed = 0;
    let mut failure = None;
    let parallel = cl
        .directory()?
        .accounts
        .iter()
        .any(|a| a.info.id == key.account && a.info.kind == "google");
    while printed < limit {
        let page = |cursor: Option<String>| e::Command::Reader {
            key: key.clone(),
            after: cursor,
        };
        let e::Answer::Reader(r) = cl.ask(page(after.clone()))? else {
            return Err("invalid reader reply".into());
        };
        if printed == 0 {
            if cl.diagnostic {
                println!("conversation_members={}", r.total);
            } else if safe {
                println!("conversation={id} members={}", r.total);
            } else {
                println!("conversation={id} subject={}", r.title);
            }
        }
        let take = (limit - printed).min(r.messages.len());
        if take == 0 {
            break;
        }
        let mut messages = r.messages.into_iter().take(take).collect::<Vec<_>>();
        if parallel {
            messages.sort_by_key(|m| {
                (
                    std::cmp::Reverse(m.header.unread),
                    std::cmp::Reverse(m.header.date),
                )
            });
        }
        for chunk in messages.chunks(if parallel { 3 } else { 1 }) {
            let mut fetching = BTreeMap::new();
            let mut projections = BTreeMap::new();
            for m in chunk {
                if m.content == e::ContentState::Loaded {
                    emit(m.clone(), safe, cl.diagnostic);
                    continue;
                }
                let req = cl.e.submit(e::Command::Hydrate {
                    key: key.clone(),
                    message: m.header.id.clone(),
                })?;
                fetching.insert(req, m.header.id.clone());
            }
            let until = Instant::now() + Duration::from_secs(120);
            while !fetching.is_empty() || !projections.is_empty() {
                match cl.next(until)? {
                    Some(e::Event::Reply { id, result }) => {
                        if let Some(msg) = fetching.remove(&id) {
                            if let Err(f) = result {
                                eprintln!("message unavailable: {f}");
                                failure.get_or_insert(f);
                                continue;
                            }
                            projections.insert(cl.e.submit(page(after.clone()))?, msg);
                        } else if let Some(msg) = projections.remove(&id) {
                            let e::Answer::Reader(v) = result? else {
                                return Err("invalid reader reply".into());
                            };
                            emit(
                                v.messages
                                    .into_iter()
                                    .find(|m| m.header.id == msg)
                                    .ok_or("message changed during open")?,
                                safe,
                                cl.diagnostic,
                            );
                        }
                    }
                    Some(e::Event::Stopped) | None => {
                        return Err("hydration did not complete".into());
                    }
                    _ => (),
                }
            }
        }
        printed += take;
        after = r.next;
        if after.is_none() {
            break;
        }
    }
    failure.map_or(Ok(()), |f| Err(f.into()))
}
fn emit(m: e::ReaderMessage, safe: bool, diagnostic: bool) {
    if diagnostic {
        println!(
            "loaded={} parts={} cached={}",
            m.content == e::ContentState::Loaded,
            m.header.parts.len(),
            m.header.parts.iter().filter(|p| p.cached).count()
        );
        return;
    }

    println!(
        "message={} state={:?} parts={} labels={} from_me={}",
        m.header.id,
        m.content,
        m.header.parts.len(),
        m.header.mailboxes.join(","),
        m.from_me
    );
    for p in m.header.parts {
        println!(
            "part={} mime={} bytes={} attachment={} cached={}",
            p.id, p.mime, p.bytes, p.attachment, p.cached
        );
    }
    if !safe {
        for a in m.header.attachments {
            println!("attachment={} cached=false", a.name);
        }
        println!(
            "display={}\n{}",
            m.header.mime.unwrap_or_default(),
            m.header.text.unwrap_or_default().trim_end()
        );
    }
}
pub(super) fn probe(cl: &mut Client, id: &str, want: &str) -> Result<()> {
    let k = key(cl, id)?;
    let e::Answer::Probed {
        boxes,
        members,
        unread,
        starred,
    } = cl.ask(e::Command::Probe(k))?
    else {
        return Err("invalid probe result".into());
    };
    println!("members={members} unread={unread} starred={starred} boxes={boxes:?}");
    if members != 0
        && match want {
            "unread=true" => members == unread,
            "unread=false" => unread == 0,
            "starred=true" => members == starred,
            "starred=false" => starred == 0,
            w if w.starts_with("box=") => boxes.get(&w[4..]) == Some(&members),
            w if w.starts_with("no-box=") => !boxes.contains_key(&w[7..]),
            _ => false,
        }
    {
        Ok(())
    } else {
        Err("direct probe expectation failed".into())
    }
}

pub(super) fn timed_open(
    cl: &mut Client,
    path: &std::path::Path,
    name: &str,
    opts: &[&str],
) -> Result<()> {
    if opts.contains(&"--offline") && opts.contains(&"--during-backfill") {
        return Err("--offline cannot be combined with --during-backfill".into());
    }
    let directory = cl.directory()?;
    let account = directory
        .accounts
        .iter()
        .find(|a| a.info.name == name || a.info.id == name)
        .ok_or("unknown account")?;
    if account.info.kind != "google" {
        return Err("read-timing requires a Google account".into());
    }
    let id = account.info.id.clone();
    let end = Instant::now() + Duration::from_secs(1800);
    if opts.contains(&"--offline") {
        cl.ask(e::Command::NetworkChanged(e::NetworkPath::Offline))?;
    }
    if opts.contains(&"--during-backfill") {
        let sync = cl.e.submit(e::Command::Sync(id.clone()))?;
        loop {
            match cl.next(end)? {
                Some(e::Event::Notice(e::Notice::Account { account, delta, .. }))
                    if account == id && delta.last_commit.is_some() =>
                {
                    break;
                }
                Some(e::Event::Reply { id, result }) if id == sync => {
                    result?;
                    break;
                }
                Some(e::Event::Stopped) | None => return Err("backfill did not start".into()),
                _ => (),
            }
        }
    }
    let pair = opts.contains(&"--pair");
    if pair && (!opts.contains(&"--uncached") || opts.contains(&"--offline")) {
        return Err("--pair requires online --uncached".into());
    }
    for pass in 0..if pair { 2 } else { 1 } {
        let Some(thread) = inbox_store::Store::open(path, false)?
            .reading_target(&id, opts.contains(&"--uncached"))?
        else {
            println!("matching_conversations=0");
            return Ok(());
        };
        let key = e::Key::new(id.clone(), thread);
        let t = Instant::now();
        let e::Answer::Opened { mut reader, .. } = cl.ask(e::Command::Open {
            key: key.clone(),
            view: e::ViewQuery::new(e::PresetId::Column),
            revision: directory.revision,
        })?
        else {
            return Err("invalid open reply".into());
        };
        let cached = reader.ready;
        let mut seen = None;
        loop {
            if seen != Some(reader.ready) {
                println!(
                    "readable={} total={} elapsed_ms={:.3}",
                    reader.ready,
                    reader.total,
                    t.elapsed().as_secs_f64() * 1000.
                );
                seen = Some(reader.ready);
            }
            if reader.ready >= reader.total || opts.contains(&"--offline") {
                println!(
                    "cached_at_open={cached} readable={} total={} open_ms={:.3}",
                    reader.ready,
                    reader.total,
                    t.elapsed().as_secs_f64() * 1000.
                );
                if pair {
                    println!(
                        "{}={:.3} uncached_members={}",
                        if pass == 0 {
                            "cold_process_ms"
                        } else {
                            "warm_open_ms"
                        },
                        if pass == 0 {
                            cl.started.elapsed()
                        } else {
                            t.elapsed()
                        }
                        .as_secs_f64()
                            * 1000.,
                        reader.total - cached
                    );
                }
                break;
            }
            if reader.ready + reader.failed >= reader.total
                && let Some(f) = reader.failure
            {
                return Err(f.into());
            }
            match cl.next(end)? {
                Some(e::Event::Notice(e::Notice::Changed {
                    threads,
                    reader: true,
                    ..
                })) if threads.contains(&key) => (),
                Some(e::Event::RefreshRequired { .. }) => (),
                None | Some(e::Event::Stopped) => return Err("reader did not finish".into()),
                _ => continue,
            }
            let e::Answer::Reader(next) = cl.ask(e::Command::Reader {
                key: key.clone(),
                after: reader.start.clone(),
            })?
            else {
                return Err("invalid reader reply".into());
            };
            reader = next;
        }
    }
    Ok(())
}

/// The CLI is the exclusive writer in manual-sync mode. Each drain has a page bound,
/// and preflight refuses other pending mail so it cannot send an unrelated action.
pub(super) fn star_check(cl: &mut Client, account: &str, message: &str) -> Result<()> {
    let compare = |cl: &mut Client, phase: &str, want: bool| -> Result<()> {
        let e::Answer::GoogleStar { local, server } = cl.ask(e::Command::CompareGoogleStar {
            account: account.into(),
            message: message.into(),
        })?
        else {
            return Err("invalid star comparison".into());
        };
        println!(
            "state={phase} local_starred={local} server_starred={server} match={}",
            local == server
        );
        if local != server || server != want {
            return Err("star state did not match the expected value".into());
        }
        Ok(())
    };
    let sync = |cl: &mut Client| -> Result<()> {
        cl.ask(e::Command::SyncPages {
            account: account.into(),
            max_pages: 1,
        })?;
        Ok(())
    };
    let confirmed = |cl: &mut Client, op: i64| -> Result<()> {
        let e::Answer::MailReceipt(rows) = cl.ask(e::Command::MailReceipt(op))? else {
            return Err("invalid receipt".into());
        };
        let [j] = rows.as_slice() else {
            return Err("unexpected target count".into());
        };
        println!("action_id={op} state={}", j.state);
        if j.state != "applied" {
            return Err("action not applied".into());
        }
        Ok(())
    };
    compare(cl, "before", false)?;
    let e::Answer::Action(op) = cl.ask(e::Command::StarGoogleMessage {
        account: account.into(),
        message: message.into(),
    })?
    else {
        return Err("message not changed".into());
    };
    println!("action_id={op} state=queued");
    let forward = sync(cl)
        .and_then(|()| confirmed(cl, op))
        .and_then(|()| compare(cl, "after-star", true));
    // Always request guarded undo after a durable submission, including after a timeout
    // or comparison failure. A canceled/satisfied original has no inverse to send.
    match cl.ask(e::Command::UndoMail(op))? {
        e::Answer::Action(inv) => {
            println!("action_id={inv} state=undo-requested");
            sync(cl)?;
            confirmed(cl, inv)?;
            compare(cl, "after-undo", false)?;
        }
        e::Answer::Undone => {
            println!("action_id={op} state=no-compensation");
        }
        _ => return Err("invalid undo receipt".into()),
    }
    forward
}

/// google-client add|list|rename|remove|check: the person's own Google OAuth clients (round 8).
pub(super) fn clients(cl: &mut Client, args: &[&str]) -> Result<()> {
    // The secret only from standard input, never an argument (it would show in the process list).
    let source = |opts: &[&str]| -> Result<Option<e::GoogleClientSource>> {
        if let Some(f) = opt(opts, "--json") {
            return Ok(Some(e::GoogleClientSource::Download(std::fs::read_to_string(f)?)));
        }
        if let Some(id) = opt(opts, "--id") {
            if !opts.contains(&"--secret-stdin") {
                return Err("--id ID needs --secret-stdin (the secret is read from standard input)".into());
            }
            let mut s = Zeroizing::new(String::new());
            std::io::Read::read_to_string(&mut io::stdin(), &mut s)?;
            return Ok(Some(e::GoogleClientSource::Parts { client_id: id.into(), secret: s.trim().into() }));
        }
        Ok(None)
    };
    let base = |opts: &[&str]| opt(opts, "--api-base").map(str::to_owned);
    let check = |c: &e::GoogleClientCheck| format!("problem={} project={} asked_google={}", c.problem.as_ref().map_or("none".into(), |p| format!("{p:?}")), c.project.as_deref().unwrap_or("-"), c.asked_google);
    match args {
        ["add", name, opts @ ..] => {
            let src = source(opts)?.ok_or("google-client add NAME (--json FILE | --id ID --secret-stdin) [--domain DOMAIN]")?;
            match cl.ask(e::Command::AddGoogleClient { name: name.to_string(), source: src, domain: opt(opts, "--domain").map(str::to_owned), api_base: base(opts) })? {
                e::Answer::GoogleClientAdded(c) => println!("added client={} name={} id={} project={} domain={}", c.id, c.name, c.client_hint, c.project, c.domain.as_deref().unwrap_or("-")),
                e::Answer::GoogleClientChecked(c) => return Err(format!("not added: {}", check(&c)).into()),
                e::Answer::GoogleClientExists { name } => return Err(format!("not added: the same client is already here as \"{name}\"").into()),
                other => return Err(format!("unexpected answer {other:?}").into()),
            }
        }
        ["list"] => {
            if let e::Answer::GoogleClients(v) = cl.ask(e::Command::ListGoogleClients)? {
                println!("clients={}", v.len());
                for c in v {
                    println!("  client={} name={} id={} project={} internal={} domain={} accounts={} client_id={}", c.id, c.name, c.client_hint, c.project, c.internal, c.domain.as_deref().unwrap_or("-"), c.accounts.join(","), c.client_id.as_deref().unwrap_or("-"));
                }
            }
        }
        ["rename", c, name] => {
            cl.ask(e::Command::RenameGoogleClient { client: c.to_string(), name: name.to_string() })?;
            println!("state=renamed");
        }
        ["remove", c] => match cl.ask(e::Command::RemoveGoogleClient { client: c.to_string() })? {
            e::Answer::GoogleClientInUse { accounts } => return Err(format!("not removed: signed in with it: {} (move them with account move-client, or remove them)", accounts.join(", ")).into()),
            _ => println!("state=removed"),
        },
        ["check", rest @ ..] => {
            let client = match source(rest)? {
                Some(s) => e::ClientToCheck::New(s),
                None => e::ClientToCheck::Added(rest.first().filter(|v| !v.starts_with("--")).ok_or("google-client check (CLIENT | --json FILE | --id ID --secret-stdin)")?.to_string()),
            };
            if let e::Answer::GoogleClientChecked(c) = cl.ask(e::Command::CheckGoogleClient { client, api_base: base(rest) })? {
                println!("{}", check(&c));
            }
        }
        _ => return Err("google-client add NAME (--json FILE | --id ID --secret-stdin) [--domain DOMAIN] | list | rename CLIENT NAME | remove CLIENT | check (CLIENT | --json FILE | --id ID --secret-stdin)".into()),
    }
    Ok(())
}
