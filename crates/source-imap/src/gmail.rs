//! Gmail identifies a message independently of the mailbox UID used to reach it.
//! Fetch the small identity/label record first; a second folder costs no headers.
use super::*;
use std::collections::BTreeSet;

impl Folder {
    pub(super) fn gmail_label(&self) -> Option<&str> {
        if self.all_mail {
            return None;
        }
        Some(match self.role {
            s::Role::Inbox => r"\Inbox",
            s::Role::Junk => r"\Spam",
            s::Role::Trash => r"\Trash",
            s::Role::Sent => r"\Sent",
            s::Role::Drafts => r"\Draft",
            s::Role::Important => r"\Important",
            s::Role::Flagged => r"\Starred",
            _ => &self.name,
        })
    }
}

impl Imap {
    pub(super) fn gmail(&self) -> bool {
        self.caps
            .iter()
            .any(|c| c.eq_ignore_ascii_case("X-GM-EXT-1"))
    }
    pub(super) fn gmail_id(&self, entry: &str) -> Option<u64> {
        entry
            .strip_prefix(&self.account)?
            .strip_prefix(":gm:")?
            .parse()
            .ok()
    }
    pub(super) fn gmail_entry(&self, m: &wire::GmailMessage) -> String {
        format!("{}:gm:{}", self.account, m.message)
    }
    pub(super) fn gmail_boxes(&self, m: &wire::GmailMessage, selected: &str) -> Vec<String> {
        let mut boxes = BTreeSet::new();
        let mut archived = true;
        let mut archive = None;
        for (key, f) in &self.folders {
            let Some(name) = f.gmail_label() else {
                archive = Some(key);
                continue;
            };
            if key == selected
                || m.labels
                    .iter()
                    .any(|l| l == name || (name.starts_with('\\') && l.eq_ignore_ascii_case(name)))
            {
                boxes.insert(key.clone());
                if matches!(
                    f.role,
                    s::Role::Inbox
                        | s::Role::Trash
                        | s::Role::Junk
                        | s::Role::Sent
                        | s::Role::Drafts
                ) {
                    archived = false;
                }
            }
        }
        if archived && let Some(key) = archive {
            boxes.insert(key.clone());
        }
        boxes.into_iter().collect()
    }
    pub(super) fn placement(&self, m: &wire::GmailMessage, stream: &str) -> s::Change {
        s::Change::Placements {
            entry: self.gmail_entry(m),
            collections: self.gmail_boxes(m, stream),
            unread: m.unread,
            starred: m.starred,
        }
    }
    // A foreground source needn't load thousands of UID bindings. Search the disjoint
    // All Mail, Spam and Trash mailboxes; if All Mail is hidden, try visible labels.
    pub(super) async fn gmail_address<'a>(
        &'a self,
        wire: &mut wire::Wire,
        message: u64,
        only: Option<s::Role>,
    ) -> Result<(&'a str, &'a Folder, u32, u32)> {
        let all = self.folders.values().any(|f| f.all_mail);
        for (stream, f) in self
            .folders
            .iter()
            .filter(|(_, f)| f.all_mail)
            .chain(self.folders.iter().filter(|(_, f)| !f.all_mail))
        {
            if only.map_or(
                all && !f.all_mail && !matches!(f.role, s::Role::Junk | s::Role::Trash),
                |role| f.role != role,
            ) {
                continue;
            }
            let (generation, _) = wire.examine(&f.name).await?;
            if let Some(uid) = wire.gmail_search(message).await? {
                return Ok((stream, f, generation, uid));
            }
        }
        Err(Error::Gone)
    }
    pub(super) async fn draft_address<'a>(
        &'a self,
        wire: &mut wire::Wire,
        key: &str,
    ) -> Result<(&'a Folder, u32, u32)> {
        if self.gmail()
            && let Some(id) = self.gmail_id(key)
        {
            let (_, f, g, u) = self.gmail_address(wire, id, Some(s::Role::Drafts)).await?;
            return Ok((f, g, u));
        }
        self.locate(key)
    }
    pub(super) async fn copy_identity(
        &self,
        wire: &mut wire::Wire,
        stream: &str,
        generation: u32,
        uid: u32,
    ) -> Result<s::DraftCopy> {
        let entry = if self.gmail() {
            if wire.examine(&self.folders[stream].name).await?.0 != generation {
                return Err(Error::InvalidCheckpoint);
            }
            let messages = wire.gmail_messages(&[uid]).await?;
            self.gmail_entry(
                messages
                    .iter()
                    .find(|m| m.uid == uid)
                    .ok_or(Error::Uncertain)?,
            )
        } else {
            format!("{stream}:{generation}:{uid}")
        };
        Ok(s::DraftCopy {
            server: entry.clone(),
            entry,
        })
    }
    pub(super) async fn resolve<'a>(
        &'a self,
        wire: &mut wire::Wire,
        key: &'a str,
    ) -> Result<(&'a str, &'a Folder, u32, u32)> {
        if self.gmail()
            && let Some(id) = self.gmail_id(key)
        {
            return self.gmail_address(wire, id, None).await;
        }
        let (f, g, u) = self.locate(key)?;
        Ok((key.rsplitn(3, ':').nth(2).ok_or(Error::Gone)?, f, g, u))
    }
    pub(super) fn mapped_headers(
        &self,
        changes: &mut Vec<s::Change>,
        m: &wire::GmailMessage,
        stream: &str,
    ) {
        let key = self.gmail_entry(m);
        let thread = format!("{}:gmt:{}", self.account, m.thread);
        changes.retain_mut(|change| {
            match change {
                s::Change::Conversation(c) => c.key.clone_from(&thread),
                s::Change::Entry(e) => {
                    e.key.clone_from(&key);
                    e.conversation.clone_from(&thread);
                    e.collections = self.gmail_boxes(m, stream);
                }
                s::Change::MailHeaders { entry, .. } | s::Change::Problem { entry, .. } => {
                    entry.clone_from(&key)
                }
                s::Change::ThreadLinks { .. } => return false,
                _ => {}
            }
            true
        });
    }
    pub(super) async fn gmail_fetch(
        &self,
        state: &mut State,
        stream: &str,
        generation: u32,
        uids: &[u32],
        force: bool,
    ) -> Result<BTreeMap<u32, Vec<s::Change>>> {
        let mut out = BTreeMap::new();
        for batch in uids.chunks(64) {
            let records = state.wire.gmail_messages(batch).await?;
            let mut by_uid = BTreeMap::new();
            for m in records {
                if batch.contains(&m.uid) {
                    by_uid.insert(m.uid, m);
                }
            }
            let omitted: Vec<_> = batch
                .iter()
                .copied()
                .filter(|u| !by_uid.contains_key(u))
                .collect();
            if !omitted.is_empty()
                && !state
                    .wire
                    .inventory(&format!("UID SEARCH UID {}", uid_set(&omitted)))
                    .await?
                    .uids()?
                    .is_empty()
            {
                return Err(Error::Protocol);
            }
            let need: Vec<_> = by_uid
                .values()
                .filter(|m| force || !state.gmail_seen.contains(&m.message))
                .map(|m| m.uid)
                .collect();
            let mut headers = self.fetch_headers(state, stream, generation, &need).await?;
            for (uid, m) in by_uid {
                let mut changes = match headers.remove(&uid) {
                    Some(mut changes) => {
                        self.mapped_headers(&mut changes, &m, stream);
                        changes
                    }
                    None if need.contains(&uid) => continue, // expunged between FETCHes
                    None => vec![],
                };
                changes.push(self.placement(&m, stream));
                changes.push(s::Change::ImapLocation {
                    entry: self.gmail_entry(&m),
                    folder: stream.into(),
                    location: format!("{stream}:{generation}:{uid}"),
                });
                out.insert(uid, changes);
            }
        }
        Ok(out)
    }
    pub(super) async fn read_uids(
        &self,
        state: &mut State,
        stream: &str,
        generation: u32,
        uids: &[u32],
    ) -> Result<BTreeMap<u32, Vec<s::Change>>> {
        if self.gmail() {
            self.gmail_fetch(state, stream, generation, uids, false)
                .await
        } else {
            self.fetch_headers(state, stream, generation, uids).await
        }
    }
    pub(super) async fn gmail_departures(
        &self,
        state: &mut State,
        changes: &mut Vec<s::Change>,
    ) -> Result<()> {
        let mut more = vec![];
        for change in changes.iter_mut() {
            let s::Change::RemoveEntry(location) = change else {
                continue;
            };
            let Some(entry) = self.gmail_locations.get(location) else {
                continue;
            };
            let message = self.gmail_id(entry).ok_or(Error::Protocol)?;
            // Losing a label, changing UIDVALIDITY or moving into Trash isn't deletion.
            match self.gmail_address(&mut state.wire, message, None).await {
                Ok((stream, _, g, u)) => {
                    let mut observed = self.gmail_fetch(state, stream, g, &[u], false).await?;
                    more.extend(observed.remove(&u).ok_or(Error::Uncertain)?);
                }
                Err(Error::Gone) => more.push(s::Change::RemoveEntry(entry.clone())),
                Err(e) => return Err(e),
            }
            *change = s::Change::ForgetImapLocation(location.clone());
        }
        changes.extend(more);
        Ok(())
    }
}
