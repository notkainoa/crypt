//! Blocking CLI consumer of the same nonblocking API as Rune. Never opens SQLite.
mod google;
mod sending;
mod delivery;
mod identities;
use super::Result;
use inbox_engine as e;
use std::{
    io::Write,
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};
/// Set by `--fixture --path metered|constrained`.
pub static TEST_PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// --download-anyway (before the command): Download anyway for this run.
pub static DOWNLOAD_ANYWAY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Round 11: --this-is-the-profile was given.
pub static THIS_IS_THE_PROFILE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn handles(c: &[&str]) -> bool {
    if let Some(base) = c.strip_suffix(&["--timing"]) {
        return matches!(
            base,
            ["sync", _, "--once" | "--until-caught-up"] | ["sync", _, "--once", "--pages", _]
        );
    }
    matches!(
        c,
        ["rich-body", ..]
            | ["people", ..]
            | ["mail", ..]
            | ["read-timing", _, ..]
            | ["preview-timing", _, ..]
            | ["read-close-check", _, _]
            | ["stack-preview", _, ..]
            | [
                "open"
                    | "perf"
                    | "search-mail"
                    | "quota-probe"
                    | "export"
                    | "reader-bodies"
                    | "reader-pages"
                    | "find-in"
                    | "months"
                    | "summaries"
                    | "changes"
                    | "discover"
                    | "label"
                    | "delivery-check"
                    | "repair-dismiss"
                    | "new-mail"
                    | "unsubscribe"
                    | "senders"
                    | "sender"
                    | "screener"
                    | "screened"
                    | "scale-measure"
                    | "images"
                    | "attachment"
                    | "repair"
                    | "launch"
                    | "app-launch"
                    | "eta-follow"
                    | "drafts"
                    | "view"
                    | "watch"
                    | "directory"
                    | "reader"
                    | "action"
                    | "undo-local"
                    | "provider-facts",
                ..
            ]
            | ["account", "add" | "test", "imap" | "google", ..]
            | ["account", "add", "microsoft", ..]
            | ["account", "test-add" | "test-discard", "imap", ..]
            | ["account", "password", _]
            | ["account", "cancel-check", "google", ..]
            | ["account", "authorize", _, ..]
            | ["account", "move-client", _, ..]
            | ["account", "adopt"]
            | ["account", "adopt-now", _]
            | ["account", "old-grant", _, "revoke" | "keep"]
            | ["google-client", ..]
            | ["discover-account", _]
            | ["earlier-timing", ..]
            | ["account", "read-only", _]
            | ["account", "rename", _, _]
            | ["account", "remove", _]
            | ["account", "identity", _, ..]
            | ["labels", _, "--safe"]
            | ["sync", "--all"]
            | ["sync", "--all", "--measure-view"]
            | ["sync", _, "--until-caught-up"]
            | ["sync", _, "--once"]
            | ["sync", _, "--once", "--pages", _]
            | ["show", _, "--hydrate", ..]
            | ["probe", _, "--direct", "--expect", _]
    )
}
struct Client {
    path: std::path::PathBuf,
    fixture: bool,
    started: Instant,
    diagnostic: bool,
    e: e::Engine,
    w: mpsc::Receiver<()>,
    /// Round 12: repairs heard from the engine's start (app-launch subscribes as the app does,
    /// before Ready), not only after it.
    early_repairs: Option<e::RepairSubscription>,
}
impl Client {
    fn next(&mut self, end: Instant) -> Result<Option<e::Event>> {
        loop {
            if let Some(ev) = self.e.try_event() {
                return Ok(Some(ev));
            }
            match self
                .w
                .recv_timeout(end.saturating_duration_since(Instant::now()))
            {
                Ok(()) => (),
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
                Err(_) => return Ok(self.e.try_event()),
            }
        }
    }
    fn ask(&mut self, c: e::Command) -> Result<e::Answer> {
        let (_, answer) = self.ask_id(c)?;
        Ok(answer)
    }
    fn ask_id(&mut self, c: e::Command) -> Result<(u64, e::Answer)> {
        let timeout = if matches!(c, e::Command::Sync(_)) {
            1800
        } else {
            120
        };
        let id = self.e.submit(c)?;
        let end = Instant::now() + Duration::from_secs(timeout);
        loop {
            match self.next(end)? {
                Some(e::Event::Reply { id: r, result }) if r == id => {
                    return result.map(|v| (id, v)).map_err(Into::into);
                }
                Some(e::Event::Stopped) => return Err(e::Fault::Closed.into()),
                None => return Err("engine request timed out".into()),
                _ => (),
            }
        }
    }
    fn directory(&mut self) -> Result<e::DirectoryPage> {
        match self.ask(e::Command::Directory)? {
            e::Answer::Directory(d) => Ok(d),
            _ => Err("invalid directory reply".into()),
        }
    }
}
fn opt<'a>(args: &'a [&str], k: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == k).map(|w| w[1])
}
fn ms(args: &[&str], k: &str, default: u64) -> Result<Duration> {
    Ok(Duration::from_millis(
        opt(args, k).map(str::parse).transpose()?.unwrap_or(default),
    ))
}
pub fn run(path: &Path, c: &[&str], fixture: bool) -> Result<()> {
    let mut args = Vec::new();
    let mut diagnostic = false;
    if let ["read-timing", name, opts @ ..] = c {
        args.extend(["read-timing", *name]);
        for (i, v) in opts.iter().enumerate() {
            let tokens = v.split_whitespace().collect::<Vec<_>>();
            if tokens.is_empty() {
                return Err("empty read-timing option".into());
            }
            for k in tokens {
                match k{"--diagnose-http"=>diagnostic=true,"--safe"=>(),"--offline"|"--uncached"|"--during-backfill"|"--pair"=>args.push(k),_=>return Err(format!("unknown read-timing option at position {}; use --uncached, --during-backfill, --offline or --diagnose-http",i+1).into())}
            }
        }
    } else if c.first() == Some(&"show") {
        for k in c {
            if *k == "--diagnose-http" {
                diagnostic = true;
            } else {
                args.push(k);
            }
        }
    } else {
        args.extend_from_slice(c);
    }
    let auto_check =
        fixture && args.starts_with(&["mail", "send-check"]) && args.last() == Some(&"--automatic");
    if auto_check {
        args.pop();
    }
    let c = args.as_slice();
    let mut o = e::Options::new(path);
    o.this_is_the_profile = THIS_IS_THE_PROFILE.load(std::sync::atomic::Ordering::Relaxed);
    o.http_diagnostics = diagnostic;
    o.delivery_diagnostic = c.first() == Some(&"delivery-check") && c.contains(&"--allow-send");
    o.fixture = fixture || c.contains(&"--fixture");
    // A fixture transport must never start an ordinary profile's credential recovery.
    if !o.fixture
        && c.iter()
            .any(|k| matches!(*k, "--api-base" | "--test-ca" | "--fixture-secret-file"))
        && (!path.join("inbox.sqlite").exists()
            || !inbox_store::Store::open(path, false)?.fixture()?)
    {
        return Err("fixture endpoint requires an explicitly marked --fixture profile".into());
    }
    if c.contains(&"--offline") {
        o.network_path = e::NetworkPath::Offline;
    }
    // A marked fixture never starts the native path monitor; say the path is unmetered so
    // background work (prefetch, repair) runs.
    if c.contains(&"--unmetered") {
        o.network_path = e::NetworkPath::Unmetered;
    }
    // Test: an expensive path, or Low Data Mode (--fixture --path metered|constrained).
    match TEST_PATH.get().map(String::as_str) {
        Some("metered") => o.network_path = e::NetworkPath::Metered,
        Some("constrained") => o.network_path = e::NetworkPath::Constrained,
        Some("unmetered") => o.network_path = e::NetworkPath::Unmetered,
        Some("offline") => o.network_path = e::NetworkPath::Offline,
        _ => (),
    }
    // A command here runs once and reads what's stored: it never fetches ahead (previews,
    // offline copies), which only the service does for the app. The exceptions are the test
    // commands that measure fetching ahead: preview-timing, and --unmetered's fixture runs.
    o.prefetch = c.first() == Some(&"preview-timing") || c.contains(&"--unmetered");
    o.automatic_sync = c.first() == Some(&"watch") || c.first() == Some(&"eta-follow") || c.get(1) == Some(&"send-follow") || (c.first() == Some(&"mail") && matches!(c.get(1), Some(&("draft-type" | "draft-follow" | "draft-flush" | "draft-resolve")))) || auto_check || (c.first() == Some(&"launch") && c.contains(&"--idle-s")) || c.first() == Some(&"repair");
    o.poll_interval = ms(c, "--poll-ms", 60000)?;
    let started = Instant::now();
    let (tx, rx) = mpsc::sync_channel(1);
    if let e::ProfileCheck::NewerVersion { schema, supported } = e::check_profile(path) {
        return Err(format!("profile is from a newer version (schema {schema}; this build reads up to {supported}); it was not changed").into());
    }
    let engine = e::Engine::start(o, move || {
        let _pending = tx.try_send(());
    })?;
    let early_repairs = (c.first() == Some(&"app-launch")).then(|| engine.subscribe_repair());
    let mut client = Client {
        early_repairs,
        path: path.into(),
        fixture,
        e: engine,
        w: rx,
        diagnostic,
        started,
    };
    let r = (|| {
        match client.next(Instant::now() + Duration::from_secs(60))? {
            Some(e::Event::Ready) => (),
            Some(e::Event::StartupFailed(f)) => return Err(f.into()),
            _ => return Err("engine did not start".into()),
        }
        // Download anyway on a metered or Low Data Mode path, for this run (the session).
        if DOWNLOAD_ANYWAY.load(std::sync::atomic::Ordering::Relaxed) {
            client.ask(e::Command::DownloadAnyway { on: true })?;
        }
        if c.first() == Some(&"perf") {
            perf(&mut client, c, started)
        } else if c.first() == Some(&"scale-measure") {
            scale_measure(&mut client, &c[1..], started)
        } else if c.first() == Some(&"eta-follow") {
            eta_follow(&mut client, c, started)
        } else if c.first() == Some(&"app-launch") {
            app_launch(&mut client, c, started)
        } else if c.first() == Some(&"launch") {
            launch(&mut client, c, started, path)
        } else {
            dispatch(&mut client, c, path)
        }
    })();
    client.e.join();
    r
}
fn dispatch(cl: &mut Client, c: &[&str], path: &Path) -> Result<()> {
    let timing = c.first() == Some(&"sync") && c.last() == Some(&"--timing");
    let c = if timing { &c[..c.len() - 1] } else { c };
    let c_args_preview = c.contains(&"--preview");
    let hydrate_requested = c.contains(&"--hydrate");
    match c {
        ["rich-body", a, t, m, opts @ ..] => {
            let key = e::Key::new(*a, *t);
            if opts.contains(&"--hydrate") {
                cl.ask(e::Command::Hydrate {
                    key: key.clone(),
                    message: m.to_string(),
                })?;
            }
            let e::Answer::RichBody(Some(b)) = cl.ask(e::Command::RichBody {
                key: key.clone(),
                message: m.to_string(),
                passive: false,
            })?
            else {
                return Err("HTML not cached".into());
            };
            println!(
                "utf8_bytes={} inline_images={} legacy_metadata={}",
                b.html.len(),
                b.inline_images.len(),
                b.legacy_metadata
            );
            if opts.contains(&"--text") {
                println!("html={:?}", b.html)
            }
            for i in b.inline_images {
                println!(
                    "cid={:?} mime={} bytes={}",
                    i.content_id,
                    i.mime,
                    i.bytes.len()
                );
            }
            let e::Answer::Body(Some(v)) = cl.ask(e::Command::Body {
                key,
                message: m.to_string(),
            })?
            else {
                return Err("compatibility body missing".into());
            };
            if v != b.html.as_bytes() {
                return Err("Body mismatch".into());
            }
            println!("legacy_body_matches=true");
        }
        ["people", scope, q, opts @ ..] => {
            let n = match opts {
                [] => 1,
                ["--samples", count] => count.parse::<usize>()?.clamp(1, 250),
                _ => return Err("people ACCOUNT|--all QUERY [--samples N]".into()),
            };
            let mut times = vec![];
            for i in 0..n {
                let at = Instant::now();
                let e::Answer::People(p) = cl.ask(e::Command::People {
                    account: (*scope != "--all").then(|| scope.to_string()),
                    query: q.to_string(),
                    limit: 8,
                })?
                else {
                    return Err("invalid people reply".into());
                };
                times.push(at.elapsed().as_micros());
                if i == 0 {
                    for h in p {
                        println!(
                            "name={:?} address={} written_to={} last_seen_ms={}",
                            h.name, h.address, h.written_to, h.last_seen_ms
                        );
                    }
                }
            }
            times.sort();
            println!(
                "samples={n} p50_us={} p95_us={}",
                times[n / 2],
                times[(n - 1) * 95 / 100]
            );
        }

        [
            "mail",
            "compose" | "draft-save" | "draft-show" | "draft-discard" | "draft-list" | "submit"
            | "undo-send" | "outgoing" | "smtp" | "send-check" | "retry-send" | "release"
            | "identities" | "outgoing-list" | "draft-undo-discard" | "draft-continue" | "draft-cleanup"
            | "attach" | "attach-part" | "detach" | "cancel-send" | "send-watch" | "send-follow"
            | "draft-flush" | "draft-resolve" | "draft-follow" | "draft-type" | "draft-rows"
            | "send-later" | "reschedule" | "later-now" | "snooze" | "unsnooze" | "snoozed"
            | "unreadable" | "unreadable-retry" | "look-up" | "send-anyway" | "invitation" | "invitation-answer" | "default-from" | "addresses" | "address-add" | "address-remove" | "step-check" | "sign-in-clients" | "search-server" | "discard-send",
            ..,
        ] => sending::dispatch(cl, &c[1..])?,
        ["mail", "star-check", account, message] => google::star_check(cl, account, message)?,
        ["mail", "role", a, role, rest @ ..] => {
            let mailbox = match rest {
                ["--clear"] => None,
                [b] => Some(b.to_string()),
                _ => return Err("mail role ACCOUNT sent|drafts|archive|trash|junk BOX|--clear".into()),
            };
            println!(
                "{:?}",
                cl.ask(e::Command::SetMailboxRole { account: a.to_string(), role: role.to_string(), mailbox })?
            );
        }
        ["mail", "policy", a, opts @ ..] => {
            if opts
                .chunks(2)
                .any(|v| v.len() != 2 || !matches!(v[0], "--archive" | "--trash"))
            {
                return Err("expected --archive ID or --trash ID".into());
            }
            println!(
                "{:?}",
                cl.ask(e::Command::ConfigureImapWrites {
                    account: a.to_string(),
                    archive: opt(opts, "--archive").map(str::to_owned),
                    trash: opt(opts, "--trash").map(str::to_owned)
                })?
            );
        }
        ["mail", "rights", a] => {
            let ac = cl
                .directory()?
                .accounts
                .into_iter()
                .find(|v| v.info.id == *a)
                .ok_or("unknown account")?;
            println!(
                "read={} star={} archive={:?} trash={:?} upgrade={} labels={:?} folders={:?}",
                ac.write_rights.read,
                ac.write_rights.star,
                ac.write_rights.archive,
                ac.write_rights.trash,
                ac.write_rights.upgrade,
                ac.write_rights.labels,
                ac.write_rights.folders
            );
        }
        ["mail", "receipt", op] => {
            if let e::Answer::MailReceipt(js) = cl.ask(e::Command::MailReceipt(op.parse()?))? {
                for j in js {
                    println!(
                        "op={} member={} state={} verb={} reason={:?} detail={}",
                        j.op, j.id, j.state, j.verb, j.reason, j.detail.as_deref().unwrap_or("-")
                    );
                }
            }
        }
        ["mail", "summary", op] => println!("{:?}", cl.ask(e::Command::MailSummary(op.parse()?))?),
        // Each account's part of a bundled action: account, op, conversations, how it went.
        ["mail", "parts", op] => {
            if let e::Answer::BulkParts(v) = cl.ask(e::Command::BulkParts(op.parse()?))? {
                for p in v {
                    println!("account={} op={} conversations={} {:?}", p.account, p.op, p.conversations, p.summary);
                }
            }
        }
        // Mail in Sent from each of the account's addresses, most first.
        ["mail", "sent-counts", account] => {
            if let e::Answer::SentCounts(v) = cl.ask(e::Command::SentCounts { account: account.to_string() })? {
                for (addr, n) in v {
                    println!("address={addr} sent={n}");
                }
            }
        }
        ["mail", "undo", op, opts @ ..] if opts.is_empty() || *opts == ["--offline"] => {
            let op = op.parse()?;
            let res = cl.ask(e::Command::UndoMail(op))?;
            println!("{res:?}");
            if let e::Answer::Action(inv) = res
                && opts.is_empty()
                && let e::Answer::MailReceipt(j) = cl.ask(e::Command::MailReceipt(inv))?
            {
                cl.ask(e::Command::Sync(j[0].a.clone()))?;
            }
        }
        // A6/A2: picked conversations (ACCOUNT/THREAD,…), one op, one undo.
        ["mail", "act-keys", scope, verb, list, rest @ ..] => {
            let action = match *verb {
                "read" => e::MailAction::Read(true),
                "unread" => e::MailAction::Read(false),
                "star" => e::MailAction::Star(true),
                "unstar" => e::MailAction::Star(false),
                "archive" => e::MailAction::Archive,
                "trash" => e::MailAction::Trash,
                "spam" => e::MailAction::Spam(true),
                "not-spam" => e::MailAction::Spam(false),
                _ => return Err("invalid mail action".into()),
            };
            let keys: Vec<e::Key> = list.split(',').filter_map(|k| k.split_once('/').map(|(a, t)| e::Key::new(a, t))).collect();
            let revision = cl.directory()?.revision;
            let t = Instant::now();
            println!("{:?} ms={}", cl.ask(e::Command::SubmitMailKeys { scope: scope.to_string(), revision, action, keys, seen: vec![] })?, t.elapsed().as_millis());
            if !rest.contains(&"--offline") {
                for a in cl.directory()?.accounts {
                    if matches!(a.info.kind.as_str(), "google" | "imap" | "microsoft") {
                        let _ = cl.ask(e::Command::Sync(a.info.id.clone()));
                    }
                }
            }
        }
        // Every conversation in a mailbox at once (C10): one op, one undo.
        ["mail", "act-all", scope, verb, rest @ ..] => {
            let offline = rest.contains(&"--offline");
            let action = match *verb {
                "read" => e::MailAction::Read(true),
                "unread" => e::MailAction::Read(false),
                "star" => e::MailAction::Star(true),
                "unstar" => e::MailAction::Star(false),
                "archive" => e::MailAction::Archive,
                "trash" => e::MailAction::Trash,
                "spam" => e::MailAction::Spam(true),
                "not-spam" => e::MailAction::Spam(false),
                _ => return Err("invalid mail action".into()),
            };
            let except = opt(rest, "--except").map(|v| v.split(',').filter_map(|k| k.split_once('/').map(|(a, t)| e::Key::new(a, t))).collect()).unwrap_or_default();
            let revision = cl.directory()?.revision;
            let t = Instant::now();
            let ans = cl.ask(e::Command::SubmitMailAll { scope: scope.to_string(), revision, action, except })?;
            println!("{ans:?} ms={}", t.elapsed().as_millis());
            if !offline {
                for a in cl.directory()?.accounts {
                    if matches!(a.info.kind.as_str(), "google" | "imap" | "microsoft") {
                        let _ = cl.ask(e::Command::Sync(a.info.id.clone()));
                    }
                }
            }
        }
        ["mail", "act", a, thread, scope, verb, rest @ ..] => {
            let offline = rest.last() == Some(&"--offline");
            let rest = rest.strip_suffix(&["--offline"]).unwrap_or(rest);
            let action = match (*verb, rest) {
                ("read", []) => e::MailAction::Read(true),
                ("unread", []) => e::MailAction::Read(false),
                ("star", []) => e::MailAction::Star(true),
                ("unstar", []) => e::MailAction::Star(false),
                ("archive", []) => e::MailAction::Archive,
                ("trash", []) => e::MailAction::Trash,
                ("spam", []) => e::MailAction::Spam(true),
                ("not-spam", []) => e::MailAction::Spam(false),
                ("label-add" | "label-remove", [b]) => e::MailAction::Label {
                    collection: b.to_string(),
                    apply: *verb == "label-add",
                },
                ("move", [b]) => e::MailAction::Move {
                    collection: b.to_string(),
                },
                _ => return Err("invalid mail action".into()),
            };
            let revision = cl.directory()?.revision;
            println!(
                "{:?}",
                cl.ask(e::Command::SubmitMail {
                    key: e::Key::new(*a, *thread),
                    scope: scope.to_string(),
                    revision,
                    action,
                    seen: vec![],
                })?
            );
            if !offline {
                cl.ask(e::Command::Sync(a.to_string()))?;
            }
        }
        ["account", "rename", a, n] => {
            cl.ask(e::Command::RenameAccount {
                account: a.to_string(),
                name: n.to_string(),
            })?;
            println!("state=renamed");
        }
        ["account", "read-only", a] => {
            cl.ask(e::Command::DisableGoogleWrites {
                account: a.to_string(),
            })?;
            println!("state=read-only");
        }
        ["account", "authorize", name, args @ ..] => {
            let mut v = vec!["--name", *name];
            v.extend_from_slice(args);
            google::auth(cl, true, &v, None)?;
        }
        // Round 10: adopt configuration files' clients now, as the app's start does, and wait
        // up to a minute for each proving refresh.
        ["account", "adopt"] => {
            cl.ask(e::Command::AdoptClients)?;
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                let e::Answer::Directory(d) = cl.ask(e::Command::Directory)? else { return Err("invalid directory reply".into()) };
                let google: Vec<_> = d.accounts.into_iter().filter(|a| a.info.kind == "google").collect();
                if google.iter().all(|a| !a.client_adoption.as_ref().is_some_and(|c| c.trying)) || std::time::Instant::now() > end {
                    for a in google {
                        let (state, reason, tries) = match &a.client_adoption {
                            None if a.google_client.is_some() => ("done", None, 0),
                            None => ("none", None, 0),
                            Some(c) => (if c.trying { "trying" } else { "held" }, c.reason.clone(), c.tries),
                        };
                        println!("account={} client={:?} adoption={state} reason={} tries={tries}", a.info.name, a.google_client, reason.as_deref().unwrap_or("-"));
                    }
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
        // Round 11: adopt one account's client now, keychain prompts allowed (the person asked).
        ["account", "adopt-now", name] => {
            let e::Answer::Directory(d) = cl.ask(e::Command::Directory)? else { return Err("invalid directory reply".into()) };
            let a = called(&d, name)?.info.id.clone();
            match cl.ask(e::Command::AdoptClientNow { account: a }) {
                Ok(_) => println!("adoption=done"),
                Err(f) => println!("adoption=held why={f}"),
            }
        }
        // Round 10: the previous client's sign-in after a move: revoke it at Google, or keep it.
        ["account", "old-grant", name, verb @ ("revoke" | "keep")] => {
            let e::Answer::Directory(d) = cl.ask(e::Command::Directory)? else { return Err("invalid directory reply".into()) };
            let a = called(&d, name)?.info.id.clone();
            cl.ask(if *verb == "revoke" { e::Command::RevokeOldGrant { account: a } } else { e::Command::KeepOldGrant { account: a } })?;
            println!("old_grant={}", if *verb == "revoke" { "revoked" } else { "kept-at-google-forgotten-here" });
        }
        ["account", "move-client", name, args @ ..] => {
            let mut v = vec!["--name", *name, "--move"];
            v.extend_from_slice(args);
            google::auth(cl, true, &v, None)?;
        }
        ["google-client", rest @ ..] => google::clients(cl, rest)?,
        ["earlier-timing", account, thread, opts @ ..] => earlier_timing(cl, account, thread, opts)?,
        ["discover-account", address] => {
            if let e::Answer::DiscoveredAccount { discovery: d, google_clients } = cl.ask(e::Command::DiscoverAccount { address: address.to_string() })? {
                println!("provider={:?} complete={} reason={:?} fitting_clients={}", d.provider, d.complete, d.reason, google_clients.iter().map(|f| format!("{}{}", f.client.name, if f.internal { "(internal)" } else { "" })).collect::<Vec<_>>().join(","));
            }
        }
        ["account", "cancel-check", "google", args @ ..] => {
            google::auth(cl, false, args, Some(true))?;
            google::auth(cl, false, args, Some(false))?;
            println!("cancelled=2 same_name_reusable=true saved=false");
        }
        ["account", verb @ ("add" | "test"), "google", args @ ..] => {
            google::app_password_instead(cl, args)?;
            google::auth(cl, *verb == "add", args, None)?
        }
        // Round 12: a Microsoft account with the person's own app registration.
        ["account", "add", "microsoft", args @ ..] => google::microsoft(cl, args)?,
        ["show", id, "--hydrate", opts @ ..] => google::show(cl, id, opts)?,
        ["read-close-check", account, thread] => {
            let key = e::Key::new(*account, *thread);
            let revision = cl.directory()?.revision;
            let open = || e::Command::Open {
                key: key.clone(),
                view: e::ViewQuery::new(e::PresetId::Column),
                revision,
            };
            let (old, _) = cl.ask_id(open())?;
            let (new, answer) = cl.ask_id(open())?;
            let e::Answer::Opened { mut reader, .. } = answer else {
                return Err("invalid open reply".into());
            };
            if !matches!(
                cl.ask(e::Command::CloseReaderFor { open: old })?,
                e::Answer::NoChange
            ) {
                return Err("stale close accepted".into());
            }
            let end = Instant::now() + Duration::from_secs(60);
            while reader.ready < reader.total {
                if reader.ready + reader.failed >= reader.total {
                    return Err("member unavailable".into());
                }
                match cl.next(end)? {
                    Some(
                        e::Event::Notice(e::Notice::Changed { reader: true, .. })
                        | e::Event::RefreshRequired { .. },
                    ) => {
                        let e::Answer::Reader(r) = cl.ask(e::Command::Reader {
                            key: key.clone(),
                            after: None,
                        })?
                        else {
                            return Err("invalid reader reply".into());
                        };
                        reader = r;
                    }
                    Some(e::Event::Stopped) | None => return Err("new open did not finish".into()),
                    _ => (),
                }
            }
            if !matches!(
                cl.ask(e::Command::CloseReaderFor { open: new })?,
                e::Answer::Configured
            ) || !matches!(
                cl.ask(e::Command::CloseReaderFor { open: new })?,
                e::Answer::NoChange
            ) {
                return Err("close did not consume the current open".into());
            }
            println!(
                "same_key=true stale_close_ignored=true readable={} total={} matched_close=true repeated_close_ignored=true",
                reader.ready, reader.total
            );
        }
        ["preview-timing", name, opts @ ..] => {
            if !cl
                .directory()?
                .accounts
                .iter()
                .any(|a| a.info.id == *name && matches!(a.info.kind.as_str(), "imap" | "microsoft"))
            {
                return Err("expected an IMAP account id".into());
            }
            if !opts.is_empty() && opts != ["--cancel"] {
                return Err("expected --cancel or no options".into());
            }
            cl.ask(e::Command::VisibleScope {
                account: name.to_string(),
                scope: "@inboxes".into(),
            })?;
            cl.ask(e::Command::NetworkChanged(e::NetworkPath::Unmetered))?;
            if opts == ["--cancel"] {
                cl.ask(e::Command::NetworkChanged(e::NetworkPath::Metered))?;
            }
            let end = Instant::now() + Duration::from_secs(60);
            loop {
                let st = cl
                    .directory()?
                    .accounts
                    .into_iter()
                    .find(|a| a.info.id == *name)
                    .ok_or("account disappeared")?
                    .prefetch;
                if !st.active {
                    println!(
                        "path={:?} ready={} targets={} cached_snippets={} bytes={} capped={}",
                        st.path, st.ready, st.targets, st.messages, st.bytes, st.capped
                    );
                    break;
                }
                match cl.next(end)? {
                    Some(e::Event::Stopped) | None => return Err("preview lane timed out".into()),
                    _ => (),
                }
            }
        }
        ["read-timing", name, opts @ ..] => google::timed_open(cl, path, name, opts)?,
        ["probe", id, "--direct", "--expect", want] => google::probe(cl, id, want)?,
        [
            "account",
            verb @ ("add" | "test" | "test-add" | "test-discard"),
            "imap",
            args @ ..,
        ] => {
            let mut opts = std::collections::BTreeMap::new();
            let mut flags = std::collections::BTreeSet::new();
            let mut it = args.iter().copied();
            while let Some(k) = it.next() {
                match k {
                    "--fixture" | "--read-only" | "--fixture-secret-file" | "--smtp-starttls" => {
                        if !flags.insert(k) {
                            return Err("duplicate flag".into());
                        }
                    }
                    "--name" | "--host" | "--port" | "--tls" | "--user" | "--test-ca"
                    | "--address" | "--identity-name" | "--smtp" => {
                        let v = it
                            .next()
                            .filter(|v| {
                                !v.is_empty()
                                    && (k == "--name"
                                        || k == "--identity-name"
                                        || !v.starts_with("--"))
                            })
                            .ok_or("missing option")?;
                        if opts.insert(k, v).is_some() {
                            return Err("duplicate option".into());
                        }
                    }
                    _ => return Err("unknown IMAP option".into()),
                }
            }
            if !flags.contains("--read-only") {
                return Err("IMAP must be read-only".into());
            }
            let value = |k| opts.get(k).copied().ok_or("missing IMAP option");
            let name = value("--name")?;
            let file = flags.contains("--fixture-secret-file");
            let i = e::ImapInput {
                name: name.into(),
                host: value("--host")?.into(),
                user: value("--user")?.into(),
                port: value("--port")?.parse()?,
                tls: match value("--tls")? {
                    "implicit" => e::Tls::Implicit,
                    "starttls" => e::Tls::Starttls,
                    _ => return Err("invalid TLS mode".into()),
                },
                test_ca: opts
                    .get("--test-ca")
                    .map(|s| Path::new(s).canonicalize())
                    .transpose()?,
                fixture_secret_file: file,
                smtp: opts.get("--smtp").and_then(|v| v.rsplit_once(':')).and_then(|(host, port)| {
                    Some(e::SmtpServer { host: host.into(), port: port.parse().ok()?, tls: if flags.contains("--smtp-starttls") { e::Tls::Starttls } else { e::Tls::Implicit }, chosen: false })
                }),
                receive_only: false,
                password: super::imap::password()?,
            };
            let identity = if opts.contains_key("--address") || opts.contains_key("--identity-name")
            {
                Some(e::MailIdentity {
                    name: opts.get("--identity-name").copied().unwrap_or(name).into(),
                    address: value("--address")?.into(),
                })
            } else {
                None
            };
            if matches!(*verb, "test-add" | "test-discard") {
                let e::Answer::Prepared(t) = cl.ask(e::Command::PrepareImap {
                    connection: i,
                    identity,
                })?
                else {
                    return Err("invalid test reply".into());
                };
                let saved = *verb == "test-add";
                cl.ask(if saved {
                    e::Command::AddPrepared(t)
                } else {
                    e::Command::DiscardPrepared(t)
                })?;
                println!("connection=ok password_inputs=1 saved={saved}");
                return Ok(());
            }
            let input = if let Some(identity) = identity {
                e::AccountInput::ImapWithIdentity {
                    connection: i,
                    identity,
                }
            } else {
                e::AccountInput::Imap(i)
            };
            let cmd = if *verb == "add" {
                e::Command::Add(input)
            } else {
                e::Command::Test(input)
            };
            match cl.ask(cmd) {
                Ok(_) => {
                    if *verb == "add" {
                        println!(
                            "added {} read_only=true secret={}",
                            name.escape_debug(),
                            if inbox_store::Store::open(path, false)?.fixture()? {
                                "fixture-file"
                            } else {
                                "keychain"
                            }
                        );
                    } else {
                        println!("connection=ok saved=false");
                    }
                }
                Err(err) => {
                    if let Some(f) = err.downcast_ref::<e::Fault>() {
                        eprintln!("error={f:?}");
                    }
                    return Err(err);
                }
            }
        }
        ["labels", name, "--safe"] => {
            let d = cl.directory()?;
            let a = d
                .accounts
                .iter()
                .find(|c| c.info.name == *name || c.info.id == *name)
                .ok_or("unknown account")?;
            for b in d.boxes.iter().filter(|b| b.account == a.info.id) {
                println!(
                    "label={} name={:?} role={} conversations={} unread={}",
                    b.id, b.name, b.role, b.count.total, b.count.unread
                );
            }
        }
        ["account", "password", a] => {
            let dir = cl.directory()?;
            let acct = called(&dir, a)?;
            let (outgoing, prompt) = password_target(&acct.sync, acct.trouble);
            cl.ask(e::Command::SetImapPassword {
                account: acct.info.id.clone(),
                password: super::imap::password_prompt(prompt)?,
                outgoing: Some(outgoing),
            })?;
            println!("verified=true password_replaced=true");
        }
        ["account", "identity", a] => {
            let dir = cl.directory()?;
            let a = dir
                .accounts
                .iter()
                .find(|x| x.info.id == *a || x.info.name == *a)
                .ok_or("unknown account")?;
            println!(
                "display={:?} identity={:?} address={:?} last_synced_ms={:?}",
                a.info.name, a.info.owner, a.info.address, a.last_synced_ms
            );
        }
        [
            "account",
            "identity",
            a,
            "--address",
            addr,
            "--identity-name",
            name,
        ] => {
            cl.ask(e::Command::SetImapIdentity {
                account: (*a).into(),
                identity: e::MailIdentity {
                    name: (*name).into(),
                    address: (*addr).into(),
                },
            })?;
            println!("identity_saved=true");
        }
        ["account", "remove", a] => {
            cl.ask(e::Command::Remove((*a).into()))?;
            println!("removed {}", a.escape_debug());
        }
        ["sync", "--all"] | ["sync", "--all", "--measure-view"] => {
            let measure = c.contains(&"--measure-view");
            let mut samples = Vec::new();
            let mut writes = Vec::new();
            let d = cl.directory()?;
            let names = d
                .accounts
                .iter()
                .filter(|a| a.info.kind != "synthetic")
                .map(|a| a.info.id.clone())
                .collect::<Vec<_>>();
            let mut sum = e::Delta::default();
            for batch in names.chunks(4) {
                let mut ids = std::collections::BTreeSet::new();
                for a in batch {
                    ids.insert(cl.e.submit(e::Command::Sync(a.clone()))?);
                }
                let mut probe = None;
                let mut at = Instant::now();
                let mut sent = at;
                let stop = at + Duration::from_secs(1800);
                while !ids.is_empty() || probe.is_some() {
                    if measure && !ids.is_empty() && probe.is_none() && Instant::now() >= at {
                        sent = Instant::now();
                        probe = Some(
                            cl.e.submit(e::Command::View(e::ViewQuery::new(e::PresetId::Column)))?,
                        );
                        at = sent + Duration::from_millis(16);
                    }
                    let deadline = if measure && !ids.is_empty() && probe.is_none() {
                        at.min(stop)
                    } else {
                        stop
                    };
                    match cl.next(deadline)? {
                        Some(e::Event::Reply { id, result }) if Some(id) == probe => {
                            result?;
                            samples.push((sent, Instant::now()));
                            probe = None;
                        }
                        Some(e::Event::Notice(e::Notice::Account {
                            state: e::SyncState::Syncing { .. },
                            delta,
                            ..
                        })) if measure => {
                            if let Some((a, b)) = delta.last_commit {
                                writes.push((a, a + b));
                            }
                        }
                        None if measure && Instant::now() < stop => continue,
                        Some(e::Event::Reply { id, result }) if ids.remove(&id) => {
                            let e::Answer::Synced(delta) = result? else {
                                return Err("wrong sync reply".into());
                            };
                            sum.added += delta.added;
                            sum.removed += delta.removed;
                            sum.flags += delta.flags;
                            sum.pages += delta.pages;
                            sum.max_commit_us = sum.max_commit_us.max(delta.max_commit_us);
                        }
                        None => return Err("sync timed out".into()),
                        _ => (),
                    }
                }
            }
            if measure {
                let mut v = samples
                    .iter()
                    .map(|(s, e)| (*e - *s).as_secs_f64() * 1000.)
                    .collect::<Vec<_>>();
                times("full_sync_list", &mut v);
                let mut overlaps = samples
                    .iter()
                    .filter(|(s, e)| writes.iter().any(|(a, b)| *s < *b && *e > *a))
                    .map(|(s, e)| (*e - *s).as_secs_f64() * 1000.)
                    .collect::<Vec<_>>();
                times("full_sync_write_overlap", &mut overlaps);
            }
            println!(
                "accounts={} added={} removed={} flags={} pages={} max_commit_ms={:.3}",
                names.len(),
                sum.added,
                sum.removed,
                sum.flags,
                sum.pages,
                sum.max_commit_us as f64 / 1000.
            );
        }
        ["sync", a, "--once" | "--until-caught-up"] | ["sync", a, "--once", "--pages", _] => {
            let cmd = if let Some(n) = c.get(4) {
                e::Command::SyncPages {
                    account: (*a).into(),
                    max_pages: n.parse()?,
                }
            } else {
                e::Command::Sync((*a).into())
            };
            let start = Instant::now();
            let answer = if timing {
                let id = cl.e.submit(cmd)?;
                let stop = start + Duration::from_secs(1800);
                let mut visible = false;
                let mut whole = false;
                loop {
                    match cl.next(stop)? {
                        Some(e::Event::Notice(e::Notice::Account {
                            state: e::SyncState::Syncing { .. },
                            delta,
                            ..
                        })) if delta.added > 0 => {
                            if !visible {
                                visible = true;
                                println!(
                                    "first_visible_ms={:.3} first_messages={}",
                                    start.elapsed().as_secs_f64() * 1000.,
                                    delta.added
                                );
                            }
                            if !whole && delta.pages > 0 {
                                whole = true;
                                println!(
                                    "first_page_ms={:.3} page_messages={}",
                                    start.elapsed().as_secs_f64() * 1000.,
                                    delta.added
                                );
                            }
                        }
                        Some(e::Event::Reply { id: r, result }) if r == id => {
                            let ans = result?;
                            if let e::Answer::Synced(d) = &ans {
                                let seconds = start.elapsed().as_secs_f64();
                                println!(
                                    "elapsed_ms={:.3} added_per_s={:.3} max_commit_ms={:.3}",
                                    seconds * 1000.,
                                    d.added as f64 / seconds,
                                    d.max_commit_us as f64 / 1000.
                                );
                            }
                            break ans;
                        }
                        Some(e::Event::Stopped) | None => {
                            return Err("sync did not complete".into());
                        }
                        _ => {}
                    }
                }
            } else {
                match cl.ask(cmd) {
                    Ok(v) => v,
                    Err(err) => {
                        // Say whether the failure was a full disk (the engine's own flag).
                        if cl.directory().is_ok_and(|d| d.disk_full) {
                            println!("disk_full=true");
                        }
                        return Err(err);
                    }
                }
            };
            // Keep the engine running a while after the answer, for work a caught-up round
            // starts (the Gmail has:attachment scan).
            if let Some(ms) = std::env::var("INBOXCTL_LINGER_MS").ok().and_then(|v| v.parse::<u64>().ok())
            {
                std::thread::sleep(Duration::from_millis(ms.min(120_000)));
            }
            if let e::Answer::Synced(d) = answer {
                let paused = cl.directory()?.accounts.iter().find(|x| x.info.id == *a || x.info.name == *a).and_then(|x| x.inventory.paused);
                println!(
                    "account={} pages={} added={} removed={} flags_changed={} labels_changed={} complete={} paused={:?}",
                    a.escape_debug(),
                    d.pages,
                    d.added,
                    d.removed,
                    d.flags,
                    d.labels,
                    d.complete,
                    paused
                );
            }
        }
        ["directory", "--boxes", ..] => {
            // Names only with --names (test servers); real profiles print structure.
            let names = c.contains(&"--names");
            let d = cl.directory()?;
            let show = |b: &e::BoxInfo| {
                if names {
                    format!("name={:?} leaf={:?}", b.name, b.leaf)
                } else {
                    format!("name_chars={} leaf_chars={}", b.name.chars().count(), b.leaf.chars().count())
                }
            };
            for b in &d.unified {
                println!("unified scope={} role={} {} total={} unread={} backfill={:?} provider={:?} provider_unit={:?}", b.id, b.role, show(b), b.count.total, b.count.unread, b.backfill, b.provider, b.provider_unit);
            }
            for b in &d.boxes {
                println!(
                    "box account={} scope={} role={} assigned={} suggested={:?} depth={} parent={} hidden={} {} total={} unread={} backfill={:?}{} color={:?} provider={:?} provider_unit={:?}",
                    b.account,
                    if names || b.role != "custom" { b.id.clone() } else { "(label)".into() },
                    b.role,
                    b.assigned,
                    b.suggested_role,
                    b.depth,
                    b.parent.is_some(),
                    b.hidden,
                    show(b),
                    b.count.total,
                    b.count.unread,
                    b.backfill,
                    if b.refused { " refused=true" } else { "" },
                    b.color,
                    b.provider,
                    b.provider_unit
                );
            }
        }
        ["repair", account, args @ ..] => {
            // Waits for the quiet header repair to finish on an idle, unmetered engine and
            // prints its progress. Counts only.
            let limit = Duration::from_secs(opt(args, "--timeout-s").map(str::parse).transpose()?.unwrap_or(3600));
            let started = Instant::now();
            let pending = |d: &e::DirectoryPage| d.accounts.iter().find(|a| a.info.id == *account || a.info.name == *account).map(|a| a.repair.clone());
            let first = pending(&cl.directory()?).ok_or("unknown account")?;
            println!("repair start pending={} active={}", first.pending, first.active);
            let mut last = first.pending;
            let mut next_print = Instant::now();
            loop {
                let _ = cl.next(Instant::now() + Duration::from_millis(500))?;
                let s = pending(&cl.directory()?).ok_or("unknown account")?;
                if Instant::now() >= next_print || s.pending == 0 {
                    println!("t_ms={} pending={} active={}", started.elapsed().as_millis(), s.pending, s.active);
                    next_print = Instant::now() + Duration::from_secs(5);
                }
                if s.pending == 0 && !s.active {
                    let secs = started.elapsed().as_secs_f64();
                    println!("repair done messages={} seconds={secs:.1} per_second={:.2}", first.pending, first.pending as f64 / secs.max(0.001));
                    break;
                }
                if started.elapsed() > limit {
                    println!("repair timeout pending={} repaired={}", s.pending, first.pending - s.pending);
                    break;
                }
                last = s.pending;
            }
            let _ = last;
        }
        ["attachment", account, thread, message, part, args @ ..] => {
            // Fetches (or answers from the cache), optionally saves; prints progress and facts,
            // never the bytes.
            let mut sub = cl.e.subscribe_transfers();
            let key = e::Key::new(*account, *thread);
            let c = match opt(args, "--save") {
                Some(to) => e::Command::SaveAttachment { key, message: message.to_string(), part: part.to_string(), to: to.into(), overwrite: args.contains(&"--overwrite") },
                None => e::Command::Attachment { key, message: message.to_string(), part: part.to_string() },
            };
            let started = Instant::now();
            let id = cl.e.submit(c)?;
            let mut cancel_at = opt(args, "--cancel-after-ms").map(str::parse::<u64>).transpose()?.map(|ms| started + Duration::from_millis(ms));
            let end = Instant::now() + Duration::from_secs(600);
            loop {
                while let Ok(p) = sub.try_recv() {
                    if p.request == id {
                        println!("progress t_ms={} stage={:?} received={} total={:?}", started.elapsed().as_millis(), p.stage, p.received, p.total);
                    }
                }
                if cancel_at.is_some_and(|t| Instant::now() >= t) {
                    cancel_at = None;
                    cl.e.submit(e::Command::CancelAttachment { request: id })?;
                    println!("cancel sent t_ms={}", started.elapsed().as_millis());
                }
                match cl.next(Instant::now() + Duration::from_millis(50).min(end.saturating_duration_since(Instant::now())))? {
                    Some(e::Event::Reply { id: r, result }) if r == id => {
                        while let Ok(p) = sub.try_recv() {
                            if p.request == id {
                                println!("progress t_ms={} stage={:?} received={} total={:?}", started.elapsed().as_millis(), p.stage, p.received, p.total);
                            }
                        }
                        match result {
                            Ok(e::Answer::Attachment(a)) => println!(
                                "attachment name={:?} mime={} detected={:?} bytes={} cached_file={} saved_to={:?} t_ms={} path={}",
                                a.name, a.mime, a.detected, a.bytes, a.path.exists(), a.saved_to, started.elapsed().as_millis(), a.path.display()
                            ),
                            Ok(other) => println!("unexpected={other:?}"),
                            Err(f) => println!("refused={f:?} t_ms={}", started.elapsed().as_millis()),
                        }
                        break;
                    }
                    _ if Instant::now() > end => return Err("attachment timed out".into()),
                    _ => (),
                }
            }
        }
        ["search-mail", text, args @ ..] => {
            // Counts and timings; --show adds each hit's sender and subject (test mail, or into a
            // private folder for a real profile).
            let scope = opt(args, "--scope").unwrap_or("@live").to_string();
            let limit = opt(args, "--limit").map(str::parse).transpose()?.unwrap_or(30);
            let pages = opt(args, "--pages").map(str::parse::<usize>).transpose()?.unwrap_or(1);
            // Wait until existing mail is indexed, so timings measure the index, not a backlog.
            let started = Instant::now();
            loop {
                let e::Answer::SearchPage(p) = cl.ask(e::Command::SearchMail { text: "zzzzqq".into(), scope: scope.clone(), limit: 1, after: None })? else {
                    return Err("bad search reply".into());
                };
                if p.indexing == 0 || started.elapsed() > Duration::from_secs(600) {
                    println!("index ready after_ms={} backlog={}", started.elapsed().as_millis(), p.indexing);
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            // --typing: the words typed one character at a time, each prefix asked as the app asks
            // a keystroke (the first page), --reps times over; the time per keystroke. Counts only.
            if args.contains(&"--typing") {
                let reps = opt(args, "--reps").map(str::parse::<usize>).transpose()?.unwrap_or(5);
                let typed: Vec<&str> = text.char_indices().skip(1).map(|(i, _)| &text[..i]).chain([*text]).filter(|p| !p.trim().is_empty()).collect();
                let mut all = vec![];
                for _ in 0..reps {
                    for q in &typed {
                        let sent = Instant::now();
                        let e::Answer::SearchPage(_) = cl.ask(e::Command::SearchMail { text: q.to_string(), scope: scope.clone(), limit, after: None })? else {
                            return Err("bad search reply".into());
                        };
                        all.push(sent.elapsed().as_secs_f64() * 1000.);
                        // --raw: each keystroke's length typed and time, for percentiles by length.
                        if args.contains(&"--raw") {
                            println!("keystroke\t{}\t{:.3}", q.chars().count(), all[all.len() - 1]);
                        }
                    }
                }
                times("keystroke", &mut all);
                return Ok(());
            }
            let mut after = None;
            // Conversations seen across pages: a stable order repeats none.
            let mut seen = std::collections::BTreeSet::new();
            let mut returned = 0;
            for n in 0..pages {
                let sent = Instant::now();
                let e::Answer::SearchPage(p) = cl.ask(e::Command::SearchMail { text: text.to_string(), scope: scope.clone(), limit, after: after.clone() })? else {
                    return Err("bad search reply".into());
                };
                println!("page={n} ms={:.1} hits={} total={}{} next={} top={}", sent.elapsed().as_secs_f64() * 1000., p.hits.len(), p.total, if p.more { "+" } else { "" }, p.next.is_some(), p.top);
                returned += p.hits.len();
                println!(
                    "  changed={} rejected={:?} address_matches={} body_excerpts={}",
                    p.changed,
                    p.rejected.iter().map(|r| format!("{}={}", r.token, r.reason)).collect::<Vec<_>>(),
                    p.hits.iter().filter(|h| !h.matches.addresses.is_empty()).count(),
                    p.hits.iter().filter(|h| h.matches.body.is_some()).count()
                );
                seen.extend(p.hits.iter().map(|h| format!("{:?}", h.row.key)));
                // --keys: each hit's account and conversation, in the page's order (into a private
                // folder for a real profile).
                if args.contains(&"--keys") {
                    println!("ranked\t{}", p.ranked);
                    for e in &p.entities {
                        println!("entity\t{:?}\t{}\t{}\t{}", e.kind, e.address, e.conversations, e.name);
                    }
                    for h in &p.hits {
                        println!("key\t{}\t{}", h.row.key.account, h.row.key.id);
                    }
                }
                if args.contains(&"--show") {
                    for h in &p.hits {
                        println!("  {} | {} | matched subject={:?} sender={:?} preview={}", h.row.facts.sender, h.row.facts.subject, h.matches.subject, h.matches.sender, h.matches.preview.len());
                        for m in &h.matches.addresses {
                            println!("    address {} {:?}", m.address, m.ranges);
                        }
                        if let Some(b) = &h.matches.body {
                            println!("    body {:?} {:?}", b.text, b.ranges);
                        }
                    }
                }
                after = p.next;
                if after.is_none() {
                    break;
                }
                // Test servers: take in new mail between pages (mail changing under a search).
                if n == 0
                    && let Some(a) = opt(args, "--sync-between")
                {
                    cl.ask(e::Command::Sync(a.to_string()))?;
                }
            }
            println!("returned={returned} distinct={}", seen.len());
        }
        ["drafts", args @ ..] => {
            let account = args.first().filter(|a| !a.starts_with("--")).map(|a| a.to_string());
            let e::Answer::DraftRows(rows) = cl.ask(e::Command::DraftRows { account, limit: 200 })? else {
                return Err("bad drafts reply".into());
            };
            println!("drafts={} local={}", rows.len(), rows.iter().filter(|r| r.local).count());
            for r in rows {
                println!(
                    "draft account={} local={} conversation={} recipients={} subject_chars={} preview_chars={} date={}",
                    r.account,
                    r.local,
                    r.conversation.is_some(),
                    r.to.len(),
                    r.subject.chars().count(),
                    r.preview.chars().count(),
                    r.date
                );
            }
        }
        ["export", account, thread, dir, rest @ ..] => {
            let message = opt(rest, "--message").map(str::to_owned);
            let t = Instant::now();
            match cl.ask(e::Command::ExportMessages { key: e::Key::new(*account, *thread), message, dir: dir.into() })? {
                e::Answer::Files(v) => {
                    let sizes: Vec<u64> = v.iter().map(|p| std::fs::metadata(p).map_or(0, |m| m.len())).collect();
                    println!("files={} bytes={:?} ms={}", v.len(), sizes, t.elapsed().as_millis());
                    for p in v {
                        println!("file={}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                    }
                }
                _ => return Err("invalid export reply".into()),
            }
        }
        // D: the repair reported once.
        ["repair-dismiss"] => println!("{:?}", cl.ask(e::Command::DismissRepair)?),
        // E: the two-account delivery check.
        ["delivery-check", rest @ ..] if rest.contains(&"--identities") || rest.contains(&"--from") => identities::run(cl, rest)?,
        ["delivery-check", rest @ ..] if rest.contains(&"--cleanup") => {
            let names = delivery::accounts_named(rest);
            let st = inbox_store::Store::open(&cl.path, false)?;
            let ids: Vec<String> = names.iter().map(|n| delivery::account(&st, n)?.map(|x| x.id).ok_or_else(|| format!("{n} isn't an account of this profile, or several have that name").into())).collect::<Result<_>>()?;
            if ids.is_empty() {
                return Err("delivery-check ACCOUNT [OTHER] --cleanup".into());
            }
            // Round 12: a cleanup that left something exits non-zero.
            let (_, left) = delivery::cleanup(cl, &ids, false)?;
            if left > 0 {
                return Err(format!("cleanup left {left} (see above)").into());
            }
        }
        ["delivery-check", a, b, rest @ ..] => delivery::run(cl, a, b, rest.contains(&"--allow-send"))?,
        // C4: Gmail labels.
        ["label", "create", account, name] => println!("{:?}", cl.ask(e::Command::CreateLabel { account: account.to_string(), name: name.to_string() })?),
        ["label", "rename", account, label, name] => println!("{:?}", cl.ask(e::Command::RenameLabel { account: account.to_string(), label: label.to_string(), name: name.to_string() })?),
        ["label", "delete", account, label] => println!("{:?}", cl.ask(e::Command::DeleteLabel { account: account.to_string(), label: label.to_string() })?),
        ["label", "impact", account, label] => println!("{:?}", cl.ask(e::Command::LabelImpact { account: account.to_string(), label: label.to_string() })?),
        ["label", "undo", n] => println!("{:?}", cl.ask(e::Command::UndoLabel(n.parse()?))?),
        // Round 13: how an IMAP or Microsoft account's servers behave (read only; one wrong
        // sign-in each on IMAP and SMTP; nothing sent, moved or written), as key: value lines.
        ["provider-facts", account] => match cl.ask(e::Command::ProviderFacts { account: account.to_string() })? {
            e::Answer::ProviderFacts(lines) => {
                for (k, v) in lines {
                    println!("{k}: {v}");
                }
            }
            other => println!("{other:?}"),
        },
        // B1: how to add an address (recorded answers with INBOX_TEST_DISCOVERY).
        ["discover", address] => {
            let t = Instant::now();
            match cl.ask(e::Command::Discover { address: address.to_string() })? {
                e::Answer::Discovered(d) => {
                    println!("ms={} provider={:?} name={:?} sign_in={:?} source={:?} complete={} reason={:?}", t.elapsed().as_millis(), d.provider, d.provider_name, d.sign_in, d.source, d.complete, d.reason);
                    for s in &d.imap {
                        println!("  imap {}:{} {:?} user={:?}", s.host, s.port, s.security, s.username);
                    }
                    for s in &d.smtp {
                        println!("  smtp {}:{} {:?} user={:?}", s.host, s.port, s.security, s.username);
                    }
                }
                _ => return Err("bad discover reply".into()),
            }
        }
        // C15: a mailbox's row changes since a revision.
        ["changes", scope, rest @ ..] => {
            let since: u64 = opt(rest, "--since").ok_or("--since REVISION")?.parse()?;
            let limit: usize = opt(rest, "--limit").map(str::parse).transpose()?.unwrap_or(500);
            match cl.ask(e::Command::ListChanges { scope: scope.to_string(), since, limit })? {
                e::Answer::Changes(Some(f)) => {
                    println!("revision={} changes={} rows={}", f.revision, f.changes.len(), f.rows.len());
                    for r in f.rows.iter().take(5) {
                        println!("  row {}/{} unread={} starred={}", r.key.account, r.key.id, r.facts.unread, r.facts.starred);
                    }
                    for c in f.changes.iter().take(20) {
                        println!("  {:?} {}/{} date={:?} old_date={:?}", c.kind, c.key.account, c.key.id, c.date_ms, c.old_date_ms);
                    }
                }
                e::Answer::Changes(None) => println!("reload"),
                _ => return Err("bad changes reply".into()),
            }
        }
        // C3: the date bubble's months, and rows for some conversations.
        ["months", scope] => {
            let e::Answer::MonthCounts(v) = cl.ask(e::Command::MonthCounts { scope: scope.to_string() })? else { return Err("bad answer".into()) };
            for (y, m, n) in v.iter().take(24) {
                println!("{y}-{m:02} {n}");
            }
        }
        ["summaries", scope, list] => {
            let keys: Vec<e::Key> = list.split(',').filter_map(|k| k.split_once('/').map(|(a, t)| e::Key::new(a, t))).collect();
            let e::Answer::Summaries(v) = cl.ask(e::Command::Summaries { scope: scope.to_string(), keys })? else { return Err("bad answer".into()) };
            for r in v {
                println!("{}/{} unread={} starred={} messages={}", r.key.account, r.key.id, r.facts.unread, r.facts.starred, r.facts.messages);
            }
        }
        // C7: find in one conversation.
        ["find-in", account, thread, text] => {
            let e::Answer::ConversationMatches(v) = cl.ask(e::Command::FindInConversation { key: e::Key::new(*account, *thread), text: text.to_string() })? else { return Err("bad answer".into()) };
            for m in v {
                println!("{} sender={:?} text={:?} loaded={}", m.message, m.sender, m.text, m.loaded);
            }
        }
        // C6: a long conversation read whole by Reader pages, and its first ReaderTail page.
        ["reader-pages", account, thread] => {
            let key = e::Key::new(*account, *thread);
            let t = Instant::now();
            let (mut pages, mut n, mut after) = (0, 0, None);
            loop {
                let e::Answer::Reader(p) = cl.ask(e::Command::Reader { key: key.clone(), after: after.clone() })? else { return Err("bad reader".into()) };
                pages += 1;
                n += p.messages.len();
                match p.next {
                    Some(x) => after = Some(x),
                    None => break,
                }
            }
            let whole = t.elapsed().as_millis();
            let t = Instant::now();
            let e::Answer::Reader(tail) = cl.ask(e::Command::ReaderTail { key: key.clone() })? else { return Err("bad reader".into()) };
            let first = t.elapsed().as_millis();
            let t = Instant::now();
            let (mut back, mut cursor) = (tail.messages.len(), tail.earlier.clone());
            while let Some(b) = cursor {
                let e::Answer::Reader(p) = cl.ask(e::Command::ReaderEarlier { key: key.clone(), before: b })? else { return Err("bad reader".into()) };
                back += p.messages.len();
                cursor = p.earlier;
            }
            println!("total={} reader_pages={pages} messages={n} whole_ms={whole} tail_first_ms={first} tail_messages={} newest_is_last={} earlier_all={back} earlier_ms={}", tail.total, tail.messages.len(), tail.messages.last().map(|m| m.header.id.clone()) == tail.messages.last().map(|m| m.header.id.clone()), t.elapsed().as_millis());
        }
        // C13: a cold open as two round trips (Reader, then RichBody per unfolded message) and
        // as one (ReaderWithBodies); medians of --samples (default 9).
        ["reader-bodies", account, thread, rest @ ..] => {
            let n: usize = opt(rest, "--samples").map(str::parse).transpose()?.unwrap_or(9);
            let key = e::Key::new(*account, *thread);
            let (mut two, mut one) = (vec![], vec![]);
            let mut count = 0;
            for _ in 0..n {
                let t = Instant::now();
                let e::Answer::Reader(p) = cl.ask(e::Command::Reader { key: key.clone(), after: None })? else { return Err("bad reader".into()) };
                let newest = p.messages.last().map(|m| m.header.id.clone());
                for m in p.messages.iter().filter(|m| m.header.unread || Some(&m.header.id) == newest.as_ref()) {
                    cl.ask(e::Command::RichBody { key: key.clone(), message: m.header.id.clone(), passive: false })?;
                }
                two.push(t.elapsed().as_secs_f64() * 1000.0);
                let t = Instant::now();
                let e::Answer::ReaderWithBodies { bodies, .. } = cl.ask(e::Command::ReaderWithBodies { key: key.clone(), after: None, bodies: None, passive: false })? else { return Err("bad reply".into()) };
                one.push(t.elapsed().as_secs_f64() * 1000.0);
                count = bodies.len();
            }
            two.sort_by(f64::total_cmp);
            one.sort_by(f64::total_cmp);
            println!("bodies={count} two_round_trips_ms={:.2} one_read_ms={:.2}", two[two.len() / 2], one[one.len() / 2]);
        }
        // Read-only rate probe on a real Gmail account (round 4, B6). Run once, on a copy.
        ["quota-probe", account, rest @ ..] => {
            let max = opt(rest, "--max-units-per-s").map(str::parse).transpose()?.unwrap_or(400);
            let id = cl.e.submit(e::Command::QuotaProbe { account: account.to_string(), max_units_per_s: max })?;
            let end = Instant::now() + Duration::from_secs(300);
            loop {
                match cl.next(end)? {
                    Some(e::Event::Reply { id: r, result }) if r == id => {
                        match result? {
                            e::Answer::QuotaProbed(p) => {
                                println!("requests={} units={} seconds={:.1} statuses={:?}", p.requests, p.units, p.seconds, p.statuses);
                                match p.limited {
                                    Some(l) => println!("limited at_s={:.1} status={} reason={} step_units_per_s={} units_last_minute={} units_last_second={}", l.at_seconds, l.status, l.reason, l.step_rate, l.units_last_minute, l.units_last_second),
                                    None => println!("limited=none"),
                                }
                            }
                            _ => return Err("invalid probe reply".into()),
                        }
                        break;
                    }
                    None => return Err("probe timed out".into()),
                    _ => {}
                }
            }
        }
        ["directory"] => {
            let d = cl.directory()?;
            println!(
                "revision={} disk_full={} accounts={} inbox={} unread={} provider_inbox={:?} provider_starred={:?} damaged={} repaired={:?} download_anyway={} network={:?} failed_sign_in={:?}",
                d.revision,
                d.disk_full,
                d.accounts.len(),
                d.inbox.total,
                d.inbox.unread,
                d.provider_inbox,
                d.provider_starred,
                d.damaged,
                d.repaired,
                d.download_anyway,
                d.network,
                d.failed_sign_in.as_ref().map(|f| format!("{}:{}", f.kind, f.fault))
            );
            for a in d.accounts {
                println!(
                    "{} kind={} mark={} flags={:?} filing={:?} sync={:?} last_synced_ms={:?} backfill={:?} last_checked_ms={:?} repair_pending={} repair_active={} messages={} of_about={:?} paused={:?} pending={} client={:?} trouble={:?} can_send={} write_rights={:?} name={:?} adoption={} old_grant={} step={} ms_registration={:?}",
                    a.info.id,
                    a.info.kind,
                    a.info.name.chars().next().unwrap_or('?').to_uppercase(),
                    a.rights.mark,
                    a.rights.archive,
                    a.sync,
                    a.last_synced_ms,
                    a.backfill,
                    a.last_checked_ms,
                    a.repair.pending,
                    a.repair.active,
                    a.inventory.messages,
                    a.inventory.of_about,
                    a.inventory.paused,
                    a.pending_changes,
                    a.google_client,
                    a.trouble.map(|t| format!("{:?}:{}", t.kind, t.reason.unwrap_or("-"))),
                    a.rights.can_send,
                    a.write_rights,
                    a.info.name,
                    a.client_adoption.as_ref().map_or("none".to_owned(), |c| format!("{}:{}:{}", if c.trying { "trying" } else { "held" }, c.reason.as_deref().unwrap_or("-"), c.tries)),
                    a.old_grant.as_ref().map_or("none".to_owned(), |g| g.client.clone().unwrap_or_else(|| "configuration-file".into())),
                    a.step_check.as_ref().map_or("none".to_owned(), |c| if c.in_step { "in-step".to_owned() } else { format!("differs:{}", c.differences.len()) }),
                    a.microsoft_registration
                );
                if let Some(t) = a.inventory.eta {
                    println!("  eta seconds={} messages_left={} units_left={} measured={}", t.seconds, t.messages_left, t.units_left, t.measured);
                }
            }
        }
        ["view", args @ ..] | ["stack-preview", _, args @ ..] => {
            let preset = match opt(args, "--preset").unwrap_or("column") {
                "column" => e::PresetId::Column,
                "editorial" => e::PresetId::Editorial,
                "runway" => e::PresetId::Runway,
                "shelf" => e::PresetId::Shelf,
                _ => return Err("unknown preset".into()),
            };
            let mut q = e::ViewQuery::new(preset);
            q.route.scope = match opt(args, "--scope").unwrap_or("inboxes") {
                "inboxes" => e::MailScope::Inboxes,
                "starred" => e::MailScope::Starred,
                s => e::MailScope::Mailbox(e::MailboxId::new(s)),
            };
            if c[0] == "stack-preview" {
                let limit = opt(args, "--limit").unwrap_or("3").parse()?;
                let e::Answer::StackMembers { total, members } =
                    cl.ask(e::Command::StackPreview {
                        view: q,
                        stack: c[1].into(),
                        limit,
                    })?
                else {
                    return Err("bad preview reply".into());
                };
                println!("total={total} returned={}", members.len());
                for m in members {
                    println!("account={} conversation={}", m.key.account, m.key.id);
                }
                return Ok(());
            }
            let section = |k: &str| -> Result<Option<&'static str>> {
                opt(args, k)
                    .map(|id| {
                        preset
                            .spec()
                            .sections
                            .iter()
                            .find(|s| s.id == id)
                            .map(|s| s.id)
                            .ok_or_else(|| "unknown section".into())
                    })
                    .transpose()
            };
            q.route.stack = section("--stack")?;
            q.route.tab = section("--tab")?;
            if let Some(id) = section("--open-bundle")? {
                q.route.open.push(id);
            }
            q.route.all = args.contains(&"--all");
            q.route.more = args.contains(&"--more");
            q.limit = opt(args, "--page-size")
                .map(str::parse)
                .transpose()?
                .unwrap_or(64);
            // C3: a cursor to start from (a page's next, or "date:<ms>" for Go to date).
            q.after = opt(args, "--after").map(str::to_owned);
            // --check walks every page: newest first, no repeats, every conversation once,
            // with each page's latency.
            let check = args.contains(&"--check");
            let mut seen = std::collections::BTreeSet::new();
            let (mut last, mut ordered, mut threads, mut times, mut expected) = (i64::MAX, true, 0usize, vec![], 0usize);
            for _ in 0..opt(args, "--pages")
                .map(str::parse::<usize>)
                .transpose()?
                .unwrap_or(if check { usize::MAX } else { 1 })
            {
                let sent = Instant::now();
                let answer = cl.ask(e::Command::View(q.clone()))?;
                times.push(sent.elapsed().as_secs_f64() * 1000.);
                if let e::Answer::View(v) = &answer
                    && q.after.is_some()
                {
                    let first = v.rows.iter().find_map(|r| match r { e::Row::Thread(s) | e::Row::Member { row: s, .. } => Some(s.facts.date), _ => None });
                    println!("first_ordinal={} first_conversation={} of={} rows_total={} first_row_date={first:?} first_is_heading={}", v.first_ordinal, v.first_conversation, v.count.total, v.rows_total, matches!(v.rows.first(), Some(e::Row::Heading { .. })));
                }
                if check && let e::Answer::View(v) = &answer {
                    expected = v.count.total;
                    for r in &v.rows {
                        if let e::Row::Thread(s) | e::Row::Member { row: s, .. } = r {
                            threads += 1;
                            ordered &= s.facts.date <= last;
                            last = s.facts.date;
                            seen.insert(s.key.clone());
                        }
                    }
                    q.after = v.next.clone();
                    q.at_revision = Some(v.revision);
                    if q.after.is_none() {
                        break;
                    }
                    continue;
                }
                if let e::Answer::View(v) = answer {
                    println!(
                        "preset={} title={} rows={} conversations={} unread={}",
                        preset.name(),
                        v.title,
                        v.rows_total,
                        v.count.total,
                        v.count.unread
                    );
                    for s in &v.sections {
                        println!(
                            "section={} total={} unread={}",
                            s.id, s.count.total, s.count.unread
                        );
                    }
                    for r in &v.rows {
                        if args.contains(&"--rows") {
                            println!("row={}", r.key());
                        }
                        // --dump prints each row's facts, including names and text: only into a
                        // private folder for a real profile.
                        if args.contains(&"--dump")
                            && let e::Row::Thread(s) | e::Row::Member { row: s, .. } = r
                        {
                            let people = s.people.iter().map(|p| format!("{}{}{}", if p.me { "@me:" } else { "" }, if p.sender { "" } else { "to:" }, p.name)).collect::<Vec<_>>();
                            println!(
                                "dump id={:?} date={} unread={} unread_count={} messages={} starred={} attachment={} draft={} invite={} category={:?} basis={:?} sender={:?} lead={:?} participants={:?} people={:?} preview={:?} arrived_at={:?}",
                                s.key.id, s.facts.date, s.facts.unread, s.facts.unread_count, s.facts.messages, s.facts.starred, s.facts.attachment, s.facts.draft, s.facts.invite, s.facts.category, s.facts.basis, s.facts.sender, s.lead, s.participants, people, s.facts.preview, s.facts.arrived_at
                            );
                        }
                        if let e::Row::More { section, hidden } = r {
                            println!(
                                "more={section} total={} unread={}",
                                hidden.total, hidden.unread
                            );
                        }
                    }
                    q.after = v.next;
                    q.at_revision = Some(v.revision);
                    if q.after.is_none() {
                        break;
                    }
                }
            }
            if check {
                let deep = times.iter().skip(1).copied().fold(0f64, f64::max);
                println!(
                    "check pages={} threads={} unique={} expected={} newest_first={} first_page_ms={:.1} slowest_later_page_ms={:.1} last_page_ms={:.1}",
                    times.len(),
                    threads,
                    seen.len(),
                    expected,
                    ordered,
                    times.first().copied().unwrap_or(0.),
                    deep,
                    times.last().copied().unwrap_or(0.)
                );
            }
        }
        ["open", a, t] | ["open", a, t, "--preset", "editorial"] => {
            let editorial = c.len() > 3;
            let mut q = e::ViewQuery::new(if editorial {
                e::PresetId::Editorial
            } else {
                e::PresetId::Column
            });
            let e::Answer::View(before) = cl.ask(e::Command::View(q.clone()))? else {
                return Err("missing view".into());
            };
            if let e::Answer::Opened { reader, undo } = cl.ask(e::Command::Open {
                key: e::Key::new(*a, *t),
                view: q.clone(),
                revision: before.revision,
            })? {
                println!(
                    "opened={} members={} local_mark_read={}",
                    reader.key.id,
                    reader.total,
                    undo.is_some()
                );
            }
            if editorial {
                for epoch in [0, 1] {
                    q.epoch = epoch;
                    if let e::Answer::View(v) = cl.ask(e::Command::View(q.clone()))?
                        && let Some(sec) = v.sections.iter().find(|s| s.id == "new")
                    {
                        println!(
                            "epoch={epoch} new_section={} unread={}",
                            sec.count.total, sec.count.unread
                        );
                    }
                }
            }
        }
        ["reader", a, c] | ["reader", a, c, "--hydrate" | "--preview"] => {
            let k = e::Key::new(*a, *c);
            let get = || e::Command::Reader {
                key: k.clone(),
                after: None,
            };
            let mut failure = None;
            if let e::Answer::Reader(r) = cl.ask(get())? {
                if c_args_preview {
                    for m in r.messages {
                        println!("preview={:?}", m.header.preview);
                    }
                    return Ok(());
                }
                for m in r.messages {
                    println!(
                        "message={} problem={:?} cut={:?} state={:?} text={:?} size_estimate={:?} unread={} starred={} boxes={:?} preview_chars={}",
                        m.header.id,
                        m.header.problem,
                        m.text_cut,
                        m.content,
                        m.text,
                        m.header.size_estimate,
                        m.header.unread,
                        m.header.starred,
                        m.header.mailboxes,
                        m.header.preview.chars().count()
                    );
                    println!("  images_allowed={} automated={:?}", m.header.images_allowed, m.header.automated);
                    if let Some(u) = &m.header.unsubscribe {
                        println!("  unsubscribe {u:?}");
                    }
                    for p in &m.header.attachments {
                        println!(
                            "part id={} name={:?} original={:?} mime={} size={} estimated={} too_large={} inline={} cached={} detected={:?}",
                            p.id, p.name, p.original_name, p.mime, p.size, p.size_estimated, p.too_large, p.inline, p.cached, p.detected
                        );
                        if let Some(c) = &p.calendar {
                            // (facts of a fetched calendar file)
                            println!("  calendar {c:?}");
                        }
                        if let Some(m) = &p.message {
                            println!("  message {m:?}");
                        }
                    }
                    if !matches!(m.content, e::ContentState::Loaded) && hydrate_requested {
                        let msg = m.header.id;
                        let hid = cl.e.submit(e::Command::Hydrate {
                            key: k.clone(),
                            message: msg.clone(),
                        })?;
                        let mut rid = None;
                        let mut h = false;
                        let mut r = false;
                        while !h || !r {
                            match cl.next(Instant::now() + Duration::from_secs(60))? {
                                Some(e::Event::Reply { id, result }) if id == hid => {
                                    if let Err(f) = result {
                                        failure = Some(f);
                                    }
                                    h = true;
                                    if rid.is_none() {
                                        rid = Some(cl.e.submit(get())?);
                                    }
                                }
                                Some(e::Event::Notice(e::Notice::Changed {
                                    reader: true,
                                    threads,
                                    ..
                                })) if rid.is_none() && threads.contains(&k) => {
                                    rid = Some(cl.e.submit(get())?);
                                }
                                Some(e::Event::Reply { id, result }) if Some(id) == rid => {
                                    if let e::Answer::Reader(page) = result?
                                        && let Some(m) =
                                            page.messages.iter().find(|m| m.header.id == msg)
                                    {
                                        println!("message={msg} state={:?}", m.content);
                                    }
                                    r = true;
                                }
                                None => return Err("hydration timed out".into()),
                                _ => (),
                            }
                        }
                    }
                }
            }
            if let e::Answer::Reader(r) = cl.ask(get())? {
                for m in r.messages {
                    println!(
                        "message={} state={:?} text={} attachments={}",
                        m.header.id,
                        m.content,
                        m.header.text.unwrap_or_default().trim_end(),
                        m.header.attachments.len()
                    );
                }
            }
            if let Some(f) = failure {
                return Err(f.into());
            }
        }
        ["action", a, c, v] => {
            let rev = cl.directory()?.revision;
            let edit = match *v {
                "read" => e::Edit::Read(true),
                "unread" => e::Edit::Read(false),
                "star" => e::Edit::Star(true),
                "unstar" => e::Edit::Star(false),
                "archive" => e::Edit::Archive,
                "delete" => e::Edit::Trash,
                _ => return Err("invalid action".into()),
            };
            if let e::Answer::Action(id) = cl.ask(e::Command::Act {
                target: if *a == "--stack" {
                    let spec = e::PresetId::Column
                        .spec()
                        .sections
                        .iter()
                        .find(|s| s.id == *c)
                        .ok_or("unknown stack")?;
                    e::Target::Stack(spec.id)
                } else {
                    e::Target::Thread(e::Key::new(*a, *c))
                },
                view: e::ViewQuery::new(e::PresetId::Column),
                revision: rev,
                edit,
                seen: vec![],
            })? {
                println!("local_action={id}");
            }
        }
        ["undo-local", n] => {
            cl.ask(e::Command::Undo(n.parse()?))?;
            println!("undone={n}");
        }
        ["watch", args @ ..] => watch(cl, args)?,
        ["unsubscribe", account, thread, message, how] => {
            let how = match *how {
                "one-click" => e::UnsubscribeHow::OneClick,
                "mail" => e::UnsubscribeHow::Mail,
                "agent" => e::UnsubscribeHow::Agent,
                _ => return Err("unsubscribe ACCOUNT THREAD MESSAGE one-click|mail|agent".into()),
            };
            let r = cl.ask(e::Command::Unsubscribe { key: e::Key::new(*account, *thread), message: message.to_string(), how });
            match r {
                Ok(e::Answer::Submission(o)) => println!("unsubscribe=mail action_id={} state={} waiting={:?}", o.id, o.state, o.waiting.map(|w| w.reason)),
                Ok(other) => println!("unsubscribe={other:?}"),
                Err(err) => println!("unsubscribe refused={err:?}"),
            }
        }
        // Cleanup's groups, the most first, and how long the store took.
        ["senders"] => {
            let started = std::time::Instant::now();
            match cl.ask(e::Command::SenderGroups)? {
                e::Answer::SenderGroups(groups) => {
                    for g in &groups {
                        println!("{} {} conversations={} unread={} unsubscribe={} name={:?}", g.account, g.sender, g.conversations.len(), g.unread, g.unsubscribe.is_some(), g.name);
                    }
                    println!("groups={} ms={}", groups.len(), started.elapsed().as_millis());
                }
                other => println!("senders={other:?}"),
            }
        }
        // The screener: on or off, and what it holds.
        ["screener", on] => {
            let on = match *on {
                "on" => true,
                "off" => false,
                _ => return Err("screener on|off".into()),
            };
            cl.ask(e::Command::Screener { on })?;
            println!("screener={}", if on { "on" } else { "off" });
        }
        ["screened"] => match cl.ask(e::Command::ScreenedSenders)? {
            e::Answer::Screened { on, senders } => {
                for g in &senders {
                    println!("{} {} conversations={} name={:?}", g.account, g.sender, g.conversations.len(), g.name);
                }
                println!("screener={} senders={}", if on { "on" } else { "off" }, senders.len());
            }
            other => println!("screened={other:?}"),
        },
        ["sender", account, sender, choice] => {
            let choice = match *choice {
                "keep" => Some(e::SenderChoiceKind::Keep),
                "yes" => Some(e::SenderChoiceKind::Yes),
                "no" => Some(e::SenderChoiceKind::No),
                "important" => Some(e::SenderChoiceKind::Important),
                "feed" => Some(e::SenderChoiceKind::Feed),
                "other" => Some(e::SenderChoiceKind::Other),
                "none" => None,
                _ => return Err("sender ACCOUNT ADDRESS keep|yes|no|important|feed|other|none".into()),
            };
            cl.ask(e::Command::SenderChoice { account: account.to_string(), sender: sender.to_string(), choice })?;
            println!("sender={sender} choice={choice:?}");
        }
        ["images", rest @ ..] => {
            let c = match rest {
                ["list"] => e::Command::ImageSenders,
                ["allow", s, more @ ..] => e::Command::AllowImages { sender: s.to_string(), account: opt(more, "--account").map(str::to_owned), added_ms: opt(more, "--added-ms").map(str::parse).transpose()? },
                ["forbid", s] => e::Command::ForbidImages(s.to_string()),
                _ => return Err("images list | allow SENDER [--account A] [--added-ms N] | forbid SENDER".into()),
            };
            if let e::Answer::ImageSenders(v) = cl.ask(c)? {
                println!("senders={}", v.len());
                for s in v {
                    println!("  {} account={:?} added_ms={}", s.sender, s.account, s.added_ms);
                }
            }
        }
        ["new-mail", args @ ..] => {
            // Test mail only: prints senders and subjects.
            let after = opt(args, "--after").map(str::parse).transpose()?.unwrap_or(0);
            if let e::Answer::Arrivals(p) = cl.ask(e::Command::NewMail { after, limit: 100, for_notification: false })? {
                println!("arrivals={} last={}", p.items.len(), p.last);
                for a in p.items {
                    println!("  seq={} from={:?} subject={:?}", a.seq, a.from, a.subject);
                }
            }
        }
        _ => return Err(super::USAGE.into()),
    }
    Ok(())
}
fn watch(cl: &mut Client, args: &[&str]) -> Result<()> {
    let filter = opt(args, "--events").unwrap_or("projection,account");
    let mut outgoing = cl.e.subscribe_outgoing();
    let initial = cl.directory()?;
    println!(
        "watch ready revision={} accounts={} command_capacity={} event_capacity={}",
        initial.revision,
        initial.accounts.len(),
        e::MAX_REQUESTS,
        e::NOTICE_CAPACITY
    );
    std::io::stdout().flush()?;
    let stall = ms(args, "--stall-ms", 0)?;
    if !stall.is_zero() {
        let mut ids = vec![];
        for _ in 0..e::MAX_REQUESTS {
            ids.push(cl.e.submit(e::Command::Directory)?);
        }
        let full = cl.e.submit(e::Command::Directory).err();
        println!("undrained_replies={} next={full:?}", ids.len());
        std::thread::sleep(stall); // Deliberately simulates a suspended client, never used by the engine.
    }
    // A window of the app is active (shorter checks), as the desktop app says on activation.
    if args.contains(&"--foreground") {
        cl.ask(e::Command::SetForeground(true))?;
    }
    let started = Instant::now();
    let end = Instant::now() + ms(args, "--duration-ms", 86400000)?;
    // Test hook: "Check for New Mail" at a given time.
    let mut check_at = opt(args, "--check-now-at-ms").map(str::parse::<u64>).transpose()?.map(|v| started + Duration::from_millis(v));
    let mut trouble_at: Vec<Instant> = opt(args, "--trouble-at-ms").unwrap_or("").split(',').filter(|v| !v.is_empty()).map(|v| v.parse::<u64>().map(|v| started + Duration::from_millis(v))).collect::<std::result::Result<_, _>>()?;
    // Test hook: the backfill estimate every N ms (as the app's directory reads would see it).
    let eta_every = opt(args, "--eta-every-ms").map(str::parse::<u64>).transpose()?.map(Duration::from_millis);
    let mut eta_next = started;
    // Test hook: the window goes to the background at a given time.
    let mut background_at = opt(args, "--background-at-ms").map(str::parse::<u64>).transpose()?.map(|v| started + Duration::from_millis(v));
    while Instant::now() < end {
        if background_at.is_some_and(|t| Instant::now() >= t) {
            background_at = None;
            println!("t_ms={} background={:?}", started.elapsed().as_millis(), cl.ask(e::Command::SetForeground(false))?);
        }
        if let Some(every) = eta_every
            && Instant::now() >= eta_next
        {
            eta_next = Instant::now() + every;
            for a in cl.directory()?.accounts {
                println!("t_ms={} eta account={} messages={} of_about={:?} {:?} paused={:?}", started.elapsed().as_millis(), a.info.id, a.inventory.messages, a.inventory.of_about, a.inventory.eta.map(|t| (t.seconds, t.messages_left, t.units_left, t.measured)), a.inventory.paused);
            }
        }
        if check_at.is_some_and(|t| Instant::now() >= t) {
            check_at = None;
            println!("t_ms={} check_now={:?}", started.elapsed().as_millis(), cl.ask(e::Command::CheckNow(None))?);
        }
        if trouble_at.first().is_some_and(|t| Instant::now() >= *t) {
            trouble_at.remove(0);
            for a in cl.directory()?.accounts {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
                println!(
                    "t_ms={} trouble account={} {:?} next_in_ms={:?}",
                    started.elapsed().as_millis(),
                    a.info.id,
                    a.trouble,
                    a.trouble.and_then(|t| t.next_attempt_ms).map(|n| n - now)
                );
            }
        }
        let ev = cl.e.try_event();
        while let Ok(v) = outgoing.try_recv() {
            if filter.contains("outgoing") {
                println!(
                    "outgoing_id={} account={} state={} filing={}",
                    v.id, v.account, v.state, v.filing
                )
            }
        }
        if ev.is_none() {
            match cl
                .w
                .recv_timeout(end.saturating_duration_since(Instant::now()).min(Duration::from_millis(200)))
            {
                Ok(()) => continue,
                Err(_) if Instant::now() < end => continue,
                Err(_) => break,
            }
        }
        match ev {
            Some(e::Event::Notice(e::Notice::Account {
                account,
                state,
                delta,
            })) if filter.contains("account") => println!(
                "t_ms={} account={account} state={state:?} pages={} added={} removed={} flags={} labels={}",
                started.elapsed().as_millis(), delta.pages, delta.added, delta.removed, delta.flags, delta.labels
            ),
            Some(e::Event::Notice(e::Notice::Changed {
                revision,
                accounts,
                threads,
                directory,
                list,
                reader,
                whole_account,
            })) if filter.contains("projection") => println!(
                "projection rev={revision} accounts={} threads={} directory={directory} list={list} reader={reader} broad={whole_account}",
                accounts.join(","),
                threads.len()
            ),
            Some(e::Event::RefreshRequired { missed }) => {
                let d = cl.directory()?;
                if let e::Answer::View(v) =
                    cl.ask(e::Command::View(e::ViewQuery::new(e::PresetId::Column)))?
                {
                    println!(
                        "recovered missed={missed} revision={} accounts={} conversations={}",
                        v.revision,
                        d.accounts.len(),
                        v.count.total
                    );
                }
            }
            Some(e::Event::Stopped) | None => break,
            _ => (),
        }
        std::io::stdout().flush()?;
    }
    Ok(())
}

/// Launch to first answerable list, then (with --idle-s N) memory, CPU time and the WAL size
/// after N seconds of an idle long-lived engine with automatic sync on. Counts only.
/// As the app runs (automatic sync), each second: an account's messages, of about, the
/// backfill estimate and whether it is paused; at --unmetered-at S the path turns unmetered
/// (NetworkChanged), as when the Mac leaves a phone's hotspot.
fn eta_follow(cl: &mut Client, c: &[&str], started: Instant) -> Result<()> {
    let account = c.get(1).ok_or("eta-follow ACCOUNT [--secs N] [--unmetered-at S]")?;
    let secs: u64 = opt(c, "--secs").map(str::parse).transpose()?.unwrap_or(60);
    let at: Option<u64> = opt(c, "--unmetered-at").map(str::parse).transpose()?;
    let mut switched = false;
    while started.elapsed().as_secs() < secs {
        let t = started.elapsed().as_secs();
        if at.is_some_and(|s| t >= s) && !switched {
            cl.ask(e::Command::NetworkChanged(e::NetworkPath::Unmetered))?;
            switched = true;
            println!("t={t} path=unmetered");
        }
        if let Ok(e::Answer::Directory(d)) = cl.ask(e::Command::Directory)
            && let Some(a) = d.accounts.iter().find(|x| x.info.id == *account || x.info.name == *account)
        {
            println!("t={t} messages={} of_about={:?} eta_s={:?} measured={:?} paused={:?}", a.inventory.messages, a.inventory.of_about, a.inventory.eta.map(|e| e.seconds), a.inventory.eta.map(|e| e.measured), a.inventory.paused);
        }
        let _ = cl.next(Instant::now() + Duration::from_secs(1))?;
        while started.elapsed().as_secs() == t {
            let _ = cl.next(Instant::now() + Duration::from_millis(200))?;
        }
    }
    Ok(())
}
/// The app's first reads at launch: the directory, the Column list of the first account's
/// Inbox, its first conversation; then for --watch-s seconds, the directory again after every
/// notice. One line each: when, whether the directory says repairing, accounts, the repair
/// report, and what each read gave.
fn app_launch(cl: &mut Client, c: &[&str], started: Instant) -> Result<()> {
    let ms = || started.elapsed().as_millis();
    // Round 11: --subscribe-after-ms N subscribes late, as an app whose window comes up after
    // the engine started can.
    if let Some(n) = opt(c, "--subscribe-after-ms").map(str::parse::<u64>).transpose()? {
        std::thread::sleep(Duration::from_millis(n));
        println!("t={} subscribing", ms());
    }
    // Repairs as the engine says them (Repairing, then Repaired or Refused).
    let mut repairs = cl.early_repairs.take().unwrap_or_else(|| cl.e.subscribe_repair());
    let said = |r: e::RepairProgress| match r {
        e::RepairProgress::Repairing => "repair=repairing".to_string(),
        e::RepairProgress::Repaired(r) => format!("repair=repaired kind={} tables={} precious_lost={}", r.kind, r.tables.len(), r.precious_lost),
        e::RepairProgress::Refused { kind } => format!("repair=refused kind={kind}"),
    };
    let dir_line = |cl: &mut Client| -> String {
        match cl.ask(e::Command::Directory) {
            Ok(e::Answer::Directory(d)) => format!("directory failed_sign_in={} repairing={} damaged={} accounts={} conversations={} repaired={}", d.failed_sign_in.as_ref().map_or("none".into(), |f| format!("{}:{}", f.kind, f.fault)), d.repairing, d.damaged, d.accounts.len(), d.inbox.total, d.repaired.as_ref().map_or("None".into(), |r| format!("{}:{}:precious_lost={}:resync={}", r.kind, r.tables.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join("+"), r.precious_lost, r.resync))),
            Ok(_) => "directory ?".into(),
            Err(f) => format!("directory error={f:?}"),
        }
    };
    let line = dir_line(cl);
    println!("t={} {line}", ms());
    let first = match cl.ask(e::Command::Directory) { Ok(e::Answer::Directory(d)) => d.boxes.iter().find(|b| b.role == "inbox").map(|b| b.id.clone()), _ => None };
    let mut q = e::ViewQuery::new(e::PresetId::Column);
    if let Some(s) = &first {
        q.route.scope = e::MailScope::Mailbox(e::MailboxId::new(s));
    }
    let thread = match cl.ask(e::Command::View(q)) {
        Ok(e::Answer::View(v)) => {
            println!("t={} view rows={} conversations={}", ms(), v.rows.len(), v.count.total);
            v.rows.iter().find_map(|r| if let e::Row::Thread(t) = r { Some(t.key.clone()) } else { None })
        }
        Ok(_) => None,
        Err(f) => {
            println!("t={} view error={f:?}", ms());
            None
        }
    };
    if let Some(k) = thread {
        match cl.ask(e::Command::Reader { key: k, after: None }) {
            Ok(e::Answer::Reader(p)) => println!("t={} reader messages={}", ms(), p.messages.len()),
            Ok(_) => {}
            Err(f) => println!("t={} reader error={f:?}", ms()),
        }
    }
    let watch: u64 = opt(c, "--watch-s").map(str::parse).transpose()?.unwrap_or(5);
    let end = Instant::now() + Duration::from_secs(watch);
    while Instant::now() < end {
        // Round 11: in slices of 100 ms, so a repair's messages are printed when they come.
        let ev = cl.next(end.min(Instant::now() + Duration::from_millis(100)));
        while let Ok(r) = repairs.try_recv() {
            println!("t={} {}", ms(), said(r));
        }
        match ev {
            Ok(Some(e::Event::Notice(e::Notice::Changed { directory: true, .. }))) => println!("t={} notice {}", ms(), dir_line(cl)),
            Ok(Some(e::Event::StartupFailed(f))) => {
                println!("t={} stopped fault={f:?}", ms());
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    while let Ok(r) = repairs.try_recv() {
        println!("t={} {}", ms(), said(r));
    }
    println!("t={} end {}", ms(), dir_line(cl));
    Ok(())
}
fn launch(cl: &mut Client, c: &[&str], started: Instant, path: &Path) -> Result<()> {
    let ready_ms = started.elapsed().as_secs_f64() * 1000.;
    let dir = cl.directory()?;
    let directory_ms = started.elapsed().as_secs_f64() * 1000.;
    let q = e::ViewQuery::new(e::PresetId::Column);
    let e::Answer::View(v) = cl.ask(e::Command::View(q.clone()))? else {
        return Err("missing view".into());
    };
    let view_ms = started.elapsed().as_secs_f64() * 1000.;
    println!(
        "launch ready_ms={ready_ms:.1} directory_ms={directory_ms:.1} first_list_ms={view_ms:.1} rows={} accounts={} rss_kib={}",
        v.rows.len(),
        dir.accounts.len(),
        rss()?
    );
    let Some(idle) = opt(c, "--idle-s").map(str::parse::<u64>).transpose()? else {
        return Ok(());
    };
    let cpu = || -> Result<String> {
        let out = std::process::Command::new("ps").args(["-o", "time=", "-p", &std::process::id().to_string()]).output()?;
        Ok(std::str::from_utf8(&out.stdout)?.trim().to_string())
    };
    let wal = || std::fs::metadata(path.join("inbox.sqlite-wal")).map(|m| m.len()).unwrap_or(0);
    let start_cpu = cpu()?;
    let end = Instant::now() + Duration::from_secs(idle);
    let mut events = 0usize;
    let mut peak = rss()?;
    let mut next_sample = Instant::now();
    while Instant::now() < end {
        if cl.next(end.min(Instant::now() + Duration::from_secs(5)))?.is_some() {
            events += 1;
        }
        if Instant::now() >= next_sample {
            peak = peak.max(rss()?);
            next_sample = Instant::now() + Duration::from_secs(5);
        }
    }
    let sent = Instant::now();
    cl.ask(e::Command::View(q))?;
    println!(
        "idle seconds={idle} rss_kib={} peak_rss_kib={peak} cpu_before={start_cpu} cpu_after={} events={events} wal_bytes={} list_ms={:.1}",
        rss()?,
        cpu()?,
        wal(),
        sent.elapsed().as_secs_f64() * 1000.
    );
    Ok(())
}
#[cfg(target_os = "macos")]
fn rss() -> Result<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()?;
    Ok(std::str::from_utf8(&out.stdout)?.trim().parse()?)
}
#[cfg(not(target_os = "macos"))]
fn rss() -> Result<u64> {
    inbox_platform::process_rss_kib().ok_or_else(|| "could not read process RSS".into())
}
fn times(label: &str, t: &mut [f64]) {
    t.sort_by(f64::total_cmp);
    if !t.is_empty() {
        println!(
            "{label} n={} p50_ms={:.3} p95_ms={:.3} max_ms={:.3}",
            t.len(),
            t[t.len() / 2],
            t[(t.len() * 95).div_ceil(100) - 1],
            t[t.len() - 1]
        );
    }
}
/// Timings on a large profile, offline, in one process: open, list paging, readers, search,
/// archive and undo, size and memory. Counts and milliseconds only.
fn scale_measure(cl: &mut Client, args: &[&str], started: Instant) -> Result<()> {
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.;
    let t = Instant::now();
    let d = cl.directory()?;
    println!("open_to_directory_ms={:.1} directory_ms={:.1} boxes={} rss_kib={}", started.elapsed().as_secs_f64() * 1000., ms(t), d.boxes.len(), rss()?);
    let page = |cl: &mut Client, scope: &str, size: usize, after: Option<String>| -> Result<(e::ListPage, f64)> {
        let mut q = e::ViewQuery::new(e::PresetId::Column);
        q.route.scope = e::MailScope::Mailbox(e::MailboxId::new(scope));
        q.limit = size;
        q.after = after;
        let t = Instant::now();
        match cl.ask(e::Command::View(q))? {
            e::Answer::View(v) => Ok((v, t.elapsed().as_secs_f64() * 1000.)),
            _ => Err("bad view".into()),
        }
    };
    let label = d.boxes.iter().filter(|b| b.role == "custom").max_by_key(|b| b.count.total).map(|b| b.id.clone()).unwrap_or_default();
    for scope in ["@inboxes", "@live", label.as_str()] {
        let (first, t0) = page(cl, scope, 50, None)?;
        let mut times = vec![];
        let mut next = first.next.clone();
        let mut rows = first.rows.len();
        let walk = opt(args, "--pages").map(str::parse::<usize>).transpose()?.unwrap_or(40);
        while let Some(n) = next.take() {
            if times.len() >= walk {
                break;
            }
            let (p, t) = page(cl, scope, 50, Some(n))?;
            rows += p.rows.len();
            times.push(t);
            next = p.next;
        }
        times.sort_by(f64::total_cmp);
        println!(
            "list scope={} total={} first_page_ms={t0:.1} later_pages={} p50_ms={:.1} max_ms={:.1} rows_walked={rows}",
            if scope == label { "(largest label)" } else { scope },
            first.rows_total,
            times.len(),
            times.get(times.len() / 2).copied().unwrap_or(0.),
            times.last().copied().unwrap_or(0.)
        );
    }
    // Readers: the newest conversation and the longest one.
    let (live, _) = page(cl, "@live", 50, None)?;
    let newest = live.rows.iter().find_map(|r| match r { e::Row::Thread(t) => Some(t.key.clone()), _ => None }).ok_or("no rows")?;
    let longest = opt(args, "--long").map(|t| e::Key::new("scale", t));
    for (name, key) in [("newest", Some(newest.clone())), ("longest", longest)] {
        let Some(key) = key else { continue };
        let mut times = vec![];
        let mut n = 0;
        for _ in 0..10 {
            let t = Instant::now();
            if let e::Answer::Reader(r) = cl.ask(e::Command::Reader { key: key.clone(), after: None })? {
                n = r.total;
            }
            times.push(ms(t));
        }
        times.sort_by(f64::total_cmp);
        println!("reader {name} messages={n} p50_ms={:.1} max_ms={:.1}", times[5], times[9]);
    }
    // Search: first page, then the twentieth page of 50.
    for q in ["project", "taxes review", "from:p7@people7.test", "is:unread project", "東京"] {
        let t = Instant::now();
        let e::Answer::SearchPage(p) = cl.ask(e::Command::SearchMail { text: q.into(), scope: "@live".into(), limit: 50, after: None })? else { return Err("bad search".into()) };
        let first = ms(t);
        let mut next = p.next.clone();
        let mut deep = 0.;
        let mut pages = 1;
        while let Some(n) = next.take() {
            if pages >= 20 {
                break;
            }
            let t = Instant::now();
            let e::Answer::SearchPage(pp) = cl.ask(e::Command::SearchMail { text: q.into(), scope: "@live".into(), limit: 50, after: Some(n) })? else { return Err("bad search".into()) };
            deep = ms(t);
            next = pp.next;
            pages += 1;
        }
        println!("search {q:?} total={}{} first_page_ms={first:.1} page_{pages}_ms={deep:.1} indexing={}", p.total, if p.more { "+" } else { "" }, p.indexing);
    }
    // Archive and undo (queued, offline) of a conversation in the inbox.
    let (inbox, _) = page(cl, "@inboxes", 50, None)?;
    let target = inbox.rows.iter().find_map(|r| match r { e::Row::Thread(t) => Some(t.key.clone()), _ => None }).ok_or("no inbox rows")?;
    let rev = cl.directory()?.revision;
    let t = Instant::now();
    let op = match cl.ask(e::Command::SubmitMail { key: target, scope: "@inboxes".into(), revision: rev, action: e::MailAction::Archive, seen: vec![] })? {
        e::Answer::Action(op) => op,
        other => return Err(format!("archive: {other:?}").into()),
    };
    let archive = ms(t);
    let t = Instant::now();
    cl.ask(e::Command::UndoMail(op))?;
    println!("archive_ms={archive:.1} undo_ms={:.1} rss_kib={}", ms(t), rss()?);
    Ok(())
}
fn perf(cl: &mut Client, args: &[&str], started: Instant) -> Result<()> {
    let preset = match opt(args, "--preset").unwrap_or("column") {
        "column" => e::PresetId::Column,
        "runway" => e::PresetId::Runway,
        "editorial" => e::PresetId::Editorial,
        "shelf" => e::PresetId::Shelf,
        _ => return Err("invalid preset".into()),
    };
    let query = || e::Command::View(e::ViewQuery::new(preset));
    let e::Answer::View(v) = cl.ask(query())? else {
        return Err("missing first page".into());
    };
    println!(
        "start_to_list_ms={:.3} conversations={} rows={}",
        started.elapsed().as_secs_f64() * 1000.,
        v.count.total,
        v.rows.len()
    );
    let key = v
        .rows
        .iter()
        .find_map(|r| match r {
            e::Row::Thread(t) => Some(t.key.clone()),
            _ => None,
        })
        .ok_or("no visible conversation")?;
    let reader = || e::Command::Reader {
        key: key.clone(),
        after: None,
    };
    if let e::Answer::Reader(r) = cl.ask(reader())? {
        for m in r.messages {
            if m.content != e::ContentState::Loaded {
                cl.ask(e::Command::Hydrate {
                    key: key.clone(),
                    message: m.header.id,
                })?;
            }
        }
    }
    let mut lists = vec![];
    let mut readers = vec![];
    for _ in 0..opt(args, "--samples")
        .map(str::parse::<usize>)
        .transpose()?
        .unwrap_or(20)
        .clamp(1, 100)
    {
        let t = Instant::now();
        cl.ask(query())?;
        lists.push(t.elapsed().as_secs_f64() * 1000.);
        let t = Instant::now();
        cl.ask(reader())?;
        readers.push(t.elapsed().as_secs_f64() * 1000.);
    }
    times("list", &mut lists);
    times("cached_reader", &mut readers);
    println!("idle_rss_kib={}", rss()?);
    if let Some(a) = opt(args, "--sync") {
        let sid = cl.e.submit(e::Command::Sync(a.into()))?;
        let mut qid = None;
        let mut seen_page = false;
        let mut done = false;
        let mut samples = vec![];
        let mut writes = vec![];
        let mut requests = vec![];
        let mut peak = rss()?;
        let mut sample_at = Instant::now();
        let mut sent = Instant::now();
        while !done || qid.is_some() {
            if !done && seen_page && qid.is_none() {
                sent = Instant::now();
                qid = Some(cl.e.submit(query())?);
            }
            if sample_at.elapsed() > Duration::from_millis(200) {
                peak = peak.max(rss()?);
                sample_at = Instant::now();
            }
            match cl.next(Instant::now() + Duration::from_secs(120))? {
                Some(e::Event::Notice(e::Notice::Account {
                    state: e::SyncState::Syncing { pages },
                    delta,
                    ..
                })) if pages > 0 => {
                    seen_page = true;
                    if let Some((start, dt)) = delta.last_commit {
                        writes.push((start, start + dt));
                    }
                }
                Some(e::Event::Reply { id, result }) if id == sid => {
                    let e::Answer::Synced(d) = result? else {
                        return Err("bad sync result".into());
                    };
                    done = true;
                    println!(
                        "sync added={} removed={} flags={} pages={} max_commit_ms={:.3}",
                        d.added,
                        d.removed,
                        d.flags,
                        d.pages,
                        d.max_commit_us as f64 / 1000.
                    );
                }
                Some(e::Event::Reply { id, result }) if Some(id) == qid => {
                    result?;
                    let end = Instant::now();
                    requests.push((sent, end));
                    samples.push((end - sent).as_secs_f64() * 1000.);
                    qid = None;
                }
                None => return Err("sync measurement timed out".into()),
                _ => (),
            }
        }
        times("list_during_sync", &mut samples);
        let mut overlap = requests
            .iter()
            .filter(|(s, e)| writes.iter().any(|(a, b)| *s < *b && *e > *a))
            .map(|(s, e)| (*e - *s).as_secs_f64() * 1000.)
            .collect::<Vec<_>>();
        times("list_overlapping_write", &mut overlap);
        println!("sync_rss_kib_sampled={}", peak.max(rss()?));
    }
    Ok(())
}

/// earlier-timing ACCOUNT THREAD [--count N] [--during-backfill]: what the reader does for a long
/// conversation's earlier messages (ReaderTail, ReaderEarlier, then a Hydrate for each), timed,
/// optionally while the account's own download runs (round 9, item 4).
fn earlier_timing(cl: &mut Client, account: &str, thread: &str, opts: &[&str]) -> Result<()> {
    let directory = cl.directory()?;
    let id = called(&directory, account)?.info.id.clone();
    let count: usize = opt(opts, "--count").map(str::parse).transpose()?.unwrap_or(20);
    let end = Instant::now() + Duration::from_secs(1800);
    if opts.contains(&"--during-backfill") {
        let sync = cl.e.submit(e::Command::Sync(id.clone()))?;
        loop {
            match cl.next(end)? {
                Some(e::Event::Notice(e::Notice::Account { account, delta, .. })) if account == id && delta.last_commit.is_some() => break,
                Some(e::Event::Reply { id, result }) if id == sync => {
                    result?;
                    break;
                }
                Some(e::Event::Stopped) | None => return Err("backfill did not start".into()),
                _ => (),
            }
        }
        println!("backfill running");
    }
    let key = e::Key::new(id.clone(), thread.to_string());
    let e::Answer::Reader(tail) = cl.ask(e::Command::ReaderTail { key: key.clone() })? else { return Err("invalid reader reply".into()) };
    let before = tail.earlier.clone().ok_or("no earlier messages")?;
    let t = Instant::now();
    let e::Answer::Reader(page) = cl.ask(e::Command::ReaderEarlier { key: key.clone(), before })? else { return Err("invalid reader reply".into()) };
    println!("earlier page messages={} ms={}", page.messages.len(), t.elapsed().as_millis());
    let ids: Vec<String> = page.messages.iter().rev().take(count).map(|m| m.header.id.clone()).collect();
    let t = Instant::now();
    // Round 10: the same clock as a look-alike's request log (the reader's quota wait, alone).
    let started_epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    // Eight in flight at a time, as a reader keeps a window (the engine takes 16 requests).
    let mut waiting = std::collections::BTreeMap::new();
    let mut queue = ids.iter();
    let mut done = vec![];
    loop {
        while waiting.len() < 8
            && let Some(m) = queue.next()
        {
            waiting.insert(cl.e.submit(e::Command::Hydrate { key: key.clone(), message: m.clone() })?, m.clone());
        }
        if waiting.is_empty() || Instant::now() >= end {
            break;
        }
        if let Some(e::Event::Reply { id, result }) = cl.next(end)?
            && waiting.remove(&id).is_some()
        {
            done.push((t.elapsed().as_millis(), result.is_ok()));
        }
    }
    let ms: Vec<u128> = done.iter().map(|d| d.0).collect();
    println!("hydrate asked={} answered={} failed={} first_ms={} median_ms={} last_ms={} start_epoch_ms={}", ids.len(), done.len(), done.iter().filter(|d| !d.1).count(), ms.first().copied().unwrap_or(0), ms.get(ms.len() / 2).copied().unwrap_or(0), ms.last().copied().unwrap_or(0), started_epoch);
    Ok(())
}

/// An account by its id, or by its name where no other has that.
fn called<'a>(d: &'a e::DirectoryPage, which: &str) -> Result<&'a e::Account> {
    let several = "several accounts have that name: give the account's id";
    e::account_called(&d.accounts, which).ok_or_else(|| if d.accounts.iter().any(|a| a.info.name == which) { several } else { "unknown account" }.into())
}

/// Which password `account password` is asking for: the outgoing server's own password when only
/// sending is refused for it, otherwise the account's password.
fn password_target(sync: &e::SyncState, trouble: Option<e::Trouble>) -> (bool, &'static str) {
    let outgoing_only = trouble.is_some_and(|t| t.reason == Some("outgoingRefused"))
        && matches!(sync, e::SyncState::Idle | e::SyncState::Syncing { .. });
    if outgoing_only {
        (true, "Outgoing mail password: ")
    } else {
        (false, "Account password: ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trouble(reason: &'static str) -> Option<e::Trouble> {
        Some(e::Trouble {
            kind: e::TroubleKind::SignIn,
            since_ms: 1,
            attempts: 1,
            next_attempt_ms: None,
            reason: Some(reason),
        })
    }

    #[test]
    fn account_password_names_outgoing_only_when_only_sending_is_refused() {
        assert_eq!(password_target(&e::SyncState::Idle, trouble("outgoingRefused")), (true, "Outgoing mail password: "));
        assert_eq!(password_target(&e::SyncState::Syncing { pages: 1 }, trouble("outgoingRefused")), (true, "Outgoing mail password: "));
        assert_eq!(password_target(&e::SyncState::SignInNeeded, trouble("outgoingRefused")), (false, "Account password: "));
        assert_eq!(password_target(&e::SyncState::Idle, trouble("sendingRefused")), (false, "Account password: "));
        assert_eq!(password_target(&e::SyncState::Idle, None), (false, "Account password: "));
    }
}
