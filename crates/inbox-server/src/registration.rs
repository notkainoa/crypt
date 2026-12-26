//! The service's registration file: finding, starting and stopping it.
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::rand::{SecureRandom as _, SystemRandom};

/// The registration file's name in a profile.
const FILE: &str = "service.json";
/// Where a started service's output is kept.
const LOG: &str = "service.log";
/// How long a service may take to stop once asked, and how long one that holds the profile may go
/// without answering before it is taken for hung.
const STOPS: Duration = Duration::from_secs(10);
const SILENT: Duration = Duration::from_secs(10);
/// How long a hung service gets after each signal.
const SIGNALLED: Duration = Duration::from_secs(5);
/// How long the system may take to say which program a process runs.
#[cfg(not(any(target_os = "windows", target_os = "linux")))]
const TOLD: Duration = Duration::from_secs(5);

/// The service that owns a profile, as its registration file records it. (Its Debug leaves the
/// secret out.)
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Registration {
    /// 32 hex characters, fresh at every start.
    pub id: String,
    /// The version of the build running it.
    pub version: String,
    /// The wire protocol it speaks.
    pub protocol: u32,
    /// Where it listens: "http://127.0.0.1:<port>".
    pub url: String,
    /// The process running it.
    pub pid: u32,
    /// A local client's bearer secret: 43 base64url characters of 32 random bytes.
    pub secret: String,
    /// The process that started it and starts it again after a fault (`keeper`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keeper: Option<u32>,
}

impl std::fmt::Debug for Registration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registration").field("id", &self.id).field("version", &self.version).field("url", &self.url).field("pid", &self.pid).finish_non_exhaustive()
    }
}

/// What asking a profile's service through its registration file found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// A service of this build's version and protocol is running.
    Running(Registration),
    /// A service is running, but its version or protocol is not this build's.
    OtherVersion(Registration),
    /// Nothing answered.
    None,
}

/// Why a service could not be made running.
#[derive(Debug, thiserror::Error)]
pub enum EnsureError {
    #[error("The service could not be started.")]
    Spawn(#[source] io::Error),
    #[error("The service did not start in time.")]
    Timeout,
    /// Another program has the profile open.
    #[error("Another program has this mail open.")]
    Busy,
    /// It started and ended, with its exit code: it could not open the profile.
    #[error("The service ended as it started ({0:?}).")]
    Ended(Option<i32>),
    #[error("The service could not be stopped.")]
    Stop(#[source] io::Error),
}

/// Writes this process's registration for a profile, replacing the old one, and returns it.
pub fn register(profile: &Path, version: &str, url: &str) -> io::Result<Registration> {
    let random = SystemRandom::new();
    let mut id = [0u8; 16];
    random.fill(&mut id).map_err(|_| io::Error::other("no random bytes"))?;
    let mut secret = [0u8; 32];
    random.fill(&mut secret).map_err(|_| io::Error::other("no random bytes"))?;
    let registration = Registration {
        id: hex(&id),
        version: version.to_owned(),
        protocol: crate::PROTOCOL,
        url: url.to_owned(),
        pid: std::process::id(),
        secret: URL_SAFE_NO_PAD.encode(secret),
        keeper: std::env::var(crate::keeper::KEPT_BY).ok().and_then(|pid| pid.parse().ok()),
    };
    let json = serde_json::to_vec(&registration).map_err(io::Error::other)?;
    let path = profile.join(FILE);
    // A fresh file beside the old one, renamed into place: a reader sees one registration or
    // the other, never half of either. It is readable only by its owner from the moment it
    // exists.
    let temp = profile.join(format!("{FILE}.{}.tmp", registration.id));
    let written = (|| -> io::Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(&json)?;
        file.sync_all()?;
        #[cfg(windows)]
        {
            // Shut first: Windows sets its ACLs and replaces the old file by name.
            drop(file);
            inbox_platform::restrict_owner_file(&temp)?;
            inbox_platform::atomic_replace(&temp, &path)
        }
        #[cfg(unix)]
        {
            fs::rename(&temp, &path)
        }
    })();
    if written.is_err() {
        let _ignored = fs::remove_file(&temp);
    }
    written?;
    Ok(registration)
}

/// The service a profile's registration file names; None when there is none to trust. A service
/// holds its lock for as long as it runs, writes the file after it listens and takes the file away
/// before it stops listening: while the lock is held and the process the file names is there, the
/// file is a running service's, and its port nobody else's. One left by a service that was killed is
/// not trusted (another program may be listening at that port by now), not even while the next
/// service has taken the lock and not yet removed it.
pub fn read(profile: &Path) -> Option<Registration> {
    if !matches!(held(profile), Lock::Held) {
        return None;
    }
    read_file(profile).ok().flatten().filter(|registration| process(registration).is_some())
}

/// What a profile's registration file names when nothing has answered: the process of a service
/// whose lock is held, a process a lock that can't be read leaves unknown, or none. The secret and
/// URL are not given, so neither can leave here.
pub enum Unanswered {
    /// The lock is held and the file names this living process.
    NotAnswering(u32),
    /// The lock can't be read, and the file names this living process.
    Unknown(u32),
    /// No registration, or no living process named.
    None,
}

/// What the profile's registration file names, and what its lock says of it.
pub fn unanswered(profile: &Path) -> Unanswered {
    let lock = held(profile);
    let named = read_file(profile).ok().flatten().filter(|registration| process(registration).is_some()).map(|registration| registration.pid);
    match (lock, named) {
        (Lock::Held, Some(pid)) => Unanswered::NotAnswering(pid),
        (Lock::Unknown, Some(pid)) => Unanswered::Unknown(pid),
        _ => Unanswered::None,
    }
}

/// The process a registration names, while there is one of this user's.
#[cfg(unix)]
fn process(registration: &Registration) -> Option<rustix::process::Pid> {
    let pid = rustix::process::Pid::from_raw(i32::try_from(registration.pid).ok()?)?;
    rustix::process::test_kill_process(pid).ok().map(|()| pid)
}

/// The process a registration names, while there is one.
#[cfg(windows)]
fn process(registration: &Registration) -> Option<u32> {
    inbox_platform::process_alive(registration.pid).then_some(registration.pid)
}

/// Whether the service with this process id got as far as to register, whether or not it still runs.
pub(crate) fn is_of(profile: &Path, pid: u32) -> bool {
    matches!(read_file(profile), Ok(Some(registration)) if registration.pid == pid)
}

/// What the registration file says, None when there is none or it is not one (or others could read
/// its secret). An error is a file that could not be read: it says nothing either way.
fn read_file(profile: &Path) -> io::Result<Option<Registration>> {
    let path = profile.join(FILE);
    let metadata = match fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
            return Ok(None);
        }
    }
    #[cfg(windows)]
    {
        if !metadata.is_file() || !inbox_platform::is_owner_only(&path)? {
            return Ok(None);
        }
    }
    match fs::read_to_string(&path) {
        Ok(text) => Ok(serde_json::from_str(&text).ok()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether a service holds the profile's lock now: it does, it doesn't, or the file can't be
/// opened, which says neither.
enum Lock {
    Held,
    Free,
    Unknown,
}

/// What the profile's lock file says now. Asked by trying for it and letting it go: a service
/// starting in that moment tries again (service_lock). A file that can't be opened is free only
/// when it isn't there.
fn held(profile: &Path) -> Lock {
    match fs::File::open(profile.join(crate::service::LOCK)) {
        Ok(file) if matches!(file.try_lock_shared(), Err(fs::TryLockError::WouldBlock)) => Lock::Held,
        Ok(_) => Lock::Free,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Lock::Free,
        Err(_) => Lock::Unknown,
    }
}

/// Whether a profile's registration file still names this registration. A file that can't be read
/// now (no more files may be open) is no sign that it doesn't.
pub fn still_ours(profile: &Path, registration: &Registration) -> bool {
    match read_file(profile) {
        Ok(current) => current.is_some_and(|current| current.id == registration.id),
        Err(_) => true,
    }
}

/// Removes whatever registration a profile has: the service that holds its lock has not written its
/// own yet, so what is there was left by one that was killed.
pub fn remove_left(profile: &Path) -> io::Result<()> {
    match fs::remove_file(profile.join(FILE)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Removes a profile's registration file if it is still this registration's.
pub fn remove_if_ours(profile: &Path, registration: &Registration) -> io::Result<()> {
    if read_file(profile)?.is_none_or(|current| current.id != registration.id) {
        return Ok(());
    }
    match fs::remove_file(profile.join(FILE)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// What a profile's registration file leads to, asked on a plain thread: the waits are a 300 ms
/// loopback connect and one-second read and write timeouts.
pub fn find(profile: &Path, version: &str, protocol: u32) -> Found {
    let Some(registration) = read(profile) else { return Found::None };
    let Some(answer) = info(&registration) else { return Found::None };
    if !answer.local {
        return Found::None;
    }
    if answer.version == version && answer.protocol == protocol {
        Found::Running(registration)
    } else {
        Found::OtherVersion(registration)
    }
}

/// Stops the service a registration names, then waits up to ten seconds for its port to stop
/// accepting; a service that is already gone counts as stopped. One that is hung, and so doesn't
/// hear that it should, is ended when it runs `exe` (the program whose service it is).
pub fn stop(profile: &Path, registration: &Registration, exe: Option<&Path>) -> io::Result<()> {
    crate::keeper::let_go(profile, Some(registration.pid));
    let stopped = stop_service(profile, registration, exe);
    if stopped.is_err() {
        crate::keeper::keep_on(profile);
    }
    stopped
}

fn stop_service(profile: &Path, registration: &Registration, exe: Option<&Path>) -> io::Result<()> {
    let address = address(&registration.url).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the registration's URL is not loopback"))?;
    let asked = request(address, &registration.secret, "POST", "/api/service/stop");
    let sent = !matches!(&asked, Sent::Unsent);
    if let Sent::Answered(status, _) = asked
        && status != 200
    {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the service refused to stop"));
    }
    let deadline = Instant::now() + STOPS;
    while Instant::now() < deadline {
        // Windows takes about 2 s to refuse a connection to a closed local port, longer than each
        // try below waits, so there a service whose process is gone has stopped. (Not its lock: one
        // that can't be opened isn't known to be free.)
        #[cfg(windows)]
        if process(registration).is_none() {
            return Ok(());
        }
        match TcpStream::connect_timeout(&address, Duration::from_millis(300)) {
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => return Ok(()),
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    if exe.is_some_and(|exe| end(profile, registration, exe)) {
        return Ok(());
    }
    let reason = if sent { "the service did not stop; it has been asked to and may stop if it resumes" } else { "the service did not stop" };
    Err(io::Error::new(io::ErrorKind::TimedOut, reason))
}

/// Ends a service that didn't stop when asked: told to, then made to. Only while it holds the
/// profile's lock, the process its registration names is there and runs this very program: whenever
/// one of these isn't so, or can't be told, nothing is signalled. True: it is gone.
fn end(profile: &Path, registration: &Registration, exe: &Path) -> bool {
    // Its successor may be waiting for the lock: it needn't be seen free.
    let gone = || matches!(held(profile), Lock::Free) || process(registration).is_none();
    // A service is ended only while its lock is surely held: a lock file that can't be opened is
    // not known to be, and nothing is signalled then.
    let surely_held = || matches!(held(profile), Lock::Held);
    #[cfg(unix)]
    {
        use rustix::process::{Signal, kill_process};
        for signal in [Signal::TERM, Signal::KILL] {
            if gone() {
                return true;
            }
            if !surely_held() {
                return false;
            }
            // One that heard the first may have taken its registration away already.
            let its_own = read_file(profile).is_ok_and(|current| current.is_none_or(|current| current.id == registration.id));
            let Some(pid) = process(registration).filter(|_| its_own && runs(registration.pid, exe)) else { return false };
            crate::say!("inbox: the service (process {}) is hung: {}", registration.pid, if signal == Signal::TERM { "told to end" } else { "ended" });
            if kill_process(pid, signal).is_err() {
                return false;
            }
            let until = Instant::now() + SIGNALLED;
            while Instant::now() < until {
                if gone() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        gone()
    }
    #[cfg(windows)]
    {
        // Windows has one way to end a process, so there is one try.
        if gone() {
            return true;
        }
        if !surely_held() {
            return false;
        }
        let its_own = read_file(profile).is_ok_and(|current| current.is_none_or(|current| current.id == registration.id));
        if !(its_own && runs(registration.pid, exe)) {
            return false;
        }
        crate::say!("inbox: the service (process {}) is hung: ended", registration.pid);
        if !inbox_platform::terminate_process(registration.pid) {
            return false;
        }
        let until = Instant::now() + SIGNALLED;
        while Instant::now() < until {
            if gone() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        gone()
    }
}

/// Whether a process runs a program, as the system has it: a process's own word for its name would
/// do for nothing. False when it can't be told.
fn runs(pid: u32, exe: &Path) -> bool {
    let program = program_of(pid).and_then(|program| program.canonicalize().ok());
    program.is_some_and(|program| exe.canonicalize().is_ok_and(|exe| exe == program))
}

/// The file a process was started from.
fn program_of(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    return inbox_platform::process_exe(pid);
    #[cfg(target_os = "linux")]
    return fs::read_link(format!("/proc/{pid}/exe")).ok();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        // The first of the files it has mapped as a program's.
        let mut lsof = std::process::Command::new("/usr/sbin/lsof");
        lsof.args(["-w", "-a", "-d", "txt", "-Fn", "-p", &pid.to_string()]);
        let mut asked = lsof.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let mut said = asked.stdout.take()?;
        let reading = std::thread::spawn(move || {
            let mut text = String::new();
            said.read_to_string(&mut text).ok().map(|_| text)
        });
        let until = Instant::now() + TOLD;
        while !reading.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let in_time = reading.is_finished();
        if !in_time {
            let _ended = asked.kill();
        }
        let _ended = asked.wait();
        let text = reading.join().ok().flatten().filter(|_| in_time)?;
        let mut lines = text.lines();
        if lines.next()? != format!("p{pid}") {
            return None;
        }
        lines.find_map(|line| line.strip_prefix('n')).map(PathBuf::from)
    }
}

/// Starts `exe` with `args` for a profile, detached from the caller: no input, output appended
/// to the profile's service log, its own process group and the root as its working directory.
fn spawn(exe: &Path, profile: &Path, args: &[OsString]) -> io::Result<std::process::Child> {
    let log = profile.join(LOG);
    let mut options = fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&log)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    inbox_platform::restrict_owner_file(&log)?;
    if file.metadata()?.len() > 4 * 1024 * 1024 {
        file.set_len(0)?;
    }
    let stdout = file.try_clone()?;
    let stderr = file;
    let mut command = std::process::Command::new(exe);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::from(stdout)).stderr(Stdio::from(stderr));
    // (The app may itself have been opened by a service that has a keeper.)
    command.env_remove(crate::keeper::KEPT_BY);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.current_dir("/").process_group(0);
    }
    #[cfg(windows)]
    inbox_platform::configure_detached(&mut command);
    command.spawn()
}

/// Finds or starts the profile's service and waits for it to answer as this build: a service of
/// another version is stopped first, as is one that holds the profile and hasn't answered for a
/// while, and `limit` bounds the whole wait but for that. A service that says it can't open the
/// profile ends the wait at once; one that found the last service still letting the profile go is
/// started again. Where a keeper waits to start one, it's asked to do so now.
pub fn ensure(exe: &Path, profile: &Path, version: &str, protocol: u32, args: &[OsString], limit: Duration) -> Result<Registration, EnsureError> {
    let mut deadline = Instant::now() + limit;
    let mut child: Option<std::process::Child> = None;
    let mut again = Instant::now();
    // The service that holds the profile and doesn't answer, and since when.
    let mut silent: Option<(String, Instant)> = None;
    loop {
        match find(profile, version, protocol) {
            Found::Running(registration) => {
                // One started while that one was slow to answer waits for the profile: it would take
                // it once that one is stopped.
                if let Some(child) = child.as_mut().filter(|child| child.id() != registration.pid && Some(child.id()) != registration.keeper) {
                    let _ended = child.kill();
                }
                reap(child);
                return Ok(registration);
            }
            Found::OtherVersion(other) => stop(profile, &other, Some(exe)).map_err(EnsureError::Stop)?,
            Found::None => match read(profile) {
                Some(registration) => {
                    let since = silent.take().filter(|(id, _)| *id == registration.id).map_or_else(Instant::now, |(_, since)| since);
                    if since.elapsed() < SILENT {
                        silent = Some((registration.id, since));
                    } else {
                        stop(profile, &registration, Some(exe)).map_err(EnsureError::Stop)?;
                        // Its successor's time begins now.
                        deadline = deadline.max(Instant::now() + SILENT);
                    }
                }
                None => silent = None,
            },
        }
        match child.as_mut().map(std::process::Child::try_wait) {
            Some(Ok(Some(status))) => {
                child = None;
                match status.code() {
                    Some(0 | crate::service::HELD) => again = Instant::now() + Duration::from_millis(150),
                    Some(crate::service::BUSY) => return Err(EnsureError::Busy),
                    code => return Err(EnsureError::Ended(code)),
                }
            }
            Some(Ok(None)) => {}
            Some(Err(error)) => return Err(EnsureError::Spawn(error)),
            None if Instant::now() >= again && crate::keeper::is_there(profile) => {
                // (After many ends in a row it isn't to be hurried.)
                if crate::keeper::ends(profile).is_none_or(|ends| ends.count < crate::keeper::MANY || ends.version != version) {
                    crate::keeper::hurry(profile, version, exe);
                }
                again = Instant::now() + Duration::from_secs(1);
            }
            None if Instant::now() >= again => child = Some(spawn(exe, profile, args).map_err(EnsureError::Spawn)?),
            None => {}
        }
        if Instant::now() >= deadline {
            reap(child);
            return Err(EnsureError::Timeout);
        }
        // (A keeper that waits starts its service in its own time.)
        std::thread::sleep(Duration::from_millis(if child.is_none() && crate::keeper::is_there(profile) { 250 } else { 20 }));
    }
}

/// The service outlives whoever started it; a thread takes its exit status so it is never a
/// zombie.
fn reap(child: Option<std::process::Child>) {
    if let Some(mut child) = child {
        let _ignored = std::thread::spawn(move || {
            let _ignored = child.wait();
        });
    }
}

/// The loopback address a registration's URL names, and nothing else: a file that points
/// anywhere else is not this computer's service.
pub(crate) fn address(url: &str) -> Option<SocketAddr> {
    let port = url.strip_prefix("http://127.0.0.1:")?;
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(SocketAddr::from(([127, 0, 0, 1], port.parse().ok()?)))
}

/// What came of one request to the service: it answered, it was sent and didn't, or it was never
/// sent (it could not connect, or the write failed).
enum Sent {
    Answered(u16, Vec<u8>),
    Unanswered,
    Unsent,
}

/// One hand-written HTTP/1.1 request to the service: it is on this computer, so a client
/// dependency buys nothing. Answered at most 64 KiB.
fn request(address: SocketAddr, secret: &str, method: &str, path: &str) -> Sent {
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(300)) else { return Sent::Unsent };
    if stream.set_read_timeout(Some(Duration::from_secs(1))).is_err() || stream.set_write_timeout(Some(Duration::from_secs(1))).is_err() {
        return Sent::Unsent;
    }
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {secret}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        address.port()
    );
    if stream.write_all(head.as_bytes()).is_err() {
        return Sent::Unsent;
    }
    let mut response = Vec::new();
    if stream.take(65537).read_to_end(&mut response).is_err() || response.len() > 65536 {
        return Sent::Unanswered;
    }
    let Some(split) = response.windows(4).position(|w| w == b"\r\n\r\n") else { return Sent::Unanswered };
    let status = std::str::from_utf8(&response[..split]).ok().and_then(|head| head.lines().next()).and_then(|line| line.split(' ').nth(1)).and_then(|status| status.parse().ok());
    status.map_or(Sent::Unanswered, |status| Sent::Answered(status, response[split + 4..].to_vec()))
}

/// The three fields of /api/info this module reads; the rest of its answer is not its business.
#[derive(serde::Deserialize)]
struct Info {
    version: String,
    protocol: u32,
    local: bool,
}

/// /api/info's answer for a registration, authenticated with its secret.
fn info(registration: &Registration) -> Option<Info> {
    let address = address(&registration.url)?;
    let Sent::Answered(status, body) = request(address, &registration.secret, "GET", "/api/info") else { return None };
    if status != 200 {
        return None;
    }
    serde_json::from_slice(&body).ok()
}

/// Lowercase hex, as an id is written.
fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(DIGITS[(byte >> 4) as usize] as char);
        text.push(DIGITS[(byte & 0xf) as usize] as char);
    }
    text
}
