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
    /// The next time something here is due (a snooze's return, a scheduled send).
    pub(super) fn next_later(&self) -> Option<i64> {
        let a = self.store.next_snooze().ok().flatten();
        let b = self.store.next_scheduled().ok().flatten();
        let signin = self.auto_archive_signin.then(|| submission::now() + 60_000);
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
        // Expired untouched 2FA / sign-in codes (opt-in, 15+ min old).
        n += self.sweep_expired_signin()?;
        if n > 0 {
            self.changed(vec![], vec![], true, true, true, false)?;
        }
        Ok(n)
    }
}
impl Worker {
    /// Persist and apply the "Auto-archive sign-in codes after 15 min" setting.
    pub(super) fn set_auto_archive_signin(&mut self, on: bool) {
        self.auto_archive_signin = on;
        let path = self.dir.join("auto-archive-signin");
        let tmp = self.dir.join(".auto-archive-signin.tmp");
        let value = if on { "1" } else { "0" };
        if std::fs::write(&tmp, value).is_ok() {
            let _moved = std::fs::rename(&tmp, &path);
        }
    }

    /// Auto-archive untouched sign-in / 2FA code emails older than 15 minutes (when enabled).
    /// Records each archived entry in `signin_auto_archived` and logs a reversible `autopilot_run`
    /// entry so the user can undo it cleanly without it getting re-archived.
    pub(super) fn sweep_expired_signin(&mut self) -> Result<usize> {
        if !self.auto_archive_signin {
            return Ok(0);
        }
        let clock_now = LocalClock::now().now_ms;
        let cutoff = clock_now.saturating_sub(inbox_core::signin::FRESH_MS);
        let oldest = clock_now.saturating_sub(7 * 86_400_000);
        let candidates = self.store.expired_signin_candidates(cutoff, oldest)?;
        if candidates.is_empty() {
            return Ok(0);
        }
        let sub_now = submission::now();
        let mut archived = 0usize;
        let mut firing: i64 = 0;
        let mut touched_accounts = BTreeSet::new();
        let mut touched_keys = Vec::new();
        for cand in candidates {
            if !self.fetches(&cand.account) {
                continue;
            }
            let body = if cand.text.is_empty() {
                cand.preview.as_str()
            } else {
                cand.text.as_str()
            };
            if !inbox_core::signin::looks_like_signin_code(&cand.subject, body) {
                continue;
            }
            // Never auto-archive messages flagged by the impostor guard.
            let own: Vec<String> = self
                .store
                .own_addresses(&cand.account)
                .unwrap_or_default();
            if crate::read::newest_impostor(&self.store, &cand.account, &cand.conversation, &own)?
                .is_some()
            {
                continue;
            }
            let provider = self.accounts.contains_key(&cand.account);
            let run_op = if provider {
                if self.require_mail_writes(&cand.account).is_err() {
                    continue;
                }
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
}