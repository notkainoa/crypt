//! Gmail's own count of every label while a pass runs (labels.get, 1 unit each): asked for beside
//! the mail, never before it, so a mailbox with hundreds of labels shows its first mail as soon as
//! one with none.
use crate::http::{self, Api, Lane, Priority};
use crate::{Error, Labels, Result, mailbox, query, s, valid};
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::Deserialize;
use std::future::Future;
use std::time::{Duration, Instant};

const INBOX: &str = "INBOX";
/// How many counts are asked for at once: beside up to six reads of mail (Api::admit), and Gmail also
/// refuses too many requests at the same moment, which would hold up the mail as well.
const AT_ONCE: usize = 3;
/// The most labels counted.
const MOST: usize = 500;
/// So many times in a row nothing but refusals, and the labels left get no count: each time can hold up
/// the mail too. (A refusal isn't tried again before the next page, so a short burst takes several.)
const TRIES: usize = 6;

/// The first count of every label, as far as it got: a round that ends early leaves the rest to
/// the next one.
#[derive(Default)]
pub(crate) struct Counting {
    /// Labels without an answer yet, the Inbox first (None: not begun).
    left: Option<Vec<String>>,
    /// Answers not kept in the mailbox yet: (label, total, unread).
    got: Vec<(String, u64, u64)>,
    /// How often there were only refusals since the last answer.
    refused: usize,
}
impl Counting {
    fn done(&self) -> bool {
        self.got.is_empty() && self.left.as_ref().is_some_and(Vec::is_empty)
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Counts {
    #[serde(default)]
    threads_total: u64,
    #[serde(default)]
    threads_unread: u64,
}
async fn read(api: &Api, id: &str) -> Result<Counts> {
    api.get(&format!("labels/{id}"), &query(&[("fields", "threadsTotal,threadsUnread")]), 1, 4096).await
}
fn change(account: &str, id: &str, total: u64, unread: u64) -> s::Change {
    s::Change::ProviderCount { collection: mailbox(account, id), total, unread, conversations: true }
}

/// The Inbox's count again, at most once a minute while a pass runs. The first look only starts
/// the minute: every label is counted beside the pages then (count_labels), the Inbox first. Best
/// effort: a count that can't be read is left as it was.
pub(crate) async fn inbox_again(api: &Api, account: &str, out: &mut Vec<s::Change>) {
    let due = {
        let mut at = api.counted.lock().unwrap_or_else(|p| p.into_inner());
        let due = at.is_some_and(|t| t.elapsed() >= Duration::from_secs(60));
        if due || at.is_none() {
            *at = Some(Instant::now());
        }
        due
    };
    if due && let Ok(n) = read(api, INBOX).await {
        out.push(change(account, INBOX, n.threads_total, n.threads_unread));
    }
}

/// Whether labels are still to be counted for the pass this progress is in: from its first page
/// on, until each was asked for once (and nobody is at it now). New mail that takes several pages of
/// history is no such pass, nor is the end of a reconciling (Relist, then Sweep): the mail is here.
pub fn counts_due(api: &Api, p: &s::Progress) -> bool {
    if p.checkpoint.is_some() && p.continuation.as_deref().is_some_and(|v| matches!(serde_json::from_str(v), Ok(crate::Cursor::Sweep { .. }))) {
        return false;
    }
    let begun = api.counted.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    begun && p.continuation.is_some() && crate::inventory_pending(p) && api.counting.try_lock().is_ok_and(|c| !c.done())
}

/// The pass has ended, and the mailbox's own counts are true: what is left isn't counted any more, and
/// figures that were read but not kept are forgotten, or a later pass would take them for new. (Where
/// no count has begun, the first pass is still to come.)
pub async fn counts_over(api: &Api) {
    let mut counting = api.counting.lock().await;
    if counting.left.is_some() {
        *counting = Counting { left: Some(vec![]), ..Counting::default() };
    }
}

/// Every label's count, once, a few at a time and beside the mail (http::aside). `keep` stores
/// them: the Inbox's as soon as it is there, the others together, so the sidebar changes once. It
/// answers whether they were kept; if not, this stops, and those are asked for again. Dropped or
/// stopped on the way, the next call goes on with the labels that had no answer.
pub async fn count_labels<F: Future<Output = bool>>(api: &Api, account: &str, keep: impl Fn(Vec<s::Change>) -> F) {
    Lane::new(Priority::Fresh).run(http::aside(count(api, account, keep))).await;
}
async fn count<F: Future<Output = bool>>(api: &Api, account: &str, keep: impl Fn(Vec<s::Change>) -> F) {
    let mut counting = api.counting.lock().await;
    let Counting { left, got, refused } = &mut *counting;
    if left.is_none() {
        *left = labels(api).await;
        if left.is_none() {
            *refused += 1;
            if *refused >= TRIES {
                *left = Some(vec![]);
            }
        }
    }
    let Some(left) = left else { return };
    // Read before this was stopped the last time: the Inbox's may have been read and kept again since
    // (inbox_again), and an old figure would go over the new one.
    if got.iter().any(|(id, ..)| id == INBOX) {
        got.retain(|(id, ..)| id != INBOX);
        left.insert(0, INBOX.to_owned());
    }
    // The others are kept now: where every call is cut off, the end below isn't reached.
    if !hand_over(account, left, got, &keep).await {
        return;
    }
    if left.first().is_some_and(|l| l == INBOX) {
        *api.counted.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
    }
    while !left.is_empty() {
        // The Inbox's by itself, which waits for no other. The rest a few at a time, and all of those are
        // waited for: a quick refusal says nothing of the others.
        let few = if left[0] == INBOX { 1 } else { AT_ONCE.min(left.len()) };
        let group = left[..few].to_vec();
        // Behind the others until they are answered, also when this is cut off meanwhile.
        left.rotate_left(few);
        let mut answers: FuturesUnordered<_> = group
            .into_iter()
            .map(|id| async move {
                let n = read(api, &id).await;
                (id, n)
            })
            .collect();
        let (mut answered, mut declined, mut stopped) = (false, false, false);
        // (Each is kept as it comes: cut off, only those without an answer are asked for again.)
        while let Some((id, n)) = answers.next().await {
            match n {
                Ok(n) => got.push((id.clone(), n.threads_total, n.threads_unread)),
                // Too many requests, trouble at Google, or no right to ask: no answer about this label.
                Err(Error::Provider(p)) if p.retry_after.is_some() || matches!(p.kind, s::FailureKind::RateLimited | s::FailureKind::Unavailable | s::FailureKind::Permission) => {
                    declined = true;
                    continue;
                }
                // Nor here: it waits for the next call.
                Err(Error::Offline | Error::NotSent | Error::Tls | Error::Authorization | Error::Credentials | Error::Throttled | Error::RetryAfter(_) | Error::InvalidCheckpoint) => {
                    stopped = true;
                    continue;
                }
                // Refused, gone, unreadable: passed over.
                Err(_) => {}
            }
            answered = true;
            left.retain(|l| *l != id);
        }
        if answered {
            *refused = 0;
        } else if declined {
            *refused += 1;
            if *refused >= TRIES {
                left.clear();
            }
        }
        if got.iter().any(|(id, ..)| id == INBOX) && !hand_over(account, left, got, &keep).await {
            return;
        }
        // The account is left to its mail for now, and the next call asks again.
        if declined || stopped {
            break;
        }
    }
    hand_over(account, left, got, &keep).await;
}
async fn hand_over<F: Future<Output = bool>>(account: &str, left: &mut Vec<String>, got: &mut Vec<(String, u64, u64)>, keep: &impl Fn(Vec<s::Change>) -> F) -> bool {
    if got.is_empty() {
        return true;
    }
    let kept = keep(got.iter().map(|(id, total, unread)| change(account, id, *total, *unread)).collect()).await;
    let read = std::mem::take(got).into_iter().map(|(id, ..)| id);
    if !kept {
        left.extend(read);
        left.sort_by_key(|l| l != INBOX);
    }
    kept
}
/// The labels to count, the Inbox first: as the round has just read them (Gmail::discover), else
/// asked for.
async fn labels(api: &Api) -> Option<Vec<String>> {
    let read = api.catalog.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|(_, _, l)| l.clone());
    let list: Labels = match read {
        Some(l) => http::decode_value("labels.list", l).ok()?,
        None => api.get("labels", &query(&[("fields", "labels(id,name)")]), 1, 1024 * 1024).await.ok()?,
    };
    let mut ids: Vec<String> = list.labels.into_iter().map(|l| l.id).filter(|i| valid(i).is_ok()).collect();
    ids.sort_by_key(|i| i != INBOX);
    ids.truncate(MOST);
    Some(ids)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{Gmail, STREAM, oauth};
    use s::Source as _;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Semaphore;

    /// Answers a path (below users/me/, without its query): status, extra header lines, body.
    type Answers = Arc<dyn Fn(&str) -> (u16, &'static str, String) + Send + Sync>;
    /// The status of an answer that never comes.
    const NEVER: u16 = 0;
    const LATER: &str = "Retry-After: 60\r\n";
    /// A made-up Gmail on a loopback port. Label counts wait for `gate`, all but the Inbox's;
    /// everything else is answered at once.
    struct Server {
        base: String,
        asked: Arc<Mutex<Vec<String>>>,
        gate: Arc<Semaphore>,
        most_at_once: Arc<AtomicUsize>,
    }
    impl Server {
        async fn new(answers: Answers) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
            let asked = Arc::new(Mutex::new(vec![]));
            let gate = Arc::new(Semaphore::new(0));
            let most_at_once = Arc::new(AtomicUsize::new(0));
            let now = Arc::new(AtomicUsize::new(0));
            let (log, wait, most) = (asked.clone(), gate.clone(), most_at_once.clone());
            tokio::spawn(async move {
                while let Ok((mut c, _)) = listener.accept().await {
                    let (log, wait, most, now, answers) = (log.clone(), wait.clone(), most.clone(), now.clone(), answers.clone());
                    tokio::spawn(async move {
                        let mut seen = vec![];
                        let mut buf = [0u8; 4096];
                        loop {
                            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                                match c.read(&mut buf).await {
                                    Ok(n) if n > 0 => seen.extend_from_slice(&buf[..n]),
                                    _ => return,
                                }
                            }
                            let head = String::from_utf8_lossy(&seen).into_owned();
                            seen.clear();
                            let target = head.split(' ').nth(1).unwrap_or("");
                            let path = target.split('?').next().unwrap_or("").trim_start_matches("/gmail/v1/users/me/").to_owned();
                            log.lock().unwrap().push(path.clone());
                            if path.starts_with("labels/") {
                                most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                                if path != "labels/INBOX" {
                                    wait.acquire().await.unwrap().forget();
                                }
                                now.fetch_sub(1, Ordering::SeqCst);
                            }
                            let (status, more, body) = answers(&path);
                            if status == NEVER {
                                std::future::pending::<()>().await;
                            }
                            // A count takes longer than a refusal.
                            if status == 200 && path.starts_with("labels/") {
                                tokio::time::sleep(Duration::from_millis(15)).await;
                            }
                            let said = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{more}\r\n{body}", body.len());
                            if c.write_all(said.as_bytes()).await.is_err() {
                                return;
                            }
                        }
                    });
                }
            });
            Self { base, asked, gate, most_at_once }
        }
        fn api(&self) -> Arc<Api> {
            let access = oauth::Access { token: zeroize::Zeroizing::new("made-up".into()), expires: Instant::now() + Duration::from_secs(3600) };
            Arc::new(Api::new(Some(&self.base), &oauth::ClientConfig::BuiltIn, Some(access), None).unwrap())
        }
        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
        fn counted(&self) -> Vec<String> {
            self.asked().into_iter().filter_map(|p| p.strip_prefix("labels/").map(str::to_owned)).collect()
        }
    }
    const NAMES: [&str; 14] = ["SENT", "Label_1", "label_1", "INBOX", "UNREAD", "Label_2", "Label_3", "Label_4", "Label_5", "Label_6", "Label_7", "Label_8", "Label_9", "Label_10"];
    /// A mailbox of three mails. Label_2's count is refused, Label_3's answer has no figures,
    /// Label_4 has gone, Label_5's answer isn't JSON.
    fn mailbox_of_three(path: &str) -> (u16, &'static str, String) {
        let ok = |b: String| (200, "", b);
        match path {
            "profile" => ok(r#"{"emailAddress":"someone@example.test","historyId":"100","messagesTotal":3}"#.into()),
            "labels" => ok(format!(r#"{{"labels":[{}]}}"#, NAMES.map(|n| format!(r#"{{"id":"{n}","name":"{n}","type":"user"}}"#)).join(","))),
            "messages" => ok(r#"{"messages":[{"id":"a1","threadId":"a1"},{"id":"a2","threadId":"a2"},{"id":"a3","threadId":"a3"}]}"#.into()),
            "labels/Label_2" => (400, "", r#"{"error":{"code":400,"errors":[{"reason":"invalidArgument"}]}}"#.into()),
            "labels/Label_3" => ok("{}".into()),
            "labels/Label_4" => (404, "", r#"{"error":{"code":404,"errors":[{"reason":"notFound"}]}}"#.into()),
            "labels/Label_5" => ok("<html>".into()),
            p if p.starts_with("labels/") => {
                let n: usize = p.bytes().map(usize::from).sum();
                ok(format!(r#"{{"threadsTotal":{n},"threadsUnread":{}}}"#, n / 7))
            }
            p => match p.strip_prefix("messages/") {
                Some(id) => ok(format!(r#"{{"id":"{id}","threadId":"{id}","historyId":"90","labelIds":["INBOX"],"internalDate":"1760000000000","sizeEstimate":10,"snippet":"","payload":{{"mimeType":"text/plain","filename":"","headers":[]}}}}"#)),
                None => (404, "", "{}".into()),
            },
        }
    }
    type Rows = BTreeMap<String, (u64, u64, bool)>;
    fn rows(changes: &[s::Change]) -> Rows {
        changes.iter().filter_map(|c| match c {
            s::Change::ProviderCount { collection, total, unread, conversations } => Some((collection.clone(), (*total, *unread, *conversations))),
            _ => None,
        }).collect()
    }
    /// How it was before: the labels in a row, each waiting for the last.
    async fn one_by_one(api: &Api, account: &str) -> Rows {
        let mut out = vec![];
        for id in NAMES {
            if let Ok(n) = read(api, id).await {
                out.push(change(account, id, n.threads_total, n.threads_unread));
            }
        }
        rows(&out)
    }
    fn asking(continuation: Option<String>) -> s::PullRequest {
        s::PullRequest { new_only: false, stream: STREAM.into(), progress: s::Progress { checkpoint: None, continuation }, page_size: 256 }
    }
    async fn until(what: impl Fn() -> bool) {
        while !what() {
            tokio::task::yield_now().await;
        }
    }
    /// What must not hang, given up after a while instead of hanging the tests.
    async fn comes<T>(what: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(30), what).await.expect("waits for a count")
    }

    /// The first page of a new account comes though no label's count is ever answered. (Before,
    /// it waited for every one of them.)
    #[tokio::test]
    async fn the_first_page_waits_for_no_count() {
        let server = Server::new(Arc::new(mailbox_of_three)).await;
        let api = server.api();
        let gmail = Gmail::new(api.clone(), "a".into(), None, vec![]);
        gmail.discover().await.unwrap();
        assert!(!counts_due(&api, &s::Progress::default()), "nothing to count before a page is there");
        let page = comes(gmail.pull(asking(None))).await.unwrap();
        assert_eq!(page.changes.iter().filter(|c| matches!(c, s::Change::Entry(_))).count(), 3);
        assert!(rows(&page.changes).is_empty());
        assert!(server.counted().is_empty(), "{:?}", server.asked());
        // From here on they are due, and a second page within the minute asks for none itself.
        let s::PageEnd::More(next) = page.end else { panic!("a pass goes on") };
        assert!(counts_due(&api, &s::Progress { checkpoint: None, continuation: Some(next.clone()) }));
        comes(gmail.pull(asking(Some(next)))).await.unwrap();
        assert!(server.counted().is_empty(), "{:?}", server.asked());
    }

    /// The same counts as one by one, the Inbox's first and alone, never more than a few at once,
    /// each label asked for once, and the labels not listed again.
    #[tokio::test]
    async fn the_counts_are_what_they_were() {
        let server = Server::new(Arc::new(mailbox_of_three)).await;
        // One answer for each label but the Inbox, which needs none.
        let others = NAMES.len() - 1;
        server.gate.add_permits(others);
        let want = one_by_one(&server.api(), "a").await;
        assert_eq!(want.len(), NAMES.len() - 3);
        // Two accounts with the same labels.
        for account in ["a", "A"] {
            server.asked.lock().unwrap().clear();
            server.most_at_once.store(0, Ordering::SeqCst);
            let api = server.api();
            Gmail::new(api.clone(), account.into(), None, vec![]).discover().await.unwrap();
            assert_eq!(labels(&api).await.unwrap().first().map(String::as_str), Some(INBOX));
            let kept = Mutex::new(vec![]);
            count_labels(&api, account, |c| {
                let mut kept = kept.lock().unwrap();
                // The others are answered only once the Inbox's is kept.
                if kept.is_empty() {
                    server.gate.add_permits(others);
                }
                kept.push(rows(&c));
                std::future::ready(true)
            }).await;
            let kept = kept.into_inner().unwrap();
            assert_eq!(kept.len(), 2, "the Inbox, then the rest at once");
            assert_eq!(kept[0].keys().collect::<Vec<_>>(), [&mailbox(account, INBOX)]);
            let all: Rows = kept.into_iter().flatten().collect();
            assert_eq!(all, want.iter().map(|(k, v)| (k.replacen("a:", &format!("{account}:"), 1), *v)).collect::<Rows>());
            let mut asked = server.counted();
            asked.sort();
            let mut names = NAMES.map(str::to_owned).to_vec();
            names.sort();
            assert_eq!(asked, names);
            assert!(server.most_at_once.load(Ordering::SeqCst) <= AT_ONCE);
            assert_eq!(server.asked().iter().filter(|p| *p == "labels").count(), 1);
            assert!(!counts_due(&api, &s::Progress { checkpoint: None, continuation: Some("x".into()) }));
        }
    }

    /// Counts under way take none of the places that mail reads have: a page of old mail, read one
    /// request at a time, comes while they hang.
    #[tokio::test]
    async fn mail_goes_on_beside_the_counts() {
        let server = Server::new(Arc::new(mailbox_of_three)).await;
        let api = server.api();
        let counting = {
            let api = api.clone();
            tokio::spawn(async move { count_labels(&api, "a", |_| std::future::ready(true)).await })
        };
        // The Inbox's was answered, and the next took its turn.
        until(|| server.counted().len() == AT_ONCE + 1).await;
        let gmail = Gmail::new(api, "a".into(), None, vec![]);
        let page = comes(Lane::new(Priority::Backfill).run(gmail.pull(asking(None)))).await.unwrap();
        assert!(page.changes.iter().any(|c| matches!(c, s::Change::Entry(_))));
        assert_eq!(server.counted().len(), AT_ONCE + 1, "none was answered meanwhile");
        counting.abort();
    }

    /// A round that ends on the way, its first count not kept: the next one asks for that and for what
    /// had no answer.
    #[tokio::test]
    async fn a_round_cut_short_goes_on_where_it_was() {
        let server = Server::new(Arc::new(mailbox_of_three)).await;
        let api = server.api();
        // The Inbox's answer is the only one there is.
        count_labels(&api, "a", |_| std::future::ready(false)).await;
        // (The requests given up may still wait at the server: enough answers for them too.)
        server.gate.add_permits(1000);
        let kept = Mutex::new(Rows::new());
        count_labels(&api, "a", |c| {
            kept.lock().unwrap().extend(rows(&c));
            std::future::ready(true)
        }).await;
        assert_eq!(server.counted().iter().filter(|l| *l == INBOX).count(), 2);
        let want = one_by_one(&server.api(), "a").await;
        assert_eq!(kept.into_inner().unwrap(), want);
        assert!(!counts_due(&api, &s::Progress { checkpoint: None, continuation: Some("x".into()) }));
    }

    /// Google asks for a pause of a minute: the counts stop asking, and the rest stays to be done.
    #[tokio::test]
    async fn a_long_pause_stops_the_counts() {
        let server = Server::new(Arc::new(|path: &str| match path {
            "labels/INBOX" => mailbox_of_three(path),
            p if p.starts_with("labels/") => (429, "Retry-After: 60\r\n", "{}".into()),
            p => mailbox_of_three(p),
        })).await;
        server.gate.add_permits(1000);
        let api = server.api();
        Gmail::new(api.clone(), "a".into(), None, vec![]).discover().await.unwrap();
        count_labels(&api, "a", |_| std::future::ready(true)).await;
        let next = s::Progress { checkpoint: None, continuation: Some("x".into()) };
        assert!(counts_due(&api, &next), "the rest is still to come");
        count_labels(&api, "a", |_| std::future::ready(true)).await;
        // An account signed out or removed asks for nothing either.
        api.retire();
        count_labels(&api, "a", |_| std::future::ready(true)).await;
        // The first few, and nothing during the pause.
        assert!(server.counted().len() <= AT_ONCE + 1, "{:?}", server.counted());
    }

    /// The label whose count Google refuses for a while, the Inbox too, is asked for again after it.
    #[tokio::test]
    async fn after_a_pause_every_label_has_its_count() {
        let plain = Server::new(Arc::new(mailbox_of_three)).await;
        plain.gate.add_permits(1000);
        let want = one_by_one(&plain.api(), "a").await;
        for (refused, status) in [("labels/INBOX", 429), ("labels/Label_1", 429), ("labels/Label_1", 503)] {
            let slow = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let now = slow.clone();
            let server = Server::new(Arc::new(move |path: &str| if path == refused && now.load(Ordering::SeqCst) { (status, "Retry-After: 60\r\n", "{}".into()) } else { mailbox_of_three(path) })).await;
            server.gate.add_permits(1000);
            let api = server.api();
            Gmail::new(api.clone(), "a".into(), None, vec![]).discover().await.unwrap();
            let kept = Mutex::new(Rows::new());
            let keep = |c: Vec<s::Change>| {
                kept.lock().unwrap().extend(rows(&c));
                std::future::ready(true)
            };
            count_labels(&api, "a", keep).await;
            let label = mailbox("a", refused.trim_start_matches("labels/"));
            assert!(!kept.lock().unwrap().contains_key(&label), "{refused}");
            assert!(counts_due(&api, &s::Progress { checkpoint: None, continuation: Some("x".into()) }));
            slow.store(false, Ordering::SeqCst);
            api.pause_over();
            count_labels(&api, "a", keep).await;
            assert_eq!(*kept.lock().unwrap(), want, "{refused}");
        }
    }

    /// A label that is refused every time is given up, and every other one has its count.
    #[tokio::test]
    async fn a_label_refused_again_and_again_is_given_up() {
        let plain = Server::new(Arc::new(mailbox_of_three)).await;
        plain.gate.add_permits(1000);
        let all = one_by_one(&plain.api(), "a").await;
        for (refused, status, after) in [(INBOX, 429, LATER), ("Label_1", 429, LATER), ("Label_1", 503, LATER), (INBOX, 429, ""), ("Label_1", 429, ""), ("Label_1", 503, "")] {
            let server = Server::new(Arc::new(move |path: &str| if path.strip_prefix("labels/") == Some(refused) { (status, after, "{}".into()) } else { mailbox_of_three(path) })).await;
            server.gate.add_permits(1000);
            let api = server.api();
            Gmail::new(api.clone(), "a".into(), None, vec![]).discover().await.unwrap();
            let next = s::Progress { checkpoint: None, continuation: Some("x".into()) };
            let kept = Mutex::new(Rows::new());
            let mut calls = 0;
            while calls == 0 || counts_due(&api, &next) {
                calls += 1;
                // Refused before the last of the others had its answer, it's asked for once more.
                assert!(calls <= TRIES + AT_ONCE, "{refused} is asked for at every page");
                count_labels(&api, "a", |c| {
                    kept.lock().unwrap().extend(rows(&c));
                    std::future::ready(true)
                }).await;
                api.pause_over();
            }
            let mut want = all.clone();
            want.remove(&mailbox("a", refused));
            assert_eq!(kept.into_inner().unwrap(), want, "{refused} {status}");
        }
    }

    /// The others' answers count though a refusal is quicker than any of them, also in a small mailbox.
    #[tokio::test]
    async fn a_quick_refusal_costs_no_other_label_its_count() {
        for (names, refused) in [(&["INBOX", "Bad", "SENT"][..], "Bad"), (&["Bad", "SENT", "Label_1", "Label_6", "Label_7", "INBOX"][..], "Bad"), (&["INBOX", "SENT", "Label_1"][..], "INBOX")] {
            let server = Server::new(Arc::new(move |path: &str| match path {
                "labels" => (200, "", format!(r#"{{"labels":[{}]}}"#, names.iter().map(|n| format!(r#"{{"id":"{n}","name":"{n}","type":"user"}}"#)).collect::<Vec<_>>().join(","))),
                p if p.strip_prefix("labels/") == Some(refused) => (503, "Retry-After: 60\r\n", "{}".into()),
                p => mailbox_of_three(p),
            })).await;
            server.gate.add_permits(1000);
            let api = server.api();
            Gmail::new(api.clone(), "a".into(), None, vec![]).discover().await.unwrap();
            let next = s::Progress { checkpoint: None, continuation: Some("x".into()) };
            let kept = Mutex::new(Rows::new());
            for _ in 0..TRIES + AT_ONCE {
                count_labels(&api, "a", |c| {
                    kept.lock().unwrap().extend(rows(&c));
                    std::future::ready(true)
                }).await;
            }
            assert!(!counts_due(&api, &next));
            let kept: Vec<String> = kept.into_inner().unwrap().into_keys().collect();
            let mut want: Vec<String> = names.iter().filter(|n| **n != refused).map(|n| mailbox("a", n)).collect();
            want.sort();
            assert_eq!(kept, want, "{names:?}");
        }
    }

    /// Every count is refused for the first few pages, then none is.
    #[tokio::test]
    async fn a_short_burst_of_refusals_costs_no_count() {
        let plain = Server::new(Arc::new(mailbox_of_three)).await;
        plain.gate.add_permits(1000);
        let want = one_by_one(&plain.api(), "a").await;
        for status in [429, 503] {
            let calls = Arc::new(AtomicUsize::new(0));
            let now = calls.clone();
            let server = Server::new(Arc::new(move |path: &str| if path.starts_with("labels/") && now.load(Ordering::SeqCst) < TRIES - 1 { (status, "", "{}".into()) } else { mailbox_of_three(path) })).await;
            server.gate.add_permits(1000);
            let api = server.api();
            Gmail::new(api.clone(), "a".into(), None, vec![]).discover().await.unwrap();
            let kept = Mutex::new(Rows::new());
            for _ in 0..TRIES {
                count_labels(&api, "a", |c| {
                    kept.lock().unwrap().extend(rows(&c));
                    std::future::ready(true)
                }).await;
                api.pause_over();
                calls.fetch_add(1, Ordering::SeqCst);
            }
            assert_eq!(kept.into_inner().unwrap(), want, "{status}");
            assert!(!counts_due(&api, &s::Progress { checkpoint: None, continuation: Some("x".into()) }));
        }
    }

    /// Every round is cut off, as on a metered path. A label that never answers, the Inbox too, or that is
    /// refused each time without a word of when to come back, doesn't keep the others from their counts.
    #[tokio::test]
    async fn rounds_that_are_cut_off_get_past_a_label() {
        let plain = Server::new(Arc::new(mailbox_of_three)).await;
        plain.gate.add_permits(1000);
        let all = one_by_one(&plain.api(), "a").await;
        for (label, status) in [(INBOX, NEVER), ("Label_1", NEVER), ("Label_1", 429), ("Label_1", 503)] {
            let server = Server::new(Arc::new(move |path: &str| if path.strip_prefix("labels/") == Some(label) { (status, "", "{}".into()) } else { mailbox_of_three(path) })).await;
            server.gate.add_permits(1000);
            let api = server.api();
            Gmail::new(api.clone(), "a".into(), None, vec![]).discover().await.unwrap();
            let kept = Mutex::new(Rows::new());
            for _ in 0..4 {
                let _cut = tokio::time::timeout(Duration::from_millis(700), count_labels(&api, "a", |c| {
                    kept.lock().unwrap().extend(rows(&c));
                    std::future::ready(true)
                })).await;
                api.pause_over();
            }
            let mut want = all.clone();
            want.remove(&mailbox("a", label));
            assert_eq!(kept.into_inner().unwrap(), want, "{label} {status}");
        }
    }

    /// A count is asked for once a call, whatever comes back; the mail's own reads are tried again as ever,
    /// also while counts are under way.
    #[tokio::test]
    async fn only_the_counts_are_not_tried_again() {
        for status in [429, 503] {
            let lists = Arc::new(AtomicUsize::new(0));
            let now = lists.clone();
            let server = Server::new(Arc::new(move |path: &str| match path {
                "messages" if now.fetch_add(1, Ordering::SeqCst) == 0 => (status, "", "{}".into()),
                "labels/INBOX" => (status, "", "{}".into()),
                p => mailbox_of_three(p),
            })).await;
            let api = server.api();
            let gmail = Gmail::new(api.clone(), "a".into(), None, vec![]);
            let (page, ()) = tokio::join!(gmail.pull(asking(None)), count_labels(&api, "a", |_| std::future::ready(true)));
            assert_eq!(page.unwrap().changes.iter().filter(|c| matches!(c, s::Change::Entry(_))).count(), 3, "{status}");
            assert!(lists.load(Ordering::SeqCst) > 1, "the list of mails was asked for again");
            assert_eq!(server.counted(), [INBOX], "{status}");
        }
    }

    /// The list of labels can't be read: that isn't asked for at every page either.
    #[tokio::test]
    async fn a_list_of_labels_that_is_refused_is_given_up() {
        let server = Server::new(Arc::new(|path: &str| if path == "labels" { (503, "", "{}".into()) } else { mailbox_of_three(path) })).await;
        let api = server.api();
        for _ in 0..TRIES + 2 {
            count_labels(&api, "a", |_| std::future::ready(true)).await;
        }
        assert_eq!(server.asked(), vec!["labels"; TRIES]);
    }

    /// Where every count is refused, a few pages are held up at most, not one for each label.
    #[tokio::test]
    async fn an_outage_ends_the_counts() {
        for (status, after) in [(429, LATER), (503, LATER), (403, ""), (429, ""), (503, "")] {
            let server = Server::new(Arc::new(move |path: &str| if path.starts_with("labels/") { (status, after, "{}".into()) } else { mailbox_of_three(path) })).await;
            server.gate.add_permits(1000);
            let api = server.api();
            Gmail::new(api.clone(), "a".into(), None, vec![]).discover().await.unwrap();
            let next = s::Progress { checkpoint: None, continuation: Some("x".into()) };
            for _ in 0..TRIES {
                count_labels(&api, "a", |_| std::future::ready(true)).await;
                api.pause_over();
            }
            assert!(!counts_due(&api, &next), "{status}");
            assert!(server.counted().len() <= TRIES * AT_ONCE, "{status}: {:?}", server.counted());
        }
    }

    /// Stopped just as the Inbox's count was handed over; by the next call a newer one may be kept.
    #[tokio::test]
    async fn an_old_count_of_the_inbox_is_read_again() {
        let server = Server::new(Arc::new(mailbox_of_three)).await;
        let api = server.api();
        let handing = Arc::new(AtomicUsize::new(0));
        let counting = {
            let (api, handing) = (api.clone(), handing.clone());
            tokio::spawn(async move {
                count_labels(&api, "a", |_| {
                    handing.fetch_add(1, Ordering::SeqCst);
                    std::future::pending::<bool>()
                }).await;
            })
        };
        until(|| handing.load(Ordering::SeqCst) == 1).await;
        counting.abort();
        assert!(counting.await.is_err());
        server.gate.add_permits(1000);
        count_labels(&api, "a", |_| std::future::ready(true)).await;
        assert_eq!(server.counted().iter().filter(|l| *l == INBOX).count(), 2);
    }

    /// More new mail than one page of history holds, long after the first pass.
    #[tokio::test]
    async fn ordinary_history_is_not_a_first_pass() {
        let server = Server::new(Arc::new(mailbox_of_three)).await;
        server.gate.add_permits(1000);
        let api = server.api();
        Gmail::new(api.clone(), "a".into(), None, vec![]).discover().await.unwrap();
        // The first pass ended while the counts were under way: the worker refused them.
        count_labels(&api, "a", |_| std::future::ready(false)).await;
        // Hours later: more new mail than one page of history holds.
        let next = r#"{"History":{"start":"100","page":null,"skip":0,"after":[101,"a1"],"generation":null}}"#;
        let p = s::Progress { checkpoint: Some("100".into()), continuation: Some(next.into()) };
        assert!(!crate::inventory_pending(&p), "the probe's cursor is an ordinary history");
        assert!(!counts_due(&api, &p), "labels are counted for a first pass only");
        // Nor when a history that had expired was caught up with.
        let sweep = Some(r#"{"Sweep":{"generation":"g","head":"100"}}"#.to_owned());
        assert!(!counts_due(&api, &s::Progress { checkpoint: Some("100".into()), continuation: sweep.clone() }));
        assert!(counts_due(&api, &s::Progress { checkpoint: None, continuation: sweep }), "the end of a first pass");
    }

    /// Figures that weren't kept are read again, not handed over as new hours later.
    #[tokio::test]
    async fn counts_of_an_ended_pass_are_not_handed_over_later() {
        let unread = Arc::new(AtomicUsize::new(5));
        let now = unread.clone();
        let server = Server::new(Arc::new(move |path: &str| {
            if path.starts_with("labels/") {
                (200, "", format!(r#"{{"threadsTotal":50,"threadsUnread":{}}}"#, now.load(Ordering::SeqCst)))
            } else {
                mailbox_of_three(path)
            }
        })).await;
        server.gate.add_permits(1000);
        let api = server.api();
        Gmail::new(api.clone(), "a".into(), None, vec![]).discover().await.unwrap();
        // The Inbox's count is kept; the pass then ends, and the rest is refused (keep_counts: Stale).
        let calls = AtomicUsize::new(0);
        count_labels(&api, "a", |_| std::future::ready(calls.fetch_add(1, Ordering::SeqCst) == 0)).await;
        // Much later the mailbox looks different.
        unread.store(9, Ordering::SeqCst);
        let kept = Mutex::new(Rows::new());
        count_labels(&api, "a", |c| {
            kept.lock().unwrap().extend(rows(&c));
            std::future::ready(true)
        }).await;
        let kept = kept.into_inner().unwrap();
        assert!(kept.values().all(|(_, unread, _)| *unread == 9), "old figures handed over as new: {kept:?}");
    }

    /// Stopped in the middle by the end of its pass: nothing of it is left for a later one.
    #[tokio::test]
    async fn the_end_of_a_pass_ends_its_counts() {
        let server = Server::new(Arc::new(mailbox_of_three)).await;
        let api = server.api();
        let counting = {
            let api = api.clone();
            tokio::spawn(async move { count_labels(&api, "a", |_| std::future::ready(true)).await })
        };
        until(|| server.counted().len() == AT_ONCE + 1).await;
        let pass = s::Progress { checkpoint: None, continuation: Some("x".into()) };
        counting.abort();
        assert!(counting.await.is_err());
        assert!(counts_due(&api, &pass), "cut short, it would go on");
        comes(counts_over(&api)).await;
        assert!(!counts_due(&api, &pass));
        server.gate.add_permits(1000);
        let handed = AtomicUsize::new(0);
        count_labels(&api, "a", |_| std::future::ready(handed.fetch_add(1, Ordering::SeqCst) == 0)).await;
        assert_eq!(handed.load(Ordering::SeqCst), 0);
        assert_eq!(server.counted().len(), AT_ONCE + 1, "and nothing more is asked for");
        // An ordinary round that ends before any first pass takes nothing from that one.
        let api = server.api();
        counts_over(&api).await;
        Gmail::new(api.clone(), "a".into(), None, vec![]).pull(asking(None)).await.unwrap();
        assert!(counts_due(&api, &pass));
    }

    /// The profile and the labels come from memory for ten minutes. That is no word from Google: only what
    /// it answers is, a refusal too, and not a request that is still waiting.
    #[tokio::test]
    async fn what_is_in_memory_is_no_answer_from_google() {
        let silent = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let now = silent.clone();
        let server = Server::new(Arc::new(move |path: &str| if now.load(Ordering::SeqCst) { (NEVER, "", String::new()) } else if path == "messages" { (404, "", "{}".into()) } else { mailbox_of_three(path) })).await;
        let api = server.api();
        let gmail = Gmail::new(api.clone(), "a".into(), None, vec![]);
        assert!(api.answered().is_none());
        gmail.discover().await.unwrap();
        let first = api.answered().expect("it answered");
        silent.store(true, Ordering::SeqCst);
        let asked = server.asked().len();
        gmail.discover().await.unwrap();
        assert_eq!(server.asked().len(), asked, "from memory");
        assert!(tokio::time::timeout(Duration::from_millis(300), gmail.pull(asking(None))).await.is_err(), "nobody answers");
        assert_eq!(api.answered(), Some(first));
        silent.store(false, Ordering::SeqCst);
        assert!(gmail.pull(asking(None)).await.is_err(), "a refusal");
        assert!(api.answered().is_some_and(|t| t > first));
    }
}
