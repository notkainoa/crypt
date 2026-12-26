//! The engine's own log (round 9): what it chose to go on past. Before this, a result thrown
//! away left no trace. Bounded (the last 256 lines in memory), never message text, addresses or
//! secrets: a short "what" and the error's kind. INBOX_LOG=1 copies each line to stderr, as the
//! service does always (`mirror_to_stderr`): its stderr is the profile's service.log, which
//! feedback reads.
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub at_ms: i64,
    pub what: &'static str,
    pub detail: String,
}
static RING: Mutex<VecDeque<LogLine>> = Mutex::new(VecDeque::new());
const KEEP: usize = 256;
/// Every line to stderr too, from `mirror_to_stderr` on.
static MIRROR: AtomicBool = AtomicBool::new(false);
/// The last line copied and how many times it came again since, so one failure repeating in a
/// loop is one line and a count, not a full log.
static LAST: Mutex<Option<(&'static str, String, u64)>> = Mutex::new(None);

/// The service's: every line from now on goes to stderr as well (its service.log).
pub fn mirror_to_stderr() {
    MIRROR.store(true, Ordering::Relaxed);
}

/// Whether this process's lines go to stderr (`mirror_to_stderr`): in service.log already.
pub fn mirrored() -> bool {
    MIRROR.load(Ordering::Relaxed)
}

/// (`eprintln!` ends the thread when a line can't be written, as on a full disk.)
fn say(line: std::fmt::Arguments<'_>) {
    use std::io::Write as _;
    let _full = writeln!(std::io::stderr(), "{line}");
}

pub(crate) fn note(what: &'static str, detail: impl std::fmt::Display) {
    let line = LogLine { at_ms: jiff::Timestamp::now().as_millisecond(), what, detail: detail.to_string().chars().take(200).collect() };
    if MIRROR.load(Ordering::Relaxed) || std::env::var_os("INBOX_LOG").is_some_and(|v| v == "1") {
        let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
        match last.as_mut() {
            Some((what, detail, again)) if *what == line.what && *detail == line.detail => *again += 1,
            _ => {
                if let Some((what, _, again)) = last.take().filter(|(_, _, again)| *again > 0) {
                    say(format_args!("inbox-engine: {what}: repeated {again} more times"));
                }
                say(format_args!("inbox-engine: {}: {}", line.what, line.detail));
                *last = Some((line.what, line.detail.clone(), 0));
            }
        }
    }
    let mut r = RING.lock().unwrap_or_else(|p| p.into_inner());
    if r.len() >= KEEP {
        r.pop_front();
    }
    r.push_back(line);
}
/// Keep going, noting why: for a result whose failure changes nothing the caller can do.
pub(crate) fn ok_or_note<T, E: std::fmt::Display>(what: &'static str, r: Result<T, E>) -> Option<T> {
    match r {
        Ok(v) => Some(v),
        Err(e) => {
            note(what, e);
            None
        }
    }
}
/// The last lines, oldest first (for a diagnostics view or inboxctl log).
pub fn recent_log() -> Vec<LogLine> {
    RING.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect()
}
