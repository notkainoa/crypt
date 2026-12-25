//! Watch-point #2 & engine-level verification for `port/2-gmail-look`:
//! When `google_subset` loads AFTER `history.list` (instead of `google_known` before),
//! a local Star accepted in between must never be undone by an older `history.list` event
//! (protected by `echo::labels` / `label_due` and by epoch cancellation on the worker).
#![allow(clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use inbox_api::mail::MailAction;
use inbox_source as s;
use inbox_store::{GoogleAccount, Store};
use source_gmail::{Api, FullLoader, Gmail, STREAM, SubsetLoader, Vault, oauth};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

struct MemVault(String);
impl Vault for MemVault {
    fn load(&self) -> source_gmail::Result<zeroize::Zeroizing<String>> {
        Ok(zeroize::Zeroizing::new(self.0.clone()))
    }
    fn replace(&self, _token: &str) -> source_gmail::Result<()> {
        Ok(())
    }
}

struct TempProfile(PathBuf);
impl TempProfile {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "inbox-gmail-lazy-known-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}
impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn concurrent_local_star_while_history_in_flight_is_preserved_by_label_due() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        let profile = TempProfile::new("concurrent-star");
        let acct = "g1";
        let inbox_box = format!("{acct}:g:l:INBOX");
        let unread_box = format!("{acct}:g:l:UNREAD");
        let starred_box = format!("{acct}:g:l:STARRED");
        let all_box = format!("{acct}:g:all");
        let entry_key = format!("{acct}:g:m:m1");
        let thread_key = format!("{acct}:g:t:t1");

        // 1. Seed a real on-disk Store with a Gmail account (modify enabled) and 1 unread, unstarred mail.
        {
            let mut st = Store::create(&profile.0, None, true).expect("create");
            st.init_credentials().expect("credentials");
            st.init_google().expect("google");
            st.init_outbox().expect("outbox");
            st.init_submissions().expect("submissions");
            st.init_attachments().expect("attachments");
            st.init_search().expect("search");
            st.enable_projection(0).expect("projection");

            let d = s::Discovery {
                account: acct.into(),
                name: "Gmail".into(),
                source_kind: "google".into(),
                identity: s::Actor {
                    name: "Me".into(),
                    endpoint: Some("me@example.test".into()),
                },
                mark_hue: 220.0,
                filing: s::Filing::Labels,
                capabilities: vec![
                    (s::Feature::Threads, s::Support::Native),
                    (s::Feature::Parts, s::Support::Native),
                ],
                stream: STREAM.into(),
                collections: vec![
                    s::Collection { key: inbox_box.clone(), name: "INBOX".into(), role: s::Role::Inbox },
                    s::Collection { key: unread_box.clone(), name: "UNREAD".into(), role: s::Role::Custom },
                    s::Collection { key: starred_box.clone(), name: "STARRED".into(), role: s::Role::Flagged },
                    s::Collection { key: all_box.clone(), name: "All mail".into(), role: s::Role::All },
                ],
                label_colors: vec![],
            };
            let acc = GoogleAccount {
                modify: true,
                writes_enabled: true,
                id: acct.into(),
                name: "Gmail".into(),
                email: "me@example.test".into(),
                config: "built-in".into(),
                base: Some("http://127.0.0.1:1".into()),
                credential: "cred-1".into(),
                needs_auth: false,
                sign_in_reason: None,
                not_before: 0,
            };
            st.save_google(&acc, &d, None, &[], 1_700_000_000_000)
                .expect("save_google");
            st.ingest(
                acct,
                STREAM,
                s::ChangePage {
                    changes: vec![
                        s::Change::Conversation(s::Conversation {
                            key: thread_key.clone(),
                            title: "Contract".into(),
                            last_ms: 1_700_000_000_000,
                            category: "People".into(),
                            team: false,
                        }),
                        s::Change::Entry(s::Entry {
                            size_estimate: Some(512),
                            key: entry_key.clone(),
                            conversation: thread_key.clone(),
                            author: s::Actor {
                                name: "Alice".into(),
                                endpoint: Some("alice@example.test".into()),
                            },
                            to: vec![],
                            cc: vec![],
                            date_ms: 1_700_000_000_000,
                            preview: "Please review".into(),
                            unread: true,
                            starred: false,
                            collections: vec![inbox_box.clone(), unread_box.clone()],
                            parts: vec![],
                            quoted: None,
                            invite: None,
                        }),
                    ],
                    end: s::PageEnd::Complete("100".into()),
                },
            )
            .expect("ingest initial");
        }

        // 2. Start a loopback mock Google server that holds `history.list` in flight until released.
        //    Its answer comes from BEFORE the local Star: it says m1 was read on another device
        //    (UNREAD removed, labelIds = ["INBOX"] — NO STARRED).
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://127.0.0.1:{}", listener.local_addr().expect("addr").port());
        let entered_history = Arc::new(Notify::new());
        let release_history = Arc::new(Notify::new());
        let requests = Arc::new(StdMutex::new(Vec::<String>::new()));

        let eh = entered_history.clone();
        let rh = release_history.clone();
        let reqs = requests.clone();
        let server_task = tokio::spawn(async move {
            while let Ok((mut c, _)) = listener.accept().await {
                let eh = eh.clone();
                let rh = rh.clone();
                let reqs = reqs.clone();
                tokio::spawn(async move {
                    let mut seen = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let head_end = loop {
                            if let Some(pos) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos + 4;
                            }
                            match c.read(&mut buf).await {
                                Ok(n) if n > 0 => seen.extend_from_slice(&buf[..n]),
                                _ => return,
                            }
                        };
                        let head = String::from_utf8_lossy(&seen[..head_end]).into_owned();
                        let content_len = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        while seen.len() < head_end + content_len {
                            match c.read(&mut buf).await {
                                Ok(n) if n > 0 => seen.extend_from_slice(&buf[..n]),
                                _ => return,
                            }
                        }
                        seen.drain(..head_end + content_len);
                        let target = head.split(' ').nth(1).unwrap_or("");
                        let raw_path = target.split('?').next().unwrap_or("");
                        let path = raw_path
                            .strip_prefix("/gmail/v1/users/me/")
                            .unwrap_or(raw_path.trim_start_matches('/'))
                            .to_owned();
                        reqs.lock().unwrap().push(path.clone());
                        let body = match path.as_str() {
                            "oauth/token" => {
                                r#"{"access_token":"test-token","expires_in":3600,"token_type":"Bearer"}"#.to_owned()
                            }
                            "history" => {
                                eh.notify_one();
                                rh.notified().await;
                                r#"{"historyId":"105","history":[{"id":"105","labelsRemoved":[{"message":{"id":"m1","threadId":"t1","labelIds":["INBOX"]},"labelIds":["UNREAD"]}]}]}"#.to_owned()
                            }
                            other => panic!("unexpected path {other}"),
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        if c.write_all(resp.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });

        // 3. Build a lazy Gmail source wired to the real on-disk Store (exact same loaders as Remote::open_source).
        let cfg = oauth::ClientConfig::Stored(Arc::new(MemVault(
            oauth::client_text("test-client-id", "test-client-secret").to_string(),
        )));
        let vault: Arc<dyn Vault> = Arc::new(MemVault("test-refresh-token".into()));
        let api = Arc::new(Api::new(Some(&base), &cfg, None, Some(vault)).expect("api"));
        let subset_calls = Arc::new(AtomicUsize::new(0));
        let all_calls = Arc::new(AtomicUsize::new(0));

        let dir_sub = profile.0.clone();
        let sc = subset_calls.clone();
        let subset: SubsetLoader = Arc::new(move |ids: Vec<String>| {
            sc.fetch_add(1, Ordering::SeqCst);
            let dir = dir_sub.clone();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || Store::open(&dir, false)?.google_subset(acct, &ids))
                    .await
                    .map_err(|_| s::SourceError::Offline)?
                    .map_err(|_| s::SourceError::Protocol)
            })
        });
        let dir_all = profile.0.clone();
        let ac = all_calls.clone();
        let all: FullLoader = Arc::new(move || {
            ac.fetch_add(1, Ordering::SeqCst);
            let dir = dir_all.clone();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || Store::open(&dir, false)?.google_known(acct))
                    .await
                    .map_err(|_| s::SourceError::Offline)?
                    .map_err(|_| s::SourceError::Protocol)
            })
        });
        let gmail = Gmail::new_lazy(api, acct.into(), Some("me@example.test".into()), subset, all);

        // 4. Start the lazy history pull; wait until `history.list` is in flight at the server.
        let pull_fut = tokio::spawn(async move {
            s::Source::pull(
                &gmail,
                s::PullRequest {
                    stream: STREAM.into(),
                    progress: s::Progress {
                        checkpoint: Some("100".into()),
                        continuation: None,
                    },
                    page_size: 64,
                    new_only: false,
                },
            )
            .await
        });
        entered_history.notified().await;

        // 5. While `history.list` is in flight (BEFORE `google_subset` runs!), the person stars m1
        //    and Google accepts the write (recording `label_due` for STARRED and updating `entries`/`memberships`).
        {
            let mut st = Store::open(&profile.0, true).expect("open rw");
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64;
            let op = st
                .queue_mail(acct, &thread_key, std::slice::from_ref(&entry_key), &MailAction::Star(true), now)
                .expect("queue star")
                .expect("op");
            let _ = op;
            let job = st.next_write(acct, 0).expect("next_write").expect("job");
            assert!(st.claim(&job, &[], None).expect("claim"));
            st.finish_write(&job, "applied", None).expect("finish_write");
            assert!(st.any_label_due(acct).expect("label_due set"));
        }

        // 6. Release the older `history.list` answer (which does NOT have STARRED) and ingest its page.
        release_history.notify_one();
        let page = pull_fut.await.expect("join").expect("pull ok");
        assert_eq!(all_calls.load(Ordering::SeqCst), 0, "must not call google_known");
        assert_eq!(subset_calls.load(Ordering::SeqCst), 1, "must load only m1 via google_subset");
        assert!(matches!(page.end, s::PageEnd::Complete(ref h) if h == "105"));

        {
            let mut st = Store::open(&profile.0, true).expect("open rw 2");
            st.ingest(acct, STREAM, page).expect("ingest history page");
            let rows = st.google_subset(acct, std::slice::from_ref(&entry_key)).expect("read m1");
            assert_eq!(rows.len(), 1);
            assert!(!rows[0].unread, "remote UNREAD removal from history must still apply");
            assert!(rows[0].starred, "concurrent local Star must NOT be taken away by older history answer");
            assert!(
                rows[0].boxes.contains(&starred_box),
                "STARRED label membership must remain protected by label_due"
            );
            assert!(
                !rows[0].boxes.contains(&unread_box),
                "UNREAD label membership must be removed"
            );
        }

        server_task.abort();
    });
}
