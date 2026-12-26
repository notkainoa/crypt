//! Drafts saved to the account as the person writes (round 8, the composing agent's ask; 6W9):
//! after about 10 s of quiet, at once on FlushDraft and at quit (2 s at most; the rest at the
//! next launch). Gmail: drafts.create once, then drafts.update of that same draft: one server
//! copy per draft ever. A copy changed or deleted elsewhere since this app's last write is never
//! overwritten (both are kept, and the draft says so); one sent elsewhere ends the local draft.
//! The copy is the draft's continuation, so sending or discarding it deletes it as before.
use super::*;
use inbox_mail::DraftServer;

const QUIET: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct DraftSync {
    due: BTreeMap<String, Instant>,
    running: BTreeSet<String>,
    seen: BTreeMap<String, i64>,
    /// FlushDraft in progress: saved even without automatic sync.
    forced: BTreeSet<String>,
}
pub(super) enum Saved {
    Copy(s::DraftCopy),
    Conflict(i64, Option<String>),
    /// Not a draft there any more; with a sent message that looks like it.
    Gone(Option<String>),
    /// The sent message, when it is known, and whether it says just what was to be saved.
    Sent(Option<String>, bool),
    /// It was sent; what the sent message says can't be read now, and may be with the next try.
    Unread(String, Fault),
}
/// Whether the sent message says just what this draft of ours says, read whole from the account: one just sent from
/// elsewhere has no text here yet. None where nobody can know (it can't be read, or doesn't name a Bcc), and
/// `Err` where it may be read with the next try.
pub(super) async fn went_whole(src: &dyn Source, draft: &[u8], sent: &str) -> std::result::Result<Option<bool>, s::SourceError> {
    use s::SourceError as E;
    // (Room for what the other program adds, and for its way to wrap a file up. Larger is another mail.)
    match src.raw_message(sent, draft.len() * 2 + 1024 * 1024).await {
        Ok(copy) => Ok(source_imap::sent_draft::says_the_same(draft, &copy)),
        Err(E::Limit) => Ok(Some(false)),
        Err(E::Gone | E::Unsupported | E::Refused | E::Protocol) => Ok(None),
        Err(e) if e.not_found() => Ok(None),
        Err(e) => Err(e),
    }
}
/// How often a save is tried again because the sent message can't be read, before the person is told.
const READ_TRIES: i64 = 3;
enum Place {
    /// A demo account: local only.
    Local,
    Off(&'static str),
    Account,
}
fn empty(d: &Draft) -> bool {
    d.fields.to.is_empty() && d.fields.cc.is_empty() && d.fields.bcc.is_empty() && d.fields.subject.trim().is_empty() && d.authored_body().trim().is_empty() && d.attachments.is_empty()
}
impl Worker {
    fn draft_place(&self, a: &str) -> Place {
        let google = self.google_config(a).ok().flatten().is_some();
        let imap = self.store.imap_accounts().ok().is_some_and(|v| v.iter().any(|c| c.name == a));
        if !google && !imap {
            return Place::Local;
        }
        // The server that fetches the account saves the drafts there, its own; here they are kept.
        if !self.fetches(a) {
            return Place::Local;
        }
        if self.require_mail_writes(a).is_err() {
            return Place::Off("readOnly");
        }
        Place::Account
    }
    /// Where a draft is saved, for the Draft answered.
    pub(super) fn draft_server(&self, d: &Draft) -> DraftServer {
        match self.draft_place(&d.account) {
            Place::Local => return DraftServer::Local,
            Place::Off(why) => return DraftServer::Off { why: why.into() },
            Place::Account => {}
        }
        let row = self.store.draft_remote(&d.id).ok().flatten();
        let queued = self.drafts.due.contains_key(&d.id);
        let Some(r) = row else { return if queued { DraftServer::Pending } else { DraftServer::Local } };
        match r.state.as_str() {
            "saving" => DraftServer::Saving,
            "saved" if r.saved_rev == d.revision => DraftServer::Saved { revision: r.saved_rev, at_ms: r.saved_ms.unwrap_or(0) },
            "waiting" => DraftServer::Waiting { reason: r.reason.unwrap_or_else(|| "unavailable".into()), next_try_ms: r.next_ms },
            "off" => DraftServer::Off { why: r.reason.unwrap_or_else(|| "server".into()) },
            "conflict" => DraftServer::Conflict { remote_at_ms: r.remote_ms.unwrap_or(0) },
            "deleted" => DraftServer::DeletedElsewhere,
            "sent" => DraftServer::SentElsewhere,
            _ => DraftServer::Pending,
        }
    }
    /// On a conflict, the other version's message (round 11).
    pub(super) fn draft_other(&self, id: &str) -> Option<String> {
        self.store.draft_remote(id).ok().flatten().filter(|r| r.state == "conflict").and_then(|r| r.other)
    }
    pub(super) fn draft_notify(&self, id: &str, a: &str, server: DraftServer) {
        let other = match server {
            DraftServer::Conflict { .. } => self.draft_other(id),
            DraftServer::SentElsewhere => None,
            _ => self.store.draft(id).ok().and_then(|d| d.went),
        };
        self.draft_tell(id, a, server, other);
    }
    fn draft_tell(&self, id: &str, a: &str, server: DraftServer, other: Option<String>) {
        if self.draft_tx.send(DraftChange { id: id.into(), account: a.into(), server, other }).is_ok() {
            (self.wake)();
        }
    }
    /// A draft that was gone is made again under its id: it's saved to the account as any new one.
    pub(super) fn draft_anew(&mut self, id: &str) -> Result<()> {
        self.drafts.seen.remove(id);
        Ok(self.store.forget_remote(id)?)
    }
    /// A draft changed here: saved after QUIET with no further change. Only with automatic sync
    /// (the app), as sending and the cleanup of server copies; FlushDraft saves regardless.
    pub(super) fn draft_touched(&mut self, d: &Draft) {
        if self.drafts.seen.get(&d.id) == Some(&d.revision) {
            return;
        }
        if !self.auto && !self.drafts.forced.contains(&d.id) {
            return;
        }
        self.drafts.seen.insert(d.id.clone(), d.revision);
        if !matches!(self.draft_place(&d.account), Place::Account) {
            return;
        }
        let row = self.store.draft_remote(&d.id).ok().flatten();
        if row.as_ref().is_some_and(|r| matches!(r.state.as_str(), "conflict" | "deleted" | "sent" | "off") && !r.force) {
            return;
        }
        // Never for a draft that holds nothing, unless a copy already exists.
        if empty(d) && row.as_ref().is_none_or(|r| r.server.is_none()) {
            return;
        }
        if row.as_ref().is_some_and(|r| r.state == "saved" && r.saved_rev >= d.revision) {
            return;
        }
        self.drafts.due.insert(d.id.clone(), Instant::now() + QUIET);
        self.draft_notify(&d.id, &d.account, DraftServer::Pending);
    }
    /// FlushDraft: the composer closed or the draft was set aside: saved now.
    pub(super) fn flush_draft(&mut self, id: &str) -> Result<()> {
        let d = self.store.draft(id)?;
        self.drafts.seen.remove(id);
        self.drafts.forced.insert(id.to_owned());
        self.draft_touched(&d);
        self.drafts.forced.remove(id);
        if let Some(t) = self.drafts.due.get_mut(id) {
            *t = Instant::now();
        }
        Ok(())
    }
    /// At launch: drafts newer than their server copy go again, after the first reads.
    pub(super) fn resume_drafts(&mut self) {
        if !self.auto {
            return;
        }
        for (id, a) in self.store.drafts_to_save().unwrap_or_default() {
            if matches!(self.draft_place(&a), Place::Account) {
                self.drafts.due.insert(id, Instant::now() + Duration::from_secs(3));
            }
        }
    }
    pub(super) fn next_draft_due(&self) -> Option<Instant> {
        // Offline: nothing tried; the path's return wakes the loop and the timer comes back.
        if self.path == NetworkPath::Offline {
            return None;
        }
        self.drafts.due.iter().filter(|(id, _)| !self.drafts.running.contains(*id)).map(|(_, t)| *t).min()
    }
    pub(super) fn drafts_tick(&mut self) {
        let now = Instant::now();
        let ready: Vec<String> = self.drafts.due.iter().filter(|(id, t)| **t <= now && !self.drafts.running.contains(*id)).map(|(id, _)| id.clone()).collect();
        for id in ready {
            self.drafts.due.remove(&id);
            if let Err(f) = self.start_draft_save(&id) {
                self.draft_failed(&id, f);
            }
        }
    }
    fn start_draft_save(&mut self, id: &str) -> Result<()> {
        let Ok(d) = self.store.draft(id) else { return Ok(()) };
        let a = d.account.clone();
        let row = self.store.draft_remote(id)?.unwrap_or_default();
        if row.state == "saved" && row.saved_rev >= d.revision {
            return Ok(());
        }
        // A draft is no send: it is kept under the address it was written from, whichever that is.
        let (name, from) = match (self.store.select_from(&a, d.from.as_deref(), &[]), &d.from) {
            (Ok(i), _) => (i.name, i.address),
            (Err(_), Some(from)) => (self.store.identity(&a)?.0, from.clone()),
            (Err(e), None) => return Err(e.into()),
        };
        // A file that couldn't be had is tried for again; until it is here nothing is saved.
        self.fetch_failed(Some(id));
        let files = self.out_files(&d)?;
        let clock = inbox_core::LocalClock::now();
        // Round 13: one Message-ID for the draft's life (the first save's), a revision marker
        // for each save (X-Inbox-Draft-Revision): a change elsewhere is told by the marker.
        let stable = row.mid.clone().filter(|m| !m.is_empty());
        let marker = uuid::Uuid::new_v4().to_string();
        let f = inbox_mail::freeze_draft_at(&d, &name, &from, clock.now_ms, clock.offset_s, &files, stable.as_deref(), Some(&marker)).ok_or(Fault::Invalid)?;
        // What the server has: ours as last written, unless a write's answer was lost (found
        // again by the Message-ID it carried), or a provider draft this one continues.
        let prev_mid = row.mid.clone().unwrap_or_default();
        let prev_marker = row.marker.clone();
        let force = row.force;
        let prev = match (row.server.clone(), row.entry.clone()) {
            (Some(server), Some(entry)) if !(force && row.state == "deleted") => Some(s::DraftCopy { server, entry }),
            _ => None,
        };
        // The last write never answered (a kill, a crash, a lost connection), or failed and waits
        // to go again: it may have landed.
        let interrupted = matches!(row.state.as_str(), "saving" | "waiting") && !prev_mid.is_empty();
        let creating = prev.is_none() && interrupted;
        let continued = if prev.is_none() { self.store.continued_entry(id)? } else { None };
        // Round 11: what a continued provider draft is checked against when it is gone.
        let mut looks: Vec<s::SentLook> = self.store.continued_look(id)?.into_iter().collect();
        if let Some(after_ms) = row.saved_ms {
            looks.push(s::SentLook { subject: d.fields.subject.clone(), to: d.fields.to.iter().filter_map(|t| inbox_mail::email_of(t)).collect(), after_ms });
        }
        looks.retain(|l| !l.subject.trim().is_empty() && !l.to.is_empty());
        let mut mids: Vec<String> = self.store.continued_mid(id)?.into_iter().collect();
        mids.extend(Some(prev_mid.clone()).filter(|m| !m.is_empty()));
        let sent_box = self.store.sent_box(&a).unwrap_or_default();
        // Round 11: a draft begun elsewhere as a new message names no thread (its own draft's
        // thread is refused by Google once that draft is replaced: the 400 invalidArgument).
        let thread = self.store.usable_thread(&a, d.thread.as_deref())?;
        // (Before it counts as running: only the save's own end takes it from there, and one that can't
        // begin, its account waiting out a refused password, was never saved again.)
        let remote = self.remote(&a)?;
        let dir = self.dir.clone();
        self.store.draft_save_begin(id, &a, &f.mid, Some(&marker))?;
        self.draft_notify(id, &a, DraftServer::Saving);
        self.drafts.running.insert(id.to_owned());
        let (rev, raw, id1, a1, tries) = (d.revision, f.raw, id.to_owned(), a.clone(), row.attempt);
        self.jobs.spawn(async move {
            let result = caught("draft", async {
                let (src, _, _) = remote.open_source(&dir, false).await?;
                // Not a draft there any more: sent from another device, or deleted there (round 11:
                // was made anew without a word, so a send here then went a second time). Round 12:
                // only resembling a sent message: gone, for the person to keep or let go (never
                // taken as sent).
                let gone = async |entry: &str| {
                    let Some((sent, alike)) = src.sent_elsewhere(&[entry.to_owned()], &mids, &looks, &sent_box).await? else { return Ok(Saved::Gone(None)) };
                    // (The same two lines can go to the same people twice on purpose: one that is only alike
                    // stays a question.)
                    if alike {
                        return Ok(Saved::Gone(Some(sent)));
                    }
                    // It went from elsewhere; whether with these words can't be read now, or ever: tried again a
                    // few times, then the draft says that it's gone there, and Send asks.
                    Ok::<_, Fault>(match went_whole(&*src, &raw, &sent).await {
                        Ok(Some(whole)) => Saved::Sent(Some(sent), whole),
                        Err(e) if tries < READ_TRIES => Saved::Unread(sent, e.into()),
                        Ok(None) | Err(_) => Saved::Gone(Some(sent)),
                    })
                };
                // An interrupted write that landed is the copy now; the one before it goes (IMAP:
                // another message in Drafts; Gmail: the same draft, updated in place, so nothing
                // to remove). Without this, an APPEND whose answer was lost left two copies.
                let prev = match prev {
                    Some(c) if interrupted && !force => match src.find_draft(&prev_mid, prev_marker.as_deref()).await? {
                        Some(landed) if landed.server != c.server => {
                            match src.delete_draft(&c.entry).await {
                                Ok(()) | Err(s::SourceError::Gone) => {}
                                Err(e) => return Err(e.into()),
                            }
                            Some(landed)
                        }
                        Some(landed) => Some(landed),
                        None => Some(c),
                    },
                    other => other,
                };
                let target = match prev {
                    Some(c) if force => Some(c),
                    Some(c) => match src.check_draft(&c, &prev_mid, prev_marker.as_deref()).await? {
                        s::DraftCheck::Same { entry } => Some(s::DraftCopy { server: c.server, entry }),
                        s::DraftCheck::Changed { at_ms, entry } => return Ok(Saved::Conflict(at_ms, entry)),
                        // Said without saying which, so it's looked up. (Never what stands in Drafts still, marked
                        // deleted: that is ours, not what went.)
                        s::DraftCheck::Sent => {
                            return Ok(match gone(&c.entry).await? {
                                Saved::Gone(None) => Saved::Sent(None, false),
                                found => found,
                            })
                        }
                        s::DraftCheck::Gone => return gone(&c.entry).await,
                    },
                    None => match continued {
                        Some(e) => match src.draft_of(&e).await? {
                            Some(c) => Some(c),
                            None if !force => return gone(&e).await,
                            None => None,
                        },
                        None if creating => src.find_draft(&prev_mid, prev_marker.as_deref()).await?,
                        None => None,
                    },
                };
                let saved = match (src.save_draft(&raw, thread.as_deref(), target.as_ref()).await, &target) {
                    // It went in the moment since it was looked for.
                    (Err(s::SourceError::Gone), Some(c)) if !force => return gone(&c.entry).await,
                    // "Keep it": made anew.
                    (Err(s::SourceError::Gone), Some(_)) => src.save_draft(&raw, thread.as_deref(), None).await?,
                    (saved, _) => saved?,
                };
                Ok::<_, Fault>(Saved::Copy(saved))
            })
            .await;
            Done::DraftSaved { id: id1, a: a1, rev, result }
        });
        Ok(())
    }
    fn draft_failed(&mut self, id: &str, f: Fault) {
        if std::env::var_os("INBOX_DEBUG_STORE_ERRORS").is_some() {
            eprintln!("draft save failed: {f:?}");
        }
        let Ok(d) = self.store.draft(id) else { return };
        let row = self.store.draft_remote(id).ok().flatten().unwrap_or_default();
        let now = submission::now();
        let off = match &f {
            Fault::ReadOnly => Some("readOnly"),
            Fault::Provider(p) if p.kind == s::FailureKind::Permission => Some("readOnly"),
            Fault::Provider(p) if p.kind == s::FailureKind::Limit => Some("tooLarge"),
            // (The next change to the draft tries again.)
            Fault::Provider(p) if p.reason == "mailboxFull" => Some("mailboxFull"),
            Fault::Invalid => Some("server"),
            _ => None,
        };
        crate::log::ok_or_note("store: draft_save_begin failed", self.store.draft_save_begin(id, &d.account, row.mid.as_deref().unwrap_or(""), row.marker.as_deref()));
        if let Some(why) = off {
            crate::log::ok_or_note("store: draft_state failed", self.store.draft_state(id, "off", Some(why), None, None));
        } else {
            let wait = Duration::from_secs((30u64 << row.attempt.clamp(0, 4)).min(300));
            let reason = if self.path == NetworkPath::Offline { "offline" } else { match f.trouble_kind() { TroubleKind::RateLimited => "rateLimited", TroubleKind::SignIn => "signIn", _ => "unavailable" } };
            crate::log::ok_or_note("store: draft_state failed", self.store.draft_state(id, "waiting", Some(reason), None, Some(now + wait.as_millis() as i64)));
            self.drafts.due.insert(id.to_owned(), Instant::now() + wait);
        }
        self.draft_notify(id, &d.account, self.draft_server(&d));
    }
    pub(super) fn finish_draft_save(&mut self, id: String, a: String, rev: i64, result: Result<Saved>) {
        self.drafts.running.remove(&id);
        let now = submission::now();
        let mut kept = None;
        let r = match result {
            Ok(Saved::Copy(c)) => self.store.draft_saved(&id, &a, &c.server, &c.entry, rev, now).map_err(Fault::from),
            Ok(Saved::Conflict(at, other)) => self.store.draft_conflict(&id, at, other.as_deref()).map_err(Fault::from),
            Ok(Saved::Gone(sent)) => self.store.draft_gone(&id, sent.as_deref()).map_err(Fault::from),
            Ok(Saved::Sent(sent, whole)) => self.store.draft_sent_elsewhere(&id, sent.as_deref(), whole.then_some(rev)).map(|k| kept = k).map_err(Fault::from),
            Ok(Saved::Unread(sent, f)) => {
                crate::log::ok_or_note("store: draft_went failed", self.store.draft_went(&id, &sent));
                Err(f)
            }
            Err(f) => Err(f),
        };
        if let Err(f) = r {
            self.draft_failed(&id, f);
            return;
        }
        match self.store.draft(&id) {
            Ok(d) => {
                // Written on meanwhile: that revision goes after its own quiet.
                if d.revision > rev && self.store.draft_remote(&id).ok().flatten().is_some_and(|r| r.state == "saved") {
                    self.drafts.due.entry(id.clone()).or_insert(Instant::now() + QUIET);
                }
                self.draft_notify(&id, &a, self.draft_server(&d));
            }
            Err(_) if self.store.draft_remote(&id).ok().flatten().is_some_and(|r| r.state == "sent") => {
                if let Some(d) = kept.as_deref().and_then(|k| self.store.draft(k).ok()) {
                    self.draft_touched(&d);
                }
                self.draft_tell(&id, &a, DraftServer::SentElsewhere, kept);
            }
            Err(_) => self.draft_notify(&id, &a, DraftServer::Local),
        }
        crate::log::ok_or_note("change not announced", self.changed(vec![a], vec![], false, true, false, false));
    }
    /// At quit: every draft waiting for its quiet goes now, for 2 s at most (the rest at the
    /// next launch, which finds them newer than their copy).
    pub(super) async fn flush_drafts_at_quit(&mut self) {
        for t in self.drafts.due.values_mut() {
            *t = Instant::now();
        }
        self.drafts_tick();
        let end = Instant::now() + Duration::from_secs(2);
        while !self.drafts.running.is_empty() {
            match tokio::time::timeout_at(end.into(), self.jobs.join_next()).await {
                Ok(Some(Ok(d))) => self.finish(d).await,
                Ok(Some(Err(_))) => {}
                _ => break,
            }
        }
    }
}
