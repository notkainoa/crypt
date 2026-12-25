//! Scores the on-device sorting rules on made-up mail (`tests/sorting/`, see GUIDE.md there).
//!
//! Each email goes the way real mail does: headers read into signals, stored, filed into a bundle,
//! snapshotted and classified, in date order and with the clock at its arrival (filing leaves
//! mail older than 30 days alone, and the app decides as mail comes in). Nothing here reaches the
//! network.
//!
//! ```sh
//! cargo test -p inbox-engine --test sorting -- --nocapture            # the working set
//! SORTING_FILES=a.jsonl;b.jsonl cargo test ... -- --nocapture         # other files
//! SORTING_DUMP=out.jsonl cargo test ... -- --nocapture                # every decision, one per line
//! SORTING_FINAL=1 cargo test ... -- --nocapture                       # the locked set: final scores only
//! ```

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::print_stdout)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use inbox_api::triage::{HomeSection, SidebarBucket};
use inbox_engine::ai::heuristic::{HeuristicOutcome, ThreadSnapshot, classify, snapshot_thread};
use inbox_source as s;
use inbox_store::Store;
use serde::Deserialize;

/// Thursday 17 December 2026, 12:00 Pacific: "now" for the whole set.
const NOW_MS: i64 = 1_797_537_600_000;
const OFFSET_S: i32 = -28_800;
const DAY_MS: i64 = 86_400_000;
const OWN: [(&str, &str); 2] = [("personal", "jordan.ellis@postbox.example"), ("work", "jordan@fieldnote.example")];

#[derive(Debug, Deserialize)]
struct Mail {
    id: String,
    kind: String,
    /// "natural": the real mix. "extra": more asks, added to measure recall. "unclear": mail a
    /// careful reader would hesitate over, scored by itself. Only the first counts towards
    /// anything that depends on the mix.
    #[serde(default)]
    pool: String,
    from_name: String,
    from_addr: String,
    to: Vec<String>,
    cc: Vec<String>,
    subject: String,
    date: String,
    headers: BTreeMap<String, String>,
    text: String,
    #[serde(default)]
    html: Option<String>,
    attachments: Vec<File>,
    #[serde(default)]
    invite: Option<Invite>,
    written_to: bool,
    earlier: Vec<Earlier>,
    needs_you: bool,
    ask: Option<String>,
    job: String,
}
#[derive(Debug, Deserialize)]
struct File {
    name: String,
    mime: String,
}
#[derive(Debug, Deserialize)]
struct Invite {
    title: String,
    start: String,
    end: String,
    #[serde(default)]
    location: String,
}
#[derive(Debug, Deserialize)]
struct Earlier {
    from_me: bool,
    from_name: String,
    from_addr: String,
    date: String,
    text: String,
}

/// What the rules said about one email.
struct Decision<'a> {
    mail: &'a Mail,
    out: HeuristicOutcome,
    bundle: String,
    got: &'static str,
    /// What the engine knew when it decided, for trying rules outside a full build.
    seen: serde_json::Value,
    snapshot_us: f64,
    classify_us: f64,
}
impl Decision<'_> {
    fn picked(&self) -> bool {
        self.got == "ask"
    }
}

fn ms(date: &str) -> i64 {
    date.parse::<jiff::Timestamp>().unwrap_or_else(|e| panic!("date {date}: {e}")).as_millisecond()
}

fn read(path: &Path) -> Vec<Mail> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
        .collect()
}

struct Profile(PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

fn store() -> (Profile, Store) {
    inbox_core::time::set_now(Some(NOW_MS));
    inbox_core::time::set_zone(jiff::tz::TimeZone::fixed(jiff::tz::Offset::from_seconds(OFFSET_S).unwrap()));
    // Counted: a Mac's clock can give two threads the same number.
    static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Profile(std::env::temp_dir().join(format!("aplos-sorting-{}-{stamp}-{n}", std::process::id())));
    {
        let mut st = Store::create(&dir.0, None, true).expect("create");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(OFFSET_S).expect("projection");
    }
    let mut st = Store::open(&dir.0, true).expect("open");
    st.enable_projection(OFFSET_S).expect("projection");
    for (account, address) in OWN {
        st.register(&s::Discovery {
            account: account.into(),
            name: account.into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some(address.into()) },
            mark_hue: 0.2,
            filing: s::Filing::Folders,
            capabilities: vec![(s::Feature::Archive, s::Support::Native), (s::Feature::Read, s::Support::Native)],
            stream: "main".into(),
            collections: vec![
                s::Collection { key: format!("{account}:inbox"), name: "Inbox".into(), role: s::Role::Inbox },
                s::Collection { key: format!("{account}:sent"), name: "Sent".into(), role: s::Role::Sent },
            ],
            label_colors: vec![],
        })
        .expect("register");
    }
    (dir, st)
}

fn actor(address: &str) -> s::Actor {
    s::Actor { name: String::new(), endpoint: Some(address.into()) }
}

fn is_own(address: &str) -> bool {
    OWN.iter().any(|(_, own)| address.trim().eq_ignore_ascii_case(own))
}

fn account(m: &Mail) -> &'static str {
    let work = OWN[1].1;
    let at_work = m.from_addr.eq_ignore_ascii_case(work) || m.to.iter().chain(&m.cc).any(|a| a.eq_ignore_ascii_case(work));
    if at_work { "work" } else { "personal" }
}

struct Message<'a> {
    key: String,
    name: &'a str,
    address: &'a str,
    to: Vec<s::Actor>,
    cc: Vec<s::Actor>,
    date_ms: i64,
    text: &'a str,
    html: Option<&'a str>,
}

fn put(st: &mut Store, account: &str, conversation: &str, subject: &str, m: &Message<'_>, mail: Option<&Mail>) {
    let part = |key: &str, mime: &str, name: Option<&str>, bytes: usize| s::Part {
        charset: Some("utf-8".into()),
        cid: None,
        key: key.into(),
        media_type: mime.into(),
        filename: name.map(str::to_owned),
        bytes: bytes as u64,
        size_estimated: false,
        downloadable: true,
    };
    let mut parts = vec![part("text", "text/plain", None, m.text.len())];
    if let Some(h) = m.html {
        parts.push(part("html", "text/html", None, h.len()));
    }
    for (i, f) in mail.iter().flat_map(|x| &x.attachments).enumerate() {
        parts.push(part(&format!("file{i}"), &f.mime, Some(&f.name), 24_000));
    }
    let header = |name: &str| mail.and_then(|x| x.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()));
    let pairs: Vec<(&str, &str)> = mail.iter().flat_map(|x| &x.headers).map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mixed = mail.is_some_and(|x| !x.attachments.is_empty());
    let results: Vec<&str> = header("Authentication-Results").into_iter().collect();
    let box_ = if is_own(m.address) { "sent" } else { "inbox" };
    let changes = vec![
        s::Change::Conversation(s::Conversation {
            key: conversation.into(),
            title: subject.into(),
            last_ms: m.date_ms,
            category: "People".into(),
            team: false,
        }),
        s::Change::Entry(s::Entry {
            size_estimate: Some(m.text.len() as u32),
            key: m.key.clone(),
            conversation: conversation.into(),
            author: s::Actor { name: m.name.into(), endpoint: Some(m.address.into()) },
            to: m.to.clone(),
            cc: m.cc.clone(),
            date_ms: m.date_ms,
            preview: m.text.split_whitespace().take(30).collect::<Vec<_>>().join(" "),
            unread: true,
            starred: false,
            collections: vec![format!("{account}:{box_}")],
            parts,
            quoted: None,
            invite: mail.and_then(|x| x.invite.as_ref()).map(|i| s::Invite {
                title: i.title.clone(),
                start_ms: ms(&i.start),
                end_ms: ms(&i.end),
                location: i.location.clone(),
            }),
        }),
        s::Change::MailHeaders {
            entry: m.key.clone(),
            headers: s::MailHeaders {
                unsubscribe: header("List-Unsubscribe").map(str::to_owned),
                unsubscribe_post: header("List-Unsubscribe-Post").is_some(),
                bcc: vec![],
                delivery_addresses: s::DeliveryHeaders::default(),
                mid: format!("<{}@made-up.example>", m.key),
                refs: vec![],
                reply_to: header("Reply-To").into_iter().map(str::to_owned).collect(),
                subject: subject.into(),
                signals: s::Signals::read(pairs, Some(if mixed { "multipart/mixed" } else { "multipart/alternative" })),
                authenticated: s::domain::authenticated(&results, m.address, |id| id.ends_with("postbox.example") || id.ends_with("fieldnote.example")),
            },
        },
    ];
    st.ingest(account, "main", s::ChangePage { changes, end: s::PageEnd::Complete(m.key.clone()) }).expect("ingest");
    let mut bodies = vec![("text".to_owned(), m.text.as_bytes().to_vec(), Some(m.text.to_owned()))];
    if let Some(h) = m.html {
        bodies.push(("html".to_owned(), h.as_bytes().to_vec(), Some(String::new())));
    }
    assert!(st.cache_message_parts(account, &m.key, None, bodies, None, false).expect("body").is_some(), "{}: the body was not kept", m.key);
}

/// Who Jordan had written to before any of this mail came.
fn write_first(st: &mut Store, mails: &[Mail]) {
    // One old sent message each, as the mailbox would hold.
    let mut written = BTreeSet::new();
    for m in mails.iter().filter(|m| m.written_to && !is_own(&m.from_addr)) {
        let a = account(m);
        if written.insert((a, m.from_addr.to_lowercase())) {
            let key = format!("sent-{}", written.len());
            let own = OWN.iter().find(|(n, _)| *n == a).unwrap().1;
            let note = Message { key: key.clone(), name: "Jordan Ellis", address: own, to: vec![actor(&m.from_addr)], cc: vec![], date_ms: NOW_MS - 200 * DAY_MS, text: "Thanks, got it.", html: None };
            put(st, a, &key, "Earlier", &note, None);
        }
    }
}

/// One email arrives, after the earlier messages of its conversation.
fn arrive(st: &mut Store, m: &Mail) {
    let a = account(m);
    let own = OWN.iter().find(|(n, _)| *n == a).unwrap().1;
    for (i, e) in m.earlier.iter().enumerate() {
        let other = if is_own(&m.from_addr) { m.to.first().map_or("", String::as_str) } else { &m.from_addr };
        let (address, to) = if e.from_me { (own, other) } else { (e.from_addr.as_str(), own) };
        let msg = Message { key: format!("{}-e{i}", m.id), name: &e.from_name, address, to: vec![actor(to)], cc: vec![], date_ms: ms(&e.date), text: &e.text, html: None };
        put(st, a, &m.id, &m.subject, &msg, None);
    }
    let msg = Message {
        key: format!("{}-m", m.id),
        name: &m.from_name,
        address: &m.from_addr,
        to: m.to.iter().map(|x| actor(x)).collect(),
        cc: m.cc.iter().map(|x| actor(x)).collect(),
        date_ms: ms(&m.date),
        text: &m.text,
        html: m.html.as_deref().filter(|h| !h.trim().is_empty()),
    };
    put(st, a, &m.id, &m.subject, &msg, Some(m));
}

/// The label a decision amounts to, by where it puts the mail.
fn placed(out: &HeuristicOutcome) -> &'static str {
    let r = &out.record;
    match (r.bucket, r.section) {
        (SidebarBucket::Home, Some(HomeSection::NeedsYou)) => "ask",
        (SidebarBucket::Home, Some(HomeSection::NewPeople)) => "new_person",
        (SidebarBucket::Home, Some(HomeSection::WaitingOn)) => "waiting",
        (SidebarBucket::Home, _) => "update",
        (SidebarBucket::ReceiptsRecords, _) => "record",
        (SidebarBucket::Newsletters, _) => "read",
        (SidebarBucket::EverythingElse, _) => "other",
    }
}

fn seen(m: &Mail, snap: &ThreadSnapshot, now: i64) -> serde_json::Value {
    let pairs = m.headers.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    let sig = s::Signals::read(pairs, None);
    let named = |list: &[String]| list.iter().any(|a| is_own(a));
    let addressed = match (named(&m.to), named(&m.cc)) {
        (true, _) if snap.other_recipient_count <= 3 => "directly",
        (true, _) => "among",
        (false, true) => "copied",
        (false, false) => "not_named",
    };
    serde_json::json!({
        "subject": snap.subject, "text": snap.pre.visible_text, "addressed": addressed, "others": snap.other_recipient_count,
        "human": snap.is_human, "written_to": snap.has_written_to, "participated": snap.user_participated, "wrote_last": snap.user_wrote_last,
        "list": sig.list, "unsubscribe": sig.unsubscribe, "precedence_bulk": sig.bulk, "auto": sig.auto, "campaign": sig.campaign, "threaded": sig.reply_token,
        "amounts": snap.pre.amounts, "due_ms": snap.pre.due_date_ms, "sent_ms": snap.message_date_ms, "now_ms": now,
        "invite": snap.has_invite, "trust": snap.pre.trust_tier, "code": snap.pre.otp_code.is_some(), "hero": snap.hero, "bundle": snap.filing_bundle,
        "messages": snap.message_count, "from_name": snap.from_name, "from_addr": snap.from_addr,
        "links": snap.pre.links.iter().map(|l| format!("{:?}: {}", l.hint, l.label)).collect::<Vec<_>>(),
    })
}

fn decide<'a>(st: &mut Store, mails: &'a [Mail]) -> Vec<Decision<'a>> {
    let mut order: Vec<&Mail> = mails.iter().collect();
    order.sort_by_key(|m| ms(&m.date));
    order
        .into_iter()
        .map(|mail| {
            let now = ms(&mail.date) + 60_000;
            inbox_core::time::set_now(Some(now));
            arrive(st, mail);
            let t = Instant::now();
            let snap = snapshot_thread(st, account(mail), &mail.id).expect("snapshot").unwrap_or_else(|| panic!("{}: no snapshot", mail.id));
            let snapshot_us = t.elapsed().as_secs_f64() * 1e6;
            let t = Instant::now();
            let out = classify(&snap, now);
            let classify_us = t.elapsed().as_secs_f64() * 1e6;
            let seen = seen(mail, &snap, now);
            Decision { mail, got: placed(&out), bundle: snap.filing_bundle.clone(), seen, out, snapshot_us, classify_us }
        })
        .collect()
}

/// A share with its 95% Wilson interval, so nobody reads a small sample as exact.
fn share(hit: usize, of: usize) -> String {
    if of == 0 {
        return "none".into();
    }
    let (n, p, z) = (of as f64, hit as f64 / of as f64, 1.96_f64);
    let mid = (p + z * z / (2.0 * n)) / (1.0 + z * z / n);
    let half = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt() / (1.0 + z * z / n);
    format!("{:.1}% ({hit}/{of}, 95% {:.0}-{:.0}%)", 100.0 * p, 100.0 * (mid - half).max(0.0), 100.0 * (mid + half).min(1.0))
}

fn report(ds: &[Decision<'_>], list_mistakes: bool) -> String {
    let mut o = String::new();
    let natural: Vec<&Decision<'_>> = ds.iter().filter(|d| d.mail.pool == "natural").collect();
    let asks = natural.iter().filter(|d| d.mail.needs_you).count();
    let picked: Vec<_> = natural.iter().filter(|d| d.picked()).collect();
    let right = picked.iter().filter(|d| d.mail.needs_you).count();
    let every_ask: Vec<_> = ds.iter().filter(|d| d.mail.needs_you && d.mail.pool != "unclear").collect();
    let _ = writeln!(o, "natural mix: {} mails, {asks} need you", natural.len());
    let _ = writeln!(o, "  precision        {}", share(right, picked.len()));
    let _ = writeln!(o, "  recall           {}", share(right, asks));
    let _ = writeln!(o, "  recall, all asks {}", share(every_ask.iter().filter(|d| d.picked()).count(), every_ask.len()));
    let _ = writeln!(o, "  right place      {}", share(natural.iter().filter(|d| d.got == d.mail.job).count(), natural.len()));

    let unclear: Vec<_> = ds.iter().filter(|d| d.mail.pool == "unclear").collect();
    if !unclear.is_empty() {
        let (hit, all) = (unclear.iter().filter(|d| d.picked() && d.mail.needs_you).count(), unclear.iter().filter(|d| d.mail.needs_you).count());
        let _ = writeln!(o, "unclear mail, by itself: precision {}; recall {}", share(hit, unclear.iter().filter(|d| d.picked()).count()), share(hit, all));
    }

    let mut by_ask: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for d in &every_ask {
        let e = by_ask.entry(d.mail.ask.as_deref().unwrap_or("?")).or_default();
        e.0 += usize::from(d.picked());
        e.1 += 1;
    }
    let _ = writeln!(o, "asks found, by type (extra asks included):");
    for (k, (hit, of)) in by_ask {
        let _ = writeln!(o, "  {k:<12} {}", share(hit, of));
    }

    let mut table: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    for d in &natural {
        *table.entry(&d.mail.job).or_default().entry(d.got).or_default() += 1;
    }
    let _ = writeln!(o, "label -> where it went (natural mix):");
    for (want, row) in table {
        let of: usize = row.values().sum();
        let cells: Vec<String> = row.iter().map(|(g, n)| format!("{g} {n}")).collect();
        let _ = writeln!(o, "  {want:<11} right {:>3}/{of:<4} {}", row.get(want).unwrap_or(&0), cells.join(", "));
    }

    let mut kinds: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut whys: HashMap<&str, (usize, usize)> = HashMap::new();
    for d in &natural {
        let e = kinds.entry(&d.mail.kind).or_default();
        e.0 += usize::from(d.picked() && !d.mail.needs_you);
        e.1 += 1;
        if d.picked() {
            let w = whys.entry(d.out.record.why.as_deref().unwrap_or("?")).or_default();
            w.0 += usize::from(d.mail.needs_you);
            w.1 += 1;
        }
    }
    let _ = writeln!(o, "false alarms, by kind of mail:");
    for (k, (bad, of)) in kinds.iter().filter(|(_, (bad, _))| *bad > 0) {
        let _ = writeln!(o, "  {k:<18} {bad}/{of}");
    }
    let mut whys: Vec<_> = whys.into_iter().collect();
    whys.sort_by_key(|(k, (_, of))| (std::cmp::Reverse(*of), *k));
    let _ = writeln!(o, "reason given -> right/picked:");
    for (why, (ok, of)) in whys {
        let _ = writeln!(o, "  {ok:>3}/{of:<4} {why}");
    }

    let mut t: Vec<f64> = ds.iter().map(|d| d.classify_us).collect();
    let mut sn: Vec<f64> = ds.iter().map(|d| d.snapshot_us).collect();
    t.sort_by(f64::total_cmp);
    sn.sort_by(f64::total_cmp);
    let at = |v: &[f64], q: f64| v[((v.len() - 1) as f64 * q) as usize];
    let _ = writeln!(o, "time per mail: rules {:.0} us median, {:.0} us p99; reading it from the store {:.0} us median, {:.0} us p99", at(&t, 0.5), at(&t, 0.99), at(&sn, 0.5), at(&sn, 0.99));

    if list_mistakes {
        for (title, want) in [("false alarms", false), ("missed", true)] {
            let _ = writeln!(o, "{title}:");
            for d in ds.iter().filter(|d| d.mail.needs_you == want && d.picked() != want) {
                let _ = writeln!(o, "  {} [{}] {} | {} | {}", d.mail.id, d.mail.kind, d.mail.from_addr, d.mail.subject, d.out.record.why.as_deref().unwrap_or("?"));
            }
        }
    }
    o
}

fn dump(ds: &[Decision<'_>], path: &str) {
    let mut o = String::new();
    for d in ds {
        let r = &d.out.record;
        let line = serde_json::json!({
            "id": d.mail.id, "pool": d.mail.pool, "kind": d.mail.kind, "want": d.mail.job, "got": d.got, "ask": d.mail.ask,
            "bundle": d.bundle, "why": r.why, "confidence": r.confidence, "decided_by": format!("{:?}", r.decided_by), "needs_llm": d.out.needs_llm, "seen": d.seen,
        });
        let _ = writeln!(o, "{line}");
    }
    std::fs::write(path, o).expect("dump");
}

#[test]
fn sorting_scores() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sorting");
    let last = std::env::var_os("SORTING_FINAL").is_some();
    let files: Vec<PathBuf> = match std::env::var("SORTING_FILES") {
        Ok(v) => v.split(';').filter(|p| !p.is_empty()).map(PathBuf::from).collect(),
        Err(_) => vec![here.join(if last { "final.jsonl" } else { "working.jsonl" })],
    };
    let mails: Vec<Mail> = files.iter().flat_map(|p| read(p)).collect();
    let (_dir, mut st) = store();
    write_first(&mut st, &mails);
    let ds = decide(&mut st, &mails);
    // The locked set prints totals only: its mistakes must not steer the rules.
    println!("{}", report(&ds, !last));
    if let Ok(path) = std::env::var("SORTING_DUMP") {
        assert!(!last, "the locked set is never dumped");
        dump(&ds, &path);
    }
}
