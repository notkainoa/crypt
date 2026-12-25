//! Passive inbox reads. Built-ins page the desktop's own view plan without headings or
//! navigation; saved tabs use the same bounded inbox search as the desktop's finder.
use super::*;
use inbox_core::search_text;
use inbox_store::search::{self, Hit};
use std::hash::{DefaultHasher, Hash, Hasher};

struct SavedMatches<'a> {
    tab: &'a SavedSplit,
    text: String,
    matches: Matches,
}

#[derive(Default, Clone)]
struct Matches {
    hits: Vec<Hit>,
    more: bool,
}

fn search_keys(st: &Store, scope: &str, text: &str, clock: LocalClock) -> Result<Matches, Fault> {
    if !search_text::readable(text) {
        return Ok(Matches::default());
    }
    let parsed = search::parse(text, clock.now_ms, i64::from(clock.offset_s) * 1000);
    let page = st.search_all(&parsed, scope, clock.now_ms)?;
    Ok(Matches {
        hits: page.hits,
        more: page.capped,
    })
}

impl SavedMatches<'_> {
    fn unread(&self, st: &Store, scope: &str, clock: LocalClock) -> Result<Matches, Fault> {
        match search_text::unread_split_text(&self.tab.query, &self.text) {
            Some(text) => search_keys(st, scope, &text, clock),
            None => Ok(Matches::default()),
        }
    }
}

fn membership(
    st: &Store,
    scope: p::ListScope<'_>,
    keys: &[Key],
    saved: &[SavedMatches<'_>],
) -> Result<Vec<SplitMember>, Fault> {
    let keys = keys
        .iter()
        .map(|k| (k.account.clone(), k.id.clone()))
        .collect::<Vec<_>>();
    let mut members = BTreeMap::new();
    for (key, facet, _) in st.inbox_facets(scope, &keys)? {
        // Mail an inbox files into a sidebar bucket is in no tab.
        let Some(split) = builtin(&facet) else { continue };
        members.insert(
            (key.account.clone(), key.id.clone()),
            SplitMember {
                key,
                split: split.into(),
                saved: vec![],
            },
        );
    }
    for s in saved {
        for hit in &s.matches.hits {
            if let Some(m) = members.get_mut(&(hit.account.clone(), hit.conversation.clone())) {
                m.saved.push(s.tab.id.clone());
            }
        }
    }
    Ok(members.into_values().collect())
}

/// The Home tab a row is in; None for one filed into a sidebar bucket.
fn builtin(facet: &Facet) -> Option<&'static str> {
    section(PresetId::Splits, facet).map(|i| PresetId::Splits.spec().sections[i].id)
}

#[allow(clippy::too_many_arguments, reason = "internal engine read helper with snapshot/freshness state")]
pub(crate) fn inspect(
    st: &Store,
    mailbox: &str,
    tabs: &[SavedSplit],
    read: SplitRead,
    clock: LocalClock,
    revision: u64,
    fresh_epoch: u64,
    ignore_fresh: bool,
) -> Result<Answer, Fault> {
    let account = home_account(st, PresetId::Splits, mailbox, false)?;
    let mut sc = slots(st, PresetId::Splits, mailbox, false, account.as_deref(), clock.now_ms)?;
    sc.ignore_fresh = ignore_fresh;
    if !sc.is_inbox() || tabs.len() > 256 {
        return Err(Fault::Invalid);
    }
    let scope = format!("{SPLIT_SCOPE}{mailbox}");
    let mut saved = Vec::with_capacity(tabs.len());
    if !tabs.is_empty() {
        let addresses = owners(st, &st.shown_accounts()?)?
            .into_values()
            .flatten()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        for tab in tabs {
            let text = search_text::engine_text(&tab.query, &addresses);
            let hits = search_keys(st, &scope, &text, clock)?;
            saved.push(SavedMatches {
                tab,
                text,
                matches: hits,
            });
        }
    }
    let mut q = ViewQuery::new(PresetId::Splits);
    q.route.scope = if mailbox == p::INBOXES {
        MailScope::Inboxes
    } else {
        MailScope::Mailbox(MailboxId::new(mailbox))
    };
    match read {
        SplitRead::Members(keys) => Ok(Answer::SplitMembers(membership(st, sc, &keys, &saved)?)),
        SplitRead::Counts => {
            let mut counts: Vec<_> = groups(st, &q, sc)?
                .groups
                .into_iter()
                .map(|g| SplitCount {
                    id: g.spec.id.into(),
                    name: g.spec.name.into(),
                    total: g.count.total,
                    unread: g.count.unread,
                    more: false,
                    unread_more: false,
                })
                .collect();
            for s in &saved {
                let unread = s.unread(st, &scope, clock)?;
                counts.push(SplitCount {
                    id: s.tab.id.clone(),
                    name: s.tab.name.clone(),
                    total: s.matches.hits.len(),
                    more: s.matches.more,
                    unread: unread.hits.len(),
                    unread_more: unread.more,
                });
            }
            Ok(Answer::SplitCounts(counts))
        }
        SplitRead::Page {
            split,
            text,
            unread_only,
            limit,
            after,
        } => {
            let mut hash = DefaultHasher::new();
            (
                revision,
                fresh_epoch,
                mailbox,
                tabs,
                &split,
                &text,
                unread_only,
            )
                .hash(&mut hash);
            q.epoch = hash.finish();
            q.unread_only = unread_only;
            q.limit = limit.clamp(1, 200);
            let prefix = format!("page:{revision}:{}:", q.epoch);
            let offset = match after.as_deref() {
                Some(k) => k
                    .strip_prefix(&prefix)
                    .and_then(|v| v.parse::<usize>().ok())
                    .ok_or(Fault::Stale)?,
                None => 0,
            };
            q.after = after;
            q.route.tab = split_tab(&split);
            let (rows, total, more, next) = if q.route.tab.is_some() && text.is_empty() {
                let page = view_page(st, &q, clock, revision, true, ignore_fresh)?;
                let rows = page
                    .rows
                    .into_iter()
                    .filter_map(|r| match r {
                        Row::Thread(row) => Some(row),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                (rows, page.rows_total, false, page.next)
            } else {
                let matches = if text.is_empty() {
                    vec![]
                } else {
                    if !search_text::readable(&text) {
                        return Err(Fault::Invalid);
                    }
                    let p = search::parse(&text, clock.now_ms, i64::from(clock.offset_s) * 1000);
                    st.inbox_search_keys(&p, &scope, clock.now_ms)?
                };
                let found = if let Some(tab) = saved.iter().find(|s| s.tab.id == split) {
                    let mut found = if unread_only {
                        tab.unread(st, &scope, clock)?
                    } else {
                        tab.matches.clone()
                    };
                    if !text.is_empty() {
                        let keys: BTreeSet<_> = matches
                            .into_iter()
                            .map(|h| (h.account, h.conversation))
                            .collect();
                        found.hits.retain(|h| {
                            keys.contains(&(h.account.clone(), h.conversation.clone()))
                        });
                    }
                    found
                } else if q.route.tab.is_some() {
                    let pairs: Vec<_> = matches
                        .into_iter()
                        .map(|h| (h.account, h.conversation))
                        .collect();
                    let mut hits = vec![];
                    for (key, facet, unread) in st.inbox_facets(sc, &pairs)? {
                        if builtin(&facet) == Some(q.route.tab.unwrap_or_default()) && (!unread_only || unread) {
                            hits.push(Hit {
                                account: key.account,
                                conversation: key.id,
                            });
                        }
                    }
                    Matches { hits, more: false }
                } else {
                    return Err(Fault::Invalid);
                };
                let total = found.hits.len();
                if offset > total {
                    return Err(Fault::Stale);
                }
                let end = offset.saturating_add(q.limit).min(total);
                (
                    hit_rows(st, &found.hits[offset..end])?,
                    total,
                    found.more,
                    (end < total).then(|| format!("{prefix}{end}")),
                )
            };
            let keys = rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
            let members = membership(st, sc, &keys, &saved)?;
            Ok(Answer::SplitPage {
                rows,
                members,
                total,
                more,
                next,
            })
        }
    }
}

/// Conversation keys in one tab, before applying the message-level search.
pub(crate) fn message_scope(
    st: &Store,
    mailbox: &str,
    split: &str,
    tabs: &[SavedSplit],
    clock: LocalClock,
    ignore_fresh: bool,
) -> Result<Vec<Key>, Fault> {
    let account = home_account(st, PresetId::Splits, mailbox, false)?;
    let mut sc = slots(st, PresetId::Splits, mailbox, false, account.as_deref(), clock.now_ms)?;
    sc.ignore_fresh = ignore_fresh;
    if !sc.is_inbox() {
        return Err(Fault::Invalid);
    }
    let scope = format!("{SPLIT_SCOPE}{mailbox}");
    if let Some(tab) = tabs.iter().find(|t| t.id == split) {
        let addresses = owners(st, &st.shown_accounts()?)?
            .into_values()
            .flatten()
            .collect::<Vec<_>>();
        let text = search_text::engine_text(&tab.query, &addresses);
        return Ok(search_keys(st, &scope, &text, clock)?
            .hits
            .into_iter()
            .map(|h| Key::new(h.account, h.conversation))
            .collect());
    }
    let Some(tab) = split_tab(split) else {
        return Err(Fault::Invalid);
    };
    let hits = st.inbox_search_keys(&search::Parsed::default(), &scope, clock.now_ms)?;
    let pairs = hits
        .into_iter()
        .map(|h| (h.account, h.conversation))
        .collect::<Vec<_>>();
    let mut keys = Vec::new();
    for (key, facet, _) in st.inbox_facets(sc, &pairs)? {
        if builtin(&facet) == Some(tab) {
            keys.push(key);
        }
    }
    Ok(keys)
}
