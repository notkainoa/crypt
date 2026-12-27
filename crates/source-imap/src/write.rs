use super::*;
use imap_next::imap_types::{
    command::{CommandBody, StoreModifier},
    extensions::uidplus::UidElement,
    flag::{Flag, FlagPerm, StoreResponse, StoreType},
    response::Code,
};
fn generation(r: &wire::Reply) -> Result<u32> {
    r.codes
        .iter()
        .find_map(|c| {
            if let Code::UidValidity(n) = c {
                Some(n.get())
            } else {
                None
            }
        })
        .ok_or(Error::Protocol)
}
fn writable(r: &wire::Reply) -> bool {
    r.codes.contains(&Code::ReadWrite)
        && !r.codes.contains(&Code::ReadOnly)
        && !r.codes.contains(&Code::UidNotSticky)
}
fn permanent(r: &wire::Reply, flag: &Flag<'_>) -> bool {
    r.codes.iter().any(|c|matches!(c,Code::PermanentFlags(f) if f.iter().any(|p|matches!(p,FlagPerm::Flag(v) if v==flag))))
}
async fn select(w: &mut wire::Wire, f: &Folder) -> Result<wire::Reply> {
    w.command(CommandBody::select(f.name.clone()).map_err(|_| Error::Protocol)?)
        .await
}
fn identity(items: &[Item]) -> Option<(u32, String)> {
    let uid = items.iter().find_map(|i| {
        if let Item::Uid(v) = i {
            Some(v.get())
        } else {
            None
        }
    })?;
    let size = items.iter().find_map(|i| {
        if let Item::Rfc822Size(v) = i {
            Some(*v)
        } else {
            None
        }
    })?;
    let date = items.iter().find_map(|i| {
        if let Item::InternalDate(d) = i {
            Some(d.as_ref().timestamp())
        } else {
            None
        }
    })?;
    let mid = items.iter().find_map(|i| {
        if let Item::Envelope(e) = i {
            e.message_id.clone().into_option()
        } else {
            None
        }
    })?;
    if mid.is_empty() || mid.len() > 1024 {
        return None;
    }
    Some((
        uid,
        format!("{size}:{date}:{}", URL_SAFE_NO_PAD.encode(mid)),
    ))
}
#[cfg(test)]
mod each_tests;
async fn evidence(w: &mut wire::Wire, set: &str) -> Result<Vec<(u32, String)>> {
    Ok(w.query(&format!(
        "UID FETCH {set} (UID RFC822.SIZE INTERNALDATE ENVELOPE)"
    ))
    .await?
    .data
    .into_iter()
    .filter_map(|d| match d {
        Data::Fetch { items, .. } => identity(items.as_ref()),
        _ => None,
    })
    .collect())
}
fn numbers(v: &[UidElement]) -> Vec<u32> {
    v.iter().flat_map(|e| match e {
        UidElement::Single(n) => n.get()..=n.get(),
        UidElement::Range(a, b) => a.get().min(b.get())..=a.get().max(b.get()),
    }).collect()
}
/// How many numbers they are, without writing them out: a range can claim four thousand million.
fn how_many(v: &[UidElement]) -> u64 {
    v.iter().map(|e| if let UidElement::Range(a, b) = e { u64::from(a.get().abs_diff(b.get())) + 1 } else { 1 }).sum()
}
/// The originals of one answer about copies, each with its copy. None where it contradicts itself: it
/// names more originals than copies, one of either twice, or far more (`most`) than were asked for. A
/// range may run over numbers nobody asked for, whose messages are long gone: those don't count.
fn pairs(source: &[UidElement], destination: &[UidElement], asked: &[u32], most: u64) -> Option<Vec<(u32, u32)>> {
    let once = |v: &[u32]| v.iter().collect::<std::collections::BTreeSet<_>>().len() == v.len();
    if how_many(destination) > most {
        return None;
    }
    let to = numbers(destination);
    let from: Vec<u32> = if how_many(source) == to.len() as u64 {
        numbers(source)
    } else {
        // (One more than there are copies is too many: the same range can be named a million times.)
        source.iter().flat_map(|e| {
            let (a, b) = match e {
                UidElement::Single(n) => (n.get(), n.get()),
                UidElement::Range(a, b) => (a.get().min(b.get()), a.get().max(b.get())),
            };
            asked[asked.partition_point(|u| *u < a)..].iter().copied().take_while(move |u| *u <= b)
        }).take(to.len() + 1).collect()
    };
    (from.len() == to.len() && once(&from) && once(&to)).then(|| from.into_iter().zip(to).collect())
}
/// What the server says of its copies (COPYUID, RFC 4315): for each of the messages it says it
/// copied, of those asked for, the UIDVALIDITY and UID of its copy. It can say so in more than one
/// answer, and the same twice. If one contradicts itself, or two each other (one original with two
/// copies, or one copy for two originals), nothing is known of any. By this alone an original is taken
/// away and its copy found again.
fn copies(codes: &[Code<'_>], asked: &[u32]) -> BTreeMap<u32, (u32, u32)> {
    let most = (asked.len() as u64 * 2).max(1024);
    let mut asked = asked.to_vec();
    asked.sort_unstable();
    asked.dedup();
    let mut out = BTreeMap::new();
    let mut taken = BTreeMap::new();
    for c in codes {
        if let Code::CopyUid { uid_validity, source, destination } = c {
            let Some(pairs) = pairs(source.0.as_ref(), destination.0.as_ref(), &asked, most) else { return BTreeMap::new() };
            for (old, new) in pairs {
                let new = (uid_validity.get(), new);
                if *out.entry(old).or_insert(new) != new || *taken.entry(new).or_insert(old) != old {
                    return BTreeMap::new();
                }
            }
        }
    }
    out.retain(|old, _| asked.binary_search(old).is_ok());
    out
}
/// Takes away originals whose copies the server has named: marked as deleted, then removed, they alone.
/// "Busy, try again later" is asked again here, for up to four seconds each: left for the next try, the
/// mail is in both places till then, and for good where its folder is numbered anew meanwhile or another
/// device moves the copy on. (Only as the command's own answer. After a warning the answer is still to
/// come: asked again, each command would take the one before it's answer for its own.)
async fn take_away(w: &mut wire::Wire, set: imap_next::imap_types::sequence::SequenceSet) -> Result<()> {
    for step in 0..2 {
        let mut wait = std::time::Duration::from_millis(250);
        loop {
            let body = if step == 0 {
                CommandBody::store(set.clone(), StoreType::Add, StoreResponse::Silent, vec![Flag::Deleted], true).map_err(|_| Error::Protocol)?
            } else {
                CommandBody::ExpungeUid { sequence_set: set.clone() }
            };
            match w.command(body).await {
                Err(Error::Provider(p)) if p.kind == s::FailureKind::Unavailable && w.answered && wait <= std::time::Duration::from_secs(2) => {
                    tokio::time::sleep(wait).await;
                    wait *= 2;
                }
                // Refused for good (no more room, or no right to, are said in ways of their own): they
                // stay, and without the mark, or the next program that tidies up would take them away.
                Err(why) if step == 1 && (matches!(why, Error::Refused) || w.answered && matches!(&why, Error::Provider(p) if matches!(p.kind, s::FailureKind::Permission | s::FailureKind::InvalidRequest | s::FailureKind::Refused))) => {
                    w.command(CommandBody::store(set, StoreType::Remove, StoreResponse::Silent, vec![Flag::Deleted], true).map_err(|_| Error::Protocol)?).await?;
                    return Err(why);
                }
                done => {
                    done?;
                    break;
                }
            }
        }
    }
    Ok(())
}
impl Imap {
    pub async fn ensure_snooze_folder(&mut self) -> Result<()> {
        let name = inbox_api::SNOOZE_LABEL;
        if !self.writes {
            return Err(Error::Unsupported);
        }
        if self.folders.values().any(|f| f.name == name) {
            return Ok(());
        }
        let wire = &mut self.state.get_mut().wire;
        let create = CommandBody::create(name).map_err(|_| Error::Protocol)?;
        match wire.command(create).await {
            // Another client may have created it since LIST. Confirm it exists either way.
            Ok(_) | Err(Error::Refused) => {
                self.folders = Self::list_folders(wire, &self.account, &self.caps).await?;
                if self.folders.values().any(|f| f.name == name) { Ok(()) } else { Err(Error::Refused) }
            }
            Err(e) => Err(e),
        }
    }
    pub async fn writable_folders(&self) -> Result<Vec<s::WritableFolder>> {
        if !self.writes {
            return Err(Error::Unsupported);
        }
        let mut st = self.state.lock().await;
        let mut boxes = vec![];
        for (k, f) in &self.folders {
            if f.role == s::Role::All {
                continue;
            }
            match select(&mut st.wire, f).await {
                Ok(r) if writable(&r) => boxes.push(s::WritableFolder {
                    id: k.clone(),
                    read: permanent(&r, &Flag::Seen),
                    star: permanent(&r, &Flag::Flagged),
                }),
                Ok(_) | Err(Error::Refused) => (),
                Err(e) => return Err(e),
            }
        }
        Ok(boxes)
    }
    pub(super) async fn witness(&self, key: &str, dest: &str) -> Result<String> {
        let (from, g, uid) = self.locate(key)?;
        let to = self.folders.get(dest).ok_or(Error::Gone)?;
        let mut st = self.state.lock().await;
        if st.wire.examine(&from.name).await?.0 != g {
            return Err(Error::InvalidCheckpoint);
        }
        // Messages without an identifying header can still move with COPYUID, but cannot
        // be rebound after losing that acknowledgement.
        let sig = evidence(&mut st.wire, &uid.to_string())
            .await?
            .into_iter()
            .find(|v| v.0 == uid)
            .map(|v| v.1)
            .unwrap_or_default();
        let r = select(&mut st.wire, to).await?;
        if !writable(&r) {
            return Err(Error::Unsupported);
        }
        let first = r
            .codes
            .iter()
            .find_map(|c| {
                if let Code::UidNext(n) = c {
                    Some(n.get())
                } else {
                    None
                }
            })
            .ok_or(Error::Unsupported)?;
        Ok(format!("{}:{first}:{sig}", generation(&r)?))
    }
    /// Where a move that was cut off has left its message. With an answer after which nobody looks again
    /// (or where the message is still only in its original folder, e.g. its copy was removed elsewhere
    /// before an Undo) the original stays, and not with our mark "deleted" on it: the next program that
    /// tidies up would take it away, which nobody would see coming. If the connection goes just then,
    /// the move is looked into once more, and so is this.
    pub(super) async fn recover_move(&self, key: &str, dest: &str, witness: &str) -> Result<s::MoveLocation> {
        use s::FailureKind::{InvalidRequest, Permission, Refused};
        let found = self.find_moved(key, dest, witness).await;
        let given_up = match &found {
            Ok(at) => matches!(at, s::MoveLocation::Ambiguous | s::MoveLocation::Original),
            Err(Error::Provider(p)) => matches!(p.kind, Permission | InvalidRequest | Refused),
            Err(e) => matches!(e, Error::Gone | Error::InvalidCheckpoint | Error::Refused | Error::Unsupported),
        };
        if given_up {
            self.unmark(key).await?;
        }
        found
    }
    /// Takes the mark "deleted" off a message whose move is given up. Only where it can be ours: a server
    /// that moves by itself is never asked to set one, nor is it set in All Mail. (One that another
    /// program set after ours can't be told from it. Before the copy, theirs came off as well.)
    async fn unmark(&self, key: &str) -> Result<()> {
        let (from, g, uid) = self.locate(key)?;
        let has = |c: &str| self.caps.iter().any(|s| s == c);
        if !self.writes || from.all_mail || has("MOVE") || !has("UIDPLUS") {
            return Ok(());
        }
        let mut st = self.state.lock().await;
        let r = select(&mut st.wire, from).await?;
        // (Numbered anew: which one it is now isn't known.)
        if generation(&r)? != g || !writable(&r) || !permanent(&r, &Flag::Deleted) || st.wire.search_uids(&format!("UID SEARCH UID {uid} DELETED")).await?.is_empty() {
            return Ok(());
        }
        st.wire.command(CommandBody::store(uid, StoreType::Remove, StoreResponse::Silent, vec![Flag::Deleted], true).map_err(|_| Error::Protocol)?).await?;
        Ok(())
    }
    async fn find_moved(
        &self,
        key: &str,
        dest: &str,
        witness: &str,
    ) -> Result<s::MoveLocation> {
        use s::MoveLocation::*;
        let (from, g, uid) = self.locate(key)?;
        let to = self.folders.get(dest).ok_or(Error::Gone)?;
        let mut sp = witness.splitn(3, ':');
        let dest_gen: u32 = sp
            .next()
            .and_then(|n| n.parse().ok())
            .ok_or(Error::Protocol)?;
        let floor: u32 = sp
            .next()
            .and_then(|n| n.parse().ok())
            .ok_or(Error::Protocol)?;
        let sig = sp.next().ok_or(Error::Protocol)?;
        if sig.is_empty() {
            return Ok(Ambiguous);
        }
        let mut st = self.state.lock().await;
        if st.wire.examine(&from.name).await?.0 != g {
            return Ok(Ambiguous);
        }
        let original = evidence(&mut st.wire, &uid.to_string())
            .await?
            .iter()
            .any(|(n, s)| *n == uid && s == sig);
        if st.wire.examine(&to.name).await?.0 != dest_gen {
            return Ok(Ambiguous);
        }
        // Gmail's All Mail has the message from before the move, so it's looked for there by its
        // Message-ID, not among what has come since.
        let (query, floor) = if to.all_mail {
            let mid = sig.rsplit(':').next().and_then(|v| URL_SAFE_NO_PAD.decode(v).ok()).and_then(|v| String::from_utf8(v).ok()).filter(|m| m.is_ascii() && !m.contains(['"', '\\', '\r', '\n']));
            let Some(mid) = mid else { return Ok(Ambiguous) };
            (format!("UID SEARCH HEADER Message-ID \"{mid}\""), 0)
        } else {
            (format!("UID SEARCH UID {floor}:*"), floor)
        };
        let ids = st.wire.search_uids(&query).await?;
        // A batch moves up to 1,000 at once: its witnesses share one floor.
        if ids.len() > 2048 {
            return Ok(Ambiguous);
        }
        let ids = ids
            .into_iter()
            .filter(|n| *n >= floor)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let matches = if ids.is_empty() {
            vec![]
        } else {
            evidence(&mut st.wire, &ids)
                .await?
                .into_iter()
                .filter(|(_, s)| s == sig)
                .collect()
        };
        Ok(match (original, matches.as_slice()) {
            (true, []) => Original,
            (false, [(n, _)]) => Destination(format!("{dest}:{dest_gen}:{n}")),
            // In All Mail either way: still where it was, so not moved.
            (true, _) if to.all_mail => Original,
            // Out of All Mail is a copy: it's there still, and where it was to go.
            (true, [(n, _)]) if from.all_mail => Destination(format!("{dest}:{dest_gen}:{n}")),
            // Without MOVE it is a copy, then the source taken away: cut short between the two,
            // the message is in both places. The rest of it is done now.
            (true, [(n, _)]) if self.writes && !self.caps.iter().any(|c| c == "MOVE") && self.caps.iter().any(|c| c == "UIDPLUS") => {
                // But for a copy that is marked as deleted, by the person at another device maybe: it goes
                // at the next tidying, and then the original is all there is.
                if st.wire.search_uids(&format!("UID SEARCH UID {n} UNDELETED")).await?.is_empty() {
                    return Ok(Ambiguous);
                }
                let r = select(&mut st.wire, from).await?;
                if generation(&r)? != g || !writable(&r) || !permanent(&r, &Flag::Deleted) {
                    return Ok(Ambiguous);
                }
                take_away(&mut st.wire, uid.try_into().map_err(|_| Error::Protocol)?).await?;
                Destination(format!("{dest}:{dest_gen}:{n}"))
            }
            _ => Ambiguous,
        })
    }
    /// A draft's copy (round 8): APPENDed to the Drafts folder with \Draft \Seen, its UID from
    /// APPENDUID, then the previous copy flagged deleted and expunged by UID. Append first: if
    /// it fails, nothing is lost and the previous copy stays. UIDPLUS is required.
    pub(super) async fn save_draft_copy(&self, raw: &[u8], previous: Option<&s::DraftCopy>) -> Result<s::DraftCopy> {
        if !self.writes || !self.caps.iter().any(|s| s == "UIDPLUS") {
            return Err(Error::Unsupported);
        }
        let (key, f) = self.folders.iter().find(|(_, f)| f.role == s::Role::Drafts).ok_or(Error::Unsupported)?;
        // Over the server's APPENDLIMIT: said before trying (the draft shows Off{tooLarge}).
        self.check_append(raw.len())?;
        let reply = {
            let mut st = self.state.lock().await;
            let cmd = CommandBody::append(f.name.clone(), vec![Flag::Seen, Flag::Draft], None, raw.to_vec()).map_err(|_| Error::Protocol)?;
            st.wire.command(cmd).await?
        };
        let copy = match reply.codes.iter().find_map(|c| if let Code::AppendUid { uid_validity, uid } = c { Some((uid_validity.get(), uid.get())) } else { None }) {
            Some((uv, uid)) => self.copy_identity(&mut self.state.lock().await.wire,key,uv,uid).await?,
            // Saved, its number not said: found by the marker it carries, or each save would leave
            // another copy behind.
            None => {
                let marker = s::header_fields(raw).into_iter().find(|(n, _)| n.eq_ignore_ascii_case(inbox_mail::DRAFT_REVISION)).map(|(_, v)| v.trim().to_owned());
                self.find_draft_copy("", Some(marker.as_deref().ok_or(Error::Uncertain)?)).await?.ok_or(Error::Uncertain)?
            }
        };
        if let Some(p) = previous.filter(|p| p.entry != copy.entry) {
            // Sent (or deleted) elsewhere in this very moment: what was just saved isn't its next
            // version. It goes, and the caller finds out what became of the draft.
            if !self.draft_stands(&mut self.state.lock().await.wire, &p.entry).await? {
                self.remove_draft(&copy.entry).await?;
                return Err(Error::Gone);
            }
            match self.remove_draft(&p.entry).await {
                Ok(()) | Err(Error::Gone) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(copy)
    }
    /// Whether a draft still stands in its folder: not sent, moved or deleted from elsewhere (some
    /// programs only mark it deleted).
    pub(super) async fn draft_stands(&self, wire: &mut wire::Wire, key: &str) -> Result<bool> {
        match self.draft_address(wire, key).await {
            Ok((folder, g, uid)) => Ok(wire.examine(&folder.name).await?.0 == g && !wire.search_uids(&format!("UID SEARCH UID {uid} UNDELETED")).await?.is_empty()),
            Err(Error::Gone) => Ok(false),
            Err(e) => Err(e),
        }
    }
    /// The copy last written: still in Drafts (Same), else in Sent by its Message-ID (Sent),
    /// else Gone. (Another client's edit replaces the message, so it reads as Gone here.)
    pub(super) async fn check_draft_copy(&self, copy: &s::DraftCopy, mid: &str) -> Result<s::DraftCheck> {
        let mut st = self.state.lock().await;
        if self.draft_stands(&mut st.wire, &copy.entry).await? {
            return Ok(s::DraftCheck::Same { entry: copy.entry.clone() });
        }
        let id = mid.trim_matches(['<', '>']);
        if !id.is_empty() && !id.contains(['"', '\\', '\r', '\n'])
            && let Some(sent) = self.folders.values().find(|f| f.role == s::Role::Sent)
        {
            st.wire.examine(&sent.name).await?;
            if !st.wire.search_uids(&format!("UID SEARCH HEADER Message-ID \"<{id}>\"")).await?.is_empty() {
                return Ok(s::DraftCheck::Sent);
            }
        }
        Ok(s::DraftCheck::Gone)
    }
    /// A copy whose APPEND's answer was lost, by the revision marker it carried (round 13: the
    /// Message-ID is the draft's for its life, the same on every save), or by its Message-ID
    /// for an older build's.
    pub(super) async fn find_draft_copy(&self, mid: &str, marker: Option<&str>) -> Result<Option<s::DraftCopy>> {
        let id = mid.trim_matches(['<', '>']);
        let query = match marker.filter(|m| !m.is_empty() && m.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')) {
            Some(m) => format!("UID SEARCH HEADER {} \"{m}\"", inbox_mail::DRAFT_REVISION),
            None if id.is_empty() || id.contains(['"', '\\', '\r', '\n']) => return Ok(None),
            None => format!("UID SEARCH HEADER Message-ID \"<{id}>\""),
        };
        let (key, f) = self.folders.iter().find(|(_, f)| f.role == s::Role::Drafts).ok_or(Error::Unsupported)?;
        let mut st = self.state.lock().await;
        let (uv, _) = st.wire.examine(&f.name).await?;
        match st.wire.search_uids(&query).await?.into_iter().max() {
            Some(uid) => Ok(Some(self.copy_identity(&mut st.wire,key,uv,uid).await?)),
            None => Ok(None),
        }
    }
    /// Flag one message deleted and expunge only it (UID EXPUNGE). Without UIDPLUS a plain
    /// EXPUNGE could remove other messages someone else flagged, so it is refused.
    pub(super) async fn remove_draft(&self, key: &str) -> Result<()> {
        if !self.writes || !self.caps.iter().any(|s| s == "UIDPLUS") {
            return Err(Error::Unsupported);
        }
        let mut st = self.state.lock().await;
        let (folder, g, uid) = self.draft_address(&mut st.wire,key).await?;
        let r = select(&mut st.wire, folder).await?;
        if generation(&r)? != g {
            // The folder was recreated: its UIDs mean other messages now.
            return Err(Error::Gone);
        }
        if !writable(&r) || !permanent(&r, &Flag::Deleted) {
            return Err(Error::Unsupported);
        }
        let cmd = CommandBody::store(uid, StoreType::Add, StoreResponse::Silent, vec![Flag::Deleted], true)
            .map_err(|_| Error::Protocol)?;
        st.wire.command(cmd).await?;
        st.wire
            .command(CommandBody::ExpungeUid {
                sequence_set: uid.try_into().map_err(|_| Error::Protocol)?,
            })
            .await?;
        Ok(())
    }
    /// Witnesses for moving many messages of one folder to `dest` (as Imap::witness gives one):
    /// the destination's UIDVALIDITY and UIDNEXT now, and each message's identity, read by set.
    pub(super) async fn witnesses(&self, keys: &[String], dest: &str) -> Result<Vec<String>> {
        let mut locs = vec![];
        for k in keys {
            locs.push(self.locate(k)?);
        }
        let Some((from, g, _)) = locs.first().copied() else { return Ok(vec![]) };
        if locs.iter().any(|(f, gg, _)| f.name != from.name || *gg != g) {
            return Err(Error::Unsupported);
        }
        let to = self.folders.get(dest).ok_or(Error::Gone)?;
        let mut st = self.state.lock().await;
        if st.wire.examine(&from.name).await?.0 != g {
            return Err(Error::InvalidCheckpoint);
        }
        let set = locs.iter().map(|l| l.2.to_string()).collect::<Vec<_>>().join(",");
        let sigs: BTreeMap<u32, String> = evidence(&mut st.wire, &set).await?.into_iter().collect();
        let r = select(&mut st.wire, to).await?;
        if !writable(&r) {
            return Err(Error::Unsupported);
        }
        let first = r.codes.iter().find_map(|c| if let Code::UidNext(n) = c { Some(n.get()) } else { None }).ok_or(Error::Unsupported)?;
        let gen_to = generation(&r)?;
        Ok(locs.iter().map(|(_, _, u)| format!("{gen_to}:{first}:{}", sigs.get(u).cloned().unwrap_or_default())).collect())
    }
    /// Many messages of one folder at once: UID STORE by set for read and star; UID MOVE by set
    /// for a move (UID COPY, then STORE \Deleted and UID EXPUNGE of that set, where MOVE is
    /// missing; refused without UIDPLUS, whose COPYUID gives the new UIDs and whose UID EXPUNGE
    /// touches nothing else). Out of Gmail's All Mail it is UID COPY alone, and nothing is ever
    /// flagged deleted or expunged there. Per message: Changed (with its new key after a move), Unchanged
    /// (already so), Gone (not in the folder now), Uncertain (moved but its new UID not said).
    async fn apply_set(&self, op: s::BoundOperation) -> Result<s::ApplyReport> {
        let mut locs = vec![];
        for t in &op.targets {
            let (f, g, u) = self.locate(&t.key)?;
            locs.push((t.key.clone(), f, g, u));
        }
        let (folder, g) = (locs[0].1, locs[0].2);
        if locs.iter().any(|(_, f, gg, _)| f.name != folder.name || *gg != g) {
            return Err(Error::Unsupported);
        }
        let mut st = self.state.lock().await;
        let r = select(&mut st.wire, folder).await?;
        if generation(&r)? != g {
            return Err(Error::InvalidCheckpoint);
        }
        if !writable(&r) {
            return Err(Error::Unsupported);
        }
        let all = locs.iter().map(|l| l.3.to_string()).collect::<Vec<_>>().join(",");
        let mut present: BTreeMap<u32, (bool, bool)> = BTreeMap::new();
        for d in st.wire.query(&format!("UID FETCH {all} (UID FLAGS)")).await?.data {
            if let Data::Fetch { items, .. } = d
                && let Some((uid, unread, starred)) = mime::flags(items.as_ref())
            {
                present.insert(uid, (unread, starred));
            }
        }
        let mut out: BTreeMap<String, (s::Outcome, Option<String>)> = BTreeMap::new();
        let mut todo: Vec<u32> = vec![];
        let mut by_uid: BTreeMap<u32, String> = BTreeMap::new();
        for (k, _, _, u) in &locs {
            by_uid.insert(*u, k.clone());
            match (present.get(u), &op.action) {
                (None, _) => {
                    out.insert(k.clone(), (s::Outcome::Gone, None));
                }
                (Some((unread, _)), s::Action::SetRead(v)) if !*unread == *v => {
                    out.insert(k.clone(), (s::Outcome::Unchanged, None));
                }
                (Some((_, starred)), s::Action::SetStar(v)) if *starred == *v => {
                    out.insert(k.clone(), (s::Outcome::Unchanged, None));
                }
                _ => todo.push(*u),
            }
        }
        if !todo.is_empty() {
            let set: imap_next::imap_types::sequence::SequenceSet = todo.iter().map(u32::to_string).collect::<Vec<_>>().join(",").as_str().try_into().map_err(|_| Error::Protocol)?;
            match &op.action {
                s::Action::SetRead(v) | s::Action::SetStar(v) => {
                    let flag = if matches!(op.action, s::Action::SetRead(_)) { Flag::Seen } else { Flag::Flagged };
                    if !permanent(&r, &flag) {
                        return Err(Error::Unsupported);
                    }
                    st.wire.command(CommandBody::store(set, if *v { StoreType::Add } else { StoreType::Remove }, StoreResponse::Silent, vec![flag], true).map_err(|_| Error::Protocol)?).await?;
                    for u in &todo {
                        out.insert(by_uid[u].clone(), (s::Outcome::Changed, None));
                    }
                }
                s::Action::Move { from, to } => {
                    // Test hook (writes exist only for a loopback fixture): a server without MOVE.
                    let no_move = inbox_source::lab_var_os!("INBOX_TEST_NO_MOVE").is_some();
                    let has = |c: &str| self.caps.iter().any(|s| s == c) && !(no_move && c == "MOVE");
                    if !has("UIDPLUS") || self.folders.get(from).map(|f| &f.name) != Some(&folder.name) {
                        return Err(Error::Unsupported);
                    }
                    let dest = self.folders.get(to).ok_or(Error::Gone)?;
                    let to_name = dest.name.clone();
                    // Gmail keeps the message in All Mail whatever else it's in; only Trash and
                    // Spam take it out, by a move of the server's own.
                    let stays = folder.all_mail && !(has("MOVE") && matches!(dest.role, s::Role::Trash | s::Role::Junk));
                    let mailbox = || to_name.clone().try_into().map_err(|_| Error::Protocol);
                    // The source must be able to go before a copy is made.
                    if !stays && !has("MOVE") && !permanent(&r, &Flag::Deleted) {
                        return Err(Error::Unsupported);
                    }
                    let reply = if stays {
                        st.wire.command(CommandBody::Copy { sequence_set: set.clone(), mailbox: mailbox()?, uid: true }).await?
                    } else if has("MOVE") {
                        // RFC 6851: one command, atomic on the server (never a copy left half done).
                        st.wire.command(CommandBody::Move { sequence_set: set.clone(), mailbox: mailbox()?, uid: true }).await?
                    } else {
                        // Round 12: COPY, then only what the server says it copied (COPYUID names
                        // the source UID) is flagged deleted and expunged by UID: a copy not
                        // confirmed leaves its source where it was (Uncertain), never removed.
                        // (Without a mark "deleted" of another program's: the copy would have it too, and
                        // go at the next tidying.)
                        st.wire.command(CommandBody::store(set.clone(), StoreType::Remove, StoreResponse::Silent, vec![Flag::Deleted], true).map_err(|_| Error::Protocol)?).await?;
                        let c = st.wire.command(CommandBody::Copy { sequence_set: set.clone(), mailbox: mailbox()?, uid: true }).await?;
                        let copied = copies(&c.codes, &todo);
                        if !copied.is_empty() {
                            let done: imap_next::imap_types::sequence::SequenceSet = copied.keys().map(u32::to_string).collect::<Vec<_>>().join(",").as_str().try_into().map_err(|_| Error::Protocol)?;
                            take_away(&mut st.wire, done).await?;
                        }
                        c
                    };
                    let mut moved = copies(&reply.codes, &todo);
                    for u in &todo {
                        out.insert(by_uid[u].clone(), match moved.remove(u) {
                            Some((generation, new)) => (s::Outcome::Changed, Some(format!("{to}:{generation}:{new}"))),
                            // MOVE without COPYUID: moved, its new UID unknown (found again by
                            // its witness). So too a copy that leaves nothing to take away.
                            None if has("MOVE") || stays => (s::Outcome::Uncertain, None),
                            // Round 13: a COPY the server didn't confirm: the source stays.
                            None => (s::Outcome::CopiedUnconfirmed, None),
                        });
                    }
                }
                _ => return Err(Error::Unsupported),
            }
        }
        Ok(s::ApplyReport {
            targets: op.targets.iter().map(|t| {
                let (outcome, replacement) = out.remove(&t.key).unwrap_or((s::Outcome::Uncertain, None));
                s::TargetResult { key: t.key.clone(), outcome, replacement }
            }).collect(),
        })
    }
    /// A message's folder, opened for changes, and its number there. Numbered anew between the look
    /// and the opening, it is looked for again: it has an ID of its own, and is there as before. That
    /// passed for "its number is gone", and a whole group of marks took its mail out of the app.
    async fn gmail_open(&self, wire: &mut wire::Wire, id: u64) -> Result<(wire::Reply, u32)> {
        for _ in 0..3 {
            let (_, folder, g, uid) = self.gmail_address(wire, id, None).await?;
            let reply = select(wire, folder).await?;
            if generation(&reply)? == g {
                return Ok((reply, uid));
            }
        }
        // Still at it: the change goes again later.
        Err(Error::Offline)
    }
    // A stable message can change physical UIDs between the two halves (e.g. leaving
    // Trash). Resolve it afresh for each STORE. Add/remove only the journal's labels:
    // replacing the complete label list would overwrite concurrent work on other labels.
    async fn gmail_apply(&self, op: &s::BoundOperation) -> Result<s::ApplyReport> {
        let mut st = self.state.lock().await;
        let mut targets = Vec::new();
        for t in &op.targets {
            let id = self.gmail_id(&t.key).ok_or(Error::Unsupported)?;
            let mut patches = [Vec::new(), Vec::new()];
            for patch in op.memberships.iter().filter(|p| p.entry == t.key) {
                let f = self.folders.get(&patch.collection).ok_or(Error::Gone)?;
                if let Some(label) = f.gmail_label() {
                    patches[usize::from(patch.desired)].push(label.to_owned());
                }
            }
            let flag = match op.action {
                s::Action::SetRead(v) => Some((Flag::Seen, v)),
                s::Action::SetStar(v) => Some((Flag::Flagged, v)),
                s::Action::AddMembership(_) | s::Action::RemoveMembership(_) => None,
                _ => return Err(Error::Unsupported),
            };
            for add in [true, false] {
                let labels = &patches[usize::from(add)];
                if labels.is_empty() && (flag.is_none() || !add) { continue }
                let (reply, u) = self.gmail_open(&mut st.wire, id).await?;
                if !writable(&reply) { return Err(Error::Unsupported) }
                if let Some((ref flag, on)) = flag {
                    if !permanent(&reply,flag) { return Err(Error::Unsupported) }
                    st.wire.command(CommandBody::store(u, if on { StoreType::Add } else { StoreType::Remove },
                        StoreResponse::Silent, vec![flag.clone()], true).map_err(|_| Error::Protocol)?).await?;
                    break;
                }
                st.wire.gmail_store(u,add,labels).await?;
            }
            targets.push(s::TargetResult { key: t.key.clone(), outcome: s::Outcome::Changed,replacement:None });
        }
        Ok(s::ApplyReport { targets })
    }
    /// Many Gmail messages on one connection, each by itself: what the server says of one (it is
    /// gone, or the change is refused) ends that one, as when it goes alone, and not the others.
    async fn gmail_apply_each(&self, op: s::BoundOperation) -> Result<s::ApplyReport> {
        let mut targets: Vec<s::TargetResult> = Vec::with_capacity(op.targets.len());
        let mut lost = false;
        for t in op.targets {
            let key = t.key.clone();
            let one = s::BoundOperation { id: op.id.clone(), action: op.action.clone(), memberships: op.memberships.clone(), targets: vec![t] };
            let outcome = if lost {
                s::Outcome::Uncertain
            } else {
                match self.gmail_apply(&one).await {
                    Ok(_) => s::Outcome::Changed,
                    Err(e) if e.not_found() => s::Outcome::Gone,
                    Err(Error::Refused) => s::Outcome::Denied,
                    Err(Error::Unsupported) => s::Outcome::Conflict,
                    // The connection went: what was done before is kept, and the rest goes again.
                    Err(Error::Offline) if !targets.is_empty() => {
                        lost = true;
                        s::Outcome::Uncertain
                    }
                    Err(e) => return Err(e),
                }
            };
            targets.push(s::TargetResult { key, outcome, replacement: None });
        }
        Ok(s::ApplyReport { targets })
    }
    pub(super) async fn apply_bound(&self, op: s::BoundOperation) -> Result<s::ApplyReport> {
        if !self.writes {
            return Err(Error::Unsupported);
        }
        if self.gmail() && op.targets.len() > 1 { return self.gmail_apply_each(op).await; }
        if self.gmail() { return self.gmail_apply(&op).await; }
        // Round 12: a move of one message too goes the set's way (MOVE, or a COPY confirmed by
        // COPYUID before its source goes, where MOVE is missing; was refused without MOVE).
        if op.targets.len() > 1 || matches!(op.action, s::Action::Move { .. }) {
            return self.apply_set(op).await;
        }
        let [t] = op.targets.as_slice() else {
            return Err(Error::Unsupported);
        };
        let (folder, g, uid) = self.locate(&t.key)?;
        let mut st = self.state.lock().await;
        let r = select(&mut st.wire, folder).await?;
        if generation(&r)? != g {
            return Err(Error::InvalidCheckpoint);
        }
        if !writable(&r) {
            return Err(Error::Unsupported);
        }
        let mut replacement = None;
        match op.action {
            s::Action::SetRead(v) | s::Action::SetStar(v) => {
                let flag = if matches!(op.action, s::Action::SetRead(_)) {
                    Flag::Seen
                } else {
                    Flag::Flagged
                };
                if !permanent(&r, &flag) {
                    return Err(Error::Unsupported);
                }
                let mut cmd = CommandBody::store(
                    uid,
                    if v { StoreType::Add } else { StoreType::Remove },
                    StoreResponse::Silent,
                    vec![flag],
                    true,
                )
                .map_err(|_| Error::Protocol)?;
                if self.caps.iter().any(|s| s == "CONDSTORE") {
                    // A folder may have none (NOMODSEQ), whatever the server says of itself: the
                    // flag alone is set then, as on a server without CONDSTORE.
                    let reply = match st.wire.query(&format!("UID FETCH {uid} (UID MODSEQ)")).await {
                        Err(Error::Refused) => vec![],
                        reply => reply?.data,
                    };
                    let seq = reply
                        .into_iter()
                        .find_map(|d| match d {
                            Data::Fetch { items, .. }
                                if items
                                    .as_ref()
                                    .iter()
                                    .any(|i| matches!(i,Item::Uid(n) if n.get()==uid)) =>
                            {
                                items.as_ref().iter().find_map(|i| {
                                    if let Item::ModSeq(n) = i {
                                        Some(n.get())
                                    } else {
                                        None
                                    }
                                })
                            }
                            _ => None,
                        });
                    if let (Some(seq), CommandBody::Store { modifiers, .. }) = (seq, &mut cmd) {
                        modifiers.push(StoreModifier::UnchangedSince(seq));
                    }
                }
                st.wire.command(cmd).await?;
            }
            s::Action::Move { from, to } => {
                if !self.caps.iter().any(|s| s == "MOVE")
                    || !self.caps.iter().any(|s| s == "UIDPLUS")
                    || self.folders.get(&from).map(|f| &f.name) != Some(&folder.name)
                {
                    return Err(Error::Unsupported);
                }
                let to_name = &self.folders.get(&to).ok_or(Error::Gone)?.name;
                let r = st
                    .wire
                    .command(CommandBody::Move {
                        sequence_set: uid.try_into().map_err(|_| Error::Protocol)?,
                        mailbox: to_name.clone().try_into().map_err(|_| Error::Protocol)?,
                        uid: true,
                    })
                    .await?;
                replacement = Some(
                    r.codes
                        .iter()
                        .find_map(|c| {
                            if let Code::CopyUid {
                                uid_validity,
                                source,
                                destination,
                            } = c
                                && let [UidElement::Single(old)] = source.0.as_ref()
                                && old.get() == uid
                                && let [UidElement::Single(new)] = destination.0.as_ref()
                            {
                                Some(format!("{to}:{uid_validity}:{new}"))
                            } else {
                                None
                            }
                        })
                        .ok_or(Error::Uncertain)?,
                );
            }
            _ => return Err(Error::Unsupported),
        }
        Ok(s::ApplyReport {
            targets: vec![s::TargetResult {
                key: t.key.clone(),
                outcome: s::Outcome::Changed,
                replacement,
            }],
        })
    }
}

#[cfg(test)]
mod copies_tests {
    use super::*;
    use imap_next::imap_types::extensions::uidplus::UidSet;
    use std::num::NonZeroU32;

    fn said(from: Vec<UidElement>, to: Vec<UidElement>) -> Vec<Code<'static>> {
        let set = |v: Vec<UidElement>| UidSet(v.try_into().expect("not empty"));
        vec![Code::CopyUid { uid_validity: n(7), source: set(from), destination: set(to) }]
    }
    fn n(v: u32) -> NonZeroU32 {
        NonZeroU32::new(v).expect("a number")
    }
    /// Taken away is only what the server names one copy for, each its own.
    #[test]
    fn a_copy_is_known_only_where_each_has_one() {
        use UidElement::{Range, Single};
        let good = said(vec![Single(n(3)), Range(n(5), n(6))], vec![Range(n(20), n(22))]);
        assert_eq!(copies(&good, &[3, 5, 6]), BTreeMap::from([(3, (7, 20)), (5, (7, 21)), (6, (7, 22))]));
        assert_eq!(copies(&good, &[5]), BTreeMap::from([(5, (7, 21))]), "only what was asked for");
        assert_eq!(copies(&said(vec![Single(n(3))], vec![Single(n(20))]), &[3, 4]), BTreeMap::from([(3, (7, 20))]), "one of two was copied");
        assert_eq!(copies(&said(vec![Range(n(3), n(5))], vec![Range(n(20), n(21))]), &[3, 5]), BTreeMap::from([(3, (7, 20)), (5, (7, 21))]), "4 was gone long ago");
        assert!(copies(&said(vec![Range(n(3), n(5))], vec![Single(n(20))]), &[3, 4, 5]).is_empty(), "too few copies");
        assert!(copies(&said(vec![Single(n(3)), Single(n(4))], vec![Single(n(20)), Single(n(20))]), &[3, 4]).is_empty(), "one copy for two");
        assert!(copies(&[Code::ReadWrite], &[3]).is_empty(), "nothing said");
        assert!(copies(&said(vec![Single(n(3)), Single(n(3))], vec![Single(n(20)), Single(n(21))]), &[3, 4]).is_empty(), "one original twice");
    }
    /// The server can say it in more than one answer. Two that don't agree prove nothing, of any mail.
    #[test]
    fn answers_that_contradict_each_other_prove_nothing() {
        use UidElement::Single;
        let one = |old: u32, new: u32| said(vec![Single(n(old))], vec![Single(n(new))]).remove(0);
        assert_eq!(copies(&[one(3, 20), one(4, 21)], &[3, 4]), BTreeMap::from([(3, (7, 20)), (4, (7, 21))]), "one answer for each");
        assert_eq!(copies(&[one(3, 20), one(3, 20)], &[3, 4]), BTreeMap::from([(3, (7, 20))]), "said twice");
        assert!(copies(&[one(3, 20), one(4, 20)], &[3, 4]).is_empty(), "one copy for two");
        assert!(copies(&[one(3, 20), one(9, 20)], &[3, 4]).is_empty(), "also where the other wasn't asked for");
        assert!(copies(&[one(3, 20), one(3, 21)], &[3, 4]).is_empty(), "two copies of one");
        let bad = said(vec![Single(n(4)), Single(n(5))], vec![Single(n(22))]).remove(0);
        assert!(copies(&[one(3, 20), bad], &[3, 4, 5]).is_empty(), "one that contradicts itself");
    }
    /// UID ranges are counted directly instead of expanding every UID into memory, and
    /// inconsistent copy responses are rejected.
    #[test]
    fn copy_ranges_are_counted_without_expanding() {
        use UidElement::{Range, Single};
        // (Longer than what is still written out, `most`.)
        let wide = || Range(n(1), n(5_000));
        assert!(copies(&said(vec![Single(n(3))], vec![wide()]), &[3]).is_empty());
        assert!(copies(&said(vec![wide()], vec![wide()]), &[3]).is_empty());
        assert!(copies(&said(vec![wide()], vec![Single(n(20))]), &[3, 4]).is_empty(), "one copy for two");
        assert_eq!(copies(&said(vec![wide()], vec![Range(n(20), n(21))]), &[4, 3]), BTreeMap::from([(3, (7, 20)), (4, (7, 21))]));
    }
}
