//! The queue of a Gmail account over IMAP, worked off against a made-up mailbox: as sets, and one
//! change at a time as before. Both must end alike, with every connection counted.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use super::*;
use inbox_api::mail::MailAction;
use s::SetOutcome;
use std::sync::Mutex as Lock;

const A: &str = "ana";
const NOW: i64 = 1_800_000_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Mail {
    uid: u32,
    /// "all" or "trash".
    home: &'static str,
    /// inbox and labels, as their folders' names.
    labels: BTreeSet<String>,
    unread: bool,
    starred: bool,
}
/// What goes wrong with a set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trouble {
    None,
    /// Every set is refused, or can't be tried at all.
    Refused,
    Unsupported,
    /// The connection goes, so many times: before the change, or after it.
    Before(u8),
    After(u8),
}
struct Gmail {
    mail: BTreeMap<String, Mail>,
    trouble: Trouble,
    /// This mail's change is never made, whatever is asked, and nothing is said.
    stubborn: Option<String>,
}
struct Server(Lock<Gmail>);
fn folder(name: &str) -> String {
    format!("{A}:box:{name}")
}
impl Mail {
    fn boxes(&self) -> Vec<String> {
        if self.home == "trash" {
            return vec![folder("trash")];
        }
        let mut boxes: Vec<String> = self.labels.iter().map(|l| folder(l)).collect();
        if !self.labels.contains("in") {
            boxes.push(folder("all"));
        }
        boxes
    }
    fn has(&self, op: &s::BoundOperation) -> Vec<bool> {
        match op.action {
            s::Action::SetRead(on) => vec![self.unread != on],
            s::Action::SetStar(on) => vec![self.starred == on],
            _ => op.memberships.iter().map(|m| self.boxes().contains(&m.collection) == m.desired).collect(),
        }
    }
    fn change(&mut self, op: &s::BoundOperation) {
        match op.action {
            s::Action::SetRead(on) => self.unread = !on,
            s::Action::SetStar(on) => self.starred = on,
            _ => {
                for m in &op.memberships {
                    let name = m.collection.rsplit(':').next().unwrap();
                    if m.desired && name != "all" {
                        self.labels.insert(name.to_owned());
                    } else {
                        self.labels.remove(name);
                    }
                }
            }
        }
    }
}
impl Source for Server {
    fn discover(&self) -> s::Call<'_, s::Discovery> {
        Box::pin(async { Err(s::SourceError::Unsupported) })
    }
    fn pull(&self, _: s::PullRequest) -> s::Call<'_, s::ChangePage> {
        Box::pin(async { Err(s::SourceError::Unsupported) })
    }
    fn hydrate<'a>(&'a self, _: s::PartRequest, _: &'a mut dyn s::PartSink) -> s::Call<'a, s::PartReceipt> {
        Box::pin(async { Err(s::SourceError::Unsupported) })
    }
    fn probe(&self, r: s::ProbeRequest) -> s::Call<'_, s::Evidence> {
        Box::pin(async move {
            let key = r.targets[0].key.clone();
            Ok(match self.0.lock().unwrap().mail.get(&key) {
                Some(m) => s::Evidence::Present(vec![s::Change::Placements { entry: key, collections: m.boxes(), unread: m.unread, starred: m.starred }]),
                None => s::Evidence::Absent,
            })
        })
    }
    fn apply(&self, op: s::BoundOperation) -> s::Call<'_, s::ApplyReport> {
        Box::pin(async move {
            let key = op.targets[0].key.clone();
            let mut g = self.0.lock().unwrap();
            if g.stubborn.as_ref() != Some(&key) {
                g.mail.get_mut(&key).ok_or(s::SourceError::Gone)?.change(&op);
            }
            Ok(s::ApplyReport { targets: vec![s::TargetResult { key, outcome: s::Outcome::Changed, replacement: None }] })
        })
    }
    /// As `Source::apply_alike` promises it.
    fn apply_alike(&self, op: s::BoundOperation, members: Vec<s::SetMember>) -> s::Call<'_, s::SetReport> {
        Box::pin(async move {
            let mut g = self.0.lock().unwrap();
            if g.trouble == Trouble::Unsupported {
                return Err(s::SourceError::Unsupported);
            }
            let mut report = s::SetReport { members: vec![], refused: false, failed: None };
            let trouble = g.trouble;
            for m in members {
                let stubborn = g.stubborn.as_ref() == Some(&m.key);
                let mail = g.mail.get_mut(&m.key).filter(|v| m.location == format!("{}:7:{}", folder(v.home), v.uid));
                report.members.push(match mail {
                    None => SetOutcome::Elsewhere,
                    Some(v) => match v.has(&op) {
                        has if !has.contains(&false) => SetOutcome::Already,
                        has if has.contains(&true) => SetOutcome::Partly,
                        _ if m.look => SetOutcome::Before,
                        _ => match trouble {
                            Trouble::Refused | Trouble::Before(1..) => SetOutcome::Unsure,
                            _ if stubborn => SetOutcome::Unsure,
                            _ => {
                                v.change(&op);
                                if matches!(trouble, Trouble::After(1..)) { SetOutcome::Unsure } else { SetOutcome::Changed }
                            }
                        },
                    },
                });
            }
            let sent = report.members.iter().any(|o| matches!(o, SetOutcome::Unsure | SetOutcome::Changed));
            match trouble {
                Trouble::Refused => report.refused = sent,
                Trouble::Before(n @ 1..) if sent => (g.trouble, report.failed) = (Trouble::Before(n - 1), Some(s::SourceError::Offline)),
                Trouble::After(n @ 1..) if sent => (g.trouble, report.failed) = (Trouble::After(n - 1), Some(s::SourceError::Offline)),
                _ => {}
            }
            Ok(report)
        })
    }
}

struct Profile(PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
    }
}
struct World {
    store: Store,
    /// After the store, which holds its file open.
    _dir: Profile,
    server: Server,
    sets: Sets,
    /// Connections made for changes.
    sign_ins: usize,
}
/// `n` mails in the inbox, half of them with a label too. `sets`: as they go now, or as before.
fn world(name: &str, n: u32, sets: bool) -> World {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("inbox-gmail-set-{name}-{sets}-{}-{stamp}", std::process::id()));
    let mut store = Store::create(&dir, None, true).unwrap();
    store.init_credentials().unwrap();
    store.init_google().unwrap();
    store.init_outbox().unwrap();
    store.init_submissions().unwrap();
    store.init_attachments().unwrap();
    store.init_search().unwrap();
    store.init_local_journal().unwrap();
    store.enable_projection(0).unwrap();
    let roles = [("in", s::Role::Inbox), ("all", s::Role::Archive), ("trash", s::Role::Trash), ("spam", s::Role::Junk), ("work", s::Role::Custom)];
    let discovery = s::Discovery {
        account: A.into(),
        name: A.into(),
        source_kind: "imap".into(),
        identity: s::Actor { name: "Ana".into(), endpoint: Some("ana@mail.test".into()) },
        mark_hue: 180.0,
        filing: s::Filing::Labels,
        collections: roles.iter().map(|(n, role)| s::Collection { key: folder(n), name: (*n).into(), role: *role }).collect(),
        capabilities: vec![],
        stream: folder("in"),
        label_colors: vec![],
    };
    let account = ImapAccount {
        name: A.into(),
        display: A.into(),
        host: "127.0.0.1".into(),
        port: 993,
        tls: "implicit".into(),
        user: "ana@mail.test".into(),
        ca: None,
        credential: "credential".into(),
        file: true,
        caps: "IMAP4rev1 UIDPLUS MOVE X-GM-EXT-1".into(),
        oauth: None,
        writes: true,
        imap_public: false,
        smtp_public: false,
    };
    store.add_imap(&account, &discovery).unwrap();
    let boxes: Vec<s::WritableFolder> = roles.iter().map(|(n, _)| s::WritableFolder { id: folder(n), read: true, star: true }).collect();
    store.set_write_folders(A, Some(&folder("all")), Some(&folder("trash")), &boxes).unwrap();
    let mut mail = BTreeMap::new();
    let mut changes = vec![];
    for i in 1..=n {
        let labels: BTreeSet<String> = if i % 2 == 0 { ["in".to_owned(), "work".to_owned()].into() } else { ["in".to_owned()].into() };
        let m = Mail { uid: i, home: "all", labels, unread: true, starred: false };
        changes.push(s::Change::Conversation(s::Conversation { key: format!("t{i}"), title: format!("Note {i}"), last_ms: NOW - i64::from(i), category: String::new(), team: false }));
        changes.push(s::Change::Entry(s::Entry {
            size_estimate: None,
            key: entry(i),
            conversation: format!("t{i}"),
            author: s::Actor { name: "Bo".into(), endpoint: Some("bo@people.test".into()) },
            to: vec![],
            cc: vec![],
            date_ms: NOW - i64::from(i),
            preview: String::new(),
            unread: true,
            starred: false,
            collections: m.boxes(),
            parts: vec![],
            quoted: None,
            invite: None,
        }));
        changes.push(s::Change::ImapLocation { location: format!("{}:7:{i}", folder("all")), entry: entry(i), folder: folder("all") });
        mail.insert(entry(i), m);
    }
    store.ingest_target(A, changes).unwrap();
    let server = Server(Lock::new(Gmail { mail, trouble: Trouble::None, stubborn: None }));
    World { store, _dir: Profile(dir), server, sets: Sets { off: !sets, ..Sets::default() }, sign_ins: 0 }
}
fn entry(i: u32) -> String {
    format!("{A}:gm:{i}")
}
impl World {
    fn queue(&mut self, mails: std::ops::RangeInclusive<u32>, act: &MailAction) -> i64 {
        let targets: Vec<(String, Vec<String>)> = mails.map(|i| (format!("t{i}"), vec![entry(i)])).collect();
        self.store.queue_mail_many(A, &targets, act, NOW).unwrap().unwrap()
    }
    fn undo(&mut self, op: i64) -> i64 {
        self.store.undo_mail(op, NOW).unwrap().unwrap()
    }
    /// One connection's worth, as start_sync picks it. False: nothing left.
    fn step(&mut self) -> bool {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let found = self.store.next_set(A, MOST, &self.sets.alone).unwrap().unwrap();
        if !self.sets.off && found.len() > 1 {
            self.sign_ins += 1;
            let (op, jobs, members) = take(&mut self.store, found).unwrap();
            let result = rt.block_on(self.server.apply_alike(op, members)).map_err(Fault::from);
            settle(&mut self.store, &mut self.sets, jobs, result).unwrap();
            assert!(self.store.sending_jobs(A).unwrap().is_empty());
            return true;
        }
        let Some(j) = self.store.next_write(A, 0).unwrap() else { return false };
        self.sign_ins += 1;
        let (tx, mut rx) = mpsc::channel(4);
        let (store, server) = (&mut self.store, &self.server);
        let settlement = rt.block_on(async {
            let work = mail::perform(server, &j, 1, tx);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    r = &mut work => break r,
                    Some(p) = rx.recv() => if let Push::Claim { job, fields, witness, ack, .. } = p {
                        let _heard = ack.send(store.claim(&job, &fields, witness.as_deref()).map_err(Into::into));
                    },
                }
            }
        });
        let settlement = settlement.unwrap();
        let latest = store.job(j.id).unwrap();
        store.finish_write_reason(&latest, settlement.state, None, None).unwrap();
        true
    }
    /// The whole queue. Fails when it doesn't get to its end.
    fn work(&mut self) -> usize {
        let before = self.sign_ins;
        for _ in 0..500 {
            if !self.step() {
                assert!(!self.store.mail_pending(A).unwrap());
                return self.sign_ins - before;
            }
        }
        panic!("the queue is stuck");
    }
    /// The mailbox on the server.
    fn there(&self) -> BTreeMap<String, Mail> {
        self.server.0.lock().unwrap().mail.clone()
    }
    /// The rows kept here: each mail's places and flags.
    fn here(&self) -> Vec<(String, Vec<String>, bool, bool)> {
        let mut rows: Vec<_> = self.store.google_known(A).unwrap().into_iter().map(|e| {
            let mut boxes = e.boxes;
            boxes.sort();
            (e.id, boxes, e.unread, e.starred)
        }).collect();
        rows.sort();
        rows
    }
    /// How each change of an action ended, and what is said of it.
    fn ends(&self, op: i64) -> Vec<(String, String, bool)> {
        let mut ends: Vec<_> = self.store.receipt(op).unwrap().into_iter().map(|j| (j.entry, j.state, j.reason.is_some())).collect();
        ends.sort();
        ends
    }
    fn server(&self) -> std::sync::MutexGuard<'_, Gmail> {
        self.server.0.lock().unwrap()
    }
}
/// The same in both worlds. The changes as they go now, then as they went before.
fn alike(name: &str, n: u32, act: impl Fn(&mut World) -> Vec<i64>) -> (World, World) {
    let (mut now, mut before) = (world(name, n, true), world(name, n, false));
    let (ops, old) = (act(&mut now), act(&mut before));
    assert_eq!(ops, old);
    for op in ops {
        assert_eq!(now.ends(op), before.ends(op), "{name}");
    }
    assert_eq!(now.there(), before.there(), "{name}");
    assert_eq!(now.here(), before.here(), "{name}");
    (now, before)
}
fn label(name: &str, apply: bool) -> MailAction {
    MailAction::Label { collection: folder(name), apply }
}

#[test]
fn done_its_undo_read_and_star_take_one_sign_in_each() {
    let (now, before) = alike("all", 30, |w| {
        let mut ops = vec![w.queue(1..=30, &MailAction::Archive)];
        w.work();
        ops.push(w.undo(ops[0]));
        w.work();
        ops.push(w.queue(1..=30, &MailAction::Read(true)));
        ops.push(w.queue(1..=20, &MailAction::Star(true)));
        // Another change to mail that has one waiting.
        ops.push(w.queue(5..=10, &label("work", false)));
        w.work();
        ops
    });
    assert_eq!((now.sign_ins, before.sign_ins), (5, 113));
}
#[test]
fn a_small_set_is_one_too_and_a_single_mail_goes_as_before() {
    for (n, sign_ins) in [(1, 1), (2, 1), (3, 1)] {
        let mut w = world("small", n, true);
        w.queue(1..=n, &MailAction::Archive);
        assert_eq!(w.work(), sign_ins, "{n}");
        assert!(w.there().values().all(|m| !m.labels.contains("in")));
    }
}
#[test]
fn mail_changed_elsewhere_ends_as_one_at_a_time() {
    let (now, before) = alike("elsewhere", 12, |w| {
        {
            let mut g = w.server();
            // Gone; in Trash; another number; done already; labelled already.
            g.mail.remove(&entry(1));
            let m = g.mail.get_mut(&entry(2)).unwrap();
            (m.home, m.uid) = ("trash", 90);
            g.mail.get_mut(&entry(3)).unwrap().uid = 91;
            g.mail.get_mut(&entry(5)).unwrap().labels.clear();
            g.mail.get_mut(&entry(7)).unwrap().labels.insert("work".into());
        }
        let op = w.queue(1..=12, &MailAction::Move { collection: folder("work") });
        w.work();
        let undo = w.undo(op);
        w.server().mail.get_mut(&entry(9)).unwrap().labels = ["in".to_owned(), "work".to_owned()].into();
        w.work();
        vec![op, undo]
    });
    // Those that needed it went by themselves, and the others shared theirs.
    assert!(now.sign_ins < before.sign_ins, "{} and {}", now.sign_ins, before.sign_ins);
}
#[test]
fn a_change_the_server_never_makes_is_told_as_before() {
    let (now, _) = alike("stubborn", 10, |w| {
        w.server().stubborn = Some(entry(4));
        let op = w.queue(1..=10, &MailAction::Archive);
        w.work();
        vec![op]
    });
    assert_eq!(now.there().values().filter(|m| m.labels.contains("in")).count(), 1);
}
#[test]
fn a_server_that_takes_no_sets_gets_one_at_a_time() {
    for (trouble, sign_ins) in [(Trouble::Refused, 11), (Trouble::Unsupported, 11)] {
        let mut w = world("refused", 10, true);
        w.server().trouble = trouble;
        let op = w.queue(1..=10, &MailAction::Archive);
        assert_eq!(w.work(), sign_ins, "{trouble:?}");
        assert!(w.ends(op).iter().all(|(_, state, _)| state == "applied"));
        assert!(w.there().values().all(|m| !m.labels.contains("in")));
    }
}
#[test]
fn a_lost_connection_loses_nothing_and_never_blocks_the_queue() {
    // The last two go on failing for longer than a set is tried.
    for trouble in [Trouble::Before(1), Trouble::After(1), Trouble::Before(9), Trouble::After(9)] {
        let mut w = world("lost", 10, true);
        w.server().trouble = trouble;
        let op = w.queue(1..=10, &MailAction::Archive);
        w.work();
        assert!(w.ends(op).iter().all(|(_, state, _)| state == "applied"), "{trouble:?}");
        // And it can be undone, whole.
        let start = world("lost-start", 10, true);
        w.server().trouble = trouble;
        w.undo(op);
        w.work();
        assert_eq!((w.there(), w.here()), (start.there(), start.here()), "{trouble:?}");
    }
}
#[test]
fn undo_while_a_set_is_under_way_or_in_doubt_ends_where_it_began() {
    let start = world("undo-start", 8, true);
    for trouble in [Trouble::None, Trouble::Before(1), Trouble::After(1)] {
        // In doubt: the answer was lost, then the person undid it.
        let mut w = world("undo", 8, true);
        w.server().trouble = trouble;
        let op = w.queue(1..=8, &MailAction::Archive);
        assert!(w.step());
        w.undo(op);
        assert!(w.work() <= 2, "{trouble:?}");
        assert_eq!((w.there(), w.here()), (start.there(), start.here()), "{trouble:?}");
        // Under way: undone between the claim and the answer.
        let mut w = world("undo", 8, true);
        w.server().trouble = trouble;
        let op = w.queue(1..=8, &MailAction::Archive);
        let found = w.store.next_set(A, MOST, &w.sets.alone).unwrap().unwrap();
        let (change, jobs, members) = take(&mut w.store, found).unwrap();
        w.undo(op);
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let result = rt.block_on(w.server.apply_alike(change, members)).map_err(Fault::from);
        settle(&mut w.store, &mut w.sets, jobs, result).unwrap();
        w.work();
        assert_eq!((w.there(), w.here()), (start.there(), start.here()), "{trouble:?}");
    }
}
#[test]
fn an_app_that_stops_in_the_middle_goes_on_from_there() {
    for made in [false, true] {
        let mut w = world("stopped", 8, true);
        let op = w.queue(1..=8, &MailAction::Archive);
        let found = w.store.next_set(A, MOST, &w.sets.alone).unwrap().unwrap();
        let (change, _, members) = take(&mut w.store, found).unwrap();
        if made {
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            assert!(rt.block_on(w.server.apply_alike(change, members)).is_ok());
        }
        // The next start: what was being sent is in doubt, and nothing is remembered.
        w.store.init_outbox().unwrap();
        w.sets = Sets::default();
        assert_eq!(w.work(), 1);
        assert!(w.ends(op).iter().all(|(_, state, _)| state == "applied"));
        assert!(w.there().values().all(|m| !m.labels.contains("in")));
    }
}
#[test]
fn nothing_is_known_of_a_mail_when_no_connection_was_made() {
    let mut w = world("offline", 5, true);
    let op = w.queue(1..=5, &MailAction::Archive);
    for f in [Fault::Offline, Fault::AuthRequired] {
        let found = w.store.next_set(A, MOST, &w.sets.alone).unwrap().unwrap();
        let (_, jobs, _) = take(&mut w.store, found).unwrap();
        let (threads, failed) = settle(&mut w.store, &mut w.sets, jobs, Err(f)).unwrap();
        assert_eq!((threads.len(), failed), (0, Some(f)));
        assert!(w.ends(op).iter().all(|(_, state, _)| state == "queued"));
        assert!(w.sets.alone.is_empty() && w.sets.cut == 0);
    }
}
