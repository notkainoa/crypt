//! Fetch matching headers without advancing the provider's sync checkpoint. Use
//! Gmail's native q= once per account and IMAP SEARCH once per selected folder.
use super::*;

#[derive(Default)]
pub(super) struct AccountHits {
    keys: Vec<String>,
    headers: Vec<(String, Vec<s::Change>)>,
    partial: bool,
}
pub(super) type Results = Vec<(String, Result<AccountHits>)>;

impl Worker {
    pub(super) fn search_server(
        &mut self,
        id: u64,
        text: &str,
        scope: &str,
        limit: usize,
    ) -> Result<()> {
        if text.len() > 2048 {
            return Err(Fault::Invalid);
        }
        let limit = limit.clamp(1, 200);
        let clock = LocalClock::now();
        let p = inbox_store::search::parse(text, clock.now_ms, i64::from(clock.offset_s) * 1000);
        let cat = self.store.catalog()?;
        let own = scope.strip_prefix("@account:").or_else(|| {
            cat.boxes
                .iter()
                .find(|b| b.id == scope)
                .map(|b| b.account.as_str())
        });
        let account_wide = scope.starts_with("@account:");
        let everywhere = account_wide || scope == "@everywhere";
        let imap: BTreeMap<_, _> = self
            .store
            .imap_accounts()?
            .into_iter()
            .map(|c| (c.name, c.caps))
            .collect();
        let template = s::RemoteQuery {
            query: text.into(),
            include_spam_trash: everywhere || !matches!(scope, "@live" | "@inboxes"),
            collection_scope: own.is_some() && !account_wide,
            text: p.terms.iter().map(|t| t.0.clone()).collect(),
            from: p.filters.from.clone(),
            to: p.filters.to.clone(),
            subject: p.filters.subject.clone(),
            before_ms: p.filters.before_ms,
            after_ms: p.filters.after_ms,
            unread: p.filters.unread,
            starred: p.filters.starred,
            collection: None,
            continuation: None,
            limit,
        };
        let mut plans = Vec::new();
        let mut not_searched = Vec::new();
        for account in &cat.accounts {
            let a = &account.id;
            if own.is_some_and(|owner| owner != a) {
                continue;
            }
            let is_imap = imap.contains_key(a);
            if account.kind != "google" && !is_imap {
                not_searched.push((a.clone(), "noProviderSearch".into()));
                continue;
            }
            if p.filters.waiting.is_some()
                || is_imap
                    && (p.filters.attachment.is_some()
                        || !p.filters.mailbox.is_empty()
                        || !p.filters.filename.is_empty()
                        || p.order.iter().any(|o| o.2))
            {
                not_searched.push((a.clone(), "filterNotOnServer".into()));
                continue;
            }
            let mut q = template.clone();
            let boxes = cat.boxes.iter().filter(|b| b.account == *a);
            let all_mail = imap.get(a).is_some_and(|caps| {
                caps.split_whitespace()
                    .any(|c| c.eq_ignore_ascii_case("X-GM-EXT-1"))
            }) && boxes.clone().any(|b| b.role == "archive" && !b.assigned);
            let folders: Vec<Option<String>> = if !is_imap && (everywhere || scope == "@live") {
                vec![None]
            } else if !is_imap && scope == "@starred" {
                q.query = format!("is:starred {}", q.query);
                vec![None]
            } else {
                boxes
                    .filter(|b| match scope {
                        _ if q.collection_scope => b.id == scope,
                        _ if everywhere && all_mail => {
                            matches!(b.role.as_str(), "archive" | "junk" | "trash")
                        }
                        _ if everywhere => true,
                        "@live" if all_mail => b.role == "archive",
                        "@live" | "@starred" => !matches!(b.role.as_str(), "trash" | "junk"),
                        "@inboxes" | "@inbox" => b.role == "inbox",
                        "@sent" => b.role == "sent",
                        "@drafts" => b.role == "drafts",
                        "@trash" => b.role == "trash",
                        "@spam" | "@junk" => b.role == "junk",
                        _ => false,
                    })
                    .map(|b| Some(b.id.clone()))
                    .collect()
            };
            if folders.is_empty() {
                not_searched.push((a.clone(), "noMatchingMailbox".into()));
                continue;
            }
            if is_imap && scope == "@starred" {
                q.starred = Some(true);
            }
            match self.remote(a) {
                Ok(remote) => plans.push((a.clone(), remote, folders, q)),
                Err(f) => not_searched.push((a.clone(), f.to_string())),
            }
        }
        let dir = self.dir.clone();
        self.server_searches += 1;
        self.jobs.spawn(async move {
            let mut results = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(30);
            for (a, remote, folders, q) in plans {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    not_searched.push((a, "searchDeadline".into()));
                    continue;
                }
                let search = Lane::new(Priority::Interactive);
                let result = tokio::time::timeout(
                    remaining.min(Duration::from_secs(20)),
                    caught("search", search.run(async {
                        let (src, _, _) = remote.open_source(&dir, false).await?;
                        let mut hits = AccountHits::default();
                        let mut seen = std::collections::HashSet::new();
                        let mut searched = false;
                        hits.partial = folders.len() > 64;
                        for f in folders.into_iter().take(64) {
                            let mut one = q.clone();
                            one.collection = f;
                            match src.search(one).await {
                                Ok(page) => {
                                    searched = true;
                                    hits.partial |= !page.complete;
                                    hits.keys.extend(
                                        page.entries.into_iter().filter(|k| seen.insert(k.clone())),
                                    );
                                }
                                Err(s::SourceError::Gone | s::SourceError::Unsupported) => {
                                    hits.partial = true
                                }
                                Err(e) => return Err(Fault::from(e)),
                            }
                        }
                        if !searched {
                            return Err(Fault::Invalid);
                        }
                        // Never carry a WAL reader over a network wait.
                        let missing = {
                            let store = Store::open(&dir, false)?;
                            let mut missing = Vec::new();
                            for k in &hits.keys {
                                if store.entry_conversation(&a, k)?.is_none() {
                                    missing.push(k.clone());
                                }
                            }
                            missing
                        };
                        hits.partial |= missing.len() > limit;
                        for k in missing.into_iter().take(limit) {
                            match src.reread(&k).await {
                                Ok(changes) => hits.headers.push((k, changes)),
                                Err(s::SourceError::Gone) => {}
                                Err(e) => return Err(Fault::from(e)),
                            }
                        }
                        Ok(hits)
                    })),
                )
                .await
                .unwrap_or(Err(Fault::Offline));
                results.push((a, result));
            }
            Done::ServerSearch {
                id,
                results,
                not_searched,
            }
        });
        Ok(())
    }

    pub(super) fn finish_server_search(
        &mut self,
        id: u64,
        results: Results,
        mut not_searched: Vec<(String, String)>,
    ) {
        self.server_searches = self.server_searches.saturating_sub(1);
        let result = (|| -> Result<Answer> {
            let ran = !results.is_empty();
            let mut searched = Vec::new();
            let mut partial = Vec::new();
            let mut messages = Vec::new();
            let mut convs = std::collections::BTreeSet::new();
            let mut touched = Vec::new();
            for (a, r) in results {
                let hits = match r {
                    Ok(h) => h,
                    Err(f) => {
                        not_searched.push((a, reconnect::plainly(f).to_string()));
                        continue;
                    }
                };
                let mut changes = Vec::new();
                for (key, headers) in hits.headers {
                    // A concurrent sync may already have stored (and hydrated) it.
                    if self.store.entry_conversation(&a, &key)?.is_none() {
                        changes.extend(headers);
                    }
                }
                if !changes.is_empty() {
                    self.store.ingest_target(&a, changes)?;
                    touched.push(a.clone());
                }
                for id in hits.keys {
                    if let Some(c) = self.store.entry_conversation(&a, &id)? {
                        convs.insert(Key::new(&a, c));
                        messages.push(Key::new(&a, id));
                    }
                }
                if hits.partial {
                    partial.push(a.clone());
                }
                searched.push(a);
            }
            if !touched.is_empty() {
                self.changed(touched, vec![], true, true, true, false)?;
            }
            let keys = convs
                .into_iter()
                .map(|k| inbox_store::search::Hit {
                    account: k.account,
                    conversation: k.id,
                })
                .collect::<Vec<_>>();
            let mut rows = crate::list::hit_rows(&self.store, &keys)?;
            rows.sort_by_key(|r| std::cmp::Reverse(r.facts.date));
            Ok(Answer::ServerSearch(ServerSearch {
                ran,
                hits: rows
                    .into_iter()
                    .map(|row| SearchHit {
                        row,
                        matches: Matches::default(),
                        server: true,
                    })
                    .collect(),
                messages,
                searched,
                partial,
                not_searched,
            }))
        })();
        self.reply(id, result);
    }
}
