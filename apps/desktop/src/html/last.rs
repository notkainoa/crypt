//! Which message was being prepared as the app ended, so that one that ends it can't do so at every
//! start: the top of the list is prepared ahead, before anybody opens it, and running out of memory or
//! of stack is no panic that could be caught.
//!
//! Each preparing thread notes the message it's at in a small file of the profile, and empties it when
//! it's done; quitting empties it too. What is still noted at the next start was being prepared as the app
//! ended. That may have been chance (a power cut, a kill), so the first time it's only not prepared ahead
//! any more, and is laid out as ever when it's opened. If that ends the app again, it shows as its text.
//! It's forgotten once it was prepared well, and by another build, which may have the cure.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The thread a message is prepared on.
#[derive(Clone, Copy)]
pub(super) enum On {
    Open,
    Ahead,
}
const NOTES: [&str; 2] = ["html-preparing", "html-preparing-ahead"];
const ENDED: &str = "html-ended";
/// More than this many, and it isn't the messages.
const MOST: usize = 100;

/// Notes nothing before `begin`: a run without a window may look at a profile the app has open.
#[derive(Default)]
pub(super) struct Last {
    /// Each thread's note; none where it can't be emptied.
    notes: [Mutex<Option<Note>>; 2],
    ended: Mutex<Ended>,
    /// Whether there are any: nearly never, and asked for each message of each frame.
    any: AtomicBool,
    /// The app is quitting: nothing is noted any more.
    quitting: AtomicBool,
}
/// Held open once it's written: opening it anew for every message cost more than all the rest. Closed by
/// `quits`, also before a damaged mailbox's folder is renamed, which Windows refuses while a file in it is
/// open.
struct Note {
    path: PathBuf,
    file: Option<File>,
}
impl Note {
    fn write(&mut self, id: &str) {
        if self.file.is_none() && !id.is_empty() {
            self.file = File::create(&self.path).ok();
        }
        if let Some(f) = &mut self.file {
            let _noted = f.set_len(0).and_then(|()| if id.is_empty() { Ok(()) } else { f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(id.as_bytes())) });
        }
    }
}
/// The messages the app ended on, and how often.
#[derive(Default)]
struct Ended {
    times: HashMap<String, u8>,
    file: PathBuf,
    build: String,
}
impl Ended {
    fn keep(&self) {
        let _kept = if self.times.is_empty() {
            std::fs::remove_file(&self.file)
        } else {
            let lines: String = self.times.iter().map(|(id, n)| format!("{n} {id}\n")).collect();
            std::fs::write(&self.file, format!("{}\n{lines}", self.build))
        };
    }
}

fn hold<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Last {
    /// The app starts on this profile (which may not be there yet).
    pub(super) fn begin(&self, dir: &Path, build: &str) {
        let mut ended = Ended { times: HashMap::new(), file: dir.join(ENDED), build: build.to_owned() };
        if let Ok(kept) = std::fs::read_to_string(&ended.file) {
            let mut lines = kept.lines();
            if lines.next() == Some(build) {
                ended.times.extend(lines.filter_map(|l| l.split_once(' ')).filter_map(|(n, id)| Some((id.to_owned(), n.parse().ok()?))));
            }
        }
        // (Opened while it was being prepared ahead, one stands in both: the app ended on it once.)
        let mut noted: HashSet<String> = HashSet::new();
        for (name, slot) in NOTES.iter().zip(&self.notes) {
            let path = dir.join(name);
            let id = std::fs::read_to_string(&path).unwrap_or_default();
            // One that can't be emptied would be counted again at every start: then it isn't counted, and
            // nothing is noted this time.
            if !id.is_empty() && std::fs::write(&path, "").is_err() {
                continue;
            }
            *hold(slot) = Some(Note { path, file: None });
            if !id.is_empty() && !id.contains(['\n', '\r']) {
                noted.insert(id);
            }
        }
        let more = !noted.is_empty();
        for id in noted {
            let times = ended.times.entry(id).or_default();
            *times = times.saturating_add(1);
        }
        if ended.times.len() > MOST {
            ended.times.clear();
        }
        self.any.store(!ended.times.is_empty(), Relaxed);
        if more {
            ended.keep();
        }
        *hold(&self.ended) = ended;
    }
    fn times(&self, id: &str) -> u8 {
        if !self.any.load(Relaxed) {
            return 0;
        }
        hold(&self.ended).times.get(id).copied().unwrap_or(0)
    }
    /// The app ended while it was being prepared: not ahead any more.
    pub(super) fn not_ahead(&self, id: &str) -> bool {
        self.times(id) > 0
    }
    /// And again: only its text.
    pub(super) fn as_text(&self, id: &str) -> bool {
        self.times(id) > 1
    }
    /// Prepares a message, noted while it lasts.
    pub(super) fn during<T, E>(&self, on: On, id: &str, prepare: impl FnOnce() -> (T, Result<(), E>)) -> T {
        self.note(on, id);
        let (done, went) = prepare();
        self.note(on, "");
        if went.is_ok() && self.times(id) > 0 {
            let mut ended = hold(&self.ended);
            ended.times.remove(id);
            self.any.store(!ended.times.is_empty(), Relaxed);
            ended.keep();
        }
        done
    }
    /// The app quits: a message left half prepared had no part in it.
    pub(super) fn quits(&self) {
        self.quitting.store(true, Relaxed);
        for note in &self.notes {
            if let Some(mut note) = hold(note).take() {
                note.write("");
            }
        }
    }
    fn note(&self, on: On, id: &str) {
        let mut note = hold(&self.notes[on as usize]);
        if self.quitting.load(Relaxed) {
            return;
        }
        if let Some(note) = &mut *note {
            note.write(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Profile(PathBuf);
    impl Profile {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("aplos-last-{name}-{}", std::process::id()));
            let _left = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a folder");
            Self(dir)
        }
        fn start(&self) -> Last {
            let last = Last::default();
            last.begin(&self.0, "build 1");
            last
        }
        /// The app ends while `id` is being prepared.
        fn ends_on(&self, on: On, id: &str) {
            self.start().note(on, id);
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }
    fn well(last: &Last, id: &str) {
        last.during(On::Open, id, || ((), Ok::<(), ()>(())));
    }

    /// First it's only not prepared ahead, then it shows as its text, and other messages have no part in it.
    #[test]
    fn a_message_that_ends_the_app_twice_shows_as_its_text() {
        let p = Profile::new("twice");
        p.ends_on(On::Ahead, "a:1");
        let last = p.start();
        assert!(last.not_ahead("a:1") && !last.as_text("a:1") && !last.not_ahead("a:2"));
        drop(last);
        // Started again without it, it isn't counted again.
        assert!(!p.start().as_text("a:1"));
        p.ends_on(On::Open, "a:1");
        assert!(p.start().as_text("a:1"));
    }

    /// An ordinary one that was only there by chance is laid out as ever when it's opened, and that is
    /// the end of it. So is one that couldn't be prepared but didn't end the app.
    #[test]
    fn a_message_prepared_well_is_forgotten() {
        let p = Profile::new("well");
        p.ends_on(On::Ahead, "a:1");
        let last = p.start();
        last.during(On::Open, "a:1", || ((), Err::<(), ()>(())));
        assert!(last.not_ahead("a:1"), "it failed: nothing is known of it yet");
        well(&last, "a:1");
        assert!(!last.not_ahead("a:1"));
        drop(last);
        assert!(!p.start().not_ahead("a:1"));
        assert!(!p.0.join(ENDED).exists());
    }

    /// Opened while it was still being prepared ahead, it's noted by both threads: that is once.
    #[test]
    fn one_end_counts_once() {
        let p = Profile::new("once");
        let last = p.start();
        last.note(On::Ahead, "a:1");
        last.note(On::Open, "a:1");
        drop(last);
        let last = p.start();
        assert!(last.not_ahead("a:1") && !last.as_text("a:1"));
    }

    /// The very first run: its folder is made only after the reader is.
    #[test]
    fn the_first_run_notes_too() {
        let p = Profile::new("first");
        std::fs::remove_dir_all(&p.0).expect("not there yet");
        let last = p.start();
        std::fs::create_dir_all(&p.0).expect("made");
        last.note(On::Ahead, "a:1");
        drop(last);
        assert!(p.start().not_ahead("a:1"));
    }

    #[test]
    fn a_quit_in_the_middle_counts_for_nothing() {
        let p = Profile::new("quit");
        let last = p.start();
        last.note(On::Ahead, "a:1");
        last.note(On::Open, "a:2");
        last.quits();
        // What a thread begins after that isn't noted.
        last.note(On::Open, "a:3");
        drop(last);
        let last = p.start();
        assert!(["a:1", "a:2", "a:3"].iter().all(|id| !last.not_ahead(id)));
    }

    #[test]
    fn another_build_tries_again() {
        let p = Profile::new("build");
        p.ends_on(On::Ahead, "a:1");
        p.ends_on(On::Open, "a:1");
        assert!(p.start().as_text("a:1"));
        let last = Last::default();
        last.begin(&p.0, "build 2");
        assert!(!last.not_ahead("a:1"));
    }

    /// A note that can be read but not emptied would be counted at every start: it isn't at all.
    #[test]
    fn a_note_that_stays_counts_for_nothing() {
        let p = Profile::new("stays");
        p.ends_on(On::Ahead, "a:1");
        let note = p.0.join(NOTES[1]);
        let mut may = std::fs::metadata(&note).expect("the note").permissions();
        may.set_readonly(true);
        std::fs::set_permissions(&note, may.clone()).expect("read only");
        for _ in 0..3 {
            assert!(!p.start().not_ahead("a:1"));
        }
        #[allow(clippy::permissions_set_readonly_false)]
        may.set_readonly(false);
        std::fs::set_permissions(&note, may).expect("writable again");
        assert!(p.start().not_ahead("a:1"));
    }

    /// The folder can be moved once the notes are done with, as for a damaged mailbox.
    #[test]
    fn the_folder_isnt_held_after_a_quit() {
        let p = Profile::new("moved");
        let last = p.start();
        well(&last, "a:1");
        last.quits();
        let aside = p.0.with_extension("aside");
        std::fs::rename(&p.0, &aside).expect("moved");
        last.note(On::Open, "a:1");
        std::fs::remove_dir_all(aside).expect("gone");
    }

    /// A folder that isn't there, or can't be written: the reader works without.
    #[test]
    fn without_a_profile_nothing_is_noted() {
        let last = Last::default();
        well(&last, "a:1");
        last.begin(Path::new("/nowhere/at/all"), "build 1");
        last.note(On::Open, "a:1");
        well(&last, "a:1");
        last.quits();
        assert!(!last.not_ahead("a:1"));
    }
}
