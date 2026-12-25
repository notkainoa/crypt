//! The same change to many messages of a Gmail mailbox at once: one FETCH that says which message
//! has which number and how it stands, one STORE of what is added and one of what is taken off, and
//! the FETCH again. A number that isn't the expected message's (X-GM-MSGID), or a message that isn't
//! as expected, is never in the STORE.
use super::{
    write::{generation, permanent, select, writable},
    *,
};
use imap_next::imap_types::{
    command::CommandBody,
    flag::{Flag, StoreResponse, StoreType},
};
use s::SetOutcome;

/// What is asked of every message: labels as Gmail names them, or a flag.
struct Wanted {
    /// The places it is to be in or not, All Mail's own (derived) one too.
    boxes: Vec<(String, bool)>,
    add: Vec<String>,
    remove: Vec<String>,
    flag: Option<(Flag<'static>, bool)>,
}
/// How much of what is wanted a message has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Has {
    All,
    Some,
    None,
}
/// A message by Gmail's ID, and its number in the mailbox.
type Member = (u64, u32);

impl Imap {
    /// None: not a change for a set.
    fn wanted(&self, op: &s::BoundOperation) -> Result<Option<Wanted>> {
        let flag = match op.action {
            s::Action::SetRead(on) => Some((Flag::Seen, on)),
            s::Action::SetStar(on) => Some((Flag::Flagged, on)),
            s::Action::AddMembership(_) | s::Action::RemoveMembership(_) => None,
            _ => return Ok(None),
        };
        let mut want = Wanted { boxes: vec![], add: vec![], remove: vec![], flag };
        for m in &op.memberships {
            let folder = self.folders.get(&m.collection).ok_or(Error::Gone)?;
            // A message leaves All Mail for Trash and Spam, and gets another number.
            if matches!(folder.role, s::Role::Trash | s::Role::Junk) {
                return Ok(None);
            }
            if let Some(label) = folder.gmail_label() {
                let labels = if m.desired { &mut want.add } else { &mut want.remove };
                labels.push(label.to_owned());
            }
            want.boxes.push((m.collection.clone(), m.desired));
        }
        let labels = !want.add.is_empty() || !want.remove.is_empty();
        Ok((labels != want.flag.is_some()).then_some(want))
    }
    fn has(&self, want: &Wanted, m: &wire::GmailMessage, stream: &str) -> Has {
        let right: Vec<bool> = match &want.flag {
            Some((Flag::Seen, on)) => vec![m.unread != *on],
            Some((_, on)) => vec![m.starred == *on],
            None => {
                let boxes = self.gmail_boxes(m, stream);
                want.boxes.iter().map(|(b, on)| boxes.contains(b) == *on).collect()
            }
        };
        if right.iter().all(|r| *r) {
            Has::All
        } else if right.contains(&true) {
            Has::Some
        } else {
            Has::None
        }
    }
    /// How each of these stands now; None: another message has the number, or none has.
    async fn standing(&self, wire: &mut wire::Wire, want: &Wanted, stream: &str, these: &[Member]) -> Result<Vec<Option<Has>>> {
        let uids: Vec<u32> = these.iter().map(|m| m.1).collect();
        let found: BTreeMap<u32, wire::GmailMessage> = wire.gmail_messages(&uids).await?.into_iter().map(|m| (m.uid, m)).collect();
        Ok(these.iter().map(|(id, uid)| found.get(uid).filter(|m| m.message == *id).map(|m| self.has(want, m, stream))).collect())
    }
    /// Added first, then taken off, as for one message: cut short between the two, it is in both
    /// places rather than in none.
    async fn store_set(wire: &mut wire::Wire, want: &Wanted, uids: &[u32]) -> Result<()> {
        if let Some((flag, on)) = &want.flag {
            let set: SequenceSet = uid_set(uids).as_str().try_into().map_err(|_| Error::Protocol)?;
            let kind = if *on { StoreType::Add } else { StoreType::Remove };
            wire.command(CommandBody::store(set, kind, StoreResponse::Silent, vec![flag.clone()], true).map_err(|_| Error::Protocol)?).await?;
            return Ok(());
        }
        wire.gmail_store(uids, true, &want.add).await?;
        wire.gmail_store(uids, false, &want.remove).await
    }
    /// One command's worth: `these` in the open mailbox, `out` theirs. What is in `out` holds when
    /// it ends early too. `begin` is asked before anything is sent, with the places in `these` it is for.
    async fn change_part(&self, wire: &mut wire::Wire, want: &Wanted, stream: &str, (these, look): (&[Member], &[bool]), out: &mut [SetOutcome], begin: impl Fn(&[usize]) -> bool) -> Result<()> {
        let mut send = vec![];
        for (i, has) in self.standing(wire, want, stream, these).await?.into_iter().enumerate() {
            out[i] = match has {
                None => SetOutcome::Elsewhere,
                Some(Has::All) => SetOutcome::Already,
                Some(Has::Some) => SetOutcome::Partly,
                Some(Has::None) if look[i] => SetOutcome::Before,
                Some(Has::None) => {
                    send.push(i);
                    SetOutcome::Untouched
                }
            };
        }
        if send.is_empty() {
            return Ok(());
        }
        if !begin(&send) {
            return Err(Error::Offline);
        }
        // From here on it may have been done, whatever is answered or if nothing is.
        for i in &send {
            out[*i] = SetOutcome::Unsure;
        }
        let sent: Vec<Member> = send.iter().map(|i| these[*i]).collect();
        let uids: Vec<u32> = sent.iter().map(|m| m.1).collect();
        let stored = Self::store_set(wire, want, &uids).await;
        if !matches!(stored, Ok(()) | Err(Error::Refused)) {
            return stored;
        }
        let now = match self.standing(wire, want, stream, &sent).await {
            Ok(now) => now,
            // Refused, and the connection gone with it: the refusal is what matters.
            Err(e) => return stored.and(Err(e)),
        };
        for (i, has) in send.into_iter().zip(now) {
            match has {
                Some(Has::All) => out[i] = SetOutcome::Changed,
                // Refused, and seen as it was: this one isn't in doubt.
                Some(Has::None) if stored.is_err() => out[i] = SetOutcome::Untouched,
                _ => {}
            }
        }
        stored
    }
    /// `Source::apply_alike`. An error means that nothing was sent.
    pub(super) async fn apply_members(&self, op: s::BoundOperation, members: Vec<s::SetMember>, progress: s::SetProgress) -> Result<s::SetReport> {
        if !self.writes || !self.gmail() {
            return Err(Error::Unsupported);
        }
        let mut report = s::SetReport { members: vec![SetOutcome::Untouched; members.len()], refused: false, failed: None };
        let Some(want) = self.wanted(&op)? else {
            report.refused = true;
            return Ok(report);
        };
        let Some(first) = members.first() else { return Ok(report) };
        let stream = first.location.rsplitn(3, ':').nth(2).ok_or(Error::Gone)?;
        let folder = self.folders.get(stream).ok_or(Error::Gone)?;
        // Out of any other mailbox a message goes with its label, and couldn't be seen again.
        if want.flag.is_none() && !folder.all_mail {
            return Err(Error::Unsupported);
        }
        let mut st = self.state.lock().await;
        let reply = select(&mut st.wire, folder).await?;
        let now = generation(&reply)?;
        if !writable(&reply) || want.flag.as_ref().is_some_and(|(flag, _)| !permanent(&reply, flag)) {
            return Err(Error::Unsupported);
        }
        // A number from before the mailbox was numbered anew (UIDVALIDITY) is nobody's.
        let mut here = vec![];
        for (i, m) in members.iter().enumerate() {
            match (self.gmail_id(&m.key), self.locate(&m.location)) {
                (Some(id), Ok((f, at, uid))) if at == now && f.name == folder.name => here.push((i, (id, uid))),
                _ => report.members[i] = SetOutcome::Elsewhere,
            }
        }
        for part in here.chunks(s::SET_PART) {
            let these: Vec<Member> = part.iter().map(|p| p.1).collect();
            let look: Vec<bool> = part.iter().map(|p| members[p.0].look).collect();
            let mut out = vec![SetOutcome::Untouched; part.len()];
            let done = self.change_part(&mut st.wire, &want, stream, (&these, &look), &mut out, |sent| progress.begin(sent.iter().map(|i| part[*i].0))).await;
            for (p, outcome) in part.iter().zip(out) {
                report.members[p.0] = outcome;
            }
            match done {
                Ok(()) => {}
                // It may be about one message of this part: the others are still asked for.
                Err(Error::Refused) => report.refused = true,
                Err(e) => {
                    report.failed = Some(e);
                    break;
                }
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests;
