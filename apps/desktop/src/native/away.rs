//! What the service says while no copy of the app runs: a notification for each conversation
//! that gets new unread mail.
//!
//! The app notifies for itself (`watch`); with no copy of it running there is nobody to tell the
//! person that mail came, and the service is the part still there. It watches the same feed, makes
//! the same choices (the app's own preferences, and the permission the app has already asked for),
//! words each notification the same way, and takes it back once the conversation is read. Nothing
//! posts while a copy of the app runs: that copy notifies. A notification has no buttons, since
//! pressing one would launch the app just to act; a click on it opens the app at the conversation,
//! and the app's own click handler does the rest.
//!
//! The app is known to run by its instance socket (`instance`), which it holds for as long as it
//! runs; this module connects to it and lets go at once, since the app's side reads nothing of it.

use std::path::PathBuf;

/// Starts the service's watching on a thread of its own ("inbox-away") and returns at once.
pub(crate) fn start(profile: PathBuf) {
    #[cfg(target_os = "macos")]
    let _started = std::thread::Builder::new().name("inbox-away".into()).spawn(move || mac::run(profile));
    #[cfg(not(target_os = "macos"))]
    let _ = profile;
}

/// The notifications here are the Mac's, so the rest of the module is macOS's alone.
#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashMap;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use inbox_api::{Answer, Arrival, Command, Event, Key, Row, ViewQuery};
    use inbox_client::{Client, Target};
    use inbox_core::{MailScope, PresetId, Route};

    use crate::native::instance;
    use crate::native::watch::{
        AT_ONCE, FEED, PAGE, PageRow, SUMMARY, SignInNotice, extract_signin_notice, should_notify_arrival, wall_now_ms,
    };
    use crate::native::{Notify, Prefs};

    /// How often a look is made.
    const LOOK: Duration = Duration::from_secs(5);
    /// How often the service's registration is looked for while there is none.
    const SETTLE: Duration = Duration::from_millis(500);
    /// How long an answer is waited for; a missed one is given up and the next look asks again.
    const ANSWER: Duration = Duration::from_secs(10);

    /// The service's watching: the feed's place and what has been posted, kept while a link is
    /// found again.
    struct Away {
        profile: PathBuf,
        /// The feed's newest seq, once learnt (the first look only learns it).
        last: Option<i64>,
        // A change received while awaiting an answer needs another look immediately.
        changed: bool,
        /// Each conversation on the page last look: its bundle, unread state, and sign-in facts.
        seen: HashMap<Key, PageRow>,
        /// Notifications posted and still shown, by conversation.
        posted: HashMap<Key, String>,
        /// A test build's file to write what it would have posted (`INBOX_TEST_NOTIFY_LOG`).
        log: Log,
    }

    /// The thread: the service's registration waited for, a link to it, and a look every `LOOK`.
    pub(super) fn run(profile: PathBuf) {
        inbox_mac::refresh_permission();
        let mut away = Away { profile, last: None, changed: false, seen: HashMap::new(), posted: HashMap::new(), log: Log::open() };
        loop {
            // The service writes its registration once it listens. A thread started before the
            // service runs waits here; one whose link has stopped waits for the next service.
            let Some(registration) = inbox_server::registration::read(&away.profile) else {
                std::thread::sleep(SETTLE);
                continue;
            };
            // The same door the app uses: this computer, with the registration's secret.
            let url = format!("{}/api/connect", registration.url.replacen("http://", "ws://", 1));
            let (wake, woken) = mpsc::channel();
            let mut client = Client::connect(Target::new(url, Some(registration.secret)), move || {
                let _woken = wake.send(());
            });
            let mut due = Instant::now();
            // The link runs until the client stops; the next registration is waited for then.
            while wait_until(due, &mut client, &woken) {
                away.changed = false;
                away.look(&mut client, &woken);
                // A look that gave up on an answer doesn't hurry the next one.
                due = if away.changed { Instant::now() } else { Instant::now() + LOOK };
            }
        }
    }

    fn new_page(event: &Event) -> bool {
        matches!(event, Event::Notice(inbox_api::Notice::Changed { directory: true, list: true, .. }) | Event::RefreshRequired { .. })
    }

    /// Waits for `due`, draining what the client sends meanwhile; false once the link has stopped.
    fn wait_until(due: Instant, client: &mut Client, woken: &mpsc::Receiver<()>) -> bool {
        loop {
            while let Some(event) = client.try_event() {
                match event {
                    Event::Stopped => return false,
                    event if new_page(&event) => return true,
                    _ => {}
                }
            }
            let now = Instant::now();
            if now >= due {
                return true;
            }
            let _woken = woken.recv_timeout(due - now);
        }
    }

    /// Asks the service one command and waits for its answer, up to `ANSWER`; None when it couldn't
    /// be asked or didn't answer, and the look goes on without it.
    fn ask(client: &mut Client, woken: &mpsc::Receiver<()>, command: Command, changed: &mut bool) -> Option<Answer> {
        let id = client.submit(command).ok()?;
        let due = Instant::now() + ANSWER;
        loop {
            while let Some(event) = client.try_event() {
                match event {
                    Event::Stopped => return None,
                    event if new_page(&event) => *changed = true,
                    Event::Reply { id: reply, result } if reply == id => return result.ok(),
                    _ => {}
                }
            }
            let now = Instant::now();
            if now >= due {
                return None;
            }
            let _woken = woken.recv_timeout(due - now);
        }
    }

    impl Away {
        /// One look: whether the app runs, where the feed is, and, with it not running, what is
        /// new; what's been read comes back off the screen either way.
        fn look(&mut self, client: &mut Client, woken: &mpsc::Receiver<()>) {
            // The system's answer, read again each look: it may have been changed since the last.
            inbox_mac::refresh_permission();
            let permission = if self.log.on() { inbox_mac::Permission::Allowed } else { inbox_mac::permission() };
            // The app holds this socket for as long as it runs; its side reads nothing of a
            // connect, so nothing is sent.
            let running = UnixStream::connect(instance::socket_path(&self.profile)).is_ok();
            // The app's choices, read fresh: Settings may have changed since the last look.
            let prefs = rune::prefs::Prefs::open(crate::app::APP_ID).get::<Prefs>("mac").unwrap_or_default();
            let metrics = std::env::var_os("INBOX_METRICS").is_some();
            // The feed is asked first: the page is only needed for what it brings, and to take
            // back. Before the feed is known, one item is enough to learn where it goes on from.
            let feed = match self.last {
                Some(after) => Command::NewMail { after, limit: FEED, for_notification: true },
                None => Command::NewMail { after: 0, limit: 1, for_notification: false },
            };
            let feed = match ask(client, woken, feed, &mut self.changed) {
                Some(Answer::Arrivals(a)) => Some((a.items, a.last)),
                _ => None,
            };
            let primed = self.last.is_some();
            let fresh = feed.as_ref().is_some_and(|(arrivals, _)| primed && !arrivals.is_empty());
            // The newest page of All Inboxes, as the app asks it: each conversation's bundle,
            // unread state, and sign-in facts, for which mail notifies and what's been read since.
            // A look with nothing posted and nothing new asks only the feed.
            let page = if !self.posted.is_empty() || fresh {
                let query = ViewQuery { route: Route { scope: MailScope::Inboxes, all: true, ..Route::default() }, limit: PAGE, passive: true, ..ViewQuery::new(PresetId::Column) };
                match ask(client, woken, Command::View(query), &mut self.changed) {
                    Some(Answer::View(view)) => {
                        let now_ms = if view.clock.now_ms > 0 { view.clock.now_ms } else { wall_now_ms() };
                        let mut page: HashMap<Key, PageRow> = HashMap::new();
                        for row in &view.rows {
                            if let Row::Thread(t) | Row::Member { row: t, .. } = row {
                                page.insert(t.key.clone(), PageRow::from_summary(t));
                            }
                        }
                        Some((page, now_ms))
                    }
                    // With no page there is nothing to go by: nothing is taken back or posted,
                    // and the feed's place stands, so the next look asks for the same arrivals.
                    _ => return,
                }
            } else {
                None
            };
            // Read, archived or moved on: its notification goes. The summary stays until the
            // person dismisses it.
            if let Some((page, _)) = &page {
                let gone: Vec<Key> = self.posted.keys().filter(|k| !page.get(*k).is_some_and(|row| row.unread)).cloned().collect();
                let ids: Vec<String> = gone.iter().filter_map(|k| self.posted.remove(k)).collect();
                if !ids.is_empty() {
                    if self.log.on() {
                        self.log.write(serde_json::json!({ "op": "remove", "ids": ids }));
                    } else {
                        inbox_mac::notify::remove(&ids.iter().map(String::as_str).collect::<Vec<_>>());
                    }
                    if metrics {
                        eprintln!("inbox: away: notifications taken back: {}", ids.join(", "));
                    }
                }
            }
            let Some((arrivals, last)) = feed else { return };
            if !primed {
                self.last = Some(last);
                if metrics {
                    eprintln!("inbox: away: watching new mail from arrival {last} (permission {permission:?})");
                }
                return;
            }
            if arrivals.is_empty() {
                self.last = Some(last);
                if let Some((page, _)) = page {
                    self.seen = page;
                }
                return;
            }
            // The page is read for every look that has arrivals: without it nothing is decided,
            // and the feed's place stands so the next look asks the same arrivals again.
            let Some((page, now_ms)) = page else { return };
            self.last = Some(last);
            // While the app runs it notifies; the service only learns where the feed is and takes
            // back what's been read. Nor does it post with notifications off, unasked for, or not
            // allowed: the app's own asking is the only question the system gets. `logged` is the
            // test log's word for it, `why` the one INBOX_METRICS prints.
            let (why, logged) = if running {
                ("the app runs", "app running")
            } else if prefs.notify == Notify::Off && !arrivals.iter().any(|a| a.watched) {
                ("notifications off", "off")
            } else if !prefs.asked {
                ("notifications not asked for yet", "not asked")
            } else if permission != inbox_mac::Permission::Allowed {
                ("notifications not allowed", "not allowed")
            } else {
                ("", "")
            };
            if !why.is_empty() {
                self.log.write(serde_json::json!({ "op": "skip", "why": logged }));
                if metrics {
                    eprintln!("inbox: away: {} new arrivals: {why}", arrivals.len());
                }
                self.seen = page;
                return;
            }
            // Whose mail it is, and which account it came to: the accounts the engine has.
            let accounts = match ask(client, woken, Command::Directory, &mut self.changed) {
                Some(Answer::Directory(directory)) => Some(directory.accounts),
                _ => None,
            };
            let Some(accounts) = accounts else {
                if metrics {
                    eprintln!("inbox: away: the accounts could not be read: nothing posted");
                }
                self.seen = page;
                return;
            };
            // One per conversation, its newest arrival; the page's bundle where it has the
            // conversation (the seen page for one that dropped off since).
            let mut newest: HashMap<Key, Arrival> = HashMap::new();
            for a in arrivals {
                if newest.get(&a.key).is_none_or(|b| a.arrived_ms >= b.arrived_ms) {
                    newest.insert(a.key.clone(), a);
                }
            }
            let notify = prefs.notify;
            let mut posts = Vec::new();
            for (key, a) in newest {
                let own = accounts.iter().find(|acc| acc.info.id == key.account).is_some_and(|acc| acc.info.kind != "synthetic");
                let row = page.get(&key).or_else(|| self.seen.get(&key));
                let category = row.map_or("", |r| r.category.as_str());
                // Read here already (the page says so): nothing to tell.
                let unread = page.get(&key).is_none_or(|r| r.unread);
                let signin = extract_signin_notice(&a, row, now_ms);
                let wanted = should_notify_arrival(notify, category, a.watched, signin.is_some());
                if metrics && own && unread {
                    let why = if !wanted { "its kind doesn't notify" } else { "notifies" };
                    eprintln!("inbox: away: new mail in {}:{} ({category}): {why}", key.account, key.id);
                }
                if !(own && unread && wanted) {
                    continue;
                }
                let id = format!("inbox:{}:{}", key.account, key.id);
                let sender = if a.from.trim().is_empty() { a.address.clone().unwrap_or_default() } else { a.from.clone() };
                let subject = crate::words::subject(&a.subject);
                // With two accounts or more, which one it came to, under the subject.
                let own_count = accounts.iter().filter(|x| x.info.kind != "synthetic").count();
                let body = match accounts.iter().find(|x| x.info.id == key.account) {
                    Some(x) if own_count > 1 => format!("{subject}\n{}", x.info.name),
                    _ => subject,
                };
                posts.push((key, a.arrived_ms, id, sender, body, signin));
            }
            // Newest first; past a few, one summary says how many more.
            posts.sort_by_key(|(_, at, _, _, _, _)| std::cmp::Reverse(*at));
            let more = posts.len().saturating_sub(AT_ONCE);
            posts.truncate(AT_ONCE);
            let mut out: Vec<(Option<Key>, String, String, String, Option<SignInNotice>)> =
                posts.into_iter().map(|(key, _, id, title, body, signin)| (Some(key), id, title, body, signin)).collect();
            if more > 0 {
                let words = if more == 1 { "1 more new conversation".to_owned() } else { format!("{more} more new conversations") };
                out.push((None, SUMMARY.to_owned(), "Aplos Mail".to_owned(), words, None));
            }
            for (key, id, title, body, signin) in out {
                let posted = if self.log.on() {
                    self.log.write(serde_json::json!({ "op": "post", "id": id, "title": title, "body": body, "app": false }));
                    true
                } else {
                    let n = match (&key, &signin) {
                        (Some(key), Some(SignInNotice::Code { code, shown })) => inbox_mac::notify::Notification::new(id.clone(), title.clone())
                            .subtitle(format!("Sign-in code: {shown}"))
                            .body(body.clone())
                            .category(inbox_mac::notify::CATEGORY_SIGNIN_CODE_ONLY)
                            .info(inbox_mac::notify::INFO_SIGNIN_CODE, code.clone())
                            .info(inbox_mac::notify::INFO_ACCOUNT, key.account.clone())
                            .info(inbox_mac::notify::INFO_THREAD, key.id.clone()),
                        (Some(key), Some(SignInNotice::Link { url })) => inbox_mac::notify::Notification::new(id.clone(), title.clone())
                            .subtitle("Sign-in link")
                            .body(body.clone())
                            .category(inbox_mac::notify::CATEGORY_SIGNIN_LINK_ONLY)
                            .info(inbox_mac::notify::INFO_SIGNIN_LINK, url.clone())
                            .info(inbox_mac::notify::INFO_ACCOUNT, key.account.clone())
                            .info(inbox_mac::notify::INFO_THREAD, key.id.clone()),
                        // Ordinary mail: no buttons while the app is closed; a click opens the app
                        // at the conversation, where its own handler knows what to do.
                        (Some(key), None) => inbox_mac::notify::Notification::new(id.clone(), title.clone())
                            .body(body.clone())
                            .info(inbox_mac::notify::INFO_ACCOUNT, key.account.clone())
                            .info(inbox_mac::notify::INFO_THREAD, key.id.clone()),
                        (None, _) => inbox_mac::notify::Notification::new(id.clone(), title.clone()).body(body),
                    };
                    inbox_mac::notify::post(&n)
                };
                if metrics {
                    // Ids only: never a sender or subject in a log.
                    eprintln!("inbox: away: notification {id} {}", if posted { "posted" } else { "not posted (no notifications here)" });
                }
                // The summary stays until the person dismisses it; a conversation's goes once it's
                // read.
                if posted && let Some(key) = key {
                    self.posted.insert(key, id);
                }
            }
            self.seen = page;
        }
    }

    /// A test build's record of what it would have posted (`INBOX_TEST_NOTIFY_LOG`): one JSON line
    /// per action, since a service under test has no one to show a notification.
    struct Log {
        path: Option<PathBuf>,
    }

    impl Log {
        fn open() -> Log {
            Log { path: inbox_api::lab_var_os!("INBOX_TEST_NOTIFY_LOG").map(PathBuf::from) }
        }

        fn on(&self) -> bool {
            self.path.is_some()
        }

        /// Appends one line; a file that can't be written is quietly passed over.
        fn write(&self, line: serde_json::Value) {
            use std::io::Write as _;
            let Some(path) = &self.path else { return };
            let Ok(text) = serde_json::to_string(&line) else { return };
            let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) else { return };
            let _written = writeln!(file, "{text}");
        }
    }
}
