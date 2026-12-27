//! Aplos AI engine: OS keychain secrets, multi-provider LLM HTTP drivers, deterministic
//! pre-extractor, anti-hallucination & security verifiers, offline heuristic classifier,
//! single-pass batched triage prompts, and streaming AI chat backend.

pub mod apple;
mod ask_action;
pub mod asks;
pub mod chat_engine;
pub(crate) mod clean;
pub mod glance;
pub(crate) mod owed;
pub mod heuristic;
pub mod kind_memory;
pub mod preextract;
pub mod provider;
pub mod reply_drafts;
pub mod row_line;
pub mod secrets;
pub mod triage_prompt;
pub mod verify;

#[cfg(test)]
#[allow(clippy::expect_used)]
mod switch_tests;

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use crate::{Engine, Options};
    use inbox_api::{
        AiChatEvent, AiChatMessageStatus, AiChatRequest, AiChatScope, AiConfigPatch, AiProviderId,
        Answer, Command, Event, Key, KeySource,
    };
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use zeroize::Zeroizing;

    struct TempEngineProfile(PathBuf);
    impl TempEngineProfile {
        fn new(name: &str) -> Self {
            // Counted: a Mac's clock can give two threads the same number.
            static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!(
                "aplos-ai-engine-{name}-{}-{stamp}-{n}",
                std::process::id()
            )))
        }
    }
    impl Drop for TempEngineProfile {
        fn drop(&mut self) {
            let _removed = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn engine_ai_key_config_draft_retriage_and_demo_chat_round_trip() {
        let prof = TempEngineProfile::new("roundtrip");
        {
            let mut st = inbox_store::Store::create(&prof.0, None, true).expect("create store");
            st.init_credentials().expect("creds");
            st.init_google().expect("google");
            st.init_outbox().expect("outbox");
            st.init_submissions().expect("submissions");
            st.init_attachments().expect("attachments");
            st.init_search().expect("search");
            st.enable_projection(0).expect("projection");

            let disc = inbox_source::Discovery {
                account: "acct1".into(),
                name: "Personal".into(),
                source_kind: "synthetic".into(),
                identity: inbox_source::Actor {
                    name: "Jordan Ellis".into(),
                    endpoint: Some("jordan@fieldnote.example".into()),
                },
                mark_hue: 0.5,
                filing: inbox_source::Filing::Labels,
                capabilities: vec![(inbox_source::Feature::Archive, inbox_source::Support::Native)],
                stream: "main".into(),
                collections: vec![
                    inbox_source::Collection {
                        key: "acct1:inbox".into(),
                        name: "Inbox".into(),
                        role: inbox_source::Role::Inbox,
                    },
                    inbox_source::Collection {
                        key: "acct1:all".into(),
                        name: "All Mail".into(),
                        role: inbox_source::Role::All,
                    },
                ],
                label_colors: vec![],
            };
            st.register(&disc).expect("register");
            let now = inbox_api::LocalClock::now().now_ms;
            let body = "Hi Jordan, can we confirm Invoice #7742 for $195.00 due Dec 28?";
            let page = inbox_source::ChangePage {
                changes: vec![
                    inbox_source::Change::Conversation(inbox_source::Conversation {
                        key: "c1".into(),
                        title: "Invoice #7742".into(),
                        last_ms: now - 30_000,
                        category: "People".into(),
                        team: false,
                    }),
                    inbox_source::Change::Entry(inbox_source::Entry {
                        size_estimate: None,
                        key: "e1".into(),
                        conversation: "c1".into(),
                        author: inbox_source::Actor {
                            name: "Maya Lin".into(),
                            endpoint: Some("maya@acme.com".into()),
                        },
                        to: vec![inbox_source::Actor {
                            name: "Jordan Ellis".into(),
                            endpoint: Some("jordan@fieldnote.example".into()),
                        }],
                        cc: vec![],
                        date_ms: now - 30_000,
                        preview: body.into(),
                        unread: true,
                        starred: false,
                        collections: vec!["acct1:inbox".into(), "acct1:all".into()],
                        parts: vec![inbox_source::Part {
                            charset: Some("utf-8".into()),
                            cid: None,
                            key: "p1".into(),
                            media_type: "text/plain".into(),
                            filename: None,
                            bytes: body.len() as u64,
                            size_estimated: false,
                            downloadable: true,
                        }],
                        quoted: None,
                        invite: None,
                    }),
                ],
                end: inbox_source::PageEnd::Complete("1".into()),
            };
            st.ingest("acct1", "main", page).expect("ingest");
            st.cache_message_parts(
                "acct1",
                "e1",
                Some(vec![inbox_source::Part {
                    charset: Some("utf-8".into()),
                    cid: None,
                    key: "p1".into(),
                    media_type: "text/plain".into(),
                    filename: None,
                    bytes: body.len() as u64,
                    size_estimated: false,
                    downloadable: true,
                }]),
                vec![("p1".into(), body.as_bytes().to_vec(), Some(body.to_owned()))],
                None,
                false,
            )
            .expect("cache");
            while st.search_backlog().unwrap_or(0) > 0 {
                st.index_some().expect("index");
            }
            st.checkpoint().expect("checkpoint");
        }

        let mut opts = Options::new(prof.0.clone());
        opts.fixture = true;
        opts.automatic_sync = false;
        opts.demo = false;
        opts.prefetch = false;
        opts.network_path = inbox_api::NetworkPath::Offline;

        let mut engine = Engine::start(opts, || {}).expect("engine start");
        let ready_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(Instant::now() < ready_deadline, "startup timed out");
            match engine.try_event() {
                Some(Event::Ready) => break,
                Some(Event::StartupFailed(f)) => panic!("startup failed: {f:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }

        let ask = |e: &mut Engine, cmd: Command| -> Answer {
            let id = e.submit(cmd).expect("submit");
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                assert!(Instant::now() < deadline, "command timed out");
                match e.try_event() {
                    Some(Event::Reply { id: rid, result }) if rid == id => {
                        return result.expect("ok");
                    }
                    Some(_) => {}
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        };

        // 1. Keychain set -> KeySource::Keychain -> clear -> KeySource::None (in fixture mode).
        let Answer::AiConfig(cfg1) = ask(
            &mut engine,
            Command::AiKeySet {
                provider: AiProviderId::Gemini,
                key: Zeroizing::new("AIza-fixture-key-123".into()),
            },
        ) else {
            panic!("expected AiConfig");
        };
        assert_eq!(cfg1.key_source, KeySource::Keychain);

        let Answer::AiConfig(cfg2) = ask(
            &mut engine,
            Command::AiKeyClear {
                provider: AiProviderId::Gemini,
            },
        ) else {
            panic!("expected AiConfig");
        };
        assert_ne!(cfg2.key_source, KeySource::Keychain);

        // Switch provider to Anthropic without key (so Demo fallback triggers cleanly even if GEMINI_API_KEY exists in env).
        let _ = ask(
            &mut engine,
            Command::AiConfigSet(AiConfigPatch {
                provider: Some(AiProviderId::Gemini),
                custom_base_url: Some("http://127.0.0.1:1".into()),
                ..AiConfigPatch::default()
            }),
        );
        let _ = ask(
            &mut engine,
            Command::AiConfigSet(AiConfigPatch {
                clear_custom_base_url: true,
                ..AiConfigPatch::default()
            }),
        );

        // 2. Off-actor smart reply draft (uses demo fallback when offline/no key).
        let _ = ask(
            &mut engine,
            Command::AiConfigSet(AiConfigPatch {
                provider: Some(AiProviderId::OpenRouter),
                ..AiConfigPatch::default()
            }),
        );
        let Answer::AiDraft(draft) = ask(
            &mut engine,
            Command::AiDraftReply {
                thread_key: Key::new("acct1", "c1"),
                instruction: Some("Yes, confirmed for Dec 28".into()),
                tone: Some("brief".into()),
            },
        ) else {
            panic!("expected AiDraft");
        };
        assert!(draft.problem.is_none());
        assert!(!draft.text.trim().is_empty());

        // 3. TriageRetriage + TriageStatus runs off-actor heuristic cleanly.
        let _ = ask(
            &mut engine,
            Command::TriageRetriage {
                thread_keys: vec![Key::new("acct1", "c1")],
                force: true,
            },
        );
        let status_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let Answer::TriageStatus(st) = ask(&mut engine, Command::TriageStatus) else {
                panic!("expected TriageStatus");
            };
            if st.completed_count >= 1 && !st.active {
                break;
            }
            assert!(Instant::now() < status_deadline, "triage did not settle: {st:?}");
            std::thread::sleep(Duration::from_millis(20));
        }

        // 4. Streaming Demo AI Chat via Engine: AiChatSend -> AiChatStarted -> Token/Citation/Done -> persisted!
        let req_id = engine
            .submit(Command::AiChatSend(AiChatRequest {
                session_id: None,
                text: "What is invoice 7742?".into(),
                scope: AiChatScope::AllMail,
            }))
            .expect("submit chat");
        let mut started = None;
        let mut saw_token = false;
        let mut saw_citation = false;
        let mut saw_done = false;
        let chat_deadline = Instant::now() + Duration::from_secs(15);
        while !saw_done {
            assert!(Instant::now() < chat_deadline, "chat stream timed out");
            match engine.try_event() {
                Some(Event::Reply { id, result }) if id == req_id => {
                    let Answer::AiChatStarted(s) = result.expect("chat started") else {
                        panic!("expected AiChatStarted");
                    };
                    started = Some(s);
                }
                Some(Event::AiChat { event, .. }) => match event {
                    AiChatEvent::Token { .. } => saw_token = true,
                    AiChatEvent::Citation { .. } => saw_citation = true,
                    AiChatEvent::Done { .. } => saw_done = true,
                    AiChatEvent::Error { message, .. } => panic!("unexpected chat error: {message}"),
                    _ => {}
                },
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        let started = started.expect("started");
        assert!(saw_token);
        assert!(saw_citation);

        // Wait briefly for Push::ChatSettle to persist the final Done message.
        let settle_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let Answer::AiChatMessages(msgs) = ask(
                &mut engine,
                Command::AiChatLoad {
                    session_id: started.session_id.clone(),
                },
            ) else {
                panic!("expected AiChatMessages");
            };
            if msgs
                .iter()
                .any(|m| m.status == AiChatMessageStatus::Done && !m.citations.is_empty())
            {
                break;
            }
            assert!(Instant::now() < settle_deadline, "chat settlement not persisted");
            std::thread::sleep(Duration::from_millis(20));
        }

        let Answer::AiChatSessions(sessions) = ask(&mut engine, Command::AiChatSessions) else {
            panic!("expected AiChatSessions");
        };
        assert_eq!(sessions.len(), 1);
        let _ = ask(
            &mut engine,
            Command::AiChatDelete {
                session_id: started.session_id,
            },
        );
    }

    #[test]
    fn triage_run_inbox_demo_catchup_retriage_all_preserves_overrides() {
        use inbox_api::{HomeSection, SidebarBucket, TriageFeedback, TriageRunMode};

        let prof = TempEngineProfile::new("demo-run-inbox");
        {
            let mut st = inbox_store::Store::create(&prof.0, None, true).expect("create store");
            st.init_credentials().expect("creds");
            st.init_google().expect("google");
            st.init_outbox().expect("outbox");
            st.init_submissions().expect("submissions");
            st.init_attachments().expect("attachments");
            st.init_search().expect("search");
            st.enable_projection(0).expect("projection");

            let disc = inbox_source::Discovery {
                account: "demo1".into(),
                name: "Demo".into(),
                source_kind: "synthetic".into(),
                identity: inbox_source::Actor {
                    name: "Jordan Ellis".into(),
                    endpoint: Some("jordan@fieldnote.example".into()),
                },
                mark_hue: 0.5,
                filing: inbox_source::Filing::Labels,
                capabilities: vec![(inbox_source::Feature::Archive, inbox_source::Support::Native)],
                stream: "main".into(),
                collections: vec![
                    inbox_source::Collection {
                        key: "demo1:inbox".into(),
                        name: "Inbox".into(),
                        role: inbox_source::Role::Inbox,
                    },
                    inbox_source::Collection {
                        key: "demo1:all".into(),
                        name: "All Mail".into(),
                        role: inbox_source::Role::All,
                    },
                ],
                label_colors: vec![],
            };
            st.register(&disc).expect("register");
            let now = inbox_api::LocalClock::now().now_ms;
            for (conv, entry, subj) in [
                ("c1", "e1", "Q4 launch review"),
                ("c2", "e2", "Order receipt #9012"),
            ] {
                let page = inbox_source::ChangePage {
                    changes: vec![
                        inbox_source::Change::Conversation(inbox_source::Conversation {
                            key: conv.into(),
                            title: subj.into(),
                            last_ms: now - 10_000,
                            category: "People".into(),
                            team: false,
                        }),
                        inbox_source::Change::Entry(inbox_source::Entry {
                            size_estimate: None,
                            key: entry.into(),
                            conversation: conv.into(),
                            author: inbox_source::Actor {
                                name: "Maya".into(),
                                endpoint: Some("maya@acme.com".into()),
                            },
                            to: vec![],
                            cc: vec![],
                            date_ms: now - 10_000,
                            preview: subj.into(),
                            unread: true,
                            starred: false,
                            collections: vec!["demo1:inbox".into(), "demo1:all".into()],
                            parts: vec![],
                            quoted: None,
                            invite: None,
                        }),
                    ],
                    end: inbox_source::PageEnd::Complete("1".into()),
                };
                st.ingest("demo1", "main", page).expect("ingest");
            }
            st.checkpoint().expect("checkpoint");
        }

        let mut opts = Options::new(prof.0.clone());
        opts.fixture = true;
        opts.automatic_sync = false;
        opts.demo = false;
        opts.prefetch = false;
        opts.network_path = inbox_api::NetworkPath::Offline;

        let mut engine = Engine::start(opts, || {}).expect("engine start");
        let ready_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(Instant::now() < ready_deadline);
            match engine.try_event() {
                Some(Event::Ready) => break,
                Some(Event::StartupFailed(f)) => panic!("startup failed: {f:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }

        let ask = |e: &mut Engine, cmd: Command| -> Answer {
            let id = e.submit(cmd).expect("submit");
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                assert!(Instant::now() < deadline, "command timed out");
                match e.try_event() {
                    Some(Event::Reply { id: rid, result }) if rid == id => {
                        return result.expect("ok");
                    }
                    Some(_) => {}
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        };

        // 1. First CatchUp triages both untriaged synthetic threads in demo mode.
        let Answer::TriageRun(r1) = ask(
            &mut engine,
            Command::TriageRunInbox {
                mode: TriageRunMode::CatchUp,
                scope: None,
            },
        ) else {
            panic!("expected TriageRun");
        };
        assert!(r1.demo);
        assert!(!r1.already_running);
        assert_eq!(r1.enqueued, 2);
        assert_eq!(r1.skipped, 0);
        assert!(r1.summary.as_deref().is_some_and(|s| s.contains("Caught up 2 threads")));

        // 2. Second CatchUp skips both already-triaged threads.
        let Answer::TriageRun(r2) = ask(
            &mut engine,
            Command::TriageRunInbox {
                mode: TriageRunMode::CatchUp,
                scope: None,
            },
        ) else {
            panic!("expected TriageRun");
        };
        assert!(r2.demo);
        assert_eq!(r2.enqueued, 0);
        assert_eq!(r2.skipped, 2);
        assert!(r2.summary.as_deref().is_some_and(|s| s.contains("already triaged")));

        // 3. Apply a user override on c1, then RetriageAll — override must be preserved!
        let _ = ask(
            &mut engine,
            Command::TriageFeedback(TriageFeedback {
                thread_key: Key::new("demo1", "c1"),
                bucket: Some(SidebarBucket::Home),
                section: Some(HomeSection::WaitingOn),
                treatment: None,
                remember_sender: false,
            }),
        );
        let Answer::TriageRun(r3) = ask(
            &mut engine,
            Command::TriageRunInbox {
                mode: TriageRunMode::RetriageAll,
                scope: None,
            },
        ) else {
            panic!("expected TriageRun");
        };
        assert!(r3.demo);
        assert_eq!(r3.enqueued, 2);
        assert!(r3.summary.as_deref().is_some_and(|s| s.contains("Re-triaged 2 threads")));

        let Answer::TriageStatus(st) = ask(&mut engine, Command::TriageStatus) else {
            panic!("expected TriageStatus");
        };
        assert_eq!(st.total_count, 2);
        assert_eq!(st.triaged_count, 2);
        assert_eq!(st.untriaged_count, 0);
        assert!(st.last_run_summary.is_some());

        // Verify user override survived RetriageAll.
        let Answer::Reader(page) = ask(
            &mut engine,
            Command::Reader {
                key: Key::new("demo1", "c1"),
                after: None,
            },
        ) else {
            panic!("expected Reader");
        };
        let triage = page.triage.expect("triage present");
        assert_eq!(triage.row.section, Some(HomeSection::WaitingOn));
        assert_eq!(triage.row.decided_by, inbox_api::DecidedBy::User);

        // The directory counts Needs you as the inbox's own list does, so the number beside Inbox
        // is the same from any folder: with it empty, and with one conversation moved in.
        for section in [HomeSection::Updates, HomeSection::NeedsYou] {
            for id in ["c1", "c2"] {
                let to = if id == "c1" { section } else { HomeSection::Updates };
                let _ = ask(
                    &mut engine,
                    Command::TriageFeedback(TriageFeedback {
                        thread_key: Key::new("demo1", id),
                        bucket: Some(SidebarBucket::Home),
                        section: Some(to),
                        treatment: None,
                        remember_sender: false,
                    }),
                );
            }
            let Answer::View(list) = ask(&mut engine, Command::View(inbox_api::ViewQuery::new(inbox_api::PresetId::Splits))) else {
                panic!("expected View");
            };
            let Answer::Directory(dir) = ask(&mut engine, Command::Directory) else {
                panic!("expected Directory");
            };
            let listed = &list.sections.iter().find(|s| s.id == "needs_you").expect("a Needs you section").count;
            let told = &dir.needs_you.iter().find(|(id, _)| id == "@inboxes").expect("every inbox's count").1;
            assert_eq!(told, listed);
            assert_eq!(told.total, usize::from(section == HomeSection::NeedsYou));
        }
    }

    #[test]
    fn live_triage_single_flight_coalescing_and_model_cache_lifecycle() {
        use inbox_api::{AiModelsSource, TriageRunMode};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        // Spin up a lightweight loopback mock HTTP server serving both Ollama `/api/tags` and
        // `/v1/chat/completions` (with a slight delay on chat completions so single-flight is exercised).
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let tag_hits = Arc::new(AtomicUsize::new(0));
        let tag_hits_srv = tag_hits.clone();
        let chat_hits = Arc::new(AtomicUsize::new(0));
        let chat_hits_srv = chat_hits.clone();
        let stop_srv = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_srv_bg = stop_srv.clone();
        listener.set_nonblocking(true).expect("nonblocking");
        let srv_thread = std::thread::spawn(move || {
            while !stop_srv_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let _ = sock.set_nonblocking(false);
                        // All of the request first: closing with some of it unread drops the
                        // connection, and the app rightly puts a failed request off for longer
                        // than this test waits.
                        let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
                        let mut req = Vec::new();
                        let mut buf = [0u8; 8192];
                        loop {
                            let n = sock.read(&mut buf).unwrap_or(0);
                            req.extend_from_slice(&buf[..n]);
                            let head = req.windows(4).position(|w| w == b"\r\n\r\n");
                            let whole = head.is_some_and(|end| {
                                let length = String::from_utf8_lossy(&req[..end])
                                    .lines()
                                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                                    .unwrap_or(0);
                                req.len() >= end + 4 + length
                            });
                            if n == 0 || whole {
                                break;
                            }
                        }
                        let req = String::from_utf8_lossy(&req);
                        let first = req.lines().next().unwrap_or("");
                        if first.contains("/api/tags") {
                            tag_hits_srv.fetch_add(1, Ordering::Relaxed);
                            let body = r#"{"models":[{"name":"llama3.2:latest","modified_at":"2025-11-10T00:00:00Z"}]}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = sock.write_all(resp.as_bytes());
                        } else {
                            // Slow completion response to test single-flight coalescing.
                            chat_hits_srv.fetch_add(1, Ordering::Relaxed);
                            std::thread::sleep(Duration::from_millis(350));
                            let body = r#"{"model":"llama3.2:latest","choices":[{"message":{"content":"{\"results\":[{\"id\":\"1\",\"job\":\"ask\",\"alt_job\":null,\"sure\":true,\"confidence\":0.92,\"waiting\":false,\"injection\":false,\"why\":\"Asks for confirmation\",\"short\":\"Confirm launch plan\",\"facts\":{},\"open_questions\":[],\"settled\":[],\"action\":null}]}"}}],"usage":{"prompt_tokens":50,"completion_tokens":20}}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = sock.write_all(resp.as_bytes());
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let prof = TempEngineProfile::new("live-single-flight");
        {
            let mut st = inbox_store::Store::create(&prof.0, None, true).expect("create store");
            st.init_credentials().expect("creds");
            st.init_google().expect("google");
            st.init_outbox().expect("outbox");
            st.init_submissions().expect("submissions");
            st.init_attachments().expect("attachments");
            st.init_search().expect("search");
            st.enable_projection(0).expect("projection");

            // Use a non-synthetic source_kind so live mode triggers (not demo shortcut).
            let disc = inbox_source::Discovery {
                account: "acct-live".into(),
                name: "Work".into(),
                source_kind: "imap".into(),
                identity: inbox_source::Actor {
                    name: "Jordan Ellis".into(),
                    endpoint: Some("jordan@work.example".into()),
                },
                mark_hue: 0.5,
                filing: inbox_source::Filing::Folders,
                capabilities: vec![(inbox_source::Feature::Archive, inbox_source::Support::Native)],
                stream: "main".into(),
                collections: vec![
                    inbox_source::Collection {
                        key: "acct-live:inbox".into(),
                        name: "Inbox".into(),
                        role: inbox_source::Role::Inbox,
                    },
                    inbox_source::Collection {
                        key: "acct-live:all".into(),
                        name: "All Mail".into(),
                        role: inbox_source::Role::All,
                    },
                ],
                label_colors: vec![],
            };
            st.register(&disc).expect("register");
            let now = inbox_api::LocalClock::now().now_ms;
            let body = "Could you review the launch checklist before Friday?";
            let page = inbox_source::ChangePage {
                changes: vec![
                    inbox_source::Change::Conversation(inbox_source::Conversation {
                        key: "c1".into(),
                        title: "Launch checklist".into(),
                        last_ms: now - 5_000,
                        category: "People".into(),
                        team: false,
                    }),
                    inbox_source::Change::Entry(inbox_source::Entry {
                        size_estimate: None,
                        key: "e1".into(),
                        conversation: "c1".into(),
                        author: inbox_source::Actor {
                            name: "Alex".into(),
                            endpoint: Some("alex@work.example".into()),
                        },
                        to: vec![],
                        cc: vec![],
                        date_ms: now - 5_000,
                        preview: body.into(),
                        unread: true,
                        starred: false,
                        collections: vec!["acct-live:inbox".into(), "acct-live:all".into()],
                        parts: vec![],
                        quoted: None,
                        invite: None,
                    }),
                ],
                end: inbox_source::PageEnd::Complete("1".into()),
            };
            st.ingest("acct-live", "main", page).expect("ingest");
            // A reachable provider, auto-triage left at its default (off), and a row queued for
            // merely being on screen, as `RowsInView` queues it.
            st.patch_ai_config(
                &AiConfigPatch {
                    provider: Some(AiProviderId::Ollama),
                    triage_model: Some("llama3.2:latest".into()),
                    custom_base_url: Some(format!("http://{addr}")),
                    ..AiConfigPatch::default()
                },
                now,
            )
            .expect("configure provider");
            st.enqueue_triage(&[("acct-live".into(), "c1".into())], 0, "visible", now)
                .expect("enqueue visible row");
            st.checkpoint().expect("checkpoint");
        }

        let mut opts = Options::new(prof.0.clone());
        opts.fixture = true;
        opts.automatic_sync = false;
        opts.demo = false;
        opts.prefetch = false;
        opts.network_path = inbox_api::NetworkPath::Unmetered;

        let mut engine = Engine::start(opts, || {}).expect("engine start");
        let ready_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(Instant::now() < ready_deadline);
            match engine.try_event() {
                Some(Event::Ready) => break,
                Some(Event::StartupFailed(f)) => panic!("startup failed: {f:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }

        let ask = |e: &mut Engine, cmd: Command| -> Answer {
            let id = e.submit(cmd).expect("submit");
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                assert!(Instant::now() < deadline, "command timed out");
                match e.try_event() {
                    Some(Event::Reply { id: rid, result }) if rid == id => {
                        return result.expect("ok");
                    }
                    Some(_) => {}
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        };

        // Configure Ollama pointing at our loopback mock server (auto_triage off first to control run).
        let _ = ask(
            &mut engine,
            Command::AiConfigSet(AiConfigPatch {
                provider: Some(AiProviderId::Ollama),
                triage_model: Some("llama3.2:latest".into()),
                custom_base_url: Some(format!("http://{addr}")),
                auto_triage: Some(false),
                ..AiConfigPatch::default()
            }),
        );

        // 1. Live AiFetchModels -> Live, second call -> Cached (zero extra HTTP hit),
        //    force_refresh -> Live (extra HTTP hit), base_url change invalidates cache.
        let Answer::AiModels(m1) = ask(
            &mut engine,
            Command::AiFetchModels {
                provider: AiProviderId::Ollama,
                force_refresh: false,
            },
        ) else {
            panic!("expected AiModels");
        };
        assert_eq!(m1.source, AiModelsSource::Live);
        assert_eq!(m1.models.len(), 1);
        assert_eq!(m1.models[0].id, "llama3.2:latest");
        assert_eq!(tag_hits.load(Ordering::Relaxed), 1);

        let Answer::AiModels(m2) = ask(
            &mut engine,
            Command::AiFetchModels {
                provider: AiProviderId::Ollama,
                force_refresh: false,
            },
        ) else {
            panic!("expected AiModels");
        };
        assert_eq!(m2.source, AiModelsSource::Cached);
        assert_eq!(tag_hits.load(Ordering::Relaxed), 1, "cache hit must not hit network");

        let Answer::AiModels(m3) = ask(
            &mut engine,
            Command::AiFetchModels {
                provider: AiProviderId::Ollama,
                force_refresh: true,
            },
        ) else {
            panic!("expected AiModels");
        };
        assert_eq!(m3.source, AiModelsSource::Live);
        assert_eq!(tag_hits.load(Ordering::Relaxed), 2);

        // AI is opt-in: with auto-triage off, a reachable provider gets nothing from a row merely
        // being on screen. The row is still sorted on this device.
        let settled = |engine: &mut Engine| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let Answer::TriageStatus(st) = ask(engine, Command::TriageStatus) else {
                    panic!("expected TriageStatus");
                };
                if !st.active && st.triaged_count == 1 && st.pending_count == 0 {
                    break;
                }
                assert!(Instant::now() < deadline, "triage did not settle: {st:?}");
                std::thread::sleep(Duration::from_millis(25));
            }
        };
        settled(&mut engine);
        assert_eq!(chat_hits.load(Ordering::Relaxed), 0, "no mail may leave before opting in");

        // Opting in covers the mail that was sorted on this device before.
        let auto = |on: bool| {
            Command::AiConfigSet(AiConfigPatch {
                auto_triage: Some(on),
                ..AiConfigPatch::default()
            })
        };
        let _ = ask(&mut engine, auto(true));
        settled(&mut engine);
        assert_eq!(chat_hits.load(Ordering::Relaxed), 1, "opting in must reach the provider");
        let _ = ask(&mut engine, auto(false));

        // 2. Live TriageRunInbox single-flight coalescing: first starts, immediate second coalesces!
        let Answer::TriageRun(run1) = ask(
            &mut engine,
            Command::TriageRunInbox {
                mode: TriageRunMode::RetriageAll,
                scope: None,
            },
        ) else {
            panic!("expected TriageRun");
        };
        assert!(!run1.demo);
        assert!(!run1.already_running);
        assert_eq!(run1.enqueued, 1);

        let Answer::TriageRun(run2) = ask(
            &mut engine,
            Command::TriageRunInbox {
                mode: TriageRunMode::RetriageAll,
                scope: None,
            },
        ) else {
            panic!("expected TriageRun");
        };
        assert!(run2.already_running, "duplicate RetriageAll must coalesce cleanly");
        assert_eq!(run2.enqueued, 0);

        // Wait for live triage to settle and verify enriched status.
        let settle_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let Answer::TriageStatus(st) = ask(&mut engine, Command::TriageStatus) else {
                panic!("expected TriageStatus");
            };
            if !st.active && st.triaged_count >= 1 && st.pending_count == 0 {
                assert!(st.last_run_summary.is_some());
                break;
            }
            assert!(Instant::now() < settle_deadline, "live triage did not settle: {st:?}");
            std::thread::sleep(Duration::from_millis(25));
        }

        stop_srv.store(true, Ordering::Relaxed);
        let _ = srv_thread.join();
    }

    #[test]
    fn pass3a_rules_recent_searches_compose_notes_scoped_disabled_accounts_and_waiting_clear() {
        use inbox_api::{
            DraftTone, HomeSection, RecentSearchItem, SidebarBucket, TriageCatchupScope,
            TriageFeedback, TriageRunMode,
        };

        let prof = TempEngineProfile::new("pass3a-e2e");
        let now = inbox_api::LocalClock::now().now_ms;
        let day_ms = 86_400_000i64;
        {
            let mut st = inbox_store::Store::create(&prof.0, None, true).expect("create store");
            st.init_credentials().expect("creds");
            st.init_google().expect("google");
            st.init_outbox().expect("outbox");
            st.init_submissions().expect("submissions");
            st.init_attachments().expect("attachments");
            st.init_search().expect("search");
            st.enable_projection(0).expect("projection");

            for (acct, name, addr) in [
                ("acct_a", "Work", "jordan@work.example"),
                ("acct_b", "Personal", "jordan@personal.example"),
            ] {
                let disc = inbox_source::Discovery {
                    account: acct.into(),
                    name: name.into(),
                    source_kind: "imap".into(),
                    identity: inbox_source::Actor {
                        name: "Jordan Ellis".into(),
                        endpoint: Some(addr.into()),
                    },
                    mark_hue: 0.5,
                    filing: inbox_source::Filing::Folders,
                    capabilities: vec![(
                        inbox_source::Feature::Archive,
                        inbox_source::Support::Native,
                    )],
                    stream: "main".into(),
                    collections: vec![
                        inbox_source::Collection {
                            key: format!("{acct}:inbox"),
                            name: "Inbox".into(),
                            role: inbox_source::Role::Inbox,
                        },
                        inbox_source::Collection {
                            key: format!("{acct}:all"),
                            name: "All Mail".into(),
                            role: inbox_source::Role::All,
                        },
                    ],
                    label_colors: vec![],
                };
                st.register(&disc).expect("register");
            }

            // Ingest 2 threads on acct_a: one recent (2d ago) and one archived/old (60d ago in All Mail only),
            // plus 1 recent thread on acct_b (which we will disable for AI triage).
            let ingest_one = |st: &mut inbox_store::Store,
                              acct: &str,
                              conv: &str,
                              entry: &str,
                              subj: &str,
                              from_name: &str,
                              from_addr: &str,
                              date_ms: i64,
                              in_inbox: bool| {
                let mut cols = vec![format!("{acct}:all")];
                if in_inbox {
                    cols.push(format!("{acct}:inbox"));
                }
                let page = inbox_source::ChangePage {
                    changes: vec![
                        inbox_source::Change::Conversation(inbox_source::Conversation {
                            key: conv.into(),
                            title: subj.into(),
                            last_ms: date_ms,
                            category: "People".into(),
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
                            to: vec![],
                            cc: vec![],
                            date_ms,
                            preview: subj.into(),
                            unread: true,
                            starred: false,
                            collections: cols,
                            parts: vec![],
                            quoted: None,
                            invite: None,
                        }),
                    ],
                    end: inbox_source::PageEnd::Complete("1".into()),
                };
                st.ingest(acct, "main", page).expect("ingest");
            };

            ingest_one(
                &mut st,
                "acct_a",
                "c_recent",
                "e_recent",
                "Can you confirm the Q4 timeline?",
                "Maya Lin",
                "maya@acme.com",
                now - 2 * day_ms,
                true,
            );
            ingest_one(
                &mut st,
                "acct_a",
                "c_old60",
                "e_old60",
                "October tax filing paperwork",
                "Pat Lee",
                "pat@cpa.example",
                now - 60 * day_ms,
                false,
            );
            ingest_one(
                &mut st,
                "acct_b",
                "c_disabled",
                "e_disabled",
                "Weekend plans",
                "Sam",
                "sam@friends.example",
                now - day_ms,
                true,
            );

            // Verify `clear_waiting_on_on_reply` transitions WaitingOn -> NeedsYou when a reply lands.
            let mut rec = inbox_store::triage::TriageRecord {
                account: "acct_a".into(),
                conversation: "c_recent".into(),
                job: inbox_api::AplosJob::Ask,
                bucket: SidebarBucket::Home,
                section: Some(HomeSection::WaitingOn),
                treatment: inbox_api::Treatment::Full,
                state: inbox_api::TriageState::Ready,
                decided_by: inbox_api::DecidedBy::Heuristic,
                confidence: 0.9,
                sure: true,
                short_summary: Some("Waiting for Maya".into()),
                awaiting_reply: true,
                waiting_overdue: true,
                ..Default::default()
            };
            rec.decided_from_entry = Some("e_recent".into());
            st.put_thread_triage(&rec, None, now).expect("seed waiting");
            assert!(
                st.clear_waiting_on_on_reply("acct_a", "c_recent", now + 1000)
                    .expect("clear waiting")
            );
            let (after, _) = st
                .triage_record("acct_a", "c_recent")
                .expect("read")
                .expect("exists");
            assert_eq!(after.section, Some(HomeSection::NeedsYou));
            assert!(!after.awaiting_reply);
            assert!(!after.waiting_overdue);
            assert_eq!(after.state, inbox_api::TriageState::Stale);

            // auto_triage off (the default), said outright: Engine::start sorts on this device only.
            st.patch_ai_config(
                &AiConfigPatch {
                    auto_triage: Some(false),
                    ..AiConfigPatch::default()
                },
                now,
            )
            .expect("disable auto_triage");

            st.checkpoint().expect("checkpoint");
        }

        let mut opts = Options::new(prof.0.clone());
        opts.fixture = true;
        opts.automatic_sync = false;
        opts.demo = false;
        opts.prefetch = false;
        opts.network_path = inbox_api::NetworkPath::Offline;

        let mut engine = Engine::start(opts, || {}).expect("engine start");
        let ready_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(Instant::now() < ready_deadline);
            match engine.try_event() {
                Some(Event::Ready) => break,
                Some(Event::StartupFailed(f)) => panic!("startup failed: {f:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }

        let ask = |e: &mut Engine, cmd: Command| -> Answer {
            let id = e.submit(cmd).expect("submit");
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                assert!(Instant::now() < deadline, "command timed out");
                match e.try_event() {
                    Some(Event::Reply { id: rid, result }) if rid == id => {
                        return result.expect("ok");
                    }
                    Some(_) => {}
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        };

        // 1. Disable `acct_b`, set personal_context, and verify TriageStatus.scope_counts excludes `acct_b`.
        let Answer::AiConfig(cfg) = ask(
            &mut engine,
            Command::AiConfigSet(AiConfigPatch {
                auto_triage: Some(false),
                personal_context: Some("Prioritize client billing and CPA emails.".into()),
                catchup_scope: Some(TriageCatchupScope::ActiveAnd14Days),
                set_account_enabled: Some(("acct_b".into(), false)),
                ..AiConfigPatch::default()
            }),
        ) else {
            panic!("expected AiConfig");
        };
        assert_eq!(cfg.personal_context, "Prioritize client billing and CPA emails.");
        assert_eq!(cfg.catchup_scope, TriageCatchupScope::ActiveAnd14Days);
        assert!(cfg.disabled_accounts.contains("acct_b"));

        let Answer::TriageStatus(st) = ask(&mut engine, Command::TriageStatus) else {
            panic!("expected TriageStatus");
        };
        // Only acct_a's 1 recent thread is in ActiveAnd14Days; acct_a's 60d thread is in Last90Days/Everything; acct_b is excluded!
        assert_eq!(st.scope_counts.active_14d, 1);
        assert_eq!(st.scope_counts.last_90d, 2);
        assert_eq!(st.scope_counts.everything, 2);
        assert_eq!(st.total_count, 1);

        // 2. Scoped TriageRunInbox with ActiveAnd14Days enqueues ONLY c_recent (not c_old60, not acct_b's c_disabled).
        // RetriageAll: with auto-triage off the start already sorted c_recent on this device.
        let Answer::TriageRun(run) = ask(
            &mut engine,
            Command::TriageRunInbox {
                mode: TriageRunMode::RetriageAll,
                scope: Some(TriageCatchupScope::ActiveAnd14Days),
            },
        ) else {
            panic!("expected TriageRun");
        };
        assert_eq!(run.enqueued, 1);

        // 3. Learned/user rules round-trip: save rule via TriageFeedback(remember_sender: true) -> TriageListRules -> TriageDeleteRule.
        let _ = ask(
            &mut engine,
            Command::TriageFeedback(TriageFeedback {
                thread_key: Key::new("acct_a", "c_recent"),
                bucket: Some(SidebarBucket::Home),
                section: Some(HomeSection::NeedsYou),
                treatment: None,
                remember_sender: true,
            }),
        );
        let Answer::TriageRules(rules) = ask(&mut engine, Command::TriageListRules) else {
            panic!("expected TriageRules");
        };
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].sender, "maya@acme.com");

        let _ = ask(
            &mut engine,
            Command::TriageDeleteRule {
                account: rules[0].account.clone(),
                sender: rules[0].sender.clone(),
                shape: rules[0].shape.clone(),
            },
        );
        let Answer::TriageRules(rules_after) = ask(&mut engine, Command::TriageListRules) else {
            panic!("expected TriageRules");
        };
        assert!(rules_after.is_empty());

        // 4. Recent searches round-trip.
        let item = RecentSearchItem {
            thread_key: Key::new("acct_a", "c_recent"),
            sender_name: "Maya Lin".into(),
            sender_address: Some("maya@acme.com".into()),
            subject: "Can you confirm the Q4 timeline?".into(),
            preview: "Timeline check".into(),
            touched_ms: now,
        };
        let _ = ask(&mut engine, Command::AiRecordRecentSearch(item.clone()));
        let Answer::AiRecentSearches(recent) = ask(&mut engine, Command::AiRecentSearches) else {
            panic!("expected AiRecentSearches");
        };
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].thread_key, item.thread_key);

        // 5. Inline AI compose from rough notes across Concise/Warm/Direct tones: offline, on a
        // real account, it says so and writes nothing (tests/stock_drafts.rs).
        for tone in [DraftTone::Concise, DraftTone::Warm, DraftTone::Direct] {
            let Answer::AiDraft(draft) = ask(
                &mut engine,
                Command::AiComposeFromNotes {
                    thread_key: Some(Key::new("acct_a", "c_recent")),
                    account: None,
                    notes: "- confirm Dec 22 ship date\n- budget capped at $4,800".into(),
                    tone,
                    subject: None,
                    recipient: Some("Maya Lin".into()),
                },
            ) else {
                panic!("expected AiDraft");
            };
            assert_eq!((draft.text.as_str(), draft.problem.as_deref()), ("", Some("offline")));
        }
    }
}
