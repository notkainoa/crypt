//! A send nobody knows the end of: the connection went before the server's answer, and it isn't in Sent
//! under its Message-ID. The copy may come late, and some servers give it an ID of their own. So it is
//! looked for again a few times, whenever something new comes to Sent, and when the person asks; the
//! very same message found there is the proof that it went. It is never sent again by itself.
use super::*;

/// How long after one look the next one comes, while nothing new comes to Sent.
const AGAIN: [u64; 6] = [15, 60, 300, 1_800, 7_200, 21_600];
/// After this long a question is only looked into when the person asks.
const OPEN_MS: i64 = 30 * 86_400_000;

#[derive(Default)]
pub(super) struct Sure {
    /// The open questions.
    open: BTreeMap<i64, Open>,
    looking: BTreeSet<String>,
    /// The newest message here of each account's Sent.
    newest: BTreeMap<String, i64>,
}
struct Open {
    /// The account it was sent from.
    a: String,
    /// Another server gave it here to be sent.
    relayed: bool,
    /// How often it was looked into, and when it is next.
    tries: usize,
    next: Option<Instant>,
}
/// What a look was asked for.
#[derive(Clone, Copy)]
pub(super) enum After {
    Nothing,
    /// "Check again" (its request, of this send): how it stands.
    Say(u64, i64),
    /// "Send anyway": sent if it isn't there.
    Send(u64, i64),
}
pub(super) enum Seen {
    It(s::FoundMail),
    /// One that looks like it, and isn't surely it.
    Alike(Option<String>),
    Nothing,
}
/// The very message in Sent, whatever Message-ID it has there.
///
/// "Send again" sends the very same mail once more, its Date too. Where the first did go and the answer
/// to the second is lost as well, the first one's copy counts for both, on purpose: whoever it is for
/// has it, nothing goes by itself, and a third send would be the harm.
pub(super) async fn surely_sent(src: &dyn Source, raw: &[u8], sent: &str) -> std::result::Result<Option<s::FoundMail>, s::SourceError> {
    let Some(date) = source_imap::same::date_of(raw) else { return Ok(None) };
    // Nearly always it came there the minute it was sent; else further around.
    let mut compared = BTreeSet::new();
    for near in [true, false] {
        for entry in src.sent_at(date, sent, near).await? {
            if compared.insert(entry.clone())
                && let Some(hit) = the_very_one(src, raw, &entry).await?
            {
                return Ok(Some(hit));
            }
        }
    }
    Ok(None)
}
async fn the_very_one(src: &dyn Source, raw: &[u8], entry: &str) -> std::result::Result<Option<s::FoundMail>, s::SourceError> {
    // (Room for headers a server adds, and for another way to wrap a file up.)
    let copy = match src.raw_message(entry, raw.len() * 2 + 1024 * 1024).await {
        Ok(copy) => copy,
        Err(s::SourceError::Limit | s::SourceError::Gone) => return Ok(None),
        Err(e) if e.not_found() => return Ok(None),
        Err(e) => return Err(e),
    };
    if !source_imap::same::same_mail(raw, &copy) {
        return Ok(None);
    }
    let changes = src.reread(entry).await?;
    let place = changes.iter().find_map(|c| if let s::Change::Entry(e) = c { Some((e.key.clone(), e.conversation.clone())) } else { None });
    Ok(place.map(|(entry, thread)| s::FoundMail { entry, thread, changes }))
}
/// The connection, the sign-in or the server's pace: not the trouble of one message.
pub(super) fn for_all(f: &Fault) -> bool {
    f.unavailable() || matches!(f, Fault::AuthRequired | Fault::RateLimited(_))
}
async fn look(src: &dyn Source, p: &inbox_store::submission::Payload, alike: Option<s::SentLook>, sent: &str) -> Result<Seen> {
    match src.find_mail(&p.status.mid, sent).await {
        Ok(Some(hit)) if submission::matched_author(&hit, &p.from, None) => return Ok(Seen::It(hit)),
        Ok(Some(hit)) => return Ok(Seen::Alike(Some(hit.entry))),
        Ok(None) | Err(s::SourceError::Gone | s::SourceError::Uncertain) => {}
        Err(e) => return Err(e.into()),
    }
    match surely_sent(src, &p.raw, sent).await {
        Ok(Some(hit)) => return Ok(Seen::It(hit)),
        Ok(None) | Err(s::SourceError::Gone) => {}
        Err(e) => return Err(e.into()),
    }
    Ok(match alike {
        Some(alike) => src.sent_elsewhere(&[], &[], &[alike], sent).await?.map_or(Seen::Nothing, |(entry, _)| Seen::Alike(Some(entry))),
        None => Seen::Nothing,
    })
}
impl Worker {
    /// The questions there are now, each new one looked into soon.
    pub(super) fn sure_open(&mut self) {
        let now: BTreeMap<i64, String> = self.store.in_doubt(submission::now() - OPEN_MS).unwrap_or_default().into_iter().collect();
        self.sure.open.retain(|op, _| now.contains_key(op));
        for (op, a) in now {
            if !self.sure.open.contains_key(&op) {
                let relayed = self.store.relayed_here(op).unwrap_or(true);
                self.sure.open.insert(op, Open { a, relayed, tries: 0, next: Some(Instant::now() + Duration::from_secs(5)) });
            }
        }
    }
    /// A round of this account ended well, or a page of another server's copy: did anything new come to
    /// its Sent?
    pub(super) fn sure_round(&mut self, a: &str) {
        self.sure_open();
        if !self.sure.open.values().any(|o| o.a == a) {
            return;
        }
        let Ok(newest) = self.store.newest_sent(a) else { return };
        if self.sure.newest.insert(a.to_owned(), newest).is_some_and(|was| was < newest) {
            for o in self.sure.open.values_mut().filter(|o| o.a == a) {
                o.next = Some(Instant::now());
            }
        }
    }
    pub(super) fn sure_due(&self) -> Option<Instant> {
        if !self.auto || self.path == NetworkPath::Offline {
            return None;
        }
        self.sure.open.values().filter(|o| !self.sure.looking.contains(&o.a) && self.may_look(&o.a, o.relayed)).filter_map(|o| o.next).min()
    }
    fn may_look(&self, a: &str, relayed: bool) -> bool {
        !self.down.contains(a) && self.may_settle(a, relayed)
    }
    /// Whose word it is: its own mail's is this server's, where it sends by its own sign-in, whoever
    /// fetches the account. Of mail another gave it, only while it is the one that fetches.
    fn may_settle(&self, a: &str, relayed: bool) -> bool {
        self.accounts.contains_key(a) && (self.fetches(a) || !relayed && self.has_sign_in(a))
    }
    pub(super) fn sure_tick(&mut self) {
        let now = Instant::now();
        let mut due: BTreeMap<String, Vec<i64>> = BTreeMap::new();
        for (op, o) in &self.sure.open {
            if o.next.is_some_and(|t| t <= now) && !self.sure.looking.contains(&o.a) && self.may_look(&o.a, o.relayed) {
                due.entry(o.a.clone()).or_default().push(*op);
            }
        }
        for (a, ops) in due {
            for op in &ops {
                self.sure_next(*op);
            }
            crate::log::ok_or_note("a look for a sent copy didn't start", self.sure_look(&a, ops, After::Nothing));
        }
    }
    fn sure_next(&mut self, op: i64) {
        if let Some(o) = self.sure.open.get_mut(&op) {
            o.next = AGAIN.get(o.tries).map(|secs| Instant::now() + Duration::from_secs(*secs));
            o.tries += 1;
        }
    }
    /// Whether this is a question, and one that can be looked into from here.
    pub(super) fn sure_can(&self, o: &inbox_api::mail::Outgoing) -> bool {
        o.check_to.is_none() && in_doubt(o) && self.path != NetworkPath::Offline && self.store.relayed_here(o.id).is_ok_and(|relayed| self.may_look(&o.account, relayed))
    }
    /// Why one in doubt can't be looked into from here: this computer is offline, the account has to be signed in to again,
    /// or its mail server is away or another computer's to ask.
    pub(super) fn sure_why_not(&self, a: &str) -> Fault {
        let trouble = self.meta.trouble.read().unwrap_or_else(|p| p.into_inner()).get(a).map(|t| t.kind);
        if self.path == NetworkPath::Offline {
            Fault::Offline
        } else if trouble == Some(TroubleKind::SignIn) {
            Fault::AuthRequired
        } else {
            Fault::Provider(s::ProviderFailure::local(s::FailureKind::Unavailable, "sentNotLooked"))
        }
    }
    pub(super) fn sure_look(&mut self, a: &str, ops: Vec<i64>, after: After) -> Result<()> {
        let sent = self.store.sent_box(a)?;
        let mut asked = vec![];
        for op in ops {
            match self.store.payload(op).and_then(|p| Ok((op, p, self.store.unclear_look(op)?))) {
                Ok(one) => asked.push(one),
                // (One that can't be read here holds up none of the others.)
                Err(e) if matches!(after, After::Nothing) => crate::log::note("a send in doubt can't be read", e),
                Err(e) => return Err(e.into()),
            }
        }
        let remote = self.remote(a)?;
        let (dir, a) = (self.dir.clone(), a.to_owned());
        if matches!(after, After::Nothing) {
            self.sure.looking.insert(a.clone());
        }
        // Behind the person's own reading and new mail, unless they wait for it.
        let lane = Lane::new(if matches!(after, After::Nothing) { Priority::Prefetch } else { Priority::Interactive });
        self.jobs.spawn(async move {
            let result = caught("sent", lane.run(async {
                let (src, _, _) = remote.open_source(&dir, false).await?;
                let mut seen = vec![];
                for (op, p, alike) in asked {
                    let one = look(&*src, &p, alike, &sent).await;
                    // Its own trouble is its own. With the connection gone the rest would fail too; what
                    // was found before stays found.
                    let gone = one.as_ref().is_err_and(for_all);
                    seen.push((op, one));
                    if gone {
                        break;
                    }
                }
                Ok(seen)
            }))
            .await;
            Done::Sure { a, after, result }
        });
        Ok(())
    }
    pub(super) fn finish_sure(&mut self, a: &str, after: After, result: Result<Vec<(i64, Result<Seen>)>>) {
        if matches!(after, After::Nothing) {
            self.sure.looking.remove(a);
        }
        let failed = match result {
            Ok(seen) => {
                let mut failed = None;
                for (op, seen) in seen {
                    match seen {
                        // The account went to another server meanwhile, or its sign-in is gone.
                        _ if !self.store.relayed_here(op).is_ok_and(|relayed| self.may_settle(a, relayed)) => failed = Some(Fault::Stale),
                        Ok(seen) => {
                            crate::log::ok_or_note("a sent copy that was found wasn't kept", self.sure_seen(a, op, seen));
                        }
                        Err(f) => {
                            crate::log::note("looking for a sent copy failed", f);
                            failed = Some(f);
                        }
                    }
                }
                self.sure_open();
                failed
            }
            Err(f) => Some(f),
        };
        match after {
            After::Nothing => {}
            After::Say(id, op) => {
                let r = match failed {
                    None => self.store.outgoing(op).map(|o| Answer::Submission(self.explained(o))).map_err(Fault::from),
                    Some(f) => Err(f),
                };
                self.reply(id, r);
            }
            // (Not to be looked for now: the person has said it goes, and it goes when it can.)
            After::Send(id, op) => {
                let r = if failed == Some(Fault::Stale) { Err(Fault::Stale) } else { self.sure_send(op) };
                self.reply(id, r);
            }
        }
    }
    /// "Send anyway", unless it was found meanwhile.
    pub(super) fn sure_send(&mut self, op: i64) -> Result<Answer> {
        let o = self.store.outgoing(op)?;
        if o.state == "accepted" {
            return Ok(Answer::Submission(self.explained(o)));
        }
        self.store.send_anyway(op, submission::now())?;
        self.sure_open();
        let o = self.store.outgoing(op)?;
        self.schedule_mail(&o.account)?;
        self.changed(vec![o.account.clone()], vec![], true, false, false, false)?;
        Ok(Answer::Submission(self.explained(o)))
    }
    /// Only while it is still a question: the person may have answered it meanwhile.
    fn sure_seen(&mut self, a: &str, op: i64, seen: Seen) -> Result<()> {
        let o = self.store.outgoing(op)?;
        if !in_doubt(&o) {
            return Ok(());
        }
        match seen {
            Seen::It(hit) => {
                self.keep_located(a, &o, hit)?;
                crate::log::ok_or_note("clean_drafts failed", self.clean_drafts(a));
            }
            Seen::Alike(entry) if o.state == "unconfirmed" => self.store.refuse_maybe_sent(op, entry.as_deref())?,
            Seen::Alike(_) | Seen::Nothing => return Ok(()),
        }
        self.changed(vec![a.to_owned()], vec![], true, true, true, true)
    }
}
/// Whether the person is asked about it.
pub(super) fn in_doubt(o: &inbox_api::mail::Outgoing) -> bool {
    o.state == "unconfirmed" || o.state == "rejected" && matches!(o.failure, Some(s::SendFailure::MaybeSentElsewhere { .. }))
}
