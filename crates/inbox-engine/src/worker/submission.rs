use super::*;
pub(super) fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}
impl Worker {
    /// The message a draft answers, whatever the app asked for: never the person's own unsent draft
    /// (`Store::answerable`).
    pub(super) fn answerable(&self, a: &str, parent: Option<String>) -> Result<Option<String>> {
        let Some(asked) = parent else { return Ok(None) };
        self.store.answerable(a, &asked)?.map(Some).ok_or(Fault::Invalid)
    }
    pub(super) fn begin_draft(
        &mut self,
        a: &str,
        mode: ComposeMode,
        parent: Option<&str>,
        from: Option<&str>,
    ) -> Result<Draft> {
        let owners = self.store.own_addresses(a)?;
        let origin = parent
            .map(|e| self.store.origin(a, e))
            .transpose()?
            .flatten();
        // Its own address where they sent it themselves, else the one it arrived at, then To, Cc and the
        // delivery headers, for select_from to take the first verified identity among them.
        let primary = self.store.identity(a).ok().map(|v| v.1);
        let addressed = origin.as_ref().map(|o| inbox_mail::answer_from(&owners, primary.as_deref(), o)).unwrap_or_default();
        let selected = self.store.select_from(a, from, &addressed)?;
        // The quote's date in the person's zone at the time it was sent, in the app's own words.
        let clock = inbox_core::LocalClock::now();
        let mut d = inbox_mail::make_draft_dated(a, &owners, mode, origin, |t| clock.mail_date(t)).ok_or(Fault::Invalid)?;
        d.from = Some(selected.address);
        self.store.save_new_draft(&d)?;
        // A forward carries the original's files.
        if mode == ComposeMode::Forward
            && let Some(p) = parent
        {
            return self.forward_files(d, a, p);
        }
        Ok(d)
    }
    pub(super) fn freeze_submission(
        &mut self,
        d: &Draft,
        check: Option<(&str, bool)>,
    ) -> Result<Outgoing> {
        // No sign-in here: the server that has one checks what it is given.
        let elsewhere = check.is_none() && self.sends_elsewhere(&d.account);
        if self.google_config(&d.account)?.is_some() {
            self.require_mail_writes(&d.account)?;
        }
        if !elsewhere && !self.store.transport_ready(&d.account)? {
            let reason = if self.google_config(&d.account)?.is_some() {
                "fromNotVerified"
            } else {
                "smtpTestRequired"
            };
            return Err(Fault::Provider(s::ProviderFailure::local(
                s::FailureKind::Permission,
                reason,
            )));
        }
        let sender = self.store.select_from(&d.account, d.from.as_deref(), &[])?;
        let (name, addr) = (sender.name, sender.address);
        // Date in the person's zone now, as every desktop client writes it.
        let clock = inbox_core::LocalClock::now();
        let files = self.out_files(d)?;
        // A Message-ID of the send's own (round 13: not the draft's, which a phone could send
        // too: the check of an uncertain send knows ours by it), and never the draft's revision
        // marker (freeze_at adds none).
        let f = inbox_mail::freeze_at(d, &name, &addr, clock.now_ms, clock.offset_s, &files).ok_or(Fault::Invalid)?;
        self.check_raw(&d.account, f.raw.len())?;
        let id = self.store.hold(d, f, &name, &addr, now(), check, 10_000)?;
        if check.is_none()
            && matches!(d.mode, ComposeMode::Reply | ComposeMode::ReplyAll)
            && let Some(thread) = d.thread.as_deref()
        {
            crate::log::ok_or_note(
                "adaptive: record reply",
                self.store.record_conversation_replied(&d.account, thread, now()),
            );
        }
        self.changed(vec![d.account.clone()], vec![], true, false, false, false)?;
        Ok(self.store.outgoing(id)?)
    }
}

use inbox_store::submission::{Payload, SmtpSettings};
use source_gmail::Gmail;
use zeroize::Zeroizing;
use inbox_store::submission::SentFiling;

/// Match the actual submission endpoint, including for custom-domain accounts.
/// An email address alone says nothing about the SMTP server that accepted it.
pub(super) fn sent_filing(cfg: &SmtpSettings) -> SentFiling {
    match cfg.host.trim_end_matches('.').to_ascii_lowercase().as_str() {
        "smtp.gmail.com" | "smtp.googlemail.com" | "smtp.mail.me.com" |
        "smtp.office365.com" | "smtp-mail.outlook.com" | "smtp.outlook.com" |
        "smtp.fastmail.com" | "smtp.messagingengine.com" | "smtp.mail.yahoo.com" |
        "smtp.mail.yahoo.co.jp" => SentFiling::Provider,
        _ => cfg.filing,
    }
}
pub(super) enum Delivery {
    Accepted {
        remote: Option<String>,
        thread: String,
        filing: &'static str,
    },
    Uncertain,
    /// Cancelled while uploading: nothing was sent.
    Canceled,
    Rejected(s::SendFailure),
    /// Already sent from another device (round 11): the sent message's entry, and whether it says
    /// just the same.
    SentElsewhere(Option<String>, bool),
    /// Round 12: a sent message only resembles it: "may already have been sent".
    MaybeSentElsewhere(Option<String>),
    /// Nothing was sent and nothing the person must fix (refused, not found, timed out before
    /// connecting, rate limited, a server's "try later"): it waits and goes again by itself
    /// with the account's backoff, at once when the network path returns.
    NotSent(Fault),
    Located(Option<s::FoundMail>),
    Filed(&'static str),
}
/// A message on its way out. Nothing of it leaves before `begin` and nothing after `withdraw`;
/// whichever is first settles it, so what was withdrawn is proved unsent.
#[derive(Clone, Default)]
pub(super) struct Sendoff(Arc<std::sync::atomic::AtomicU8>);
impl Sendoff {
    fn settle(&self, to: u8) -> bool {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        self.0.compare_exchange(0, to, AcqRel, Acquire).is_ok()
    }
    fn begin(&self) -> bool {
        self.settle(1)
    }
    fn withdraw(&self) -> bool {
        self.settle(2)
    }
}
pub(super) fn smtp(
    c: &ImapAccount,
    settings: &SmtpSettings,
    dir: &Path,
    fixture: bool,
    pw: Option<&str>,
    at: Option<std::net::IpAddr>,
) -> Result<source_imap::smtp::Smtp> {
    let stored;
    let pass = if let Some(p) = pw {
        p
    } else {
        // (Its own password, or the account's, which its other server may have refused.)
        if settings.credential.is_none() {
            signin::pass(dir, &c.name)?;
        }
        let (key, host) = settings
            .credential
            .as_deref()
            .map_or((c.credential.as_str(), c.host.as_str()), |k| {
                (k, settings.host.as_str())
            });
        stored = secrets::open(dir, key, host, fixture, c.file)
            .and_then(|v| v.get())
            .map_err(|_| Fault::Credentials)?;
        &stored
    };
    Ok(source_imap::smtp::Smtp::new(
        &settings.host,
        settings.port,
        settings.starttls,
        &settings.user,
        pass,
        c.ca.as_deref().map(Path::new),
        fixture,
        c.oauth.is_some(),
        at,
    )?)
}
/// Whether `host` is the server `known` is: the same name, the same registrable domain
/// (imap.example.com and smtp.example.com), or both this computer (a bridge).
pub fn same_server(host: &str, known: &str) -> bool {
    let (a, b) = (host.trim_end_matches('.'), known.trim_end_matches('.'));
    a.eq_ignore_ascii_case(b)
        || source_imap::loopback(a) && source_imap::loopback(b)
        || inbox_domain::registrable(a).is_some_and(|d| inbox_domain::registrable(b) == Some(d))
}
/// Whether the account's kept sign-in may go to `host`: only to its own servers. A sending server
/// already kept counts when it signs in with that same secret.
pub(super) fn own_server(c: &ImapAccount, kept: Option<&SmtpSettings>, host: &str) -> bool {
    same_server(host, &c.host)
        || kept.is_some_and(|k| k.credential.is_none() && k.host.eq_ignore_ascii_case(host))
        || c.oauth.is_some() && host.eq_ignore_ascii_case(source_gmail::microsoft::SMTP_HOST)
}
/// Why the outgoing server the person chose didn't take the account's sign-in: Provider "smtp…",
/// told apart from the mail server's own faults.
pub(super) fn outgoing_fault(f: Fault) -> Fault {
    use s::FailureKind as K;
    let (kind, reason) = match f {
        Fault::AuthRequired => (K::Permission, "smtpSignIn"),
        Fault::Certificate => (K::Refused, "smtpCertificate"),
        Fault::Offline => (K::Unavailable, "smtpOffline"),
        Fault::ServerRefused => (K::Refused, "smtpRefused"),
        Fault::Provider(p) if p.reason == "serverNotPublic" => (K::Permission, "smtpNotPublic"),
        _ => (K::Unavailable, "smtpNoAnswer"),
    };
    Fault::Provider(s::ProviderFailure::local(kind, reason))
}
/// What another device may not ask, whoever holds it: only the app on this computer may.
pub(super) fn only_here() -> Fault {
    Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "onlyOnTheMac"))
}
impl Worker {
    /// An outgoing server as it may be named: a host or an address, and a port.
    pub(super) fn outgoing_host(host: &str, port: u16, fixture: bool) -> bool {
        !host.is_empty()
            && host.len() <= 253
            && port != 0
            && (!host.contains(['/', ':', '@', '\r', '\n']) || host.parse::<std::net::IpAddr>().is_ok())
            && (!fixture || source_imap::loopback(host))
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn test_smtp(
        &mut self,
        id: u64,
        a: &str,
        host: String,
        port: u16,
        tls: Tls,
        user: Option<String>,
        password: Option<Zeroizing<String>>,
        sent: Option<String>,
        append: bool,
        asker: Asker,
    ) -> Result<()> {
        let refused = |reason| Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, reason));
        let c = self.config(a)?;
        let a = c.name.clone();
        self.store.identity(&a)?;
        let kept = self.store.smtp(&a)?;
        let remote = asker == Asker::AnotherDevice;
        // Another device can rotate the password of the login that is kept. It never says where an
        // account's mail goes out: not another server, nor the first one of an account without.
        if remote && kept.as_ref().is_none_or(|s|
            !s.host.eq_ignore_ascii_case(&host) || s.port != port || s.starttls != matches!(tls, Tls::Starttls)
                || s.user != user.as_deref().unwrap_or(&c.user) || password.is_none())
        {
            return Err(only_here());
        }
        if password.is_none() && !own_server(&c, kept.as_ref(), &host) {
            return Err(refused("smtpPasswordNeeded"));
        }
        if !Self::outgoing_host(&host, port, self.fixture) {
            return Err(Fault::Invalid);
        }
        let sent = if let Some(v) = sent {
            self.store.folder(&a, &v)?
        } else {
            self.store.collection_role(&a, "sent")?
        };
        if self.store.catalog()?.boxes.iter().any(|b| {
            b.account == a
                && b.id == sent
                && matches!(b.role.as_str(), "inbox" | "trash" | "junk" | "all")
        }) {
            return Err(Fault::Invalid);
        }
        let settings = SmtpSettings {
            host,
            port,
            starttls: matches!(tls, Tls::Starttls),
            user: user.unwrap_or_else(|| c.user.clone()),
            credential: password.as_ref().map(|_| uuid::Uuid::new_v4().to_string()),
            sent,
            filing: if append { SentFiling::Append } else { SentFiling::Provider },
        };
        let dir = self.dir.clone();
        let fixture = self.fixture;
        let public = remote && !fixture;
        let epoch = self.accounts[&a].epoch;
        self.jobs.spawn(async move {
            let result = caught("signIn", async {
                let at = match public {
                    true => network::public_addresses(&settings.host, settings.port).await?.first().map(|v| v.ip()),
                    false => None,
                };
                // An OAuth account signs in with an access token, as it sends; what is kept is its
                // refresh token, which goes only to the token endpoint.
                let token = match (&password, c.oauth.is_some()) {
                    (None, true) => Some(super::microsoft::ms_access(&c, &dir, fixture).await?),
                    _ => None,
                };
                let given = password.as_deref().map(String::as_str).or(token.as_deref().map(String::as_str));
                let client = smtp(&c, &settings, &dir, fixture, given, at)?;
                client.test().await?;
                // The SIZE it advertises; a server that won't say is not a failed test.
                let size = client.size_limit().await.ok().flatten();
                let imap = connect(c, dir, fixture, vec![], false).await?;
                imap.validate_sent(&settings.sent, settings.filing == SentFiling::Append).await?;
                Ok(size)
            })
            .await;
            Done::SmtpTest {
                id,
                a,
                epoch,
                expected: remote.then_some(kept),
                settings,
                password,
                result,
            }
        });
        Ok(())
    }
    pub(super) fn save_smtp(
        &mut self,
        a: &str,
        epoch: u64,
        expected: Option<Option<SmtpSettings>>,
        c: SmtpSettings,
        pw: Option<Zeroizing<String>>,
    ) -> Result<()> {
        if self.accounts.get(a).is_none_or(|w| w.epoch != epoch) {
            return Err(Fault::Stale);
        }
        if self.store.sends_pending(a)? {
            return Err(Fault::Full);
        }
        let old = self.store.smtp(a)?;
        let public = expected.is_some() && !self.fixture;
        if expected.as_ref().is_some_and(|observed| observed != &old) {
            return Err(Fault::Stale);
        }
        if let (Some(h), Some(p)) = (&c.credential, pw) {
            self.store.reserve_handle(h, &c.host, self.fixture)?;
            secrets::open(&self.dir, h, &c.host, self.fixture, self.fixture)
                .and_then(|v| v.put(&p))
                .map_err(secrets::account_fault)?;
        }
        // The person at this computer decides for themselves where it may be.
        if public {
            self.store.set_smtp_public(a, true)?;
        }
        self.store.set_smtp(a, &c, old.as_ref())?;
        if !public {
            self.store.set_smtp_public(a, false)?;
        }
        if let Some(o) = old
            && let Some(h) = o.credential
        {
            secrets::open(&self.dir, &h, &o.host, self.fixture, self.fixture)
                .and_then(|v| v.remove())
                .map_err(|_| Fault::Credentials)?;
            self.store.forget_reservation(&h)?;
        }
        if let Some(w) = self.accounts.get_mut(a) {
            w.sending_refused = false;
        }
        self.publish_account(a);
        self.changed(vec![a.into()], vec![], true, false, false, false)
    }
    pub(super) fn start_delivery(
        &mut self,
        op: i64,
        req: Option<u64>,
        limit: Option<usize>,
        single: bool,
        retry: bool,
    ) -> Result<()> {
        if self.peers.is_some() && self.relays(op)? {
            return Ok(());
        }
        let mut p = self.store.payload(op)?;
        let a = p.status.account.clone();
        // Round 11: a draft begun elsewhere as a new message names no thread (Google refuses
        // its own draft's thread once that draft is gone).
        p.draft.thread = self.store.usable_thread(&a, p.draft.thread.as_deref())?;
        // Round 11: the draft's copies on the account, checked before anything is sent.
        let copies = self.store.submission_copies(op)?;
        let look = self.store.unclear_look(op)?;
        let sent = self.store.sent_box(&a)?;
        let settings = self.store.smtp(&a)?;
        let fixture = self.fixture;
        let dir = self.dir.clone();
        if p.status.state == "held" {
            let validate = (|| -> Result<()> {
                if self.google_config(&a)?.is_some() {
                    self.require_mail_writes(&a)?;
                }
                self.store.select_from(&a, Some(&p.from), &[])?;
                if let Some(dest) = &p.status.check_to {
                    let (_, addr) = self.store.identity(dest)?;
                    if (dest == &a && p.status.reply) || p.envelope != [addr] {
                        return Err(Fault::Invalid);
                    }
                } else if !self.store.transport_ready(&a)? {
                    return Err(Fault::ReadOnly);
                }
                Ok(())
            })();
            if let Err(f) = validate {
                if matches!(
                    f,
                    Fault::ReadOnly | Fault::Stale | Fault::Invalid | Fault::Provider(_)
                ) {
                    let why = match f {
                        Fault::AuthRequired => s::SendFailure::SignInNeeded,
                        Fault::Provider(p) if p.kind == s::FailureKind::Permission => {
                            s::SendFailure::SenderNotAllowed
                        }
                        _ => s::SendFailure::server(None, "Account or recipient no longer allowed"),
                    };
                    self.refuse_submission(op, &why)?;
                    self.changed(vec![a.clone()], vec![], true, false, false, false)?;
                }
                return Err(f);
            }
        }
        // An offline or expired sign-in leaves an unsent hold durable.
        let remote = self.remote(&a)?;
        if p.status.state == "held" && !self.store.claim_submission(op, now())? {
            return Err(Fault::Stale);
        }
        if p.status.filing == "pending" {
            self.store.filing_state(op, "filing")?;
        }
        self.epoch += 1;
        let epoch = self.epoch;
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let progress = self.progress_fn(op, a.clone(), cancel.clone());
        let sendoff = Sendoff::default();
        if let Some(w) = self.accounts.get_mut(&a) {
            w.tries.begins(Instant::now());
        }
        if p.status.state == "held" {
            self.sendoffs.insert(op, (a.clone(), sendoff.clone()));
        }
        let w = self.accounts.get_mut(&a).ok_or(Fault::Invalid)?;
        w.run = epoch;
        w.writing = true;
        w.deep = false;
        w.request = req;
        w.limit = limit;
        w.state = SyncState::Syncing { pages: 0 };
        w.job = Some(self.jobs.spawn(async move {
            let result = caught("send", Lane::new(Priority::Interactive)
                .run(deliver(remote, settings, p, &sent, dir, fixture, &*progress, &cancel, copies, look, &sendoff)))
            .await;
            Done::Delivery {
                a,
                epoch,
                op,
                single,
                retry,
                result,
            }
        }));
        Ok(())
    }
    /// Its copy in Sent was found: it went.
    pub(super) fn keep_located(&mut self, a: &str, st: &Outgoing, h: s::FoundMail) -> Result<()> {
        let sent = self.store.sent_box(a)?;
        if st.state != "accepted" {
            self.store.accepted(st.id, Some(&h.entry), &h.thread, &sent, "confirmed", now())?;
        }
        self.store.ingest_target(a, h.changes)?;
        if st.filing == "deciding" {
            self.store.learned_filing(st.id, SentFiling::Provider)?;
        }
        self.store.filing_state(st.id, "confirmed")?;
        Ok(())
    }
    pub(super) fn finish_delivery(
        &mut self,
        a: &str,
        epoch: u64,
        op: i64,
        single: bool,
        retry: bool,
        r: Result<Delivery>,
    ) {
        self.sending.lock().unwrap_or_else(|p| p.into_inner()).remove(&op);
        let sendoff = self.sendoffs.remove(&op);
        if self.accounts.get(a).is_none_or(|w| w.run != epoch) {
            return;
        }
        let result = (|| {
            let st = self.store.outgoing(op)?;
            match r? {
                Delivery::Accepted {
                    remote,
                    thread,
                    filing,
                } => {
                    let sent = self.store.sent_box(a)?;
                    self.store
                        .accepted(op, remote.as_deref(), &thread, &sent, filing, now())?;
                    if self.accounts.get_mut(a).is_some_and(|w| std::mem::take(&mut w.sending_refused)) {
                        self.publish_account(a);
                    }
                    crate::log::ok_or_note("clean_drafts failed", self.clean_drafts(a));
                    self.aplos_answered(a, &thread);
                }
                Delivery::Rejected(reason) => {
                    if matches!(reason, s::SendFailure::SenderNotAllowed) {
                        self.store.note_refused_from(op)?;
                    }
                    self.refuse_submission(op, &reason)?;
                    // Mail comes in with the same password, or this server has its own: said on the account's page.
                    if matches!(reason, s::SendFailure::SignInNeeded) && self.by_password(a) && !self.waits_out(a) && !self.store.imap_signin_needed(a)? {
                        if let Some(w) = self.accounts.get_mut(a) {
                            w.sending_refused = true;
                        }
                        self.publish_account(a);
                    }
                }
                Delivery::SentElsewhere(entry, whole) => {
                    if let Some(kept) = self.store.refuse_sent_elsewhere(op, entry.as_deref(), whole)? {
                        self.draft_touched(&self.store.draft(&kept)?);
                    }
                }
                Delivery::MaybeSentElsewhere(_) if st.state == "accepted" => {}
                Delivery::MaybeSentElsewhere(entry) => self.store.refuse_maybe_sent(op, entry.as_deref())?,
                // Back to waiting; the round fails with why, so the account's backoff (and a
                // returning network path) decides when it goes again.
                Delivery::NotSent(f) => {
                    self.store.requeue_send(op, now())?;
                    self.changed(vec![a.into()], vec![], true, true, true, true)?;
                    return Err(f);
                }
                Delivery::Uncertain => self.store.doubt(op, "uncertain")?,
                Delivery::Canceled => {
                    self.store.cancel_submitting(op)?;
                }
                Delivery::Located(hit) => {
                    if let Some(h) = hit {
                        self.keep_located(a, &st, h)?;
                    } else if st.state == "accepted" {
                        // (Found by another look meanwhile: what was proven isn't taken back.)
                        if st.filing != "confirmed" {
                            self.store.filing_state(op, "unconfirmed")?
                        }
                    } else if retry {
                        self.store.rehold(op, now())?
                    } else {
                        // Some of it may have left, and not found isn't proof it didn't arrive
                        // (Gmail can keep it under a Message-ID of its own): the person decides.
                        self.store.doubt(op, "unconfirmed")?
                    }
                }
                Delivery::Filed(state) => {
                    if st.filing == "deciding" && state == "pending" {
                        self.store.learned_filing(op, SentFiling::Append)?;
                    }
                    self.store.filing_state(op, state)?;
                }
            }
            self.changed(vec![a.into()], vec![], true, true, true, true)?;
            // Sent (or back as a draft): copies nothing names any more go.
            crate::log::ok_or_note("store: collect_blobs failed", self.store.collect_blobs(&self.dir));
            Ok(())
        })();
        self.sure_open();
        let Some(w) = self.accounts.get_mut(a) else { crate::log::note("account removed while its job ran", "finish"); return; };
        w.job = None;
        w.writing = false;
        w.after_change = true;
        let req = w.request;
        let limit = w.limit;
        if let Err(f) = result {
            // Nothing of it had left: it waits, and goes again by itself.
            let unsent = sendoff.is_some_and(|(_, s)| s.withdraw());
            let kept = if unsent { self.store.requeue_send(op, now()) } else { Ok(()) };
            if kept.and_then(|()| self.store.interrupt_submission(a)).is_err() {
                self.sync_end(a, Err(Fault::Storage));
                return;
            }
            if single || !self.auto || outgoing::of_the_account(&f) {
                self.sync_end(a, Err(f));
                return;
            }
            // It goes again in its own time; the mail is looked at meanwhile.
            let poll = self.poll;
            if let Some(w) = self.accounts.get_mut(a) {
                w.sends.failed(poll, f);
            }
            if let Err(f) = self.start_sync(a, req, limit) {
                self.sync_end(a, Err(f));
            }
            return;
        }
        w.sends.clear();
        if single {
            w.request = None;
            w.state = SyncState::Idle;
            w.due = Instant::now();
            self.notify_account(a);
            if let Some(id) = req {
                let r = self
                    .store
                    .outgoing(op)
                    .map(Answer::Submission)
                    .map_err(Into::into);
                self.reply(id, r)
            }
        } else if let Err(f) = self.start_sync(a, req, limit) {
            self.sync_end(a, Err(f));
        }
    }
}
impl Worker {
    /// This account's sends (every account's: None) are about to be cut off: those of which
    /// nothing has left wait again, and never leave from this try.
    pub(super) fn withdraw_sends(&mut self, a: Option<&str>) {
        for op in self.stop_sends(a) {
            crate::log::ok_or_note("store: requeue_send failed", self.store.requeue_send(op, now()));
        }
    }
    /// The same, with nothing written: those of which nothing has left are the caller's to put back.
    pub(super) fn stop_sends(&mut self, a: Option<&str>) -> Vec<i64> {
        let of: Vec<i64> = self.sendoffs.iter().filter(|(_, (x, _))| a.is_none_or(|a| a == x)).map(|(op, _)| *op).collect();
        of.into_iter().filter(|op| self.sendoffs.remove(op).is_some_and(|(_, s)| s.withdraw())).collect()
    }
    /// One send is cut off while nothing of it has left: it waits again, and can be taken back like
    /// any that waits. One that has begun goes on.
    pub(super) fn cut_send(&mut self, op: i64) -> Result<()> {
        // (Another server's, that this one sends for it: not to be taken back here.)
        if !self.sendoffs.contains_key(&op) || self.store.relayed_here(op)? {
            return Ok(());
        }
        let a = match self.sendoffs.get(&op) {
            Some((a, s)) if s.withdraw() => a.clone(),
            _ => return Ok(()),
        };
        self.sendoffs.remove(&op);
        self.sending.lock().unwrap_or_else(|p| p.into_inner()).remove(&op);
        self.store.requeue_send(op, now())?;
        let Some(w) = self.accounts.get_mut(&a) else { return Ok(()) };
        if let Some(h) = w.job.take() {
            h.abort();
        }
        w.run = 0;
        w.writing = false;
        w.state = SyncState::Idle;
        w.due = Instant::now();
        if let Some(id) = w.request.take() {
            self.reply(id, Err(Fault::Stale));
        }
        self.notify_account(&a);
        Ok(())
    }
}
/// What became of a send that failed. `begun`: some of it may have left.
fn undelivered(e: s::SourceError, begun: bool) -> Delivery {
    match e {
        s::SourceError::Provider(f) if f.reason == "sendCancelled" => Delivery::Canceled,
        s::SourceError::Authorization => Delivery::Rejected(s::SendFailure::SignInNeeded),
        s::SourceError::Unsupported => Delivery::Rejected(s::SendFailure::SenderNotAllowed),
        // Never sent, nothing to fix: wait and go again.
        s::SourceError::NotSent => Delivery::NotSent(Fault::Offline),
        s::SourceError::Tls => Delivery::NotSent(Fault::Certificate),
        s::SourceError::Refused => Delivery::NotSent(Fault::ServerRefused),
        s::SourceError::SendRejected(s::SendFailure::RateLimited { retry_after }) => Delivery::NotSent(Fault::RateLimited(retry_after.unwrap_or(60))),
        s::SourceError::Provider(f) if f.kind == s::FailureKind::RateLimited => Delivery::NotSent(Fault::RateLimited(f.retry_after.unwrap_or(60))),
        s::SourceError::RetryAfter(n) => Delivery::NotSent(Fault::RateLimited(n)),
        s::SourceError::Throttled => Delivery::NotSent(Fault::RateLimited(1)),
        s::SourceError::SendRejected(f) => Delivery::Rejected(f),
        s::SourceError::Provider(f) if f.status.is_some_and(|c| (400..500).contains(&c)) => Delivery::Rejected(s::SendFailure::server(f.status, f.sentence())),
        e if !begun => Delivery::NotSent(e.into()),
        _ => Delivery::Uncertain,
    }
}
pub(super) fn matched_author(found: &s::FoundMail, from: &str, to: Option<&str>) -> bool {
    found.changes.iter().any(|ch|matches!(ch,s::Change::Entry(e) if e.key==found.entry && e.author.endpoint.as_deref().is_some_and(|v|v.eq_ignore_ascii_case(from)) && to.is_none_or(|addr|e.to.iter().any(|p|p.endpoint.as_deref().is_some_and(|v|v.eq_ignore_ascii_case(addr))))))
}
#[allow(clippy::too_many_arguments)]
async fn deliver(
    remote: google::Remote,
    settings: Option<SmtpSettings>,
    p: Payload,
    sent: &str,
    dir: PathBuf,
    fixture: bool,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
    cancel: &std::sync::atomic::AtomicBool,
    copies: inbox_store::submission::Copies,
    look: Option<s::SentLook>,
    sendoff: &Sendoff,
) -> Result<Delivery> {
    // "Send again" found nothing ten seconds ago, and its copy may have come since: once more, right
    // before it goes. Where that can't be told the question is back; with no connection it waits.
    if p.status.state == "held" && copies.again {
        let (src, _, _) = remote.clone().open_source(&dir, false).await?;
        match in_sent(&*src, &p, look.clone(), sent, Some(copies.had_sent)).await {
            Ok(Delivery::Located(None)) => {}
            Err(f) if !super::sure::for_all(&f) => {
                crate::log::note("the look right before Send again failed", f);
                return Ok(Delivery::Located(None));
            }
            found => return found,
        }
    }
    // Round 11: never twice. A draft that has (or had) a copy on the account is checked right
    // before every first transmission (held: also after a cut attempt found nothing of ours in
    // Sent and put it back to held): if every copy is gone and a sent message carries its
    // Message-ID, it was sent from another device and nothing is sent from here. The check is
    // part of the send, so it holds when no save of the draft was ever tried.
    // (Asked about it, the person said to send it anyway: that isn't asked again.)
    let asks = p.status.state == "held" && !copies.anyway;
    if asks && !(copies.entries.is_empty() && copies.mids.is_empty()) {
        let src: Box<dyn Source> = match &remote {
            google::Remote::Google(c, api) => Box::new(Gmail::new(api.clone(), c.id.clone(), Some(c.email.clone()), vec![])),
            google::Remote::Imap(c, _) => Box::new(connect(c.clone(), dir.clone(), fixture, vec![], false).await?),
        };
        match src.sent_elsewhere(&copies.entries, &copies.mids, &copies.looks, sent).await? {
            Some((entry, false)) => {
                // (Where it can't be read nobody knows whether these words went: the person is asked.)
                return Ok(match draft_sync::went_whole(&*src, &p.raw, &entry).await {
                    // (The draft says that already, and stands with what was changed since.)
                    Ok(Some(false)) if copies.went.is_some() => Delivery::MaybeSentElsewhere(Some(entry)),
                    Ok(Some(whole)) => Delivery::SentElsewhere(Some(entry), whole),
                    Ok(None) | Err(_) => Delivery::MaybeSentElsewhere(Some(entry)),
                });
            }
            // Round 12: by resemblance only: the person decides (open it, or send anyway).
            Some((entry, true)) => return Ok(Delivery::MaybeSentElsewhere(Some(entry))),
            None => {}
        }
        // A copy that stands in Drafts says only that this copy wasn't sent: another program may have
        // had the draft open while it was saved from here, and have sent it since. Then two versions
        // are there, and the person decides.
        match src.sent_elsewhere(&[], &copies.mids, if copies.other { &copies.looks } else { &[] }, sent).await {
            Ok(None) => {}
            Ok(Some((entry, _))) => return Ok(Delivery::MaybeSentElsewhere(Some(entry))),
            // More than one in Sent has its Message-ID.
            Err(s::SourceError::Uncertain) => return Ok(Delivery::MaybeSentElsewhere(None)),
            // A server that can't be asked this never keeps a message from going.
            Err(e @ (s::SourceError::Unsupported | s::SourceError::Protocol | s::SourceError::Refused | s::SourceError::Limit)) => crate::log::note("looking in Sent before a send failed", format!("{e:?}")),
            Err(e) => return Err(e.into()),
        }
        // Debug builds only: a test kills the process here, between the check and the send.
        #[cfg(debug_assertions)]
        if let Some(ms) = inbox_source::lab_var!("INBOX_TEST_PAUSE_AFTER_SENT_CHECK").ok().and_then(|v| v.parse::<u64>().ok()) {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
    }
    // Its words come from a draft that went from elsewhere. However it was changed since: the person is asked.
    if asks && let Some(entry) = copies.went {
        return Ok(Delivery::MaybeSentElsewhere(Some(entry).filter(|e| !e.is_empty())));
    }
    if p.status.state == "held" {
        let res = match remote {
            google::Remote::Google(c, api) => {
                let gmail = Gmail::new(api.clone(), c.id, Some(c.email), vec![]);
                // The sign-in and whose account it is, before any of the message: a failure here
                // is of nothing sent.
                let ready = async {
                    api.refresh_now().await?;
                    gmail.look_up(None, &[]).await
                };
                if let Err(e) = ready.await {
                    return Ok(undelivered(e, false));
                }
                if !sendoff.begin() {
                    return Err(Fault::Offline);
                }
                // A large message goes up in pieces: once the first may have left, a connection
                // that fails says nothing of the last.
                let uploading = std::sync::atomic::AtomicBool::new(false);
                let said = |sent, total| {
                    uploading.store(true, std::sync::atomic::Ordering::Relaxed);
                    progress(sent, total);
                };
                match gmail.submit_mime_with(&p.raw, p.draft.thread.as_deref(), &said, cancel).await {
                    Ok((entry, thread)) => Ok(Delivery::Accepted { remote: Some(entry), thread, filing: "provider" }),
                    // The connection was there: TLS that fails now may have failed after it.
                    Err(s::SourceError::Tls) => return Ok(Delivery::Uncertain),
                    Err(s::SourceError::NotSent) if uploading.load(std::sync::atomic::Ordering::Relaxed) => return Ok(Delivery::Uncertain),
                    Err(e) => Err(e),
                }
            }
            google::Remote::Imap(c, _) => {
                let cfg = settings.ok_or(Fault::ReadOnly)?;
                // Round 12: an OAuth (Microsoft) account sends with its access token.
                let token = if c.oauth.is_some() { Some(super::microsoft::ms_access(&c, &dir, fixture).await?) } else { None };
                let at = match network::sending_server(&c, &cfg.host, cfg.port).await {
                    Ok(at) => at,
                    Err(f) => return Ok(Delivery::NotSent(f)),
                };
                let client = match smtp(&c, &cfg, &dir, fixture, token.as_deref().map(|t| t.as_str()), at) {
                    Ok(client) => client,
                    Err(Fault::AuthRequired) => {
                        return Ok(Delivery::Rejected(s::SendFailure::SignInNeeded));
                    }
                    Err(Fault::Credentials) => return Ok(Delivery::Rejected(s::SendFailure::server(None, s::PASSWORD_UNREAD))),
                    Err(Fault::Certificate) => {
                        return Ok(Delivery::Rejected(s::SendFailure::server(
                            None,
                            "SMTP TLS verification failed",
                        )));
                    }
                    Err(e) => return Err(e),
                };
                // It has begun once the server is ready to take the message, not before: cut off while
                // it is connected to, nothing has left.
                client
                    .submit(&p.from, &p.envelope, &p.raw, &|| sendoff.begin())
                    .await
                    .map(|()| Delivery::Accepted {
                        remote: None,
                        thread: p
                            .draft
                            .thread
                            .clone()
                            .unwrap_or_else(|| inbox_mail::imap_thread(&c.name, &p.status.mid)),
                        filing: match sent_filing(&cfg) { SentFiling::Provider => "provider", SentFiling::Append => "pending", SentFiling::Observe => "deciding" },
                    })
            }
        };
        return Ok(res.unwrap_or_else(|e| undelivered(e, true)));
    }
    if p.status.state == "accepted" && matches!(p.status.filing.as_str(), "deciding" | "pending" | "uncertain") {
        let google::Remote::Imap(c, _) = remote else { return Err(Fault::Invalid) };
        if sent.is_empty() { return Ok(Delivery::Filed("unconfirmed")); }
        let src = connect(c, dir, fixture, vec![], false).await?;
        // The first real send gives the provider a short opportunity to file. Its
        // acceptance is already durable: restarting here can never repeat SMTP.
        let deciding = p.status.filing == "deciding";
        for delay_ms in if deciding { &[0, 500, 1500, 3000][..] } else { &[0][..] } {
            if *delay_ms != 0 {
                tokio::time::sleep(Duration::from_millis(*delay_ms)).await;
            }
            match src.find_mail(&p.status.mid, sent).await {
                Ok(Some(hit)) if matched_author(&hit, &p.from, None) => return Ok(Delivery::Located(Some(hit))),
                // A copy there under another sender (a server that rewrites it), or no such folder
                // any more: nobody can say, and nothing here waits for it.
                Ok(Some(_)) | Err(s::SourceError::Gone) => return Ok(Delivery::Filed("unconfirmed")),
                Ok(None) => {}
                Err(e) => return Err(e.into()),
            }
        }
        if deciding {
            // Persist intent before APPEND; recovery must not learn that a copy
            // made by an interrupted APPEND was filed by the provider.
            return Ok(Delivery::Filed("pending"));
        }
        return Ok(Delivery::Filed(match src.append_sent(sent, &p.raw, p.sent_ms).await {
            Ok(()) => "filed",
            Err(s::SourceError::Refused) => "failed",
            Err(s::SourceError::Provider(p)) if p.reason == "mailboxFull" => "mailboxFull",
            Err(s::SourceError::Provider(p)) if p.kind == s::FailureKind::Limit => "failed",
            Err(_) if p.status.filing == "uncertain" => "unconfirmed",
            Err(_) => "uncertain",
        }));
    }
    let (src, _, _) = remote.open_source(&dir, false).await?;
    let again = (p.status.state == "unconfirmed").then_some(copies.had_sent);
    in_sent(&*src, &p, look, sent, again).await
}
/// Whether a message is in Sent. Not found is said, never waited for: the person decides
/// (Located(None)). So is an account with no Sent folder, or one deleted since.
///
/// `again`: what isn't found is sent once more. A look that failed has found nothing out then: an
/// error, and nothing is sent. Neither has one that didn't find the folder, which may never come
/// back: the person is asked. Only an account that had no Sent folder when it was sent
/// (Some(false)) has nothing to look in.
async fn in_sent(src: &dyn Source, p: &Payload, look: Option<s::SentLook>, sent: &str, again: Option<bool>) -> Result<Delivery> {
    let folderless = sent.is_empty() && again != Some(true);
    let again = again.is_some();
    let mut twice = false;
    let hit = match src.find_mail(&p.status.mid, sent).await {
        Err(s::SourceError::Gone) if !again || folderless => None,
        Err(s::SourceError::Gone) => return Ok(Delivery::MaybeSentElsewhere(None)),
        // More than one has its Message-ID. The very same message among them is it.
        Err(s::SourceError::Uncertain) => {
            twice = true;
            None
        }
        // The Message-ID is made for each send, so a copy that carries it went, whoever the server
        // says it is from (some write their own): never offered to be sent again.
        Ok(Some(h)) if !matched_author(&h, &p.from, None) => return Ok(Delivery::MaybeSentElsewhere(Some(h.entry))),
        hit => hit?,
    };
    // Not under its Message-ID, which Gmail can replace with its own: the very same message there is it.
    // (Another look, when this one fails: see sure.rs.)
    let hit = match hit {
        None if p.status.state != "accepted" => match super::sure::surely_sent(src, &p.raw, sent).await {
            Err(s::SourceError::Gone) if folderless => None,
            Err(s::SourceError::Gone) if again => return Ok(Delivery::MaybeSentElsewhere(None)),
            Err(e) if again => return Err(e.into()),
            Err(e) => {
                crate::log::note("looking for the very message in Sent failed", format!("{e:?}"));
                None
            }
            Ok(hit) => hit,
        },
        hit => hit,
    };
    if hit.is_none() && twice && p.status.state != "accepted" {
        return Ok(Delivery::MaybeSentElsewhere(None));
    }
    // One that only looks like it may be it, so the person decides, and is never told it isn't in Sent.
    // This look is extra: when it fails, the message is unconfirmed as before, never stuck behind it.
    if hit.is_none()
        && let Some(look) = look
    {
        match src.sent_elsewhere(&[], &[], &[look], sent).await {
            Ok(Some((entry, _))) => return Ok(Delivery::MaybeSentElsewhere(Some(entry))),
            Ok(None) => {}
            Err(e) if again => return Err(e.into()),
            Err(e) => crate::log::note("looking for a sent look-alike failed", format!("{e:?}")),
        }
    }
    Ok(Delivery::Located(hit))
}

/// Begins with inbox_store::submission::SEND_CHECK_TAG: the cleanup's marker.
const CHECK_SUBJECT: &str = "[Inbox test] Account-to-account delivery";
const CHECK_BODY: &str =
    "This is a test message sent by Aplos Mail to verify delivery between your configured accounts.";
const REPLY_BODY: &str = "This is the Aplos Mail test reply confirming the conversation.";
impl Worker {
    /// Explicit developer diagnostic only.
    pub(super) fn begin_send_check(
        &mut self,
        from: &str,
        to: &str,
        reply: bool,
    ) -> Result<Outgoing> {
        let a = self.account_id(from)?;
        let b = self.account_id(to)?;
        // One account checks itself: a send to its own address, found in its Sent and its
        // Inbox (round 9). A reply needs two accounts.
        if a == b && reply {
            return Err(Fault::Invalid);
        }
        for acct in [&a, &b] {
            if self.store.sends_pending(acct)? || self.store.mail_pending(acct)? {
                return Err(Fault::Provider(s::ProviderFailure::local(
                    s::FailureKind::InvalidRequest,
                    "pendingMailActions",
                )));
            }
        }
        let (_, aa) = self.store.identity(&a)?;
        let (_, ba) = self.store.identity(&b)?;
        if a != b && aa.eq_ignore_ascii_case(&ba) {
            return Err(Fault::Invalid);
        }
        let (sender, addr, recipient, dest) = if reply {
            (&b, &ba, &a, &aa)
        } else {
            (&a, &aa, &b, &ba)
        };
        let origin = if reply {
            let root = self.store.checked_root(&a, &b)?;
            let (_, thread) = self
                .store
                .local_match(
                    &b,
                    &root.status.mid,
                    &self.store.collection_role(&b, "inbox")?,
                )?
                .ok_or(Fault::Stale)?;
            Some(inbox_mail::Origin {
                date_ms: None,
                delivery_addresses: vec![],
                thread,
                mid: root.status.mid,
                refs: vec![],
                from: root.from,
                reply_to: vec![],
                to: vec![ba.clone()],
                cc: vec![],
                subject: CHECK_SUBJECT.into(),
                text: CHECK_BODY.into(),
            })
        } else {
            None
        };
        // Round 12: the address it arrived at first (inbox_mail::arrived_at), then To, Cc and
        // the delivery headers, for select_from to take the first verified identity among them.
        let owners = self.store.own_addresses(sender)?;
        let primary = self.store.identity(sender).ok().map(|v| v.1);
        let addressed = origin
            .as_ref()
            .map(|o| {
                inbox_mail::arrived_at(&owners, primary.as_deref(), &o.delivery_addresses, &o.to, &o.cc)
                    .into_iter()
                    .chain(o.to.iter().cloned())
                    .chain(o.cc.iter().cloned())
                    .chain(o.delivery_addresses.iter().cloned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if self.google_config(sender)?.is_some() {
            self.require_mail_writes(sender)?;
        }
        let identity = self.store.select_from(sender, None, &addressed)?;
        let mut draft = inbox_mail::make_draft(
            sender,
            std::slice::from_ref(addr),
            if reply {
                ComposeMode::Reply
            } else {
                ComposeMode::New
            },
            origin,
        )
        .ok_or(Fault::Invalid)?;
        draft.from = Some(identity.address);
        draft.fields.to = vec![dest.clone()];
        draft.fields.subject = CHECK_SUBJECT.into();
        if reply {
            draft.fields.body.insert_str(0, REPLY_BODY)
        } else {
            draft.fields.body = CHECK_BODY.into();
        }
        self.freeze_submission(&draft, Some((recipient, reply)))
    }
    pub(super) fn confirm_send_check(&mut self, id: u64, op: i64) -> Result<()> {
        let p = self.store.payload(op)?;
        let a = p.status.account;
        let b = p.status.check_to.ok_or(Fault::Invalid)?;
        if p.status.state != "accepted" || (a == b && p.status.reply) || p.envelope != [self.store.identity(&b)?.1] {
            return Err(Fault::Invalid);
        }
        let (sa, sb) = (
            self.store.sent_box(&a)?,
            self.store.collection_role(&b, "inbox")?,
        );
        let (ra, rb) = (self.remote(&a)?, self.remote(&b)?);
        let dir = self.dir.clone();
        let (sent_mid, remote) = (p.status.mid, p.status.remote_entry);
        let epochs = (self.accounts[&a].epoch, self.accounts[&b].epoch);
        self.jobs.spawn(async move {
            let result = caught("check", async {
                let (src_a, _, _) = ra.open_source(&dir, false).await?;
                let (src_b, _, _) = rb.open_source(&dir, false).await?;
                // Round 12 (real Gmail replaces the Message-ID it is sent with on some
                // accounts): the sender's copy read by the ID it answered says the one it
                // stored, which both copies carry.
                let mid = match &remote {
                    Some(e) => src_a.stored_mid(e).await?.unwrap_or_else(|| sent_mid.clone()),
                    None => sent_mid.clone(),
                };
                let (x, y) = tokio::try_join!(src_a.find_mail(&mid, &sa), src_b.find_mail(&mid, &sb))?;
                Ok::<_, Fault>((x, y, mid))
            })
            .await;
            Done::CheckMail {
                id,
                op,
                a,
                b,
                epochs,
                result,
            }
        });
        Ok(())
    }
    #[allow(clippy::too_many_arguments, reason = "what the check's lookups found, as found")]
    pub(super) fn finish_check(
        &mut self,
        op: i64,
        a: &str,
        b: &str,
        epochs: (u64, u64),
        sa: Option<s::FoundMail>,
        sb: Option<s::FoundMail>,
        mid: &str,
    ) -> Result<Answer> {
        if self.accounts.get(a).is_none_or(|w| w.epoch != epochs.0)
            || self.accounts.get(b).is_none_or(|w| w.epoch != epochs.1)
        {
            return Err(Fault::Stale);
        }
        let p = self.store.payload(op)?;
        let receiver = self.store.identity(b)?.1;
        if std::env::var_os("INBOX_LOG").is_some() {
            eprintln!("send check: found sent={} inbox={} (by {mid}); author matches sent={} inbox={}", sa.is_some(), sb.is_some(), sa.as_ref().is_some_and(|h| matched_author(h, &p.from, Some(&receiver))), sb.as_ref().is_some_and(|h| matched_author(h, &p.from, Some(&receiver))));
        }
        let sa = sa.filter(|h| matched_author(h, &p.from, Some(&receiver)));
        let sb = sb.filter(|h| matched_author(h, &p.from, Some(&receiver)));
        let status = p.status;
        let (sent, inbox) = (sa.is_some(), sb.is_some());
        if let Some(h) = sa {
            self.store.ingest_target(a, h.changes)?;
        }
        if let Some(h) = sb {
            self.store.ingest_target(b, h.changes)?;
        }
        let sentbox = self.store.sent_box(a)?;
        let inboxbox = self.store.collection_role(b, "inbox")?;
        let left = self.store.local_match(a, mid, &sentbox)?;
        let right = self.store.local_match(b, mid, &inboxbox)?;
        let mut threads = left.is_some() && right.is_some();
        if std::env::var_os("INBOX_LOG").is_some() {
            eprintln!("send check: stored sent={:?} inbox={:?}", left.as_ref().map(|x| &x.0), right.as_ref().map(|x| &x.0));
        }
        if status.reply {
            let parent = self
                .store
                .payload(op)?
                .draft
                .parent_id
                .ok_or(Fault::Invalid)?;
            let original_left =
                self.store
                    .local_match(a, &parent, &self.store.collection_role(a, "inbox")?)?;
            let original_right = self
                .store
                .local_match(b, &parent, &self.store.sent_box(b)?)?;
            threads &= left.zip(original_left).is_some_and(|(x, y)| x.1 == y.1)
                && right.zip(original_right).is_some_and(|(x, y)| x.1 == y.1);
        }
        if sent && inbox && threads {
            self.store.confirm_check(op)?;
            // Round 12: the check's messages go to Trash once it has proved what it set out to.
            crate::log::ok_or_note("check messages", self.tidy_checks());
        }
        self.changed(vec![a.into(), b.into()], vec![], true, true, true, true)?;
        Ok(Answer::SendCheck {
            sent,
            inbox,
            threads,
        })
    }
}
