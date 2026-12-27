//! The service's keeper: a small process that starts the service and, when a fault ends it, starts it
//! again. Nothing else would while the app's window is closed, and no mail would come until it's opened.
//!
//! It reads no mail and no settings. It goes when the service ends as it was asked to, or says that it
//! can't start; when somebody stops the service while it waits; and when its program file has been
//! replaced, so that no old version comes back.
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::service::{HELD, ended_by_a_fault};

/// Held by a profile's keeper for as long as it lives.
pub const LOCK: &str = "service.keeper.lock";
/// Asks a waiting keeper to start the service now; says by which build and program.
const NOW: &str = "service.now";
/// Asks the keeper to go: with the service of this process id, or while it waits.
const STOP: &str = "service.stop";
/// The ends by a fault that followed one another, for the window to tell of.
const ENDS: &str = "service.ends.json";
/// Set in the service that a keeper started: the keeper's process id.
pub const KEPT_BY: &str = "INBOX_KEPT_BY";
/// This many ends in a row are told of, and a window can't hurry the next start any more.
pub const MANY: u32 = 3;
/// Rust's exit code for a program whose main thread panicked.
const PANIC: i32 = 101;
/// How often a waiting keeper looks whether it's asked for something.
const LOOK: Duration = Duration::from_millis(200);

/// Ends by a fault that followed one another, each before the service had stood for a while.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Ends {
    pub count: u32,
    /// When the first and the last of them were (milliseconds since 1970).
    pub first_ms: i64,
    pub last_ms: i64,
    /// The last one's exit code; None for a signal.
    pub code: Option<i32>,
    /// How long the service had run before the last, in seconds.
    pub ran_s: u64,
    /// The build that it was: another one may have cured the fault.
    pub version: String,
}

/// What a keeper keeps, and how patiently.
pub struct Keeping<'a> {
    pub profile: &'a Path,
    /// The program, and what makes it the service.
    pub exe: PathBuf,
    pub args: Vec<std::ffi::OsString>,
    pub version: String,
    /// How long before the service is started again after this many ends in a row.
    pub wait: fn(u32) -> Duration,
    /// How long a service runs before the ends that came before it no longer count.
    pub stood: Duration,
    /// Told of each end by a fault.
    pub ended: &'a dyn Fn(&Ends),
}

/// One second, doubling, five minutes at most: a fault that comes back at every start costs little.
pub fn patiently(count: u32) -> Duration {
    Duration::from_secs(1 << count.saturating_sub(1).min(9)).min(Duration::from_secs(300))
}
/// See `Keeping::stood`.
pub const STOOD: Duration = Duration::from_secs(600);

/// Keeps the service until it is to end. The exit code: the service's own, or `HELD` when the profile has a
/// keeper already, which is asked to start its service now.
pub fn keep(k: &Keeping<'_>) -> i32 {
    let _lock = match lock(k.profile) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            hurry(k.profile, &k.version, &k.exe);
            return HELD;
        }
        Err(error) => {
            crate::say!("inbox: the keeper's lock could not be taken: {error}");
            return 1;
        }
    };
    // Left by whatever was asked of the last one.
    for left in [NOW, STOP] {
        let _none = fs::remove_file(k.profile.join(left));
    }
    if ends(k.profile).is_some_and(|ends| ends.version != k.version) {
        let _none = fs::remove_file(k.profile.join(ENDS));
    }
    let program = stamp(&k.exe);
    let watch = SignalWatch::start();
    let mut count = 0;
    loop {
        if watch.is_stopping() {
            return 0;
        }
        let began = Instant::now();
        let mut command = Command::new(&k.exe);
        // (Its output goes where the keeper's does: the service's log.)
        command.args(&k.args).env(KEPT_BY, std::process::id().to_string()).stdin(Stdio::null());
        inbox_platform::configure_detached(&mut command);
        let code = match command.spawn() {
            Ok(service) => {
                let pid = service.id();
                watch.track(pid);
                let code = match until_it_ends(k, service) {
                    Ok(code) => {
                        watch.clear();
                        code
                    }
                    Err(error) => {
                        watch.clear();
                        crate::say!("inbox: the service could not be waited for: {error}");
                        return 1;
                    }
                };
                if watch.is_stopping() {
                    return 0;
                }
                if !ended_by_a_fault(code) || asked_to_go(k.profile, Some(pid)) {
                    return code.filter(|_| !ended_by_a_fault(code)).unwrap_or(0);
                }
                // A panic before it ever listened: the next start would go the same way, and the window that
                // waits for it can have the mail itself (`EnsureError::Ended`).
                if count == 0 && code == Some(PANIC) && !crate::registration::is_of(k.profile, pid) {
                    return PANIC;
                }
                code
            }
            // What ended it (no memory left) may still be so: tried again like after any other end.
            Err(error) if count > 0 => {
                crate::say!("inbox: the service could not be started: {error}");
                None
            }
            Err(error) => {
                crate::say!("inbox: the service could not be started: {error}");
                return 1;
            }
        };
        if watch.is_stopping() {
            return 0;
        }
        count = if began.elapsed() >= k.stood { 1 } else { count + 1 };
        let now = now_ms();
        let ends = Ends {
            count,
            first_ms: ends(k.profile).filter(|_| count > 1).map_or(now, |before| before.first_ms),
            last_ms: now,
            code,
            ran_s: began.elapsed().as_secs(),
            version: k.version.clone(),
        };
        // Words that came while it ran were for that one, and it has gone. (A window asks again.)
        for old in [NOW, STOP] {
            let _none = fs::remove_file(k.profile.join(old));
        }
        let wait = (k.wait)(count);
        crate::say!("inbox: a fault ended the service ({}), {count} in a row: started again in {} s", words(code), wait.as_secs());
        note(k.profile, &ends);
        (k.ended)(&ends);
        if !waited(k, wait, count, &watch.stopping) {
            return 0;
        }
        if stamp(&k.exe) != program {
            crate::say!("inbox: the program has been replaced: this keeper goes");
            return 0;
        }
    }
}

/// Watches SIGTERM and SIGINT on Unix so ending the keeper alone also stops its detached service
/// cleanly instead of leaving the service running unguarded.
struct SignalWatch {
    stopping: Arc<AtomicBool>,
    child_pid: Arc<AtomicU32>,
    #[cfg(unix)]
    done: Option<tokio::sync::watch::Sender<bool>>,
    #[cfg(unix)]
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SignalWatch {
    fn start() -> Self {
        let stopping = Arc::new(AtomicBool::new(false));
        let child_pid = Arc::new(AtomicU32::new(0));
        #[cfg(unix)]
        let (done, thread) = {
            let (tx, mut rx) = tokio::sync::watch::channel(false);
            let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);
            let s = stopping.clone();
            let p = child_pid.clone();
            let thread = std::thread::Builder::new()
                .name("inbox-keeper-signal".into())
                .spawn(move || {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                        let _ready = ready_tx.send(());
                        return;
                    };
                    rt.block_on(async move {
                        use tokio::signal::unix::{SignalKind, signal};
                        let mut term = signal(SignalKind::terminate()).ok();
                        let mut int = signal(SignalKind::interrupt()).ok();
                        let _ready = ready_tx.send(());
                        let recv = async {
                            match (term.as_mut(), int.as_mut()) {
                                (Some(t), Some(i)) => tokio::select! { _ = t.recv() => {}, _ = i.recv() => {} },
                                (Some(t), None) => { let _sig = t.recv().await; }
                                (None, Some(i)) => { let _sig = i.recv().await; }
                                (None, None) => std::future::pending::<()>().await,
                            }
                        };
                        tokio::select! {
                            _ = rx.wait_for(|done| *done) => return,
                            () = recv => {
                                s.store(true, Ordering::Release);
                                forward_term(p.load(Ordering::Acquire));
                            }
                        }
                    });
                })
                .ok();
            if thread.is_some() {
                let _ready = ready_rx.recv();
            }
            (Some(tx), thread)
        };
        Self {
            stopping,
            child_pid,
            #[cfg(unix)]
            done,
            #[cfg(unix)]
            thread,
        }
    }

    fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    fn track(&self, pid: u32) {
        self.child_pid.store(pid, Ordering::Release);
        // Close the race where a signal arrived just before `track` stored the new child's PID.
        if self.is_stopping() {
            forward_term(pid);
        }
    }

    fn clear(&self) {
        self.child_pid.store(0, Ordering::Release);
    }
}

impl Drop for SignalWatch {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            if let Some(tx) = self.done.take() {
                let _sent = tx.send(true);
            }
            if let Some(thread) = self.thread.take() {
                let _done = thread.join();
            }
        }
    }
}

#[cfg(unix)]
fn forward_term(pid: u32) {
    if pid != 0
        && let Ok(raw) = i32::try_from(pid)
        && let Some(pid) = rustix::process::Pid::from_raw(raw)
    {
        let _sent = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
}

#[cfg(not(unix))]
fn forward_term(_pid: u32) {}

/// The service's exit code, once it has ended. When it has stood for a while, what came before no longer
/// counts, and the window is told so.
fn until_it_ends(k: &Keeping<'_>, mut service: std::process::Child) -> io::Result<Option<i32>> {
    let (ended, still_there) = mpsc::channel::<()>();
    let (record, stood) = (k.profile.join(ENDS), k.stood);
    let clock = std::thread::Builder::new().name("inbox-keeper-clock".into()).spawn(move || {
        if matches!(still_there.recv_timeout(stood), Err(mpsc::RecvTimeoutError::Timeout)) {
            let _none = fs::remove_file(record);
        }
    });
    let status = service.wait();
    drop(ended);
    // (Without a thread for it, the ends count on: the window's line stays a little longer.)
    let _done = clock.map(std::thread::JoinHandle::join);
    status.map(|status| code_of(&status))
}

/// Told to end by a signal (an update, a logout) before it could listen for one, it ended as it was asked to.
/// Any other signal is a fault, an end by the system among them: it may only have needed the memory.
fn code_of(status: &std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    if std::os::unix::process::ExitStatusExt::signal(status).is_some_and(|signal| matches!(signal, 1 | 2 | 15)) {
        return Some(0);
    }
    status.code()
}

/// Waits before the next start; false when the keeper is to go instead.
fn waited(k: &Keeping<'_>, wait: Duration, count: u32, stopping: &AtomicBool) -> bool {
    let until = Instant::now() + wait;
    while Instant::now() < until {
        if stopping.load(Ordering::Acquire) || asked_to_go(k.profile, None) {
            return false;
        }
        // A window wants the mail now. After many ends in a row it waits like everybody else: hurried each
        // time, the computer would do nothing else.
        if let Ok(asked) = fs::read_to_string(k.profile.join(NOW)) {
            let _taken = fs::remove_file(k.profile.join(NOW));
            if asked != signed(&k.version, &k.exe) {
                crate::say!("inbox: another build wants to start the service: this keeper goes");
                return false;
            }
            if count < MANY {
                return true;
            }
        }
        std::thread::sleep(LOOK.min(until.saturating_duration_since(Instant::now())));
    }
    !stopping.load(Ordering::Acquire) && !asked_to_go(k.profile, None)
}

/// Whether the profile has a keeper: it has a service, or starts one again before long.
pub fn is_there(profile: &Path) -> bool {
    File::open(profile.join(LOCK)).is_ok_and(|file| matches!(file.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
}

/// Asks a waiting keeper to start the service now.
pub fn hurry(profile: &Path, version: &str, exe: &Path) {
    let _asked = fs::write(profile.join(NOW), signed(version, exe));
}

/// Tells the keeper that the service with this process id is ended on purpose, or (None) to go if it waits.
/// Said before the service is told, so that nothing is started in between.
pub fn let_go(profile: &Path, service: Option<u32>) {
    if is_there(profile) {
        let _said = fs::write(profile.join(STOP), service.map_or_else(String::new, |pid| pid.to_string()));
    }
}

/// The service wasn't ended after all.
pub fn keep_on(profile: &Path) {
    let _none = fs::remove_file(profile.join(STOP));
}

/// The ends in a row that are still to be told of: none once the service has stood for a while.
pub fn ends(profile: &Path) -> Option<Ends> {
    serde_json::from_slice(&fs::read(profile.join(ENDS)).ok()?).ok()
}

/// Whether the keeper was asked to go: with this service, or without one.
fn asked_to_go(profile: &Path, service: Option<u32>) -> bool {
    let path = profile.join(STOP);
    let Ok(said) = fs::read_to_string(&path) else { return false };
    // While it waits, any word is meant for it.
    let meant = service.is_none_or(|pid| said == pid.to_string());
    if meant {
        let _taken = fs::remove_file(path);
    }
    meant
}

fn lock(profile: &Path) -> io::Result<Option<File>> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let file = options.open(profile.join(LOCK))?;
    // (Somebody who only looks whether there's a keeper holds it for a moment.)
    for _ in 0..5 {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    Ok(None)
}

fn note(profile: &Path, ends: &Ends) {
    let Ok(json) = serde_json::to_vec(ends) else { return };
    let (path, half) = (profile.join(ENDS), profile.join(format!("{ENDS}.tmp")));
    let written = fs::write(&half, json).and_then(|()| {
        #[cfg(windows)]
        return inbox_platform::atomic_replace(&half, &path);
        #[cfg(not(windows))]
        fs::rename(&half, &path)
    });
    if let Err(error) = written {
        crate::say!("inbox: the end of the service could not be noted: {error}");
    }
}

/// What tells one program file from the one that takes its place.
fn stamp(exe: &Path) -> Option<(u64, SystemTime)> {
    let file = fs::metadata(exe).ok()?;
    Some((file.len(), file.modified().ok()?))
}

fn signed(version: &str, exe: &Path) -> String {
    format!("{version}\n{}", exe.display())
}

/// An exit code as people look it up.
pub fn words(code: Option<i32>) -> String {
    match code {
        None => "a signal".to_owned(),
        Some(code) if code < 0 => format!("{code:#010x}"),
        Some(code) => format!("code {code}"),
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Not a test of its own: the service that the keepers below start. Takes the first line of the file that
    /// is named after --skip and ends with that code, by a fault, or stays until the file "go" is there.
    #[test]
    #[ignore = "the others start it as a program"]
    fn stand_in() {
        let Some(file) = std::env::args_os().skip_while(|a| a != "--skip").nth(1).map(PathBuf::from) else { return };
        let said = fs::read_to_string(&file).expect("its part");
        let (first, rest) = said.split_once('\n').unwrap_or((&said, ""));
        fs::write(&file, rest).expect("the rest");
        assert!(std::env::var(KEPT_BY).is_ok_and(|by| by.parse::<u32>().is_ok()));
        match first {
            "fault" => std::process::abort(),
            "stay" => {
                fs::write(file.with_file_name("stays"), std::process::id().to_string()).expect("said");
                // (Not for ever, should the test that says so have failed.)
                for _ in 0..3000 {
                    if file.with_file_name("go").exists() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                std::process::exit(crate::service::FAULT)
            }
            code => std::process::exit(code.parse().expect("a code")),
        }
    }

    struct Home(PathBuf);
    impl Home {
        fn new(name: &str) -> Home {
            let at = std::env::temp_dir().join(format!("aplos-keeper-{name}-{}", std::process::id()));
            let _left = fs::remove_dir_all(&at);
            fs::create_dir_all(&at).expect("a folder");
            Home(at)
        }
        /// Keeps a service that plays these parts, one after the other; the exit code, and what was told.
        fn keep(&self, parts: &[&str], wait: fn(u32) -> Duration, stood: Duration) -> (i32, Vec<Ends>) {
            fs::write(self.0.join("part"), parts.join("\n")).expect("the parts");
            let told = Mutex::new(Vec::new());
            let ended = |ends: &Ends| told.lock().unwrap().push(ends.clone());
            let args = ["--exact", "keeper::tests::stand_in", "--ignored", "--nocapture", "--skip"];
            let code = keep(&Keeping {
                profile: &self.0,
                exe: std::env::current_exe().expect("this program"),
                args: args.iter().map(Into::into).chain([self.0.join("part").into()]).collect(),
                version: "1".to_owned(),
                wait,
                stood,
                ended: &ended,
            });
            (code, told.into_inner().unwrap())
        }
        fn left(&self) -> usize {
            fs::read_to_string(self.0.join("part")).expect("the parts").lines().count()
        }
        fn has(&self, name: &str) -> bool {
            for _ in 0..1000 {
                if self.0.join(name).exists() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _gone = fs::remove_dir_all(&self.0);
        }
    }
    const LONG: Duration = Duration::from_secs(60);
    fn at_once(_: u32) -> Duration {
        Duration::ZERO
    }
    fn never(_: u32) -> Duration {
        LONG
    }

    #[test]
    fn a_service_that_a_fault_ends_is_started_again() {
        let home = Home::new("again");
        let (code, told) = home.keep(&["fault", "70", "101", "0", "fault"], at_once, LONG);
        assert_eq!((code, home.left()), (0, 1), "asked to end, it stays away");
        assert_eq!(told.iter().map(|e| e.count).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(told.windows(2).all(|two| two[0].first_ms == two[1].first_ms && two[0].last_ms <= two[1].last_ms));
        assert_eq!(told[1].code, Some(70));
        assert_eq!(ends(&home.0).as_ref(), told.last(), "for the window to tell of");
        assert!(!is_there(&home.0));
    }

    /// Its own words for why it can't start are passed on, and it isn't tried again.
    #[test]
    fn a_service_that_says_it_cant_start_isnt_started_again() {
        // (101: it panicked before it listened.)
        for code in [1, 73, crate::service::BUSY, HELD, PANIC] {
            let home = Home::new("cant");
            assert_eq!(home.keep(&[&code.to_string(), "fault"], at_once, LONG), (code, Vec::new()));
            assert_eq!(home.left(), 1);
        }
    }

    /// Only ends that follow one another count, and the window hears when the service stands.
    #[test]
    fn a_service_that_has_stood_starts_from_nothing() {
        let home = Home::new("stood");
        std::thread::scope(|s| {
            s.spawn(|| {
                assert!(home.has("stays") && home.has(ENDS));
                for _ in 0..1000 {
                    if ends(&home.0).is_none() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(ends(&home.0).is_none(), "nothing more to tell of");
                fs::write(home.0.join("go"), "").expect("go");
            });
            let (code, told) = home.keep(&["70", "70", "stay", "0"], at_once, Duration::from_secs(8));
            assert_eq!((code, told.iter().map(|e| e.count).collect::<Vec<_>>()), (0, vec![1, 2, 1]));
        });
    }

    /// What was said while the service ran, by a window that closed as it started or by another build, doesn't
    /// keep it from being started again.
    #[test]
    fn old_words_dont_end_a_keeper() {
        let home = Home::new("words");
        std::thread::scope(|s| {
            s.spawn(|| {
                assert!(home.has("stays"));
                let_go(&home.0, None);
                hurry(&home.0, "another", Path::new("elsewhere"));
                fs::write(home.0.join("go"), "").expect("go");
            });
            let a_moment = |_: u32| Duration::from_millis(500);
            let (code, told) = home.keep(&["stay", "5"], a_moment, LONG);
            assert_eq!((code, told.len(), home.left()), (5, 1, 0));
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_signal_to_end_is_no_fault() {
        use std::os::unix::process::ExitStatusExt as _;
        let ended = |signal| ended_by_a_fault(code_of(&std::process::ExitStatus::from_raw(signal)));
        assert!(![1, 2, 15].into_iter().any(ended) && [6, 9, 11].into_iter().all(ended));
    }

    /// Another build may have cured the fault: what the last one's service did isn't told of any more.
    #[test]
    fn the_ends_of_another_build_are_forgotten() {
        let home = Home::new("other");
        for (version, kept) in [("1", true), ("0", false)] {
            note(&home.0, &Ends { count: 5, first_ms: 1, last_ms: 2, code: Some(70), ran_s: 0, version: version.to_owned() });
            assert_eq!(home.keep(&["0"], at_once, LONG).0, 0);
            assert_eq!(ends(&home.0).is_some(), kept, "{version}");
        }
    }

    /// One that waits goes when it's told to; and so does one whose service is ended on purpose.
    #[test]
    fn a_keeper_that_is_let_go_starts_nothing_more() {
        let home = Home::new("waits");
        std::thread::scope(|s| {
            s.spawn(|| {
                assert!(home.has(ENDS));
                let_go(&home.0, None);
            });
            assert_eq!(home.keep(&["70", "70"], never, LONG).0, 0);
        });
        assert_eq!(home.left(), 1);
        let home = Home::new("purpose");
        std::thread::scope(|s| {
            s.spawn(|| {
                assert!(home.has("stays"));
                std::thread::sleep(Duration::from_millis(50));
                let_go(&home.0, fs::read_to_string(home.0.join("stays")).ok().and_then(|pid| pid.parse().ok()));
                fs::write(home.0.join("go"), "").expect("go");
            });
            assert_eq!(home.keep(&["stay", "70"], at_once, LONG), (0, Vec::new()));
        });
        assert_eq!(home.left(), 1);
    }

    /// A second keeper goes, and has the first one start its service now; another build's word ends it.
    #[test]
    fn a_waiting_keeper_is_hurried_by_its_own_build_alone() {
        let me = std::env::current_exe().expect("this program");
        for (version, code, left) in [("1", 5, 0), ("2", 0, 1)] {
            let home = Home::new("hurried");
            std::thread::scope(|s| {
                s.spawn(|| {
                    assert!(home.has(ENDS) && is_there(&home.0));
                    let nothing = |_: &Ends| {};
                    let second = Keeping { profile: &home.0, exe: me.clone(), args: Vec::new(), version: version.to_owned(), wait: never, stood: LONG, ended: &nothing };
                    assert_eq!(keep(&second), HELD);
                });
                assert_eq!(home.keep(&["70", "5"], never, LONG).0, code, "{version}");
            });
            assert_eq!(home.left(), left, "{version}");
        }
    }

    #[test]
    fn after_many_ends_nobody_can_hurry_it() {
        let home = Home::new("many");
        let after_two = |count: u32| if count < MANY { Duration::ZERO } else { Duration::from_millis(1500) };
        std::thread::scope(|s| {
            s.spawn(|| {
                while ends(&home.0).is_none_or(|e| e.count < MANY) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                hurry(&home.0, "1", &std::env::current_exe().expect("this program"));
            });
            let began = Instant::now();
            assert_eq!(home.keep(&["70", "70", "70", "0"], after_two, LONG).0, 0);
            assert!(began.elapsed() >= Duration::from_millis(1500));
        });
    }

    #[test]
    fn it_waits_longer_each_time_and_five_minutes_at_most() {
        let waits: Vec<u64> = (1..=11).map(|n| patiently(n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300]);
        assert_eq!(patiently(u32::MAX).as_secs(), 300);
    }

    #[test]
    fn stopping_flag_ends_a_waiting_keeper_at_once() {
        let home = Home::new("stopping-wait");
        let nothing = |_: &Ends| {};
        let k = Keeping {
            profile: &home.0,
            exe: std::env::current_exe().expect("this program"),
            args: Vec::new(),
            version: "1".to_owned(),
            wait: never,
            stood: LONG,
            ended: &nothing,
        };
        let stopping = AtomicBool::new(true);
        let began = Instant::now();
        assert!(!waited(&k, LONG, 1, &stopping));
        assert!(began.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "started as a child by ending_the_keeper_with_term_ends_its_service_too"]
    fn keeper_child_for_term_test() {
        let Some(dir) = std::env::args_os().skip_while(|a| a != "--skip").nth(1).map(PathBuf::from) else { return };
        let nothing = |_: &Ends| {};
        let args = ["--exact", "keeper::tests::stand_in", "--ignored", "--nocapture", "--skip"];
        let code = keep(&Keeping {
            profile: &dir,
            exe: std::env::current_exe().expect("this program"),
            args: args.iter().map(Into::into).chain([dir.join("part").into()]).collect(),
            version: "1".to_owned(),
            wait: at_once,
            stood: LONG,
            ended: &nothing,
        });
        std::process::exit(code);
    }

    #[cfg(unix)]
    #[test]
    fn ending_the_keeper_with_term_ends_its_service_too() {
        let home = Home::new("term-ends-service");
        fs::write(home.0.join("part"), "stay\n70").expect("parts");
        let mut child = Command::new(std::env::current_exe().expect("this program"))
            .args(["--exact", "keeper::tests::keeper_child_for_term_test", "--ignored", "--nocapture", "--skip"])
            .arg(&home.0)
            .spawn()
            .expect("spawn keeper");
        assert!(home.has("stays"), "service started");
        let service_pid: u32 = fs::read_to_string(home.0.join("stays")).expect("pid").trim().parse().expect("u32");
        forward_term(child.id());
        let until = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                break status;
            }
            assert!(Instant::now() < until, "keeper did not exit after SIGTERM");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "keeper exited with {status:?}");
        let pid = rustix::process::Pid::from_raw(i32::try_from(service_pid).expect("pid")).expect("pid");
        let until = Instant::now() + Duration::from_secs(5);
        while rustix::process::test_kill_process(pid).is_ok() {
            assert!(Instant::now() < until, "service {service_pid} kept running after keeper SIGTERM");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
