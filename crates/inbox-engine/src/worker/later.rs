//! Snooze and send later (round 11; docs/engine.md "Round 11: snooze" and "send later"):
//! the commands, and the tick that returns snoozed conversations and releases scheduled
//! messages when their time comes (at once at start for anything overdue).
use super::*;
use inbox_store::later::SNOOZE_LABEL;

impl Worker {
    /// The label (Gmail) or folder (IMAP) of the app's own a snoozed conversation waits in.
    fn snooze_label(&self, a: &str) -> Result<Option<String>> {
        Ok(self.store.catalog()?.boxes.into_iter().find(|b| b.account == a && b.name == SNOOZE_LABEL).map(|b| b.id))
    }
    /// Snooze: out of the inbox (moved to the app's label, made first if missing) until `until_ms`.
    pub(super) fn snooze(&mut self, id: u64, key: Key, until_ms: i64) -> Result<()> {
        self.space_ok()?;
        self.require_mail_writes(&key.account)?;
        if until_ms <= submission::now() {
            return Err(Fault::Invalid);
        }
        let a = &key.account;
        let label = self.snooze_label(a)?;
        let imap_writes = self.store.policy_enabled(a)?;
        if let Some(label) = &label
            && (!imap_writes || self.store.write_rights(a)?.folders.contains(label))
        {
            let r = self.snooze_now(&key, until_ms, label);
            self.reply(id, r);
            return Ok(());
        }
        if !self.snooze_waiting.contains_key(a) {
            if imap_writes {
                self.prepare_imap_snooze(a, label.is_none())?;
            } else if self.google_config(a)?.is_some() {
                self.label_command(LABEL_FOR_SNOOZE, a.clone(), labels::LabelJob::Create { name: SNOOZE_LABEL.into() })?;
            } else {
                return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "snoozeFolderMissing")));
            }
        }
        self.snooze_waiting.entry(a.clone()).or_default().push((id, key, until_ms));
        Ok(())
    }
    fn prepare_imap_snooze(&mut self, a: &str, create: bool) -> Result<()> {
        let google::Remote::Imap(c, fixture) = self.remote(a)? else { return Err(Fault::Invalid) };
        let epoch = self.accounts.get(a).ok_or(Fault::Stale)?.epoch;
        let a = a.to_owned();
        let dir = self.dir.clone();
        self.jobs.spawn(async move {
            let result = async {
                let mut src = connect(c, dir, fixture, vec![], false).await?;
                let catalog = if create {
                    src.ensure_snooze_folder().await?;
                    Some(src.discover().await?)
                } else {
                    None
                };
                // SELECT learns the actual rights, including folders added after setup.
                Ok((catalog, src.writable_folders().await?))
            }.await;
            Done::ImapSnoozeFolder { a, epoch, result }
        });
        Ok(())
    }
    fn snooze_now(&mut self, key: &Key, until_ms: i64, label: &str) -> Result<Answer> {
        let ids = self.store.scoped_targets("@inboxes", &key.account, &key.id)?;
        if ids.is_empty() {
            return Err(Fault::Stale);
        }
        let now = submission::now();
        let op = self.store.queue_mail(&key.account, &key.id, &ids, &MailAction::Move { collection: label.to_owned() }, now)?;
        self.store.snooze_add(&key.account, &key.id, until_ms, label, now)?;
        self.schedule_mail(&key.account)?;
        self.changed(vec![key.account.clone()], vec![key.clone()], true, true, true, false)?;
        Ok(op.map_or(Answer::NoChange, Answer::Action))
    }
    /// The snooze label was made (or making it failed): the snoozes waiting on it.
    pub(super) fn snooze_label_made(&mut self, a: &str, result: &Result<Answer>) {
        let waiting = self.snooze_waiting.remove(a).unwrap_or_default();
        for (id, key, until) in waiting {
            let r = match (result, self.snooze_label(a)) {
                (Ok(_), Ok(Some(label))) => self.snooze_now(&key, until, &label),
                (Err(f), _) => Err(*f),
                _ => Err(Fault::Stale),
            };
            self.reply(id, r);
        }
    }
    pub(super) fn unsnooze(&mut self, key: &Key) -> Result<Answer> {
        let z = self.store.snooze_of(&key.account, &key.id)?.ok_or(Fault::Stale)?;
        self.return_snoozed(&z, false)?;
        Ok(Answer::Configured)
    }
    /// Back to the inbox: the label off, Inbox on, unread (when its time came), at the top.
    fn return_snoozed(&mut self, z: &inbox_store::later::Snooze, unread: bool) -> Result<()> {
        let now = submission::now();
        let catalog = self.store.catalog()?;
        let imap = catalog.accounts.iter().any(|a| a.id == z.a && a.kind == "imap");
        let inbox = catalog.boxes.into_iter().find(|b| b.account == z.a && b.role == "inbox").map(|b| b.id);
        let ids = self.store.scoped_targets(&z.label, &z.a, &z.conversation)?;
        if let Some(inbox) = inbox.filter(|_| !ids.is_empty()) {
            if imap {
                self.store.queue_mail(&z.a, &z.conversation, &ids, &MailAction::Move { collection: inbox }, now)?;
            } else {
                self.store.queue_mail(&z.a, &z.conversation, &ids, &MailAction::Label { collection: inbox, apply: true }, now)?;
                self.store.queue_mail(&z.a, &z.conversation, &ids, &MailAction::Label { collection: z.label.clone(), apply: false }, now)?;
            }
            if unread {
                self.store.queue_mail(&z.a, &z.conversation, &ids, &MailAction::Read(false), now)?;
            }
            self.schedule_mail(&z.a)?;
        }
        if unread {
            self.store.snooze_returned(&z.a, &z.conversation, now)?;
        } else {
            self.store.snooze_cancel(&z.a, &z.conversation)?;
        }
        self.changed(vec![z.a.clone()], vec![Key::new(&z.a, &z.conversation)], true, true, true, false)?;
        Ok(())
    }
    /// Send later: hold a message in the outbox until `at_ms`.
    pub(super) fn send_later(&mut self, id: &str, revision: i64, at_ms: i64) -> Result<Answer> {
        if at_ms <= submission::now() + 10_000 {
            return Err(Fault::Invalid);
        }
        let d = self.store.draft(id)?;
        if d.revision != revision {
            return Err(Fault::Stale);
        }
        let o = self.freeze_submission(&d, None)?;
        self.store.schedule_submission(o.id, at_ms)?;
        self.changed(vec![d.account.clone()], vec![], true, false, false, false)?;
        Ok(Answer::Submission(self.explained(self.store.outgoing(o.id)?)))
    }
    pub(super) fn reschedule(&mut self, op: i64, at_ms: i64) -> Result<Answer> {
        if at_ms <= submission::now() + 10_000 {
            return Err(Fault::Invalid);
        }
        self.store.schedule_submission(op, at_ms)?;
        let o = self.store.outgoing(op)?;
        self.changed(vec![o.account.clone()], vec![], true, false, false, false)?;
        Ok(Answer::Submission(self.explained(o)))
    }
    /// The next time something here is due (a snooze's return, a scheduled send, a follow-up, a
    /// quiet-hour release, or the soonest fresh sign-in code/link expiry).
    pub(super) fn next_later(&self) -> Option<i64> {
        let a = self.store.next_snooze().ok().flatten();
        let b = self.store.next_scheduled().ok().flatten();
        let signin = self.next_signin_expiry();
        a.into_iter().chain(b).chain(self.next_followup()).chain(self.next_quiet()).chain(signin).min()
    }
    /// What is due now: scheduled messages into the ordinary send (sent at once: due now), snoozes
    /// back to the inbox, snoozes moved back elsewhere forgotten. Each at most once.
    pub(super) fn later_tick(&mut self) -> Result<usize> {
        // What was due before this start waits until the others were listened for.
        if self.mesh_starting() {
            return Ok(0);
        }
        let now = submission::now();
        let mut n = 0;
        let mut accounts = BTreeSet::new();
        for op in self.store.scheduled_due(now)? {
            if self.store.release_scheduled(op, now)? {
                n += 1;
                accounts.insert(self.store.outgoing(op)?.account);
            }
        }
        for a in accounts {
            self.schedule_mail(&a)?;
        }
        for (a, c) in self.store.snoozes_ended_elsewhere()? {
            crate::log::note("snooze ended elsewhere", format!("{a} {c}"));
        }
        for z in self.store.snoozes(None)?.into_iter().filter(|z| z.until_ms <= now) {
            if self.require_mail_writes(&z.a).is_ok() {
                self.return_snoozed(&z, true)?;
                n += 1;
            }
        }
        // Follow-ups whose time came with no reply (worker/followup.rs).
        n += self.followup_tick(now)?;
        // New mail a mute or a block takes (worker/quiet.rs).
        n += self.quiet_tick(now)?;
        // Expired 2FA codes and magic sign-in links (when enabled).
        n += self.sweep_expired_signin()?;
        if n > 0 {
            self.changed(vec![], vec![], true, true, true, false)?;
        }
        Ok(n)
    }
}
/// Verified ephemeral sign-in fact extracted from a single active inbox message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct VerifiedSignin {
    /// Stated expiry timestamp (ms since epoch), if the message explicitly stated one.
    pub(super) stated_expires: Option<i64>,
    /// Exact timestamp (ms since epoch) when this sign-in expires (`inbox_core::signin::ends`).
    pub(super) ends: i64,
}

/// Verify whether a candidate active inbox message holds a real ephemeral sign-in code (OTP or
/// device code) or a verified magic sign-in link (never a security alert, impostor, or self-sent
/// note), and compute its exact expiry timestamp (`signin::ends`).
pub(super) fn classify_ephemeral_signin_in(
    store: &Store,
    cand: &inbox_store::pins::ExpiredSigninCandidate,
) -> Result<Option<VerifiedSignin>> {
    const HTML_MAX: usize = 512 * 1024;
    let own: Vec<String> = store.own_addresses(&cand.account).unwrap_or_default();
    if let Some(addr) = cand.from_addr.as_deref() {
        let low = addr.trim().to_ascii_lowercase();
        if own.iter().any(|o| o.eq_ignore_ascii_case(&low)) {
            return Ok(None);
        }
    }
    let body = if cand.text.is_empty() {
        cand.preview.as_str()
    } else {
        cand.text.as_str()
    };
    if !inbox_core::signin::intent(&cand.subject, body) {
        return Ok(None);
    }
    let has_code = inbox_core::signin::device_code(&cand.subject, body).is_some()
        || crate::ai::glance::code(&cand.subject, body).is_some();
    let mut html_text: Option<String> = None;
    let has_link = if has_code {
        false
    } else if inbox_core::signin::is_security_alert(&cand.subject, body) {
        false
    } else {
        let html = store
            .html_original(&cand.account, &cand.conversation, &cand.entry)
            .ok()
            .flatten();
        html_text = html.map(|b| String::from_utf8_lossy(&b[..b.len().min(HTML_MAX)]).into_owned());
        inbox_core::signin::link(html_text.as_deref(), body, cand.from_addr.as_deref()).is_some()
    };
    if !has_code && !has_link {
        return Ok(None);
    }
    // Never auto-archive messages flagged by the impostor guard.
    if crate::read::newest_impostor(store, &cand.account, &cand.conversation, &own)?.is_some() {
        return Ok(None);
    }
    let stated_expires = inbox_core::signin::lasts(body)
        .or_else(|| inbox_core::signin::lasts(&cand.preview))
        .or_else(|| html_text.as_deref().and_then(inbox_core::signin::lasts))
        .map(|ms| cand.date_ms.saturating_add(ms));
    let ends = inbox_core::signin::ends(cand.date_ms, stated_expires);
    Ok(Some(VerifiedSignin { stated_expires, ends }))
}

/// Earliest `signin::ends(...)` timestamp among all currently-fresh active inbox sign-in messages
/// in `store` for accounts where `can_archive(account)` is true.
pub(super) fn next_signin_expiry_in(
    store: &Store,
    clock_now: i64,
    mut can_archive: impl FnMut(&str) -> bool,
) -> Result<Option<i64>> {
    let oldest = clock_now.saturating_sub(inbox_core::signin::LONGEST_MS);
    let newest = clock_now.saturating_add(inbox_core::signin::AHEAD_MS);
    let candidates = store.expired_signin_candidates(newest, oldest)?;
    let mut soonest: Option<i64> = None;
    for cand in candidates {
        if !can_archive(&cand.account) {
            continue;
        }
        let Some(verified) = classify_ephemeral_signin_in(store, &cand)? else {
            continue;
        };
        if verified.ends > clock_now
            && inbox_core::signin::fresh(cand.date_ms, verified.stated_expires, clock_now)
        {
            soonest = Some(soonest.map_or(verified.ends, |prev| prev.min(verified.ends)));
        }
    }
    Ok(soonest)
}

impl Worker {
    /// Persist and apply the "Expired sign-in codes & links" auto-archive setting.
    pub(super) fn set_auto_archive_signin(&mut self, on: bool) {
        self.auto_archive_signin = on;
        self.next_signin_cache.set(None);
        let path = self.dir.join("auto-archive-signin");
        let tmp = self.dir.join(".auto-archive-signin.tmp");
        let value = if on { "1" } else { "0" };
        if std::fs::write(&tmp, value).is_ok() {
            let _moved = std::fs::rename(&tmp, &path);
        }
    }

    fn can_archive_signin_account(&self, account: &str) -> bool {
        if !self.fetches(account) {
            return false;
        }
        if self.accounts.contains_key(account) {
            self.require_mail_writes(account).is_ok()
        } else {
            true
        }
    }

    /// Exact timestamp when the soonest currently-fresh active inbox sign-in expires (cached by
    /// store revision so idle loop turns stay O(1)).
    pub(super) fn next_signin_expiry(&self) -> Option<i64> {
        if !self.auto_archive_signin {
            return None;
        }
        if let Some((rev, cached)) = self.next_signin_cache.get()
            && rev == self.revision
        {
            return cached;
        }
        let now = LocalClock::now().now_ms;
        let next = next_signin_expiry_in(&self.store, now, |a| self.can_archive_signin_account(a))
            .ok()
            .flatten();
        self.next_signin_cache.set(Some((self.revision, next)));
        next
    }

    /// Auto-archive expired ephemeral sign-in codes and magic sign-in links (when enabled).
    /// Records each archived entry in `signin_auto_archived` and logs a reversible `autopilot_run`
    /// entry so the user can undo it cleanly without it getting re-archived.
    pub(super) fn sweep_expired_signin(&mut self) -> Result<usize> {
        self.sweep_expired_signin_at(LocalClock::now().now_ms)
    }

    pub(super) fn sweep_expired_signin_at(&mut self, clock_now: i64) -> Result<usize> {
        self.next_signin_cache.set(None);
        if !self.auto_archive_signin {
            return Ok(0);
        }
        let oldest = clock_now.saturating_sub(7 * 86_400_000);
        let candidates = self.store.expired_signin_candidates(clock_now, oldest)?;
        if candidates.is_empty() {
            return Ok(0);
        }
        let sub_now = submission::now();
        let mut archived = 0usize;
        let mut firing: i64 = 0;
        let mut touched_accounts = BTreeSet::new();
        let mut touched_keys = Vec::new();
        for cand in candidates {
            if !self.can_archive_signin_account(&cand.account) {
                continue;
            }
            let Some(verified) = classify_ephemeral_signin_in(&self.store, &cand)? else {
                continue;
            };
            if !inbox_core::signin::expired(cand.date_ms, verified.stated_expires, clock_now) {
                continue;
            }
            let provider = self.accounts.contains_key(&cand.account);
            let run_op = if provider {
                let ids = self.store.scoped_targets(
                    inbox_store::projection::INBOXES,
                    &cand.account,
                    &cand.conversation,
                )?;
                if ids.is_empty() {
                    continue;
                }
                match self.store.queue_mail(
                    &cand.account,
                    &cand.conversation,
                    &ids,
                    &MailAction::Archive,
                    sub_now,
                )? {
                    Some(op) => {
                        self.schedule_mail(&cand.account)?;
                        inbox_store::autopilot::RunOp::Mail(op)
                    }
                    None => continue,
                }
            } else {
                let targets = vec![(cand.account.clone(), cand.entry.clone())];
                match self.store.local_edit(
                    &targets,
                    inbox_store::projection::INBOXES,
                    Edit::Archive,
                )? {
                    Some(op) => inbox_store::autopilot::RunOp::Local(op),
                    None => continue,
                }
            };
            self.store
                .mark_signin_auto_archived(&cand.account, &cand.entry, sub_now)?;
            let key = Key::new(&cand.account, &cand.conversation);
            let run = inbox_store::autopilot::NewRun {
                rule: "builtin:auto-archive-signin".to_owned(),
                key: key.clone(),
                entry: cand.entry.clone(),
                subject: cand.subject.clone(),
                from: cand.from.clone(),
                at_ms: clock_now,
                did: vec![inbox_api::rules::Action::Done],
                ops: vec![run_op],
                firing,
            };
            let seq = self.store.note_rule_run(&run)?;
            if firing == 0 {
                firing = seq;
            }
            touched_accounts.insert(cand.account);
            touched_keys.push(key);
            archived += 1;
        }
        if archived > 0 {
            self.changed(
                touched_accounts.into_iter().collect(),
                touched_keys,
                true,
                true,
                true,
                false,
            )?;
        }
        Ok(archived)
    }
}

/// The label job a snooze started (its answer goes to the snoozes waiting, not to a request).
pub(super) const LABEL_FOR_SNOOZE: u64 = (1 << 62) + 11;

#[cfg(test)]
mod wishlist_tests {
    use crate::{Engine, Options};
    use inbox_api::{
        Answer, Command, Key, LocalClock, PresetId, Row, ViewQuery,
        rules::{Action, Condition, cold_sales_template},
    };
    use inbox_core::Route;
    use inbox_store::Store;
    use std::path::PathBuf;

    struct TempProfile(PathBuf);
    impl TempProfile {
        fn new(name: &str) -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!(
                "crypt-wishlist-{name}-{}-{stamp}",
                std::process::id()
            )))
        }
    }
    impl Drop for TempProfile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn seed_demo(dir: &std::path::Path) -> Store {
        let mut store = Store::create(dir, None, true).expect("create store");
        store.init_credentials().expect("creds");
        store.init_google().expect("google");
        store.init_outbox().expect("outbox");
        store.init_submissions().expect("subs");
        store.init_attachments().expect("att");
        store.init_search().expect("search");
        store.init_local_journal().expect("local");
        store.enable_projection(0).expect("proj");
        store
    }

    fn register_demo(store: &mut Store) {
        let d = inbox_source::Discovery {
            account: "demo".into(),
            name: "Demo".into(),
            source_kind: "synthetic".into(),
            identity: inbox_source::Actor {
                name: "Me".into(),
                endpoint: Some("me@demo.test".into()),
            },
            mark_hue: 200.0,
            filing: inbox_source::Filing::Folders,
            capabilities: vec![
                (inbox_source::Feature::Archive, inbox_source::Support::LocalOnly),
                (inbox_source::Feature::Read, inbox_source::Support::LocalOnly),
                (inbox_source::Feature::Star, inbox_source::Support::LocalOnly),
            ],
            stream: "seed".into(),
            collections: vec![
                inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                },
                inbox_source::Collection {
                    key: "demo:ARCHIVE".into(),
                    name: "Archive".into(),
                    role: inbox_source::Role::Archive,
                },
            ],
            label_colors: vec![],
        };
        store.register(&d).expect("register demo");
    }

    fn start_engine(dir: &std::path::Path) -> Engine {
        let mut opts = Options::new(dir.to_path_buf());
        opts.automatic_sync = false;
        opts.demo = false;
        opts.prefetch = false;
        let mut engine = Engine::start(opts, || {}).expect("start engine");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            while let Some(ev) = engine.try_event() {
                if matches!(ev, crate::api::Event::Ready) {
                    return engine;
                }
                if let crate::api::Event::StartupFailed(f) = ev {
                    panic!("engine startup failed: {f:?}");
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("engine did not become ready");
    }

    fn ask(engine: &mut Engine, cmd: Command) -> Result<Answer, inbox_api::Fault> {
        let req_id = engine.submit(cmd)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            while let Some(ev) = engine.try_event() {
                if let crate::api::Event::Reply { id, result } = ev
                    && id == req_id
                {
                    return result;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("timed out waiting for answer {req_id}");
    }

    fn make_entry(
        a: &str,
        conv: &str,
        entry: &str,
        from_name: &str,
        from_addr: &str,
        to_addr: &str,
        subject: &str,
        preview: &str,
        date_ms: i64,
        category: &str,
    ) -> Vec<inbox_source::Change> {
        vec![
            inbox_source::Change::Conversation(inbox_source::Conversation {
                key: conv.into(),
                title: subject.into(),
                last_ms: date_ms,
                category: category.into(),
                team: false,
            }),
            inbox_source::Change::Entry(inbox_source::Entry {
                size_estimate: None,
                key: entry.into(),
                conversation: conv.into(),
                author: inbox_source::Actor {
                    name: from_name.into(),
                    endpoint: Some(from_addr.into()),
                },
                to: vec![inbox_source::Actor {
                    name: "Me".into(),
                    endpoint: Some(to_addr.into()),
                }],
                cc: vec![],
                date_ms,
                preview: preview.into(),
                unread: true,
                starred: false,
                collections: vec![format!("{a}:INBOX")],
                parts: vec![inbox_source::Part {
                    charset: None,
                    cid: None,
                    key: "1".into(),
                    media_type: "text/plain".into(),
                    filename: None,
                    bytes: preview.len() as u64,
                    size_estimated: false,
                    downloadable: true,
                }],
                quoted: None,
                invite: None,
            }),
        ]
    }



    #[test]
    fn pin_orders_above_today_and_undo_restores() {
        let tmp = TempProfile::new("pin");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:ARCHIVE".into(),
                    name: "Archive".into(),
                    role: inbox_source::Role::Archive,
                }),
            ];
            changes.extend(make_entry(
                "demo",
                "c_today",
                "e_today",
                "Alice",
                "alice@example.com",
                "me@demo.test",
                "Today thread",
                "Latest update",
                now - 60_000,
                "People",
            ));
            changes.extend(make_entry(
                "demo",
                "c_old",
                "e_old",
                "Bob",
                "bob@example.com",
                "me@demo.test",
                "Older pinned thread",
                "Important reference",
                now - 3 * 86_400_000,
                "People",
            ));
            store
                .ingest(
                    "demo",
                    "seed",
                    inbox_source::ChangePage {
                        changes,
                        end: inbox_source::PageEnd::Complete("1".into()),
                    },
                )
                .expect("ingest");
        }

        let mut engine = start_engine(&tmp.0);
        let pinned_key = Key::new("demo", "c_old");

        // Pin the older conversation
        let op = match ask(&mut engine, Command::Pin {
            keys: vec![pinned_key.clone()],
            on: true,
        }) {
            Ok(Answer::Action(op)) => op,
            other => panic!("expected Action, got {other:?}"),
        };

        // List page in Splits preset shows "Pinned" heading ABOVE "Today" with no duplicates
        let mut q = ViewQuery::new(PresetId::Splits);
        q.route = Route {
            tab: Some(inbox_domain::statics::Text::from("important")),
            ..Route::default()
        };
        let page = match ask(&mut engine, Command::View(q.clone())) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        assert_eq!(page.count.total, 2);
        let labels: Vec<String> = page
            .rows
            .iter()
            .map(|r| match r {
                Row::Heading { label, count, .. } => format!("H:{label}({count})"),
                Row::Thread(t) => format!("T:{}:pinned={}", t.key.id, t.pinned),
                _ => "OTHER".into(),
            })
            .collect();
        assert_eq!(
            labels,
            vec![
                "H:Pinned(1)",
                "T:c_old:pinned=true",
                "H:Today(1)",
                "T:c_today:pinned=false",
            ]
        );

        // Undo via UndoMail(op) (same path used by Z and MCP undo) restores normal order!
        assert!(matches!(ask(&mut engine, Command::UndoMail(op)), Ok(Answer::Configured)));
        let page2 = match ask(&mut engine, Command::View(q)) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        assert!(
            !page2
                .rows
                .iter()
                .any(|r| matches!(r, Row::Heading { label, .. } if label == "Pinned"))
        );
        let ids: Vec<String> = page2
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => Some(t.key.id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec!["c_today", "c_old"]);
        engine.stop_within(std::time::Duration::from_secs(2));
    }

    #[test]
    fn watched_thread_in_other_emits_watched_arrival() {
        let tmp = TempProfile::new("watch");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            store.arrivals_from("demo", now - 60_000).expect("arrivals_from");
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
            ];
            changes.extend(make_entry(
                "demo",
                "c_promo",
                "e_1",
                "Promo Bot",
                "news@promo.example",
                "me@demo.test",
                "Weekly digest",
                "Digest item 1",
                now - 10_000,
                "Newsletters",
            ));
            store
                .ingest(
                    "demo",
                    "seed",
                    inbox_source::ChangePage {
                        changes,
                        end: inbox_source::PageEnd::Complete("1".into()),
                    },
                )
                .expect("ingest");
        }

        let mut engine = start_engine(&tmp.0);
        let key = Key::new("demo", "c_promo");
        assert!(matches!(
            ask(&mut engine, Command::WatchThread { key: key.clone(), on: true }),
            Ok(Answer::Configured)
        ));
        let watched = match ask(&mut engine, Command::WatchedThreads) {
            Ok(Answer::Watched(w)) => w,
            other => panic!("expected Watched, got {other:?}"),
        };
        assert_eq!(watched, vec![key.clone()]);

        let arrivals = match ask(&mut engine, Command::NewMail {
            after: 0,
            limit: 20,
            for_notification: false,
        }) {
            Ok(Answer::Arrivals(a)) => a,
            other => panic!("expected Arrivals, got {other:?}"),
        };
        assert_eq!(arrivals.items.len(), 1);
        assert_eq!(arrivals.items[0].key, key);
        assert!(arrivals.items[0].watched);
        engine.stop_within(std::time::Duration::from_secs(2));
    }

    #[test]
    fn expired_signin_code_auto_archives_and_cold_sales_routes_to_other() {
        let tmp = TempProfile::new("tidy");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:ARCHIVE".into(),
                    name: "Archive".into(),
                    role: inbox_source::Role::Archive,
                }),
            ];
            // Expired 2FA code (25 min old, untouched) -> should auto-archive
            changes.extend(make_entry(
                "demo",
                "c_2fa_old",
                "e_2fa_old",
                "Harbor",
                "auth@harbor.example",
                "me@demo.test",
                "Your verification code is 482910",
                "Enter 482910 to sign in to Harbor.",
                now - 25 * 60 * 1000,
                "Notifications",
            ));
            // Fresh 2FA code (3 min old) -> must NOT auto-archive yet
            changes.extend(make_entry(
                "demo",
                "c_2fa_new",
                "e_2fa_new",
                "Harbor",
                "auth@harbor.example",
                "me@demo.test",
                "Your verification code is 991234",
                "Enter 991234 to sign in to Harbor.",
                now - 3 * 60 * 1000,
                "Notifications",
            ));
            // Cold sales outreach (first-time sender + opt-out phrase) -> should move to Other
            changes.extend(make_entry(
                "demo",
                "c_sales",
                "e_sales",
                "Sales Rep",
                "alex@outboundsales.example",
                "me@demo.test",
                "Quick question",
                "Hey, want 15 minutes? Reply stop to opt out of future emails.",
                now - 120_000,
                "People",
            ));
            // Normal human mail -> must stay in Important
            changes.extend(make_entry(
                "demo",
                "c_human",
                "e_human",
                "Dana",
                "dana@friend.example",
                "me@demo.test",
                "Coffee tomorrow?",
                "Are you free around 10am?",
                now - 60_000,
                "People",
            ));
            store
                .ingest(
                    "demo",
                    "seed",
                    inbox_source::ChangePage {
                        changes,
                        end: inbox_source::PageEnd::Complete("1".into()),
                    },
                )
                .expect("ingest");
        }

        let mut engine = start_engine(&tmp.0);

        // 1. Enable auto-archive sign-in codes -> sweeps the 25-min old code immediately, leaves fresh one
        assert!(matches!(
            ask(&mut engine, Command::SetAutoArchiveSignin(true)),
            Ok(Answer::Configured)
        ));
        let all_inbox = match ask(&mut engine, Command::View(ViewQuery {
            route: Route { all: true, ..Route::default() },
            ..ViewQuery::new(PresetId::Splits)
        })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        let inbox_ids: Vec<String> = all_inbox
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => Some(t.key.id.clone()),
                _ => None,
            })
            .collect();
        assert!(!inbox_ids.contains(&"c_2fa_old".to_owned()), "expired 2FA code must be archived");
        assert!(inbox_ids.contains(&"c_2fa_new".to_owned()), "fresh 2FA code must stay in inbox");

        // Reversible log entry exists in Autopilot runs and Undo restores it (without re-archiving!)
        let autopilot = match ask(&mut engine, Command::Rules) {
            Ok(Answer::Autopilot(a)) => a,
            other => panic!("expected Autopilot, got {other:?}"),
        };
        let signin_run = autopilot
            .runs
            .iter()
            .find(|r| r.rule == "builtin:auto-archive-signin")
            .expect("reversible log entry");
        assert_eq!(signin_run.key, Key::new("demo", "c_2fa_old"));
        assert!(matches!(
            ask(&mut engine, Command::UndoRuleRun(signin_run.seq)),
            Ok(Answer::Autopilot(_))
        ));
        // Running another sweep must NOT re-archive the undone code
        assert!(matches!(
            ask(&mut engine, Command::SweepExpiredSignin),
            Ok(Answer::Count(0))
        ));

        // 2. Enable and run the built-in cold-sales quiet rule
        let mut tpl = cold_sales_template(true);
        assert_eq!(tpl.when, vec![Condition::Outreach]);
        assert_eq!(tpl.then, vec![Action::Quiet]);
        tpl.revision = 1;
        assert!(matches!(
            ask(&mut engine, Command::PutRule(tpl.clone())),
            Ok(Answer::Autopilot(_))
        ));
        assert!(matches!(
            ask(&mut engine, Command::RunRule(tpl.id.clone())),
            Ok(Answer::Autopilot(_))
        ));

        // Verify c_sales moved from Important to Other (and is NOT in Trash/Spam), while c_human stayed in Important!
        let important_page = match ask(&mut engine, Command::View(ViewQuery {
            route: Route {
                tab: Some(inbox_domain::statics::Text::from("important")),
                ..Route::default()
            },
            ..ViewQuery::new(PresetId::Splits)
        })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        let imp_ids: Vec<String> = important_page
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => Some(t.key.id.clone()),
                _ => None,
            })
            .collect();
        assert!(imp_ids.contains(&"c_human".to_owned()));
        assert!(!imp_ids.contains(&"c_sales".to_owned()), "cold sales must leave Important");

        // Quiet files it as Promotions: Aplos's Everything Else bucket, out of every Home tab.
        let other_page = match ask(&mut engine, Command::View(ViewQuery {
            route: Route {
                scope: inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(inbox_api::BUCKET_EVERYTHING_ELSE)),
                ..Route::default()
            },
            ..ViewQuery::new(PresetId::Column)
        })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        let other_ids: Vec<String> = other_page
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => Some(t.key.id.clone()),
                _ => None,
            })
            .collect();
        assert!(other_ids.contains(&"c_sales".to_owned()), "cold sales must appear in Everything Else");

        engine.stop_within(std::time::Duration::from_secs(2));
    }

    fn make_html_entry(
        a: &str,
        conv: &str,
        entry: &str,
        from_name: &str,
        from_addr: &str,
        to_addr: &str,
        subject: &str,
        preview: &str,
        body_bytes: usize,
        date_ms: i64,
        category: &str,
        unread: bool,
        starred: bool,
    ) -> Vec<inbox_source::Change> {
        vec![
            inbox_source::Change::Conversation(inbox_source::Conversation {
                key: conv.into(),
                title: subject.into(),
                last_ms: date_ms,
                category: category.into(),
                team: false,
            }),
            inbox_source::Change::Entry(inbox_source::Entry {
                size_estimate: None,
                key: entry.into(),
                conversation: conv.into(),
                author: inbox_source::Actor {
                    name: from_name.into(),
                    endpoint: Some(from_addr.into()),
                },
                to: vec![inbox_source::Actor {
                    name: "Me".into(),
                    endpoint: Some(to_addr.into()),
                }],
                cc: vec![],
                date_ms,
                preview: preview.into(),
                unread,
                starred,
                collections: vec![format!("{a}:INBOX")],
                parts: vec![inbox_source::Part {
                    charset: Some("utf-8".into()),
                    cid: None,
                    key: "1".into(),
                    media_type: "text/html".into(),
                    filename: None,
                    bytes: body_bytes as u64,
                    size_estimated: false,
                    downloadable: true,
                }],
                quoted: None,
                invite: None,
            }),
        ]
    }

    fn inbox_thread_ids(engine: &mut Engine) -> Vec<String> {
        let page = match ask(
            engine,
            Command::View(ViewQuery {
                route: Route {
                    all: true,
                    ..Route::default()
                },
                ..ViewQuery::new(PresetId::Splits)
            }),
        ) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        page.rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => Some(t.key.id.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn expired_signin_sweep_respects_expiry_magic_links_and_safety_guards() {
        let tmp = TempProfile::new("signin-guards");
        let now = LocalClock::now().now_ms;
        let min = 60_000_i64;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:ARCHIVE".into(),
                    name: "Archive".into(),
                    role: inbox_source::Role::Archive,
                }),
            ];

            // 1. Fresh 2FA code (< 10m stated expiry) -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_code_fresh", "e_code_fresh",
                "Kestrel Bank", "security@kestrelbank.example", "me@demo.test",
                "Your Kestrel Bank verification code",
                "Your Kestrel Bank verification code is 705218. It expires in 10 minutes.",
                now - 4 * min, "Notifications",
            ));

            // 2. Fresh 2FA code with 30m stated expiry at 20m old (>15m default, <30m stated) -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_code_30m_fresh", "e_code_30m_fresh",
                "Vault", "auth@vault.example", "me@demo.test",
                "Your Vault verification code",
                "Your verification code is 554433. Valid for 30 minutes.",
                now - 20 * min, "Notifications",
            ));

            let harbor_html = br#"<div><p>Use the button below to sign in. This link expires in 15 minutes.</p><a href="https://harbor.example/auth/magic?token=abc123">Sign in to Harbor</a></div>"#;

            // 3. Fresh HTML magic login link (2m old, expires in 15m) -> MUST STAY
            changes.extend(make_html_entry(
                "demo", "c_link_fresh", "e_link_fresh",
                "Harbor", "no-reply@harbor.example", "me@demo.test",
                "Sign in to Harbor",
                "Use the button below to sign in. This link expires in 15 minutes.",
                harbor_html.len(),
                now - 2 * min, "Notifications", true, false,
            ));

            // 4. Expired 2FA code past shorter stated expiry (11m old, expires in 10m) -> MUST ARCHIVE
            changes.extend(make_entry(
                "demo", "c_code_10m_exp", "e_code_10m_exp",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your Lumen sign-in code",
                "Your sign-in code is 482913. It expires in 10 minutes.",
                now - 11 * min, "Notifications",
            ));

            // 5. Expired 2FA code past 60m cap (65m old, stated "expires in 2 hours") -> MUST ARCHIVE
            changes.extend(make_entry(
                "demo", "c_code_cap_exp", "e_code_cap_exp",
                "Atlas", "auth@atlas.example", "me@demo.test",
                "Your Atlas security code",
                "Your security code is 612390. Expires in 2 hours.",
                now - 65 * min, "Notifications",
            ));

            // 6. Expired HTML magic login link (read, 20m old, expires in 15m) -> MUST ARCHIVE
            changes.extend(make_html_entry(
                "demo", "c_link_exp", "e_link_exp",
                "Harbor", "no-reply@harbor.example", "me@demo.test",
                "Sign in to Harbor",
                "Use the button below to sign in. This link expires in 15 minutes.",
                harbor_html.len(),
                now - 20 * min, "Notifications", false, false,
            ));

            // 7. Expired device code (read, 18m old, expires in 15m) -> MUST ARCHIVE
            changes.extend(make_html_entry(
                "demo", "c_device_exp", "e_device_exp",
                "Forgeline", "noreply@forgeline.example", "me@demo.test",
                "Your Forgeline device code",
                "Someone is signing in on another device. Code: W3K9-QT2F. The code expires in 15 minutes.",
                88,
                now - 18 * min, "Notifications", false, false,
            ));

            // 8. Starred expired 2FA code -> MUST STAY
            changes.extend(make_html_entry(
                "demo", "c_starred", "e_starred",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your Lumen sign-in code",
                "Your sign-in code is 112233. It expires in 10 minutes.",
                55,
                now - 30 * min, "Notifications", true, true,
            ));

            // 9. Pinned expired 2FA code -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_pinned", "e_pinned",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your Lumen sign-in code",
                "Your sign-in code is 223344. It expires in 10 minutes.",
                now - 30 * min, "Notifications",
            ));

            // 10. Snoozed expired 2FA code -> MUST STAY (snoozed, never auto-archived)
            changes.extend(make_entry(
                "demo", "c_snoozed", "e_snoozed",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your Lumen sign-in code",
                "Your sign-in code is 334455. It expires in 10 minutes.",
                now - 30 * min, "Notifications",
            ));

            // 11. Manually filing-overridden expired 2FA code -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_override", "e_override",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your Lumen sign-in code",
                "Your sign-in code is 445566. It expires in 10 minutes.",
                now - 30 * min, "Notifications",
            ));

            // 12. Multi-turn human thread mentioning a code -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_multiturn", "e_mt1",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your verification code is 778899",
                "Your verification code is 778899. It expires in 10 minutes.",
                now - 40 * min, "People",
            ));
            changes.push(inbox_source::Change::Entry(inbox_source::Entry {
                size_estimate: None,
                key: "e_mt2".into(),
                conversation: "c_multiturn".into(),
                author: inbox_source::Actor {
                    name: "Sam".into(),
                    endpoint: Some("sam@teammate.example".into()),
                },
                to: vec![inbox_source::Actor {
                    name: "Me".into(),
                    endpoint: Some("me@demo.test".into()),
                }],
                cc: vec![],
                date_ms: now - 35 * min,
                preview: "Hey did you get that working?".into(),
                unread: true,
                starred: false,
                collections: vec!["demo:INBOX".into()],
                parts: vec![],
                quoted: None,
                invite: None,
            }));

            // 13. Security alert / new sign-in / password changed (NO ephemeral code/link) -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_sec_alert", "e_sec_alert",
                "Harbor Security", "security@harbor.example", "me@demo.test",
                "New sign in to Harbor from Chrome on macOS",
                "Security alert: we noticed a new sign-in to your account. If this wasn't you, review activity: https://harbor.example/security",
                now - 30 * min, "Notifications",
            ));
            changes.extend(make_entry(
                "demo", "c_pw_changed", "e_pw_changed",
                "Harbor Security", "security@harbor.example", "me@demo.test",
                "Your password was changed",
                "Your Harbor password was changed. If you didn't do this, sign in to secure your account: https://harbor.example/reset",
                now - 30 * min, "Notifications",
            ));

            // 14. Self-sent note containing a code -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_self", "e_self",
                "Me", "me@demo.test", "me@demo.test",
                "Your verification code is 998877",
                "Backup verification code is 998877",
                now - 30 * min, "People",
            ));

            store
                .ingest(
                    "demo",
                    "seed",
                    inbox_source::ChangePage {
                        changes,
                        end: inbox_source::PageEnd::Complete("1".into()),
                    },
                )
                .expect("ingest");

            // Cache HTML originals for the two Harbor magic-link messages.
            store
                .cache_message_parts(
                    "demo",
                    "e_link_fresh",
                    None,
                    vec![("1".into(), harbor_html.to_vec(), Some("Use the button below to sign in. This link expires in 15 minutes.".into()))],
                    None,
                    false,
                )
                .expect("cache fresh html");
            store
                .cache_message_parts(
                    "demo",
                    "e_link_exp",
                    None,
                    vec![("1".into(), harbor_html.to_vec(), Some("Use the button below to sign in. This link expires in 15 minutes.".into()))],
                    None,
                    false,
                )
                .expect("cache expired html");

            // Apply pin, snooze, and manual filing override guards.
            store
                .pin_set(&[("demo".into(), "c_pinned".into())], true, now)
                .expect("pin");
            store
                .snooze_add("demo", "c_snoozed", now + 60 * min, "demo:SNOOZE", now)
                .expect("snooze");
            store
                .set_filing_override("demo", "c_override", Some("People"), now)
                .expect("filing override");

            // Verify exact next wake-up timer BEFORE sweeping:
            // Fresh candidates are:
            // - c_code_fresh: (now - 4m) + 10m = now + 6m  <-- SOONEST!
            // - c_code_30m_fresh: (now - 20m) + 30m = now + 10m
            // - c_link_fresh: (now - 2m) + 15m = now + 13m
            let expected_soonest = inbox_core::signin::ends(
                now - 4 * min,
                Some((now - 4 * min) + 10 * min),
            );
            let actual_soonest = super::next_signin_expiry_in(&store, now, |_| true)
                .expect("next_signin_expiry_in");
            assert_eq!(
                actual_soonest,
                Some(expected_soonest),
                "next wake-up timer must equal exact signin::ends() of soonest fresh sign-in"
            );
        }

        let mut engine = start_engine(&tmp.0);

        // When disabled, sweep archives NOTHING.
        assert!(matches!(
            ask(&mut engine, Command::SetAutoArchiveSignin(false)),
            Ok(Answer::Configured)
        ));
        assert!(matches!(
            ask(&mut engine, Command::SweepExpiredSignin),
            Ok(Answer::Count(0))
        ));
        let before = inbox_thread_ids(&mut engine);
        assert!(before.contains(&"c_code_10m_exp".to_owned()));
        assert!(before.contains(&"c_link_exp".to_owned()));

        // Re-enable -> sweeps the 4 truly expired sign-in emails immediately, leaves all others!
        assert!(matches!(
            ask(&mut engine, Command::SetAutoArchiveSignin(true)),
            Ok(Answer::Configured)
        ));
        let after = inbox_thread_ids(&mut engine);

        // Expired codes & magic links MUST be archived:
        assert!(!after.contains(&"c_code_10m_exp".to_owned()), "10m stated-expiry code must be archived");
        assert!(!after.contains(&"c_code_cap_exp".to_owned()), "60m-capped code must be archived");
        assert!(!after.contains(&"c_link_exp".to_owned()), "expired read HTML magic link must be archived");
        assert!(!after.contains(&"c_device_exp".to_owned()), "expired read device code must be archived");

        // Fresh sign-ins MUST remain in inbox:
        assert!(after.contains(&"c_code_fresh".to_owned()), "fresh 10m code must stay");
        assert!(after.contains(&"c_code_30m_fresh".to_owned()), "fresh 30m-expiry code at 20m must stay");
        assert!(after.contains(&"c_link_fresh".to_owned()), "fresh HTML magic link must stay");

        // Protected / non-ephemeral mail MUST remain in inbox:
        assert!(after.contains(&"c_starred".to_owned()), "starred expired code must stay");
        assert!(after.contains(&"c_pinned".to_owned()), "pinned expired code must stay");
        assert!(after.contains(&"c_snoozed".to_owned()), "snoozed expired code must stay");
        assert!(after.contains(&"c_override".to_owned()), "manually overridden expired code must stay");
        assert!(after.contains(&"c_multiturn".to_owned()), "multi-turn thread must stay");
        assert!(after.contains(&"c_sec_alert".to_owned()), "security alert must stay");
        assert!(after.contains(&"c_pw_changed".to_owned()), "password-changed alert must stay");
        assert!(after.contains(&"c_self".to_owned()), "self-sent code note must stay");

        // Idempotency: sweeping again archives 0.
        assert!(matches!(
            ask(&mut engine, Command::SweepExpiredSignin),
            Ok(Answer::Count(0))
        ));

        engine.stop_within(std::time::Duration::from_secs(2));
    }

    #[test]
    fn expired_signin_auto_archive_enabled_by_default_and_wake_timer_respects_60m_cap() {
        let tmp = TempProfile::new("signin-default");
        let now = LocalClock::now().now_ms;
        let min = 60_000_i64;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:ARCHIVE".into(),
                    name: "Archive".into(),
                    role: inbox_source::Role::Archive,
                }),
            ];
            // Expired default-15m code (16m old)
            changes.extend(make_entry(
                "demo", "c_default_exp", "e_default_exp",
                "Harbor", "auth@harbor.example", "me@demo.test",
                "Your verification code is 123456",
                "Enter 123456 to sign in.",
                now - 16 * min, "Notifications",
            ));
            // Fresh code with 2h stated expiry (10m old) -> capped at date + 60m = now + 50m
            changes.extend(make_entry(
                "demo", "c_long_cap", "e_long_cap",
                "Harbor", "auth@harbor.example", "me@demo.test",
                "Your verification code is 654321",
                "Your verification code is 654321. Valid for 2 hours.",
                now - 10 * min, "Notifications",
            ));
            store
                .ingest(
                    "demo",
                    "seed",
                    inbox_source::ChangePage {
                        changes,
                        end: inbox_source::PageEnd::Complete("1".into()),
                    },
                )
                .expect("ingest");

            // Next wake-up timer for c_long_cap must be capped at date + LONGEST_MS (now + 50m).
            let capped_ends = inbox_core::signin::ends(
                now - 10 * min,
                Some((now - 10 * min) + 120 * min),
            );
            assert_eq!(capped_ends, (now - 10 * min) + inbox_core::signin::LONGEST_MS);
            assert_eq!(
                super::next_signin_expiry_in(&store, now, |_| true).expect("next"),
                Some(capped_ends),
            );
        }

        // Fresh profile starts with auto_archive_signin == true by default!
        let mut engine = start_engine(&tmp.0);
        assert!(matches!(
            ask(&mut engine, Command::SweepExpiredSignin),
            Ok(Answer::Count(1))
        ));
        let ids = inbox_thread_ids(&mut engine);
        assert!(!ids.contains(&"c_default_exp".to_owned()), "default-on must archive expired code");
        assert!(ids.contains(&"c_long_cap".to_owned()), "capped-60m fresh code must stay");
        engine.stop_within(std::time::Duration::from_secs(2));
    }
}