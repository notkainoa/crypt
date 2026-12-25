//! Message › Forward as Attachment: a new message with the original attached as an .eml file
//! (message/rfc822), so it goes as a forwarded message part (`inbox_mail::freeze`). The
//! original is the one Save Original… would save (`original.rs`): the message under the
//! reader's cursor, else the open conversation's newest, never an unsent draft; from the list,
//! only once its messages are here. The engine's `ExportMessages` writes it into the same kind of
//! private temporary folder, and the draft takes the engine's own copy of it (`AttachFile`) once
//! it's whole; until then its row is "Attaching…", as any file being attached is.

use std::path::PathBuf;

use inbox_api::{Answer, Command, Fault, Key};

use crate::app::App;
use crate::compose::{Attached, Can, Field, FileOp, Mode, Source};
use crate::mail::{Effect, Effects, Event, Item, Mail, NoticeKind, UndoRef};

/// What to forward: the conversation and its message.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    key: Key,
    message: String,
}

/// An export the engine is writing for a draft, then the file it wrote, until the draft has its
/// own copy.
pub struct Export {
    stage: Stage,
    dir: PathBuf,
    /// The draft's row for the file ("Attaching…" until the engine has its copy).
    token: u64,
    /// The draft holding that row, as last seen (its id changes once the engine begins it).
    draft: String,
    name: String,
    /// What is forwarded, to ask for it again when the service went away before it answered.
    of: Target,
    tries: u8,
}

/// How long until it's asked for again, and how often: the service has half a minute to come back.
const AGAIN: std::time::Duration = std::time::Duration::from_millis(500);
const TRIES: u8 = 60;

enum Stage {
    /// The engine is writing it (its request).
    Asked(u64),
    /// The service went away before it answered: asked again then.
    Again(rune::time::Instant),
    /// Written, for the draft once the outbox knows it by the id the composer shows (a draft
    /// being begun gets the engine's id there a moment before the composer does).
    Written(PathBuf),
    /// The draft is taking its copy.
    Handed,
}

/// The conversation Forward as Attachment is about, and whether it's the open one: the reader's, else
/// the one under the list's cursor, from an account that can send. Not demo mail: nothing was ever
/// sent, so it has no original.
fn conversation(m: &Mail) -> Option<(Key, bool)> {
    if m.picking() {
        return None;
    }
    let open = m.open_key().cloned();
    let key = match open.clone() {
        Some(k) => k,
        None if m.composing_new() => return None,
        None => match m.cursor()? {
            Item::Thread(k) => k,
            _ => return None,
        },
    };
    let dir = m.directory();
    if dir.account(&key.account).is_none_or(|a| a.info.kind == "synthetic") || crate::compose::can_compose(dir, &key.account) != Can::Yes {
        return None;
    }
    Some((key, open.is_some()))
}

/// What it would forward now. None while no message can be named: the engine would write out every
/// one of the conversation's, the person's own unsent draft too, and that one is the newest.
pub fn target(m: &Mail) -> Option<Target> {
    let (key, open) = conversation(m)?;
    let page = m.reader().page.as_ref().filter(|p| p.key == key && !p.messages.is_empty())?;
    // Reading: the message the keys are on, else the newest. The list: the newest.
    let message = m.to_answer(&page.messages, m.reader_at().filter(|_| open))?.header.id.clone();
    Some(Target { message, key })
}

/// The message it would attach.
#[cfg(test)]
pub fn attaches(m: &Mail) -> Option<String> {
    target(m).map(|t| t.message)
}

/// Whether the command is offered: on a row that isn't open it says to open it first.
pub fn offered(m: &Mail) -> bool {
    target(m).is_some() || conversation(m).is_some_and(|(_, open)| !open)
}

/// The mail model's step for `Event::ForwardAttachment`: a new message, then the file for it.
pub fn step(m: &mut Mail, now: f64) -> Effects {
    let Some(t) = target(m) else {
        return if offered(m) { m.compose_own_notice(NoticeKind::Failed, crate::words::OPEN_TO_ATTACH.to_owned(), None, UndoRef::None, crate::mail::NOTICE_SECS, now) } else { Vec::new() };
    };
    let mut fx = m.step(Event::Compose(Mode::New), now);
    fx.push(Effect::ForwardAttachment(t));
    fx
}

/// The new message is open (`Effect::Compose` came first): the file's row, and the engine asked to
/// write the original. Its subject and the file's name wait for that: the conversation's title can
/// be another message's.
pub(crate) fn start(s: &mut App, t: Target) {
    let Some(draft) = s.composer.draft.as_ref().filter(|d| d.engine).map(|d| d.id.clone()) else { return };
    let name = "Email.eml".to_owned();
    let token = s.composer.outbox.next_token();
    if let Some(d) = s.composer.draft.as_mut() {
        d.fields.attachments.push(Attached { name: name.clone(), bytes: 0, mime: crate::compose::mime_of(&name), source: Source::Copied, modified_ms: None, engine: None, token: Some(token) });
    }
    s.composer.revision += 1;
    let Ok(dir) = super::original::private_dir() else { return refused(s, &draft, token, &Fault::Stale) };
    // Not taken at all while the service is away: asked again then (`tend`), as when it goes meanwhile.
    let stage = s.submit_native(Command::ExportMessages { key: t.key.clone(), message: Some(t.message.clone()), dir: dir.clone() }).map_or_else(|| Stage::Again(rune::time::Instant::now() + AGAIN), Stage::Asked);
    s.native.forwards.push(Export { stage, dir, token, draft, name, of: t, tries: 0 });
}

/// The engine's answer for an export in flight; false when `id` isn't one.
pub(super) fn answer(s: &mut App, id: u64, result: &Result<Answer, Fault>) -> bool {
    let Some(at) = s.native.forwards.iter().position(|e| matches!(e.stage, Stage::Asked(asked) if asked == id)) else { return false };
    // One file for one message; every message's in the conversation's order, the newest last.
    let file = match result {
        Ok(Answer::Files(files)) => files.last().cloned().ok_or(Fault::Stale),
        Ok(_) => Err(Fault::Stale),
        Err(f) => Err(*f),
    };
    match file {
        Ok(path) => {
            named(s, at, &own_subject(&path));
            s.native.forwards[at].stage = Stage::Written(path);
            tend(s);
        }
        Err(Fault::Closed) if s.native.forwards[at].tries < TRIES => {
            let e = &mut s.native.forwards[at];
            e.tries += 1;
            e.stage = Stage::Again(rune::time::Instant::now() + AGAIN);
        }
        Err(f) => {
            follow(s);
            let e = s.native.forwards.remove(at);
            let _removed = std::fs::remove_dir_all(&e.dir);
            if let Some(draft) = here(s, &e) {
                refused(s, &draft, e.token, &f);
            }
        }
    }
    true
}

/// The new message's subject, unless the person wrote one meanwhile, and the file's name: the
/// original's own subject.
fn named(s: &mut App, at: usize, subject: &str) {
    follow(s);
    // Named as Save Original… names it.
    let name = crate::compose::shown_name(&format!("{}.eml", super::original::safe(if subject.is_empty() { "No subject" } else { subject })));
    let e = &mut s.native.forwards[at];
    e.name.clone_from(&name);
    let token = e.token;
    let Some(row) = s.composer.draft.as_mut().and_then(|d| d.fields.attachments.iter_mut().find(|a| a.token == Some(token))) else {
        // Closed meanwhile: its kept copy says it.
        return s.composer.outbox.name_file(token, &name, &if subject.is_empty() { String::new() } else { crate::compose::prefixed(Mode::Forward, subject) });
    };
    row.name = name;
    s.composer.revision += 1;
    if !subject.is_empty() && s.composer.edit(Field::Subject).text.trim().is_empty() {
        let subject = crate::compose::prefixed(Mode::Forward, subject);
        s.composer.edit(Field::Subject).replace_text(subject);
        s.composer.edited(Field::Subject);
    }
}

/// The Subject of the message in this file, empty when it has none.
fn own_subject(path: &std::path::Path) -> String {
    use std::io::Read;
    let mut head = Vec::new();
    if let Ok(f) = std::fs::File::open(path) {
        let _read = f.take(1 << 20).read_to_end(&mut head);
    }
    subject_in(&String::from_utf8_lossy(&head))
}

fn subject_in(raw: &str) -> String {
    let mut lines = raw.lines().take_while(|l| !l.is_empty()).skip_while(|l| !l.get(..8).is_some_and(|name| name.eq_ignore_ascii_case("subject:")));
    let mut said = lines.next().map(|l| l[8..].to_owned()).unwrap_or_default();
    // A long one goes on in lines that begin with a space.
    for more in lines.take_while(|l| l.starts_with([' ', '\t'])) {
        said.push_str(more);
    }
    crate::mail::files::decode_words(&said).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Each poll: the draft a row is on, as its id changes; a written file handed to it; and the
/// file let go once the engine has its copy (nothing on its way to it for any draft), or once
/// the person took the row off.
pub(super) fn tend(s: &mut App) {
    if s.native.forwards.is_empty() {
        return;
    }
    follow(s);
    for at in 0..s.native.forwards.len() {
        let e = &s.native.forwards[at];
        if let Stage::Again(when) = &e.stage {
            if *when <= rune::time::Instant::now() {
                let ask = Command::ExportMessages { key: e.of.key.clone(), message: Some(e.of.message.clone()), dir: e.dir.clone() };
                let asked = s.submit_native(ask);
                let e = &mut s.native.forwards[at];
                // Not even asked: the service is still away.
                e.tries = e.tries.saturating_add(1).min(TRIES);
                e.stage = asked.map_or_else(|| Stage::Again(rune::time::Instant::now() + AGAIN), Stage::Asked);
            }
            continue;
        }
        let Stage::Written(path) = &e.stage else { continue };
        let Some(draft) = here(s, e).filter(|d| s.composer.outbox.draft(d).is_some()) else { continue };
        let op = FileOp::Path { token: e.token, path: path.clone(), name: e.name.clone(), mime: crate::compose::mime_of(&e.name) };
        s.composer.outbox.file_op(&draft, op);
        s.native.forwards[at].stage = Stage::Handed;
    }
    let quiet = s.composer.outbox.quiet();
    let open: Vec<u64> = s.composer.draft.iter().flat_map(|d| d.fields.attachments.iter().filter_map(|a| a.token)).collect();
    let mut gone = s.native.forwards.iter().map(|e| match e.stage {
        Stage::Asked(_) | Stage::Again(_) => false,
        Stage::Written(_) => here(s, e).is_none(),
        Stage::Handed => quiet && !open.contains(&e.token),
    }).collect::<Vec<_>>().into_iter();
    s.native.forwards.retain(|e| {
        let done = gone.next().unwrap_or(false);
        if done {
            let _removed = std::fs::remove_dir_all(&e.dir);
        }
        !done
    });
}

/// The open draft's id for the rows it holds (the engine gives a begun draft its own).
fn follow(s: &mut App) {
    let open = s.composer.draft.as_ref();
    for e in &mut s.native.forwards {
        let holds = |d: &&crate::compose::Draft| d.fields.attachments.iter().any(|a| a.token == Some(e.token));
        // Closed before the engine had begun it: its kept copy has the engine's id by now.
        if let Some(d) = open.filter(holds).or_else(|| s.composer.outbox.holding(e.token)) {
            e.draft.clone_from(&d.id);
        }
    }
}

/// The draft that still has export `e`'s row: open, or closed with it kept. None once the
/// person took the row off.
fn here(s: &App, e: &Export) -> Option<String> {
    let has = |d: &&crate::compose::Draft| d.fields.attachments.iter().any(|a| a.token == Some(e.token));
    s.composer.draft.as_ref().filter(has).or_else(|| s.composer.outbox.draft(&e.draft).filter(has)).map(|d| d.id.clone())
}

/// The original couldn't be written: its row comes off, with why beside Send (the words any file
/// that couldn't be attached has).
fn refused(s: &mut App, draft: &str, token: u64, fault: &Fault) {
    if s.composer.draft.as_ref().is_some_and(|d| d.id == draft) {
        if let Some(words) = s.composer.file_refused(draft, Some(token), fault) {
            s.composer.said = Some(words);
        }
        return;
    }
    // Closed meanwhile: its kept copy loses the row, so it never waits on it.
    if let Some(mut d) = s.composer.outbox.draft(draft).cloned() {
        d.fields.attachments.retain(|a| a.token != Some(token));
        s.composer.outbox.save(&mut d);
    }
}

#[cfg(test)]
mod tests {
    use super::subject_in;

    #[test]
    fn the_subject_is_the_messages_own() {
        assert_eq!(subject_in("From: a@x.example\r\nSubject: Design review\r\nTo: b@x.example\r\n\r\nSubject: not this"), "Design review");
        assert_eq!(subject_in("subject: A long one that\r\n goes on\r\nTo: b@x.example\r\n\r\n"), "A long one that goes on");
        assert_eq!(subject_in("Subject: =?utf-8?Q?Gr=C3=BC=C3=9Fe?=\r\n =?utf-8?Q?_aus_Wien?=\r\n\r\n"), "Grüße aus Wien");
        assert_eq!(subject_in("From: a@x.example\r\n\r\nSubject: not this"), "");
    }
}
