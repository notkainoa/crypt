//! Reading what anybody can send: a panic there leaves that one mail unread and nothing else undone. It
//! still reaches the program's panic hook, which asks `catching` whether the program goes on. Every net in
//! the program is this one, or nets inside each other would answer for one another.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

thread_local! {
    static CATCHING: Cell<u32> = const { Cell::new(0) };
    /// A panic was taken as caught and hasn't reached its catch: another one now is a real failure.
    static UNWINDING: Cell<bool> = const { Cell::new(false) };
}

/// Whether a panic on this thread now is one `caught` catches (the panic hook asks, once per panic).
pub fn catching() -> bool {
    CATCHING.get() > 0 && !UNWINDING.replace(true)
}

/// `read`, None if it panicked. Only for work that leaves nothing half changed.
pub fn caught<T>(read: impl FnOnce() -> T) -> Option<T> {
    CATCHING.set(CATCHING.get() + 1);
    let before = UNWINDING.replace(false);
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).ok();
    UNWINDING.set(before);
    CATCHING.set(CATCHING.get() - 1);
    out
}

/// `caught`, remembered: what broke on this mail isn't read again in this run. A list is asked for all the
/// time, and each time it would break again. `mail` answers what was read, for what, and how much of it was
/// here: the rest may come and be read well. Asked only once something broke.
pub fn once<K: Hash, T>(mail: impl Fn() -> K, read: impl FnOnce() -> T) -> Option<T> {
    /// More than any mailbox has; past it they are tried again.
    const MOST: usize = 4096;
    static BROKE: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());
    static ANY: AtomicBool = AtomicBool::new(false);
    let key = || {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        mail().hash(&mut h);
        h.finish()
    };
    let broke = || BROKE.lock().unwrap_or_else(PoisonError::into_inner);
    if ANY.load(Ordering::Relaxed) {
        let key = key();
        if broke().contains(&key) {
            return None;
        }
    }
    let out = caught(read);
    if out.is_none() {
        let key = key();
        let mut broke = broke();
        if broke.len() >= MOST {
            broke.clear();
        }
        broke.insert(key);
        ANY.store(true, Ordering::Relaxed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_breaks_is_caught_and_said_to_be_once() {
        assert!(!catching());
        assert_eq!(caught(|| caught(|| 1)), Some(Some(1)));
        let mut asked = (false, false);
        assert_eq!(caught(|| asked = (catching(), catching())), Some(()));
        assert_eq!(asked, (true, false), "a second panic before the first is caught ends the program");
        assert_eq!(caught(|| -> u8 { panic!("made up") }), None);
        assert!(!catching(), "nothing is caught any more");
    }

    /// One net inside another, as a row's facts are read inside the reader's own.
    #[test]
    fn nets_inside_each_other_answer_as_one() {
        let mut asked = Vec::new();
        caught(|| {
            // Two in a row without a catch between them: the second is real, whichever net asks.
            caught(|| asked.extend([catching(), catching()]));
            // The inner one was caught: another one now is caught as well.
            asked.push(catching());
        });
        assert_eq!(asked, [true, false, true]);
    }

    #[test]
    fn what_broke_is_not_read_again() {
        let mut reads = 0;
        for _ in 0..3 {
            assert_eq!(once(|| ("test", "breaks", 7), || -> u8 { reads += 1; panic!("made up") }), None);
        }
        assert_eq!(reads, 1);
        assert_eq!(once(|| ("test", "breaks", 482), || 1), Some(1), "more of it is here now");
        assert_eq!(once(|| ("test", "reads"), || 1), Some(1));
        assert_eq!(once(|| ("test", "reads"), || 2), Some(2), "only what broke is remembered");
    }
}
