//! Invitations (round 12; docs/engine.md "Round 12: invitations"): a message's calendar parts
//! read from its original bytes (nothing marked read), parsed by inbox_mail::invite, and the
//! person's answer sent to the organiser as an iMIP REPLY through the normal send. Round 13: the
//! answer is kept (what, when, the sequence it answered: InvitationFacts.answer), the REPLY is
//! threaded with the invitation, and a new answer replaces one still held.
use super::*;
use inbox_mail::invite;

/// An invitation message read: its invitations, and its Message-ID and References.
pub(super) type Read = (Vec<invite::Invitation>, (Option<String>, Vec<String>));
/// What RespondInvitation asks: the uid, the instance when it says one, and the answer.
pub(super) type Asked = (String, Option<String>, invite::Partstat);
/// The REPLY's PRODID.
const PRODID: &str = "-//Anomaly//Inbox//EN";

/// One invitation, with its start and end in the person's local time, and the person's answer
/// to it as kept (round 13).
fn facts(i: invite::Invitation, kept: Option<inbox_store::identity::InviteAnswer>) -> InvitationFacts {
    let local = |w: &invite::When| invite::local(w, inbox_core::LocalClock::system(w.utc_ms).offset_s);
    let answer = kept.map(|k| {
        // A later version of the invitation (a higher SEQUENCE): the answer stands when only
        // its words changed; a new time or place wants a new answer.
        let mut changed = vec![];
        if i.sequence > k.sequence {
            if i.start.as_ref().map(|w| w.utc_ms) != k.start_ms || i.end.as_ref().map(|w| w.utc_ms) != k.end_ms {
                changed.push("time");
            }
            if i.location.trim() != k.location.trim() {
                changed.push("place");
            }
        }
        KeptAnswer { stands: changed.is_empty(), changed, answer: partstat(&k.answer), at_ms: k.at_ms, sequence: k.sequence, held: k.held }
    });
    InvitationFacts { instance: instance(&i), local_start: i.start.as_ref().map(local), local_end: i.end.as_ref().map(local), invitation: i, answer, replaced: false }
}
fn partstat(v: &str) -> invite::Partstat {
    match v {
        "ACCEPTED" => invite::Partstat::Accepted,
        "TENTATIVE" => invite::Partstat::Tentative,
        "DECLINED" => invite::Partstat::Declined,
        other => invite::Partstat::Other(other.into()),
    }
}
/// The key an answer is kept under: the event's UID, and the instance (RECURRENCE-ID) or "".
fn instance(i: &invite::Invitation) -> String {
    i.recurrence_id.as_ref().map(|w| w.utc_ms.to_string()).unwrap_or_default()
}
/// When one is over, on this computer's clock.
fn over_ms(i: &invite::Invitation) -> Option<i64> {
    i.over_ms(&|at| i64::from(inbox_core::LocalClock::system(at).offset_s) * 1000)
}
/// When one is over, for the table: by the clock on the wall (true) where its end moves with the person.
fn end_of(i: &invite::Invitation) -> (Option<i64>, bool) {
    const HALF: i64 = 12 * 3_600_000;
    let by = |ahead: i64| i.over_ms(&|_| ahead);
    let Some(wall) = by(0) else { return (None, false) };
    if by(HALF) == Some(wall - HALF) && by(-HALF) == Some(wall + HALF) { (Some(wall), true) } else { (over_ms(i), false) }
}
/// An answer that isn't sent, and why.
fn refused(why: &'static str) -> Fault {
    Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, why))
}
/// The one of a message's invitations an answer is for. A series and a moved date of it share a
/// uid, so `at` (`InvitationFacts.instance`) picks between them; None is the first with that uid.
/// An empty uid: the person pressed before the file was read, so it is the one that is still `open`, and
/// none where there are several (the mail is open by then, and shows which it answers).
fn answered<'a>(list: &'a [invite::Invitation], uid: &str, at: Option<&str>, open: &dyn Fn(&invite::Invitation) -> bool) -> Result<&'a invite::Invitation> {
    if !uid.is_empty() {
        return list.iter().find(|i| i.uid == uid && at.is_none_or(|at| instance(i) == at)).ok_or(Fault::Stale);
    }
    let asks = || list.iter().filter(|i| i.method == Some(invite::Method::Request) && !i.uid.is_empty());
    let Some(first) = asks().find(|i| open(i)) else { return asks().next().ok_or(Fault::Invalid) };
    // (The same event is often in a mail twice, in its text and as a file.)
    if asks().any(|i| open(i) && (&i.uid, instance(i)) != (&first.uid, instance(first))) {
        return Err(refused("invitationSeveral"));
    }
    Ok(first)
}
/// The invitation message's own Message-ID and References, from its original bytes (an
/// invitation's headers often aren't kept), for the REPLY's threading.
fn thread_ids(raw: &[u8]) -> (Option<String>, Vec<String>) {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").or_else(|| raw.windows(2).position(|w| w == b"\n\n")).unwrap_or(raw.len().min(64 * 1024));
    let head = String::from_utf8_lossy(&raw[..end]).replace("\r\n", "\n").replace("\n ", " ").replace("\n\t", " ");
    let field = |name: &str| head.lines().find(|l| l.len() > name.len() && l.is_char_boundary(name.len()) && l[..name.len()].eq_ignore_ascii_case(name) && l[name.len()..].starts_with(':')).map(|l| l[name.len() + 1..].trim().to_owned());
    let ids = |v: &str| v.split('<').filter_map(|p| p.split_once('>').map(|(id, _)| id.trim().to_owned())).filter(|id| id.contains('@') && !id.contains(char::is_whitespace) && id.len() <= 512).collect::<Vec<_>>();
    let mid = field("Message-ID").and_then(|v| ids(&v).into_iter().next());
    let mut refs = field("References").map(|v| ids(&v)).unwrap_or_default();
    refs.truncate(32);
    (mid, refs)
}
/// What's kept of one, for the row, the opened mail and the answer to go by.
fn fact(i: &invite::Invitation, own: &[String]) -> inbox_store::invites::InviteFact {
    let mine = |a: &str| own.iter().any(|o| o.eq_ignore_ascii_case(a.trim()));
    let (end_ms, wall) = end_of(i);
    inbox_store::invites::InviteFact {
        uid: i.uid.clone(),
        instance: instance(i),
        sequence: i.sequence,
        organizer: i.organizer.as_ref().map(|o| o.address.clone()).unwrap_or_default(),
        asks: i.asks(&mine),
        off: i.called_off(),
        end_ms,
        wall,
    }
}
/// The app's own reading of an invitation as it comes in: nobody waits for its answer.
const OWN: u64 = u64::MAX;
const RECENT_MS: i64 = 60 * 86_400_000;
/// The app's own readings: how many are under way, and what waits.
#[derive(Default)]
pub(super) struct Reading {
    reading: usize,
    waiting: std::collections::VecDeque<(Key, String)>,
    /// The accounts whose earlier mail was looked through.
    looked: BTreeSet<String>,
}

impl Worker {
    /// A mail with a calendar file has come, or its text has: the file is read once, in the background,
    /// so its row knows whether there's anything to accept. Only recent mail: an old event is over.
    pub(super) fn read_invitation(&mut self, key: &Key, message: &str) {
        let now = submission::now();
        let wanted = || -> inbox_store::Result<bool> {
            Ok(self.store.has_calendar(&key.account, message)? && self.store.invitation_open(&key.account, message, now)?.is_none() && self.store.entry_date(&key.account, message)?.is_some_and(|d| d > now - RECENT_MS))
        };
        if wanted().unwrap_or(false) && !self.store.is_demo_account(&key.account).unwrap_or(true) {
            self.invitations.waiting.push_back((key.clone(), message.to_owned()));
            self.read_next_invitation();
        }
    }
    /// Those that were here before Aplos read any, or whose reading failed: once in each run, after the
    /// account's first round.
    pub(super) fn read_earlier_invitations(&mut self, a: &str) {
        if !self.invitations.looked.insert(a.to_owned()) || self.store.is_demo_account(a).unwrap_or(true) {
            return;
        }
        for (entry, conversation) in crate::log::ok_or_note("invitations not read yet", self.store.calendars_unread(a, submission::now() - RECENT_MS)).unwrap_or_default() {
            self.invitations.waiting.push_back((Key::new(a, conversation), entry));
        }
        self.read_next_invitation();
    }
    /// Two at a time: each is a connection of its own to the mail server.
    fn read_next_invitation(&mut self) {
        while self.invitations.reading < 2 && let Some((key, message)) = self.invitations.waiting.pop_front() {
            if !self.accounts.contains_key(&key.account) || !self.fetches(&key.account) {
                continue;
            }
            if crate::log::ok_or_note("reading an invitation", self.invitation(OWN, key, message, None)).is_some() {
                self.invitations.reading += 1;
            }
        }
    }
    /// Keeps what a mail's invitations say, and sorts every conversation it changes again: its own, and
    /// one whose event it calls off.
    fn keep_invitations(&mut self, key: &Key, message: &str, list: &[invite::Invitation]) -> Result<()> {
        let own = self.store.own_addresses(&key.account)?;
        let facts: Vec<_> = list.iter().map(|i| fact(i, &own)).collect();
        let before = self.store.invitation_open(&key.account, message, submission::now())?;
        self.store.remember_invites(&key.account, message, &facts)?;
        // An app at rest wakes as the event ends.
        if facts.iter().any(|f| f.asks && f.end_ms.is_some()) {
            self.triage_kick();
        }
        if before.is_none() {
            let mut touched = self.store.same_event(&key.account, message)?;
            touched.extend(self.store.entry_conversation(&key.account, message)?);
            touched.sort_unstable();
            touched.dedup();
            for c in touched {
                self.aplos_answered(&key.account, &c);
            }
        }
        Ok(())
    }
    /// Invitations that have ended since: their mail waits for no answer any more.
    pub(super) fn invitations_ended(&mut self) {
        for (a, c) in crate::log::ok_or_note("invitations that ended", self.store.invites_ended(submission::now())).unwrap_or_default() {
            self.aplos_answered(&a, &c);
        }
    }
    /// A send the server refused. An invitation's answer among them never reached the organiser, so
    /// the invitation is to be answered again, or the answer it replaced stands.
    pub(super) fn refuse_submission(&mut self, op: i64, why: &s::SendFailure) -> inbox_store::Result<()> {
        let invitation = self.store.answers_message(op)?;
        self.store.reject_submission(op, why)?;
        if let Some((a, message)) = invitation {
            self.aplos_invite_answered(&a, &message);
        }
        Ok(())
    }
    /// Invitation (answer None) or RespondInvitation (answer Some): the message's original bytes
    /// first, from the provider.
    pub(super) fn invitation(&mut self, id: u64, key: Key, message: String, answer: Option<Asked>) -> Result<()> {
        self.store.entry_conversation(&key.account, &message)?.ok_or(Fault::Stale)?;
        let remote = self.remote(&key.account)?;
        let dir = self.dir.clone();
        self.jobs.spawn(async move {
            // An answer isn't given up the first time the server is too slow to sign in to. One that
            // can't be reached at all fails at once, and is said at once.
            let mut tries = 0;
            let result = caught("invitation", async {
                loop {
                let began = Instant::now();
                let r = async {
                    let (src, _, _) = remote.clone().open_source(&dir, false).await?;
                    let raw = src.raw_message(&message, 4 << 20).await?;
                    let mut list = vec![];
                    for part in source_imap::calendar_parts(&raw) {
                        if let Ok(v) = invite::parse(&part) {
                            list.extend(v);
                        }
                    }
                    Ok::<_, Fault>((list, thread_ids(&raw)))
                }
                .await;
                tries += 1;
                // Too slow is "unavailable" once the server has taken the connection.
                let slow = match &r {
                    Err(Fault::Offline) => true,
                    Err(Fault::Provider(p)) => p.kind == s::FailureKind::Unavailable,
                    _ => false,
                };
                if answer.is_none() || tries == 3 || !slow || began.elapsed() < Duration::from_secs(10) {
                    break r;
                }
            }
            })
            .await;
            Done::Invitations { id, key, message, answer, result }
        });
        Ok(())
    }
    pub(super) fn finish_invitations(&mut self, id: u64, key: Key, message: &str, answer: Option<Asked>, result: Result<Read>) {
        let answering = answer.is_some();
        if let Ok((list, _)) = &result {
            crate::log::ok_or_note("keeping what an invitation asks", self.keep_invitations(&key, message, list));
        }
        if id == OWN {
            self.invitations.reading = self.invitations.reading.saturating_sub(1);
            self.read_next_invitation();
            return;
        }
        let r = result.and_then(|(list, ids)| match answer {
            None => list.into_iter().map(|mut i| {
                // Called off in a mail of its own: said on the invitation as if it were in this one.
                if self.store.called_off_since(&key.account, message, &i.uid, &instance(&i))? {
                    i.status = Some("CANCELLED".into());
                }
                let replaced = self.store.invitation_replaced(&key.account, message, &i.uid, &instance(&i))?;
                let kept = self.store.invite_answer(&key.account, &i.uid, &instance(&i))?;
                Ok(InvitationFacts { replaced, ..facts(i, kept) }) }).collect::<Result<Vec<_>>>().map(Answer::Invitations),
            Some((uid, at, part)) => self.answer_invitation(&key, &list, ids, (&uid, at.as_deref()), part, message),
        });
        let answered = answering && r.is_ok();
        self.reply(id, r);
        if answered {
            self.aplos_invite_answered(&key.account, message);
        }
    }
    /// The REPLY, to the organiser from the address the invitation names (one of the account's),
    /// with a line of text and the REPLY as text/calendar; method=REPLY, threaded with the
    /// invitation (round 13: In-Reply-To and References, and on Gmail its thread), then the
    /// normal send (hold, undo, the send gate, the outbox). A reply of an earlier answer still
    /// held is taken back first (round 13: one reply goes, the last).
    fn answer_invitation(&mut self, key: &Key, list: &[invite::Invitation], ids: (Option<String>, Vec<String>), (uid, at): (&str, Option<&str>), part: invite::Partstat, message: &str) -> Result<Answer> {
        let own = self.store.own_addresses(&key.account)?;
        let mine = |a: &str| own.iter().any(|o| o.eq_ignore_ascii_case(a.trim()));
        let over = |i: &invite::Invitation| over_ms(i).is_some_and(|end| end <= submission::now());
        let open = |i: &invite::Invitation| i.asks(&mine) && !i.called_off() && !over(i) && !self.store.invitation_replaced(&key.account, message, &i.uid, &instance(i)).unwrap_or(false);
        let inv = answered(list, uid, at, &open)?;
        let uid = inv.uid.as_str();
        // The last word before anything goes out: however the answer was asked for, none is sent to an
        // organiser whose event is over or called off.
        if inv.called_off() || self.store.invitation_replaced(&key.account, message, uid, &instance(inv))? {
            return Err(refused("invitationOff"));
        }
        if over(inv) {
            return Err(refused("invitationOver"));
        }
        let me = inv
            .attendees
            .iter()
            .find(|a| own.iter().any(|o| o.eq_ignore_ascii_case(&a.address)))
            .ok_or(refused("notInvited"))?;
        let organizer = inv.organizer.as_ref().map(|o| o.address.clone()).filter(|a| a.contains('@')).ok_or(Fault::Invalid)?;
        let (word, says, kept) = match part {
            invite::Partstat::Accepted => ("Accepted", "has accepted", "ACCEPTED"),
            invite::Partstat::Tentative => ("Maybe", "might attend", "TENTATIVE"),
            invite::Partstat::Declined => ("Declined", "has declined", "DECLINED"),
            _ => return Err(Fault::Invalid),
        };
        let rid = instance(inv);
        if let Some(prev) = self.store.invite_answer(&key.account, uid, &rid)?.and_then(|k| k.held)
            && self.store.discard_held_send(prev)?
        {
            crate::log::note("invitation", format!("an earlier answer still held was replaced (send {prev})"));
        }
        let ics = invite::reply(inv, &me.address, part, submission::now(), PRODID).map_err(|_| Fault::Invalid)?;
        let mut d = inbox_mail::make_draft(&key.account, &own, inbox_mail::Mode::New, None).ok_or(Fault::Invalid)?;
        let from = self.store.select_from(&key.account, Some(&me.address), &[]).or_else(|_| self.store.select_from(&key.account, None, &[]))?;
        d.from = Some(from.address);
        d.fields.to = vec![organizer];
        d.fields.subject = format!("{word}: {}", inv.summary).chars().take(900).collect();
        let who = if me.name.trim().is_empty() { me.address.clone() } else { me.name.clone() };
        d.fields.body = format!("{who} {says}.\n");
        // Round 13: in the invitation's conversation (its thread on Gmail).
        let (mid, mut refs) = ids;
        if let Some(m) = mid {
            if !refs.contains(&m) {
                refs.push(m.clone());
            }
            d.parent_id = Some(m);
            d.refs = refs;
        }
        d.thread = Some(key.id.clone());
        self.store.save_new_draft(&d)?;
        let t = inbox_store::blobs::take(&self.dir, ics.as_bytes(), Some(ics.len() as u64), super::outfiles::sha())?;
        let mut att = super::outfiles::row("reply.ics", "text/calendar; method=REPLY; charset=UTF-8".into(), t.blob, t.size, inbox_mail::AttachState::Ready, None);
        att.sha256 = t.sha256;
        let d = self.store.add_attachment(&d.id, att)?;
        let o = self.freeze_submission(&d, None)?;
        let kept = inbox_store::identity::InviteAnswer {
            answer: kept.into(),
            at_ms: submission::now(),
            sequence: inv.sequence,
            start_ms: inv.start.as_ref().map(|w| w.utc_ms),
            end_ms: inv.end.as_ref().map(|w| w.utc_ms),
            location: inv.location.clone(),
            held: Some(o.id),
        };
        self.store.set_invite_answer(&key.account, uid, &rid, &kept)?;
        self.store.set_message_answer(&key.account, message, &kept)?;
        self.changed(vec![key.account.clone()], vec![], true, false, false, false)?;
        Ok(Answer::Submission(self.explained(o)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is kept of an end holds after a journey: a whole day and a time without a zone go along.
    #[test]
    fn an_end_on_the_wall_goes_along_with_the_person() {
        let end = |lines: &str| end_of(&invite::parse(format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:choir@example.org\r\n{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n", lines.replace('|', "\r\n")).as_bytes()).unwrap()[0]);
        let utc = |at: &str| Some(at.parse::<jiff::Timestamp>().unwrap().as_millisecond());
        assert_eq!(end("DTSTART;VALUE=DATE:20261224"), (utc("2026-12-25T00:00:00Z"), true));
        assert_eq!(end("DTSTART:20261224T170000|DTEND:20261224T180000"), (utc("2026-12-24T18:00:00Z"), true));
        assert_eq!(end("DTSTART:20261224T170000Z|DTEND:20261224T180000Z"), (utc("2026-12-24T18:00:00Z"), false));
        assert_eq!(end("DTSTART:20261224T170000Z|RRULE:FREQ=DAILY"), (None, false));
    }

    /// A weekly series and one moved date of it in one file, as calendars send them.
    #[test]
    fn an_answer_goes_to_the_date_it_was_given_for() {
        let event = |rid: &str, start: &str| format!("BEGIN:VEVENT\r\nUID:choir@example.org\r\nDTSTAMP:20261224T100000Z\r\nDTSTART:{start}\r\n{rid}SUMMARY:Choir\r\nORGANIZER:mailto:beta@example.org\r\nATTENDEE:mailto:alpha@example.org\r\nEND:VEVENT\r\n");
        let moved = "RECURRENCE-ID:20270103T150000Z\r\n";
        let file = |events: [String; 2]| invite::parse(format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\n{}END:VCALENDAR\r\n", events.concat()).as_bytes()).unwrap();
        for list in [
            file([event("RRULE:FREQ=WEEKLY\r\n", "20261227T150000Z"), event(moved, "20270103T180000Z")]),
            file([event(moved, "20270103T180000Z"), event("RRULE:FREQ=WEEKLY\r\n", "20261227T150000Z")]),
        ] {
            for i in &list {
                let at = facts(i.clone(), None).instance;
                assert_eq!(answered(&list, &i.uid, Some(&at), &|_| true).unwrap().recurrence_id, i.recurrence_id);
                // Pressed before the file was read: the one that is still open.
                assert_eq!(answered(&list, "", Some(""), &|x| x == i).unwrap(), i);
            }
            assert_eq!(answered(&list, "choir@example.org", None, &|_| true).ok(), list.first());
            assert_eq!(answered(&list, "choir@example.org", Some("1"), &|_| true), Err(Fault::Stale));
            // None open: the first, whose reason is said. Several: nobody can tell which was meant.
            assert_eq!(answered(&list, "", Some(""), &|_| false).ok(), list.first());
            assert_eq!(answered(&list, "", Some(""), &|_| true), Err(refused("invitationSeveral")));
            // The same one in the text and as a file is one.
            let twice = [list[0].clone(), list[0].clone()];
            assert_eq!(answered(&twice, "", Some(""), &|_| true).ok(), list.first());
            let called_off: Vec<_> = list.iter().cloned().map(|i| invite::Invitation { method: Some(invite::Method::Cancel), ..i }).collect();
            assert_eq!(answered(&called_off, "", None, &|_| true), Err(Fault::Invalid));
        }
    }
}
