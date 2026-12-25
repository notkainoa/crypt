//! The idle scrub in a running engine: damage in a table nobody reads is found, reported and
//! repaired. The engine runs in a process of its own (this test program again), since the test
//! switch is an environment variable and a damaged store is noted for the whole process.
#![allow(clippy::expect_used, clippy::unwrap_used)]
use inbox_api::Event;
use inbox_engine::{Engine, NetworkPath, Options, RepairProgress};
use inbox_source as s;
use inbox_store::{
    Store,
    salvage::{LAST_CHECK, check_table},
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const PROFILE: &str = "SCRUB_TEST_PROFILE";
const TEST: &str = "damage_nobody_reads_is_found_reported_and_repaired";
/// Kept by label_undo alone, which only undoing a label's change reads.
const MARK: &[u8] = b"scrub-mark-in-one-page";

struct Profile(PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
    }
}

/// A made-up profile whose page of label_undo is damaged.
fn damaged(name: &str) -> Profile {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = Profile(std::env::temp_dir().join(format!(
        "inbox-engine-idle-scrub-{name}-{}-{stamp}",
        std::process::id()
    )));
    let mut store = Store::create(&dir.0, None, true).expect("create");
    store.init_credentials().expect("credentials");
    store.init_google().expect("google");
    store.init_outbox().expect("outbox");
    store.init_submissions().expect("submissions");
    store.init_attachments().expect("attachments");
    store.init_search().expect("search");
    store.init_local_journal().expect("journal");
    store.enable_projection(0).expect("projection");
    store
        .register(&s::Discovery {
            account: "a".into(),
            name: "Made up".into(),
            source_kind: "synthetic".into(),
            identity: s::Actor {
                name: "Me".into(),
                endpoint: Some("me@example.test".into()),
            },
            mark_hue: 0.5,
            filing: s::Filing::Labels,
            capabilities: vec![],
            stream: "main".into(),
            collections: vec![],
            label_colors: vec![],
        })
        .expect("register");
    store
        .label_renamed(
            "a",
            "a:label",
            std::str::from_utf8(MARK).unwrap(),
            "After",
            None,
            1,
        )
        .expect("rename");
    store.checkpoint().expect("checkpoint");
    drop(store);
    assert!(check_table(&dir.0, "label_undo").expect("check"));

    let file = dir.0.join("inbox.sqlite");
    let mut bytes = std::fs::read(&file).expect("read");
    let page = usize::from(u16::from_be_bytes([bytes[16], bytes[17]]));
    let at: Vec<usize> = bytes
        .windows(MARK.len())
        .enumerate()
        .filter(|(_, w)| *w == MARK)
        .map(|(i, _)| i / page * page)
        .collect();
    assert_eq!(at.len(), 1, "one page holds the mark");
    bytes[at[0]] = 0xff;
    std::fs::write(&file, bytes).expect("write");
    assert!(!check_table(&dir.0, "label_undo").expect("check"));
    // The daily check at the start was just done: what is found, the scrub found.
    std::fs::write(dir.0.join(LAST_CHECK), b"").expect("stamp");
    dir
}

/// The engine on that profile until it has repaired it, or for `wait`: what it said.
fn run(dir: &Path, wait: Duration) -> Vec<String> {
    let mut o = Options::new(dir);
    o.fixture = true;
    o.demo = false;
    o.prefetch = false;
    o.automatic_sync = false;
    o.network_path = NetworkPath::Offline;
    let mut engine = Engine::start(o, || {}).expect("start");
    let mut repairs = engine.subscribe_repair();
    let (mut said, mut ready) = (vec![], false);
    let end = Instant::now() + wait;
    while Instant::now() < end {
        while let Some(e) = engine.try_event() {
            match e {
                Event::Ready => ready = true,
                Event::StartupFailed(f) => panic!("start failed: {f:?}"),
                _ => {}
            }
        }
        match repairs.try_recv() {
            Ok(RepairProgress::Repairing) => said.push("repairing".into()),
            Ok(RepairProgress::Repaired(r)) => {
                said.push(format!(
                    "repaired {}",
                    r.tables
                        .iter()
                        .map(|t| t.0.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                ));
                break;
            }
            Ok(RepairProgress::Refused { kind }) => panic!("repair refused: {kind}"),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(ready);
    assert!(engine.stop_within(Duration::from_secs(20)));
    said
}

fn in_its_own_process(dir: &Path, scrub_now: bool) -> Vec<String> {
    let mut c = std::process::Command::new(std::env::current_exe().expect("exe"));
    c.args([TEST, "--exact", "--ignored", "--nocapture"])
        .env(PROFILE, dir)
        .env_remove("INBOX_TEST_SCRUB_NOW");
    if scrub_now {
        c.env("INBOX_TEST_SCRUB_NOW", "1");
    }
    let out = c.output().expect("run");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    text.lines()
        .filter_map(|l| l.split_once("said: ").map(|(_, s)| s.to_owned()))
        .collect()
}

#[test]
#[ignore = "checks nothing on a battery below half or in Low Power Mode, as the scrub itself: run on mains power"]
fn damage_nobody_reads_is_found_reported_and_repaired() {
    if let Some(dir) = std::env::var_os(PROFILE) {
        let wait = if std::env::var_os("INBOX_TEST_SCRUB_NOW").is_some() {
            60
        } else {
            5
        };
        println!();
        for s in run(Path::new(&dir), Duration::from_secs(wait)) {
            println!("said: {s}");
        }
        return;
    }
    // Without the scrub nothing meets the damage.
    let dir = damaged("unread");
    assert!(in_its_own_process(&dir.0, false).is_empty());
    assert!(!check_table(&dir.0, "label_undo").expect("check"));

    let dir = damaged("scrubbed");
    assert_eq!(
        in_its_own_process(&dir.0, true),
        ["repairing", "repaired label_undo"]
    );
    assert!(check_table(&dir.0, "label_undo").expect("check"));
}
