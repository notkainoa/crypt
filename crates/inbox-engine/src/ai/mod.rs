//! Aplos AI engine: OS keychain secrets, multi-provider LLM HTTP drivers, deterministic
//! pre-extractor, anti-hallucination & security verifiers, offline heuristic classifier,
//! single-pass batched triage prompts, and streaming AI chat backend.

pub mod chat_engine;
pub mod extractors;
pub mod heuristic;
pub mod ics_rsvp;
pub mod kind_memory;
pub mod preextract;
pub mod provider;
pub mod reply_drafts;
pub mod secrets;
pub mod triage_prompt;
pub mod verify;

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
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!(
                "aplos-ai-engine-{name}-{}-{stamp}",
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
}
