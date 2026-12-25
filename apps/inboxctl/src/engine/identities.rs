//! inboxctl delivery-check ACCOUNT [OTHER] --from ADDRESS --to ADDRESS --allow-send, and
//! delivery-check ACCOUNT --identities [--all-pairs] --allow-send (round 12): send as an
//! account's send-as addresses and check, on what Gmail stored (read back by ID, not waited for
//! through a sync), that From is the chosen address with its own name, the Sent copy exists once,
//! the message arrives once (between two of one account's addresses Gmail keeps one message, in
//! Sent and in Inbox), a reply goes back from the address it arrived at, threaded, and non-ASCII
//! names survive; Return-Path, Sender, DKIM and "via" are reported as facts. Each address's result
//! is recorded (NoteIdentityCheck); the test messages are moved to Trash afterwards.
use super::delivery::{accounts_named, arrive, trash_check_messages};
use super::{Client, Result, e};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const TO_NAME: &str = "Zoë Ñúñez-Łódź";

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
fn opt<'a>(args: &[&'a str], name: &str) -> Option<&'a str> {
    args.iter().position(|a| *a == name).and_then(|i| args.get(i + 1)).copied()
}
fn domain(a: &str) -> String {
    a.rsplit('@').next().unwrap_or("").trim_end_matches('>').to_ascii_lowercase()
}
/// Send one message (a new one, or a reply to `parent`) and drive it until Gmail accepted it.
/// (the draft's From, the accepted submission).
fn send(cl: &mut Client, account: &str, from: Option<&str>, to: Option<&str>, subject: &str, body: &str, parent: Option<(&str, &str)>) -> Result<(Option<String>, e::Outgoing)> {
    let (mode, parent_id) = match parent {
        Some((conversation, message)) => {
            cl.ask(e::Command::Hydrate { key: e::Key::new(account, conversation), message: message.to_owned() })?;
            (e::ComposeMode::Reply, Some(message.to_owned()))
        }
        None => (e::ComposeMode::New, None),
    };
    let mut d = draft(cl.ask(e::Command::BeginDraft { from: from.map(str::to_owned), account: account.to_owned(), mode, parent: parent_id, id: None, went: false })?)?;
    let chosen = d.from.clone();
    let mut f = d.fields.clone();
    if let Some(t) = to {
        f.to = vec![format!("\"{TO_NAME}\" <{t}>")];
        f.subject = subject.to_owned();
    }
    f.body = body.to_owned();
    d = draft(cl.ask(e::Command::SaveDraftParts { id: d.id.clone(), revision: d.revision, fields: f, quote: d.quote.clone(), from: None })?)?;
    let mut s = outgoing(cl.ask(e::Command::SendDraft { id: d.id.clone(), revision: d.revision })?)?;
    let end = Instant::now() + Duration::from_secs(180);
    while s.state != "accepted" {
        if Instant::now() > end || matches!(s.state.as_str(), "rejected" | "canceled" | "unconfirmed") {
            return Err(format!("not sent (state {}, {:?})", s.state, s.failure).into());
        }
        if s.state == "held" {
            std::thread::sleep(Duration::from_millis((s.due_ms - jiff::Timestamp::now().as_millisecond()).clamp(0, 11_000) as u64 + 1));
        }
        s = outgoing(cl.ask(e::Command::DriveOutgoing(s.id))?)?;
    }
    // A reply's subject is the one the draft was given ("Re: …"), not the empty one asked.
    let shown = if subject.is_empty() { d.fields.subject.clone() } else { subject.to_owned() };
    println!("sent {shown:?}: account={account} gmail_id={} (a test message; delivery-check --cleanup removes it)", s.remote_entry.as_deref().unwrap_or("-"));
    // Round 12: followed by the Message-ID Gmail stored (it may be its own).
    s.mid = super::delivery::stored_mid(cl, account, &s)?;
    Ok((chosen, s))
}
/// Return-Path, Sender, DKIM and "via", as facts (domains only), from the bytes Gmail stored.
fn facts(cl: &mut Client, account: &str, conversation: &str, entry: &str, from_addr: &str, dir: &std::path::Path) -> String {
    let Ok(e::Answer::Files(paths)) = cl.ask(e::Command::ExportMessages { key: e::Key::new(account, conversation), message: Some(entry.to_owned()), dir: dir.to_owned() }) else {
        return "headers not read".into();
    };
    let Some(raw) = paths.first().and_then(|p| std::fs::read(p).ok()) else { return "headers not read".into() };
    for p in &paths {
        let _ = std::fs::remove_file(p);
    }
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").map_or(raw.len(), |i| i + 4);
    let fields = inbox_source::header_fields(&raw[..end]);
    let get = |n: &str| fields.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.clone());
    let from_d = domain(from_addr);
    let rp = get("Return-Path").map(|v| domain(&v));
    let sender = get("Sender").map(|v| domain(&v));
    let dkim = get("DKIM-Signature").and_then(|v| v.split(';').find_map(|p| p.trim().strip_prefix("d=").map(|d| d.trim().to_ascii_lowercase())));
    let via = sender.clone().filter(|d| *d != from_d).or_else(|| dkim.clone().filter(|d| *d != from_d && !from_d.ends_with(&format!(".{d}"))));
    format!(
        "return_path={} sender={} dkim={} via={}",
        rp.map_or("none".into(), |d| if d == from_d { "same-domain".into() } else { format!("@{d}") }),
        sender.map_or("none".into(), |d| format!("@{d}")),
        dkim.map_or("none".into(), |d| format!("d={d}")),
        via.map_or("no".into(), |d| format!("@{d}"))
    )
}
pub(super) fn run(cl: &mut Client, args: &[&str]) -> Result<()> {
    if !args.contains(&"--allow-send") {
        return Err("delivery-check sends real mail as your addresses: add --allow-send (sending is allowed for this run only)".into());
    }
    let names = accounts_named(args);
    let catalog = inbox_store::Store::open(&cl.path, false)?.catalog()?;
    let find = |n: &str| catalog.accounts.iter().find(|x| x.name == n || x.id == n).cloned();
    let Some(x) = names.first().and_then(|n| find(n)) else { return Err("delivery-check ACCOUNT [OTHER] --from ADDRESS --to ADDRESS --allow-send, or ACCOUNT --identities [--all-pairs] --allow-send".into()) };
    let y = match names.get(1) {
        Some(n) => find(n).ok_or("both accounts must be in this profile")?,
        None => x.clone(),
    };
    if x.kind != "google" || y.kind != "google" {
        return Err("identities are Gmail send-as addresses: two Gmail accounts of this profile (or one)".into());
    }
    let same = x.id == y.id;
    // The send-as list as Gmail has it now.
    let _ = cl.ask(e::Command::RefreshIdentities(x.id.clone()));
    if !same {
        let _ = cl.ask(e::Command::RefreshIdentities(y.id.clone()));
    }
    let dir = cl.directory()?;
    let ids_of = |a: &str| dir.accounts.iter().find(|v| v.info.id == a).map(|v| v.identities.clone()).unwrap_or_default();
    let (xi, yi) = (ids_of(&x.id), ids_of(&y.id));
    let name_of = |list: &[inbox_source::SendAs], addr: &str| list.iter().find(|i| i.address.eq_ignore_ascii_case(addr)).map(|i| i.name.clone()).unwrap_or_default();
    let mut pairs: Vec<(String, String)> = vec![];
    if args.contains(&"--identities") {
        if !same {
            return Err("--identities checks one account's addresses: delivery-check ACCOUNT --identities --allow-send".into());
        }
        for i in xi.iter().filter(|i| !i.verified) {
            println!("skip {}: not verified at Gmail (notVerified): not usable in From", i.address);
        }
        let list: Vec<String> = xi.iter().filter(|i| i.verified).map(|i| i.address.clone()).collect();
        let n = list.len();
        if n < 2 {
            return Err(format!("{} has {n} verified send-as address: --identities needs two", x.name).into());
        }
        let all = args.contains(&"--all-pairs");
        println!("identities: {n} verified addresses; ring: {n} messages and {n} replies; all pairs: {} messages and {} replies{}", n * (n - 1), n * (n - 1), if all { " (this run)" } else { " (--all-pairs)" });
        for i in 0..n {
            if all {
                for j in (0..n).filter(|j| *j != i) {
                    pairs.push((list[i].clone(), list[j].clone()));
                }
            } else {
                pairs.push((list[i].clone(), list[(i + 1) % n].clone()));
            }
        }
    } else {
        let (Some(fa), Some(ta)) = (opt(args, "--from"), opt(args, "--to")) else { return Err("--from ADDRESS --to ADDRESS (or --identities)".into()) };
        if !xi.iter().any(|i| i.verified && i.address.eq_ignore_ascii_case(fa)) {
            return Err(format!("{fa} isn't a verified send-as address of {}", x.name).into());
        }
        let own_y = yi.iter().any(|i| i.address.eq_ignore_ascii_case(ta)) || y.address.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(ta));
        if !own_y {
            return Err(format!("{ta} isn't an address of {} (the check reads it there)", y.name).into());
        }
        pairs.push((fa.to_owned(), ta.to_owned()));
    }
    let token: String = format!("{:08x}", jiff::Timestamp::now().as_millisecond() as u64 & 0xffff_ffff);
    let tag = format!("[identity check {token}]");
    let tmp = std::env::temp_dir().join(format!("inbox-identity-{token}"));
    std::fs::create_dir_all(&tmp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700))?;
    }
    println!("identity-check token={token} account={} {}messages={}", x.id, if same { String::new() } else { format!("to_account={} ", y.id) }, pairs.len() * 2);
    let accounts: Vec<String> = if same { vec![x.id.clone()] } else { vec![x.id.clone(), y.id.clone()] };
    super::delivery::cleanup(cl, &accounts, true)?;
    let store = cl.path.clone();
    let mut mids: Vec<(String, String, Option<String>, String)> = vec![];
    let mut verdict: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut lines: Vec<(bool, String)> = vec![];
    let total = pairs.len();
    for (k, (fa, ta)) in pairs.iter().enumerate() {
        let k = k + 1;
        let label = format!("send {k}: {fa} -> {ta}");
        let mut why: Vec<String> = vec![];
        let mut fact = String::new();
        let subject = format!("{tag} {k} of {total}");
        let sent = match send(cl, &x.id, Some(fa), Some(ta), &subject, &format!("Identity check {k} of {total}.\n"), None) {
            Ok(v) => Some(v),
            Err(err) => {
                why.push(err.to_string());
                None
            }
        };
        let mut received: Option<inbox_store::identity::StoredByMid> = None;
        let mut sent_conv = None;
        if let Some((chosen, s)) = &sent {
            mids.push((x.id.clone(), s.mid.clone(), s.remote_entry.clone(), tag.clone()));
            if !chosen.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(fa)) {
                why.push(format!("the draft's From was {chosen:?}"));
            }
            let ids: Vec<String> = s.remote_entry.iter().cloned().collect();
            let xs = arrive(cl, &store, &x.id, &s.mid, &ids, same, &format!("message {k}"), if same { 45 } else { 120 })?;
            let sent_rows: Vec<_> = xs.iter().filter(|r| r.roles.iter().any(|v| v == "sent")).collect();
            if sent_rows.len() != 1 {
                why.push(format!("{} Sent copies", sent_rows.len()));
            }
            let want = name_of(&xi, fa);
            if let Some(r) = sent_rows.first() {
                sent_conv = Some(r.conversation.clone());
                if !r.from_address.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(fa)) {
                    why.push(format!("From is {:?}", r.from_address));
                }
                if !want.is_empty() && r.from_name != want {
                    why.push(format!("From's name is {:?}, not {want:?}", r.from_name));
                }
            }
            if same {
                match xs.len() {
                    0 => why.push("Gmail has no message for it after 45 s".into()),
                    1 => {
                        fact = if xs[0].roles.iter().any(|v| v == "inbox") { "one message, in Sent and Inbox".into() } else { "one message, in Sent only (Gmail drops a copy that comes back to the same account through another provider)".into() };
                        received = Some(xs[0].clone());
                    }
                    n => why.push(format!("{n} messages for one send (Gmail keeps one)")),
                }
            } else {
                let ys = arrive(cl, &store, &y.id, &s.mid, &[], true, &format!("message {k}"), 180)?;
                let inbox: Vec<_> = ys.iter().filter(|r| r.roles.iter().any(|v| v == "inbox")).collect();
                match inbox.len() {
                    0 => why.push(format!("not in {}'s Inbox after 3 minutes", y.name)),
                    1 => {
                        fact = "once in the other account's Inbox".into();
                        received = Some(inbox[0].clone());
                    }
                    n => why.push(format!("arrived {n} times")),
                }
            }
            if let Some(r) = &received {
                if !r.to.iter().any(|(n, a)| a.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(ta)) && n == TO_NAME) {
                    why.push(format!("To's name didn't survive: {:?}", r.to.iter().map(|t| &t.0).collect::<Vec<_>>()));
                }
                if !want.is_empty() && r.from_name != want {
                    why.push(format!("From's name arrived as {:?}, not {want:?}", r.from_name));
                }
                fact = format!("{fact}; {}", facts(cl, &y.id, &r.conversation, &r.entry, fa, &tmp));
            }
        }
        verdict.entry((x.id.clone(), fa.clone())).or_default().extend(why.iter().cloned());
        lines.push((why.is_empty(), if why.is_empty() { format!("pass {label} ({fact})") } else { format!("fail {label}: {}", why.join("; ")) }));
        // The reply, from the receiving side: from the address it arrived at, threaded.
        let label = format!("reply {k}: {ta} -> {fa}");
        let mut why: Vec<String> = vec![];
        let mut fact = String::new();
        match (&received, &sent) {
            (Some(r), Some((_, s))) => match send(cl, &y.id, None, None, "", &format!("Reply {k} of {total}.\n"), Some((&r.conversation, &r.entry))) {
                Err(err) => why.push(err.to_string()),
                Ok((chosen, rs)) => {
                    mids.push((y.id.clone(), rs.mid.clone(), rs.remote_entry.clone(), tag.clone()));
                    if !chosen.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(ta)) {
                        why.push(format!("the reply's From was {chosen:?}, not the address it arrived at"));
                    }
                    let ids: Vec<String> = rs.remote_entry.iter().cloned().collect();
                    let back = arrive(cl, &store, &x.id, &rs.mid, if same { &ids } else { &[] }, !same, &format!("reply {k}"), if same { 45 } else { 180 })?;
                    let got: Vec<_> = if same { back.iter().collect() } else { back.iter().filter(|v| v.roles.iter().any(|r| r == "inbox")).collect() };
                    match got.len() {
                        0 => why.push("the reply didn't arrive".into()),
                        1 => {
                            let g = got[0];
                            let want = name_of(&yi, ta);
                            if !g.from_address.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(ta)) {
                                why.push(format!("the reply's From is {:?}", g.from_address));
                            }
                            if !want.is_empty() && g.from_name != want {
                                why.push(format!("the reply's From name is {:?}, not {want:?}", g.from_name));
                            }
                            let parent = s.mid.trim_matches(['<', '>']).to_ascii_lowercase();
                            if !g.refs.to_ascii_lowercase().contains(&parent) {
                                why.push("References don't name the message it answers".into());
                            }
                            if sent_conv.as_deref() != Some(g.conversation.as_str()) {
                                why.push("not threaded with the message it answers".into());
                            }
                            fact = if same { "one message".into() } else { "once in the Inbox".into() };
                            if !same {
                                let mine = arrive(cl, &store, &y.id, &rs.mid, &ids, false, "the reply's Sent copy", 60)?;
                                if !mine.iter().any(|v| v.conversation == r.conversation && v.roles.iter().any(|x| x == "sent")) {
                                    why.push("the reply's Sent copy isn't in its conversation".into());
                                }
                            }
                        }
                        n => why.push(format!("the reply arrived {n} times")),
                    }
                }
            },
            _ => why.push("no message to reply to".into()),
        }
        verdict.entry((y.id.clone(), ta.clone())).or_default().extend(why.iter().cloned());
        lines.push((why.is_empty(), if why.is_empty() { format!("pass {label} ({fact})") } else { format!("fail {label}: {}", why.join("; ")) }));
    }
    let (trashed, _, left) = trash_check_messages(cl, &store, &accounts, &mids)?;
    let _ = std::fs::remove_dir_all(&tmp);
    let failed = lines.iter().filter(|l| !l.0).count();
    for (_, l) in &lines {
        println!("{l}");
    }
    let (mut ok, mut bad) = (vec![], vec![]);
    for ((a, addr), why) in &verdict {
        let first = why.first().cloned();
        let _ = cl.ask(e::Command::NoteIdentityCheck { account: a.clone(), address: addr.clone(), passed: why.is_empty(), why: first });
        if why.is_empty() { ok.push(addr.clone()) } else { bad.push(addr.clone()) }
    }
    for l in &left {
        println!("left {l}");
    }
    println!("result={} messages={} failed={failed} identities_passed={} identities_failed={} test_messages_trashed={trashed} left={}", if failed == 0 { "pass" } else { "fail" }, lines.len(), ok.join(","), if bad.is_empty() { "-".into() } else { bad.join(",") }, left.len());
    if failed > 0 {
        return Err("identity check failed".into());
    }
    Ok(())
}
