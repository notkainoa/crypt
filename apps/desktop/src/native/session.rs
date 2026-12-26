//! The window as the person left it: the frame agent's `mail::Place` (mailbox, open
//! conversation or cursor, which pane has the keys, the list's scroll, an open draft), kept under
//! `session` in the preferences file whenever it changes (written off the frame, at most every
//! two seconds while it moves, so a crash keeps the last of it). The window's frame is AppKit's
//! (`mod.rs`); the sidebar, list width and bundles are kept with the frame settings.
//!
//! At launch the mailbox comes back before the first list is asked for, so the window opens on
//! it; the rest (`App::restore_place`) once that list has landed; the draft once the outbox
//! knows it (an account's drafts are listed a moment after launch), caret and all.
//!
//! Writing is never lost: quitting and closing the window save the open draft at once
//! (`App::save_writing`); a crash can't reach the engine, so the panic hook writes the draft as
//! last typed beside the profile (`unsaved-draft.json`) and the next launch puts it back into
//! that draft when it opens.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use rune::time::Instant;

use rune::Tx;

use crate::app::App;
use crate::compose::Draft;
use crate::host::Host;
use crate::mail::{Event, Place};

/// How many starts in a row came back to the conversation that was open (`may_come_back`).
const CAME_BACK: &str = "place-came-back";
/// Up this long, the conversation it came back to isn't what will end it.
const STOOD: Duration = Duration::from_secs(30);
/// How often a changing place (a scroll) is written at most.
const EVERY: Duration = Duration::from_secs(2);
/// How long a restored draft may take to be listed before it's given up.
const DRAFT_WAIT: Duration = Duration::from_secs(8);
/// The draft as last typed, beside the profile, written only by the panic hook.
const UNSAVED: &str = "unsaved-draft.json";
/// A place kept longer ago than this (a night, a day away) comes back as the inbox's top: the
/// mailbox, conversation and scroll of yesterday are history by now. A draft still comes back.
const STALE_MS: i64 = 8 * 60 * 60 * 1000;

/// Where the restore is.
#[derive(Default, Debug)]
pub enum Restore {
    /// Nothing kept, or done.
    #[default]
    Done,
    /// The mailbox is back; the rest waits for its list.
    Waiting(Box<Place>),
    /// Everything but the draft is back; it waits for the outbox to know it.
    Draft { id: String, until: Instant },
}

/// The open draft as last typed, for the panic hook: where it goes, and the draft.
static LAST: Mutex<Option<(PathBuf, Draft)>> = Mutex::new(None);

/// Keeps the place when it changed (after the restore, so a half-restored one isn't kept), at
/// most every `EVERY`, with a wake for the last change of a burst. And the open draft as last
/// typed, for a crash.
pub(super) fn keep(s: &mut App, tx: &mut Tx) {
    // A headless run keeps its place only with a settings folder of its own (Rune's isolated-run
    // variables), so a walk can quit and come back to it; others keep nothing.
    if s.native.headless && !["RUNE_PREFS_DIR", "RUNE_DIRS_ROOT"].iter().any(|v| std::env::var_os(v).is_some()) {
        return;
    }
    if stood(s.native.came_back, &s.native.restore) {
        s.native.came_back = None;
        ended_well(s);
    }
    // What's in the fields now, cheaply: a keystroke changes a length or the caret even where the
    // composer's revision doesn't move.
    let seen = if s.composer.draft.is_none() {
        0
    } else {
        use crate::compose::Field;
        let c = &s.composer;
        let lens = [Field::To, Field::Cc, Field::Bcc, Field::Subject, Field::Body].map(|f| c.edit_ref(f).text.len() as u64);
        let caret = c.edit_ref(Field::Body).focus as u64;
        lens.iter().fold(c.revision.wrapping_mul(31).wrapping_add(caret) | 1, |h, l| h.wrapping_mul(1_000_003).wrapping_add(*l))
    };
    if seen != s.native.draft_seen {
        s.native.draft_seen = seen;
        s.composer.collect();
        let last = s.composer.draft.clone().map(|d| (s.profile_path().join(UNSAVED), d));
        if let Ok(mut slot) = LAST.lock() {
            *slot = last;
        }
    }
    if !matches!(s.native.restore, Restore::Done) || !s.mail.ready() {
        return;
    }
    let now = s.place();
    if now == s.native.kept {
        return;
    }
    let at = Instant::now();
    match s.native.kept_at.map(|t| t + EVERY) {
        Some(due) if at < due => tx.wake_after(due - at),
        _ => {
            s.save_session(&super::Session { place: now.clone(), at_ms: Some(crate::compose::now_ms()) });
            s.native.kept = now;
            s.native.kept_at = Some(at);
        }
    }
}

/// The open draft as it is in the fields now, for `write_unsaved` (a quit whose save failed).
pub(super) fn keep_now(s: &mut App) {
    s.composer.collect();
    let last = s.composer.draft.clone().map(|d| (s.profile_path().join(UNSAVED), d));
    if let Ok(mut slot) = LAST.lock() {
        *slot = last;
    }
}

/// The panic hook's part (and a quit whose save failed): the open draft as last typed, written
/// beside the profile. Written whole or not at all (a temporary file renamed into place), so a
/// full disk leaves no half file and an earlier copy stands. Returns whether it was written.
pub(super) fn write_unsaved() -> bool {
    let Some((path, draft)) = LAST.try_lock().ok().and_then(|g| g.clone()) else { return false };
    let Ok(json) = serde_json::to_vec(&draft) else { return false };
    let tmp = path.with_extension("json.tmp");
    #[cfg(not(windows))]
    if std::fs::write(&tmp, json).and_then(|()| std::fs::rename(&tmp, &path)).is_ok() {
        return true;
    }
    // Windows won't rename over a file another process holds open; `atomic_replace` retries.
    #[cfg(windows)]
    if std::fs::write(&tmp, json).and_then(|()| inbox_platform::atomic_replace(&tmp, &path)).is_ok() {
        return true;
    }
    let _removed = std::fs::remove_file(&tmp);
    false
}

/// What was being written is saved: a copy beside the profile would only be older.
pub(super) fn forget_unsaved(s: &App) {
    let _removed = std::fs::remove_file(s.profile_path().join(UNSAVED));
}

/// Counts a start that comes back to the open conversation; false after two that weren't followed by a quit.
fn may_come_back(profile: &std::path::Path) -> bool {
    let file = profile.join(CAME_BACK);
    let before: u8 = std::fs::read_to_string(&file).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    if before >= 2 {
        let _removed = std::fs::remove_file(file);
        return false;
    }
    let _counted = std::fs::write(file, (before + 1).to_string());
    true
}

/// Whether what the app came back to has been open for a while. Not while its list is still awaited.
fn stood(came_back: Option<Instant>, restore: &Restore) -> bool {
    !matches!(restore, Restore::Waiting(_)) && came_back.is_some_and(|at| at.elapsed() > STOOD)
}

/// The app quits, or has stood for a while: what it came back to had no part in how it ends.
pub(super) fn ended_well(s: &App) {
    if !s.headless {
        let _removed = std::fs::remove_file(s.profile_path().join(CAME_BACK));
    }
}

/// At launch, before the first list: the mailbox the person left, and a draft a crash kept. A
/// place kept a night ago or more opens the inbox at its top instead (only its draft comes back),
/// as Superhuman opens on Important.
pub(crate) fn begin(s: &mut App, saved: Option<super::Session>) {
    let unsaved = s.profile_path().join(UNSAVED);
    if let Ok(bytes) = std::fs::read(&unsaved) {
        let _removed = std::fs::remove_file(&unsaved);
        match serde_json::from_slice::<Draft>(&bytes).ok() {
            Some(d) if d.engine => s.composer.outbox.crash_left(d),
            // (The demo's are in a file of its own.)
            d => s.native.unsaved = d,
        }
    }
    let Some(super::Session { place: saved, at_ms }) = saved else { return };
    let stale = at_ms.is_some_and(|at| crate::compose::now_ms().saturating_sub(at) > STALE_MS);
    // Nor a third time after two runs in a row that came back to a conversation and ended without a quit:
    // it may be what ends them.
    let stale = stale || !s.headless && saved.open.is_some() && {
        s.native.came_back = Some(Instant::now());
        !may_come_back(s.profile_path())
    };
    if std::env::var_os("INBOX_METRICS").is_some() && at_ms.is_some() {
        eprintln!("inbox: the place was kept {} min ago{}", at_ms.map_or(0, |at| crate::compose::now_ms().saturating_sub(at) / 60_000), if stale { ": the inbox at its top" } else { "" });
    }
    let saved = if stale { Place { draft: saved.draft, ..Place::default() } } else { saved };
    if let Some(scope) = s.mail.scope_of_place(&saved.mailbox).filter(|sc| *sc != inbox_core::MailScope::Inboxes) {
        s.step(Event::SetScope(scope));
    }
    // The conversation it comes back to is read while the list is, for the reader's first frame.
    if let Some(at) = saved.open.as_ref().or(saved.cursor.as_ref()) {
        s.mail.prepare_at_launch(inbox_api::Key::new(at.account.clone(), at.conversation.clone()));
    }
    s.native.kept = saved.clone();
    s.native.restore = Restore::Waiting(Box::new(saved));
}

/// What the last run wrote down because the mail service hadn't taken it (`compose::Outbox::keep_words`):
/// its drafts again. What waits (its account, or the list of its drafts, isn't here yet) is looked at
/// again with the answer that brings it, which draws a frame.
fn take_up(s: &mut App, tx: &mut Tx) {
    if s.native.took_up {
        return;
    }
    let dir = s.mail.directory();
    let (some, waits) = s.composer.outbox.take_up(|account| dir.account(account).is_some());
    if some {
        s.composer.revision += 1;
        s.sync_drafts();
        // What it asks of the engine, and what there is to say, go with the next look, which is now.
        tx.wake_at(tx.clock());
    }
    s.native.took_up = !waits;
}

/// Once the list has landed: the place (`App::restore_place`), then its draft once the outbox
/// knows it, with the crash-kept text put back in.
pub(super) fn finish(s: &mut App, tx: &mut Tx) {
    take_up(s, tx);
    match std::mem::take(&mut s.native.restore) {
        Restore::Done => {}
        Restore::Waiting(mut place) => {
            if !s.mail.ready() || !s.mail.idle() {
                s.native.restore = Restore::Waiting(place);
                return;
            }
            tx.instant();
            let draft = place.draft.take();
            // The time runs from here. (Before the place is restored: that comes through `keep` on its way.)
            s.native.came_back = s.native.came_back.map(|_| Instant::now());
            s.restore_place(*place, tx);
            // (One without the mail service's id is among a crash's last words, if anywhere.)
            if let Some(id) = draft.filter(|id| !crate::compose::pending(id)) {
                s.native.restore = Restore::Draft { id, until: Instant::now() + DRAFT_WAIT };
            }
        }
        Restore::Draft { id, until } => {
            if s.composer.outbox.draft(&id).is_some() {
                s.send(Event::OpenDraft(id), tx);
            } else if Instant::now() < until {
                s.native.restore = Restore::Draft { id, until };
                tx.wake_after(Duration::from_millis(250));
                return;
            }
        }
    }
    // The message being written as the app crashed is open again, wherever its words are now.
    if let Some(id) = s.composer.outbox.take_crashed()
        && s.composer.draft.is_none()
        && s.composer.outbox.draft(&id).is_some_and(|d| !d.is_empty())
    {
        s.send(Event::OpenDraft(id), tx);
    }
    // A crash's last words go back into their draft once it's open.
    if let Some(open) = s.composer.draft.as_ref().map(|d| d.id.clone())
        && s.native.unsaved.as_ref().is_some_and(|u| u.id == open && !u.pending())
        && let Some(mut d) = s.native.unsaved.take()
    {
        if let Some(current) = s.composer.draft.as_ref() {
            d.revision = current.revision;
        }
        s.composer.load(d);
        s.composer.save_now();
        s.native.draft_seen = u64::MAX;
    }
}

#[cfg(test)]
mod came_back_tests {
    use super::*;

    /// A conversation that ends the app as it's drawn comes back twice, not for ever; a quit forgets it.
    #[test]
    fn a_conversation_that_ends_the_app_comes_back_twice() {
        let dir = std::env::temp_dir().join(format!("aplos-came-back-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let starts: Vec<bool> = (0..6).map(|_| may_come_back(&dir)).collect();
        assert_eq!(starts, [true, true, false, true, true, false]);
        assert!(may_come_back(&dir) && dir.join(CAME_BACK).exists());
        std::fs::remove_dir_all(&dir).expect("gone");
        assert!(may_come_back(&dir), "without a folder it comes back as ever");
    }

    /// A list that takes longer to come than what it opens has to stand.
    #[test]
    fn it_has_stood_only_once_it_is_back() {
        // (A computer that was started just now has no such time.)
        let Some(long_ago) = Instant::now().checked_sub(STOOD + Duration::from_secs(5)).map(Some) else { return };
        assert!(!stood(long_ago, &Restore::Waiting(Box::default())));
        assert!(stood(long_ago, &Restore::Done));
        assert!(!stood(Some(Instant::now()), &Restore::Done) && !stood(None, &Restore::Done));
    }
}
